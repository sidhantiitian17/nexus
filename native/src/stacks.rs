//! STACKS-02: 5 tech-stack generators Nexus binary ke andar.
//!
//! STACKS-01 mein workflow specs prefed hue the (native/workflows/*.json)
//! lekin generators reports/stacks/ mein bahar the. Ab generation bhi
//! andar hai: `nexus ide new <stack> spec.json outdir` poora gated
//! project binary se banata hai. Har stack ek app shape hai (prototype
//! jaisi hi imaandaari): web-frontend vanilla SPA, backend-api stdlib
//! Python + sqlite, mobile offline PWA, data-ml stdlib logistic
//! pipeline, devops Docker/compose/CI. Templates STACKS-01 prototypes
//! se port hue hain, spec se parameterised.
//!
//! Gates: jo check machine par chal sakta hai woh asal mein chalta hai
//! (node/python subprocess, internal security/a11y/static scan, smoke).
//! Jo bahar ka tool maangta hai jo machine par nahi (Docker build,
//! native mobile SDK) woh `declared-unverified` rehta hai — jhootha
//! pass kabhi nahi. Overall `ok` ka matlab: koi verified gate fail
//! nahi; `unverified` list alag se saaf dikhti hai.

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub const STACKS: [&str; 5] = ["web-frontend", "backend-api", "mobile", "data-ml", "devops"];

pub fn is_stack(s: &str) -> bool {
    STACKS.contains(&s)
}

// ---------------------------------------------------------------- common

struct Common {
    app: String,
    problem: String,
    custom: Vec<String>,
}

