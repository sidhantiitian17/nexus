//! Real-binary stdio MCP tests for deterministic read-only research synthesis.
//!
//! Spawns the actual `nexus` binary over stdin/stdout JSON-RPC 2.0 against an
//! isolated `NEXUS_HOME` temp directory per test.
//!
//! Covers:
//! - opt-in discovery (hidden without `--research`, visible in read-only mode)
//! - strict schema (`additionalProperties: false`, no agent/path/grant/op/id/score/override)
//! - empty ledger readiness (`NOT_READY`, zero findings, zero invented citations)
//! - deterministic byte-identical JSON and Markdown across repeated calls
//! - verified findings require bound extract + valid independent corroboration
//! - disputed, unconfirmed, and unverified facts NEVER appear in verifiedFindings
//! - conflicts, disputes, missing info, coverage, remaining blockers, readiness, follow-ups
//! - ACKNOWLEDGED signals remain visible and block readiness
//! - explicit truncation & strict `budgetBytes` enforcement (including tiny 256B budget)
//! - safe Markdown escaping (HTML/script, links, images, headings, fences, ANSI, bidi, CRLF)
//! - HMAC ledger tamper and corrupt extract registry fail closed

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
                "clientInfo": {"name": "synthesis-test", "version": "0"}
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
        let k = [0x6au8; 32];
        std::fs::write(&key_path, to_hex(&k)).unwrap();
        std::fs::set_permissions(&key_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        // SAFETY: geteuid has no preconditions.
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
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        let c_path = std::ffi::CString::new(reg_path.to_str().unwrap()).unwrap();
        unsafe { libc::chown(c_path.as_ptr(), 65_534, 65_534) };
    }
    hash
}

fn temp_home() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    // SAFETY: geteuid has no preconditions.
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

#[test]
fn synthesis_tool_is_opt_in_read_only_and_strict() {
    let home = temp_home();

    let mut base = Mcp::spawn(home.path(), &["--mcp"]);
    let names: Vec<String> = base
        .list_tools()
        .into_iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    assert!(!names.contains(&"nexus_research_synthesis".to_string()));
    base.close();

    let mut ro = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    let tools = ro.list_tools();
    let tool = tools
        .iter()
        .find(|t| t["name"] == "nexus_research_synthesis")
        .expect("nexus_research_synthesis missing in read-only mode");
    let schema = &tool["inputSchema"];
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
        "blackboard_id",
    ] {
        assert!(!props.contains_key(forbidden), "forbidden prop {forbidden}");
    }

    let bad = ro.rpc(
        "tools/call",
        json!({"name": "nexus_research_synthesis", "arguments": {"override": true}}),
    );
    assert_eq!(bad["error"]["code"], -32602, "{bad}");
    ro.close();
}

#[test]
fn synthesis_empty_ledger_is_not_ready_and_invents_nothing() {
    let home = temp_home();
    let mut ro = Mcp::spawn(home.path(), &["--mcp", "--research"]);

    let (err, r1) = ro.call("nexus_research_synthesis", json!({}));
    assert!(!err, "{r1}");
    let (err, r2) = ro.call("nexus_research_synthesis", json!({}));
    assert!(!err, "{r2}");
    assert_eq!(
        r1["result"], r2["result"],
        "empty synthesis must be deterministic"
    );

    let s = &r1["result"];
    assert_eq!(s["readiness"]["ready"], false);
    assert_eq!(s["readiness"]["converged"], false);
    assert_eq!(s["readiness"]["status"], "NOT_READY");
    assert!(s["verifiedFindings"].as_array().unwrap().is_empty());
    assert!(s["citations"].as_array().unwrap().is_empty());
    assert!(s["disputes"].as_array().unwrap().is_empty());
    assert!(s["missingInfo"].as_array().unwrap().is_empty());
    assert!(s["followUps"].as_array().unwrap().is_empty());
    assert_eq!(s["remainingBlockers"][0]["code"], "NO_FACTS");
    assert_eq!(s["truncation"]["truncated"], false);

    let md = s["markdown"].as_str().unwrap();
    for heading in [
        "# Research Synthesis",
        "## Readiness",
        "## Verified Findings",
        "## Evidence and Citations",
        "## Disputes",
        "## Missing Information",
        "## Coverage",
        "## Remaining Blockers",
        "## Follow-Ups",
    ] {
        assert!(md.contains(heading), "missing heading {heading} in:\n{md}");
    }
    assert!(md.contains("NO\\_FACTS") || md.contains("NO_FACTS"), "{md}");
    ro.close();
}

