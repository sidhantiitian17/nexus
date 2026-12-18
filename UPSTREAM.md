# Browser component provenance

[OpenCode Browse, commit 634445343fa56ea359527c35412cd7aec0c97e50](https://github.com/anomalyco/browse/tree/634445343fa56ea359527c35412cd7aec0c97e50/rust/crates/browse-page)
is detached in research/browse. The release profile reports 0.4.0. Files
in native/vendor/browse mirror rust/crates/browse-page at the same relative
paths. LICENSE is from the repository root. Check SHA256SUMS and run
`bash scripts/verify-browse.sh` to compare with the exact Git objects.

| Unchanged file | Function or algorithm | License and origin |
|---|---|---|
| src/scripts.rs | helpers, install_injected, parse_install_injected_frame_seq and the upstream placeholder test | MIT, opencode |
| js/capture.js | capture, DOM walking, visibility and candidate ranking, cssPath, interactive entry projection | MIT, opencode, generated from cli/src/snapshot/browser-capture.ts |
| js/naming.js | roleFor, accessibleName, authorAccessibleName, explicitAriaName, safeText and style caching | MIT, opencode, generated from cli/src/snapshot/naming.ts |
| js/helpers.js | capture, checkStates, scrollIntoView, clickPoint, hitTest, isSecret, fill, isFocused | MIT, opencode |
| js/injected-script.js | InjectedScript.retarget, elementState, expectHitTarget, fill and selectText | Apache-2.0, Microsoft and Patchright contributors, patchright-core 1.63.0 |

The Rust assembler uses std::sync::OnceLock, the four embedded files and
the existing serde_json dependency. Browser-side code runs in a private
isolated world using browser APIs. Node, Playwright Core, the Browse relay,
Tokio and Psychoscript are absent from the Nexus production dependency graph.
Keep [the copyright notices and licenses](THIRD_PARTY_NOTICES.md).

## What actually executes

The original Browse tool in src/tools.rs routes fill through fill_one_scoped
and fill_one. src/target.rs resolves refs, ARIA and selector chains.
src/actions.rs uses wait_editable, ensure_reachable, reach and hit_test.
src/input.rs and browse-cdp translate input into browser actions. The stock
implementation supports control types and modes beyond the imported subset.
The Nexus bridge uses upstream state, reachability, selection and focus
helpers for ordinary text controls. The bridge fails closed on unsupported
targets. Nexus performs the actual Input.insertText or clearing key events,
verifies the value and never automatically repeats those actions.

The stock script prelude's locator textContent and innerText use _read.
browse-script/src/host.rs drives script jobs and asynchronous tool calls.
The earlier bench/browse-driver adapter used fixed DOM expressions for form
input, click and text reads. Those expressions did not exercise stock Browse
form resolution. Its discovery call did exercise upstream capture. Nexus
retains its guarded text reader, private-pipe transport and deterministic
replay. It imports neither the script interpreter nor its generic host API.

For snapshots, src/snapshot.rs calls the page helper and then render_capture,
format_line, ref_identity and diff_entries. Browse uses an LCS table on
rendered lines. Nexus consumes the same embedded capture directly. It
projects only bounded metadata for unambiguous live controls, excludes raw
details and selectors, rotates handles and computes its own slot deltas.
Subframe and shadow-root targets outside the top-level CSS scope are skipped.
They never become main-document action handles. A true truncated flag may
also mean an unrepresentable target was skipped.

## Adapters and measurement

Only native/src/browse.rs, browse-discover.js, browse-fill.js and engine.rs
connect the imported source. The optional JSONL flag browse selects the
bridge for discover and fill. It grants no worker permissions. No extension
installation, browser attachment, handoff, network capture, access-control
override or human-input simulation is exposed.

A is the frozen pre-import engine. B wraps unchanged upstream helpers and
uses normal Nexus reference handling. C caches installation per isolated
world, returns the unique CSS node directly for fill, and transfers discovery
metadata with the handles in one property read. It reuses no stale DOM
results. B and C have the same form guards. The earliest baseline predates
the reachability correction and is kept separately in bench/variants/baseline.json.
Use guarded.json for the corrected two-way baseline and validated.json for
the three-way parity run.

Reconstruct variants with `bash scripts/build-abc.sh`. The script reverses
bench/variants/phase4-to-phase5.patch, phase3-to-phase4.patch, c-to-phase3.patch, b-to-c.patch and a-to-b.patch on temporary copies and verifies
all source digests before building. Use --check for source verification only.
The scripts expect the project-local Rust environment and existing locked
dependencies. Run python3 bench/abc.py for parity, python3 bench/profile_abc.py
--tails for timing, and python3 bench/browse_regression.py for cross-checks.
The last test requires the separate research driver from research/MEASUREMENTS.md.

## Isolated stock benchmark

The operator authorized the benchmark-only relay inside an isolated network
namespace. Use [the stock measurements](bench/STOCK.md) separately from
[the integrated variants](bench/ABC.md). This permission changes no Nexus
production setting.

This Linux test uses the existing Chrome for Testing build at
~/.cache/ms-playwright/chromium-1254/chrome-linux64/chrome. The browser
binary is launched directly. No Playwright process drives it. The pinned
Browse release is built with the workspace lockfile as described in
research/MEASUREMENTS.md. In a fresh workspace, stage public build inputs
with bash scripts/prepare-stock.sh. It uses Bun 1.4.4, frozen bun.lock,
disabled lifecycle scripts, Vite production builds and no hooks. The
temporary build directory is separate from research/browse.

Run bash scripts/stock-benchmark.sh for smoke or append measure for the
full run. The runner sets up an independent network namespace with only
loopback and drops its setup capabilities before launching user processes.
It requires the inherited NoNewPrivs restriction, an empty effective
capability set and a verified renderer sandbox. The production pairing
flow writes a single-use code only to a private temporary extension copy.
Both browser and relay state are temporary. The token never enters command
arguments, reported output, logs or checkpoints. Run bench/stock_report.py
on the generated numeric file after saving it as bench/variants/stock.json.
