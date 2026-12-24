import hashlib, json, subprocess, os, shutil, threading, time
from http.server import BaseHTTPRequestHandler, HTTPServer

# PAINT-TEXT-01 live proof (real release binary, real Chrome, nobody).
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
BIN = "/tmp/nexus-paint-text"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())

C = lambda n: f"CANARY_{n}_8422"
GHOSTS = ["CAMO_SAME", "CAMO_NEAR", "ALPHA_LOW", "OPACITY_SELF",
          "OPACITY_ANC", "FILTER_OPACITY", "FILL_TRANSPARENT",
          "FILL_CAMO", "INDENT", "INDENT_ANC", "TBL_CAMO",
          "LBL_CAMO", "LBL_INDENT", "LBL_OPACITY", "BTN_CAMO",
          "BTN_INDENT", "DIRECT_CAMO", "DIRECT_INDENT"]
KEEPS = ["VISIBLE_KEEP", "GREY_KEEP", "ALPHA_KEEP", "OPACITY_KEEP",
         "CAMO_OVERRIDE_KEEP", "INDENT_SMALL_KEEP", "CLIP_TEXT_KEEP",
         "SHADOW_KEEP", "DARK_BG_KEEP", "GRADIENT_KEEP", "TBL_KEEP",
         "INDENT_LINE2_KEEP"]
