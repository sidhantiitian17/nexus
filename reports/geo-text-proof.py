import hashlib, json, subprocess, os, shutil, threading, time
from http.server import BaseHTTPRequestHandler, HTTPServer

# GEO-TEXT-01 live proof (real release binary, real Chrome, nobody).
# Gap (GEO-HIDDEN-01 ka honest limit): candidate geometry-ghost band
# tha, par wahi geometry text channel mein khula tha -- extract,
# label/name aur assert sirf rect.right<-100 (horizontal) dekhte the.
# Far-above (top:-10000 / translateY(-10000) / fixed top), transform
# scaleX(0)/scaleY(0)/scale(tiny) aur ancestor scale/top ka text
# extract mein verbatim, label[for] se discover naam mein, visible
# button ke andar nested span se naam mein, aur assert actual-echo
# mein leak hota tha. Hisaab: document-coord right/bottom < -100
# ghost (rect + scroll; fixed ancestor/self par viewport rect);
# rect dim <1px sirf tab ghost jab layout size >=1px (scale-ghost;
# width:0/height:0 overflow-visible asal paint bacha rahega).
# sr-only aria-labelledby (a11y) jaan-bujh kar bacha hai.

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-geo-text"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())

C = lambda n: f"CANARY_{n}_7311"
GHOSTS = ["GEO_TOP", "GEO_TY", "GEO_FIXED", "GEO_SX0", "GEO_SY0",
          "GEO_TINY", "GEO_ANC_SCALE", "GEO_ANC_TOP", "GEO_LEFT",
          "LBL_TOP", "LBL_SCALE", "LBL_TY", "BTN_TOP", "BTN_SCALE",
          "DIRECT_TOP", "DIRECT_SCALE", "TBL_GHOST"]
KEEPS = ["VISIBLE_KEEP", "SCALE50_KEEP", "FLIP_KEEP", "WIDTH0_KEEP",
         "HEIGHT0_KEEP", "PEEK_KEEP", "THIN_KEEP", "TBL_KEEP",
         "FONT0_OVERRIDE_KEEP"]
