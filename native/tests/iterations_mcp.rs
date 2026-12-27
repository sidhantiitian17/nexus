//! Real-binary stdio MCP tests for native Rust iterative research control.
//!
//! Spawns the actual `nexus` binary over stdin/stdout JSON-RPC 2.0 against
//! an isolated `NEXUS_HOME` temp directory per test.
//!
//! Covers:
//! - opt-in discovery & strict schema (no agent/path/grant/op/id/score/override)
//! - iteration IDs, prior snapshots, unresolved questions carried forward, convergence
//! - max-iterations exhaustion cap
//! - persisted research budget cap (reservation refusal + spend exhaustion + reload)
//! - no-progress / stagnation detection ignoring noise notes
//! - pinned agent assignment & duplicate prevention (incl. active ledger leases)
//! - unresolved critical signals blocking convergence & carrying forward across iterations
//! - interruption recovery across process restart (no auto-retry)
//! - explicit cancellation stopping further steps & surviving restart
//! - HMAC tamper fails closed

use ring::hmac::{self, Key, HMAC_SHA256};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

const ALL_ITERATION_TOOLS: &[&str] = &[
    "nexus_research_iteration_step",
    "nexus_research_iteration_assign",
    "nexus_research_iteration_cancel",
    "nexus_research_iteration_status",
];

const WRITE_ITERATION_TOOLS: &[&str] = &[
    "nexus_research_iteration_step",
    "nexus_research_iteration_assign",
    "nexus_research_iteration_cancel",
];

struct Kill(Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Mcp {
    child: Kill,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    id: u64,
}

impl Mcp {
    fn spawn(home: &Path, args: &[&str]) -> Self {
        let mut c = Command::new(env!("CARGO_BIN_EXE_nexus"));
        c.args(args)
            .env("NEXUS_HOME", home)
            .env("HOME", home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // SAFETY: geteuid has no preconditions.
        if unsafe { libc::geteuid() } == 0 {
            c.uid(65_534).gid(65_534);
        }
        let mut child = c.spawn().expect("spawn nexus");
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut m = Self {
            child: Kill(child),
            input,
            output,
            id: 0,
        };
        let hello = m.rpc(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "iterations-test", "version": "0"}
            }),
        );
        assert!(hello.get("result").is_some(), "initialize failed: {hello}");
        writeln!(
            m.input,
            "{}",
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
        )
        .unwrap();
        m.input.flush().unwrap();
        m
    }

    fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let msg = json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params});
        writeln!(self.input, "{msg}").unwrap();
        self.input.flush().unwrap();
        let mut line = String::new();
        let n = self.output.read_line(&mut line).unwrap();
        assert!(n > 0, "EOF waiting for {method}");
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("bad JSON for {method}: {line:?}"))
    }

    fn list_tools(&mut self) -> Vec<Value> {
        let r = self.rpc("tools/list", json!({}));
        r["result"]["tools"].as_array().unwrap().clone()
    }

    fn call(&mut self, name: &str, arguments: Value) -> (bool, Value) {
        let r = self.rpc("tools/call", json!({"name": name, "arguments": arguments}));
        assert!(r.get("result").is_some(), "unexpected rpc error: {r}");
        let is_err = r["result"]["isError"].as_bool().unwrap_or(false);
        let text = r["result"]["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(text).expect("tool JSON reply");
        (is_err, parsed)
    }

    fn close(mut self) {
        drop(self.input);
        let _ = self.child.0.wait();
    }

    fn kill_hard(mut self) {
        let _ = self.child.0.kill();
        let _ = self.child.0.wait();
    }
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    to_hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref())
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn fresh_home() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        let c_path = std::ffi::CString::new(dir.path().to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::chown(c_path.as_ptr(), 65_534, 65_534) }, 0);
    }
    dir
}

fn make_private_owned(path: &Path) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        let c_path = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::chown(c_path.as_ptr(), 65_534, 65_534) }, 0);
    }
}

