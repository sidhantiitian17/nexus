# Nexus architecture

Phase 4 adds an optional launcher-owned single-page policy in
native/src/protection.rs. Protected actions enter the same policy through
direct commands, replay and the typed workflow. The CLI authority is only
as trusted as its launcher. It grants no new systemd worker operations.
The fixture API uses a per-process random bearer capability confined to
the internal loopback client and server. No external credentials are used.
Workflow branches and bounded expansion live in native/src/workflow.rs.

Phase 3 keeps semantic reads, native browser input and the opt-in
fixture.health contract distinct. Only the JSONL launcher can grant that
contract. Observe stores bounded candidate lists per isolated document,
tracks dirty roots and rechecks live properties before returning a revision.
The read-only program scheduler uses absolute CLOCK_MONOTONIC deadlines.
The host worker and its operation allowlist are unchanged.

For optional Browse capture and fill, the only imported production sources
are in native/vendor/browse. Nexus owns the isolated-world lifetime,
credential filters, allowed actions, live reference rotation and input dispatch.
The CLI flag does not change the supervisor grant set.

The local JSONL interface optionally returns semantic deltas and accepts
forward-only observation programs. Both use the Rust engine. A program has
a fixed operation list and monotonic offsets. It cannot change host grants.
The research-only driver adapter uses a separate Cargo manifest.

Production uses bin/nexus and native/src/main.rs. The Rust engine drives a
private Chrome profile over CDP pipes on descriptors 3 and 4. The installed
supervisor accepts one fixed grant and passes bounded requests through
private sockets. Keep the interactive CLI outside that service boundary.
The host service must never accept caller-provided URLs or scripts.

## Historical JavaScript implementation and comparison oracle

Interactive commands and JSONL share a validator in src/protocol.js.
Replay substitutes parameters locally. Browser operations use Playwright
Core and a warm Chrome session. Keep model inference outside this loop.

src/isolation.js resolves absolute executables and manages temporary session
directories. src/security.js validates navigation and loopback CDP inputs.
src/errors.js defines machine-readable failures. src/metrics.js handles timing.

src/compact.js formats opt-in compact replies. Chrome receives an allowlisted
environment with private session directories. Discovery omits field values.
The driver blocks password and one-time-code extraction and redacts CDP errors.

Measure protocol work, browser startup, and verified page changes separately.
See BENCHMARKS.md for the actual coverage.

## Restricted host execution

See HOST-BROWSER.md. The host supervisor accepts one bounded request per
fixed operation. It launches the worker under a minimal environment with
private request and reply pipes. The worker checks the sandbox before
running its grant. Browser sessions are ephemeral. Deployment templates
add OS-level resource controls and network restrictions. Only an operator
can install the reviewed code or activate services.
