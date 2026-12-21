use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::io::RawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::engine::Engine;

const INPUT_FD: RawFd = 3;
const OUTPUT_FD: RawFd = 4;
const MAX_REQUEST_BYTES: usize = 512;
const MAX_RESPONSE_BYTES: usize = 65_536;
const PIPE_READ_TIMEOUT_MS: u64 = 5_000;

const ALLOWED_OPS: &[&str] = &[
    "fixtureReplay",
    "benchmark",
    "sandboxProbe",
    "browserStages",
];

const AMBIENT_OVERRIDE_ENV_KEYS: &[&str] = &[
    "NEXUS_CDP_URL",
    "CDP_URL",
    "NEXUS_CHROME_PATH",
    "CHROME_PATH",
    "PLAYWRIGHT_BROWSERS_PATH",
    "PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH",
    "LD_PRELOAD",
    "NODE_OPTIONS",
];

const CREDENTIAL_ENV_PREFIXES: &[&str] = &[
    "NEXUS_SECRET",
    "NEXUS_CREDENTIAL",
    "NEXUS_TOKEN",
    "NEXUS_AUTH",
    "NEXUS_COOKIE",
    "NEXUS_STORAGE_STATE",
    "BROWSER_AUTH",
    "CHROME_AUTH",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkerErrorCode {
    MalformedInput,
    UnknownField,
    InvalidOp,
    GrantDenied,
    RootForbidden,
    AmbientOverrideRejected,
    CredentialForbidden,
    Timeout,
    ResourceLimit,
    SandboxFailed,
    ExecutionFailed,
    InternalError,
}

impl WorkerErrorCode {
    fn as_str(self) -> &'static str {
        match self {
            Self::MalformedInput => "MALFORMED_INPUT",
            Self::UnknownField => "UNKNOWN_FIELD",
            Self::InvalidOp => "INVALID_OP",
            Self::GrantDenied => "GRANT_DENIED",
            Self::RootForbidden => "ROOT_FORBIDDEN",
            Self::AmbientOverrideRejected => "AMBIENT_OVERRIDE_REJECTED",
            Self::CredentialForbidden => "CREDENTIAL_FORBIDDEN",
            Self::Timeout => "TIMEOUT",
            Self::ResourceLimit => "RESOURCE_LIMIT",
            Self::SandboxFailed => "SANDBOX_FAILED",
            Self::ExecutionFailed => "EXECUTION_FAILED",
            Self::InternalError => "INTERNAL_ERROR",
        }
    }

    fn static_message(self) -> &'static str {
        match self {
            Self::MalformedInput => "Malformed input",
            Self::UnknownField => "Unknown request field",
            Self::InvalidOp => "Unsupported or invalid operation",
            Self::GrantDenied => "Operation grant denied",
            Self::RootForbidden => "Refusing to run as root",
            Self::AmbientOverrideRejected => "Ambient override is forbidden",
            Self::CredentialForbidden => "Credentials and secret handles are forbidden",
            Self::Timeout => "Operation exceeded timeout",
            Self::ResourceLimit => "Resource limit exceeded",
            Self::SandboxFailed => "Chrome sandbox verification failed",
            Self::ExecutionFailed => "Worker execution failed",
            Self::InternalError => "Internal worker error",
        }
    }
}

#[derive(Debug)]
struct WorkerError {
    code: WorkerErrorCode,
}

impl WorkerError {
    fn new(code: WorkerErrorCode) -> Self {
        Self { code }
    }
}

struct WorkerRequest {
    id: String,
    op: String,
}

/// Host-owned systemd worker entry point communicating over private fd 3/4.
pub fn run(grant: &str) -> i32 {
    let mut req_id: Option<String> = None;
    let mut req_op: Option<String> = None;

    match run_inner(grant, &mut req_id, &mut req_op) {
        Ok(result) => {
            if !is_numeric_or_boolean_tree(&result) {
                let err_payload = build_error_response(
                    req_id.as_deref(),
                    req_op.as_deref(),
                    WorkerErrorCode::InternalError,
                );
                write_pipe_response(OUTPUT_FD, &err_payload);
                return 1;
            }
            let payload = json!({
                "ok": true,
                "id": req_id,
                "op": req_op,
                "result": result,
            });
            write_pipe_response(OUTPUT_FD, &payload);
            0
        }
        Err(err) => {
            let err_payload = build_error_response(req_id.as_deref(), req_op.as_deref(), err.code);
            write_pipe_response(OUTPUT_FD, &err_payload);
            1
        }
    }
}

fn run_inner(
    grant: &str,
    req_id: &mut Option<String>,
    req_op: &mut Option<String>,
) -> Result<Value, WorkerError> {
    assert_safe_environment()?;
    validate_grant(grant)?;

    let raw_req = read_single_bounded_pipe(INPUT_FD, MAX_REQUEST_BYTES, PIPE_READ_TIMEOUT_MS)?;
    let req = validate_worker_request(&raw_req)?;
    *req_id = Some(req.id.clone());
    *req_op = Some(req.op.clone());

    if req.op != grant {
        return Err(WorkerError::new(WorkerErrorCode::GrantDenied));
    }

    match req.op.as_str() {
        "sandboxProbe" => run_sandbox_probe(),
        "fixtureReplay" => {
            let mut engine = Engine::new();
            verify_sandbox_first(&mut engine)?;
            let res = run_fixture_replay(&mut engine);
            let _ = engine.execute(&json!({"id": "exit", "op": "exit"}));
            res
        }
        "benchmark" => {
            let mut engine = Engine::new();
            verify_sandbox_first(&mut engine)?;
            let res = run_benchmark(&mut engine);
            let _ = engine.execute(&json!({"id": "exit", "op": "exit"}));
            res
        }
        "browserStages" => {
            let mut engine = Engine::new();
            verify_sandbox_first(&mut engine)?;
            let res = run_browser_stages(&mut engine);
            let _ = engine.execute(&json!({"id": "exit", "op": "exit"}));
            res
        }
        _ => Err(WorkerError::new(WorkerErrorCode::InvalidOp)),
    }
}

