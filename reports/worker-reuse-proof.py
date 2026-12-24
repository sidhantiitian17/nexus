import json, subprocess, os, shutil, threading, time, hashlib, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

# WORKER-REUSE-01 live proof (real release binary, real Chrome, nobody).
# Parallel workers pehle single-use the: har task = fresh Chrome launch,
# CPU/task ka sabse bada hissa wahi tha (COST KILL 1.37 CPU-s/task).
# RESET-ISOLATION-01 ke baad verified reset par worker reuse safe hai.
# Ye proof: 12 gated tasks, jobs=2, har task cookie+localStorage canary
# set karta hai; agle task ko prev=none dikhna chahiye (isolation),
# distinct workerId <= jobs+2 (reuse asal mein hua), CPU/task naapa.

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
print("binary sha256", hashlib.sha256(open(SRC, "rb").read()).hexdigest())
print("loadavg", os.getloadavg())
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from standing_yes import person_approves_bundle
BIN = "/tmp/nexus-worker-reuse"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)

PAGE = """<!doctype html><html><body>
<div id="state">pending</div>
<script>
const q = new URLSearchParams(location.search);
const prevC = (document.cookie.match(/nxk=([^;]*)/) || [])[1] || 'none';
const prevL = localStorage.getItem('nxk') || 'none';
document.getElementById('state').textContent =
  'prevCookie=' + prevC + ' prevLocal=' + prevL;
if (q.get('t')) {
  document.cookie = 'nxk=tok' + q.get('t') + '; path=/';
  localStorage.setItem('nxk', 'tok' + q.get('t'));
}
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


srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
port = srv.server_address[1]
origin = f"http://127.0.0.1:{port}"
url = origin + "/"

home = "/tmp/worker-reuse-home"
shutil.rmtree(home, ignore_errors=True)
os.makedirs(home)
os.chmod(home, 0o777)
env = dict(os.environ, HOME=home, NEXUS_HOME=home + "/.nexus", TMPDIR=home)
# The approval request is kept in the running user's own home, so run this as a
# normal user with a home directory; a root shell falls back to nobody.
NOBODY = ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups"] if os.geteuid() == 0 else []
checks = []


def ck(name, cond, detail=""):
    checks.append(bool(cond))
    print(("PASS " if cond else "FAIL ") + name, str(detail)[:300], flush=True)


def cli(*args):
    r = subprocess.run(NOBODY + [BIN] + list(args), capture_output=True,
                       text=True, env=env, timeout=60)
    try:
        return json.loads(r.stdout.strip().splitlines()[-1])
    except Exception:
        return {"ok": False, "raw": (r.stdout + r.stderr)[:300]}


manifest = {"task": "worker reuse fixture", "expiresUnix": int(time.time()) + 3600,
            "chunks": [{"title": "Fixture", "sites": [origin],
                        "actions": ["navigate", "extract"]}]}
mpath = home + "/manifest.json"
open(mpath, "w").write(json.dumps(manifest))
os.chmod(mpath, 0o666)
d = cli("bundle", "declare", "--file", mpath)
bid = d.get("id") or ((d.get("result") or {}).get("bundle") or {}).get("id") or \
      (d.get("result") or {}).get("id")
ck("bundle declare ok", bool(bid), list(d.keys()))
person_approves_bundle(json.dumps(cli("bundle", "approve", "--id", bid)))
a = cli("bundle", "status", "--id", bid)
ck("bundle approve ok", '"approved": true' in json.dumps(a), a)

N = 12
JOBS = 2
tasks = []
for i in range(N):
    tasks.append({
        "id": f"t{i}", "origin": origin, "effect": "mutating",
        "idempotencyKey": f"reuse-key-{i}",
        "steps": [
            {"op": "navigate", "url": f"{url}?t={i}"},
            {"op": "extract", "selector": "#state"},
        ],
    })
tpath = home + "/tasks.jsonl"
open(tpath, "w").write("".join(json.dumps(t) + "\n" for t in tasks))
os.chmod(tpath, 0o666)

# CPU sampling: parallel process tree ke utime+stime ticks, 10ms poll.
CLK = os.sysconf("SC_CLK_TCK")


_pid_ticks = {}


def tree_cpu_s(root):
    # Per-pid last-seen ticks jodo: dead worker ke ticks tree sum se
    # gayab ho jaate hain, isliye har pid ka max yaad rakho.
    stack = [root]
    seen = set()
    while stack:
        pid = stack.pop()
        if pid in seen:
            continue
        seen.add(pid)
        try:
            with open(f"/proc/{pid}/stat") as f:
                parts = f.read().rsplit(") ", 1)[1].split()
            ticks = int(parts[11]) + int(parts[12])  # utime+stime
            if ticks > _pid_ticks.get(pid, 0):
                _pid_ticks[pid] = ticks
            with open(f"/proc/{pid}/task/{pid}/children") as f:
                stack += [int(x) for x in f.read().split()]
        except Exception:
            pass
    return sum(_pid_ticks.values()) / CLK


t0 = time.time()
p = subprocess.Popen(
    NOBODY + [BIN, "parallel", "run", tpath, "--journal", home + "/j.journal",
              "--bundle", bid, "--warm-reuse", "--jobs", str(JOBS), "--per-origin", str(JOBS)],
    stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=env)
cpu_max = 0.0
while p.poll() is None:
    cpu_max = max(cpu_max, tree_cpu_s(p.pid))
    time.sleep(0.01)
out, err = p.communicate()
wall = time.time() - t0
cpu_max = max(cpu_max, tree_cpu_s(p.pid))
events = [json.loads(l) for l in out.splitlines() if l.strip().startswith("{")]
fin = [e for e in events if e.get("event") == "task_finished"]
run_fin = [e for e in events if e.get("event") == "run_finished"]
ck("parallel rc 0", p.returncode == 0, (p.returncode, out[:300], err[:200]))
ck(f"all {N} tasks finished", len(fin) == N, len(fin))
ck("all succeeded", all(e["status"] == "succeeded" for e in fin),
   [(e["taskId"], e["status"]) for e in fin if e["status"] != "succeeded"])


def extract_text(e):
    for s in e.get("stepResults", []):
        if s.get("op") == "extract" and s.get("ok"):
            r = s.get("result") or {}
            return r.get("text") or r.get("value") or json.dumps(r)
    return ""


texts = {e["taskId"]: extract_text(e) for e in fin}
ck("isolation: har task ko prev=none (cookie+local)",
   all("prevCookie=none" in t and "prevLocal=none" in t for t in texts.values()),
   texts)
wids = [e.get("workerId") for e in fin]
ck("workerId reported", all(isinstance(w, int) for w in wids), wids)
ck(f"reuse: distinct workers <= {JOBS + 2} for {N} tasks",
   len(set(wids)) <= JOBS + 2, sorted(set(wids)))
reused = [e for e in fin if e.get("workerReused")]
ck(f"reuse: >= {N - JOBS - 2} tasks on reused worker",
   len(reused) >= N - JOBS - 2, len(reused))
ck("reset verified before reuse",
   all(e.get("resetVerified") for e in fin), [e.get("resetVerified") for e in fin])
if run_fin:
    rf = run_fin[-1]
    ck("run_finished workersSpawned small",
       isinstance(rf.get("workersSpawned"), int) and rf["workersSpawned"] <= JOBS + 2,
       rf.get("workersSpawned"))
cpu_per_task = cpu_max / N
print(f"wall {wall:.2f}s cpu_tree_max {cpu_max:.3f}s cpu/task {cpu_per_task:.3f}s "
      f"distinct_workers {len(set(wids))} reused {len(reused)}")
ck("cpu/task <= 1.0 CPU-s (predeclared limit)", cpu_per_task <= 1.0,
   round(cpu_per_task, 3))
print(f"{sum(checks)}/{len(checks)}")
sys.exit(0 if all(checks) else 1)
