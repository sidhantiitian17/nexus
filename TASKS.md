# Verification queue

- [x] Verify unmodified Browse imports, upstream licenses and A/B/C source digests.
- [x] Run the guarded three-way benchmark and regression suites. Preserve the initial baseline separately.
- [x] Compare zero and 20 ms timers in a separate paired workload.
- [x] Trace the pipeline before changes and verify the guarded fast path against frozen C.
- [x] Test dirty-subtree observation, explicit routes and an opt-in fixture API.
- [x] Measure absolute scheduled dispatch, renderer execution and completion under two CPU conditions.
- [x] Verify native read medians and opt-in form timing. Preserve default browser task ordering.
- [x] Test controlled human pacing, scoped actions, workflow verification resume and fixture-only authenticated health.
- [x] Idle precision P99, cold navigation and stock form median remain above target. Separate local network timing. (IDLE-P99-01, 2026-12-20: idle wait Nexus-return P99 1.08/1.28 ms, stock form median 19.26 ms after nav-start-wait fix 250→10 ms non-bundle; server-side time separated at 0.11 ms p50. Cold navigation covered by COLD-01/PRELAUNCH-01/LATENCY-02/03. See docs/IDLE-P99.md.)
- [x] Cold-start Tier 0 first lever measured: getTargets poll never ticks (48/48 runs calls=1), hybrid target discovery default, bottleneck is Chrome startup ~900–1150 ms targetWait. (COLD-03, 2026-12-20: 11 new tests, proof 144/144 exactly-one server effect. See docs/COLD-03.md.)
- [ ] COLD-04: launch phase marks (spawn→pipe→target→attach→enables) + pinned CfT headless-shell vs Chrome headless=new ablation with sandbox parity; kill if <20% cold p50 gain or parity breaks.
- [ ] Install staged build through the approved host mechanism when real root ownership can be verified.
- [ ] Extend capability provisioning, published request limits and model routing only within explicit grants.
- [x] Separate input acknowledgment, renderer queueing and timer alignment without replacing real input.
- [ ] Keep shadow-root and frame actions fail-closed until independently authorized and tested.

- [x] Pin and audit Browse. Preserve upstream notices and keep research dependencies out of production.
- [x] Test bounded discovery deltas, a read-only compiled program and one-call selector extraction.
- [x] Benchmark stock MCP dispatch and separately compare the private-pipe Browse driver with Nexus and Playwright.
- [ ] Reverify the new binaries through the authorized host deployment process when host writes are available.
- [x] Measure stock Browse with a dedicated disposable extension profile in the authorized network namespace.
- [ ] Scope site API compilation to a specific approved origin and contract. Keep credential provisioning and model routing outside the browser worker until independently authorized.

- [x] Resolve Chrome paths inside Antigravity and capture headless error.
- [x] Implement CLI, deterministic replay and browser-independent tests.
- [x] Diagnose DNS in Antigravity. Preserve host settings and TLS verification.
- [x] Verify npm registry connectivity from Codex-launched Antigravity.
- [x] Compare normal and compact mock replay outputs for matching results.
- [x] Align benchmark timing and error accounting. Test protocol-only mode.
- [x] Restrict Chrome environment and test synthetic credential handling.
- [x] Trace the Chrome abort, verify Playwright options and compare standalone
  namespaces. See HOST-BROWSER.md.
- [x] Harden replay input and validate benchmark setup, reply IDs and byte counts.
- [x] Receive authorization for the restricted host worker only.
- [x] Implement private-pipe worker, review five fixed operations, validate
  service templates and reproduce the offline package twice.
- [x] Install native Rust CLI and supervisor, probe actual Chrome renderers
  and exercise all four fixed grants directly with private profiles.
- [x] Pass the systemd sandboxProbe under approved restrictions before
  accepting the isolated service or running other systemd grants.
- [ ] Confirm host egress policy before publicReplay. Verify compact output
  against the local fixture and the fixed public page separately.
- [x] Run both browser tests and verify delayed DOM changes and cleanup.
- [x] Compare the same fixture against direct Playwright and Nexus.
