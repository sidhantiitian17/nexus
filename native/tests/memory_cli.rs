//! End-to-end CLI integration tests for `nexus memory` (Section 12).
//!
//! Covers: explicit opt-in & no auto-capture, project isolation via
//! operator root, session A -> session B persistence, decision/failure
//! history, provenance, memory correction with optimistic locking,
//! stale decision invalidation, explicit forgetting across restarts
//! (including raw SQLite scrub & non-resurrection of action-id),
//! bounded retrieval, concurrent writes, interrupted write rollback,
//! v1 -> v2 schema migration, secret redaction (patterns + vault),
//! scope validation, and independence from the research ledger.

use rusqlite::Connection;
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::thread;

fn run_memory(home: &Path, args: &[&str]) -> (bool, i32, Value, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_nexus"))
        .arg("memory")
        .args(args)
        .current_dir(home)
        .env("HOME", home)
        .env("NEXUS_HOME", home.join("nexus-home"))
        .output()
        .expect("spawn nexus memory");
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

fn init_store(home: &Path, root: &Path, project: &str) {
    let (ok, code, body, _) = run_memory(
        home,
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

fn assert_dir_private(path: &Path) {
    let mode = fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        mode,
        0o700,
        "expected 0700 on {}, got {mode:o}",
        path.display()
    );
}

fn assert_file_private(path: &Path) {
    let mode = fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        mode,
        0o600,
        "expected 0600 on {}, got {mode:o}",
        path.display()
    );
}

#[test]
fn explicit_opt_in_no_auto_capture_and_unverified_marker() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let root = home.join("proj-a-mem");

    // Uninitialized root must refuse status/list/add without creating files.
    let (ok, _, body, _) = run_memory(
        home,
        &[
            "status",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-a",
        ],
    );
    assert!(
        !ok && body["error"]["code"] == "MEMORY_NOT_INITIALIZED",
        "{body}"
    );
    assert!(!root.exists(), "status must not create store root");

    let (ok, _, body, _) = run_memory(
        home,
        &[
            "add",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-a",
            "--scope",
            "arch",
            "--kind",
            "decision",
            "--content",
            "Use SQLite WAL",
        ],
    );
    assert!(
        !ok && body["error"]["code"] == "MEMORY_NOT_INITIALIZED",
        "{body}"
    );
    assert!(!root.exists(), "add must not auto-init store");

    // Missing --root or --project must fail loudly (no CWD/HOME fallback).
    let (ok, code, body, _) = run_memory(home, &["list", "--project", "proj-a"]);
    assert!(
        !ok && code == 2 && body["error"]["code"] == "MALFORMED_INPUT",
        "{body}"
    );
    let (ok, code, body, _) = run_memory(home, &["list", "--root", root.to_str().unwrap()]);
    assert!(
        !ok && code == 2 && body["error"]["code"] == "MALFORMED_INPUT",
        "{body}"
    );

    // Init creates private dir, private DB, and ignore markers.
    init_store(home, &root, "proj-a");
    assert_dir_private(&root);
    assert_file_private(&root.join("memory.sqlite"));
    assert_eq!(fs::read_to_string(root.join(".gitignore")).unwrap(), "*\n");
    assert_eq!(fs::read_to_string(root.join(".ignore")).unwrap(), "*\n");

    // Status starts empty (no auto-capture).
    let (ok, _, status, _) = run_memory(
        home,
        &[
            "status",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-a",
        ],
    );
    assert!(ok, "{status}");
    assert_eq!(status["counts"]["active"], 0);
    assert_eq!(status["verification"], "unverified_memory");
    assert!(!home.join("nexus-home").join("ledger.jsonl").exists());
}

