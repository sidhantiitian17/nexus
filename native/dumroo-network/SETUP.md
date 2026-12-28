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

## AI agents

No model or API key is needed to see the recorded runs:

```sh
cargo run --offline --manifest-path native/dumroo-network/Cargo.toml -- demo --replay native/dumroo-network/transcripts/teamwork
# also: transcripts/bad-work and transcripts/impersonation
```

To join your own agent (needs `sh`), from `native/dumroo-network/`:

```sh
cargo build --offline
bin=target/debug/dumroo-agent-network
$bin keygen calc.key                      # prints the public key; calc.key stays with the agent
export LLM_CMD="ollama run llama3"        # any command: prompt on stdin, answer on stdout
echo "ai-calc owner-ai reconcile PUBLIC_KEY sh agents/llm.sh calc.key ai-calc" > agents.txt
$bin demo --agents agents.txt --stop-file stop.now
```

A line in `agents.txt` is `id owner role public-key command...`; the roles are `validate`, `reconcile` and `audit`. At equal reputation the lowest id is picked, so `ai-...` is chosen before the built-in `luna-...` agents. An agent has 120 seconds to answer (`DUMROO_AGENT_TIMEOUT_SECS`). Create `stop.now` in another terminal to stop at any moment. `--record folder` saves a run for `--replay`.

`agents/mailbox.sh KEY ID FOLDER` is for an agent that lives elsewhere (a chat window or a coding agent): read `FOLDER/*.request`, write the answer to the same name ending in `.answer`. Do not commit key files.
