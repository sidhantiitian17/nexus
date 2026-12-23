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
use std::collections::{HashMap, HashSet};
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
    "assert",
    "reset", // `upload` stays off: no file of this machine leaves by remote command.
    "select", "drag", "scroll",
];

pub fn op_allowed(op: &str) -> bool {
    ALLOWED_OPS.contains(&op)
}

/// Reply encoding for command replies on one bridge connection
/// (TERSE-BRIDGE-01). The auth line may request a format
/// (`{"auth":"...","format":"terse"}`); absent means the server
/// default (the bridge's `--terse`/`--compact` flags, else full —
/// the pre-negotiation behaviour old clients expect). Unknown
/// formats fail closed before anything executes: silently falling
/// back to full would make a model parse terse-shaped expectations
/// against full replies, or vice versa. Control frames (auth ack,
/// bridge-close) always stay full so any client can open/close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyFormat {
    Full,
    Compact,
    Terse,
}

impl ReplyFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            ReplyFormat::Full => "full",
            ReplyFormat::Compact => "compact",
            ReplyFormat::Terse => "terse",
        }
    }
}

pub fn negotiate_format(
    requested: Option<&Value>,
    default: ReplyFormat,
) -> Result<ReplyFormat, &'static str> {
    match requested {
        None => Ok(default),
        Some(Value::String(s)) => match s.as_str() {
            "full" => Ok(ReplyFormat::Full),
            "compact" => Ok(ReplyFormat::Compact),
            "terse" => Ok(ReplyFormat::Terse),
            _ => Err("BRIDGE_FORMAT_UNSUPPORTED"),
        },
        Some(_) => Err("BRIDGE_FORMAT_UNSUPPORTED"),
    }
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
    // Agent32: length alone accepted "aaaa...32". Require minimal
    // diversity (a random 64-hex token has ~16 distinct chars).
    let distinct: HashSet<char> = token.chars().collect();
    if distinct.len() < 8 {
        return Err("BRIDGE_TOKEN_INVALID".to_string());
    }
    Ok(())
}

/// Token comes from NEXUS_BRIDGE_TOKEN or a 0600 token file, never argv
/// (argv is visible in the process list).
pub fn load_token(token_file: Option<&str>) -> Result<String, String> {
    let token = if let Some(path) = token_file {
        // Agent32: refuse symlinks (metadata() silently followed them).
        let md = std::fs::symlink_metadata(path).map_err(|_| "BRIDGE_TOKEN_INVALID".to_string())?;
        if md.file_type().is_symlink() || !md.is_file() {
            return Err("BRIDGE_TOKEN_INVALID".to_string());
        }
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
/// Normalize IPv4-mapped IPv6 (::ffff:a.b.c.d) to the IPv4 form so
/// trust checks and peer comparison agree on dual-stack sockets.
pub fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => ip,
        },
        v4 => v4,
    }
}

pub fn is_private_overlay(ip: IpAddr) -> bool {
    match normalize_ip(ip) {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_private() || (o[0] == 100 && (64..=127).contains(&o[1]))
        }
        IpAddr::V6(v6) => (v6.segments()[0] & 0xfe00) == 0xfc00,
    }
}

pub fn validate_trust_peer(raw: &str) -> Result<IpAddr, String> {
    let ip: IpAddr = raw
        .parse()
        .map_err(|_| "BRIDGE_TRUST_PEER_INVALID".to_string())?;
    if !is_private_overlay(ip) {
        return Err("BRIDGE_TRUST_PEER_INVALID".to_string());
    }
    Ok(normalize_ip(ip))
}

