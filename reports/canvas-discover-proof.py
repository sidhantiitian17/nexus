import json, subprocess, os, shutil, threading, sys, time
from http.server import BaseHTTPRequestHandler, HTTPServer

# CANVAS-01 live proof (real release binary, real Chrome, nobody).
# Visible canvas discover mein aana chahiye (chart/game/signature pad
# pehle bilkul invisible the), ref se click asal mein hona chahiye,
# fallback label saaf aana chahiye. Tiny tracking / hidden /
# aria-hidden decorative canvas nahi aana chahiye. Discover label
# script/style canary kabhi verbatim nahi dega (button ke andar bhi).

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-canvas-discover"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)

PAGE = """<!doctype html><html><body>
<button id="light">Light Button</button>
<button id="leaky">Safe Label<script>var a="CANARY_BTN_SCRIPT_41";</script><style>.x{content:"CANARY_BTN_STYLE_42"}</style></button>
<div id="status">idle</div>
<canvas id="chart" width="400" height="200" aria-label="Sales Chart"></canvas>
<canvas id="fallback" width="300" height="150">Fallback Summary<script>var b="CANARY_CANVAS_SCRIPT_43";</script><style>.y{content:"CANARY_CANVAS_STYLE_44"}</style></canvas>
<canvas id="titled" width="200" height="100" title="Titled Canvas"></canvas>
<canvas id="spark" width="200" height="6" aria-label="Sparkline"></canvas>
<canvas id="tiny" width="1" height="1" aria-label="Tracker"></canvas>
<canvas id="hidden" width="300" height="150" style="display:none" aria-label="Hidden Canvas"></canvas>
<canvas id="decor" width="300" height="150" aria-hidden="true" aria-label="Decorative"></canvas>
<my-widget id="w"></my-widget>
<iframe id="fr" src="/frame" width="300" height="160"></iframe>
<script>
document.getElementById('chart').onclick = (e) => {
  document.getElementById('status').textContent =
    'canvas-clicked:' + Math.round(e.offsetX) + ',' + Math.round(e.offsetY);
};
const sr = document.getElementById('w').attachShadow({mode:'open'});
sr.innerHTML = '<canvas id="scanvas" width="240" height="120" aria-label="Shadow Canvas"></canvas>';
</script>
</body></html>"""

FRAME = """<!doctype html><html><body>
<canvas id="fcanvas" width="240" height="120" aria-label="Frame Canvas"></canvas>
</body></html>"""


class H(BaseHTTPRequestHandler):
    def do_GET(self):
        body = (FRAME if self.path.startswith("/frame") else PAGE).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass


srv = HTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
port = srv.server_address[1]
url = f"http://127.0.0.1:{port}/"

home = "/tmp/canvas-discover-home"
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
    print(("PASS " if cond else "FAIL ") + name, str(detail)[:240])


r = op(op="navigate", url=url, timeoutMs=30000)
ck("navigate ok", r.get("ok") is True, r)
time.sleep(1.0)

d = op(op="discover", limit=64, timeoutMs=10000)
els = (d.get("result") or {}).get("elements") or []
labels = [e.get("label", "") for e in els]
ids = [e.get("id") for e in els]
blob = json.dumps(d)
ck("discover ok", d.get("ok") is True, d)
ck("light button present", "light" in ids, ids)
ck("chart canvas present+label", "chart" in ids and
   any("Sales Chart" in l for l in labels), list(zip(ids, labels)))
ck("chart tag/role canvas", any(
   e.get("id") == "chart" and e.get("tag") == "canvas"
   and e.get("role") == "canvas" for e in els), els)
ck("fallback canvas label saaf", "fallback" in ids and
   any("Fallback Summary" in l for l in labels), list(zip(ids, labels)))
ck("titled canvas label", "titled" in ids and
   any("Titled Canvas" in l for l in labels), list(zip(ids, labels)))
ck("sparkline canvas present", "spark" in ids, ids)
ck("shadow canvas present", "scanvas" in ids, ids)
ck("frame canvas present", "fcanvas" in ids, ids)
ck("tiny tracker canvas absent", "tiny" not in ids, ids)
ck("hidden canvas absent", "hidden" not in ids, ids)
ck("aria-hidden decorative absent", "decor" not in ids, ids)
ck("no script/style canary in discover", "CANARY_" not in blob, blob[:240])
ck("leaky button label saaf", any(
   e.get("id") == "leaky" and "Safe Label" in e.get("label", "")
   for e in els), list(zip(ids, labels)))


def ref_of(eid):
    for e in els:
        if e.get("id") == eid:
            return e.get("ref")
    return None


def status():
    r = op(op="extract", target="#status", mode="text")
    return ((r.get("result") or {}).get("text") or "").strip()


if ref_of("chart"):
    r = op(op="click", target=ref_of("chart"))
    ck("click chart by ref", r.get("ok") is True, r)
    ck("canvas click effect centre-ish",
       status().startswith("canvas-clicked:"), status())
else:
    ck("click chart by ref", False, "no ref")
    ck("canvas click effect centre-ish", False, "no ref")

d = op(op="discover", limit=64, timeoutMs=10000)
els = (d.get("result") or {}).get("elements") or []
if ref_of("fallback"):
    r = op(op="extract", target=ref_of("fallback"), mode="text")
    txt = ((r.get("result") or {}).get("text") or "")
    ck("extract fallback by ref saaf",
       r.get("ok") is True and "Fallback Summary" in txt
       and "CANARY_" not in txt, r)
    r = op(op="fill", target=ref_of("fallback"), value="nope")
    ck("fill canvas fail-closed", r.get("ok") is not True, r)
else:
    ck("extract fallback by ref saaf", False, "no ref")
    ck("fill canvas fail-closed", False, "no ref")

# observe contract unchanged: top-document light DOM rows only,
# OBSERVE-DEEP-01: canvas rows observe mein bhi (tag 5), drawn
# content phir bhi nahi. 2 button + 7 canvas (tiny/decor bahar,
# hidden canvas visible=0 row ke saath).
r = op(op="observe", force=True)
rows = ((r.get("result") or {}).get("rows")) or []
ck("observe rows deep canvas samet (9, canvas 7)",
   r.get("ok") is True and len(rows) == 9 and
   sum(1 for x in rows if x[0] == 5) == 7 and
   any(x[0] == 5 and x[2] == 0 for x in rows), rows)

p.stdin.close()
p.wait(timeout=30)
srv.shutdown()
passed = sum(1 for _, ok in checks if ok)
print(f"{passed}/{len(checks)}")
sys.exit(0 if passed == len(checks) else 1)