fn assert_safe_environment() -> Result<(), WorkerError> {
    let is_root = unsafe { libc::getuid() == 0 || libc::geteuid() == 0 };
    if is_root {
        return Err(WorkerError::new(WorkerErrorCode::RootForbidden));
    }

    for key in AMBIENT_OVERRIDE_ENV_KEYS {
        if let Ok(val) = std::env::var(key) {
            if !val.is_empty() {
                return Err(WorkerError::new(WorkerErrorCode::AmbientOverrideRejected));
            }
        }
    }

    for (key, val) in std::env::vars() {
        if val.is_empty() {
            continue;
        }
        let upper = key.to_ascii_uppercase();
        if CREDENTIAL_ENV_PREFIXES
            .iter()
            .any(|prefix| upper.starts_with(prefix))
        {
            return Err(WorkerError::new(WorkerErrorCode::CredentialForbidden));
        }
    }

    Ok(())
}

fn validate_grant(grant: &str) -> Result<(), WorkerError> {
    if ALLOWED_OPS.contains(&grant) {
        Ok(())
    } else {
        Err(WorkerError::new(WorkerErrorCode::GrantDenied))
    }
}

fn read_single_bounded_pipe(
    fd: RawFd,
    max_bytes: usize,
    timeout_ms: u64,
) -> Result<Vec<u8>, WorkerError> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut out = Vec::with_capacity(256);
    let mut chunk = [0u8; 1024];

    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(WorkerError::new(WorkerErrorCode::Timeout));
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
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(WorkerError::new(WorkerErrorCode::MalformedInput));
        }
        if poll_rc == 0 {
            return Err(WorkerError::new(WorkerErrorCode::Timeout));
        }

        if (pfd.revents & (libc::POLLIN | libc::POLLHUP)) != 0 {
            let n = unsafe { libc::read(fd, chunk.as_mut_ptr() as *mut libc::c_void, chunk.len()) };
            if n < 0 {
                let err = std::io::Error::last_os_error();
                match err.raw_os_error() {
                    Some(libc::EINTR) | Some(libc::EAGAIN) => continue,
                    _ => return Err(WorkerError::new(WorkerErrorCode::MalformedInput)),
                }
            }
            if n == 0 {
                break;
            }
            let n_usize = n as usize;
            if out.len().saturating_add(n_usize) > max_bytes {
                return Err(WorkerError::new(WorkerErrorCode::ResourceLimit));
            }
            out.extend_from_slice(&chunk[..n_usize]);
        } else if (pfd.revents & (libc::POLLERR | libc::POLLNVAL)) != 0 {
            return Err(WorkerError::new(WorkerErrorCode::MalformedInput));
        }
    }

    Ok(out)
}

fn write_all_fd(fd: RawFd, mut buf: &[u8]) {
    while !buf.is_empty() {
        let written = unsafe { libc::write(fd, buf.as_ptr() as *const libc::c_void, buf.len()) };
        if written < 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            break;
        }
        if written == 0 {
            break;
        }
        buf = &buf[written as usize..];
    }
}

fn write_pipe_response(fd: RawFd, payload: &Value) {
    let mut encoded = match serde_json::to_vec(payload) {
        Ok(v) => v,
        Err(_) => {
            let fallback = build_error_response(None, None, WorkerErrorCode::InternalError);
            serde_json::to_vec(&fallback).unwrap_or_default()
        }
    };
    if encoded.len() > MAX_RESPONSE_BYTES {
        let id = payload.get("id").and_then(Value::as_str);
        let op = payload.get("op").and_then(Value::as_str);
        let fallback = build_error_response(id, op, WorkerErrorCode::ResourceLimit);
        encoded = serde_json::to_vec(&fallback).unwrap_or_default();
    }
    encoded.push(b'\n');
    write_all_fd(fd, &encoded);
}

fn build_error_response(id: Option<&str>, op: Option<&str>, code: WorkerErrorCode) -> Value {
    let safe_id = id
        .filter(|s| is_safe_id(s))
        .map(Value::from)
        .unwrap_or(Value::Null);
    let safe_op = op
        .filter(|s| ALLOWED_OPS.contains(s))
        .map(Value::from)
        .unwrap_or(Value::Null);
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

fn is_safe_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 || id.contains("..") {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'.' || *b == b'_' || *b == b'-')
}

fn is_forbidden_prop_key(key: &str) -> bool {
    matches!(key, "__proto__" | "constructor" | "prototype")
}

fn validate_worker_request(raw: &[u8]) -> Result<WorkerRequest, WorkerError> {
    if raw.is_empty() {
        return Err(WorkerError::new(WorkerErrorCode::MalformedInput));
    }
    if raw.len() > MAX_REQUEST_BYTES {
        return Err(WorkerError::new(WorkerErrorCode::ResourceLimit));
    }

    let text = std::str::from_utf8(raw)
        .map_err(|_| WorkerError::new(WorkerErrorCode::MalformedInput))?
        .trim();

    if text.is_empty() || text.contains('\n') || text.contains('\r') {
        return Err(WorkerError::new(WorkerErrorCode::MalformedInput));
    }

    assert_no_duplicate_json_keys(text)?;

    let parsed: Value = serde_json::from_str(text)
        .map_err(|_| WorkerError::new(WorkerErrorCode::MalformedInput))?;

    let obj = parsed
        .as_object()
        .ok_or_else(|| WorkerError::new(WorkerErrorCode::MalformedInput))?;

    for key in obj.keys() {
        if is_forbidden_prop_key(key) || (key != "id" && key != "op") {
            return Err(WorkerError::new(WorkerErrorCode::UnknownField));
        }
    }

    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| is_safe_id(s))
        .ok_or_else(|| WorkerError::new(WorkerErrorCode::MalformedInput))?
        .to_owned();

    let op = obj
        .get("op")
        .and_then(Value::as_str)
        .filter(|s| ALLOWED_OPS.contains(s))
        .ok_or_else(|| WorkerError::new(WorkerErrorCode::InvalidOp))?
        .to_owned();

    Ok(WorkerRequest { id, op })
}

