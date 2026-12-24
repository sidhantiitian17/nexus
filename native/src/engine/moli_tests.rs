//! With the pinned engine only (`NEXUS_ENGINE=moli`); else they skip.

use super::Engine;
use crate::moli::{open_pinned, user_agent, wanted, PINNED};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::sync::{Arc, Mutex};

fn off() -> bool {
    if !wanted() || open_pinned().is_err() {
        eprintln!("skip: the light engine is not set up");
        return true;
    }
    false
}

type Seen = Arc<Mutex<Vec<String>>>;

fn site(page: &'static str) -> (u16, Seen) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Seen::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for mut s in l.incoming().flatten() {
            let log = log.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let (mut first, mut head) = (String::new(), String::new());
                let _ = r.read_line(&mut first);
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                    head.push_str(&h);
                }
                log.lock().unwrap().push(format!("{first}{head}"));
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                    page.len()
                );
            });
        }
    });
    (port, seen)
}

fn open(page: &'static str) -> (Engine, u16, Seen) {
    let (port, seen) = site(page);
    let mut e = Engine::new();
    let r = e.execute(&json!({"id":"n","op":"navigate","url":format!("http://127.0.0.1:{port}/"),"timeoutMs":20000}));
    assert_eq!(r["ok"], true, "{r}");
    assert!(
        e.chrome.as_ref().unwrap().is_light(),
        "{:?}",
        e.chrome.as_ref().unwrap().light_refused()
    );
    (e, port, seen)
}

fn js(e: &mut Engine, x: &str) -> Value {
    let r = e
        .chrome
        .as_mut()
        .unwrap()
        .call(
            "Runtime.evaluate",
            json!({"expression":x,"returnByValue":true,"awaitPromise":true}),
            5000,
        )
        .unwrap_or_default();
    r["result"]["value"].clone()
}

#[test]
fn a_button_that_nobody_can_see_is_not_clicked() {
    if off() {
        return;
    }
    let (mut e, _, _) = open(
        "<style>button{width:90px;height:30px}</style><body onclick='window.n=(window.n||0)+1'>\
         <button id=a style='clip-path:inset(100%)'>a</button><p style='clip-path:circle(0)'><button id=b>b</button></p>\
         <button id=c style='transform:rotateY(90deg)'>c</button><button id=d style='rotate:y 90deg'>d</button>\
         <button id=e style='transform:rotateY(180deg);backface-visibility:hidden'>e</button>\
         <button id=ok style='transform:translateZ(0) scale(1.1)'>ok</button><button id=ok2 style='rotate:5deg'>ok</button>",
    );
    for id in ["a", "b", "c", "d", "e"] {
        let r = e.execute(&json!({"id":"1","op":"click","selector":format!("#{id}")}));
        assert_eq!(r["ok"], false, "{id}: {r}");
    }
    assert_eq!(js(&mut e, "window.n||0"), 0);
    let r = e.execute(&json!({"id":"1","op":"click","selector":"#ok2"}));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(js(&mut e, "window.n"), 1);
}

#[test]
fn an_order_that_the_page_dropped_is_never_called_sent() {
    if off() {
        return;
    }
    let (mut e, _, seen) = open("<title>shop</title>");
    let r = e.execute(&json!({"id":"c","op":"consent_hold"}));
    assert_eq!(r["ok"], true, "{r}");
    // A script's own request: this engine tells nobody when it is dropped.
    js(&mut e, "window.c=new AbortController;fetch('/buy',{method:'POST',body:new URLSearchParams('a=1'),signal:c.signal}).catch(()=>{});0");
    let held = |e: &mut Engine, n: usize| {
        let r = e.execute(&json!({"id":"h","op":"consent_held","waitMs":2000,"min":n}));
        r["result"]["held"].as_array().unwrap().clone()
    };
    let l = held(&mut e, 1);
    assert_eq!(l.len(), 1);
    js(&mut e, "c.abort();0");
    let token = |l: &Value| {
        crate::consent::test_approve(l["digest"].as_str().unwrap(), "Buy", 60_000).token
    };
    let t = token(&l[0]);
    let go = |e: &mut Engine, id: &Value, t: &str| {
        e.execute(&json!({"id":"r","op":"consent_release","heldId":id,"token":t}))
    };
    let r = go(&mut e, &l[0]["heldId"], &t);
    assert_eq!(r["error"]["code"], "CONSENT_REQUEST_CANCELLED", "{r}");
    std::thread::sleep(std::time::Duration::from_millis(300));
    let posts = || {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|s| s.starts_with("POST"))
            .count()
    };
    assert_eq!(posts(), 0);
    // One that is still there goes out once.
    js(
        &mut e,
        "fetch('/buy',{method:'POST',body:new URLSearchParams('a=2')}).catch(()=>{});0",
    );
    let l = held(&mut e, 1);
    let t = token(&l[0]);
    let r = go(&mut e, &l[0]["heldId"], &t);
    assert_eq!(r["result"]["released"], true, "{r}");
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(posts(), 1);
}

