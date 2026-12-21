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
