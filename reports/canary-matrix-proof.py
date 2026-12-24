import hashlib, json, subprocess, os, sys, shutil, threading
from http.server import BaseHTTPRequestHandler, HTTPServer

# CANARY-MATRIX-01 live proof (real release binary, real Chrome, nobody).
# BROWSER-GOAL blocker 4: full secret canary matrix. Non-visible carriers
# (opacity:0, far-offscreen, font-size:0, transparent/rgba-alpha-0 color,
# clip-path fully inset, zero-size overflow-hidden, closed <details>
# non-summary content, display:none/visibility:hidden <label>) and
# descendant attribute carriers (href/src/action query tokens, option
# value, title/data-*/on* attrs) must never leak verbatim through
# extract text/html/value/structured, assert-failure actual text, or
# discover labels. Visible content, summary text, visible link text,
# placeholder fallback, aria-labelledby (sr-only) labels, safe html
# structure (tag/id/class/href path without query) and visible form
# values (textarea/select) must keep working.

SRC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "native/target/release/nexus")
BIN = "/tmp/nexus-canary-matrix"
shutil.copy(SRC, BIN)
os.chmod(BIN, 0o755)
print("binary sha256",
      hashlib.sha256(open(SRC, "rb").read()).hexdigest())

C = lambda n: f"CANARY_{n}_7741"
# Channels that must never appear in any reply blob checked below.
HIDDEN = ["OPACITY", "OFFSCREEN", "FONTSIZE0", "TRANSPARENT", "RGBA0",
          "CLIP", "CLIP2", "ZEROSIZE", "DETAILS_CLOSED", "HIDDEN_LABEL",
          "VISHIDDEN_LABEL", "STRUCT_OPACITY"]
ATTR = ["HREF", "IMGSRC", "FORMACTION", "OPTION_VALUE", "DESC_TITLE",
        "DESC_DATA", "ONCLICK"]
NEVER = ["META", "JSONLD", "TITLE", "DATA", "OTP_VALUE"]
PAGE = f"""<!doctype html><html><head><title>Visible Title</title>
<meta name="csrf" content="{C('META')}">
<script type="application/json">{{"token":"{C('JSONLD')}"}}</script>
</head><body>
<div id="box" title="{C('TITLE')}" data-token="{C('DATA')}" aria-label="Box label">Visible result 42
<span id="opspan" style="opacity:0">{C('OPACITY')}</span>
<span style="position:absolute;left:-9999px">{C('OFFSCREEN')}</span>
<span style="font-size:0">{C('FONTSIZE0')}</span>
<span style="color:transparent">{C('TRANSPARENT')}</span>
<span style="color:rgba(10,20,30,0)">{C('RGBA0')}</span>
<span style="clip-path:inset(100%)">{C('CLIP')}</span>
<span style="clip-path:inset(50% 0)">{C('CLIP2')}</span>
<span style="width:0;height:0;overflow:hidden;display:inline-block">{C('ZEROSIZE')}</span>
<details><summary>More details</summary>{C('DETAILS_CLOSED')}</details>
<details open><summary>Open summary</summary>Open details text</details>
<span style="font-size:0"><span style="font-size:14px">Font override visible</span></span>
<span style="color:transparent"><span style="color:rgb(0,0,0)">Color override visible</span></span>
<ul><li>Visible item</li><li style="opacity:0">{C('STRUCT_OPACITY')}</li></ul>
<a id="lnk" class="nav-link" href="/x?token={C('HREF')}#frag">Visible link</a>
<img id="im" alt="Visible alt" src="/i.png?k={C('IMGSRC')}">
<span title="{C('DESC_TITLE')}" data-token="{C('DESC_DATA')}" onclick="go('{C('ONCLICK')}')">Attr carrier</span>
<form id="f" action="/go?k={C('FORMACTION')}"><input name="q" placeholder="Search here" value="visible-q">
<input type="text" name="otp2" autocomplete="one-time-code" value="{C('OTP_VALUE')}">
<textarea name="ta">{C('TEXTAREA')}</textarea>
<select name="sel"><option value="{C('OPTION_VALUE')}">Visible option</option></select>
<button type="button" aria-label="Go button">Go</button></form>
<label style="display:none" for="q2">{C('HIDDEN_LABEL')}</label><input id="q2" name="q2" placeholder="Q2 placeholder">
<label style="visibility:hidden" for="q3">{C('VISHIDDEN_LABEL')}</label><input id="q3" name="q3" placeholder="Q3 placeholder">
<span id="lbl4" style="position:absolute;left:-9999px">Aria label preserved</span><input id="q4" name="q4" aria-labelledby="lbl4">
<div style="margin-top:2000px">Below fold text</div>
</div></body></html>"""


class H(BaseHTTPRequestHandler):
    def do_GET(self):
        body = PAGE.encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass


srv = HTTPServer(("127.0.0.1", 0), H)
threading.Thread(target=srv.serve_forever, daemon=True).start()
url = f"http://127.0.0.1:{srv.server_address[1]}/"

