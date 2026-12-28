# IRYS / Nexus Combined Hackathon Demo (`scripts/irys-demo.mjs`)

Repeatable, offline, zero-network end-to-end demonstration of the combined
Nexus stateful research workflow running against the locked debug `nexus`
binary (`native/target/debug/nexus`) over stdio MCP, CLI
`nexus ledger digest`, read-only CLI `nexus ledger visualize`, and CLI
`nexus memory`.

All local HTTP fixtures, `.example` citation URLs, document texts, signal
resolutions, and audit records used by this script are **explicitly labeled
synthetic local fixtures** (`SYNTHETIC FIXTURE` / `SYNTHETIC_TEST_EVIDENCE`).
Chrome runs strictly with its native sandbox enabled.

## What It Verifies (13/13 Steps)

1. **Sandboxed browser extraction & loopback refusal** (retained Part 1 check):
   - Creates an isolated `0700` temp `NEXUS_HOME` (also `HOME`), removed on exit.
   - Serves four static synthetic HTML pages on `127.0.0.1:0` with
     `Content-Security-Policy: default-src 'none'` and zero external requests:
     - `https://alpha.example/report`
     - `https://cdn.alpha.example/mirror` (same registrable host `alpha.example`)
     - `https://beta.example/bulletin` (independent corroborating host)
     - `https://gamma.example/erratum` (conflicting erratum)
   - Verifies default `--mcp` leaks zero `nexus_research_*` tools and rejects
     `nexus_research_status` with `UNSUPPORTED_OP`.
   - Extracts all 4 fixtures via sandboxed Chrome (`extract`,
     `selector: "#evidence"`, `mode: "text"`), asserting exact text match,
     `untrusted: true`, `evidenceRecorded: false`, and no `extracts.jsonl`
     created by loopback URLs.
2. **Explicitly labeled synthetic evidence (`SYNTHETIC_TEST_EVIDENCE`)**:
   - Seeds exact Chrome-extracted fixture text into `<NEXUS_HOME>/extracts.jsonl`
     using the `STATE-AUTH-01` HMAC-SHA256 chain (`state.key` `0600`,
     `extracts.jsonl` `0600`) under the four public-shaped `.example` URLs.
   - Additional synthetic document, signal-resolution, and dispute-resolution
     extracts are seeded only at the step where each is tested.
3. **Read-only MCP session (9 read tools)**:
   - `--mcp --research` exposes exactly 9 read tools:
     `nexus_research_convergence`, `nexus_research_coverage`,
     `nexus_research_digest`, `nexus_research_dispute_audit`,
     `nexus_research_iteration_status`, `nexus_research_read`,
     `nexus_research_signal_list`, `nexus_research_status`,
     `nexus_research_synthesis`.
   - Verifies write families (`nexus_research_claim`, `nexus_research_doc_add`,
     `nexus_research_signal_create`, `nexus_research_resolve_dispute`,
     `nexus_research_iteration_step`) are refused with `RESEARCH_AGENT_REQUIRED`.
4. **Pinned writers (23 research tools), spoof/override rejection & claim collision**:
   - `--mcp --research --research-agent <id>` (`worker-alpha`, `worker-beta`,
     `worker-gamma`, `worker-delta`) exposes 23 research tools (9 read, 14 write).
   - Verifies `nexus_research_convergence`, `nexus_research_synthesis`, and all
     4 `nexus_research_iteration_*` tools have `additionalProperties: false` and
     expose no `agent`/`path`/`ledgerPath`/`grant`/`bundle`/`op`/`id`/`score`/
     `override`/`ignoreSignals`/`allowPartial` fields.
   - Rejects `override: true` on `nexus_research_convergence` and
     `nexus_research_synthesis`, and spoofed `agent` on `nexus_research_claim`
     and `nexus_research_iteration_assign`, with JSON-RPC `-32602`.
   - Verifies canonical scope claim collision (`ALPHA.example/report/` returns
     `claimed: false`, `holder: "worker-alpha"`).
5. **Evidence-bound `FACT`, corroboration independence & legacy parity**:
   - Refuses loopback `FACT` (`LEDGER_FACT_UNVERIFIED`) and unbound hash `FACT`
     (`LEDGER_EVIDENCE_UNBOUND`).
   - Admits bound `FACT` (`UNCONFIRMED`, `ready: false`).
   - Refuses self-corroboration (`RESEARCH_SELF_CORROBORATION`) and
     same-registrable-host echo (`RESEARCH_NOT_INDEPENDENT`).
   - Accepts independent corroboration from `worker-beta` (`beta.example`).
   - Verifies active claims keep `ready: false`; after releasing both claims,
     all 4 surfaces (`nexus_research_convergence`, `nexus_research_digest`,
     `nexus_research_status`, CLI `nexus ledger digest`) report `ready: true`,
     `hasExtendedEvents: false`, and `digest`/`status` omit the optional
     `convergence` wrapper.
