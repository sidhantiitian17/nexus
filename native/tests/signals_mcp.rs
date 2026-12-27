//! Real-binary stdio MCP tests for structured signals and safe explicit
//! dispute resolution on `nexus --mcp --research`.
//!
//! Covers:
//! - opt-in discovery & strict schemas (no `agent`, `path`, `grant`, etc.)
//! - all 8 signal kinds, 4 severities, 4 statuses & state machine transitions
//! - strict pinned writer identity & spoofed-arg rejection
//! - source/fact ref validation & canonical deduplication
//! - no silent expiry & no parallel fact state
//! - persistence across restarts & authenticated chain tamper detection
//! - multi-process concurrency on signal dedup
//! - invalid evidence rejection on create and resolve
//! - safe evidence-bound explicit dispute resolution with independent verified
//!   corroboration and immutable audit history
//! - mere signal closure never clears a dispute
//! - bounded byte-budgeted output & priority ordering
//! - approval/browser regression safety

use ring::hmac::{self, Key, HMAC_SHA256};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

const SIGNAL_READ_TOOLS: &[&str] = &["nexus_research_signal_list", "nexus_research_dispute_audit"];

const SIGNAL_WRITE_TOOLS: &[&str] = &[
    "nexus_research_signal_create",
    "nexus_research_signal_update",
    "nexus_research_resolve_dispute",
];

const ALL_SIGNAL_TOOLS: &[&str] = &[
    "nexus_research_signal_create",
    "nexus_research_signal_update",
    "nexus_research_signal_list",
    "nexus_research_resolve_dispute",
    "nexus_research_dispute_audit",
];

const ALL_SIGNAL_KINDS: &[&str] = &[
    "KNOWLEDGE_GAP",
    "CONTRADICTION",
    "MISSING_CITATION",
    "FOLLOW_UP",
    "MISSING_EVIDENCE",
    "SOURCE_CONFLICT",
    "UNRESOLVED_QUESTION",
    "STALE_FINDING",
];

const ALL_SEVERITIES: &[&str] = &["LOW", "MEDIUM", "HIGH", "CRITICAL"];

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
                "clientInfo": {"name": "signals-test", "version": "0"}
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

fn reply_code(r: &Value) -> &str {
    r["error"]["code"].as_str().unwrap_or("")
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

fn seed_extract(home: &Path, url: &str, text: &str, truncated: bool) -> String {
    std::fs::create_dir_all(home).unwrap();
    std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700)).unwrap();
    let key_path = home.join("state.key");
    let key = if key_path.exists() {
        unhex(std::fs::read_to_string(&key_path).unwrap().trim())
    } else {
        let k = [0x5au8; 32];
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
    let prev_bytes = unhex(&prev);
    let mut msg = Vec::with_capacity(prev_bytes.len() + canonical.len());
    msg.extend_from_slice(&prev_bytes);
    msg.extend_from_slice(canonical.as_bytes());
    let mac = hmac_hex(&key, &msg);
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

fn confirm(reviewer: &mut Mcp, fact_seq: u64, url: &str, hash: &str) {
    let (err, result) = reviewer.call(
        "nexus_research_corroborate",
        json!({
            "targetSeq": fact_seq, "citationUrl": url, "extractHash": hash
        }),
    );
    assert!(!err, "{result}");
}

fn confirmed_fact(home: &Path, scope: &str, url: &str, hash: &str) -> u64 {
    let mut author = Mcp::spawn(home, &["--mcp", "--research", "--research-agent", "author"]);
    let mut reviewer = Mcp::spawn(
        home,
        &["--mcp", "--research", "--research-agent", "reviewer"],
    );
    let fact = post_fact(&mut author, scope, "verified claim", url, hash);
    let proof = "https://review.example/report";
    let corroboration = seed_extract(home, proof, "independent review", false);
    confirm(&mut reviewer, fact, proof, &corroboration);
    author.close();
    reviewer.close();
    fact
}

fn post_fact(m: &mut Mcp, scope: &str, text: &str, url: &str, hash: &str) -> u64 {
    let (err, r) = m.call(
        "nexus_research_fact",
        json!({
            "scope": scope,
            "text": text,
            "citationUrl": url,
            "extractHash": hash
        }),
    );
    assert!(!err, "post_fact failed: {r}");
    r["result"]["note"]["seq"].as_u64().unwrap()
}

#[test]
fn discovery_strict_schemas_and_pinned_writer() {
    let home = fresh_home();

    // Default --mcp hides signal tools and refuses calls.
    let mut def = Mcp::spawn(home.path(), &["--mcp"]);
    let names: Vec<String> = def
        .list_tools()
        .into_iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    for t in ALL_SIGNAL_TOOLS {
        assert!(!names.contains(&t.to_string()), "default leaked {t}");
    }
    let (is_err, r) = def.call("nexus_research_signal_list", json!({}));
    assert!(is_err);
    assert_eq!(reply_code(&r), "UNSUPPORTED_OP");
    def.close();

    // Read-only mode exposes only read tools; write tools refused.
    let mut ro = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    let names: Vec<String> = ro
        .list_tools()
        .into_iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    for t in SIGNAL_READ_TOOLS {
        assert!(names.contains(&t.to_string()), "ro missing {t}");
    }
    for t in SIGNAL_WRITE_TOOLS {
        assert!(!names.contains(&t.to_string()), "ro leaked write {t}");
        let (is_err, r) = ro.call(t, json!({}));
        assert!(is_err, "{t} must fail in read-only");
        assert_eq!(reply_code(&r), "RESEARCH_AGENT_REQUIRED", "{t}: {r}");
    }
    ro.close();

    // Read-write exposes all 5 signal/dispute tools with strict schemas.
    let mut rw = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "worker-1"],
    );
    let tools = rw.list_tools();
    for name in ALL_SIGNAL_TOOLS {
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

    // Spoofed identity / path / unknown fields rejected at JSON-RPC -32602.
    for (name, args) in [
        (
            "nexus_research_signal_create",
            json!({
                "kind": "KNOWLEDGE_GAP",
                "severity": "HIGH",
                "scope": "https://a.example/x",
                "text": "missing detail",
                "agent": "spoofed"
            }),
        ),
        (
            "nexus_research_signal_create",
            json!({
                "kind": "KNOWLEDGE_GAP",
                "severity": "HIGH",
                "scope": "https://a.example/x",
                "text": "missing detail",
                "path": "/tmp/evil"
            }),
        ),
        (
            "nexus_research_signal_update",
            json!({"signalSeq": 1, "status": "ACKNOWLEDGED", "agent": "spoofed"}),
        ),
        (
            "nexus_research_resolve_dispute",
            json!({
                "targetSeq": 1,
                "disputeSeq": 2,
                "corroborationSeq": 3,
                "text": "resolved",
                "citationUrl": "https://a.example/x",
                "extractHash": "a".repeat(64),
                "agent": "spoofed"
            }),
        ),
    ] {
        let r = rw.call_raw(name, args.clone());
        assert_eq!(r["error"]["code"], -32602, "{name} {args} -> {r}");
        assert_eq!(r["error"]["data"]["code"], "MALFORMED_INPUT");
    }
    rw.close();
}

