//! WARM-RESET-01 end-to-end: `nexus parallel run --warm-reuse --bundle`
//! on a loopback fixture with per-task cookie canaries.
//!
//! Every task runs on the SAME origin, so a cross-task leak of a
//! cookie (HttpOnly Set-Cookie or JS document.cookie) would show up in
//! the next task's first request. Each page also tries a foreign host
//! (`localhost`, outside the 127.0.0.1 bundle); the egress gate must
//! keep it off the wire.
//!
//! Needs real Chrome and a non-root user (parallel refuses root). The
//! hosted gate runs as a non-root user, so it runs there; as root it
//! prints a skip note and returns, so a root `cargo test` stays green.
//! Locally: /home/claude/briefs/nobody-test.sh style, or
//!   reports/warm-parallel-e2e.sh <worktree>/native <target dir>

use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone)]
struct Hit {
    host: String,
    path: String,
    cookie: String,
}

fn serve(stream: TcpStream, log: &Arc<Mutex<Vec<Hit>>>, port: u16) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut first = String::new();
    if reader.read_line(&mut first).is_err() {
        return;
    }
    let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
    let (mut host, mut cookie) = (String::new(), String::new());
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let t = line.trim_end();
        if t.is_empty() {
            break;
        }
        if let Some((k, v)) = t.split_once(':') {
            if k.eq_ignore_ascii_case("cookie") {
                cookie = v.trim().to_string();
            } else if k.eq_ignore_ascii_case("host") {
                host = v.trim().to_string();
            }
        }
    }
    log.lock().unwrap().push(Hit {
        host,
        path: path.clone(),
        cookie,
    });
    let mut extra = String::new();
    let body = if let Some(id) = path.strip_prefix("/t/") {
        extra = format!("Set-Cookie: nxsrv_{id}=1; Path=/; Max-Age=3600; HttpOnly\r\n");
        format!(
            "<!doctype html><html><head><link rel=icon href=data:,></head><body>\
             <script>document.cookie='nxjs_{id}=1; path=/; max-age=3600';\
             localStorage.setItem('nx_{id}','1');</script>\
             <img src=\"http://localhost:{port}/foreign/{id}\">\
             <img src=\"/declared/{id}\"><p id=t>task {id}</p></body></html>"
        )
    } else {
        "<!doctype html><html><body><p id=t>ok</p></body></html>".to_string()
    };
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\n{extra}Connection: close\r\n\r\n{body}",
        body.len()
    );
    let mut s = stream;
    let _ = s.write_all(resp.as_bytes());
}

fn nexus(home: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_nexus"))
        .args(args)
        .env("NEXUS_HOME", home)
        .output()
        .expect("run nexus")
}

fn running_as_root() -> bool {
    // SAFETY: getuid/geteuid have no preconditions and cannot fail.
    unsafe { libc::getuid() == 0 || libc::geteuid() == 0 }
}

