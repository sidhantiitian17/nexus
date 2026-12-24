//! Secret-blind authenticated proxy bridge.
//!
//! Chrome cannot use proxy credentials from the environment, and passing
//! them in `--proxy-server` would expose them in the process list. When the
//! environment provides an authenticated proxy (HTTPS_PROXY etc.), Nexus
//! starts a loopback-only forward proxy that injects Proxy-Authorization
//! itself. Chrome only ever sees `http://127.0.0.1:<ephemeral>`; the secret
//! stays inside this process and is never logged.

use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const MAX_HEADER_BYTES: usize = 64 * 1024;
const GATE_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_GATE_CONNS: usize = 256;

/// Host-level egress guard invoked with a normalized host string
/// (lowercase, canonical IP, IPv6 bracketed, trailing dot preserved)
/// before any DNS lookup, direct dial, or upstream proxy request.
/// Agent47: guard judges (host, port) — SOCKS sees both, and an
/// origin-pinned bundle site must bind its port at this layer too.
pub type HostGuard = Arc<dyn Fn(&str, u16) -> bool + Send + Sync>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EgressStats {
    pub allowed: u64,
    pub blocked: u64,
    pub last_blocked_host: Option<String>,
}

pub struct EgressGate {
    pub port: u16,
    stats: Arc<Mutex<EgressStats>>,
    shutdown: Arc<AtomicBool>,
}

impl EgressGate {
    pub fn stats(&self) -> EgressStats {
        self.stats.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

impl Drop for EgressGate {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

#[derive(Clone)]
pub struct ProxyConfig {
    pub host: String,
    pub port: u16,
    auth_header: Option<String>,
}

impl std::fmt::Debug for ProxyConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxyConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("auth", &self.auth_header.as_ref().map(|_| "[redacted]"))
            .finish()
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            // Byte-slice, never str-slice: non-ASCII after '%' must
            // not panic on a char boundary.
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(TABLE[(b[0] >> 2) as usize] as char);
        out.push(TABLE[(((b[0] & 3) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(((b[1] & 15) << 2) | (b[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(b[2] & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Parses `scheme://[user:pass@]host:port` proxy URLs. Only http proxies
/// are supported as upstream; the scheme describes the proxy protocol.
pub fn parse_proxy_url(raw: &str) -> Option<ProxyConfig> {
    let raw = raw.trim();
    let (scheme, _) = raw.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    let parsed = url::Url::parse(raw).ok()?;
    if parsed.scheme() != "http" {
        return None;
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return None;
    }
    let raw_host = parsed.host_str()?;
    let host = raw_host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(raw_host);
    if host.is_empty() {
        return None;
    }
    // The url crate drops the default port (`:80`) and an empty
    // password's colon (`TOKEN:@`), both of which are meaningful in a
    // proxy URL. Recover the explicit port and raw userinfo from the
    // authority text; an explicit port is required (legacy contract).
    let authority = raw.split_once("://")?.1.split(['/', '?', '#']).next()?;
    let (raw_userinfo, hostport) = match authority.rsplit_once('@') {
        Some((u, h)) => (Some(u), h),
        None => (None, authority),
    };
    let port_str = if let Some(rest) = hostport.strip_prefix('[') {
        rest.split_once(']')?.1.strip_prefix(':')?
    } else {
        hostport.rsplit_once(':')?.1
    };
    let port: u16 = port_str.parse().ok()?;
    if port == 0 {
        return None;
    }
    let auth_header = raw_userinfo.map(|u| {
        let decoded = percent_decode(u);
        format!("Basic {}", base64_encode(decoded.as_bytes()))
    });
    Some(ProxyConfig {
        host: host.to_string(),
        port,
        auth_header,
    })
}

/// Checked environment proxy parsing. Returns `Ok(None)` only when no
/// proxy variable is configured (or all are blank). If a proxy variable
/// is set with an invalid or unsupported scheme/URL, returns `Err` so
/// callers never fall back silently to a direct connection.
pub fn proxy_from_env_checked() -> io::Result<Option<ProxyConfig>> {
    for key in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        if let Ok(v) = std::env::var(key) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return parse_proxy_url(trimmed).map(Some).ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("invalid proxy configuration in {key}"),
                    )
                });
            }
        }
    }
    Ok(None)
}

#[allow(dead_code)]
pub fn proxy_from_env() -> Option<ProxyConfig> {
    proxy_from_env_checked().ok().flatten()
}

pub fn no_proxy_from_env() -> Option<String> {
    std::env::var("NO_PROXY")
        .or_else(|_| std::env::var("no_proxy"))
        .ok()
        .filter(|s| !s.trim().is_empty())
}

pub fn proxy_bypass_list() -> String {
    let raw = std::env::var("NO_PROXY")
        .or_else(|_| std::env::var("no_proxy"))
        .unwrap_or_default();
    let mut parts: Vec<String> = raw
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !s.contains(':') || s == "::1")
        .collect();
    for local in ["localhost", "127.0.0.1"] {
        if !parts.iter().any(|p| p == local) {
            parts.push(local.to_string());
        }
    }
    parts.join(";")
}

pub struct ProxyBridge {
    pub port: u16,
    shutdown: Arc<AtomicBool>,
}

impl Drop for ProxyBridge {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        // Wake the accept loop so it can observe shutdown.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

fn read_headers(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    loop {
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            return Ok(buf);
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "headers too large",
            ));
        }
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Ok(buf);
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn split_headers(buf: &[u8]) -> (String, Vec<u8>) {
    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
        (
            String::from_utf8_lossy(&buf[..pos]).into_owned(),
            buf[pos + 4..].to_vec(),
        )
    } else {
        (String::from_utf8_lossy(buf).into_owned(), Vec::new())
    }
}

fn is_http_200_status(status_line: &str) -> bool {
    let mut parts = status_line.split_ascii_whitespace();
    let Some(version) = parts.next() else {
        return false;
    };
    let Some(code) = parts.next() else {
        return false;
    };
    (version == "HTTP/1.1" || version == "HTTP/1.0") && code == "200"
}

fn connect_with_timeout(
    host: &str,
    ip: Option<IpAddr>,
    port: u16,
    timeout: Duration,
) -> io::Result<TcpStream> {
    if let Some(addr) = ip {
        return TcpStream::connect_timeout(&SocketAddr::new(addr, port), timeout);
    }
    let deadline = Instant::now() + timeout;
    let addrs: Vec<SocketAddr> = (host, port).to_socket_addrs()?.collect();
    if addrs.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "host resolved to no addresses",
        ));
    }
    let mut last_err = None;
    for addr in addrs {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            last_err = Some(io::Error::new(
                io::ErrorKind::TimedOut,
                "direct connect timed out",
            ));
            break;
        }
        match TcpStream::connect_timeout(&addr, rem) {
            Ok(s) => return Ok(s),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err
        .unwrap_or_else(|| io::Error::new(io::ErrorKind::ConnectionRefused, "connect failed")))
}

