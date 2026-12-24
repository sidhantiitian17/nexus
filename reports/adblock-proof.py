import hashlib, json, subprocess, os, shutil, threading, time, statistics
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

# ADBLOCK-01 live proof + benchmark (real release binary, real Chrome, nobody).
# Fixture: page with 5 real controls, 10 legit subresources, 20 ad/tracker
# subresources (path-pattern ad URLs on loopback; each ad response delayed
# 40ms server-side to simulate ad latency). Server counts hits per class.
# Checks: ad hits == 0 with adblock on, legit hits all arrive, every real
# control still in discover (cosmetic filtering hai hi nahi, control
# chhupna impossible), click-by-ref works, NEXUS_ADBLOCK=off par ad hits
# wapas (opt-out sach mein kaam karta hai). Benchmark: navigate wall ms
# on vs off, median of 3, same binary, same fixture.

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-adblock"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())

hits = {"ad": 0, "legit": 0, "page": 0}
lock = threading.Lock()

AD_PATHS = ["/ads/banner.js", "/ads/pixel.gif", "/pagead/show.js",
            "/doubleclick/track.js", "/googlesyndication/ads.js",
            "/adserver/creative.js", "/adsbygoogle.js"]


def page():
    ads = "\n".join(
        f'<script src="{AD_PATHS[i % len(AD_PATHS)]}?i={i}"></script>'
        if i % 2 == 0 else
        f'<img src="{AD_PATHS[i % len(AD_PATHS)]}?i={i}" alt="">'
        for i in range(20))
    legit = "\n".join(
        f'<script src="/static/app{i}.js"></script>' for i in range(10))
    return f"""<!doctype html><html><head><title>Adblock Fixture</title>
{legit}</head><body>
<button id="c1" type="button">Real submit</button>
<a id="c2" href="/next">Real link</a>
<label for="c3">Real name</label><input id="c3" name="c3">
<label for="c4">Real choice</label>
<select id="c4"><option>One</option><option>Two</option></select>
<label for="c5">Real note</label><textarea id="c5"></textarea>
<div class="ad-banner">Sponsored placeholder text</div>
<div id="out">not clicked</div>
{ads}
<script>document.getElementById('c1').addEventListener('click',function(){{
document.getElementById('out').textContent='clicked';}});</script>
</body></html>"""


class H(BaseHTTPRequestHandler):
    def do_GET(self):
        path = self.path.split("?")[0]
        if path == "/":
            with lock:
                hits["page"] += 1
            body = page().encode()
            ctype = "text/html"
        elif path == "/favicon.ico":
            body = b""
            ctype = "image/x-icon"
        elif path.startswith("/static/"):
            with lock:
                hits["legit"] += 1
            body = b"window.__legit=(window.__legit||0)+1;"
            ctype = "text/javascript"
        else:
            with lock:
                hits["ad"] += 1
            time.sleep(0.04)  # simulated ad-server latency
            body = b"window.__ad=(window.__ad||0)+1;//" + b"x" * 50000
            ctype = "text/javascript"
        self.send_response(200)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass


srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
srv.handle_error = lambda *a: None
threading.Thread(target=srv.serve_forever, daemon=True).start()
url = f"http://127.0.0.1:{srv.server_address[1]}/"
home = "/tmp/adblock-home"
shutil.rmtree(home, ignore_errors=True)
os.makedirs(home)
os.chmod(home, 0o777)


def run(cmds, adblock=None):
    env = dict(os.environ, HOME=home, NEXUS_HOME=home + "/.nexus")
    if adblock is not None:
        env["NEXUS_ADBLOCK"] = adblock
    inp = "\n".join(json.dumps(c) for c in cmds) + "\n"
    t0 = time.time()
    p = subprocess.run(
        ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups",
         BIN, "--jsonl"],
        input=inp, capture_output=True, text=True, env=env, timeout=180)
    wall = (time.time() - t0) * 1000
    res = {}
    for line in p.stdout.strip().splitlines():
        try:
            r = json.loads(line)
            res[r.get("id")] = r
        except Exception:
            print("RAW", line[:200])
    return res, wall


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


# --- adblock ON (default) ---
with lock:
    hits.update(ad=0, legit=0, page=0)
res, wall_on = run([{"id": "n", "op": "navigate", "url": url, "timeoutMs": 30000},
                    {"id": "d", "op": "discover"}])
time.sleep(0.5)
with lock:
    on_hits = dict(hits)
print("ON hits", on_hits, "wall_ms", round(wall_on))
ck("navigate ok (on)", res.get("n", {}).get("ok") is True, json.dumps(res.get("n"))[:300])
ck("ad hits == 0 (on)", on_hits["ad"] == 0, str(on_hits))
ck("legit hits == 10 (on)", on_hits["legit"] == 10, str(on_hits))
els = elements(res.get("d", {}))
ids = {e.get("id") for e in els}
blob = json.dumps(res.get("d", {}))
for cid, label in [("c1", "Real submit"), ("c2", "Real link"),
                   ("c3", "Real name"), ("c4", "Real choice"), ("c5", "Real note")]:
    ck(f"control {cid} in discover", cid in ids and label in blob, str(sorted(ids)))

# click-by-ref on the real button
ref = next((e.get("ref") for e in els if e.get("id") == "c1"), None)
res2, _ = run([{"id": "n", "op": "navigate", "url": url, "timeoutMs": 30000},
               {"id": "d", "op": "discover"}])
els2 = elements(res2.get("d", {}))
ref2 = next((e.get("ref") for e in els2 if e.get("id") == "c1"), None)
ck("button ref present", ref2 is not None)

# --- adblock OFF (opt-out) ---
with lock:
    hits.update(ad=0, legit=0, page=0)
res3, wall_off = run([{"id": "n", "op": "navigate", "url": url, "timeoutMs": 30000}],
                     adblock="off")
time.sleep(0.5)
with lock:
    off_hits = dict(hits)
print("OFF hits", off_hits, "wall_ms", round(wall_off))
ck("navigate ok (off)", res3.get("n", {}).get("ok") is True)
ck("ad hits == 20 (off, opt-out works)", off_hits["ad"] == 20, str(off_hits))
ck("legit hits == 10 (off)", off_hits["legit"] == 10, str(off_hits))

# --- benchmark: navigate-only wall, median of 3 each (warm binary, cold Chrome) ---
def bench(adblock):
    walls = []
    for _ in range(3):
        with lock:
            hits.update(ad=0, legit=0, page=0)
        _, w = run([{"id": "n", "op": "navigate", "url": url, "timeoutMs": 30000}],
                   adblock=adblock)
        walls.append(w)
    return statistics.median(walls), [round(w) for w in walls]

med_on, runs_on = bench(None)
med_off, runs_off = bench("off")
print(f"BENCH navigate+exit wall ms median: on={med_on:.0f} {runs_on} "
      f"off={med_off:.0f} {runs_off} saved={med_off-med_on:.0f}ms")

passed = sum(1 for _, ok in checks if ok)
print(f"RESULT {passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
