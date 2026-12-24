import hashlib, json, subprocess, os, shutil, threading, time
from http.server import BaseHTTPRequestHandler, HTTPServer

# SEMI-GRADIENT-01 live proof (real release binary, real Chrome,
# nobody). COLOR-MIX probe pehle: Chrome 159 color-mix() aur
# relative colour (rgb/oklch/hsl/lab/hwb/color from ...) ko
# computed style mein pehle-se-parsed form mein serialize karta
# hai -- color(srgb ...), oklch(... none), lab(...),
# color(display-p3 ...), hsl(none ...), hwb(none ...) -- color/
# background/text-shadow/gradient stops sab mein. Isliye wahan
# leak nahi; pivot GRADIENT-BG-01/COLORSPACE-02 ke honest limit
# par: semi-solid gradient + transparent backgroundColor +
# opaque ancestor composite nahi hota tha, effectiveBg semi
# layer par null (fail-open) deta tha aur composite-rang camo
# text candidate+extract+label+button+assert+browse mein leak
# hota tha. Fix: semi layers (gradient ya bgColor) ancestor
# chain par composite, thresholds wahi; unknown layer
# (multi-colour/url) tab fail-open tha; GHOST-GRADIENT-IMAGE-01
# ke baad solid data-SVG layer bhi composite hota hai, isliye
# semi-white over black-SVG ab ghost hai (SEMI_URL).
SRC = os.environ.get(
    "NEXUS_BIN",
    os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus"))
BIN = "/tmp/nexus-semi-gradient"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())


C = lambda n: f"CANARY_{n}_9137"
GHOSTS = ["SEMI_WHITE_BLACK", "SEMI_BLACK_WHITE", "SEMI_ANCESTOR",
          "SEMI_TWO_LAYER", "SEMI_RADIAL", "SEMI_CONIC",
          "SEMI_OKLCH", "SEMI_REPEATING", "SEMI_MULTI_LAYER",
          "SEMI_BGCOLOR", "SEMI_SHADOW_CAMO", "SEMI_FILL", "SEMI_URL",
          "LBL_SEMI", "BTN_SEMI", "DIRECT_SEMI"]
KEEPS = ["VISIBLE_KEEP", "SEMI_ON_DARK_KEEP", "SEMI_GREY_KEEP",
         "DARK_SEMI_KEEP", "REAL_GRADIENT_KEEP",
         "SHADOW_SEMI_KEEP", "SEMI_RED_KEEP"]
