//! SECRET-01: secret-blind credential provisioning.
//!
//! A human provisions a secret once, bound to an exact host. The
//! agent only ever names it by id (`secretRef`); the value is
//! resolved inside the engine at fill time and never appears in
//! replies, logs, audit records, or list output. Resolution is
//! fail-closed: unknown id, host mismatch, or a corrupt store all
//! refuse without revealing anything.
//!
//! Honest boundary: the value rests in a 0600 file under a 0700
//! directory, the same protection class as the browser profile's
//! own cookies. Encryption with a co-located key would be theatre,
//! so we do not pretend otherwise. Once filled, the page itself can
//! read its own field (that is how login forms work); the guarantee
//! is that the agent and every Nexus output channel stay blind.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecretMeta {
    pub id: String,
    pub host: String,
    /// Autocomplete token the secret is meant for (e.g.
    /// "current-password"). Advisory metadata for humans; the fill
    /// gate is the field's sensitivity, not this string.
    pub field: String,
    pub created_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SecretEntry {
    meta: SecretMeta,
    value: String,
}

pub fn secrets_dir() -> PathBuf {
    if let Ok(home) = std::env::var("NEXUS_HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join("secrets");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join(".nexus").join("secrets")
}

pub fn validate_secret_id(id: &str) -> Result<(), String> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !id.starts_with('-')
        && !id.ends_with('-');
    if ok {
        Ok(())
    } else {
        Err("SECRET_ID_INVALID".to_string())
    }
}

pub fn validate_secret_host(host: &str) -> Result<(), String> {
    let h = host.trim().to_ascii_lowercase();
    let ok = !h.is_empty()
        && h.len() <= 253
        && !h.contains('/')
        && !h.contains(':')
        && !h.contains('@')
        && !h.contains('*')
        && !h.chars().any(|c| c.is_whitespace());
    if ok {
        Ok(())
    } else {
        Err("SECRET_HOST_INVALID".to_string())
    }
}

fn entry_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.json"))
}

fn ensure_dir_private(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::symlink_metadata(dir) {
        Ok(md) if md.file_type().is_symlink() || !md.is_dir() => {
            return Err("SECRET_STORE_CORRUPT".to_string())
        }
        Ok(_) => {}
        Err(_) => std::fs::create_dir_all(dir).map_err(|_| "SECRET_STORE_CORRUPT".to_string())?,
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
        .map_err(|_| "SECRET_STORE_CORRUPT".to_string())
}

fn load_entry(dir: &Path, id: &str) -> Result<SecretEntry, String> {
    let path = entry_path(dir, id);
    match std::fs::symlink_metadata(&path) {
        Ok(md) => {
            if md.file_type().is_symlink() || !md.is_file() {
                return Err("SECRET_STORE_CORRUPT".to_string());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err("SECRET_NOT_FOUND".to_string())
        }
        Err(_) => return Err("SECRET_STORE_CORRUPT".to_string()),
    }
    let raw = std::fs::read_to_string(&path).map_err(|_| "SECRET_STORE_CORRUPT".to_string())?;
    let entry: SecretEntry =
        serde_json::from_str(&raw).map_err(|_| "SECRET_STORE_CORRUPT".to_string())?;
    if entry.meta.id != id || entry.value.is_empty() {
        return Err("SECRET_STORE_CORRUPT".to_string());
    }
    validate_secret_host(&entry.meta.host)?;
    Ok(entry)
}

/// Provision (or replace) a secret. The value arrives from the
/// human's stdin, never argv, and is written 0600.
pub fn put_secret(
    dir: &Path,
    id: &str,
    host: &str,
    field: &str,
    value: &str,
) -> Result<SecretMeta, String> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    validate_secret_id(id)?;
    validate_secret_host(host)?;
    if value.is_empty() {
        return Err("SECRET_VALUE_EMPTY".to_string());
    }
    ensure_dir_private(dir)?;
    let meta = SecretMeta {
        id: id.to_string(),
        host: host.trim().to_ascii_lowercase(),
        field: if field.trim().is_empty() {
            "current-password".to_string()
        } else {
            field.trim().to_ascii_lowercase()
        },
        created_unix: crate::bundle::now_unix(),
    };
    let entry = SecretEntry {
        meta: meta.clone(),
        value: value.to_string(),
    };
    let path = entry_path(dir, id);
    if let Ok(md) = std::fs::symlink_metadata(&path) {
        if md.file_type().is_symlink() {
            return Err("SECRET_STORE_CORRUPT".to_string());
        }
    }
    let tmp = dir.join(format!(".{id}.tmp"));
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&tmp)
        .map_err(|_| "SECRET_STORE_CORRUPT".to_string())?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))
        .map_err(|_| "SECRET_STORE_CORRUPT".to_string())?;
    let body = serde_json::to_string(&entry).map_err(|_| "SECRET_STORE_CORRUPT".to_string())?;
    file.write_all(body.as_bytes())
        .map_err(|_| "SECRET_STORE_CORRUPT".to_string())?;
    file.sync_all()
        .map_err(|_| "SECRET_STORE_CORRUPT".to_string())?;
    drop(file);
    std::fs::rename(&tmp, &path).map_err(|_| "SECRET_STORE_CORRUPT".to_string())?;
    Ok(meta)
}

