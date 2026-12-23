# Nexus — Claude Code setup

Nexus is a terminal browser runtime: native Rust binary (`native/`) plus a
Node test/benchmark oracle (`src/`, `test/`). Claude's role here is
orchestrator and independent auditor — plan, delegate, review, reject with
evidence. Implementation hands are Antigravity and Teddy's agents, working
in isolated workspaces; the main tree changes only through reviewed
integration. (This supersedes the older agy-only executor rule in
AGENTS.md, per Sarthi's decision.)

## Verification

- A Stop hook (`.claude/hooks/tests-before-stop.sh`) runs the test suite
  before any session may stop and sends Claude back on failure, because a
  written instruction to run tests is only as reliable as the model.
  Suite: `cargo test --offline --locked --manifest-path native/Cargo.toml`
  plus `npm run test:unit`. Unchanged source tree since the last pass
  skips the re-run via a hash stamp.
- Full clean-machine gate: `bash scripts/gate.sh` (fmt, clippy, Rust
  tests, Node unit/e2e/worker, replay negative controls). CI runs the
  same gate in the pinned-Chrome container (`.github/workflows/ci.yml`).
- Work test-first: reproduce the failure, fix, re-run the full relevant
  suite. Report numbers from actual runs; claim and evidence stay
  separate, and a FAIL verdict is reported as FAIL.

## Hard rules (enforced, not just written)

These are deny rules in `.claude/settings.json`, so they hold even if a
session forgets them: no `git push` (GitHub writes go through Dot,
branch-only, main untouched), no `git reset --hard`, no reading `.env`
or `~/.ssh`, and the hook/settings files themselves are not editable from
inside a Claude session, so the gate cannot be weakened by the gated.

Secrets stay secret-blind: values never enter chat, logs, commits, or
agent prompts; provisioning goes through the vault. Personal material
from Sarthi's main chat never goes to Slack or any external channel.
