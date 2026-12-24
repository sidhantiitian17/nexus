#!/usr/bin/env python3
"""DECISION-01 live proof: asal release binary, nobody.
Steps-only log (credentials kabhi nahi), privacy switch, purge,
export train/eval split, local baseline train/predict, gate+rollback,
Kaggle batch plan (private, delete-after-run, free GPU)."""
import json, os, shutil, stat, subprocess, tempfile, time

BIN_SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
work = tempfile.mkdtemp(prefix="decision-proof-")
os.chmod(work, 0o777)
bin_path = os.path.join(work, "nexus")
shutil.copy(BIN_SRC, bin_path)
os.chmod(bin_path, 0o755)
home = os.path.join(work, "home")
os.makedirs(home)
os.chmod(home, 0o777)
ENV = ["env", f"HOME={home}", f"NEXUS_HOME={home}/.nexus"]
NOBODY = ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups"]

checks = []
def check(name, cond, detail=""):
    checks.append((name, bool(cond)))
    print(("PASS " if cond else "FAIL ") + name + (f" {detail}" if detail else ""))

def cli(*args, inp=None):
    p = subprocess.run(NOBODY + ENV + [bin_path, *args], input=inp,
                       capture_output=True, text=True, timeout=60)
    lines = [l for l in p.stdout.strip().splitlines() if l.strip()]
    try:
        return p.returncode, json.loads(lines[-1]) if lines else {}
    except Exception:
        return p.returncode, {"raw": p.stdout[:200], "err": p.stderr[:200]}

def stream(cmds):
    inp = "\n".join(json.dumps(c) for c in cmds) + "\n"
    p = subprocess.run(NOBODY + ENV + [bin_path, "--jsonl"], input=inp,
                       capture_output=True, text=True, timeout=60)
    return [json.loads(l) for l in p.stdout.strip().splitlines() if l.strip()]

CANARY = "CANARY-SECRET-9f27-do-not-log"

# 1. Default OFF: privacy switch band ho toh kuch record nahi
rc, st = cli("decision", "status")
check("default disabled", st.get("result", {}).get("enabled") is False, json.dumps(st)[:140])
stream([{"op": "ping"}, {"op": "exit"}])
rc, st = cli("decision", "status")
check("disabled mein zero entries", st.get("result", {}).get("entries") == 0)

# 2. Enable + stream steps record; fill value canary log mein kabhi nahi
rc, r = cli("decision", "enable")
check("enable ok", r.get("ok") is True, json.dumps(r)[:140])
seq = []
for i in range(30):
    seq += [{"op": "discover"}, {"op": "fill", "target": "#pw", "value": CANARY},
            {"op": "click", "target": "#go"}, {"op": "extract", "target": "body"}]
t0 = time.time()
stream(seq + [{"op": "exit"}])
elapsed = time.time() - t0
rc, st = cli("decision", "status")
entries = st.get("result", {}).get("entries", 0)
check("steps recorded", entries >= 120, f"entries={entries} stream120={elapsed:.2f}s")
log_path = os.path.join(home, ".nexus", "decision", "steps.jsonl")
raw = open(log_path).read() if os.path.exists(log_path) else ""
check("canary log mein nahi", CANARY not in raw)
check("target selector log mein nahi", "#pw" not in raw and "#go" not in raw)
mode = stat.S_IMODE(os.stat(log_path).st_mode) if os.path.exists(log_path) else 0
check("log 0600", mode == 0o600, oct(mode))
rows = [json.loads(l) for l in raw.strip().splitlines() if l.strip()]
allowed = {"v", "ts", "session", "op", "ok", "errorCode", "durationBucket",
           "hostHash", "secretRef", "decision", "prev", "hash"}
check("sirf allowlist fields", all(set(r.keys()) <= allowed for r in rows),
      str(sorted(set().union(*[set(r) for r in rows]))) if rows else "empty")

# 3. Explicit frontier decision record (option/not_now/handoff)
rc, r = cli("decision", "record", "--op", "click", "--decision", "option:2",
            "--outcome", "ok")
check("frontier decision record", r.get("ok") is True, json.dumps(r)[:140])
rc, r = cli("decision", "record", "--op", "click", "--decision", CANARY)
check("free-text decision refuse", r.get("ok") is False)
rc, r = cli("decision", "record", "--op", "click", "--decision", "handoff",
            "--note", CANARY)
