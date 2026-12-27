//! Real-binary CLI tests for the opt-in read-only research ledger visualizer.
//!
//! Spawns the actual `nexus` binary against isolated `NEXUS_HOME` directories.
//! Covers:
//! - opt-in `nexus ledger visualize --format json|markdown|mermaid|html`
//! - strict CLI argument validation (missing format, bad format, dup flag,
//!   unknown flag, out-of-range budget/bounds, trailing positional)
//! - read-only guarantee (does not create/modify files on disk, incl. empty home)
//! - deterministic byte-for-byte output across repeated runs for all 4 formats
//! - malformed text, XSS/HTML injection, Mermaid directive injection, Markdown
//!   link injection, control chars, bidi overrides, and Unicode safety
//! - no `<script>`, no external services, no active links (`href=`, `src=`)
//! - safe generated IDs in Mermaid and HTML
//! - all required sections: task/agent ownership, evidence & corroboration,
//!   disputes & resolutions, missing evidence, document coverage, iteration
//!   history & readiness, explicit omissions
//! - large graph bounding & byte-budget enforcement with explicit omissions
//! - default CLI surfaces (`ledger digest`) unaffected
//! - tampered ledger fails closed

use ring::hmac::{self, Key, HMAC_SHA256};
use serde::Serialize;
use serde_json::Value;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const H1: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const H2: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const H3: &str = "3333333333333333333333333333333333333333333333333333333333333333";
const H4: &str = "4444444444444444444444444444444444444444444444444444444444444444";

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempHome {
    dir: PathBuf,
}

impl TempHome {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "nexus-viz-test-{label}-{}-{nanos}-{n}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        Self { dir }
    }

    fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn nexus(home: &Path, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexus"));
    cmd.args(args)
        .env("NEXUS_HOME", home)
        .env("HOME", home)
        .env("NO_COLOR", "1");
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        cmd.uid(65_534).gid(65_534);
    }
    cmd.output().expect("run nexus binary")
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

fn hmac_hex(key: &[u8], prev_hex: &str, canonical: &[u8]) -> String {
    let prev = from_hex(prev_hex);
    let mut msg = Vec::with_capacity(prev.len() + canonical.len());
    msg.extend_from_slice(&prev);
    msg.extend_from_slice(canonical);
    to_hex(hmac::sign(&Key::new(HMAC_SHA256, key), &msg).as_ref())
}

fn sha256_hex(data: &[u8]) -> String {
    to_hex(ring::digest::digest(&ring::digest::SHA256, data).as_ref())
}

