//! Bet 9 "deadline compiler" core (BROWSER-GOAL §3.2 / §3.9).
//!
//! All planning happens before T: `compile` validates a plan (loopback
//! target only, bounded sizes, T in the future) and stores it by a
//! SHA-256 digest of its canonical JSON. `run` then does zero planning:
//! it estimates the server clock offset with a min-RTT filter over a
//! `/time` probe, converts T + margin into a local CLOCK_MONOTONIC
//! deadline, evaluates live-state guards shortly before the deadline,
//! pre-opens the TCP connection, waits precisely (reusing
//! `program::scheduled`, the same timer-slack-pinned absolute sleep the
//! program runner uses, plus a final short spin) and writes one
//! prebuilt request. If the primary guard fails, the first fallback
//! whose guards pass fires instead; if none pass, nothing fires
//! (`GUARD_FAILED`). This is the live path; `time_engine` remains the
//! offline virtual-clock model and is not used for wall timing.

use crate::program::{mono_ns, scheduled};
use ring::digest;
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const MAX_PLANS: usize = 16;
const MAX_FALLBACKS: usize = 8;
const MAX_GUARDS: usize = 8;
const MAX_HEADERS: usize = 32;
const MAX_HEADER_NAME: usize = 64;
const MAX_HEADER_VALUE: usize = 1024;
const MAX_BODY: usize = 16 * 1024;
const MAX_PATH: usize = 2048;
const MAX_MARGIN_MS: u64 = 10_000;
const MAX_HORIZON_MS: u64 = 24 * 3600 * 1000;
const MAX_RESPONSE: usize = 64 * 1024;
const MAX_SAMPLES: u64 = 64;
const DEFAULT_SAMPLES: u64 = 8;
const DEFAULT_GUARD_LEAD_MS: u64 = 50;
const MAX_GUARD_LEAD_MS: u64 = 2000;
const SPIN_US: i64 = 300;
const IO_TIMEOUT: Duration = Duration::from_millis(2000);

#[derive(Debug, Clone, PartialEq)]
pub struct DeadlineError {
    pub code: &'static str,
    pub message: String,
}

fn derr(code: &'static str, message: impl Into<String>) -> DeadlineError {
    DeadlineError {
        code,
        message: message.into(),
    }
}

// ---------------------------------------------------------------- clock

/// One `/time` probe: local send/recv on the local monotonic timeline
/// (µs) and the server's clock reading (µs since epoch).
#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub send_us: i64,
    pub server_us: i64,
    pub recv_us: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offset {
    /// server_clock - local_clock at the min-RTT sample's midpoint.
    pub offset_us: i64,
    /// rtt/2 (rounded up): the offset is exact only for symmetric delay;
    /// asymmetry biases it by (d_out - d_back)/2, which is within this.
    pub error_bound_us: i64,
    pub rtt_us: i64,
    pub samples: usize,
}

/// Min-RTT filter: the sample with the smallest round trip carries the
/// least queueing noise, so its midpoint best pins the server reading.
pub fn estimate_offset(samples: &[Sample]) -> Option<Offset> {
    let best = samples
        .iter()
        .filter(|s| s.recv_us >= s.send_us)
        .min_by_key(|s| s.recv_us - s.send_us)?;
    let rtt = best.recv_us - best.send_us;
    let mid = best.send_us + rtt / 2;
    Some(Offset {
        offset_us: best.server_us - mid,
        error_bound_us: (rtt + 1) / 2,
        rtt_us: rtt,
        samples: samples.len(),
    })
}

pub(crate) fn mono_us() -> i64 {
    (mono_ns() / 1000) as i64
}

fn wall_us() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as i64)
        .unwrap_or(0)
}

pub(crate) fn wall_ms() -> u64 {
    (wall_us() / 1000).max(0) as u64
}

// ----------------------------------------------------------------- plan

#[derive(Clone, Debug, PartialEq)]
struct Req {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
struct Guard {
    path: String,
    status: Option<u16>,
    field: Option<String>,
    equals: Option<Value>,
}

#[derive(Clone, Debug, PartialEq)]
struct Branch {
    label: String,
    request: Req,
    guards: Vec<Guard>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub digest: String,
    host_header: String,
    addr: SocketAddr,
    time_path: String,
    target_ms: u64,
    margin_ms: u64,
    guard_lead_ms: u64,
    samples: u64,
    /// branches[0] is the primary; the rest are fallbacks in order.
    branches: Vec<Branch>,
}

fn obj<'a>(v: &'a Value, what: &str) -> Result<&'a Map<String, Value>, DeadlineError> {
    v.as_object()
        .ok_or_else(|| derr("MALFORMED_INPUT", format!("{what} must be an object")))
}

fn only_keys(o: &Map<String, Value>, allowed: &[&str], what: &str) -> Result<(), DeadlineError> {
    match o.keys().find(|k| !allowed.contains(&k.as_str())) {
        Some(k) => Err(derr(
            "MALFORMED_INPUT",
            format!("{what}: unknown field \"{}\"", truncate(k, 64)),
        )),
        None => Ok(()),
    }
}

fn truncate(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn req_str<'a>(o: &'a Map<String, Value>, k: &str, what: &str) -> Result<&'a str, DeadlineError> {
    o.get(k)
        .and_then(Value::as_str)
        .ok_or_else(|| derr("MISSING_PARAM", format!("{what} requires \"{k}\"")))
}