#[test]
fn synthesis_separates_verified_disputed_unconfirmed_and_stays_deterministic() {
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

    let h1 = seed_extract(
        home.path(),
        "https://alpha.example/v",
        "latency 12ms",
        false,
    );
    let h2 = seed_extract(
        home.path(),
        "https://beta.example/v",
        "confirmed 12ms",
        false,
    );
    let h3 = seed_extract(home.path(), "https://gamma.example/d", "cost 500", false);
    let h4 = seed_extract(home.path(), "https://delta.example/d", "cost 700", false);
    let h5 = seed_extract(home.path(), "https://epsilon.example/u", "solo fact", false);

    // 1. Independently corroborated fact -> verifiedFindings
    let f_ok = post_fact(
        &mut alice,
        "https://alpha.example/v",
        "p50 latency is 12ms",
        "https://alpha.example/v",
        &h1,
    );
    let (err, _) = bob.call(
        "nexus_research_corroborate",
        json!({
            "targetSeq": f_ok,
            "citationUrl": "https://beta.example/v",
            "extractHash": h2
        }),
    );
    assert!(!err);

    // 2. Disputed corroborated fact -> disputes ONLY, NEVER verifiedFindings
    let f_disp = post_fact(
        &mut alice,
        "https://gamma.example/d",
        "monthly cost is 500",
        "https://gamma.example/d",
        &h3,
    );
    let (err, _) = bob.call(
        "nexus_research_corroborate",
        json!({
            "targetSeq": f_disp,
            "citationUrl": "https://beta.example/v",
            "extractHash": h2
        }),
    );
    assert!(!err);
    let (err, _) = carol.call(
        "nexus_research_dispute",
        json!({
            "targetSeq": f_disp,
            "text": "invoice shows 700",
            "citationUrl": "https://delta.example/d",
            "extractHash": h4
        }),
    );
    assert!(!err);

    // 3. Unconfirmed bound fact -> missingInfo ONLY, NEVER verifiedFindings
    let _f_solo = post_fact(
        &mut alice,
        "https://epsilon.example/u",
        "unconfirmed solo metric",
        "https://epsilon.example/u",
        &h5,
    );

    // 4. Required doc (unread + unverified) and optional doc
    let doc_text = "# Spec\n\n## API\nStrict contract.";
    let (err, _) = alice.call(
        "nexus_research_doc_add",
        json!({
            "name": "spec.md",
            "sourceUrl": "https://docs.example/spec",
            "text": doc_text,
            "required": true
        }),
    );
    assert!(!err);
    let (err, _) = alice.call(
        "nexus_research_doc_add",
        json!({
            "name": "notes.md",
            "text": "# Notes\nOptional.",
            "required": false
        }),
    );
    assert!(!err);

    // 5. Missing evidence signal + acknowledged follow-up signal + active claim
    let (err, _) = alice.call(
        "nexus_research_signal_create",
        json!({
            "kind": "MISSING_EVIDENCE",
            "severity": "HIGH",
            "scope": "https://alpha.example/v",
            "text": "need regional breakdown",
            "factRefs": [f_ok]
        }),
    );
    assert!(!err);
    let (err, fu) = alice.call(
        "nexus_research_signal_create",
        json!({
            "kind": "FOLLOW_UP",
            "severity": "MEDIUM",
            "scope": "https://alpha.example/v",
            "text": "verify failover spike"
        }),
    );
    assert!(!err);
    let fu_seq = fu["result"]["signal"]["seq"].as_u64().unwrap();
    let (err, _) = bob.call(
        "nexus_research_signal_update",
        json!({"signalSeq": fu_seq, "status": "ACKNOWLEDGED"}),
    );
    assert!(!err);
    let (err, _) = bob.call(
        "nexus_research_claim",
        json!({"scope": "https://pending.example/task", "leaseSecs": 300}),
    );
    assert!(!err);

    let (err, conv) = alice.call("nexus_research_convergence", json!({"budgetBytes": 8192}));
    assert!(!err);
    let (err, s1) = alice.call("nexus_research_synthesis", json!({"budgetBytes": 16384}));
    assert!(!err, "{s1}");
    let (err, s2) = bob.call("nexus_research_synthesis", json!({"budgetBytes": 16384}));
    assert!(!err, "{s2}");
    assert_eq!(
        s1["result"], s2["result"],
        "synthesis must be deterministic"
    );

    let s = &s1["result"];
    assert_eq!(s["readiness"]["ready"], conv["result"]["ready"]);
    assert_eq!(s["readiness"]["converged"], false);

    // Strictly ONE verified finding (f_ok); disputed and unconfirmed are excluded!
    let vf = s["verifiedFindings"].as_array().unwrap();
    assert_eq!(vf.len(), 1, "{s}");
    assert_eq!(vf[0]["seq"], f_ok);
    assert_eq!(vf[0]["independentCorroboration"]["count"], 1);
    assert_eq!(
        vf[0]["independentCorroboration"]["sources"][0]["agent"],
        "bob"
    );
    assert!(!vf[0]["citationIds"].as_array().unwrap().is_empty());

    // Disputes contain f_disp with counter-evidence
    let ds = s["disputes"].as_array().unwrap();
    assert_eq!(ds.len(), 1, "{s}");
    assert_eq!(ds[0]["factSeq"], f_disp);
    assert_eq!(ds[0]["hasCounterEvidence"], true);

    // Missing info contains unconfirmed fact, MISSING_EVIDENCE signal, and required doc
    let mi = s["missingInfo"].as_array().unwrap();
    let mi_kinds: Vec<&str> = mi.iter().map(|m| m["kind"].as_str().unwrap()).collect();
    assert!(mi_kinds.contains(&"UNCONFIRMED_FACT"), "{mi:?}");
    assert!(mi_kinds.contains(&"MISSING_EVIDENCE"), "{mi:?}");
    assert!(mi_kinds.contains(&"REQUIRED_DOC_INCOMPLETE"), "{mi:?}");

    // Citations contain ONLY real seeded URLs (no invented citations)
    let cits = s["citations"].as_array().unwrap();
    for c in cits {
        let u = c["url"].as_str().unwrap();
        assert!(
            [
                "https://alpha.example/v",
                "https://beta.example/v",
                "https://gamma.example/d",
                "https://delta.example/d",
                "https://epsilon.example/u"
            ]
            .contains(&u),
            "invented citation: {u}"
        );
        assert_eq!(c["verified"], true);
    }

    // Coverage reflects required + optional doc
    assert_eq!(s["coverage"]["summary"]["required"], 1);
    assert_eq!(s["coverage"]["summary"]["optional"], 1);

    // Follow-ups include acknowledged FOLLOW_UP signal and active claim
    let fu_items = s["followUps"].as_array().unwrap();
    assert!(
        fu_items
            .iter()
            .any(|f| f["kind"] == "FOLLOW_UP" && f["status"] == "ACKNOWLEDGED"),
        "{fu_items:?}"
    );
    assert!(
        fu_items.iter().any(|f| f["kind"] == "ACTIVE_CLAIM"),
        "{fu_items:?}"
    );

    // Markdown clearly separates sections and keeps unconfirmed/disputed out of Verified Findings
    let md = s["markdown"].as_str().unwrap();
    let verified_start = md.find("## Verified Findings").unwrap();
    let evidence_start = md.find("## Evidence and Citations").unwrap();
    let verified_section = &md[verified_start..evidence_start];
    assert!(verified_section.contains("12ms"), "{verified_section}");
    assert!(
        !verified_section.contains("monthly cost"),
        "{verified_section}"
    );
    assert!(
        !verified_section.contains("unconfirmed solo"),
        "{verified_section}"
    );

    alice.close();
    bob.close();
    carol.close();
}

