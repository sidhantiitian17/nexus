# Section 18 Benchmark Reproducibility Guide

Everything in `benchmarks/compare/` is standalone, portable, offline-capable, and leaves production source files untouched. No machine-specific absolute paths are stored in committed results or scripts.

## Prerequisites

- **Node.js 24.x** (verified on `v24.22.3`, npm `10.8.3`).
- **`git` and `tar`** (for extracting `packages/blackboard-mcp` from the pinned `irys-stateful-swarms` commit via `git archive`).
- **Python 3.12+** (optional; used only for the stdlib-only `irys-python-blackboard` component benchmark).
- **`/usr/bin/time`** (optional; used for Nexus CLI peak RSS sampling).
- **Local `irys-stateful-swarms` checkout** pinned to commit `df4904836f9132288ecc110192798d59ab00f943`:
  ```bash
  git clone https://github.com/dl1683/irys-stateful-swarms.git <IRYS_SOURCE_REPO>
  git -C <IRYS_SOURCE_REPO> checkout --detach df4904836f9132288ecc110192798d59ab00f943
  ```
- **Populated npm cache** (for `--irys-offline`) or network access (use `--irys-online`).
- **Pre-built Nexus release binaries** passed explicitly by path and revision label.

## 1. Verify Pinned IRYS Reference Harness

```bash
node benchmarks/reference/irys-blackboard/run-reference.mjs \
  --source-repo <IRYS_SOURCE_REPO> \
  --offline \
  --repeat 3
```

Verifies `HEAD`, extracts the 29 committed files under `packages/blackboard-mcp` via `git archive` into a temp directory, audits install scripts (`0` install scripts, `0` `binding.gyp`), runs `npm ci --ignore-scripts --offline`, builds, executes upstream `npm test`, and verifies 3/3 deterministic stdio captures against the 5 saved golden fixtures.

## 2. Run Baseline + `nexus-mcp` + Pinned IRYS Comparison

```bash
node benchmarks/compare/run-comparison.mjs \
  --runs 5 \
  --nexus-baseline <PATH_TO_BASELINE_NEXUS_BIN> \
  --nexus-baseline-rev b7f1b6b-equivalent \
  --nexus-mcp <PATH_TO_NEXUS_MCP_BIN> \
  --nexus-mcp-rev nexus-mcp-release \
  --irys-source-repo <IRYS_SOURCE_REPO> \
  --irys-offline \
  --python python3.12 \
  --out-dir benchmarks/results/section18
```

## 3. Add Follow-On Candidate Binaries

Pass any number of follow-on feature or integration binaries using `--candidate` (repeatable, quoted so `|` is not parsed by the shell) or the single-candidate shorthand flags:

```bash
# Repeatable form (multiple candidates)
node benchmarks/compare/run-comparison.mjs \
  --runs 5 \
  --nexus-baseline <BASELINE_BIN> --nexus-baseline-rev <BASELINE_REV> \
  --candidate 'label=feat-coverage,bin=<COVERAGE_BIN>,rev=<COVERAGE_REV>,modes=cli|mcp' \
  --candidate 'label=integration,bin=<INTEGRATION_BIN>,rev=<INTEGRATION_REV>,modes=cli|mcp' \
  --irys-source-repo <IRYS_SOURCE_REPO> \
  --irys-offline \
  --out-dir benchmarks/results/candidates
```

```bash
# Shorthand form (single candidate, no quoting needed)
node benchmarks/compare/run-comparison.mjs \
  --runs 5 \
  --candidate-label followon-cand \
  --candidate-bin <CANDIDATE_BIN> \
  --candidate-rev <CANDIDATE_REV> \
  --candidate-modes cli,mcp \
  --skip-irys-mcp \
  --skip-irys-python \
  --out-dir benchmarks/results/followon-cand
```

Supported flags:
- `--runs N` — runs per target (default `3`; enforces `N >= 3` unless `--allow-few-runs` is explicitly set).
- `--nexus-baseline PATH` / `--nexus-baseline-rev REV` — baseline binary and revision label (runs `cli` + `mcp-check`).
- `--nexus-mcp PATH` / `--nexus-mcp-rev REV` — MCP binary and revision label (runs `cli` + `mcp`).
- `--candidate 'label=NAME,bin=PATH,rev=REV[,modes=cli|mcp]'` — repeatable candidate binary spec.
- `--candidate-label NAME --candidate-bin PATH --candidate-rev REV [--candidate-modes cli,mcp]` — single candidate shorthand.
- `--irys-source-repo DIR` — pinned `irys-stateful-swarms` checkout.
- `--irys-offline` / `--irys-online` — `npm ci --ignore-scripts` cache mode (default `--irys-offline`).
- `--skip-irys-mcp` / `--skip-irys-python` — skip IRYS targets when iterating on Nexus candidates.
- `--python BIN` — Python 3.12+ executable for `benchmarks/compare/irys_python_bench.py`.
- `--out-dir DIR` — destination for `summary.json`, `raw-runs.json`, and `metrics.csv`.

## Outputs & Path Sanitization

Every run writes three files into `--out-dir`:
1. `summary.json` — environment metadata, binary SHA-256 digests, aggregated functional/timing/resource metrics, and IRYS Python component status.
2. `raw-runs.json` — per-run wall-clock times, individual operation latencies, payload bytes, disk bytes, peak RSS, and probe outcomes.
3. `metrics.csv` — flat CSV summary across measured targets.

Before writing JSON, the runner replaces temp directories, home directories, binary paths, `--irys-source-repo`, `--out-dir`, and hostname with logical placeholders (`<TMP>`, `<HOME>`, `<BIN:<label>>`, `<IRYS_SOURCE_REPO>`, `<OUT_DIR>`, `<HOST>`).

## Recorded Verification Environment

- OS / Kernel: `linux` `6.8.0-1060-aws` (`x64`)
- CPU / RAM: `2` vCPUs (`Intel(R) Xeon(R) Processor`), `7,932 MiB` RAM
- Node.js / npm: `v24.22.3` / `10.8.3`
- Python: `3.12.16` (stdlib only)
- Pinned IRYS commit: `df4904836f9132288ecc110192798d59ab00f943`
- `nexus-baseline` binary SHA-256: `a57755ad1a793480a9f1a48c3e4136151acde474aeb1c0f88a5cc0ecf69633b9`
- `nexus-mcp` binary SHA-256: `c8feba330f39e3893d502de9f30e86ea16ff32bebcbcc1ccbea907581cf929e4`
- Timestamp (UTC): `2026-12-26T19:08:18.935Z`

## Smoke Verification Performed

- Existing reference harness verified offline (`50 passed, 0 failed`, `3/3` identical normalized captures).
- Comparative suite executed with `--runs 5` (`benchmarks/results/section18/`).
- Follow-on candidate shorthand flags verified with `--runs 3` against a temp `--out-dir` (`followon-smoke-cli` and `followon-smoke-mcp` completed).
- Path leak check on `benchmarks/results/section18/` confirmed zero local absolute paths.
