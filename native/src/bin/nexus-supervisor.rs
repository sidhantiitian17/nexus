use std::env;
use std::io::{self, Write};
use std::net::Shutdown;
use std::os::unix::io::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};

const WORKER_BIN: &str = "/opt/nexus-host/nexus";
const HOST_ID: &str = "host";
const WORKER_INPUT_FD: RawFd = 3;
const WORKER_OUTPUT_FD: RawFd = 4;

const MAX_MESSAGE_BYTES: usize = 65_536;
const INPUT_DEADLINE_MS: u64 = 5_000;
const CHILD_EXIT_GRACE_MS: u64 = 2_000;

const ALLOWED_GRANTS: &[&str] = &[
    "sandboxProbe",
    "fixtureReplay",
    "benchmark",
    "browserStages",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SupervisorErrorCode {
    RootForbidden,
    InvalidArgs,
    InvalidGrant,
    InputTimeout,
    InputTooLarge,
    MalformedInput,
    GrantMismatch,
    SetupFailed,
    SpawnFailed,
    WriteFailed,
    WorkerTimeout,
    ResponseTooLarge,
    MalformedResponse,
    IdMismatch,
    UnsafeResult,
    SandboxFailed,
    ResourceLimit,
    NetworkBlocked,
    ExecutionFailed,
    WorkerFailed,
}

impl SupervisorErrorCode {
    fn as_str(self) -> &'static str {
        match self {
            Self::RootForbidden => "ROOT_FORBIDDEN",
            Self::InvalidArgs => "INVALID_ARGS",
            Self::InvalidGrant => "INVALID_GRANT",
            Self::InputTimeout => "INPUT_TIMEOUT",
            Self::InputTooLarge => "INPUT_TOO_LARGE",
            Self::MalformedInput => "MALFORMED_INPUT",
            Self::GrantMismatch => "GRANT_MISMATCH",
            Self::SetupFailed => "SETUP_FAILED",
            Self::SpawnFailed => "SPAWN_FAILED",
            Self::WriteFailed => "WRITE_FAILED",
            Self::WorkerTimeout => "WORKER_TIMEOUT",
            Self::ResponseTooLarge => "RESPONSE_TOO_LARGE",
            Self::MalformedResponse => "MALFORMED_RESPONSE",
            Self::IdMismatch => "ID_MISMATCH",
            Self::UnsafeResult => "UNSAFE_RESULT",
            Self::SandboxFailed => "SANDBOX_FAILED",
            Self::ResourceLimit => "RESOURCE_LIMIT",
            Self::NetworkBlocked => "NETWORK_BLOCKED",
            Self::ExecutionFailed => "EXECUTION_FAILED",
            Self::WorkerFailed => "WORKER_FAILED",
        }
    }

    fn static_message(self) -> &'static str {
        match self {
            Self::RootForbidden => "Refusing to run supervisor as root",
            Self::InvalidArgs => "Invalid supervisor CLI arguments",
            Self::InvalidGrant => "Unsupported supervisor grant",
            Self::InputTimeout => "Timed out reading host request",
            Self::InputTooLarge => "Host request exceeded 64 KiB limit",
            Self::MalformedInput => "Malformed host request",
            Self::GrantMismatch => "Request op does not match supervisor grant",
            Self::SetupFailed => "Failed to initialize private supervisor environment",
            Self::SpawnFailed => "Failed to spawn restricted worker",
            Self::WriteFailed => "Failed to deliver request to worker",
            Self::WorkerTimeout => "Worker exceeded stage deadline",
            Self::ResponseTooLarge => "Worker response exceeded 64 KiB limit",
            Self::MalformedResponse => "Worker returned malformed response",
            Self::IdMismatch => "Worker response id or op mismatch",
            Self::UnsafeResult => "Worker result failed numeric/boolean/null validation",
            Self::SandboxFailed => "Chrome sandbox verification failed",
            Self::ResourceLimit => "Worker resource limit exceeded",
            Self::NetworkBlocked => "Worker network access blocked",
            Self::ExecutionFailed => "Worker execution failed",
            Self::WorkerFailed => "Worker reported failure",
        }
    }

    fn from_worker_code(code: &str) -> Self {
        match code {
            "ROOT_FORBIDDEN" => Self::RootForbidden,
            "MALFORMED_INPUT" | "UNKNOWN_FIELD" | "INVALID_OP" => Self::MalformedInput,
            "GRANT_DENIED" => Self::GrantMismatch,
            "TIMEOUT" => Self::WorkerTimeout,
            "RESOURCE_LIMIT" => Self::ResourceLimit,
            "SANDBOX_FAILED" => Self::SandboxFailed,
            "NETWORK_BLOCKED" => Self::NetworkBlocked,
            "EXECUTION_FAILED" => Self::ExecutionFailed,
            _ => Self::WorkerFailed,
        }
    }
}