#[test]
fn warm_reuse_gated_parallel_no_cross_task_leak_no_foreign_hit() {
    if running_as_root() {
        eprintln!("skip: nexus parallel and Chrome refuse root; the non-root gate runs this");
        return;
    }
    if std::env::var_os("NEXUS_TEST_APPROVER_KEY").is_none() {
        eprintln!("skip: no test approver on this machine; the gate container has one");
        return;
    }
    let tasks_n: usize = std::env::var("NX_E2E_TASKS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(12);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let log: Arc<Mutex<Vec<Hit>>> = Arc::new(Mutex::new(Vec::new()));
    let log2 = Arc::clone(&log);
    std::thread::spawn(move || {
        for s in listener.incoming().flatten() {
            let l = Arc::clone(&log2);
            std::thread::spawn(move || serve(s, &l, port));
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let manifest = dir.path().join("manifest.json");
    std::fs::write(
        &manifest,
        serde_json::json!({
            "task": "Warm reuse e2e fixture",
            "expiresUnix": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + 3600,
            "chunks": [{"title": "Fixture", "sites": ["127.0.0.1"],
                        "actions": ["navigate", "extract"]}]
        })
        .to_string(),
    )
    .unwrap();
    let out = nexus(
        &home,
        &["bundle", "declare", "--file", manifest.to_str().unwrap()],
    );
    let decl: Value = serde_json::from_slice(&out.stdout).expect("declare json");
    let id = decl["id"].as_str().expect("bundle id").to_string();
    // The program cannot approve this; the stand-in for the person signs.
    let ask = decl["approval"]["humanCommand"].as_str().expect("command");
    let signed = Command::new("node")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../scripts/test-approver.mjs"
        ))
        .args(["sign", "bundle", ask.rsplit(' ').next().unwrap()])
        .output()
        .expect("node");
    assert!(signed.status.success(), "sign: {signed:?}");

    let origin = format!("http://127.0.0.1:{port}");
    let mut spec = String::new();
    for i in 0..tasks_n {
        spec.push_str(
            &serde_json::json!({
                "id": format!("t{i}"),
                "origin": origin,
                "effect": "read",
                "steps": [
                    {"op": "navigate", "url": format!("{origin}/t/{i}")},
                    {"op": "navigate", "url": format!("{origin}/check/{i}")}
                ]
            })
            .to_string(),
        );
        spec.push('\n');
    }
    let tasks = dir.path().join("tasks.jsonl");
    std::fs::write(&tasks, spec).unwrap();
    let journal = dir.path().join("journal.jsonl");
    let started = std::time::Instant::now();
    let out = nexus(
        &home,
        &[
            "parallel",
            "run",
            tasks.to_str().unwrap(),
            "--journal",
            journal.to_str().unwrap(),
            "--jobs",
            "2",
            "--bundle",
            &id,
            "--warm-reuse",
        ],
    );
    let wall = started.elapsed();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let fin: Value = stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v["event"] == "run_finished")
        .unwrap_or_else(|| {
            panic!(
                "no run_finished; stderr: {}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
    assert!(out.status.success(), "run failed: {stdout}");
    assert_eq!(fin["gated"], true);
    assert_eq!(fin["counts"]["succeeded"], tasks_n as u64, "{fin}");

    let hits = log.lock().unwrap().clone();
    let me = format!("127.0.0.1:{port}");
    let foreign: Vec<&Hit> = hits
        .iter()
        .filter(|h| h.host != me || h.path.starts_with("/foreign"))
        .collect();
    let mut leaks = Vec::new();
    for i in 0..tasks_n {
        let first: Vec<&Hit> = hits
            .iter()
            .filter(|h| h.path == format!("/t/{i}"))
            .collect();
        assert_eq!(first.len(), 1, "task {i} first navigation");
        if !first[0].cookie.is_empty() {
            leaks.push(format!("t{i} first request carried: {}", first[0].cookie));
        }
        let check: Vec<&Hit> = hits
            .iter()
            .filter(|h| h.path == format!("/check/{i}"))
            .collect();
        assert_eq!(check.len(), 1, "task {i} check navigation");
        // Positive control: cookies do persist within a task.
        assert!(
            check[0].cookie.contains(&format!("nxsrv_{i}=1"))
                && check[0].cookie.contains(&format!("nxjs_{i}=1")),
            "task {i} positive control: {:?}",
            check[0].cookie
        );
        for c in check[0].cookie.split(';').map(str::trim) {
            if c != format!("nxsrv_{i}=1") && c != format!("nxjs_{i}=1") {
                leaks.push(format!("t{i} check carried foreign canary {c}"));
            }
        }
        // Declared subresource flowed through the egress gate.
        assert_eq!(
            hits.iter()
                .filter(|h| h.path == format!("/declared/{i}"))
                .count(),
            1,
            "task {i} declared subresource"
        );
    }
    let spawned = fin["workersSpawned"].as_u64().unwrap_or(0);
    let reused = fin["warmReused"].as_u64().unwrap_or(0);
    println!(
        "WARM-PARALLEL-E2E tasks={tasks_n} jobs=2 wall={:.2}s workersSpawned={spawned} \
         warmReused={reused} crossTaskLeaks={} foreignHits={} requests={}",
        wall.as_secs_f64(),
        leaks.len(),
        foreign.len(),
        hits.len()
    );
    assert!(leaks.is_empty(), "cross-task leaks: {leaks:?}");
    assert!(foreign.is_empty(), "foreign hits: {foreign:?}");
    // The run must actually have reused warm workers, or 0 leaks
    // would be trivially true.
    assert!(reused >= 1, "no warm reuse happened: {fin}");
}
