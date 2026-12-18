# Browse comparison on 17 December 2026

One Linux x86-64 host, Chrome 158.0.8127.88, Playwright Core 1.66.0 and the detached [Browse source](https://github.com/anomalyco/browse/tree/634445343fa56ea359527c35412cd7aec0c97e50). All observations below are local samples. No public service or human account was accessed. Timing values are nearest-rank P50 / P95 / P99 / P99.9 when at least 2 / 20 / 100 / 1000 valid samples were available. A single run with 1000 samples gives a fragile P99.9 estimate.

## Stock command front ends

| Measure | Nexus | Browse MCP | Playwright JSONL wrapper |
|---|---:|---:|---:|
| Executable bytes | 1,662,704 | 12,347,680 | 124,909,296 (Node) |
| Idle / after requests, KiB RSS | 2924 / 2924 | 6392 / 6472 | 56508 / 63968 |
| Spawn through ping, µs, 5 | 1446.6 | 1689.0 | 58107.2 |
| Warm ping, µs, 1000 | 33.39 / 71.34 / 98.18 / 185.72 | 22.26 / 35.64 / 68.80 / 124.51 | 222.85 / 300.61 / 360.50 / 597.75 |
| Four-client batch, µs, 200 | 79.28 / 119.09 / 147.86 | 46.32 / 85.00 / 110.33 | 435.55 / 649.67 / 900.80 |
| Ping reply bytes / tokens | 267 / 88 | 39 / 16 | 73 / 24 |

bench/competitive.py times a request through encoding, stdio, client handling and decoding. Four processes each receive one request before all four results are collected. These clients answer ping locally. Browse uses its real MCP ping handler without a handshake or connected extension. No stock relay was opened. The later [isolated stock run](../bench/STOCK.md) measures the relay separately. Node size excludes packages. All sizes exclude Chrome. Connector RSS comes from Linux smaps_rollup, excludes children and includes shared mappings. Upstream size and memory claims cannot be confirmed for this build.

## Real browser component comparison

| Operation in ms | Nexus | Browse driver adapter | Direct Playwright |
|---|---:|---:|---:|
| Cold process through fixture title, 3 | 681.00 | 1500.74 | 1761.49 |
| Warm status read, 100 | 0.547 / 0.686 / 1.308 | 0.472 / 0.575 / 0.618 | 6.160 / 7.457 / 9.449 |
| Semantic discovery, 30 | 2.676 / 3.236 | 1.135 / 1.544 | 10.263 / 12.961 |
| Verified four-command form, 20 | 54.089 / 58.428 | 24.679 / 25.376 | 113.558 / 125.303 |
| Browser-ready / post-workflow client RSS, KiB | 3088 / 3156 | 4392 / 4748 | 128924 / 144000 |
| First read bytes / tokens | 199 / 66 | 7 / 3 | 125 / 38 |
| First discovery bytes / tokens | 920 / 272 | 1004 / 275 | 734 / 216 |
| First workflow bytes / tokens | 733 / 252 | 31 / 11 | 391 / 122 |

bench/driver_comparison.py rotates order across the three clients. Each gets a disposable profile and the same fixture with a 20 ms delay. The workflow fills, clicks, waits for ready and verifies submitted text. Monotonic timing covers sending through parsed replies. Validation happens after the timer. Each client uses private Chrome debugging pipes with native sandboxing. Playwright uses chromiumSandbox enabled. The cold measurement includes private environment preparation. Browse waits for load while the others request DOMContentLoaded.

The adapter in bench/browse-driver builds the actual browse-cdp CdpTabDriver and browse-page TabPage capture helper against a Nexus pipe. The transport supports one static document with no subframe routing, live event pump input, extension, relay, pairing or account. It uses fixed isolated-world expressions for a known form and returns bare values. Its direct DOM writes and clicks bypass the cost of locator resolution and actionability, and its discovery omits final reference registration. These results cannot rank the complete products. The stock Linux conformance launcher would disable Chrome sandboxing and open a debugging port, so it was excluded.

Nexus's first selector-read P50 was 2.212 ms. A single guarded isolated-world read reduced it to 0.545 ms on the next run and 0.547 ms on the final run. This optimization applies to CSS extraction. A separate paired run in native-paired-final.json measured confirmed fill P50 of 3.598 ms with Nexus and 10.920 ms with Playwright. Compact replay reduced 2377 bytes to 207 bytes with equal extracted text. A six-control unchanged discovery reduced 911 bytes / 269 tokens to 298 bytes / 103 tokens. Token counts use o200k_base on the exact UTF-8 reply lines including delimiters. Timing fields can change token counts. The benchmark includes no inference requests.

Two simultaneous browser clients used different localStorage values on the same origin. All 100 batches returned the correct independent values. Excluding 10 batches used to sample aggregate active client RSS, the 90 paired reads took 0.458 / 0.579 ms for Nexus and 5.616 / 7.578 ms for Playwright. Median combined active client RSS was 6208 / 282936 KiB respectively. Eight additional negative or redaction checks passed on Nexus. This covers the tested fixtures only.

## Isolated costs

Synthetic release microbenchmarks from native/examples/cost.rs, 10000 samples in µs. JSON parse and stub dispatch took 0.871 / 0.932 / 1.092 / 1.613. Response serialization took 0.380 / 0.651 / 0.692 / 3.446. Private Unix socket echo took 16.422 / 27.162 / 35.739 / 61.098. The socket test is a separate echo workload. Do not subtract it from end-to-end results.

## Reproduction

Check research/BROWSE_COMMIT against git -C research/browse rev-parse HEAD. Use the project Rust environment from scripts/native-build.sh. Build Nexus with bash scripts/native-build.sh --locked. Set CARGO_TARGET_DIR to the absolute .nexus/runtime/browse-target path for the next two cargo builds. Keep the upstream checkout unchanged. Review the checkout and lockfiles before running any build.

```sh
cargo build --locked --release -p browse --manifest-path research/browse/rust/Cargo.toml
cargo build --locked --release --manifest-path bench/browse-driver/Cargo.toml
python3 -m pip install --only-binary=:all: --target .nexus/runtime/tokens tiktoken==0.14.0
python3 bench/competitive.py
python3 bench/driver_comparison.py
python3 bench/isolated_sessions.py
node bench/native-oracle.mjs
bash scripts/native-cost.sh
```

Run without Python optimization so checks remain active. Evidence in .nexus/runtime/logs includes competitive-final.json, driver-before.json, driver-comparison.json, driver-final.json, isolated-sessions.json, native-paired-final.json, cost-final.json and probe-final.json. No upstream binary is shipped.
