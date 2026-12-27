//! Real-binary stdio & CLI tests for Section 9 native Rust convergence gate.
//!
//! Spawns the actual `nexus` binary over stdin/stdout JSON-RPC 2.0 (and CLI
//! `nexus ledger digest`) against an isolated `NEXUS_HOME` per test.
//!
//! Covers:
//! - opt-in discovery & strict schema (no agent/path/grant/op/id/score/override)
//! - legacy workflows unchanged when no extended events exist
//! - independent hard gates: facts>0, disputed, unverified, unconfirmed,
//!   active claims, required docs unread/partial/unverified, critical signals
//!   (incl. ACKNOWLEDGED), required evidence, stale evidence, unresolved tasks
//! - optional docs never block; self-reported reading never verifies evidence
//! - document revision bump invalidates read & re-blocks convergence
//! - combined multi-blocker convergence with zero scoring override
//! - single decision consistency across CLI `ledger digest`, MCP digest,
//!   MCP status, and MCP convergence
//! - bounded machine-readable blockers & explanations with priority ordering
//! - HMAC tamper fails closed

use ring::hmac::{self, Key, HMAC_SHA256};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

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
                "clientInfo": {"name": "convergence-test", "version": "0"}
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
}

fn cli_digest(home: &Path, budget_bytes: Option<usize>) -> Value {
    let mut c = Command::new(env!("CARGO_BIN_EXE_nexus"));
    c.arg("ledger").arg("digest");
    if let Some(b) = budget_bytes {
        c.arg("--budget-bytes").arg(b.to_string());
    }
    c.env("NEXUS_HOME", home).env("HOME", home);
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

fn seed_extract(home: &Path, url: &str, text: &str, truncated: bool) -> String {
    let key_path = home.join("state.key");
    let key_bytes = if key_path.exists() {
        from_hex(std::fs::read_to_string(&key_path).unwrap().trim())
    } else {
        let k = [0x5au8; 32];
        std::fs::write(&key_path, to_hex(&k)).unwrap();
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        if unsafe { libc::geteuid() } == 0 {
            let c_path = std::ffi::CString::new(key_path.to_str().unwrap()).unwrap();
            unsafe { libc::chown(c_path.as_ptr(), 65_534, 65_534) };
        }
        k.to_vec()
    };
    let hmac_key = Key::new(HMAC_SHA256, &key_bytes);

    let reg_path = home.join("extracts.jsonl");
    let existing = std::fs::read_to_string(&reg_path).unwrap_or_default();
    let prev = if let Some(last) = existing.lines().rev().find(|l| !l.trim().is_empty()) {
        let v: Value = serde_json::from_str(last).unwrap();
        v["mac"].as_str().unwrap().to_string()
    } else {
        to_hex(hmac::sign(&hmac_key, b"nexus-state-genesis-v1:extracts").as_ref())
    };

    let hash = sha256_hex(text.as_bytes());
    let ts = now_unix();
    let canonical = format!(
        "{{\"hash\":{},\"url\":{},\"ts\":{},\"bytes\":{},\"truncated\":{},\"prev\":{}}}",
        serde_json::to_string(&hash).unwrap(),
        serde_json::to_string(&url).unwrap(),
        ts,
        text.len(),
        truncated,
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
        text.len(),
        truncated,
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
    std::fs::set_permissions(&reg_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    if unsafe { libc::geteuid() } == 0 {
        let c_path = std::ffi::CString::new(reg_path.to_str().unwrap()).unwrap();
        unsafe { libc::chown(c_path.as_ptr(), 65_534, 65_534) };
    }
    hash
}

fn temp_home() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    // Pre-create state so uid-dropped child inherits accessible dir ownership if root.
    if unsafe { libc::geteuid() } == 0 {
        let c_path = std::ffi::CString::new(dir.path().to_str().unwrap()).unwrap();
        unsafe { libc::chown(c_path.as_ptr(), 65_534, 65_534) };
    }
    dir
}

fn post_fact(m: &mut Mcp, scope: &str, text: &str, cite: &str, hash: &str) -> u64 {
    let (err, r) = m.call(
        "nexus_research_fact",
        json!({
            "scope": scope,
            "text": text,
            "citationUrl": cite,
            "extractHash": hash
        }),
    );
    assert!(!err, "fact failed: {r}");
    r["result"]["note"]["seq"].as_u64().unwrap()
}

fn seed_converged_baseline(home: &Path, alice: &mut Mcp, bob: &mut Mcp) -> u64 {
    let h1 = seed_extract(home, "https://origin.example/fact", "base fact 42", false);
    let h2 = seed_extract(home, "https://verify.example/fact", "verified 42", false);
    let fact_seq = post_fact(
        alice,
        "https://origin.example/fact",
        "baseline metric is 42",
        "https://origin.example/fact",
        &h1,
    );
    let (err, r) = bob.call(
        "nexus_research_corroborate",
        json!({
            "targetSeq": fact_seq,
            "citationUrl": "https://verify.example/fact",
            "extractHash": h2
        }),
    );
    assert!(!err, "corroborate failed: {r}");
    fact_seq
}

fn assert_all_surfaces_agree(home: &Path, m: &mut Mcp, expected: bool) -> Value {
    let cli = cli_digest(home, Some(8192));
    let (err, dig) = m.call("nexus_research_digest", json!({"budgetBytes": 8192}));
    assert!(!err, "digest failed: {dig}");
    let (err, st) = m.call("nexus_research_status", json!({"budgetBytes": 8192}));
    assert!(!err, "status failed: {st}");
    let (err, conv) = m.call("nexus_research_convergence", json!({"budgetBytes": 8192}));
    assert!(!err, "convergence failed: {conv}");

    assert_eq!(cli["ready"], expected, "cli digest mismatch: {cli}");
    assert_eq!(
        dig["result"]["ready"], expected,
        "mcp digest mismatch: {dig}"
    );
    assert_eq!(st["result"]["ready"], expected, "mcp status mismatch: {st}");
    assert_eq!(
        conv["result"]["converged"], expected,
        "convergence.converged mismatch: {conv}"
    );
    assert_eq!(
        conv["result"]["ready"], expected,
        "convergence.ready mismatch: {conv}"
    );
    // Explicitly assert no scoring override field exists anywhere.
    assert!(conv["result"].get("score").is_none(), "{conv}");
    assert!(dig["result"].get("score").is_none(), "{dig}");
    assert!(st["result"].get("score").is_none(), "{st}");
    conv["result"].clone()
}

fn blocker_codes(conv: &Value) -> Vec<String> {
    conv["blockers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["code"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn convergence_tool_is_opt_in_read_only_and_strict() {
    let home = temp_home();

    // Hidden without --research.
    let mut base = Mcp::spawn(home.path(), &["--mcp"]);
    let names: Vec<String> = base
        .list_tools()
        .into_iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    assert!(!names.contains(&"nexus_research_convergence".to_string()));
    base.close();

    // Visible in read-only `--mcp --research`.
    let mut ro = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    let tools = ro.list_tools();
    let conv_tool = tools
        .iter()
        .find(|t| t["name"] == "nexus_research_convergence")
        .expect("nexus_research_convergence missing in read-only mode");
    let schema = &conv_tool["inputSchema"];
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["additionalProperties"], false);
    let props = schema["properties"].as_object().unwrap();
    for forbidden in [
        "agent",
        "path",
        "ledgerPath",
        "grant",
        "bundle",
        "op",
        "id",
        "score",
        "override",
        "ignoreSignals",
        "allowPartial",
    ] {
        assert!(!props.contains_key(forbidden), "forbidden prop {forbidden}");
    }

    // Also verifies unknown arg rejected with -32602.
    let bad = ro.rpc(
        "tools/call",
        json!({"name": "nexus_research_convergence", "arguments": {"override": true}}),
    );
    assert_eq!(bad["error"]["code"], -32602, "{bad}");
    ro.close();
}

#[test]
fn legacy_workflow_unchanged_without_extended_events() {
    let home = temp_home();
    let mut alice = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alice"],
    );
    let mut bob = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "bob"],
    );

    // Empty ledger: not ready, no extended `convergence` wrapper on legacy digest/status.
    let conv = assert_all_surfaces_agree(home.path(), &mut alice, false);
    assert_eq!(conv["hasExtendedEvents"], false);
    assert!(blocker_codes(&conv).contains(&"NO_FACTS".to_string()));
    let (_, dig) = alice.call("nexus_research_digest", json!({}));
    assert!(dig["result"].get("convergence").is_none(), "{dig}");
    let (_, st) = alice.call("nexus_research_status", json!({}));
    assert!(st["result"].get("convergence").is_none(), "{st}");

    // Unconfirmed fact -> blocked by UNCONFIRMED_FACTS.
    let h1 = seed_extract(
        home.path(),
        "https://origin.example/fact",
        "base fact 42",
        false,
    );
    let h2 = seed_extract(
        home.path(),
        "https://verify.example/fact",
        "verified 42",
        false,
    );
    let fact_seq = post_fact(
        &mut alice,
        "https://origin.example/fact",
        "baseline metric is 42",
        "https://origin.example/fact",
        &h1,
    );
    let conv = assert_all_surfaces_agree(home.path(), &mut alice, false);
    assert_eq!(conv["hasExtendedEvents"], false);
    assert!(blocker_codes(&conv).contains(&"UNCONFIRMED_FACTS".to_string()));

    // Corroborated -> converged!
    let (err, _) = bob.call(
        "nexus_research_corroborate",
        json!({
            "targetSeq": fact_seq,
            "citationUrl": "https://verify.example/fact",
            "extractHash": h2
        }),
    );
    assert!(!err);
    let conv = assert_all_surfaces_agree(home.path(), &mut alice, true);
    assert_eq!(conv["hasExtendedEvents"], false);
    assert_eq!(conv["blockerCount"], 0);

    // Active claim -> blocked by ACTIVE_CLAIMS; release -> converged again.
    let (err, _) = bob.call(
        "nexus_research_claim",
        json!({"scope": "https://pending.example/q", "leaseSecs": 300}),
    );
    assert!(!err);
    let conv = assert_all_surfaces_agree(home.path(), &mut alice, false);
    assert!(blocker_codes(&conv).contains(&"ACTIVE_CLAIMS".to_string()));
    let (err, _) = bob.call(
        "nexus_research_release",
        json!({"scope": "https://pending.example/q"}),
    );
    assert!(!err);
    assert_all_surfaces_agree(home.path(), &mut alice, true);

    alice.close();
    bob.close();
}

