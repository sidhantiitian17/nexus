//! Laptop bridge: authenticated JSONL over TCP to a local Nexus engine.
//!
//! The signed-in profile lives on the user's laptop (see profile.rs), so
//! remote control must come to the laptop, not the other way round. This
//! bridge listens (loopback by default), authenticates the first line,
//! allowlists browser ops, executes them on the local engine (which
//! reuses the human's signed-in profile), and writes a redacted audit
//! line per command. It has no TLS: bind it to loopback or to a private
//! overlay address (Tailscale/WireGuard) only, never the public
//! internet. `--allow-non-loopback` exists for the overlay case and is an
//! explicit, visible opt-in.
//!
//! Two auth modes: a bearer token (first line `{"auth":"<token>"}`), or
//! an explicitly trusted overlay peer (`--trust-peer <ip>`, first line
//! `{"auth":"peer"}`). Trusted-peer exists because token transfer is the
//! friction that breaks the flow: on Tailscale/WireGuard the peer
//! address already is an identity (WireGuard keys + ACL), so naming the
//! one agent device that may drive the profile needs no shared secret
//! in chat, email, or a vault. Trust is opt-in per address, private
//! overlay addresses only — never public, never loopback.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const MAX_LINE_BYTES: usize = 1024 * 1024;
pub const MIN_TOKEN_LEN: usize = 32;
pub const DEFAULT_LISTEN: &str = "127.0.0.1:47631";

const ALLOWED_OPS: &[&str] = &[
    "ping", "navigate", "discover", "observe", "fill", "click", "press", "extract", "wait",
    "assert", "reset",
];

pub fn op_allowed(op: &str) -> bool {
    ALLOWED_OPS.contains(&op)
}

/// Constant-time token comparison (lengths are not secret here).
pub fn token_matches(expected: &str, presented: &str) -> bool {
    let (a, b) = (expected.as_bytes(), presented.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

pub fn validate_token(token: &str) -> Result<(), String> {
    if token.len() < MIN_TOKEN_LEN || token.chars().any(char::is_whitespace) {
        return Err("BRIDGE_TOKEN_INVALID".to_string());
    }
    Ok(())
}

/// Token comes from NEXUS_BRIDGE_TOKEN or a 0600 token file, never argv
/// (argv is visible in the process list).
pub fn load_token(token_file: Option<&str>) -> Result<String, String> {
    let token = if let Some(path) = token_file {
        let md = std::fs::metadata(path).map_err(|_| "BRIDGE_TOKEN_INVALID".to_string())?;
        if md.permissions().mode() & 0o077 != 0 {
            return Err("BRIDGE_TOKEN_FILE_PERMISSIONS".to_string());
        }
        std::fs::read_to_string(path)
            .map_err(|_| "BRIDGE_TOKEN_INVALID".to_string())?
            .trim()
            .to_string()
    } else {
        std::env::var("NEXUS_BRIDGE_TOKEN").map_err(|_| "BRIDGE_TOKEN_MISSING".to_string())?
    };
    validate_token(&token)?;
    Ok(token)
}

/// A trusted peer must be a private overlay address: RFC1918, CGNAT
/// (100.64.0.0/10, Tailscale IPv4), or ULA (fd00::/8, Tailscale IPv6).
/// Public addresses are refused (no identity behind them) and loopback
/// is refused (any local process could claim it).
pub fn validate_trust_peer(raw: &str) -> Result<IpAddr, String> {
    let ip: IpAddr = raw
        .parse()
        .map_err(|_| "BRIDGE_TRUST_PEER_INVALID".to_string())?;
    let private_overlay = match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_private() || (o[0] == 100 && (64..=127).contains(&o[1]))
        }
        IpAddr::V6(v6) => (v6.segments()[0] & 0xfe00) == 0xfc00,
    };
    if !private_overlay {
        return Err("BRIDGE_TRUST_PEER_INVALID".to_string());
    }
    Ok(ip)
}

pub fn validate_listen(addr: &str, allow_non_loopback: bool) -> Result<SocketAddr, String> {
    let parsed: SocketAddr = addr
        .parse()
        .map_err(|_| "BRIDGE_LISTEN_INVALID".to_string())?;
    let ip: IpAddr = parsed.ip();
    if !ip.is_loopback() && !allow_non_loopback {
        return Err("BRIDGE_LISTEN_NOT_LOOPBACK".to_string());
    }
    Ok(parsed)
}

