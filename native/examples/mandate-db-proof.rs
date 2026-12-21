//! MANDATE-02 crash proof harness (Dot 2026-12-19: owned test
//! DB, crash before and after commit, restart, then retry).
//!
//! Modes:
//! - `issue <db> <mandate-id> <revision>`: issue a mandate, print
//!   the signed mandate as JSON on stdout.
//! - `commit <db> <signed-json> <caller> <payload> [crash=before|after]`:
//!   commit; with a crash point, print `CRASH_POINT_REACHED` and
//!   park so the parent can SIGKILL this process mid-commit.
//!   Prints `RECEIPT <effect-id>` on success or `ERROR <code>`.
//! - `parallel <db> <signed-json> <caller> <n>`: n threads, each
//!   with its own DB connection, commit concurrently; prints the
//!   distinct receipt count.
//! - `bench <db> <n>`: n fresh mandates committed sequentially
//!   (resource revision tracked), prints commit latency p50/p95.
//!
//! Test key only; the DB file is created by the parent harness.

#[path = "../src/mandate.rs"]
#[allow(dead_code)] // proof uses a subset of the mandate API
mod mandate;

use mandate::{action_hash, ActionMandate, CrashPoint, MandateDb, SignedMandate};
use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;
use std::time::Instant;

const KEY: &[u8] = b"test-key-0123456789abcdef";
const NOW: u64 = 1_800_000_000;

fn signed_to_json(s: &SignedMandate) -> String {
    json!({
        "id": s.mandate.id,
        "action_hash": s.mandate.action_hash,
        "revision": s.mandate.revision,
        "expires_unix": s.mandate.expires_unix,
        "audience": s.mandate.audience,
        "signature_hex": s.signature_hex,
    })
    .to_string()
}

fn signed_from_json(text: &str) -> SignedMandate {
    let v: Value = serde_json::from_str(text).expect("signed mandate json");
    SignedMandate {
        mandate: ActionMandate {
            id: v["id"].as_str().unwrap().to_string(),
            action_hash: v["action_hash"].as_str().unwrap().to_string(),
            revision: v["revision"].as_u64().unwrap(),
            expires_unix: v["expires_unix"].as_u64().unwrap(),
            audience: v["audience"].as_str().unwrap().to_string(),
        },
        signature_hex: v["signature_hex"].as_str().unwrap().to_string(),
    }
}

fn open_db(path: &str) -> MandateDb {
    let sync = std::env::var("MANDATE_SYNC").unwrap_or_else(|_| "FULL".to_string());
    MandateDb::open_with_synchronous(Path::new(path), KEY, &sync).unwrap()
}

fn park_at_crash_point(point: CrashPoint) {
    println!("CRASH_POINT_REACHED {point:?}");
    std::io::stdout().flush().ok();
    // Park until the parent SIGKILLs us: a real process death,
    // not a graceful shutdown path.
    loop {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("issue") => {
            let db = open_db(&args[2]);
            let revision: u64 = args[4].parse().unwrap();
            let signed = db
                .issue(ActionMandate {
                    id: args[3].clone(),
                    action_hash: action_hash(&json!({"op": "delete", "id": 42})),
                    revision,
                    expires_unix: NOW + 300,
                    audience: "nexus-owned".into(),
                })
                .unwrap();
            println!("{}", signed_to_json(&signed));
        }
        Some("commit") => {
            let db = open_db(&args[2]);
            let signed = signed_from_json(&args[3]);
            let crash = match args.get(6).map(String::as_str) {
                Some("crash=before") => CrashPoint::BeforeCommit,
                Some("crash=after") => CrashPoint::AfterCommit,
                _ => CrashPoint::None,
            };
            let result = db.commit_with_crash(
                &signed,
                &args[4],
                &signed.mandate.action_hash.clone(),
                signed.mandate.revision,
                NOW,
                &args[5],
                crash,
                &mut park_at_crash_point,
            );
            match result {
                Ok(receipt) => println!("RECEIPT {}", receipt.effect_id),
                Err(e) => println!("ERROR {}", e.code()),
            }
        }
        Some("parallel") => {
            let signed = signed_from_json(&args[3]);
            let n: usize = args[5].parse().unwrap();
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(n));
            let mut handles = Vec::new();
            for _ in 0..n {
                let db_path = args[2].clone();
                let signed = signed.clone();
                let caller = args[4].clone();
                let barrier = std::sync::Arc::clone(&barrier);
                handles.push(std::thread::spawn(move || {
                    let db = open_db(&db_path);
                    barrier.wait();
                    db.commit(
                        &signed,
                        &caller,
                        &signed.mandate.action_hash.clone(),
                        signed.mandate.revision,
                        NOW,
                        "deleted-42",
                    )
                    .map(|r| r.effect_id)
                    .map_err(|e| e.code().to_string())
                }));
            }
            let mut receipts: Vec<String> = Vec::new();
            let mut errors: Vec<String> = Vec::new();
            for h in handles {
                match h.join().unwrap() {
                    Ok(effect_id) => receipts.push(effect_id),
                    Err(code) => errors.push(code),
                }
            }
            receipts.sort();
            receipts.dedup();
            println!(
                "PARALLEL receipts={} distinct={} errors={}",
                receipts.len(),
                receipts.len(),
                errors.len()
            );
            for r in &receipts {
                println!("RECEIPT {r}");
            }
            for e in &errors {
                println!("ERROR {e}");
            }
        }
        Some("bench") => {
            let db = open_db(&args[2]);
            let n: u64 = args[3].parse().unwrap();
            let mut durations_ms: Vec<f64> = Vec::with_capacity(n as usize);
            for i in 0..n {
                let signed = db
                    .issue(ActionMandate {
                        id: format!("bench-{i}"),
                        action_hash: action_hash(&json!({"op": "set", "n": i})),
                        revision: i,
                        expires_unix: NOW + 300,
                        audience: "nexus-owned".into(),
                    })
                    .unwrap();
                let t0 = Instant::now();
                db.commit(
                    &signed,
                    "nexus-owned",
                    &signed.mandate.action_hash.clone(),
                    i,
                    NOW,
                    "bench-value",
                )
                .unwrap();
                durations_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            }
            durations_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let p50 = durations_ms[(n as usize) / 2];
            let p95 = durations_ms[((n as usize) * 95) / 100];
            println!(
                "{}",
                json!({"n": n, "db_commit_p50_ms": p50, "db_commit_p95_ms": p95,
                       "journal_mode": "WAL", "synchronous": std::env::var("MANDATE_SYNC").unwrap_or_else(|_| "FULL".to_string())})
            );
        }
        _ => {
            eprintln!("usage: mandate-db-proof issue|commit|parallel|bench ...");
            std::process::exit(2);
        }
    }
}