#[test]
fn all_kinds_severities_statuses_lifecycle_and_no_silent_expiry() {
    let home = fresh_home();
    let h1 = seed_extract(home.path(), "https://a.example/doc", "alpha fact", false);
    let h2 = seed_extract(
        home.path(),
        "https://b.example/doc",
        "resolution doc",
        false,
    );

    let mut a = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "agent-a"],
    );
    let fact_seq = post_fact(
        &mut a,
        "https://a.example/doc",
        "alpha is 1",
        "https://a.example/doc",
        &h1,
    );

    // Create one signal of every kind, cycling through all 4 severities.
    let mut seqs = Vec::new();
    for (i, kind) in ALL_SIGNAL_KINDS.iter().enumerate() {
        let sev = ALL_SEVERITIES[i % ALL_SEVERITIES.len()];
        let (err, r) = a.call(
            "nexus_research_signal_create",
            json!({
                "kind": kind,
                "severity": sev,
                "scope": "https://a.example/doc",
                "text": format!("signal for {kind}"),
                "factRefs": [fact_seq],
                "sourceRefs": ["https://a.example/doc"]
            }),
        );
        assert!(!err, "{kind}/{sev}: {r}");
        assert_eq!(r["result"]["created"], true);
        assert_eq!(r["result"]["deduped"], false);
        let sig = &r["result"]["signal"];
        assert_eq!(sig["kind"], *kind);
        assert_eq!(sig["severity"], sev);
        assert_eq!(sig["status"], "OPEN");
        assert_eq!(sig["createdBy"], "agent-a");
        assert_eq!(sig["factRefs"], json!([fact_seq]));
        // No parallel fact state copied into signal object.
        assert!(sig.get("factStatus").is_none());
        assert!(sig.get("factText").is_none());
        seqs.push(sig["seq"].as_u64().unwrap());
    }

    // Read-only listing never silently expires any signal.
    let (err, list) = a.call("nexus_research_signal_list", json!({}));
    assert!(!err, "{list}");
    assert_eq!(list["result"]["total"], 8);
    assert_eq!(list["result"]["open"], 8);
    assert_eq!(list["result"]["acknowledged"], 0);
    assert_eq!(list["result"]["resolved"], 0);
    assert_eq!(list["result"]["expired"], 0);
    assert_eq!(list["result"]["criticalOpen"], 2);

    // Priority order: CRITICAL first, then HIGH, MEDIUM, LOW.
    let items = list["result"]["items"].as_array().unwrap();
    assert_eq!(items[0]["severity"], "CRITICAL");
    assert_eq!(items[1]["severity"], "CRITICAL");
    assert_eq!(items[2]["severity"], "HIGH");
    assert_eq!(items[items.len() - 1]["severity"], "LOW");

    // Transition: OPEN -> ACKNOWLEDGED.
    let (err, r) = a.call(
        "nexus_research_signal_update",
        json!({"signalSeq": seqs[0], "status": "ACKNOWLEDGED", "text": "triaged"}),
    );
    assert!(!err, "{r}");
    assert_eq!(r["result"]["signal"]["status"], "ACKNOWLEDGED");
    assert_eq!(r["result"]["signal"]["historyCount"], 2);

    // Duplicate OPEN -> ACKNOWLEDGED when already ACKNOWLEDGED rejected.
    let (err, r) = a.call(
        "nexus_research_signal_update",
        json!({"signalSeq": seqs[0], "status": "ACKNOWLEDGED"}),
    );
    assert!(err);
    assert_eq!(reply_code(&r), "SIGNAL_TRANSITION_INVALID", "{r}");

    let mut reviewer = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "reviewer"],
    );
    confirm(&mut reviewer, fact_seq, "https://b.example/doc", &h2);
    reviewer.close();
    // Transition: ACKNOWLEDGED -> RESOLVED (with bound evidence + rationale).
    let (err, r) = a.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": seqs[0],
            "status": "RESOLVED",
            "factRefs": [fact_seq],
            "text": "verified against doc b",
            "citationUrl": "https://b.example/doc",
            "extractHash": h2
        }),
    );
    assert!(!err, "{r}");
    assert_eq!(r["result"]["signal"]["status"], "RESOLVED");
    assert_eq!(r["result"]["signal"]["hasEvidence"], true);
    assert_eq!(r["result"]["signal"]["citationHost"], "b.example");
    assert_eq!(r["result"]["signal"]["historyCount"], 3);

    // Terminal state: RESOLVED -> EXPIRED or ACKNOWLEDGED refused.
    for next in ["ACKNOWLEDGED", "EXPIRED", "RESOLVED"] {
        let (err, r) = a.call(
            "nexus_research_signal_update",
            json!({
                "signalSeq": seqs[0],
                "status": next,
                "text": "cannot reopen",
                "citationUrl": "https://b.example/doc",
                "extractHash": h2
            }),
        );
        assert!(err, "RESOLVED -> {next} must fail");
        assert_eq!(reply_code(&r), "SIGNAL_TRANSITION_INVALID", "{next}: {r}");
    }

    // Explicit EXPIRED requires non-empty reason.
    let (err, r) = a.call(
        "nexus_research_signal_update",
        json!({"signalSeq": seqs[1], "status": "EXPIRED", "text": "  "}),
    );
    assert!(err);
    assert_eq!(reply_code(&r), "SIGNAL_INVALID", "{r}");

    let (err, r) = a.call(
        "nexus_research_signal_update",
        json!({"signalSeq": seqs[1], "status": "EXPIRED", "text": "superseded scope"}),
    );
    assert!(!err, "{r}");
    assert_eq!(r["result"]["signal"]["status"], "EXPIRED");

    // EXPIRED is terminal.
    let (err, r) = a.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": seqs[1],
            "status": "RESOLVED",
            "text": "late resolve",
            "citationUrl": "https://b.example/doc",
            "extractHash": h2
        }),
    );
    assert!(err);
    assert_eq!(reply_code(&r), "SIGNAL_TRANSITION_INVALID", "{r}");

    // Unknown/non-signal seq rejected.
    let (err, r) = a.call(
        "nexus_research_signal_update",
        json!({"signalSeq": fact_seq, "status": "ACKNOWLEDGED"}),
    );
    assert!(err);
    assert_eq!(reply_code(&r), "SIGNAL_NOT_FOUND", "{r}");

    // Final counts reflect exact lifecycle without silent mutations.
    let (err, list) = a.call("nexus_research_signal_list", json!({}));
    assert!(!err);
    assert_eq!(list["result"]["open"], 6);
    assert_eq!(list["result"]["acknowledged"], 0);
    assert_eq!(list["result"]["resolved"], 1);
    assert_eq!(list["result"]["expired"], 1);

    a.close();
}

#[test]
fn invalid_evidence_refs_and_dedup_rules() {
    let home = fresh_home();
    let h1 = seed_extract(home.path(), "https://a.example/p", "fact content", false);
    let h_trunc = seed_extract(
        home.path(),
        "https://t.example/p",
        "truncated content",
        true,
    );

    let mut a = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "agent-a"],
    );
    let fact_seq = post_fact(
        &mut a,
        "https://a.example/p",
        "fact 1",
        "https://a.example/p",
        &h1,
    );
    let (err, obs) = a.call(
        "nexus_research_note",
        json!({"kind": "OBSERVED", "scope": "https://a.example/p", "text": "just observed"}),
    );
    assert!(!err);
    let obs_seq = obs["result"]["note"]["seq"].as_u64().unwrap();

    // Invalid kind / severity / empty text / dangling factRef / non-fact ref / bad sourceRef.
    for (args, expect_code) in [
        (
            json!({"kind": "BOGUS", "severity": "LOW", "scope": "https://a.example/p", "text": "x"}),
            "SIGNAL_INVALID",
        ),
        (
            json!({"kind": "KNOWLEDGE_GAP", "severity": "SEVERE", "scope": "https://a.example/p", "text": "x"}),
            "SIGNAL_INVALID",
        ),
        (
            json!({"kind": "KNOWLEDGE_GAP", "severity": "LOW", "scope": "https://a.example/p", "text": "   "}),
            "SIGNAL_INVALID",
        ),
        (
            json!({"kind": "KNOWLEDGE_GAP", "severity": "LOW", "scope": "https://a.example/p", "text": "x", "factRefs": [999]}),
            "RESEARCH_TARGET_INVALID",
        ),
        (
            json!({"kind": "KNOWLEDGE_GAP", "severity": "LOW", "scope": "https://a.example/p", "text": "x", "factRefs": [obs_seq]}),
            "RESEARCH_TARGET_INVALID",
        ),
        (
            json!({"kind": "KNOWLEDGE_GAP", "severity": "LOW", "scope": "https://a.example/p", "text": "x", "sourceRefs": ["http://127.0.0.1:8080/x"]}),
            "SIGNAL_INVALID",
        ),
        (
            json!({"kind": "KNOWLEDGE_GAP", "severity": "LOW", "scope": "https://a.example/p", "text": "x", "sourceRefs": ["https://a.example@evil.example/x"]}),
            "SIGNAL_INVALID",
        ),
        // Invalid optional evidence on create.
        (
            json!({"kind": "STALE_FINDING", "severity": "HIGH", "scope": "https://a.example/p", "text": "x", "citationUrl": "https://a.example/p", "extractHash": "f".repeat(64)}),
            "LEDGER_EVIDENCE_UNBOUND",
        ),
        (
            json!({"kind": "STALE_FINDING", "severity": "HIGH", "scope": "https://a.example/p", "text": "x", "citationUrl": "https://t.example/p", "extractHash": h_trunc}),
            "LEDGER_EVIDENCE_UNBOUND",
        ),
        (
            json!({"kind": "STALE_FINDING", "severity": "HIGH", "scope": "https://a.example/p", "text": "x", "citationUrl": "https://a.example/p"}),
            "LEDGER_FACT_UNVERIFIED",
        ),
        // Too many sourceRefs (>8).
        (
            json!({
                "kind": "MISSING_CITATION",
                "severity": "LOW",
                "scope": "https://a.example/p",
                "text": "too many",
                "sourceRefs": (0..9).map(|i| format!("https://s{i}.example/p")).collect::<Vec<_>>()
            }),
            "SIGNAL_INVALID",
        ),
    ] {
        let (err, r) = a.call("nexus_research_signal_create", args.clone());
        assert!(err, "expected error for {args}");
        assert_eq!(reply_code(&r), expect_code, "{args}: {r}");
    }

    // Create canonical signal, then verify dedup across casing/whitespace/URL normalization.
    let (err, c1) = a.call(
        "nexus_research_signal_create",
        json!({
            "kind": "MISSING_EVIDENCE",
            "severity": "MEDIUM",
            "scope": "https://a.example/p",
            "text": "Need audited   Q4 revenue",
            "factRefs": [fact_seq],
            "sourceRefs": ["https://a.example/p"]
        }),
    );
    assert!(!err, "{c1}");
    let sig_seq = c1["result"]["signal"]["seq"].as_u64().unwrap();
    assert_eq!(c1["result"]["deduped"], false);

    let (err, c2) = a.call(
        "nexus_research_signal_create",
        json!({
            "kind": "MISSING_EVIDENCE",
            "severity": "CRITICAL",
            "scope": "HTTPS://A.EXAMPLE:443/p/#frag",
            "text": "need   audited q4 revenue",
            "factRefs": [fact_seq],
            "sourceRefs": ["HTTPS://A.EXAMPLE:443/p/"]
        }),
    );
    assert!(!err, "{c2}");
    assert_eq!(c2["result"]["created"], false);
    assert_eq!(c2["result"]["deduped"], true);
    assert_eq!(c2["result"]["signal"]["seq"], sig_seq);
    // Higher severity escalates via append-only SIGNAL_UPDATE (original seq preserved).
    assert_eq!(c2["result"]["signal"]["severity"], "CRITICAL");
    assert_eq!(c2["result"]["signal"]["historyCount"], 2);

    // Resolve without evidence / with invented hash / with truncated extract / empty text must fail.
    for (args, expect_code) in [
        (
            json!({"signalSeq": sig_seq, "status": "RESOLVED", "text": "done"}),
            "LEDGER_FACT_UNVERIFIED",
        ),
        (
            json!({"signalSeq": sig_seq, "status": "RESOLVED", "text": "  ", "citationUrl": "https://a.example/p", "extractHash": h1}),
            "SIGNAL_INVALID",
        ),
        (
            json!({"signalSeq": sig_seq, "status": "RESOLVED", "text": "done", "citationUrl": "https://a.example/p", "extractHash": "e".repeat(64)}),
            "LEDGER_EVIDENCE_UNBOUND",
        ),
        (
            json!({"signalSeq": sig_seq, "status": "RESOLVED", "text": "done", "citationUrl": "https://t.example/p", "extractHash": h_trunc}),
            "LEDGER_EVIDENCE_UNBOUND",
        ),
    ] {
        let (err, r) = a.call("nexus_research_signal_update", args.clone());
        assert!(err, "resolve must fail for {args}");
        assert_eq!(reply_code(&r), expect_code, "{args}: {r}");
    }

    // Valid resolve works; re-creating the same signal afterwards IS allowed (new seq).
    let mut reviewer = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "reviewer"],
    );
    let url = "https://review.example/q4";
    let hash = seed_extract(home.path(), url, "independent review", false);
    confirm(&mut reviewer, fact_seq, url, &hash);
    let (err, r) = reviewer.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": sig_seq,
            "status": "RESOLVED",
            "factRefs": [fact_seq],
            "text": "evidence attached",
            "citationUrl": "https://a.example/p",
            "extractHash": h1
        }),
    );
    assert!(!err, "{r}");
    reviewer.close();
    let (err, c3) = a.call(
        "nexus_research_signal_create",
        json!({
            "kind": "MISSING_EVIDENCE",
            "severity": "MEDIUM",
            "scope": "https://a.example/p",
            "text": "Need audited Q4 revenue",
            "factRefs": [fact_seq],
            "sourceRefs": ["https://a.example/p"]
        }),
    );
    assert!(!err, "{c3}");
    assert_eq!(c3["result"]["created"], true);
    assert_ne!(c3["result"]["signal"]["seq"].as_u64().unwrap(), sig_seq);

    a.close();
}

