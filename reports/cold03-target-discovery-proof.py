#!/usr/bin/env python3
"""COLD-03 proof (Claude page-fork Tier 0 + Dot adversarial review
2026-12-20): Target.getTargets 25 ms poll vs event-driven target
discovery (Target.setDiscoverTargets + targetCreated), ek hi release
binary par, NEXUS_TARGET_DISCOVERY env se condition.

Endpoint Dot ke hisaab se: CDP ACK ya client-side click success nahi —
fixture server jab us request ke liye exactly ek effect record kare,
tabhi clock rukta hai. Teen clocks alag report hote hain:
  A cold:   process spawn -> server effect (pehla navigate+click)
  B ready:  launchMarks launchToReadyMs + targetWaitMs (session ready)
  C warm:   warm request (doosra navigate+click) -> server effect
Restore clock (Tier 2) yahan nahi hai — woh bana hi nahi; label saaf.

Pre-registered (v2, pehle naap ke baad — v1 raw
baseline-logs/cold03-target-discovery.json mein surakshit hai):
  v1 finding: poll kabhi tick nahi karta (getTargetsCalls=1 har
  run), shudh event targetWait paired median +42.7 ms slow
  (10/12 blocks). Isliye v2 mein teesri condition Hybrid hai:
  ek getTargets, page na mile toh event wait.
  Primary endpoint: Hybrid vs Poll paired-block targetWaitMs
  median diff <= +10 ms (fast regime mein dono ka pehla call ek
  hi hai, diff ~0 hona chahiye). Kill: diff > +10 ms -> Hybrid
  bhi dead, default Poll.
  Secondary: Hybrid targetWait p50 < Event p50.
  Correctness kills (koi ek fail = proof fail):
    - kisi run mein nonce ke effects != 1 (duplicate/missing/wrong)
    - event mode mein getTargetsCalls != 0; hybrid mein != 1
    - targetDiscovery mark condition se match na kare
    - koi op fail ya process exit code != 0
  N=24/condition: p50/p95 (nearest-rank) report hota hai; p99 ka
  claim is N par nahi banta (Dot: N=1000 par bhi p99 tail ~10 obs).
  Conditions rotating blocks (har block mein har condition 2 baar,
  kram ghumta hai — drift cancel), fresh process + fresh HOME har
  run, loopback fixture + fake data sirf. Load (getloadavg) har
  block par record — VM shared CPU hai, bare ms bina load ke
  claim nahi.

Rerun: NEXUS_BIN=<release binary> python3 reports/cold03-target-discovery-proof.py
Output: COLD03_OUT env ya reports/baseline-logs/cold03-target-discovery.json
Runner mode latency-paired-proof jaisa: root -> nobody drop (sandbox),
non-root -> current user. Mode output mein record hota hai.
"""
import hashlib, json, math, os, shutil, subprocess, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlparse, parse_qs

BIN_SRC = Path(os.environ.get(
    "NEXUS_BIN",
    os.path.expanduser(
        "~/workspace/project-incoming/extracted/nexus/native/target/release/nexus")))
BIN_SHA = hashlib.sha256(BIN_SRC.read_bytes()).hexdigest()
ROOT = Path("/tmp/cold03-proof")
shutil.rmtree(ROOT, ignore_errors=True)
ROOT.mkdir(parents=True)
shutil.copy(BIN_SRC, ROOT / "nexus")
subprocess.run(["chmod", "755", str(ROOT / "nexus")], check=True)

EFFECTS = {}  # nonce -> [monotonic_ns, ...]
EFFECTS_LOCK = threading.Lock()

class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        q = parse_qs(urlparse(self.path).query)
        nonce = q.get("n", ["?"])[0]
        body = f"""<html><body><div id=msg>READY</div>
        <button id=go onclick="fetch('/effect?n={nonce}',{{method:'POST'}})">go</button>
        </body></html>""".encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers(); self.wfile.write(body)
    def do_POST(self):
        q = parse_qs(urlparse(self.path).query)
        nonce = q.get("n", ["?"])[0]
        with EFFECTS_LOCK:
            EFFECTS.setdefault(nonce, []).append(time.monotonic_ns())
        self.send_response(200)
        self.send_header("Content-Length", "2")
        self.end_headers(); self.wfile.write(b"ok")

srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
port = srv.server_address[1]
threading.Thread(target=srv.serve_forever, daemon=True).start()
BASE = f"http://127.0.0.1:{port}/"

