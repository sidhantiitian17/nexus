# Test-driven evidence

The integration tests were written against an intentionally empty implementation before the parser, factor calculation, and simulator were filled in. The first run was red: 6 of 8 integration tests failed (CSV parsing, factor availability, next-open fills, split reporting, ablation rows, and duplicate-date rejection). Two superficial checks passed; the weak stop-gap assertion was replaced with a deterministic gap fixture that checks the exit date, reason, and realized loss. After implementation, all 13 regression tests passed.

Coverage includes CSV selection and validation, future-row independence of a factor snapshot, next-session open fills, explicit round-trip costs, exact AAPL date and holdout boundaries, monthly reconciliation across position changes, stop-first handling when both barriers touch, overnight stop gaps, report metrics, and one-factor ablations.

Final command and result are recorded in the task response; tests were run offline with the included data.
