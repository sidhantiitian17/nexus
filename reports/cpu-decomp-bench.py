#!/usr/bin/env python3
"""CPU-DECOMP-01: per-phase CPU/wall decomposition of one gated,
reused parallel worker task (form-fill-submit shape, mirroring
cost-rerun-20261222: navigate + 3 fill + click + wait + reset,
foreign probes on page so Fetch interception is exercised).

Method: proc-tree CPU ticks (utime+stime+cutime+cstime summed over
worker + all descendants, /proc/<pid>/stat) sampled immediately
before/after each JSONL op; deltas aggregated over N tasks after
warmup, divided by N. Wall = monotonic around op round-trip.
Worker runs as nobody (setpriv), gated bundle pinned to fixture
origin, --prelaunch like parallel spawn_worker. Fixture is
loopback-only, in-process. No secrets involved.
"""
import hashlib, json, os, shutil, statistics, subprocess, sys
import threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-cpu-decomp"
N_TASKS = int(os.environ.get("N_TASKS", "12"))
RUNS = int(os.environ.get("RUNS", "3"))
CLK = os.sysconf("SC_CLK_TCK")

PAGE = """<!doctype html><html><head><title>form</title>
<script src="{foreign}/foreign-probe?kind=script"></script></head><body>
<img src="{foreign}/foreign-probe?kind=img" alt="">
<script>navigator.sendBeacon&&navigator.sendBeacon("{foreign}/foreign-probe?kind=beacon","x")</script>
<input id="name"><input id="qty"><input id="code">
<button id="submit">Submit</button><div id="out"></div>
<script>
document.getElementById('submit').onclick = async () => {{
  const r = await fetch('/effect', {{method:'POST', body: JSON.stringify({{
    name: document.getElementById('name').value,
    qty: document.getElementById('qty').value,
    code: document.getElementById('code').value}})}});
  if (r.ok) document.getElementById('out').innerHTML = '<div id="confirmation">done</div>';
}};
</script></body></html>"""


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
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass


def tree_cpu_s(root_pid):
    # ppid map from /proc
    ppid = {}
    ticks = {}
    for name in os.listdir("/proc"):
        if not name.isdigit():
            continue
        try:
            with open(f"/proc/{name}/stat", "rb") as f:
                data = f.read().decode(errors="replace")
            rest = data[data.rindex(")") + 2:].split()
            ppid[int(name)] = int(rest[1])
            # rest[11]=utime rest[12]=stime rest[13]=cutime rest[14]=cstime
            ticks[int(name)] = sum(int(rest[i]) for i in (11, 12, 13, 14))
        except (OSError, ValueError, IndexError):
            continue
    total = 0
    stack = [root_pid]
    seen = set()
    children = {}
    for pid, pp in ppid.items():
        children.setdefault(pp, []).append(pid)
    while stack:
        pid = stack.pop()
        if pid in seen:
            continue
        seen.add(pid)
        total += ticks.get(pid, 0)
        stack.extend(children.get(pid, []))
    return total / CLK, len(seen)


def as_nobody(cmd):
    if os.geteuid() == 0:
        return ["setpriv", "--reuid=65534", "--regid=65534",
                "--clear-groups"] + cmd
    return cmd


