//! State-file authentication (STATE-AUTH-01): an HMAC hash chain
//! over the JSONL state files that carry evidence — the swarm
//! ledger and the extract registry behind FACT admission.
//!
//! Why: format checks alone let a same-uid writer who can edit the
//! files rewrite note history or mint extract evidence silently
//! (the residual recorded in ledger.rs since ADV-20261220 A11).
//! Now every appended record carries `prev` (the previous record's
//! MAC, or a genesis/legacy anchor for the first chained record)
//! and `mac = HMAC-SHA256(key, prev_bytes || canonical_record)`.
//! Loading verifies the whole chain: an edited, deleted, reordered,
//! truncated, or unchained forged record fails closed.
//!
//! Honest boundary: the key file lives beside the state (0600),
//! so a writer with full same-uid file access can read the key and
//! recompute a chain. The chain therefore stops silent edits by
//! anything that writes the state files without also deliberately
//! forging the chain with the key, and `ledger anchor` lets an
//! operator pin the head MAC outside the machine — after pinning,
//! even a key-holder recompute is detectable. Moving the key
//! behind the supervisor uid remains the stronger deployment step.

use ring::hmac::{self, Key, HMAC_SHA256};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub const STATE_KEY_INVALID: &str = "STATE_KEY_INVALID";

/// The state key lives beside the state file it authenticates, so a
/// custom state path (tests, alternate NEXUS_HOME) carries its own.
pub fn state_key_path_for(state_file: &Path) -> PathBuf {
    match state_file.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join("state.key"),
        _ => PathBuf::from("state.key"),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// Load the state key if present. Absent is `Ok(None)` (a purely
/// legacy file stays readable); a present-but-unusable key —
/// symlink, loose permissions, bad format — is an error, never a
/// silent downgrade to unverified.
pub fn load_state_key(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let md = match std::fs::symlink_metadata(path) {
        Ok(md) => md,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(STATE_KEY_INVALID.to_string()),
    };
    if md.file_type().is_symlink() || !md.is_file() || md.permissions().mode() & 0o077 != 0 {
        return Err(STATE_KEY_INVALID.to_string());
    }
    let raw = std::fs::read_to_string(path).map_err(|_| STATE_KEY_INVALID.to_string())?;
    let bytes = unhex(raw.trim()).ok_or_else(|| STATE_KEY_INVALID.to_string())?;
    if bytes.len() != 32 {
        return Err(STATE_KEY_INVALID.to_string());
    }
    Ok(Some(bytes))
}

/// Load the state key, creating it (0600, create-new) on first
/// append. A race with another creator resolves to loading theirs.
pub fn load_or_create_state_key(path: &Path) -> Result<Vec<u8>, String> {
    use ring::rand::SecureRandom;
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(key) = load_state_key(path)? {
        return Ok(key);
    }
    let mut key = [0u8; 32];
    ring::rand::SystemRandom::new()
        .fill(&mut key)
        .map_err(|_| STATE_KEY_INVALID.to_string())?;
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        Ok(mut file) => {
            file.write_all(hex(&key).as_bytes())
                .map_err(|_| STATE_KEY_INVALID.to_string())?;
            file.sync_all().map_err(|_| STATE_KEY_INVALID.to_string())?;
            Ok(key.to_vec())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            load_state_key(path)?.ok_or_else(|| STATE_KEY_INVALID.to_string())
        }
        Err(_) => Err(STATE_KEY_INVALID.to_string()),
    }
}

fn hmac_hex(key: &[u8], msg: &[u8]) -> String {
    let k = Key::new(HMAC_SHA256, key);
    hex(hmac::sign(&k, msg).as_ref())
}

/// `prev` for the first chained record of a fresh file.
pub fn genesis_prev(key: &[u8], kind: &str) -> String {
    hmac_hex(key, format!("nexus-state-genesis-v1:{kind}").as_bytes())
}

/// `prev` for the first chained record appended to a pre-chain
/// (legacy) file: binds the exact legacy prefix bytes into the
/// chain, so editing a legacy line after migration breaks it.
pub fn legacy_anchor_prev(key: &[u8], kind: &str, legacy_raw_lines: &[String]) -> String {
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    for line in legacy_raw_lines {
        ctx.update(line.as_bytes());
        ctx.update(b"\n");
    }
    let digest = hex(ctx.finish().as_ref());
    hmac_hex(
        key,
        format!("nexus-state-legacy-anchor-v1:{kind}:{digest}").as_bytes(),
    )
}

/// MAC over the previous MAC's raw bytes and the record's canonical
/// bytes (the record serialized with its own `mac` absent).
pub fn compute_mac(key: &[u8], prev_hex: &str, canonical: &[u8]) -> String {
    let prev = unhex(prev_hex).unwrap_or_default();
    let mut msg = Vec::with_capacity(prev.len() + canonical.len());
    msg.extend_from_slice(&prev);
    msg.extend_from_slice(canonical);
    hmac_hex(key, &msg)
}

