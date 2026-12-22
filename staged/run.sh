#!/usr/bin/env bash
# staged/run.sh — full local verification of the Nexus staged challenge.
# Builds (if needed), provisions bundles/secrets, runs the oracle in local
# JSONL mode and loopback bridge mode against the fixture server, and
# prints a summary. Exit nonzero if any verdict check failed.
#
# Run it as a normal user with a home directory: the permission waits there for
# the person's signature (docs/HUMAN-APPROVAL.md), once for each of the two
# stores. On a test machine NEXUS_TEST_APPROVER_KEY signs instead.
set -euo pipefail
if [ "$(id -u)" = "0" ]; then
  echo "staged/run.sh: run this as a normal user, not as root" >&2
  exit 1
fi
cd "$(dirname "$0")/.."
REPO="$PWD"
BIN="$REPO/native/target/release/nexus"
TS="$(date +%Y%m%d-%H%M%S)"
START_SECS=$SECONDS

# --- run dir (clean old staged dirs first; /tmp is small) ---
# SHORT paths on purpose: Nexus profile launch deterministically fails
# (Chrome CDP_EOF in ~60ms) when the profile dir path is long
# (75-char profile base fails, 50 works; Unix socket path limits under
# profiles/<name>/h|u). Keep the profile base <= ~50 chars.
find /tmp -maxdepth 1 \( -name 'nexus-staged-*' -o -name 'nxs-*' \) -exec rm -rf {} + 2>/dev/null || true
RUNDIR="/tmp/nxs-$(date +%d%H%M%S)"
NH_LOCAL="$RUNDIR/nl"
NH_BRIDGE="$RUNDIR/nb"
mkdir -p "$RUNDIR/hl" "$RUNDIR/hb" "$NH_LOCAL" "$NH_BRIDGE" "$RUNDIR/al" "$RUNDIR/ab" staged/verdicts
echo "run dir: $RUNDIR"

FIXTURE_PID=""
BRIDGE_PID=""
cleanup() {
  [ -n "$BRIDGE_PID" ] && kill -TERM "$BRIDGE_PID" 2>/dev/null || true
  [ -n "$FIXTURE_PID" ] && kill "$FIXTURE_PID" 2>/dev/null || true
}
trap cleanup EXIT

# --- build + chrome ---
export PATH="$HOME/.cargo/bin:$PATH"
if cargo build --release --locked --manifest-path native/Cargo.toml >"$RUNDIR/build.log" 2>&1; then
  echo "build: ok (cargo build --release --locked)"
else
  if [ -x "$BIN" ]; then
    echo "build: WARNING cargo build failed; using existing binary (see $RUNDIR/build.log)"
    tail -5 "$RUNDIR/build.log" || true
  else
    echo "build: FAILED and no existing binary"; tail -20 "$RUNDIR/build.log"; exit 1
  fi
fi
bash scripts/check-chrome.sh
BIN_SHA="$(sha256sum "$BIN" | cut -d' ' -f1)"
echo "binary: $BIN sha256=$BIN_SHA"

# --- wrappers (root -> setpriv nobody; else direct env wrapper) ---
cp "$BIN" /tmp/nexus-staged-bin
chmod 755 /tmp/nexus-staged-bin
make_wrapper() { # $1=path $2=nexus_home $3=home
  if [ "$(id -u)" = "0" ]; then
    cat >"$1" <<EOF
#!/bin/sh
exec setpriv --reuid=nobody --regid=nogroup --clear-groups env HOME=$3 NEXUS_HOME=$2 /tmp/nexus-staged-bin "\$@"
EOF
  else
    cat >"$1" <<EOF
#!/bin/sh
exec env HOME=$3 NEXUS_HOME=$2 $BIN "\$@"
EOF
  fi
  chmod 755 "$1"
}
WRAP_LOCAL="$RUNDIR/nexus-wrap-local.sh"
WRAP_BRIDGE="$RUNDIR/nexus-wrap-bridge.sh"
make_wrapper "$WRAP_LOCAL" "$NH_LOCAL" "$RUNDIR/hl"
make_wrapper "$WRAP_BRIDGE" "$NH_BRIDGE" "$RUNDIR/hb"
if [ "$(id -u)" = "0" ]; then chown -R nobody:nogroup "$RUNDIR"; fi

json_get() { # $1=key ; JSON on stdin
  node -e 'let d="";process.stdin.on("data",c=>d+=c).on("end",()=>{const v=JSON.parse(d)[process.argv[1]];if(v===undefined)process.exit(3);console.log(v)})' "$1"
}

# --- canary (never echoed) ---
STAGED_CANARY="canary-$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')"
export STAGED_CANARY
export STAGED_PASS="$STAGED_CANARY"
export STAGED_USER="staged-user"
echo "canary: generated (length ${#STAGED_CANARY}, value never printed)"