fn opt_u64(o: &Map<String, Value>, k: &str, default: u64) -> Result<u64, DeadlineError> {
    match o.get(k) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_u64()
            .ok_or_else(|| derr("MALFORMED_INPUT", format!("\"{k}\" must be an integer"))),
    }
}

fn no_ctl(s: &str) -> bool {
    !s.chars().any(|c| c.is_control())
}

pub(crate) fn check_path(p: &str, what: &str) -> Result<String, DeadlineError> {
    if !p.starts_with('/')
        || p.starts_with("//")
        || p.len() > MAX_PATH
        || !no_ctl(p)
        || p.contains(' ')
    {
        return Err(derr(
            "MALFORMED_INPUT",
            format!("{what}: path must start with '/' and be at most {MAX_PATH} printable bytes"),
        ));
    }
    Ok(p.to_string())
}

/// Loopback only: 127.0.0.0/8, ::1 or the literal name `localhost`
/// (mapped to 127.0.0.1 without DNS). Anything else is refused.
pub(crate) fn parse_target(raw: &str) -> Result<(SocketAddr, String), DeadlineError> {
    let bad = |m: &str| derr("TARGET_NOT_LOOPBACK", m.to_string());
    let u = url::Url::parse(raw).map_err(|_| derr("INVALID_URL", "target is not a valid URL"))?;
    if u.scheme() != "http" {
        return Err(bad("target scheme must be http (loopback fixture)"));
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err(derr("INVALID_URL", "target must not carry credentials"));
    }
    if !(u.path().is_empty() || u.path() == "/") || u.query().is_some() || u.fragment().is_some() {
        return Err(derr("INVALID_URL", "target must be an origin only"));
    }
    let port = u
        .port_or_known_default()
        .ok_or_else(|| derr("INVALID_URL", "target has no port"))?;
    let ip: IpAddr = match u.host() {
        Some(url::Host::Ipv4(a)) if a.is_loopback() => IpAddr::V4(a),
        Some(url::Host::Ipv6(a)) if a.is_loopback() => IpAddr::V6(a),
        Some(url::Host::Domain(d)) if d.eq_ignore_ascii_case("localhost") => {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        }
        _ => {
            return Err(bad(
                "target host must be loopback (127.0.0.1, ::1, localhost)",
            ))
        }
    };
    let host_header = match ip {
        IpAddr::V6(a) => format!("[{a}]:{port}"),
        IpAddr::V4(a) => format!("{a}:{port}"),
    };
    Ok((SocketAddr::new(ip, port), host_header))
}

fn parse_request(v: &Value, what: &str) -> Result<Req, DeadlineError> {
    let o = obj(v, what)?;
    only_keys(o, &["method", "path", "headers", "body"], what)?;
    let method = req_str(o, "method", what)?.to_ascii_uppercase();
    if !matches!(method.as_str(), "GET" | "POST" | "PUT" | "PATCH" | "DELETE") {
        return Err(derr(
            "MALFORMED_INPUT",
            format!("{what}: unsupported method"),
        ));
    }
    let path = check_path(req_str(o, "path", what)?, what)?;
    let mut headers = Vec::new();
    if let Some(h) = o.get("headers") {
        let h = obj(h, &format!("{what}.headers"))?;
        if h.len() > MAX_HEADERS {
            return Err(derr("MALFORMED_INPUT", format!("{what}: too many headers")));
        }
        for (k, v) in h {
            let v = v.as_str().ok_or_else(|| {
                derr(
                    "MALFORMED_INPUT",
                    format!("{what}: header values must be strings"),
                )
            })?;
            let name_ok = !k.is_empty()
                && k.len() <= MAX_HEADER_NAME
                && k.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
            if !name_ok || v.len() > MAX_HEADER_VALUE || !no_ctl(v) {
                return Err(derr("MALFORMED_INPUT", format!("{what}: invalid header")));
            }
            let lower = k.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "host" | "content-length" | "connection" | "transfer-encoding"
            ) {
                return Err(derr(
                    "MALFORMED_INPUT",
                    format!("{what}: header is set by the runtime"),
                ));
            }
            headers.push((k.clone(), v.to_string()));
        }
    }
    let body = match o.get("body") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(s)) => s.as_bytes().to_vec(),
        Some(other) => serde_json::to_vec(other).unwrap_or_default(),
    };
    if body.len() > MAX_BODY {
        return Err(derr("MALFORMED_INPUT", format!("{what}: body too large")));
    }
    Ok(Req {
        method,
        path,
        headers,
        body,
    })
}

fn parse_guard(v: &Value, what: &str) -> Result<Guard, DeadlineError> {
    let o = obj(v, what)?;
    only_keys(o, &["path", "status", "field", "equals"], what)?;
    let path = check_path(req_str(o, "path", what)?, what)?;
    let status = match o.get("status") {
        None | Some(Value::Null) => None,
        Some(s) => Some(
            s.as_u64()
                .filter(|n| (100..=599).contains(n))
                .ok_or_else(|| derr("MALFORMED_INPUT", format!("{what}: bad status")))?
                as u16,
        ),
    };
    let field = match o.get("field") {
        None | Some(Value::Null) => None,
        Some(f) => Some(
            f.as_str()
                .filter(|s| !s.is_empty() && s.len() <= 256)
                .ok_or_else(|| derr("MALFORMED_INPUT", format!("{what}: bad field")))?
                .to_string(),
        ),
    };
    let equals = o.get("equals").cloned();
    if field.is_some() != equals.is_some() {
        return Err(derr(
            "MISSING_PARAM",
            format!("{what}: \"field\" and \"equals\" go together"),
        ));
    }
    if status.is_none() && field.is_none() {
        return Err(derr(
            "MISSING_PARAM",
            format!("{what}: needs \"status\" or \"field\"/\"equals\""),
        ));
    }
    Ok(Guard {
        path,
        status,
        field,
        equals,
    })
}

