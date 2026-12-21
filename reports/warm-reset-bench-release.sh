#!/usr/bin/env bash
# WARM-RESET-01 release-build bench (engine reset op, real Chrome, sandbox on).
# Usage: reports/warm-reset-bench-release.sh <native dir> <target dir>
# Env: NX_WARM_ITERS (default 30), NX_COLD_ITERS (default 10), NEXUS_CHROME_PATH.
# Report the printed load average with every number.
set -euo pipefail
NATIVE="$(cd "$1" && pwd)"; TGT="$2"
CHROME="${NEXUS_CHROME_PATH:-/home/claude/cft/chrome-linux64/chrome}"
cd "$NATIVE"
BIN=$(CARGO_TARGET_DIR="$TGT" cargo test --locked --release --bin nexus --no-run --message-format=json 2>/dev/null \
  | python3 -c 'import sys,json
for l in sys.stdin:
    try: m=json.loads(l)
    except Exception: continue
    if m.get("reason")=="compiler-artifact" and m.get("target",{}).get("name")=="nexus" and m.get("profile",{}).get("test") and m.get("executable"): print(m["executable"])' | tail -1)
chmod -R a+rX "$TGT" "$(cd "$NATIVE/.." && pwd)"
mkdir -p /tmp/nbhome && chown nobody /tmp/nbhome
echo "# $(date -u +%FT%TZ) release bin=$(basename "$BIN") nproc=$(nproc) load before: $(cut -d' ' -f1-3 /proc/loadavg)"
runuser -u nobody -- env HOME=/tmp/nbhome NEXUS_CHROME_PATH="$CHROME" \
  NX_WARM_ITERS="${NX_WARM_ITERS:-30}" NX_COLD_ITERS="${NX_COLD_ITERS:-10}" \
  "$BIN" warm_reset_bench_in_chrome --ignored --nocapture 2>&1 | grep -E "WARM-RESET|test result|panicked"
echo "# load after: $(cut -d' ' -f1-3 /proc/loadavg)"