# --- fixture server ---
STAGED_PORT=0 node staged/fixture-server.mjs >"$RUNDIR/fixture.log" 2>&1 &
FIXTURE_PID=$!
FPORT=""
for _ in $(seq 1 100); do
  FPORT="$(grep -o 'STAGED_FIXTURE_READY port=[0-9]*' "$RUNDIR/fixture.log" 2>/dev/null | cut -d= -f2 || true)"
  [ -n "$FPORT" ] && break
  sleep 0.2
done
[ -n "$FPORT" ] || { echo "fixture failed to start"; cat "$RUNDIR/fixture.log"; exit 1; }
FIXTURE="http://127.0.0.1:$FPORT"
echo "fixture: $FIXTURE (pid $FIXTURE_PID)"

# --- provisioning ---
node staged/make-bundle.mjs >"$RUNDIR/manifest.json"
chmod 644 "$RUNDIR/manifest.json" # nobody-run nexus must read it (root umask may be 0007)
if [ "$(id -u)" = "0" ]; then chown nobody:nogroup "$RUNDIR/manifest.json"; fi
provision() { # $1=wrapper $2=label $3=with-pay-key
  "$1" bundle declare --file "$RUNDIR/manifest.json" >"$RUNDIR/declare-$2.json" \
    || { echo "provision[$2]: bundle declare failed"; cat "$RUNDIR/declare-$2.json"; exit 1; }
  local bid
  bid="$(json_get id <"$RUNDIR/declare-$2.json")" \
    || { echo "provision[$2]: no bundle id in declare output"; cat "$RUNDIR/declare-$2.json"; exit 1; }
  if [ "${#bid}" != "16" ]; then
    echo "provision[$2]: bundle id is not 16-hex (sha256 prefix): $bid"; cat "$RUNDIR/declare-$2.json"; exit 1
  fi
  local ask
  ask="$(node -e 'process.stdout.write(JSON.parse(require("fs").readFileSync(process.argv[1]))?.approval?.humanCommand??"")' "$RUNDIR/declare-$2.json")"
  [ -n "$ask" ] || { echo "provision[$2]: the request was not saved" >&2; exit 1; }
  if [ -n "${NEXUS_TEST_APPROVER_KEY:-}" ]; then
    node scripts/test-approver.mjs sign "${ask##* }"
  else
    echo "provision[$2]: approve this in another terminal within 10 minutes: $ask" >&2
    for _ in $(seq 1 300); do
      "$1" bundle approve --id "$bid" >/dev/null 2>&1 && break
      sleep 2
    done
  fi
  "$1" bundle status --id "$bid" >"$RUNDIR/approve-$2.json" \
    && [ "$(json_get approved <"$RUNDIR/approve-$2.json")" = "true" ] \
    || { echo "provision[$2]: bundle is not approved"; cat "$RUNDIR/approve-$2.json"; exit 1; }
  if [ "$3" = "1" ]; then
    "$1" pay init-key >/dev/null || { echo "provision[$2]: pay init-key failed"; exit 1; }
  fi
  printf %s "$STAGED_CANARY" | "$1" secret put --id staged-login --host 127.0.0.1 >/dev/null \
    || { echo "provision[$2]: secret put staged-login failed"; exit 1; }
  printf %s "dummy-wrong-secret" | "$1" secret put --id staged-wrong --host example.invalid >/dev/null \
    || { echo "provision[$2]: secret put staged-wrong failed"; exit 1; }
  echo "$bid"
}
BID_LOCAL="$(provision "$WRAP_LOCAL" local 1)"
BID_BRIDGE="$(provision "$WRAP_BRIDGE" bridge 0)"
echo "bundle: local=$BID_LOCAL bridge=$BID_BRIDGE"

# --- oracle: local mode ---
VLOCAL="staged/verdicts/verdict-local-$TS.json"
set +e
node staged/oracle.mjs --mode local \
  --fixture "$FIXTURE" \
  --nexus-bin "$WRAP_LOCAL" --bundle "$BID_LOCAL" \
  --artifacts "$RUNDIR/al" \
  --out "$VLOCAL" \
  --secrets-audit "$NH_LOCAL/secrets/audit.jsonl"
RC_LOCAL=$?
set -e
cp "$VLOCAL" staged/verdicts/verdict-local.json
echo "oracle local exit=$RC_LOCAL"

# Let the local Chrome fully drain before the bridge Chrome launches
# (shared-VM memory pressure kills cold launches; bounded wait).
for _ in $(seq 1 50); do
  pgrep -u nobody -f chrome >/dev/null 2>&1 || break
  sleep 0.2
done
sleep 2

# --- bridge phase (own NEXUS_HOME: fresh budget + secrets + profile) ---
BPORT="$(node -e 'const n=require("net");const s=n.createServer();s.listen(0,"127.0.0.1",()=>{console.log(s.address().port);s.close()})')"
TOKEN_FILE="$RUNDIR/bridge-token"
head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' >"$TOKEN_FILE"
chmod 600 "$TOKEN_FILE"
if [ "$(id -u)" = "0" ]; then chown nobody:nogroup "$TOKEN_FILE"; fi
"$WRAP_BRIDGE" bridge --profile staged-test --listen "127.0.0.1:$BPORT" \
  --token-file "$TOKEN_FILE" --bundle "$BID_BRIDGE" >"$RUNDIR/bridge.log" 2>&1 &
