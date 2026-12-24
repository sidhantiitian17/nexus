#!/usr/bin/env python3
"""CLI-STRICT-01 proof: trailing/unknown/duplicate subcommand args
fail-closed (rc2, koi side-effect nahi), valid calls pehle jaise.
Binary: reports/cargo-target-native/release/nexus, isolated HOME."""
import json, os, subprocess, sys, tempfile

B = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
home = tempfile.mkdtemp(prefix="cli-strict-")
env = {**os.environ, "HOME": home}
cases = [
    (["schedule", "list"], 0), (["schedule", "list", "extra"], 2),
    (["schedule", "run-due", "--force"], 2), (["schedule", "remove", "a", "b"], 2),
    (["schedule", "add", "j", "--every", "1h", "--every", "2h", "--file", "r.jsonl"], 2),
    (["ledger", "list"], 0), (["ledger", "list", "extra"], 2),
    (["ledger", "delta", "--since", "3"], 0), (["ledger", "delta", "--sinec", "3"], 2),
    (["ledger", "search", "q1", "q2"], 2),
    (["ledger", "claim", "--agent", "a", "--scope", "https://x.test/", "--agent", "b"], 2),
    (["trade", "demo"], 0), (["trade", "demo", "extra"], 2),
    (["trade", "strategy", "demo", "extra"], 2),
]
results = []
for argv, want in cases:
    p = subprocess.run([B, *argv], capture_output=True, text=True, env=env, timeout=15)
    results.append({"argv": argv, "rc": p.returncode, "want": want,
                    "ok": p.returncode == want, "head": (p.stdout or p.stderr)[:120]})
passed = sum(r["ok"] for r in results)
print(json.dumps({"passed": passed, "total": len(results), "results": results}, indent=1))
sys.exit(0 if passed == len(results) else 1)
