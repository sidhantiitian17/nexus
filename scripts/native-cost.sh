#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
ROOT_DIR="$(cd -- "${SCRIPT_DIR}/.." && pwd -P)"

export CARGO_HOME="${ROOT_DIR}/.nexus/runtime/cargo"
export RUSTUP_HOME="${ROOT_DIR}/.nexus/runtime/rustup"
export CARGO_TARGET_DIR="${ROOT_DIR}/.nexus/runtime/target"
export PATH="${CARGO_HOME}/bin:${PATH}"

cd -- "${ROOT_DIR}"
exec cargo run --release --offline --locked --manifest-path native/Cargo.toml --example cost
