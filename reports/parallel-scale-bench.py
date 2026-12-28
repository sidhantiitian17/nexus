#!/usr/bin/env python3
"""PARALLEL-SCALE-01 (exploratory): 1, 2, 4 and 8 tasks at once, release build,
real Chrome, local pages with 50 ms of server delay per answer.

Two workloads, both judged by the SERVER, not by what Nexus says:
  form   open a form, fill 2 fields, submit, read the receipt (--warm-reuse)
  login  open a sign-in page, fill the password by secretRef, submit, read
         the account page (a worker that held a secret is never reused)
For each run: wall time, whole-machine CPU seconds, peak PSS of every process
of the test user, workers started, duplicate/missing effects, and cookies or
storage of one task seen by another.

Run as root on a throwaway machine with the test approver set up:
  reports/parallel-scale-bench.py [form|login|both] [jobs,jobs,...] [tasks]
NX_PER_ORIGIN sets --per-origin (default: same as jobs), NX_BIN the binary.
"""
import collections, glob, json, os, pwd, re, shutil, subprocess, sys, tempfile, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
USER = os.environ.get("NX_USER", "claude")
KEY = os.environ.get("NEXUS_TEST_APPROVER_KEY", f"/home/{USER}/test-approver.pem")
UID = pwd.getpwnam(USER).pw_uid
SECRET = "Bench-Pw-7741!"
DELAY = 0.05
LOCK = threading.Lock()
EFFECTS, LEAKS = [], []

PAGE = """<!doctype html><html><head><link rel=icon href="data:,"></head><body>
<h1>Order {i}</h1><form method=post action="/submit?i={i}">
<label>Name <input id=name name=name></label>
<label>{lab} <input id=second name=second type="{typ}"></label>
<input type=hidden name=seen id=seen><button id=go>Send</button></form><script>
seen.value=JSON.stringify([document.cookie,Object.keys(localStorage)]);
document.cookie='js_{i}=1; path=/';localStorage.setItem('ls_{i}','1');</script></body></html>"""


class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def send(self, body, code=200, extra=()):
        time.sleep(DELAY)
        body = body.encode()
        self.send_response(code)
        for k, v in extra:
            self.send_header(k, v)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        u = urlparse(self.path)
        if u.path == "/favicon.ico":
            return self.send("", 404)
        i = parse_qs(u.query).get("i", ["?"])[0]
        cookie = self.headers.get("Cookie") or ""
        foreign = [c for c in re.findall(r"(?:js|srv)_(\w+)=", cookie) if c != i]
        if foreign:
            with LOCK:
                LEAKS.append((i, "cookie", foreign))
        if u.path == "/done":
            return self.send(f"<p id=receipt>receipt {i}</p>")
        typ, lab = ("password", "Password") if u.path == "/login" else ("text", "City")
        self.send(PAGE.format(i=i, typ=typ, lab=lab),
                  extra=[("Set-Cookie", f"srv_{i}=1; Path=/; HttpOnly")])

    def do_POST(self):
        i = parse_qs(urlparse(self.path).query)["i"][0]
        q = parse_qs(self.rfile.read(int(self.headers["Content-Length"])).decode())
        jar, store = json.loads(q["seen"][0])
        own = {f"js_{i}=1", f"srv_{i}=1"}
        with LOCK:
            if store or [c for c in jar.split("; ") if c and c not in own]:
                LEAKS.append((i, "storage", jar, store))
            EFFECTS.append((i, q.get("name", [""])[0], q.get("second", [""])[0]))
        self.send("", 303, [("Location", f"/done?i={i}")])

    def log_message(self, *a):
        pass


def pss_mb():
    total = 0
    for d in glob.glob("/proc/[0-9]*"):
        try:
            if os.stat(d).st_uid != UID:
                continue
            with open(d + "/smaps_rollup") as f:
                total += int(re.search(r"^Pss:\s+(\d+)", f.read(), re.M).group(1))
        except (OSError, AttributeError):
            pass
    return total / 1024


def busy_s():
    v = list(map(int, open("/proc/stat").readline().split()[1:9]))
    return (sum(v) - v[3] - v[4]) / os.sysconf("SC_CLK_TCK")


