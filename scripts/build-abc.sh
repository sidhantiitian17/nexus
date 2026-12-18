#!/usr/bin/env bash
# Recreate A/B from the reviewed current engine. Leave the working tree untouched.
set -euo pipefail
cd "$(dirname "$0")/.."
bash scripts/verify-browse.sh
export CARGO_HOME="$PWD/.nexus/runtime/cargo" RUSTUP_HOME="$PWD/.nexus/runtime/rustup"
export PATH="$CARGO_HOME/bin:$PATH"
out="$PWD/.nexus/runtime/abc"
mkdir -p "$out"
temp=$(mktemp -d "$out/rebuild.XXXXXX")
trap 'rm -rf -- "$temp"' EXIT
for variant in A B C; do
  tree="$temp/$variant"
  mkdir "$tree"
  cp -R native/{Cargo.toml,Cargo.lock,src,vendor} "$tree/"
  patch -s --batch --fuzz=0 -R -d "$tree" -p1 < bench/variants/phase4-to-phase5.patch
  patch -s --batch --fuzz=0 -R -d "$tree/src" -p1 < bench/variants/phase3-to-phase4.patch
  patch -s --batch --fuzz=0 -R -d "$tree/src" -p1 < bench/variants/c-to-phase3.patch
  if [[ "$variant" != C ]]; then
    patch -s --batch --fuzz=0 -R -d "$tree/src" -p1 < bench/variants/b-to-c.patch
  fi
  if [[ "$variant" == A ]]; then
    patch -s --batch --fuzz=0 -R -d "$tree/src" -p1 < bench/variants/a-to-b.patch
  fi
  (cd "$tree" && sha256sum --quiet -c "$out/../../../bench/variants/$variant.sha256")
  if [[ "${1:-}" != "--check" ]]; then
    # Distinct targets prevent same-name Cargo packages sharing stale artifacts.
    CARGO_TARGET_DIR="$out/target-$variant" cargo build --bin nexus --release --offline --locked --manifest-path "$tree/Cargo.toml"
    install -m 0755 "$out/target-$variant/release/nexus" "$temp/$variant.bin"
  fi
done
if [[ "${1:-}" != "--check" ]]; then
  for v in A B C; do mv "$temp/$v.bin" "$out/$v"; done
fi
