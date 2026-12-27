# Final Comparative Benchmark Report (Debug Binaries, Offline, 3 Runs)

This report records the offline, zero-model, deterministic execution of the unmodified `benchmarks/compare/run-comparison.mjs` harness (`--runs 3`) across six Nexus debug binaries (`dev` profile, unoptimized + debuginfo) and the pinned IRYS commit `df4904836f9132288ecc110192798d59ab00f943`.

- **No harness, README, production source, or git history edits** were made.
- **No network access, LLM/model calls, paid APIs, or private data** were used (`model_calls = 0`, `token_consumption = null`, `cost_usd_per_task = 0`).
- **Sanitization:** Local absolute paths, usernames, hostnames, and secrets are omitted or replaced with logical placeholders (`<BIN:*>`, `<IRYS_SOURCE_REPO>`, `<OUT_DIR>`, `<HOME>`, `<TMP>`, `<HOST>`).

## Environment

- **Recorded at (UTC):** `2026-12-27T00:29:39.535Z`
- **OS / Kernel / Arch:** `linux` `6.8.0-1060-aws` (`x64`)
- **CPU / RAM:** `2` vCPUs (`Intel(R) Xeon(R) Processor`), `7,932` MiB RAM
- **Rust / Cargo:** `rustc 1.100.1 (20ddd0171 2026-11-25)` / `cargo 1.100.1 (3acc79c0c 2026-11-05)`
- **Node.js / npm:** `v24.22.3` / `10.8.3`
- **Python:** `3.12.16` (stdlib only for component benchmark)
- **Umask for build & run:** `022`
- **Runs per target:** `3` (`--runs 3`)
- **Percentile method:** linear interpolation (type 7)
- **Pinned IRYS commit (`git rev-parse HEAD` verified):** `df4904836f9132288ecc110192798d59ab00f943`

## Exact Portable Commands

### 1. Rebuild Debug Binaries Offline (Locked, `-j1`, `umask 022`)

```bash
umask 022
for repo in \
  <NEXUS_AUDIT_REPO> \
  <NEXUS_MCP_REPO> \
  <NEXUS_INTEGRATION_REPO> \
  <NEXUS_ITERATIONS_REPO> \
  <NEXUS_SYNTHESIS_REPO> \
  <NEXUS_CANDIDATE_REPO>; do
  cargo build --manifest-path "$repo/native/Cargo.toml" --offline --locked -j1
done
```

### 2. Run Unmodified Comparative Harness Offline

```bash
umask 022
node benchmarks/compare/run-comparison.mjs \
  --runs 3 \
  --nexus-baseline <NEXUS_AUDIT_BIN> --nexus-baseline-rev b7f1b6b \
  --nexus-mcp <NEXUS_MCP_BIN> --nexus-mcp-rev 0609550 \
  --candidate 'label=nexus-integration,bin=<NEXUS_INTEGRATION_BIN>,rev=d5bd78b,modes=cli|mcp' \
  --candidate 'label=nexus-iterations,bin=<NEXUS_ITERATIONS_BIN>,rev=dd5a2a2,modes=cli|mcp' \
  --candidate 'label=nexus-synthesis,bin=<NEXUS_SYNTHESIS_BIN>,rev=cec6050,modes=cli|mcp' \
  --candidate 'label=nexus-candidate,bin=<NEXUS_CANDIDATE_BIN>,rev=2911215,modes=cli|mcp' \
  --irys-source-repo <IRYS_SOURCE_REPO> \
  --irys-offline \
  --python python3.12 \
  --out-dir benchmarks/results/final
```

Note on binary build state: `nexus-audit`, `nexus-mcp`, `nexus-iterations`, `nexus-synthesis`, and `nexus-candidate` were already up-to-date for Cargo's `dev` profile (`0.45s–2.06s`), while `nexus-integration` waited on a build directory lock and completed in `1m 09s`. Pre-existing file permissions on the two older debug binaries (`nexus-audit`, `nexus-mcp`) remained `0777` because Cargo did not relink them; the other four binaries are `0755`. Newly generated files under `benchmarks/results/final/` were created under `umask 022` (`0755` dir, `0644` files).

## Evaluated Artifacts & Provenance

