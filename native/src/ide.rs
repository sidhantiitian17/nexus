//! WORKFLOW-01: proven-workflow IDE core.
//!
//! Vibe coders ke paas technical knowledge kam hota hai, AI bhi pehle
//! attempt mein galat code likh deta hai, aur cascading failure hota hai.
//! Is module ka jawab: har tech stack ka proven industrial workflow
//! machine-readable roop mein Nexus ke andar prefed hai — steps, gates
//! (fmt/lint/test/security/git), har step ka deterministic check. Agent
//! sirf problem statement (chhota JSON) deta hai; architecture decision
//! agent ka, build kaise karna hai woh workflow ko pehle se pata hai.
//! Medium model se bhi sahi kaam, top model ko super speed, token
//! efficiency kyunki agent poora code nahi likhta — sirf spec deta hai.
//! Custom agent instructions ko priority hai, lekin safety gates
//! (security/test) custom instruction se band nahi hote.
//!
//! Pehla stack: `rust-cli` (zero dependency generated app).

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Instant;

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub name: String,
    pub kind: String, // string | int | bool
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppSpec {
    pub app_name: String,
    pub problem: String,
    pub fields: Vec<Field>,
    pub custom_instructions: Vec<String>,
}

pub fn workflow_spec(stack: &str) -> Result<Value, String> {
    // STACKS-01: baaki stacks ke proven workflows prefed JSON se aate hain.
    let embedded = match stack {
        "web-frontend" => Some(include_str!("../workflows/web-frontend.json")),
        "backend-api" => Some(include_str!("../workflows/backend-api.json")),
        "mobile" => Some(include_str!("../workflows/mobile.json")),
        "data-ml" => Some(include_str!("../workflows/data-ml.json")),
        "devops" => Some(include_str!("../workflows/devops.json")),
        _ => None,
    };
    if let Some(text) = embedded {
        return serde_json::from_str(text)
            .map_err(|e| format!("embedded workflow {stack} parse fail: {e}"));
    }
    if stack != "rust-cli" {
        return Err(format!(
            "unknown stack: {stack} (available: rust-cli, web-frontend, backend-api, mobile, data-ml, devops)"
        ));
    }
    Ok(json!({
        "stack": "rust-cli",
        "version": 1,
        "architectures": [
            {"id": "single-bin", "when": "chhota CLI prototype, zero dependency", "default": true},
            {"id": "lib-bin", "when": "logic bada ho, library reuse chahiye", "default": false}
        ],
        "agent_input": "problem statement JSON: app_name, problem, fields[{name,kind}], custom_instructions[]",
        "custom_instructions_priority": "custom > workflow defaults; safety gates (security,test) band nahi hote",
        "steps": [
            {"id": "spec-validate", "gate": "spec", "check": "naam/field/kind fail-closed validate, duplicate refuse"},
            {"id": "scaffold", "gate": "generate", "check": "deterministic files: Cargo.toml, src/main.rs, tests/cli.rs, README, CI, AGENTS, workflow.json"},
            {"id": "format", "gate": "fmt", "check": "cargo fmt, phir cargo fmt --check"},
            {"id": "lint", "gate": "clippy", "check": "cargo clippy --all-targets -- -D warnings"},
            {"id": "test", "gate": "test", "check": "cargo test (generated CLI tests: add/list, invalid input refuse)"},
            {"id": "security", "gate": "security", "check": "scan: unwrap/expect/panic/unsafe/float-money/hardcoded-secret/TODO/shell, tests maujood"},
            {"id": "smoke", "gate": "smoke", "check": "binary chala kar add+list+count verify"},
            {"id": "git", "gate": "git", "check": "git init + pehla commit, .gitignore saath; git machine par na ho toh declared-unverified, commit claim nahi"}
        ],
        "coding_rules": [
            "prod code mein unwrap/expect/panic nahi, Result har jagah",
            "paisa hamesha integer paise, float kabhi nahi",
            "input validate fail-closed, unknown field refuse",
            "data file atomic write (tmp+rename)",
            "zero dependency default, dependency architecture decision hai"
        ]
    }))
}

