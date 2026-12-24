import hashlib
import json
import os
import shutil
import subprocess
import time

# APISPEC-12: library-bound replay par revocation list freshness
# lazmi -- issuedAtUnix age <= 7 din (604800s); age > 7d stale
# refuse (age == 7d pass, unit test boundary), chahe list expiry
# future mein ho (TTL max 90d). Stale empty list replay karke baad
# ki revocation chhupana band. Non-library unchanged: stale list
# bhi purane rules se chalti hai (scope proof mein dikhaya hai).
# Evidence: revocationIssuedAtUnix + revocationExpiresAtUnix.
#
# Stale signed list craft: python `cryptography` available nahi,
# isliye pure-Python RFC 8032 Ed25519 signer (deterministic).
# Pehle CLI ki fresh list ko dobara sign karke signature exact
# match verify hota hai (signer_matches_cli), tabhi stale list
# banti hai. Private key kabhi print/log nahi hoti.

SRC_BIN = os.environ.get(
    "NEXUS_BIN",
    os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus"),
)
WORK = "/tmp/apispec12-proof"
os.umask(0o022)
shutil.rmtree(WORK, ignore_errors=True)
os.makedirs(WORK, exist_ok=True)
os.chmod(WORK, 0o777)
PREFIX = []
BIN = SRC_BIN
if os.geteuid() == 0:
    BIN = "/tmp/nexus-apispec12"
    shutil.copy(SRC_BIN, BIN)
    os.chmod(BIN, 0o755)
    PREFIX = ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups"]
ENV = {**os.environ, "HOME": WORK, "NEXUS_HOME": f"{WORK}/nexus-home"}
checks = {}
all_output = []
DAY = 24 * 60 * 60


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


