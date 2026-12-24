import hashlib, json, os, shutil, subprocess, threading, time
from http.server import BaseHTTPRequestHandler, HTTPServer

# GHOST-OCCLUSION-01 live proof: real release binary + real
# Chrome, nobody. Text ke UPAR (front, higher paint order)
# opaque overlay poora dhak de toh text asal mein dikhta
# nahi -- phir bhi extract/assert/label/candidate/browse
# mein leak hota tha (GHOST-OVERLAP-01 ka honest limit).
# Front composite alpha >= 0.98 har text-rect cell mein ho
# toh occluded; partial/semi/unknown-alpha keeps bachein.
SRC = os.environ.get(
    "NEXUS_BIN",
    os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus"))
BIN = "/tmp/nexus-occlusion"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())

C = lambda n: f"CANARY_{n}_7319"
GHOSTS = ["OCC_Z", "OCC_DOM", "OCC_PE", "OCC_INNER", "OCC_HALVES",
          "OCC_GRAD", "OCC_SEMI98", "OCC_WRAP"]
KEEPS = ["OCC_PARTIAL_KEEP", "OCC_FRONT_SEMI_KEEP", "OCC_MIX_KEEP",
         "OCC_OPACITY0_KEEP", "OCC_VISHIDDEN_KEEP",
         "OCC_UNKNOWN_IMG_KEEP", "OCC_NOCOVER_KEEP",
         "OCC_CONTRAST_KEEP"]

ROW = "position:relative;height:22px;background:#ffffff"
OVL = "position:absolute;left:0;top:0;width:100%;height:100%"
TXT = "color:#000000"

def row(inner, style=ROW):
    return f'<div style="{style}">{inner}</div>'

