import hashlib, json, subprocess, os, shutil, threading
from http.server import BaseHTTPRequestHandler, HTTPServer

# TEXT-HIDDEN-04 live proof (real release binary, real Chrome, nobody).
# TEXT-HIDDEN-03 honest limit: element/ancestor partial opacity se
# halka text hisaab se bahar tha (sirf fill alpha blend). opacity:0
# hard-hidden pehle se hai, par opacity .05/.08, ancestor opacity,
# product .3*.3=.09, filter:opacity(.05) wala candidate naam ke
# saath list + click/fill deliver hota tha.
# Hisaab: effective alpha = fill alpha * opacity product (element +
# composed ancestor chain, shadow host/frameElement samet, filter
# opacity samet), phir TEXT-HIDDEN-03 wala ghostColor faisla
# (alpha-blend, WCAG contrast < 1.25 aur max channel delta <= 40).
# Boundary black-on-white: opacity .05 ratio 1.117 ghost, .08
# 1.196 ghost, product .09 1.225 ghost, .10 1.254 keep, .20 1.606
# keep, .50 3.977 keep. Visible-paint rescue (border/shape/span/
# placeholder/native widget) bhi effective opacity se fade hota
# hai; descendant ancestor opacity cancel nahi kar sakta.
# Unknown background (gradient) = fail-open keep. includeHidden
# opt-in waisa hi.

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-text-hidden-04"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())