pub fn validate_listen(addr: &str, allow_non_loopback: bool) -> Result<SocketAddr, String> {
    let parsed: SocketAddr = addr
        .parse()
        .map_err(|_| "BRIDGE_LISTEN_INVALID".to_string())?;
    let ip: IpAddr = parsed.ip();
    if ip.is_loopback() {
        return Ok(parsed);
    }
    // Agent32: --allow-non-loopback previously allowed ANY bind
    // (8.8.8.8, 0.0.0.0, [::]) despite docs saying overlay-only.
    // Non-loopback binds must be a private overlay address.
    if !allow_non_loopback || !is_private_overlay(ip) {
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
    // Agent32: refuse symlinked dir/file (append followed symlinks)
    // and tighten a pre-existing file (mode() only applies on create,
    // so a pre-created 0644 audit log stayed world-readable).
    if std::fs::symlink_metadata(&dir)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(true)
    {
        return Err("BRIDGE_AUDIT_FAILED".to_string());
    }
    let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    let path = dir.join("bridge-audit.log");
    if let Ok(md) = std::fs::symlink_metadata(&path) {
        if md.file_type().is_symlink() || !md.is_file() {
            return Err("BRIDGE_AUDIT_FAILED".to_string());
        }
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&path)
        .map_err(|_| "BRIDGE_AUDIT_FAILED".to_string())?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .map_err(|_| "BRIDGE_AUDIT_FAILED".to_string())?;
    Ok(file)
}

/// FNV-1a 64 over the canonical id: correlation without persisting
/// the raw client-supplied id (Agent32: raw id was stored verbatim,
/// unbounded — a 100KB id made a 100KB audit line; a secret mistakenly
/// put in id landed in the log). Not a security hash; ids are not
/// secrets by contract, this is redaction + bounding.
fn id_hash(cmd: &Value) -> Value {
    match cmd.get("id") {
        None | Some(Value::Null) => Value::Null,
        Some(v) => {
            let text = v.to_string();
            let mut h: u64 = 0xcbf29ce484222325;
            for b in text.as_bytes() {
                h ^= *b as u64;
                h = h.wrapping_mul(0x100000001b3);
            }
            json!(format!("{h:016x}"))
        }
    }
}

pub fn audit_record(cmd: &Value, ok: bool, ms: f64) -> Value {
    let host = cmd
        .get("url")
        .and_then(Value::as_str)
        .and_then(|u| url::Url::parse(u).ok())
        .and_then(|u| u.host_str().map(str::to_string));
    // Agent32: only allowlisted/control ops are recorded verbatim;
    // anything else is "unknown" (unbounded op strings bloated audit).
    let op = cmd.get("op").and_then(Value::as_str).unwrap_or("");
    let op_rec = if op_allowed(op) || op == "bridge-close" || op == "bridge-auth" {
        op
    } else {
        "unknown"
    };
    json!({
        "ts": SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
        "id_hash": id_hash(cmd),
        "op": op_rec,
        "host": host,
        "ok": ok,
        "ms": ms,
    })
}

/// Audit record for bridge-internal events (auth fail, malformed,
/// rate limit, replay) that previously left no trace at all.
pub fn audit_event(op: &str, ok: bool, peer: IpAddr, code: &str) -> Value {
    json!({
        "ts": SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
        "id_hash": Value::Null,
        "op": op,
        "host": Value::Null,
        "peer": peer.to_string(),
        "code": code,
        "ok": ok,
        "ms": 0.0,
    })
}

pub enum LineRead {
    Text(String),
    /// Line exceeded MAX_LINE_BYTES. Caller must close: the baseline
    /// returned "" and kept parsing the remainder, so bytes after the
    /// cap were interpreted as fresh commands (desync, Agent32).
    Oversize,
    Closed,
}

/// Read one line with deadlines (Agent32 slow-loris/trickle fixes):
/// - `first_byte_deadline`: max wait for the first byte (auth phase:
///   short, so an idle unauthenticated client cannot block the one
///   sequential server; command phase: the idle budget).
/// - `complete_deadline`: once the first byte arrives, the whole line
///   must complete within this; trickling 1 byte at a time no longer
///   resets the clock forever (baseline reset on every fill_buf).
fn read_bounded_line(
    reader: &mut impl BufRead,
    stop: &AtomicBool,
    first_byte_deadline: Duration,
    complete_deadline: Duration,
) -> LineRead {
    let mut buf = Vec::new();
    let started = Instant::now();
    let mut first_byte_at: Option<Instant> = None;
    loop {
        if stop.load(Ordering::Relaxed) {
            return LineRead::Closed;
        }
        match first_byte_at {
            None if started.elapsed() > first_byte_deadline => return LineRead::Closed,
            Some(t) if t.elapsed() > complete_deadline => return LineRead::Closed,
            _ => {}
        }
        let chunk = match reader.fill_buf() {
            Ok(c) => c,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(_) => return LineRead::Closed,
        };
        if chunk.is_empty() {
            if buf.is_empty() {
                return LineRead::Closed;
            }
            break;
        }
        if first_byte_at.is_none() {
            first_byte_at = Some(Instant::now());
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
                    return LineRead::Oversize;
                }
            }
        }
    }
    if buf.len() > MAX_LINE_BYTES {
        return LineRead::Oversize;
    }
    LineRead::Text(String::from_utf8_lossy(&buf).to_string())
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
pub struct ServeConfig<'a> {
    pub token: Option<&'a str>,
    pub trusted_peers: &'a [IpAddr],
    pub default_format: ReplyFormat,
    /// Bounds the loop for tests; None serves until `stop`.
    pub max_clients: Option<usize>,
    /// Agent32 hardening knobs (production defaults in `hardened()`).
    pub auth_deadline: Duration,
    pub line_deadline: Duration,
    pub max_cmds_per_conn: usize,
    pub max_malformed_per_conn: usize,
    pub auth_fail_limit: usize,
    pub auth_lockout: Duration,
}

