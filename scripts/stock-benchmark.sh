#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
chrome="$HOME/.cache/ms-playwright/chromium-1254/chrome-linux64/chrome"
test -x "$chrome"
test -x .nexus/runtime/browse-target/release/browse
test -f .nexus/runtime/ext-build/dist/manifest.json
original=$(readlink /proc/self/ns/net)
exec env -i PATH=/usr/bin:/bin LANG=C.UTF-8 unshare --user --map-root-user --net sh -ec '
  ip link set lo up
  test "$(readlink /proc/self/ns/net)" != "$1"
  exec unshare --user --map-user=1000 --map-group=1000 -- node bench/stock.mjs "$2" "$3"
' _ "$original" "$chrome" "${1:-smoke}"
