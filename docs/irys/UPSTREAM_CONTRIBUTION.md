# Upstream Contribution Proposal: IRYS Rust Execution Adapter Fixture Tests

> **Status: LOCAL PROPOSAL ONLY — NO EXTERNAL POSTING**
>
> Draft interoperability test specification for local review only. Nothing has
> been posted, opened, or sent to any upstream repository or third party.

## Purpose & Scope

Defines an offline, zero-network, deterministic fixture suite verifying how a
thin Rust adapter bridges IRYS-style workflow contracts to Nexus's native
research MCP and CLI surfaces at `d5bd78b`.

- **Nexus baseline (`b7f1b6b`):** Sandboxed browser runtime, `STATE-AUTH-01`
  HMAC hash-chained `ledger.rs`, POSIX `flock`, loopback refusal,
  `research.rs`, and `nexus ledger` research CLI. **No `research_mcp.rs` and
  no research MCP tools.**
- **IRYS reference (`dl1683/irys-stateful-swarms`,
  `df4904836f9132288ecc110192798d59ab00f943`, MIT):** Contract reference for
  coverage, signals, convergence, iterations, synthesis, and visualization.
  **No code copied**, and this proposal does not ask upstream to copy Nexus
  code.
- **`stateful-codex` reference (`dl1683/stateful-codex`,
  `4622dd39fa450914b14e3c16ee7638858d33e95b`, Apache-2.0):** Out of scope;
  `nexus memory` ([memory.md](memory.md)) stays isolated from research MCP.
- **Original native additions (`d5bd78b`):** **NEW**
  [research_mcp.rs](../../native/src/research_mcp.rs) (all 23
  `nexus_research_*` tools, including the first 9),
  [coverage.rs](../../native/src/coverage.rs),
  [signals.rs](../../native/src/signals.rs),
  [convergence.rs](../../native/src/convergence.rs),
  [iterations.rs](../../native/src/iterations.rs),
  [synthesis.rs](../../native/src/synthesis.rs), and optional read-only
  [visualize.rs](../../native/src/visualize.rs) (`nexus ledger visualize`).

Contract-level fixture tests avoid cross-repo code porting, license mixing, and
schema drift while keeping semantic differences explicit (e.g., hash-only
coverage vs full-text storage; hard blockers vs heuristic scores).

## Adapter Boundary Under Test

- **Read-only inspection:** `nexus --mcp --research` (9 new read tools),
  `nexus ledger digest [--budget-bytes <n>]`, and optional
  `nexus ledger visualize --format <json|markdown|mermaid|html>` (stdout-only,
  static, no files written; [VISUALIZATION.md](../VISUALIZATION.md)).
- **Pinned worker execution:** `nexus --mcp --research --research-agent <id>`
  (all 23 new tools: 9 read, 14 write), one pinned identity per role.
- **Isolated test state:** Ephemeral `0700` `NEXUS_HOME` per case, zero network,
  and labeled `SYNTHETIC_TEST_EVIDENCE` entries only in test harnesses where
  `.example` citations are needed.

Adapters must never disable sandboxes, bypass `STATE-AUTH-01` HMAC checks, add
production extract-seeding flags, or relax `ledger::evidence_ok` loopback
refusal.

## Proposed Interoperability Fixture Matrix

Fixtures are deterministic JSON scripts of
`(session, tool_or_cli, args, expected_ok, expected_code_or_assertions)` using
**scripted synthetic evidence** — functional/schema invariants only, no timing
or speedup assertions. References to [DEMO.md](DEMO.md) reflect the latest demo
doc (its recorded 12-step run is historical `7a15939`).

