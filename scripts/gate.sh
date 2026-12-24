#!/usr/bin/env bash
# Nexus clean-machine gate: every suite, fail-closed, in order.
# Used by the Dockerfile CMD and GitHub Actions. Exits non-zero on the
# first failing stage and says which stage it was.
#
# GATE-NONROOT-01: one command even from a root shell. Chrome and the
# worker tests refuse root by design (ROOT_FORBIDDEN; the Chrome
# sandbox is never disabled to work around it), so running every stage
# as root makes the gate permanently red and masks real failures.
# Root mode therefore compiles as root (fmt/clippy/cargo test --no-run)
# and executes the test binaries plus the Node suites as nobody
# (65534) from a staged copy under /tmp, because the home tree is not
# traversable by nobody. If privilege drop is unavailable the gate
# fails closed before any stage runs. Non-root invocation (Dockerfile
# gate user, CI) keeps the original in-tree behaviour unchanged.
set -uo pipefail
cd "$(dirname "$0")/.."

# Cargo may live in CARGO_HOME (gate image: /usr/local/cargo) rather
# than $HOME/.cargo (developer machine). Honour both, CARGO_HOME first.
export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$HOME/.cargo/bin:$PATH"

stage() { echo; echo "=== GATE: $1 ==="; }
fail() { echo "GATE FAILED at stage: $1" >&2; exit 1; }

ROOT_MODE=0
if [ "$(id -u)" = "0" ]; then
  ROOT_MODE=1
  command -v setpriv >/dev/null 2>&1 || {
    echo "GATE FAILED: running as root but setpriv is unavailable;" >&2
    echo "execution stages must drop to nobody (Chrome sandbox is" >&2
    echo "never disabled). Install util-linux or run as a normal user." >&2
    exit 1
  }
  command -v python3 >/dev/null 2>&1 || {
    echo "GATE FAILED: running as root but python3 is unavailable" >&2
    echo "to parse cargo test executables; refusing to guess." >&2
    exit 1
  }
fi

STAGE=""
NOBODY_PATH="$PATH"
TOOLCHAIN_BIN=""
cleanup_stage() {
  if [ -n "$STAGE" ] && [ -d "$STAGE" ]; then
    rm -rf "$STAGE"
  fi
}

# Execution stages as nobody with a private home/tmp/npm cache.
# PATH is filtered to entries nobody can traverse: an inaccessible
# first entry makes spawn fail EACCES instead of ENOENT, which turns
# "tool missing -> declared-unverified" into a hard failure and hides
# cargo behind $HOME. The staged toolchain bin goes first.
run_nobody() {
  local path="$NOBODY_PATH"
  if [ -n "$TOOLCHAIN_BIN" ]; then
    path="$TOOLCHAIN_BIN:$path"
  fi
  setpriv --reuid=65534 --regid=65534 --clear-groups \
    env HOME="$STAGE/home" TMPDIR="$STAGE/tmp" PATH="$path" \
        CARGO_HOME="$STAGE/cargo-home" RUSTUP_HOME="$STAGE/rustup-home" \
        npm_config_cache="$STAGE/npm-cache" "$@"
}

