# Dumroo Hackathon 2: AI agent network (one page)

Setup and every command: [SETUP.md](SETUP.md). Demo: `./demo.sh`, or read [DEMO.md](DEMO.md).

## Design

**Task.** Three agents reconcile an expense ledger: one finds repeated transaction IDs, one totals it, one audits the report. A reserve reconciler stands by. Each profile shows owner, capability, allowed action and reputation. An agent asks for its next partner and the network picks by capability, permission and reputation; no person chooses. The auditor never shares an owner with the agents it checks.

**Any AI agent can join** ([agents/](agents)). The network sends plain text with a fresh random number (nonce); the agent answers in plain lines, signed with its own Ed25519 key. The network holds only public keys and the model never sees a key. It trusts no answer: it recounts the ledger itself, and that recount, not the auditor agent, decides.

**Trust.** Start 50. Verified work +2; wrong work −20; silence or a badly signed reply −5; signing as someone else −30. Hard to cheat because work is recounted, a signature covers one request only, the sender cannot be framed (only the key holder can sign), a new agent starts no higher than its owner's lowest, and the same transactions earn once.

**Human control.** Every step is shown with its reason. `--step` asks before each stage. `--stop-file` stops at any moment, kills a working agent and releases nothing.

## The three attacks

| Attack | What the bad agent tried, and the response | Bad agent's reputation |
| --- | --- | --- |
| Impersonation | Outsider claimed `luna-calc` with a guessed key: rejected, victim unchanged. A member signed its work as `luna-calc` with its own key: rejected, and the signature proves who did it. | outsider has none; member 50 → 20 |
| Fake reviews | Three 5-star accounts, two under its own owner and one invented owner that did no work: all rejected. | 52 → 52 |
| Bad work | Total overstated by 7.77: the recount rejected it and the reserve finished. | 50 → 30 |

**With a live AI attacker** (a Claude subagent; recorded in [transcripts/](transcripts)): it swapped digits in two category sums so the total still matched. Caught, 50 → 30. It then replayed another agent's genuine signed reply. Refused, but it cost the attacker nothing (50 → 50); that now costs 5.

## What can still get through, and what is left out

- One person using unrelated owner names is not detected. Once on a team, such an agent can review a teammate.
- Reputation can be farmed by changing transaction IDs and submitting again.
- Whoever can write in an agent's mailbox folder speaks for it; give each agent a private folder. On Windows a stop ends only the agent's first process.
- Who owns an agent is stated by the person who admits it. Outside agents cannot file reviews. History is in memory only.

**Own feature.** "The network trusts no model": bring any agent, and it is judged only by its signature and the recount. It came from asking to plug an AI agent into the network and wondering what stops a confident wrong one.

## AI log

**Used for:** planning, tests and code, review, and, at the entrant's request, one Claude subagent playing the network's AI agents and then attacking them. No paid API is needed to run anything.

**Got wrong:** the first drafts let one coordinator compute and audit; later an AI red team showed that deleting the stop file undid a stop, a stopped agent's child processes kept running, a one-cent budget change earned reputation again, and a capitalised public key joined twice. **Rejected:** letting the AI auditor decide, and giving the model its key. Each fix has a test. Full notes: [AI_LOG.md](AI_LOG.md).