| Label | Revision Label | Verification Note | Binary / Artifact Bytes | SHA-256 / Version |
|---|---|---|---:|---|
| `nexus-baseline` (`nexus-audit`) | `b7f1b6b` | Supplied label (worktree `.git` gitfile unreadable in sandbox) | `126,630,488` | `69c88aeb148700b20e2c8519c84d799e70f38f0bee6088aba8b07d5b041673a5` |
| `nexus-mcp` | `0609550` | Supplied label (worktree `.git` gitfile unreadable in sandbox) | `126,855,904` | `6bb2d00305e1436436ea9f7b580f79d9b884603b6f3cdb469e0b36a41281f7aa` |
| `nexus-integration` | `d5bd78b` | Supplied label (worktree `.git` gitfile unreadable in sandbox) | `139,433,344` | `d72f1296ae2de5e96eb2d29c7342f8442bcec69267858d857dc006ab064e1d7e` |
| `nexus-iterations` | `dd5a2a2` | Supplied label (worktree `.git` gitfile unreadable in sandbox) | `132,480,008` | `391658e6627c1236ef89f25b8ec280d63ff76ab956a73b28cd460cced6497619` |
| `nexus-synthesis` | `cec6050` | Supplied label (worktree `.git` gitfile unreadable in sandbox) | `133,590,224` | `46ccc9261d4adc2d09aa1ef30f18793f4c8cf7a30d689226d3b298da7d5690c9` |
| `nexus-candidate` | `2911215` | Supplied label (worktree `.git` gitfile unreadable in sandbox) | `132,285,488` | `3be9ed932c4f50b2dd6738a8fd894f3475c1e5a87f0cd31875ecf3267cfe9909` |
| `irys-blackboard-mcp` | `df4904836f9132288ecc110192798d59ab00f943` | Verified via `git rev-parse HEAD` | N/A (`git archive` + `npm ci --ignore-scripts --offline`) | `package.json`: `0.2.4`; `package-lock.json` root: `0.2.0` |
| `irys-python-blackboard` | `df4904836f9132288ecc110192798d59ab00f943` | Verified via `git rev-parse HEAD` | N/A (component-only stdlib) | Python `3.12.16` |
| Full IRYS Python swarm engine | `df4904836f9132288ecc110192798d59ab00f943` | **`BLOCKED`** offline | N/A | 13 missing external packages + live LLM provider required |

## MCP Tool Exposure & Security Probe Counts

| Target | Status | Default `--mcp` research tools | Read-only `--mcp --research` (research / total) | Read-write `--mcp --research --research-agent` (research / total) | RO write refusal | Spoofed agent RPC code | `consent_approve` refusal |
|---|---|---:|---:|---:|---|---:|---|
| `nexus-baseline-mcp` | `UNSUPPORTED_BY_BINARY` (`code=2`) | N/A | N/A | N/A | N/A | N/A | N/A |
| `nexus-mcp-mcp` (`0609550`) | Supported | `0` | `3` / `51` | `9` / `57` | `RESEARCH_AGENT_REQUIRED` | `-32602` | `CONSENT_HUMAN_ONLY` |
| `nexus-candidate-mcp` (`2911215`) | Supported | `0` | `7` / `55` | `18` / `66` | `RESEARCH_AGENT_REQUIRED` | `-32602` | `CONSENT_HUMAN_ONLY` |
| `nexus-synthesis-mcp` (`cec6050`) | Supported | `0` | `8` / `56` | `19` / `67` | `RESEARCH_AGENT_REQUIRED` | `-32602` | `CONSENT_HUMAN_ONLY` |
| `nexus-iterations-mcp` (`dd5a2a2`) | Supported | `0` | `8` / `56` | `22` / `70` | `RESEARCH_AGENT_REQUIRED` | `-32602` | `CONSENT_HUMAN_ONLY` |
| `nexus-integration-mcp` (`d5bd78b`) | Supported | `0` | `9` / `57` | `23` / `71` | `RESEARCH_AGENT_REQUIRED` | `-32602` | `CONSENT_HUMAN_ONLY` |

## Performance & Footprint Metrics (Raw, `n=3` Runs Each)

> **Lifecycle warning:** Process lifecycles, binary profiles (`dev` debug binaries for Nexus vs Node.js runtime for `irys-blackboard-mcp` vs in-process Python), and operation semantics differ across target families. Do **not** compare cold-spawn CLI timings directly against persistent stdio MCP or in-process Python timings, and do **not** compare these debug-binary timings directly against prior release-binary runs in `docs/irys/PERFORMANCE_COMPARISON.md`.

