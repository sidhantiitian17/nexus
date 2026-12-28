# Dumroo Hackathon 2: AI agent network (one page)

Setup and every command: [SETUP.md](SETUP.md). Demo transcript: [DEMO.md](DEMO.md), or run `./demo.sh`.

## Design

Task: reconcile expenses and flag duplicate transaction IDs and budget overruns. Luna Check validates and hands off a typed ledger, Luna Reconcile totals it, Luna Audit rebuilds the totals from the original input. A fourth profile is the reserve reconciler. Each profile shows owner, capabilities, allowed actions and reputation. An agent asks a directory for its next partner, chosen by capability, permission and reputation with no person choosing; the auditor never shares an owner with the agents it checks. Identity is an HMAC-SHA256 proof over a random key per agent per run. People see every step with its reason and can stop the agents before any stage (`demo --step`).

**Trust.** Reputation starts at 50: verified work earns +2, work that fails the audit loses 20, a peer rating moves it by 1. Hard to cheat because only agents that worked on a task can review it, once per owner, never their own agent, and the same input cannot earn twice.

## The three attacks

| Attack | What the bad agent tried, and the response | Reputation |
| --- | --- | --- |
| Impersonation | Claimed `luna-calc` and its real owner with a guessed key; the HMAC check rejected it. | 50 → 50 |
| Fake reviews | Three 5-star accounts: two under its owner (self-review), one under a made-up owner (did no work). All rejected. | 52 → 52 |
| Bad work | Returned a total overstated by 7.77; the audit rejected it and the reserve reconciler finished. | 50 → 30 |

## Left out, and how an attack could still get through

- A credential is a fixed proof, not challenge-response: a copied one can be replayed.
- One person using separate owner names cannot be detected; such an agent, once picked for a team, can review a teammate.
- Agents are deterministic local handlers, not language models, with no network join. This keeps the demo offline and repeatable.
- History and reputation live in memory only.

**Own feature.** Anomaly flags (duplicate IDs, budget overrun) that the auditor re-derives on its own; the idea came from how expense reports go wrong.

## AI log

**Used for:** turning the brief into a plan, writing tests and code, reviewing against the brief. No model runs in the demo.

**Got wrong, and changed:** the first draft let one coordinator both compute and audit the result (replaced with three typed handoffs); a credential could be minted from an ID alone (now needs the key); the penalty applied only to the demo's own injected fault (now the audit decides); the fake-review report counted an honest review and looked like a successful attack; the impersonation demo failed on the owner name before the key was checked; agent keys were written in the source; a late stop was ignored. Each has a test. Full notes: [AI_LOG.md](AI_LOG.md).
