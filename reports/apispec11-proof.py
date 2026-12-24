import json
import os
import shutil
import subprocess
import time

# APISPEC-11: library-bound spec replay ke liye signed revocation
# list lazmi (fail-closed). Bina list library spec refuse execute se
# pehle; valid empty signed list ke saath pass; revoked refuse.
# Non-library spec unchanged: list optional, di toh enforce.
# --allow-unsigned library par pehle ki tarah refuse.

SRC_BIN = os.environ.get(
    "NEXUS_BIN",
    os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus"),
)
WORK = "/tmp/apispec11-proof"
os.umask(0o022)
shutil.rmtree(WORK, ignore_errors=True)
os.makedirs(WORK, exist_ok=True)
os.chmod(WORK, 0o777)
PREFIX = []
BIN = SRC_BIN
if os.geteuid() == 0:
    BIN = "/tmp/nexus-apispec11"
    shutil.copy(SRC_BIN, BIN)
    os.chmod(BIN, 0o755)
    PREFIX = ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups"]
ENV = {**os.environ, "HOME": WORK, "NEXUS_HOME": f"{WORK}/nexus-home"}
checks = {}
all_output = []


def check(name, cond, detail=""):
    checks[name] = bool(cond)
    print(("PASS" if cond else "FAIL"), name, detail)
    return cond


def run(args):
    p = subprocess.run(
        PREFIX + [BIN] + args, capture_output=True, text=True,
        timeout=60, env=ENV, cwd=WORK,
    )
    all_output.append(p.stdout + p.stderr)
    return p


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
    "api-spec", f"{WORK}/input.json", "--emit-replay", f"{WORK}/replay-library.jsonl",
    "--library", "--sign-key", key_path,
])
lib_spec = out.get("result", {})
lib_path = write_json("spec-library", lib_spec)
check("library_spec_compiled",
      p.returncode == 0 and lib_spec.get("libraryBound") is True
      and lib_spec.get("specSha256"))

p, out = run_json([
    "api-spec", f"{WORK}/input.json", "--emit-replay", f"{WORK}/replay.jsonl",
    "--sign-key", key_path, "--spec-ttl-secs", "3600",
])
spec = out.get("result", {})
spec_path = write_json("spec", spec)
check("nonlibrary_spec_compiled",
      p.returncode == 0 and spec.get("libraryBound") is not True
      and spec.get("specSha256"))


def replay(replay_file, spec_file, extra=(), pin=pubkey):
    args = ["replay", replay_file, "--dry-run", "--spec", spec_file]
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
    return check(name, ok, f"rc={p.returncode} msg={err.get('message','')[:200]}")


def make_revocations(name, revoked_specs, revoked_signers, ttl=3600):
    inp = write_json(f"revoke-input-{name}", {
        "revokedSpecSha256": revoked_specs,
        "revokedSignerPubkeys": revoked_signers,
        "ttlSecs": ttl,
    })
    return run_json(["api-spec", "--make-revocations", inp, "--sign-key", key_path])


# APISPEC-11 core: library spec bina revocation list refuse.
p, out = replay(f"{WORK}/replay-library.jsonl", lib_path)
refused("library_no_revocations_refuse", p, out, "--spec-revocations")

# Valid empty signed list: library pass + evidence.
p, out = make_revocations("empty", [], [])
empty_list = out.get("result", {})
check("make_empty_revocations_signed",
      p.returncode == 0 and empty_list.get("signerPubkey") == pubkey
      and len(empty_list.get("signature", "")) == 128
      and empty_list.get("expiresAtUnix", 0) > int(time.time()))
empty_path = write_json("revocations-empty", empty_list)
p, out = replay(f"{WORK}/replay-library.jsonl", lib_path,
                extra=("--spec-revocations", empty_path))
res = out.get("result", {})
check("library_empty_revocations_pass_evidence",
      p.returncode == 0 and res.get("libraryBound") is True
      and res.get("revocationsChecked") is True
      and res.get("revocationExpiresAtUnix") == empty_list.get("expiresAtUnix"),
      f"rc={p.returncode} res={res}")

# Library revoked: refuse.
p, out = make_revocations("lib-revoked", [lib_spec.get("specSha256", "")], [])
lib_revoked_path = write_json("revocations-lib-revoked", out.get("result", {}))
check("make_library_revoked_list_ok", p.returncode == 0)
p, out = replay(f"{WORK}/replay-library.jsonl", lib_path,
                extra=("--spec-revocations", lib_revoked_path))
refused("library_revoked_refuse", p, out, "revoked")

# --allow-unsigned library par waisa hi refuse (valid list ke saath bhi).
p, out = replay(f"{WORK}/replay-library.jsonl", lib_path,
                extra=("--spec-revocations", empty_path, "--allow-unsigned"))
refused("library_allow_unsigned_refuse", p, out, "library")

# Non-library unchanged: bina list pass, evidence absence.
p, out = replay(f"{WORK}/replay.jsonl", spec_path)
res = out.get("result", {})
check("nonlibrary_no_revocations_pass_unchanged",
      p.returncode == 0 and res.get("revocationsChecked") is not True,
      f"rc={p.returncode} res={res}")

# Non-library + empty list pass evidence.
p, out = replay(f"{WORK}/replay.jsonl", spec_path,
                extra=("--spec-revocations", empty_path))
check("nonlibrary_empty_revocations_pass_evidence",
      p.returncode == 0 and out.get("result", {}).get("revocationsChecked") is True,
      f"rc={p.returncode}")

# Non-library + revoked list refuse.
p, out = make_revocations("revoked", [spec.get("specSha256", "")], [])
revoked_path = write_json("revocations-revoked", out.get("result", {}))
p, out = replay(f"{WORK}/replay.jsonl", spec_path,
                extra=("--spec-revocations", revoked_path))
refused("nonlibrary_revoked_refuse", p, out, "revoked")

# Help text: --spec-revocations library-bound ke liye required.
p = run(["--help"])
help_text = p.stdout + p.stderr
idx = help_text.find("--spec-revocations")
window = help_text[idx:idx + 400] if idx >= 0 else ""
check("help_spec_revocations_library_required",
      idx >= 0 and "library" in window and "required" in window,
      f"window={window[:200]!r}")

# Private key output mein kahin nahi (value print nahi hota).
try:
    with open(key_path) as f:
        key_material = f.read().strip()
except Exception:
    key_material = ""
blob = "\n".join(all_output)
check("private_key_never_in_output",
      bool(key_material) and key_material not in blob and "pkcs8" not in blob)

failed = [k for k, v in checks.items() if not v]
print(f"apispec11-proof: {len(checks)-len(failed)}/{len(checks)} PASS"
      if not failed else f"FAILURES {failed} ({len(checks)-len(failed)}/{len(checks)})")
raise SystemExit(1 if failed else 0)