fn write_private(path: &Path, content: &str) {
    let mut f = fs::File::create(path).unwrap();
    f.write_all(content.as_bytes()).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    if unsafe { libc::geteuid() } == 0 {
        let c_path = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        unsafe { libc::chown(c_path.as_ptr(), 65_534, 65_534) };
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct FxExtract {
    hash: String,
    url: String,
    ts: u64,
    bytes: usize,
    truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    prev: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mac: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct FxSection {
    id: String,
    title: String,
}

#[derive(Clone, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum FxCoverage {
    #[serde(rename_all = "camelCase")]
    Register {
        doc_id: String,
        canonical_key: String,
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        source_url: Option<String>,
        revision: u64,
        content_hash: String,
        text_bytes: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        char_count: Option<usize>,
        empty: bool,
        required: bool,
        sections: Vec<FxSection>,
    },
    #[serde(rename_all = "camelCase")]
    MarkRead {
        doc_id: String,
        revision: u64,
        section_ids: Vec<String>,
        mark_all: bool,
    },
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct FxSignal {
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    severity: Option<String>,
    status: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    fact_refs: Vec<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    source_refs: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dedup_key: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct FxSnapshot {
    ledger_head_seq: u64,
    facts_total: usize,
    corroborated: usize,
    disputed: usize,
    resolved_disputes: usize,
    unverified: usize,
    unconfirmed: usize,
    active_claims: usize,
    docs_fully_read: usize,
    docs_verified: usize,
    signals_resolved: usize,
    signals_expired: usize,
    blocker_count: usize,
    open_questions_count: usize,
    converged: bool,
    snapshot_hash: String,
}

#[derive(Clone, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum FxIteration {
    #[serde(rename_all = "camelCase")]
    Open {
        iteration_id: String,
        iteration: u64,
        max_iterations: u64,
        budget_units: u64,
        max_no_progress: u64,
        budget_spend: u64,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        added_questions: Vec<String>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        carried_signal_seqs: Vec<u64>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        critical_signal_seqs: Vec<u64>,
        prior_snapshot: FxSnapshot,
    },
    #[serde(rename_all = "camelCase")]
    Assign {
        iteration_id: String,
        iteration: u64,
        scope_key: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        question: Option<String>,
        budget_reserve: u64,
    },
}

/// Exact field order matching `native/src/ledger.rs::Note` for STATE-AUTH-01 MACs.
#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct FxNote {
    seq: u64,
    ts: u64,
    kind: String,
    agent: String,
    scope: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    citation_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    extract_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lease_expiry: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_seq: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dispute_seq: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    corroboration_seq: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    signal: Option<FxSignal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    coverage: Option<FxCoverage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    iteration: Option<FxIteration>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prev: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mac: Option<String>,
}

fn seed_authenticated_state(home: &Path, extracts: Vec<FxExtract>, notes: Vec<FxNote>) {
    let key = vec![0x42u8; 32];
    write_private(&home.join("state.key"), &format!("{}\n", to_hex(&key)));

    let mut ext_lines = String::new();
    let mut prev_e = to_hex(
        hmac::sign(
            &Key::new(HMAC_SHA256, &key),
            b"nexus-state-genesis-v1:extracts",
        )
        .as_ref(),
    );
    for mut rec in extracts {
        rec.prev = Some(prev_e.clone());
        rec.mac = None;
        let canon = serde_json::to_vec(&rec).unwrap();
        let mac = hmac_hex(&key, &prev_e, &canon);
        prev_e = mac.clone();
        rec.mac = Some(mac);
        ext_lines.push_str(&serde_json::to_string(&rec).unwrap());
        ext_lines.push('\n');
    }
    write_private(&home.join("extracts.jsonl"), &ext_lines);

    let mut note_lines = String::new();
    let mut prev_n = to_hex(
        hmac::sign(
            &Key::new(HMAC_SHA256, &key),
            b"nexus-state-genesis-v1:ledger",
        )
        .as_ref(),
    );
    for mut note in notes {
        note.prev = Some(prev_n.clone());
        note.mac = None;
        let canon = serde_json::to_vec(&note).unwrap();
        let mac = hmac_hex(&key, &prev_n, &canon);
        prev_n = mac.clone();
        note.mac = Some(mac);
        note_lines.push_str(&serde_json::to_string(&note).unwrap());
        note_lines.push('\n');
    }
    write_private(&home.join("ledger.jsonl"), &note_lines);
}

fn dir_snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut entries = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if p.is_dir() {
                for (sub, data) in dir_snapshot(&p) {
                    entries.push((format!("{name}/{sub}"), data));
                }
            } else if let Ok(data) = fs::read(&p) {
                entries.push((name, data));
            }
        }
    }
    entries.sort();
    entries
}

fn ext(hash: &str, url: &str, ts: u64, bytes: usize) -> FxExtract {
    FxExtract {
        hash: hash.to_string(),
        url: url.to_string(),
        ts,
        bytes,
        truncated: false,
        prev: None,
        mac: None,
    }
}