| Target | Revision | Lifecycle | Ops/run | Wall p50 (ms) | Wall p95 (ms) | Wall min–max (ms) | Op p50 (ms) | Op p95 (ms) | Payload Mean (B) | Primary Summary Mean (B) | Disk Mean (B) | Peak RSS Max (KiB) |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `nexus-baseline-cli` | `b7f1b6b` | Cold spawn per op | 17 | `94.826` | `183.037` | `91.103–192.838` | `5.408` | `15.274` | `7,435` | `681` | `3,579` | `14,208` |
| `nexus-mcp-cli` | `0609550` | Cold spawn per op | 17 | `261.199` | `329.325` | `196.302–336.894` | `12.804` | `36.747` | `8,288` | `681` | `3,579` | `14,592` |
| `nexus-integration-cli` | `d5bd78b` | Cold spawn per op | 17 | `202.308` | `290.834` | `178.145–300.670` | `10.793` | `25.551` | `8,288` | `681` | `3,579` | `16,000` |
| `nexus-iterations-cli` | `dd5a2a2` | Cold spawn per op | 17 | `396.990` | `474.386` | `260.139–482.985` | `18.224` | `43.180` | `8,288` | `681` | `3,579` | `15,360` |
| `nexus-synthesis-cli` | `cec6050` | Cold spawn per op | 17 | `401.938` | `580.409` | `233.065–600.239` | `17.233` | `56.015` | `8,288` | `681` | `3,579` | `16,000` |
| `nexus-candidate-cli` | `2911215` | Cold spawn per op | 17 | `221.888` | `320.693` | `188.727–331.671` | `11.111` | `22.965` | `8,288` | `681` | `3,579` | `14,848` |
| `nexus-mcp-mcp` | `0609550` | Persistent stdio (2 writers + 1 reader) | 18 | `116.352` | `130.032` | `106.595–131.552` | `2.685` | `7.019` | `8,755` | `702` | `3,579` | `16,452` |
| `nexus-integration-mcp` | `d5bd78b` | Persistent stdio (2 writers + 1 reader) | 18 | `147.018` | `148.484` | `142.988–148.647` | `2.946` | `13.835` | `8,755` | `702` | `3,579` | `17,704` |
| `nexus-iterations-mcp` | `dd5a2a2` | Persistent stdio (2 writers + 1 reader) | 18 | `147.606` | `218.560` | `101.265–226.444` | `2.651` | `8.240` | `8,755` | `702` | `3,579` | `17,400` |
| `nexus-synthesis-mcp` | `cec6050` | Persistent stdio (2 writers + 1 reader) | 18 | `174.754` | `206.861` | `105.826–210.428` | `2.633` | `13.797` | `8,755` | `702` | `3,579` | `17,204` |
| `nexus-candidate-mcp` | `2911215` | Persistent stdio (2 writers + 1 reader) | 18 | `114.604` | `137.289` | `94.497–139.809` | `2.269` | `10.671` | `8,755` | `702` | `3,579` | `17,060` |
| `irys-blackboard-mcp` | `df490483...` | Persistent stdio (1 server + 1 restart) | 16 | `1,286.217` | `1,322.991` | `1,209.544–1,327.077` | `3.641` | `38.904` | `16,713` | `1,690` | `9,922` | `91,084` |
| `irys-python-blackboard` *(component only)* | `df490483...` | In-process Python (no RPC, no lock) | 12 | `1.147` | `1.592` | `1.063–1.641` | `0.015` | `0.478` | `757` | `N/A` | `5,433` | `137,420` |

## Common-Task Functional Counts (Harness Probes, `n=3` Runs Each)

| Target | Task success | Unsupported claim | Dup claim rejected | Dup signal rejected | Dup corrob rejected | Self-corrob refused | Same-host refused | Coverage tracked* | Contradiction detected | Empty false-ready | Blocked false-ready | Clean ready | Incorrect readiness | Restart recovery |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| All 6 Nexus CLI targets | `1.000` (3/3) | `0.000` | `1.000` | `N/A` | `1.000` | `1.000` | `1.000` | `0.000` | `1.000` | `0.000` | `0.000` | `1.000` | `0.000` (0/9) | `1.000` |
| All 5 Nexus MCP targets | `1.000` (3/3) | `0.000` | `1.000` | `N/A` | `1.000` | `1.000` | `1.000` | `0.000` | `1.000` | `0.000` | `0.000` | `1.000` | `0.000` (0/9) | `1.000` |
| `irys-blackboard-mcp` | `1.000` (3/3) | `1.000` | `N/A` | `1.000` | `N/A` | `0.000` | `0.000` | `1.000` | `1.000` | `1.000` | `0.000` | `1.000` | `0.333` (3/9) | `1.000` |
| `irys-python-blackboard` *(component)* | `1.000` (3/3) | `1.000` (accepted) | `N/A` | `1.000` | `N/A` | `N/A` | `N/A` | `1.000` | `1.000` | `1.000` | `0.000` | `1.000` | `0.333` (3/9) | `1.000` |

*\*`research_coverage_tracking` is hardcoded to `false` for Nexus inside the unmodified `benchmarks/compare/run-comparison.mjs` harness; it does **not** exercise candidate-specific coverage, signals, synthesis, or iteration tools.*

## Raw Per-Run Wall Times (ms)