| ID | Fixture Group | Key Assertions | Current Coverage Reference |
| --- | --- | --- | --- |
| `F01` | Mode gating & pinned identity | Default `--mcp` hides all 23 `nexus_research_*` tools (`UNSUPPORTED_OP`); `--research` exposes 9 read tools and refuses writes (`RESEARCH_AGENT_REQUIRED`); `--research-agent <id>` rejects spoofed `agent` and unknown args (`override`, `path`, `id`, etc.) with `-32602` | [research_mcp.rs](../../native/tests/research_mcp.rs), [DEMO.md](DEMO.md) |
| `F02` | Scope claims & collision | Equivalent canonical URLs collide (`claimed: false` with `holder`); active claims block convergence until released | [research_mcp.rs](../../native/tests/research_mcp.rs), [DEMO.md](DEMO.md) |
| `F03` | Evidence binding & loopback refusal | Loopback `FACT` refused (`LEDGER_FACT_UNVERIFIED`); unbound hash refused (`LEDGER_EVIDENCE_UNBOUND`); complete seeded `.example` extract accepted as `UNCONFIRMED` | [research_mcp.rs](../../native/tests/research_mcp.rs), [DEMO.md](DEMO.md) |
| `F04` | Independence & dispute resolution | Self-corroboration (`RESEARCH_SELF_CORROBORATION`) and same-host echo (`RESEARCH_NOT_INDEPENDENT`) refused; independent corroboration enables `ready: true`; `DISPUTE` flips `ready: false`; signal closure never clears dispute; independent `RESOLVE_DISPUTE` requires bound independent evidence + corroboration and keeps `DISPUTE` immutable | [signals_mcp.rs](../../native/tests/signals_mcp.rs), [SIGNALS.md](../SIGNALS.md) |
| `F05` | Coverage & revision CAS | Deterministic `doc_<16-hex>` IDs; no raw doc body in `ledger.jsonl`; unknown section rejected (`COVERAGE_UNKNOWN_SECTION`); self-reported `fully_read` leaves `evidenceVerified: false`; revision bump invalidates reads/verification and rejects stale `expectedRevision` (`COVERAGE_REVISION_CONFLICT`); optional doc never blocks | [coverage_mcp.rs](../../native/tests/coverage_mcp.rs), [DOCUMENT_COVERAGE.md](DOCUMENT_COVERAGE.md) |
| `F06` | Protected signal expiry refusal | Reads never silently expire signals; `ACKNOWLEDGED` stays blocking; protected blockers (`CRITICAL`, `MISSING_EVIDENCE`, `MISSING_CITATION`, `HIGH` `CONTRADICTION`/`SOURCE_CONFLICT`) reject `EXPIRED` (`SIGNAL_TRANSITION_INVALID`); non-protected low-risk signal allows reasoned `EXPIRED` | [signals_mcp.rs](../../native/tests/signals_mcp.rs), [CONVERGENCE.md](../CONVERGENCE.md) |
| `F07` | Iterative control & carry-forward | `open`/`assign`/`complete`/`cancel` enforce `expectedIteration` CAS; duplicate assignment refused (`ITERATION_DUPLICATE_ASSIGNMENT`); restart reports `interrupted: true` / `COMPLETE_OR_CANCEL`; open signals and questions carry forward with semantic `priorSnapshot.snapshotHash`; stop precedence matches `CANCELLED > CONVERGED > MAX_ITERATIONS_EXHAUSTED > BUDGET_EXHAUSTED > STAGNATION` | [iterations_mcp.rs](../../native/tests/iterations_mcp.rs), [ITERATIONS.md](../ITERATIONS.md) |
| `F08` | Convergence parity | `nexus ledger digest`, `nexus_research_digest`, `nexus_research_status`, and `nexus_research_convergence` agree on `ready`/`converged` and blocker ordering (`CRITICAL` > `HIGH` > `MEDIUM`); legacy ledgers report `hasExtendedEvents: false` and omit `convergence` | [convergence_mcp.rs](../../native/tests/convergence_mcp.rs), [CONVERGENCE.md](../CONVERGENCE.md) |
| `F09` | Synthesis & `md_safe` | Disputed/unconfirmed/unverified facts excluded from `verifiedFindings`; citations list only verified extract pairs; `OPEN`/`ACKNOWLEDGED` signals stay visible; ANSI/control/bidi/Markdown injection escaped; tight budgets stay within `budgetBytes` | [synthesis_mcp.rs](../../native/tests/synthesis_mcp.rs), [SYNTHESIS.md](../SYNTHESIS.md) |
| `F10` | Bounds, restart & optional visualize export | Tight `budgetBytes` (`256`–`512` B) never overflow silently and disclose `truncated`/`omitted`; restart preserves exact `headSeq` and parity; optional `nexus ledger visualize` (`json`, `markdown`, `mermaid`, `html`) writes stdout only, creates no files, rejects tampered ledgers (`LEDGER_CORRUPT`), and omits scripts/active links | [DEMO.md](DEMO.md), [research_mcp.rs](../../native/tests/research_mcp.rs), [visualize_cli.rs](../../native/tests/visualize_cli.rs), [VISUALIZATION.md](../VISUALIZATION.md) |

## Suggested Fixture Metadata

Plain JSON vectors with top-level metadata:

- `schemaVersion` (integer)
- `evidenceType`: `"SYNTHETIC_TEST_EVIDENCE"`
- `network`: `"none"`
- `referenceCommits`: `{ "irys": "df4904836f9132288ecc110192798d59ab00f943", "nexusTarget": "d5bd78b" }`
- `adapterNotes`: explicit semantic differences (hash-only persistence,
  hard blockers without override, static HTML without JS).

## Non-Goals & Pre-Proposal Checklist

- **No external posting**, no upstream code copying, no live-autonomy or
  speedup claims, and no production weakening (seeding flags, loopback
  exceptions, score overrides, sandbox bypasses).
- **Before any human-approved external sharing:**
  1. Confirm/add a root `LICENSE` aligned with [package.json](../../package.json)
     and [Cargo.toml](../../native/Cargo.toml), keeping
     [THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md) intact.
  2. Verify clean-room provenance (synthetic `.example` fixtures only, zero
     copied code or private/gitignored logs).
  3. Agree on fixture `schemaVersion` and `adapterNotes` for `F01`–`F10`.
