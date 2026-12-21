//! LOOP-01 benchmark: frontier byte economics + verifier/loop latency.
//!
//! Three ways to produce the same accepted artifact:
//! - frontier-solo: the frontier generates the final bytes itself
//!   (frontier_out = final size; no independent verifier).
//! - naive draft loop: the frontier reads every worker draft and
//!   replies with feedback (frontier_in = all draft bytes).
//! - Nexus loop: the frontier emits briefs+failure codes and reads
//!   verdicts only (frontier bytes independent of draft size).
//!
//! Deterministic scripted worker: round 1 misses the heading, round 2
//! passes at the target size. Prints one JSON line.

#[path = "../src/frontier.rs"]
#[allow(dead_code)]
mod frontier;
#[path = "../src/stateauth.rs"]
#[allow(dead_code)]
mod stateauth;

#[path = "../src/ledger.rs"]
#[allow(dead_code)]
mod ledger;

use frontier::{run_loop, verify, Acceptance, Subtask, TaskSpec, WorkRequest, Worker};
use std::time::Instant;

struct SizedWorker {
    target_bytes: usize,
}

impl Worker for SizedWorker {
    fn generate(&mut self, request: &WorkRequest) -> Result<String, String> {
        if request.round == 1 {
            // Half-size draft missing the heading: fails, gets corrected.
            return Ok("x".repeat(self.target_bytes / 2));
        }
        let head = "# Report\n";
        Ok(format!(
            "{head}{}",
            "y".repeat(self.target_bytes.saturating_sub(head.len()))
        ))
    }
}

fn percentile(sorted: &[u128], p: f64) -> u128 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((sorted.len() as f64) * p).ceil() as usize;
    sorted[idx.saturating_sub(1).min(sorted.len() - 1)]
}

fn main() {
    let mut scenarios = Vec::new();
    for target in [1_000usize, 10_000, 100_000] {
        let spec = TaskSpec {
            goal: "bench".into(),
            frontier_id: "frontier-bench".into(),
            subtasks: vec![Subtask {
                id: "report".into(),
                brief: "Write the report with a Report heading.".into(),
                acceptance: Acceptance {
                    headings: vec!["Report".into()],
                    ..Default::default()
                },
                max_rounds: 3,
            }],
            max_worker_bytes: 10_000_000,
            worker_argv: Vec::new(),
            worker_timeout_ms: 1000,
            max_artifact_bytes: 10_000_000,
        };
        let mut worker = SizedWorker {
            target_bytes: target,
        };
        let report = run_loop(&spec, &mut worker, &mut |_| {}).unwrap();
        assert!(report.complete);
        let acc = &report.accounting;
        // Naive draft loop: frontier reads both drafts in full.
        let naive_frontier_in = acc.worker_out_bytes;
        scenarios.push(serde_json::json!({
            "targetBytes": target,
            "rounds": acc.total_rounds,
            "workerOutBytes": acc.worker_out_bytes,
            "finalBytes": acc.final_bytes,
            "nexusFrontierOutBytes": acc.frontier_out_bytes,
            "nexusFrontierInBytes": acc.frontier_in_bytes,
            "nexusFrontierTotalBytes": acc.frontier_out_bytes + acc.frontier_in_bytes,
            "naiveFrontierInBytes": naive_frontier_in,
            "soloFrontierOutBytes": acc.final_bytes,
        }));
    }

    // Verifier latency on a 100KB artifact.
    let big = format!("# Report\n{}", "y".repeat(100_000));
    let acc = Acceptance {
        headings: vec!["Report".into()],
        contains_all: vec!["yyy".into()],
        contains_none: vec!["zzz".into()],
        min_bytes: 10,
        max_bytes: 200_000,
    };
    let mut verify_ns: Vec<u128> = Vec::new();
    for _ in 0..1000 {
        let t = Instant::now();
        let v = verify(&big, &acc);
        assert!(v.pass);
        verify_ns.push(t.elapsed().as_nanos());
    }
    verify_ns.sort_unstable();

    // Whole-loop overhead with an instant worker (1 subtask, 2 rounds).
    let spec = TaskSpec {
        goal: "bench".into(),
        frontier_id: "frontier-bench".into(),
        subtasks: vec![Subtask {
            id: "report".into(),
            brief: "Write the report with a Report heading.".into(),
            acceptance: Acceptance {
                headings: vec!["Report".into()],
                ..Default::default()
            },
            max_rounds: 3,
        }],
        max_worker_bytes: 10_000_000,
        worker_argv: Vec::new(),
        worker_timeout_ms: 1000,
        max_artifact_bytes: 10_000_000,
    };
    let mut loop_ns: Vec<u128> = Vec::new();
    for _ in 0..1000 {
        let mut worker = SizedWorker {
            target_bytes: 10_000,
        };
        let t = Instant::now();
        let r = run_loop(&spec, &mut worker, &mut |_| {}).unwrap();
        assert!(r.complete);
        loop_ns.push(t.elapsed().as_nanos());
    }
    loop_ns.sort_unstable();

    println!(
        "{}",
        serde_json::json!({
            "scenarios": scenarios,
            "verify100kbP50Us": percentile(&verify_ns, 0.50) as f64 / 1000.0,
            "verify100kbP99Us": percentile(&verify_ns, 0.99) as f64 / 1000.0,
            "loopOverheadP50Us": percentile(&loop_ns, 0.50) as f64 / 1000.0,
            "loopOverheadP99Us": percentile(&loop_ns, 0.99) as f64 / 1000.0,
        })
    );
}
