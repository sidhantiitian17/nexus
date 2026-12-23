#!/usr/bin/env python3
"""DELTA-BENCH-01 paired delta-vs-full observation benchmark.

Pre-registration: docs/DELTA-BENCH.md (kill criteria declared before
running). Arm A = terse delta discover, Arm B = terse full discover,
identical scripted actions via #id selectors, 48 deterministic tasks
(form / list / modal-tabs-SPA x16), real Chrome. Primary metric:
observation (discover reply) bytes per task. Correctness gate: client
view rebuilt from delta patches must equal arm B's (id,label) sequence
at every step. Bytes, not tokens; scripted driver, not a model.
"""
import http.server, json, os, random, statistics, subprocess, sys, threading, time

BIN = sys.argv[1] if len(sys.argv) > 1 else "/tmp/nexus-delta"
OUT = sys.argv[2] if len(sys.argv) > 2 else "reports/baseline-logs/delta-bench-01.json"

LONG = "customer billing address verification detail"
def lab(short, long_form, i):
    return f"{LONG} {i}" if long_form else f"{short} {i}"

def form_page(n, long_form):
    fields = "".join(
        f'<label for="f{i}">{lab("Field", long_form, i)}</label>'
        f'<input id="f{i}" type="text">' for i in range(n))
    return f"""<!doctype html><title>Form</title><body>{fields}
<button id="err" type="button" style="display:none">Error</button>
<button id="submit" type="button">Submit</button>
<div id="result">PENDING</div>
<script>
document.getElementById('submit').onclick=()=>{{
  for(let i=0;i<{n};i++){{ if(!document.getElementById('f'+i).value){{
    const e=document.getElementById('err'); e.style.display='';
    e.textContent='Error field '+i+' required'; return; }} }}
  document.getElementById('err').style.display='none';
  document.getElementById('result').textContent='SUCCESS form {n}';
}};
</script></body>"""

def list_page(n, long_form):
    items = "".join(
        f'<button id="item{i}" type="button" onclick="pick({i})">{lab("Item", long_form, i)}</button>'
        for i in range(n))
    return f"""<!doctype html><title>List</title><body><div id="rows">{items}</div>
<button id="ctl-filter" type="button">Filter even</button>
<button id="ctl-sort" type="button">Sort reverse</button>
<button id="ctl-page" type="button">Next page</button>
<button id="ctl-edit" type="button">Edit first</button>
<button id="ctl-append" type="button">Append row</button>
<div id="result">PENDING</div>
<script>
function pick(i){{document.getElementById('result').textContent='SUCCESS picked '+i}}
const rows=document.getElementById('rows');
document.getElementById('ctl-filter').onclick=()=>{{
  [...rows.children].forEach((c,i)=>c.style.display=i%2?'none':'')}};
document.getElementById('ctl-sort').onclick=()=>{{
  [...rows.children].reverse().forEach(c=>rows.appendChild(c))}};
document.getElementById('ctl-page').onclick=()=>{{ rows.innerHTML='';
  for(let i={n};i<{n}+{max(5, n//2)};i++){{ const b=document.createElement('button');
    b.id='item'+i; b.type='button'; b.textContent='{"Item" if not long_form else LONG} '+i;
    b.onclick=()=>pick(i); rows.appendChild(b); }} }};
document.getElementById('ctl-edit').onclick=()=>{{
  const v=[...rows.children].find(c=>c.style.display!=='none');
  if(v) v.textContent=v.textContent+' edited'; }};
document.getElementById('ctl-append').onclick=()=>{{ const b=document.createElement('button');
  b.id='item-extra'; b.type='button'; b.textContent='{"Item extra" if not long_form else LONG+" extra"}';
  b.onclick=()=>pick(9999); rows.appendChild(b); }};
</script></body>"""