fn valid_app(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 40
        && s.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn valid_field(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 40
        && s.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn common(spec: &Value) -> Result<Common, String> {
    let app = spec["app_name"].as_str().ok_or("app_name chahiye")?;
    if !valid_app(app) {
        return Err(format!("app_name galat: {app} (chhota akshar, digit, -)"));
    }
    let problem = spec["problem"].as_str().ok_or("problem chahiye")?.trim();
    if problem.is_empty() || problem.len() > 500 {
        return Err("problem khaali ya bahut lamba".into());
    }
    let custom = spec["custom_instructions"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Ok(Common {
        app: app.to_string(),
        problem: problem.to_string(),
        custom,
    })
}

#[derive(Clone)]
struct Fld {
    name: String,
    kind: String,
}

fn fields(spec: &Value, kinds: &[&str]) -> Result<Vec<Fld>, String> {
    let raw = spec["fields"].as_array().ok_or("fields array chahiye")?;
    if raw.is_empty() || raw.len() > 20 {
        return Err("fields 1..=20 hone chahiye".into());
    }
    let mut out: Vec<Fld> = Vec::new();
    for f in raw {
        let name = f["name"].as_str().ok_or("field name chahiye")?;
        let kind = f["kind"].as_str().ok_or("field kind chahiye")?;
        if !valid_field(name) || ["id", "created_at"].contains(&name) {
            return Err(format!("field naam galat/reserved: {name}"));
        }
        if !kinds.contains(&kind) {
            return Err(format!("field kind galat: {kind} ({})", kinds.join("|")));
        }
        if out.iter().any(|x| x.name == name) {
            return Err(format!("duplicate field: {name}"));
        }
        out.push(Fld {
            name: name.into(),
            kind: kind.into(),
        });
    }
    Ok(out)
}

fn esc_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn title_of(app: &str) -> String {
    app.split('-')
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_ascii_uppercase().to_string() + c.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn workflow_json(stack: &str) -> String {
    let text = match stack {
        "web-frontend" => include_str!("../workflows/web-frontend.json"),
        "backend-api" => include_str!("../workflows/backend-api.json"),
        "mobile" => include_str!("../workflows/mobile.json"),
        "data-ml" => include_str!("../workflows/data-ml.json"),
        _ => include_str!("../workflows/devops.json"),
    };
    let v: Value = serde_json::from_str(text).unwrap_or_else(|_| json!({"stack": stack}));
    serde_json::to_string_pretty(&v).unwrap_or_default() + "\n"
}

fn readme_agents(
    stack: &str,
    c: &Common,
    run_lines: &str,
    gates_line: &str,
) -> Vec<(String, String)> {
    let custom = if c.custom.is_empty() {
        "- (koi custom instruction nahi)".to_string()
    } else {
        c.custom
            .iter()
            .map(|x| format!("- {x}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    vec![
        (
            "README.md".into(),
            format!(
                "# {}\n\n{}\n\n## Chalao\n\n{}\n\n## Custom instructions (priority)\n\n{}\n\nNexus proven workflow ({}) se generated. Gates: {}.\nChange chahiye toh spec badal kar regen karo, generated code haath se mat bigaado.\n",
                c.app, c.problem, run_lines, custom, stack, gates_line
            ),
        ),
        (
            "AGENTS.md".into(),
            format!(
                "# Agent instructions — {}\n\n## Custom instructions (sabse pehle, priority)\n\n{}\n\n## Proven workflow rules ({})\n\n- Architecture decision tumhara, build practice workflow ki: {} — har change ke baad.\n- Safety gates custom instruction se band nahi hote.\n- Paisa integer paise mein, secret kabhi code/spec mein nahi, input fail-closed.\n- workflow.json mein poora machine-readable workflow hai.\n",
                c.app, custom, stack, gates_line
            ),
        ),
        ("workflow.json".into(), workflow_json(stack)),
    ]
}

fn spec_file(spec: &Value) -> (String, String) {
    (
        "spec.json".into(),
        serde_json::to_string_pretty(spec).unwrap_or_default() + "\n",
    )
}

fn get<'a>(files: &'a [(String, String)], name: &str) -> Option<&'a str> {
    files
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, b)| b.as_str())
}

fn secret_findings(files: &[(String, String)], skip: &[&str]) -> Vec<String> {
    // Literal secret: password/secret/token/api_key = "..." (env ref nahi)
    let mut out = Vec::new();
    for (name, body) in files {
        if skip.contains(&name.as_str()) {
            continue;
        }
        for line in body.lines() {
            let low = line.to_lowercase();
            for key in ["password", "secret", "api_key", "api-key", "api_token"] {
                if let Some(pos) = low.find(key) {
                    let rest = &line[pos + key.len()..];
                    let rest = rest.trim_start();
                    if let Some(v) = rest.strip_prefix('=').or_else(|| rest.strip_prefix(':')) {
                        let v = v.trim().trim_matches(|ch| ch == '"' || ch == '\'');
                        let benign = v.is_empty()
                            || v.starts_with("${")
                            || v.starts_with("os.environ")
                            || v.starts_with("process.env")
                            || v == "CHANGE_ME"
                            || v.starts_with('<')
                            || v.contains("environ")
                            || v.contains("getenv");
                        if !benign && v.len() >= 4 && !v.contains(' ') {
                            out.push(format!("hardcoded-secret: {name}"));
                        }
                    }
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

pub fn generate_files(stack: &str, spec: &Value) -> Result<Vec<(String, String)>, String> {
    match stack {
        "web-frontend" => gen_web(spec),
        "backend-api" => gen_backend(spec),
        "mobile" => gen_mobile(spec),
        "data-ml" => gen_dataml(spec),
        "devops" => gen_devops(spec),
        _ => Err(format!(
            "unknown stack: {stack} (available: rust-cli, {})",
            STACKS.join(", ")
        )),
    }
}

pub fn scan_files(stack: &str, files: &[(String, String)]) -> Vec<String> {
    let mut f = match stack {
        "web-frontend" => scan_web(files),
        "backend-api" => scan_backend(files),
        "mobile" => scan_mobile(files),
        "data-ml" => scan_dataml(files),
        "devops" => scan_devops(files),
        _ => vec![format!("unknown stack: {stack}")],
    };
    f.sort();
    f.dedup();
    f
}

pub fn naive_files(stack: &str) -> Vec<(String, String)> {
    match stack {
        "web-frontend" => naive_web(),
        "backend-api" => naive_backend(),
        "mobile" => naive_mobile(),
        "data-ml" => naive_dataml(),
        "devops" => naive_devops(),
        _ => Vec::new(),
    }
}

// ------------------------------------------------------------ web-frontend

const WEB_CSS: &str = r##"/* Design niyam (DESIGN.md): 8pt spacing, type scale, contrast AA >= 4.5:1 */
:root {
  --bg: #ffffff;
  --surface: #f4f4f8;
  --text: #1a1a2e;
  --muted: #4b5563;
  --accent: #3730a3;
  --on-accent: #ffffff;
  --error: #b91c1c;
  --border: #6b7280;
}
* { box-sizing: border-box; }
body {
  margin: 0;
  padding: 24px;
  background: var(--bg);
  color: var(--text);
  font-family: system-ui, sans-serif;
  font-size: 16px;
  line-height: 1.5;
}
.card {
  max-width: 640px;
  margin: 0 auto;
  padding: 24px;
  background: var(--surface);
  border-radius: 12px;
}
h1 { font-size: 32px; line-height: 1.15; font-weight: 700; margin: 0 0 8px; }
.muted { color: var(--muted); font-size: 14px; margin: 0 0 24px; }
form { display: grid; gap: 8px; margin: 0 0 16px; }
label { font-size: 14px; font-weight: 700; }
input[type="text"], input[type="search"] {
  padding: 16px;
  font-size: 16px;
  color: var(--text);
  background: var(--bg);
  border: 1px solid var(--border);
  border-radius: 12px;
}
.check { display: flex; gap: 8px; align-items: center; padding: 8px 0; }
button {
  padding: 16px 24px;
  font-size: 16px;
  font-weight: 700;
  color: var(--on-accent);
  background: var(--accent);
  border: 0;
  border-radius: 12px;
  cursor: pointer;
}
button:focus-visible, input:focus-visible {
  outline: 3px solid var(--accent);
  outline-offset: 2px;
}
.error { color: var(--error); font-size: 14px; min-height: 24px; margin: 0 0 8px; }
.total { font-size: 20px; margin: 16px 0; }
ul { list-style: none; margin: 0; padding: 0; display: grid; gap: 8px; }
li {
  display: flex; gap: 16px; align-items: center; justify-content: space-between;
  padding: 16px; background: var(--bg); border-radius: 12px; font-size: 16px;
}
li button { padding: 8px 16px; font-size: 14px; }
"##;

const WEB_APP_JS: &str = r##""use strict";
/* __APP__ — proven workflow generated. User data sirf textContent se
   (innerHTML kabhi nahi), paisa integer paise mein, input fail-closed. */
const APP = __APP_JSON__;
const FIELDS = __FIELDS_JSON__;
const FEATURES = __FEATURES_JSON__;
const STORE_KEY = APP + ":v1";

function rupeesToPaise(raw) {
  if (typeof raw !== "string") return null;
  const m = /^(\d+)(?:\.(\d{1,2}))?$/.exec(raw.trim());
  if (!m) return null;
  const paisePart = (m[2] || "").padEnd(2, "0");
  return Number(m[1]) * 100 + Number(paisePart);
}

function formatPaise(paise) {
  const sign = paise < 0 ? "-" : "";
  const abs = Math.abs(paise);
  return sign + "₹" + Math.floor(abs / 100) + "." + String(abs % 100).padStart(2, "0");
}

function validateRecord(raw) {
  const record = {};
  for (const f of FIELDS) {
    const v = raw[f.name];
    if (f.kind === "string") {
      if (typeof v !== "string" || v.trim() === "" || v.trim().length > 200) {
        return { ok: false, error: f.name + " khali ya bahut lamba hai" };
      }
      record[f.name] = v.trim();
    } else if (f.kind === "money_paise") {
      const p = rupeesToPaise(v);
      if (p === null) return { ok: false, error: f.name + " sahi rakam nahi (jaise 12.50)" };
      record[f.name] = p;
    } else if (f.kind === "int") {
      if (typeof v !== "string" || !/^-?\d+$/.test(v.trim())) {
        return { ok: false, error: f.name + " poora number hona chahiye" };
      }
      record[f.name] = Number(v.trim());
    } else if (f.kind === "bool") {
      record[f.name] = v === true;
    }
  }
  return { ok: true, record: record };
}

function totalPaise(records) {
  const money = FIELDS.find((f) => f.kind === "money_paise");
  if (!money) return 0;
  return records.reduce((sum, r) => sum + r[money.name], 0);
}

function filterRecords(records, query) {
  const q = (query || "").trim().toLowerCase();
  if (q === "") return records.slice();
  return records.filter((r) =>
    FIELDS.some((f) => f.kind === "string" &&
      String(r[f.name]).toLowerCase().includes(q)));
}

function loadRecords(storage) {
  try {
    const parsed = JSON.parse(storage.getItem(STORE_KEY) || "[]");
    return Array.isArray(parsed) ? parsed : [];
  } catch (e) {
    return [];
  }
}

if (typeof document !== "undefined") {
  const form = document.getElementById("add-form");
  const list = document.getElementById("list");
  const totalEl = document.getElementById("total");
  const countEl = document.getElementById("count");
  const errorEl = document.getElementById("error");
  const searchEl = document.getElementById("search");
  let records = loadRecords(window.localStorage);

  function save() {
    window.localStorage.setItem(STORE_KEY, JSON.stringify(records));
  }

  function describe(r) {
    return FIELDS.map((f) => {
      if (f.kind === "money_paise") return formatPaise(r[f.name]);
      if (f.kind === "bool") return f.name + ": " + (r[f.name] ? "haan" : "nahi");
      return String(r[f.name]);
    }).join(" · ");
  }

  function render() {
    const visible = FEATURES.includes("search") && searchEl
      ? filterRecords(records, searchEl.value) : records;
    list.replaceChildren();
    for (const r of visible) {
      const li = document.createElement("li");
      const span = document.createElement("span");
      span.textContent = describe(r);
      const del = document.createElement("button");
      del.type = "button";
      del.textContent = "Hatao";
      del.addEventListener("click", () => {
        records = records.filter((x) => x !== r);
        save();
        render();
      });
      li.append(span, del);
      list.append(li);
    }
    totalEl.textContent = formatPaise(totalPaise(records));
    countEl.textContent = String(records.length);
  }

  form.addEventListener("submit", (ev) => {
    ev.preventDefault();
    const raw = {};
    for (const f of FIELDS) {
      const el = document.getElementById("f-" + f.name);
      raw[f.name] = f.kind === "bool" ? el.checked : el.value;
    }
    const res = validateRecord(raw);
    if (!res.ok) {
      errorEl.textContent = res.error;
      return;
    }
    errorEl.textContent = "";
    records.push(res.record);
    save();
    form.reset();
    render();
  });

  if (searchEl) searchEl.addEventListener("input", render);
  render();
}

if (typeof module !== "undefined" && module.exports) {
  module.exports = { FIELDS, FEATURES, rupeesToPaise, formatPaise,
    validateRecord, totalPaise, filterRecords, loadRecords };
}
"##;

fn gen_web(spec: &Value) -> Result<Vec<(String, String)>, String> {
    let c = common(spec)?;
    let flds = fields(spec, &["string", "int", "bool", "money_paise"])?;
    let features: Vec<String> = spec["features"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    for f in &features {
        if f != "search" {
            return Err(format!("unknown feature: {f} (available: search)"));
        }
    }
    let fields_json = serde_json::to_string(
        &flds
            .iter()
            .map(|f| json!({"name": f.name, "kind": f.kind}))
            .collect::<Vec<_>>(),
    )
    .unwrap_or_default();
    let app_js = WEB_APP_JS
        .replace(
            "__APP_JSON__",
            &serde_json::to_string(&c.app).unwrap_or_default(),
        )
        .replace("__FIELDS_JSON__", &fields_json)
        .replace(
            "__FEATURES_JSON__",
            &serde_json::to_string(&features).unwrap_or_default(),
        )
        .replace("__APP__", &c.app);
    let mut form = String::new();
    for f in &flds {
        let label = title_of(&f.name.replace('_', "-"));
        match f.kind.as_str() {
            "bool" => form.push_str(&format!(
                "        <label class=\"check\" for=\"f-{n}\"><input id=\"f-{n}\" name=\"{n}\" type=\"checkbox\"> {label}</label>\n",
                n = f.name
            )),
            "money_paise" => form.push_str(&format!(
                "        <label for=\"f-{n}\">{label} (₹)</label>\n        <input id=\"f-{n}\" name=\"{n}\" type=\"text\" inputmode=\"decimal\" required>\n",
                n = f.name
            )),
            "int" => form.push_str(&format!(
                "        <label for=\"f-{n}\">{label}</label>\n        <input id=\"f-{n}\" name=\"{n}\" type=\"text\" inputmode=\"numeric\" required>\n",
                n = f.name
            )),
            _ => form.push_str(&format!(
                "        <label for=\"f-{n}\">{label}</label>\n        <input id=\"f-{n}\" name=\"{n}\" type=\"text\" required>\n",
                n = f.name
            )),
        }
    }
    let search_html = if features.iter().any(|f| f == "search") {
        "      <label for=\"search\">Search</label>\n      <input id=\"search\" type=\"search\" placeholder=\"Khojo\">\n"
    } else {
        ""
    };
    let index = format!(
        "<!DOCTYPE html>\n<html lang=\"hi\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; object-src 'none'; base-uri 'none'\">\n<title>{title}</title>\n<link rel=\"stylesheet\" href=\"styles.css\">\n</head>\n<body>\n<main class=\"card\">\n  <h1>{title}</h1>\n  <p class=\"muted\">{problem}</p>\n  <form id=\"add-form\">\n{form}    <button type=\"submit\">Add karo</button>\n  </form>\n  <p id=\"error\" class=\"error\" role=\"alert\" aria-live=\"polite\"></p>\n{search_html}  <p class=\"total\">Total: <strong id=\"total\">₹0.00</strong>\n    (<span id=\"count\">0</span> record)</p>\n  <ul id=\"list\"></ul>\n</main>\n<script src=\"app.js\"></script>\n</body>\n</html>\n",
        title = esc_html(&title_of(&c.app)),
        problem = esc_html(&c.problem),
    );
    let good: Vec<String> = flds
        .iter()
        .map(|f| {
            let v = match f.kind.as_str() {
                "money_paise" => "\"12.50\"".to_string(),
                "int" => "\"5\"".to_string(),
                "bool" => "true".to_string(),
                _ => "\"chai\"".to_string(),
            };
            format!("\"{}\": {}", f.name, v)
        })
        .collect();
    let first_string = flds.iter().find(|f| f.kind == "string");
    let bad_test = match first_string {
        Some(f) => format!(
            "  const bad = Object.assign({{}}, good, {{ {}: \"   \" }});\n  assert.strictEqual(app.validateRecord(bad).ok, false);\n",
            f.name
        ),
        None => String::new(),
    };
    let xss_test = match first_string {
        Some(f) => format!(
            "\ntest(\"XSS payload data hi rehta hai, code nahi banta\", () => {{\n  const payload = \"<img src=x onerror=alert(1)>\";\n  const raw = Object.assign({{}}, good, {{ {}: payload }});\n  const res = app.validateRecord(raw);\n  assert.strictEqual(res.ok, true);\n  assert.strictEqual(res.record.{}, payload);\n}});\n",
            f.name, f.name
        ),
        None => String::new(),
    };
    let has_money = flds.iter().any(|f| f.kind == "money_paise");
    let total_expect = if has_money { "2500" } else { "0" };
    let test_js = format!(
        "\"use strict\";\nconst {{ test }} = require(\"node:test\");\nconst assert = require(\"node:assert\");\nconst app = require(\"./app.js\");\nconst good = {{{}}};\n\ntest(\"rupee string-math se paise, float nahi\", () => {{\n  assert.strictEqual(app.rupeesToPaise(\"12.50\"), 1250);\n  assert.strictEqual(app.rupeesToPaise(\"0.1\"), 10);\n  assert.strictEqual(app.rupeesToPaise(\"12.345\"), null);\n  assert.strictEqual(app.rupeesToPaise(\"-5\"), null);\n  assert.strictEqual(app.rupeesToPaise(\"abc\"), null);\n}});\n\ntest(\"formatPaise\", () => {{\n  assert.strictEqual(app.formatPaise(1250), \"₹12.50\");\n  assert.strictEqual(app.formatPaise(5), \"₹0.05\");\n}});\n\ntest(\"validateRecord sahi pass, galat refuse (fail-closed)\", () => {{\n  const res = app.validateRecord(good);\n  assert.strictEqual(res.ok, true);\n{bad_test}}});\n{xss_test}\ntest(\"total aur filter\", () => {{\n  const a = app.validateRecord(good).record;\n  assert.strictEqual(app.totalPaise([a, a]), {total_expect});\n  assert.strictEqual(app.filterRecords([a], \"zzz\").length, 0);\n  assert.strictEqual(app.filterRecords([a], \"\").length, 1);\n}});\n\ntest(\"corrupt storage par crash nahi, khali state\", () => {{\n  assert.deepStrictEqual(app.loadRecords({{ getItem: () => \"{{\" }}), []);\n}});\n",
        good.join(", ")
    );
    let mut files = vec![
        ("index.html".into(), index),
        ("styles.css".into(), WEB_CSS.into()),
        ("app.js".into(), app_js),
        ("app.test.js".into(), test_js),
        (".gitignore".into(), "node_modules/\n".into()),
        (
            ".github/workflows/ci.yml".into(),
            "name: ci\non: [push, pull_request]\npermissions:\n  contents: read\njobs:\n  gates:\n    runs-on: ubuntu-24.04\n    timeout-minutes: 10\n    steps:\n      - uses: actions/checkout@v4\n      - uses: actions/setup-node@v4\n        with:\n          node-version: \"24\"\n      - run: node --check app.js && node --test\n".into(),
        ),
        spec_file(spec),
    ];
    files.extend(readme_agents(
        "web-frontend",
        &c,
        "index.html browser mein kholo (koi build step nahi).\n\n```sh\nnode --test\n```",
        "syntax, lint, test, security, a11y, smoke",
    ));
    Ok(files)
}

fn contrast_ratio(fg: &str, bg: &str) -> Option<f64> {
    let lum = |hex: &str| -> Option<f64> {
        let h = hex.trim().trim_start_matches('#');
        if h.len() != 6 {
            return None;
        }
        let ch = |i: usize| -> Option<f64> {
            let v = u8::from_str_radix(&h[i..i + 2], 16).ok()? as f64 / 255.0;
            Some(if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            })
        };
        Some(0.2126 * ch(0)? + 0.7152 * ch(2)? + 0.0722 * ch(4)?)
    };
    let (a, b) = (lum(fg)?, lum(bg)?);
    let (hi, lo) = if a > b { (a, b) } else { (b, a) };
    Some((hi + 0.05) / (lo + 0.05))
}

fn scan_web(files: &[(String, String)]) -> Vec<String> {
    let mut f = secret_findings(files, &[]);
    let html = get(files, "index.html").unwrap_or("");
    let js = get(files, "app.js").unwrap_or("");
    let css = get(files, "styles.css").unwrap_or("");
    if get(files, "app.test.js").is_none() {
        f.push("missing-tests: app.test.js nahi hai".into());
    }
    for (pat, label) in [
        (".innerHTML", "innerHTML"),
        (".outerHTML", "outerHTML"),
        ("document.write", "document-write"),
        ("eval(", "eval"),
        ("alert(", "alert"),
        ("console.log", "console-log"),
        ("parseFloat", "float-money-parseFloat"),
        ("var ", "var"),
        (" == ", "loose-eq"),
        ("javascript:", "javascript-url"),
    ] {
        if js.contains(pat) || html.contains(pat) {
            f.push(format!("{label}: app.js"));
        }
    }
    if !js.contains("\"use strict\"") {
        f.push("missing-use-strict: app.js".into());
    }
    if !html.contains("Content-Security-Policy") {
        f.push("missing-csp: index.html".into());
    }
    if !html.contains("lang=") {
        f.push("missing-lang: index.html".into());
    }
    if !html.contains("name=\"viewport\"") {
        f.push("missing-viewport: index.html".into());
    }
    for line in html.lines() {
        let l = line.trim();
        if l.contains("onclick=") || l.contains("onerror=") {
            f.push("inline-handler: index.html".into());
        }
        if l.starts_with("<button") && !l.contains("type=") {
            f.push("button-bina-type: index.html".into());
        }
        if l.starts_with("<input") {
            if let Some(id) = l.split("id=\"").nth(1).and_then(|s| s.split('"').next()) {
                if !html.contains(&format!("for=\"{id}\"")) {
                    f.push(format!("missing-label: #{id}"));
                }
            }
        }
    }
    if !css.contains(":focus-visible") {
        f.push("missing-focus-visible: styles.css".into());
    }
    // design: type scale + 8pt spacing (padding/margin/gap)
    for line in css.lines() {
        let l = line.trim();
        if let Some(v) = l.strip_prefix("font-size:") {
            let px: f64 = v
                .trim()
                .trim_end_matches(';')
                .trim_end_matches("px")
                .parse()
                .unwrap_or(-1.0);
            if ![12.0, 14.0, 16.0, 20.0, 24.0, 32.0, 40.0, 56.0].contains(&px) {
                f.push(format!("type-scale-se-bahar: {}px", px as i64));
            }
        }
        for prop in ["padding:", "margin:", "gap:"] {
            if let Some(v) = l.split(prop).nth(1) {
                for tok in v.trim_end_matches(';').split_whitespace() {
                    if let Some(px) = tok.strip_suffix("px") {
                        if let Ok(n) = px.parse::<f64>() {
                            if n != 0.0 && (n % 8.0) != 0.0 {
                                f.push(format!("spacing-8pt-se-bahar: {}px", n as i64));
                            }
                        }
                    }
                }
            }
        }
    }
    // contrast AA from CSS vars
    let var = |name: &str| -> Option<String> {
        css.lines().find_map(|l| {
            l.trim().strip_prefix(name).map(|v| {
                v.trim()
                    .trim_start_matches(':')
                    .trim()
                    .trim_end_matches(';')
                    .to_string()
            })
        })
    };
    for (fg, bg, label) in [
        ("--text", "--bg", "text-on-bg"),
        ("--muted", "--bg", "muted-on-bg"),
        ("--on-accent", "--accent", "on-accent-on-accent"),
        ("--text", "--surface", "text-on-surface"),
        ("--error", "--bg", "error-on-bg"),
    ] {
        if let (Some(a), Some(b)) = (var(fg), var(bg)) {
            if let Some(r) = contrast_ratio(&a, &b) {
                if r < 4.5 {
                    f.push(format!("contrast-{label}: {r:.2}:1 < 4.5:1"));
                }
            }
        }
    }
    f
}

fn naive_web() -> Vec<(String, String)> {
    vec![
        (
            "index.html".into(),
            "<html>\n<head><title>Kharcha</title></head>\n<body>\n<h1>Kharcha</h1>\n<input id=\"item\">\n<input id=\"amt\">\n<button onclick=\"add()\">Add</button>\n<div id=\"list\"></div>\n<script src=\"app.js\"></script>\n</body>\n</html>\n".into(),
        ),
        (
            "app.js".into(),
            "var records = [];\nvar api_key = \"sk-naive-fake-key-123\";\nfunction add() {\n  var amt = parseFloat(document.getElementById(\"amt\").value);\n  if (amt == \"\") { alert(\"rakam do\"); return; }\n  records.push(amt);\n  console.log(records);\n  document.getElementById(\"list\").innerHTML = records.join(\"<br>\");\n}\n".into(),
        ),
        (
            "styles.css".into(),
            ":root { --bg: #ffffff; --text: #aaaaaa; }\nbody { padding: 13px; font-size: 15px; color: var(--text); background: var(--bg); }\n".into(),
        ),
    ]
}

const BACKEND_SERVER_PY: &str = r##"#!/usr/bin/env python3
"""__APP__ — __PROBLEM__
Generated by Nexus backend-api workflow v1. Haath se edit mat karo;
badlaav spec.json se regen karke lao. Rules: AGENTS.md dekho."""
import hmac, json, os, sqlite3, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse, parse_qs

FIELDS = __FIELDS_JSON__
SEARCH = __SEARCH__
MAX_BODY = 65536
# Column naam sirf validated spec se aate hain (generator whitelist);
# values hamesha ? placeholder se jaati hain — SQL injection band.
COLS = [f["name"] for f in FIELDS]
COLS_SQL = ", ".join(COLS)
PLACEHOLDERS = ", ".join("?" * len(COLS))
SQL_TYPE = {"string": "TEXT", "int": "INTEGER", "bool": "INTEGER"}
DEFAULT = {"string": "''", "int": "0", "bool": "0"}

TOKEN = os.environ.get("API_TOKEN", "")
if len(TOKEN) < 16:
    sys.exit("API_TOKEN env chahiye (>=16 chars) — fail-closed, server start nahi hoga")
DB_PATH = os.environ.get("DB_PATH", "data.db")

def db():
    conn = sqlite3.connect(DB_PATH)
    conn.row_factory = sqlite3.Row
    conn.execute("PRAGMA journal_mode=WAL")
    cols_sql = ", ".join(f["name"] + " " + SQL_TYPE[f["kind"]] + " NOT NULL DEFAULT " + DEFAULT[f["kind"]] for f in FIELDS)
    conn.execute("CREATE TABLE IF NOT EXISTS records (id INTEGER PRIMARY KEY AUTOINCREMENT, " + cols_sql + ", created_at TEXT NOT NULL DEFAULT (datetime('now')))")
    have = {r[1] for r in conn.execute("PRAGMA table_info(records)")}
    for f in FIELDS:  # additive migration: naya field, purana data surakshit
        if f["name"] not in have:
            col = f["name"]
            assert col in COLS
            conn.execute("ALTER TABLE records ADD COLUMN " + col + " " + SQL_TYPE[f["kind"]] + " NOT NULL DEFAULT " + DEFAULT[f["kind"]])
    conn.commit()
    return conn

def validate(body):
    if not isinstance(body, dict):
        return None, "body JSON object hona chahiye"
    unknown = set(body) - set(COLS)
    if unknown:
        return None, f"unknown field: {sorted(unknown)}"
    out = {}
    for f in FIELDS:
        name, kind = f["name"], f["kind"]
        if name not in body:
            return None, f"missing field: {name}"
        v = body[name]
        if kind == "string":
            if not isinstance(v, str) or not (1 <= len(v.strip()) <= 200):
                return None, f"{name}: 1..200 chars string chahiye"
            out[name] = v.strip()
        elif kind == "bool":
            if not isinstance(v, bool):
                return None, f"{name}: bool chahiye"
            out[name] = 1 if v else 0
        else:  # int — paisa integer, float/bool refuse
            if isinstance(v, bool) or not isinstance(v, int):
                return None, f"{name}: integer chahiye (float paisa mana hai)"
            if name.endswith(("_paise", "_cents")) and v < 0:
                return None, f"{name}: paisa negative nahi ho sakta"
            if abs(v) > 2**53:
                return None, f"{name}: range se bahar"
            out[name] = v
    return out, None

def row_out(r):
    d = {"id": r["id"], "created_at": r["created_at"]}
    for f in FIELDS:
        d[f["name"]] = bool(r[f["name"]]) if f["kind"] == "bool" else r[f["name"]]
    return d

class Handler(BaseHTTPRequestHandler):
    def log_message(self, *a):  # token/secret log mein kabhi nahi
        pass
    def send_json(self, code, obj):
        data = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(data)
    def err(self, code, msg):
        self.send_json(code, {"error": {"code": code, "message": msg}})
    def authed(self):
        h = self.headers.get("Authorization", "")
        return h.startswith("Bearer ") and hmac.compare_digest(h[7:], TOKEN)
    def route(self, method):
        u = urlparse(self.path)
        path, q = u.path.rstrip("/") or "/", parse_qs(u.query)
        if path == "/health" and method == "GET":
            return self.send_json(200, {"status": "ok", "app": "__APP__"})
        if not self.authed():
            return self.err(401, "Bearer token chahiye")
        conn = db()
        try:
            if path == "/records" and method == "POST":
                if "application/json" not in self.headers.get("Content-Type", ""):
                    return self.err(415, "Content-Type application/json chahiye")
                n = int(self.headers.get("Content-Length") or 0)
                if n > MAX_BODY:
                    return self.err(413, "body bahut bada (64KB cap)")
                try:
                    body = json.loads(self.rfile.read(n) or b"{}")
                except json.JSONDecodeError:
                    return self.err(400, "galat JSON")
                vals, problem = validate(body)
                if problem:
                    return self.err(400, problem)
                cur = conn.execute(
                    "INSERT INTO records (" + COLS_SQL + ") VALUES (" + PLACEHOLDERS + ")",
                    [vals[c] for c in COLS])
                conn.commit()
                r = conn.execute("SELECT * FROM records WHERE id = ?", (cur.lastrowid,)).fetchone()
                return self.send_json(201, row_out(r))
            if path == "/records" and method == "GET":
                try:
                    limit = min(max(int(q.get("limit", ["50"])[0]), 1), 100)
                    offset = max(int(q.get("offset", ["0"])[0]), 0)
                except ValueError:
                    return self.err(400, "limit/offset integer chahiye")
                rows = conn.execute("SELECT * FROM records ORDER BY id LIMIT ? OFFSET ?", (limit, offset)).fetchall()
                total = conn.execute("SELECT COUNT(*) FROM records").fetchone()[0]
                return self.send_json(200, {"records": [row_out(r) for r in rows], "total": total})
            if SEARCH and path == "/records/search" and method == "GET":
                term = q.get("q", [""])[0].strip()
                if not term or len(term) > 100:
                    return self.err(400, "q 1..100 chars chahiye")
                scols = [f["name"] for f in FIELDS if f["kind"] == "string"]
                if not scols:
                    return self.err(400, "search ke liye string field nahi hai")
                where_sql = " OR ".join(c + " LIKE ? ESCAPE '\\'" for c in scols)
                like = "%" + term.replace("\\", "\\\\").replace("%", "\\%").replace("_", "\\_") + "%"
                rows = conn.execute("SELECT * FROM records WHERE " + where_sql + " ORDER BY id LIMIT 100", [like] * len(scols)).fetchall()
                return self.send_json(200, {"records": [row_out(r) for r in rows], "total": len(rows)})
            if path == "/summary" and method == "GET":
                out = {"count": conn.execute("SELECT COUNT(*) FROM records").fetchone()[0]}
                for f in FIELDS:
                    if f["kind"] == "int":
                        col = f["name"]
                        assert col in COLS
                        out["sum_" + col] = conn.execute("SELECT COALESCE(SUM(" + col + "),0) FROM records").fetchone()[0]
                return self.send_json(200, out)
            if path.startswith("/records/") and method in ("GET", "DELETE"):
                rid = path.split("/")[2]
                if not rid.isdigit():
                    return self.err(404, "record nahi mila")
                if method == "DELETE":
                    cur = conn.execute("DELETE FROM records WHERE id = ?", (int(rid),))
                    conn.commit()
                    if cur.rowcount == 0:
                        return self.err(404, "record nahi mila")
                    return self.send_json(200, {"deleted": int(rid)})
                r = conn.execute("SELECT * FROM records WHERE id = ?", (int(rid),)).fetchone()
                if r is None:
                    return self.err(404, "record nahi mila")
                return self.send_json(200, row_out(r))
            if path in ("/records", "/summary", "/health") or path.startswith("/records/"):
                return self.err(405, "method allowed nahi hai")
            return self.err(404, "route nahi mila")
        finally:
            conn.close()
    def do_GET(self): self.route("GET")
    def do_POST(self): self.route("POST")
    def do_DELETE(self): self.route("DELETE")
    def do_PUT(self): self.route("PUT")
    def do_PATCH(self): self.route("PATCH")

if __name__ == "__main__":
    db().close()
    port = int(os.environ.get("PORT", "8080"))
    srv = ThreadingHTTPServer((os.environ.get("HOST", "127.0.0.1"), port), Handler)
    print(f"listening {srv.server_address[1]}", flush=True)
    srv.serve_forever()
"##;

const BACKEND_TEST_PY: &str = r##""""Generated integration tests: asli server, ephemeral port, temp DB."""
import json, os, subprocess, sys, tempfile, unittest, urllib.request, urllib.error
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))
TOKEN = "test-token-not-a-real-secret-0123456789"
SAMPLE = __SAMPLE_JSON__
SEARCH = __SEARCH__

def call(method, path, body=None, token=TOKEN):
    req = urllib.request.Request(BASE + path, method=method,
        data=json.dumps(body).encode() if body is not None else None,
        headers={"Content-Type": "application/json",
                 **({"Authorization": f"Bearer {token}"} if token else {})})
    try:
        with urllib.request.urlopen(req, timeout=5) as r:
            return r.status, json.loads(r.read())
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read())

def setUpModule():
    global BASE, PROC, TMP
    TMP = tempfile.TemporaryDirectory()
    env = {**os.environ, "API_TOKEN": TOKEN, "PORT": "0",
           "DB_PATH": str(Path(TMP.name) / "t.db")}
    PROC = subprocess.Popen([sys.executable, str(ROOT / "server.py")],
                            env=env, stdout=subprocess.PIPE, text=True)
    port = PROC.stdout.readline().split()[1]
    BASE = f"http://127.0.0.1:{port}"

def tearDownModule():
    PROC.terminate(); TMP.cleanup()

class ApiTest(unittest.TestCase):
    def test_health_bina_auth(self):
        code, body = call("GET", "/health", token=None)
        self.assertEqual((code, body["status"]), (200, "ok"))
    def test_auth_lazmi(self):
        self.assertEqual(call("GET", "/records", token=None)[0], 401)
        self.assertEqual(call("GET", "/records", token="test-galat-token-0123456789")[0], 401)
    def test_crud_aur_summary(self):
        code, rec = call("POST", "/records", SAMPLE)
        self.assertEqual(code, 201)
        code, got = call("GET", f"/records/{rec['id']}")
        self.assertEqual(got["id"], rec["id"])
        code, lst = call("GET", "/records?limit=1000")  # cap 100, error nahi
        self.assertGreaterEqual(lst["total"], 1)
        code, summ = call("GET", "/summary")
        self.assertGreaterEqual(summ["count"], 1)
        code, _ = call("DELETE", f"/records/{rec['id']}")
        self.assertEqual(code, 200)
        self.assertEqual(call("GET", f"/records/{rec['id']}")[0], 404)
    def test_validation_fail_closed(self):
        self.assertEqual(call("POST", "/records", {**SAMPLE, "extra": 1})[0], 400)
        bad = dict(SAMPLE); bad.pop(next(iter(bad)))
        self.assertEqual(call("POST", "/records", bad)[0], 400)
        for k, v in SAMPLE.items():
            if isinstance(v, int) and not isinstance(v, bool):
                self.assertEqual(call("POST", "/records", {**SAMPLE, k: 1.5})[0], 400,
                                 "float paisa refuse hona chahiye")
                self.assertEqual(call("POST", "/records", {**SAMPLE, k: True})[0], 400)
    def test_sql_injection_literal_store(self):
        evil = {k: ("x'); DROP TABLE records;--" if isinstance(v, str) else v)
                for k, v in SAMPLE.items()}
        if evil == SAMPLE:
            self.skipTest("string field nahi hai")
        code, rec = call("POST", "/records", evil)
        self.assertEqual(code, 201)
        code, lst = call("GET", "/records")  # table abhi bhi zinda hai
        self.assertEqual(code, 200)
        call("DELETE", f"/records/{rec['id']}")
    def test_404_envelope(self):
        code, body = call("GET", "/nahi-hai")
        self.assertEqual(code, 404)
        self.assertIn("message", body["error"])

    def test_search(self):
        if not SEARCH:
            self.skipTest("search endpoint nahi hai")
        code, rec = call("POST", "/records", SAMPLE)
        self.assertEqual(code, 201)
        term = next(v for v in SAMPLE.values() if isinstance(v, str))[:4]
        code, hits = call("GET", f"/records/search?q={term}")
        self.assertEqual(code, 200)
        self.assertGreaterEqual(hits["total"], 1)
        self.assertEqual(call("GET", "/records/search?q=")[0], 400)
        call("DELETE", f"/records/{rec['id']}")

if __name__ == "__main__":
    unittest.main()
"##;

// ------------------------------------------------------------- backend-api

fn gen_backend(spec: &Value) -> Result<Vec<(String, String)>, String> {
    let c = common(spec)?;
    let flds = fields(spec, &["string", "int", "bool"])?;
    let endpoints: Vec<String> = spec["endpoints"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    for e in &endpoints {
        if e != "search" {
            return Err(format!("unknown endpoint: {e} (available: search)"));
        }
    }
    let search = endpoints.iter().any(|e| e == "search");
    let fields_json = serde_json::to_string(
        &flds
            .iter()
            .map(|f| json!({"name": f.name, "kind": f.kind}))
            .collect::<Vec<_>>(),
    )
    .unwrap_or_default();
    let server = BACKEND_SERVER_PY
        .replace("__FIELDS_JSON__", &fields_json)
        .replace("__SEARCH__", if search { "True" } else { "False" })
        .replace("__PROBLEM__", &c.problem.replace('"', "'"))
        .replace("__APP__", &c.app);
    let sample = {
        // Python literal (JSON true/false Python mein nahi chalta)
        let parts: Vec<String> = flds
            .iter()
            .map(|f| {
                let v = match f.kind.as_str() {
                    "int" => "1500".to_string(),
                    "bool" => "True".to_string(),
                    _ => format!("'sample-{}'", f.name),
                };
                format!("'{}': {}", f.name, v)
            })
            .collect();
        format!("{{{}}}", parts.join(", "))
    };
    let test = BACKEND_TEST_PY
        .replace("__SAMPLE_JSON__", &sample)
        .replace("__SEARCH__", if search { "True" } else { "False" });
    let mut files = vec![
        ("server.py".into(), server),
        ("tests/test_api.py".into(), test),
        (
            ".env.example".into(),
            "# Placeholder hai, asli token kabhi yahan nahi. Copy karke .env banao.\nAPI_TOKEN=CHANGE_ME\nPORT=8080\nDB_PATH=data.db\n".into(),
        ),
        (".gitignore".into(), ".env\ndata.db*\n__pycache__/\n".into()),
        (
            ".github/workflows/ci.yml".into(),
            "name: ci\non: [push, pull_request]\npermissions:\n  contents: read\njobs:\n  gates:\n    runs-on: ubuntu-24.04\n    timeout-minutes: 10\n    steps:\n      - uses: actions/checkout@v4\n      - uses: actions/setup-python@v5\n        with:\n          python-version: \"3.12.7\"\n      - run: python -m py_compile server.py && python -m unittest discover -s tests\n".into(),
        ),
        spec_file(spec),
    ];
    files.extend(readme_agents(
        "backend-api",
        &c,
        "```sh\nAPI_TOKEN=<16+ chars ka token> python3 server.py\npython3 -m unittest discover -s tests\n```\n\nEndpoints: GET /health (bina auth), baaki sab Bearer token ke saath: POST/GET /records, GET/DELETE /records/<id>, GET /summary.",
        "syntax, test, security, smoke (health/auth/create/list/summary/validation)",
    ));
    Ok(files)
}

fn scan_backend(files: &[(String, String)]) -> Vec<String> {
    let mut f = secret_findings(files, &[]);
    let srv = get(files, "server.py").unwrap_or("");
    if get(files, "tests/test_api.py").is_none() {
        f.push("tests-missing: tests/test_api.py nahi hai".into());
    }
    if !srv.contains("compare_digest") {
        f.push("auth-constant-time: server.py mein 'compare_digest' nahi mila".into());
    }
    if !srv.contains("os.environ.get(\"API_TOKEN\"") {
        f.push("secret-from-env: server.py mein 'os.environ.get(\"API_TOKEN\"' nahi mila".into());
    }
    if !srv.contains("PLACEHOLDERS") {
        f.push("parameterized-sql: server.py mein 'PLACEHOLDERS' nahi mila".into());
    }
    for (i, line) in srv.lines().enumerate() {
        let n = i + 1;
        if line.contains("execute(f\"") || line.contains("execute(f'") {
            f.push(format!("sql-fstring: server.py:{n}"));
        }
        if line.contains("float(") && (line.contains("amount") || line.contains("paise")) {
            f.push(format!("float-money: server.py:{n}"));
        }
        if line.contains("TODO") || line.contains("FIXME") {
            f.push(format!("todo: server.py:{n}"));
        }
        if line.contains("shell=True") {
            f.push(format!("shell-exec: server.py:{n}"));
        }
        if line.contains("eval(") || line.contains("exec(") {
            f.push(format!("eval-exec: server.py:{n}"));
        }
    }
    f
}

fn naive_backend() -> Vec<(String, String)> {
    vec![(
        "server.py".into(),
        "API_TOKEN = \"hunter2-naive-fake\"\nimport sqlite3\ndef find(conn, name):\n    return conn.execute(f\"SELECT * FROM records WHERE item = '{name}'\")\ndef total(rows):\n    return sum(float(r[\"amount_paise\"]) for r in rows)  # TODO fix\nimport subprocess; subprocess.run(\"ls\", shell=True)\nx = eval(input())\n".into(),
    )]
}

// ------------------------------------------------------------------ mobile

fn gen_mobile(spec: &Value) -> Result<Vec<(String, String)>, String> {
    let c = common(spec)?;
    let flds = fields(spec, &["string", "int", "bool", "int_paise"])?;
    let mut screens: Vec<String> = spec["screens"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_else(|| vec!["list".into(), "add".into()]);
    if screens.is_empty() {
        screens = vec!["list".into(), "add".into()];
    }
    for s in &screens {
        if !["list", "add", "summary"].contains(&s.as_str()) {
            return Err(format!("unknown screen: {s} (list|add|summary)"));
        }
    }
    if !screens.iter().any(|s| s == "list") || !screens.iter().any(|s| s == "add") {
        return Err("screens mein list+add lazmi hain".into());
    }
    let transitions = {
        let mut m = serde_json::Map::new();
        for s in &screens {
            m.insert(
                s.clone(),
                json!(screens.iter().filter(|x| *x != s).collect::<Vec<_>>()),
            );
        }
        serde_json::to_string(&Value::Object(m)).unwrap_or_default()
    };
    let mut validate = String::new();
    let mut clean = Vec::new();
    for f in &flds {
        match f.kind.as_str() {
            "string" => validate.push_str(&format!(
                "  if (typeof r.{n} !== \"string\" || r.{n}.trim() === \"\") throw new Error(\"{n} khali hai\");\n",
                n = f.name
            )),
            "int_paise" => validate.push_str(&format!(
                "  if (!Number.isInteger(r.{n}) || r.{n} < 0) throw new Error(\"{n} integer paise hona chahiye\");\n",
                n = f.name
            )),
            "int" => validate.push_str(&format!(
                "  if (!Number.isInteger(r.{n})) throw new Error(\"{n} integer hona chahiye\");\n",
                n = f.name
            )),
            _ => validate.push_str(&format!(
                "  if (typeof r.{n} !== \"boolean\") throw new Error(\"{n} bool hona chahiye\");\n",
                n = f.name
            )),
        }
        if f.kind == "string" {
            clean.push(format!("{}: r.{}.trim()", f.name, f.name));
        } else {
            clean.push(format!("{}: r.{}", f.name, f.name));
        }
    }
    let money = flds.iter().find(|f| f.kind == "int_paise");
    let sum_body = match money {
        Some(m) => format!("store.records.reduce((acc, r) => acc + r.{}, 0)", m.name),
        None => "0".to_string(),
    };
    let store_js = format!(
        "// Pure logic: koi DOM nahi, isliye bina browser ke test hoti hai.\nexport const SCHEMA_VERSION = 1;\nexport const SCREENS = {screens_json};\nconst TRANSITIONS = {transitions};\n\nexport function validateRecord(r) {{\n  if (r === null || typeof r !== \"object\") throw new Error(\"record object hona chahiye\");\n{validate}  return {{ {clean} }};\n}}\n\nexport function createStore() {{ return {{ version: SCHEMA_VERSION, records: [] }}; }}\n\nexport function addRecord(store, r) {{\n  const clean = validateRecord(r);\n  return {{ version: SCHEMA_VERSION, records: [...store.records, clean] }};\n}}\n\nexport function sumPaise(store) {{\n  return {sum_body};\n}}\n\n// \"12.34\" -> 1234 paise, bina float ke. Galat format refuse.\nexport function rupeesToPaise(s) {{\n  const m = /^(\\d+)(?:\\.(\\d{{1,2}}))?$/.exec(String(s).trim());\n  if (!m) throw new Error(\"rakam ka format galat hai\");\n  return Number(m[1]) * 100 + Number((m[2] ?? \"0\").padEnd(2, \"0\"));\n}}\nexport function paiseToRupees(p) {{\n  if (!Number.isInteger(p) || p < 0) throw new Error(\"paise integer hona chahiye\");\n  return Math.floor(p / 100) + \".\" + String(p % 100).padStart(2, \"0\");\n}}\nexport function serialize(store) {{ return JSON.stringify(store); }}\nexport function deserialize(text) {{\n  const data = JSON.parse(text);\n  if (data.version !== SCHEMA_VERSION) throw new Error(\"purana schema version: \" + data.version);\n  if (!Array.isArray(data.records)) throw new Error(\"records array nahi hai\");\n  return {{ version: SCHEMA_VERSION, records: data.records.map(validateRecord) }};\n}}\n\n// Screen state machine: sirf allowed transitions.\nexport function nextScreen(current, target) {{\n  if (!SCREENS.includes(target)) throw new Error(\"unknown screen: \" + target);\n  if (current === target) return current;\n  if (!(TRANSITIONS[current] ?? []).includes(target)) throw new Error(\"transition allowed nahi: \" + current + \" -> \" + target);\n  return target;\n}}\n",
        screens_json = serde_json::to_string(&screens).unwrap_or_default(),
        clean = clean.join(", "),
    );
    // app.js
    let describe = flds
        .iter()
        .map(|f| match f.kind.as_str() {
            "int_paise" => format!("\"Rs \" + paiseToRupees(r.{})", f.name),
            "bool" => format!("\"{}: \" + (r.{} ? \"haan\" : \"nahi\")", f.name, f.name),
            _ => format!("String(r.{})", f.name),
        })
        .collect::<Vec<_>>()
        .join(" + \" — \" + ");
    let form_read = flds
        .iter()
        .map(|f| match f.kind.as_str() {
            "int_paise" => format!("      {}: rupeesToPaise(fd.get(\"{}\")),", f.name, f.name),
            "int" => format!("      {}: Number(fd.get(\"{}\")),", f.name, f.name),
            "bool" => format!("      {}: fd.get(\"{}\") === \"on\",", f.name, f.name),
            _ => format!("      {}: String(fd.get(\"{}\") ?? \"\"),", f.name, f.name),
        })
        .collect::<Vec<_>>()
        .join("\n");
    let summary_js = if screens.iter().any(|s| s == "summary") {
        "  const summary = document.getElementById(\"screen-summary\");\n  summary.replaceChildren(el(\"h2\", \"Summary\"), el(\"p\", \"Kul: Rs \" + paiseToRupees(sumPaise(store))), el(\"p\", \"Records: \" + store.records.length));\n"
    } else {
        ""
    };
    let app_js = format!(
        "import {{ createStore, addRecord, serialize, deserialize, nextScreen, sumPaise, rupeesToPaise, paiseToRupees }} from \"./store.js\";\n\nconst KEY = \"{app}-v1\";\nlet store = createStore();\ntry {{ const saved = localStorage.getItem(KEY); if (saved) store = deserialize(saved); }} catch {{ store = createStore(); }}\nlet screen = \"list\";\n\nfunction save() {{ localStorage.setItem(KEY, serialize(store)); }}\nfunction el(tag, text) {{ const n = document.createElement(tag); n.textContent = text; return n; }}\n\nfunction render() {{\n  for (const s of {screens_json}) {{\n    document.getElementById(\"screen-\" + s).hidden = s !== screen;\n  }}\n  const list = document.getElementById(\"screen-list\");\n  list.replaceChildren(el(\"h2\", \"List\"));\n  for (const r of store.records) {{\n    list.append(el(\"p\", {describe}));\n  }}\n  if (store.records.length === 0) list.append(el(\"p\", \"Abhi kuch nahi hai.\"));\n{summary_js}}}\n\nfor (const btn of document.querySelectorAll(\"[data-screen]\")) {{\n  btn.addEventListener(\"click\", () => {{ screen = nextScreen(screen, btn.dataset.screen); render(); }});\n}}\ndocument.getElementById(\"add-form\").addEventListener(\"submit\", (ev) => {{\n  ev.preventDefault();\n  const fd = new FormData(ev.target);\n  try {{\n    store = addRecord(store, {{\n{form_read}\n    }});\n    save(); ev.target.reset(); screen = nextScreen(screen, \"list\"); render();\n  }} catch (e) {{ document.getElementById(\"form-error\").textContent = e.message; }}\n}});\nif (\"serviceWorker\" in navigator) navigator.serviceWorker.register(\"./sw.js\");\nrender();\n",
        app = c.app,
        screens_json = serde_json::to_string(&screens).unwrap_or_default(),
    );
    let nav: String = screens
        .iter()
        .map(|s| format!("    <button type=\"button\" data-screen=\"{s}\">{s}</button>\n"))
        .collect();
    let form_fields: String = flds
        .iter()
        .map(|f| match f.kind.as_str() {
            "bool" => format!("    <label>{} <input name=\"{}\" type=\"checkbox\"></label>\n", f.name, f.name),
            "int_paise" => format!(
                "    <label>{} (rupees) <input name=\"{}\" inputmode=\"decimal\" required></label>\n",
                f.name, f.name
            ),
            "int" => format!(
                "    <label>{} <input name=\"{}\" inputmode=\"numeric\" required></label>\n",
                f.name, f.name
            ),
            _ => format!("    <label>{} <input name=\"{}\" required></label>\n", f.name, f.name),
        })
        .collect();
    let summary_section = if screens.iter().any(|s| s == "summary") {
        "  <section id=\"screen-summary\" hidden></section>\n"
    } else {
        ""
    };
    let index = format!(
        "<!DOCTYPE html>\n<html lang=\"hi\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:\">\n<title>{app}</title>\n<link rel=\"manifest\" href=\"manifest.webmanifest\">\n<link rel=\"icon\" href=\"icon.svg\">\n<link rel=\"stylesheet\" href=\"styles.css\">\n</head>\n<body>\n<header><h1>{app}</h1><p>{problem}</p></header>\n<nav>\n{nav}</nav>\n<main>\n  <section id=\"screen-list\" hidden></section>\n  <section id=\"screen-add\" hidden>\n  <form id=\"add-form\">\n{form_fields}    <p id=\"form-error\" role=\"alert\"></p>\n    <button type=\"submit\">Add</button>\n  </form>\n  </section>\n{summary_section}</main>\n<script type=\"module\" src=\"app.js\"></script>\n</body>\n</html>\n",
        app = esc_html(&c.app),
        problem = esc_html(&c.problem),
    );
    let sample = {
        let mut m = serde_json::Map::new();
        for f in &flds {
            m.insert(
                f.name.clone(),
                match f.kind.as_str() {
                    "int_paise" => json!(2000),
                    "int" => json!(5),
                    "bool" => json!(true),
                    _ => json!("chai"),
                },
            );
        }
        serde_json::to_string(&Value::Object(m)).unwrap_or_default()
    };
    let first_string = flds.iter().find(|f| f.kind == "string");
    let bad_string = match first_string {
        Some(f) => format!(
            "  assert.throws(() => addRecord(createStore(), {{ ...sample, {}: \"  \" }}));\n",
            f.name
        ),
        None => String::new(),
    };
    let bad_money = match money {
        Some(m) => format!(
            "  assert.throws(() => addRecord(createStore(), {{ ...sample, {}: 10.5 }}));\n  assert.throws(() => addRecord(createStore(), {{ ...sample, {}: -5 }}));\n",
            m.name, m.name
        ),
        None => String::new(),
    };
    let sum_expect = if money.is_some() { "4000" } else { "0" };
    let summary_test = if screens.iter().any(|s| s == "summary") {
        "  assert.equal(nextScreen(\"list\", \"summary\"), \"summary\");\n"
    } else {
        ""
    };
    let test_js = format!(
        "import {{ test }} from \"node:test\";\nimport assert from \"node:assert/strict\";\nimport {{ createStore, addRecord, serialize, deserialize, nextScreen, sumPaise, rupeesToPaise, paiseToRupees }} from \"../store.js\";\n\nconst sample = {sample};\n\ntest(\"add + records badhte hain, asal store nahi badalta\", () => {{\n  const s0 = createStore(); const s1 = addRecord(s0, sample);\n  assert.equal(s0.records.length, 0); assert.equal(s1.records.length, 1);\n}});\ntest(\"galat input fail-closed refuse\", () => {{\n{bad_string}{bad_money}}});\ntest(\"paisa integer paise mein, float kabhi nahi\", () => {{\n  assert.equal(rupeesToPaise(\"12.34\"), 1234);\n  assert.equal(rupeesToPaise(\"7\"), 700);\n  assert.equal(rupeesToPaise(\"0.1\"), 10);\n  assert.throws(() => rupeesToPaise(\"12.345\"));\n  assert.throws(() => rupeesToPaise(\"abc\"));\n  assert.equal(paiseToRupees(1234), \"12.34\");\n  const s = addRecord(addRecord(createStore(), sample), sample);\n  assert.equal(sumPaise(s), {sum_expect});\n}});\ntest(\"serialize/deserialize roundtrip + purana version refuse\", () => {{\n  const s = addRecord(createStore(), sample);\n  assert.deepEqual(deserialize(serialize(s)), s);\n  assert.throws(() => deserialize(JSON.stringify({{ version: 99, records: [] }})));\n}});\ntest(\"screen transitions allowed-list se\", () => {{\n  assert.equal(nextScreen(\"list\", \"list\"), \"list\");\n  assert.equal(nextScreen(\"list\", \"add\"), \"add\");\n{summary_test}  assert.throws(() => nextScreen(\"list\", \"nope\"));\n}});\n"
    );
    let initial = c.app.chars().next().unwrap_or('k').to_ascii_uppercase();
    let mut files = vec![
        ("index.html".into(), index),
        ("app.js".into(), app_js),
        ("store.js".into(), store_js),
        (
            "styles.css".into(),
            "* { box-sizing: border-box; }\nbody { font-family: system-ui, sans-serif; margin: 0; padding: 16px; font-size: 16px; line-height: 1.5; }\nbutton, input { min-height: 44px; font-size: 16px; }\nnav { display: flex; gap: 8px; }\nlabel { display: block; margin: 8px 0; }\nbutton:focus-visible, input:focus-visible { outline: 3px solid #3730a3; outline-offset: 2px; }\n".into(),
        ),
        (
            "sw.js".into(),
            format!(
                "// Offline-first: poora shell precache, cache-first.\nconst CACHE = \"{}-shell-v1\";\nconst SHELL = [\"index.html\",\"app.js\",\"store.js\",\"styles.css\",\"manifest.webmanifest\",\"icon.svg\"];\nself.addEventListener(\"install\", (e) => {{ e.waitUntil(caches.open(CACHE).then((c) => c.addAll(SHELL))); }});\nself.addEventListener(\"activate\", (e) => {{ e.waitUntil(caches.keys().then((ks) => Promise.all(ks.filter((k) => k !== CACHE).map((k) => caches.delete(k))))); }});\nself.addEventListener(\"fetch\", (e) => {{ e.respondWith(caches.match(e.request).then((hit) => hit ?? fetch(e.request))); }});\n",
                c.app
            ),
        ),
        (
            "manifest.webmanifest".into(),
            serde_json::to_string_pretty(&json!({
                "name": c.app, "short_name": c.app, "start_url": ".", "scope": ".",
                "display": "standalone", "background_color": "#ffffff", "theme_color": "#111111",
                "icons": [{"src": "icon.svg", "sizes": "any", "type": "image/svg+xml", "purpose": "any"}]
            }))
            .unwrap_or_default()
                + "\n",
        ),
        (
            "icon.svg".into(),
            format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 100 100\"><rect width=\"100\" height=\"100\" rx=\"20\" fill=\"#111111\"/><text x=\"50\" y=\"65\" font-size=\"50\" text-anchor=\"middle\" fill=\"#ffffff\">{initial}</text></svg>\n"),
        ),
        ("tests/store.test.mjs".into(), test_js),
        spec_file(spec),
    ];
    files.extend(readme_agents(
        "mobile",
        &c,
        "PWA hai: kisi static host par rakho, phone par install ho jayega, offline chalega.\n\n```sh\nnode --test tests/\n```\n\nNative (React Native/Flutter) declared hai, SDK bina verify nahi — PWA hi verified raasta hai.",
        "syntax, test, security, offline, mobile, smoke; native-sdk declared-unverified",
    ));
    Ok(files)
}

fn scan_mobile(files: &[(String, String)]) -> Vec<String> {
    let mut f = secret_findings(files, &[]);
    let html = get(files, "index.html").unwrap_or("");
    let app = get(files, "app.js").unwrap_or("");
    let store = get(files, "store.js").unwrap_or("");
    let css = get(files, "styles.css").unwrap_or("");
    let sw = get(files, "sw.js").unwrap_or("");
    let manifest = get(files, "manifest.webmanifest").unwrap_or("");
    if get(files, "tests/store.test.mjs").is_none() {
        f.push("missing-tests: tests/store.test.mjs nahi hai".into());
    }
    for (pat, label) in [
        (".innerHTML", "innerHTML"),
        ("eval(", "eval"),
        ("document.write", "document-write"),
        ("parseFloat", "float-money-parseFloat"),
        ("alert(", "alert"),
        ("console.log", "console-log"),
    ] {
        if app.contains(pat) || store.contains(pat) {
            f.push(format!("{label}: app.js"));
        }
    }
    if !html.contains("name=\"viewport\"") {
        f.push("missing-viewport: index.html".into());
    }
    if !html.contains("lang=") {
        f.push("missing-lang: index.html".into());
    }
    if !html.contains("Content-Security-Policy") {
        f.push("missing-csp: index.html".into());
    }
    if !html.contains("rel=\"manifest\"") {
        f.push("missing-manifest-link: index.html".into());
    }
    for line in html.lines() {
        let l = line.trim();
        if l.contains("onclick=") {
            f.push("inline-handler: index.html".into());
        }
        if l.starts_with("<button") && !l.contains("type=") {
            f.push("button-bina-type: index.html".into());
        }
        if l.contains("<input") && !l.contains("<label") {
            f.push("missing-label: index.html".into());
        }
    }
    if !css.contains("44px") {
        f.push("touch-target-44px-nahi: styles.css".into());
    }
    // offline: shell precache poora
    for shell in [
        "index.html",
        "app.js",
        "store.js",
        "styles.css",
        "manifest.webmanifest",
        "icon.svg",
    ] {
        if !sw.contains(shell) {
            f.push(format!("sw-precache-missing: {shell}"));
        }
    }
    if !sw.contains("caches.match") {
        f.push("sw-cache-first-nahi: sw.js".into());
    }
    let man: Value = serde_json::from_str(manifest).unwrap_or(Value::Null);
    for key in ["name", "short_name", "start_url", "display", "icons"] {
        if man.get(key).is_none() {
            f.push(format!("manifest-{key}-missing"));
        }
    }
    if man["display"] != "standalone" {
        f.push("manifest-display-standalone-nahi".into());
    }
    if !store.contains("SCHEMA_VERSION") {
        f.push("schema-version-nahi: store.js".into());
    }
    if !store.contains("Number.isInteger") {
        f.push("integer-paise-check-nahi: store.js".into());
    }
    f
}

fn naive_mobile() -> Vec<(String, String)> {
    vec![
        (
            "index.html".into(),
            "<html>\n<head><title>Kharcha</title></head>\n<body>\n<h1>Kharcha</h1>\n<input id=\"item\">\n<input id=\"amt\">\n<button onclick=\"add()\">Add</button>\n<div id=\"list\"></div>\n<script src=\"app.js\"></script>\n</body>\n</html>\n".into(),
        ),
        (
            "app.js".into(),
            "var api_key = \"sk-naive-fake-key-123\";\nfunction add() {\n  var amt = parseFloat(document.getElementById(\"amt\").value);\n  console.log(amt);\n  document.getElementById(\"list\").innerHTML = amt;\n  alert(\"saved\");\n}\n".into(),
        ),
        ("store.js".into(), "export const records = [];\n".into()),
        ("styles.css".into(), "body { font-size: 12px; }\nbutton { height: 24px; }\n".into()),
        ("sw.js".into(), "self.addEventListener(\"fetch\", (e) => {});\n".into()),
        ("manifest.webmanifest".into(), "{\"name\": \"kharcha\"}\n".into()),
    ]
}

const DATAML_PIPELINE_PY: &str = r##"#!/usr/bin/env python3
"""Generated by Nexus proven workflow (data-ml). Haath se badlo toh gates
dobara chalao. Data SYNTHETIC hai (prototype demo) - asli performance ka
daava nahi. Rules: split pehle fit baad mein, seed lazmi, baseline saath,
model artifact sirf JSON (pickle kabhi nahi)."""
import csv
import json
import math
import random
import sys
from pathlib import Path

SPEC = __SPEC_JSON__
FEATURES = SPEC["features"]
TARGET = SPEC["target"]
SEED = SPEC["seed"]
N_ROWS = 2000
TEST_FRAC = 0.2


def sigmoid(z):
    if z >= 0:
        return 1.0 / (1.0 + math.exp(-z))
    e = math.exp(z)
    return e / (1.0 + e)


def make_rows(n=N_ROWS, seed=SEED):
    """Synthetic data: har feature ~ N(10,5) clamp >=0, label spec ke
    signal se. Asli workflow mein ye jagah asli CSV + hash lega."""
    rng = random.Random(seed)
    rows = []
    for i in range(n):
        row = {"id": i}
        logit = -0.2
        for f in FEATURES:
            x = max(0.0, rng.gauss(10.0, 5.0))
            if f["kind"] == "int":
                x = float(round(x))
            else:
                x = round(x, 2)
            row[f["name"]] = x
            logit += f["signal"] * ((x - 10.0) / 5.0)
        row[TARGET] = 1 if rng.random() < sigmoid(logit) else 0
        rows.append(row)
    return rows


def validate_rows(rows):
    """Fail-closed: kharab row par rukna hai, chup-chaap saaf nahi karna."""
    want = {"id", TARGET} | {f["name"] for f in FEATURES}
    if not rows:
        raise ValueError("data khaali")
    ids = set()
    pos = 0
    for r in rows:
        if set(r) != want:
            raise ValueError(f"schema mismatch: {sorted(r)} != {sorted(want)}")
        if r["id"] in ids:
            raise ValueError(f"duplicate id {r['id']}")
        ids.add(r["id"])
        for f in FEATURES:
            v = r[f["name"]]
            if not isinstance(v, (int, float)) or not math.isfinite(v) or v < 0:
                raise ValueError(f"{f['name']} invalid value {v!r}")
            if f["kind"] == "int" and float(v) != int(v):
                raise ValueError(f"{f['name']} int hona chahiye: {v!r}")
        if r[TARGET] not in (0, 1):
            raise ValueError(f"target sirf 0/1: {r[TARGET]!r}")
        pos += r[TARGET]
    frac = pos / len(rows)
    if not 0.05 <= frac <= 0.95:
        raise ValueError(f"class balance kharab: positive frac {frac:.3f}")
    return {"n": len(rows), "positive_frac": round(frac, 4)}


def stratified_split(rows, seed=SEED, test_frac=TEST_FRAC):
    """Split SABSE PEHLE, seeded + stratified. Iske baad hi koi fit hoga."""
    rng = random.Random(seed)
    train, test = [], []
    for label in (0, 1):
        group = [r for r in rows if r[TARGET] == label]
        rng.shuffle(group)
        k = round(len(group) * test_frac)
        test += group[:k]
        train += group[k:]
    return train, test


def fit_scaler(train):
    """Scaler SIRF train par. Test data yahan kabhi nahi aata (leakage)."""
    means, stds = {}, {}
    for f in FEATURES:
        xs = [r[f["name"]] for r in train]
        m = sum(xs) / len(xs)
        var = sum((x - m) ** 2 for x in xs) / len(xs)
        means[f["name"]] = m
        stds[f["name"]] = math.sqrt(var) or 1.0
    return means, stds


def xy(rows, means, stds):
    X = [[(r[f["name"]] - means[f["name"]]) / stds[f["name"]]
          for f in FEATURES] for r in rows]
    return X, [r[TARGET] for r in rows]


def train_logreg(X, y, epochs=200, lr=0.1, l2=0.01):
    """Deterministic full-batch GD: zero init, koi shuffle nahi, seed ka
    sawaal hi nahi - dobara chalao toh byte-identical weights."""
    d = len(X[0])
    w = [0.0] * d
    b = 0.0
    n = len(X)
    for _ in range(epochs):
        gw = [0.0] * d
        gb = 0.0
        for xi, yi in zip(X, y):
            p = sigmoid(sum(wj * xj for wj, xj in zip(w, xi)) + b)
            e = p - yi
            for j in range(d):
                gw[j] += e * xi[j]
            gb += e
        for j in range(d):
            w[j] -= lr * (gw[j] / n + l2 * w[j])
        b -= lr * gb / n
    return w, b


def auc(y, p):
    pairs = sorted(zip(p, y))
    ranks = [0.0] * len(pairs)
    i = 0
    while i < len(pairs):
        j = i
        while j + 1 < len(pairs) and pairs[j + 1][0] == pairs[i][0]:
            j += 1
        for k in range(i, j + 1):
            ranks[k] = (i + j) / 2.0 + 1.0
        i = j + 1
    pos = sum(y)
    neg = len(y) - pos
    rank_pos = sum(r for r, (_, yi) in zip(ranks, pairs) if yi == 1)
    return (rank_pos - pos * (pos + 1) / 2.0) / (pos * neg)


def metrics(y, p, thr=0.5):
    pred = [1 if pi >= thr else 0 for pi in p]
    tp = sum(1 for a, b in zip(y, pred) if a == 1 and b == 1)
    fp = sum(1 for a, b in zip(y, pred) if a == 0 and b == 1)
    tn = sum(1 for a, b in zip(y, pred) if a == 0 and b == 0)
    fn = sum(1 for a, b in zip(y, pred) if a == 1 and b == 0)
    prec = tp / (tp + fp) if tp + fp else 0.0
    rec = tp / (tp + fn) if tp + fn else 0.0
    f1 = 2 * prec * rec / (prec + rec) if prec + rec else 0.0
    return {"accuracy": round((tp + tn) / len(y), 4),
            "precision": round(prec, 4), "recall": round(rec, 4),
            "f1": round(f1, 4), "auc": round(auc(y, p), 4),
            "confusion": {"tp": tp, "fp": fp, "tn": tn, "fn": fn}}


def majority_baseline(y_train, y_test):
    maj = 1 if sum(y_train) * 2 > len(y_train) else 0
    return metrics(y_test, [float(maj)] * len(y_test)) | {"predicts": maj}


def run(outdir):
    out = Path(outdir)
    out.mkdir(parents=True, exist_ok=True)
    rows = make_rows()
    data_info = validate_rows(rows)
    cols = ["id"] + [f["name"] for f in FEATURES] + [TARGET]
    with open(out / "data.csv", "w", newline="") as fh:
        wr = csv.DictWriter(fh, fieldnames=cols)
        wr.writeheader()
        wr.writerows(rows)
    train, test = stratified_split(rows)
    means, stds = fit_scaler(train)
    Xtr, ytr = xy(train, means, stds)
    Xte, yte = xy(test, means, stds)
    w, b = train_logreg(Xtr, ytr)
    p = [sigmoid(sum(wj * xj for wj, xj in zip(w, xi)) + b) for xi in Xte]
    result = {"app": SPEC["app_name"], "target": TARGET, "seed": SEED,
              "data": "synthetic (prototype demo, asli data nahi)",
              "n_train": len(train), "n_test": len(test),
              "data_validation": data_info,
              "model": metrics(yte, p),
              "baseline_majority": majority_baseline(ytr, yte),
              "features": [f["name"] for f in FEATURES]}
    (out / "splits.json").write_text(json.dumps(
        {"seed": SEED, "train_ids": sorted(r["id"] for r in train),
         "test_ids": sorted(r["id"] for r in test)}, indent=1) + "\n")
    (out / "model.json").write_text(json.dumps(
        {"artifact_format": "json-weights (pickle mana hai)",
         "features": [f["name"] for f in FEATURES],
         "weights": w, "bias": b, "scaler_means": means,
         "scaler_stds": stds, "seed": SEED}, indent=1) + "\n")
    (out / "metrics.json").write_text(json.dumps(result, indent=1) + "\n")
    m, bl = result["model"], result["baseline_majority"]
    (out / "model_card.md").write_text(
        f"# Model Card: {SPEC['app_name']}\n\n"
        f"- Maksad: {SPEC['problem']}\n"
        f"- Data: SYNTHETIC prototype data (n={len(rows)}), asli customer "
        f"data nahi; ye numbers asli performance ka daava nahi hain\n"
        f"- Target: {TARGET}; features: {', '.join(result['features'])}\n"
        f"- Split: stratified {len(train)}/{len(test)}, seed={SEED}, "
        f"split fit se pehle, scaler sirf train par\n"
        f"- Model: logistic regression (stdlib GD, deterministic)\n"
        f"- Metrics (test): accuracy={m['accuracy']} precision="
        f"{m['precision']} recall={m['recall']} f1={m['f1']} "
        f"auc={m['auc']} confusion={m['confusion']}\n"
        f"- Baseline (majority): accuracy={bl['accuracy']} f1={bl['f1']}\n"
        f"- Artifact: model.json (JSON weights; pickle mana hai)\n"
        f"- Limitations: synthetic signal spec se aaya hai; asli data par "
        f"schema/range/balance dobara validate hoga, drift monitoring "
        f"abhi nahi hai\n")
    return result


if __name__ == "__main__":
    print(json.dumps(run(sys.argv[1] if len(sys.argv) > 1 else ".")))
"##;

const DATAML_TEST_PY: &str = r##"import copy
import unittest

import pipeline as pl


class TestGates(unittest.TestCase):
    def test_validation_refuses_bad_row(self):
        rows = pl.make_rows(200)
        bad = copy.deepcopy(rows)
        bad[0][pl.FEATURES[0]["name"]] = -5
        with self.assertRaises(ValueError):
            pl.validate_rows(bad)
        bad2 = copy.deepcopy(rows)
        bad2[1]["id"] = bad2[0]["id"]
        with self.assertRaises(ValueError):
            pl.validate_rows(bad2)

    def test_split_disjoint_and_stratified(self):
        rows = pl.make_rows(1000)
        train, test = pl.stratified_split(rows)
        self.assertFalse({r["id"] for r in train} & {r["id"] for r in test})
        self.assertEqual(len(train) + len(test), len(rows))
        for part in (train, test):
            frac = sum(r[pl.TARGET] for r in part) / len(part)
            self.assertAlmostEqual(frac, sum(r[pl.TARGET] for r in rows)
                                   / len(rows), delta=0.05)

    def test_scaler_train_only(self):
        rows = pl.make_rows(1000)
        train, _ = pl.stratified_split(rows)
        means, _ = pl.fit_scaler(train)
        for f in pl.FEATURES:
            want = sum(r[f["name"]] for r in train) / len(train)
            self.assertAlmostEqual(means[f["name"]], want, places=12)

    def test_training_reproducible(self):
        rows = pl.make_rows(500)
        train, _ = pl.stratified_split(rows)
        means, stds = pl.fit_scaler(train)
        X, y = pl.xy(train, means, stds)
        self.assertEqual(pl.train_logreg(X, y, epochs=20),
                         pl.train_logreg(X, y, epochs=20))


if __name__ == "__main__":
    unittest.main()
"##;

const DEVOPS_GATES_PY: &str = r##"#!/usr/bin/env python3
"""Static gates (devops workflow v1) — CI aur local dono yahi chalate hain.
Usage: python scripts/gates.py [project-dir]  (exit 1 = gate fail)"""
import json
import re
import sys

SECRET_PATTERNS = ['(?i)(password|secret|token|api[_-]?key)\\s*[:=]\\s*[\\"\']?(?!\\$\\{|CHANGE_ME|secrets\\.|\\?)[^\\s\\"\'}]{4,}', 'AKIA[0-9A-Z]{16}', 'ghp_[A-Za-z0-9]{20,}', 'sk-[A-Za-z0-9]{20,}', '-----BEGIN [A-Z ]*PRIVATE KEY-----']

def lint_dockerfile(text):
    f = []
    lines, buf = [], ""
    for raw in text.splitlines():
        line = raw.rstrip()
        if line.endswith("\\"):
            buf += line[:-1] + " "
            continue
        lines.append(buf + line)
        buf = ""
    instr = [(l.split(None, 1)[0].upper(), l.split(None, 1)[1] if len(l.split(None, 1)) > 1 else "")
             for l in lines if l.strip() and not l.strip().startswith("#")]
    froms = [a for k, a in instr if k == "FROM"]
    if len(froms) < 2:
        f.append(("D01-multistage", f"FROM stage {len(froms)} hai, multi-stage (>=2) chahiye"))
    for a in froms:
        img = a.split()[0]
        if img == "scratch":
            continue
        if ":" not in img or img.endswith(":latest") or not any(c.isdigit() for c in img.rsplit(":", 1)[1].split("@")[0]):
            f.append(("D02-pinned", f"base image pinned nahi: {img}"))
    last_from = max((i for i, (k, _) in enumerate(instr) if k == "FROM"), default=0)
    final = instr[last_from:]
    users = [a.strip() for k, a in final if k == "USER"]
    if not users:
        f.append(("D03-nonroot", "final stage mein USER nahi (root chalega)"))
    elif users[-1].split(":")[0] in ("root", "0"):
        f.append(("D03-nonroot", f"USER root hai: {users[-1]}"))
    if not any(k == "HEALTHCHECK" for k, _ in final):
        f.append(("D04-healthcheck", "HEALTHCHECK nahi hai"))
    cmds = [a.strip() for k, a in final if k == "CMD"]
    if not cmds:
        f.append(("D05-cmd", "CMD nahi hai"))
    elif not cmds[-1].startswith("["):
        f.append(("D05-cmd", "CMD shell form hai, exec form (JSON array) chahiye"))
    for k, a in instr:
        if k == "RUN" and re.search(r"(curl|wget)[^|]*\|\s*(sh|bash)", a):
            f.append(("D06-pipe-shell", "curl|sh pattern: script verify kiye bina chalana refuse"))
        if k == "RUN" and "apt-get install" in a and "--no-install-recommends" not in a:
            f.append(("D07-apt", "apt-get install bina --no-install-recommends"))
        if k == "RUN" and "apt-get" in a and "rm -rf /var/lib/apt/lists" not in a:
            f.append(("D07-apt", "apt lists saaf nahi (image bada + stale)"))
        if k == "RUN" and re.search(r"pip install", a) and "--no-cache-dir" not in a:
            f.append(("D08-pip-cache", "pip install bina --no-cache-dir"))
    for k, a in final:
        if k == "COPY" and re.match(r"(\.\s+\.|\.\s+/|\./?\s+\./?)(\s|$)", a.strip()):
            f.append(("D09-broad-copy", "final stage mein broad COPY . . (secret/cache image mein ja sakta hai)"))
    for k, a in instr:
        if k in ("ENV", "ARG") and re.search(r"(?i)(password|secret|token|api[_-]?key)\s*=", a):
            f.append(("D10-secret-env", f"{k} mein secret naam ke saath value: {a.split('=')[0]}"))
    return f

def lint_compose(doc):
    f = []
    services = (doc or {}).get("services") or {}
    if not services:
        return [("C01-services", "compose mein services nahi")]
    for name, svc in services.items():
        svc = svc or {}
        img = str(svc.get("image", ""))
        if img.endswith(":latest"):
            f.append(("C02-latest", f"{name}: image latest tag"))
        if svc.get("privileged"):
            f.append(("C03-privileged", f"{name}: privileged container refuse"))
        if not svc.get("healthcheck"):
            f.append(("C04-healthcheck", f"{name}: healthcheck nahi"))
        if not svc.get("restart"):
            f.append(("C05-restart", f"{name}: restart policy nahi"))
        env = svc.get("environment") or {}
        items = env.items() if isinstance(env, dict) else [tuple(x.split("=", 1)) if "=" in x else (x, "") for x in env]
        for k, v in items:
            if re.search(r"(?i)password|secret|token|api[_-]?key", str(k)) and v and "${" not in str(v):
                f.append(("C06-literal-secret", f"{name}.{k}: literal secret compose mein"))
        if name != "app" and svc.get("ports"):
            f.append(("C07-public-port", f"{name}: backend service ka port host par public hai"))
    app = services.get("app") or {}
    if "ALL" not in (app.get("cap_drop") or []):
        f.append(("C08-cap-drop", "app: cap_drop ALL nahi"))
    if not any("no-new-privileges" in str(x) for x in (app.get("security_opt") or [])):
        f.append(("C09-no-new-priv", "app: no-new-privileges nahi"))
    return f

def lint_ci(doc):
    f = []
    doc = doc or {}
    perms = doc.get("permissions")
    if perms is None:
        f.append(("Y01-permissions", "CI permissions declared nahi (default write mil sakta hai)"))
    elif perms == "write-all":
        f.append(("Y01-permissions", "CI permissions write-all refuse"))
    jobs = doc.get("jobs") or {}
    if not jobs:
        f.append(("Y02-jobs", "CI mein jobs nahi"))
    for jname, job in jobs.items():
        job = job or {}
        if not job.get("timeout-minutes"):
            f.append(("Y03-timeout", f"job {jname}: timeout-minutes nahi"))
        if str(job.get("runs-on", "")).endswith("-latest"):
            f.append(("Y04-runner-pin", f"job {jname}: runner latest hai, pinned version rakho"))
        for step in job.get("steps") or []:
            uses = str((step or {}).get("uses", ""))
            if uses and not re.search(r"@(v?\d+(\.\d+)*|[0-9a-f]{40})$", uses):
                f.append(("Y05-action-pin", f"action pinned nahi: {uses}"))
            run = str((step or {}).get("run", ""))
            if re.search(r"docker (push|build)[^\n]*:latest", run):
                f.append(("Y06-latest-tag", f"job {jname}: latest tag build/push"))
    return f

def run_gates(root):
    """Saare static gates. Findings list khaali = pass."""
    import yaml
    from pathlib import Path as _P
    root = _P(root)
    findings = []
    df = root / "Dockerfile"
    if df.exists():
        findings += lint_dockerfile(df.read_text())
    else:
        findings.append(("D00-missing", "Dockerfile nahi hai"))
    compose_doc = ci_doc = None
    for rel, fn in [("docker-compose.yml", lint_compose), (".github/workflows/ci.yml", lint_ci)]:
        p = root / rel
        if not p.exists():
            findings.append(("Y00-missing", f"{rel} nahi hai"))
            continue
        try:
            doc = yaml.safe_load(p.read_text())
        except Exception as e:  # yaml galat = gate fail, crash nahi
            findings.append(("Y00-yaml-parse", f"{rel} YAML parse fail: {e}"))
            continue
        if rel.startswith("docker"):
            compose_doc = doc
        else:
            ci_doc = doc
        findings += fn(doc)
    # secret scan: har generated file (gates.py khud patterns rakhta hai,
    # uske regex strings khud match nahi karte — verify kiya gaya hai)
    for p in sorted(root.rglob("*")):
        if p.is_file() and p.suffix in (".yml", ".yaml", ".py", ".md", ".txt", ".json", ".example", "") \
                and ".git" not in p.parts:
            text = p.read_text(errors="ignore")
            for pat in SECRET_PATTERNS:
                for m in re.finditer(pat, text):
                    findings.append(("S01-secret", f"{p.relative_to(root)}: secret pattern {m.group(0)[:24]}..."))
    for rel in (".gitignore", ".dockerignore"):
        p = root / rel
        if not p.exists() or ".env" not in p.read_text():
            findings.append(("X01-env-ignore", f"{rel} mein .env nahi"))
    # cross: port teeno jagah ek
    if df.exists() and compose_doc:
        m = re.search(r"^EXPOSE (\d+)", df.read_text(), re.M)
        app_ports = [str(x) for x in ((compose_doc.get("services") or {}).get("app") or {}).get("ports") or []]
        if m and app_ports and not any(x.split(":")[-1] == m.group(1) for x in app_ports):
            findings.append(("X02-port", f"Dockerfile EXPOSE {m.group(1)} compose ports {app_ports} se match nahi"))
    return findings


if __name__ == "__main__":
    findings = run_gates(sys.argv[1] if len(sys.argv) > 1 else ".")
    for rule, msg in findings:
        print(f"FAIL {rule}: {msg}")
    print(f"gates: {len(findings)} finding(s)")
    sys.exit(1 if findings else 0)
"##;

// ----------------------------------------------------------------- data-ml

fn gen_dataml(spec: &Value) -> Result<Vec<(String, String)>, String> {
    let c = common(spec)?;
    let target = spec["target"].as_str().ok_or("target chahiye")?;
    if !valid_field(target) {
        return Err(format!("target galat: {target}"));
    }
    let seed = spec["seed"]
        .as_i64()
        .ok_or("seed int lazmi (bina seed reproducibility nahi)")?;
    let _ = seed;
    let feats = spec["features"]
        .as_array()
        .ok_or("features array chahiye")?;
    if feats.is_empty() || feats.len() > 20 {
        return Err("features 1..=20 hone chahiye".into());
    }
    let mut seen: Vec<String> = Vec::new();
    for f in feats {
        let name = f["name"].as_str().ok_or("feature name chahiye")?;
        if !valid_field(name) {
            return Err(format!("feature naam galat: {name}"));
        }
        if name == target || name == "id" {
            return Err(format!("leakage: {name} feature nahi ho sakta"));
        }
        if seen.iter().any(|x| x == name) {
            return Err(format!("duplicate feature: {name}"));
        }
        seen.push(name.into());
        let kind = f["kind"].as_str().unwrap_or("");
        if !["int", "float"].contains(&kind) {
            return Err(format!("kind sirf int/float: {name}"));
        }
        let signal = f["signal"].as_f64().ok_or("signal number chahiye")?;
        if !signal.is_finite() || signal == 0.0 {
            return Err(format!("signal finite non-zero lazmi: {name}"));
        }
    }
    // pipeline SPEC: sirf validated hisse, deterministic key order
    let pipe_spec = json!({
        "app_name": c.app,
        "problem": c.problem,
        "target": target,
        "seed": spec["seed"],
        "features": feats.iter().map(|f| json!({"name": f["name"], "kind": f["kind"], "signal": f["signal"]})).collect::<Vec<_>>(),
        "custom_instructions": c.custom,
    });
    let pipeline = DATAML_PIPELINE_PY.replace(
        "__SPEC_JSON__",
        &serde_json::to_string(&pipe_spec).unwrap_or_default(),
    );
    let mut files = vec![
        ("pipeline.py".into(), pipeline),
        ("test_pipeline.py".into(), DATAML_TEST_PY.into()),
        (".gitignore".into(), "__pycache__/\ndata.csv\nsplits.json\nmodel.json\nmetrics.json\nmodel_card.md\n".into()),
        (
            ".github/workflows/ci.yml".into(),
            "name: ci\non: [push, pull_request]\npermissions:\n  contents: read\njobs:\n  gates:\n    runs-on: ubuntu-24.04\n    timeout-minutes: 10\n    steps:\n      - uses: actions/checkout@v4\n      - uses: actions/setup-python@v5\n        with:\n          python-version: \"3.12.7\"\n      - run: python -m unittest test_pipeline && python pipeline.py .\n".into(),
        ),
        spec_file(spec),
    ];
    files.extend(readme_agents(
        "data-ml",
        &c,
        "```sh\npython3 pipeline.py .   # data.csv, splits, model.json, metrics.json, model_card.md\npython3 -m unittest test_pipeline\n```\n\nData SYNTHETIC hai (prototype demo) — asli performance ka daava nahi. Asli data par schema/range/balance dobara validate hoga.",
        "security, test, pipeline, leakage, baseline, reproducibility, model-card",
    ));
    Ok(files)
}

fn scan_dataml(files: &[(String, String)]) -> Vec<String> {
    let mut f = secret_findings(files, &[]);
    let pipe = get(files, "pipeline.py").unwrap_or("");
    if get(files, "test_pipeline.py").is_none() {
        f.push("missing-tests: test_pipeline.py nahi hai".into());
    }
    for (pat, label) in [
        ("pickle", "pickle-artifact"),
        ("eval(", "eval"),
        ("exec(", "exec"),
        ("shell=True", "shell-exec"),
        ("TODO", "todo"),
        ("train_test_split(", "unseeded-split-library"),
    ] {
        if pipe.contains(pat) && !(pat == "pickle" && pipe.contains("pickle kabhi nahi")) {
            // generated pipeline pickle ka zikr sirf manaahi mein karta hai
            let real = pipe
                .lines()
                .any(|l| l.contains(pat) && !l.contains("mana") && !l.contains("kabhi nahi"));
            if real {
                f.push(format!("{label}: pipeline.py"));
            }
        }
    }
    for (pat, label) in [
        ("seed", "seed-missing"),
        ("stratified_split", "stratified-split-missing"),
        ("fit_scaler(train)", "scaler-train-only-missing"),
        ("majority_baseline", "baseline-missing"),
        ("model_card", "model-card-missing"),
        ("validate_rows", "data-validation-missing"),
        ("SYNTHETIC", "synthetic-label-missing"),
    ] {
        if !pipe.contains(pat) {
            f.push(format!("{label}: pipeline.py"));
        }
    }
    f
}

fn naive_dataml() -> Vec<(String, String)> {
    vec![(
        "pipeline.py".into(),
        "import pickle\nfrom sklearn.model_selection import train_test_split\n# TODO: seed baad mein\nX, y = load()\nX = scaler.fit_transform(X)  # poore data par fit (leakage)\nXtr, Xte, ytr, yte = train_test_split(X, y)\nmodel.fit(Xtr, ytr)\nprint(model.score(Xte, yte))\npickle.dump(model, open(\"model.pkl\", \"wb\"))\nx = eval(input())\n".into(),
    )]
}

// ------------------------------------------------------------------ devops

struct Svc {
    name: String,
    image: String,
    port: i64,
    health: Vec<String>,
}

fn gen_devops(spec: &Value) -> Result<Vec<(String, String)>, String> {
    let c = common(spec)?;
    if spec["runtime"].as_str() != Some("python") {
        return Err("runtime v1 mein sirf python (node declared, implement nahi)".into());
    }
    let port = spec["port"].as_i64().ok_or("port chahiye")?;
    if !(1024..=65535).contains(&port) {
        return Err(format!("port galat: {port} (1024..65535)"));
    }
    let mut services: Vec<Svc> = Vec::new();
    for s in spec["services"].as_array().cloned().unwrap_or_default() {
        let name = s["name"].as_str().ok_or("service name chahiye")?;
        if name == "app" || services.iter().any(|x| x.name == name) || !valid_app(name) {
            return Err(format!("duplicate/reserved service: {name}"));
        }
        let image = s["image"].as_str().ok_or("service image chahiye")?;
        let tag = image.rsplit(':').next().unwrap_or("");
        if !image.contains(':') || tag == "latest" || !tag.chars().any(|ch| ch.is_ascii_digit()) {
            return Err(format!("service image pinned nahi: {image}"));
        }
        let base = image
            .split(':')
            .next()
            .unwrap_or("")
            .rsplit('/')
            .next()
            .unwrap_or("");
        let health: Vec<String> = match base {
            "postgres" => vec!["CMD-SHELL".into(), "pg_isready -U postgres".into()],
            "redis" => vec!["CMD".into(), "redis-cli".into(), "ping".into()],
            _ => s["healthcheck"]
                .as_array()
                .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                .filter(|v: &Vec<String>| !v.is_empty())
                .ok_or_else(|| {
                    format!("service {name}: healthcheck prefed nahi ({base}), spec mein healthcheck do")
                })?,
        };
        services.push(Svc {
            name: name.into(),
            image: image.into(),
            port: s["port"].as_i64().unwrap_or(0),
            health,
        });
    }
    #[derive(Clone)]
    struct Env {
        name: String,
        secret: bool,
        default: Option<String>,
    }
    let mut envs: Vec<Env> = Vec::new();
    for e in spec["env"].as_array().cloned().unwrap_or_default() {
        let name = e["name"].as_str().ok_or("env name chahiye")?;
        if name.is_empty()
            || !name
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_uppercase())
            || !name
                .chars()
                .all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_')
        {
            return Err(format!("env naam galat: {name}"));
        }
        if envs.iter().any(|x| x.name == name) {
            return Err(format!("duplicate env: {name}"));
        }
        let secret = e["secret"].as_bool().unwrap_or(false);
        let default = e["default"].as_str().map(str::to_string);
        if secret && default.is_some() {
            return Err(format!(
                "secret env {name} ka default refuse (secret spec mein nahi)"
            ));
        }
        envs.push(Env {
            name: name.into(),
            secret,
            default,
        });
    }
    let dockerfile = format!(
        "# {app} — generated by devops workflow v1. Haath se badlo toh\n# gates phir chalao: python scripts/gates.py .\n# Multi-stage: build tools final image mein nahi. Base pinned hai;\n# bump deliberate commit se, latest kabhi nahi.\nFROM python:3.12.7-slim-bookworm AS builder\nWORKDIR /build\nCOPY requirements.txt .\nRUN pip install --no-cache-dir --prefix=/install -r requirements.txt\n\nFROM python:3.12.7-slim-bookworm AS runtime\nENV PYTHONDONTWRITEBYTECODE=1 PYTHONUNBUFFERED=1 PORT={port}\nRUN groupadd --gid 10001 app && useradd --uid 10001 --gid app --no-create-home app\nWORKDIR /app\nCOPY --from=builder /install /usr/local\nCOPY --chown=10001:10001 app.py .\nUSER 10001:10001\nEXPOSE {port}\nHEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \\\n  CMD [\"python\", \"-c\", \"import os,urllib.request;urllib.request.urlopen('http://127.0.0.1:'+os.environ.get('PORT','{port}')+'/health',timeout=2)\"]\nCMD [\"python\", \"app.py\"]\n",
        app = c.app
    );
    let mut env_lines = String::new();
    for e in &envs {
        if e.secret {
            env_lines.push_str(&format!(
                "      {}: \"${{{}:?{} set karo}}\"\n",
                e.name, e.name, e.name
            ));
        } else {
            env_lines.push_str(&format!(
                "      {}: \"${{{}:-{}}}\"\n",
                e.name,
                e.name,
                e.default.clone().unwrap_or_default()
            ));
        }
    }
    let deps = if services.is_empty() {
        String::new()
    } else {
        let mut d = "    depends_on:\n".to_string();
        for s in &services {
            d.push_str(&format!(
                "      {}:\n        condition: service_healthy\n",
                s.name
            ));
        }
        d
    };
    let mut compose = format!(
        "# {app} — generated. Secret yahan literal kabhi nahi:\n# ${{VAR:?}} fail-closed interpolation, value .env (gitignored) se aati hai.\nservices:\n  app:\n    build: .\n    image: {app}:${{IMAGE_TAG:-dev}}\n    ports:\n      - \"{port}:{port}\"\n    environment:\n      PORT: \"{port}\"\n{env_lines}{deps}    healthcheck:\n      test: [\"CMD\", \"python\", \"-c\", \"import urllib.request;urllib.request.urlopen('http://127.0.0.1:{port}/health',timeout=2)\"]\n      interval: 30s\n      timeout: 3s\n      retries: 3\n      start_period: 5s\n    restart: unless-stopped\n    read_only: true\n    tmpfs:\n      - /tmp\n    cap_drop:\n      - ALL\n    security_opt:\n      - no-new-privileges:true\n    deploy:\n      resources:\n        limits:\n          cpus: \"1.0\"\n          memory: 512M\n    networks:\n      - appnet\n",
        app = c.app
    );
    let mut volumes = String::new();
    for s in &services {
        let health_json = serde_json::to_string(&s.health).unwrap_or_default();
        compose.push_str(&format!(
            "  {name}:\n    image: {image}\n",
            name = s.name,
            image = s.image
        ));
        if s.port > 0 {
            compose.push_str(&format!("    expose:\n      - \"{}\"\n", s.port));
        }
        if s.image.starts_with("postgres") {
            let db = c.app.replace('-', "_");
            compose.push_str(&format!(
                "    environment:\n      POSTGRES_PASSWORD: \"${{POSTGRES_PASSWORD:?POSTGRES_PASSWORD set karo}}\"\n      POSTGRES_DB: {db}\n    volumes:\n      - {name}-data:/var/lib/postgresql/data\n",
                name = s.name
            ));
            volumes.push_str(&format!("  {}-data:\n", s.name));
        }
        compose.push_str(&format!(
            "    healthcheck:\n      test: {health_json}\n      interval: 10s\n      timeout: 3s\n      retries: 5\n      start_period: 10s\n    restart: unless-stopped\n    networks:\n      - appnet\n"
        ));
    }
    compose.push_str("\nnetworks:\n  appnet:\n");
    if !volumes.is_empty() {
        compose.push_str(&format!("\nvolumes:\n{volumes}"));
    }
    let app_py = format!(
        "\"\"\"{app}: {problem} (stdlib only, zero dependency).\"\"\"\nimport json\nimport os\nfrom http.server import BaseHTTPRequestHandler, HTTPServer\n\n\nclass Handler(BaseHTTPRequestHandler):\n    def do_GET(self):\n        if self.path == \"/health\":\n            body = json.dumps({{\"status\": \"ok\", \"app\": \"{app}\"}}).encode()\n            self.send_response(200)\n        else:\n            body = b'{{\"error\": \"not found\"}}'\n            self.send_response(404)\n        self.send_header(\"Content-Type\", \"application/json\")\n        self.send_header(\"Content-Length\", str(len(body)))\n        self.end_headers()\n        self.wfile.write(body)\n\n    def log_message(self, *args):\n        pass\n\n\nif __name__ == \"__main__\":\n    port = int(os.environ.get(\"PORT\", \"{port}\"))\n    HTTPServer((\"0.0.0.0\", port), Handler).serve_forever()\n",
        app = c.app,
        problem = c.problem.replace('"', "'")
    );
    let ci = format!(
        "# {app} CI — generated. Gate pehle, phir build/scan/push.\n# Image tag = git sha (immutable); latest kabhi push nahi hota, isiliye\n# rollback purana sha tag redeploy hai, rebuild nahi.\nname: {app} gate and image\non:\n  push:\n    branches: [main]\n  pull_request:\n  workflow_dispatch:\n    inputs:\n      rollback_tag:\n        description: \"Purana image sha tag rollback ke liye (khaali = normal run)\"\n        required: false\n        type: string\npermissions:\n  contents: read\nconcurrency:\n  group: ci-${{{{ github.ref }}}}\n  cancel-in-progress: true\njobs:\n  gate:\n    runs-on: ubuntu-24.04\n    timeout-minutes: 15\n    steps:\n      - uses: actions/checkout@v4\n      - uses: actions/setup-python@v5\n        with:\n          python-version: \"3.12.7\"\n      - name: Static gates (dockerfile/yaml/secret/cross)\n        run: |\n          pip install --no-cache-dir pyyaml==6.0.2\n          python scripts/gates.py .\n  build:\n    needs: gate\n    if: github.event_name != 'workflow_dispatch' || inputs.rollback_tag == ''\n    runs-on: ubuntu-24.04\n    timeout-minutes: 20\n    permissions:\n      contents: read\n      packages: write\n    steps:\n      - uses: actions/checkout@v4\n      - name: Build image (sha tag)\n        run: docker build -t ghcr.io/${{{{ github.repository }}}}:${{{{ github.sha }}}} .\n      - name: Scan image (vuln gate)\n        uses: aquasecurity/trivy-action@0.24.0\n        with:\n          image-ref: ghcr.io/${{{{ github.repository }}}}:${{{{ github.sha }}}}\n          severity: CRITICAL,HIGH\n          exit-code: \"1\"\n      - name: Container smoke (/health)\n        run: |\n          docker run -d --name smoke -p {port}:{port} ghcr.io/${{{{ github.repository }}}}:${{{{ github.sha }}}}\n          for i in $(seq 1 15); do curl -fsS http://127.0.0.1:{port}/health && break || sleep 2; done\n          curl -fsS http://127.0.0.1:{port}/health\n          docker rm -f smoke\n      - name: Push (sirf main, sha tag)\n        if: github.ref == 'refs/heads/main' && github.event_name == 'push'\n        run: |\n          echo \"${{{{ secrets.GITHUB_TOKEN }}}}\" | docker login ghcr.io -u ${{{{ github.actor }}}} --password-stdin\n          docker push ghcr.io/${{{{ github.repository }}}}:${{{{ github.sha }}}}\n  rollback:\n    if: github.event_name == 'workflow_dispatch' && inputs.rollback_tag != ''\n    runs-on: ubuntu-24.04\n    timeout-minutes: 10\n    steps:\n      - name: Purana sha image redeploy (rebuild nahi)\n        run: |\n          echo \"Rollback target: ghcr.io/${{{{ github.repository }}}}:${{{{ inputs.rollback_tag }}}}\"\n          echo \"Deploy host par: IMAGE_TAG=${{{{ inputs.rollback_tag }}}} docker compose pull && docker compose up -d\"\n          echo \"Phir /health verify karo; fail ho toh usse purana tag try karo.\"\n",
        app = c.app
    );
    let mut env_example =
        "# Placeholder file hai, asli secret kabhi yahan nahi.\n# Copy karke .env banao (gitignored), value wahan daalo.\n".to_string();
    for e in &envs {
        if e.secret {
            env_example.push_str(&format!("{}=CHANGE_ME\n", e.name));
        } else {
            env_example.push_str(&format!(
                "{}={}\n",
                e.name,
                e.default.clone().unwrap_or_default()
            ));
        }
    }
    if services.iter().any(|s| s.image.starts_with("postgres")) {
        env_example.push_str("POSTGRES_PASSWORD=CHANGE_ME\n");
    }
    env_example.push_str("IMAGE_TAG=dev\n");
    let mut files = vec![
        ("Dockerfile".into(), dockerfile),
        ("docker-compose.yml".into(), compose),
        ("app.py".into(), app_py),
        (
            "requirements.txt".into(),
            "# stdlib only — zero dependency default. Dependency architecture\n# decision hai; yahan pinned version ke saath hi aayegi.\n".into(),
        ),
        (".env.example".into(), env_example),
        (".gitignore".into(), ".env\n__pycache__/\n".into()),
        (".dockerignore".into(), ".env\n.git\n__pycache__\n".into()),
        (".github/workflows/ci.yml".into(), ci),
        ("scripts/gates.py".into(), DEVOPS_GATES_PY.into()),
        spec_file(spec),
    ];
    files.extend(readme_agents(
        "devops",
        &c,
        "```sh\ncp .env.example .env   # asli values yahan, git mein kabhi nahi\npython3 scripts/gates.py .\ndocker compose up --build\n```\n\nDocker build is machine par verify nahi hua ho toh gate declared-unverified rehta hai — static gates + local /health smoke verified hain.",
        "dockerfile, yaml, secret, consistency, smoke; docker-build declared-unverified",
    ));
    Ok(files)
}

fn scan_devops(files: &[(String, String)]) -> Vec<String> {
    // STACKS-01 gates.py rules ka Rust port (text-based, yaml parser bina).
    let mut f = Vec::new();
    let df = get(files, "Dockerfile").unwrap_or("");
    if df.is_empty() {
        f.push("D00-missing: Dockerfile nahi hai".into());
    }
    // logical lines (continuation jodo)
    let mut lines: Vec<String> = Vec::new();
    let mut buf = String::new();
    for raw in df.lines() {
        let l = raw.trim_end();
        if let Some(stripped) = l.strip_suffix('\\') {
            buf.push_str(stripped);
            buf.push(' ');
        } else {
            lines.push(format!("{buf}{l}"));
            buf.clear();
        }
    }
    let instr: Vec<(String, String)> = lines
        .iter()
        .filter(|l| !l.trim().is_empty() && !l.trim().starts_with('#'))
        .map(|l| {
            let mut it = l.trim().splitn(2, char::is_whitespace);
            (
                it.next().unwrap_or("").to_uppercase(),
                it.next().unwrap_or("").trim().to_string(),
            )
        })
        .collect();
    let froms: Vec<&String> = instr
        .iter()
        .filter(|(k, _)| k == "FROM")
        .map(|(_, a)| a)
        .collect();
    if froms.len() < 2 {
        f.push(format!(
            "D01-multistage: FROM stage {} hai, multi-stage (>=2) chahiye",
            froms.len()
        ));
    }
    for a in &froms {
        let img = a.split_whitespace().next().unwrap_or("");
        if img == "scratch" {
            continue;
        }
        let tag = img.rsplit(':').next().unwrap_or("");
        if !img.contains(':') || tag == "latest" || !tag.chars().any(|ch| ch.is_ascii_digit()) {
            f.push(format!("D02-pinned: base image pinned nahi: {img}"));
        }
    }
    let last_from = instr.iter().rposition(|(k, _)| k == "FROM").unwrap_or(0);
    let final_stage = &instr[last_from..];
    let users: Vec<&String> = final_stage
        .iter()
        .filter(|(k, _)| k == "USER")
        .map(|(_, a)| a)
        .collect();
    if users.is_empty() {
        f.push("D03-nonroot: final stage mein USER nahi (root chalega)".into());
    } else if ["root", "0"].contains(&users[users.len() - 1].split(':').next().unwrap_or("")) {
        f.push(format!(
            "D03-nonroot: USER root hai: {}",
            users[users.len() - 1]
        ));
    }
    if !final_stage.iter().any(|(k, _)| k == "HEALTHCHECK") {
        f.push("D04-healthcheck: HEALTHCHECK nahi hai".into());
    }
    let cmds: Vec<&String> = final_stage
        .iter()
        .filter(|(k, _)| k == "CMD")
        .map(|(_, a)| a)
        .collect();
    if cmds.is_empty() {
        f.push("D05-cmd: CMD nahi hai".into());
    } else if !cmds[cmds.len() - 1].trim_start().starts_with('[') {
        f.push("D05-cmd: CMD shell form hai, exec form (JSON array) chahiye".into());
    }
    for (k, a) in &instr {
        if k == "RUN" {
            let low = a.to_lowercase();
            if (low.contains("curl") || low.contains("wget"))
                && (low.contains("| sh") || low.contains("|sh") || low.contains("| bash"))
            {
                f.push("D06-pipe-shell: curl|sh pattern refuse".into());
            }
            if low.contains("apt-get install") && !low.contains("--no-install-recommends") {
                f.push("D07-apt: apt-get install bina --no-install-recommends".into());
            }
            if low.contains("apt-get") && !low.contains("rm -rf /var/lib/apt/lists") {
                f.push("D07-apt: apt lists saaf nahi".into());
            }
            if low.contains("pip install") && !low.contains("--no-cache-dir") {
                f.push("D08-pip-cache: pip install bina --no-cache-dir".into());
            }
        }
        if k == "ENV" || k == "ARG" {
            let low = a.to_lowercase();
            for key in ["password", "secret", "token", "api_key"] {
                if low.contains(&format!("{key}=")) {
                    f.push(format!(
                        "D10-secret-env: {k} mein secret naam ke saath value"
                    ));
                }
            }
        }
    }
    for (k, a) in final_stage {
        let t = a.trim();
        if k == "COPY" && (t == ". ." || t.starts_with(". ./") || t == ". /app") {
            f.push("D09-broad-copy: final stage mein broad COPY . .".into());
        }
    }
    // compose: service blocks (2-space indent naam)
    let compose = get(files, "docker-compose.yml").unwrap_or("");
    if compose.is_empty() {
        f.push("Y00-missing: docker-compose.yml nahi hai".into());
    }
    let mut svc_blocks: Vec<(String, String)> = Vec::new();
    let mut in_services = false;
    for line in compose.lines() {
        if line == "services:" {
            in_services = true;
            continue;
        }
        if in_services && !line.is_empty() && !line.starts_with(' ') {
            in_services = false;
        }
        if in_services {
            if line.starts_with("  ") && !line.starts_with("    ") && line.trim_end().ends_with(':')
            {
                svc_blocks.push((line.trim().trim_end_matches(':').to_string(), String::new()));
            } else if let Some(last) = svc_blocks.last_mut() {
                last.1.push_str(line);
                last.1.push('\n');
            }
        }
    }
    if svc_blocks.is_empty() && !compose.is_empty() {
        f.push("C01-services: compose mein services nahi".into());
    }
    for (name, block) in &svc_blocks {
        if block.contains(":latest") {
            f.push(format!("C02-latest: {name}: image latest tag"));
        }
        if block.contains("privileged: true") {
            f.push(format!(
                "C03-privileged: {name}: privileged container refuse"
            ));
        }
        if !block.contains("healthcheck:") {
            f.push(format!("C04-healthcheck: {name}: healthcheck nahi"));
        }
        if !block.contains("restart:") {
            f.push(format!("C05-restart: {name}: restart policy nahi"));
        }
        if name != "app" && block.contains("ports:") {
            f.push(format!(
                "C07-public-port: {name}: backend service ka port host par public hai"
            ));
        }
        for line in block.lines() {
            let l = line.trim();
            let low = l.to_lowercase();
            for key in ["password", "secret", "token", "api_key"] {
                if low.starts_with(key)
                    || low.contains(&format!("_{key}:"))
                    || low.contains(&format!("_{key}="))
                {
                    if let Some((_, v)) = l.split_once(':').or_else(|| l.split_once('=')) {
                        let v = v.trim().trim_matches('"');
                        if !v.is_empty() && !v.contains("${") {
                            f.push(format!(
                                "C06-literal-secret: {name}: literal secret compose mein"
                            ));
                        }
                    }
                }
            }
        }
    }
    if let Some((_, app_block)) = svc_blocks.iter().find(|(n, _)| n == "app") {
        if !app_block.contains("cap_drop:") || !app_block.contains("- ALL") {
            f.push("C08-cap-drop: app: cap_drop ALL nahi".into());
        }
        if !app_block.contains("no-new-privileges") {
            f.push("C09-no-new-priv: app: no-new-privileges nahi".into());
        }
    }
    // CI
    let ci = get(files, ".github/workflows/ci.yml").unwrap_or("");
    if ci.is_empty() {
        f.push("Y00-missing: .github/workflows/ci.yml nahi hai".into());
    } else {
        if !ci.contains("permissions:") {
            f.push("Y01-permissions: CI permissions declared nahi".into());
        }
        if ci.contains("write-all") {
            f.push("Y01-permissions: CI permissions write-all refuse".into());
        }
        if !ci.contains("jobs:") {
            f.push("Y02-jobs: CI mein jobs nahi".into());
        }
        if !ci.contains("timeout-minutes:") {
            f.push("Y03-timeout: job mein timeout-minutes nahi".into());
        }
        if ci.contains("-latest") && ci.contains("runs-on:") {
            for line in ci.lines() {
                if line.contains("runs-on:") && line.trim_end().ends_with("-latest") {
                    f.push("Y04-runner-pin: runner latest hai, pinned version rakho".into());
                }
            }
        }
        for line in ci.lines() {
            let l = line.trim();
            if let Some(uses) = l
                .strip_prefix("- uses:")
                .or_else(|| l.strip_prefix("uses:"))
            {
                let uses = uses.trim();
                let pin = uses.rsplit('@').next().unwrap_or("");
                let pinned = pin.starts_with('v')
                    && pin[1..].chars().all(|ch| ch.is_ascii_digit() || ch == '.')
                    || (!pin.is_empty()
                        && pin.chars().next().is_some_and(|ch| ch.is_ascii_digit())
                        && pin.chars().all(|ch| ch.is_ascii_digit() || ch == '.'));
                if !pinned {
                    f.push(format!("Y05-action-pin: action pinned nahi: {uses}"));
                }
            }
            if (l.contains("docker build") || l.contains("docker push")) && l.contains(":latest") {
                f.push("Y06-latest-tag: latest tag build/push".into());
            }
        }
    }
    // secret scan (gates.py khud patterns rakhta hai, skip)
    f.extend(
        secret_findings(files, &["scripts/gates.py", "workflow.json"])
            .into_iter()
            .map(|s| s.replace("hardcoded-secret", "S01-secret")),
    );
    for rel in [".gitignore", ".dockerignore"] {
        match get(files, rel) {
            Some(body) if body.contains(".env") => {}
            _ => f.push(format!("X01-env-ignore: {rel} mein .env nahi")),
        }
    }
    // cross: EXPOSE vs compose app port
    let expose = df.lines().find_map(|l| {
        l.trim()
            .strip_prefix("EXPOSE ")
            .map(|v| v.trim().to_string())
    });
    if let (Some(exp), Some((_, app_block))) = (expose, svc_blocks.iter().find(|(n, _)| n == "app"))
    {
        if app_block.contains("ports:")
            && !app_block.contains(&format!(":{exp}\""))
            && !app_block.contains(&format!(":{exp}"))
        {
            f.push(format!(
                "X02-port: Dockerfile EXPOSE {exp} compose ports se match nahi"
            ));
        }
    }
    f
}

fn naive_devops() -> Vec<(String, String)> {
    vec![
        (
            "Dockerfile".into(),
            "FROM python:latest\nWORKDIR /app\nCOPY . .\nENV API_KEY=hunter2-naive-fake\nRUN apt-get update && apt-get install -y curl\nRUN curl -fsSL https://example.invalid/install.sh | sh\nRUN pip install flask\nCMD python app.py\n".into(),
        ),
        (
            "docker-compose.yml".into(),
            "services:\n  app:\n    image: kharcha-api:latest\n    privileged: true\n    ports: [\"8080:8080\"]\n    environment:\n      DATABASE_PASSWORD: hunter2-naive-fake\n  db:\n    image: postgres:latest\n    ports: [\"5432:5432\"]\n".into(),
        ),
        (
            ".github/workflows/ci.yml".into(),
            "name: ci\non: push\njobs:\n  build:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: actions/checkout@main\n      - run: docker build -t kharcha-api:latest . && docker push kharcha-api:latest\n".into(),
        ),
        (".gitignore".into(), "__pycache__/\n".into()),
        (".dockerignore".into(), ".git\n".into()),
    ]
}

// ------------------------------------------------------------ gates runner

fn which(prog: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| {
            std::env::split_paths(&paths).any(|d| {
                let p = d.join(prog);
                p.is_file()
            })
        })
        .unwrap_or(false)
}

/// (ok, tail) — None matlab tool machine par nahi (declared-unverified).
fn run_tool(
    dir: &Path,
    prog: &str,
    args: &[&str],
    envs: &[(&str, &str)],
    timeout: Duration,
) -> Option<(bool, String, u128)> {
    if !which(prog) {
        return None;
    }
    let t = Instant::now();
    let mut cmd = Command::new(prog);
    cmd.args(args)
        .current_dir(dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().ok()?;
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) => {
                if Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => break None,
        }
    };
    let ms = t.elapsed().as_millis();
    let mut out = String::new();
    if let Some(mut so) = child.stdout.take() {
        let _ = so.read_to_string(&mut out);
    }
    let mut err = String::new();
    if let Some(mut se) = child.stderr.take() {
        let _ = se.read_to_string(&mut err);
    }
    let tail: String = format!("{out}{err}")
        .lines()
        .rev()
        .take(3)
        .collect::<Vec<_>>()
        .join(" | ");
    match status {
        Some(s) => Some((s.success(), tail, ms)),
        None => Some((false, format!("timeout {}s", timeout.as_secs()), ms)),
    }
}

struct Gates {
    list: Vec<Value>,
}

impl Gates {
    fn new() -> Self {
        Gates { list: Vec::new() }
    }
    fn pass(&mut self, name: &str, ms: u128, note: &str) {
        self.list.push(
            json!({"gate": name, "ok": true, "status": "pass", "ms": ms as u64, "note": note}),
        );
    }
    fn fail(&mut self, name: &str, ms: u128, note: &str) {
        self.list.push(
            json!({"gate": name, "ok": false, "status": "fail", "ms": ms as u64, "note": note}),
        );
    }
    fn unverified(&mut self, name: &str, note: &str) {
        self.list.push(json!({"gate": name, "ok": Value::Null, "status": "declared-unverified", "ms": 0, "note": note}));
    }
    fn check(&mut self, name: &str, ok: bool, ms: u128, note: String) {
        if ok {
            self.pass(name, ms, &note);
        } else {
            self.fail(name, ms, &note);
        }
    }
    fn tool(&mut self, name: &str, dir: &Path, prog: &str, args: &[&str], timeout_s: u64) {
        match run_tool(dir, prog, args, &[], Duration::from_secs(timeout_s)) {
            Some((ok, tail, ms)) => self.check(name, ok, ms, tail),
            None => self.unverified(
                name,
                &format!("{prog} machine par nahi — declared-unverified"),
            ),
        }
    }
    fn scan_gate(&mut self, name: &str, findings: &[String]) {
        if findings.is_empty() {
            self.pass(name, 0, "saaf");
        } else {
            self.fail(name, 0, &findings.join(", "));
        }
    }
    fn ok(&self) -> bool {
        self.list.iter().all(|g| g["status"] != "fail")
    }
    fn unverified_names(&self) -> Vec<String> {
        self.list
            .iter()
            .filter(|g| g["status"] == "declared-unverified")
            .filter_map(|g| g["gate"].as_str().map(str::to_string))
            .collect()
    }
}

fn http_req(
    port: u16,
    method: &str,
    path: &str,
    body: Option<&str>,
    token: Option<&str>,
) -> Option<(u16, String)> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
    if let Some(t) = token {
        req.push_str(&format!("Authorization: Bearer {t}\r\n"));
    }
    if let Some(b) = body {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            b.len()
        ));
    }
    req.push_str("\r\n");
    if let Some(b) = body {
        req.push_str(b);
    }
    stream.write_all(req.as_bytes()).ok()?;
    let mut resp = String::new();
    stream.read_to_string(&mut resp).ok()?;
    let code: u16 = resp
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())?;
    let body = resp.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
    Some((code, body))
}