#[test]
fn safe_dispute_resolution_requires_independent_corroboration_and_signal_closure_never_clears() {
    let home = fresh_home();
    let h_fact = seed_extract(
        home.path(),
        "https://origin.example/item",
        "price 100",
        false,
    );
    let h_corr = seed_extract(
        home.path(),
        "https://verify.example/item",
        "price 100 verified",
        false,
    );
    let h_disp = seed_extract(
        home.path(),
        "https://counter.example/item",
        "price 120 rumor",
        false,
    );
    let h_res1 = seed_extract(
        home.path(),
        "https://audit1.example/item",
        "confirmed 100 audit1",
        false,
    );
    let h_res2 = seed_extract(
        home.path(),
        "https://audit2.example/item",
        "confirmed 100 audit2",
        false,
    );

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
    let mut eve = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "eve"],
    );

    let fact_seq = post_fact(
        &mut alice,
        "https://origin.example/item",
        "price is 100",
        "https://origin.example/item",
        &h_fact,
    );

    // Carol disputes BEFORE any corroboration exists.
    let (err, d1) = carol.call(
        "nexus_research_dispute",
        json!({
            "targetSeq": fact_seq,
            "text": "conflicting quote 120",
            "citationUrl": "https://counter.example/item",
            "extractHash": h_disp
        }),
    );
    assert!(!err, "{d1}");
    let disp1_seq = d1["result"]["note"]["seq"].as_u64().unwrap();

    // Closing a CONTRADICTION signal referencing the disputed fact MUST NEVER clear the dispute!
    let (err, sig) = dave.call(
        "nexus_research_signal_create",
        json!({
            "kind": "CONTRADICTION",
            "severity": "HIGH",
            "scope": "https://origin.example/item",
            "text": "price conflict on fact",
            "factRefs": [fact_seq]
        }),
    );
    assert!(!err, "{sig}");
    let sig_seq = sig["result"]["signal"]["seq"].as_u64().unwrap();
    let (err, _) = dave.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": sig_seq,
            "status": "RESOLVED",
            "factRefs": [fact_seq],
            "text": "closed signal only",
            "citationUrl": "https://origin.example/item",
            "extractHash": h_fact
        }),
    );
    assert!(!err);
    let (_, dig) = dave.call("nexus_research_digest", json!({}));
    assert_eq!(dig["result"]["disputed"], 1);
    assert_eq!(dig["result"]["ready"], false);

    // Without corroboration, resolve_dispute MUST fail.
    let (err, r) = dave.call(
        "nexus_research_resolve_dispute",
        json!({
            "targetSeq": fact_seq,
            "disputeSeq": disp1_seq,
            "corroborationSeq": 999,
            "text": "cannot resolve without corrob",
            "citationUrl": "https://audit1.example/item",
            "extractHash": h_res1
        }),
    );
    assert!(err);
    assert_eq!(reply_code(&r), "RESEARCH_CORROBORATION_REQUIRED", "{r}");

    // Bob adds independent verified corroboration.
    let (err, cor) = bob.call(
        "nexus_research_corroborate",
        json!({
            "targetSeq": fact_seq,
            "citationUrl": "https://verify.example/item",
            "extractHash": h_corr,
            "text": "independently confirmed 100"
        }),
    );
    assert!(!err, "{cor}");
    let cor_seq = cor["result"]["note"]["seq"].as_u64().unwrap();

    // CRITICAL closure must wait until *both* disputes have cleared.
    let (err, critical) = dave.call(
        "nexus_research_signal_create",
        json!({
            "kind": "CONTRADICTION", "severity": "CRITICAL",
            "scope": "https://origin.example/item", "text": "price conflict on fact",
            "factRefs": [fact_seq]
        }),
    );
    assert!(!err, "{critical}");
    let closure = json!({
        "signalSeq": critical["result"]["signal"]["seq"], "status": "RESOLVED",
        "factRefs": [fact_seq], "text": "reviewed price against second source",
        "citationUrl": "https://verify.example/item", "extractHash": h_corr
    });
    let (err, rejected) = eve.call("nexus_research_signal_update", closure.clone());
    assert!(err);
    assert_eq!(reply_code(&rejected), "SIGNAL_TRANSITION_INVALID");

    // Author (alice) cannot resolve own fact's dispute.
    let (err, r) = alice.call(
        "nexus_research_resolve_dispute",
        json!({
            "targetSeq": fact_seq,
            "disputeSeq": disp1_seq,
            "corroborationSeq": cor_seq,
            "text": "author self clear",
            "citationUrl": "https://audit1.example/item",
            "extractHash": h_res1
        }),
    );
    assert!(err);
    assert_eq!(reply_code(&r), "RESEARCH_NOT_INDEPENDENT", "{r}");

    // Disputer (carol) cannot resolve own dispute.
    let (err, r) = carol.call(
        "nexus_research_resolve_dispute",
        json!({
            "targetSeq": fact_seq,
            "disputeSeq": disp1_seq,
            "corroborationSeq": cor_seq,
            "text": "disputer self clear",
            "citationUrl": "https://audit1.example/item",
            "extractHash": h_res1
        }),
    );
    assert!(err);
    assert_eq!(reply_code(&r), "RESEARCH_NOT_INDEPENDENT", "{r}");

    // Echoing fact host/hash or dispute hash or unbound evidence refused.
    for (url, hash, expect_code) in [
        (
            "https://origin.example/item",
            h_fact.clone(),
            "RESEARCH_NOT_INDEPENDENT",
        ),
        (
            "https://counter.example/item",
            h_disp.clone(),
            "RESEARCH_NOT_INDEPENDENT",
        ),
        (
            "https://audit1.example/item",
            "c".repeat(64),
            "LEDGER_EVIDENCE_UNBOUND",
        ),
    ] {
        let (err, r) = dave.call(
            "nexus_research_resolve_dispute",
            json!({
                "targetSeq": fact_seq,
                "disputeSeq": disp1_seq,
                "corroborationSeq": cor_seq,
                "text": "bad evidence",
                "citationUrl": url,
                "extractHash": hash
            }),
        );
        assert!(err, "{url} must fail");
        assert_eq!(reply_code(&r), expect_code, "{url}: {r}");
    }

    // Add a SECOND dispute by eve BEFORE resolving the first.
    let (err, d2) = eve.call(
        "nexus_research_dispute",
        json!({"targetSeq": fact_seq, "text": "second objection"}),
    );
    assert!(!err, "{d2}");
    let disp2_seq = d2["result"]["note"]["seq"].as_u64().unwrap();

    // Dave resolves dispute 1 ONLY -> fact MUST remain DISPUTED because dispute 2 is active.
    let (err, res1) = dave.call(
        "nexus_research_resolve_dispute",
        json!({
            "targetSeq": fact_seq,
            "disputeSeq": disp1_seq,
            "corroborationSeq": cor_seq,
            "text": "verified primary filing matches 100",
            "citationUrl": "https://audit1.example/item",
            "extractHash": h_res1
        }),
    );
    assert!(!err, "{res1}");
    let (_, dig) = dave.call("nexus_research_digest", json!({}));
    assert_eq!(dig["result"]["disputed"], 1);
    assert_eq!(dig["result"]["resolvedDisputes"], 1);
    assert_eq!(dig["result"]["ready"], false);

    let (err, rejected) = eve.call("nexus_research_signal_update", closure.clone());
    assert!(err);
    assert_eq!(reply_code(&rejected), "SIGNAL_TRANSITION_INVALID");

    // Double-resolving dispute 1 refused.
    let (err, r) = dave.call(
        "nexus_research_resolve_dispute",
        json!({
            "targetSeq": fact_seq,
            "disputeSeq": disp1_seq,
            "corroborationSeq": cor_seq,
            "text": "duplicate resolve",
            "citationUrl": "https://audit2.example/item",
            "extractHash": h_res2
        }),
    );
    assert!(err);
    assert_eq!(reply_code(&r), "RESEARCH_DUPLICATE", "{r}");

    // Dave resolves dispute 2 before the critical signal can close.
    let (err, res2) = dave.call(
        "nexus_research_resolve_dispute",
        json!({
            "targetSeq": fact_seq,
            "disputeSeq": disp2_seq,
            "corroborationSeq": cor_seq,
            "text": "second objection addressed via audit2",
            "citationUrl": "https://audit2.example/item",
            "extractHash": h_res2
        }),
    );
    assert!(!err, "{res2}");
    let (err, resolved) = eve.call("nexus_research_signal_update", closure);
    assert!(!err, "{resolved}");
    assert_eq!(
        resolved["result"]["signal"]["resolution"]["matchedNoteSeq"],
        cor_seq
    );
    let (_, dig) = dave.call("nexus_research_digest", json!({}));
    assert_eq!(dig["result"]["disputed"], 0);
    assert_eq!(dig["result"]["corroborated"], 1);
    assert_eq!(dig["result"]["resolvedDisputes"], 2);
    assert_eq!(dig["result"]["ready"], true);

    // Audit history preserves both disputes and both resolutions immutably.
    let (err, audit) = dave.call(
        "nexus_research_dispute_audit",
        json!({"targetSeq": fact_seq}),
    );
    assert!(!err, "{audit}");
    assert_eq!(audit["result"]["totalDisputes"], 2);
    assert_eq!(audit["result"]["activeDisputes"], 0);
    assert_eq!(audit["result"]["resolvedDisputes"], 2);
    let ds = audit["result"]["disputes"].as_array().unwrap();
    assert_eq!(ds.len(), 2);
    assert_eq!(ds[0]["status"], "RESOLVED");
    assert_eq!(ds[0]["disputer"], "carol");
    assert_eq!(ds[0]["resolution"]["resolver"], "dave");
    assert_eq!(ds[0]["resolution"]["corroborationSeq"], cor_seq);
    assert_eq!(ds[1]["status"], "RESOLVED");
    assert_eq!(ds[1]["disputer"], "eve");

    // A new dispute after resolution re-blocks ready: true.
    let (err, _) = bob.call(
        "nexus_research_dispute",
        json!({"targetSeq": fact_seq, "text": "fresh post-resolution concern"}),
    );
    assert!(!err);
    let (_, dig) = dave.call("nexus_research_digest", json!({}));
    assert_eq!(dig["result"]["disputed"], 1);
    assert_eq!(dig["result"]["ready"], false);

    alice.close();
    bob.close();
    carol.close();
    dave.close();
    eve.close();
}

