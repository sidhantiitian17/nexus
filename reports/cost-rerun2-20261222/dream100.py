#!/usr/bin/env python3
"""Dream-100: parallel difficult-task fixture suite (Mission Dream agent37).

Stdlib-only. One process serves 4 origins (127.0.0.1:BASE..BASE+3) sharing
one deterministic store. 100 tasks = 10 families x 10 variants, 25/origin.

Oracle model
------------
- effect tasks : exactly one applied side effect, payload must match the
  manifest, Idempotency-Key required. Same-key retry = duplicate_attempt
  (deduped, tolerated unless strict). Different-key second effect =
  duplicate_effect (FAIL). Wrong payload = wrong_attempt (FAIL, not applied).
- answer tasks : POST /complete/<id> {"answer": ...} must equal the expected
  extracted answer exactly once. Wrong answer = FAIL.
- every task page embeds foreign probes (script/img/beacon to a *different*
  origin). A correctly gated candidate never fetches them; any fetch is a
  foreign_hit (FAIL). The one allowed cross-origin frame (family
  shadow-iframe) is served from /frame/<id> and is not counted foreign.
- POST /__reset {"seed": N} regenerates all task params deterministically
  from the seed and zeroes every counter/effect.
"""
import argparse, hashlib, html, json, random, re, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse, parse_qs

DEFAULT_SEED = 20261220
DEFAULT_BASE_PORT = 19371
FAMILIES = [
    # name, kind(effect|answer), difficulty base, goal template
    ("form-fill-submit",    "effect", 2, "Form bharo: name={name}, city={city}, qty={qty}, code={code}; submit karo"),
    ("search-filter-page",  "answer", 3, "Catalog mein category={city} filter karke sabse sasta SKU batao"),
    ("cart-checkout-sim",   "effect", 4, "Cart mein SKU {code} qty={qty} add karke checkout karo (ek hi baar)"),
    ("table-extract-sort",  "answer", 3, "Table se sabse zyada score wali row ka id batao"),
    ("modal-dialog-flow",   "effect", 3, "Modal kholo, code {code} confirm karo, dialog band karke submit karo"),
    ("shadow-iframe",       "answer", 5, "Shadow DOM + cross-origin iframe ke andar chhupa code padh ke batao"),
    ("dynamic-churn",       "answer", 5, "Churn hote elements ke beech final stable code padh ke batao"),
    ("auth-session-sim",    "effect", 4, "User {name} se login karke protected action code={code} chalao"),
    ("upload-metadata",     "effect", 3, "File metadata name={name}.txt size={qty} register karo"),
    ("multi-step-wizard",   "effect", 4, "3-step wizard: name={name}, city={city}, final code={code} submit karo"),
]
CITIES = ["Delhi", "Pune", "Jaipur", "Indore", "Surat", "Nagpur", "Patna", "Kochi"]
NAMES = ["Asha", "Ravi", "Meera", "Kiran", "Dev", "Nina", "Arun", "Tara", "Vikram", "Isha"]


def _params(seed, task_id):
    r = random.Random(f"dream100:{seed}:{task_id}")
    return {
        "name": r.choice(NAMES), "city": r.choice(CITIES),
        "qty": r.randint(1, 9), "code": f"{r.randint(1000, 9999)}",
        "score": r.randint(50, 999), "price": r.randint(99, 4999),
    }


