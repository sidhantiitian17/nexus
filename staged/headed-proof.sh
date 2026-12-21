#!/usr/bin/env bash
# Headed-bridge live proof (VM, Xvfb): proves `nexus bridge --headed`
# launches a VISIBLE-mode Chrome (--start-maximized, no --headless)
# that a remote peer can drive through the normal bridge protocol,
# and that the same bridge WITHOUT --headed launches --headless=new
# (control: the flag really switches launch mode).
#
# Method: Xvfb :99 + bridge as `nobody` (privdrop refuses
# profile/headed as root) + loopback fixture page + Node TCP client
# (auth -> navigate -> discover). While the session is live, scan
# /proc/*/cmdline for the Chrome main process and assert its flags.
# Prints PASS/FAIL lines with numbers; exits nonzero on any failure.
set -uo pipefail
cd "$(dirname "$0")/.."
ROOT="$PWD"

PASS=0; FAIL=0
ok()   { PASS=$((PASS+1)); echo "PASS: $1"; }
bad()  { FAIL=$((FAIL+1)); echo "FAIL: $1"; }
info() { echo "INFO: $1"; }

# Short workdir: Chrome's singleton socket lives under the profile
# home dir and unix socket paths cap at ~107 chars — a long workdir
# makes Chrome FATAL "Socket path too long" (measured).
WORK="$(mktemp -d /tmp/nxhp.XXXXXX)"
XVFB_PID=""; HTTP_PID=""; BRIDGE_PID=""; CLIENT_PID=""
cleanup() {
  [ -n "$CLIENT_PID" ] && kill "$CLIENT_PID" 2>/dev/null
  [ -n "$BRIDGE_PID" ] && kill -TERM "$BRIDGE_PID" 2>/dev/null
  sleep 1
  [ -n "$BRIDGE_PID" ] && kill -KILL "$BRIDGE_PID" 2>/dev/null
  [ -n "$HTTP_PID" ] && kill "$HTTP_PID" 2>/dev/null
  [ -n "$XVFB_PID" ] && kill "$XVFB_PID" 2>/dev/null
  # Kill any Chrome left under our workdir user-data-dir.
  for p in /proc/[0-9]*/cmdline; do
    if cat "$p" 2>/dev/null | tr '\0' ' ' | grep -q "$WORK"; then
      kill -KILL "$(basename "$(dirname "$p")")" 2>/dev/null
    fi
  done
  info "workdir kept for inspection: $WORK"
}
trap cleanup EXIT

free_port() {
  python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1]); s.close()'
}

# --- binary copy runnable by nobody -------------------------------------
BIN_SRC="$ROOT/native/target/release/nexus"
if [ ! -x "$BIN_SRC" ]; then
  info "release binary missing; building"
  export PATH="$HOME/.cargo/bin:$PATH"
  cargo build --release --locked --manifest-path native/Cargo.toml || { bad "release build"; echo "RESULT: $PASS passed, $FAIL failed"; exit 1; }
fi
BIN="$WORK/nexus"
cp "$BIN_SRC" "$BIN" && chmod 755 "$BIN"
ok "release binary copied to $BIN ($(stat -c%s "$BIN") bytes)"

# --- Xvfb ---------------------------------------------------------------
rm -f /tmp/.X99-lock
Xvfb :99 -screen 0 1280x800x24 -ac >"$WORK/xvfb.log" 2>&1 &
XVFB_PID=$!
sleep 2
if kill -0 "$XVFB_PID" 2>/dev/null; then ok "Xvfb :99 running (pid $XVFB_PID)"; else bad "Xvfb failed to start"; cat "$WORK/xvfb.log"; fi

# --- fixture HTTP page (one button) -------------------------------------
HTTP_PORT="$(free_port)"
cat > "$WORK/fixture.mjs" <<'EOF'
import http from "node:http";
const port = Number(process.argv[2]);
const page = `<!doctype html><html><head><title>Headed Proof</title></head>
<body><h1>Headed Proof Fixture</h1><button id="go">Go</button>
<input id="name" aria-label="Name"></body></html>`;
http.createServer((req, res) => { res.writeHead(200, {"content-type":"text/html"}); res.end(page); })
  .listen(port, "127.0.0.1", () => console.log("fixture listening " + port));
EOF
node "$WORK/fixture.mjs" "$HTTP_PORT" >"$WORK/http.log" 2>&1 &
HTTP_PID=$!
sleep 1
if curl -s "http://127.0.0.1:$HTTP_PORT/" | grep -q "Headed Proof"; then
  ok "fixture page serving on 127.0.0.1:$HTTP_PORT"
