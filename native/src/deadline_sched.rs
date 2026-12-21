//! Bet 9 deadline compiler, scheduler hook (BROWSER-GOAL §3.2 / §3.9).
//!
//! `deadline_run` blocks the engine until T. This module arms a compiled
//! plan instead: `deadline_arm` returns at once with an arm id and a
//! background thread waits and fires; `deadline_status` reports
//! `pending | fired | guard_failed | missed | cancelled | error` with the
//! same report fields `deadline_run` returns; `deadline_cancel` stops it.
//!
//! Two trigger kinds:
//! - `clock` (default): sleep coarsely on the wall clock until a few
//!   seconds before T, then hand over to `deadline::run`, which probes the
//!   server clock, evaluates the live guards and fires precisely.
//! - `ws` (wire-first, lever 1): listen on a loopback WebSocket and fire
//!   on the first text frame whose JSON matches every predicate clause,
//!   still gated by the plan's live-state guards (`deadline::fire_now`).
//!   The listening window ends at T + margin (then `missed`). One matching
//!   frame is evaluated once: a failed guard is terminal (`guard_failed`).
//! - `sse` / `ndjson` (wire-first over plain HTTP/1.1): GET a loopback
//!   `http://` stream (`text/event-stream` events joined from `data:`
//!   lines, or one JSON value per line), chunked or close-delimited, and
//!   apply the same clauses, live-guard-before-fire rule and window as
//!   `ws`. Lines are bounded (MAX_STREAM_LINE); a longer one is a
//!   protocol error, never a match.
//!
//! Bounds: at most MAX_ARMED pending arms, T within 24 h (enforced by
//! `deadline::compile`). Arms live in this process only: if the process
//! exits, pending arms never fire (threads die with it; nothing is
//! persisted, so a restart cannot replay a stale fire).

use crate::deadline::{self, DeadlineError, Plan};
use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const MAX_ARMED: usize = 16;
const MAX_TRACKED: usize = 64;
/// Hand over to `deadline::run` this long before T (local wall clock).
const PREWAIT_LEAD_MS: u64 = 3_000;
const POLL: Duration = Duration::from_millis(25);
const IO_TIMEOUT: Duration = Duration::from_millis(2_000);
const CANCEL_WAIT: Duration = Duration::from_millis(3_000);
const MAX_CLAUSES: usize = 8;
const MAX_WS_MESSAGE: usize = 64 * 1024;
const MAX_HANDSHAKE: usize = 8 * 1024;
const MAX_STREAM_LINE: usize = 64 * 1024;
const MAX_CHUNK_LINE: usize = 128;
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

fn derr(code: &'static str, message: impl Into<String>) -> DeadlineError {
    DeadlineError {
        code,
        message: message.into(),
    }
}

// -------------------------------------------------------------- trigger

#[derive(Clone, Debug, PartialEq)]
enum Cmp {
    Equals,
    Gte,
    Lte,
}

#[derive(Clone, Debug, PartialEq)]
struct Clause {
    field: String,
    cmp: Cmp,
    value: Value,
}

#[derive(Clone, Debug, PartialEq)]
struct WsTrigger {
    addr: SocketAddr,
    host_header: String,
    path: String,
    clauses: Vec<Clause>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum StreamFormat {
    Sse,
    Ndjson,
}

#[derive(Clone, Debug, PartialEq)]
struct StreamTrigger {
    format: StreamFormat,
    addr: SocketAddr,
    host_header: String,
    path: String,
    clauses: Vec<Clause>,
}

#[derive(Clone, Debug, PartialEq)]
enum Trigger {
    Clock,
    Ws(WsTrigger),
    Stream(StreamTrigger),
}

impl Trigger {
    fn kind(&self) -> &'static str {
        match self {
            Trigger::Clock => "clock",
            Trigger::Ws(_) => "ws",
            Trigger::Stream(t) => match t.format {
                StreamFormat::Sse => "sse",
                StreamFormat::Ndjson => "ndjson",
            },
        }
    }
}

