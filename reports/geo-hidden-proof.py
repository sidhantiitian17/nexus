import hashlib, json, subprocess, os, shutil, threading
from http.server import BaseHTTPRequestHandler, HTTPServer

# GEO-HIDDEN-01 live proof (real release binary, real Chrome, nobody).
# Gap: geometry se gayab candidate naam ke saath list hota tha --
# far-above document (top:-10000 / translateY(-10000), sirf
# rect.right<-100 horizontal check tha), transform scaleX(0)/
# scaleY(0)/scale(0.001) (rect ek dim ~0, par consider sirf
# dono-dim-zero rokta tha), ancestor scale/translate, shadow host
# aur iframe par wahi. Hisaab: rect width ya height < 1px ghost;
# document-coord right/bottom < -100 ghost (rect + scroll, taaki
# scroll ke baad upar wala asal control bacha rahe); fixed
# ancestor/self ho toh viewport rect hi hisaab hai (scroll use
# document mein wapas nahi laata). includeHidden opt-in waisa hi.

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-geo-hidden"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())

PAGE = """<!doctype html><html><head><title>Geo Hidden</title></head><body>
<button id="hide" type="button">Hide now</button>
<button id="normal" type="button">Normal visible</button>
<a id="to-bottom" href="#bottom">To bottom</a>
<button id="k-fixed" type="button" style="position:fixed;top:0;right:0">Fixed kept</button>
<button id="g-top" type="button" aria-label="Ghost top" style="position:absolute;top:-10000px;left:10px">Ghost top text</button>
<button id="g-translate-y" type="button" aria-label="Ghost translate y" style="transform:translateY(-10000px)">Ghost translate y text</button>
<button id="g-fixed-top" type="button" aria-label="Ghost fixed top" style="position:fixed;top:-10000px;left:10px">Ghost fixed top text</button>
<button id="g-scale-x0" type="button" aria-label="Ghost scale x0" style="transform:scaleX(0)">Ghost scale x0 text</button>
<button id="g-scale-y0" type="button" aria-label="Ghost scale y0" style="transform:scaleY(0)">Ghost scale y0 text</button>
<button id="g-scale-tiny" type="button" aria-label="Ghost scale tiny" style="transform:scale(0.001)">Ghost scale tiny text</button>
<div style="transform:scaleX(0);display:inline-block"><button id="g-anc-scale" type="button" aria-label="Ghost ancestor scale">Ghost ancestor scale text</button></div>
<div style="position:absolute;top:-10000px;left:10px"><button id="g-anc-top" type="button" aria-label="Ghost ancestor top">Ghost ancestor top text</button></div>
<label for="g-input">Ghost scale input label</label>
<input id="g-input" name="g-input" style="transform:scaleX(0);width:180px;height:28px">
<a id="g-link" href="#x" aria-label="Ghost top link" style="position:absolute;top:-10000px;left:200px">Ghost top link text</a>
<div id="shadow-host" style="transform:scaleX(0);display:inline-block"></div>
<iframe id="ghost-frame" title="Ghost frame" style="transform:scaleX(0);width:220px;height:60px;border:none" srcdoc="&lt;button id='g-frame-btn' type='button'&gt;Ghost frame text&lt;/button&gt;"></iframe>
<button id="k-scale50" type="button" style="transform:scale(0.5)">Scale 50 kept</button>
<button id="k-flip" type="button" style="transform:scaleX(-1)">Flip kept</button>
<button id="k-rotate" type="button" style="transform:rotate(90deg)">Rotate kept</button>
<button id="k-peek" type="button" style="position:absolute;top:-50px;left:300px;height:40px">Peek kept</button>
<button id="k-thin" type="button" style="height:4px;padding:0 20px;font-size:3px">Thin kept</button>
<input id="k-checkbox" type="checkbox" aria-label="Checkbox kept" style="width:13px;height:13px">
<button id="t-btn" type="button">Target button</button>
<label for="t-input">Target input label</label>
<input id="t-input" name="t-input">
<div id="t-wrap" style="display:inline-block"><button id="t-anc" type="button">Target ancestor</button></div>
<div style="height:4000px"></div>
<button id="k-below" type="button">Below fold kept</button>
<div id="bottom">bottom</div>
<div id="out">none</div>
<script>
var host = document.getElementById('shadow-host');
var sr = host.attachShadow({mode: 'open'});
sr.innerHTML = "<button id='g-shadow-btn' type='button'>Ghost shadow text</button>";
var hits = {};
document.querySelectorAll('button,a').forEach(function(b){
  b.addEventListener('click', function(e){
    if (b.id !== 'to-bottom') e.preventDefault();
    hits[b.id] = (hits[b.id] || 0) + 1;
    document.getElementById('out').textContent = JSON.stringify(hits);
  });
});
document.getElementById('hide').addEventListener('click', function(){
  document.getElementById('t-btn').style.transform = 'scaleX(0)';
  var ti = document.getElementById('t-input');
  ti.style.position = 'absolute'; ti.style.top = '-10000px'; ti.style.left = '10px';
  document.getElementById('t-wrap').style.transform = 'translateY(-10000px)';
});
</script>
</body></html>"""

