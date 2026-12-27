//! Real-binary stdio MCP tests for `nexus_research_*` tools.
//!
//! Spawns the actual `nexus` binary over stdin/stdout JSON-RPC 2.0 against
//! an isolated `NEXUS_HOME` temp directory per test.

use ring::hmac::{self, Key, HMAC_SHA256};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

const ALL_RESEARCH_TOOLS: &[&str] = &[
    "nexus_research_claim",
    "nexus_research_release",
    "nexus_research_note",
    "nexus_research_fact",
    "nexus_research_corroborate",
    "nexus_research_dispute",
    "nexus_research_read",
    "nexus_research_digest",
    "nexus_research_status",
    "nexus_research_doc_add",
    "nexus_research_doc_mark_read",
    "nexus_research_coverage",
    "nexus_research_convergence",
    "nexus_research_synthesis",
    "nexus_research_iteration_step",
    "nexus_research_iteration_assign",
    "nexus_research_iteration_cancel",
    "nexus_research_iteration_status",
];

const READ_RESEARCH_TOOLS: &[&str] = &[
    "nexus_research_read",
    "nexus_research_digest",
    "nexus_research_status",
    "nexus_research_coverage",
    "nexus_research_convergence",
    "nexus_research_synthesis",
    "nexus_research_iteration_status",
];

const WRITE_RESEARCH_TOOLS: &[&str] = &[
    "nexus_research_claim",
    "nexus_research_release",
    "nexus_research_note",
    "nexus_research_fact",
    "nexus_research_corroborate",
    "nexus_research_dispute",
    "nexus_research_doc_add",
    "nexus_research_doc_mark_read",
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
                "clientInfo": {"name": "research-test", "version": "0"}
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
        r["result"]["tools"]
            .as_array()
            .expect("tools array")
            .clone()
    }

    fn call_raw(&mut self, name: &str, args: Value) -> Value {
        self.rpc("tools/call", json!({"name": name, "arguments": args}))
    }

    fn call(&mut self, name: &str, args: Value) -> (bool, Value) {
        let r = self.call_raw(name, args);
        assert!(
            r.get("result").is_some(),
            "expected tool result for {name}, got RPC error: {r}"
        );
        let is_err = r["result"]["isError"].as_bool().unwrap();
        let text = r["result"]["content"][0]["text"]
            .as_str()
            .expect("text content");
        let reply: Value = serde_json::from_str(text).expect("JSONL envelope in text");
        (is_err, reply)
    }

    fn close(mut self) {
        drop(self.input);
        let _ = self.child.0.wait();
    }
}

