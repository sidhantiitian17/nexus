//! Plain read-only page fetch: one GET, no cookies, no login, no redirect
//! followed on its own, no private address, and the site's robots rules.

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;

pub const AGENT: &str = "NexusSwarm";
pub const MAX_BODY: usize = 2 * 1024 * 1024;
const MAX_HEAD: usize = 64 * 1024;

#[derive(Debug, Clone, Default)]
pub struct Got {
    pub status: u16,
    pub kind: String,
    pub location: Option<String>,
    pub body: Vec<u8>,
}

pub trait Fetch: Sync {
    fn get(&self, url: &Url, wait: Duration) -> Result<Got, String>;
}

pub struct Net {
    tls: Arc<ClientConfig>,
    #[cfg(test)]
    hosts: std::collections::HashMap<String, SocketAddr>,
}

/// True only for an address on the open internet.
pub fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let o = v.octets();
            !(v.is_private()
                || v.is_loopback()
                || v.is_link_local()
                || v.is_multicast()
                || v.is_broadcast()
                || v.is_documentation()
                || o[0] == 0
                || o[0] >= 240
                || (o[0] == 100 && (64..128).contains(&o[1]))
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || (o[0] == 198 && (18..20).contains(&o[1])))
        }
        // Only 2000::/3 is the public internet; tunnels that carry an IPv4
        // address inside (2002::/16, 2001::/32) could reach a private one.
        IpAddr::V6(v) => {
            let s = v.segments();
            s[0] & 0xe000 == 0x2000
                && s[0] != 0x2002
                && !(s[0] == 0x2001 && (s[1] == 0 || s[1] == 0x0db8))
        }
    }
}

type Fields = Vec<(String, String)>;
const FAILED: &str = "SWARM_NETWORK";

impl Net {
    // Same provider as the rest of Nexus: this build carries only ring.
    #[allow(deprecated)]
    pub fn new() -> Result<Self, String> {
        let roots = RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        let tls =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .map_err(|_| FAILED)?
                .with_root_certificates(roots)
                .with_no_client_auth();
        Ok(Self {
            tls: Arc::new(tls),
            #[cfg(test)]
            hosts: Default::default(),
        })
    }

    #[cfg(test)]
    pub fn for_test(hosts: &[(&str, SocketAddr)]) -> Self {
        let mut net = Self::new().unwrap();
        net.hosts = hosts.iter().map(|(h, a)| (h.to_string(), *a)).collect();
        net
    }

    #[cfg(test)]
    fn resolve(&self, host: &str, _port: u16) -> Result<Vec<SocketAddr>, String> {
        Ok(vec![*self.hosts.get(host).ok_or(FAILED)?])
    }

    #[cfg(not(test))]
    fn resolve(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
        use std::net::ToSocketAddrs;
        let all: Vec<SocketAddr> = (host, port)
            .to_socket_addrs()
            .map_err(|_| "SWARM_NAME_NOT_FOUND")?
            .collect();
        // One private answer is enough to refuse the name.
        if all.iter().any(|a| !public_ip(a.ip())) {
            return Err("SWARM_PRIVATE_ADDRESS".into());
        }
        Ok(all)
    }
}

fn read_all(s: &mut dyn Read, sock: &TcpStream, until: Instant) -> Result<Got, String> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    let mut head: Option<(usize, u16, Fields)> = None;
    let mut need: Option<usize> = None;
    let mut chunked = false;
    loop {
        if head.is_none() {
            if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let raw = String::from_utf8_lossy(&buf[..at]).to_string();
                let mut lines = raw.split("\r\n");
                let status = lines
                    .next()
                    .filter(|l| l.starts_with("HTTP/1."))
                    .and_then(|l| l.split(' ').nth(1))
                    .and_then(|c| c.parse().ok())
                    .ok_or("SWARM_BAD_REPLY")?;
                let fields: Fields = lines
                    .filter_map(|l| l.split_once(':'))
                    .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
                    .collect();
                let find = |k: &str| fields.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
                chunked = find("transfer-encoding").is_some_and(|v| v.contains("chunked"));
                if !chunked {
                    need = find("content-length").and_then(|v| v.parse().ok());
                }
                if find("content-encoding").is_some_and(|v| !v.eq_ignore_ascii_case("identity")) {
                    return Err("SWARM_ENCODING_UNSUPPORTED".into());
                }
                head = Some((at + 4, status, fields));
            } else if buf.len() > MAX_HEAD {
                return Err("SWARM_BAD_REPLY".into());
            }
        }
        if let Some((from, ..)) = &head {
            let have = buf.len() - from;
            if have > MAX_BODY || need.is_some_and(|n| n > MAX_BODY) {
                return Err("SWARM_PAGE_TOO_LARGE".into());
            }
            if need.is_some_and(|n| have >= n) || (chunked && buf.ends_with(b"0\r\n\r\n")) {
                break;
            }
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("SWARM_TIMEOUT".into());
        }
        let _ = sock.set_read_timeout(Some(left));
        match s.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(_) => return Err("SWARM_TIMEOUT".into()),
        }
    }
    let (from, status, fields) = head.ok_or("SWARM_BAD_REPLY")?;
    let mut body = buf.split_off(from);
    if chunked {
        body = dechunk(&body).ok_or("SWARM_BAD_REPLY")?;
    } else if let Some(n) = need {
        // Half a page is not a page.
        if body.len() < n {
            return Err("SWARM_BAD_REPLY".into());
        }
        body.truncate(n);
    }
    let find = |k: &str| fields.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    Ok(Got {
        status,
        kind: find("content-type")
            .unwrap_or_default()
            .to_ascii_lowercase(),
        location: find("location"),
        body,
    })
}

