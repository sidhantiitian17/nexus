#!/usr/bin/env python3
"""MODULE-01 live proof: declarative module packets + local library.

Exercises the real binary end to end in temp NEXUS_HOME /
NEXUS_LIBRARY_DIR dirs: example-ticket, validate, preview (hash +
permissions), install/list/inspect, verify unknown semantics
(status/outcome asserted; rc recorded, 0 or 1 accepted), disable /
enable / kill-switch, consent + preview-hash export gates, premium
export refusal, unknown-field and email/secret/phone canary refusals
(canary values never echoed, including in this proof's own output),
library list/search (compact) / install, tamper refusal, 0600/0700
permissions, remove, and strict-CLI refusals (unknown flag, duplicate
flag, missing consent -> rc 2, no side effect).

Binary: $NEXUS_BIN, else <tree>/native/target/release/nexus, else
<tree>/native/target/debug/nexus. Missing binary is a clear FAIL.
Prints exact PASS/FAIL count; exits non-zero on any failure.
"""
import copy
import json
import os
import stat
import subprocess
import sys
import tempfile

TREE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def find_binary():
    env_bin = os.environ.get("NEXUS_BIN")
    if env_bin:
        return env_bin
    for rel in ("native/target/release/nexus", "native/target/debug/nexus"):
        cand = os.path.join(TREE, rel)
        if os.path.isfile(cand) and os.access(cand, os.X_OK):
            return cand
    return os.path.join(TREE, "native/target/release/nexus")


BIN = find_binary()
checks = []


def check(name, cond, detail=""):
    checks.append((name, bool(cond)))
    print(("PASS " if cond else "FAIL ") + name + (f" {detail}" if detail else ""))


def summary():
    passed = sum(1 for _, ok in checks if ok)
    print(f"module-proof: {passed}/{len(checks)} PASS")
    failed = [name for name, ok in checks if not ok]
    if failed:
        print("failed: " + ", ".join(failed))
    return 0 if passed == len(checks) and checks else 1


if not (os.path.isfile(BIN) and os.access(BIN, os.X_OK)):
    check("binary exists", False,
          f"missing/not executable: {BIN} (set NEXUS_BIN or build native/)")
    sys.exit(summary())

work = tempfile.mkdtemp(prefix="module-proof-")
home = os.path.join(work, "nexus-home")
library = os.path.join(work, "library")
os.makedirs(library)
ENV = {**os.environ, "HOME": work, "NEXUS_HOME": home,
       "NEXUS_LIBRARY_DIR": library}
print(f"binary={BIN} work={work}")

protocol_violations = []


def cli(*args):
    """Run one CLI call. Returns (rc, parsed_json, raw_stdout+stderr)."""
    p = subprocess.run([BIN, *args], capture_output=True, text=True,
                       env=ENV, timeout=30)
    raw = (p.stdout or "") + (p.stderr or "")
    lines = [ln for ln in (p.stdout or "").strip().splitlines() if ln.strip()]
    parsed = {}
    if lines:
        try:
            parsed = json.loads(lines[-1])
        except Exception:
            parsed = {"raw": p.stdout[:200]}
    elif (p.stderr or "").strip():
        try:
            parsed = json.loads(p.stderr.strip().splitlines()[-1])
        except Exception:
            parsed = {"raw": p.stderr[:200]}
    # Success contract: exactly one JSON line, op module-*/library-*,
    # modelCalls 0. Record violations; asserted as its own check later.
    if isinstance(parsed, dict) and parsed.get("ok") is True:
        if len(lines) != 1:
            protocol_violations.append(f"{args[:2]} stdout_lines={len(lines)}")
        if parsed.get("modelCalls") != 0:
            protocol_violations.append(f"{args[:2]} modelCalls={parsed.get('modelCalls')}")
        op = parsed.get("op")
        if not (isinstance(op, str)
                and (op.startswith("module-") or op.startswith("library-"))):
            protocol_violations.append(f"{args[:2]} op={op!r}")
    return p.returncode, parsed, raw


def result_of(resp):
    return resp.get("result") if isinstance(resp, dict) else None


def find_dict(obj, *keys):
    """First dict (depth-first) containing all keys."""
    if isinstance(obj, dict):
        if all(k in obj for k in keys):
            return obj
        for v in obj.values():
            hit = find_dict(v, *keys)
            if hit is not None:
                return hit
    elif isinstance(obj, list):
        for v in obj:
            hit = find_dict(v, *keys)
            if hit is not None:
                return hit
    return None