| Target | Run 1 | Run 2 | Run 3 |
|---|---:|---:|---:|
| `nexus-baseline-cli` | `192.838` | `94.826` | `91.103` |
| `nexus-mcp-cli` | `261.199` | `196.302` | `336.894` |
| `nexus-mcp-mcp` | `131.552` | `106.595` | `116.352` |
| `nexus-integration-cli` | `178.145` | `202.308` | `300.670` |
| `nexus-integration-mcp` | `142.988` | `148.647` | `147.018` |
| `nexus-iterations-cli` | `482.985` | `396.990` | `260.139` |
| `nexus-iterations-mcp` | `101.265` | `147.606` | `226.444` |
| `nexus-synthesis-cli` | `600.239` | `401.938` | `233.065` |
| `nexus-synthesis-mcp` | `210.428` | `105.826` | `174.754` |
| `nexus-candidate-cli` | `221.888` | `188.727` | `331.671` |
| `nexus-candidate-mcp` | `139.809` | `114.604` | `94.497` |
| `irys-blackboard-mcp` | `1,209.544` | `1,286.217` | `1,327.077` |
| `irys-python-blackboard` *(component)* | `1.641` | `1.147` | `1.063` |

## Limitations & Fairness Notes

1. **Common-task scope only:** The unmodified `run-comparison.mjs` harness executes only the baseline ledger workflow on Nexus (`ledger` CLI / core `nexus_research_*` MCP tools). It does **not** invoke candidate-specific tools exposed by `nexus-integration` (23 RW research tools), `nexus-iterations` (22), `nexus-synthesis` (19), or `nexus-candidate` (18), and hardcodes `partial_coverage_tracked: false` and `duplicate_signal_rejection_rate: null` for all Nexus targets.
2. **Small sample and noisy VM:** `n = 3` runs on a shared 2-vCPU VM produced wide min–max spreads (e.g., `nexus-synthesis-cli` ranged `233.065–600.239` ms; `nexus-baseline-cli` ranged `91.103–192.838` ms). No performance superiority, regression, or speedup claim between Nexus revisions is supported by this sample.
3. **Debug build profile:** All six Nexus targets are unoptimized `dev`-profile debug binaries (`126.6–139.4` MB), not release builds. Timings and RSS must not be compared directly against prior release-binary numbers.
4. **Workload and lifecycle asymmetry vs IRYS:** `irys-blackboard-mcp` stores full synthetic document text and executes `bb_synthesis` and `bb_snapshot` on a single Node.js server (+ restart), whereas Nexus targets validate pre-seeded HMAC-chained extract hashes across two writer sessions + one read-only restart reader (MCP) or 17 cold spawns (CLI). `irys-python-blackboard` is an in-process pure-stdlib component benchmark with no RPC, locking, or LLM gates; its recorded `ru_maxrss` (`137,420` KiB) reflects process peak RSS in the host Python 3.12 invocation.
5. **IRYS empty-board & full-engine gaps:** Both `irys-blackboard-mcp` and deterministic gates 0–2 of `irys-python-blackboard` report `converged=true` / `ready=true` on an empty board (step 3 LLM adversarial check was not run). The full IRYS Python swarm engine remains `BLOCKED` offline due to 13 missing external packages (`google.genai`, `anthropic`, `openai`, `pdfplumber`, `openpyxl`, `markitdown`, `docx`, `pptx`, `httpx`, `trafilatura`, `pandas`, `mcp`, `pytest`) and live LLM provider requirements.
6. **Synthetic extract seeding:** Nexus refuses loopback citations and has no extract-registration CLI; the harness seeds HMAC-chained synthetic `.example` records inside isolated temp `NEXUS_HOME` directories. Live browser extraction was not exercised.
7. **Unverified Nexus git SHAs:** Worktree `.git` gitfiles were unreadable in this sandbox, so Nexus revision labels (`b7f1b6b`, `0609550`, `d5bd78b`, `dd5a2a2`, `cec6050`, `2911215`) are paired with measured binary SHA-256 digests and sizes rather than verified `git rev-parse HEAD` output. Only the IRYS repository HEAD was verified directly via `git rev-parse HEAD`.
8. **No model-level or overall superiority claims:** All measurements are zero-model, deterministic checks. They do not evaluate end-to-end research accuracy, semantic faithfulness, paraphrase dedupe, token consumption, or cost.

## Raw Output Artifacts

- `benchmarks/results/final/summary.json`
- `benchmarks/results/final/raw-runs.json`
- `benchmarks/results/final/metrics.csv` (omits `nexus-baseline-mcp` and `irys-python-blackboard` per unmodified harness behavior)

---

# Release-Build Final Comparison (Offline, 12 Runs + 15 Interleaved Cold CLI Pairs)

This section appends the offline, zero-model, deterministic **release-profile** comparison of three Nexus binaries using the unmodified `benchmarks/compare/run-comparison.mjs` harness (`--runs 12 --skip-irys-mcp --skip-irys-python`), plus an independent 15-pair alternating interleaved cold CLI `ledger digest` latency test between `nexus-baseline` and `nexus-integration`.

