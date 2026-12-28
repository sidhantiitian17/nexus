# Deterministic Source-Bound Context Packs (`nexus context`)

`nexus context` adds a read-only, deterministic, source-bound local context
pack builder and exact-byte span reader to the native Rust binary.

Design invariants were adapted from MIT-licensed
[`Latent-Space-Reasoning`](https://github.com/Devansh/Latent-Space-Reasoning)
at commit `a41fdc6320ffbe1df2185ad86203373992d7a4a0` (Copyright (c) 2026
Devansh): `experiments/latent_context_app.py`, `experiments/context_pack.py`,
`experiments/context_spans.py`, `experiments/context_compact.py`,
`experiments/latent_context.py`, and
`experiments/memory/explicit_reference_memory.py`.

No new Cargo dependencies were added (reuses `std`, `serde`, `serde_json`,
and `ring` SHA-256 already in `native/Cargo.lock`). No authority, ledger,
approval, bundle, or network code was modified.

## Scope & honest limits

- **No latent reasoning claims.** Ranking is pure deterministic stop-word
  filtered lexical overlap with heading and year boosts plus round-robin facet
  interleaving. There is no encoder, vector index, neural model, GPU, or
  server.
- **Byte identity only.** `byte_verified: true` (`BYTE_IDENTITY_ONLY`) confirms
  the returned slice matches exact UTF-8 bytes and SHA-256 in the pinned
  source file. `semantic_support` is always `READER_MUST_ASSESS`.
- **Completeness is unknown.** `coverage.completeness` and
  `coverage.not_in_memory` are always `UNKNOWN`. Missing hits never prove
  absence.
- **No recursive discovery.** Callers pass an explicit allow-list (`--file`
  or `--manifest`). Symlinks, path escapes outside `--root`, duplicate files,
  non-UTF-8 inputs, and manifest SHA-256 pin mismatches fail closed (exit 2).
- **Zero side effects.** `nexus context` makes zero writes to `NEXUS_HOME`,
  the ledger, or source files, and performs zero network calls.
- **Differences from Python LSR.**
  - Python LSR (`a41fdc63...`) requires Python 3.11+, `pydantic`, `mcp`,
    `numpy`, `psutil`, an optional cached `tiktoken` `o200k_base` file, and a
    prebuilt index served over loopback HTTP/MCP. It could not be executed in
    this environment (Python 3.10.12, missing `pydantic`, `mcp`, `tiktoken`).
  - Nexus omits wall-clock `seconds` and random UUIDs from the pack payload
    so repeated runs produce **byte-for-byte identical output** and a
    deterministic `pack_id` (`ctxp_<16hex>`).
  - Nexus does not apply LSR's evaluator-filename regex (`results`, `criteria`,
    etc.) so explicit user files with those names are allowed.
  - Omission recovery points directly to `nexus context open` rather than a
    warm server cursor (`continuation` tokens are intentionally omitted).
  - Inline omission records are admitted only while the full serialized pack
    stays inside budget; on tight budgets with long absolute paths,
    `omission_ledger.total` stays exact even when `omission_ledger.returned`
    is `0`.

## Commands

```sh
# Build a deterministic context pack from explicit files
nexus context pack \
  --query "latency budget retention window checksum" \
  --root /path/to/corpus \
  --file /path/to/corpus/architecture.md \
  --file /path/to/corpus/retention.md \
  --budget-bytes 8192 \
  --budget-tokens 6000 \
  --max-spans 8 \
  --format json|compact \
  --intent answer|explore|find_all

# Or use a strict JSON manifest (source_root, allowed_paths, optional pins)
nexus context pack --query "..." --manifest /path/to/manifest.json

# Exact-byte source-bound reader (also used in omission exact_reader pointers)
nexus context open \
  --file /path/to/corpus/architecture.md \
  --start-byte 0 \
  --end-byte 512 \
  --max-bytes 16000 \
  --expect-sha256 <64-lowercase-hex>
```

Top-level `--compact` / `--terse` flags are refused with `context` (use
`--format compact` on `context pack` instead).

## Documented local tokenizers

No tokenizer is downloaded or embedded:

1. **`utf8_bytes_upper_bound`** (enforced budget tokenizer, identical to LSR's
   offline `OutputMeter` fallback): `len(text.encode("utf-8"))`. Guaranteed
   conservative upper bound for byte-level BPE tokenizers.
2. **`ws_punct_v1`** (benchmark-only secondary metric): regex count of
   `[A-Za-z0-9_]+|[^\sA-Za-z0-9_]`. Uncalibrated lexical estimate, not a
   model tokenizer.

Budget bounds enforced strictly (exit 2 outside range):
- `--budget-bytes`: `2048..=48000` (default `48000`)
- `--budget-tokens`: `512..=6000` (default `6000`)
- `--max-spans`: `1..=16` (default `8`)

