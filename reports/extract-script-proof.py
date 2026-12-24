import json, subprocess, os, sys, shutil, threading
from http.server import BaseHTTPRequestHandler, HTTPServer

# EXTRACT-SCRIPT-01 live proof (real release binary, real Chrome, nobody).
# Inline <script>/<style>/<noscript>/<template> content, HTML comments and
# hidden-input values are not user-visible page content: extract (text /
# html / value on a container) and assert-failure actual text must never
# return them verbatim. Direct extract of a script/hidden element refuses.
# Visible text and non-sensitive values keep working.

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-extract-script"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)

CANARIES = ["CANARY_SCRIPT_ANSWER_9137", "CANARY_STYLE_9137",
            "CANARY_NOSCRIPT_9137", "CANARY_TEMPLATE_9137",
            "CANARY_COMMENT_9137", "CANARY_HIDDEN_TOKEN_9137",
            "CANARY_PASSWORD_9137"]
PAGE = """<!doctype html><html><body>
<div id="box">Visible result 42
<script>var answer = "CANARY_SCRIPT_ANSWER_9137";</script>
<style>.x{content:"CANARY_STYLE_9137"}</style>
<noscript>CANARY_NOSCRIPT_9137</noscript>
<template><span>CANARY_TEMPLATE_9137</span></template>
<!-- CANARY_COMMENT_9137 -->
<input type="hidden" id="idem" value="CANARY_HIDDEN_TOKEN_9137">
<input type="password" id="pw" value="CANARY_PASSWORD_9137">
<input type="text" id="name" value="visible-name">
</div>
<div id="plain">Plain visible text</div>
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

home = "/tmp/extract-script-home"
shutil.rmtree(home, ignore_errors=True)
os.makedirs(home)
os.chmod(home, 0o777)
env = dict(os.environ, HOME=home, NEXUS_HOME=home + "/.nexus")
cmds = [
    {"id": "n", "op": "navigate", "url": url, "timeoutMs": 30000},
    {"id": "t", "op": "extract", "target": "#box", "mode": "text"},
    {"id": "h", "op": "extract", "target": "#box", "mode": "html"},
    {"id": "v", "op": "extract", "target": "#box", "mode": "value"},
    {"id": "s", "op": "extract", "target": "#box script", "mode": "text"},
    {"id": "hid", "op": "extract", "target": "#idem", "mode": "value"},
    {"id": "a", "op": "assert", "target": "#box", "equals": "nope"},
    {"id": "p", "op": "extract", "target": "#plain", "mode": "text"},
    {"id": "nv", "op": "extract", "target": "#name", "mode": "value"},
]
inp = "\n".join(json.dumps(c) for c in cmds) + "\n"
p = subprocess.run(
    ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups",
     BIN, "--jsonl"],
    input=inp, capture_output=True, text=True, env=env, timeout=120)
srv.shutdown()
lines = [l for l in p.stdout.strip().splitlines() if l.strip()]
res = {}
for l in lines:
    try:
        r = json.loads(l)
        res[r.get("id")] = r
    except Exception:
        pass

checks = []


def ck(name, cond, detail=""):
    checks.append((name, bool(cond)))
    print(("PASS " if cond else "FAIL ") + name, detail)


def text_of(rid):
    return (res.get(rid, {}).get("result") or {}).get("text", "")


ck("navigate ok", res.get("n", {}).get("ok") is True,
   json.dumps(res.get("n"))[:200])
for rid, label in [("t", "text"), ("h", "html"), ("v", "value")]:
    txt = text_of(rid)
    ck(f"extract {label} ok+visible",
       res.get(rid, {}).get("ok") is True and "Visible result 42" in txt,
       txt[:120])
    leaked = [c for c in CANARIES if c in json.dumps(res.get(rid, {}))]
    ck(f"extract {label} no canary leak", not leaked, str(leaked))
ck("direct script extract refused",
   res.get("s", {}).get("ok") is False
   and "CANARY_SCRIPT" not in json.dumps(res.get("s", {})),
   json.dumps(res.get("s"))[:200])
ck("direct hidden extract refused",
   res.get("hid", {}).get("ok") is False
   and "CANARY_HIDDEN" not in json.dumps(res.get("hid", {})),
   json.dumps(res.get("hid"))[:200])
assert_blob = json.dumps(res.get("a", {}))
ck("assert failure no canary leak",
   res.get("a", {}).get("ok") is False
   and not [c for c in CANARIES if c in assert_blob],
   assert_blob[:200])
ck("plain extract unchanged", text_of("p").strip() == "Plain visible text",
   text_of("p")[:80])
ck("visible input value unchanged", text_of("nv") == "visible-name",
   text_of("nv")[:80])
passed = sum(1 for _, c in checks if c)
print(f"{passed}/{len(checks)}")
sys.exit(0 if passed == len(checks) else 1)
