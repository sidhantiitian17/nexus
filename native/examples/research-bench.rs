//! RESEARCH-01 benchmark: frontier digest vs reading the whole board.
//! 20 simulated workers post 200 FACTs; each fact gets an independent
//! corroboration attempt, plus adversarial self/same-host/duplicate
//! attempts that must all be refused. Measures digest bytes at a 4KiB
//! budget vs full-delta bytes (what the frontier model would otherwise
//! read) and digest latency. Deterministic; prints one JSON line.

#[path = "../src/stateauth.rs"]
#[allow(dead_code)]
mod stateauth;

#[path = "../src/convergence.rs"]
#[allow(dead_code)]
mod convergence;
#[path = "../src/coverage.rs"]
#[allow(dead_code)]
mod coverage;
#[path = "../src/iterations.rs"]
#[allow(dead_code)]
mod iterations;
#[path = "../src/ledger.rs"]
#[allow(dead_code)]
mod ledger;
#[path = "../src/research.rs"]
#[allow(dead_code)]
mod research;
#[path = "../src/signals.rs"]
#[allow(dead_code)]
mod signals;

use ledger::{scope_key, Ledger, NoteKind};
use std::time::Instant;

const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const HASH2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn main() {
    let mut l = Ledger::default();
    let facts = 200usize;
    let mut seqs = Vec::new();
    for i in 0..facts {
        let scope = scope_key(&format!("https://site{i}.example.com/page"), Some("q")).unwrap();
        let f = l
            .note(
                NoteKind::Fact,
                &format!("worker-{}", i % 20),
                &scope,
                Some(&format!("measured value {i} for the research question")),
                Some(&format!("https://site{i}.example.com/page")),
                Some(HASH),
                1000 + i as u64,
            )
            .unwrap();
        seqs.push(f.seq);
    }
    let (mut accepted, mut refused) = (0usize, 0usize);
    for (i, &seq) in seqs.iter().enumerate() {
        // Independent corroboration: different agent, different host.
        if l.corroborate(
            &format!("checker-{}", i % 20),
            seq,
            Some(&format!("https://mirror{i}.other.org/x")),
            Some(HASH2),
            None,
            2000,
        )
        .is_ok()
        {
            accepted += 1;
        }
        // Adversarial: self, same-host echo, duplicate vote.
        for attempt in [
            l.corroborate(
                &format!("worker-{}", i % 20),
                seq,
                Some("https://elsewhere.net/x"),
                Some(HASH2),
                None,
                2001,
            ),
            l.corroborate(
                "echo-agent",
                seq,
                Some(&format!("https://cdn.site{i}.example.com/m")),
                Some(HASH2),
                None,
                2001,
            ),
            l.corroborate(
                &format!("checker-{}", i % 20),
                seq,
                Some("https://third.net/y"),
                Some(HASH2),
                None,
                2001,
            ),
        ] {
            if attempt.is_err() {
                refused += 1;
            }
        }
    }
    let full_bytes = serde_json::to_string(&l.delta(0)).unwrap().len();
    let mut lat = Vec::new();
    let mut digest = research::digest(&l, 3000, 4096);
    for _ in 0..100 {
        let t = Instant::now();
        digest = research::digest(&l, 3000, 4096);
        lat.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    lat.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let digest_bytes = serde_json::to_string(&digest).unwrap().len();
    println!(
        "{}",
        serde_json::json!({
            "facts": facts,
            "corroborationsAccepted": accepted,
            "adversarialAttempts": facts * 3,
            "adversarialRefused": refused,
            "ready": digest.ready,
            "fullDeltaBytes": full_bytes,
            "digestBytes4096Budget": digest_bytes,
            "digestItemsShown": digest.items.len(),
            "digestOmitted": digest.omitted,
            "byteReductionPct": (100.0 * (1.0 - digest_bytes as f64 / full_bytes as f64) * 10.0).round() / 10.0,
            "digestLatencyMsP50": (lat[50] * 1000.0).round() / 1000.0,
            "digestLatencyMsP99": (lat[99] * 1000.0).round() / 1000.0,
        })
    );
}
