import copy
import hashlib
import json
import os
import shutil
import subprocess
import time

# APISPEC-08 spec expiry binding live proof (real release binary,
# dry-run only -- no Chrome needed). APISPEC-05/06/07 bound/signed
# specs never expire: a stale spec (old origins/params) replays
# forever and there is no bound way to limit its lifetime.
# APISPEC-08 adds optional top-level `expiresAtUnix` (integer unix
# seconds > 0), set at compile via `--spec-ttl-secs <positive int>`
# BEFORE specSha256 recompute and signing, so expiry is inside both
# the whole-spec hash and (when signed) the Ed25519 signature.
# Verify enforces it fail-closed before any step executes, unsigned
# specs included; absent field = no expiry (old specs unchanged).
# Honest limit: unsigned + hash-recompute attacker can extend expiry
# too -- authenticity only on the signed + pinned path.

SRC_BIN = os.environ.get(
    "NEXUS_BIN",
    os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus"),
)
WORK = "/tmp/apispec08-proof"
os.umask(0o022)
shutil.rmtree(WORK, ignore_errors=True)
os.makedirs(WORK, exist_ok=True)
os.chmod(WORK, 0o777)

PREFIX = []
BIN = SRC_BIN
if os.geteuid() == 0:
    BIN = "/tmp/nexus-apispec08"
    shutil.copy(SRC_BIN, BIN)
    os.chmod(BIN, 0o755)
    PREFIX = ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups"]
ENV = {**os.environ, "HOME": "/tmp"}

checks = {}
ALL_OUTPUT = []


def check(name, cond, detail=""):
    checks[name] = bool(cond)
    print(("PASS" if cond else "FAIL"), name, detail)
    return cond


def run(args):
    p = subprocess.run(
        PREFIX + [BIN] + args,
        capture_output=True,
        text=True,
        timeout=60,
        env=ENV,
        cwd=WORK,
    )
    ALL_OUTPUT.append(p.stdout + p.stderr)
    return p


def run_json(args):
    p = run(args)
    for stream in (p.stdout, p.stderr):
        try:
            return p, json.loads(stream.strip().splitlines()[-1])
        except Exception:
            continue
    return p, {}