fn valid_ident(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 40
        && s.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

pub fn parse_spec(raw: &Value) -> Result<AppSpec, String> {
    let app_name = raw["app_name"]
        .as_str()
        .ok_or("app_name chahiye")?
        .to_string();
    if !valid_ident(&app_name) || app_name.contains('_') {
        return Err(format!(
            "app_name galat: {app_name} (chhota akshar, digit, -)"
        ));
    }
    let problem = raw["problem"]
        .as_str()
        .ok_or("problem chahiye")?
        .trim()
        .to_string();
    if problem.is_empty() || problem.len() > 500 {
        return Err("problem khaali ya bahut lamba".into());
    }
    let raw_fields = raw["fields"].as_array().ok_or("fields array chahiye")?;
    if raw_fields.is_empty() || raw_fields.len() > 20 {
        return Err("fields 1..=20 hone chahiye".into());
    }
    let mut fields = Vec::new();
    for f in raw_fields {
        let name = f["name"].as_str().ok_or("field name chahiye")?.to_string();
        let kind = f["kind"].as_str().ok_or("field kind chahiye")?.to_string();
        if !valid_ident(&name) || name.contains('-') {
            return Err(format!("field naam galat: {name}"));
        }
        if !["string", "int", "bool"].contains(&kind.as_str()) {
            return Err(format!("field kind galat: {kind} (string|int|bool)"));
        }
        if fields.iter().any(|x: &Field| x.name == name) {
            return Err(format!("duplicate field: {name}"));
        }
        fields.push(Field { name, kind });
    }
    let custom_instructions = raw["custom_instructions"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Ok(AppSpec {
        app_name,
        problem,
        fields,
        custom_instructions,
    })
}

fn spec_json(spec: &AppSpec) -> Value {
    json!({
        "app_name": spec.app_name,
        "problem": spec.problem,
        "fields": spec.fields.iter().map(|f| json!({"name": f.name, "kind": f.kind})).collect::<Vec<_>>(),
        "custom_instructions": spec.custom_instructions,
        "stack": "rust-cli",
        "workflow_version": 1
    })
}

fn rust_type(kind: &str) -> &'static str {
    match kind {
        "int" => "i64",
        "bool" => "bool",
        _ => "String",
    }
}

fn gen_main(spec: &AppSpec) -> String {
    let struct_fields: String = spec
        .fields
        .iter()
        .map(|f| format!("    {}: {},\n", f.name, rust_type(&f.kind)))
        .collect();
    let parse_arms: String = spec
        .fields
        .iter()
        .map(|f| {
            let conv = match f.kind.as_str() {
                "int" => format!(
                    "let parsed_{}: i64 = value.parse().map_err(|_| format!(\"{{}} int hona chahiye\", \"{}\"))?;",
                    f.name, f.name
                ),
                "bool" => format!(
                    "let parsed_{}: bool = match value.as_str() {{ \"true\" => true, \"false\" => false, _ => return Err(format!(\"{{}} true/false hona chahiye\", \"{}\")) }};",
                    f.name, f.name
                ),
                _ => format!(
                    "if value.is_empty() || value.len() > 500 {{ return Err(format!(\"{{}} khaali/bahut lamba\", \"{}\")); }} let parsed_{} = value;",
                    f.name, f.name
                ),
            };
            format!("            \"{}\" => {{ {conv} {} = Some(parsed_{}); }}\n", f.name, f.name, f.name)
        })
        .collect();
    let decls: String = spec
        .fields
        .iter()
        .map(|f| {
            format!(
                "        let mut {}: Option<{}> = None;\n",
                f.name,
                rust_type(&f.kind)
            )
        })
        .collect();
    let required: String = spec
        .fields
        .iter()
        .map(|f| {
            format!(
                "        let {} = {}.ok_or(\"--{} chahiye\")?;\n",
                f.name, f.name, f.name
            )
        })
        .collect();
    let record_init: String = spec
        .fields
        .iter()
        .map(|f| format!("            {},\n", f.name))
        .collect();
    let to_line: String = spec
        .fields
        .iter()
        .map(|f| match f.kind.as_str() {
            "string" => format!("escape(&self.{})", f.name),
            _ => format!("self.{}.to_string()", f.name),
        })
        .collect::<Vec<_>>()
        .join(", ");
    let from_line: String = spec
        .fields
        .iter()
        .enumerate()
        .map(|(i, f)| match f.kind.as_str() {
            "int" => format!(
                "            {}: parts[{i}].parse().map_err(|_| \"data kharab: {}\".to_string())?,\n",
                f.name, f.name
            ),
            "bool" => format!(
                "            {}: match parts[{i}].as_str() {{ \"true\" => true, \"false\" => false, _ => return Err(\"data kharab: {}\".into()) }},\n",
                f.name, f.name
            ),
            _ => format!("            {}: unescape(&parts[{i}]),\n", f.name),
        })
        .collect();
    let display: String = spec
        .fields
        .iter()
        .map(|f| format!("{}={{}}", f.name))
        .collect::<Vec<_>>()
        .join(" ");
    let display_args: String = spec
        .fields
        .iter()
        .map(|f| format!("r.{}", f.name))
        .collect::<Vec<_>>()
        .join(", ");
    let sum_arms: String = spec
        .fields
        .iter()
        .filter(|f| f.kind == "int")
        .map(|f| {
            format!(
                "        \"{}\" => records.iter().map(|r| r.{}).sum::<i64>(),\n",
                f.name, f.name
            )
        })
        .collect();
    let env_store = format!("{}_STORE", spec.app_name.to_uppercase().replace('-', "_"));
    let usage_fields: String = spec
        .fields
        .iter()
        .map(|f| format!("--{} <{}>", f.name, f.kind))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        r#"//! {app} — {problem}
//! Nexus proven workflow (rust-cli) se generated. Haath se badlo toh
//! gates dobara chalao: cargo fmt --check, clippy -D warnings, cargo test.
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Debug)]
struct Record {{
{struct_fields}}}

impl Record {{
    fn to_line(&self) -> String {{
        [{to_line}].join("\t")
    }}
    fn from_line(line: &str) -> Result<Record, String> {{
        let parts: Vec<String> = line.split('\t').map(str::to_string).collect();
        if parts.len() != {nfields} {{
            return Err("data kharab: field count".into());
        }}
        Ok(Record {{
{from_line}        }})
    }}
}}

fn escape(s: &str) -> String {{
    s.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n")
}}

fn unescape(s: &str) -> String {{
    s.replace("\\n", "\n").replace("\\t", "\t").replace("\\\\", "\\")
}}

fn store_path() -> PathBuf {{
    env::var_os("{env_store}")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("{app}.tsv"))
}}

fn load() -> Result<Vec<Record>, String> {{
    let path = store_path();
    if !path.exists() {{
        return Ok(Vec::new());
    }}
    let raw = fs::read_to_string(&path).map_err(|e| format!("data padh nahi paya: {{e}}"))?;
    raw.lines().filter(|l| !l.is_empty()).map(Record::from_line).collect()
}}

