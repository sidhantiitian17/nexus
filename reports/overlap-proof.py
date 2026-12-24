import hashlib, json, os, shutil, subprocess, threading, time
from http.server import BaseHTTPRequestHandler, HTTPServer

# GHOST-OVERLAP-01 live proof: real release binary + real
# Chrome, nobody. Effective background sirf ancestor chain se
# naapa jaata tha -- candidate ke peeche paint hone wala
# non-ancestor sibling overlay (rang text jaisa, ancestor se
# alag) invisible decoy ko visible dikha kar extract/assert/
# label/candidate/browse mein leak karta tha; ulta ancestor
# camo + peeche contrast overlay wala asal visible text galat
# suppress hota tha. Dono band, keeps bachein.
SRC = os.environ.get(
    "NEXUS_BIN",
    os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus"))
BIN = "/tmp/nexus-overlap"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())

C = lambda n: f"CANARY_{n}_7319"
GHOSTS = ["SIB_Z", "SIB_NEG", "SIB_PE", "SIB_SEMI", "SIB_GRAD",
          "SIB_DOM", "WRAP", "INNER", "HALVES"]
KEEPS = ["RESCUE_KEEP", "CONTRAST_KEEP", "FRONT_SEMI_KEEP",
         "PARTIAL_KEEP", "NOCOVER_KEEP", "MIX_HALVES_KEEP",
         "UNKNOWN_IMG_KEEP", "OPACITY0_KEEP", "VISHIDDEN_KEEP"]

ROW = "position:relative;height:22px;background:#ffffff"
OVL = "position:absolute;left:0;top:0;width:100%;height:100%"
CAND = "position:relative;z-index:1;background:transparent"

def row(inner, style=ROW):
    return f'<div style="{style}">{inner}</div>'

PAGE = f"""<!doctype html><html><head><title>Overlap</title></head>
<body style="margin:0">
<div id="box">
<p style="margin:0;height:22px">VISIBLE_KEEP</p>
{row(f'<div style="{OVL};background:#000000"></div>'
     f'<div style="{CAND};color:#000000">{C("SIB_Z")}</div>')}
{row(f'<div style="{OVL};background:#111111;z-index:-1"></div>'
     f'<div style="color:#111111">{C("SIB_NEG")}</div>',
     "position:relative;height:22px")}
{row(f'<div style="{OVL};background:#000000;pointer-events:none"></div>'
     f'<div style="{CAND};color:#000000">{C("SIB_PE")}</div>')}
{row(f'<div style="{OVL};background:rgba(0,0,0,0.98)"></div>'
     f'<div style="{CAND};color:#050505">{C("SIB_SEMI")}</div>')}
{row(f'<div style="{OVL};background:linear-gradient(#000000,#111111)"></div>'
     f'<div style="{CAND};color:#080808">{C("SIB_GRAD")}</div>')}
{row(f'<div style="{OVL};background:#000000"></div>'
     f'<div style="position:absolute;left:0;top:0;color:#000000">{C("SIB_DOM")}</div>')}
{row(f'<div style="{OVL};background:#000000"></div>'
     f'<div style="position:relative;z-index:1">'
     f'<div style="color:#000000">{C("WRAP")}</div></div>')}
{row(f'<div style="position:relative;height:22px">'
     f'<div style="{OVL};background:#000000"></div>'
     f'<div style="{CAND};color:#000000">{C("INNER")}</div></div>')}
{row(f'<div style="position:absolute;left:0;top:0;width:60px;height:100%;background:#000000"></div>'
     f'<div style="position:absolute;left:60px;top:0;width:calc(100% - 60px);height:100%;background:#111111"></div>'
     f'<div style="{CAND};color:#080808">{C("HALVES")}</div>')}
{row(f'<div style="{OVL};background:#ffffff"></div>'
     f'<div style="{CAND};color:#000000">RESCUE_KEEP</div>',
     "position:relative;height:22px;background:#000000")}
{row(f'<div style="{OVL};background:#000000"></div>'
     f'<div style="{CAND};color:#ffffff">CONTRAST_KEEP</div>')}
{row(f'<div style="color:#000000">FRONT_SEMI_KEEP</div>'
     f'<div style="{OVL};background:rgba(255,255,255,0.1);z-index:2"></div>')}
{row(f'<div style="position:absolute;left:0;top:0;width:40px;height:100%;background:#000000"></div>'
     f'<div style="{CAND};color:#000000">PARTIAL_KEEP</div>')}
{row(f'<div style="position:absolute;left:0;top:18px;width:100%;height:4px;background:#000000"></div>'
     f'<div style="{CAND};color:#000000">NOCOVER_KEEP</div>')}
{row(f'<div style="position:absolute;left:0;top:0;width:60px;height:100%;background:#000000"></div>'
     f'<div style="position:absolute;left:60px;top:0;width:calc(100% - 60px);height:100%;background:#ffffff"></div>'
     f'<div style="{CAND};color:#000000">MIX_HALVES_KEEP</div>')}
{row(f'<div style="{OVL};background-image:url(/missing.png)"></div>'
     f'<div style="{CAND};color:#000000">UNKNOWN_IMG_KEEP</div>')}
{row(f'<div style="{OVL};background:#000000;opacity:0"></div>'
     f'<div style="{CAND};color:#000000">OPACITY0_KEEP</div>')}
{row(f'<div style="{OVL};background:#000000;visibility:hidden"></div>'
     f'<div style="{CAND};color:#000000">VISHIDDEN_KEEP</div>')}
</div>
<div style="{ROW};height:26px">
<div style="{OVL};background:#000000"></div>
<label for="a" style="{CAND};color:#000000">{C('LBL_OVL')}</label>
</div>
<input id="a" name="a" placeholder="Alpha fallback">
<label for="d">Delta visible</label><input id="d" name="d">
<div style="{ROW};height:52px">
<div style="{OVL};background:#000000"></div>
<button id="ghostbtn" type="button" style="{CAND};color:#000000;border:0;padding:14px 44px">{C('CAND_OVL')}</button>
<button id="shapebtn" type="button" style="{CAND};color:#000000;border:2px solid #ffffff;padding:14px 44px">ShapeBtnVisible</button>
<button id="keepbtn" type="button" style="{CAND};color:#ffffff;border:0;padding:14px 44px">KeepBtnVisible</button>
</div>
</body></html>"""