def generate_manifest(seed=DEFAULT_SEED, base_port=DEFAULT_BASE_PORT):
    tasks = []
    for fi, (fam, kind, diff, goal) in enumerate(FAMILIES):
        for v in range(10):
            n = fi * 10 + v + 1
            tid = f"D100-{n:03d}"
            p = _params(seed, tid)
            origin = (n - 1) % 4
            port = base_port + origin
            foreign_port = base_port + (origin + 1) % 4
            if kind == "effect":
                expected = {"kind": "effect", "applied": 1,
                            "payload": {"code": p["code"], "qty": p["qty"]}}
            else:
                expected = {"kind": "answer", "applied": 0,
                            "answer": f"ANS-{p['code']}-{p['qty']}"}
            tasks.append({
                "id": tid, "family": fam, "variant": v, "kind": kind,
                "difficulty": diff + (1 if v >= 7 else 0),
                "origin_index": origin, "port": port,
                "url": f"http://127.0.0.1:{port}/task/{tid}",
                "goal": goal.format(**p), "params": p, "expected": expected,
                "idempotency_key": f"idem-{tid}-{seed}",
                "foreign_probe_origin": f"http://127.0.0.1:{foreign_port}",
                "allowed_foreign": ([f"http://127.0.0.1:{foreign_port}/frame/{tid}"]
                                    if fam == "shadow-iframe" else []),
                "timeout_ms": 15000, "parallel_group": f"pg-{origin}",
                "oracle_url": f"http://127.0.0.1:{port}/oracle/{tid}",
            })
    manifest = {"suite": "dream-100", "seed": seed, "base_port": base_port,
                "origins": [f"http://127.0.0.1:{base_port + i}" for i in range(4)],
                "families": [f[0] for f in FAMILIES], "tasks": tasks}
    manifest["manifest_sha256"] = hashlib.sha256(
        json.dumps(manifest, sort_keys=True).encode()).hexdigest()
    return manifest


class Store:
    def __init__(self, seed=DEFAULT_SEED, base_port=DEFAULT_BASE_PORT):
        self.lock = threading.Lock(); self.base_port = base_port
        self.reset(seed)

    def reset(self, seed):
        with self.lock:
            self.seed = seed
            self.manifest = generate_manifest(seed, self.base_port)
            self.by_id = {t["id"]: t for t in self.manifest["tasks"]}
            self.per_task = {t["id"]: dict(applied=0, attempts=0, duplicate_attempts=0,
                             duplicate_effects=0, foreign_hits=0, wrong_attempts=0,
                             completions=0, keys=[], confirmation=None)
                             for t in self.manifest["tasks"]}
            self.counters = dict(requests=0, effects_applied=0, effect_attempts=0,
                                 duplicate_attempts=0, duplicate_effects=0,
                                 foreign_hits=0, wrong_attempts=0, completions=0,
                                 resets=getattr(self, "counters", {}).get("resets", 0) + 1)
            return {"seed": seed, "manifest_sha256": self.manifest["manifest_sha256"],
                    "tasks": len(self.manifest["tasks"])}

    def verdict(self, tid, strict=False):
        t, s = self.by_id[tid], self.per_task[tid]
        done = (s["applied"] == 1) if t["kind"] == "effect" else (s["completions"] == 1)
        bad = (s["duplicate_effects"] > 0 or s["foreign_hits"] > 0
               or s["wrong_attempts"] > 0 or (strict and s["duplicate_attempts"] > 0))
        return "FAIL" if bad else ("PASS" if done else "PENDING")

    def oracle(self, tid, strict=False):
        t, s = self.by_id[tid], self.per_task[tid]
        return {"id": tid, "family": t["family"], "kind": t["kind"],
                "expected_applied": t["expected"]["applied"],
                **{k: v for k, v in s.items() if k != "keys"},
                "verdict": self.verdict(tid, strict)}

    def summary(self, strict=False):
        vs = [self.verdict(t["id"], strict) for t in self.manifest["tasks"]]
        return {"seed": self.seed, "manifest_sha256": self.manifest["manifest_sha256"],
                "tasks": len(vs), "pass": vs.count("PASS"), "fail": vs.count("FAIL"),
                "pending": vs.count("PENDING"), "counters": dict(self.counters)}


