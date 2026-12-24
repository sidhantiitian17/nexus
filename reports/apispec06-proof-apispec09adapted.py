import copy
import hashlib
import json
import os
import shutil
import subprocess

# APISPEC-06 whole-spec binding live proof (real release binary, dry-run
# only -- no Chrome needed). APISPEC-05 bound only replay steps: editing
# spec origins/params/url/secrets/returns after compile still reported
# specBound:true. Compile now also emits specSha256 over the canonical
# spec (every field except the two hashes); --spec verify refuses any
# field tamper, unknown top-level field, or missing specSha256 (old
# spec) with 0 steps executed. Key order does not matter.

SRC_BIN = os.environ.get(
    "NEXUS_BIN",
    os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus"),
)
WORK = "/tmp/apispec06-proof"
os.umask(0o022)
shutil.rmtree(WORK, ignore_errors=True)
os.makedirs(WORK, exist_ok=True)
os.chmod(WORK, 0o777)

PREFIX = []
BIN = SRC_BIN
if os.geteuid() == 0:
    BIN = "/tmp/nexus-apispec06"
    shutil.copy(SRC_BIN, BIN)
    os.chmod(BIN, 0o755)
    PREFIX = ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups"]
ENV = {**os.environ, "HOME": "/tmp"}

checks = {}


def check(name, cond, detail=""):
    checks[name] = bool(cond)
    print(("PASS" if cond else "FAIL"), name, detail)
    return cond


def run(args):
    return subprocess.run(
        PREFIX + [BIN] + args,
        capture_output=True,
        text=True,
        timeout=60,
        env=ENV,
        cwd=WORK,
    )


def run_json(args):
    p = run(args)
    try:
        return p, json.loads(p.stdout.strip().splitlines()[-1])
    except Exception:
        return p, {}


def canonical(v):
    return json.dumps(v, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def spec_hash(spec):
    body = {k: v for k, v in spec.items() if k not in ("replaySha256", "specSha256")}
    return hashlib.sha256(canonical(body).encode()).hexdigest()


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

p, out = run_json(["api-spec", f"{WORK}/input.json", "--emit-replay", f"{WORK}/replay.jsonl"])
spec = out.get("result", {})
check("compile_ok", p.returncode == 0 and out.get("ok") is True, f"rc={p.returncode}")
ssha = spec.get("specSha256", "")
check("spec_hash_emitted_64hex", len(ssha) == 64 and all(c in "0123456789abcdef" for c in ssha), ssha)
check("spec_hash_matches_independent_canonical", bool(ssha) and ssha == spec_hash(spec))
with open(f"{WORK}/spec.json", "w") as f:
    json.dump(spec, f)

GOOD = json.dumps({"query": "alpha-42", "age": 42})


def replay(spec_file=None, params=GOOD, extra=()):
    args = ["replay", f"{WORK}/replay.jsonl", "--dry-run", "--allow-unsigned", *extra] # APISPEC-09 adapted
    if spec_file:
        args += ["--spec", spec_file]
    if params is not None:
        args += ["--params", params]
    return run_json(args)


def write_spec(name, obj):
    path = f"{WORK}/{name}.json"
    with open(path, "w") as f:
        json.dump(obj, f)
    return path


def refused(name, spec_obj, needle=None):
    p, out = replay(write_spec(name, spec_obj))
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
    return check(name, ok, f"rc={p.returncode} msg={err.get('message','')[:120]}")


# Legit bound replay carries both hashes; compact keeps specSha256.
p, out = replay(f"{WORK}/spec.json")
res = out.get("result", {})
check(
    "legit_bound_both_hashes",
    p.returncode == 0
    and res.get("specBound") is True
    and res.get("specSha256") == ssha
    and res.get("replaySha256") == spec.get("replaySha256"),
    f"rc={p.returncode} res_specSha={res.get('specSha256')}",
)
p, out = replay(f"{WORK}/spec.json", extra=("--compact",))
res = out.get("result", {})
check("compact_keeps_spec_hash", p.returncode == 0 and res.get("specSha256") == ssha)

# Key-reordered spec file is the same spec: still binds.
reordered = dict(reversed(list(spec.items())))
p, out = replay(write_spec("spec-reordered", reordered))
check("key_reordered_spec_still_bound", p.returncode == 0 and out.get("result", {}).get("specBound") is True)

# Envelope form still binds.
p, out = replay(write_spec("spec-envelope", {"ok": True, "op": "api-spec", "result": spec}))
check("envelope_spec_binds", p.returncode == 0 and out.get("result", {}).get("specBound") is True)

# Field tampers that APISPEC-05 let through (steps untouched).
tampers = [
    ("tamper_origins_widened", lambda t: t.update(origins=t["origins"] + ["https://evil.example"])),
    ("tamper_param_type_downgrade", lambda t: t["params"][1].update(type="string")),
    ("tamper_param_required_off", lambda t: t["params"][0].update(required=False)),
    ("tamper_spec_url", lambda t: t.update(url="https://evil.example/search")),
    ("tamper_name", lambda t: t.update(name="other")),
    ("tamper_returns_verified", lambda t: t["returns"][0].update(verified=False)),
    ("tamper_secrets_added", lambda t: t.update(secrets=["vault-id-1"])),
    ("tamper_pages", lambda t: t.update(pages=99)),
    ("tamper_version", lambda t: t.update(version=3)),
]
for name, mutate in tampers:
    t = copy.deepcopy(spec)
    mutate(t)
    refused(name, t, "specSha256")

# Unknown top-level field refuses even though hash body would ignore it
# only if unlisted -- it must not silently ride along.
t = copy.deepcopy(spec)
t["backdoor"] = {"origins": ["https://evil.example"]}
refused("unknown_top_level_field", t)

# Old APISPEC-05 spec (replaySha256 only) refuses with recompile hint.
t = copy.deepcopy(spec)
t.pop("specSha256", None)
refused("old_spec_without_spec_hash", t, "recompile")

# Malformed specSha256 refuses.
t = copy.deepcopy(spec)
t["specSha256"] = "XYZ"
refused("malformed_spec_hash", t, "recompile")

# Regression: tampered replay file still refused; no --spec unchanged.
with open(f"{WORK}/replay.jsonl") as f:
    lines = [l for l in f.read().splitlines() if l.strip()]
steps = [json.loads(l) for l in lines]
steps[1]["value"] = "evil"
with open(f"{WORK}/replay-tampered.jsonl", "w") as f:
    f.write("".join(json.dumps(s) + "\n" for s in steps))
p, out = run_json(
    ["replay", f"{WORK}/replay-tampered.jsonl", "--dry-run", "--spec", f"{WORK}/spec.json", "--params", GOOD]
)
check(
    "tampered_replay_still_refused",
    p.returncode == 1 and out.get("error", {}).get("details", {}).get("stepsExecuted") == 0,
)
p, out = replay(None)
check("without_spec_unchanged", p.returncode == 0 and out.get("ok") is True)

passed = sum(checks.values())
print(f"{passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