#[test]
fn required_doc_coverage_and_evidence_verification_gate_independently() {
    let home = temp_home();
    let mut alice = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alice"],
    );
    let mut bob = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "bob"],
    );
    seed_converged_baseline(home.path(), &mut alice, &mut bob);
    assert_all_surfaces_agree(home.path(), &mut alice, true);

    // Optional unread & unverified doc must NOT block convergence.
    let (err, opt_doc) = alice.call(
        "nexus_research_doc_add",
        json!({
            "name": "appendix.md",
            "text": "# Appendix\nOptional notes",
            "required": false
        }),
    );
    assert!(!err, "{opt_doc}");
    let conv = assert_all_surfaces_agree(home.path(), &mut alice, true);
    assert_eq!(conv["hasExtendedEvents"], true);

    // Required doc: unread + unverified blocks with both codes.
    let doc_text = "# Filing\n\n## Revenue\nQ4 revenue 100.\n\n## Risks\nSupply risk.";
    let (err, req_doc) = alice.call(
        "nexus_research_doc_add",
        json!({
            "name": "filing.md",
            "sourceUrl": "https://filing.example/q4",
            "text": doc_text,
            "required": true
        }),
    );
    assert!(!err, "{req_doc}");
    let doc_id = req_doc["result"]["docId"].as_str().unwrap().to_string();
    let sections = req_doc["result"]["sections"].as_array().unwrap();
    let sec0 = sections[0]["id"].as_str().unwrap().to_string();
    let sec1 = sections[1]["id"].as_str().unwrap().to_string();
    let sec2 = sections[2]["id"].as_str().unwrap().to_string();

    let conv = assert_all_surfaces_agree(home.path(), &mut alice, false);
    let codes = blocker_codes(&conv);
    assert!(
        codes.contains(&"COVERAGE_REQUIRED_UNREAD".to_string()),
        "{conv}"
    );
    assert!(
        codes.contains(&"COVERAGE_REQUIRED_UNVERIFIED".to_string()),
        "{conv}"
    );

    // Partial read -> COVERAGE_REQUIRED_PARTIAL (and still unverified).
    let (err, _) = alice.call(
        "nexus_research_doc_mark_read",
        json!({"docId": doc_id, "expectedRevision": 1, "sectionIds": [sec0]}),
    );
    assert!(!err);
    let conv = assert_all_surfaces_agree(home.path(), &mut alice, false);
    let codes = blocker_codes(&conv);
    assert!(
        codes.contains(&"COVERAGE_REQUIRED_PARTIAL".to_string()),
        "{conv}"
    );
    assert!(
        codes.contains(&"COVERAGE_REQUIRED_UNVERIFIED".to_string()),
        "{conv}"
    );

    // Fully read (self-reported) WITHOUT recorded extract -> STILL blocked!
    let (err, _) = alice.call(
        "nexus_research_doc_mark_read",
        json!({"docId": doc_id, "expectedRevision": 1, "sectionIds": [sec1, sec2]}),
    );
    assert!(!err);
    let conv = assert_all_surfaces_agree(home.path(), &mut alice, false);
    let codes = blocker_codes(&conv);
    assert!(
        !codes.contains(&"COVERAGE_REQUIRED_UNREAD".to_string()),
        "{conv}"
    );
    assert!(
        !codes.contains(&"COVERAGE_REQUIRED_PARTIAL".to_string()),
        "{conv}"
    );
    assert!(
        codes.contains(&"COVERAGE_REQUIRED_UNVERIFIED".to_string()),
        "{conv}"
    );

    // Recording the exact extract verifies the required document -> converged!
    seed_extract(home.path(), "https://filing.example/q4", doc_text, false);
    assert_all_surfaces_agree(home.path(), &mut alice, true);

    // Revision bump invalidates reads and evidence -> re-blocks convergence!
    let doc_text_v2 = "# Filing\n\n## Revenue\nQ4 revenue restated 95.\n\n## Risks\nUpdated.";
    let (err, rev2) = alice.call(
        "nexus_research_doc_add",
        json!({
            "name": "filing.md",
            "sourceUrl": "https://filing.example/q4",
            "text": doc_text_v2,
            "required": true,
            "expectedRevision": 1
        }),
    );
    assert!(!err, "{rev2}");
    let conv = assert_all_surfaces_agree(home.path(), &mut alice, false);
    let codes = blocker_codes(&conv);
    assert!(
        codes.contains(&"COVERAGE_REQUIRED_UNREAD".to_string()),
        "{conv}"
    );
    assert!(
        codes.contains(&"COVERAGE_REQUIRED_UNVERIFIED".to_string()),
        "{conv}"
    );

    alice.close();
    bob.close();
}

