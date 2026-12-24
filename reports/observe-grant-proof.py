# Ran on 2026-12-21, when `bundle approve` still approved by itself. Now only a
# person's signature does (docs/HUMAN-APPROVAL.md), so this stops at "approve A".
import json, subprocess, os, shutil, threading, time
from http.server import BaseHTTPRequestHandler, HTTPServer

# OBSERVE-GRANT-01 live proof (real release binary, real Chrome, nobody).
# observe sabse kam-privilege wala op hai (sirf numeric rows: no text,
# no names, no field values, no URLs), phir bhi bundle use grant hi
# nahi kar sakta tha jabki extract (poora text) grant ho sakta tha.
# Least-privilege state-diff bundle [navigate, observe] declare +
# approve hokar chalna chahiye; observe grant na ho toh reject;
# discover/extract us bundle mein reject; api ab bhi non-grantable.

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-observe-grant"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)

PAGE = """<!doctype html><html><body>
<h1>CANARY_OBSERVE_TEXT_71</h1>
<button id="go">Go</button>
<input id="name" value="CANARY_OBSERVE_VALUE_72">
<input id="agree" type="checkbox" checked>
<a href="/other">CANARY_OBSERVE_LINK_73</a>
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
port = srv.server_address[1]
url = f"http://127.0.0.1:{port}/"

home = "/tmp/observe-grant-home"
shutil.rmtree(home, ignore_errors=True)
os.makedirs(home)
os.chmod(home, 0o777)
env = dict(os.environ, HOME=home, NEXUS_HOME=home + "/.nexus")
NOBODY = ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups"]

checks = []


def ck(name, cond, detail=""):
    checks.append((name, bool(cond)))
    print(("PASS " if cond else "FAIL ") + name, str(detail)[:240])


def cli(*args):
    r = subprocess.run(NOBODY + [BIN] + list(args), capture_output=True,
                       text=True, env=env, timeout=60)
    try:
        return json.loads(r.stdout.strip().splitlines()[-1])
    except Exception:
        return {"ok": False, "raw": (r.stdout + r.stderr)[:240]}


def declare(actions, task):
    manifest = {
        "task": task,
        "expiresUnix": int(time.time()) + 3600,
        "chunks": [{"title": "Fixture", "sites": ["127.0.0.1"],
                    "actions": actions}],
    }
    path = home + "/manifest.json"
    with open(path, "w") as f:
        json.dump(manifest, f)
    os.chmod(path, 0o666)
    return cli("bundle", "declare", "--file", path)


class Session:
    def __init__(self, bundle_id):
        self.p = subprocess.Popen(
            NOBODY + [BIN, "--jsonl", "--bundle", bundle_id],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env)
        self.seq = 0

    def op(self, **kw):
        self.seq += 1
        kw["id"] = str(self.seq)
        self.p.stdin.write(json.dumps(kw) + "\n")
        self.p.stdin.flush()
        line = self.p.stdout.readline()
        return json.loads(line) if line.strip() else {}

    def close(self):
        try:
            self.op(op="exit")
        except Exception:
            pass
        self.p.wait(timeout=30)


# Bundle A: least-privilege state-diff only.
d = declare(["navigate", "observe"], "Observe only fixture")
ck("declare [navigate,observe] ok", d.get("ok") is True, d)
bid_a = d.get("id", "")
a = cli("bundle", "approve", "--id", bid_a) if bid_a else {}
ck("approve A ok", a.get("ok") is True, a)
c = cli("bundle", "check", "--id", bid_a, "--action", "observe",
        "--site", "127.0.0.1") if bid_a else {}
ck("check observe allowed", c.get("ok") is True and c.get("allowed") is True, c)
c = cli("bundle", "check", "--id", bid_a, "--action", "extract",
        "--site", "127.0.0.1") if bid_a else {}
ck("check extract denied", c.get("ok") is not True, c)

if bid_a:
    s = Session(bid_a)
    r = s.op(op="observe", force=True, timeoutMs=10000)
    ck("observe before navigate fail-closed",
       (r.get("error") or {}).get("code") == "BUNDLE_NOT_ALLOWED", r)
    r = s.op(op="navigate", url=url, timeoutMs=30000)
    ck("navigate ok", r.get("ok") is True, r)
    time.sleep(0.5)
    r = s.op(op="observe", force=True, timeoutMs=10000)
    rows = (r.get("result") or {}).get("rows") or []
    ck("observe ok under bundle", r.get("ok") is True and len(rows) >= 3, r)
    ck("observe rows numeric only",
       all(isinstance(x, (int, float)) for row in rows for x in row), rows)
    ck("no canary in observe", "CANARY_OBSERVE" not in json.dumps(r), r)
    rev = (r.get("result") or {}).get("revision")
    r2 = s.op(op="observe", since=rev, timeoutMs=10000)
    ck("observe since unchanged",
       r2.get("ok") is True
       and (r2.get("result") or {}).get("unchanged") is True, r2)
    r = s.op(op="discover", timeoutMs=10000)
    ck("discover not granted reject",
       (r.get("error") or {}).get("code") == "BUNDLE_NOT_ALLOWED", r)
    r = s.op(op="extract", selector="body", timeoutMs=10000)
    ck("extract not granted reject",
       (r.get("error") or {}).get("code") == "BUNDLE_NOT_ALLOWED", r)
    r = s.op(op="api", contract="fixture.health", timeoutMs=10000)
    ck("api still non-grantable",
       (r.get("error") or {}).get("code") == "BUNDLE_ACTION_NOT_ALLOWED", r)
    r = s.op(op="navigate", url=f"http://localhost:{port}/", timeoutMs=10000)
    ck("foreign host navigate reject",
       (r.get("error") or {}).get("code") == "BUNDLE_NOT_ALLOWED", r)
    r = s.op(op="observe", force=True, timeoutMs=10000)
    ck("observe still ok on declared page", r.get("ok") is True, r)
    s.close()

# Bundle B: navigate only — observe must reject (grant is explicit).
d = declare(["navigate"], "Navigate only fixture")
ck("declare [navigate] ok", d.get("ok") is True, d)
bid_b = d.get("id", "")
if bid_b:
    cli("bundle", "approve", "--id", bid_b)
    s = Session(bid_b)
    r = s.op(op="navigate", url=url, timeoutMs=30000)
    ck("navigate ok B", r.get("ok") is True, r)
    time.sleep(0.5)
    r = s.op(op="observe", force=True, timeoutMs=10000)
    ck("observe without grant reject",
       (r.get("error") or {}).get("code") == "BUNDLE_NOT_ALLOWED", r)
    s.close()

passed = sum(1 for _, ok in checks if ok)
print(f"OBSERVE-GRANT {passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