fn seed_extract(home: &Path, url: &str, body: &str) -> String {
    let key_path = home.join("state.key");
    let key = if key_path.exists() {
        from_hex(std::fs::read_to_string(&key_path).unwrap().trim())
    } else {
        let k = vec![0x42u8; 32];
        std::fs::write(&key_path, to_hex(&k)).unwrap();
        make_private_owned(&key_path);
        k
    };
    let hmac_key = Key::new(HMAC_SHA256, &key);
    let reg_path = home.join("extracts.jsonl");
    let prev = if reg_path.exists() {
        let content = std::fs::read_to_string(&reg_path).unwrap();
        let last = content
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap();
        let v: Value = serde_json::from_str(last).unwrap();
        v["mac"].as_str().unwrap().to_string()
    } else {
        to_hex(hmac::sign(&hmac_key, b"nexus-state-genesis-v1:extracts").as_ref())
    };
    let hash = sha256_hex(body.as_bytes());
    let ts = now_unix();
    let canonical = format!(
        "{{\"hash\":{},\"url\":{},\"ts\":{},\"bytes\":{},\"truncated\":{},\"prev\":{}}}",
        serde_json::to_string(&hash).unwrap(),
        serde_json::to_string(&url).unwrap(),
        ts,
        body.len(),
        false,
        serde_json::to_string(&prev).unwrap()
    );
    let prev_bytes = from_hex(&prev);
    let mut msg = Vec::with_capacity(prev_bytes.len() + canonical.len());
    msg.extend_from_slice(&prev_bytes);
    msg.extend_from_slice(canonical.as_bytes());
    let mac = to_hex(hmac::sign(&hmac_key, &msg).as_ref());
    let line = format!(
        "{{\"hash\":{},\"url\":{},\"ts\":{},\"bytes\":{},\"truncated\":{},\"prev\":{},\"mac\":{}}}\n",
        serde_json::to_string(&hash).unwrap(),
        serde_json::to_string(&url).unwrap(),
        ts,
        body.len(),
        false,
        serde_json::to_string(&prev).unwrap(),
        serde_json::to_string(&mac).unwrap()
    );
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&reg_path)
        .unwrap();
    f.write_all(line.as_bytes()).unwrap();
    f.sync_all().unwrap();
    make_private_owned(&reg_path);
    hash
}

fn ok_result(m: &mut Mcp, name: &str, args: Value) -> Value {
    let (is_err, reply) = m.call(name, args);
    assert!(!is_err, "{name} failed unexpectedly: {reply}");
    assert_eq!(reply["ok"], true, "{name}: {reply}");
    reply["result"].clone()
}

fn err_code(m: &mut Mcp, name: &str, args: Value) -> String {
    let (is_err, reply) = m.call(name, args);
    assert!(is_err, "{name} unexpectedly succeeded: {reply}");
    reply["error"]["code"].as_str().unwrap().to_string()
}

#[test]
fn opt_in_discovery_and_strict_schema() {
    let home = fresh_home();

    // Default `--mcp` hides all iteration tools.
    let mut def = Mcp::spawn(home.path(), &["--mcp"]);
    let names: Vec<String> = def
        .list_tools()
        .into_iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    for t in ALL_ITERATION_TOOLS {
        assert!(!names.contains(&t.to_string()), "default leaked {t}");
    }
    assert_eq!(
        err_code(&mut def, "nexus_research_iteration_status", json!({})),
        "UNSUPPORTED_OP"
    );
    def.close();

    // Read-only `--mcp --research` exposes only status and refuses writes.
    let mut ro = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    let names: Vec<String> = ro
        .list_tools()
        .into_iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    assert!(names.contains(&"nexus_research_iteration_status".to_string()));
    for t in WRITE_ITERATION_TOOLS {
        assert!(!names.contains(&t.to_string()), "read-only leaked {t}");
        assert_eq!(err_code(&mut ro, t, json!({})), "RESEARCH_AGENT_REQUIRED");
    }
    ro.close();

    // Write-enabled exposes all 4 with strict closed schemas.
    let mut rw = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alpha"],
    );
    let tools = rw.list_tools();
    for name in ALL_ITERATION_TOOLS {
        let t = tools
            .iter()
            .find(|t| t["name"] == *name)
            .unwrap_or_else(|| panic!("missing tool {name}"));
        let schema = &t["inputSchema"];
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["additionalProperties"], false);
        let props = schema["properties"].as_object().unwrap();
        for bad in [
            "path",
            "ledgerPath",
            "grant",
            "bundle",
            "op",
            "id",
            "agent",
            "score",
            "override",
            "ignoreSignals",
            "allowPartial",
        ] {
            assert!(!props.contains_key(bad), "{name} exposes {bad}");
        }
    }
    // Strict RPC rejects spoofed agent argument.
    let r = rw.rpc(
        "tools/call",
        json!({
            "name": "nexus_research_iteration_assign",
            "arguments": {"scope": "https://a.example/x", "agent": "spoof"}
        }),
    );
    assert!(r.get("error").is_some(), "spoofed agent must fail: {r}");
    rw.close();
}

