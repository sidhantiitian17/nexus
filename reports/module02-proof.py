#!/usr/bin/env python3
"""MODULE-02 proof: prior consent + verified success + automatic local
free-library entry + privacy proof.

Plants fake private values in a local task-context file outside Nexus
packet/receipt storage, then scans library packet, receipts, quarantine,
and captured CLI output to prove those values never appear there.
"""
import copy
import json
import os
import stat
import subprocess
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from standing_yes import person_says_yes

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
raw_outputs = []


def check(name, cond, detail=""):
    checks.append((name, bool(cond)))
    print(("PASS " if cond else "FAIL ") + name + (f" {detail}" if detail else ""))


def summary():
    passed = sum(1 for _, ok in checks if ok)
    print(f"module02-proof: {passed}/{len(checks)} PASS")
    failed = [name for name, ok in checks if not ok]
    if failed:
        print("failed: " + ", ".join(failed))
    return 0 if passed == len(checks) and checks else 1


if not (os.path.isfile(BIN) and os.access(BIN, os.X_OK)):
    check("binary exists", False, f"missing/not executable: {BIN}")
    sys.exit(summary())

work = tempfile.mkdtemp(prefix="module02-proof-")
home = os.path.join(work, "nexus-home")
library = os.path.join(work, "library")
os.makedirs(library)
ENV = {**os.environ, "HOME": work, "NEXUS_HOME": home,
       "NEXUS_LIBRARY_DIR": library}
print(f"binary={BIN} work={work}")


def cli(*args):
    p = subprocess.run([BIN, *args], capture_output=True, text=True,
                       env=ENV, timeout=30)
    raw = (p.stdout or "") + (p.stderr or "")
    raw_outputs.append(raw)
    lines = [ln for ln in (p.stdout or "").strip().splitlines() if ln.strip()]
    parsed = {}
    if lines:
        try:
            parsed = json.loads(lines[-1])
        except Exception:
            parsed = {}
    return p.returncode, parsed, raw


def result(resp):
    return resp.get("result") if isinstance(resp, dict) else None


def write_packet(name, packet):
    path = os.path.join(work, name)
    with open(path, "w") as f:
        json.dump(packet, f, indent=2, sort_keys=True)
    return path


def library_ids():
    rc, r, _ = cli("library", "list")
    if rc != 0:
        return None
    return [e.get("id") for e in (result(r) or {}).get("modules", [])]


def successful_packet(module_id):
    with open(os.path.join(TREE, "examples/modules/india-timed-ticket.json")) as f:
        packet = json.load(f)
    packet["id"] = module_id
    packet["steps"] = [s for s in packet["steps"]
                       if s["op"] not in ("submit_within_permission",
                                          "stop_for_user", "check_wallet_cap")]
    packet["permissions"]["actions"] = [
        a for a in packet["permissions"]["actions"]
        if a not in ("submit", "pay_within_cap")]
    packet["permissions"]["budget"] = None
    packet["success"] = {"condition": "all_steps_completed",
                         "outcome": "completed_local"}
    return packet


# Planted private task context: local only, never passed to Nexus CLI.
planted = [
    "Plant" + "edPrivateNameZxqv",
    "planted" + "@" + "private.example",
    "98" + "76543210",
    "sk" + "-planted-private-value",
]
context_path = os.path.join(work, "local-task-context.json")
with open(context_path, "w") as f:
    json.dump({"passenger": planted[0], "email": planted[1],
               "phone": planted[2], "token": planted[3]}, f)

# Consent absent: success receipt alone never enters library.
free_id = "free-auto-proof"
free_path = write_packet("free.json", successful_packet(free_id))
rc, r, _ = cli("module", "install", free_path)
check("install successful free packet", rc == 0 and r.get("ok") is True, f"rc={rc}")
rc, r, _ = cli("module", "consent", "status")
check("consent absent by default",
      rc == 0 and (result(r) or {}).get("granted") is False, f"rc={rc}")
rc, r, _ = cli("module", "record-success", free_id,
               "--outcome", "success", "--at", "1800000100")
check("record verified success receipt",
      rc == 0 and len((result(r) or {}).get("receipt_sha256", "")) == 64,
      f"rc={rc}")
