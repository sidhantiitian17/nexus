# CPU-COST — CPU-seconds per task (BROWSER-GOAL §5 "Cost per task", §6 blocker 2)

Limit (pre-declared in BROWSER-GOAL): <= 1.0 CPU-second per task.
Starting state: 1.37 CPU-s/task, KILL, claim not made.

## Protocol freeze (written and committed BEFORE any measurement on this branch)

This section does not change after numbers are seen. Any later change is a
new, separately labelled protocol, and the old one is still reported.

- Binary: `cargo build --release --locked` of the commit being measured; the
  report records the binary sha256 and the git commit.
- Machine: the same host for every arm (4 vCPU-class shared box). Other
  engineers run Chrome tests on it at the same time, so every run records
  `/proc/loadavg` before and after. No run is discarded for load; load is
  reported next to the number.
- Runner: root -> `setpriv` drop to uid/gid 65534 (nobody), Chromium sandbox
  ON (never `--no-sandbox`); non-root -> current user. Chrome for Testing 159
  via `NEXUS_CHROME_PATH`. Runner mode is in the raw JSON.
- Fixture (loopback only, fixed): one page with `<input id=q>`,
  `<button id=go>` that POSTs `/effect?n=<nonce>`, and `<output id=out>`.
  The server records every effect POST.
- Task (fixed list, one task = these five ops, in order):
  `navigate(url?n=<nonce>)` -> `discover` -> `fill #q "synthetic"` ->
  `click #go` -> `extract #out`. Correctness gate per task: every op
  `ok:true` and exactly one server-recorded effect for that nonce (checked
  after the run). Any gate failure = run invalid, number not claimed.
- CPU accounting: Linux `/proc/<pid>/stat` ticks (`SC_CLK_TCK`), not wall
  time.
  - nexus process = `utime + stime` of the nexus pid only.
  - Chrome tree = for every live descendant of nexus:
    `utime + stime + cutime + cstime` (cutime/cstime carry helpers that
    already exited and were reaped inside the tree; reaped processes are not
    live, so nothing is counted twice).
  - Reported separately; total = nexus + Chrome tree.
- Warm: one process per run; one untimed warm-up task (pays launch); then
  N_warm = 30 timed tasks. Per-task CPU = delta of the two counters across
  that task (sampled before its first op is sent and after its last reply).
  Also reported: aggregate = (sum over the 30 tasks) / 30, because a single
  task is only a few ticks and ticks are 10 ms.
- Cold: N_cold = 10 fresh processes, fresh HOME each, one shared
  NEXUS_HOME whose font seed is harvested by one untimed priming run first
  (so cold = seeded cold, the default product path). Per-task CPU = counters
  read after the task's last reply, before `exit` (everything the process and
  its Chrome tree burned from spawn to task done).
- Statistics: median is primary, with min and max; n is printed with every
  number. No p95/p99 claims at these n.
- Verdict: the BROWSER-GOAL row is judged on the COLD median total
  (nexus + Chrome tree), because a fresh-process task is the conservative
  case. The warm median total is reported on its own line. A warm-only pass
  is reported as "warm met, cold not met", never as the limit being met.
  If the cold median is > 1.0 CPU-s the result is "not met" with numbers.
- Before/after: each change is measured with this same protocol and the same
  command; numbers are reported per change.
- Exact command:
  `NEXUS_BIN=<native>/target/release/nexus NEXUS_CHROME_PATH=/home/claude/cft/chrome-linux64/chrome python3 reports/cpu-cost-proof.py`
  (env `CPU_COST_OUT` sets the raw JSON path; `CPU_COST_WARM_N` /
  `CPU_COST_COLD_N` exist only for smoke runs and are recorded in the JSON;
  claimed numbers use 30 / 10).
- Duplicate CDP enables in `ensure_ready`: governed by the ABBA
  pre-registration in docs/COLD-04.md (endpoint launchToReadyMs, n, decision
  rule and execution clearance there). This protocol does not create a new
  pre-registration for that change.

## Results (2026-12-21, after the freeze above; protocol unchanged)

Host: shared 4 vCPU box, other engineers running Chrome tests at the same
time (loadavg per run is in each raw JSON). Runner root -> nobody, sandbox
on, Chrome for Testing 159. Units: CPU-seconds per task, median [min-max].

| Run (raw JSON in reports/baseline-logs/) | binary | 1-min load | cold total (n=10) | warm total (n=30) | warm aggregate |
|---|---|---|---|---|---|
| `cpu-cost-baseline.json` (before any change) | 5fce0250… | 3.9-4.4 | 0.985 [0.85-1.19] | 0.12 [0.09-0.21] | 0.129 |
| `cpu-cost-trim.json` (trim on) | f42f8882… | 12.2-13.4 | 0.72 [0.54-0.93] | 0.11 [0.08-0.14] | 0.105 |
| `cpu-cost-trim-optout.json` (same binary, `NEXUS_NO_CPU_TRIM=1`) | f42f8882… | 10.2-11.6 | 0.93 [0.83-1.01] | 0.11 [0.08-0.13] | 0.106 |
| `cpu-cost-final.json` (trim on) | f42f8882… | 4.9-5.1 | 0.625 [0.50-0.80] | 0.12 [0.09-0.15] | 0.118 |
| `cpu-cost-final-optout.json` (same binary, opt-out) | f42f8882… | 4.0-4.6 | 1.065 [0.66-1.21] | 0.11 [0.06-0.16] | 0.105 |

