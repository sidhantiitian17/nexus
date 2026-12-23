//! The page and its server, on this machine only.
//!
//! It listens on 127.0.0.1, answers only to its own address (so a web page
//! elsewhere cannot reach it under another name), and every call but the page
//! itself needs a key. The first key travels in the link, works once and is
//! exchanged for the key that the page keeps.

use super::job::{Status, Store, MAX_FILES};
use super::steps::{self, clean_name, MAX_FILE};
use super::{agent, io_fail, now_ms, random_hex, same_secret, write_private, Fail};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PAGE: &str = include_str!("page.html");
const STYLE: &str = include_str!("page.css");
const SCRIPT: &str = include_str!("page.js");
const MAX_HEAD: u64 = 16 * 1024;
const MAX_CONNECTIONS: usize = 64;

struct Web {
    store: Arc<Store>,
    port: u16,
    first_key: Mutex<Option<String>>,
    keys: Mutex<Vec<String>>,
    /// Files that wait for their job: id -> name.
    inbox: Mutex<BTreeMap<String, String>>,
    open: AtomicUsize,
}

struct Request {
    method: String,
    path: String,
    query: BTreeMap<String, String>,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

struct Reply {
    status: u16,
    kind: &'static str,
    body: Vec<u8>,
    download: bool,
}

impl Reply {
    fn json(status: u16, v: &Value) -> Self {
        Self {
            status,
            kind: "application/json",
            body: v.to_string().into_bytes(),
            download: false,
        }
    }
    fn file(kind: &'static str, body: &str) -> Self {
        Self {
            status: 200,
            kind,
            body: body.as_bytes().to_vec(),
            download: false,
        }
    }
}

pub fn serve(root: &Path, port: u16, open_browser: bool) -> Result<(), Fail> {
    super::private_dir(root)?;
    // One app per folder: two would write over each other's jobs.
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("lock"))
        .map_err(io_fail)?;
    // SAFETY: flock on a file that stays open until the app ends.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(Fail::new(
            "APP_ALREADY_OPEN",
            "Nexus app pehle se chal raha hai. Uska browser tab dekhein, ya usse band karke dobara chalayein",
        ));
    }
    let listener = TcpListener::bind(("127.0.0.1", port))
        .or_else(|_| TcpListener::bind(("127.0.0.1", 0)))
        .map_err(io_fail)?;
    let port = listener.local_addr().map_err(io_fail)?.port();
    let store = Arc::new(Store::open(root)?);
    for old in std::fs::read_dir(root.join("inbox"))
        .map_err(io_fail)?
        .flatten()
    {
        let _ = std::fs::remove_file(old.path());
    }
    agent::listen(store.clone())?;
    let first = random_hex()?;
    let link = format!("http://127.0.0.1:{port}/#{first}");
    println!("Nexus app khul gaya. Yeh link sirf ek baar chalta hai:\n{link}");
    let _ = std::io::stdout().flush();
    if open_browser {
        let _ = std::process::Command::new("xdg-open")
            .arg(&link)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
    let web = Arc::new(Web {
        store,
        port,
        first_key: Mutex::new(Some(first)),
        keys: Mutex::new(Vec::new()),
        inbox: Mutex::new(BTreeMap::new()),
        open: AtomicUsize::new(0),
    });
    for stream in listener.incoming().flatten() {
        let web = web.clone();
        if web.open.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            web.open.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        std::thread::spawn(move || {
            connection(&web, stream);
            web.open.fetch_sub(1, Ordering::SeqCst);
        });
    }
    drop(lock);
    Ok(())
}

fn connection(web: &Web, stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(20)));
    let _ = stream.set_nodelay(true);
    let Ok(mut out) = stream.try_clone() else {
        return;
    };
    let reply = match read_request(stream) {
        Ok(r) => route(web, &r).unwrap_or_else(|f| {
            let status = match f.code {
                "KEY_NEEDED" => 401,
                "HOST_NOT_ALLOWED" => 403,
                "JOB_UNKNOWN" | "UNSUPPORTED_OP" => 404,
                _ => 400,
            };
            Reply::json(
                status,
                &json!({"error": {"code": f.code, "message": f.message}}),
            )
        }),
        Err(f) => Reply::json(
            400,
            &json!({"error": {"code": f.code, "message": f.message}}),
        ),
    };
    let extra = if reply.download {
        "Content-Disposition: attachment\r\n"
    } else {
        ""
    };
    let head = format!(
        "HTTP/1.1 {} X\r\nContent-Type: {}; charset=utf-8\r\nContent-Length: {}\r\n{extra}\
         Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; \
         connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n\
         X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        reply.status,
        reply.kind,
        reply.body.len()
    );
    let _ = out.write_all(head.as_bytes());
    let _ = out.write_all(&reply.body);
}

