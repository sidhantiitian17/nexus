//! Transactional outbox for external effects (OUTBOX-01).
//!
//! Mandates (see `mandate.rs`) give exactly-one for effects that
//! live in the mandate DB. An external effect -- sending email,
//! calling a third-party API -- cannot join that transaction.
//! The decisive failure: the receiver applies the effect, then
//! the response is lost or the dispatcher crashes before
//! recording the outcome. A dispatcher that blind-retries
//! unrecorded rows applies the effect twice (proven RED in
//! `reports/baseline-logs/outbox01-red.log`).
//!
//! Design:
//! - Enqueue writes the outbox row (PENDING) inside the mandate
//!   commit transaction (`MandateDb::commit_with_tx_hook`), so
//!   the approval consumption and the intent to perform the
//!   external effect are durable together or not at all. The
//!   idempotency key is the mandate id; the fingerprint is
//!   SHA-256 over `mandate_id | SHA-256(payload)`.
//! - The dispatcher records DISPATCHED *before* the network
//!   send (write-ahead intent), sends, then records SENT with
//!   the receiver's receipt. DISPATCHED therefore means "the
//!   send may have happened; the outcome is unrecorded" --
//!   crash-before-network and crash-after-send are deliberately
//!   indistinguishable, and both are resolved the same way.
//! - On restart, a resolver settles DISPATCHED rows by receiver
//!   capability, and never blind-resends:
//!   - Idempotent receiver: retry with the same idempotency
//!     key; the receiver returns the original receipt and
//!     applies no second effect. Retries require an explicit
//!     dedupe contract (OUTBOX-03): a declared finite window
//!     covering the row's age, or an explicit durable
//!     assertion. Undeclared means no auto-retry.
//!   - Probe-capable receiver: fence the fingerprint first
//!     when the receiver supports it — `Applied` settles on
//!     the original receipt, `Fenced` proves no earlier
//!     attempt can still apply, so the token-carrying send is
//!     safe. Without fence support, probes give positive
//!     evidence only: found -> SENT; not found -> UNKNOWN,
//!     never a resend, because a visibility bound covers
//!     applied effects, not an old in-flight request applying
//!     later. A grace window (N probes over T ms) absorbs
//!     receiver visibility lag for positive-evidence probes.
//!   - Blind receiver (neither): UNKNOWN, no resend. The effect
//!     may or may not have happened; a human or a compensating
//!     action must decide. UNKNOWN is the honest terminal
//!     state, not a failure to retry harder; probe receivers
//!     can still reconcile it later if the effect lands.
//! - A send that provably never left (connect failure) reverts
//!   DISPATCHED -> PENDING: no ambiguity exists to resolve.
//!   Any failure after bytes may have flowed stays DISPATCHED.
//! - A probe transport error is inconclusive, not "not found":
//!   the row stays DISPATCHED for a later resolver pass.
//!
//! Limits, stated plainly:
//! - Probe resolution is only as authoritative as the
//!   receiver's lookup. If the lookup is not linearizable with
//!   effect application (e.g. it reads a lagging replica with
//!   unbounded lag), "not found" after any finite grace window
//!   can still be wrong, and UNKNOWN is the correct verdict for
//!   that uncertainty -- never a resend. Even a linearizable
//!   lookup with a bounded visibility lag cannot exclude an
//!   old in-flight attempt applying after the probe; only
//!   receiver dedupe or a fence (receiver-side monotonic
//!   invalidation of earlier attempts) closes that hole, which
//!   is why fence tokens are receiver-generated: a sender DB
//!   rollback cannot resurrect an old token, while any
//!   sender-side "wait long enough" rule loses its time
//!   evidence in the same rollback.
//! - A DB restore to a clean snapshot is locally undetectable
//!   (the boot counter rolls back too); synchronous=FULL does
//!   not change that. Fence/idempotent receivers survive it
//!   through receiver-side checks; probe-only and blind
//!   receivers survive it only via the operator restore
//!   procedure (`mark_all_pending_uncertain`).
//! - SMTP Message-ID is not a probe: there is no authoritative
//!   "did you apply this?" lookup for mail. A probe-capable
//!   receiver here models APIs with a real lookup-by-reference
//!   (e.g. payment APIs keyed by client reference), not email.
//! - Exactly-one *effect* is guaranteed only for idempotent
//!   receivers. Probe and blind receivers guarantee at-most-one
//!   effect plus an honest UNKNOWN when the outcome cannot be
//!   proven; they trade liveness for safety.

use crate::mandate::{MandateDb, MandateError, Receipt, SignedMandate};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn sha256_hex(data: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, data)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// SHA-256 hex of the effect payload.
pub fn effect_hash(payload: &str) -> String {
    sha256_hex(payload.as_bytes())
}

