//! OUTBOX-01 crash proof harness: dispatcher + resolver over
//! the transactional outbox, against the synthetic receiver
//! (`outbox-receiver.rs`).
//!
//! Modes:
//! - `enqueue <db> <mandate-id> <payload>`: issue a mandate at
//!   the live resource revision and commit it with the outbox
//!   row in one transaction. Prints `ENQUEUED <id> <fingerprint>`.
//! - `dispatch <db> <addr> [fault=before-send|after-dispatch|
//!   after-send|after-mark]`: dispatch PENDING rows; with a
//!   fault, print `CRASH_POINT_REACHED <point>` and park so the
//!   parent can SIGKILL the dispatcher mid-flight.
//! - `resolve <db> <addr> [grace=off|on]`: settle DISPATCHED
//!   rows by receiver capability (the restart path).
//!
//! Prints one `ROW <mandate-id> <outcome>` line per row.
//! Test key only; DB files are created by the parent harness.

#[path = "../src/mandate.rs"]
#[allow(dead_code)] // proof uses a subset of the mandate API
mod mandate;
#[path = "../src/outbox.rs"]
#[allow(dead_code)] // proof uses a subset of the outbox API
mod outbox;

use mandate::{action_hash, ActionMandate, MandateDb};
use outbox::{DispatchFault, OutboxDb, ProbeGrace, RowOutcome, TcpReceiver};
use serde_json::json;
use std::io::Write;
use std::path::Path;

const KEY: &[u8] = b"test-key-0123456789abcdef";
const NOW: u64 = 1_800_000_000;
const CALLER: &str = "nexus-owned";

fn park_at_fault(fault: DispatchFault) {
    println!("CRASH_POINT_REACHED {fault:?}");
    std::io::stdout().flush().ok();
    // Park until the parent SIGKILLs us: a real process death,
    // not a graceful shutdown path.
    loop {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}

fn outcome_name(outcome: &RowOutcome) -> String {
    match outcome {
        RowOutcome::Sent(receipt) => format!("SENT {receipt}"),
        RowOutcome::Unknown => "UNKNOWN".to_string(),
        RowOutcome::Uncertain => "UNCERTAIN".to_string(),
        RowOutcome::Deferred => "DEFERRED".to_string(),
        RowOutcome::StillDispatched => "STILL_DISPATCHED".to_string(),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("enqueue") => {
            let db_path = Path::new(&args[2]);
            let mandate_db = MandateDb::open(db_path, KEY).unwrap();
            let outbox = OutboxDb::open(db_path).unwrap();
            let (revision, _) = mandate_db.resource_state().unwrap();
            let signed = mandate_db
                .issue(ActionMandate {
                    id: args[3].clone(),
                    action_hash: action_hash(&json!({"op": "external", "payload": args[4]})),
                    revision: revision as u64,
                    expires_unix: NOW + 300,
                    audience: CALLER.into(),
                })
                .unwrap();
            let (_receipt, row) = outbox
                .enqueue_with_mandate_commit(
                    &mandate_db,
                    &signed,
                    CALLER,
                    &signed.mandate.action_hash.clone(),
                    revision as u64,
                    NOW,
                    &args[4],
                )
                .unwrap();
            println!("ENQUEUED {} {}", row.mandate_id, row.fingerprint);
            outbox.close_clean().unwrap();
        }
        Some("mark-uncertain") => {
            // Operator restore procedure: after restoring a DB
            // snapshot, local state can no longer prove PENDING
            // rows unsent.
            let outbox = OutboxDb::open(Path::new(&args[2])).unwrap();
            outbox.mark_all_pending_uncertain().unwrap();
            outbox.close_clean().unwrap();
            println!("MARKED_UNCERTAIN");
        }
        Some("dispatch") => {
            let outbox = OutboxDb::open(Path::new(&args[2])).unwrap();
            let mut receiver = TcpReceiver::new(&args[3]);
            let fault = match args.get(4).map(String::as_str) {
                Some("fault=before-send") => DispatchFault::BeforeSend,
                Some("fault=after-dispatch") => DispatchFault::AfterDispatchMark,
                Some("fault=after-send") => DispatchFault::AfterSendBeforeMark,
                Some("fault=after-mark") => DispatchFault::AfterMark,
                _ => DispatchFault::None,
            };
            let reports = outbox
                .dispatch_pending(&mut receiver, ProbeGrace::on(), fault, &mut park_at_fault)
                .unwrap();
            for report in reports {
                println!(
                    "ROW {} {}",
                    report.mandate_id,
                    outcome_name(&report.outcome)
                );
            }
            outbox.close_clean().unwrap();
        }
        Some("resolve") => {
            let outbox = OutboxDb::open(Path::new(&args[2])).unwrap();
            let mut receiver = TcpReceiver::new(&args[3]);
            let grace = match args.get(4).map(String::as_str) {
                Some("grace=on") => ProbeGrace::on(),
                _ => ProbeGrace::off(),
            };
            let reports = outbox.resolve_dispatched(&mut receiver, grace).unwrap();
            for report in reports {
                println!(
                    "ROW {} {}",
                    report.mandate_id,
                    outcome_name(&report.outcome)
                );
            }
            outbox.close_clean().unwrap();
        }
        Some("reconcile") => {
            // OUTBOX-03: settle UNKNOWN rows whose effect landed
            // late (observation only; never sends).
            let outbox = OutboxDb::open(Path::new(&args[2])).unwrap();
            let mut receiver = TcpReceiver::new(&args[3]);
            let reports = outbox
                .reconcile_unknown(&mut receiver, ProbeGrace::on())
                .unwrap();
            for report in reports {
                println!(
                    "ROW {} {}",
                    report.mandate_id,
                    outcome_name(&report.outcome)
                );
            }
            outbox.close_clean().unwrap();
        }
        _ => {
            eprintln!("usage: outbox-proof enqueue|dispatch|resolve ...");
            std::process::exit(2);
        }
    }
}
