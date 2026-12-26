use ring::digest::{digest, SHA256};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_nexus"))
}

fn sha256_hex(bytes: &[u8]) -> String {
    digest(&SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn run_nexus(args: &[&str], nexus_home: &Path) -> Output {
    Command::new(bin())
        .args(args)
        .env("NEXUS_HOME", nexus_home)
        .output()
        .expect("spawn nexus")
}

fn make_fixture() -> (TempDir, TempDir, PathBuf, PathBuf, PathBuf) {
    let corpus = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();

    let alpha = corpus.path().join("alpha.md");
    let beta = corpus.path().join("beta.md");
    let big = corpus.path().join("big.md");

    let alpha_text = "\
# Alpha Overview

Alpha describes quarterly latency targets and cache invalidation policy.
See [beta details](beta.md#retention), [external docs](https://example.org/spec),
[missing note](outside.md), [anchor only](#overview),
and ignore `inline [code](beta.md)`, ![img](beta.md), and <!-- [comment](beta.md) -->.

```md
[fenced link](beta.md)
```

## Unrelated Notes

Gardening reminders about watering schedules and soil moisture.
";
    let beta_text = "\
# Beta Retention Policy

Beta defines retention windows, latency budgets, and checksum verification.
Reference back to [alpha overview](alpha.md).

## Beta Archive Table

CONSOLIDATED STATEMENTS OF OPERATIONS
Quarter  Revenue  Latency
Q1       100      12ms
Q2       140      10ms
See accompanying notes to financial statements.
";
    let mut big_text = String::from("# Oversized Latency Report\n\n");
    for i in 0..120 {
        big_text.push_str(&format!(
            "Row {i:03}: latency budget verification record with checksum audit details.\n"
        ));
    }

    fs::write(&alpha, alpha_text).unwrap();
    fs::write(&beta, beta_text).unwrap();
    fs::write(&big, big_text).unwrap();
    (corpus, home, alpha, beta, big)
}

#[test]
fn help_exits_zero_without_side_effects() {
    let home = TempDir::new().unwrap();
    let out = run_nexus(&["context", "--help"], home.path());
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("context pack") || stdout.contains("nexus context"));
    assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);
}

#[test]
fn deterministic_three_runs_and_exact_citations() {
    let (corpus, home, alpha, beta, _big) = make_fixture();
    let root = corpus.path().to_str().unwrap();
    let a = alpha.to_str().unwrap();
    let b = beta.to_str().unwrap();

    let mut outputs = Vec::new();
    for _ in 0..3 {
        let out = run_nexus(
            &[
                "context",
                "pack",
                "--query",
                "latency retention",
                "--root",
                root,
                "--file",
                a,
                "--file",
                b,
                "--budget-bytes",
                "16384",
                "--budget-tokens",
                "6000",
                "--max-spans",
                "8",
            ],
            home.path(),
        );
        assert!(
            out.status.success(),
            "stdout: {} stderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        outputs.push(out.stdout);
    }

    assert_eq!(outputs[0], outputs[1], "run 1 vs run 2 must be identical");
    assert_eq!(outputs[1], outputs[2], "run 2 vs run 3 must be identical");
    assert_eq!(
        fs::read_dir(home.path()).unwrap().count(),
        0,
        "context pack must not write NEXUS_HOME"
    );

    let pack: Value = serde_json::from_slice(&outputs[0]).unwrap();
    assert_eq!(pack["schema"], "nexus.context-pack.v1");
    assert_eq!(pack["role"], "EVIDENCE_NOT_INSTRUCTION");
    assert_eq!(pack["coverage"]["completeness"], "UNKNOWN");
    assert_eq!(pack["coverage"]["not_in_memory"], "UNKNOWN");
    assert_eq!(pack["costs"]["output_tokenizer"], "utf8_bytes_upper_bound");
    assert_eq!(pack["costs"]["reader_model_calls"], 0);
    assert_eq!(pack["costs"]["reader_model_tokens"], 0);
    assert!(outputs[0].len() <= 16384);

    let spans: Vec<&Value> = pack["evidence_groups"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["spans"].as_array().unwrap().iter())
        .collect();
    assert!(!spans.is_empty());

    // Every span must verify byte-for-byte against its source file.
    for span in &spans {
        let file = span["file"].as_str().unwrap();
        let src_bytes = fs::read(corpus.path().join(file)).unwrap();
        let start = span["start_byte"].as_u64().unwrap() as usize;
        let end = span["end_byte"].as_u64().unwrap() as usize;
        let text = span["text"].as_str().unwrap();
        assert_eq!(text.as_bytes(), &src_bytes[start..end]);
        assert_eq!(
            span["sha256"].as_str().unwrap(),
            sha256_hex(&src_bytes[start..end])
        );
        assert_eq!(
            span["source_sha256"].as_str().unwrap(),
            sha256_hex(&src_bytes)
        );
        assert_eq!(span["byte_verified"], true);
        assert_eq!(span["verification"], "BYTE_IDENTITY_ONLY");
        assert_eq!(span["semantic_support"], "READER_MUST_ASSESS");
        assert_eq!(span["role"], "EVIDENCE_NOT_INSTRUCTION");
    }

    // Verify exact Markdown reference filtering on alpha.md overview span.
    let alpha_span = spans
        .iter()
        .find(|s| s["file"] == "alpha.md" && s["section_title"] == "Alpha Overview")
        .expect("alpha overview span must be included");
    let refs = alpha_span["references"].as_array().unwrap();
    let by_dest = |d: &str| refs.iter().find(|r| r["destination"] == d);
    assert_eq!(
        by_dest("beta.md#retention").unwrap()["resolution"],
        "MANIFEST_RESOLVED_UNFETCHED"
    );
    assert_eq!(by_dest("beta.md#retention").unwrap()["address"], "beta.md");
    assert_eq!(
        by_dest("https://example.org/spec").unwrap()["resolution"],
        "EXTERNAL_UNFETCHED"
    );
    assert_eq!(
        by_dest("outside.md").unwrap()["resolution"],
        "UNRESOLVED_OUT_OF_SCOPE"
    );
    assert_eq!(
        by_dest("#overview").unwrap()["resolution"],
        "UNRESOLVED_ANCHOR_ONLY"
    );
    assert_eq!(
        refs.len(),
        4,
        "code/fence/image/comment links must be ignored: {refs:?}"
    );
}

#[test]
fn strict_budget_never_clips_and_records_recoverable_omissions() {
    let (corpus, home, alpha, beta, big) = make_fixture();
    let root = corpus.path().to_str().unwrap();
    let budget_bytes = 3500usize;
    let out = run_nexus(
        &[
            "context",
            "pack",
            "--query",
            "latency budget checksum",
            "--root",
            root,
            "--file",
            alpha.to_str().unwrap(),
            "--file",
            beta.to_str().unwrap(),
            "--file",
            big.to_str().unwrap(),
            "--budget-bytes",
            "3500",
            "--budget-tokens",
            "3500",
            "--max-spans",
            "8",
        ],
        home.path(),
    );
    assert!(
        out.status.success(),
        "stdout: {} stderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let raw = String::from_utf8(out.stdout).unwrap();
    let trimmed = raw.trim_end_matches('\n');
    assert!(
        trimmed.len() <= budget_bytes,
        "output {} exceeded budget {}",
        trimmed.len(),
        budget_bytes
    );

    let pack: Value = serde_json::from_str(trimmed).unwrap();
    assert_eq!(pack["truncated"], true);
    assert!(pack["omission_ledger"]["total"].as_u64().unwrap() >= 1);
    assert!(
        pack["costs"]["reader_visible"]["serialized_bytes"]
            .as_u64()
            .unwrap() as usize
            <= budget_bytes
    );
    assert!(
        pack["costs"]["reader_visible"]["local_tokens_estimate"]
            .as_u64()
            .unwrap()
            <= 3500
    );

    let unresolved = pack["unresolved"].as_array().unwrap();
    assert!(!unresolved.is_empty(), "expected inline omission metadata");
    let first = &unresolved[0];
    assert_eq!(
        first["catalog_identity"]["role"],
        "CATALOG_METADATA_NOT_EVIDENCE"
    );
    let om_file = first["catalog_identity"]["file"].as_str().unwrap();
    let start = first["catalog_identity"]["start_byte"].as_u64().unwrap();
    let end = first["catalog_identity"]["end_byte"].as_u64().unwrap();
    let om_sha = first["catalog_identity"]["source_version"]
        .as_str()
        .unwrap();

    // Recovery command must work via `nexus context open` with exact byte identity.
    let start_s = start.to_string();
    let end_s = end.to_string();
    let full_path = corpus.path().join(om_file);
    let open_out = run_nexus(
        &[
            "context",
            "open",
            "--file",
            full_path.to_str().unwrap(),
            "--start-byte",
            &start_s,
            "--end-byte",
            &end_s,
            "--expect-sha256",
            om_sha,
        ],
        home.path(),
    );
    assert!(
        open_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&open_out.stderr)
    );
    let opened: Value = serde_json::from_slice(&open_out.stdout).unwrap();
    assert_eq!(opened["byte_verified"], true);
    assert_eq!(opened["start_byte"], start);
    assert_eq!(opened["end_byte"], end);
    let expected = fs::read(full_path).unwrap();
    assert_eq!(
        opened["text"].as_str().unwrap().as_bytes(),
        &expected[start as usize..end as usize]
    );
}

#[test]
fn compact_format_is_smaller_and_lossless() {
    let (corpus, home, alpha, beta, _big) = make_fixture();
    let root = corpus.path().to_str().unwrap();
    let full = run_nexus(
        &[
            "context",
            "pack",
            "--query",
            "latency retention alpha beta",
            "--root",
            root,
            "--file",
            alpha.to_str().unwrap(),
            "--file",
            beta.to_str().unwrap(),
            "--budget-bytes",
            "16384",
            "--budget-tokens",
            "6000",
            "--max-spans",
            "8",
            "--format",
            "json",
        ],
        home.path(),
    );
    let compact = run_nexus(
        &[
            "context",
            "pack",
            "--query",
            "latency retention alpha beta",
            "--root",
            root,
            "--file",
            alpha.to_str().unwrap(),
            "--file",
            beta.to_str().unwrap(),
            "--budget-bytes",
            "16384",
            "--budget-tokens",
            "6000",
            "--max-spans",
            "8",
            "--format",
            "compact",
        ],
        home.path(),
    );
    assert!(full.status.success());
    assert!(compact.status.success());
    assert!(
        compact.stdout.len() < full.stdout.len(),
        "compact ({}) should be smaller than json ({})",
        compact.stdout.len(),
        full.stdout.len()
    );

    let full_v: Value = serde_json::from_slice(&full.stdout).unwrap();
    let compact_v: Value = serde_json::from_slice(&compact.stdout).unwrap();
    assert_eq!(compact_v["schema"], "nexus.context-compact.v1");
    assert_eq!(compact_v["pack_schema"], "nexus.context-pack.v1");

    // Reconstruct spans from compact defaults + aliases and assert equality with full spans.
    let defaults = compact_v["span_defaults"].as_object().unwrap();
    let aliases = compact_v["span_aliases"].as_object().unwrap();
    let mut reconstructed = std::collections::BTreeMap::new();
    for row in compact_v["spans"].as_array().unwrap() {
        let mut obj = defaults.clone();
        for (k, v) in row.as_object().unwrap() {
            obj.insert(k.clone(), v.clone());
        }
        for (alias, orig) in aliases {
            if let Some(orig_name) = orig.as_str() {
                if let Some(val) = obj.get(orig_name).cloned() {
                    obj.insert(alias.clone(), val);
                }
            }
        }
        let id = obj["id"].as_str().unwrap().to_string();
        reconstructed.insert(id, Value::Object(obj));
    }
    let full_groups = full_v["evidence_groups"].as_array().unwrap();
    let compact_groups = compact_v["evidence_groups"].as_array().unwrap();
    assert_eq!(full_groups.len(), compact_groups.len());
    for (fg, cg) in full_groups.iter().zip(compact_groups.iter()) {
        assert_eq!(fg["topic"], cg["topic"]);
        let f_spans = fg["spans"].as_array().unwrap();
        let c_ids = cg["span_ids"].as_array().unwrap();
        assert_eq!(f_spans.len(), c_ids.len());
        for (fs, cid) in f_spans.iter().zip(c_ids.iter()) {
            assert_eq!(fs, reconstructed.get(cid.as_str().unwrap()).unwrap());
        }
    }
}

#[test]
fn manifest_pin_mismatch_symlink_escape_and_invalid_args_refused() {
    let (corpus, home, alpha, beta, _big) = make_fixture();
    let outside = TempDir::new().unwrap();
    let secret = outside.path().join("secret.md");
    fs::write(&secret, "# Secret\nsecret token value\n").unwrap();
    let link = corpus.path().join("link.md");
    symlink(&secret, &link).unwrap();

    let root = corpus.path().to_str().unwrap();
    let a = alpha.to_str().unwrap();
    let b = beta.to_str().unwrap();

    // Symlink refused.
    assert_eq!(
        run_nexus(
            &[
                "context",
                "pack",
                "--query",
                "secret",
                "--root",
                root,
                "--file",
                link.to_str().unwrap()
            ],
            home.path()
        )
        .status
        .code(),
        Some(2)
    );
    // Outside root refused.
    assert_eq!(
        run_nexus(
            &[
                "context",
                "pack",
                "--query",
                "secret",
                "--root",
                root,
                "--file",
                secret.to_str().unwrap()
            ],
            home.path()
        )
        .status
        .code(),
        Some(2)
    );
    // Duplicate file refused.
    assert_eq!(
        run_nexus(
            &["context", "pack", "--query", "latency", "--root", root, "--file", a, "--file", a],
            home.path()
        )
        .status
        .code(),
        Some(2)
    );
    // Budget out of bounds refused.
    for (flag, val) in [
        ("--budget-bytes", "1024"),
        ("--budget-bytes", "48001"),
        ("--budget-tokens", "511"),
        ("--budget-tokens", "6001"),
        ("--max-spans", "0"),
        ("--max-spans", "17"),
    ] {
        assert_eq!(
            run_nexus(
                &["context", "pack", "--query", "latency", "--root", root, "--file", a, flag, val],
                home.path()
            )
            .status
            .code(),
            Some(2),
            "{flag} {val} must be refused"
        );
    }
    // Top-level --compact combined with context refused.
    assert_eq!(
        run_nexus(
            &[
                "--compact",
                "context",
                "pack",
                "--query",
                "latency",
                "--root",
                root,
                "--file",
                a
            ],
            home.path()
        )
        .status
        .code(),
        Some(2)
    );
    // Manifest pin mismatch refused.
    let manifest_path = corpus.path().join("manifest.json");
    let bad_manifest = serde_json::json!({
        "source_root": root,
        "allowed_paths": [a, b],
        "pins": {
            a: "0000000000000000000000000000000000000000000000000000000000000000"
        }
    });
    fs::write(&manifest_path, bad_manifest.to_string()).unwrap();
    let res = run_nexus(
        &[
            "context",
            "pack",
            "--query",
            "latency",
            "--manifest",
            manifest_path.to_str().unwrap(),
        ],
        home.path(),
    );
    assert_eq!(res.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&res.stdout).contains("CONTEXT_PIN_MISMATCH"));
    // Unmatched query returns 0 spans and honest UNKNOWN coverage.
    let miss = run_nexus(
        &[
            "context",
            "pack",
            "--query",
            "xylophone quantum",
            "--root",
            root,
            "--file",
            a,
        ],
        home.path(),
    );
    assert!(miss.status.success());
    let miss_v: Value = serde_json::from_slice(&miss.stdout).unwrap();
    assert_eq!(miss_v["coverage"]["returned_spans"], 0);
    assert_eq!(miss_v["coverage"]["completeness"], "UNKNOWN");
    assert_eq!(miss_v["coverage"]["not_in_memory"], "UNKNOWN");
    assert_eq!(
        miss_v["coverage"]["thin_or_unseen_query_terms"],
        serde_json::json!(["quantum", "xylophone"])
    );
}
