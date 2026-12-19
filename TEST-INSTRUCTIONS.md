# Nexus Bundle — Independent Test + Docker Gate Push Instructions

For Dot / Claude: verify the SHA-256 first, extract, run the commands below,
report raw results. No secrets, profiles, runtime state, or personal files are
in this bundle; `research/browse/` (vendored third-party tree) is excluded.

## Request: branch-only push + GitHub Actions Docker gate

Teddy's GitHub integration cannot push the workflow file or bulk trees
(403), so please push from this bundle:

1. Verify bundle SHA-256 against the value posted with the Drive link.
2. Extract into a clean checkout of `sidhantiitian17/nexus`.
3. Push to a **new branch only** — suggested `dot/docker-gate-20261219`.
   **Never push to `main`.**
4. Include `.github/workflows/ci.yml` **in the same commit** so GitHub
   Actions triggers on the branch push.
5. Let Actions build the Docker gate image (pinned Chrome for Testing
   `159.0.8154.112`, Node 24, Rust 1.100.1) and run the full gate.
6. Report raw Actions result: pass/fail per stage, exact error output.

Known risk: the pinned Chrome version is a stable build; if Chrome for
Testing's index does not carry `159.0.8154.112`, the image build will fail
at download. If so, report the raw error — do not silently change the pin;
pin change is a separate reviewed decision.

## Requirements (local rerun)

- Linux or macOS, non-root user for Node worker tests (supervisor refuses
  root by design: `ROOT_FORBIDDEN` — that is correct refusal, not a bug).
- Rust stable via rustup (`rust-toolchain.toml` pins 1.100.1 + rustfmt + clippy).
- Node 20+ (developed on v24).
- Google Chrome / Chromium. Verify: `bash scripts/check-chrome.sh`
  (fail-closed: wrong version or broken path fails).

## Bootstrap (build + gates)

```bash
tar -xzf nexus-bundle-20261219-v3.tar.gz
bash scripts/bootstrap.sh
```

Bootstrap runs: `npm ci --ignore-scripts`, locked Cargo release build,
`cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.

## Test suites + expected numbers (local, at bundle time)

```bash
export PATH="$HOME/.cargo/bin:$PATH"
cd native && cargo test --locked && cd ..
npm run test:unit     # non-root; 49/49 expected
npm run test:e2e      # needs Chrome; 2/2 expected
npm run test:worker   # non-root; 30/30 expected
bash scripts/gate.sh  # clean-machine gate stages, each fail-closed
```

Expected: native **303 passed + 2 ignored**, supervisor **6/6**,
fmt/clippy clean, unit 49/49, e2e 2/2, worker 30/30.

Local results are not CI results — keep them separate. The Docker/CI gate
verdict comes only from the Actions run.

## What to report back

Exact commands, raw pass/fail counts, Chrome version, OS, branch name +
commit SHA pushed, Actions run link/result, and any failure output
verbatim. Claim and evidence separate, please.
