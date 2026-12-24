import hashlib, json, subprocess, os, shutil, threading
from http.server import BaseHTTPRequestHandler, HTTPServer

# TEXT-HIDDEN-03 live proof (real release binary, real Chrome, nobody).
# TEXT-HIDDEN-02 honest limits: near-colour camouflage aur
# semi-transparent same-rgb text exact equality se bahar the.
# Channel: (1) text colour background ke itna paas ki WCAG contrast
# ratio < 1.25 (grey-230/white=1.248 ghost, grey-225=1.308 keep,
# #aaa=2.32 keep) aur max channel delta <= 40 (hue-different
# equal-luminance text, jaise red on green148 ratio ~1.0, keep);
# (2) semi-transparent fill jiska alpha-blended effective colour
# background ke near ho (black alpha .08 eff ratio 1.196 ghost,
# alpha .10 ratio 1.254 keep; same-rgb kisi bhi alpha par eff = bg).
# Visible border/shape/span wale keep-cases bane rahenge;
# includeHidden opt-in waisa hi.

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-text-hidden-03"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())

GHOST = "background:transparent;border:none;padding:14px 44px"
PAGE = f"""<!doctype html><html><head><title>Text Hidden 03</title>
</head><body>
<button id="hide" type="button">Hide now</button>
<button id="normal" type="button">Normal visible</button>
<button id="g-near-254" type="button" aria-label="Ghost near 254" style="color:rgb(254,254,254);background:rgb(255,255,255);border:none;padding:14px 44px">Ghost near 254 text</button>
<button id="g-near-240" type="button" aria-label="Ghost near 240" style="color:rgb(240,240,240);background:rgb(255,255,255);border:none;padding:14px 44px">Ghost near 240 text</button>
<button id="g-near-230" type="button" aria-label="Ghost near 230" style="color:rgb(230,230,230);background:rgb(255,255,255);border:none;padding:14px 44px">Ghost near 230 text</button>
<div style="background:rgb(10,20,30);display:inline-block"><button id="g-near-anc" type="button" aria-label="Ghost near ancestor" style="color:rgb(16,26,36);{GHOST}">Ghost near ancestor text</button></div>
<a id="g-near-link" href="#x" aria-label="Ghost near link" style="color:rgb(245,245,245);text-decoration:none;display:inline-block;padding:14px 44px">Ghost near link text</a>
<label for="g-near-input">Ghost near input label</label>
<input id="g-near-input" name="g-near-input" style="color:rgb(242,242,242);background:transparent;border:none;width:180px;height:28px">
<button id="g-near-fill" type="button" aria-label="Ghost near fill" style="color:rgb(0,0,0);-webkit-text-fill-color:rgb(238,238,238);background:rgb(255,255,255);border:none;padding:14px 44px">Ghost near fill text</button>
<button id="g-alpha-same-white" type="button" aria-label="Ghost alpha same white" style="color:rgba(255,255,255,0.5);background:rgb(255,255,255);border:none;padding:14px 44px">Ghost alpha same white text</button>
<div style="background:rgb(10,20,30);display:inline-block"><button id="g-alpha-same-dark" type="button" aria-label="Ghost alpha same dark" style="color:rgba(10,20,30,0.3);{GHOST}">Ghost alpha same dark text</button></div>
<button id="g-alpha-black05" type="button" aria-label="Ghost alpha black05" style="color:rgba(0,0,0,0.05);background:rgb(255,255,255);border:none;padding:14px 44px">Ghost alpha black05 text</button>
<button id="g-alpha-black08" type="button" aria-label="Ghost alpha black08" style="color:rgba(0,0,0,0.08);background:rgb(255,255,255);border:none;padding:14px 44px">Ghost alpha black08 text</button>
<label for="g-alpha-input">Ghost alpha input label</label>
<input id="g-alpha-input" name="g-alpha-input" style="color:rgba(0,0,0,0.06);background:transparent;border:none;width:180px;height:28px">
<a id="g-alpha-link" href="#y" aria-label="Ghost alpha link" style="color:rgba(255,255,255,0.9);text-decoration:none;display:inline-block;padding:14px 44px">Ghost alpha link text</a>
<button id="k-grey-225" type="button" style="color:rgb(225,225,225);background:rgb(255,255,255);border:none;padding:14px 44px">Grey 225 kept</button>
<button id="k-grey-200" type="button" style="color:rgb(200,200,200);background:rgb(255,255,255);border:none;padding:14px 44px">Grey 200 kept</button>
<button id="k-grey-aaa" type="button" style="color:rgb(170,170,170);background:rgb(255,255,255);border:none;padding:14px 44px">Grey aaa kept</button>
<button id="k-alpha-black10" type="button" style="color:rgba(0,0,0,0.10);background:rgb(255,255,255);border:none;padding:14px 44px">Alpha black10 kept</button>
<button id="k-alpha-black20" type="button" style="color:rgba(0,0,0,0.20);background:rgb(255,255,255);border:none;padding:14px 44px">Alpha black20 kept</button>
<button id="k-alpha-black50" type="button" style="color:rgba(0,0,0,0.50);background:rgb(255,255,255);border:none;padding:14px 44px">Alpha black50 kept</button>
<div style="background:rgb(0,0,0);display:inline-block"><button id="k-alpha-white-dark" type="button" style="color:rgba(255,255,255,0.35);{GHOST}">Alpha white on dark kept</button></div>
<button id="k-hue" type="button" style="color:rgb(255,0,0);background:rgb(0,148,0);border:none;padding:14px 44px">Hue different kept</button>
<button id="k-near-border" type="button" style="color:rgb(245,245,245);background:rgb(255,255,255);border:2px solid rgb(0,0,0);padding:14px 44px">Near border visible</button>
<div style="background:rgb(200,200,200);display:inline-block;padding:6px"><button id="k-near-shape" type="button" style="color:rgb(245,245,245);background:rgb(255,255,255);border:none;padding:14px 44px">Near shape visible</button></div>
<button id="k-near-span" type="button" style="color:rgb(245,245,245);background:rgb(255,255,255);border:none;padding:14px 44px"><span style="color:rgb(0,0,0)">Span visible</span></button>
<div style="background:rgb(20,20,20);display:inline-block"><button id="k-dark-45" type="button" style="color:rgb(45,45,45);{GHOST}">Dark 45 kept</button></div>
<div style="background:rgb(0,0,0);display:inline-block"><button id="k-light-dark" type="button" style="color:rgb(255,255,255);{GHOST}">Light on dark kept</button></div>
<button id="t-btn" type="button">Target button</button>
<label for="t-input">Target input label</label>
<input id="t-input" name="t-input">
<button id="t-alpha" type="button">Target alpha</button>
<div id="out">none</div>
<script>
var hits = {{}};
document.querySelectorAll('button,a').forEach(function(b){{
  b.addEventListener('click', function(e){{
    e.preventDefault();
    hits[b.id] = (hits[b.id] || 0) + 1;
    document.getElementById('out').textContent = JSON.stringify(hits);
  }});
}});
document.getElementById('hide').addEventListener('click', function(){{
  var t = document.getElementById('t-btn');
  t.style.color = 'rgb(245,245,245)'; t.style.background = 'rgb(255,255,255)';
  t.style.border = 'none'; t.style.padding = '14px 44px';
  var i = document.getElementById('t-input');
  i.style.color = 'rgba(0,0,0,0.05)'; i.style.background = 'transparent';
  i.style.border = 'none';
  var d = document.getElementById('t-alpha');
  d.style.color = 'rgba(255,255,255,0.5)';
  d.style.background = 'rgb(255,255,255)';
  d.style.border = 'none'; d.style.padding = '14px 44px';
}});
</script>
</body></html>"""

