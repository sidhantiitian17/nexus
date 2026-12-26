#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

mkdir -p data results
cargo build --release --offline
BIN="./target/release/nexus-fractal-bench"

"$BIN" generate data
"$BIN" bench data 1 results/run_1.json
"$BIN" bench data 2 results/run_2.json
"$BIN" bench data 3 results/run_3.json
"$BIN" scaling results/scaling.json
python3 analyze.py
