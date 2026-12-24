import json, subprocess, os, shutil, threading, time, hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

# RESET-ISOLATION-01 live proof (real release binary, real Chrome, nobody).
# reset ke baad pichhle task ka cookie/localStorage/sessionStorage/IndexedDB
# agle task ko dikhna nahi chahiye — sirf current origin nahi, session mein
# visit hue SAARE origins. Page ?set=1 par canary set karta hai, bina set ke
# sirf jo bacha hai woh dikhata hai (server oracle nahi, DOM text oracle hai).

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())
BIN = "/tmp/nexus-reset-isolation"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)

PAGE = """<!doctype html><html><body>
<div id="state">pending</div>
<script>
(async () => {
  const q = new URLSearchParams(location.search);
  if (q.get('set')) {
    document.cookie = 'nxcanary=CANARY_COOKIE_71; path=/';
    localStorage.setItem('nxk', 'CANARY_LOCAL_72');
    sessionStorage.setItem('nxk', 'CANARY_SESSION_73');
    await new Promise((res) => {
      const rq = indexedDB.open('nxdb', 1);
      rq.onupgradeneeded = () => rq.result.createObjectStore('s');
      rq.onsuccess = () => {
        const tx = rq.result.transaction('s', 'readwrite');
        tx.objectStore('s').put('CANARY_IDB_74', 'k');
        tx.oncomplete = () => res();
        tx.onerror = () => res();
      };
      rq.onerror = () => res();
    });
  }
  let idb = 'none';
  await new Promise((res) => {
    const rq = indexedDB.open('nxdb', 1);
    rq.onupgradeneeded = () => rq.result.createObjectStore('s');
    rq.onsuccess = () => {
      try {
        const g = rq.result.transaction('s').objectStore('s').get('k');
        g.onsuccess = () => { idb = g.result || 'none'; res(); };
        g.onerror = () => res();
      } catch (e) { res(); }
    };
    rq.onerror = () => res();
  });
  document.getElementById('state').textContent =
    'cookie=' + (document.cookie || 'none') +
    ' local=' + (localStorage.getItem('nxk') || 'none') +
    ' session=' + (sessionStorage.getItem('nxk') || 'none') +
    ' idb=' + idb;
})();
</script></body></html>"""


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


srvs = []
urls = []
for _ in range(2):
    srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    srvs.append(srv)
    urls.append(f"http://127.0.0.1:{srv.server_address[1]}/")

home = "/tmp/reset-isolation-home"
shutil.rmtree(home, ignore_errors=True)
os.makedirs(home)
os.chmod(home, 0o777)
env = dict(os.environ, HOME=home, NEXUS_HOME=home + "/.nexus")
p = subprocess.Popen(
    ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups",
     BIN, "--jsonl"],
    stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env)
seq = 0


def op(**kw):
    global seq
    seq += 1
    kw["id"] = str(seq)
    p.stdin.write(json.dumps(kw) + "\n")
    p.stdin.flush()
    line = p.stdout.readline()
    return json.loads(line) if line.strip() else {}


checks = []


def ck(name, cond, detail=""):
    checks.append((name, bool(cond)))
    print(("PASS " if cond else "FAIL ") + name, str(detail)[:300])


def state_text():
    for _ in range(20):
        r = op(op="extract", target="#state", mode="text", timeoutMs=10000)
        t = ((r.get("result") or {}).get("text") or "").strip()
        if t and t != "pending":
            return t
        time.sleep(0.25)
    return t


# Dono origins par canary set karo (dusra current rahega, pehla sirf visited).
for i, u in enumerate(urls):
    r = op(op="navigate", url=u + "?set=1", timeoutMs=30000)
    ck(f"navigate set origin{i} ok", r.get("ok") is True, r)
    t = state_text()
    ck(f"origin{i} canaries set", "cookie=none" not in t
       and "CANARY_LOCAL_72" in t and "CANARY_IDB_74" in t, t)

t0 = time.time()
r = op(op="reset", timeoutMs=30000)
reset_ms = (time.time() - t0) * 1000
res = r.get("result") or {}
ck("reset ok", r.get("ok") is True and res.get("reset") is True, r)
ck("reset reports cleared origins >=2",
   (res.get("clearedOrigins") or 0) >= 2, res)
ck("reset reports cookies cleared", res.get("cookiesCleared") is True, res)
print(f"reset_ms {reset_ms:.1f}")

for i, u in enumerate(urls):
    r = op(op="navigate", url=u, timeoutMs=30000)
    ck(f"navigate back origin{i} ok", r.get("ok") is True, r)
    t = state_text()
    ck(f"origin{i} cookie gone", "cookie=none" in t, t)
    ck(f"origin{i} localStorage gone", "CANARY_LOCAL_72" not in t, t)
    ck(f"origin{i} sessionStorage gone", "CANARY_SESSION_73" not in t, t)
    ck(f"origin{i} indexedDB gone", "CANARY_IDB_74" not in t, t)

# Reset dobara (idempotent, khaali state par bhi ok).
r = op(op="reset", timeoutMs=30000)
ck("second reset ok", r.get("ok") is True, r)

op(op="exit")
p.wait(timeout=10)
passed = sum(1 for _, ok in checks if ok)
print(f"RESULT {passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
