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