def modal_page(k, long_form):
    base = "".join(f'<button id="nav{i}" type="button">{lab("Nav", long_form, i)}</button>' for i in range(4))
    modal = "".join(f'<button id="m{i}" type="button">{lab("Modal action", long_form, i)}</button>' for i in range(k))
    tab_a = "".join(f'<button id="ta{i}" type="button">{lab("Tab A item", long_form, i)}</button>' for i in range(k))
    tab_b = "".join(f'<button id="tb{i}" type="button">{lab("Tab B item", long_form, i)}</button>' for i in range(k))
    return f"""<!doctype html><title>App</title><body>{base}
<button id="open" type="button">Open dialog</button>
<button id="tab-a" type="button">Tab A</button>
<button id="tab-b" type="button">Tab B</button>
<button id="route" type="button">Go settings</button>
<div id="panel">{tab_a}</div>
<div id="modal" style="display:none">{modal}
<button id="close" type="button">Close dialog</button></div>
<button id="toast" type="button" style="display:none">Saved</button>
<div id="result">PENDING</div>
<script>
const $=id=>document.getElementById(id);
$('open').onclick=()=>$('modal').style.display='';
$('close').onclick=()=>{{ $('modal').style.display='none';
  $('toast').style.display=''; $('result').textContent='SUCCESS modal {k}'; }};
$('tab-a').onclick=()=>$('panel').innerHTML=`{tab_a}`;
$('tab-b').onclick=()=>$('panel').innerHTML=`{tab_b}`;
$('route').onclick=()=>{{ location.hash='settings'; document.title='Settings';
  $('route').textContent='Settings page'; }};
</script></body>"""

PAGES = {}
TASKS = []  # (name, category, path, steps, expected_result)
# steps: list of ("observe",) | ("fill", sel, val) | ("click", sel)
for v in range(16):
    n = 6 + v  # 6..21 fields
    long_form = v % 2 == 1
    path = f"/form{v}"; PAGES[path] = form_page(n, long_form)
    steps = [("observe",)]
    for i in range(n - 1):
        steps += [("fill", f"#f{i}", f"value-{i}"), ("observe",)]
    steps += [("click", "#submit"), ("observe",),
              ("fill", f"#f{n-1}", "last"), ("observe",),
              ("click", "#submit"), ("observe",)]
    TASKS.append((f"form-{v}", "form", path, steps, f"SUCCESS form {n}"))
for v in range(16):
    n = 10 + 2 * v  # 10..40 rows
    long_form = v % 2 == 1
    path = f"/list{v}"; PAGES[path] = list_page(n, long_form)
    steps = [("observe",),
             ("click", "#ctl-filter"), ("observe",),
             ("click", "#ctl-sort"), ("observe",),
             ("click", "#ctl-page"), ("observe",),
             ("click", "#ctl-edit"), ("observe",),
             ("click", "#ctl-append"), ("observe",),
             ("click", f"#item{n}"), ("observe",)]
    TASKS.append((f"list-{v}", "list", path, steps, f"SUCCESS picked {n}"))
for v in range(16):
    k = 3 + (v % 8)  # 3..10 modal/tab items
    long_form = v % 2 == 1
    path = f"/modal{v}"; PAGES[path] = modal_page(k, long_form)
    steps = [("observe",),
             ("click", "#open"), ("observe",),
             ("click", "#tab-b"), ("observe",),
             ("click", "#route"), ("observe",),
             ("click", "#tab-a"), ("observe",),
             ("click", "#close"), ("observe",),
             ("observe",)]
    TASKS.append((f"modal-{v}", "modal", path, steps, f"SUCCESS modal {k}"))

class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = PAGES.get(self.path.split("?")[0], PAGES["/form0"]).encode()
        self.send_response(200); self.send_header("Content-Length", str(len(body)))
        self.end_headers(); self.wfile.write(body)
    def log_message(self, *a): pass

srv = http.server.HTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
BASE = f"http://127.0.0.1:{srv.server_address[1]}"

class Session:
    def __init__(self, home):
        # Distinct HOME per arm: two live Chromes sharing one profile
        # dir corrupt each other's runs (found in first bench attempt).
        os.makedirs(home, exist_ok=True)
        if os.getuid() == 0:
            subprocess.run(["chown", "nobody:nogroup", home], check=False)
        cmd = [BIN, "--jsonl", "--terse"]
        if os.getuid() == 0:
            cmd = ["setpriv", "--reuid=nobody", "--regid=nogroup", "--clear-groups"] + cmd
        self.p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE, text=True,
                                  env={"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": home})
        self.seq = 0
    def op(self, **kw):
        self.seq += 1
        t0 = time.perf_counter()
        self.p.stdin.write(json.dumps({"id": self.seq, **kw}) + "\n"); self.p.stdin.flush()
        line = self.p.stdout.readline()
        ms = (time.perf_counter() - t0) * 1000
        if not line:
            raise RuntimeError(f"empty reply for {kw}; stderr={self.p.stderr.read()[:500]}")
        return json.loads(line), len(line.encode()), ms
    def close(self):
        try: self.op(op="exit")
        except Exception: pass
        self.p.wait(timeout=10)