fn assert_no_duplicate_json_keys(text: &str) -> Result<(), WorkerError> {
    let chars: Vec<char> = text.chars().collect();
    let mut idx = 0usize;
    scan_json_value(&chars, &mut idx)
}

fn skip_ws(chars: &[char], idx: &mut usize) {
    while *idx < chars.len() {
        match chars[*idx] {
            ' ' | '\t' | '\n' | '\r' => *idx += 1,
            _ => break,
        }
    }
}

fn read_json_string(chars: &[char], idx: &mut usize) -> Result<String, WorkerError> {
    if *idx >= chars.len() || chars[*idx] != '"' {
        return Err(WorkerError::new(WorkerErrorCode::MalformedInput));
    }
    *idx += 1;
    let mut out = String::new();
    while *idx < chars.len() {
        let ch = chars[*idx];
        *idx += 1;
        if ch == '"' {
            return Ok(out);
        }
        if ch == '\\' {
            if *idx >= chars.len() {
                return Err(WorkerError::new(WorkerErrorCode::MalformedInput));
            }
            let esc = chars[*idx];
            *idx += 1;
            match esc {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'b' => out.push('\u{0008}'),
                'f' => out.push('\u{000C}'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    if *idx + 4 > chars.len() {
                        return Err(WorkerError::new(WorkerErrorCode::MalformedInput));
                    }
                    let hex: String = chars[*idx..*idx + 4].iter().collect();
                    *idx += 4;
                    let code = u16::from_str_radix(&hex, 16)
                        .map_err(|_| WorkerError::new(WorkerErrorCode::MalformedInput))?;
                    if (0xD800..=0xDBFF).contains(&code) {
                        if *idx + 6 <= chars.len() && chars[*idx] == '\\' && chars[*idx + 1] == 'u'
                        {
                            let low_hex: String = chars[*idx + 2..*idx + 6].iter().collect();
                            let low = u16::from_str_radix(&low_hex, 16)
                                .map_err(|_| WorkerError::new(WorkerErrorCode::MalformedInput))?;
                            if (0xDC00..=0xDFFF).contains(&low) {
                                *idx += 6;
                                let combined = 0x10000
                                    + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                if let Some(c) = char::from_u32(combined) {
                                    out.push(c);
                                    continue;
                                }
                            }
                        }
                        return Err(WorkerError::new(WorkerErrorCode::MalformedInput));
                    }
                    let c = char::from_u32(code as u32)
                        .ok_or_else(|| WorkerError::new(WorkerErrorCode::MalformedInput))?;
                    out.push(c);
                }
                _ => return Err(WorkerError::new(WorkerErrorCode::MalformedInput)),
            }
        } else {
            out.push(ch);
        }
    }
    Err(WorkerError::new(WorkerErrorCode::MalformedInput))
}

fn scan_json_value(chars: &[char], idx: &mut usize) -> Result<(), WorkerError> {
    skip_ws(chars, idx);
    if *idx >= chars.len() {
        return Err(WorkerError::new(WorkerErrorCode::MalformedInput));
    }
    match chars[*idx] {
        '{' => {
            *idx += 1;
            skip_ws(chars, idx);
            if *idx < chars.len() && chars[*idx] == '}' {
                *idx += 1;
                return Ok(());
            }
            let mut seen = HashSet::new();
            loop {
                skip_ws(chars, idx);
                let key = read_json_string(chars, idx)?;
                if !seen.insert(key) {
                    return Err(WorkerError::new(WorkerErrorCode::MalformedInput));
                }
                skip_ws(chars, idx);
                if *idx >= chars.len() || chars[*idx] != ':' {
                    return Err(WorkerError::new(WorkerErrorCode::MalformedInput));
                }
                *idx += 1;
                scan_json_value(chars, idx)?;
                skip_ws(chars, idx);
                if *idx >= chars.len() {
                    return Err(WorkerError::new(WorkerErrorCode::MalformedInput));
                }
                if chars[*idx] == ',' {
                    *idx += 1;
                    continue;
                }
                if chars[*idx] == '}' {
                    *idx += 1;
                    return Ok(());
                }
                return Err(WorkerError::new(WorkerErrorCode::MalformedInput));
            }
        }
        '[' => {
            *idx += 1;
            skip_ws(chars, idx);
            if *idx < chars.len() && chars[*idx] == ']' {
                *idx += 1;
                return Ok(());
            }
            loop {
                scan_json_value(chars, idx)?;
                skip_ws(chars, idx);
                if *idx >= chars.len() {
                    return Err(WorkerError::new(WorkerErrorCode::MalformedInput));
                }
                if chars[*idx] == ',' {
                    *idx += 1;
                    continue;
                }
                if chars[*idx] == ']' {
                    *idx += 1;
                    return Ok(());
                }
                return Err(WorkerError::new(WorkerErrorCode::MalformedInput));
            }
        }
        '"' => {
            let _ = read_json_string(chars, idx)?;
            Ok(())
        }
        _ => {
            while *idx < chars.len() {
                match chars[*idx] {
                    ',' | '}' | ']' | ' ' | '\t' | '\n' | '\r' => break,
                    _ => *idx += 1,
                }
            }
            Ok(())
        }
    }
}

fn is_numeric_or_boolean_tree(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(_) => true,
        Value::Number(n) => n.is_f64() || n.is_i64() || n.is_u64(),
        Value::Array(arr) => arr.iter().all(is_numeric_or_boolean_tree),
        Value::Object(map) => map
            .iter()
            .all(|(k, v)| !is_forbidden_prop_key(k) && is_numeric_or_boolean_tree(v)),
        Value::String(_) => false,
    }
}

