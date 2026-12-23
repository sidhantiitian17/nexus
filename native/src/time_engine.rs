//! TIME-01 offline virtual-clock spike (docs/TIME-ENGINE.md).
//!
//! Deterministic model of scheduler + wait/fence semantics. Live
//! paths are NOT wired to this: CDP waits still poll a real socket
//! on `Instant`, the scheduler still reads wall time, and page
//! timers still run on Chrome's clock. The spike question is
//! whether the *semantics* (ordering, fence, deadline, no catch-up
//! storm) survive being driven by virtual time using the real
//! production logic (`schedule::Store`, `cdp::*_event_matches`)
//! instead of copies.

use crate::schedule::Store;
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::BinaryHeap;

/// Monotonic virtual clock, milliseconds. Only moves forward,
/// only when the simulation says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualClock {
    now_ms: u64,
}

impl VirtualClock {
    pub fn new(start_ms: u64) -> Self {
        Self { now_ms: start_ms }
    }

    pub fn now_ms(&self) -> u64 {
        self.now_ms
    }

    pub fn advance_to(&mut self, at_ms: u64) -> Result<(), String> {
        if at_ms < self.now_ms {
            return Err("TIME_BACKWARDS".to_string());
        }
        self.now_ms = at_ms;
        Ok(())
    }

    pub fn advance_by(&mut self, delta_ms: u64) -> Result<(), String> {
        self.now_ms = self
            .now_ms
            .checked_add(delta_ms)
            .ok_or_else(|| "TIME_OVERFLOW".to_string())?;
        Ok(())
    }
}

struct Queued<T> {
    at_ms: u64,
    seq: u64,
    payload: T,
}

// BinaryHeap is a max-heap; invert so the earliest (at_ms, seq)
// pops first. seq is the deterministic tie-break for events at
// the same virtual instant: insertion order, never heap order.
impl<T> PartialEq for Queued<T> {
    fn eq(&self, other: &Self) -> bool {
        self.at_ms == other.at_ms && self.seq == other.seq
    }
}
impl<T> Eq for Queued<T> {}
impl<T> PartialOrd for Queued<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl<T> Ord for Queued<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        (other.at_ms, other.seq).cmp(&(self.at_ms, self.seq))
    }
}

/// Virtual event queue over a [`VirtualClock`]. Popping an event
/// advances the clock to that event's instant — simulated hours
/// cost microseconds of real time.
pub struct EventQueue<T> {
    clock: VirtualClock,
    heap: BinaryHeap<Queued<T>>,
    next_seq: u64,
}

impl<T> EventQueue<T> {
    pub fn new(start_ms: u64) -> Self {
        Self {
            clock: VirtualClock::new(start_ms),
            heap: BinaryHeap::new(),
            next_seq: 0,
        }
    }

    pub fn now_ms(&self) -> u64 {
        self.clock.now_ms()
    }

    pub fn len(&self) -> usize {
        self.heap.len()
    }

    pub fn is_empty(&self) -> bool {
        self.heap.is_empty()
    }