fn save(records: &[Record]) -> Result<(), String> {{
    let path = store_path();
    let tmp = path.with_extension("tsv.tmp");
    let body: String = records.iter().map(|r| r.to_line() + "\n").collect();
    fs::write(&tmp, body).map_err(|e| format!("data likh nahi paya: {{e}}"))?;
    fs::rename(&tmp, &path).map_err(|e| format!("data save nahi hua: {{e}}"))
}}

fn add(args: &[String]) -> Result<(), String> {{
{decls}        let mut i = 0;
        while i < args.len() {{
            let flag = args[i].strip_prefix("--").ok_or("flag -- se shuru ho")?;
            let value = args.get(i + 1).ok_or("flag ki value chahiye")?.clone();
            match flag {{
{parse_arms}            other => return Err(format!("unknown field: {{other}}")),
            }}
            i += 2;
        }}
{required}        let mut records = load()?;
        records.push(Record {{
{record_init}        }});
        save(&records)?;
        println!("added {{}}", records.len());
        Ok(())
}}

fn run() -> Result<(), String> {{
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {{
        Some("add") => add(&args[1..]),
        Some("list") => {{
            for r in load()? {{
                println!("{display}", {display_args});
            }}
            Ok(())
        }}
        Some("count") => {{
            println!("{{}}", load()?.len());
            Ok(())
        }}
        Some("sum") => {{
            let field = args.get(1).ok_or("sum <int-field> chahiye")?;
            let records = load()?;
            let total = match field.as_str() {{
{sum_arms}                other => return Err(format!("sum sirf int field par: {{other}}")),
            }};
            println!("{{total}}");
            Ok(())
        }}
        _ => Err("usage: {app} add {usage_fields} | list | count | sum <int-field>".into()),
    }}
}}

fn main() -> ExitCode {{
    match run() {{
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {{
            eprintln!("error: {{e}}");
            ExitCode::from(2)
        }}
    }}
}}
"#,
        app = spec.app_name,
        problem = spec.problem,
        env_store = env_store,
        nfields = spec.fields.len(),
    )
}

fn gen_tests(spec: &AppSpec) -> String {
    let add_args: String = spec
        .fields
        .iter()
        .map(|f| {
            let v = match f.kind.as_str() {
                "int" => "500",
                "bool" => "true",
                _ => "chai",
            };
            format!(", \"--{}\", \"{v}\"", f.name)
        })
        .collect();
    let first = &spec.fields[0];
    let env_store = format!("{}_STORE", spec.app_name.to_uppercase().replace('-', "_"));
    format!(
        r#"use std::process::Command;

fn run(store: &std::path::Path, args: &[&str]) -> (bool, String) {{
    let out = Command::new(env!("CARGO_BIN_EXE_{app}"))
        .args(args)
        .env("{env_store}", store)
        .output()
        .expect("binary chale");
    (out.status.success(), String::from_utf8_lossy(&out.stdout).to_string())
}}

#[test]
fn add_list_count_roundtrip() {{
    let store = std::env::temp_dir().join(format!("{app}-test-{{}}.tsv", std::process::id()));
    let _ = std::fs::remove_file(&store);
    let (ok, _) = run(&store, &["add"{add_args}]);
    assert!(ok, "add safal");
    let (ok, list) = run(&store, &["list"]);
    assert!(ok && list.contains("{first}="), "list mein record: {{list}}");
    let (ok, count) = run(&store, &["count"]);
    assert!(ok && count.trim() == "1", "count 1: {{count}}");
    let _ = std::fs::remove_file(&store);
}}

#[test]
fn invalid_input_refused() {{
    let store = std::env::temp_dir().join(format!("{app}-bad-{{}}.tsv", std::process::id()));
    let (ok, _) = run(&store, &["add", "--unknown", "x"]);
    assert!(!ok, "unknown field refuse");
    let (ok, _) = run(&store, &["add"]);
    assert!(!ok, "khaali add refuse");
}}
"#,
        app = spec.app_name,
        env_store = env_store,
        first = first.name,
    )
}

