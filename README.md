# Nexus Browser Runtime

## Hackathon entries

This repository holds entries for two competitions: [Dumroo Hackathon 2026](#dumroo-hackathon-2026) and [IRYS](#irys-hackathon-research-coordination-for-ai-agents).

## Dumroo Hackathon 2026

**Problem 2, social network for AI agents:** [native/dumroo-network/README.md](native/dumroo-network/README.md) has setup, how to run each of the three attacks, design, attack results, what was left out and why, and the AI log.

[Watch the Dumroo demo (3:48, English narration and subtitles)](https://github.com/sidhantiitian17/nexus/blob/main/native/dumroo-network/dumroo2-demo.mp4)

Quick start:

```sh
cd native/dumroo-network
cargo fetch --locked && sh demo.sh
```

**Problem 1, five-factor trading decision system** (a paper backtest, no live orders): [one page](native/dumroo-trading/docs/SUBMISSION.md), [setup](native/dumroo-trading/docs/SETUP.md), [AI log](native/dumroo-trading/docs/AI-LOG.md).

## IRYS hackathon: research coordination for AI agents

How can researchers tell whether a shared answer is ready after a handoff? Nexus gives outside agents 23 opt-in MCP tools over a local ledger, so an answer counts as ready only when it can be checked. Full write-up: [docs/irys/HACKATHON_SUBMISSION.md](docs/irys/HACKATHON_SUBMISSION.md).

### Product sense

- **Problem:** when several agents or people research one question, work is repeated, a claim travels without its source, and a disagreement gets lost at the handoff.
- **For:** anyone who runs more than one AI agent on research that a person has to trust.
- **What they get:** a claim on a question so that two workers do not repeat it; each fact tied to a page extract; an independent second source; a dispute that blocks "ready"; state that survives a restart.
- No market size, user count or traction is claimed.

### Engineering

- **AI use:** the agents doing the research are external MCP clients. Nexus calls no model; its readiness checks are deterministic.
- **Tools:** 23 (9 read, 14 write), off unless `--research` is passed. Writers need an agent name fixed at launch.
- **Robustness:** self-corroboration and a second page on the same host are refused; a dispute flips readiness; the ledger is HMAC-chained. A 13-step scripted demo runs three times in CI with sandboxed Chrome, on local pages and labelled synthetic evidence.
- **Usability:** any MCP client can connect; `nexus ledger digest` and `nexus ledger visualize` let a person review.
- Design and invariants: [ARCHITECTURE.md](docs/irys/ARCHITECTURE.md). Demo: [DEMO.md](docs/irys/DEMO.md).

Run it (from the repository root; Node 24, stable Rust and a sandbox-capable, non-root Chrome; set `NEXUS_CHROME_PATH` if needed):

```sh
npm ci
cargo build --release --locked --manifest-path native/Cargo.toml
node --test test/irys-demo-ci.test.js
node scripts/irys-demo-ci.mjs native/target/release/nexus
```

### Go-to-market

- **Publish:** the code is public here, and it plugs into tools people already use through MCP.
- **Message:** "An answer is ready only when it can be checked."
- **Where it stands:** no traction is claimed. There is no root `LICENSE` file yet (`package.json` names Apache-2.0); the maintainer still has to confirm the terms.

### Limits

A structural link cannot prove that a source supports a claim; a person still has to judge it. Agent names are not authenticated identities. Ledger locking works on one machine only.

## Deterministic Context Packs (`nexus context`)

`nexus context pack` builds byte-for-byte deterministic, source-bound context
packs over an explicit local file allow-list or manifest (no ML, no encoder,
no network, zero `NEXUS_HOME`/ledger writes, zero new Cargo dependencies).
`nexus context open` verifies and reads exact UTF-8 byte ranges for omission
recovery. On an 8-file 23,462 B workload (debug binary, n=5), `json` @ 8192 B
delivered 5,242 B (-77.7%, 100% oracle retention, 4/4 SHA-256 citations) and
`compact` @ 8192 B delivered 4,913 B (-79.1% vs raw, -6.3% vs `json`).
See [docs/CONTEXT.md](docs/CONTEXT.md) for schema, tokenizer documentation,
full benchmark table, honest limits, and verification commands.

## MCP (Model Context Protocol)

`bin/nexus --mcp` serves MCP over stdio (newline-delimited JSON-RPC 2.0,
protocol `2025-06-18`), so Claude Code, Codex or any MCP client can drive
Nexus. It is only a face: every `tools/call` becomes the same JSONL command
and runs through the same engine path, so validation, bundle gates, grants,
the Chromium sandbox and refusals are identical to `--jsonl` (refusals are
recorded in the same decision step log when that is switched on).

```json
{
  "mcpServers": {
    "nexus": { "command": "bin/nexus", "args": ["--mcp"] }
  }
}
```

- Tools (fixed allowlist, 1:1 with JSONL ops): `ping navigate discover click
  fill press select upload drag scroll extract wait assert observe replay compile invoke spend api reset
  pay_preview pay pay_status pay_reconcile workflow program latency
  deadline_compile deadline_run deadline_arm deadline_status deadline_cancel
  consent_preview consent_send consent_arm consent_hold consent_held
  consent_release consent_deny`.
- Optional research MCP tools (opt-in only, hidden by default; **23 tools: 9
  read, 14 write**): default `--mcp` exposes zero `nexus_research_*` tools
  (`UNSUPPORTED_OP`). Pass `--research` with `--mcp` to expose the **9
  read-only tools**: `nexus_research_read`, `nexus_research_digest`,
  `nexus_research_status`, `nexus_research_signal_list`,
  `nexus_research_dispute_audit`, `nexus_research_coverage`,
  `nexus_research_convergence`, `nexus_research_synthesis`, and
  `nexus_research_iteration_status`. Add `--research-agent <id>` at launch to
  pin writer identity and also enable the **14 write tools**:
  `nexus_research_claim`, `nexus_research_release`, `nexus_research_note`,
  `nexus_research_fact`, `nexus_research_corroborate`,
  `nexus_research_dispute`, `nexus_research_signal_create`,
  `nexus_research_signal_update`, `nexus_research_resolve_dispute`,
  `nexus_research_doc_add`, `nexus_research_doc_mark_read`,
  `nexus_research_iteration_step`, `nexus_research_iteration_assign`, and
  `nexus_research_iteration_cancel`. Every tool enforces
  `additionalProperties: false`; write tools never accept an `agent` argument
  (JSON-RPC `-32602`), and no research tool accepts `path`, `ledgerPath`,
  `grant`, `bundle`, `op`, `id`, `score`, `override`, `ignoreSignals`, or
  `allowPartial`. Compared with the `nexus ledger` CLI, MCP pins writer
  identity at launch, adds bounded read paging (`nexus_research_read`),
  status/coverage/convergence/synthesis/iteration views, and shares the same
  locked `STATE-AUTH-01` ledger (`flock` + HMAC chain):
  - **Document coverage**: versioned metadata-only registration (raw body never
    persisted), per-agent section reads, revision-bump invalidation, CAS checks,
    and separate extract verification
    ([docs/irys/DOCUMENT_COVERAGE.md](docs/irys/DOCUMENT_COVERAGE.md)).
  - **Signal escalation and resolution**. Duplicate reports retain the highest
    active severity across restarts. Critical signals, missing evidence or
    citations, and high-severity contradictions or source conflicts require
    resolution. Supply a rationale, linked FACT sequences and the exact URL
    and hash from a supporting fact or independent corroboration. Critical
    cases require a different resolver from the creator and independent
    corroboration for each undisputed supporting fact. These checks establish
    structural linkage only. [Signal contract](docs/SIGNALS.md)
  - **Convergence gate**: unified hard readiness gate across CLI
    `nexus ledger digest` and MCP `digest`/`status`/`convergence` with no
    scoring override ([docs/CONVERGENCE.md](docs/CONVERGENCE.md)).
  - **Synthesis**: deterministic, bounded, read-only JSON + escaped Markdown
    synthesis (`nexus_research_synthesis`) with real verified citations only;
    disputed/unconfirmed/unverified facts stay excluded from
    `verifiedFindings` ([docs/SYNTHESIS.md](docs/SYNTHESIS.md)).
  - **Iterations**: explicit CAS-guarded `open`/`complete`/`assign`/`cancel`
    steps (no autonomous loop or background thread), duplicate assignment
    rejection, carry-forward of unresolved signals and questions, interruption
    recovery, and deterministic stops (`CONVERGED`, exhaustion, stagnation,
    `CANCELLED`) ([docs/ITERATIONS.md](docs/ITERATIONS.md)).
  - **Visualization (CLI-only, read-only)**: `nexus ledger visualize --format
    json|markdown|mermaid|html` writes bounded, deterministic, sanitized output
    to stdout only with zero disk writes, no scripts, and no active links
    ([docs/VISUALIZATION.md](docs/VISUALIZATION.md)).
  - **Memory (experimental CLI-only, separate from ledger)**: `nexus memory`
    provides operator-root project-isolated storage (`--root`, `--project`,
    `unverified_memory`, hard `forget` scrubbing) with zero MCP exposure and no
    reads/writes to `ledger.jsonl` ([docs/irys/memory.md](docs/irys/memory.md),
    [docs/irys/MEMORY_INTEGRATION.md](docs/irys/MEMORY_INTEGRATION.md)).
  - **Reproducible demo**. CI runs a scripted 13-stage research scenario
    three times against the locked release binary with sandboxed Chrome,
    real stdio MCP and synthetic evidence. [Demo guide](docs/irys/DEMO.md)
  - **Separate external AI exercise**. The parent selected HTTP 204 as the
    topic. The child chose sources and relayed the parent's review. Two
    facts and four citations reached ready status after restart. Agent
    labels lack identity authentication and the sandbox probe was
    unverified for that run. [Submission draft](docs/irys/HACKATHON_SUBMISSION.md)
  - **Limits**. Loopback citations are refused by `ledger::evidence_ok` and
    no extract-registration CLI exists (tests/demo seed explicitly labeled
    `SYNTHETIC_TEST_EVIDENCE` `.example` extracts); extract hashes prove
    recorded provenance rather than semantic entailment; HTML visualization is
    static-only (no JS/interactive pan-zoom/active links); `activeClaims` is
    point-in-time; memory is CLI-only with escaped `LIKE` search and scrubs
    SQLite/WAL only; `STATE-AUTH-01` uses a same-UID `0600` key and local
    `flock`; outer container sandboxes blocking user namespaces cannot launch
    sandboxed Chrome. See [docs/RESEARCH.md](docs/RESEARCH.md) for current
    verification counts and details.
- Consent approval is **human-only** on every face, JSONL included:
  `consent_approve` answers `CONSENT_HUMAN_ONLY` and is never executed. The
  person approves with a root command that asks for their password
  (`sudo -k nexus approve ...`, see `docs/HUMAN-APPROVAL.md`), either one held
  request or a whole bounded run before it starts. Paper trading uses the same
  approval: setup in `docs/PAPER-RUN-SETUP.md`, rules in `docs/TRADE-RUN.md`.
  `tools/list` gives each one's JSON Schema, and the server enforces it before
  anything runs: unknown arguments, a wrong JSON type (e.g. `"ttlMs":"5"`) or a
  missing required argument is `-32602` and never executes. No tool can set
  `op`, `id`, `path` or any grant.
- Grants are launch flags only, e.g. `"args": ["--mcp", "--bundle", "<id>"]`
  or `["--mcp", "--fixture-api"]`. Without them `spend`/`api` come back as
  `isError: true` with `BUNDLE_NOT_ALLOWED` / `ACCESS_DENIED`. `pay` and the
  other `pay_*` tools are refused with `BUNDLE_NOT_ALLOWED` without `--bundle`
  (same engine guard as JSONL), and `pay` also needs a signed mandate.
- `subscribe`, `unsubscribe`, `listen` and `forget` are deliberately not
  exposed yet. `listen` blocks until its event fires, and this server handles
  one request at a time, so it would stall every other tool; doing it properly
  needs MCP notifications on a separate push path plus cancellation. Use them
  over `--jsonl` for now.
- Chrome starts lazily on the first browser tool; `initialize`, `tools/list`
  and `ping` work without Chrome.
- Tool results: `content[0].text` is the compact JSONL reply; `isError` is true
  when the reply has `ok:false`. Protocol errors carry the Nexus error contract
  (`code`, `message`, `retryable`, `details.nextStep`) in `error.data`.
- Input lines are capped at 1 MiB; an oversize line gets an error and the stream
  keeps going. Tool replies use the same 512 KiB cap as JSONL output: an
  oversize reply becomes `isError: true` with `OUTPUT_TOO_LARGE`, never a
  truncated payload. Nothing but protocol messages is written to stdout.

## Phase 4 controls

The native CLI keeps normal Chromium task ordering and no added spacing by default.
Run `bin/nexus --interactive --human` for protected browsing. Without action
grants, this pins the first eligible page for read-only exploration.
Use `--pace fast`, `--pace balanced` (default), or `--pace conservative` with
`--human`. These set minimum gaps of 50, 200 and 600 ms from the last
completed website action. They do not simulate a person. They do not delay
observations, compilation or policy checks. The session processes commands
serially. Queued commands wait for an in-progress action.

Use an operator-controlled launcher to grant one exact authorized page.
The following example requires a local disposable test page with these IDs.
Replace the port with your fixture's port.

```sh
bin/nexus --interactive --human --pace fast \
  --allow-page http://127.0.0.1:8000/ --allow-field '#q' \
  --allow-tab --allow-click '#submitBtn' --actions-per-minute 12
```

Enter JSON lines in interactive or JSONL mode.

```json
{"op":"navigate","url":"http://127.0.0.1:8000/"}
{"op":"workflow","steps":[{"op":"fill","target":"#q","value":"synthetic"},{"op":"tab"},{"op":"click","target":"#submitBtn"},{"op":"checkpoint"},{"op":"wait","target":"#result","text":"ready","ms":1500},{"op":"assert","target":"#count","equals":"1"}]}
{"op":"resume"}
```

One click attempt consumes its grant even if confirmation fails. Reset
does not replenish the grant. Approval applies to a selector on a page,
not the downstream business effects of a click. Restrict use to controlled
workflows. Never enter real credentials in commands. An account warning,
challenge or unexpected destination can cause `HANDOFF_REQUIRED`. Stop and
use a human or the official integration. These heuristics cannot guarantee
detection. Page scripts, redirects and subresource traffic are outside the
action budget. Site-specific limits must be supplied by the operator.

The typed workflow accepts `observe`, `fill`, `click`, `tab`, `assert`,
`wait`, `at` (absolute microseconds from start), `repeat` (count and steps),
`when` (target, equals, then and optional otherwise), `checkpoint` and
`health` (requires the fixture API grant). Limits are 128 expanded instructions,
six nesting levels and 16 repetitions per loop. A checkpoint can only resume
read-only verification once in the same process within the original ten-second
budget. It discards completed instructions and holds no pending action.
Timeouts are checked at instruction boundaries. A pending browser operation
can run past the deadline. Timeline rows contain instruction index, start,
finish and pacing in microseconds, and success. A failed assertion branches
only inside `when`. Actions never retry automatically.

Use `--scheduler precision` to reduce thread timer slack during scheduled
waits. `--scheduler eco` keeps inherited system behavior. An independent
`--eager-input-tasks` option changes Chrome task ordering after input.
Use it only when the workflow tolerates callbacks running before paint.
It does not change the browser security sandbox. See [measurements](bench/PHASE4.md).

## Phase 3 workspace CLI

Run `bin/nexus --jsonl` after building. Each line is a separate request.
With an authorized page already open, use the revision from the first
reply as `since` in the next one.

```json
{"op":"observe","path":"semantic"}
{"op":"observe","since":"revision-from-last-reply"}
{"op":"observe","force":true}
```

The result describes the top document's light DOM in document order.
Each row contains the tag index (A, INPUT, BUTTON, SELECT, TEXTAREA),
explicit role index (button, link, textbox, checkbox, radio), box visibility,
disabled, checked, read-only, aria-hidden or inert ancestry, and focus.
Indices start at zero, with -1 for other tags and roles. Flags are 0 or 1.
These flags are a limited projection. Use discover for names and fresh
action references. Observe omits values, URLs, labels, frame interiors and
shadow trees. A truncated result covers only the first 256 candidates.
An unchanged response omits rows. Request a full scan if a reply is lost.

A requested path must match the operation. For example, fill uses
`"path":"browser"` with real Chromium input. The controlled API example
requires a separate launcher grant, `bin/nexus --jsonl --fixture-api`.
It accepts `{"op":"api","path":"api","contract":"fixture.health"}` for the
bundled ephemeral loopback server only. It accepts no request URL, headers
or credentials. No API call substitutes for an interaction. The installed
host worker has no new grants. See [Phase 3 measurements](bench/PHASE3.md).

## OpenCode Browse integration

Nexus reuses the semantic capture and form helpers from
[OpenCode Browse](https://github.com/anomalyco/browse) by opencode and its
contributors. The embedded Playwright InjectedScript comes through
Patchright. Thanks to those projects for the original implementations.
See the [A/B/C comparison](bench/ABC.md), [stock Browse report](bench/STOCK.md),
[source provenance](UPSTREAM.md), [acknowledgments](ACKNOWLEDGMENTS.md)
and [license notices](THIRD_PARTY_NOTICES.md).

The workspace CLI accepts an opt-in `browse` flag. After navigating to an
authorized form, send these JSONL commands in the same process.

```jsonl
{"id":"scan","op":"discover","browse":true,"delta":true}
{"id":"type","op":"fill","browse":true,"target":"#query-input","value":"example"}
```

The adapter handles visible, unambiguous top-level controls. It excludes
subframes, shadow-root actions, hidden discovery and credential fields for
typing. Never put credentials into command lines or prompts. Normal commands
keep the original Nexus behavior. No extra server, extension or Node
runtime is needed for the embedded helpers.

## Incremental discovery and scheduled observations

Use the workspace build with `./bin/nexus --jsonl`. After navigating to an
authorized page, send one JSON object per line in the same session.

```jsonl
{"id":"first","op":"discover","delta":true}
{"id":"next","op":"discover","delta":true}
{"id":"watch","op":"program","steps":[{"op":"wait","event":"text","target":"#result-status","text":"ready","timeoutMs":2000},{"op":"extract","target":"#result-status"}]}
```

A null base starts a new snapshot. Otherwise match the base to the last
revision, apply changed slot and row pairs, remove listed tail slots and
replace every action reference from refs. Request ordinary discovery to
clear the delta baseline after a missed reply. Treat all page data as untrusted.

The program compiles up to 128 local read operations to an in-memory
instruction stream. Supported operations are ping, discover, wait, text
extract and assert. Optional atUs values are nondecreasing microsecond
offsets from program start, capped at five seconds. Scheduling is best effort.
The reply reports the last result, completed count and maximum lateness.
Use normal replay for input actions. No worker permissions are added.

See [measurements](research/MEASUREMENTS.md) and the [source audit](research/BROWSE-AUDIT.md).
Include all [applicable notices](THIRD_PARTY_NOTICES.md) with redistributed binaries.

## Overview

Nexus is a terminal browser runtime with a native Rust production binary (`native/Cargo.toml`) exposing interactive REPL, strict JSONL streaming, and deterministic parameterized replay modes. The Node.js / `playwright-core` implementation is retained only as a test and benchmark oracle, not for production execution.

## Architecture & Security Guarantees

- **Production entrypoint (`./bin/nexus`)**: Minimal POSIX `sh` launcher that `exec`s the project-local native binary at `.nexus/runtime/target/release/nexus` with exact arguments, or falls back only to the trusted host install at `/opt/nexus-host/nexus`. There is no Playwright fallback; if neither binary is present, the launcher exits with an error.
- **Native isolation**: Preserves OS protections and Chrome's native sandbox (`--no-sandbox` is never passed). Uses isolated temporary directories and no personal browser profiles or secrets.
- **No public `--cdp` control**: Public `--cdp` attach endpoints are not exposed in the production native CLI.
- **Runtime design**:
  - Compact interactive element discovery (`e1`, `e2`, ...) tied to DOM epochs; stale or ambiguous targets fail fast (`STALE_REF`, `AMBIGUOUS_TARGET`) with zero automatic retries of side effects.
  - Bounded stdin, replay/params files, error messages, and output lines.
  - Untrusted page text markers and zero model calls during deterministic replay.

## Install & Build

### 1. Build the Production Native Binary

Requires the project-local Rust toolchain configured under `.nexus/runtime/cargo` and `.nexus/runtime/rustup` (or a trusted host install at `/opt/nexus-host/nexus`):

```bash
npm run build:native
```

This runs `scripts/native-build.sh` and compiles `native/Cargo.toml` in `--release` mode to `.nexus/runtime/target/release/nexus`.

### 2. JS Playwright Oracle Dependencies (Optional, Oracle Only)

Required only to run the Node.js / `playwright-core` oracle tests and benchmarks (requires Node.js >= 20):

```bash
PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1 npm_config_cache=./.npm-cache npm install
```

## Production Native Usage

All production commands invoke `./bin/nexus` (or `npm start -- ...`).

### 1. Interactive Terminal REPL

```bash
./bin/nexus --interactive
```

Inside the REPL:

```text
open http://127.0.0.1:8080/
discover
fill e1 "hello nexus"
click e2
wait text "ready" 3000
extract #result-value text
assert #result-value equals "RESULT:hello nexus"
exit
```

### 2. JSONL Streaming Mode

```bash
printf '%s\n' \
  '{"id":"1","op":"navigate","url":"http://127.0.0.1:8080/"}' \
  '{"id":"2","op":"discover"}' \
  '{"id":"3","op":"fill","target":"e1","value":"query-1"}' \
  '{"id":"4","op":"click","target":"e2"}' \
  '{"id":"5","op":"wait","event":"text","target":"#result-status","text":"ready"}' \
  '{"id":"6","op":"extract","target":"#result-value","mode":"text"}' \
  '{"id":"7","op":"exit"}' \
| ./bin/nexus --jsonl
```

In `extract`, `mode:"text"` and `mode:"structured"` traverse nested open shadow
roots (declarative or attached) and slotted content once in rendered order,
bounded by depth and node caps (`truncated:true` if a cap is hit). Hidden nodes,
non-visible carriers (`script`/`style`/`noscript`/`template`), attribute values,
and input values (including passwords) are excluded. Subtrees without open
shadow roots keep the existing fast path unchanged. Closed shadow roots and
cross-origin frames remain unreadable and are not included in extraction output.

### 3. Deterministic Parameterized Replay

```bash
./bin/nexus replay ./examples/search-replay.jsonl --allow-unsigned --params-file ./examples/params.json
```

Replay needs a signed spec by default ([docs/API-SPEC.md](docs/API-SPEC.md)).
`--allow-unsigned` is the exception for a file you wrote on this machine.

### 4. Opt-in Compact Output (`--compact`)

Pass `--compact` in `--jsonl` or `replay` mode to emit compact JSON output:

```bash
./bin/nexus replay ./examples/search-replay.jsonl --allow-unsigned --params-file ./examples/params.json --compact
```

Or with JSONL streaming:

```bash
printf '%s\n' '{"id":"1","op":"ping"}' '{"id":"2","op":"exit"}' | ./bin/nexus --jsonl --compact
```

### 5. Sandbox Diagnostics

```bash
./bin/nexus --sandbox-probe
```

## Tests & Benchmarks

- **Native offline unit tests (`scripts/native-test.sh`):**
  ```bash
  npm run test:native
  ```
  Runs `cargo test --offline --locked --manifest-path native/Cargo.toml` with project-local `CARGO_HOME`, `RUSTUP_HOME`, and `CARGO_TARGET_DIR`.

- **Native benchmarks:**
  ```bash
  npm run bench:native
  ```

- **JS Playwright oracle tests & benchmarks (oracle only, not production):**
  - `npm run test:unit` — Node.js unit, protocol, and isolation tests.
  - `npm run test:e2e` — Node.js / Playwright oracle E2E tests (requires an environment where Chrome's native sandbox is permitted).
  - `npm run test:worker` — Worker deployment, stage, and pipe tests.
  - `npm run bench -- --protocol-only` — JS oracle protocol-only benchmark.
  - `npm run bench` — JS oracle full benchmark.
  - `npm run bench:stages` — JS oracle stage benchmark.

## Known Sandbox Limitation

Inside an outer unprivileged container sandbox that blocks `setns`/`clone` user namespaces (`ENOSYS`), headless Chrome with its native sandbox enabled aborts at startup. Nexus intentionally never passes `--no-sandbox` or weakens browser isolation.