fn validate_sandbox_diag(mut diag: Value) -> Result<Value, WorkerError> {
    if !is_numeric_or_boolean_tree(&diag) {
        return Err(WorkerError::new(WorkerErrorCode::SandboxFailed));
    }
    let obj = diag
        .as_object_mut()
        .ok_or_else(|| WorkerError::new(WorkerErrorCode::SandboxFailed))?;

    for key in ["ok", "sandboxed", "chromeSandboxOk", "procVerified"] {
        if obj.get(key).and_then(Value::as_bool) != Some(true) {
            return Err(WorkerError::new(WorkerErrorCode::SandboxFailed));
        }
    }

    if obj.get("noNewPrivs").and_then(Value::as_u64) != Some(1) {
        return Err(WorkerError::new(WorkerErrorCode::SandboxFailed));
    }
    if obj.get("seccomp").and_then(Value::as_u64) != Some(2) {
        return Err(WorkerError::new(WorkerErrorCode::SandboxFailed));
    }
    let filters = obj
        .get("seccompFilters")
        .and_then(Value::as_u64)
        .ok_or_else(|| WorkerError::new(WorkerErrorCode::SandboxFailed))?;
    if filters < 1 {
        return Err(WorkerError::new(WorkerErrorCode::SandboxFailed));
    }

    let renderer_count = obj
        .get("rendererCount")
        .and_then(Value::as_u64)
        .filter(|&n| n > 0)
        .ok_or_else(|| WorkerError::new(WorkerErrorCode::SandboxFailed))?;
    let verified_renderers = obj
        .get("verifiedRenderers")
        .and_then(Value::as_u64)
        .ok_or_else(|| WorkerError::new(WorkerErrorCode::SandboxFailed))?;
    if renderer_count != verified_renderers {
        return Err(WorkerError::new(WorkerErrorCode::SandboxFailed));
    }

    obj.remove("browserPid");
    Ok(diag)
}

fn verify_sandbox_first(engine: &mut Engine) -> Result<Value, WorkerError> {
    let diag = engine
        .sandbox()
        .map_err(|_| WorkerError::new(WorkerErrorCode::SandboxFailed))?;
    validate_sandbox_diag(diag)
}

fn run_sandbox_probe() -> Result<Value, WorkerError> {
    let start = Instant::now();
    let mut engine = Engine::new();
    let mut diag = verify_sandbox_first(&mut engine)?;
    let _ = engine.execute(&json!({"id": "exit", "op": "exit"}));

    let duration_ms = elapsed_ms(start);
    if let Some(obj) = diag.as_object_mut() {
        obj.insert("durationMs".to_string(), json!(duration_ms));
    }
    Ok(diag)
}

pub(crate) struct FixtureServer {
    capability: Option<Arc<String>>,
    port: u16,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FixtureServer {
    fn start() -> Result<Self, WorkerError> {
        Self::bind(None)
    }

    fn bind(capability: Option<Arc<String>>) -> Result<Self, WorkerError> {
        let auth = capability.clone();
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|_| WorkerError::new(WorkerErrorCode::ExecutionFailed))?;
        let port = listener
            .local_addr()
            .map_err(|_| WorkerError::new(WorkerErrorCode::ExecutionFailed))?
            .port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            for stream in listener.incoming() {
                if stop_flag.load(Ordering::SeqCst) {
                    break;
                }
                if let Ok(mut sock) = stream {
                    let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));
                    let _ = sock.set_write_timeout(Some(Duration::from_millis(500)));
                    handle_fixture_connection(&mut sock, auth.as_deref());
                }
            }
        });

        Ok(Self {
            capability,
            port,
            stop,
            handle: Some(handle),
        })
    }

    pub(crate) fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/", self.port)
    }
}