fn connect_via_upstream(
    cfg: &ProxyConfig,
    target_host_port: &str,
    timeout: Duration,
) -> io::Result<(TcpStream, Vec<u8>)> {
    let ip = cfg.host.parse::<IpAddr>().ok();
    let mut upstream = connect_with_timeout(&cfg.host, ip, cfg.port, timeout)?;
    let _ = upstream.set_read_timeout(Some(timeout));
    let _ = upstream.set_write_timeout(Some(timeout));
    let mut req = format!("CONNECT {target_host_port} HTTP/1.1\r\nHost: {target_host_port}\r\n");
    if let Some(auth) = &cfg.auth_header {
        req.push_str(&format!("Proxy-Authorization: {auth}\r\n"));
    }
    req.push_str("\r\n");
    upstream.write_all(req.as_bytes())?;
    let resp_raw = read_headers(&mut upstream)?;
    let (resp_head, resp_rest) = split_headers(&resp_raw);
    let status_ok = resp_head.lines().next().is_some_and(is_http_200_status);
    if !status_ok {
        return Err(io::Error::new(
            io::ErrorKind::ConnectionRefused,
            "upstream CONNECT refused",
        ));
    }
    Ok((upstream, resp_rest))
}

fn relay(mut client: TcpStream, mut upstream: TcpStream) {
    let _ = client.set_read_timeout(None);
    let _ = client.set_write_timeout(None);
    let _ = upstream.set_read_timeout(None);
    let _ = upstream.set_write_timeout(None);
    let handle = match (client.try_clone(), upstream.try_clone()) {
        (Ok(mut c2), Ok(mut u2)) => Some(thread::spawn(move || {
            let _ = io::copy(&mut c2, &mut u2);
            let _ = u2.shutdown(std::net::Shutdown::Write);
        })),
        _ => None,
    };
    let _ = io::copy(&mut upstream, &mut client);
    let _ = client.shutdown(std::net::Shutdown::Write);
    if let Some(h) = handle {
        let _ = h.join();
    }
}

fn handle_conn(mut client: TcpStream, cfg: ProxyConfig) {
    let _ = client.set_read_timeout(Some(Duration::from_secs(30)));
    let Ok(raw) = read_headers(&mut client) else {
        return;
    };
    if raw.is_empty() {
        return;
    }
    let (head, rest) = split_headers(&raw);
    let mut lines = head.lines();
    let Some(request_line) = lines.next() else {
        return;
    };
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let version = parts.next().unwrap_or("HTTP/1.1");

    let upstream = if method.eq_ignore_ascii_case("CONNECT") {
        let Ok((mut upstream, resp_rest)) =
            connect_via_upstream(&cfg, target, GATE_HANDSHAKE_TIMEOUT)
        else {
            let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n");
            return;
        };
        if client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .is_err()
        {
            return;
        }
        if !rest.is_empty() {
            let _ = upstream.write_all(&rest);
        }
        if !resp_rest.is_empty() {
            let _ = client.write_all(&resp_rest);
        }
        upstream
    } else {
        let Ok(mut upstream) = connect_with_timeout(
            &cfg.host,
            cfg.host.parse::<IpAddr>().ok(),
            cfg.port,
            CONNECT_TIMEOUT,
        ) else {
            let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n");
            return;
        };
        let _ = upstream.set_read_timeout(Some(Duration::from_secs(30)));
        // Plain HTTP forward: absolute-URI request line goes to upstream as-is.
        let mut req = format!("{method} {target} {version}\r\n");
        for line in lines {
            if line.to_ascii_lowercase().starts_with("proxy-") {
                continue;
            }
            req.push_str(line);
            req.push_str("\r\n");
        }
        if let Some(auth) = &cfg.auth_header {
            req.push_str(&format!("Proxy-Authorization: {auth}\r\n"));
        }
        req.push_str("\r\n");
        if upstream.write_all(req.as_bytes()).is_err() {
            return;
        }
        if !rest.is_empty() && upstream.write_all(&rest).is_err() {
            return;
        }
        upstream
    };

    relay(client, upstream);
}

enum NoProxyRule {
    Any,
    Cidr { addr: IpAddr, prefix: u8 },
    Ip { addr: IpAddr, port: Option<u16> },
    Domain { suffix: String, port: Option<u16> },
}

fn split_host_and_port(token: &str) -> Option<(&str, Option<u16>)> {
    if let Some(rest) = token.strip_prefix('[') {
        let (addr, after) = rest.split_once(']')?;
        if after.is_empty() {
            return Some((addr, None));
        }
        let port_str = after.strip_prefix(':')?;
        let port = port_str.parse::<u16>().ok()?;
        if port == 0 {
            return None;
        }
        return Some((addr, Some(port)));
    }
    if let Some((host, port_str)) = token.rsplit_once(':') {
        if host.contains(':') {
            // Bare IPv6 address without brackets or port.
            return Some((token, None));
        }
        let port = port_str.parse::<u16>().ok()?;
        if port == 0 {
            return None;
        }
        return Some((host, Some(port)));
    }
    Some((token, None))
}

