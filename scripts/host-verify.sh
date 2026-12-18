#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

LOG_DIR="$ROOT_DIR/.nexus/runtime/logs"
mkdir -p "$LOG_DIR"

EXPECTED_SHA256="caf2402baabe79f185aba513e19e5fa308c1e28eddd074a8f3a766476d8dd87f"
RELEASE_TARBALL="$ROOT_DIR/.nexus/runtime/release/nexus-host.tar.gz"
CHROME_BIN="/usr/bin/google-chrome"
CHROME_TIMEOUT_SEC="${CHROME_TIMEOUT_SEC:-30}"

CHROME_TMP=""
cleanup() {
  if [[ -n "$CHROME_TMP" && -d "$CHROME_TMP" ]]; then
    rm -rf -- "$CHROME_TMP"
  fi
}
trap cleanup EXIT INT TERM

PREFLIGHT_LOG="$LOG_DIR/host-preflight.log"
: > "$PREFLIGHT_LOG"

log_preflight() {
  printf '%s\n' "$*" | tee -a "$PREFLIGHT_LOG"
}

read_proc_status_field() {
  local field="$1"
  local val
  val="$(awk -F':[[:space:]]*' -v key="$field" '$1 == key { print $2; exit }' /proc/self/status 2>/dev/null || true)"
  printf '%s' "${val:-unknown}"
}

uid_val="$(id -u)"
no_new_privs="$(read_proc_status_field "NoNewPrivs")"
seccomp_val="$(read_proc_status_field "Seccomp")"

if command -v sudo >/dev/null 2>&1 && sudo -n true >/dev/null 2>&1; then
  sudo_avail="yes"
else
  sudo_avail="no"
fi

cargo_path="$(command -v cargo 2>/dev/null || printf 'missing')"
rustc_path="$(command -v rustc 2>/dev/null || printf 'missing')"
node_path="$(command -v node 2>/dev/null || printf 'missing')"

log_preflight "=== host-verify preflight ==="
log_preflight "uid=$uid_val"
log_preflight "seccomp=$seccomp_val NoNewPrivs=$no_new_privs"
log_preflight "sudo_nopasswd=$sudo_avail"
log_preflight "cargo=$cargo_path"
log_preflight "rustc=$rustc_path"
log_preflight "node=$node_path"

sha_status="FAIL"
if [[ -f "$RELEASE_TARBALL" ]]; then
  actual_sha256="$(sha256sum "$RELEASE_TARBALL" | awk '{print $1}')"
  if [[ "$actual_sha256" == "$EXPECTED_SHA256" ]]; then
    sha_status="PASS"
    log_preflight "sha256=PASS ($actual_sha256)"
  else
    log_preflight "sha256=FAIL expected=$EXPECTED_SHA256 actual=$actual_sha256"
  fi
else
  log_preflight "sha256=FAIL missing=$RELEASE_TARBALL"
fi

if [[ "$sha_status" != "PASS" ]]; then
  printf 'STATUS sha256: FAIL (%s)\n' "$PREFLIGHT_LOG" >&2
  exit 1
fi

CHROME_DOM_LOG="$LOG_DIR/host-chrome-dom.html"
CHROME_ERR_LOG="$LOG_DIR/host-chrome.log"
: > "$CHROME_DOM_LOG"
: > "$CHROME_ERR_LOG"

chrome_status="FAIL"
if [[ ! -x "$CHROME_BIN" ]]; then
  printf 'missing or non-executable: %s\n' "$CHROME_BIN" > "$CHROME_ERR_LOG"
  printf 'STATUS chrome_headless: FAIL (%s)\n' "$CHROME_ERR_LOG" >&2
  exit 1
fi

CHROME_TMP="$(mktemp -d "${TMPDIR:-/tmp}/nexus-chrome-verify.XXXXXX")"
mkdir -p \
  "$CHROME_TMP/home" \
  "$CHROME_TMP/xdg-config" \
  "$CHROME_TMP/xdg-cache" \
  "$CHROME_TMP/xdg-data" \
  "$CHROME_TMP/xdg-runtime" \
  "$CHROME_TMP/tmp" \
  "$CHROME_TMP/user-data"
chmod 700 "$CHROME_TMP/xdg-runtime"

set +e
timeout --kill-after=5s "${CHROME_TIMEOUT_SEC}s" \
  env -i \
    PATH="/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin" \
    LANG="${LANG:-C.UTF-8}" \
    HOME="$CHROME_TMP/home" \
    XDG_CONFIG_HOME="$CHROME_TMP/xdg-config" \
    XDG_CACHE_HOME="$CHROME_TMP/xdg-cache" \
    XDG_DATA_HOME="$CHROME_TMP/xdg-data" \
    XDG_RUNTIME_DIR="$CHROME_TMP/xdg-runtime" \
    TMPDIR="$CHROME_TMP/tmp" \
    "$CHROME_BIN" \
      --headless \
      --dump-dom \
      --user-data-dir="$CHROME_TMP/user-data" \
      about:blank \
      >"$CHROME_DOM_LOG" 2>"$CHROME_ERR_LOG"
chrome_rc=$?
set -e

if [[ "$chrome_rc" -eq 0 ]] && grep -qiE '<html|<!doctype html>' "$CHROME_DOM_LOG" && grep -qi '</html>' "$CHROME_DOM_LOG"; then
  chrome_status="PASS"
fi

if [[ "$chrome_status" != "PASS" ]]; then
  printf 'STATUS chrome_headless: FAIL rc=%d (%s, %s)\n' "$chrome_rc" "$CHROME_DOM_LOG" "$CHROME_ERR_LOG" >&2
  exit 1
fi

# Local-only execution for tests and benchmarks.
unset NEXUS_CDP_URL NEXUS_CHROME_PATH

declare -a STEP_NAMES=()
declare -a STEP_STATUSES=()
declare -a STEP_RCS=()
declare -a STEP_LOGS=()
overall_rc=0

run_step() {
  local name="$1"
  local log_file="$2"
  shift 2

  local rc=0
  set +e
  "$@" >"$log_file" 2>&1
  rc=$?
  set -e

  STEP_NAMES+=("$name")
  STEP_RCS+=("$rc")
  STEP_LOGS+=("$log_file")
  if [[ "$rc" -eq 0 ]]; then
    STEP_STATUSES+=("PASS")
  else
    STEP_STATUSES+=("FAIL")
    overall_rc=1
  fi
}

run_step "test:e2e"        "$LOG_DIR/host-test-e2e.log"        npm run test:e2e
run_step "test:unit"       "$LOG_DIR/host-test-unit.log"       npm run test:unit
run_step "test:worker"     "$LOG_DIR/host-test-worker.log"     npm run test:worker
run_step "bench:benchmark" "$LOG_DIR/host-bench-benchmark.log" node bench/benchmark.js
run_step "bench:stages"    "$LOG_DIR/host-bench-stages.log"    node bench/stages.js

SUMMARY_LOG="$LOG_DIR/host-summary.log"
{
  printf '=== host-verify summary ===\n'
  printf 'sha256: %s (%s)\n' "$sha_status" "$PREFLIGHT_LOG"
  printf 'chrome_headless: %s (%s)\n' "$chrome_status" "$CHROME_DOM_LOG"
  for i in "${!STEP_NAMES[@]}"; do
    printf '%s: %s rc=%s (%s)\n' \
      "${STEP_NAMES[$i]}" \
      "${STEP_STATUSES[$i]}" \
      "${STEP_RCS[$i]}" \
      "${STEP_LOGS[$i]}"
  done
} | tee "$SUMMARY_LOG"

exit "$overall_rc"
