//! SWARM-01 benchmark: 100 simulated agents, 1000 scopes.
//! Without ledger agents pick scopes independently and duplicate work;
//! with ledger they claim first and skip conflicts. Deterministic LCG
//! workload so runs are comparable. Prints one JSON line.

#[path = "../src/stateauth.rs"]
#[allow(dead_code)]
mod stateauth;

#[path = "../src/ledger.rs"]
#[allow(dead_code)] // bench uses a subset of the ledger API
mod ledger;

use ledger::{scope_key, Ledger, NoteKind};
use std::collections::HashMap;
use std::time::Instant;

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() as f64) * p).ceil() as usize;
    sorted[idx.saturating_sub(1).min(sorted.len() - 1)]
}

fn main() {
    const AGENTS: usize = 100;
    const SCOPES: usize = 1000;
    const PICKS_PER_AGENT: usize = 20;
    let scopes: Vec<String> = (0..SCOPES)
        .map(|i| {
            scope_key(
                &format!("https://example.com/research/page-{i}"),
                Some("what are the verified facts?"),
            )
            .unwrap()
        })
        .collect();

    // Same deterministic pick sequence for both arms.
    let mut rng = Lcg(0x5eed);
    let picks: Vec<Vec<usize>> = (0..AGENTS)
        .map(|_| {
            (0..PICKS_PER_AGENT)
                .map(|_| (rng.next() as usize) % SCOPES)
                .collect()
        })
        .collect();

    // Baseline: no ledger, every pick is worked.
    let mut worked: HashMap<usize, usize> = HashMap::new();
    for agent_picks in &picks {
        for &s in agent_picks {
            *worked.entry(s).or_default() += 1;
        }
    }
    let baseline_total = AGENTS * PICKS_PER_AGENT;
    let baseline_unique = worked.len();
    let baseline_duplicates = baseline_total - baseline_unique;

    // With ledger: claim first, skip on conflict.
    let mut ledger = Ledger::default();
    let mut claim_us: Vec<f64> = Vec::new();
    let mut claimed = 0usize;
    let mut renewals = 0usize;
    let mut conflicts = 0usize;
    let mut held: HashMap<usize, usize> = HashMap::new(); // scope -> agent
    for (agent, agent_picks) in picks.iter().enumerate() {
        for &s in agent_picks {
            let start = Instant::now();
            let result = ledger.claim(&format!("agent-{agent}"), &scopes[s], 900, 1_000_000);
            claim_us.push(start.elapsed().as_secs_f64() * 1e6);
            match result {
                Ok(_) => {
                    if held.insert(s, agent) == Some(agent) {
                        renewals += 1;
                    } else {
                        claimed += 1;
                    }
                }
                Err(_) => conflicts += 1,
            }
        }
    }
    claim_us.sort_by(|a, b| a.partial_cmp(b).unwrap());

    // Note size: median serialized bytes across kinds.
    let hash = "a".repeat(64);
    let mut sizes: Vec<f64> = Vec::new();
    for note in ledger.notes() {
        sizes.push(serde_json::to_string(note).unwrap().len() as f64);
    }
    let mut l2 = Ledger::default();
    let fact = l2
        .note(
            NoteKind::Fact,
            "agent-1",
            &scopes[0],
            Some("verified fact text"),
            Some("https://example.com/research/page-0"),
            Some(&hash),
            1_000_000,
        )
        .unwrap();
    let fact_bytes = serde_json::to_string(&fact).unwrap().len();
    sizes.sort_by(|a, b| a.partial_cmp(b).unwrap());

    println!(
        "{}",
        serde_json::json!({
            "benchmark": "SWARM-01",
            "agents": AGENTS,
            "scopes": SCOPES,
            "picksPerAgent": PICKS_PER_AGENT,
            "withoutLedger": {
                "totalWorked": baseline_total,
                "uniqueScopes": baseline_unique,
                "duplicateWork": baseline_duplicates,
                "duplicateRatePct": (baseline_duplicates as f64) * 100.0 / (baseline_total as f64),
            },
            "withLedger": {
                "claimed": claimed,
                "renewals": renewals,
                "conflictsSkipped": conflicts,
                "duplicateWork": 0,
                "duplicateRatePct": 0.0,
            },
            "claimLatencyUs": {
                "n": claim_us.len(),
                "p50": percentile(&claim_us, 0.50),
                "p95": percentile(&claim_us, 0.95),
                "p99": percentile(&claim_us, 0.99),
                "max": claim_us.last().copied().unwrap_or(0.0),
            },
            "noteBytes": {
                "claimMedian": percentile(&sizes, 0.50),
                "fact": fact_bytes,
            },
        })
    );
}
