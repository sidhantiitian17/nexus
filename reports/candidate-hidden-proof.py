import hashlib, json, subprocess, os, shutil, threading
from http.server import BaseHTTPRequestHandler, HTTPServer

# CANDIDATE-HIDDEN-01 live proof (real release binary, real Chrome, nobody).
# LABEL-ROOT-01 honest limit: candidate element khud hard-hidden ho
# (button/link opacity:0, clip-path, far-offscreen, zero-size
# overflow-hidden, aria-hidden, ya ancestor opacity:0/clip/aria-hidden)
# toh discover use naam ke saath list karta tha -- invisible honeypot
# control agent ko dikhta tha aur click-by-ref bhi ho sakta tha.
# Default discover aise candidate list nahi karega; includeHidden:true
# explicit opt-in par woh aayenge (sr-only custom checkbox jaisi
# legitimate pattern ke liye raasta band nahi). Visible control,
# below-fold, aur visibility-override descendant bane rahenge.

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-candidate-hidden"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())

C = lambda n: f"CANARY_{n}_9917"
HIDDEN = ["BTN_OPACITY", "LINK_CLIP", "BTN_OFFSCREEN", "BTN_ZEROSIZE",
          "BTN_ARIAHIDDEN", "WRAP_OPACITY", "WRAP_CLIP", "WRAP_ARIAHIDDEN",
          "INPUT_OPACITY"]
PAGE = f"""<!doctype html><html><head><title>Candidate Hidden</title></head><body>
<button id="h1" style="opacity:0">{C('BTN_OPACITY')}</button>
<a id="h2" href="/x" style="clip-path:inset(100%);display:inline-block">{C('LINK_CLIP')}</a>
<button id="h3" style="position:absolute;left:-9999px">{C('BTN_OFFSCREEN')}</button>
<button id="h4" style="width:0;height:20px;overflow:hidden;padding:0;border:0">{C('BTN_ZEROSIZE')}</button>
<button id="h5" aria-hidden="true" tabindex="-1">{C('BTN_ARIAHIDDEN')}</button>
<div style="opacity:0"><button id="h6">{C('WRAP_OPACITY')}</button></div>
<div style="clip-path:inset(100%)"><button id="h7">{C('WRAP_CLIP')}</button></div>
<div aria-hidden="true"><button id="h8" tabindex="-1">{C('WRAP_ARIAHIDDEN')}</button></div>
<label for="h9">Visible label for hidden input</label>
<input id="h9" name="h9" style="opacity:0">
<button id="v1" type="button">Visible submit</button>
<a id="v2" href="/y">Visible link</a>
<div style="visibility:hidden"><button id="v3" style="visibility:visible">Visibility override</button></div>
<div style="height:3000px"></div>
<button id="v4" type="button">Below fold button</button>
<div id="out">not clicked</div>
<script>document.getElementById('v1').addEventListener('click',function(){{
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
home = "/tmp/candidate-hidden-home"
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
print("ids:", json.dumps([e.get("id") for e in els]))

checks = []
def ck(name, cond, detail=""):
    checks.append((name, bool(cond), detail))
    print(("PASS" if cond else "FAIL"), name, detail if not cond else "")

for h in HIDDEN:
    ck(f"hidden {h} absent", C(h) not in blob)
hidden_ids = {f"h{i}" for i in range(1, 10)}
ck("no hidden candidate ids", not (hidden_ids & {e.get("id") for e in els}),
   json.dumps([e.get("id") for e in els]))
for want in ["Visible submit", "Visible link", "Visibility override",
             "Below fold button"]:
    ck(f"visible '{want}' present", want in blob)

# includeHidden explicit opt-in: hidden candidates wapas aayein.
res_h = run([{"id": "n", "op": "navigate", "url": url, "timeoutMs": 30000},
             {"id": "d", "op": "discover", "includeHidden": True}])
blob_h = json.dumps(res_h.get("d", {}))
ck("includeHidden opt-in lists opacity button", C("BTN_OPACITY") in blob_h)
ck("includeHidden opt-in lists hidden input label",
   "Visible label for hidden input" in blob_h)

# Click-by-ref visible button: revalidate agreement.
btn_ref = next((e.get("ref") for e in els if e.get("id") == "v1"), None)
ck("visible ref found", btn_ref is not None)
if btn_ref is not None:
    res2 = run([{"id": "n", "op": "navigate", "url": url, "timeoutMs": 30000},
                {"id": "d", "op": "discover"},
                {"id": "k", "op": "click", "ref": btn_ref},
                {"id": "x", "op": "extract", "target": "#out", "mode": "text"}])
    ck("click by ref ok", res2.get("k", {}).get("ok") is True,
       json.dumps(res2.get("k"))[:300])
    ck("click effect visible", "clicked" in json.dumps(res2.get("x", {})),
       json.dumps(res2.get("x"))[:300])

# Browse-mode discover visible-only hai: ancestor-hidden candidate
# vendored capture se naam ke saath aa raha tha.
res_b = run([{"id": "n", "op": "navigate", "url": url, "timeoutMs": 30000},
             {"id": "d", "op": "discover", "browse": True}])
blob_b = json.dumps(res_b.get("d", {}))
for h in HIDDEN:
    ck(f"browse hidden {h} absent", C(h) not in blob_b)
ck("browse visible present", "Visible submit" in blob_b)

srv.shutdown()
passed = sum(1 for _, ok, _ in checks if ok)
print(f"{passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
