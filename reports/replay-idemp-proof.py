#!/usr/bin/env python3
"""REPLAY-IDEMP-01 live proof: asal release binary, nobody, JSONL.
Same idempotencyKey dobara (restart ke paar bhi) = zero steps;
alag spec = conflict; galat key = MALFORMED; bina key purana
behaviour. Chrome nahi chahiye (ping steps)."""
import json, os, shutil, subprocess, sys, tempfile

BIN_SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
work = tempfile.mkdtemp(prefix="replay-idemp-proof-")
os.chmod(work, 0o777)
bin_path = os.path.join(work, "nexus")
shutil.copy(BIN_SRC, bin_path)
os.chmod(bin_path, 0o755)
home = os.path.join(work, "home")
os.makedirs(home)
os.chmod(home, 0o777)

checks = []
def check(name, cond, detail=""):
    checks.append((name, bool(cond), detail))
    print(("PASS " if cond else "FAIL ") + name + (f" {detail}" if detail else ""))

def run(cmds):
    inp = "\n".join(json.dumps(c) for c in cmds) + "\n"
    p = subprocess.run(
        ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups",
         "env", f"HOME={home}", f"NEXUS_HOME={home}/.nexus",
         bin_path, "--jsonl"],
        input=inp, capture_output=True, text=True, timeout=60)
    return [json.loads(l) for l in p.stdout.strip().splitlines() if l.strip()]

cmd = {"op": "replay", "idempotencyKey": "order-1", "steps": [{"op": "ping"}]}
r1 = run([cmd, {"op": "exit"}])
check("first replay ok", r1[0]["ok"] is True, json.dumps(r1[0])[:120])

# Restart: naya process, wahi key+spec -> duplicate, zero steps
r2 = run([cmd, {"op": "exit"}])
e = r2[0].get("error", {})
check("duplicate after restart refused", r2[0]["ok"] is False
      and e.get("code") == "REPLAY_DUPLICATE", json.dumps(r2[0])[:160])
check("priorOutcome succeeded", e.get("details", {}).get("priorOutcome") == "succeeded")
check("stepsExecuted 0", e.get("details", {}).get("stepsExecuted") == 0)

# Wahi key, alag spec -> conflict
r3 = run([{"op": "replay", "idempotencyKey": "order-1",
           "steps": [{"op": "ping"}, {"op": "ping"}]}, {"op": "exit"}])
check("conflict on different spec",
      r3[0].get("error", {}).get("code") == "REPLAY_IDEMPOTENCY_CONFLICT",
      json.dumps(r3[0])[:160])

# Galat key shapes -> MALFORMED, aur koi claim nahi bana hoga
for bad in [42, "", "has space"]:
    r = run([{"op": "replay", "idempotencyKey": bad,
              "steps": [{"op": "ping"}]}, {"op": "exit"}])
    check(f"bad key {bad!r} malformed",
          r[0].get("error", {}).get("code") == "MALFORMED_INPUT")

# Bina key: purana behaviour, dono baar chale
r4 = run([{"op": "replay", "steps": [{"op": "ping"}]},
          {"op": "replay", "steps": [{"op": "ping"}]}, {"op": "exit"}])
check("no key runs twice (compat)", r4[0]["ok"] and r4[1]["ok"])

# Failed replay bhi claim rakhta hai: duplicate priorOutcome=failed
fail_cmd = {"op": "replay", "idempotencyKey": "fail-1", "stopOnFailure": False,
            "steps": [{"op": "spend", "amountMinor": 5, "currency": "INR",
                       "spendId": "s-1"}]}
r5 = run([fail_cmd, {"op": "exit"}])
check("failed replay honest", r5[0]["ok"] is False
      and r5[0]["error"]["code"] == "REPLAY_STEP_FAILURES")
r6 = run([fail_cmd, {"op": "exit"}])
check("failed duplicate blocked",
      r6[0].get("error", {}).get("code") == "REPLAY_DUPLICATE"
      and r6[0]["error"]["details"]["priorOutcome"] == "failed",
      json.dumps(r6[0])[:160])

# Journal: key plaintext kahin nahi, perms tight
jdir = os.path.join(home, ".nexus", "replay-idempotency")
files = os.listdir(jdir) if os.path.isdir(jdir) else []
check("journal has 2 claims", len(files) == 2, str(files))
blob = "".join(open(os.path.join(jdir, f)).read() for f in files)
check("key plaintext not stored", "order-1" not in blob and "fail-1" not in blob)
check("claim perms 0600",
      all(oct(os.stat(os.path.join(jdir, f)).st_mode)[-3:] == "600" for f in files))

passed = sum(1 for _, ok, _ in checks if ok)
print(f"{passed}/{len(checks)} checks passed")
shutil.rmtree(work, ignore_errors=True)
sys.exit(0 if passed == len(checks) else 1)
