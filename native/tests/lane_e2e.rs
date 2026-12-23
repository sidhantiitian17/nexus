//! The lane from learning to running, on a local made-up site and real Chrome.
//! `LANE_BENCH=1 NEXUS_BIN=<release build>` also prints the comparison.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Site {
    mode: Mutex<String>,
    /// Tokens given out and not used yet.
    tokens: Mutex<Vec<String>>,
    saved: Mutex<Vec<String>>,
    n: AtomicU64,
}

impl Site {
    fn page(&self, mode: &str) -> String {
        let n = self.n.fetch_add(1, SeqCst);
        let token = format!("tok{n}x");
        self.tokens.lock().unwrap().push(token.clone());
        let (mut extra, mut script) = ("", "");
        match mode {
            "field" => extra = "<input name=pan required>",
            "script" => script = "<script>console.log('new')</script>",
            "made" => script = "<script>addEventListener('submit',e=>{const i=document.createElement('input');i.type='hidden';i.name='sig';i.value='9';e.target.append(i)},true)</script>",
            "upper" => script = "<script>addEventListener('input',e=>{if(e.target.name==='name')e.target.value=e.target.value.toUpperCase()})</script>",
            "cookie" => script = "<script>document.cookie='seen=1'</script>",
            "fetch" => script = "<script>addEventListener('submit',e=>{e.preventDefault();fetch('/save',{method:'POST',body:'x'})})</script>",
            _ => {}
        }
        let form = format!(
            "<form action=/save method=post><input type=hidden name=csrf value={token}>\
             <table><tr><td><label>Name <input id=name name=name required maxlength=40></label></table>\
             <select id=city name=city><option value=''>Pick<option value=pat>Patna<option value=pun>Pune</select>\
             <input id=day name=day type=date min=2026-01-01><textarea name=note>\na &amp; b\nc</textarea>\
             <input type=checkbox id=ok name=ok value=yes><input type=checkbox name=news checked>{extra}\
             <button name=draft value=1>Draft</button><button id=go name=do value=send>Send</button></form>"
        );
        let body = match mode {
            "drawn" => format!("<div id=app></div><script>app.innerHTML=`{form}`</script>"),
            "login" => "<form action=/login method=post><input name=user><input name=pw type=password><button id=go>Sign in</button></form>".into(),
            "challenge" => "<h1>Checking your browser</h1>".into(),
            _ => form,
        };
        format!("<!doctype html><meta charset=utf-8><title>Form</title>{script}{body}")
    }

    fn save(&self, body: &str, cookie: bool, mode: &str) -> Result<String, &'static str> {
        let get = |k: &str| {
            url::form_urlencoded::parse(body.as_bytes())
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.into_owned())
                .unwrap_or_default()
        };
        let mut t = self.tokens.lock().unwrap();
        let before = t.len();
        t.retain(|x| *x != get("csrf"));
        if t.len() == before || !cookie || mode == "expired" {
            return Err("Your session has expired");
        }
        let what = format!(
            "{} {} {} {} {} {}",
            get("name"),
            get("city"),
            get("day"),
            get("ok"),
            get("news"),
            get("do")
        );
        self.saved.lock().unwrap().push(what.clone());
        Ok(what.replace('&', "&amp;").replace('<', "&lt;"))
    }
}