def pct(vals, q):
    vals = [v for v in vals if v is not None]
    if not vals: return None
    s = sorted(vals)
    rank = max(1, math.ceil(q / 100 * len(s)))
    return round(s[rank - 1], 3)

def wait_effect(nonce, timeout_s=10.0):
    t_end = time.monotonic() + timeout_s
    while time.monotonic() < t_end:
        with EFFECTS_LOCK:
            got = EFFECTS.get(nonce, [])
        if got:
            return got[0]
        time.sleep(0.002)
    return None

def effect_count(nonce):
    with EFFECTS_LOCK:
        return len(EFFECTS.get(nonce, []))

RUNNER_MODE = ("root-drop-to-nobody" if os.geteuid() == 0
               else "current-user")
N_PER = 24

def one_run(cond, idx):
    home = ROOT / f"home-{cond}-{idx}"
    home.mkdir(parents=True)
    subprocess.run(["chmod", "-R", "a+rwX", str(ROOT)], check=True)
    if RUNNER_MODE == "root-drop-to-nobody":
        os.chown(home, 65534, 65534)
    env = {k: v for k, v in os.environ.items() if "PROXY" not in k.upper()}
    env.update(HOME=str(home), NEXUS_HOME=str(home),
               NEXUS_LATENCY_PROFILE="on", NEXUS_TARGET_DISCOVERY=cond)
    cmd = ([str(ROOT / "nexus"), "--jsonl"]
           if RUNNER_MODE == "current-user" else
           ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups",
            str(ROOT / "nexus"), "--jsonl"])
    cold_nonce = f"{cond}-{idx}-cold"
    warm_nonce = f"{cond}-{idx}-warm"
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
            raise RuntimeError(f"nexus exited before answering {name} "
                               f"(returncode={proc.poll()})")
        return json.loads(line)
    r = op("navigate", url=BASE + f"?n={cold_nonce}", timeoutMs=30000)
    assert r["ok"], r
    r = op("click", selector="#go")
    assert r["ok"], r
    eff_cold = wait_effect(cold_nonce)
    assert eff_cold is not None, f"cold effect missing {cold_nonce}"
    cold_ms = round((eff_cold - t_spawn) / 1e6, 3)
    # Warm clock: request bhejne se pehle ka pal -> server effect.
    t_warm_req = time.monotonic_ns()
    r = op("navigate", url=BASE + f"?n={warm_nonce}", timeoutMs=30000)
    assert r["ok"], r
    r = op("click", selector="#go")
    assert r["ok"], r
    eff_warm = wait_effect(warm_nonce)
    assert eff_warm is not None, f"warm effect missing {warm_nonce}"
    warm_ms = round((eff_warm - t_warm_req) / 1e6, 3)
    r = op("latency")
    assert r["ok"], r
    marks = r["result"]["launchMarks"]
    op("exit")
    rc = proc.wait(timeout=10)
    return {"cond": cond, "idx": idx, "exitCode": rc,
            "coldProcessToEffectMs": cold_ms,
            "warmRequestToEffectMs": warm_ms,
            "coldEffectCount": effect_count(cold_nonce),
            "warmEffectCount": effect_count(warm_nonce),
            "launchMarks": marks}

CONDS = ["hybrid", "event", "poll"]
runs = []
blocks = []
block_no = 0
idx = {c: 0 for c in CONDS}
while any(idx[c] < N_PER for c in CONDS):
    rot = CONDS[block_no % 3:] + CONDS[:block_no % 3]
    order = rot + list(reversed(rot))
    load = os.getloadavg()
    blocks.append({"block": block_no, "order": order,
                   "loadavg": [round(x, 3) for x in load]})
    for cond in order:
        if idx[cond] >= N_PER:
            continue
        run = one_run(cond, idx[cond])
        idx[cond] += 1
        run["block"] = block_no
        runs.append(run)
        m = run["launchMarks"]
        print(cond, run["idx"], "coldEff", run["coldProcessToEffectMs"],
              "warmEff", run["warmRequestToEffectMs"],
              "targetWait", m["targetWaitMs"], "getTargets", m["getTargetsCalls"],
              "launchReady", m["launchToReadyMs"], flush=True)
    block_no += 1

checks = []
def check(name, cond, detail=""):
    checks.append({"name": name, "pass": bool(cond), "detail": str(detail)})
    print(("PASS " if cond else "FAIL ") + name, detail)

by = {c: [r for r in runs if r["cond"] == c] for c in CONDS}
ev, po, hy = by["event"], by["poll"], by["hybrid"]
check("runs complete", all(len(by[c]) == N_PER for c in CONDS),
      {c: len(by[c]) for c in CONDS})