    /// Schedule at an absolute virtual instant. Scheduling into
    /// the past is a script bug and fails closed (`TIME_PAST`)
    /// instead of being clamped to "as soon as possible" the way
    /// `setTimeout` would — clamping hides ordering mistakes.
    pub fn schedule(&mut self, at_ms: u64, payload: T) -> Result<u64, String> {
        if at_ms < self.clock.now_ms() {
            return Err("TIME_PAST".to_string());
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        self.heap.push(Queued {
            at_ms,
            seq,
            payload,
        });
        Ok(seq)
    }

    pub fn peek_at_ms(&self) -> Option<u64> {
        self.heap.peek().map(|q| q.at_ms)
    }

    /// Pop the earliest event, advancing virtual time to it.
    pub fn pop_next(&mut self) -> Option<(u64, T)> {
        let queued = self.heap.pop()?;
        // at_ms >= now is guaranteed by schedule()/monotonic pops.
        let _ = self.clock.advance_to(queued.at_ms);
        Some((queued.at_ms, queued.payload))
    }

    pub fn advance_to(&mut self, at_ms: u64) -> Result<(), String> {
        self.clock.advance_to(at_ms)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitSource {
    Buffered,
    Live,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitOutcome {
    Completed {
        at_ms: u64,
        source: WaitSource,
        examined: usize,
    },
    TimedOut {
        at_ms: u64,
        examined: usize,
    },
}

/// Virtual form of `cdp::Chrome::wait_matching` semantics:
/// buffered events are examined first (a buffered match completes
/// even with timeout 0, exactly like the live code), then live
/// script events in `(at_ms, seq)` order. The deadline is
/// half-open — an event at exactly `start + timeout` does not
/// complete the wait. Live polling has ~1ms of truncation/poll
/// fuzz at that boundary; the model replaces the fuzz with this
/// declared rule. Non-matching events are counted as examined
/// (live code buffers them for later waits).
pub fn simulate_wait<F: Fn(&Value) -> bool>(
    start_ms: u64,
    timeout_ms: u64,
    buffered: &[Value],
    script: Vec<(u64, Value)>,
    matches: F,
) -> Result<(WaitOutcome, Vec<String>), String> {
    let mut trace = Vec::new();
    let mut examined = 0usize;
    for ev in buffered {
        examined += 1;
        let hit = matches(ev);
        trace.push(format!(
            "{start_ms}|wait-buffered|{}|{}",
            ev.get("method").and_then(Value::as_str).unwrap_or("?"),
            if hit { "match" } else { "skip" }
        ));
        if hit {
            return Ok((
                WaitOutcome::Completed {
                    at_ms: start_ms,
                    source: WaitSource::Buffered,
                    examined,
                },
                trace,
            ));
        }
    }
    let deadline = start_ms
        .checked_add(timeout_ms)
        .ok_or_else(|| "TIME_OVERFLOW".to_string())?;
    let mut queue = EventQueue::new(start_ms);
    for (at_ms, ev) in script {
        queue.schedule(at_ms, ev)?;
    }
    while let Some(at_ms) = queue.peek_at_ms() {
        if at_ms >= deadline {
            break;
        }
        let (at_ms, ev) = queue.pop_next().expect("peeked event exists");
        examined += 1;
        let hit = matches(&ev);
        trace.push(format!(
            "{at_ms}|wait-live|{}|{}",
            ev.get("method").and_then(Value::as_str).unwrap_or("?"),
            if hit { "match" } else { "skip" }
        ));
        if hit {
            return Ok((
                WaitOutcome::Completed {
                    at_ms,
                    source: WaitSource::Live,
                    examined,
                },
                trace,
            ));
        }
    }
    trace.push(format!("{deadline}|wait-timeout|examined={examined}"));
    Ok((
        WaitOutcome::TimedOut {
            at_ms: deadline,
            examined,
        },
        trace,
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchedulerRun {
    pub at_unix: u64,
    pub name: String,
    pub next_run_unix: u64,
}

/// Drive the real `schedule::Store` on virtual wall-clock seconds
/// from `start_unix` to `horizon_unix` (inclusive). The clock
/// jumps straight to the next due instant; due jobs run in
/// `Store::due` order; each run is recorded with the real
/// `mark_run` (next = completion + every, so downtime yields one
/// run, never a catch-up storm). `run_duration_secs` models job
/// execution time: live `run-due` re-reads wall time after each
/// job, so duration shifts the next run — here it is an explicit
/// parameter, not hidden nondeterminism.
pub fn simulate_scheduler(
    store: &mut Store,
    start_unix: u64,
    horizon_unix: u64,
    run_duration_secs: u64,
) -> Result<(Vec<SchedulerRun>, Vec<String>), String> {
    let mut clock = VirtualClock::new(start_unix);
    let mut runs = Vec::new();
    let mut trace = Vec::new();
    loop {
        let now = clock.now_ms();
        if now > horizon_unix {
            break;
        }
        let due = store.due(now);
        if due.is_empty() {
            match store.jobs.iter().map(|j| j.next_run_unix).min() {
                Some(next) if next <= horizon_unix => clock.advance_to(next)?,
                _ => break,
            }
            continue;
        }
        for job in due {
            let started = clock.now_ms();
            if started > horizon_unix {
                break;
            }
            let completed = started
                .checked_add(run_duration_secs)
                .ok_or_else(|| "TIME_OVERFLOW".to_string())?;
            let done = store
                .mark_run(&job.name, completed, true)
                .ok_or_else(|| "TIME_SCHEDULER".to_string())?;
            trace.push(format!(
                "{started}|job-run|{}|next={}",
                job.name, done.next_run_unix
            ));
            runs.push(SchedulerRun {
                at_unix: started,
                name: job.name,
                next_run_unix: done.next_run_unix,
            });
            clock.advance_to(completed)?;
        }
    }
    Ok((runs, trace))
}

/// SHA-256 of a trace, one line per step. The K1 determinism
/// kasauti: same script, same hash, every run.
pub fn trace_hash(trace: &[String]) -> String {
    let mut canonical = Vec::new();
    for line in trace {
        canonical.extend_from_slice(line.as_bytes());
        canonical.push(b'\n');
    }
    let digest = ring::digest::digest(&ring::digest::SHA256, &canonical);
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// Fixed combined scenario for determinism checks and the bench:
/// seven virtual days of three scheduler jobs, then a fenced
/// lifecycle wait with stale events first. Uses the real
/// `Store::due`/`mark_run`; the wait matcher here is a plain
/// loader check so the bench example need not drag in all of
/// `cdp` — the unit tests pin the same scenario shape against
/// the real `cdp::lifecycle_event_matches`.
pub fn spike_scenario_trace() -> Vec<String> {
    let mut store = Store::default();
    store.add("a-fast", 300, "/tmp/a.jsonl", None, 0).unwrap();
    store
        .add("b-hourly", 3600, "/tmp/b.jsonl", None, 0)
        .unwrap();
    store
        .add("c-daily", 86_400, "/tmp/c.jsonl", None, 0)
        .unwrap();
    let (_runs, mut trace) = simulate_scheduler(&mut store, 0, 604_800, 0).unwrap();
    let script = vec![
        (
            604_900_100,
            serde_json::json!({"method":"Page.lifecycleEvent","sessionId":"s1",
                "params":{"frameId":"F1","loaderId":"L1","name":"load"}}),
        ),
        (
            604_900_600,
            serde_json::json!({"method":"Page.lifecycleEvent","sessionId":"s1",
                "params":{"frameId":"F1","loaderId":"L2","name":"load"}}),
        ),
    ];
    let (_outcome, wait_trace) = simulate_wait(604_900_000, 1_000, &[], script, |ev| {
        ev.get("params")
            .and_then(|p| p.get("loaderId"))
            .and_then(Value::as_str)
            == Some("L2")
    })
    .unwrap();
    trace.extend(wait_trace);
    trace
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cdp::{lifecycle_event_matches, same_document_event_matches};
    use crate::schedule::Store;
    use serde_json::json;

    fn lifecycle(session: &str, frame: &str, loader: &str, name: &str) -> serde_json::Value {
        json!({"method":"Page.lifecycleEvent","sessionId":session,
               "params":{"frameId":frame,"loaderId":loader,"name":name,"timestamp":1.0}})
    }

    #[test]
    fn clock_is_monotonic_and_fail_closed() {
        let mut clock = VirtualClock::new(1_000);
        assert_eq!(clock.now_ms(), 1_000);
        clock.advance_to(1_000).unwrap();
        clock.advance_by(500).unwrap();
        assert_eq!(clock.now_ms(), 1_500);
        assert_eq!(clock.advance_to(1_499).unwrap_err(), "TIME_BACKWARDS");
        assert_eq!(clock.now_ms(), 1_500, "failed advance must not move time");
        assert_eq!(clock.advance_by(u64::MAX).unwrap_err(), "TIME_OVERFLOW");
        assert_eq!(clock.now_ms(), 1_500);
    }

    #[test]
    fn queue_total_order_time_then_insertion_seq() {
        let mut q: EventQueue<&str> = EventQueue::new(0);
        q.schedule(300, "c").unwrap();
        q.schedule(100, "a1").unwrap();
        q.schedule(100, "a2").unwrap();
        q.schedule(200, "b").unwrap();
        // Scheduling into the past is a script bug, never clamped.
        assert_eq!(q.schedule(0, "past-ok").unwrap(), 4);
        let mut got = Vec::new();
        while let Some((at, payload)) = q.pop_next() {
            got.push((at, payload));
        }
        assert_eq!(
            got,
            [
                (0, "past-ok"),
                (100, "a1"),
                (100, "a2"),
                (200, "b"),
                (300, "c")
            ],
            "same timestamp = insertion order, always"
        );
        assert_eq!(q.now_ms(), 300);
        assert_eq!(q.schedule(299, "too-late").unwrap_err(), "TIME_PAST");
    }

    #[test]
    fn wait_buffered_match_wins_even_at_timeout_zero() {
        // Mirrors cdp wait_matching: buffer is checked before the
        // deadline exists, so a buffered match completes instantly.
        let buffered = vec![
            lifecycle("s1", "F1", "L1", "load"),
            lifecycle("s1", "F1", "L2", "load"),
        ];
        let (outcome, _trace) = simulate_wait(5_000, 0, &buffered, vec![], |ev| {
            lifecycle_event_matches(ev, Some("s1"), Some("F1"), "L2", "load")
        })
        .unwrap();
        assert_eq!(
            outcome,
            WaitOutcome::Completed {
                at_ms: 5_000,
                source: WaitSource::Buffered,
                examined: 2,
            }
        );
    }

    #[test]
    fn wait_stale_loader_never_completes_matching_does() {
        // K3 fence: stale loader, wrong frame, wrong session and a
        // plain loadEventFired all arrive first; only the exact
        // (session, frame, loader, name) event completes the wait,
        // at its own virtual instant.
        let script = vec![
            (5_100, lifecycle("s1", "F1", "L1", "load")),
            (
                5_200,
                json!({"method":"Page.loadEventFired","sessionId":"s1","params":{}}),
            ),
            (5_300, lifecycle("s2", "F1", "L2", "load")),
            (5_400, lifecycle("s1", "F9", "L2", "load")),
            (5_500, lifecycle("s1", "F1", "L2", "DOMContentLoaded")),
            (5_600, lifecycle("s1", "F1", "L2", "load")),
        ];
        let (outcome, _trace) = simulate_wait(5_000, 1_000, &[], script, |ev| {
            lifecycle_event_matches(ev, Some("s1"), Some("F1"), "L2", "load")
        })
        .unwrap();
        assert_eq!(
            outcome,
            WaitOutcome::Completed {
                at_ms: 5_600,
                source: WaitSource::Live,
                examined: 6,
            }
        );
    }

    #[test]
    fn wait_deadline_is_half_open() {
        let matcher = |ev: &serde_json::Value| {
            lifecycle_event_matches(ev, Some("s1"), Some("F1"), "L2", "load")
        };
        // Event exactly at the deadline: timeout (declared virtual
        // rule; the live poll boundary is fuzzy within ~1ms).
        let (outcome, _) = simulate_wait(
            0,
            1_000,
            &[],
            vec![(1_000, lifecycle("s1", "F1", "L2", "load"))],
            matcher,
        )
        .unwrap();
        assert_eq!(
            outcome,
            WaitOutcome::TimedOut {
                at_ms: 1_000,
                examined: 0
            }
        );
        // One ms earlier: completes.
        let (outcome, _) = simulate_wait(
            0,
            1_000,
            &[],
            vec![(999, lifecycle("s1", "F1", "L2", "load"))],
            matcher,
        )
        .unwrap();
        assert!(matches!(outcome, WaitOutcome::Completed { at_ms: 999, .. }));
        // Script event before wait start: fail closed, not clamped.
        assert_eq!(
            simulate_wait(
                5_000,
                1_000,
                &[],
                vec![(4_999, lifecycle("s1", "F1", "L2", "load"))],
                matcher,
            )
            .unwrap_err(),
            "TIME_PAST"
        );
    }

    #[test]
    fn wait_same_document_ambiguity_survives_virtual_time() {
        // Virtual time does not fix correlation: a delayed identical
        // same-document event still completes the wait, because the
        // event carries no attempt token (pinned in cdp tests too).
        let ev = json!({"method":"Page.navigatedWithinDocument","sessionId":"s1",
                        "params":{"frameId":"F1","url":"http://x.test/a#new"}});
        let (outcome, _) = simulate_wait(0, 5_000, &[], vec![(4_999, ev)], |e| {
            same_document_event_matches(e, Some("s1"), Some("F1"), "http://x.test/a#new")
        })
        .unwrap();
        assert!(matches!(
            outcome,
            WaitOutcome::Completed { at_ms: 4_999, .. }
        ));
    }

    #[test]
    fn scheduler_seven_virtual_days_exact_counts_and_order() {
        let mut store = Store::default();
        store.add("a-fast", 300, "/tmp/a.jsonl", None, 0).unwrap();
        store
            .add("b-hourly", 3600, "/tmp/b.jsonl", None, 0)
            .unwrap();
        store
            .add("c-daily", 86_400, "/tmp/c.jsonl", None, 0)
            .unwrap();
        let (runs, _trace) = simulate_scheduler(&mut store, 0, 604_800, 0).unwrap();
        let count = |name: &str| runs.iter().filter(|r| r.name == name).count();
        assert_eq!(count("a-fast"), 2017, "0,300,...,604800 inclusive");
        assert_eq!(count("b-hourly"), 169);
        assert_eq!(count("c-daily"), 8);
        assert_eq!(runs.len(), 2194);
        // First instant: all due, chronological tie broken by name.
        let first: Vec<&str> = runs[..3].iter().map(|r| r.name.as_str()).collect();
        assert_eq!(first, ["a-fast", "b-hourly", "c-daily"]);
        // Run instants never go backwards.
        assert!(runs.windows(2).all(|w| w[0].at_unix <= w[1].at_unix));
        // No catch-up debt left behind.
        assert!(store.jobs.iter().all(|j| j.next_run_unix > 604_800));
    }

    #[test]
    fn scheduler_downtime_jump_runs_once_not_storm() {
        let mut store = Store::default();
        store.add("a", 300, "/tmp/a.jsonl", None, 1000).unwrap();
        store.add("b", 3600, "/tmp/b.jsonl", None, 1000).unwrap();
        // Machine off a week: virtual clock starts at wake time.
        let wake = 1000 + 604_800;
        let (runs, _) = simulate_scheduler(&mut store, wake, wake, 0).unwrap();
        assert_eq!(runs.len(), 2, "one run each, no storm");
        assert!(runs.iter().all(|r| r.at_unix == wake));
        assert_eq!(store.jobs[0].next_run_unix, wake + 300);
        assert_eq!(store.jobs[1].next_run_unix, wake + 3600);
    }

    #[test]
    fn scheduler_run_duration_shifts_next_run_explicitly() {
        // SCHED-EXACT-01: slots stay on the phase grid, so a 5s
        // job duration no longer shifts next_run (previously
        // [0, 65, 130, 195] -- phase drift, slots silently lost).
        let mut store = Store::default();
        store.add("a", 60, "/tmp/a.jsonl", None, 0).unwrap();
        let (runs, _) = simulate_scheduler(&mut store, 0, 200, 5).unwrap();
        let ats: Vec<u64> = runs.iter().map(|r| r.at_unix).collect();
        assert_eq!(ats, [0, 60, 120, 180]);
    }

    #[test]
    fn scheduler_wall_clock_jump_backwards_delays_jobs() {
        // The store speaks wall-clock unix seconds (it must survive
        // restarts). A backwards wall jump makes a due job not-due;
        // virtual monotonic time cannot be retrofitted onto stored
        // next_run_unix without a wall/monotonic pair.
        let mut store = Store::default();
        store.add("a", 300, "/tmp/a.jsonl", None, 2000).unwrap();
        assert_eq!(store.due(2000).len(), 1);
        assert_eq!(store.due(1500).len(), 0, "clock set back: job waits");
    }

    #[test]
    fn spike_scenario_trace_is_bit_deterministic() {
        // K1 (unit-scale; bench runs the full 1000).
        let first = trace_hash(&spike_scenario_trace());
        for _ in 0..200 {
            assert_eq!(trace_hash(&spike_scenario_trace()), first);
        }
        assert_eq!(first.len(), 64);
    }
}
