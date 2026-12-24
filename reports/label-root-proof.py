import hashlib, json, subprocess, os, shutil, threading
from http.server import BaseHTTPRequestHandler, HTTPServer

# LABEL-ROOT-01 live proof (real release binary, real Chrome, nobody).
# LABEL-HIDDEN-01 honest limit: labelVisible gated the <label> element
# itself only on display/visibility -- a label root hidden by
# opacity:0, clip-path, far-offscreen, zero-size overflow-hidden or
# aria-hidden leaked its whole text verbatim as the discover name.
# Hidden-root label text must never appear (placeholder/name fallback
# instead); visible labels and sr-only aria-labelledby must keep
# working. Fill-by-ref proves discover/revalidate agreement.

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-label-root"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())

C = lambda n: f"CANARY_{n}_9917"
HIDDEN = ["ROOT_OPACITY", "ROOT_CLIP", "ROOT_OFFSCREEN", "ROOT_ZEROSIZE",
          "ROOT_ARIAHIDDEN", "ROOT_WRAP_OPACITY", "ROOT_FONT0",
          "ROOT_TRANSPARENT"]
PAGE = f"""<!doctype html><html><head><title>Label Root</title></head><body>
<label for="a" style="opacity:0">{C('ROOT_OPACITY')}</label>
<input id="a" name="a" placeholder="Alpha fallback">
<label for="b" style="clip-path:inset(100%);display:inline-block">{C('ROOT_CLIP')}</label>
<input id="b" name="b" placeholder="Bravo fallback">
<label for="c" style="position:absolute;left:-9999px">{C('ROOT_OFFSCREEN')}</label>
<input id="c" name="c" placeholder="Charlie fallback">
<label for="d" style="width:0;height:0;overflow:hidden;display:inline-block">{C('ROOT_ZEROSIZE')}</label>
<input id="d" name="d" placeholder="Delta fallback">
<label for="e" aria-hidden="true">{C('ROOT_ARIAHIDDEN')}</label>
<input id="e" name="e" placeholder="Echo fallback">
<label style="opacity:0">{C('ROOT_WRAP_OPACITY')}
<input id="f" name="f" placeholder="Foxtrot fallback"></label>
<label for="g" style="font-size:0">{C('ROOT_FONT0')}</label>
<input id="g" name="g" placeholder="Golf fallback">
<label for="h" style="color:transparent">{C('ROOT_TRANSPARENT')}</label>
<input id="h" name="h" placeholder="Hotel fallback">
<label for="i">India visible</label><input id="i" name="i">
<span id="lblj" style="position:absolute;left:-9999px">Juliett aria</span>
<input id="j" name="j" aria-labelledby="lblj">
<button id="btn" type="button">Submit now</button>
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
home = "/tmp/label-root-home"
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


def elements(disc):
    els = disc.get("elements") or disc.get("result", {}).get("elements") or []
    if els:
        return els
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


res = run([{"id": "n", "op": "navigate", "url": url, "timeoutMs": 30000},
           {"id": "d", "op": "discover"}])
disc = res.get("d", {})
blob = json.dumps(disc)
els = elements(disc)
names = {e.get("id"): e.get("name") or e.get("label") for e in els}
print("names:", json.dumps(names))

checks = []
def ck(name, cond, detail=""):
    checks.append((name, bool(cond), detail))
    print(("PASS" if cond else "FAIL"), name, detail if not cond else "")

for h in HIDDEN:
    ck(f"hidden {h} absent", C(h) not in blob)
for want in ["Alpha fallback", "Bravo fallback", "Charlie fallback",
             "Delta fallback", "Echo fallback",
             "Golf fallback", "Hotel fallback", "India visible",
             "Juliett aria", "Submit now"]:
    ck(f"visible '{want}' present", want in blob)
# CANDIDATE-HIDDEN-01: wrapping label opacity:0 hai toh input khud
# ancestor-hidden candidate hai -- default discover mein nahi aayega
# (pehle Foxtrot fallback ke saath aata tha).
ck("wrap-opacity input filtered by candidate rule",
   "Foxtrot fallback" not in blob)

# Fill/click-by-ref in one session: revalidate name must agree.
a_ref = next((e.get("ref") for e in els if e.get("id") == "a"), None)
btn_ref = next((e.get("ref") for e in els if e.get("id") == "btn"), None)
ck("refs found", a_ref is not None and btn_ref is not None,
   f"a={a_ref} btn={btn_ref}")
if a_ref is not None and btn_ref is not None:
    res2 = run([{"id": "n", "op": "navigate", "url": url, "timeoutMs": 30000},
                {"id": "d", "op": "discover"},
                {"id": "f", "op": "fill", "ref": a_ref, "value": "hello"},
                {"id": "k", "op": "click", "ref": btn_ref},
                {"id": "x", "op": "extract", "target": "#out", "mode": "text"}])
    ck("fill by ref ok", res2.get("f", {}).get("ok") is True,
       json.dumps(res2.get("f"))[:300])
    ck("click by ref ok", res2.get("k", {}).get("ok") is True,
       json.dumps(res2.get("k"))[:300])
    ck("click effect visible", "clicked" in json.dumps(res2.get("x", {})),
       json.dumps(res2.get("x"))[:300])

srv.shutdown()
passed = sum(1 for _, ok, _ in checks if ok)
print(f"{passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
