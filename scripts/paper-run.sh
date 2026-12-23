#!/usr/bin/env bash
# Starts the paper trading engine in this terminal. Paper money only.
#   scripts/paper-run.sh                      practice day, made-up prices
#   scripts/paper-run.sh live                 real prices from Upstox, paper money
#   scripts/paper-run.sh live SYM1,SYM2       the same, only these stocks
#   scripts/paper-run.sh replay day.csv       a recorded day
# Practice and live money are kept apart, each in its own directory.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# The one root installed comes first: an older `nexus` elsewhere on PATH would
# start old code.
bin="${NEXUS_BIN:-/usr/local/bin/nexus}"
[ -n "${NEXUS_BIN:-}" ] || [ -x "$bin" ] || bin="$(command -v nexus || true)"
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
    # Only a list to look at, not advice: widely traded shares that were often
    # under Rs 80. The engine drops every one that is too dear today.
    watch="${2:-IDEA,YESBANK,SUZLON,NHPC,IDFCFIRSTB,IOB,UCOBANK,SOUTHBANK,TRIDENT,HFCL}"
    set -- --source upstox --symbols "$watch" --state-dir "$state/trade"
    ;;
  replay)
    [ -f "${2:-}" ] || { echo "CSV file do, jaise: $0 replay day.csv" >&2; exit 2; }
    set -- --source "replay:$2" --speed "$speed" --state-dir "$state/trade-practice"
    ;;
  *)
    sed -n '2,7p' "$0" | sed 's/^# \{0,1\}//' >&2
    exit 2
    ;;
esac
exec "$bin" trade live "$@"
