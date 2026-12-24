import hashlib, json, subprocess, os, shutil, threading, time
from http.server import BaseHTTPRequestHandler, HTTPServer

# OBSERVE-DEEP-01 live proof (real release binary, real Chrome, nobody).
# observe state-diff rows sirf top-document light DOM ke the: open
# shadow / same-origin iframe / canvas controls badalte the par
# revision "unchanged" bolta tha, agent ko bhaari discover/extract
# lena padta tha. Rows ab deep hain (discover wali walk), phir bhi
# sirf numeric: text/naam/value/URL kabhi nahi. Closed shadow aur
# cross-origin iframe kabhi nahi. Hidden frame / opacity-0 host ke
# andar ka control visible=0, aria-hidden host ka flag=1.

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-observe-deep"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())

PAGE = """<!doctype html><html><body>
<button id="mutate">Mutate Deep</button>
<canvas id="chart" width="200" height="100"></canvas>
<canvas id="tiny" width="1" height="1"></canvas>
<canvas id="deco" width="200" height="100" aria-hidden="true"></canvas>
<div id="w"></div>
<div id="ow" style="opacity:0"></div>
<div id="aw" aria-hidden="true"></div>
<div id="cw"></div>
<iframe id="fr" src="/frame" width="300" height="100"></iframe>
<iframe id="hfr" src="/hiddenframe" width="300" height="100"
        style="display:none"></iframe>
<iframe id="xfr" width="300" height="80"></iframe>
<script>
const sr = document.getElementById('w').attachShadow({mode:'open'});
sr.innerHTML = '<button id="sbtn">CANARY_SHADOW_TEXT_11</button>' +
  '<input id="scheck" type="checkbox" aria-label="Shadow Check">' +
  '<canvas id="scanvas" width="120" height="60"></canvas>';
const osr = document.getElementById('ow').attachShadow({mode:'open'});
osr.innerHTML = '<button id="obtn">Opacity Button</button>';
const asr = document.getElementById('aw').attachShadow({mode:'open'});
asr.innerHTML = '<button id="abtn">Aria Button</button>';
const csr = document.getElementById('cw').attachShadow({mode:'closed'});
csr.innerHTML = '<button id="cbtn">Closed Button</button>';
const x = new URLSearchParams(location.search).get('x');
if (x) document.getElementById('xfr').src = x;
document.getElementById('mutate').onclick = () => {
  sr.getElementById('scheck').checked = true;
  const b = document.createElement('button');
  b.textContent = 'Added Shadow';
  sr.appendChild(b);
  document.getElementById('fr').contentDocument
    .getElementById('fbtn').disabled = true;
  document.getElementById('chart').style.display = 'none';
};
</script>
</body></html>"""

FRAME = """<!doctype html><html><body>
<button id="fbtn">CANARY_FRAME_TEXT_12</button>
<input id="fcheck" type="checkbox" checked aria-label="Frame Check">
</body></html>"""

HIDDEN = """<!doctype html><html><body>
<button id="hbtn">Hidden Frame Button</button>
</body></html>"""


class H(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path.startswith("/hiddenframe"):
            body = HIDDEN.encode()
        elif self.path.startswith("/frame"):
            body = FRAME.encode()
        else:
            body = PAGE.encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass


srv = HTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
srv2 = HTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=srv2.serve_forever, daemon=True).start()
port = srv.server_address[1]
xurl = f"http://127.0.0.1:{srv2.server_address[1]}/frame"
url = f"http://127.0.0.1:{port}/?x={xurl}"
home = "/tmp/observe-deep-home"
shutil.rmtree(home, ignore_errors=True)
os.makedirs(home)
os.chmod(home, 0o777)
env = dict(os.environ, HOME=home, NEXUS_HOME=home + "/.nexus")
p = subprocess.Popen(
    ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups",
     BIN, "--jsonl"],
    stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env)
seq = 0


def op(**kw):
    global seq
    seq += 1
    kw["id"] = str(seq)
    p.stdin.write(json.dumps(kw) + "\n")
    p.stdin.flush()
    line = p.stdout.readline()
    return json.loads(line) if line.strip() else {}


checks = []


