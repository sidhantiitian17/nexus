#!/usr/bin/env python3
"""TRUST-01 release proof: local signals, no network."""
import json, os, subprocess, tempfile, pathlib, sys, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from standing_yes import person_says_yes
BIN = os.environ.get("NEXUS_BIN", "native/target/release/nexus")
home = tempfile.mkdtemp(prefix="trust-proof-")
env = dict(os.environ, NEXUS_HOME=home, HOME=home)
fails = []
def run(*args):
    p = subprocess.run([BIN, *args], capture_output=True, text=True, env=env)
    try: data = json.loads(p.stdout.strip().splitlines()[-1])
    except Exception: data = {}
    return p.returncode, data, p.stdout + p.stderr
def check(name, cond, extra=""):
    print(("PASS " if cond else "FAIL ") + name, extra)
    if not cond: fails.append(name)

rc, d, _ = run("trust", "check", "https://www.amazon.in/x", "--brand", "amazon", "--action", "payment", "--at", "1800000000")
r = d.get("result", {})
check("genuine brand verified", rc == 0 and r.get("label") == "verified", r.get("label"))
check("payment handoff important step", r.get("handoff", {}).get("required") is True and len(r.get("handoff", {}).get("resume_token") or "") == 64)
rc, d, _ = run("trust", "check", "https://www.amazon.in/x", "--brand", "amazon", "--at", "1800000000")
check("browse no handoff", d.get("result", {}).get("handoff", {}).get("required") is False)
rc, d, _ = run("trust", "check", "https://new-shop.example.com/x", "--at", "1800000000")
r = d.get("result", {})
check("https unknown not_verified", r.get("label") == "not_verified")
rc, d, out = run("trust", "check", "https://amaz0n.in/login", "--brand", "amazon", "--action", "login", "--form", "password", "--at", "1800000000")
check("lookalike suspicious/blocked", d.get("result", {}).get("label") in ("suspicious", "blocked"))
rc, d, _ = run("trust", "check", "https://amazon.secure.example.com/pay", "--brand", "amazon", "--action", "payment", "--at", "1800000000")
check("brand subdomain trap", d.get("result", {}).get("label") in ("suspicious", "blocked"))
for name, url in [("punycode", "https://xn--amzon-5ya.in/login"), ("ip http", "http://203.0.113.9/pay"), ("at confusion", "https://amazon.in@evil.example.com/pay")]:
    rc, d, out = run("trust", "check", url, "--brand", "amazon", "--action", "payment", "--form", "card", "--at", "1800000000")
    check(name + " blocked", d.get("result", {}).get("label") == "blocked")

offers = [
  {"id":"cheap-unknown","url":"https://super-sasta.example.com/x","price_minor":10000,"currency":"INR","brand":"amazon","seller_identity":False,"refund_policy":False,"contact":False,"urgent_language":True,"image_url":"https://super-sasta.example.com/x.jpg","image_source":"screenshot","image_alt":"product"},
  {"id":"amazon","url":"https://www.amazon.in/x","price_minor":50000,"currency":"INR","brand":"amazon","seller_identity":True,"refund_policy":True,"contact":True,"image_url":"https://www.amazon.in/x.jpg","image_source":"product","image_variant":"black","image_hash":"abc123","expected_image_hash":"abc123","image_alt":"product black"},
  {"id":"flipkart","url":"https://www.flipkart.com/x","price_minor":52000,"currency":"INR","brand":"flipkart","seller_identity":True,"refund_policy":True,"contact":True},
]
of = pathlib.Path(home) / "offers.json"; of.write_text(json.dumps(offers))
rc, d, _ = run("trust", "compare", "--file", str(of), "--at", "1800000000")
r = d.get("result", {})
check("cheapest overall unknown", r.get("cheapest_overall") == "cheap-unknown")
check("verified recommended", r.get("recommended") == "amazon")
check("sasta verified nahi warning", "verified nahi" in (r.get("warning") or ""))
scr = r.get("screen", {})
cards = {c["id"]: c for c in scr.get("cards", [])}
check("option image product/screenshot labelled", cards.get("amazon",{}).get("image_source")=="product" and cards.get("cheap-unknown",{}).get("image_source")=="screenshot" and bool(cards.get("amazon",{}).get("thumbnail_key")))
check("screen relevant-only approval workflow", scr.get("result_first") is True and scr.get("relevant_only") is True and scr.get("reasoning_hidden") is True and scr.get("approval_required") is True and len(scr.get("workflow_hash") or "") == 64)
of.write_text(json.dumps([offers[0]]))
rc, d, _ = run("trust", "compare", "--file", str(of), "--at", "1800000000")
check("all unknown no recommendation", d.get("result", {}).get("recommended") is None)