fn parse_branch(v: &Value, label: String) -> Result<Branch, DeadlineError> {
    let o = obj(v, &label)?;
    only_keys(o, &["request", "guards"], &label)?;
    let request = parse_request(
        o.get("request")
            .ok_or_else(|| derr("MISSING_PARAM", format!("{label} requires \"request\"")))?,
        &format!("{label}.request"),
    )?;
    let guards = match o.get("guards") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) if a.len() <= MAX_GUARDS => a
            .iter()
            .enumerate()
            .map(|(i, g)| parse_guard(g, &format!("{label}.guards[{i}]")))
            .collect::<Result<_, _>>()?,
        Some(_) => {
            return Err(derr(
                "MALFORMED_INPUT",
                format!("{label}: guards must be an array of at most {MAX_GUARDS}"),
            ))
        }
    };
    Ok(Branch {
        label,
        request,
        guards,
    })
}

/// Canonical JSON: object keys sorted recursively, no whitespace.
fn canonical(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .iter()
                .map(|k| format!("{}:{}", Value::String((*k).clone()), canonical(&m[*k])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(canonical).collect::<Vec<_>>().join(",")
        ),
        other => other.to_string(),
    }
}

fn plan_digest(input: &Value) -> String {
    let mut text = String::from("nexus.deadline.v1\n");
    text.push_str(&canonical(input));
    digest::digest(&digest::SHA256, text.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Validate a plan. `now_ms` is the local wall clock (epoch ms); T must
/// be after it and within 24 h.
pub fn compile(input: &Value, now_ms: u64) -> Result<Plan, DeadlineError> {
    let o = obj(input, "plan")?;
    only_keys(
        o,
        &[
            "target",
            "timePath",
            "atMs",
            "marginMs",
            "guardLeadMs",
            "samples",
            "primary",
            "fallbacks",
        ],
        "plan",
    )?;
    let (addr, host_header) = parse_target(req_str(o, "target", "plan")?)?;
    let time_path = check_path(
        o.get("timePath").and_then(Value::as_str).unwrap_or("/time"),
        "timePath",
    )?;
    let target_ms = o
        .get("atMs")
        .and_then(Value::as_u64)
        .ok_or_else(|| derr("MISSING_PARAM", "plan requires \"atMs\" (server epoch ms)"))?;
    if target_ms <= now_ms {
        return Err(derr("DEADLINE_IN_PAST", "atMs is not in the future"));
    }
    if target_ms - now_ms > MAX_HORIZON_MS {
        return Err(derr("MALFORMED_INPUT", "atMs is more than 24 h ahead"));
    }
    let margin_ms = o
        .get("marginMs")
        .and_then(Value::as_u64)
        .ok_or_else(|| derr("MISSING_PARAM", "plan requires \"marginMs\""))?;
    if margin_ms > MAX_MARGIN_MS {
        return Err(derr("MALFORMED_INPUT", "marginMs too large"));
    }
    let guard_lead_ms = opt_u64(o, "guardLeadMs", DEFAULT_GUARD_LEAD_MS)?;
    if guard_lead_ms == 0 || guard_lead_ms > MAX_GUARD_LEAD_MS {
        return Err(derr("MALFORMED_INPUT", "guardLeadMs out of range"));
    }
    let samples = opt_u64(o, "samples", DEFAULT_SAMPLES)?;
    if samples == 0 || samples > MAX_SAMPLES {
        return Err(derr("MALFORMED_INPUT", "samples out of range"));
    }
    let primary = o
        .get("primary")
        .ok_or_else(|| derr("MISSING_PARAM", "plan requires \"primary\""))?;
    let mut branches = vec![parse_branch(primary, "primary".to_string())?];
    match o.get("fallbacks") {
        None | Some(Value::Null) => {}
        Some(Value::Array(a)) if a.len() <= MAX_FALLBACKS => {
            for (i, f) in a.iter().enumerate() {
                branches.push(parse_branch(f, format!("fallback:{i}"))?);
            }
        }
        Some(_) => {
            return Err(derr(
                "MALFORMED_INPUT",
                format!("fallbacks must be an array of at most {MAX_FALLBACKS}"),
            ))
        }
    }
    Ok(Plan {
        digest: plan_digest(input),
        host_header,
        addr,
        time_path,
        target_ms,
        margin_ms,
        guard_lead_ms,
        samples,
        branches,
    })
}

fn store() -> &'static Mutex<VecDeque<Plan>> {
    static STORE: OnceLock<Mutex<VecDeque<Plan>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(VecDeque::new()))
}

/// Keep at most MAX_PLANS per process; the oldest is evicted first and
/// a recompile of the same digest refreshes it in place.
fn remember(plan: Plan) -> usize {
    let mut s = store().lock().unwrap_or_else(|e| e.into_inner());
    s.retain(|p| p.digest != plan.digest);
    while s.len() >= MAX_PLANS {
        s.pop_front();
    }
    s.push_back(plan);
    s.len()
}