fn rich_research_fixture() -> (Vec<FxExtract>, Vec<FxNote>) {
    let future_expiry = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    let doc_text = "# Main\n\n## Alpha\nBody\n\n## Beta\nMore";
    let doc_hash = sha256_hex(doc_text.as_bytes());
    let extracts = vec![
        ext(H1, "https://alpha.example/report", 100, 120),
        ext(H2, "https://beta.example/verify", 101, 130),
        ext(H3, "https://gamma.example/audit", 102, 140),
        ext(&doc_hash, "https://docs.example/spec", 103, doc_text.len()),
    ];
    let doc_id = "doc_0123456789abcdef";
    let sec_a = "sec_aaaaaaaaaaaa";
    let sec_b = "sec_bbbbbbbbbbbb";
    let notes = vec![
        FxNote {
            seq: 1,
            ts: 110,
            kind: "CLAIM".into(),
            agent: "alice".into(),
            scope: "https://alpha.example/task".into(),
            lease_expiry: Some(future_expiry),
            ..Default::default()
        },
        FxNote {
            seq: 2,
            ts: 111,
            kind: "FACT".into(),
            agent: "alice".into(),
            scope: "https://alpha.example/report".into(),
            text: Some("Latency p99 is 42ms 日本語 👩‍🔬 <script>alert(1)</script> %%{init:{\"x\":1}}%% [bad](https://evil.example)".into()),
            citation_url: Some("https://alpha.example/report".into()),
            extract_hash: Some(H1.into()),
            ..Default::default()
        },
        FxNote {
            seq: 3,
            ts: 112,
            kind: "CORROBORATE".into(),
            agent: "bob".into(),
            scope: "https://alpha.example/report".into(),
            target_seq: Some(2),
            citation_url: Some("https://beta.example/verify".into()),
            extract_hash: Some(H2.into()),
            ..Default::default()
        },
        FxNote {
            seq: 4,
            ts: 113,
            kind: "FACT".into(),
            agent: "bob".into(),
            scope: "https://beta.example/verify".into(),
            text: Some("Throughput is 10k rps".into()),
            citation_url: Some("https://beta.example/verify".into()),
            extract_hash: Some(H2.into()),
            ..Default::default()
        },
        FxNote {
            seq: 5,
            ts: 114,
            kind: "DISPUTE".into(),
            agent: "carol".into(),
            scope: "https://beta.example/verify".into(),
            target_seq: Some(4),
            text: Some("Measured 8k rps \u{202e}spoof\u{202c} \x07end`click evil \"x\"".into()),
            ..Default::default()
        },
        FxNote {
            seq: 6,
            ts: 115,
            kind: "FACT".into(),
            agent: "carol".into(),
            scope: "https://missing.example/claim".into(),
            text: Some("Unbound finding परीक्षा اختبار".into()),
            citation_url: Some("https://missing.example/claim".into()),
            extract_hash: Some(H4.into()),
            ..Default::default()
        },
        FxNote {
            seq: 7,
            ts: 116,
            kind: "DOC_REGISTER".into(),
            agent: "alice".into(),
            scope: "https://docs.example/spec".into(),
            coverage: Some(FxCoverage::Register {
                doc_id: doc_id.into(),
                canonical_key: "https://docs.example/spec".into(),
                name: "Spec <b>Doc</b> 日本語".into(),
                source_url: Some("https://docs.example/spec".into()),
                revision: 1,
                content_hash: doc_hash,
                text_bytes: doc_text.len(),
                char_count: Some(doc_text.chars().count()),
                empty: false,
                required: true,
                sections: vec![
                    FxSection { id: sec_a.into(), title: "Alpha".into() },
                    FxSection { id: sec_b.into(), title: "Beta".into() },
                ],
            }),
            ..Default::default()
        },
        FxNote {
            seq: 8,
            ts: 117,
            kind: "DOC_READ".into(),
            agent: "alice".into(),
            scope: "https://docs.example/spec".into(),
            coverage: Some(FxCoverage::MarkRead {
                doc_id: doc_id.into(),
                revision: 1,
                section_ids: vec![sec_a.into()],
                mark_all: false,
            }),
            ..Default::default()
        },
        FxNote {
            seq: 9,
            ts: 118,
            kind: "SIGNAL".into(),
            agent: "carol".into(),
            scope: "https://alpha.example/report".into(),
            text: Some("Need primary benchmark archive <img src=x onerror=alert(1)>".into()),
            signal: Some(FxSignal {
                kind: Some("MISSING_EVIDENCE".into()),
                severity: Some("HIGH".into()),
                status: "OPEN".into(),
                fact_refs: vec![2],
                source_refs: vec!["https://alpha.example/report".into()],
                dedup_key: Some("dk_miss_1".into()),
            }),
            ..Default::default()
        },
        FxNote {
            seq: 10,
            ts: 119,
            kind: "FACT".into(),
            agent: "alice".into(),
            scope: "https://alpha.example/cost".into(),
            text: Some("Cost delta is -12%".into()),
            citation_url: Some("https://alpha.example/report".into()),
            extract_hash: Some(H1.into()),
            ..Default::default()
        },
        FxNote {
            seq: 11,
            ts: 120,
            kind: "DISPUTE".into(),
            agent: "carol".into(),
            scope: "https://alpha.example/cost".into(),
            target_seq: Some(10),
            text: Some("Re-check baseline".into()),
            ..Default::default()
        },
        FxNote {
            seq: 12,
            ts: 121,
            kind: "CORROBORATE".into(),
            agent: "bob".into(),
            scope: "https://alpha.example/cost".into(),
            target_seq: Some(10),
            citation_url: Some("https://beta.example/verify".into()),
            extract_hash: Some(H2.into()),
            ..Default::default()
        },
        FxNote {
            seq: 13,
            ts: 122,
            kind: "RESOLVE_DISPUTE".into(),
            agent: "dave".into(),
            scope: "https://alpha.example/cost".into(),
            target_seq: Some(10),
            dispute_seq: Some(11),
            corroboration_seq: Some(12),
            text: Some("Confirmed via audit extract".into()),
            citation_url: Some("https://gamma.example/audit".into()),
            extract_hash: Some(H3.into()),
            ..Default::default()
        },
        FxNote {
            seq: 14,
            ts: 123,
            kind: "ITERATION".into(),
            agent: "alice".into(),
            scope: "iteration:control".into(),
            text: Some("Initial triage".into()),
            iteration: Some(FxIteration::Open {
                iteration_id: "iter-1".into(),
                iteration: 1,
                max_iterations: 6,
                budget_units: 500,
                max_no_progress: 2,
                budget_spend: 0,
                added_questions: vec!["Verify tail latency under load?".into()],
                carried_signal_seqs: vec![9],
                critical_signal_seqs: Vec::new(),
                prior_snapshot: FxSnapshot {
                    ledger_head_seq: 13,
                    facts_total: 4,
                    corroborated: 2,
                    disputed: 1,
                    resolved_disputes: 1,
                    unverified: 1,
                    unconfirmed: 0,
                    active_claims: 1,
                    docs_fully_read: 0,
                    docs_verified: 1,
                    signals_resolved: 0,
                    signals_expired: 0,
                    blocker_count: 6,
                    open_questions_count: 0,
                    converged: false,
                    snapshot_hash: "0123456789abcdef".into(),
                },
            }),
            ..Default::default()
        },
        FxNote {
            seq: 15,
            ts: 124,
            kind: "ITERATION".into(),
            agent: "bob".into(),
            scope: "iteration:control".into(),
            iteration: Some(FxIteration::Assign {
                iteration_id: "iter-1".into(),
                iteration: 1,
                scope_key: "https://beta.example/load".into(),
                question: Some("Verify tail latency under load?".into()),
                budget_reserve: 50,
            }),
            ..Default::default()
        },
    ];
    (extracts, notes)
}

