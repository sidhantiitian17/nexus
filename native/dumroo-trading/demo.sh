#!/usr/bin/env sh
set -eu
cd "$(dirname "$0")"
cargo run --offline -- --report results/backtest-report.md
sed -n '1,80p' results/backtest-report.md
