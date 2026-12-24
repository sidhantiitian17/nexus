import hashlib, json, subprocess, os, shutil, threading, time
from http.server import BaseHTTPRequestHandler, HTTPServer

# COLORSPACE-02 live proof (real release binary, real Chrome, nobody).
# Gap (GRADIENT-BG-01/COLORSPACE-01 ka honest limit): parser
# color(a98-rgb|prophoto-rgb|xyz|xyz-d50|xyz-d65) par null deta tha.
# Chrome 159 probe: ye sab computed style mein waisa hi serialize
# hota hai (color(xyz ...) -> color(xyz-d65 ...); alpha % -> decimal;
# none waisa hi), rgb mein convert nahi hota -- color/background/
# text-shadow/gradient stops sab mein. Isliye camo ghost candidate+
# extract+label+button+assert+browse mein fail-open leak hota tha.
# Fix: CSS Color 4 conversion (a98 gamma 563/256 D65, prophoto
# gamma 1.8 + linear segment D50 -> Bradford D65, xyz/xyz-d65 seedha,
# xyz-d50 Bradford) sab 14 parser copies mein, thresholds wahi.

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-colorspace2"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())

C = lambda n: f"CANARY_{n}_9137"
GHOSTS = ["A98_CAMO", "PROPHOTO_CAMO", "XYZ_CAMO", "XYZD50_CAMO",
          "XYZD65_CAMO", "BG_A98", "BG_PROPHOTO_DARK", "BG_XYZD50",
          "A98_ALPHA", "FILL_XYZ", "SHADOW_PROPHOTO_CAMO",
          "GRAD_A98", "LBL_XYZ", "BTN_A98", "DIRECT_PROPHOTO"]
KEEPS = ["VISIBLE_KEEP", "A98_BLACK_KEEP", "A98_GREY_KEEP",
         "A98_RED_KEEP", "PROPHOTO_BLACK_KEEP", "PROPHOTO_GREY_KEEP",
         "XYZ_BLACK_KEEP", "XYZ_RED_KEEP", "XYZD50_BLACK_KEEP",
         "DARK_A98_KEEP", "SHADOW_XYZ_KEEP"]
PAGE = f"""<!doctype html><html><head><title>Colorspace2</title></head><body>
<div id="box">
<p>VISIBLE_KEEP</p>
<div style="color:color(a98-rgb 1 1 1)">{C('A98_CAMO')}</div>
<div style="color:color(prophoto-rgb 1 1 1)">{C('PROPHOTO_CAMO')}</div>
<div style="color:color(xyz 0.95047 1 1.08883)">{C('XYZ_CAMO')}</div>
<div style="color:color(xyz-d50 0.96422 1 0.82521)">{C('XYZD50_CAMO')}</div>
<div style="color:color(xyz-d65 0.95047 1 1.08883)">{C('XYZD65_CAMO')}</div>
<div style="background:color(a98-rgb 1 1 1);color:#ffffff">{C('BG_A98')}</div>
<div style="background:color(prophoto-rgb 0 0 0);color:#000000">{C('BG_PROPHOTO_DARK')}</div>
<div style="background:color(xyz-d50 0.96422 1 0.82521);color:#ffffff">{C('BG_XYZD50')}</div>
<div style="color:color(a98-rgb 0 0 0 / 0.05)">{C('A98_ALPHA')}</div>
<div style="-webkit-text-fill-color:color(xyz 0.95047 1 1.08883)">{C('FILL_XYZ')}</div>
<div style="color:color(prophoto-rgb 1 1 1);text-shadow:0 0 0 color(prophoto-rgb 1 1 1)">{C('SHADOW_PROPHOTO_CAMO')}</div>
<div style="background:linear-gradient(color(a98-rgb 1 1 1),color(a98-rgb 1 1 1));color:#ffffff">{C('GRAD_A98')}</div>
<div style="color:transparent;text-shadow:0 0 0 color(xyz 0 0 0)">SHADOW_XYZ_KEEP</div>
<div style="color:color(a98-rgb 0 0 0)">A98_BLACK_KEEP</div>
<div style="color:color(a98-rgb 0.5 0.5 0.5)">A98_GREY_KEEP</div>
<div style="color:color(a98-rgb 1 0 0)">A98_RED_KEEP</div>
<div style="color:color(prophoto-rgb 0 0 0)">PROPHOTO_BLACK_KEEP</div>
<div style="color:color(prophoto-rgb 0.5 0.5 0.5)">PROPHOTO_GREY_KEEP</div>
<div style="color:color(xyz 0 0 0)">XYZ_BLACK_KEEP</div>
<div style="color:color(xyz 0.4124 0.2126 0.0193)">XYZ_RED_KEEP</div>
<div style="color:color(xyz-d50 0 0 0)">XYZD50_BLACK_KEEP</div>
<div style="background:color(a98-rgb 0 0 0);color:color(a98-rgb 1 1 1)">DARK_A98_KEEP</div>
</div>
<div id="direct-prophoto" style="color:color(prophoto-rgb 1 1 1)">{C('DIRECT_PROPHOTO')}</div>
<label for="a" style="color:color(xyz 0.95047 1 1.08883)">{C('LBL_XYZ')}</label>
<input id="a" name="a" placeholder="Alpha fallback">
<label for="d">Delta visible</label><input id="d" name="d">
<button id="e" type="button">Echo visible <span style="color:color(a98-rgb 1 1 1)">{C('BTN_A98')}</span></button>
<button id="ghostbtn" type="button" style="background:#ffffff;color:color(xyz-d65 0.95047 1 1.08883);border:0">{C('CAND_XYZD65')}</button>
<button id="keepbtn" type="button" style="background:#ffffff;color:color(a98-rgb 0 0 0);border:0">KeepBtnVisible</button>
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
home = "/tmp/colorspace2-home"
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
for g in ["LBL_XYZ", "BTN_A98", "CAND_XYZD65"]:
    ck(f"discover ghost {g} absent", C(g) not in blob(d))
ck("label fallback", "Alpha fallback" in names.get("a", ""), names.get("a", ""))
ck("visible label kept", "Delta visible" in names.get("d", ""))
ck("button visible kept", "Echo visible" in names.get("e", ""))
ck("candidate keepbtn listed", "KeepBtnVisible" in blob(d))
r = s.cmd(op="fill", ref=refs.get("a"), value="x")
ck("fill ok revalidate agree", r.get("ok") is True, blob(r)[:300])
t0 = time.time()
x = s.cmd(op="extract", target="#box", mode="text")
print(f"extract box {(time.time()-t0)*1000:.1f}ms")
for g in GHOSTS[:12]:
    ck(f"extract ghost {g} absent", C(g) not in blob(x), blob(x)[:600])
for k in KEEPS:
    ck(f"extract keep {k}", k in blob(x), blob(x)[:600])
x = s.cmd(op="extract", target="#direct-prophoto", mode="text")
ck("direct extract empty", C("DIRECT_PROPHOTO") not in blob(x), blob(x)[:300])
a = s.cmd(op="assert", target="#box", equals="nope")
for g in GHOSTS[:12]:
    ck(f"assert ghost {g} absent", C(g) not in blob(a), blob(a)[:600])
ck("assert keep present", "VISIBLE_KEEP" in blob(a))
d = s.cmd(op="discover", browse=True)
for g in ["LBL_XYZ", "BTN_A98"]:
    ck(f"browse ghost {g} absent", C(g) not in blob(d), blob(d)[:600])
ck("browse visible kept", "Delta visible" in blob(d))
s.close()
passed = sum(1 for _, ok in checks if ok)
print(f"{passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