fn parse_clause(v: &Value, what: &str) -> Result<Clause, DeadlineError> {
    let o = v
        .as_object()
        .ok_or_else(|| derr("MALFORMED_INPUT", format!("{what} must be an object")))?;
    if let Some(k) = o
        .keys()
        .find(|k| !matches!(k.as_str(), "field" | "equals" | "gte" | "lte"))
    {
        return Err(derr(
            "MALFORMED_INPUT",
            format!("{what}: unknown key {k:?}"),
        ));
    }
    let field = o
        .get("field")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .ok_or_else(|| derr("MISSING_PARAM", format!("{what} requires \"field\"")))?
        .to_string();
    let mut found = Vec::new();
    for (k, cmp) in [
        ("equals", Cmp::Equals),
        ("gte", Cmp::Gte),
        ("lte", Cmp::Lte),
    ] {
        if let Some(val) = o.get(k) {
            found.push((cmp, val.clone()));
        }
    }
    if found.len() != 1 {
        return Err(derr(
            "MALFORMED_INPUT",
            format!("{what} needs exactly one of \"equals\", \"gte\", \"lte\""),
        ));
    }
    let (cmp, value) = found.remove(0);
    if cmp != Cmp::Equals && !value.is_number() {
        return Err(derr(
            "MALFORMED_INPUT",
            format!("{what}: gte/lte take a number"),
        ));
    }
    Ok(Clause { field, cmp, value })
}

/// `{"kind":"ws","url":"ws://127.0.0.1:p/feed","match":[clause..]}`;
/// absent or `{"kind":"clock"}` is the clock trigger. Loopback only.
fn parse_trigger(v: Option<&Value>) -> Result<Trigger, DeadlineError> {
    let Some(v) = v.filter(|v| !v.is_null()) else {
        return Ok(Trigger::Clock);
    };
    let o = v
        .as_object()
        .ok_or_else(|| derr("MALFORMED_INPUT", "trigger must be an object"))?;
    if let Some(k) = o
        .keys()
        .find(|k| !matches!(k.as_str(), "kind" | "url" | "match"))
    {
        return Err(derr(
            "MALFORMED_INPUT",
            format!("trigger: unknown key {k:?}"),
        ));
    }
    match o.get("kind").and_then(Value::as_str) {
        Some("clock") if o.len() == 1 => Ok(Trigger::Clock),
        Some(kind @ ("ws" | "sse" | "ndjson")) => {
            let scheme = if kind == "ws" { "ws" } else { "http" };
            let (addr, host_header, path) = parse_loopback_url(o, kind, scheme)?;
            let clauses = match o.get("match") {
                Some(Value::Array(a)) if !a.is_empty() && a.len() <= MAX_CLAUSES => a
                    .iter()
                    .enumerate()
                    .map(|(i, c)| parse_clause(c, &format!("trigger.match[{i}]")))
                    .collect::<Result<Vec<_>, _>>()?,
                _ => {
                    return Err(derr(
                        "MALFORMED_INPUT",
                        format!("{kind} trigger needs \"match\": 1..={MAX_CLAUSES} clauses"),
                    ))
                }
            };
            let format = match kind {
                "ws" => {
                    return Ok(Trigger::Ws(WsTrigger {
                        addr,
                        host_header,
                        path,
                        clauses,
                    }))
                }
                "sse" => StreamFormat::Sse,
                _ => StreamFormat::Ndjson,
            };
            Ok(Trigger::Stream(StreamTrigger {
                format,
                addr,
                host_header,
                path,
                clauses,
            }))
        }
        _ => Err(derr(
            "MALFORMED_INPUT",
            "trigger.kind must be \"clock\", \"ws\", \"sse\" or \"ndjson\"",
        )),
    }
}

