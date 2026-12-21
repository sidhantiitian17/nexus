# IDLE-P99-01 — idle wait precision + stock form median (pre-registration)

Backlog item (TASKS.md): "Idle precision P99, cold navigation and stock
form median remain above target. Separate local network timing."
Cold navigation has since been measured repeatedly (COLD-01,
PRELAUNCH-01, LATENCY-02/03); this cycle closes the other two with
current-binary numbers. Targets below were declared BEFORE measuring.

## Definitions

- **Idle wait precision**: a page schedules a text change with
  `setTimeout(D)`. Nexus `wait` (event=text) must return as soon as
  the text exists. Two overshoots are reported:
  - page-side: page `performance.now()` at its own MutationObserver
    callback minus (click-handler time + D). Exact, in-page.
  - end-to-end: client wait-reply arrival minus the page-side fire
    instant reconstructed from the click round trip. The click
    dispatch-to-handler offset is bounded by the measured click
    round trip and disclosed, not hidden.
  Two arms: back-to-back iterations, and 2 s engine/page idle gap
  before each iteration (the Phase 4 idle P99 was a wake-from-sleep
  effect; if it exists here, the idle arm shows it).
- **Stock form median**: the TERSE-01 stock order form (12 text
  fields + qty + side + submit). Warm workflow per iteration:
  discover, fill 3 fields, click submit, wait for result text,
  extract result. Navigate is measured separately (warm) so local
  network timing is separable: the fixture server logs its own
  receive→sent duration per request.
- Correctness gates (falsifiable, run before any number is trusted):
  every wait's extracted text equals the exact token for that
  iteration; page-side delta never < -1 ms (timer cannot fire
  early); every form iteration's extract equals the expected
  "Order placed: <qty>" string. Any gate failure voids the run.

## Targets (declared before measurement)

- Idle wait end-to-end overshoot P99 ≤ 10 ms in BOTH arms (n=200
  per arm; P99 needs ≥100 samples).
- Stock form warm workflow median ≤ 35 ms (n=100), for reference
  Phase 4 stock workflow P50 was 33.328 ms on a smaller fixture
  and different hardware — this is a bar, not a prediction.

## Method

- Harness: reports/idle-p99-bench.py (in-tree, rerunnable).
- Real Chrome, native release binary as nobody, local HTTP fixture
  on 127.0.0.1. Environment (CPU, Chrome version, binary hash) is
  recorded in the raw JSON.
- Percentiles: nearest-rank. P99 reported only with n≥100.
- Bytes are not tokens; VM shared-CPU numbers do not transfer to
  other hardware. Both limits apply to every claim from this cycle.

## Results (2026-12-20, VM 1.5 shared CPU, Chrome 159.0.8154.112)

RED first (binary d733a845, load 4.6–10.5 from parallel agents):
stock form workflow median 282.0 ms, click p50 255.1 ms — the
250 ms nav-start wait in click reconcile was 90% of the workflow.
Idle e2e overshoot P99 51.9/70.8 ms, dominated by page-side
timer delay under CPU contention (page p50 0.3 ms, p95 ~40 ms).

Fix (TDD, `nav_start_wait_ms` in engine.rs): the start-wait
returns early on a nav signal, so only non-navigating clicks pay
it. Bundle mode and vanished targets keep 250 ms (the
click-level landing verdict depends on it); non-bundle
nav-likely actions use 10 ms, since a navigation starting later
is caught by the next op's reconcile exactly as one starting
after 250 ms already was. Link-navigation detection at 10 ms:
30/30 clicks reported navigated:true in both confirmation runs.

GREEN (binary 5f452ba5, low-load run, loadavg 0.9→0.6; raw
reports/baseline-logs/idle-p99-01.json sha256 cab0c9bd…):

- Stock form workflow median 19.26 ms (target ≤35 PASS; repeat
  run 19.12). Per-op p50: discover 1.82, fill 1.61, click 11.07,
  wait 0.44, extract 0.41. Warm navigate p50 21.8 ms with
  server-side 0.11 ms — local network time is separated and is
  not the cost.
- Idle wait: Nexus return (exact, epoch-anchored) P50 0.58/0.61,
  P99 1.08/1.28 ms in back-to-back / 2 s-idle arms; page-side
  timer overshoot P50 0.3, P99 0.5 ms. E2E P99 ≤10 ms target
  PASS in both arms. Under load 4.5 the same P99 measured
  11.9/12.1 ms — the tail is VM scheduling, disclosed, not
  hidden: Nexus return P95 stayed ≤4.6 ms even then.
- Correctness gates: 0 failures across all runs (400 waits +
  100 form iterations + 30 link navigations per run).
- Bundle regression: FETCH-01 proof PASS (foreign landing,
  redirect hop, delayed nav all still blocked at click level).

Honest limits: 10 ms is a window, not a proof — a real site
whose navigation starts 11–250 ms after a non-bundle click now
reports navigated:false on that click and is reconciled (epoch
bump, refs invalidated) at the next op, which is fail-closed
but costs the agent one observation. Bundle mode is unchanged.
Numbers are this VM under stated load; P99 tails move with
neighbour load, medians were stable across runs (19.12/19.26).
