# Runtime checkpoint

The Phase 5 development checkpoint includes bounded compiled recipes,
event subscriptions, retryable read-only waits and a fixture-only capability
broker. See [Phase 5 evidence](bench/PHASE5.md). There is no automatic host
deployment. The parent commit contains the Phase 4 baseline.

The Phase 4 native release passed 79 regression tests, eight security
checks and the six-renderer sandbox probe on the original Linux host.
See [bench/PHASE4.md](bench/PHASE4.md) for exact measurements and limits.
Historical comparisons used local Chrome and synthetic fixtures.
The host installation is separate from the source tree.