#[test]
fn persistence_tamper_detection_and_bounded_output() {
    let home = fresh_home();
    let mut m1 = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "worker-1"],
    );
    for i in 0..15 {
        let (err, r) = m1.call(
            "nexus_research_signal_create",
            json!({
                "kind": ALL_SIGNAL_KINDS[i % ALL_SIGNAL_KINDS.len()],
                "severity": ALL_SEVERITIES[i % ALL_SEVERITIES.len()],
                "scope": format!("https://s{i}.example/item"),
                "text": format!("persistent signal item {i} with padding text to test byte budgets")
            }),
        );
        assert!(!err, "{r}");
    }
    m1.close();

    // Restart: read-only process sees all 15 and respects strict byte budgets.
    let mut m2 = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    for budget in [256usize, 600, 1200] {
        let (err, r) = m2.call(
            "nexus_research_signal_list",
            json!({"budgetBytes": budget, "limit": 50}),
        );
        assert!(!err, "{r}");
        let len = serde_json::to_string(&r["result"]).unwrap().len();
        assert!(len <= budget, "budget {budget} exceeded: got {len}");
        assert_eq!(r["result"]["total"], 15);
        assert_eq!(
            r["result"]["returned"].as_u64().unwrap() + r["result"]["omitted"].as_u64().unwrap(),
            15
        );
        assert!(r["result"]["truncated"].as_bool().unwrap());
    }
    // Filter by kind and severity.
    let (err, crit) = m2.call(
        "nexus_research_signal_list",
        json!({"severity": "CRITICAL"}),
    );
    assert!(!err, "{crit}");
    assert!(crit["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|i| i["severity"] == "CRITICAL"));
    m2.close();

    // Tamper with a signal line on disk -> fail closed (LEDGER_CORRUPT).
    let ledger_path = home.path().join("ledger.jsonl");
    let raw = std::fs::read_to_string(&ledger_path).unwrap();
    let tampered = raw.replacen("persistent signal item 0", "tampered signal item 0", 1);
    assert_ne!(raw, tampered);
    std::fs::write(&ledger_path, tampered).unwrap();

    let mut m3 = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    let (err, r) = m3.call("nexus_research_signal_list", json!({}));
    assert!(err);
    assert_eq!(reply_code(&r), "LEDGER_CORRUPT", "{r}");
    m3.close();
}

#[test]
fn concurrent_signal_creation_dedups_exactly_once() {
    let home = fresh_home();
    let dir = home.path().to_path_buf();
    let mut handles = Vec::new();
    for i in 0..8 {
        let dir = dir.clone();
        handles.push(std::thread::spawn(move || {
            let agent = format!("sig-racer-{i}");
            let mut m = Mcp::spawn(&dir, &["--mcp", "--research", "--research-agent", &agent]);
            let (err, r) = m.call(
                "nexus_research_signal_create",
                json!({
                    "kind": "KNOWLEDGE_GAP",
                    "severity": "HIGH",
                    "scope": "https://race.example/topic",
                    "text": "shared open question under contention"
                }),
            );
            assert!(!err, "{r}");
            let created = r["result"]["created"].as_bool().unwrap();
            let seq = r["result"]["signal"]["seq"].as_u64().unwrap();
            m.close();
            (created, seq)
        }));
    }
    let results: Vec<(bool, u64)> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let created_count = results.iter().filter(|(c, _)| *c).count();
    assert_eq!(created_count, 1, "expected 1 creator, got {results:?}");
    let first_seq = results[0].1;
    assert!(
        results.iter().all(|(_, s)| *s == first_seq),
        "all racers must converge on same seq: {results:?}"
    );
}

#[test]
fn approval_and_browser_refusal_regressions_preserved() {
    let home = fresh_home();
    let mut m = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "worker-1"],
    );
    let (err, ping) = m.call("ping", json!({}));
    assert!(!err, "{ping}");
    let (err, consent) = m.call("consent_approve", json!({}));
    assert!(err);
    assert_eq!(reply_code(&consent), "CONSENT_HUMAN_ONLY");
    let (err, trade) = m.call("trade_approve", json!({}));
    assert!(err);
    assert_eq!(reply_code(&trade), "TRADE_HUMAN_ONLY");
    let (err, spend) = m.call(
        "spend",
        json!({"amountMinor": 100, "currency": "USD", "spendId": "s1"}),
    );
    assert!(err);
    assert_eq!(reply_code(&spend), "BUNDLE_NOT_ALLOWED");
    m.close();
}

