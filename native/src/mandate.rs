//! Action mandates for the owned integration path.
//!
//! MANDATE-01 (Claude 2026-12-19 AP2 research, Dot's receipt
//! bar): AP2's Checkout Mandate binds approval to an exact
//! merchant offer via a SHA-256 `checkout_hash` in a signed JWT.
//! This module generalises the shape beyond checkout: a mandate
//! binds one approval to one exact action body (hash), one
//! resource revision, one audience and one expiry, signed with
//! HMAC-SHA256. Committing consumes the mandate atomically with
//! the effect; a retry after a lost response returns the same
//! receipt instead of re-running the effect (Dot: "consumed
//! approval akela kaafi nahi" -- exactly one effect, same receipt
//! on retry).
//!
//! MANDATE-02 (Dot 2026-12-19): the in-memory store cannot prove
//! crash semantics -- a crash between effect and receipt store
//! loses the receipt, and restart loses everything. The owned
//! path therefore commits in a real DB transaction
//! (`MandateDb`, SQLite): mandate consumption, the effect row
//! and the resource mutation commit or roll back together, so a
//! crash before commit leaves no effect and no receipt, and a
//! crash after commit leaves exactly one effect whose receipt a
//! retry returns -- only to the original authorized caller.
//! Caller binding is enforced in both stores: the signed
//! audience must match the presenting caller, checked before
//! hash/revision so a wrong caller gets no validity oracle.
//!
//! Limits, stated plainly:
//! - A DB transaction gives exactly-one only for effects that
//!   live in the same DB. An external effect (sending email,
//!   calling a third-party API) cannot join the transaction; the
//!   owned path must write a transactional outbox row in the
//!   same commit and deliver it with an idempotency key the
//!   receiver honours. Without that, crash-after-external-effect
//!   can still duplicate. OUTBOX-01 builds that outbox in
//!   `outbox.rs` on top of `commit_with_tx_hook`.
//! - The signed mandate is a bearer token: caller binding checks
//!   the caller identity the server authenticated, it does not
//!   prove possession of a caller key. AP2's SD-JWT key-binding
//!   (proof of possession) is the stronger form and is not
//!   implemented here; the server must authenticate the caller
//!   by other means and pass that identity in.
//! - On the browser-only path there is no server to sign or
//!   consume atomically, so this module cannot be the authority
//!   there -- Nexus-side dispatch recording with an explicit
//!   UNKNOWN outcome is the honest analogue, and is not built
//!   here. Not yet wired into dispatch.

