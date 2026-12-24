#!/usr/bin/env python3
"""LATENCY-02/03 paired proof (Dot reviews 2026-12-19 12:12/12:35 IST):
same release build, instrumentation off vs on, paired cold starts
(alternating order, fresh process + fresh HOME har run), steady-state
alag. Bahari (client-side) wall har op ka naapa jaata hai — andar ka
profile sirf on runs mein hai. Cold p95 n=6 par small-n hai, label
saaf hai; share session-scoped hai, general workload nahi.

LATENCY-03: profiling opt-in hai, isliye "default" runs (env var
bilkul absent) bhi hain — unmein kuch record nahi hona chahiye.

Rerun: NEXUS_BIN=<release binary> python3 reports/latency-paired-proof.py
Output: LATENCY_OUT env ya reports/baseline-logs/latency-03-paired.json
(nexus root ke relative).

Runner mode (Dot review 2026-12-19 13:40 IST): root se chalao toh
binary nobody (65534) par drop hota hai (Chrome sandbox); non-root
se chalao toh binary seedha current user se chalta hai — koi chown /
setpriv nahi. Mode output JSON ke `runnerMode` mein record hota hai,
taaki rerun evidence kis mode mein aaya saaf rahe."""
import hashlib, json, os, shutil, statistics, subprocess, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