# --- Pure-Python Ed25519 (RFC 8032 reference math) ---
_q = 2 ** 255 - 19
_l = 2 ** 252 + 27742317777372353535851937790883648493
_d = (-121665 * pow(121666, _q - 2, _q)) % _q
_I = pow(2, (_q - 1) // 4, _q)


def _xrecover(y):
    xx = (y * y - 1) * pow(_d * y * y + 1, _q - 2, _q)
    x = pow(xx, (_q + 3) // 8, _q)
    if (x * x - xx) % _q != 0:
        x = (x * _I) % _q
    if x % 2 != 0:
        x = _q - x
    return x


_By = (4 * pow(5, _q - 2, _q)) % _q
_B = (_xrecover(_By), _By)


def _edwards(P, Q):
    x1, y1 = P
    x2, y2 = Q
    denom = pow(1 + _d * x1 * x2 * y1 * y2, _q - 2, _q)
    x3 = (x1 * y2 + x2 * y1) * denom % _q
    denom = pow(1 - _d * x1 * x2 * y1 * y2, _q - 2, _q)
    y3 = (y1 * y2 + x1 * x2) * denom % _q
    return x3, y3


def _scalarmult(P, e):
    if e == 0:
        return 0, 1
    Q = _scalarmult(P, e // 2)
    Q = _edwards(Q, Q)
    if e & 1:
        Q = _edwards(Q, P)
    return Q


def _encode_point(P):
    x, y = P
    bits = [(y >> i) & 1 for i in range(255)] + [x & 1]
    return bytes(
        sum(bits[i * 8 + j] << j for j in range(8)) for i in range(32)
    )


def _hint(m):
    h = hashlib.sha512(m).digest()
    return sum(2 ** i * ((h[i // 8] >> (i % 8)) & 1) for i in range(512))


def ed25519_sign(seed, msg):
    h = hashlib.sha512(seed).digest()
    a = 2 ** 254 + sum(2 ** i * ((h[i // 8] >> (i % 8)) & 1)
                       for i in range(3, 254))
    pub = _encode_point(_scalarmult(_B, a))
    r = _hint(h[32:64] + msg)
    R = _scalarmult(_B, r)
    S = (r + _hint(_encode_point(R) + pub + msg) * a) % _l
    sig = _encode_point(R) + S.to_bytes(32, "little")
    return pub, sig


def canonical(obj):
    return json.dumps(obj, sort_keys=True, separators=(",", ":"))


def sign_revocation_list(seed, pubkey_hex, issued, expires, specs, signers):
    body = {
        "version": 1,
        "signerPubkey": pubkey_hex,
        "issuedAtUnix": issued,
        "expiresAtUnix": expires,
        "revokedSpecSha256": sorted(specs),
        "revokedSignerPubkeys": sorted(signers),
    }
    material = "nexus-apispec-revocations-v1\n" + hashlib.sha256(
        canonical(body).encode()
    ).hexdigest()
    _, sig = ed25519_sign(seed, material.encode())
    return {**body, "signature": sig.hex()}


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

# Seed ring PKCS8 (83B: header 16B + seed 32B + appended pubkey);
# value kabhi print nahi. Signer match check extraction ko prove
# karta hai -- galat offset par signature CLI se match nahi karega.
with open(key_path) as f:
    pkcs8_hex = f.read().strip()
seed = bytes.fromhex(pkcs8_hex)[16:48]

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


def make_revocations(name, revoked_specs, revoked_signers, ttl=86400):
    inp = write_json(f"revoke-input-{name}", {
        "revokedSpecSha256": revoked_specs,
        "revokedSignerPubkeys": revoked_signers,
        "ttlSecs": ttl,
    })
    return run_json(["api-spec", "--make-revocations", inp, "--sign-key", key_path])


# Fresh empty list CLI se; pure-python signer usi ko re-sign karke
# exact signature match kare tabhi stale craft bharosemand hai.
p, out = make_revocations("empty", [], [])
fresh_list = out.get("result", {})
fresh_path = write_json("revocations-fresh", fresh_list)
check("make_fresh_revocations_signed",
      p.returncode == 0 and fresh_list.get("signerPubkey") == pubkey
      and len(fresh_list.get("signature", "")) == 128)
resigned = sign_revocation_list(
    seed, pubkey, fresh_list.get("issuedAtUnix", 0),
    fresh_list.get("expiresAtUnix", 0), [], [])
check("pure_python_signer_matches_cli",
      resigned["signature"] == fresh_list.get("signature"))

now = int(time.time())
# Stale: 8 din purani, expiry issued+90d (future, lifetime max).
stale_issued = now - 8 * DAY
stale_list = sign_revocation_list(
    seed, pubkey, stale_issued, stale_issued + 90 * DAY, [], [])
stale_path = write_json("revocations-stale", stale_list)
# Boundary ke paas: age 7d - 1h (pass hona chahiye; exact ==7d
# unit test mein injected clock se).
near_issued = now - 7 * DAY + 3600
near_path = write_json("revocations-near-boundary", sign_revocation_list(
    seed, pubkey, near_issued, near_issued + 90 * DAY, [], []))
# Stale revoked list (library spec named).
stale_revoked_path = write_json("revocations-stale-revoked", sign_revocation_list(
    seed, pubkey, stale_issued, stale_issued + 90 * DAY,
    [lib_spec.get("specSha256", "")], []))
# Stale list non-library spec ko revoke karti hui.
stale_revoked_nonlib_path = write_json(
    "revocations-stale-revoked-nonlib", sign_revocation_list(
        seed, pubkey, stale_issued, stale_issued + 90 * DAY,
        [spec.get("specSha256", "")], []))

# Library + fresh: pass + issued/expires evidence.
p, out = replay(f"{WORK}/replay-library.jsonl", lib_path,
                extra=("--spec-revocations", fresh_path))
res = out.get("result", {})
check("library_fresh_pass_evidence",
      p.returncode == 0 and res.get("revocationsChecked") is True
      and res.get("revocationIssuedAtUnix") == fresh_list.get("issuedAtUnix")
      and res.get("revocationExpiresAtUnix") == fresh_list.get("expiresAtUnix"),
      f"rc={p.returncode} res={res}")

# APISPEC-12 core: library + stale (8d, expiry future) refuse.
p, out = replay(f"{WORK}/replay-library.jsonl", lib_path,
                extra=("--spec-revocations", stale_path))
refused("library_stale_refuse", p, out, "stale")

# Library + near-boundary (age < 7d): pass.
p, out = replay(f"{WORK}/replay-library.jsonl", lib_path,
                extra=("--spec-revocations", near_path))
res = out.get("result", {})
check("library_near_boundary_pass",
      p.returncode == 0 and res.get("revocationIssuedAtUnix") == near_issued,
      f"rc={p.returncode} res={res}")

# Library + stale revoked: refuse (stale ya revoked, dono fail-closed).
p, out = replay(f"{WORK}/replay-library.jsonl", lib_path,
                extra=("--spec-revocations", stale_revoked_path))
refused("library_stale_revoked_refuse", p, out)

# Library bina list: APISPEC-11 refuse waisa hi.
p, out = replay(f"{WORK}/replay-library.jsonl", lib_path)
refused("library_no_revocations_refuse", p, out, "--spec-revocations")

# Library + fresh revoked: refuse.
p, out = make_revocations("lib-revoked", [lib_spec.get("specSha256", "")], [])
lib_revoked_path = write_json("revocations-lib-revoked", out.get("result", {}))
p, out = replay(f"{WORK}/replay-library.jsonl", lib_path,
                extra=("--spec-revocations", lib_revoked_path))
refused("library_fresh_revoked_refuse", p, out, "revoked")

# Non-library scope: stale empty list pass (purane rules), evidence.
p, out = replay(f"{WORK}/replay.jsonl", spec_path,
                extra=("--spec-revocations", stale_path))
res = out.get("result", {})
check("nonlibrary_stale_pass_unchanged",
      p.returncode == 0 and res.get("revocationsChecked") is True
      and res.get("revocationIssuedAtUnix") == stale_issued,
      f"rc={p.returncode} res={res}")

# Non-library + stale revoked: revoked enforce hota hai.
p, out = replay(f"{WORK}/replay.jsonl", spec_path,
                extra=("--spec-revocations", stale_revoked_nonlib_path))
refused("nonlibrary_stale_revoked_refuse", p, out, "revoked")

# Non-library bina list pass unchanged.
p, out = replay(f"{WORK}/replay.jsonl", spec_path)
check("nonlibrary_no_revocations_pass_unchanged",
      p.returncode == 0
      and out.get("result", {}).get("revocationsChecked") is not True,
      f"rc={p.returncode}")

# Help: freshness/7 din saaf ho.
p = run(["--help"])
help_text = p.stdout + p.stderr
idx = help_text.find("--spec-revocations")
window = help_text[idx:idx + 600] if idx >= 0 else ""
check("help_spec_revocations_fresh_7d",
      idx >= 0 and "library" in window and "required" in window
      and "fresh" in window and "7 din" in window and "stale" in window,
      f"window={window[:250]!r}")

blob = "\n".join(all_output)
check("private_key_never_in_output",
      bool(pkcs8_hex) and pkcs8_hex not in blob
      and seed.hex() not in blob and "pkcs8" not in blob)

failed = [k for k, v in checks.items() if not v]
print(f"apispec12-proof: {len(checks)-len(failed)}/{len(checks)} PASS"
      if not failed else f"FAILURES {failed} ({len(checks)-len(failed)}/{len(checks)})")
raise SystemExit(1 if failed else 0)