def entries_of(resp):
    """Installed/library entries from a result of unknown wrapping."""
    res = result_of(resp)
    if isinstance(res, list):
        return [e for e in res if isinstance(e, dict)]
    if isinstance(res, dict):
        for key in ("modules", "entries", "library", "results", "items"):
            if isinstance(res.get(key), list):
                return [e for e in res[key] if isinstance(e, dict)]
        for v in res.values():
            if isinstance(v, list) and v and all(
                    isinstance(e, dict) and "id" in e for e in v):
                return v
        if "id" in res:
            return [res]
    return []


def entry_for(resp, module_id):
    for e in entries_of(resp):
        if e.get("id") == module_id:
            return e
    hit = find_dict(result_of(resp), "id", "enabled")
    return hit if hit and hit.get("id") == module_id else None


def sha_of(resp):
    hit = find_dict(result_of(resp), "sha256")
    if hit:
        return hit.get("sha256")
    hit = find_dict(result_of(resp), "preview_hash")
    return hit.get("preview_hash") if hit else None


def verification_of(resp):
    return find_dict(result_of(resp), "status", "outcome") or {}


def write_packet(name, packet):
    path = os.path.join(work, name)
    with open(path, "w") as f:
        json.dump(packet, f, indent=2, sort_keys=True)
    return path


def mode_of(path):
    return stat.S_IMODE(os.stat(path).st_mode) if os.path.exists(path) else None


ID = "india-timed-ticket"

# --- 1. example-ticket -----------------------------------------------------
example = os.path.join(work, "example.json")
rc, r, _ = cli("module", "example-ticket", "--out", example)
check("example-ticket rc0 ok", rc == 0 and r.get("ok") is True,
      f"rc={rc} {json.dumps(r)[:140]}")
packet = {}
if os.path.exists(example):
    with open(example) as f:
        packet = json.load(f)
check("example packet identity/tier/visibility",
      packet.get("id") == ID and packet.get("schema_version") == 1
      and packet.get("tier") == "free_contribution"
      and packet.get("visibility") == "shareable"
      and packet.get("category") == "travel_ticket",
      f"id={packet.get('id')} tier={packet.get('tier')} vis={packet.get('visibility')}")
check("example success is external_result_unknown/unknown",
      packet.get("success") == {"condition": "external_result_unknown",
                                 "outcome": "unknown"}
      and any(s.get("op") == "submit_within_permission"
              for s in packet.get("steps", [])),
      json.dumps(packet.get("success")))

# --- 2. validate + preview --------------------------------------------------
rc, r, _ = cli("module", "validate", example)
check("validate example rc0 ok", rc == 0 and r.get("ok") is True,
      f"rc={rc} {json.dumps(r)[:140]}")

rc, r, _ = cli("module", "preview", example)
preview = find_dict(result_of(r), "preview_hash", "permissions") or {}
preview_hash = preview.get("preview_hash") or ""
check("preview rc0 with 64-hex preview_hash",
      rc == 0 and r.get("ok") is True and len(preview_hash) == 64
      and all(c in "0123456789abcdef" for c in preview_hash),
      f"rc={rc} hash={preview_hash[:16]}...")
perms = preview.get("permissions") or {}
check("preview permissions exact origin/actions/budget",
      perms.get("origins") == ["https://www.irctc.co.in"]
      and "pay_within_cap" in (perms.get("actions") or [])
      and "submit" in (perms.get("actions") or [])
      and (perms.get("budget") or {}).get("currency") == "INR"
      and (perms.get("budget") or {}).get("max_minor") == 500000,
      json.dumps(perms)[:180])
check("preview carries inputs/steps/warnings",
      len(preview.get("inputs") or []) == 8
      and len(preview.get("steps") or []) == 8
      and any(step.get("op") == "stop_for_user" and step.get("reason") == "captcha" for step in (preview.get("steps") or []))
      and isinstance(preview.get("warnings"), list)
      and len(preview.get("warnings") or []) >= 1,
      f"warnings={len(preview.get('warnings') or [])}")
rc, r, _ = cli("module", "preview", example)
preview2 = find_dict(result_of(r), "preview_hash") or {}
check("preview hash stable across runs",
      rc == 0 and preview2.get("preview_hash") == preview_hash)