else
  bad "fixture page not serving"; cat "$WORK/http.log"
fi

# --- Node bridge client ---------------------------------------------------
# auth -> navigate -> discover -> write READY -> wait for SCAN_DONE -> bridge-close
cat > "$WORK/client.mjs" <<'EOF'
import net from "node:net";
import fs from "node:fs";
const [port, token, url, readyFile, scanDoneFile] = process.argv.slice(2);
const lines = [];
let buf = "";
const sock = net.connect(Number(port), "127.0.0.1");
const waiters = [];
function nextLine(timeoutMs) {
  return new Promise((resolve, reject) => {
    if (lines.length) return resolve(lines.shift());
    const t = setTimeout(() => reject(new Error("timeout waiting for bridge line")), timeoutMs);
    waiters.push((l) => { clearTimeout(t); resolve(l); });
  });
}
sock.on("data", (d) => {
  buf += d.toString();
  let i;
  while ((i = buf.indexOf("\n")) >= 0) {
    const line = buf.slice(0, i); buf = buf.slice(i + 1);
    if (!line.trim()) continue;
    if (waiters.length) waiters.shift()(line); else lines.push(line);
  }
});
sock.on("error", (e) => { console.log("CLIENT_ERROR " + e.message); process.exit(2); });
function send(obj) { sock.write(JSON.stringify(obj) + "\n"); }
async function rpc(obj, timeoutMs = 90000) {
  send(obj);
  const raw = await nextLine(timeoutMs);
  console.log("RESP " + raw.slice(0, 400));
  return JSON.parse(raw);
}
try {
  const auth = await rpc({ auth: token }, 15000);
  console.log(auth.ok === true ? "AUTH_OK" : "AUTH_FAIL");
  const nav = await rpc({ id: "1", op: "navigate", url });
  console.log(nav.ok === true ? "NAVIGATE_OK" : "NAVIGATE_FAIL " + JSON.stringify(nav.error || {}));
  const disc = await rpc({ id: "2", op: "discover" });
  const count = disc?.result?.count ?? -1;
  console.log(disc.ok === true ? `DISCOVER_OK count=${count}` : "DISCOVER_FAIL " + JSON.stringify(disc.error || {}));
  fs.writeFileSync(readyFile, "ready");
  const deadline = Date.now() + 120000;
  while (!fs.existsSync(scanDoneFile) && Date.now() < deadline) {
    await new Promise((r) => setTimeout(r, 250));
  }
  const close = await rpc({ op: "bridge-close" }, 15000);
  console.log(close.ok === true ? "CLOSE_OK" : "CLOSE_FAIL");
  sock.end();
  process.exit(0);
} catch (e) {
  console.log("CLIENT_FAIL " + e.message);
  process.exit(1);
}
EOF

