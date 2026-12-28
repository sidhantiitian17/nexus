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