#[test]
fn signal_gates_block_independently_and_ack_does_not_clear() {
    let home = temp_home();
    let mut alice = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alice"],
    );
    let mut bob = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "bob"],
    );
    let fact_seq = seed_converged_baseline(home.path(), &mut alice, &mut bob);

    // Helper: create signal, confirm blocker code, acknowledge still blocks, resolve clears.
    let cases = [
        ("KNOWLEDGE_GAP", "CRITICAL", "CRITICAL_SIGNAL"),
        ("MISSING_EVIDENCE", "MEDIUM", "MISSING_REQUIRED_EVIDENCE"),
        ("MISSING_CITATION", "LOW", "MISSING_REQUIRED_EVIDENCE"),
        ("STALE_FINDING", "MEDIUM", "STALE_EVIDENCE"),
        ("FOLLOW_UP", "LOW", "UNRESOLVED_TASK"),
        ("UNRESOLVED_QUESTION", "MEDIUM", "UNRESOLVED_TASK"),
        ("CONTRADICTION", "HIGH", "UNRESOLVED_TASK"),
        ("SOURCE_CONFLICT", "MEDIUM", "UNRESOLVED_TASK"),
    ];

    for (kind, severity, expected_code) in cases {
        let (err, created) = alice.call(
            "nexus_research_signal_create",
            json!({
                "kind": kind,
                "severity": severity,
                "scope": "https://origin.example/fact",
                "text": format!("independent test {kind} {severity}")
            }),
        );
        assert!(!err, "create {kind} failed: {created}");
        let sig_seq = created["result"]["signal"]["seq"].as_u64().unwrap();

        let conv = assert_all_surfaces_agree(home.path(), &mut alice, false);
        assert!(
            blocker_codes(&conv).contains(&expected_code.to_string()),
            "expected {expected_code} for {kind}/{severity}, got {conv}"
        );

        // ACKNOWLEDGED must STILL block.
        let (err, _) = bob.call(
            "nexus_research_signal_update",
            json!({"signalSeq": sig_seq, "status": "ACKNOWLEDGED"}),
        );
        assert!(!err);
        let conv = assert_all_surfaces_agree(home.path(), &mut alice, false);
        assert!(
            blocker_codes(&conv).contains(&expected_code.to_string()),
            "ACKNOWLEDGED cleared {expected_code} for {kind}/{severity}: {conv}"
        );

        // Resolve with bound evidence (or explicit reasoned expiry for STALE_FINDING).
        if kind == "STALE_FINDING" {
            let (err, _) = bob.call(
                "nexus_research_signal_update",
                json!({
                    "signalSeq": sig_seq,
                    "status": "EXPIRED",
                    "text": "superseded by current cycle"
                }),
            );
            assert!(!err);
        } else {
            let (err, _) = bob.call(
                "nexus_research_signal_update",
                json!({
                    "signalSeq": sig_seq,
                    "status": "RESOLVED",
                    "text": format!("resolved {kind}"),
                    "factRefs": [fact_seq],
                    "citationUrl": "https://origin.example/fact",
                    "extractHash": sha256_hex(b"base fact 42")
                }),
            );
            assert!(!err);
        }
        assert_all_surfaces_agree(home.path(), &mut alice, true);
    }

    alice.close();
    bob.close();
}

