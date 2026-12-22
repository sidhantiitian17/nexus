#!/usr/bin/env bash
# Starts the paper trading engine in this terminal. Paper money only.
#   scripts/paper-run.sh                      practice day, made-up prices
#   scripts/paper-run.sh live SYM1,SYM2       real prices from Upstox, paper money
#   scripts/paper-run.sh replay day.csv       a recorded day
# Practice and live money are kept apart, each in its own directory.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
bin="${NEXUS_BIN:-$(command -v nexus || true)}"
[ -n "$bin" ] || bin="$root/native/target/release/nexus"
if [ ! -x "$bin" ]; then
  echo "nexus nahi mila. Pehle install karo (docs/INSTALL.md)." >&2
  exit 1
fi

state="${XDG_STATE_HOME:-$HOME/.local/state}/nexus"
speed="${SPEED:-1}"
case "${1:-practice}" in
  practice)
    set -- --source "synthetic:${SCENARIO:-calm_trend}:${SEED:-1}" --speed "$speed" \
      --state-dir "$state/trade-practice"
    ;;
  live)
    [ -n "${2:-}" ] || { echo "Symbols do, jaise: $0 live SUZLON,YESBANK" >&2; exit 2; }
    set -- --source upstox --symbols "$2" --state-dir "$state/trade"
    ;;
  replay)
    [ -f "${2:-}" ] || { echo "CSV file do, jaise: $0 replay day.csv" >&2; exit 2; }
    set -- --source "replay:$2" --speed "$speed" --state-dir "$state/trade-practice"
    ;;
  *)
    sed -n '2,6p' "$0" | sed 's/^# \{0,1\}//' >&2
    exit 2
    ;;
esac
exec "$bin" trade live "$@"
