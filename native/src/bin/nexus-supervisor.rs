use std::env;
use std::io::{self, Write};
use std::net::Shutdown;
use std::os::unix::io::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const WORKER_BIN: &str = "/opt/nexus-host/nexus";
const HOST_ID: &str = "host";
const WORKER_INPUT_FD: RawFd = 3;
const WORKER_OUTPUT_FD: RawFd = 4;

const MAX_MESSAGE_BYTES: usize = 65_536;
const INPUT_DEADLINE_MS: u64 = 5_000;
const CHILD_EXIT_GRACE_MS: u64 = 2_000;

// --- State-integrity dispatch, fake receiver only (Dot 2026-12-19).
// Compiled into the supervisor so the guard + receiver contract is
// proven on the supervisor side, where key/counter ownership will
// live in a separate-UID deployment. Deliberately NO grant or CLI
// path reaches this yet: adding a live grant for a fake receiver
// would expand the supervisor surface for no real effect. The
// grant, key provisioning, and receiver transport are the
// deployment decision that comes next; Landlock, if added, is
// defence in depth on top of the separate-UID boundary, not a
// substitute for it.
//
// Two Dot 21:36 checks are pinned here. (1) NotApplied requires a
// receiver fence: the fake receiver can invalidate an attempt
// epoch, after which that attempt can never apply; a mere negative
// lookup keeps the operation UNKNOWN and a late apply resolves by
// authoritative receipt. The bounded timeout proves writer
// progress only — the detached attempt is not cancelled and may
// still land; process isolation, not the timeout, bounds it.
// (2) A caller's string operation id is not approval: dispatch
// requires a supervisor-held trusted approval record binding the
// operation id, the exact action (payload hash), and the approved
// state version, verified against the guard permit under the
// flock before any intent is journalled.
//
// Restart semantics (Dot 22:07): the fake receiver and the
// approval store can be file-backed so a killed supervisor
// subprocess restarts from durable state only. The receiver
// records a fence durably before answering; if the supervisor
// dies before journalling `Fenced`, restart reads UNKNOWN and
// dispatches zero until the matching fence is re-derived from
// the receiver. An effect that landed before the fence answers
// with the original receipt (Applied), never NotAppliedFenced.
// Receipts bind dedup id, fingerprint, and attempt under a
// receipt id (Dot 22:42 + 23:37): the guard refuses any
// mismatched receipt and the operation stays UNKNOWN. If the
// supervisor dies after the receiver effect is durable but
// before `Resolved` is journalled, restart reads UNKNOWN and
// only the exact matching receipt resolves it, counts 1/1.
// Approval consumption's sole commit point is the guard's
// journal write binding the approval id to the Pending intent
// (Dot 2026-12-20 04:30:49): the authorize hook verifies only,
// the guard refuses any journal-borne approval as spent, and
// the store's `consumed` flag is a derived cache that recovery
// heal-forwards from the journal. A crash before the journal
// commit leaves both records absent and the approval usable;
// a commit error with uncertain outcome dispatches zero
// receiver calls until the journal is re-read and verified.
// Interim recovery posture for the remaining
// consumed-but-absent state (legacy store or deleted journal;
// Dot 22:43 + 22:59, superseding the 22:35 auto-revive):
// recovery never revives a consumed approval. Uncertain
// recovery gates dispatch to zero even for fresh approvals;
// the only reopening is checkpoint evidence — a receiver
// fence proving attempt 1 never applied — recorded in the
// journal, after which a fresh approval dispatches exactly
// once as the next attempt. Once journalled in any status,
// the approval stays consumed and a fence never revives it.
// Fence proofs carry their ledger generation: after a
// receiver generation change, a new generation's fence alone
// unlocks nothing — retry needs the trusted handoff (old
// generation's outcome plus current-generation containment).
// The approval store is MAC'd with the supervisor key so
// editing `consumed` back to false fails closed. Honest
// limits: the receiver store is plain JSON (the
// receiver is the trusted external party; its storage integrity
// is its own problem), and no grant/CLI path reaches any of
// this — fake-path restart evidence, not engine wiring.
use nexus::state_integrity::{
    canonical_receipt_id, DispatchPermit, LedgerOutcome, LedgerSnapshot, LoadOutcome,
    ReconcileResolution, StateGuard,
};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Temp file + fsync + rename + dir fsync, so a killed process
/// leaves either the old or the new store, never a torn one.
fn atomic_write_durable(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = parent.join(format!(
        ".{}.tmp-{}-{seq}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("store"),
        std::process::id()
    ));
    let write = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)?;
        std::fs::File::open(parent)?.sync_all()
    })();
    if write.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    write
}

