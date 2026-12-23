# Native browser measurements

See [Phase 4 measurements](bench/PHASE4.md) for the current release.

See [Phase 3](bench/PHASE3.md) for the current workspace results.

See [the guarded A/B/C comparison](bench/ABC.md) for the frozen variants.
The [separate stock Browse benchmark](bench/STOCK.md) runs the MCP connector,
relay, extension and real browser using the approved isolated network.
The earlier measurements below use different timing runs and adapters.

The [latest source-pinned comparison](research/MEASUREMENTS.md) covers the
optimized workspace build, stock Browse MCP, the Browse driver adapter and
Playwright. The measurements below describe earlier builds.

## Previous browser comparison

Chrome 158.0.8127.88 on a local fixture. Matched JSONL clients timed
from request to parsed reply, including launch for cold navigation.
Warm pairs alternate execution order. Values in ms are P50 / P95 / P99.
Small samples omit unsupported tails. No browser P99.9 estimate.

| Workload | Pairs | Rust CDP | Playwright |
|---|---:|---:|---:|
| Cold navigation | 3 | 1514.50 | 2463.79 |
| Confirmed fill | 100 | 4.97 / 10.62 / 11.01 | 15.56 / 30.40 / 31.89 |
| Text extraction | 100 | 3.37 / 7.30 / 7.43 | 8.79 / 18.54 / 18.90 |
| Discovery | 30 | 6.44 / 6.88 | 27.66 / 32.31 |
| Dynamic form | 20 | 60.63 / 66.88 | 118.14 / 140.88 |

Zero observed errors. Native replay output fell from 2375 to 207 bytes
(91.3%). Ordinary native replies were larger than the oracle's. These
are byte counts. No tokenizer or external websites were measured.
Evidence in .nexus/runtime/logs/native-oracle-latest.json.

Synthetic release microbenchmarks in microseconds, 10000 samples after
1000 warmups. These isolate costs outside the actual browser request path.

| Component | P50 | P95 | P99 | P99.9 |
|---|---:|---:|---:|---:|
| JSON parse and stub dispatch | 0.951 | 1.042 | 1.152 | 1.262 |
| Response serialization | 0.391 | 0.421 | 0.451 | 0.501 |
| Unix socketpair echo RTT | 26.541 | 31.600 | 43.243 | 101.133 |

Evidence in .nexus/runtime/logs/native-cost.json. No target is a measurement.

## Isolated systemd service measurements

Verified under `nexus-host-benchmark.service` and `nexus-host-browserStages.service`
(`bash scripts/native-deploy.sh`, zero errors, `chromiumSandbox: true`).
Evidence in `.nexus/runtime/logs/native-deploy-status.jsonl`.

- `nexus-host-benchmark.service`: cold start `133.726` ms; confirmed fill P50/P95
  `9.705 / 41.495` ms (25 samples); text extraction P50/P95 `6.663 / 36.681` ms
  (25 samples); `targetBudgetsPassed: true`.
- `nexus-host-browserStages.service`: cold startup P50 `3790.357` ms (3 launches);
  confirmed fill P50/P95 `9.381 / 40.467` ms (20 samples); text extraction P50/P95
  `6.303 / 7.478` ms (20 samples); discovery P50/P95 `5.809 / 33.438` ms (20
  samples); end-to-end wall latency P50 `220.709` ms (5 runs).

## Historical JavaScript protocol measurements

Linux x64, Ryzen 5 5600H, Node 22.23.5. Warm JSONL round trips through
the spawned CLI with an in-memory mock. 1,000 samples each, zero errors.
All times in milliseconds, measured with a monotonic clock.

| Request | p50 | p95 | p99 | p99.9 |
| --- | ---: | ---: | ---: | ---: |
| Fill | 0.0760 | 0.1159 | 0.2360 | 0.4851 |
| Extract | 0.0795 | 0.1205 | 0.1718 | 0.3706 |

Median fill response was 172 bytes. Mock CLI startup measured 323.97 ms
before review and 34.25 ms after lazy loading, one observation each.
See .nexus/runtime/logs/bench.json and review-bench.json.

Chrome launch failed. Browser startup, page actions, and direct Playwright
baseline remain unmeasured. No token count or speed ranking was established.

## Replay output size

The seven-step mock search replay produced 2,814 bytes normally and 202
with --compact, including the newline. This saved 92.82% of stdout bytes
in one comparison. See .nexus/runtime/logs/compact-bytes.txt.

The repeat run returned 2,815 bytes normally and 202 compact (92.82%
smaller). Both completed seven steps with identical step 6 extraction
and zero model calls. Normal output includes variable timings. The real
fixture failed on browser launch. See .nexus/runtime/logs/resume-bytes.json.

## Combined regression run

The protocol-only CLI run measured 1,000 mock round trips per operation with
zero errors. Fill p50/p95/p99 was 0.0762/0.1103/0.2036 ms. Extract measured
0.0793/0.1188/0.2238 ms. The full run exited 1 on Chrome launch. See
.nexus/runtime/logs/combined-protocol.json and combined-full.json.

## After response validation

The latest mock CLI run checked response IDs and setup replies. Each row
has 1,000 samples and zero errors. Times are in milliseconds.

| Operation | p50 | p95 | p99 | Median reply bytes |
| --- | ---: | ---: | ---: | ---: |
| Fill | 0.0927 | 0.1201 | 0.2020 | 172 |
| Extract | 0.0975 | 0.1299 | 0.2207 | 206 |

See .nexus/runtime/logs/bench-review-protocol.json. The legacy responseBytes
field aliases fillResponseBytes. Read extractResponseBytes for extraction.

## Isolated measurements

Run `node bench/stages.js --protocol-only` for the following four measurements.
Linux x64, Node 22.23.5, 2,000 observations per row, zero errors.
Values are microseconds, converted from the millisecond JSON report in
.nexus/runtime/logs/release-bench-stages.log.

| Operation | P50 | P95 | P99 | P99.9 |
| --- | ---: | ---: | ---: | ---: |
| Warm executor ping | 1.4 | 1.8 | 6.3 | 33.4 |
| 64-byte child pipe round trip | 39.3 | 54.0 | 120.8 | 324.4 |
| JSON command encoding | 0.4 | 0.9 | 2.4 | 5.7 |
| JSON command decoding | 0.8 | 1.5 | 3.3 | 10.5 |

The ping includes validation and executor dispatch. The pipe test includes
child scheduling and byte echo. Each row uses an independent timer. Adding
these percentiles would not estimate end-to-end latency. The tail estimate
at P99.9 relies on only a few observations.

The earlier nested JavaScript run recorded zero valid browser
samples in .nexus/runtime/logs/stages-review-full.json. Cold startup includes
launch, context and page creation, DOMContentLoaded and title read. Warm
execution times a confirmed fill and text read. Semantic extraction times
interactive element discovery. End-to-end starts before CLI spawn and ends
after verified extraction, exit and child close, including the fixture delay.
Only report P50/P95/P99/P99.9 after 2/20/100/1,000 valid samples respectively.

Engineering targets for small local extraction and confirmed fill remain
1–10 ms and 5–50 ms. Neither target is verified by the protocol measurements.