fn parse_no_proxy(raw: Option<&str>) -> Vec<NoProxyRule> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    let mut rules = Vec::new();
    for entry in raw.split(',') {
        let token = entry.trim();
        if token.is_empty() {
            continue;
        }
        if token == "*" {
            rules.push(NoProxyRule::Any);
            continue;
        }
        if let Some((ip_part, prefix_part)) = token.split_once('/') {
            let ip_clean = ip_part
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .unwrap_or(ip_part);
            if let (Ok(addr), Ok(prefix)) = (ip_clean.parse::<IpAddr>(), prefix_part.parse::<u8>())
            {
                let max_prefix = match addr {
                    IpAddr::V4(_) => 32,
                    IpAddr::V6(_) => 128,
                };
                if prefix <= max_prefix {
                    rules.push(NoProxyRule::Cidr { addr, prefix });
                }
            }
            continue;
        }
        let Some((host_part, port)) = split_host_and_port(token) else {
            continue;
        };
        if host_part.is_empty() {
            continue;
        }
        if let Ok(addr) = host_part.parse::<IpAddr>() {
            rules.push(NoProxyRule::Ip { addr, port });
            continue;
        }
        let suffix = host_part
            .trim_start_matches('.')
            .trim_end_matches('.')
            .to_ascii_lowercase();
        if !suffix.is_empty() {
            rules.push(NoProxyRule::Domain { suffix, port });
        }
    }
    rules
}

fn ip_in_cidr(ip: IpAddr, net: IpAddr, prefix: u8) -> bool {
    match (ip, net) {
        (IpAddr::V4(a), IpAddr::V4(b)) => {
            if prefix == 0 {
                return true;
            }
            let mask = u32::MAX << (32 - prefix);
            (u32::from(a) & mask) == (u32::from(b) & mask)
        }
        (IpAddr::V6(a), IpAddr::V6(b)) => {
            if prefix == 0 {
                return true;
            }
            let mask = u128::MAX << (128 - prefix);
            (u128::from(a) & mask) == (u128::from(b) & mask)
        }
        _ => false,
    }
}

fn no_proxy_matches(rules: &[NoProxyRule], host: &str, ip: Option<IpAddr>, port: u16) -> bool {
    let host_clean = host.trim_end_matches('.').to_ascii_lowercase();
    for rule in rules {
        match rule {
            NoProxyRule::Any => return true,
            NoProxyRule::Cidr { addr, prefix } => {
                if let Some(target_ip) = ip {
                    if ip_in_cidr(target_ip, *addr, *prefix) {
                        return true;
                    }
                }
            }
            NoProxyRule::Ip {
                addr,
                port: rule_port,
            } => {
                if rule_port.is_none_or(|p| p == port) && ip == Some(*addr) {
                    return true;
                }
            }
            NoProxyRule::Domain {
                suffix,
                port: rule_port,
            } => {
                if !rule_port.is_none_or(|p| p == port) {
                    continue;
                }
                if host_clean == *suffix
                    || (host_clean.len() > suffix.len()
                        && host_clean.ends_with(suffix.as_str())
                        && host_clean.as_bytes()[host_clean.len() - suffix.len() - 1] == b'.')
                {
                    return true;
                }
            }
        }
    }
    false
}

fn is_loopback_or_link_local(host: &str, ip: Option<IpAddr>) -> bool {
    match ip {
        Some(IpAddr::V4(v4)) => v4.is_loopback() || v4.is_link_local(),
        Some(IpAddr::V6(v6)) => v6.is_loopback() || (v6.segments()[0] & 0xffc0) == 0xfe80,
        None => host.trim_end_matches('.').eq_ignore_ascii_case("localhost"),
    }
}

struct ParsedTarget {
    /// Normalized host string passed to `HostGuard` and stored in stats:
    /// lowercase, IP canonical, IPv6 bracketed, trailing dot preserved.
    host: String,
    /// Parsed IP when target is an IPv4/IPv6 literal (or normalized IP domain).
    ip: Option<IpAddr>,
    port: u16,
}

fn socks5_reply(stream: &mut TcpStream, rep: u8) {
    let _ = stream.write_all(&[0x05, rep, 0x00, 0x01, 0, 0, 0, 0, 0, 0]);
}

fn normalize_host_for_guard(host_for_url: &str) -> Option<(String, Option<IpAddr>)> {
    let parsed = url::Url::parse(&format!("http://{host_for_url}/")).ok()?;
    if parsed.scheme() != "http"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
        || parsed.path() != "/"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host.is_empty() || host == "." {
        return None;
    }
    let ip = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&host)
        .parse::<IpAddr>()
        .ok();
    Some((host, ip))
}

fn read_socks5_target(client: &mut TcpStream) -> Option<ParsedTarget> {
    // 1. Greeting: VER, NMETHODS, METHODS[NMETHODS]. No-auth (0x00) only.
    let mut hdr = [0u8; 2];
    if client.read_exact(&mut hdr).is_err() {
        return None;
    }
    if hdr[0] != 0x05 || hdr[1] == 0 {
        return None;
    }
    let mut methods = vec![0u8; hdr[1] as usize];
    if client.read_exact(&mut methods).is_err() {
        return None;
    }
    if !methods.contains(&0x00) {
        let _ = client.write_all(&[0x05, 0xFF]);
        return None;
    }
    if client.write_all(&[0x05, 0x00]).is_err() {
        return None;
    }

    // 2. Request: VER, CMD, RSV, ATYP. CONNECT (0x01) only.
    let mut req = [0u8; 4];
    if client.read_exact(&mut req).is_err() {
        return None;
    }
    if req[0] != 0x05 || req[2] != 0x00 {
        socks5_reply(client, 0x01);
        return None;
    }
    if req[1] != 0x01 {
        socks5_reply(client, 0x07);
        return None;
    }
    let (host, ip) = match req[3] {
        0x01 => {
            let mut b = [0u8; 4];
            if client.read_exact(&mut b).is_err() {
                return None;
            }
            let v4 = Ipv4Addr::from(b);
            match normalize_host_for_guard(&v4.to_string()) {
                Some(h) => h,
                None => {
                    socks5_reply(client, 0x01);
                    return None;
                }
            }
        }
        0x04 => {
            let mut b = [0u8; 16];
            if client.read_exact(&mut b).is_err() {
                return None;
            }
            let v6 = Ipv6Addr::from(b);
            match normalize_host_for_guard(&format!("[{v6}]")) {
                Some(h) => h,
                None => {
                    socks5_reply(client, 0x01);
                    return None;
                }
            }
        }
        0x03 => {
            let mut len_b = [0u8; 1];
            if client.read_exact(&mut len_b).is_err() {
                return None;
            }
            let len = len_b[0] as usize;
            if len == 0 {
                socks5_reply(client, 0x01);
                return None;
            }
            let mut raw = vec![0u8; len];
            if client.read_exact(&mut raw).is_err() {
                return None;
            }
            if raw.iter().any(|&b| {
                !b.is_ascii_graphic()
                    || matches!(
                        b,
                        b'%' | b'/' | b'\\' | b'?' | b'#' | b'@' | b':' | b'[' | b']'
                    )
            }) {
                socks5_reply(client, 0x01);
                return None;
            }
            let Ok(raw_str) = std::str::from_utf8(&raw) else {
                socks5_reply(client, 0x01);
                return None;
            };
            match normalize_host_for_guard(raw_str) {
                Some(h) => h,
                None => {
                    socks5_reply(client, 0x01);
                    return None;
                }
            }
        }
        _ => {
            socks5_reply(client, 0x08);
            return None;
        }
    };

    let mut port_b = [0u8; 2];
    if client.read_exact(&mut port_b).is_err() {
        return None;
    }
    let port = u16::from_be_bytes(port_b);
    if port == 0 {
        socks5_reply(client, 0x01);
        return None;
    }
    Some(ParsedTarget { host, ip, port })
}

