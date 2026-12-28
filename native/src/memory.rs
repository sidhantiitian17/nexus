//! Project-scoped persistent memory (`nexus memory`, Section 12).
//!
//! Design boundaries (audited against upstream stateful-codex `4622dd3`
//! without importing or copying upstream code):
//! - Explicit opt-in only: `nexus memory init --root <dir> --project <id>`.
//!   No ambient CWD/HOME discovery, no `.git` auto-discovery, no auto-capture.
//! - Logical separation from verified evidence: every response carries
//!   `"verification": "unverified_memory"`. This module never reads or
//!   writes `ledger.jsonl`, `extracts.jsonl`, or `research.rs`.
//! - Secret avoidance: writes redact both built-in secret patterns and
//!   values from Nexus's credential vault (`crate::secret::values_for_redaction`)
//!   before anything touches SQLite or stdout.
//! - Hard forgetting: `forget` overwrites content, reason, provenance ref,
//!   stale reason/ref, revision history, and change previews with
//!   `[FORGOTTEN]` under `PRAGMA secure_delete = ON` and runs
//!   `PRAGMA wal_checkpoint(TRUNCATE)`. External transcripts, backups, and
//!   prior stdout logs are outside this store's control.
//! - Explicit migrations: reads open `SQLITE_OPEN_READ_ONLY` and never
//!   mutate or migrate; `migrate` upgrades v1 -> v2 atomically.

use ring::digest::{digest, SHA256};
use ring::rand::{SecureRandom, SystemRandom};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

pub const SCHEMA_VERSION: u32 = 2;
const DB_FILENAME: &str = "memory.sqlite";
const FORGOTTEN_MARKER: &str = "[FORGOTTEN]";
const REDACTED_MARKER: &str = "[REDACTED]";
const VERIFICATION_LABEL: &str = "unverified_memory";

const MAX_PROJECT_BYTES: usize = 128;
const MAX_SCOPE_BYTES: usize = 128;
const MAX_ID_BYTES: usize = 128;
const MAX_CONTENT_BYTES: usize = 4096;
const MAX_REASON_BYTES: usize = 2048;
const MAX_SOURCE_REF_BYTES: usize = 512;
const MAX_SESSION_BYTES: usize = 128;
const MAX_ACTION_ID_BYTES: usize = 128;
const MAX_QUERY_BYTES: usize = 256;
const MAX_PREVIEW_BYTES: usize = 120;
const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 100;
const DEFAULT_MAX_BYTES: usize = 8192;
const MIN_MAX_BYTES: usize = 256;
const MAX_MAX_BYTES: usize = 32768;

const KNOWN_SECRET_PREFIXES: &[&str] = &[
    "github_pat_",
    "sk-",
    "sk_live_",
    "rk_live_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "AKIA",
    "ASIA",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxs-",
    "AIza",
    "ya29.",
];

const SECRET_KEYS: &[&str] = &[
    "client_secret",
    "refresh_token",
    "access_token",
    "private_key",
    "auth_token",
    "password",
    "api_key",
    "api-key",
    "apikey",
    "passwd",
    "secret",
    "token",
    "pwd",
];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MemoryEntry {
    id: String,
    project_id: String,
    scope: String,
    kind: String,
    state: String,
    validity: String,
    revision: u64,
    content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    source_kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stale_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stale_ref: Option<String>,
    verification: &'static str,
    created_at: u64,
    updated_at: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RevisionRow {
    revision: u64,
    state: String,
    validity: String,
    content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    source_kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stale_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stale_ref: Option<String>,
    recorded_at: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ChangeRow {
    seq: u64,
    revision: u64,
    operation: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    preview: String,
    recorded_at: u64,
}

struct MemoryError {
    code: &'static str,
    message: String,
    exit_code: u8,
}

impl MemoryError {
    fn bad_input(message: impl Into<String>) -> Self {
        Self {
            code: "MALFORMED_INPUT",
            message: message.into(),
            exit_code: 2,
        }
    }

    fn err(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            exit_code: 1,
        }
    }

    fn io(code: &'static str, message: impl Into<String>) -> Self {
        Self::err(code, message)
    }

    fn db(err: rusqlite::Error) -> Self {
        let code = match err {
            rusqlite::Error::SqliteFailure(e, _)
                if matches!(
                    e.code,
                    rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                ) =>
            {
                "MEMORY_LOCKED"
            }
            _ => "MEMORY_STORE_ERROR",
        };
        Self::err(code, "memory database operation failed")
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn sha256_hex(parts: &[&str]) -> String {
    let mut buf = Vec::new();
    for part in parts {
        buf.extend_from_slice(part.as_bytes());
        buf.push(0);
    }
    digest(&SHA256, &buf)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn generate_entry_id() -> Result<String, MemoryError> {
    let rng = SystemRandom::new();
    let mut bytes = [0u8; 12];
    rng.fill(&mut bytes)
        .map_err(|_| MemoryError::err("MEMORY_STORE_ERROR", "failed to generate entry id"))?;
    let mut hex = String::with_capacity(24);
    for b in bytes {
        hex.push_str(&format!("{b:02x}"));
    }
    Ok(format!("mem-{hex}"))
}

fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    input[..end].to_string()
}

// ---------- Validation ----------

fn validate_project_id(raw: &str) -> Result<String, MemoryError> {
    let s = raw.trim();
    let ok = !s.is_empty()
        && s.len() <= MAX_PROJECT_BYTES
        && !s.starts_with('.')
        && !s.starts_with('-')
        && !s.contains("..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if ok {
        Ok(s.to_string())
    } else {
        Err(MemoryError::err(
            "MEMORY_PROJECT_INVALID",
            "project id must be 1..=128 ASCII [A-Za-z0-9._-] without leading '.'/'-' or '..'",
        ))
    }
}

fn validate_scope(raw: &str) -> Result<String, MemoryError> {
    let s = raw.trim();
    if s.is_empty()
        || s.len() > MAX_SCOPE_BYTES
        || s.starts_with('/')
        || s.ends_with('/')
        || s.contains('\\')
    {
        return Err(MemoryError::err(
            "MEMORY_SCOPE_INVALID",
            "scope must be a relative slash-separated identifier within 128 bytes",
        ));
    }
    for seg in s.split('/') {
        let seg_ok = !seg.is_empty()
            && seg != "."
            && seg != ".."
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
        if !seg_ok {
            return Err(MemoryError::err(
                "MEMORY_SCOPE_INVALID",
                "scope contains an invalid or traversal segment",
            ));
        }
    }
    Ok(s.to_string())
}

fn validate_kind(raw: &str) -> Result<String, MemoryError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "decision" | "failure" | "note" | "rule" => Ok(raw.trim().to_ascii_lowercase()),
        _ => Err(MemoryError::err(
            "MEMORY_KIND_INVALID",
            "kind must be one of: decision, failure, note, rule",
        )),
    }
}

fn validate_source_kind(raw: &str) -> Result<String, MemoryError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "user" | "operator" | "agent" | "import" => Ok(raw.trim().to_ascii_lowercase()),
        _ => Err(MemoryError::err(
            "MEMORY_SOURCE_KIND_INVALID",
            "source-kind must be one of: user, operator, agent, import",
        )),
    }
}

fn validate_token_id(
    raw: &str,
    max_bytes: usize,
    code: &'static str,
) -> Result<String, MemoryError> {
    let s = raw.trim();
    let ok = !s.is_empty()
        && s.len() <= max_bytes
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':'));
    if ok {
        Ok(s.to_string())
    } else {
        Err(MemoryError::err(
            code,
            "identifier contains invalid characters or length",
        ))
    }
}

fn validate_text(
    raw: &str,
    max_bytes: usize,
    allow_newlines: bool,
    code: &'static str,
) -> Result<String, MemoryError> {
    let s = raw.trim();
    if s.is_empty() || s.len() > max_bytes {
        return Err(MemoryError::err(
            code,
            "text is empty or exceeds byte limit",
        ));
    }
    let bad_ctrl = s.chars().any(|c| {
        if c == '\0' {
            return true;
        }
        if allow_newlines && matches!(c, '\n' | '\r' | '\t') {
            return false;
        }
        c.is_control()
    });
    if bad_ctrl {
        return Err(MemoryError::err(
            code,
            "text contains disallowed control characters",
        ));
    }
    Ok(s.to_string())
}

// ---------- Secret redaction ----------

fn load_vault_secrets() -> Result<Vec<String>, MemoryError> {
    let mut vals = crate::secret::values_for_redaction(&crate::secret::secrets_dir())
        .map_err(|_| MemoryError::err("MEMORY_SECRET_STORE_CORRUPT", "secret vault unreadable"))?;
    vals.retain(|v| !v.is_empty());
    vals.sort_by_key(|v| std::cmp::Reverse(v.len()));
    Ok(vals)
}

fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+' | b'/' | b'=')
}