#[test]
fn iteration_convergence_snapshots_and_question_carry_forward() {
    let home = fresh_home();
    let h1 = seed_extract(home.path(), "https://a.example/r1", "alpha evidence one");
    let h2 = seed_extract(home.path(), "https://b.example/r2", "beta evidence two");

    let mut alpha = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alpha"],
    );
    let mut beta = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "beta"],
    );

    let open1 = ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({
            "action": "open",
            "expectedIteration": 0,
            "maxIterations": 4,
            "budgetUnits": 100,
            "maxNoProgress": 2,
            "questions": ["What is X?"]
        }),
    );
    assert_eq!(open1["iterationId"], "iter-0001");
    assert_eq!(open1["iteration"], 1);
    assert_eq!(open1["runState"], "OPEN");
    assert!(open1["priorSnapshot"]["snapshotHash"].is_string());

    let fact = ok_result(
        &mut alpha,
        "nexus_research_fact",
        json!({
            "scope": "https://a.example/r1",
            "text": "X equals 42",
            "citationUrl": "https://a.example/r1",
            "extractHash": h1
        }),
    );
    let fact_seq = fact["note"]["seq"].as_u64().unwrap();

    let done1 = ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({
            "action": "complete",
            "expectedIteration": 1,
            "iterationId": "iter-0001",
            "budgetSpend": 15
        }),
    );
    assert_eq!(done1["progressMade"], true);
    assert_eq!(done1["noProgressRounds"], 0);
    assert_eq!(done1["stopReason"], Value::Null);
    assert_eq!(done1["runState"], "BETWEEN_ITERATIONS");
    assert_eq!(done1["budgetUsed"], 15);
    assert_eq!(done1["budgetRemaining"], 85);
    let snap1_hash = done1["postSnapshot"]["snapshotHash"]
        .as_str()
        .unwrap()
        .to_string();

    // Iteration 2 carries forward priorSnapshot and unresolved question.
    let open2 = ok_result(
        &mut beta,
        "nexus_research_iteration_step",
        json!({
            "action": "open",
            "expectedIteration": 1
        }),
    );
    assert_eq!(open2["iterationId"], "iter-0002");
    assert_eq!(open2["priorSnapshot"]["snapshotHash"], snap1_hash);
    assert_eq!(
        open2["carriedForward"]["unresolvedQuestions"],
        json!(["What is X?"])
    );

    ok_result(
        &mut beta,
        "nexus_research_corroborate",
        json!({
            "targetSeq": fact_seq,
            "citationUrl": "https://b.example/r2",
            "extractHash": h2
        }),
    );

    let done2 = ok_result(
        &mut beta,
        "nexus_research_iteration_step",
        json!({
            "action": "complete",
            "expectedIteration": 2,
            "iterationId": "iter-0002",
            "budgetSpend": 10,
            "resolvedQuestions": ["What is X?"],
            "rationale": "Corroborated X=42 from independent host"
        }),
    );
    assert_eq!(done2["converged"], true);
    assert_eq!(done2["stopReason"], "CONVERGED");
    assert_eq!(done2["runState"], "STOPPED");
    assert_eq!(done2["budgetUsed"], 25);
    assert_eq!(done2["carriedForward"]["unresolvedQuestions"], json!([]));

    // Cannot open after deterministic stop.
    assert_eq!(
        err_code(
            &mut alpha,
            "nexus_research_iteration_step",
            json!({"action": "open", "expectedIteration": 2})
        ),
        "ITERATION_STOPPED"
    );

    alpha.close();
    beta.close();
}