#[derive(Debug)]
struct SupervisorError {
    code: SupervisorErrorCode,
}

impl SupervisorError {
    fn new(code: SupervisorErrorCode) -> Self {
        Self { code }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostRequest {
    id: String,
    op: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerErrorPayload {
    code: String,
    #[allow(dead_code)]
    message: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerResponse {
    ok: bool,
    id: Option<String>,
    op: Option<String>,
    result: Option<Value>,
    error: Option<WorkerErrorPayload>,
}

struct ChildGuard {
    child: Option<Child>,
}

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn wait_bounded(&mut self, timeout_ms: u64) -> Result<bool, SupervisorError> {
        let Some(child) = self.child.as_mut() else {
            return Ok(false);
        };
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    self.child = None;
                    return Ok(status.success());
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        self.child = None;
                        return Err(SupervisorError::new(SupervisorErrorCode::WorkerTimeout));
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    self.child = None;
                    return Err(SupervisorError::new(SupervisorErrorCode::WorkerFailed));
                }
            }
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn main() -> ExitCode {
    let mut grant_out: Option<&'static str> = None;
    let mut req_id_out: Option<String> = None;

    match run(&mut grant_out, &mut req_id_out) {
        Ok(payload) => {
            write_stdout_json(&payload);
            ExitCode::SUCCESS
        }
        Err(err) => {
            let payload = build_error_payload(err.code, req_id_out.as_deref(), grant_out);
            write_stdout_json(&payload);
            ExitCode::FAILURE
        }
    }
}

fn run(
    grant_out: &mut Option<&'static str>,
    req_id_out: &mut Option<String>,
) -> Result<Value, SupervisorError> {
    if unsafe { libc::getuid() == 0 || libc::geteuid() == 0 } {
        return Err(SupervisorError::new(SupervisorErrorCode::RootForbidden));
    }

    let grant = parse_grant_args()?;
    *grant_out = Some(grant);

    let raw_stdin = read_bounded_fd(
        libc::STDIN_FILENO,
        MAX_MESSAGE_BYTES,
        INPUT_DEADLINE_MS,
        SupervisorErrorCode::InputTimeout,
        SupervisorErrorCode::InputTooLarge,
        SupervisorErrorCode::MalformedInput,
    )?;

    let req = parse_and_validate_request(&raw_stdin, grant)?;
    *req_id_out = Some(req.id.clone());

    let private_dir = tempfile::Builder::new()
        .prefix("nexus-sup-")
        .tempdir()
        .map_err(|_| SupervisorError::new(SupervisorErrorCode::SetupFailed))?;

    let (sup_to_worker_write, worker_read) =
        UnixStream::pair().map_err(|_| SupervisorError::new(SupervisorErrorCode::SetupFailed))?;
    let (sup_from_worker_read, worker_write) =
        UnixStream::pair().map_err(|_| SupervisorError::new(SupervisorErrorCode::SetupFailed))?;

    let worker_in_fd = worker_read.as_raw_fd();
    let worker_out_fd = worker_write.as_raw_fd();

    let mut cmd = Command::new(WORKER_BIN);
    cmd.arg("--worker")
        .arg(grant)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .current_dir(private_dir.path())
        .env_clear()
        .env(
            "PATH",
            "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
        )
        .env("HOME", private_dir.path())
        .env("TMPDIR", private_dir.path());

    unsafe {
        cmd.pre_exec(move || {
            let hi_in = libc::fcntl(worker_in_fd, libc::F_DUPFD_CLOEXEC, 10);
            if hi_in < 0 {
                return Err(io::Error::last_os_error());
            }
            let hi_out = libc::fcntl(worker_out_fd, libc::F_DUPFD_CLOEXEC, 10);
            if hi_out < 0 {
                let err = io::Error::last_os_error();
                libc::close(hi_in);
                return Err(err);
            }
            if libc::dup2(hi_in, WORKER_INPUT_FD) < 0 {
                let err = io::Error::last_os_error();
                libc::close(hi_in);
                libc::close(hi_out);
                return Err(err);
            }
            if libc::dup2(hi_out, WORKER_OUTPUT_FD) < 0 {
                let err = io::Error::last_os_error();
                libc::close(hi_in);
                libc::close(hi_out);
                return Err(err);
            }
            let raw_max = libc::sysconf(libc::_SC_OPEN_MAX);
            let max_fd = if raw_max > 5 {
                (raw_max as i64).min(65_536) as RawFd
            } else {
                1024
            };
            for fd in 5..max_fd {
                libc::close(fd);
            }
            Ok(())
        });
    }

    let child = cmd
        .spawn()
        .map_err(|_| SupervisorError::new(SupervisorErrorCode::SpawnFailed))?;
    let mut child_guard = ChildGuard::new(child);

    // Drop child-side socket ends in parent so EOF works on close/exit.
    drop(worker_read);
    drop(worker_write);

    let serialized_req = serde_json::to_vec(&json!({
        "id": req.id,
        "op": req.op,
    }))
    .map_err(|_| SupervisorError::new(SupervisorErrorCode::MalformedInput))?;
    if serialized_req.len() > MAX_MESSAGE_BYTES {
        return Err(SupervisorError::new(SupervisorErrorCode::InputTooLarge));
    }

    {
        let mut writer = sup_to_worker_write;
        writer
            .write_all(&serialized_req)
            .map_err(|_| SupervisorError::new(SupervisorErrorCode::WriteFailed))?;
        writer
            .flush()
            .map_err(|_| SupervisorError::new(SupervisorErrorCode::WriteFailed))?;
        let _ = writer.shutdown(Shutdown::Write);
    }

    let raw_resp = read_bounded_fd(
        sup_from_worker_read.as_raw_fd(),
        MAX_MESSAGE_BYTES,
        stage_deadline_ms(grant),
        SupervisorErrorCode::WorkerTimeout,
        SupervisorErrorCode::ResponseTooLarge,
        SupervisorErrorCode::MalformedResponse,
    )?;
    drop(sup_from_worker_read);

    let exit_ok = child_guard.wait_bounded(CHILD_EXIT_GRACE_MS)?;
    validate_worker_response(&raw_resp, &req.id, grant, exit_ok)
}

fn parse_grant_args() -> Result<&'static str, SupervisorError> {
    let args: Vec<String> = env::args().collect();
    if args.len() != 3 || args[1] != "--grant" {
        return Err(SupervisorError::new(SupervisorErrorCode::InvalidArgs));
    }
    ALLOWED_GRANTS
        .iter()
        .copied()
        .find(|allowed| *allowed == args[2])
        .ok_or_else(|| SupervisorError::new(SupervisorErrorCode::InvalidGrant))
}

fn stage_deadline_ms(grant: &str) -> u64 {
    match grant {
        "sandboxProbe" => 15_000,
        "fixtureReplay" => 30_000,
        "browserStages" => 45_000,
        "benchmark" => 60_000,
        _ => 30_000,
    }
}

fn build_error_payload(
    code: SupervisorErrorCode,
    req_id_out: Option<&str>,
    grant_out: Option<&str>,
) -> Value {
    let safe_id = req_id_out
        .filter(|s| *s == HOST_ID)
        .map(Value::from)
        .unwrap_or(Value::Null);
    let safe_op = grant_out.map(Value::from).unwrap_or(Value::Null);
    json!({
        "ok": false,
        "id": safe_id,
        "op": safe_op,
        "error": {
            "code": code.as_str(),
            "message": code.static_message(),
        }
    })
}

fn is_empty_result(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(arr) => arr.is_empty(),
        Value::Object(map) => map.is_empty(),
        _ => false,
    }
}

fn is_forbidden_prop_key(key: &str) -> bool {
    matches!(key, "__proto__" | "constructor" | "prototype")
}

fn is_numeric_or_boolean_or_null_tree(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(_) => true,
        Value::Number(n) => n.is_f64() || n.is_i64() || n.is_u64(),
        Value::Array(arr) => arr.iter().all(is_numeric_or_boolean_or_null_tree),
        Value::Object(map) => map
            .iter()
            .all(|(k, v)| !is_forbidden_prop_key(k) && is_numeric_or_boolean_or_null_tree(v)),
        Value::String(_) => false,
    }
}

