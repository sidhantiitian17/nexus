import hashlib, json, os, shutil, subprocess, threading
from http.server import BaseHTTPRequestHandler, HTTPServer

# GHOST-GRADIENT-IMAGE-01 live proof: real release binary + real
# Chrome, nobody. Multi-colour gradient / solid data-SVG /
# image-set / tile / full-cover patch camo candidate+extract+
# label+assert+browse mein leak hota tha; range ke har kone par
# ghost ho tabhi hide, readable gradient/image/patch keeps.
SRC = os.environ.get(
    "NEXUS_BIN",
    os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus"))
BIN = "/tmp/nexus-gradient-image"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())

C = lambda n: f"CANARY_{n}_7319"
GHOSTS = ["MULTI_LINEAR", "MULTI_RADIAL", "MULTI_CONIC",
          "MULTI_REPEAT", "MULTI_ANCESTOR", "SEMI_MULTI",
          "SEMI_CANVAS", "TILE", "PATCH_COVER", "URL_SOLID",
          "IMAGE_SET", "COLOR_MIX", "CLIP_MULTI"]
KEEPS = ["VISIBLE_KEEP", "REAL_GRADIENT_KEEP", "READABLE_EDGE_KEEP", "READABLE_AVG_KEEP",
         "URL_DARK_KEEP", "URL_MIX_KEEP", "PATCH_SMALL_KEEP",
         "CLIP_DARK_KEEP"]
SVG_W = ("url('data:image/svg+xml,%3Csvg xmlns=%22http://www.w3.org/2000/svg%22%3E"
         "%3Crect width=%22100%25%22 height=%22100%25%22 fill=%22white%22/%3E%3C/svg%3E')")
SVG_B = ("url('data:image/svg+xml,%3Csvg xmlns=%22http://www.w3.org/2000/svg%22%3E"
         "%3Crect width=%22100%25%22 height=%22100%25%22 fill=%22black%22/%3E%3C/svg%3E')")
SVG_M = ("url('data:image/svg+xml,%3Csvg xmlns=%22http://www.w3.org/2000/svg%22%3E"
         "%3Crect width=%2250%25%22 height=%22100%25%22 fill=%22white%22/%3E"
         "%3Crect x=%2250%25%22 width=%2250%25%22 height=%22100%25%22 fill=%22black%22/%3E%3C/svg%3E')")
PAGE = f"""<!doctype html><html><head><title>GradientImage</title></head><body>
<div id="box">
<p>VISIBLE_KEEP</p>
<div style="background:linear-gradient(90deg,#ffffff,#e8e8e8);color:#ffffff">{C('MULTI_LINEAR')}</div>
<div style="background:radial-gradient(circle,#ff6666,#ff3333);color:#ff4444">{C('MULTI_RADIAL')}</div>
<div style="background:conic-gradient(#ffffff 0deg,#e8e8e8 180deg,#ffffff 360deg);color:#ffffff">{C('MULTI_CONIC')}</div>
<div style="background:repeating-linear-gradient(90deg,#ffffff 0 10px,#e8e8e8 10px 20px);color:#ffffff">{C('MULTI_REPEAT')}</div>
<div style="background:linear-gradient(90deg,#ffffff,#e8e8e8)"><div style="color:#ffffff">{C('MULTI_ANCESTOR')}</div></div>
<div style="background:#000000"><div style="background-image:linear-gradient(rgba(255,255,255,0.98),rgba(240,240,240,0.98));color:#ffffff">{C('SEMI_MULTI')}</div></div>
<div style="background-image:linear-gradient(rgba(255,255,255,0.95),rgba(240,240,240,0.95));color:#ffffff">{C('SEMI_CANVAS')}</div>
<div style="background-image:linear-gradient(90deg,#ffffff,#e8e8e8);background-size:12px 12px;color:#ffffff">{C('TILE')}</div>
<div style="width:320px;height:42px;background-image:linear-gradient(90deg,#ffffff,#e8e8e8);background-size:320px 42px;background-repeat:no-repeat;color:#ffffff">{C('PATCH_COVER')}</div>
<div style="background-image:{SVG_W};color:#ffffff">{C('URL_SOLID')}</div>
<div style="background-image:image-set({SVG_W} 1x);color:#ffffff">{C('IMAGE_SET')}</div>
<div style="background:linear-gradient(90deg,#ffffff,color-mix(in srgb,#ffffff 80%,#cccccc));color:#ffffff">{C('COLOR_MIX')}</div>
<div style="background:linear-gradient(90deg,#ffffff,#e8e8e8);-webkit-background-clip:text;background-clip:text;color:transparent;-webkit-text-fill-color:transparent">{C('CLIP_MULTI')}</div>
<div style="background:linear-gradient(90deg,#000000,#ffffff);color:#ffffff">REAL_GRADIENT_KEEP</div>
<div style="background:linear-gradient(90deg,#ffffff,#bbbbbb);color:#ffffff">READABLE_EDGE_KEEP</div>
<div style="background:linear-gradient(90deg,#ffffff,#d0d0d0);color:#ffffff">READABLE_AVG_KEEP</div>
<div style="background-image:{SVG_B};color:#ffffff">URL_DARK_KEEP</div>
<div style="background-image:{SVG_M};color:#ffffff">URL_MIX_KEEP</div>
<div style="background:#000000"><div style="width:320px;background-image:linear-gradient(90deg,#ffffff,#e8e8e8);background-size:24px 24px;background-repeat:no-repeat;color:#ffffff">PATCH_SMALL_KEEP</div></div>
<div style="background:linear-gradient(90deg,#000000,#333333);-webkit-background-clip:text;background-clip:text;color:transparent;-webkit-text-fill-color:transparent">CLIP_DARK_KEEP</div>
</div>
<label for="a" style="background:linear-gradient(90deg,#ffffff,#e8e8e8);color:#ffffff">{C('LBL_MULTI')}</label>
<input id="a" name="a" placeholder="Alpha fallback">
<label for="d">Delta visible</label><input id="d" name="d">
<button id="ghostbtn" type="button" style="background:linear-gradient(90deg,#ffffff,#e8e8e8);color:#ffffff;border:0;padding:14px 44px">{C('CAND_MULTI')}</button>
<button id="shapebtn" type="button" style="background:linear-gradient(90deg,#ffffff,#e8e8e8);color:#ffffff;border:2px solid #000000;padding:14px 44px">ShapeBtnVisible</button>
<button id="keepbtn" type="button" style="background:linear-gradient(90deg,#000000,#222222);color:#ffffff;border:0;padding:14px 44px">KeepBtnVisible</button>
</body></html>"""


