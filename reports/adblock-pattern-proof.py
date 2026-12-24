import hashlib, json, subprocess, os, shutil, threading, time, statistics, select
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

# ADBLOCK-02 live proof + benchmark (real release binary, real Chrome, nobody).
# Brave-style patterns, Nexus-sized: @@ exceptions, $third-party, $script
# type options, expanded path rules, and rules compiled to CDP Fetch
# urlPatterns so clean-page requests never pause (interception tax -> ~0).
# Fixture: 5 real controls, legit subresources, ad subresources (40ms delay),
# a third-party tracker (localhost vs 127.0.0.1 page), a first-party /track/
# that must pass, an @@-excepted /ads/allowed.js that must pass, and a
# user-rule $script block whose image twin must pass. Warm navigate bench
# (same session, median) on ad page and clean page, adblock on vs off.

SRC = os.environ.get("NEXUS_BIN", os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus"))
BIN = "/tmp/nexus-adblock-pattern"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())

hits = {}
lock = threading.Lock()

def bump(k):
    with lock:
        hits[k] = hits.get(k, 0) + 1

def reset():
    with lock:
        hits.clear()

def snap():
    with lock:
        return dict(hits)

AD_PATHS = ["/ads/banner.js", "/ads/pixel.gif", "/pagead/show.js",
            "/doubleclick/track.js", "/googlesyndication/ads.js",
            "/adserver/creative.js", "/adsbygoogle.js",
            "/prebid/header.js", "/adclick/go.js", "/adtag/slot.js"]

def page(port):
    ads = "\n".join(
        f'<script src="{AD_PATHS[i % len(AD_PATHS)]}?i={i}"></script>'
        if i % 2 == 0 else
        f'<img src="{AD_PATHS[i % len(AD_PATHS)]}?i={i}" alt="">'
        for i in range(20))
    legit = "\n".join(
        f'<script src="/static/app{i}.js"></script>' for i in range(10))
    return f"""<!doctype html><html><head><title>Adblock Pattern Fixture</title>
{legit}</head><body>
<button id="c1" type="button">Real submit</button>
<a id="c2" href="/next">Real link</a>
<label for="c3">Real name</label><input id="c3" name="c3">
<label for="c4">Real choice</label>
<select id="c4"><option>One</option><option>Two</option></select>
<label for="c5">Real note</label><textarea id="c5"></textarea>
<div id="out">not clicked</div>
<img src="http://localhost:{port}/track/pixel.gif" alt="">
<img src="/track/own.gif" alt="">
<script src="/ads/allowed.js"></script>
<script src="/promo/slot.js"></script>
<img src="/promo/img.gif" alt="">
{ads}
</body></html>"""

def clean_page(n=10):
    legit = "\n".join(
        f'<script src="/static/app{i}.js"></script>' for i in range(n))
    return f"""<!doctype html><html><head><title>Clean</title>{legit}</head>
<body><button id="c1" type="button">Real submit</button>
<img src="/static/logo.gif" alt=""></body></html>"""

class H(BaseHTTPRequestHandler):
    def do_GET(self):
        path = self.path.split("?")[0]
        port = self.server.server_address[1]
        if path == "/":
            bump("page"); body = page(port).encode(); ctype = "text/html"
        elif path == "/clean":
            bump("cleanpage"); body = clean_page().encode(); ctype = "text/html"
        elif path == "/clean100":
            bump("cleanpage"); body = clean_page(100).encode(); ctype = "text/html"
        elif path == "/favicon.ico":
            body = b""; ctype = "image/x-icon"
        elif path.startswith("/static/"):
            bump("legit"); body = b"window.__l=1;"; ctype = "text/javascript"
        elif path == "/track/pixel.gif":
            bump("thirdparty"); body = b"GIF89a"; ctype = "image/gif"
        elif path == "/track/own.gif":
            bump("firstparty_track"); body = b"GIF89a"; ctype = "image/gif"
        elif path == "/ads/allowed.js":
            bump("excepted"); body = b"window.__ok=1;"; ctype = "text/javascript"
        elif path == "/promo/slot.js":
            bump("promo_script"); body = b"window.__p=1;"; ctype = "text/javascript"
        elif path == "/promo/img.gif":
            bump("promo_img"); body = b"GIF89a"; ctype = "image/gif"
        else:
            bump("ad"); time.sleep(0.04)
            body = b"window.__ad=1;//" + b"x" * 50000; ctype = "text/javascript"
        self.send_response(200)
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def log_message(self, *a):
        pass

srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
srv.handle_error = lambda *a: None
threading.Thread(target=srv.serve_forever, daemon=True).start()
port = srv.server_address[1]
url = f"http://127.0.0.1:{port}/"
clean_url = f"http://127.0.0.1:{port}/clean"
clean100_url = f"http://127.0.0.1:{port}/clean100"
home = "/tmp/adblock-pattern-home"
shutil.rmtree(home, ignore_errors=True)
os.makedirs(home); os.chmod(home, 0o777)

rules_file = "/tmp/adblock-pattern-rules.txt"
with open(rules_file, "w") as f:
    f.write("! user rules, Brave-style syntax, Nexus matcher\n")
    f.write("@@||127.0.0.1/ads/allowed.js\n")
    f.write("||127.0.0.1/promo/$script\n")
os.chmod(rules_file, 0o644)

def run(cmds, adblock=None):
    env = dict(os.environ, HOME=home, NEXUS_HOME=home + "/.nexus",
               NEXUS_ADBLOCK_RULES=rules_file)
    if adblock is not None:
        env["NEXUS_ADBLOCK"] = adblock
    inp = "\n".join(json.dumps(c) for c in cmds) + "\n"
    p = subprocess.run(
        ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups",
         BIN, "--jsonl"],
        input=inp, capture_output=True, text=True, env=env, timeout=180)
    res = {}
    for line in p.stdout.strip().splitlines():
        try:
            r = json.loads(line); res[r.get("id")] = r
        except Exception:
            print("RAW", line[:200])
    return res