#[test]
fn session_a_to_session_b_persistence_with_provenance_and_bounded_retrieval() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let root = home.join("mem");
    init_store(home, &root, "alpha");

    // Session A records a decision and a failure.
    let (ok, _, dec, _) = run_memory(
        home,
        &[
            "add",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "alpha",
            "--scope",
            "storage/sqlite",
            "--kind",
            "decision",
            "--content",
            "Prefer BEGIN IMMEDIATE for write transactions",
            "--reason",
            "Avoid SQLITE_BUSY upgrade deadlocks",
            "--source-kind",
            "operator",
            "--source-ref",
            "adr:0001",
            "--session",
            "sess-a",
            "--action-id",
            "act-dec-1",
        ],
    );
    assert!(ok, "{dec}");
    assert_eq!(dec["entry"]["verification"], "unverified_memory");
    assert_eq!(dec["entry"]["sourceKind"], "operator");
    assert_eq!(dec["entry"]["sourceRef"], "adr:0001");
    assert_eq!(dec["entry"]["sessionId"], "sess-a");
    let dec_id = dec["entry"]["id"].as_str().unwrap().to_string();

    let (ok, _, fail, _) = run_memory(
        home,
        &[
            "add",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "alpha",
            "--scope",
            "storage/sqlite",
            "--kind",
            "failure",
            "--content",
            "Deferred transaction failed under concurrent writers",
            "--reason",
            "Locked upgrade contention",
            "--session",
            "sess-a",
        ],
    );
    assert!(ok, "{fail}");

    // Session B (separate CLI process) reads them back.
    let (ok, _, listed, _) = run_memory(
        home,
        &[
            "list",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "alpha",
            "--scope",
            "storage/sqlite",
        ],
    );
    assert!(ok, "{listed}");
    assert_eq!(listed["items"].as_array().unwrap().len(), 2);
    assert_eq!(listed["verification"], "unverified_memory");

    // Search with SQL wildcard characters must treat them literally.
    let (ok, _, searched, _) = run_memory(
        home,
        &[
            "search",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "alpha",
            "--query",
            "BEGIN IMMEDIATE",
        ],
    );
    assert!(ok, "{searched}");
    assert_eq!(searched["items"].as_array().unwrap().len(), 1);
    assert_eq!(searched["items"][0]["id"], dec_id);

    let (ok, _, wildcard, _) = run_memory(
        home,
        &[
            "search",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "alpha",
            "--query",
            "%",
        ],
    );
    assert!(ok, "{wildcard}");
    assert_eq!(wildcard["items"].as_array().unwrap().len(), 0);

    // Bounded retrieval discloses omission & respects max-bytes.
    for i in 0..8 {
        let content = format!("Bounded note {i}: {}", "x".repeat(220));
        let (ok, _, body, _) = run_memory(
            home,
            &[
                "add",
                "--root",
                root.to_str().unwrap(),
                "--project",
                "alpha",
                "--scope",
                "notes",
                "--kind",
                "note",
                "--content",
                &content,
                "--session",
                "sess-b",
            ],
        );
        assert!(ok, "{body}");
    }
    let (ok, _, bounded, _) = run_memory(
        home,
        &[
            "list",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "alpha",
            "--scope",
            "notes",
            "--max-bytes",
            "1024",
            "--limit",
            "20",
        ],
    );
    assert!(ok, "{bounded}");
    let serialized = serde_json::to_string(&bounded).unwrap();
    assert!(
        serialized.len() <= 1024,
        "exceeded budget: {}",
        serialized.len()
    );
    assert_eq!(bounded["truncated"], true);
    assert!(bounded["omitted"].as_u64().unwrap() > 0);
}

