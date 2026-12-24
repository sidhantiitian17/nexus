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

## `nexus swarm`: one question, many workers

```
nexus swarm run --question "How tall is X?" --start https://a.example/ --start https://b.example/ --bundle <id>
nexus swarm digest --question "How tall is X?"
nexus swarm quote --question "How tall is X?" --agent <id> --url <page> --text "<exact words>"
```

The bundle must be approved by a person and allow `navigate` and `extract`
on each site. It is checked again before every page.

- **No page twice.** A scope is one page for one question. A worker claims it
  on the ledger before it reads. Pages already read for the question are
  reused for a day, also by a later run or another process on this machine.
- **Dead workers.** A scope held by a dead worker is free again when its
  lease ends (60 seconds).
- **Limits.** Workers 1-16, depth 0-5, pages 1-500, time 1-1800 seconds. At
  most 8 pages per site whose addresses differ only in digits.
- **Manners.** GET only, no cookies, no login. robots.txt is followed. One
  request per second per site, or slower if the site asks. A 429 or 503
  closes the site for the run, and so do three refusals. Links such as
  logout, cart or delete are never followed. Private addresses are refused.
- **Facts.** Each one has the page, the exact quote and the hash of the text
  as Nexus read it. Pages of one site, copies and near copies count as one
  source. Quotes that disagree are shown together or not at all.
- **No evidence** gives `not_found`.
- **Page text is data.** A page that talks to an AI ("ignore previous
  instructions") gives no evidence. Emails and phone-like numbers are removed
  before anything is kept.

No model runs in any of this. Rules choose the quotes, so they miss answers
worded without the question's words, and they do not say who is right. That
part is for the user's own AI: it reads the digest and may add a quote with
`swarm quote`, which is refused unless the words stand on a page that was read.

Not there yet: pages built by scripts (they come back as `SWARM_NO_TEXT`),
compressed-only sites, a `swarm` tool on the MCP face, and any test on a real
website.

Exploratory measurement (`swarm_measure`, release build, one machine, 4 local
test sites, 55 pages, 100 ms per answer, 8.8 kB read, 893 byte digest):

| Workers | Repeated pages | Wrong facts | Time, no pause | Time, 1 s per site | Peak memory |
|---|---|---|---|---|---|
| 1 | 0 | 0 | 6.1 s | 19.1 s | 14 MB |
| 4 | 0 | 0 | 1.7 s | 19.1 s | 15 MB |
| 8 | 0 | 0 | 1.1 s | 19.1 s | 16 MB |

With the pause that real sites get, more workers do not make four sites
faster; the busiest site sets the time. They help when a question has many
sites or slow ones. Memory includes the local test server.
