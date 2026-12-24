#!/usr/bin/env python3
"""TERSE-BRIDGE-01 live proof: reply-format negotiation over the bridge.

Real release binary as nobody, local fixture page (15-element form),
sequential bridge sessions: full / compact / terse negotiated in the
auth line, unknown format refused, then a second bridge started with
--terse as the server default (no-format client gets terse, explicit
full overrides). Reply bytes are the raw line lengths on the socket.
Token is generated here and never printed.
"""
import http.server
import json
import os
import secrets
import shutil
import socket
import subprocess
import sys
import threading
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN_SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
WORK = "/tmp/terse-bridge-proof"
BIN = "/tmp/nexus-terse-bridge-bin"

FIELDS = "".join(
    f'<label>Field {i} <input name="f{i}" placeholder="value {i}"></label>'
    for i in range(12)
)
PAGE = (
    "<!doctype html><title>Terse Bridge Fixture</title>"
    f"<form>{FIELDS}"
    '<button type="submit">Submit order</button>'
    '<a href="/help">Help</a><select name="city"><option>Delhi</option></select>'
    "</form>"
).encode()


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


class Client:
    def __init__(self, port):
        self.sock = socket.create_connection(("127.0.0.1", port), timeout=30)
        self.buf = b""

    def rpc(self, obj):
        self.sock.sendall((json.dumps(obj) + "\n").encode())
        while b"\n" not in self.buf:
            chunk = self.sock.recv(65536)
            if not chunk:
                raise ConnectionError("bridge closed")
            self.buf += chunk
        line, self.buf = self.buf.split(b"\n", 1)
        return json.loads(line), len(line) + 1

    def close(self):
        try:
            self.rpc({"op": "bridge-close"})
        except Exception:
            pass
        self.sock.close()


def start_bridge(port, token_file, extra):
    log = open(os.path.join(WORK, f"bridge-{port}.log"), "wb")
    proc = subprocess.Popen(
        [
            "setpriv", "--reuid=nobody", "--regid=nogroup", "--clear-groups",
            "env", f"HOME={WORK}", f"NEXUS_HOME={WORK}/.nexus",
            "PATH=/usr/bin:/bin",
            "NEXUS_CHROME_PATH=/opt/google/chrome/chrome",
            BIN, "bridge", "--profile", "terse-proof",
            "--listen", f"127.0.0.1:{port}", "--token-file", token_file,
        ] + extra,
        stdout=log, stderr=subprocess.STDOUT,
    )
    deadline = time.time() + 30
    while time.time() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"bridge exited early rc={proc.returncode}")
        try:
            with open(os.path.join(WORK, f"bridge-{port}.log")) as f:
                if "listening" in f.read():
                    return proc
        except FileNotFoundError:
            pass
        time.sleep(0.2)
    raise RuntimeError("bridge did not start")


def session(port, token, fmt, url):
    c = Client(port)
    auth = {"auth": token}
    if fmt is not None:
        auth["format"] = fmt
    ack, _ = c.rpc(auth)
    out = {"ack": ack, "bytes": {}}
    if ack.get("ok"):
        for op, cmd in [
            ("ping", {"id": "1", "op": "ping"}),
            ("navigate", {"id": "2", "op": "navigate", "url": url}),
            ("discover", {"id": "3", "op": "discover"}),
        ]:
            resp, n = c.rpc(cmd)
            out[op] = resp
            out["bytes"][op] = n
    c.close()
    return out


def discover_count(resp):
    if "result" in resp:
        return resp["result"].get("count")
    if "r" in resp:
        return resp["r"].get("c")
    return None


def main():
    shutil.rmtree(WORK, ignore_errors=True)
    os.makedirs(WORK)
    shutil.copy(BIN_SRC, BIN)
    os.chmod(BIN, 0o755)
    token = secrets.token_hex(32)
    token_file = os.path.join(WORK, "token")
    with open(token_file, "w") as f:
        f.write(token + "\n")
    os.chmod(token_file, 0o600)
    subprocess.run(["chown", "-R", "nobody:nogroup", WORK], check=True)
    os.chmod(WORK, 0o755)

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Content-Length", str(len(PAGE)))
            self.end_headers()
            self.wfile.write(PAGE)

        def log_message(self, *a):
            pass

    http_port = free_port()
    server = http.server.HTTPServer(("127.0.0.1", http_port), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{http_port}/"

    checks = []
    results = {}

    def check(name, cond, detail=""):
        checks.append((name, bool(cond), detail))
        print(("PASS " if cond else "FAIL ") + name + (f" {detail}" if detail else ""))

    port = free_port()
    proc = start_bridge(port, token_file, [])
    try:
        for fmt in ["full", "compact", "terse"]:
            r = session(port, token, fmt, url)
            results[fmt] = r
            check(f"{fmt}: ack format", r["ack"].get("format") == fmt, str(r["ack"]))
            check(f"{fmt}: discover ok", discover_count(r["discover"]) is not None,
                  f"count={discover_count(r['discover'])} bytes={r['bytes']}")
        counts = {discover_count(results[f]["discover"]) for f in results}
        check("discover count identical across formats", len(counts) == 1, str(counts))
        fb = sum(results["full"]["bytes"].values())
        cb = sum(results["compact"]["bytes"].values())
        tb = sum(results["terse"]["bytes"].values())
        check("terse < compact < full bytes", tb < cb < fb,
              f"full={fb} compact={cb} terse={tb}")
        # Unknown format: refused, and the bridge still serves after.
        r = session(port, token, "yaml", url)
        check("unknown format refused",
              r["ack"].get("error", {}).get("code") == "BRIDGE_FORMAT_UNSUPPORTED",
              str(r["ack"]))
        r = session(port, token, None, url)
        check("no format defaults to full (back-compat)",
              r["ack"].get("format") == "full" and "result" in r["discover"])
    finally:
        proc.terminate()
        proc.wait(timeout=15)

    # Server-side --terse default.
    port = free_port()
    proc = start_bridge(port, token_file, ["--terse"])
    try:
        r = session(port, token, None, url)
        check("--terse default: no-format client gets terse",
              r["ack"].get("format") == "terse" and "r" in r["discover"],
              f"bytes={r['bytes']}")
        r = session(port, token, "full", url)
        check("--terse default: explicit full overrides",
              r["ack"].get("format") == "full" and "result" in r["discover"])
    finally:
        proc.terminate()
        proc.wait(timeout=15)
        server.shutdown()

    summary = {
        "checks": [{"name": n, "pass": p, "detail": d} for n, p, d in checks],
        "bytes": {f: results[f]["bytes"] for f in results},
        "discover_count": discover_count(results["full"]["discover"]),
    }
    out_path = os.path.join(
        ROOT, "reports", "baseline-logs", "terse-bridge-01.json")
    os.makedirs(os.path.dirname(out_path), exist_ok=True)
    with open(out_path, "w") as f:
        json.dump(summary, f, indent=2)
    passed = sum(1 for _, p, _ in checks if p)
    print(f"{passed}/{len(checks)} checks pass; raw {out_path}")
    return 0 if passed == len(checks) else 1


if __name__ == "__main__":
    sys.exit(main())