W95 = "linear-gradient(rgba(255,255,255,0.95),rgba(255,255,255,0.95))"
PAGE = f"""<!doctype html><html><head><title>SemiGradient</title></head><body>
<div id="box">
<p>VISIBLE_KEEP</p>
<div style="background:#000000"><div style="background-image:{W95};color:#ffffff">{C('SEMI_WHITE_BLACK')}</div></div>
<div style="background:#ffffff"><div style="background-image:linear-gradient(rgba(0,0,0,0.95),rgba(0,0,0,0.95));color:#000000">{C('SEMI_BLACK_WHITE')}</div></div>
<div style="background:#000000"><div style="background-image:{W95}"><div style="color:#ffffff">{C('SEMI_ANCESTOR')}</div></div></div>
<div style="background:#000000"><div style="background-image:linear-gradient(rgba(255,255,255,0.8),rgba(255,255,255,0.8))"><div style="background-image:linear-gradient(rgba(255,255,255,0.8),rgba(255,255,255,0.8));color:#ffffff">{C('SEMI_TWO_LAYER')}</div></div></div>
<div style="background:#000000"><div style="background-image:radial-gradient(circle,rgba(255,255,255,0.95),rgba(255,255,255,0.95));color:#ffffff">{C('SEMI_RADIAL')}</div></div>
<div style="background:#000000"><div style="background-image:conic-gradient(rgba(255,255,255,0.95) 0deg,rgba(255,255,255,0.95) 360deg);color:#ffffff">{C('SEMI_CONIC')}</div></div>
<div style="background:#000000"><div style="background-image:linear-gradient(oklch(1 0 0 / 0.95),oklch(1 0 0 / 0.95));color:#ffffff">{C('SEMI_OKLCH')}</div></div>
<div style="background:#000000"><div style="background-image:repeating-linear-gradient(rgba(255,255,255,0.95) 0 10px,rgba(255,255,255,0.95) 10px 20px);color:#ffffff">{C('SEMI_REPEATING')}</div></div>
<div style="background:#000000"><div style="background-image:linear-gradient(rgba(255,255,255,0.8),rgba(255,255,255,0.8)),linear-gradient(rgba(255,255,255,0.8),rgba(255,255,255,0.8));color:#ffffff">{C('SEMI_MULTI_LAYER')}</div></div>
<div style="background:#000000"><div style="background-color:rgba(255,255,255,0.95);color:#ffffff">{C('SEMI_BGCOLOR')}</div></div>
<div style="background:#000000"><div style="background-image:{W95};color:#ffffff;text-shadow:0 0 0 #ffffff">{C('SEMI_SHADOW_CAMO')}</div></div>
<div style="background:#000000"><div style="background-image:{W95};-webkit-text-fill-color:#ffffff">{C('SEMI_FILL')}</div></div>
<div style="background:#000000"><div style="background-image:linear-gradient(rgba(255,255,255,0.5),rgba(255,255,255,0.5));color:#ffffff">SEMI_ON_DARK_KEEP</div></div>
<div style="background:#ffffff"><div style="background-image:linear-gradient(rgba(0,0,0,0.5),rgba(0,0,0,0.5));color:#000000">SEMI_GREY_KEEP</div></div>
<div style="background:#ffffff"><div style="background-image:linear-gradient(rgba(0,0,0,0.95),rgba(0,0,0,0.95));color:#ffffff">DARK_SEMI_KEEP</div></div>
<div style="background:#000000"><div style="background-image:linear-gradient(rgba(255,255,255,0.95),rgba(0,0,0,0.95));color:#ffffff">REAL_GRADIENT_KEEP</div></div>
<div style="background:#000000"><div style="background-image:{W95},url('data:image/svg+xml,%3Csvg xmlns=%22http://www.w3.org/2000/svg%22%3E%3Crect width=%22100%25%22 height=%22100%25%22 fill=%22black%22/%3E%3C/svg%3E');color:#ffffff">{C('SEMI_URL')}</div></div>
<div style="background:#000000"><div style="background-image:{W95};color:transparent;text-shadow:0 0 0 #000000">SHADOW_SEMI_KEEP</div></div>
<div style="background:#000000"><div style="background-image:linear-gradient(rgba(255,0,0,0.95),rgba(255,0,0,0.95));color:#ffffff">SEMI_RED_KEEP</div></div>
</div>
<div style="background:#000000"><div id="direct-semi" style="background-image:{W95};color:#ffffff">{C('DIRECT_SEMI')}</div></div>
<div style="background:#f2f2f2"><label for="a" style="background-image:{W95};color:#ffffff">{C('LBL_SEMI')}</label></div>
<input id="a" name="a" placeholder="Alpha fallback">
<label for="d">Delta visible</label><input id="d" name="d">
<div style="background:#f2f2f2"><button id="e" type="button">Echo visible <span style="background-image:{W95};color:#ffffff">{C('BTN_SEMI')}</span></button></div>
<div style="background:#f2f2f2"><button id="ghostbtn" type="button" style="background-image:{W95};color:#ffffff;border:0;padding:14px 44px">{C('CAND_SEMI')}</button></div>
<div style="background:#000000"><button id="shapebtn" type="button" style="background-image:{W95};color:#ffffff;border:2px solid #000000;padding:14px 44px">ShapeSemiKeep</button></div>
<div style="background:#ffffff"><button id="keepbtn" type="button" style="background-image:linear-gradient(rgba(0,0,0,0.95),rgba(0,0,0,0.95));color:#ffffff;border:0;padding:14px 44px">KeepBtnVisible</button></div>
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
home = "/tmp/semi-gradient-home"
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
for g in ["LBL_SEMI", "BTN_SEMI", "CAND_SEMI"]:
    ck(f"discover ghost {g} absent", C(g) not in blob(d))
ck("label fallback", "Alpha fallback" in names.get("a", ""), names.get("a", ""))
ck("visible label kept", "Delta visible" in names.get("d", ""))
ck("button visible kept", "Echo visible" in names.get("e", ""))
ck("candidate keepbtn listed", "KeepBtnVisible" in blob(d))
ck("candidate shapebtn listed", "shapebtn" in names, json.dumps(names))
r = s.cmd(op="fill", ref=refs.get("a"), value="x")
ck("fill ok revalidate agree", r.get("ok") is True, blob(r)[:300])
t0 = time.time()
x = s.cmd(op="extract", target="#box", mode="text")
print(f"extract box {(time.time()-t0)*1000:.1f}ms")
for g in GHOSTS[:12]:
    ck(f"extract ghost {g} absent", C(g) not in blob(x), blob(x)[:600])
for k in KEEPS:
    ck(f"extract keep {k}", k in blob(x), blob(x)[:600])
x = s.cmd(op="extract", target="#direct-semi", mode="text")
ck("direct extract empty", C("DIRECT_SEMI") not in blob(x), blob(x)[:300])
a = s.cmd(op="assert", target="#box", equals="nope")
for g in GHOSTS[:12]:
    ck(f"assert ghost {g} absent", C(g) not in blob(a), blob(a)[:600])
ck("assert keep present", "VISIBLE_KEEP" in blob(a))
d = s.cmd(op="discover", browse=True)
for g in ["LBL_SEMI", "BTN_SEMI"]:
    ck(f"browse ghost {g} absent", C(g) not in blob(d), blob(d)[:600])
ck("browse visible kept", "Delta visible" in blob(d))
s.close()
passed = sum(1 for _, ok in checks if ok)
print(f"{passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
