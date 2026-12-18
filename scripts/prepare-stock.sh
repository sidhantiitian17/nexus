#!/usr/bin/env bash
# Staging only. Fetch locked dependencies outside the benchmark namespace.
# This script does not start a relay or launch a browser.
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
bash scripts/verify-browse.sh
base="$PWD/.nexus/runtime"
pin=$(cat research/BROWSE_COMMIT)
test "$(git -C research/browse rev-parse HEAD)" = "$pin"
mkdir -p "$base/bun-home"
stage=$(mktemp -d "$base/stock-build.XXXXXX")
trap 'rm -rf -- "$stage"' EXIT
git -C research/browse archive "$pin" | tar xf - -C "$stage"
clean=(env -i HOME="$base/bun-home" PATH=/usr/bin:/bin)
"${clean[@]}" npm --cache "$base/npm-cache" install --prefix "$base/bun-pkg" --no-audit --no-fund --ignore-scripts @oven/bun-linux-x64@1.4.4
"${clean[@]}" npm --cache "$base/npm-cache" install --prefix "$base/token-node" --no-audit --no-fund --ignore-scripts js-tiktoken@1.0.21
(
  cd "$stage"
  "${clean[@]}" "$base/bun-pkg/node_modules/@oven/bun-linux-x64/bin/bun" install --frozen-lockfile --ignore-scripts
  "${clean[@]}" unshare --user --map-root-user --net sh -ec '
    ip link set lo up
    exec unshare --user --map-user=1000 --map-group=1000 -- sh -ec "node_modules/.bin/vite build && node_modules/.bin/vite build -c vite.content.config.ts"
  '
)
test -f "$stage/dist/manifest.json"
test ! -e "$stage/dist/relay-pairing.json"
if [[ -e "$base/ext-build" ]]; then
  echo "Existing extension staging directory retained. Use a fresh workspace to build a new extension." >&2
  exit 1
fi
mv "$stage" "$base/ext-build"
trap - EXIT
