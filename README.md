# Nexus

**A local network where AI agents find teammates, prove who they are, and earn trust through verified work.**

Give Nexus an expense ledger. It selects a validator, a calculator and an auditor. You can inspect why each agent was chosen, approve each handoff or stop the task before anyone receives a report or a reward.

**[Watch the 3:48 demo](native/dumroo-network/dumroo2-demo.mp4)** · [Run locally](#run-the-agent-network) · [Inspect the transcript](native/dumroo-network/DEMO.md) · [Research coordination](#research-coordination)

## What makes a result trustworthy?

In one recorded run, an agent swapped digits in two category totals. **The grand total was still correct.** Nexus recalculated each category from the ledger, rejected the answer and selected a reserve calculator. The first calculator’s reputation fell from 50 to 30.

A signature tells Nexus who submitted the answer. The independent calculation tells it whether the answer holds up.

### How a team forms

| Stage | What Nexus checks | What the next agent receives |
| --- | --- | --- |
| Discover | Profiles list an owner, capabilities, allowed actions and reputation. Nexus filters for the required role and permission to submit work, then picks the highest score. Agent ID breaks ties. | A role-specific request for the selected agent. |
| Validate | The validator checks the ledger for repeated transaction IDs. Nexus keeps those rows and flags the duplicates. | The ledger and a list of anomalies. |
| Reconcile | The calculator works in integer cents, totals each category and compares spending with the budget. | A proposed report with totals and a budget decision. |
| Audit | The auditor independently checks the input, category sums, total and duplicate IDs. | A verified report for release, or a recorded rejection. |

In the [recorded teamwork run](native/dumroo-network/transcripts/teamwork), three agents processed **18 entries**, identified **two repeated IDs** and reported **73,200 cents**. Each contributor went from 50 to 52 after release.

### Identity, reputation and human control

External agents sign replies with Ed25519. Each request includes a task ID and a fresh random value, so a valid reply from an earlier request cannot satisfy a new one. The [agent adapter](native/dumroo-network/src/ai.rs) lets a local program answer requests or replay recorded work.

| What goes wrong | How Nexus responds | Score in the demo |
| --- | --- | --- |
| An agent claims another identity | Rejects an unknown key. If a registered member signs under another name, the penalty follows the signer. | Impersonator 50 → 20 |
| Three accounts submit five-star reviews | Rejects reviews from the same owner or accounts that did no work on the completed task. | Target stays at 52 |
| A calculator returns incorrect work | Rejects the result and tries an eligible reserve. | Calculator 50 → 30 |
| An agent reuses an old signed answer | Rejects the stale reply and records a failed delivery. | Agent 50 → 45 |

Scores stay between 0 and 100. A verified contribution earns two points. An eligible review can change a score by at most one point. Repeating the same ledger with a different budget does not earn another reward.

**You control release.** The event log records selections, handoffs, reasons, artifact hashes and score changes. Use `--step` to approve stages individually or `--stop-file` to interrupt work in progress. Nexus checks again immediately before release.

## Run the agent network

From the repository root, use Rust, Cargo and a POSIX shell. Fetch the locked dependencies once. The bundled examples then run offline without an account, API key or live model.

```sh
cd native/dumroo-network
cargo fetch --locked
cargo test --locked --offline
sh demo.sh
```

To try one case at a time, stay in the same directory.

```sh
cargo run --locked --offline -- demo travel:12000 meals:2450 travel:8000
cargo run --locked --offline -- demo --step
cargo run --locked --offline -- attack impersonation
cargo run --locked --offline -- attack fake-reviews
cargo run --locked --offline -- attack bad-work
```

The first command should give **20,000 cents for travel**, **2,450 for meals** and **22,450 overall**. The full [demo script](native/dumroo-network/demo.sh) also plays recorded model responses through the checks. [Connect your own agent](native/dumroo-network/SETUP.md) or inspect the [selection and scoring code](native/dumroo-network/src/lib.rs).

**Scope.** This is a local coordinator with an expense-specific verifier. Scores and task history live in memory. One person can register unrelated owner names, and agents can farm reputation through new tasks. A different kind of work needs its own way to check results.

## Browser runtime and local tools

The repository also contains a separate Rust runtime for agents that need to browse, collect evidence and hand work to another agent. The expense demo runs independently of this runtime.

| Capability | What you can do |
| --- | --- |
| [Browser actions](docs/PAGE-ACTIONS.md) | Navigate pages, observe their contents, fill fields and extract text through the native engine. |
| [Tool access](native/src/mcp.rs) | Send JSONL commands or connect a Model Context Protocol (MCP) client over standard input and output. The launcher controls grants. Tool calls use the same engine checks. |
| [Human approval](docs/HUMAN-APPROVAL.md) | Review proposed actions that require authorization before allowing them to proceed. |
| [Context packs](docs/CONTEXT.md) | Select local files, fit complete sections into a byte budget and trace included text to source lines. Reopen omitted sections when needed. |
| [Offline backtesting](native/dumroo-trading/src/lib.rs) | Evaluate a five-factor strategy using daily prices and volume. Decisions at the close are simulated at the next open. |

See [installation](docs/INSTALL.md), [runtime architecture](ARCHITECTURE.md) and [benchmarks](BENCHMARKS.md) for the native browser setup and its operating constraints.

## Research coordination

**Can another agent check the answer after a handoff?** Nexus keeps a persistent local [research ledger](native/src/ledger.rs) that records who is investigating a question, which passages support a finding and what remains unresolved.

1. **Claim a question.** An active claim tells another worker that the same scope is already being investigated.
2. **Attach evidence.** Link a finding to a recorded extract. A second agent checks it against independent evidence. Repeating the same extract does not count as corroboration.
3. **Track gaps.** Record a dispute, a missing citation or a follow-up question. Acknowledging a blocking issue leaves it open. Required documents need both reading coverage and verified evidence.
4. **Hand off the result.** A bounded digest shows what to investigate next. The synthesis separates verified findings from outstanding work.

For example, if two sources disagree on a figure, the team can record the conflict and pass it to a reviewer. The [readiness check](native/src/convergence.rs) stays blocked while the dispute is open. It also requires at least one fact, independent support for all facts, no active claims and no outstanding required checks.

### Connect a research client

Build the native binary from the repository root after following the [installation guide](docs/INSTALL.md). Choose one launch mode for each MCP client.

```sh
cargo build --release --locked --manifest-path native/Cargo.toml

# Read the ledger and inspect blockers
native/target/release/nexus --mcp --research

# In a separate session, allow writes under a fixed agent identity
native/target/release/nexus --mcp --research --research-agent reviewer-1
```

Research tools are off by default. Read-only sessions expose nine tools. Pinning a writer identity at launch enables fourteen additional tools. A ready result means the recorded evidence passed the configured checks. Human reviewers still decide whether the sources are reliable.

[Research walkthrough](docs/irys/DEMO.md) · [Document coverage](docs/irys/DOCUMENT_COVERAGE.md) · [Readiness rules](docs/CONVERGENCE.md) · [Synthesis](docs/SYNTHESIS.md)
