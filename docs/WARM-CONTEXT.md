# WARM-CTX-01/02 — warm-context baseline (2026-12-19)

Dot: "Warm-context baseline first; CRIU stays parked." Claude's
CRIU idea (restore ready Chrome) must beat this baseline clearly
to justify its risk; this doc is the baseline it has to beat.

## Method

Raw CDP spike (not yet Nexus engine integration — the ceiling for
a pool; engine JSONL/guard overhead ~1–2 ms warm per LATENCY-03
comes on top). Owned local fixture, Chrome 159 headless,
production-like flags, root spike so `--no-sandbox` (production
drops to nobody and keeps the sandbox; sandbox-on rerun is part
of integration). First *verified* action = trusted-input click
whose counter increment is read back. Proofs:
`reports/warm-context-pool-proof.mjs`,
`reports/warm-context-isolation-extra.mjs`; raw:
`reports/baseline-logs/warm-context-01.json` (pool run),
`warm-context-ondemand-01.json` (first on-demand run).

Pre-registered kills: pool checkout p50 < 150 ms and ≥3x cold
p50; any storage leak across fresh contexts fails; page-target
count returns to baseline after dispose.

## Numbers (this VM, 1.5 shared CPU — load swings them hard)

Quiet run (n=8 cold, 20 on-demand, 10 pool):

- Cold Chrome → first verified action: p50 553.7 ms.
- On-demand fresh context → first verified: p50 201.5 ms
  (createContext 5.8, createTarget 56.0, attach+enable 71.6,
  navigate→load 68.5, verified click 9.3; medians don't sum).
  Dispose p50 19.8 ms.
- Pool checkout (pre-created context+target, attached/enabled)
  → first verified: p50 68.6 ms, p95 182.3 ms. Ratio vs cold
  8.1x. Prewarm one slot p50 213.4 ms; dispose+replenish
  p50 138.6 ms.
- Same-target reuse (no isolation): p50 27.2 ms (first run) —
  the floor, and it leaks storage by construction.

Contended run (concurrent rustc release build on the same VM):
checkout p50 163.6 ms, on-demand p50 621.1 ms, cold p50 784.4 ms.
So the <150 ms checkout claim is load-conditional on this VM;
the ratio held (4.8x contended, 8.1x quiet). Report distributions
and load, never a bare ms.

## Isolation (checked, with same-context controls)

Fresh context B saw none of context A's cookie, localStorage,
Cache Storage, IndexedDB, or service-worker registration;
a second target in context A saw all of them. Page-target count
returned to baseline after dispose (Chrome internal
service-worker/browser_ui targets listed separately — counting
all targets was the first run's hygiene false alarm).

Scope honesty: contexts share the browser process by design.
The claim is storage isolation on the tested surfaces, not
process isolation; TLS/session-cache behaviour across contexts
was not tested. Distinct `crypto.getRandomValues` outputs are
recorded but are not a safety proof.

## Verdict and next step

Kills survived on the quiet run (checkout, isolation, hygiene).
Pool direction validated; CRIU stays parked — it must clearly
beat ~69 ms p50 checkout (and the 202 ms on-demand fallback)
to earn its shared-state risk. Burst behaviour is the real
constraint: beyond pool depth, fallback is on-demand ~202 ms,
and serial replenish at ~139 ms/slot bounds sustained rate on
this VM. Attach+enable (71.6 ms) is the biggest prewarm stage
and the first optimisation target if prewarm cost matters.

Next: engine integration in `cdp.rs`/`engine.rs` (context pool
lifecycle, dispose on close, bundle landing checks per context,
sandbox-on rerun as nobody), TDD, then rerun this baseline
through the Nexus JSONL surface. No pool code is in the binary
yet — this is measurement only.

## Leak canary (CANARY-01, 2026-12-19)

Claude proposed a per-session leak-canary attestation; Dot scoped
it to a regression fixture first, HTTP cache checked by server
request counts. Implemented as regression fixture
(`reports/warm-context-canary-proof.mjs`, raw
`reports/baseline-logs/warm-context-canary-01.json`): per-storage
markers on owned localhost origin, same-context control must show
every marker (RED — the check detects sharing), fresh context
none. Result on pinned Chrome 159: cookie, localStorage,
IndexedDB, Cache Storage, service workers all control-visible /
fresh-absent; HTTP cache server counts 1 after seed, still 1
after same-context refetch (served from cache), 2 after fresh
context fetch (hit server) — HTTP cache is partitioned too.
sessionStorage is tab-scoped and proves nothing about contexts.

Canary overhead kills the per-session variant on Claude's own
30 ms p50 budget: seed+read cycle p50 258.6 ms (n=10), full
cycle with context creation 415.5 ms — 3.7x the pool checkout
itself. A light cookie/localStorage-only canary would be cheaper
but would miss the surfaces where bleed was reported. Verdict:
canary as regression fixture on Chrome upgrades and in pool
integration tests; per-session attestation only if a cheaper
design with a real threat model appears. Pass means the pinned
Chrome passed these checks, not an isolation certificate.