fn cli(home: &Path, args: &[&str]) -> (i32, Value) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_nexus"));
    c.args(args).env("NEXUS_HOME", home).env("HOME", home);
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        c.uid(65_534).gid(65_534);
    }
    let out = c.output().expect("run nexus cli");
    let code = out.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let val: Value = serde_json::from_str(stdout.trim()).unwrap_or_else(
        |_| json!({"rawStdout": stdout, "rawStderr": String::from_utf8_lossy(&out.stderr)}),
    );
    (code, val)
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn sha256_hex(text: &str) -> String {
    let d = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
    d.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn hmac_hex(key: &[u8], msg: &[u8]) -> String {
    let k = Key::new(HMAC_SHA256, key);
    hex(hmac::sign(&k, msg).as_ref())
}

/// Seed a STATE-AUTH-01 chained extract record into `<home>/extracts.jsonl`
/// using the exact format verified by `ledger::load_extracts`.
///
/// NOTE: Production Nexus intentionally has NO CLI to register extracts
/// (ADV-20261220 A11 core) and intentionally rejects loopback URLs in
/// `ledger::evidence_ok`. This test-only helper simulates already-recorded
/// public-shaped `.example` extracts inside an isolated tempdir so real-binary
/// stdio tests can exercise bound FACT / corroboration / dispute / digest
/// flows without network access or weakening evidence binding.
fn seed_extract(home: &Path, url: &str, text: &str, truncated: bool) -> String {
    std::fs::create_dir_all(home).unwrap();
    std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700)).unwrap();
    let key_path = home.join("state.key");
    let key = if key_path.exists() {
        unhex(std::fs::read_to_string(&key_path).unwrap().trim())
    } else {
        let k = [0x42u8; 32];
        std::fs::write(&key_path, hex(&k)).unwrap();
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        k.to_vec()
    };
    let reg_path = home.join("extracts.jsonl");
    let prev = if reg_path.exists() {
        let raw = std::fs::read_to_string(&reg_path).unwrap();
        let last: Value = serde_json::from_str(raw.lines().last().unwrap()).unwrap();
        last["mac"].as_str().unwrap().to_string()
    } else {
        hmac_hex(&key, b"nexus-state-genesis-v1:extracts")
    };
    let hash = sha256_hex(text);
    let mut rec = json!({
        "hash": hash,
        "url": url,
        "ts": now_unix(),
        "bytes": text.len(),
        "truncated": truncated,
        "prev": prev
    });
    // Canonical bytes: serde_json serializes ExtractRecord in struct field order
    // (hash, url, ts, bytes, truncated, prev) with mac absent.
    let canonical = format!(
        "{{\"hash\":{},\"url\":{},\"ts\":{},\"bytes\":{},\"truncated\":{},\"prev\":{}}}",
        serde_json::to_string(&rec["hash"]).unwrap(),
        serde_json::to_string(&rec["url"]).unwrap(),
        rec["ts"],
        rec["bytes"],
        rec["truncated"],
        serde_json::to_string(&rec["prev"]).unwrap()
    );
    let prev_bytes = unhex(&prev);
    let mut msg = Vec::with_capacity(prev_bytes.len() + canonical.len());
    msg.extend_from_slice(&prev_bytes);
    msg.extend_from_slice(canonical.as_bytes());
    let mac = hmac_hex(&key, &msg);
    rec["mac"] = json!(mac);
    let line = format!(
        "{{\"hash\":{},\"url\":{},\"ts\":{},\"bytes\":{},\"truncated\":{},\"prev\":{},\"mac\":{}}}\n",
        serde_json::to_string(&rec["hash"]).unwrap(),
        serde_json::to_string(&rec["url"]).unwrap(),
        rec["ts"],
        rec["bytes"],
        rec["truncated"],
        serde_json::to_string(&rec["prev"]).unwrap(),
        serde_json::to_string(&rec["mac"]).unwrap()
    );
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&reg_path)
        .unwrap();
    f.write_all(line.as_bytes()).unwrap();
    f.sync_all().unwrap();
    std::fs::set_permissions(&reg_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    hash
}

fn fresh_home() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        std::os::unix::fs::chown(tmp.path(), Some(65_534), Some(65_534)).unwrap();
    }
    tmp
}

#[test]
fn discovery_opt_in_defaults_and_strict_schemas() {
    let home = fresh_home();

    // 1. Default `--mcp` hides all research tools and refuses calls.
    let mut def = Mcp::spawn(home.path(), &["--mcp"]);
    let names: Vec<String> = def
        .list_tools()
        .into_iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    for t in ALL_RESEARCH_TOOLS {
        assert!(!names.contains(&t.to_string()), "default leaked {t}");
    }
    let (is_err, reply) = def.call("nexus_research_status", json!({}));
    assert!(is_err);
    assert_eq!(reply["error"]["code"], "UNSUPPORTED_OP", "{reply}");
    def.close();

    // 2. `--mcp --research` (no agent) exposes only read tools; writes refused.
    let mut ro = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    let names: Vec<String> = ro
        .list_tools()
        .into_iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    for t in READ_RESEARCH_TOOLS {
        assert!(names.contains(&t.to_string()), "read-only missing {t}");
    }
    for t in WRITE_RESEARCH_TOOLS {
        assert!(
            !names.contains(&t.to_string()),
            "read-only exposed write {t}"
        );
        let (is_err, reply) = ro.call(t, json!({}));
        assert!(is_err, "write {t} must fail in read-only mode");
        assert_eq!(
            reply["error"]["code"], "RESEARCH_AGENT_REQUIRED",
            "{t}: {reply}"
        );
    }
    ro.close();

    // 3. `--mcp --research --research-agent worker-1` exposes all 9 with strict schemas.
    let mut rw = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "worker-1"],
    );
    let tools = rw.list_tools();
    for name in ALL_RESEARCH_TOOLS {
        let t = tools
            .iter()
            .find(|t| t["name"] == *name)
            .unwrap_or_else(|| panic!("missing tool {name}"));
        let schema = &t["inputSchema"];
        assert_eq!(schema["type"], "object", "{t}");
        assert_eq!(schema["additionalProperties"], false, "{t}");
        let props = schema["properties"].as_object().unwrap();
        for forbidden in ["path", "ledgerPath", "grant", "bundle", "op", "id", "agent"] {
            assert!(
                !props.contains_key(forbidden),
                "{name} must not expose {forbidden}"
            );
        }
    }
    rw.close();
}