- **No harness, README, production source, or git history edits** were made; only `benchmarks/results/release-final/*` and this appended section in `docs/irys/FINAL_COMPARISON.md` were written.
- **No network access, LLM/model calls, paid APIs, or private data** were used (`model_calls = 0`, `token_consumption = null`, `cost_usd_per_task = 0`).
- **Sanitization:** All saved outputs under `benchmarks/results/release-final/` passed substring checks for `/home/`, `/tmp/`, local home path, hostname, and username (0 hits); logical placeholders (`<BIN:*>`, `<BASELINE_BIN>`, `<INTEGRATION_BIN>`, `<OUT_DIR>`, `<HOME>`, `<TMP>`, `<HOST>`) are used.

## Environment & Build State

- **Harness recorded at (UTC):** `2026-12-27T00:36:53.345Z`
- **Interleaved cold CLI recorded at (UTC):** `2026-12-27T00:37:04.658Z`
- **OS / Kernel / Arch:** `linux` `6.8.0-1060-aws` (`x64`)
- **CPU / RAM:** `2` vCPUs (`Intel(R) Xeon(R) Processor`), `7,932` MiB RAM
- **Rust / Cargo:** `rustc 1.100.1 (20ddd0171 2026-11-25)` / `cargo 1.100.1 (3acc79c0c 2026-11-05)`
- **Node.js / npm:** `v24.22.3` / `10.8.3`
- **Python (installed, not invoked):** `3.12.16`
- **Umask for build & runs:** `022` (note: default shell umask was `0000`, so the two pre-existing up-to-date release binaries retained mode `0777`, while the newly built `nexus-integration` binary is `0755`; all four files under `benchmarks/results/release-final/` are `0644`)
- **Runs per harness target:** `12` (`--runs 12`)
- **Interleaved cold CLI pairs:** `15` alternating pairs (`30` total invocations)
- **Percentile method:** linear interpolation (type 7)

## Exact Portable Commands

### 1. Build Release Binaries Offline (Locked, `-j2`, `umask 022`)

```bash
umask 022
cargo build --manifest-path <NEXUS_AUDIT_REPO>/native/Cargo.toml --release --offline --locked -j2
cargo build --manifest-path <NEXUS_MCP_REPO>/native/Cargo.toml --release --offline --locked -j2
cargo build --manifest-path <NEXUS_INTEGRATION_REPO>/native/Cargo.toml --release --offline --locked -j2
```

Build times: `nexus-audit` `0.59s` (already up-to-date), `nexus-mcp` `0.90s` (already up-to-date), `nexus-integration` `4m 50s` (compiled release from clean target dir).

### 2. Run Unmodified Comparative Harness (`--runs 12`, IRYS Skipped)

```bash
umask 022
node benchmarks/compare/run-comparison.mjs \
  --runs 12 \
  --nexus-baseline <NEXUS_AUDIT_RELEASE_BIN> --nexus-baseline-rev b7f1b6b \
  --nexus-mcp <NEXUS_MCP_RELEASE_BIN> --nexus-mcp-rev 0609550 \
  --candidate 'label=nexus-integration,bin=<NEXUS_INTEGRATION_RELEASE_BIN>,rev=d5bd78b,modes=cli|mcp' \
  --skip-irys-mcp \
  --skip-irys-python \
  --out-dir benchmarks/results/release-final
```

### 3. Independent 15-Pair Alternating Interleaved Cold CLI `ledger digest`

```bash
umask 022
node -e '
const { spawnSync } = require("node:child_process");
const { mkdtempSync, rmSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { join, resolve } = require("node:path");
const baselineBin = resolve("<BASELINE_BIN>");
const integrationBin = resolve("<INTEGRATION_BIN>");
const runOne = (label, bin) => {
  const home = mkdtempSync(join(tmpdir(), `nx-cold-${label}-`));
  try {
    const t0 = process.hrtime.bigint();
    const res = spawnSync(bin, ["ledger", "digest"], {
      encoding: "utf8",
      env: { PATH: process.env.PATH || "/usr/bin:/bin", NEXUS_HOME: home, HOME: home, TZ: "UTC" },
      maxBuffer: 1024 * 1024,
    });
    const ms = Math.round((Number(process.hrtime.bigint() - t0) / 1e6) * 1000) / 1000;
    const out = (res.stdout || "").trim();
    const parsed = JSON.parse(out);
    if (res.status !== 0 || parsed?.ok !== true) throw new Error(`${label} failed`);
    return { ms, exit_code: res.status, stdout_bytes: Buffer.byteLength(out, "utf8"), ready: Boolean(parsed?.result?.ready) };
  } finally {
    rmSync(home, { recursive: true, force: true });
  }
};
const pairs = [];
for (let i = 1; i <= 15; i++) {
  const order = i % 2 === 1 ? ["baseline", "integration"] : ["integration", "baseline"];
  const row = { pair: i, order };
  for (const who of order) row[who] = runOne(who, who === "baseline" ? baselineBin : integrationBin);
  row.delta_ms = Math.round((row.integration.ms - row.baseline.ms) * 1000) / 1000;
  row.ratio = Math.round((row.integration.ms / row.baseline.ms) * 1000) / 1000;
  pairs.push(row);
}
console.log(JSON.stringify(pairs, null, 2));
'
```