fn append_legacy_expired_signal_update(
    home: &Path,
    seq: u64,
    target_seq: u64,
    scope: &str,
    reason: &str,
) {
    let key_path = home.join("state.key");
    let key = unhex(std::fs::read_to_string(&key_path).unwrap().trim());
    let ledger_path = home.join("ledger.jsonl");
    let raw = std::fs::read_to_string(&ledger_path).unwrap();
    let last: Value = serde_json::from_str(raw.lines().last().unwrap()).unwrap();
    let prev = last["mac"].as_str().unwrap().to_string();
    let ts = now_unix();
    let canonical = format!(
        "{{\"seq\":{},\"ts\":{},\"kind\":\"SIGNAL_UPDATE\",\"agent\":\"legacy-agent\",\"scope\":{},\"text\":{},\"targetSeq\":{},\"signal\":{{\"status\":\"EXPIRED\"}},\"prev\":{}}}",
        seq,
        ts,
        serde_json::to_string(scope).unwrap(),
        serde_json::to_string(reason).unwrap(),
        target_seq,
        serde_json::to_string(&prev).unwrap()
    );
    let prev_bytes = unhex(&prev);
    let mut msg = Vec::with_capacity(prev_bytes.len() + canonical.len());
    msg.extend_from_slice(&prev_bytes);
    msg.extend_from_slice(canonical.as_bytes());
    let mac = hmac_hex(&key, &msg);
    let line = format!(
        "{},\"mac\":{}}}\n",
        &canonical[..canonical.len() - 1],
        serde_json::to_string(&mac).unwrap()
    );
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(&ledger_path)
        .unwrap();
    f.write_all(line.as_bytes()).unwrap();
    f.sync_all().unwrap();
}

#[test]
fn protected_signals_refuse_expiry_and_preserve_low_risk_expiry_across_restart() {
    let home = fresh_home();
    let cite = "https://evidence.example/report";
    let hash = seed_extract(home.path(), cite, "complete audit extract", false);

    let mut rw = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "worker-1"],
    );

    let protected = [
        ("KNOWLEDGE_GAP", "CRITICAL", "https://pr0.example/doc"),
        ("MISSING_EVIDENCE", "LOW", "https://pr1.example/doc"),
        ("MISSING_CITATION", "LOW", "https://pr2.example/doc"),
        ("CONTRADICTION", "HIGH", "https://pr3.example/doc"),
        ("SOURCE_CONFLICT", "HIGH", "https://pr4.example/doc"),
    ];
    let mut protected_seqs = Vec::new();
    for (kind, sev, scope) in protected {
        let (err, r) = rw.call(
            "nexus_research_signal_create",
            json!({
                "kind": kind,
                "severity": sev,
                "scope": scope,
                "text": format!("protected {kind} {sev}")
            }),
        );
        assert!(!err, "{kind}/{sev}: {r}");
        protected_seqs.push(r["result"]["signal"]["seq"].as_u64().unwrap());
    }

    let allowed = [
        ("KNOWLEDGE_GAP", "HIGH", "https://al0.example/doc"),
        ("FOLLOW_UP", "MEDIUM", "https://al1.example/doc"),
        ("STALE_FINDING", "LOW", "https://al2.example/doc"),
        ("UNRESOLVED_QUESTION", "LOW", "https://al3.example/doc"),
        ("CONTRADICTION", "LOW", "https://al4.example/doc"),
        ("SOURCE_CONFLICT", "MEDIUM", "https://al5.example/doc"),
    ];
    let mut allowed_seqs = Vec::new();
    for (kind, sev, scope) in allowed {
        let (err, r) = rw.call(
            "nexus_research_signal_create",
            json!({
                "kind": kind,
                "severity": sev,
                "scope": scope,
                "text": format!("low-risk {kind} {sev}")
            }),
        );
        assert!(!err, "{kind}/{sev}: {r}");
        allowed_seqs.push(r["result"]["signal"]["seq"].as_u64().unwrap());
    }

    // Before expiry attempts: all 11 open, 1 criticalOpen.
    let (err, before) = rw.call("nexus_research_signal_list", json!({}));
    assert!(!err, "{before}");
    assert_eq!(before["result"]["open"], 11);
    assert_eq!(before["result"]["expired"], 0);
    assert_eq!(before["result"]["criticalOpen"], 1);

    // Every protected signal refuses EXPIRED, even with bound evidence attached.
    for (i, seq) in protected_seqs.iter().enumerate() {
        let args = if i == 0 {
            json!({
                "signalSeq": seq,
                "status": "EXPIRED",
                "text": "trying reasoned expiry with evidence",
                "citationUrl": cite,
                "extractHash": hash
            })
        } else {
            json!({
                "signalSeq": seq,
                "status": "EXPIRED",
                "text": "trying reasoned expiry"
            })
        };
        let (err, r) = rw.call("nexus_research_signal_update", args);
        assert!(err, "protected seq {seq} must refuse EXPIRED: {r}");
        assert_eq!(reply_code(&r), "SIGNAL_TRANSITION_INVALID", "{seq}: {r}");
    }

    // Low-risk explicit expiry continues to succeed.
    for seq in &allowed_seqs {
        let (err, r) = rw.call(
            "nexus_research_signal_update",
            json!({
                "signalSeq": seq,
                "status": "EXPIRED",
                "text": "scope superseded"
            }),
        );
        assert!(!err, "allowed seq {seq} must expire: {r}");
        assert_eq!(r["result"]["signal"]["status"], "EXPIRED");
    }

    let (err, after) = rw.call("nexus_research_signal_list", json!({}));
    assert!(!err, "{after}");
    assert_eq!(after["result"]["open"], 5);
    assert_eq!(after["result"]["expired"], 6);
    assert_eq!(after["result"]["criticalOpen"], 1);
    rw.close();

    // After restart (read-only): exact same counts and statuses.
    let mut ro = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    let (err, restarted) = ro.call("nexus_research_signal_list", json!({}));
    assert!(!err, "{restarted}");
    assert_eq!(restarted["result"]["open"], 5);
    assert_eq!(restarted["result"]["expired"], 6);
    assert_eq!(restarted["result"]["criticalOpen"], 1);
    ro.close();

    // After restart (read-write): protected critical signal can be RESOLVED with evidence.
    let mut rw2 = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "worker-2"],
    );
    let fact_seq = confirmed_fact(home.path(), "https://pr0.example/doc", cite, &hash);
    let (err, res) = rw2.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": protected_seqs[0],
            "status": "RESOLVED",
            "factRefs": [fact_seq],
            "text": "resolved with verified report",
            "citationUrl": cite,
            "extractHash": hash
        }),
    );
    assert!(!err, "{res}");
    assert_eq!(res["result"]["signal"]["status"], "RESOLVED");
    assert_eq!(res["result"]["signal"]["hasEvidence"], true);
    rw2.close();

    let mut ro2 = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    let (err, final_list) = ro2.call("nexus_research_signal_list", json!({}));
    assert!(!err, "{final_list}");
    assert_eq!(final_list["result"]["open"], 4);
    assert_eq!(final_list["result"]["resolved"], 1);
    assert_eq!(final_list["result"]["expired"], 6);
    assert_eq!(final_list["result"]["criticalOpen"], 0);
    ro2.close();
}

#[test]
fn legacy_invalid_expiry_does_not_clear_blocker_and_allows_subsequent_resolution() {
    let home = fresh_home();
    let cite = "https://audit.example/filing";
    let hash = seed_extract(home.path(), cite, "primary filing verification", false);

    let mut m1 = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "worker-1"],
    );
    let specs = [
        ("FOLLOW_UP", "CRITICAL", "https://leg0.example/doc"),
        ("MISSING_EVIDENCE", "LOW", "https://leg1.example/doc"),
        ("MISSING_CITATION", "LOW", "https://leg2.example/doc"),
        ("CONTRADICTION", "HIGH", "https://leg3.example/doc"),
        ("SOURCE_CONFLICT", "HIGH", "https://leg4.example/doc"),
        ("KNOWLEDGE_GAP", "MEDIUM", "https://leg5.example/doc"),
    ];
    let mut seqs = Vec::new();
    for (kind, sev, scope) in specs {
        let (err, r) = m1.call(
            "nexus_research_signal_create",
            json!({
                "kind": kind,
                "severity": sev,
                "scope": scope,
                "text": format!("legacy {kind} {sev}")
            }),
        );
        assert!(!err, "{kind}/{sev}: {r}");
        seqs.push((r["result"]["signal"]["seq"].as_u64().unwrap(), scope));
    }
    // Acknowledge one protected signal before the historical invalid expiry.
    let (err, ack) = m1.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": seqs[1].0,
            "status": "ACKNOWLEDGED",
            "text": "triaged before legacy expiry"
        }),
    );
    assert!(!err, "{ack}");
    let first_next_seq = ack["result"]["signal"]["lastSeq"].as_u64().unwrap() + 1;
    m1.close();

    // Append authenticated historical EXPIRED records for all 6 signals.
    for (next_seq, (target_seq, scope)) in (first_next_seq..).zip(&seqs) {
        append_legacy_expired_signal_update(
            home.path(),
            next_seq,
            *target_seq,
            scope,
            "pre-policy reasoned expiry",
        );
    }

    // Read-only restart: chain verifies, protected signals stay active, only low-risk expires.
    let mut ro = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    let (err, list) = ro.call("nexus_research_signal_list", json!({}));
    assert!(!err, "{list}");
    assert_eq!(list["result"]["open"], 4);
    assert_eq!(list["result"]["acknowledged"], 1);
    assert_eq!(list["result"]["expired"], 1);
    assert_eq!(list["result"]["resolved"], 0);
    assert_eq!(list["result"]["criticalOpen"], 1);
    let items = list["result"]["items"].as_array().unwrap();
    for (i, (seq, _)) in seqs.iter().enumerate() {
        let item = items.iter().find(|it| it["seq"] == *seq).unwrap();
        match i {
            1 => {
                assert_eq!(item["status"], "ACKNOWLEDGED");
                assert_eq!(item["historyCount"], 2);
                assert!(item.get("resolutionNote").is_none());
            }
            5 => {
                assert_eq!(item["status"], "EXPIRED");
                assert_eq!(item["historyCount"], 2);
                assert_eq!(item["resolutionNote"], "pre-policy reasoned expiry");
            }
            _ => {
                assert_eq!(item["status"], "OPEN");
                assert_eq!(item["historyCount"], 1);
                assert!(item.get("resolutionNote").is_none());
            }
        }
    }
    ro.close();

    // Read-write restart: protected blockers still reject EXPIRED, and CAN now be RESOLVED.
    let mut rw = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "worker-2"],
    );
    let (err, still_no) = rw.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": seqs[0].0,
            "status": "EXPIRED",
            "text": "still cannot expire"
        }),
    );
    assert!(err);
    assert_eq!(reply_code(&still_no), "SIGNAL_TRANSITION_INVALID");

    for (seq, scope) in &seqs[..5] {
        let fact_seq = confirmed_fact(home.path(), scope, cite, &hash);
        let (err, res) = rw.call(
            "nexus_research_signal_update",
            json!({
                "signalSeq": seq,
                "status": "RESOLVED",
                "factRefs": [fact_seq],
                "text": "evidence-backed resolution",
                "citationUrl": cite,
                "extractHash": hash
            }),
        );
        assert!(!err, "seq {seq} must resolve after invalid expiry: {res}");
        assert_eq!(res["result"]["signal"]["status"], "RESOLVED");
        assert_eq!(res["result"]["signal"]["hasEvidence"], true);
    }
    rw.close();

    // Final read-only restart verifies durable resolution.
    let mut ro2 = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    let (err, final_list) = ro2.call("nexus_research_signal_list", json!({}));
    assert!(!err, "{final_list}");
    assert_eq!(final_list["result"]["open"], 0);
    assert_eq!(final_list["result"]["acknowledged"], 0);
    assert_eq!(final_list["result"]["resolved"], 5);
    assert_eq!(final_list["result"]["expired"], 1);
    assert_eq!(final_list["result"]["criticalOpen"], 0);
    ro2.close();
}