#[test]
fn exhaustion_max_iterations_cap() {
    let home = fresh_home();
    let h1 = seed_extract(home.path(), "https://a.example/f1", "fact body one");
    let h2 = seed_extract(home.path(), "https://b.example/f2", "fact body two");

    let mut alpha = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alpha"],
    );

    ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({
            "action": "open",
            "expectedIteration": 0,
            "maxIterations": 2,
            "budgetUnits": 500,
            "maxNoProgress": 5
        }),
    );
    ok_result(
        &mut alpha,
        "nexus_research_fact",
        json!({
            "scope": "https://a.example/f1",
            "text": "Fact 1",
            "citationUrl": "https://a.example/f1",
            "extractHash": h1
        }),
    );
    let done1 = ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({
            "action": "complete",
            "expectedIteration": 1,
            "iterationId": "iter-0001",
            "budgetSpend": 10
        }),
    );
    assert_eq!(done1["stopReason"], Value::Null);
    assert_eq!(done1["iterationsRemaining"], 1);

    ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({"action": "open", "expectedIteration": 1}),
    );
    ok_result(
        &mut alpha,
        "nexus_research_fact",
        json!({
            "scope": "https://b.example/f2",
            "text": "Fact 2",
            "citationUrl": "https://b.example/f2",
            "extractHash": h2
        }),
    );
    let done2 = ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({
            "action": "complete",
            "expectedIteration": 2,
            "iterationId": "iter-0002",
            "budgetSpend": 10
        }),
    );
    assert_eq!(done2["progressMade"], true);
    assert_eq!(done2["converged"], false);
    assert_eq!(done2["stopReason"], "MAX_ITERATIONS_EXHAUSTED");
    assert_eq!(done2["runState"], "STOPPED");
    assert_eq!(done2["iterationsRemaining"], 0);

    assert_eq!(
        err_code(
            &mut alpha,
            "nexus_research_iteration_step",
            json!({"action": "open", "expectedIteration": 2})
        ),
        "ITERATION_STOPPED"
    );
    let st = ok_result(&mut alpha, "nexus_research_iteration_status", json!({}));
    assert_eq!(st["iteration"], 2);
    assert_eq!(st["stopReason"], "MAX_ITERATIONS_EXHAUSTED");
    alpha.close();
}

#[test]
fn exhaustion_budget_cap_and_reservation_persistence() {
    let home = fresh_home();
    let h1 = seed_extract(home.path(), "https://a.example/b1", "budget fact one");

    let mut alpha = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alpha"],
    );

    ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({
            "action": "open",
            "expectedIteration": 0,
            "maxIterations": 5,
            "budgetUnits": 50,
            "maxNoProgress": 5,
            "budgetSpend": 20
        }),
    );
    // Reserve exceeding remaining (50 - 20 = 30) is refused.
    assert_eq!(
        err_code(
            &mut alpha,
            "nexus_research_iteration_assign",
            json!({
                "scope": "https://a.example/b1",
                "budgetReserve": 31
            })
        ),
        "ITERATION_BUDGET_EXHAUSTED"
    );
    ok_result(
        &mut alpha,
        "nexus_research_iteration_assign",
        json!({
            "scope": "https://a.example/b1",
            "budgetReserve": 25
        }),
    );
    ok_result(
        &mut alpha,
        "nexus_research_fact",
        json!({
            "scope": "https://a.example/b1",
            "text": "Budgeted finding",
            "citationUrl": "https://a.example/b1",
            "extractHash": h1
        }),
    );
    let done1 = ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({
            "action": "complete",
            "expectedIteration": 1,
            "iterationId": "iter-0001",
            "budgetSpend": 30
        }),
    );
    assert_eq!(done1["budgetUsed"], 50);
    assert_eq!(done1["budgetRemaining"], 0);
    assert_eq!(done1["stopReason"], "BUDGET_EXHAUSTED");
    assert_eq!(done1["runState"], "STOPPED");
    alpha.close();

    // Restart process: persisted budget stop survives.
    let mut ro = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    let st = ok_result(&mut ro, "nexus_research_iteration_status", json!({}));
    assert_eq!(st["budgetUnits"], 50);
    assert_eq!(st["budgetUsed"], 50);
    assert_eq!(st["budgetRemaining"], 0);
    assert_eq!(st["stopReason"], "BUDGET_EXHAUSTED");
    assert_eq!(st["runState"], "STOPPED");
    ro.close();
}