/// Fingerprint binding one mandate to one exact effect:
/// SHA-256 over `mandate_id | effect_hash`.
pub fn fingerprint(mandate_id: &str, payload: &str) -> String {
    sha256_hex(format!("{mandate_id}|{}", effect_hash(payload)).as_bytes())
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboxState {
    Pending,
    Dispatched,
    Sent,
    Unknown,
}

impl OutboxState {
    pub fn as_str(&self) -> &'static str {
        match self {
            OutboxState::Pending => "PENDING",
            OutboxState::Dispatched => "DISPATCHED",
            OutboxState::Sent => "SENT",
            OutboxState::Unknown => "UNKNOWN",
        }
    }

    fn from_str(s: &str) -> Option<Self> {
        match s {
            "PENDING" => Some(OutboxState::Pending),
            "DISPATCHED" => Some(OutboxState::Dispatched),
            "SENT" => Some(OutboxState::Sent),
            "UNKNOWN" => Some(OutboxState::Unknown),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct OutboxRow {
    pub mandate_id: String,
    pub idempotency_key: String,
    pub fingerprint: String,
    pub payload: String,
    pub state: OutboxState,
    pub receipt: Option<String>,
    pub attempts: i64,
    pub created_unix: i64,
    pub enqueued_boot: i64,
    /// True when this PENDING row survived an unclean shutdown
    /// (or an explicit restore marking): a previous incarnation
    /// may have dispatched it and lost the DISPATCHED marker to
    /// a power-loss rollback or DB restore. Uncertain rows are
    /// never blind-sent; they are settled by receiver checks.
    pub uncertain: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiverCapability {
    Idempotent,
    Probe,
    Blind,
}

/// Explicit receiver dedupe contract (OUTBOX-03). A missing
/// declaration is never read as durable dedupe: undeclared
/// means no auto-retry of a possibly-sent row. A receiver with
/// truly durable dedupe must say so (`Durable`); a finite
/// window must be declared with its length, and the contract
/// requires that window to exceed the receiver's maximum
/// in-flight lifetime, or a late old attempt could land after
/// the record was pruned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DedupeContract {
    Undeclared,
    Window(i64),
    Durable,
}

/// Result of fencing a fingerprint at the receiver: atomically
/// invalidate every earlier attempt, then report whether an
/// effect is already applied. `Fenced(token)` means no earlier
/// attempt can apply after this point, so a negative result is
/// stable and a send carrying `token` is the only attempt that
/// can still apply. The token is receiver-generated and
/// monotonic, so a sender-side DB rollback cannot resurrect an
/// old token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FenceOutcome {
    Applied(String),
    Fenced(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReceiverError {
    /// The request provably never reached the receiver
    /// (connection could not be established).
    NotSent,
    /// The request may have been applied but no usable reply
    /// arrived (dropped response, reset, timeout).
    LostResponse,
    /// The receiver does not support this operation.
    Unsupported,
    /// Other transport failure; treat as inconclusive.
    Transport(String),
}

pub trait Receiver {
    fn capability(&mut self) -> Result<ReceiverCapability, ReceiverError>;
    /// Idempotent receivers: the explicit dedupe contract.
    /// Undeclared (the default) never authorizes an auto-retry
    /// of a possibly-sent row.
    fn dedupe_contract(&mut self) -> DedupeContract {
        DedupeContract::Undeclared
    }
    /// Probe receivers: declared upper bound (ms) on lookup
    /// visibility lag — an applied effect is guaranteed
    /// probe-visible within this bound. The bound speaks only
    /// about applied effects; it says nothing about an old
    /// in-flight request applying later, so it never by itself
    /// authorizes resending a possibly-sent row (OUTBOX-03).
    /// It still sizes the grace window for positive-evidence
    /// probes. `None` = undeclared.
    fn probe_lag_bound_ms(&mut self) -> Option<u64> {
        None
    }
    /// Atomically fence a fingerprint: invalidate every earlier
    /// attempt and report whether an effect is already applied.
    /// Only a fence (or receiver dedupe) makes a negative
    /// result stable enough to send a possibly-sent row again.
    /// Default: unsupported.
    fn fence(&mut self, _fingerprint: &str) -> Result<FenceOutcome, ReceiverError> {
        Err(ReceiverError::Unsupported)
    }
    /// Send one effect; Ok(receipt) when the receiver confirms.
    fn send(
        &mut self,
        idempotency_key: &str,
        fingerprint: &str,
        payload: &str,
    ) -> Result<String, ReceiverError>;
    /// Send carrying a fence token: the receiver applies it
    /// only while `token` is still the current fence token for
    /// the fingerprint. Default: unsupported.
    fn send_fenced(
        &mut self,
        _idempotency_key: &str,
        _fingerprint: &str,
        _payload: &str,
        _token: &str,
    ) -> Result<String, ReceiverError> {
        Err(ReceiverError::Unsupported)
    }
    /// Look up an applied effect by fingerprint.
    fn probe(&mut self, fingerprint: &str) -> Result<Option<String>, ReceiverError>;
}

/// Probe grace window: how many probe attempts, spaced how far
/// apart, before "not found" is accepted as UNKNOWN.
#[derive(Debug, Clone, Copy)]
pub struct ProbeGrace {
    pub attempts: u32,
    pub interval: Duration,
}

impl ProbeGrace {
    /// Single immediate probe (no lag absorption).
    pub fn off() -> Self {
        ProbeGrace {
            attempts: 1,
            interval: Duration::ZERO,
        }
    }

    /// 11 probes over 200 ms.
    pub fn on() -> Self {
        ProbeGrace {
            attempts: 11,
            interval: Duration::from_millis(20),
        }
    }

    /// Total time span covered by the probe attempts.
    pub fn span_ms(&self) -> u64 {
        (self.attempts.max(1) as u64 - 1) * self.interval.as_millis() as u64
    }
}

/// Fault-injection points for the crash proof. The proof binary
/// parks at the point so the parent can SIGKILL the dispatcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchFault {
    None,
    /// Row selected, still PENDING, nothing sent.
    BeforeSend,
    /// DISPATCHED recorded, network send not yet attempted.
    AfterDispatchMark,
    /// Receiver confirmed; SENT not yet recorded.
    AfterSendBeforeMark,
    /// SENT recorded; dispatcher has not yet returned.
    AfterMark,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowOutcome {
    Sent(String),
    Unknown,
    /// Send outcome unrecorded; row remains DISPATCHED.
    Uncertain,
    /// Provably not sent; row reverted to PENDING.
    Deferred,
    /// Resolver could not settle the row; still DISPATCHED.
    StillDispatched,
}

enum ProbeVerdict {
    Found(String),
    NotFound,
    Inconclusive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowReport {
    pub mandate_id: String,
    pub outcome: RowOutcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboxError {
    StoreUnavailable,
    Mandate(MandateError),
}

impl From<MandateError> for OutboxError {
    fn from(e: MandateError) -> Self {
        OutboxError::Mandate(e)
    }
}

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS outbox (
    mandate_id TEXT PRIMARY KEY,
    idempotency_key TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    payload TEXT NOT NULL,
    state TEXT NOT NULL,
    receipt TEXT,
    attempts INTEGER NOT NULL DEFAULT 0,
    created_unix INTEGER NOT NULL,
    updated_unix INTEGER NOT NULL,
    enqueued_boot INTEGER NOT NULL DEFAULT 0,
    uncertain INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS outbox_meta (
    key TEXT PRIMARY KEY,
    value INTEGER NOT NULL
);";

pub struct OutboxDb {
    conn: Mutex<rusqlite::Connection>,
    boot_id: i64,
}

fn meta_get(conn: &rusqlite::Connection, key: &str) -> i64 {
    conn.query_row(
        "SELECT value FROM outbox_meta WHERE key = ?1",
        rusqlite::params![key],
        |r| r.get(0),
    )
    .unwrap_or(0)
}

fn meta_set(conn: &rusqlite::Connection, key: &str, value: i64) -> Result<(), OutboxError> {
    conn.execute(
        "INSERT INTO outbox_meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = ?2",
        rusqlite::params![key, value],
    )
    .map_err(|_| OutboxError::StoreUnavailable)?;
    Ok(())
}

impl OutboxDb {
    /// Open the outbox on the same SQLite file as the mandate
    /// DB (WAL + synchronous=FULL, matching `MandateDb`).
    ///
    /// Boot tracking: each open starts a new boot. If the
    /// previous boot did not close cleanly (`close_clean`),
    /// every PENDING row is marked uncertain — the previous
    /// incarnation may have sent it and lost the DISPATCHED
    /// marker to a crash, power-loss rollback or DB restore.
    /// A clean previous boot proves its PENDING rows unsent:
    /// sends happen only after a durable DISPATCHED mark, and
    /// a clean close means no send was in flight.
    pub fn open(path: &Path) -> Result<Self, OutboxError> {
        let conn = rusqlite::Connection::open(path).map_err(|_| OutboxError::StoreUnavailable)?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA busy_timeout=5000;",
        )
        .map_err(|_| OutboxError::StoreUnavailable)?;
        conn.execute_batch(SCHEMA)
            .map_err(|_| OutboxError::StoreUnavailable)?;
        // Migrate pre-OUTBOX-02 databases.
        let mut cols: Vec<String> = Vec::new();
        {
            let mut stmt = conn
                .prepare("PRAGMA table_info(outbox)")
                .map_err(|_| OutboxError::StoreUnavailable)?;
            let mapped = stmt
                .query_map([], |r| r.get::<_, String>(1))
                .map_err(|_| OutboxError::StoreUnavailable)?;
            for c in mapped {
                cols.push(c.map_err(|_| OutboxError::StoreUnavailable)?);
            }
        }
        for (col, ddl) in [
            (
                "enqueued_boot",
                "ALTER TABLE outbox ADD COLUMN enqueued_boot INTEGER NOT NULL DEFAULT 0",
            ),
            (
                "uncertain",
                "ALTER TABLE outbox ADD COLUMN uncertain INTEGER NOT NULL DEFAULT 0",
            ),
        ] {
            if !cols.iter().any(|c| c == col) {
                conn.execute_batch(ddl)
                    .map_err(|_| OutboxError::StoreUnavailable)?;
            }
        }
        let prev_boot = meta_get(&conn, "boot_counter");
        let clean_boot = meta_get(&conn, "clean_boot");
        let boot_id = prev_boot + 1;
        meta_set(&conn, "boot_counter", boot_id)?;
        if prev_boot > 0 && clean_boot != prev_boot {
            conn.execute(
                "UPDATE outbox SET uncertain = 1 WHERE state = 'PENDING'",
                [],
            )
            .map_err(|_| OutboxError::StoreUnavailable)?;
        }
        Ok(OutboxDb {
            conn: Mutex::new(conn),
            boot_id,
        })
    }

    /// Record a clean shutdown: the next open may trust that
    /// this boot left no send in flight.
    pub fn close_clean(&self) -> Result<(), OutboxError> {
        let conn = self.conn.lock().unwrap();
        meta_set(&conn, "clean_boot", self.boot_id)
    }

    /// Mark every PENDING row uncertain. Operator procedure
    /// after any DB restore/rollback: local state can no
    /// longer prove those rows unsent.
    pub fn mark_all_pending_uncertain(&self) -> Result<(), OutboxError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE outbox SET uncertain = 1 WHERE state = 'PENDING'",
            [],
        )
        .map_err(|_| OutboxError::StoreUnavailable)?;
        Ok(())
    }

    fn insert_row_tx(
        tx: &rusqlite::Transaction,
        mandate_id: &str,
        payload: &str,
        boot_id: i64,
    ) -> Result<(), MandateError> {
        let now = now_unix();
        tx.execute(
            "INSERT INTO outbox
             (mandate_id, idempotency_key, fingerprint, payload, state, receipt, attempts, created_unix, updated_unix, enqueued_boot, uncertain)
             VALUES (?1, ?1, ?2, ?3, 'PENDING', NULL, 0, ?4, ?4, ?5, 0)",
            rusqlite::params![mandate_id, fingerprint(mandate_id, payload), payload, now, boot_id],
        )
        .map_err(|_| MandateError::StoreUnavailable)?;
        Ok(())
    }

    /// Commit the mandate and enqueue its external effect
    /// atomically: the outbox row is written by the commit
    /// hook, inside the mandate transaction. If the mandate was
    /// already committed (receipt replay), the row from the
    /// original commit stands; a mandate committed earlier
    /// without the outbox gets its row inserted idempotently.
    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_with_mandate_commit(
        &self,
        mandate_db: &MandateDb,
        signed: &SignedMandate,
        caller: &str,
        presented_hash: &str,
        presented_revision: u64,
        now: u64,
        payload: &str,
    ) -> Result<(Receipt, OutboxRow), OutboxError> {
        let mut hook_ran = false;
        let receipt = mandate_db.commit_with_tx_hook(
            signed,
            caller,
            presented_hash,
            presented_revision,
            now,
            payload,
            &mut |tx, _receipt| {
                hook_ran = true;
                Self::insert_row_tx(tx, &signed.mandate.id, payload, self.boot_id)
            },
        )?;
        if !hook_ran {
            // Receipt replay: ensure the row exists (it does when
            // the original commit went through this enqueue).
            let conn = self.conn.lock().unwrap();
            let now_s = now_unix();
            conn.execute(
                "INSERT OR IGNORE INTO outbox
                 (mandate_id, idempotency_key, fingerprint, payload, state, receipt, attempts, created_unix, updated_unix, enqueued_boot, uncertain)
                 VALUES (?1, ?1, ?2, ?3, 'PENDING', NULL, 0, ?4, ?4, ?5, 0)",
                rusqlite::params![
                    signed.mandate.id,
                    fingerprint(&signed.mandate.id, payload),
                    payload,
                    now_s,
                    self.boot_id
                ],
            )
            .map_err(|_| OutboxError::StoreUnavailable)?;
        }
        let row = self
            .row(&signed.mandate.id)?
            .ok_or(OutboxError::StoreUnavailable)?;
        Ok((receipt, row))
    }

    pub fn row(&self, mandate_id: &str) -> Result<Option<OutboxRow>, OutboxError> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                "SELECT mandate_id, idempotency_key, fingerprint, payload, state, receipt, attempts, created_unix, enqueued_boot, uncertain
                 FROM outbox WHERE mandate_id = ?1",
                rusqlite::params![mandate_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, i64>(6)?,
                        r.get::<_, i64>(7)?,
                        r.get::<_, i64>(8)?,
                        r.get::<_, i64>(9)?,
                    ))
                },
            )
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                _ => Err(OutboxError::StoreUnavailable),
            })?;
        match row {
            Some((mid, key, fp, payload, state, receipt, attempts, created, boot, uncertain)) => {
                Ok(Some(OutboxRow {
                    mandate_id: mid,
                    idempotency_key: key,
                    fingerprint: fp,
                    payload,
                    state: OutboxState::from_str(&state).ok_or(OutboxError::StoreUnavailable)?,
                    receipt,
                    attempts,
                    created_unix: created,
                    enqueued_boot: boot,
                    uncertain: uncertain != 0,
                }))
            }
            None => Ok(None),
        }
    }

    fn rows_in_state(&self, state: OutboxState) -> Result<Vec<OutboxRow>, OutboxError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT mandate_id FROM outbox WHERE state = ?1 ORDER BY created_unix, mandate_id",
            )
            .map_err(|_| OutboxError::StoreUnavailable)?;
        let ids: Vec<String> = stmt
            .query_map(rusqlite::params![state.as_str()], |r| r.get(0))
            .map_err(|_| OutboxError::StoreUnavailable)?
            .collect::<Result<_, _>>()
            .map_err(|_| OutboxError::StoreUnavailable)?;
        drop(stmt);
        drop(conn);
        let mut rows = Vec::new();
        for id in ids {
            if let Some(row) = self.row(&id)? {
                rows.push(row);
            }
        }
        Ok(rows)
    }

    fn exec_transition(
        conn: &rusqlite::Connection,
        mandate_id: &str,
        from: OutboxState,
        to: OutboxState,
        receipt: Option<&str>,
        bump_attempts: bool,
    ) -> Result<bool, OutboxError> {
        let changed = conn
            .execute(
                "UPDATE outbox SET state = ?1, receipt = COALESCE(?2, receipt),
                 attempts = attempts + ?3, updated_unix = ?4
                 WHERE mandate_id = ?5 AND state = ?6",
                rusqlite::params![
                    to.as_str(),
                    receipt,
                    if bump_attempts { 1 } else { 0 },
                    now_unix(),
                    mandate_id,
                    from.as_str()
                ],
            )
            .map_err(|_| OutboxError::StoreUnavailable)?;
        Ok(changed == 1)
    }

    fn transition(
        &self,
        mandate_id: &str,
        from: OutboxState,
        to: OutboxState,
        receipt: Option<&str>,
        bump_attempts: bool,
    ) -> Result<bool, OutboxError> {
        let conn = self.conn.lock().unwrap();
        Self::exec_transition(&conn, mandate_id, from, to, receipt, bump_attempts)
    }

    /// Transition with synchronous=FULL regardless of the
    /// connection's ambient setting. Used for the DISPATCHED
    /// marker: the marker must be durable before any byte
    /// reaches the receiver, so a power loss after the send
    /// cannot roll the row back to PENDING. The WAL fsync of
    /// this commit also flushes every earlier WAL frame,
    /// including the mandate commit that enqueued the row —
    /// which is what makes a NORMAL mandate commit safe to
    /// dispatch from, without promoting NORMAL globally.
    fn transition_durable(
        &self,
        mandate_id: &str,
        from: OutboxState,
        to: OutboxState,
        receipt: Option<&str>,
        bump_attempts: bool,
    ) -> Result<bool, OutboxError> {
        let conn = self.conn.lock().unwrap();
        let prev: i64 = conn
            .query_row("PRAGMA synchronous", [], |r| r.get(0))
            .unwrap_or(2);
        conn.execute_batch("PRAGMA synchronous=FULL")
            .map_err(|_| OutboxError::StoreUnavailable)?;
        let result = Self::exec_transition(&conn, mandate_id, from, to, receipt, bump_attempts);
        conn.execute_batch(&format!("PRAGMA synchronous={prev}"))
            .map_err(|_| OutboxError::StoreUnavailable)?;
        result
    }

    /// True when an idempotent retry of a possibly-sent row is
    /// not provably safe: the dedupe contract is undeclared, or
    /// the row is older than the declared finite window (row
    /// creation precedes any send, so this age is a
    /// conservative upper bound on the receiver-side record
    /// age). Only an explicit `Durable` assertion or a row
    /// inside its declared window may auto-retry.
    fn dedupe_retry_unsafe<R: Receiver>(receiver: &mut R, row: &OutboxRow) -> bool {
        match receiver.dedupe_contract() {
            DedupeContract::Undeclared => true,
            DedupeContract::Window(window) => now_unix() - row.created_unix > window,
            DedupeContract::Durable => false,
        }
    }

    fn probe_with_grace<R: Receiver>(
        receiver: &mut R,
        fingerprint: &str,
        grace: ProbeGrace,
    ) -> ProbeVerdict {
        for attempt in 0..grace.attempts.max(1) {
            match receiver.probe(fingerprint) {
                Ok(Some(receipt)) => return ProbeVerdict::Found(receipt),
                Ok(None) => {
                    if attempt + 1 < grace.attempts.max(1) {
                        std::thread::sleep(grace.interval);
                    }
                }
                // Probe failure proves nothing.
                Err(_) => return ProbeVerdict::Inconclusive,
            }
        }
        ProbeVerdict::NotFound
    }

    /// Dispatch every PENDING row once. The DISPATCHED marker
    /// is committed durably (FULL) before the network send; a
    /// confirmed send records SENT; a lost response leaves
    /// DISPATCHED for the resolver; a provably-unsent failure
    /// reverts to PENDING.
    ///
    /// Uncertain rows (survived an unclean shutdown or a DB
    /// restore) may already have been sent by a lost
    /// incarnation, so they are settled by receiver checks,
    /// never blind-sent: blind -> UNKNOWN; idempotent -> same
    /// key only under an explicit dedupe contract covering the
    /// row's age; probe -> fence, or positive-evidence probe
    /// only (a negative never resends an uncertain row: an old
    /// in-flight attempt may still apply). Probe receivers are
    /// fenced/probed before every send, certain rows included,
    /// so an undetected rollback still settles on the original
    /// receipt instead of duplicating.
    pub fn dispatch_pending<R: Receiver>(
        &self,
        receiver: &mut R,
        grace: ProbeGrace,
        fault: DispatchFault,
        on_fault: &mut dyn FnMut(DispatchFault),
    ) -> Result<Vec<RowReport>, OutboxError> {
        let capability = receiver.capability().unwrap_or(ReceiverCapability::Blind);
        let mut reports = Vec::new();
        for row in self.rows_in_state(OutboxState::Pending)? {
            if fault == DispatchFault::BeforeSend {
                on_fault(DispatchFault::BeforeSend);
            }
            if row.uncertain {
                let blocked = match capability {
                    ReceiverCapability::Blind => true,
                    ReceiverCapability::Idempotent => Self::dedupe_retry_unsafe(receiver, &row),
                    ReceiverCapability::Probe => false,
                };
                if blocked {
                    self.transition(
                        &row.mandate_id,
                        OutboxState::Pending,
                        OutboxState::Unknown,
                        None,
                        false,
                    )?;
                    reports.push(RowReport {
                        mandate_id: row.mandate_id,
                        outcome: RowOutcome::Unknown,
                    });
                    continue;
                }
            }
            if !self.transition_durable(
                &row.mandate_id,
                OutboxState::Pending,
                OutboxState::Dispatched,
                None,
                true,
            )? {
                continue; // another dispatcher claimed it
            }
            // Probe receivers (OUTBOX-03): a negative probe alone
            // never authorizes sending a possibly-sent row — the
            // visibility bound covers applied effects, not an
            // old in-flight request applying later. Fence first:
            // `Applied` settles on the original receipt, `Fenced`
            // makes the negative stable so the token-carrying
            // send is the only attempt that can still apply.
            // Without fence support, probes supply positive
            // evidence only: found -> SENT; not found -> UNKNOWN
            // for uncertain rows (zero resends), while certain
            // rows proceed to their first send (probe-before-send
            // still catches an applied effect after an undetected
            // rollback; an in-flight old attempt in that case
            // remains the restore procedure's boundary).
            let mut fence_token: Option<String> = None;
            if capability == ReceiverCapability::Probe {
                match receiver.fence(&row.fingerprint) {
                    Ok(FenceOutcome::Applied(receipt)) => {
                        self.transition(
                            &row.mandate_id,
                            OutboxState::Dispatched,
                            OutboxState::Sent,
                            Some(&receipt),
                            false,
                        )?;
                        reports.push(RowReport {
                            mandate_id: row.mandate_id,
                            outcome: RowOutcome::Sent(receipt),
                        });
                        continue;
                    }
                    Ok(FenceOutcome::Fenced(token)) => {
                        fence_token = Some(token);
                    }
                    Err(ReceiverError::Unsupported) => {
                        match Self::probe_with_grace(receiver, &row.fingerprint, grace) {
                            ProbeVerdict::Found(receipt) => {
                                self.transition(
                                    &row.mandate_id,
                                    OutboxState::Dispatched,
                                    OutboxState::Sent,
                                    Some(&receipt),
                                    false,
                                )?;
                                reports.push(RowReport {
                                    mandate_id: row.mandate_id,
                                    outcome: RowOutcome::Sent(receipt),
                                });
                                continue;
                            }
                            ProbeVerdict::Inconclusive => {
                                reports.push(RowReport {
                                    mandate_id: row.mandate_id,
                                    outcome: RowOutcome::Uncertain,
                                });
                                continue;
                            }
                            ProbeVerdict::NotFound => {
                                if row.uncertain {
                                    self.transition(
                                        &row.mandate_id,
                                        OutboxState::Dispatched,
                                        OutboxState::Unknown,
                                        None,
                                        false,
                                    )?;
                                    reports.push(RowReport {
                                        mandate_id: row.mandate_id,
                                        outcome: RowOutcome::Unknown,
                                    });
                                    continue;
                                }
                            }
                        }
                    }
                    // A fence failure proves nothing; do not send.
                    Err(_) => {
                        reports.push(RowReport {
                            mandate_id: row.mandate_id,
                            outcome: RowOutcome::Uncertain,
                        });
                        continue;
                    }
                }
            }
            if fault == DispatchFault::AfterDispatchMark {
                on_fault(DispatchFault::AfterDispatchMark);
            }
            let send_result = match &fence_token {
                Some(token) => receiver.send_fenced(
                    &row.idempotency_key,
                    &row.fingerprint,
                    &row.payload,
                    token,
                ),
                None => receiver.send(&row.idempotency_key, &row.fingerprint, &row.payload),
            };
            let outcome = match send_result {
                Ok(receipt) => {
                    if fault == DispatchFault::AfterSendBeforeMark {
                        on_fault(DispatchFault::AfterSendBeforeMark);
                    }
                    self.transition(
                        &row.mandate_id,
                        OutboxState::Dispatched,
                        OutboxState::Sent,
                        Some(&receipt),
                        false,
                    )?;
                    if fault == DispatchFault::AfterMark {
                        on_fault(DispatchFault::AfterMark);
                    }
                    RowOutcome::Sent(receipt)
                }
                Err(ReceiverError::NotSent) => {
                    self.transition(
                        &row.mandate_id,
                        OutboxState::Dispatched,
                        OutboxState::Pending,
                        None,
                        false,
                    )?;
                    RowOutcome::Deferred
                }
                Err(_) => RowOutcome::Uncertain,
            };
            reports.push(RowReport {
                mandate_id: row.mandate_id,
                outcome,
            });
        }
        Ok(reports)
    }

    /// Settle every DISPATCHED row by receiver capability.
    /// Never blind-resends: idempotent receivers get a keyed
    /// retry, probe receivers get lookups, blind receivers get
    /// UNKNOWN.
    pub fn resolve_dispatched<R: Receiver>(
        &self,
        receiver: &mut R,
        grace: ProbeGrace,
    ) -> Result<Vec<RowReport>, OutboxError> {
        let capability = receiver.capability().unwrap_or(ReceiverCapability::Blind);
        let mut reports = Vec::new();
        for row in self.rows_in_state(OutboxState::Dispatched)? {
            let outcome = match capability {
                ReceiverCapability::Idempotent => {
                    if Self::dedupe_retry_unsafe(receiver, &row) {
                        // Undeclared contract, or the dedupe
                        // record may be gone: a keyed retry
                        // could re-apply.
                        self.transition(
                            &row.mandate_id,
                            OutboxState::Dispatched,
                            OutboxState::Unknown,
                            None,
                            false,
                        )?;
                        RowOutcome::Unknown
                    } else {
                        match receiver.send(&row.idempotency_key, &row.fingerprint, &row.payload) {
                            Ok(receipt) => {
                                self.transition(
                                    &row.mandate_id,
                                    OutboxState::Dispatched,
                                    OutboxState::Sent,
                                    Some(&receipt),
                                    true,
                                )?;
                                RowOutcome::Sent(receipt)
                            }
                            Err(_) => RowOutcome::StillDispatched,
                        }
                    }
                }
                ReceiverCapability::Probe => {
                    // Fence first (OUTBOX-03): `Applied` settles
                    // on the original receipt; `Fenced` proves no
                    // earlier attempt can still apply, so the
                    // token-carrying send is safe — this also
                    // recovers the crashed-before-send case that
                    // a probe-only resolver must leave UNKNOWN.
                    // Without fence support, probes give positive
                    // evidence only and a negative is UNKNOWN.
                    match receiver.fence(&row.fingerprint) {
                        Ok(FenceOutcome::Applied(receipt)) => {
                            self.transition(
                                &row.mandate_id,
                                OutboxState::Dispatched,
                                OutboxState::Sent,
                                Some(&receipt),
                                false,
                            )?;
                            RowOutcome::Sent(receipt)
                        }
                        Ok(FenceOutcome::Fenced(token)) => {
                            match receiver.send_fenced(
                                &row.idempotency_key,
                                &row.fingerprint,
                                &row.payload,
                                &token,
                            ) {
                                Ok(receipt) => {
                                    self.transition(
                                        &row.mandate_id,
                                        OutboxState::Dispatched,
                                        OutboxState::Sent,
                                        Some(&receipt),
                                        true,
                                    )?;
                                    RowOutcome::Sent(receipt)
                                }
                                Err(_) => RowOutcome::StillDispatched,
                            }
                        }
                        Err(ReceiverError::Unsupported) => {
                            match Self::probe_with_grace(receiver, &row.fingerprint, grace) {
                                ProbeVerdict::Found(receipt) => {
                                    self.transition(
                                        &row.mandate_id,
                                        OutboxState::Dispatched,
                                        OutboxState::Sent,
                                        Some(&receipt),
                                        false,
                                    )?;
                                    RowOutcome::Sent(receipt)
                                }
                                ProbeVerdict::NotFound => {
                                    self.transition(
                                        &row.mandate_id,
                                        OutboxState::Dispatched,
                                        OutboxState::Unknown,
                                        None,
                                        false,
                                    )?;
                                    RowOutcome::Unknown
                                }
                                // Probe failure proves nothing; do
                                // not declare UNKNOWN on it.
                                ProbeVerdict::Inconclusive => RowOutcome::StillDispatched,
                            }
                        }
                        Err(_) => RowOutcome::StillDispatched,
                    }
                }
                ReceiverCapability::Blind => {
                    self.transition(
                        &row.mandate_id,
                        OutboxState::Dispatched,
                        OutboxState::Unknown,
                        None,
                        false,
                    )?;
                    RowOutcome::Unknown
                }
            };
            reports.push(RowReport {
                mandate_id: row.mandate_id,
                outcome,
            });
        }
        Ok(reports)
    }

    /// Reconcile UNKNOWN rows against a probe receiver
    /// (OUTBOX-03): UNKNOWN means "may have applied", and an
    /// old in-flight attempt can apply after UNKNOWN was
    /// declared. A later positive probe settles the row SENT
    /// with the original receipt; a negative changes nothing.
    /// Reconciliation never sends and never fences — it is
    /// observation only, so it cannot create an effect or
    /// block a late one. Non-probe receivers have no
    /// authoritative lookup, so their UNKNOWN rows are left
    /// untouched.
    pub fn reconcile_unknown<R: Receiver>(
        &self,
        receiver: &mut R,
        grace: ProbeGrace,
    ) -> Result<Vec<RowReport>, OutboxError> {
        let mut reports = Vec::new();
        if receiver.capability().unwrap_or(ReceiverCapability::Blind) != ReceiverCapability::Probe {
            return Ok(reports);
        }
        for row in self.rows_in_state(OutboxState::Unknown)? {
            let outcome = match Self::probe_with_grace(receiver, &row.fingerprint, grace) {
                ProbeVerdict::Found(receipt) => {
                    self.transition(
                        &row.mandate_id,
                        OutboxState::Unknown,
                        OutboxState::Sent,
                        Some(&receipt),
                        false,
                    )?;
                    RowOutcome::Sent(receipt)
                }
                _ => RowOutcome::Unknown,
            };
            reports.push(RowReport {
                mandate_id: row.mandate_id,
                outcome,
            });
        }
        Ok(reports)
    }
}

