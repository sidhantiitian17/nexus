//! `nexus app` from outside: the real program, its page server and its agent
//! tools. The test plays both sides, the person over HTTP and the AI over
//! MCP. `claude` on the PATH is a stand-in that only reports its tool list.
//! Every name and number is made up.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

const NEXUS: &str = env!("CARGO_BIN_EXE_nexus");
const GSTIN: &str = "29QWERT6789Y1Z5";
const PAN: &str = "ZXCVB4321N";
const ACCOUNT: &str = "918273645546372";
const COMPANY: &str = "Kaveri Demo Udyog";
const OLD_PAN: &str = "MNBVC8765X";

struct App {
    child: Child,
    port: u16,
    key: String,
    first: String,
    home: tempfile::TempDir,
}

impl App {
    /// `tools`: what the stand-in agent says it can use.
    fn start(tools: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(home.path().join("Documents")).unwrap();
        std::fs::create_dir_all(home.path().join(".ssh")).unwrap();
        let fake = bin.join("claude");
        std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\necho $$ >> \"$HOME/pids\"\n\
                 echo '{{\"type\":\"system\",\"subtype\":\"init\",\"tools\":{tools}}}'\nexec sleep 120\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut child = Command::new(NEXUS)
            .args(["app", "--no-open", "--port", "0"])
            .env("HOME", home.path())
            .env("NEXUS_HOME", home.path().join(".nexus"))
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let link = lines
            .map_while(Result::ok)
            .find(|l| l.starts_with("http://"))
            .expect("a link");
        let (address, first) = link.split_once("/#").unwrap();
        let port = address.rsplit_once(':').unwrap().1.parse().unwrap();
        let mut app = App {
            child,
            port,
            key: String::new(),
            first: first.into(),
            home,
        };
        let first = app.first.clone();
        let (status, body) = app.http("POST", "/api/enter", &[("x-nexus-key", &first)], b"");
        assert_eq!(status, 200);
        app.key = parse(&body)["key"].as_str().unwrap().into();
        app
    }

