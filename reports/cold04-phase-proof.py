#!/usr/bin/env python3
"""COLD-04 proof (Claude order + Dot verdict 2026-12-21): fixed
phase harness, nonnegative residual gate.

Har run fresh process, fresh HOME, shared NEXUS_HOME (font seed
pehle run mein harvest, baad ke runs mein seed copy — dono
label alag). Loopback fixture, server-recorded exactly-one
effect. Checks (koi fail = proof fail):
  - har run residualGate == "pass" (residual >= -1 ms epsilon)
  - saare named phases present aur >= 0
    (fontSeed/targetWait/attach/enables/harvest)
  - phaseSum + residual ~= launchToReady (rounding tolerance 0.01)
  - exactly-one effect, exit 0
Phase p50s report hote hain; p99 claim is N par nahi.
Residual mein fork/proxy/pipe + ensure_ready ke extra enables
aate hain — phase sum use chhupata nahi.

Rerun: NEXUS_BIN=<release binary> python3 reports/cold04-phase-proof.py
Output: COLD04_OUT env ya reports/baseline-logs/cold04-phase.json
Runner: root -> nobody drop (sandbox), non-root -> current user.
"""
import hashlib, json, math, os, shutil, subprocess, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

BIN_SRC = Path(os.environ.get(
    "NEXUS_BIN",
    os.path.expanduser(
        "~/workspace/project-incoming/extracted/nexus/native/target/release/nexus")))
BIN_SHA = hashlib.sha256(BIN_SRC.read_bytes()).hexdigest()
ROOT = Path("/tmp/cold04-proof")
shutil.rmtree(ROOT, ignore_errors=True)
ROOT.mkdir(parents=True)
shutil.copy(BIN_SRC, ROOT / "nexus")
subprocess.run(["chmod", "755", str(ROOT / "nexus")], check=True)

EFFECTS = {}
EFFECTS_LOCK = threading.Lock()

class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        q = self.path.split("n=")[-1]
        body = (f"<html><body><div>READY</div>"
                f"<button id=go onclick=\"fetch('/effect?n={q}',"
                f"{{method:'POST'}})\">go</button></body></html>").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers(); self.wfile.write(body)
    def do_POST(self):
        nonce = self.path.split("n=")[-1]
        with EFFECTS_LOCK:
            EFFECTS.setdefault(nonce, []).append(time.monotonic_ns())
        self.send_response(200); self.send_header("Content-Length", "2")
        self.end_headers(); self.wfile.write(b"ok")

srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
port = srv.server_address[1]
threading.Thread(target=srv.serve_forever, daemon=True).start()
BASE = f"http://127.0.0.1:{port}/"

def pct(vals, q):
    vals = sorted(v for v in vals if v is not None)
    if not vals: return None
    rank = max(1, math.ceil(q / 100 * len(vals)))
    return round(vals[rank - 1], 3)

RUNNER_MODE = ("root-drop-to-nobody" if os.geteuid() == 0
               else "current-user")
N = int(os.environ.get("COLD04_N", "12"))
SHARED = ROOT / "nexus-home"
SHARED.mkdir()
if RUNNER_MODE == "root-drop-to-nobody":
    os.chown(SHARED, 65534, 65534)