#[test]
fn launch_flag_validation_is_strict() {
    let home = fresh_home();
    for bad_args in [
        vec!["--research"],
        vec!["--research-agent", "worker-1"],
        vec!["--mcp", "--research-agent", "worker-1"],
        vec!["--mcp", "--research", "--research-agent", "bad agent!"],
        vec!["--mcp", "--research", "--research-agent", ""],
        vec!["--mcp", "--research", "--research"],
        vec![
            "--mcp",
            "--research",
            "--research-agent",
            "a1",
            "--research-agent",
            "a2",
        ],
    ] {
        let mut c = Command::new(env!("CARGO_BIN_EXE_nexus"));
        c.args(&bad_args)
            .env("NEXUS_HOME", home.path())
            .env("HOME", home.path());
        let out = c.output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "{bad_args:?} should exit 2, got {:?} stdout={} stderr={}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn claim_collision_expiry_and_release_ownership() {
    let home = fresh_home();
    let mut a = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "agent-a"],
    );
    let mut b = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "agent-b"],
    );

    let scope = "https://source-a.example/topic";
    let (err, r) = a.call(
        "nexus_research_claim",
        json!({"scope": scope, "question": "What is X?", "leaseSecs": 1}),
    );
    assert!(!err, "{r}");
    assert_eq!(r["result"]["claimed"], true, "{r}");
    assert_eq!(r["result"]["holder"], "agent-a");

    // Collision: canonicalized scope matches even with different case/fragment/spacing.
    let (err, r) = b.call(
        "nexus_research_claim",
        json!({"scope": "HTTPS://SOURCE-A.EXAMPLE:443/topic/#frag", "question": "what   is x?", "leaseSecs": 60}),
    );
    assert!(!err, "{r}");
    assert_eq!(r["result"]["claimed"], false, "{r}");
    assert_eq!(r["result"]["holder"], "agent-a");

    // Non-holder cannot release.
    let (err, r) = b.call(
        "nexus_research_release",
        json!({"scope": scope, "question": "What is X?"}),
    );
    assert!(err);
    assert_eq!(reply_code(&r), "LEDGER_NOT_HOLDER", "{r}");

    // Wait for 1s lease expiry; agent-b can now reclaim.
    std::thread::sleep(std::time::Duration::from_millis(1200));
    let (err, r) = b.call(
        "nexus_research_claim",
        json!({"scope": scope, "question": "What is X?", "leaseSecs": 60}),
    );
    assert!(!err, "{r}");
    assert_eq!(r["result"]["claimed"], true, "{r}");
    assert_eq!(r["result"]["holder"], "agent-b");

    // Holder releases; agent-a can claim immediately.
    let (err, r) = b.call(
        "nexus_research_release",
        json!({"scope": scope, "question": "What is X?"}),
    );
    assert!(!err, "{r}");
    assert_eq!(r["result"]["released"], true, "{r}");

    let (err, r) = a.call(
        "nexus_research_claim",
        json!({"scope": scope, "question": "What is X?", "leaseSecs": 60}),
    );
    assert!(!err, "{r}");
    assert_eq!(r["result"]["claimed"], true, "{r}");

    a.close();
    b.close();
}

