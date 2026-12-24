import hashlib, json, subprocess, os, shutil, threading
from http.server import BaseHTTPRequestHandler, HTTPServer

# TEXT-HIDDEN-01 live proof (real release binary, real Chrome, nobody).
# INERT-01 honest limit: font-size:0 / transparent-text candidate
# (bada box, par koi visible paint nahi) default discover mein naam
# ke saath list hota tha aur click/fill bhi ho sakta tha -- invisible
# honeypot. Fix: text paint invisible (font-size:0 ya effective fill
# alpha-0) AND koi doosra visible paint nahi (background/border/
# outline/shadow/underline/pseudo/descendant/placeholder) toh
# candidateHidden. Visible shape/icon/override wale control bane
# rahenge; includeHidden opt-in waisa hi.

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-text-hidden"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())

GHOST = "background:transparent;border:none;padding:14px 44px"
PAGE = f"""<!doctype html><html><head><title>Text Hidden</title></head><body>
<button id="hide" type="button">Hide now</button>
<button id="normal" type="button">Normal visible</button>
<button id="g-font0" type="button" aria-label="Ghost font0" style="font-size:0;{GHOST}">Ghost font0 text</button>
<button id="g-trans" type="button" aria-label="Ghost transparent" style="color:transparent;{GHOST}">Ghost transparent text</button>
<button id="g-rgba" type="button" aria-label="Ghost rgba" style="color:rgba(0,0,0,0);{GHOST}">Ghost rgba text</button>
<button id="g-fill" type="button" aria-label="Ghost fill" style="color:rgb(0,0,0);-webkit-text-fill-color:transparent;{GHOST}">Ghost fill text</button>
<a id="g-link" href="#x" aria-label="Ghost link" style="color:transparent;text-decoration:none;display:inline-block;padding:14px 44px">Ghost link text</a>
<div style="font-size:0;color:transparent"><button id="g-anc" type="button" aria-label="Ghost ancestor" style="font-size:inherit;color:inherit;{GHOST}">Ghost ancestor text</button></div>
<label for="g-input">Ghost input label</label>
<input id="g-input" name="g-input" style="color:transparent;background:transparent;border:none;width:180px;height:28px">
<label for="g-input0">Ghost input0 label</label>
<input id="g-input0" name="g-input0" style="font-size:0;background:transparent;border:none;width:180px;height:28px">
<button id="k-shape" type="button" style="font-size:0;background:rgb(20,90,200);border:2px solid rgb(0,0,0);padding:14px 44px">Shape only</button>
<button id="k-bg" type="button" style="color:transparent;background:linear-gradient(rgb(200,30,30),rgb(120,10,10));border:none;padding:14px 44px">Bg only</button>
<button id="k-svg" type="button" aria-label="Icon button" style="font-size:0;color:transparent;{GHOST}"><svg width="24" height="24"><rect width="24" height="24" fill="rgb(0,128,0)"></rect></svg></button>
<button id="k-span-color" type="button" style="color:transparent;{GHOST}"><span style="color:rgb(0,0,0)">Span visible</span></button>
<button id="k-span-font" type="button" style="font-size:0;{GHOST}"><span style="font-size:15px">Span font visible</span></button>
<a id="k-underline" href="#y" style="color:transparent;text-decoration:underline;text-decoration-color:rgb(0,0,0);display:inline-block;padding:14px 44px">Underline visible</a>
<button id="k-shadow" type="button" style="color:transparent;text-shadow:0 0 2px rgb(0,0,0);{GHOST}">Shadow visible</button>
<style>#k-before::before{{content:"\\2605";font-size:20px;color:rgb(200,120,0)}}</style>
<button id="k-before" type="button" aria-label="Star button" style="font-size:0;color:transparent;{GHOST}"></button>
<label for="k-input">Field label</label>
<input id="k-input" name="k-input" style="color:transparent">
<label for="k-ph">Placeholder label</label>
<input id="k-ph" name="k-ph" placeholder="Search visible" style="color:transparent;background:transparent;border:none;width:180px;height:28px">
<button id="t-btn" type="button">Target button</button>
<label for="t-input">Target input label</label>
<input id="t-input" name="t-input">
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
  t.style.color = 'transparent'; t.style.background = 'transparent';
  t.style.border = 'none'; t.style.padding = '14px 44px';
  var i = document.getElementById('t-input');
  i.style.color = 'transparent'; i.style.background = 'transparent';
  i.style.border = 'none';
}});
</script>
</body></html>"""

GHOSTS = ["g-font0", "g-trans", "g-rgba", "g-fill", "g-link", "g-anc",
          "g-input", "g-input0"]
KEEPS = ["normal", "k-shape", "k-bg", "k-svg", "k-span-color",
         "k-span-font", "k-underline", "k-shadow", "k-before",
         "k-input", "k-ph"]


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
home = "/tmp/text-hidden-home"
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
# Browse-mode discover bhi ghosts nahi dega.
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
r = s.cmd(op="fill", ref=refs.get("g-input"), value="x")
ck("includeHidden ghost input fill ok", r.get("ok") is True,
   json.dumps(r)[:300])
r = s.cmd(op="click", ref=refs.get("g-font0"))
ck("includeHidden ghost button not REF_CHANGED",
   err_code(r) != "REF_CHANGED", json.dumps(r)[:300])
s.close()

# Session 3: visible -> text-ghost transition REF_CHANGED hidden.
s = Session()
s.cmd(op="navigate", url=url, timeoutMs=30000)
d = s.cmd(op="discover")
refs = refs_by_id(d)
ck("targets discovered visible",
   bool(refs.get("t-btn")) and bool(refs.get("t-input"))
   and bool(refs.get("hide")), json.dumps(sorted(k for k in refs if k)))
r = s.cmd(op="click", ref=refs.get("hide"))
ck("hide trigger click ok", r.get("ok") is True, json.dumps(r)[:300])
r = s.cmd(op="click", ref=refs.get("t-btn"))
ck("visible->text-ghost button REF_CHANGED hidden",
   r.get("ok") is not True and err_code(r) == "REF_CHANGED"
   and "hidden" in changed(r), json.dumps(r)[:300])
r = s.cmd(op="fill", ref=refs.get("t-input"), value="x")
ck("visible->text-ghost input REF_CHANGED hidden",
   r.get("ok") is not True and err_code(r) == "REF_CHANGED"
   and "hidden" in changed(r), json.dumps(r)[:300])
x = s.cmd(op="extract", target="#out", mode="text")
blob = json.dumps(x)
ck("ghost target received no click", "t-btn" not in blob, blob[:300])
s.close()

passed = sum(1 for _, ok in checks if ok)
print(f"RESULT {passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
