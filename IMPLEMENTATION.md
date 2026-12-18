# Implementation

Use the Phase 4 section of README.md and bench/PHASE4.md. The optional
timer setting is fixed at launch. No arbitrary Chrome flags are accepted.
The first reverse patch restores Phase 4, then Phase 3 before the frozen A/B/C chain.
scripts/stage-phase4.sh verifies the measured digest and packages files
for review. Only the existing host deployment mechanism installs them.

Phase 3 builds from native/src. The first reverse patch restores frozen C.
Use bench/PHASE3.md for benchmark commands. The ignored timeline tests
are compiled only by the test build. bench/observe_regression.py covers
the JSONL API grant, cached rows, layout, navigation and route isolation.

Run bash scripts/build-abc.sh --check for source integrity. Use the
[variant instructions](UPSTREAM.md) for rebuilding and profiling.
Include THIRD_PARTY_NOTICES.md and all referenced license files in releases.

See research/MEASUREMENTS.md for the competitive harness. Check the
detached checkout against research/BROWSE_COMMIT before building. Keep
native/notices/browse-MIT.txt with any distribution of the new binary.

Use bash scripts/native-build.sh and bash scripts/native-test.sh through
Antigravity. Inspect bin/nexus --sandbox-probe before accepting live results.
Run node bench/native-oracle.mjs for paired JSONL measurements.
Review native/deploy and both release executables before host installation.

## JavaScript regression and benchmark tooling

Node 20+ and npm. Use npm ci with the lockfile. Playwright Core 1.66.0
provides automation without a bundled browser. Keep the host Chrome install.

Use npm run test:unit for unit and isolation checks, npm run test:worker for
the protocol, staging, deployment and worker suites, npm run test:e2e for
real browser tests and npm run bench for measurement. Run through Antigravity
as described in AGENTS.md. Review exit codes and browser error details.

For a Chrome-free measurement use npm run bench -- --protocol-only.
The full benchmark exits nonzero on browser failure and still emits JSON.
Both browser paths measure launch through navigation to DOMContentLoaded,
then compare verified selector fills and status extraction.

For diagnosis compare .nexus/runtime/logs/chrome.txt (default visibility)
and mount.txt (explicit Chrome directory). The latter verifies both versions
and records the failed headless probe. Do not repeat dependency discovery.

Use npm run bench:stages -- --protocol-only to measure dispatch,
serialization and pipe latency. npm run package:worker creates an offline
bundle from the project and the installed Playwright Core package. Never
install a release before reviewing it and verifying its checksum.