/// Loopback-only trigger URL with the given scheme; no credentials or
/// fragment. Returns the socket address, Host header and request path.
fn parse_loopback_url(
    o: &Map<String, Value>,
    kind: &str,
    scheme: &str,
) -> Result<(SocketAddr, String, String), DeadlineError> {
    let raw = o
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| derr("MISSING_PARAM", format!("{kind} trigger requires \"url\"")))?;
    let u =
        url::Url::parse(raw).map_err(|_| derr("INVALID_URL", "trigger url is not a valid URL"))?;
    if u.scheme() != scheme {
        return Err(derr(
            "TARGET_NOT_LOOPBACK",
            format!("{kind} trigger url scheme must be {scheme} (loopback fixture)"),
        ));
    }
    if !u.username().is_empty() || u.password().is_some() || u.fragment().is_some() {
        return Err(derr(
            "INVALID_URL",
            "trigger url must not carry credentials",
        ));
    }
    let host = u
        .host_str()
        .ok_or_else(|| derr("INVALID_URL", "trigger url has no host"))?;
    let port = u
        .port_or_known_default()
        .ok_or_else(|| derr("INVALID_URL", "trigger url has no port"))?;
    let (addr, host_header) = deadline::parse_target(&format!("http://{host}:{port}"))?;
    let mut path = u.path().to_string();
    if let Some(q) = u.query() {
        path = format!("{path}?{q}");
    }
    let path = deadline::check_path(&path, "trigger url path")?;
    Ok((addr, host_header, path))
}

fn pick<'a>(v: &'a Value, field: &str) -> Option<&'a Value> {
    if field.starts_with('/') {
        v.pointer(field)
    } else {
        v.get(field)
    }
}

/// Every clause must hold on the frame's JSON; non-JSON never matches.
fn frame_matches(clauses: &[Clause], payload: &[u8]) -> bool {
    let Ok(v) = serde_json::from_slice::<Value>(payload) else {
        return false;
    };
    clauses.iter().all(|c| match (pick(&v, &c.field), &c.cmp) {
        (Some(got), Cmp::Equals) => got == &c.value,
        (Some(got), Cmp::Gte) => {
            matches!((got.as_f64(), c.value.as_f64()), (Some(a), Some(b)) if a >= b)
        }
        (Some(got), Cmp::Lte) => {
            matches!((got.as_f64(), c.value.as_f64()), (Some(a), Some(b)) if a <= b)
        }
        (None, _) => false,
    })
}

// ------------------------------------------------------------ websocket

fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn ws_accept(key: &str) -> String {
    let d = digest::digest(
        &digest::SHA1_FOR_LEGACY_USE_ONLY,
        format!("{key}{WS_GUID}").as_bytes(),
    );
    base64(d.as_ref())
}

#[derive(Debug)]
struct Frame {
    fin: bool,
    opcode: u8,
    payload: Vec<u8>,
}

/// Parse one server frame from the front of `buf`; returns the frame and
/// the bytes consumed, or None if more bytes are needed. Server frames
/// must be unmasked (RFC 6455 §5.1); a masked one is a protocol error.
fn parse_frame(buf: &[u8]) -> Result<Option<(Frame, usize)>, DeadlineError> {
    let proto = |m: &str| derr("TRIGGER_PROTOCOL", m.to_string());
    if buf.len() < 2 {
        return Ok(None);
    }
    let (b0, b1) = (buf[0], buf[1]);
    if b0 & 0x70 != 0 {
        return Err(proto("reserved bits set"));
    }
    if b1 & 0x80 != 0 {
        return Err(proto("server frame is masked"));
    }
    let opcode = b0 & 0x0f;
    let (len, head) = match b1 & 0x7f {
        126 => {
            if buf.len() < 4 {
                return Ok(None);
            }
            (u16::from_be_bytes([buf[2], buf[3]]) as u64, 4)
        }
        127 => {
            if buf.len() < 10 {
                return Ok(None);
            }
            let mut a = [0u8; 8];
            a.copy_from_slice(&buf[2..10]);
            (u64::from_be_bytes(a), 10)
        }
        n => (n as u64, 2),
    };
    if len > MAX_WS_MESSAGE as u64 {
        return Err(proto("frame too large"));
    }
    if opcode >= 8 && (len > 125 || b0 & 0x80 == 0) {
        return Err(proto("bad control frame"));
    }
    let total = head + len as usize;
    if buf.len() < total {
        return Ok(None);
    }
    Ok(Some((
        Frame {
            fin: b0 & 0x80 != 0,
            opcode,
            payload: buf[head..total].to_vec(),
        },
        total,
    )))
}

fn random_bytes<const N: usize>() -> Result<[u8; N], DeadlineError> {
    let mut b = [0u8; N];
    SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| derr("INTERNAL", "random source failed"))?;
    Ok(b)
}