class H(BaseHTTPRequestHandler):
    def do_GET(self):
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
url = f"http://127.0.0.1:{srv.server_address[1]}/"
home = "/tmp/gradient-image-home"
shutil.rmtree(home, ignore_errors=True)
os.makedirs(home)
os.chmod(home, 0o777)
env = dict(os.environ, HOME=home, NEXUS_HOME=home + "/.nexus")


class Session:
    def __init__(self):
        self.p = subprocess.Popen(
            ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups",
             BIN, "--jsonl"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            text=True, env=env)
        self.n = 0

    def cmd(self, **kw):
        self.n += 1
        kw["id"] = f"c{self.n}"
        self.p.stdin.write(json.dumps(kw) + "\n")
        self.p.stdin.flush()
        line = self.p.stdout.readline()
        return json.loads(line) if line else {"ok": False}

    def close(self):
        try:
            self.p.stdin.close()
            self.p.wait(timeout=30)
        except Exception:
            self.p.kill()


def elements(disc):
    def find(o):
        if isinstance(o, list) and o and isinstance(o[0], dict) and "ref" in o[0]:
            return o
        if isinstance(o, dict):
            for v in o.values():
                r = find(v)
                if r:
                    return r
        return []
    return find(disc)


checks = []
def ck(name, cond, detail=""):
    checks.append((name, bool(cond)))
    print(("PASS" if cond else "FAIL"), name, detail if not cond else "")

blob = lambda r: json.dumps(r)

s = Session()
r = s.cmd(op="navigate", url=url, timeoutMs=30000)
ck("navigate ok", r.get("ok") is True, blob(r)[:200])
d = s.cmd(op="discover")
els = elements(d)
names = {e.get("id"): (e.get("name") or e.get("label") or "") for e in els}
refs = {e.get("id"): e.get("ref") for e in els}
print("names:", json.dumps(names))
for g in ["LBL_MULTI", "CAND_MULTI"]:
    ck(f"discover ghost {g} absent", C(g) not in blob(d))
ck("label fallback", "Alpha fallback" in names.get("a", ""), names.get("a", ""))
ck("visible label kept", "Delta visible" in names.get("d", ""))
ck("candidate keepbtn listed", "KeepBtnVisible" in blob(d))
ck("candidate shape listed", "shapebtn" in names)
r = s.cmd(op="fill", ref=refs.get("a"), value="x")
ck("fill ok revalidate agree", r.get("ok") is True, blob(r)[:300])
x = s.cmd(op="extract", target="#box", mode="text")
for g in GHOSTS:
    ck(f"extract ghost {g} absent", C(g) not in blob(x), blob(x)[:600])
for k in KEEPS:
    ck(f"extract keep {k}", k in blob(x), blob(x)[:600])
a = s.cmd(op="assert", target="#box", equals="nope")
for g in GHOSTS:
    ck(f"assert ghost {g} absent", C(g) not in blob(a), blob(a)[:600])
ck("assert keep present", "VISIBLE_KEEP" in blob(a))
d = s.cmd(op="discover", browse=True)
ck("browse ghost label absent", C("LBL_MULTI") not in blob(d), blob(d)[:600])
ck("browse visible kept", "Delta visible" in blob(d))
s.close()
passed = sum(1 for _, ok in checks if ok)
print(f"{passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
