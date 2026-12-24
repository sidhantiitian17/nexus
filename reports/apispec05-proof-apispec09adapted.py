import hashlib
import json
import os
import shutil
import subprocess
import sys

# APISPEC-05 spec/replay binding live proof (real release binary, dry-run
# only -- no Chrome needed). Compile a spec, emit its replay, then:
# legit bound replay passes; tampered replay (changed/extra step),
# tampered spec, old spec without replaySha256, malformed spec and bad
# params all refuse with 0 steps executed; replay without --spec is
# unchanged (unbound, passes); --spec outside replay mode refuses.

SRC_BIN = os.environ.get(
    "NEXUS_BIN",
    os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus"),
)
WORK = "/tmp/apispec05-proof"
os.umask(0o022)  # nobody (privdrop) must read files root writes
shutil.rmtree(WORK, ignore_errors=True)
os.makedirs(WORK, exist_ok=True)
os.chmod(WORK, 0o777)

# The binary refuses to run as root (privdrop); drop to nobody like the
# other proofs when invoked from a root shell.
PREFIX = []
BIN = SRC_BIN
if os.geteuid() == 0:
    BIN = "/tmp/nexus-apispec05"
    shutil.copy(SRC_BIN, BIN)
    os.chmod(BIN, 0o755)
    os.chmod(WORK, 0o777)
    PREFIX = ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups"]
ENV = {**os.environ, "HOME": "/tmp"}

checks = {}


def check(name, cond, detail=""):
    checks[name] = bool(cond)
    print(("PASS" if cond else "FAIL"), name, detail)
    return cond


def run(args, **kw):
    return subprocess.run(
        PREFIX + [BIN] + args,
        capture_output=True,
        text=True,
        timeout=60,
        env=ENV,
        cwd=WORK,
        **kw,
    )


def run_json(args):
    p = run(args)
    try:
        return p, json.loads(p.stdout.strip().splitlines()[-1])
    except Exception:
        return p, {}


def canonical_hash(steps):
    material = "".join(
        json.dumps(s, sort_keys=True, separators=(",", ":")) + "\n" for s in steps
    )
    return hashlib.sha256(material.encode()).hexdigest()


inp = {
    "name": "search",
    "url": "https://example.com/search",
    "discover": {
        "url": "https://example.com/search",
        "elements": [
            {"ref": "e1", "id": "query-input", "tag": "input", "type": "text", "disabled": False},
            {"ref": "e2", "id": "age", "tag": "input", "type": "number", "disabled": False},
            {"ref": "e3", "id": "result-value", "tag": "div", "type": None, "disabled": False},
        ],
    },
    "flow": [
        {"id": "r1", "op": "navigate", "url": "https://example.com/search?q={{query}}"},
        {"id": "r2", "op": "fill", "target": "e1", "value": "{{query}}"},
        {"id": "r3", "op": "fill", "target": "#age", "value": "{{age}}"},
        {"id": "r4", "op": "extract", "target": "#result-value", "mode": "text"},
    ],
}
with open(f"{WORK}/input.json", "w") as f:
    json.dump(inp, f)

# 1. Compile + emit replay; hash matches independent canonical hash.
p, out = run_json(["api-spec", f"{WORK}/input.json", "--emit-replay", f"{WORK}/replay.jsonl"])
spec = out.get("result", {})
check("compile_ok", p.returncode == 0 and out.get("ok") is True, f"rc={p.returncode}")
sha = spec.get("replaySha256", "")
check("hash_emitted_64hex", len(sha) == 64 and all(c in "0123456789abcdef" for c in sha), sha)
check(
    "hash_matches_independent_canonical",
    sha == canonical_hash(spec.get("replay", [])),
)
with open(f"{WORK}/spec.json", "w") as f:
    json.dump(spec, f)
with open(f"{WORK}/replay.jsonl") as f:
    replay_lines = [l for l in f.read().splitlines() if l.strip()]
check("emit_replay_lines", len(replay_lines) == len(spec.get("replay", [])) == 4)
steps = [json.loads(l) for l in replay_lines]
check("replay_file_hash_bound", canonical_hash(steps) == sha)

GOOD_PARAMS = json.dumps({"query": "alpha-42", "age": 42})


def replay(replay_file, spec_file=None, params=None):
    args = ["replay", replay_file, "--dry-run", "--allow-unsigned"] # APISPEC-09 adapted: local-dev opt-out
    if spec_file:
        args += ["--spec", spec_file]
    if params is not None:
        args += ["--params", params]
    return run_json(args)


def refused(name, p, out, needle=None):
    err = out.get("error", {})
    ok = (
        p.returncode == 1
        and out.get("ok") is False
        and err.get("code") == "APISPEC_INVALID"
        and err.get("details", {}).get("stepsExecuted") == 0
        and err.get("details", {}).get("specBound") is False
    )
    if needle:
        ok = ok and needle in err.get("message", "")
    return check(name, ok, f"rc={p.returncode} err={err.get('code')} msg={err.get('message','')[:110]}")