# --- 3. install / list / inspect --------------------------------------------
rc, r, _ = cli("module", "install", example)
installed = entry_for(r, ID) or {}
check("install rc0 enabled, sha == preview_hash",
      rc == 0 and r.get("ok") is True and installed.get("enabled") is True
      and sha_of(r) == preview_hash,
      f"rc={rc} {json.dumps(r)[:160]}")

rc, r, _ = cli("module", "list")
listed = entry_for(r, ID) or {}
check("list contains installed enabled module",
      rc == 0 and listed.get("enabled") is True
      and listed.get("version") == packet.get("version"),
      f"rc={rc} entries={[e.get('id') for e in entries_of(r)]}")

rc, r, _ = cli("module", "inspect", ID)
inspected = entry_for(r, ID) or {}
check("inspect matches id/version/sha/enabled",
      rc == 0 and inspected.get("version") == packet.get("version")
      and sha_of(r) == preview_hash and inspected.get("enabled") is True,
      f"rc={rc} {json.dumps(r)[:160]}")

# --- 4. verify: submit outcome is unknown, never success --------------------
# Status/outcome are the contract; rc for unknown may be 0 or 1
# (coordinator's call) -- record it, accept either.
rc, r, _ = cli("module", "verify", ID)
ver = verification_of(r)
check("verify by id: status unknown / stopped_for_user (human CAPTCHA handoff)",
      ver.get("status") == "unknown"
      and ver.get("outcome") == "stopped_for_user" and rc in (0, 1),
      f"rc={rc} status={ver.get('status')} outcome={ver.get('outcome')}")

rc, r, _ = cli("module", "verify", "--file", example)
ver = verification_of(r)
check("verify --file: status unknown / stopped_for_user (human CAPTCHA handoff)",
      ver.get("status") == "unknown"
      and ver.get("outcome") == "stopped_for_user" and rc in (0, 1),
      f"rc={rc} status={ver.get('status')} outcome={ver.get('outcome')}")

expired = copy.deepcopy(packet)
expired["id"] = "expired-ticket"
expired["permissions"]["expires_at_unix"] = 1000000000  # 2001, schema-valid
expired_path = write_packet("expired.json", expired)
rc, r, _ = cli("module", "verify", "--file", expired_path)
ver = verification_of(r)
check("verify expired envelope: status failure / expired",
      ver.get("status") == "failure" and ver.get("outcome") == "expired"
      and rc in (0, 1),
      f"rc={rc} status={ver.get('status')} outcome={ver.get('outcome')}")

# --- 5. disable / enable / kill-switch ---------------------------------------
rc, r, _ = cli("module", "disable", ID)
check("disable rc0 ok", rc == 0 and r.get("ok") is True, f"rc={rc}")
rc, r, _ = cli("module", "inspect", ID)
check("inspect after disable: enabled false",
      (entry_for(r, ID) or {}).get("enabled") is False)

rc, r, _ = cli("module", "enable", ID)
check("enable rc0 ok", rc == 0 and r.get("ok") is True, f"rc={rc}")
rc, r, _ = cli("module", "inspect", ID)
check("inspect after enable: enabled true",
      (entry_for(r, ID) or {}).get("enabled") is True)

rc, r, _ = cli("module", "kill-switch")
kill_ok = rc == 0 and r.get("ok") is True
rc2, r2, _ = cli("module", "inspect", ID)
check("kill-switch disables installed module",
      kill_ok and (entry_for(r2, ID) or {}).get("enabled") is False,
      f"rc={rc} {json.dumps(r)[:140]}")
cli("module", "enable", ID)  # restore for export path

# --- 6. export gates ----------------------------------------------------------
exported = os.path.join(work, "exported.json")
rc, r, _ = cli("module", "export", ID, "--out", exported,
               "--consent", "--preview-hash", preview_hash)
exported_packet = {}
if os.path.exists(exported):
    with open(exported) as f:
        exported_packet = json.load(f)
check("export with consent + exact preview hash succeeds",
      rc == 0 and r.get("ok") is True
      and exported_packet.get("id") == ID
      and exported_packet.get("tier") == "free_contribution",
      f"rc={rc} {json.dumps(r)[:140]}")
rc, r, _ = cli("module", "preview", exported)
check("exported packet preview hash == original",
      rc == 0 and (find_dict(result_of(r), "preview_hash") or {})
      .get("preview_hash") == preview_hash)

wrong_out = os.path.join(work, "export-wrong-hash.json")
rc, r, _ = cli("module", "export", ID, "--out", wrong_out,
               "--consent", "--preview-hash", "0" * 64)