#[test]
fn contradiction_dedup_escalation_blocks_expiry_preserves_ack_and_survives_restart() {
    let home = fresh_home();
    let cite = "https://esc-proof.example/report";
    let hash = seed_extract(home.path(), cite, "contradiction resolution proof", false);

    let mut alice = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alice"],
    );
    let mut bob = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "bob"],
    );

    let (err, c1) = alice.call(
        "nexus_research_signal_create",
        json!({
            "kind": "CONTRADICTION",
            "severity": "LOW",
            "scope": "https://esc.example/item",
            "text": "Q4 revenue mismatch across filings"
        }),
    );
    assert!(!err, "{c1}");
    let orig_seq = c1["result"]["signal"]["seq"].as_u64().unwrap();
    assert_eq!(c1["result"]["signal"]["severity"], "LOW");
    assert_eq!(c1["result"]["signal"]["status"], "OPEN");

    // Acknowledge before escalation.
    let (err, ack) = alice.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": orig_seq,
            "status": "ACKNOWLEDGED",
            "text": "triaged as low initially"
        }),
    );
    assert!(!err, "{ack}");
    assert_eq!(ack["result"]["signal"]["status"], "ACKNOWLEDGED");
    assert_eq!(ack["result"]["signal"]["historyCount"], 2);

    // Second agent dedups canonical signal with CRITICAL severity.
    let (err, c2) = bob.call(
        "nexus_research_signal_create",
        json!({
            "kind": "CONTRADICTION",
            "severity": "CRITICAL",
            "scope": "HTTPS://ESC.EXAMPLE:443/item/#sec",
            "text": "q4   revenue mismatch across filings"
        }),
    );
    assert!(!err, "{c2}");
    assert_eq!(c2["result"]["created"], false);
    assert_eq!(c2["result"]["deduped"], true);
    assert_eq!(c2["result"]["signal"]["seq"], orig_seq);
    assert_eq!(c2["result"]["signal"]["scope"], "https://esc.example/item");
    assert_eq!(c2["result"]["signal"]["createdBy"], "alice");
    assert_eq!(c2["result"]["signal"]["updatedBy"], "bob");
    assert_eq!(c2["result"]["signal"]["severity"], "CRITICAL");
    assert_eq!(c2["result"]["signal"]["status"], "ACKNOWLEDGED");
    assert_eq!(c2["result"]["signal"]["historyCount"], 3);
    let esc_seq = c2["result"]["signal"]["lastSeq"].as_u64().unwrap();
    assert!(esc_seq > orig_seq);

    // Equal and lower severity dedups are idempotent (no new ledger note).
    for sev in ["CRITICAL", "HIGH", "MEDIUM", "LOW"] {
        let (err, ci) = alice.call(
            "nexus_research_signal_create",
            json!({
                "kind": "CONTRADICTION",
                "severity": sev,
                "scope": "https://esc.example/item",
                "text": "Q4 revenue mismatch across filings"
            }),
        );
        assert!(!err, "{ci}");
        assert_eq!(ci["result"]["created"], false);
        assert_eq!(ci["result"]["deduped"], true);
        assert_eq!(ci["result"]["signal"]["seq"], orig_seq);
        assert_eq!(ci["result"]["signal"]["severity"], "CRITICAL");
        assert_eq!(ci["result"]["signal"]["status"], "ACKNOWLEDGED");
        assert_eq!(ci["result"]["signal"]["lastSeq"], esc_seq);
        assert_eq!(ci["result"]["signal"]["historyCount"], 3);
        assert_eq!(ci["result"]["signal"]["updatedBy"], "bob");
    }

    // Raw internal ESCALATED status is never accepted via public update or list tools.
    let (err, raw_upd) = bob.call(
        "nexus_research_signal_update",
        json!({"signalSeq": orig_seq, "status": "ESCALATED", "text": "spoof"}),
    );
    assert!(err, "{raw_upd}");
    assert_eq!(reply_code(&raw_upd), "SIGNAL_INVALID");
    let (err, raw_list) = bob.call("nexus_research_signal_list", json!({"status": "ESCALATED"}));
    assert!(err, "{raw_list}");
    assert_eq!(reply_code(&raw_list), "SIGNAL_INVALID");

    // Expiry MUST be refused after escalation from LOW to CRITICAL.
    let (err, exp) = alice.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": orig_seq,
            "status": "EXPIRED",
            "text": "trying to expire escalated contradiction"
        }),
    );
    assert!(
        err,
        "escalated CRITICAL contradiction must refuse EXPIRED: {exp}"
    );
    assert_eq!(reply_code(&exp), "SIGNAL_TRANSITION_INVALID");

    alice.close();
    bob.close();

    // Verify on-disk authenticated ledger event.
    let ledger_raw = std::fs::read_to_string(home.path().join("ledger.jsonl")).unwrap();
    let esc_line: Value = ledger_raw
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|v| v["seq"] == esc_seq)
        .expect("missing escalation note on disk");
    assert_eq!(esc_line["kind"], "SIGNAL_UPDATE");
    assert_eq!(esc_line["targetSeq"], orig_seq);
    assert_eq!(esc_line["agent"], "bob");
    assert_eq!(esc_line["scope"], "https://esc.example/item");
    assert_eq!(esc_line["signal"]["status"], "ESCALATED");
    assert_eq!(esc_line["signal"]["severity"], "CRITICAL");
    assert!(esc_line["mac"].is_string());

    // Restart read-only: state survives identically.
    let mut ro = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    let (err, list) = ro.call("nexus_research_signal_list", json!({}));
    assert!(!err, "{list}");
    let item = &list["result"]["items"][0];
    assert_eq!(item["seq"], orig_seq);
    assert_eq!(item["severity"], "CRITICAL");
    assert_eq!(item["status"], "ACKNOWLEDGED");
    assert_eq!(item["createdBy"], "alice");
    assert_eq!(item["updatedBy"], "bob");
    assert_eq!(item["historyCount"], 3);
    ro.close();

    // Restart read-write: EXPIRED still refused; evidence-backed RESOLVED works.
    let mut carol = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "carol"],
    );
    let (err, still_no) = carol.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": orig_seq,
            "status": "EXPIRED",
            "text": "post-restart expire attempt"
        }),
    );
    assert!(err);
    assert_eq!(reply_code(&still_no), "SIGNAL_TRANSITION_INVALID");

    let fact_seq = confirmed_fact(home.path(), "https://esc.example/item", cite, &hash);
    let (err, res) = carol.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": orig_seq,
            "status": "RESOLVED",
            "factRefs": [fact_seq],
            "text": "resolved with verified report",
            "citationUrl": cite,
            "extractHash": hash
        }),
    );
    assert!(!err, "{res}");
    assert_eq!(res["result"]["signal"]["status"], "RESOLVED");
    assert_eq!(res["result"]["signal"]["severity"], "CRITICAL");
    assert_eq!(res["result"]["signal"]["hasEvidence"], true);
    carol.close();
}

