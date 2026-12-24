#!/usr/bin/env python3
"""ERRCONTRACT-PARALLEL-01 live proof: parallel/replay error codes
carry details.nextStep + correct retryable on the release binary.
Runs as nobody (setpriv) with a throwaway HOME; no browser, no
network, no real account."""
import json, os, subprocess, sys, tempfile

BIN = sys.argv[1] if len(sys.argv) > 1 else "/tmp/nexus-proof/nexus"
checks = []

def check(name, cond, detail=""):
    checks.append((name, bool(cond), detail))
    print(("PASS " if cond else "FAIL ") + name + (f" {detail}" if detail else ""))

def run(args, inp=None, home=None):
    env = dict(os.environ, HOME=home, NEXUS_HOME=os.path.join(home, "nh"))
    cmd = ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups",
           "env", f"HOME={home}", f"NEXUS_HOME={home}/nh", BIN] + args
    p = subprocess.run(cmd, input=inp, capture_output=True, text=True, env=env)
    return p.returncode, p.stdout.strip(), p.stderr.strip()

with tempfile.TemporaryDirectory(dir="/tmp") as td:
    os.chmod(td, 0o777)
    home = os.path.join(td, "home"); os.mkdir(home); os.chmod(home, 0o777)

    # 1. PROFILE_POOL_FORBIDDEN (was: no nextStep at all)
    tasks = os.path.join(td, "tasks.jsonl")
    with open(tasks, "w") as f:
        f.write(json.dumps({"id": "t1", "origin": "http://127.0.0.1:9",
                            "effect": "read", "profile": "x",
                            "steps": [{"op": "ping"}]}) + "\n")
    os.chmod(tasks, 0o666)
    rc, out, _ = run(["parallel", "validate", tasks, "--bundle", "missing-id"], home=home)
    d = json.loads(out); e = d["error"]
    check("profile_forbidden_code", e["code"] == "PROFILE_POOL_FORBIDDEN" and rc == 2, out)
    check("profile_forbidden_nextstep",
          e["details"]["nextStep"]["kind"] == "fix_parallel_spec" and e["retryable"] is False)

    # 2. BUNDLE_NOT_FOUND via parallel validate (valid task, missing bundle)
    with open(tasks, "w") as f:
        f.write(json.dumps({"id": "t1", "origin": "http://127.0.0.1:9",
                            "effect": "read",
                            "steps": [{"op": "navigate",
                                       "url": "http://127.0.0.1:9/"}]}) + "\n")
    os.chmod(tasks, 0o666)
    rc, out, _ = run(["parallel", "validate", tasks, "--bundle", "missing-id"], home=home)
    d = json.loads(out); e = d["error"]
    check("bundle_not_found_code", e["code"] in ("BUNDLE_NOT_FOUND", "BUNDLE_REQUIRED"), out)
    check("bundle_not_found_nextstep",
          e["details"]["nextStep"]["kind"] == "fix_permission_bundle" and e["retryable"] is False)

    # 3. REPLAY_PREFLIGHT_FAILED via JSONL stream (bogus op, zero steps)
    req = json.dumps({"id": 1, "op": "replay", "steps": [{"op": "bogus_op_xyz"}]}) + "\n"
    rc, out, _ = run(["--jsonl"], inp=req, home=home)
    line = [l for l in out.splitlines() if l.strip()][-1]
    d = json.loads(line); e = d["error"]
    check("replay_preflight_code", e["code"] == "REPLAY_PREFLIGHT_FAILED", line)
    check("replay_preflight_nextstep",
          e["details"]["nextStep"]["kind"] == "fix_replay_preflight" and e["retryable"] is False)

passed = sum(1 for _, ok, _ in checks if ok)
print(f"{passed}/{len(checks)}")
sys.exit(0 if passed == len(checks) else 1)
