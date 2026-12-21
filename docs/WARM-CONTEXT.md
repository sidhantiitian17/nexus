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

## WARM-RESET-01 — provable warm-worker reset in the engine (2026-12-21)

`reset` no longer navigates the one page to about:blank. It now
swaps the session to a blank target in a brand-new BrowserContext
and disposes every earlier context; default-context pages from the
first lease are closed (code: `native/src/engine/warm_reset.rs`,
`native/src/cdp/warm_context.rs`). Chrome stays warm; renderers are
never shared across BrowserContexts. Two pipelined browser round
trips (createBrowserContext + inventory; createTarget overlapped
with disposeBrowserContext/closeTarget), then a teardown proof
(only the new context listed, no page outside it), attach + domain
enables, and `Browser.setDownloadBehavior deny` for the new context.
Any failure, or a failed bundle-guard re-arm, closes the whole
browser (`isolation: "browser_closed"`); the next op cold-launches.
In bundle mode auto-attach is switched off for the swap and
`ensure_fetch_guard` re-arms Fetch + auto-attach on the new target;
the new context is pinned to the same SOCKS egress gate.

Approach (a) (fresh context per lease) was chosen over (b) (in-place
clearDataForOrigin + cookie/cache clear + SW unregister) because (b)
needs to know every origin a task touched and misses surfaces
(permissions, partitioned storage) by construction; disposal drops
the whole storage partition.

Leak canary (`warm_reset_leak_canary_in_chrome`, real Chrome 159,
sandbox on, non-root): loopback `std::net::TcpListener` fixture;
each lease seeds cookie (JS), HttpOnly Set-Cookie, localStorage,
sessionStorage, IndexedDB, Cache Storage, service worker, HTTP
cache (server hit count), Browser.grantPermissions (geolocation,
notifications) and a download (setDownloadBehavior allow). The
same-lease positive control sees all 11; after `reset` the next
lease sees 0 of 11, and its first navigation reaches the server
with no Cookie header. Checked for default→fresh and fresh→fresh.
RED before the change (old about:blank reset): 10/11 leaked (all
but download, which the per-tab download throttle masked). Detector
checks by mutation: allowing downloads in the new context makes the
download surface fail.

Bundle mode (`warm_reset_rearms_bundle_guard_in_chrome`): after each
of 2 resets the guard is re-armed (a foreign page in the lease
context is caught by auto-attach; a foreign fetch never reaches the
server; declared traffic flows through the egress gate). Mutation:
skipping the re-arm fails the test. Not distinguishable by test on
Chrome 159: the explicit per-context proxy pin and the explicit
download deny (contexts already inherit the launch proxy and do not
download by default); both kept as defence in depth.

Numbers (debug build, nobody, sandbox on, Chrome 159, load avg ~2,
`warm_reset_bench_in_chrome`, n=30 warm / 10 cold):
release-time reset p50 105.3 ms / p95 146.9 ms (phases p50:
context+inventory 6.4, target+teardown 49.2, teardown proof 39.4,
attach+enables 10.0); pooled checkout→page ready (navigate after a
release-time reset) p50 40.0 ms / p95 55.3 ms; reset+navigate
p50 152.7 / p95 199.6 ms; cold launch→ready p50 339.9 / p95 409.5
ms (2.2x). Under load avg 4–10 the same bench gave reset p50
186–335 ms and pooled checkout p50 ~127 ms: report load with every
number.

`nexus parallel run --warm-reuse` (opt-in): a worker with no
provisioned secrets whose task ended without a transport error is
kept only if its `reset` answers `isolation: "fresh_context"` (or
`no_browser`), and goes back to the pool with the same origin pin;
otherwise it is exited and recycled as before. E2E (12 read tasks,
each setting a cookie, jobs 2, ungated loopback, debug build):
wall 5.05 s → 2.77 s, child CPU 0.73 → 0.35 s/task, and all 12
first navigations carried no cookie.

### WARM-RESET-02 — event-driven teardown, release bench, gated e2e (2026-12-21, wave 2)

Swap shape now (`cdp/warm_context.rs`): 4 awaited round trips instead
of 7. RT1 = (auto-attach off in bundle mode) + createBrowserContext +
inventory; RT2 = createTarget + `setDownloadBehavior deny` for the new
context + disposeBrowserContext / closeTarget of every earlier lease;
RT3 = the teardown proof (getTargets + getBrowserContexts) pipelined
with attachToTarget; RT4 = session enables. The old-session detach is
fire-and-forget. The proof is unchanged in strength and still gates
the lease: no page outside the new context and the new context the
only created one, else `Err` and the browser is closed. The 5 ms
sleep-poll is gone: if a page is still listed at proof time
(closeTarget is asynchronous; disposeBrowserContext answers only once
the context is gone), the swap switches discovery on with a fresh
inventory in the same round trip, waits for each page's
`Target.targetDestroyed` (deadline-bound, `RESET_STALE_TARGET` on
timeout), then proves again. Scripted-peer tests (no Chrome) pin the
round-trip shape, the event wait, and both fail-closed paths
(`cdp::warm_context::tests`). Leak canary still 0/11 after reset
(both default→fresh and fresh→fresh), bundle re-arm test green.

