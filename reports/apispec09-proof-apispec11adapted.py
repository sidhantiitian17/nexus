import copy
import hashlib
import json
import os
import shutil
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from standing_yes import person_says_yes

# APISPEC-09 default fail-closed live proof (dry-run only).
# Library-bound specs require signature + pinned pubkey + expiry.
# Local dev must say --allow-unsigned explicitly and gets
# unsignedDev:true evidence. Library module paths refuse unsigned /
# expired api-spec bindings with no opt-out.

SRC_BIN = os.environ.get(
    "NEXUS_BIN",
    os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus"),
)
WORK = "/tmp/apispec09-proof"
os.umask(0o022)
shutil.rmtree(WORK, ignore_errors=True)
os.makedirs(WORK, exist_ok=True)
os.chmod(WORK, 0o777)
PREFIX = []
BIN = SRC_BIN
if os.geteuid() == 0:
    BIN = "/tmp/nexus-apispec09"
    shutil.copy(SRC_BIN, BIN)
    os.chmod(BIN, 0o755)
    PREFIX = ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups"]
ENV = {
    **os.environ,
    "HOME": WORK,
    "NEXUS_HOME": f"{WORK}/nexus-home",
    "NEXUS_LIBRARY_DIR": f"{WORK}/library",
}
checks = {}


def check(name, cond, detail=""):
    checks[name] = bool(cond)
    print(("PASS" if cond else "FAIL"), name, detail)
    return cond


def run(args, env=None):
    return subprocess.run(
        PREFIX + [BIN] + args,
        capture_output=True,
        text=True,
        timeout=60,
        env=env or ENV,
        cwd=WORK,
    )


def run_json(args, env=None):
    p = run(args, env)
    for stream in (p.stdout, p.stderr):
        try:
            return p, json.loads(stream.strip().splitlines()[-1])
        except Exception:
            continue
    return p, {}