check("export wrong preview hash refused, no file",
      rc != 0 and r.get("ok") is False and not os.path.exists(wrong_out),
      f"rc={rc}")

noconsent_out = os.path.join(work, "export-no-consent.json")
rc, r, _ = cli("module", "export", ID, "--out", noconsent_out,
               "--preview-hash", preview_hash)
check("export missing consent rc2, no file",
      rc == 2 and r.get("ok") is False and not os.path.exists(noconsent_out),
      f"rc={rc}")

# Premium/private packet: installs fine, export always refused.
premium = copy.deepcopy(packet)
premium["id"] = "premium-ticket-private"
premium["tier"] = "premium_private"
premium["visibility"] = "private"
premium_path = write_packet("premium.json", premium)
rc, r, _ = cli("module", "install", premium_path)
check("premium packet installs (private, local)",
      rc == 0 and r.get("ok") is True, f"rc={rc} {json.dumps(r)[:140]}")
rc, r, _ = cli("module", "preview", premium_path)
premium_hash = (find_dict(result_of(r), "preview_hash") or {}).get("preview_hash", "")
premium_out = os.path.join(work, "export-premium.json")
rc, r, _ = cli("module", "export", "premium-ticket-private",
               "--out", premium_out, "--consent",
               "--preview-hash", premium_hash)
check("premium export refused even with consent + hash, no file",
      rc != 0 and r.get("ok") is False and not os.path.exists(premium_out),
      f"rc={rc}")

# --- 7. schema strictness + canary refusals (never echoed) -------------------
unknown_field = copy.deepcopy(packet)
unknown_field["free_text"] = "anything"
rc, r, _ = cli("module", "validate", write_packet("unknown-field.json", unknown_field))
check("unknown top-level field refused (validate rc != 0)",
      rc != 0 and r.get("ok") is False, f"rc={rc}")

nested_unknown = copy.deepcopy(packet)
nested_unknown["steps"][0]["note"] = "x"
rc, r, _ = cli("module", "validate", write_packet("nested-unknown.json", nested_unknown))
check("unknown nested step field refused",
      rc != 0 and r.get("ok") is False, f"rc={rc}")

# Canary values are built at runtime and never printed by this proof;
# the check is that the CLI refuses and does not echo them either.
canary_cases = [
    ("email canary refused, not echoed", "user" + "@" + "example.com"),
    ("secret canary refused, not echoed", "sk" + "-live-abcdef123456"),
    ("phone canary refused, not echoed", "call-" + "98765" + "43210" + "-now"),
]
for i, (name, canary) in enumerate(canary_cases):
    bad = copy.deepcopy(packet)
    bad["id"] = canary
    rc, r, raw = cli("module", "validate", write_packet(f"canary-{i}.json", bad))
    check(name, rc != 0 and r.get("ok") is False and canary not in raw,
          f"rc={rc} echoed={canary in raw}")

# --- 8. storage permissions + tamper ------------------------------------------
version_dir = os.path.join(home, "modules", ID, str(packet.get("version")))
packet_file = os.path.join(version_dir, "packet.json")
state_file = os.path.join(version_dir, "state.json")
dirs_0700 = all(mode_of(d) == 0o700 for d in
                (home, os.path.join(home, "modules"),
                 os.path.join(home, "modules", ID), version_dir))
check("registry dirs 0700", dirs_0700,
      " ".join(f"{d}={oct(mode_of(d) or 0)}" for d in (home, version_dir)))
check("packet.json/state.json/exported 0600",
      mode_of(packet_file) == 0o600 and mode_of(state_file) == 0o600
      and mode_of(exported) == 0o600,
      f"packet={oct(mode_of(packet_file) or 0)} state={oct(mode_of(state_file) or 0)} "
      f"export={oct(mode_of(exported) or 0)}")

original_bytes = open(packet_file, "rb").read() if os.path.exists(packet_file) else b""
tampered = json.loads(original_bytes) if original_bytes else {}
if tampered:
    tampered["permissions"]["budget"]["max_minor"] += 1  # still schema-valid
    with open(packet_file, "w") as f:
        json.dump(tampered, f, indent=2, sort_keys=True)
rc, r, _ = cli("module", "inspect", ID)
check("tampered installed packet refused on inspect",
      bool(original_bytes) and rc != 0 and r.get("ok") is False, f"rc={rc}")
rc, r, _ = cli("module", "list")
check("tampered registry refused on list (fail-closed)",
      rc != 0 and r.get("ok") is False, f"rc={rc}")
