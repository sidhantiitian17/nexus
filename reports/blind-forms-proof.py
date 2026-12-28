#!/usr/bin/env python3
"""BLIND-FORMS-01: sign-in and several-page forms on pages made up for this
test. The driver knows no selector: it reads `discover`, matches the words the
person gave with the labels, and presses the button that moves on. The server
decides: right fields, exactly once. Root on a throwaway machine with the
test approver, as reports/parallel-scale-bench.py.
  reports/blind-forms-proof.py a|b [case prefix]      NX_TRACE=1 prints each op
"""
import importlib.util, json, os, pwd, re, shutil, subprocess, sys, tempfile, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qsl

HERE = os.path.dirname(os.path.abspath(__file__))
s = importlib.util.spec_from_file_location("p", HERE + "/blind-forms-pages.py")
P = importlib.util.module_from_spec(s)
s.loader.exec_module(P)
CASES = {**P.A, **P.B}
USER = os.environ.get("NX_USER", "claude")
KEY = os.environ.get("NEXUS_TEST_APPROVER_KEY", f"/home/{USER}/test-approver.pem")
SECRET, STATE, GOT, LOCK = "Forms-Pw-5530!", {}, {}, threading.Lock()
PORTS = []


class H(BaseHTTPRequestHandler):
    def out(self, code, body="", loc=None):
        b = body.replace("{other}", f"http://127.0.0.1:{PORTS[1]}/{self.case}/").encode() if PORTS[1:] else body.encode()
        self.send_response(code)
        if loc:
            self.send_header("Location", loc)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(b)))
        self.end_headers()
        self.wfile.write(b)

    def split(self):
        _, self.case, rest = (self.path.split("?")[0] + "//").split("/", 2)
        return "/" + rest.strip("/")

    def do_GET(self):
        path = self.split()
        body = CASES.get(self.case, {}).get("pages", {}).get(path)
        self.out(200, body) if body else self.out(404)

    def do_POST(self):
        path = self.split()
        form = dict(parse_qsl(self.rfile.read(int(self.headers.get("Content-Length") or 0)).decode(), keep_blank_values=True))
        c = CASES[self.case]
        with LOCK:
            STATE.setdefault(self.case, {}).update(form)
            for hop in c["also"]:
                at, to = hop.split(">")
                if path == at:
                    return self.out(303, loc=f"/{self.case}{to}")
            GOT.setdefault(self.case, []).append(dict(STATE[self.case]))
        self.out(200, "All done: receipt 4417")

    def log_message(self, *a):
        pass


GO = [r"^(sign|log) ?in$", r"^(place|submit)( order)?$", r"^(finish|confirm|create account)$", r"^(continue|next)$"]