def label_text(v):
    return v.get("text", "") if isinstance(v, dict) else v

class View:
    """Client rebuild from terse delta patches (docs/DIFF.md)."""
    def __init__(self): self.rows = {}; self.order = []
    def apply(self, r):
        if "b" not in r:  # reset
            self.rows = {}; prev = []
        else:
            prev = list(self.order)
        for ref in r.get("x", []):
            self.rows.pop(ref, None)
        for ref, diff in r.get("h", []):
            row = self.rows.setdefault(ref, [None, None])
            if "label" in diff: row[1] = label_text(diff["label"])
            if "id" in diff: row[0] = diff["id"]
        added = []
        for t in r.get("a", []):
            extras = t[3] if len(t) > 3 else {}
            self.rows[t[0]] = [extras.get("i"), t[2]]
            added.append(t[0])
        if "o" in r:
            self.order = list(r["o"])
        else:
            self.order = [x for x in prev if x in self.rows] + added
    def seq(self):
        return [tuple(self.rows[r]) for r in self.order]

def run_task(sess, task, delta):
    name, cat, path, steps, expected = task
    obs_bytes = 0; total_bytes = 0; obs_ms = []; refs = set()
    seqs = []; view = View(); errors = []
    r, b, _ = sess.op(op="navigate", url=BASE + path, timeoutMs=30000)
    total_bytes += b
    if "r" not in r: errors.append(f"navigate: {r}")
    for step in steps:
        if step[0] == "observe":
            kw = {"op": "discover", "limit": 128, "timeoutMs": 10000}
            if delta: kw["delta"] = True
            r, b, ms = sess.op(**kw)
            obs_bytes += b; total_bytes += b; obs_ms.append(ms)
            if "r" not in r:
                errors.append(f"discover: {r}"); seqs.append(None); continue
            if delta:
                view.apply(r["r"]); seqs.append(view.seq())
                refs.update(view.order)
            else:
                rows = []
                for t in r["r"].get("e", []):
                    extras = t[3] if len(t) > 3 else {}
                    rows.append((extras.get("i"), t[2])); refs.add(t[0])
                seqs.append(rows)
        elif step[0] == "fill":
            r, b, _ = sess.op(op="fill", target=step[1], value=step[2], timeoutMs=10000)
            total_bytes += b
            if "r" not in r: errors.append(f"fill {step[1]}: {r}")
        elif step[0] == "click":
            r, b, _ = sess.op(op="click", target=step[1], timeoutMs=10000)
            total_bytes += b
            if "r" not in r: errors.append(f"click {step[1]}: {r}")
    r, b, _ = sess.op(op="extract", target="#result", mode="text", maxBytes=128, timeoutMs=5000)
    total_bytes += b
    got = r.get("r", {}).get("t", "")
    return {"obs_bytes": obs_bytes, "total_bytes": total_bytes, "obs_ms": obs_ms,
            "distinct_refs": len(refs), "seqs": seqs, "errors": errors,
            "success": got.strip() == expected, "result": got.strip()}

# Arms run sequentially, one live Chrome at a time: two concurrent
# Chromes on this 1.5-shared-CPU VM starve each other and the second
# session's navigations time out (measured; B alone is clean). Pairing
# is by deterministic task, so arm order cannot change the fixtures.
ARM = sys.argv[3] if len(sys.argv) > 3 else "both"  # a | b | both
PARTIAL = OUT + ".partial.json"
arms = {"a": {}, "b": {}}
if os.path.exists(PARTIAL):
    arms = json.load(open(PARTIAL))
t_start = time.time()
for arm, delta in (("a", True), ("b", False)):
    if ARM not in ("both", arm):
        continue
    if all(t[0] in arms[arm] for t in TASKS):
        continue
    sess = Session(f"/tmp/nexus-delta-home-{arm}")
    for task in TASKS:
        if task[0] in arms[arm]:
            continue
        r = run_task(sess, task, delta=delta)
        r["seqs"] = [[list(x) if x is not None else None for x in s] if s is not None else None
                     for s in r["seqs"]]
        arms[arm][task[0]] = r
        print(f"{arm} {task[0]:10s} obs={r['obs_bytes']:6d}B ok={r['success']} "
              f"err={len(r['errors'])}", flush=True)
        with open(PARTIAL, "w") as f:
            json.dump(arms, f)
    sess.close()
