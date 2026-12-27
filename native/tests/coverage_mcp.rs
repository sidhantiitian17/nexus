//! Real-binary stdio MCP tests for Section 7 document coverage tools.
//!
//! Spawns the actual `nexus` binary over stdin/stdout JSON-RPC 2.0 against
//! an isolated `NEXUS_HOME` temp directory per test. Covers:
//! - opt-in discovery & strict schema (no agent/path/grant/op/id)
//! - upstream IRYS workflow fixture parity (`synthetic-north-notes.md`,
//!   `synthetic-south-notes.md`) and intentional hardening differences
//! - empty documents, duplicate documents, duplicate section identifiers
//! - unknown section rejection, partial coverage, full coverage
//! - per-agent reading progress, explicit revision CAS, content change invalidation
//! - self-reported reading progress vs independently extract-verified evidence
//! - Unicode content, large documents (no persisted raw document content)
//! - concurrent updates across multiple stdio clients
//! - persistence across process restart and HMAC tamper detection
//! - bounded read response size

use ring::hmac::{self, Key, HMAC_SHA256};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

const COVERAGE_ALL_TOOLS: &[&str] = &[
    "nexus_research_doc_add",
    "nexus_research_doc_mark_read",
    "nexus_research_coverage",
];
const COVERAGE_WRITE_TOOLS: &[&str] = &["nexus_research_doc_add", "nexus_research_doc_mark_read"];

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
                "clientInfo": {"name": "coverage-test", "version": "0"}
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
        self.rpc("tools/list", json!({}))["result"]["tools"]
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

fn fresh_home() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        std::os::unix::fs::chown(tmp.path(), Some(65_534), Some(65_534)).unwrap();
    }
    tmp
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

fn section_id_by_title(doc: &Value, title: &str) -> String {
    doc["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["title"] == title)
        .unwrap_or_else(|| panic!("missing section {title:?} in {doc}"))["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn coverage_tools_opt_in_and_strict_schema() {
    let home = fresh_home();

    // Default `--mcp` hides all coverage tools.
    let mut def = Mcp::spawn(home.path(), &["--mcp"]);
    let names: Vec<String> = def
        .list_tools()
        .into_iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    for t in COVERAGE_ALL_TOOLS {
        assert!(!names.contains(&t.to_string()), "default leaked {t}");
    }
    let (err, r) = def.call("nexus_research_coverage", json!({}));
    assert!(err);
    assert_eq!(reply_code(&r), "UNSUPPORTED_OP", "{r}");
    def.close();

    // Read-only `--mcp --research` exposes coverage read, hides writes.
    let mut ro = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    let names: Vec<String> = ro
        .list_tools()
        .into_iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    assert!(names.contains(&"nexus_research_coverage".to_string()));
    for t in COVERAGE_WRITE_TOOLS {
        assert!(!names.contains(&t.to_string()), "read-only exposed {t}");
        let (err, r) = ro.call(t, json!({}));
        assert!(err, "write {t} must fail without agent");
        assert_eq!(reply_code(&r), "RESEARCH_AGENT_REQUIRED", "{t}: {r}");
    }
    ro.close();

    // Read-write exposes all 3 with strict schemas and rejects spoofed agent.
    let mut rw = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "reader-a"],
    );
    let tools = rw.list_tools();
    for name in COVERAGE_ALL_TOOLS {
        let t = tools
            .iter()
            .find(|t| t["name"] == *name)
            .unwrap_or_else(|| panic!("missing tool {name}"));
        let schema = &t["inputSchema"];
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["additionalProperties"], false);
        let props = schema["properties"].as_object().unwrap();
        for bad in ["path", "ledgerPath", "grant", "bundle", "op", "id", "agent"] {
            assert!(!props.contains_key(bad), "{name} exposes {bad}");
        }
    }
    let spoof = rw.call_raw(
        "nexus_research_doc_add",
        json!({"name": "a.md", "text": "# A\nhi", "agent": "spoofed"}),
    );
    assert_eq!(spoof["error"]["code"], -32602, "{spoof}");
    assert_eq!(spoof["error"]["data"]["code"], "MALFORMED_INPUT");

    // CLI cannot spoof coverage event kinds via `nexus ledger note --kind`.
    let out = Command::new(env!("CARGO_BIN_EXE_nexus"))
        .args([
            "ledger",
            "note",
            "--kind",
            "DOC_REGISTER",
            "--agent",
            "reader-a",
            "--scope",
            "https://doc.example/a",
        ])
        .env("NEXUS_HOME", home.path())
        .env("HOME", home.path())
        .output()
        .unwrap();
    assert_ne!(out.status.code(), Some(0));

    rw.close();
}

