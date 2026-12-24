#!/usr/bin/env python3
"""TATKAL-01 release proof: local protocol + simulation, no network."""
import json, os, subprocess, tempfile, pathlib, sys, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from standing_yes import person_says_yes
BIN = os.environ.get("NEXUS_BIN", "native/target/release/nexus")
home = tempfile.mkdtemp(prefix="tatkal-proof-")
env = dict(os.environ, NEXUS_HOME=home, HOME=home)
fails = []
def run(*args):
    p = subprocess.run([BIN, *args], capture_output=True, text=True, env=env)
    try: data = json.loads(p.stdout.strip().splitlines()[-1])
    except Exception: data = {}
    return p.returncode, data, p.stdout + p.stderr
def check(name, cond, extra=""):
    print(("PASS " if cond else "FAIL ") + name, extra)
    if not cond: fails.append(name)

OPEN = int(time.time()) + 3600
plan = {
  "schema_version": 1, "plan_id": "tatkal-proof-1",
  "journey_ref": "journey-ref-1", "account_ref": "account-ref-1",
  "passenger_refs": ["passenger-ref-1"],
  "alternatives": [
    {"rank":1,"train_ref":"train-ref-1","class_code":"3A","date":"2027-01-15",
     "from_code":"NDLS","to_code":"BCT","segment_ref":"segment-ref-1",
     "max_fare_minor":250000,"waitlist_allowed":True},
    {"rank":2,"train_ref":"train-ref-2","class_code":"SL","date":"2027-01-15",
     "from_code":"NDLS","to_code":"BCT","segment_ref":"segment-ref-1",
     "max_fare_minor":120000,"waitlist_allowed":False}],
  "wallet_cap_minor": 300000, "currency": "INR",
  "opening_at_unix": OPEN, "expires_at_unix": OPEN + 1800,
  "max_attempts": 4, "retry_window_secs": 900,
  "base_backoff_ms": 2000, "max_backoff_ms": 30000,
  "jitter_seed": 42, "clock_skew_tolerance_secs": 30}
pf = pathlib.Path(home) / "plan.json"; pf.write_text(json.dumps(plan))

rc, d, _ = run("tatkal", "plan", "--file", str(pf))
r = d.get("result", {})
check("plan validate", rc == 0 and r.get("state") == "prepared", r.get("state"))
check("approval hash", len(r.get("approval_hash") or "") == 64)
check("schedule submit-not-before opening",
      r.get("schedule", {}).get("submit_not_before_unix") == OPEN)
check("no berth guarantee claimed", r.get("berth_guarantee") is False)
check("alternatives cards", len(r.get("alternatives") or []) == 2)
check("not stored without approve", r.get("stored") is False)

rc, d, _ = run("tatkal", "plan", "--file", str(pf), "--approve")
check("approve needs confirm", rc == 2)
rc, d, out = run("tatkal", "plan", "--file", str(pf), "--approve", "--confirm")
check("an agent's own approve stores nothing",
      rc != 0 and d.get("error", {}).get("code") == "TATKAL_HUMAN_ONLY"
      and not (pathlib.Path(home) / "tatkal").exists())
person_says_yes(out)
rc, d, _ = run("tatkal", "plan", "--file", str(pf), "--approve", "--confirm")
check("approve stores", rc == 0 and d.get("result", {}).get("stored") is True)
rc, d, _ = run("tatkal", "status", "--plan-id", "tatkal-proof-1")
check("status prepared", d.get("result", {}).get("state") == "prepared")
stored = pathlib.Path(home) / "tatkal" / "tatkal-proof-1.json"
check("stored 0600", oct(stored.stat().st_mode)[-3:] == "600")

(pathlib.Path(home) / "human-yes.json").rename(pathlib.Path(home) / "moved.json")
rc, d, _ = run("tatkal", "status", "--plan-id", "tatkal-proof-1")
check("stored plan without the signature refused",
      rc != 0 and d.get("error", {}).get("code") == "TATKAL_HUMAN_ONLY")

over = dict(plan); over["wallet_cap_minor"] = 1000
pf.write_text(json.dumps(over))
rc, d, _ = run("tatkal", "plan", "--file", str(pf))
check("fare over cap refused", rc == 2)
personal = dict(plan); personal["passenger_refs"] = ["someone@example.com"]
pf.write_text(json.dumps(personal))
rc, d, out = run("tatkal", "plan", "--file", str(pf))
check("personal value refused no echo", rc == 2 and "someone@example.com" not in out)

rc, d, _ = run("tatkal", "simulate", "--users", "1000", "--berths", "180", "--seed", "42")
r = d.get("result", {}); n = r.get("nexus_policy", {}); v = r.get("naive_retry_all", {})
print("nexus", n); print("naive", v)
check("sim duplicate submits 0", n.get("duplicate_submits") == 0)
check("sim unknown double-pay 0", n.get("unknown_double_pay") == 0)
check("sim confirmed unique berth", n.get("confirmed", 0) > 0 and n.get("confirmed") == n.get("unique_berth_assignments"))
check("sim alternatives offered", n.get("alternatives_offered", 0) > 0)
check("sim retry bounded", n.get("max_requests_per_user", 99) <= 4 and n.get("retry_amplification_milli", 99999) <= 4000)
check("naive worse requests", v.get("total_requests", 0) > n.get("total_requests", 0))
check("naive duplicates+doublepay", v.get("duplicate_submits", 0) > 0 and v.get("unknown_double_pay", 0) > 0)

rc, d, out = run("tatkal", "simulate", "--bogus=s3cr3t")
check("strict unknown flag rc2 no echo", rc == 2 and "s3cr3t" not in out)
rc, d, _ = run("tatkal", "status", "--plan-id", "no-such-plan")
check("status missing fail closed", rc == 2)
txt = stored.read_text().replace('"schema_version":1', '"schema_version":2', 1)
stored.write_text(txt)
rc, d, _ = run("tatkal", "status", "--plan-id", "tatkal-proof-1")
check("tamper fail closed", rc != 0)

total = 22
print(f"tatkal-proof: {total-len(fails)}/{total} PASS" if not fails else f"FAILURES {fails}")
sys.exit(1 if fails else 0)