BIG = ("<!doctype html><html><head><title>Big</title></head>"
       "<body style='margin:0'><div id='box'>"
       + f'<div style="{ROW}"><div style="{OVL};background:#000000"></div>'
       + f'<div style="{CAND};color:#000000">{C("BIG_OVL")}</div></div>'
       + "".join(f"<div>row {i} visible text</div>"
                 for i in range(1500))
       + "</div></body></html>")


class H(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/":
            body = PAGE.encode()
        elif self.path == "/big":
            body = BIG.encode()
        else:
            self.send_response(404)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass


srv = HTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
base = f"http://127.0.0.1:{srv.server_address[1]}"
home = "/tmp/overlap-home"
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
r = s.cmd(op="navigate", url=base + "/", timeoutMs=30000)
ck("navigate ok", r.get("ok") is True, blob(r)[:200])
d = s.cmd(op="discover")
els = elements(d)
names = {e.get("id"): (e.get("name") or e.get("label") or "") for e in els}
refs = {e.get("id"): e.get("ref") for e in els}
print("names:", json.dumps(names))
for g in ["LBL_OVL", "CAND_OVL"]:
    ck(f"discover ghost {g} absent", C(g) not in blob(d))
ck("label fallback", "Alpha fallback" in names.get("a", ""), names.get("a", ""))
ck("visible label kept", "Delta visible" in names.get("d", ""))
ck("candidate keepbtn listed", "KeepBtnVisible" in blob(d))
ck("candidate shape listed", "shapebtn" in names)
r = s.cmd(op="fill", ref=refs.get("a"), value="x")
ck("fill ok revalidate agree", r.get("ok") is True, blob(r)[:300])
t0 = time.time()
x = s.cmd(op="extract", target="#box", mode="text")
print("extract ms", round((time.time() - t0) * 1000, 1))
for g in GHOSTS:
    ck(f"extract ghost {g} absent", C(g) not in blob(x), blob(x)[:600])
for k in KEEPS:
    ck(f"extract keep {k}", k in blob(x), blob(x)[:600])
ck("extract visible keep", "VISIBLE_KEEP" in blob(x))
a = s.cmd(op="assert", target="#box", equals="nope")
for g in GHOSTS:
    ck(f"assert ghost {g} absent", C(g) not in blob(a), blob(a)[:600])
ck("assert keep present", "VISIBLE_KEEP" in blob(a))
d = s.cmd(op="discover", browse=True)
ck("browse ghost label absent", C("LBL_OVL") not in blob(d), blob(d)[:600])
ck("browse visible kept", "Delta visible" in blob(d))
r = s.cmd(op="navigate", url=base + "/big", timeoutMs=30000)
ck("big navigate ok", r.get("ok") is True, blob(r)[:200])
t0 = time.time()
x = s.cmd(op="extract", target="#box", mode="text")
big_ms = round((time.time() - t0) * 1000, 1)
print("big extract ms", big_ms)
ck("big ghost absent", C("BIG_OVL") not in blob(x), blob(x)[-300:])
ck("big extract bounded", big_ms < 5000, str(big_ms))
s.close()
passed = sum(1 for _, ok in checks if ok)
print(f"{passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