impl<'a> ServeConfig<'a> {
    pub fn hardened(
        token: Option<&'a str>,
        trusted_peers: &'a [IpAddr],
        default_format: ReplyFormat,
        max_clients: Option<usize>,
    ) -> Self {
        ServeConfig {
            token,
            trusted_peers,
            default_format,
            max_clients,
            auth_deadline: Duration::from_secs(10),
            line_deadline: Duration::from_secs(30),
            max_cmds_per_conn: 10_000,
            max_malformed_per_conn: 20,
            auth_fail_limit: 5,
            auth_lockout: Duration::from_secs(60),
        }
    }
}

pub fn serve<F, A, E>(
    listener: TcpListener,
    config: ServeConfig<'_>,
    mut execute: F,
    mut audit: A,
    encode: E,
    stop: &AtomicBool,
) where
    F: FnMut(&Value) -> Value,
    // Agent32: audit returns success; failure closes the connection
    // (fail-closed for subsequent commands) instead of being ignored.
    A: FnMut(&Value) -> bool,
    E: Fn(ReplyFormat, &Value) -> Value,
{
    let _ = listener.set_nonblocking(true);
    let mut served = 0usize;
    // Agent32: per-peer auth-failure budget + lockout (baseline had
    // unlimited, unaudited token guessing on a sequential server).
    let mut auth_fails: HashMap<IpAddr, (usize, Option<Instant>)> = HashMap::new();
    while !stop.load(Ordering::Relaxed) && !config.max_clients.is_some_and(|m| served >= m) {
        let (mut stream, peer_addr) = match listener.accept() {
            Ok(pair) => pair,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            Err(_) => {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
        };
        served += 1;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
        let Ok(read_half) = stream.try_clone() else {
            continue;
        };
        let mut reader = BufReader::new(read_half);
        let peer_ip = normalize_ip(peer_addr.ip());

        if let Some((_, Some(until))) = auth_fails.get(&peer_ip) {
            if Instant::now() < *until {
                let _ = audit(&audit_event(
                    "bridge-auth",
                    false,
                    peer_ip,
                    "BRIDGE_RATE_LIMITED",
                ));
                write_line(
                    &mut stream,
                    &error_response(Value::Null, Value::Null, "BRIDGE_RATE_LIMITED"),
                );
                continue;
            }
        }

        let peer_trusted = config
            .trusted_peers
            .iter()
            .any(|p| normalize_ip(*p) == peer_ip);
        let auth_line = match read_bounded_line(
            &mut reader,
            stop,
            config.auth_deadline,
            config.auth_deadline,
        ) {
            LineRead::Text(line) => serde_json::from_str::<Value>(line.trim()).ok(),
            _ => None,
        };
        let authed = auth_line
            .as_ref()
            .and_then(|v| v.get("auth").and_then(Value::as_str))
            .map(|presented| {
                (presented == "peer" && peer_trusted)
                    || config.token.is_some_and(|t| token_matches(t, presented))
            })
            .unwrap_or(false);
        if !authed {
            let entry = auth_fails.entry(peer_ip).or_insert((0, None));
            entry.0 += 1;
            if entry.0 >= config.auth_fail_limit {
                entry.1 = Some(Instant::now() + config.auth_lockout);
                entry.0 = 0;
            }
            let _ = audit(&audit_event(
                "bridge-auth",
                false,
                peer_ip,
                "BRIDGE_UNAUTHORIZED",
            ));
            write_line(
                &mut stream,
                &error_response(Value::Null, Value::Null, "BRIDGE_UNAUTHORIZED"),
            );
            continue;
        }
        auth_fails.remove(&peer_ip);
        let format = match negotiate_format(
            auth_line.as_ref().and_then(|v| v.get("format")),
            config.default_format,
        ) {
            Ok(f) => f,
            Err(code) => {
                let _ = audit(&audit_event("bridge-auth", false, peer_ip, code));
                write_line(&mut stream, &error_response(Value::Null, Value::Null, code));
                continue;
            }
        };
        write_line(
            &mut stream,
            &json!({"ok": true, "op": "bridge-auth", "format": format.as_str()}),
        );

        let mut cmds = 0usize;
        let mut malformed = 0usize;
        // Agent32: per-connection command-id dedup (replay of a
        // captured/duplicated click/fill executed again in baseline).
        let mut seen_ids: HashSet<String> = HashSet::new();
        loop {
            let line = match read_bounded_line(
                &mut reader,
                stop,
                Duration::from_secs(300),
                config.line_deadline,
            ) {
                LineRead::Text(l) if !l.trim().is_empty() => l,
                LineRead::Text(_) => {
                    malformed += 1;
                    let _ = audit(&audit_event("unknown", false, peer_ip, "MALFORMED_INPUT"));
                    write_line(
                        &mut stream,
                        &encode(
                            format,
                            &error_response(Value::Null, Value::Null, "MALFORMED_INPUT"),
                        ),
                    );
                    if malformed > config.max_malformed_per_conn {
                        break;
                    }
                    continue;
                }
                LineRead::Oversize => {
                    let _ = audit(&audit_event("unknown", false, peer_ip, "MALFORMED_INPUT"));
                    write_line(
                        &mut stream,
                        &encode(
                            format,
                            &error_response(Value::Null, Value::Null, "MALFORMED_INPUT"),
                        ),
                    );
                    break; // close: never resync-parse the remainder
                }
                LineRead::Closed => break,
            };
            cmds += 1;
            if cmds > config.max_cmds_per_conn {
                let _ = audit(&audit_event(
                    "unknown",
                    false,
                    peer_ip,
                    "BRIDGE_RATE_LIMITED",
                ));
                write_line(
                    &mut stream,
                    &encode(
                        format,
                        &error_response(Value::Null, Value::Null, "BRIDGE_RATE_LIMITED"),
                    ),
                );
                break;
            }
            let cmd: Value = match serde_json::from_str(line.trim()) {
                Ok(v) => v,
                Err(_) => {
                    malformed += 1;
                    let _ = audit(&audit_event("unknown", false, peer_ip, "MALFORMED_INPUT"));
                    write_line(
                        &mut stream,
                        &encode(
                            format,
                            &error_response(Value::Null, Value::Null, "MALFORMED_INPUT"),
                        ),
                    );
                    if malformed > config.max_malformed_per_conn {
                        break;
                    }
                    continue;
                }
            };
            let op = cmd.get("op").and_then(Value::as_str).unwrap_or("");
            if op == "bridge-close" {
                let _ = audit(&audit_record(&cmd, true, 0.0));
                write_line(&mut stream, &json!({"ok": true, "op": "bridge-close"}));
                break;
            }
            if !op_allowed(op) {
                let resp = error_response(
                    cmd.get("id").cloned().unwrap_or(Value::Null),
                    json!(op),
                    "BRIDGE_OP_NOT_ALLOWED",
                );
                let audit_ok = audit(&audit_record(&cmd, false, 0.0));
                write_line(&mut stream, &encode(format, &resp));
                if !audit_ok {
                    break;
                }
                continue;
            }
            // Dedup scalar ids; missing/non-scalar id executes but is
            // not deduped (documented residual, compat).
            if let Some(id) = cmd.get("id").filter(|v| v.is_string() || v.is_number()) {
                if !seen_ids.insert(id.to_string()) {
                    let resp = error_response(
                        cmd.get("id").cloned().unwrap_or(Value::Null),
                        json!(op),
                        "BRIDGE_REPLAY",
                    );
                    let _ = audit(&audit_event(op, false, peer_ip, "BRIDGE_REPLAY"));
                    write_line(&mut stream, &encode(format, &resp));
                    continue;
                }
            }
            let start = Instant::now();
            let resp = execute(&cmd);
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            let ok = resp.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let audit_ok = audit(&audit_record(&cmd, ok, ms));
            write_line(&mut stream, &encode(format, &resp));
            if !audit_ok {
                break;
            }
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
                ServeConfig::hardened(token, &trusted_peers, ReplyFormat::Full, Some(max_clients)),
                |cmd| json!({"ok": true, "id": cmd["id"], "op": cmd["op"], "result": {}}),
                |rec| {
                    audits.push(rec.clone());
                    true
                },
                |_, resp| resp.clone(),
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
                ServeConfig::hardened(Some(TOKEN), &[], ReplyFormat::Full, None),
                |cmd| json!({"ok": true, "id": cmd["id"], "op": cmd["op"], "result": {}}),
                |_| true,
                |_, resp| resp.clone(),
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
        assert_eq!(handle.join().unwrap().len(), 2); // ping + bridge-close (Agent32)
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
        // Agent32: auth failure + ping + refused op + close all audited.
        assert_eq!(audits.len(), 4);
        assert_eq!(audits[1]["op"], "ping");
        assert_eq!(audits[2]["ok"], false);
    }

    // ---- TERSE-BRIDGE-01: reply-format negotiation ----
    // The bridge always sent full-format replies; --terse/--compact
    // were silently ignored in bridge mode, so the model driving a
    // signed-in profile over the bridge paid full bytes on every op.
    // Negotiation: auth line may carry "format":"full|compact|terse";
    // absent means the server default (the --terse/--compact flags);
    // unknown fails closed before anything executes. Control frames
    // (auth ack, bridge-close) stay full; command replies (including
    // malformed / op-not-allowed errors) use the negotiated format.

    fn run_bridge_fmt(
        default_format: ReplyFormat,
        max_clients: usize,
    ) -> (SocketAddr, std::thread::JoinHandle<Vec<Value>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let mut audits = Vec::new();
            serve(
                listener,
                ServeConfig::hardened(Some(TOKEN), &[], default_format, Some(max_clients)),
                |cmd| {
                    json!({"ok": true, "id": cmd["id"], "op": cmd["op"],
                           "result": {"pong": true}, "modelCalls": 0})
                },
                |rec| {
                    audits.push(rec.clone());
                    true
                },
                // Stub encoder: proves serve applies the negotiated
                // format to every command reply; the real terse /
                // compact encoders live in main.rs.
                |fmt, resp| json!({"enc": fmt.as_str(), "raw": resp}),
                &AtomicBool::new(false),
            );
            audits
        });
        (addr, handle)
    }

    #[test]
    fn negotiate_format_matrix() {
        use ReplyFormat::*;
        assert_eq!(negotiate_format(None, Full), Ok(Full));
        assert_eq!(negotiate_format(None, Terse), Ok(Terse));
        assert_eq!(negotiate_format(Some(&json!("terse")), Full), Ok(Terse));
        assert_eq!(
            negotiate_format(Some(&json!("compact")), Terse),
            Ok(Compact)
        );
        // Client choice overrides the server default, even back to full.
        assert_eq!(negotiate_format(Some(&json!("full")), Terse), Ok(Full));
        assert_eq!(
            negotiate_format(Some(&json!("yaml")), Full),
            Err("BRIDGE_FORMAT_UNSUPPORTED")
        );
        assert_eq!(
            negotiate_format(Some(&json!(3)), Full),
            Err("BRIDGE_FORMAT_UNSUPPORTED")
        );
        assert_eq!(
            negotiate_format(Some(&Value::Null), Full),
            Err("BRIDGE_FORMAT_UNSUPPORTED")
        );
    }

    #[test]
    fn terse_negotiated_over_bridge_encodes_command_replies() {
        let (addr, handle) = run_bridge_fmt(ReplyFormat::Full, 1);
        let mut s = TcpStream::connect(addr).unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let ack = send(
            &mut s,
            &mut r,
            &format!(r#"{{"auth":"{}","format":"terse"}}"#, TOKEN),
        );
        assert_eq!(ack["ok"], true);
        assert_eq!(ack["format"], "terse");
        let resp = send(&mut s, &mut r, r#"{"id":"1","op":"ping"}"#);
        assert_eq!(resp["enc"], "terse");
        assert_eq!(resp["raw"]["result"]["pong"], true);
        // Bridge-generated command errors are encoded too.
        let resp = send(&mut s, &mut r, r#"{"id":"2","op":"program"}"#);
        assert_eq!(resp["enc"], "terse");
        assert_eq!(resp["raw"]["error"]["code"], "BRIDGE_OP_NOT_ALLOWED");
        let resp = send(&mut s, &mut r, "not json");
        assert_eq!(resp["enc"], "terse");
        assert_eq!(resp["raw"]["error"]["code"], "MALFORMED_INPUT");
        // Control frame stays full so any client can end the session.
        let resp = send(&mut s, &mut r, r#"{"op":"bridge-close"}"#);
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["op"], "bridge-close");
        drop(s);
        let audits = handle.join().unwrap();
        // Agent32: ping + refused op + malformed + close.
        assert_eq!(audits.len(), 4);
        assert_eq!(audits[0]["ok"], true);
    }

    #[test]
    fn server_default_format_applies_and_client_can_override() {
        // --terse on the bridge command line is the default; a client
        // that asks for nothing gets terse, one that asks for full
        // gets full (back-compat for old clients is the Full default).
        let (addr, handle) = run_bridge_fmt(ReplyFormat::Terse, 2);
        let mut s = TcpStream::connect(addr).unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let ack = send(&mut s, &mut r, &format!(r#"{{"auth":"{}"}}"#, TOKEN));
        assert_eq!(ack["format"], "terse");
        let resp = send(&mut s, &mut r, r#"{"id":"1","op":"ping"}"#);
        assert_eq!(resp["enc"], "terse");
        send(&mut s, &mut r, r#"{"op":"bridge-close"}"#);
        drop(s);
        let mut s = TcpStream::connect(addr).unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let ack = send(
            &mut s,
            &mut r,
            &format!(r#"{{"auth":"{}","format":"full"}}"#, TOKEN),
        );
        assert_eq!(ack["format"], "full");
        let resp = send(&mut s, &mut r, r#"{"id":"1","op":"ping"}"#);
        assert_eq!(resp["enc"], "full");
        send(&mut s, &mut r, r#"{"op":"bridge-close"}"#);
        drop(s);
        handle.join().unwrap();
    }

    #[test]
    fn unknown_format_fails_closed_and_auth_is_checked_first() {
        let (addr, handle) = run_bridge_fmt(ReplyFormat::Full, 3);
        // Unauthenticated + bad format: unauthorized wins, format
        // validity is not leaked pre-auth.
        let mut s = TcpStream::connect(addr).unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let resp = send(&mut s, &mut r, r#"{"auth":"wrong","format":"yaml"}"#);
        assert_eq!(resp["error"]["code"], "BRIDGE_UNAUTHORIZED");
        drop(s);
        // Authenticated + unknown format: refused, nothing executes.
        let mut s = TcpStream::connect(addr).unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let resp = send(
            &mut s,
            &mut r,
            &format!(r#"{{"auth":"{}","format":"yaml"}}"#, TOKEN),
        );
        assert_eq!(resp["error"]["code"], "BRIDGE_FORMAT_UNSUPPORTED");
        drop(s);
        // Non-string format is refused the same way.
        let mut s = TcpStream::connect(addr).unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let resp = send(
            &mut s,
            &mut r,
            &format!(r#"{{"auth":"{}","format":3}}"#, TOKEN),
        );
        assert_eq!(resp["error"]["code"], "BRIDGE_FORMAT_UNSUPPORTED");
        drop(s);
        let audits = handle.join().unwrap();
        // Agent32: refusals are audited, but nothing executed (all ok=false).
        assert_eq!(audits.len(), 3);
        assert!(audits.iter().all(|a| a["ok"] == false), "{audits:?}");
    }
}