fn reply_code(r: &Value) -> &str {
    r["error"]["code"].as_str().unwrap_or("")
}

#[test]
fn facts_corroboration_dispute_and_readiness_lifecycle() {
    let home = fresh_home();
    let h1 = seed_extract(
        home.path(),
        "https://source-a.example/item",
        "price 499",
        false,
    );
    let h2 = seed_extract(
        home.path(),
        "https://source-b.example/item",
        "confirmed 499",
        false,
    );
    let h_same_site = seed_extract(
        home.path(),
        "https://mirror.source-a.example/item",
        "mirror confirmed 499",
        false,
    );
    let h_trunc = seed_extract(
        home.path(),
        "https://source-c.example/item",
        "partial content",
        true,
    );

    let mut a = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "agent-a"],
    );
    let mut b = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "agent-b"],
    );
    let mut c = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "agent-c"],
    );
    let mut a_upper = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "AGENT-A"],
    );

    // Empty ledger is NOT ready.
    let (err, d) = a.call("nexus_research_digest", json!({}));
    assert!(!err);
    assert_eq!(d["result"]["ready"], false);
    assert_eq!(d["result"]["facts"], 0);
    let (err, st) = a.call("nexus_research_status", json!({}));
    assert!(!err);
    assert_eq!(st["result"]["ready"], false);
    assert_eq!(st["result"]["researchAgent"], "agent-a");
    assert_eq!(st["result"]["readOnly"], false);

    // Invalid facts rejected: unbound hash, loopback citation, userinfo, truncated extract, host mismatch.
    for (url, hash, expect_code) in [
        (
            "https://source-a.example/item",
            "a".repeat(64),
            "LEDGER_EVIDENCE_UNBOUND",
        ),
        (
            "http://127.0.0.1:8080/item",
            h1.clone(),
            "LEDGER_FACT_UNVERIFIED",
        ),
        (
            "https://source-a.example@evil.example/item",
            h1.clone(),
            "LEDGER_FACT_UNVERIFIED",
        ),
        (
            "https://source-c.example/item",
            h_trunc,
            "LEDGER_EVIDENCE_UNBOUND",
        ),
        (
            "https://other.example/item",
            h1.clone(),
            "LEDGER_EVIDENCE_UNBOUND",
        ),
    ] {
        let (err, r) = a.call(
            "nexus_research_fact",
            json!({
                "scope": "https://source-a.example/item",
                "text": "price is 499",
                "citationUrl": url,
                "extractHash": hash
            }),
        );
        assert!(err, "{url} must fail");
        assert_eq!(reply_code(&r), expect_code, "{url}: {r}");
    }

    // Valid bound FACT accepted; `nexus_research_note` refuses kind=FACT.
    let (err, r) = a.call(
        "nexus_research_note",
        json!({
            "kind": "FACT",
            "scope": "https://source-a.example/item",
            "text": "wrong tool"
        }),
    );
    assert!(err);
    assert_eq!(reply_code(&r), "LEDGER_INVALID", "{r}");

    let (err, r) = a.call(
        "nexus_research_note",
        json!({
            "kind": "OBSERVED",
            "scope": "https://source-a.example/item",
            "text": "page loaded cleanly"
        }),
    );
    assert!(!err, "{r}");

    let (err, r) = a.call(
        "nexus_research_fact",
        json!({
            "scope": "https://source-a.example/item",
            "question": "price",
            "text": "price is 499",
            "citationUrl": "https://source-a.example/item",
            "extractHash": h1
        }),
    );
    assert!(!err, "{r}");
    let fact_seq = r["result"]["note"]["seq"].as_u64().unwrap();
    assert_eq!(r["result"]["note"]["agent"], "agent-a");

    // Unconfirmed fact -> not ready.
    let (_, d) = a.call("nexus_research_digest", json!({}));
    assert_eq!(d["result"]["facts"], 1);
    assert_eq!(d["result"]["unconfirmed"], 1);
    assert_eq!(d["result"]["ready"], false);

    // Same agent (and case lookalike) rejected.
    let (err, r) = a_upper.call(
        "nexus_research_corroborate",
        json!({
            "targetSeq": fact_seq,
            "citationUrl": "https://source-b.example/item",
            "extractHash": h2
        }),
    );
    assert!(err);
    assert_eq!(reply_code(&r), "RESEARCH_SELF_CORROBORATION", "{r}");

    // Same registrable site (subdomain echo) rejected.
    let (err, r) = b.call(
        "nexus_research_corroborate",
        json!({
            "targetSeq": fact_seq,
            "citationUrl": "https://mirror.source-a.example/item",
            "extractHash": h_same_site
        }),
    );
    assert!(err);
    assert_eq!(reply_code(&r), "RESEARCH_NOT_INDEPENDENT", "{r}");

    // Same extract hash on different host rejected.
    let (err, r) = b.call(
        "nexus_research_corroborate",
        json!({
            "targetSeq": fact_seq,
            "citationUrl": "https://source-b.example/item",
            "extractHash": h1
        }),
    );
    assert!(err);
    assert_eq!(reply_code(&r), "RESEARCH_NOT_INDEPENDENT", "{r}");

    // Independent corroboration accepted; duplicate rejected.
    let (err, r) = b.call(
        "nexus_research_corroborate",
        json!({
            "targetSeq": fact_seq,
            "citationUrl": "https://source-b.example/item",
            "extractHash": h2,
            "text": "independent match"
        }),
    );
    assert!(!err, "{r}");
    let (err, r) = b.call(
        "nexus_research_corroborate",
        json!({
            "targetSeq": fact_seq,
            "citationUrl": "https://source-b.example/item",
            "extractHash": h2
        }),
    );
    assert!(err);
    assert_eq!(reply_code(&r), "RESEARCH_DUPLICATE", "{r}");

    // All facts corroborated and zero open claims -> ready: true!
    let (_, d) = a.call("nexus_research_digest", json!({}));
    assert_eq!(d["result"]["corroborated"], 1, "{d}");
    assert_eq!(d["result"]["ready"], true, "{d}");

    // Open claim -> ready: false (outstanding work).
    let (err, _) = c.call(
        "nexus_research_claim",
        json!({"scope": "https://source-d.example/more", "leaseSecs": 60}),
    );
    assert!(!err);
    let (_, d) = a.call("nexus_research_digest", json!({}));
    assert_eq!(d["result"]["activeClaims"], 1);
    assert_eq!(d["result"]["ready"], false);
    let (err, _) = c.call(
        "nexus_research_release",
        json!({"scope": "https://source-d.example/more"}),
    );
    assert!(!err);
    let (_, d) = a.call("nexus_research_digest", json!({}));
    assert_eq!(d["result"]["ready"], true);

    // Dispute: empty reason refused, unbound counter-evidence refused, valid dispute flips ready: false.
    let (err, r) = c.call(
        "nexus_research_dispute",
        json!({"targetSeq": fact_seq, "text": "   "}),
    );
    assert!(err);
    assert_eq!(reply_code(&r), "RESEARCH_INVALID", "{r}");

    let (err, r) = c.call(
        "nexus_research_dispute",
        json!({
            "targetSeq": fact_seq,
            "text": "updated price",
            "citationUrl": "https://source-b.example/item",
            "extractHash": "f".repeat(64)
        }),
    );
    assert!(err);
    assert_eq!(reply_code(&r), "LEDGER_EVIDENCE_UNBOUND", "{r}");

    let (err, r) = c.call(
        "nexus_research_dispute",
        json!({
            "targetSeq": fact_seq,
            "text": "price changed to 599"
        }),
    );
    assert!(!err, "{r}");

    let (_, d) = a.call("nexus_research_digest", json!({}));
    assert_eq!(d["result"]["disputed"], 1);
    assert_eq!(d["result"]["ready"], false);
    assert_eq!(d["result"]["items"][0]["status"], "DISPUTED");

    a.close();
    b.close();
    c.close();
    a_upper.close();
}