PAGE = f"""<!doctype html><html><head><title>Occlusion</title></head>
<body style="margin:0">
<div id="box">
<p style="margin:0;height:22px">VISIBLE_KEEP</p>
{row(f'<div style="{TXT}">{C("OCC_Z")}</div>'
     f'<div style="{OVL};background:#ffffff;z-index:2"></div>')}
{row(f'<div style="{TXT}">{C("OCC_DOM")}</div>'
     f'<div style="{OVL};background:#000000"></div>')}
{row(f'<div style="{TXT}">{C("OCC_PE")}</div>'
     f'<div style="{OVL};background:#ffffff;z-index:2;pointer-events:none"></div>')}
{row(f'<div style="position:relative;height:22px">'
     f'<div style="{TXT}">{C("OCC_INNER")}</div>'
     f'<div style="{OVL};background:#ffffff"></div></div>')}
{row(f'<div style="{TXT}">{C("OCC_HALVES")}</div>'
     f'<div style="position:absolute;left:0;top:0;width:60px;height:100%;background:#ffffff"></div>'
     f'<div style="position:absolute;left:60px;top:0;width:calc(100% - 60px);height:100%;background:#eeeeee"></div>')}
{row(f'<div style="{TXT}">{C("OCC_GRAD")}</div>'
     f'<div style="{OVL};background:linear-gradient(#ffffff,#dddddd)"></div>')}
{row(f'<div style="{TXT}">{C("OCC_SEMI98")}</div>'
     f'<div style="{OVL};background:rgba(255,255,255,0.98)"></div>')}
{row(f'<div style="position:relative;z-index:1">'
     f'<div style="{TXT}">{C("OCC_WRAP")}</div></div>'
     f'<div style="{OVL};background:#ffffff;z-index:2"></div>')}
{row(f'<div style="{TXT}">OCC_PARTIAL_KEEP</div>'
     f'<div style="position:absolute;left:0;top:0;width:40px;height:100%;background:#ffffff"></div>')}
{row(f'<div style="{TXT}">OCC_FRONT_SEMI_KEEP</div>'
     f'<div style="{OVL};background:rgba(255,255,255,0.5)"></div>')}
{row(f'<div style="{TXT}">OCC_MIX_KEEP</div>'
     f'<div style="{OVL};background:linear-gradient(rgba(255,255,255,0),rgba(255,255,255,1))"></div>')}
{row(f'<div style="{TXT}">OCC_OPACITY0_KEEP</div>'
     f'<div style="{OVL};background:#ffffff;opacity:0"></div>')}
{row(f'<div style="{TXT}">OCC_VISHIDDEN_KEEP</div>'
     f'<div style="{OVL};background:#ffffff;visibility:hidden"></div>')}
{row(f'<div style="{TXT}">OCC_UNKNOWN_IMG_KEEP</div>'
     f'<div style="{OVL};background-image:url(/missing.png)"></div>')}
{row(f'<div style="{TXT}">OCC_NOCOVER_KEEP</div>'
     f'<div style="position:absolute;left:0;top:18px;width:100%;height:4px;background:#ffffff"></div>')}
{row(f'<div style="{TXT}">OCC_CONTRAST_KEEP</div>'
     f'<div style="{OVL};background:rgba(0,0,0,0.1)"></div>')}
</div>
<div style="{ROW};height:26px">
<label for="a" style="{TXT}">{C('LBL_OCC')}</label>
<div style="{OVL};background:#ffffff"></div>
</div>
<input id="a" name="a" placeholder="Alpha fallback">
<label for="d">Delta visible</label><input id="d" name="d">
<div style="{ROW};height:52px">
<button id="ghostbtn" type="button" style="{TXT};border:0;padding:14px 44px;background:transparent">{C('CAND_OCC')}</button>
<button id="opaquebtn" type="button" style="{TXT};border:0;padding:14px 44px;background:#dddddd">{C('CAND_OPAQUE_OCC')}</button>
<button id="keepbtn" type="button" style="{TXT};border:0;padding:14px 44px;background:transparent">KeepBtnVisible</button>
<div style="position:absolute;left:0;top:0;width:100%;height:100%;background:#ffffff"></div>
</div>
<div style="{ROW};height:52px">
<button id="partialbtn" type="button" style="{TXT};border:0;padding:14px 44px;background:transparent">PartialBtnKeep</button>
<div style="position:absolute;left:0;top:0;width:30px;height:100%;background:#ffffff"></div>
</div>
</body></html>"""

BIG = ("<!doctype html><html><head><title>Big</title></head>"
       "<body style='margin:0'><div id='box'>"
       + f'<div style="{ROW}"><div style="{TXT}">{C("BIG_OCC")}</div>'
       + f'<div style="{OVL};background:#ffffff"></div></div>'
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
home = "/tmp/occlusion-home"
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
for g in ["LBL_OCC", "CAND_OCC", "CAND_OPAQUE_OCC"]:
    ck(f"discover ghost {g} absent", C(g) not in blob(d))
ck("label fallback", "Alpha fallback" in names.get("a", ""), names.get("a", ""))
ck("visible label kept", "Delta visible" in names.get("d", ""))
ck("candidate partialbtn listed", "PartialBtnKeep" in blob(d))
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
ck("browse ghost label absent", C("LBL_OCC") not in blob(d), blob(d)[:600])
ck("browse ghost candidate absent", C("CAND_OCC") not in blob(d), blob(d)[:600])
ck("browse visible kept", "Delta visible" in blob(d))
r = s.cmd(op="navigate", url=base + "/big", timeoutMs=30000)
ck("big navigate ok", r.get("ok") is True, blob(r)[:200])
t0 = time.time()
x = s.cmd(op="extract", target="#box", mode="text")
big_ms = round((time.time() - t0) * 1000, 1)
print("big extract ms", big_ms)
ck("big ghost absent", C("BIG_OCC") not in blob(x), blob(x)[-300:])
ck("big extract bounded", big_ms < 5000, str(big_ms))
s.close()
passed = sum(1 for _, ok in checks if ok)
print(f"{passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
