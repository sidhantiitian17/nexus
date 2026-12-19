//! Secret-blind authenticated proxy bridge.
//!
//! Chrome cannot use proxy credentials from the environment, and passing
//! them in `--proxy-server` would expose them in the process list. When the
//! environment provides an authenticated proxy (HTTPS_PROXY etc.), Nexus
//! starts a loopback-only forward proxy that injects Proxy-Authorization
//! itself. Chrome only ever sees `http://127.0.0.1:<ephemeral>`; the secret
//! stays inside this process and is never logged.

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

const MAX_HEADER_BYTES: usize = 64 * 1024;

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
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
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
    let rest = raw.split("://").nth(1)?;
    let rest = rest.split('/').next()?;
    let (userinfo, hostport) = match rest.rsplit_once('@') {
        Some((u, h)) => (Some(u), h),
        None => (None, rest),
    };
    let (host, port) = hostport.rsplit_once(':')?;
    if host.is_empty() {
        return None;
    }
    let port: u16 = port.parse().ok()?;
    let auth_header = userinfo.map(|u| {
        let decoded = percent_decode(u);
        format!("Basic {}", base64_encode(decoded.as_bytes()))
    });
    Some(ProxyConfig {
        host: host.to_string(),
        port,
        auth_header,
    })
}

pub fn proxy_from_env() -> Option<ProxyConfig> {
    for key in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        if let Ok(v) = std::env::var(key) {
            if !v.trim().is_empty() {
                if let Some(cfg) = parse_proxy_url(v.trim()) {
                    return Some(cfg);
                }
            }
        }
    }
    None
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

    let Ok(mut upstream) = TcpStream::connect((cfg.host.as_str(), cfg.port)) else {
        let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n");
        return;
    };
    let _ = upstream.set_read_timeout(Some(Duration::from_secs(30)));

    if method.eq_ignore_ascii_case("CONNECT") {
        let mut req = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
        if let Some(auth) = &cfg.auth_header {
            req.push_str(&format!("Proxy-Authorization: {auth}\r\n"));
        }
        req.push_str("\r\n");
        if upstream.write_all(req.as_bytes()).is_err() {
            return;
        }
        let Ok(resp_raw) = read_headers(&mut upstream) else {
            return;
        };
        let (resp_head, resp_rest) = split_headers(&resp_raw);
        let status_ok = resp_head
            .lines()
            .next()
            .map(|l| l.contains(" 200"))
            .unwrap_or(false);
        if !status_ok {
            let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n");
            return;
        }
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
    } else {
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
    }

    // Bidirectional tunnel.
    let _ = client.set_read_timeout(None);
    let _ = upstream.set_read_timeout(None);
    if let (Ok(mut c2), Ok(mut u2)) = (client.try_clone(), upstream.try_clone()) {
        thread::spawn(move || {
            let _ = io::copy(&mut c2, &mut u2);
            let _ = u2.shutdown(std::net::Shutdown::Write);
        });
    }
    let _ = io::copy(&mut upstream, &mut client);
    let _ = client.shutdown(std::net::Shutdown::Write);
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
                Err(_) => break,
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
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_proxy_url("not a url").is_none());
        assert!(parse_proxy_url("http://:3128").is_none());
        assert!(parse_proxy_url("http://host:notaport").is_none());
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