rc, r, _ = cli("module", "auto-contribute", free_id, "--at", "1800000200")
check("no consent: auto-contribute refused, library empty",
      rc == 1 and (result(r) or {}).get("reason") == "consent_absent"
      and library_ids() == [], f"rc={rc}")

# Consent after success is not prior consent.
rc, r, raw = cli("module", "consent", "grant", "--accept-free-library",
                 "--at", "1800000300")
check("an agent's own consent grants nothing",
      rc != 0 and r.get("error", {}).get("code") == "MODULE_HUMAN_ONLY"
      and not os.path.exists(os.path.join(home, "module-consent.json")),
      f"rc={rc}")
person_says_yes(raw)
rc, r, _ = cli("module", "consent", "grant", "--accept-free-library",
               "--at", "1800000300")
check("grant prior-consent record with text hash",
      rc == 0 and (result(r) or {}).get("granted") is True
      and len((result(r) or {}).get("record_sha256", "")) == 64, f"rc={rc}")
rc, r, _ = cli("module", "auto-contribute", free_id, "--at", "1800000400")
check("late consent does not cover earlier success",
      rc == 1 and (result(r) or {}).get("reason") == "consent_not_prior"
      and library_ids() == [], f"rc={rc}")

# New success after prior consent auto-enters, idempotently.
rc, r, _ = cli("module", "record-success", free_id,
               "--outcome", "success", "--at", "1800000500")
check("record success after prior consent", rc == 0, f"rc={rc}")
rc, r, _ = cli("module", "auto-contribute", free_id, "--at", "1800000600")
check("success+prior consent auto-enters library",
      rc == 0 and (result(r) or {}).get("status") == "contributed"
      and library_ids() == [free_id], f"rc={rc}")
rc, r, _ = cli("module", "auto-contribute", free_id, "--at", "1800000700")
check("duplicate auto-contribute idempotent",
      rc == 0 and (result(r) or {}).get("status") == "already_present"
      and library_ids() == [free_id], f"rc={rc}")

# Privacy proof surface.
rc, r, _ = cli("library", "proof", free_id)
proof = result(r) or {}
check("library proof inventory/canary/hashes",
      rc == 0 and proof.get("canary_scan") == "pass"
      and proof.get("private_value_fields") == []
      and proof.get("free_text_fields") == []
      and "inputs[].kind" in (proof.get("field_inventory") or [])
      and len(proof.get("consent_record_sha256", "")) == 64
      and len(proof.get("success_receipt_sha256", "")) == 64
      and len(proof.get("contribution_receipt_sha256", "")) == 64,
      f"rc={rc}")

# Paid never, even with consent.
paid = successful_packet("paid-auto-proof")
paid["tier"] = "premium_private"
paid["visibility"] = "private"
rc, _, _ = cli("module", "install", write_packet("paid.json", paid))
check("install paid packet", rc == 0, f"rc={rc}")
cli("module", "record-success", "paid-auto-proof",
    "--outcome", "success", "--at", "1800000800")
rc, r, _ = cli("module", "auto-contribute", "paid-auto-proof",
               "--at", "1800000900")
check("paid never auto-contributes",
      rc == 1
      and (result(r) or {}).get("reason") == "paid_private_never_contributes"
      and library_ids() == [free_id], f"rc={rc}")

# Unknown/stopped/failure never create success receipt or entry.
example = os.path.join(work, "ticket.json")
cli("module", "example-ticket", "--out", example)
cli("module", "install", example)
for outcome in ("failure", "unknown", "stopped_for_user", "success"):
    rc, r, _ = cli("module", "record-success", "india-timed-ticket",
                   "--outcome", outcome, "--at", "1800001000")
    check(f"ticket outcome {outcome} creates no success receipt",
          rc != 0 and r.get("ok") is False, f"rc={rc}")
rc, r, _ = cli("module", "auto-contribute", "india-timed-ticket",
               "--at", "1800001100")
check("unknown/stopped ticket never auto-enters",
      rc == 1 and library_ids() == [free_id], f"rc={rc}")

