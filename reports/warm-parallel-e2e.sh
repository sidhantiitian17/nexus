#!/usr/bin/env bash
# WARM-RESET-01 gated parallel e2e (BROWSER-GOAL §6 blocker 1).
# Usage: reports/warm-parallel-e2e.sh <native dir> <target dir> [release]
# Builds tests/warm_parallel_e2e.rs (and the nexus binary it drives) as
# the current user, then runs the ignored test as user `nobody` (parallel
# refuses root; Chrome sandbox stays on) with pinned Chrome for Testing.
set -euo pipefail
NATIVE="$(cd "$1" && pwd)"; TGT="$2"; PROFILE="${3:-debug}"
CHROME="${NEXUS_CHROME_PATH:-/home/claude/cft/chrome-linux64/chrome}"
cd "$NATIVE"
FLAG=(); [ "$PROFILE" = release ] && FLAG=(--release)
BIN=$(CARGO_TARGET_DIR="$TGT" cargo test --locked "${FLAG[@]}" --test warm_parallel_e2e --no-run --message-format=json 2>/dev/null \
  | python3 -c 'import sys,json
for l in sys.stdin:
    try: m=json.loads(l)
    except Exception: continue
    if m.get("reason")=="compiler-artifact" and m.get("target",{}).get("name")=="warm_parallel_e2e" and m.get("executable"): print(m["executable"])' | tail -1)
chmod -R a+rX "$TGT" "$(cd "$NATIVE/.." && pwd)"
mkdir -p /tmp/nbhome && chown nobody /tmp/nbhome
echo "# $(date -u +%FT%TZ) profile=$PROFILE load: $(cut -d' ' -f1-3 /proc/loadavg)"
runuser -u nobody -- env HOME=/tmp/nbhome NEXUS_CHROME_PATH="$CHROME" TMPDIR=/tmp \
  "$BIN" --ignored --nocapture --test-threads=1 2>&1 | grep -E "WARM-PARALLEL-E2E|test result|panicked|^test "