def run(kind, jobs, n, exe, origin, extra=()):
    home = tempfile.mkdtemp(prefix="nxscale-", dir="/tmp")
    shutil.chown(home, USER)
    env = {"HOME": home, "NEXUS_HOME": home + "/.nexus", "TMPDIR": home,
           "PATH": os.environ["PATH"], "NEXUS_TEST_APPROVER_KEY": KEY}
    me = ["setpriv", f"--reuid={UID}", f"--regid={pwd.getpwnam(USER).pw_gid}", "--clear-groups"]

    def sh(*a, inp=None):
        r = subprocess.run(me + list(a), env=env, input=inp, capture_output=True, text=True)
        assert r.returncode == 0, (a[:4], r.stdout[-600:], r.stderr[-600:])
        return r.stdout

    actions = ["navigate", "fill", "click", "wait", "extract"]
    man = {"task": "scale bench", "expiresUnix": int(time.time()) + 3600,
           "chunks": [{"title": "pages", "sites": ["127.0.0.1"],
                       "actions": actions, "sends": ["/submit"]}]}
    open(home + "/m.json", "w").write(json.dumps(man))
    os.chmod(home + "/m.json", 0o644)
    d = json.loads(sh(exe, "bundle", "declare", "--file", home + "/m.json"))
    sh("node", ROOT + "/scripts/test-approver.mjs", "sign", "bundle",
       d["approval"]["humanCommand"].split(" ")[-1])
    if kind == "login":
        sh(exe, "secret", "put", "--id", "bench-login", "--host", "127.0.0.1", inp=SECRET)
    second = {"secretRef": "bench-login"} if kind == "login" else {"value": "Pune"}
    with open(home + "/t.jsonl", "w") as f:
        for i in range(n):
            f.write(json.dumps({
                "id": f"t{i}", "origin": origin, "effect": "mutating",
                "idempotencyKey": f"scale-{kind}-{jobs}-{i:04d}", "steps": [
                    {"op": "navigate", "url": f"{origin}/{kind}?i={i}"},
                    {"op": "fill", "selector": "#name", "value": f"user{i}"},
                    dict({"op": "fill", "selector": "#second"}, **second),
                    {"op": "click", "selector": "#go"},
                    {"op": "wait", "event": "selector", "selector": "#receipt", "timeoutMs": 8000},
                    {"op": "extract", "selector": "#receipt"}]}) + "\n")
    os.chmod(home + "/t.jsonl", 0o644)
    EFFECTS.clear(), LEAKS.clear()
    peak, stop = [0.0], threading.Event()

    def watch():
        while not stop.wait(0.4):
            peak[0] = max(peak[0], pss_mb())
    w = threading.Thread(target=watch)
    b0, t0 = busy_s(), time.monotonic()
    w.start()
    r = subprocess.run(me + [exe, "parallel", "run", home + "/t.jsonl", "--journal", home + "/j",
                             "--jobs", str(jobs), "--per-origin", os.environ.get("NX_PER_ORIGIN", str(jobs)), "--bundle", d["id"],
                             "--warm-reuse", *extra], env=env, capture_output=True, text=True)
    wall, cpu = time.monotonic() - t0, busy_s() - b0
    stop.set(), w.join()
    ev = [json.loads(l) for l in r.stdout.splitlines() if l.startswith("{")]
    fin = next((e for e in ev if e.get("event") == "run_finished"), {})
    done = [e for e in ev if e.get("event") == "task_finished"]
    want = SECRET if kind == "login" else "Pune"
    seen = collections.Counter(EFFECTS)
    good = {(str(i), f"user{i}", want) for i in range(n)}
    ms = sorted(e["durationMs"] for e in done) or [0]
    out = {"kind": kind, "jobs": jobs, "tasks": n,
           "ok": sum(e["status"] == "succeeded" for e in done),
           "wall_s": round(wall, 2), "tasks_per_s": round(n / wall, 2),
           "cpu_s": round(cpu, 1), "cpu_s_per_task": round(cpu / n, 2),
           "cores_busy": round(cpu / wall, 2), "peak_pss_mb": round(peak[0]),
           "task_ms_p50": ms[len(ms) // 2], "workers": fin.get("workersSpawned"),
           "reused": fin.get("warmReused"),
           "duplicate_effects": sum(c - 1 for c in seen.values()),
           "missing_effects": len(good - set(seen)), "wrong_effects": len(set(seen) - good),
           "leaks": len(LEAKS), "secret_in_output": SECRET in r.stdout + r.stderr}
    print(json.dumps(out), flush=True)
    if os.environ.get("NX_DEBUG"):
        print(json.dumps(done[0])[:3000], EFFECTS[:3], LEAKS[:3])
    if out["ok"] != n:
        print([(e["taskId"], e.get("code"), e.get("message")) for e in done
               if e["status"] != "succeeded"][:4], r.stderr[-400:], flush=True)
    shutil.rmtree(home, ignore_errors=True)


def main():
    kinds = sys.argv[1] if len(sys.argv) > 1 else "both"
    jobs = [int(x) for x in (sys.argv[2] if len(sys.argv) > 2 else "1,2,4,8").split(",")]
    n = int(sys.argv[3]) if len(sys.argv) > 3 else 24
    exe = "/tmp/nexus-scale-bench"
    shutil.copy(os.environ.get("NX_BIN", ROOT + "/native/target/release/nexus"), exe)
    os.chmod(exe, 0o755)
    srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    origin = f"http://127.0.0.1:{srv.server_address[1]}"
    print(f"# cores={os.cpu_count()} load={os.getloadavg()[0]:.2f} delay={DELAY}s", flush=True)
    for kind in ("form", "login") if kinds == "both" else (kinds,):
        for j in jobs:
            run(kind, j, n if kind == "form" else max(8, n // 2), exe, origin)


main()