- nexus process itself: median 0.00 CPU-s per task in every run (max 0.01;
  warm aggregate 0.002-0.003). Everything else is the Chrome tree. The
  suspected 25/10 ms polling sleeps in nexus do not show up as CPU: a sleep
  burns no CPU, and the whole nexus process is under one 10 ms tick per task.
- Verdict under the frozen rule (cold median total <= 1.0): **met** with the
  trim on this host (0.625 and 0.72 in two runs at load ~5 and ~12). The
  baseline sat right at the line (0.985, and 0.93 / 1.065 for the opt-out arm
  of the same binary), so the 1.37 in BROWSER-GOAL was not reproduced by this
  protocol; it was measured with a different, undocumented setup. Claim scope:
  this host, this fixture, this task, n=10 cold / 30 warm, Chrome 159. Not a
  quiet machine: BROWSER-GOAL §6 asks for a quiet machine, so a quiet-host
  rerun with the same command is still owed before the row is flipped.
- Same-binary on/off delta (the cleanest comparison, same load band):
  cold -0.21 CPU-s at load ~11-12 and -0.44 CPU-s at load ~4-5. Warm is
  unchanged (trim removes startup work, not per-task work).

### Change 1: Chrome launch trimming (native/src/cpu_cost.rs, hook in cdp.rs)

Where the cold CPU went (per-process breakdown, 5 cold tasks, baseline):
browser process ~0.37-0.50, renderers ~0.33-0.41 across 5 renderer processes
(2 of them component-extension renderers despite `--disable-extensions`),
network service ~0.08, zygotes ~0.05, GPU process ~0.03-0.04 CPU-s.
Ablation (same harness, ticks per cold task, two rounds each, load 4-11, so
direction only): none 96.6/92.4; component-extensions flag alone 80.6/97.0;
field-trial-config alone 74.6/82.4; both 71.2/66.2; full set 69.0/59.4.

Adopted switches: `--disable-field-trial-config`,
`--disable-component-extensions-with-background-pages`,
`--disable-component-update`, `--disable-breakpad`,
`--disable-domain-reliability`, `--metrics-recording-only`, plus features
`Translate,OptimizationHints,MediaRouter,DialMediaRouteProvider` merged into
the single `--disable-features=` argument (Chrome reads only the last one; the
eager-mode `DeferRendererTasksAfterInput` entry is preserved). Not adopted:
`--no-pings` and `--disable-client-side-phishing-detection` (web-visible /
safety-adjacent, and not needed for the number), and
`SpareRendererForSitePerProcess` off (saved ~5 ticks more per cold task but
costs latency on cross-site navigations; speed first).

Safety: the trim runs before `assert_launch_args_sandboxed`, which still
checks the final list; a test pins that the trimmed list passes the guard,
that adding `--no-sandbox` next to it is still refused, and that no trim
switch names sandbox / zygote / site isolation. Opt-out for A/B:
`NEXUS_NO_CPU_TRIM=1` (exactly "1").

Latency sanity (exploratory, not a claim): same binary, alternating
on/off/off/on, n=8 per arm, load 4-5, spawn -> task done wall: on 550 ms
median [427-644], off 600 ms [565-802]. No slowdown seen.

Tests (native/src/cpu_cost.rs): switches and features added when on;
untouched when off; merged into one `--disable-features` and idempotent;
sandbox guard still effective; env opt-out exactly "1"; and a Chrome test
(`cpu_trim_reaches_real_chrome_launch_in_chrome`, runs as nobody, prints a
skip on root) reading the real browser process `/proc/<pid>/cmdline`. It was
seen RED before the cdp.rs hook and GREEN after.

### Not done / open

- Duplicate CDP enables in `ensure_ready`: not changed. docs/COLD-04.md
  pre-registers that A/B (ABBA, endpoint launchToReadyMs, n, decision rule)
  and states that execution clearance comes from the owner directly; none was
  given in this slice, so it was not run and no number is claimed. Its CPU
  effect would be inside the Chrome tree and small next to the items above.
- Warm per-task CPU (~0.11 CPU-s) is ~65% `navigate` (a full document load in
  Chrome, ~7 ticks); discover/fill/extract ~0.5 ticks each, click ~2. No
  renderer is spawned per navigation (3 renderers stay live). Not optimised
  here; it is ~9x under the limit.
- Remaining cold floor is Chrome browser-process startup (~0.3 CPU-s) and the
  initial about:blank renderer; cutting those needs a warm pool
  (WARM-CONTEXT.md) or launching without a startup window, not flags.

## Rerun on the integration branch (2026-12-21 11:39 UTC, lead)
Same frozen protocol and command, release binary sha256 21daa112040b… built from `cee6570`
(claude/nexus-build-20261221), Chrome for Testing 159, nobody, sandbox on, 4 vCPU, no other agents running,
1-min load 1.70–1.76 during the cold runs. Raw: `reports/baseline-logs/cpu-cost-integration-cee6570.json`.
- Cold total CPU-s/task: median **0.57** [0.55–0.73], n=10 (limit 1.0: met on this host).
- Warm total CPU-s/task: median 0.08, n=30. nexus process: 0.00 median.
Still one cloud host and one fixture task; not a claim beyond that.