Finding: the ~39 ms "teardown proof" was never polling. Over 30+
resets `teardownWaits` (event waits; earlier instrumented as polls)
was 0 every time: the first getTargets already showed no foreign
page. The time is Chrome finishing the swap on its UI thread (old
renderer/partition teardown, new renderer start) — any command sent
right after RT2 waits for it (sleeping 60 ms before the proof cut the
proof phase ~2.5x in one run). Same-load A/B, debug build, nobody,
sandbox on, load 3.6–4.1 on 4 cores, n=30 x2 each, interleaved:
verifyTeardown p50 old 32.4/34.1 ms → new 27.7/28.5 ms (it now also
includes the attach), but reset total p50 old 90.5/91.1 → new
89.4/90.3 ms. So: fewer round trips and no polling, but the reset
wall is bound by Chrome-side work, not by Nexus. In the parallel
runner the reset runs at release time, off the next task's critical
path; the next task pays only "pooled checkout→ready". Next lever (not
done): pre-create the next lease's context+target during the current
lease so the swap is dispose+attach only — needs care because
bundle-mode auto-attach would treat a spare page as a popup.

Release bench (`reports/warm-reset-bench-release.sh <native> <target>`;
it runs `warm_reset_bench_in_chrome` from the `--release` test binary
as `nobody`, Chrome 159, sandbox on, n=30 warm / 10 cold). Other
agents were running Chrome tests at the same time; the lead reruns
these later. Run 1 (load 3.91 before / 3.83 after, 4 cores): reset
p50 97.6 / p95 123.3 ms (phases p50: context+inventory 5.2,
target+teardown 47.2, proof+attach 30.1, enables 15.5); pooled
checkout→ready p50 31.4 / p95 43.5 ms; cold launch→ready p50 293.2 /
p95 391.9 ms. Run 2 (load 3.83 / 4.93): reset p50 114.2 / p95
253.2 ms; pooled checkout→ready p50 40.4 / p95 95.0 ms; cold p50
291.9 / p95 383.5 ms. Run 3, via the script itself (load 2.86 /
3.32): reset p50 80.9 / p95 100.9 ms (phases p50 4.1 / 39.7 / 24.3 /
12.7); pooled checkout→ready p50 25.9 / p95 34.4 ms; cold p50 247.4 /
p95 273.2 ms.

Gated parallel e2e (`native/tests/warm_parallel_e2e.rs`, `#[ignore]`
because parallel refuses root; run with
`reports/warm-parallel-e2e.sh <native> <target>`): real
`nexus parallel run --jobs 2 --bundle <approved 127.0.0.1 bundle>
--warm-reuse`, 12 read tasks on ONE loopback origin. Each task's page
gets an HttpOnly Set-Cookie and a JS cookie canary named after the
task, plus an `<img>` on `localhost` (foreign to the bundle) and a
declared `<img>`. Checked on the fixture's own request log: every
task's first request carries no Cookie header; its second request
carries exactly its own two canaries (positive control); the declared
subresource arrived once per task; no request with a foreign Host;
`run_finished.warmReused >= 1` (new fields `workersSpawned`,
`warmReused`). Debug build, load ~3.9–4.5: 0 cross-task leaks,
0 foreign hits, 48 requests, workersSpawned=2, warmReused=10, wall
2.25 / 1.99 / 2.14 s; same run without `--warm-reuse`:
workersSpawned=12, wall 4.14 / 4.01 s. Detector checks: skipping the
reset in the runner (keep the worker without `reset`) → 70 leaks,
test fails; `--allow-ungated` instead of `--bundle` → 14 foreign
hits, test fails.

Recommendation: keep `--warm-reuse` opt-in for now, flip to default
in the next wave once (1) the lead's quiet-machine rerun confirms the
numbers, (2) the e2e runs in the hosted gate as non-root (un-ignore
there), and (3) a soak of a few hundred leases shows no
`browser_closed` fallbacks or stale-target timeouts. Evidence for the
flip: 0/11 canary surfaces, 0 leaks / 0 foreign hits gated e2e with
both detectors proven, ~2x wall and 6x fewer worker spawns on 12
tasks, and every failure path already recycles the worker (fail
closed). Against: isolation is per-BrowserContext, not per-process
(see scope below), and only Chrome 159 has been checked.

Scope honesty: storage/permission/download isolation on the tested
surfaces; contexts share the browser process (not process
isolation); TLS session cache and engine-process state other than
the page (e.g. the in-memory replay registry) are not reset by
design; download files a lease wrote stay where it wrote them.

## WARM-RESET-02 rerun on the integration branch (2026-12-21 11:40 UTC, lead)
`reports/warm-reset-bench-release.sh native <target>` on `cee6570`, release, nobody, sandbox on, Chrome 159,
4 vCPU, no other agents running, load 2.06 before / 1.97 after.
- Pooled checkout→ready p50 **29.9 ms**, p95 47.2 ms (n=30).
- Reset at release p50 94.3 ms, p95 128.2 ms; reset+navigate p50 124.7 ms.
- Cold launch→ready p50 267.1 ms, p95 282.4 ms (n=10).