// ---------------------------------------------------------------------------
// TCP receiver client (line protocol of outbox-receiver.rs).
// ---------------------------------------------------------------------------

pub struct TcpReceiver {
    addr: String,
    timeout: Duration,
    cap_cache: Option<(ReceiverCapability, DedupeContract, Option<u64>, bool)>,
}

impl TcpReceiver {
    pub fn new(addr: &str) -> Self {
        TcpReceiver {
            addr: addr.to_string(),
            timeout: Duration::from_secs(5),
            cap_cache: None,
        }
    }

    fn fetch_capability(
        &mut self,
    ) -> Result<(ReceiverCapability, DedupeContract, Option<u64>, bool), ReceiverError> {
        if let Some(cached) = self.cap_cache {
            return Ok(cached);
        }
        let reply = self.request("CAPABILITY")?;
        // `CAP idempotent <dedupe-window-secs>|durable`,
        // `CAP probe <lag-bound-ms> [fence]`, `CAP blind`.
        // A bare `CAP idempotent` declares nothing and stays
        // Undeclared (fail-closed); an unparsable window is
        // likewise Undeclared, never durable.
        let parts: Vec<&str> = reply.split_whitespace().collect();
        let parsed = match parts.as_slice() {
            ["CAP", "idempotent"] => (
                ReceiverCapability::Idempotent,
                DedupeContract::Undeclared,
                None,
                false,
            ),
            ["CAP", "idempotent", "durable"] => (
                ReceiverCapability::Idempotent,
                DedupeContract::Durable,
                None,
                false,
            ),
            ["CAP", "idempotent", window] => (
                ReceiverCapability::Idempotent,
                window
                    .parse::<i64>()
                    .map(DedupeContract::Window)
                    .unwrap_or(DedupeContract::Undeclared),
                None,
                false,
            ),
            ["CAP", "probe"] => (
                ReceiverCapability::Probe,
                DedupeContract::Undeclared,
                None,
                false,
            ),
            ["CAP", "probe", bound] => (
                ReceiverCapability::Probe,
                DedupeContract::Undeclared,
                bound.parse::<u64>().ok(),
                false,
            ),
            ["CAP", "probe", bound, "fence"] => (
                ReceiverCapability::Probe,
                DedupeContract::Undeclared,
                bound.parse::<u64>().ok(),
                true,
            ),
            ["CAP", "blind"] => (
                ReceiverCapability::Blind,
                DedupeContract::Undeclared,
                None,
                false,
            ),
            _ => return Err(ReceiverError::Transport(format!("bad CAP reply: {reply}"))),
        };
        self.cap_cache = Some(parsed);
        Ok(parsed)
    }

