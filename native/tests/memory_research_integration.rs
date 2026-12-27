//! Real-binary integration tests for coexistence of isolated project memory
//! (`nexus memory`, Section 12) and the research ledger / MCP surface.
//!
//! Spawns the actual `nexus` binary over CLI and stdio JSON-RPC 2.0 against
//! isolated `NEXUS_HOME` and operator-root directories. Covers:
//! - inactive by default (no MCP memory tool, uninitialized store refuses ops,
//!   research ops create zero memory files)
//! - coexistence of isolated project memory stores and the HMAC-chained
//!   research ledger under a shared `NEXUS_HOME`
//! - no cross-project contamination and symlink/mismatch refusal
//! - restart recovery across fresh CLI and MCP processes
//! - forgetting memory never mutates or deletes verified ledger facts, and
//!   retried adds with the same action-id do not resurrect forgotten entries
//! - bounded retrieval for both memory CLI and research MCP reads

use ring::hmac::{self, Key, HMAC_SHA256};
use serde_json::{json, Value};
use std::fs;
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
        let mut child = c.spawn().expect("spawn nexus mcp");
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
                "clientInfo": {"name": "memory-research-integration", "version": "0"}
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

    fn list_tools(&mut self) -> Vec<String> {
        let r = self.rpc("tools/list", json!({}));
        r["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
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

fn run_memory(home: &Path, cwd: &Path, args: &[&str]) -> (bool, i32, Value, String) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_nexus"));
    c.arg("memory")
        .args(args)
        .current_dir(cwd)
        .env("HOME", home)
        .env("NEXUS_HOME", home);
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        c.uid(65_534).gid(65_534);
    }
    let out = c.output().expect("spawn nexus memory");
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    let line = stdout.lines().last().unwrap_or("").trim();
    let json: Value = serde_json::from_str(line).unwrap_or_else(|_| {
        panic!("expected JSON stdout, got stdout={stdout:?} stderr={stderr:?}")
    });
    (
        out.status.success(),
        out.status.code().unwrap_or(-1),
        json,
        stderr,
    )
}

fn init_store(home: &Path, cwd: &Path, root: &Path, project: &str) {
    let (ok, code, body, _) = run_memory(
        home,
        cwd,
        &[
            "init",
            "--root",
            root.to_str().unwrap(),
            "--project",
            project,
        ],
    );
    assert!(ok && code == 0 && body["ok"] == true, "init failed: {body}");
    assert_eq!(body["schemaVersion"], 2);
}

fn fresh_dir() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        std::os::unix::fs::chown(tmp.path(), Some(65_534), Some(65_534)).unwrap();
    }
    tmp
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