pub(crate) fn lookup(digest: &str) -> Option<Plan> {
    let s = store().lock().unwrap_or_else(|e| e.into_inner());
    s.iter().find(|p| p.digest == digest).cloned()
}

// ----------------------------------------------------------------- http

fn build_request(host_header: &str, r: &Req) -> Vec<u8> {
    let mut out = format!(
        "{} {} HTTP/1.1\r\nHost: {}\r\n",
        r.method, r.path, host_header
    );
    for (k, v) in &r.headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    if !r.body.is_empty() || !matches!(r.method.as_str(), "GET" | "DELETE") {
        out.push_str(&format!("Content-Length: {}\r\n", r.body.len()));
    }
    out.push_str("Connection: close\r\n\r\n");
    let mut bytes = out.into_bytes();
    bytes.extend_from_slice(&r.body);
    bytes
}

fn connect(addr: SocketAddr) -> Result<TcpStream, DeadlineError> {
    let s = TcpStream::connect_timeout(&addr, IO_TIMEOUT)
        .map_err(|_| derr("DEADLINE_CONNECT_FAILED", "could not connect to target"))?;
    let _ = s.set_nodelay(true);
    let _ = s.set_read_timeout(Some(IO_TIMEOUT));
    let _ = s.set_write_timeout(Some(IO_TIMEOUT));
    Ok(s)
}

/// Read a `Connection: close` response to EOF (bounded) and split it.
fn read_response(s: &mut TcpStream) -> Result<(u16, Vec<u8>), DeadlineError> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match s.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > MAX_RESPONSE {
                    return Err(derr("DEADLINE_HTTP", "response too large"));
                }
            }
            Err(_) => return Err(derr("DEADLINE_HTTP", "response read failed")),
        }
    }
    let split = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| derr("DEADLINE_HTTP", "malformed response"))?;
    let head = String::from_utf8_lossy(&buf[..split]);
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or_else(|| derr("DEADLINE_HTTP", "malformed status line"))?;
    let chunked = head.lines().any(|l| {
        let l = l.to_ascii_lowercase();
        l.starts_with("transfer-encoding:") && l.contains("chunked")
    });
    if chunked {
        return Err(derr("DEADLINE_HTTP", "chunked responses are not supported"));
    }
    Ok((status, buf[split + 4..].to_vec()))
}

fn roundtrip(addr: SocketAddr, bytes: &[u8]) -> Result<(u16, Vec<u8>), DeadlineError> {
    let mut s = connect(addr)?;
    s.write_all(bytes)
        .map_err(|_| derr("DEADLINE_HTTP", "request write failed"))?;
    read_response(&mut s)
}

fn get(path: &str) -> Req {
    Req {
        method: "GET".into(),
        path: path.into(),
        headers: Vec::new(),
        body: Vec::new(),
    }
}

/// Server clock from `{"us": n}` or `{"ms": n}`.
fn server_time_us(body: &[u8]) -> Option<i64> {
    let v: Value = serde_json::from_slice(body).ok()?;
    if let Some(us) = v.get("us").and_then(Value::as_i64) {
        return Some(us);
    }
    if let Some(ms) = v.get("ms").and_then(Value::as_i64) {
        return ms.checked_mul(1000);
    }
    v.get("ms")
        .and_then(Value::as_f64)
        .map(|f| (f * 1000.0) as i64)
}

/// Probe `/time` n times on fresh connections; send time is taken after
/// connect so handshake cost is not part of the RTT.
fn probe(plan: &Plan) -> Result<(Offset, i64), DeadlineError> {
    let bytes = build_request(&plan.host_header, &get(&plan.time_path));
    let mut samples = Vec::new();
    for _ in 0..plan.samples {
        let Ok(mut s) = connect(plan.addr) else {
            continue;
        };
        let send_us = mono_us();
        if s.write_all(&bytes).is_err() {
            continue;
        }
        let Ok((200, body)) = read_response(&mut s) else {
            continue;
        };
        let recv_us = mono_us();
        if let Some(server_us) = server_time_us(&body) {
            samples.push(Sample {
                send_us,
                server_us,
                recv_us,
            });
        }
    }
    let wall_minus_mono = wall_us() - mono_us();
    let off = estimate_offset(&samples)
        .ok_or_else(|| derr("CLOCK_PROBE_FAILED", "no usable /time sample"))?;
    Ok((off, wall_minus_mono))
}

// --------------------------------------------------------------- guards

fn pick_field<'a>(v: &'a Value, field: &str) -> Option<&'a Value> {
    if field.starts_with('/') {
        v.pointer(field)
    } else {
        v.get(field)
    }
}

/// Pure guard check: status (exact if given, else 2xx) and optional
/// JSON field equality. Unparseable body fails the guard (fail closed).
fn guard_matches(g: &Guard, status: u16, body: &[u8]) -> bool {
    let status_ok = match g.status {
        Some(s) => s == status,
        None => (200..300).contains(&status),
    };
    if !status_ok {
        return false;
    }
    match (&g.field, &g.equals) {
        (Some(f), Some(want)) => serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|v| pick_field(&v, f).cloned())
            .is_some_and(|got| &got == want),
        _ => true,
    }
}

/// First branch whose guards all pass (empty guards pass).
fn select_branch<F: FnMut(&Guard) -> bool>(branches: &[Branch], mut eval: F) -> Option<usize> {
    branches.iter().position(|b| b.guards.iter().all(&mut eval))
}