def ck(name, cond, detail=""):
    checks.append((name, bool(cond)))
    print(("PASS " if cond else "FAIL ") + name, str(detail)[:260])


def rows_of(r):
    return r.get("rows") or r.get("result", {}).get("rows") or []


def field(r, k):
    return r.get(k, r.get("result", {}).get(k))


r = op(op="navigate", url=url, timeoutMs=30000)
ck("navigate ok", r.get("ok") is True, r)
time.sleep(1.0)  # iframe load settle
disc = op(op="discover", limit=64)
els = disc.get("elements") or disc.get("result", {}).get("elements") or []
refs = {e.get("id"): e.get("ref") for e in els}
print("discover ids:", sorted(k for k in refs if k))

o1 = op(op="observe", force=True)
rows = rows_of(o1)
print("rows1:", rows)
# mutate, chart, sbtn, scheck, scanvas, obtn, abtn, fbtn, fcheck, hbtn
ck("deep row count 10 (closed/cross/tiny/deco bahar)", len(rows) == 10, rows)
ck("tag codes discover-order [2,5,2,1,5,2,2,2,1,2]",
   [x[0] for x in rows] == [2, 5, 2, 1, 5, 2, 2, 2, 1, 2], rows)
ck("canvas rows visible", len(rows) > 4 and rows[1][2] == 1 and rows[4][2] == 1, rows)
ck("opacity-0 host shadow button visible=0",
   len(rows) > 5 and rows[5][2] == 0, rows)
ck("aria-hidden host shadow button flag=1 visible=1",
   len(rows) > 6 and rows[6][6] == 1 and rows[6][2] == 1, rows)
ck("frame checkbox checked=1", len(rows) > 8 and rows[8][4] == 1, rows)
ck("hidden iframe button present visible=0",
   len(rows) > 9 and rows[9][2] == 0, rows)
ck("truncated false", field(o1, "truncated") is False, o1)
blob = json.dumps(o1)
ck("observe numeric-only, canary text nahi",
   "CANARY" not in blob and all(
       all(isinstance(v, int) for v in row) for row in rows), blob[:200])
rev1 = field(o1, "revision")
o_same = op(op="observe", since=rev1)
ck("since same revision unchanged", field(o_same, "unchanged") is True, o_same)

r = op(op="click", target=refs.get("mutate"))
ck("mutate click ok", r.get("ok") is True, r)
o2 = op(op="observe", since=rev1)
rows2 = rows_of(o2)
print("rows2:", rows2)
ck("deep mutation par unchanged=false", field(o2, "unchanged") is False, o2)
ck("added shadow button row (11)", len(rows2) == 11, rows2)
ck("shadow checkbox checked=1 ab", len(rows2) > 3 and rows2[3][4] == 1, rows2)
ck("chart canvas visible=0 ab", len(rows2) > 1 and rows2[1][2] == 0, rows2)
ck("frame button disabled=1 ab",
   any(x[0] == 2 and x[3] == 1 for x in rows2), rows2)
rev2 = field(o2, "revision")
o_same2 = op(op="observe", since=rev2)
ck("since new revision unchanged", field(o_same2, "unchanged") is True, o_same2)

# shadow checkbox click: focus + checked toggle row mein dikhe
disc2 = op(op="discover", limit=64)
els2 = disc2.get("elements") or disc2.get("result", {}).get("elements") or []
sref = next((e.get("ref") for e in els2 if e.get("id") == "scheck"), None)
r = op(op="click", target=sref)
ck("shadow checkbox click ok", r.get("ok") is True, r)
o3 = op(op="observe", force=True)
rows3 = rows_of(o3)
print("rows3:", rows3)
ck("shadow checkbox focused=1 checked=0",
   len(rows3) > 3 and rows3[3][7] == 1 and rows3[3][4] == 0, rows3)

# latency: warm observe force x20
times = []
for _ in range(20):
    t0 = time.perf_counter()
    op(op="observe", force=True)
    times.append((time.perf_counter() - t0) * 1000)
times.sort()
print(f"observe force ms p50={times[10]:.2f} p95={times[18]:.2f} "
      f"rows_bytes={len(json.dumps(rows3))}")

op(op="exit")
p.wait(timeout=30)
passed = sum(1 for _, ok in checks if ok)
print(f"TOTAL {passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