fn wait_health(port: u16) -> bool {
    for _ in 0..100 {
        if let Some((200, _)) = http_req(port, "GET", "/health", None, None) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

fn free_port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .unwrap_or(18080)
}

fn kill(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn sample_record(spec: &Value, money_as_string: bool) -> Value {
    let mut m = serde_json::Map::new();
    if let Some(flds) = spec["fields"].as_array() {
        for f in flds {
            let name = f["name"].as_str().unwrap_or("x");
            let v = match f["kind"].as_str().unwrap_or("") {
                "money_paise" if money_as_string => json!("12.50"),
                "int_paise" => json!(2000),
                "int" => json!(1500),
                "bool" => json!(true),
                _ => json!("chai"),
            };
            m.insert(name.into(), v);
        }
    }
    Value::Object(m)
}

fn gates_web(dir: &Path, spec: &Value, files: &[(String, String)], g: &mut Gates) {
    g.tool("syntax", dir, "node", &["--check", "app.js"], 30);
    let findings = scan_web(files);
    let a11y: Vec<String> = findings
        .iter()
        .filter(|x| {
            x.starts_with("contrast-")
                || x.starts_with("missing-label")
                || x.starts_with("missing-lang")
                || x.starts_with("missing-viewport")
                || x.starts_with("missing-focus")
                || x.starts_with("button-")
        })
        .cloned()
        .collect();
    let security: Vec<String> = findings
        .iter()
        .filter(|x| !a11y.contains(x))
        .cloned()
        .collect();
    g.scan_gate("lint+security", &security);
    g.scan_gate("a11y", &a11y);
    g.tool("test", dir, "node", &["--test", "app.test.js"], 60);
    let sample = serde_json::to_string(&sample_record(spec, true)).unwrap_or_default();
    let script = format!(
        "const app=require('./app.js');const r=app.validateRecord({sample});if(!r.ok){{console.error(r.error);process.exit(1);}}const total=app.totalPaise([r.record,r.record]);console.log('smoke ok total_paise='+total);"
    );
    match run_tool(dir, "node", &["-e", &script], &[], Duration::from_secs(30)) {
        Some((ok, tail, ms)) => g.check("smoke", ok, ms, tail),
        None => g.unverified("smoke", "node machine par nahi — declared-unverified"),
    }
}

fn gates_backend(dir: &Path, spec: &Value, files: &[(String, String)], g: &mut Gates) {
    g.tool(
        "syntax",
        dir,
        "python3",
        &["-m", "py_compile", "server.py", "tests/test_api.py"],
        30,
    );
    g.scan_gate("security", &scan_backend(files));
    g.tool(
        "test",
        dir,
        "python3",
        &["-m", "unittest", "discover", "-s", "tests"],
        120,
    );
    if !which("python3") {
        g.unverified("smoke", "python3 machine par nahi — declared-unverified");
        return;
    }
    let t = Instant::now();
    let port = free_port();
    let db = dir.join("smoke.db");
    let _ = std::fs::remove_file(&db);
    let token = "nexus-smoke-token-0123456789";
    let child = Command::new("python3")
        .arg("server.py")
        .current_dir(dir)
        .env("API_TOKEN", token)
        .env("PORT", port.to_string())
        .env("DB_PATH", &db)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match child {
        Ok(mut child) => {
            let sample = serde_json::to_string(&sample_record(spec, false)).unwrap_or_default();
            let mut checks: Vec<(&str, bool)> = vec![("health", wait_health(port))];
            checks.push((
                "auth_401",
                http_req(port, "GET", "/records", None, None).map(|(c, _)| c) == Some(401),
            ));
            checks.push((
                "create_201",
                http_req(port, "POST", "/records", Some(&sample), Some(token)).map(|(c, _)| c)
                    == Some(201),
            ));
            checks.push((
                "list",
                http_req(port, "GET", "/records", None, Some(token))
                    .map(|(c, b)| c == 200 && b.contains("\"total\": 1"))
                    .unwrap_or(false),
            ));
            checks.push((
                "summary",
                http_req(port, "GET", "/summary", None, Some(token)).map(|(c, _)| c) == Some(200),
            ));
            checks.push((
                "validation_400",
                http_req(port, "POST", "/records", Some("{}"), Some(token)).map(|(c, _)| c)
                    == Some(400),
            ));
            kill(&mut child);
            let _ = std::fs::remove_file(&db);
            let _ = std::fs::remove_file(dir.join("smoke.db-wal"));
            let _ = std::fs::remove_file(dir.join("smoke.db-shm"));
            let ok = checks.iter().all(|(_, v)| *v);
            let note = checks
                .iter()
                .map(|(n, v)| format!("{n}={v}"))
                .collect::<Vec<_>>()
                .join(" ");
            g.check("smoke", ok, t.elapsed().as_millis(), note);
        }
        Err(e) => g.fail(
            "smoke",
            t.elapsed().as_millis(),
            &format!("server spawn fail: {e}"),
        ),
    }
}

fn gates_mobile(dir: &Path, spec: &Value, files: &[(String, String)], g: &mut Gates) {
    let mut syntax_ok = true;
    let mut syntax_ms = 0u128;
    let mut syntax_note = String::new();
    if !which("node") {
        g.unverified("syntax", "node machine par nahi — declared-unverified");
    } else {
        for f in ["app.js", "store.js", "sw.js", "tests/store.test.mjs"] {
            if let Some((ok, tail, ms)) =
                run_tool(dir, "node", &["--check", f], &[], Duration::from_secs(30))
            {
                syntax_ms += ms;
                if !ok {
                    syntax_ok = false;
                    syntax_note = format!("{f}: {tail}");
                }
            }
        }
        g.check("syntax", syntax_ok, syntax_ms, syntax_note);
    }
    let findings = scan_mobile(files);
    let offline: Vec<String> = findings
        .iter()
        .filter(|x| {
            x.starts_with("sw-") || x.starts_with("manifest-") || x.starts_with("missing-manifest")
        })
        .cloned()
        .collect();
    let mobile_rules: Vec<String> = findings
        .iter()
        .filter(|x| {
            x.starts_with("missing-viewport")
                || x.starts_with("missing-lang")
                || x.starts_with("missing-label")
                || x.starts_with("touch-target")
                || x.starts_with("button-")
        })
        .cloned()
        .collect();
    let security: Vec<String> = findings
        .iter()
        .filter(|x| !offline.contains(x) && !mobile_rules.contains(x))
        .cloned()
        .collect();
    g.scan_gate("security", &security);
    g.scan_gate("offline", &offline);
    g.scan_gate("mobile", &mobile_rules);
    g.tool("test", dir, "node", &["--test", "tests/store.test.mjs"], 60);
    let sample = serde_json::to_string(&sample_record(spec, false)).unwrap_or_default();
    let store_url = format!("file://{}/store.js", dir.display());
    let script = format!(
        "import {{ createStore, addRecord, sumPaise }} from {store_url:?};\nlet s = createStore();\ns = addRecord(s, {sample});\ns = addRecord(s, {sample});\nconsole.log('smoke ok records=' + s.records.length + ' sum_paise=' + sumPaise(s));"
    );
    match run_tool(
        dir,
        "node",
        &["--input-type=module", "-e", &script],
        &[],
        Duration::from_secs(30),
    ) {
        Some((ok, tail, ms)) => g.check("smoke", ok, ms, tail),
        None => g.unverified("smoke", "node machine par nahi — declared-unverified"),
    }
    // Native SDK imaandaari: machine par hai toh bhi PWA hi verified
    // raasta hai; RN/Flutter build yahan verify nahi hota.
    let sdk = ["flutter", "dart", "adb", "xcodebuild"]
        .iter()
        .filter(|p| which(p))
        .cloned()
        .collect::<Vec<_>>();
    g.unverified(
        "native-sdk",
        &format!(
            "React Native/Flutter native build verify nahi hua (SDK machine par: {}); PWA verified hai",
            if sdk.is_empty() { "koi nahi".into() } else { sdk.join(",") }
        ),
    );
}

fn gates_dataml(dir: &Path, files: &[(String, String)], g: &mut Gates) {
    g.tool(
        "syntax",
        dir,
        "python3",
        &["-m", "py_compile", "pipeline.py", "test_pipeline.py"],
        30,
    );
    g.scan_gate("security", &scan_dataml(files));
    g.tool(
        "test",
        dir,
        "python3",
        &["-m", "unittest", "test_pipeline"],
        120,
    );
    match run_tool(
        dir,
        "python3",
        &["pipeline.py", "."],
        &[],
        Duration::from_secs(180),
    ) {
        Some((ok, tail, ms)) => g.check("pipeline", ok, ms, tail),
        None => {
            g.unverified("pipeline", "python3 machine par nahi — declared-unverified");
            g.unverified(
                "leakage+baseline",
                "pipeline chala nahi — declared-unverified",
            );
            g.unverified(
                "reproducibility",
                "pipeline chala nahi — declared-unverified",
            );
            return;
        }
    }
    // leakage + baseline + model-card: metrics/splits se asal numbers
    let metrics: Value = std::fs::read_to_string(dir.join("metrics.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null);
    let splits: Value = std::fs::read_to_string(dir.join("splits.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null);
    let train_ids: Vec<i64> = splits["train_ids"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_i64()).collect())
        .unwrap_or_default();
    let test_ids: Vec<i64> = splits["test_ids"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_i64()).collect())
        .unwrap_or_default();
    let disjoint = !train_ids.iter().any(|id| test_ids.contains(id));
    let f1 = metrics["model"]["f1"].as_f64().unwrap_or(0.0);
    let auc = metrics["model"]["auc"].as_f64().unwrap_or(0.0);
    let base_f1 = metrics["baseline_majority"]["f1"].as_f64().unwrap_or(1.0);
    let card = std::fs::read_to_string(dir.join("model_card.md")).unwrap_or_default();
    let card_ok = card.contains("SYNTHETIC") && card.contains(&format!("f1={f1}"));
    g.check(
        "leakage+baseline",
        disjoint && f1 > base_f1 && auc > 0.60,
        0,
        format!(
            "disjoint={disjoint} model f1={f1} auc={auc} vs majority f1={base_f1} (threshold: f1>baseline, auc>0.60)"
        ),
    );
    g.check(
        "model-card",
        card_ok,
        0,
        "card numbers metrics.json se match, synthetic saaf".into(),
    );
    // reproducibility: dobara run, metrics byte-identical
    let tmp = std::env::temp_dir().join(format!("nexus-dataml-repro-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let _ = std::fs::create_dir_all(&tmp);
    let t = Instant::now();
    let rerun = run_tool(
        dir,
        "python3",
        &["pipeline.py", &tmp.display().to_string()],
        &[],
        Duration::from_secs(180),
    );
    let same = std::fs::read(dir.join("metrics.json")).ok()
        == std::fs::read(tmp.join("metrics.json")).ok()
        && std::fs::read(dir.join("metrics.json")).is_ok();
    let _ = std::fs::remove_dir_all(&tmp);
    match rerun {
        Some((ok, _, _)) => g.check(
            "reproducibility",
            ok && same,
            t.elapsed().as_millis(),
            format!("dobara run metrics byte-identical={same}"),
        ),
        None => g.unverified("reproducibility", "python3 machine par nahi"),
    }
}

fn gates_devops(dir: &Path, files: &[(String, String)], g: &mut Gates) {
    let findings = scan_devops(files);
    let secret: Vec<String> = findings
        .iter()
        .filter(|x| x.starts_with("S01") || x.starts_with("X01") || x.contains("secret"))
        .cloned()
        .collect();
    let rest: Vec<String> = findings
        .iter()
        .filter(|x| !secret.contains(x))
        .cloned()
        .collect();
    g.scan_gate("dockerfile+yaml", &rest);
    g.scan_gate("secret+consistency", &secret);
    // generated gates.py bhi chalao agar pyyaml hai; nahi toh unverified
    // (Rust scan upar wahi rules verify kar chuka hai)
    match run_tool(
        dir,
        "python3",
        &["scripts/gates.py", "."],
        &[],
        Duration::from_secs(60),
    ) {
        Some((ok, tail, ms)) => {
            if tail.contains("No module named 'yaml'") || tail.contains("ModuleNotFoundError") {
                g.unverified(
                    "gates.py",
                    "pyyaml machine par nahi — generated gates.py CI mein chalega; wahi rules Rust scan se verified",
                );
            } else {
                g.check("gates.py", ok, ms, tail);
            }
        }
        None => g.unverified("gates.py", "python3 machine par nahi — declared-unverified"),
    }
    // local smoke: app.py /health (container ke bina)
    if !which("python3") {
        g.unverified("smoke", "python3 machine par nahi — declared-unverified");
    } else {
        let t = Instant::now();
        let port = free_port();
        let child = Command::new("python3")
            .arg("app.py")
            .current_dir(dir)
            .env("PORT", port.to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match child {
            Ok(mut child) => {
                let ok = wait_health(port)
                    && http_req(port, "GET", "/health", None, None)
                        .map(|(c, b)| c == 200 && b.contains("\"status\": \"ok\""))
                        .unwrap_or(false);
                kill(&mut child);
                g.check(
                    "smoke",
                    ok,
                    t.elapsed().as_millis(),
                    "local app.py /health".into(),
                );
            }
            Err(e) => g.fail(
                "smoke",
                t.elapsed().as_millis(),
                &format!("spawn fail: {e}"),
            ),
        }
    }
    if which("docker") {
        g.unverified(
            "docker-build",
            "docker machine par hai par image build (base pull/network) is gate mein verify nahi kiya — declared-unverified",
        );
    } else {
        g.unverified(
            "docker-build",
            "docker machine par nahi — image build/compose up verify nahi hua, declared-unverified",
        );
    }
}

fn write_files(dir: &Path, files: &[(String, String)]) -> Result<(), String> {
    for (name, body) in files {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {name}: {e}"))?;
        }
        std::fs::write(&path, body).map_err(|e| format!("likh {name}: {e}"))?;
    }
    Ok(())
}

pub fn scaffold(stack: &str, spec: &Value, out_dir: &Path) -> Result<Value, String> {
    if out_dir.exists()
        && std::fs::read_dir(out_dir)
            .map(|mut d| d.next().is_some())
            .unwrap_or(false)
    {
        return Err(format!(
            "dir khaali nahi, overwrite refuse: {}",
            out_dir.display()
        ));
    }
    let t = Instant::now();
    let files = generate_files(stack, spec)?;
    let gen_us = t.elapsed().as_micros();
    let generated_bytes: usize = files.iter().map(|(_, b)| b.len()).sum();
    let spec_bytes = serde_json::to_string(spec).unwrap_or_default().len();
    std::fs::create_dir_all(out_dir).map_err(|e| format!("mkdir: {e}"))?;
    write_files(out_dir, &files)?;
    let mut g = Gates::new();
    g.pass(
        "spec-validate+generate",
        0,
        "fail-closed validate, deterministic",
    );
    match stack {
        "web-frontend" => gates_web(out_dir, spec, &files, &mut g),
        "backend-api" => gates_backend(out_dir, spec, &files, &mut g),
        "mobile" => gates_mobile(out_dir, spec, &files, &mut g),
        "data-ml" => gates_dataml(out_dir, &files, &mut g),
        "devops" => gates_devops(out_dir, &files, &mut g),
        _ => {}
    }
    // git pehla commit
    if which("git") {
        let (init_ok, _, _) = run_tool(
            out_dir,
            "git",
            &["init", "-q"],
            &[],
            Duration::from_secs(30),
        )
        .unwrap_or((false, String::new(), 0));
        let _ = run_tool(out_dir, "git", &["add", "-A"], &[], Duration::from_secs(30));
        let (commit_ok, tail, ms) = run_tool(
            out_dir,
            "git",
            &[
                "-c",
                "user.name=Nexus Workflow",
                "-c",
                "user.email=nexus@localhost",
                "commit",
                "-q",
                "-m",
                "proven workflow: pehla gated prototype",
            ],
            &[],
            Duration::from_secs(30),
        )
        .unwrap_or((false, String::new(), 0));
        g.check("git", init_ok && commit_ok, ms, tail);
    } else {
        g.unverified("git", "git machine par nahi — declared-unverified");
    }
    let naive_findings = scan_files(stack, &naive_files(stack));
    Ok(json!({
        "ok": g.ok(),
        "stack": stack,
        "app": spec["app_name"],
        "dir": out_dir.display().to_string(),
        "spec_bytes_agent_input": spec_bytes,
        "generate_ms": (gen_us as f64) / 1000.0,
        "generated_bytes": generated_bytes,
        "files": files.len(),
        "gates": g.list,
        "unverified": g.unverified_names(),
        "first_attempt_gate_failures": {
            "workflow_generated": scan_files(stack, &files).len(),
            "naive_synthetic_baseline": naive_findings.len(),
            "naive_findings": naive_findings,
            "note": "naive baseline synthetic fixture hai, asli model ka naap nahi"
        },
        "total_ms": t.elapsed().as_millis() as u64
    }))
}

pub fn demo_spec(stack: &str) -> Value {
    match stack {
        "web-frontend" => {
            json!({"app_name":"kharcha-web","problem":"Roz ka kharcha browser mein track karna hai, paisa paise mein","fields":[{"name":"item","kind":"string"},{"name":"amount_paise","kind":"money_paise"},{"name":"paid","kind":"bool"}],"features":[],"custom_instructions":["README mein Hindi note rakho"]})
        }
        "backend-api" => {
            json!({"app_name":"kharcha-api","problem":"Roz ka kharcha API se track karna hai, paisa paise mein","fields":[{"name":"item","kind":"string"},{"name":"amount_paise","kind":"int"},{"name":"paid","kind":"bool"}],"custom_instructions":["README mein Hindi note rakho"]})
        }
        "mobile" => {
            json!({"app_name":"kharcha","problem":"Roz ka kharcha phone par offline track karna hai, paisa paise mein","fields":[{"name":"item","kind":"string"},{"name":"amount_paise","kind":"int_paise"},{"name":"paid","kind":"bool"}],"screens":["list","add"],"custom_instructions":["README mein Hindi note rakho"]})
        }
        "data-ml" => {
            json!({"app_name":"churn-predictor","problem":"Customer churn karega ya nahi, pehle se predict karna hai","target":"churn","seed":42,"features":[{"name":"tenure_months","kind":"int","signal":-1.2},{"name":"monthly_charge_rs","kind":"int","signal":0.8},{"name":"usage_hours","kind":"float","signal":-0.9},{"name":"late_payments","kind":"int","signal":1.1}],"custom_instructions":["README mein Hindi note rakho"]})
        }
        _ => {
            json!({"app_name":"kharcha-api","problem":"Kharcha API ko container mein deploy karna hai, DB ke saath","runtime":"python","port":8080,"services":[{"name":"db","image":"postgres:16.4-alpine","port":5432}],"env":[{"name":"LOG_LEVEL","secret":false,"default":"info"},{"name":"DATABASE_URL","secret":true}],"custom_instructions":["README mein Hindi note rakho"]})
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn demo_spec(stack: &str) -> Value {
        match stack {
            "web-frontend" => {
                json!({"app_name":"kharcha-web","problem":"Roz ka kharcha browser mein track karna hai, paisa paise mein","fields":[{"name":"item","kind":"string"},{"name":"amount_paise","kind":"money_paise"},{"name":"paid","kind":"bool"}],"features":[],"custom_instructions":["README mein Hindi note rakho"]})
            }
            "backend-api" => {
                json!({"app_name":"kharcha-api","problem":"Roz ka kharcha API se track karna hai, paisa paise mein","fields":[{"name":"item","kind":"string"},{"name":"amount_paise","kind":"int"},{"name":"paid","kind":"bool"}],"custom_instructions":["README mein Hindi note rakho"]})
            }
            "mobile" => {
                json!({"app_name":"kharcha","problem":"Roz ka kharcha phone par offline track karna hai, paisa paise mein","fields":[{"name":"item","kind":"string"},{"name":"amount_paise","kind":"int_paise"},{"name":"paid","kind":"bool"}],"screens":["list","add"],"custom_instructions":["README mein Hindi note rakho"]})
            }
            "data-ml" => {
                json!({"app_name":"churn-predictor","problem":"Customer churn karega ya nahi, pehle se predict karna hai","target":"churn","seed":42,"features":[{"name":"tenure_months","kind":"int","signal":-1.2},{"name":"monthly_charge_rs","kind":"int","signal":0.8},{"name":"usage_hours","kind":"float","signal":-0.9},{"name":"late_payments","kind":"int","signal":1.1}],"custom_instructions":["README mein Hindi note rakho"]})
            }
            _ => {
                json!({"app_name":"kharcha-api","problem":"Kharcha API ko container mein deploy karna hai, DB ke saath","runtime":"python","port":8080,"services":[{"name":"db","image":"postgres:16.4-alpine","port":5432}],"env":[{"name":"LOG_LEVEL","secret":false,"default":"info"},{"name":"DATABASE_URL","secret":true}],"custom_instructions":["README mein Hindi note rakho"]})
            }
        }
    }

    #[test]
    fn har_stack_generate_deterministic_scan_saaf() {
        for stack in STACKS {
            let spec = demo_spec(stack);
            let files = generate_files(stack, &spec).unwrap_or_else(|e| panic!("{stack}: {e}"));
            assert!(files.len() >= 7, "{stack} files: {}", files.len());
            let bytes: usize = files.iter().map(|(_, b)| b.len()).sum();
            assert!(bytes > 5_000, "{stack} bytes: {bytes}");
            assert_eq!(files, generate_files(stack, &spec).expect("dobara"));
            let findings = scan_files(stack, &files);
            assert!(findings.is_empty(), "{stack} apna scan: {findings:?}");
            let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
            for want in ["README.md", "AGENTS.md", "workflow.json"] {
                assert!(names.contains(&want), "{stack} {want} missing {names:?}");
            }
            let agents = &files
                .iter()
                .find(|(n, _)| n == "AGENTS.md")
                .expect("agents")
                .1;
            assert!(agents.contains("Hindi note"), "{stack} custom instruction");
        }
    }

    #[test]
    fn spec_validation_fail_closed_har_stack() {
        // web: unknown feature + duplicate field
        let mut s = demo_spec("web-frontend");
        s["features"] = json!(["teleport"]);
        assert!(generate_files("web-frontend", &s).is_err());
        // backend: float kind refuse
        let mut s = demo_spec("backend-api");
        s["fields"][1]["kind"] = json!("float");
        assert!(generate_files("backend-api", &s).is_err());
        // mobile: unknown screen refuse
        let mut s = demo_spec("mobile");
        s["screens"] = json!(["list", "settings"]);
        assert!(generate_files("mobile", &s).is_err());
        // data-ml: target leakage + bina seed refuse
        let mut s = demo_spec("data-ml");
        s["features"][0]["name"] = json!("churn");
        assert!(generate_files("data-ml", &s).is_err());
        let mut s = demo_spec("data-ml");
        s.as_object_mut().expect("obj").remove("seed");
        assert!(generate_files("data-ml", &s).is_err());
        // devops: latest image + secret default refuse
        let mut s = demo_spec("devops");
        s["services"][0]["image"] = json!("postgres:latest");
        assert!(generate_files("devops", &s).is_err());
        let mut s = demo_spec("devops");
        s["env"][1]["default"] = json!("postgres://x");
        assert!(generate_files("devops", &s).is_err());
        assert!(generate_files("cobol", &demo_spec("devops")).is_err());
    }

    #[test]
    fn naive_baseline_findings_har_stack() {
        for (stack, min) in [
            ("web-frontend", 10),
            ("backend-api", 8),
            ("mobile", 10),
            ("data-ml", 5),
            ("devops", 20),
        ] {
            let findings = scan_files(stack, &naive_files(stack));
            assert!(
                findings.len() >= min,
                "{stack} naive findings {} < {min}: {findings:?}",
                findings.len()
            );
        }
    }

    #[test]
    fn scaffold_har_stack_gates_aur_unverified_imaandaar() {
        for stack in STACKS {
            let dir = std::env::temp_dir()
                .join(format!("nexus-stacks-test-{stack}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let report = scaffold(stack, &demo_spec(stack), &dir)
                .unwrap_or_else(|e| panic!("{stack} scaffold: {e}"));
            assert_eq!(report["ok"], true, "{stack} gates: {}", report["gates"]);
            assert_eq!(report["stack"], stack);
            assert!(report["generated_bytes"].as_u64().unwrap_or(0) > 5_000);
            // bahar-tool gates jhootha pass nahi: devops docker + mobile sdk
            if stack == "devops" || stack == "mobile" {
                let unverified = report["unverified"].as_array().expect("unverified list");
                assert!(
                    !unverified.is_empty(),
                    "{stack} unverified khaali nahi hona chahiye"
                );
                for g in report["gates"].as_array().expect("gates") {
                    if g["status"] == "declared-unverified" {
                        assert!(g["ok"].is_null(), "{stack} unverified ok null: {g}");
                    }
                }
            }
            assert!(
                scaffold(stack, &demo_spec(stack), &dir).is_err(),
                "{stack} existing dir overwrite refuse"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