6. **Dispute rejection, tight read bounds & disputed restart persistence**:
   - `worker-gamma` disputes the `FACT` citing `gamma.example`; `ready` flips
     to `false` (`disputed: 1`, `items[0].status === "DISPUTED"`).
   - Bounded `nexus_research_read` (`budgetBytes: 512`) returns `427` bytes
     with `truncated: true`.
   - Restarts a fresh read-only `--mcp --research` process and verifies exact
     parity of `status`, `digest`, and cursor-paged `read` (`7` notes,
     `headSeq: 7`, `ready: false`, `disputed: 1`).
7. **Real MCP document revision coverage**:
   - Registers an optional synthetic doc (`appendix-notes.md`,
     `required: false`, does not block) and a required synthetic doc
     (`settlement-spec.md`, `sourceUrl: "https://spec.example/r101"`,
     deterministic `doc_<16-hex>` ID, `revision: 1`).
   - Verifies raw document sentinel text is never persisted in `ledger.jsonl`.
   - Rejects unknown section ID (`COVERAGE_UNKNOWN_SECTION`).
   - Verifies partial read (`partially_read`) and full self-reported read
     (`fully_read`) leave `evidenceVerified: false` and keep convergence
     blocked (`COVERAGE_REQUIRED_UNVERIFIED`).
   - Seeds synthetic extract for rev 1 to clear `COVERAGE_REQUIRED_UNVERIFIED`.
   - Bumps doc to `revision: 2` (`expectedRevision: 1`); verifies prior reads
     and verification are invalidated (`invalidatedReads: true`,
     `COVERAGE_REQUIRED_UNREAD`, `COVERAGE_REQUIRED_UNVERIFIED`), stale CAS
     `expectedRevision: 1` is rejected (`COVERAGE_REVISION_CONFLICT`), raw v2
     sentinel text is absent from `ledger.jsonl`, and bounded
     `nexus_research_coverage` (`budgetBytes: 512`) stays `<= 512` bytes
     (`444` bytes).
8. **Protected signal expiry refusal & dispute independence**:
   - Creates protected signals (`KNOWLEDGE_GAP/CRITICAL`,
     `MISSING_EVIDENCE/LOW`, `CONTRADICTION/HIGH` with `factRefs: [factSeq]`)
     and non-protected `STALE_FINDING/LOW`.
   - Acknowledges `MISSING_EVIDENCE/LOW` and verifies it remains blocking.
   - Verifies listing/reading never silently expires signals.
   - Confirms all 3 protected signals refuse explicit `EXPIRED` with
     `SIGNAL_TRANSITION_INVALID` (including with bound evidence attached on
     `KNOWLEDGE_GAP/CRITICAL`).
   - Confirms non-protected `STALE_FINDING/LOW` allows explicit reasoned
     `EXPIRED`.
   - Resolves `CONTRADICTION/HIGH` referencing the disputed `FACT` with bound
     evidence and confirms `digest.disputed === 1` and `ready === false`.
9. **Iterative research control, assignment, duplicate rejection, carry-forward & blocked synthesis**:
   - Opens `iter-0001` (`expectedIteration: 0`, `maxIterations: 4`,
     `budgetUnits: 200`, `maxNoProgress: 2`, unresolved question
     `Verify R-101 erratum resolution`).
   - Successfully assigns a canonical scope/question to `worker-alpha`
     (`budgetReserve: 20`), then verifies duplicate assignment rejection
     (`ITERATION_DUPLICATE_ASSIGNMENT`) for both `worker-alpha` and
     `worker-beta` using normalized URL/question casing and query order.
   - Verifies `nexus_research_iteration_status` reports `interrupted: true`,
     `recoveryAction: "COMPLETE_OR_CANCEL"`, and carried-forward unresolved
     question and live critical signal.
   - Completes `iter-0001` (`budgetSpend: 10`) without closing the question
     and opens `iter-0002`, confirming `priorSnapshot.snapshotHash` parity and
     carried-forward unresolved question + critical signal.
   - Calls `nexus_research_synthesis` while blocked: asserts
     `readiness.status === "NOT_READY"`, `verifiedFindings` is empty (disputed
     fact never promoted), `disputes.length === 1`, `remainingBlockers`
     includes `DISPUTED_FACTS` and `UNRESOLVED_ITERATION_QUESTIONS`, and all
     citations are real verified `.example` URLs.
