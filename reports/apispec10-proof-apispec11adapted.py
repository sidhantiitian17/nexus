import copy
import json
import os
import shutil
import subprocess
import time

# APISPEC-10 signed spec revocation list live proof (dry-run only).
# A signed+pinned+unexpired spec must refuse before any step when a
# fresh, pinned-key-signed revocation list names its specSha256 or
# its signer. Tampered/expired/future/wrong-key lists fail closed;
# --allow-unsigned can never waive a revocation check.

SRC_BIN = os.environ.get(
    "NEXUS_BIN",
    os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus"),
)
WORK = "/tmp/apispec10-proof"
os.umask(0o022)
shutil.rmtree(WORK, ignore_errors=True)
os.makedirs(WORK, exist_ok=True)
os.chmod(WORK, 0o777)
PREFIX = []
BIN = SRC_BIN
if os.geteuid() == 0:
    BIN = "/tmp/nexus-apispec10"
    shutil.copy(SRC_BIN, BIN)
    os.chmod(BIN, 0o755)
    PREFIX = ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups"]
ENV = {**os.environ, "HOME": WORK, "NEXUS_HOME": f"{WORK}/nexus-home"}
checks = {}


def check(name, cond, detail=""):
    checks[name] = bool(cond)
    print(("PASS" if cond else "FAIL"), name, detail)
    return cond


def run(args):
    return subprocess.run(
        PREFIX + [BIN] + args, capture_output=True, text=True,
        timeout=60, env=ENV, cwd=WORK,
    )


def run_json(args):
    p = run(args)
    for stream in (p.stdout, p.stderr):
        try:
            return p, json.loads(stream.strip().splitlines()[-1])
        except Exception:
            continue
    return p, {}


def write_json(name, obj):
    path = f"{WORK}/{name}.json"
    with open(path, "w") as f:
        json.dump(obj, f)
    os.chmod(path, 0o666)
    return path


INPUT = {
    "name": "search",
    "url": "https://example.com/search",
    "discover": {
        "url": "https://example.com/search",
        "elements": [
            {"ref": "e1", "id": "query-input", "tag": "input", "type": "text", "disabled": False},
            {"ref": "e3", "id": "result-value", "tag": "div", "type": None, "disabled": False},
        ],
    },
    "flow": [
        {"id": "r1", "op": "navigate", "url": "https://example.com/search?q={{query}}"},
        {"id": "r2", "op": "fill", "target": "e1", "value": "{{query}}"},
        {"id": "r4", "op": "extract", "target": "#result-value", "mode": "text"},
    ],
}
write_json("input", INPUT)
GOOD = json.dumps({"query": "alpha-42"})

key_path = f"{WORK}/sign.key"
p, out = run_json(["api-spec", "--gen-sign-key", key_path])
pubkey = out.get("result", {}).get("signerPubkey", "")
check("gen_sign_key_ok", p.returncode == 0 and len(pubkey) == 64)

p, out = run_json([
    "api-spec", f"{WORK}/input.json", "--emit-replay", f"{WORK}/replay.jsonl",
    "--library", "--sign-key", key_path,
])
spec = out.get("result", {})
spec_path = write_json("spec-library", spec)
check("library_spec_compiled", p.returncode == 0 and spec.get("specSha256"))
replay_file = f"{WORK}/replay.jsonl"


def replay(extra=(), pin=pubkey):
    args = ["replay", replay_file, "--dry-run", "--spec", spec_path]
    if pin is not None:
        args += ["--spec-pubkey", pin]
    args += list(extra) + ["--params", GOOD]
    return run_json(args)


def refused(name, p, out, needle=None):
    err = out.get("error", {})
    ok = (
        p.returncode == 1 and out.get("ok") is False
        and err.get("code") == "APISPEC_INVALID"
        and err.get("details", {}).get("stepsExecuted") == 0
    )
    if needle:
        ok = ok and needle in err.get("message", "")
    return check(name, ok, f"rc={p.returncode} msg={err.get('message','')[:180]}")


def make_revocations(name, revoked_specs, revoked_signers, ttl=3600, key=key_path):
    inp = write_json(f"revoke-input-{name}", {
        "revokedSpecSha256": revoked_specs,
        "revokedSignerPubkeys": revoked_signers,
        "ttlSecs": ttl,
    })
    p, out = run_json(["api-spec", "--make-revocations", inp, "--sign-key", key])
    return p, out


# APISPEC-11 adaptation: valid library spec bina revocation list
# ab refuse hai (pehle baseline pass tha); valid empty signed list
# ke saath pass neeche empty_revocations_pass_evidence mein hai.
p, out = replay()
refused("library_no_revocations_refuse_apispec11", p, out, "--spec-revocations")

# Empty revocation list: passes, evidence revocationsChecked.
p, out = make_revocations("empty", [], [])
empty_list = out.get("result", {})
check(
    "make_empty_revocations_signed",
    p.returncode == 0 and empty_list.get("signerPubkey") == pubkey
    and len(empty_list.get("signature", "")) == 128
    and empty_list.get("expiresAtUnix", 0) > int(time.time()),
    f"rc={p.returncode} out={str(out)[:200]}",
)
empty_path = write_json("revocations-empty", empty_list)
p, out = replay(extra=("--spec-revocations", empty_path))
res = out.get("result", {})
check(
    "empty_revocations_pass_evidence",
    p.returncode == 0 and res.get("revocationsChecked") is True
    and res.get("revocationExpiresAtUnix") == empty_list.get("expiresAtUnix"),
    f"rc={p.returncode} res={res}",
)
p, out = replay(extra=("--spec-revocations", empty_path, "--compact"))
check("empty_revocations_compact_evidence",
      p.returncode == 0 and out.get("result", {}).get("revocationsChecked") is True)