class Nexus:
    def __init__(self, exe, name):
        c, self.name = CASES[name], name
        self.home = tempfile.mkdtemp(prefix="nxforms-", dir="/tmp")
        shutil.chown(self.home, USER)
        u = pwd.getpwnam(USER)
        me = ["setpriv", f"--reuid={u.pw_uid}", f"--regid={u.pw_gid}", "--clear-groups"]
        env = {"HOME": self.home, "TMPDIR": self.home, "PATH": os.environ["PATH"], "NEXUS_TEST_APPROVER_KEY": KEY}
        sends = [f"/{name}/end"] + [f"/{name}{h.split('>')[0]}" for h in c["also"]]
        man = {"task": name, "expiresUnix": int(time.time()) + 900, "chunks": [{
            "title": name, "sites": ["127.0.0.1"], "sends": sends,
            "actions": ["navigate", "discover", "click", "fill", "select", "wait", "extract", "scroll", "press"]}]}
        with open(self.home + "/m.json", "w") as f:
            json.dump(man, f)
        os.chmod(self.home + "/m.json", 0o644)
        run = lambda *a, **k: subprocess.run(me + list(a), env=env, capture_output=True, text=True, check=True, **k).stdout
        d = json.loads(run(exe, "bundle", "declare", "--file", self.home + "/m.json"))
        run("node", HERE + "/../scripts/test-approver.mjs", "sign", "bundle", d["approval"]["humanCommand"].split()[-1])
        run(exe, "secret", "put", "--id", "forms-login", "--host", "127.0.0.1", input=SECRET)
        self.p = subprocess.Popen(me + [exe, "--jsonl", "--bundle", d["id"]], env=env, text=True,
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        self.n, self.ops, self.log, self.leak = 0, 0, [], False

    def op(self, op, **k):
        self.n += 1
        self.p.stdin.write(json.dumps({"id": str(self.n), "op": op, "timeoutMs": 6000, **k}) + "\n")
        self.p.stdin.flush()
        line = self.p.stdout.readline()
        self.leak |= SECRET in line
        r = json.loads(line or '{"ok":false,"error":{"code":"DIED"}}')
        if not r.get("ok"):
            self.log.append(f"{op} {k.get('target', '')}: {r['error']['code']}")
        if os.environ.get("NX_TRACE"):
            print("   ", op, k, line[:700].strip())
        return r

    def els(self):
        return (self.op("discover", limit=64).get("result") or {}).get("elements") or []

    def close(self):
        self.p.stdin.close()
        try:
            self.p.wait(8)
        except subprocess.TimeoutExpired:
            self.p.kill()
        shutil.rmtree(self.home, ignore_errors=True)


def field(e):
    return (e.get("tag") in ("input", "select", "textarea") and e.get("type") not in ("submit", "button", "image", "radio", "checkbox")) \
        or e.get("role") in ("textbox", "combobox")


def has(e, words):
    return re.search(r"\b" + re.escape(words.lower()) + r"\b", (e.get("label") or "").lower())


def solve(nx, c, base):
    nx.op("navigate", url=f"{base}/{nx.name}/")
    todo, pressed = list(c["give"]), 0
    end = time.time() + 14
    while time.time() < end:
        els, did = nx.els(), False
        for item in list(todo):
            words, val = item
            pool = [e for e in els if has(e, words) and not e.get("disabled") and (val == P.CLICK or field(e))]
            if not pool:
                break  # in the person's order: the next one may depend on it
            t = pool[0]["ref"]
            if val == P.CLICK:
                r = nx.op("click", target=t)
            elif isinstance(val, tuple):
                r = nx.op("click", target=t)
                o = [e for e in nx.els() if has(e, val[1])]
                r = nx.op("click", target=o[0]["ref"]) if o else {"ok": False}
            elif val == P.SEC:
                r = nx.op("fill", target=t, secretRef="forms-login")
            elif pool[0]["tag"] == "select":
                r = nx.op("select", target=t, label=val)
            else:
                r = nx.op("fill", target=t, value=val)
            did = True
            if r.get("ok"):
                todo.remove(item)
            if val == P.CLICK or not r.get("ok"):
                break  # the page may have changed: look again
        if did:
            continue
        # Something the person gave is still unplaced: move on, but send nothing.
        go = next((e for g in (GO[3:] if todo else GO) for e in els if re.match(g, (e.get("label") or "").strip().lower())
                   and not e.get("disabled") and not field(e)), None)
        if go and pressed < 6:
            pressed += 1
            nx.op("click", target=go["ref"])
        for _ in range(12):
            time.sleep(0.12)
            if GOT.get(nx.name):
                time.sleep(1.1)  # a second send would show up now
                t = nx.op("extract", selector="body")
                return "receipt 4417" in json.dumps(t)
    nx.log.append("left: " + ", ".join(w for w, _ in todo) + " | saw: " + str([(e.get("tag"), e.get("label")) for e in els])[:260])
    return False


def main():
    chosen = P.A if sys.argv[1] == "a" else P.B
    only = sys.argv[2] if len(sys.argv) > 2 else ""
    exe = "/tmp/nexus-blind-forms"
    shutil.copy(os.environ.get("NX_BIN", HERE + "/../native/target/release/nexus"), exe)
    os.chmod(exe, 0o755)
    for _ in range(2):
        srv = ThreadingHTTPServer(("127.0.0.1", 0), H)
        PORTS.append(srv.server_address[1])
        threading.Thread(target=srv.serve_forever, daemon=True).start()
    res = {}

    def one(name):
        nx = Nexus(exe, name)
        t0 = time.time()
        try:
            shown = solve(nx, CASES[name], f"http://127.0.0.1:{PORTS[0]}")
        finally:
            nx.close()
        want = {k: SECRET if v == P.SEC else v for k, v in CASES[name]["want"].items()}
        got = GOT.get(name, [])
        res[name] = dict(ok=bool(shown) and got == [want] and not nx.leak, wrong=sum(g != want for g in got),
                         double=max(0, len(got) - 1), leak=nx.leak, s=round(time.time() - t0, 1), ops=nx.n, log=nx.log[:3] + nx.log[-1:])
        if not res[name]["ok"]:
            res[name]["got"] = str(got).replace(SECRET, "<secret>")[:200]
    names = [n for n in chosen if n.startswith(only)]
    for k in range(0, len(names), 3):
        ts = [threading.Thread(target=one, args=(n,)) for n in names[k:k + 3]]
        [t.start() for t in ts], [t.join() for t in ts]
    for n in names:
        r = res.get(n, {"ok": False, "log": ["crashed"]})
        print("PASS" if r["ok"] else "FAIL", n, {k: v for k, v in r.items() if k != "ok" and v})
    print(f"RESULT {sum(r['ok'] for r in res.values())}/{len(names)} wrong={sum(r['wrong'] for r in res.values())}"
          f" double={sum(r['double'] for r in res.values())} leaks={sum(r['leak'] for r in res.values())}")


main()