10. **Convergence & synthesis blocked to ready with verified citations & question closure**:
    - Verifies all 4 surfaces agree `ready/converged: false` under simultaneous
      blockers (`DISPUTED_FACTS`, `CRITICAL_SIGNAL`,
      `MISSING_REQUIRED_EVIDENCE`, `COVERAGE_REQUIRED_UNVERIFIED`,
      `COVERAGE_REQUIRED_UNREAD`, `UNRESOLVED_TASK`,
      `UNRESOLVED_ITERATION_QUESTIONS`), with `CRITICAL` ranked first and tight
      `nexus_research_convergence` (`budgetBytes: 512`) staying `<= 512` bytes
      (`329` bytes, `returned + omitted === blockerCount`).
    - Refuses critical resolution while the supporting FACT is disputed.
      Resolves missing evidence using that FACT's exact scope and corroboration.
      After verifying revision 2, the dispute, critical signal, unresolved
      task and iteration question all still block convergence.
    - Rejects dispute resolution by the FACT author and disputer with
      `RESEARCH_NOT_INDEPENDENT`. Independent `worker-delta` clears the dispute.
      The critical blocker persists until a separate update cites the linked
      corroboration. Its attestation verifies structure only.
    - Checks that the open iteration question alone still blocks readiness
      while `verifiedFindings` contains the resolved fact.
    - Closes `iter-0002` (`budgetSpend: 15`, `resolvedQuestions`, rationale):
      asserts `runState: "STOPPED"`, `stopReason: "CONVERGED"`,
      `budgetUsed: 25`, `budgetRemaining: 175`, and `open` after stop refused
      with `ITERATION_STOPPED`.
    - All 4 surfaces reach `converged/ready: true` (`blockerCount: 0`,
      `resolvedDisputes: 1`), and `nexus_research_synthesis` reports
      `status: "READY"`, `verifiedFindings: 1`, `2` verified citations (real
      seeded `.example` URLs only), `0` disputes/missingInfo/blockers, and
      Markdown headings `# Research Synthesis` and `## Verified Findings`.
11. **Final restart persistence (converged ready state)**:
    - Closes all writer processes, opens a fresh read-only `--mcp --research`
      process, and confirms parity across `convergence` (`converged: true`,
      `blockerCount: 0`, `hasExtendedEvents: true`), `digest`
      (`resolvedDisputes: 1`), `status` (`28` notes, `headSeq: 28`),
      `iteration_status` (`STOPPED`/`CONVERGED`, `interrupted: false`, zero
      unresolved questions), `synthesis` (`READY`, `1` verified finding),
      `coverage` (doc rev `2`, `fully_read`, `evidenceVerified: true`),
      `signal_list` (`3` `RESOLVED`, `1` `EXPIRED`, `0` open/acknowledged),
      `dispute_audit` (`1` total, `0` active, `1` resolved), CLI
      `nexus ledger digest` (`ready: true`), and cursor-paged `read` (`28/28`).
12. **Read-only `nexus ledger visualize` CLI across all 4 formats (after readiness)**:
    - Snapshots `NEXUS_HOME` before running exports, then executes
      `nexus ledger visualize --format json|markdown|mermaid|html` **3
      consecutive times** per format against the converged ledger.
    - Verifies byte-for-byte deterministic repeated exports, non-empty output
      within the default `32768`-byte budget, absence of raw v1/v2 document
      body sentinels, and zero disk mutations (directory snapshot unchanged).
    - Validates `json` (`schemaVersion: 1`, `ready: true`, `converged: true`,
      `blockerCount: 0`, `1` fact, `>= 1` corroboration, `0` active disputes,
      `1` resolved dispute, `2` coverage docs, `STOPPED`/`CONVERGED`,
      `truncated: false`), `markdown` (required sections, no `<script`),
      `mermaid` (`flowchart TD`, safe lowercase node IDs, `Omissions`, no
      `click `/`href`/`%%{init`/`<script`), and `html` (`<!doctype html>`,
      strict CSP meta header, required sections, no active tags/attributes/CSS
      `url()`/`@import`/`javascript:`).
13. **Project-scoped `nexus memory` restart, isolation & hard forget (temp home only)**:
    - Initializes isolated stores `<NEXUS_HOME>/mem-proj-a` (`proj-a`) and
      `<NEXUS_HOME>/mem-proj-b` (`proj-b`).
    - Adds a synthetic decision in `proj-a` containing a sentinel token and
      reads it back in a fresh CLI process (`verification: "unverified_memory"`).
    - Verifies isolation: querying `mem-proj-a` with `--project proj-b` fails
      with `MEMORY_PROJECT_MISMATCH`; listing `mem-proj-b` returns `0` items.
    - Runs hard `forget` (`--expected-revision 1`) in `proj-a` and confirms in
      fresh CLI processes that `get --include-stale` returns
      `MEMORY_NOT_FOUND`, `search --include-stale` returns `0` items, and
      `history` does not contain the forgotten sentinel.

