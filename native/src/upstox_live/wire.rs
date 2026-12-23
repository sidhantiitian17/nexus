//! HTTPS GET and WebSocket over rustls. Certificate checks are always on and
//! there is no switch for them. Errors are fixed codes: nothing a server says
//! is copied into one, because a server could echo the token back.

use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The one host the token is bound to and may be sent to.
pub(super) const API_HOST: &str = "api.upstox.com";
/// Documented sockets live under this domain (docs sample: xyz.upstox.com).
const SOCKET_DOMAIN: &str = "upstox.com";
pub(super) const PATH_AUTHORIZE: &str = "/v3/feed/market-data-feed/authorize";
pub(super) const PATH_QUOTES: &str = "/v3/market-quote/quotes";
pub(super) const PATH_SEARCH: &str = "/v2/instruments/search";
pub(super) const PATH_MINUTES: &str = "/v3/historical-candle/intraday/{key}/minutes/1";
pub(super) const PATH_DAYS: &str = "/v3/historical-candle/{key}/days/1/{to}/{from}";
/// Every API request this module can make. `api_get` refuses anything else.
pub(super) const API_ENDPOINTS: [(&str, &str); 5] = [
    ("GET", PATH_MINUTES),
    ("GET", PATH_DAYS),
    ("GET", PATH_AUTHORIZE),
    ("GET", PATH_QUOTES),
    ("GET", PATH_SEARCH),
];

const SLICE: Duration = Duration::from_millis(100);
const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 2 * 1024 * 1024;
pub(super) const MAX_MESSAGE: usize = 1024 * 1024;
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

pub(super) const TOKEN_REFUSED: &str = "UPSTOX_TOKEN_REFUSED";
pub(super) const REDIRECT_REFUSED: &str = "UPSTOX_REDIRECT_REFUSED";
pub(super) const SOCKET_REFUSED: &str = "UPSTOX_SOCKET_REFUSED";
pub(super) const RATE_LIMITED: &str = "UPSTOX_RATE_LIMITED";
pub(super) const SOCKET_DENIED: &str = "UPSTOX_SOCKET_DENIED";
const NET: &str = "UPSTOX_NET";
const TLS: &str = "UPSTOX_TLS_REFUSED";
const HTTP: &str = "UPSTOX_HTTP";
const TIMEOUT: &str = "UPSTOX_TIMEOUT";
const PROTOCOL: &str = "UPSTOX_PROTOCOL";
const STOPPED: &str = "UPSTOX_STOPPED";

/// The bearer token. Never printed, and overwritten when dropped.
/// Best effort: copies inside TLS buffers or swap are out of reach.
pub(super) struct Token(Vec<u8>);

impl Token {
    pub fn new(value: String) -> Result<Self, String> {
        let token = Self(value.into_bytes());
        let shape = (8..=4096).contains(&token.0.len()) && token.0.iter().all(u8::is_ascii_graphic);
        if shape {
            Ok(token)
        } else {
            Err("UPSTOX_TOKEN_SHAPE".into())
        }
    }
    fn occurs_in(&self, s: &str) -> bool {
        s.as_bytes().windows(self.0.len()).any(|w| w == self.0)
    }
}

impl Drop for Token {
    fn drop(&mut self) {
        crate::secret::wipe(&mut self.0);
    }
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[token hidden]")
    }
}

#[cfg_attr(test, derive(Debug))]
pub(super) struct Net {
    tls: Arc<ClientConfig>,
    timeout: Duration,
    /// Tests name every address; a host not listed here is never dialled.
    #[cfg(test)]
    hosts: std::collections::HashMap<String, SocketAddr>,
}

// The deprecation is about post-quantum key exchange; the replacement needs
// another crypto library, which this build does not carry.
#[allow(deprecated)]
fn tls_config(roots: RootCertStore) -> Result<Arc<ClientConfig>, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| TLS)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(cfg))
}

type Tls = StreamOwned<ClientConnection, TcpStream>;

impl Net {
    pub fn new(timeout: Duration) -> Result<Self, String> {
        let roots = RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        Ok(Self {
            tls: tls_config(roots)?,
            timeout,
            #[cfg(test)]
            hosts: Default::default(),
        })
    }

    #[cfg(test)]
    pub fn for_test(
        timeout: Duration,
        root: rustls::pki_types::CertificateDer<'static>,
        hosts: &[(&str, SocketAddr)],
    ) -> Self {
        let mut roots = RootCertStore::empty();
        roots.add(root).unwrap();
        Self {
            tls: tls_config(roots).unwrap(),
            timeout,
            hosts: hosts.iter().map(|(h, a)| (h.to_string(), *a)).collect(),
        }
    }

