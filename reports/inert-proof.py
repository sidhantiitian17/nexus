import hashlib, json, subprocess, os, shutil, threading
from http.server import BaseHTTPRequestHandler, HTTPServer

# INERT-01 live proof (real release binary, real Chrome, nobody).
# REVALIDATE-HIDDEN-01 honest limit: inert ancestor hisaab se bahar tha.
# Element khud ya composed ancestor (shadow host / frameElement samet)
# inert ho toh: (a) default discover use enabled control ki tarah list
# karta tha (modal ke peeche ka background + honeypot), (b) discover ke
# baad inert hue ref par fill chal sakta tha, (c) selector/role target
# inert input fill bhi chal sakta tha. Fix: inert hardHidden mein fold
# (default discover + browse bahar, includeHidden opt-in par wapas
# disabled:true ke saath), visible->inert REF_CHANGED (hidden+disabled),
# fill/press guard inert par disabled refusal. Modal dialog ke andar ke
# controls aur normal visible controls bane rahenge.

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-inert"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())

PAGE = """<!doctype html><html><head><title>Inert</title></head><body>
<button id="v1" type="button">Visible submit</button>
<div style="visibility:hidden"><button id="v2" style="visibility:visible" type="button">Visibility override</button></div>
<label for="v-input">Visible input label</label>
<input id="v-input" name="v-input">
<button id="i-self" type="button" inert>Inert self button</button>
<div inert><button id="i-wrap" type="button">Inert wrap button</button></div>
<button id="i-false" type="button" inert="false">Inert false button</button>
<div inert>
  <label for="i-input">Inert input label</label>
  <input id="i-input" name="i-input">
</div>
<div id="shadow-host" inert></div>
<div inert><iframe id="fr1" srcdoc="<button type='button'>Frame inert button</button>"></iframe></div>
<iframe id="fr2" inert srcdoc="<button type='button'>Frame self inert button</button>"></iframe>
<dialog id="dlg"><button id="dlg-btn" type="button">Dialog button</button></dialog>
<button id="open-modal" type="button">Open modal</button>
<button id="bg-btn" type="button">Background button</button>
<button id="make-inert" type="button">Make inert now</button>
<button id="t-btn" type="button">Transition button</button>
<div id="t-wrap">
  <label for="t-input">Transition input label</label>
  <input id="t-input" name="t-input">
</div>
<div id="out">none</div>
<script>
var hits = {};
document.querySelectorAll('button').forEach(function(b){
  b.addEventListener('click', function(){
    hits[b.id] = (hits[b.id] || 0) + 1;
    document.getElementById('out').textContent = JSON.stringify(hits);
  });
});
var host = document.getElementById('shadow-host');
var sr = host.attachShadow({mode:'open'});
sr.innerHTML = '<button id="i-shadow" type="button">Inert shadow button</button>';
document.getElementById('open-modal').addEventListener('click', function(){
  document.getElementById('dlg').showModal();
});
document.getElementById('make-inert').addEventListener('click', function(){
  document.getElementById('t-btn').setAttribute('inert', '');
  document.getElementById('t-wrap').setAttribute('inert', '');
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
home = "/tmp/inert-home"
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


def by_id(disc):
    return {e.get("id"): e for e in elements(disc)}


checks = []
def ck(name, cond, detail=""):
    checks.append((name, bool(cond)))
    print(("PASS" if cond else "FAIL"), name, detail if not cond else "")


def err_code(r):
    return (r.get("error") or {}).get("code")


def changed(r):
    return ((r.get("error") or {}).get("details") or {}).get("changed") or []


INERT_NAMES = ["Inert self button", "Inert wrap button",
               "Inert false button", "Inert input label",
               "Inert shadow button", "Frame inert button",
               "Frame self inert button"]
INERT_IDS = ["i-self", "i-wrap", "i-false", "i-input", "i-shadow"]

# Session 1: default discover inert bahar, visible/modal-trigger andar.
s = Session()
r = s.cmd(op="navigate", url=url, timeoutMs=30000)
ck("navigate ok", r.get("ok") is True, json.dumps(r)[:200])
d = s.cmd(op="discover")
blob = json.dumps(d)
els = by_id(d)
print("ids:", json.dumps([e.get("id") for e in elements(d)]))
for name in INERT_NAMES:
    ck(f"default discover inert '{name}' absent", name not in blob)
ck("no inert candidate ids",
   not (set(INERT_IDS) & set(els)), json.dumps(list(els)))
for want in ["Visible submit", "Visibility override",
             "Visible input label", "Open modal", "Background button"]:
    ck(f"visible '{want}' present", want in blob)
ck("visible button not disabled", els.get("v1", {}).get("disabled") is False,
   json.dumps(els.get("v1")))

# includeHidden opt-in: inert wapas, disabled:true honest.
d = s.cmd(op="discover", includeHidden=True)
els = by_id(d)
for i in INERT_IDS:
    ck(f"includeHidden lists {i} disabled:true",
       els.get(i, {}).get("disabled") is True, json.dumps(els.get(i)))
# Issued-inert ref: REF_CHANGED gate nahi, par action guard refuse kare
# (inert control kabhi act nahi; click hit-check pehle se rokta tha).
r = s.cmd(op="fill", ref=els.get("i-input", {}).get("ref"), value="x")
ck("issued-inert fill refused disabled, not REF_CHANGED",
   r.get("ok") is not True and err_code(r) != "REF_CHANGED"
   and "disabled" in json.dumps(r), json.dumps(r)[:300])
r = s.cmd(op="click", ref=els.get("i-self", {}).get("ref"))
ck("issued-inert click refused, not REF_CHANGED",
   r.get("ok") is not True and err_code(r) != "REF_CHANGED",
   json.dumps(r)[:300])

# Selector / role target inert fill refuse; click selector refuse.
r = s.cmd(op="fill", target="#i-input", value="y")
ck("selector inert fill refused disabled",
   r.get("ok") is not True and "disabled" in json.dumps(r),
   json.dumps(r)[:300])
r = s.cmd(op="fill", target={"role": "textbox", "name": "Inert input label"},
          value="y")
ck("role inert fill refused disabled",
   r.get("ok") is not True and "disabled" in json.dumps(r),
   json.dumps(r)[:300])
r = s.cmd(op="click", target="#i-self")
ck("selector inert click refused", r.get("ok") is not True,
   json.dumps(r)[:300])
# Press target inert input: refuse, key kahin na jaaye.
r = s.cmd(op="press", target="#i-input", key="a")
ck("press inert target refused disabled",
   r.get("ok") is not True and "disabled" in json.dumps(r),
   json.dumps(r)[:300])
# Press normal input chalega (false-positive guard).
r = s.cmd(op="press", target="#v-input", key="a")
ck("press visible target ok", r.get("ok") is True, json.dumps(r)[:300])
s.close()

# Session 2: visible -> inert transition REF_CHANGED hidden+disabled.
s = Session()
s.cmd(op="navigate", url=url, timeoutMs=30000)
d = s.cmd(op="discover")
els = by_id(d)
ck("transition targets discovered",
   bool(els.get("t-btn")) and bool(els.get("t-input"))
   and bool(els.get("make-inert")), json.dumps(list(els)))
r = s.cmd(op="click", ref=els.get("make-inert", {}).get("ref"))
ck("make-inert trigger click ok", r.get("ok") is True, json.dumps(r)[:300])
r = s.cmd(op="click", ref=els.get("t-btn", {}).get("ref"))
ck("visible->inert click REF_CHANGED hidden+disabled",
   r.get("ok") is not True and err_code(r) == "REF_CHANGED"
   and "hidden" in changed(r) and "disabled" in changed(r),
   json.dumps(r)[:300])
r = s.cmd(op="fill", ref=els.get("t-input", {}).get("ref"), value="z")
ck("visible->inert fill REF_CHANGED hidden+disabled",
   r.get("ok") is not True and err_code(r) == "REF_CHANGED"
   and "hidden" in changed(r) and "disabled" in changed(r),
   json.dumps(r)[:300])
r = s.cmd(op="click", ref=els.get("v1", {}).get("ref"))
ck("still-visible click ok after inert transition",
   r.get("ok") is True, json.dumps(r)[:300])
x = s.cmd(op="extract", target="#out", mode="text")
blob = json.dumps(x)
ck("inert transition button got no click", "t-btn" not in blob, blob[:300])
s.close()

# Session 3: modal dialog -- andar ka control present, background
# (browser-inert) absent. showModal ke baad discover.
s = Session()
s.cmd(op="navigate", url=url, timeoutMs=30000)
d = s.cmd(op="discover")
els = by_id(d)
r = s.cmd(op="click", ref=els.get("open-modal", {}).get("ref"))
ck("open modal click ok", r.get("ok") is True, json.dumps(r)[:300])
d = s.cmd(op="discover")
blob = json.dumps(d)
ck("modal dialog button present", "Dialog button" in blob, blob[:400])
ck("modal background button absent (browser inert)",
   "Background button" not in blob, blob[:400])
ck("modal background visible-submit absent",
   "Visible submit" not in blob, blob[:400])
s.close()

# Session 4: browse-mode discover inert bahar, visible andar; browse
# ref par visible->inert bhi REF_CHANGED.
s = Session()
s.cmd(op="navigate", url=url, timeoutMs=30000)
d = s.cmd(op="discover", browse=True)
blob = json.dumps(d)
els = by_id(d)
for name in ["Inert self button", "Inert wrap button",
             "Inert false button", "Inert input label"]:
    ck(f"browse inert '{name}' absent", name not in blob)
ck("browse visible present", "Visible submit" in blob, blob[:400])
if els.get("make-inert") and els.get("t-btn"):
    s.cmd(op="click", ref=els["make-inert"]["ref"])
    r = s.cmd(op="click", ref=els["t-btn"]["ref"])
    ck("browse visible->inert REF_CHANGED hidden",
       r.get("ok") is not True and err_code(r) == "REF_CHANGED"
       and "hidden" in changed(r), json.dumps(r)[:300])
else:
    ck("browse visible->inert REF_CHANGED hidden", False,
       json.dumps(list(els)))
s.close()

srv.shutdown()
passed = sum(1 for _, ok in checks if ok)
print(f"{passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