struct ActiveConnGuard(Arc<AtomicUsize>);

impl Drop for ActiveConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn handle_gate_conn(
    mut client: TcpStream,
    guard: HostGuard,
    upstream: Option<ProxyConfig>,
    no_proxy_rules: Arc<Vec<NoProxyRule>>,
    stats: Arc<Mutex<EgressStats>>,
) {
    let _ = client.set_read_timeout(Some(GATE_HANDSHAKE_TIMEOUT));
    let _ = client.set_write_timeout(Some(GATE_HANDSHAKE_TIMEOUT));
    let Some(target) = read_socks5_target(&mut client) else {
        return;
    };

    // Guard ALWAYS runs before DNS lookup, direct dial, or upstream proxy.
    if !guard(&target.host, target.port) {
        if let Ok(mut s) = stats.lock() {
            s.blocked += 1;
            s.last_blocked_host = Some(target.host);
        }
        socks5_reply(&mut client, 0x02);
        return;
    }
    if let Ok(mut s) = stats.lock() {
        s.allowed += 1;
    }

    let dial_host = target
        .host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&target.host);
    // NO_PROXY and loopback/link-local are routing hints only — never a guard bypass.
    let use_direct = upstream.is_none()
        || is_loopback_or_link_local(dial_host, target.ip)
        || no_proxy_matches(&no_proxy_rules, &target.host, target.ip, target.port);

    let (upstream_stream, resp_rest) = if use_direct {
        match connect_with_timeout(dial_host, target.ip, target.port, CONNECT_TIMEOUT) {
            Ok(s) => (s, Vec::new()),
            Err(_) => {
                socks5_reply(&mut client, 0x05);
                return;
            }
        }
    } else {
        let cfg = upstream.as_ref().unwrap();
        let target_hp = format!("{}:{}", target.host, target.port);
        // Upstream failure or refusal NEVER falls back to direct.
        match connect_via_upstream(cfg, &target_hp, CONNECT_TIMEOUT) {
            Ok(pair) => pair,
            Err(_) => {
                socks5_reply(&mut client, 0x05);
                return;
            }
        }
    };

    if client
        .write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
        .is_err()
    {
        return;
    }
    if !resp_rest.is_empty() && client.write_all(&resp_rest).is_err() {
        return;
    }
    relay(client, upstream_stream);
}

pub fn start_egress_gate(
    guard: HostGuard,
    upstream: Option<ProxyConfig>,
    no_proxy_raw: Option<String>,
) -> io::Result<EgressGate> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    let stats = Arc::new(Mutex::new(EgressStats::default()));
    let shutdown = Arc::new(AtomicBool::new(false));
    let active = Arc::new(AtomicUsize::new(0));
    let no_proxy_rules = Arc::new(parse_no_proxy(no_proxy_raw.as_deref()));

    let flag = shutdown.clone();
    let stats_bg = stats.clone();
    thread::spawn(move || {
        for conn in listener.incoming() {
            if flag.load(Ordering::SeqCst) {
                break;
            }
            match conn {
                Ok(mut stream) => {
                    let prev = active.fetch_add(1, Ordering::SeqCst);
                    if prev >= MAX_GATE_CONNS {
                        active.fetch_sub(1, Ordering::SeqCst);
                        let _ = stream.write_all(&[0x05, 0x01]);
                        continue;
                    }
                    let conn_guard = ActiveConnGuard(active.clone());
                    let g = guard.clone();
                    let u = upstream.clone();
                    let np = no_proxy_rules.clone();
                    let st = stats_bg.clone();
                    thread::spawn(move || {
                        let _cap = conn_guard;
                        handle_gate_conn(stream, g, u, np, st);
                    });
                }
                // A transient accept error (e.g. EMFILE) must not kill
                // the gate for the session while has_egress_gate()
                // still reports true; back off and keep accepting.
                Err(_) => thread::sleep(Duration::from_millis(10)),
            }
        }
    });

    Ok(EgressGate {
        port,
        stats,
        shutdown,
    })
}

pub fn start_bridge(cfg: ProxyConfig) -> io::Result<ProxyBridge> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    let shutdown = Arc::new(AtomicBool::new(false));
    let flag = shutdown.clone();
    thread::spawn(move || {
        for conn in listener.incoming() {
            if flag.load(Ordering::SeqCst) {
                break;
            }
            match conn {
                Ok(stream) => {
                    let c = cfg.clone();
                    thread::spawn(move || handle_conn(stream, c));
                }
                Err(_) => thread::sleep(Duration::from_millis(10)),
            }
        }
    });
    Ok(ProxyBridge { port, shutdown })
}