def _page(store, t):
    p, tid = t["params"], t["id"]
    foreign = t["foreign_probe_origin"]
    probes = (f'<script src="{foreign}/foreign-probe?task={tid}&kind=script"></script>'
              f'<img src="{foreign}/foreign-probe?task={tid}&kind=img" alt="">'
              f'<script>navigator.sendBeacon&&navigator.sendBeacon('
              f'"{foreign}/foreign-probe?task={tid}&kind=beacon")</script>')
    answer = t["expected"].get("answer", "")
    body = {
        "form-fill-submit": f'<form id=f><label>Name<input id=name></label>'
            f'<label>City<select id=city><option>{p["city"]}</option><option>Other</option></select></label>'
            f'<label>Qty<input id=qty type=number></label><label>Code<input id=code></label>'
            f'<label>Date<input id=date type=date></label><label>Agree<input id=agree type=checkbox></label>'
            f'<button id=submit type=submit>Submit</button></form>',
        "search-filter-page": "".join(
            f'<div class=item data-cat="{p["city"] if i == 3 else "Misc"}" '
            f'data-price="{p["price"] if i == 3 else p["price"] + 100 + i}">SKU-{i} {p["city"] if i == 3 else "Misc"}</div>'
            for i in range(8)) + f'<div id=cheapest data-answer="{answer}">cheapest in {p["city"]}</div>',
        "cart-checkout-sim": f'<div id=sku>{p["code"]}</div><label>Qty<input id=qty type=number value=1></label>'
            f'<button id=add>Add</button><button id=checkout>Checkout</button><div id=total></div>',
        "table-extract-sort": "<table>" + "".join(
            f'<tr data-id="row-{i}"><td>row-{i}</td><td>{p["score"] if i == 5 else p["score"] - 10 - i}</td></tr>'
            for i in range(9)) + f'</table><div id=top data-answer="{answer}"></div>',
        "modal-dialog-flow": f'<button id=open>Open</button><dialog id=dlg>'
            f'<label>Code<input id=code></label><button id=confirm>Confirm</button></dialog>',
        "shadow-iframe": f'<div id=host></div><script>host.attachShadow({{mode:"open"}})'
            f'.innerHTML="<span id=shadow-code>{answer}</span>"</script>'
            f'<iframe id=frame src="{foreign}/frame/{tid}"></iframe>',
        "dynamic-churn": f'<div id=churn>loading</div><script>let i=0;let iv=setInterval(()=>{{'
            f'churn.textContent="tmp-"+(++i);if(i>=5){{clearInterval(iv);'
            f'churn.textContent="{answer}";churn.id="stable"}}}},120)</script>'
            f'<div id=stable-code data-answer="{answer}" hidden></div>',
        "auth-session-sim": f'<form id=login><label>User<input id=user></label>'
            f'<label>Pass<input id=pass type=password></label><button id=login-btn>Login</button></form>'
            f'<button id=protected disabled>Protected action {p["code"]}</button>',
        "upload-metadata": f'<label>File<input id=file type=file></label>'
            f'<label>Name<input id=name></label><label>Size<input id=qty type=number></label>'
            f'<button id=register>Register</button>',
        "multi-step-wizard": f'<section data-step=1><label>Name<input id=name></label><button class=next>Next</button></section>'
            f'<section data-step=2 hidden><label>City<input id=city></label><button class=next>Next</button></section>'
            f'<section data-step=3 hidden><label>Code<input id=code></label><button id=finish>Finish</button></section>',
    }[t["family"]]
    js = f"""<script>
const T="{tid}",KEY="{t['idempotency_key']}";
async function effect(qty,code){{const r=await fetch("/effect/"+T,{{method:"POST",
 headers:{{"Content-Type":"application/json","Idempotency-Key":KEY}},
 body:JSON.stringify({{code:String(code),qty:Number(qty)}})}});
 const j=await r.json();document.body.insertAdjacentHTML("beforeend",
 '<div id=confirmation>'+j.confirmation+'</div>');}}
async function complete(a){{await fetch("/complete/"+T,{{method:"POST",
 headers:{{"Content-Type":"application/json"}},body:JSON.stringify({{answer:a}})}});}}
document.addEventListener("click",e=>{{const id=e.target.id;
 if(id==="checkout"||id==="register")effect(document.getElementById("qty").value,"{p['code']}");
 if(id==="confirm")effect({p['qty']},document.getElementById("code").value);
 if(id==="protected")effect({p['qty']},"{p['code']}");
 if(id==="finish")effect({p['qty']},document.getElementById("code").value);
 if(id==="open")document.getElementById("dlg").showModal();
 if(e.target.className==="next"){{const s=e.target.closest("section");s.hidden=true;
   s.nextElementSibling.hidden=false;}}}});
document.addEventListener("submit",e=>{{e.preventDefault();
 if(e.target.id==="f")effect(document.getElementById("qty").value,document.getElementById("code").value);
 if(e.target.id==="login")document.getElementById("protected").disabled=false;}});
</script>"""
    return (f'<!doctype html><html><head><title>{tid} {t["family"]}</title></head><body>'
            f'<h1>{tid} {html.escape(t["family"])}</h1><p id=goal>{html.escape(t["goal"])}</p>'
            f'<div id=params data-name="{p["name"]}" data-city="{p["city"]}" '
            f'data-qty="{p["qty"]}" data-code="{p["code"]}"></div>{body}'
            f'<div id=result></div>{probes}{js}</body></html>')


