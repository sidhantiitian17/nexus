# Predeclared gates for lanes 5 and 6 (frozen before any measurement)
Common: release binary, sha256 recorded; Chrome /opt/google/chrome/chrome sandbox ON; run as nobody; loopback fixture; condition order randomized with seed 20261221; every sample kept (no outlier removal); failed samples count as failures; load average and free RAM recorded.
## Lane 6: Condition F, always-warm daemon
Unit: from request write to the validated result of ONE task = navigate to a fresh fixture URL + extract one unique token, wrong token = failure.
Conditions: A cold (new nexus process + new Chrome per task); F always-warm (one long-lived nexus --jsonl process with Chrome already up, state reset between tasks). n = 30 each, interleaved.
KEEP F only if ALL: failures 0/30 in F; stale-state/cross-task leakage 0 (cookie, localStorage and DOM canaries from the previous task absent); F p50 <= 150 ms; F p95 <= 300 ms; p50 speedup A/F >= 3x; idle CPU of the warm process tree <= 2% of one core over 10 s; idle PSS <= 400 MB. Otherwise KILL (report which failed). Thresholds do not move after data.
## Lane 5: cost
Same 40 tasks (effect families, Dream-100) in three modes: P gated parallel jobs 4; S gated sequential jobs 1; N naive baseline (one fresh cold nexus process per task). 3 repeats of P, 1 or more of S and N.
Metrics per task: request+response bytes at the agent boundary (stdin spec + stdout), estimated tokens = bytes/4 (labelled ESTIMATE, not a tokenizer), wall ms, CPU-seconds of the tree, peak PSS per worker.
"Negligible" holds only if ALL for P: est. tokens per task (spec+output) <= 1000; CPU-seconds per task <= 1.0; peak PSS per worker <= 400 MB; zero LLM calls inside nexus; oracle PASS 40/40, foreign 0, dup 0. Otherwise the claim is killed. No rupee figure unless derived from a cited price.

## Rerun2 addendum (2026-12-22, written BEFORE any rerun2 measurement)
Same Lane 5 protocol, thresholds, seeds (condition order seed 20261221, fixture seed 20261220), condition set (P jobs4/per-origin2 x3, S jobs1/per-origin1 x1, N naive cold x1), 40 effect-family tasks, and time limits as cost-bench.py above (total 900s, P 240s, S 300s). Nothing above moves.
Adaptations declared upfront, measurement-neutral only: (1) fresh release binary built from the current tree (post CPU-DECOMP-01 warm-pin dispatch and avatar lip-pose code), sha256 recorded in cost.json; no old /tmp binary reused. (2) Bench staged in a /tmp directory and run as nobody (root cannot read nobody Chrome smaps_rollup, PSS would be null; same staging as rerun1), results copied back to reports/cost-rerun2-20261222/cost.json. (3) Loadavg/free RAM recorded at start; if load rises mid-run the numbers stand with an honest note, no hiding.
Single full run counts: once any condition produces numbers, all are kept and the run is not repeated to improve a number. Only a setup failure before any condition completes (no task numbers produced) may be fixed and restarted, with the invalid artifact kept and labelled.