def canonical(v):
    return json.dumps(v, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def replay_hash(steps):
    material = "".join(canonical(s) + "\n" for s in steps)
    return hashlib.sha256(material.encode()).hexdigest()


def spec_hash(spec):
    # expiresAtUnix is deliberately NOT excluded: it is hash-bound.
    body = {
        k: v
        for k, v in spec.items()
        if k not in ("replaySha256", "specSha256", "signerPubkey", "signature")
    }
    return hashlib.sha256(canonical(body).encode()).hexdigest()


def make_input(origin="https://example.com"):
    return {
        "name": "search",
        "url": f"{origin}/search",
        "discover": {
            "url": f"{origin}/search",
            "elements": [
                {"ref": "e1", "id": "query-input", "tag": "input", "type": "text", "disabled": False},
                {"ref": "e2", "id": "age", "tag": "input", "type": "number", "disabled": False},
                {"ref": "e3", "id": "result-value", "tag": "div", "type": None, "disabled": False},
            ],
        },
        "flow": [
            {"id": "r1", "op": "navigate", "url": f"{origin}/search?q={{{{query}}}}"},
            {"id": "r2", "op": "fill", "target": "e1", "value": "{{query}}"},
            {"id": "r3", "op": "fill", "target": "#age", "value": "{{age}}"},
            {"id": "r4", "op": "extract", "target": "#result-value", "mode": "text"},
        ],
    }


with open(f"{WORK}/input.json", "w") as f:
    json.dump(make_input(), f)

GOOD = json.dumps({"query": "alpha-42", "age": 42})


def write_spec(name, obj):
    path = f"{WORK}/{name}.json"
    with open(path, "w") as f:
        json.dump(obj, f)
    os.chmod(path, 0o666)
    return path


def replay(replay_file, spec_file=None, pin=None, params=GOOD, extra=()):
    args = ["replay", replay_file, "--dry-run", "--allow-unsigned", *extra] # APISPEC-09 adapted
    if spec_file:
        args += ["--spec", spec_file]
    if pin is not None:
        args += ["--spec-pubkey", pin]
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
    return check(name, ok, f"rc={p.returncode} msg={err.get('message','')[:140]}")


# --- baseline: no ttl, no expiry field (unchanged) ---
p, out = run_json(["api-spec", f"{WORK}/input.json", "--emit-replay", f"{WORK}/replay.jsonl"])
base = out.get("result", {})
check("compile_no_ttl_ok", p.returncode == 0 and out.get("ok") is True, f"rc={p.returncode}")
check("no_ttl_no_expiry_field", "expiresAtUnix" not in base)
base_path = write_spec("spec-base", base)
replay_file = f"{WORK}/replay.jsonl"

# --- ttl compile: expiresAtUnix = now + ttl, hash-bound ---
before = int(time.time())
p, out = run_json(
    ["api-spec", f"{WORK}/input.json", "--emit-replay", f"{WORK}/replay-ttl.jsonl",
     "--spec-ttl-secs", "3600"]
)
after = int(time.time())
ttl_spec = out.get("result", {})
expires = ttl_spec.get("expiresAtUnix")
check(
    "compile_ttl_ok_expires_now_plus_ttl",
    p.returncode == 0 and out.get("ok") is True and isinstance(expires, int)
    and before + 3600 <= expires <= after + 3600,
    f"rc={p.returncode} expires={expires} window=[{before + 3600},{after + 3600}]",
)
check(
    "ttl_expiry_inside_spec_hash",
    ttl_spec.get("specSha256") == spec_hash(ttl_spec)
    and ttl_spec.get("specSha256") != base.get("specSha256"),
)
ttl_path = write_spec("spec-ttl", ttl_spec if ttl_spec.get("replay") else base)
ttl_replay = f"{WORK}/replay-ttl.jsonl" if os.path.exists(f"{WORK}/replay-ttl.jsonl") else replay_file
if not isinstance(expires, int):
    expires = before + 3600

# future expiry passes with evidence (result / compact / terse)
p, out = replay(ttl_replay, ttl_path)
res = out.get("result", {})
check(
    "future_expiry_passes_with_evidence",
    p.returncode == 0 and res.get("specBound") is True
    and res.get("specExpiresAtUnix") == expires,
    f"rc={p.returncode} specExpiresAtUnix={res.get('specExpiresAtUnix')}",
)
p, out = replay(ttl_replay, ttl_path, extra=("--compact",))
res = out.get("result", {})
check(
    "compact_keeps_expiry_evidence",
    p.returncode == 0 and res.get("specBound") is True
    and res.get("specExpiresAtUnix") == expires,
)
p, out = replay(ttl_replay, ttl_path, extra=("--terse",))
res = out.get("r", {})
check(
    "terse_sb_and_se",
    p.returncode == 0 and res.get("sb") == 1 and res.get("se") == 1 and "ss" not in res,
    f"res={res}",
)

# --- signed + ttl: signature binds expiry too ---
key_path = f"{WORK}/sign.key"
p, out = run_json(["api-spec", "--gen-sign-key", key_path])
pubkey = out.get("result", {}).get("signerPubkey", "")
check("gen_sign_key_ok", p.returncode == 0 and len(pubkey) == 64, f"rc={p.returncode}")
p, out = run_json(
    ["api-spec", f"{WORK}/input.json", "--emit-replay", f"{WORK}/replay-signed-ttl.jsonl",
     "--spec-ttl-secs", "3600", "--sign-key", key_path]
)
signed_ttl = out.get("result", {})
signed_expires = signed_ttl.get("expiresAtUnix")
check(
    "compile_signed_ttl_ok",
    p.returncode == 0 and signed_ttl.get("signerPubkey") == pubkey
    and isinstance(signed_expires, int)
    and signed_ttl.get("specSha256") == spec_hash(signed_ttl),
    f"rc={p.returncode} expires={signed_expires}",
)
signed_ttl_path = write_spec("spec-signed-ttl", signed_ttl if signed_ttl.get("replay") else base)
signed_replay = (
    f"{WORK}/replay-signed-ttl.jsonl"
    if os.path.exists(f"{WORK}/replay-signed-ttl.jsonl") else replay_file
)
p, out = replay(signed_replay, signed_ttl_path, pin=pubkey)
res = out.get("result", {})
check(
    "signed_ttl_correct_pin_passes",
    p.returncode == 0 and res.get("specBound") is True and res.get("specSigned") is True
    and res.get("specExpiresAtUnix") == signed_expires,
    f"rc={p.returncode} specExpiresAtUnix={res.get('specExpiresAtUnix')}",
)
p, out = replay(signed_replay, signed_ttl_path, pin=pubkey, extra=("--terse",))
res = out.get("r", {})
check(
    "terse_signed_sb_ss_se",
    p.returncode == 0 and res.get("sb") == 1 and res.get("ss") == 1 and res.get("se") == 1,
    f"res={res}",
)

# --- past expiry (hand-built, hash recomputed): unsigned refuse ---
past = int(time.time()) - 10
t = copy.deepcopy(base)
t["expiresAtUnix"] = past
t["specSha256"] = spec_hash(t)
p, out = replay(replay_file, write_spec("spec-past", t))
refused("past_expiry_unsigned_refused", p, out, needle="expired")
check(
    "past_expiry_error_details_evidence",
    out.get("error", {}).get("details", {}).get("specExpiresAtUnix") == past,
    f"details={out.get('error', {}).get('details')}",
)
p, out = replay(replay_file, write_spec("spec-past", t), extra=("--compact",))
check(
    "past_expiry_compact_details_evidence",
    p.returncode == 1
    and out.get("error", {}).get("details", {}).get("specExpiresAtUnix") == past,
    f"rc={p.returncode} details={out.get('error', {}).get('details')}",
)

# --- malformed expiresAtUnix (hash recomputed): all refuse ---
for name, value in [
    ("string", "tomorrow"),
    ("float", 1.5),
    ("bool", True),
    ("zero", 0),
    ("negative", -5),
    ("null", None),
]:
    t = copy.deepcopy(base)
    t["expiresAtUnix"] = value
    t["specSha256"] = spec_hash(t)
    p, out = replay(replay_file, write_spec(f"spec-malformed-{name}", t))
    refused(f"malformed_expiry_{name}_refused", p, out, needle="expiresAtUnix")

# --- expiry tamper without hash recompute: hash refuses ---
t = copy.deepcopy(ttl_spec if ttl_spec.get("replay") else base)
t["expiresAtUnix"] = int(time.time()) + 999999
p, out = replay(ttl_replay, write_spec("spec-extend-nohash", t))
refused("expiry_extend_no_hash_recompute_refused", p, out, needle="specSha256")

# honest limit: unsigned extend + hash recompute passes
t["specSha256"] = spec_hash(t)
p, out = replay(ttl_replay, write_spec("spec-extend-unsigned", t))
check(
    "expiry_extend_unsigned_hash_recompute_passes",
    p.returncode == 0 and out.get("result", {}).get("specBound") is True
    and out.get("result", {}).get("specExpiresAtUnix") == t["expiresAtUnix"],
    f"rc={p.returncode}",
)

# signed extend + hash recompute, keep old signature: pin refuses
t = copy.deepcopy(signed_ttl if signed_ttl.get("replay") else base)
t["expiresAtUnix"] = int(time.time()) + 999999
t["specSha256"] = spec_hash(t)
p, out = replay(signed_replay, write_spec("spec-extend-signed", t), pin=pubkey)
refused("expiry_extend_signed_pin_refused", p, out, needle="signature")

# --- legit short-ttl signed spec really expires ---
p, out = run_json(
    ["api-spec", f"{WORK}/input.json", "--emit-replay", f"{WORK}/replay-short.jsonl",
     "--spec-ttl-secs", "1", "--sign-key", key_path]
)
short = out.get("result", {})
check(
    "compile_short_ttl_signed_ok",
    p.returncode == 0 and isinstance(short.get("expiresAtUnix"), int),
    f"rc={p.returncode} expires={short.get('expiresAtUnix')}",
)
short_path = write_spec("spec-short", short if short.get("replay") else base)
short_replay = f"{WORK}/replay-short.jsonl" if os.path.exists(f"{WORK}/replay-short.jsonl") else replay_file
time.sleep(2.2)
p, out = replay(short_replay, short_path, pin=pubkey)
refused("expired_signed_pin_refused", p, out, needle="expired")

# --- CLI strictness for --spec-ttl-secs ---
for name, argv in [
    ("ttl_zero_refused", ["api-spec", f"{WORK}/input.json", "--spec-ttl-secs", "0"]),
    ("ttl_negative_refused", ["api-spec", f"{WORK}/input.json", "--spec-ttl-secs", "-5"]),
    ("ttl_noninteger_refused", ["api-spec", f"{WORK}/input.json", "--spec-ttl-secs", "abc"]),
    ("ttl_float_refused", ["api-spec", f"{WORK}/input.json", "--spec-ttl-secs", "1.5"]),
    ("ttl_overflow_refused", ["api-spec", f"{WORK}/input.json", "--spec-ttl-secs", "99999999999999999999"]),
    ("ttl_duplicate_refused", ["api-spec", f"{WORK}/input.json", "--spec-ttl-secs", "60", "--spec-ttl-secs", "120"]),
    ("ttl_missing_value_refused", ["api-spec", f"{WORK}/input.json", "--spec-ttl-secs"]),
    ("ttl_typo_refused", ["api-spec", f"{WORK}/input.json", "--spec-ttl-sec", "60"]),
    ("ttl_with_gen_sign_key_refused", ["api-spec", "--gen-sign-key", f"{WORK}/k2.key", "--spec-ttl-secs", "60"]),
    ("gen_sign_key_with_ttl_input_refused", ["api-spec", f"{WORK}/input.json", "--gen-sign-key", f"{WORK}/k3.key", "--spec-ttl-secs", "60"]),
]:
    p, out = run_json(argv)
    check(name, p.returncode != 0 and out.get("ok") is False, f"rc={p.returncode}")

# --- absent expiry: unchanged, no evidence fields ---
p, out = replay(replay_file, base_path)
res = out.get("result", {})
check(
    "absent_expiry_unchanged",
    p.returncode == 0 and res.get("specBound") is True and "specExpiresAtUnix" not in res,
)
p, out = replay(replay_file, base_path, extra=("--terse",))
res = out.get("r", {})
check("absent_expiry_terse_no_se", p.returncode == 0 and res.get("sb") == 1 and "se" not in res,
      f"res={res}")
p, out = replay(replay_file)
check("without_spec_unchanged", p.returncode == 0 and out.get("ok") is True)

# private key material never printed
priv = ""
if os.path.exists(key_path):
    with open(key_path) as f:
        priv = f.read().strip()
check(
    "private_key_never_in_output",
    bool(priv) and all(priv not in chunk for chunk in ALL_OUTPUT),
    f"priv_len={len(priv)}",
)

passed = sum(checks.values())
print(f"{passed}/{len(checks)}")
raise SystemExit(0 if passed == len(checks) else 1)