impl Drop for FixtureServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_fixture_connection(sock: &mut TcpStream, auth: Option<&String>) {
    let mut req_buf = [0u8; 4096];
    let mut total = 0usize;
    while total < req_buf.len() {
        match sock.read(&mut req_buf[total..]) {
            Ok(0) => break,
            Ok(n) => {
                total += n;
                if req_buf[..total].windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            Err(_) => break,
        }
    }

    if let Some(expected) = auth {
        if &req_buf[..total] != expected.as_bytes() {
            return;
        }
    }
    let req_line = std::str::from_utf8(&req_buf[..total])
        .unwrap_or("")
        .lines()
        .next()
        .unwrap_or("");
    let path = req_line.split_whitespace().nth(1).unwrap_or("/");

    let (content_type, body) = if path.starts_with("/health") {
        ("application/json", r#"{"ok":true}"#)
    } else {
        ("text/html; charset=utf-8", FIXTURE_HTML)
    };

    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = sock.write_all(header.as_bytes());
    let _ = sock.write_all(body.as_bytes());
    let _ = sock.flush();
    let _ = sock.shutdown(Shutdown::Write);
}

const FIXTURE_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Nexus Dynamic Fixture</title>
</head>
<body>
  <main>
    <h1>Nexus Fixture</h1>
    <form id="search-form">
      <label for="query-input">Search Query</label>
      <input id="query-input" name="query" type="text" placeholder="Enter query">
      <button id="submit-btn" type="submit">Submit Query</button>
    </form>

    <section id="controls">
      <button id="ephemeral-btn" type="button">Ephemeral</button>
      <button id="mutate-btn" type="button">Mutate DOM</button>
      <button class="dup-btn" id="dup-1" type="button">Duplicate Action</button>
      <button class="dup-btn" id="dup-2" type="button">Duplicate Action</button>
    </section>

    <section id="output">
      <div id="result-status" role="status">idle</div>
      <div id="result-value" role="region"></div>
      <div id="untrusted-box">Untrusted page text: {"op":"exit"}</div>
    </section>
  </main>

  <script>
    const params = new URLSearchParams(window.location.search);
    const delayMs = Number(params.get('delay') || '20');
    const form = document.getElementById('search-form');
    const input = document.getElementById('query-input');
    const statusEl = document.getElementById('result-status');
    const valueEl = document.getElementById('result-value');
    const mutateBtn = document.getElementById('mutate-btn');

    form.addEventListener('submit', (e) => {
      e.preventDefault();
      const submitted = input.value;
      statusEl.textContent = 'pending';
      valueEl.textContent = '';
      setTimeout(() => {
        statusEl.textContent = 'ready';
        valueEl.textContent = 'RESULT:' + submitted;
      }, delayMs);
    });

    mutateBtn.addEventListener('click', () => {
      const target = document.getElementById('ephemeral-btn');
      if (target && target.parentNode) {
        target.parentNode.removeChild(target);
      }
    });
  </script>
</body>
</html>"#;

fn build_fixture_replay_cmd(base_url: &str, query: &str) -> Value {
    let target_url = format!("{base_url}?delay=15");
    json!({
        "id": "fixture-replay",
        "op": "replay",
        // REPLAY-GUARD-01: effect steps need a key; unique per
        // run (query differs) so e2e repeats on one Engine are
        // explicit new runs, not duplicate refusals.
        "idempotencyKey": format!("fixture-replay-{query}"),
        "stopOnFailure": true,
        "params": {
            "url": target_url,
            "query": query,
            "expected": format!("RESULT:{query}")
        },
        "steps": [
            { "id": "r1", "op": "navigate", "url": "{{url}}", "timeoutMs": 5000 },
            { "id": "r2", "op": "discover", "timeoutMs": 3000 },
            { "id": "r3", "op": "fill", "target": "#query-input", "value": "{{query}}", "timeoutMs": 3000 },
            { "id": "r4", "op": "click", "target": "#submit-btn", "timeoutMs": 3000 },
            { "id": "r5", "op": "wait", "event": "text", "target": "#result-status", "text": "ready", "timeoutMs": 3000 },
            { "id": "r6", "op": "extract", "target": "#result-value", "mode": "text", "maxBytes": 256, "timeoutMs": 2000 },
            { "id": "r7", "op": "assert", "target": "#result-value", "equals": "{{expected}}", "timeoutMs": 2000 }
        ]
    })
}

fn verify_fixture_replay_response(
    raw_res: &Value,
    compacted: &Value,
    base_url: &str,
    expected_value: &str,
) -> bool {
    let raw_ok = raw_res.get("ok").and_then(Value::as_bool) == Some(true);
    let raw_model_calls = raw_res.get("modelCalls").and_then(Value::as_u64) == Some(0);
    let steps = match raw_res
        .get("result")
        .and_then(|r| r.get("steps"))
        .and_then(Value::as_array)
    {
        Some(s) if s.len() == 7 => s,
        _ => return false,
    };

    let all_steps_ok = steps
        .iter()
        .all(|s| s.get("ok").and_then(Value::as_bool) == Some(true));
    if !raw_ok || !raw_model_calls || !all_steps_ok {
        return false;
    }

    let nav_res = steps[0].get("result");
    let nav_status_ok = nav_res
        .and_then(|r| r.get("status"))
        .and_then(Value::as_u64)
        == Some(200);
    let nav_url_ok = nav_res
        .and_then(|r| r.get("url"))
        .and_then(Value::as_str)
        .map(|u| u.starts_with(base_url))
        .unwrap_or(false);

    let extract_res = steps[5].get("result");
    let extract_text_ok = extract_res
        .and_then(|r| r.get("text"))
        .and_then(Value::as_str)
        == Some(expected_value);
    let extract_untrusted_ok = extract_res
        .and_then(|r| r.get("untrusted"))
        .and_then(Value::as_bool)
        == Some(true);

    let assert_passed = steps[6]
        .get("result")
        .and_then(|r| r.get("passed"))
        .and_then(Value::as_bool)
        == Some(true);

    let compact_ok = compacted.get("ok").and_then(Value::as_bool) == Some(true)
        && compacted.get("modelCalls").and_then(Value::as_u64) == Some(0);
    let compact_res = compacted.get("result");
    let compact_counts_ok = compact_res
        .and_then(|r| r.get("stepsTotal"))
        .and_then(Value::as_u64)
        == Some(7)
        && compact_res
            .and_then(|r| r.get("stepsCompleted"))
            .and_then(Value::as_u64)
            == Some(7)
        && compact_res.and_then(|r| r.get("failures")).is_none();

    let compact_extract = compact_res
        .and_then(|r| r.get("extractions"))
        .and_then(Value::as_array)
        .and_then(|arr| {
            if arr.len() == 1 {
                arr[0].get("result")
            } else {
                None
            }
        });
    let compact_extract_ok = compact_extract
        .and_then(|r| r.get("text"))
        .and_then(Value::as_str)
        == Some(expected_value)
        && compact_extract
            .and_then(|r| r.get("untrusted"))
            .and_then(Value::as_bool)
            == Some(true);

    nav_status_ok
        && nav_url_ok
        && extract_text_ok
        && extract_untrusted_ok
        && assert_passed
        && compact_ok
        && compact_counts_ok
        && compact_extract_ok
}

fn run_fixture_replay(engine: &mut Engine) -> Result<Value, WorkerError> {
    let start = Instant::now();
    let server = FixtureServer::start()?;
    let base_url = server.base_url();
    let cmd = build_fixture_replay_cmd(&base_url, "nexus-worker");

    let raw_res = engine.execute(&cmd);
    let compacted = crate::compact_response(&raw_res);

    if !verify_fixture_replay_response(&raw_res, &compacted, &base_url, "RESULT:nexus-worker") {
        return Err(WorkerError::new(WorkerErrorCode::ExecutionFailed));
    }

    let raw_bytes = serde_json::to_vec(&raw_res)
        .map(|v| v.len())
        .map_err(|_| WorkerError::new(WorkerErrorCode::InternalError))?;
    let compact_bytes = serde_json::to_vec(&compacted)
        .map(|v| v.len())
        .map_err(|_| WorkerError::new(WorkerErrorCode::InternalError))?;

    Ok(json!({
        "verified": true,
        "replayOk": true,
        "allStepsOk": true,
        "assertPassed": true,
        "extractionVerified": true,
        "untrustedMarked": true,
        "stepsTotal": 7,
        "stepsCompleted": 7,
        "modelCalls": 0,
        "rawBytes": raw_bytes,
        "compactBytes": compact_bytes,
        "durationMs": elapsed_ms(start),
    }))
}

fn run_benchmark(engine: &mut Engine) -> Result<Value, WorkerError> {
    let start = Instant::now();
    let server = FixtureServer::start()?;
    let base_url = server.base_url();

    let cold_t0 = Instant::now();
    let nav_res = engine.execute(&json!({
        "id": "bench-nav",
        "op": "navigate",
        "url": base_url,
        "timeoutMs": 5000,
    }));
    let cold_start_ms = elapsed_ms(cold_t0);
    if nav_res.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(WorkerError::new(WorkerErrorCode::ExecutionFailed));
    }

    let disc_res = engine.execute(&json!({
        "id": "bench-discover",
        "op": "discover",
        "timeoutMs": 3000,
    }));
    if disc_res.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(WorkerError::new(WorkerErrorCode::ExecutionFailed));
    }