pub fn verify_mac(key: &[u8], prev_hex: &str, canonical: &[u8], mac_hex: &str) -> bool {
    let Some(prev) = unhex(prev_hex) else {
        return false;
    };
    let Some(mac) = unhex(mac_hex) else {
        return false;
    };
    let mut msg = Vec::with_capacity(prev.len() + canonical.len());
    msg.extend_from_slice(&prev);
    msg.extend_from_slice(canonical);
    let k = Key::new(HMAC_SHA256, key);
    hmac::verify(&k, &msg, &mac).is_ok()
}

/// MAC over a whole state document (SCHED-AUTH-01): the schedule
/// store is rewritten atomically, not appended, so it carries one
/// domain-separated MAC over its canonical content instead of a
/// chain. Same key, same honest boundary as the chain.
pub fn document_mac(key: &[u8], kind: &str, canonical: &[u8]) -> String {
    let mut msg = format!("nexus-state-document-v1:{kind}:").into_bytes();
    msg.extend_from_slice(canonical);
    hmac_hex(key, &msg)
}

pub fn verify_document_mac(key: &[u8], kind: &str, canonical: &[u8], mac_hex: &str) -> bool {
    let Some(mac) = unhex(mac_hex) else {
        return false;
    };
    let mut msg = format!("nexus-state-document-v1:{kind}:").into_bytes();
    msg.extend_from_slice(canonical);
    let k = Key::new(HMAC_SHA256, key);
    hmac::verify(&k, &msg, &mac).is_ok()
}

/// One record's chain-relevant view, built by the owning module.
pub struct ChainEntry<'a> {
    pub prev: Option<&'a str>,
    pub mac: Option<&'a str>,
    /// Canonical bytes: the record serialized with `mac` absent.
    pub canonical: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChainHead {
    pub last_mac: Option<String>,
    pub legacy_count: usize,
    pub chained_count: usize,
}

/// Verify a whole file's chain. `raw_lines` are the non-empty raw
/// lines aligned with `entries`. Legacy (unchained) records are
/// allowed only as a prefix; once chaining starts every record
/// must chain, and a chained record with no key fails.
pub fn verify_chain(
    key: Option<&[u8]>,
    kind: &str,
    raw_lines: &[String],
    entries: &[ChainEntry<'_>],
) -> Result<ChainHead, ()> {
    let mut expected_prev: Option<String> = None;
    let mut head = ChainHead {
        last_mac: None,
        legacy_count: 0,
        chained_count: 0,
    };
    for entry in entries {
        match (entry.prev, entry.mac) {
            (None, None) => {
                if head.chained_count > 0 {
                    return Err(());
                }
                head.legacy_count += 1;
            }
            (Some(prev), Some(mac)) => {
                let key = key.ok_or(())?;
                if expected_prev.is_none() {
                    expected_prev = Some(if head.legacy_count == 0 {
                        genesis_prev(key, kind)
                    } else {
                        legacy_anchor_prev(key, kind, &raw_lines[..head.legacy_count])
                    });
                }
                if prev != expected_prev.as_deref().unwrap_or_default() {
                    return Err(());
                }
                if !verify_mac(key, prev, &entry.canonical, mac) {
                    return Err(());
                }
                expected_prev = Some(mac.to_string());
                head.last_mac = Some(mac.to_string());
                head.chained_count += 1;
            }
            _ => return Err(()),
        }
    }
    Ok(head)
}

/// The `prev` the next appended record must carry.
pub fn next_prev(key: &[u8], kind: &str, raw_lines: &[String], head: &ChainHead) -> String {
    match &head.last_mac {
        Some(mac) => mac.clone(),
        None if head.legacy_count == 0 => genesis_prev(key, kind),
        None => legacy_anchor_prev(key, kind, &raw_lines[..head.legacy_count]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_roundtrip_and_perms_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.key");
        assert_eq!(load_state_key(&path).unwrap(), None);
        let key = load_or_create_state_key(&path).unwrap();
        assert_eq!(key.len(), 32);
        assert_eq!(load_state_key(&path).unwrap(), Some(key.clone()));
        // Second create loads the same key instead of overwriting.
        assert_eq!(load_or_create_state_key(&path).unwrap(), key);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            load_state_key(&path).unwrap_err(),
            STATE_KEY_INVALID.to_string()
        );
    }

    #[test]
    fn mac_binds_prev_and_content() {
        let key = [7u8; 32];
        let prev = genesis_prev(&key, "ledger");
        let mac = compute_mac(&key, &prev, b"record-a");
        assert!(verify_mac(&key, &prev, b"record-a", &mac));
        assert!(!verify_mac(&key, &prev, b"record-b", &mac));
        let other_prev = genesis_prev(&key, "extracts");
        assert!(!verify_mac(&key, &other_prev, b"record-a", &mac));
        assert!(!verify_mac(&[8u8; 32], &prev, b"record-a", &mac));
    }
}