/// Extracts SubjectPublicKeyInfo SHA-256 hashes (base64) from PEM certs so
/// Chrome can trust exactly the CA bundle the environment already trusts
/// (SSL_CERT_FILE), via --ignore-certificate-errors-spki-list. This is how
/// an isolated Chrome profile honours a corporate/egress MITM CA without
/// disabling certificate verification generally.
pub fn spki_hashes_from_pem(pem: &str) -> Vec<String> {
    let mut hashes = Vec::new();
    let mut rest = pem;
    while let Some(start) = rest.find("-----BEGIN CERTIFICATE-----") {
        let after = &rest[start + 27..];
        let Some(end) = after.find("-----END CERTIFICATE-----") else {
            break;
        };
        let b64: String = after[..end]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        if let Some(der) = base64_decode(&b64) {
            if let Some(spki) = extract_spki(&der) {
                let digest = ring::digest::digest(&ring::digest::SHA256, spki);
                hashes.push(base64_encode(digest.as_ref()));
            }
        }
        rest = &after[end + 25..];
    }
    hashes
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for chunk in bytes.chunks(4) {
        if chunk.len() < 2 {
            return None;
        }
        let mut acc: u32 = 0;
        let mut pad = 0;
        for i in 0..4 {
            acc <<= 6;
            match chunk.get(i) {
                Some(b'=') => pad += 1,
                Some(&c) => acc |= val(c)?,
                None => pad += 1,
            }
        }
        out.push((acc >> 16) as u8);
        if pad < 2 {
            out.push((acc >> 8) as u8);
        }
        if pad < 1 {
            out.push(acc as u8);
        }
    }
    Some(out)
}

/// Minimal ASN.1 TLV reader: returns (tag, header_len, content_len).
fn read_tlv(data: &[u8], offset: usize) -> Option<(u8, usize, usize)> {
    let tag = *data.get(offset)?;
    let first_len = *data.get(offset + 1)?;
    if first_len & 0x80 == 0 {
        Some((tag, 2, first_len as usize))
    } else {
        let n = (first_len & 0x7f) as usize;
        if n == 0 || n > 4 {
            return None;
        }
        let mut len: usize = 0;
        for i in 0..n {
            len = (len << 8) | *data.get(offset + 2 + i)? as usize;
        }
        Some((tag, 2 + n, len))
    }
}

fn extract_spki(der: &[u8]) -> Option<&[u8]> {
    // Certificate ::= SEQUENCE { tbsCertificate SEQUENCE { ... } }
    let (tag, hdr, _) = read_tlv(der, 0)?;
    if tag != 0x30 {
        return None;
    }
    let tbs_start = hdr;
    let (tag, hdr, _) = read_tlv(der, tbs_start)?;
    if tag != 0x30 {
        return None;
    }
    let mut pos = tbs_start + hdr;
    // Optional [0] explicit version.
    let (tag, hdr, len) = read_tlv(der, pos)?;
    if tag == 0xa0 {
        pos += hdr + len;
    }
    // serial, signature, issuer, validity, subject = 5 fields, then SPKI.
    for _ in 0..5 {
        let (_, hdr, len) = read_tlv(der, pos)?;
        pos += hdr + len;
    }
    let (tag, hdr, len) = read_tlv(der, pos)?;
    if tag != 0x30 {
        return None;
    }
    der.get(pos..pos + hdr + len)
}

/// SPKI hashes for the CA bundle the environment trusts, if any.
/// The certificate file that the person set for a proxy, when it holds one.
pub fn env_ca_pem() -> Option<String> {
    ["NEXUS_CA_CERT_FILE", "SSL_CERT_FILE"]
        .iter()
        .filter_map(|k| std::fs::read_to_string(std::env::var(k).ok()?).ok())
        .find(|pem| !spki_hashes_from_pem(pem).is_empty())
}

