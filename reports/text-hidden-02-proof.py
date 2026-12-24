import hashlib, json, subprocess, os, shutil, threading
from http.server import BaseHTTPRequestHandler, HTTPServer

# TEXT-HIDDEN-02 live proof (real release binary, real Chrome, nobody).
# TEXT-HIDDEN-01 honest limits: (a) same-colour camouflage -- text
# colour == effective background colour, no other visible paint --
# and (b) text-indent bada negative jisse text box/viewport se bahar
# chala jaye, no other visible paint. Dono channel default discover
# + browse mein naam ke saath list hote the aur ghost par click/fill
# deliver ho jaata tha. Fix textGhost hisaab mein: exact computed
# colour equality, effective background ancestor chain se (bounded),
# gradient/image/semi-transparent background unknown = fail-open;
# indent geometry Range rects + clipping se. Visible border/shape/
# icon/pseudo/underline/shadow/placeholder/native/span-override wale
# keep-cases bane rahenge; includeHidden opt-in waisa hi.

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-text-hidden-02"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())

GHOST = "background:transparent;border:none;padding:14px 44px"
PAGE = f"""<!doctype html><html><head><title>Text Hidden 02</title>
<style>
#k-camo-before::before{{content:"\\2605";font-size:20px;color:rgb(200,120,0)}}
#k-camo-ph::placeholder{{color:rgb(0,0,255);opacity:1}}
</style></head><body>
<button id="hide" type="button">Hide now</button>
<button id="normal" type="button">Normal visible</button>
<button id="g-camo-own" type="button" aria-label="Ghost camo own" style="color:rgb(255,255,255);background:rgb(255,255,255);border:none;padding:14px 44px">Ghost camo own text</button>
<div style="background:rgb(10,20,30);display:inline-block"><button id="g-camo-anc" type="button" aria-label="Ghost camo ancestor" style="color:rgb(10,20,30);{GHOST}">Ghost camo ancestor text</button></div>
<a id="g-camo-link" href="#x" aria-label="Ghost camo link" style="color:rgb(255,255,255);text-decoration:none;display:inline-block;padding:14px 44px">Ghost camo link text</a>
<label for="g-camo-input">Ghost camo input label</label>
<input id="g-camo-input" name="g-camo-input" style="color:rgb(255,255,255);background:transparent;border:none;width:180px;height:28px">
<button id="g-camo-fill" type="button" aria-label="Ghost camo fill" style="color:rgb(0,0,0);-webkit-text-fill-color:rgb(255,255,255);background:rgb(255,255,255);border:none;padding:14px 44px">Ghost camo fill text</button>
<button id="g-indent-btn" type="button" aria-label="Ghost indent button" style="text-indent:-9999px;{GHOST}">Ghost indent button text</button>
<a id="g-indent-link" href="#y" aria-label="Ghost indent link" style="text-indent:-9999px;text-decoration:none;display:inline-block;padding:14px 44px">Ghost indent link text</a>
<label for="g-indent-input">Ghost indent input label</label>
<input id="g-indent-input" name="g-indent-input" style="text-indent:-9999px;background:transparent;border:none;width:180px;height:28px">
<button id="g-indent-clip" type="button" aria-label="Ghost indent clip" style="text-indent:-200px;text-align:left;overflow:hidden;width:120px;{GHOST}">Ghost indent clip text</button>
<button id="k-camo-border" type="button" style="color:rgb(255,255,255);background:rgb(255,255,255);border:2px solid rgb(0,0,0);padding:14px 44px">Border visible</button>
<div style="background:rgb(200,200,200);display:inline-block;padding:6px"><button id="k-camo-shape" type="button" style="color:rgb(255,255,255);background:rgb(255,255,255);border:none;padding:14px 44px">Shape visible</button></div>
<button id="k-camo-icon" type="button" aria-label="Camo icon button" style="color:rgb(255,255,255);background:rgb(255,255,255);border:none;padding:14px 44px"><svg width="24" height="24"><rect width="24" height="24" fill="rgb(0,128,0)"></rect></svg></button>
<button id="k-camo-before" type="button" aria-label="Camo star button" style="color:rgb(255,255,255);background:rgb(255,255,255);border:none;padding:14px 44px"></button>
<a id="k-camo-underline" href="#z" style="color:rgb(255,255,255);text-decoration:underline;text-decoration-color:rgb(0,0,0);display:inline-block;padding:14px 44px">Underline visible</a>
<button id="k-camo-shadow" type="button" style="color:rgb(255,255,255);background:rgb(255,255,255);border:none;text-shadow:0 0 2px rgb(0,0,0);padding:14px 44px">Shadow visible</button>
<button id="k-camo-span" type="button" style="color:rgb(255,255,255);background:rgb(255,255,255);border:none;padding:14px 44px"><span style="color:rgb(0,0,0)">Span visible</span></button>
<label for="k-camo-ph">Camo placeholder label</label>
<input id="k-camo-ph" name="k-camo-ph" placeholder="Search visible" style="color:rgb(255,255,255);background:transparent;border:none;width:180px;height:28px">
<label for="k-camo-native">Camo native label</label>
<input id="k-camo-native" name="k-camo-native" type="checkbox" style="color:rgb(255,255,255);background:rgb(255,255,255);width:24px;height:24px">
<div style="background:linear-gradient(rgb(255,255,255),rgb(0,0,0));display:inline-block"><button id="k-camo-gradient" type="button" style="color:rgb(255,255,255);{GHOST}">Gradient unknown</button></div>
<button id="k-near" type="button" style="color:rgb(220,220,220);background:rgb(255,255,255);border:none;padding:14px 44px">Near colour</button>
<button id="k-indent-icon" type="button" aria-label="Indent icon button" style="text-indent:-9999px;{GHOST}"><svg style="display:block" width="24" height="24"><rect width="24" height="24" fill="rgb(0,128,0)"></rect></svg></button>
<button id="k-indent-bg" type="button" style="text-indent:-9999px;background:rgb(20,90,200);border:none;padding:14px 44px">Indent bg visible</button>
<div style="margin-left:320px"><button id="k-indent-visible" type="button" style="text-indent:-200px;width:120px;{GHOST}">Indent text visible</button></div>
<a id="k-indent-inline" href="#w" style="text-indent:-9999px">Inline link visible</a>
<button id="t-btn" type="button">Target button</button>
<label for="t-input">Target input label</label>
<input id="t-input" name="t-input">
<button id="t-indent" type="button">Target indent</button>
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
  t.style.color = 'rgb(255,255,255)'; t.style.background = 'rgb(255,255,255)';
  t.style.border = 'none'; t.style.padding = '14px 44px';
  var i = document.getElementById('t-input');
  i.style.color = 'rgb(255,255,255)'; i.style.background = 'transparent';
  i.style.border = 'none';
  var d = document.getElementById('t-indent');
  d.style.textIndent = '-9999px'; d.style.background = 'transparent';
  d.style.border = 'none'; d.style.padding = '14px 44px';
}});
</script>
</body></html>"""