#[test]
fn combined_blockers_have_no_scoring_override_and_respect_budget_and_tamper() {
    let home = temp_home();
    let mut alice = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alice"],
    );
    let mut bob = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "bob"],
    );
    let mut carol = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "carol"],
    );
    let mut dave = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "dave"],
    );

    let fact_seq = seed_converged_baseline(home.path(), &mut alice, &mut bob);
    let h_res = seed_extract(
        home.path(),
        "https://audit.example/res",
        "audit verified",
        false,
    );

    // 1. Dispute the fact.
    let (err, disp) = carol.call(
        "nexus_research_dispute",
        json!({"targetSeq": fact_seq, "text": "disputed figure"}),
    );
    assert!(!err);
    let disp_seq = disp["result"]["note"]["seq"].as_u64().unwrap();
    let (err, corr) = alice.call("nexus_research_read", json!({"limit": 10}));
    assert!(!err);
    let cor_seq = corr["result"]["notes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["kind"] == "CORROBORATE")
        .unwrap()["seq"]
        .as_u64()
        .unwrap();

    // 2. Unread + unverified required doc.
    let doc_text = "# Spec\n\n## Details\nBody text.";
    let (err, doc) = alice.call(
        "nexus_research_doc_add",
        json!({
            "name": "spec.md",
            "sourceUrl": "https://spec.example/v1",
            "text": doc_text,
            "required": true
        }),
    );
    assert!(!err);
    let doc_id = doc["result"]["docId"].as_str().unwrap().to_string();

    // 3. Signals: critical, missing evidence, stale finding, follow-up.
    let mut sig_seqs = Vec::new();
    for (kind, sev) in [
        ("KNOWLEDGE_GAP", "CRITICAL"),
        ("MISSING_EVIDENCE", "HIGH"),
        ("STALE_FINDING", "LOW"),
        ("FOLLOW_UP", "LOW"),
    ] {
        let (err, s) = alice.call(
            "nexus_research_signal_create",
            json!({
                "kind": kind,
                "severity": sev,
                "scope": "https://origin.example/fact",
                "text": format!("combined blocker {kind}")
            }),
        );
        assert!(!err);
        sig_seqs.push(s["result"]["signal"]["seq"].as_u64().unwrap());
    }

    // 4. Open claim lease.
    let (err, _) = bob.call(
        "nexus_research_claim",
        json!({"scope": "https://open.example/task", "leaseSecs": 300}),
    );
    assert!(!err);

    // Every blocker category must be present simultaneously.
    let conv = assert_all_surfaces_agree(home.path(), &mut dave, false);
    let codes = blocker_codes(&conv);
    for expected in [
        "DISPUTED_FACTS",
        "CRITICAL_SIGNAL",
        "MISSING_REQUIRED_EVIDENCE",
        "COVERAGE_REQUIRED_UNVERIFIED",
        "COVERAGE_REQUIRED_UNREAD",
        "STALE_EVIDENCE",
        "ACTIVE_CLAIMS",
        "UNRESOLVED_TASK",
    ] {
        assert!(
            codes.contains(&expected.to_string()),
            "missing {expected}: {conv}"
        );
    }

    // Verify priority ordering (CRITICAL before MEDIUM) and strict byte caps.
    assert_eq!(conv["blockers"][0]["severity"], "CRITICAL");
    for budget in [256usize, 600, 1200] {
        let (err, bounded) = dave.call(
            "nexus_research_convergence",
            json!({"budgetBytes": budget, "limit": 20}),
        );
        assert!(!err, "{bounded}");
        let bytes = serde_json::to_string(&bounded["result"]).unwrap().len();
        assert!(bytes <= budget, "budget {budget} exceeded: {bytes} bytes");
        assert_eq!(bounded["result"]["converged"], false);
        assert_eq!(
            bounded["result"]["returned"].as_u64().unwrap()
                + bounded["result"]["omitted"].as_u64().unwrap(),
            bounded["result"]["blockerCount"].as_u64().unwrap()
        );
    }

    // Clear all blockers except the last one (claim): MUST remain false!
    seed_extract(home.path(), "https://spec.example/v1", doc_text, false);
    let (err, _) = alice.call(
        "nexus_research_doc_mark_read",
        json!({"docId": doc_id, "expectedRevision": 1, "markAll": true}),
    );
    assert!(!err);
    let (err, _) = dave.call(
        "nexus_research_resolve_dispute",
        json!({
            "targetSeq": fact_seq,
            "disputeSeq": disp_seq,
            "corroborationSeq": cor_seq,
            "text": "resolved after audit",
            "citationUrl": "https://audit.example/res",
            "extractHash": h_res
        }),
    );
    assert!(!err);

    for sseq in sig_seqs {
        let (err, _) = dave.call(
            "nexus_research_signal_update",
            json!({
                "signalSeq": sseq,
                "status": "RESOLVED",
                "text": "resolved in combined test",
                "factRefs": [fact_seq],
                "citationUrl": "https://origin.example/fact",
                "extractHash": sha256_hex(b"base fact 42")
            }),
        );
        assert!(!err);
    }
    let conv = assert_all_surfaces_agree(home.path(), &mut dave, false);
    assert_eq!(blocker_codes(&conv), vec!["ACTIVE_CLAIMS"]);

    // Release final claim -> NOW converged across all 4 surfaces!
    let (err, _) = bob.call(
        "nexus_research_release",
        json!({"scope": "https://open.example/task"}),
    );
    assert!(!err);
    assert_all_surfaces_agree(home.path(), &mut dave, true);

    // Tampered ledger must fail closed with LEDGER_CORRUPT.
    let lpath = home.path().join("ledger.jsonl");
    let raw = std::fs::read_to_string(&lpath).unwrap();
    std::fs::write(
        &lpath,
        raw.replacen("baseline metric", "tampered metric", 1),
    )
    .unwrap();
    let (err, tampered) = dave.call("nexus_research_convergence", json!({}));
    assert!(err, "tampered ledger must fail closed: {tampered}");
    assert_eq!(tampered["error"]["code"], "LEDGER_CORRUPT", "{tampered}");

    alice.close();
    bob.close();
    carol.close();
    dave.close();
}