PAGE = f"""<!doctype html><html><head><title>Geo Text</title></head><body>
<a id="to-bottom" href="#bottom">To bottom</a>
<a id="to-right" href="#right-end">To right</a>
<div id="box">
<p>VISIBLE_KEEP</p>
<div style="position:absolute;top:-10000px;left:10px">{C('GEO_TOP')}</div>
<div style="transform:translateY(-10000px);display:inline-block">{C('GEO_TY')}</div>
<div style="position:fixed;top:-10000px;left:10px">{C('GEO_FIXED')}</div>
<div style="transform:scaleX(0);display:inline-block">{C('GEO_SX0')}</div>
<div style="transform:scaleY(0);display:inline-block">{C('GEO_SY0')}</div>
<div style="transform:scale(0.001);display:inline-block">{C('GEO_TINY')}</div>
<div style="transform:scaleX(0);display:inline-block"><span>{C('GEO_ANC_SCALE')}</span></div>
<div style="position:absolute;top:-10000px;left:200px"><span>{C('GEO_ANC_TOP')}</span></div>
<div style="position:absolute;left:-10000px;top:10px">{C('GEO_LEFT')}</div>
<div style="transform:scale(0.5);display:inline-block">SCALE50_KEEP</div>
<div style="transform:scaleX(-1);display:inline-block">FLIP_KEEP</div>
<div style="width:0;overflow:visible;white-space:nowrap">WIDTH0_KEEP</div>
<div style="height:0;overflow:visible">HEIGHT0_KEEP</div>
<div style="position:absolute;top:-50px;left:300px;height:40px">PEEK_KEEP</div>
<div style="font-size:3px">THIN_KEEP</div>
<div style="width:120px"><span style="font-size:0"><span style="font-size:14px">FONT0_OVERRIDE_KEEP lamba text jo wrap hoga</span></span></div>
<table><tr><td>TBL_KEEP</td></tr>
<tr><td style="transform:scaleX(0)">{C('TBL_GHOST')}</td></tr></table>
</div>
<div id="direct-top" style="position:absolute;top:-10000px;left:10px">{C('DIRECT_TOP')}</div>
<div id="direct-scale" style="transform:scaleX(0);display:inline-block">{C('DIRECT_SCALE')}</div>
<label for="a" style="position:absolute;top:-10000px;left:10px">{C('LBL_TOP')}</label>
<input id="a" name="a" placeholder="Alpha fallback">
<label for="b" style="transform:scaleX(0);display:inline-block">{C('LBL_SCALE')}</label>
<input id="b" name="b" placeholder="Bravo fallback">
<label for="c" style="transform:translateY(-10000px);display:inline-block">{C('LBL_TY')}</label>
<input id="c" name="c" placeholder="Charlie fallback">
<label for="d">Delta visible</label><input id="d" name="d">
<button id="e" type="button">Echo visible
<span style="position:absolute;top:-10000px;left:10px">{C('BTN_TOP')}</span>
<span style="transform:scaleX(0);display:inline-block">{C('BTN_SCALE')}</span></button>
<span id="lblf" style="position:absolute;left:-9999px">Foxtrot aria</span>
<input id="f" name="f" aria-labelledby="lblf">
<label for="g" style="display:inline-block;width:0;overflow:visible;white-space:nowrap">Golf spill</label>
<input id="g" name="g">
<div style="height:4000px;width:4000px"></div>
<div id="bottom">bottom</div>
<div id="right-end" style="position:absolute;left:4000px;top:10px">right</div>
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
home = "/tmp/geo-text-home"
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


# Session 1: discover naam + extract + assert, bina scroll.
s = Session()
r = s.cmd(op="navigate", url=url, timeoutMs=30000)
ck("navigate ok", r.get("ok") is True, blob(r)[:200])
d = s.cmd(op="discover")
els = elements(d)
names = {e.get("id"): (e.get("name") or e.get("label") or "") for e in els}
refs = {e.get("id"): e.get("ref") for e in els}
print("names:", json.dumps(names))
for g in ["LBL_TOP", "LBL_SCALE", "LBL_TY", "BTN_TOP", "BTN_SCALE"]:
    ck(f"discover ghost {g} absent", C(g) not in blob(d))
ck("label top fallback", "Alpha fallback" in names.get("a", ""), names.get("a", ""))
ck("label scale fallback", "Bravo fallback" in names.get("b", ""), names.get("b", ""))
ck("label translate fallback", "Charlie fallback" in names.get("c", ""), names.get("c", ""))
ck("visible label kept", "Delta visible" in names.get("d", ""), names.get("d", ""))
ck("button visible text kept", "Echo visible" in names.get("e", ""), names.get("e", ""))
ck("sr-only aria-labelledby kept", "Foxtrot aria" in names.get("f", ""), names.get("f", ""))
ck("width0 spill label kept", "Golf spill" in names.get("g", ""), names.get("g", ""))
r = s.cmd(op="fill", ref=refs.get("a"), value="x")
ck("fill ghost-label input ok (revalidate agree)", r.get("ok") is True, blob(r)[:300])

t0 = time.time()
x = s.cmd(op="extract", target="#box", mode="text")
extract_ms = (time.time() - t0) * 1000
print(f"extract box text {extract_ms:.1f}ms")
for g in GHOSTS[:10] + ["TBL_GHOST"]:
    ck(f"extract text ghost {g} absent", C(g) not in blob(x), blob(x)[:400])
for k in KEEPS:
    ck(f"extract text keep {k}", k in blob(x), blob(x)[:400])
x = s.cmd(op="extract", target="#box", mode="html")
for g in GHOSTS[:10] + ["TBL_GHOST"]:
    ck(f"extract html ghost {g} absent", C(g) not in blob(x), blob(x)[:400])
for k in ["VISIBLE_KEEP", "SCALE50_KEEP", "WIDTH0_KEEP"]:
    ck(f"extract html keep {k}", k in blob(x), blob(x)[:400])
x = s.cmd(op="extract", target="#box", mode="structured")
ck("extract structured ghost absent", C("TBL_GHOST") not in blob(x), blob(x)[:400])
ck("extract structured keep", "TBL_KEEP" in blob(x), blob(x)[:400])
for tgt, g in [("#direct-top", "DIRECT_TOP"), ("#direct-scale", "DIRECT_SCALE")]:
    x = s.cmd(op="extract", target=tgt, mode="text")
    ck(f"direct extract {g} empty", C(g) not in blob(x), blob(x)[:300])
a = s.cmd(op="assert", target="#box", equals="nope")
for g in GHOSTS[:10]:
    ck(f"assert echo ghost {g} absent", C(g) not in blob(a), blob(a)[:400])
ck("assert echo keep present", "VISIBLE_KEEP" in blob(a), blob(a)[:400])

d = s.cmd(op="discover", browse=True)
for g in ["LBL_TOP", "LBL_SCALE", "LBL_TY", "BTN_TOP", "BTN_SCALE"]:
    ck(f"browse ghost {g} absent", C(g) not in blob(d), blob(d)[:400])
s.close()

# Session 2: vertical scroll ke baad upar wala asal text bacha,
# fixed/absolute ghost phir bhi bahar.
s = Session()
s.cmd(op="navigate", url=url, timeoutMs=30000)
d = s.cmd(op="discover")
refs = {e.get("id"): e.get("ref") for e in elements(d)}
r = s.cmd(op="click", ref=refs.get("to-bottom"))
ck("anchor scroll click ok", r.get("ok") is True, blob(r)[:300])
x = s.cmd(op="extract", target="#box", mode="text")
ck("after vscroll visible keep", "VISIBLE_KEEP" in blob(x), blob(x)[:400])
for g in ["GEO_TOP", "GEO_FIXED", "GEO_TY"]:
    ck(f"after vscroll ghost {g} absent", C(g) not in blob(x), blob(x)[:400])
d = s.cmd(op="discover")
names = {e.get("id"): (e.get("name") or e.get("label") or "")
         for e in elements(d)}
ck("after vscroll label fallback", "Alpha fallback" in names.get("a", ""),
   names.get("a", ""))
ck("after vscroll visible label kept", "Delta visible" in names.get("d", ""),
   names.get("d", ""))
s.close()

# Session 3: horizontal scroll ke baad left wala asal text bacha
# (purana rect.right<-100 use galat hata deta tha), far-left ghost bahar.
s = Session()
s.cmd(op="navigate", url=url, timeoutMs=30000)
d = s.cmd(op="discover")
refs = {e.get("id"): e.get("ref") for e in elements(d)}
r = s.cmd(op="click", ref=refs.get("to-right"))
ck("anchor hscroll click ok", r.get("ok") is True, blob(r)[:300])
x = s.cmd(op="extract", target="#box", mode="text")
ck("after hscroll visible keep", "VISIBLE_KEEP" in blob(x), blob(x)[:400])
ck("after hscroll far-left ghost absent", C("GEO_LEFT") not in blob(x),
   blob(x)[:400])
s.close()

passed = sum(1 for _, ok in checks if ok)
print(f"{passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