#[test]
fn malformed_args_and_spoofed_identity_rejected() {
    let home = fresh_home();
    let mut m = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "worker-1"],
    );
    for (name, args) in [
        (
            "nexus_research_claim",
            json!({"scope": "https://a.example/", "agent": "spoofed"}),
        ),
        (
            "nexus_research_claim",
            json!({"scope": "https://a.example/", "path": "/tmp/evil"}),
        ),
        (
            "nexus_research_claim",
            json!({"scope": "https://a.example/", "grant": "all"}),
        ),
        ("nexus_research_claim", json!({})),
        ("nexus_research_claim", json!({"scope": 123})),
        (
            "nexus_research_claim",
            json!({"scope": "https://a.example/", "leaseSecs": "60"}),
        ),
        (
            "nexus_research_fact",
            json!({"scope": "https://a.example/", "text": "t", "citationUrl": "https://a.example/"}),
        ),
        ("nexus_research_read", json!({"limit": "10"})),
        ("nexus_research_digest", json!({"budgetBytes": "4096"})),
        ("nexus_research_status", json!({"op": "exit"})),
    ] {
        let r = m.call_raw(name, args.clone());
        assert_eq!(r["error"]["code"], -32602, "{name} {args} -> {r}");
        assert_eq!(r["error"]["data"]["code"], "MALFORMED_INPUT");
    }
    // Out-of-range numeric bounds fail cleanly (never silent clamp).
    let (err, r) = m.call(
        "nexus_research_claim",
        json!({"scope": "https://a.example/", "leaseSecs": 0}),
    );
    assert!(err);
    assert_eq!(reply_code(&r), "LEDGER_INVALID", "{r}");

    let (err, r) = m.call(
        "nexus_research_claim",
        json!({"scope": "https://a.example/", "leaseSecs": 999_999}),
    );
    assert!(err);
    assert_eq!(reply_code(&r), "LEDGER_INVALID", "{r}");

    let (err, r) = m.call("nexus_research_read", json!({"limit": 0}));
    assert!(err);
    assert_eq!(reply_code(&r), "LEDGER_INVALID", "{r}");

    let (err, r) = m.call("nexus_research_digest", json!({"budgetBytes": 100}));
    assert!(err);
    assert_eq!(reply_code(&r), "LEDGER_INVALID", "{r}");

    m.close();
}

