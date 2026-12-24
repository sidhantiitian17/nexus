import json, subprocess, os, shutil, threading, sys, time
from http.server import BaseHTTPRequestHandler, HTTPServer

# BLIND-WIZARD-LOGIN-01 live proof (real release binary, real Chrome, nobody).
# Sealed blind-50 mein login 0/5 + wizard 0/5 the: examiner ko secretRef
# aur discover-ref bataya hi nahi gaya tha. Ye proof sirf wohi raasta
# istemal karta hai jo ek blind agent ko product se khud milna chahiye:
#   1. JSONL {"op":"help"} se ops contract (discover->ref, secretRef,
#      har step ke baad rediscover) bina Chrome launch kiye.
#   2. `nexus help ops` CLI topic wahi contract.
#   3. Wizard: bina id wale Next/Finish buttons, sirf discover ref se.
#   4. Login: bina id username/password; discover sensitive flag bataye,
#      plain fill refuse + nextStep secretRef, phir secretRef fill +
#      bina-id submit button ref se. Secret value kisi reply mein nahi.

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-blind-wizard-login"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)

WIZARD = """<!doctype html><html><body>
<div class="step"><label>Full name <input type="text"></label>
<button>Next</button></div>
<div class="step" style="display:none"><label>City <input type="text"></label>
<button>Back</button><button>Next</button></div>
<div class="step" style="display:none"><p>Review</p>
<button>Back</button><button>Finish</button></div>
<div id="status">step1</div>
<script>
const steps=[...document.querySelectorAll('.step')];let cur=0;
function show(n){steps.forEach((s,i)=>s.style.display=i===n?'':'none');cur=n;
 document.getElementById('status').textContent='step'+(n+1);}
document.querySelectorAll('button').forEach(b=>b.onclick=()=>{
 const t=b.textContent.trim();
 if(t==='Next')show(cur+1); else if(t==='Back')show(cur-1);
 else if(t==='Finish')document.getElementById('status').textContent='wizard-done';});
</script></body></html>"""

LOGIN = """<!doctype html><html><body>
<form><label>Username <input type="text" autocomplete="username"></label>
<label>Password <input type="password" autocomplete="current-password"></label>
<label>Code <input type="text" autocomplete="one-time-code"></label>
<button type="submit">Sign in</button></form>
<div id="status">idle</div>
<script>
document.querySelector('form').onsubmit=(e)=>{e.preventDefault();
 const [u,p,c]=document.querySelectorAll('input');
 document.getElementById('status').textContent=
  'login:'+u.value+':pwlen='+p.value.length+':codelen='+c.value.length;};
</script></body></html>"""


class H(BaseHTTPRequestHandler):
    def do_GET(self):
        body = (LOGIN if self.path.startswith("/login") else WIZARD).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass


srv = HTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
port = srv.server_address[1]
base = f"http://127.0.0.1:{port}"

home = "/tmp/blind-wizard-login-home"
shutil.rmtree(home, ignore_errors=True)
os.makedirs(home)
os.chmod(home, 0o777)
env = dict(os.environ, HOME=home, NEXUS_HOME=home + "/.nexus")
NOBODY = ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups"]

checks = []


def ck(name, cond, detail=""):
    checks.append((name, bool(cond)))
    print(("PASS " if cond else "FAIL ") + name, str(detail)[:300])


# CLI help topic (no browser)
r = subprocess.run(NOBODY + [BIN, "help", "ops"], capture_output=True,
                   text=True, env=env, timeout=30)
ck("cli help ops rc0", r.returncode == 0, (r.returncode, r.stdout[:200], r.stderr[:200]))
for needle in ["discover", "ref", "secretRef", "rediscover"]:
    ck(f"cli help ops mentions {needle}", needle in r.stdout, r.stdout[:200])

# Provision secret as the human would (stdin only, host-bound).
SECRET = "BlindProof-Pw-9182!"
r = subprocess.run(NOBODY + [BIN, "secret", "put", "--id", "blind-login",
                             "--host", "127.0.0.1"],
                   input=SECRET, capture_output=True, text=True, env=env,
                   timeout=30)
ck("secret put ok", r.returncode == 0 and SECRET not in (r.stdout + r.stderr),
   (r.returncode, r.stdout[:200], r.stderr[:200]))

p = subprocess.Popen(NOBODY + [BIN, "--jsonl"], stdin=subprocess.PIPE,
                     stdout=subprocess.PIPE, text=True, env=env)
