//! TIME-01 benchmark: virtual-clock throughput + determinism.
//! 1M queued events schedule+drain, the combined spike scenario
//! (7 virtual days scheduler + fenced wait) repeated 1000x with
//! trace-hash comparison (kill criterion K1), and a 365-virtual-day
//! scheduler run. Prints one JSON line.

#[path = "../src/profile.rs"]
#[allow(dead_code)]
mod profile;
#[path = "../src/schedule.rs"]
#[allow(dead_code)]
mod schedule;
#[path = "../src/stateauth.rs"]
#[allow(dead_code)]
mod stateauth;
#[path = "../src/time_engine.rs"]
#[allow(dead_code)]
mod time_engine;

use std::collections::HashSet;
use std::time::Instant;
use time_engine::{simulate_scheduler, spike_scenario_trace, trace_hash, EventQueue};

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

fn main() {
    // 1M events spread over one virtual day, deterministic LCG.
    const EVENTS: u64 = 1_000_000;
    let mut rng = Lcg(0x71e5);
    let instants: Vec<u64> = (0..EVENTS).map(|_| rng.next() % 86_400_000).collect();

    let start = Instant::now();
    let mut queue: EventQueue<u64> = EventQueue::new(0);
    for (i, at) in instants.iter().enumerate() {
        queue.schedule(*at, i as u64).unwrap();
    }
    let schedule_elapsed = start.elapsed();

    let start = Instant::now();
    let mut prev_at = 0u64;
    let mut ordered = true;
    let mut checksum: u64 = 0;
    let mut drained = 0u64;
    while let Some((at, payload)) = queue.pop_next() {
        if at < prev_at {
            ordered = false;
        }
        prev_at = at;
        checksum = checksum.wrapping_add(payload.wrapping_mul(at + 1));
        drained += 1;
    }
    let drain_elapsed = start.elapsed();
    let total_ms = (schedule_elapsed + drain_elapsed).as_secs_f64() * 1e3;

    // K1: identical scenario 1000x, one trace hash allowed.
    let start = Instant::now();
    let mut hashes = HashSet::new();
    let mut trace_lines = 0usize;
    for _ in 0..1000 {
        let trace = spike_scenario_trace();
        trace_lines = trace.len();
        hashes.insert(trace_hash(&trace));
    }
    let scenario_elapsed = start.elapsed();
    let scenario_hash = hashes.iter().next().cloned().unwrap_or_default();

    // 365 virtual days, three jobs, zero run duration.
    let mut store = schedule::Store::default();
    store.add("a-fast", 300, "/tmp/a.jsonl", None, 0).unwrap();
    store
        .add("b-hourly", 3600, "/tmp/b.jsonl", None, 0)
        .unwrap();
    store
        .add("c-daily", 86_400, "/tmp/c.jsonl", None, 0)
        .unwrap();
    let start = Instant::now();
    let (runs, _trace) = simulate_scheduler(&mut store, 0, 365 * 86_400, 0).unwrap();
    let year_elapsed = start.elapsed();

    println!(
        "{{\"events\":{},\"drained\":{},\"ordered\":{},\"checksum\":{},\
         \"scheduleMs\":{:.3},\"drainMs\":{:.3},\"totalMs\":{:.3},\"nsPerEvent\":{:.1},\
         \"scenarioRuns\":1000,\"scenarioTraceLines\":{},\"uniqueHashes\":{},\
         \"scenarioHash\":\"{}\",\"scenarioMsPerRun\":{:.4},\
         \"yearRuns\":{},\"yearMs\":{:.3}}}",
        EVENTS,
        drained,
        ordered,
        checksum,
        schedule_elapsed.as_secs_f64() * 1e3,
        drain_elapsed.as_secs_f64() * 1e3,
        total_ms,
        total_ms * 1e6 / EVENTS as f64,
        trace_lines,
        hashes.len(),
        scenario_hash,
        scenario_elapsed.as_secs_f64() * 1e3 / 1000.0,
        runs.len(),
        year_elapsed.as_secs_f64() * 1e3,
    );
}