fn eval_guard_live(plan: &Plan, g: &Guard) -> bool {
    let bytes = build_request(&plan.host_header, &get(&g.path));
    match roundtrip(plan.addr, &bytes) {
        Ok((status, body)) => guard_matches(g, status, &body),
        Err(_) => false,
    }
}

// ------------------------------------------------------------------ run

fn wait_mono_us(deadline_us: i64, stop: &AtomicBool) -> bool {
    let coarse = deadline_us - SPIN_US;
    if coarse > mono_us() && !scheduled(coarse as u64 * 1000, stop, true) {
        return false;
    }
    while mono_us() < deadline_us {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        std::hint::spin_loop();
    }
    true
}

/// Execute a compiled plan. Blocks until the deadline (at most
/// `max_wait_ms`). Zero planning happens here: only the clock probe,
/// the guard reads and one prebuilt write.
pub fn run(plan: &Plan, max_wait_ms: u64, stop: &AtomicBool) -> Result<Value, DeadlineError> {
    let (off, wall_minus_mono) = probe(plan)?;
    let target_server_us = (plan.target_ms + plan.margin_ms) as i64 * 1000;
    let one_way_us = off.rtt_us / 2;
    let deadline = target_server_us - off.offset_us - one_way_us;
    let now = mono_us();
    if deadline <= now {
        return Err(derr(
            "DEADLINE_PASSED",
            "T + margin has already passed on the server clock",
        ));
    }
    if deadline - now > max_wait_ms as i64 * 1000 {
        return Err(derr(
            "DEADLINE_TOO_FAR",
            "deadline is beyond this op's timeoutMs",
        ));
    }
    let guard_at = deadline - plan.guard_lead_ms as i64 * 1000;
    if guard_at > now && !wait_mono_us(guard_at, stop) {
        return Err(derr("INTERRUPTED", "deadline run interrupted"));
    }
    let guard_start = mono_us();
    let Some(chosen) = select_branch(&plan.branches, |g| eval_guard_live(plan, g)) else {
        return Err(derr(
            "GUARD_FAILED",
            format!(
                "no branch guard passed ({} branches checked); nothing fired",
                plan.branches.len()
            ),
        ));
    };
    let guard_done = mono_us();
    if guard_done > deadline + plan.margin_ms as i64 * 1000 {
        return Err(derr(
            "DEADLINE_MISSED",
            "guard evaluation overran the deadline; nothing fired",
        ));
    }
    let branch = &plan.branches[chosen];
    let bytes = build_request(&plan.host_header, &branch.request);
    let mut stream = connect(plan.addr)?;
    if !wait_mono_us(deadline, stop) {
        return Err(derr(
            "INTERRUPTED",
            "deadline run interrupted; nothing fired",
        ));
    }
    let fire = mono_us();
    stream
        .write_all(&bytes)
        .map_err(|_| derr("DEADLINE_HTTP", "fire write failed"))?;
    let status = read_response(&mut stream).ok().map(|(s, _)| s);
    let ms = |us: i64| us as f64 / 1000.0;
    Ok(json!({
        "fired": true,
        "digest": plan.digest,
        "path": branch.label,
        "branchIndex": chosen,
        "status": status,
        "offsetMs": ms(off.offset_us - wall_minus_mono),
        "errorBoundMs": ms(off.error_bound_us),
        "rttMs": ms(off.rtt_us),
        "samples": off.samples,
        "targetServerMs": plan.target_ms + plan.margin_ms,
        "localFireEpochMs": ms(fire + wall_minus_mono),
        "predictedServerArrivalMs": ms(fire + off.offset_us + one_way_us),
        "lateUs": fire - deadline,
        "guardLeadUs": deadline - guard_start,
        "guardEvalUs": guard_done - guard_start,
        "marginCoversError": plan.margin_ms as i64 * 1000 >= off.error_bound_us,
        "modelCalls": 0
    }))
}

impl Plan {
    /// T + margin in server epoch ms: the clock deadline, and the end of
    /// the listening window for a wire-triggered arm.
    pub(crate) fn window_end_ms(&self) -> u64 {
        self.target_ms + self.margin_ms
    }
}

/// Wire-triggered fire (BROWSER-GOAL §3.9 lever 1): no clock wait. The
/// live-state guards are still evaluated first; if none pass nothing
/// fires (`GUARD_FAILED`). `trigger_us` is the trigger frame's arrival on
/// the `mono_us` timeline; `triggerLatencyUs` is arrival -> write done.
pub(crate) fn fire_now(
    plan: &Plan,
    trigger_us: i64,
    stop: &AtomicBool,
) -> Result<Value, DeadlineError> {
    let interrupted = || derr("INTERRUPTED", "deadline arm cancelled; nothing fired");
    if stop.load(Ordering::SeqCst) {
        return Err(interrupted());
    }
    let guard_start = mono_us();
    let Some(chosen) = select_branch(&plan.branches, |g| eval_guard_live(plan, g)) else {
        return Err(derr(
            "GUARD_FAILED",
            format!(
                "no branch guard passed ({} branches checked); nothing fired",
                plan.branches.len()
            ),
        ));
    };
    let guard_done = mono_us();
    let branch = &plan.branches[chosen];
    let bytes = build_request(&plan.host_header, &branch.request);
    let mut stream = connect(plan.addr)?;
    if stop.load(Ordering::SeqCst) {
        return Err(interrupted());
    }
    stream
        .write_all(&bytes)
        .map_err(|_| derr("DEADLINE_HTTP", "fire write failed"))?;
    let wrote = mono_us();
    let status = read_response(&mut stream).ok().map(|(s, _)| s);
    Ok(json!({
        "fired": true,
        "digest": plan.digest,
        "path": branch.label,
        "branchIndex": chosen,
        "status": status,
        "trigger": "wire",
        "guardEvalUs": guard_done - guard_start,
        "triggerLatencyUs": wrote - trigger_us,
        "localFireEpochMs": wall_us() as f64 / 1000.0,
        "modelCalls": 0
    }))
}

