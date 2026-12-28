# Setup and run

This crate has no third-party Rust dependencies and includes its filtered AAPL CSV, so the run is offline and repeatable.

From this directory:

```sh
cargo test --offline
cargo run --offline -- --report results/backtest-report.md
```

The default input is `data/aapl-2013-2018.csv`. The default final test begins on 2017-02-08. Override the inputs with:

```sh
cargo run --offline -- --data data/aapl-2013-2018.csv \
  --holdout-start 2017-02-08 --report results/backtest-report.md
```

Pass `--report -` to print the report to stdout without writing a file. The program checks that the requested holdout date exists in the daily data and keeps the first 50 rows as indicator warm-up.

`./demo.sh` regenerates the checked-in report. Prices use fixed 1e-4 USD units internally. No network, brokerage, account, or live order access is used.
