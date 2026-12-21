# Swarm ledger (SWARM-01)

Coordination for many agents sharing one Nexus deployment, inside the
infrastructure instead of in prompts: claim a canonical scope before
working on it, and duplicate work is refused in microseconds with zero
tokens spent negotiating.

## Scope key

`normalized URL + question hash`. URL normalization: lowercase
scheme/host, fragment and default port dropped, trailing slash dropped,
query pairs sorted. The same page under a different question is a
different scope; the same question with different casing/spacing is not.

## CLI

```
nexus ledger claim   --agent <id> --scope <url> [--question <q>] [--lease-secs <n>]
nexus ledger release --agent <id> --scope <url> [--question <q>]
nexus ledger note    --kind <FACT|FAIL|OBSERVED|RESULT> --agent <id> --scope <url>
                     [--question <q>] [--text <t>] [--citation <url>] [--hash <sha256>]
nexus ledger delta   [--since <seq>]     # only new notes + active claims
nexus ledger list                        # delta from 0
nexus ledger search  <query>
nexus ledger anchor  [--expect-ledger <mac>] [--expect-extracts <mac>]
```

- `claim` is atomic compare-and-set (exclusive flock across load+append,
  so it holds across CLI processes). Conflict returns
  `{"claimed": false, "holder": ..., "leaseExpiry": ...}` — pick other
  work. Re-claiming your own scope renews the lease (default 900s).
  Expired leases are reclaimable; only the holder can release.
- Typed notes form the shared board: `FACT` requires `--citation` and
  `--hash` (SHA-256 of the extract) or it is refused
  (`LEDGER_FACT_UNVERIFIED`). `FAIL` records dead ends so no agent
  retries them. `OBSERVED` / `RESULT` carry progress.
- Agents poll `delta --since <lastSeq>`; they never re-read the board.

## Storage

Append-only JSONL at `$NEXUS_HOME/ledger.jsonl` (default
`~/.nexus/ledger.jsonl`), 0600 file / 0700 dir, symlinks refused,
fsync per append. A corrupt line fails closed (`LEDGER_CORRUPT`); the
ledger is never silently reset.

## State authentication (STATE-AUTH-01)

The ledger and the extract registry (`extracts.jsonl`, the evidence
base behind FACT admission) form an HMAC-SHA256 hash chain
(`native/src/stateauth.rs`). Every appended record carries `prev`
(the previous record's MAC) and `mac` over `prev` + the record's
canonical bytes, keyed by `$NEXUS_HOME/state.key` (0600, created on
first append; symlink or loose permissions refuse). Loading
verifies the whole chain, so an edited, deleted, reordered,
truncated, or hand-appended record fails closed
(`LEDGER_CORRUPT` / `EXTRACT_REGISTRY_CORRUPT`), and appending onto
a broken chain is refused. Pre-chain (legacy) records stay readable
as a prefix; the first chained append anchors their exact bytes
into the chain, after which editing a legacy line also breaks it.

`nexus ledger anchor` prints both chain heads (record counts +
head MAC) after full verification. Pin a head outside the machine
and pass it back with `--expect-ledger` / `--expect-extracts`:
any later head change — including a recompute by someone who read
the key — returns `STATE_ANCHOR_MISMATCH` instead of silent
acceptance.

Honest boundary: the key sits beside the state, so a writer with
full same-uid file access can read it and recompute a chain. The
chain stops silent edits by anything that writes the state files
without deliberately forging with the key; anchor pinning detects
the rest after the fact. A supervisor-uid key remains the stronger
deployment step.

## Measured (SWARM-01, VM 1.5 CPU, release)

100 simulated agents × 20 picks over 1000 scopes, deterministic workload:

- Without ledger: 1133/2000 picks duplicate work (56.65%).
- With ledger: 0 duplicates; 867 claimed, 1127 conflicts skipped, 6 renewals.
- Claim latency p50 0.22µs, p99 ~2.5µs (in-process; CLI adds spawn+flock).
- Note bytes: CLAIM median 145B; FACT 278B (above the 256B target —
  citation + hash are the cost of evidence).

Raw: `reports/baseline-logs/swarm-01.json` in the working copy.

## Limits (honest)

- One machine: flock CAS does not span hosts. Cross-machine swarm needs
  the ledger behind the bridge (SWARM-02).
- Corroboration/dispute + frontier digest: see docs/RESEARCH.md
  (RESEARCH-01).
- Lease expiry is lazy (checked at claim time), no reaper.
