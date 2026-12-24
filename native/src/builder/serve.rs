//! The page and the two views of the app, on this machine only.
//!
//! Three addresses, so that the browser keeps them apart: the page (needs a
//! key, holds every button), the app as it is, and the app with the changes.
//! The app's own code runs in the views and cannot reach the page.

use super::compile::{self, quote, View};
use super::draft::{Draft, Op};
use super::project::Project;
use super::{agent, edit, io_fail, random_hex, same_secret, Fail};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const PAGE: &str = include_str!("page.html");
const STYLE: &str = include_str!("page.css");
const SCRIPT: &str = include_str!("page.js");
const GUEST: &str = include_str!("guest.js");
const MAX_HEAD: u64 = 32 * 1024;
const MAX_BODY: usize = 1024 * 1024;
const MAX_CONNECTIONS: usize = 128;
const MAX_CACHED: usize = 5_000;

#[derive(Debug, Clone, Serialize)]
pub struct Ask {
    pub id: u64,
    pub text: String,
    /// The clicked element as `edit::describe` gives it, or null.
    pub element: Value,
    pub answer: Option<String>,
}

pub struct State {
    pub draft: Draft,
    pub asks: Vec<Ask>,
    pub agents: usize,
}

/// (file, hash of its text) to the code made from it, for both views
type Made = HashMap<(String, u64), Arc<Vec<u8>>>;

pub struct Builder {
    state: Mutex<(u64, State)>,
    moved: Condvar,
    made: Mutex<Made>,
}