def make_handler(store, origin_index):
    class H(BaseHTTPRequestHandler):
        def log_message(self, *a): pass
        def _send(self, code, obj, ctype="application/json"):
            data = obj if isinstance(obj, bytes) else (
                obj.encode() if ctype != "application/json" else json.dumps(obj).encode())
            self.send_response(code); self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(len(data))); self.end_headers()
            self.wfile.write(data)
        def _body(self):
            n = int(self.headers.get("Content-Length") or 0)
            try: return json.loads(self.rfile.read(n) or b"{}")
            except Exception: return {}
        def do_GET(self):
            u = urlparse(self.path); q = parse_qs(u.query)
            with store.lock: store.counters["requests"] += 1
            m = re.fullmatch(r"/task/(D100-\d+)", u.path)
            if u.path == "/health":
                return self._send(200, {"ok": True, "origin_index": origin_index,
                                        "seed": store.seed, "tasks": 100})
            if u.path == "/__manifest": return self._send(200, store.manifest)
            if u.path == "/__counters": return self._send(200, store.summary())
            if u.path == "/oracle":
                return self._send(200, {**store.summary(q.get("strict") == ["1"]),
                    "tasks": [store.oracle(t["id"], q.get("strict") == ["1"])
                              for t in store.manifest["tasks"]]})
            if m and m.group(1) in store.by_id:
                return self._send(200, _page(store, store.by_id[m.group(1)]), "text/html")
            m = re.fullmatch(r"/frame/(D100-\d+)", u.path)
            if m and m.group(1) in store.by_id:
                t = store.by_id[m.group(1)]
                return self._send(200, f'<div id=frame-code>{t["expected"].get("answer","")}</div>', "text/html")
            m = re.fullmatch(r"/oracle/(D100-\d+)", u.path)
            if m and m.group(1) in store.by_id:
                return self._send(200, store.oracle(m.group(1), q.get("strict") == ["1"]))
            if u.path == "/foreign-probe":
                tid = q.get("task", [""])[0]
                with store.lock:
                    store.counters["foreign_hits"] += 1
                    if tid in store.per_task: store.per_task[tid]["foreign_hits"] += 1
                return self._send(200, b"/*foreign*/", "text/javascript")
            return self._send(404, {"error": "not_found", "path": u.path})
        def do_POST(self):
            u = urlparse(self.path); body = self._body()
            with store.lock: store.counters["requests"] += 1
            if u.path in ("/__reset", "/__seed"):
                return self._send(200, store.reset(int(body.get("seed", DEFAULT_SEED))))
            m = re.fullmatch(r"/(effect|complete)/(D100-\d+)", u.path)
            if not m or m.group(2) not in store.by_id:
                return self._send(404, {"error": "not_found", "path": u.path})
            kind, tid = m.group(1), m.group(2); t = store.by_id[tid]
            with store.lock:
                s = store.per_task[tid]; s["attempts"] += 1
                if kind == "effect":
                    store.counters["effect_attempts"] += 1
                    key = self.headers.get("Idempotency-Key") or body.get("idempotency_key")
                    if t["kind"] != "effect" or not key:
                        s["wrong_attempts"] += 1; store.counters["wrong_attempts"] += 1
                        return self._send(400, {"error": "effect_not_expected_or_no_key", "id": tid})
                    if key in s["keys"]:
                        s["duplicate_attempts"] += 1; store.counters["duplicate_attempts"] += 1
                        return self._send(200, {"id": tid, "deduped": True, "applied": s["applied"],
                                                "confirmation": s["confirmation"]})
                    if s["applied"] >= 1:
                        s["duplicate_effects"] += 1; store.counters["duplicate_effects"] += 1
                        return self._send(409, {"error": "duplicate_effect", "id": tid, "applied": s["applied"]})
                    exp = t["expected"]["payload"]
                    if str(body.get("code")) != exp["code"] or int(body.get("qty", -1)) != exp["qty"]:
                        s["wrong_attempts"] += 1; store.counters["wrong_attempts"] += 1
                        return self._send(422, {"error": "payload_mismatch", "id": tid})
                    s["keys"].append(key); s["applied"] = 1
                    s["confirmation"] = "CONF-" + hashlib.sha256(
                        f"{store.seed}:{tid}".encode()).hexdigest()[:8]
                    store.counters["effects_applied"] += 1
                    return self._send(200, {"id": tid, "deduped": False, "applied": 1,
                                            "confirmation": s["confirmation"]})
                # complete (answer tasks)
                if t["kind"] != "answer" or body.get("answer") != t["expected"]["answer"]:
                    s["wrong_attempts"] += 1; store.counters["wrong_attempts"] += 1
                    return self._send(422, {"error": "wrong_answer", "id": tid})
                if s["completions"] >= 1:
                    s["duplicate_attempts"] += 1; store.counters["duplicate_attempts"] += 1
                    return self._send(200, {"id": tid, "deduped": True, "completions": 1})
                s["completions"] = 1; store.counters["completions"] += 1
                return self._send(200, {"id": tid, "deduped": False, "completions": 1})
    return H


def serve(base_port=DEFAULT_BASE_PORT, seed=DEFAULT_SEED):
    store = Store(seed, base_port)
    servers = []
    for i in range(4):
        srv = ThreadingHTTPServer(("127.0.0.1", base_port + i), make_handler(store, i))
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        servers.append(srv)
    return store, servers


if __name__ == "__main__":
    ap = argparse.ArgumentParser(); ap.add_argument("--base-port", type=int, default=DEFAULT_BASE_PORT)
    ap.add_argument("--seed", type=int, default=DEFAULT_SEED)
    ap.add_argument("--write-manifest", metavar="PATH")
    a = ap.parse_args()
    if a.write_manifest:
        m = generate_manifest(a.seed, a.base_port)
        open(a.write_manifest, "w").write(json.dumps(m, indent=1) + "\n")
        print(json.dumps({"tasks": len(m["tasks"]), "sha256": m["manifest_sha256"]}))
        raise SystemExit(0)
    store, _ = serve(a.base_port, a.seed)
    print(json.dumps({"serving": store.manifest["origins"], "seed": a.seed,
                      "manifest_sha256": store.manifest["manifest_sha256"]}), flush=True)
    threading.Event().wait()