#[test]
fn bounded_read_persistence_restart_and_cli_parity() {
    let home = fresh_home();
    let mut m1 = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "worker-1"],
    );
    for i in 0..5 {
        let (err, r) = m1.call(
            "nexus_research_note",
            json!({
                "kind": "OBSERVED",
                "scope": format!("https://site-{i}.example/p"),
                "text": format!("observation {i}")
            }),
        );
        assert!(!err, "{r}");
    }
    m1.close();

    // Restart: new process sees all 5 notes and pages accurately without skipping.
    let mut m2 = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    let (err, page1) = m2.call("nexus_research_read", json!({"since": 0, "limit": 2}));
    assert!(!err, "{page1}");
    assert_eq!(page1["result"]["count"], 5);
    assert_eq!(page1["result"]["returned"], 2);
    assert_eq!(page1["result"]["omitted"], 3);
    assert_eq!(page1["result"]["truncated"], true);
    let cursor = page1["result"]["lastSeq"].as_u64().unwrap();
    assert_eq!(cursor, 2);

    let (err, page2) = m2.call("nexus_research_read", json!({"since": cursor, "limit": 2}));
    assert!(!err, "{page2}");
    assert_eq!(page2["result"]["returned"], 2);
    assert_eq!(page2["result"]["lastSeq"], 4);

    // Search via read tool.
    let (err, hit) = m2.call("nexus_research_read", json!({"query": "observation 3"}));
    assert!(!err, "{hit}");
    assert_eq!(hit["result"]["count"], 1);
    assert_eq!(hit["result"]["notes"][0]["text"], "observation 3");

    // Budget cap on digest never overflows.
    let (err, tiny_d) = m2.call("nexus_research_digest", json!({"budgetBytes": 256}));
    assert!(!err, "{tiny_d}");
    assert!(serde_json::to_string(&tiny_d["result"]).unwrap().len() <= 256);

    // CLI parity: `nexus ledger digest` and `nexus ledger delta` agree.
    let (code, cli_digest) = cli(home.path(), &["ledger", "digest", "--budget-bytes", "256"]);
    assert_eq!(code, 0, "{cli_digest}");
    assert_eq!(cli_digest["result"], tiny_d["result"]);

    let (code, cli_delta) = cli(home.path(), &["ledger", "delta", "--since", "0"]);
    assert_eq!(code, 0, "{cli_delta}");
    assert_eq!(cli_delta["result"]["count"], 5);
    assert_eq!(cli_delta["result"]["lastSeq"], 5);

    // CLI claim -> MCP sees conflict and same holder.
    let (code, cli_claim) = cli(
        home.path(),
        &[
            "ledger",
            "claim",
            "--agent",
            "cli-agent",
            "--scope",
            "https://parity.example/x",
        ],
    );
    assert_eq!(code, 0, "{cli_claim}");
    assert_eq!(cli_claim["result"]["claimed"], true);
    m2.close();

    let mut m3 = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "mcp-agent"],
    );
    let (err, mcp_claim) = m3.call(
        "nexus_research_claim",
        json!({"scope": "https://parity.example/x"}),
    );
    assert!(!err, "{mcp_claim}");
    assert_eq!(mcp_claim["result"]["claimed"], false);
    assert_eq!(mcp_claim["result"]["holder"], "cli-agent");
    m3.close();
}

