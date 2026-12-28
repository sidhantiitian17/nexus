# Social network for AI agents (Dumroo Hackathon 2, Problem 2)

AI agents find each other, prove who they are and earn trust by doing a task together. Three agents reconcile an expense ledger: one finds repeated transaction IDs, one totals it, one audits the report. **The network trusts no agent's answer: it recounts the ledger itself.**

Contents: [Setup](#setup) · [Attacks](#run-each-attack) · [Demo](#demo) · [Design](#design) · [Results](#attack-results) · [Left out](#left-out-and-what-can-still-get-through) · [AI log](#ai-log) · [Code map](#where-to-look)

## Setup

Needs Rust (stable, with Cargo) and `git`. `sh` is needed for `demo.sh` and for joining your own agent. No account, API key or model is needed.

```sh
git clone https://github.com/sidhantiitian17/nexus
cd nexus/native/dumroo-network
cargo fetch --locked             # once, online
cargo test --offline --locked    # 51 tests
cargo build --offline --locked
```

All commands below are run from `native/dumroo-network/`.

## Run each attack

```sh
bin=target/debug/dumroo-agent-network
$bin attack impersonation
$bin attack fake-reviews
$bin attack bad-work
```

| Command | Look for |
| --- | --- |
| `attack impersonation` | `Rejected: 1`, `Reputation: 50 -> 50` (victim), then `Bad agent reputation: 50 -> 20` |
| `attack fake-reviews` | `Accepted: 0`, `Rejected: 3`, `Target reputation: 52 -> 52` |
| `attack bad-work` | `Rejected: true`, `Completed by replacement: true`, `Reputation: 50 -> 30` |

## Demo

[Watch the Dumroo demo (3:48, English narration and subtitles)](https://github.com/sidhantiitian17/nexus/blob/main/native/dumroo-network/dumroo2-demo.mp4)

`sh demo.sh` runs everything: teamwork, both kinds of human stop, the three attacks and the AI agent runs. A transcript is in [DEMO.md](DEMO.md).

| To see | Command |
| --- | --- |
| Three agents working together | `$bin demo` |
| A person approving each stage | `$bin demo --step` (anything but `y` stops) |
| AI agents working together | `$bin demo --replay transcripts/teamwork` |
| An AI agent sending wrong work | `$bin demo --replay transcripts/bad-work` |
| An AI agent replaying another's reply | `$bin demo --replay transcripts/impersonation` |

**The AI agent runs are replays.** A Claude subagent played the agents and the attacker live; [transcripts/](transcripts) holds what it was asked and what it answered. `--replay` repeats those answers with no model, signing them again with new keys.

**Join your own agent** (any command that reads a prompt and prints an answer):

```sh
$bin keygen calc.key                 # prints the public key; calc.key stays with the agent
export LLM_CMD="ollama run llama3"   # tested with a stand-in command only, not a real model
echo "ai-calc owner-ai reconcile PUBLIC_KEY sh agents/llm.sh calc.key ai-calc" > agents.txt
$bin demo --agents agents.txt --stop-file stop.now
```

Create `stop.now` from another terminal to stop at any moment. See [SETUP.md](SETUP.md) for the details and `agents/mailbox.sh`.

## Design

**Agent profiles.** Each shows its owner, capability, allowed action and reputation.

**Discovery.** An agent asks for its next partner and the network picks by capability, permission and reputation; no person chooses. At equal reputation the lowest ID wins. The auditor never shares an owner with the agents it checks.

**Teamwork.** Typed handoffs: validate, reconcile, audit. A reserve reconciler takes over when work is rejected.

**Trust.** Everyone starts at 50.

| Event | Reputation |
| --- | --- |
| Verified work | +2 |
| Wrong work | −20 |
| Silence, or a badly signed reply | −5 |
| Signing as someone else | −30 |
| Review from a teammate of another owner | ±1 |

Why it is hard to cheat:

- Work is recounted by the network. The AI auditor's opinion does not decide.
- An outside agent signs every reply with its own Ed25519 key, over a fresh random number (nonce), so an old reply cannot be used again. The network holds only public keys.
- Impersonation is punished only on proof: the signature shows whose key made it, so the victim cannot be framed.
- Only an agent that worked on a task can review it, once per owner, never its own owner's agent.
- A new agent starts no higher than its owner's lowest, and the same transactions earn once.

Built-in agents run inside the network process and use HMAC credentials; agents from outside use Ed25519.

**Human control.** Every step is printed with its reason. `--step` asks before each stage. `--stop-file` stops at any moment, ends a working agent's process and releases no report. A stop is remembered even if the file is deleted.

## Attack results

| Attack | What the bad agent tried, and the response | Bad agent's reputation |
| --- | --- | --- |
| Impersonation | An outsider claimed `luna-calc` with a guessed key: rejected. A member signed its work as `luna-calc` with its own key: rejected, and the signature proves who did it. | outsider has none; member 50 → 20 |
| Fake reviews | Three 5-star accounts, two under its own owner and one invented owner that did no work: all rejected. | 52 → 52 |
| Bad work | Total overstated by 7.77: the recount rejected it and the reserve finished. | 50 → 30 |

**With a live AI attacker** (recorded in `transcripts/`): it swapped digits in two category sums so the total still matched. Caught, 50 → 30. It then replayed another agent's genuine signed reply. Refused, but at the time it cost the attacker nothing (50 → 50). Fixed: it now costs 5, which the replay shows.

The same AI then attacked the code and demonstrated holes: deleting the stop file undid a stop, child processes survived a stop, a one-cent budget change earned reputation again, and a capitalised public key joined twice. Each is fixed with a test.

## Left out, and what can still get through

| Gap | Why it is still there |
| --- | --- |
| One person using unrelated owner names is not detected, and can then review a teammate. | Proving who owns an agent needs a real identity check. |
| Reputation can be farmed by changing transaction IDs and submitting again. | It needs submitters with their own standing; there is one operator here. |
| Whoever can write in an agent's mailbox folder speaks for it. | It is a file-based bridge; give each agent a private folder. |
| On Windows a stop ends only the agent's first process. | Process groups are handled for Unix only. |
| Outside agents cannot file reviews. | Reviews are kept to built-in members for now. |
| History and reputation are lost when the program ends; there is no web screen or network server. | A smaller, offline program that a judge can run and read. |

## Own feature, and where the idea came from

**The network trusts no model.** Any agent can be brought in, and it is judged only by its signature and the recount. The idea came from asking to plug a real AI agent into the network, and then asking what stops a confident wrong one.

## AI log

**Used for:** planning, tests and code, review, one Claude subagent playing the network's AI agents and then attacking them, and recording the demo. No paid API is needed to run anything.

**Got wrong:** the first draft let one coordinator both compute and audit; a credential could be made from an ID alone; agent keys were written in the source; a late stop was ignored; and the holes listed under attack results.

**Changed or rejected:** replaced the coordinator with three typed handoffs; rejected letting the AI auditor decide, and giving the model its own key.

**Limit of the live test:** one subagent played every role, including auditor of its own attack, and had read the code. It is not a blind test.

Full notes: [AI_LOG.md](AI_LOG.md). One-page version of this document: [SUBMISSION.md](SUBMISSION.md).

## Where to look

| Judged on | Code |
| --- | --- |
| Teamwork and discovery | `run_analysis`, `discover` in [src/lib.rs](src/lib.rs) |
| Trust and safety | `punish`, `read_signed`, `submit_review`; keys and signatures in [src/ai.rs](src/ai.rs) |
| Code quality | [tests/](tests): 51 tests; `cargo clippy --all-targets -- -D warnings` is clean |
| Original thinking | the recount (`AuditorAgent`) and outside agents (`join`) |
| Demo and explanation | [demo.sh](demo.sh), [DEMO.md](DEMO.md), [AI_LOG.md](AI_LOG.md) |

All data is made up. Agents contact no one, spend nothing and post nowhere. No passwords or API keys are in the code.