    #[cfg(not(test))]
    fn resolve(&self, host: &str) -> Result<Vec<SocketAddr>, String> {
        use std::net::ToSocketAddrs;
        Ok((host, 443).to_socket_addrs().map_err(|_| NET)?.collect())
    }
    #[cfg(test)]
    fn resolve(&self, host: &str) -> Result<Vec<SocketAddr>, String> {
        Ok(vec![*self.hosts.get(host).ok_or(NET)?])
    }

    fn dial(&self, host: &str, deadline: Instant, stop: &AtomicBool) -> Result<Tls, String> {
        let mut sock = None;
        for addr in self.resolve(host)?.into_iter().take(4) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || stop.load(Ordering::SeqCst) {
                break;
            }
            if let Ok(s) = TcpStream::connect_timeout(&addr, left) {
                sock = Some(s);
                break;
            }
        }
        let mut sock = sock.ok_or(NET)?;
        let _ = sock.set_nodelay(true);
        sock.set_read_timeout(Some(SLICE)).map_err(|_| NET)?;
        sock.set_write_timeout(Some(self.timeout))
            .map_err(|_| NET)?;
        let name = ServerName::try_from(host.to_string()).map_err(|_| TLS)?;
        let mut conn = ClientConnection::new(self.tls.clone(), name).map_err(|_| TLS)?;
        while conn.is_handshaking() {
            match conn.complete_io(&mut sock) {
                Ok(_) => {}
                Err(e) if retry(&e) => check_time(deadline, stop)?,
                Err(e) if e.kind() == ErrorKind::InvalidData => return Err(TLS.into()),
                Err(_) => return Err(NET.into()),
            }
        }
        Ok(StreamOwned::new(conn, sock))
    }

    /// The only function that sends the token, and the only one that talks to
    /// the API. The host is a constant and the path must be on the list. A name
    /// in braces fills its place in the path; the rest become the query.
    pub fn api_get(
        &self,
        path: &str,
        query: &[(&str, &str)],
        token: &Token,
        stop: &AtomicBool,
    ) -> Result<serde_json::Value, String> {
        if !API_ENDPOINTS.contains(&("GET", path)) {
            return Err("UPSTOX_ENDPOINT_REFUSED".into());
        }
        let deadline = Instant::now() + self.timeout;
        let mut target = path.to_string();
        let (parts, query): (Vec<_>, Vec<_>) = query.iter().partition(|(k, _)| k.starts_with('{'));
        for (k, v) in parts {
            let mut value = String::new();
            percent_encode(v, &mut value);
            // A dot could climb out of its place in the path.
            if value.is_empty() || value.contains('.') || !target.contains(k) {
                return Err("UPSTOX_ENDPOINT_REFUSED".into());
            }
            target = target.replacen(k, &value, 1);
        }
        if target.contains('{') {
            return Err("UPSTOX_ENDPOINT_REFUSED".into());
        }
        for (i, (k, v)) in query.iter().enumerate() {
            target.push(if i == 0 { '?' } else { '&' });
            target.push_str(k);
            target.push('=');
            percent_encode(v, &mut target);
        }
        let mut s = self.dial(API_HOST, deadline, stop)?;
        let head = format!(
            "GET {target} HTTP/1.1\r\nHost: {API_HOST}\r\nAccept: application/json\r\nAccept-Encoding: identity\r\nUser-Agent: nexus\r\nConnection: close\r\nAuthorization: Bearer "
        );
        // Sized up front so growing it leaves no stray copy of the token.
        let mut req = Vec::with_capacity(head.len() + token.0.len() + 4);
        req.extend_from_slice(head.as_bytes());
        req.extend_from_slice(&token.0);
        req.extend_from_slice(b"\r\n\r\n");
        let sent = s.write_all(&req).and_then(|()| s.flush());
        crate::secret::wipe(&mut req);
        sent.map_err(|_| NET)?;
        let head = read_head(&mut s, deadline, stop)?;
        match head.status {
            200 => {}
            300..=399 => return Err(REDIRECT_REFUSED.into()),
            401 | 403 => return Err(TOKEN_REFUSED.into()),
            429 => return Err(RATE_LIMITED.into()),
            _ => return Err(HTTP.into()),
        }
        let body = read_body(&mut s, head, deadline, stop)?;
        serde_json::from_slice(&body).map_err(|_| "UPSTOX_REPLY_BAD".into())
    }

    /// Opens the feed socket. It has no access to the token at all.
    pub fn ws_open(&self, url: &SocketUrl, stop: &AtomicBool) -> Result<Ws, String> {
        let deadline = Instant::now() + self.timeout;
        let mut s = self.dial(&url.host, deadline, stop)?;
        let key = base64(&random_bytes::<16>()?);
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nUser-Agent: nexus\r\n\r\n",
            url.target, url.host
        );
        s.write_all(req.as_bytes())
            .and_then(|()| s.flush())
            .map_err(|_| NET)?;
        let head = read_head(&mut s, deadline, stop)?;
        match head.status {
            101 => {}
            300..=399 => return Err(REDIRECT_REFUSED.into()),
            401 | 403 => return Err(SOCKET_DENIED.into()),
            _ => return Err(HTTP.into()),
        }
        // An extension we did not offer would change how frames read.
        if head.get("sec-websocket-accept") != Some(ws_accept(&key).as_str())
            || head.get("sec-websocket-extensions").is_some()
        {
            return Err(PROTOCOL.into());
        }
        Ok(Ws {
            s,
            buf: head.rest,
            partial: None,
        })
    }
}

