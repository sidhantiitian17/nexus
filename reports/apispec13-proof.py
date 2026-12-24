import copy
import hashlib
import json
import os
import shutil
import subprocess
import time

# APISPEC-13: library-bound spec ki expiry lifetime unbounded thi --
# --library default 30 din sirf tab lagta tha jab --spec-ttl-secs
# absent ho, isliye --library --spec-ttl-secs 3153600000 (100 saal)
# signed library spec bana deta tha aur replay fresh revocation
# list ke saath century tak pass hota tha. Fix: library-bound spec
# par remaining lifetime cap 90 din (7776000s) -- compile par
# --library + ttl > 90d refuse, verify par expiresAtUnix-now > 90d
# refuse (exactly 90d pass, unit test boundary). Non-library
# unchanged: far-future expiry wahan explicit local choice hai.
#
# Hand-crafted signed far-future spec: pure-Python RFC 8032
# Ed25519 signer (apispec12 pattern); pehle CLI fresh revocation
# list re-sign karke signature exact match verify hota hai.
# Private key kabhi print/log nahi hoti.

SRC_BIN = os.environ.get(
    "NEXUS_BIN",
    os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus"),
)
WORK = "/tmp/apispec13-proof"
os.umask(0o022)
shutil.rmtree(WORK, ignore_errors=True)
os.makedirs(WORK, exist_ok=True)
os.chmod(WORK, 0o777)
PREFIX = []
BIN = SRC_BIN
if os.geteuid() == 0:
    BIN = "/tmp/nexus-apispec13"
    shutil.copy(SRC_BIN, BIN)
    os.chmod(BIN, 0o755)
    PREFIX = ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups"]
ENV = {**os.environ, "HOME": WORK, "NEXUS_HOME": f"{WORK}/nexus-home"}
checks = {}
all_output = []
DAY = 24 * 60 * 60
CAP = 90 * DAY
CENTURY = 3153600000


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
    return json.dumps(obj, sort_keys=True, separators=(",", ":"),
                      ensure_ascii=False)


def spec_hash(spec):
    body = {k: v for k, v in spec.items()
            if k not in ("replaySha256", "specSha256",
                         "signerPubkey", "signature")}
    return hashlib.sha256(canonical(body).encode()).hexdigest()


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

with open(key_path) as f:
    pkcs8_hex = f.read().strip()
seed = bytes.fromhex(pkcs8_hex)[16:48]


def compile_spec(name, extra):
    return run_json([
        "api-spec", f"{WORK}/input.json",
        "--emit-replay", f"{WORK}/replay-{name}.jsonl",
        "--sign-key", key_path, *extra,
    ])


def replay(replay_file, spec_file, extra=()):
    args = ["replay", replay_file, "--dry-run", "--spec", spec_file,
            "--spec-pubkey", pubkey, *extra, "--params", GOOD]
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


# Fresh empty revocation list + signer match (craft bharosa).
rev_in = write_json("revoke-input-empty", {
    "revokedSpecSha256": [], "revokedSignerPubkeys": [], "ttlSecs": 86400,
})
p, out = run_json(["api-spec", "--make-revocations", rev_in,
                   "--sign-key", key_path])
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

# APISPEC-13 core compile: library + 100y ttl refuse.
p, out = compile_spec("lib-century", ["--library",
                                      "--spec-ttl-secs", str(CENTURY)])
century_spec = out.get("result", {})
err_msg = out.get("error", {}).get("message", "")
check("library_century_ttl_compile_refuse",
      p.returncode != 0 and out.get("ok") is False
      and "90" in err_msg,
      f"rc={p.returncode} msg={err_msg[:200]}")
# Agar compile pass ho gaya (RED gap), toh replay bhi refuse hona
# chahiye; compile refuse par replay karne ko spec hi nahi.
if century_spec.get("specSha256"):
    cpath = write_json("spec-lib-century", century_spec)
    p, out = replay(f"{WORK}/replay-lib-century.jsonl", cpath,
                    extra=("--spec-revocations", fresh_path))
    refused("library_century_replay_refuse", p, out, "90")
else:
    check("library_century_replay_refuse", True,
          "compile_refused_no_spec_to_replay")

# Library + exactly 90d ttl: compile + replay pass.
before = int(time.time())
p, out = compile_spec("lib-90d", ["--library", "--spec-ttl-secs", str(CAP)])
after = int(time.time())
lib90 = out.get("result", {})
exp90 = lib90.get("expiresAtUnix")
check("library_90d_ttl_compile_ok",
      p.returncode == 0 and lib90.get("libraryBound") is True
      and isinstance(exp90, int) and before + CAP <= exp90 <= after + CAP,
      f"rc={p.returncode} expires={exp90}")