if [ "$ROOT_MODE" = "1" ]; then
  # /var/tmp first: staging may hold a copied toolchain (~600MB),
  # which a small /tmp tmpfs cannot. NEXUS_GATE_TMPDIR overrides.
  STAGE_BASE="${NEXUS_GATE_TMPDIR:-}"
  if [ -z "$STAGE_BASE" ]; then
    if [ -d /var/tmp ] && [ -w /var/tmp ]; then
      STAGE_BASE=/var/tmp
    else
      STAGE_BASE="${TMPDIR:-/tmp}"
    fi
  fi
  STAGE="$(mktemp -d "$STAGE_BASE/nexus-gate.XXXXXX")" \
    || fail "root staging (mktemp)"
  trap cleanup_stage EXIT
  chmod 755 "$STAGE"
  mkdir -p "$STAGE/home" "$STAGE/tmp" "$STAGE/npm-cache" \
           "$STAGE/cargo-home" "$STAGE/rustup-home" \
           "$STAGE/repo" "$STAGE/rust-tests"
  # Staged copy nobody can read/write: everything the Node suites and
  # replay verifier touch, minus build output and local state.
  tar --exclude='./native/target' --exclude='./.nexus' \
      --exclude='./.git' --exclude='./reports' --exclude='./staged' \
      --exclude='./.npm-cache' --exclude='./nexus-slim.tar.gz' \
      -cf - . | tar -xf - -C "$STAGE/repo" \
    || fail "root staging (repo copy)"
  chown -R 65534:65534 "$STAGE" || fail "root staging (chown)"
  echo "Gate root mode: compile as root, execute as nobody (staged $STAGE)"
  # Keep only PATH entries nobody can traverse.
  NOBODY_PATH=""
  old_ifs="$IFS"; IFS=:
  for entry in $PATH; do
    IFS="$old_ifs"
    if [ -n "$entry" ] && setpriv --reuid=65534 --regid=65534 --clear-groups /usr/bin/test -x "$entry" 2>/dev/null; then
      NOBODY_PATH="${NOBODY_PATH:+$NOBODY_PATH:}$entry"
    fi
    IFS=:
  done
  IFS="$old_ifs"
  [ -n "$NOBODY_PATH" ] || fail "root staging (no nobody-traversable PATH)"
  # Scaffold gates inside the test suite run cargo as the execution
  # user (the Docker gate user has it under /usr/local). If nobody
  # cannot reach this toolchain (rustup under $HOME), stage a copy;
  # root-owned and world-readable, discarded with the stage.
  SYSROOT="$(rustc --print sysroot 2>/dev/null)" \
    || fail "root staging (rustc --print sysroot)"
  if run_nobody "$SYSROOT/bin/cargo" --version >/dev/null 2>&1; then
    TOOLCHAIN_BIN="$SYSROOT/bin"
  else
    echo "Staging toolchain copy for nobody: $SYSROOT"
    cp -a "$SYSROOT" "$STAGE/toolchain" \
      || fail "root staging (toolchain copy)"
    chmod -R a+rX "$STAGE/toolchain" || fail "root staging (toolchain chmod)"
    TOOLCHAIN_BIN="$STAGE/toolchain/bin"
    run_nobody "$TOOLCHAIN_BIN/cargo" --version >/dev/null 2>&1 \
      || fail "root staging (staged cargo not runnable by nobody)"
  fi
fi

stage "chrome check"
bash scripts/check-chrome.sh || fail "chrome check"
if [ "$ROOT_MODE" = "1" ]; then
  # The execution user must see the same Chrome, not just root.
  (cd "$STAGE/repo" && run_nobody bash scripts/check-chrome.sh) \
    || fail "chrome check (nobody)"
fi

stage "rust fmt"
(cd native && cargo fmt --check) || fail "rust fmt"

stage "rust clippy"
(cd native && cargo clippy --all-targets --locked -- -D warnings) || fail "rust clippy"

stage "rust tests"
if [ "$ROOT_MODE" = "0" ]; then
  (cd native && cargo test --locked) || fail "rust tests"
else
  # Compile as root, execute as nobody. Doc-tests have no binary to
  # stage; they run here as root and fail loudly if one ever needs
  # Chrome (today there are none) instead of being silently skipped.
  (cd native && cargo test --locked --doc) || fail "rust doc-tests"
  (cd native && cargo test --locked --no-run --message-format=json) \
      > "$STAGE/cargo-messages.json" || fail "rust tests (compile)"
  python3 - "$STAGE/cargo-messages.json" > "$STAGE/test-binaries.txt" <<'PYEOF' || fail "rust tests (parse executables)"
import json, sys
seen = []
for line in open(sys.argv[1]):
    line = line.strip()
    if not line.startswith("{"):
        continue
    msg = json.loads(line)
    if msg.get("reason") == "compiler-artifact" \
       and msg.get("profile", {}).get("test") \
       and msg.get("executable"):
        if msg["executable"] not in seen:
            seen.append(msg["executable"])