/// A checked socket address. `check` is the only way to make one.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct SocketUrl {
    pub host: String,
    target: String,
}

impl std::fmt::Debug for SocketUrl {
    // The query holds a one-time sign-in code.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SocketUrl({})", self.host)
    }
}

impl SocketUrl {
    pub fn check(raw: &str, token: &Token) -> Result<Self, String> {
        let bad = || SOCKET_REFUSED.to_string();
        // Refuse what parsers disagree on before parsing.
        if raw.len() > 4096
            || !raw.bytes().all(|b| b.is_ascii_graphic())
            || raw.contains(['\\', '@', '#'])
            || token.occurs_in(raw)
        {
            return Err(bad());
        }
        let u = url::Url::parse(raw).map_err(|_| bad())?;
        if u.scheme() != "wss" || u.port_or_known_default() != Some(443) {
            return Err(bad());
        }
        let Some(url::Host::Domain(host)) = u.host() else {
            return Err(bad());
        };
        // Whole labels only: "evil-upstox.com" and "upstox.com.evil.com" fail.
        let sub = host
            .strip_suffix(SOCKET_DOMAIN)
            .and_then(|s| s.strip_suffix('.'))
            .ok_or_else(bad)?;
        let label =
            |l: &str| !l.is_empty() && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if !sub.split('.').all(label) {
            return Err(bad());
        }
        let mut target = u.path().to_string();
        if let Some(q) = u.query() {
            target.push('?');
            target.push_str(q);
        }
        Ok(Self {
            host: host.to_string(),
            target,
        })
    }
}

fn retry(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

fn check_time(deadline: Instant, stop: &AtomicBool) -> Result<(), String> {
    if stop.load(Ordering::SeqCst) {
        return Err(STOPPED.into());
    }
    if Instant::now() >= deadline {
        return Err(TIMEOUT.into());
    }
    Ok(())
}

fn read_some(
    s: &mut Tls,
    buf: &mut Vec<u8>,
    deadline: Instant,
    stop: &AtomicBool,
) -> Result<usize, String> {
    let mut chunk = [0u8; 16 * 1024];
    loop {
        // Checked every time so a slow drip cannot outlive the deadline.
        check_time(deadline, stop)?;
        match s.read(&mut chunk) {
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                return Ok(n);
            }
            Err(e) if retry(&e) => {}
            Err(_) => return Err(NET.into()),
        }
    }
}

struct Head {
    status: u16,
    headers: Vec<(String, String)>,
    rest: Vec<u8>,
}

impl Head {
    fn get(&self, name: &str) -> Option<&str> {
        let mut hits = self.headers.iter().filter(|(k, _)| k == name);
        hits.next().map(|(_, v)| v.as_str())
    }
}

