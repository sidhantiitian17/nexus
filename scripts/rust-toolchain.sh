#!/usr/bin/env bash
set -euo pipefail
umask 077

if [[ "$(uname -s)" != "Linux" || "$(uname -m)" != "x86_64" ]]; then
  echo "Error: Linux x86_64 is required." >&2
  exit 1
fi

for cmd in curl sha256sum mktemp chmod rm; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "Error: required command '$cmd' not found." >&2
    exit 1
  fi
done

RUNTIME_DIR="$PWD/.nexus/runtime"
export CARGO_HOME="$RUNTIME_DIR/cargo"
export RUSTUP_HOME="$RUNTIME_DIR/rustup"
mkdir -p "$CARGO_HOME" "$RUSTUP_HOME"

TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/rust-toolchain.XXXXXX")"
cleanup() {
  rm -rf "$TMP_DIR"
}
trap cleanup EXIT INT TERM

RUSTUP_BASE_URL="https://static.rust-lang.org/rustup/dist/x86_64-unknown-linux-gnu"
RUSTUP_BIN="$TMP_DIR/rustup-init"
RUSTUP_SHA="$TMP_DIR/rustup-init.sha256"

curl --fail --show-error --silent --location --proto '=https' --tlsv1.2 \
  "$RUSTUP_BASE_URL/rustup-init" -o "$RUSTUP_BIN"
curl --fail --show-error --silent --location --proto '=https' --tlsv1.2 \
  "$RUSTUP_BASE_URL/rustup-init.sha256" -o "$RUSTUP_SHA"

if ! (cd "$TMP_DIR" && sha256sum -c rustup-init.sha256); then
  echo "Error: rustup-init SHA-256 checksum verification failed." >&2
  exit 1
fi

chmod 0700 "$RUSTUP_BIN"
"$RUSTUP_BIN" --no-modify-path --profile minimal --default-toolchain stable -y

export PATH="$CARGO_HOME/bin:$PATH"
"$CARGO_HOME/bin/rustc" --version
"$CARGO_HOME/bin/cargo" --version
