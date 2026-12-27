# Read-Only Research Ledger Visualization (`docs/VISUALIZATION.md`)

Adds an opt-in, read-only, native Rust CLI visualization exporter for the
authenticated Nexus research ledger (`ledger.jsonl`) with zero new Cargo
dependencies.

Implementation lives in [visualize.rs](../native/src/visualize.rs), with
minimal CLI wiring in [main.rs](../native/src/main.rs) (`mod visualize;`, help
line, `validate_ledger_args`, and `run_ledger_mode`). No existing ledger,
research, coverage, signal, convergence, iteration, or MCP modules were modified.

## Attribution (IRYS Inspection, No Code Copied)

Inspected `dl1683/irys-stateful-swarms` (MIT License, Copyright (c) 2026
Devansh, pinned commit `df4904836f9132288ecc110192798d59ab00f943`):
- `packages/blackboard-mcp/src/render/mermaid.ts`
- `packages/blackboard-mcp/src/render/html.ts`

Adopted principles and hardened differences:
- **Adopted**: typed node/edge Mermaid diagrams (`TD`/`LR`, `classDef` styling,
  entry bounds) and single-file self-contained HTML report layout (overview
  metrics, readiness/blockers, disputes, missing evidence, document coverage
  bars, iteration history, and `@media print` stylesheet).
- **Rejected / Hardened**:
  - **No scripts or active content**: zero `<script>`, zero inline event
    handlers, zero `<link>`, zero `<a>` / active hyperlinks, zero external
    requests, zero `localStorage`, zero Canvas runtime, and a strict
    `Content-Security-Policy` meta header (`default-src 'none'; style-src
    'unsafe-inline'; base-uri 'none'; form-action 'none';`).
  - **Safe generated IDs**: Mermaid and HTML identifiers are strictly
    generated lowercase ASCII (`<prefix>_<seq>` or `<prefix>_<16-hex SHA-256>`)
    instead of stripping characters from raw untrusted IDs (preventing empty
    IDs, collisions, leading digits, and Mermaid keyword collisions like `end`
    or `subgraph`).
  - **Strict untrusted-label handling**: C0/C1 control characters and Unicode
    bidi overrides are replaced with spaces, whitespace is collapsed, text is
    truncated strictly on UTF-8 scalar boundaries, and labels are escaped per
    target format (HTML entities, Mermaid directive/entity escaping including
    `#`, `%`, backticks, brackets, and pipes, and Markdown link/autolink/table
    neutralization).
  - **Reused projections (no duplicated logic)**: delegates directly to
    `ledger::load_ledger`, `research::evaluate_facts`,
    `convergence::evaluate_from_facts`, `coverage::compute_coverage`,
    `coverage::coverage_summary`, `signals::project_signals`,
    `iterations::project_state`, `ledger::corroboration_valid`, and
    `ledger::dispute_resolution_valid`.
  - **Deterministic bounded output**: priority-ordered (disputed/unverified/
    critical first), fixed ordering, explicit omission counters per section
    plus `budgetTrimmed`/`truncated`, and strict serialized byte budgets without
    mid-token slicing.

## CLI Commands

```sh
nexus ledger visualize --format json
nexus ledger visualize --format markdown
nexus ledger visualize --format mermaid --direction LR
nexus ledger visualize --format html --budget-bytes 32768 --max-nodes 80 --max-edges 160 --max-items 50 --max-label-bytes 64
```

Strict option contract (`LEDGER_INVALID`, exit code `2` on violation):
- `--format <json|markdown|mermaid|html>` (required; aliases `md`, `mmd` accepted)
- `--budget-bytes <256..=262144>` (default `32768`)
- `--max-nodes <1..=500>` (default `80`)
- `--max-edges <0..=1000>` (default `160`)
- `--max-items <1..=200>` (default `50`)
- `--max-label-bytes <12..=256>` (default `64`)
- `--direction <TD|LR>` (default `TD`)

Output writes directly to stdout and never creates or modifies files or
lockfiles. Empty `NEXUS_HOME` yields a valid empty report without creating any
files. Tampered ledgers fail closed with `LEDGER_CORRUPT` (exit code `2`).

## Included Sections

Every format (within bounds/budget) covers:
1. **Readiness**: `ready`/`converged`, gate counts, and priority-ordered blockers
   from `convergence::evaluate_from_facts`.
2. **Task / Agent Ownership**: per-agent summary counts, active claim leases, and
   active iteration assignments.