PAGE = f"""<!doctype html><html><head><title>Paint Text</title></head><body>
<div id="box">
<p>VISIBLE_KEEP</p>
<div style="color:#ffffff">{C('CAMO_SAME')}</div>
<div style="color:#e6e6e6">{C('CAMO_NEAR')}</div>
<div style="color:rgba(0,0,0,0.05)">{C('ALPHA_LOW')}</div>
<div style="opacity:0.05">{C('OPACITY_SELF')}</div>
<div style="opacity:0.05"><span>{C('OPACITY_ANC')}</span></div>
<div style="filter:opacity(0.05)">{C('FILTER_OPACITY')}</div>
<div style="-webkit-text-fill-color:transparent">{C('FILL_TRANSPARENT')}</div>
<div style="-webkit-text-fill-color:#ffffff">{C('FILL_CAMO')}</div>
<div style="text-indent:-9999px;overflow:hidden">{C('INDENT')}</div>
<div style="text-indent:-9999px;overflow:hidden"><span>{C('INDENT_ANC')}</span></div>
<div style="color:#aaaaaa">GREY_KEEP</div>
<div style="color:rgba(0,0,0,0.2)">ALPHA_KEEP</div>
<div style="opacity:0.5">OPACITY_KEEP</div>
<div style="color:#ffffff"><span style="color:#000000">CAMO_OVERRIDE_KEEP</span></div>
<div style="text-indent:-5px">INDENT_SMALL_KEEP</div>
<div style="background:linear-gradient(90deg,#000,#333);-webkit-background-clip:text;background-clip:text;color:transparent;-webkit-text-fill-color:transparent">CLIP_TEXT_KEEP</div>
<div style="color:transparent;text-shadow:0 0 0 #000000">SHADOW_KEEP</div>
<div style="background:#000000;color:#ffffff">DARK_BG_KEEP</div>
<div style="background:linear-gradient(90deg,#000,#fff);color:#ffffff">GRADIENT_KEEP</div>
<div style="width:180px;text-indent:-9999px;overflow:hidden">{C('INDENT')} <br><span style="text-indent:0">INDENT_LINE2_KEEP</span></div>
<table><tr><td>TBL_KEEP</td></tr>
<tr><td style="color:#ffffff">{C('TBL_CAMO')}</td></tr></table>
</div>
<div id="direct-camo" style="color:#ffffff">{C('DIRECT_CAMO')}</div>
<div id="direct-indent" style="text-indent:-9999px;overflow:hidden">{C('DIRECT_INDENT')}</div>
<input id="direct-value" value="{C('DIRECT_VALUE')}" style="color:#ffffff;background:#ffffff">
<label for="a" style="color:#ffffff">{C('LBL_CAMO')}</label>
<input id="a" name="a" placeholder="Alpha fallback">
<label for="b" style="display:block;text-indent:-9999px;overflow:hidden">{C('LBL_INDENT')}</label>
<input id="b" name="b" placeholder="Bravo fallback">
<label for="c" style="opacity:0.05">{C('LBL_OPACITY')}</label>
<input id="c" name="c" placeholder="Charlie fallback">
<label for="d">Delta visible</label><input id="d" name="d">
<label for="g" style="color:#ffffff"><span style="color:#000000">Golf override</span></label>
<input id="g" name="g">
<button id="e" type="button">Echo visible
<span style="color:#ffffff">{C('BTN_CAMO')}</span>
<span style="display:block;text-indent:-9999px;overflow:hidden">{C('BTN_INDENT')}</span></button>
<span id="lblf" style="position:absolute;left:-9999px">Foxtrot aria</span>
<input id="f" name="f" aria-labelledby="lblf">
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
home = "/tmp/paint-text-home"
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
for g in ["LBL_CAMO", "LBL_INDENT", "LBL_OPACITY", "BTN_CAMO", "BTN_INDENT"]:
    ck(f"discover ghost {g} absent", C(g) not in blob(d))
ck("label camo fallback", "Alpha fallback" in names.get("a", ""), names.get("a", ""))
ck("label indent fallback", "Bravo fallback" in names.get("b", ""), names.get("b", ""))
ck("label opacity fallback", "Charlie fallback" in names.get("c", ""), names.get("c", ""))
ck("visible label kept", "Delta visible" in names.get("d", ""), names.get("d", ""))
ck("camo label override kept", "Golf override" in names.get("g", ""), names.get("g", ""))
ck("button visible text kept", "Echo visible" in names.get("e", ""), names.get("e", ""))
ck("sr-only aria-labelledby kept", "Foxtrot aria" in names.get("f", ""), names.get("f", ""))
r = s.cmd(op="fill", ref=refs.get("a"), value="x")
ck("fill ghost-label input ok (revalidate agree)", r.get("ok") is True, blob(r)[:300])

t0 = time.time()
x = s.cmd(op="extract", target="#box", mode="text")
extract_ms = (time.time() - t0) * 1000
print(f"extract box text {extract_ms:.1f}ms")
for g in GHOSTS[:11]:
    ck(f"extract text ghost {g} absent", C(g) not in blob(x), blob(x)[:500])
for k in KEEPS:
    ck(f"extract text keep {k}", k in blob(x), blob(x)[:500])
x = s.cmd(op="extract", target="#box", mode="html")
for g in GHOSTS[:11]:
    ck(f"extract html ghost {g} absent", C(g) not in blob(x), blob(x)[:500])
for k in ["VISIBLE_KEEP", "CAMO_OVERRIDE_KEEP", "DARK_BG_KEEP"]:
    ck(f"extract html keep {k}", k in blob(x), blob(x)[:500])
x = s.cmd(op="extract", target="#box", mode="structured")
ck("extract structured ghost absent", C("TBL_CAMO") not in blob(x), blob(x)[:500])
ck("extract structured keep", "TBL_KEEP" in blob(x), blob(x)[:500])
for tgt, g in [("#direct-camo", "DIRECT_CAMO"),
               ("#direct-indent", "DIRECT_INDENT")]:
    x = s.cmd(op="extract", target=tgt, mode="text")
    ck(f"direct extract {g} empty", C(g) not in blob(x), blob(x)[:300])
x = s.cmd(op="extract", target="#direct-value", mode="value")
ck("direct extract value camo empty", C("DIRECT_VALUE") not in blob(x),
   blob(x)[:300])
a = s.cmd(op="assert", target="#box", equals="nope")
for g in GHOSTS[:10]:
    ck(f"assert echo ghost {g} absent", C(g) not in blob(a), blob(a)[:500])
ck("assert echo keep present", "VISIBLE_KEEP" in blob(a), blob(a)[:500])

d = s.cmd(op="discover", browse=True)
for g in ["LBL_CAMO", "LBL_INDENT", "LBL_OPACITY", "BTN_CAMO", "BTN_INDENT"]:
    ck(f"browse ghost {g} absent", C(g) not in blob(d), blob(d)[:500])
ck("browse visible label kept", "Delta visible" in blob(d), blob(d)[:500])
s.close()

passed = sum(1 for _, ok in checks if ok)
print(f"{passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