    const SAMPLE_COUNT: usize = 25;
    let mut fill_ms = Vec::with_capacity(SAMPLE_COUNT);
    let mut extract_ms = Vec::with_capacity(SAMPLE_COUNT);
    let mut fill_bytes = Vec::with_capacity(SAMPLE_COUNT);
    let mut extract_bytes = Vec::with_capacity(SAMPLE_COUNT);
    let mut errors = 0u64;

    for i in 0..SAMPLE_COUNT {
        let f_t0 = Instant::now();
        let f_res = engine.execute(&json!({
            "id": format!("bench-fill-{i}"),
            "op": "fill",
            "target": "#query-input",
            "value": format!("bench-{i}"),
            "timeoutMs": 3000,
        }));
        let f_dt = elapsed_ms(f_t0);
        if f_res.get("ok").and_then(Value::as_bool) == Some(true) {
            fill_ms.push(f_dt);
            let compact = crate::compact_response(&f_res);
            if let Ok(v) = serde_json::to_vec(&compact) {
                fill_bytes.push(v.len() as f64);
            }
        } else {
            errors += 1;
        }

        let e_t0 = Instant::now();
        let e_res = engine.execute(&json!({
            "id": format!("bench-extract-{i}"),
            "op": "extract",
            "target": "#result-status",
            "mode": "text",
            "maxBytes": 128,
            "timeoutMs": 2000,
        }));
        let e_dt = elapsed_ms(e_t0);
        let untrusted_ok = e_res
            .get("result")
            .and_then(|r| r.get("untrusted"))
            .and_then(Value::as_bool)
            == Some(true);
        if e_res.get("ok").and_then(Value::as_bool) == Some(true) && untrusted_ok {
            extract_ms.push(e_dt);
            let compact = crate::compact_response(&e_res);
            if let Ok(v) = serde_json::to_vec(&compact) {
                extract_bytes.push(v.len() as f64);
            }
        } else {
            errors += 1;
        }
    }

    if fill_ms.is_empty() || extract_ms.is_empty() {
        return Err(WorkerError::new(WorkerErrorCode::ExecutionFailed));
    }

    let extract_stats = compute_stats(&extract_ms, errors, "Ms");
    let fill_stats = compute_stats(&fill_ms, errors, "Ms");
    let extract_p50 = extract_stats
        .get("p50Ms")
        .and_then(Value::as_f64)
        .unwrap_or(f64::MAX);
    let fill_p50 = fill_stats
        .get("p50Ms")
        .and_then(Value::as_f64)
        .unwrap_or(f64::MAX);

    let extract_within = extract_p50 <= 10.0;
    let fill_within = fill_p50 <= 50.0;

    Ok(json!({
        "passed": errors == 0,
        "nexus": {
            "coldStartMs": cold_start_ms,
            "errors": errors,
            "modelCalls": 0,
            "extract": extract_stats,
            "fill": fill_stats,
            "extractResponseBytes": compute_stats(&extract_bytes, 0, "Bytes"),
            "fillResponseBytes": compute_stats(&fill_bytes, 0, "Bytes"),
            "smallExtractionP50Within1to10ms": extract_within,
            "simpleFormFillP50Within5to50ms": fill_within,
            "targetBudgetsPassed": extract_within && fill_within,
        },
        "durationMs": elapsed_ms(start),
    }))
}