3. **Evidence & Corroboration**: facts with bound/unverified status and
   sanitized citation host (never full URLs with query tokens), plus validated
   independent corroborations (and `invalidCorroborationsIgnored` count).
4. **Disputes**: active disputes and valid explicit dispute resolutions.
5. **Missing Evidence**: corrupt registry warning, unverified facts, required
   unverified documents, and active `MISSING_EVIDENCE`, `MISSING_CITATION`, and
   `STALE_FINDING` signals.
6. **Signals**: projected active/resolved/expired signals.
7. **Document Coverage**: per-document revision, required/optional status, read
   status, section ratio, basis-point coverage (pure CSS bar in HTML), and
   separate extract-verification flag.
8. **Iterations**: run state, iteration/budget/no-progress counters, stop
   reason, unresolved questions, and bounded history.
9. **Omissions**: explicit per-collection omission counts, graph node/edge
   omissions, `invalidCorroborationsIgnored`, `budgetTrimmed`, and `truncated`.

## Verification Counts

- **Test-first baseline** ([visualize_cli.rs](../native/tests/visualize_cli.rs)
  before wiring `main.rs`): **0 passed; 3 failed** (0.03s).
- **Post-implementation checks** (`umask 022 CARGO_BUILD_JOBS=1`):
  - `cargo fmt --manifest-path native/Cargo.toml --check`: **pass** (exit 0)
  - `cargo check --offline --locked --manifest-path native/Cargo.toml --all-targets`: **pass** (exit 0, 23.64s)
  - `cargo clippy --offline --locked --manifest-path native/Cargo.toml --all-targets -- -D warnings`: **pass** (exit 0, 0.35s cached)
  - Unit tests (`visualize::`, `iterations::`, `convergence::`, `signals::`, `coverage::`, `ledger::`, `research::`): **61 passed; 0 failed** (0.47s; 1336 filtered out; includes 4 `visualize::tests::*`)
  - Real-binary CLI suite `visualize_cli` (all 4 formats x3 per run, **3 consecutive runs**):
    - Run 1: **3 passed; 0 failed** (0.21s)
    - Run 2: **3 passed; 0 failed** (0.29s)
    - Run 3: **3 passed; 0 failed** (0.43s)
  - Existing regression suites (default surfaces unaffected):
    - `convergence_mcp`: **6 passed; 0 failed** (1.72s)
    - `research_mcp`: **8 passed; 0 failed** (1.25s)

Exact commands:

```sh
umask 022 && cargo fmt --manifest-path native/Cargo.toml --check
umask 022 && CARGO_BUILD_JOBS=1 cargo check --offline --locked --manifest-path native/Cargo.toml --all-targets
umask 022 && CARGO_BUILD_JOBS=1 cargo clippy --offline --locked --manifest-path native/Cargo.toml --all-targets -- -D warnings
umask 022 && CARGO_BUILD_JOBS=1 cargo test --offline --locked --manifest-path native/Cargo.toml --bin nexus -- visualize:: iterations:: convergence:: signals:: coverage:: ledger:: research::
umask 022 && CARGO_BUILD_JOBS=1 cargo test --offline --locked --manifest-path native/Cargo.toml --test visualize_cli
umask 022 && CARGO_BUILD_JOBS=1 cargo test --offline --locked --manifest-path native/Cargo.toml --test research_mcp --test convergence_mcp
```

## Limits

- **Static output only**: HTML intentionally omits interactive graph pan/zoom,
  filtering, replay, and PNG export because no JavaScript is emitted.
- **No active links or raw URLs**: citations show sanitized hostnames only to
  avoid clickable links and accidental query-token leakage.
- **Tiny-budget refusal**: if `--budget-bytes` is smaller than the minimal
  valid envelope for the chosen format (for example, `256` bytes for HTML), the
  command fails explicitly with `LEDGER_INVALID` (exit code `2`) instead of
  emitting truncated/invalid markup or overflowing the budget.
- **Point-in-time claim lease evaluation**: `activeClaims` depends on current
  wall-clock Unix time when reading the ledger, so repeated CLI runs are
  byte-identical unless a lease expires or the ledger changes between runs.
- **Inherited trust boundary**: relies on STATE-AUTH-01 (`state.key` at `0600`
  beside `ledger.jsonl`) and single-machine file layout; does not verify
  semantic truth of extracted text.
- **No Mermaid CLI rendering in CI**: Mermaid output is validated structurally
  (direction, safe IDs, escaping, zero directives/click/href) without bundling
  a Node/Mermaid renderer.