fn decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn read_request(stream: TcpStream) -> Result<Request, Fail> {
    let bad = || Fail::new("MALFORMED_INPUT", "Bad request");
    let mut reader = BufReader::new(stream);
    let mut head = String::new();
    {
        let mut limited = (&mut reader).take(MAX_HEAD);
        loop {
            let before = head.len();
            limited.read_line(&mut head).map_err(|_| bad())?;
            if head.len() == before || !head.ends_with('\n') {
                return Err(bad());
            }
            if head[before..].trim().is_empty() {
                break;
            }
        }
    }
    let mut lines = head.lines();
    let mut first = lines.next().ok_or_else(bad)?.split(' ');
    let method = first.next().ok_or_else(bad)?.to_string();
    let target = first.next().ok_or_else(bad)?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let query = query
        .split('&')
        .filter_map(|p| p.split_once('='))
        .filter_map(|(k, v)| Some((k.to_string(), decode(v)?)))
        .collect();
    let headers: BTreeMap<String, String> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let length: usize = match headers.get("content-length") {
        Some(l) => l.parse().map_err(|_| bad())?,
        None => 0,
    };
    if length > MAX_FILE {
        return Err(Fail::new("FILE_TOO_BIG", "File 25 MB se badi hai"));
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).map_err(|_| bad())?;
    Ok(Request {
        method,
        path: decode(path).ok_or_else(bad)?,
        query,
        headers,
        body,
    })
}