    fn request(&mut self, line: &str) -> Result<String, ReceiverError> {
        let mut stream = TcpStream::connect(&self.addr).map_err(|_| ReceiverError::NotSent)?;
        stream
            .set_read_timeout(Some(self.timeout))
            .map_err(|e| ReceiverError::Transport(e.to_string()))?;
        writeln!(stream, "{line}").map_err(|_| ReceiverError::LostResponse)?;
        stream.flush().map_err(|_| ReceiverError::LostResponse)?;
        let mut reader = BufReader::new(stream);
        let mut reply = String::new();
        match reader.read_line(&mut reply) {
            Ok(0) => Err(ReceiverError::LostResponse),
            Ok(_) => Ok(reply.trim().to_string()),
            Err(_) => Err(ReceiverError::LostResponse),
        }
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl Receiver for TcpReceiver {
    fn capability(&mut self) -> Result<ReceiverCapability, ReceiverError> {
        Ok(self.fetch_capability()?.0)
    }

    fn dedupe_contract(&mut self) -> DedupeContract {
        self.fetch_capability()
            .map(|c| c.1)
            .unwrap_or(DedupeContract::Undeclared)
    }

    fn probe_lag_bound_ms(&mut self) -> Option<u64> {
        self.fetch_capability().ok().and_then(|c| c.2)
    }

    fn fence(&mut self, fingerprint: &str) -> Result<FenceOutcome, ReceiverError> {
        if !self.fetch_capability()?.3 {
            return Err(ReceiverError::Unsupported);
        }
        let reply = self.request(&format!("FENCE {fingerprint}"))?;
        if let Some(receipt) = reply.strip_prefix("APPLIED ") {
            Ok(FenceOutcome::Applied(receipt.to_string()))
        } else if let Some(token) = reply.strip_prefix("FENCED ") {
            Ok(FenceOutcome::Fenced(token.to_string()))
        } else if reply == "UNSUPPORTED" {
            Err(ReceiverError::Unsupported)
        } else {
            Err(ReceiverError::Transport(format!(
                "bad FENCE reply: {reply}"
            )))
        }
    }

    fn send_fenced(
        &mut self,
        idempotency_key: &str,
        fingerprint: &str,
        payload: &str,
        token: &str,
    ) -> Result<String, ReceiverError> {
        let reply = self.request(&format!(
            "SEND {} {} {} {}",
            idempotency_key,
            fingerprint,
            hex_encode(payload.as_bytes()),
            token
        ))?;
        if reply == "REJECTED" {
            // Fenced out by a newer fence: this attempt provably
            // did not apply, but the row stays DISPATCHED for
            // the resolver to re-fence and settle.
            return Err(ReceiverError::Transport("send fenced out".into()));
        }
        reply
            .strip_prefix("RECEIPT ")
            .map(|r| r.to_string())
            .ok_or_else(|| ReceiverError::Transport(format!("bad SEND reply: {reply}")))
    }

    fn send(
        &mut self,
        idempotency_key: &str,
        fingerprint: &str,
        payload: &str,
    ) -> Result<String, ReceiverError> {
        let reply = self.request(&format!(
            "SEND {} {} {}",
            idempotency_key,
            fingerprint,
            hex_encode(payload.as_bytes())
        ))?;
        reply
            .strip_prefix("RECEIPT ")
            .map(|r| r.to_string())
            .ok_or_else(|| ReceiverError::Transport(format!("bad SEND reply: {reply}")))
    }

    fn probe(&mut self, fingerprint: &str) -> Result<Option<String>, ReceiverError> {
        let reply = self.request(&format!("PROBE {fingerprint}"))?;
        if let Some(receipt) = reply.strip_prefix("FOUND ") {
            Ok(Some(receipt.to_string()))
        } else if reply == "NOTFOUND" {
            Ok(None)
        } else if reply == "UNSUPPORTED" {
            Err(ReceiverError::Unsupported)
        } else {
            Err(ReceiverError::Transport(format!(
                "bad PROBE reply: {reply}"
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mandate::{action_hash, ActionMandate};
    use serde_json::json;

    const NOW: u64 = 1_800_000_000;
    const CALLER: &str = "nexus-owned";
    const KEY: &[u8] = b"test-key-0123456789abcdef";

    fn setup(dir: &tempfile::TempDir, mandate_id: &str, payload: &str) -> (MandateDb, OutboxDb) {
        let path = dir.path().join("nexus.db");
        let mandate_db = MandateDb::open(&path, KEY).unwrap();
        let outbox = OutboxDb::open(&path).unwrap();
        let signed = mandate_db
            .issue(ActionMandate {
                id: mandate_id.into(),
                action_hash: action_hash(&json!({"op": "external", "payload": payload})),
                revision: 0,
                expires_unix: NOW + 300,
                audience: CALLER.into(),
            })
            .unwrap();
        outbox
            .enqueue_with_mandate_commit(
                &mandate_db,
                &signed,
                CALLER,
                &signed.mandate.action_hash.clone(),
                0,
                NOW,
                payload,
            )
            .unwrap();
        (mandate_db, outbox)
    }

    #[derive(Clone, Copy, PartialEq)]
    enum ProbeScript {
        AlwaysFound,
        NeverFound,
        FoundAfter(u32),
        Error,
    }

    struct FakeReceiver {
        capability: ReceiverCapability,
        /// (idempotency_key, fingerprint, receipt) per applied effect.
        effects: Vec<(String, String, String)>,
        send_keys: Vec<String>,
        probe_calls: u32,
        probe_script: ProbeScript,
        drop_first_response: bool,
        not_sent: bool,
        dedupe_contract: DedupeContract,
        lag_bound_ms: Option<u64>,
        /// Simulate an expired receiver dedupe record: a keyed
        /// retry re-applies instead of returning the receipt.
        dedupe_expired: bool,
        /// Requests received but not yet applied (in flight at
        /// the receiver): invisible to probes until released.
        /// Models Dot's delayed old request (2026-12-19 02:40).
        /// Each carries the fence token it arrived with (0 =
        /// tokenless old attempt).
        inflight: Vec<(String, String, u64)>,
        /// Fence support: current fence token (0 = never fenced).
        fence_supported: bool,
        fence_token: u64,
        fenced_sends: Vec<String>,
    }

    impl FakeReceiver {
        fn new(capability: ReceiverCapability) -> Self {
            FakeReceiver {
                capability,
                effects: Vec::new(),
                send_keys: Vec::new(),
                probe_calls: 0,
                probe_script: ProbeScript::NeverFound,
                drop_first_response: false,
                not_sent: false,
                dedupe_contract: DedupeContract::Undeclared,
                lag_bound_ms: None,
                dedupe_expired: false,
                inflight: Vec::new(),
                fence_supported: false,
                fence_token: 0,
                fenced_sends: Vec::new(),
            }
        }

        /// Park an old attempt at the receiver: received, not
        /// applied, probe-invisible until released.
        fn inject_inflight(&mut self, key: &str, fingerprint: &str) {
            self.inflight
                .push((key.to_string(), fingerprint.to_string(), 0));
        }

        /// Release parked attempts: each applies now unless a
        /// fence has invalidated its token.
        fn release_inflight(&mut self) {
            for (key, fp, token) in std::mem::take(&mut self.inflight) {
                if token != self.fence_token {
                    continue; // fenced out: never applies
                }
                let receipt = format!("rcpt-{}", self.effects.len() + 1);
                self.effects.push((key, fp, receipt));
            }
        }
    }

    impl Receiver for FakeReceiver {
        fn capability(&mut self) -> Result<ReceiverCapability, ReceiverError> {
            Ok(self.capability)
        }

        fn dedupe_contract(&mut self) -> DedupeContract {
            self.dedupe_contract
        }

        fn probe_lag_bound_ms(&mut self) -> Option<u64> {
            self.lag_bound_ms
        }

        fn fence(&mut self, fingerprint: &str) -> Result<FenceOutcome, ReceiverError> {
            if !self.fence_supported {
                return Err(ReceiverError::Unsupported);
            }
            self.fence_token += 1;
            match self
                .effects
                .iter()
                .find(|(_, f, _)| f == fingerprint)
                .map(|(_, _, r)| r.clone())
            {
                Some(receipt) => Ok(FenceOutcome::Applied(receipt)),
                None => Ok(FenceOutcome::Fenced(self.fence_token.to_string())),
            }
        }

        fn send_fenced(
            &mut self,
            idempotency_key: &str,
            fingerprint: &str,
            _payload: &str,
            token: &str,
        ) -> Result<String, ReceiverError> {
            self.fenced_sends.push(token.to_string());
            if token.parse::<u64>().unwrap_or(u64::MAX) != self.fence_token {
                return Err(ReceiverError::Transport("send fenced out".into()));
            }
            self.send(idempotency_key, fingerprint, _payload)
        }

        fn send(
            &mut self,
            idempotency_key: &str,
            fingerprint: &str,
            _payload: &str,
        ) -> Result<String, ReceiverError> {
            self.send_keys.push(idempotency_key.to_string());
            if self.not_sent {
                return Err(ReceiverError::NotSent);
            }
            if self.capability == ReceiverCapability::Idempotent && !self.dedupe_expired {
                if let Some((_, _, receipt)) =
                    self.effects.iter().find(|(k, _, _)| k == idempotency_key)
                {
                    return Ok(receipt.clone());
                }
            }
            let receipt = format!("rcpt-{}", self.effects.len() + 1);
            self.effects.push((
                idempotency_key.to_string(),
                fingerprint.to_string(),
                receipt.clone(),
            ));
            if self.drop_first_response {
                self.drop_first_response = false;
                return Err(ReceiverError::LostResponse);
            }
            Ok(receipt)
        }

        fn probe(&mut self, fingerprint: &str) -> Result<Option<String>, ReceiverError> {
            self.probe_calls += 1;
            match self.probe_script {
                ProbeScript::Error => Err(ReceiverError::Transport("probe down".into())),
                ProbeScript::NeverFound => Ok(None),
                ProbeScript::AlwaysFound => Ok(self
                    .effects
                    .iter()
                    .find(|(_, f, _)| f == fingerprint)
                    .map(|(_, _, r)| r.clone())),
                ProbeScript::FoundAfter(n) => {
                    if self.probe_calls > n {
                        Ok(self
                            .effects
                            .iter()
                            .find(|(_, f, _)| f == fingerprint)
                            .map(|(_, _, r)| r.clone()))
                    } else {
                        Ok(None)
                    }
                }
            }
        }
    }

    #[test]
    fn fingerprint_binds_mandate_and_payload() {
        let a = fingerprint("m-1", "pay-x");
        assert_eq!(a, fingerprint("m-1", "pay-x"));
        assert_ne!(a, fingerprint("m-2", "pay-x"));
        assert_ne!(a, fingerprint("m-1", "pay-y"));
        assert_eq!(a.len(), 64);
    }

    #[test]
    fn enqueue_is_atomic_with_mandate_commit() {
        let dir = tempfile::tempdir().unwrap();
        let (mandate_db, outbox) = setup(&dir, "m-1", "send-email");
        assert_eq!(mandate_db.effect_count().unwrap(), 1);
        let row = outbox.row("m-1").unwrap().unwrap();
        assert_eq!(row.state, OutboxState::Pending);
        assert_eq!(row.idempotency_key, "m-1");
        assert_eq!(row.fingerprint, fingerprint("m-1", "send-email"));
    }

    #[test]
    fn enqueue_hook_failure_rolls_back_mandate_commit() {
        // Pre-existing conflicting outbox row makes the hook's
        // INSERT fail: the mandate commit must roll back too --
        // no effect, no receipt.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nexus.db");
        let mandate_db = MandateDb::open(&path, KEY).unwrap();
        let outbox = OutboxDb::open(&path).unwrap();
        {
            let conn = outbox.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO outbox (mandate_id, idempotency_key, fingerprint, payload, state, created_unix, updated_unix)
                 VALUES ('m-1', 'm-1', 'stale', 'stale', 'PENDING', 0, 0)",
                [],
            )
            .unwrap();
        }
        let signed = mandate_db
            .issue(ActionMandate {
                id: "m-1".into(),
                action_hash: action_hash(&json!({"op": "external", "payload": "x"})),
                revision: 0,
                expires_unix: NOW + 300,
                audience: CALLER.into(),
            })
            .unwrap();
        let err = outbox
            .enqueue_with_mandate_commit(
                &mandate_db,
                &signed,
                CALLER,
                &signed.mandate.action_hash.clone(),
                0,
                NOW,
                "x",
            )
            .unwrap_err();
        assert_eq!(err, OutboxError::Mandate(MandateError::StoreUnavailable));
        assert_eq!(mandate_db.effect_count().unwrap(), 0);
        assert_eq!(mandate_db.resource_state().unwrap().0, 0);
    }

    #[test]
    fn enqueue_replay_keeps_one_row_and_one_effect() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nexus.db");
        let mandate_db = MandateDb::open(&path, KEY).unwrap();
        let outbox = OutboxDb::open(&path).unwrap();
        let signed = mandate_db
            .issue(ActionMandate {
                id: "m-1".into(),
                action_hash: action_hash(&json!({"op": "external", "payload": "x"})),
                revision: 0,
                expires_unix: NOW + 300,
                audience: CALLER.into(),
            })
            .unwrap();
        for _ in 0..2 {
            outbox
                .enqueue_with_mandate_commit(
                    &mandate_db,
                    &signed,
                    CALLER,
                    &signed.mandate.action_hash.clone(),
                    0,
                    NOW,
                    "x",
                )
                .unwrap();
        }
        assert_eq!(mandate_db.effect_count().unwrap(), 1);
        assert_eq!(outbox.rows_in_state(OutboxState::Pending).unwrap().len(), 1);
    }

    #[test]
    fn dispatch_happy_path_pending_to_sent() {
        let dir = tempfile::tempdir().unwrap();
        let (_m, outbox) = setup(&dir, "m-1", "send-email");
        let mut recv = FakeReceiver::new(ReceiverCapability::Blind);
        let reports = outbox
            .dispatch_pending(
                &mut recv,
                ProbeGrace::off(),
                DispatchFault::None,
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(reports[0].outcome, RowOutcome::Sent("rcpt-1".into()));
        let row = outbox.row("m-1").unwrap().unwrap();
        assert_eq!(row.state, OutboxState::Sent);
        assert_eq!(row.receipt.as_deref(), Some("rcpt-1"));
        assert_eq!(row.attempts, 1);
        assert_eq!(recv.effects.len(), 1);
    }

    #[test]
    fn not_sent_reverts_to_pending() {
        let dir = tempfile::tempdir().unwrap();
        let (_m, outbox) = setup(&dir, "m-1", "send-email");
        let mut recv = FakeReceiver::new(ReceiverCapability::Blind);
        recv.not_sent = true;
        let reports = outbox
            .dispatch_pending(
                &mut recv,
                ProbeGrace::off(),
                DispatchFault::None,
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(reports[0].outcome, RowOutcome::Deferred);
        assert_eq!(
            outbox.row("m-1").unwrap().unwrap().state,
            OutboxState::Pending
        );
        assert_eq!(recv.effects.len(), 0);
    }

    #[test]
    fn lost_response_idempotent_resolver_retries_same_key() {
        let dir = tempfile::tempdir().unwrap();
        let (_m, outbox) = setup(&dir, "m-1", "send-email");
        let mut recv = FakeReceiver::new(ReceiverCapability::Idempotent);
        recv.dedupe_contract = DedupeContract::Durable;
        recv.drop_first_response = true;
        let reports = outbox
            .dispatch_pending(
                &mut recv,
                ProbeGrace::off(),
                DispatchFault::None,
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(reports[0].outcome, RowOutcome::Uncertain);
        assert_eq!(
            outbox.row("m-1").unwrap().unwrap().state,
            OutboxState::Dispatched
        );
        let reports = outbox
            .resolve_dispatched(&mut recv, ProbeGrace::off())
            .unwrap();
        assert_eq!(reports[0].outcome, RowOutcome::Sent("rcpt-1".into()));
        assert_eq!(recv.effects.len(), 1, "retry must not re-apply");
        assert_eq!(recv.send_keys, vec!["m-1".to_string(), "m-1".to_string()]);
        assert_eq!(outbox.row("m-1").unwrap().unwrap().state, OutboxState::Sent);
    }

    #[test]
    fn lost_response_probe_resolver_finds_original_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let (_m, outbox) = setup(&dir, "m-1", "send-email");
        let mut recv = FakeReceiver::new(ReceiverCapability::Probe);
        recv.drop_first_response = true;
        recv.probe_script = ProbeScript::AlwaysFound;
        outbox
            .dispatch_pending(
                &mut recv,
                ProbeGrace::off(),
                DispatchFault::None,
                &mut |_| {},
            )
            .unwrap();
        let reports = outbox
            .resolve_dispatched(&mut recv, ProbeGrace::off())
            .unwrap();
        assert_eq!(reports[0].outcome, RowOutcome::Sent("rcpt-1".into()));
        assert_eq!(recv.send_keys.len(), 1, "probe path must not resend");
        assert_eq!(recv.effects.len(), 1);
    }

    #[test]
    fn probe_not_found_becomes_unknown_without_resend() {
        let dir = tempfile::tempdir().unwrap();
        let (_m, outbox) = setup(&dir, "m-1", "send-email");
        let mut recv = FakeReceiver::new(ReceiverCapability::Probe);
        recv.drop_first_response = true;
        recv.probe_script = ProbeScript::NeverFound;
        outbox
            .dispatch_pending(
                &mut recv,
                ProbeGrace::off(),
                DispatchFault::None,
                &mut |_| {},
            )
            .unwrap();
        let reports = outbox
            .resolve_dispatched(&mut recv, ProbeGrace::off())
            .unwrap();
        assert_eq!(reports[0].outcome, RowOutcome::Unknown);
        assert_eq!(recv.send_keys.len(), 1, "UNKNOWN must not resend");
        assert_eq!(
            outbox.row("m-1").unwrap().unwrap().state,
            OutboxState::Unknown
        );
    }

    #[test]
    fn probe_grace_absorbs_visibility_lag() {
        // Effect becomes probe-visible only after 3 probes:
        // grace off (1 probe) declares UNKNOWN; grace on finds it.
        for (grace, expect_sent) in [(ProbeGrace::off(), false), (ProbeGrace::on(), true)] {
            let dir = tempfile::tempdir().unwrap();
            let (_m, outbox) = setup(&dir, "m-1", "send-email");
            let mut recv = FakeReceiver::new(ReceiverCapability::Probe);
            recv.drop_first_response = true;
            recv.probe_script = ProbeScript::FoundAfter(3);
            outbox
                .dispatch_pending(
                    &mut recv,
                    ProbeGrace::off(),
                    DispatchFault::None,
                    &mut |_| {},
                )
                .unwrap();
            let reports = outbox.resolve_dispatched(&mut recv, grace).unwrap();
            if expect_sent {
                assert_eq!(reports[0].outcome, RowOutcome::Sent("rcpt-1".into()));
            } else {
                assert_eq!(reports[0].outcome, RowOutcome::Unknown);
            }
            assert_eq!(recv.effects.len(), 1);
            assert_eq!(recv.send_keys.len(), 1);
        }
    }

    #[test]
    fn probe_transport_error_leaves_row_dispatched() {
        let dir = tempfile::tempdir().unwrap();
        let (_m, outbox) = setup(&dir, "m-1", "send-email");
        let mut recv = FakeReceiver::new(ReceiverCapability::Probe);
        recv.drop_first_response = true;
        recv.probe_script = ProbeScript::Error;
        outbox
            .dispatch_pending(
                &mut recv,
                ProbeGrace::off(),
                DispatchFault::None,
                &mut |_| {},
            )
            .unwrap();
        let reports = outbox
            .resolve_dispatched(&mut recv, ProbeGrace::on())
            .unwrap();
        assert_eq!(reports[0].outcome, RowOutcome::StillDispatched);
        assert_eq!(
            outbox.row("m-1").unwrap().unwrap().state,
            OutboxState::Dispatched
        );
    }

    #[test]
    fn blind_resolver_unknown_without_resend() {
        let dir = tempfile::tempdir().unwrap();
        let (_m, outbox) = setup(&dir, "m-1", "send-email");
        let mut recv = FakeReceiver::new(ReceiverCapability::Blind);
        recv.drop_first_response = true;
        outbox
            .dispatch_pending(
                &mut recv,
                ProbeGrace::off(),
                DispatchFault::None,
                &mut |_| {},
            )
            .unwrap();
        let reports = outbox
            .resolve_dispatched(&mut recv, ProbeGrace::on())
            .unwrap();
        assert_eq!(reports[0].outcome, RowOutcome::Unknown);
        assert_eq!(recv.send_keys.len(), 1, "blind resolver must not resend");
        assert_eq!(recv.probe_calls, 0, "blind resolver must not probe");
        assert_eq!(recv.effects.len(), 1);
    }

    #[test]
    fn dispatched_before_send_resolves_by_capability() {
        // Crash after DISPATCHED mark, before network send: the
        // effect never happened, but the resolver cannot know
        // that. Idempotent retry safely sends; probe and blind
        // declare UNKNOWN with zero effects (safety over liveness).
        for (capability, expect_sent, expect_effects) in [
            (ReceiverCapability::Idempotent, true, 1),
            (ReceiverCapability::Probe, false, 0),
            (ReceiverCapability::Blind, false, 0),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (_m, outbox) = setup(&dir, "m-1", "send-email");
            // Simulate the crash window directly: DISPATCHED, no send.
            outbox
                .transition(
                    "m-1",
                    OutboxState::Pending,
                    OutboxState::Dispatched,
                    None,
                    true,
                )
                .unwrap();
            let mut recv = FakeReceiver::new(capability);
            recv.dedupe_contract = DedupeContract::Durable;
            recv.probe_script = ProbeScript::AlwaysFound;
            let reports = outbox
                .resolve_dispatched(&mut recv, ProbeGrace::off())
                .unwrap();
            if expect_sent {
                assert_eq!(reports[0].outcome, RowOutcome::Sent("rcpt-1".into()));
            } else {
                assert_eq!(reports[0].outcome, RowOutcome::Unknown);
            }
            assert_eq!(recv.effects.len(), expect_effects);
        }
    }

    // --- OUTBOX-02: power-loss rollback / DB-restore safety ---
    //
    // Dot's decisive case: the receiver applied the effect,
    // then local DB state rolled back to pre-dispatch (PENDING,
    // DISPATCHED marker lost). The receiver state survives.
    // A dispatcher that blind-sends PENDING rows duplicates.

    fn snapshot_db(outbox: &OutboxDb, dir: &tempfile::TempDir) -> std::path::PathBuf {
        outbox
            .conn
            .lock()
            .unwrap()
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .unwrap();
        let snap = dir.path().join("snapshot.db");
        std::fs::copy(dir.path().join("nexus.db"), &snap).unwrap();
        snap
    }

    fn restore_db(dir: &tempfile::TempDir, snap: &std::path::Path) {
        for suffix in ["-wal", "-shm"] {
            let p = dir.path().join(format!("nexus.db{suffix}"));
            let _ = std::fs::remove_file(p);
        }
        std::fs::copy(snap, dir.path().join("nexus.db")).unwrap();
    }

    /// Enqueue, snapshot, dispatch to SENT (receiver applied),
    /// then restore the pre-dispatch snapshot and reopen.
    /// Returns the reopened outbox with the row back at
    /// PENDING while the receiver still holds the effect.
    fn rolled_back_outbox(dir: &tempfile::TempDir, recv: &mut FakeReceiver) -> OutboxDb {
        let snap = {
            let (_m, outbox) = setup(dir, "m-1", "send-email");
            let snap = snapshot_db(&outbox, dir);
            let reports = outbox
                .dispatch_pending(recv, ProbeGrace::off(), DispatchFault::None, &mut |_| {})
                .unwrap();
            assert_eq!(reports[0].outcome, RowOutcome::Sent("rcpt-1".into()));
            snap
            // drop without close_clean: unclean shutdown
        };
        restore_db(dir, &snap);
        let outbox = OutboxDb::open(&dir.path().join("nexus.db")).unwrap();
        let row = outbox.row("m-1").unwrap().unwrap();
        assert_eq!(
            row.state,
            OutboxState::Pending,
            "restore rolls back to PENDING"
        );
        assert!(row.uncertain, "unclean previous boot marks row uncertain");
        outbox
    }

    #[test]
    fn rollback_probe_dispatch_finds_effect_without_duplicate() {
        let dir = tempfile::tempdir().unwrap();
        let mut recv = FakeReceiver::new(ReceiverCapability::Probe);
        recv.probe_script = ProbeScript::AlwaysFound;
        let outbox = rolled_back_outbox(&dir, &mut recv);
        let reports = outbox
            .dispatch_pending(
                &mut recv,
                ProbeGrace::on(),
                DispatchFault::None,
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(reports[0].outcome, RowOutcome::Sent("rcpt-1".into()));
        assert_eq!(
            recv.effects.len(),
            1,
            "probe-before-send must not duplicate"
        );
        assert_eq!(recv.send_keys.len(), 1, "no second send after rollback");
    }

    #[test]
    fn rollback_blind_dispatch_unknown_without_send() {
        let dir = tempfile::tempdir().unwrap();
        let mut recv = FakeReceiver::new(ReceiverCapability::Blind);
        let outbox = rolled_back_outbox(&dir, &mut recv);
        let reports = outbox
            .dispatch_pending(
                &mut recv,
                ProbeGrace::on(),
                DispatchFault::None,
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(reports[0].outcome, RowOutcome::Unknown);
        assert_eq!(recv.effects.len(), 1, "blind uncertain row must not resend");
        assert_eq!(recv.send_keys.len(), 1);
        assert_eq!(
            outbox.row("m-1").unwrap().unwrap().state,
            OutboxState::Unknown
        );
    }

    #[test]
    fn rollback_idempotent_dispatch_same_key_no_duplicate() {
        let dir = tempfile::tempdir().unwrap();
        let mut recv = FakeReceiver::new(ReceiverCapability::Idempotent);
        recv.dedupe_contract = DedupeContract::Window(86_400);
        let outbox = rolled_back_outbox(&dir, &mut recv);
        let reports = outbox
            .dispatch_pending(
                &mut recv,
                ProbeGrace::on(),
                DispatchFault::None,
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(reports[0].outcome, RowOutcome::Sent("rcpt-1".into()));
        assert_eq!(recv.effects.len(), 1, "same key dedupes at receiver");
        assert_eq!(recv.send_keys, vec!["m-1".to_string(), "m-1".to_string()]);
    }

    #[test]
    fn idempotent_retry_after_dedupe_window_unknown() {
        // DISPATCHED row whose receiver dedupe record may have
        // expired: auto-retry could re-apply. Must go UNKNOWN
        // without sending, even though the fake receiver would
        // re-apply on a retry (dedupe_expired).
        let dir = tempfile::tempdir().unwrap();
        let (_m, outbox) = setup(&dir, "m-1", "send-email");
        let mut recv = FakeReceiver::new(ReceiverCapability::Idempotent);
        recv.drop_first_response = true;
        outbox
            .dispatch_pending(
                &mut recv,
                ProbeGrace::off(),
                DispatchFault::None,
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(recv.effects.len(), 1);
        // Age the row past the declared 60 s dedupe window.
        outbox
            .conn
            .lock()
            .unwrap()
            .execute("UPDATE outbox SET created_unix = created_unix - 3600", [])
            .unwrap();
        recv.dedupe_contract = DedupeContract::Window(60);
        recv.dedupe_expired = true;
        let reports = outbox
            .resolve_dispatched(&mut recv, ProbeGrace::off())
            .unwrap();
        assert_eq!(reports[0].outcome, RowOutcome::Unknown);
        assert_eq!(recv.send_keys.len(), 1, "expired window: no auto-retry");
        assert_eq!(recv.effects.len(), 1);
        assert_eq!(
            outbox.row("m-1").unwrap().unwrap().state,
            OutboxState::Unknown
        );
    }

    #[test]
    fn uncertain_probe_negative_needs_fence_not_lag_bound() {
        // Uncertain row, receiver holds no effect, probe says
        // not-found. OUTBOX-03 supersedes the OUTBOX-02 lag-bound
        // rule: a visibility bound never authorizes the resend
        // (an old in-flight attempt may still apply), so without
        // fence support the outcome is UNKNOWN with zero sends
        // even under a declared bound inside the grace span.
        // With fence support, the fenced send proceeds safely.
        for (fence_supported, expect_sent) in [(false, false), (true, true)] {
            let dir = tempfile::tempdir().unwrap();
            let snap = {
                let (_m, outbox) = setup(&dir, "m-1", "send-email");
                snapshot_db(&outbox, &dir)
                // drop unclean; effect never sent
            };
            restore_db(&dir, &snap);
            let outbox = OutboxDb::open(&dir.path().join("nexus.db")).unwrap();
            assert!(outbox.row("m-1").unwrap().unwrap().uncertain);
            let mut recv = FakeReceiver::new(ReceiverCapability::Probe);
            recv.probe_script = ProbeScript::NeverFound;
            recv.lag_bound_ms = Some(50);
            recv.fence_supported = fence_supported;
            let reports = outbox
                .dispatch_pending(
                    &mut recv,
                    ProbeGrace::on(),
                    DispatchFault::None,
                    &mut |_| {},
                )
                .unwrap();
            if expect_sent {
                assert_eq!(reports[0].outcome, RowOutcome::Sent("rcpt-1".into()));
                assert_eq!(recv.effects.len(), 1);
                assert_eq!(recv.fenced_sends.len(), 1);
            } else {
                assert_eq!(reports[0].outcome, RowOutcome::Unknown);
                assert_eq!(
                    recv.effects.len(),
                    0,
                    "negative without fence must not send"
                );
                assert_eq!(recv.send_keys.len(), 0);
            }
        }
    }

    // --- OUTBOX-03: in-flight old attempt vs negative probe ---
    //
    // Dot (2026-12-19 02:40): a visibility bound says when an
    // *applied* effect becomes visible; it does not say an old
    // in-flight request will not apply later. A negative probe
    // during the grace window is therefore not permission to
    // resend an uncertain row.

    #[test]
    fn inflight_old_attempt_probe_negative_must_not_resend() {
        let dir = tempfile::tempdir().unwrap();
        let (_m, outbox) = setup(&dir, "m-1", "send-email");
        outbox.mark_all_pending_uncertain().unwrap();
        let mut recv = FakeReceiver::new(ReceiverCapability::Probe);
        recv.probe_script = ProbeScript::AlwaysFound;
        recv.lag_bound_ms = Some(50);
        // The old attempt is parked at the receiver: not
        // applied, probe-invisible for the whole grace window.
        recv.inject_inflight("m-1", &fingerprint("m-1", "send-email"));
        let reports = outbox
            .dispatch_pending(
                &mut recv,
                ProbeGrace::on(),
                DispatchFault::None,
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(
            reports[0].outcome,
            RowOutcome::Unknown,
            "negative probe must not authorize a resend while an old attempt may still apply"
        );
        assert_eq!(recv.send_keys.len(), 0, "zero resends");
        assert_eq!(recv.effects.len(), 0);
        // The old attempt finally applies: exactly one effect.
        recv.release_inflight();
        assert_eq!(
            recv.effects.len(),
            1,
            "old attempt applies once; a resend would have duplicated"
        );
        // UNKNOWN is reconcilable: a later positive probe
        // settles the row SENT with the original receipt and
        // still sends nothing.
        let reports = outbox
            .reconcile_unknown(&mut recv, ProbeGrace::on())
            .unwrap();
        assert_eq!(reports[0].outcome, RowOutcome::Sent("rcpt-1".into()));
        assert_eq!(outbox.row("m-1").unwrap().unwrap().state, OutboxState::Sent);
        assert_eq!(recv.effects.len(), 1);
        assert_eq!(recv.send_keys.len(), 0, "reconcile never sends");
    }

    #[test]
    fn inflight_old_attempt_fenced_send_applies_once() {
        // Same parked old attempt, fence-capable receiver: the
        // fence invalidates the old attempt, the fenced send
        // applies, and releasing the old attempt changes
        // nothing.
        let dir = tempfile::tempdir().unwrap();
        let (_m, outbox) = setup(&dir, "m-1", "send-email");
        outbox.mark_all_pending_uncertain().unwrap();
        let mut recv = FakeReceiver::new(ReceiverCapability::Probe);
        recv.probe_script = ProbeScript::AlwaysFound;
        recv.fence_supported = true;
        recv.inject_inflight("m-1", &fingerprint("m-1", "send-email"));
        let reports = outbox
            .dispatch_pending(
                &mut recv,
                ProbeGrace::on(),
                DispatchFault::None,
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(reports[0].outcome, RowOutcome::Sent("rcpt-1".into()));
        assert_eq!(recv.fenced_sends.len(), 1);
        recv.release_inflight();
        assert_eq!(
            recv.effects.len(),
            1,
            "fenced-out old attempt must never apply"
        );
    }

    #[test]
    fn fence_settles_rollback_on_original_receipt() {
        // Undetected rollback shape (row back at PENDING, effect
        // applied): the fence reports Applied, so dispatch
        // settles SENT without any send.
        let dir = tempfile::tempdir().unwrap();
        let mut recv = FakeReceiver::new(ReceiverCapability::Probe);
        recv.probe_script = ProbeScript::AlwaysFound;
        recv.fence_supported = true;
        let outbox = rolled_back_outbox(&dir, &mut recv);
        let reports = outbox
            .dispatch_pending(
                &mut recv,
                ProbeGrace::on(),
                DispatchFault::None,
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(reports[0].outcome, RowOutcome::Sent("rcpt-1".into()));
        assert_eq!(recv.effects.len(), 1);
        assert_eq!(recv.send_keys.len(), 1, "only the original send");
        assert_eq!(
            recv.fenced_sends.len(),
            1,
            "only the original fenced send; the rollback dispatch sent nothing"
        );
    }

    #[test]
    fn resolver_fence_recovers_dispatched_never_sent() {
        // DISPATCHED, never sent: a probe-only resolver must
        // declare UNKNOWN/0; a fence proves no earlier attempt
        // can apply, so the resolver sends exactly once.
        let dir = tempfile::tempdir().unwrap();
        let (_m, outbox) = setup(&dir, "m-1", "send-email");
        outbox
            .transition(
                "m-1",
                OutboxState::Pending,
                OutboxState::Dispatched,
                None,
                true,
            )
            .unwrap();
        let mut recv = FakeReceiver::new(ReceiverCapability::Probe);
        recv.fence_supported = true;
        let reports = outbox
            .resolve_dispatched(&mut recv, ProbeGrace::off())
            .unwrap();
        assert_eq!(reports[0].outcome, RowOutcome::Sent("rcpt-1".into()));
        assert_eq!(recv.effects.len(), 1);
    }

    #[test]
    fn undeclared_dedupe_must_not_retry() {
        // No dedupe window declared: the dispatcher must not
        // assume durable dedupe. The fake receiver's dedupe
        // record is gone, so a keyed retry would re-apply.
        let dir = tempfile::tempdir().unwrap();
        let (_m, outbox) = setup(&dir, "m-1", "send-email");
        let mut recv = FakeReceiver::new(ReceiverCapability::Idempotent);
        recv.drop_first_response = true;
        outbox
            .dispatch_pending(
                &mut recv,
                ProbeGrace::off(),
                DispatchFault::None,
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(recv.effects.len(), 1);
        recv.dedupe_expired = true;
        // dedupe_contract stays Undeclared (the default).
        let reports = outbox
            .resolve_dispatched(&mut recv, ProbeGrace::off())
            .unwrap();
        assert_eq!(reports[0].outcome, RowOutcome::Unknown);
        assert_eq!(recv.send_keys.len(), 1, "undeclared dedupe: no auto-retry");
        assert_eq!(recv.effects.len(), 1, "retry would have duplicated");
    }

    #[test]
    fn clean_restart_blind_pending_still_dispatches() {
        // Liveness guard: a clean shutdown proves PENDING rows
        // unsent, so blind dispatch proceeds normally.
        let dir = tempfile::tempdir().unwrap();
        {
            let (_m, outbox) = setup(&dir, "m-1", "send-email");
            outbox.close_clean().unwrap();
        }
        let outbox = OutboxDb::open(&dir.path().join("nexus.db")).unwrap();
        assert!(!outbox.row("m-1").unwrap().unwrap().uncertain);
        let mut recv = FakeReceiver::new(ReceiverCapability::Blind);
        let reports = outbox
            .dispatch_pending(
                &mut recv,
                ProbeGrace::off(),
                DispatchFault::None,
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(reports[0].outcome, RowOutcome::Sent("rcpt-1".into()));
        assert_eq!(recv.effects.len(), 1);
    }

    #[test]
    fn lost_ack_reworded_replay_cannot_dispatch() {
        // Seam (Dot 2026-12-19, ACRFence Action Replay): approval
        // replayed after a lost ack must yield the original receipt
        // or UNKNOWN -- and a reworded proposal under the same
        // approval must not dispatch. The mandate hash check runs
        // before receipt replay, so a changed action is refused at
        // the approval layer, before any resend.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nexus.db");
        let mandate_db = MandateDb::open(&path, KEY).unwrap();
        let outbox = OutboxDb::open(&path).unwrap();
        let signed = mandate_db
            .issue(ActionMandate {
                id: "m-1".into(),
                action_hash: action_hash(&json!({"op": "external", "payload": "send-email"})),
                revision: 0,
                expires_unix: NOW + 300,
                audience: CALLER.into(),
            })
            .unwrap();
        outbox
            .enqueue_with_mandate_commit(
                &mandate_db,
                &signed,
                CALLER,
                &signed.mandate.action_hash.clone(),
                0,
                NOW,
                "send-email",
            )
            .unwrap();

        // Dispatch; the receiver applies the effect but the ack is lost.
        let mut recv = FakeReceiver::new(ReceiverCapability::Probe);
        recv.drop_first_response = true;
        recv.probe_script = ProbeScript::AlwaysFound;
        let reports = outbox
            .dispatch_pending(
                &mut recv,
                ProbeGrace::off(),
                DispatchFault::None,
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(reports[0].outcome, RowOutcome::Uncertain);
        assert_eq!(recv.effects.len(), 1);
        assert_eq!(recv.send_keys.len(), 1);

        // Reworded replay: same approval, materially changed action.
        let reworded_hash = action_hash(&json!({"op": "external", "payload": "send-email-v2"}));
        let err = outbox
            .enqueue_with_mandate_commit(
                &mandate_db,
                &signed,
                CALLER,
                &reworded_hash,
                0,
                NOW,
                "send-email-v2",
            )
            .unwrap_err();
        assert_eq!(err, OutboxError::Mandate(MandateError::HashMismatch));
        // Nothing moved: one mandate effect, one row with the
        // original fingerprint, no second send.
        assert_eq!(mandate_db.effect_count().unwrap(), 1);
        let row = outbox.row("m-1").unwrap().unwrap();
        assert_eq!(row.fingerprint, fingerprint("m-1", "send-email"));
        assert_eq!(row.payload, "send-email");
        assert_eq!(recv.effects.len(), 1);
        assert_eq!(recv.send_keys.len(), 1);

        // Original replay resolves to the original receipt by probe,
        // still without a resend.
        let reports = outbox
            .resolve_dispatched(&mut recv, ProbeGrace::off())
            .unwrap();
        assert_eq!(reports[0].outcome, RowOutcome::Sent("rcpt-1".into()));
        assert_eq!(recv.effects.len(), 1);
        assert_eq!(recv.send_keys.len(), 1, "probe path must not resend");
    }
}