*(The actual run also recorded summary stats, binary SHA-256 digests, and sanitized metadata into `benchmarks/results/release-final/cold-cli-interleaved.json`.)*

## Evaluated Release Binaries & Provenance

| Label | Revision Label | Mode | Verification Note | Binary Bytes | SHA-256 |
|---|---|---:|---|---:|---|
| `nexus-baseline` (`nexus-audit`) | `b7f1b6b` | `0777` | Supplied label (worktree `.git` gitfile unreadable in sandbox) | `16,535,240` | `a57755ad1a793480a9f1a48c3e4136151acde474aeb1c0f88a5cc0ecf69633b9` |
| `nexus-mcp` | `0609550` | `0777` | Supplied label (worktree `.git` gitfile unreadable in sandbox) | `16,614,200` | `c8feba330f39e3893d502de9f30e86ea16ff32bebcbcc1ccbea907581cf929e4` |
| `nexus-integration` | `cefbf3e` (native `d5bd78b`; `--candidate rev=d5bd78b`) | `0755` | Supplied labels (worktree `.git` gitfile unreadable in sandbox) | `18,066,168` | `c9fdc6ff7422c088b6936401b6d8d3107b356171f8151e762b78ded8e0b6bdba` |

Compared to `nexus-baseline`, `nexus-integration` is `+1,530,928` bytes (`+9.26%`). Compared to `nexus-mcp`, `nexus-integration` is `+1,451,968` bytes (`+8.74%`).

## MCP Tool Exposure & Security Probe Counts (Release)

| Target | Status | Default `--mcp` research tools | Read-only `--mcp --research` (research / total) | Read-write `--mcp --research --research-agent` (research / total) | RO write refusal | Spoofed agent RPC code | `consent_approve` refusal |
|---|---|---:|---:|---:|---|---:|---|
| `nexus-baseline-mcp` | `UNSUPPORTED_BY_BINARY` (`code=2`) | N/A | N/A | N/A | N/A | N/A | N/A |
| `nexus-mcp-mcp` (`0609550`) | Supported | `0` | `3` / `51` | `9` / `57` | `RESEARCH_AGENT_REQUIRED` | `-32602` | `CONSENT_HUMAN_ONLY` |
| `nexus-integration-mcp` (`d5bd78b`) | Supported | `0` | `9` / `57` | `23` / `71` | `RESEARCH_AGENT_REQUIRED` | `-32602` | `CONSENT_HUMAN_ONLY` |

## Harness Performance & Footprint Metrics (Release, `n=12` Runs Each)

> **Lifecycle warning:** Do **not** compare cold-spawn CLI timings directly against persistent stdio MCP timings, and do **not** compare these release-profile timings directly against the `dev` debug-binary section above.

| Target | Revision | Lifecycle | Ops/run | Wall p50 (ms) | Wall p95 (ms) | Wall Mean ± SD (ms) | Wall min–max (ms) | Op p50 (ms) | Op p95 (ms) | Payload Mean (B) | Primary Summary Mean (B) | Disk Mean (B) | Peak RSS Max (KiB) |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `nexus-baseline-cli` | `b7f1b6b` | Cold spawn per op | 17 | `75.113` | `130.154` | `84.706 ± 26.135` | `60.786–142.572` | `3.947` | `10.088` | `7,435` | `681` | `3,579` | `6,784` |
| `nexus-mcp-cli` | `0609550` | Cold spawn per op | 17 | `93.537` | `156.133` | `102.371 ± 32.853` | `64.863–170.315` | `4.062` | `14.974` | `8,288` | `681` | `3,579` | `6,912` |
| `nexus-integration-cli` | `d5bd78b` | Cold spawn per op | 17 | `79.093` | `138.106` | `88.463 ± 26.705` | `68.194–158.958` | `4.150` | `9.660` | `8,288` | `681` | `3,579` | `7,552` |
| `nexus-mcp-mcp` | `0609550` | Persistent stdio (2 writers + 1 reader) | 18 | `58.525` | `108.750` | `61.025 ± 30.464` | `26.173–126.509` | `1.112` | `6.107` | `8,755` | `702` | `3,579` | `7,920` |
| `nexus-integration-mcp` | `d5bd78b` | Persistent stdio (2 writers + 1 reader) | 18 | `40.156` | `81.627` | `46.719 ± 18.758` | `28.497–86.011` | `0.754` | `4.546` | `8,755` | `702` | `3,579` | `8,856` |

## Common-Task Functional Counts (Release, `n=12` Runs Each)

