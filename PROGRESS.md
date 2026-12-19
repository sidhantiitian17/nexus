# Resume here

## Phase 4 local release verified

See [Phase 4 results](bench/PHASE4.md) and README for the native workflow,
launcher grants, optional human pacing and eager task scheduling. 79 tests,
eight security checks and six sandboxed renderers passed. Phase 3 remains
in .nexus/runtime/phase4/previous. The staged candidate is recorded in
the checkpoint. Deployment stopped at the root ownership check on
/opt/nexus-host. Keep the existing service and its allowlist unchanged
until a trusted host context can run the installer. Antigravity returned
429 and Codex used the authorized temporary role.

## Phase 3 workspace verified

The workspace has advanced past frozen C. See [pipeline results](bench/PHASE3.md).
75 regression tests and eight security checks passed, plus the observation
differential, Browse guards and two explicit profiling tests. Chrome verified
all six renderers. No host installation or external API grants changed.
Next isolate movement acknowledgment and asynchronous timer scheduling.
Antigravity returned 429. Codex used the authorized outage fallback.

## Guarded Browse integration

The previous workspace binary was variant C. Select browse=true on JSONL discover
or fill. The host install remains unchanged. Antigravity returned quota
error 429, so Codex used the authorized temporary implementation role.
The pinned helper hashes match Git. See UPSTREAM.md and bench/ABC.md.

All previous 74 tests and the imported Browse assembler test passed, plus
eight security checks. B and C matched six upstream role/name pairs and
passed fixture guards. The workspace Chrome probe verified 6/6 renderers.
Read bench/variants/tails.json for the 1000-sample results. The user
authorized the isolated loopback-only benchmark relay. Stock Browse
completed 100 verified workflows and 1000 reads and snapshots each.
See bench/STOCK.md. Its temporary profile and pairing file were removed.
No production relay or new permissions were added to Nexus.
Keep the earlier installed checkpoint separate.

## Workspace build on 17 December 2026

Use ./bin/nexus for the verified local Rust build. The installed host service
and ~/.local/bin/nexus remain on the earlier version. This sandbox allows
workspace writes only. No host security policy changed.

Antigravity cloned Browse then hit its quota. The user authorized Codex to
implement and test temporarily. Restore Antigravity as primary executor on
recovery. Read research/BROWSE-AUDIT.md and research/MEASUREMENTS.md for
the pinned audit, reuse notices and results. All 74 Nexus tests passed
plus eight fixture safety checks and one upstream diff test. Six of six
Chrome renderers passed the local sandbox probe.

## Prior installed release

The installed CLI at ~/.local/bin/nexus links to /opt/nexus-host/nexus.
Rust drives sandboxed Chrome 158 over private CDP pipes. Playwright is
the regression oracle. Preserve Nexus.md as history.

Antigravity passed 28 unit, 30 worker, 2 live browser, 9 Rust tests, and
all 4 direct supervisor smoke grants (`bash scripts/native-smoke.sh`).
`bin/nexus --sandbox-probe` verified all 6 Chrome renderers (`noNewPrivs=1`,
`seccomp=2`, `seccompFilters=1`). See BENCHMARKS.md for the paired fixture
comparison and synthetic microbenchmarks.

All four hardened systemd units (`nexus-host-sandboxProbe`,
`nexus-host-fixtureReplay`, `nexus-host-benchmark`, and
`nexus-host-browserStages`) passed end-to-end via `bash scripts/native-deploy.sh`
with `DynamicUser=yes`, `NoNewPrivileges=yes`, `CapabilityBoundingSet=`,
`ProtectSystem=strict`, `ProtectHome=yes`, `PrivateNetwork=yes`,
`ProtectProc=invisible`, `ProcSubset=all`, `RestrictNamespaces=user pid net`,
`TasksMax=512`, `SystemCallFilter=chroot seccomp prctl clone clone3 unshare capset`,
and `SystemCallFilter=~setpriority:EPERM landlock_create_ruleset:EPERM pkey_alloc:EPERM sched_setaffinity:EPERM`.
`nexus-host-sandboxProbe.service` verified all 6 Chrome renderers
(`chromeSandboxOk: true`, `noNewPrivs: 1`, `seccomp: 2`, `seccompFilters: 32`).
No public replay or credential-bearing workflow is authorized for the service.
See BENCHMARKS.md, TASKS.md, and .nexus/runtime/checkpoints/latest.json.
