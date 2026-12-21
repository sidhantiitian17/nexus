#!/usr/bin/env python3
"""CPU-COST proof: CPU-seconds per task, protocol frozen in docs/CPU-COST.md.

Fixed loopback fixture, fixed task (navigate -> discover -> fill -> click ->
extract), exactly-one server-recorded effect per task. CPU from
/proc/<pid>/stat ticks: nexus pid (utime+stime) and the live Chrome tree
(utime+stime+cutime+cstime of every live descendant), reported separately.
Warm: 1 untimed warm-up + N_warm timed tasks in one process. Cold: N_cold
fresh processes (fresh HOME, shared seeded NEXUS_HOME primed by one untimed
run). Median primary, min/max, loadavg per run.

Rerun: NEXUS_BIN=<release nexus> NEXUS_CHROME_PATH=<chrome> \
       python3 reports/cpu-cost-proof.py
Output: CPU_COST_OUT or reports/baseline-logs/cpu-cost.json
Runner: root -> nobody drop (sandbox on), non-root -> current user.
"""
import hashlib, json, os, shutil, statistics, subprocess, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

BIN_SRC = Path(os.environ["NEXUS_BIN"])
BIN_SHA = hashlib.sha256(BIN_SRC.read_bytes()).hexdigest()
TCK = os.sysconf("SC_CLK_TCK")
WARM_N = int(os.environ.get("CPU_COST_WARM_N", "30"))
COLD_N = int(os.environ.get("CPU_COST_COLD_N", "10"))
ROOT = Path(os.environ.get("CPU_COST_ROOT", "/tmp/cpu-cost-proof"))
shutil.rmtree(ROOT, ignore_errors=True)
ROOT.mkdir(parents=True)
shutil.copy(BIN_SRC, ROOT / "nexus")
os.chmod(ROOT / "nexus", 0o755)
RUNNER = "root-drop-to-nobody" if os.geteuid() == 0 else "current-user"

EFFECTS = {}
LOCK = threading.Lock()
PAGE = ("<!doctype html><html><body><form onsubmit='return false'>"
        "<input id=q name=q aria-label=Query>"
        "<button id=go type=button onclick=\"fetch('/effect?n={n}',{{method:'POST'}})"
        ".then(()=>{{out.textContent='done '+q.value}})\">Go</button>"
        "<output id=out>idle</output></form></body></html>")


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        n = self.path.split("n=")[-1]
        body = PAGE.format(n=n).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        n = self.path.split("n=")[-1]
        with LOCK:
            EFFECTS.setdefault(n, []).append(time.monotonic_ns())
        self.send_response(200)
        self.send_header("Content-Length", "2")
        self.end_headers()
        self.wfile.write(b"ok")


srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
BASE = f"http://127.0.0.1:{srv.server_address[1]}/"


def stat(pid):
    f = (Path("/proc") / str(pid) / "stat").read_text().rsplit(")", 1)[1].split()
    # fields after ')' start at index 0 = state; utime=11 stime=12 cutime=13 cstime=14
    return int(f[11]), int(f[12]), int(f[13]), int(f[14])


def children(pid):
    out = []
    for t in (Path("/proc") / str(pid) / "task").glob("*/children"):
        try:
            out.extend(int(x) for x in t.read_text().split())
        except (FileNotFoundError, ProcessLookupError):
            pass
    return out


def sample(pid):
    """(nexus ticks, chrome tree ticks, processes in tree)."""
    u, s, _, _ = stat(pid)
    tree, seen, pending = 0, set(), children(pid)
    while pending:
        p = pending.pop()
        if p in seen:
            continue
        seen.add(p)
        try:
            a, b, c, d = stat(p)
            tree += a + b + c + d
            pending.extend(children(p))
        except (FileNotFoundError, ProcessLookupError, IndexError):
            continue
    return u + s, tree, len(seen)


def loadavg():
    return [float(x) for x in Path("/proc/loadavg").read_text().split()[:3]]