#[test]
fn stagnation_no_progress_ignores_noise_notes() {
    let home = fresh_home();
    let mut alpha = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alpha"],
    );

    ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({
            "action": "open",
            "expectedIteration": 0,
            "maxIterations": 6,
            "budgetUnits": 500,
            "maxNoProgress": 2
        }),
    );
    ok_result(
        &mut alpha,
        "nexus_research_note",
        json!({
            "kind": "OBSERVED",
            "scope": "https://noise.example/1",
            "text": "noisy observation without evidence"
        }),
    );
    let done1 = ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({
            "action": "complete",
            "expectedIteration": 1,
            "iterationId": "iter-0001",
            "budgetSpend": 5
        }),
    );
    assert_eq!(done1["progressMade"], false);
    assert_eq!(done1["noProgressRounds"], 1);
    assert_eq!(done1["stopReason"], Value::Null);

    ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({"action": "open", "expectedIteration": 1}),
    );
    ok_result(
        &mut alpha,
        "nexus_research_note",
        json!({
            "kind": "OBSERVED",
            "scope": "https://noise.example/2",
            "text": "another noisy observation"
        }),
    );
    let done2 = ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({
            "action": "complete",
            "expectedIteration": 2,
            "iterationId": "iter-0002",
            "budgetSpend": 5
        }),
    );
    assert_eq!(done2["progressMade"], false);
    assert_eq!(done2["noProgressRounds"], 2);
    assert_eq!(done2["stopReason"], "STAGNATION");
    assert_eq!(done2["runState"], "STOPPED");
    alpha.close();
}

#[test]
fn duplicate_assignments_and_pinned_agent_enforced() {
    let home = fresh_home();
    let mut alpha = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alpha"],
    );
    let mut beta = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "beta"],
    );

    ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({
            "action": "open",
            "expectedIteration": 0,
            "maxIterations": 4,
            "budgetUnits": 200
        }),
    );

    let a1 = ok_result(
        &mut alpha,
        "nexus_research_iteration_assign",
        json!({
            "scope": "https://Source-A.Example:443/doc/?b=2&a=1",
            "question": "What is  Q1?"
        }),
    );
    assert_eq!(a1["agent"], "alpha");
    assert_eq!(a1["iterationId"], "iter-0001");

    // Same agent canonical duplicate refused.
    assert_eq!(
        err_code(
            &mut alpha,
            "nexus_research_iteration_assign",
            json!({
                "scope": "https://source-a.example/doc?a=1&b=2",
                "question": "what is q1?"
            })
        ),
        "ITERATION_DUPLICATE_ASSIGNMENT"
    );

    // Different agent duplicate in same iteration refused.
    assert_eq!(
        err_code(
            &mut beta,
            "nexus_research_iteration_assign",
            json!({
                "scope": "https://source-a.example/doc?a=1&b=2",
                "question": "what is q1?"
            })
        ),
        "ITERATION_DUPLICATE_ASSIGNMENT"
    );

    // Active ledger claim held by alpha blocks beta assignment.
    ok_result(
        &mut alpha,
        "nexus_research_claim",
        json!({
            "scope": "https://claimed.example/page",
            "question": "lease test"
        }),
    );
    assert_eq!(
        err_code(
            &mut beta,
            "nexus_research_iteration_assign",
            json!({
                "scope": "https://claimed.example/page",
                "question": "lease test"
            })
        ),
        "ITERATION_DUPLICATE_ASSIGNMENT"
    );

    alpha.close();
    beta.close();
}