#[test]
fn irys_fixture_workflow_and_hardened_coverage() {
    let home = fresh_home();
    // Exact synthetic fixture texts from reference workflow.json
    let north_text = "# Synthetic North Cache Notes\n\n## Summary\nSynthetic Service North handled 12,000 req/s in the lab replay with occasional latency spikes under burst failover.\n\n## Throughput\nPeak synthetic latency reached 185 ms p99 during retry amplification.\n\n## Cost\nProjected monthly synthetic compute spend for North is $14,200.";
    let south_text = "Synthetic Service South held steady at 42 ms p99 latency during the identical synthetic replay.\nProjected monthly synthetic compute spend for South is $10,800 with simpler shard warm-up.\nCold-start recovery under empty cache has not yet been benchmarked.";

    let mut a = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "reader-a"],
    );
    let mut b = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "reader-b"],
    );

    let (err, r1) = a.call(
        "nexus_research_doc_add",
        json!({"name": "synthetic-north-notes.md", "text": north_text, "required": true}),
    );
    assert!(!err, "{r1}");
    let d1 = &r1["result"];
    let doc1_id = d1["docId"].as_str().unwrap().to_string();
    assert!(doc1_id.starts_with("doc_"), "{doc1_id}");
    assert_eq!(d1["revision"], 1);
    assert_eq!(d1["contentHash"], sha256_hex(north_text));
    assert_eq!(d1["textBytes"], north_text.len());
    assert_eq!(d1["readStatus"], "unread");
    assert_eq!(d1["evidenceVerified"], false);
    assert_eq!(d1["sections"].as_array().unwrap().len(), 4);

    let (err, r2) = a.call(
        "nexus_research_doc_add",
        json!({
            "name": "synthetic-south-notes.md",
            "text": south_text,
            "sections": ["Overview", "Latency", "Risks"],
            "required": false
        }),
    );
    assert!(!err, "{r2}");
    let d2 = &r2["result"];
    let doc2_id = d2["docId"].as_str().unwrap().to_string();
    assert_ne!(doc1_id, doc2_id);
    assert_eq!(d2["sections"].as_array().unwrap().len(), 3);

    // Raw document body MUST NOT be persisted anywhere on disk in ledger.jsonl.
    let raw_ledger = std::fs::read_to_string(home.path().join("ledger.jsonl")).unwrap();
    assert!(!raw_ledger.contains("12,000 req/s"));
    assert!(!raw_ledger.contains("retry amplification"));
    assert!(!raw_ledger.contains("shard warm-up"));

    // Duplicate registration returns same docId, duplicate: true, no revision bump.
    let (err, dup) = a.call(
        "nexus_research_doc_add",
        json!({"name": "synthetic-north-notes.md", "text": north_text, "required": true}),
    );
    assert!(!err, "{dup}");
    assert_eq!(dup["result"]["docId"], doc1_id);
    assert_eq!(dup["result"]["duplicate"], true);
    assert_eq!(dup["result"]["changed"], false);
    assert_eq!(dup["result"]["revision"], 1);

    // Duplicate explicit section IDs rejected.
    let (err, dup_sec) = a.call(
        "nexus_research_doc_add",
        json!({
            "name": "dup-sec.md",
            "text": "abc",
            "sections": ["Summary", "  summary  "]
        }),
    );
    assert!(err);
    assert_eq!(
        reply_code(&dup_sec),
        "COVERAGE_DUPLICATE_SECTION",
        "{dup_sec}"
    );

    // Unknown section ID rejected (upstream TS accepted it silently!).
    let (err, unk) = a.call(
        "nexus_research_doc_mark_read",
        json!({
            "docId": doc1_id,
            "expectedRevision": 1,
            "sectionIds": ["sec_does_not_exist"]
        }),
    );
    assert!(err);
    assert_eq!(reply_code(&unk), "COVERAGE_UNKNOWN_SECTION", "{unk}");

    // Wrong expectedRevision rejected (CAS).
    let summary_id = section_id_by_title(d1, "Summary");
    let throughput_id = section_id_by_title(d1, "Throughput");
    let cost_id = section_id_by_title(d1, "Cost");
    let title_id = section_id_by_title(d1, "Synthetic North Cache Notes");
    let (err, stale) = a.call(
        "nexus_research_doc_mark_read",
        json!({
            "docId": doc1_id,
            "expectedRevision": 99,
            "sectionIds": [summary_id]
        }),
    );
    assert!(err);
    assert_eq!(reply_code(&stale), "COVERAGE_REVISION_CONFLICT", "{stale}");

    // Partial read by agent A: 1/4 = 25%.
    let (err, p1) = a.call(
        "nexus_research_doc_mark_read",
        json!({
            "docId": doc1_id,
            "expectedRevision": 1,
            "sectionIds": [summary_id]
        }),
    );
    assert!(!err, "{p1}");
    assert_eq!(p1["result"]["readStatus"], "partially_read");
    assert_eq!(p1["result"]["coveragePct"], 25.0);
    assert_eq!(p1["result"]["evidenceVerified"], false);

    // Per-agent progress: agent B reads Throughput + Cost (50%), union is 3/4 (75%).
    let (err, p2) = b.call(
        "nexus_research_doc_mark_read",
        json!({
            "docId": doc1_id,
            "expectedRevision": 1,
            "sectionIds": [throughput_id, cost_id]
        }),
    );
    assert!(!err, "{p2}");
    assert_eq!(p2["result"]["readStatus"], "partially_read");
    assert_eq!(p2["result"]["coveragePct"], 75.0);
    assert_eq!(p2["result"]["agentCoveragePct"], 50.0);

    // Optional doc_2 fully read; required doc_1 still partial -> requiredDocsComplete: false.
    let (err, full2) = a.call(
        "nexus_research_doc_mark_read",
        json!({
            "docId": doc2_id,
            "expectedRevision": 1,
            "markAll": true
        }),
    );
    assert!(!err, "{full2}");
    assert_eq!(full2["result"]["readStatus"], "fully_read");
    assert_eq!(full2["result"]["evidenceVerified"], false);

    let (err, cov) = a.call("nexus_research_coverage", json!({}));
    assert!(!err, "{cov}");
    assert_eq!(cov["result"]["summary"]["requiredDocsComplete"], false);
    assert_eq!(cov["result"]["summary"]["requiredPartial"], 1);
    assert_eq!(cov["result"]["summary"]["verifiedDocs"], 0);

    // Agent A finishes last section -> union 4/4 = 100%, requiredDocsComplete: true, STILL unverified!
    let (err, full1) = a.call(
        "nexus_research_doc_mark_read",
        json!({
            "docId": doc1_id,
            "expectedRevision": 1,
            "sectionIds": [title_id]
        }),
    );
    assert!(!err, "{full1}");
    assert_eq!(full1["result"]["readStatus"], "fully_read");
    assert_eq!(full1["result"]["coveragePct"], 100.0);
    assert_eq!(full1["result"]["evidenceVerified"], false);

    let (err, cov) = a.call("nexus_research_coverage", json!({}));
    assert!(!err, "{cov}");
    assert_eq!(cov["result"]["summary"]["requiredDocsComplete"], true);
    assert_eq!(cov["result"]["summary"]["verifiedDocs"], 0);
    assert_eq!(cov["result"]["summary"]["requiredUnverified"], 1);

    // Content revision update WITHOUT matching expectedRevision fails CAS.
    let north_v2 = format!("{north_text}\n\n## Update\nFailover patch applied.");
    let (err, no_cas) = a.call(
        "nexus_research_doc_add",
        json!({"name": "synthetic-north-notes.md", "text": north_v2, "required": true}),
    );
    assert!(err);
    assert_eq!(
        reply_code(&no_cas),
        "COVERAGE_REVISION_CONFLICT",
        "{no_cas}"
    );

    // Content revision update WITH expectedRevision: 1 bumps to rev 2 and invalidates prior reads.
    let (err, rev2) = a.call(
        "nexus_research_doc_add",
        json!({
            "name": "synthetic-north-notes.md",
            "text": north_v2,
            "required": true,
            "expectedRevision": 1
        }),
    );
    assert!(!err, "{rev2}");
    assert_eq!(rev2["result"]["docId"], doc1_id);
    assert_eq!(rev2["result"]["revision"], 2);
    assert_eq!(rev2["result"]["invalidatedReads"], true);
    assert_eq!(rev2["result"]["readStatus"], "unread");
    assert_eq!(rev2["result"]["coveragePct"], 0.0);

    // Restart persistence check: new read-only process sees exact rev 2 unread state.
    a.close();
    b.close();
    let mut ro = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    let (err, cov2) = ro.call("nexus_research_coverage", json!({"docId": doc1_id}));
    assert!(!err, "{cov2}");
    let doc = &cov2["result"]["documents"][0];
    assert_eq!(doc["revision"], 2);
    assert_eq!(doc["readStatus"], "unread");
    assert_eq!(doc["coveragePct"], 0.0);
    assert_eq!(cov2["result"]["summary"]["requiredDocsComplete"], false);
    ro.close();
}