class Nexus:
    def __init__(self, home, shared):
        env = {k: v for k, v in os.environ.items() if "PROXY" not in k.upper()}
        env.update(HOME=str(home), NEXUS_HOME=str(shared))
        cmd = [str(ROOT / "nexus"), "--jsonl"]
        if RUNNER == "root-drop-to-nobody":
            cmd = ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups"] + cmd
        self.p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  text=True, env=env)
        self.seq = 0
        # setpriv execs in place, so the pid is nexus itself.

    def op(self, name, **kw):
        self.seq += 1
        self.p.stdin.write(json.dumps({"id": self.seq, "op": name, **kw}) + "\n")
        self.p.stdin.flush()
        line = self.p.stdout.readline()
        if not line:
            raise RuntimeError(f"nexus exited before {name} rc={self.p.poll()}")
        r = json.loads(line)
        if not r.get("ok"):
            raise RuntimeError(f"{name} failed: {r}")
        return r

    def task(self, nonce):
        self.op("navigate", url=BASE + f"?n={nonce}", timeoutMs=30000)
        self.op("discover")
        self.op("fill", target="#q", value="synthetic")
        self.op("click", target="#go")
        return self.op("extract", target="#out")

    def close(self):
        try:
            self.op("exit")
        except RuntimeError:
            pass
        return self.p.wait(timeout=15)


def mkhome(name):
    d = ROOT / name
    d.mkdir()
    if RUNNER == "root-drop-to-nobody":
        os.chown(d, 65534, 65534)
    return d


SHARED = mkhome("nexus-home")


def effect_count(nonce):
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        with LOCK:
            if EFFECTS.get(nonce):
                break
        time.sleep(0.005)
    time.sleep(0.05)
    with LOCK:
        return len(EFFECTS.get(nonce, []))


def summary(vals):
    return {"n": len(vals), "median": round(statistics.median(vals), 4),
            "min": round(min(vals), 4), "max": round(max(vals), 4)}


# Priming run (untimed): harvests the font seed into SHARED.
prime = Nexus(mkhome("home-prime"), SHARED)
prime.task("prime")
prime.close()

# Cold
cold = []
for i in range(COLD_N):
    nonce = f"cold-{i}"
    la0 = loadavg()
    nx = Nexus(mkhome(f"home-cold-{i}"), SHARED)
    nx.task(nonce)
    nt, ct, procs = sample(nx.p.pid)
    la1 = loadavg()
    rc = nx.close()
    eff = effect_count(nonce)
    run = {"idx": i, "nexusCpuS": nt / TCK, "chromeTreeCpuS": ct / TCK,
           "totalCpuS": (nt + ct) / TCK, "treeProcesses": procs, "effects": eff,
           "exitCode": rc, "loadavgBefore": la0, "loadavgAfter": la1}
    cold.append(run)
    print("cold", i, run["nexusCpuS"], run["chromeTreeCpuS"], run["totalCpuS"],
          "eff", eff, "load", la0[0], la1[0], flush=True)

# Warm
la0 = loadavg()
nx = Nexus(mkhome("home-warm"), SHARED)
nx.task("warm-warmup")
warm = []
for i in range(WARM_N):
    nonce = f"warm-{i}"
    a = sample(nx.p.pid)
    nx.task(nonce)
    b = sample(nx.p.pid)
    warm.append({"idx": i, "nexusCpuS": (b[0] - a[0]) / TCK,
                 "chromeTreeCpuS": (b[1] - a[1]) / TCK,
                 "totalCpuS": (b[0] - a[0] + b[1] - a[1]) / TCK})
la1 = loadavg()
warm_rc = nx.close()
for w in warm:
    w["effects"] = effect_count(f"warm-{w['idx']}")
print("warm load", la0, la1, flush=True)

valid = (all(r["effects"] == 1 and r["exitCode"] == 0 for r in cold)
         and all(w["effects"] == 1 for w in warm) and warm_rc == 0)
out = {
    "protocol": "docs/CPU-COST.md", "binarySha256": BIN_SHA, "runnerMode": RUNNER,
    "clkTck": TCK, "warmN": WARM_N, "coldN": COLD_N, "valid": valid,
    "cold": {k: summary([r[k] for r in cold]) for k in
             ("nexusCpuS", "chromeTreeCpuS", "totalCpuS")},
    "warm": {k: summary([r[k] for r in warm]) for k in
             ("nexusCpuS", "chromeTreeCpuS", "totalCpuS")},
    "warmAggregatePerTask": {k: round(sum(r[k] for r in warm) / len(warm), 4) for k in
                             ("nexusCpuS", "chromeTreeCpuS", "totalCpuS")},
    "warmLoadavg": [la0, la1], "coldRuns": cold, "warmRuns": warm,
}
out["verdict"] = ("invalid" if not valid else
                  "met" if out["cold"]["totalCpuS"]["median"] <= 1.0 else "not met")
dest = Path(os.environ.get("CPU_COST_OUT",
            Path(__file__).parent / "baseline-logs" / "cpu-cost.json"))
dest.write_text(json.dumps(out, indent=1))
print(json.dumps({k: out[k] for k in ("valid", "verdict", "cold", "warm",
                                       "warmAggregatePerTask")}, indent=1))
srv.shutdown()