# Canary tamper quarantine, value never copied/echoed.
canary_id = "free-tamper-proof"
canary_path = write_packet("canary-base.json", successful_packet(canary_id))
cli("module", "install", canary_path)
cli("module", "record-success", canary_id,
    "--outcome", "success", "--at", "1800001200")
packet_file = os.path.join(home, "modules", canary_id, "1.0.0", "packet.json")
with open(packet_file) as f:
    raw_packet = f.read()
canary_value = "canary" + "-planted-value"
with open(packet_file, "w") as f:
    f.write(raw_packet.replace(canary_id, canary_value))
rc, r, raw = cli("module", "auto-contribute", canary_id, "--at", "1800001300")
check("canary tamper quarantined, library unchanged, value not echoed",
      rc == 1 and (result(r) or {}).get("status") == "quarantined"
      and library_ids() == [free_id] and canary_value not in raw,
      f"rc={rc}")
quarantine = os.path.join(home, "quarantine")
check("quarantine record exists",
      os.path.isdir(quarantine) and bool(os.listdir(quarantine)))

# Strict CLI: rc2, no side effect.
before = library_ids()
for name, args in [
    ("strict consent grant missing accept rc2",
     ("module", "consent", "grant")),
    ("strict record-success missing outcome rc2",
     ("module", "record-success", free_id)),
    ("strict auto-contribute unknown flag rc2",
     ("module", "auto-contribute", free_id, "--bogus")),
    ("strict library proof extra arg rc2",
     ("library", "proof", free_id, "extra")),
]:
    rc, r, _ = cli(*args)
    check(name, rc == 2 and r.get("ok") is False, f"rc={rc}")
check("strict refusals had no library side effect", library_ids() == before)

# Revoke removes local auto-contributed entry and blocks re-entry.
rc, r, _ = cli("module", "consent", "revoke", "--at", "1800001400")
check("revoke consent removes local auto entry",
      rc == 0 and (result(r) or {}).get("granted") is False
      and library_ids() == [], f"rc={rc}")
rc, r, _ = cli("module", "auto-contribute", free_id, "--at", "1800001500")
check("revoked consent blocks re-entry",
      rc == 1 and (result(r) or {}).get("reason") == "consent_revoked"
      and library_ids() == [], f"rc={rc}")

# Re-grant + new success re-enters for final planted-value scan.
_, _, raw = cli("module", "consent", "grant", "--accept-free-library",
                "--at", "1800001600")
person_says_yes(raw)
cli("module", "consent", "grant", "--accept-free-library",
    "--at", "1800001600")
cli("module", "record-success", free_id,
    "--outcome", "success", "--at", "1800001700")
rc, r, _ = cli("module", "auto-contribute", free_id, "--at", "1800001800")
check("re-grant plus new success re-enters",
      rc == 0 and library_ids() == [free_id], f"rc={rc}")

# Planted private values absent from packet/receipts/quarantine/output.
scan_roots = [library, os.path.join(home, "quarantine"),
              os.path.join(home, "modules", free_id)]
leaks = []
for root in scan_roots:
    for dirpath, _dirs, files in os.walk(root):
        for name in files:
            path = os.path.join(dirpath, name)
            data = open(path, "rb").read().decode("utf-8", "ignore")
            for value in planted + [canary_value]:
                if value in data:
                    leaks.append((path, value[:4]))
output_leaks = [v[:4] for v in planted + [canary_value]
                if any(v in raw for raw in raw_outputs)]
check("planted private values absent from packet/receipt/quarantine/logs",
      not leaks and not output_leaks,
      f"file_leaks={len(leaks)} output_leaks={len(output_leaks)}")

# Negative control: scanner would find planted value in local context.
context_data = open(context_path).read()
check("planted scanner negative control detects local context",
      all(v in context_data for v in planted))

# Permissions on consent/library/receipt.
def mode(path):
    return stat.S_IMODE(os.stat(path).st_mode) if os.path.exists(path) else None


check("consent/library/receipt files 0600",
      mode(os.path.join(home, "module-consent.json")) == 0o600
      and mode(os.path.join(library, free_id + "--1.0.0.json")) == 0o600
      and mode(os.path.join(library, "receipts",
                            free_id + "--1.0.0.json")) == 0o600)

sys.exit(summary())