#[test]
fn unresolved_critical_signals_block_convergence_and_carry_forward() {
    let home = fresh_home();
    let h1 = seed_extract(home.path(), "https://a.example/s1", "signal fact one");
    let h2 = seed_extract(home.path(), "https://b.example/s2", "signal fact two");
    let h3 = seed_extract(home.path(), "https://c.example/s3", "signal resolution");

    let mut alpha = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alpha"],
    );
    let mut beta = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "beta"],
    );

    let fact = ok_result(
        &mut alpha,
        "nexus_research_fact",
        json!({
            "scope": "https://a.example/s1",
            "text": "Primary metric is 99",
            "citationUrl": "https://a.example/s1",
            "extractHash": h1
        }),
    );
    let fact_seq = fact["note"]["seq"].as_u64().unwrap();
    ok_result(
        &mut beta,
        "nexus_research_corroborate",
        json!({
            "targetSeq": fact_seq,
            "citationUrl": "https://b.example/s2",
            "extractHash": h2
        }),
    );

    let sig = ok_result(
        &mut beta,
        "nexus_research_signal_create",
        json!({
            "kind": "CONTRADICTION",
            "severity": "CRITICAL",
            "scope": "https://a.example/s1",
            "text": "Critical conflict with audit appendix",
            "factRefs": [fact_seq]
        }),
    );
    let sig_seq = sig["signal"]["seq"].as_u64().unwrap();

    let open1 = ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({
            "action": "open",
            "expectedIteration": 0,
            "maxIterations": 4,
            "budgetUnits": 200
        }),
    );
    assert_eq!(open1["criticalBlocked"], true);
    assert_eq!(
        open1["carriedForward"]["criticalSignalSeqs"],
        json!([sig_seq])
    );

    // Acknowledging never clears critical blocker.
    ok_result(
        &mut alpha,
        "nexus_research_signal_update",
        json!({
            "signalSeq": sig_seq,
            "status": "ACKNOWLEDGED",
            "text": "investigating"
        }),
    );
    let done1 = ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({
            "action": "complete",
            "expectedIteration": 1,
            "iterationId": "iter-0001",
            "budgetSpend": 10
        }),
    );
    assert_eq!(done1["converged"], false);
    assert_eq!(done1["criticalBlocked"], true);
    assert_eq!(done1["stopReason"], Value::Null);

    // Iteration 2 still carries forward the critical signal.
    let open2 = ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({"action": "open", "expectedIteration": 1}),
    );
    assert_eq!(
        open2["carriedForward"]["criticalSignalSeqs"],
        json!([sig_seq])
    );

    // Resolve with bound evidence.
    ok_result(
        &mut beta,
        "nexus_research_signal_update",
        json!({
            "signalSeq": sig_seq,
            "status": "RESOLVED",
            "text": "Resolved by audit appendix extract",
            "citationUrl": "https://c.example/s3",
            "extractHash": h3
        }),
    );
    let done2 = ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({
            "action": "complete",
            "expectedIteration": 2,
            "iterationId": "iter-0002",
            "budgetSpend": 10
        }),
    );
    assert_eq!(done2["converged"], true);
    assert_eq!(done2["criticalBlocked"], false);
    assert_eq!(done2["stopReason"], "CONVERGED");

    alpha.close();
    beta.close();
}

fn cli_digest(home: &Path, budget_bytes: usize) -> Value {
    let mut c = Command::new(env!("CARGO_BIN_EXE_nexus"));
    c.arg("ledger")
        .arg("digest")
        .arg("--budget-bytes")
        .arg(budget_bytes.to_string())
        .env("NEXUS_HOME", home)
        .env("HOME", home);
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        c.uid(65_534).gid(65_534);
    }
    let out = c.output().expect("run nexus ledger digest");
    assert!(
        out.status.success(),
        "cli digest failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let line = String::from_utf8(out.stdout).unwrap();
    let v: Value = serde_json::from_str(line.trim()).expect("cli digest JSON");
    assert_eq!(v["ok"], true, "{v}");
    v["result"].clone()
}

fn assert_all_convergence_surfaces(home: &Path, m: &mut Mcp, expected: bool) -> Value {
    let cli = cli_digest(home, 8192);
    let dig = ok_result(m, "nexus_research_digest", json!({"budgetBytes": 8192}));
    let st = ok_result(m, "nexus_research_status", json!({"budgetBytes": 8192}));
    let conv = ok_result(
        m,
        "nexus_research_convergence",
        json!({"budgetBytes": 8192}),
    );
    let iter_st = ok_result(m, "nexus_research_iteration_status", json!({}));

    assert_eq!(cli["ready"], expected, "cli digest mismatch: {cli}");
    assert_eq!(dig["ready"], expected, "mcp digest mismatch: {dig}");
    assert_eq!(st["ready"], expected, "mcp status mismatch: {st}");
    assert_eq!(
        conv["converged"], expected,
        "convergence.converged mismatch: {conv}"
    );
    assert_eq!(
        conv["ready"], expected,
        "convergence.ready mismatch: {conv}"
    );
    assert_eq!(
        iter_st["converged"], expected,
        "iteration status mismatch: {iter_st}"
    );
    conv
}