fn parse_and_validate_request(raw: &[u8], grant: &str) -> Result<HostRequest, SupervisorError> {
    if raw.is_empty() || raw.len() > MAX_MESSAGE_BYTES {
        let code = if raw.len() > MAX_MESSAGE_BYTES {
            SupervisorErrorCode::InputTooLarge
        } else {
            SupervisorErrorCode::MalformedInput
        };
        return Err(SupervisorError::new(code));
    }

    let text = std::str::from_utf8(raw)
        .map_err(|_| SupervisorError::new(SupervisorErrorCode::MalformedInput))?
        .trim();
    if text.is_empty() || text.contains('\n') || text.contains('\r') {
        return Err(SupervisorError::new(SupervisorErrorCode::MalformedInput));
    }

    let req: HostRequest = serde_json::from_str(text)
        .map_err(|_| SupervisorError::new(SupervisorErrorCode::MalformedInput))?;

    if req.id != HOST_ID {
        return Err(SupervisorError::new(SupervisorErrorCode::MalformedInput));
    }
    if req.op != grant {
        return Err(SupervisorError::new(SupervisorErrorCode::GrantMismatch));
    }

    Ok(req)
}

fn validate_worker_response(
    raw: &[u8],
    expected_id: &str,
    expected_op: &str,
    exit_ok: bool,
) -> Result<Value, SupervisorError> {
    if raw.is_empty() {
        return Err(SupervisorError::new(SupervisorErrorCode::MalformedResponse));
    }
    if raw.len() > MAX_MESSAGE_BYTES {
        return Err(SupervisorError::new(SupervisorErrorCode::ResponseTooLarge));
    }

    let text = std::str::from_utf8(raw)
        .map_err(|_| SupervisorError::new(SupervisorErrorCode::MalformedResponse))?
        .trim();
    if text.is_empty() || text.contains('\n') || text.contains('\r') {
        return Err(SupervisorError::new(SupervisorErrorCode::MalformedResponse));
    }

    let resp: WorkerResponse = serde_json::from_str(text)
        .map_err(|_| SupervisorError::new(SupervisorErrorCode::MalformedResponse))?;

    if !resp.ok {
        if let Some(id) = resp.id.as_deref() {
            if id != expected_id {
                return Err(SupervisorError::new(SupervisorErrorCode::IdMismatch));
            }
        }
        if let Some(op) = resp.op.as_deref() {
            if op != expected_op {
                return Err(SupervisorError::new(SupervisorErrorCode::IdMismatch));
            }
        }
        let code = resp
            .error
            .as_ref()
            .map(|e| SupervisorErrorCode::from_worker_code(&e.code))
            .unwrap_or(SupervisorErrorCode::WorkerFailed);
        return Err(SupervisorError::new(code));
    }

    if !exit_ok {
        return Err(SupervisorError::new(SupervisorErrorCode::WorkerFailed));
    }
    if resp.id.as_deref() != Some(expected_id) || resp.op.as_deref() != Some(expected_op) {
        return Err(SupervisorError::new(SupervisorErrorCode::IdMismatch));
    }
    if resp.error.is_some() {
        return Err(SupervisorError::new(SupervisorErrorCode::MalformedResponse));
    }

    let result = resp
        .result
        .ok_or_else(|| SupervisorError::new(SupervisorErrorCode::MalformedResponse))?;

    if !is_numeric_or_boolean_or_null_tree(&result) {
        return Err(SupervisorError::new(SupervisorErrorCode::UnsafeResult));
    }

    if matches!(expected_op, "benchmark" | "browserStages")
        && result.get("passed").and_then(Value::as_bool) != Some(true)
    {
        return Err(SupervisorError::new(SupervisorErrorCode::WorkerFailed));
    }

    if is_empty_result(&result) {
        return Err(SupervisorError::new(SupervisorErrorCode::MalformedResponse));
    }

    Ok(json!({
        "ok": true,
        "id": expected_id,
        "op": expected_op,
        "result": result,
    }))
}