fn nexus_home() -> PathBuf {
    if let Ok(home) = std::env::var("NEXUS_HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home);
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join(".nexus")
}

/// Append-only audit log, 0600. Records op/id/ok/ms and the target host
/// only — never field values, prompts, page text, or full URLs.
pub fn open_audit_log() -> Result<std::fs::File, String> {
    let dir = nexus_home();
    std::fs::create_dir_all(&dir).map_err(|_| "BRIDGE_AUDIT_FAILED".to_string())?;
    let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(dir.join("bridge-audit.log"))
        .map_err(|_| "BRIDGE_AUDIT_FAILED".to_string())
}

pub fn audit_record(cmd: &Value, ok: bool, ms: f64) -> Value {
    let host = cmd
        .get("url")
        .and_then(Value::as_str)
        .and_then(|u| url::Url::parse(u).ok())
        .and_then(|u| u.host_str().map(str::to_string));
    json!({
        "ts": SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
        "id": cmd.get("id").cloned().unwrap_or(Value::Null),
        "op": cmd.get("op").cloned().unwrap_or(Value::Null),
        "host": host,
        "ok": ok,
        "ms": ms,
    })
}

fn read_bounded_line(
    reader: &mut impl BufRead,
    stop: &AtomicBool,
    idle: Duration,
) -> std::io::Result<Option<String>> {
    let mut buf = Vec::new();
    let mut last_progress = Instant::now();
    loop {
        // The socket read timeout ticks so a stop request (Ctrl-C /
        // SIGTERM) is honored promptly even with an idle client;
        // partial-line bytes already in `buf` survive the tick.
        let chunk = match reader.fill_buf() {
            Ok(c) => {
                last_progress = Instant::now();
                c
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                if stop.load(Ordering::Relaxed) || last_progress.elapsed() > idle {
                    return Ok(None);
                }
                continue;
            }
            Err(e) => return Err(e),
        };
        if chunk.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }
        match chunk.iter().position(|&b| b == b'\n') {
            Some(pos) => {
                buf.extend_from_slice(&chunk[..=pos]);
                reader.consume(pos + 1);
                break;
            }
            None => {
                buf.extend_from_slice(chunk);
                let n = chunk.len();
                reader.consume(n);
                if buf.len() > MAX_LINE_BYTES {
                    return Ok(Some(String::new())); // caller treats as malformed
                }
            }
        }
    }
    if buf.len() > MAX_LINE_BYTES {
        return Ok(Some(String::new()));
    }
    Ok(Some(String::from_utf8_lossy(&buf).to_string()))
}

fn write_line(stream: &mut TcpStream, value: &Value) {
    let _ = writeln!(stream, "{}", value);
    let _ = stream.flush();
}

fn error_response(id: Value, op: Value, code: &str) -> Value {
    json!({"ok": false, "id": id, "op": op,
           "error": {"code": code, "message": code, "retryable": false},
           "modelCalls": 0})
}