seq = 0
all_replies = []


def op(**kw):
    global seq
    seq += 1
    kw["id"] = str(seq)
    p.stdin.write(json.dumps(kw) + "\n")
    p.stdin.flush()
    line = p.stdout.readline()
    all_replies.append(line)
    return json.loads(line) if line.strip() else {}


def els(d):
    return (d.get("result") or {}).get("elements") or []


def find(d, label_part, tag=None):
    for e in els(d):
        if label_part.lower() in (e.get("label") or "").lower():
            if tag is None or e.get("tag") == tag:
                return e
    return None


# 1. In-band help before any navigate (must not need Chrome/page).
h = op(op="help")
blob = json.dumps(h)
ck("jsonl help ok", h.get("ok") is True, h)
for needle in ["discover", "secretRef", "rediscover", "click", "fill"]:
    ck(f"jsonl help mentions {needle}", needle in blob, blob[:300])
ck("jsonl help no browser needed",
   (h.get("result") or {}).get("browserLaunched") is False, h)

# 2. Wizard via refs only (buttons/inputs have no id).
r = op(op="navigate", url=base + "/wizard", timeoutMs=30000)
ck("wizard navigate ok", r.get("ok") is True, r)
time.sleep(0.5)
for step, btn in [(1, "Next"), (2, "Next"), (3, "Finish")]:
    d = op(op="discover", limit=64, timeoutMs=10000)
    ck(f"wizard step{step} discover ok", d.get("ok") is True, d)
    ck(f"wizard step{step} no ids needed",
       all(not e.get("id") for e in els(d)), els(d))
    b = find(d, btn, tag="button")
    ck(f"wizard step{step} {btn} ref present", bool(b and b.get("ref")), els(d))
    if b:
        c = op(op="click", target=b["ref"], timeoutMs=10000)
        ck(f"wizard step{step} click {btn} ok", c.get("ok") is True, c)
    time.sleep(0.3)
x = op(op="extract", selector="#status", timeoutMs=10000)
ck("wizard done", "wizard-done" in json.dumps(x), x)

# 3. Login via refs + secretRef only.
r = op(op="navigate", url=base + "/login", timeoutMs=30000)
ck("login navigate ok", r.get("ok") is True, r)
time.sleep(0.5)
d = op(op="discover", limit=64, timeoutMs=10000)
ck("login discover ok", d.get("ok") is True, d)
user = find(d, "Username", tag="input")
pw = find(d, "Password", tag="input")
code = find(d, "Code", tag="input")
ck("username ref + not sensitive",
   bool(user and user.get("ref")) and user.get("sensitive") is False, els(d))
ck("password ref + sensitive flag",
   bool(pw and pw.get("ref")) and pw.get("sensitive") is True, els(d))
ck("one-time-code ref + sensitive flag",
   bool(code and code.get("ref")) and code.get("sensitive") is True, els(d))
if user:
    f = op(op="fill", target=user["ref"], value="blind-user", timeoutMs=10000)
    ck("username plain fill ok", f.get("ok") is True, f)
if pw:
    f = op(op="fill", target=pw["ref"], value="agent-known-guess",
           timeoutMs=10000)
    ck("password plain fill refused",
       f.get("ok") is not True and "PLAIN_FILL_SENSITIVE_FIELD" in json.dumps(f), f)
    ck("refusal nextStep names secretRef", "secretRef" in json.dumps(f), f)
    f = op(op="fill", target=pw["ref"], secretRef="blind-login",
           timeoutMs=10000)
    ck("password secretRef fill ok", f.get("ok") is True, f)
d = op(op="discover", limit=64, timeoutMs=10000)
b = find(d, "Sign in", tag="button")
ck("sign-in ref present", bool(b and b.get("ref")), els(d))
if b:
    c = op(op="click", target=b["ref"], timeoutMs=10000)
    ck("sign-in click ok", c.get("ok") is True, c)
time.sleep(0.3)
x = op(op="extract", selector="#status", timeoutMs=10000)
ck("login submitted with secret length",
   f"login:blind-user:pwlen={len(SECRET)}" in json.dumps(x), x)
ck("secret value in no reply", all(SECRET not in line for line in all_replies))

op(op="exit")
try:
    p.wait(timeout=10)
except Exception:
    p.kill()

passed = sum(1 for _, ok in checks if ok)
print(f"RESULT {passed}/{len(checks)}")
sys.exit(0 if passed == len(checks) else 1)
