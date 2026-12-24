//! Asked for the light engine and unable to have it: Nexus uses Chrome and
//! says why. It never starts a file that is not the pinned one.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};

#[test]
fn a_file_that_is_not_the_pinned_one_never_starts() {
    // SAFETY: no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("skip: Chrome refuses root");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (fake, ran) = (dir.path().join("moli"), dir.path().join("ran"));
    std::fs::write(&fake, format!("#!/bin/sh\ntouch {}\n", ran.display())).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", l.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut s in l.incoming().flatten() {
            let _ = BufReader::new(s.try_clone().unwrap()).read_line(&mut String::new());
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 12\r\nConnection: close\r\n\r\n<h1>ok</h1>\r\n");
        }
    });
    let mut c = Command::new(env!("CARGO_BIN_EXE_nexus"))
        .arg("--jsonl")
        .env("NEXUS_HOME", dir.path())
        .env("NEXUS_ENGINE", "moli")
        .env("NEXUS_MOLI_PATH", &fake)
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
    let r = op(json!({"id":"1","op":"navigate","url":url,"timeoutMs":20000}));
    assert_eq!(r["ok"], true, "{r}");
    let r = op(json!({"id":"2","op":"ping"}));
    op(json!({"id":"3","op":"exit"}));
    let _ = c.wait();
    assert_eq!(r["result"]["engine"], "chrome", "{r}");
    let why = r["result"]["lightEngineRefused"].as_str().unwrap();
    assert!(
        ["ENGINE_FILE_NOT_PINNED", "ENGINE_NOT_FOR_THIS_MACHINE"].contains(&why),
        "{why}"
    );
    assert!(!ran.exists());
}