for path in seen:
    print(path)
PYEOF
  count=0
  while IFS= read -r bin; do
    [ -n "$bin" ] || continue
    cp "$bin" "$STAGE/rust-tests/" || fail "rust tests (stage $bin)"
    # Sibling runtime binaries some tests spawn via current_exe's dir.
    for sib in nexus nexus-supervisor; do
      if [ -x "$(dirname "$bin")/../$sib" ]; then
        cp "$(dirname "$bin")/../$sib" "$STAGE/rust-tests/$sib" \
          || fail "rust tests (stage $sib)"
      fi
    done
    count=$((count + 1))
  done < "$STAGE/test-binaries.txt"
  [ "$count" -gt 0 ] || fail "rust tests (no test binaries found)"
  chown -R 65534:65534 "$STAGE/rust-tests" || fail "rust tests (chown)"
  echo "Executing $count rust test binaries as nobody"
  for bin in "$STAGE"/rust-tests/*; do
    case "$(basename "$bin")" in
      nexus|nexus-supervisor) continue ;;
    esac
    echo "--- $(basename "$bin")"
    (cd "$STAGE/repo" && run_nobody "$bin") \
      || fail "rust tests ($(basename "$bin"))"
  done
fi

# Node suites + replay: in-tree for a normal user, staged copy as
# nobody in root mode. Same npm scripts either way.
node_stage() {
  # $1 = stage label, rest = command run in the repo root
  local label="$1"; shift
  stage "$label"
  if [ "$ROOT_MODE" = "0" ]; then
    "$@" || fail "$label"
  else
    (cd "$STAGE/repo" && run_nobody "$@") || fail "$label"
  fi
}

# The replay verifier spawns native/target/release/nexus. Build it
# from current source in the gate instead of assuming a prebuilt (and
# possibly stale) binary: a fresh checkout has none, and a stale one
# would let replay pass against old code.
stage "rust release build"
(cd native && cargo build --release --locked) || fail "rust release build"
if [ "$ROOT_MODE" = "1" ]; then
  # Cargo resolves a relative CARGO_TARGET_DIR from native/, where
  # the build ran, not from the repo root.
  if [ -n "${CARGO_TARGET_DIR:-}" ]; then
    case "$CARGO_TARGET_DIR" in
      /*) RELEASE_DIR="$CARGO_TARGET_DIR/release" ;;
      *) RELEASE_DIR="$(pwd)/native/$CARGO_TARGET_DIR/release" ;;
    esac
  else
    RELEASE_DIR="$(pwd)/native/target/release"
  fi
  mkdir -p "$STAGE/repo/native/target/release"
  for bin in nexus nexus-supervisor; do
    if [ -x "$RELEASE_DIR/$bin" ]; then
      cp "$RELEASE_DIR/$bin" "$STAGE/repo/native/target/release/$bin" \
        || fail "rust release build (stage $bin)"
      chmod 755 "$STAGE/repo/native/target/release/$bin"
    fi
  done
  [ -x "$STAGE/repo/native/target/release/nexus" ] \
    || fail "rust release build (nexus binary missing after build)"
fi

node_stage "node unit" npm run test:unit
node_stage "node e2e" npm run test:e2e
# The host worker refuses ambient browser overrides by design
# (AMBIENT_OVERRIDE_REJECTED), so its suite runs without the image's
# NEXUS_CHROME_PATH; it uses the fixed /opt/google/chrome/chrome path.
node_stage "node worker" env -u NEXUS_CHROME_PATH npm run test:worker

# Replay negative controls.
# Positive: real fixture replay must pass with server ledger 0 -> 1.
# Negatives: pre-filled page (rejected at pre-assert), idle page with
# no-op submit (rejected waiting for the effect), auto-fill cheat
# (rejected by the run-tagged submit count, not final text).
node_stage "replay negative controls" node scripts/gate-replay-verify.mjs

echo
echo "=== GATE: ALL STAGES PASSED ==="