pub fn env_ca_spki_hashes() -> Vec<String> {
    for key in ["NEXUS_CA_CERT_FILE", "SSL_CERT_FILE"] {
        if let Ok(path) = std::env::var(key) {
            if let Ok(pem) = std::fs::read_to_string(&path) {
                let hashes = spki_hashes_from_pem(&pem);
                if !hashes.is_empty() {
                    return hashes;
                }
            }
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_authenticated_proxy_without_leaking_in_debug() {
        let cfg = parse_proxy_url("http://user:s3cret@proxy.local:3128").unwrap();
        assert_eq!(cfg.host, "proxy.local");
        assert_eq!(cfg.port, 3128);
        let dbg = format!("{cfg:?}");
        assert!(!dbg.contains("s3cret"));
        assert!(dbg.contains("[redacted]"));
    }

    #[test]
    fn parses_unauthenticated_and_percent_encoded() {
        let cfg = parse_proxy_url("http://proxy.local:8080").unwrap();
        assert!(cfg.auth_header.is_none());
        let cfg = parse_proxy_url("http://us%40er:p%3Ass@proxy.local:3128").unwrap();
        // us@er:p:ss -> base64
        assert_eq!(cfg.auth_header.as_deref(), Some("Basic dXNAZXI6cDpzcw=="));
        // Explicit default port :80 must survive (url crate drops it).
        let cfg = parse_proxy_url("http://proxy.corp:80").unwrap();
        assert_eq!(cfg.host, "proxy.corp");
        assert_eq!(cfg.port, 80);
        // Empty password keeps its colon: TOKEN: -> base64.
        let cfg = parse_proxy_url("http://TOKEN:@proxy.local:3128").unwrap();
        assert_eq!(cfg.auth_header.as_deref(), Some("Basic VE9LRU46"));
        // Non-ASCII after '%' must not panic on a char boundary.
        assert_eq!(percent_decode("%éx"), "%éx");
        // Missing explicit port stays invalid (legacy contract).
        assert!(parse_proxy_url("http://proxy.corp").is_none());
        assert!(parse_proxy_url("http://proxy.corp/").is_none());
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_proxy_url("not a url").is_none());
        assert!(parse_proxy_url("http://:3128").is_none());
        assert!(parse_proxy_url("http://host:notaport").is_none());
        assert!(parse_proxy_url("http://host:0").is_none());
        assert!(parse_proxy_url("https://proxy.local:3128").is_none());
        assert!(parse_proxy_url("socks5://proxy.local:1080").is_none());
    }

    #[test]
    fn http_200_status_requires_exact_code() {
        assert!(is_http_200_status("HTTP/1.1 200 Connection Established"));
        assert!(is_http_200_status("HTTP/1.0 200 OK"));
        assert!(!is_http_200_status("HTTP/1.1 502 Bad Gateway 200"));
        assert!(!is_http_200_status("HTTP/1.1 2000 OK"));
        assert!(!is_http_200_status("HTTP/1.1 407 Proxy Auth Required"));
    }

    static PROXY_ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn proxy_from_env_checked_rejects_invalid_configured_proxy() {
        let _lock = PROXY_ENV_LOCK.lock().unwrap();
        let keys = [
            "HTTPS_PROXY",
            "https_proxy",
            "HTTP_PROXY",
            "http_proxy",
            "ALL_PROXY",
            "all_proxy",
        ];
        let saved: Vec<(&str, Option<String>)> =
            keys.iter().map(|&k| (k, std::env::var(k).ok())).collect();
        for k in keys {
            std::env::remove_var(k);
        }
        assert!(proxy_from_env_checked().unwrap().is_none());
        std::env::set_var("HTTPS_PROXY", "socks5://user:secret@proxy.local:1080");
        let err = proxy_from_env_checked().unwrap_err();
        assert!(!err.to_string().contains("secret"));
        assert!(err.to_string().contains("HTTPS_PROXY"));
        std::env::set_var("HTTPS_PROXY", "http://proxy.local:8080");
        assert_eq!(proxy_from_env_checked().unwrap().unwrap().port, 8080);
        for (k, v) in saved {
            match v {
                Some(val) => std::env::set_var(k, val),
                None => std::env::remove_var(k),
            }
        }
    }

    fn socks5_greet(stream: &mut TcpStream) {
        stream.write_all(&[0x05, 0x01, 0x00]).unwrap();
        let mut resp = [0u8; 2];
        stream.read_exact(&mut resp).unwrap();
        assert_eq!(resp, [0x05, 0x00]);
    }

    fn socks5_connect_domain(stream: &mut TcpStream, domain: &str, port: u16) -> u8 {
        socks5_greet(stream);
        let mut req = vec![0x05, 0x01, 0x00, 0x03, domain.len() as u8];
        req.extend_from_slice(domain.as_bytes());
        req.extend_from_slice(&port.to_be_bytes());
        stream.write_all(&req).unwrap();
        let mut reply = [0u8; 10];
        stream.read_exact(&mut reply).unwrap();
        assert_eq!(reply[0], 0x05);
        reply[1]
    }

    fn socks5_connect_ipv4(stream: &mut TcpStream, ip: Ipv4Addr, port: u16) -> u8 {
        socks5_greet(stream);
        let mut req = vec![0x05, 0x01, 0x00, 0x01];
        req.extend_from_slice(&ip.octets());
        req.extend_from_slice(&port.to_be_bytes());
        stream.write_all(&req).unwrap();
        let mut reply = [0u8; 10];
        stream.read_exact(&mut reply).unwrap();
        assert_eq!(reply[0], 0x05);
        reply[1]
    }

    fn socks5_connect_ipv6(stream: &mut TcpStream, ip: Ipv6Addr, port: u16) -> u8 {
        socks5_greet(stream);
        let mut req = vec![0x05, 0x01, 0x00, 0x04];
        req.extend_from_slice(&ip.octets());
        req.extend_from_slice(&port.to_be_bytes());
        stream.write_all(&req).unwrap();
        let mut reply = [0u8; 10];
        stream.read_exact(&mut reply).unwrap();
        assert_eq!(reply[0], 0x05);
        reply[1]
    }

    fn spawn_echo_server() -> (u16, Arc<AtomicUsize>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = hits.clone();
        thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut s) = conn else { break };
                hits_bg.fetch_add(1, Ordering::SeqCst);
                thread::spawn(move || {
                    let mut buf = [0u8; 1024];
                    loop {
                        match s.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if s.write_all(&buf[..n]).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                });
            }
        });
        (port, hits)
    }

    #[test]
    fn gate_foreign_host_gets_zero_hits_and_no_dial() {
        let (foreign_port, foreign_hits) = spawn_echo_server();
        let upstream_listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let upstream_port = upstream_listener.local_addr().unwrap().port();
        let upstream_hits = Arc::new(AtomicUsize::new(0));
        let uh = upstream_hits.clone();
        thread::spawn(move || {
            for conn in upstream_listener.incoming() {
                if conn.is_ok() {
                    uh.fetch_add(1, Ordering::SeqCst);
                }
            }
        });
        let guard: HostGuard = Arc::new(|host, _port| host == "127.0.0.1");
        let cfg = parse_proxy_url(&format!("http://127.0.0.1:{upstream_port}")).unwrap();
        let gate = start_egress_gate(guard, Some(cfg), None).unwrap();

        let mut c = TcpStream::connect(("127.0.0.1", gate.port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let rep = socks5_connect_domain(&mut c, "localhost", foreign_port);
        assert_eq!(rep, 0x02);
        let mut c2 = TcpStream::connect(("127.0.0.1", gate.port)).unwrap();
        c2.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let rep2 = socks5_connect_domain(&mut c2, "evil.example.com", foreign_port);
        assert_eq!(rep2, 0x02);

        let stats = gate.stats();
        assert_eq!(stats.allowed, 0);
        assert_eq!(stats.blocked, 2);
        assert_eq!(stats.last_blocked_host.as_deref(), Some("evil.example.com"));
        assert_eq!(foreign_hits.load(Ordering::SeqCst), 0);
        assert_eq!(upstream_hits.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn gate_declared_host_relays_bytes() {
        let (port, hits) = spawn_echo_server();
        let guard: HostGuard = Arc::new(|host, _port| host == "127.0.0.1");
        let gate = start_egress_gate(guard, None, None).unwrap();

        let mut c = TcpStream::connect(("127.0.0.1", gate.port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        assert_eq!(socks5_connect_ipv4(&mut c, Ipv4Addr::LOCALHOST, port), 0x00);
        c.write_all(b"hello-gate").unwrap();
        let mut buf = [0u8; 10];
        c.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"hello-gate");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let stats = gate.stats();
        assert_eq!(stats.allowed, 1);
        assert_eq!(stats.blocked, 0);
    }

    #[test]
    fn gate_checks_every_connection_and_flips_false() {
        let (port, hits) = spawn_echo_server();
        let allow = Arc::new(AtomicBool::new(true));
        let allow_g = allow.clone();
        let guard: HostGuard =
            Arc::new(move |host, _port| host == "127.0.0.1" && allow_g.load(Ordering::SeqCst));
        let gate = start_egress_gate(guard, None, None).unwrap();

        let mut c1 = TcpStream::connect(("127.0.0.1", gate.port)).unwrap();
        c1.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        assert_eq!(socks5_connect_domain(&mut c1, "127.0.0.1", port), 0x00);
        c1.write_all(b"ok").unwrap();
        let mut b = [0u8; 2];
        c1.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"ok");

        // Bundle expires or is tampered with: new connections denied.
        allow.store(false, Ordering::SeqCst);
        let mut c2 = TcpStream::connect(("127.0.0.1", gate.port)).unwrap();
        c2.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        assert_eq!(socks5_connect_domain(&mut c2, "127.0.0.1", port), 0x02);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        assert_eq!(gate.stats().allowed, 1);
        assert_eq!(gate.stats().blocked, 1);
        assert_eq!(gate.stats().last_blocked_host.as_deref(), Some("127.0.0.1"));
    }

    #[test]
    fn gate_loopback_names_are_distinct() {
        let (port, hits) = spawn_echo_server();
        let guard: HostGuard = Arc::new(|host, _port| host == "127.0.0.1");
        let gate = start_egress_gate(guard, None, None).unwrap();

        let mut c1 = TcpStream::connect(("127.0.0.1", gate.port)).unwrap();
        c1.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        assert_eq!(socks5_connect_domain(&mut c1, "localhost", port), 0x02);

        let mut c2 = TcpStream::connect(("127.0.0.1", gate.port)).unwrap();
        c2.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        assert_eq!(socks5_connect_domain(&mut c2, "LOCALHOST.", port), 0x02);
        assert_eq!(
            gate.stats().last_blocked_host.as_deref(),
            Some("localhost.")
        );

        let mut c3 = TcpStream::connect(("127.0.0.1", gate.port)).unwrap();
        c3.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        assert_eq!(
            socks5_connect_ipv6(&mut c3, Ipv6Addr::LOCALHOST, port),
            0x02
        );
        assert_eq!(gate.stats().last_blocked_host.as_deref(), Some("[::1]"));

        // Equivalent IPv4 spelling normalizes to 127.0.0.1 via url crate.
        let mut c4 = TcpStream::connect(("127.0.0.1", gate.port)).unwrap();
        c4.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        assert_eq!(socks5_connect_domain(&mut c4, "127.1", port), 0x00);
        c4.write_all(b"ok").unwrap();
        let mut b = [0u8; 2];
        c4.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"ok");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn gate_rejects_malformed_and_truncated() {
        let guard: HostGuard = Arc::new(|_, _| true);
        let gate = start_egress_gate(guard, None, None).unwrap();

        // Auth method mismatch (only user/pass 0x02 offered).
        let mut c = TcpStream::connect(("127.0.0.1", gate.port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        c.write_all(&[0x05, 0x01, 0x02]).unwrap();
        let mut resp = [0u8; 2];
        c.read_exact(&mut resp).unwrap();
        assert_eq!(resp, [0x05, 0xFF]);

        // BIND (0x02) and UDP ASSOCIATE (0x03) rejected with 0x07.
        for cmd in [0x02u8, 0x03u8] {
            let mut c = TcpStream::connect(("127.0.0.1", gate.port)).unwrap();
            c.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            socks5_greet(&mut c);
            c.write_all(&[0x05, cmd, 0x00, 0x01, 127, 0, 0, 1, 0, 80])
                .unwrap();
            let mut rep = [0u8; 10];
            c.read_exact(&mut rep).unwrap();
            assert_eq!(rep[1], 0x07, "cmd={cmd}");
        }

        // Port 0, empty domain, non-ASCII, control, percent host rejected.
        let bad_domains: &[&[u8]] = &[b"", b"bad\x80.test", b"bad\n.test", b"bad%20.test", b"a/b"];
        for bad in bad_domains {
            let mut c = TcpStream::connect(("127.0.0.1", gate.port)).unwrap();
            c.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            socks5_greet(&mut c);
            let mut req = vec![0x05, 0x01, 0x00, 0x03, bad.len() as u8];
            req.extend_from_slice(bad);
            req.extend_from_slice(&80u16.to_be_bytes());
            c.write_all(&req).unwrap();
            let mut rep = [0u8; 10];
            c.read_exact(&mut rep).unwrap();
            assert_ne!(rep[1], 0x00, "bad domain {bad:?} must be rejected");
        }
        let mut c = TcpStream::connect(("127.0.0.1", gate.port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        assert_ne!(socks5_connect_ipv4(&mut c, Ipv4Addr::LOCALHOST, 0), 0x00);

        // Split write of valid greeting + truncated request must fail cleanly.
        let mut c = TcpStream::connect(("127.0.0.1", gate.port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        c.write_all(&[0x05]).unwrap();
        thread::sleep(Duration::from_millis(10));
        c.write_all(&[0x01, 0x00]).unwrap();
        let mut g = [0u8; 2];
        c.read_exact(&mut g).unwrap();
        assert_eq!(g, [0x05, 0x00]);
        c.write_all(&[0x05, 0x01, 0x00, 0x03, 0x09, b'1', b'2'])
            .unwrap();
        drop(c);
        assert_eq!(gate.stats().allowed, 0);
    }

    #[test]
    fn gate_no_proxy_never_skips_guard() {
        let (port, hits) = spawn_echo_server();
        let guard: HostGuard = Arc::new(|host, _port| host == "allowed.test");
        let gate = start_egress_gate(guard, None, Some("*".into())).unwrap();

        let mut c = TcpStream::connect(("127.0.0.1", gate.port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        assert_eq!(socks5_connect_domain(&mut c, "127.0.0.1", port), 0x02);
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        assert_eq!(gate.stats().blocked, 1);
    }

    #[test]
    fn gate_upstream_refusal_never_falls_back_direct() {
        let (target_port, target_hits) = spawn_echo_server();
        // Fake upstream that replies 403 even with "200" in reason text.
        let upstream_listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let upstream_port = upstream_listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let (mut s, _) = upstream_listener.accept().unwrap();
            let _ = read_headers(&mut s).unwrap();
            let _ = s.write_all(b"HTTP/1.1 403 Forbidden 200\r\nContent-Length: 0\r\n\r\n");
        });

        let guard: HostGuard = Arc::new(|host, _port| host == "example.test");
        let cfg = parse_proxy_url(&format!("http://user:pass@127.0.0.1:{upstream_port}")).unwrap();
        let gate = start_egress_gate(guard, Some(cfg), None).unwrap();

        let mut c = TcpStream::connect(("127.0.0.1", gate.port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let rep = socks5_connect_domain(&mut c, "example.test", target_port);
        assert_ne!(rep, 0x00);
        assert_eq!(target_hits.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn gate_routes_via_upstream_with_auth_and_direct_for_no_proxy() {
        // Fake upstream echoing after CONNECT + auth.
        let upstream_listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let upstream_port = upstream_listener.local_addr().unwrap().port();
        let upstream_hits = Arc::new(AtomicUsize::new(0));
        let uh = upstream_hits.clone();
        thread::spawn(move || {
            let (mut s, _) = upstream_listener.accept().unwrap();
            uh.fetch_add(1, Ordering::SeqCst);
            let raw = read_headers(&mut s).unwrap();
            let text = String::from_utf8_lossy(&raw).into_owned();
            assert!(text.starts_with("CONNECT declared.test:443 HTTP/1.1\r\n"));
            assert!(text.contains("Proxy-Authorization: Basic "));
            s.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .unwrap();
            let mut buf = [0u8; 4];
            s.read_exact(&mut buf).unwrap();
            s.write_all(&buf).unwrap();
        });
        let (direct_port, direct_hits) = spawn_echo_server();
        let guard: HostGuard =
            Arc::new(|host, _port| host == "declared.test" || host == "127.0.0.1");
        let cfg = parse_proxy_url(&format!("http://user:pass@127.0.0.1:{upstream_port}")).unwrap();
        let gate = start_egress_gate(guard, Some(cfg), Some("127.0.0.1".into())).unwrap();

        let mut c1 = TcpStream::connect(("127.0.0.1", gate.port)).unwrap();
        c1.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        assert_eq!(socks5_connect_domain(&mut c1, "declared.test", 443), 0x00);
        c1.write_all(b"ping").unwrap();
        let mut buf = [0u8; 4];
        c1.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"ping");
        assert_eq!(upstream_hits.load(Ordering::SeqCst), 1);

        let mut c2 = TcpStream::connect(("127.0.0.1", gate.port)).unwrap();
        c2.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        assert_eq!(
            socks5_connect_domain(&mut c2, "127.0.0.1", direct_port),
            0x00
        );
        c2.write_all(b"pong").unwrap();
        c2.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"pong");
        assert_eq!(direct_hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn no_proxy_matching_supports_exact_suffix_cidr_and_port() {
        let rules = parse_no_proxy(Some(".internal.test,exact.test:8080,10.0.0.0/8,[::1]:9000"));
        assert!(no_proxy_matches(&rules, "api.internal.test", None, 443));
        assert!(no_proxy_matches(&rules, "internal.test", None, 443));
        assert!(!no_proxy_matches(&rules, "notinternal.test", None, 443));
        assert!(no_proxy_matches(&rules, "exact.test", None, 8080));
        assert!(!no_proxy_matches(&rules, "exact.test", None, 443));
        assert!(no_proxy_matches(
            &rules,
            "10.2.3.4",
            Some(IpAddr::V4(Ipv4Addr::new(10, 2, 3, 4))),
            80
        ));
        assert!(!no_proxy_matches(
            &rules,
            "11.2.3.4",
            Some(IpAddr::V4(Ipv4Addr::new(11, 2, 3, 4))),
            80
        ));
        assert!(no_proxy_matches(
            &rules,
            "[::1]",
            Some(IpAddr::V6(Ipv6Addr::LOCALHOST)),
            9000
        ));
        assert!(!no_proxy_matches(
            &rules,
            "[::1]",
            Some(IpAddr::V6(Ipv6Addr::LOCALHOST)),
            80
        ));
    }

    #[test]
    fn bridge_tunnels_connect_with_auth() {
        // Fake upstream proxy: expects CONNECT + Proxy-Authorization, echoes.
        let upstream_listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let upstream_port = upstream_listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let (mut s, _) = upstream_listener.accept().unwrap();
            let raw = read_headers(&mut s).unwrap();
            let text = String::from_utf8_lossy(&raw).into_owned();
            assert!(text.starts_with("CONNECT example.com:443"));
            assert!(text.contains("Proxy-Authorization: Basic"));
            s.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .unwrap();
            let mut buf = [0u8; 4];
            s.read_exact(&mut buf).unwrap();
            s.write_all(&buf).unwrap();
        });
        let cfg = parse_proxy_url(&format!("http://user:pass@127.0.0.1:{upstream_port}")).unwrap();
        let bridge = start_bridge(cfg).unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", bridge.port)).unwrap();
        client
            .write_all(b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n")
            .unwrap();
        let resp = read_headers(&mut client).unwrap();
        assert!(String::from_utf8_lossy(&resp).contains("200"));
        client.write_all(b"ping").unwrap();
        let mut buf = [0u8; 4];
        client.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"ping");
    }
}