#[test]
fn concurrent_clients_exactly_one_wins_claim() {
    let home = fresh_home();
    let dir = home.path().to_path_buf();
    let mut handles = Vec::new();
    for i in 0..8 {
        let dir = dir.clone();
        handles.push(std::thread::spawn(move || {
            let agent = format!("racer-{i}");
            let mut m = Mcp::spawn(&dir, &["--mcp", "--research", "--research-agent", &agent]);
            let (err, r) = m.call(
                "nexus_research_claim",
                json!({"scope": "https://race.example/shared", "leaseSecs": 120}),
            );
            assert!(!err, "{r}");
            let won = r["result"]["claimed"].as_bool().unwrap();
            m.close();
            won
        }));
    }
    let wins = handles
        .into_iter()
        .map(|h| h.join().unwrap())
        .filter(|won| *won)
        .count();
    assert_eq!(wins, 1, "expected exactly 1 winner, got {wins}");
}

#[test]
fn browser_regression_and_human_only_approvals_preserved() {
    let home = fresh_home();
    let mut m = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "worker-1"],
    );

    // ping works without Chrome.
    let (err, ping) = m.call("ping", json!({}));
    assert!(!err, "{ping}");
    assert_eq!(ping["result"]["pong"], true);

    // Ungranted browser/bundle/fixture ops stay refused.
    let (err, api) = m.call("api", json!({"contract": "fixture.health"}));
    assert!(err);
    assert_eq!(reply_code(&api), "ACCESS_DENIED");
    let (err, spend) = m.call(
        "spend",
        json!({"amountMinor": 100, "currency": "USD", "spendId": "s1"}),
    );
    assert!(err);
    assert_eq!(reply_code(&spend), "BUNDLE_NOT_ALLOWED");

    // Human-only approvals stay refused even with research opt-in.
    let (err, consent) = m.call("consent_approve", json!({}));
    assert!(err);
    assert_eq!(reply_code(&consent), "CONSENT_HUMAN_ONLY");
    let (err, trade) = m.call("trade_approve", json!({}));
    assert!(err);
    assert_eq!(reply_code(&trade), "TRADE_HUMAN_ONLY");

    m.close();
}