/// Client frames are masked (RFC 6455 §5.3).
fn client_frame(opcode: u8, payload: &[u8]) -> Result<Vec<u8>, DeadlineError> {
    let mask: [u8; 4] = random_bytes()?;
    let mut out = vec![0x80 | opcode, 0x80 | payload.len().min(125) as u8];
    out.extend_from_slice(&mask);
    out.extend(
        payload
            .iter()
            .take(125)
            .enumerate()
            .map(|(i, b)| b ^ mask[i % 4]),
    );
    Ok(out)
}

/// Open the WebSocket; returns the stream and any bytes the server sent
/// after the 101 head.
fn ws_connect(t: &WsTrigger) -> Result<(TcpStream, Vec<u8>), DeadlineError> {
    let hs = |m: &str| derr("TRIGGER_HANDSHAKE_FAILED", m.to_string());
    let mut s = TcpStream::connect_timeout(&t.addr, IO_TIMEOUT)
        .map_err(|_| derr("TRIGGER_CONNECT_FAILED", "could not connect to trigger"))?;
    let _ = s.set_nodelay(true);
    let _ = s.set_read_timeout(Some(IO_TIMEOUT));
    let _ = s.set_write_timeout(Some(IO_TIMEOUT));
    let key = base64(&random_bytes::<16>()?);
    let req = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n",
        t.path, t.host_header
    );
    s.write_all(req.as_bytes())
        .map_err(|_| hs("handshake write failed"))?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    let end = loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p;
        }
        if buf.len() > MAX_HANDSHAKE {
            return Err(hs("handshake response too large"));
        }
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => return Err(hs("handshake read failed")),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buf[..end]).to_string();
    let mut lines = head.lines();
    let status_ok = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .is_some_and(|c| c == "101");
    let accept = lines.find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case("sec-websocket-accept")
            .then(|| v.trim().to_string())
    });
    if !status_ok || accept.as_deref() != Some(ws_accept(&key).as_str()) {
        return Err(hs("server did not accept the WebSocket upgrade"));
    }
    Ok((s, buf[end + 4..].to_vec()))
}

