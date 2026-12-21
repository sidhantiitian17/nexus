#!/usr/bin/env python3
"""TRADE-08 cross-process proof: har step alag process, state
sirf journal file se. Asli paisa/account bilkul nahi (PAPER).
Usage: strategy-journal-proof.py <nexus-binary> [out.json]"""
import json, os, statistics, subprocess, sys, tempfile, time

BIN = sys.argv[1]
OUT = sys.argv[2] if len(sys.argv) > 2 else None
checks = []

def run(path, step):
    t0 = time.perf_counter()
    r = subprocess.run([BIN, "trade", "strategy", "journal", path, step],
                       capture_output=True, text=True)
    ms = (time.perf_counter() - t0) * 1000
    return r, ms

def check(name, cond, detail=""):
    checks.append({"name": name, "pass": bool(cond), "detail": detail})
    print(("PASS " if cond else "FAIL ") + name + (f" {detail}" if detail else ""))

with tempfile.TemporaryDirectory() as d:
    path = os.path.join(d, "session.strategy.paper.journal")
    # Journal setup banata hai (Rs100, mock); approval explicit hai,
    # queue khud approval kabhi nahi deta.
    r = subprocess.run([BIN, "trade", "setup", "--amount", "100", "--broker", "mock",
                        "--journal", path, "--json"], capture_output=True, text=True)
    setup = json.loads(r.stdout) if r.returncode == 0 else {}
    check("setup process: journal bana, approved nahi",
          r.returncode == 0 and setup.get("journaled") is True
          and setup.get("approved") is False, r.stdout.strip()[:200])
    r, _ = run(path, "queue")
    check("queue bina approval refuse NOT_APPROVED",
          r.returncode == 2 and "STRATEGY_NOT_APPROVED" in r.stderr, r.stderr.strip())
    r = subprocess.run([BIN, "trade", "strategy", "journal", path,
                        "approve", "--plan-id", setup.get("planId", "")],
                       capture_output=True, text=True)
    check("approve process: explicit plan-id approval",
          r.returncode == 0 and json.loads(r.stdout).get("approved") is True,
          r.stdout.strip()[:200] + r.stderr.strip()[:100])
    r, _ = run(path, "queue")
    q = json.loads(r.stdout) if r.returncode == 0 else {}
    check("queue process: queued pending=1",
          r.returncode == 0 and q.get("queued") is True and q.get("pending") == 1,
          r.stdout.strip()[:200] + r.stderr.strip()[:100])
    check("journal 0600", oct(os.stat(path).st_mode & 0o777) == "0o600")
    # Dusra process: pending journal se wapas, settle agle tick par.
    r, _ = run(path, "settle")
    st = json.loads(r.stdout) if r.returncode == 0 else {}
    check("settle process: fill 999 cash 7003 pending 0",
          st.get("fillPriceMinor") == 999 and st.get("cashMinor") == 7003
          and st.get("pending") == 0, r.stdout.strip()[:200])
    # Teesra process: status replay se position+mark equity.
    r, _ = run(path, "status")
    s = json.loads(r.stdout) if r.returncode == 0 else {}
    check("status process: cash 7003 equity 10000 pos qty 3",
          s.get("cashMinor") == 7003 and s.get("equityMinor") == 10000
          and s.get("positions", [{}])[0].get("qty") == 3, r.stdout.strip()[:200])
    check("audit kinds replay", "order_queued" in s.get("journalKinds", [])
          and "pending_settled" in s.get("journalKinds", []),
          str(s.get("journalKinds")))
    # Dusri approval refuse (approval durable hai).
    r = subprocess.run([BIN, "trade", "strategy", "journal", path,
                        "approve", "--plan-id", setup.get("planId", "")],
                       capture_output=True, text=True)
    check("second approve refused ALREADY_APPROVED",
          r.returncode == 2 and "STRATEGY_ALREADY_APPROVED" in r.stderr, r.stderr.strip())
    # Kill alag process mein, phir status mein killed durable.
    r, _ = run(path, "kill")
    check("kill process rc0", r.returncode == 0, r.stderr.strip())
    r, _ = run(path, "status")
    s = json.loads(r.stdout) if r.returncode == 0 else {}
    check("killed durable across processes", s.get("killed") is True)
    # Replay timing: status process (start+replay) x20 median.
    times = []
    for _ in range(20):
        _, ms = run(path, "status")
        times.append(ms)
    size = os.path.getsize(path)
    records = sum(1 for _ in open(path))
    result = {
        "mode": "PAPER", "realMoney": False,
        "checks": checks, "passed": sum(c["pass"] for c in checks),
        "total": len(checks),
        "journalBytes": size, "journalRecords": records,
        "statusProcessMs": {"n": len(times),
                            "p50": round(statistics.median(times), 2),
                            "min": round(min(times), 2),
                            "note": "process start + replay, VM shared CPU"},
    }
    print(json.dumps(result, indent=1))
    if OUT:
        with open(OUT, "w") as f:
            json.dump(result, f, indent=1)
    sys.exit(0 if result["passed"] == result["total"] else 1)
