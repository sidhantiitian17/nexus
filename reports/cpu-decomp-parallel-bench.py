#!/usr/bin/env python3
"""CPU-DECOMP-01 parallel churn check: gated parallel run, N form
tasks cycling 4 origins (cost-rerun shape) vs single origin.
Reports workersSpawned/workersReused/resetVerified + proc-tree CPU.
"""
import hashlib, json, os, shutil, subprocess, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import importlib.util
spec = importlib.util.spec_from_file_location(
    "decomp", os.path.join(os.path.dirname(__file__), "cpu-decomp-bench.py"))
# reuse PAGE/tree_cpu_s/as_nobody without running main
src = open(spec.origin).read().split("def main()")[0]
g = {"__name__": "decomp"}
exec(src, g)
PAGE, tree_cpu_s, as_nobody, BIN, SRC = (g["PAGE"], g["tree_cpu_s"],
                                         g["as_nobody"], g["BIN"], g["SRC"])


class H(BaseHTTPRequestHandler):
    foreign = ""

    def do_GET(self):
        body = PAGE.format(foreign=self.foreign).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length") or 0))
        body = b'{"ok":true}'
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass


def run(label, origins, n_tasks, jobs, per_origin):
    home = f"/tmp/cpu-decomp-par-{label}"
    shutil.rmtree(home, ignore_errors=True)
    os.makedirs(home)
    os.chmod(home, 0o777)
    env = dict(os.environ, HOME=home, NEXUS_HOME=home + "/.nexus",
               TMPDIR=home, PATH="/usr/bin:/bin")
    manifest = {"task": "cpu decomp par",
                "expiresUnix": int(time.time()) + 3600,
                "chunks": [{"title": "fixture", "sites": origins,
                            "actions": ["navigate", "discover", "click",
                                        "fill", "press", "extract",
                                        "wait", "assert"]}]}
    mpath = home + "/manifest.json"
    open(mpath, "w").write(json.dumps(manifest))
    os.chmod(mpath, 0o644)
    out = subprocess.run(as_nobody([BIN, "bundle", "declare",
                                    "--file", mpath]), env=env,
                         capture_output=True, text=True, timeout=30)
    bid = json.loads(out.stdout.strip().splitlines()[-1])["id"]
    subprocess.run(as_nobody([BIN, "bundle", "approve", "--id", bid]),
                   env=env, capture_output=True, text=True, timeout=30)
    tasks = []
    for i in range(n_tasks):
        origin = origins[i % len(origins)]
        tasks.append({
            "id": f"t{i}", "origin": origin, "effect": "mutating",
            "idempotencyKey": f"idem-{label}-{i}",
            "steps": [
                {"op": "navigate", "url": origin + "/"},
                {"op": "fill", "selector": "#name", "value": "Asha"},
                {"op": "fill", "selector": "#qty", "value": "3"},
                {"op": "fill", "selector": "#code", "value": "1234"},
                {"op": "click", "selector": "#submit"},
                {"op": "wait", "event": "selector",
                 "selector": "#confirmation", "timeoutMs": 5000}]})
    tpath = home + "/tasks.jsonl"
    open(tpath, "w").write("".join(json.dumps(t) + "\n" for t in tasks))
    os.chmod(tpath, 0o644)
    print(f"loadavg before {label}", os.getloadavg(), flush=True)
    t0 = time.monotonic()
    p = subprocess.Popen(
        as_nobody([BIN, "parallel", "run", tpath, "--warm-reuse",
                   "--journal", home + "/journal.jsonl",
                   "--jobs", str(jobs), "--per-origin", str(per_origin),
                   "--timeout-ms", "15000",
                   "--bundle", bid]),
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=env,
        cwd=home)
    # sample tree cpu while running; final via cutime of p after wait
    peak = 0.0
    lines = []

    def reader():
        for line in p.stdout:
            lines.append(line)
    th = threading.Thread(target=reader, daemon=True)
    th.start()
    while p.poll() is None:
        c, _ = tree_cpu_s(p.pid)
        peak = max(peak, c)
        time.sleep(0.05)
    th.join(timeout=5)
    wall = time.monotonic() - t0
    # p reaped by poll; its own ticks lost except sampled peak (includes
    # cutime of dead workers while alive). Report sampled peak.
    events = [json.loads(l) for l in lines if l.strip()]
    fin = [e for e in events if e.get("event") == "run_finished"]
    tf = [e for e in events if e.get("event") == "task_finished"]
    res = {"label": label, "n": n_tasks, "jobs": jobs,
           "per_origin": per_origin, "origins": len(origins),
           "wall_s": round(wall, 2),
           "cpu_s_sampled_peak": round(peak, 2),
           "cpu_s_per_task_sampled": round(peak / n_tasks, 3),
           "succeeded": sum(1 for e in tf if e["status"] == "succeeded"),
           "workerReused": sum(1 for e in tf if e.get("workerReused")),
           "resetVerified": sum(1 for e in tf if e.get("resetVerified")),
           "warmReady": sum(1 for e in tf if e.get("warmReady")),
           "durationMs_sum": sum(e["durationMs"] for e in tf),
           "workersSpawned": fin[0].get("workersSpawned") if fin else None,
           "workersReused_fin": fin[0].get("workersReused") if fin else None,
           "rc": p.returncode}
    print(json.dumps(res), flush=True)
    return res


def main():
    shutil.copy(SRC, BIN)
    os.chmod(BIN, 0o755)
    print("binary sha256",
          hashlib.sha256(open(SRC, "rb").read()).hexdigest())
    print("loadavg", os.getloadavg(), "nproc", os.cpu_count())
    srvs, origins = [], []
    for _ in range(4):
        srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        srvs.append(srv)
        origins.append(f"http://127.0.0.1:{srv.server_address[1]}")
    H.foreign = origins[1]
    for rep in range(2):
        run(f"p4o4-{rep}", origins, 16, 4, 2)
        run(f"p4o1-{rep}", origins[:1], 16, 4, 2)
        run(f"s1o4-{rep}", origins, 8, 1, 1)


if __name__ == "__main__":
    main()
