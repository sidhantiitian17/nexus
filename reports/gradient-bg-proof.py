import hashlib, json, subprocess, os, shutil, threading, time
from http.server import BaseHTTPRequestHandler, HTTPServer

# GRADIENT-BG-01 live proof (real release binary, real Chrome, nobody).
# Gap (COLORSPACE-01 ka honest limit): gradient/image bg unknown
# fail-open tha, isliye solid gradient (white-to-white) par white
# text candidate+extract+label+button+assert+browse mein leak.
# Fix: har layer solid/near-solid gradient ho toh effective bg wahi
# rang; transparent gradient ignore; semi-solid own opaque bg par
# blend; asal multi-colour gradient aur url() image fail-open.
SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-gradient-bg"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())



C = lambda n: f"CANARY_{n}_9137"
GHOSTS = ["SOLID_LINEAR","SOLID_RADIAL","SOLID_CONIC","NEAR_SOLID","REPEATING","ANCESTOR_SOLID","TRANSPARENT_GRAD","SEMI_OVER_BG","MULTI_LAYER","OKLCH_SOLID","CLIP_WHITE_GRAD","LBL_GRAD","BTN_GRAD","DIRECT_GRAD"]
KEEPS = ["VISIBLE_KEEP","REAL_GRADIENT_KEEP","DARK_SOLID_KEEP","GREY_SOLID_KEEP","CLIP_SOLID_KEEP","URL_KEEP","SEMI_ON_DARK_KEEP"]
PAGE = f"""<!doctype html><html><head><title>GradientBg</title></head><body>
<div id="box">
<p>VISIBLE_KEEP</p>
<div style="background:linear-gradient(#ffffff,#ffffff);color:#ffffff">{C('SOLID_LINEAR')}</div>
<div style="background:radial-gradient(circle,#000000,#000000);color:#000000">{C('SOLID_RADIAL')}</div>
<div style="background:conic-gradient(rgb(255,255,255) 0deg,rgb(255,255,255) 360deg);color:#ffffff">{C('SOLID_CONIC')}</div>
<div style="background:linear-gradient(#ffffff,#f8f8f8);color:#ffffff">{C('NEAR_SOLID')}</div>
<div style="background:repeating-linear-gradient(#ffffff 0 10px,#ffffff 10px 20px);color:#ffffff">{C('REPEATING')}</div>
<div style="background:linear-gradient(#ffffff,#ffffff)"><div style="color:#ffffff">{C('ANCESTOR_SOLID')}</div></div>
<div style="background-image:linear-gradient(rgba(255,255,255,0),rgba(255,255,255,0));color:#ffffff">{C('TRANSPARENT_GRAD')}</div>
<div style="background-color:#ffffff;background-image:linear-gradient(rgba(255,255,255,0.5),rgba(255,255,255,0.5));color:#ffffff">{C('SEMI_OVER_BG')}</div>
<div style="background-image:linear-gradient(#ffffff,#ffffff),url('data:image/svg+xml,%3Csvg xmlns=%22http://www.w3.org/2000/svg%22%3E%3Crect width=%22100%25%22 height=%22100%25%22 fill=%22black%22/%3E%3C/svg%3E');color:#ffffff">{C('MULTI_LAYER')}</div>
<div style="background:linear-gradient(oklch(1 0 0),oklch(1 0 0));color:#ffffff">{C('OKLCH_SOLID')}</div>
<div style="background:linear-gradient(#ffffff,#ffffff);-webkit-background-clip:text;background-clip:text;color:transparent;-webkit-text-fill-color:transparent">{C('CLIP_WHITE_GRAD')}</div>
<div style="background:linear-gradient(90deg,#000000,#ffffff);color:#ffffff">REAL_GRADIENT_KEEP</div>
<div style="background:linear-gradient(#000000,#000000);color:#ffffff">DARK_SOLID_KEEP</div>
<div style="background:linear-gradient(#aaaaaa,#aaaaaa);color:#000000">GREY_SOLID_KEEP</div>
<div style="background:linear-gradient(#000000,#000000);-webkit-background-clip:text;background-clip:text;color:transparent;-webkit-text-fill-color:transparent">CLIP_SOLID_KEEP</div>
<div style="background-image:url('data:image/svg+xml,%3Csvg xmlns=%22http://www.w3.org/2000/svg%22%3E%3Crect width=%22100%25%22 height=%22100%25%22 fill=%22black%22/%3E%3C/svg%3E');color:#ffffff">URL_KEEP</div>
<div style="background:#000000"><div style="background-image:linear-gradient(rgba(255,255,255,0.5),rgba(255,255,255,0.5));color:#ffffff">SEMI_ON_DARK_KEEP</div></div>
</div>
<div id="direct-grad" style="background:linear-gradient(#ffffff,#ffffff);color:#ffffff">{C('DIRECT_GRAD')}</div>
<label for="a" style="background:linear-gradient(#ffffff,#ffffff);color:#ffffff">{C('LBL_GRAD')}</label>
<input id="a" name="a" placeholder="Alpha fallback">
<label for="d">Delta visible</label><input id="d" name="d">
<button id="e" type="button">Echo visible <span style="background:linear-gradient(#ffffff,#ffffff);color:#ffffff">{C('BTN_GRAD')}</span></button>
<button id="ghostbtn" type="button" style="background:linear-gradient(#ffffff,#ffffff);color:#ffffff;border:0;padding:14px 44px">{C('CAND_GRAD')}</button>
<div style="background:linear-gradient(#ffffff,#ffffff);display:inline-block"><button id="opbtn" type="button" style="opacity:0.05;color:#000000;background:transparent;border:0;padding:14px 44px">{C('CAND_OPACITY_GRAD')}</button></div>
<button id="shapebtn" type="button" style="background:linear-gradient(#ffffff,#ffffff);color:#ffffff;border:2px solid #000000;padding:14px 44px">ShapeGradKeep</button>
<button id="keepbtn" type="button" style="background:linear-gradient(#000000,#000000);color:#ffffff;border:0;padding:14px 44px">KeepBtnVisible</button>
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
home = "/tmp/gradient-bg-home"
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
        if not line:
            return {"ok": False, "error": {"code": "EOF"}}
        return json.loads(line)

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


def blob(r):
    return json.dumps(r)




s = Session()
r = s.cmd(op="navigate", url=url, timeoutMs=30000)
ck("navigate ok", r.get("ok") is True, blob(r)[:200])
d = s.cmd(op="discover")
els = elements(d)
names = {e.get("id"): (e.get("name") or e.get("label") or "") for e in els}
refs = {e.get("id"): e.get("ref") for e in els}
print("names:", json.dumps(names))
for g in ["LBL_GRAD","BTN_GRAD","CAND_GRAD","CAND_OPACITY_GRAD"]:
    ck(f"discover ghost {g} absent", C(g) not in blob(d))
ck("label fallback", "Alpha fallback" in names.get("a",""), names.get("a",""))
ck("visible label kept", "Delta visible" in names.get("d",""))
ck("button visible kept", "Echo visible" in names.get("e",""))
ck("candidate keepbtn listed", "KeepBtnVisible" in blob(d))
ck("candidate shape-grad listed (naam paint-ghost, khaali)", "shapebtn" in names)
r = s.cmd(op="fill", ref=refs.get("a"), value="x")
ck("fill ok revalidate agree", r.get("ok") is True, blob(r)[:300])
t0=time.time()
x = s.cmd(op="extract", target="#box", mode="text")
print(f"extract box {(time.time()-t0)*1000:.1f}ms")
for g in GHOSTS[:11]:
    ck(f"extract ghost {g} absent", C(g) not in blob(x), blob(x)[:600])
for k in KEEPS:
    ck(f"extract keep {k}", k in blob(x), blob(x)[:600])
x = s.cmd(op="extract", target="#direct-grad", mode="text")
ck("direct extract empty", C("DIRECT_GRAD") not in blob(x), blob(x)[:300])
a = s.cmd(op="assert", target="#box", equals="nope")
for g in GHOSTS[:11]:
    ck(f"assert ghost {g} absent", C(g) not in blob(a), blob(a)[:600])
ck("assert keep present", "VISIBLE_KEEP" in blob(a))
d = s.cmd(op="discover", browse=True)
for g in ["LBL_GRAD","BTN_GRAD"]:
    ck(f"browse ghost {g} absent", C(g) not in blob(d), blob(d)[:600])
ck("browse visible kept", "Delta visible" in blob(d))
s.close()
passed = sum(1 for _, ok in checks if ok)
print(f"{passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
