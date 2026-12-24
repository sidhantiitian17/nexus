import json, subprocess, os, shutil, threading, sys, time
from http.server import BaseHTTPRequestHandler, HTTPServer

# DISCOVER-DEEP-01 live proof (real release binary, real Chrome, nobody).
# Open shadow DOM (nested samet) aur same-origin iframe ke controls
# discover mein aane chahiye aur unke refs se click/fill asal mein
# hona chahiye. Closed shadow aur cross-origin iframe ke andar ka
# content kabhi nahi dikhna chahiye. Light DOM pehle jaisa.

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-shadow-discover"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)

PAGE = """<!doctype html><html><body>
<button id="light">Light Button</button>
<div id="status">idle</div>
<my-widget id="w"></my-widget>
<closed-widget id="cw"></closed-widget>
<iframe id="fr" src="/frame" width="300" height="120"></iframe>
<iframe id="xfr" width="300" height="80"></iframe>
<script>
const sr = document.getElementById('w').attachShadow({mode:'open'});
sr.innerHTML = '<label for="sname">Shadow Name</label>' +
  '<input id="sname" type="text">' +
  '<button id="sbtn">Shadow Button</button>' +
  '<inner-widget id="iw"></inner-widget>' +
  '<a id="slink" href="/frame">Shadow Link</a>';
const isr = sr.getElementById('iw').attachShadow({mode:'open'});
isr.innerHTML = '<button id="ibtn">Nested Shadow Button</button>';
sr.getElementById('sbtn').onclick = () => {
  document.getElementById('status').textContent =
    'shadow:' + sr.getElementById('sname').value;
};
isr.getElementById('ibtn').onclick = () => {
  document.getElementById('status').textContent = 'nested-clicked';
};
const x = new URLSearchParams(location.search).get('x');
if (x) document.getElementById('xfr').src = x;
const csr = document.getElementById('cw').attachShadow({mode:'closed'});
csr.innerHTML = '<button id="cbtn">Closed Secret Button</button>';
</script>
</body></html>"""

FRAME = """<!doctype html><html><body>
<button id="fbtn">Frame Button</button>
<input id="fname" type="text" aria-label="Frame Name">
<script>
document.getElementById('fbtn').onclick = () => {
  parent.document.getElementById('status').textContent =
    'frame:' + document.getElementById('fname').value;
};
</script>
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

home = "/tmp/shadow-discover-home"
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
    print(("PASS " if cond else "FAIL ") + name, str(detail)[:220])


# cross-origin iframe: dusra port = dusra origin
srv2 = HTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=srv2.serve_forever, daemon=True).start()
xurl = f"http://127.0.0.1:{srv2.server_address[1]}/frame"

r = op(op="navigate", url=url, timeoutMs=30000)
ck("navigate ok", r.get("ok") is True, r)
# cross-origin iframe src set karo (page script se, taaki URL maloom ho)
r = op(op="navigate", url=url + "?x=" + xurl, timeoutMs=30000)
ck("navigate2 ok", r.get("ok") is True, r)
time.sleep(1.5)  # iframe load settle

d = op(op="discover", limit=64, timeoutMs=10000)
els = (d.get("result") or {}).get("elements") or []
labels = [e.get("label", "") for e in els]
ids = [e.get("id") for e in els]
ck("discover ok", d.get("ok") is True, d)
ck("light button present", "light" in ids, ids)
ck("shadow button present", "sbtn" in ids, ids)
ck("shadow input present+label", "sname" in ids and
   any("Shadow Name" in l for l in labels), list(zip(ids, labels)))
ck("nested shadow button present", "ibtn" in ids, ids)
ck("shadow link present", "slink" in ids, ids)
ck("frame button present", "fbtn" in ids, ids)
ck("frame input present", "fname" in ids, ids)
ck("cross-origin frame absent (fbtn ek hi)", ids.count("fbtn") == 1, ids)
ck("closed shadow absent", "cbtn" not in ids and
   not any("Closed Secret" in l for l in labels), ids)


def ref_of(eid):
    for e in els:
        if e.get("id") == eid:
            return e.get("ref")
    return None


def status():
    r = op(op="extract", target="#status", mode="text")
    return ((r.get("result") or {}).get("text") or "").strip()


if ref_of("sname") and ref_of("sbtn"):
    r = op(op="fill", target=ref_of("sname"), value="Asha")
    ck("fill shadow input by ref", r.get("ok") is True, r)
    r = op(op="click", target=ref_of("sbtn"))
    ck("click shadow button by ref", r.get("ok") is True, r)
    ck("shadow click effect", status() == "shadow:Asha", status())
else:
    ck("fill shadow input by ref", False, "no ref")
    ck("click shadow button by ref", False, "no ref")
    ck("shadow click effect", False, "no ref")

d = op(op="discover", limit=64, timeoutMs=10000)
els = (d.get("result") or {}).get("elements") or []
if ref_of("ibtn"):
    r = op(op="click", target=ref_of("ibtn"))
    ck("click nested shadow by ref", r.get("ok") is True, r)
    ck("nested click effect", status() == "nested-clicked", status())
else:
    ck("click nested shadow by ref", False, "no ref")
    ck("nested click effect", False, "no ref")

d = op(op="discover", limit=64, timeoutMs=10000)
els = (d.get("result") or {}).get("elements") or []
if ref_of("fname") and ref_of("fbtn"):
    r = op(op="fill", target=ref_of("fname"), value="FrameVal")
    ck("fill frame input by ref", r.get("ok") is True, r)
    r = op(op="click", target=ref_of("fbtn"))
    ck("click frame button by ref", r.get("ok") is True, r)
    ck("frame click effect", status() == "frame:FrameVal", status())
else:
    ck("fill frame input by ref", False, "no ref")
    ck("click frame button by ref", False, "no ref")
    ck("frame click effect", False, "no ref")

# light DOM regression
d = op(op="discover", limit=64, timeoutMs=10000)
els = (d.get("result") or {}).get("elements") or []
ck("light still present after deep", ref_of("light") is not None,
   [e.get("id") for e in els])

p.stdin.close()
p.wait(timeout=30)
srv.shutdown()
srv2.shutdown()
passed = sum(1 for _, ok in checks if ok)
print(f"{passed}/{len(checks)}")
sys.exit(0 if passed == len(checks) else 1)