class Session:
    """Warm JSONL session: per-op wall timing inside one Chrome."""
    def __init__(self, adblock=None):
        env = dict(os.environ, HOME=home, NEXUS_HOME=home + "/.nexus",
                   NEXUS_ADBLOCK_RULES=rules_file)
        if adblock is not None:
            env["NEXUS_ADBLOCK"] = adblock
        self.p = subprocess.Popen(
            ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups",
             BIN, "--jsonl"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env)
        self.buf = ""
        self.n = 0
    def op(self, cmd):
        self.n += 1
        cmd = dict(cmd, id=f"op{self.n}")
        t0 = time.time()
        self.p.stdin.write(json.dumps(cmd) + "\n"); self.p.stdin.flush()
        while True:
            line = self.p.stdout.readline()
            if not line:
                raise RuntimeError("session closed")
            r = json.loads(line)
            if r.get("id") == cmd["id"]:
                return r, (time.time() - t0) * 1000
    def close(self):
        try:
            self.p.stdin.close(); self.p.wait(timeout=30)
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

checks = []
def ck(name, cond, detail=""):
    checks.append((name, bool(cond)))
    print(("PASS" if cond else "FAIL"), name, detail if not cond else "")

# --- adblock ON ---
reset()
res = run([{"id": "n", "op": "navigate", "url": url, "timeoutMs": 30000},
           {"id": "d", "op": "discover"}])
time.sleep(1.5)
h = snap(); print("ON hits", h)
ck("navigate ok (on)", res.get("n", {}).get("ok") is True, json.dumps(res.get("n"))[:300])
ck("ad hits == 0 (on, expanded paths)", h.get("ad", 0) == 0, str(h))
ck("legit hits == 10 (on)", h.get("legit", 0) == 10, str(h))
ck("third-party tracker blocked", h.get("thirdparty", 0) == 0, str(h))
ck("first-party /track/ passes", h.get("firstparty_track", 0) == 1, str(h))
ck("@@ exception passes", h.get("excepted", 0) == 1, str(h))
ck("$script user rule blocks script", h.get("promo_script", 0) == 0, str(h))
ck("$script user rule spares image", h.get("promo_img", 0) == 1, str(h))
els = elements(res.get("d", {}))
ids = {e.get("id") for e in els}
blob = json.dumps(res.get("d", {}))
for cid, label in [("c1", "Real submit"), ("c2", "Real link"),
                   ("c3", "Real name"), ("c4", "Real choice"), ("c5", "Real note")]:
    ck(f"control {cid} in discover", cid in ids and label in blob, str(sorted(ids)))

# main document under an ad path is never blocked
reset()
res_m = run([{"id": "n", "op": "navigate",
              "url": f"http://127.0.0.1:{port}/ads/allowed.js",
              "timeoutMs": 30000}])
ck("main document never blocked", res_m.get("n", {}).get("ok") is True,
   json.dumps(res_m.get("n"))[:200])

# --- adblock OFF ---
reset()
res3 = run([{"id": "n", "op": "navigate", "url": url, "timeoutMs": 30000}],
           adblock="off")
time.sleep(1.5)
h3 = snap(); print("OFF hits", h3)
ck("navigate ok (off)", res3.get("n", {}).get("ok") is True)
ck("ad hits >= 18 (off, opt-out restores)", h3.get("ad", 0) >= 18, str(h3))
ck("third-party hits == 1 (off)", h3.get("thirdparty", 0) == 1, str(h3))

# --- warm bench: same session, median of 7 navigates after 1 warmup ---
def warm_bench(target, adblock):
    s = Session(adblock)
    try:
        s.op({"op": "navigate", "url": target, "timeoutMs": 30000})
        walls = []
        for _ in range(7):
            _, w = s.op({"op": "navigate", "url": target, "timeoutMs": 30000})
            walls.append(w)
        return statistics.median(walls), [round(w) for w in walls]
    finally:
        s.close()

ad_on, ad_on_runs = warm_bench(url, None)
ad_off, ad_off_runs = warm_bench(url, "off")
cl_on, cl_on_runs = warm_bench(clean_url, None)
cl_off, cl_off_runs = warm_bench(clean_url, "off")
print(f"BENCH warm ad page ms median: on={ad_on:.0f} {ad_on_runs} "
      f"off={ad_off:.0f} {ad_off_runs} saved={ad_off-ad_on:.0f}ms")
print(f"BENCH warm clean page ms median: on={cl_on:.0f} {cl_on_runs} "
      f"off={cl_off:.0f} {cl_off_runs} tax={cl_on-cl_off:+.0f}ms")
# Small clean page is VM-noise dominated; the discriminating
# measurement is 100 legit requests: ADBLOCK-01 paused every one
# (~1.7ms each), candidate patterns should pause none.
c100_on, c100_on_runs = warm_bench(clean100_url, None)
c100_off, c100_off_runs = warm_bench(clean100_url, "off")
print(f"BENCH warm clean100 page ms median: on={c100_on:.0f} {c100_on_runs} "
      f"off={c100_off:.0f} {c100_off_runs} tax={c100_on-c100_off:+.0f}ms")
ck("clean100 tax <= 25ms median (100 requests)",
   c100_on - c100_off <= 25, f"tax={c100_on-c100_off:.0f}ms")
ck("ad page faster on than off", ad_on < ad_off, f"on={ad_on:.0f} off={ad_off:.0f}")

passed = sum(1 for _, ok in checks if ok)
print(f"RESULT {passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
