# Demo transcript

These outputs were produced with the commands in `SETUP.md`.

```text
$ cargo run --offline --manifest-path native/dumroo-network/Cargo.toml -- demo
Profiles (id | owner | capabilities | allowed actions | reputation):
  luna-audit | owner-audit | audit | submit_artifact | 50
  luna-calc | owner-calc | reconcile | submit_artifact | 50
  luna-calc-reserve | owner-reserve | reconcile | submit_artifact | 50
  luna-check | owner-check | validate | submit_artifact | 50
Task task-0001: Completed
Team: luna-check, luna-calc, luna-audit
Expense report: count=4, total=24050 cents, over budget=false
Duplicate transaction ids: none
Seal check: true

$ cargo run --offline --manifest-path native/dumroo-network/Cargo.toml -- attack impersonation
Claimed: luna-calc owned by owner-calc
Accepted: 0
Rejected: 1
Reputation: 50 -> 50
Attempt 2: bad-mallory, a member with its own key, signs work as luna-calc
Bad agent reputation: 50 -> 20
Victim luna-calc reputation: 50 -> 52 (it then did the task itself)

$ cargo run --offline --manifest-path native/dumroo-network/Cargo.toml -- attack fake-reviews
Accepted: 0
Rejected: 3
Target reputation: 52 -> 52

$ cargo run --offline --manifest-path native/dumroo-network/Cargo.toml -- attack bad-work
Attempted: true
Rejected: true
Completed by replacement: true
Reputation: 50 -> 30

$ printf 'y\nn\n' | cargo run --offline --manifest-path native/dumroo-network/Cargo.toml -- demo --step
Allow the validate stage? [y/N]
Allow the reconcile stage? [y/N]
Task task-0001: Stopped
Team: luna-check
```

`demo.sh` runs all of the above. The normal demo also prints the stage handoffs, artifact hashes, independent audit, and reputation events. The attack commands print the detailed history behind each summary.

A deliberate invalid-input run demonstrates an honest failure and exits with status 2 before any agent stage:

```text
$ cargo run --offline --manifest-path native/dumroo-network/Cargo.toml -- demo travel:-1
error: expense custom-001 has an invalid cents amount
```

## AI agent runs

A Claude subagent played the agents live; these replay its recorded answers (`demo --replay transcripts/NAME`, run from `native/dumroo-network/`).

| Run | Team | Outcome |
| --- | --- | --- |
| `teamwork` | ai-check, ai-calc, ai-audit | 18 lines, total 73200 cents, both repeated IDs found; each 50 -> 52 |
| `bad-work` | a-mallory, then ai-calc | two category sums with swapped digits; rejected, a-mallory 50 -> 30 |
| `impersonation` | a-mallory, then ai-calc | replayed another agent's signed reply; refused, a-mallory 50 -> 45 |