#[test]
fn protected_signals_refuse_expiry_and_block_all_surfaces_across_restart() {
    let home = temp_home();
    let cite = "https://resolve-policy.example/evidence";
    let h_sig = seed_extract(home.path(), cite, "verified resolution evidence", false);

    let mut alice = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alice"],
    );
    let mut bob = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "bob"],
    );
    let fact_seq = seed_converged_baseline(home.path(), &mut alice, &mut bob);
    assert_all_surfaces_agree(home.path(), &mut alice, true);

    let protected = [
        ("KNOWLEDGE_GAP", "CRITICAL", "CRITICAL_SIGNAL"),
        ("STALE_FINDING", "CRITICAL", "CRITICAL_SIGNAL"),
        ("MISSING_EVIDENCE", "LOW", "MISSING_REQUIRED_EVIDENCE"),
        ("MISSING_CITATION", "MEDIUM", "MISSING_REQUIRED_EVIDENCE"),
        ("CONTRADICTION", "HIGH", "UNRESOLVED_TASK"),
        ("SOURCE_CONFLICT", "HIGH", "UNRESOLVED_TASK"),
    ];

    let mut seqs: Vec<(u64, &str, &str, &str)> = Vec::new();
    for (kind, sev, expected_code) in protected {
        let (err, created) = alice.call(
            "nexus_research_signal_create",
            json!({
                "kind": kind,
                "severity": sev,
                "scope": "https://origin.example/fact",
                "text": format!("protected {kind} {sev}")
            }),
        );
        assert!(!err, "create {kind}/{sev} failed: {created}");
        seqs.push((
            created["result"]["signal"]["seq"].as_u64().unwrap(),
            kind,
            sev,
            expected_code,
        ));
    }

    // Acknowledge one protected signal; must still refuse EXPIRED and block.
    let (err, _) = bob.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": seqs[2].0,
            "status": "ACKNOWLEDGED",
            "text": "triaged protected missing evidence"
        }),
    );
    assert!(!err);

    // Every protected signal refuses EXPIRED (even with bound evidence on the first).
    for (i, (seq, kind, sev, _)) in seqs.iter().enumerate() {
        let args = if i == 0 {
            json!({
                "signalSeq": seq,
                "status": "EXPIRED",
                "text": "attempting reasoned expiry with evidence",
                "citationUrl": cite,
                "extractHash": h_sig
            })
        } else {
            json!({
                "signalSeq": seq,
                "status": "EXPIRED",
                "text": "attempting reasoned expiry"
            })
        };
        let (err, r) = bob.call("nexus_research_signal_update", args);
        assert!(err, "{kind}/{sev} must refuse EXPIRED: {r}");
        assert_eq!(
            r["error"]["code"], "SIGNAL_TRANSITION_INVALID",
            "{kind}/{sev}: {r}"
        );
    }

    let conv = assert_all_surfaces_agree(home.path(), &mut alice, false);
    let codes = blocker_codes(&conv);
    for expected in [
        "CRITICAL_SIGNAL",
        "MISSING_REQUIRED_EVIDENCE",
        "UNRESOLVED_TASK",
    ] {
        assert!(
            codes.contains(&expected.to_string()),
            "missing {expected} before restart: {conv}"
        );
    }
    alice.close();
    bob.close();

    // Restart both read-only and read-write servers against persisted state.
    let mut ro = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    let conv_ro = assert_all_surfaces_agree(home.path(), &mut ro, false);
    let codes_ro = blocker_codes(&conv_ro);
    for expected in [
        "CRITICAL_SIGNAL",
        "MISSING_REQUIRED_EVIDENCE",
        "UNRESOLVED_TASK",
    ] {
        assert!(
            codes_ro.contains(&expected.to_string()),
            "missing {expected} after restart: {conv_ro}"
        );
    }
    ro.close();

    let mut rw = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "carol"],
    );
    for (seq, kind, sev, expected_code) in &seqs {
        let (err, r) = rw.call(
            "nexus_research_signal_update",
            json!({
                "signalSeq": seq,
                "status": "EXPIRED",
                "text": "post-restart reasoned expiry attempt"
            }),
        );
        assert!(err, "{kind}/{sev} must refuse EXPIRED after restart: {r}");
        assert_eq!(
            r["error"]["code"], "SIGNAL_TRANSITION_INVALID",
            "{kind}/{sev} after restart: {r}"
        );
        let conv = assert_all_surfaces_agree(home.path(), &mut rw, false);
        assert!(
            blocker_codes(&conv).contains(&(*expected_code).to_string()),
            "{kind}/{sev} missing {expected_code} after restart refusal: {conv}"
        );
    }

    // Resolve all but the last protected signal; all surfaces must stay blocked.
    for (seq, kind, sev, _) in &seqs[..seqs.len() - 1] {
        let (err, r) = rw.call(
            "nexus_research_signal_update",
            json!({
                "signalSeq": seq,
                "status": "RESOLVED",
                "text": format!("resolved {kind}/{sev} with evidence"),
                "factRefs": [fact_seq],
                "citationUrl": "https://origin.example/fact",
                "extractHash": sha256_hex(b"base fact 42")
            }),
        );
        assert!(!err, "resolve {kind}/{sev} failed: {r}");
        assert_all_surfaces_agree(home.path(), &mut rw, false);
    }

    // Resolving the final protected signal with bound evidence converges all surfaces.
    let (last_seq, last_kind, last_sev, _) = seqs[seqs.len() - 1];
    let (err, r) = rw.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": last_seq,
            "status": "RESOLVED",
            "text": format!("resolved {last_kind}/{last_sev} with evidence"),
            "factRefs": [fact_seq],
            "citationUrl": "https://origin.example/fact",
            "extractHash": sha256_hex(b"base fact 42")
        }),
    );
    assert!(!err, "resolve final {last_kind}/{last_sev} failed: {r}");
    assert_all_surfaces_agree(home.path(), &mut rw, true);
    rw.close();
}

