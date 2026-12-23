#!/usr/bin/env bash
# Nexus clean-machine gate: every suite, fail-closed, in order.
# Used by the Dockerfile CMD and GitHub Actions. Exits non-zero on the
# first failing stage and says which stage it was.
set -uo pipefail
cd "$(dirname "$0")/.."

# Cargo may live in CARGO_HOME (gate image: /usr/local/cargo) rather
# than $HOME/.cargo (developer machine). Honour both, CARGO_HOME first.
export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$HOME/.cargo/bin:$PATH"

stage() { echo; echo "=== GATE: $1 ==="; }
fail() { echo "GATE FAILED at stage: $1" >&2; exit 1; }

stage "chrome check"
bash scripts/check-chrome.sh || fail "chrome check"

stage "rust fmt"
(cd native && cargo fmt --check) || fail "rust fmt"

stage "rust clippy"
(cd native && cargo clippy --all-targets --locked -- -D warnings) || fail "rust clippy"

stage "rust tests"
(cd native && cargo test --locked) || fail "rust tests"

stage "node unit"
npm run test:unit || fail "node unit"

stage "node e2e"
npm run test:e2e || fail "node e2e"

stage "node worker"
# The host worker refuses ambient browser overrides by design
# (AMBIENT_OVERRIDE_REJECTED), so its suite runs without the image's
# NEXUS_CHROME_PATH; it uses the fixed /opt/google/chrome/chrome path.
env -u NEXUS_CHROME_PATH npm run test:worker || fail "node worker"

stage "replay negative controls"
# Positive: real fixture replay must pass with server ledger 0 -> 1.
# Negatives: pre-filled page (rejected at pre-assert), idle page with
# no-op submit (rejected waiting for the effect), auto-fill cheat
# (rejected by the run-tagged submit count, not final text).
node scripts/gate-replay-verify.mjs || fail "replay negative controls"

echo
echo "=== GATE: ALL STAGES PASSED ==="
