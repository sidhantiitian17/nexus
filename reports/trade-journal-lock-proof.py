#!/usr/bin/env python3
"""TRADE-06 cross-process proof: ek process journal par flock rakhe
toh dusra process (asal nexus binary) TRADE_JOURNAL_LOCKED se refuse
kare aur venue tak kuch na bheje; lock chhutte hi submit+recover
pehle jaisa chale. Asli paisa/account nahi — local file venue."""
import fcntl, json, os, subprocess, sys, tempfile, time

BIN = os.environ.get(
    "NEXUS_BIN",
    os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus"),
)

def run(*args):
    t0 = time.perf_counter()
    p = subprocess.run([BIN, *args], capture_output=True, text=True, timeout=30)
    ms = (time.perf_counter() - t0) * 1000
    return p.returncode, json.loads(p.stdout.strip()), round(ms, 2)

def main():
    checks = {}
    with tempfile.TemporaryDirectory() as d:
        journal = os.path.join(d, "trade.journal")
        venue = os.path.join(d, "venue.json")
        # Pehle journal banao (submit, ack-lost UNKNOWN), phir is
        # process mein flock pakad kar dusre process ko rokna hai.
        rc, out, _ = run("trade", "journal-submit", journal, venue)
        checks["initial_submit_unknown"] = rc == 0 and out["venueSubmits"] == 1
        holder = open(journal, "r+")
        fcntl.flock(holder, fcntl.LOCK_EX | fcntl.LOCK_NB)
        rc, out, locked_ms = run("trade", "journal-recover", journal, venue)
        checks["second_process_locked"] = (
            rc != 0 and out == {"ok": False, "error": "TRADE_JOURNAL_LOCKED"}
        )
        checks["venue_untouched_while_locked"] = (
            json.load(open(venue))["submits"] == 1
        )
        holder.close()  # lock gaya — stale lock recovery nahi rokta
        rc, out, _ = run("trade", "journal-recover", journal, venue)
        checks["recover_after_release"] = (
            rc == 0
            and out["recoveredState"] == "UNKNOWN"
            and out["duplicate"]["duplicate"] is True
            and out["reconciled"]["state"] == "FILLED"
            and out["venueSubmits"] == 1
        )
        checks["journal_0600"] = (os.stat(journal).st_mode & 0o777) == 0o600
    result = {"checks": checks, "lockedRefusalMs": locked_ms,
              "pass": all(checks.values())}
    print(json.dumps(result, indent=2))
    return 0 if result["pass"] else 1

if __name__ == "__main__":
    sys.exit(main())