fn site() -> (u16, Arc<Site>) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let site = Arc::new(Site::default());
    let s2 = site.clone();
    std::thread::spawn(move || {
        for mut s in l.incoming().flatten() {
            let site = s2.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let (mut first, mut len, mut cookie) = (String::new(), 0usize, false);
                if r.read_line(&mut first).unwrap_or(0) == 0 {
                    return;
                }
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                    let h = h.to_ascii_lowercase();
                    if let Some(v) = h.strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap_or(0);
                    }
                    cookie |= h.starts_with("cookie:") && h.contains("sid=");
                }
                let mut body = vec![0; len];
                if r.read_exact(&mut body).is_err() {
                    return;
                }
                let body = String::from_utf8_lossy(&body).into_owned();
                let mode = site.mode.lock().unwrap().clone();
                let ok = |b: &str| {
                    format!("HTTP/1.1 200 OK\r\nSet-Cookie: sid=1; HttpOnly\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len())
                };
                let to = |u: &str| {
                    format!("HTTP/1.1 303 See Other\r\nLocation: {u}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                };
                let answer = if first.starts_with("GET /form") {
                    match &*mode {
                        "foreign" => to("http://localhost:1/form"),
                        _ => ok(&site.page(&mode)),
                    }
                } else if first.starts_with("POST /save") {
                    let r = site.save(&body, cookie, &mode);
                    std::thread::sleep(Duration::from_millis(2));
                    match (&*mode, r) {
                        ("hang", _) => return,
                        ("error200", _) => ok("<p id=result>Something went wrong</p>"),
                        (_, Ok(w)) => to(&format!(
                            "/done?{}",
                            url::form_urlencoded::byte_serialize(w.as_bytes()).collect::<String>()
                        )),
                        (_, Err(e)) => ok(&format!("<h1>{e}</h1>")),
                    }
                } else if let Some(q) = first.strip_prefix("GET /done?") {
                    let q = q.split(' ').next().unwrap();
                    let what: String = url::form_urlencoded::parse(format!("w={q}").as_bytes())
                        .map(|(_, v)| v.into_owned())
                        .collect();
                    ok(&format!(
                        "<nav>x</nav><p id=result>Saved: <b>{what}</b></p>"
                    ))
                } else {
                    ok("")
                };
                let _ = s.write_all(answer.as_bytes());
            });
        }
    });
    (port, site)
}

fn nexus() -> String {
    std::env::var("NEXUS_BIN").unwrap_or_else(|_| env!("CARGO_BIN_EXE_nexus").into())
}

struct Bench {
    dir: tempfile::TempDir,
    port: u16,
    site: Arc<Site>,
}

impl Bench {
    fn new() -> Self {
        let (port, site) = site();
        Bench {
            dir: tempfile::tempdir().unwrap(),
            port,
            site,
        }
    }
    fn mode(&self, m: &str) {
        *self.site.mode.lock().unwrap() = m.into();
    }
    fn saved(&self) -> usize {
        self.site.saved.lock().unwrap().len()
    }
    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(nexus());
        c.arg("lane").args(args).env("NEXUS_HOME", self.dir.path());
        c
    }
    fn go(&self, args: &[&str]) -> Value {
        let out = self.cmd(args).output().unwrap();
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"))
    }
    fn file(&self, name: &str) -> String {
        self.dir.path().join(name).to_str().unwrap().to_string()
    }
    fn learn(&self) -> Value {
        let lesson = json!({"task":{"url":format!("http://127.0.0.1:{}/form", self.port),
            "steps":[{"op":"fill","target":"#name","value":"{{name}}"},{"op":"select","target":"#city","value":"{{city}}"},
                     {"op":"fill","target":"#day","value":"{{day}}"},{"op":"check","target":"#ok"}],
            "submit":"#go","check":{"target":"#result","contains":"Saved: {{name}} {{city}} {{day}} yes on send"}},
          "samples":[{"name":"Asha Devi","city":"pun","day":"2026-12-24"},{"name":"राम & co=1+1","city":"pat","day":"2027-02-28"}]});
        std::fs::write(self.file("lesson.json"), lesson.to_string()).unwrap();
        let r = self.go(&["learn", "--file", &self.file("lesson.json")]);
        if r["ok"] == true {
            std::fs::write(self.file("wf.json"), r["workflow"].to_string()).unwrap();
        }
        r
    }
    fn run(&self, name: &str, key: &str) -> Value {
        let inputs = json!({"name":name,"city":"pat","day":"2026-12-31"}).to_string();
        self.go(&[
            "run",
            "--file",
            &self.file("wf.json"),
            "--inputs",
            &inputs,
            "--key",
            key,
        ])
    }
}

fn root() -> bool {
    // SAFETY: no preconditions.
    unsafe { libc::geteuid() == 0 }
}