#[test]
fn pending_questions_align_all_convergence_surfaces() {
    let home = fresh_home();
    let h1 = seed_extract(home.path(), "https://a.example/align1", "align body one");
    let h2 = seed_extract(home.path(), "https://b.example/align2", "align body two");

    let mut alpha = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alpha"],
    );
    let mut beta = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "beta"],
    );

    // Corroborate a fact first so facts/claims/docs/signals all pass.
    let fact = ok_result(
        &mut alpha,
        "nexus_research_fact",
        json!({
            "scope": "https://a.example/align1",
            "text": "Aligned metric is 7",
            "citationUrl": "https://a.example/align1",
            "extractHash": h1
        }),
    );
    let fact_seq = fact["note"]["seq"].as_u64().unwrap();
    ok_result(
        &mut beta,
        "nexus_research_corroborate",
        json!({
            "targetSeq": fact_seq,
            "citationUrl": "https://b.example/align2",
            "extractHash": h2
        }),
    );

    // Legacy baseline without iteration events stays converged with no extended wrapper.
    let conv_base = assert_all_convergence_surfaces(home.path(), &mut alpha, true);
    assert_eq!(conv_base["hasExtendedEvents"], false);
    let dig_base = ok_result(&mut alpha, "nexus_research_digest", json!({}));
    assert!(dig_base.get("convergence").is_none(), "{dig_base}");
    let st_base = ok_result(&mut alpha, "nexus_research_status", json!({}));
    assert!(st_base.get("convergence").is_none(), "{st_base}");

    // Open iteration with pending question -> ALL surfaces must block with UNRESOLVED_ITERATION_QUESTIONS.
    let open1 = ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({
            "action": "open",
            "expectedIteration": 0,
            "maxIterations": 4,
            "budgetUnits": 100,
            "maxNoProgress": 3,
            "questions": ["Verify footnote 4"]
        }),
    );
    assert_eq!(open1["converged"], false);
    assert_eq!(open1["priorSnapshot"]["blockerCount"], 1);

    let conv_open = assert_all_convergence_surfaces(home.path(), &mut alpha, false);
    assert_eq!(conv_open["hasExtendedEvents"], true);
    let codes: Vec<&str> = conv_open["blockers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["code"].as_str().unwrap())
        .collect();
    assert_eq!(codes, vec!["UNRESOLVED_ITERATION_QUESTIONS"]);

    // Closing the last pending question converges in the SAME step, and all surfaces agree.
    let done1 = ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({
            "action": "complete",
            "expectedIteration": 1,
            "iterationId": "iter-0001",
            "budgetSpend": 5,
            "resolvedQuestions": ["Verify footnote 4"],
            "rationale": "Checked against corroborated fact"
        }),
    );
    assert_eq!(done1["converged"], true);
    assert_eq!(done1["postSnapshot"]["blockerCount"], 0);
    assert_eq!(done1["stopReason"], "CONVERGED");
    assert_eq!(done1["runState"], "STOPPED");
    let conv_done = assert_all_convergence_surfaces(home.path(), &mut alpha, true);
    assert_eq!(conv_done["blockerCount"], 0);

    alpha.close();
    beta.close();
}

#[test]
fn expiry_only_does_not_defeat_stagnation() {
    let home = fresh_home();
    let mut alpha = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alpha"],
    );

    // Seed two expirable LOW FOLLOW_UP signals with zero facts (so expiry does not trigger CONVERGED).
    let s1 = ok_result(
        &mut alpha,
        "nexus_research_signal_create",
        json!({
            "kind": "FOLLOW_UP",
            "severity": "LOW",
            "scope": "https://exp.example/1",
            "text": "Low follow-up one"
        }),
    );
    let s1_seq = s1["signal"]["seq"].as_u64().unwrap();
    let s2 = ok_result(
        &mut alpha,
        "nexus_research_signal_create",
        json!({
            "kind": "FOLLOW_UP",
            "severity": "LOW",
            "scope": "https://exp.example/2",
            "text": "Low follow-up two"
        }),
    );
    let s2_seq = s2["signal"]["seq"].as_u64().unwrap();

    ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({
            "action": "open",
            "expectedIteration": 0,
            "maxIterations": 6,
            "budgetUnits": 100,
            "maxNoProgress": 2
        }),
    );
    ok_result(
        &mut alpha,
        "nexus_research_signal_update",
        json!({
            "signalSeq": s1_seq,
            "status": "EXPIRED",
            "text": "expired without evidence"
        }),
    );
    let done1 = ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({
            "action": "complete",
            "expectedIteration": 1,
            "iterationId": "iter-0001",
            "budgetSpend": 5
        }),
    );
    assert_eq!(done1["progressMade"], false);
    assert_eq!(done1["noProgressRounds"], 1);
    assert_eq!(done1["stopReason"], Value::Null);

    ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({"action": "open", "expectedIteration": 1}),
    );
    ok_result(
        &mut alpha,
        "nexus_research_signal_update",
        json!({
            "signalSeq": s2_seq,
            "status": "EXPIRED",
            "text": "expired second without evidence"
        }),
    );
    let done2 = ok_result(
        &mut alpha,
        "nexus_research_iteration_step",
        json!({
            "action": "complete",
            "expectedIteration": 2,
            "iterationId": "iter-0002",
            "budgetSpend": 5
        }),
    );
    assert_eq!(done2["progressMade"], false);
    assert_eq!(done2["noProgressRounds"], 2);
    assert_eq!(done2["stopReason"], "STAGNATION");
    assert_eq!(done2["runState"], "STOPPED");

    alpha.close();
}