/// Resolve a secret for a fill on `current_host`. Exact host match
/// only — a secret bound to one host can never fill on another,
/// including subdomains.
pub fn get_for_fill(dir: &Path, id: &str, current_host: &str) -> Result<String, String> {
    validate_secret_id(id)?;
    let entry = load_entry(dir, id)?;
    if entry.meta.host != current_host.trim().to_ascii_lowercase() {
        return Err("SECRET_HOST_MISMATCH".to_string());
    }
    Ok(entry.value)
}

/// Metadata only. Values are never listed.
pub fn list_secrets(dir: &Path) -> Result<Vec<SecretMeta>, String> {
    let mut out = Vec::new();
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(_) => return Err("SECRET_STORE_CORRUPT".to_string()),
    };
    for item in rd {
        let item = item.map_err(|_| "SECRET_STORE_CORRUPT".to_string())?;
        let name = item.file_name().to_string_lossy().to_string();
        if let Some(id) = name.strip_suffix(".json") {
            if validate_secret_id(id).is_ok() {
                out.push(load_entry(dir, id)?.meta);
            }
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

pub fn remove_secret(dir: &Path, id: &str) -> Result<(), String> {
    validate_secret_id(id)?;
    let path = entry_path(dir, id);
    match std::fs::symlink_metadata(&path) {
        Ok(md) if md.file_type().is_symlink() => return Err("SECRET_STORE_CORRUPT".to_string()),
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err("SECRET_NOT_FOUND".to_string())
        }
        Err(_) => return Err("SECRET_STORE_CORRUPT".to_string()),
    }
    std::fs::remove_file(&path).map_err(|_| "SECRET_STORE_CORRUPT".to_string())
}

/// Append an audit record. Id, host, outcome — never the value.
pub fn audit(dir: &Path, id: &str, host: &str, outcome: &str) {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    if ensure_dir_private(dir).is_err() {
        return;
    }
    let path = dir.join("audit.jsonl");
    if let Ok(md) = std::fs::symlink_metadata(&path) {
        if md.file_type().is_symlink() {
            return;
        }
    }
    let line = serde_json::json!({
        "ts": crate::bundle::now_unix(),
        "id": id,
        "host": host,
        "outcome": outcome,
    })
    .to_string();
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = f.set_permissions(std::fs::Permissions::from_mode(0o600));
        let _ = writeln!(f, "{line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn put_get_roundtrip_on_bound_host() {
        let d = dir();
        put_secret(
            d.path(),
            "bank-login",
            "bank.example.com",
            "",
            "hunter2-value",
        )
        .unwrap();
        let v = get_for_fill(d.path(), "bank-login", "bank.example.com").unwrap();
        assert_eq!(v, "hunter2-value");
    }

    #[test]
    fn host_mismatch_refused_including_subdomain() {
        let d = dir();
        put_secret(
            d.path(),
            "bank-login",
            "bank.example.com",
            "",
            "hunter2-value",
        )
        .unwrap();
        assert_eq!(
            get_for_fill(d.path(), "bank-login", "evil.example.com").unwrap_err(),
            "SECRET_HOST_MISMATCH"
        );
        assert_eq!(
            get_for_fill(d.path(), "bank-login", "sub.bank.example.com").unwrap_err(),
            "SECRET_HOST_MISMATCH"
        );
    }

    #[test]
    fn unknown_id_refused() {
        let d = dir();
        assert_eq!(
            get_for_fill(d.path(), "nope", "bank.example.com").unwrap_err(),
            "SECRET_NOT_FOUND"
        );
    }

    #[test]
    fn list_never_contains_value() {
        let d = dir();
        put_secret(
            d.path(),
            "bank-login",
            "bank.example.com",
            "",
            "hunter2-value",
        )
        .unwrap();
        let metas = list_secrets(d.path()).unwrap();
        assert_eq!(metas.len(), 1);
        let serialized = serde_json::to_string(&metas).unwrap();
        assert!(!serialized.contains("hunter2-value"));
    }

    #[test]
    fn audit_never_contains_value() {
        let d = dir();
        put_secret(
            d.path(),
            "bank-login",
            "bank.example.com",
            "",
            "hunter2-value",
        )
        .unwrap();
        audit(d.path(), "bank-login", "bank.example.com", "filled");
        let raw = std::fs::read_to_string(d.path().join("audit.jsonl")).unwrap();
        assert!(raw.contains("bank-login"));
        assert!(!raw.contains("hunter2-value"));
    }

    #[test]
    fn invalid_ids_and_hosts_rejected() {
        let d = dir();
        assert!(put_secret(d.path(), "../escape", "a.com", "", "x").is_err());
        assert!(put_secret(d.path(), "ok", "*.a.com", "", "x").is_err());
        assert!(put_secret(d.path(), "ok", "a.com/path", "", "x").is_err());
        assert!(put_secret(d.path(), "ok", "a.com", "", "").is_err());
    }

    #[test]
    fn store_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let d = dir();
        put_secret(
            d.path(),
            "bank-login",
            "bank.example.com",
            "",
            "hunter2-value",
        )
        .unwrap();
        let mode = std::fs::metadata(d.path().join("bank-login.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn remove_then_not_found() {
        let d = dir();
        put_secret(
            d.path(),
            "bank-login",
            "bank.example.com",
            "",
            "hunter2-value",
        )
        .unwrap();
        remove_secret(d.path(), "bank-login").unwrap();
        assert_eq!(
            get_for_fill(d.path(), "bank-login", "bank.example.com").unwrap_err(),
            "SECRET_NOT_FOUND"
        );
    }
}