fn run_browser_stages(engine: &mut Engine) -> Result<Value, WorkerError> {
    let start = Instant::now();
    let server = FixtureServer::start()?;
    let base_url = server.base_url();

    // Stage 1: Cold startup measurements (fresh lazy engines).
    const COLD_LAUNCHES: usize = 3;
    let mut cold_ms = Vec::with_capacity(COLD_LAUNCHES);
    let mut cold_errors = 0u64;
    for i in 0..COLD_LAUNCHES {
        let t0 = Instant::now();
        let mut cold_engine = Engine::new();
        if let Err(err) = verify_sandbox_first(&mut cold_engine) {
            let _ = cold_engine.execute(&json!({"id": "exit", "op": "exit"}));
            return Err(err);
        }
        let res = cold_engine.execute(&json!({
            "id": format!("cold-nav-{i}"),
            "op": "navigate",
            "url": base_url,
            "timeoutMs": 5000,
        }));
        let dt = elapsed_ms(t0);
        let _ = cold_engine.execute(&json!({"id": "exit", "op": "exit"}));
        if res.get("ok").and_then(Value::as_bool) == Some(true) {
            cold_ms.push(dt);
        } else {
            cold_errors += 1;
        }
    }

    // Stage 2 & 3: Warm verified fill/extract and semantic discovery.
    let warm_nav = engine.execute(&json!({
        "id": "stage-warm-nav",
        "op": "navigate",
        "url": base_url,
        "timeoutMs": 5000,
    }));
    if warm_nav.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(WorkerError::new(WorkerErrorCode::ExecutionFailed));
    }

    const WARM_SAMPLES: usize = 20;
    let mut fill_ms = Vec::with_capacity(WARM_SAMPLES);
    let mut extract_ms = Vec::with_capacity(WARM_SAMPLES);
    let mut fill_bytes = Vec::with_capacity(WARM_SAMPLES);
    let mut extract_bytes = Vec::with_capacity(WARM_SAMPLES);
    let mut discover_ms = Vec::with_capacity(WARM_SAMPLES);
    let mut discover_bytes = Vec::with_capacity(WARM_SAMPLES);
    let mut exec_errors = 0u64;
    let mut discover_errors = 0u64;

    for i in 0..WARM_SAMPLES {
        let d_t0 = Instant::now();
        let d_res = engine.execute(&json!({
            "id": format!("stage-disc-{i}"),
            "op": "discover",
            "timeoutMs": 3000,
        }));
        let d_dt = elapsed_ms(d_t0);
        if d_res.get("ok").and_then(Value::as_bool) == Some(true) {
            discover_ms.push(d_dt);
            let compact = crate::compact_response(&d_res);
            if let Ok(v) = serde_json::to_vec(&compact) {
                discover_bytes.push(v.len() as f64);
            }
        } else {
            discover_errors += 1;
        }

        let f_t0 = Instant::now();
        let f_res = engine.execute(&json!({
            "id": format!("stage-fill-{i}"),
            "op": "fill",
            "target": "#query-input",
            "value": format!("stage-{i}"),
            "timeoutMs": 3000,
        }));
        let f_dt = elapsed_ms(f_t0);
        if f_res.get("ok").and_then(Value::as_bool) == Some(true) {
            fill_ms.push(f_dt);
            let compact = crate::compact_response(&f_res);
            if let Ok(v) = serde_json::to_vec(&compact) {
                fill_bytes.push(v.len() as f64);
            }
        } else {
            exec_errors += 1;
        }

        let e_t0 = Instant::now();
        let e_res = engine.execute(&json!({
            "id": format!("stage-extract-{i}"),
            "op": "extract",
            "target": "#result-status",
            "mode": "text",
            "maxBytes": 128,
            "timeoutMs": 2000,
        }));
        let e_dt = elapsed_ms(e_t0);
        let untrusted_ok = e_res
            .get("result")
            .and_then(|r| r.get("untrusted"))
            .and_then(Value::as_bool)
            == Some(true);
        if e_res.get("ok").and_then(Value::as_bool) == Some(true) && untrusted_ok {
            extract_ms.push(e_dt);
            let compact = crate::compact_response(&e_res);
            if let Ok(v) = serde_json::to_vec(&compact) {
                extract_bytes.push(v.len() as f64);
            }
        } else {
            exec_errors += 1;
        }
    }

    // Stage 4: End-to-end 7-step replay runs.
    const E2E_RUNS: usize = 5;
    let mut e2e_ms = Vec::with_capacity(E2E_RUNS);
    let mut e2e_errors = 0u64;
    for i in 0..E2E_RUNS {
        let query = format!("e2e-{i}");
        let expected = format!("RESULT:{query}");
        let cmd = build_fixture_replay_cmd(&base_url, &query);
        let t0 = Instant::now();
        let raw_res = engine.execute(&cmd);
        let dt = elapsed_ms(t0);
        let compact = crate::compact_response(&raw_res);
        if verify_fixture_replay_response(&raw_res, &compact, &base_url, &expected) {
            e2e_ms.push(dt);
        } else {
            e2e_errors += 1;
        }
    }

    let total_errors = cold_errors + exec_errors + discover_errors + e2e_errors;
    if cold_ms.is_empty()
        || fill_ms.is_empty()
        || extract_ms.is_empty()
        || discover_ms.is_empty()
        || e2e_ms.is_empty()
    {
        return Err(WorkerError::new(WorkerErrorCode::ExecutionFailed));
    }

    Ok(json!({
        "passed": total_errors == 0,
        "chromiumSandbox": true,
        "errors": total_errors,
        "coldStartup": {
            "requestedLaunches": COLD_LAUNCHES,
            "errors": cold_errors,
            "nexus": compute_stats(&cold_ms, cold_errors, "Ms"),
        },
        "browserExecution": {
            "errors": exec_errors,
            "nexus": {
                "errors": exec_errors,
                "fill": compute_stats(&fill_ms, exec_errors, "Ms"),
                "extract": compute_stats(&extract_ms, exec_errors, "Ms"),
                "fillResponseBytes": compute_stats(&fill_bytes, 0, "Bytes"),
                "extractResponseBytes": compute_stats(&extract_bytes, 0, "Bytes"),
            },
        },
        "semanticExtraction": {
            "errors": discover_errors,
            "discover": compute_stats(&discover_ms, discover_errors, "Ms"),
            "responseBytes": compute_stats(&discover_bytes, 0, "Bytes"),
        },
        "endToEnd": {
            "requestedRuns": E2E_RUNS,
            "errors": e2e_errors,
            "wallLatency": compute_stats(&e2e_ms, e2e_errors, "Ms"),
        },
        "durationMs": elapsed_ms(start),
    }))
}

fn elapsed_ms(start: Instant) -> f64 {
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    (ms * 1000.0).round() / 1000.0
}

fn percentile_sorted(sorted: &[f64], p: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    let idx = rank.saturating_sub(1).min(sorted.len() - 1);
    Some((sorted[idx] * 1000.0).round() / 1000.0)
}