fn read_head(s: &mut Tls, deadline: Instant, stop: &AtomicBool) -> Result<Head, String> {
    let mut buf = Vec::new();
    let end = loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p;
        }
        if buf.len() > MAX_HEAD {
            return Err(HTTP.into());
        }
        if read_some(s, &mut buf, deadline, stop)? == 0 {
            return Err(NET.into());
        }
    };
    let text = std::str::from_utf8(&buf[..end]).map_err(|_| HTTP)?;
    let mut lines = text.split("\r\n");
    let mut first = lines.next().unwrap_or("").split(' ');
    if !matches!(first.next(), Some("HTTP/1.1" | "HTTP/1.0")) {
        return Err(HTTP.into());
    }
    let status = first.next().and_then(|c| c.parse().ok()).ok_or(HTTP)?;
    let headers = lines
        .map(|l| {
            let (k, v) = l.split_once(':').ok_or(HTTP)?;
            Ok((k.to_ascii_lowercase(), v.trim().to_string()))
        })
        .collect::<Result<_, String>>()?;
    let rest = buf[end + 4..].to_vec();
    Ok(Head {
        status,
        headers,
        rest,
    })
}

fn read_body(
    s: &mut Tls,
    head: Head,
    deadline: Instant,
    stop: &AtomicBool,
) -> Result<Vec<u8>, String> {
    let is = |v: Option<&str>, want: &str| v.is_some_and(|v| v.eq_ignore_ascii_case(want));
    let encoding = head.get("content-encoding");
    if encoding.is_some() && !is(encoding, "identity") {
        return Err(HTTP.into());
    }
    let chunked = is(head.get("transfer-encoding"), "chunked");
    if !chunked && head.get("transfer-encoding").is_some() {
        return Err(HTTP.into());
    }
    let length = match head.get("content-length") {
        Some(v) if !chunked => Some(v.parse::<usize>().map_err(|_| HTTP)?),
        _ => None,
    };
    if length.is_some_and(|n| n > MAX_BODY) {
        return Err(HTTP.into());
    }
    let mut buf = head.rest;
    loop {
        if chunked {
            if let Some(body) = dechunk(&buf)? {
                return Ok(body);
            }
        } else if let Some(n) = length.filter(|n| buf.len() >= *n) {
            buf.truncate(n);
            return Ok(buf);
        }
        // Chunk framing may add to the body, never double it here.
        if buf.len() > MAX_BODY * 2 || (!chunked && buf.len() > MAX_BODY) {
            return Err(HTTP.into());
        }
        if read_some(s, &mut buf, deadline, stop)? == 0 {
            return if chunked || length.is_some() {
                Err(NET.into())
            } else {
                Ok(buf)
            };
        }
    }
}

/// None until the last chunk has arrived.
fn dechunk(raw: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let mut parts = Vec::new();
    let (mut at, mut total) = (0usize, 0usize);
    loop {
        let line = &raw[at..];
        let Some(eol) = line.iter().take(130).position(|b| *b == b'\r') else {
            return if line.len() > 128 {
                Err(HTTP.into())
            } else {
                Ok(None)
            };
        };
        let size = std::str::from_utf8(&line[..eol]).map_err(|_| HTTP)?;
        let size = size.split(';').next().unwrap_or("").trim();
        if size.is_empty() || size.len() > 7 || !size.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(HTTP.into());
        }
        let size = usize::from_str_radix(size, 16).map_err(|_| HTTP)?;
        let start = at + eol + 2;
        total += size;
        if total > MAX_BODY {
            return Err(HTTP.into());
        }
        if raw.len() < start + size + 2 {
            return Ok(None);
        }
        if raw[start - 1] != b'\n' || (size > 0 && &raw[start + size..start + size + 2] != b"\r\n")
        {
            return Err(HTTP.into());
        }
        if size == 0 {
            return Ok(Some(parts.concat()));
        }
        parts.push(&raw[start..start + size]);
        at = start + size + 2;
    }
}

fn percent_encode(v: &str, out: &mut String) {
    for b in v.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b',') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
}

// ------------------------------------------------------------ websocket

pub(super) fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let at = |i: usize| u32::from(*c.get(i).unwrap_or(&0));
        let n = at(0) << 16 | at(1) << 8 | at(2);
        for i in 0..4 {
            out.push(if i <= c.len() {
                T[(n >> (18 - 6 * i)) as usize & 63] as char
            } else {
                '='
            });
        }
    }
    out
}

pub(super) fn ws_accept(key: &str) -> String {
    let d = digest::digest(
        &digest::SHA1_FOR_LEGACY_USE_ONLY,
        format!("{key}{WS_GUID}").as_bytes(),
    );
    base64(d.as_ref())
}

pub(super) fn random_bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut b = [0u8; N];
    SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| "UPSTOX_RANDOM")?;
    Ok(b)
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Frame {
    pub fin: bool,
    pub opcode: u8,
    pub payload: Vec<u8>,
}