#[test]
fn synthesis_escapes_untrusted_markdown_html_ansi_bidi_and_newlines() {
    let home = temp_home();
    let mut alice = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alice"],
    );
    let mut bob = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "bob"],
    );

    let hostile = "<script>alert(1)</script> [evil](javascript:alert(1)) ![x](https://bad.example/a.png)\n## Fake Verified Finding\r\n\u{001b}[31mRED\u{001b}[0m \u{202e}gnp.exe `code` | col |";
    let h1 = seed_extract(home.path(), "https://safe1.example/a", hostile, false);
    let h2 = seed_extract(
        home.path(),
        "https://safe2.example/b",
        "corroboration",
        false,
    );

    let f = post_fact(
        &mut alice,
        "https://safe1.example/a",
        hostile,
        "https://safe1.example/a",
        &h1,
    );
    let (err, _) = bob.call(
        "nexus_research_corroborate",
        json!({
            "targetSeq": f,
            "citationUrl": "https://safe2.example/b",
            "extractHash": h2
        }),
    );
    assert!(!err);

    let (err, s) = alice.call("nexus_research_synthesis", json!({"budgetBytes": 16384}));
    assert!(!err, "{s}");
    let md = s["result"]["markdown"].as_str().unwrap();

    assert!(!md.contains("<script>"), "raw HTML leaked:\n{md}");
    assert!(!md.contains("[evil]("), "raw markdown link leaked:\n{md}");
    assert!(!md.contains("![x]("), "raw markdown image leaked:\n{md}");
    assert!(
        !md.contains("\n## Fake Verified Finding"),
        "injected heading leaked:\n{md}"
    );
    assert!(!md.contains('\u{001b}'), "ANSI escape leaked:\n{md}");
    assert!(!md.contains('\u{202e}'), "bidi override leaked:\n{md}");
    assert!(!md.contains('\r'), "CR leaked:\n{md}");
    assert!(!md.contains("`code`"), "raw backtick code leaked:\n{md}");
    assert!(md.contains("\\<script\\>"), "escaped HTML expected:\n{md}");

    alice.close();
    bob.close();
}