def one_run(idx):
    home = ROOT / f"home-{idx}"
    home.mkdir()
    subprocess.run(["chmod", "-R", "a+rwX", str(ROOT)], check=True)
    if RUNNER_MODE == "root-drop-to-nobody":
        os.chown(home, 65534, 65534)
    env = {k: v for k, v in os.environ.items() if "PROXY" not in k.upper()}
    env.update(HOME=str(home), NEXUS_HOME=str(SHARED),
               NEXUS_LATENCY_PROFILE="on")
    cmd = ([str(ROOT / "nexus"), "--jsonl"]
           if RUNNER_MODE == "current-user" else
           ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups",
            str(ROOT / "nexus"), "--jsonl"])
    nonce = f"cold04-{idx}"
    t_spawn = time.monotonic_ns()
    proc = subprocess.Popen(cmd, stdin=subprocess.PIPE,
                            stdout=subprocess.PIPE, text=True, env=env)
    seq = 0
    def op(name, **kw):
        nonlocal seq; seq += 1
        proc.stdin.write(json.dumps({"id": seq, "op": name, **kw}) + "\n")
        proc.stdin.flush()
        line = proc.stdout.readline()
        if not line:
            raise RuntimeError(f"nexus exited before {name} rc={proc.poll()}")
        return json.loads(line)
    r = op("navigate", url=BASE + f"?n={nonce}", timeoutMs=30000)
    assert r["ok"], r
    r = op("click", selector="#go")
    assert r["ok"], r
    t_end = time.monotonic() + 10
    while time.monotonic() < t_end:
        with EFFECTS_LOCK:
            if EFFECTS.get(nonce): break
        time.sleep(0.002)
    with EFFECTS_LOCK:
        eff = list(EFFECTS.get(nonce, []))
    assert eff, f"effect missing {nonce}"
    cold_ms = round((eff[0] - t_spawn) / 1e6, 3)
    r = op("latency")
    assert r["ok"], r
    marks = r["result"]["launchMarks"]
    op("exit")
    rc = proc.wait(timeout=10)
    return {"idx": idx, "exitCode": rc, "coldProcessToEffectMs": cold_ms,
            "effectCount": len(eff), "launchMarks": marks,
            "loadavg": [round(x, 3) for x in os.getloadavg()]}

runs = []
for i in range(N):
    run = one_run(i)
    runs.append(run)
    m = run["launchMarks"]
    print(i, "coldEff", run["coldProcessToEffectMs"],
          "launchReady", m["launchToReadyMs"],
          "seed", m["fontSeedMs"], "target", m["targetWaitMs"],
          "attach", m["attachMs"], "enables", m["enablesMs"],
          "harvest", m["harvestMs"], "residual", m["residualMs"],
          m["residualGate"], flush=True)

checks = []
def check(name, cond, detail=""):
    checks.append({"name": name, "pass": bool(cond), "detail": str(detail)})
    print(("PASS " if cond else "FAIL ") + name, detail)

PHASES = ["fontSeedMs", "targetWaitMs", "attachMs", "enablesMs", "harvestMs"]
check("runs complete", len(runs) == N, len(runs))
check("exit codes 0", all(r["exitCode"] == 0 for r in runs))
check("exactly one effect per run", all(r["effectCount"] == 1 for r in runs))
check("all phases present and >= 0",
      all(r["launchMarks"][p] is not None and r["launchMarks"][p] >= 0
          for r in runs for p in PHASES))
check("residualGate pass every run",
      all(r["launchMarks"]["residualGate"] == "pass" for r in runs),
      [r["launchMarks"]["residualMs"] for r in runs])
check("phaseSum + residual ~= launchToReady",
      all(abs(r["launchMarks"]["phaseSumMs"] + r["launchMarks"]["residualMs"]
              - r["launchMarks"]["launchToReadyMs"]) <= 0.01 for r in runs))

summary = {}
for key in PHASES + ["phaseSumMs", "residualMs", "launchToReadyMs"]:
    vals = [r["launchMarks"][key] for r in runs]
    summary[key] = {"n": len(vals), "p50": pct(vals, 50),
                    "min": round(min(vals), 3), "max": round(max(vals), 3)}
summary["coldProcessToEffectMs"] = {
    "n": len(runs), "p50": pct([r["coldProcessToEffectMs"] for r in runs], 50)}
# Pehla run harvest karta hai; baaki seed copy. Alag label.
if len(runs) > 1:
    summary["seededRunsLaunchToReadyP50"] = pct(
        [r["launchMarks"]["launchToReadyMs"] for r in runs[1:]], 50)
    summary["firstRunLaunchToReadyMs"] = runs[0]["launchMarks"]["launchToReadyMs"]

out = {"binarySha256": BIN_SHA, "runnerMode": RUNNER_MODE, "n": N,
       "summary": summary, "checks": checks, "runs": runs}
out_path = Path(os.environ.get(
    "COLD04_OUT",
    Path(__file__).parent / "baseline-logs" / "cold04-phase.json"))
out_path.parent.mkdir(parents=True, exist_ok=True)
out_path.write_text(json.dumps(out, indent=2))
print(json.dumps(summary, indent=2))
print("wrote", out_path)
raise SystemExit(0 if all(c["pass"] for c in checks) else 1)