fn default_generation() -> String {
    "fake-gen-1".to_string()
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct FakeInner {
    /// (dedup_id, fingerprint, attempt) per applied effect.
    applied: Vec<(String, String, u64)>,
    /// dedup_id -> highest fenced attempt epoch. Attempts at or
    /// below the epoch are rejected if they arrive late.
    fenced: Vec<(String, u64)>,
    stall_ms: u64,
    apply_calls: usize,
    fenced_rejects: usize,
    /// Ledger generation: seq is comparable only inside it
    /// (Dot 2026-12-20 02:29:32).
    #[serde(default = "default_generation")]
    generation: String,
    /// Ledger seq: advances on every durable ledger write
    /// (applied effect, fence record).
    #[serde(default)]
    seq: u64,
    /// Fence calls received. The domain pause must keep new
    /// fence calls at zero; read-only lookups do not count.
    #[serde(default)]
    fence_calls: usize,
}

/// Fake receiver with an attempt fence. The stall models a request
/// in flight: it sleeps before processing, so a fence issued while
/// an attempt is stalled is honoured when the attempt lands.
#[allow(dead_code)] // fake-receiver proof only; no grant reaches this yet
struct FakeReceiver {
    inner: Mutex<FakeInner>,
    /// Durable store for restart proofs; `None` is in-memory only.
    store_path: Option<PathBuf>,
}

#[allow(dead_code)] // fake-receiver proof only; no grant reaches this yet
impl FakeReceiver {
    fn new(stall_ms: u64) -> Self {
        Self {
            inner: Mutex::new(FakeInner {
                stall_ms,
                generation: default_generation(),
                ..FakeInner::default()
            }),
            store_path: None,
        }
    }

    /// A receiver in a new ledger generation: empty ledger,
    /// no applied effects, no fences — the generation-change
    /// counterpart of `new` (Dot 2026-12-20 04:30:49).
    fn new_generation(stall_ms: u64, generation: &str) -> Self {
        Self {
            inner: Mutex::new(FakeInner {
                stall_ms,
                generation: generation.to_string(),
                ..FakeInner::default()
            }),
            store_path: None,
        }
    }

    /// Open (or create) a file-backed receiver. Applied effects,
    /// fences, and counts reload from the store; the stall is a
    /// per-process test knob and comes from the caller, never
    /// from disk.
    fn open(store_path: PathBuf, stall_ms: u64) -> Self {
        let mut inner: FakeInner = std::fs::read_to_string(&store_path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        inner.stall_ms = stall_ms;
        if inner.generation.is_empty() {
            inner.generation = default_generation();
        }
        Self {
            inner: Mutex::new(inner),
            store_path: Some(store_path),
        }
    }

    fn persist(&self, inner: &FakeInner) {
        if let Some(path) = &self.store_path {
            let text = serde_json::to_string(inner).expect("fake receiver serializes");
            atomic_write_durable(path, text.as_bytes()).expect("fake receiver store durable");
        }
    }

    fn apply(&self, permit: &DispatchPermit) -> Result<(), &'static str> {
        // Counted at entry: apply_calls is the dispatch count, so a
        // refused resend must leave it unchanged even while an
        // earlier attempt is still in flight.
        let stall = {
            let mut inner = self.inner.lock().unwrap();
            inner.apply_calls += 1;
            // Durable before the stall: a supervisor killed
            // mid-flight restarts with the true dispatch count.
            self.persist(&inner);
            inner.stall_ms
        };
        if stall > 0 {
            std::thread::sleep(Duration::from_millis(stall));
        }
        let mut inner = self.inner.lock().unwrap();
        if let Some((_, epoch)) = inner.fenced.iter().find(|(id, _)| id == &permit.dedup_id) {
            if permit.attempt <= *epoch {
                inner.fenced_rejects += 1;
                self.persist(&inner);
                return Err("ATTEMPT_FENCED");
            }
        }
        if let Some((_, fingerprint, _)) = inner
            .applied
            .iter()
            .find(|(id, _, _)| id == &permit.dedup_id)
        {
            if fingerprint == &permit.fingerprint {
                return Ok(());
            }
            return Err("OPERATION_CONFLICT");
        }
        inner.applied.push((
            permit.dedup_id.clone(),
            permit.fingerprint.clone(),
            permit.attempt,
        ));
        inner.seq += 1;
        self.persist(&inner);
        Ok(())
    }

    /// Authoritative receipt for an applied effect, bound to the
    /// exact dedup id, fingerprint, and attempt that applied,
    /// under a receiver-issued receipt id. The guard refuses any
    /// receipt that does not match its journal record exactly
    /// (Dot 22:42 + 23:37).
    fn receipt(dedup_id: &str, fingerprint: &str, attempt: u64) -> ReconcileResolution {
        ReconcileResolution::Applied {
            dedup_id: dedup_id.to_string(),
            fingerprint: fingerprint.to_string(),
            attempt,
            receipt_id: canonical_receipt_id(dedup_id, fingerprint, attempt),
        }
    }

    /// Authoritative receipt lookup: the full receipt only if the
    /// effect actually applied. None is a negative lookup and
    /// proves nothing about in-flight attempts.
    fn lookup(&self, dedup_id: &str) -> Option<ReconcileResolution> {
        self.inner
            .lock()
            .unwrap()
            .applied
            .iter()
            .find(|(id, _, _)| id == dedup_id)
            .map(|(_, fingerprint, attempt)| Self::receipt(dedup_id, fingerprint, *attempt))
    }

    /// Fence an attempt epoch: afterwards that attempt (and any
    /// earlier one) can never apply. If the effect already
    /// applied, the authoritative answer is the receipt for what
    /// actually applied — its real fingerprint and attempt, never
    /// the caller's claim — so a wrong-action effect cannot
    /// resolve the operation at the guard.
    fn fence(&self, dedup_id: &str, fingerprint: &str, attempt: u64) -> ReconcileResolution {
        let mut inner = self.inner.lock().unwrap();
        inner.fence_calls += 1;
        if let Some((_, applied_fingerprint, applied_attempt)) =
            inner.applied.iter().find(|(id, _, _)| id == dedup_id)
        {
            let receipt = Self::receipt(dedup_id, applied_fingerprint, *applied_attempt);
            self.persist(&inner);
            return receipt;
        }
        match inner.fenced.iter_mut().find(|(id, _)| id == dedup_id) {
            Some((_, epoch)) => *epoch = (*epoch).max(attempt),
            None => inner.fenced.push((dedup_id.to_string(), attempt)),
        }
        inner.seq += 1;
        // The fence is durable before it is answered: a supervisor
        // that dies before journalling `Fenced` can re-derive the
        // exact same proof from the receiver after restart.
        self.persist(&inner);
        ReconcileResolution::NotAppliedFenced {
            dedup_id: dedup_id.to_string(),
            fingerprint: fingerprint.to_string(),
            fenced_attempt: attempt,
            generation: inner.generation.clone(),
            authority: "fake-authority".to_string(),
        }
    }

    fn set_stall(&self, stall_ms: u64) {
        self.inner.lock().unwrap().stall_ms = stall_ms;
    }

    fn applied_count(&self) -> usize {
        self.inner.lock().unwrap().applied.len()
    }

    fn applied_attempts(&self) -> Vec<u64> {
        self.inner
            .lock()
            .unwrap()
            .applied
            .iter()
            .map(|(_, _, attempt)| *attempt)
            .collect()
    }

    fn apply_calls(&self) -> usize {
        self.inner.lock().unwrap().apply_calls
    }

    fn fenced_rejects(&self) -> usize {
        self.inner.lock().unwrap().fenced_rejects
    }

    fn fence_calls(&self) -> usize {
        self.inner.lock().unwrap().fence_calls
    }

    fn ledger_position(&self) -> (String, u64) {
        let inner = self.inner.lock().unwrap();
        (inner.generation.clone(), inner.seq)
    }

    /// One linearizable read-only ledger snapshot for an
    /// attempt: generation, seq, outcome, and fence epoch
    /// from the same locked read — never two separate reads.
    /// This is the adjudication verdict the guard accepts;
    /// it writes nothing at the receiver (no apply, no fence).
    fn snapshot(&self, dedup_id: &str, fingerprint: &str, attempt: u64) -> LedgerSnapshot {
        let inner = self.inner.lock().unwrap();
        let applied = inner.applied.iter().find(|(id, _, _)| id == dedup_id);
        let fence_epoch = inner
            .fenced
            .iter()
            .find(|(id, _)| id == dedup_id)
            .map(|(_, epoch)| *epoch)
            .unwrap_or(0);
        LedgerSnapshot {
            dedup_id: dedup_id.to_string(),
            fingerprint: fingerprint.to_string(),
            attempt,
            generation: inner.generation.clone(),
            authority: "fake-authority".to_string(),
            seq: inner.seq,
            fence_epoch,
            outcome: if applied.is_some() {
                LedgerOutcome::Applied
            } else {
                LedgerOutcome::NotApplied
            },
            receipt_id: applied.map(|(_, fp, att)| canonical_receipt_id(dedup_id, fp, *att)),
            // This receiver's snapshot speaks only for its
            // own ledger generation; a cross-generation
            // verdict would need the dispatch generation's
            // outcome carried by a trusted handoff (Dot
            // 2026-12-20 05:22:19).
            prior_outcome: None,
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// One supervisor-held approval: the operation id, the exact
/// action (hash of the guarded payload approved), and the state
/// version at issuance. Issued only by the supervisor against a
/// plain `Current` load; a caller-supplied string id that matches
/// no record, or a record whose action no longer matches the
/// guarded permit, dispatches zero effects.
#[derive(Clone, Serialize, Deserialize)]
#[allow(dead_code)] // fake-receiver proof only; no grant reaches this yet
struct ApprovalRecord {
    approval_id: String,
    operation_id: String,
    action_hash: String,
    approved_version: u64,
    consumed: bool,
}

#[derive(Serialize, Deserialize)]
struct ApprovalStore {
    next: u64,
    records: Vec<ApprovalRecord>,
    mac_hex: String,
}

/// Startup recovery gate (Dot 22:43 R1 + 22:59 guard). Dispatch
/// is admitted only from `Healthy`: `NotRun` and `InProgress`
/// refuse (`RECOVERY_NOT_RUN` / `RECOVERY_IN_PROGRESS`), and
/// `Uncertain` — missing, corrupt, or stale-ambiguous journal —
/// refuses even fresh approvals (`JOURNAL_UNCERTAIN`), zero
/// receiver calls, burning nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)] // fake-receiver proof only; no grant reaches this yet
enum RecoveryState {
    #[default]
    NotRun,
    InProgress,
    Healthy,
    Uncertain,
}

#[derive(Default)]
#[allow(dead_code)] // fake-receiver proof only; no grant reaches this yet
struct TrustedApprovals {
    next: u64,
    records: Vec<ApprovalRecord>,
    /// Durable MAC'd store for restart proofs; `None` in-memory.
    store_path: Option<PathBuf>,
    mac_key: Vec<u8>,
    /// Store present but MAC/format invalid: fail closed, never
    /// resurrect approvals from an unverifiable file.
    store_invalid: bool,
    recovery_state: RecoveryState,
}

#[allow(dead_code)] // fake-receiver proof only; no grant reaches this yet
impl TrustedApprovals {
    fn new() -> Self {
        Self::default()
    }

    /// Open (or create) a durable approval store. The same
    /// records reload after a supervisor restart, consumed ones
    /// included; a tampered store loads as invalid and refuses.
    fn open(store_path: PathBuf, mac_key: Vec<u8>) -> Self {
        let mut approvals = Self {
            store_path: Some(store_path),
            mac_key,
            ..Self::default()
        };
        approvals.reload();
        approvals
    }

    fn store_mac(key: &[u8], next: u64, records: &[ApprovalRecord]) -> String {
        let hmac_key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key);
        let mut msg = Vec::new();
        msg.extend_from_slice(b"nexus-approval-store-v1\0");
        msg.extend_from_slice(&next.to_be_bytes());
        msg.extend_from_slice(&serde_json::to_vec(records).unwrap_or_default());
        ring::hmac::sign(&hmac_key, &msg)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn persist(&self) -> Result<(), &'static str> {
        let Some(path) = &self.store_path else {
            return Ok(());
        };
        if self.store_invalid {
            return Err("APPROVAL_STORE_INVALID");
        }
        let store = ApprovalStore {
            next: self.next,
            records: self.records.clone(),
            mac_hex: Self::store_mac(&self.mac_key, self.next, &self.records),
        };
        let text = serde_json::to_string(&store).map_err(|_| "APPROVAL_STORE_FAILED")?;
        atomic_write_durable(path, text.as_bytes()).map_err(|_| "APPROVAL_STORE_FAILED")
    }

    fn reload(&mut self) {
        let Some(path) = self.store_path.clone() else {
            return;
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => {
                self.store_invalid = true;
                self.records.clear();
                return;
            }
        };
        let parsed: Result<ApprovalStore, _> = serde_json::from_str(&text);
        match parsed {
            Ok(store)
                if store.mac_hex == Self::store_mac(&self.mac_key, store.next, &store.records) =>
            {
                self.next = store.next;
                self.records = store.records;
                self.store_invalid = false;
            }
            _ => {
                self.store_invalid = true;
                self.records.clear();
            }
        }
    }

    /// Startup recovery against the intent journal. The
    /// journal is the sole consumption commit point (Dot
    /// 2026-12-20 04:30:49): the store's `consumed` flag is
    /// a derived cache, so recovery heal-forwards it —
    /// every approval the MAC-valid journal bears is marked
    /// consumed and persisted; a heal write that fails or
    /// is uncertain classifies `Uncertain` and the gate
    /// stays closed. Never revives a consumed approval:
    /// consumed-but-absent-from-journal (now reachable only
    /// via journal deletion/rollback or a legacy store) is
    /// ambiguous in-band, so it classifies `Uncertain` and
    /// the dispatch gate stays closed even for fresh
    /// approvals (Dot 22:43 + 22:59 interim posture).
    /// Classification is validate-all-first from one locked
    /// journal snapshot; healing mutates only cache flags
    /// toward spent, never toward usable, so a corrupt
    /// journal cannot partially revive anything. `Healthy`
    /// requires: journal present and MAC-valid bearing
    /// every consumed approval (healing any cache flag the
    /// journal proves spent), or no consumed approval at
    /// all (genesis / issued-but-never-dispatched, journal
    /// may not exist yet). Returns revived count, always 0.
    /// Recovery itself dispatches nothing.
    fn recover_against_journal(&mut self, guard: &StateGuard) -> Result<usize, String> {
        self.recover_with_barrier(guard, |_| {})
    }

    /// Recovery with a test-only barrier invoked while the gate
    /// is `InProgress`, so R1 (dispatch admitted during recovery)
    /// is pinned by an actual dispatch attempt, not convention.
    fn recover_with_barrier(
        &mut self,
        guard: &StateGuard,
        barrier: impl FnOnce(&mut Self),
    ) -> Result<usize, String> {
        if self.store_invalid {
            self.recovery_state = RecoveryState::Uncertain;
            return Err("APPROVAL_STORE_INVALID".to_string());
        }
        self.recovery_state = RecoveryState::InProgress;
        barrier(self);
        let consumed: Vec<String> = self
            .records
            .iter()
            .filter(|r| r.consumed)
            .map(|r| r.approval_id.clone())
            .collect();
        let outcome = match guard.journal_approval_ids() {
            Err(e) => Err(e.code.to_string()),
            Ok(None) if !consumed.is_empty() => Err("JOURNAL_MISSING".to_string()),
            Ok(Some(ids)) if consumed.iter().any(|id| !ids.iter().any(|seen| seen == id)) => {
                Err("JOURNAL_UNCERTAIN".to_string())
            }
            Ok(ids) => {
                // Heal-forward: the journal is the commit
                // point, so a journal-borne approval is spent
                // even when the cache flag still says false
                // (crash after the journal commit, before
                // the cache write). Mark and persist; a heal
                // write failure leaves the gate closed.
                let ids = ids.unwrap_or_default();
                let mut healed = false;
                for record in &mut self.records {
                    if !record.consumed && ids.iter().any(|id| id == &record.approval_id) {
                        record.consumed = true;
                        healed = true;
                    }
                }
                if healed {
                    match self.persist() {
                        Ok(()) => Ok(0),
                        Err(code) => Err(code.to_string()),
                    }
                } else {
                    Ok(0)
                }
            }
        };
        self.recovery_state = if outcome.is_ok() {
            RecoveryState::Healthy
        } else {
            RecoveryState::Uncertain
        };
        outcome
    }

    /// Checkpoint evidence reopening an uncertain recovery for
    /// one consumed approval (Dot 22:59 R5 guard): the journal
    /// must be present and MAC-valid with the approval absent,
    /// and the receiver must fence attempt 1 — proving it never
    /// applied — before anything is recorded. The fence is then
    /// journalled as a Fenced record binding the consumed
    /// approval (it stays spent), recovery reclassifies, and a
    /// fresh approval may dispatch exactly once as attempt 2.
    /// If the effect had applied, the receiver answers `Applied`
    /// and this refuses with the gate still closed. A fresh
    /// approval alone never substitutes for this evidence.
    fn confirm_checkpoint_no_dispatch(
        &mut self,
        guard: &StateGuard,
        receiver: &Arc<FakeReceiver>,
        approval_id: &str,
        now: u64,
    ) -> Result<usize, String> {
        let record = self
            .find(approval_id)
            .ok_or_else(|| "APPROVAL_NOT_FOUND".to_string())?;
        if !record.consumed {
            return Err("CHECKPOINT_APPROVAL_NOT_CONSUMED".to_string());
        }
        let operation_id = record.operation_id.clone();
        match guard.journal_approval_ids() {
            Ok(Some(ids)) if !ids.iter().any(|seen| seen == approval_id) => {}
            Ok(_) => return Err("JOURNAL_UNCERTAIN".to_string()),
            Err(e) => return Err(e.code.to_string()),
        }
        // Atomic fence admission (Dot 2026-12-20 03:16:40):
        // requesting a fence is a receiver write, so the
        // pause check, fence call, and proof recording
        // happen under one guard flock hold. A separate
        // paused-check-then-fence sequence would let a
        // pause commit land between check and call. While
        // paused the fence closure never runs (zero fence
        // calls); recording a proof issued before a pause
        // commit is `record_checkpoint_fenced`, local
        // evidence that unlocks no retry.
        let receiver_fence = receiver.clone();
        let result = guard.request_checkpoint_fence(
            &operation_id,
            approval_id,
            now,
            Duration::from_secs(5),
            move |dedup_id, fingerprint, attempt| {
                receiver_fence.fence(dedup_id, fingerprint, attempt)
            },
        );
        match result {
            Ok(()) => {}
            Err(e) if e.code == "CHECKPOINT_EFFECT_APPLIED" => {
                self.recovery_state = RecoveryState::Uncertain;
                return Err("CHECKPOINT_EFFECT_APPLIED".to_string());
            }
            Err(e) => return Err(e.code.to_string()),
        }
        self.recover_against_journal(guard)
    }

    /// Record-only counterpart of
    /// `confirm_checkpoint_no_dispatch` (Dot 2026-12-20
    /// 03:16:40): journal a fence proof that was already
    /// issued before a pause commit (or before a crash
    /// between the receiver fence and the journal write).
    /// Recording is local journal evidence — this makes
    /// zero receiver calls, so it stays available while
    /// the domain is paused, where the request path
    /// refuses. The proof must be a `NotAppliedFenced`
    /// bound to the exact dedup id and current
    /// fingerprint; the guard validates it and inserts
    /// the Fenced record binding the consumed approval
    /// (it stays spent). Recovery then reclassifies.
    /// Recording unlocks no dispatch by itself: while the
    /// domain is paused the guard still refuses
    /// `RECEIVER_DOMAIN_PAUSED`, and the recorded fence
    /// runs attempt 2 only after snapshot adjudication
    /// clears every conflict. Caller contract, same as
    /// `reconcile`: only authenticated evidence (an
    /// authenticated lookup against the configured
    /// receiver, or a receiver-signed proof) may be
    /// passed — the journal checks consistency, never
    /// authenticity.
    fn record_checkpoint_proof(
        &mut self,
        guard: &StateGuard,
        approval_id: &str,
        proof: ReconcileResolution,
        now: u64,
    ) -> Result<usize, String> {
        let record = self
            .find(approval_id)
            .ok_or_else(|| "APPROVAL_NOT_FOUND".to_string())?;
        if !record.consumed {
            return Err("CHECKPOINT_APPROVAL_NOT_CONSUMED".to_string());
        }
        let operation_id = record.operation_id.clone();
        match guard.journal_approval_ids() {
            Ok(Some(ids)) if !ids.iter().any(|seen| seen == approval_id) => {}
            Ok(_) => return Err("JOURNAL_UNCERTAIN".to_string()),
            Err(e) => return Err(e.code.to_string()),
        }
        guard
            .record_checkpoint_fenced(&operation_id, approval_id, proof, now)
            .map_err(|e| e.code.to_string())?;
        self.recover_against_journal(guard)
    }

    fn issue(
        &mut self,
        guard: &StateGuard,
        now: u64,
        operation_id: &str,
    ) -> Result<String, String> {
        if self.store_invalid {
            return Err("APPROVAL_STORE_INVALID".to_string());
        }
        let (version, payload) = match guard.load(now).map_err(|e| e.code.to_string())? {
            LoadOutcome::Current { version, payload } => (version, payload),
            LoadOutcome::RecoveredInterruptedCommit { .. } => {
                return Err("STATE_AMBIGUOUS_RECOVERED".to_string());
            }
        };
        self.next += 1;
        let approval_id = format!("appr-{}", self.next);
        self.records.push(ApprovalRecord {
            approval_id: approval_id.clone(),
            operation_id: operation_id.to_string(),
            action_hash: sha256_hex(&payload),
            approved_version: version,
            consumed: false,
        });
        if let Err(code) = self.persist() {
            self.records.pop();
            return Err(code.to_string());
        }
        Ok(approval_id)
    }

    fn find(&self, approval_id: &str) -> Option<&ApprovalRecord> {
        self.records.iter().find(|r| r.approval_id == approval_id)
    }

    /// Verify a record against the exact guard permit. Runs under
    /// the guard flock via the authorize hook, so the payload and
    /// version checked here are the ones the effect would run
    /// against.
    fn verify(record: &ApprovalRecord, permit: &DispatchPermit) -> Result<(), &'static str> {
        if record.consumed {
            return Err("APPROVAL_CONSUMED");
        }
        if record.operation_id != permit.operation_id {
            return Err("APPROVAL_OPERATION_MISMATCH");
        }
        if record.action_hash != sha256_hex(&permit.payload) {
            return Err("APPROVAL_ACTION_MISMATCH");
        }
        if record.approved_version != permit.version {
            return Err("APPROVAL_VERSION_MISMATCH");
        }
        Ok(())
    }
}

/// Supervisor-side dispatch into the fake receiver, gated by a
/// trusted approval record. The claimed operation id must match
/// the record before the guard is even consulted; the record is
/// then verified against the exact permit under the flock.
/// Returns the dedup id on exactly-one effect, or a refusal code
/// (zero effects) — never a live path.
/// Named test-only barriers for the restart matrix (Dot 22:35):
/// the parent kills the subprocess at an exact checkpoint, no
/// panic and no new dependency. Production wrapper passes none.
#[allow(dead_code)] // fake-receiver proof only; no grant reaches this yet
#[derive(Default)]
struct FakeBarriers {
    /// Inside the authorize hook, after verification,
    /// before the intent is journalled (the kill-before-
    /// commit window: both records still absent).
    after_verify: Option<Box<dyn FnOnce() + Send>>,
    /// In the effect thread, intent journalled Pending, before
    /// the receiver is called.
    before_effect: Option<Box<dyn FnOnce() + Send>>,
    /// In the effect thread, after the receiver effect is durable,
    /// before the guard journals `Resolved` (Dot 23:37 checkpoint:
    /// kill here, restart must read UNKNOWN).
    after_effect: Option<Box<dyn FnOnce() + Send>>,
}

#[allow(dead_code)] // fake-receiver proof only; no grant reaches this yet
fn supervisor_fake_dispatch_approved(
    guard: &StateGuard,
    approvals: &mut TrustedApprovals,
    approval_id: &str,
    claimed_operation_id: &str,
    now: u64,
    effect_timeout: Duration,
    receiver: Arc<FakeReceiver>,
) -> Result<String, String> {
    supervisor_fake_dispatch_approved_barrier(
        guard,
        approvals,
        approval_id,
        claimed_operation_id,
        now,
        effect_timeout,
        receiver,
        FakeBarriers::default(),
    )
}

#[allow(dead_code)] // fake-receiver proof only; no grant reaches this yet
#[allow(clippy::too_many_arguments)]
fn supervisor_fake_dispatch_approved_barrier(
    guard: &StateGuard,
    approvals: &mut TrustedApprovals,
    approval_id: &str,
    claimed_operation_id: &str,
    now: u64,
    effect_timeout: Duration,
    receiver: Arc<FakeReceiver>,
    barriers: FakeBarriers,
) -> Result<String, String> {
    let record = approvals
        .find(approval_id)
        .ok_or_else(|| "APPROVAL_NOT_FOUND".to_string())?;
    if record.operation_id != claimed_operation_id {
        return Err("APPROVAL_OPERATION_MISMATCH".to_string());
    }
    // Recovery gate (Dot 22:43 R1 + 22:59): only a healthy
    // startup recovery admits dispatch. Uncertain recovery
    // refuses even a fresh approval — journal uncertainty is
    // never overridden by approval freshness — with zero
    // receiver calls and nothing burned.
    match approvals.recovery_state {
        RecoveryState::Healthy => {}
        RecoveryState::NotRun => return Err("RECOVERY_NOT_RUN".to_string()),
        RecoveryState::InProgress => return Err("RECOVERY_IN_PROGRESS".to_string()),
        RecoveryState::Uncertain => return Err("JOURNAL_UNCERTAIN".to_string()),
    }
    // Snapshot the record for the authorize hook; the hook runs
    // under the guard flock against the exact permit.
    let snapshot = ApprovalRecord {
        approval_id: record.approval_id.clone(),
        operation_id: record.operation_id.clone(),
        action_hash: record.action_hash.clone(),
        approved_version: record.approved_version,
        consumed: record.consumed,
    };
    let operation_id = record.operation_id.clone();
    // The authorize hook verifies only (Dot 2026-12-20
    // 04:30:49): consumption's sole commit point is the
    // guard's journal write binding this approval id to
    // the Pending intent, and the guard refuses any
    // journal-borne approval before the hook runs. A crash
    // before that commit leaves both records absent and
    // the approval usable; a crash after it leaves the
    // approval spent by the journal, with the store flag
    // healed forward at recovery. A refusal before the
    // journal commit (UNKNOWN, rollback, mismatch) burns
    // nothing.
    let FakeBarriers {
        after_verify,
        before_effect,
        after_effect,
    } = barriers;
    // Baseline read before dispatch and bound into the
    // Pending journal commit (Dot 2026-12-20 06:47:04):
    // a seq observed after dispatch is never the
    // dispatch baseline. Read-only lookup, zero writes.
    let (baseline_generation, baseline_seq) = receiver.ledger_position();
    let result = guard.dispatch_guarded_authorized_with_baseline(
        now,
        &operation_id,
        Some(approval_id),
        effect_timeout,
        Some((&baseline_generation, baseline_seq)),
        move |permit| {
            TrustedApprovals::verify(&snapshot, permit)?;
            if let Some(barrier) = after_verify {
                barrier();
            }
            Ok(())
        },
        move |permit| {
            if let Some(barrier) = before_effect {
                barrier();
            }
            let applied = receiver.apply(permit);
            if applied.is_ok() {
                if let Some(barrier) = after_effect {
                    barrier();
                }
            }
            applied
        },
    );
    // Heal the cache from the journal, the commit point:
    // every journal-borne approval is spent, including on
    // UNKNOWN/timeout and on a commit error whose write
    // landed. If the journal cannot be read back, the
    // recovery gate closes — zero receiver calls until a
    // recovery verifies the journal (Dot 04:30:49).
    match guard.journal_approval_ids() {
        Ok(Some(ids)) => {
            let mut healed = false;
            for record in &mut approvals.records {
                if !record.consumed && ids.iter().any(|id| id == &record.approval_id) {
                    record.consumed = true;
                    healed = true;
                }
            }
            if healed && approvals.persist().is_err() {
                approvals.recovery_state = RecoveryState::Uncertain;
            }
        }
        Ok(None) => {}
        Err(_) => {
            approvals.recovery_state = RecoveryState::Uncertain;
        }
    }
    match result {
        Ok((permit, ())) => Ok(permit.dedup_id),
        Err(e) => Err(e.code().to_string()),
    }
}

const ALLOWED_GRANTS: &[&str] = &[
    "sandboxProbe",
    "fixtureReplay",
    "benchmark",
    "browserStages",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SupervisorErrorCode {
    RootForbidden,
    InvalidArgs,
    InvalidGrant,
    InputTimeout,
    InputTooLarge,
    MalformedInput,
    GrantMismatch,
    SetupFailed,
    SpawnFailed,
    WriteFailed,
    WorkerTimeout,
    ResponseTooLarge,
    MalformedResponse,
    IdMismatch,
    UnsafeResult,
    SandboxFailed,
    ResourceLimit,
    NetworkBlocked,
    ExecutionFailed,
    WorkerFailed,
}

impl SupervisorErrorCode {
    fn as_str(self) -> &'static str {
        match self {
            Self::RootForbidden => "ROOT_FORBIDDEN",
            Self::InvalidArgs => "INVALID_ARGS",
            Self::InvalidGrant => "INVALID_GRANT",
            Self::InputTimeout => "INPUT_TIMEOUT",
            Self::InputTooLarge => "INPUT_TOO_LARGE",
            Self::MalformedInput => "MALFORMED_INPUT",
            Self::GrantMismatch => "GRANT_MISMATCH",
            Self::SetupFailed => "SETUP_FAILED",
            Self::SpawnFailed => "SPAWN_FAILED",
            Self::WriteFailed => "WRITE_FAILED",
            Self::WorkerTimeout => "WORKER_TIMEOUT",
            Self::ResponseTooLarge => "RESPONSE_TOO_LARGE",
            Self::MalformedResponse => "MALFORMED_RESPONSE",
            Self::IdMismatch => "ID_MISMATCH",
            Self::UnsafeResult => "UNSAFE_RESULT",
            Self::SandboxFailed => "SANDBOX_FAILED",
            Self::ResourceLimit => "RESOURCE_LIMIT",
            Self::NetworkBlocked => "NETWORK_BLOCKED",
            Self::ExecutionFailed => "EXECUTION_FAILED",
            Self::WorkerFailed => "WORKER_FAILED",
        }
    }

    fn static_message(self) -> &'static str {
        match self {
            Self::RootForbidden => "Refusing to run supervisor as root",
            Self::InvalidArgs => "Invalid supervisor CLI arguments",
            Self::InvalidGrant => "Unsupported supervisor grant",
            Self::InputTimeout => "Timed out reading host request",
            Self::InputTooLarge => "Host request exceeded 64 KiB limit",
            Self::MalformedInput => "Malformed host request",
            Self::GrantMismatch => "Request op does not match supervisor grant",
            Self::SetupFailed => "Failed to initialize private supervisor environment",
            Self::SpawnFailed => "Failed to spawn restricted worker",
            Self::WriteFailed => "Failed to deliver request to worker",
            Self::WorkerTimeout => "Worker exceeded stage deadline",
            Self::ResponseTooLarge => "Worker response exceeded 64 KiB limit",
            Self::MalformedResponse => "Worker returned malformed response",
            Self::IdMismatch => "Worker response id or op mismatch",
            Self::UnsafeResult => "Worker result failed numeric/boolean/null validation",
            Self::SandboxFailed => "Chrome sandbox verification failed",
            Self::ResourceLimit => "Worker resource limit exceeded",
            Self::NetworkBlocked => "Worker network access blocked",
            Self::ExecutionFailed => "Worker execution failed",
            Self::WorkerFailed => "Worker reported failure",
        }
    }

    fn from_worker_code(code: &str) -> Self {
        match code {
            "ROOT_FORBIDDEN" => Self::RootForbidden,
            "MALFORMED_INPUT" | "UNKNOWN_FIELD" | "INVALID_OP" => Self::MalformedInput,
            "GRANT_DENIED" => Self::GrantMismatch,
            "TIMEOUT" => Self::WorkerTimeout,
            "RESOURCE_LIMIT" => Self::ResourceLimit,
            "SANDBOX_FAILED" => Self::SandboxFailed,
            "NETWORK_BLOCKED" => Self::NetworkBlocked,
            "EXECUTION_FAILED" => Self::ExecutionFailed,
            _ => Self::WorkerFailed,
        }
    }
}

#[derive(Debug)]
struct SupervisorError {
    code: SupervisorErrorCode,
}

impl SupervisorError {
    fn new(code: SupervisorErrorCode) -> Self {
        Self { code }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostRequest {
    id: String,
    op: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerErrorPayload {
    code: String,
    #[allow(dead_code)]
    message: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerResponse {
    ok: bool,
    id: Option<String>,
    op: Option<String>,
    result: Option<Value>,
    error: Option<WorkerErrorPayload>,
}

struct ChildGuard {
    child: Option<Child>,
}

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn wait_bounded(&mut self, timeout_ms: u64) -> Result<bool, SupervisorError> {
        let Some(child) = self.child.as_mut() else {
            return Ok(false);
        };
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    self.child = None;
                    return Ok(status.success());
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        self.child = None;
                        return Err(SupervisorError::new(SupervisorErrorCode::WorkerTimeout));
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    self.child = None;
                    return Err(SupervisorError::new(SupervisorErrorCode::WorkerFailed));
                }
            }
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn main() -> ExitCode {
    let mut grant_out: Option<&'static str> = None;
    let mut req_id_out: Option<String> = None;

    match run(&mut grant_out, &mut req_id_out) {
        Ok(payload) => {
            write_stdout_json(&payload);
            ExitCode::SUCCESS
        }
        Err(err) => {
            let payload = build_error_payload(err.code, req_id_out.as_deref(), grant_out);
            write_stdout_json(&payload);
            ExitCode::FAILURE
        }
    }
}

fn run(
    grant_out: &mut Option<&'static str>,
    req_id_out: &mut Option<String>,
) -> Result<Value, SupervisorError> {
    if unsafe { libc::getuid() == 0 || libc::geteuid() == 0 } {
        return Err(SupervisorError::new(SupervisorErrorCode::RootForbidden));
    }

    let grant = parse_grant_args()?;
    *grant_out = Some(grant);

    let raw_stdin = read_bounded_fd(
        libc::STDIN_FILENO,
        MAX_MESSAGE_BYTES,
        INPUT_DEADLINE_MS,
        SupervisorErrorCode::InputTimeout,
        SupervisorErrorCode::InputTooLarge,
        SupervisorErrorCode::MalformedInput,
    )?;

    let req = parse_and_validate_request(&raw_stdin, grant)?;
    *req_id_out = Some(req.id.clone());

    let private_dir = tempfile::Builder::new()
        .prefix("nexus-sup-")
        .tempdir()
        .map_err(|_| SupervisorError::new(SupervisorErrorCode::SetupFailed))?;

    let (sup_to_worker_write, worker_read) =
        UnixStream::pair().map_err(|_| SupervisorError::new(SupervisorErrorCode::SetupFailed))?;
    let (sup_from_worker_read, worker_write) =
        UnixStream::pair().map_err(|_| SupervisorError::new(SupervisorErrorCode::SetupFailed))?;

    let worker_in_fd = worker_read.as_raw_fd();
    let worker_out_fd = worker_write.as_raw_fd();

    let mut cmd = Command::new(WORKER_BIN);
    cmd.arg("--worker")
        .arg(grant)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .current_dir(private_dir.path())
        .env_clear()
        .env(
            "PATH",
            "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
        )
        .env("HOME", private_dir.path())
        .env("TMPDIR", private_dir.path());

    unsafe {
        cmd.pre_exec(move || {
            let hi_in = libc::fcntl(worker_in_fd, libc::F_DUPFD_CLOEXEC, 10);
            if hi_in < 0 {
                return Err(io::Error::last_os_error());
            }
            let hi_out = libc::fcntl(worker_out_fd, libc::F_DUPFD_CLOEXEC, 10);
            if hi_out < 0 {
                let err = io::Error::last_os_error();
                libc::close(hi_in);
                return Err(err);
            }
            if libc::dup2(hi_in, WORKER_INPUT_FD) < 0 {
                let err = io::Error::last_os_error();
                libc::close(hi_in);
                libc::close(hi_out);
                return Err(err);
            }
            if libc::dup2(hi_out, WORKER_OUTPUT_FD) < 0 {
                let err = io::Error::last_os_error();
                libc::close(hi_in);
                libc::close(hi_out);
                return Err(err);
            }
            let raw_max = libc::sysconf(libc::_SC_OPEN_MAX);
            let max_fd = if raw_max > 5 {
                (raw_max as i64).min(65_536) as RawFd
            } else {
                1024
            };
            for fd in 5..max_fd {
                libc::close(fd);
            }
            Ok(())
        });
    }

    let child = cmd
        .spawn()
        .map_err(|_| SupervisorError::new(SupervisorErrorCode::SpawnFailed))?;
    let mut child_guard = ChildGuard::new(child);

    // Drop child-side socket ends in parent so EOF works on close/exit.
    drop(worker_read);
    drop(worker_write);

    let serialized_req = serde_json::to_vec(&json!({
        "id": req.id,
        "op": req.op,
    }))
    .map_err(|_| SupervisorError::new(SupervisorErrorCode::MalformedInput))?;
    if serialized_req.len() > MAX_MESSAGE_BYTES {
        return Err(SupervisorError::new(SupervisorErrorCode::InputTooLarge));
    }

    {
        let mut writer = sup_to_worker_write;
        writer
            .write_all(&serialized_req)
            .map_err(|_| SupervisorError::new(SupervisorErrorCode::WriteFailed))?;
        writer
            .flush()
            .map_err(|_| SupervisorError::new(SupervisorErrorCode::WriteFailed))?;
        let _ = writer.shutdown(Shutdown::Write);
    }

    let raw_resp = read_bounded_fd(
        sup_from_worker_read.as_raw_fd(),
        MAX_MESSAGE_BYTES,
        stage_deadline_ms(grant),
        SupervisorErrorCode::WorkerTimeout,
        SupervisorErrorCode::ResponseTooLarge,
        SupervisorErrorCode::MalformedResponse,
    )?;
    drop(sup_from_worker_read);

    let exit_ok = child_guard.wait_bounded(CHILD_EXIT_GRACE_MS)?;
    validate_worker_response(&raw_resp, &req.id, grant, exit_ok)
}

fn parse_grant_args() -> Result<&'static str, SupervisorError> {
    let args: Vec<String> = env::args().collect();
    if args.len() != 3 || args[1] != "--grant" {
        return Err(SupervisorError::new(SupervisorErrorCode::InvalidArgs));
    }
    ALLOWED_GRANTS
        .iter()
        .copied()
        .find(|allowed| *allowed == args[2])
        .ok_or_else(|| SupervisorError::new(SupervisorErrorCode::InvalidGrant))
}

fn stage_deadline_ms(grant: &str) -> u64 {
    match grant {
        "sandboxProbe" => 15_000,
        "fixtureReplay" => 30_000,
        "browserStages" => 45_000,
        "benchmark" => 60_000,
        _ => 30_000,
    }
}

fn build_error_payload(
    code: SupervisorErrorCode,
    req_id_out: Option<&str>,
    grant_out: Option<&str>,
) -> Value {
    let safe_id = req_id_out
        .filter(|s| *s == HOST_ID)
        .map(Value::from)
        .unwrap_or(Value::Null);
    let safe_op = grant_out.map(Value::from).unwrap_or(Value::Null);
    json!({
        "ok": false,
        "id": safe_id,
        "op": safe_op,
        "error": {
            "code": code.as_str(),
            "message": code.static_message(),
        }
    })
}

fn is_empty_result(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(arr) => arr.is_empty(),
        Value::Object(map) => map.is_empty(),
        _ => false,
    }
}

fn is_forbidden_prop_key(key: &str) -> bool {
    matches!(key, "__proto__" | "constructor" | "prototype")
}

fn is_numeric_or_boolean_or_null_tree(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(_) => true,
        Value::Number(n) => n.is_f64() || n.is_i64() || n.is_u64(),
        Value::Array(arr) => arr.iter().all(is_numeric_or_boolean_or_null_tree),
        Value::Object(map) => map
            .iter()
            .all(|(k, v)| !is_forbidden_prop_key(k) && is_numeric_or_boolean_or_null_tree(v)),
        Value::String(_) => false,
    }
}

fn parse_and_validate_request(raw: &[u8], grant: &str) -> Result<HostRequest, SupervisorError> {
    if raw.is_empty() || raw.len() > MAX_MESSAGE_BYTES {
        let code = if raw.len() > MAX_MESSAGE_BYTES {
            SupervisorErrorCode::InputTooLarge
        } else {
            SupervisorErrorCode::MalformedInput
        };
        return Err(SupervisorError::new(code));
    }

    let text = std::str::from_utf8(raw)
        .map_err(|_| SupervisorError::new(SupervisorErrorCode::MalformedInput))?
        .trim();
    if text.is_empty() || text.contains('\n') || text.contains('\r') {
        return Err(SupervisorError::new(SupervisorErrorCode::MalformedInput));
    }

    let req: HostRequest = serde_json::from_str(text)
        .map_err(|_| SupervisorError::new(SupervisorErrorCode::MalformedInput))?;

    if req.id != HOST_ID {
        return Err(SupervisorError::new(SupervisorErrorCode::MalformedInput));
    }
    if req.op != grant {
        return Err(SupervisorError::new(SupervisorErrorCode::GrantMismatch));
    }

    Ok(req)
}

fn validate_worker_response(
    raw: &[u8],
    expected_id: &str,
    expected_op: &str,
    exit_ok: bool,
) -> Result<Value, SupervisorError> {
    if raw.is_empty() {
        return Err(SupervisorError::new(SupervisorErrorCode::MalformedResponse));
    }
    if raw.len() > MAX_MESSAGE_BYTES {
        return Err(SupervisorError::new(SupervisorErrorCode::ResponseTooLarge));
    }

    let text = std::str::from_utf8(raw)
        .map_err(|_| SupervisorError::new(SupervisorErrorCode::MalformedResponse))?
        .trim();
    if text.is_empty() || text.contains('\n') || text.contains('\r') {
        return Err(SupervisorError::new(SupervisorErrorCode::MalformedResponse));
    }

    let resp: WorkerResponse = serde_json::from_str(text)
        .map_err(|_| SupervisorError::new(SupervisorErrorCode::MalformedResponse))?;

    if !resp.ok {
        if let Some(id) = resp.id.as_deref() {
            if id != expected_id {
                return Err(SupervisorError::new(SupervisorErrorCode::IdMismatch));
            }
        }
        if let Some(op) = resp.op.as_deref() {
            if op != expected_op {
                return Err(SupervisorError::new(SupervisorErrorCode::IdMismatch));
            }
        }
        let code = resp
            .error
            .as_ref()
            .map(|e| SupervisorErrorCode::from_worker_code(&e.code))
            .unwrap_or(SupervisorErrorCode::WorkerFailed);
        return Err(SupervisorError::new(code));
    }

    if !exit_ok {
        return Err(SupervisorError::new(SupervisorErrorCode::WorkerFailed));
    }
    if resp.id.as_deref() != Some(expected_id) || resp.op.as_deref() != Some(expected_op) {
        return Err(SupervisorError::new(SupervisorErrorCode::IdMismatch));
    }
    if resp.error.is_some() {
        return Err(SupervisorError::new(SupervisorErrorCode::MalformedResponse));
    }

    let result = resp
        .result
        .ok_or_else(|| SupervisorError::new(SupervisorErrorCode::MalformedResponse))?;

    if !is_numeric_or_boolean_or_null_tree(&result) {
        return Err(SupervisorError::new(SupervisorErrorCode::UnsafeResult));
    }

    if matches!(expected_op, "benchmark" | "browserStages")
        && result.get("passed").and_then(Value::as_bool) != Some(true)
    {
        return Err(SupervisorError::new(SupervisorErrorCode::WorkerFailed));
    }

    if is_empty_result(&result) {
        return Err(SupervisorError::new(SupervisorErrorCode::MalformedResponse));
    }

    Ok(json!({
        "ok": true,
        "id": expected_id,
        "op": expected_op,
        "result": result,
    }))
}

fn read_bounded_fd(
    fd: RawFd,
    max_bytes: usize,
    timeout_ms: u64,
    timeout_code: SupervisorErrorCode,
    too_large_code: SupervisorErrorCode,
    io_code: SupervisorErrorCode,
) -> Result<Vec<u8>, SupervisorError> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut out = Vec::with_capacity(512);
    let mut chunk = [0u8; 4096];

    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(SupervisorError::new(timeout_code));
        }
        let rem_ms = deadline
            .saturating_duration_since(now)
            .as_millis()
            .min(i32::MAX as u128) as i32;

        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let poll_rc = unsafe { libc::poll(&mut pfd, 1, rem_ms) };
        if poll_rc < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(SupervisorError::new(io_code));
        }
        if poll_rc == 0 {
            return Err(SupervisorError::new(timeout_code));
        }

        if (pfd.revents & (libc::POLLIN | libc::POLLHUP)) != 0 {
            let n = unsafe { libc::read(fd, chunk.as_mut_ptr() as *mut libc::c_void, chunk.len()) };
            if n < 0 {
                let err = io::Error::last_os_error();
                match err.raw_os_error() {
                    Some(libc::EINTR) | Some(libc::EAGAIN) => continue,
                    _ => return Err(SupervisorError::new(io_code)),
                }
            }
            if n == 0 {
                break;
            }
            let n_usize = n as usize;
            if out.len().saturating_add(n_usize) > max_bytes {
                return Err(SupervisorError::new(too_large_code));
            }
            out.extend_from_slice(&chunk[..n_usize]);
        } else if (pfd.revents & (libc::POLLERR | libc::POLLNVAL)) != 0 {
            return Err(SupervisorError::new(io_code));
        }
    }

    Ok(out)
}