def one_run(run_idx, origin, foreign):
    home = f"/tmp/cpu-decomp-home{run_idx}"
    shutil.rmtree(home, ignore_errors=True)
    os.makedirs(home)
    os.chmod(home, 0o777)
    env = dict(os.environ, HOME=home, NEXUS_HOME=home + "/.nexus",
               TMPDIR=home, PATH="/usr/bin:/bin")
    # bundle declare+approve in the worker's own NEXUS_HOME
    manifest = {"task": "cpu decomp", "expiresUnix": int(time.time()) + 3600,
                "chunks": [{"title": "fixture", "sites": [origin],
                            "actions": ["navigate", "discover", "click",
                                        "fill", "press", "extract",
                                        "wait", "assert"]}]}
    mpath = home + "/manifest.json"
    with open(mpath, "w") as f:
        json.dump(manifest, f)
    os.chmod(mpath, 0o644)
    out = subprocess.run(as_nobody([BIN, "bundle", "declare",
                                    "--file", mpath]),
                         env=env, capture_output=True, text=True, timeout=30)
    decl = json.loads(out.stdout.strip().splitlines()[-1])
    assert decl.get("ok"), decl
    bid = decl["id"]
    out = subprocess.run(as_nobody([BIN, "bundle", "approve", "--id", bid]),
                         env=env, capture_output=True, text=True, timeout=30)
    assert json.loads(out.stdout.strip().splitlines()[-1]).get("ok")

    t_spawn = time.monotonic()
    cpu0, _ = tree_cpu_s(os.getpid())  # placeholder, replaced below
    p = subprocess.Popen(
        as_nobody([BIN, "--jsonl", "--prelaunch", "--bundle", bid,
                   "--bundle-origin", origin]),
        stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL, text=True, env=env, cwd=home)
    root = p.pid
    seq = [0]

    def op(phase, agg, **kw):
        seq[0] += 1
        kw["id"] = str(seq[0])
        c0, _ = tree_cpu_s(root)
        t0 = time.monotonic()
        p.stdin.write(json.dumps(kw) + "\n")
        p.stdin.flush()
        line = p.stdout.readline()
        t1 = time.monotonic()
        c1, nproc = tree_cpu_s(root)
        r = json.loads(line) if line.strip() else {}
        if agg is not None:
            a = agg.setdefault(phase, {"cpu": 0.0, "wall": 0.0, "n": 0})
            a["cpu"] += max(0.0, c1 - c0)
            a["wall"] += t1 - t0
            a["n"] += 1
        return r

    # launch phase: spawn -> warm ready (poll ping like parallel)
    c_launch0, _ = tree_cpu_s(root)
    warm = False
    while time.monotonic() - t_spawn < 30:
        r = op("launch_poll", None, op="ping", timeoutMs=10000)
        res = r.get("result") or {}
        if res.get("prelaunch") == "ready" or res.get("warm"):
            warm = True
            break
        time.sleep(0.05)
    c_launch1, nproc = tree_cpu_s(root)
    launch = {"wall_s": time.monotonic() - t_spawn,
              "cpu_s": max(0.0, c_launch1 - c_launch0),
              "warm": warm, "procs": nproc}

    def task(agg):
        r = op("navigate", agg, op="navigate", url=origin + "/",
               timeoutMs=15000)
        assert r.get("ok"), r
        for sel, val in (("#name", "Asha"), ("#qty", "3"),
                         ("#code", "1234")):
            r = op("fill", agg, op="fill", selector=sel, value=val,
                   timeoutMs=10000)
            assert r.get("ok"), r
        r = op("click", agg, op="click", selector="#submit",
               timeoutMs=10000)
        assert r.get("ok"), r
        r = op("wait", agg, op="wait", event="selector",
               selector="#confirmation", timeoutMs=5000)
        assert r.get("ok"), r
        r = op("reset", agg, op="reset", timeoutMs=10000)
        assert r.get("ok") and (r.get("result") or {}).get(
            "cookiesCleared"), r

    for _ in range(2):  # warmup tasks, not measured
        task(None)
    agg = {}
    c_all0, _ = tree_cpu_s(root)
    t_all0 = time.monotonic()
    for _ in range(N_TASKS):
        task(agg)
    total = {"cpu_per_task": (tree_cpu_s(root)[0] - c_all0) / N_TASKS,
             "wall_per_task": (time.monotonic() - t_all0) / N_TASKS}
    # discover measured separately (not in cost workload steps)
    dagg = {}
    for _ in range(6):
        r = op("navigate2", None, op="navigate", url=origin + "/",
               timeoutMs=15000)
        assert r.get("ok"), r
        r = op("discover", dagg, op="discover", timeoutMs=15000)
        assert r.get("ok"), str(r)[:400]
        r = op("reset2", None, op="reset", timeoutMs=10000)
        assert r.get("ok"), r
    # idle burn: 2s with page loaded vs after reset
    op("navigate3", None, op="navigate", url=origin + "/", timeoutMs=15000)
    c0, _ = tree_cpu_s(root)
    time.sleep(2.0)
    idle_page_cpu_s_per_s = (tree_cpu_s(root)[0] - c0) / 2.0
    op("reset3", None, op="reset", timeoutMs=10000)
    c0, _ = tree_cpu_s(root)
    time.sleep(2.0)
    idle_blank_cpu_s_per_s = (tree_cpu_s(root)[0] - c0) / 2.0
    # exit phase
    c0, _ = tree_cpu_s(root)
    t0 = time.monotonic()
    try:
        op("exit", None, op="exit", timeoutMs=5000)
    except Exception:
        pass
    try:
        p.wait(timeout=10)
    except subprocess.TimeoutExpired:
        p.kill()
        p.wait()
    exit_phase = {"wall_s": time.monotonic() - t0}
    phases = {k: {"cpu_s_per_task": v["cpu"] / N_TASKS,
                  "wall_ms_per_op": 1000 * v["wall"] / v["n"],
                  "ops_per_task": v["n"] / N_TASKS}
              for k, v in agg.items()}
    phases["discover"] = {
        "cpu_s_per_task": dagg["discover"]["cpu"] / 6,
        "wall_ms_per_op": 1000 * dagg["discover"]["wall"] / 6,
        "ops_per_task": 1.0, "note": "not in cost workload"}
    return {"run": run_idx, "launch": launch, "phases": phases,
            "total_measured": total,
            "idle_page_cpu_s_per_s": idle_page_cpu_s_per_s,
            "idle_blank_cpu_s_per_s": idle_blank_cpu_s_per_s,
            "exit": exit_phase}


