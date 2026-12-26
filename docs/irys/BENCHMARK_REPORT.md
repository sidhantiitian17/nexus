# Section 18 Comparative Benchmark Report

## Scope

This report covers **Section 18 (Fair Comparative Benchmarks)** executed solely as a deterministic, standalone, offline harness using synthetic data (`Service North vs Service South`).

- **No production source edits** were made.
- **No LLM/model calls, paid APIs, network services, or private data** were used (`model_calls = 0`, `token_consumption = null`, `cost_usd_per_task = $0.00`).
- **No offensive testing** was performed.
- **Model-dependent evaluations** (end-to-end research intelligence, answer quality, live autonomous swarms): **`NOT_RUN`** (requires authorized model providers and identical model/temperature/prompt/context budgets).

## Targets Evaluated (5 Runs Each)

| Target ID | Revision / Provenance | Artifact SHA-256 / Version | Transport & Lifecycle | Status |
|---|---|---|---|---|
| `nexus-baseline-cli` | `b7f1b6b-equivalent` (prompt-stated; `.git` worktree metadata unreadable in sandbox) | `a57755ad1a793480a9f1a48c3e4136151acde474aeb1c0f88a5cc0ecf69633b9` (`16,535,240` B) | CLI (`nexus ledger ...`), cold spawn per command | **Measured (5/5 runs)** |
| `nexus-baseline-mcp` | `b7f1b6b-equivalent` | same as above | Stdio MCP (`--mcp --research`) | **`UNSUPPORTED_BY_BINARY`** (exited code `2`; research MCP flags absent) |
| `nexus-mcp-cli` | `nexus-mcp-release` (`.git` worktree metadata unreadable in sandbox) | `c8feba330f39e3893d502de9f30e86ea16ff32bebcbcc1ccbea907581cf929e4` (`16,614,200` B) | CLI (`nexus ledger ...`), cold spawn per command | **Measured (5/5 runs)** |
| `nexus-mcp-mcp` | `nexus-mcp-release` | same as above | Persistent stdio MCP (2 pinned writer sessions + 1 read-only restart session) | **Measured (5/5 runs)** |
| `irys-blackboard-mcp` | `df4904836f9132288ecc110192798d59ab00f943` (`git rev-parse HEAD` verified) | `@iqidis/blackboard-mcp` `package.json`: `0.2.4`, `package-lock.json` root: `0.2.0` | Persistent stdio MCP (1 Node.js server + 1 restart server) | **Measured (5/5 runs)** |
| `irys-python-blackboard` | `df4904836f9132288ecc110192798d59ab00f943` (`git rev-parse HEAD` verified) | Python `3.12.16`, `src.swarm.blackboard.Blackboard` only | In-process Python (no RPC, no locking, no full swarm) | **Component-only (5/5 runs)** |
| Full IRYS Python swarm engine | `df4904836f9132288ecc110192798d59ab00f943` | `src.runner`, `src.bench`, `src.mcp_server`, `check_convergence` step 3 | N/A | **`BLOCKED`** offline (13 missing external packages + requires live LLM provider) |

Follow-on Nexus candidate binaries (e.g., future coverage, signals, convergence, synthesis, or integration builds) are supported via `--candidate` or `--candidate-label`/`--candidate-bin`/`--candidate-rev`/`--candidate-modes` without modifying the harness.

## Existing Reference Harness Verification

Before running the comparative suite, the existing pinned golden reference harness was executed offline across 3 isolated stdio captures:

- Command shape: `node benchmarks/reference/irys-blackboard/run-reference.mjs --source-repo <IRYS_SOURCE_REPO> --offline --repeat 3`
- Upstream package audit: `installScripts=0`, `bindingGyp=0`, `missingIntegrity=0`, `lockScripts=0`
- Upstream test suite (`npm test` in isolated `CLAUDE_PROJECT_DIR`): **`50 passed, 0 failed`**
- Determinism: **3/3 identical normalized captures** covering all 14 tools; all 5 golden fixture files matched byte-for-byte.

## Section 18 Functional & Correctness Metrics

