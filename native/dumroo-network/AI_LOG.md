# AI log

AI assistance was used to turn the challenge brief into an implementation plan, draft Rust tests and code, and review the code against the brief. No language model was called by the demo; the agents are deterministic Rust handlers.

The first test run was red because the test file imported a crate that did not exist yet (`unresolved import dumroo_agent_network`). The first implementation then made the test suite green. That draft used a generic integer summary, selected the team before running any stage, and had the coordinator calculate both the proposed and audit result. Review identified that this did not show meaningful agent handoffs or independent work. It was replaced with an expense reconciliation pipeline: the validator returns a typed ledger, the reconciler returns a typed report, and the auditor derives its own totals and anomalies from the original ledger.

The first credential API could create a proof from an agent ID alone. Review identified that an attacker could use that API to impersonate an agent. It was replaced with `authenticate(id, secret)` and tests for an invalid secret and a forged identity. The coordinator now checks agent credentials and permissions at each stage.

A stopped task originally returned an unverified report. That output was removed so the CLI says no report was released after a stop. A per-instance random key now seals the completed report and visible task history. The deliberate invalid input (`travel:-1`) is rejected with status 2 before an agent stage begins.

Test data, profiles, owners, and credentials are local fixtures. No real account or user data was used.

A second AI review on 28 December, checked against the challenge brief, found problems the first version had, each now covered by a test that failed first:

- The reputation penalty depended on the demo's own "inject bad work" flag, so only a fault the coordinator already knew about was punished. Now the audit verdict alone decides.
- The fake-review report counted an honest review inside the attack, so the target's score rose (52 to 53) and the attack looked successful.
- The impersonation demo forged the owner name too, so it was rejected before the key mattered.
- Agent keys were written in the source.
- A stop requested after the audit was ignored, and the command line offered no real way for a person to stop the agents.
- The auditor could share an owner with the agent it audited.


## 28 December: a real AI agent in the network

The entrant asked for a Claude subagent to be plugged in as the AI agent. Until then the three agents were fixed Rust code.

**What was live and what is replay.** One Claude subagent, not an API call, answered through a file mailbox (`agents/mailbox.sh`). It played every role, including the attacker, and then audited its own attack. It had also read the source first. So this is not a blind test. Its arithmetic over 18 lines was correct every time. `transcripts/` holds the recorded requests and replies; `demo --replay` signs them again with new keys and runs them with no model.

**Its red team found, and each now has a failing-then-passing test:**

- Deleting the stop file undid a stop. Once seen, a stop now stays.
- A stopped agent's child processes kept running. The process group is killed.
- The same ledger with a budget one cent higher earned reputation again.
- Padded fields (`" travel"`) made an honest agent look wrong.
- An UPPERCASE copy of a public key joined as a second agent.
- Junk replies cost nothing while silence cost 5. A replayed reply was free to the attacker.
- A punished owner could join a fresh agent at 50, or change the owner name's capitals.
- A rejected worker could still review its replacement.
- A reply with two different totals was accepted, and an agent's own reason read like a fact. It is now labelled "not checked".

The live runs were recorded before these fixes. Replayed now, the outcomes are the same except that the replay attack costs 5.

**Left as it is:** mailbox write access equals the key, and the limits listed in [SUBMISSION.md](SUBMISSION.md).

`agents/llm.sh` was tested with a stand-in command only, never with a real model.