def canonical(v):
    return json.dumps(v, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def spec_hash(spec):
    body = {
        k: v
        for k, v in spec.items()
        if k not in ("replaySha256", "specSha256", "signerPubkey", "signature")
    }
    return hashlib.sha256(canonical(body).encode()).hexdigest()


def make_input():
    return {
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
    json.dump(make_input(), f)
GOOD = json.dumps({"query": "alpha-42", "age": 42})


def write_json(name, obj):
    path = f"{WORK}/{name}.json"
    with open(path, "w") as f:
        json.dump(obj, f)
    os.chmod(path, 0o666)
    return path


def replay(replay_file, spec_file=None, pin=None, extra=()):
    args = ["replay", replay_file, "--dry-run", *extra]
    if spec_file:
        args += ["--spec", spec_file]
    if pin is not None:
        args += ["--spec-pubkey", pin]
    args += ["--params", GOOD]
    return run_json(args)


def refused(name, p, out, needle=None):
    err = out.get("error", {})
    ok = (
        p.returncode == 1
        and out.get("ok") is False
        and err.get("code") == "APISPEC_INVALID"
        and err.get("details", {}).get("stepsExecuted") == 0
    )
    if needle:
        ok = ok and needle in err.get("message", "")
    return check(name, ok, f"rc={p.returncode} msg={err.get('message','')[:160]}")


# Local unsigned compile + replay file.
p, out = run_json(["api-spec", f"{WORK}/input.json", "--emit-replay", f"{WORK}/replay.jsonl"])
unsigned = out.get("result", {})
check("compile_local_unsigned_ok", p.returncode == 0 and unsigned.get("replaySha256"))
unsigned_path = write_json("spec-unsigned", unsigned)
replay_file = f"{WORK}/replay.jsonl"

# Default fail-closed: no spec, unsigned spec.
p, out = replay(replay_file)
refused("replay_no_spec_default_refuse", p, out, "--allow-unsigned")
p, out = replay(replay_file, unsigned_path)
refused("replay_unsigned_spec_default_refuse", p, out)

# Explicit local-dev opt-out: evidence must say unsignedDev.
p, out = replay(replay_file, extra=("--allow-unsigned",))
res = out.get("result", {})
check(
    "replay_no_spec_allow_unsigned_dev_evidence",
    p.returncode == 0 and res.get("unsignedDev") is True and res.get("specBound") is False,
    f"rc={p.returncode} res={res}",
)
p, out = replay(replay_file, unsigned_path, extra=("--allow-unsigned", "--compact"))
res = out.get("result", {})
check(
    "replay_unsigned_allow_compact_evidence",
    p.returncode == 0 and res.get("unsignedDev") is True and res.get("specBound") is True,
)
p, out = replay(replay_file, unsigned_path, extra=("--allow-unsigned", "--terse"))
res = out.get("r", {})
check("replay_unsigned_allow_terse_ud", p.returncode == 0 and res.get("ud") == 1, f"res={res}")

# Sign key + variants.
key_path = f"{WORK}/sign.key"
p, out = run_json(["api-spec", "--gen-sign-key", key_path])
pubkey = out.get("result", {}).get("signerPubkey", "")
check("gen_sign_key_ok", p.returncode == 0 and len(pubkey) == 64)

p, out = run_json(
    ["api-spec", f"{WORK}/input.json", "--emit-replay", f"{WORK}/replay-signed.jsonl",
     "--sign-key", key_path]
)
signed_no_expiry = out.get("result", {})
signed_no_expiry_path = write_json("spec-signed-no-expiry", signed_no_expiry)
p, out = replay(f"{WORK}/replay-signed.jsonl", signed_no_expiry_path, pin=pubkey)
refused("signed_no_expiry_default_refuse", p, out, "expiry")
p, out = replay(
    f"{WORK}/replay-signed.jsonl", signed_no_expiry_path, pin=pubkey,
    extra=("--allow-unsigned",),
)
res = out.get("result", {})
check(
    "signed_no_expiry_allow_dev_evidence",
    p.returncode == 0 and res.get("unsignedDev") is True and res.get("specSigned") is True,
)

p, out = run_json(
    ["api-spec", f"{WORK}/input.json", "--emit-replay", f"{WORK}/replay-signed-ttl.jsonl",
     "--spec-ttl-secs", "3600", "--sign-key", key_path]
)
signed_ttl = out.get("result", {})
signed_ttl_path = write_json("spec-signed-ttl", signed_ttl)
p, out = replay(f"{WORK}/replay-signed-ttl.jsonl", signed_ttl_path)
refused("signed_ttl_no_pin_refuse", p, out, "pin")
p, out = replay(f"{WORK}/replay-signed-ttl.jsonl", signed_ttl_path, pin=pubkey)
res = out.get("result", {})
check(
    "signed_ttl_pin_passes_no_unsigned_dev",
    p.returncode == 0 and res.get("specSigned") is True
    and res.get("specExpiresAtUnix") == signed_ttl.get("expiresAtUnix")
    and res.get("unsignedDev") is not True,
)

# Library compile: sign-key lazmi, default TTL stamp, libraryBound marker.
p, out = run_json(["api-spec", f"{WORK}/input.json", "--library"])
check(
    "library_compile_unsigned_refuse",
    p.returncode != 0 and out.get("ok") is False,
    f"rc={p.returncode} out={out}",
)
before = int(time.time())
p, out = run_json(
    ["api-spec", f"{WORK}/input.json", "--emit-replay", f"{WORK}/replay-library.jsonl",
     "--library", "--sign-key", key_path]
)
after = int(time.time())
library_spec = out.get("result", {})
expires = library_spec.get("expiresAtUnix")
check(
    "library_compile_default_ttl_signed_bound",
    p.returncode == 0 and library_spec.get("libraryBound") is True
    and library_spec.get("signerPubkey") == pubkey
    and isinstance(expires, int)
    and before + 2592000 <= expires <= after + 2592000,
    f"rc={p.returncode} expires={expires}",
)
library_path = write_json("spec-library", library_spec)
# APISPEC-11 adaptation: bina revocation list library refuse,
# phir valid empty signed list ke saath wahi pass check.
p, out = replay(f"{WORK}/replay-library.jsonl", library_path, pin=pubkey)
refused("library_spec_no_revocations_refuse_apispec11", p, out, "--spec-revocations")
rev_in = write_json("revoke-input-empty", {
    "revokedSpecSha256": [], "revokedSignerPubkeys": [], "ttlSecs": 3600,
})
p, out = run_json(["api-spec", "--make-revocations", rev_in, "--sign-key", key_path])
empty_rev_path = write_json("revocations-empty", out.get("result", {}))
check("make_empty_revocations_ok_apispec11", p.returncode == 0)
p, out = replay(
    f"{WORK}/replay-library.jsonl", library_path, pin=pubkey,
    extra=("--spec-revocations", empty_rev_path),
)
res = out.get("result", {})
check(
    "library_spec_pin_passes_evidence",
    p.returncode == 0 and res.get("libraryBound") is True and res.get("specSigned") is True
    and res.get("revocationsChecked") is True,
)
p, out = replay(
    f"{WORK}/replay-library.jsonl", library_path, pin=pubkey,
    extra=("--allow-unsigned",),
)
refused("library_spec_allow_unsigned_refuse", p, out, "library")
p, out = replay(f"{WORK}/replay-library.jsonl", library_path)
refused("library_spec_no_pin_refuse", p, out)

# Removing marker breaks hash/signature; hand-marked unsigned cannot opt out.
stripped = copy.deepcopy(library_spec)
stripped.pop("libraryBound", None)
stripped_path = write_json("spec-library-stripped", stripped)
p, out = replay(f"{WORK}/replay-library.jsonl", stripped_path, pin=pubkey)
refused("library_marker_stripped_refuse", p, out)
hand = copy.deepcopy(unsigned)
hand["libraryBound"] = True
hand["specSha256"] = spec_hash(hand)
hand_path = write_json("spec-hand-library-unsigned", hand)
p, out = replay(replay_file, hand_path, extra=("--allow-unsigned",))
refused("hand_library_unsigned_allow_refuse", p, out, "library")

# CLI strictness for new flags.
for name, args in [
    ("allow_unsigned_outside_replay_refuse", ["--jsonl", "--allow-unsigned"]),
    ("allow_unsigned_duplicate_refuse",
     ["replay", replay_file, "--dry-run", "--allow-unsigned", "--allow-unsigned"]),
    ("library_flag_duplicate_refuse",
     ["api-spec", f"{WORK}/input.json", "--library", "--library", "--sign-key", key_path]),
    ("library_flag_typo_refuse",
     ["api-spec", f"{WORK}/input.json", "--librar", "--sign-key", key_path]),
]:
    p, out = run_json(args)
    check(name, p.returncode != 0 and out.get("ok") is not True, f"rc={p.returncode}")

# ---- Module/library integration ----
# Simple completed-local packet (no submit) so success receipt is real
# internal verification success.
with open(os.path.join(os.path.dirname(__file__), "..", "examples", "modules", "india-timed-ticket.json")) as f:
    packet = json.load(f)
packet["id"] = "apispec09-library-spec"
packet["steps"] = [
    {"action": "schedule", "input": "travel_date", "op": "schedule_at", "reason": None},
    {"action": "fill", "input": "origin_station", "op": "prepare_form", "reason": None},
    {"action": "observe", "input": None, "op": "verify_result", "reason": None},
]
packet["success"] = {"condition": "all_steps_completed", "outcome": "completed_local"}
valid_binding = {
    "spec_sha256": library_spec.get("specSha256"),
    "replay_sha256": library_spec.get("replaySha256"),
    "signer_pubkey": library_spec.get("signerPubkey"),
    "signature": library_spec.get("signature"),
    "expires_at_unix": library_spec.get("expiresAtUnix"),
}


def packet_with(binding, module_id):
    pkt = copy.deepcopy(packet)
    pkt["id"] = module_id
    if binding is not None:
        pkt["api_spec"] = binding
    return write_json(f"packet-{module_id}", pkt)


def module_env(name):
    env = dict(ENV)
    env["NEXUS_HOME"] = f"{WORK}/{name}-home"
    env["NEXUS_LIBRARY_DIR"] = f"{WORK}/{name}-library"
    return env


def install_packet(path, env):
    return run_json(["module", "install", path], env)


def preview_hash(module_id, env):
    p, out = run_json(["module", "inspect", module_id], env)
    return out.get("result", {}).get("preview", {}).get("preview_hash", "")


# Unsigned binding: local install allowed, export/auto/library refuse.
unsigned_binding = dict(valid_binding, signer_pubkey=None, signature=None, expires_at_unix=None)
env = module_env("unsigned")
path = packet_with(unsigned_binding, "apispec09-unsigned")
p, out = install_packet(path, env)
check("module_unsigned_binding_local_install_ok", p.returncode == 0, f"rc={p.returncode} {out}")
ph = preview_hash("apispec09-unsigned", env)
p, out = run_json(
    ["module", "export", "apispec09-unsigned", "--out", f"{WORK}/export-unsigned.json",
     "--consent", "--preview-hash", ph],
    env,
)
check(
    "module_unsigned_binding_export_refuse",
    p.returncode != 0 and not os.path.exists(f"{WORK}/export-unsigned.json"),
    f"rc={p.returncode} {out}",
)
grant = ["module", "consent", "grant", "--accept-free-library"]
person_says_yes(run(grant, env).stdout)
run_json(grant, env)
now = int(time.time())
run_json(["module", "record-success", "apispec09-unsigned", "--outcome", "success", "--at", str(now)], env)
p, out = run_json(["module", "auto-contribute", "apispec09-unsigned", "--at", str(now + 1)], env)
res = out.get("result", {})
check(
    "module_unsigned_binding_auto_quarantine",
    p.returncode != 0 and res.get("status") == "quarantined"
    and "api_spec" in res.get("reason", ""),
    f"rc={p.returncode} res={res}",
)
# Directly planted library entry: list/install refuse.
os.makedirs(env["NEXUS_LIBRARY_DIR"], exist_ok=True)
shutil.copy(path, f"{env['NEXUS_LIBRARY_DIR']}/apispec09-unsigned--1.0.0.json")
p, out = run_json(["library", "list"], env)
check("library_unsigned_binding_list_refuse", p.returncode != 0, f"rc={p.returncode} {out}")
p, out = run_json(["library", "install", "apispec09-unsigned"], env)
check("library_unsigned_binding_install_refuse", p.returncode != 0, f"rc={p.returncode} {out}")

# Expired binding: export refuse.
expired_binding = dict(valid_binding, expires_at_unix=now - 60)
env = module_env("expired")
path = packet_with(expired_binding, "apispec09-expired")
p, out = install_packet(path, env)
ph = preview_hash("apispec09-expired", env)
p, out = run_json(
    ["module", "export", "apispec09-expired", "--out", f"{WORK}/export-expired.json",
     "--consent", "--preview-hash", ph],
    env,
)
check("module_expired_binding_export_refuse", p.returncode != 0, f"rc={p.returncode} {out}")

# Valid signed binding: export + auto-contribute + library install pass.
env = module_env("valid")
path = packet_with(valid_binding, "apispec09-valid")
p, out = install_packet(path, env)
check("module_valid_binding_install_ok", p.returncode == 0, f"rc={p.returncode} {out}")
ph = preview_hash("apispec09-valid", env)
p, out = run_json(
    ["module", "export", "apispec09-valid", "--out", f"{WORK}/export-valid.json",
     "--consent", "--preview-hash", ph],
    env,
)
check("module_valid_binding_export_ok", p.returncode == 0 and os.path.exists(f"{WORK}/export-valid.json"))
grant = ["module", "consent", "grant", "--accept-free-library"]
person_says_yes(run(grant, env).stdout)
run_json(grant, env)
now = int(time.time())
run_json(["module", "record-success", "apispec09-valid", "--outcome", "success", "--at", str(now)], env)
p, out = run_json(["module", "auto-contribute", "apispec09-valid", "--at", str(now + 1)], env)
res = out.get("result", {})
check(
    "module_valid_binding_auto_contribute_ok",
    p.returncode == 0 and res.get("status") in ("contributed", "already_present"),
    f"rc={p.returncode} res={res}",
)
p, out = run_json(["library", "list"], env)
check("library_valid_binding_list_ok", p.returncode == 0, f"rc={p.returncode} {out}")
p, out = run_json(["library", "proof", "apispec09-valid"], env)
res = out.get("result", {})
check(
    "library_valid_binding_proof_evidence",
    p.returncode == 0 and res.get("api_spec", {}).get("signer_pubkey") == pubkey,
    f"rc={p.returncode} res={res}",
)

failed = [k for k, v in checks.items() if not v]
print(f"apispec09-proof: {len(checks)-len(failed)}/{len(checks)} PASS" if not failed else f"FAILURES {failed}")
raise SystemExit(1 if failed else 0)