p, out = replay(extra=("--spec-revocations", empty_path, "--terse"))
check("empty_revocations_terse_rv",
      p.returncode == 0 and out.get("r", {}).get("rv") == 1, f"out={out}")

# Revoked by spec hash: refuse, 0 steps. Allow-unsigned cannot waive
# (library spec already refuses it; message must not pass either way).
p, out = make_revocations("spec", [spec["specSha256"]], [])
revoked_path = write_json("revocations-spec", out.get("result", {}))
check("make_spec_revocations_ok", p.returncode == 0)
p, out = replay(extra=("--spec-revocations", revoked_path))
refused("revoked_spec_hash_refuse", p, out, "revoked")
p, out = replay(extra=("--spec-revocations", revoked_path, "--allow-unsigned"))
check("revoked_spec_allow_unsigned_still_refuse",
      p.returncode == 1 and out.get("ok") is False, f"rc={p.returncode}")

# Revoked by signer (key compromise cut-off before expiry).
p, out = make_revocations("signer", [], [pubkey])
signer_path = write_json("revocations-signer", out.get("result", {}))
p, out = replay(extra=("--spec-revocations", signer_path))
refused("revoked_signer_refuse", p, out, "revoked")

# Tampered list (entry removed, signature stale): fail closed, never
# silently treated as empty.
tampered = copy.deepcopy(out.get("result", {})) if False else None
p, out = make_revocations("spec2", [spec["specSha256"]], [])
tampered = copy.deepcopy(out.get("result", {}))
tampered["revokedSpecSha256"] = []
tampered_path = write_json("revocations-tampered", tampered)
p, out = replay(extra=("--spec-revocations", tampered_path))
refused("tampered_revocations_refuse", p, out, "revocation")

# Unknown field / malformed entry in list: fail closed.
bad = copy.deepcopy(empty_list)
bad["note"] = "trust me"
bad_path = write_json("revocations-unknown-field", bad)
p, out = replay(extra=("--spec-revocations", bad_path))
refused("unknown_field_revocations_refuse", p, out, "revocation")

# Wrong-key list: attacker key signs an empty list; pin mismatch refuse.
atk_key = f"{WORK}/atk.key"
p, out = run_json(["api-spec", "--gen-sign-key", atk_key])
atk_pub = out.get("result", {}).get("signerPubkey", "")
p, out = make_revocations("atk", [], [], key=atk_key)
atk_path = write_json("revocations-atk", out.get("result", {}))
check("attacker_list_signed_by_attacker",
      out.get("result", {}).get("signerPubkey") == atk_pub)
p, out = replay(extra=("--spec-revocations", atk_path))
refused("wrong_key_revocations_refuse", p, out, "revocation")

# Stale list: 1s ttl, wait past expiry -> refuse (freshness), so an
# old empty list cannot be replayed forever to hide a revocation.
p, out = make_revocations("stale", [], [], ttl=1)
stale_path = write_json("revocations-stale", out.get("result", {}))
time.sleep(2.2)
p, out = replay(extra=("--spec-revocations", stale_path))
refused("expired_revocations_refuse", p, out, "revocation")

# Revocations without pin: authenticity anchor missing -> refuse.
p, out = replay(extra=("--spec-revocations", empty_path), pin=None)
check("revocations_no_pin_refuse", p.returncode == 1 and out.get("ok") is False,
      f"rc={p.returncode}")

# Missing revocation file: fail closed, not ignored.
p, out = replay(extra=("--spec-revocations", f"{WORK}/nope.json"))
check("missing_revocations_file_refuse", p.returncode != 0 and out.get("ok") is not True,
      f"rc={p.returncode}")

# CLI strict: duplicate, outside replay, without --spec, typo.
for name, args in [
    ("revocations_duplicate_refuse",
     ["replay", replay_file, "--dry-run", "--spec", spec_path,
      "--spec-pubkey", pubkey, "--spec-revocations", empty_path,
      "--spec-revocations", empty_path]),
    ("revocations_outside_replay_refuse", ["--jsonl", "--spec-revocations", empty_path]),
    ("revocations_without_spec_refuse",
     ["replay", replay_file, "--dry-run", "--allow-unsigned",
      "--spec-revocations", empty_path]),
    ("revocations_typo_refuse",
     ["replay", replay_file, "--dry-run", "--spec", spec_path,
      "--spec-pubkey", pubkey, "--spec-revocation", empty_path]),
    ("make_revocations_no_sign_key_refuse",
     ["api-spec", "--make-revocations", f"{WORK}/revoke-input-empty.json"]),
    ("make_revocations_bad_entry_refuse", None),
]:
    if args is None:
        inp = write_json("revoke-input-bad", {
            "revokedSpecSha256": ["not-hex"], "revokedSignerPubkeys": [], "ttlSecs": 60,
        })
        args = ["api-spec", "--make-revocations", inp, "--sign-key", key_path]
    p, out = run_json(args)
    check(name, p.returncode != 0 and out.get("ok") is not True, f"rc={p.returncode}")

# Private key never in any output above is implicit; check list itself.
check("revocation_list_no_private_key",
      key_path not in json.dumps(empty_list) and "pkcs8" not in json.dumps(empty_list))

failed = [k for k, v in checks.items() if not v]
print(f"apispec10-proof: {len(checks)-len(failed)}/{len(checks)} PASS"
      if not failed else f"FAILURES {failed}")
raise SystemExit(1 if failed else 0)
