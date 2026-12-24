"""The person's part in a proof: signs a waiting `nexus approve yes <code>`.

Works only on a machine that is thrown away after the tests, where
scripts/test-approver.mjs has made the approver key (the gate image does this).
"""
import os
import re
import subprocess

TREE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def code_in(output):
    m = re.search(r"nexus approve yes ([0-9a-f]{8})", output)
    return m.group(1) if m else None


def person_says_yes(output):
    code = code_in(output)
    if not code:
        raise SystemExit("no request for the person in: " + output[-400:])
    subprocess.run(
        ["node", os.path.join(TREE, "scripts/test-approver.mjs"), "sign", "yes", code],
        check=True,
    )


def person_approves_bundle(output):
    """The person signs the bundle request that `bundle approve` just showed."""
    m = re.search(r"nexus approve bundle ([0-9a-f]{8})", output)
    if not m:
        raise SystemExit("no bundle request for the person in: " + output[-400:])
    subprocess.run(
        ["node", os.path.join(TREE, "scripts/test-approver.mjs"), "sign", "bundle", m.group(1)],
        check=True,
    )