#[test]
fn project_a_and_project_b_isolation() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let root_a = home.join("proj-a");
    let root_b = home.join("proj-b");
    init_store(home, &root_a, "proj-a");
    init_store(home, &root_b, "proj-b");

    let (ok, _, a_add, _) = run_memory(
        home,
        &[
            "add",
            "--root",
            root_a.to_str().unwrap(),
            "--project",
            "proj-a",
            "--scope",
            "private",
            "--kind",
            "note",
            "--content",
            "Alpha-only private fact",
        ],
    );
    assert!(ok, "{a_add}");

    // Asking root A with project B fails closed.
    let (ok, _, body, _) = run_memory(
        home,
        &[
            "list",
            "--root",
            root_a.to_str().unwrap(),
            "--project",
            "proj-b",
        ],
    );
    assert!(
        !ok && body["error"]["code"] == "MEMORY_PROJECT_MISMATCH",
        "{body}"
    );

    // Re-init root A with project B fails closed.
    let (ok, _, body, _) = run_memory(
        home,
        &[
            "init",
            "--root",
            root_a.to_str().unwrap(),
            "--project",
            "proj-b",
        ],
    );
    assert!(
        !ok && body["error"]["code"] == "MEMORY_PROJECT_MISMATCH",
        "{body}"
    );

    // Project B never sees Project A's data.
    let (ok, _, b_list, _) = run_memory(
        home,
        &[
            "list",
            "--root",
            root_b.to_str().unwrap(),
            "--project",
            "proj-b",
        ],
    );
    assert!(ok, "{b_list}");
    assert_eq!(b_list["items"].as_array().unwrap().len(), 0);

    // Symlinked root is refused.
    let link_root = home.join("symlink-root");
    std::os::unix::fs::symlink(&root_a, &link_root).unwrap();
    let (ok, _, body, _) = run_memory(
        home,
        &[
            "list",
            "--root",
            link_root.to_str().unwrap(),
            "--project",
            "proj-a",
        ],
    );
    assert!(
        !ok && body["error"]["code"] == "MEMORY_UNSAFE_PATH",
        "{body}"
    );
}

#[test]
fn memory_correction_stale_invalidation_and_history() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let root = home.join("mem");
    init_store(home, &root, "proj-c");

    let (ok, _, created, _) = run_memory(
        home,
        &[
            "add",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-c",
            "--scope",
            "api",
            "--kind",
            "decision",
            "--content",
            "Timeout is 5 seconds",
            "--reason",
            "Initial guess",
        ],
    );
    assert!(ok, "{created}");
    let id = created["entry"]["id"].as_str().unwrap().to_string();

    // Wrong expected-revision must fail.
    let (ok, _, conflict, _) = run_memory(
        home,
        &[
            "correct",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-c",
            "--id",
            &id,
            "--expected-revision",
            "99",
            "--content",
            "Timeout is 15 seconds",
        ],
    );
    assert!(
        !ok && conflict["error"]["code"] == "MEMORY_REVISION_CONFLICT",
        "{conflict}"
    );

    // Correct revision 1 -> 2.
    let (ok, _, corr, _) = run_memory(
        home,
        &[
            "correct",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-c",
            "--id",
            &id,
            "--expected-revision",
            "1",
            "--content",
            "Timeout is 15 seconds",
            "--reason",
            "Measured p99 latency",
            "--action-id",
            "corr-1",
        ],
    );
    assert!(ok, "{corr}");
    assert_eq!(corr["entry"]["revision"], 2);
    assert_eq!(corr["entry"]["content"], "Timeout is 15 seconds");

    // Retrying same action-id returns idempotent result without bumping revision.
    let (ok, _, retry, _) = run_memory(
        home,
        &[
            "correct",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-c",
            "--id",
            &id,
            "--expected-revision",
            "1",
            "--content",
            "Timeout is 15 seconds",
            "--reason",
            "Measured p99 latency",
            "--action-id",
            "corr-1",
        ],
    );
    assert!(ok && retry["idempotent"] == true, "{retry}");
    assert_eq!(retry["entry"]["revision"], 2);

    // Mark decision stale (rev 2 -> 3).
    let (ok, _, stale, _) = run_memory(
        home,
        &[
            "invalidate",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-c",
            "--id",
            &id,
            "--expected-revision",
            "2",
            "--reason",
            "Backend SLA changed",
            "--source-ref",
            "commit:abc123",
        ],
    );
    assert!(ok, "{stale}");
    assert_eq!(stale["entry"]["revision"], 3);
    assert_eq!(stale["entry"]["state"], "stale");
    assert_eq!(stale["entry"]["validity"], "stale");

    // Default get/list/search must NOT treat stale decision as active.
    let (ok, _, g, _) = run_memory(
        home,
        &[
            "get",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-c",
            "--id",
            &id,
        ],
    );
    assert!(!ok && g["error"]["code"] == "MEMORY_NOT_FOUND", "{g}");

    let (ok, _, l, _) = run_memory(
        home,
        &[
            "list",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-c",
        ],
    );
    assert!(ok && l["items"].as_array().unwrap().is_empty(), "{l}");

    let (ok, _, s, _) = run_memory(
        home,
        &[
            "search",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-c",
            "--query",
            "Timeout",
        ],
    );
    assert!(ok && s["items"].as_array().unwrap().is_empty(), "{s}");

    // --include-stale exposes it honestly tagged as stale.
    let (ok, _, gs, _) = run_memory(
        home,
        &[
            "get",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-c",
            "--id",
            &id,
            "--include-stale",
        ],
    );
    assert!(ok, "{gs}");
    assert_eq!(gs["entry"]["validity"], "stale");
    assert_eq!(gs["entry"]["staleReason"], "Backend SLA changed");

    // History preserves revisions 1, 2, 3.
    let (ok, _, hist, _) = run_memory(
        home,
        &[
            "history",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-c",
            "--id",
            &id,
        ],
    );
    assert!(ok, "{hist}");
    assert_eq!(hist["revisions"].as_array().unwrap().len(), 3);
    assert_eq!(hist["revisions"][0]["state"], "superseded");
    assert_eq!(hist["revisions"][1]["state"], "superseded");
    assert_eq!(hist["revisions"][2]["state"], "stale");
}