use ring::hmac::{self, Key, HMAC_SHA256};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq)]
pub struct ActionMandate {
    /// Single-use nonce identifying this approval.
    pub id: String,
    /// SHA-256 hex of the canonical action body being approved.
    pub action_hash: String,
    /// Resource revision the approval was issued against.
    pub revision: u64,
    pub expires_unix: u64,
    /// Who may commit this mandate (key-binding audience).
    pub audience: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SignedMandate {
    pub mandate: ActionMandate,
    pub signature_hex: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Receipt {
    pub mandate_id: String,
    pub effect_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MandateError {
    BadSignature,
    UnknownMandate,
    CallerMismatch,
    HashMismatch,
    RevisionMismatch,
    Expired,
    /// DB layer failure (I/O, corruption). Fail-closed: no
    /// effect is claimed when this is returned.
    StoreUnavailable,
}

impl MandateError {
    pub fn code(&self) -> &'static str {
        match self {
            MandateError::BadSignature => "BAD_SIGNATURE",
            MandateError::UnknownMandate => "UNKNOWN_MANDATE",
            MandateError::CallerMismatch => "CALLER_MISMATCH",
            MandateError::HashMismatch => "HASH_MISMATCH",
            MandateError::RevisionMismatch => "REVISION_MISMATCH",
            MandateError::Expired => "EXPIRED",
            MandateError::StoreUnavailable => "STORE_UNAVAILABLE",
        }
    }
}

/// SHA-256 hex of the canonical action body. serde_json's default
/// Map is a BTreeMap, so key order in the source object does not
/// affect the hash.
pub fn action_hash(action: &Value) -> String {
    let canonical = serde_json::to_string(action).unwrap_or_default();
    ring::digest::digest(&ring::digest::SHA256, canonical.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

fn canonical_mandate(m: &ActionMandate) -> String {
    format!(
        "v1|{}|{}|{}|{}|{}",
        m.id, m.action_hash, m.revision, m.expires_unix, m.audience
    )
}

fn sign_with(key: &Key, m: &ActionMandate) -> String {
    hmac::sign(key, canonical_mandate(m).as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Sign a mandate with raw key bytes (PAY-01: the payment
/// bridge signs at human-approval time and verifies at dispatch
/// time; consumption tracking lives in the pay journal, not in
/// the stores above, because the effect is a browser dispatch,
/// not a DB-resident mutation).
pub fn sign_mandate(key_bytes: &[u8], mandate: &ActionMandate) -> SignedMandate {
    let key = Key::new(HMAC_SHA256, key_bytes);
    SignedMandate {
        mandate: mandate.clone(),
        signature_hex: sign_with(&key, mandate),
    }
}

/// Verify a mandate signature with raw key bytes.
pub fn verify_mandate_signature(
    key_bytes: &[u8],
    signed: &SignedMandate,
) -> Result<(), MandateError> {
    let key = Key::new(HMAC_SHA256, key_bytes);
    verify_signature(&key, signed)
}

fn verify_signature(key: &Key, signed: &SignedMandate) -> Result<(), MandateError> {
    let presented_sig = hex_decode(&signed.signature_hex).ok_or(MandateError::BadSignature)?;
    hmac::verify(
        key,
        canonical_mandate(&signed.mandate).as_bytes(),
        &presented_sig,
    )
    .map_err(|_| MandateError::BadSignature)
}

// ---------------------------------------------------------------------------
// In-memory store (MANDATE-01 prototype, caller binding added in
// MANDATE-02). Kept for the latency floor comparison; the DB store
// below is the owned-path authority.
// ---------------------------------------------------------------------------

struct Record {
    mandate: ActionMandate,
    receipt: Option<Receipt>,
}

pub struct MandateStore {
    key: Key,
    inner: Mutex<HashMap<String, Record>>,
}

impl MandateStore {
    pub fn new(key_bytes: &[u8]) -> Self {
        MandateStore {
            key: Key::new(HMAC_SHA256, key_bytes),
            inner: Mutex::new(HashMap::new()),
        }
    }

    /// Register and sign a mandate (the owned-path server is the
    /// issuer; the registered copy is the commit authority).
    pub fn issue(&self, mandate: ActionMandate) -> SignedMandate {
        let signature_hex = sign_with(&self.key, &mandate);
        let signed = SignedMandate {
            mandate: mandate.clone(),
            signature_hex,
        };
        self.inner.lock().unwrap().insert(
            mandate.id.clone(),
            Record {
                mandate,
                receipt: None,
            },
        );
        signed
    }

    /// Commit one effect against a mandate.
    ///
    /// Check order: signature, known mandate, caller (must equal
    /// the signed audience), body hash, revision, then idempotent
    /// receipt replay, then expiry, then the effect exactly once.
    /// Expiry gates new commits, not receipt retrieval: an effect
    /// that already happened stays receipted -- for the original
    /// authorized caller only.
    pub fn commit<F: FnOnce() -> String>(
        &self,
        signed: &SignedMandate,
        caller: &str,
        presented_hash: &str,
        presented_revision: u64,
        now_unix: u64,
        effect: F,
    ) -> Result<Receipt, MandateError> {
        verify_signature(&self.key, signed)?;
        let mut inner = self.inner.lock().unwrap();
        let record = inner
            .get_mut(&signed.mandate.id)
            .ok_or(MandateError::UnknownMandate)?;
        if caller != record.mandate.audience {
            return Err(MandateError::CallerMismatch);
        }
        if presented_hash != record.mandate.action_hash {
            return Err(MandateError::HashMismatch);
        }
        if presented_revision != record.mandate.revision {
            return Err(MandateError::RevisionMismatch);
        }
        if let Some(receipt) = &record.receipt {
            return Ok(receipt.clone());
        }
        if now_unix > record.mandate.expires_unix {
            return Err(MandateError::Expired);
        }
        let receipt = Receipt {
            mandate_id: record.mandate.id.clone(),
            effect_id: effect(),
        };
        record.receipt = Some(receipt.clone());
        Ok(receipt)
    }
}

// ---------------------------------------------------------------------------
// DB store (MANDATE-02): SQLite, one transaction per commit.
// ---------------------------------------------------------------------------

/// Fault-injection points for the crash proof. `BeforeCommit`
/// fires after the effect rows are written inside the transaction
/// but before COMMIT; `AfterCommit` fires after COMMIT but before
/// the receipt is returned to the caller. The proof binary parks
/// at the point so the parent can SIGKILL the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrashPoint {
    None,
    BeforeCommit,
    AfterCommit,
}

/// (action_hash, revision, expires_unix, audience, receipt_effect_id, committed_by)
type MandateRow = (String, i64, i64, String, Option<String>, Option<String>);

pub struct MandateDb {
    key: Key,
    conn: Mutex<rusqlite::Connection>,
}

impl MandateDb {
    /// Open (creating if needed) the mandate DB at `path`.
    /// WAL + synchronous=FULL: a committed transaction survives
    /// process death; an uncommitted one rolls back on recovery.
    pub fn open(path: &Path, key_bytes: &[u8]) -> Result<Self, MandateError> {
        Self::open_with_synchronous(path, key_bytes, "FULL")
    }

    /// `synchronous` is "FULL" (committed transactions survive
    /// power loss) or "NORMAL" (with WAL, transactions survive
    /// process death; power loss may drop the last committed
    /// transaction -- effect and receipt together, so exactly-one
    /// still holds, but a receipt the client already saw can be
    /// lost). Anything else fails closed.
    pub fn open_with_synchronous(
        path: &Path,
        key_bytes: &[u8],
        synchronous: &str,
    ) -> Result<Self, MandateError> {
        if synchronous != "FULL" && synchronous != "NORMAL" {
            return Err(MandateError::StoreUnavailable);
        }
        let conn = rusqlite::Connection::open(path).map_err(|_| MandateError::StoreUnavailable)?;
        conn.execute_batch(&format!(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous={synchronous};"
        ))
        .map_err(|_| MandateError::StoreUnavailable)?;
        conn.execute_batch(
            "PRAGMA busy_timeout=5000;
             CREATE TABLE IF NOT EXISTS mandates (
                 id TEXT PRIMARY KEY,
                 action_hash TEXT NOT NULL,
                 revision INTEGER NOT NULL,
                 expires_unix INTEGER NOT NULL,
                 audience TEXT NOT NULL,
                 receipt_effect_id TEXT,
                 committed_by TEXT
             );
             CREATE TABLE IF NOT EXISTS effects (
                 effect_id TEXT PRIMARY KEY,
                 mandate_id TEXT NOT NULL UNIQUE,
                 caller TEXT NOT NULL,
                 payload TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS resource (
                 id TEXT PRIMARY KEY,
                 revision INTEGER NOT NULL,
                 value TEXT NOT NULL
             );
             INSERT OR IGNORE INTO resource (id, revision, value) VALUES ('r-1', 0, 'initial');",
        )
        .map_err(|_| MandateError::StoreUnavailable)?;
        Ok(MandateDb {
            key: Key::new(HMAC_SHA256, key_bytes),
            conn: Mutex::new(conn),
        })
    }

    pub fn issue(&self, mandate: ActionMandate) -> Result<SignedMandate, MandateError> {
        let signature_hex = sign_with(&self.key, &mandate);
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO mandates (id, action_hash, revision, expires_unix, audience)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                mandate.id,
                mandate.action_hash,
                mandate.revision as i64,
                mandate.expires_unix as i64,
                mandate.audience
            ],
        )
        .map_err(|_| MandateError::StoreUnavailable)?;
        Ok(SignedMandate {
            mandate,
            signature_hex,
        })
    }

    /// Commit one DB-resident effect against a mandate, in a
    /// single transaction: mandate consumption (receipt), the
    /// effect row and the resource mutation (value set, revision
    /// bump) commit or roll back together.
    ///
    /// The mandate revision is checked against the live resource
    /// revision inside the transaction, not just against the
    /// presented value: if the resource moved since approval,
    /// the commit is rejected.
    pub fn commit(
        &self,
        signed: &SignedMandate,
        caller: &str,
        presented_hash: &str,
        presented_revision: u64,
        now_unix: u64,
        effect_payload: &str,
    ) -> Result<Receipt, MandateError> {
        self.commit_with_crash(
            signed,
            caller,
            presented_hash,
            presented_revision,
            now_unix,
            effect_payload,
            CrashPoint::None,
            &mut |_| {},
        )
    }

    /// Commit with an extra write inside the same transaction
    /// (OUTBOX-01: the transactional outbox row). The hook runs
    /// after the effect/receipt writes and before COMMIT; a hook
    /// error rolls the whole commit back. On receipt replay the
    /// hook does not run (the original commit already ran it).
    #[allow(clippy::too_many_arguments)]
    pub fn commit_with_tx_hook(
        &self,
        signed: &SignedMandate,
        caller: &str,
        presented_hash: &str,
        presented_revision: u64,
        now_unix: u64,
        effect_payload: &str,
        hook: &mut dyn FnMut(&rusqlite::Transaction, &Receipt) -> Result<(), MandateError>,
    ) -> Result<Receipt, MandateError> {
        self.commit_inner(
            signed,
            caller,
            presented_hash,
            presented_revision,
            now_unix,
            effect_payload,
            CrashPoint::None,
            &mut |_| {},
            hook,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn commit_with_crash(
        &self,
        signed: &SignedMandate,
        caller: &str,
        presented_hash: &str,
        presented_revision: u64,
        now_unix: u64,
        effect_payload: &str,
        crash: CrashPoint,
        on_crash_point: &mut dyn FnMut(CrashPoint),
    ) -> Result<Receipt, MandateError> {
        self.commit_inner(
            signed,
            caller,
            presented_hash,
            presented_revision,
            now_unix,
            effect_payload,
            crash,
            on_crash_point,
            &mut |_, _| Ok(()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_inner(
        &self,
        signed: &SignedMandate,
        caller: &str,
        presented_hash: &str,
        presented_revision: u64,
        now_unix: u64,
        effect_payload: &str,
        crash: CrashPoint,
        on_crash_point: &mut dyn FnMut(CrashPoint),
        hook: &mut dyn FnMut(&rusqlite::Transaction, &Receipt) -> Result<(), MandateError>,
    ) -> Result<Receipt, MandateError> {
        verify_signature(&self.key, signed)?;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| MandateError::StoreUnavailable)?;

        let row: Option<MandateRow> = tx
            .query_row(
                "SELECT action_hash, revision, expires_unix, audience, receipt_effect_id, committed_by
                 FROM mandates WHERE id = ?1",
                rusqlite::params![signed.mandate.id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                _ => Err(MandateError::StoreUnavailable),
            })?;
        let (action_hash, revision, expires_unix, audience, receipt_effect_id, committed_by) =
            row.ok_or(MandateError::UnknownMandate)?;

        // Caller binding first: a wrong caller learns nothing
        // about hash/revision validity and never sees a receipt.
        if caller != audience {
            return Err(MandateError::CallerMismatch);
        }
        if presented_hash != action_hash {
            return Err(MandateError::HashMismatch);
        }
        if presented_revision != revision as u64 {
            return Err(MandateError::RevisionMismatch);
        }
        if let Some(effect_id) = receipt_effect_id {
            // Receipt replay: original authorized caller only.
            if committed_by.as_deref() != Some(caller) {
                return Err(MandateError::CallerMismatch);
            }
            return Ok(Receipt {
                mandate_id: signed.mandate.id.clone(),
                effect_id,
            });
        }
        if now_unix > expires_unix as u64 {
            return Err(MandateError::Expired);
        }
        // Live resource revision: the resource must not have
        // moved since the approval was issued.
        let resource_revision: i64 = tx
            .query_row("SELECT revision FROM resource WHERE id = 'r-1'", [], |r| {
                r.get(0)
            })
            .map_err(|_| MandateError::StoreUnavailable)?;
        if resource_revision != revision {
            return Err(MandateError::RevisionMismatch);
        }

        let effect_id = format!("effect-{}", signed.mandate.id);
        tx.execute(
            "INSERT INTO effects (effect_id, mandate_id, caller, payload) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![effect_id, signed.mandate.id, caller, effect_payload],
        )
        .map_err(|_| MandateError::StoreUnavailable)?;
        tx.execute(
            "UPDATE resource SET value = ?1, revision = revision + 1 WHERE id = 'r-1'",
            rusqlite::params![effect_payload],
        )
        .map_err(|_| MandateError::StoreUnavailable)?;
        tx.execute(
            "UPDATE mandates SET receipt_effect_id = ?1, committed_by = ?2 WHERE id = ?3",
            rusqlite::params![effect_id, caller, signed.mandate.id],
        )
        .map_err(|_| MandateError::StoreUnavailable)?;

        let receipt = Receipt {
            mandate_id: signed.mandate.id.clone(),
            effect_id: effect_id.clone(),
        };
        hook(&tx, &receipt)?;

        if crash == CrashPoint::BeforeCommit {
            on_crash_point(CrashPoint::BeforeCommit);
        }
        tx.commit().map_err(|_| MandateError::StoreUnavailable)?;
        if crash == CrashPoint::AfterCommit {
            on_crash_point(CrashPoint::AfterCommit);
        }
        Ok(receipt)
    }

    pub fn effect_count(&self) -> Result<i64, MandateError> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT COUNT(*) FROM effects", [], |r| r.get(0))
            .map_err(|_| MandateError::StoreUnavailable)
    }

    pub fn resource_state(&self) -> Result<(i64, String), MandateError> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT revision, value FROM resource WHERE id = 'r-1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|_| MandateError::StoreUnavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};
    use std::time::Instant;

    const NOW: u64 = 1_800_000_000;
    const CALLER: &str = "nexus-owned";

    fn store_with_mandate() -> (MandateStore, SignedMandate) {
        let store = MandateStore::new(b"test-key-0123456789abcdef");
        let hash = action_hash(&json!({"op": "delete", "id": 42}));
        let signed = store.issue(ActionMandate {
            id: "m-1".into(),
            action_hash: hash,
            revision: 7,
            expires_unix: NOW + 300,
            audience: CALLER.into(),
        });
        (store, signed)
    }

    #[test]
    fn action_hash_is_key_order_invariant() {
        let a = action_hash(&json!({"op": "send", "to": "x", "n": 1}));
        let b = action_hash(&json!({"n": 1, "to": "x", "op": "send"}));
        assert_eq!(a, b);
        let c = action_hash(&json!({"op": "send", "to": "y", "n": 1}));
        assert_ne!(a, c);
    }

    #[test]
    fn parallel_commits_produce_exactly_one_effect() {
        // Claude's RED spec: one approval, 50 parallel commits ->
        // exactly 1 effect. Dot's bar: every caller gets the same
        // receipt.
        let (store, signed) = store_with_mandate();
        let store = Arc::new(store);
        let effects = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(50));
        let mut handles = Vec::new();
        for _ in 0..50 {
            let store = Arc::clone(&store);
            let signed = signed.clone();
            let effects = Arc::clone(&effects);
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                store.commit(
                    &signed,
                    CALLER,
                    &signed.mandate.action_hash,
                    signed.mandate.revision,
                    NOW,
                    || {
                        effects.fetch_add(1, Ordering::SeqCst);
                        "effect-1".to_string()
                    },
                )
            }));
        }
        let receipts: Vec<Receipt> = handles
            .into_iter()
            .map(|h| h.join().unwrap().unwrap())
            .collect();
        assert_eq!(effects.load(Ordering::SeqCst), 1);
        assert!(receipts.iter().all(|r| r.effect_id == "effect-1"));
        assert!(receipts.iter().all(|r| r.mandate_id == "m-1"));
    }

    #[test]
    fn retry_after_lost_response_returns_same_receipt() {
        let (store, signed) = store_with_mandate();
        let effects = AtomicUsize::new(0);
        let first = store
            .commit(
                &signed,
                CALLER,
                &signed.mandate.action_hash,
                signed.mandate.revision,
                NOW,
                || {
                    effects.fetch_add(1, Ordering::SeqCst);
                    "effect-1".to_string()
                },
            )
            .unwrap();
        // Response lost; client retries after expiry has passed.
        let retry = store
            .commit(
                &signed,
                CALLER,
                &signed.mandate.action_hash,
                signed.mandate.revision,
                NOW + 10_000,
                || {
                    effects.fetch_add(1, Ordering::SeqCst);
                    "effect-2".to_string()
                },
            )
            .unwrap();
        assert_eq!(first, retry);
        assert_eq!(effects.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn wrong_caller_cannot_commit_or_replay_receipt() {
        // Dot 2026-12-19: receipt only for the original authorized caller.
        let (store, signed) = store_with_mandate();
        let err = store
            .commit(
                &signed,
                "someone-else",
                &signed.mandate.action_hash,
                signed.mandate.revision,
                NOW,
                || "effect-1".to_string(),
            )
            .unwrap_err();
        assert_eq!(err.code(), "CALLER_MISMATCH");
        let receipt = store
            .commit(
                &signed,
                CALLER,
                &signed.mandate.action_hash,
                signed.mandate.revision,
                NOW,
                || "effect-1".to_string(),
            )
            .unwrap();
        let err = store
            .commit(
                &signed,
                "someone-else",
                &signed.mandate.action_hash,
                signed.mandate.revision,
                NOW,
                || "effect-2".to_string(),
            )
            .unwrap_err();
        assert_eq!(err.code(), "CALLER_MISMATCH");
        let replay = store
            .commit(
                &signed,
                CALLER,
                &signed.mandate.action_hash,
                signed.mandate.revision,
                NOW + 10_000,
                || "effect-2".to_string(),
            )
            .unwrap();
        assert_eq!(receipt, replay);
    }

    #[test]
    fn revision_bump_is_rejected() {
        let (store, signed) = store_with_mandate();
        let err = store
            .commit(
                &signed,
                CALLER,
                &signed.mandate.action_hash,
                signed.mandate.revision + 1,
                NOW,
                || "effect-1".to_string(),
            )
            .unwrap_err();
        assert_eq!(err.code(), "REVISION_MISMATCH");
    }

    #[test]
    fn expired_mandate_is_rejected() {
        let (store, signed) = store_with_mandate();
        let err = store
            .commit(
                &signed,
                CALLER,
                &signed.mandate.action_hash,
                signed.mandate.revision,
                NOW + 301,
                || "effect-1".to_string(),
            )
            .unwrap_err();
        assert_eq!(err.code(), "EXPIRED");
    }

    #[test]
    fn changed_body_digest_is_rejected() {
        let (store, signed) = store_with_mandate();
        let other = action_hash(&json!({"op": "delete", "id": 43}));
        let err = store
            .commit(
                &signed,
                CALLER,
                &other,
                signed.mandate.revision,
                NOW,
                || "effect-1".to_string(),
            )
            .unwrap_err();
        assert_eq!(err.code(), "HASH_MISMATCH");
    }

    #[test]
    fn tampered_mandate_fails_signature() {
        let (store, mut signed) = store_with_mandate();
        signed.mandate.revision = 99;
        let err = store
            .commit(
                &signed,
                CALLER,
                &signed.mandate.action_hash,
                signed.mandate.revision,
                NOW,
                || "effect-1".to_string(),
            )
            .unwrap_err();
        assert_eq!(err.code(), "BAD_SIGNATURE");
    }

    #[test]
    fn unknown_mandate_is_rejected() {
        let store = MandateStore::new(b"test-key-0123456789abcdef");
        let (_, signed) = store_with_mandate();
        let err = store
            .commit(
                &signed,
                CALLER,
                &signed.mandate.action_hash,
                signed.mandate.revision,
                NOW,
                || "effect-1".to_string(),
            )
            .unwrap_err();
        assert_eq!(err.code(), "UNKNOWN_MANDATE");
    }

    #[test]
    fn no_double_commit_across_1000_runs_and_verify_p50_under_2ms() {
        // Claude's kill criteria: one double commit in 1,000 runs,
        // or verify p50 above 2 ms, kills the design. In-memory
        // floor only -- the DB numbers are measured separately.
        let store = Arc::new(MandateStore::new(b"test-key-0123456789abcdef"));
        let mut durations_ms: Vec<f64> = Vec::with_capacity(1000);
        for i in 0..250u32 {
            let hash = action_hash(&json!({"op": "send", "n": i}));
            let signed = store.issue(ActionMandate {
                id: format!("m-{i}"),
                action_hash: hash,
                revision: 1,
                expires_unix: NOW + 300,
                audience: CALLER.into(),
            });
            let effects = Arc::new(AtomicUsize::new(0));
            let barrier = Arc::new(Barrier::new(4));
            let mut handles = Vec::new();
            for _ in 0..4 {
                let store = Arc::clone(&store);
                let signed = signed.clone();
                let effects = Arc::clone(&effects);
                let barrier = Arc::clone(&barrier);
                handles.push(std::thread::spawn(move || {
                    barrier.wait();
                    let t0 = Instant::now();
                    let r = store.commit(
                        &signed,
                        CALLER,
                        &signed.mandate.action_hash,
                        signed.mandate.revision,
                        NOW,
                        || {
                            effects.fetch_add(1, Ordering::SeqCst);
                            format!("effect-{i}")
                        },
                    );
                    (r, t0.elapsed().as_secs_f64() * 1000.0)
                }));
            }
            for h in handles {
                let (r, ms) = h.join().unwrap();
                assert!(r.is_ok());
                durations_ms.push(ms);
            }
            assert_eq!(
                effects.load(Ordering::SeqCst),
                1,
                "double commit at run {i}"
            );
        }
        assert_eq!(durations_ms.len(), 1000);
        durations_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let p50 = durations_ms[500];
        eprintln!("mandate commit p50: {p50:.4} ms over 1000 commits");
        assert!(p50 < 2.0, "verify p50 {p50} ms exceeds 2 ms kill bar");
    }

    fn db_with_mandate(
        dir: &tempfile::TempDir,
        id: &str,
        revision: u64,
    ) -> (MandateDb, SignedMandate) {
        let path = dir.path().join("mandate.db");
        let db = MandateDb::open(&path, b"test-key-0123456789abcdef").unwrap();
        let hash = action_hash(&json!({"op": "delete", "id": 42}));
        let signed = db
            .issue(ActionMandate {
                id: id.into(),
                action_hash: hash,
                revision,
                expires_unix: NOW + 300,
                audience: CALLER.into(),
            })
            .unwrap();
        (db, signed)
    }

    #[test]
    fn db_commit_survives_reopen_and_retry_returns_same_receipt() {
        // Dot 2026-12-19: owned test DB, restart, then retry.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mandate.db");
        let signed = {
            let (db, signed) = db_with_mandate(&dir, "m-db-1", 0);
            let receipt = db
                .commit(
                    &signed,
                    CALLER,
                    &signed.mandate.action_hash,
                    0,
                    NOW,
                    "deleted-42",
                )
                .unwrap();
            assert_eq!(receipt.effect_id, "effect-m-db-1");
            assert_eq!(db.resource_state().unwrap(), (1, "deleted-42".to_string()));
            signed
        };
        // Restart: new connection on the same DB file.
        let db = MandateDb::open(&path, b"test-key-0123456789abcdef").unwrap();
        let retry = db
            .commit(
                &signed,
                CALLER,
                &signed.mandate.action_hash,
                0,
                NOW + 10_000,
                "deleted-42-again",
            )
            .unwrap();
        assert_eq!(retry.effect_id, "effect-m-db-1");
        assert_eq!(db.effect_count().unwrap(), 1);
        assert_eq!(db.resource_state().unwrap(), (1, "deleted-42".to_string()));
        let err = db
            .commit(
                &signed,
                "someone-else",
                &signed.mandate.action_hash,
                0,
                NOW,
                "x",
            )
            .unwrap_err();
        assert_eq!(err.code(), "CALLER_MISMATCH");
        assert_eq!(db.effect_count().unwrap(), 1);
    }

    #[test]
    fn db_uncommitted_transaction_leaves_no_effect_or_receipt() {
        // Crash-before-commit semantics at the DB layer: writes
        // inside a transaction that never commits are invisible
        // after reopen. (The process-kill version is proven by
        // the mandate-db-proof harness.)
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mandate.db");
        let signed = {
            let (db, signed) = db_with_mandate(&dir, "m-db-2", 0);
            // Simulate crash before commit: run the writes, then
            // drop the transaction without committing by forcing
            // an error path after the inserts would be wrong --
            // instead verify via a raw uncommitted transaction.
            {
                let mut conn = db.conn.lock().unwrap();
                let tx = conn
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                    .unwrap();
                tx.execute(
                    "INSERT INTO effects (effect_id, mandate_id, caller, payload) VALUES ('effect-m-db-2', 'm-db-2', 'nexus-owned', 'x')",
                    [],
                )
                .unwrap();
                // tx dropped here without commit: rollback.
            }
            assert_eq!(db.effect_count().unwrap(), 0);
            signed
        };
        let db = MandateDb::open(&path, b"test-key-0123456789abcdef").unwrap();
        assert_eq!(db.effect_count().unwrap(), 0);
        assert_eq!(db.resource_state().unwrap(), (0, "initial".to_string()));
        // Retry after the crash commits exactly once.
        let receipt = db
            .commit(
                &signed,
                CALLER,
                &signed.mandate.action_hash,
                0,
                NOW,
                "deleted-42",
            )
            .unwrap();
        assert_eq!(receipt.effect_id, "effect-m-db-2");
        assert_eq!(db.effect_count().unwrap(), 1);
    }

    #[test]
    fn db_resource_revision_moved_is_rejected() {
        // Revision means live resource revision: a mandate issued
        // against revision 0 must not commit after another effect
        // moved the resource to revision 1.
        let dir = tempfile::tempdir().unwrap();
        let (db, first) = db_with_mandate(&dir, "m-db-3", 0);
        let hash = action_hash(&json!({"op": "delete", "id": 43}));
        let second = db
            .issue(ActionMandate {
                id: "m-db-4".into(),
                action_hash: hash,
                revision: 0,
                expires_unix: NOW + 300,
                audience: CALLER.into(),
            })
            .unwrap();
        db.commit(&first, CALLER, &first.mandate.action_hash, 0, NOW, "first")
            .unwrap();
        let err = db
            .commit(
                &second,
                CALLER,
                &second.mandate.action_hash,
                0,
                NOW,
                "second",
            )
            .unwrap_err();
        assert_eq!(err.code(), "REVISION_MISMATCH");
        assert_eq!(db.effect_count().unwrap(), 1);
    }

    #[test]
    fn db_parallel_commits_across_connections_one_effect() {
        // 20 concurrent committers, each with its own connection
        // (separate processes in production): exactly one effect,
        // identical receipts.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mandate.db");
        let signed = {
            let (db, signed) = db_with_mandate(&dir, "m-db-5", 0);
            drop(db);
            signed
        };
        let barrier = Arc::new(Barrier::new(20));
        let mut handles = Vec::new();
        for _ in 0..20 {
            let path = path.clone();
            let signed = signed.clone();
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                let db = MandateDb::open(&path, b"test-key-0123456789abcdef").unwrap();
                barrier.wait();
                db.commit(
                    &signed,
                    CALLER,
                    &signed.mandate.action_hash,
                    0,
                    NOW,
                    "deleted-42",
                )
            }));
        }
        let receipts: Vec<Receipt> = handles
            .into_iter()
            .map(|h| h.join().unwrap().unwrap())
            .collect();
        assert!(receipts.iter().all(|r| r.effect_id == "effect-m-db-5"));
        let db = MandateDb::open(&path, b"test-key-0123456789abcdef").unwrap();
        assert_eq!(db.effect_count().unwrap(), 1);
        assert_eq!(db.resource_state().unwrap().0, 1);
    }
}
