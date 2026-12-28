//! No purchase and no order through an ordinary page action: real Chrome, a
//! local shop, and a permission that allows click and press.

use super::*;
use crate::bundle::{append_bundle, Bundle, Chunk, Manifest};
use std::io::{Read as _, Write as _};
use std::sync::{Arc, Mutex};

const PAGE: &str = r##"<!doctype html><title>Shop</title>
<button id=xhr onclick="fetch('/order',{method:'POST',body:'qty=1'})">Learn more</button>
<button id=beacon onclick="navigator.sendBeacon('/order','qty=1')">Next</button>
<button id=late onclick="setTimeout(()=>fetch('/order',{method:'PUT'}),300)">Later</button>
<button id=sock onclick="try{new WebSocket('ws://'+location.host+'/order')}catch(e){document.title='refused'}">Live</button>
<form id=f method=post action=/order><input id=q name=q value=1><button id=submit>Help</button></form>
<button id=search onclick="fetch('/search',{method:'POST',body:'x'}).then(()=>document.title='found')">Search</button>
<button id=soon onclick="setTimeout(()=>fetch('/search',{method:'POST',body:'x'}).then(()=>document.title='found'),300)">Soon</button>
<button id=plain onclick="document.title='plain'">Plain</button>
<a id=link href=/other>Other page</a>
<input id=date oninput="if(this.value==='1/11/2026')this.value='11/1/2026'">
<input id=phone oninput="this.value=this.value.replace(/^(\d{3})(\d{3})(\d{4})$/,'($1) $2-$3')">"##;

/// Serves the shop and lists every request line except the page's own.
fn shop() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for mut s in listener.incoming().flatten() {
            let log = log.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                let line = head.lines().next().unwrap_or("").to_string();
                let line = line.trim_end_matches(" HTTP/1.1").to_string();
                if !line.is_empty() && line != "GET /" && line != "GET /favicon.ico" {
                    log.lock().unwrap().push(line);
                }
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n{PAGE}",
                    PAGE.len()
                );
            });
        }
    });
    (port, seen)
}

fn session(dir: &std::path::Path, port: u16) -> Engine {
    let store = dir.join("bundles.jsonl");
    let now = crate::bundle::now_unix();
    let manifest = Manifest {
        task: "Look around".into(),
        currency: None,
        expires_unix: now + 600,
        chunks: vec![Chunk {
            title: "Shop".into(),
            sites: vec!["127.0.0.1".into()],
            actions: ["navigate", "click", "press", "extract"]
                .map(String::from)
                .to_vec(),
            budget_minor: None,
            observe_fields: None,
            sends: Some(vec!["/search".into()]),
            files: None,
        }],
    };
    let mut b = Bundle::declare(manifest, now).unwrap();
    b.approve_for(&store, now).unwrap();
    append_bundle(&store, &b).unwrap();
    let mut e = Engine::new();
    e.bundle_id = Some(b.id.clone());
    e.bundle_path = store;
    let r = e.execute(&json!({"id":"0","op":"navigate","url":format!("http://127.0.0.1:{port}/")}));
    assert_eq!(r["ok"], true, "{r}");
    e
}

/// The action is refused, or on a slow machine the next answer says that
/// something was stopped. Never silence.
fn stopped(go: &mut impl FnMut(Value) -> Value, op: Value) {
    let r = go(op.clone());
    if r["ok"] == false {
        assert_eq!(r["error"]["code"], "SEND_NOT_APPROVED", "{op}: {r}");
        assert_eq!(r["error"]["retryable"], false, "{r}");
        return;
    }
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let r = go(json!({"id":"late","op":"observe"}));
        if r["result"]["sendsStoppedSinceLastAnswer"].as_u64() == Some(1) {
            eprintln!("late: {op}");
            return;
        }
    }
    panic!("{op}: neither refused nor reported");
}

#[test]
fn no_page_action_places_an_order() {
    // SAFETY: no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("skip: Chrome refuses root");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (port, seen) = shop();
    let mut e = session(dir.path(), port);
    let mut go = |v: Value| e.execute(&v);
    // The label says nothing about buying; the rule does not read it.
    for op in [
        json!({"id":"1","op":"click","selector":"#xhr"}),
        json!({"id":"2","op":"click","selector":"#beacon"}),
        json!({"id":"3","op":"click","selector":"#submit"}),
        json!({"id":"4","op":"press","selector":"#q","key":"Enter"}),
        json!({"id":"5","op":"press","selector":"#submit","key":"Space"}),
        json!({"id":"6","op":"press","selector":"#xhr","key":"Enter"}),
    ] {
        stopped(&mut go, op);
    }
    // One that the page sends later, while something else is going on.
    go(json!({"id":"7","op":"click","selector":"#late"}));
    std::thread::sleep(std::time::Duration::from_millis(600));
    go(json!({"id":"8","op":"click","selector":"#sock"}));
    assert_eq!(*seen.lock().unwrap(), Vec::<String>::new());

    // What the person allowed, and what sends nothing, still works.
    let r = go(json!({"id":"9","op":"click","selector":"#plain"}));
    assert_eq!(r["ok"], true, "{r}");
    let r = go(json!({"id":"10","op":"click","selector":"#search"}));
    assert_eq!(r["ok"], true, "{r}");
    let r = go(json!({"id":"11","op":"click","selector":"#link"}));
    assert_eq!(r["ok"], true, "{r}");
    std::thread::sleep(std::time::Duration::from_millis(200));
    let mut got = seen.lock().unwrap().clone();
    got.sort();
    assert_eq!(got, ["GET /other", "POST /search"]);
    let r = e.execute(&json!({"id":"12","op":"ping"}));
    assert!(
        r["result"]["bundle"]["fetchBlocked"]["sends"].as_u64() >= Some(7),
        "{r}"
    );
}