fn route(web: &Web, r: &Request) -> Result<Reply, Fail> {
    let host = r.headers.get("host").map_or("", String::as_str);
    if host != format!("127.0.0.1:{}", web.port) && host != format!("localhost:{}", web.port) {
        return Err(Fail::new("HOST_NOT_ALLOWED", "Wrong address"));
    }
    match (r.method.as_str(), r.path.as_str()) {
        ("GET", "/") => return Ok(Reply::file("text/html", PAGE)),
        ("GET", "/page.css") => return Ok(Reply::file("text/css", STYLE)),
        ("GET", "/page.js") => return Ok(Reply::file("text/javascript", SCRIPT)),
        _ => {}
    }
    if let Some(origin) = r.headers.get("origin") {
        if *origin != format!("http://{host}") {
            return Err(Fail::new("HOST_NOT_ALLOWED", "Wrong page"));
        }
    }
    let key = r.headers.get("x-nexus-key").map_or("", String::as_str);
    let lock = |m: &Mutex<Vec<String>>| m.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if r.method == "POST" && r.path == "/api/enter" {
        let mut first = web.first_key.lock().unwrap_or_else(|e| e.into_inner());
        if !first.as_ref().is_some_and(|f| same_secret(f, key)) {
            return Err(Fail::new("KEY_NEEDED", "Yeh link chal chuka hai"));
        }
        *first = None;
        let new = random_hex()?;
        web.keys
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(new.clone());
        return Ok(Reply::json(200, &json!({"key": new})));
    }
    if !lock(&web.keys).iter().any(|k| same_secret(k, key)) {
        return Err(Fail::new(
            "KEY_NEEDED",
            "Nexus app ko terminal se dobara kholein",
        ));
    }
    let store = &web.store;
    let ok = || Ok(Reply::json(200, &json!({"ok": true})));
    let body = || -> Result<Value, Fail> {
        serde_json::from_slice(&r.body).map_err(|_| Fail::new("MALFORMED_INPUT", "Bad request"))
    };
    let parts: Vec<&str> = r.path.trim_start_matches('/').split('/').collect();
    match (r.method.as_str(), parts.as_slice()) {
        ("GET", ["api", "state"]) => {
            let since: u64 = r
                .query
                .get("since")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            store.wait(Duration::from_secs(15), |st| {
                (st.version != since).then_some(())
            });
            let agents = agent::profiles(store)
                .into_iter()
                .map(|p| json!(p.name))
                .collect();
            let st = store.lock();
            Ok(Reply::json(200, &store.page(&st, agents)))
        }
        ("POST", ["api", "files"]) => {
            let name = clean_name(r.query.get("name").map_or("", String::as_str))
                .map_err(|_| Fail::new("NAME_INVALID", "Is file ka naam badal kar dobara dein"))?;
            let id = random_hex()?;
            write_private(&store.root.join("inbox").join(&id), &r.body)?;
            let mut inbox = web.inbox.lock().unwrap_or_else(|e| e.into_inner());
            inbox.insert(id.clone(), name);
            Ok(Reply::json(200, &json!({"file": id})))
        }
        ("POST", ["api", "facts"]) => {
            let facts = serde_json::from_value(body()?)
                .map_err(|_| Fail::new("MALFORMED_INPUT", "Bad request"))?;
            store.save_facts(facts)?;
            ok()
        }
        ("POST", ["api", "jobs"]) => {
            let v = body()?;
            let task = v["task"].as_str().unwrap_or("").trim().to_string();
            if task.is_empty() || task.chars().count() > 20_000 {
                return Err(Fail::new("MALFORMED_INPUT", "Kaam likhein"));
            }
            let ids: Vec<&str> = v["files"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if ids.len() > MAX_FILES {
                return Err(Fail::new("FILE_TOO_BIG", "Ek kaam mein 20 files tak"));
            }
            let wanted = v["agent"].as_str().unwrap_or("");
            if !agent::profiles(store).iter().any(|p| p.name == wanted) {
                return Err(Fail::new(
                    "AGENT_NOT_FOUND",
                    "Koi AI agent nahi mila. Claude Code install karke usme apne account se login karein",
                ));
            }
            let mut files = Vec::new();
            {
                let inbox = web.inbox.lock().unwrap_or_else(|e| e.into_inner());
                for id in &ids {
                    let name = inbox
                        .get(*id)
                        .ok_or_else(|| Fail::new("FILE_UNKNOWN", "File dobara jodein"))?;
                    let bytes =
                        std::fs::read(store.root.join("inbox").join(id)).map_err(io_fail)?;
                    files.push((name.clone(), bytes));
                }
            }
            let first = v["planFirst"].as_bool() == Some(true);
            let id = store.create(task, files, wanted.into(), first)?;
            let mut inbox = web.inbox.lock().unwrap_or_else(|e| e.into_inner());
            for f in &ids {
                inbox.remove(*f);
                let _ = std::fs::remove_file(store.root.join("inbox").join(f));
            }
            drop(inbox);
            agent::start(store, &id)?;
            Ok(Reply::json(200, &json!({"job": id})))
        }
        ("POST", ["api", "stop"]) => {
            let ids: Vec<String> = store
                .lock()
                .jobs
                .values()
                .filter(|e| e.job.status.running())
                .map(|e| e.job.id.clone())
                .collect();
            for id in ids {
                stop(store, &id)?;
            }
            ok()
        }
        ("POST", ["api", "jobs", id, "stop"]) => {
            stop(store, id)?;
            ok()
        }
        ("POST", ["api", "jobs", id, "answer"]) => {
            steps::answer(store, id, &body()?)?;
            ok()
        }
        ("POST", ["api", "jobs", id, "approve"]) => {
            steps::approve(store, id)?;
            ok()
        }
        ("POST", ["api", "jobs", id, "say"]) => {
            let v = body()?;
            let text = v["text"].as_str().unwrap_or("").trim().to_string();
            if text.is_empty() || text.chars().count() > 5_000 {
                return Err(Fail::new("MALFORMED_INPUT", "Badlav likhein"));
            }
            let again = store.change(id, |e| {
                e.job.notes.push(text);
                let again = !e.job.status.running();
                if again {
                    e.job.status = Status::Planning;
                    e.job.message.clear();
                    e.job.ended_ms = None;
                    e.job
                        .steps
                        .retain(|s| s.state == super::job::StepState::Done);
                }
                Ok(again)
            })?;
            if again {
                agent::start(store, id)?;
            }
            ok()
        }
        ("DELETE", ["api", "jobs", id]) => {
            let mut st = store.lock();
            if st.entry(id)?.job.status.running() {
                return Err(Fail::new("JOB_RUNNING", "Pehle kaam rokein"));
            }
            st.jobs.remove(*id);
            drop(st);
            std::fs::remove_dir_all(store.job_dir(id)).map_err(io_fail)?;
            store.touch();
            ok()
        }
        ("GET", ["api", "jobs", id, "out", name]) => Ok(Reply {
            status: 200,
            kind: "application/octet-stream",
            body: steps::output(store, id, name)?,
            download: true,
        }),
        _ => Err(Fail::new("UNSUPPORTED_OP", "No such page")),
    }
}

fn stop(store: &Store, id: &str) -> Result<(), Fail> {
    store.change(id, |e| {
        if e.job.status.running() {
            e.job.status = Status::Stopped;
            e.job.ask = None;
            e.job.message = "Aapne roka".into();
            e.job.ended_ms = Some(now_ms());
            e.live.waiting.clear();
        }
        Ok(())
    })
}
