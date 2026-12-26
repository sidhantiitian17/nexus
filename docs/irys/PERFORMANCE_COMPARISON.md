# Section 18 Deterministic Performance Comparison

All timings are local, deterministic, zero-model measurements (`5` runs per target, linear interpolation type-7 percentiles) collected on Linux `6.8.0-1060-aws` (`x64`), `2` vCPUs (`Intel(R) Xeon(R) Processor`), `7,932 MiB` RAM, Node.js `v24.22.3`, Python `3.12.16`.

> **Important:** Process lifecycles and operation semantics differ across targets. Do **not** compare cold-spawn per-command CLI latency directly against warm persistent stdio MCP latency or in-process Python calls without accounting for process spawn, runtime startup, and work differences.

## Summary Table (5 Runs per Target)

| Target | Lifecycle | Ops/run | Wall p50 (ms) | Wall p95 (ms) | Wall min–max (ms) | Op p50 (ms) | Op p95 (ms) | Total Payload Mean (B) | Primary Summary Mean (B) | Disk Mean (B) | Peak RSS Max (KiB) |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `nexus-baseline-cli` | Cold spawn per op | 17 | `326.381` | `384.623` | `237.227–395.248` | `17.169` | `29.380` | `7,435` | `681` | `3,579` | `6,912` |
| `nexus-mcp-cli` | Cold spawn per op | 17 | `341.313` | `468.387` | `327.452–472.941` | `20.064` | `33.134` | `8,288` | `681` | `3,579` | `6,912` |
| `nexus-mcp-mcp` | Persistent stdio (2 writers + 1 reader) | 18 | `213.312` | `229.389` | `140.110–233.076` | `4.866` | `13.035` | `8,755` | `702` | `3,579` | `8,072` |
| `irys-blackboard-mcp` | Persistent stdio (1 server + 1 restart) | 16 | `2,770.057` | `2,875.501` | `2,560.940–2,897.499` | `11.405` | `81.542` | `16,713` | `1,690` | `9,922` | `90,808` |
| `irys-python-blackboard` *(component only)* | In-process Python (no RPC, no lock) | 12 | `12.558` | `12.895` | `1.343–12.943` | `0.019` | `2.517` | `757` | `N/A` | `5,433` | `20,992` |

*`nexus-baseline-mcp` is omitted from timings because the baseline binary does not expose `--research` MCP flags (`UNSUPPORTED_BY_BINARY`).*

## Observations (Measured Only — No Extrapolation)

### 1. Nexus Baseline CLI vs `nexus-mcp` CLI (same cold-spawn lifecycle)
- Primary digest size (`681` B) and on-disk store size (`3,579` B) are **byte-for-byte identical** across all 5 runs.
- Total payload bytes across 17 CLI calls rose from `7,435` B (`nexus-baseline-cli`) to `8,288` B (`nexus-mcp-cli`, `+853` B). Direct inspection confirmed `nexus-mcp` includes structured `error.details.nextStep` hints on refusal responses.
- Wall-clock p50 was `326.381` ms vs `341.313` ms (overlapping min–max ranges: `237.2–395.2` ms vs `327.5–472.9` ms; `n=5` on a shared 2-vCPU VM). No performance regression or improvement claim is justified from this sample.
- Peak RSS (single `/usr/bin/time -f '%M'` probe on `ledger digest`) was `6,912` KiB for both binaries.

### 2. Nexus CLI vs Nexus Persistent Stdio MCP (`nexus-mcp` same binary)
- Keeping persistent stdio processes open (2 launcher-pinned writers + 1 read-only restart reader) lowered wall-clock p50 from `341.313` ms to `213.312` ms and per-op p50 from `20.064` ms to `4.866` ms, while disk footprint remained identical (`3,579` B).
- Note that `nexus-mcp-mcp` executed `18` calls (adds `nexus_research_status`) vs `17` CLI calls; it measures inner MCP `content[0].text` bytes (`8,755` B) rather than outer JSON-RPC framing.
- Peak `VmHWM` across the persistent Rust MCP processes was `8,072` KiB (vs `6,912` KiB for a single CLI invocation).

### 3. Native Rust MCP (`nexus-mcp-mcp`) vs Node.js Reference (`irys-blackboard-mcp`)
- Both use persistent stdio JSON-RPC sessions and include a process restart + reload inside the timed wall clock (`2` writers + `1` restart reader for Nexus; `1` server + `1` restart server for IRYS).
- End-to-end wall-clock p50 was `213.312` ms (`nexus-mcp-mcp`) vs `2,770.057` ms (`irys-blackboard-mcp`), with `op p50` `4.866` ms vs `11.405` ms and `op p95` `13.035` ms vs `81.542` ms.
- Peak `VmHWM` was `8,072` KiB (`nexus-mcp-mcp`) vs `90,808` KiB (`irys-blackboard-mcp`, Node.js runtime + loaded SDK dependencies).
- Disk footprint was `3,579` B (`nexus-mcp-mcp`, HMAC-chained ledger + synthetic extracts) vs `9,922` B (`irys-blackboard-mcp`, blackboard state + snapshot JSON).
- Primary readiness payload size was `702` B (`nexus_research_digest`) vs `1,690` B (`bb_convergence`), though their schemas differ (Nexus returns fact counts + bounded items; IRYS returns full critical signal objects, disputed entry objects, and partially read document metadata).
- **Important workload asymmetry:** IRYS stores full synthetic document text and generates a snapshot file (`bb_snapshot`) plus synthesis output (`bb_synthesis`) during the timed run, whereas Nexus validates pre-seeded extract hashes and returns bounded digest/status views without full document storage or synthesis rendering. These differences mean wall-clock and byte ratios must not be extrapolated to future Nexus builds that add document coverage, signals, synthesis, or visualization.

### 4. IRYS Python `Blackboard` Component (`irys-python-blackboard`)
- In-process pure-stdlib Python calls completed in `12.558` ms p50 (`op p50 = 0.019` ms; `min = 1.343` ms, `max = 12.943` ms) with `20,992` KiB self peak RSS (`ru_maxrss`) and `5,433` B snapshot JSON.
- This excludes process startup, IPC/JSON-RPC serialization, file locking, cryptographic verification, and LLM calls; it is **not** comparable to full MCP server timings.

## Measurement Methodology Notes

- **Wall clock:** `process.hrtime.bigint()` (Node) / `time.perf_counter()` (Python), measured from start of workflow through restart recovery reload; excludes the isolated clean-board readiness probe and `/usr/bin/time` RSS probe.
- **Peak RSS:** Kernel `/proc/<pid>/status` `VmHWM` sampled before closing persistent stdio servers; `/usr/bin/time -f '%M'` on one `ledger digest` invocation for CLI targets; `resource.getrusage(RUSAGE_SELF).ru_maxrss` for Python.
- **Percentiles:** Linear interpolation (type 7) over `n` sorted samples.
- **Raw data:** Full per-run timings and probe outputs are stored in `benchmarks/results/section18/raw-runs.json`, aggregated stats in `benchmarks/results/section18/summary.json`, and tabular metrics in `benchmarks/results/section18/metrics.csv`.
