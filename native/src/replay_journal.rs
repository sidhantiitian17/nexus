//! REPLAY-IDEMP-01: durable idempotency claims for replay.
//!
//! A replay that carries `idempotencyKey` is claimed on disk
//! BEFORE any step executes: one file per key (named by the
//! key's SHA-256, so the key itself is never stored), created
//! with `create_new` so two processes racing the same key get
//! exactly one winner. The claim binds the key to a fingerprint
//! of the materialized steps + stopOnFailure. A second replay
//! with the same key never re-executes: same fingerprint is
//! `REPLAY_DUPLICATE` (with the prior outcome, or
//! `started_or_unknown` when the first run crashed mid-replay —
//! blind re-execution after an unknown outcome is exactly what
//! must not happen), a different fingerprint is
//! `REPLAY_IDEMPOTENCY_CONFLICT`. Completion rewrites the claim
//! atomically; if that write fails the `started` record still
//! blocks duplicates, so safety never depends on it.
//!
//! Honest boundary: claims never expire in v1 (a reused key is
//! refused forever; callers mint a fresh key per logical job),
//! and a same-uid writer who deletes a claim file can defeat
//! it — same boundary as the state-auth key beside the state.

use serde_json::{json, Value};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub enum Claim {
    Fresh(ClaimHandle),
    Duplicate { prior_outcome: String },
    Conflict,
    Corrupt,
    Unavailable,
}

pub struct ClaimHandle {
    path: PathBuf,
    fingerprint: String,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256_hex(data: &[u8]) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, data).as_ref())
}

/// Canonical JSON: object keys sorted recursively, so the same
/// logical spec fingerprints identically regardless of key order
/// in the request. Numbers/strings keep serde_json's spelling.
fn canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String((*k).clone()).to_string());
                out.push(':');
                canonical(&map[*k], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical(item, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

pub fn fingerprint(materialized_steps: &[Value], stop_on_failure: bool) -> String {
    let mut canon = String::from("nexus-replay-idempotency-v1:");
    canonical(
        &json!({"steps": materialized_steps, "stopOnFailure": stop_on_failure}),
        &mut canon,
    );
    sha256_hex(canon.as_bytes())
}

/// `None` = absent (legacy behaviour, no claim). Present but not
/// a 1..=128 char whitespace/control-free string is `Err`.
pub fn validate_key(raw: Option<&Value>) -> Result<Option<String>, ()> {
    let Some(raw) = raw else { return Ok(None) };
    let Some(key) = raw.as_str() else {
        return Err(());
    };
    if key.is_empty()
        || key.chars().count() > 128
        || key.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(());
    }
    Ok(Some(key.to_string()))
}

fn sync_dir(dir: &Path) {
    if let Ok(f) = std::fs::File::open(dir) {
        let _ = f.sync_all();
    }
}

fn write_record(path: &Path, fingerprint: &str, state: &str, outcome: Option<&str>) -> bool {
    let record = json!({
        "v": 1,
        "fingerprint": fingerprint,
        "state": state,
        "outcome": outcome,
    });
    let mut file = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        Ok(f) => f,
        Err(_) => return false,
    };
    file.write_all(record.to_string().as_bytes()).is_ok() && file.sync_all().is_ok()
}

pub fn claim(dir: &Path, key: &str, fingerprint: &str) -> Claim {
    if std::fs::create_dir_all(dir).is_err() {
        return Claim::Unavailable;
    }
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    let path = dir.join(format!("{}.json", sha256_hex(key.as_bytes())));
    if write_record(&path, fingerprint, "started", None) {
        sync_dir(dir);
        return Claim::Fresh(ClaimHandle {
            path,
            fingerprint: fingerprint.to_string(),
        });
    }
    // Lost the create_new race (or the key was claimed before):
    // the existing record decides, never a blind re-run.
    let Ok(md) = std::fs::symlink_metadata(&path) else {
        return Claim::Unavailable;
    };
    if md.file_type().is_symlink() || !md.is_file() {
        return Claim::Corrupt;
    }
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Claim::Corrupt;
    };
    let Ok(record) = serde_json::from_str::<Value>(&raw) else {
        return Claim::Corrupt;
    };
    let Some(stored_fp) = record.get("fingerprint").and_then(Value::as_str) else {
        return Claim::Corrupt;
    };
    if stored_fp != fingerprint {
        return Claim::Conflict;
    }
    let prior_outcome = match (
        record.get("state").and_then(Value::as_str),
        record.get("outcome").and_then(Value::as_str),
    ) {
        (Some("completed"), Some(outcome)) => outcome.to_string(),
        (Some("started"), _) => "started_or_unknown".to_string(),
        _ => return Claim::Corrupt,
    };
    Claim::Duplicate { prior_outcome }
}

impl ClaimHandle {
    /// Record the final outcome atomically (tmp + rename). A
    /// failure leaves the `started` record, which still blocks
    /// duplicates as `started_or_unknown` — fail-closed either way.
    pub fn complete(&self, outcome: &str) {
        let Some(dir) = self.path.parent() else {
            return;
        };
        let tmp = dir.join(format!(
            ".tmp-{}-{}",
            std::process::id(),
            sha256_hex(self.path.to_string_lossy().as_bytes())
        ));
        let _ = std::fs::remove_file(&tmp);
        if write_record(&tmp, &self.fingerprint, "completed", Some(outcome))
            && std::fs::rename(&tmp, &self.path).is_ok()
        {
            sync_dir(dir);
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}