check("exit codes 0", all(r["exitCode"] == 0 for r in runs))
check("exactly one effect per nonce (cold+warm)",
      all(r["coldEffectCount"] == 1 and r["warmEffectCount"] == 1 for r in runs))
check("event mode: getTargetsCalls == 0",
      all(r["launchMarks"]["getTargetsCalls"] == 0 for r in ev))
check("hybrid mode: getTargetsCalls == 1 (fast regime)",
      all(r["launchMarks"]["getTargetsCalls"] == 1 for r in hy))
check("poll mode: getTargetsCalls >= 1",
      all(r["launchMarks"]["getTargetsCalls"] >= 1 for r in po))
check("targetDiscovery mark matches condition",
      all(r["launchMarks"]["targetDiscovery"] == r["cond"] for r in runs))

def summ(rs, key, marks=False):
    vals = [(r["launchMarks"][key] if marks else r[key]) for r in rs]
    return {"n": len([v for v in vals if v is not None]),
            "p50": pct(vals, 50), "p95": pct(vals, 95),
            "min": round(min(v for v in vals if v is not None), 3),
            "max": round(max(v for v in vals if v is not None), 3)}

summary = {}
for cond in CONDS:
    rs = by[cond]
    summary[cond] = {
        "coldProcessToEffectMs": summ(rs, "coldProcessToEffectMs"),
        "warmRequestToEffectMs": summ(rs, "warmRequestToEffectMs"),
        "targetWaitMs": summ(rs, "targetWaitMs", marks=True),
        "launchToReadyMs": summ(rs, "launchToReadyMs", marks=True),
        "getTargetsCalls": sorted(set(r["launchMarks"]["getTargetsCalls"] for r in rs)),
    }

def paired_median_diff(a, b, key="targetWaitMs"):
    diffs = []
    for blk in sorted(set(r["block"] for r in runs)):
        ra = [r["launchMarks"][key] for r in runs if r["block"] == blk and r["cond"] == a]
        rb = [r["launchMarks"][key] for r in runs if r["block"] == blk and r["cond"] == b]
        if ra and rb:
            diffs.append(sum(ra) / len(ra) - sum(rb) / len(rb))
    diffs.sort()
    med = diffs[len(diffs) // 2] if len(diffs) % 2 else (diffs[len(diffs) // 2 - 1] + diffs[len(diffs) // 2]) / 2
    return round(med, 3), [round(x, 1) for x in diffs]

med_hp, diffs_hp = paired_median_diff("hybrid", "poll")
summary["pairedTargetWaitMedianDiff"] = {"hybridMinusPoll": med_hp,
                                         "hybridMinusPollBlocks": diffs_hp}
check("PRIMARY: hybrid-poll paired targetWait median <= +10ms", med_hp <= 10,
      f"median={med_hp} blocks={diffs_hp}")
check("SECONDARY: hybrid targetWait p50 < event p50",
      summary["hybrid"]["targetWaitMs"]["p50"] < summary["event"]["targetWaitMs"]["p50"],
      f"hybrid={summary['hybrid']['targetWaitMs']['p50']} event={summary['event']['targetWaitMs']['p50']}")
for cond in CONDS:
    s = summary[cond]
    print(cond, "coldEff p50/p95", s["coldProcessToEffectMs"]["p50"],
          s["coldProcessToEffectMs"]["p95"],
          "| warmEff p50/p95", s["warmRequestToEffectMs"]["p50"],
          s["warmRequestToEffectMs"]["p95"],
          "| targetWait p50/p95", s["targetWaitMs"]["p50"], s["targetWaitMs"]["p95"],
          "| launchReady p50", s["launchToReadyMs"]["p50"],
          "| getTargets", s["getTargetsCalls"])

out = {"slice": "COLD-03", "binarySha256": BIN_SHA, "runnerMode": RUNNER_MODE,
       "nPerCondition": N_PER, "blocks": blocks, "summary": summary,
       "checks": checks, "runs": runs}
out_path = Path(os.environ.get(
    "COLD03_OUT",
    os.path.expanduser("~/workspace/project-incoming/extracted/nexus/reports/baseline-logs/cold03-target-discovery.json")))
out_path.parent.mkdir(parents=True, exist_ok=True)
out_path.write_text(json.dumps(out, indent=2))
print("wrote", out_path)
failed = [c for c in checks if not c["pass"]]
print(f"{len(checks) - len(failed)}/{len(checks)} checks pass")
raise SystemExit(1 if failed else 0)
