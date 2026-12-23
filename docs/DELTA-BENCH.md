# DELTA-BENCH-01: paired delta-vs-full observation benchmark

Pre-registered 2026-12-19 (before any numbers were run) from the
NOVELTY-PROTOCOL-01 experiment design. This is the deterministic,
no-model slice of that design: scripted tasks, real Chrome, paired
arms. It measures **bytes**, not API tokens; the token claim stays
unproven until a model-in-the-loop run exists.

## Question

On multi-step tasks, does identity-based terse delta observation
send at least 50% fewer observation bytes than terse full-snapshot
observation at every step, with the client-side rebuilt view exactly
matching ground truth at every step?

## Arms (same binary, same Chrome, same scripted actions)

- **A: terse delta** — `discover {delta:true}` under `--terse`.
  First observation of each task is the reset/full patch and is
  counted; no step is excluded.
- **B: terse full** — plain `discover` under `--terse` every step.
  This isolates the delta effect (same encoding). A compact/full
  JSON arm would only widen the gap and is not the honest baseline.

Actions are driven by `#id` selectors, identical in both arms, so
neither arm's observation format can change the action sequence.
One session per arm is reused across tasks (navigation resets the
delta base, as in real use). Arms run sequentially with one live
Chrome at a time: two concurrent Chromes on the 1.5-shared-CPU VM
starved each other and the second session's navigations timed out
(measured during harness bring-up, before any valid numbers; the
same arm alone was clean). Pairing is by deterministic task.

## Task set (48 tasks, deterministic local fixtures)

Three categories × 16 parameter variants each:

1. **Form** — 6–21 fields filled one by one (observe after each),
   submit with a validation error appearing, fix, submit success.
2. **List/table** — 10–40 rows: filter (rows removed), sort reverse
   (pure reorder), paginate (row swap), one-row edit, append.
3. **Modal/tabs/SPA** — open modal (rows added), tab switch (rows
   replaced), toast appears/disappears, hash-route change, close.

Every task ends with a programmatic success check (extract of a
result marker equals the expected string) in both arms.

## Metrics

- Primary: total observation (discover reply) bytes per task, arm A
  vs arm B; aggregate reduction and per-task reduction distribution.
- Paired bootstrap 95% CI on aggregate reduction (10,000 resamples
  over tasks, fixed seed).
- Correctness gate: after every delta patch, the client view rebuilt
  per docs/DIFF.md must equal arm B's full-discover `(id, label)`
  sequence at the same step. Any mismatch is a correctness failure,
  reported as a bug, not averaged away.
- Secondary: total reply bytes (all ops), observation latency
  p50/p95 per arm, ref churn (distinct refs issued per task).

## Kill criteria (declared before running)

1. **Byte kill:** aggregate observation-byte reduction vs arm B
   below 50% ⇒ the "delta halves observation cost" claim is
   withdrawn; delta is then an optimisation, not a headline.
2. **Correctness kill:** any rebuild mismatch or either arm failing
   a task's success check ⇒ correctness claim withdrawn until fixed
   and re-run.
3. Per-category reductions are reported separately; a category
   below 50% is named, not hidden inside the aggregate.

## Honest scope limits (known before running)

- Bytes ≠ tokens. Terse encoding tokenisation is unmeasured.
- Scripted driver ≠ model. Comprehension/success-rate effects of
  terse delta on a real model are unmeasured here.
- Native discover does not emit `valuePreview`, so filled values are
  invisible in both arms' observations (paired-fair, but the agent
  must use extract to verify values).
- Local deterministic fixtures, not archived real pages or live
  sites. Fixture labels are short; real pages have longer labels,
  which should favour delta (unchanged rows cost 0) — unproven.
- Playwright/browser-use baselines (arms C/D of the novelty design)
  are not in this slice.

## Results (2026-12-19, Chrome 159, VM 1.5 shared CPU)

Raw: `reports/baseline-logs/delta-bench-01.json` (sha256
`c7dcca1e…27bdc`) + `-repeat.json`; harness `reports/delta-bench.py`.
Two full runs were **byte-identical** per task.

| scope | A delta bytes | B full bytes | reduction |
|---|---:|---:|---:|
| all 48 tasks | 171,653 | 588,849 | **70.9%** |
| form (16) | 37,901 | 263,764 | 85.6% |
| list (16) | 72,158 | 167,408 | 56.9% |
| modal/tabs (16) | 61,594 | 157,677 | 60.9% |

- Paired bootstrap 95% CI on aggregate reduction: **[65.4%, 75.7%]**
  — the pre-declared 50% byte kill criterion is **not** triggered,
  in aggregate or in any category. Weakest single task: 55.7%.
  Median per-task reduction 61.3%.
- Correctness gate: client rebuild from delta patches matched arm
  B's `(id, label)` sequence at **every** observation step of all
  48 tasks (0 mismatches); both arms passed 48/48 success checks,
  0 op errors.
- Ref churn: 1,520 distinct refs issued in arm A vs 8,528 in arm B
  (full discover re-issues refs every step; delta refs persist).
- Observation latency p50/p95: A 1.84/4.01 ms, B 1.87/3.70 ms
  (run 2: A 1.86/3.62, B 1.77/4.02) — delta costs no measurable
  latency here; the saving is bytes, not milliseconds.

Claim now supported, exactly this wide: *on 48 deterministic
multi-step fixture tasks, terse identity-delta observation sent
70.9% fewer bytes than terse full-snapshot observation, with exact
client-side state rebuild at every step.* Token reduction, model
comprehension, real-page generality, and Playwright/browser-use
comparison remain unmeasured (see limits above). List tasks are the
weakest category (56.9%) because filter/paginate replace most rows
— delta cannot save what genuinely changed.
