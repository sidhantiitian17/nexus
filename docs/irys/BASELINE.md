# Baseline Verification Report

> **Provenance note:** The test and build results below were **supplied as already executed in this worktree** prior to this docs-only audit turn. They were **not** re-run during this turn because this task is restricted to documentation edits under `docs/irys/`. No fabricated or extrapolated metrics are included.

---

## 1. Environment & Toolchain

- **Worktree:** `/home/ubuntu/repos/nexus-audit`
- **Nexus SHA (from pre-existing `SOURCE_INVENTORY.json`):** `b7f1b6b9626c123dd88fbc8df9874ed68df435bb` (`origin/main`)
- **Rust toolchain:** `1.100.1` (`rust-toolchain.toml`, components: `rustfmt`, `clippy`, profile: `minimal`)
- **Node.js:** `24.22.3` (`package.json` requires `>=20.0.0`)
- **Chrome discovery behavior:**
  - Default Chrome discovery **failed** because `/home/ubuntu/repos/nexus-audit/scripts/check-chrome.sh` checks only `/opt/google/chrome/chrome`, `/usr/bin/google-chrome-stable`, `/usr/bin/google-chrome`, `/usr/bin/chromium`, `/usr/bin/chromium-browser`, and macOS app paths — none matched the installed binary in this environment.
  - Subsequent browser-requiring checks ran with `NEXUS_CHROME_PATH=/opt/.devin/chrome/chrome/linux-156.0.8078.47/chrome-linux64/chrome` (sandbox kept ON).
  - **Worker suite exception:** `npm run test:worker` ran with `NEXUS_CHROME_PATH` **unset** (`env -u NEXUS_CHROME_PATH`), matching `scripts/gate.sh:235` — `native/src/worker.rs` intentionally rejects ambient browser overrides with `AMBIENT_OVERRIDE_REJECTED`.

---

## 2. Recorded Baseline Results

| Stage / Suite | Command / Scope | Status | Result | Notes |
|---|---|---|---|---|
| Chrome discovery (default env) | `bash scripts/check-chrome.sh` | **FAIL** (env mismatch) | Default path not found | Resolved by explicit `NEXUS_CHROME_PATH` for non-worker stages |
| Rust format | `cargo fmt --manifest-path native/Cargo.toml --check` | **PASS** | ok | Pinned Rust `1.100.1` |
| Rust check | `cargo check --manifest-path native/Cargo.toml --locked` | **PASS** | ok | Locked against `native/Cargo.lock` (99 crates) |
| Rust clippy | `cargo clippy --manifest-path native/Cargo.toml --all-targets --locked -- -D warnings` | **PASS** | ok | Zero warnings under `-D warnings` |
| Rust release build | `cargo build --manifest-path native/Cargo.toml --release --locked` | **PASS** | ok | Built locked release binary |
| Rust test suite | `cargo test --manifest-path native/Cargo.toml --locked` | **PASS** | `1545 passed`, `8 ignored` | Exact ignored test names not itemized in this summary (NOT_RUN in this turn) |
| Node unit suite | `npm run test:unit` (Node `24.22.3`) | **PASS** | `57` passed | Covers `unit`, `isolation`, `input`, `gate-scripts`, `wait-replacement`, `error-contract`, `capture-capname` |
| Node e2e suite | `npm run test:e2e` (Node `24.22.3`, `NEXUS_CHROME_PATH` set) | **PASS** | `2` passed | `test/browser.e2e.test.js` |
| Node worker suite | `env -u NEXUS_CHROME_PATH npm run test:worker` (Node `24.22.3`) | **PASS** | `30` passed | Covers `deployment`, `stages`, `worker`, `pipes` |
| Replay negative controls | `node scripts/gate-replay-verify.mjs` (`NEXUS_CHROME_PATH` set) | **PASS** | positive + 5 negatives passed | Positive replay + five negative controls passed |

---

## 3. Baseline Status of Reference Suites

These are **not** Nexus tests and were **not** re-run in this turn. Recorded strictly from pre-existing `docs/irys/SOURCE_AUDIT.md` history:

- `irys-stateful-swarms/packages/blackboard-mcp` (`df4904836f91`): prior isolated run reported `npm ci --ignore-scripts`, `npm run build`, `npm test` → 50 passing checks, with documented flaws (concurrent write loss, unregistered source not blocking convergence). **Status for this audit:** `NOT_RUN` (prior result only, no golden fixture suite captured yet).
- `irys-stateful-swarms` Python suite: prior run with MCP 1.30.0 reported 573 passed / 3 skipped (initially 53 errors). **Status for this audit:** `NOT_RUN`.
- `stateful-codex`, `Latent-Space-Reasoning`, `moonshot-fractal-embeddings`: **Status:** `NOT_RUN`.
- `ai-moonshots`: No executable tests exist (`DOCUMENTATION_ONLY`).

---

## 4. Static Integrity Checks Executed in This Turn

| Check | Command | Status | Result |
|---|---|---|---|
| Vendored Browse byte integrity | `cd native/vendor/browse && sha256sum -c SHA256SUMS` | **PASS** | 6/6 files `OK` (`LICENSE`, `src/scripts.rs`, `js/{capture,helpers,injected-script,naming}.js`) |
| Reference git HEAD verification | `git -C /home/ubuntu/analysis/<repo> rev-parse HEAD` | **PASS** | All 5 reference SHAs match `SOURCE_INVENTORY.json`; clean trees; 0 submodules; 0 LFS rules |
| Inventory compaction fidelity | Python set-equality check | **PASS** | `12,109 / 12,109` tracked paths retained; `1,777,500` → `432,685` bytes (−75.7%) |
| Nexus live git verification | `git -C /home/ubuntu/repos/nexus-audit rev-parse HEAD` | **BLOCKED** | `.git` gitfile target outside sandbox mount; used pre-existing `SOURCE_INVENTORY.json` |

---

## 5. Known Baseline Gaps & Caveats

- Ignored Rust test count (`8 ignored`) is known, but individual ignored test names and skip reasons were not re-collected during this docs-only turn.
- No benchmark numbers, latency percentiles, or comparative Nexus-vs-IRYS scores exist yet (Section 18 work is not started).
- No live browser MCP research tests exist yet because research MCP tools are `NOT_FOUND` in `native/src/mcp.rs::TOOLS`.