GHOSTS = ["g-top", "g-translate-y", "g-fixed-top", "g-scale-x0",
          "g-scale-y0", "g-scale-tiny", "g-anc-scale", "g-anc-top",
          "g-input", "g-link", "g-shadow-btn", "g-frame-btn"]
KEEPS = ["normal", "k-fixed", "k-scale50", "k-flip", "k-rotate",
         "k-peek", "k-thin", "k-checkbox", "k-below"]
BROWSE_KEEPS = ["normal", "k-scale50", "k-flip"]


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
home = "/tmp/geo-hidden-home"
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


# Session 1: default discover + scroll ke baad bhi asal control bacha.
s = Session()
r = s.cmd(op="navigate", url=url, timeoutMs=30000)
ck("navigate ok", r.get("ok") is True, json.dumps(r)[:200])
d = s.cmd(op="discover")
refs = refs_by_id(d)
for g in GHOSTS:
    ck(f"default discover ghost absent {g}", not refs.get(g),
       json.dumps(sorted(k for k in refs if k)))
for k in KEEPS:
    ck(f"default discover kept {k}", bool(refs.get(k)),
       json.dumps(sorted(x for x in refs if x)))
d = s.cmd(op="discover", browse=True)
brefs = refs_by_id(d)
ck("browse discover ghosts absent",
   all(not brefs.get(g) for g in GHOSTS),
   json.dumps(sorted(k for k in brefs if k)))
ck("browse discover keeps kept",
   all(brefs.get(k) for k in BROWSE_KEEPS),
   json.dumps(sorted(k for k in brefs if k)))
d = s.cmd(op="discover")
refs = refs_by_id(d)
r = s.cmd(op="click", ref=refs.get("to-bottom"))
ck("anchor scroll click ok", r.get("ok") is True, json.dumps(r)[:300])
d = s.cmd(op="discover")
refs2 = refs_by_id(d)
ck("after scroll top control still listed", bool(refs2.get("normal")),
   json.dumps(sorted(k for k in refs2 if k)))
ck("after scroll fixed kept listed", bool(refs2.get("k-fixed")),
   json.dumps(sorted(k for k in refs2 if k)))
ck("after scroll ghosts still absent",
   all(not refs2.get(g) for g in GHOSTS),
   json.dumps(sorted(k for k in refs2 if k)))
s.close()

# Session 2: includeHidden opt-in -- ghosts wapas, fill chalega.
s = Session()
s.cmd(op="navigate", url=url, timeoutMs=30000)
d = s.cmd(op="discover", includeHidden=True)
refs = refs_by_id(d)
ck("includeHidden lists ghosts",
   all(refs.get(g) for g in GHOSTS),
   json.dumps(sorted(k for k in refs if k)))
r = s.cmd(op="fill", ref=refs.get("g-input"), value="x")
ck("includeHidden scale ghost input fill ok", r.get("ok") is True,
   json.dumps(r)[:300])
r = s.cmd(op="click", ref=refs.get("g-scale-x0"))
ck("includeHidden ghost button not REF_CHANGED",
   err_code(r) != "REF_CHANGED", json.dumps(r)[:300])
s.close()

# Session 3: visible -> geo-ghost transition REF_CHANGED hidden.
s = Session()
s.cmd(op="navigate", url=url, timeoutMs=30000)
d = s.cmd(op="discover")
refs = refs_by_id(d)
ck("targets discovered visible",
   bool(refs.get("t-btn")) and bool(refs.get("t-input"))
   and bool(refs.get("t-anc")) and bool(refs.get("hide")),
   json.dumps(sorted(k for k in refs if k)))
r = s.cmd(op="click", ref=refs.get("hide"))
ck("hide trigger click ok", r.get("ok") is True, json.dumps(r)[:300])
r = s.cmd(op="click", ref=refs.get("t-btn"))
ck("visible->scaleX0 button REF_CHANGED hidden",
   r.get("ok") is not True and err_code(r) == "REF_CHANGED"
   and "hidden" in changed(r), json.dumps(r)[:300])
r = s.cmd(op="fill", ref=refs.get("t-input"), value="x")
ck("visible->top-offscreen input REF_CHANGED hidden",
   r.get("ok") is not True and err_code(r) == "REF_CHANGED"
   and "hidden" in changed(r), json.dumps(r)[:300])
r = s.cmd(op="click", ref=refs.get("t-anc"))
ck("visible->ancestor-translate button REF_CHANGED hidden",
   r.get("ok") is not True and err_code(r) == "REF_CHANGED"
   and "hidden" in changed(r), json.dumps(r)[:300])
x = s.cmd(op="extract", target="#out", mode="text")
blob = json.dumps(x)
ck("ghost targets received no click",
   "t-btn" not in blob and "t-anc" not in blob, blob[:300])
s.close()

passed = sum(1 for _, ok in checks if ok)
print(f"RESULT {passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