#[test]
fn a_learned_task_runs_without_a_browser_and_stops_at_every_trap() {
    if root() {
        eprintln!("skip: Chrome refuses root");
        return;
    }
    let b = Bench::new();
    let w = b.learn();
    assert_eq!(w["ok"], true, "{w}");
    // Two samples were caught in the browser; only the last real one arrived.
    assert_eq!(b.saved(), 1);
    assert!(!w.to_string().contains("Asha"), "{w}");

    let r = b.run("Zoya \"Q\" <b>", "k1");
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(
        r["result"], "Saved: Zoya \"Q\" <b> pat 2026-12-31 yes on send",
        "{r}"
    );
    assert_eq!(b.saved(), 2);
    let r = b.run("Zoya \"Q\" <b>", "k1");
    assert_eq!(r["error"]["code"], "LANE_ALREADY_RUN", "{r}");
    let r = b.run("Other", "k1");
    assert_eq!(r["error"]["code"], "LANE_KEY_CONFLICT", "{r}");
    assert_eq!(b.saved(), 2);

    // Before the send: nothing leaves.
    for (mode, code) in [
        ("field", "LANE_PAGE_CHANGED"),
        ("script", "LANE_PAGE_CHANGED"),
        ("made", "LANE_PAGE_CHANGED"),
        ("drawn", "LANE_PAGE_CHANGED"),
        ("login", "LANE_PAGE_CHANGED"),
        ("challenge", "LANE_PAGE_CHANGED"),
        ("foreign", "LANE_PAGE_CHANGED"),
    ] {
        b.mode(mode);
        let r = b.run("Trap", mode);
        assert_eq!(r["error"]["code"], code, "{mode}: {r}");
        assert_eq!(r["error"]["sent"], false, "{mode}: {r}");
    }
    b.mode("");
    for (name, code) in [
        ("", "LANE_INPUT_REFUSED"),
        (&*"x".repeat(41), "LANE_INPUT_REFUSED"),
        ("a\nb", "LANE_INPUT_REFUSED"),
    ] {
        let r = b.run(name, "bad");
        assert_eq!(r["error"]["code"], code, "{r}");
    }
    assert_eq!(b.saved(), 2);
    // After the send: unknown, said so, and not tried again.
    for mode in ["expired", "error200", "hang"] {
        b.mode(mode);
        let before = b.saved();
        let r = b.run("Late", mode);
        assert_eq!(r["error"]["code"], "LANE_OUTCOME_UNKNOWN", "{mode}: {r}");
        assert_eq!(r["error"]["sent"], true, "{mode}: {r}");
        b.mode("");
        let r = b.run("Late", mode);
        assert_eq!(r["error"]["code"], "LANE_ALREADY_RUN", "{mode}: {r}");
        assert!(b.saved() <= before + 1, "{mode}");
    }
}

#[test]
fn a_page_whose_script_changes_the_request_is_not_learned() {
    if root() {
        return;
    }
    for (mode, why) in [
        ("made", "changes what is sent"),
        ("upper", "\"fill\" failed"),
        ("drawn", "is not on the page"),
        ("cookie", "sets a cookie"),
        ("fetch", "0 page requests"),
    ] {
        let b = Bench::new();
        b.mode(mode);
        let r = b.learn();
        assert_eq!(r["ok"], false, "{mode}: {r}");
        assert_eq!(b.saved(), 0, "{mode}");
        let said = r["error"]["message"].as_str().unwrap();
        assert!(said.contains(why), "{mode}: {said}");
    }
}

#[test]
fn a_killed_run_never_sends_twice() {
    if root() {
        return;
    }
    let b = Bench::new();
    assert_eq!(b.learn()["ok"], true);
    let t = Instant::now();
    b.run("Warm", "warm");
    let whole = t.elapsed().as_micros() as u64;
    let (mut cut, mut open) = (0, 0);
    for i in 0..50u64 {
        let (name, key) = (format!("P{i}"), format!("k{i}"));
        let inputs = json!({"name":name,"city":"pat","day":"2026-12-31"}).to_string();
        let mut c = b
            .cmd(&[
                "run",
                "--file",
                &b.file("wf.json"),
                "--inputs",
                &inputs,
                "--key",
                &key,
            ])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        // Spread over the whole run, in an order that is not the time's.
        std::thread::sleep(Duration::from_micros(whole * ((i * 37) % 50) / 45));
        let done = c.try_wait().unwrap().is_some();
        let _ = c.kill();
        let _ = c.wait();
        std::thread::sleep(Duration::from_millis(5));
        let first = b
            .site
            .saved
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.starts_with(&format!("{name} ")))
            .count();
        cut += usize::from(!done);
        open += usize::from(!done && first == 1);
        b.run(&name, &key);
        let n = b
            .site
            .saved
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.starts_with(&format!("{name} ")))
            .count();
        assert!(n <= 1, "{name} was sent {n} times");
    }
    println!(
        "50 runs, {cut} killed on the way, {open} of them after the send; none was sent twice"
    );
    assert!(cut >= 10, "the kills came too late to mean anything: {cut}");
}

