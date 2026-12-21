#!/usr/bin/env python3
"""Gym attempt history cross-process proof: start/step har step alag
process (clock-skew scenario, risk-off driver), attempt complete
hote hi score/fingerprint history file mein; phir alag process
`gym history` se wapas padho. Asli paisa/account bilkul nahi.
Usage: gym-history-proof.py <nexus-binary> [out.json]"""
import json, os, subprocess, sys, tempfile

BIN = sys.argv[1]
OUT = sys.argv[2] if len(sys.argv) > 2 else None
checks = []

def run(args):
    return subprocess.run([BIN] + args, capture_output=True, text=True)

def check(name, cond, detail=""):
    checks.append({"name": name, "pass": bool(cond), "detail": detail})
    print(("PASS " if cond else "FAIL ") + name + (f" {detail}" if detail else ""))

with tempfile.TemporaryDirectory() as d:
    state = os.path.join(d, "state.json")
    history = os.path.join(d, "driver.gym-history.jsonl")
    r = run(["trade", "gym", "start", "clock-skew", "42", state, "3", history])
    start = json.loads(r.stdout) if r.returncode == 0 else {}
    obs = start.get("observation") or {}
    check("start process: clock-skew observation", r.returncode == 0 and obs.get("step") == 0,
          r.stderr.strip()[:120])
    report = None
    skew_steps = 0
    for _ in range(30):
        if obs.get("signalObservedAt", 0) > obs.get("now", 0):
            skew_steps += 1
        trigger = json.dumps({
            "workflow": "risk-off", "symbol": obs["symbol"],
            "confidenceBps": 7000, "signalObservedAt": obs["signalObservedAt"],
        })
        r = run(["trade", "gym", "step", state, trigger])
        out = json.loads(r.stdout) if r.returncode == 0 else {}
        if out.get("complete"):
            report = out.get("report") or {}
            break
        obs = out.get("observation") or {}
    check("24 steps complete, skew steps dikhe", report is not None and skew_steps >= 5,
          f"skewSteps={skew_steps}")
    check("history file bani, 0600",
          os.path.exists(history) and oct(os.stat(history).st_mode & 0o777) == "0o600")
    # Restart: bilkul naya process, sirf history file se.
    r = run(["trade", "gym", "history", history])
    hist = json.loads(r.stdout) if r.returncode == 0 else {}
    rec = (hist.get("records") or [{}])[0]
    check("history process: count=1 score/fingerprint report se match",
          hist.get("count") == 1
          and rec.get("scoreBps") == (report.get("verdict") or {}).get("scoreBps")
          and rec.get("fingerprint") == report.get("scoreFingerprint")
          and rec.get("scenario") == "clock-skew",
          f"score={rec.get('scoreBps')} fp={rec.get('fingerprint')}")
    check("history se level verdicts bane", len(hist.get("levelVerdicts") or []) == 5)
    # Complete state par dobara step: history double-append nahi.
    trigger = json.dumps({"workflow": "risk-off", "symbol": "DEMO",
                          "confidenceBps": 7000, "signalObservedAt": 999})
    r = run(["trade", "gym", "step", state, trigger])
    r2 = run(["trade", "gym", "history", history])
    hist2 = json.loads(r2.stdout) if r2.returncode == 0 else {}
    check("dobara step par count phir bhi 1", hist2.get("count") == 1)
    # Tamper: score badlo, history load fail-closed.
    text = open(history).read()
    open(history, "w").write(text.replace(
        f'"scoreBps":{rec.get("scoreBps")}', '"scoreBps":9999', 1))
    r = run(["trade", "gym", "history", history])
    check("tamper par GYM_HISTORY_CORRUPT",
          r.returncode != 0 and "GYM_HISTORY_CORRUPT" in r.stderr, r.stderr.strip()[:80])

passed = sum(1 for c in checks if c["pass"])
print(f"{passed}/{len(checks)} checks pass")
if OUT:
    json.dump({"checks": checks, "passed": passed, "total": len(checks)},
              open(OUT, "w"), indent=2)
sys.exit(0 if passed == len(checks) else 1)