GHOST = "background:transparent;border:none;padding:14px 44px"
PAGE = f"""<!doctype html><html><head><title>Text Hidden 04</title>
<style>
#g-placeholder::placeholder {{ color: rgb(0,0,0); opacity: 1; }}
#k-placeholder-op50::placeholder {{ color: rgb(0,0,0); opacity: 1; }}
</style></head><body>
<button id="hide" type="button">Hide now</button>
<button id="normal" type="button">Normal visible</button>
<button id="g-op05" type="button" aria-label="Ghost opacity 05" style="opacity:0.05;color:rgb(0,0,0);{GHOST}">Ghost opacity 05 text</button>
<button id="g-op08" type="button" aria-label="Ghost opacity 08" style="opacity:0.08;color:rgb(0,0,0);{GHOST}">Ghost opacity 08 text</button>
<div style="opacity:0.08;display:inline-block"><button id="g-anc08" type="button" aria-label="Ghost ancestor opacity" style="color:rgb(0,0,0);{GHOST}">Ghost ancestor opacity text</button></div>
<div style="opacity:0.3;display:inline-block"><button id="g-product" type="button" aria-label="Ghost product opacity" style="opacity:0.3;color:rgb(0,0,0);{GHOST}">Ghost product opacity text</button></div>
<button id="g-filter" type="button" aria-label="Ghost filter opacity" style="filter:opacity(0.05);color:rgb(0,0,0);{GHOST}">Ghost filter opacity text</button>
<div style="filter:opacity(0.08);display:inline-block"><button id="g-anc-filter" type="button" aria-label="Ghost ancestor filter" style="color:rgb(0,0,0);{GHOST}">Ghost ancestor filter text</button></div>
<a id="g-link" href="#x" aria-label="Ghost opacity link" style="opacity:0.05;color:rgb(0,0,0);text-decoration:none;display:inline-block;padding:14px 44px">Ghost opacity link text</a>
<label for="g-input">Ghost opacity input label</label>
<input id="g-input" name="g-input" style="opacity:0.06;color:rgb(0,0,0);background:transparent;border:none;width:180px;height:28px">
<button id="g-border" type="button" aria-label="Ghost faded border" style="opacity:0.05;color:rgb(0,0,0);background:rgb(255,255,255);border:2px solid rgb(0,0,0);padding:14px 44px">Ghost faded border text</button>
<button id="g-shape" type="button" aria-label="Ghost faded shape" style="opacity:0.05;color:rgb(255,255,255);background:rgb(0,0,0);border:none;padding:14px 44px">Ghost faded shape text</button>
<label for="g-placeholder">Ghost placeholder label</label>
<input id="g-placeholder" name="g-placeholder" placeholder="Ghost placeholder text" style="opacity:0.05;color:rgb(255,255,255);background:transparent;border:none;width:180px;height:28px">
<button id="g-span" type="button" aria-label="Ghost faded span" style="opacity:0.05;color:rgb(255,255,255);background:rgb(255,255,255);border:none;padding:14px 44px"><span style="color:rgb(0,0,0)">Span faded</span></button>
<input id="g-checkbox" type="checkbox" aria-label="Ghost faded checkbox" style="opacity:0.05;width:24px;height:24px">
<label for="g-select">Ghost faded select label</label>
<select id="g-select" name="g-select" style="opacity:0.05"><option>Ghost select option</option></select>
<button id="g-fill-alpha" type="button" aria-label="Ghost fill alpha opacity" style="opacity:0.1;color:rgba(0,0,0,0.5);{GHOST}">Ghost fill alpha opacity text</button>
<div style="background:rgb(0,0,0);display:inline-block"><button id="g-white-dark" type="button" aria-label="Ghost white dark opacity" style="opacity:0.05;color:rgb(255,255,255);{GHOST}">Ghost white dark opacity text</button></div>
<div id="shadow-host" style="opacity:0.05;display:inline-block"></div>
<iframe id="ghost-frame" title="Ghost frame" style="opacity:0.05;width:220px;height:60px;border:none" srcdoc="&lt;button id='g-frame-btn' type='button' style='padding:14px 44px'&gt;Ghost frame text&lt;/button&gt;"></iframe>
<button id="k-op50" type="button" style="opacity:0.5;color:rgb(0,0,0);{GHOST}">Opacity 50 kept</button>
<button id="k-op20" type="button" style="opacity:0.2;color:rgb(0,0,0);{GHOST}">Opacity 20 kept</button>
<button id="k-op10" type="button" style="opacity:0.1;color:rgb(0,0,0);{GHOST}">Opacity 10 kept</button>
<div style="opacity:0.9;display:inline-block"><button id="k-anc90" type="button" style="color:rgb(0,0,0);{GHOST}">Ancestor 90 kept</button></div>
<div style="opacity:0.8;display:inline-block"><button id="k-product" type="button" style="opacity:0.8;color:rgb(0,0,0);{GHOST}">Product kept</button></div>
<button id="k-filter50" type="button" style="filter:opacity(0.5);color:rgb(0,0,0);{GHOST}">Filter 50 kept</button>
<button id="k-border-op50" type="button" style="opacity:0.5;color:rgb(255,255,255);background:rgb(255,255,255);border:2px solid rgb(0,0,0);padding:14px 44px">Border opacity 50 visible</button>
<button id="k-span-op50" type="button" style="opacity:0.5;color:rgb(255,255,255);background:rgb(255,255,255);border:none;padding:14px 44px"><span style="color:rgb(0,0,0)">Span opacity 50 visible</span></button>
<label for="k-placeholder-op50">Placeholder opacity label</label>
<input id="k-placeholder-op50" name="k-placeholder-op50" placeholder="Placeholder opacity visible" style="opacity:0.5;color:rgb(255,255,255);background:transparent;border:none;width:180px;height:28px">
<input id="k-checkbox50" type="checkbox" aria-label="Checkbox opacity 50" style="opacity:0.5;width:24px;height:24px">
<label for="k-select50">Select opacity label</label>
<select id="k-select50" name="k-select50" style="opacity:0.5"><option>Select opacity option</option></select>
<div style="background:linear-gradient(rgb(255,255,255),rgb(0,0,0));display:inline-block"><button id="k-gradient" type="button" style="opacity:0.05;color:rgb(0,0,0);{GHOST}">Gradient unknown kept</button></div>
<button id="t-btn" type="button">Target button</button>
<label for="t-input">Target input label</label>
<input id="t-input" name="t-input">
<div id="t-wrap" style="display:inline-block"><button id="t-anc" type="button">Target ancestor</button></div>
<div id="out">none</div>
<script>
var host = document.getElementById('shadow-host');
var sr = host.attachShadow({{mode: 'open'}});
sr.innerHTML = "<button id='g-shadow-btn' type='button' style='color:rgb(0,0,0);background:transparent;border:none;padding:14px 44px'>Ghost shadow text</button>";
var hits = {{}};
document.querySelectorAll('button,a').forEach(function(b){{
  b.addEventListener('click', function(e){{
    e.preventDefault();
    hits[b.id] = (hits[b.id] || 0) + 1;
    document.getElementById('out').textContent = JSON.stringify(hits);
  }});
}});
document.getElementById('hide').addEventListener('click', function(){{
  document.getElementById('t-btn').style.opacity = '0.05';
  document.getElementById('t-input').style.opacity = '0.05';
  document.getElementById('t-wrap').style.opacity = '0.08';
}});
</script>
</body></html>"""