fn read_bounded_fd(
    fd: RawFd,
    max_bytes: usize,
    timeout_ms: u64,
    timeout_code: SupervisorErrorCode,
    too_large_code: SupervisorErrorCode,
    io_code: SupervisorErrorCode,
) -> Result<Vec<u8>, SupervisorError> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut out = Vec::with_capacity(512);
    let mut chunk = [0u8; 4096];

    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(SupervisorError::new(timeout_code));
        }
        let rem_ms = deadline
            .saturating_duration_since(now)
            .as_millis()
            .min(i32::MAX as u128) as i32;

        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let poll_rc = unsafe { libc::poll(&mut pfd, 1, rem_ms) };
        if poll_rc < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(SupervisorError::new(io_code));
        }
        if poll_rc == 0 {
            return Err(SupervisorError::new(timeout_code));
        }

        if (pfd.revents & (libc::POLLIN | libc::POLLHUP)) != 0 {
            let n = unsafe { libc::read(fd, chunk.as_mut_ptr() as *mut libc::c_void, chunk.len()) };
            if n < 0 {
                let err = io::Error::last_os_error();
                match err.raw_os_error() {
                    Some(libc::EINTR) | Some(libc::EAGAIN) => continue,
                    _ => return Err(SupervisorError::new(io_code)),
                }
            }
            if n == 0 {
                break;
            }
            let n_usize = n as usize;
            if out.len().saturating_add(n_usize) > max_bytes {
                return Err(SupervisorError::new(too_large_code));
            }
            out.extend_from_slice(&chunk[..n_usize]);
        } else if (pfd.revents & (libc::POLLERR | libc::POLLNVAL)) != 0 {
            return Err(SupervisorError::new(io_code));
        }
    }

    Ok(out)
}