if not all(t[0] in arms["a"] and t[0] in arms["b"] for t in TASKS):
    print(f"partial: a={len(arms['a'])} b={len(arms['b'])} of {len(TASKS)} in {PARTIAL}")
    sys.exit(0)

results, mismatches = [], []
for task in TASKS:
    a, b = arms["a"][task[0]], arms["b"][task[0]]
    task_mismatch = [{"step": i, "delta_view": sa, "full_view": sb}
                     for i, (sa, sb) in enumerate(zip(a["seqs"], b["seqs"])) if sa != sb]
    if task_mismatch:
        mismatches.append({"task": task[0], "steps": task_mismatch[:2]})
    results.append({
        "task": task[0], "category": task[1],
        "observations": len(a["seqs"]),
        "a_obs_bytes": a["obs_bytes"], "b_obs_bytes": b["obs_bytes"],
        "reduction": round(1 - a["obs_bytes"] / b["obs_bytes"], 4) if b["obs_bytes"] else None,
        "a_total_bytes": a["total_bytes"], "b_total_bytes": b["total_bytes"],
        "a_distinct_refs": a["distinct_refs"], "b_distinct_refs": b["distinct_refs"],
        "a_success": a["success"], "b_success": b["success"],
        "errors": a["errors"] + b["errors"],
        "rebuild_mismatch_steps": len(task_mismatch),
        "_a_ms": a["obs_ms"], "_b_ms": b["obs_ms"],
    })

def agg(rows):
    A = sum(r["a_obs_bytes"] for r in rows); B = sum(r["b_obs_bytes"] for r in rows)
    return {"tasks": len(rows), "a_bytes": A, "b_bytes": B,
            "reduction": round(1 - A / B, 4) if B else None,
            "median_task_reduction": round(statistics.median(r["reduction"] for r in rows), 4),
            "min_task_reduction": min(r["reduction"] for r in rows),
            "max_task_reduction": max(r["reduction"] for r in rows)}

overall = agg(results)
by_cat = {c: agg([r for r in results if r["category"] == c]) for c in ("form", "list", "modal")}
rng = random.Random(20261219)
boots = []
for _ in range(10000):
    sample = [results[rng.randrange(len(results))] for _ in results]
    A = sum(r["a_obs_bytes"] for r in sample); B = sum(r["b_obs_bytes"] for r in sample)
    boots.append(1 - A / B)
boots.sort()
ci = [round(boots[int(0.025 * len(boots))], 4), round(boots[int(0.975 * len(boots))], 4)]

def pct(vals, q):
    vals = sorted(vals); return round(vals[min(len(vals) - 1, int(q * len(vals)))], 2)
a_ms = [m for r in results for m in r["_a_ms"]]
b_ms = [m for r in results for m in r["_b_ms"]]
for r in results:
    del r["_a_ms"], r["_b_ms"]

summary = {
    "bench": "DELTA-BENCH-01", "binary": BIN,
    "environment": "VM shared CPU, local HTTP fixtures, real Chrome, terse both arms",
    "tasks": len(results), "wall_s": round(time.time() - t_start, 1),
    "overall": overall, "by_category": by_cat,
    "bootstrap_ci95_reduction": ci,
    "kill_criterion": "aggregate reduction < 50% => byte claim withdrawn",
    "kill_triggered": overall["reduction"] < 0.5,
    "rebuild_mismatch_tasks": len(mismatches),
    "a_success": sum(r["a_success"] for r in results),
    "b_success": sum(r["b_success"] for r in results),
    "errors": sum(len(r["errors"]) for r in results),
    "obs_latency_ms": {"a_p50": pct(a_ms, .5), "a_p95": pct(a_ms, .95),
                       "b_p50": pct(b_ms, .5), "b_p95": pct(b_ms, .95)},
    "distinct_refs_total": {"a": sum(r["a_distinct_refs"] for r in results),
                            "b": sum(r["b_distinct_refs"] for r in results)},
    "mismatches": mismatches,
    "results": results,
}
os.makedirs(os.path.dirname(OUT) or ".", exist_ok=True)
with open(OUT, "w") as f:
    json.dump(summary, f, indent=1)
print(json.dumps({k: v for k, v in summary.items() if k not in ("results", "mismatches")}, indent=1))