def main():
    shutil.copy(SRC, BIN)
    os.chmod(BIN, 0o755)
    print("binary", SRC)
    print("binary sha256",
          hashlib.sha256(open(SRC, "rb").read()).hexdigest())
    print("loadavg", os.getloadavg(), "nproc", os.cpu_count(),
          "clk_tck", CLK, "n_tasks", N_TASKS, "runs", RUNS)
    foreign_srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
    threading.Thread(target=foreign_srv.serve_forever, daemon=True).start()
    foreign = f"http://127.0.0.1:{foreign_srv.server_address[1]}"
    H.foreign = foreign
    srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    origin = f"http://127.0.0.1:{srv.server_address[1]}"
    results = []
    for i in range(RUNS):
        print(f"loadavg before run {i}", os.getloadavg(), flush=True)
        r = one_run(i, origin, foreign)
        results.append(r)
        print(json.dumps(r, indent=1), flush=True)
    # median summary
    print("=== MEDIAN of", RUNS, "runs ===")
    keys = results[0]["phases"].keys()
    for k in keys:
        cpu = statistics.median(r["phases"][k]["cpu_s_per_task"]
                                for r in results)
        wall = statistics.median(r["phases"][k]["wall_ms_per_op"]
                                 for r in results)
        print(f"{k:10s} cpu_s/task={cpu:.4f} wall_ms/op={wall:.1f} "
              f"ops/task={results[0]['phases'][k]['ops_per_task']}")
    for label, fn in [
            ("launch_cpu_s", lambda r: r["launch"]["cpu_s"]),
            ("launch_wall_s", lambda r: r["launch"]["wall_s"]),
            ("total_cpu_s/task", lambda r: r["total_measured"]["cpu_per_task"]),
            ("total_wall_s/task", lambda r: r["total_measured"]["wall_per_task"]),
            ("idle_page_cpu/s", lambda r: r["idle_page_cpu_s_per_s"]),
            ("idle_blank_cpu/s", lambda r: r["idle_blank_cpu_s_per_s"])]:
        print(f"{label:20s} median={statistics.median(fn(r) for r in results):.4f} "
              f"values={[round(fn(r),4) for r in results]}")
    print("SUMMARY_JSON", json.dumps(results))


if __name__ == "__main__":
    main()