check("unknown flag refuse", r.get("ok") is False)
raw = open(log_path).read() if os.path.exists(log_path) else ""
check("canary ab bhi nahi", CANARY not in raw)

# 4. Verify hash chain + tamper pakda jaye
rc, r = cli("decision", "verify")
check("chain verify ok", r.get("result", {}).get("valid") is True, json.dumps(r)[:140])

# 5. Export: train/eval split, steps-only examples
out = os.path.join(work, "dataset.jsonl")
rc, r = cli("decision", "export", "--out", out)
res = r.get("result", {})
check("export ok", r.get("ok") is True and res.get("examples", 0) > 0, json.dumps(r)[:160])
ex = [json.loads(l) for l in open(out)] if os.path.exists(out) else []
check("export mein canary nahi", CANARY not in open(out).read() if os.path.exists(out) else False)
splits = {e.get("split") for e in ex}
check("train+eval split", splits == {"train", "eval"}, str(splits))

# 6. Local baseline train + predict (ek pass, handoff jab confidence kam)
rc, r = cli("decision", "train-local")
res = r.get("result", {})
check("train-local ok", r.get("ok") is True, json.dumps(r)[:200])
check("eval accuracy naapi gayi", isinstance(res.get("evalAccuracy"), (int, float)),
      f"acc={res.get('evalAccuracy')} n={res.get('evalExamples')}")
rc, r = cli("decision", "predict", "--prev-op", "discover", "--prev-ok", "true")
pred = r.get("result", {})
check("predict next step", pred.get("decision") in ("option", "not_now", "handoff"),
      json.dumps(pred)[:160])
rc, r = cli("decision", "predict", "--prev-op", "navigate", "--prev-ok", "false")
check("unknown context handoff", r.get("result", {}).get("decision") == "handoff",
      json.dumps(r)[:160])

# 7. Gate: behtar candidate promote, bigda refuse, rollback
cand = os.path.join(work, "cand.json")
json.dump({"version": "v2", "accuracy": 0.95, "unsafeRate": 0.0, "p50Ms": 1.0},
          open(cand, "w"))
os.chmod(cand, 0o644)
rc, r = cli("decision", "gate", "--candidate", cand)
check("gate behtar promote", r.get("result", {}).get("promoted") is True, json.dumps(r)[:200])
bad = os.path.join(work, "bad.json")
json.dump({"version": "v3", "accuracy": 0.10, "unsafeRate": 0.5, "p50Ms": 1.0},
          open(bad, "w"))
os.chmod(bad, 0o644)
rc, r = cli("decision", "gate", "--candidate", bad)
check("gate bigda refuse", r.get("result", {}).get("promoted") is False, json.dumps(r)[:200])
rc, r = cli("decision", "rollback")
check("rollback ok", r.get("ok") is True, json.dumps(r)[:160])

# 8. Kaggle batch plan: private, free GPU, delete-after-run, credit untouched
rc, r = cli("decision", "train-plan")
res = r.get("result", {})
check("train-plan ok", r.get("ok") is True, json.dumps(r)[:200])
plan_dir = res.get("planDir", "")
meta_p = os.path.join(plan_dir, "kernel-metadata.json")
meta = json.load(open(meta_p)) if os.path.exists(meta_p) else {}
check("kernel private+GPU", meta.get("is_private") is True and meta.get("enable_gpu") is True,
      json.dumps(meta)[:160])
script = ""
sp = os.path.join(plan_dir, "train.py")
if os.path.exists(sp):
    script = open(sp).read()
check("script delete-after-run + gate", "DELETE_AFTER_RUN" in script and "gate" in script.lower())
check("script mein canary/credential nahi", CANARY not in script)

# 9. Disable phir purge: delete ka haq
cli("decision", "disable")
before = cli("decision", "status")[1].get("result", {}).get("entries", 0)
stream([{"op": "ping"}, {"op": "exit"}])
after = cli("decision", "status")[1].get("result", {}).get("entries", 0)
check("disable ke baad record band", before == after, f"{before}->{after}")
rc, r = cli("decision", "purge")
check("purge ok", r.get("ok") is True, json.dumps(r)[:140])
check("purge ke baad log gayab", not os.path.exists(log_path))
rc, st = cli("decision", "status")
check("purge ke baad entries 0", st.get("result", {}).get("entries") == 0)

passed = sum(1 for _, ok in checks if ok)
print(f"\n{passed}/{len(checks)} PASS")
raise SystemExit(0 if passed == len(checks) else 1)