/// Serves clients sequentially (one signed-in browser, one driver).
/// `max_clients` bounds the loop for tests; None serves until `stop`
/// is set (Ctrl-C / SIGTERM), then returns so the caller can close
/// the engine gracefully — signal death skips the profile flush and
/// loses the signed-in session (measured 2026-12-18).
pub fn serve<F, A>(
    listener: TcpListener,
    token: Option<&str>,
    trusted_peers: &[IpAddr],
    mut execute: F,
    mut audit: A,
    max_clients: Option<usize>,
    stop: &AtomicBool,
) where
    F: FnMut(&Value) -> Value,
    A: FnMut(&Value),
{
    let _ = listener.set_nonblocking(true);
    let mut served = 0usize;
    while !stop.load(Ordering::Relaxed) && !max_clients.is_some_and(|m| served >= m) {
        let (mut stream, peer_addr) = match listener.accept() {
            Ok(pair) => pair,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            Err(_) => continue,
        };
        served += 1;
        // JSONL request/response is latency-critical: Nagle + delayed ACK
        // otherwise adds a constant ~40ms to every op (measured in the
        // local-vs-bridge parity benchmark, PARITY-01).
        let _ = stream.set_nodelay(true);
        // Short read ticks; the 300s idle budget lives in read_bounded_line.
        let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
        let Ok(read_half) = stream.try_clone() else {
            continue;
        };
        let mut reader = BufReader::new(read_half);

        // First line must authenticate; nothing executes before this.
        // Either the bearer token, or "peer" from an explicitly trusted
        // overlay address (identity = overlay keys + ACL, no secret).
        let peer_trusted = trusted_peers.contains(&peer_addr.ip());
        let authed = match read_bounded_line(&mut reader, stop, Duration::from_secs(300)) {
            Ok(Some(line)) => serde_json::from_str::<Value>(line.trim())
                .ok()
                .and_then(|v| {
                    v.get("auth").and_then(Value::as_str).map(|presented| {
                        (presented == "peer" && peer_trusted)
                            || token.is_some_and(|t| token_matches(t, presented))
                    })
                })
                .unwrap_or(false),
            _ => false,
        };
        if !authed {
            write_line(
                &mut stream,
                &error_response(Value::Null, Value::Null, "BRIDGE_UNAUTHORIZED"),
            );
            continue;
        }
        write_line(&mut stream, &json!({"ok": true, "op": "bridge-auth"}));

        loop {
            let line = match read_bounded_line(&mut reader, stop, Duration::from_secs(300)) {
                Ok(Some(l)) if !l.trim().is_empty() => l,
                Ok(Some(_)) => {
                    write_line(
                        &mut stream,
                        &error_response(Value::Null, Value::Null, "MALFORMED_INPUT"),
                    );
                    continue;
                }
                _ => break,
            };
            let cmd: Value = match serde_json::from_str(line.trim()) {
                Ok(v) => v,
                Err(_) => {
                    write_line(
                        &mut stream,
                        &error_response(Value::Null, Value::Null, "MALFORMED_INPUT"),
                    );
                    continue;
                }
            };
            let op = cmd.get("op").and_then(Value::as_str).unwrap_or("");
            if op == "bridge-close" {
                write_line(&mut stream, &json!({"ok": true, "op": "bridge-close"}));
                break;
            }
            if !op_allowed(op) {
                let resp = error_response(
                    cmd.get("id").cloned().unwrap_or(Value::Null),
                    json!(op),
                    "BRIDGE_OP_NOT_ALLOWED",
                );
                audit(&audit_record(&cmd, false, 0.0));
                write_line(&mut stream, &resp);
                continue;
            }
            let start = Instant::now();
            let resp = execute(&cmd);
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            let ok = resp.get("ok").and_then(Value::as_bool).unwrap_or(false);
            audit(&audit_record(&cmd, ok, ms));
            write_line(&mut stream, &resp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::sync::Arc;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn token_rules() {
        assert!(token_matches(TOKEN, TOKEN));
        assert!(!token_matches(
            TOKEN,
            "0123456789abcdef0123456789abcdef0123456789abcdeg"
        ));
        assert!(!token_matches(TOKEN, "short"));
        assert!(validate_token(TOKEN).is_ok());
        assert!(validate_token("too-short").is_err());
        assert!(validate_token(&format!("{} {}", TOKEN, TOKEN)).is_err());
    }

    #[test]
    fn listen_must_be_loopback_unless_explicit() {
        assert!(validate_listen("127.0.0.1:47631", false).is_ok());
        assert!(validate_listen("100.64.0.5:47631", false).is_err());
        assert!(validate_listen("100.64.0.5:47631", true).is_ok());
        assert!(validate_listen("not-an-addr", true).is_err());
    }

    #[test]
    fn allowlist_excludes_dangerous_ops() {
        for op in ["navigate", "discover", "fill", "press", "extract", "ping"] {
            assert!(op_allowed(op), "{op}");
        }
        for op in [
            "exit", "program", "workflow", "compile", "api", "replay", "",
        ] {
            assert!(!op_allowed(op), "{op}");
        }
    }

    #[test]
    fn audit_record_redacts_values_and_url_path() {
        let cmd = json!({"id": "1", "op": "fill",
                         "url": "https://gemini.google.com/app?secret=1",
                         "value": "my prompt text"});
        let rec = audit_record(&cmd, true, 12.0);
        let text = rec.to_string();
        assert!(text.contains("gemini.google.com"));
        assert!(!text.contains("my prompt text"));
        assert!(!text.contains("secret=1"));
    }

    fn run_bridge_once() -> (SocketAddr, std::thread::JoinHandle<Vec<Value>>) {
        run_bridge(Some(TOKEN), Vec::new(), 2)
    }

    fn run_bridge(
        token: Option<&'static str>,
        trusted_peers: Vec<IpAddr>,
        max_clients: usize,
    ) -> (SocketAddr, std::thread::JoinHandle<Vec<Value>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let mut audits = Vec::new();
            serve(
                listener,
                token,
                &trusted_peers,
                |cmd| json!({"ok": true, "id": cmd["id"], "op": cmd["op"], "result": {}}),
                |rec| audits.push(rec.clone()),
                Some(max_clients),
                &AtomicBool::new(false),
            );
            audits
        });
        (addr, handle)
    }

    #[test]
    fn serve_stops_gracefully_on_stop_flag() {
        // Ctrl-C / SIGTERM on the user's laptop must stop the bridge
        // through the graceful path (engine close flushes the signed-in
        // profile), not by signal death. Found 2026-12-18: SIGTERM
        // killed the bridge in 2ms and the session cookie was lost.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = Arc::clone(&stop);
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            serve(
                listener,
                Some(TOKEN),
                &[],
                |cmd| json!({"ok": true, "id": cmd["id"], "op": cmd["op"], "result": {}}),
                |_| {},
                None,
                &stop2,
            );
            let _ = done_tx.send(());
        });
        let mut s = TcpStream::connect(addr).unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let resp = send(&mut s, &mut r, &format!("{{\"auth\":\"{TOKEN}\"}}"));
        assert_eq!(resp["ok"], true);
        let resp = send(&mut s, &mut r, r#"{"id":"1","op":"ping"}"#);
        assert_eq!(resp["ok"], true);
        stop.store(true, Ordering::Relaxed);
        done_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("serve must return promptly after stop flag");
    }

    #[test]
    fn trust_peer_must_be_private_overlay_address() {
        // Tailscale CGNAT, LAN/WireGuard private, and Tailscale ULA pass.
        assert!(validate_trust_peer("100.64.1.2").is_ok());
        assert!(validate_trust_peer("192.168.1.5").is_ok());
        assert!(validate_trust_peer("10.8.0.2").is_ok());
        assert!(validate_trust_peer("fd7a:115c:a1e0::1").is_ok());
        // Public and loopback never pass: trusting loopback would let any
        // local process drive the signed-in profile.
        assert!(validate_trust_peer("8.8.8.8").is_err());
        assert!(validate_trust_peer("127.0.0.1").is_err());
        assert!(validate_trust_peer("::1").is_err());
        assert!(validate_trust_peer("not-an-ip").is_err());
    }

    #[test]
    fn trusted_peer_authenticates_without_token() {
        // Token transfer to the agent is the friction this removes: on a
        // private overlay the peer address is the identity (WireGuard
        // keys + tailnet ACL), so an explicitly trusted peer needs no
        // shared secret. Untrusted peer-auth still executes nothing.
        let (addr, handle) = run_bridge(None, vec!["127.0.0.1".parse().unwrap()], 1);
        let mut s = TcpStream::connect(addr).unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let resp = send(&mut s, &mut r, r#"{"auth":"peer"}"#);
        assert_eq!(resp["ok"], true);
        let resp = send(&mut s, &mut r, r#"{"id":"1","op":"ping"}"#);
        assert_eq!(resp["ok"], true);
        let resp = send(&mut s, &mut r, r#"{"op":"bridge-close"}"#);
        assert_eq!(resp["ok"], true);
        drop(s);
        assert_eq!(handle.join().unwrap().len(), 1);
    }

    #[test]
    fn peer_auth_rejected_when_peer_not_trusted() {
        let (addr, handle) = run_bridge(Some(TOKEN), Vec::new(), 2);
        let mut s = TcpStream::connect(addr).unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let resp = send(&mut s, &mut r, r#"{"auth":"peer"}"#);
        assert_eq!(resp["error"]["code"], "BRIDGE_UNAUTHORIZED");
        drop(s);
        // Token path is unchanged.
        let mut s = TcpStream::connect(addr).unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let resp = send(&mut s, &mut r, &format!(r#"{{"auth":"{}"}}"#, TOKEN));
        assert_eq!(resp["ok"], true);
        let resp = send(&mut s, &mut r, r#"{"op":"bridge-close"}"#);
        assert_eq!(resp["ok"], true);
        drop(s);
        handle.join().unwrap();
    }

    fn send(stream: &mut TcpStream, reader: &mut BufReader<TcpStream>, line: &str) -> Value {
        writeln!(stream, "{}", line).unwrap();
        let mut out = String::new();
        reader.read_line(&mut out).unwrap();
        serde_json::from_str(&out).unwrap()
    }

    #[test]
    fn unauthenticated_client_executes_nothing() {
        let (addr, handle) = run_bridge_once();
        // Client 1: wrong token.
        let mut s = TcpStream::connect(addr).unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let resp = send(&mut s, &mut r, r#"{"auth":"wrong"}"#);
        assert_eq!(resp["error"]["code"], "BRIDGE_UNAUTHORIZED");
        drop(s);
        // Client 2: right token, allowed op, disallowed op, close.
        let mut s = TcpStream::connect(addr).unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let resp = send(&mut s, &mut r, &format!(r#"{{"auth":"{}"}}"#, TOKEN));
        assert_eq!(resp["ok"], true);
        let resp = send(&mut s, &mut r, r#"{"id":"1","op":"ping"}"#);
        assert_eq!(resp["ok"], true);
        let resp = send(&mut s, &mut r, r#"{"id":"2","op":"program"}"#);
        assert_eq!(resp["error"]["code"], "BRIDGE_OP_NOT_ALLOWED");
        let resp = send(&mut s, &mut r, r#"{"op":"bridge-close"}"#);
        assert_eq!(resp["ok"], true);
        drop(s);
        let audits = handle.join().unwrap();
        assert_eq!(audits.len(), 2);
        assert_eq!(audits[0]["op"], "ping");
        assert_eq!(audits[1]["ok"], false);
    }
}