if original_bytes:
    with open(packet_file, "wb") as f:
        f.write(original_bytes)
rc, r, _ = cli("module", "inspect", ID)
check("restored packet inspects clean again",
      rc == 0 and (entry_for(r, ID) or {}).get("id") == ID, f"rc={rc}")

# --- 9. local library ----------------------------------------------------------
lib_file = os.path.join(library, ID + ".json")
with open(exported, "rb") as src, open(lib_file, "wb") as dst:
    dst.write(src.read())

rc, r, _ = cli("library", "list")
lib_entry = entry_for(r, ID) or {}
check("library list contains exported packet",
      rc == 0 and lib_entry.get("id") == ID
      and lib_entry.get("sha256") == preview_hash,
      f"rc={rc} entries={[e.get('id') for e in entries_of(r)]}")

rc, r, _ = cli("library", "search", "ticket")
check("library search finds by id substring",
      rc == 0 and entry_for(r, ID) is not None, f"rc={rc}")
search_entries = entries_of(r)
compact_keys = {"id", "version", "category", "visibility", "tier",
                "sha256", "path"}
check("library search entries compact (no steps/permissions/inputs)",
      bool(search_entries)
      and all(set(e.keys()) <= compact_keys for e in search_entries)
      and all(len(json.dumps(e)) < 700 for e in search_entries),
      f"keys={sorted(set().union(*[set(e) for e in search_entries])) if search_entries else []}")
rc, r, _ = cli("library", "search", "no-such-module-zzz")
check("library search no match -> empty, rc0",
      rc == 0 and entries_of(r) == [], f"rc={rc}")

# --- 10. remove, then library install by id ------------------------------------
rc, r, _ = cli("module", "remove", ID)
check("remove rc0 ok", rc == 0 and r.get("ok") is True, f"rc={rc}")
rc, r, _ = cli("module", "inspect", ID)
check("inspect after remove refused", rc != 0 and r.get("ok") is False,
      f"rc={rc}")
rc, r, _ = cli("module", "list")
check("list after remove has no india-timed-ticket (premium remains)",
      rc == 0 and entry_for(r, ID) is None
      and entry_for(r, "premium-ticket-private") is not None,
      f"entries={[e.get('id') for e in entries_of(r)]}")

rc, r, _ = cli("library", "install", ID)
reinstalled = entry_for(r, ID) or {}
check("library install by id rc0 enabled",
      rc == 0 and r.get("ok") is True and reinstalled.get("enabled") is True
      and sha_of(r) == preview_hash,
      f"rc={rc} {json.dumps(r)[:160]}")

# --- 11. strict CLI: rc2, no side effects --------------------------------------
rc, r, _ = cli("module", "validate", example, "--bogus")
check("strict unknown flag rc2", rc == 2 and r.get("ok") is False, f"rc={rc}")
err = r.get("error") if isinstance(r, dict) else None
check("error envelope has code + message",
      isinstance(err, dict) and bool(err.get("code"))
      and bool(err.get("message")),
      json.dumps(err)[:140] if err else "no error object")

dup_a = os.path.join(work, "dup-a.json")
dup_b = os.path.join(work, "dup-b.json")
rc, r, _ = cli("module", "example-ticket", "--out", dup_a, "--out", dup_b)
check("strict duplicate --out rc2, neither file written",
      rc == 2 and r.get("ok") is False
      and not os.path.exists(dup_a) and not os.path.exists(dup_b),
      f"rc={rc}")

strict_packet = copy.deepcopy(packet)
strict_packet["id"] = "strict-no-install"
strict_path = write_packet("strict.json", strict_packet)
rc, r, _ = cli("module", "install", strict_path, "--bogus")
rc2, r2, _ = cli("module", "inspect", "strict-no-install")
check("strict unknown flag on install rc2, nothing installed",
      rc == 2 and r.get("ok") is False and rc2 != 0, f"rc={rc} inspect_rc={rc2}")

rc, r, _ = cli("module", "inspect")
check("strict missing argument rc2", rc == 2 and r.get("ok") is False,
      f"rc={rc}")
rc, r, _ = cli("library", "search")
check("strict library search missing term rc2",
      rc == 2 and r.get("ok") is False, f"rc={rc}")

# --- 12. protocol ---------------------------------------------------------------
check("success protocol: one JSON line, op prefix, modelCalls 0",
      not protocol_violations, "; ".join(protocol_violations[:4]))

sys.exit(summary())