// ------------------------------------------------------------------ ops

/// JSONL ops `deadline_compile` / `deadline_run`. Neither needs Chrome.
pub fn op(name: &str, o: &Map<String, Value>, timeout_ms: u64) -> Result<Value, DeadlineError> {
    match name {
        "deadline_compile" => {
            let plan_v = o
                .get("plan")
                .ok_or_else(|| derr("MISSING_PARAM", "deadline_compile requires \"plan\""))?;
            let plan = compile(plan_v, wall_ms())?;
            let out = json!({
                "digest": plan.digest,
                "atMs": plan.target_ms,
                "marginMs": plan.margin_ms,
                "branches": plan.branches.len(),
            });
            let stored = remember(plan);
            let mut out = out;
            out["stored"] = json!(stored);
            Ok(out)
        }
        "deadline_run" => {
            let d = o
                .get("digest")
                .and_then(Value::as_str)
                .ok_or_else(|| derr("MISSING_PARAM", "deadline_run requires \"digest\""))?;
            let plan = lookup(d).ok_or_else(|| {
                derr(
                    "DEADLINE_PLAN_NOT_FOUND",
                    "no compiled plan with that digest",
                )
            })?;
            run(&plan, timeout_ms, &AtomicBool::new(false))
        }
        _ => Err(derr("UNSUPPORTED_OP", "unknown deadline op")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::Arc;

    // ---- offset estimator

    #[test]
    fn offset_picks_min_rtt_sample() {
        // True offset 100 ms; noisy samples have queueing on one leg.
        let s = [
            Sample {
                send_us: 0,
                server_us: 100_000 + 9_000,
                recv_us: 12_000,
            },
            Sample {
                send_us: 50_000,
                server_us: 50_000 + 100_000 + 1_000,
                recv_us: 52_000,
            },
            Sample {
                send_us: 90_000,
                server_us: 90_000 + 100_000 + 2_000,
                recv_us: 97_000,
            },
        ];
        let o = estimate_offset(&s).unwrap();
        assert_eq!(o.rtt_us, 2_000);
        assert_eq!(o.offset_us, 100_000);
        assert_eq!(o.error_bound_us, 1_000);
        assert_eq!(o.samples, 3);
    }

    #[test]
    fn asymmetry_bias_shows_and_stays_within_bound() {
        // d_out = 3 ms, d_back = 1 ms: bias = (3-1)/2 = +1 ms.
        let truth = 137_000;
        let s = [Sample {
            send_us: 10_000,
            server_us: 10_000 + 3_000 + truth,
            recv_us: 14_000,
        }];
        let o = estimate_offset(&s).unwrap();
        assert_eq!(o.offset_us - truth, 1_000);
        assert!((o.offset_us - truth).abs() <= o.error_bound_us);
        assert!(estimate_offset(&[]).is_none());
        // Negative RTT (bad clock read) is ignored.
        assert!(estimate_offset(&[Sample {
            send_us: 5,
            server_us: 0,
            recv_us: 1
        }])
        .is_none());
    }

    // ---- compile validation

    fn plan_json(target: &str, at_ms: u64) -> Value {
        json!({
            "target": target,
            "atMs": at_ms,
            "marginMs": 5,
            "guardLeadMs": 40,
            "samples": 6,
            "primary": {
                "request": {"method":"POST","path":"/fire","headers":{"X-Seat":"12A"},"body":{"seat":"12A"}},
                "guards": [{"path":"/state","field":"layout","equals":"v1"}]
            },
            "fallbacks": [{
                "request": {"method":"POST","path":"/fire-alt","body":{"seat":"12A"}},
                "guards": [{"path":"/state","field":"layout","equals":"v2"}]
            }]
        })
    }

    #[test]
    fn compile_accepts_loopback_and_digest_is_canonical() {
        let now = 1_000_000;
        let a = compile(&plan_json("http://127.0.0.1:9", now + 500), now).unwrap();
        assert_eq!(a.branches.len(), 2);
        assert_eq!(a.digest.len(), 64);
        // Same content, different key order -> same digest.
        let reordered: Value = serde_json::from_str(
            &serde_json::to_string(&plan_json("http://127.0.0.1:9", now + 500)).unwrap(),
        )
        .unwrap();
        assert_eq!(compile(&reordered, now).unwrap().digest, a.digest);
        let b = compile(&plan_json("http://127.0.0.1:9", now + 501), now).unwrap();
        assert_ne!(a.digest, b.digest);
        for t in [
            "http://localhost:9",
            "http://[::1]:9",
            "http://127.0.0.2:9/",
        ] {
            assert!(compile(&plan_json(t, now + 500), now).is_ok(), "{t}");
        }
    }

    #[test]
    fn compile_rejects_non_loopback_past_and_missing() {
        let now = 1_000_000;
        for t in [
            "http://10.0.0.1:80",
            "http://example.com:80",
            "https://127.0.0.1:443",
            "http://user:pw@127.0.0.1:9",
            "http://127.0.0.1:9/x",
            "http://0.0.0.0:9",
        ] {
            let e = compile(&plan_json(t, now + 500), now).unwrap_err();
            assert!(
                matches!(e.code, "TARGET_NOT_LOOPBACK" | "INVALID_URL"),
                "{t}: {e:?}"
            );
        }
        assert_eq!(
            compile(&plan_json("http://127.0.0.1:9", now - 1), now)
                .unwrap_err()
                .code,
            "DEADLINE_IN_PAST"
        );
        for k in ["target", "atMs", "marginMs", "primary"] {
            let mut p = plan_json("http://127.0.0.1:9", now + 500);
            p.as_object_mut().unwrap().remove(k);
            assert_eq!(compile(&p, now).unwrap_err().code, "MISSING_PARAM", "{k}");
        }
        let mut p = plan_json("http://127.0.0.1:9", now + 500);
        p["primary"]["request"]["headers"] = json!({"Host": "evil"});
        assert_eq!(compile(&p, now).unwrap_err().code, "MALFORMED_INPUT");
        let mut p = plan_json("http://127.0.0.1:9", now + 500);
        p["primary"]["request"]["headers"] = json!({"X-A": "a\r\nX-B: b"});
        assert_eq!(compile(&p, now).unwrap_err().code, "MALFORMED_INPUT");
        let mut p = plan_json("http://127.0.0.1:9", now + 500);
        p["primary"]["request"]["body"] = json!("x".repeat(MAX_BODY + 1));
        assert_eq!(compile(&p, now).unwrap_err().code, "MALFORMED_INPUT");
        let mut p = plan_json("http://127.0.0.1:9", now + 500);
        p["fallbacks"] = Value::Array(vec![p["fallbacks"][0].clone(); MAX_FALLBACKS + 1]);
        assert_eq!(compile(&p, now).unwrap_err().code, "MALFORMED_INPUT");
        let mut p = plan_json("http://127.0.0.1:9", now + 500);
        p["surprise"] = json!(1);
        assert_eq!(compile(&p, now).unwrap_err().code, "MALFORMED_INPUT");
    }

    #[test]
    fn store_is_bounded_and_dedups() {
        let now = wall_ms();
        let mut last = String::new();
        for i in 0..(MAX_PLANS as u64 + 3) {
            let p = compile(&plan_json("http://127.0.0.1:9", now + 60_000 + i), now).unwrap();
            last = p.digest.clone();
            assert!(remember(p) <= MAX_PLANS);
        }
        assert!(lookup(&last).is_some());
        let again = compile(
            &plan_json("http://127.0.0.1:9", now + 60_000 + MAX_PLANS as u64 + 2),
            now,
        )
        .unwrap();
        let before = store()
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.digest == last)
            .count();
        remember(again);
        let after = store()
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.digest == last)
            .count();
        assert_eq!((before, after), (1, 1));
    }

    // ---- guard + fallback selection (pure)

    #[test]
    fn guard_matching_and_branch_selection() {
        let g = |field: &str, eq: Value| Guard {
            path: "/state".into(),
            status: None,
            field: Some(field.into()),
            equals: Some(eq),
        };
        assert!(guard_matches(
            &g("layout", json!("v1")),
            200,
            br#"{"layout":"v1"}"#
        ));
        assert!(!guard_matches(
            &g("layout", json!("v1")),
            200,
            br#"{"layout":"v2"}"#
        ));
        assert!(!guard_matches(
            &g("layout", json!("v1")),
            500,
            br#"{"layout":"v1"}"#
        ));
        assert!(!guard_matches(&g("layout", json!("v1")), 200, b"not json"));
        assert!(guard_matches(
            &g("/a/b", json!(3)),
            200,
            br#"{"a":{"b":3}}"#
        ));
        let st = Guard {
            path: "/s".into(),
            status: Some(204),
            field: None,
            equals: None,
        };
        assert!(guard_matches(&st, 204, b""));
        assert!(!guard_matches(&st, 200, b""));

        let now = 1_000_000;
        let p = compile(&plan_json("http://127.0.0.1:9", now + 500), now).unwrap();
        let state = |layout: &'static str| {
            move |gd: &Guard| {
                guard_matches(gd, 200, format!("{{\"layout\":\"{layout}\"}}").as_bytes())
            }
        };
        assert_eq!(select_branch(&p.branches, state("v1")), Some(0));
        assert_eq!(select_branch(&p.branches, state("v2")), Some(1));
        assert_eq!(select_branch(&p.branches, state("v3")), None);
    }

    // ---- loopback fixture with a +137 ms skewed clock

    const SKEW_US: i64 = 137_000;

    struct Fixture {
        port: u16,
        state: Arc<Mutex<Value>>,
        fires: Arc<Mutex<Vec<(String, i64)>>>,
    }

    fn fixture(state: Value) -> Fixture {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(state));
        let fires = Arc::new(Mutex::new(Vec::new()));
        let (st, fr) = (state.clone(), fires.clone());
        std::thread::spawn(move || {
            for conn in l.incoming() {
                let Ok(mut c) = conn else { continue };
                let (st, fr) = (st.clone(), fr.clone());
                std::thread::spawn(move || serve(&mut c, &st, &fr));
            }
        });
        Fixture { port, state, fires }
    }

    fn serve(c: &mut TcpStream, st: &Mutex<Value>, fr: &Mutex<Vec<(String, i64)>>) {
        let _ = c.set_nodelay(true);
        let mut buf = Vec::new();
        let mut chunk = [0u8; 2048];
        let head_end = loop {
            match c.read(&mut chunk) {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
            if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break p;
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        let len = head
            .lines()
            .find_map(|l| {
                l.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .map(|v| v.trim().parse::<usize>().unwrap_or(0))
            })
            .unwrap_or(0);
        while buf.len() < head_end + 4 + len {
            match c.read(&mut chunk) {
                Ok(0) | Err(_) => return,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
        let arrival = wall_us() + SKEW_US;
        let mut parts = head.lines().next().unwrap_or("").split_whitespace();
        let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let body = match (method, path) {
            ("GET", "/time") => json!({"us": wall_us() + SKEW_US}).to_string(),
            ("GET", "/state") => st.lock().unwrap().to_string(),
            ("POST", p) if p.starts_with("/fire") => {
                fr.lock().unwrap().push((p.to_string(), arrival));
                "{\"ok\":true}".to_string()
            }
            _ => String::new(),
        };
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = c.write_all(resp.as_bytes());
    }

    fn live_plan(f: &Fixture, lead_ms: u64) -> Plan {
        let server_now_ms = ((wall_us() + SKEW_US) / 1000) as u64;
        let p = plan_json(
            &format!("http://127.0.0.1:{}", f.port),
            server_now_ms + lead_ms,
        );
        compile(&p, wall_ms()).unwrap()
    }

    #[test]
    fn fires_once_at_server_deadline_despite_skew() {
        let f = fixture(json!({"layout":"v1"}));
        let plan = live_plan(&f, 300);
        let r = run(&plan, 5_000, &AtomicBool::new(false)).unwrap();
        let fires = f.fires.lock().unwrap().clone();
        assert_eq!(fires.len(), 1, "exactly one effect: {fires:?}");
        assert_eq!(fires[0].0, "/fire");
        assert_eq!(r["path"], "primary");
        assert_eq!(r["status"], 200);
        assert_eq!(r["modelCalls"], 0);
        let want_us = (plan.target_ms + plan.margin_ms) as i64 * 1000;
        let err_us = fires[0].1 - want_us;
        assert!(err_us.abs() <= 20_000, "arrival off by {err_us} us: {r}");
        let off = r["offsetMs"].as_f64().unwrap();
        assert!((off - 137.0).abs() < 10.0, "offset {off}");
        assert!(r["lateUs"].as_i64().unwrap() >= 0);
    }

    #[test]
    fn layout_change_fires_fallback() {
        let f = fixture(json!({"layout":"v2"}));
        let plan = live_plan(&f, 250);
        let r = run(&plan, 5_000, &AtomicBool::new(false)).unwrap();
        let fires = f.fires.lock().unwrap().clone();
        assert_eq!(fires.len(), 1, "{fires:?}");
        assert_eq!(fires[0].0, "/fire-alt");
        assert_eq!(r["path"], "fallback:0");
        assert_eq!(r["branchIndex"], 1);
    }

    #[test]
    fn guard_failed_fires_nothing() {
        let f = fixture(json!({"layout":"v9"}));
        let plan = live_plan(&f, 200);
        let e = run(&plan, 5_000, &AtomicBool::new(false)).unwrap_err();
        assert_eq!(e.code, "GUARD_FAILED");
        std::thread::sleep(Duration::from_millis(30));
        assert!(f.fires.lock().unwrap().is_empty());
        // State flips are read live at run time, not at compile time.
        *f.state.lock().unwrap() = json!({"layout":"v1"});
    }

    #[test]
    fn deadline_beyond_timeout_or_passed_is_refused_without_fire() {
        let f = fixture(json!({"layout":"v1"}));
        let plan = live_plan(&f, 3_000);
        assert_eq!(
            run(&plan, 100, &AtomicBool::new(false)).unwrap_err().code,
            "DEADLINE_TOO_FAR"
        );
        let plan = live_plan(&f, 1);
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(
            run(&plan, 5_000, &AtomicBool::new(false)).unwrap_err().code,
            "DEADLINE_PASSED"
        );
        assert!(f.fires.lock().unwrap().is_empty());
    }

    #[test]
    fn engine_jsonl_ops_compile_then_run_without_chrome() {
        let f = fixture(json!({"layout":"v1"}));
        let server_now_ms = ((wall_us() + SKEW_US) / 1000) as u64;
        let p = plan_json(&format!("http://127.0.0.1:{}", f.port), server_now_ms + 250);
        let mut engine = crate::engine::Engine::new();
        let c = engine.execute(&json!({"id":"1","op":"deadline_compile","plan":p}));
        assert_eq!(c["ok"], true, "{c}");
        let digest = c["result"]["digest"].as_str().unwrap().to_string();
        let r = engine.execute(&json!({"id":"2","op":"deadline_run","digest":digest}));
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["result"]["path"], "primary");
        assert_eq!(f.fires.lock().unwrap().len(), 1);
        let r = engine.execute(&json!({"id":"3","op":"deadline_run","digest":"00"}));
        assert_eq!(r["error"]["code"], "DEADLINE_PLAN_NOT_FOUND");
    }
}