#[test]
fn it_says_what_it_is() {
    if off() {
        return;
    }
    let (mut e, _, seen) = open("<title>who</title>");
    let who = "[navigator.webdriver,navigator.platform,navigator.userAgent,navigator.userAgentData?.platform].join('|')";
    let want = format!("true|Linux x86_64|{}|Linux", user_agent());
    assert_eq!(js(&mut e, who), want);
    let sent = seen.lock().unwrap()[0].to_ascii_lowercase();
    assert!(
        !sent.contains("windows") && !sent.contains("chrome/"),
        "{sent}"
    );
}

#[test]
fn a_page_cannot_read_the_persons_files() {
    if off() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let secret = dir.path().join("secret.html");
    std::fs::write(&secret, "<title>made-up secret</title>made-up secret").unwrap();
    let (mut e, _, _) = open("<input type=file id=f><title>t</title>");
    let c = e.chrome.as_mut().unwrap();
    let pid = c.browser_pid().unwrap();
    // Straight at the engine, past every rule that Nexus itself has.
    let _ = c.call("DOM.getDocument", json!({}), 3000).and_then(|d| {
        let q = c.call(
            "DOM.querySelector",
            json!({"nodeId":d["root"]["nodeId"],"selector":"#f"}),
            3000,
        )?;
        c.call(
            "DOM.setFileInputFiles",
            json!({"nodeId":q["nodeId"],"files":[secret]}),
            3000,
        )
    });
    let read = js(
        &mut e,
        "(async()=>{try{return await f.files[0].text()}catch(x){return 'no:'+x}})()",
    );
    assert!(!read.as_str().unwrap_or("").contains("secret"), "{read}");
    let c = e.chrome.as_mut().unwrap();
    let _ = c.call(
        "Page.navigate",
        json!({"url":format!("file://{}", secret.display())}),
        5000,
    );
    std::thread::sleep(std::time::Duration::from_millis(400));
    let shown = js(&mut e, "document.title+document.documentElement.innerText");
    assert!(!shown.as_str().unwrap_or("").contains("secret"), "{shown}");
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    for l in ["NoNewPrivs:\t1", "Seccomp:\t2"] {
        assert!(status.contains(l), "{l} missing");
    }
}

#[test]
fn only_the_pinned_file_starts() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("moli");
    std::fs::write(&p, "#!/bin/sh\n").unwrap();
    let _env = crate::cdp::CHROME_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let old = std::env::var_os("NEXUS_MOLI_PATH");
    std::env::set_var("NEXUS_MOLI_PATH", &p);
    let r = open_pinned().map(|_| ());
    match old {
        Some(o) => std::env::set_var("NEXUS_MOLI_PATH", o),
        None => std::env::remove_var("NEXUS_MOLI_PATH"),
    }
    let want = if PINNED.is_some() {
        "ENGINE_FILE_NOT_PINNED"
    } else {
        "ENGINE_NOT_FOR_THIS_MACHINE"
    };
    assert_eq!(r.unwrap_err(), want);
}

#[test]
fn a_page_over_the_limit_opens_in_chrome() {
    if off() {
        return;
    }
    const BIG: &str = "<title>big</title><script>window.k=[];for(let i=0;i<3e6;i++)k.push({i});document.title='grown'</script>";
    let (port, _) = site(BIG);
    let mut e = Engine::new();
    let url = format!("http://127.0.0.1:{port}/");
    std::env::set_var("NEXUS_MOLI_LIMIT_MB", "120");
    let r = e.execute(&json!({"id":"n","op":"navigate","url":url,"timeoutMs":20000}));
    std::env::remove_var("NEXUS_MOLI_LIMIT_MB");
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["result"]["movedToChrome"], true, "{r}");
    assert!(r["result"]["lightEngineMb"].as_u64() > Some(120), "{r}");
    assert!(!e.chrome.as_ref().unwrap().is_light());
}
