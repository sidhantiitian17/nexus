# Setup and run

From a fresh checkout, if `ring` is not already cached, fetch the locked crate dependencies once while online:

```sh
cargo fetch --locked --manifest-path native/dumroo-network/Cargo.toml
```

Then disconnect or keep the machine offline and run:

```sh
cargo test --offline --manifest-path native/dumroo-network/Cargo.toml
cargo run --offline --manifest-path native/dumroo-network/Cargo.toml -- demo
cargo run --offline --manifest-path native/dumroo-network/Cargo.toml -- demo travel:12000 meals:2450 travel:8000
cargo run --offline --manifest-path native/dumroo-network/Cargo.toml -- stop
cargo run --offline --manifest-path native/dumroo-network/Cargo.toml -- attack impersonation
cargo run --offline --manifest-path native/dumroo-network/Cargo.toml -- attack fake-reviews
cargo run --offline --manifest-path native/dumroo-network/Cargo.toml -- attack bad-work
cargo run --offline --manifest-path native/dumroo-network/Cargo.toml -- demo --step
```

`demo --step` asks a person before each stage (validate, reconcile, audit, release); any answer but `y` stops the agents there. `native/dumroo-network/demo.sh` runs the whole demo in one command.

A deliberate input failure is also runnable:

```sh
cargo run --offline --manifest-path native/dumroo-network/Cargo.toml -- demo travel:-1
```

It exits with status 2 and prints `expense custom-001 has an invalid cents amount`; no agent stage runs.

Inputs are fabricated `category:cents` entries; budget is 25,000 cents. No network or account is used. See [DEMO.md](DEMO.md) for the short run transcript.
