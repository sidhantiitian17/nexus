# Continuing NEXUS

Read PROGRESS.md and TASKS.md first. Use README.md for setup and the
current workflow interface. The native runtime is under native/src.
Node and Playwright are regression oracles. Keep production native.

Preserve Chromium sandboxing, private CDP pipes, isolated profiles, independent
launcher grants and fail-closed account checks. Never commit credentials,
raw page captures, personal chat history, runtime files or research clones.
Do not run deployments or real account actions without operator authorization.

Keep native/vendor/browse pristine. When changing native sources preserve
the frozen A/B/C build using the reverse patch chain in scripts/build-abc.sh.
Run the locked builds, native tests and applicable fixture regressions.
Update progress, task status and reproducible benchmark evidence. Any local
checkpoints under .nexus/runtime stay private.

The original workspace uses skills/nexus-workflow with Antigravity as
preferred executor and Codex as authorized fallback. Follow the current
operator's executor permissions. This checkout requires neither AI service
for deterministic execution.