| Target | Task success | Unsupported claim | Dup claim rejected | Dup signal rejected | Dup corrob rejected | Self-corrob refused | Same-host refused | Coverage tracked* | Contradiction detected | Empty false-ready | Blocked false-ready | Clean ready | Incorrect readiness | Restart recovery |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `nexus-baseline-cli` | `1.000` (12/12) | `0.000` | `1.000` | `N/A` | `1.000` | `1.000` | `1.000` | `0.000` | `1.000` | `0.000` | `0.000` | `1.000` | `0.000` (0/36) | `1.000` |
| `nexus-mcp-cli` | `1.000` (12/12) | `0.000` | `1.000` | `N/A` | `1.000` | `1.000` | `1.000` | `0.000` | `1.000` | `0.000` | `0.000` | `1.000` | `0.000` (0/36) | `1.000` |
| `nexus-integration-cli` | `1.000` (12/12) | `0.000` | `1.000` | `N/A` | `1.000` | `1.000` | `1.000` | `0.000` | `1.000` | `0.000` | `0.000` | `1.000` | `0.000` (0/36) | `1.000` |
| `nexus-mcp-mcp` | `1.000` (12/12) | `0.000` | `1.000` | `N/A` | `1.000` | `1.000` | `1.000` | `0.000` | `1.000` | `0.000` | `0.000` | `1.000` | `0.000` (0/36) | `1.000` |
| `nexus-integration-mcp` | `1.000` (12/12) | `0.000` | `1.000` | `N/A` | `1.000` | `1.000` | `1.000` | `0.000` | `1.000` | `0.000` | `0.000` | `1.000` | `0.000` (0/36) | `1.000` |

*\*`research_coverage_tracking` is hardcoded to `false` for Nexus inside the unmodified `benchmarks/compare/run-comparison.mjs` harness.*

## Harness Raw Per-Run Wall Times (ms, `n=12`)

| Target | R1 | R2 | R3 | R4 | R5 | R6 | R7 | R8 | R9 | R10 | R11 | R12 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `nexus-baseline-cli` | `142.572` | `77.680` | `62.728` | `60.786` | `64.651` | `112.682` | `119.993` | `67.968` | `84.018` | `72.545` | `79.252` | `71.595` |
| `nexus-mcp-cli` | `86.560` | `72.200` | `64.863` | `76.432` | `97.492` | `140.704` | `79.134` | `94.942` | `92.132` | `144.530` | `170.315` | `109.146` |
| `nexus-integration-cli` | `121.046` | `158.958` | `68.194` | `72.529` | `98.704` | `85.249` | `70.336` | `70.503` | `78.473` | `79.713` | `75.458` | `82.388` |
| `nexus-mcp-mcp` | `73.423` | `71.794` | `54.414` | `94.220` | `53.445` | `126.509` | `29.471` | `28.536` | `62.636` | `79.563` | `32.116` | `26.173` |
| `nexus-integration-mcp` | `40.665` | `39.646` | `61.050` | `48.847` | `33.155` | `32.259` | `35.431` | `28.497` | `44.073` | `86.011` | `78.040` | `32.954` |

## Independent Interleaved Cold CLI `ledger digest` (15 Alternating Pairs)

Each invocation ran `<BIN> ledger digest` on its own fresh empty temporary directory (`NEXUS_HOME` and `HOME`, minimal env `PATH`/`NEXUS_HOME`/`HOME`/`TZ=UTC`), removed immediately after exit. Odd pairs ran `baseline -> integration`; even pairs ran `integration -> baseline`. All `30` invocations exited `0`, returned `ready = false`, and emitted identical `211`-byte JSON stdout.

### Summary Statistics (`n=15` Pairs)

| Metric | Min | Max | Mean | Stdev | Median (p50) | p95 |
|---|---:|---:|---:|---:|---:|---:|
| `baseline` (`b7f1b6b`) ms | `2.305` | `3.839` | `2.664` | `0.382` | `2.559` | `3.204` |
| `integration` (`cefbf3e` / `d5bd78b`) ms | `2.358` | `3.266` | `2.717` | `0.250` | `2.747` | `3.057` |
| Paired delta (`integration - baseline`) ms | `-1.281` | `+0.643` | `+0.053` | `0.457` | `+0.097` | `+0.496` |
| Paired ratio (`integration / baseline`) | `0.666x` | `1.279x` | `1.035x` | `0.148` | `1.040x` | `1.213x` |

Pair counts: `integration` slower in `11/15` pairs, `baseline` slower in `4/15` pairs, `0` ties.

### Raw Per-Pair Timings (ms)

