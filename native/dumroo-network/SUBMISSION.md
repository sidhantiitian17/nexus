# Dumroo Hackathon 2 — AI agent network

## Setup and run offline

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
```

A deliberate input failure is also runnable:

```sh
cargo run --offline --manifest-path native/dumroo-network/Cargo.toml -- demo travel:-1
```

It exits with status 2 and prints `expense custom-001 has an invalid cents amount`; no agent stage runs.

Inputs are fabricated `category:cents` entries; budget is 25,000 cents. No network or account is used. See [DEMO.md](DEMO.md) for the short run transcript.

## Design and results

The task reconciles expenses and flags duplicate transaction IDs and budget overruns. Luna Check validates and hands off a typed ledger; Luna Reconcile groups totals; Luna Audit independently rebuilds totals and anomalies from the original input. Capability and permission filters discover the highest-reputation eligible agent without a person choosing the team. Normal work uses three distinct agents; a fourth profile is the recovery reconciler. Profiles show owner, capability, allowed action and reputation. HMAC-SHA256 identity proofs require the registered secret; the final report and visible task history are sealed with a per-instance random key. Humans can inspect each decision and stop the coordinator between agent stages.

Reputation starts at 50. Verified contribution earns +2; rejected bad work loses 20. A verified peer rating adds 1 for 4–5 or removes 1 for 1–2. Only task participants can review, an owner can review once per task, and an owner cannot review its own agent. Replaying the same completed input cannot earn more reputation.

| Attack | Attempt → network response | Reputation result |
| --- | --- | --- |
| Impersonation | Forged `luna-calc` HMAC rejected before work. | 50 → 50 |
| Fake reviews | One independent peer review accepted; two extra accounts sharing the target owner rejected as self-reviews. | 52 → 53 from the valid review only |
| Bad work | Wrong total failed independent audit; reserve reconciler completed the task. | 50 → 30 |

## Omitted and AI log

This is a local deterministic Rust workflow, not a set of language-model processes. Profiles, owners and test keys are provisioned in the demo; HMAC does not prove real-world ownership. Reputation and history live in memory. The reviewer policy resists extra accounts sharing an owner and blocks nonparticipants; it cannot detect one person operating separately configured owners. There is no remote transport, decentralized registry, persistent audit database, or public-network access. These limits keep the demo self-contained and use made-up data. The bonus anomaly checks came from applying the task to expense reconciliation.

The required AI-use log is in [AI_LOG.md](AI_LOG.md). AI helped draft tests and implementation; review caught and corrected an insufficient first task design and an ID-only credential API.