fn pss_kb(root: u32) -> u64 {
    let mut kids: std::collections::HashMap<u32, Vec<u32>> = Default::default();
    for d in std::fs::read_dir("/proc").unwrap().flatten() {
        let Ok(p) = d.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(s) = std::fs::read_to_string(d.path().join("stat")) else {
            continue;
        };
        let up = s
            .rsplit(')')
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        kids.entry(up).or_default().push(p);
    }
    let (mut todo, mut sum) = (vec![root], 0);
    while let Some(p) = todo.pop() {
        todo.extend(kids.get(&p).into_iter().flatten());
        let t = std::fs::read_to_string(format!("/proc/{p}/smaps_rollup")).unwrap_or_default();
        let l = t.lines().find(|l| l.starts_with("Pss:")).unwrap_or("");
        sum += l
            .split_whitespace()
            .nth(1)
            .and_then(|n| n.parse::<u64>().ok())
            .unwrap_or(0);
    }
    sum
}

#[test]
fn compared_with_chrome_on_the_same_task() {
    if root() || std::env::var_os("LANE_BENCH").is_none() {
        return;
    }
    let b = Bench::new();
    assert_eq!(b.learn()["ok"], true);
    let n = 30;
    let mid = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        (v[v.len() / 2], v[v.len() * 95 / 100])
    };
    let (mut ms, mut peak, mut pss, mut good) = (vec![], 0u64, 0u64, 0);
    for i in 0..n {
        let inputs = json!({"name":format!("L{i}"),"city":"pat","day":"2026-12-31"}).to_string();
        let t = Instant::now();
        let out = b
            .cmd(&[
                "run",
                "--file",
                &b.file("wf.json"),
                "--inputs",
                &inputs,
                "--key",
                &format!("b{i}"),
            ])
            .env("NEXUS_LANE_MEM", "1")
            .output()
            .unwrap();
        ms.push(t.elapsed().as_secs_f64() * 1000.0);
        let r: Value = serde_json::from_slice(&out.stdout).unwrap();
        good += usize::from(r["result"] == format!("Saved: L{i} pat 2026-12-31 yes on send"));
        let m: Vec<u64> = String::from_utf8_lossy(&out.stderr)
            .split_whitespace()
            .filter_map(|x| x.parse().ok())
            .collect();
        peak = peak.max(m[0]);
        pss = pss.max(m[1]);
    }
    let (p50, p95) = mid(&mut ms);
    println!("lane   whole process each time: p50 {p50:.1} ms p95 {p95:.1} ms, right {good}/{n}, peak RSS {:.1} MB, PSS at end {:.1} MB", peak as f64 / 1024.0, pss as f64 / 1024.0);

    let mut c = Command::new(nexus())
        .arg("--jsonl")
        .env("NEXUS_HOME", b.dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(c.stdout.take().unwrap());
    let mut inp = c.stdin.take().unwrap();
    let mut op = |v: Value| {
        writeln!(inp, "{v}").unwrap();
        let mut l = String::new();
        out.read_line(&mut l).unwrap();
        serde_json::from_str::<Value>(&l).unwrap()
    };
    let url = format!("http://127.0.0.1:{}/form", b.port);
    let (mut ms, mut top, mut good, mut cold) = (vec![], 0, 0, 0.0);
    for i in 0..=n {
        let t = Instant::now();
        op(json!({"id":"1","op":"navigate","url":url}));
        op(json!({"id":"1","op":"fill","target":"#name","value":format!("C{i}")}));
        op(json!({"id":"1","op":"select","target":"#city","value":"pat"}));
        op(json!({"id":"1","op":"fill","target":"#day","value":"2026-12-31"}));
        op(json!({"id":"1","op":"click","target":"#ok"}));
        op(json!({"id":"1","op":"click","target":"#go"}));
        let r = op(json!({"id":"1","op":"extract","target":"#result"}));
        let e = t.elapsed().as_secs_f64() * 1000.0;
        if i == 0 {
            cold = e;
        } else {
            ms.push(e);
            good += usize::from(
                r["result"]["text"] == format!("Saved: C{i} pat 2026-12-31 yes on send"),
            );
        }
        if i % 5 == 0 {
            top = top.max(pss_kb(c.id()));
        }
    }
    op(json!({"id":"1","op":"exit"}));
    let _ = c.wait();
    let (p50, p95) = mid(&mut ms);
    println!("Chrome warm: p50 {p50:.1} ms p95 {p95:.1} ms (first {cold:.0} ms), right {good}/{n}, highest PSS seen {:.0} MB", top as f64 / 1024.0);
}
