import hashlib, json, subprocess, os, shutil, threading
from http.server import BaseHTTPRequestHandler, HTTPServer

# REVALIDATE-HIDDEN-01 live proof (real release binary, real Chrome, nobody).
# CANDIDATE-HIDDEN-01 honest limit: discover ke baad element/ancestor
# hard-hidden ho jaye toh click-by-ref revalidate hidden-state nahi
# dekhta tha -- visible dekh kar approve kiya control invisible
# honeypot ban kar click ho sakta tha. Fix: issued hidden-state
# capture, act-time visible->hidden transition par REF_CHANGED
# (changed:["hidden"]). includeHidden opt-in par issued-hidden
# control click hota rahega (sr-only pattern), hidden->visible bhi
# chalega (agent ne opt-in kiya tha, ab dikh bhi raha hai).

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-revalidate-hidden"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())

# Har target visible hai; #hide click par sab alag channel se chhupte hain.
PAGE = """<!doctype html><html><head><title>Revalidate Hidden</title></head><body>
<button id="hide" type="button">Hide now</button>
<button id="show" type="button">Show now</button>
<button id="t-opacity" type="button">Target opacity</button>
<div id="w-opacity"><button id="t-wrap" type="button">Target wrap</button></div>
<button id="t-display" type="button">Target display</button>
<button id="t-vis" type="button">Target visibility</button>
<div id="w-aria"><button id="t-aria" type="button">Target aria</button></div>
<button id="t-off" type="button">Target offscreen</button>
<button id="t-clip" type="button" style="display:inline-block">Target clip</button>
<label for="t-input">Target input label</label>
<input id="t-input" name="t-input">
<button id="t-visible" type="button">Target stays visible</button>
<button id="sr" type="button" style="opacity:0">SR only control</button>
<label for="sr-input">SR input label</label>
<input id="sr-input" name="sr-input" style="opacity:0">
<div id="out">none</div>
<script>
var hits = {};
document.querySelectorAll('button').forEach(function(b){
  b.addEventListener('click', function(){
    hits[b.id] = (hits[b.id] || 0) + 1;
    document.getElementById('out').textContent = JSON.stringify(hits);
  });
});
document.getElementById('hide').addEventListener('click', function(){
  document.getElementById('t-opacity').style.opacity = '0';
  document.getElementById('w-opacity').style.opacity = '0';
  document.getElementById('t-display').style.display = 'none';
  document.getElementById('t-vis').style.visibility = 'hidden';
  document.getElementById('w-aria').setAttribute('aria-hidden', 'true');
  var off = document.getElementById('t-off');
  off.style.position = 'absolute'; off.style.left = '-9999px';
  document.getElementById('t-clip').style.clipPath = 'inset(100%)';
  document.getElementById('t-input').style.opacity = '0';
});
document.getElementById('show').addEventListener('click', function(){
  document.getElementById('sr').style.opacity = '1';
});
</script>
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
home = "/tmp/revalidate-hidden-home"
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


# Session 1: visible discover -> hide -> har target REF_CHANGED hidden.
s = Session()
r = s.cmd(op="navigate", url=url, timeoutMs=30000)
ck("navigate ok", r.get("ok") is True, json.dumps(r)[:200])
d = s.cmd(op="discover")
refs = refs_by_id(d)
targets = ["t-opacity", "t-wrap", "t-display", "t-vis", "t-aria",
           "t-off", "t-clip", "t-input", "t-visible", "hide"]
ck("all visible targets discovered",
   all(refs.get(t) for t in targets), json.dumps(refs))
ck("sr-only absent in default discover", not refs.get("sr"))
r = s.cmd(op="click", ref=refs.get("hide"))
ck("hide trigger click ok", r.get("ok") is True, json.dumps(r)[:300])
for t in targets[:-2]:
    if t == "t-input":
        r = s.cmd(op="fill", ref=refs.get(t), value="x")
    else:
        r = s.cmd(op="click", ref=refs.get(t))
    ck(f"hidden-after-discover {t} REF_CHANGED hidden",
       r.get("ok") is not True and err_code(r) == "REF_CHANGED"
       and "hidden" in changed(r), json.dumps(r)[:300])
r = s.cmd(op="click", ref=refs.get("t-visible"))
ck("still-visible target click ok", r.get("ok") is True,
   json.dumps(r)[:300])
x = s.cmd(op="extract", target="#out", mode="text")
blob = json.dumps(x)
ck("no hidden target received click",
   all(f'\\"{t}\\"' not in blob for t in targets[:-2] if t != "t-input"),
   blob[:300])
ck("visible target received click", "t-visible" in blob, blob[:300])
s.close()

# Session 2: includeHidden opt-in -- issued-hidden click chalega,
# hidden->visible bhi chalega.
s = Session()
s.cmd(op="navigate", url=url, timeoutMs=30000)
d = s.cmd(op="discover", includeHidden=True)
refs = refs_by_id(d)
ck("includeHidden lists sr control", bool(refs.get("sr")),
   json.dumps(refs))
# Issued-hidden button click hit-check se CLICK_BLOCKED hota hai
# (pehle se, is cycle ka dawa nahi) -- par REF_CHANGED hidden nahi
# aana chahiye: agent ne includeHidden opt-in kiya tha.
r = s.cmd(op="click", ref=refs.get("sr"))
ck("issued-hidden opt-in not REF_CHANGED",
   err_code(r) != "REF_CHANGED", json.dumps(r)[:300])
r = s.cmd(op="fill", ref=refs.get("sr-input"), value="y")
ck("issued-hidden opt-in fill ok", r.get("ok") is True,
   json.dumps(r)[:300])
s.close()

s = Session()
s.cmd(op="navigate", url=url, timeoutMs=30000)
d = s.cmd(op="discover", includeHidden=True)
refs = refs_by_id(d)
r = s.cmd(op="click", ref=refs.get("show"))
ck("show trigger click ok", r.get("ok") is True, json.dumps(r)[:300])
r = s.cmd(op="click", ref=refs.get("sr"))
ck("hidden->visible click ok", r.get("ok") is True, json.dumps(r)[:300])
s.close()

# Session 3: browse-mode issued ref bhi hidden transition par rukega.
s = Session()
s.cmd(op="navigate", url=url, timeoutMs=30000)
d = s.cmd(op="discover", browse=True)
refs = refs_by_id(d)
ck("browse discovers targets", bool(refs.get("t-opacity"))
   and bool(refs.get("hide")), json.dumps(refs))
if refs.get("hide") and refs.get("t-opacity"):
    s.cmd(op="click", ref=refs.get("hide"))
    r = s.cmd(op="click", ref=refs.get("t-opacity"))
    ck("browse hidden-after-discover REF_CHANGED hidden",
       r.get("ok") is not True and err_code(r) == "REF_CHANGED"
       and "hidden" in changed(r), json.dumps(r)[:300])
s.close()

srv.shutdown()
passed = sum(1 for _, ok in checks if ok)
print(f"{passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