lib90_path = write_json("spec-lib-90d", lib90)
p, out = replay(f"{WORK}/replay-lib-90d.jsonl", lib90_path,
                extra=("--spec-revocations", fresh_path))
res = out.get("result", {})
check("library_90d_replay_fresh_list_pass",
      p.returncode == 0 and res.get("revocationsChecked") is True
      and res.get("specExpiresAtUnix") == exp90,
      f"rc={p.returncode} res={res}")

# Library + 90d+1s ttl: compile refuse.
p, out = compile_spec("lib-90d1s", ["--library",
                                    "--spec-ttl-secs", str(CAP + 1)])
err_msg = out.get("error", {}).get("message", "")
check("library_90d_plus_1s_compile_refuse",
      p.returncode != 0 and out.get("ok") is False and "90" in err_msg,
      f"rc={p.returncode} msg={err_msg[:200]}")

# Library default 30d unchanged: compile + replay pass.
before = int(time.time())
p, out = compile_spec("lib-default", ["--library"])
after = int(time.time())
lib_def = out.get("result", {})
exp_def = lib_def.get("expiresAtUnix")
check("library_default_30d_unchanged",
      p.returncode == 0 and isinstance(exp_def, int)
      and before + 30 * DAY <= exp_def <= after + 30 * DAY,
      f"rc={p.returncode} expires={exp_def}")
lib_def_path = write_json("spec-lib-default", lib_def)
p, out = replay(f"{WORK}/replay-lib-default.jsonl", lib_def_path,
                extra=("--spec-revocations", fresh_path))
check("library_default_replay_pass",
      p.returncode == 0
      and out.get("result", {}).get("revocationsChecked") is True,
      f"rc={p.returncode}")

# Hand-crafted signed far-future library spec: expiry badha kar
# hash recompute + asli key se re-sign, phir bhi verify refuse.
crafted = copy.deepcopy(lib_def)
crafted["expiresAtUnix"] = int(time.time()) + CENTURY
crafted["specSha256"] = spec_hash(crafted)
material = (f"nexus-apispec-v1\n{crafted['specSha256']}\n"
            f"{crafted['replaySha256']}")
_, sig = ed25519_sign(seed, material.encode())
crafted["signerPubkey"] = pubkey
crafted["signature"] = sig.hex()
crafted_path = write_json("spec-lib-crafted-century", crafted)
p, out = replay(f"{WORK}/replay-lib-default.jsonl", crafted_path,
                extra=("--spec-revocations", fresh_path))
refused("handcrafted_signed_far_future_library_refuse", p, out, "90")

# Non-library scope: 100y ttl compile + replay pass unchanged.
p, out = compile_spec("nonlib-century",
                      ["--spec-ttl-secs", str(CENTURY)])
nonlib = out.get("result", {})
check("nonlibrary_century_ttl_compile_unchanged",
      p.returncode == 0 and nonlib.get("libraryBound") is not True
      and isinstance(nonlib.get("expiresAtUnix"), int),
      f"rc={p.returncode} expires={nonlib.get('expiresAtUnix')}")
nonlib_path = write_json("spec-nonlib-century", nonlib)
p, out = replay(f"{WORK}/replay-nonlib-century.jsonl", nonlib_path)
check("nonlibrary_far_future_replay_pass_unchanged",
      p.returncode == 0
      and out.get("result", {}).get("specExpiresAtUnix")
      == nonlib.get("expiresAtUnix"),
      f"rc={p.returncode}")

# Help: cap saaf ho (api-spec line ya revocations window).
p = run(["--help"])
help_text = p.stdout + p.stderr
check("help_library_90d_cap",
      "90 din" in help_text and "7776000" in help_text
      and "library" in help_text,
      f"has90={'90 din' in help_text} has7776000={'7776000' in help_text}")

blob = "\n".join(all_output)
check("private_key_never_in_output",
      bool(pkcs8_hex) and pkcs8_hex not in blob
      and seed.hex() not in blob and "pkcs8" not in blob)

failed = [k for k, v in checks.items() if not v]
print(f"apispec13-proof: {len(checks)-len(failed)}/{len(checks)} PASS"
      if not failed else f"FAILURES {failed} ({len(checks)-len(failed)}/{len(checks)})")
raise SystemExit(1 if failed else 0)