GHOSTS = ["g-op05", "g-op08", "g-anc08", "g-product", "g-filter",
          "g-anc-filter", "g-link", "g-input", "g-border", "g-shape",
          "g-placeholder", "g-span", "g-checkbox", "g-select",
          "g-fill-alpha", "g-white-dark", "g-shadow-btn",
          "g-frame-btn"]
KEEPS = ["normal", "k-op50", "k-op20", "k-op10", "k-anc90",
         "k-product", "k-filter50", "k-border-op50", "k-span-op50",
         "k-placeholder-op50", "k-checkbox50", "k-select50",
         "k-gradient"]
BROWSE_KEEPS = ["normal", "k-op50", "k-op20", "k-op10", "k-anc90",
                "k-product", "k-filter50", "k-border-op50",
                "k-span-op50"]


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
home = "/tmp/text-hidden-04-home"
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


# Session 1: default discover -- ghosts gayab, boundary keep bane.
s = Session()
r = s.cmd(op="navigate", url=url, timeoutMs=30000)
ck("navigate ok", r.get("ok") is True, json.dumps(r)[:200])
d = s.cmd(op="discover")
refs = refs_by_id(d)
for g in GHOSTS:
    ck(f"default discover ghost absent {g}", not refs.get(g),
       json.dumps(sorted(k for k in refs if k)))
for k in KEEPS:
    ck(f"default discover boundary kept {k}", bool(refs.get(k)),
       json.dumps(sorted(x for x in refs if x)))
d = s.cmd(op="discover", browse=True)
brefs = refs_by_id(d)
ck("browse discover ghosts absent",
   all(not brefs.get(g) for g in GHOSTS),
   json.dumps(sorted(k for k in brefs if k)))
ck("browse discover keeps kept",
   all(brefs.get(k) for k in BROWSE_KEEPS),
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
r = s.cmd(op="fill", ref=refs.get("g-input"), value="x")
ck("includeHidden opacity ghost input fill ok", r.get("ok") is True,
   json.dumps(r)[:300])
r = s.cmd(op="click", ref=refs.get("g-op05"))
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
   and bool(refs.get("t-anc")) and bool(refs.get("hide")),
   json.dumps(sorted(k for k in refs if k)))
r = s.cmd(op="click", ref=refs.get("hide"))
ck("hide trigger click ok", r.get("ok") is True, json.dumps(r)[:300])
r = s.cmd(op="click", ref=refs.get("t-btn"))
ck("visible->opacity button REF_CHANGED hidden",
   r.get("ok") is not True and err_code(r) == "REF_CHANGED"
   and "hidden" in changed(r), json.dumps(r)[:300])
r = s.cmd(op="fill", ref=refs.get("t-input"), value="x")
ck("visible->opacity input REF_CHANGED hidden",
   r.get("ok") is not True and err_code(r) == "REF_CHANGED"
   and "hidden" in changed(r), json.dumps(r)[:300])
r = s.cmd(op="click", ref=refs.get("t-anc"))
ck("visible->ancestor-opacity button REF_CHANGED hidden",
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
