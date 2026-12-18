# Nexus Browser Runtime

A native Rust terminal browser for deterministic workflows over private
Chrome DevTools Protocol pipes. Start with [AGENTS.md](AGENTS.md),
[progress](PROGRESS.md) and [open tasks](TASKS.md).

## Fresh checkout

Linux x86-64 and Google Chrome at `/opt/google/chrome/chrome` are required
for browser execution. Install a C compiler, linker and common build tools.
Use the project-local Rust installer below on a new machine. The first
build fetches the locked dependencies. No host deployment is needed.

```bash
bash scripts/rust-toolchain.sh
bash scripts/native-build.sh --locked
bash scripts/native-test.sh
bash scripts/build-abc.sh --check
printf '%s\n' '{"op":"ping"}' | bin/nexus --jsonl
bin/nexus --sandbox-probe
```

For the optional Node 20+ oracle, run `npm ci --ignore-scripts`, followed
by `npm run test:unit`, `npm run test:worker` and `npm run test:e2e`.
Python benchmark clients use Python 3.11+ and tiktoken. Install tiktoken
in a virtual environment before running them. The initial tokenizer setup
requires network access. Stock Browse comparison requires separate research
dependencies. See [UPSTREAM.md](UPSTREAM.md) for the pinned revision.


## Phase 5 development interface

A version 1 recipe binds booleans, integers or strings to instruction fields.
Use only non-secret values. Save the recipe and returned digest in your own
project file. In a new process send the same compile request with the
expected digest to rebuild the session-local plan under current grants.
Compiled instructions are never loaded as untrusted bytecode.

```json
{"op":"compile","recipe":{"version":1,"bindings":{"offset":1000},"steps":[{"op":"at","us":{"var":"offset"}}]}}
```

Use the returned digest in the following commands in the same JSONL session.

```json
{"op":"invoke","digest":"<digest>"}
{"op":"subscribe","digest":"<digest>","event":{"kind":"deadline","afterUs":5000}}
{"op":"listen","digest":"<digest>"}
{"op":"unsubscribe","digest":"<digest>"}
{"op":"forget","digest":"<digest>"}
```

Up to 16 plans may be cached per process. Text and mutation subscriptions
use browser events during an explicit listen. Deadline offsets start at
listen. Health and completed subscriptions react to successful top-level
commands. Reactions do not recurse. Use separate processes for independent
concurrent sessions. Only read-only waits may use `retryWait` with 1–3 attempts.

The opt-in fixture health request uses a destination-bound encrypted
in-memory capability. `{"op":"revokeFixture"}` drops that grant for the
session. There is no credential import, external API discovery or model
provider connection in this build. See [verification](bench/PHASE5.md)
and [remaining work](TASKS.md).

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

### 3. Deterministic Parameterized Replay

```bash
./bin/nexus replay ./examples/search-replay.jsonl --params-file ./examples/params.json
```

### 4. Opt-in Compact Output (`--compact`)

Pass `--compact` in `--jsonl` or `replay` mode to emit compact JSON output:

```bash
./bin/nexus replay ./examples/search-replay.jsonl --params-file ./examples/params.json --compact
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
