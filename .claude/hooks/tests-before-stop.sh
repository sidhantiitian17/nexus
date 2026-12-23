#!/usr/bin/env bash
# Claude Code Stop hook: tests must pass before Claude may stop.
# Exit 0 = allow stop. Exit 2 = block stop, stderr is fed back to Claude
# as the reason to keep working (it then fixes and tries to stop again;
# Claude Code caps consecutive hook continuations at 8).
#
# Fast path: if the source tree hash matches the last passing run, the
# suite is not re-run, so audit/planning-only stops stay instant. Any
# source change invalidates the stamp and the suite runs again.
set -u

cat >/dev/null  # consume the Stop event JSON on stdin

PROJECT_DIR="${CLAUDE_PROJECT_DIR:-$(cd "$(dirname "$0")/../.." && pwd)}"
cd "$PROJECT_DIR" || { echo "Stop hook: cannot cd to $PROJECT_DIR" >&2; exit 2; }

STAMP="$PROJECT_DIR/.claude/.stop-hook-pass"
LOG="$PROJECT_DIR/.claude/.stop-hook-last.log"

tree_hash() {
  { find native/src src test -type f 2>/dev/null
    printf '%s\n' native/Cargo.toml native/Cargo.lock package.json
  } | LC_ALL=C sort | while IFS= read -r f; do sha256sum "$f" 2>/dev/null; done \
    | sha256sum | cut -d' ' -f1
}

HASH="$(tree_hash)"
if [ -f "$STAMP" ] && [ "$(cat "$STAMP" 2>/dev/null)" = "$HASH" ]; then
  exit 0
fi

run_suite() {
  if [ -n "${NEXUS_STOP_HOOK_TEST_CMD:-}" ]; then
    # Verification override only; production runs leave this unset.
    bash -c "$NEXUS_STOP_HOOK_TEST_CMD"
    return $?
  fi
  export PATH="$HOME/.cargo/bin:$PATH"
  export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PROJECT_DIR/native/target}"
  # Serialize with other agents' builds so parallel cargo runs do not
  # thrash the VM; -j 2 keeps the hook from saturating every core.
  flock -w 900 /tmp/nexus-build.lock \
    cargo test --offline --locked --manifest-path native/Cargo.toml -j 2 || return $?
  npm run test:unit
}

if run_suite >"$LOG" 2>&1; then
  printf '%s\n' "$HASH" >"$STAMP"
  exit 0
fi

{
  echo "Stop hook: Nexus tests are failing. Fix them, then stop again."
  echo "Suite: cargo test (native, locked) + npm run test:unit. Full gate: bash scripts/gate.sh"
  echo "Last output (full log: .claude/.stop-hook-last.log):"
  # Claude Code treats exit 2 with blank stdout and stderr containing
  # "No such file" / "can't open" as a missing-script error and lets
  # Claude stop; break those phrases so a real test failure still blocks.
  tail -n 60 "$LOG" | sed -e 's/No such file/No-such-file/g' -e "s/can't open/cannot open/g"
} >&2
exit 2