/// One server frame from the front of `buf` and its size, or None when more
/// bytes are needed. Server frames must be unmasked (RFC 6455 5.1).
pub(super) fn parse_frame(buf: &[u8]) -> Result<Option<(Frame, usize)>, String> {
    let bad = || Err(PROTOCOL.to_string());
    let [b0, b1, ..] = *buf else {
        return Ok(None);
    };
    if b0 & 0x70 != 0 || b1 & 0x80 != 0 {
        return bad();
    }
    let (fin, opcode) = (b0 & 0x80 != 0, b0 & 0x0f);
    let (len, head) = match b1 & 0x7f {
        126 => match buf.get(2..4) {
            Some(b) => (u64::from(u16::from_be_bytes([b[0], b[1]])), 4),
            None => return Ok(None),
        },
        127 => match buf.get(2..10) {
            Some(b) => (b.iter().fold(0, |n, b| n << 8 | u64::from(*b)), 10),
            None => return Ok(None),
        },
        n => (u64::from(n), 2),
    };
    if len > MAX_MESSAGE as u64 || (opcode >= 8 && (len > 125 || !fin)) {
        return bad();
    }
    if !matches!(opcode, 0..=2 | 8..=10) {
        return bad();
    }
    let total = head + len as usize;
    Ok(buf.get(head..total).map(|p| {
        let payload = p.to_vec();
        let frame = Frame {
            fin,
            opcode,
            payload,
        };
        (frame, total)
    }))
}

/// Client frames are masked (RFC 6455 5.3).
fn client_frame(opcode: u8, payload: &[u8]) -> Result<Vec<u8>, String> {
    let mask: [u8; 4] = random_bytes()?;
    let mut out = vec![0x80 | opcode];
    match payload.len() {
        n @ 0..=125 => out.push(0x80 | n as u8),
        n @ 126..=0xffff => {
            out.push(0x80 | 126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        _ => return Err(PROTOCOL.into()),
    }
    out.extend_from_slice(&mask);
    out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    Ok(out)
}

pub(super) enum WsEvent {
    Binary(Vec<u8>),
    /// A whole frame that carries no data: ping, pong, text or a fragment.
    Alive,
    Quiet,
}

pub(super) struct Ws {
    s: Tls,
    buf: Vec<u8>,
    /// Opcode and bytes so far of a fragmented message.
    partial: Option<(u8, Vec<u8>)>,
}

impl Ws {
    pub fn send(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        let frame = client_frame(opcode, payload)?;
        self.s
            .write_all(&frame)
            .and_then(|()| self.s.flush())
            .map_err(|_| NET.to_string())
    }

    /// The next event, or `Quiet` after about a tenth of a second of silence.
    pub fn next(&mut self) -> Result<WsEvent, String> {
        if let Some((frame, used)) = parse_frame(&self.buf)? {
            self.buf.drain(..used);
            return self.accept(frame);
        }
        let mut chunk = [0u8; 16 * 1024];
        match self.s.read(&mut chunk) {
            Ok(0) => Err("UPSTOX_CLOSED".into()),
            Ok(n) => {
                self.buf.extend_from_slice(&chunk[..n]);
                match parse_frame(&self.buf)? {
                    Some((frame, used)) => {
                        self.buf.drain(..used);
                        self.accept(frame)
                    }
                    None => Ok(WsEvent::Quiet),
                }
            }
            Err(e) if retry(&e) => Ok(WsEvent::Quiet),
            Err(_) => Err("UPSTOX_CLOSED".into()),
        }
    }

    fn accept(&mut self, f: Frame) -> Result<WsEvent, String> {
        match f.opcode {
            0x8 => {
                let _ = self.send(0x8, &[]);
                return Err("UPSTOX_CLOSED".into());
            }
            0x9 => {
                self.send(0xA, &f.payload)?;
                return Ok(WsEvent::Alive);
            }
            0xA => return Ok(WsEvent::Alive),
            _ => {}
        }
        let (opcode, mut data) = match (f.opcode, self.partial.take()) {
            (0, Some(p)) => p,
            (op @ 1..=2, None) => (op, Vec::new()),
            // A stray continuation, or a new message inside another one.
            _ => return Err(PROTOCOL.into()),
        };
        if data.len() + f.payload.len() > MAX_MESSAGE {
            return Err(PROTOCOL.into());
        }
        data.extend_from_slice(&f.payload);
        if !f.fin {
            self.partial = Some((opcode, data));
            return Ok(WsEvent::Alive);
        }
        Ok(if opcode == 2 {
            WsEvent::Binary(data)
        } else {
            WsEvent::Alive
        })
    }
}