#[test]
fn interruption_recovery_cancellation_and_hmac_tamper() {
    let home = fresh_home();

    // Process 1 opens iteration, assigns work, then crashes hard.
    let mut p1 = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alpha"],
    );
    ok_result(
        &mut p1,
        "nexus_research_iteration_step",
        json!({
            "action": "open",
            "expectedIteration": 0,
            "maxIterations": 5,
            "budgetUnits": 100,
            "questions": ["Recover me"]
        }),
    );
    ok_result(
        &mut p1,
        "nexus_research_iteration_assign",
        json!({
            "scope": "https://recover.example/doc",
            "budgetReserve": 15
        }),
    );
    p1.kill_hard();

    // Process 2 detects interrupted iteration; refuses blind open/auto-retry.
    let mut p2 = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alpha"],
    );
    let st = ok_result(&mut p2, "nexus_research_iteration_status", json!({}));
    assert_eq!(st["interrupted"], true);
    assert_eq!(st["activeIterationId"], "iter-0001");
    assert_eq!(st["recoveryAction"], "COMPLETE_OR_CANCEL");
    assert_eq!(st["budgetReserved"], 15);
    assert_eq!(
        st["carriedForward"]["unresolvedQuestions"],
        json!(["Recover me"])
    );
    assert_eq!(
        err_code(
            &mut p2,
            "nexus_research_iteration_step",
            json!({"action": "open", "expectedIteration": 1})
        ),
        "ITERATION_INTERRUPTED"
    );

    // Explicit complete recovers cleanly and releases reservation.
    let done1 = ok_result(
        &mut p2,
        "nexus_research_iteration_step",
        json!({
            "action": "complete",
            "expectedIteration": 1,
            "iterationId": "iter-0001",
            "budgetSpend": 10
        }),
    );
    assert_eq!(done1["interrupted"], false);
    assert_eq!(done1["budgetReserved"], 0);
    assert_eq!(done1["budgetUsed"], 10);

    // Open iteration 2, then cancel explicitly.
    ok_result(
        &mut p2,
        "nexus_research_iteration_step",
        json!({"action": "open", "expectedIteration": 1}),
    );
    let cancelled = ok_result(
        &mut p2,
        "nexus_research_iteration_cancel",
        json!({
            "expectedIteration": 2,
            "reason": "operator stop"
        }),
    );
    assert_eq!(cancelled["runState"], "CANCELLED");
    assert_eq!(cancelled["stopReason"], "CANCELLED");
    assert_eq!(cancelled["interrupted"], false);
    p2.close();

    // Process 3 sees persisted CANCELLED state and refuses all mutations.
    let mut p3 = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alpha"],
    );
    assert_eq!(
        err_code(
            &mut p3,
            "nexus_research_iteration_step",
            json!({"action": "open", "expectedIteration": 2})
        ),
        "ITERATION_STOPPED"
    );
    assert_eq!(
        err_code(
            &mut p3,
            "nexus_research_iteration_assign",
            json!({"scope": "https://after-cancel.example/doc"})
        ),
        "ITERATION_STOPPED"
    );
    assert_eq!(
        err_code(
            &mut p3,
            "nexus_research_iteration_cancel",
            json!({"reason": "double cancel"})
        ),
        "ITERATION_STOPPED"
    );
    p3.close();

    // HMAC tamper fails closed.
    let ledger_path = home.path().join("ledger.jsonl");
    let raw = std::fs::read_to_string(&ledger_path).unwrap();
    let tampered = raw.replacen("operator stop", "operator go!", 1);
    assert_ne!(raw, tampered);
    std::fs::write(&ledger_path, tampered).unwrap();
    make_private_owned(&ledger_path);

    let mut p4 = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    assert_eq!(
        err_code(&mut p4, "nexus_research_iteration_status", json!({})),
        "LEDGER_CORRUPT"
    );
    p4.close();
}