    fn http(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> (u16, Vec<u8>) {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        let mut head = format!(
            "{method} {path} HTTP/1.1\r\nContent-Length: {}\r\n",
            body.len()
        );
        if !headers.iter().any(|h| h.0 == "Host") {
            head += &format!("Host: 127.0.0.1:{}\r\n", self.port);
        }
        for (k, v) in headers {
            head += &format!("{k}: {v}\r\n");
        }
        s.write_all(format!("{head}\r\n").as_bytes()).unwrap();
        s.write_all(body).unwrap();
        let mut all = Vec::new();
        s.read_to_end(&mut all).unwrap();
        let at = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let status = String::from_utf8_lossy(&all[9..12]).parse().unwrap();
        (status, all[at + 4..].to_vec())
    }

    /// As the person's page.
    fn page(&self, method: &str, path: &str, body: &Value) -> (u16, Value) {
        let body = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        let (s, b) = self.http(method, path, &[("x-nexus-key", &self.key)], body.as_bytes());
        (s, parse(&b))
    }

    fn upload(&self, name: &str, bytes: &[u8]) -> String {
        let name = name.replace(' ', "%20");
        let key = [("x-nexus-key", self.key.as_str())];
        let (s, b) = self.http("POST", &format!("/api/files?name={name}"), &key, bytes);
        assert_eq!(s, 200, "{}", String::from_utf8_lossy(&b));
        parse(&b)["file"].as_str().unwrap().into()
    }

    fn job(&self, task: &str, files: &[String], plan_first: bool) -> String {
        let v =
            json!({"task": task, "files": files, "agent": "Claude Code", "planFirst": plan_first});
        let (s, b) = self.page("POST", "/api/jobs", &v);
        assert_eq!(s, 200, "{b}");
        b["job"].as_str().unwrap().into()
    }

    fn see(&self, job: &str) -> Value {
        let (_, v) = self.page("GET", "/api/state?since=0", &Value::Null);
        let jobs = v["jobs"].as_array().unwrap();
        jobs.iter().find(|j| j["id"] == job).cloned().unwrap()
    }

    fn until(&self, job: &str, what: &str, ready: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let j = self.see(job);
            if ready(&j) {
                return j;
            }
            assert!(Instant::now() < end, "never: {what}; last: {j}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn dir(&self, job: &str) -> PathBuf {
        self.home.path().join(".nexus/app/jobs").join(job)
    }

    /// The agent of a job, with the tools that its own config gives it.
    fn agent(&self, job: &str) -> Agent {
        self.until(job, "agent reported its tools", |_| {
            std::fs::read_to_string(self.home.path().join("pids")).is_ok()
                && self.dir(job).join("mcp.json").exists()
        });
        let config = parse(&std::fs::read(self.dir(job).join("mcp.json")).unwrap());
        let server = &config["mcpServers"]["nexus"];
        let mut c = Command::new(server["command"].as_str().unwrap());
        c.args(
            server["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a.as_str().unwrap()),
        );
        for (k, v) in server["env"].as_object().unwrap() {
            c.env(k, v.as_str().unwrap());
        }
        let mut child = c
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut a = Agent {
            to: child.stdin.take().unwrap(),
            from: BufReader::new(child.stdout.take().unwrap()),
            child,
            n: 0,
            heard: String::new(),
        };
        a.rpc("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}));
        a
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Agent {
    child: Child,
    to: ChildStdin,
    from: BufReader<ChildStdout>,
    n: u64,
    /// Every byte that reached the AI.
    heard: String,
}

impl Agent {
    fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.n += 1;
        let m = json!({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params});
        writeln!(self.to, "{m}").unwrap();
        let mut line = String::new();
        self.from.read_line(&mut line).unwrap();
        self.heard += &line;
        parse(line.as_bytes())
    }
    fn call(&mut self, tool: &str, args: Value) -> Value {
        let r = self.rpc("tools/call", json!({"name": tool, "arguments": args}));
        parse(
            r["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or("null")
                .as_bytes(),
        )
    }
    fn ok(&mut self, tool: &str, args: Value) -> Value {
        let r = self.call(tool, args);
        assert_eq!(r["ok"], true, "{tool}: {r}");
        r
    }
    fn refused(&mut self, tool: &str, args: Value, code: &str) -> Value {
        let r = self.call(tool, args);
        assert_eq!(r["error"]["code"], code, "{tool}: {r}");
        r
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn parse(b: &[u8]) -> Value {
    serde_json::from_slice(b).unwrap_or_else(|_| panic!("not JSON: {}", String::from_utf8_lossy(b)))
}

/// A file from Nexus's own generator.
fn made(dir: &Path, kind: &str, spec: Value) -> Vec<u8> {
    let (i, o) = (dir.join("spec.json"), dir.join(format!("made.{kind}")));
    std::fs::write(&i, spec.to_string()).unwrap();
    let ok = Command::new(NEXUS)
        .args(["docgen", "gen", kind])
        .args([&i, &o])
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(ok.success());
    std::fs::read(o).unwrap()
}

fn has(bytes: &[u8], text: &str) -> bool {
    bytes.windows(text.len()).any(|w| w == text.as_bytes())
}

fn place(view: &Value, text: &str) -> String {
    view["places"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["text"].as_str().is_some_and(|t| t.contains(text)))
        .unwrap_or_else(|| panic!("no place with {text}: {view}"))["id"]
        .as_str()
        .unwrap()
        .into()
}

const ONLY_NEXUS: &str = r#"["mcp__nexus__app_look","mcp__nexus__app_run"]"#;

#[test]
fn a_tender_pack_is_filled_and_the_ai_never_sees_a_private_value() {
    let app = App::start(ONLY_NEXUS);
    let facts = json!([{"name": "Company", "value": COMPANY}, {"name": "GSTIN", "value": GSTIN},
                       {"name": "PAN", "value": PAN}, {"name": "Bank account", "value": ACCOUNT}]);
    assert_eq!(app.page("POST", "/api/facts", &facts).0, 200);
    let form = made(
        app.home.path(),
        "docx",
        json!({
        "title": "Form 3: Bidder details",
        "paragraphs": [
            {"text": "Name of bidder: ______________"},
            {"text": "GSTIN ________ and PAN ________"},
            {"text": "Annual turnover, Rs ________"},
            {"text": format!("Last year's bidder used PAN {OLD_PAN}.")},
            {"text": "Signature and seal: ______________"}]}),
    );
    let price = made(
        app.home.path(),
        "xlsx",
        json!({"sheetName": "Bid",
        "rows": [["Item", "Rate"], ["Cement bag", ""], ["Bank account", ""]]}),
    );
    let files = [
        app.upload("Form 3.docx", &form),
        app.upload("price.xlsx", &price),
    ];
    let task = format!("Dono tender form bhar do. Cement 410 rupaye. Mera PAN {PAN} hai.");
    let job = app.job(&task, &files, false);
    let mut ai = app.agent(&job);

    let look = ai.ok("app_look", json!({}));
    assert_eq!(
        look["savedDetails"],
        json!(["Company", "GSTIN", "PAN", "Bank account"])
    );
    assert!(look["job"]
        .as_str()
        .unwrap()
        .contains("Mera PAN {{PAN}} hai"));
    let word = ai.ok("app_read", json!({"file": "f1"}));
    let excel = ai.ok("app_read", json!({"file": "f2"}));
    assert!(word.to_string().contains("{{hidden:PAN 1}}"));
    ai.refused(
        "app_run",
        json!({"step": "1", "fills": {}}),
        "STEP_NOT_IN_PLAN",
    );
    let plan = json!({"title": "Tender pack", "steps": [
        {"action": "fill_form", "file": "f1", "output": "Form 3 bhara hua.docx"},
        {"action": "fill_form", "file": "f2", "output": "price bhara hua.xlsx"}]});
    ai.ok("app_plan", plan);

    let (name, tax) = (place(&word, "Name of bidder"), place(&word, "GSTIN"));
    let (turnover, old) = (place(&word, "turnover"), place(&word, "Last year"));
    ai.refused(
        "app_run",
        json!({"step": "1", "fills": {name.clone(): "{{Turnover}}"}}),
        "FACT_UNKNOWN",
    );
    ai.refused(
        "app_run",
        json!({"step": "1", "fills": {old: "x"}}),
        "NO_EMPTY_PLACE",
    );
    ai.refused("app_finish", json!({"summary": "ho gaya"}), "STEPS_LEFT");
    // The turnover is nowhere, so the person is asked and the AI is not told.
    let answered = std::thread::scope(|s| {
        let waits = s.spawn(|| {
            let j = app.until(&job, "a question", |j| j["ask"]["kind"] == "values");
            assert_eq!(j["ask"]["labels"], json!(["Turnover 2025-26"]));
            let a = json!({"step": "1", "values": {"Turnover 2025-26": "7654321"}, "save": true});
            assert_eq!(
                app.page("POST", &format!("/api/jobs/{job}/answer"), &a).0,
                200
            );
        });
        let r = ai.ok(
            "app_run",
            json!({"step": "1", "unsure": [name.clone()], "fills": {
            name.clone(): "{{Company}}", tax: ["{{gstin}}", "{{PAN}}"],
            turnover: "{{ask:Turnover 2025-26}}"}}),
        );
        waits.join().unwrap();
        r
    });
    assert_eq!(answered["filled"], 3);
    let cement = place(&excel, "Cement").replace('A', "B");
    let bank = place(&excel, "Bank account").replace('A', "B");
    ai.ok(
        "app_run",
        json!({"step": "2", "fills": {cement: {"number": 410}, bank: "{{Bank account}}"}}),
    );
    ai.ok("app_finish", json!({"summary": "Dono form taiyaar hain."}));
    ai.refused("app_look", json!({}), "JOB_OVER");

    // Nothing leaves before the person has looked and said yes.
    let out = format!("/api/jobs/{job}/out/Form%203%20bhara%20hua.docx");
    let key = [("x-nexus-key", app.key.as_str())];
    assert_eq!(app.http("GET", &out, &key, b"").0, 400);
    let j = app.until(&job, "review", |j| j["status"] == "review");
    let shown = j["outputs"].to_string();
    for v in [COMPANY, GSTIN, PAN, ACCOUNT, "7654321"] {
        assert!(shown.contains(v), "the person sees {v}");
    }
    assert_eq!(j["outputs"][0]["unsure"], json!([name]));
    assert_eq!(
        app.page("POST", &format!("/api/jobs/{job}/approve"), &json!({}))
            .0,
        200
    );
    let (status, docx) = app.http("GET", &out, &key, b"");
    assert_eq!(status, 200);
    for v in [
        COMPANY,
        GSTIN,
        PAN,
        "7654321",
        "Signature and seal: ______________",
        OLD_PAN,
    ] {
        assert!(has(&docx, v), "{v} in the Word file");
    }
    let xlsx = format!("/api/jobs/{job}/out/price%20bhara%20hua.xlsx");
    assert!(has(&app.http("GET", &xlsx, &key, b"").1, ACCOUNT));

    // The whole point: what the AI heard and what was logged hold no value.
    let log = std::fs::read_to_string(app.dir(&job).join("steps.jsonl")).unwrap();
    assert!(log.lines().count() >= 10);
    for v in [COMPANY, GSTIN, PAN, ACCOUNT, "7654321", OLD_PAN] {
        assert!(!ai.heard.contains(v), "the AI saw {v}");
        assert!(!log.contains(v), "the log holds {v}");
    }
    // Saved for next time, by the person's own tick.
    let (_, state) = app.page("GET", "/api/state?since=0", &Value::Null);
    assert!(state["facts"].to_string().contains("Turnover 2025-26"));
}

/// A made-up computation of income: inputs, shared and array formulas, named
/// cells, a chart, a protected sheet (tests/fixtures/ca-sheet.xlsx).
#[test]
fn a_sheet_with_formulas_is_filled_and_its_results_go_to_the_person_only() {
    const SALES: &str = "5012345";
    let app = App::start(ONLY_NEXUS);
    let facts = json!([{"name": "Sales", "value": SALES}]);
    assert_eq!(app.page("POST", "/api/facts", &facts).0, 200);
    let files = [app.upload("computation.xlsx", include_bytes!("fixtures/ca-sheet.xlsx"))];
    let job = app.job("Computation bhar do", &files, false);
    let mut ai = app.agent(&job);
    let view = ai.ok("app_read", json!({"file": "f1"}));
    let cell = |id: &str| {
        let all = view["places"].as_array().unwrap();
        all.iter().find(|p| p["id"] == id).unwrap().clone()
    };
    assert_eq!(cell("Depreciation!H3")["formula"], true);
    assert_eq!(cell("Inputs!B7")["number"], true);
    assert_eq!(cell("Tax!A2")["locked"], true);
    ai.ok(
        "app_plan",
        json!({"title": "Computation", "steps": [{"action": "fill_form", "file": "f1", "output": "bhara.xlsx"}]}),
    );
    let run = |fills: Value| json!({"step": "1", "fills": fills});
    for (id, code) in [
        ("Inputs!B8", "FORMULA_KEPT"),
        ("Depreciation!H4", "FORMULA_KEPT"),
        ("Tax!A2", "CELL_LOCKED"),
    ] {
        ai.refused(
            "app_run",
            run(json!({id: {"number": 1, "replace": true}})),
            code,
        );
    }
    let done = ai.ok(
        "app_run",
        run(
            json!({"Inputs!B3": {"number": "{{Sales}}"}, "Inputs!B4": {"number": 12345},
                   "Inputs!B7": {"number": 10, "replace": true}}),
        ),
    );
    ai.ok("app_finish", json!({"summary": "ho gaya"}));
    let out = app.see(&job)["outputs"][0].clone();
    let results = out["results"].as_array().unwrap();
    if results.is_empty() {
        assert!(
            out["notes"].to_string().contains("jaanche nahi gaye"),
            "{out}"
        );
    } else {
        // 5012345 - 12345 + 10
        let of = |id: &str| results.iter().find(|r| r["id"] == id).unwrap()["value"].clone();
        assert_eq!(of("Inputs!B8"), "5000010");
        assert_eq!(of("Tax!B8"), "Payable");
        assert_eq!(done["formulas"]["errors"], json!([]));
    }
    for v in [SALES, "5000010", "1500003"] {
        assert!(!ai.heard.contains(v), "the AI saw {v}");
    }
}

#[test]
fn eight_jobs_together_keep_their_files_and_values_apart() {
    let app = App::start(ONLY_NEXUS);
    let forms: Vec<Vec<u8>> = (0..8)
        .map(|n| {
            made(
                app.home.path(),
                "docx",
                json!({"title": format!("FORMMARK{n}"),
                "paragraphs": [{"text": "Value: ________"}]}),
            )
        })
        .collect();
    let jobs: Vec<String> = forms
        .iter()
        .map(|f| app.job("bharo", &[app.upload("same name.docx", f)], false))
        .collect();
    assert_eq!(
        app.page(
            "POST",
            "/api/jobs",
            &json!({"task": "x", "agent": "Claude Code"})
        )
        .0,
        400
    );
    std::thread::scope(|s| {
        for (n, job) in jobs.iter().enumerate() {
            let app = &app;
            s.spawn(move || {
                let mut ai = app.agent(job);
                let view = ai.ok("app_read", json!({"file": "f1"}));
                ai.ok(
                    "app_plan",
                    json!({"title": "t", "steps": [
                    {"action": "fill_form", "file": "f1", "output": "out.docx"}]}),
                );
                std::thread::scope(|s| {
                    s.spawn(|| {
                        app.until(job, "a question", |j| !j["ask"].is_null());
                        let a =
                            json!({"step": "1", "values": {"Value": format!("SECRETVALUE{n}")}});
                        assert_eq!(
                            app.page("POST", &format!("/api/jobs/{job}/answer"), &a).0,
                            200
                        );
                    });
                    ai.ok(
                        "app_run",
                        json!({"step": "1", "fills": {place(&view, "Value"): "{{ask:Value}}"}}),
                    );
                });
                ai.ok("app_finish", json!({"summary": "ok"}));
                app.page("POST", &format!("/api/jobs/{job}/approve"), &json!({}));
                let out = format!("/api/jobs/{job}/out/out.docx");
                let (_, bytes) = app.http("GET", &out, &[("x-nexus-key", &app.key)], b"");
                for other in 0..8 {
                    for mark in ["FORMMARK", "SECRETVALUE"] {
                        let mark = format!("{mark}{other}");
                        assert_eq!(has(&bytes, &mark), other == n, "job {n}: {mark}");
                    }
                    assert_eq!(ai.heard.contains(&format!("FORMMARK{other}")), other == n);
                }
                assert!(!ai.heard.contains("SECRETVALUE"));
            });
        }
    });
}

#[test]
fn a_step_outside_the_job_waits_for_the_person_and_a_no_holds() {
    let app = App::start(ONLY_NEXUS);
    let docs = app.home.path().canonicalize().unwrap().join("Documents");
    std::fs::write(docs.join("Naya.docx"), "old file").unwrap();
    std::fs::write(docs.join("notes.txt"), "Rate 55").unwrap();
    let job = app.job("banao aur rakho", &[], true);
    let mut ai = app.agent(&job);
    app.until(&job, "confined", |j| j["confined"] == true);
    let step = |a: &str, k: &str, v: &str| json!({"action": a, k: v, "output": "Naya.docx"});
    for hidden in ["~/.ssh", "/etc", "Documents", "~/Documents/../.ssh"] {
        let plan = json!({"title": "t", "steps": [{"action": "new_file", "output": "Naya.docx"},
                          step("save_copy", "folder", hidden)]});
        let r = ai.refused("app_plan", plan, "PATH_NOT_ALLOWED");
        assert_eq!(r["error"]["details"]["stepNumber"], 2);
    }
    ai.ok(
        "app_plan",
        json!({"title": "t", "steps": [
        {"action": "new_file", "output": "Naya.docx"},
        step("save_copy", "folder", "~/Documents"),
        {"action": "open_path", "path": "~/Documents/notes.txt"}]}),
    );
    let answer = |step: &str, yes: bool| {
        let v = json!({"step": step, "yes": yes});
        app.page("POST", &format!("/api/jobs/{job}/answer"), &v).0
    };
    let ask = |kind: &'static str| app.until(&job, kind, |j| j["ask"]["kind"] == kind);
    ask("plan");
    assert_eq!(
        answer("1", true),
        400,
        "an answer fits only its own question"
    );
    std::thread::scope(|s| {
        s.spawn(|| assert_eq!(answer("plan", true), 200));
        ai.ok(
            "app_run",
            json!({"step": "1", "spec": {"title": "Naya", "paragraphs": [{"text": "hello"}]}}),
        );
    });
    std::thread::scope(|s| {
        s.spawn(|| {
            let j = ask("permission");
            assert!(j["asking"]["says"]
                .as_str()
                .unwrap()
                .contains(docs.to_str().unwrap()));
            assert_eq!(
                std::fs::read_dir(&docs).unwrap().count(),
                2,
                "nothing before the yes"
            );
            assert_eq!(answer("2", true), 200);
        });
        let r = ai.ok("app_run", json!({"step": "2"}));
        assert_eq!(r["savedAs"], "Naya (2).docx");
    });
    assert_eq!(std::fs::read(docs.join("Naya.docx")).unwrap(), b"old file");
    std::thread::scope(|s| {
        s.spawn(|| {
            ask("permission");
            assert_eq!(answer("3", false), 200);
        });
        ai.refused("app_run", json!({"step": "3"}), "PERSON_SAID_NO");
    });
    ai.refused("app_run", json!({"step": "3"}), "PERSON_SAID_NO");
    let again =
        json!({"title": "t", "steps": [{"action": "open_path", "path": "~/Documents/notes.txt"}]});
    ai.refused("app_plan", again, "PERSON_SAID_NO");
    assert!(!ai.heard.contains("Rate 55"));
}

#[test]
fn an_agent_with_other_tools_gets_no_yes_from_the_page() {
    let app = App::start(r#"["mcp__nexus__app_look","Bash"]"#);
    let job = app.job("rakho", &[], false);
    let mut ai = app.agent(&job);
    ai.ok(
        "app_plan",
        json!({"title": "t", "steps": [
        {"action": "new_file", "output": "a.docx"},
        {"action": "save_copy", "output": "a.docx", "folder": "~/Documents"}]}),
    );
    ai.ok("app_run", json!({"step": "1", "spec": {"title": "x"}}));
    ai.refused(
        "app_run",
        json!({"step": "2"}),
        "PERSON_MUST_APPROVE_ELSEWHERE",
    );
    ai.ok(
        "app_finish",
        json!({"summary": "copy nahi rakhi", "couldNot": true}),
    );
    // No tool answers for the person.
    for tool in ["app_approve", "app_answer", "consent_approve"] {
        assert_ne!(ai.call(tool, json!({}))["ok"], true, "{tool}");
    }
}

#[test]
fn new_words_reach_the_agent_and_stop_ends_it() {
    let app = App::start(ONLY_NEXUS);
    let job = app.job("kuch banao", &[], false);
    let mut ai = app.agent(&job);
    ai.ok("app_look", json!({}));
    let say = json!({"text": "title mein 2027 likhna"});
    assert_eq!(
        app.page("POST", &format!("/api/jobs/{job}/say"), &say).0,
        200
    );
    let r = ai.refused(
        "app_finish",
        json!({"summary": "done"}),
        "PERSON_ADDED_WORDS",
    );
    assert_eq!(r["personSays"], json!(["title mein 2027 likhna"]));
    let pid = std::fs::read_to_string(app.home.path().join("pids")).unwrap();
    let alive = || Path::new("/proc").join(pid.trim()).exists();
    assert!(alive());
    assert_eq!(app.page("POST", "/api/stop", &json!({})).0, 200);
    ai.refused("app_look", json!({}), "JOB_OVER");
    let end = Instant::now() + Duration::from_secs(8);
    while alive() {
        assert!(Instant::now() < end, "the agent outlived the stop");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(app.see(&job)["status"], "stopped");
    assert_eq!(
        app.page("DELETE", &format!("/api/jobs/{job}"), &Value::Null)
            .0,
        200
    );
    assert!(!app.dir(&job).exists());
}

#[test]
fn the_page_answers_only_its_own_address_and_key() {
    let app = App::start(ONLY_NEXUS);
    let state = "/api/state?since=0";
    let key = ("x-nexus-key", app.key.as_str());
    assert_eq!(app.http("GET", state, &[key], b"").0, 200);
    assert_eq!(app.http("GET", state, &[], b"").0, 401);
    assert_eq!(app.http("GET", state, &[("x-nexus-key", "x")], b"").0, 401);
    assert_eq!(
        app.http("GET", state, &[key, ("Host", "evil.example")], b"")
            .0,
        403
    );
    let origin = ("Origin", "https://evil.example");
    assert_eq!(app.http("POST", "/api/stop", &[key, origin], b"{}").0, 403);
    // The link in the terminal worked once.
    let first = app.first.clone();
    assert_eq!(
        app.http("POST", "/api/enter", &[("x-nexus-key", &first)], b"")
            .0,
        401
    );
    // A second app on the same folder would write over the first one's jobs.
    let second = Command::new(NEXUS)
        .args(["app", "--no-open"])
        .env("HOME", app.home.path())
        .env("NEXUS_HOME", app.home.path().join(".nexus"))
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&second.stderr).contains("APP_ALREADY_OPEN"));
    let mode = std::fs::metadata(app.home.path().join(".nexus/app/agent.sock")).unwrap();
    let dir = std::fs::metadata(app.home.path().join(".nexus/app")).unwrap();
    assert_eq!(dir.permissions().mode() & 0o777, 0o700, "{mode:?}");
}