/// Listen until a matching text frame (then guards + fire), cancel, the
/// window end (`TRIGGER_WINDOW_ELAPSED`) or the stream closing.
fn ws_wait_and_fire(plan: &Plan, t: &WsTrigger, stop: &AtomicBool) -> Result<Value, DeadlineError> {
    let end_ms = plan.window_end_ms();
    let (mut s, mut buf) = ws_connect(t)?;
    let _ = s.set_read_timeout(Some(POLL));
    let mut arrival = deadline::mono_us();
    let mut msg: Vec<u8> = Vec::new();
    let mut msg_text = false;
    let mut frames = 0u64;
    let mut chunk = [0u8; 8192];
    loop {
        while let Some((f, used)) = parse_frame(&buf)? {
            buf.drain(..used);
            match f.opcode {
                0x8 => return Err(derr("TRIGGER_STREAM_CLOSED", "trigger stream closed")),
                0x9 => {
                    let _ = s.write_all(&client_frame(0xA, &f.payload)?);
                }
                0xA => {}
                0x0..=0x2 => {
                    if f.opcode != 0 {
                        msg.clear();
                        msg_text = f.opcode == 0x1;
                    }
                    if msg.len() + f.payload.len() > MAX_WS_MESSAGE {
                        return Err(derr("TRIGGER_PROTOCOL", "message too large"));
                    }
                    msg.extend_from_slice(&f.payload);
                    if f.fin {
                        frames += 1;
                        if msg_text && frame_matches(&t.clauses, &msg) {
                            if stop.load(Ordering::SeqCst) {
                                return Err(derr("INTERRUPTED", "cancelled; nothing fired"));
                            }
                            let mut r = deadline::fire_now(plan, arrival, stop)?;
                            r["framesSeen"] = json!(frames);
                            return Ok(r);
                        }
                        msg.clear();
                    }
                }
                _ => return Err(derr("TRIGGER_PROTOCOL", "unknown opcode")),
            }
        }
        if stop.load(Ordering::SeqCst) {
            return Err(derr("INTERRUPTED", "deadline arm cancelled; nothing fired"));
        }
        if deadline::wall_ms() >= end_ms {
            return Err(derr(
                "TRIGGER_WINDOW_ELAPSED",
                format!("no matching frame by T + margin ({frames} frames seen); nothing fired"),
            ));
        }
        match s.read(&mut chunk) {
            Ok(0) => return Err(derr("TRIGGER_STREAM_CLOSED", "trigger stream closed")),
            Ok(n) => {
                arrival = deadline::mono_us();
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > MAX_WS_MESSAGE + 16 {
                    return Err(derr("TRIGGER_PROTOCOL", "frame too large"));
                }
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return Err(derr("TRIGGER_STREAM_CLOSED", "trigger read failed")),
        }
    }
}

// ------------------------------------------------- http stream (sse/ndjson)

fn proto(m: &str) -> DeadlineError {
    derr("TRIGGER_PROTOCOL", m.to_string())
}

/// Incremental `Transfer-Encoding: chunked` decoder (trailers ignored).
#[derive(Default)]
struct Dechunk {
    left: usize,
    crlf: bool,
    done: bool,
}

impl Dechunk {
    /// Moves decoded bytes from `raw` to `out`; `Ok(true)` once the
    /// terminal zero-size chunk has been read.
    fn feed(&mut self, raw: &mut Vec<u8>, out: &mut Vec<u8>) -> Result<bool, DeadlineError> {
        loop {
            if self.done {
                return Ok(true);
            }
            if self.left > 0 {
                if raw.is_empty() {
                    return Ok(false);
                }
                let n = self.left.min(raw.len());
                out.extend_from_slice(&raw[..n]);
                raw.drain(..n);
                self.left -= n;
                self.crlf = self.left == 0;
            } else if self.crlf {
                if raw.len() < 2 {
                    return Ok(false);
                }
                if &raw[..2] != b"\r\n" {
                    return Err(proto("bad chunk terminator"));
                }
                raw.drain(..2);
                self.crlf = false;
            } else {
                let Some(p) = raw.windows(2).position(|w| w == b"\r\n") else {
                    if raw.len() > MAX_CHUNK_LINE {
                        return Err(proto("chunk size line too long"));
                    }
                    return Ok(false);
                };
                if p > MAX_CHUNK_LINE {
                    return Err(proto("chunk size line too long"));
                }
                let line =
                    std::str::from_utf8(&raw[..p]).map_err(|_| proto("bad chunk size line"))?;
                let hex = line.split(';').next().unwrap_or("").trim();
                if hex.is_empty() || hex.len() > 8 {
                    return Err(proto("bad chunk size"));
                }
                let size = usize::from_str_radix(hex, 16).map_err(|_| proto("bad chunk size"))?;
                raw.drain(..p + 2);
                if size == 0 {
                    self.done = true;
                } else {
                    self.left = size;
                }
            }
        }
    }
}

/// Splits the decoded body into messages: one SSE event (its `data:`
/// lines joined with `\n`) or one non-blank NDJSON line.
struct LineDecoder {
    format: StreamFormat,
    body: Vec<u8>,
    data: Vec<u8>,
    has_data: bool,
}

impl LineDecoder {
    fn new(format: StreamFormat) -> Self {
        LineDecoder {
            format,
            body: Vec::new(),
            data: Vec::new(),
            has_data: false,
        }
    }

    fn next_message(&mut self) -> Result<Option<Vec<u8>>, DeadlineError> {
        loop {
            let Some(p) = self.body.iter().position(|&b| b == b'\n') else {
                if self.body.len() > MAX_STREAM_LINE {
                    return Err(proto("stream line too long"));
                }
                return Ok(None);
            };
            if p > MAX_STREAM_LINE {
                return Err(proto("stream line too long"));
            }
            let mut line: Vec<u8> = self.body.drain(..=p).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            match self.format {
                StreamFormat::Ndjson => {
                    if !line.iter().all(u8::is_ascii_whitespace) {
                        return Ok(Some(line));
                    }
                }
                StreamFormat::Sse => {
                    if line.is_empty() {
                        if self.has_data {
                            self.has_data = false;
                            let mut d = std::mem::take(&mut self.data);
                            d.pop();
                            return Ok(Some(d));
                        }
                        continue;
                    }
                    if line[0] == b':' {
                        continue;
                    }
                    let (name, val) = match line.iter().position(|&b| b == b':') {
                        Some(i) => {
                            let v = &line[i + 1..];
                            (&line[..i], v.strip_prefix(b" ").unwrap_or(v))
                        }
                        None => (&line[..], &[][..]),
                    };
                    if name == b"data" {
                        if self.data.len() + val.len() + 1 > MAX_WS_MESSAGE {
                            return Err(proto("event too large"));
                        }
                        self.data.extend_from_slice(val);
                        self.data.push(b'\n');
                        self.has_data = true;
                    }
                }
            }
        }
    }
}

/// GET the stream; returns the socket, body bytes already read and
/// whether the body is chunked. Requires `200`; SSE also requires
/// `text/event-stream` (a wrong endpoint fails closed).
fn stream_connect(t: &StreamTrigger) -> Result<(TcpStream, Vec<u8>, bool), DeadlineError> {
    let hs = |m: &str| derr("TRIGGER_HANDSHAKE_FAILED", m.to_string());
    let mut s = TcpStream::connect_timeout(&t.addr, IO_TIMEOUT)
        .map_err(|_| derr("TRIGGER_CONNECT_FAILED", "could not connect to trigger"))?;
    let _ = s.set_nodelay(true);
    let _ = s.set_read_timeout(Some(IO_TIMEOUT));
    let _ = s.set_write_timeout(Some(IO_TIMEOUT));
    let accept = match t.format {
        StreamFormat::Sse => "text/event-stream",
        StreamFormat::Ndjson => "application/x-ndjson",
    };
    let req = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nAccept: {accept}\r\nCache-Control: no-cache\r\nAccept-Encoding: identity\r\n\r\n",
        t.path, t.host_header
    );
    s.write_all(req.as_bytes())
        .map_err(|_| hs("request write failed"))?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    let end = loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p;
        }
        if buf.len() > MAX_HANDSHAKE {
            return Err(hs("response head too large"));
        }
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => return Err(hs("response head read failed")),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buf[..end]).to_string();
    let mut lines = head.lines();
    if !lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .is_some_and(|c| c == "200")
    {
        return Err(hs("stream did not answer 200"));
    }
    let (mut chunked, mut ctype) = (false, String::new());
    for l in lines {
        let Some((k, v)) = l.split_once(':') else {
            continue;
        };
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_ascii_lowercase());
        match k.as_str() {
            "transfer-encoding" if v == "chunked" => chunked = true,
            "transfer-encoding" => return Err(hs("unsupported transfer-encoding")),
            "content-encoding" if v != "identity" => {
                return Err(hs("unsupported content-encoding"))
            }
            "content-type" => ctype = v,
            _ => {}
        }
    }
    if t.format == StreamFormat::Sse && !ctype.starts_with("text/event-stream") {
        return Err(hs("sse trigger needs content-type text/event-stream"));
    }
    Ok((s, buf[end + 4..].to_vec(), chunked))
}