BIN_SRC = Path(os.environ.get(
    "NEXUS_BIN",
    os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")))
BIN_SHA = hashlib.sha256(BIN_SRC.read_bytes()).hexdigest()
ROOT = Path("/tmp/latency-paired-proof")
shutil.rmtree(ROOT, ignore_errors=True)
ROOT.mkdir(parents=True)
shutil.copy(BIN_SRC, ROOT / "nexus")
subprocess.run(["chmod", "755", str(ROOT / "nexus")], check=True)

class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        body = b"""<html><body><div id=msg>HELLO</div>
        <input id=name><button id=go onclick="document.getElementById('msg').textContent='DONE:'+document.getElementById('name').value">go</button>
        </body></html>"""
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers(); self.wfile.write(body)

srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
port = srv.server_address[1]
threading.Thread(target=srv.serve_forever, daemon=True).start()
URL = f"http://127.0.0.1:{port}/"

def pct(vals, q):
    vals = [v for v in vals if v is not None]
    if not vals: return None
    s = sorted(vals)
    import math
    rank = max(1, math.ceil(q / 100 * len(s)))
    return round(s[rank - 1], 3)

RUNNER_MODE = ("root-drop-to-nobody" if os.geteuid() == 0
               else "current-user")

def one_run(mode, idx):
    home = ROOT / f"home-{mode}-{idx}"
    home.mkdir(parents=True)
    subprocess.run(["chmod", "-R", "a+rwX", str(ROOT)], check=True)
    if RUNNER_MODE == "root-drop-to-nobody":
        os.chown(home, 65534, 65534)
    env = {k: v for k, v in os.environ.items() if "PROXY" not in k.upper()}
    env.update(HOME=str(home), NEXUS_HOME=str(home))
    if mode in ("off", "on"):
        env["NEXUS_LATENCY_PROFILE"] = mode
    else:  # default: env var bilkul absent (opt-in proof)
        env.pop("NEXUS_LATENCY_PROFILE", None)
    cmd = ([str(ROOT / "nexus"), "--jsonl"]
           if RUNNER_MODE == "current-user" else
           ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups",
            str(ROOT / "nexus"), "--jsonl"])
    proc = subprocess.Popen(
        cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
        env=env)
    seq = 0
    walls = {}
    def op(name, **kw):
        nonlocal seq; seq += 1
        t0 = time.perf_counter()
        proc.stdin.write(json.dumps({"id": seq, "op": name, **kw}) + "\n")
        proc.stdin.flush()
        line = proc.stdout.readline()
        if not line:
            raise RuntimeError(
                f"nexus exited before answering {name} "
                f"(runnerMode={RUNNER_MODE}, returncode={proc.poll()})")
        r = json.loads(line)
        wall = (time.perf_counter() - t0) * 1000
        walls.setdefault(name, []).append(round(wall, 3))
        return r, wall
    r, cold_wall = op("navigate", url=URL, timeoutMs=30000)
    assert r["ok"], r
    N = 20
    for i in range(N):
        assert op("discover")[0]["ok"]
        assert op("fill", selector="#name", value=f"v{i}")[0]["ok"]
        assert op("click", selector="#go")[0]["ok"]
        assert op("extract", selector="#msg")[0]["ok"]
    for _ in range(100):
        assert op("ping")[0]["ok"]
    r, _ = op("latency")
    assert r["ok"], r
    prof = r["result"]
    op("exit")
    proc.wait(timeout=10)
    return {"mode": mode, "idx": idx, "coldNavigateExternalMs": round(cold_wall, 3),
            "externalWallsMs": walls, "profile": prof}

PAIRS = 6
runs = []
for i in range(PAIRS):
    order = ["off", "on"] if i % 2 == 0 else ["on", "off"]  # alternating
    for mode in order:
        run = one_run(mode, i)
        runs.append(run)
        print(mode, i, "coldExtMs", run["coldNavigateExternalMs"],
              "samples", run["profile"]["totalSamples"],
              "marks", run["profile"]["launchMarks"]["launchToReadyMs"],
              run["profile"]["launchMarks"]["firstNavigateWallMs"], flush=True)
for i in range(2):
    run = one_run("default", i)
    runs.append(run)
    print("default", i, "coldExtMs", run["coldNavigateExternalMs"],
          "samples", run["profile"]["totalSamples"],
          "enabled", run["profile"]["instrumentationEnabled"], flush=True)

checks = []
def check(name, cond, detail=""):
    checks.append({"name": name, "pass": bool(cond), "detail": str(detail)})
    print(("PASS " if cond else "FAIL ") + name, detail)

off = [r for r in runs if r["mode"] == "off"]
on = [r for r in runs if r["mode"] == "on"]
default = [r for r in runs if r["mode"] == "default"]
check("paired runs complete", len(off) == PAIRS and len(on) == PAIRS)
check("off records nothing",
      all(r["profile"]["totalSamples"] == 0
          and r["profile"]["instrumentationEnabled"] is False for r in off))
check("default (env absent) records nothing — opt-in",
      len(default) == 2
      and all(r["profile"]["totalSamples"] == 0
              and r["profile"]["instrumentationEnabled"] is False
              and r["profile"]["launchMarks"]["launchToReadyMs"] is None
              for r in default))
check("on records all ops",
      all(r["profile"]["totalSamples"] == 1 + 4 * 20 + 100
          and r["profile"]["instrumentationEnabled"] is True for r in on))
check("share/cpu scope labels",
      all(r["profile"]["shareScope"] == "session_samples_only"
          and r["profile"]["cpuScope"] == "process_run_level" for r in runs))
check("on launch marks present, ordered",
      all(r["profile"]["launchMarks"]["launchToReadyMs"] is not None
          and r["profile"]["launchMarks"]["launchToReadyMs"] > 0
          and r["profile"]["launchMarks"]["firstNavigateWallMs"] is not None
          for r in on))
check("off launch marks null",
      all(r["profile"]["launchMarks"]["launchToReadyMs"] is None for r in off))

summary = {}
for mode, group in (("off", off), ("on", on), ("default", default)):
    cold = [r["coldNavigateExternalMs"] for r in group]
    summary[mode] = {"coldNavigateExternalMs": {
        "n": len(cold), "values": cold, "p50": pct(cold, 50),
        "p95SmallN": pct(cold, 95), "min": min(cold), "max": max(cold)}}
    for opname in ("discover", "fill", "click", "extract", "ping"):
        vals = [v for r in group for v in r["externalWallsMs"][opname]]
        summary[mode][opname] = {"n": len(vals), "p50": pct(vals, 50),
                                 "p95": pct(vals, 95)}
summary["onLaunchMarks"] = {
    k: {"n": len(on),
        "p50": pct([r["profile"]["launchMarks"][k] for r in on], 50),
        "values": [r["profile"]["launchMarks"][k] for r in on]}
    for k in ("launchToReadyMs", "readyToFirstNavigateMs",
              "readyToFirstNavigateDispatchMs",
              "firstNavigateDispatchToEndMs", "firstNavigateWallMs")}
summary["onNexusCpuMs"] = [r["profile"]["nexusCpuMs"] for r in on]
print(json.dumps(summary, indent=1))

out = {"binarySha256": BIN_SHA, "pairs": PAIRS, "fixture": "local http 127.0.0.1",
       "runnerMode": RUNNER_MODE, "checks": checks, "summary": summary,
       "runs": runs}
out_path = Path(os.environ.get(
    "LATENCY_OUT",
    str(Path(__file__).resolve().parent / "baseline-logs" / "latency-03-paired.json")))
out_path.parent.mkdir(parents=True, exist_ok=True)
out_path.write_text(json.dumps(out, indent=1))
print("wrote", out_path)
failed = [c for c in checks if not c["pass"]]
print(f"{len(checks)-len(failed)}/{len(checks)} checks pass")
raise SystemExit(1 if failed else 0)