# --- one bridge run -------------------------------------------------------
run_case() {
  local label="$1"; shift          # headed | headless
  local extra=("$@")               # e.g. --headed
  local short="n"; [ "$label" = "headed" ] && short="h"
  local casedir="$WORK/$short"
  mkdir -p "$casedir"
  local token
  token="$(head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n')"
  printf '%s\n' "$token" > "$casedir/token"
  chmod 600 "$casedir/token"
  chown -R nobody:nogroup "$casedir" 2>/dev/null || chown -R nobody "$casedir"
  chmod 755 "$WORK" "$casedir"
  local port; port="$(free_port)"
  info "case=$label bridge port=$port extra=${extra[*]:-none}"

  setpriv --reuid=nobody --regid=nogroup --clear-groups \
    env HOME="$casedir" NEXUS_HOME="$casedir/.nexus" DISPLAY=:99 \
        PATH=/usr/bin:/bin \
    "$BIN" bridge --profile staged-test "${extra[@]}" \
      --listen "127.0.0.1:$port" --token-file "$casedir/token" \
      >"$casedir/bridge.log" 2>&1 &
  BRIDGE_PID=$!

  local waited=0
  while ! grep -q "listening" "$casedir/bridge.log" 2>/dev/null; do
    sleep 0.5; waited=$((waited+1))
    if [ "$waited" -gt 60 ]; then break; fi
    kill -0 "$BRIDGE_PID" 2>/dev/null || break
  done
  if grep -q "listening" "$casedir/bridge.log"; then
    ok "$label: bridge listening ($(grep listening "$casedir/bridge.log" | head -1))"
  else
    bad "$label: bridge did not start"; cat "$casedir/bridge.log"
    BRIDGE_PID=""; return
  fi
  if [ "$label" = "headed" ]; then
    grep -q "headed: true" "$casedir/bridge.log" && ok "headed: log says headed: true" || bad "headed: log missing 'headed: true'"
  else
    grep -q "headed: false" "$casedir/bridge.log" && ok "headless: log says headed: false" || bad "headless: log missing 'headed: false'"
  fi

  node "$WORK/client.mjs" "$port" "$token" "http://127.0.0.1:$HTTP_PORT/" \
    "$casedir/READY" "$casedir/SCAN_DONE" >"$casedir/client.log" 2>&1 &
  CLIENT_PID=$!

  waited=0
  while [ ! -f "$casedir/READY" ]; do
    sleep 0.5; waited=$((waited+1))
    if [ "$waited" -gt 240 ]; then break; fi
    kill -0 "$CLIENT_PID" 2>/dev/null || break
  done
  cat "$casedir/client.log"
  grep -q "AUTH_OK" "$casedir/client.log" && ok "$label: auth ok" || bad "$label: auth failed"
  grep -q "NAVIGATE_OK" "$casedir/client.log" && ok "$label: navigate ok" || bad "$label: navigate failed"
  if grep -q "DISCOVER_OK" "$casedir/client.log"; then
    ok "$label: discover ok ($(grep DISCOVER_OK "$casedir/client.log"))"
  else
    bad "$label: discover failed"
  fi

  # Scan /proc for the Chrome MAIN process of THIS case (user-data-dir
  # lives under the case NEXUS_HOME). Renderer/zygote children also
  # carry --remote-debugging-pipe but not the launch-mode flags, so
  # exclude any cmdline with --type=.
  local chrome_cmd="" p cmd
  for p in /proc/[0-9]*/cmdline; do
    cmd="$(cat "$p" 2>/dev/null | tr '\0' ' ')"
    case "$cmd" in *--type=*) continue ;; esac
    case "$cmd" in *remote-debugging-pipe*) ;; *) continue ;; esac
    case "$cmd" in *"$casedir"*) chrome_cmd="$cmd"; break ;; esac
  done
  if [ -n "$chrome_cmd" ]; then
    ok "$label: Chrome process found"
    info "$label chrome cmdline: $chrome_cmd"
    if [ "$label" = "headed" ]; then
      case "$chrome_cmd" in *--start-maximized*) ok "headed: cmdline has --start-maximized";; *) bad "headed: cmdline missing --start-maximized";; esac
      case "$chrome_cmd" in *--headless*) bad "headed: cmdline must NOT contain --headless";; *) ok "headed: cmdline has no --headless";; esac
    else
      case "$chrome_cmd" in *--headless=new*) ok "headless control: cmdline has --headless=new";; *) bad "headless control: cmdline missing --headless=new";; esac
      case "$chrome_cmd" in *--start-maximized*) bad "headless control: cmdline must NOT contain --start-maximized";; *) ok "headless control: no --start-maximized";; esac
    fi
  else
    bad "$label: Chrome process not found in /proc scan"
    info "all chrome-like processes:"; for p in /proc/[0-9]*/cmdline; do cat "$p" 2>/dev/null | tr '\0' ' ' | grep -i chrome; done | cut -c1-200 | head -5
  fi

  touch "$casedir/SCAN_DONE"
  wait "$CLIENT_PID" 2>/dev/null; local cexit=$?
  CLIENT_PID=""
  grep -q "CLOSE_OK" "$casedir/client.log" && ok "$label: bridge-close ok (client exit $cexit)" || bad "$label: bridge-close failed (client exit $cexit)"
  tail -n 3 "$casedir/client.log"

  kill -TERM "$BRIDGE_PID" 2>/dev/null
  waited=0
  while kill -0 "$BRIDGE_PID" 2>/dev/null; do sleep 0.5; waited=$((waited+1)); [ "$waited" -gt 40 ] && break; done
  if kill -0 "$BRIDGE_PID" 2>/dev/null; then
    kill -KILL "$BRIDGE_PID" 2>/dev/null; bad "$label: bridge needed SIGKILL"
  else
    ok "$label: bridge stopped on SIGTERM"
  fi
  BRIDGE_PID=""
  info "$label bridge.log:"; cat "$casedir/bridge.log"
  info "$label audit log:"; cat "$casedir/.nexus/bridge-audit.log" 2>/dev/null || echo "(no audit log)"
}

run_case headed --headed
run_case headless

echo "RESULT: $PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