#[test]
fn explicit_deletion_persists_after_restart_and_scrubs_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let root = home.join("mem");
    init_store(home, &root, "proj-del");

    let needle = "UNIQUE_DELETE_ME_PHRASE_8374";
    let (ok, _, created, _) = run_memory(
        home,
        &[
            "add",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-del",
            "--scope",
            "tmp",
            "--kind",
            "note",
            "--content",
            needle,
            "--reason",
            "Contains UNIQUE_DELETE_REASON_8374",
            "--action-id",
            "del-act-1",
        ],
    );
    assert!(ok, "{created}");
    let id = created["entry"]["id"].as_str().unwrap().to_string();

    // Correct once so multiple revisions exist before forgetting.
    let (ok, _, corr, _) = run_memory(
        home,
        &[
            "correct",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-del",
            "--id",
            &id,
            "--expected-revision",
            "1",
            "--content",
            "UPDATED_DELETE_ME_PHRASE_9911",
        ],
    );
    assert!(ok, "{corr}");

    // Forget entry at revision 2.
    let (ok, _, forgot, _) = run_memory(
        home,
        &[
            "forget",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-del",
            "--id",
            &id,
            "--expected-revision",
            "2",
        ],
    );
    assert!(ok, "{forgot}");
    assert_eq!(forgot["state"], "forgotten");

    // Re-open in fresh CLI process ("after restart"): absent from get/list/search.
    let (ok, _, g, _) = run_memory(
        home,
        &[
            "get",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-del",
            "--id",
            &id,
            "--include-stale",
        ],
    );
    assert!(!ok && g["error"]["code"] == "MEMORY_NOT_FOUND", "{g}");

    let (ok, _, s, _) = run_memory(
        home,
        &[
            "search",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-del",
            "--query",
            "DELETE_ME",
            "--include-stale",
        ],
    );
    assert!(ok && s["items"].as_array().unwrap().is_empty(), "{s}");

    // History and include-forgotten expose tombstone only, never deleted text.
    let (ok, _, hist, _) = run_memory(
        home,
        &[
            "history",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-del",
            "--id",
            &id,
        ],
    );
    assert!(ok, "{hist}");
    let hist_str = hist.to_string();
    assert!(
        !hist_str.contains(needle),
        "leaked original text: {hist_str}"
    );
    assert!(
        !hist_str.contains("UPDATED_DELETE_ME_PHRASE_9911"),
        "{hist_str}"
    );
    assert!(
        !hist_str.contains("UNIQUE_DELETE_REASON_8374"),
        "{hist_str}"
    );

    // Retrying the original add action-id must NOT resurrect the forgotten entry.
    let (ok, _, retry, _) = run_memory(
        home,
        &[
            "add",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-del",
            "--scope",
            "tmp",
            "--kind",
            "note",
            "--content",
            needle,
            "--reason",
            "Contains UNIQUE_DELETE_REASON_8374",
            "--action-id",
            "del-act-1",
        ],
    );
    assert!(ok, "{retry}");
    assert_eq!(retry["idempotent"], true);
    assert_eq!(retry["resurrected"], false);
    assert_eq!(retry["entry"]["state"], "forgotten");
    assert_eq!(retry["entry"]["content"], "[FORGOTTEN]");

    // Raw SQLite database bytes must also be scrubbed after checkpoint + secure_delete.
    let db_bytes = fs::read(root.join("memory.sqlite")).unwrap();
    let db_lossy = String::from_utf8_lossy(&db_bytes);
    assert!(!db_lossy.contains(needle), "raw DB retained forgotten text");
    assert!(!db_lossy.contains("UPDATED_DELETE_ME_PHRASE_9911"));
    assert!(!db_lossy.contains("UNIQUE_DELETE_REASON_8374"));
    let wal_path = root.join("memory.sqlite-wal");
    if wal_path.exists() {
        let wal_bytes = fs::read(&wal_path).unwrap();
        let wal_lossy = String::from_utf8_lossy(&wal_bytes);
        assert!(!wal_lossy.contains(needle), "WAL retained forgotten text");
    }

    // Correcting or forgetting again fails explicitly.
    let (ok, _, c2, _) = run_memory(
        home,
        &[
            "correct",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-del",
            "--id",
            &id,
            "--expected-revision",
            "3",
            "--content",
            "revive",
        ],
    );
    assert!(!ok && c2["error"]["code"] == "MEMORY_FORGOTTEN", "{c2}");
}

