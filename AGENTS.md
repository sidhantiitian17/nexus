# Nexus project instructions

For every natural-language request in this workspace, read and follow
[nexus-workflow](skills/nexus-workflow/SKILL.md). Load the file directly even
when it does not appear in the skill picker. Select additional skills by task.

Codex owns intent, planning, research, delegation, evidence review and reporting.
Only Antigravity CLI (agy) may implement changes to software or execute project
commands including dependency installation, builds, tests and benchmarks.
Do not silently fall back to another executor. Respect the same permissions in
both tools. If agy cannot start, preserve the handoff and report the blocker.

The active build brief is [browser milestone](skills/nexus-workflow/browser.md).
On a request to resume the build, inspect existing progress and continue from
the first unverified requirement. Preserve Nexus.md as design history.

Read PROGRESS.md and TASKS.md first on resume. Consult ARCHITECTURE.md,
IMPLEMENTATION.md, DECISIONS.md and BENCHMARKS.md only as needed. Update
affected state and .nexus/runtime/checkpoints/latest.json after verified changes.
Use agy --add-dir /opt/google/chrome --log-file "$PWD/.nexus/runtime/logs/agy.log"
with --mode auto -p for Chrome work. Keep Chrome sandboxed. Treat runtime logs
as private and keep secrets and page contents out of checkpoints.
