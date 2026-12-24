#!/usr/bin/env python3
"""DECISION-SYNC-01 live proof: asal release binary, do device (do
alag NEXUS_HOME), nobody. Login key join flow, relevance filter,
signed bundle, multi-device merge dedupe, sync fail-closed,
canary credential kahin nahi."""
import json, os, shutil, subprocess, tempfile

BIN_SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
work = tempfile.mkdtemp(prefix="decision-sync-proof-")
os.chmod(work, 0o777)
bin_path = os.path.join(work, "nexus")
shutil.copy(BIN_SRC, bin_path)
os.chmod(bin_path, 0o755)
NOBODY = ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups"]
CANARY = "CANARY-SECRET-9f27"

checks = []
def check(name, cond, detail=""):
    checks.append((name, bool(cond)))
    print(("PASS " if cond else "FAIL ") + name + (f" {detail}" if detail else ""))

def device(name):
    home = os.path.join(work, name)
    os.makedirs(home)
    os.chmod(home, 0o777)
    return [f"HOME={home}", f"NEXUS_HOME={home}/.nexus"]

def cli(env, *args):
    p = subprocess.run(NOBODY + ["env"] + env + [bin_path, *args],
                       capture_output=True, text=True, timeout=60)
    lines = [l for l in p.stdout.strip().splitlines() if l.strip()]
    try:
        return p.returncode, json.loads(lines[-1]) if lines else {}
    except Exception:
        return p.returncode, {"raw": p.stdout[:200], "err": p.stderr[:200]}

def seed(env):
    cli(env, "decision", "enable")
    steps = [
        ("ping", None, "ok"), ("navigate", None, "ok"),
        ("discover", None, "ok"), ("discover", None, "ok"),
        ("click", None, "error"), ("click", "option:1", "ok"),
        ("extract", None, "ok"), ("fill", "handoff", "ok"),
    ]
    for op, dec, outcome in steps:
        args = ["decision", "record", "--op", op,
                "--decision", dec or "not_now", "--outcome", outcome,
                "--host", "example.com"]
        if outcome == "error":
            args += ["--error-code", "CLICK_FAILED"]
        cli(env, *args)
    # Canary free-text label refuse hona chahiye.
    code, out = cli(env, "decision", "record", "--op", "fill",
                    "--decision", CANARY)
    return code, out

a, b = device("devA"), device("devB")

code, out = cli(a, "decision", "identity", "init")
check("primary identity init", code == 0 and out["result"]["isPrimary"])
account_a = out["result"]["accountId"]
code, out = cli(a, "decision", "identity", "init")
check("identity overwrite refuse", code != 0)

code, out = cli(b, "decision", "identity", "join-request")
check("device B join request", code == 0 and out["result"]["joinRequest"])
req = out["result"]["joinRequest"]
code, out = cli(a, "decision", "identity", "approve", "--request", req)
check("primary approve", code == 0 and out["result"]["cert"])
cert = out["result"]["cert"]
code, out = cli(b, "decision", "identity", "install-cert", "--cert", cert)
check("device B same account", code == 0
      and out["result"]["accountId"] == account_a
      and not out["result"]["isPrimary"])

code, out = seed(a)
check("canary label refuse (A)", code != 0)
seed(b)

ba = os.path.join(work, "bundle-a.json")
bb = os.path.join(work, "bundle-b.json")
code, out_a = cli(a, "decision", "sync", "bundle", "--out", ba)
check("bundle A signed relevant-only", code == 0
      and out_a["result"]["stats"]["noiseDropped"] >= 1
      and out_a["result"]["examples"] >= 3,
      json.dumps(out_a["result"]["stats"]))
code, out_b = cli(b, "decision", "sync", "bundle", "--out", bb)
check("bundle B same account", code == 0
      and out_b["result"]["accountId"] == account_a)
check("bundle ids alag (alag device log)",
      out_a["result"]["bundleId"] != out_b["result"]["bundleId"])

# Same log dobara bundle = same id (upload dedupe).
ba2 = os.path.join(work, "bundle-a2.json")
_, out_a2 = cli(a, "decision", "sync", "bundle", "--out", ba2)
check("bundle deterministic id",
      out_a2["result"]["bundleId"] == out_a["result"]["bundleId"])

merged = os.path.join(work, "dataset.jsonl")
code, out = cli(a, "decision", "sync", "merge", "--out", merged,
                "--bundle", ba, "--bundle", bb, "--bundle", ba)
s = out["result"]["summary"] if code == 0 else {}
check("merge 2 device dedupe", code == 0 and s.get("devices") == 2
      and s.get("duplicatesRemoved", 0) >= 1
      and s.get("examplesOut", 0) >= 6, json.dumps(s))

# Tamper refuse.
raw = open(ba).read().replace('"label": "option:1"', '"label": "pay"')
tampered = os.path.join(work, "bundle-tampered.json")
open(tampered, "w").write(raw)
code, out = cli(a, "decision", "sync", "merge", "--out", merged,
                "--bundle", tampered)
check("tampered bundle merge refuse", code != 0)

# Sync default band: upload refuse. Enable par bhi connect bina
# imaandaar NOT_CONNECTED, fake success nahi.
code, out = cli(a, "decision", "sync", "upload", "--bundle", ba)
check("upload default band refuse", code != 0
      and out["error"]["code"] == "SYNC_DISABLED")
cli(a, "decision", "sync", "enable", "--target", "kaggle")
code, out = cli(a, "decision", "sync", "upload", "--bundle", ba)
check("upload connect bina imaandaar refuse", code != 0
      and out["error"]["code"] == "SYNC_NOT_CONNECTED")

# Canary/host kahin nahi: bundles + merged dataset.
blob = open(ba).read() + open(bb).read() + open(merged).read()
check("canary/host bundle+dataset mein nahi",
      CANARY not in blob and "example.com" not in blob)

passed = sum(1 for _, ok in checks if ok)
print(f"\n{passed}/{len(checks)} PASS")
raise SystemExit(0 if passed == len(checks) else 1)
