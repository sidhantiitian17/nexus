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
    let parsed = serde_json::from_str(&raw);
    wipe(&mut raw.into_bytes());
    let entry: SecretEntry = parsed.map_err(|_| "SECRET_STORE_CORRUPT".to_string())?;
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

/// SECRET-02: every provisioned value, for seeding the engine's
/// redaction registry at process start (and refreshing it when the
/// vault changes). The vault is already the durable store — values
/// rest here 0600 — so redaction persistence reuses it instead of
/// creating a second secret store or a fingerprint file. A
/// fingerprint-only registry could not reproduce the registry's
/// encoded-variant matching (base64/hex/URL/HTML/JSON projections
/// are derived from the raw value), and hashed substrings would
/// still be an offline guessing oracle for short secrets.
///
/// Fail-closed: a missing directory means nothing was ever
/// provisioned (empty, ok); anything else unreadable — symlinked
/// dir/file, a `*.json` that is not a valid entry, a corrupt
/// entry — is SECRET_STORE_CORRUPT, never a silently partial
/// registry. Callers must refuse content-bearing work on error
/// rather than run with redaction missing. Values returned here
/// must only enter the redaction registry: never log or reply
/// with them.
pub fn values_for_redaction(dir: &Path) -> Result<Vec<String>, String> {
    match std::fs::symlink_metadata(dir) {
        Ok(md) if md.file_type().is_symlink() || !md.is_dir() => {
            return Err("SECRET_STORE_CORRUPT".to_string())
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err("SECRET_STORE_CORRUPT".to_string()),
    }
    let rd = std::fs::read_dir(dir).map_err(|_| "SECRET_STORE_CORRUPT".to_string())?;
    let mut ids = Vec::new();
    for item in rd {
        let item = item.map_err(|_| "SECRET_STORE_CORRUPT".to_string())?;
        let name = item.file_name().to_string_lossy().to_string();
        if let Some(id) = name.strip_suffix(".json") {
            // Strict, unlike list_secrets: a *.json in the vault
            // that cannot be a provisioned entry means tampering
            // or corruption; guessing it holds no secret would
            // silently drop redaction.
            validate_secret_id(id).map_err(|_| "SECRET_STORE_CORRUPT".to_string())?;
            ids.push(id.to_string());
        }
    }
    ids.sort();
    let mut values = Vec::with_capacity(ids.len());
    for id in &ids {
        values.push(load_entry(dir, id)?.value);
    }
    Ok(values)
}

/// Cheap change fingerprint of the vault's entry files
/// (name, length, mtime), so the engine can refresh its redaction
/// registry only when provisioning/removal/tampering changed the
/// vault, instead of re-reading values on every op. Same
/// fail-closed contract as `values_for_redaction` for a
/// symlinked/non-directory vault path; a missing directory
/// fingerprints as empty.
pub fn vault_fingerprint(
    dir: &Path,
) -> Result<Vec<(String, u64, Option<std::time::SystemTime>)>, String> {
    match std::fs::symlink_metadata(dir) {
        Ok(md) if md.file_type().is_symlink() || !md.is_dir() => {
            return Err("SECRET_STORE_CORRUPT".to_string())
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err("SECRET_STORE_CORRUPT".to_string()),
    }
    let rd = std::fs::read_dir(dir).map_err(|_| "SECRET_STORE_CORRUPT".to_string())?;
    let mut out = Vec::new();
    for item in rd {
        let item = item.map_err(|_| "SECRET_STORE_CORRUPT".to_string())?;
        let name = item.file_name().to_string_lossy().to_string();
        if name.ends_with(".json") {
            let md = item
                .metadata()
                .map_err(|_| "SECRET_STORE_CORRUPT".to_string())?;
            out.push((name, md.len(), md.modified().ok()));
        }
    }
    out.sort();
    Ok(out)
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

/// Overwrites the bytes, then empties the buffer. Best effort: copies the
/// allocator, a library or swap made earlier are out of reach.
pub fn wipe(buf: &mut Vec<u8>) {
    for b in buf.iter_mut() {
        // Volatile, or the compiler may drop a write nobody reads.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    buf.clear();
}

// ------------------------------------------------- reading a typed value

const MAX_TYPED: usize = 64 * 1024;
const CANCELLED: &str = "SECRET_INPUT_CANCELLED";
const UNREADABLE: &str = "SECRET_INPUT_UNREADABLE";

/// Reads one secret from stdin, never argv. At a terminal the typing is
/// hidden; piped input is read whole and loses one trailing newline.
#[allow(dead_code)] // `nexus secret put` calls this
pub fn read_secret_value() -> Result<String, String> {
    use std::io::{IsTerminal, Read, Write};
    use std::os::fd::AsRawFd;
    let stdin = std::io::stdin();
    let mut value = if stdin.is_terminal() {
        let _ = std::io::stderr().write_all(
            "Secret yahan paste karo aur Enter dabao. Screen par kuch nahi dikhega, ye theek hai. Band karne ke liye Ctrl-C.\n"
                .as_bytes(),
        );
        read_hidden(stdin.as_raw_fd())?
    } else {
        let mut raw = Vec::new();
        if stdin.lock().read_to_end(&mut raw).is_err() {
            wipe(&mut raw);
            return Err(UNREADABLE.to_string());
        }
        if raw.last() == Some(&b'\n') {
            raw.pop();
            if raw.last() == Some(&b'\r') {
                raw.pop();
            }
        }
        raw
    };
    if value.is_empty() {
        return Err("SECRET_VALUE_EMPTY".to_string());
    }
    String::from_utf8(std::mem::take(&mut value)).map_err(|e| {
        wipe(&mut e.into_bytes());
        UNREADABLE.to_string()
    })
}

const SIGNALS: [libc::c_int; 4] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT];
static HIDE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// What the signal handler puts back. Written only under HIDE_LOCK, before
/// the handler is installed.
static mut SAVED: std::mem::MaybeUninit<libc::termios> = std::mem::MaybeUninit::uninit();
static SAVED_FD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

/// Puts the terminal back, then lets the signal end the process as usual.
/// Uses async-signal-safe calls only.
extern "C" fn restore_and_die(sig: libc::c_int) {
    let fd = SAVED_FD.load(std::sync::atomic::Ordering::SeqCst);
    unsafe {
        if fd >= 0 {
            libc::tcsetattr(fd, libc::TCSAFLUSH, (&raw const SAVED).cast());
        }
        libc::signal(sig, libc::SIG_DFL);
        libc::raise(sig);
    }
}

/// Echo is off for as long as this lives.
struct Hidden {
    fd: libc::c_int,
    before: libc::termios,
    actions: Vec<(libc::c_int, libc::sigaction)>,
    _one: std::sync::MutexGuard<'static, ()>,
}

impl Hidden {
    fn new(fd: libc::c_int) -> Result<Self, String> {
        let one = HIDE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            let mut before: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(fd, &mut before) != 0 {
                return Err(UNREADABLE.to_string());
            }
            (&raw mut SAVED).cast::<libc::termios>().write(before);
            SAVED_FD.store(fd, std::sync::atomic::Ordering::SeqCst);
            let mut hidden = Self {
                fd,
                before,
                actions: Vec::new(),
                _one: one,
            };
            let mut act: libc::sigaction = std::mem::zeroed();
            act.sa_sigaction = restore_and_die as extern "C" fn(libc::c_int) as libc::sighandler_t;
            for sig in SIGNALS {
                let mut old: libc::sigaction = std::mem::zeroed();
                if libc::sigaction(sig, &act, &mut old) == 0 {
                    hidden.actions.push((sig, old));
                }
            }
            let mut quiet = before;
            // Ctrl-C arrives as a byte we handle. Line mode is off too: it
            // cuts long pastes at 4096 bytes.
            quiet.c_lflag &=
                !(libc::ECHO | libc::ECHONL | libc::ICANON | libc::ISIG | libc::IEXTEN);
            quiet.c_cc[libc::VMIN] = 1;
            quiet.c_cc[libc::VTIME] = 0;
            let set = libc::tcsetattr(fd, libc::TCSAFLUSH, &quiet) == 0;
            let mut now: libc::termios = std::mem::zeroed();
            // tcsetattr succeeds if any part took, so look at the result.
            if !set
                || libc::tcgetattr(fd, &mut now) != 0
                || now.c_lflag & (libc::ECHO | libc::ICANON) != 0
            {
                return Err(UNREADABLE.to_string());
            }
            Ok(hidden)
        }
    }
}

impl Drop for Hidden {
    fn drop(&mut self) {
        unsafe {
            // Flush, so the rest of a long paste does not reach the shell.
            libc::tcsetattr(self.fd, libc::TCSAFLUSH, &self.before);
            SAVED_FD.store(-1, std::sync::atomic::Ordering::SeqCst);
            for (sig, old) in &self.actions {
                libc::sigaction(*sig, old, std::ptr::null_mut());
            }
        }
    }
}

fn read_hidden(fd: libc::c_int) -> Result<Vec<u8>, String> {
    let _hidden = Hidden::new(fd)?;
    // Sized once, so growing it never leaves a copy behind.
    let mut value = Vec::with_capacity(MAX_TYPED);
    let fail = |mut value: Vec<u8>, code: &str| {
        wipe(&mut value);
        Err(code.to_string())
    };
    loop {
        let mut b = 0u8;
        let n = unsafe { libc::read(fd, (&raw mut b).cast(), 1) };
        if n < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return fail(value, UNREADABLE);
        }
        match b {
            _ if n == 0 => return Ok(value),
            b'\r' | b'\n' => return Ok(value),
            0x03 => return fail(value, CANCELLED),
            0x04 if value.is_empty() => return fail(value, CANCELLED),
            0x04 => return Ok(value),
            0x08 | 0x7f => {
                value.pop();
            }
            0x15 => wipe(&mut value),
            // An arrow key or the like would silently spoil the value.
            0..=0x1f => return fail(value, UNREADABLE),
            _ if value.len() >= MAX_TYPED => return fail(value, UNREADABLE),
            _ => value.push(b),
        }
    }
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
    fn values_for_redaction_loads_all_and_absent_dir_is_empty() {
        let d = dir();
        assert!(values_for_redaction(&d.path().join("nope"))
            .unwrap()
            .is_empty());
        put_secret(
            d.path(),
            "bank-login",
            "bank.example.com",
            "",
            "value-one-123",
        )
        .unwrap();
        put_secret(
            d.path(),
            "mail-login",
            "mail.example.com",
            "",
            "value-two-456",
        )
        .unwrap();
        let mut values = values_for_redaction(d.path()).unwrap();
        values.sort();
        assert_eq!(values.len(), 2);
        assert!(values.iter().any(|v| v == "value-one-123"));
        assert!(values.iter().any(|v| v == "value-two-456"));
        // Fingerprint changes when the vault changes.
        let before = vault_fingerprint(d.path()).unwrap();
        remove_secret(d.path(), "mail-login").unwrap();
        assert_ne!(before, vault_fingerprint(d.path()).unwrap());
    }

    #[test]
    fn values_for_redaction_fails_closed_on_corrupt_or_stray_json() {
        let d = dir();
        put_secret(
            d.path(),
            "bank-login",
            "bank.example.com",
            "",
            "value-one-123",
        )
        .unwrap();
        std::fs::write(d.path().join("broken.json"), "{not json").unwrap();
        assert_eq!(
            values_for_redaction(d.path()).unwrap_err(),
            "SECRET_STORE_CORRUPT"
        );
        std::fs::remove_file(d.path().join("broken.json")).unwrap();
        // A *.json whose name could never be a provisioned id is
        // tampering/corruption, not something to silently skip.
        std::fs::write(d.path().join("Bad_Name.json"), "{}").unwrap();
        assert_eq!(
            values_for_redaction(d.path()).unwrap_err(),
            "SECRET_STORE_CORRUPT"
        );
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

    // ------------------------------------------------ typing at a terminal

    const TYPED: &str = "CANARY-typed-51e2";

    /// Not a test by itself: the program that runs inside the fake terminal.
    #[test]
    fn tty_child() {
        if std::env::var("NEXUS_TEST_TTY_CHILD").is_ok() {
            println!("GOT {:?} END", read_secret_value());
        }
    }

    struct Tty {
        master: std::fs::File,
        slave: std::fs::File,
        before: libc::termios,
        child: std::process::Child,
        screen: Vec<u8>,
    }

    fn settings(f: &std::fs::File) -> libc::termios {
        use std::os::fd::AsRawFd;
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            assert_eq!(libc::tcgetattr(f.as_raw_fd(), &mut t), 0);
            t
        }
    }

    impl Tty {
        /// Starts the child and waits until it asks for the secret.
        fn start() -> Self {
            use std::os::fd::{AsRawFd, FromRawFd};
            let (mut m, mut s) = (0, 0);
            let null = std::ptr::null_mut();
            let (master, slave) = unsafe {
                assert_eq!(libc::openpty(&mut m, &mut s, null, null as _, null as _), 0);
                (std::fs::File::from_raw_fd(m), std::fs::File::from_raw_fd(s))
            };
            unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
            let before = settings(&slave);
            assert_ne!(
                before.c_lflag & libc::ECHO,
                0,
                "the terminal starts with echo"
            );
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "secret::tests::tty_child", "--nocapture"])
                .env("NEXUS_TEST_TTY_CHILD", "1")
                .stdin(slave.try_clone().unwrap())
                .stderr(slave.try_clone().unwrap())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let mut tty = Self {
                master,
                slave,
                before,
                child,
                screen: Vec::new(),
            };
            let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !tty.look().contains("Ctrl-C")
                || settings(&tty.slave).c_lflag & (libc::ECHO | libc::ICANON) != 0
            {
                assert!(std::time::Instant::now() < end, "no hidden prompt");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            tty
        }
        fn look(&mut self) -> String {
            use std::io::Read;
            let _ = self.master.read_to_end(&mut self.screen);
            String::from_utf8_lossy(&self.screen).into_owned()
        }
        fn type_in(&mut self, keys: &[u8]) {
            use std::io::Write;
            self.master.write_all(keys).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        /// Child's stdout and exit status, after checking the terminal is
        /// exactly as before and showed nothing that was typed.
        fn finish(mut self) -> (String, std::process::ExitStatus) {
            use std::io::Read;
            let mut out = String::new();
            let mut pipe = self.child.stdout.take().unwrap();
            pipe.read_to_string(&mut out).unwrap();
            let status = self.child.wait().unwrap();
            let screen = self.look();
            assert!(
                !screen.contains("CANARY") && !screen.contains("51e2"),
                "{screen}"
            );
            let after = settings(&self.slave);
            assert_eq!(after.c_lflag, self.before.c_lflag);
            assert_eq!(after.c_iflag, self.before.c_iflag);
            assert_eq!(after.c_cc, self.before.c_cc);
            (out, status)
        }
    }

    #[test]
    fn typed_secret_is_read_but_not_shown() {
        let mut tty = Tty::start();
        // Backspace works, and the extra pasted line is thrown away.
        tty.type_in(format!("{TYPED}x\x7f\rrm -rf nothing\r").as_bytes());
        let (out, _) = tty.finish();
        assert!(out.contains(&format!("GOT Ok({TYPED:?}) END")), "{out}");
        // Longer than the 4096 bytes a terminal line can hold.
        let long = "x".repeat(6000);
        let mut tty = Tty::start();
        for part in long.as_bytes().chunks(1000) {
            tty.type_in(part);
        }
        tty.type_in(b"\r");
        assert!(tty.finish().0.contains(&format!("GOT Ok({long:?}) END")));
        let mut tty = Tty::start();
        tty.type_in(b"\r");
        assert!(tty.finish().0.contains("SECRET_VALUE_EMPTY"));
    }

    #[test]
    fn ctrl_c_restores_the_terminal() {
        let mut tty = Tty::start();
        tty.type_in(format!("{TYPED}\x03").as_bytes());
        let (out, _) = tty.finish();
        assert!(
            out.contains("SECRET_INPUT_CANCELLED") && !out.contains("CANARY"),
            "{out}"
        );
    }

    #[test]
    fn a_signal_from_outside_restores_the_terminal() {
        use std::os::unix::process::ExitStatusExt;
        for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            let mut tty = Tty::start();
            tty.type_in(TYPED.as_bytes());
            unsafe { libc::kill(tty.child.id() as i32, sig) };
            let (out, status) = tty.finish();
            assert_eq!(status.signal(), Some(sig));
            assert!(!out.contains("CANARY"));
        }
    }

    #[test]
    fn piped_secret_loses_one_newline_only() {
        use std::io::Write;
        for (sent, want) in [
            ("abc\n", "GOT Ok(\"abc\") END"),
            ("abc\r\n", "GOT Ok(\"abc\") END"),
            ("abc\n\n", "GOT Ok(\"abc\\n\") END"),
            ("abc", "GOT Ok(\"abc\") END"),
            ("\n", "GOT Err(\"SECRET_VALUE_EMPTY\") END"),
        ] {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "secret::tests::tty_child", "--nocapture"])
                .env("NEXUS_TEST_TTY_CHILD", "1")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(sent.as_bytes())
                .unwrap();
            let out = child.wait_with_output().unwrap();
            let out = String::from_utf8_lossy(&out.stdout).into_owned();
            assert!(out.contains(want), "{sent:?}: {out}");
        }
    }

    #[test]
    fn wipe_overwrites_and_empties() {
        let mut v = b"CANARY".to_vec();
        let at = v.as_ptr();
        wipe(&mut v);
        assert!(v.is_empty() && v.capacity() >= 6);
        // The buffer is still ours, so its old bytes may be looked at.
        assert_eq!(unsafe { std::slice::from_raw_parts(at, 6) }, [0; 6]);
    }
}