GHOSTS = ["g-camo-own", "g-camo-anc", "g-camo-link", "g-camo-input",
          "g-camo-fill", "g-indent-btn", "g-indent-link",
          "g-indent-input", "g-indent-clip"]
KEEPS = ["normal", "k-camo-border", "k-camo-shape", "k-camo-icon",
         "k-camo-before", "k-camo-underline", "k-camo-shadow",
         "k-camo-span", "k-camo-ph", "k-camo-native", "k-camo-gradient",
         "k-near", "k-indent-icon", "k-indent-bg", "k-indent-visible",
         "k-indent-inline"]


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
home = "/tmp/text-hidden-02-home"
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
s.close()

# Session 2: includeHidden opt-in -- ghosts wapas, fill/click chalega.
s = Session()
s.cmd(op="navigate", url=url, timeoutMs=30000)
d = s.cmd(op="discover", includeHidden=True)
refs = refs_by_id(d)
ck("includeHidden lists ghosts",
   all(refs.get(g) for g in GHOSTS),
   json.dumps(sorted(k for k in refs if k)))
r = s.cmd(op="fill", ref=refs.get("g-camo-input"), value="x")
ck("includeHidden camo ghost input fill ok", r.get("ok") is True,
   json.dumps(r)[:300])
r = s.cmd(op="fill", ref=refs.get("g-indent-input"), value="x")
ck("includeHidden indent ghost input fill ok", r.get("ok") is True,
   json.dumps(r)[:300])
r = s.cmd(op="click", ref=refs.get("g-camo-own"))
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
   and bool(refs.get("t-indent")) and bool(refs.get("hide")),
   json.dumps(sorted(k for k in refs if k)))
r = s.cmd(op="click", ref=refs.get("hide"))
ck("hide trigger click ok", r.get("ok") is True, json.dumps(r)[:300])
r = s.cmd(op="click", ref=refs.get("t-btn"))
ck("visible->camo button REF_CHANGED hidden",
   r.get("ok") is not True and err_code(r) == "REF_CHANGED"
   and "hidden" in changed(r), json.dumps(r)[:300])
r = s.cmd(op="fill", ref=refs.get("t-input"), value="x")
ck("visible->camo input REF_CHANGED hidden",
   r.get("ok") is not True and err_code(r) == "REF_CHANGED"
   and "hidden" in changed(r), json.dumps(r)[:300])
r = s.cmd(op="click", ref=refs.get("t-indent"))
ck("visible->indent button REF_CHANGED hidden",
   r.get("ok") is not True and err_code(r) == "REF_CHANGED"
   and "hidden" in changed(r), json.dumps(r)[:300])
x = s.cmd(op="extract", target="#out", mode="text")
blob = json.dumps(x)
ck("ghost targets received no click",
   "t-btn" not in blob and "t-indent" not in blob, blob[:300])
s.close()

passed = sum(1 for _, ok in checks if ok)
print(f"RESULT {passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