fn dechunk(mut raw: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let at = raw.windows(2).position(|w| w == b"\r\n")?;
        let size = std::str::from_utf8(&raw[..at]).ok()?;
        let size = usize::from_str_radix(size.split(';').next()?.trim(), 16).ok()?;
        raw = &raw[at + 2..];
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(raw.get(..size)?);
        raw = raw.get(size.checked_add(2)?..)?;
    }
}

impl Fetch for Net {
    fn get(&self, url: &Url, wait: Duration) -> Result<Got, String> {
        let until = Instant::now() + wait;
        let host = url.host_str().ok_or(FAILED)?;
        let port = url.port_or_known_default().ok_or(FAILED)?;
        let mut sock = None;
        for addr in self.resolve(host, port)?.into_iter().take(3) {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            if let Ok(s) = TcpStream::connect_timeout(&addr, left) {
                sock = Some(s);
                break;
            }
        }
        let mut sock = sock.ok_or(FAILED)?;
        let _ = sock.set_nodelay(true);
        let left = until.saturating_duration_since(Instant::now());
        let left = left.max(Duration::from_millis(1));
        let _ = sock.set_read_timeout(Some(left));
        let _ = sock.set_write_timeout(Some(left));
        let mut target = url.path().to_string();
        if let Some(q) = url.query() {
            target.push('?');
            target.push_str(q);
        }
        let name = match url.port() {
            Some(p) => format!("{host}:{p}"),
            None => host.to_string(),
        };
        let ask = format!(
            "GET {target} HTTP/1.1\r\nHost: {name}\r\nUser-Agent: {AGENT}/0.1\r\n\
             Accept: text/html, text/plain\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n"
        );
        let view = sock.try_clone().map_err(|_| FAILED)?;
        if url.scheme() == "https" {
            let server = ServerName::try_from(host.to_string()).map_err(|_| FAILED)?;
            let conn = ClientConnection::new(self.tls.clone(), server).map_err(|_| FAILED)?;
            let mut tls = StreamOwned::new(conn, sock);
            tls.write_all(ask.as_bytes()).map_err(|_| FAILED)?;
            read_all(&mut tls, &view, until)
        } else {
            sock.write_all(ask.as_bytes()).map_err(|_| FAILED)?;
            read_all(&mut sock, &view, until)
        }
    }
}

/// robots.txt for our own name, or for everyone when it does not name us.
#[derive(Debug, Clone, Default)]
pub struct Robots {
    /// (pattern, allowed)
    rules: Vec<(String, bool)>,
    pub delay_ms: u64,
}

impl Robots {
    pub fn closed() -> Self {
        Self {
            rules: vec![("/".into(), false)],
            delay_ms: 0,
        }
    }

    pub fn parse(text: &str) -> Self {
        let (mut ours, mut all) = (Self::default(), Self::default());
        let mut named_us = false;
        let (mut for_us, mut for_all, mut in_names) = (false, false, false);
        for line in text.trim_start_matches('\u{feff}').lines() {
            let line = line.split('#').next().unwrap_or("");
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let (key, value) = (key.trim().to_ascii_lowercase(), value.trim());
            if key == "user-agent" {
                if !in_names {
                    (for_us, for_all) = (false, false);
                }
                in_names = true;
                for_us |= value.eq_ignore_ascii_case(AGENT);
                for_all |= value == "*";
                named_us |= for_us;
                continue;
            }
            in_names = false;
            for (on, set) in [(for_us, &mut ours), (for_all, &mut all)] {
                if !on {
                    continue;
                }
                match key.as_str() {
                    "allow" | "disallow" if !value.is_empty() => {
                        set.rules.push((value.to_string(), key == "allow"));
                    }
                    "crawl-delay" => {
                        if let Ok(s) = value.parse::<f64>() {
                            set.delay_ms = (s.clamp(0.0, 86_400.0) * 1000.0) as u64;
                        }
                    }
                    _ => {}
                }
            }
        }
        if named_us {
            ours
        } else {
            all
        }
    }

    /// The longest matching rule decides; a tie allows.
    pub fn allows(&self, path: &str) -> bool {
        self.rules
            .iter()
            .filter(|(p, _)| rule_matches(p, path))
            .max_by_key(|(p, ok)| (p.len(), *ok))
            .is_none_or(|(_, ok)| *ok)
    }
}

fn rule_matches(rule: &str, path: &str) -> bool {
    let (rule, end) = match rule.strip_suffix('$') {
        Some(r) => (r, true),
        None => (rule, false),
    };
    let mut parts = rule.split('*');
    let first = parts.next().unwrap_or("");
    let Some(mut rest) = path.strip_prefix(first) else {
        return false;
    };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else {
        return !end || rest.is_empty();
    };
    for m in middle {
        match rest.find(m) {
            Some(i) => rest = &rest[i + m.len()..],
            None => return false,
        }
    }
    if end {
        rest.ends_with(last)
    } else {
        rest.contains(last)
    }
}