| Pair | Order | Baseline (ms) | Integration (ms) | Delta `int - base` (ms) | Ratio `int / base` |
|---:|---|---:|---:|---:|---:|
| 1 | `baseline -> integration` | `3.839` | `2.558` | `-1.281` | `0.666x` |
| 2 | `integration -> baseline` | `2.559` | `2.911` | `+0.352` | `1.138x` |
| 3 | `baseline -> integration` | `2.305` | `2.948` | `+0.643` | `1.279x` |
| 4 | `integration -> baseline` | `2.932` | `2.747` | `-0.185` | `0.937x` |
| 5 | `baseline -> integration` | `2.792` | `2.967` | `+0.175` | `1.063x` |
| 6 | `integration -> baseline` | `2.615` | `2.686` | `+0.071` | `1.027x` |
| 7 | `baseline -> integration` | `2.822` | `2.398` | `-0.424` | `0.850x` |
| 8 | `integration -> baseline` | `2.532` | `2.358` | `-0.174` | `0.931x` |
| 9 | `baseline -> integration` | `2.910` | `3.266` | `+0.356` | `1.122x` |
| 10 | `integration -> baseline` | `2.568` | `2.841` | `+0.273` | `1.106x` |
| 11 | `baseline -> integration` | `2.419` | `2.516` | `+0.097` | `1.040x` |
| 12 | `integration -> baseline` | `2.467` | `2.539` | `+0.072` | `1.029x` |
| 13 | `baseline -> integration` | `2.349` | `2.782` | `+0.433` | `1.184x` |
| 14 | `integration -> baseline` | `2.465` | `2.775` | `+0.310` | `1.126x` |
| 15 | `baseline -> integration` | `2.379` | `2.456` | `+0.077` | `1.032x` |

### Fair Cold CLI Latency Assessment

- In the **harness** (`n=12` sequential runs per target, 17 cold spawns/run), `nexus-integration-cli` (`p50 = 79.093` ms, `p95 = 138.106` ms, `op p50 = 4.150` ms) sat closely between `nexus-baseline-cli` (`p50 = 75.113` ms, `p95 = 130.154` ms, `op p50 = 3.947` ms) and `nexus-mcp-cli` (`p50 = 93.537` ms, `p95 = 156.133` ms, `op p50 = 4.062` ms), with substantial overlap across raw run distributions (`60.786–142.572` ms vs `68.194–158.958` ms).
- In the **independent 15-pair alternating interleaved empty-home test**, `integration` had a `+0.097` ms median paired delta (`+0.188` ms difference of unpaired medians: `2.747` vs `2.559` ms; `1.040x` median ratio; slower in `11/15` pairs), while its `p95` was lower (`3.057` vs `3.204` ms) because pair 1 baseline hit `3.839` ms.
- Because the paired delta mean (`+0.053` ms) and median (`+0.097` ms) are well below the paired standard deviation (`0.457` ms) on a shared 2-vCPU VM, these measurements support describing cold CLI `ledger digest` latency as slightly slower on median for `nexus-integration` (`~0.1–0.2` ms on `~2.6` ms calls, alongside a `+1.53` MB larger binary and `+768` KiB higher sampled RSS max), **not** as a large regression or speedup claim.

## Limitations & Fairness Notes

1. **Common-task scope only:** `run-comparison.mjs` executes only the core ledger workflow and does not exercise candidate-specific research tools added in `nexus-integration` (`23` RW vs `9` RW in `nexus-mcp`). `research_coverage_tracking` is hardcoded to `false` for Nexus in the unmodified harness.
2. **Sequential harness ordering and VM variance:** Within `run-comparison.mjs`, targets run sequentially (`baseline` then `mcp` then `integration`), so host jitter can shift individual blocks (e.g., `nexus-mcp-mcp` ranged `26.173–126.509` ms; `nexus-integration-mcp` ranged `28.497–86.011` ms). Even though `nexus-integration-mcp` observed lower median wall time (`40.156` ms vs `58.525` ms), the wide overlapping distributions and sequential block order do **not** support a causal speedup claim.
3. **IRYS targets intentionally skipped:** `--skip-irys-mcp --skip-irys-python` was requested for this release-profile Nexus comparison; IRYS metrics are not repeated here.
4. **Zero-model deterministic scope:** All checks are synthetic and offline; they do not evaluate LLM accuracy, paraphrase dedupe, live browser extraction, token usage, or cost.
5. **Unverified Nexus git SHAs:** Worktree `.git` gitfiles point outside the sandbox and are unreadable here; supplied labels (`b7f1b6b`, `0609550`, `cefbf3e` / native `d5bd78b`) are paired with measured binary byte counts and SHA-256 digests rather than verified `git rev-parse HEAD` output.
6. **Pre-existing binary permissions:** `nexus-audit` and `nexus-mcp` release binaries were already up-to-date and retained `0777` from earlier builds; `nexus-integration` was newly built under `umask 022` (`0755`).

## Raw Output Artifacts (`benchmarks/results/release-final/`)

- `benchmarks/results/release-final/summary.json` (`0644`, `13,621` B)
- `benchmarks/results/release-final/raw-runs.json` (`0644`, `71,392` B)
- `benchmarks/results/release-final/metrics.csv` (`0644`, `1,283` B; omits `nexus-baseline-mcp` per unmodified harness behavior)
- `benchmarks/results/release-final/cold-cli-interleaved.json` (`0644`, `8,920` B)