#[test]
fn all_four_formats_x3_deterministic_safe_and_complete() {
    let home = TempHome::new("all-formats");
    let (extracts, notes) = rich_research_fixture();
    seed_authenticated_state(home.path(), extracts, notes);
    let before = dir_snapshot(home.path());

    for fmt in ["json", "markdown", "mermaid", "html"] {
        let mut outputs = Vec::new();
        for run in 0..3 {
            let out = nexus(home.path(), &["ledger", "visualize", "--format", fmt]);
            assert!(
                out.status.success(),
                "format {fmt} run {run} failed: stdout={} stderr={}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            outputs.push(out.stdout);
        }
        assert_eq!(outputs[0], outputs[1], "{fmt} run 1 != run 2");
        assert_eq!(outputs[1], outputs[2], "{fmt} run 2 != run 3");

        let text = String::from_utf8(outputs[0].clone()).expect("valid utf8 output");
        assert!(!text.is_empty(), "{fmt} output empty");
        assert!(text.len() <= 32 * 1024, "{fmt} exceeded default budget");

        match fmt {
            "json" => {
                let v: Value = serde_json::from_str(&text).expect("valid JSON");
                assert_eq!(v["schemaVersion"], 1);
                assert_eq!(v["readiness"]["ready"], false);
                assert_eq!(v["readiness"]["converged"], false);
                assert!(v["readiness"]["blockerCount"].as_u64().unwrap() > 0);
                assert_eq!(v["ownership"]["activeClaims"].as_array().unwrap().len(), 1);
                assert_eq!(v["ownership"]["assignments"].as_array().unwrap().len(), 1);
                assert_eq!(v["facts"].as_array().unwrap().len(), 4);
                assert_eq!(v["corroborations"].as_array().unwrap().len(), 2);
                assert_eq!(v["disputes"].as_array().unwrap().len(), 1);
                assert_eq!(v["resolvedDisputes"].as_array().unwrap().len(), 1);
                assert!(v["missingEvidence"].as_array().unwrap().len() >= 2);
                assert_eq!(v["coverage"]["documents"].as_array().unwrap().len(), 1);
                assert_eq!(v["iterations"]["iteration"], 1);
                assert!(v["omissions"].is_object());
                assert_eq!(v["truncated"], false);
                assert!(text.contains("日本語"));
                assert!(text.contains("👩‍🔬"));
                assert!(text.contains("परीक्षा"));
                assert!(text.contains("اختبار"));
                assert!(!text.contains('\x07'));
                assert!(!text.contains('\u{202e}'));
                assert!(!text.contains('\u{202c}'));
            }
            "markdown" => {
                assert!(text.contains("Readiness"));
                assert!(text.contains("Ownership"));
                assert!(text.contains("Disputes"));
                assert!(text.contains("Missing Evidence"));
                assert!(text.contains("Document Coverage"));
                assert!(text.contains("Iterations"));
                assert!(text.contains("Omissions"));
                assert!(text.contains("日本語"));
                assert!(text.contains("Spec"));
                assert!(!text.contains("<script>"));
                assert!(!text.contains("<img "));
                assert!(!text.contains("[bad](https://evil.example)"));
                assert!(!text.contains('\x07'));
                assert!(!text.contains('\u{202e}'));
            }
            "mermaid" => {
                assert!(text.starts_with("flowchart TD\n"));
                assert!(!text.contains("click "));
                assert!(!text.contains("href"));
                assert!(!text.contains("%%{init"));
                assert!(!text.contains("<script>"));
                assert!(!text.contains("<img "));
                assert!(!text.contains('\x07'));
                assert!(!text.contains('\u{202e}'));
                assert!(text.contains("fact_2"));
                assert!(text.contains("fact_4"));
                assert!(text.contains("doc_"));
                assert!(text.contains("sig_9"));
                assert!(text.contains("corroborates"));
                assert!(text.contains("disputes"));
                assert!(text.contains("Omissions"));
                for line in text.lines() {
                    let trimmed = line.trim();
                    if let Some((left, _)) = trimmed.split_once('[') {
                        if !trimmed.starts_with("%%") {
                            assert!(
                                left.chars().all(|c| c.is_ascii_lowercase()
                                    || c.is_ascii_digit()
                                    || c == '_'),
                                "unsafe mermaid node id in line: {line}"
                            );
                        }
                    }
                }
            }
            "html" => {
                let lower = text.to_ascii_lowercase();
                assert!(lower.starts_with("<!doctype html>"));
                assert!(lower.contains("content-security-policy"));
                assert!(!lower.contains("<script"));
                assert!(!lower.contains("</script"));
                assert!(!lower.contains("<link "));
                assert!(!lower.contains("<a "));
                assert!(!lower.contains("<img "));
                assert!(!lower.contains("<iframe"));
                assert!(!lower.contains("<object"));
                assert!(!lower.contains("<embed"));
                assert!(!lower.contains("javascript:"));
                assert!(!lower.contains("@import"));
                assert!(!lower.contains("url("));
                // Verify no actual HTML tag carries active link/resource/handler attributes.
                let mut rest = lower.as_str();
                while let Some(start) = rest.find('<') {
                    let after = &rest[start + 1..];
                    let Some(end) = after.find('>') else {
                        panic!("unclosed HTML tag");
                    };
                    let tag = &after[..end];
                    assert!(!tag.contains("href="), "active href in tag: <{tag}>");
                    assert!(!tag.contains("src="), "active src in tag: <{tag}>");
                    assert!(!tag.contains("onerror="), "handler in tag: <{tag}>");
                    assert!(!tag.contains("onload="), "handler in tag: <{tag}>");
                    assert!(!tag.contains("onclick="), "handler in tag: <{tag}>");
                    rest = &after[end + 1..];
                }
                assert!(text.contains("&lt;script&gt;"));
                assert!(text.contains("&lt;img src=x onerror=alert(1)&gt;"));
                assert!(text.contains("Readiness"));
                assert!(text.contains("Ownership"));
                assert!(text.contains("Disputes"));
                assert!(text.contains("Missing Evidence"));
                assert!(text.contains("Document Coverage"));
                assert!(text.contains("Iterations"));
                assert!(text.contains("Omissions"));
                assert!(text.contains("日本語"));
                assert!(!text.contains('\x07'));
                assert!(!text.contains('\u{202e}'));
            }
            _ => unreachable!(),
        }
    }

    assert_eq!(dir_snapshot(home.path()), before);
}

#[test]
fn large_graph_is_bounded_with_explicit_omissions_and_budget() {
    let home = TempHome::new("large");
    let extracts = vec![
        ext(H1, "https://src-a.example/p", 10, 50),
        ext(H2, "https://src-b.example/p", 11, 50),
    ];
    let mut notes = Vec::new();
    let mut seq = 1u64;
    for i in 0..80u64 {
        let agent = format!("worker-{}", i % 10);
        let scope = format!("https://src-a.example/item/{i}");
        notes.push(FxNote {
            seq,
            ts: 100 + i,
            kind: "FACT".into(),
            agent,
            scope: scope.clone(),
            text: Some(format!(
                "Finding #{i}: measured metric value {} Ω≈ç√",
                i * 7
            )),
            citation_url: Some("https://src-a.example/p".into()),
            extract_hash: Some(H1.into()),
            ..Default::default()
        });
        let fseq = seq;
        seq += 1;
        if i % 3 == 0 {
            notes.push(FxNote {
                seq,
                ts: 200 + i,
                kind: "CORROBORATE".into(),
                agent: format!("checker-{}", i % 5),
                scope: scope.clone(),
                target_seq: Some(fseq),
                citation_url: Some("https://src-b.example/p".into()),
                extract_hash: Some(H2.into()),
                ..Default::default()
            });
            seq += 1;
        }
        if i % 11 == 0 {
            notes.push(FxNote {
                seq,
                ts: 300 + i,
                kind: "DISPUTE".into(),
                agent: "auditor".into(),
                scope,
                target_seq: Some(fseq),
                text: Some(format!("Conflict on finding #{i}")),
                ..Default::default()
            });
            seq += 1;
        }
    }
    seed_authenticated_state(home.path(), extracts, notes);

    for fmt in ["json", "markdown", "mermaid", "html"] {
        let budget = if fmt == "html" { 4096 } else { 2048 };
        let out = nexus(
            home.path(),
            &[
                "ledger",
                "visualize",
                "--format",
                fmt,
                "--budget-bytes",
                &budget.to_string(),
                "--max-nodes",
                "15",
                "--max-edges",
                "12",
                "--max-items",
                "10",
            ],
        );
        assert!(
            out.status.success(),
            "large {fmt} failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.stdout.len() <= budget,
            "{fmt} len {} > budget {budget}",
            out.stdout.len()
        );
        let text = String::from_utf8(out.stdout).expect("valid utf8");
        if fmt == "json" {
            let v: Value = serde_json::from_str(&text).expect("valid bounded JSON");
            assert_eq!(v["truncated"], true);
            assert!(v["omissions"]["facts"].as_u64().unwrap() > 0);
        } else {
            assert!(
                text.to_ascii_lowercase().contains("omission")
                    || text.to_ascii_lowercase().contains("omitted"),
                "{fmt} missing explicit omissions: {text}"
            );
        }
    }
}

#[test]
fn strict_args_empty_home_tamper_and_default_surfaces_unaffected() {
    let empty = TempHome::new("empty");
    let out = nexus(empty.path(), &["ledger", "visualize", "--format", "json"]);
    assert!(out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["readiness"]["ready"], false);
    assert_eq!(v["counts"]["facts"], 0);
    assert!(dir_snapshot(empty.path()).is_empty());

    for bad in [
        &["ledger", "visualize"][..],
        &["ledger", "visualize", "--format", "svg"][..],
        &["ledger", "visualize", "--format", "json", "--bogus", "1"][..],
        &["ledger", "visualize", "--format", "json", "extra"][..],
        &[
            "ledger",
            "visualize",
            "--format",
            "json",
            "--budget-bytes",
            "10",
        ][..],
        &[
            "ledger",
            "visualize",
            "--format",
            "json",
            "--max-nodes",
            "0",
        ][..],
        &[
            "ledger",
            "visualize",
            "--format",
            "json",
            "--format",
            "html",
        ][..],
        &[
            "ledger",
            "visualize",
            "--format",
            "mermaid",
            "--direction",
            "BT",
        ][..],
    ] {
        let r = nexus(empty.path(), bad);
        assert_eq!(r.status.code(), Some(2), "expected rc=2 for {bad:?}");
        let err: Value = serde_json::from_slice(&r.stdout).unwrap();
        assert_eq!(err["ok"], false);
        assert_eq!(err["error"]["code"], "LEDGER_INVALID");
    }

    let d = nexus(empty.path(), &["ledger", "digest"]);
    assert!(d.status.success());
    let dv: Value = serde_json::from_slice(&d.stdout).unwrap();
    assert_eq!(dv["op"], "ledger-digest");
    assert!(dv["result"].get("convergence").is_none());
    assert!(dv["result"].get("visualization").is_none());

    let tampered = TempHome::new("tampered");
    let (extracts, notes) = rich_research_fixture();
    seed_authenticated_state(tampered.path(), extracts, notes);
    let lp = tampered.path().join("ledger.jsonl");
    let raw = fs::read_to_string(&lp).unwrap();
    fs::write(&lp, raw.replace("Throughput is 10k rps", "TAMPERED TEXT")).unwrap();
    let t = nexus(
        tampered.path(),
        &["ledger", "visualize", "--format", "json"],
    );
    assert_eq!(t.status.code(), Some(2));
    let tv: Value = serde_json::from_slice(&t.stdout).unwrap();
    assert_eq!(tv["error"]["code"], "LEDGER_CORRUPT");
}
