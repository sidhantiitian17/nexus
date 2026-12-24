import hashlib, json, subprocess, os, shutil, threading
from http.server import BaseHTTPRequestHandler, HTTPServer

# LABEL-HIDDEN-01 live proof (real release binary, real Chrome, nobody).
# CANARY-MATRIX-01 honest limit: a visible <label>/button/link whose
# nested descendant is hidden (display:none, visibility:hidden,
# opacity:0, font-size:0, transparent color, far-offscreen, clip-path,
# closed <details>) leaked that descendant's text verbatim through the
# discover name. Nested hidden text must never appear; visible label
# text, inherited-style overrides (font/color/visibility child wins),
# and sr-only aria-labelledby targets must keep working. Click-by-ref
# after discover proves discover/revalidate name computation agrees.

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-label-hidden"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())

C = lambda n: f"CANARY_{n}_9917"
HIDDEN = ["LBL_DISPLAY", "LBL_VIS", "LBL_OPACITY", "LBL_FONT0",
          "LBL_TRANSPARENT", "LBL_OFFSCREEN", "LBL_CLIP", "BTN_DISPLAY",
          "LNK_OPACITY", "ARIA_NESTED", "LBL_DETAILS", "LBL_ARIAHIDDEN",
          "LBL_ZEROSIZE"]
PAGE = f"""<!doctype html><html><head><title>Label Hidden</title></head><body>
<label for="a">Alpha name <span style="display:none">{C('LBL_DISPLAY')}</span></label>
<input id="a" name="a">
<label for="b">Bravo <span style="visibility:hidden">{C('LBL_VIS')}</span>
<span style="opacity:0">{C('LBL_OPACITY')}</span></label><input id="b" name="b">
<label for="c">Charlie <span style="font-size:0">{C('LBL_FONT0')}</span>
<span style="color:transparent">{C('LBL_TRANSPARENT')}</span></label><input id="c" name="c">
<label for="d">Delta <span style="position:absolute;left:-9999px">{C('LBL_OFFSCREEN')}</span>
<span style="clip-path:inset(100%)">{C('LBL_CLIP')}</span></label><input id="d" name="d">
<label for="e">Echo <details><summary>Echo summary</summary>{C('LBL_DETAILS')}</details></label>
<input id="e" name="e">
<label for="h">Hotel <span aria-hidden="true">{C('LBL_ARIAHIDDEN')}</span>
<span style="width:0;height:0;overflow:hidden;display:inline-block">{C('LBL_ZEROSIZE')}</span></label>
<input id="h" name="h">
<label for="f"><span style="font-size:0"><span style="font-size:14px">Foxtrot override</span></span>
<span style="color:transparent"><span style="color:rgb(0,0,0)">color wins</span></span>
<span style="visibility:hidden"><span style="visibility:visible">vis wins</span></span></label>
<input id="f" name="f">
<button id="btn" type="button">Submit now <span style="display:none">{C('BTN_DISPLAY')}</span></button>
<a id="lnk" href="/x">Open page <span style="opacity:0">{C('LNK_OPACITY')}</span></a>
<span id="lblg" style="position:absolute;left:-9999px">Golf aria
<span style="display:none">{C('ARIA_NESTED')}</span></span>
<input id="g" name="g" aria-labelledby="lblg">
<div id="out">not clicked</div>
<script>document.getElementById('btn').addEventListener('click',function(){{
document.getElementById('out').textContent='clicked';}});</script>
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
home = "/tmp/label-hidden-home"
shutil.rmtree(home, ignore_errors=True)
os.makedirs(home)
os.chmod(home, 0o777)
env = dict(os.environ, HOME=home, NEXUS_HOME=home + "/.nexus")


def run(cmds):
    inp = "\n".join(json.dumps(c) for c in cmds) + "\n"
    p = subprocess.run(
        ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups",
         BIN, "--jsonl"],
        input=inp, capture_output=True, text=True, env=env, timeout=120)
    res = {}
    for line in p.stdout.strip().splitlines():
        try:
            r = json.loads(line)
            res[r.get("id")] = r
        except Exception:
            print("RAW", line[:200])
    return res


res = run([{"id": "n", "op": "navigate", "url": url, "timeoutMs": 30000},
           {"id": "d", "op": "discover"}])
srv2 = srv  # keep serving for click run below (same process, new browser)
disc = res.get("d", {})
blob = json.dumps(disc)
els = disc.get("elements") or disc.get("result", {}).get("elements") or []
if not els:
    # discover shape fallback: search nested
    def find(o):
        if isinstance(o, list) and o and isinstance(o[0], dict) and "ref" in o[0]:
            return o
        if isinstance(o, dict):
            for v in o.values():
                r = find(v)
                if r:
                    return r
        return []
    els = find(disc)
names = {}
btn_ref = None
for e in els:
    nm = str(e.get("name") or e.get("label") or "")
    names[e.get("id") or nm] = nm
    if "Submit" in nm:
        btn_ref = e.get("ref")
print("names:", json.dumps(names))
print("btn_ref:", btn_ref)

checks = []
def ck(name, cond, detail=""):
    checks.append((name, bool(cond), detail))
    print(("PASS" if cond else "FAIL"), name, detail if not cond else "")

for h in HIDDEN:
    ck(f"hidden {h} absent", C(h) not in blob)
for want in ["Alpha name", "Bravo", "Charlie", "Delta", "Echo",
             "Foxtrot override", "color wins", "vis wins",
             "Submit now", "Open page", "Golf aria", "Hotel"]:
    ck(f"visible '{want}' present", want in blob)

# Click-by-ref in a fresh session: discover then click must agree on name.
res2 = run([{"id": "n", "op": "navigate", "url": url, "timeoutMs": 30000},
            {"id": "d", "op": "discover"}])
disc2 = res2.get("d", {})
els2 = disc2.get("elements") or []
if not els2:
    def find2(o):
        if isinstance(o, list) and o and isinstance(o[0], dict) and "ref" in o[0]:
            return o
        if isinstance(o, dict):
            for v in o.values():
                r = find2(v)
                if r:
                    return r
        return []
    els2 = find2(disc2)
ref2 = None
for e in els2:
    if "Submit" in str(e.get("name") or e.get("label") or ""):
        ref2 = e.get("ref")
ck("button ref found", ref2 is not None, str(els2)[:300])
if ref2 is not None:
    res3 = run([{"id": "n", "op": "navigate", "url": url, "timeoutMs": 30000},
                {"id": "d", "op": "discover"},
                {"id": "k", "op": "click", "ref": ref2},
                {"id": "x", "op": "extract", "target": "#out", "mode": "text"}])
    ck("click by ref ok", res3.get("k", {}).get("ok") is True,
       json.dumps(res3.get("k"))[:300])
    ck("click effect visible", "clicked" in json.dumps(res3.get("x", {})),
       json.dumps(res3.get("x"))[:300])

srv.shutdown()
passed = sum(1 for _, ok, _ in checks if ok)
print(f"{passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
