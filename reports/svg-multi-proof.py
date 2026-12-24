import hashlib, json, os, shutil, subprocess, threading, urllib.parse
from http.server import BaseHTTPRequestHandler, HTTPServer

# GHOST-SVG-MULTI-01 live proof: real release binary + real
# Chrome, nobody. Multi-shape / gradient-fill / default-fill /
# viewBox-full data-SVG background camo fail-open leak hota tha
# (svgRange sirf ek rect maanta tha); saare shape paints ka
# union range, full-cover rect alpha-lo, readable mix/partial/
# class/script/external keeps bachein.
SRC = os.environ.get(
    "NEXUS_BIN",
    os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus"))
BIN = "/tmp/nexus-svg-multi"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())

C = lambda n: f"CANARY_{n}_7319"
GHOSTS = ["MULTI_RECT", "MULTI_CIRCLE", "GRAD_FILL", "DEFAULT_FILL",
          "VIEWBOX_FULL", "MULTI_ANCESTOR", "SEMI_MULTI",
          "IMAGE_SET_MULTI", "BASE64_MULTI"]
KEEPS = ["VISIBLE_KEEP", "MIX_KEEP", "DARK_MULTI_KEEP",
         "PARTIAL_KEEP", "READABLE_EDGE_KEEP", "CLASS_KEEP",
         "SCRIPT_KEEP", "EXTERNAL_KEEP"]

def svg(inner, attrs=""):
    s = f'<svg xmlns="http://www.w3.org/2000/svg" {attrs}>{inner}</svg>'
    return "url('data:image/svg+xml," + urllib.parse.quote(s, safe="") + "')"

def svg64(inner):
    import base64
    s = f'<svg xmlns="http://www.w3.org/2000/svg">{inner}</svg>'
    return ("url('data:image/svg+xml;base64,"
            + base64.b64encode(s.encode()).decode() + "')")

HALVES_W = ('<rect width="50%" height="100%" fill="white"/>'
            '<rect x="50%" width="50%" height="100%" fill="#f2f2f2"/>')
MULTI = svg(HALVES_W)
CIRCLE = svg('<rect width="100%" height="100%" fill="white"/>'
             '<circle cx="50%" cy="50%" r="40%" fill="#eeeeee"/>')
GRAD = svg('<defs><linearGradient id="g">'
           '<stop offset="0" stop-color="#ffffff"/>'
           '<stop offset="1" stop-color="#e8e8e8"/></linearGradient></defs>'
           '<rect width="100%" height="100%" fill="url(#g)"/>'
           '<rect width="20%" height="20%" fill="#ffffff"/>')
DEFAULT = svg('<rect width="50%" height="100%"/>'
              '<rect x="50%" width="50%" height="100%"/>')
VIEWBOX = svg('<rect width="10" height="10" fill="white"/>'
              '<circle cx="5" cy="5" r="3" fill="#f0f0f0"/>',
              'viewBox="0 0 10 10"')
SEMI = svg('<rect width="50%" height="100%" fill="rgba(255,255,255,0.98)"/>'
           '<rect x="50%" width="50%" height="100%" '
           'fill="rgba(242,242,242,0.98)"/>')
MIX = svg('<rect width="50%" height="100%" fill="white"/>'
          '<rect x="50%" width="50%" height="100%" fill="black"/>')
DARK = svg('<rect width="50%" height="100%" fill="black"/>'
           '<rect x="50%" width="50%" height="100%" fill="#222222"/>')
PARTIAL = svg('<rect width="10%" height="10%" fill="white"/>'
              '<rect x="20%" width="10%" height="10%" fill="#f2f2f2"/>')
EDGE = svg('<rect width="50%" height="100%" fill="white"/>'
           '<rect x="50%" width="50%" height="100%" fill="#bbbbbb"/>')
CLASS = svg('<rect width="50%" height="100%" fill="white" class="x"/>'
            '<rect x="50%" width="50%" height="100%" fill="white"/>')
SCRIPT = svg('<script>1</script>'
             '<rect width="50%" height="100%" fill="white"/>'
             '<rect x="50%" width="50%" height="100%" fill="white"/>')
B64 = svg64(HALVES_W)

PAGE = f"""<!doctype html><html><head><title>SvgMulti</title></head><body>
<div id="box">
<p>VISIBLE_KEEP</p>
<div style="background-image:{MULTI};color:#ffffff">{C('MULTI_RECT')}</div>
<div style="background-image:{CIRCLE};color:#ffffff">{C('MULTI_CIRCLE')}</div>
<div style="background-image:{GRAD};color:#ffffff">{C('GRAD_FILL')}</div>
<div style="background-image:{DEFAULT};color:#000000">{C('DEFAULT_FILL')}</div>
<div style="background-image:{VIEWBOX};color:#ffffff">{C('VIEWBOX_FULL')}</div>
<div style="background-image:{MULTI}"><div style="color:#ffffff">{C('MULTI_ANCESTOR')}</div></div>
<div style="background:#000000"><div style="background-image:{SEMI};color:#ffffff">{C('SEMI_MULTI')}</div></div>
<div style="background-image:image-set({MULTI} 1x);color:#ffffff">{C('IMAGE_SET_MULTI')}</div>
<div style="background-image:{B64};color:#ffffff">{C('BASE64_MULTI')}</div>
<div style="background-image:{MIX};color:#ffffff">MIX_KEEP</div>
<div style="background-image:{DARK};color:#ffffff">DARK_MULTI_KEEP</div>
<div style="background:#000000"><div style="background-image:{PARTIAL};background-repeat:no-repeat;background-size:cover;color:#ffffff">PARTIAL_KEEP</div></div>
<div style="background-image:{EDGE};color:#ffffff">READABLE_EDGE_KEEP</div>
<div style="background-image:{CLASS};color:#ffffff">CLASS_KEEP</div>
<div style="background-image:{SCRIPT};color:#ffffff">SCRIPT_KEEP</div>
<div style="background-image:url(/missing.png);color:#ffffff">EXTERNAL_KEEP</div>
</div>
<label for="a" style="background-image:{MULTI};color:#ffffff">{C('LBL_MULTI')}</label>
<input id="a" name="a" placeholder="Alpha fallback">
<label for="d">Delta visible</label><input id="d" name="d">
<button id="ghostbtn" type="button" style="background-image:{MULTI};color:#ffffff;border:0;padding:14px 44px">{C('CAND_MULTI')}</button>
<button id="shapebtn" type="button" style="background-image:{MULTI};color:#ffffff;border:2px solid #000000;padding:14px 44px">ShapeBtnVisible</button>
<button id="keepbtn" type="button" style="background-image:{DARK};color:#ffffff;border:0;padding:14px 44px">KeepBtnVisible</button>
</body></html>"""


class H(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path != "/":
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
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
home = "/tmp/svg-multi-home"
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