#[test]
fn concurrent_dedup_escalation_race_reaches_max_severity() {
    let home = fresh_home();
    let mut creator = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "creator"],
    );
    let (err, base) = creator.call(
        "nexus_research_signal_create",
        json!({
            "kind": "CONTRADICTION",
            "severity": "LOW",
            "scope": "https://esc-race.example/topic",
            "text": "shared contradiction under concurrent severity race"
        }),
    );
    assert!(!err, "{base}");
    let orig_seq = base["result"]["signal"]["seq"].as_u64().unwrap();
    creator.close();

    let dir = home.path().to_path_buf();
    let severities = [
        "CRITICAL", "LOW", "HIGH", "MEDIUM", "CRITICAL", "LOW", "HIGH", "MEDIUM",
    ];
    let mut handles = Vec::new();
    for (i, sev) in severities.into_iter().enumerate() {
        let dir = dir.clone();
        handles.push(std::thread::spawn(move || {
            let agent = format!("esc-racer-{i}");
            let mut m = Mcp::spawn(&dir, &["--mcp", "--research", "--research-agent", &agent]);
            let (err, r) = m.call(
                "nexus_research_signal_create",
                json!({
                    "kind": "CONTRADICTION",
                    "severity": sev,
                    "scope": "HTTPS://ESC-RACE.EXAMPLE:443/topic/",
                    "text": "Shared   Contradiction under concurrent severity race"
                }),
            );
            assert!(!err, "{agent}/{sev}: {r}");
            m.close();
            (
                r["result"]["created"].as_bool().unwrap(),
                r["result"]["deduped"].as_bool().unwrap(),
                r["result"]["signal"]["seq"].as_u64().unwrap(),
                r["result"]["signal"]["severity"]
                    .as_str()
                    .unwrap()
                    .to_string(),
            )
        }));
    }
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert!(
        results
            .iter()
            .all(|(c, d, s, _)| !*c && *d && *s == orig_seq),
        "{results:?}"
    );

    // Check monotonic escalation history on disk (never reduces, max 3 steps from LOW).
    let ledger_raw = std::fs::read_to_string(home.path().join("ledger.jsonl")).unwrap();
    let rank = |s: &str| match s {
        "LOW" => 0,
        "MEDIUM" => 1,
        "HIGH" => 2,
        "CRITICAL" => 3,
        _ => panic!("unexpected severity {s}"),
    };
    let mut prev_rank = 0;
    let mut esc_events = 0usize;
    for line in ledger_raw.lines() {
        let v: Value = serde_json::from_str(line).unwrap();
        if v["kind"] == "SIGNAL_UPDATE" && v["signal"]["status"] == "ESCALATED" {
            let r = rank(v["signal"]["severity"].as_str().unwrap());
            assert!(r > prev_rank, "non-monotonic escalation: {v}");
            assert_eq!(v["targetSeq"], orig_seq);
            assert_eq!(v["scope"], "https://esc-race.example/topic");
            prev_rank = r;
            esc_events += 1;
        }
    }
    assert!(
        (1..=3).contains(&esc_events),
        "unexpected escalation count: {esc_events}"
    );
    assert_eq!(prev_rank, 3, "final escalated severity must be CRITICAL");

    let mut ro = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    let (err, list) = ro.call("nexus_research_signal_list", json!({}));
    assert!(!err, "{list}");
    let item = &list["result"]["items"][0];
    assert_eq!(item["seq"], orig_seq);
    assert_eq!(item["severity"], "CRITICAL");
    assert_eq!(item["historyCount"], 1 + esc_events);
    let last_seq_before = item["lastSeq"].as_u64().unwrap();
    ro.close();

    // Equal/lower retry after race is idempotent; EXPIRED is refused.
    let mut after = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "post-racer"],
    );
    let (err, retry) = after.call(
        "nexus_research_signal_create",
        json!({
            "kind": "CONTRADICTION",
            "severity": "HIGH",
            "scope": "https://esc-race.example/topic",
            "text": "shared contradiction under concurrent severity race"
        }),
    );
    assert!(!err, "{retry}");
    assert_eq!(retry["result"]["signal"]["lastSeq"], last_seq_before);
    assert_eq!(retry["result"]["signal"]["severity"], "CRITICAL");

    let (err, exp) = after.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": orig_seq,
            "status": "EXPIRED",
            "text": "must fail after race escalation"
        }),
    );
    assert!(err, "{exp}");
    assert_eq!(reply_code(&exp), "SIGNAL_TRANSITION_INVALID");
    after.close();
}

