import hashlib, json, os, re, shutil, subprocess, tempfile, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

# AVATAR-22 live proof: asal browser kaam (--jsonl --avatar-hud,
# asal Chrome, nobody) ke saath side HUD mein sirf asal linein.
# stdout JSONL waisa hi; stderr par avatar HUD frame har op ke
# baad. Line asal field se: host/status/found count/samaya/code.
# Fill value, URL path, page title kabhi HUD mein nahi; fake
# sajawati line (SYS ONLINE waghera) kabhi nahi.

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-workhud"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())

PAGE = """<!doctype html><html><head><title>Work HUD Fixture</title></head><body>
<h1>Kaam ki jaanch</h1>
<label for="name">Naam</label><input id="name" name="name">
<button id="go" type="button">Bhejo</button>
<a href="/next">Agla</a>
<div id="out">not clicked</div>
<script>document.getElementById('go').addEventListener('click',function(){
document.getElementById('out').textContent='clicked';});</script>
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


srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
srv.handle_error = lambda *a: None
threading.Thread(target=srv.serve_forever, daemon=True).start()
port = srv.server_address[1]
url = f"http://127.0.0.1:{port}/private-path?token=abc"
home = "/tmp/workhud-home"
shutil.rmtree(home, ignore_errors=True)
os.makedirs(home)
os.chmod(home, 0o777)
env = dict(os.environ, HOME=home, NEXUS_HOME=home + "/.nexus")

checks = []
def ck(name, cond, detail=""):
    checks.append((name, bool(cond)))
    print(("PASS" if cond else "FAIL"), name, detail if not cond else "")


err_path = "/tmp/workhud-stderr.txt"
with open(err_path, "wb") as errf:
    p = subprocess.Popen(
        ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups",
         BIN, "--jsonl", "--avatar-hud"],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=errf,
        text=True, env=env)

    def op(cmd):
        p.stdin.write(json.dumps(cmd) + "\n")
        p.stdin.flush()
        line = p.stdout.readline()
        return json.loads(line)

    t0 = time.time()
    nav = op({"id": "n", "op": "navigate", "url": url, "timeoutMs": 30000})
    disc = op({"id": "d", "op": "discover"})
    elements = disc.get("result", {}).get("elements", [])
    count = disc.get("result", {}).get("count", len(elements))
    input_ref = next((e["ref"] for e in elements
                      if e.get("tag") == "input"), None)
    button_ref = next((e["ref"] for e in elements
                       if e.get("tag") == "button"), None)
    fill = op({"id": "f", "op": "fill", "ref": input_ref,
               "value": "hunter2-secret-value"}) if input_ref else {}
    click = op({"id": "c", "op": "click", "ref": button_ref}) if button_ref else {}
    ext = op({"id": "x", "op": "extract", "target": "#out", "mode": "text"})
    blocked = op({"id": "b", "op": "click", "ref": "e99"})
    op({"id": "e", "op": "exit"})
    p.stdin.close()
    p.wait(timeout=60)
    wall_ms = (time.time() - t0) * 1000

raw_err = Path(err_path).read_text(errors="replace")
plain = re.sub(r"\x1b\[[0-9;]*m", "", raw_err)
frames = [f for f in re.split(r"(?m)^(?=/--)", plain) if "NEXUS" in f]

ck("navigate ok", nav.get("ok") is True, str(nav)[:200])
ck("discover count asal", count > 0 and len(elements) == count,
   f"count={count} elements={len(elements)}")
ck("fill ok", fill.get("ok") is True, str(fill)[:200])
ck("click ok", click.get("ok") is True, str(click)[:200])
ck("extract ok", ext.get("ok") is True, str(ext)[:200])
ck("blocked op sach mein ruka", blocked.get("ok") is False,
   str(blocked)[:200])
ck("HUD frame har op ke baad + shaant shuru",
   len(frames) >= 7, f"frames={len(frames)}")
ck("pehla frame shaant READY, kaam ki line nahi",
   frames and "READY" in frames[0] and "navigate" not in frames[0])
ck("host asal line mein", f"host 127.0.0.1:{port}" in plain)
ck("status 200 asal", "status 200" in plain)
ck("found count discover se milta hai",
   f"found {count} controls" in plain, f"count={count}")
ck("fill/click/extract linein",
   all(s in plain for s in ["> fill ok", "> click ok", "> extract ok"]))
ck("blocked line + asal code",
   "> click BLOCKED" in plain and
   blocked.get("error", {}).get("code", "") in plain)
ck("naapa samay line hai", re.search(r"\bt \d+ms\b", plain) is not None)
ck("fill value leak nahi", "hunter2" not in plain)
ck("URL path/query leak nahi",
   "private-path" not in plain and "token" not in plain)
ck("page title HUD mein nahi", "Work HUD Fixture" not in plain)
ck("fake sajawati line nahi",
   all(s not in plain for s in
       ["SYS ONLINE", "STATISTICS LOG", "capturing", "PROTOTYPE"]))
ck("stdout JSONL saaf raha (HUD stderr par)", nav.get("id") == "n")

outdir = Path(tempfile.mkdtemp(prefix="work-hud-proof-"))
(outdir / "frames-plain.txt").write_text(plain)
meta = {"port": port, "count": count, "frames": len(frames),
        "wall_ms": round(wall_ms), "binary_sha256":
        hashlib.sha256(open(SRC, "rb").read()).hexdigest()}
(outdir / "meta.json").write_text(json.dumps(meta, indent=1))
print(meta)
passed = sum(1 for _, ok in checks if ok)
print(f"RESULT {passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