impl Builder {
    pub fn new(draft: Draft) -> Self {
        let state = State {
            draft,
            asks: Vec::new(),
            agents: 0,
        };
        Self {
            state: Mutex::new((1, state)),
            moved: Condvar::new(),
            made: Mutex::new(HashMap::new()),
        }
    }
    fn raw(&self) -> MutexGuard<'_, (u64, State)> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn lock(&self) -> Locked<'_> {
        Locked(self.raw())
    }
    pub fn change<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        let mut g = self.raw();
        let out = f(&mut g.1);
        g.0 += 1;
        drop(g);
        self.moved.notify_all();
        out
    }
    pub fn wait<T>(&self, how_long: Duration, f: impl Fn(&State) -> Option<T>) -> Option<T> {
        self.wait_count(how_long, |_, s| f(s))
    }
    fn wait_count<T>(&self, how_long: Duration, f: impl Fn(u64, &State) -> Option<T>) -> Option<T> {
        let end = Instant::now() + how_long;
        let mut g = self.raw();
        loop {
            if let Some(t) = f(g.0, &g.1) {
                return Some(t);
            }
            let left = end.checked_duration_since(Instant::now())?;
            g = self
                .moved
                .wait_timeout(g, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

pub struct Locked<'g>(MutexGuard<'g, (u64, State)>);
impl std::ops::Deref for Locked<'_> {
    type Target = State;
    fn deref(&self) -> &State {
        &self.0 .1
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Site {
    Page,
    /// The project as it is.
    Now,
    /// The project with the changes.
    Copy,
}

struct Web {
    b: Arc<Builder>,
    /// page, now, copy
    ports: [u16; 3],
    first_key: Mutex<Option<String>>,
    keys: Mutex<Vec<String>>,
    open: AtomicUsize,
}

struct Request {
    method: String,
    path: String,
    query: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

struct Reply {
    status: u16,
    kind: &'static str,
    body: Arc<Vec<u8>>,
    tag: Option<u64>,
}

impl Reply {
    fn new(kind: &'static str, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            kind,
            body: Arc::new(body.into()),
            tag: None,
        }
    }
    fn json(status: u16, v: &Value) -> Self {
        Self {
            status,
            ..Self::new("application/json", v.to_string())
        }
    }
}

pub fn run(dir: &Path, port: u16, open_browser: bool) -> Result<(), Fail> {
    let project = Project::open(dir)?;
    let state = agent::state_dir(&project)?;
    super::draft::private_dir(&state)?;
    let lock = std::fs::File::create(state.join("lock")).map_err(io_fail)?;
    // SAFETY: flock on a file that stays open until the builder ends.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(Fail::new(
            "BUILDER_ALREADY_OPEN",
            "Is project ka builder pehle se khula hai",
        ));
    }
    let b = Arc::new(Builder::new(Draft::open(project, &state)?));
    let bind = |p| TcpListener::bind(("127.0.0.1", p)).map_err(io_fail);
    let doors = [bind(port)?, bind(0)?, bind(0)?];
    let mut ports = [0; 3];
    for (p, d) in ports.iter_mut().zip(&doors) {
        *p = d.local_addr().map_err(io_fail)?.port();
    }
    agent::listen(b.clone(), &state)?;
    let first = random_hex()?;
    let link = format!("http://127.0.0.1:{}/#{first}", ports[0]);
    println!("Nexus builder khul gaya. Yeh link sirf ek baar chalta hai:\n{link}");
    let _ = std::io::stdout().flush();
    if open_browser {
        let _ = std::process::Command::new("xdg-open")
            .arg(&link)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
    let web = Arc::new(Web {
        b,
        ports,
        first_key: Mutex::new(Some(first)),
        keys: Mutex::new(Vec::new()),
        open: AtomicUsize::new(0),
    });
    std::thread::scope(|s| {
        for (door, site) in doors.iter().zip([Site::Page, Site::Now, Site::Copy]) {
            let web = web.clone();
            s.spawn(move || accept(&web, door, site));
        }
    });
    drop(lock);
    Ok(())
}

fn accept(web: &Arc<Web>, door: &TcpListener, site: Site) {
    for stream in door.incoming().flatten() {
        if web.open.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            web.open.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let web = web.clone();
        std::thread::spawn(move || {
            connection(&web, stream, site);
            web.open.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

/// A browser asks for many small files, so a connection serves them in turn.
fn connection(web: &Web, stream: TcpStream, site: Site) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(20)));
    let _ = stream.set_nodelay(true);
    let Ok(mut out) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    while let Some(asked) = read_request(&mut reader) {
        let (close, known, reply) = match asked {
            Err(f) => (true, None, Reply::json(400, &f.json())),
            Ok(r) => {
                let reply = answer(web, &r, site).unwrap_or_else(|f| {
                    let status = match f.code {
                        "KEY_NEEDED" => 401,
                        "HOST_NOT_ALLOWED" => 403,
                        "FILE_NOT_FOUND" | "UNSUPPORTED_OP" => 404,
                        _ => 400,
                    };
                    Reply::json(status, &f.json())
                });
                let known = r.headers.get("if-none-match").cloned();
                (false, known, reply)
            }
        };
        let tag = reply.tag.map(|t| format!("\"{t:x}\""));
        let same = tag.is_some() && known == tag;
        let policy = if site == Site::Page {
            format!(
                "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
                 frame-src http://127.0.0.1:{} http://127.0.0.1:{}; base-uri 'none'; \
                 form-action 'none'; frame-ancestors 'none'",
                web.ports[1], web.ports[2]
            )
        } else {
            format!("frame-ancestors http://127.0.0.1:{}", web.ports[0])
        };
        let head = format!(
            "HTTP/1.1 {} X\r\nContent-Type: {}\r\nContent-Length: {}\r\n{}\
             Content-Security-Policy: {policy}\r\nX-Content-Type-Options: nosniff\r\n\
             Referrer-Policy: no-referrer\r\nCross-Origin-Resource-Policy: same-origin\r\n\
             Cache-Control: no-cache\r\nConnection: {}\r\n\r\n",
            if same { 304 } else { reply.status },
            reply.kind,
            if same { 0 } else { reply.body.len() },
            tag.map_or(String::new(), |t| format!("ETag: {t}\r\n")),
            if close { "close" } else { "keep-alive" },
        );
        let mut all = head.into_bytes();
        if !same {
            all.extend_from_slice(&reply.body);
        }
        if out.write_all(&all).is_err() || close {
            return;
        }
    }
}

fn decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            out.push(u8::from_str_radix(s.get(i + 1..i + 3)?, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// None when the other side is done.
fn read_request(reader: &mut BufReader<TcpStream>) -> Option<Result<Request, Fail>> {
    let bad = || Fail::new("MALFORMED_INPUT", "Bad request");
    let mut head = String::new();
    {
        let mut limited = reader.take(MAX_HEAD);
        loop {
            let before = head.len();
            match limited.read_line(&mut head) {
                Ok(0) | Err(_) if before == 0 => return None,
                Ok(_) if head.ends_with('\n') => {}
                _ => return Some(Err(bad())),
            }
            if head[before..].trim().is_empty() {
                break;
            }
        }
    }
    let mut read = || -> Result<Request, Fail> {
        let mut lines = head.lines();
        let mut first = lines.next().ok_or_else(bad)?.split(' ');
        let method = first.next().ok_or_else(bad)?.to_string();
        let target = first.next().ok_or_else(bad)?;
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let headers: BTreeMap<String, String> = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
            .collect();
        if headers.contains_key("transfer-encoding") {
            return Err(bad());
        }
        let length: usize = match headers.get("content-length") {
            Some(l) => l.parse().map_err(|_| bad())?,
            None => 0,
        };
        if length > MAX_BODY {
            return Err(bad());
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).map_err(|_| bad())?;
        Ok(Request {
            method,
            path: decode(path).ok_or_else(bad)?,
            query: query.to_string(),
            headers,
            body,
        })
    };
    Some(read())
}

fn answer(web: &Web, r: &Request, site: Site) -> Result<Reply, Fail> {
    // Another web page can point a name of its own at this machine; the
    // address that the browser believes it is on tells them apart.
    let port = web.ports[site as usize];
    if r.headers.get("host").map(String::as_str) != Some(&format!("127.0.0.1:{port}")) {
        return Err(Fail::new("HOST_NOT_ALLOWED", "Wrong address"));
    }
    if site == Site::Page {
        page(web, r, port)
    } else if r.method == "GET" {
        view(web, r, site == Site::Copy)
    } else {
        // The sample's own server calls belong to a later stage.
        Err(Fail::new("UNSUPPORTED_OP", "Only files are served here"))
    }
}

// ---- the views

fn hash(b: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    b.hash(&mut h);
    h.finish()
}

fn mime(file: &str) -> &'static str {
    match file.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "mp4" => "video/mp4",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn view(web: &Web, r: &Request, copy: bool) -> Result<Reply, Fail> {
    const JS: &str = "text/javascript; charset=utf-8";
    let file = r.path.trim_start_matches('/');
    if file == "@nexus/guest.js" {
        let home = format!("http://127.0.0.1:{}", web.ports[0]);
        let code = GUEST.replace("\"__NEXUS_PAGE__\"", &quote(&home));
        return Ok(Reply::new(JS, code));
    }
    // The browser's address of a file, as another file imports it.
    let url = format!("/{}", super::project::encode(file));
    match r.query.as_str() {
        "nx-css" => {
            // A real link keeps `url()` and `@import` inside the file right.
            let code = format!(
                "const l=document.createElement(\"link\");l.rel=\"stylesheet\";l.href={};\
                 const d=new Promise((k)=>{{l.onload=l.onerror=k}});document.head.append(l);await d;",
                quote(&url)
            );
            return Ok(Reply::new(JS, code));
        }
        "nx-asset" => return Ok(Reply::new(JS, format!("export default {};", quote(&url)))),
        _ => {}
    }
    let state = web.b.lock();
    let text = |f: &str| {
        if copy {
            state.draft.read(f)
        } else {
            state.draft.project.read(f)
        }
    };
    let code = [".jsx", ".tsx", ".ts", ".js", ".mjs", ".cjs"]
        .iter()
        .any(|e| file.ends_with(e));
    if r.query == "nx-json" {
        let v: Value = serde_json::from_str(&text(file)?)
            .map_err(|_| Fail::new("SYNTAX_ERROR", format!("{file}: JSON sahi nahi")))?;
        return Ok(Reply::new(JS, format!("export default {v};")));
    }
    if code {
        if let Ok(src) = text(file) {
            let key = (file.to_string(), hash(src.as_bytes()));
            drop(state);
            return script(web, key, &src);
        }
    }
    if file.ends_with(".css") {
        let mut made = Reply::new(mime(file), text(file)?);
        made.tag = Some(hash(&made.body));
        return Ok(made);
    }
    let project = &state.draft.project;
    let name = file.rsplit('/').next().unwrap_or("");
    if !file.is_empty() && file != "index.html" {
        let found = project
            .bytes(file)
            .or_else(|_| project.bytes(&format!("public/{file}")));
        if found.is_ok() || name.contains('.') {
            return Ok(Reply::new(mime(file), found?));
        }
    }
    // Every other address is the app's own page: it routes by itself.
    let html = project.read("index.html")?;
    let guest = "<script type=\"module\" src=\"/@nexus/guest.js\"></script>";
    let html = match html.find("<head>") {
        Some(i) => format!("{}{guest}{}", &html[..i + 6], &html[i + 6..]),
        None => format!("{guest}{html}"),
    };
    Ok(Reply::new("text/html; charset=utf-8", html))
}

fn script(web: &Web, key: (String, u64), src: &str) -> Result<Reply, Fail> {
    let made = || web.b.made.lock().unwrap_or_else(|e| e.into_inner());
    let package = key.0.contains("node_modules/");
    let cached = made().get(&key).cloned();
    let body = match cached {
        Some(b) => b,
        None => {
            let project = {
                let s = web.b.lock();
                Project::open(s.draft.project.root())?
            };
            let commonjs = project.commonjs(&key.0);
            let mut to = |spec: &str| project.resolve(spec, &key.0, commonjs);
            let v = View {
                file: &key.0,
                mark: !package,
                package,
            };
            let result = if commonjs {
                compile::commonjs(src, &v, &mut to)
            } else {
                compile::module(src, &v, &mut to)
            };
            let code = result.unwrap_or_else(|f| {
                // Shown to the person instead of a page that stays empty.
                format!(
                    "globalThis.__nexusFail?.({});throw new Error({});",
                    json!({"code": f.code, "message": f.message, "file": key.0}),
                    quote(&format!("{}: {}", key.0, f.message))
                )
            });
            let b = Arc::new(code.into_bytes());
            let mut m = made();
            if m.len() >= MAX_CACHED {
                m.clear();
            }
            m.insert(key.clone(), b.clone());
            b
        }
    };
    Ok(Reply {
        status: 200,
        kind: "text/javascript; charset=utf-8",
        tag: Some(hash(&body)),
        body,
    })
}

// ---- the page

/// The lines that differ, with their place, for the person to read.
fn difference(before: &str, after: &str) -> Value {
    let (a, b): (Vec<_>, Vec<_>) = (before.lines().collect(), after.lines().collect());
    let top = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let end = a[top..]
        .iter()
        .rev()
        .zip(b[top..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    json!({"line": top + 1, "before": a[top..a.len() - end], "after": b[top..b.len() - end]})
}

fn page_state(web: &Web, n: u64, s: &State) -> Value {
    let changes: Vec<Value> = s
        .draft
        .changes()
        .iter()
        .map(|c| {
            let mut v = difference(&c.before, &c.after);
            v["file"] = json!(c.file);
            v["ask"] = json!(c.ask);
            v
        })
        .collect();
    json!({
        "count": n, "version": s.draft.version(), "changes": changes, "asks": s.asks,
        "agent": s.agents > 0, "canTakeBack": s.draft.can_take_back(),
        "project": s.draft.project.root().file_name().map(|n| n.to_string_lossy()),
        "now": format!("http://127.0.0.1:{}", web.ports[1]),
        "copy": format!("http://127.0.0.1:{}", web.ports[2]),
    })
}

fn page(web: &Web, r: &Request, port: u16) -> Result<Reply, Fail> {
    match (r.method.as_str(), r.path.as_str()) {
        ("GET", "/") => return Ok(Reply::new("text/html; charset=utf-8", PAGE)),
        ("GET", "/page.css") => return Ok(Reply::new("text/css; charset=utf-8", STYLE)),
        ("GET", "/page.js") => return Ok(Reply::new("text/javascript; charset=utf-8", SCRIPT)),
        _ => {}
    }
    if let Some(o) = r.headers.get("origin") {
        if *o != format!("http://127.0.0.1:{port}") {
            return Err(Fail::new("HOST_NOT_ALLOWED", "Wrong page"));
        }
    }
    let key = r.headers.get("x-nexus-key").map_or("", String::as_str);
    if r.method == "POST" && r.path == "/api/enter" {
        let mut first = web.first_key.lock().unwrap_or_else(|e| e.into_inner());
        if !first.as_ref().is_some_and(|f| same_secret(f, key)) {
            return Err(Fail::new("KEY_NEEDED", "Yeh link chal chuka hai"));
        }
        let new = random_hex()?;
        *first = None;
        let mut keys = web.keys.lock().unwrap_or_else(|e| e.into_inner());
        keys.push(new.clone());
        return Ok(Reply::json(200, &json!({"key": new})));
    }
    {
        let keys = web.keys.lock().unwrap_or_else(|e| e.into_inner());
        if !keys.iter().any(|k| same_secret(k, key)) {
            return Err(Fail::new(
                "KEY_NEEDED",
                "Builder ko terminal se dobara kholein",
            ));
        }
    }
    let body = || -> Result<Value, Fail> {
        serde_json::from_slice(&r.body).map_err(|_| Fail::new("MALFORMED_INPUT", "Bad request"))
    };
    let b = &web.b;
    let ok = Ok(Reply::json(200, &json!({"ok": true})));
    match (r.method.as_str(), r.path.as_str()) {
        ("GET", "/api/state") => {
            let since: u64 = r
                .query
                .strip_prefix("since=")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let seen = b.wait_count(Duration::from_secs(15), |n, s| {
                (n != since).then(|| page_state(web, n, s))
            });
            let g = b.raw();
            Ok(Reply::json(
                200,
                &seen.unwrap_or_else(|| page_state(web, g.0, &g.1)),
            ))
        }
        ("POST", "/api/look") => {
            let v = body()?;
            let (file, at) = place(&v)?;
            let s = b.lock();
            s.draft.project.editable(file)?;
            Ok(Reply::json(
                200,
                &edit::describe(&s.draft.read(file)?, file, at)?,
            ))
        }
        ("POST", "/api/change") => {
            let v = body()?;
            let file = v["file"].as_str().unwrap_or("");
            let op: Op = serde_json::from_value(v["change"].clone())
                .map_err(|_| Fail::new("MALFORMED_INPUT", "Bad request"))?;
            b.change(|s| s.draft.change(file, &op, None))?;
            ok
        }
        ("POST", "/api/ask") => {
            let v = body()?;
            let text = v["text"].as_str().unwrap_or("").trim();
            if text.is_empty() || text.chars().count() > 4_000 {
                return Err(Fail::new("MALFORMED_INPUT", "Badlaav likhein"));
            }
            b.change(|s| {
                let element = match place(&v) {
                    Ok((file, at)) => {
                        s.draft.project.editable(file)?;
                        edit::describe(&s.draft.read(file)?, file, at)?
                    }
                    Err(_) => Value::Null,
                };
                let id = s.asks.last().map_or(1, |a| a.id + 1);
                s.asks.push(Ask {
                    id,
                    text: text.into(),
                    element,
                    answer: None,
                });
                Ok::<_, Fail>(())
            })?;
            ok
        }
        ("POST", "/api/cancel") => {
            b.change(|s| {
                for a in s.asks.iter_mut().filter(|a| a.answer.is_none()) {
                    a.answer = Some("Aapne roka".into());
                }
            });
            ok
        }
        ("POST", "/api/undo") => b.change(|s| s.draft.undo()).and(ok),
        ("POST", "/api/drop") => b.change(|s| s.draft.drop_all()).and(ok),
        ("POST", "/api/accept") => {
            let seen = body()?["version"].as_u64().unwrap_or(0);
            b.change(|s| {
                if s.asks.iter().any(|a| a.answer.is_none()) {
                    return Err(Fail::new(
                        "ASK_OPEN",
                        "AI abhi kaam kar raha hai, pehle use poora hone dein ya rokein",
                    ));
                }
                s.draft.accept(seen)
            })
            .and(ok)
        }
        ("POST", "/api/take-back") => b.change(|s| s.draft.take_back()).and(ok),
        _ => Err(Fail::new("UNSUPPORTED_OP", "No such page")),
    }
}

/// `src/App.jsx:12:6` to its file and place.
fn place(v: &Value) -> Result<(&str, &str), Fail> {
    let bad = || {
        Fail::new(
            "MALFORMED_INPUT",
            "Pehle app mein kisi hisse par click karein",
        )
    };
    let s = v["place"].as_str().ok_or_else(bad)?;
    let (rest, _) = s.rsplit_once(':').ok_or_else(bad)?;
    let (file, _) = rest.rsplit_once(':').ok_or_else(bad)?;
    Ok((file, &s[file.len() + 1..]))
}