rc, d, _ = run("trust", "registry", "add", "https://shop.example.com")
check("registry add needs confirm", rc == 2)
rc, d, out = run("trust", "registry", "add", "https://shop.example.com", "--confirm")
check("an agent's own confirm trusts nothing",
      rc != 0 and d.get("error", {}).get("code") == "TRUST_HUMAN_ONLY")
person_says_yes(out)
rc, d, _ = run("trust", "registry", "add", "https://shop.example.com", "--confirm")
check("registry add", rc == 0)
rc, d, _ = run("trust", "check", "https://shop.example.com/pay", "--action", "payment", "--at", "1800000000")
check("user trusted verified", d.get("result", {}).get("label") == "verified")
signed = pathlib.Path(home) / "human-yes.json"; kept = signed.read_text(); signed.write_text("{}")
rc, d, _ = run("trust", "check", "https://shop.example.com/pay", "--action", "payment", "--at", "1800000000")
check("registry entry without the signature is not trusted", d.get("result", {}).get("label") == "not_verified")
signed.write_text(kept)
rc, d, _ = run("trust", "registry", "remove", "https://shop.example.com")
check("registry remove", rc == 0 and d.get("result", {}).get("removed") is True)

rc, d, _ = run("trust", "check", "https://new-shop.example.com/pay", "--action", "payment", "--at", "100")
check("not verified stop_for_user", d.get("result", {}).get("decision") == "stop_for_user")
T = int(time.time())
grant = ("trust", "override", "grant", "https://new-shop.example.com", "--action", "payment", "--expires-at", str(T + 3600), "--confirm")
rc, d, out = run(*grant)
check("an agent's own override allows nothing",
      rc != 0 and d.get("error", {}).get("code") == "TRUST_HUMAN_ONLY")
person_says_yes(out)
rc, d, _ = run(*grant)
check("override grant", rc == 0)
rc, d, _ = run("trust", "check", "https://new-shop.example.com/pay", "--action", "payment", "--at", str(T + 100))
check("override allows scoped", d.get("result", {}).get("decision") == "allow_with_override")
rc, d, _ = run("trust", "check", "https://new-shop.example.com/pay", "--action", "payment", "--at", str(T + 7200))
check("override expiry stops", d.get("result", {}).get("decision") == "stop_for_user")
rc, d, _ = run("trust", "override", "revoke", "https://new-shop.example.com", "--action", "payment")
check("override revoke", rc == 0)

rc, d, out = run("trust", "check", "https://user:secretpass@evil.example.com/pay?otp=123456", "--action", "payment", "--at", "100")
check("credentials not echoed", "secretpass" not in out and "123456" not in out)
rc, d, out = run("trust", "check", "https://x.example.com", "--bogus=s3cr3t")
check("strict unknown flag rc2 no echo", rc == 2 and "s3cr3t" not in out)
reg = pathlib.Path(home) / "trust-registry.json"
check("registry 0600", oct(reg.stat().st_mode)[-3:] == "600")
txt = reg.read_text().replace('"schema_version": 1', '"schema_version": 2', 1)
reg.write_text(txt)
rc, d, _ = run("trust", "registry", "list")
check("tamper fail closed", rc != 0)

total = 27
print(f"trust-proof: {total-len(fails)}/{total} PASS" if not fails else f"FAILURES {fails}")
sys.exit(1 if fails else 0)
