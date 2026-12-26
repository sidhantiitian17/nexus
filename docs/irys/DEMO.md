# IRYS / Nexus Combined Hackathon Demo (`scripts/irys-demo.mjs`)

Repeatable, offline, zero-network end-to-end demonstration of the combined
Nexus stateful research workflow running against the locked debug `nexus`
binary (`native/target/debug/nexus`) over stdio MCP and CLI
`nexus ledger digest`.

All local HTTP fixtures, `.example` citation URLs, document texts, signal
resolutions, and audit records used by this script are **explicitly labeled
synthetic local fixtures** (`SYNTHETIC FIXTURE` / `SYNTHETIC_TEST_EVIDENCE`).
Chrome runs strictly with its native sandbox enabled.

## What It Verifies (10/10 Steps)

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
3. **Read-only MCP session (7 read tools)**:
   - `--mcp --research` exposes exactly 7 read tools:
     `nexus_research_convergence`, `nexus_research_coverage`,
     `nexus_research_digest`, `nexus_research_dispute_audit`,
     `nexus_research_read`, `nexus_research_signal_list`,
     `nexus_research_status`.
   - Verifies write families (`nexus_research_claim`, `nexus_research_doc_add`,
     `nexus_research_signal_create`, `nexus_research_resolve_dispute`) are
     refused with `RESEARCH_AGENT_REQUIRED`.
4. **Pinned writers (18 research tools), spoof/override rejection & claim collision**:
   - `--mcp --research --research-agent <id>` (`worker-alpha`, `worker-beta`,
     `worker-gamma`, `worker-delta`) exposes 18 research tools.
   - Verifies `nexus_research_convergence` has `additionalProperties: false`,
     exposes no `score`/`override`/`agent`/`path` fields, and rejects
     `override: true` with JSON-RPC `-32602`.
   - Verifies spoofed `agent` on `nexus_research_claim` fails with `-32602`.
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
9. **Convergence blocked to ready with evidence**:
   - Verifies all 4 surfaces agree `ready/converged: false` under simultaneous
     blockers (`DISPUTED_FACTS`, `CRITICAL_SIGNAL`,
     `MISSING_REQUIRED_EVIDENCE`, `COVERAGE_REQUIRED_UNVERIFIED`,
     `COVERAGE_REQUIRED_UNREAD`, `UNRESOLVED_TASK`), with `CRITICAL` ranked
     first and tight `nexus_research_convergence` (`budgetBytes: 512`) staying
     `<= 512` bytes (`329` bytes, `returned + omitted === blockerCount`).
   - Resolves protected signals with bound evidence, seeds extract and marks
     all read for doc rev 2, and confirms only `DISPUTED_FACTS` remains.
   - Rejects dispute resolution by the `FACT` author (`worker-alpha`) and
     disputer (`worker-gamma`) with `RESEARCH_NOT_INDEPENDENT`.
   - Resolves the dispute via independent `worker-delta` with bound
     independent evidence and existing independent corroboration; all 4
     surfaces reach `converged/ready: true` (`blockerCount: 0`,
     `resolvedDisputes: 1`).
10. **Final restart persistence (converged ready state)**:
    - Closes all writer processes, opens a fresh read-only `--mcp --research`
      process, and confirms parity across `convergence` (`converged: true`,
      `blockerCount: 0`, `hasExtendedEvents: true`), `digest`
      (`resolvedDisputes: 1`), `status` (`23` notes, `headSeq: 23`),
      `coverage` (doc rev `2`, `fully_read`, `evidenceVerified: true`),
      `signal_list` (`3` `RESOLVED`, `1` `EXPIRED`, `0` open/acknowledged),
      `dispute_audit` (`1` total, `0` active, `1` resolved), CLI
      `nexus ledger digest` (`ready: true`), and cursor-paged `read` (`23/23`).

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

## Verified Host Results (3 Consecutive Runs)

Environment: host with Chrome sandbox enabled, normal non-root permissions,
`umask 022`, Node `v24.22.3`, Chrome `156.0.8078.47`, `CARGO_BUILD_JOBS=1`,
locked debug binary `native/target/debug/nexus` (built offline in `1m 45s`,
exit `0`). Timings below are raw elapsed wall-clock measurements only; no
speed claims are made.

| Run | Mode | Exit | Pass Count | Elapsed | Mid / Final Notes | Tight Read / Coverage / Convergence | Final State |
| --- | --- | ---: | --- | ---: | --- | --- | --- |
| 1 | `--json` | 0 | `10/10` | `1678 ms` | `7/7` / `23/23` | `427 B` / `444 B` / `329 B` (all `<= 512 B`) | `converged: true`, `resolvedDisputes: 1` |
| 2 | `--json` | 0 | `10/10` | `1645 ms` | `7/7` / `23/23` | `427 B` / `444 B` / `329 B` (all `<= 512 B`) | `converged: true`, `resolvedDisputes: 1` |
| 3 | `--json` | 0 | `10/10` | `1553 ms` | `7/7` / `23/23` | `427 B` / `444 B` / `329 B` (all `<= 512 B`) | `converged: true`, `resolvedDisputes: 1` |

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
  [SIGNALS.md](../SIGNALS.md), and [CONVERGENCE.md](../CONVERGENCE.md).