/// Same contract as `ws_wait_and_fire`, over an HTTP stream.
fn stream_wait_and_fire(
    plan: &Plan,
    t: &StreamTrigger,
    stop: &AtomicBool,
) -> Result<Value, DeadlineError> {
    let end_ms = plan.window_end_ms();
    let (mut s, mut raw, chunked) = stream_connect(t)?;
    let _ = s.set_read_timeout(Some(POLL));
    let mut arrival = deadline::mono_us();
    let mut dechunk = chunked.then(Dechunk::default);
    let mut dec = LineDecoder::new(t.format);
    let mut frames = 0u64;
    let mut chunk = [0u8; 8192];
    loop {
        let ended = match &mut dechunk {
            Some(d) => d.feed(&mut raw, &mut dec.body)?,
            None => {
                dec.body.append(&mut raw);
                false
            }
        };
        while let Some(m) = dec.next_message()? {
            frames += 1;
            if frame_matches(&t.clauses, &m) {
                if stop.load(Ordering::SeqCst) {
                    return Err(derr("INTERRUPTED", "cancelled; nothing fired"));
                }
                let mut r = deadline::fire_now(plan, arrival, stop)?;
                r["framesSeen"] = json!(frames);
                return Ok(r);
            }
        }
        if ended {
            return Err(derr("TRIGGER_STREAM_CLOSED", "trigger stream ended"));
        }
        if stop.load(Ordering::SeqCst) {
            return Err(derr("INTERRUPTED", "deadline arm cancelled; nothing fired"));
        }
        if deadline::wall_ms() >= end_ms {
            return Err(derr(
                "TRIGGER_WINDOW_ELAPSED",
                format!("no matching message by T + margin ({frames} seen); nothing fired"),
            ));
        }
        match s.read(&mut chunk) {
            Ok(0) => return Err(derr("TRIGGER_STREAM_CLOSED", "trigger stream closed")),
            Ok(n) => {
                arrival = deadline::mono_us();
                raw.extend_from_slice(&chunk[..n]);
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return Err(derr("TRIGGER_STREAM_CLOSED", "trigger read failed")),
        }
    }
}

// ---------------------------------------------------------------- clock

fn clock_wait_and_run(plan: &Plan, stop: &AtomicBool) -> Result<Value, DeadlineError> {
    let wake = plan.window_end_ms().saturating_sub(PREWAIT_LEAD_MS);
    loop {
        if stop.load(Ordering::SeqCst) {
            return Err(derr("INTERRUPTED", "deadline arm cancelled; nothing fired"));
        }
        let now = deadline::wall_ms();
        if now >= wake {
            break;
        }
        std::thread::sleep(POLL.min(Duration::from_millis(wake - now)));
    }
    let mut r = deadline::run(plan, PREWAIT_LEAD_MS + 10_000, stop)?;
    r["trigger"] = json!("clock");
    Ok(r)
}

// ------------------------------------------------------------- registry

struct Entry {
    id: String,
    digest: String,
    kind: &'static str,
    window_end_ms: u64,
    stop: Arc<AtomicBool>,
    outcome: Arc<Mutex<Option<Value>>>,
}

impl Entry {
    fn outcome(&self) -> Option<Value> {
        self.outcome
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    fn view(&self) -> Value {
        let mut v = self
            .outcome()
            .unwrap_or_else(|| json!({"state": "pending", "fired": false}));
        v["armId"] = json!(self.id);
        v["digest"] = json!(self.digest);
        v["trigger"] = json!(self.kind);
        v["windowEndMs"] = json!(self.window_end_ms);
        v
    }
}

fn classify(r: Result<Value, DeadlineError>) -> Value {
    match r {
        Ok(mut v) => {
            v["state"] = json!("fired");
            v
        }
        Err(e) => {
            let state = match e.code {
                "GUARD_FAILED" => "guard_failed",
                "DEADLINE_PASSED" | "DEADLINE_MISSED" | "TRIGGER_WINDOW_ELAPSED" => "missed",
                "INTERRUPTED" => "cancelled",
                _ => "error",
            };
            json!({"state": state, "fired": false, "error": {"code": e.code, "message": e.message}})
        }
    }
}

pub struct Registry {
    max_armed: usize,
    entries: Mutex<VecDeque<Entry>>,
    seq: std::sync::atomic::AtomicU64,
}

impl Registry {
    pub fn new(max_armed: usize) -> Self {
        Registry {
            max_armed,
            entries: Mutex::new(VecDeque::new()),
            seq: std::sync::atomic::AtomicU64::new(0),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<Entry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn arm(&self, o: &Map<String, Value>) -> Result<Value, DeadlineError> {
        let d = o
            .get("digest")
            .and_then(Value::as_str)
            .ok_or_else(|| derr("MISSING_PARAM", "deadline_arm requires \"digest\""))?;
        let plan = deadline::lookup(d).ok_or_else(|| {
            derr(
                "DEADLINE_PLAN_NOT_FOUND",
                "no compiled plan with that digest",
            )
        })?;
        let trigger = parse_trigger(o.get("trigger"))?;
        if plan.window_end_ms() <= deadline::wall_ms() {
            return Err(derr("DEADLINE_PASSED", "T + margin has already passed"));
        }
        let mut entries = self.lock();
        let pending = entries.iter().filter(|e| e.outcome().is_none()).count();
        if pending >= self.max_armed {
            return Err(derr(
                "DEADLINE_ARM_LIMIT",
                format!("at most {} deadlines may be armed at once", self.max_armed),
            ));
        }
        while entries.len() >= MAX_TRACKED {
            match entries.iter().position(|e| e.outcome().is_some()) {
                Some(i) => {
                    entries.remove(i);
                }
                None => break,
            }
        }
        let n = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let tag: [u8; 4] = random_bytes()?;
        let id = format!(
            "arm-{n}-{}",
            tag.iter().map(|b| format!("{b:02x}")).collect::<String>()
        );
        let stop = Arc::new(AtomicBool::new(false));
        let outcome = Arc::new(Mutex::new(None));
        let entry = Entry {
            id: id.clone(),
            digest: plan.digest.clone(),
            kind: trigger.kind(),
            window_end_ms: plan.window_end_ms(),
            stop: stop.clone(),
            outcome: outcome.clone(),
        };
        let view = entry.view();
        std::thread::Builder::new()
            .name("nexus-deadline-arm".into())
            .spawn(move || {
                let r = match &trigger {
                    Trigger::Clock => clock_wait_and_run(&plan, &stop),
                    Trigger::Ws(t) => ws_wait_and_fire(&plan, t, &stop),
                    Trigger::Stream(t) => stream_wait_and_fire(&plan, t, &stop),
                };
                *outcome.lock().unwrap_or_else(|e| e.into_inner()) = Some(classify(r));
            })
            .map_err(|_| derr("INTERNAL", "could not start the arm thread"))?;
        entries.push_back(entry);
        Ok(view)
    }

    fn find<T>(
        &self,
        o: &Map<String, Value>,
        f: impl FnOnce(&Entry) -> T,
    ) -> Result<T, DeadlineError> {
        let id = o
            .get("armId")
            .and_then(Value::as_str)
            .ok_or_else(|| derr("MISSING_PARAM", "requires \"armId\""))?;
        let entries = self.lock();
        entries
            .iter()
            .find(|e| e.id == id)
            .map(f)
            .ok_or_else(|| derr("DEADLINE_ARM_NOT_FOUND", "no armed deadline with that id"))
    }

    pub fn status(&self, o: &Map<String, Value>) -> Result<Value, DeadlineError> {
        self.find(o, Entry::view)
    }

    /// Stop the arm and wait (bounded) for its final state. `cancelled`
    /// is true only if the thread confirmed nothing fired.
    pub fn cancel(&self, o: &Map<String, Value>) -> Result<Value, DeadlineError> {
        let (stop, outcome) = self.find(o, |e| (e.stop.clone(), e.outcome.clone()))?;
        let already_done = outcome.lock().unwrap_or_else(|e| e.into_inner()).is_some();
        if !already_done {
            stop.store(true, Ordering::SeqCst);
            let until = Instant::now() + CANCEL_WAIT;
            while Instant::now() < until
                && outcome.lock().unwrap_or_else(|e| e.into_inner()).is_none()
            {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        let mut v = self.status(o)?;
        v["cancelled"] = json!(v["state"] == "cancelled");
        Ok(v)
    }
}

fn registry() -> &'static Registry {
    static R: OnceLock<Registry> = OnceLock::new();
    R.get_or_init(|| Registry::new(MAX_ARMED))
}

/// JSONL ops `deadline_arm` / `deadline_status` / `deadline_cancel`.
/// None blocks on T and none needs Chrome.
pub fn op(name: &str, o: &Map<String, Value>) -> Result<Value, DeadlineError> {
    match name {
        "deadline_arm" => registry().arm(o),
        "deadline_status" => registry().status(o),
        "deadline_cancel" => registry().cancel(o),
        _ => Err(derr("UNSUPPORTED_OP", "unknown deadline op")),
    }
}

#[cfg(test)]
#[path = "deadline_sched_tests.rs"]
mod tests;