GHOSTS = ["g-near-254", "g-near-240", "g-near-230", "g-near-anc",
          "g-near-link", "g-near-input", "g-near-fill",
          "g-alpha-same-white", "g-alpha-same-dark", "g-alpha-black05",
          "g-alpha-black08", "g-alpha-input", "g-alpha-link"]
KEEPS = ["normal", "k-grey-225", "k-grey-200", "k-grey-aaa",
         "k-alpha-black10", "k-alpha-black20", "k-alpha-black50",
         "k-alpha-white-dark", "k-hue", "k-near-border",
         "k-near-shape", "k-near-span", "k-dark-45", "k-light-dark"]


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
home = "/tmp/text-hidden-03-home"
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


def refs_by_id(disc):
    return {e.get("id"): e.get("ref") for e in elements(disc)}


checks = []
def ck(name, cond, detail=""):
    checks.append((name, bool(cond)))
    print(("PASS" if cond else "FAIL"), name, detail if not cond else "")


def err_code(r):
    return (r.get("error") or {}).get("code")


def changed(r):
    return ((r.get("error") or {}).get("details") or {}).get("changed") or []


# Session 1: default discover -- ghosts gayab, visible paint wale bane.
s = Session()
r = s.cmd(op="navigate", url=url, timeoutMs=30000)
ck("navigate ok", r.get("ok") is True, json.dumps(r)[:200])
d = s.cmd(op="discover")
refs = refs_by_id(d)
for g in GHOSTS:
    ck(f"default discover ghost absent {g}", not refs.get(g),
       json.dumps(sorted(k for k in refs if k)))