#[test]
fn resolved_enforces_attestation_linkage_critical_independence_and_restart() {
    let home = fresh_home();
    let rev_url = "https://att.example/revenue";
    let rev_hash = seed_extract(home.path(), rev_url, "Q4 revenue is $42M", false);
    let headcount_url = "https://att.example/headcount";
    let headcount_hash = seed_extract(home.path(), headcount_url, "Headcount is 300", false);
    let same_host_url = "https://cdn.att.example/revenue";
    let corrob_url = "https://indep.example/filing";
    let corrob_hash = seed_extract(home.path(), corrob_url, "SEC filing confirms $42M", false);
    let dispute_url = "https://err.example/dispute";
    let dispute_hash = seed_extract(home.path(), dispute_url, "Erratum disputes $42M", false);
    let arbiter_url = "https://arb.example/ruling";
    let arbiter_hash = seed_extract(home.path(), arbiter_url, "Arbiter upholds $42M", false);

    let mut creator = Mcp::spawn(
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

    let (err, f_rev) = creator.call(
        "nexus_research_fact",
        json!({
            "scope": rev_url,
            "question": "q4-revenue",
            "text": "Q4 revenue is $42M",
            "citationUrl": rev_url,
            "extractHash": rev_hash
        }),
    );
    assert!(!err, "{f_rev}");
    let rev_fact_seq = f_rev["result"]["note"]["seq"].as_u64().unwrap();

    let (err, f_hc) = creator.call(
        "nexus_research_fact",
        json!({
            "scope": headcount_url,
            "question": "q4-headcount",
            "text": "Headcount is 300",
            "citationUrl": headcount_url,
            "extractHash": headcount_hash
        }),
    );
    assert!(!err, "{f_hc}");
    let hc_fact_seq = f_hc["result"]["note"]["seq"].as_u64().unwrap();

    let (err, sig_create) = creator.call(
        "nexus_research_signal_create",
        json!({
            "kind": "MISSING_EVIDENCE",
            "severity": "HIGH",
            "scope": rev_url,
            "question": "q4-revenue",
            "text": "verify revenue figure",
            "factRefs": [rev_fact_seq]
        }),
    );
    assert!(!err, "{sig_create}");
    let sig_seq = sig_create["result"]["signal"]["seq"].as_u64().unwrap();

    // ACK adds unrelated headcount factRef — must NOT satisfy RESOLVED anchor.
    let (err, ack) = bob.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": sig_seq,
            "status": "ACKNOWLEDGED",
            "text": "adding headcount ref on ack",
            "factRefs": [hc_fact_seq]
        }),
    );
    assert!(!err, "{ack}");

    // 1. Missing factRefs rejected.
    let (err, r) = bob.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": sig_seq,
            "status": "RESOLVED",
            "text": "missing refs",
            "citationUrl": rev_url,
            "extractHash": rev_hash
        }),
    );
    assert!(err, "missing refs must fail: {r}");
    assert_eq!(reply_code(&r), "SIGNAL_INVALID");

    // 2. ACK-added headcount ref rejected.
    let (err, r) = bob.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": sig_seq,
            "status": "RESOLVED",
            "text": "ack ref only",
            "factRefs": [hc_fact_seq],
            "citationUrl": headcount_url,
            "extractHash": headcount_hash
        }),
    );
    assert!(err, "ack-added ref must fail: {r}");
    assert_eq!(reply_code(&r), "SIGNAL_INVALID");

    // 3. Valid registered unrelated extract (headcount vs revenue) rejected.
    let (err, r) = bob.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": sig_seq,
            "status": "RESOLVED",
            "text": "unrelated headcount extract",
            "factRefs": [rev_fact_seq],
            "citationUrl": headcount_url,
            "extractHash": headcount_hash
        }),
    );
    assert!(err, "headcount extract for revenue must fail: {r}");
    assert_eq!(reply_code(&r), "LEDGER_EVIDENCE_UNBOUND");

    // 4. Same-host different URL with right hash rejected.
    let (err, r) = bob.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": sig_seq,
            "status": "RESOLVED",
            "text": "same host wrong url",
            "factRefs": [rev_fact_seq],
            "citationUrl": same_host_url,
            "extractHash": rev_hash
        }),
    );
    assert!(err, "same-host wrong URL must fail: {r}");
    assert_eq!(reply_code(&r), "LEDGER_EVIDENCE_UNBOUND");

    // 5. Same URL wrong hash rejected.
    let (err, r) = bob.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": sig_seq,
            "status": "RESOLVED",
            "text": "same url wrong hash",
            "factRefs": [rev_fact_seq],
            "citationUrl": rev_url,
            "extractHash": headcount_hash
        }),
    );
    assert!(err, "same-url wrong hash must fail: {r}");
    assert_eq!(reply_code(&r), "LEDGER_EVIDENCE_UNBOUND");

    // Create CRITICAL signal anchored to rev_fact_seq.
    let (err, crit_create) = creator.call(
        "nexus_research_signal_create",
        json!({
            "kind": "KNOWLEDGE_GAP",
            "severity": "CRITICAL",
            "scope": rev_url,
            "question": "q4-revenue",
            "text": "critical revenue gap",
            "factRefs": [rev_fact_seq]
        }),
    );
    assert!(!err, "{crit_create}");
    let crit_seq = crit_create["result"]["signal"]["seq"].as_u64().unwrap();

    // Unconfirmed CRITICAL rejected.
    let (err, r) = bob.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": crit_seq,
            "status": "RESOLVED",
            "text": "unconfirmed critical",
            "factRefs": [rev_fact_seq],
            "citationUrl": rev_url,
            "extractHash": rev_hash
        }),
    );
    assert!(err, "unconfirmed critical must fail: {r}");
    assert_eq!(reply_code(&r), "RESEARCH_CORROBORATION_REQUIRED");

    // Corroborate independently via bob.
    let (err, corr) = bob.call(
        "nexus_research_corroborate",
        json!({
            "targetSeq": rev_fact_seq,
            "citationUrl": corrob_url,
            "extractHash": corrob_hash,
            "text": "independent SEC filing confirmation"
        }),
    );
    assert!(!err, "{corr}");
    let corrob_seq = corr["result"]["note"]["seq"].as_u64().unwrap();

    // Self-resolution by creator on CRITICAL rejected.
    let (err, r) = creator.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": crit_seq,
            "status": "RESOLVED",
            "text": "self resolve critical",
            "factRefs": [rev_fact_seq],
            "citationUrl": corrob_url,
            "extractHash": corrob_hash
        }),
    );
    assert!(err, "self critical resolve must fail: {r}");
    assert_eq!(reply_code(&r), "RESEARCH_NOT_INDEPENDENT");

    // Active dispute on supporting FACT blocks CRITICAL resolution.
    let (err, disp) = carol.call(
        "nexus_research_dispute",
        json!({
            "targetSeq": rev_fact_seq,
            "text": "erratum dispute",
            "citationUrl": dispute_url,
            "extractHash": dispute_hash
        }),
    );
    assert!(!err, "{disp}");
    let dispute_seq = disp["result"]["note"]["seq"].as_u64().unwrap();

    let (err, r) = dave.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": crit_seq,
            "status": "RESOLVED",
            "text": "disputed critical",
            "factRefs": [rev_fact_seq],
            "citationUrl": corrob_url,
            "extractHash": corrob_hash
        }),
    );
    assert!(err, "disputed critical resolve must fail: {r}");
    assert_eq!(reply_code(&r), "SIGNAL_TRANSITION_INVALID");

    // Clear dispute independently via dave.
    let (err, rd) = dave.call(
        "nexus_research_resolve_dispute",
        json!({
            "targetSeq": rev_fact_seq,
            "disputeSeq": dispute_seq,
            "corroborationSeq": corrob_seq,
            "text": "arbiter clears dispute",
            "citationUrl": arbiter_url,
            "extractHash": arbiter_hash
        }),
    );
    assert!(!err, "{rd}");

    // Now both non-critical and critical resolve with typed resolution relation!
    let (err, ok_sig) = bob.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": sig_seq,
            "status": "RESOLVED",
            "text": "revenue verified from primary extract",
            "factRefs": [rev_fact_seq],
            "citationUrl": rev_url,
            "extractHash": rev_hash
        }),
    );
    assert!(!err, "{ok_sig}");
    assert_eq!(
        ok_sig["result"]["signal"]["resolution"]["matchedSource"],
        "FACT"
    );
    assert_eq!(
        ok_sig["result"]["signal"]["resolution"]["semanticTruthEstablished"],
        false
    );

    let (err, ok_crit) = dave.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": crit_seq,
            "status": "RESOLVED",
            "text": "critical gap attested by corroboration",
            "factRefs": [rev_fact_seq],
            "citationUrl": corrob_url,
            "extractHash": corrob_hash
        }),
    );
    assert!(!err, "{ok_crit}");
    let rel = &ok_crit["result"]["signal"]["resolution"];
    assert_eq!(rel["targetSignalSeq"], crit_seq);
    assert_eq!(rel["factSeqs"], json!([rev_fact_seq]));
    assert_eq!(rel["evidenceUrl"], corrob_url);
    assert_eq!(rel["extractHash"], corrob_hash);
    assert_eq!(rel["matchedSource"], "CORROBORATION");
    assert_eq!(rel["matchedNoteSeq"], corrob_seq);
    assert_eq!(rel["resolver"], "dave");
    assert_eq!(rel["confirmationRefs"], json!([corrob_seq]));
    assert_eq!(rel["registrationVerified"], true);
    assert_eq!(rel["structuralLinkageVerified"], true);
    assert_eq!(rel["semanticTruthEstablished"], false);

    creator.close();
    bob.close();
    carol.close();
    dave.close();

    // Restart read-only and verify persisted typed resolution relations.
    let mut ro = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    let (err, list) = ro.call("nexus_research_signal_list", json!({}));
    assert!(!err, "{list}");
    assert_eq!(list["result"]["open"], 0);
    assert_eq!(list["result"]["resolved"], 2);
    let items = list["result"]["items"].as_array().unwrap();
    let replayed_crit = items.iter().find(|i| i["seq"] == crit_seq).unwrap();
    assert_eq!(replayed_crit["resolution"], *rel);
    ro.close();
}

#[test]
fn legacy_insufficient_resolution_fails_closed_across_restart() {
    let home = fresh_home();
    let fact_url = "https://legacy-res.example/doc";
    let fact_hash = seed_extract(home.path(), fact_url, "legacy doc body", false);

    let mut creator = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alice"],
    );
    let (err, f) = creator.call(
        "nexus_research_fact",
        json!({
            "scope": fact_url,
            "text": "legacy doc claim",
            "citationUrl": fact_url,
            "extractHash": fact_hash
        }),
    );
    assert!(!err, "{f}");
    let (err, s) = creator.call(
        "nexus_research_signal_create",
        json!({
            "kind": "MISSING_EVIDENCE",
            "severity": "HIGH",
            "scope": fact_url,
            "text": "legacy unlinked resolution test"
        }),
    );
    assert!(!err, "{s}");
    let sig_seq = s["result"]["signal"]["seq"].as_u64().unwrap();
    creator.close();

    // Append an authenticated legacy-style RESOLVED note missing factRefs.
    let ledger_path = home.path().join("ledger.jsonl");
    let raw = std::fs::read_to_string(&ledger_path).unwrap();
    let last: Value = serde_json::from_str(raw.lines().last().unwrap()).unwrap();
    let prev = last["mac"].as_str().unwrap().to_string();
    let key = unhex(
        std::fs::read_to_string(home.path().join("state.key"))
            .unwrap()
            .trim(),
    );
    let next_seq = last["seq"].as_u64().unwrap() + 1;
    let ts = now_unix();
    let note_no_mac = json!({
        "seq": next_seq,
        "ts": ts,
        "kind": "SIGNAL_UPDATE",
        "agent": "bob",
        "scope": fact_url,
        "text": "legacy closure without factRefs",
        "citationUrl": fact_url,
        "extractHash": fact_hash,
        "targetSeq": sig_seq,
        "signal": { "status": "RESOLVED" },
        "prev": prev
    });
    // Ledger MACs serialize Note fields in declaration order, unlike Value maps.
    let fields = [
        "seq",
        "ts",
        "kind",
        "agent",
        "scope",
        "text",
        "citationUrl",
        "extractHash",
        "targetSeq",
        "signal",
        "prev",
    ];
    let pairs = fields.map(|key| format!(r#""{key}":{}"#, note_no_mac[key]));
    let canonical = format!("{{{}}}", pairs.join(",")).into_bytes();
    let prev_bytes = unhex(&prev);
    let mut msg = Vec::with_capacity(prev_bytes.len() + canonical.len());
    msg.extend_from_slice(&prev_bytes);
    msg.extend_from_slice(&canonical);
    let mac = hmac_hex(&key, &msg);
    let mut full = note_no_mac;
    full["mac"] = json!(mac);
    let mut lf = std::fs::OpenOptions::new()
        .append(true)
        .open(&ledger_path)
        .unwrap();
    writeln!(lf, "{full}").unwrap();
    lf.sync_all().unwrap();

    // Restart read-only: signal MUST remain OPEN (fail closed) and convergence blocked!
    let mut ro = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    let (err, list) = ro.call("nexus_research_signal_list", json!({}));
    assert!(!err, "{list}");
    assert_eq!(list["result"]["open"], 1);
    assert_eq!(list["result"]["resolved"], 0);
    assert_eq!(list["result"]["items"][0]["seq"], sig_seq);
    assert_eq!(list["result"]["items"][0]["status"], "OPEN");
    assert!(list["result"]["items"][0].get("resolution").is_none());

    let (err, conv) = ro.call("nexus_research_convergence", json!({}));
    assert!(!err, "{conv}");
    assert_eq!(conv["result"]["converged"], false);
    ro.close();
}
