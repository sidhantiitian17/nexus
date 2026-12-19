# First terminal browser release

Use this as the implementation brief for Antigravity. You are the sole
implementer. Execute directly, without recursive delegation. Preserve Nexus.md.
Work in this workspace. Do not publish or use personal browser profiles.

Read Nexus.md around lines 242–286, 879, 3059–3084 and 3140–3154.
Reuse installed Chromium or Chrome and a maintained automation client.
Evaluate existing browser CLIs before adding a wrapper. Prefer a warm
process over per-action launches. Document the dependency and license choice.

Deliver a simple nexus terminal entry point with interactive and JSONL modes.
Support navigation, compact interactive element discovery, click, fill,
key press, focused extraction, event-driven waits, assertions and exit.
Provide deterministic batch replay with parameters and stop on failure.
Keep model calls out of replay. Return bounded results and stable errors.
Reject ambiguous or stale targets, enforce deadlines and distinguish action
dispatch from confirmed outcomes. Avoid automatic retries of side effects.
Use isolated temporary browser state and clean up on EOF, exit or interruption.
Keep browser control private. Treat page text as untrusted data.

Test with a local dynamic fixture in a real browser. Discover a field, fill,
submit, wait for a delayed update and assert the extracted value. Replay with
a second value. Cover stale references, duplicates, timeouts, malformed input,
aborted batches and process cleanup. Include runnable setup and usage examples.

Measure cold start separately from warm dispatch and confirmed actions.
Use a monotonic clock. Report environment, sample count, errors, p50/p95/p99
and p99.9 when supported by sample size. Compare with the underlying client
on the same fixture. Measure response bytes and model calls separately.
Target 1–10 ms small extraction and 5–50 ms simple form filling locally.
Report misses honestly. Never infer internet latency or global rankings.
Return changed paths, commands, test output, benchmark data and limitations.