fn replace_all_exact(input: &str, needle: &str, count: &mut usize) -> String {
    if needle.is_empty() || !input.contains(needle) {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find(needle) {
        out.push_str(&rest[..pos]);
        out.push_str(REDACTED_MARKER);
        *count += 1;
        rest = &rest[pos + needle.len()..];
    }
    out.push_str(rest);
    out
}

fn redact_pem_blocks(input: &str, count: &mut usize) -> String {
    let begin_marker = "-----BEGIN ";
    let key_marker = "PRIVATE KEY-----";
    let end_marker = "-----END ";
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find(begin_marker) {
        let after_begin = &rest[pos..];
        let header_end = after_begin.find('\n').unwrap_or(after_begin.len());
        if after_begin[..header_end].contains(key_marker) {
            out.push_str(&rest[..pos]);
            out.push_str(REDACTED_MARKER);
            *count += 1;
            if let Some(end_pos) = after_begin.find(end_marker) {
                let tail = &after_begin[end_pos..];
                let line_end = tail.find('\n').unwrap_or(tail.len());
                rest = &tail[line_end..];
            } else {
                rest = "";
            }
        } else {
            let cut = pos + begin_marker.len();
            out.push_str(&rest[..cut]);
            rest = &rest[cut..];
        }
    }
    out.push_str(rest);
    out
}

fn redact_url_userinfo(input: &str, count: &mut usize) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find("://") {
        let after_scheme = pos + 3;
        let tail = &rest[after_scheme..];
        let authority_end = tail
            .find(['/', '?', '#', ' ', '\t', '\n', '\r', '"', '\''])
            .unwrap_or(tail.len());
        let authority = &tail[..authority_end];
        if let Some(at) = authority.rfind('@') {
            out.push_str(&rest[..after_scheme]);
            out.push_str(REDACTED_MARKER);
            out.push('@');
            *count += 1;
            rest = &tail[at + 1..];
        } else {
            out.push_str(&rest[..after_scheme]);
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

fn redact_auth_schemes(input: &str, count: &mut usize) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        let matched = ["bearer ", "basic "].into_iter().find(|kw| {
            let left_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            left_ok
                && i + kw.len() <= bytes.len()
                && bytes[i..i + kw.len()].eq_ignore_ascii_case(kw.as_bytes())
        });
        if let Some(kw) = matched {
            let start_tok = i + kw.len();
            let mut end_tok = start_tok;
            while end_tok < bytes.len() && is_token_char(bytes[end_tok]) {
                end_tok += 1;
            }
            if end_tok - start_tok >= 8 {
                out.push_str(&input[i..start_tok]);
                out.push_str(REDACTED_MARKER);
                *count += 1;
                i = end_tok;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn looks_like_jwt(token: &str) -> bool {
    let mut parts = token.split('.');
    let (Some(a), Some(b), Some(c), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    a.starts_with("eyJ")
        && a.len() >= 10
        && b.len() >= 10
        && c.len() >= 8
        && [a, b, c].iter().all(|p| {
            p.bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-' || ch == b'_')
        })
}

fn redact_prefixed_tokens(input: &str, count: &mut usize) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        let boundary = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if boundary {
            let mut matched_prefix = false;
            for prefix in KNOWN_SECRET_PREFIXES {
                if bytes[i..].starts_with(prefix.as_bytes()) {
                    let mut end = i + prefix.len();
                    while end < bytes.len()
                        && (bytes[end].is_ascii_alphanumeric()
                            || matches!(bytes[end], b'-' | b'_' | b'.'))
                    {
                        end += 1;
                    }
                    if end - (i + prefix.len()) >= 12 {
                        out.push_str(REDACTED_MARKER);
                        *count += 1;
                        i = end;
                        matched_prefix = true;
                        break;
                    }
                }
            }
            if matched_prefix {
                continue;
            }
            if bytes[i..].starts_with(b"eyJ") {
                let mut end = i;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric()
                        || matches!(bytes[end], b'-' | b'_' | b'.'))
                {
                    end += 1;
                }
                if looks_like_jwt(&input[i..end]) {
                    out.push_str(REDACTED_MARKER);
                    *count += 1;
                    i = end;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn redact_kv_secrets(input: &str, count: &mut usize) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        // DB_PASSWORD and OPENAI_API_KEY count too; "monkey" does not.
        let left_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        let matched = if left_ok {
            SECRET_KEYS.iter().find(|k| {
                i + k.len() <= bytes.len()
                    && bytes[i..i + k.len()].eq_ignore_ascii_case(k.as_bytes())
            })
        } else {
            None
        };
        if let Some(key) = matched {
            let mut j = i + key.len();
            // A quoted JSON key: "password": "...".
            if j < bytes.len() && matches!(bytes[j], b'"' | b'\'') {
                j += 1;
            }
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && matches!(bytes[j], b'=' | b':') {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                let quoted = if j < bytes.len() && matches!(bytes[j], b'"' | b'\'') {
                    let q = bytes[j];
                    j += 1;
                    Some(q)
                } else {
                    None
                };
                let val_start = j;
                while j < bytes.len() {
                    let b = bytes[j];
                    if let Some(q) = quoted {
                        if b == q {
                            break;
                        }
                    } else if b.is_ascii_whitespace() || matches!(b, b';' | b',' | b'"' | b'\'') {
                        break;
                    }
                    j += 1;
                }
                let val = &input[val_start..j];
                if !val.is_empty() && val != REDACTED_MARKER {
                    out.push_str(&input[i..val_start]);
                    out.push_str(REDACTED_MARKER);
                    *count += 1;
                    i = j;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn redact_secrets(input: &str, vault_secrets: &[String]) -> (String, usize) {
    let mut count = 0usize;
    let mut out = input.to_string();
    for secret in vault_secrets {
        out = replace_all_exact(&out, secret, &mut count);
    }
    out = redact_pem_blocks(&out, &mut count);
    out = redact_url_userinfo(&out, &mut count);
    out = redact_auth_schemes(&out, &mut count);
    out = redact_prefixed_tokens(&out, &mut count);
    out = redact_kv_secrets(&out, &mut count);
    (out, count)
}

// ---------- Path & DB opening ----------

fn check_not_symlink_dir(path: &Path) -> Result<bool, MemoryError> {
    match fs::symlink_metadata(path) {
        Ok(md) => {
            if md.file_type().is_symlink() || !md.is_dir() {
                return Err(MemoryError::err(
                    "MEMORY_UNSAFE_PATH",
                    "memory root must be a real directory, not a symlink or file",
                ));
            }
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(MemoryError::io(
            "MEMORY_STORE_ERROR",
            "cannot inspect memory root",
        )),
    }
}

fn check_not_symlink_file(path: &Path) -> Result<bool, MemoryError> {
    match fs::symlink_metadata(path) {
        Ok(md) => {
            if md.file_type().is_symlink() || !md.is_file() {
                return Err(MemoryError::err(
                    "MEMORY_UNSAFE_PATH",
                    "memory database path must be a regular file, not a symlink",
                ));
            }
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(MemoryError::io(
            "MEMORY_STORE_ERROR",
            "cannot inspect memory database",
        )),
    }
}

fn ensure_ignore_file(root: &Path, name: &str) -> Result<(), MemoryError> {
    let path = root.join(name);
    if check_not_symlink_file(&path)? {
        return Ok(());
    }
    let mut f = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .map_err(|_| MemoryError::io("MEMORY_STORE_ERROR", "failed to write ignore marker"))?;
    f.write_all(b"*\n")
        .map_err(|_| MemoryError::io("MEMORY_STORE_ERROR", "failed to write ignore marker"))
}

fn db_path_for(root: &Path) -> PathBuf {
    root.join(DB_FILENAME)
}

fn configure_write_conn(conn: &Connection) -> Result<(), MemoryError> {
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;
         PRAGMA synchronous = FULL;
         PRAGMA secure_delete = ON;
         PRAGMA journal_mode = WAL;",
    )
    .map_err(MemoryError::db)
}

fn configure_read_conn(conn: &Connection) -> Result<(), MemoryError> {
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;",
    )
    .map_err(MemoryError::db)
}

fn open_read_only(root: &Path, expected_project: &str) -> Result<(Connection, u32), MemoryError> {
    if !check_not_symlink_dir(root)? {
        return Err(MemoryError::err(
            "MEMORY_NOT_INITIALIZED",
            "memory store is not initialized; run `nexus memory init` first",
        ));
    }
    let db_path = db_path_for(root);
    if !check_not_symlink_file(&db_path)? {
        return Err(MemoryError::err(
            "MEMORY_NOT_INITIALIZED",
            "memory database does not exist; run `nexus memory init` first",
        ));
    }
    let conn = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(MemoryError::db)?;
    configure_read_conn(&conn)?;
    let version = verify_meta(&conn, expected_project)?;
    Ok((conn, version))
}

fn open_read_write(root: &Path, expected_project: &str) -> Result<(Connection, u32), MemoryError> {
    if !check_not_symlink_dir(root)? {
        return Err(MemoryError::err(
            "MEMORY_NOT_INITIALIZED",
            "memory store is not initialized; run `nexus memory init` first",
        ));
    }
    let db_path = db_path_for(root);
    if !check_not_symlink_file(&db_path)? {
        return Err(MemoryError::err(
            "MEMORY_NOT_INITIALIZED",
            "memory database does not exist; run `nexus memory init` first",
        ));
    }
    let conn = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(MemoryError::db)?;
    let _ = fs::set_permissions(&db_path, fs::Permissions::from_mode(0o600));
    configure_write_conn(&conn)?;
    let version = verify_meta(&conn, expected_project)?;
    Ok((conn, version))
}

fn verify_meta(conn: &Connection, expected_project: &str) -> Result<u32, MemoryError> {
    let has_meta: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='memory_meta')",
            [],
            |r| r.get(0),
        )
        .map_err(|_| MemoryError::err("MEMORY_STORE_INVALID", "invalid memory database"))?;
    if !has_meta {
        return Err(MemoryError::err(
            "MEMORY_STORE_INVALID",
            "database does not contain memory metadata",
        ));
    }
    let stored_project: Option<String> = conn
        .query_row(
            "SELECT value FROM memory_meta WHERE key = 'project_id'",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(MemoryError::db)?;
    let Some(stored_project) = stored_project else {
        return Err(MemoryError::err(
            "MEMORY_STORE_INVALID",
            "memory store is missing project_id metadata",
        ));
    };
    if stored_project != expected_project {
        return Err(MemoryError::err(
            "MEMORY_PROJECT_MISMATCH",
            "store belongs to a different project id",
        ));
    }
    let version_raw: String = conn
        .query_row(
            "SELECT value FROM memory_meta WHERE key = 'schema_version'",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(MemoryError::db)?
        .ok_or_else(|| {
            MemoryError::err(
                "MEMORY_STORE_INVALID",
                "memory store is missing schema_version metadata",
            )
        })?;
    let version: u32 = version_raw
        .parse()
        .map_err(|_| MemoryError::err("MEMORY_STORE_INVALID", "invalid schema_version metadata"))?;
    if version == 0 || version > SCHEMA_VERSION {
        return Err(MemoryError::err(
            "MEMORY_SCHEMA_UNSUPPORTED",
            "memory schema version is unsupported by this binary",
        ));
    }
    Ok(version)
}

fn require_current_schema(version: u32) -> Result<(), MemoryError> {
    if version < SCHEMA_VERSION {
        return Err(MemoryError::err(
            "MEMORY_MIGRATION_REQUIRED",
            "memory store requires explicit `nexus memory migrate`",
        ));
    }
    Ok(())
}

fn create_schema_v2(conn: &Connection) -> Result<(), MemoryError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS memory_meta (
             key TEXT PRIMARY KEY NOT NULL,
             value TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS memory_entries (
             id TEXT PRIMARY KEY NOT NULL,
             project_id TEXT NOT NULL,
             scope TEXT NOT NULL,
             kind TEXT NOT NULL CHECK (kind IN ('decision', 'failure', 'note', 'rule')),
             state TEXT NOT NULL CHECK (state IN ('active', 'stale', 'forgotten')),
             validity TEXT NOT NULL CHECK (validity IN ('current', 'stale', 'forgotten')),
             revision INTEGER NOT NULL CHECK (revision > 0),
             content TEXT NOT NULL,
             reason TEXT,
             source_kind TEXT NOT NULL CHECK (source_kind IN ('user', 'operator', 'agent', 'import')),
             source_ref TEXT,
             session_id TEXT,
             stale_reason TEXT,
             stale_ref TEXT,
             created_at INTEGER NOT NULL,
             updated_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS memory_revisions (
             entry_id TEXT NOT NULL REFERENCES memory_entries(id) ON DELETE CASCADE,
             revision INTEGER NOT NULL CHECK (revision > 0),
             state TEXT NOT NULL CHECK (state IN ('active', 'superseded', 'stale', 'forgotten')),
             validity TEXT NOT NULL CHECK (validity IN ('current', 'stale', 'forgotten')),
             content TEXT NOT NULL,
             reason TEXT,
             source_kind TEXT NOT NULL,
             source_ref TEXT,
             session_id TEXT,
             stale_reason TEXT,
             stale_ref TEXT,
             recorded_at INTEGER NOT NULL,
             PRIMARY KEY (entry_id, revision)
         );
         CREATE TABLE IF NOT EXISTS memory_changes (
             seq INTEGER PRIMARY KEY AUTOINCREMENT,
             entry_id TEXT NOT NULL REFERENCES memory_entries(id) ON DELETE CASCADE,
             revision INTEGER NOT NULL,
             operation TEXT NOT NULL CHECK (operation IN ('saved', 'corrected', 'invalidated', 'forgotten')),
             session_id TEXT,
             preview TEXT NOT NULL,
             recorded_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS memory_actions (
             project_id TEXT NOT NULL,
             action_id TEXT NOT NULL,
             op TEXT NOT NULL CHECK (op IN ('add', 'correct')),
             request_hash TEXT NOT NULL,
             entry_id TEXT NOT NULL REFERENCES memory_entries(id) ON DELETE CASCADE,
             revision INTEGER NOT NULL,
             recorded_at INTEGER NOT NULL,
             PRIMARY KEY (project_id, action_id)
         );
         CREATE INDEX IF NOT EXISTS idx_memory_entries_scope
             ON memory_entries (project_id, scope, state, updated_at DESC);
         CREATE INDEX IF NOT EXISTS idx_memory_entries_kind
             ON memory_entries (project_id, kind, state);
         CREATE INDEX IF NOT EXISTS idx_memory_changes_entry
             ON memory_changes (entry_id, seq);",
    )
    .map_err(MemoryError::db)
}

fn table_has_column(conn: &Connection, table: &str, col: &str) -> Result<bool, MemoryError> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(MemoryError::db)?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(MemoryError::db)?;
    for name in rows {
        if name.map_err(MemoryError::db)? == col {
            return Ok(true);
        }
    }
    Ok(false)
}

fn read_entry(
    conn: &Connection,
    project_id: &str,
    id: &str,
) -> Result<Option<MemoryEntry>, MemoryError> {
    conn.query_row(
        "SELECT id, project_id, scope, kind, state, validity, revision, content, reason,
                source_kind, source_ref, session_id, stale_reason, stale_ref, created_at, updated_at
         FROM memory_entries
         WHERE project_id = ?1 AND id = ?2",
        params![project_id, id],
        row_to_entry,
    )
    .optional()
    .map_err(MemoryError::db)
}

fn row_to_entry(r: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryEntry> {
    Ok(MemoryEntry {
        id: r.get(0)?,
        project_id: r.get(1)?,
        scope: r.get(2)?,
        kind: r.get(3)?,
        state: r.get(4)?,
        validity: r.get(5)?,
        revision: r.get::<_, i64>(6)? as u64,
        content: r.get(7)?,
        reason: r.get(8)?,
        source_kind: r.get(9)?,
        source_ref: r.get(10)?,
        session_id: r.get(11)?,
        stale_reason: r.get(12)?,
        stale_ref: r.get(13)?,
        verification: VERIFICATION_LABEL,
        created_at: r.get::<_, i64>(14)? as u64,
        updated_at: r.get::<_, i64>(15)? as u64,
    })
}

fn escape_like(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

// ---------- Operations ----------

fn holds_other_files(root: &Path) -> Result<bool, MemoryError> {
    let entries = fs::read_dir(root)
        .map_err(|_| MemoryError::io("MEMORY_STORE_ERROR", "failed to read memory root"))?;
    Ok(entries
        .flatten()
        .any(|e| !matches!(e.file_name().to_str(), Some(".gitignore" | ".ignore"))))
}

fn cmd_init(root: &Path, project_id: &str) -> Result<Value, MemoryError> {
    let existed_dir = check_not_symlink_dir(root)?;
    if !existed_dir {
        fs::create_dir_all(root)
            .map_err(|_| MemoryError::io("MEMORY_STORE_ERROR", "failed to create memory root"))?;
    }
    // INIT-ROOT-01: the store hides everything from git and closes the
    // folder, so it must not be someone's project folder.
    if existed_dir && !db_path_for(root).exists() && holds_other_files(root)? {
        return Err(MemoryError::err(
            "MEMORY_ROOT_NOT_EMPTY",
            "memory root must be a new or empty directory",
        ));
    }
    fs::set_permissions(root, fs::Permissions::from_mode(0o700))
        .map_err(|_| MemoryError::io("MEMORY_STORE_ERROR", "failed to secure memory root"))?;
    ensure_ignore_file(root, ".gitignore")?;
    ensure_ignore_file(root, ".ignore")?;

    let db_path = db_path_for(root);
    let existed_db = check_not_symlink_file(&db_path)?;
    if existed_db {
        let (conn, version) = open_read_write(root, project_id)?;
        drop(conn);
        return Ok(json!({
            "ok": true,
            "op": "memory",
            "action": "init",
            "projectId": project_id,
            "schemaVersion": version,
            "created": false,
            "verification": VERIFICATION_LABEL,
            "dbPath": db_path.display().to_string(),
        }));
    }

    // Create 0600 before SQLite writes any page.
    let _ = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&db_path)
        .map_err(|_| MemoryError::io("MEMORY_STORE_ERROR", "failed to create memory database"))?;

    let mut conn = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(MemoryError::db)?;
    configure_write_conn(&conn)?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(MemoryError::db)?;
    create_schema_v2(&tx)?;
    let ts = now_secs().to_string();
    tx.execute(
        "INSERT INTO memory_meta (key, value) VALUES ('project_id', ?1)",
        params![project_id],
    )
    .map_err(MemoryError::db)?;
    tx.execute(
        "INSERT INTO memory_meta (key, value) VALUES ('schema_version', ?1)",
        params![SCHEMA_VERSION.to_string()],
    )
    .map_err(MemoryError::db)?;
    tx.execute(
        "INSERT INTO memory_meta (key, value) VALUES ('created_at', ?1)",
        params![ts],
    )
    .map_err(MemoryError::db)?;
    tx.commit().map_err(MemoryError::db)?;

    Ok(json!({
        "ok": true,
        "op": "memory",
        "action": "init",
        "projectId": project_id,
        "schemaVersion": SCHEMA_VERSION,
        "created": true,
        "verification": VERIFICATION_LABEL,
        "dbPath": db_path.display().to_string(),
    }))
}

fn cmd_status(root: &Path, project_id: &str) -> Result<Value, MemoryError> {
    let (conn, version) = open_read_only(root, project_id)?;
    let count_state = |state: &str| -> Result<u64, MemoryError> {
        conn.query_row(
            "SELECT COUNT(*) FROM memory_entries WHERE project_id = ?1 AND state = ?2",
            params![project_id, state],
            |r| r.get::<_, i64>(0),
        )
        .map(|n| n as u64)
        .map_err(MemoryError::db)
    };
    let count_kind = |kind: &str| -> Result<u64, MemoryError> {
        conn.query_row(
            "SELECT COUNT(*) FROM memory_entries WHERE project_id = ?1 AND kind = ?2 AND state = 'active'",
            params![project_id, kind],
            |r| r.get::<_, i64>(0),
        )
        .map(|n| n as u64)
        .map_err(MemoryError::db)
    };
    let count_table = |name: &str| -> Result<u64, MemoryError> {
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                params![name],
                |r| r.get(0),
            )
            .map_err(MemoryError::db)?;
        if !exists {
            return Ok(0);
        }
        conn.query_row(&format!("SELECT COUNT(*) FROM {name}"), [], |r| {
            r.get::<_, i64>(0)
        })
        .map(|n| n as u64)
        .map_err(MemoryError::db)
    };
    Ok(json!({
        "ok": true,
        "op": "memory",
        "action": "status",
        "projectId": project_id,
        "schemaVersion": version,
        "migrationRequired": version < SCHEMA_VERSION,
        "verification": VERIFICATION_LABEL,
        "counts": {
            "active": count_state("active")?,
            "stale": count_state("stale")?,
            "forgotten": count_state("forgotten")?,
            "decisions": count_kind("decision")?,
            "failures": count_kind("failure")?,
            "notes": count_kind("note")?,
            "rules": count_kind("rule")?,
            "revisions": count_table("memory_revisions")?,
            "changes": count_table("memory_changes")?,
        }
    }))
}

fn cmd_migrate(root: &Path, project_id: &str) -> Result<Value, MemoryError> {
    let (mut conn, version) = open_read_write(root, project_id)?;
    if version == SCHEMA_VERSION {
        return Ok(json!({
            "ok": true,
            "op": "memory",
            "action": "migrate",
            "projectId": project_id,
            "fromVersion": version,
            "toVersion": SCHEMA_VERSION,
            "migrated": false,
            "verification": VERIFICATION_LABEL,
        }));
    }
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(MemoryError::db)?;
    if !table_has_column(&tx, "memory_entries", "validity")? {
        tx.execute_batch(
            "ALTER TABLE memory_entries ADD COLUMN validity TEXT NOT NULL DEFAULT 'current';",
        )
        .map_err(MemoryError::db)?;
    }
    if !table_has_column(&tx, "memory_entries", "stale_reason")? {
        tx.execute_batch("ALTER TABLE memory_entries ADD COLUMN stale_reason TEXT;")
            .map_err(MemoryError::db)?;
    }
    if !table_has_column(&tx, "memory_entries", "stale_ref")? {
        tx.execute_batch("ALTER TABLE memory_entries ADD COLUMN stale_ref TEXT;")
            .map_err(MemoryError::db)?;
    }
    tx.execute_batch(
        "UPDATE memory_entries
         SET validity = CASE
             WHEN state = 'stale' THEN 'stale'
             WHEN state = 'forgotten' THEN 'forgotten'
             ELSE 'current'
         END;",
    )
    .map_err(MemoryError::db)?;
    create_schema_v2(&tx)?;
    tx.execute_batch(
        "INSERT OR IGNORE INTO memory_revisions
             (entry_id, revision, state, validity, content, reason, source_kind, source_ref, session_id, stale_reason, stale_ref, recorded_at)
         SELECT
             id, revision, state, validity, content, reason, source_kind, source_ref, session_id, stale_reason, stale_ref, updated_at
         FROM memory_entries;
         INSERT INTO memory_changes (entry_id, revision, operation, session_id, preview, recorded_at)
         SELECT e.id, e.revision, 'saved', e.session_id, substr(e.content, 1, 120), e.updated_at
         FROM memory_entries e
         WHERE NOT EXISTS (SELECT 1 FROM memory_changes c WHERE c.entry_id = e.id);",
    )
    .map_err(MemoryError::db)?;
    tx.execute(
        "UPDATE memory_meta SET value = ?1 WHERE key = 'schema_version'",
        params![SCHEMA_VERSION.to_string()],
    )
    .map_err(MemoryError::db)?;
    tx.commit().map_err(MemoryError::db)?;

    Ok(json!({
        "ok": true,
        "op": "memory",
        "action": "migrate",
        "projectId": project_id,
        "fromVersion": version,
        "toVersion": SCHEMA_VERSION,
        "migrated": true,
        "verification": VERIFICATION_LABEL,
    }))
}

struct AddArgs {
    scope: String,
    kind: String,
    content: String,
    reason: Option<String>,
    source_kind: String,
    source_ref: Option<String>,
    session_id: Option<String>,
    action_id: Option<String>,
}

fn cmd_add(root: &Path, project_id: &str, args: AddArgs) -> Result<Value, MemoryError> {
    let vault = load_vault_secrets()?;
    let (mut conn, version) = open_read_write(root, project_id)?;
    require_current_schema(version)?;

    let mut redacted_count = 0usize;
    let (content, c1) = redact_secrets(&args.content, &vault);
    redacted_count += c1;
    let (reason, c2) = match args.reason.as_deref() {
        Some(r) => {
            let (out, c) = redact_secrets(r, &vault);
            (Some(out), c)
        }
        None => (None, 0),
    };
    redacted_count += c2;
    let (source_ref, c3) = match args.source_ref.as_deref() {
        Some(r) => {
            let (out, c) = redact_secrets(r, &vault);
            (Some(out), c)
        }
        None => (None, 0),
    };
    redacted_count += c3;

    let req_hash = sha256_hex(&[
        "add",
        project_id,
        &args.scope,
        &args.kind,
        &content,
        reason.as_deref().unwrap_or(""),
        &args.source_kind,
        source_ref.as_deref().unwrap_or(""),
    ]);

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(MemoryError::db)?;

    if let Some(action_id) = args.action_id.as_deref() {
        let existing: Option<(String, String, String)> = tx
            .query_row(
                "SELECT op, request_hash, entry_id FROM memory_actions
                 WHERE project_id = ?1 AND action_id = ?2",
                params![project_id, action_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(MemoryError::db)?;
        if let Some((op, hash, entry_id)) = existing {
            if op != "add" || hash != req_hash {
                return Err(MemoryError::err(
                    "MEMORY_ACTION_CONFLICT",
                    "action-id was already used for a different request",
                ));
            }
            let entry = read_entry(&tx, project_id, &entry_id)?.ok_or_else(|| {
                MemoryError::err("MEMORY_STORE_INVALID", "action target entry missing")
            })?;
            return Ok(json!({
                "ok": true,
                "op": "memory",
                "action": "add",
                "idempotent": true,
                "resurrected": false,
                "redactedCount": redacted_count,
                "verification": VERIFICATION_LABEL,
                "entry": entry,
            }));
        }
    }

    let id = generate_entry_id()?;
    let ts = now_secs() as i64;
    tx.execute(
        "INSERT INTO memory_entries
             (id, project_id, scope, kind, state, validity, revision, content, reason, source_kind, source_ref, session_id, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, 'active', 'current', 1, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
        params![
            id,
            project_id,
            args.scope,
            args.kind,
            content,
            reason,
            args.source_kind,
            source_ref,
            args.session_id,
            ts
        ],
    )
    .map_err(MemoryError::db)?;
    tx.execute(
        "INSERT INTO memory_revisions
             (entry_id, revision, state, validity, content, reason, source_kind, source_ref, session_id, recorded_at)
         VALUES (?1, 1, 'active', 'current', ?2, ?3, ?4, ?5, ?6, ?7)",
        params![id, content, reason, args.source_kind, source_ref, args.session_id, ts],
    )
    .map_err(MemoryError::db)?;
    let preview = truncate_utf8(&content, MAX_PREVIEW_BYTES);
    tx.execute(
        "INSERT INTO memory_changes (entry_id, revision, operation, session_id, preview, recorded_at)
         VALUES (?1, 1, 'saved', ?2, ?3, ?4)",
        params![id, args.session_id, preview, ts],
    )
    .map_err(MemoryError::db)?;
    if let Some(action_id) = args.action_id.as_deref() {
        tx.execute(
            "INSERT INTO memory_actions (project_id, action_id, op, request_hash, entry_id, revision, recorded_at)
             VALUES (?1, ?2, 'add', ?3, ?4, 1, ?5)",
            params![project_id, action_id, req_hash, id, ts],
        )
        .map_err(MemoryError::db)?;
    }
    let entry = read_entry(&tx, project_id, &id)?
        .ok_or_else(|| MemoryError::err("MEMORY_STORE_ERROR", "failed to read inserted entry"))?;
    tx.commit().map_err(MemoryError::db)?;

    Ok(json!({
        "ok": true,
        "op": "memory",
        "action": "add",
        "idempotent": false,
        "redactedCount": redacted_count,
        "verification": VERIFICATION_LABEL,
        "entry": entry,
    }))
}

struct CorrectArgs {
    id: String,
    expected_revision: u64,
    content: String,
    reason: Option<String>,
    source_kind: String,
    source_ref: Option<String>,
    session_id: Option<String>,
    action_id: Option<String>,
}

fn cmd_correct(root: &Path, project_id: &str, args: CorrectArgs) -> Result<Value, MemoryError> {
    let vault = load_vault_secrets()?;
    let (mut conn, version) = open_read_write(root, project_id)?;
    require_current_schema(version)?;

    let mut redacted_count = 0usize;
    let (content, c1) = redact_secrets(&args.content, &vault);
    redacted_count += c1;
    let (reason, c2) = match args.reason.as_deref() {
        Some(r) => {
            let (out, c) = redact_secrets(r, &vault);
            (Some(out), c)
        }
        None => (None, 0),
    };
    redacted_count += c2;
    let (source_ref, c3) = match args.source_ref.as_deref() {
        Some(r) => {
            let (out, c) = redact_secrets(r, &vault);
            (Some(out), c)
        }
        None => (None, 0),
    };
    redacted_count += c3;

    let expected_str = args.expected_revision.to_string();
    let req_hash = sha256_hex(&[
        "correct",
        project_id,
        &args.id,
        &expected_str,
        &content,
        reason.as_deref().unwrap_or(""),
        &args.source_kind,
        source_ref.as_deref().unwrap_or(""),
    ]);

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(MemoryError::db)?;

    if let Some(action_id) = args.action_id.as_deref() {
        let existing: Option<(String, String, String)> = tx
            .query_row(
                "SELECT op, request_hash, entry_id FROM memory_actions
                 WHERE project_id = ?1 AND action_id = ?2",
                params![project_id, action_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(MemoryError::db)?;
        if let Some((op, hash, entry_id)) = existing {
            if op != "correct" || hash != req_hash {
                return Err(MemoryError::err(
                    "MEMORY_ACTION_CONFLICT",
                    "action-id was already used for a different request",
                ));
            }
            let entry = read_entry(&tx, project_id, &entry_id)?.ok_or_else(|| {
                MemoryError::err("MEMORY_STORE_INVALID", "action target entry missing")
            })?;
            return Ok(json!({
                "ok": true,
                "op": "memory",
                "action": "correct",
                "idempotent": true,
                "redactedCount": redacted_count,
                "verification": VERIFICATION_LABEL,
                "entry": entry,
            }));
        }
    }

    let current = read_entry(&tx, project_id, &args.id)?
        .ok_or_else(|| MemoryError::err("MEMORY_NOT_FOUND", "memory entry not found"))?;
    if current.state == "forgotten" {
        return Err(MemoryError::err(
            "MEMORY_FORGOTTEN",
            "entry is forgotten and cannot be corrected",
        ));
    }
    if current.revision != args.expected_revision {
        return Err(MemoryError::err(
            "MEMORY_REVISION_CONFLICT",
            format!(
                "expected revision {} but current revision is {}",
                args.expected_revision, current.revision
            ),
        ));
    }

    let next_rev = current.revision + 1;
    let ts = now_secs() as i64;
    tx.execute(
        "UPDATE memory_revisions SET state = 'superseded' WHERE entry_id = ?1 AND revision = ?2",
        params![args.id, current.revision as i64],
    )
    .map_err(MemoryError::db)?;
    tx.execute(
        "UPDATE memory_entries
         SET state = 'active', validity = 'current', revision = ?1, content = ?2, reason = ?3,
             source_kind = ?4, source_ref = ?5, session_id = ?6,
             stale_reason = NULL, stale_ref = NULL, updated_at = ?7
         WHERE project_id = ?8 AND id = ?9",
        params![
            next_rev as i64,
            content,
            reason,
            args.source_kind,
            source_ref,
            args.session_id,
            ts,
            project_id,
            args.id
        ],
    )
    .map_err(MemoryError::db)?;
    tx.execute(
        "INSERT INTO memory_revisions
             (entry_id, revision, state, validity, content, reason, source_kind, source_ref, session_id, recorded_at)
         VALUES (?1, ?2, 'active', 'current', ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            args.id,
            next_rev as i64,
            content,
            reason,
            args.source_kind,
            source_ref,
            args.session_id,
            ts
        ],
    )
    .map_err(MemoryError::db)?;
    let preview = truncate_utf8(&content, MAX_PREVIEW_BYTES);
    tx.execute(
        "INSERT INTO memory_changes (entry_id, revision, operation, session_id, preview, recorded_at)
         VALUES (?1, ?2, 'corrected', ?3, ?4, ?5)",
        params![args.id, next_rev as i64, args.session_id, preview, ts],
    )
    .map_err(MemoryError::db)?;
    if let Some(action_id) = args.action_id.as_deref() {
        tx.execute(
            "INSERT INTO memory_actions (project_id, action_id, op, request_hash, entry_id, revision, recorded_at)
             VALUES (?1, ?2, 'correct', ?3, ?4, ?5, ?6)",
            params![project_id, action_id, req_hash, args.id, next_rev as i64, ts],
        )
        .map_err(MemoryError::db)?;
    }
    let entry = read_entry(&tx, project_id, &args.id)?
        .ok_or_else(|| MemoryError::err("MEMORY_STORE_ERROR", "failed to read updated entry"))?;
    tx.commit().map_err(MemoryError::db)?;

    Ok(json!({
        "ok": true,
        "op": "memory",
        "action": "correct",
        "idempotent": false,
        "redactedCount": redacted_count,
        "verification": VERIFICATION_LABEL,
        "entry": entry,
    }))
}

fn cmd_invalidate(
    root: &Path,
    project_id: &str,
    id: &str,
    expected_revision: u64,
    reason_raw: &str,
    source_ref_raw: Option<&str>,
    session_id: Option<&str>,
) -> Result<Value, MemoryError> {
    let vault = load_vault_secrets()?;
    let (mut conn, version) = open_read_write(root, project_id)?;
    require_current_schema(version)?;

    let (stale_reason, mut redacted_count) = redact_secrets(reason_raw, &vault);
    let stale_ref = match source_ref_raw {
        Some(r) => {
            let (out, c) = redact_secrets(r, &vault);
            redacted_count += c;
            Some(out)
        }
        None => None,
    };

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(MemoryError::db)?;
    let current = read_entry(&tx, project_id, id)?
        .ok_or_else(|| MemoryError::err("MEMORY_NOT_FOUND", "memory entry not found"))?;
    if current.state == "forgotten" {
        return Err(MemoryError::err(
            "MEMORY_FORGOTTEN",
            "entry is forgotten and cannot be invalidated",
        ));
    }
    if current.revision != expected_revision {
        return Err(MemoryError::err(
            "MEMORY_REVISION_CONFLICT",
            format!(
                "expected revision {expected_revision} but current revision is {}",
                current.revision
            ),
        ));
    }
    let next_rev = current.revision + 1;
    let ts = now_secs() as i64;
    tx.execute(
        "UPDATE memory_revisions SET state = 'superseded' WHERE entry_id = ?1 AND revision = ?2",
        params![id, current.revision as i64],
    )
    .map_err(MemoryError::db)?;
    tx.execute(
        "UPDATE memory_entries
         SET state = 'stale', validity = 'stale', revision = ?1, stale_reason = ?2, stale_ref = ?3, updated_at = ?4
         WHERE project_id = ?5 AND id = ?6",
        params![next_rev as i64, stale_reason, stale_ref, ts, project_id, id],
    )
    .map_err(MemoryError::db)?;
    tx.execute(
        "INSERT INTO memory_revisions
             (entry_id, revision, state, validity, content, reason, source_kind, source_ref, session_id, stale_reason, stale_ref, recorded_at)
         VALUES (?1, ?2, 'stale', 'stale', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            id,
            next_rev as i64,
            current.content,
            current.reason,
            current.source_kind,
            current.source_ref,
            session_id,
            stale_reason,
            stale_ref,
            ts
        ],
    )
    .map_err(MemoryError::db)?;
    let preview = truncate_utf8(&stale_reason, MAX_PREVIEW_BYTES);
    tx.execute(
        "INSERT INTO memory_changes (entry_id, revision, operation, session_id, preview, recorded_at)
         VALUES (?1, ?2, 'invalidated', ?3, ?4, ?5)",
        params![id, next_rev as i64, session_id, preview, ts],
    )
    .map_err(MemoryError::db)?;
    let entry = read_entry(&tx, project_id, id)?
        .ok_or_else(|| MemoryError::err("MEMORY_STORE_ERROR", "failed to read stale entry"))?;
    tx.commit().map_err(MemoryError::db)?;

    Ok(json!({
        "ok": true,
        "op": "memory",
        "action": "invalidate",
        "redactedCount": redacted_count,
        "verification": VERIFICATION_LABEL,
        "entry": entry,
    }))
}

fn cmd_forget(
    root: &Path,
    project_id: &str,
    id: &str,
    expected_revision: u64,
    session_id: Option<&str>,
) -> Result<Value, MemoryError> {
    let (mut conn, version) = open_read_write(root, project_id)?;
    require_current_schema(version)?;

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(MemoryError::db)?;
    let current = read_entry(&tx, project_id, id)?
        .ok_or_else(|| MemoryError::err("MEMORY_NOT_FOUND", "memory entry not found"))?;
    if current.state == "forgotten" {
        return Err(MemoryError::err(
            "MEMORY_ALREADY_FORGOTTEN",
            "entry is already forgotten",
        ));
    }
    if current.revision != expected_revision {
        return Err(MemoryError::err(
            "MEMORY_REVISION_CONFLICT",
            format!(
                "expected revision {expected_revision} but current revision is {}",
                current.revision
            ),
        ));
    }

    let next_rev = current.revision + 1;
    let ts = now_secs() as i64;
    tx.execute(
        "UPDATE memory_entries
         SET state = 'forgotten', validity = 'forgotten', revision = ?1,
             content = ?2, reason = NULL, source_ref = NULL, stale_reason = NULL, stale_ref = NULL, updated_at = ?3
         WHERE project_id = ?4 AND id = ?5",
        params![next_rev as i64, FORGOTTEN_MARKER, ts, project_id, id],
    )
    .map_err(MemoryError::db)?;
    // Hard-scrub prior revisions and change previews so raw SQLite cannot recover deleted text.
    tx.execute(
        "UPDATE memory_revisions
         SET state = 'forgotten', validity = 'forgotten',
             content = ?1, reason = NULL, source_ref = NULL, stale_reason = NULL, stale_ref = NULL
         WHERE entry_id = ?2",
        params![FORGOTTEN_MARKER, id],
    )
    .map_err(MemoryError::db)?;
    tx.execute(
        "INSERT INTO memory_revisions
             (entry_id, revision, state, validity, content, reason, source_kind, source_ref, session_id, recorded_at)
         VALUES (?1, ?2, 'forgotten', 'forgotten', ?3, NULL, ?4, NULL, ?5, ?6)",
        params![id, next_rev as i64, FORGOTTEN_MARKER, current.source_kind, session_id, ts],
    )
    .map_err(MemoryError::db)?;
    tx.execute(
        "UPDATE memory_changes SET preview = ?1 WHERE entry_id = ?2",
        params![FORGOTTEN_MARKER, id],
    )
    .map_err(MemoryError::db)?;
    tx.execute(
        "INSERT INTO memory_changes (entry_id, revision, operation, session_id, preview, recorded_at)
         VALUES (?1, ?2, 'forgotten', ?3, ?4, ?5)",
        params![id, next_rev as i64, session_id, FORGOTTEN_MARKER, ts],
    )
    .map_err(MemoryError::db)?;
    tx.commit().map_err(MemoryError::db)?;

    // Flush scrubbed pages out of WAL immediately (secure_delete zeroes freed cells).
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");

    Ok(json!({
        "ok": true,
        "op": "memory",
        "action": "forget",
        "projectId": project_id,
        "id": id,
        "state": "forgotten",
        "validity": "forgotten",
        "revision": next_rev,
        "verification": VERIFICATION_LABEL,
    }))
}

fn cmd_get(
    root: &Path,
    project_id: &str,
    id: &str,
    include_stale: bool,
) -> Result<Value, MemoryError> {
    let (conn, version) = open_read_only(root, project_id)?;
    require_current_schema(version)?;
    let entry = read_entry(&conn, project_id, id)?
        .ok_or_else(|| MemoryError::err("MEMORY_NOT_FOUND", "memory entry not found"))?;
    if entry.state == "forgotten" || (entry.state == "stale" && !include_stale) {
        return Err(MemoryError::err(
            "MEMORY_NOT_FOUND",
            "memory entry not found",
        ));
    }
    Ok(json!({
        "ok": true,
        "op": "memory",
        "action": "get",
        "verification": VERIFICATION_LABEL,
        "entry": entry,
    }))
}

struct QueryOpts {
    scope: Option<String>,
    kind: Option<String>,
    query: Option<String>,
    include_stale: bool,
    include_forgotten: bool,
    limit: usize,
    max_bytes: usize,
}

fn cmd_query(
    root: &Path,
    project_id: &str,
    action: &'static str,
    opts: QueryOpts,
) -> Result<Value, MemoryError> {
    let (conn, version) = open_read_only(root, project_id)?;
    require_current_schema(version)?;

    let mut sql = String::from(
        "SELECT id, project_id, scope, kind, state, validity, revision, content, reason,
                source_kind, source_ref, session_id, stale_reason, stale_ref, created_at, updated_at
         FROM memory_entries
         WHERE project_id = ?1",
    );
    let mut states = vec!["'active'"];
    if opts.include_stale {
        states.push("'stale'");
    }
    if opts.include_forgotten && opts.query.is_none() {
        states.push("'forgotten'");
    }
    sql.push_str(&format!(" AND state IN ({})", states.join(",")));

    let mut binds: Vec<rusqlite::types::Value> = vec![project_id.to_string().into()];
    if let Some(scope) = &opts.scope {
        binds.push(scope.clone().into());
        sql.push_str(&format!(" AND scope = ?{}", binds.len()));
    }
    if let Some(kind) = &opts.kind {
        binds.push(kind.clone().into());
        sql.push_str(&format!(" AND kind = ?{}", binds.len()));
    }
    if let Some(query) = &opts.query {
        let pattern = format!("%{}%", escape_like(query));
        binds.push(pattern.into());
        let idx = binds.len();
        sql.push_str(&format!(
            " AND (content LIKE ?{idx} ESCAPE '\\' COLLATE NOCASE
                   OR COALESCE(reason, '') LIKE ?{idx} ESCAPE '\\' COLLATE NOCASE
                   OR scope LIKE ?{idx} ESCAPE '\\' COLLATE NOCASE)"
        ));
    }
    // Fetch one extra row to know accurately if more exist past `limit`.
    let fetch_cap = opts.limit.saturating_add(1) as i64;
    sql.push_str(&format!(
        " ORDER BY updated_at DESC, id ASC LIMIT {fetch_cap}"
    ));

    let mut stmt = conn.prepare(&sql).map_err(MemoryError::db)?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(binds), row_to_entry)
        .map_err(MemoryError::db)?;
    let mut all = Vec::new();
    for r in rows {
        all.push(r.map_err(MemoryError::db)?);
    }
    let total_extra = usize::from(all.len() > opts.limit);
    if all.len() > opts.limit {
        all.truncate(opts.limit);
    }

    let mut payload = json!({
        "ok": true,
        "op": "memory",
        "action": action,
        "projectId": project_id,
        "verification": VERIFICATION_LABEL,
        "omitted": all.len() + total_extra,
        "truncated": (all.len() + total_extra) > 0,
        "items": [],
    });
    let mut omitted = all.len() + total_extra;
    let mut admitted: Vec<MemoryEntry> = Vec::new();
    for item in all {
        admitted.push(item);
        omitted -= 1;
        payload["items"] = serde_json::to_value(&admitted).unwrap_or_else(|_| json!([]));
        payload["omitted"] = json!(omitted);
        payload["truncated"] = json!(omitted > 0);
        if serde_json::to_string(&payload).map_or(usize::MAX, |s| s.len()) > opts.max_bytes {
            admitted.pop();
            omitted += 1;
            payload["items"] = serde_json::to_value(&admitted).unwrap_or_else(|_| json!([]));
            payload["omitted"] = json!(omitted);
            payload["truncated"] = json!(true);
            break;
        }
    }
    if omitted == 0 {
        payload["truncated"] = json!(false);
    }
    Ok(payload)
}

fn cmd_history(
    root: &Path,
    project_id: &str,
    id: &str,
    limit: usize,
    max_bytes: usize,
) -> Result<Value, MemoryError> {
    let (conn, version) = open_read_only(root, project_id)?;
    require_current_schema(version)?;
    let entry = read_entry(&conn, project_id, id)?
        .ok_or_else(|| MemoryError::err("MEMORY_NOT_FOUND", "memory entry not found"))?;

    let mut rev_stmt = conn
        .prepare(
            "SELECT revision, state, validity, content, reason, source_kind, source_ref, session_id, stale_reason, stale_ref, recorded_at
             FROM memory_revisions WHERE entry_id = ?1 ORDER BY revision ASC LIMIT ?2",
        )
        .map_err(MemoryError::db)?;
    let rev_rows = rev_stmt
        .query_map(params![id, limit as i64], |r| {
            Ok(RevisionRow {
                revision: r.get::<_, i64>(0)? as u64,
                state: r.get(1)?,
                validity: r.get(2)?,
                content: r.get(3)?,
                reason: r.get(4)?,
                source_kind: r.get(5)?,
                source_ref: r.get(6)?,
                session_id: r.get(7)?,
                stale_reason: r.get(8)?,
                stale_ref: r.get(9)?,
                recorded_at: r.get::<_, i64>(10)? as u64,
            })
        })
        .map_err(MemoryError::db)?;
    let mut revisions = Vec::new();
    for r in rev_rows {
        revisions.push(r.map_err(MemoryError::db)?);
    }

    let mut ch_stmt = conn
        .prepare(
            "SELECT seq, revision, operation, session_id, preview, recorded_at
             FROM memory_changes WHERE entry_id = ?1 ORDER BY seq ASC LIMIT ?2",
        )
        .map_err(MemoryError::db)?;
    let ch_rows = ch_stmt
        .query_map(params![id, limit as i64], |r| {
            Ok(ChangeRow {
                seq: r.get::<_, i64>(0)? as u64,
                revision: r.get::<_, i64>(1)? as u64,
                operation: r.get(2)?,
                session_id: r.get(3)?,
                preview: r.get(4)?,
                recorded_at: r.get::<_, i64>(5)? as u64,
            })
        })
        .map_err(MemoryError::db)?;
    let mut changes = Vec::new();
    for c in ch_rows {
        changes.push(c.map_err(MemoryError::db)?);
    }

    let mut payload = json!({
        "ok": true,
        "op": "memory",
        "action": "history",
        "projectId": project_id,
        "id": id,
        "state": entry.state,
        "validity": entry.validity,
        "revision": entry.revision,
        "verification": VERIFICATION_LABEL,
        "truncated": false,
        "revisions": revisions,
        "changes": changes,
    });
    while serde_json::to_string(&payload).map_or(usize::MAX, |s| s.len()) > max_bytes {
        if !revisions.is_empty() && revisions.len() >= changes.len() {
            revisions.pop();
        } else if !changes.is_empty() {
            changes.pop();
        } else {
            break;
        }
        payload["revisions"] = serde_json::to_value(&revisions).unwrap_or_else(|_| json!([]));
        payload["changes"] = serde_json::to_value(&changes).unwrap_or_else(|_| json!([]));
        payload["truncated"] = json!(true);
    }
    Ok(payload)
}

// ---------- CLI parsing ----------

struct ParsedFlags {
    values: Vec<(String, String)>,
    bools: HashSet<String>,
}

impl ParsedFlags {
    fn get_opt(&self, name: &str) -> Option<&str> {
        self.values
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    fn get_req(&self, name: &str) -> Result<&str, MemoryError> {
        self.get_opt(name)
            .ok_or_else(|| MemoryError::bad_input(format!("missing required flag {name}")))
    }

    fn has(&self, name: &str) -> bool {
        self.bools.contains(name)
    }
}

fn parse_flags(
    args: &[String],
    value_flags: &[&str],
    bool_flags: &[&str],
) -> Result<ParsedFlags, MemoryError> {
    let mut values = Vec::new();
    let mut bools = HashSet::new();
    let mut seen = HashSet::new();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if value_flags.contains(&arg.as_str()) {
            if !seen.insert(arg.clone()) {
                return Err(MemoryError::bad_input(format!("duplicate flag {arg}")));
            }
            let Some(val) = args.get(i + 1) else {
                return Err(MemoryError::bad_input(format!(
                    "flag {arg} requires a value"
                )));
            };
            values.push((arg.clone(), val.clone()));
            i += 2;
        } else if bool_flags.contains(&arg.as_str()) {
            if !seen.insert(arg.clone()) {
                return Err(MemoryError::bad_input(format!("duplicate flag {arg}")));
            }
            bools.insert(arg.clone());
            i += 1;
        } else {
            return Err(MemoryError::bad_input("unexpected argument"));
        }
    }
    Ok(ParsedFlags { values, bools })
}

fn parse_u64_flag(raw: &str, name: &str) -> Result<u64, MemoryError> {
    raw.parse::<u64>()
        .ok()
        .filter(|v| *v > 0)
        .ok_or_else(|| MemoryError::bad_input(format!("{name} must be a positive integer")))
}

fn parse_bounded_usize(
    raw: Option<&str>,
    default: usize,
    min: usize,
    max: usize,
    name: &str,
) -> Result<usize, MemoryError> {
    let Some(raw) = raw else {
        return Ok(default);
    };
    let v = raw
        .parse::<usize>()
        .map_err(|_| MemoryError::bad_input(format!("{name} must be an integer")))?;
    if v < min || v > max {
        return Err(MemoryError::bad_input(format!(
            "{name} must be in {min}..={max}"
        )));
    }
    Ok(v)
}

fn dispatch(args: &[String]) -> Result<Value, MemoryError> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err(MemoryError::bad_input(
            "usage: nexus memory init|status|migrate|add|correct|invalidate|forget|get|list|search|history --root <dir> --project <id> ...",
        ));
    };
    let rest = &args[1..];
    match sub {
        "init" => {
            let f = parse_flags(rest, &["--root", "--project"], &[])?;
            let root = PathBuf::from(f.get_req("--root")?);
            let project = validate_project_id(f.get_req("--project")?)?;
            cmd_init(&root, &project)
        }
        "status" => {
            let f = parse_flags(rest, &["--root", "--project"], &[])?;
            let root = PathBuf::from(f.get_req("--root")?);
            let project = validate_project_id(f.get_req("--project")?)?;
            cmd_status(&root, &project)
        }
        "migrate" => {
            let f = parse_flags(rest, &["--root", "--project"], &[])?;
            let root = PathBuf::from(f.get_req("--root")?);
            let project = validate_project_id(f.get_req("--project")?)?;
            cmd_migrate(&root, &project)
        }
        "add" => {
            let f = parse_flags(
                rest,
                &[
                    "--root",
                    "--project",
                    "--scope",
                    "--kind",
                    "--content",
                    "--reason",
                    "--source-kind",
                    "--source-ref",
                    "--session",
                    "--action-id",
                ],
                &[],
            )?;
            let root = PathBuf::from(f.get_req("--root")?);
            let project = validate_project_id(f.get_req("--project")?)?;
            let scope = validate_scope(f.get_req("--scope")?)?;
            let kind = validate_kind(f.get_req("--kind")?)?;
            let content = validate_text(
                f.get_req("--content")?,
                MAX_CONTENT_BYTES,
                true,
                "MEMORY_CONTENT_INVALID",
            )?;
            let reason = f
                .get_opt("--reason")
                .map(|r| validate_text(r, MAX_REASON_BYTES, true, "MEMORY_REASON_INVALID"))
                .transpose()?;
            let source_kind =
                validate_source_kind(f.get_opt("--source-kind").unwrap_or("operator"))?;
            let source_ref = f
                .get_opt("--source-ref")
                .map(|r| validate_text(r, MAX_SOURCE_REF_BYTES, false, "MEMORY_PROVENANCE_INVALID"))
                .transpose()?;
            let session_id = f
                .get_opt("--session")
                .map(|s| validate_token_id(s, MAX_SESSION_BYTES, "MEMORY_SESSION_INVALID"))
                .transpose()?;
            let action_id = f
                .get_opt("--action-id")
                .map(|s| validate_token_id(s, MAX_ACTION_ID_BYTES, "MEMORY_ACTION_ID_INVALID"))
                .transpose()?;
            cmd_add(
                &root,
                &project,
                AddArgs {
                    scope,
                    kind,
                    content,
                    reason,
                    source_kind,
                    source_ref,
                    session_id,
                    action_id,
                },
            )
        }
        "correct" => {
            let f = parse_flags(
                rest,
                &[
                    "--root",
                    "--project",
                    "--id",
                    "--expected-revision",
                    "--content",
                    "--reason",
                    "--source-kind",
                    "--source-ref",
                    "--session",
                    "--action-id",
                ],
                &[],
            )?;
            let root = PathBuf::from(f.get_req("--root")?);
            let project = validate_project_id(f.get_req("--project")?)?;
            let id = validate_token_id(f.get_req("--id")?, MAX_ID_BYTES, "MEMORY_ID_INVALID")?;
            let expected_revision =
                parse_u64_flag(f.get_req("--expected-revision")?, "--expected-revision")?;
            let content = validate_text(
                f.get_req("--content")?,
                MAX_CONTENT_BYTES,
                true,
                "MEMORY_CONTENT_INVALID",
            )?;
            let reason = f
                .get_opt("--reason")
                .map(|r| validate_text(r, MAX_REASON_BYTES, true, "MEMORY_REASON_INVALID"))
                .transpose()?;
            let source_kind =
                validate_source_kind(f.get_opt("--source-kind").unwrap_or("operator"))?;
            let source_ref = f
                .get_opt("--source-ref")
                .map(|r| validate_text(r, MAX_SOURCE_REF_BYTES, false, "MEMORY_PROVENANCE_INVALID"))
                .transpose()?;
            let session_id = f
                .get_opt("--session")
                .map(|s| validate_token_id(s, MAX_SESSION_BYTES, "MEMORY_SESSION_INVALID"))
                .transpose()?;
            let action_id = f
                .get_opt("--action-id")
                .map(|s| validate_token_id(s, MAX_ACTION_ID_BYTES, "MEMORY_ACTION_ID_INVALID"))
                .transpose()?;
            cmd_correct(
                &root,
                &project,
                CorrectArgs {
                    id,
                    expected_revision,
                    content,
                    reason,
                    source_kind,
                    source_ref,
                    session_id,
                    action_id,
                },
            )
        }
        "invalidate" => {
            let f = parse_flags(
                rest,
                &[
                    "--root",
                    "--project",
                    "--id",
                    "--expected-revision",
                    "--reason",
                    "--source-ref",
                    "--session",
                ],
                &[],
            )?;
            let root = PathBuf::from(f.get_req("--root")?);
            let project = validate_project_id(f.get_req("--project")?)?;
            let id = validate_token_id(f.get_req("--id")?, MAX_ID_BYTES, "MEMORY_ID_INVALID")?;
            let expected_revision =
                parse_u64_flag(f.get_req("--expected-revision")?, "--expected-revision")?;
            let reason = validate_text(
                f.get_req("--reason")?,
                MAX_REASON_BYTES,
                true,
                "MEMORY_REASON_INVALID",
            )?;
            let source_ref = f
                .get_opt("--source-ref")
                .map(|r| validate_text(r, MAX_SOURCE_REF_BYTES, false, "MEMORY_PROVENANCE_INVALID"))
                .transpose()?;
            let session_id = f
                .get_opt("--session")
                .map(|s| validate_token_id(s, MAX_SESSION_BYTES, "MEMORY_SESSION_INVALID"))
                .transpose()?;
            cmd_invalidate(
                &root,
                &project,
                &id,
                expected_revision,
                &reason,
                source_ref.as_deref(),
                session_id.as_deref(),
            )
        }
        "forget" => {
            let f = parse_flags(
                rest,
                &[
                    "--root",
                    "--project",
                    "--id",
                    "--expected-revision",
                    "--session",
                ],
                &[],
            )?;
            let root = PathBuf::from(f.get_req("--root")?);
            let project = validate_project_id(f.get_req("--project")?)?;
            let id = validate_token_id(f.get_req("--id")?, MAX_ID_BYTES, "MEMORY_ID_INVALID")?;
            let expected_revision =
                parse_u64_flag(f.get_req("--expected-revision")?, "--expected-revision")?;
            let session_id = f
                .get_opt("--session")
                .map(|s| validate_token_id(s, MAX_SESSION_BYTES, "MEMORY_SESSION_INVALID"))
                .transpose()?;
            cmd_forget(
                &root,
                &project,
                &id,
                expected_revision,
                session_id.as_deref(),
            )
        }
        "get" => {
            let f = parse_flags(rest, &["--root", "--project", "--id"], &["--include-stale"])?;
            let root = PathBuf::from(f.get_req("--root")?);
            let project = validate_project_id(f.get_req("--project")?)?;
            let id = validate_token_id(f.get_req("--id")?, MAX_ID_BYTES, "MEMORY_ID_INVALID")?;
            cmd_get(&root, &project, &id, f.has("--include-stale"))
        }
        "list" => {
            let f = parse_flags(
                rest,
                &[
                    "--root",
                    "--project",
                    "--scope",
                    "--kind",
                    "--limit",
                    "--max-bytes",
                ],
                &["--include-stale", "--include-forgotten"],
            )?;
            let root = PathBuf::from(f.get_req("--root")?);
            let project = validate_project_id(f.get_req("--project")?)?;
            let scope = f.get_opt("--scope").map(validate_scope).transpose()?;
            let kind = f.get_opt("--kind").map(validate_kind).transpose()?;
            let limit =
                parse_bounded_usize(f.get_opt("--limit"), DEFAULT_LIMIT, 1, MAX_LIMIT, "--limit")?;
            let max_bytes = parse_bounded_usize(
                f.get_opt("--max-bytes"),
                DEFAULT_MAX_BYTES,
                MIN_MAX_BYTES,
                MAX_MAX_BYTES,
                "--max-bytes",
            )?;
            cmd_query(
                &root,
                &project,
                "list",
                QueryOpts {
                    scope,
                    kind,
                    query: None,
                    include_stale: f.has("--include-stale"),
                    include_forgotten: f.has("--include-forgotten"),
                    limit,
                    max_bytes,
                },
            )
        }
        "search" => {
            let f = parse_flags(
                rest,
                &[
                    "--root",
                    "--project",
                    "--query",
                    "--scope",
                    "--kind",
                    "--limit",
                    "--max-bytes",
                ],
                &["--include-stale"],
            )?;
            let root = PathBuf::from(f.get_req("--root")?);
            let project = validate_project_id(f.get_req("--project")?)?;
            let query = validate_text(
                f.get_req("--query")?,
                MAX_QUERY_BYTES,
                false,
                "MEMORY_QUERY_INVALID",
            )?;
            let scope = f.get_opt("--scope").map(validate_scope).transpose()?;
            let kind = f.get_opt("--kind").map(validate_kind).transpose()?;
            let limit =
                parse_bounded_usize(f.get_opt("--limit"), DEFAULT_LIMIT, 1, MAX_LIMIT, "--limit")?;
            let max_bytes = parse_bounded_usize(
                f.get_opt("--max-bytes"),
                DEFAULT_MAX_BYTES,
                MIN_MAX_BYTES,
                MAX_MAX_BYTES,
                "--max-bytes",
            )?;
            cmd_query(
                &root,
                &project,
                "search",
                QueryOpts {
                    scope,
                    kind,
                    query: Some(query),
                    include_stale: f.has("--include-stale"),
                    include_forgotten: false,
                    limit,
                    max_bytes,
                },
            )
        }
        "history" => {
            let f = parse_flags(
                rest,
                &["--root", "--project", "--id", "--limit", "--max-bytes"],
                &[],
            )?;
            let root = PathBuf::from(f.get_req("--root")?);
            let project = validate_project_id(f.get_req("--project")?)?;
            let id = validate_token_id(f.get_req("--id")?, MAX_ID_BYTES, "MEMORY_ID_INVALID")?;
            let limit =
                parse_bounded_usize(f.get_opt("--limit"), DEFAULT_LIMIT, 1, MAX_LIMIT, "--limit")?;
            let max_bytes = parse_bounded_usize(
                f.get_opt("--max-bytes"),
                DEFAULT_MAX_BYTES,
                MIN_MAX_BYTES,
                MAX_MAX_BYTES,
                "--max-bytes",
            )?;
            cmd_history(&root, &project, &id, limit, max_bytes)
        }
        _ => Err(MemoryError::bad_input("unknown memory subcommand")),
    }
}

pub fn run_memory_mode(args: &[String]) -> ExitCode {
    let mut out = io::stdout().lock();
    match dispatch(args) {
        Ok(payload) => {
            let line =
                serde_json::to_string(&payload).unwrap_or_else(|_| "{\"ok\":false}".to_string());
            let _ = writeln!(out, "{line}");
            let _ = out.flush();
            ExitCode::SUCCESS
        }
        Err(err) => {
            let payload = json!({
                "ok": false,
                "op": "memory",
                "error": {
                    "code": err.code,
                    "message": err.message,
                }
            });
            let line =
                serde_json::to_string(&payload).unwrap_or_else(|_| "{\"ok\":false}".to_string());
            let _ = writeln!(out, "{line}");
            let _ = out.flush();
            ExitCode::from(err.exit_code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_secrets_covers_patterns_and_vault_values() {
        let vault = vec!["ExactVaultSecret!99".to_string()];
        let sample = "key=sk-1234567890abcdef token=Bearer ghp_AbCdEfGhIjKlMnOpQr \
                      url=https://u:pw123@example.com/x jwt=eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcDEF123 \
                      secret=ExactVaultSecret!99 password='my pass word'";
        let (out, count) = redact_secrets(sample, &vault);
        assert!(count >= 5, "count={count} out={out}");
        for forbidden in [
            "sk-1234567890abcdef",
            "ghp_AbCdEfGhIjKlMnOpQr",
            "pw123",
            "eyJhbGciOiJIUzI1NiJ9",
            "ExactVaultSecret!99",
            "my pass word",
        ] {
            assert!(!out.contains(forbidden), "leaked {forbidden} in {out}");
        }
    }

    #[test]
    fn redact_secrets_covers_env_json_and_live_keys() {
        for (sample, secret) in [
            ("DB_PASSWORD=hunter2", "hunter2"),
            ("OPENAI_API_KEY=abc123xyz", "abc123xyz"),
            (r#"{"password":"hunter2"}"#, "hunter2"),
            (
                concat!("stripe sk_live", "_51AbCdEfGhIjKlMn"),
                concat!("sk_live", "_51AbCdEfGhIjKlMn"),
            ),
        ] {
            let (out, count) = redact_secrets(sample, &[]);
            assert!(count >= 1 && !out.contains(secret), "leaked in {out}");
        }
    }

    #[test]
    fn scope_validation_rejects_traversal_and_spaces() {
        assert!(validate_scope("arch/sqlite").is_ok());
        for bad in ["", "/", "/a", "a/", "..", "a/../b", "a/./b", "a\\b", "a b"] {
            assert!(validate_scope(bad).is_err(), "expected err for {bad:?}");
        }
    }
}