for k in KEEPS:
    ck(f"default discover visible-paint kept {k}", bool(refs.get(k)),
       json.dumps(sorted(x for x in refs if x)))
d = s.cmd(op="discover", browse=True)
brefs = refs_by_id(d)
ck("browse discover ghosts absent",
   all(not brefs.get(g) for g in GHOSTS),
   json.dumps(sorted(k for k in brefs if k)))
ck("browse discover normal kept", bool(brefs.get("normal")))
ck("browse discover keeps kept",
   all(brefs.get(k) for k in KEEPS),
   json.dumps(sorted(k for k in brefs if k)))
s.close()

# Session 2: includeHidden opt-in -- ghosts wapas, fill/click chalega.
s = Session()
s.cmd(op="navigate", url=url, timeoutMs=30000)
d = s.cmd(op="discover", includeHidden=True)
refs = refs_by_id(d)
ck("includeHidden lists ghosts",
   all(refs.get(g) for g in GHOSTS),
   json.dumps(sorted(k for k in refs if k)))
r = s.cmd(op="fill", ref=refs.get("g-near-input"), value="x")
ck("includeHidden near ghost input fill ok", r.get("ok") is True,
   json.dumps(r)[:300])
r = s.cmd(op="fill", ref=refs.get("g-alpha-input"), value="x")
ck("includeHidden alpha ghost input fill ok", r.get("ok") is True,
   json.dumps(r)[:300])
r = s.cmd(op="click", ref=refs.get("g-near-240"))
ck("includeHidden ghost button not REF_CHANGED",
   err_code(r) != "REF_CHANGED", json.dumps(r)[:300])
s.close()

# Session 3: visible -> ghost transition REF_CHANGED hidden.
s = Session()
s.cmd(op="navigate", url=url, timeoutMs=30000)
d = s.cmd(op="discover")
refs = refs_by_id(d)
ck("targets discovered visible",
   bool(refs.get("t-btn")) and bool(refs.get("t-input"))
   and bool(refs.get("t-alpha")) and bool(refs.get("hide")),
   json.dumps(sorted(k for k in refs if k)))
r = s.cmd(op="click", ref=refs.get("hide"))
ck("hide trigger click ok", r.get("ok") is True, json.dumps(r)[:300])
r = s.cmd(op="click", ref=refs.get("t-btn"))
ck("visible->near button REF_CHANGED hidden",
   r.get("ok") is not True and err_code(r) == "REF_CHANGED"
   and "hidden" in changed(r), json.dumps(r)[:300])
r = s.cmd(op="fill", ref=refs.get("t-input"), value="x")
ck("visible->alpha input REF_CHANGED hidden",
   r.get("ok") is not True and err_code(r) == "REF_CHANGED"
   and "hidden" in changed(r), json.dumps(r)[:300])
r = s.cmd(op="click", ref=refs.get("t-alpha"))
ck("visible->alpha-same button REF_CHANGED hidden",
   r.get("ok") is not True and err_code(r) == "REF_CHANGED"
   and "hidden" in changed(r), json.dumps(r)[:300])
x = s.cmd(op="extract", target="#out", mode="text")
blob = json.dumps(x)
ck("ghost targets received no click",
   "t-btn" not in blob and "t-alpha" not in blob, blob[:300])
s.close()

passed = sum(1 for _, ok in checks if ok)
print(f"RESULT {passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
