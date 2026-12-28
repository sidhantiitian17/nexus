# Recorded live runs

One Claude subagent answered as every agent here, including the bad one (`a-mallory`). Each file is `order.role.agent.request` or `.reply`; `input.txt` is the ledger. All data is made up.

`demo --replay <folder>` repeats the answers with no model, signing them again with new keys (an old signature cannot be reused). `impersonation/004.reconcile.a-mallory.reply` is another agent's old reply that the attacker sent again. Its first line, `NOT-VALID`, was added afterwards so that a replay keeps it badly signed, as it was in the live run.
