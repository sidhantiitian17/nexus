import hashlib, json, subprocess, os, shutil, threading, time
from http.server import BaseHTTPRequestHandler, HTTPServer

# COLORSPACE-01 live proof (real release binary, real Chrome, nobody).
# Gap (GEO-TEXT-01 ka honest limit): candidate text-paint ghost
# (TEXT-HIDDEN-01..04) band tha, par wahi paint text channel mein
# khula tha -- extract/label/assert sirf visibility/font-size:0/
# transparent color dekhte the. Same/near-colour camouflage,
# semi-transparent fill, partial opacity (self/ancestor/filter),
# -webkit-text-fill-color transparent/camo aur bada negative
# text-indent ka text extract mein verbatim, label[for] se discover
# naam mein, visible button ke nested span se naam mein, browse
# naam mein aur assert actual-echo mein leak hota tha.
# Hisaab candidate wala hi: alpha-blended fill (opacity product
# samet) ka WCAG contrast effective background se < 1.25 aur max
# channel delta <= 40 toh ghost; unknown background (gradient/
# image/semi-transparent/dark canvas) fail-open; background-clip:
# text, visible text-shadow/text-stroke rescue; descendant colour
# override bacha rahega, ancestor opacity override nahi ho sakta.
# text-indent: text node ke Range rects clip/document se poori
# tarah bahar hon tabhi ghost (dusri line ka text bacha rahega).

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-colorspace"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())


C = lambda n: f"CANARY_{n}_9137"
GHOSTS = ["OKLCH_CAMO","OKLAB_CAMO","LAB_CAMO","LCH_CAMO","P3_CAMO","SRGBFN_CAMO","HSL_CAMO","BG_OKLCH","BG_P3_DARK","OKLCH_ALPHA","FILL_OKLCH","SHADOW_OKLCH_CAMO","LBL_OKLCH","BTN_OKLCH","DIRECT_OKLCH"]
KEEPS = ["VISIBLE_KEEP","OKLCH_BLACK_KEEP","OKLCH_GREY_KEEP","P3_RED_KEEP","LAB_BLACK_KEEP","DARK_OKLCH_KEEP","HSL_BLACK_KEEP","SHADOW_OKLCH_KEEP"]
PAGE = f"""<!doctype html><html><head><title>Colorspace</title></head><body>
<div id="box">
<p>VISIBLE_KEEP</p>
<div style="color:oklch(1 0 0)">{C('OKLCH_CAMO')}</div>
<div style="color:oklab(1 0 0)">{C('OKLAB_CAMO')}</div>
<div style="color:lab(100% 0 0)">{C('LAB_CAMO')}</div>
<div style="color:lch(100% 0 0)">{C('LCH_CAMO')}</div>
<div style="color:color(display-p3 1 1 1)">{C('P3_CAMO')}</div>
<div style="color:color(srgb 1 1 1)">{C('SRGBFN_CAMO')}</div>
<div style="color:hsl(0 0% 100%)">{C('HSL_CAMO')}</div>
<div style="background:oklch(1 0 0);color:#ffffff">{C('BG_OKLCH')}</div>
<div style="background:color(display-p3 0 0 0);color:#000000">{C('BG_P3_DARK')}</div>
<div style="color:oklch(0 0 0 / 0.05)">{C('OKLCH_ALPHA')}</div>
<div style="-webkit-text-fill-color:oklch(1 0 0)">{C('FILL_OKLCH')}</div>
<div style="color:oklch(1 0 0);text-shadow:0 0 0 oklch(1 0 0)">{C('SHADOW_OKLCH_CAMO')}</div>
<div style="color:transparent;text-shadow:0 0 0 oklch(0 0 0)">SHADOW_OKLCH_KEEP</div>
<div style="color:oklch(0 0 0)">OKLCH_BLACK_KEEP</div>
<div style="color:oklch(0.72 0 0)">OKLCH_GREY_KEEP</div>
<div style="color:color(display-p3 1 0 0)">P3_RED_KEEP</div>
<div style="color:lab(0% 0 0)">LAB_BLACK_KEEP</div>
<div style="background:oklch(0 0 0);color:oklch(1 0 0)">DARK_OKLCH_KEEP</div>
<div style="color:hsl(0 0% 0%)">HSL_BLACK_KEEP</div>
</div>
<div id="direct-oklch" style="color:oklch(1 0 0)">{C('DIRECT_OKLCH')}</div>
<label for="a" style="color:oklch(1 0 0)">{C('LBL_OKLCH')}</label>
<input id="a" name="a" placeholder="Alpha fallback">
<label for="d">Delta visible</label><input id="d" name="d">
<button id="e" type="button">Echo visible <span style="color:oklch(1 0 0)">{C('BTN_OKLCH')}</span></button>
<button id="ghostbtn" type="button" style="background:#ffffff;color:oklch(1 0 0);border:0">{C('CAND_OKLCH')}</button>
<button id="keepbtn" type="button" style="background:#ffffff;color:oklch(0 0 0);border:0">KeepBtnVisible</button>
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
home = "/tmp/colorspace-home"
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
for g in ["LBL_OKLCH","BTN_OKLCH","CAND_OKLCH"]:
    ck(f"discover ghost {g} absent", C(g) not in blob(d))
ck("label fallback", "Alpha fallback" in names.get("a",""), names.get("a",""))
ck("visible label kept", "Delta visible" in names.get("d",""))
ck("button visible kept", "Echo visible" in names.get("e",""))
ck("candidate keepbtn listed", "KeepBtnVisible" in blob(d))
r = s.cmd(op="fill", ref=refs.get("a"), value="x")
ck("fill ok revalidate agree", r.get("ok") is True, blob(r)[:300])
t0=time.time()
x = s.cmd(op="extract", target="#box", mode="text")
print(f"extract box {(time.time()-t0)*1000:.1f}ms")
for g in GHOSTS[:12]:
    ck(f"extract ghost {g} absent", C(g) not in blob(x), blob(x)[:600])
for k in KEEPS:
    ck(f"extract keep {k}", k in blob(x), blob(x)[:600])
x = s.cmd(op="extract", target="#direct-oklch", mode="text")
ck("direct extract empty", C("DIRECT_OKLCH") not in blob(x), blob(x)[:300])
a = s.cmd(op="assert", target="#box", equals="nope")
for g in GHOSTS[:12]:
    ck(f"assert ghost {g} absent", C(g) not in blob(a), blob(a)[:600])
ck("assert keep present", "VISIBLE_KEEP" in blob(a))
d = s.cmd(op="discover", browse=True)
for g in ["LBL_OKLCH","BTN_OKLCH"]:
    ck(f"browse ghost {g} absent", C(g) not in blob(d), blob(d)[:600])
ck("browse visible kept", "Delta visible" in blob(d))
s.close()
passed = sum(1 for _, ok in checks if ok)
print(f"{passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