fn write_stdout_json(payload: &Value) {
    let serialized = serde_json::to_string(payload).unwrap_or_else(|_| {
        "{\"ok\":false,\"id\":null,\"op\":null,\"error\":{\"code\":\"INTERNAL_ERROR\",\"message\":\"Serialization error\"}}".to_string()
    });
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{serialized}");
    let _ = out.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_nonmatching_id_without_echo() {
        for bad_id in ["", "other", "host-1", "HOST"] {
            let raw = serde_json::to_vec(&json!({
                "id": bad_id,
                "op": "benchmark",
            }))
            .unwrap();
            let err = parse_and_validate_request(&raw, "benchmark")
                .err()
                .expect("expected rejection");
            assert_eq!(err.code, SupervisorErrorCode::MalformedInput);

            let payload = build_error_payload(err.code, Some(bad_id), Some("benchmark"));
            assert_eq!(payload["id"], Value::Null);
            let serialized = serde_json::to_string(&payload).unwrap();
            if !bad_id.is_empty() {
                assert!(!serialized.contains(bad_id));
            }
        }
    }

    #[test]
    fn rejects_grant_mismatch() {
        let raw = br#"{"id":"host","op":"sandboxProbe"}"#;
        let err = parse_and_validate_request(raw, "benchmark")
            .err()
            .expect("expected rejection");
        assert_eq!(err.code, SupervisorErrorCode::GrantMismatch);
    }

    #[test]
    fn rejects_unknown_fields() {
        let req_raw = br#"{"id":"host","op":"benchmark","extra":1}"#;
        let req_err = parse_and_validate_request(req_raw, "benchmark")
            .err()
            .expect("expected rejection");
        assert_eq!(req_err.code, SupervisorErrorCode::MalformedInput);

        let resp_raw =
            br#"{"ok":true,"id":"host","op":"benchmark","result":{"passed":true},"extra":1}"#;
        let resp_err = validate_worker_response(resp_raw, "host", "benchmark", true).unwrap_err();
        assert_eq!(resp_err.code, SupervisorErrorCode::MalformedResponse);
    }

    #[test]
    fn rejects_failed_and_absent_passed() {
        for op in ["benchmark", "browserStages"] {
            let failed_raw = serde_json::to_vec(&json!({
                "ok": true,
                "id": "host",
                "op": op,
                "result": { "passed": false, "totalMs": 10 }
            }))
            .unwrap();
            let failed_err = validate_worker_response(&failed_raw, "host", op, true).unwrap_err();
            assert_eq!(failed_err.code, SupervisorErrorCode::WorkerFailed);

            let absent_raw = serde_json::to_vec(&json!({
                "ok": true,
                "id": "host",
                "op": op,
                "result": { "totalMs": 10 }
            }))
            .unwrap();
            let absent_err = validate_worker_response(&absent_raw, "host", op, true).unwrap_err();
            assert_eq!(absent_err.code, SupervisorErrorCode::WorkerFailed);
        }
    }

    #[test]
    fn rejects_empty_results_fail_closed() {
        for (op, result, expected) in [
            (
                "sandboxProbe",
                json!({}),
                SupervisorErrorCode::MalformedResponse,
            ),
            (
                "sandboxProbe",
                Value::Null,
                SupervisorErrorCode::MalformedResponse,
            ),
            (
                "fixtureReplay",
                json!([]),
                SupervisorErrorCode::MalformedResponse,
            ),
            ("benchmark", json!({}), SupervisorErrorCode::WorkerFailed),
            (
                "browserStages",
                Value::Null,
                SupervisorErrorCode::MalformedResponse,
            ),
        ] {
            let raw = serde_json::to_vec(&json!({
                "ok": true,
                "id": "host",
                "op": op,
                "result": result
            }))
            .unwrap();
            let err = validate_worker_response(&raw, "host", op, true).unwrap_err();
            assert_eq!(err.code, expected);
        }
    }

    #[test]
    fn accepts_valid_numeric_success() {
        let req_raw = br#"{"id":"host","op":"benchmark"}"#;
        let req = parse_and_validate_request(req_raw, "benchmark").unwrap();
        assert_eq!(req.id, "host");
        assert_eq!(req.op, "benchmark");

        let resp_raw = br#"{"ok":true,"id":"host","op":"benchmark","result":{"passed":true,"durationMs":12.5,"count":3}}"#;
        let resp = validate_worker_response(resp_raw, "host", "benchmark", true).unwrap();
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["id"], "host");
        assert_eq!(resp["op"], "benchmark");
        assert_eq!(resp["result"]["passed"], true);
        assert_eq!(resp["result"]["durationMs"], 12.5);
        assert_eq!(resp["result"]["count"], 3);
    }
}