# 2. Legit bound dry-run, with and without params.
p, out = replay(f"{WORK}/replay.jsonl", f"{WORK}/spec.json", GOOD_PARAMS)
res = out.get("result", {})
check(
    "legit_bound_dry_run",
    p.returncode == 0
    and out.get("ok") is True
    and res.get("specBound") is True
    and res.get("replaySha256") == sha
    and res.get("dryRun") is True
    and res.get("stepsCompleted") == 0,
    f"rc={p.returncode} result={ {k: res.get(k) for k in ('specBound','dryRun','stepsTotal','stepsCompleted')} }",
)
# No params given: binding still passes (no validate_params), then the
# existing dry-run preflight refuses the missing params -- evidence of
# the passed binding rides in error.details.
p, out = replay(f"{WORK}/replay.jsonl", f"{WORK}/spec.json")
details = out.get("error", {}).get("details", {})
check(
    "bound_no_params_binding_passes_preflight_refuses",
    p.returncode == 1
    and out.get("error", {}).get("code") == "REPLAY_PREFLIGHT_FAILED"
    and details.get("specBound") is True
    and details.get("replaySha256") == sha
    and details.get("stepsExecuted") == 0,
    f"rc={p.returncode} details_specBound={details.get('specBound')}",
)

# Key-reordered replay lines are still the same bound steps.
reordered = [dict(reversed(list(s.items()))) for s in steps]
with open(f"{WORK}/replay-reordered.jsonl", "w") as f:
    f.write("".join(json.dumps(s) + "\n" for s in reordered))
p, out = replay(f"{WORK}/replay-reordered.jsonl", f"{WORK}/spec.json", GOOD_PARAMS)
check("key_reordered_replay_still_bound", p.returncode == 0 and out.get("result", {}).get("specBound") is True)

# api-spec envelope ({ok,op,result:spec}) as --spec file also binds.
with open(f"{WORK}/spec-envelope.json", "w") as f:
    json.dump({"ok": True, "op": "api-spec", "result": spec}, f)
p, out = replay(f"{WORK}/replay.jsonl", f"{WORK}/spec-envelope.json", GOOD_PARAMS)
check("envelope_spec_binds", p.returncode == 0 and out.get("result", {}).get("specBound") is True)

# 3. Tampered replay: one changed step, one extra step.
tampered = json.loads(json.dumps(steps))
tampered[1]["value"] = "evil"
with open(f"{WORK}/replay-tampered.jsonl", "w") as f:
    f.write("".join(json.dumps(s) + "\n" for s in tampered))
p, out = replay(f"{WORK}/replay-tampered.jsonl", f"{WORK}/spec.json", GOOD_PARAMS)
refused("tampered_replay_refused_0_steps", p, out, "not bound")

with open(f"{WORK}/replay-extra.jsonl", "w") as f:
    f.write("".join(json.dumps(s) + "\n" for s in steps + [{"id": "rx", "op": "discover"}]))
p, out = replay(f"{WORK}/replay-extra.jsonl", f"{WORK}/spec.json", GOOD_PARAMS)
refused("extra_step_replay_refused_0_steps", p, out, "not bound")

# Malformed replay line refuses (existing parse guard, before execute).
with open(f"{WORK}/replay-malformed.jsonl", "w") as f:
    f.write(replay_lines[0] + "\n{not json\n")
p, out = replay(f"{WORK}/replay-malformed.jsonl", f"{WORK}/spec.json", GOOD_PARAMS)
check(
    "malformed_replay_refused",
    p.returncode == 1 and out.get("ok") is False,
    f"rc={p.returncode} code={out.get('error', {}).get('code')}",
)

# 4. Tampered spec, old spec (hash removed), malformed spec.
bad_spec = json.loads(json.dumps(spec))
bad_spec["replay"][1]["value"] = "evil"
with open(f"{WORK}/spec-tampered.json", "w") as f:
    json.dump(bad_spec, f)
p, out = replay(f"{WORK}/replay.jsonl", f"{WORK}/spec-tampered.json", GOOD_PARAMS)
refused("tampered_spec_refused_0_steps", p, out, "specSha256")  # APISPEC-06 whole-spec hash refuses first

old_spec = json.loads(json.dumps(spec))
del old_spec["replaySha256"]
with open(f"{WORK}/spec-old.json", "w") as f:
    json.dump(old_spec, f)
p, out = replay(f"{WORK}/replay.jsonl", f"{WORK}/spec-old.json", GOOD_PARAMS)
refused("old_spec_refused_recompile_hint", p, out, "recompile")

with open(f"{WORK}/spec-malformed.json", "w") as f:
    f.write("{not json")
p, out = replay(f"{WORK}/replay.jsonl", f"{WORK}/spec-malformed.json", GOOD_PARAMS)
refused("malformed_spec_refused_0_steps", p, out, "not JSON")

# 5. Bound steps but invalid params refuse.
p, out = replay(
    f"{WORK}/replay.jsonl",
    f"{WORK}/spec.json",
    json.dumps({"query": "x", "age": "not-a-number"}),
)
refused("bad_params_refused_0_steps", p, out, "params")

# 6. Without --spec: unchanged, unbound dry-run passes, no evidence field.
p, out = replay(f"{WORK}/replay.jsonl", None, GOOD_PARAMS)
res = out.get("result", {})
check(
    "unbound_replay_unchanged",
    p.returncode == 0 and out.get("ok") is True and res.get("specBound") is False and res.get("unsignedDev") is True,  # APISPEC-09: explicit dev evidence
    f"rc={p.returncode}",
)
# Even the tampered replay passes dry-run without --spec (opt-in binding).
p, out = replay(f"{WORK}/replay-tampered.jsonl", None, GOOD_PARAMS)
check("unbound_tampered_still_passes_opt_in", p.returncode == 0 and out.get("ok") is True)

# 7. --spec outside replay mode refuses.
p = run(["--jsonl", "--spec", f"{WORK}/spec.json"], input="")
check("spec_outside_replay_refused", p.returncode != 0, f"rc={p.returncode} out={p.stdout.strip()[:120]}")

passed = sum(checks.values())
print(f"APISPEC05 PROOF {passed}/{len(checks)}")
sys.exit(0 if passed == len(checks) else 1)