| Metric | `nexus-baseline-cli` | `nexus-mcp-cli` | `nexus-mcp-mcp` | `irys-blackboard-mcp` | `irys-python-blackboard` (component) |
|---|---:|---:|---:|---:|---:|
| Task success rate | `1.000` (5/5) | `1.000` (5/5) | `1.000` (5/5) | `1.000` (5/5) | `1.000` (5/5) |
| Citation / evidence bar | HMAC-chained SHA-256 extract | HMAC-chained SHA-256 extract | HMAC-chained SHA-256 extract | Unverified syntactic locator | Unverified syntactic locator |
| Unsupported / unverified claim rate (negative probe) | `0.000` (refused) | `0.000` (refused) | `0.000` (refused) | `1.000` (accepted) | `1.000` (accepted) |
| Duplicate claim rejection rate | `1.000` | `1.000` | `1.000` | `N/A` (no claims/leases) | `N/A` |
| Duplicate signal rejection rate | `N/A` (no signals) | `N/A` (no signals) | `N/A` (no signals) | `1.000` | `1.000` |
| Duplicate corroboration rejection | `1.000` | `1.000` | `1.000` | `N/A` | `N/A` |
| Self-corroboration refusal rate | `1.000` | `1.000` | `1.000` | `0.000` (no gate) | `N/A` |
| Same-host corroboration refusal rate | `1.000` | `1.000` | `1.000` | `0.000` (no gate) | `N/A` |
| Research document coverage tracking | `0.000` (not supported) | `0.000` (not supported) | `0.000` (not supported) | `1.000` | `1.000` |
| Contradiction / dispute detection | `1.000` | `1.000` | `1.000` | `1.000` | `1.000` |
| Empty-board false-ready rate | `0.000` (`ready=false`) | `0.000` (`ready=false`) | `0.000` (`ready=false`) | `1.000` (`converged=true`) | `1.000` (gates 0–2 only) |
| Blocked-board false-ready rate | `0.000` | `0.000` | `0.000` | `0.000` | `0.000` |
| Clean-board ready rate | `1.000` | `1.000` | `1.000` | `1.000` | `1.000` |
| Combined incorrect readiness rate (3 checks/run) | `0.000` (0/15) | `0.000` (0/15) | `0.000` (0/15) | `0.333` (5/15) | `0.333` (5/15) |
| Recovery after restart | `1.000` | `1.000` | `1.000` | `1.000` | `1.000` (JSON snapshot reload) |
| Model calls / tokens / cost | `0` / `null` / `$0` | `0` / `null` / `$0` | `0` / `null` / `$0` | `0` / `null` / `$0` | `0` / `null` / `$0` |

## Nexus MCP Security Probe (`nexus-mcp-mcp`)

- Default `--mcp`: `0` `nexus_research_*` tools exposed.
- Read-only `--mcp --research`: `3` research tools exposed (`51` total tools); write attempt refused with `RESEARCH_AGENT_REQUIRED`.
- Read-write `--mcp --research --research-agent <id>`: `9` research tools exposed (`57` total tools); spoofed `agent` argument rejected with JSON-RPC `-32602`.
- Human-only approval invariant: `consent_approve` refused with `CONSENT_HUMAN_ONLY`.

## Limitations & Fairness Notes

1. **Different feature scopes (not apples-to-apples):** Nexus implements atomic scope leases, HMAC-chained extract binding, same-agent/same-host corroboration checks, and hard empty-ledger gating, but does **not** yet implement document/section read coverage, general signals, or dispute resolution. IRYS Blackboard MCP implements document/section read coverage, signal deduplication, synthesis inputs, Mermaid diagrams, and HTML export, but does **not** implement scope leases, extract hash verification, or independent corroboration gates.
2. **Empty-board readiness nuance:** `irys-blackboard-mcp` returned `converged: true` immediately after `bb_create` (0 documents, 0 entries, 0 signals). Similarly, deterministic gates 0–2 of Python `src/swarm/convergence.py` do not block on an empty board (and do not block on disputed entries without an open critical signal). In full IRYS execution, step 3 invokes an LLM adversarial check which was not run here.
3. **Synthetic extract seeding:** Production Nexus intentionally refuses loopback citation URLs (`127.0.0.1`, `localhost`) and has no extract-registration CLI. The harness seeds HMAC-chained synthetic `.example` records inside isolated temp `NEXUS_HOME` directories using the exact format verified by `native/tests/research_mcp.rs`. End-to-end live browser extraction into the ledger was **not** executed here.
4. **No model-level claims:** These deterministic checks do **not** measure real-world research accuracy, semantic citation faithfulness, paraphrase deduplication, or LLM token savings. No claim of overall superiority is made.
5. **Unverified Git SHAs for Nexus binaries:** Inside this sandbox, the `.git` worktree pointer files for the Nexus worktrees were unreadable. Exact binary SHA-256 digests and sizes are recorded instead of unverified commit SHAs.
6. **Missing Python dependencies:** The full IRYS Python swarm engine requires 13 external packages not present in the offline Python 3.12 runtime (`google.genai`, `anthropic`, `openai`, `pdfplumber`, `openpyxl`, `markitdown`, `docx`, `pptx`, `httpx`, `trafilatura`, `pandas`, `mcp`, `pytest`) plus live LLM provider keys.

## Raw Artifacts

- `benchmarks/results/section18/summary.json`
- `benchmarks/results/section18/raw-runs.json`
- `benchmarks/results/section18/metrics.csv`

See also [PERFORMANCE_COMPARISON.md](PERFORMANCE_COMPARISON.md) and [REPRODUCIBILITY.md](REPRODUCIBILITY.md).