#[test]
fn empty_unicode_verified_vs_self_reported_and_bounded_reads() {
    let home = fresh_home();
    let verified_text = "# 研究概要\nRésumé: データは正常に検証されました。";
    let verified_url = "https://evidence.example/report";
    let verified_hash = seed_extract(home.path(), verified_url, verified_text, false);

    let mut a = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "reader-a"],
    );

    // Empty document starts unread (0%), never auto-marked read.
    let (err, empty_res) = a.call(
        "nexus_research_doc_add",
        json!({"name": "empty.md", "text": "", "required": true}),
    );
    assert!(!err, "{empty_res}");
    assert_eq!(empty_res["result"]["empty"], true);
    assert_eq!(empty_res["result"]["readStatus"], "unread");
    assert_eq!(empty_res["result"]["coveragePct"], 0.0);
    assert_eq!(empty_res["result"]["evidenceVerified"], false);

    // Unicode document with matching recorded extract IS evidenceVerified: true.
    let (err, uni_res) = a.call(
        "nexus_research_doc_add",
        json!({
            "name": "unicode-report.md",
            "sourceUrl": verified_url,
            "text": verified_text,
            "required": true
        }),
    );
    assert!(!err, "{uni_res}");
    assert_eq!(uni_res["result"]["contentHash"], verified_hash);
    assert_eq!(uni_res["result"]["evidenceVerified"], true);
    assert_eq!(uni_res["result"]["readStatus"], "unread");
    assert_eq!(uni_res["result"]["sections"][0]["title"], "研究概要");

    // Large document (~120 KiB transient text) hashed accurately; zero raw content persisted.
    let big_section = "x".repeat(60_000);
    let large_text = format!("# Big Part 1\n{big_section}\n\n## Big Part 2\n{big_section}\n");
    let (err, big_res) = a.call(
        "nexus_research_doc_add",
        json!({"name": "large.md", "text": large_text, "required": false}),
    );
    assert!(!err, "{big_res}");
    assert_eq!(big_res["result"]["textBytes"], large_text.len());
    assert_eq!(big_res["result"]["contentHash"], sha256_hex(&large_text));
    let ledger_bytes = std::fs::metadata(home.path().join("ledger.jsonl"))
        .unwrap()
        .len();
    assert!(
        ledger_bytes < 8_192,
        "ledger.jsonl grew to {ledger_bytes} bytes — raw doc content leaked!"
    );

    // Bounded coverage read obeys budgetBytes strictly.
    let (err, bounded) = a.call(
        "nexus_research_coverage",
        json!({"budgetBytes": 512, "limit": 20}),
    );
    assert!(!err, "{bounded}");
    let serialized = serde_json::to_string(&bounded["result"]).unwrap();
    assert!(
        serialized.len() <= 512,
        "coverage exceeded budgetBytes 512: {} bytes",
        serialized.len()
    );
    assert_eq!(bounded["result"]["truncated"], true);

    a.close();
}