/// Seed a STATE-AUTH-01 chained extract record into `<home>/extracts.jsonl`
/// matching the format verified by `ledger::load_extracts` for offline tests.
fn seed_extract(home: &Path, url: &str, text: &str, truncated: bool) -> String {
    let key_path = home.join("state.key");
    let key_bytes = if key_path.exists() {
        from_hex(fs::read_to_string(&key_path).unwrap().trim())
    } else {
        let k = [0x6bu8; 32];
        fs::write(&key_path, to_hex(&k)).unwrap();
        fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600)).unwrap();
        if unsafe { libc::geteuid() } == 0 {
            std::os::unix::fs::chown(&key_path, Some(65_534), Some(65_534)).unwrap();
        }
        k.to_vec()
    };
    let hmac_key = Key::new(HMAC_SHA256, &key_bytes);

    let reg_path = home.join("extracts.jsonl");
    let existing = fs::read_to_string(&reg_path).unwrap_or_default();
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
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&reg_path)
        .unwrap();
    f.write_all(line.as_bytes()).unwrap();
    f.sync_all().unwrap();
    fs::set_permissions(&reg_path, fs::Permissions::from_mode(0o600)).unwrap();
    if unsafe { libc::geteuid() } == 0 {
        std::os::unix::fs::chown(&reg_path, Some(65_534), Some(65_534)).unwrap();
    }
    hash
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn inactive_by_default_and_no_mcp_memory_exposure() {
    let home = fresh_dir();
    let workspace = fresh_dir();
    let uninit_root = workspace.path().join("mem-uninit");

    // Default `--mcp` exposes neither research tools nor memory tools.
    let mut default_mcp = Mcp::spawn(home.path(), &["--mcp"]);
    let default_tools = default_mcp.list_tools();
    assert!(
        !default_tools
            .iter()
            .any(|t| t.starts_with("nexus_research_")),
        "default MCP leaked research tool: {default_tools:?}"
    );
    assert!(
        !default_tools.iter().any(|t| t.contains("memory")),
        "default MCP leaked memory tool: {default_tools:?}"
    );
    let (is_err, reply) = default_mcp.call("nexus_memory_list", json!({}));
    assert!(
        is_err && reply["error"]["code"] == "UNSUPPORTED_OP",
        "{reply}"
    );
    default_mcp.close();

    // `--mcp --research --research-agent` exposes research tools, never memory tools.
    let mut research_mcp = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "agent-a"],
    );
    let research_tools = research_mcp.list_tools();
    assert!(
        research_tools
            .iter()
            .any(|t| t == "nexus_research_convergence"),
        "research MCP missing convergence tool: {research_tools:?}"
    );
    assert!(
        !research_tools.iter().any(|t| t.contains("memory")),
        "research MCP leaked memory tool: {research_tools:?}"
    );
    let (is_err, reply) = research_mcp.call("nexus_memory_add", json!({"content": "nope"}));
    assert!(
        is_err && reply["error"]["code"] == "UNSUPPORTED_OP",
        "{reply}"
    );

    // Uninitialized memory store refuses status/list/add without creating files.
    for sub in [
        vec![
            "status",
            "--root",
            uninit_root.to_str().unwrap(),
            "--project",
            "proj-inactive",
        ],
        vec![
            "list",
            "--root",
            uninit_root.to_str().unwrap(),
            "--project",
            "proj-inactive",
        ],
        vec![
            "add",
            "--root",
            uninit_root.to_str().unwrap(),
            "--project",
            "proj-inactive",
            "--scope",
            "arch",
            "--kind",
            "note",
            "--content",
            "must not persist",
        ],
    ] {
        let (ok, _, body, _) = run_memory(home.path(), workspace.path(), &sub);
        assert!(
            !ok && body["error"]["code"] == "MEMORY_NOT_INITIALIZED",
            "expected MEMORY_NOT_INITIALIZED for {sub:?}, got {body}"
        );
    }
    assert!(!uninit_root.exists(), "memory ops must not create root");
    assert!(
        !home.path().join("ledger.jsonl").exists(),
        "memory ops must not create ledger.jsonl"
    );

    // Research writes create zero memory files inside the workspace/operator root.
    let (is_err, doc_res) = research_mcp.call(
        "nexus_research_doc_add",
        json!({
            "name": "Architecture Spec",
            "sourceUrl": "https://spec.example/arch",
            "text": "# Overview\nDetails here.\n",
            "expectedRevision": 0
        }),
    );
    assert!(!is_err, "doc_add failed: {doc_res}");
    assert!(
        !uninit_root.exists(),
        "research ops must not create memory root"
    );
    assert!(
        !home.path().join("memory.sqlite").exists(),
        "research ops must not create memory.sqlite in NEXUS_HOME"
    );
    research_mcp.close();
}