/// IDLE-SERVE-01: what the page asks for between two commands is answered
/// then, by the same rules, and not held until the next command. A held
/// order looks like one that never went out, and gets sent again.
#[test]
fn between_commands_the_page_is_served_by_the_same_rules() {
    // SAFETY: no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("skip: Chrome refuses root");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (port, seen) = shop();
    let mut e = session(dir.path(), port);
    let (quiet, _keep) = std::os::unix::net::UnixStream::pair().unwrap();
    let wait = |e: &mut Engine| {
        let end = std::time::Instant::now() + std::time::Duration::from_millis(1500);
        while std::time::Instant::now() < end {
            assert!(e.serve_idle(std::os::fd::AsRawFd::as_raw_fd(&quiet), 100));
        }
    };
    let r = e.execute(&json!({"id":"1","op":"click","selector":"#soon"}));
    assert_eq!(r["ok"], true, "{r}");
    wait(&mut e);
    assert_eq!(*seen.lock().unwrap(), ["POST /search"]);

    let r = e.execute(&json!({"id":"2","op":"click","selector":"#late"}));
    assert_eq!(r["ok"], true, "{r}");
    wait(&mut e);
    assert_eq!(*seen.lock().unwrap(), ["POST /search"]);
    let r = e.execute(&json!({"id":"3","op":"extract","selector":"#plain"}));
    assert_eq!(r["result"]["sendsStoppedSinceLastAnswer"], 1, "{r}");
}

/// Without any permission the same holds for every site. Only pages on this
/// machine itself may send, so that local development needs no signature.
#[test]
fn without_a_permission_no_site_gets_an_order() {
    // SAFETY: no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("skip: Chrome refuses root");
        return;
    }
    let (port, seen) = shop();
    let mut e = Engine::new();
    let mut go = |v: Value| e.execute(&v);
    // Chrome sends this name to 127.0.0.1; the rule treats it as a site.
    let site = format!("http://shop.localhost:{port}/");
    let r = go(json!({"id":"0","op":"navigate","url":site}));
    assert_eq!(r["ok"], true, "{r}");
    for op in [
        json!({"id":"1","op":"click","selector":"#xhr"}),
        json!({"id":"2","op":"click","selector":"#beacon"}),
        json!({"id":"3","op":"click","selector":"#submit"}),
        json!({"id":"4","op":"press","selector":"#q","key":"Enter"}),
        json!({"id":"5","op":"press","selector":"#xhr","key":"Enter"}),
    ] {
        stopped(&mut go, op);
    }
    go(json!({"id":"6","op":"click","selector":"#late"}));
    std::thread::sleep(std::time::Duration::from_millis(600));
    go(json!({"id":"7","op":"click","selector":"#sock"}));
    assert_eq!(*seen.lock().unwrap(), Vec::<String>::new());
    // Reading and moving about still work.
    let r = go(json!({"id":"8","op":"click","selector":"#plain"}));
    assert_eq!(r["ok"], true, "{r}");
    let r = go(json!({"id":"9","op":"click","selector":"#link"}));
    assert_eq!(r["ok"], true, "{r}");
    // A page on this machine may send.
    let r = go(json!({"id":"10","op":"navigate","url":format!("http://127.0.0.1:{port}/")}));
    assert_eq!(r["ok"], true, "{r}");
    let r = go(json!({"id":"11","op":"click","selector":"#search"}));
    assert_eq!(r["ok"], true, "{r}");
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(*seen.lock().unwrap(), ["GET /other", "POST /search"]);
}

/// FILL-MASK-02: a page may add its own separators, but not move a
/// date's digits from one part to another.
#[test]
fn a_fill_that_moves_digits_between_date_parts_is_not_confirmed() {
    // SAFETY: no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("skip: Chrome refuses root");
        return;
    }
    let (port, _seen) = shop();
    let mut e = Engine::new();
    let url = format!("http://127.0.0.1:{port}/");
    let r = e.execute(&json!({"id":"0","op":"navigate","url":url}));
    assert_eq!(r["ok"], true, "{r}");
    let r = e.execute(&json!({"id":"1","op":"fill","selector":"#phone","value":"5551234567"}));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["result"]["regroupedByPage"], true, "{r}");
    let r = e.execute(&json!({"id":"2","op":"fill","selector":"#date","value":"1/11/2026"}));
    assert_eq!(r["ok"], false, "{r}");
}