#[test]
fn escalated_contradiction_and_guidance_match_policy_across_surfaces() {
    let home = temp_home();

    let mut alice = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alice"],
    );
    let mut bob = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "bob"],
    );
    let fact_seq = seed_converged_baseline(home.path(), &mut alice, &mut bob);

    // 1. LOW CONTRADICTION allows expiry guidance on convergence & synthesis.
    let (err, c1) = alice.call(
        "nexus_research_signal_create",
        json!({
            "kind": "CONTRADICTION",
            "severity": "LOW",
            "scope": "https://origin.example/fact",
            "text": "possible margin discrepancy"
        }),
    );
    assert!(!err, "{c1}");
    let orig_seq = c1["result"]["signal"]["seq"].as_u64().unwrap();

    let conv_low = assert_all_surfaces_agree(home.path(), &mut alice, false);
    let low_expl = conv_low["blockers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["ref"] == format!("seq:{orig_seq}"))
        .unwrap()["explanation"]
        .as_str()
        .unwrap()
        .to_ascii_lowercase();
    assert!(low_expl.contains("explicitly expire"), "{low_expl}");

    // 2. Second agent dedups to CRITICAL -> guidance must drop expiry suggestion immediately.
    let (err, c2) = bob.call(
        "nexus_research_signal_create",
        json!({
            "kind": "CONTRADICTION",
            "severity": "CRITICAL",
            "scope": "HTTPS://ORIGIN.EXAMPLE:443/fact/",
            "text": "Possible  margin  discrepancy"
        }),
    );
    assert!(!err, "{c2}");
    assert_eq!(c2["result"]["signal"]["seq"], orig_seq);
    assert_eq!(c2["result"]["signal"]["severity"], "CRITICAL");

    let conv_crit = assert_all_surfaces_agree(home.path(), &mut alice, false);
    for b in conv_crit["blockers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["ref"] == format!("seq:{orig_seq}"))
    {
        let expl = b["explanation"].as_str().unwrap().to_ascii_lowercase();
        assert!(
            !expl.contains("expire"),
            "escalated CRITICAL blocker suggests expiry: {b}"
        );
    }

    let (err, synth) = alice.call("nexus_research_synthesis", json!({"budgetBytes": 16384}));
    assert!(!err, "{synth}");
    let md = synth["result"]["markdown"]
        .as_str()
        .unwrap()
        .to_ascii_lowercase();
    assert!(
        !md.contains("expire"),
        "escalated CRITICAL markdown suggests expiry:\n{md}"
    );
    let item = synth["result"]["missingInfo"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["ref"] == format!("sig:{orig_seq}"))
        .unwrap();
    let g = item["guidance"].as_str().unwrap_or("").to_ascii_lowercase();
    assert!(
        !g.is_empty() && !g.contains("expire"),
        "bad synthesis guidance: {item}"
    );

    // 3. Expiry MUST be refused; bound evidence resolution clears all surfaces.
    let (err, exp) = alice.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": orig_seq,
            "status": "EXPIRED",
            "text": "cannot expire escalated contradiction"
        }),
    );
    assert!(err, "{exp}");
    assert_eq!(exp["error"]["code"], "SIGNAL_TRANSITION_INVALID");

    let (err, res) = bob.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": orig_seq,
            "status": "RESOLVED",
            "text": "verified resolution",
            "factRefs": [fact_seq],
            "citationUrl": "https://origin.example/fact",
            "extractHash": sha256_hex(b"base fact 42")
        }),
    );
    assert!(!err, "{res}");
    assert_all_surfaces_agree(home.path(), &mut alice, true);

    alice.close();
    bob.close();
}