#[test]
fn concurrent_updates_across_clients_preserve_all_sections_and_cas() {
    let home = fresh_home();
    let mut setup = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "setup-agent"],
    );
    let sections: Vec<String> = (0..8).map(|i| format!("Section {i}")).collect();
    let (err, r) = setup.call(
        "nexus_research_doc_add",
        json!({
            "name": "shared.md",
            "text": "shared doc content",
            "sections": sections,
            "required": true
        }),
    );
    assert!(!err, "{r}");
    let doc_id = r["result"]["docId"].as_str().unwrap().to_string();
    let sec_ids: Vec<String> = r["result"]["sections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap().to_string())
        .collect();
    setup.close();

    let mut handles = Vec::new();
    for (i, sid) in sec_ids.into_iter().enumerate() {
        let dir = home.path().to_path_buf();
        let doc_id = doc_id.clone();
        handles.push(std::thread::spawn(move || {
            let agent = format!("worker-{i}");
            let mut m = Mcp::spawn(&dir, &["--mcp", "--research", "--research-agent", &agent]);
            let (err, res) = m.call(
                "nexus_research_doc_mark_read",
                json!({
                    "docId": doc_id,
                    "expectedRevision": 1,
                    "sectionIds": [sid]
                }),
            );
            assert!(!err, "worker-{i} failed: {res}");
            m.close();
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    let mut check = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    let (err, cov) = check.call("nexus_research_coverage", json!({"docId": doc_id}));
    assert!(!err, "{cov}");
    let doc = &cov["result"]["documents"][0];
    assert_eq!(doc["readStatus"], "fully_read");
    assert_eq!(doc["coveragePct"], 100.0);
    assert_eq!(doc["sectionsRead"].as_array().unwrap().len(), 8);
    assert_eq!(doc["agents"].as_array().unwrap().len(), 8);
    check.close();
}

#[test]
fn tampered_coverage_event_fails_closed_and_malformed_args_rejected() {
    let home = fresh_home();
    let mut rw = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "reader-a"],
    );

    // Malformed array element types, conflicting markAll + sectionIds, missing CAS, bad bounds.
    let (err, r) = rw.call(
        "nexus_research_doc_add",
        json!({"name": "bad.md", "text": "hi", "sections": [123]}),
    );
    assert!(err);
    assert_eq!(reply_code(&r), "COVERAGE_INVALID", "{r}");

    let (err, r) = rw.call(
        "nexus_research_doc_add",
        json!({"name": "no-hash.md", "textBytes": 10}),
    );
    assert!(err);
    assert_eq!(reply_code(&r), "COVERAGE_INVALID", "{r}");

    let (err, r) = rw.call(
        "nexus_research_doc_add",
        json!({"name": "hash-only.md", "contentHash": "a".repeat(64)}),
    );
    assert!(err);
    assert_eq!(reply_code(&r), "COVERAGE_INVALID", "{r}");

    let raw_missing_cas = rw.call_raw(
        "nexus_research_doc_mark_read",
        json!({"docId": "doc_0123456789abcdef", "markAll": true}),
    );
    assert_eq!(raw_missing_cas["error"]["code"], -32602);

    let (err, r) = rw.call("nexus_research_coverage", json!({"limit": 0}));
    assert!(err);
    assert_eq!(reply_code(&r), "LEDGER_INVALID", "{r}");

    let (err, r) = rw.call("nexus_research_coverage", json!({"budgetBytes": 100}));
    assert!(err);
    assert_eq!(reply_code(&r), "LEDGER_INVALID", "{r}");

    // Register a valid doc, then register an optional doc left unread.
    let (err, req_doc) = rw.call(
        "nexus_research_doc_add",
        json!({"name": "req.md", "text": "# A\nalpha", "required": true}),
    );
    assert!(!err, "{req_doc}");
    let req_id = req_doc["result"]["docId"].as_str().unwrap().to_string();
    let sec_a = section_id_by_title(&req_doc["result"], "A");

    let (err, opt_doc) = rw.call(
        "nexus_research_doc_add",
        json!({"name": "opt.md", "text": "# B\nbeta", "required": false}),
    );
    assert!(!err, "{opt_doc}");

    // Mixing markAll: true with non-empty sectionIds is rejected.
    let (err, mix) = rw.call(
        "nexus_research_doc_mark_read",
        json!({
            "docId": req_id,
            "expectedRevision": 1,
            "sectionIds": [sec_a],
            "markAll": true
        }),
    );
    assert!(err);
    assert_eq!(reply_code(&mix), "COVERAGE_INVALID", "{mix}");

    // Mark required doc read while optional doc stays unread -> requiredDocsComplete: true.
    let (err, _) = rw.call(
        "nexus_research_doc_mark_read",
        json!({
            "docId": req_id,
            "expectedRevision": 1,
            "sectionIds": [sec_a]
        }),
    );
    assert!(!err);
    let (err, cov) = rw.call("nexus_research_coverage", json!({"requiredOnly": true}));
    assert!(!err, "{cov}");
    assert_eq!(cov["result"]["summary"]["requiredDocsComplete"], true);
    assert_eq!(cov["result"]["summary"]["optionalDocs"], 1);
    assert_eq!(cov["result"]["totalDocs"], 1);
    rw.close();

    // Tampering a DOC_REGISTER line in ledger.jsonl fails closed with LEDGER_CORRUPT.
    let lpath = home.path().join("ledger.jsonl");
    let raw = std::fs::read_to_string(&lpath).unwrap();
    let tampered = raw.replace("\"required\":true", "\"required\":false");
    assert_ne!(raw, tampered);
    std::fs::write(&lpath, tampered).unwrap();

    let mut ro = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    let (err, fail) = ro.call("nexus_research_coverage", json!({}));
    assert!(err);
    assert_eq!(reply_code(&fail), "LEDGER_CORRUPT", "{fail}");
    ro.close();
}