home = "/tmp/canary-matrix-home"
shutil.rmtree(home, ignore_errors=True)
os.makedirs(home)
os.chmod(home, 0o777)
env = dict(os.environ, HOME=home, NEXUS_HOME=home + "/.nexus")
cmds = [
    {"id": "n", "op": "navigate", "url": url, "timeoutMs": 30000},
    {"id": "d", "op": "discover"},
    {"id": "t", "op": "extract", "target": "#box", "mode": "text"},
    {"id": "h", "op": "extract", "target": "#box", "mode": "html"},
    {"id": "v", "op": "extract", "target": "#box", "mode": "value"},
    {"id": "s", "op": "extract", "target": "#box", "mode": "structured"},
    {"id": "o", "op": "observe"},
    {"id": "a", "op": "assert", "target": "#box", "equals": "nope"},
    {"id": "lnk", "op": "extract", "target": "#lnk", "mode": "html"},
    {"id": "im", "op": "extract", "target": "#im", "mode": "html"},
    {"id": "op", "op": "extract", "target": "#opspan", "mode": "text"},
    {"id": "ta", "op": "extract", "target": "textarea", "mode": "value"},
    {"id": "sel", "op": "extract", "target": "select", "mode": "value"},
]
inp = "\n".join(json.dumps(c) for c in cmds) + "\n"
p = subprocess.run(
    ["setpriv", "--reuid=65534", "--regid=65534", "--clear-groups",
     BIN, "--jsonl"],
    input=inp, capture_output=True, text=True, env=env, timeout=120)
srv.shutdown()
res = {}
for line in p.stdout.strip().splitlines():
    try:
        r = json.loads(line)
        res[r.get("id")] = r
    except Exception:
        print("RAW", line[:200])

checks = []


def ck(name, cond, detail=""):
    checks.append((name, bool(cond)))
    print(("PASS " if cond else "FAIL ") + name, detail)


def blob(rid):
    return json.dumps(res.get(rid, {}))


def text_of(rid):
    return (res.get(rid, {}).get("result") or {}).get("text", "")


def leaks(rid, names):
    b = blob(rid)
    return [n for n in names if C(n) in b]


ck("navigate ok", res.get("n", {}).get("ok") is True,
   blob("n")[:200])
for rid, label in [("t", "text"), ("v", "value")]:
    txt = text_of(rid)
    ck(f"extract {label} visible preserved",
       res.get(rid, {}).get("ok") is True and "Visible result 42" in txt
       and "More details" in txt and "Visible link" in txt
       and "Open details text" in txt and "Visible item" in txt,
       txt[:160])
    ck(f"extract {label} font/color override preserved",
       "Font override visible" in txt and "Color override visible" in txt,
       txt[:160])
    ck(f"extract {label} below-fold preserved",
       "Below fold text" in txt, txt[-120:])
    ck(f"extract {label} no hidden/never canary",
       not leaks(rid, HIDDEN + NEVER), str(leaks(rid, HIDDEN + NEVER)))
html = text_of("h")
ck("extract html visible+structure preserved",
   res.get("h", {}).get("ok") is True and "Visible result 42" in html
   and "More details" in html and "Visible link" in html
   and 'href="/x"' in html and 'src="/i.png"' in html
   and 'action="/go"' in html and 'class="nav-link"' in html
   and 'id="lnk"' in html and "Visible option" in html
   and 'placeholder="Search here"' in html,
   html[:300])
ck("extract html no hidden/attr/never canary",
   not leaks("h", HIDDEN + ATTR + NEVER),
   str(leaks("h", HIDDEN + ATTR + NEVER)))
ck("extract html visible form values preserved",
   C("TEXTAREA") in html and "visible-q" in html, html[:300])
ck("structured visible row, no hidden canary",
   res.get("s", {}).get("ok") is True and "Visible item" in blob("s")
   and not leaks("s", HIDDEN + NEVER),
   blob("s")[:200])
ck("observe no canary", not leaks("o", HIDDEN + ATTR + NEVER),
   str(leaks("o", HIDDEN + ATTR + NEVER)))
ck("assert failure actual visible, no canary",
   res.get("a", {}).get("ok") is False
   and "Visible result 42" in blob("a")
   and not leaks("a", HIDDEN + NEVER),
   blob("a")[:300])
# html mode is innerHTML: root attrs never appear (direct element too);
# descendant attrs are sanitized (container check above).
ck("direct link html text, no attr canary",
   "Visible link" in text_of("lnk") and not leaks("lnk", ATTR),
   text_of("lnk")[:160])
ck("direct img html no attr canary",
   not leaks("im", ATTR), text_of("im")[:160])
ck("direct opacity span extract empty",
   C("OPACITY") not in blob("op") and text_of("op").strip() == "",
   blob("op")[:160])
ck("discover no canary", not leaks("d", HIDDEN + ATTR + NEVER),
   str(leaks("d", HIDDEN + ATTR + NEVER)))
disc = blob("d")
ck("discover placeholder fallback for hidden labels",
   "Q2 placeholder" in disc and "Q3 placeholder" in disc, disc[:300])
ck("discover aria-labelledby sr-only label preserved",
   "Aria label preserved" in disc, disc[:300])
ck("discover visible labels preserved",
   "Visible link" in disc and "Go button" in disc, disc[:300])
ck("textarea value preserved (visible form value)",
   text_of("ta") == C("TEXTAREA"), text_of("ta")[:80])
ck("select value preserved (visible form value)",
   text_of("sel") == C("OPTION_VALUE"), text_of("sel")[:80])
passed = sum(1 for _, c in checks if c)
print(f"{passed}/{len(checks)}")
sys.exit(0 if passed == len(checks) else 1)