#[test]
fn concurrent_writes_and_interrupted_write_integrity() {
    let dir = tempfile::tempdir().unwrap();
    let home = Arc::new(dir.path().to_path_buf());
    let root = Arc::new(home.join("mem"));
    init_store(&home, &root, "proj-conc");

    let mut handles = Vec::new();
    for i in 0..8 {
        let home = Arc::clone(&home);
        let root = Arc::clone(&root);
        handles.push(thread::spawn(move || {
            let content = format!("Concurrent memory entry {i}");
            let action = format!("conc-{i}");
            let (ok, _, body, _) = run_memory(
                &home,
                &[
                    "add",
                    "--root",
                    root.to_str().unwrap(),
                    "--project",
                    "proj-conc",
                    "--scope",
                    "parallel",
                    "--kind",
                    "note",
                    "--content",
                    &content,
                    "--action-id",
                    &action,
                ],
            );
            assert!(ok, "worker {i} failed: {body}");
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    let (ok, _, listed, _) = run_memory(
        &home,
        &[
            "list",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-conc",
            "--scope",
            "parallel",
            "--limit",
            "50",
        ],
    );
    assert!(ok, "{listed}");
    assert_eq!(listed["items"].as_array().unwrap().len(), 8);

    // Simulated interrupted write: uncommitted BEGIN IMMEDIATE transaction dropped.
    {
        let conn = Connection::open(root.join("memory.sqlite")).unwrap();
        let tx = conn.unchecked_transaction().unwrap();
        tx.execute(
            "INSERT INTO memory_entries (id, project_id, scope, kind, state, validity, revision, content, source_kind, created_at, updated_at) \
             VALUES ('mem-aborted', 'proj-conc', 'parallel', 'note', 'active', 'current', 1, 'should-rollback', 'operator', 1, 1)",
            [],
        )
        .unwrap();
        // Drop without commit -> rollback.
    }

    let (ok, _, status, _) = run_memory(
        &home,
        &[
            "status",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-conc",
        ],
    );
    assert!(ok, "{status}");
    assert_eq!(status["counts"]["active"], 8);

    let (ok, _, gone, _) = run_memory(
        &home,
        &[
            "get",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-conc",
            "--id",
            "mem-aborted",
        ],
    );
    assert!(!ok && gone["error"]["code"] == "MEMORY_NOT_FOUND", "{gone}");
}

#[test]
fn database_migration_from_v1_to_v2_preserves_entries() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let root = home.join("v1-mem");
    fs::create_dir_all(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let db_path = root.join("memory.sqlite");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE memory_meta (key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL);
             INSERT INTO memory_meta (key, value) VALUES ('project_id', 'legacy-proj');
             INSERT INTO memory_meta (key, value) VALUES ('schema_version', '1');
             CREATE TABLE memory_entries (
                 id TEXT PRIMARY KEY NOT NULL,
                 project_id TEXT NOT NULL,
                 scope TEXT NOT NULL,
                 kind TEXT NOT NULL,
                 state TEXT NOT NULL,
                 revision INTEGER NOT NULL,
                 content TEXT NOT NULL,
                 reason TEXT,
                 source_kind TEXT NOT NULL,
                 source_ref TEXT,
                 session_id TEXT,
                 created_at INTEGER NOT NULL,
                 updated_at INTEGER NOT NULL
             );
             INSERT INTO memory_entries
                 (id, project_id, scope, kind, state, revision, content, reason, source_kind, source_ref, session_id, created_at, updated_at)
             VALUES
                 ('mem-v1-1', 'legacy-proj', 'legacy', 'decision', 'active', 1, 'Keep v1 decision', 'Historical', 'operator', 'doc:1', 's0', 100, 100);",
        )
        .unwrap();
    }
    fs::set_permissions(&db_path, fs::Permissions::from_mode(0o600)).unwrap();

    // Read-only status reports migrationRequired without mutating schema.
    let (ok, _, status, _) = run_memory(
        home,
        &[
            "status",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "legacy-proj",
        ],
    );
    assert!(ok, "{status}");
    assert_eq!(status["schemaVersion"], 1);
    assert_eq!(status["migrationRequired"], true);

    // Explicit add refuses unmigrated v1 store.
    let (ok, _, add_refused, _) = run_memory(
        home,
        &[
            "add",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "legacy-proj",
            "--scope",
            "legacy",
            "--kind",
            "note",
            "--content",
            "blocked before migrate",
        ],
    );
    assert!(
        !ok && add_refused["error"]["code"] == "MEMORY_MIGRATION_REQUIRED",
        "{add_refused}"
    );

    // Explicit migrate upgrades v1 -> v2 losslessly.
    let (ok, _, mig, _) = run_memory(
        home,
        &[
            "migrate",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "legacy-proj",
        ],
    );
    assert!(ok, "{mig}");
    assert_eq!(mig["fromVersion"], 1);
    assert_eq!(mig["toVersion"], 2);
    assert_eq!(mig["migrated"], true);

    // Original v1 entry is readable and now supports invalidation/correction/history.
    let (ok, _, fetched, _) = run_memory(
        home,
        &[
            "get",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "legacy-proj",
            "--id",
            "mem-v1-1",
        ],
    );
    assert!(ok, "{fetched}");
    assert_eq!(fetched["entry"]["content"], "Keep v1 decision");
    assert_eq!(fetched["entry"]["validity"], "current");

    let (ok, _, inv, _) = run_memory(
        home,
        &[
            "invalidate",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "legacy-proj",
            "--id",
            "mem-v1-1",
            "--expected-revision",
            "1",
            "--reason",
            "Superseded post-migration",
        ],
    );
    assert!(ok && inv["entry"]["validity"] == "stale", "{inv}");
}

#[test]
fn secret_redaction_and_vault_value_scrubbing() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let root = home.join("mem");
    init_store(home, &root, "proj-sec");

    // Seed a synthetic vault secret under NEXUS_HOME/secrets.
    let vault_dir = home.join("nexus-home").join("secrets");
    fs::create_dir_all(&vault_dir).unwrap();
    fs::set_permissions(&vault_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let vault_secret = "SyntheticVaultPassphrase998877";
    let entry_path = vault_dir.join("test-cred.json");
    fs::write(
        &entry_path,
        serde_json::json!({
            "meta": {
                "id": "test-cred",
                "host": "example.com",
                "field": "current-password",
                "created_unix": 1
            },
            "value": vault_secret
        })
        .to_string(),
    )
    .unwrap();
    fs::set_permissions(&entry_path, fs::Permissions::from_mode(0o600)).unwrap();

    let api_key = "sk-synthetic1234567890abcdefghij";
    let gh_tok = "ghp_SyntheticToken1234567890abcd";
    let payload = format!(
        "Config note: key={api_key} token=Bearer {gh_tok} db=https://admin:hunter2@db.example/app vault={vault_secret}"
    );
    let (ok, _, added, stderr) = run_memory(
        home,
        &[
            "add",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-sec",
            "--scope",
            "ops",
            "--kind",
            "note",
            "--content",
            &payload,
            "--reason",
            "password=SuperSecretPassword42",
        ],
    );
    assert!(ok, "{added} {stderr}");
    assert!(added["redactedCount"].as_u64().unwrap() >= 4, "{added}");

    let serialized = format!("{added}{stderr}");
    for secret in [
        api_key,
        gh_tok,
        "hunter2",
        vault_secret,
        "SuperSecretPassword42",
    ] {
        assert!(
            !serialized.contains(secret),
            "secret leaked in CLI output: {secret}"
        );
    }

    let db_bytes = fs::read(root.join("memory.sqlite")).unwrap();
    let db_lossy = String::from_utf8_lossy(&db_bytes);
    for secret in [
        api_key,
        gh_tok,
        "hunter2",
        vault_secret,
        "SuperSecretPassword42",
    ] {
        assert!(
            !db_lossy.contains(secret),
            "secret persisted in SQLite: {secret}"
        );
    }
    assert!(added["entry"]["content"]
        .as_str()
        .unwrap()
        .contains("[REDACTED]"));
}

#[test]
fn scope_and_input_validation_rejects_bad_values() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let root = home.join("mem");
    init_store(home, &root, "proj-val");

    for bad_scope in ["", "../escape", "/abs", "a/../b", "a\\b", "bad scope"] {
        let (ok, _, body, _) = run_memory(
            home,
            &[
                "add",
                "--root",
                root.to_str().unwrap(),
                "--project",
                "proj-val",
                "--scope",
                bad_scope,
                "--kind",
                "note",
                "--content",
                "hello",
            ],
        );
        assert!(
            !ok && body["error"]["code"] == "MEMORY_SCOPE_INVALID",
            "scope {bad_scope:?} should fail: {body}"
        );
    }

    // Bad project id rejected.
    let (ok, _, body, _) = run_memory(
        home,
        &[
            "init",
            "--root",
            home.join("bad-proj").to_str().unwrap(),
            "--project",
            "../other",
        ],
    );
    assert!(
        !ok && body["error"]["code"] == "MEMORY_PROJECT_INVALID",
        "{body}"
    );

    // Bad kind rejected (verified facts are NOT a memory kind).
    let (ok, _, body, _) = run_memory(
        home,
        &[
            "add",
            "--root",
            root.to_str().unwrap(),
            "--project",
            "proj-val",
            "--scope",
            "ok",
            "--kind",
            "verified_fact",
            "--content",
            "cannot forge verification",
        ],
    );
    assert!(
        !ok && body["error"]["code"] == "MEMORY_KIND_INVALID",
        "{body}"
    );
}

#[test]
fn init_refuses_a_folder_that_already_holds_other_files() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let repo = home.join("project");
    fs::create_dir_all(&repo).unwrap();
    fs::write(repo.join("main.rs"), "fn main() {}").unwrap();
    fs::set_permissions(&repo, fs::Permissions::from_mode(0o755)).unwrap();

    let (ok, _, body, _) = run_memory(
        home,
        &["init", "--root", repo.to_str().unwrap(), "--project", "p"],
    );
    assert!(
        !ok && body["error"]["code"] == "MEMORY_ROOT_NOT_EMPTY",
        "{body}"
    );
    assert!(!repo.join(".gitignore").exists());
    let mode = fs::metadata(&repo).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o755);
}
