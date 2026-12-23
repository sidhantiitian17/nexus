# Multi-agent research gate (RESEARCH-01)

SWARM-01 stopped duplicate work. RESEARCH-01 answers the next question:
when is the shared evidence trustworthy enough for the frontier model to
synthesize — without the frontier model reading the whole board?

Workers post `FACT` notes (citation + extract hash, enforced by the
ledger). A fact is then judged by other agents:

```
nexus ledger corroborate --agent <id> --target <fact-seq> \
    --citation <url> --hash <sha256> [--text <t>]
nexus ledger dispute --agent <id> --target <fact-seq> --text <reason> \
    [--citation <url> --hash <sha256>]
nexus ledger digest [--budget-bytes <n>]     # default 4096
```

## Independence is enforced, not requested

Corroboration is refused when:

- the corroborator is the fact's author (`RESEARCH_SELF_CORROBORATION`),
- the corroborating citation is on the same registrable host as the
  fact's citation — subdomains included (`RESEARCH_NOT_INDEPENDENT`),
  so a mirror/echo of the same source is not a second source,
- evidence is missing (`LEDGER_FACT_UNVERIFIED` — citation + 64-hex
  extract hash, same bar as FACT),
- the same agent already corroborated that fact (`RESEARCH_DUPLICATE` —
  one agent, one vote),
- the target is not a FACT (`RESEARCH_TARGET_INVALID`).

Dispute requires a non-empty reason; counter-evidence is optional but
must be a citation+hash pair. The author disputing their own fact is a
retraction and counts. Scope is inherited from the target fact; the
caller cannot mis-scope a judgement.

Registrable host is a heuristic (last two labels, three under common
second-level suffixes like `co.uk`; IPs/localhost as-is), not the full
public-suffix list. It errs toward treating one site's subdomains as
one source — the safe direction.

## Frontier digest + ready gate

`digest` returns counts plus fact items ordered **disputed first, then
unconfirmed, then corroborated**, admitted only while the serialized
JSON stays within `--budget-bytes`. Truncation therefore drops settled
facts, never problems; `omitted`/`truncated` say exactly what was left
out. A budget too small for one item returns counts only — it never
overflows silently.

`ready` is true only when: at least one fact exists, zero disputed,
zero unconfirmed, and zero claims still open (a worker still out means
evidence may still arrive). The frontier model reads the digest
(~4 KiB) instead of the full delta and synthesizes only when `ready`;
otherwise the digest names what is missing.

## Measured (RESEARCH-01, VM 1.5 CPU, release)

200 facts from 20 simulated workers, each independently corroborated,
plus 600 adversarial attempts (self / same-host echo / duplicate):

- Adversarial refused: 600/600. Independent accepted: 200/200.
- Full delta: 112,435 B. Digest at 4 KiB budget: 3,979 B (96.5% less),
  17 items shown, 183 corroborated omitted (counts still exact).
- Digest latency p50 0.263 ms, p99 0.372 ms (in-process, n=100).

Raw: `reports/baseline-logs/research-01-bench.json`,
`reports/baseline-logs/research-01-proof.txt` (live CLI proof 13/13,
non-root) in the working copy.

## Limits (honest)

- Independence = different agent id + different host. It does not prove
  different models, different operators, or that the corroborating
  extract actually supports the fact text — the hash binds evidence,
  a human/frontier spot-check via `delta` verifies meaning.
- Paraphrased duplicate facts are not merged; corroboration is by
  explicit target seq, not semantic matching.
- Disputes have no resolution workflow yet: a disputed fact blocks
  `ready` until a future resolve note (frontier/human) lands.
- One machine, like the ledger (flock). Cross-machine needs SWARM-02.