#[test]
fn coexistence_isolation_restart_forget_and_bounds() {
    let home = fresh_dir();
    let other_home = fresh_dir();
    let workspace = fresh_dir();
    let root_a = workspace.path().join("mem-proj-alpha");
    let root_b = workspace.path().join("mem-proj-beta");

    let fact_marker = "VERIFIED_FACT_MARKER_948271";
    let alpha_only = "ALPHA_PROJECT_PRIVATE_773109";
    let beta_only = "BETA_PROJECT_PRIVATE_551824";
    let scope_url = "https://evidence.example/spec";
    let extract_text = "Measured spec confirms durable ledger persistence.";
    let extract_hash = seed_extract(home.path(), scope_url, extract_text, false);

    // 1. Populate research ledger via real MCP stdio server.
    let mut mcp = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "researcher-1"],
    );
    let (is_err, fact_reply) = mcp.call(
        "nexus_research_fact",
        json!({
            "scope": scope_url,
            "question": "Does the ledger persist across restart?",
            "text": format!("Ledger preserves evidence ({fact_marker})"),
            "citationUrl": scope_url,
            "extractHash": extract_hash
        }),
    );
    assert!(!is_err, "fact failed: {fact_reply}");
    let (is_err, doc_reply) = mcp.call(
        "nexus_research_doc_add",
        json!({
            "name": "Spec Doc",
            "sourceUrl": scope_url,
            "text": "# Section One\nSpec content.\n",
            "required": true,
            "expectedRevision": 0
        }),
    );
    assert!(!is_err, "doc_add failed: {doc_reply}");
    let doc_id = doc_reply["result"]["docId"]
        .as_str()
        .expect("docId")
        .to_string();
    let (is_err, read_reply) = mcp.call(
        "nexus_research_doc_mark_read",
        json!({
            "docId": doc_id,
            "expectedRevision": 1,
            "markAll": true
        }),
    );
    assert!(!is_err, "doc_mark_read failed: {read_reply}");
    let (is_err, sig_reply) = mcp.call(
        "nexus_research_signal_create",
        json!({
            "kind": "FOLLOW_UP",
            "severity": "MEDIUM",
            "scope": scope_url,
            "text": "Verify long-running restart behavior"
        }),
    );
    assert!(!is_err, "signal_create failed: {sig_reply}");

    let (is_err, pre_read) = mcp.call("nexus_research_read", json!({}));
    assert!(!is_err, "read failed: {pre_read}");
    let (is_err, pre_digest) = mcp.call("nexus_research_digest", json!({}));
    assert!(!is_err, "digest failed: {pre_digest}");
    let (is_err, pre_status) = mcp.call("nexus_research_status", json!({}));
    assert!(!is_err, "status failed: {pre_status}");
    let (is_err, pre_conv) = mcp.call("nexus_research_convergence", json!({}));
    assert!(!is_err, "convergence failed: {pre_conv}");

    let ledger_path = home.path().join("ledger.jsonl");
    let ledger_before = fs::read(&ledger_path).expect("ledger.jsonl exists");
    let ledger_hash_before = sha256_hex(&ledger_before);
    assert!(contains_bytes(&ledger_before, fact_marker.as_bytes()));

    // 2. Initialize and populate two isolated project memory stores.
    init_store(home.path(), workspace.path(), &root_a, "proj-alpha");
    init_store(home.path(), workspace.path(), &root_b, "proj-beta");

    let (ok, _, a_fact_mem, _) = run_memory(
        home.path(),
        workspace.path(),
        &[
            "add",
            "--root",
            root_a.to_str().unwrap(),
            "--project",
            "proj-alpha",
            "--scope",
            "research/cache",
            "--kind",
            "note",
            "--content",
            &format!("Working note referencing {fact_marker} and {alpha_only}"),
            "--source-kind",
            "operator",
            "--source-ref",
            "session-1",
            "--session",
            "sess-alpha-1",
            "--action-id",
            "act-alpha-fact-1",
        ],
    );
    assert!(ok, "alpha add failed: {a_fact_mem}");
    assert_eq!(a_fact_mem["verification"], "unverified_memory");
    let a_id = a_fact_mem["entry"]["id"].as_str().unwrap().to_string();

    // Also add a decision, correct it, and invalidate it in proj-alpha.
    let (ok, _, a_dec, _) = run_memory(
        home.path(),
        workspace.path(),
        &[
            "add",
            "--root",
            root_a.to_str().unwrap(),
            "--project",
            "proj-alpha",
            "--scope",
            "arch",
            "--kind",
            "decision",
            "--content",
            "Initial alpha layout",
            "--session",
            "sess-alpha-1",
        ],
    );
    assert!(ok, "alpha decision add failed: {a_dec}");
    let a_dec_id = a_dec["entry"]["id"].as_str().unwrap().to_string();
    let (ok, _, a_corr, _) = run_memory(
        home.path(),
        workspace.path(),
        &[
            "correct",
            "--root",
            root_a.to_str().unwrap(),
            "--project",
            "proj-alpha",
            "--id",
            &a_dec_id,
            "--expected-revision",
            "1",
            "--content",
            "Revised alpha layout",
            "--reason",
            "clarified boundary",
            "--session",
            "sess-alpha-1",
        ],
    );
    assert!(ok && a_corr["entry"]["revision"] == 2, "{a_corr}");
    let (ok, _, a_inv, _) = run_memory(
        home.path(),
        workspace.path(),
        &[
            "invalidate",
            "--root",
            root_a.to_str().unwrap(),
            "--project",
            "proj-alpha",
            "--id",
            &a_dec_id,
            "--expected-revision",
            "2",
            "--reason",
            "superseded",
            "--session",
            "sess-alpha-1",
        ],
    );
    assert!(ok && a_inv["entry"]["state"] == "stale", "{a_inv}");

    // Populate proj-beta with private + bulky entries for isolation & bounds.
    let (ok, _, b_priv, _) = run_memory(
        home.path(),
        workspace.path(),
        &[
            "add",
            "--root",
            root_b.to_str().unwrap(),
            "--project",
            "proj-beta",
            "--scope",
            "beta",
            "--kind",
            "note",
            "--content",
            &format!("Beta isolated note {beta_only}"),
            "--session",
            "sess-beta-1",
        ],
    );
    assert!(
        ok && b_priv["verification"] == "unverified_memory",
        "{b_priv}"
    );
    let padding = "x".repeat(320);
    for i in 0..6 {
        let (ok, _, res, _) = run_memory(
            home.path(),
            workspace.path(),
            &[
                "add",
                "--root",
                root_b.to_str().unwrap(),
                "--project",
                "proj-beta",
                "--scope",
                "bulk",
                "--kind",
                "note",
                "--content",
                &format!("bulk-item-{i} {padding}"),
            ],
        );
        assert!(ok, "beta bulk add {i} failed: {res}");
    }

    // Verify private permissions on both memory stores.
    for root in [&root_a, &root_b] {
        let dir_mode = fs::metadata(root).unwrap().permissions().mode() & 0o777;
        let db_mode = fs::metadata(root.join("memory.sqlite"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700, "dir mode on {}", root.display());
        assert_eq!(db_mode, 0o600, "db mode on {}", root.display());
    }

    // 3. Cross-project & cross-NEXUS_HOME isolation.
    let (ok, _, b_search_alpha, _) = run_memory(
        home.path(),
        workspace.path(),
        &[
            "search",
            "--root",
            root_b.to_str().unwrap(),
            "--project",
            "proj-beta",
            "--query",
            alpha_only,
        ],
    );
    assert!(ok && b_search_alpha["items"].as_array().unwrap().is_empty());

    let (ok, _, b_search_fact, _) = run_memory(
        home.path(),
        workspace.path(),
        &[
            "search",
            "--root",
            root_b.to_str().unwrap(),
            "--project",
            "proj-beta",
            "--query",
            fact_marker,
        ],
    );
    assert!(
        ok && b_search_fact["items"].as_array().unwrap().is_empty(),
        "research ledger fact leaked into proj-beta: {b_search_fact}"
    );

    let (ok, _, mismatch, _) = run_memory(
        home.path(),
        workspace.path(),
        &[
            "list",
            "--root",
            root_a.to_str().unwrap(),
            "--project",
            "proj-beta",
        ],
    );
    assert!(
        !ok && mismatch["error"]["code"] == "MEMORY_PROJECT_MISMATCH",
        "{mismatch}"
    );

    let link_root = workspace.path().join("mem-link");
    std::os::unix::fs::symlink(&root_a, &link_root).unwrap();
    let (ok, _, symlink_err, _) = run_memory(
        home.path(),
        workspace.path(),
        &[
            "list",
            "--root",
            link_root.to_str().unwrap(),
            "--project",
            "proj-alpha",
        ],
    );
    assert!(
        !ok && symlink_err["error"]["code"] == "MEMORY_UNSAFE_PATH",
        "{symlink_err}"
    );

    // Distinct NEXUS_HOME sees zero research facts.
    let mut other_mcp = Mcp::spawn(other_home.path(), &["--mcp", "--research"]);
    let (is_err, other_read) = other_mcp.call("nexus_research_read", json!({}));
    assert!(!is_err, "other read failed: {other_read}");
    assert!(
        !other_read.to_string().contains(fact_marker),
        "research fact leaked into other NEXUS_HOME: {other_read}"
    );
    other_mcp.close();

    // Ledger bytes unchanged after memory writes.
    let ledger_after_mem_writes = fs::read(&ledger_path).unwrap();
    assert_eq!(sha256_hex(&ledger_after_mem_writes), ledger_hash_before);

    // 4. Restart recovery: shut down MCP and start fresh processes.
    mcp.close();

    let (ok, _, a_get_after_restart, _) = run_memory(
        home.path(),
        workspace.path(),
        &[
            "get",
            "--root",
            root_a.to_str().unwrap(),
            "--project",
            "proj-alpha",
            "--id",
            &a_id,
        ],
    );
    assert!(ok, "get after restart failed: {a_get_after_restart}");
    assert_eq!(a_get_after_restart["verification"], "unverified_memory");
    assert!(a_get_after_restart["entry"]["content"]
        .as_str()
        .unwrap()
        .contains(fact_marker));

    // Stale decision stays excluded by default and visible with --include-stale.
    let (ok, _, a_list_default, _) = run_memory(
        home.path(),
        workspace.path(),
        &[
            "list",
            "--root",
            root_a.to_str().unwrap(),
            "--project",
            "proj-alpha",
        ],
    );
    assert!(ok);
    assert_eq!(a_list_default["items"].as_array().unwrap().len(), 1);
    let (ok, _, a_list_stale, _) = run_memory(
        home.path(),
        workspace.path(),
        &[
            "list",
            "--root",
            root_a.to_str().unwrap(),
            "--project",
            "proj-alpha",
            "--include-stale",
        ],
    );
    assert!(ok);
    assert_eq!(a_list_stale["items"].as_array().unwrap().len(), 2);

    // 5. Forget the memory entry referencing fact_marker; verify scrub & non-resurrection.
    let (ok, _, forget_res, _) = run_memory(
        home.path(),
        workspace.path(),
        &[
            "forget",
            "--root",
            root_a.to_str().unwrap(),
            "--project",
            "proj-alpha",
            "--id",
            &a_id,
            "--expected-revision",
            "1",
            "--session",
            "sess-alpha-2",
        ],
    );
    assert!(ok && forget_res["state"] == "forgotten", "{forget_res}");

    let (ok, _, a_search_after_forget, _) = run_memory(
        home.path(),
        workspace.path(),
        &[
            "search",
            "--root",
            root_a.to_str().unwrap(),
            "--project",
            "proj-alpha",
            "--query",
            fact_marker,
        ],
    );
    assert!(
        ok && a_search_after_forget["items"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{a_search_after_forget}"
    );

    // Raw SQLite and WAL contain no original fact_marker or alpha_only bytes.
    let db_bytes = fs::read(root_a.join("memory.sqlite")).unwrap();
    assert!(
        !contains_bytes(&db_bytes, fact_marker.as_bytes()),
        "fact_marker remained in memory.sqlite after forget"
    );
    assert!(
        !contains_bytes(&db_bytes, alpha_only.as_bytes()),
        "alpha_only remained in memory.sqlite after forget"
    );
    let wal_path = root_a.join("memory.sqlite-wal");
    if wal_path.exists() {
        let wal_bytes = fs::read(&wal_path).unwrap();
        assert!(!contains_bytes(&wal_bytes, fact_marker.as_bytes()));
        assert!(!contains_bytes(&wal_bytes, alpha_only.as_bytes()));
    }

    // Retrying add with the same action-id must not resurrect forgotten content.
    let (ok, _, retry_add, _) = run_memory(
        home.path(),
        workspace.path(),
        &[
            "add",
            "--root",
            root_a.to_str().unwrap(),
            "--project",
            "proj-alpha",
            "--scope",
            "research/cache",
            "--kind",
            "note",
            "--content",
            &format!("Working note referencing {fact_marker} and {alpha_only}"),
            "--source-kind",
            "operator",
            "--source-ref",
            "session-1",
            "--session",
            "sess-alpha-1",
            "--action-id",
            "act-alpha-fact-1",
        ],
    );
    assert!(
        ok && retry_add["idempotent"] == true
            && retry_add["resurrected"] == false
            && retry_add["entry"]["state"] == "forgotten"
            && retry_add["entry"]["content"] == "[FORGOTTEN]",
        "retry resurrected forgotten entry: {retry_add}"
    );

    // 6. Research ledger & MCP views recovered after restart and unchanged by forget.
    let mut mcp2 = Mcp::spawn(
        home.path(),
        &["--mcp", "--research", "--research-agent", "researcher-1"],
    );
    let (is_err, post_read) = mcp2.call("nexus_research_read", json!({}));
    assert!(!is_err, "post read failed: {post_read}");
    let (is_err, post_digest) = mcp2.call("nexus_research_digest", json!({}));
    assert!(!is_err, "post digest failed: {post_digest}");
    let (is_err, post_status) = mcp2.call("nexus_research_status", json!({}));
    assert!(!is_err, "post status failed: {post_status}");
    let (is_err, post_conv) = mcp2.call("nexus_research_convergence", json!({}));
    assert!(!is_err, "post convergence failed: {post_conv}");

    assert_eq!(
        post_read["result"], pre_read["result"],
        "forgetting memory altered research read"
    );
    assert_eq!(
        post_digest["result"], pre_digest["result"],
        "forgetting memory altered research digest"
    );
    assert_eq!(
        post_status["result"], pre_status["result"],
        "forgetting memory altered research status"
    );
    assert_eq!(
        post_conv["result"], pre_conv["result"],
        "forgetting memory altered research convergence"
    );
    assert!(
        post_read.to_string().contains(fact_marker),
        "verified FACT missing after memory forget: {post_read}"
    );
    let ledger_after_forget = fs::read(&ledger_path).unwrap();
    assert_eq!(sha256_hex(&ledger_after_forget), ledger_hash_before);

    // 7. Bounded retrieval on both memory CLI and research MCP while coexisting.
    let (ok, _, mem_list_bounded, _) = run_memory(
        home.path(),
        workspace.path(),
        &[
            "list",
            "--root",
            root_b.to_str().unwrap(),
            "--project",
            "proj-beta",
            "--limit",
            "2",
            "--max-bytes",
            "1024",
        ],
    );
    assert!(ok, "{mem_list_bounded}");
    assert!(mem_list_bounded["items"].as_array().unwrap().len() <= 2);
    assert_eq!(mem_list_bounded["truncated"], true);
    assert!(mem_list_bounded["omitted"].as_u64().unwrap() >= 1);
    assert!(serde_json::to_string(&mem_list_bounded).unwrap().len() <= 1024);

    let (ok, _, mem_search_bounded, _) = run_memory(
        home.path(),
        workspace.path(),
        &[
            "search",
            "--root",
            root_b.to_str().unwrap(),
            "--project",
            "proj-beta",
            "--query",
            "bulk-item-",
            "--limit",
            "2",
            "--max-bytes",
            "1024",
        ],
    );
    assert!(ok, "{mem_search_bounded}");
    assert!(mem_search_bounded["items"].as_array().unwrap().len() <= 2);
    assert_eq!(mem_search_bounded["truncated"], true);
    assert!(mem_search_bounded["omitted"].as_u64().unwrap() >= 1);
    assert!(serde_json::to_string(&mem_search_bounded).unwrap().len() <= 1024);

    let (is_err, res_read_bounded) = mcp2.call(
        "nexus_research_read",
        json!({"limit": 1, "budgetBytes": 512}),
    );
    assert!(!is_err, "{res_read_bounded}");
    assert!(
        serde_json::to_string(&res_read_bounded["result"])
            .unwrap()
            .len()
            <= 512
    );

    let (is_err, res_cov_bounded) = mcp2.call(
        "nexus_research_coverage",
        json!({"limit": 1, "budgetBytes": 512}),
    );
    assert!(!is_err, "{res_cov_bounded}");
    assert!(
        serde_json::to_string(&res_cov_bounded["result"])
            .unwrap()
            .len()
            <= 512
    );

    let (is_err, res_conv_bounded) = mcp2.call(
        "nexus_research_convergence",
        json!({"limit": 1, "budgetBytes": 512}),
    );
    assert!(!is_err, "{res_conv_bounded}");
    assert!(
        serde_json::to_string(&res_conv_bounded["result"])
            .unwrap()
            .len()
            <= 512
    );

    mcp2.close();
}
