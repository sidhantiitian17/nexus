# AI log

- AI was used to turn the hackathon brief into factor definitions, risk rules, backtest tests, and explanatory documentation; to review the existing Nexus trading code; and to locate a public daily OHLCV sample.
- AI first implemented a report formatter that applied string precision to dollar labels, truncating `$10,000.00` to `$$1`. The CLI output review caught it; the formatter was corrected and the full report regenerated.
- AI's first month report calculated the prior month's mark using the position after the new session's trade. The parent review identified the boundary error; the simulator now snapshots the previous close before processing the new month, and a regression test checks that monthly net reconciles to period net.
- AI initially tested a stop-gap path with a non-informative nonnegative assertion. That test was replaced by a deterministic gap fixture which verifies next-open stop execution and reports a realized loss above the planned risk cap.
- AI proposed relying on an external market-data endpoint during runs. That was rejected in favor of a checked-in AAPL-only CSV subset, an offline CLI, and explicit data-source uncertainty.
- AI's first monthly output omitted development-month rows and final liquidation charges from the last risk check. Both were added; monthly rows now reconcile to net after final liquidation.
- Holdout ablations are reported as evidence only. Their outcomes were not used to tune the rules or pick thresholds.
- The holdout was run while validating the finished simulator and report; its metrics were visible during implementation review. The strategy thresholds were fixed before that run and were not adjusted from holdout results. Treat this as an untouched-by-tuning chronological test, not as a data set hidden from the implementer.