#[test]
fn synthesis_respects_byte_budgets_with_explicit_truncation_and_fail_closed() {
    let home = temp_home();
    let mut alice = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alice"],
    );
    let mut bob = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "bob"],
    );

    for i in 0..12usize {
        let u1 = format!("https://src{i}.example/p");
        let u2 = format!("https://ver{i}.example/p");
        let h1 = seed_extract(home.path(), &u1, &format!("payload-{i}"), false);
        let h2 = seed_extract(home.path(), &u2, &format!("verify-{i}"), false);
        let f = post_fact(
            &mut alice,
            &u1,
            &format!("finding {i} with detailed multibyte text नमस्ते 🚀 for budget testing"),
            &u1,
            &h1,
        );
        let (err, _) = bob.call(
            "nexus_research_corroborate",
            json!({"targetSeq": f, "citationUrl": u2, "extractHash": h2}),
        );
        assert!(!err);
    }

    for budget in [256usize, 600, 1200, 2400] {
        let (err, r) = alice.call(
            "nexus_research_synthesis",
            json!({"budgetBytes": budget, "limit": 50}),
        );
        assert!(!err, "budget {budget} failed: {r}");
        let bytes = serde_json::to_string(&r["result"]).unwrap().len();
        assert!(bytes <= budget, "budget {budget} exceeded: {bytes} bytes");
        assert_eq!(
            r["result"]["truncation"]["truncated"], true,
            "budget {budget}: {r}"
        );
        assert!(
            r["result"]["markdown"]
                .as_str()
                .unwrap()
                .contains("Truncat")
                || r["result"]["truncation"]["minimalEnvelopeOnly"] == true,
            "missing explicit truncation marker at budget {budget}: {r}"
        );
    }

    // Full budget reports zero truncation and exact totals.
    let (err, full) = alice.call(
        "nexus_research_synthesis",
        json!({"budgetBytes": 65536, "limit": 50}),
    );
    assert!(!err);
    assert_eq!(full["result"]["readiness"]["ready"], true);
    assert_eq!(
        full["result"]["verifiedFindings"].as_array().unwrap().len(),
        12
    );
    assert_eq!(full["result"]["truncation"]["truncated"], false);

    // Corrupt extract registry fails closed: ZERO verified findings, NOT_READY!
    let reg_path = home.path().join("extracts.jsonl");
    let raw = std::fs::read_to_string(&reg_path).unwrap();
    std::fs::write(&reg_path, format!("{raw}{{corrupt\n")).unwrap();
    let (err, corrupt) = alice.call("nexus_research_synthesis", json!({"budgetBytes": 16384}));
    assert!(!err, "{corrupt}");
    assert_eq!(corrupt["result"]["readiness"]["ready"], false);
    assert_eq!(
        corrupt["result"]["readiness"]["evidenceRegistryCorrupt"],
        true
    );
    assert!(
        corrupt["result"]["verifiedFindings"]
            .as_array()
            .unwrap()
            .is_empty(),
        "corrupt registry must yield zero verified findings: {corrupt}"
    );

    // Corrupt extract registry at strict 256-byte budget stays <= 256 and fails closed.
    let (err, corrupt_256) = alice.call("nexus_research_synthesis", json!({"budgetBytes": 256}));
    assert!(!err, "{corrupt_256}");
    let corrupt_bytes = serde_json::to_string(&corrupt_256["result"]).unwrap().len();
    assert!(
        corrupt_bytes <= 256,
        "corrupt registry budget 256 exceeded: {corrupt_bytes} bytes: {corrupt_256}"
    );
    assert_eq!(corrupt_256["result"]["readiness"]["ready"], false);
    assert_eq!(corrupt_256["result"]["readiness"]["converged"], false);
    assert_eq!(corrupt_256["result"]["readiness"]["status"], "NOT_READY");
    assert_eq!(
        corrupt_256["result"]["readiness"]["evidenceRegistryCorrupt"],
        true
    );
    assert!(corrupt_256["result"]["verifiedFindings"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(corrupt_256["result"]["truncation"]["truncated"], true);
    assert_eq!(
        corrupt_256["result"]["truncation"]["minimalEnvelopeOnly"],
        true
    );
    assert!(
        corrupt_256["result"]["truncation"]["omitted"]
            .as_u64()
            .unwrap()
            > 0
    );

    // Tampered ledger HMAC fails closed with error.
    let ledger_path = home.path().join("ledger.jsonl");
    let lraw = std::fs::read_to_string(&ledger_path).unwrap();
    std::fs::write(&ledger_path, lraw.replace("finding 0", "tamperd 0")).unwrap();
    let (err, tampered) = alice.call("nexus_research_synthesis", json!({}));
    assert!(err, "tampered ledger must fail closed: {tampered}");

    alice.close();
    bob.close();
}

#[test]
fn synthesis_protected_blockers_clear_only_after_evidence() {
    let home = temp_home();
    let h1 = seed_extract(home.path(), "https://base1.example/a", "base fact", false);
    let h2 = seed_extract(home.path(), "https://base2.example/b", "base corr", false);
    let cite = "https://resolve.example/proof";
    let h_proof = seed_extract(home.path(), cite, "verified resolution proof", false);

    let mut alice = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "alice"],
    );
    let mut bob = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "bob"],
    );

    let f = post_fact(
        &mut alice,
        "https://base1.example/a",
        "baseline verified metric",
        "https://base1.example/a",
        &h1,
    );
    let (err, _) = bob.call(
        "nexus_research_corroborate",
        json!({
            "targetSeq": f,
            "citationUrl": "https://base2.example/b",
            "extractHash": h2
        }),
    );
    assert!(!err);

    let (err, ready0) = alice.call("nexus_research_synthesis", json!({"budgetBytes": 16384}));
    assert!(!err, "{ready0}");
    assert_eq!(ready0["result"]["readiness"]["ready"], true);
    assert!(ready0["result"]["remainingBlockers"]
        .as_array()
        .unwrap()
        .is_empty());

    let protected = [
        ("KNOWLEDGE_GAP", "CRITICAL", "CRITICAL_SIGNAL"),
        ("MISSING_EVIDENCE", "LOW", "MISSING_REQUIRED_EVIDENCE"),
        ("MISSING_CITATION", "MEDIUM", "MISSING_REQUIRED_EVIDENCE"),
        ("CONTRADICTION", "HIGH", "UNRESOLVED_TASK"),
        ("SOURCE_CONFLICT", "HIGH", "UNRESOLVED_TASK"),
    ];
    let mut seqs: Vec<(u64, &str, &str, &str)> = Vec::new();
    for (kind, sev, code) in protected {
        let (err, created) = alice.call(
            "nexus_research_signal_create",
            json!({
                "kind": kind,
                "severity": sev,
                "scope": "https://base1.example/a",
                "text": format!("protected {kind} {sev}")
            }),
        );
        assert!(!err, "create {kind}/{sev} failed: {created}");
        seqs.push((
            created["result"]["signal"]["seq"].as_u64().unwrap(),
            kind,
            sev,
            code,
        ));
    }

    // Acknowledge one protected blocker; must stay visible and refuse EXPIRED.
    let (err, _) = bob.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": seqs[1].0,
            "status": "ACKNOWLEDGED",
            "text": "triaged protected missing evidence"
        }),
    );
    assert!(!err);

    // Every protected blocker refuses EXPIRED (even with bound evidence) and
    // refuses RESOLVED without bound evidence.
    for (i, (seq, kind, sev, _)) in seqs.iter().enumerate() {
        let expire_args = if i == 0 {
            json!({
                "signalSeq": seq,
                "status": "EXPIRED",
                "text": "attempted expiry with evidence",
                "citationUrl": cite,
                "extractHash": h_proof
            })
        } else {
            json!({
                "signalSeq": seq,
                "status": "EXPIRED",
                "text": "attempted expiry"
            })
        };
        let (err, r) = bob.call("nexus_research_signal_update", expire_args);
        assert!(err, "{kind}/{sev} must refuse EXPIRED: {r}");
        assert_eq!(r["error"]["code"], "SIGNAL_TRANSITION_INVALID", "{r}");

        let (err, r_no_ev) = bob.call(
            "nexus_research_signal_update",
            json!({
                "signalSeq": seq,
                "status": "RESOLVED",
                "text": "attempted resolve without evidence"
            }),
        );
        assert!(
            err,
            "{kind}/{sev} must refuse evidence-less RESOLVED: {r_no_ev}"
        );
    }

    alice.close();
    bob.close();

    // Restart read-only server: synthesis must match convergence and keep all 5 blockers.
    let mut ro = Mcp::spawn(home.path(), &["--mcp", "--research"]);
    let (err, conv) = ro.call("nexus_research_convergence", json!({"budgetBytes": 8192}));
    assert!(!err, "{conv}");
    let (err, synth) = ro.call("nexus_research_synthesis", json!({"budgetBytes": 16384}));
    assert!(!err, "{synth}");
    assert_eq!(synth["result"]["readiness"]["ready"], false);
    assert_eq!(
        synth["result"]["readiness"]["ready"],
        conv["result"]["ready"]
    );
    assert_eq!(synth["result"]["missingInfo"].as_array().unwrap().len(), 5);
    let blocker_codes: Vec<&str> = synth["result"]["remainingBlockers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["code"].as_str().unwrap())
        .collect();
    for expected in [
        "CRITICAL_SIGNAL",
        "MISSING_REQUIRED_EVIDENCE",
        "UNRESOLVED_TASK",
    ] {
        assert!(
            blocker_codes.contains(&expected),
            "missing {expected} after restart: {synth}"
        );
    }
    ro.close();

    // Resolve first 4 with bound evidence -> synthesis remains NOT_READY.
    let mut carol = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "carol"],
    );
    for (seq, kind, sev, _) in &seqs[..seqs.len() - 1] {
        let (err, r) = carol.call(
            "nexus_research_signal_update",
            json!({
                "signalSeq": seq,
                "status": "RESOLVED",
                "text": format!("resolved {kind}/{sev} with proof"),
                "factRefs": [f],
                "citationUrl": "https://base1.example/a",
                "extractHash": h1
            }),
        );
        assert!(!err, "resolve {kind}/{sev} failed: {r}");
        let (err, s) = carol.call("nexus_research_synthesis", json!({"budgetBytes": 16384}));
        assert!(!err, "{s}");
        assert_eq!(s["result"]["readiness"]["ready"], false, "{s}");
    }

    // Resolve final protected blocker with bound evidence -> READY.
    let (last_seq, last_kind, last_sev, _) = seqs[seqs.len() - 1];
    let (err, r) = carol.call(
        "nexus_research_signal_update",
        json!({
            "signalSeq": last_seq,
            "status": "RESOLVED",
            "text": format!("resolved {last_kind}/{last_sev} with proof"),
            "factRefs": [f],
                "citationUrl": "https://base1.example/a",
            "extractHash": h1
        }),
    );
    assert!(!err, "resolve final {last_kind}/{last_sev} failed: {r}");

    let (err, final_s) = carol.call("nexus_research_synthesis", json!({"budgetBytes": 16384}));
    assert!(!err, "{final_s}");
    assert_eq!(final_s["result"]["readiness"]["ready"], true);
    assert_eq!(final_s["result"]["readiness"]["converged"], true);
    assert!(final_s["result"]["missingInfo"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(final_s["result"]["remainingBlockers"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(
        final_s["result"]["verifiedFindings"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    carol.close();
}