## Exact Run Instructions

Build the locked debug binary:

```sh
umask 022 && CARGO_BUILD_JOBS=1 cargo build --offline --locked --manifest-path native/Cargo.toml
```

Run the demo 3 consecutive times on the host (normal permissions, Node 24,
Chrome sandbox enabled):

```sh
umask 022
export NEXUS_CHROME_PATH=/opt/.devin/chrome/chrome/linux-156.0.8078.47/chrome-linux64/chrome
for i in 1 2 3; do
  node scripts/irys-demo.mjs native/target/debug/nexus --json
done
```

## Release verification

The CI wrapper validates the complete summary and checks cleanup on each of
three consecutive runs. Use a non-root environment with sandboxed Chrome.

```sh
umask 022
cargo build --release --locked --manifest-path native/Cargo.toml
node --test test/irys-demo-ci.test.js
node scripts/irys-demo-ci.mjs native/target/release/nexus
```

## Historical host results before linked resolution (3 consecutive runs)

Environment: host with Chrome sandbox enabled, normal non-root permissions,
`umask 022`, Node `v24.22.3`, Chrome `156.0.8078.47`, `CARGO_BUILD_JOBS=1`,
locked offline debug binary `native/target/debug/nexus` (built in `1m 15s`,
exit `0`). Timings below are raw elapsed wall-clock measurements only; no
speed claims are made.

| Run | Mode | Exit | Pass Count | Elapsed | Mid / Final Notes | Tight Read / Coverage / Convergence | Visualize Exports (3x deterministic) | Final State |
| --- | --- | ---: | --- | ---: | --- | --- | --- | --- |
| 1 | `--json` | 0 | `13/13` | `2262 ms` | `7/7` / `28/28` | `427 B` / `444 B` / `329 B` (all `<= 512 B`) | `json` `6485 B`, `md` `1973 B`, `mmd` `2425 B`, `html` `5882 B` | `STOPPED/CONVERGED`, `READY`, `2` verified citations, `resolvedDisputes: 1` |
| 2 | `--json` | 0 | `13/13` | `2443 ms` | `7/7` / `28/28` | `427 B` / `444 B` / `329 B` (all `<= 512 B`) | `json` `6485 B`, `md` `1973 B`, `mmd` `2425 B`, `html` `5882 B` | `STOPPED/CONVERGED`, `READY`, `2` verified citations, `resolvedDisputes: 1` |
| 3 | `--json` | 0 | `13/13` | `2729 ms` | `7/7` / `28/28` | `427 B` / `444 B` / `329 B` (all `<= 512 B`) | `json` `6485 B`, `md` `1973 B`, `mmd` `2425 B`, `html` `5882 B` | `STOPPED/CONVERGED`, `READY`, `2` verified citations, `resolvedDisputes: 1` |

`scripts/irys-demo.mjs` writes no persistent output files by default; all
exports in step 12 stay on stdout inside the isolated temporary `NEXUS_HOME`.

## Limitations

- **Loopback citations refused**: `ledger::evidence_ok` intentionally refuses
  loopback, private, and reserved hosts, and Nexus intentionally exposes no
  extract-registration CLI. Browser extraction is verified separately on
  loopback while `.example` citations use explicitly labeled
  `SYNTHETIC_TEST_EVIDENCE`.
- **Zero external network**: `.example` URLs are never fetched over the network;
  browser policies, DNS, and `/etc/hosts` are untouched.
- **Outer container sandbox caveat**: environments where `/opt/` is unmounted
  or Linux user namespaces are blocked cannot launch sandboxed Chrome; run on
  the host with Chrome's native sandbox enabled (never disable the sandbox).
- **No semantic verification**: extract hash binding proves recorded provenance
  and host match, not semantic entailment of document contents, signal
  rationales, or dispute resolutions.
- **Same-UID key boundary & single-machine lock**: inherited from
  `STATE-AUTH-01` (`state.key` at `0600` beside `ledger.jsonl`) and local
  POSIX `flock`.
- **Related docs**: [DOCUMENT_COVERAGE.md](DOCUMENT_COVERAGE.md),
  [SIGNALS.md](../SIGNALS.md), [CONVERGENCE.md](../CONVERGENCE.md),
  [SYNTHESIS.md](../SYNTHESIS.md), [ITERATIONS.md](../ITERATIONS.md),
  [VISUALIZATION.md](../VISUALIZATION.md), [memory.md](memory.md), and
  [MEMORY_INTEGRATION.md](MEMORY_INTEGRATION.md).