fn write_stdout_json(payload: &Value) {
    let serialized = serde_json::to_string(payload).unwrap_or_else(|_| {
        "{\"ok\":false,\"id\":null,\"op\":null,\"error\":{\"code\":\"INTERNAL_ERROR\",\"message\":\"Serialization error\"}}".to_string()
    });
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{serialized}");
    let _ = out.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_nonmatching_id_without_echo() {
        for bad_id in ["", "other", "host-1", "HOST"] {
            let raw = serde_json::to_vec(&json!({
                "id": bad_id,
                "op": "benchmark",
            }))
            .unwrap();
            let err = parse_and_validate_request(&raw, "benchmark")
                .err()
                .expect("expected rejection");
            assert_eq!(err.code, SupervisorErrorCode::MalformedInput);

            let payload = build_error_payload(err.code, Some(bad_id), Some("benchmark"));
            assert_eq!(payload["id"], Value::Null);
            let serialized = serde_json::to_string(&payload).unwrap();
            if !bad_id.is_empty() {
                assert!(!serialized.contains(bad_id));
            }
        }
    }

    #[test]
    fn rejects_grant_mismatch() {
        let raw = br#"{"id":"host","op":"sandboxProbe"}"#;
        let err = parse_and_validate_request(raw, "benchmark")
            .err()
            .expect("expected rejection");
        assert_eq!(err.code, SupervisorErrorCode::GrantMismatch);
    }

    #[test]
    fn rejects_unknown_fields() {
        let req_raw = br#"{"id":"host","op":"benchmark","extra":1}"#;
        let req_err = parse_and_validate_request(req_raw, "benchmark")
            .err()
            .expect("expected rejection");
        assert_eq!(req_err.code, SupervisorErrorCode::MalformedInput);

        let resp_raw =
            br#"{"ok":true,"id":"host","op":"benchmark","result":{"passed":true},"extra":1}"#;
        let resp_err = validate_worker_response(resp_raw, "host", "benchmark", true).unwrap_err();
        assert_eq!(resp_err.code, SupervisorErrorCode::MalformedResponse);
    }

    #[test]
    fn rejects_failed_and_absent_passed() {
        for op in ["benchmark", "browserStages"] {
            let failed_raw = serde_json::to_vec(&json!({
                "ok": true,
                "id": "host",
                "op": op,
                "result": { "passed": false, "totalMs": 10 }
            }))
            .unwrap();
            let failed_err = validate_worker_response(&failed_raw, "host", op, true).unwrap_err();
            assert_eq!(failed_err.code, SupervisorErrorCode::WorkerFailed);

            let absent_raw = serde_json::to_vec(&json!({
                "ok": true,
                "id": "host",
                "op": op,
                "result": { "totalMs": 10 }
            }))
            .unwrap();
            let absent_err = validate_worker_response(&absent_raw, "host", op, true).unwrap_err();
            assert_eq!(absent_err.code, SupervisorErrorCode::WorkerFailed);
        }
    }

    #[test]
    fn rejects_empty_results_fail_closed() {
        for (op, result, expected) in [
            (
                "sandboxProbe",
                json!({}),
                SupervisorErrorCode::MalformedResponse,
            ),
            (
                "sandboxProbe",
                Value::Null,
                SupervisorErrorCode::MalformedResponse,
            ),
            (
                "fixtureReplay",
                json!([]),
                SupervisorErrorCode::MalformedResponse,
            ),
            ("benchmark", json!({}), SupervisorErrorCode::WorkerFailed),
            (
                "browserStages",
                Value::Null,
                SupervisorErrorCode::MalformedResponse,
            ),
        ] {
            let raw = serde_json::to_vec(&json!({
                "ok": true,
                "id": "host",
                "op": op,
                "result": result
            }))
            .unwrap();
            let err = validate_worker_response(&raw, "host", op, true).unwrap_err();
            assert_eq!(err.code, expected);
        }
    }

    #[test]
    fn accepts_valid_numeric_success() {
        let req_raw = br#"{"id":"host","op":"benchmark"}"#;
        let req = parse_and_validate_request(req_raw, "benchmark").unwrap();
        assert_eq!(req.id, "host");
        assert_eq!(req.op, "benchmark");

        let resp_raw = br#"{"ok":true,"id":"host","op":"benchmark","result":{"passed":true,"durationMs":12.5,"count":3}}"#;
        let resp = validate_worker_response(resp_raw, "host", "benchmark", true).unwrap();
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["id"], "host");
        assert_eq!(resp["op"], "benchmark");
        assert_eq!(resp["result"]["passed"], true);
        assert_eq!(resp["result"]["durationMs"], 12.5);
        assert_eq!(resp["result"]["count"], 3);
    }

    // --- Supervisor fake-receiver dispatch (Dot 2026-12-19):
    // trusted approval record required (a caller string id is not
    // approval); NotApplied only via receiver fence; a negative
    // lookup keeps UNKNOWN and a late apply resolves by receipt.
    // Fake only; no grant reaches this path.
    fn fake_guard(dir: &tempfile::TempDir) -> StateGuard {
        let state_dir = dir.path().join("agent-state");
        let counter_dir = dir.path().join("supervisor");
        std::fs::create_dir_all(&state_dir).unwrap();
        std::fs::create_dir_all(&counter_dir).unwrap();
        StateGuard::new(
            b"test-key-0123456789-0123456789ab".to_vec(),
            "ledger",
            state_dir.join("ledger.state"),
            counter_dir.join("ledger.counter"),
        )
        .unwrap()
        .with_trust_domain(
            "receiver:ledger|ledger:main|fence:main",
            "fake-authority",
            "fake-gen-1",
        )
        .unwrap()
        .with_freshness_anchor(counter_dir.join("ledger.anchor"))
        .unwrap()
    }

    #[test]
    fn supervisor_fake_valid_one_distinct_second_resolved_retry_zero() {
        let dir = tempfile::tempdir().unwrap();
        let guard = fake_guard(&dir);
        guard.commit(b"balance=90", 9_999_999_999).unwrap();
        let receiver = Arc::new(FakeReceiver::new(0));
        let mut approvals = TrustedApprovals::new();
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        let timeout = Duration::from_secs(5);
        let appr1 = approvals.issue(&guard, 1_000, "op-1").unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr1,
                "op-1",
                1_000,
                timeout,
                receiver.clone()
            )
            .unwrap(),
            "ledger:op-1"
        );
        // Distinct approved operation at the same version: second
        // effect, not collapsed into the first.
        let appr2 = approvals.issue(&guard, 1_000, "op-2").unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr2,
                "op-2",
                1_000,
                timeout,
                receiver.clone()
            )
            .unwrap(),
            "ledger:op-2"
        );
        // Consumed approval reuse: refusal, zero new effects.
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr1,
                "op-1",
                1_000,
                timeout,
                receiver.clone()
            )
            .unwrap_err(),
            "APPROVAL_CONSUMED"
        );
        assert_eq!(receiver.applied_count(), 2);
        assert_eq!(receiver.apply_calls(), 2);
    }

    #[test]
    fn supervisor_fake_caller_string_without_approval_dispatches_zero() {
        // Dot 21:36: the caller's string ID is not itself approval.
        let dir = tempfile::tempdir().unwrap();
        let guard = fake_guard(&dir);
        guard.commit(b"v1", 9_999_999_999).unwrap();
        let receiver = Arc::new(FakeReceiver::new(0));
        let mut approvals = TrustedApprovals::new();
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        let timeout = Duration::from_secs(5);
        // No approval record at all.
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                "appr-999",
                "op-1",
                1_000,
                timeout,
                receiver.clone()
            )
            .unwrap_err(),
            "APPROVAL_NOT_FOUND"
        );
        // Approval for op-1 claimed as op-2.
        let appr1 = approvals.issue(&guard, 1_000, "op-1").unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr1,
                "op-2",
                1_000,
                timeout,
                receiver.clone()
            )
            .unwrap_err(),
            "APPROVAL_OPERATION_MISMATCH"
        );
        assert_eq!(receiver.applied_count(), 0);
        assert_eq!(receiver.apply_calls(), 0);
    }

    #[test]
    fn supervisor_fake_approval_action_mismatch_dispatches_zero() {
        // Approval binds the exact action: state moved after
        // issuance, so the approved action no longer matches.
        let dir = tempfile::tempdir().unwrap();
        let guard = fake_guard(&dir);
        guard.commit(b"pay=100", 9_999_999_999).unwrap();
        let receiver = Arc::new(FakeReceiver::new(0));
        let mut approvals = TrustedApprovals::new();
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        let appr = approvals.issue(&guard, 1_000, "op-1").unwrap();
        guard.commit(b"pay=999", 9_999_999_999).unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone()
            )
            .unwrap_err(),
            "APPROVAL_ACTION_MISMATCH"
        );
        assert_eq!(receiver.applied_count(), 0);
        assert_eq!(receiver.apply_calls(), 0);
        // Refusal left no UNKNOWN behind: a fresh approval for the
        // current action dispatches exactly once.
        let appr2 = approvals.issue(&guard, 1_000, "op-1").unwrap();
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            &appr2,
            "op-1",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        assert_eq!(receiver.applied_count(), 1);
        assert_eq!(receiver.apply_calls(), 1);
    }

    #[test]
    fn supervisor_fake_refusals_dispatch_zero() {
        let dir = tempfile::tempdir().unwrap();
        let guard = fake_guard(&dir);
        let state_path = dir.path().join("agent-state/ledger.state");
        guard.commit(b"v1", 9_999_999_999).unwrap();
        let old = std::fs::read(&state_path).unwrap();
        guard.commit(b"v2", 9_999_999_999).unwrap();
        std::fs::write(&state_path, old).unwrap(); // rollback
        let receiver = Arc::new(FakeReceiver::new(0));
        let mut approvals = TrustedApprovals::new();
        // Issuance itself refuses non-Current state.
        assert_eq!(
            approvals.issue(&guard, 1_000, "op-1").unwrap_err(),
            "STATE_ROLLBACK"
        );
        assert_eq!(receiver.applied_count(), 0);
        assert_eq!(receiver.apply_calls(), 0);
    }

    #[test]
    fn supervisor_fake_late_apply_negative_lookup_unknown_then_receipt_resolves() {
        // Dot 21:36 exact test: receiver stalls past the timeout,
        // a negative lookup must keep UNKNOWN with zero resends,
        // the stalled attempt then late-applies, and an
        // authoritative receipt resolves it. Total effect: 1.
        // The 100 ms bound proves writer progress, not worker
        // cancellation: the detached attempt still lands.
        let dir = tempfile::tempdir().unwrap();
        let guard = fake_guard(&dir);
        guard.commit(b"v1", 9_999_999_999).unwrap();
        let receiver = Arc::new(FakeReceiver::new(600));
        let mut approvals = TrustedApprovals::new();
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        let appr = approvals.issue(&guard, 1_000, "op-1").unwrap();
        let started = Instant::now();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr,
                "op-1",
                1_000,
                Duration::from_millis(100),
                receiver.clone()
            )
            .unwrap_err(),
            "EFFECT_TIMEOUT_UNKNOWN"
        );
        assert!(started.elapsed() < Duration::from_millis(500));
        // Writer lock released despite the stalled receiver.
        assert_eq!(guard.commit(b"v1", 9_999_999_999).unwrap(), 2);
        // Negative lookup while the attempt is still in flight:
        // ledger empty is not NotApplied.
        assert!(receiver.lookup("ledger:op-1").is_none());
        assert_eq!(
            guard
                .reconcile(
                    "op-1",
                    nexus::state_integrity::ReconcileResolution::NegativeLookup
                )
                .unwrap_err()
                .code,
            "EVIDENCE_INSUFFICIENT_NOT_FENCED"
        );
        // Resend refused, zero new dispatches.
        let appr2 = approvals.issue(&guard, 1_000, "op-1").unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr2,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone()
            )
            .unwrap_err(),
            "OPERATION_UNKNOWN"
        );
        assert_eq!(receiver.apply_calls(), 1);
        // The stalled attempt late-applies exactly once (the worker
        // was never cancelled by the timeout).
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(receiver.applied_count(), 1);
        // Authoritative receipt resolves UNKNOWN without dispatch.
        let receipt = receiver.lookup("ledger:op-1").expect("receipt present");
        guard.reconcile("op-1", receipt).unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr2,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone()
            )
            .unwrap_err(),
            "OPERATION_CONFLICT" // state advanced to v2; still zero effects
        );
        assert_eq!(receiver.applied_count(), 1);
        assert_eq!(receiver.apply_calls(), 1);
    }

    #[test]
    fn supervisor_fake_fenced_not_applied_fresh_attempt_late_old_rejected() {
        // Fence path: the receiver invalidates attempt 1 before it
        // lands, so NotApplied is guaranteed; a fresh attempt 2
        // applies once and the late attempt 1 is rejected.
        let dir = tempfile::tempdir().unwrap();
        let guard = fake_guard(&dir);
        guard.commit(b"v1", 9_999_999_999).unwrap();
        let receiver = Arc::new(FakeReceiver::new(600));
        let mut approvals = TrustedApprovals::new();
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        let appr = approvals.issue(&guard, 1_000, "op-1").unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr,
                "op-1",
                1_000,
                Duration::from_millis(100),
                receiver.clone()
            )
            .unwrap_err(),
            "EFFECT_TIMEOUT_UNKNOWN"
        );
        // Receiver fences attempt 1: it can never apply now.
        let (dedup_id, fingerprint, attempt) = guard.unresolved_attempt("op-1").unwrap().unwrap();
        assert_eq!(attempt, 1);
        let evidence = receiver.fence(&dedup_id, &fingerprint, attempt);
        guard.reconcile("op-1", evidence).unwrap();
        // Fresh dispatch runs as attempt 2, exactly one effect.
        receiver.set_stall(0);
        let appr2 = approvals.issue(&guard, 1_000, "op-1").unwrap();
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            &appr2,
            "op-1",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        assert_eq!(receiver.applied_count(), 1);
        assert_eq!(receiver.applied_attempts(), vec![2]);
        // Late attempt 1 arrives and is rejected by the fence.
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(receiver.applied_count(), 1);
        assert_eq!(receiver.fenced_rejects(), 1);
        assert_eq!(receiver.apply_calls(), 2);
    }

    // --- Restart check (Dot 2026-12-19 22:07): stop the fake
    // supervisor subprocess exactly after the receiver has durably
    // recorded a fence but before the supervisor saved `Fenced`.
    // Restart must read UNKNOWN with zero dispatch until the
    // matching fence is re-derived from the receiver; an effect
    // that landed before the fence answers with the original
    // receipt (Applied), never NotAppliedFenced; and the same
    // approval record, reloaded from its durable store, stays
    // consumed — a fence stops the old attempt, it is not new
    // permission.
    fn fake_guard_at(root: &std::path::Path) -> StateGuard {
        let state_dir = root.join("agent-state");
        let counter_dir = root.join("supervisor");
        std::fs::create_dir_all(&state_dir).unwrap();
        std::fs::create_dir_all(&counter_dir).unwrap();
        StateGuard::new(
            b"test-key-0123456789-0123456789ab".to_vec(),
            "ledger",
            state_dir.join("ledger.state"),
            counter_dir.join("ledger.counter"),
        )
        .unwrap()
        .with_trust_domain(
            "receiver:ledger|ledger:main|fence:main",
            "fake-authority",
            "fake-gen-1",
        )
        .unwrap()
        .with_freshness_anchor(counter_dir.join("ledger.anchor"))
        .unwrap()
    }

    fn fake_guard_at_gen(root: &std::path::Path, generation: &str) -> StateGuard {
        let state_dir = root.join("agent-state");
        let counter_dir = root.join("supervisor");
        std::fs::create_dir_all(&state_dir).unwrap();
        std::fs::create_dir_all(&counter_dir).unwrap();
        StateGuard::new(
            b"test-key-0123456789-0123456789ab".to_vec(),
            "ledger",
            state_dir.join("ledger.state"),
            counter_dir.join("ledger.counter"),
        )
        .unwrap()
        .with_trust_domain(
            "receiver:ledger|ledger:main|fence:main",
            "fake-authority",
            generation,
        )
        .unwrap()
        .with_freshness_anchor(counter_dir.join("ledger.anchor"))
        .unwrap()
    }

    /// Construct the legacy consumed-but-absent state the
    /// journal-sole-commit-point design can no longer
    /// produce by crash: a store flag burned with no
    /// journal record (legacy store, or journal deleted
    /// after the fact). Recovery must still treat it as
    /// ambiguous and never revive it.
    fn burn_approval_legacy(root: &std::path::Path, approval_id: &str) {
        let mut approvals = TrustedApprovals::open(
            root.join("approvals.json"),
            b"test-key-0123456789-0123456789ab".to_vec(),
        );
        let record = approvals
            .records
            .iter_mut()
            .find(|r| r.approval_id == approval_id)
            .expect("approval exists");
        assert!(!record.consumed);
        record.consumed = true;
        approvals.persist().unwrap();
    }

    fn spawn_restart_child(test_name: &str, env_key: &str, root: &std::path::Path) -> Child {
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test_name, "--nocapture"])
            .env(env_key, root)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    fn kill_child_at_marker(child: &mut Child, marker: &std::path::Path) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !marker.exists() {
            assert!(Instant::now() < deadline, "child never reached marker");
            assert!(
                child.try_wait().unwrap().is_none(),
                "child exited before marker"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn supervisor_fake_restart_fence_durable_unknown_then_refence() {
        if let Ok(root) = std::env::var("NEXUS_FAKE_RESTART_FENCE_DIR") {
            // Child phase: dispatch stalls into UNKNOWN, receiver
            // durably fences attempt 1, then the process is killed
            // before reconcile ever saves `Fenced`.
            let root = std::path::PathBuf::from(root);
            let guard = fake_guard_at(&root);
            guard.commit(b"v1", 9_999_999_999).unwrap();
            let receiver = Arc::new(FakeReceiver::open(root.join("receiver.json"), 60_000));
            let mut approvals = TrustedApprovals::open(
                root.join("approvals.json"),
                b"test-key-0123456789-0123456789ab".to_vec(),
            );
            assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
            let appr = approvals.issue(&guard, 1_000, "op-1").unwrap();
            assert_eq!(appr, "appr-1");
            assert_eq!(
                supervisor_fake_dispatch_approved(
                    &guard,
                    &mut approvals,
                    &appr,
                    "op-1",
                    1_000,
                    Duration::from_millis(100),
                    receiver.clone(),
                )
                .unwrap_err(),
                "EFFECT_TIMEOUT_UNKNOWN"
            );
            let (dedup_id, fingerprint, attempt) =
                guard.unresolved_attempt("op-1").unwrap().unwrap();
            assert_eq!(attempt, 1);
            let evidence = receiver.fence(&dedup_id, &fingerprint, attempt);
            assert!(matches!(
                evidence,
                ReconcileResolution::NotAppliedFenced { .. }
            ));
            // Fence is durable at the receiver; `Fenced` is NOT
            // saved in the supervisor journal. Die here.
            std::fs::write(root.join("fence-recorded"), b"1").unwrap();
            std::thread::sleep(Duration::from_secs(120));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let mut child = spawn_restart_child(
            "tests::supervisor_fake_restart_fence_durable_unknown_then_refence",
            "NEXUS_FAKE_RESTART_FENCE_DIR",
            &root,
        );
        kill_child_at_marker(&mut child, &root.join("fence-recorded"));

        // Restart: fresh guard, receiver, and approvals, all
        // reloaded from durable stores only.
        let guard = fake_guard_at(&root);
        let receiver = Arc::new(FakeReceiver::open(root.join("receiver.json"), 0));
        let mut approvals = TrustedApprovals::open(
            root.join("approvals.json"),
            b"test-key-0123456789-0123456789ab".to_vec(),
        );
        // Same approval record reloaded: consumed, not resurrected
        // by an empty in-memory store, and startup recovery does
        // not revive it — the journal bears its intent.
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        assert!(approvals.find("appr-1").unwrap().consumed);
        // Journal still UNKNOWN (Fenced was never saved): zero
        // dispatch even with a fresh approval.
        let (dedup_id, fingerprint, attempt) = guard.unresolved_attempt("op-1").unwrap().unwrap();
        assert_eq!((dedup_id.as_str(), attempt), ("ledger:op-1", 1));
        assert_eq!(fingerprint.len(), 64);
        assert_eq!(receiver.apply_calls(), 1);
        assert_eq!(receiver.applied_count(), 0);
        let appr2 = approvals.issue(&guard, 1_000, "op-1").unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr2,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "OPERATION_UNKNOWN"
        );
        assert_eq!(receiver.apply_calls(), 1);
        assert_eq!(receiver.applied_count(), 0);
        // The fence itself survived the kill, independent of
        // re-derivation: attempt 1 arriving now is rejected.
        let late = DispatchPermit {
            version: 1,
            payload: b"v1".to_vec(),
            operation_id: "op-1".to_string(),
            dedup_id: dedup_id.clone(),
            fingerprint: fingerprint.clone(),
            attempt: 1,
        };
        assert_eq!(receiver.apply(&late).unwrap_err(), "ATTEMPT_FENCED");
        assert_eq!(receiver.fenced_rejects(), 1);
        assert_eq!(receiver.applied_count(), 0);
        assert_eq!(receiver.apply_calls(), 2);
        // Only a matching fence re-derived from the receiver may
        // record `Fenced`.
        let evidence = receiver.fence(&dedup_id, &fingerprint, attempt);
        assert_eq!(
            evidence,
            ReconcileResolution::NotAppliedFenced {
                dedup_id: dedup_id.clone(),
                fingerprint: fingerprint.clone(),
                fenced_attempt: 1,
                generation: "fake-gen-1".to_string(),
                authority: "fake-authority".to_string(),
            }
        );
        guard.reconcile("op-1", evidence).unwrap();
        // The fence stops the old attempt; it is not new
        // permission: the original consumed approval still refuses.
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                "appr-1",
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "APPROVAL_CONSUMED"
        );
        assert_eq!(receiver.apply_calls(), 2);
        assert_eq!(receiver.applied_count(), 0);
        // Fresh approval dispatches attempt 2 exactly once.
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            &appr2,
            "op-1",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        assert_eq!(receiver.applied_count(), 1);
        assert_eq!(receiver.applied_attempts(), vec![2]);
        assert_eq!(receiver.apply_calls(), 3);
        // The fenced attempt 1 arriving late after restart is
        // rejected by the durable fence: no second effect.
        let late = DispatchPermit {
            version: 1,
            payload: b"v1".to_vec(),
            operation_id: "op-1".to_string(),
            dedup_id,
            fingerprint,
            attempt: 1,
        };
        assert_eq!(receiver.apply(&late).unwrap_err(), "ATTEMPT_FENCED");
        assert_eq!(receiver.fenced_rejects(), 2);
        assert_eq!(receiver.applied_count(), 1);
        assert_eq!(receiver.apply_calls(), 4);
    }

    #[test]
    fn supervisor_fake_restart_applied_before_fence_returns_receipt() {
        if let Ok(root) = std::env::var("NEXUS_FAKE_RESTART_APPLIED_DIR") {
            // Child phase: the effect lands, then a fence request
            // must answer with the original receipt (Applied),
            // never NotAppliedFenced. Die before any restart.
            let root = std::path::PathBuf::from(root);
            let guard = fake_guard_at(&root);
            guard.commit(b"v1", 9_999_999_999).unwrap();
            let receiver = Arc::new(FakeReceiver::open(root.join("receiver.json"), 0));
            let mut approvals = TrustedApprovals::open(
                root.join("approvals.json"),
                b"test-key-0123456789-0123456789ab".to_vec(),
            );
            assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
            let appr = approvals.issue(&guard, 1_000, "op-1").unwrap();
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap();
            let receipt = receiver.lookup("ledger:op-1").expect("receipt present");
            let ReconcileResolution::Applied { fingerprint, .. } = &receipt else {
                panic!("receipt shape");
            };
            let evidence = receiver.fence("ledger:op-1", fingerprint, 1);
            assert_eq!(evidence, receipt);
            std::fs::write(root.join("applied-recorded"), b"1").unwrap();
            std::thread::sleep(Duration::from_secs(120));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let mut child = spawn_restart_child(
            "tests::supervisor_fake_restart_applied_before_fence_returns_receipt",
            "NEXUS_FAKE_RESTART_APPLIED_DIR",
            &root,
        );
        kill_child_at_marker(&mut child, &root.join("applied-recorded"));

        // Restart from durable stores only.
        let guard = fake_guard_at(&root);
        let receiver = Arc::new(FakeReceiver::open(root.join("receiver.json"), 0));
        let mut approvals = TrustedApprovals::open(
            root.join("approvals.json"),
            b"test-key-0123456789-0123456789ab".to_vec(),
        );
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        assert!(approvals.find("appr-1").unwrap().consumed);
        assert!(guard.unresolved_attempt("op-1").unwrap().is_none());
        let receipt = receiver.lookup("ledger:op-1").expect("receipt survives");
        let ReconcileResolution::Applied { fingerprint, .. } = &receipt else {
            panic!("receipt shape");
        };
        assert_eq!(receiver.fence("ledger:op-1", fingerprint, 1), receipt);
        // Consumed approval does not resurrect across restart.
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                "appr-1",
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "APPROVAL_CONSUMED"
        );
        assert_eq!(receiver.applied_count(), 1);
        assert_eq!(receiver.apply_calls(), 1);
    }

    #[test]
    fn supervisor_fake_approval_store_tamper_fails_closed() {
        // Editing `consumed` back to false in the durable store
        // must not resurrect the approval: the MAC fails, the
        // store loads invalid, and dispatch is zero.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let guard = fake_guard_at(&root);
        guard.commit(b"v1", 9_999_999_999).unwrap();
        let receiver = Arc::new(FakeReceiver::open(root.join("receiver.json"), 0));
        let key = b"test-key-0123456789-0123456789ab".to_vec();
        let mut approvals = TrustedApprovals::open(root.join("approvals.json"), key.clone());
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        let appr = approvals.issue(&guard, 1_000, "op-1").unwrap();
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            &appr,
            "op-1",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        assert_eq!(receiver.applied_count(), 1);
        let store = root.join("approvals.json");
        let text = std::fs::read_to_string(&store).unwrap();
        assert!(text.contains("\"consumed\":true"));
        std::fs::write(
            &store,
            text.replace("\"consumed\":true", "\"consumed\":false"),
        )
        .unwrap();
        let mut reloaded = TrustedApprovals::open(store, key);
        assert!(reloaded.find(&appr).is_none());
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut reloaded,
                &appr,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "APPROVAL_NOT_FOUND"
        );
        assert_eq!(receiver.applied_count(), 1);
        assert_eq!(receiver.apply_calls(), 1);
    }

    // --- Restart matrix checkpoints (Dot 2026-12-19 22:35,
    // recovery posture updated 22:43/22:59): named test-only
    // barriers, parent kills the subprocess, no panic, no new
    // dependency. Recovered journal decides: intent absent and
    // approval unconsumed -> approval still usable (restart
    // itself dispatches nothing); consumed-but-absent -> burned,
    // gate closed (see R2-R5 below); intent present, resolution
    // absent ->
    // UNKNOWN, zero auto-resend; durable receipt -> same receipt,
    // zero new dispatch; receiver fence durable but local
    // `Fenced` missing -> re-derive proof; fence never revives
    // an approval. Process-restart proof only, not power-loss
    // or engine wiring.
    fn barrier_at(root: std::path::PathBuf, name: &'static str) -> Box<dyn FnOnce() + Send> {
        Box::new(move || {
            std::fs::write(root.join(name), b"1").unwrap();
            std::thread::sleep(Duration::from_secs(120));
        })
    }

    #[test]
    fn supervisor_fake_checkpoint_effect_durable_resolved_absent_receipt_resolves() {
        // Dot 23:37 checkpoint, exact: receiver effect durable,
        // supervisor `Resolved` absent (killed in between).
        // Restart -> UNKNOWN, matching receipt -> Resolved,
        // apply/effect counts 1/1 unchanged. Mismatched receipt
        // -> UNKNOWN and zero new dispatch.
        if let Ok(root) = std::env::var("NEXUS_FAKE_CKPT_RECEIPT_DIR") {
            let root = std::path::PathBuf::from(root);
            let guard = fake_guard_at(&root);
            guard.commit(b"v1", 9_999_999_999).unwrap();
            let receiver = Arc::new(FakeReceiver::open(root.join("receiver.json"), 0));
            let mut approvals = TrustedApprovals::open(
                root.join("approvals.json"),
                b"test-key-0123456789-0123456789ab".to_vec(),
            );
            assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
            let appr = approvals.issue(&guard, 1_000, "op-1").unwrap();
            assert_eq!(appr, "appr-1");
            let _ = supervisor_fake_dispatch_approved_barrier(
                &guard,
                &mut approvals,
                &appr,
                "op-1",
                1_000,
                Duration::from_secs(60),
                receiver,
                FakeBarriers {
                    after_verify: None,
                    before_effect: None,
                    after_effect: Some(barrier_at(root.clone(), "checkpoint")),
                },
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let mut child = spawn_restart_child(
            "tests::supervisor_fake_checkpoint_effect_durable_resolved_absent_receipt_resolves",
            "NEXUS_FAKE_CKPT_RECEIPT_DIR",
            &root,
        );
        kill_child_at_marker(&mut child, &root.join("checkpoint"));

        // Restart from durable stores only: effect applied at the
        // receiver, `Resolved` never journalled.
        let guard = fake_guard_at(&root);
        let receiver = Arc::new(FakeReceiver::open(root.join("receiver.json"), 0));
        let mut approvals = TrustedApprovals::open(
            root.join("approvals.json"),
            b"test-key-0123456789-0123456789ab".to_vec(),
        );
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        assert!(approvals.find("appr-1").unwrap().consumed);
        let (dedup_id, fingerprint, attempt) = guard.unresolved_attempt("op-1").unwrap().unwrap();
        assert_eq!((dedup_id.as_str(), attempt), ("ledger:op-1", 1));
        assert_eq!(fingerprint.len(), 64);
        assert_eq!(receiver.apply_calls(), 1);
        assert_eq!(receiver.applied_count(), 1);
        // UNKNOWN blocks even a fresh approval: zero new dispatch.
        let appr2 = approvals.issue(&guard, 1_000, "op-1").unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr2,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "OPERATION_UNKNOWN"
        );
        assert_eq!(receiver.apply_calls(), 1);
        assert_eq!(receiver.applied_count(), 1);
        // Mismatched receipts refuse and change nothing.
        let receipt = receiver.lookup("ledger:op-1").expect("receipt present");
        let ReconcileResolution::Applied {
            dedup_id,
            fingerprint,
            attempt,
            receipt_id,
        } = receipt.clone()
        else {
            panic!("receipt shape");
        };
        assert_eq!(fingerprint.len(), 64);
        for bad in [
            ReconcileResolution::Applied {
                dedup_id: dedup_id.clone(),
                fingerprint: "0".repeat(64),
                attempt,
                receipt_id: receipt_id.clone(),
            },
            ReconcileResolution::Applied {
                dedup_id: dedup_id.clone(),
                fingerprint: fingerprint.clone(),
                attempt: attempt + 1,
                receipt_id: receipt_id.clone(),
            },
            ReconcileResolution::Applied {
                dedup_id: "ledger:op-2".to_string(),
                fingerprint: fingerprint.clone(),
                attempt,
                receipt_id: receipt_id.clone(),
            },
            // Right operation/action/attempt, wrong receipt id.
            ReconcileResolution::Applied {
                dedup_id: dedup_id.clone(),
                fingerprint: fingerprint.clone(),
                attempt,
                receipt_id: "rcpt-0000000000000000".to_string(),
            },
        ] {
            assert_eq!(
                guard.reconcile("op-1", bad).unwrap_err().code,
                "RECEIPT_MISMATCH"
            );
            assert!(guard.unresolved_attempt("op-1").unwrap().is_some());
            assert_eq!(receiver.apply_calls(), 1);
            assert_eq!(receiver.applied_count(), 1);
        }
        // The exact matching receipt resolves; counts stay 1/1.
        guard.reconcile("op-1", receipt).unwrap();
        assert!(guard.unresolved_attempt("op-1").unwrap().is_none());
        assert_eq!(receiver.apply_calls(), 1);
        assert_eq!(receiver.applied_count(), 1);
        assert_eq!(receiver.applied_attempts(), vec![1]);
        // Resolved is terminal: fresh approval, zero new dispatch.
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr2,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "OPERATION_ALREADY_RESOLVED"
        );
        // The spent approval stays spent.
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                "appr-1",
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "APPROVAL_CONSUMED"
        );
        assert_eq!(receiver.apply_calls(), 1);
        assert_eq!(receiver.applied_count(), 1);
    }

    #[test]
    fn supervisor_fake_checkpoint_intent_absent_approval_usable() {
        if let Ok(root) = std::env::var("NEXUS_FAKE_CKPT_ABSENT_DIR") {
            // Child: approval issued durably, killed before any
            // dispatch or intent.
            let root = std::path::PathBuf::from(root);
            let guard = fake_guard_at(&root);
            guard.commit(b"v1", 9_999_999_999).unwrap();
            let mut approvals = TrustedApprovals::open(
                root.join("approvals.json"),
                b"test-key-0123456789-0123456789ab".to_vec(),
            );
            assert_eq!(approvals.issue(&guard, 1_000, "op-1").unwrap(), "appr-1");
            std::fs::write(root.join("checkpoint"), b"1").unwrap();
            std::thread::sleep(Duration::from_secs(120));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let mut child = spawn_restart_child(
            "tests::supervisor_fake_checkpoint_intent_absent_approval_usable",
            "NEXUS_FAKE_CKPT_ABSENT_DIR",
            &root,
        );
        kill_child_at_marker(&mut child, &root.join("checkpoint"));
        let guard = fake_guard_at(&root);
        let receiver = Arc::new(FakeReceiver::open(root.join("receiver.json"), 0));
        let mut approvals = TrustedApprovals::open(
            root.join("approvals.json"),
            b"test-key-0123456789-0123456789ab".to_vec(),
        );
        // Restart itself dispatched nothing; approval still valid.
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        assert!(!approvals.find("appr-1").unwrap().consumed);
        assert_eq!(receiver.apply_calls(), 0);
        assert_eq!(receiver.applied_count(), 0);
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            "appr-1",
            "op-1",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        assert_eq!(receiver.apply_calls(), 1);
        assert_eq!(receiver.applied_count(), 1);
    }

    #[test]
    fn supervisor_fake_checkpoint_kill_before_journal_commit_approval_usable() {
        if let Ok(root) = std::env::var("NEXUS_FAKE_CKPT_CONSUMED_DIR") {
            // Child: killed inside the authorize hook, after
            // verification, before the journal commit. With
            // the journal as sole commit point (Dot
            // 2026-12-20 04:30:49) no consumption record
            // exists anywhere. No effect can have run.
            let root = std::path::PathBuf::from(root);
            let guard = fake_guard_at(&root);
            guard.commit(b"v1", 9_999_999_999).unwrap();
            let receiver = Arc::new(FakeReceiver::open(root.join("receiver.json"), 0));
            let mut approvals = TrustedApprovals::open(
                root.join("approvals.json"),
                b"test-key-0123456789-0123456789ab".to_vec(),
            );
            assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
            let appr = approvals.issue(&guard, 1_000, "op-1").unwrap();
            let _ = supervisor_fake_dispatch_approved_barrier(
                &guard,
                &mut approvals,
                &appr,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver,
                FakeBarriers {
                    after_verify: Some(barrier_at(root.clone(), "checkpoint")),
                    before_effect: None,
                    after_effect: None,
                },
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let mut child = spawn_restart_child(
            "tests::supervisor_fake_checkpoint_kill_before_journal_commit_approval_usable",
            "NEXUS_FAKE_CKPT_CONSUMED_DIR",
            &root,
        );
        kill_child_at_marker(&mut child, &root.join("checkpoint"));
        let guard = fake_guard_at(&root);
        let receiver = Arc::new(FakeReceiver::open(root.join("receiver.json"), 0));
        let mut approvals = TrustedApprovals::open(
            root.join("approvals.json"),
            b"test-key-0123456789-0123456789ab".to_vec(),
        );
        // Kill-before-commit: both records absent, verified
        // by MAC-valid reads (journal absent is a verified
        // state here, not a failed read). The approval is
        // usable — exactly one effect, attempt 1 — and the
        // journal commit then spends it. Restart itself
        // dispatched nothing.
        assert!(!approvals.find("appr-1").unwrap().consumed);
        assert!(!guard.journal_has_approval("appr-1").unwrap());
        assert_eq!(receiver.apply_calls(), 0);
        assert_eq!(receiver.applied_count(), 0);
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            "appr-1",
            "op-1",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        assert_eq!(receiver.apply_calls(), 1);
        assert_eq!(receiver.applied_count(), 1);
        assert_eq!(receiver.applied_attempts(), vec![1]);
        assert!(approvals.find("appr-1").unwrap().consumed);
        assert!(guard.journal_has_approval("appr-1").unwrap());
    }

    #[test]
    fn supervisor_fake_checkpoint_intent_present_pending_unknown() {
        if let Ok(root) = std::env::var("NEXUS_FAKE_CKPT_PENDING_DIR") {
            // Child: intent journalled Pending, killed in the
            // effect thread before the receiver was called.
            let root = std::path::PathBuf::from(root);
            let guard = fake_guard_at(&root);
            guard.commit(b"v1", 9_999_999_999).unwrap();
            let receiver = Arc::new(FakeReceiver::open(root.join("receiver.json"), 0));
            let mut approvals = TrustedApprovals::open(
                root.join("approvals.json"),
                b"test-key-0123456789-0123456789ab".to_vec(),
            );
            assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
            let appr = approvals.issue(&guard, 1_000, "op-1").unwrap();
            let _ = supervisor_fake_dispatch_approved_barrier(
                &guard,
                &mut approvals,
                &appr,
                "op-1",
                1_000,
                Duration::from_secs(60),
                receiver,
                FakeBarriers {
                    after_verify: None,
                    before_effect: Some(barrier_at(root.clone(), "checkpoint")),
                    after_effect: None,
                },
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let mut child = spawn_restart_child(
            "tests::supervisor_fake_checkpoint_intent_present_pending_unknown",
            "NEXUS_FAKE_CKPT_PENDING_DIR",
            &root,
        );
        kill_child_at_marker(&mut child, &root.join("checkpoint"));
        let guard = fake_guard_at(&root);
        let receiver = Arc::new(FakeReceiver::open(root.join("receiver.json"), 0));
        let mut approvals = TrustedApprovals::open(
            root.join("approvals.json"),
            b"test-key-0123456789-0123456789ab".to_vec(),
        );
        // Intent present, resolution absent: UNKNOWN, approval
        // stays consumed (journal bears it), zero auto-resend.
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        assert!(approvals.find("appr-1").unwrap().consumed);
        let (dedup_id, fingerprint, attempt) = guard.unresolved_attempt("op-1").unwrap().unwrap();
        assert_eq!(attempt, 1);
        assert_eq!(receiver.apply_calls(), 0);
        assert_eq!(receiver.applied_count(), 0);
        let appr2 = approvals.issue(&guard, 1_000, "op-1").unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr2,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "OPERATION_UNKNOWN"
        );
        assert_eq!(receiver.apply_calls(), 0);
        assert_eq!(receiver.applied_count(), 0);
        // Fence + fresh approval: attempt 2 applies exactly once;
        // the fenced approval is not revived.
        let evidence = receiver.fence(&dedup_id, &fingerprint, attempt);
        guard.reconcile("op-1", evidence).unwrap();
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            &appr2,
            "op-1",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        assert_eq!(receiver.applied_count(), 1);
        assert_eq!(receiver.applied_attempts(), vec![2]);
        assert_eq!(receiver.apply_calls(), 1);
    }
    #[test]
    fn supervisor_fake_file_state_restart_anchor_kill_window_heals_unknown() {
        // File-state restart model of the journal/anchor
        // kill window (Dot 2026-12-20 05:22:19): trusted
        // anchor at v, durable journal at v+1 carrying a
        // Pending intent, process killed before the anchor
        // advances. The child's before-effect barrier
        // restores the pre-commit anchor bytes after the
        // durable Pending journal lands, reproducing
        // exactly the on-disk state of a kill between the
        // journal rename and the anchor update; it does
        // not claim a literal kill inside `write_journal`
        // (no barrier exists there). Restart must verify
        // the matching successor (`prev_digest` == anchor
        // digest, version v+1), heal the anchor to v+1,
        // classify the operation UNKNOWN with 0 receiver
        // calls for it, and run attempt 2 exactly once
        // after fence evidence. Variants: anchor update
        // impossible (a directory at the anchor path)
        // keeps recovery closed with 0 calls; a
        // journal-only restore refuses
        // JOURNAL_STALE_ANCHOR_AHEAD; a paired
        // journal+anchor restore passes the anchor check
        // — a LIMITATION control: the same-directory fake
        // anchor does not prove deployment isolation, the
        // anchor store must sit outside the restoring
        // party's reach.
        if let Ok(root) = std::env::var("NEXUS_FAKE_ANCHOR_KILL_WINDOW_DIR") {
            let root = std::path::PathBuf::from(root);
            let guard = fake_guard_at(&root);
            guard.commit(b"v1", 9_999_999_999).unwrap();
            let receiver = Arc::new(FakeReceiver::open(root.join("receiver.json"), 0));
            let mut approvals = TrustedApprovals::open(
                root.join("approvals.json"),
                b"test-key-0123456789-0123456789ab".to_vec(),
            );
            assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
            let appr0 = approvals.issue(&guard, 1_000, "op-0").unwrap();
            assert_eq!(appr0, "appr-1");
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr0,
                "op-0",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap();
            assert_eq!((receiver.apply_calls(), receiver.applied_count()), (1, 1));
            // Witnessed state at v: save journal + anchor
            // bytes for the restore contrasts.
            let journal_path = root.join("supervisor/ledger.intent.json");
            let anchor_path = root.join("supervisor/ledger.anchor");
            let journal_at_v = std::fs::read(&journal_path).unwrap();
            let anchor_at_v = std::fs::read(&anchor_path).unwrap();
            std::fs::write(root.join("journal-at-v"), &journal_at_v).unwrap();
            std::fs::write(root.join("anchor-at-v"), &anchor_at_v).unwrap();
            let appr1 = approvals.issue(&guard, 1_000, "op-1").unwrap();
            assert_eq!(appr1, "appr-2");
            let barrier_root = root.clone();
            let barrier_anchor = anchor_path.clone();
            let _ = supervisor_fake_dispatch_approved_barrier(
                &guard,
                &mut approvals,
                &appr1,
                "op-1",
                1_000,
                Duration::from_secs(60),
                receiver,
                FakeBarriers {
                    after_verify: None,
                    before_effect: Some(Box::new(move || {
                        // Durable Pending journal (v+1) has
                        // landed; restore the anchor to v to
                        // reproduce the kill window between
                        // journal commit and anchor update.
                        std::fs::write(&barrier_anchor, &anchor_at_v).unwrap();
                        std::fs::write(barrier_root.join("checkpoint"), b"1").unwrap();
                        std::thread::sleep(Duration::from_secs(120));
                    })),
                    after_effect: None,
                },
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let mut child = spawn_restart_child(
            "tests::supervisor_fake_file_state_restart_anchor_kill_window_heals_unknown",
            "NEXUS_FAKE_ANCHOR_KILL_WINDOW_DIR",
            &root,
        );
        kill_child_at_marker(&mut child, &root.join("checkpoint"));
        let journal_path = root.join("supervisor/ledger.intent.json");
        let anchor_path = root.join("supervisor/ledger.anchor");
        let read_json = |path: &std::path::Path| -> Value {
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
        };
        // Kill-window file state: journal v+1 chained onto
        // the witnessed anchor at v, Pending intent durable.
        let journal = read_json(&journal_path);
        let anchor = read_json(&anchor_path);
        let anchor_at_v = read_json(&root.join("anchor-at-v"));
        let v = anchor_at_v["version"].as_u64().unwrap();
        assert_eq!(anchor["version"].as_u64().unwrap(), v);
        assert_eq!(journal["version"].as_u64().unwrap(), v + 1);
        assert_eq!(journal["prev_digest"], anchor["digest"]);
        let pending = journal["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["operation_id"] == "op-1")
            .expect("op-1 journalled");
        assert_eq!(pending["status"], "Pending");
        let receiver = Arc::new(FakeReceiver::open(root.join("receiver.json"), 0));
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (1, 1));
        // Anchor-update-failure variant: a directory at
        // the anchor path can neither be read nor healed
        // forward; recovery stays closed, 0 new calls.
        std::fs::remove_file(&anchor_path).unwrap();
        std::fs::create_dir(&anchor_path).unwrap();
        let guard = fake_guard_at(&root);
        let mut approvals = reopen_approvals(&root);
        assert_eq!(
            approvals.recover_against_journal(&guard).unwrap_err(),
            "JOURNAL_ANCHOR_UNAVAILABLE"
        );
        assert_eq!(
            guard.unresolved_attempt("op-1").unwrap_err().code,
            "JOURNAL_ANCHOR_UNAVAILABLE"
        );
        let appr_blocked = approvals.issue(&guard, 1_000, "op-1").unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr_blocked,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "JOURNAL_UNCERTAIN"
        );
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (1, 1));
        std::fs::remove_dir(&anchor_path).unwrap();
        std::fs::write(
            &anchor_path,
            std::fs::read(root.join("anchor-at-v")).unwrap(),
        )
        .unwrap();
        // Restart: the matching successor verifies, the
        // anchor heals to v+1, the journal-borne approval
        // is spent, and the operation is UNKNOWN.
        let guard = fake_guard_at(&root);
        let mut approvals = reopen_approvals(&root);
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        assert!(approvals.find("appr-2").unwrap().consumed);
        let healed_anchor = read_json(&anchor_path);
        assert_eq!(healed_anchor["version"].as_u64().unwrap(), v + 1);
        assert_ne!(healed_anchor["digest"], anchor_at_v["digest"]);
        let (dedup_id, fingerprint, attempt) = guard.unresolved_attempt("op-1").unwrap().unwrap();
        assert_eq!((dedup_id.as_str(), attempt), ("ledger:op-1", 1));
        let appr2 = approvals.issue(&guard, 1_000, "op-1").unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr2,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "OPERATION_UNKNOWN"
        );
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (1, 1));
        // Fence evidence closes attempt 1; the next journal
        // commit chains onto the healed anchor digest.
        let evidence = receiver.fence(&dedup_id, &fingerprint, attempt);
        guard.reconcile("op-1", evidence).unwrap();
        let journal = read_json(&journal_path);
        assert_eq!(journal["version"].as_u64().unwrap(), v + 2);
        assert_eq!(journal["prev_digest"], healed_anchor["digest"]);
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            &appr2,
            "op-1",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (2, 2));
        assert_eq!(receiver.applied_attempts(), vec![1, 2]);
        // Journal-only restore: the anchor stays ahead and
        // the stale journal refuses closed, 0 new calls.
        std::fs::write(
            &journal_path,
            std::fs::read(root.join("journal-at-v")).unwrap(),
        )
        .unwrap();
        let guard = fake_guard_at(&root);
        let mut approvals = reopen_approvals(&root);
        assert_eq!(
            guard.journal_has_approval("appr-2").unwrap_err().code,
            "JOURNAL_STALE_ANCHOR_AHEAD"
        );
        assert_eq!(
            approvals.recover_against_journal(&guard).unwrap_err(),
            "JOURNAL_STALE_ANCHOR_AHEAD"
        );
        let appr3 = approvals.issue(&guard, 1_000, "op-1").unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr3,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "JOURNAL_UNCERTAIN"
        );
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (2, 2));
        // Paired-restore LIMITATION control: journal and
        // anchor both back at v pass the anchor check and
        // the op-1 intent vanishes undetectably in this
        // same-directory fake layout. This proves the
        // limit, not deployment isolation: the anchor
        // store must sit outside the restoring party's
        // reach.
        std::fs::write(
            &anchor_path,
            std::fs::read(root.join("anchor-at-v")).unwrap(),
        )
        .unwrap();
        let guard = fake_guard_at(&root);
        assert!(guard.journal_has_approval("appr-1").unwrap());
        assert!(!guard.journal_has_approval("appr-2").unwrap());
        assert!(guard.unresolved_attempt("op-1").unwrap().is_none());
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (2, 2));
    }

    // --- Defensive recovery cases R2-R5 (Dot 2026-12-19 22:43 +
    // 22:59 guard): uncertain recovery never auto-revives, and a
    // fresh approval never overrides journal uncertainty (zero
    // receiver calls). R5 fresh effect only with trusted journal
    // + checkpoint evidence that attempt 1 never dispatched.
    fn recovery_setup(root: &std::path::Path) -> (StateGuard, Arc<FakeReceiver>, TrustedApprovals) {
        let guard = fake_guard_at(root);
        guard.commit(b"v1", 9_999_999_999).unwrap();
        let receiver = Arc::new(FakeReceiver::open(root.join("receiver.json"), 0));
        let approvals = TrustedApprovals::open(
            root.join("approvals.json"),
            b"test-key-0123456789-0123456789ab".to_vec(),
        );
        (guard, receiver, approvals)
    }

    fn reopen_approvals(root: &std::path::Path) -> TrustedApprovals {
        TrustedApprovals::open(
            root.join("approvals.json"),
            b"test-key-0123456789-0123456789ab".to_vec(),
        )
    }

    #[test]
    fn supervisor_fake_domain_pause_blocks_op2_and_fence_until_snapshot_adjudication() {
        // Dot 2026-12-20 02:15 + 02:29 fake check, supervisor
        // level: op-1 evidence conflict pauses the whole
        // receiver domain — op-2 with a fresh approval refuses
        // RECEIVER_DOMAIN_PAUSED with zero new apply calls and
        // nothing burned; a checkpoint fence attempt during
        // the pause makes zero fence calls; the pause survives
        // restart; a linearizable ledger snapshot (read-only)
        // adjudicates, then op-2 and op-1 attempt 2 each land
        // exactly one effect. New apply/fence calls during
        // the pause are zero — no claim that in-flight writes
        // were cancelled (lib tests pin read-only in-flight
        // reconciliation during the pause).
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let (guard, receiver, mut approvals) = recovery_setup(&root);
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        // op-1: lost response -> UNKNOWN, receiver fences
        // attempt 1, then a matching receipt contradicts the
        // fence -> EVIDENCE_CONFLICT.
        let err = guard
            .dispatch_guarded(1_000, "op-1", Duration::from_secs(5), |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        let (dedup_id, fingerprint, attempt) = guard.unresolved_attempt("op-1").unwrap().unwrap();
        let fence_evidence = receiver.fence(&dedup_id, &fingerprint, attempt);
        assert_eq!(receiver.fence_calls(), 1);
        guard.reconcile("op-1", fence_evidence).unwrap();
        let receipt = ReconcileResolution::Applied {
            receipt_id: canonical_receipt_id(&dedup_id, &fingerprint, attempt),
            dedup_id: dedup_id.clone(),
            fingerprint: fingerprint.clone(),
            attempt,
        };
        assert_eq!(
            guard.reconcile("op-1", receipt).unwrap_err().code,
            "EVIDENCE_CONFLICT"
        );
        let (generation, seq) = receiver.ledger_position();
        guard
            .note_conflict_ledger_position("op-1", &generation, seq)
            .unwrap();
        assert!(guard.receiver_domain_paused().unwrap());
        // op-2 fresh approval: paused, zero new calls, unburned.
        let appr2 = approvals.issue(&guard, 1_000, "op-2").unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr2,
                "op-2",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "RECEIVER_DOMAIN_PAUSED"
        );
        assert_eq!(receiver.apply_calls(), 0);
        assert_eq!(receiver.fence_calls(), 1);
        assert!(!approvals.find(&appr2).unwrap().consumed);
        // Checkpoint fence attempt during pause: zero fence calls.
        let appr3 = approvals.issue(&guard, 1_000, "op-3").unwrap();
        burn_approval_legacy(&root, &appr3);
        let mut approvals = reopen_approvals(&root);
        assert_eq!(
            approvals
                .confirm_checkpoint_no_dispatch(&guard, &receiver, &appr3, 1_000)
                .unwrap_err(),
            "RECEIVER_DOMAIN_PAUSED"
        );
        assert_eq!(receiver.fence_calls(), 1);
        assert_eq!(receiver.apply_calls(), 0);
        // Restart: fresh guard over the same files still paused.
        let guard2 = fake_guard_at(&root);
        assert!(guard2.receiver_domain_paused().unwrap());
        // Read-only snapshot adjudication: NotApplied with
        // fence_epoch >= attempt at seq >= conflict seq.
        let snapshot = receiver.snapshot(&dedup_id, &fingerprint, attempt);
        assert_eq!(snapshot.outcome, LedgerOutcome::NotApplied);
        guard
            .adjudicate_evidence_conflict_snapshot("op-1", snapshot)
            .unwrap();
        assert!(!guard.receiver_domain_paused().unwrap());
        // Checkpoint for op-3 now fences (call 2) and recovery
        // reclassifies Healthy; op-2's unburned approval then
        // dispatches exactly once, and op-1 attempt 2 once.
        approvals
            .confirm_checkpoint_no_dispatch(&guard, &receiver, &appr3, 1_000)
            .unwrap();
        assert_eq!(receiver.fence_calls(), 2);
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            &appr2,
            "op-2",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        let appr4 = approvals.issue(&guard, 1_000, "op-1").unwrap();
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            &appr4,
            "op-1",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        assert_eq!(receiver.applied_count(), 2);
        assert_eq!(receiver.applied_attempts(), vec![1, 2]);
    }

    #[test]
    fn supervisor_fake_dispatch_admission_atomic_against_pause_commit() {
        // Dot 2026-12-20 03:16:40 race check, dispatch half:
        // a sequential test cannot prove "zero new calls
        // after pause commit" if the paused check and
        // transport admission are separate steps. Barrier
        // pin: op-2 is admitted (Pending journalled, effect
        // in flight) while op-1's contradiction is ready to
        // commit. The pause commit must not land while the
        // admitted effect is in flight; the admitted effect
        // completes exactly once; only after the commit
        // does admission close, and the next dispatch
        // refuses RECEIVER_DOMAIN_PAUSED with zero new
        // apply calls. Admission and pause commit are
        // serialized by the counter flock, which dispatch
        // holds across journal check + effect.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let (guard, receiver, mut approvals) = recovery_setup(&root);
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        // op-1: lost response -> UNKNOWN -> fenced. A
        // matching receipt now would commit EvidenceConflict.
        let err = guard
            .dispatch_guarded(1_000, "op-1", Duration::from_secs(5), |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        let (dedup_id, fingerprint, attempt) = guard.unresolved_attempt("op-1").unwrap().unwrap();
        let fence_evidence = receiver.fence(&dedup_id, &fingerprint, attempt);
        guard.reconcile("op-1", fence_evidence).unwrap();
        let receipt = ReconcileResolution::Applied {
            receipt_id: canonical_receipt_id(&dedup_id, &fingerprint, attempt),
            dedup_id: dedup_id.clone(),
            fingerprint: fingerprint.clone(),
            attempt,
        };
        // Thread A: dispatch op-2; the effect signals
        // admission, then blocks in flight on the barrier.
        let (admitted_tx, admitted_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let receiver_a = receiver.clone();
        let thread_a = std::thread::spawn(move || {
            guard.dispatch_guarded(1_000, "op-2", Duration::from_secs(10), move |permit| {
                admitted_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                receiver_a.apply(permit)
            })
        });
        admitted_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("op-2 admitted");
        // Thread B (separate guard instance, same files):
        // commit the contradiction. It must block behind
        // the in-flight admission, not land mid-flight.
        let (attempting_tx, attempting_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<String>();
        let root_b = root.clone();
        let thread_b = std::thread::spawn(move || {
            let guard_b = fake_guard_at(&root_b);
            attempting_tx.send(()).unwrap();
            let code = guard_b
                .reconcile("op-1", receipt)
                .unwrap_err()
                .code
                .to_string();
            done_tx.send(code).unwrap();
        });
        attempting_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("thread B attempting");
        assert!(
            done_rx.recv_timeout(Duration::from_millis(400)).is_err(),
            "pause commit landed while an admitted effect was in flight"
        );
        // Release the admitted effect: it completes once.
        release_tx.send(()).unwrap();
        let (permit, ()) = thread_a.join().unwrap().unwrap();
        assert_eq!(permit.operation_id, "op-2");
        assert_eq!(receiver.applied_count(), 1);
        assert_eq!(receiver.apply_calls(), 1);
        // Now the pause commit lands.
        assert_eq!(
            done_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            "EVIDENCE_CONFLICT"
        );
        thread_b.join().unwrap();
        let guard = fake_guard_at(&root);
        assert!(guard.receiver_domain_paused().unwrap());
        // After the commit, no new apply is admitted.
        let receiver_c = receiver.clone();
        let err = guard
            .dispatch_guarded(1_000, "op-3", Duration::from_secs(5), move |permit| {
                receiver_c.apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "RECEIVER_DOMAIN_PAUSED");
        assert_eq!(receiver.apply_calls(), 1);
        assert_eq!(receiver.applied_count(), 1);
    }

    #[test]
    fn supervisor_fake_fence_admission_atomic_against_pause_commit() {
        // Dot 2026-12-20 03:16:40 race check, fence half:
        // the old sequence (paused check, then fence call,
        // then record) let a pause commit land between
        // check and call, so a sequential "zero fence
        // calls" test proved nothing about admission
        // order. Barrier pin with atomic admission: a
        // checkpoint fence admitted before the commit is
        // in flight inside the receiver call while op-1's
        // contradiction tries to commit; the commit must
        // wait, the admitted fence records, and after the
        // commit the next fence request refuses with zero
        // new fence calls. Recording the pre-issued proof
        // during the pause still works and unlocks no
        // retry.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let (guard, receiver, mut approvals) = recovery_setup(&root);
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        // op-1: lost response -> UNKNOWN -> fenced; a
        // matching receipt commits the pause.
        let err = guard
            .dispatch_guarded(1_000, "op-1", Duration::from_secs(5), |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        let (dedup_id, fingerprint, attempt) = guard.unresolved_attempt("op-1").unwrap().unwrap();
        let fence_evidence = receiver.fence(&dedup_id, &fingerprint, attempt);
        assert_eq!(receiver.fence_calls(), 1);
        guard.reconcile("op-1", fence_evidence).unwrap();
        let receipt = ReconcileResolution::Applied {
            receipt_id: canonical_receipt_id(&dedup_id, &fingerprint, attempt),
            dedup_id: dedup_id.clone(),
            fingerprint: fingerprint.clone(),
            attempt,
        };
        // Thread A: checkpoint fence for op-9. The closure
        // signals admission (inside the receiver call),
        // blocks, then fences for real.
        let (admitted_tx, admitted_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let receiver_a = receiver.clone();
        let thread_a = std::thread::spawn(move || {
            guard.request_checkpoint_fence(
                "op-9",
                "appr-9",
                1_000,
                Duration::from_secs(10),
                move |dedup_id, fingerprint, attempt| {
                    admitted_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    receiver_a.fence(dedup_id, fingerprint, attempt)
                },
            )
        });
        admitted_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("fence admitted");
        // Thread B: commit the contradiction. Must wait
        // behind the admitted fence.
        let (attempting_tx, attempting_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<String>();
        let root_b = root.clone();
        let thread_b = std::thread::spawn(move || {
            let guard_b = fake_guard_at(&root_b);
            attempting_tx.send(()).unwrap();
            let code = guard_b
                .reconcile("op-1", receipt)
                .unwrap_err()
                .code
                .to_string();
            done_tx.send(code).unwrap();
        });
        attempting_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("thread B attempting");
        assert!(
            done_rx.recv_timeout(Duration::from_millis(400)).is_err(),
            "pause commit landed while an admitted fence was in flight"
        );
        // Release: admitted fence records (call 2).
        release_tx.send(()).unwrap();
        thread_a.join().unwrap().unwrap();
        assert_eq!(receiver.fence_calls(), 2);
        // Pause commit lands now.
        assert_eq!(
            done_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            "EVIDENCE_CONFLICT"
        );
        thread_b.join().unwrap();
        let guard = fake_guard_at(&root);
        assert!(guard.receiver_domain_paused().unwrap());
        // After the commit: no new fence admitted.
        let receiver_c = receiver.clone();
        assert_eq!(
            guard
                .request_checkpoint_fence(
                    "op-10",
                    "appr-10",
                    1_000,
                    Duration::from_secs(5),
                    move |dedup_id, fingerprint, attempt| {
                        receiver_c.fence(dedup_id, fingerprint, attempt)
                    },
                )
                .unwrap_err()
                .code,
            "RECEIVER_DOMAIN_PAUSED"
        );
        assert_eq!(receiver.fence_calls(), 2);
        // Recording a pre-issued proof during the pause is
        // local evidence: it records, unlocks no retry.
        let (dedup10, fingerprint10) = guard.checkpoint_fence_target("op-10", 1_000).unwrap();
        guard
            .record_checkpoint_fenced(
                "op-10",
                "appr-10",
                ReconcileResolution::NotAppliedFenced {
                    dedup_id: dedup10,
                    fingerprint: fingerprint10,
                    fenced_attempt: 1,
                    generation: "fake-gen-1".to_string(),
                    authority: "fake-authority".to_string(),
                },
                1_000,
            )
            .unwrap();
        assert_eq!(receiver.fence_calls(), 2);
        let receiver_d = receiver.clone();
        let err = guard
            .dispatch_guarded(1_000, "op-10", Duration::from_secs(5), move |permit| {
                receiver_d.apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "RECEIVER_DOMAIN_PAUSED");
        assert_eq!(receiver.apply_calls(), 0);
    }

    #[test]
    fn supervisor_fake_checkpoint_proof_records_during_pause_without_unlocking() {
        // Dot 2026-12-20 03:16:40 at the supervisor layer:
        // *requesting* a checkpoint fence during the pause
        // refuses with zero fence calls, but recording a
        // proof issued before the pause commit is local
        // evidence — it journals the Fenced record,
        // reclassifies recovery Healthy, and unlocks no
        // dispatch until snapshot adjudication clears the
        // conflict. Only then does the recorded fence run
        // attempt 2, exactly once.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let (guard, receiver, mut approvals) = recovery_setup(&root);
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        // op-1: lost response -> UNKNOWN -> fenced. The
        // matching receipt is held back: committing it is
        // the pause commit, sequenced below.
        let err = guard
            .dispatch_guarded(1_000, "op-1", Duration::from_secs(5), |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        let (dedup_id, fingerprint, attempt) = guard.unresolved_attempt("op-1").unwrap().unwrap();
        let fence_evidence = receiver.fence(&dedup_id, &fingerprint, attempt);
        assert_eq!(receiver.fence_calls(), 1);
        guard.reconcile("op-1", fence_evidence).unwrap();
        let receipt = ReconcileResolution::Applied {
            receipt_id: canonical_receipt_id(&dedup_id, &fingerprint, attempt),
            dedup_id: dedup_id.clone(),
            fingerprint: fingerprint.clone(),
            attempt,
        };
        // op-9 approval consumed-but-absent (crash after
        // durable consumption, before intent journalled).
        let appr9 = approvals.issue(&guard, 1_000, "op-9").unwrap();
        burn_approval_legacy(&root, &appr9);
        let mut approvals = reopen_approvals(&root);
        assert_eq!(
            approvals.recover_against_journal(&guard).unwrap_err(),
            "JOURNAL_UNCERTAIN"
        );
        // Fence proof issued *before* the pause commit:
        // the receiver write already happened (call 2).
        let (dedup9, fingerprint9) = guard.checkpoint_fence_target("op-9", 1_000).unwrap();
        let proof = receiver.fence(&dedup9, &fingerprint9, 1);
        assert_eq!(receiver.fence_calls(), 2);
        // Pause commit.
        assert_eq!(
            guard.reconcile("op-1", receipt).unwrap_err().code,
            "EVIDENCE_CONFLICT"
        );
        let (generation, seq) = receiver.ledger_position();
        guard
            .note_conflict_ledger_position("op-1", &generation, seq)
            .unwrap();
        assert!(guard.receiver_domain_paused().unwrap());
        // Request path during pause: refused, zero calls.
        assert_eq!(
            approvals
                .confirm_checkpoint_no_dispatch(&guard, &receiver, &appr9, 1_000)
                .unwrap_err(),
            "RECEIVER_DOMAIN_PAUSED"
        );
        assert_eq!(receiver.fence_calls(), 2);
        // Record path: the pre-issued proof journals,
        // recovery reclassifies, nothing unlocks.
        assert_eq!(
            approvals
                .record_checkpoint_proof(&guard, &appr9, proof, 1_000)
                .unwrap(),
            0
        );
        assert_eq!(receiver.fence_calls(), 2);
        assert!(guard.receiver_domain_paused().unwrap());
        let appr10 = approvals.issue(&guard, 1_000, "op-9").unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr10,
                "op-9",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "RECEIVER_DOMAIN_PAUSED"
        );
        assert_eq!(receiver.apply_calls(), 0);
        assert!(!approvals.find(&appr10).unwrap().consumed);
        assert!(approvals.find(&appr9).unwrap().consumed);
        // Snapshot adjudication unpauses; the fence
        // recorded during the pause dispatches attempt 2.
        let snapshot = receiver.snapshot(&dedup_id, &fingerprint, attempt);
        assert_eq!(snapshot.outcome, LedgerOutcome::NotApplied);
        guard
            .adjudicate_evidence_conflict_snapshot("op-1", snapshot)
            .unwrap();
        assert!(!guard.receiver_domain_paused().unwrap());
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            &appr10,
            "op-9",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        assert_eq!(receiver.applied_count(), 1);
        assert_eq!(receiver.applied_attempts(), vec![2]);
    }

    #[test]
    fn supervisor_fake_dispatch_timeout_detached_effect_lands_after_pause_commit() {
        // Dot 2026-12-20 03:16:40 race check, timeout
        // sub-case: admission is the guard journalling
        // Pending and spawning the effect under the flock.
        // An effect admitted before the pause commit but
        // detached by timeout may still land *after* the
        // commit — that is in-flight completion, not a
        // new admission. Pin: after the commit, zero new
        // admissions (OPERATION_UNKNOWN while the detached
        // outcome is unresolved, then
        // RECEIVER_DOMAIN_PAUSED); the detached landing
        // reconciles read-only during the pause; only
        // snapshot adjudication reopens admission.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let (guard, receiver, mut approvals) = recovery_setup(&root);
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        let err = guard
            .dispatch_guarded(1_000, "op-1", Duration::from_secs(5), |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        let (dedup_id, fingerprint, attempt) = guard.unresolved_attempt("op-1").unwrap().unwrap();
        let fence_evidence = receiver.fence(&dedup_id, &fingerprint, attempt);
        guard.reconcile("op-1", fence_evidence).unwrap();
        let receipt = ReconcileResolution::Applied {
            receipt_id: canonical_receipt_id(&dedup_id, &fingerprint, attempt),
            dedup_id: dedup_id.clone(),
            fingerprint: fingerprint.clone(),
            attempt,
        };
        // op-2 admitted; its effect blocks past the
        // timeout, so dispatch returns UNKNOWN and the
        // effect thread detaches.
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let receiver_a = receiver.clone();
        let err = guard
            .dispatch_guarded(1_000, "op-2", Duration::from_millis(100), move |permit| {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                let applied = receiver_a.apply(permit);
                done_tx.send(()).unwrap();
                applied
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_TIMEOUT_UNKNOWN");
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("op-2 effect entered");
        // Pause commit lands while the admitted effect is
        // detached but not yet landed.
        assert_eq!(
            guard.reconcile("op-1", receipt).unwrap_err().code,
            "EVIDENCE_CONFLICT"
        );
        let (generation, seq) = receiver.ledger_position();
        guard
            .note_conflict_ledger_position("op-1", &generation, seq)
            .unwrap();
        assert!(guard.receiver_domain_paused().unwrap());
        // No new admission: op-2's unresolved outcome
        // blocks state-wide first.
        let receiver_c = receiver.clone();
        let err = guard
            .dispatch_guarded(1_000, "op-3", Duration::from_secs(5), move |permit| {
                receiver_c.apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_UNKNOWN");
        assert_eq!(receiver.apply_calls(), 0);
        // The pre-commit admitted effect lands now.
        release_tx.send(()).unwrap();
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("detached effect landed");
        assert_eq!(receiver.apply_calls(), 1);
        assert_eq!(receiver.applied_count(), 1);
        // Its outcome reconciles read-only during the
        // pause; the pause itself does not move.
        let receipt2 = receiver.lookup("ledger:op-2").unwrap();
        guard.reconcile("op-2", receipt2).unwrap();
        assert!(guard.receiver_domain_paused().unwrap());
        let receiver_d = receiver.clone();
        let err = guard
            .dispatch_guarded(1_000, "op-3", Duration::from_secs(5), move |permit| {
                receiver_d.apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "RECEIVER_DOMAIN_PAUSED");
        assert_eq!(receiver.apply_calls(), 1);
        // Adjudication reopens admission exactly once.
        let snapshot = receiver.snapshot(&dedup_id, &fingerprint, attempt);
        assert_eq!(snapshot.outcome, LedgerOutcome::NotApplied);
        guard
            .adjudicate_evidence_conflict_snapshot("op-1", snapshot)
            .unwrap();
        let receiver_e = receiver.clone();
        guard
            .dispatch_guarded(1_000, "op-3", Duration::from_secs(5), move |permit| {
                receiver_e.apply(permit)
            })
            .unwrap();
        assert_eq!(receiver.applied_count(), 2);
        assert_eq!(receiver.applied_attempts(), vec![1, 1]);
    }

    #[test]
    fn supervisor_fake_fence_timeout_detached_fence_lands_after_pause_commit() {
        // Dot 2026-12-20 03:16:40 race check, fence
        // timeout sub-case: a fence admitted before the
        // pause commit but detached by timeout may persist
        // its epoch after the commit. That landing is the
        // pre-commit admission completing — after the
        // commit no *new* fence is admitted (zero new
        // fence calls), the operation stays UNKNOWN until
        // its proof is recorded read-only from the ledger
        // snapshot, and recording unlocks no retry while
        // paused.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let (guard, receiver, mut approvals) = recovery_setup(&root);
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        let err = guard
            .dispatch_guarded(1_000, "op-1", Duration::from_secs(5), |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        let (dedup_id, fingerprint, attempt) = guard.unresolved_attempt("op-1").unwrap().unwrap();
        let fence_evidence = receiver.fence(&dedup_id, &fingerprint, attempt);
        assert_eq!(receiver.fence_calls(), 1);
        guard.reconcile("op-1", fence_evidence).unwrap();
        let receipt = ReconcileResolution::Applied {
            receipt_id: canonical_receipt_id(&dedup_id, &fingerprint, attempt),
            dedup_id: dedup_id.clone(),
            fingerprint: fingerprint.clone(),
            attempt,
        };
        let err = guard
            .dispatch_guarded(1_000, "op-2", Duration::from_secs(5), |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        // Fence admitted for op-2; the receiver call
        // blocks past the fence timeout and detaches.
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let receiver_a = receiver.clone();
        assert_eq!(
            guard
                .request_fence(
                    "op-2",
                    Duration::from_millis(100),
                    move |dedup_id, fingerprint, attempt| {
                        entered_tx.send(()).unwrap();
                        release_rx.recv().unwrap();
                        let answer = receiver_a.fence(dedup_id, fingerprint, attempt);
                        done_tx.send(()).unwrap();
                        answer
                    },
                )
                .unwrap_err()
                .code,
            "FENCE_TIMEOUT_UNKNOWN"
        );
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("op-2 fence entered");
        assert!(guard.unresolved_attempt("op-2").unwrap().is_some());
        // Pause commit, then the detached fence lands.
        assert_eq!(
            guard.reconcile("op-1", receipt).unwrap_err().code,
            "EVIDENCE_CONFLICT"
        );
        let (generation, seq) = receiver.ledger_position();
        guard
            .note_conflict_ledger_position("op-1", &generation, seq)
            .unwrap();
        assert!(guard.receiver_domain_paused().unwrap());
        release_tx.send(()).unwrap();
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("detached fence landed");
        assert_eq!(receiver.fence_calls(), 2);
        // No new fence admitted after the commit.
        let receiver_c = receiver.clone();
        assert_eq!(
            guard
                .request_fence(
                    "op-2",
                    Duration::from_secs(5),
                    move |dedup_id, fingerprint, attempt| {
                        receiver_c.fence(dedup_id, fingerprint, attempt)
                    }
                )
                .unwrap_err()
                .code,
            "RECEIVER_DOMAIN_PAUSED"
        );
        assert_eq!(receiver.fence_calls(), 2);
        assert!(guard.unresolved_attempt("op-2").unwrap().is_some());
        // The landed fence proof records read-only from
        // the ledger snapshot during the pause — local
        // evidence, no new receiver write, no retry.
        let (dedup2, fingerprint2, attempt2) = guard.unresolved_attempt("op-2").unwrap().unwrap();
        let snap2 = receiver.snapshot(&dedup2, &fingerprint2, attempt2);
        assert_eq!(snap2.outcome, LedgerOutcome::NotApplied);
        assert!(snap2.fence_epoch >= attempt2);
        guard
            .reconcile(
                "op-2",
                ReconcileResolution::NotAppliedFenced {
                    dedup_id: dedup2,
                    fingerprint: fingerprint2,
                    fenced_attempt: snap2.fence_epoch,
                    generation: snap2.generation.clone(),
                    authority: "fake-authority".to_string(),
                },
            )
            .unwrap();
        assert!(guard.receiver_domain_paused().unwrap());
        let receiver_d = receiver.clone();
        let err = guard
            .dispatch_guarded(1_000, "op-2", Duration::from_secs(5), move |permit| {
                receiver_d.apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "RECEIVER_DOMAIN_PAUSED");
        assert_eq!(receiver.apply_calls(), 0);
        // Adjudication unpauses; attempt 2 lands once.
        let snapshot = receiver.snapshot(&dedup_id, &fingerprint, attempt);
        guard
            .adjudicate_evidence_conflict_snapshot("op-1", snapshot)
            .unwrap();
        let receiver_e = receiver.clone();
        let (permit, ()) = guard
            .dispatch_guarded(1_000, "op-2", Duration::from_secs(5), move |permit| {
                receiver_e.apply(permit)
            })
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(receiver.applied_count(), 1);
        assert_eq!(receiver.applied_attempts(), vec![2]);
    }

    #[test]
    fn supervisor_fake_record_fence_admission_atomic_against_pause_commit() {
        // Dot 2026-12-20 03:16:40 race check, record-fence
        // half: `request_fence` (existing UNKNOWN record)
        // needs the same barrier pin as the checkpoint
        // fence — admission atomic with the pause check
        // under one flock hold. A check-then-call sequence
        // (paused check, drop lock, fence call) lets the
        // pause commit land mid-flight; this pin fails
        // under that mutation and passes only when the
        // commit waits behind the admitted fence.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let (guard, receiver, mut approvals) = recovery_setup(&root);
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        let err = guard
            .dispatch_guarded(1_000, "op-1", Duration::from_secs(5), |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        let (dedup_id, fingerprint, attempt) = guard.unresolved_attempt("op-1").unwrap().unwrap();
        let fence_evidence = receiver.fence(&dedup_id, &fingerprint, attempt);
        assert_eq!(receiver.fence_calls(), 1);
        guard.reconcile("op-1", fence_evidence).unwrap();
        let receipt = ReconcileResolution::Applied {
            receipt_id: canonical_receipt_id(&dedup_id, &fingerprint, attempt),
            dedup_id: dedup_id.clone(),
            fingerprint: fingerprint.clone(),
            attempt,
        };
        let err = guard
            .dispatch_guarded(1_000, "op-2", Duration::from_secs(5), |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        // Thread A: record fence for op-2 admitted, in
        // flight inside the receiver call.
        let (admitted_tx, admitted_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let receiver_a = receiver.clone();
        let thread_a = std::thread::spawn(move || {
            guard.request_fence(
                "op-2",
                Duration::from_secs(10),
                move |dedup_id, fingerprint, attempt| {
                    admitted_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    receiver_a.fence(dedup_id, fingerprint, attempt)
                },
            )
        });
        admitted_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("record fence admitted");
        // Thread B: pause commit must wait behind it.
        let (attempting_tx, attempting_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<String>();
        let root_b = root.clone();
        let thread_b = std::thread::spawn(move || {
            let guard_b = fake_guard_at(&root_b);
            attempting_tx.send(()).unwrap();
            let code = guard_b
                .reconcile("op-1", receipt)
                .unwrap_err()
                .code
                .to_string();
            done_tx.send(code).unwrap();
        });
        attempting_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("thread B attempting");
        assert!(
            done_rx.recv_timeout(Duration::from_millis(400)).is_err(),
            "pause commit landed while an admitted record fence was in flight"
        );
        release_tx.send(()).unwrap();
        thread_a.join().unwrap().unwrap();
        assert_eq!(receiver.fence_calls(), 2);
        assert_eq!(
            done_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            "EVIDENCE_CONFLICT"
        );
        thread_b.join().unwrap();
        let guard = fake_guard_at(&root);
        assert!(guard.receiver_domain_paused().unwrap());
        // After the commit: no new fence or apply admitted.
        let receiver_c = receiver.clone();
        assert_eq!(
            guard
                .request_fence(
                    "op-2",
                    Duration::from_secs(5),
                    move |dedup_id, fingerprint, attempt| {
                        receiver_c.fence(dedup_id, fingerprint, attempt)
                    }
                )
                .unwrap_err()
                .code,
            "RECEIVER_DOMAIN_PAUSED"
        );
        assert_eq!(receiver.fence_calls(), 2);
        let receiver_d = receiver.clone();
        let err = guard
            .dispatch_guarded(1_000, "op-4", Duration::from_secs(5), move |permit| {
                receiver_d.apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "RECEIVER_DOMAIN_PAUSED");
        assert_eq!(receiver.apply_calls(), 0);
    }

    #[test]
    fn supervisor_fake_recovery_r2_missing_journal_zero_revived_fresh_zero() {
        // Consumed approval, journal file absent: cannot prove the
        // intent was never journalled (deleted journal looks the
        // same), so zero revived and fresh approval dispatches 0.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let (guard, receiver, mut approvals) = recovery_setup(&root);
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        let appr1 = approvals.issue(&guard, 1_000, "op-1").unwrap();
        burn_approval_legacy(&root, &appr1);
        assert!(!root.join("supervisor/ledger.intent.json").exists());
        let mut approvals = reopen_approvals(&root);
        assert!(approvals.find(&appr1).unwrap().consumed);
        assert_eq!(
            approvals.recover_against_journal(&guard).unwrap_err(),
            "JOURNAL_MISSING"
        );
        assert!(approvals.find(&appr1).unwrap().consumed);
        let appr2 = approvals.issue(&guard, 1_000, "op-1").unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr2,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "JOURNAL_UNCERTAIN"
        );
        assert_eq!(receiver.apply_calls(), 0);
        assert_eq!(receiver.applied_count(), 0);
        // Gate refusal burns nothing.
        assert!(!approvals.find(&appr2).unwrap().consumed);
    }

    #[test]
    fn supervisor_fake_recovery_r3_corrupt_journal_zero_revived_fresh_zero() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let (guard, receiver, mut approvals) = recovery_setup(&root);
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        let appr1 = approvals.issue(&guard, 1_000, "op-1").unwrap();
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            &appr1,
            "op-1",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (1, 1));
        // Second approval consumed before its intent journalled.
        let appr2 = approvals.issue(&guard, 1_000, "op-2").unwrap();
        burn_approval_legacy(&root, &appr2);
        std::fs::write(root.join("supervisor/ledger.intent.json"), b"corrupt").unwrap();
        let mut approvals = reopen_approvals(&root);
        assert_eq!(
            approvals.recover_against_journal(&guard).unwrap_err(),
            "INTENT_INVALID"
        );
        // No partial revive, in memory or persisted.
        assert!(approvals.find(&appr1).unwrap().consumed);
        assert!(approvals.find(&appr2).unwrap().consumed);
        let persisted = reopen_approvals(&root);
        assert!(persisted.find(&appr2).unwrap().consumed);
        let appr3 = approvals.issue(&guard, 1_000, "op-2").unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr3,
                "op-2",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "JOURNAL_UNCERTAIN"
        );
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (1, 1));
        assert!(!approvals.find(&appr3).unwrap().consumed);
    }

    #[test]
    fn supervisor_fake_recovery_r4_stale_journal_zero_revived_fresh_zero() {
        // Valid MAC, stale contents: intent for op-1 is missing
        // from the restored snapshot. Without a freshness anchor
        // this is indistinguishable from never-journalled, so
        // zero revived and fresh approval dispatches 0.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let (guard, receiver, mut approvals) = recovery_setup(&root);
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        let appr0 = approvals.issue(&guard, 1_000, "op-0").unwrap();
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            &appr0,
            "op-0",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        let journal = root.join("supervisor/ledger.intent.json");
        let stale = std::fs::read(&journal).unwrap();
        let appr1 = approvals.issue(&guard, 1_000, "op-1").unwrap();
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            &appr1,
            "op-1",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (2, 2));
        std::fs::write(&journal, stale).unwrap();
        let mut approvals = reopen_approvals(&root);
        // The freshness anchor now detects the restored
        // journal before the approval comparison runs, so
        // recovery names it exactly (Dot 2026-12-20
        // 05:22:19); the gate stays closed either way.
        assert_eq!(
            approvals.recover_against_journal(&guard).unwrap_err(),
            "JOURNAL_STALE_ANCHOR_AHEAD"
        );
        assert!(approvals.find(&appr1).unwrap().consumed);
        let appr2 = approvals.issue(&guard, 1_000, "op-1").unwrap();
        // Dispatch stays behind the closed recovery gate
        // (JOURNAL_UNCERTAIN); the anchor's exact verdict
        // above is what closed it.
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr2,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "JOURNAL_UNCERTAIN"
        );
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (2, 2));
        assert!(!approvals.find(&appr2).unwrap().consumed);
    }

    #[test]
    fn supervisor_fake_anchor_missing_closed_zero_calls() {
        // Freshness anchor (Dot 2026-12-20 05:22:19): with
        // the trusted anchor missing, dispatch is closed
        // at the supervisor level too — zero receiver
        // calls, approval neither consumed nor revived —
        // and restoring the witnessed anchor reopens the
        // healthy path exactly once.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let (guard, receiver, mut approvals) = recovery_setup(&root);
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        let appr1 = approvals.issue(&guard, 1_000, "op-1").unwrap();
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            &appr1,
            "op-1",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (1, 1));
        let anchor = root.join("supervisor/ledger.anchor");
        let anchor_bytes = std::fs::read(&anchor).unwrap();
        std::fs::remove_file(&anchor).unwrap();
        let appr2 = approvals.issue(&guard, 1_000, "op-2").unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr2,
                "op-2",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "JOURNAL_ANCHOR_UNAVAILABLE"
        );
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (1, 1));
        assert!(!approvals.find(&appr2).unwrap().consumed);
        std::fs::write(&anchor, &anchor_bytes).unwrap();
        // Recovery is explicit: reclassify against the
        // restored witnessed journal, then the same
        // approval dispatches exactly once.
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr2,
                "op-2",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap(),
            "ledger:op-2"
        );
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (2, 2));
    }

    #[test]
    fn supervisor_fake_recovery_r1_dispatch_during_recovery_refused() {
        // R1: while recovery is in progress, dispatch is not
        // admitted — zero receiver calls, approval neither
        // consumed nor revived. After healthy recovery the same
        // approval dispatches exactly once.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let (guard, receiver, mut approvals) = recovery_setup(&root);
        let appr1 = approvals.issue(&guard, 1_000, "op-1").unwrap();
        let receiver_in_barrier = receiver.clone();
        let appr_in_barrier = appr1.clone();
        let result = approvals.recover_with_barrier(&guard, |approvals| {
            assert_eq!(
                supervisor_fake_dispatch_approved(
                    &guard,
                    approvals,
                    &appr_in_barrier,
                    "op-1",
                    1_000,
                    Duration::from_secs(5),
                    receiver_in_barrier.clone(),
                )
                .unwrap_err(),
                "RECOVERY_IN_PROGRESS"
            );
        });
        assert_eq!(result.unwrap(), 0);
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (0, 0));
        assert!(!approvals.find(&appr1).unwrap().consumed);
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            &appr1,
            "op-1",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (1, 1));
    }

    #[test]
    fn supervisor_fake_recovery_r3_positive_control_healthy_dispatches() {
        // R3 positive control (Dot 22:59): a gate that blocks
        // everything would pass R2-R4; healthy recovery must let
        // a normal approved dispatch through exactly once.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let (guard, receiver, mut approvals) = recovery_setup(&root);
        let appr0 = approvals.issue(&guard, 1_000, "op-0").unwrap();
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            &appr0,
            "op-0",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        // Restart with journal bearing the consumed approval:
        // healthy, fresh approved dispatch still works.
        let mut approvals = reopen_approvals(&root);
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        let appr1 = approvals.issue(&guard, 1_000, "op-1").unwrap();
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            &appr1,
            "op-1",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (2, 2));
    }

    #[test]
    fn supervisor_fake_recovery_r5_checkpoint_evidence_fresh_exactly_one() {
        // R5 (Dot 22:59 guard): consumed-before-intent with a
        // present, valid journal. Fresh approval alone still
        // dispatches 0 (journal alone cannot distinguish this
        // from R4 stale). Only checkpoint evidence — receiver
        // fence proving attempt 1 never applied, journalled as
        // Fenced — reopens the gate; then the same fresh approval
        // (refusal burned nothing) dispatches exactly one effect
        // as attempt 2, and the consumed approval stays spent.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let (guard, receiver, mut approvals) = recovery_setup(&root);
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        let appr0 = approvals.issue(&guard, 1_000, "op-0").unwrap();
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            &appr0,
            "op-0",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (1, 1));
        let appr1 = approvals.issue(&guard, 1_000, "op-1").unwrap();
        burn_approval_legacy(&root, &appr1);
        let mut approvals = reopen_approvals(&root);
        assert_eq!(
            approvals.recover_against_journal(&guard).unwrap_err(),
            "JOURNAL_UNCERTAIN"
        );
        assert!(approvals.find(&appr1).unwrap().consumed);
        let appr2 = approvals.issue(&guard, 1_000, "op-1").unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr2,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "JOURNAL_UNCERTAIN"
        );
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (1, 1));
        assert!(!approvals.find(&appr2).unwrap().consumed);
        // Checkpoint evidence: fence attempt 1 at the receiver,
        // journal it, reclassify healthy.
        assert_eq!(
            approvals
                .confirm_checkpoint_no_dispatch(&guard, &receiver, &appr1, 1_000)
                .unwrap(),
            0
        );
        assert!(guard.journal_has_approval(&appr1).unwrap());
        assert!(approvals.find(&appr1).unwrap().consumed);
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            &appr2,
            "op-1",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (2, 2));
        assert_eq!(receiver.applied_attempts(), vec![1, 2]);
        // Consumed approval never revives, even now.
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr1,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "APPROVAL_CONSUMED"
        );
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (2, 2));
    }

    #[test]
    fn supervisor_fake_recovery_fence_one_missing_other_stays_uncertain() {
        // Dot 23:37 scope guard: a receiver fence is a valid
        // substitute for that exact operation only. With two
        // consumed-but-absent approvals, fencing one must not
        // make the remaining missing journal history healthy:
        // gate stays closed, fresh approval dispatches 0, until
        // the second operation is fenced too. Both consumed
        // approvals stay spent throughout.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let (guard, receiver, mut approvals) = recovery_setup(&root);
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        let appr0 = approvals.issue(&guard, 1_000, "op-0").unwrap();
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            &appr0,
            "op-0",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (1, 1));
        let appr1 = approvals.issue(&guard, 1_000, "op-1").unwrap();
        let appr2 = approvals.issue(&guard, 1_000, "op-2").unwrap();
        for appr in [&appr1, &appr2] {
            burn_approval_legacy(&root, appr);
        }
        let mut approvals = reopen_approvals(&root);
        assert_eq!(
            approvals.recover_against_journal(&guard).unwrap_err(),
            "JOURNAL_UNCERTAIN"
        );
        // Fence op-1 only: recorded, but recovery stays uncertain
        // because op-2's history is still missing.
        assert_eq!(
            approvals
                .confirm_checkpoint_no_dispatch(&guard, &receiver, &appr1, 1_000)
                .unwrap_err(),
            "JOURNAL_UNCERTAIN"
        );
        assert!(guard.journal_has_approval(&appr1).unwrap());
        assert!(!guard.journal_has_approval(&appr2).unwrap());
        let fresh = approvals.issue(&guard, 1_000, "op-1").unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &fresh,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "JOURNAL_UNCERTAIN"
        );
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (1, 1));
        assert!(!approvals.find(&fresh).unwrap().consumed);
        // Fence op-2 as well: now recovery is healthy and the
        // same fresh approval dispatches op-1 exactly once as
        // attempt 2; both consumed approvals stay spent.
        assert_eq!(
            approvals
                .confirm_checkpoint_no_dispatch(&guard, &receiver, &appr2, 1_000)
                .unwrap(),
            0
        );
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            &fresh,
            "op-1",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        assert_eq!((receiver.apply_calls(), receiver.applied_count()), (2, 2));
        assert_eq!(receiver.applied_attempts(), vec![1, 2]);
        for spent in [&appr1, &appr2] {
            assert!(approvals.find(spent).unwrap().consumed);
        }
    }

    #[test]
    fn supervisor_fake_concurrent_same_approval_exactly_one_intent_one_call() {
        // Dot 2026-12-20 04:30:49 concurrent positive check:
        // same approval, two cooperating callers — exactly
        // 1 intent and 1 receiver call. The journal commit
        // point plus the flock serialize the race: the
        // loser reads the journal-borne approval as spent.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let guard = fake_guard_at(&root);
        guard.commit(b"v1", 9_999_999_999).unwrap();
        let receiver = Arc::new(FakeReceiver::new(50));
        let mut approvals = reopen_approvals(&root);
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        let appr = approvals.issue(&guard, 1_000, "op-1").unwrap();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let results: Vec<Result<String, String>> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..2)
                .map(|_| {
                    let barrier = barrier.clone();
                    let receiver = receiver.clone();
                    let appr = appr.clone();
                    let guard = &guard;
                    let root = &root;
                    scope.spawn(move || {
                        let mut approvals = reopen_approvals(root);
                        assert_eq!(approvals.recover_against_journal(guard).unwrap(), 0);
                        barrier.wait();
                        supervisor_fake_dispatch_approved(
                            guard,
                            &mut approvals,
                            &appr,
                            "op-1",
                            1_000,
                            Duration::from_secs(5),
                            receiver,
                        )
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let oks = results.iter().filter(|r| r.is_ok()).count();
        let consumed_refusals = results
            .iter()
            .filter(|r| matches!(r, Err(e) if e == "APPROVAL_CONSUMED"))
            .count();
        assert_eq!((oks, consumed_refusals), (1, 1), "results: {results:?}");
        assert_eq!(receiver.apply_calls(), 1);
        assert_eq!(receiver.applied_count(), 1);
        let ids = guard.journal_approval_ids().unwrap().unwrap();
        assert_eq!(ids.iter().filter(|id| *id == &appr).count(), 1);
        let approvals = reopen_approvals(&root);
        assert!(approvals.find(&appr).unwrap().consumed);
    }

    #[test]
    fn supervisor_fake_recovery_heals_consumed_cache_from_journal() {
        // Journal bears the approval, store cache says
        // false (crash after the journal commit, before the
        // cache write): recovery heal-forwards the flag to
        // spent and persists it. The approval never becomes
        // usable again.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let guard = fake_guard_at(&root);
        guard.commit(b"v1", 9_999_999_999).unwrap();
        let receiver = Arc::new(FakeReceiver::new(0));
        let mut approvals = reopen_approvals(&root);
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        let appr = approvals.issue(&guard, 1_000, "op-1").unwrap();
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            &appr,
            "op-1",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        // Roll the cache back to the pre-heal state a crash
        // would leave: flag false, MAC valid (persisted by
        // the store itself, not an edit).
        let mut crashed = reopen_approvals(&root);
        crashed
            .records
            .iter_mut()
            .find(|r| r.approval_id == appr)
            .unwrap()
            .consumed = false;
        crashed.persist().unwrap();
        let mut approvals = reopen_approvals(&root);
        assert!(!approvals.find(&appr).unwrap().consumed);
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        assert!(approvals.find(&appr).unwrap().consumed);
        let persisted = reopen_approvals(&root);
        assert!(persisted.find(&appr).unwrap().consumed);
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "APPROVAL_CONSUMED"
        );
        assert_eq!(receiver.apply_calls(), 1);
    }

    #[test]
    fn supervisor_fake_journal_unreadable_zero_calls_until_recovery() {
        // Journal unreadable: zero receiver calls until
        // recovery verifies the journal (Dot 04:30:49).
        // The approval was never committed anywhere, so
        // once the journal is restored and recovery
        // re-verifies, the same approval dispatches exactly
        // once. (The write-error sub-cases themselves are
        // pinned at lib level with fault injection; this
        // pin covers the supervisor gate.)
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let guard = fake_guard_at(&root);
        guard.commit(b"v1", 9_999_999_999).unwrap();
        let receiver = Arc::new(FakeReceiver::new(0));
        let mut approvals = reopen_approvals(&root);
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        let appr = approvals.issue(&guard, 1_000, "op-1").unwrap();
        let journal_path = root.join("supervisor/ledger.intent.json");
        std::fs::create_dir(&journal_path).unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "INTENT_UNAVAILABLE"
        );
        assert_eq!(receiver.apply_calls(), 0);
        assert!(!approvals.find(&appr).unwrap().consumed);
        // The unreadable journal closed the recovery gate:
        // a same-process retry also dispatches zero.
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard,
                &mut approvals,
                &appr,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver.clone(),
            )
            .unwrap_err(),
            "JOURNAL_UNCERTAIN"
        );
        assert_eq!(receiver.apply_calls(), 0);
        // Journal restored: recovery verifies (absent,
        // MAC-valid read) and the same approval dispatches
        // exactly once.
        std::fs::remove_dir(&journal_path).unwrap();
        assert_eq!(approvals.recover_against_journal(&guard).unwrap(), 0);
        supervisor_fake_dispatch_approved(
            &guard,
            &mut approvals,
            &appr,
            "op-1",
            1_000,
            Duration::from_secs(5),
            receiver.clone(),
        )
        .unwrap();
        assert_eq!(receiver.apply_calls(), 1);
        assert_eq!(receiver.applied_count(), 1);
    }

    #[test]
    fn supervisor_fake_generation_change_fence_alone_zero_new_calls() {
        // Dot 2026-12-20 04:30:49 fake test, exact: effect
        // applied in generation 1, supervisor outcome lost
        // (UNKNOWN), receiver generation changes to an
        // empty ledger, fresh fence recorded — new apply
        // calls 0. The original receipt is the trusted
        // handoff that resolves; counts stay 1/1.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let guard1 = fake_guard_at_gen(&root, "fake-gen-1");
        guard1.commit(b"v1", 9_999_999_999).unwrap();
        let receiver1 = Arc::new(FakeReceiver::new_generation(300, "fake-gen-1"));
        let mut approvals = reopen_approvals(&root);
        assert_eq!(approvals.recover_against_journal(&guard1).unwrap(), 0);
        let appr1 = approvals.issue(&guard1, 1_000, "op-1").unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard1,
                &mut approvals,
                &appr1,
                "op-1",
                1_000,
                Duration::from_millis(50),
                receiver1.clone(),
            )
            .unwrap_err(),
            "EFFECT_TIMEOUT_UNKNOWN"
        );
        // The stalled attempt lands in generation 1.
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(receiver1.applied_count(), 1);
        // Generation change: empty ledger, new guard trust.
        let guard2 = fake_guard_at_gen(&root, "fake-gen-2");
        let receiver2 = Arc::new(FakeReceiver::new_generation(0, "fake-gen-2"));
        let mut approvals = reopen_approvals(&root);
        assert_eq!(approvals.recover_against_journal(&guard2).unwrap(), 0);
        let (dedup_id, fingerprint, attempt) = guard2.unresolved_attempt("op-1").unwrap().unwrap();
        let fresh_fence = receiver2.fence(&dedup_id, &fingerprint, attempt);
        assert_eq!(
            guard2.reconcile("op-1", fresh_fence).unwrap_err().code,
            "GENERATION_HANDOFF_REQUIRED"
        );
        let appr2 = approvals.issue(&guard2, 1_000, "op-1").unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard2,
                &mut approvals,
                &appr2,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver2.clone(),
            )
            .unwrap_err(),
            "OPERATION_UNKNOWN"
        );
        assert_eq!(receiver2.apply_calls(), 0);
        assert_eq!(receiver2.applied_count(), 0);
        assert!(!approvals.find(&appr2).unwrap().consumed);
        // Trusted handoff: the original generation-1
        // receipt resolves; no new effect anywhere.
        let receipt = receiver1.lookup(&dedup_id).unwrap();
        guard2.reconcile("op-1", receipt).unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard2,
                &mut approvals,
                &appr2,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver2.clone(),
            )
            .unwrap_err(),
            "OPERATION_ALREADY_RESOLVED"
        );
        assert_eq!(receiver2.apply_calls(), 0);
        assert_eq!(receiver1.applied_count(), 1);
    }

    #[test]
    fn supervisor_fake_generation_handoff_positive_exactly_one_retry() {
        // Positive handoff: attempt 1 fenced in generation
        // 1 before it could apply, generation changes, the
        // current-generation fence completes containment —
        // attempt 2 applies exactly once in generation 2.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let guard1 = fake_guard_at_gen(&root, "fake-gen-1");
        guard1.commit(b"v1", 9_999_999_999).unwrap();
        let receiver1 = Arc::new(FakeReceiver::new_generation(300, "fake-gen-1"));
        let mut approvals = reopen_approvals(&root);
        assert_eq!(approvals.recover_against_journal(&guard1).unwrap(), 0);
        let appr1 = approvals.issue(&guard1, 1_000, "op-1").unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard1,
                &mut approvals,
                &appr1,
                "op-1",
                1_000,
                Duration::from_millis(50),
                receiver1.clone(),
            )
            .unwrap_err(),
            "EFFECT_TIMEOUT_UNKNOWN"
        );
        // Fence generation 1 while the attempt is stalled:
        // authoritative NotApplied from the dispatch
        // generation; the stalled attempt is then rejected.
        let (dedup_id, fingerprint, attempt) = guard1.unresolved_attempt("op-1").unwrap().unwrap();
        let old_fence = receiver1.fence(&dedup_id, &fingerprint, attempt);
        guard1.reconcile("op-1", old_fence).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(receiver1.applied_count(), 0);
        assert_eq!(receiver1.fenced_rejects(), 1);
        // Generation change: the Fenced record alone does
        // not unlock attempt 2.
        let guard2 = fake_guard_at_gen(&root, "fake-gen-2");
        let receiver2 = Arc::new(FakeReceiver::new_generation(0, "fake-gen-2"));
        let mut approvals = reopen_approvals(&root);
        assert_eq!(approvals.recover_against_journal(&guard2).unwrap(), 0);
        let appr2 = approvals.issue(&guard2, 1_000, "op-1").unwrap();
        assert_eq!(
            supervisor_fake_dispatch_approved(
                &guard2,
                &mut approvals,
                &appr2,
                "op-1",
                1_000,
                Duration::from_secs(5),
                receiver2.clone(),
            )
            .unwrap_err(),
            "GENERATION_HANDOFF_REQUIRED"
        );
        assert_eq!(receiver2.apply_calls(), 0);
        assert!(!approvals.find(&appr2).unwrap().consumed);
        // Current-generation fence completes the handoff;
        // the same fresh approval applies exactly once.
        let current_fence = receiver2.fence(&dedup_id, &fingerprint, attempt);
        guard2.reconcile("op-1", current_fence).unwrap();
        supervisor_fake_dispatch_approved(
            &guard2,
            &mut approvals,
            &appr2,
            "op-1",
            1_000,
            Duration::from_secs(5),
            receiver2.clone(),
        )
        .unwrap();
        assert_eq!(receiver2.apply_calls(), 1);
        assert_eq!(receiver2.applied_count(), 1);
        assert_eq!(receiver2.applied_attempts(), vec![2]);
        assert_eq!(receiver1.applied_count(), 0);
    }
}
