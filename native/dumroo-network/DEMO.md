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