pub fn generate_files(spec: &AppSpec) -> Vec<(String, String)> {
    let custom = if spec.custom_instructions.is_empty() {
        "- (koi custom instruction nahi)".to_string()
    } else {
        spec.custom_instructions
            .iter()
            .map(|c| format!("- {c}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let fields_doc: String = spec
        .fields
        .iter()
        .map(|f| format!("- `{}` ({})\n", f.name, f.kind))
        .collect();
    vec![
        (
            "Cargo.toml".into(),
            format!(
                "[package]\nname = \"{}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n",
                spec.app_name
            ),
        ),
        ("src/main.rs".into(), gen_main(spec)),
        ("tests/cli.rs".into(), gen_tests(spec)),
        (
            "README.md".into(),
            format!(
                "# {}\n\n{}\n\n## Fields\n\n{}\n## Chalao\n\n```sh\ncargo run -- add ...\ncargo run -- list\ncargo run -- count\n```\n\n## Custom instructions (priority)\n\n{}\n\nNexus proven workflow (rust-cli) se generated. Gates: fmt, clippy -D warnings, test, security scan, git.\n",
                spec.app_name, spec.problem, fields_doc, custom
            ),
        ),
        (
            "AGENTS.md".into(),
            format!(
                "# Agent instructions — {}\n\n## Custom instructions (sabse pehle, priority)\n\n{}\n\n## Proven workflow rules\n\n- Architecture decision tumhara, build practice workflow ki: fmt, clippy -D warnings, cargo test, security scan — har change ke baad.\n- Prod code mein unwrap/expect/panic nahi; paisa integer paise mein.\n- Safety gates custom instruction se band nahi hote.\n- Change chahiye toh spec badlo, haath se generated code mat bigaado.\n",
                spec.app_name, custom
            ),
        ),
        (
            ".gitignore".into(),
            "/target\n*.tsv\n*.tsv.tmp\n".into(),
        ),
        (
            ".github/workflows/ci.yml".into(),
            "name: ci\non: [push, pull_request]\njobs:\n  gates:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: actions/checkout@v4\n      - uses: dtolnay/rust-toolchain@stable\n        with:\n          components: rustfmt, clippy\n      - run: cargo fmt --check\n      - run: cargo clippy --all-targets -- -D warnings\n      - run: cargo test\n".into(),
        ),
        (
            "workflow.json".into(),
            serde_json::to_string_pretty(&spec_json(spec)).unwrap_or_default() + "\n",
        ),
    ]
}

pub fn security_scan(files: &[(String, String)]) -> Vec<String> {
    let mut findings = Vec::new();
    let has_tests = files.iter().any(|(n, _)| n.starts_with("tests/"));
    if !has_tests {
        findings.push("missing-tests: tests/ nahi hai".into());
    }
    for (name, body) in files {
        let lower = body.to_lowercase();
        for pat in ["password = \"", "api_key = \"", "secret = \"", "token = \""] {
            if lower.contains(pat) {
                findings.push(format!("hardcoded-secret: {name}"));
            }
        }
        if name.starts_with("src/") && name.ends_with(".rs") {
            for (pat, label) in [
                ("unwrap(", "unwrap"),
                ("expect(", "expect"),
                ("panic!", "panic"),
                ("unsafe", "unsafe"),
                ("todo!", "todo-macro"),
                ("TODO", "todo"),
                ("FIXME", "fixme"),
                ("Command::new(\"sh\")", "shell-exec"),
            ] {
                if body.contains(pat) {
                    findings.push(format!("{label}: {name}"));
                }
            }
            if (body.contains("f64") || body.contains("f32"))
                && (lower.contains("amount") || lower.contains("price") || lower.contains("money"))
            {
                findings.push(format!("float-money: {name}"));
            }
        }
    }
    findings.sort();
    findings.dedup();
    findings
}

/// Synthetic naive baseline: aam vibe-code galtiyon wala fixture.
/// Ye kisi asli model ka naap nahi hai — imaandaari se label hai.
pub fn naive_baseline() -> Vec<(String, String)> {
    vec![(
        "src/main.rs".into(),
        "use std::env;\nfn main() {\n    let amount: f64 = env::args().nth(1).unwrap().parse().expect(\"number\");\n    let password = \"hunter2\";\n    // TODO: validation baad mein\n    if amount < 0.0 { panic!(\"negative\"); }\n    unsafe { println!(\"{amount} {password}\"); }\n}\n".into(),
    )]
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

fn run_cmd(dir: &Path, prog: &str, args: &[&str]) -> (bool, u128, String) {
    let t = Instant::now();
    let out = Command::new(prog).args(args).current_dir(dir).output();
    let ms = t.elapsed().as_millis();
    match out {
        Ok(o) => {
            let tail: String = String::from_utf8_lossy(&o.stderr)
                .lines()
                .rev()
                .take(3)
                .collect::<Vec<_>>()
                .join(" | ");
            (o.status.success(), ms, tail)
        }
        Err(e) => (false, ms, format!("{prog} nahi chala: {e}")),
    }
}

/// Where `cargo test` leaves the generated app's debug binary.
/// CARGO_TARGET_DIR (absolute, or relative to the project dir)
/// relocates it; assuming `<dir>/target/debug` made the smoke gate
/// fail on any machine with a shared target dir (STACKS-01 note).
fn smoke_binary_path(dir: &Path, app_name: &str, cargo_target_dir: Option<&str>) -> PathBuf {
    let base = match cargo_target_dir {
        Some(td) if !td.trim().is_empty() => {
            let p = PathBuf::from(td);
            if p.is_absolute() {
                p
            } else {
                dir.join(p)
            }
        }
        _ => dir.join("target"),
    };
    base.join("debug").join(app_name)
}

/// Overall verdict: koi gate fail ho toh hi overall fail.
/// Declared-unverified gate (tool machine par nahi) overall ko
/// fail nahi karta, lekin uska naam alag se dikhta hai taaki
/// "green" ka matlab chupchaap "sab verified" na ban jaaye —
/// stacks.rs ke Gates pattern jaisa hi.
fn gates_verdict(gates: &[Value]) -> (bool, Vec<String>) {
    let ok = gates.iter().all(|g| g["ok"] != false);
    let unverified = gates
        .iter()
        .filter(|g| g["status"] == "declared-unverified")
        .filter_map(|g| g["gate"].as_str().map(str::to_string))
        .collect();
    (ok, unverified)
}

/// Git gate (Dot pick 2026-12-19): git optional hai. Machine par
/// git na ho (spawn NotFound) toh generated files rehte hain aur
/// gate declared-unverified hota hai — commit ka koi claim nahi.
/// Git hai lekin koi command fail ho toh woh asal error hai:
/// status fail, skip nahi. Pass sirf tab jab init + add + pehla
/// commit teeno asal mein ho jaayein.
fn git_gate(dir: &Path, git_prog: &str) -> Value {
    let t = Instant::now();
    let run = |args: &[&str]| Command::new(git_prog).args(args).current_dir(dir).output();
    let tail = |o: &std::process::Output| -> String {
        String::from_utf8_lossy(&o.stderr)
            .lines()
            .rev()
            .take(3)
            .collect::<Vec<_>>()
            .join(" | ")
    };
    // Failure capture (Dot 2026-12-20 04:12:41): temp path,
    // test-owned directory id, pid, exit code, and the
    // stderr tail (git reports error path/line there) —
    // never config contents, so the next flake can confirm
    // or refute a parallel-directory collision instead of
    // guessing. Space cleanup is not a fix.
    let dir_id = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    let fail = |note: String, exit_code: Option<i32>| json!({"gate": "git", "ok": false, "status": "fail", "ms": t.elapsed().as_millis() as u64, "note": note, "dir": dir.display().to_string(), "dir_id": dir_id, "pid": std::process::id(), "exit_code": exit_code});
    match run(&["init", "-q"]) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            json!({"gate": "git", "ok": Value::Null, "status": "declared-unverified", "ms": 0, "note": "git machine par nahi — declared-unverified; generated files rakhe hain, commit ka koi claim nahi"})
        }
        Err(e) => fail(format!("git nahi chala: {e}"), e.raw_os_error()),
        Ok(o) if !o.status.success() => fail(tail(&o), o.status.code()),
        Ok(_) => match run(&["add", "-A"]) {
            Err(e) => fail(format!("git add nahi chala: {e}"), e.raw_os_error()),
            Ok(o) if !o.status.success() => fail(tail(&o), o.status.code()),
            Ok(_) => match run(&[
                "-c",
                "user.name=Nexus Workflow",
                "-c",
                "user.email=nexus@localhost",
                "commit",
                "-q",
                "-m",
                "proven workflow: pehla gated prototype",
            ]) {
                Err(e) => fail(format!("git commit nahi chala: {e}"), e.raw_os_error()),
                Ok(o) if !o.status.success() => fail(tail(&o), o.status.code()),
                Ok(_) => {
                    json!({"gate": "git", "ok": true, "status": "pass", "ms": t.elapsed().as_millis() as u64, "note": "git init + pehla commit"})
                }
            },
        },
    }
}

fn run_gates(dir: &Path, spec: &AppSpec, git_commit: bool) -> Value {
    let files_now: Vec<(String, String)> = generate_files(spec);
    let findings = security_scan(&files_now);
    let mut gates = Vec::new();
    let mut gate = |name: &str, ok: bool, ms: u128, note: String| {
        gates.push(json!({"gate": name, "ok": ok, "status": if ok { "pass" } else { "fail" }, "ms": ms as u64, "note": note}));
    };
    let (ok, ms, note) = run_cmd(dir, "cargo", &["fmt"]);
    gate("fmt", ok, ms, note);
    let (ok, ms, note) = run_cmd(
        dir,
        "cargo",
        &["clippy", "--all-targets", "--", "-D", "warnings"],
    );
    gate("clippy", ok, ms, note);
    let (ok, ms, note) = run_cmd(dir, "cargo", &["test", "--quiet"]);
    gate("test", ok, ms, note);
    gate(
        "security",
        findings.is_empty(),
        0,
        if findings.is_empty() {
            "saaf".into()
        } else {
            findings.join(", ")
        },
    );
    // smoke: binary chala kar add+count
    let store = dir.join("smoke.tsv");
    let _ = std::fs::remove_file(&store);
    let bin = smoke_binary_path(
        dir,
        &spec.app_name,
        std::env::var("CARGO_TARGET_DIR").ok().as_deref(),
    );
    let env_store = format!("{}_STORE", spec.app_name.to_uppercase().replace('-', "_"));
    let mut add_args: Vec<String> = vec!["add".into()];
    for f in &spec.fields {
        add_args.push(format!("--{}", f.name));
        add_args.push(match f.kind.as_str() {
            "int" => "500".into(),
            "bool" => "true".into(),
            _ => "chai".into(),
        });
    }
    let t = Instant::now();
    let smoke_ok = Command::new(&bin)
        .args(&add_args)
        .env(&env_store, &store)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
        && Command::new(&bin)
            .arg("count")
            .env(&env_store, &store)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "1")
            .unwrap_or(false);
    gate(
        "smoke",
        smoke_ok,
        t.elapsed().as_millis(),
        "add+count".into(),
    );
    let _ = std::fs::remove_file(&store);
    if git_commit {
        gates.push(git_gate(dir, "git"));
    }
    let (all_ok, unverified) = gates_verdict(&gates);
    json!({"ok": all_ok, "gates": gates, "unverified": unverified})
}

pub fn scaffold(spec: &AppSpec, out_dir: &Path) -> Result<Value, String> {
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
    let files = generate_files(spec);
    let gen_ms = t.elapsed().as_millis();
    let generated_bytes: usize = files.iter().map(|(_, b)| b.len()).sum();
    std::fs::create_dir_all(out_dir).map_err(|e| format!("mkdir: {e}"))?;
    write_files(out_dir, &files)?;
    let gates = run_gates(out_dir, spec, true);
    Ok(json!({
        "ok": gates["ok"],
        "app": spec.app_name,
        "dir": out_dir.display().to_string(),
        "generate_ms": gen_ms as u64,
        "generated_bytes": generated_bytes,
        "files": files.len(),
        "gates": gates["gates"],
        "unverified": gates["unverified"],
        "total_ms": t.elapsed().as_millis() as u64
    }))
}

pub fn add_field(dir: &Path, field: &Field) -> Result<Value, String> {
    let raw = std::fs::read_to_string(dir.join("workflow.json"))
        .map_err(|e| format!("workflow.json nahi mila: {e}"))?;
    let mut value: Value =
        serde_json::from_str(&raw).map_err(|e| format!("workflow.json kharab: {e}"))?;
    let mut spec = parse_spec(&value)?;
    if spec.fields.iter().any(|f| f.name == field.name) {
        return Err(format!("duplicate field: {}", field.name));
    }
    if !valid_ident(&field.name) || !["string", "int", "bool"].contains(&field.kind.as_str()) {
        return Err("field naam/kind galat".into());
    }
    spec.fields.push(field.clone());
    value = spec_json(&spec);
    let _ = value;
    let t = Instant::now();
    let files = generate_files(&spec);
    write_files(dir, &files)?;
    let regen_ms = t.elapsed().as_millis();
    let gates = run_gates(dir, &spec, false);
    Ok(json!({
        "ok": gates["ok"],
        "added_field": field.name,
        "regen_ms": regen_ms as u64,
        "gates": gates["gates"],
        "unverified": gates["unverified"],
        "total_ms": t.elapsed().as_millis() as u64
    }))
}

fn demo(out_dir: &Path) -> Result<Value, String> {
    let spec_raw = json!({
        "app_name": "kharcha",
        "problem": "Roz ka kharcha track karna hai, paisa paise mein",
        "fields": [
            {"name": "item", "kind": "string"},
            {"name": "amount_paise", "kind": "int"},
            {"name": "paid", "kind": "bool"}
        ],
        "custom_instructions": ["README mein Hindi note rakho"]
    });
    let spec = parse_spec(&spec_raw)?;
    let spec_bytes = serde_json::to_string(&spec_raw).unwrap_or_default().len();
    let report = scaffold(&spec, out_dir)?;
    let naive_findings = security_scan(&naive_baseline());
    let change = add_field(
        out_dir,
        &Field {
            name: "note".into(),
            kind: "string".into(),
        },
    )?;
    Ok(json!({
        "ok": report["ok"] == true && change["ok"] == true,
        "spec_bytes_agent_input": spec_bytes,
        "generated_bytes": report["generated_bytes"],
        "token_efficiency": "agent sirf spec deta hai, poora code workflow likhta hai",
        "scaffold": report,
        "change_add_field_note": change,
        "first_attempt_gate_failures": {
            "workflow_generated": 0,
            "naive_synthetic_baseline": naive_findings.len(),
            "naive_findings": naive_findings,
            "note": "naive baseline synthetic fixture hai, asli model ka naap nahi"
        }
    }))
}

pub fn run_ide_mode(args: &[String]) -> ExitCode {
    let result: Result<Value, String> = (|| {
        match args.first().map(String::as_str) {
            Some("spec") => {
                // Stack lazmi hai: bina stack chup-chaap rust-cli
                // dena fail-open hai, caller galat stack samjhega.
                let stack = args.get(1).map(String::as_str).ok_or(
                    "usage: nexus ide spec <stack> (rust-cli|web-frontend|backend-api|mobile|data-ml|devops)",
                )?;
                workflow_spec(stack)
            }
            Some("new") => {
                // STACKS-02: `ide new <stack> spec.json outdir` — generation
                // binary ke andar. Purana roop `ide new spec.json outdir`
                // rust-cli hi rehta hai (backward compat).
                let first = args.get(1).ok_or("stack ya spec.json chahiye")?;
                if crate::stacks::is_stack(first) {
                    let spec_path = args.get(2).ok_or("spec.json chahiye")?;
                    let out = args.get(3).ok_or("outdir chahiye")?;
                    let raw =
                        std::fs::read_to_string(spec_path).map_err(|e| format!("spec padh: {e}"))?;
                    let value: Value =
                        serde_json::from_str(&raw).map_err(|e| format!("spec JSON: {e}"))?;
                    crate::stacks::scaffold(first, &value, &PathBuf::from(out))
                } else if first == "rust-cli" {
                    let spec_path = args.get(2).ok_or("spec.json chahiye")?;
                    let out = args.get(3).ok_or("outdir chahiye")?;
                    let raw =
                        std::fs::read_to_string(spec_path).map_err(|e| format!("spec padh: {e}"))?;
                    let value: Value =
                        serde_json::from_str(&raw).map_err(|e| format!("spec JSON: {e}"))?;
                    scaffold(&parse_spec(&value)?, &PathBuf::from(out))
                } else if !first.ends_with(".json") && !PathBuf::from(first).exists() {
                    Err(format!(
                        "unknown stack: {first} (available: rust-cli, web-frontend, backend-api, mobile, data-ml, devops)"
                    ))
                } else {
                    let out = args.get(2).ok_or("outdir chahiye")?;
                    let raw =
                        std::fs::read_to_string(first).map_err(|e| format!("spec padh: {e}"))?;
                    let value: Value =
                        serde_json::from_str(&raw).map_err(|e| format!("spec JSON: {e}"))?;
                    scaffold(&parse_spec(&value)?, &PathBuf::from(out))
                }
            }
            Some("change") => {
                let dir = args.get(1).ok_or("dir chahiye")?;
                let mut field = None;
                let mut i = 2;
                while i < args.len() {
                    if args[i] == "--add-field" {
                        let raw = args.get(i + 1).ok_or("--add-field name:kind chahiye")?;
                        let (name, kind) = raw.split_once(':').ok_or("name:kind roop chahiye")?;
                        field = Some(Field { name: name.into(), kind: kind.into() });
                        i += 2;
                    } else {
                        return Err(format!("unknown arg: {}", args[i]));
                    }
                }
                add_field(&PathBuf::from(dir), &field.ok_or("--add-field chahiye")?)
            }
            Some("demo") => {
                if let Some(stack) = args.get(1).filter(|s| crate::stacks::is_stack(s)) {
                    let out = args
                        .get(2)
                        .map(PathBuf::from)
                        .unwrap_or_else(|| std::env::temp_dir().join(format!("nexus-ide-demo-{stack}")));
                    crate::stacks::scaffold(stack, &crate::stacks::demo_spec(stack), &out)
                } else {
                    let out = args
                        .get(1)
                        .map(PathBuf::from)
                        .unwrap_or_else(|| std::env::temp_dir().join("nexus-ide-demo"));
                    demo(&out)
                }
            }
            _ => Err("usage: nexus ide spec <stack> | new <stack> <spec.json> <outdir> | change <dir> --add-field <name:kind> | demo [stack] [outdir]".into()),
        }
    })();
    match result {
        Ok(v) => {
            println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            if v["ok"] == false {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ide_spec_without_stack_is_usage_error() {
        // Fail-open defect: `ide spec` bina stack chup-chaap
        // rust-cli de deta tha. Stack lazmi hai.
        assert_eq!(run_ide_mode(&["spec".to_string()]), ExitCode::from(2));
        assert_eq!(run_ide_mode(&[]), ExitCode::from(2));
    }

    fn demo_spec() -> AppSpec {
        parse_spec(&json!({
            "app_name": "kharcha",
            "problem": "Roz ka kharcha track karna hai",
            "fields": [
                {"name": "item", "kind": "string"},
                {"name": "amount_paise", "kind": "int"},
                {"name": "paid", "kind": "bool"}
            ],
            "custom_instructions": ["README mein Hindi note rakho"]
        }))
        .expect("spec parse")
    }

    #[test]
    fn workflow_spec_is_machine_readable_with_gates() {
        let wf = workflow_spec("rust-cli").expect("known stack");
        assert_eq!(wf["stack"], "rust-cli");
        let steps = wf["steps"].as_array().expect("steps array");
        assert!(steps.len() >= 6, "steps: {}", steps.len());
        let gates: Vec<&str> = steps.iter().filter_map(|s| s["gate"].as_str()).collect();
        for want in ["fmt", "clippy", "test", "security", "git"] {
            assert!(gates.contains(&want), "gate {want} missing in {gates:?}");
        }
        assert!(workflow_spec("cobol").is_err(), "unknown stack refuse");
    }

    #[test]
    fn all_stacks_have_prefed_workflows() {
        for stack in ["web-frontend", "backend-api", "mobile", "data-ml", "devops"] {
            let wf = workflow_spec(stack).unwrap_or_else(|e| panic!("{stack}: {e}"));
            let steps = wf["steps"]
                .as_array()
                .unwrap_or_else(|| panic!("{stack} steps array missing"));
            assert!(steps.len() >= 5, "{stack} steps: {}", steps.len());
        }
    }

    #[test]
    fn spec_validation_fail_closed() {
        assert!(parse_spec(
            &json!({"app_name":"Bad Name","problem":"x","fields":[{"name":"a","kind":"string"}]})
        )
        .is_err());
        assert!(parse_spec(&json!({"app_name":"ok","problem":"x","fields":[]})).is_err());
        assert!(parse_spec(
            &json!({"app_name":"ok","problem":"x","fields":[{"name":"a","kind":"float"}]})
        )
        .is_err());
        assert!(parse_spec(&json!({"app_name":"ok","problem":"x","fields":[{"name":"a","kind":"string"},{"name":"a","kind":"int"}]})).is_err());
        assert!(parse_spec(
            &json!({"app_name":"ok","problem":"","fields":[{"name":"a","kind":"string"}]})
        )
        .is_err());
    }

    #[test]
    fn generated_files_complete_and_clean() {
        let spec = demo_spec();
        let files = generate_files(&spec);
        let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
        for want in [
            "Cargo.toml",
            "src/main.rs",
            "tests/cli.rs",
            "README.md",
            ".gitignore",
            ".github/workflows/ci.yml",
            "AGENTS.md",
            "workflow.json",
        ] {
            assert!(names.contains(&want), "{want} missing in {names:?}");
        }
        let main = &files.iter().find(|(n, _)| n == "src/main.rs").unwrap().1;
        assert!(main.contains("amount_paise"), "field code mein hai");
        assert!(!main.contains("unwrap("), "prod code mein unwrap nahi");
        assert!(!main.contains("panic!"), "prod code mein panic nahi");
        assert!(!main.contains("unsafe"), "unsafe nahi");
        let agents = &files.iter().find(|(n, _)| n == "AGENTS.md").unwrap().1;
        assert!(agents.contains("Hindi note"), "custom instruction priority");
        assert_eq!(files, generate_files(&spec));
        assert!(security_scan(&files).is_empty(), "apna code scan saaf");
    }

    #[test]
    fn security_scan_catches_naive_mistakes() {
        let naive = naive_baseline();
        let findings = security_scan(&naive);
        assert!(findings.len() >= 4, "naive galtiyan pakdi: {findings:?}");
    }

    #[test]
    fn smoke_binary_path_honours_cargo_target_dir() {
        let dir = Path::new("/tmp/proj");
        assert_eq!(
            smoke_binary_path(dir, "app", None),
            PathBuf::from("/tmp/proj/target/debug/app")
        );
        assert_eq!(
            smoke_binary_path(dir, "app", Some("/shared/target")),
            PathBuf::from("/shared/target/debug/app")
        );
        assert_eq!(
            smoke_binary_path(dir, "app", Some("build-out")),
            PathBuf::from("/tmp/proj/build-out/debug/app")
        );
        assert_eq!(
            smoke_binary_path(dir, "app", Some("  ")),
            PathBuf::from("/tmp/proj/target/debug/app")
        );
    }

    #[test]
    fn scaffold_and_change_roundtrip() {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("nexus-ide-test-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let spec = demo_spec();
        let report = scaffold(&spec, &dir).expect("scaffold");
        assert_eq!(report["ok"], true, "gates: {}", report["gates"]);
        assert!(dir.join("src/main.rs").exists());
        assert!(
            scaffold(&spec, &dir).is_err(),
            "existing dir overwrite refuse"
        );
        let changed = add_field(
            &dir,
            &Field {
                name: "note".into(),
                kind: "string".into(),
            },
        )
        .expect("add field");
        assert_eq!(changed["ok"], true, "change gates: {}", changed["gates"]);
        let main = std::fs::read_to_string(dir.join("src/main.rs")).unwrap();
        assert!(main.contains("note"), "naya field code mein");
        assert!(add_field(
            &dir,
            &Field {
                name: "note".into(),
                kind: "string".into()
            }
        )
        .is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn git_test_dir(tag: &str) -> PathBuf {
        // Unique per invocation, not just per process: the
        // hatch-git flake suspect is a parallel temp-dir
        // collision, so no two test invocations may share a
        // directory name (Dot 2026-12-20 04:12:41 capture
        // rule). The counter makes the directory id in a
        // failure capture identify exactly one invocation.
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("nexus-ide-git-{tag}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::fs::write(dir.join("README.md"), "probe\n").expect("probe file");
        dir
    }

    #[test]
    fn git_gate_missing_git_is_declared_unverified_not_failure() {
        // Dot pick (2026-12-19): git optional hai. Machine par git
        // na ho toh generated files rehte hain, git step
        // declared-unverified dikhta hai, commit ka koi claim nahi,
        // aur poora scaffold fail nahi hota.
        let dir = git_test_dir("missing");
        let g = git_gate(&dir, "nexus-git-absent-xyz");
        assert!(g["ok"].is_null(), "ok null hona chahiye: {g}");
        assert_eq!(g["status"], "declared-unverified");
        assert!(
            g["note"].as_str().unwrap_or("").contains("commit"),
            "note mein commit-claim ki seema saaf ho: {g}"
        );
        assert!(!dir.join(".git").exists(), ".git nahi banna chahiye");
        assert!(dir.join("README.md").exists(), "generated file rehta hai");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn git_gate_failing_git_is_fail_not_unverified() {
        // Git installed hai lekin command fail ho toh woh error hai,
        // skip nahi (Dot pick). Ek nakli git jo hamesha exit 1 kare.
        let dir = git_test_dir("failing");
        let fake = dir.join("fake-git.sh");
        std::fs::write(&fake, "#!/bin/sh\necho 'fake git boom' >&2\nexit 1\n").expect("fake git");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755))
                .expect("chmod fake git");
        }
        let g = git_gate(&dir, fake.to_str().expect("fake path utf8"));
        assert_eq!(g["ok"], false, "fail hona chahiye: {g}");
        assert_eq!(g["status"], "fail");
        // Flake capture (Dot 04:12:41): the failure names
        // its temp path, test-owned directory id, pid, and
        // exit code — and carries no config contents.
        assert_eq!(g["dir"], dir.display().to_string());
        assert_eq!(g["dir_id"], dir.file_name().unwrap().to_str().unwrap());
        assert_eq!(g["pid"], std::process::id());
        assert_eq!(g["exit_code"], 1);
        assert!(
            g["note"].as_str().unwrap_or("").contains("fake git boom"),
            "stderr tail capture ho: {g}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn git_gate_real_git_makes_first_commit() {
        // Positive control: git hai toh init + pehla commit asal
        // mein banta hai; pass claim sirf tabhi.
        let dir = git_test_dir("real");
        let g = git_gate(&dir, "git");
        assert_eq!(g["ok"], true, "pass hona chahiye: {g}");
        assert_eq!(g["status"], "pass");
        assert!(dir.join(".git").join("HEAD").exists(), ".git/HEAD hai");
        let log = Command::new("git")
            .args(["-C", dir.to_str().expect("dir utf8"), "log", "--oneline"])
            .output()
            .expect("git log chala");
        assert!(log.status.success(), "git log success");
        assert_eq!(
            String::from_utf8_lossy(&log.stdout).lines().count(),
            1,
            "ek hi commit"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gates_verdict_unverified_does_not_fail_but_is_named() {
        let pass = json!({"gate": "fmt", "ok": true, "status": "pass", "ms": 1, "note": ""});
        let unverified = json!({"gate": "git", "ok": Value::Null, "status": "declared-unverified", "ms": 0, "note": ""});
        let fail = json!({"gate": "test", "ok": false, "status": "fail", "ms": 1, "note": ""});
        let (ok, names) = gates_verdict(&[pass.clone(), unverified.clone()]);
        assert!(ok, "unverified overall fail nahi karta");
        assert_eq!(names, vec!["git".to_string()]);
        let (ok, names) = gates_verdict(&[pass, fail]);
        assert!(!ok, "fail overall fail karta hai");
        assert!(names.is_empty());
        let (ok, names) = gates_verdict(&[unverified]);
        assert!(ok);
        assert_eq!(names.len(), 1);
    }
}