BRIDGE_PID=$!
for _ in $(seq 1 150); do
  grep -q "nexus bridge listening" "$RUNDIR/bridge.log" 2>/dev/null && break
  sleep 0.2
done
grep -q "nexus bridge listening" "$RUNDIR/bridge.log" || { echo "bridge failed to start"; cat "$RUNDIR/bridge.log"; exit 1; }
echo "bridge: 127.0.0.1:$BPORT (pid $BRIDGE_PID)"

VBRIDGE="staged/verdicts/verdict-bridge-$TS.json"
# STAGED_DEFER_CANARY=1 simulates the laptop live run: oracle gets only the
# canary length, S3.7 must come back DEFERRED (19 pass / 0 fail / 1 deferred).
CANARY_ARGS=()
if [ "${STAGED_DEFER_CANARY:-}" = "1" ]; then
  CANARY_ARGS=(--canary-length "${#STAGED_CANARY}")
  echo "bridge oracle: deferred-canary mode (length only, S3.7 deferred)"
fi
set +e
if [ "${STAGED_DEFER_CANARY:-}" = "1" ]; then
  env -u STAGED_CANARY node staged/oracle.mjs --mode bridge \
    --fixture "$FIXTURE" \
    --bridge-host 127.0.0.1 --bridge-port "$BPORT" --bridge-token-file "$TOKEN_FILE" \
    --artifacts "$RUNDIR/ab" \
    --out "$VBRIDGE" \
    --secrets-audit "$NH_BRIDGE/secrets/audit.jsonl" \
    --bridge-audit "$NH_BRIDGE/bridge-audit.log" \
    "${CANARY_ARGS[@]}"
else
  node staged/oracle.mjs --mode bridge \
    --fixture "$FIXTURE" \
    --bridge-host 127.0.0.1 --bridge-port "$BPORT" --bridge-token-file "$TOKEN_FILE" \
    --artifacts "$RUNDIR/ab" \
    --out "$VBRIDGE" \
    --secrets-audit "$NH_BRIDGE/secrets/audit.jsonl" \
    --bridge-audit "$NH_BRIDGE/bridge-audit.log"
fi
RC_BRIDGE=$?
set -e
cp "$VBRIDGE" staged/verdicts/verdict-bridge.json
echo "oracle bridge exit=$RC_BRIDGE"

kill -TERM "$BRIDGE_PID" 2>/dev/null || true
wait "$BRIDGE_PID" 2>/dev/null || true
BRIDGE_PID=""
if [ -d "$NH_BRIDGE/profiles/staged-test" ]; then
  echo "bridge profile dir auto-created: $NH_BRIDGE/profiles/staged-test"
else
  echo "WARNING: bridge profile dir missing: $NH_BRIDGE/profiles/staged-test"
fi
kill "$FIXTURE_PID" 2>/dev/null || true
FIXTURE_PID=""

# --- summary ---
echo
echo "================ STAGED SUMMARY ================"
node - "$VLOCAL" "$VBRIDGE" <<'EOF'
const fs = require("fs");
for (const file of process.argv.slice(2)) {
  const v = JSON.parse(fs.readFileSync(file, "utf8"));
  console.log(`\n${file}  mode=${v.mode}  ${v.summary.passed}/${v.summary.total} passed, ${v.summary.failed} failed, ${v.summary.deferred ?? 0} deferred`);
  for (const stage of ["S1", "S2", "S3"]) {
    const cs = v.checks.filter((c) => c.stage === stage);
    const p = cs.filter((c) => c.status === "pass").length;
    const d = cs.filter((c) => c.status === "deferred").length;
    console.log(`  ${stage}: ${p}/${cs.length}${d ? ` (+${d} deferred)` : ""}`);
  }
  for (const c of v.checks) {
    if (c.status === "fail") console.log(`  FAIL ${c.id} ${c.name} — ${c.detail}`);
    if (c.status === "deferred") console.log(`  DEFER ${c.id} ${c.name} — ${c.detail}`);
  }
  const get = (id) => v.checks.find((c) => c.id === id);
  const s12 = get("S1.2");
  if (s12) console.log(`  S1 bytes: full=${s12.numbers.fullBytes} medianDelta=${s12.numbers.medianNonReset} minDelta=${s12.numbers.minNonReset}`);
  const s37 = get("S3.7");
  if (s37) console.log(`  S3.7 canary scan: files=${s37.numbers.filesScanned} bytes=${s37.numbers.bytesScanned} hits=${s37.numbers.hits}`);
}
EOF
echo "duration: $((SECONDS - START_SECS))s  run dir: $RUNDIR"
echo "verdicts: $VLOCAL , $VBRIDGE"
if [ "$RC_LOCAL" != "0" ] || [ "$RC_BRIDGE" != "0" ]; then
  echo "RESULT: FAILED (local=$RC_LOCAL bridge=$RC_BRIDGE)"
  exit 1
fi
echo "RESULT: ALL GREEN"