Structural units (Markdown ATX sections, fenced code blocks, explicitly closed
`CONSOLIDATED STATEMENTS OF ...` / `CONSOLIDATED BALANCE SHEETS` tables with
`See accompanying notes to ... financial statements` footers, or whole files)
are never clipped mid-unit. Literal inline Markdown references
`[label](destination)` are extracted outside fenced code blocks, inline code
spans, HTML comments, and images, and classified as
`MANIFEST_RESOLVED_UNFETCHED`, `EXTERNAL_UNFETCHED`, `UNRESOLVED_OUT_OF_SCOPE`,
or `UNRESOLVED_ANCHOR_ONLY` (capped at 8 refs / 2048 bytes per span).

## Measured comparison (same workload)

Workload: 8 synthetic Markdown files totaling **23,462 B** (**3,391**
`ws_punct_v1` tokens, 15 structural units), query
`"latency budget retention window checksum"`, 3 oracle relevant sections
totaling **837 B**. Measured with the debug binary (`native/target/debug/nexus`,
subprocess wall time, n=5 runs per mode; raw baseline is Python file read).

| Mode | Output B | vs raw B | `utf8_bytes_upper_bound` | `ws_punct_v1` | vs raw tok | Median ms (min–max) | Oracle hits | Retention | Citations | Refs (res/ext/unres) | Omitted (inline) | Determinism |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Raw full corpus | 23,462 | — | 23,462 | 3,391 | — | 1.652 | 3/3 | 100.0% | 0 | 0/0/0 | 0 (0) | n/a |
| `json` @ 3500 B | 3,470 | -85.2% | 3,470 | 895 | -73.6% | 46.996 (38.445–57.310) | 2/3 | 59.7% | 2 | 1/1/1 | 2 (0) | 5/5 identical |
| `compact` @ 3500 B | 3,443 | -85.3% | 3,443 | 896 | -73.6% | 53.987 (41.002–64.624) | 2/3 | 59.7% | 2 | 1/1/1 | 2 (0) | 5/5 identical |
| `json` @ 4096 B | 3,470 | -85.2% | 3,470 | 895 | -73.6% | 41.329 (29.860–57.114) | 2/3 | 59.7% | 2 | 1/1/1 | 2 (0) | 5/5 identical |
| `compact` @ 4096 B | 3,443 | -85.3% | 3,443 | 896 | -73.6% | 29.978 (24.962–33.362) | 2/3 | 59.7% | 2 | 1/1/1 | 2 (0) | 5/5 identical |
| `json` @ 8192 B | 5,242 | -77.7% | 5,242 | 1,338 | -60.5% | 35.752 (33.938–36.924) | 3/3 | 100.0% | 4 | 2/2/1 | 0 (0) | 5/5 identical |
| `compact` @ 8192 B | 4,913 | -79.1% | 4,913 | 1,263 | -62.8% | 40.832 (34.992–41.577) | 3/3 | 100.0% | 4 | 2/2/1 | 0 (0) | 5/5 identical |

SHA-256 prefixes (12 hex) across 5 identical runs:
`json@3500` `f24fe0f33711`, `compact@3500` `23fdc5353397`,
`json@4096` `0e3ad94e0107`, `compact@4096` `9ee3812bbcf1`,
`json@8192` `c7ee90dfffef`, `compact@8192` `7c7220e21b22`.

Observations:
- Relative to raw full-corpus delivery, `nexus context pack` cuts output by
  **77.7–85.3%** in bytes and **60.5–73.6%** in `ws_punct_v1` tokens while
  adding byte-verified SHA-256 citations, literal link resolution, strict
  budget enforcement, and exact omission counts (with zero writes to
  `NEXUS_HOME`).
- At 4 spans (`8192 B`), `compact` saves **329 B (-6.3%)** and **75
  `ws_punct_v1` tokens (-5.6%)** over `json` with lossless round-trip. At
  2 spans (`3500/4096 B`), `compact` saves only **27 B** because
  `span_defaults`/`span_aliases` envelope keys nearly offset factoring.
- Latency overhead vs raw Python read is expected (~30–54 ms subprocess wall
  on an unoptimized debug binary doing symlink/containment checks, SHA-256,
  structural parsing, link masking, and self-stabilized JSON serialization).

## Verification commands

```sh
umask 022
# Unit tests (5/5 passed pre-refactor, debuginfo=0 under 1.6 GiB free RAM)
CARGO_BUILD_JOBS=1 RUSTFLAGS="-C debuginfo=0" \
  cargo test --manifest-path native/Cargo.toml --locked --bin nexus context_pack::tests

# Integration binary tests (3 consecutive post-clippy runs, 5/5 passed each: 0.38s, 0.41s, 0.37s)
cargo test --manifest-path native/Cargo.toml --locked --test context_pack_cli
cargo test --manifest-path native/Cargo.toml --locked --test context_pack_cli
cargo test --manifest-path native/Cargo.toml --locked --test context_pack_cli

# Style and static checks
cargo fmt --manifest-path native/Cargo.toml -- --check
cargo check --manifest-path native/Cargo.toml --locked --all-targets
cargo clippy --manifest-path native/Cargo.toml --locked --all-targets -- -D warnings
```
