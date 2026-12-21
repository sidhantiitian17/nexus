#!/usr/bin/env bash
# Reproducible bootstrap from a slim source checkout.
# Replaces the 3.8 GB bundled runtime: toolchain and dependencies are
# fetched from pinned versions (rust-toolchain.toml, Cargo.lock,
# package-lock.json), never shipped as machine state.
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
ROOT_DIR="$(cd -- "${SCRIPT_DIR}/.." && pwd -P)"
cd -- "${ROOT_DIR}"

for cmd in node npm cargo; do
  if ! command -v "${cmd}" >/dev/null 2>&1; then
    echo "Error: '${cmd}' not found. Install Node >=20 and Rust via rustup first." >&2
    echo "  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh" >&2
    exit 1
  fi
done

echo "==> Node dependencies (locked)"
npm ci --ignore-scripts

echo "==> Rust release build (locked)"
cargo build --release --locked --manifest-path native/Cargo.toml

echo "==> Gates: fmt, clippy, native tests"
cargo fmt --check --manifest-path native/Cargo.toml
cargo clippy --locked --manifest-path native/Cargo.toml --all-targets -- -D warnings
cargo test --locked --manifest-path native/Cargo.toml

echo "==> Chrome presence (fail-closed: no Chrome, no browser runtime)"
bash "${SCRIPT_DIR}/check-chrome.sh"

echo "Bootstrap complete. Native binary: native/target/release/nexus"