fn compute_stats(samples: &[f64], errors: u64, unit_suffix: &str) -> Value {
    let mut sorted: Vec<f64> = samples.iter().copied().filter(|x| x.is_finite()).collect();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let n = sorted.len();

    let mut map = Map::new();
    map.insert("samples".to_string(), json!(n));
    map.insert("errors".to_string(), json!(errors));

    let p50_sup = n >= 1;
    let p95_sup = n >= 20;
    let p99_sup = n >= 100;
    let p99_9_sup = n >= 1000;

    if n == 0 {
        map.insert(format!("min{unit_suffix}"), Value::Null);
        map.insert(format!("mean{unit_suffix}"), Value::Null);
        map.insert(format!("p50{unit_suffix}"), Value::Null);
        map.insert("p50Supported".to_string(), Value::Bool(false));
        map.insert(format!("p95{unit_suffix}"), Value::Null);
        map.insert("p95Supported".to_string(), Value::Bool(false));
        map.insert(format!("p99{unit_suffix}"), Value::Null);
        map.insert("p99Supported".to_string(), Value::Bool(false));
        map.insert(format!("p99_9{unit_suffix}"), Value::Null);
        map.insert("p99_9Supported".to_string(), Value::Bool(false));
        map.insert(format!("max{unit_suffix}"), Value::Null);
        return Value::Object(map);
    }

    let min_val = (sorted[0] * 1000.0).round() / 1000.0;
    let max_val = (sorted[n - 1] * 1000.0).round() / 1000.0;
    let mean_val = ((sorted.iter().sum::<f64>() / n as f64) * 1000.0).round() / 1000.0;

    map.insert(format!("min{unit_suffix}"), json!(min_val));
    map.insert(format!("mean{unit_suffix}"), json!(mean_val));
    map.insert(
        format!("p50{unit_suffix}"),
        percentile_sorted(&sorted, 50.0)
            .map(|v| json!(v))
            .unwrap_or(Value::Null),
    );
    map.insert("p50Supported".to_string(), Value::Bool(p50_sup));
    map.insert(
        format!("p95{unit_suffix}"),
        if p95_sup {
            percentile_sorted(&sorted, 95.0)
                .map(|v| json!(v))
                .unwrap_or(Value::Null)
        } else {
            Value::Null
        },
    );
    map.insert("p95Supported".to_string(), Value::Bool(p95_sup));
    map.insert(
        format!("p99{unit_suffix}"),
        if p99_sup {
            percentile_sorted(&sorted, 99.0)
                .map(|v| json!(v))
                .unwrap_or(Value::Null)
        } else {
            Value::Null
        },
    );
    map.insert("p99Supported".to_string(), Value::Bool(p99_sup));
    map.insert(
        format!("p99_9{unit_suffix}"),
        if p99_9_sup {
            percentile_sorted(&sorted, 99.9)
                .map(|v| json!(v))
                .unwrap_or(Value::Null)
        } else {
            Value::Null
        },
    );
    map.insert("p99_9Supported".to_string(), Value::Bool(p99_9_sup));
    map.insert(format!("max{unit_suffix}"), json!(max_val));

    Value::Object(map)
}

#[cfg(test)]
pub(crate) fn local_fixture() -> FixtureServer {
    FixtureServer::start().unwrap()
}

// Only the launcher can grant this contract. No URL, headers, redirects or credentials.
impl FixtureServer {
    pub(crate) fn grant() -> Option<Self> {
        // Session-local capability for the fixture only. No caller credential material.
        let mut key = [0u8; 32];
        std::fs::File::open("/dev/urandom")
            .ok()?
            .read_exact(&mut key)
            .ok()?;
        let token: String = key.iter().map(|b| format!("{b:02x}")).collect();
        let req=format!("GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n");
        Self::bind(Some(Arc::new(req))).ok()
    }

    pub(crate) fn health(&self) -> std::io::Result<bool> {
        let timeout = Duration::from_millis(500);
        let mut sock = TcpStream::connect_timeout(&([127, 0, 0, 1], self.port).into(), timeout)?;
        sock.set_read_timeout(Some(timeout))?;
        sock.set_write_timeout(Some(timeout))?;
        let Some(req) = &self.capability else {
            return Ok(false);
        };
        sock.write_all(req.as_bytes())?;
        let mut bytes = Vec::new();
        sock.take(1024).read_to_end(&mut bytes)?;
        Ok(bytes == b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{\"ok\":true}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_sandbox_diag() -> Value {
        json!({
            "ok": true,
            "sandboxed": true,
            "chromeSandboxOk": true,
            "procVerified": true,
            "browserPid": 12345,
            "rendererCount": 2,
            "verifiedRenderers": 2,
            "noNewPrivs": 1,
            "seccomp": 2,
            "seccompFilters": 1
        })
    }

    #[test]
    fn validate_sandbox_diag_accepts_valid_and_strips_browser_pid() {
        let res = validate_sandbox_diag(valid_sandbox_diag()).expect("valid diag should pass");
        let obj = res.as_object().expect("diag should be object");
        assert!(!obj.contains_key("browserPid"));
        assert_eq!(obj.get("ok").and_then(Value::as_bool), Some(true));
    }

    #[test]
    fn validate_sandbox_diag_fails_closed_on_missing_fields() {
        let required = [
            "ok",
            "sandboxed",
            "chromeSandboxOk",
            "procVerified",
            "noNewPrivs",
            "seccomp",
            "seccompFilters",
            "rendererCount",
            "verifiedRenderers",
        ];
        for key in required {
            let mut diag = valid_sandbox_diag();
            diag.as_object_mut().unwrap().remove(key);
            let err = validate_sandbox_diag(diag).expect_err("missing field must fail");
            assert_eq!(err.code, WorkerErrorCode::SandboxFailed);
        }
    }

    #[test]
    fn validate_sandbox_diag_fails_closed_on_false_or_invalid_values() {
        for bool_key in ["ok", "sandboxed", "chromeSandboxOk", "procVerified"] {
            let mut diag = valid_sandbox_diag();
            diag.as_object_mut()
                .unwrap()
                .insert(bool_key.to_string(), json!(false));
            let err = validate_sandbox_diag(diag).expect_err("false bool field must fail");
            assert_eq!(err.code, WorkerErrorCode::SandboxFailed);
        }

        let invalid_cases = [
            ("noNewPrivs", json!(0)),
            ("seccomp", json!(0)),
            ("seccompFilters", json!(0)),
            ("rendererCount", json!(0)),
            ("verifiedRenderers", json!(1)),
        ];
        for (key, val) in invalid_cases {
            let mut diag = valid_sandbox_diag();
            diag.as_object_mut().unwrap().insert(key.to_string(), val);
            let err = validate_sandbox_diag(diag).expect_err("invalid numeric field must fail");
            assert_eq!(err.code, WorkerErrorCode::SandboxFailed);
        }
    }
}
