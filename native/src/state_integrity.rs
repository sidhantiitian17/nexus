//! State integrity / rollback guard (STATE-INTEGRITY-01).
//!
//! Threat tiers, stated honestly:
//! (a) agent-API access only — MAC + monotonic counter fully apply.
//! (b) same-UID shell file write — NOT established by this module.
//!     A separate counter directory is not a permission boundary,
//!     and nothing here keeps the key unreadable to a same-UID
//!     process. Isolated tests prove module behaviour under their
//!     assumptions only. Restoring an old (state, counter) *pair*
//!     is undetectable in-band; a test encodes that limit.
//! (c) separate writer process holding key + trusted counter
//!     outside the agent's reach — the deployment this module is
//!     built for; the module alone does not create that boundary.
//!     Only claim this tier when that deployment is proven.
//!
//! Serialization: commit and load (including interrupted-commit
//! healing) hold an exclusive flock on a lock file beside the
//! counter, so cooperating trusted writers cannot claim the same
//! version or race a heal. The flock does not stop a same-UID
//! attacker who ignores it — see tier (b).
//!
//! Dispatch wiring (Dot/Claude 2026-12-19 decisive checks):
//! `dispatch_guarded` is the seam an effect path calls. Only a plain
//! `Current` load dispatches; a rejected load and an ambiguous
//! recovered-interrupted-commit load both dispatch zero effects.
//! The counter flock is held across load + effect, so a cooperating
//! writer cannot advance or roll state between the check and the
//! effect (TOCTOU); a same-UID attacker ignoring the flock is still
//! tier (b), not established. The effect runs on a spawned thread
//! with a caller-supplied bounded timeout: a stalling receiver
//! cannot hold the writer lock past that bound, and a timeout is
//! UNKNOWN (the effect may still land), never safe-to-retry. The
//! detached thread itself is only bounded by process isolation —
//! one more reason the supervisor, not the agent, owns dispatch.
//!
//! Operation identity is the caller's approved-operation id, never
//! the state version: two distinct operations at the same version
//! must not collapse, and a retry of one operation keeps its id.
//! The permit binds operation id + state version + payload in a
//! fingerprint; reusing an id for a different payload conflicts.
//! A MAC'd intent journal beside the counter records each operation
//! Pending before its effect runs, then Resolved or Unknown. An
//! unresolved (Pending/Unknown) operation blocks all further
//! dispatch for this state — recovery making state `Current` is
//! not permission to resend it. Only `reconcile` with receiver
//! evidence clears it, and reconcile itself dispatches nothing.
//! NotApplied evidence must be fenced (Dot 2026-12-19 21:36): an
//! empty receiver ledger during a stalled request proves nothing,
//! because the stalled attempt may still late-apply. A negative
//! lookup therefore keeps the operation UNKNOWN; NotApplied is
//! accepted only with a receiver fence proof bound to the exact
//! dedup id, fingerprint, and attempt in the journal, meaning the
//! receiver guarantees that attempt can never apply. A fenced
//! operation may dispatch fresh as the next attempt; the receiver
//! rejects the fenced attempt if it arrives late. The receiver
//! must still honour the dedup id and fingerprint: the journal is
//! bounded and local, receiver dedup is the second line. The
//! effect closure must not call back into this guard (commit/load
//! would deadlock on the flock).
//!
//! Approval is verified, never asserted by the caller (Dot 21:36):
//! `dispatch_guarded_authorized` runs a supervisor-supplied
//! authorize hook against the exact permit under the flock, before
//! any intent is journalled. A mismatch (unknown, consumed, or
//! wrong-action approval) dispatches zero effects and leaves no
//! Pending record — a clean refusal, not an UNKNOWN. The plain
//! `dispatch_guarded` is the same path with an always-allow hook,
//! for callers whose approval is established elsewhere; the
//! supervisor fake path uses the authorized form against its
//! trusted approval records. A caller's string operation id alone
//! is never approval. The journal record binds the approval id
//! that authorized the intent, and the journal write is the
//! sole consumption commit point (Dot 2026-12-20 04:30:49):
//! the authorize hook verifies only, the Pending journal
//! record binding the approval id is the durable proof it is
//! spent, and the guard itself refuses any approval the
//! journal bears (`APPROVAL_CONSUMED`) whatever any other
//! cache says. The approval store's `consumed` flag is a
//! derived cache that recovery heal-forwards from the
//! journal. A crash before the journal commit therefore
//! leaves both records absent — verified by a MAC-valid
//! journal read, never by a failed read — and the approval
//! stays usable; a commit error with uncertain outcome
//! dispatches zero receiver calls until the journal is
//! re-read under the flock and the commit verified
//! (Pending found → UNKNOWN, never auto-resend). The
//! consumed-but-absent state can then arise only from
//! journal deletion/rollback or a legacy store, and the
//! interim recovery posture for it stands (Dot 22:43 +
//! 22:59): recovery never auto-revives, uncertain recovery
//! gates even fresh approvals to zero dispatch, and the
//! only reopening is checkpoint evidence — a receiver fence
//! proving attempt 1 never applied, recorded as a Fenced
//! journal record binding the consumed approval
//! (`record_checkpoint_fenced`), after which a fresh
//! approval may dispatch exactly once as the next attempt.
//! Any journalled intent — Pending, Unknown, Fenced,
//! Resolved, or EvidenceConflict — keeps its approval
//! consumed forever. Fence proofs are generation-scoped
//! (Dot 04:30:49): a proof speaks only for its ledger
//! generation, so after a receiver generation change a
//! retry needs the trusted handoff — the dispatch
//! generation's authoritative outcome (original receipt,
//! or its NotApplied) plus a fence in the current
//! generation proving the old attempt can no longer apply
//! anywhere. A new generation's fence alone unlocks
//! nothing (`GENERATION_HANDOFF_REQUIRED`, zero resend);
//! the journal records which handoff halves have landed,
//! and a Fenced record whose fence is not backed by the
//! current generation refuses dispatch before the
//! authorize hook.
//! Contradictory matching evidence (fence and receipt for the
//! same attempt, either order) is `EvidenceConflict` (Dot
//! 2026-12-20 02:03): the receiver broke a guarantee, so a
//! retry converging via its dedup would trust the guarantee
//! class that just failed. The conflict is journalled and
//! pauses consequential writes for the whole receiver trust
//! domain (Dot 02:15, sharpened 02:29): a contradiction
//! impeaches the guarantee class, not one operation. The
//! pause is derived from the journal — any `EvidenceConflict`
//! record in the domain pauses it — so it survives restart
//! with no separate flag to diverge. Domain-paused dispatch
//! refuses `RECEIVER_DOMAIN_PAUSED` before the authorize hook
//! (zero receiver calls, no approval burned, no Pending
//! record); the conflicted operation itself keeps
//! `EVIDENCE_CONFLICT`. The pause covers fence *requests*,
//! not evidence recording (Dot 2026-12-20 03:16:40):
//! requesting a fence persists an epoch at the receiver —
//! a consequential write — so admission is atomic with
//! the pause check under one flock hold
//! (`request_fence`, `request_checkpoint_fence`): while
//! paused the fence closure never runs, and a pause
//! commit cannot land between check and call. Checking
//! `receiver_domain_paused` and calling the receiver as
//! separate steps would be a TOCTOU race a sequential
//! test cannot catch; barrier tests pin admission
//! against pause commit for both dispatch (flock held
//! across journal check + effect) and fencing.
//! Recording already-issued evidence is local journal
//! work and stays allowed during the pause: a healthy
//! operation's exact-match `Applied` receipt or fence
//! proof records, new contradictions record (extending
//! the pause), but no ordinary receipt or proof clears
//! an existing conflict, unpauses the domain, or unlocks
//! a retry. The pause never claims in-flight writes were
//! cancelled (Dot 02:29:32): an effect or fence admitted
//! before the pause commit completes, and its outcome is
//! reconciled read-only; only *new* apply/fence
//! admissions after the commit are zero. Unresolved
//! (Pending/Unknown) blocking stays state-wide, not
//! domain-scoped: while state and invariants are shared, a
//! different receiver mutating the same balance, quota, or
//! record is not independent, so the independent-receiver
//! control is a separate guard over separate state.
//!
//! Trust domain is explicit and journal-bound: each intent
//! record carries `trust_domain` (receiver identity + ledger
//! partition + fence authority; two endpoints sharing one
//! ledger are one domain). Records written before the field
//! existed default to the whole receiver. Isolation is never
//! a config assertion alone — separate ledger seq-space and
//! fence authority are what make a second domain, and the
//! default stays the whole receiver.
//!
//! Resume is ledger-snapshot adjudication only. A verdict
//! must be one linearizable snapshot `(generation, seq,
//! outcome, fence_epoch)` from the trusted ledger authority
//! — outcome and fence from separate reads could pair a
//! pre-apply outcome with a post-apply fence, or mix
//! replicas. `ledger_seq` is comparable only inside its
//! trusted ledger generation (Dot 02:29:32): a higher seq
//! from a wrong generation, or an unknown authority, never
//! clears a pause. The snapshot seq must reach the
//! conflict-time ledger position noted in the journal
//! (`note_conflict_ledger_position`, from a read-only lookup
//! at conflict time), and a NotApplied verdict additionally
//! requires `fence_epoch >= attempt` in that same snapshot.
//! An operator decision alone never unlocks a retry
//! (`OPERATOR_VERDICT_INSUFFICIENT`): the operator may attach
//! ledger evidence and record a review, but the ledger
//! snapshot is the verdict. If the ledger is permanently
//! unavailable the operation stays blocked — fail-closed —
//! and the only escape is a receiver-signed statement, which
//! is ledger evidence, not an operator assertion. The pause
//! lifts only when the domain holds zero `EvidenceConflict`
//! records. A snapshot speaks only for its own ledger
//! (Dot 2026-12-20 05:22:19): cross-generation
//! adjudication requires the dispatch generation's
//! authoritative outcome carried explicitly in the
//! snapshot (`prior_outcome`); a new ledger's consistent
//! empty read completes no handoff. The carried outcome
//! must name the dispatch generation's own ledger
//! authority (`prior_outcome.authority`, bound at journal
//! time as `dispatch_authority`): an unknown or mismatched
//! authority refuses closed and the conflict stands. A
//! carried NotApplied additionally needs freshness inside
//! the dispatch generation: the dispatch-time ledger
//! baseline pinned set-once before any conflict
//! (`pin_dispatch_ledger_baseline`) with
//! `prior_outcome.seq >= baseline` — a same-generation
//! compare only; a seq from one generation is never
//! compared against another generation's seq. When the
//! conflict was pinned in the dispatch generation itself,
//! the threshold is `max(baseline, conflict_seq)`. With
//! no baseline pinned, freshness rests on the handoff's
//! authoritative cutoff: the dispatch authority's own
//! attestation plus fence finality (`fence_epoch >=
//! attempt`), and `prior_outcome.seq` is that authority's
//! attested cutoff, not a cross-generation threshold.
//! The seq threshold is freshness only and never
//! substitutes for fence finality; when neither a pinned
//! baseline nor a matching-authority cutoff with fence
//! finality is available, the conflict stands (UNKNOWN,
//! zero resend). Currency rests on the
//! journal plus, when configured, its trusted freshness
//! anchor: the journal chains every commit
//! `(version, prev_digest)` and the anchor witnesses the
//! highest committed digest, so a restored old journal
//! refuses `JOURNAL_STALE_ANCHOR_AHEAD`, a missing anchor
//! refuses closed, and a journal one chained commit ahead
//! (crash between journal commit and anchor update) heals
//! the anchor forward with no auto-resend. Without an
//! anchor, a paired rollback of journal and counter
//! remains undetectable in-band — the tier-(b) limit; with
//! one, a paired restore of journal and anchor together
//! is the corresponding limit, so the anchor store must
//! sit outside the restoring party's reach.
//!
//! Commit protocol (crash-consistent, Dot's interrupted-write case):
//! write state v+1 (temp + fsync + rename + dir fsync), then advance
//! the counter the same way. A crash between the two leaves state
//! ahead by exactly one: load recovers and heals the counter forward,
//! never backward. Ahead by more than one fails closed.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, PartialEq, Eq)]
pub struct StateError {
    pub code: &'static str,
}

impl StateError {
    fn new(code: &'static str) -> Self {
        Self { code }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum LoadOutcome {
    Current { version: u64, payload: Vec<u8> },
    RecoveredInterruptedCommit { version: u64, payload: Vec<u8> },
}

/// What a dispatched effect is authorized against: the exact state
/// version and payload that passed the guard, the caller's approved
/// operation id, the receiver dedup id (`<state_id>:<operation_id>`,
/// stable across retries of the same operation, distinct for
/// distinct operations at the same version), and a fingerprint
/// binding operation + version + payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchPermit {
    pub version: u64,
    pub payload: Vec<u8>,
    pub operation_id: String,
    pub dedup_id: String,
    pub fingerprint: String,
    /// Attempt epoch for this operation: 1 for the first dispatch,
    /// incremented after a fenced NotApplied. The receiver rejects
    /// attempts at or below its fence epoch for the dedup id.
    pub attempt: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DispatchError<E> {
    /// State/journal rejected by the guard; the effect never ran.
    State(StateError),
    /// Interrupted commit healed during this load. Ambiguous for
    /// dispatch: zero effects; retry loads plain `Current`.
    AmbiguousRecovered { version: u64 },
    /// An operation's effect outcome is unresolved (error, timeout,
    /// or crash-pending intent). Zero effects; reconcile with
    /// receiver evidence, never blind-resend.
    UnknownUnresolved { operation_id: String },
    /// This operation already resolved; zero new effects.
    AlreadyResolved { operation_id: String },
    /// Receiver evidence for this operation contradicts itself
    /// (matching fence and receipt for the same attempt): the
    /// receiver broke a guarantee, so its dedup cannot be
    /// trusted to converge a retry. Zero effects, approval not
    /// consulted or burned; exit only via ledger-snapshot
    /// adjudication (`adjudicate_evidence_conflict_snapshot`).
    EvidenceConflict { operation_id: String },
    /// Another operation in this receiver trust domain holds
    /// an `EvidenceConflict`: consequential writes pause for
    /// the whole domain, not just the conflicted operation
    /// (Dot 2026-12-20 02:15). Zero effects, approval not
    /// consulted or burned, no Pending record. Distinct from
    /// `EvidenceConflict` so the caller sees the pause scope.
    ReceiverDomainPaused {
        operation_id: String,
        trust_domain: String,
    },
    /// This operation id was already used for a different payload /
    /// version; zero effects, never a silent collapse.
    OperationConflict { operation_id: String },
    /// The receiver ledger generation changed after this
    /// operation was fenced, and the trusted handoff is
    /// incomplete (Dot 2026-12-20 04:30:49): a new
    /// generation's fence alone cannot establish the old
    /// generation's outcome, and the old generation's
    /// NotApplied alone cannot prove the old attempt is
    /// unable to apply in the new generation. Zero effects,
    /// approval not consulted or burned; record the missing
    /// handoff half (old-generation outcome and/or
    /// current-generation fence) via `reconcile` /
    /// `request_fence`, never resend on one half.
    GenerationHandoffRequired { operation_id: String },
    /// Receiver stalled past the bounded timeout. The effect may
    /// still land: UNKNOWN, reconcile, never blind-resend.
    EffectTimeoutUnknown { operation_id: String },
    /// The effect itself failed. The receiver may or may not have
    /// applied it, so the operation is recorded UNKNOWN.
    Effect(E),
    /// The authorize hook rejected this permit (approval unknown,
    /// consumed, or bound to a different action). Zero effects and
    /// no intent journalled: a clean refusal, not an UNKNOWN.
    ApprovalRejected(&'static str),
}

impl<E> DispatchError<E> {
    pub fn code(&self) -> &'static str {
        match self {
            DispatchError::State(e) => e.code,
            DispatchError::AmbiguousRecovered { .. } => "STATE_AMBIGUOUS_RECOVERED",
            DispatchError::UnknownUnresolved { .. } => "OPERATION_UNKNOWN",
            DispatchError::AlreadyResolved { .. } => "OPERATION_ALREADY_RESOLVED",
            DispatchError::EvidenceConflict { .. } => "EVIDENCE_CONFLICT",
            DispatchError::ReceiverDomainPaused { .. } => "RECEIVER_DOMAIN_PAUSED",
            DispatchError::OperationConflict { .. } => "OPERATION_CONFLICT",
            DispatchError::GenerationHandoffRequired { .. } => "GENERATION_HANDOFF_REQUIRED",
            DispatchError::EffectTimeoutUnknown { .. } => "EFFECT_TIMEOUT_UNKNOWN",
            DispatchError::Effect(_) => "EFFECT_FAILED",
            DispatchError::ApprovalRejected(code) => code,
        }
    }
}

/// Receiver evidence closing an UNKNOWN operation. Reconcile never
/// dispatches. `Applied` is an authoritative receipt bound to the
/// journal record's exact dedup id, fingerprint (operation +
/// version + payload), and attempt, under a receiver-issued
/// receipt id (Dot 22:42 + 23:37): any mismatch is refused
/// `RECEIPT_MISMATCH` and the operation stays UNKNOWN — a bare
/// "applied" claim is not expressible. `NegativeLookup` — the
/// receiver has not seen the
/// operation yet — is explicitly insufficient: a stalled attempt
/// may still late-apply, so the operation stays UNKNOWN.
/// `NotAppliedFenced` is the only NotApplied outcome accepted: a
/// receiver fence proof bound to the journal record's exact dedup
/// id, fingerprint, and attempt, guaranteeing that attempt can
/// never apply; the operation may then dispatch fresh as the next
/// attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReconcileResolution {
    Applied {
        dedup_id: String,
        fingerprint: String,
        attempt: u64,
        receipt_id: String,
    },
    NegativeLookup,
    NotAppliedFenced {
        dedup_id: String,
        fingerprint: String,
        fenced_attempt: u64,
        /// Ledger generation whose receiver issued this fence
        /// proof (Dot 2026-12-20 04:30:49). A fence speaks
        /// only for its own generation: a new generation's
        /// fence can stop future applies there, but it cannot
        /// establish whether the attempt applied in the old
        /// generation. Retry after a generation change needs
        /// a trusted handoff — the old generation's
        /// authoritative outcome plus proof the old attempt
        /// can no longer apply anywhere.
        generation: String,
        /// Ledger/fence authority that issued this proof
        /// (Dot 2026-12-20 06:47:04). The outcome half is
        /// accepted only from the authority bound on the
        /// journal record at dispatch time
        /// (`dispatch_authority`); the current-generation
        /// containment half only from the guard's configured
        /// trusted (fence) authority. The string is a
        /// binding, not authentication: provenance must
        /// come from an authenticated lookup against the
        /// configured receiver or a receiver-signed proof
        /// (caller contract, same as `reconcile`) — a
        /// hand-written authority string proves nothing.
        authority: String,
    },
}

/// Canonical receipt id for an applied effect, derived from the
/// exact dedup id, fingerprint, and attempt the receiver
/// applied. The guard refuses an `Applied` receipt whose id does
/// not match this derivation for its claimed fields, so a
/// receipt object with a mismatched id stays UNKNOWN (Dot
/// 23:37). Honest limit: this is a consistency binding, not
/// authentication — the derivation inputs are in the journal,
/// so it stops cross-operation/action/attempt mixups, not a
/// forged proof. A real receiver still needs an authenticated
/// channel or signature; if its receipt ids are opaque, this
/// derivation is replaced by signature verification there.
pub fn canonical_receipt_id(dedup_id: &str, fingerprint: &str, attempt: u64) -> String {
    let digest = hex_encode(
        ring::digest::digest(
            &ring::digest::SHA256,
            format!("{dedup_id}|{fingerprint}|{attempt}").as_bytes(),
        )
        .as_ref(),
    );
    format!("rcpt-{}", &digest[..16])
}

/// Outcome inside one linearizable ledger snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedgerOutcome {
    Applied,
    NotApplied,
}

/// Authoritative outcome for the dispatch generation,
/// carried explicitly inside a snapshot taken from a
/// different ledger generation (Dot 2026-12-20 05:22:19).
/// A snapshot is consistent only for its own ledger: a
/// new generation's consistent empty read establishes
/// containment there, never the old generation's outcome.
/// Cross-generation adjudication therefore requires this
/// carried verdict — the dispatch generation's own
/// outcome, its ledger seq, and its fence epoch (or
/// canonical receipt when Applied) — from the trusted
/// handoff, never inferred from the new ledger's read.
/// `authority` names the dispatch generation's ledger
/// authority that produced this carried outcome; the
/// guard accepts it only when it matches the authority
/// bound on the journal record at dispatch time
/// (`dispatch_authority`). `seq` is comparable only
/// inside `generation`: cross-generation freshness is
/// judged against the record's pinned dispatch baseline
/// in this same generation (or, with no baseline pinned,
/// this seq stands as the authority's attested cutoff
/// alongside fence finality) — never against another
/// generation's seq.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorGenerationOutcome {
    pub generation: String,
    pub authority: String,
    pub seq: u64,
    pub outcome: LedgerOutcome,
    pub fence_epoch: u64,
    /// Canonical receipt id, required iff `outcome` is
    /// `Applied` (see `canonical_receipt_id`).
    pub receipt_id: Option<String>,
}

/// One linearizable snapshot of the trusted receiver ledger
/// for one attempt: `(generation, seq, outcome, fence_epoch)`
/// read atomically, never assembled from separate outcome and
/// fence reads (a late apply could land between two reads, or
/// the pair could mix replicas). This is the only verdict
/// that clears an `EvidenceConflict` (Dot 2026-12-20 02:15 +
/// 02:29). `seq` is comparable only inside `generation`: a
/// higher seq from a wrong generation proves nothing.
/// `authority` names the ledger authority that produced the
/// snapshot; the guard accepts only its configured trusted
/// authority for the generation. Caller contract, same as
/// `reconcile`: the snapshot must come from an authenticated
/// read-only lookup against the configured receiver (or a
/// receiver-signed statement offline) — the guard checks
/// consistency and currency, it cannot judge authenticity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerSnapshot {
    pub dedup_id: String,
    pub fingerprint: String,
    pub attempt: u64,
    pub generation: String,
    pub authority: String,
    pub seq: u64,
    pub fence_epoch: u64,
    pub outcome: LedgerOutcome,
    /// Canonical receipt id, required iff `outcome` is
    /// `Applied` (see `canonical_receipt_id`).
    pub receipt_id: Option<String>,
    /// Dispatch-generation outcome carried by a trusted
    /// handoff, required whenever this snapshot's
    /// generation differs from the record's dispatch
    /// generation (Dot 2026-12-20 05:22:19). `None` is
    /// valid only for a same-generation snapshot, whose
    /// own outcome is the dispatch generation's verdict.
    pub prior_outcome: Option<PriorGenerationOutcome>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum IntentStatus {
    Pending,
    Unknown,
    Resolved,
    /// Receiver fenced this attempt as never-applied: the
    /// operation may dispatch fresh as the next attempt, and the
    /// fenced attempt is dead at the receiver.
    Fenced,
    /// Matching receiver evidence contradicts itself for this
    /// attempt (fence says never-applies, receipt says applied,
    /// or the mirror image after Resolved). The receiver broke
    /// a guarantee, so neither side — and not its dedup — can
    /// be trusted to converge a retry. Durable across restart;
    /// dispatch blocked until read-only adjudication.
    EvidenceConflict,
}

fn default_attempt() -> u64 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct IntentRecord {
    operation_id: String,
    fingerprint: String,
    version: u64,
    status: IntentStatus,
    #[serde(default = "default_attempt")]
    attempt: u64,
    /// Approvals that authorized attempts of this intent, when
    /// dispatch was approval-gated. Append-only across attempts:
    /// a fenced attempt's approval stays spent even after a
    /// fresh approval runs the next attempt. Records are never
    /// deleted, so this binding is the durable proof an approval
    /// was spent.
    #[serde(default)]
    approval_ids: Vec<String>,
    /// Receiver trust domain this intent belongs to (receiver
    /// identity + ledger partition + fence authority). Empty
    /// in records written before the field existed; those
    /// normalize to the guard's whole-receiver domain on read,
    /// never to a narrower one.
    #[serde(default)]
    trust_domain: String,
    /// Ledger generation in force when this record entered
    /// `EvidenceConflict`, pinned from the guard's trusted
    /// generation or the first noted ledger position. Resume
    /// snapshots must match it exactly.
    #[serde(default)]
    conflict_generation: Option<String>,
    /// Ledger seq at conflict time, noted from a read-only
    /// lookup (`note_conflict_ledger_position`). A resume
    /// snapshot must reach at least this seq in the same
    /// generation; without a noted position, no snapshot can
    /// prove it is not older than the contradiction.
    #[serde(default)]
    conflict_seq: Option<u64>,
    /// Trusted ledger generation in force when this attempt
    /// was journalled Pending (Dot 2026-12-20 04:30:49).
    /// `None` for records journalled without a configured
    /// ledger (legacy / plain dispatch): those keep the
    /// pre-generation fence semantics. When present, a
    /// NotApplied verdict must come from this generation —
    /// the only ledger that could have recorded the apply —
    /// and a generation change additionally requires a
    /// fence in the current generation before any retry.
    #[serde(default)]
    dispatch_generation: Option<String>,
    /// Trusted ledger authority in force when this attempt
    /// was journalled Pending, bound alongside
    /// `dispatch_generation`. A carried prior outcome
    /// (`PriorGenerationOutcome`) is accepted
    /// cross-generation only when its `authority` matches
    /// this binding; `None` with a dispatch generation
    /// present (a record written before the binding
    /// existed) fails closed
    /// (`PRIOR_AUTHORITY_UNKNOWN`) — an unattributed
    /// carried outcome establishes nothing.
    #[serde(default)]
    dispatch_authority: Option<String>,
    /// Dispatch-generation ledger seq pinned at dispatch
    /// time from a read-only lookup
    /// (`pin_dispatch_ledger_baseline`), set-once while the
    /// record is Pending/Unknown and never lowered,
    /// replaced, or established after a conflict. A
    /// carried NotApplied must reach at least this seq in
    /// the dispatch generation to prove it is not a stale
    /// read from before the attempt could have applied.
    /// `None` means no baseline was pinned: cross-
    /// generation freshness then rests on the handoff's
    /// authoritative cutoff (matching authority plus
    /// fence finality), never on a cross-generation seq
    /// compare.
    #[serde(default)]
    dispatch_baseline_seq: Option<u64>,
    /// Generation of the latest recorded fence proof backing
    /// this record's Fenced state (or a pending handoff).
    /// Dispatch of the next attempt requires this to be the
    /// guard's current trusted generation whenever the
    /// dispatch generation differs from it.
    #[serde(default)]
    fence_generation: Option<String>,
    /// Authoritative NotApplied from the dispatch generation
    /// has been recorded (the trusted-handoff outcome half).
    /// Alone it does not unlock a retry after a generation
    /// change: the old attempt must also be unable to apply
    /// in the current generation.
    #[serde(default)]
    handoff_not_applied: bool,
    /// A fence proof from the current trusted generation has
    /// been recorded (the handoff containment half): the old
    /// attempt can no longer apply in the current
    /// generation. Alone it proves nothing about the old
    /// generation's outcome.
    #[serde(default)]
    current_generation_fenced: bool,
    /// Attempt fenced by the recorded dispatch-generation
    /// NotApplied proof (Dot 2026-12-20 05:22:19): a
    /// pending handoff half is journalled only bound to
    /// the exact operation, fingerprint, attempt, and
    /// both generations, and alone it never unlocks a
    /// retry. `None` until that half lands; completion
    /// requires it present and at least this record's
    /// attempt — a status alone never manufactures it.
    #[serde(default)]
    outcome_fence_attempt: Option<u64>,
    /// Attempt fenced by the recorded current-generation
    /// containment proof, bound the same way as
    /// `outcome_fence_attempt`.
    #[serde(default)]
    containment_fence_attempt: Option<u64>,
}

#[derive(Serialize, Deserialize)]
struct IntentJournal {
    state_id: String,
    records: Vec<IntentRecord>,
    /// Monotonic journal commit sequence (freshness
    /// anchor, Dot 2026-12-20 05:22:19): every
    /// `write_journal` advances it by exactly one and
    /// chains `prev_digest` to the previous journal's
    /// digest, so a trusted external anchor can tell a
    /// restored old journal (anchor ahead) from a crash
    /// between journal commit and anchor update (journal
    /// ahead by one, chain intact). Legacy journals
    /// default to version 0 with an empty chain link.
    #[serde(default)]
    version: u64,
    #[serde(default)]
    prev_digest: String,
    mac_hex: String,
}

/// Trusted freshness anchor for the intent journal: the
/// highest journal `(version, digest)` a trusted store
/// outside the agent's journal directory has witnessed.
/// The journal MAC alone cannot detect a paired restore
/// of an old valid journal; the anchor can — a restored
/// journal behind the anchor refuses closed, and a
/// journal ahead by one chained commit heals the anchor
/// forward without auto-resending anything.
#[derive(Serialize, Deserialize)]
struct JournalAnchor {
    state_id: String,
    version: u64,
    digest: String,
    mac_hex: String,
}

/// One MAC-verified journal read with its commit-chain
/// position, for anchor verification and chaining.
struct JournalRead {
    records: Vec<IntentRecord>,
    version: u64,
    digest: String,
    prev_digest: String,
}

/// Journal bound: records are never evicted (evicting a Resolved
/// record would reopen replay), so a full journal fails closed.
const MAX_INTENT_RECORDS: usize = 1024;

/// Test-only journal write faults; see `write_journal`.
#[cfg(test)]
#[derive(Clone, Copy)]
enum JournalFault {
    BeforeRename,
    AfterRename,
}

#[cfg(test)]
thread_local! {
    static JOURNAL_FAULT: std::cell::Cell<Option<JournalFault>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn take_journal_fault() -> Option<JournalFault> {
    JOURNAL_FAULT.with(|fault| fault.take())
}

#[cfg(test)]
fn set_journal_fault(fault: Option<JournalFault>) {
    JOURNAL_FAULT.with(|slot| slot.set(fault));
}
const MAX_EFFECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Serialize, Deserialize)]
struct Snapshot {
    state_id: String,
    version: u64,
    expires_at: u64,
    payload_hex: String,
    mac_hex: String,
}

#[derive(Serialize, Deserialize)]
struct Counter {
    state_id: String,
    version: u64,
    mac_hex: String,
}

pub struct StateGuard {
    key: Vec<u8>,
    state_id: String,
    state_path: PathBuf,
    counter_path: PathBuf,
    /// Receiver trust domain new intents are journalled under.
    /// Defaults to the whole receiver (`receiver:<state_id>`);
    /// narrower domains exist only with ledger-backed
    /// isolation (separate seq-space + fence authority).
    trust_domain: String,
    /// Trusted ledger authority for snapshot adjudication.
    /// `None` until configured: without it no snapshot can
    /// clear a pause (unknown authority never resumes).
    trusted_authority: Option<String>,
    /// Trusted ledger generation snapshots must match.
    trusted_generation: Option<String>,
    /// Trusted freshness-anchor path for the intent
    /// journal (Dot 2026-12-20 05:22:19). `None` keeps
    /// the pre-anchor behaviour (a paired journal
    /// restore stays undetectable in-band, the honest
    /// tier-(b) limit); when configured, every journal
    /// read verifies the anchor and every journal write
    /// advances it. The anchor must live outside the
    /// agent's writable journal directory to mean
    /// anything against a same-UID restore.
    anchor_path: Option<PathBuf>,
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

fn refuse_symlink(path: &Path) -> Result<(), StateError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(StateError::new("STATE_SYMLINK_REFUSED")),
        _ => Ok(()),
    }
}

/// Write via temp file in the same directory + fsync + rename + dir
/// fsync, so a crash leaves either the old or the new file, never a
/// torn one.
fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), StateError> {
    refuse_symlink(path)?;
    let parent = path.parent().ok_or(StateError::new("STATE_PATH_INVALID"))?;
    static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = parent.join(format!(
        ".{}.tmp-{}-{seq}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("state"),
        std::process::id()
    ));
    let write = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)?;
        fs::File::open(parent)?.sync_all()
    })();
    if write.is_err() {
        let _ = fs::remove_file(&tmp);
        return Err(StateError::new("STATE_WRITE_FAILED"));
    }
    Ok(())
}

/// Exclusive advisory lock beside the counter file, held across a
/// whole commit/load so trusted writers serialize (same pattern as
/// ledger::with_locked_ledger). Releases on drop/close.
struct CounterLock {
    _file: fs::File,
}

fn acquire_counter_lock(counter_path: &Path) -> Result<CounterLock, StateError> {
    use std::os::unix::io::AsRawFd;
    let lock_path = counter_path.with_extension("counter.lock");
    refuse_symlink(&lock_path)?;
    let file = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|_| StateError::new("STATE_LOCK_UNAVAILABLE"))?;
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&lock_path, fs::Permissions::from_mode(0o600));
    }
    // SAFETY: fd is valid for the lifetime of `file`; flock blocks
    // until the exclusive lock is held and releases on close. A
    // separate open() conflicts even within the same process, so
    // threads serialize too.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(StateError::new("STATE_LOCK_UNAVAILABLE"));
    }
    Ok(CounterLock { _file: file })
}

impl StateGuard {
    pub fn new(
        key: Vec<u8>,
        state_id: &str,
        state_path: PathBuf,
        counter_path: PathBuf,
    ) -> Result<Self, StateError> {
        if key.len() < 32 {
            return Err(StateError::new("KEY_TOO_SHORT"));
        }
        if state_id.is_empty()
            || !state_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(StateError::new("STATE_ID_INVALID"));
        }
        let state_parent = state_path
            .parent()
            .ok_or(StateError::new("STATE_PATH_INVALID"))?;
        let counter_parent = counter_path
            .parent()
            .ok_or(StateError::new("STATE_PATH_INVALID"))?;
        let state_dir =
            fs::canonicalize(state_parent).map_err(|_| StateError::new("STATE_PATH_INVALID"))?;
        let counter_dir =
            fs::canonicalize(counter_parent).map_err(|_| StateError::new("STATE_PATH_INVALID"))?;
        if state_dir == counter_dir {
            return Err(StateError::new("COUNTER_COLOCATED"));
        }
        Ok(Self {
            key,
            state_id: state_id.to_string(),
            trust_domain: format!("receiver:{state_id}"),
            state_path,
            counter_path,
            trusted_authority: None,
            trusted_generation: None,
            anchor_path: None,
        })
    }

    /// Configure the trusted freshness anchor for the
    /// intent journal (Dot 2026-12-20 05:22:19). The
    /// anchor records the highest journal version and
    /// digest a trusted store has witnessed: restoring
    /// an old valid journal then refuses
    /// `JOURNAL_STALE_ANCHOR_AHEAD` (zero receiver calls,
    /// zero revived approvals), a missing or unreadable
    /// anchor refuses `JOURNAL_ANCHOR_UNAVAILABLE`, and
    /// a journal exactly one chained commit ahead (a
    /// crash between journal commit and anchor update)
    /// heals the anchor forward and recovers through
    /// trusted evidence with no auto-resend. The anchor
    /// path must not share the journal's directory —
    /// an anchor the journal writer can restore
    /// alongside the journal detects nothing.
    pub fn with_freshness_anchor(mut self, anchor_path: PathBuf) -> Result<Self, StateError> {
        let anchor_parent = anchor_path
            .parent()
            .ok_or(StateError::new("ANCHOR_PATH_INVALID"))?;
        let anchor_dir =
            fs::canonicalize(anchor_parent).map_err(|_| StateError::new("ANCHOR_PATH_INVALID"))?;
        // The anchor may share the trusted counter
        // directory (the supervisor-side store, where the
        // journal also lives) but never the agent state
        // directory: an anchor the agent can restore
        // alongside its state detects nothing. A paired
        // restore of journal and anchor together remains
        // undetectable — the anchor store must sit
        // outside the restoring party's reach.
        let state_parent = self
            .state_path
            .parent()
            .ok_or(StateError::new("ANCHOR_PATH_INVALID"))?;
        let state_dir =
            fs::canonicalize(state_parent).map_err(|_| StateError::new("ANCHOR_PATH_INVALID"))?;
        if anchor_dir == state_dir {
            return Err(StateError::new("ANCHOR_COLOCATED"));
        }
        self.anchor_path = Some(anchor_path);
        Ok(self)
    }

    /// Configure the receiver trust domain and the trusted
    /// ledger (authority, generation) whose snapshots may
    /// adjudicate evidence conflicts. The domain names the
    /// receiver identity + ledger partition + fence authority
    /// as one string; two endpoints sharing one ledger must
    /// be configured with the same domain. Without this call
    /// the domain is the whole receiver and no snapshot can
    /// clear a pause (fail-closed).
    pub fn with_trust_domain(
        mut self,
        trust_domain: &str,
        trusted_authority: &str,
        trusted_generation: &str,
    ) -> Result<Self, StateError> {
        let valid = |text: &str| {
            !text.is_empty()
                && text.len() <= 256
                && text
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '|'))
        };
        if !valid(trust_domain) || !valid(trusted_authority) || !valid(trusted_generation) {
            return Err(StateError::new("TRUST_DOMAIN_INVALID"));
        }
        self.trust_domain = trust_domain.to_string();
        self.trusted_authority = Some(trusted_authority.to_string());
        self.trusted_generation = Some(trusted_generation.to_string());
        Ok(self)
    }

    /// This guard's receiver trust domain.
    pub fn trust_domain(&self) -> &str {
        &self.trust_domain
    }

    /// Normalize a record's domain: legacy empty means the
    /// whole receiver (this guard's domain), never narrower.
    fn record_domain<'a>(&'a self, record: &'a IntentRecord) -> &'a str {
        if record.trust_domain.is_empty() {
            &self.trust_domain
        } else {
            &record.trust_domain
        }
    }

    /// Domains paused by the journal as read: any domain
    /// holding an `EvidenceConflict` record. Derived, never
    /// stored, so pause and journal cannot diverge and the
    /// pause survives restart by construction.
    fn paused_domains(&self, records: &[IntentRecord]) -> Vec<String> {
        let mut domains: Vec<String> = Vec::new();
        for record in records {
            if record.status == IntentStatus::EvidenceConflict {
                let domain = self.record_domain(record).to_string();
                if !domains.contains(&domain) {
                    domains.push(domain);
                }
            }
        }
        domains
    }

    /// Whether a Fenced record's retry is still blocked by
    /// an incomplete generation handoff (Dot 2026-12-20
    /// 04:30:49): the guard has a trusted generation and
    /// the record's fence is not backed by it. Without a
    /// configured ledger generation there is no handoff to
    /// complete. Only Fenced records can be pending —
    /// Pending/Unknown already block dispatch as
    /// unresolved, and Resolved never retries.
    fn generation_handoff_pending(&self, record: &IntentRecord) -> bool {
        if record.status != IntentStatus::Fenced {
            return false;
        }
        let Some(trusted) = &self.trusted_generation else {
            return false;
        };
        if record.fence_generation.as_deref() != Some(trusted.as_str()) {
            return true;
        }
        // Both halves must be journalled bound to this
        // attempt (Dot 2026-12-20 05:22:19): a Fenced
        // status alone never manufactures the outcome
        // half, and after a generation change the
        // containment half must be recorded too.
        if record.dispatch_generation.is_some()
            && !record
                .outcome_fence_attempt
                .is_some_and(|fenced| fenced >= record.attempt)
        {
            return true;
        }
        if let Some(dispatch_gen) = &record.dispatch_generation {
            if dispatch_gen != trusted
                && !(record.current_generation_fenced
                    && record
                        .containment_fence_attempt
                        .is_some_and(|fenced| fenced >= record.attempt))
            {
                return true;
            }
        }
        false
    }

    /// Whether this guard's trust domain is paused by a
    /// journalled evidence conflict. Read-only status for
    /// reporting and recovery classification. Fence
    /// admission must not be built on this check followed
    /// by a separate receiver call — that sequence is a
    /// TOCTOU race against a pause commit (Dot 2026-12-20
    /// 03:16:40); use `request_fence` /
    /// `request_checkpoint_fence`, which admit atomically
    /// under the flock. Dispatches nothing, changes
    /// nothing.
    pub fn receiver_domain_paused(&self) -> Result<bool, StateError> {
        let _lock = acquire_counter_lock(&self.counter_path)?;
        let records = self.read_journal()?;
        Ok(self.paused_domains(&records).contains(&self.trust_domain))
    }

    fn mac(&self, domain: &str, version: u64, expires_at: u64, payload: &[u8]) -> Vec<u8> {
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &self.key);
        let mut msg = Vec::new();
        msg.extend_from_slice(b"nexus-state-integrity-v1\0");
        msg.extend_from_slice(domain.as_bytes());
        msg.push(0);
        msg.extend_from_slice(self.state_id.as_bytes());
        msg.push(0);
        msg.extend_from_slice(&version.to_be_bytes());
        msg.extend_from_slice(&expires_at.to_be_bytes());
        msg.extend_from_slice(payload);
        ring::hmac::sign(&key, &msg).as_ref().to_vec()
    }

    fn mac_valid(
        &self,
        domain: &str,
        version: u64,
        expires_at: u64,
        payload: &[u8],
        mac_hex: &str,
    ) -> bool {
        let Some(expected) = hex_decode(mac_hex) else {
            return false;
        };
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &self.key);
        let mut msg = Vec::new();
        msg.extend_from_slice(b"nexus-state-integrity-v1\0");
        msg.extend_from_slice(domain.as_bytes());
        msg.push(0);
        msg.extend_from_slice(self.state_id.as_bytes());
        msg.push(0);
        msg.extend_from_slice(&version.to_be_bytes());
        msg.extend_from_slice(&expires_at.to_be_bytes());
        msg.extend_from_slice(payload);
        ring::hmac::verify(&key, &msg, &expected).is_ok()
    }

    fn read_counter(&self) -> Result<Option<u64>, StateError> {
        refuse_symlink(&self.counter_path)?;
        let text = match fs::read_to_string(&self.counter_path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(StateError::new("COUNTER_UNAVAILABLE")),
        };
        let counter: Counter =
            serde_json::from_str(&text).map_err(|_| StateError::new("COUNTER_INVALID"))?;
        if counter.state_id != self.state_id
            || !self.mac_valid("counter", counter.version, 0, &[], &counter.mac_hex)
        {
            return Err(StateError::new("COUNTER_INVALID"));
        }
        Ok(Some(counter.version))
    }

    fn write_counter(&self, version: u64) -> Result<(), StateError> {
        let counter = Counter {
            state_id: self.state_id.clone(),
            version,
            mac_hex: hex_encode(&self.mac("counter", version, 0, &[])),
        };
        let text =
            serde_json::to_string(&counter).map_err(|_| StateError::new("STATE_WRITE_FAILED"))?;
        atomic_write(&self.counter_path, text.as_bytes())
    }

    pub fn commit(&self, payload: &[u8], expires_at: u64) -> Result<u64, StateError> {
        // Serialize trusted writers: version allocation, state write
        // and counter advance are one critical section, so two
        // writers can never both claim (and acknowledge) version v+1.
        let _lock = acquire_counter_lock(&self.counter_path)?;
        refuse_symlink(&self.state_path)?;
        let counter = self.read_counter()?;
        let version = match counter {
            Some(current) => current
                .checked_add(1)
                .ok_or(StateError::new("STATE_VERSION_OVERFLOW"))?,
            None => {
                // Genesis only when no state exists either; a state
                // without its counter is a deleted-counter attack or
                // corruption, never a fresh start.
                if self.state_path.exists() {
                    return Err(StateError::new("COUNTER_UNAVAILABLE"));
                }
                1
            }
        };
        let snapshot = Snapshot {
            state_id: self.state_id.clone(),
            version,
            expires_at,
            payload_hex: hex_encode(payload),
            mac_hex: hex_encode(&self.mac("snapshot", version, expires_at, payload)),
        };
        let text =
            serde_json::to_string(&snapshot).map_err(|_| StateError::new("STATE_WRITE_FAILED"))?;
        // State first, counter second: the only crash window leaves
        // state ahead by one, which load recovers (see module docs).
        atomic_write(&self.state_path, text.as_bytes())?;
        self.write_counter(version)?;
        Ok(version)
    }

    pub fn load(&self, now: u64) -> Result<LoadOutcome, StateError> {
        // Same lock as commit: interrupted-commit healing advances
        // the counter, so recovery must serialize against writers
        // and other healers, never race them.
        let _lock = acquire_counter_lock(&self.counter_path)?;
        self.load_locked(now)
    }

    fn journal_path(&self) -> PathBuf {
        self.counter_path.with_extension("intent.json")
    }

    /// Journal digest chained into the next commit and
    /// witnessed by the freshness anchor: binds version,
    /// previous digest, and the exact records bytes.
    fn journal_digest(version: u64, prev_digest: &str, records_json: &[u8]) -> String {
        let mut msg = Vec::new();
        msg.extend_from_slice(&version.to_be_bytes());
        msg.extend_from_slice(prev_digest.as_bytes());
        msg.extend_from_slice(records_json);
        hex_encode(ring::digest::digest(&ring::digest::SHA256, &msg).as_ref())
    }

    /// Raw journal read: records plus the commit-chain
    /// position `(version, digest, prev_digest)`, MAC
    /// verified, without the anchor check. `None` when
    /// no journal file exists.
    fn read_journal_raw(&self) -> Result<Option<JournalRead>, StateError> {
        let path = self.journal_path();
        refuse_symlink(&path)?;
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(StateError::new("INTENT_UNAVAILABLE")),
        };
        let journal: IntentJournal =
            serde_json::from_str(&text).map_err(|_| StateError::new("INTENT_INVALID"))?;
        if journal.state_id != self.state_id {
            return Err(StateError::new("INTENT_INVALID"));
        }
        let records_json =
            serde_json::to_vec(&journal.records).map_err(|_| StateError::new("INTENT_INVALID"))?;
        let mut mac_payload = journal.prev_digest.as_bytes().to_vec();
        mac_payload.extend_from_slice(&records_json);
        if !self.mac_valid("intent", journal.version, 0, &mac_payload, &journal.mac_hex) {
            return Err(StateError::new("INTENT_INVALID"));
        }
        let digest = Self::journal_digest(journal.version, &journal.prev_digest, &records_json);
        let mut records = journal.records;
        for record in &mut records {
            if record.trust_domain.is_empty() {
                record.trust_domain = self.trust_domain.clone();
            }
        }
        Ok(Some(JournalRead {
            records,
            version: journal.version,
            digest,
            prev_digest: journal.prev_digest,
        }))
    }

    fn read_anchor(&self) -> Result<Option<JournalAnchor>, StateError> {
        let Some(path) = &self.anchor_path else {
            return Ok(None);
        };
        refuse_symlink(path)?;
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(StateError::new("JOURNAL_ANCHOR_UNAVAILABLE")),
        };
        let anchor: JournalAnchor =
            serde_json::from_str(&text).map_err(|_| StateError::new("JOURNAL_ANCHOR_INVALID"))?;
        if anchor.state_id != self.state_id
            || !self.mac_valid(
                "anchor",
                anchor.version,
                0,
                anchor.digest.as_bytes(),
                &anchor.mac_hex,
            )
        {
            return Err(StateError::new("JOURNAL_ANCHOR_INVALID"));
        }
        Ok(Some(anchor))
    }

    fn write_anchor(&self, version: u64, digest: &str) -> Result<(), StateError> {
        let Some(path) = &self.anchor_path else {
            return Ok(());
        };
        let anchor = JournalAnchor {
            state_id: self.state_id.clone(),
            version,
            digest: digest.to_string(),
            mac_hex: hex_encode(&self.mac("anchor", version, 0, digest.as_bytes())),
        };
        let text =
            serde_json::to_string(&anchor).map_err(|_| StateError::new("STATE_WRITE_FAILED"))?;
        atomic_write(path, text.as_bytes())
            .map_err(|_| StateError::new("JOURNAL_ANCHOR_UNAVAILABLE"))
    }

    /// Verify the journal against the trusted freshness
    /// anchor (Dot 2026-12-20 05:22:19). Journal behind
    /// the anchor (restored old journal) refuses
    /// `JOURNAL_STALE_ANCHOR_AHEAD`; a missing anchor
    /// with a post-genesis journal refuses
    /// `JOURNAL_ANCHOR_UNAVAILABLE`; a journal exactly
    /// one chained commit ahead (crash between journal
    /// commit and anchor update) heals the anchor
    /// forward — recovery then proceeds through trusted
    /// evidence with no auto-resend; anything else
    /// refuses `JOURNAL_ANCHOR_MISMATCH`. All refusals
    /// are closed: zero receiver calls, zero revived
    /// approvals. Without a configured anchor this is a
    /// no-op (the paired-restore tier-(b) limit).
    fn verify_anchor(&self, journal: &Option<JournalRead>) -> Result<(), StateError> {
        if self.anchor_path.is_none() {
            return Ok(());
        }
        let anchor = self.read_anchor()?;
        match (journal, anchor) {
            (None, None) => Ok(()),
            (None, Some(anchor)) => {
                if anchor.version > 0 {
                    Err(StateError::new("JOURNAL_STALE_ANCHOR_AHEAD"))
                } else {
                    Ok(())
                }
            }
            (
                Some(JournalRead {
                    version, digest, ..
                }),
                None,
            ) => {
                if *version == 0 {
                    // Pre-anchor legacy journal: adopt it
                    // as the witnessed baseline once.
                    self.write_anchor(0, digest)
                } else {
                    Err(StateError::new("JOURNAL_ANCHOR_UNAVAILABLE"))
                }
            }
            (
                Some(JournalRead {
                    version,
                    digest,
                    prev_digest,
                    ..
                }),
                Some(anchor),
            ) => {
                if *version < anchor.version {
                    Err(StateError::new("JOURNAL_STALE_ANCHOR_AHEAD"))
                } else if *version == anchor.version {
                    if *digest == anchor.digest {
                        Ok(())
                    } else {
                        Err(StateError::new("JOURNAL_ANCHOR_MISMATCH"))
                    }
                } else if *version == anchor.version + 1 {
                    if *prev_digest == anchor.digest {
                        // Crash between journal commit and
                        // anchor update: the chain proves
                        // this commit follows the witnessed
                        // one. Heal forward, never backward.
                        self.write_anchor(*version, digest)
                    } else {
                        Err(StateError::new("JOURNAL_ANCHOR_MISMATCH"))
                    }
                } else {
                    Err(StateError::new("JOURNAL_ANCHOR_MISMATCH"))
                }
            }
        }
    }

    fn read_journal(&self) -> Result<Vec<IntentRecord>, StateError> {
        let journal = self.read_journal_raw()?;
        self.verify_anchor(&journal)?;
        Ok(journal.map(|read| read.records).unwrap_or_default())
    }

    fn write_journal(&self, records: &[IntentRecord]) -> Result<(), StateError> {
        if records.len() > MAX_INTENT_RECORDS {
            return Err(StateError::new("INTENT_JOURNAL_FULL"));
        }
        // Chain onto the journal as stored: version
        // advances by exactly one per commit and
        // prev_digest binds the previous commit, so the
        // anchor can distinguish one chained commit ahead
        // (crash window) from a forged or restored
        // journal. Callers read (and anchor-verify) the
        // journal under the same flock before mutating.
        let (prev_version, prev_digest) = match self.read_journal_raw()? {
            Some(read) => (read.version, read.digest),
            None => (0, String::new()),
        };
        let version = prev_version
            .checked_add(1)
            .ok_or(StateError::new("INTENT_VERSION_OVERFLOW"))?;
        let records_json =
            serde_json::to_vec(records).map_err(|_| StateError::new("STATE_WRITE_FAILED"))?;
        let mut mac_payload = prev_digest.as_bytes().to_vec();
        mac_payload.extend_from_slice(&records_json);
        let journal = IntentJournal {
            state_id: self.state_id.clone(),
            records: records.to_vec(),
            version,
            prev_digest: prev_digest.clone(),
            mac_hex: hex_encode(&self.mac("intent", version, 0, &mac_payload)),
        };
        let text =
            serde_json::to_string(&journal).map_err(|_| StateError::new("STATE_WRITE_FAILED"))?;
        // Test-only fault injection for the commit-uncertain
        // pins (Dot 2026-12-20 04:12:41 + Teddy RED spec
        // 04:30:19): `BeforeRename` models a write error
        // before the commit lands (nothing durable),
        // `AfterRename` models rename landed but the dir
        // fsync / return path failed (commit durable, error
        // returned — outcome uncertain to the caller). No
        // production fault hook exists.
        #[cfg(test)]
        match take_journal_fault() {
            Some(JournalFault::BeforeRename) => {
                return Err(StateError::new("STATE_WRITE_FAILED"));
            }
            Some(JournalFault::AfterRename) => {
                atomic_write(&self.journal_path(), text.as_bytes())?;
                return Err(StateError::new("STATE_WRITE_FAILED"));
            }
            None => {}
        }
        // Journal first, anchor second: the only crash
        // window leaves the journal one chained commit
        // ahead, which the next verified read heals
        // forward (see `verify_anchor`).
        atomic_write(&self.journal_path(), text.as_bytes())?;
        let digest = Self::journal_digest(version, &prev_digest, &records_json);
        self.write_anchor(version, &digest)
    }

    fn set_intent_status(
        &self,
        records: &mut [IntentRecord],
        operation_id: &str,
        status: IntentStatus,
    ) -> Result<(), StateError> {
        if let Some(record) = records.iter_mut().find(|r| r.operation_id == operation_id) {
            record.status = status;
        }
        self.write_journal(records)
    }

    fn fingerprint(&self, operation_id: &str, version: u64, payload: &[u8]) -> String {
        let mut msg = Vec::new();
        msg.extend_from_slice(b"nexus-state-integrity-v1\0operation\0");
        msg.extend_from_slice(self.state_id.as_bytes());
        msg.push(0);
        msg.extend_from_slice(operation_id.as_bytes());
        msg.push(0);
        msg.extend_from_slice(&version.to_be_bytes());
        msg.extend_from_slice(payload);
        hex_encode(ring::digest::digest(&ring::digest::SHA256, &msg).as_ref())
    }

    /// The unresolved attempt identity for an operation, if any:
    /// (dedup_id, fingerprint, attempt). The supervisor uses this
    /// to ask the receiver to fence exactly this attempt; it
    /// dispatches nothing and changes nothing.
    pub fn unresolved_attempt(
        &self,
        operation_id: &str,
    ) -> Result<Option<(String, String, u64)>, StateError> {
        let _lock = acquire_counter_lock(&self.counter_path)?;
        let records = self.read_journal()?;
        Ok(records
            .iter()
            .find(|r| {
                r.operation_id == operation_id
                    && matches!(r.status, IntentStatus::Pending | IntentStatus::Unknown)
            })
            .map(|r| {
                (
                    format!("{}:{operation_id}", self.state_id),
                    r.fingerprint.clone(),
                    r.attempt,
                )
            }))
    }

    /// Whether any journal record bears this approval id. `true`
    /// — in any status, Fenced included — means the approval is
    /// spent forever. `false` proves nothing on its own: a
    /// missing or stale journal also answers `false` (see module
    /// docs); recovery classification uses
    /// `journal_approval_ids`, which distinguishes absent from
    /// present-but-not-bearing.
    pub fn journal_has_approval(&self, approval_id: &str) -> Result<bool, StateError> {
        let _lock = acquire_counter_lock(&self.counter_path)?;
        let records = self.read_journal()?;
        Ok(records
            .iter()
            .any(|r| r.approval_ids.iter().any(|id| id == approval_id)))
    }

    /// Recovery classification input (Dot 22:43/22:59): `None`
    /// when the journal file is absent, `Some(ids)` with every
    /// approval id the present, MAC-valid journal bears, and
    /// `Err` when the journal is corrupt or unavailable. Absent
    /// and present-but-empty are different states: a consumed
    /// approval with no journal file cannot prove its intent was
    /// never journalled. One locked read, so classification
    /// never observes a torn mix of records.
    pub fn journal_approval_ids(&self) -> Result<Option<Vec<String>>, StateError> {
        let _lock = acquire_counter_lock(&self.counter_path)?;
        let path = self.journal_path();
        refuse_symlink(&path)?;
        if !path.exists() {
            return Ok(None);
        }
        let records = self.read_journal()?;
        Ok(Some(
            records
                .iter()
                .flat_map(|r| r.approval_ids.iter().cloned())
                .collect(),
        ))
    }

    /// The exact (dedup_id, fingerprint) a receiver fence must
    /// bind to prove attempt 1 of this operation never applied,
    /// computed from the current guarded state. Dispatches and
    /// records nothing.
    pub fn checkpoint_fence_target(
        &self,
        operation_id: &str,
        now: u64,
    ) -> Result<(String, String), StateError> {
        let _lock = acquire_counter_lock(&self.counter_path)?;
        let (version, payload) = match self.load_locked(now)? {
            LoadOutcome::Current { version, payload } => (version, payload),
            LoadOutcome::RecoveredInterruptedCommit { .. } => {
                return Err(StateError::new("STATE_AMBIGUOUS_RECOVERED"));
            }
        };
        Ok((
            format!("{}:{operation_id}", self.state_id),
            self.fingerprint(operation_id, version, &payload),
        ))
    }

    /// Verify a fence proof's authority binding (Dot
    /// 2026-12-20 06:47:04): `expected` is the authority
    /// configured/bound for the proof's generation — the
    /// dispatch authority for the outcome half, the
    /// configured fence authority for the containment
    /// half. No binding (`None`/empty) fails closed
    /// `FENCE_AUTHORITY_UNKNOWN`; a different authority
    /// refuses `FENCE_AUTHORITY_MISMATCH` and records
    /// nothing. This binds the proof to the right
    /// authority; it does not authenticate the sender —
    /// provenance is the authenticated lookup / signed
    /// proof caller contract on `reconcile`.
    fn verify_fence_authority(
        expected: Option<&str>,
        proof_authority: &str,
    ) -> Result<(), StateError> {
        match expected {
            Some(authority) if !authority.is_empty() && proof_authority == authority => Ok(()),
            Some(authority) if !authority.is_empty() => {
                Err(StateError::new("FENCE_AUTHORITY_MISMATCH"))
            }
            _ => Err(StateError::new("FENCE_AUTHORITY_UNKNOWN")),
        }
    }

    /// Checkpoint counterpart: with a configured ledger,
    /// a checkpoint proof is accepted only from the
    /// trusted generation under its configured fence
    /// authority. A proof from another generation has no
    /// configured authority to verify against here (no
    /// dispatch record exists to bind it), so it fails
    /// closed. Without a configured ledger the legacy
    /// caller contract stands, labelled as such.
    fn verify_checkpoint_fence_authority(
        &self,
        proof_generation: &str,
        proof_authority: &str,
    ) -> Result<(), StateError> {
        match &self.trusted_generation {
            None => Ok(()),
            Some(trusted) if trusted == proof_generation => {
                Self::verify_fence_authority(self.trusted_authority.as_deref(), proof_authority)
            }
            Some(_) => Err(StateError::new("FENCE_AUTHORITY_UNKNOWN")),
        }
    }

    /// Record checkpoint evidence that attempt 1 never dispatched:
    /// a receiver fence proof bound to the exact dedup id and
    /// current fingerprint, for an operation with no journal
    /// record yet. Inserts a Fenced record binding the consumed
    /// approval, so the approval stays spent, recovery can
    /// classify healthy, and a fresh approval dispatches as the
    /// next attempt exactly once. An `Applied` answer, a proof
    /// mismatch, a missing journal, or an existing record all
    /// refuse and record nothing. Dispatches nothing itself.
    /// Recording an already-issued proof is local journal
    /// evidence, so it stays allowed while the domain is
    /// paused (Dot 2026-12-20 03:16:40); *requesting* the
    /// fence is the receiver write, and that admission is
    /// `request_checkpoint_fence`, which refuses while
    /// paused before any fence call. A proof recorded
    /// during a pause unlocks no retry: dispatch still
    /// refuses `RECEIVER_DOMAIN_PAUSED` until snapshot
    /// adjudication clears every conflict.
    pub fn record_checkpoint_fenced(
        &self,
        operation_id: &str,
        approval_id: &str,
        proof: ReconcileResolution,
        now: u64,
    ) -> Result<(), StateError> {
        let ReconcileResolution::NotAppliedFenced {
            dedup_id,
            fingerprint,
            fenced_attempt,
            generation: proof_generation,
            authority: proof_authority,
        } = proof
        else {
            return Err(StateError::new("FENCE_PROOF_MISMATCH"));
        };
        let _lock = acquire_counter_lock(&self.counter_path)?;
        if !self.journal_path().exists() {
            return Err(StateError::new("INTENT_JOURNAL_MISSING"));
        }
        let mut records = self.read_journal()?;
        // No pause refusal here: recording an already-issued
        // proof writes only the local journal. The pause
        // gates dispatch and fence *requests*
        // (`request_checkpoint_fence`), never evidence
        // recording (Dot 2026-12-20 03:16:40).
        if records.iter().any(|r| r.operation_id == operation_id) {
            return Err(StateError::new("OPERATION_ALREADY_JOURNALLED"));
        }
        let (version, payload) = match self.load_locked(now)? {
            LoadOutcome::Current { version, payload } => (version, payload),
            LoadOutcome::RecoveredInterruptedCommit { .. } => {
                return Err(StateError::new("STATE_AMBIGUOUS_RECOVERED"));
            }
        };
        if dedup_id != format!("{}:{operation_id}", self.state_id)
            || fingerprint != self.fingerprint(operation_id, version, &payload)
            || fenced_attempt < 1
        {
            return Err(StateError::new("FENCE_PROOF_MISMATCH"));
        }
        self.verify_checkpoint_fence_authority(&proof_generation, &proof_authority)?;
        records.push(IntentRecord {
            operation_id: operation_id.to_string(),
            fingerprint,
            version,
            status: IntentStatus::Fenced,
            attempt: fenced_attempt,
            approval_ids: vec![approval_id.to_string()],
            trust_domain: self.trust_domain.clone(),
            conflict_generation: None,
            conflict_seq: None,
            dispatch_generation: None,
            dispatch_authority: None,
            dispatch_baseline_seq: None,
            // The checkpoint proof establishes NotApplied in
            // its own generation; dispatch re-checks
            // currency against the trusted generation, so a
            // later generation change needs a fresh fence
            // before attempt 2 (Dot 04:30:49).
            fence_generation: Some(proof_generation.clone()),
            handoff_not_applied: true,
            current_generation_fenced: self.trusted_generation.as_deref()
                == Some(proof_generation.as_str()),
            outcome_fence_attempt: Some(fenced_attempt),
            containment_fence_attempt: if self.trusted_generation.as_deref()
                == Some(proof_generation.as_str())
            {
                Some(fenced_attempt)
            } else {
                None
            },
        });
        self.write_journal(&records)
    }

    /// Close an UNKNOWN operation with receiver evidence. Dispatches
    /// nothing. Caller contract: only authenticated evidence may
    /// be passed — an authenticated lookup against the configured
    /// receiver, or a receiver-signed receipt/fence when evidence
    /// must verify offline or cross systems (Dot 2026-12-20
    /// 02:03). The canonical receipt id binds fields, not the
    /// sender, so unauthenticated evidence must never reach this
    /// method as `Applied`/`NotAppliedFenced`; the journal cannot
    /// judge authenticity, only consistency.
    ///
    /// `Applied` marks it Resolved only when the receipt matches
    /// the journal record's exact dedup id, fingerprint, and
    /// attempt under the canonical receipt id for those exact
    /// fields; any mismatch is `RECEIPT_MISMATCH` and the
    /// operation stays UNKNOWN with zero new dispatch — a
    /// mismatched receipt is not credible evidence and cannot
    /// brick a healthy fence. A matching receipt against a
    /// Fenced record is contradictory evidence (the fence
    /// guarantees that attempt never applies): the receiver
    /// broke a guarantee, so its dedup cannot be trusted to
    /// converge an attempt+1 retry (split-brain: apply on one
    /// replica, fence from another that never saw it, attempt+1
    /// applies again). The record becomes `EvidenceConflict`
    /// durably and the call returns `EVIDENCE_CONFLICT`; the
    /// mirror image — a matching fence proof against a Resolved
    /// record — conflicts the same way. `NegativeLookup` is
    /// refused (`EVIDENCE_INSUFFICIENT_NOT_FENCED`) and the
    /// operation stays UNKNOWN: not-seen-yet is not never-applies.
    /// `NotAppliedFenced` is accepted only when the proof matches
    /// the journal record's dedup id and fingerprint and fences at
    /// least the record's attempt; the record is kept as Fenced so
    /// the next dispatch runs as attempt+1 and a forged or stale
    /// proof cannot reopen replay. On an `EvidenceConflict`
    /// record every resolution returns `EVIDENCE_CONFLICT` with
    /// no state change: ordinary evidence cannot clear a
    /// contradiction, only `adjudicate_evidence_conflict` can.
    ///
    /// Recording evidence is local journal work and stays
    /// allowed while the domain is paused (Dot 2026-12-20
    /// 03:16:40): a healthy operation's exact-match receipt
    /// or already-issued fence proof records, and new
    /// contradictions record too — but no ordinary receipt
    /// or proof clears an existing conflict or unpauses the
    /// domain, and a proof recorded during a pause unlocks
    /// no retry (dispatch still refuses
    /// `RECEIVER_DOMAIN_PAUSED`). *Requesting* a fence is
    /// the receiver write; that admission is
    /// `request_fence`, atomic with the pause check.
    pub fn reconcile(
        &self,
        operation_id: &str,
        resolution: ReconcileResolution,
    ) -> Result<(), StateError> {
        let _lock = acquire_counter_lock(&self.counter_path)?;
        let mut records = self.read_journal()?;
        self.reconcile_locked(&mut records, operation_id, resolution)
    }

    /// `reconcile` body under a held flock with the journal
    /// already read. Shared by `reconcile` (record-only)
    /// and `request_fence` (atomic admission + record), so
    /// both apply identical evidence semantics.
    fn reconcile_locked(
        &self,
        records: &mut [IntentRecord],
        operation_id: &str,
        resolution: ReconcileResolution,
    ) -> Result<(), StateError> {
        let Some(index) = records.iter().position(|r| r.operation_id == operation_id) else {
            return Err(StateError::new("OPERATION_NOT_FOUND"));
        };
        if records[index].status == IntentStatus::EvidenceConflict {
            return Err(StateError::new("EVIDENCE_CONFLICT"));
        }
        match resolution {
            ReconcileResolution::Applied {
                dedup_id,
                fingerprint,
                attempt,
                receipt_id,
            } => {
                let record = &records[index];
                if dedup_id != format!("{}:{operation_id}", self.state_id)
                    || fingerprint != record.fingerprint
                    || attempt != record.attempt
                    || receipt_id != canonical_receipt_id(&dedup_id, &fingerprint, attempt)
                {
                    return Err(StateError::new("RECEIPT_MISMATCH"));
                }
                if record.status == IntentStatus::Resolved {
                    return Err(StateError::new("OPERATION_ALREADY_RESOLVED"));
                }
                // Contradictory evidence: a Fenced record means
                // the receiver guaranteed this attempt can never
                // apply; a matching receipt claims it did. Both
                // cannot hold, so the receiver broke a guarantee
                // and its dedup is exactly what a retry would
                // need to trust. Record the conflict durably and
                // block dispatch until read-only adjudication —
                // never resolve (false completion if the fence
                // was truth) and never retry on dedup's word.
                if record.status == IntentStatus::Fenced {
                    records[index].status = IntentStatus::EvidenceConflict;
                    if records[index].conflict_generation.is_none() {
                        records[index].conflict_generation = self.trusted_generation.clone();
                    }
                    self.write_journal(records)?;
                    return Err(StateError::new("EVIDENCE_CONFLICT"));
                }
                records[index].status = IntentStatus::Resolved;
            }
            ReconcileResolution::NegativeLookup => {
                if records[index].status == IntentStatus::Resolved {
                    return Err(StateError::new("OPERATION_ALREADY_RESOLVED"));
                }
                return Err(StateError::new("EVIDENCE_INSUFFICIENT_NOT_FENCED"));
            }
            ReconcileResolution::NotAppliedFenced {
                dedup_id,
                fingerprint,
                fenced_attempt,
                generation: proof_generation,
                authority: proof_authority,
            } => {
                let record = &records[index];
                if dedup_id != format!("{}:{operation_id}", self.state_id)
                    || fingerprint != record.fingerprint
                    || fenced_attempt < record.attempt
                {
                    return Err(StateError::new("FENCE_PROOF_MISMATCH"));
                }
                // Authority binding (Dot 2026-12-20
                // 06:47:04), checked before the mirror
                // contradiction below: an unattributed
                // proof must neither unlock a retry nor
                // manufacture an EvidenceConflict. Outcome
                // half (proof generation == dispatch
                // generation) verifies against the
                // dispatch-time authority bound in the
                // journal; containment half (proof
                // generation == trusted generation)
                // against the configured fence authority.
                // A proof from neither generation keeps
                // the generation refusal below. No
                // dispatch generation and no configured
                // ledger is the legacy caller-contract
                // path; a configured ledger with a proof
                // from an unconfigured generation fails
                // closed — there is no authority to
                // verify it against.
                if record.dispatch_generation.as_deref() == Some(proof_generation.as_str()) {
                    Self::verify_fence_authority(
                        record.dispatch_authority.as_deref(),
                        &proof_authority,
                    )?;
                } else if self.trusted_generation.as_deref() == Some(proof_generation.as_str()) {
                    Self::verify_fence_authority(
                        self.trusted_authority.as_deref(),
                        &proof_authority,
                    )?;
                } else if record.dispatch_generation.is_none() && self.trusted_generation.is_some()
                {
                    return Err(StateError::new("FENCE_AUTHORITY_UNKNOWN"));
                }
                // Mirror contradiction: a matching fence proof
                // against a Resolved record claims the confirmed
                // effect never applied. Same treatment — the
                // receiver contradicted itself, so neither the
                // completion report nor a retry is trustworthy
                // until adjudication.
                if record.status == IntentStatus::Resolved {
                    records[index].status = IntentStatus::EvidenceConflict;
                    if records[index].conflict_generation.is_none() {
                        records[index].conflict_generation = self.trusted_generation.clone();
                    }
                    self.write_journal(records)?;
                    return Err(StateError::new("EVIDENCE_CONFLICT"));
                }
                // Generation-scoped fence semantics (Dot
                // 2026-12-20 04:30:49): a fence speaks only
                // for its own ledger generation. Unlocking a
                // retry needs the dispatch generation's
                // authoritative NotApplied (the only ledger
                // that could have recorded the apply) and,
                // after a generation change, a fence in the
                // current generation proving the old attempt
                // can no longer apply anywhere. A new
                // generation's fence alone stops future
                // applies there but says nothing about the
                // old outcome: the record stays UNKNOWN with
                // zero resend until the trusted handoff
                // completes. Either half may be recorded
                // first; the missing half refuses
                // `GENERATION_HANDOFF_REQUIRED` after the
                // recorded half is journalled.
                let dispatch_generation = record.dispatch_generation.clone();
                let trusted = self.trusted_generation.clone();
                // Each half is journalled bound to the exact
                // operation, fingerprint, attempt, and both
                // generations (Dot 2026-12-20 05:22:19):
                // the proof's fenced attempt is recorded
                // with the half, and completion requires
                // the recorded attempt to cover this
                // record's attempt. A Fenced status alone
                // never manufactures a missing half.
                match dispatch_generation {
                    None => {
                        // No configured ledger at dispatch
                        // (legacy / plain path): the proof's
                        // generation becomes the fence basis,
                        // and the dispatch gate re-checks
                        // currency if a ledger is configured
                        // later.
                        records[index].handoff_not_applied = true;
                        records[index].outcome_fence_attempt = Some(fenced_attempt);
                        if trusted.as_deref() == Some(proof_generation.as_str()) {
                            records[index].current_generation_fenced = true;
                            records[index].containment_fence_attempt = Some(fenced_attempt);
                        }
                        records[index].fence_generation = Some(proof_generation);
                        records[index].status = IntentStatus::Fenced;
                    }
                    Some(dispatch_gen) if proof_generation == dispatch_gen => {
                        records[index].handoff_not_applied = true;
                        records[index].outcome_fence_attempt = Some(fenced_attempt);
                        let containment_bound = records[index].current_generation_fenced
                            && records[index]
                                .containment_fence_attempt
                                .is_some_and(|fenced| fenced >= records[index].attempt);
                        if trusted.as_deref() == Some(dispatch_gen.as_str())
                            || trusted.is_none()
                            || containment_bound
                        {
                            records[index].fence_generation =
                                Some(trusted.clone().unwrap_or(dispatch_gen));
                            records[index].status = IntentStatus::Fenced;
                        } else {
                            self.write_journal(records)?;
                            return Err(StateError::new("GENERATION_HANDOFF_REQUIRED"));
                        }
                    }
                    Some(dispatch_gen) if trusted.as_deref() == Some(proof_generation.as_str()) => {
                        records[index].current_generation_fenced = true;
                        records[index].containment_fence_attempt = Some(fenced_attempt);
                        records[index].fence_generation = Some(proof_generation);
                        let outcome_bound = records[index].handoff_not_applied
                            && records[index]
                                .outcome_fence_attempt
                                .is_some_and(|fenced| fenced >= records[index].attempt);
                        if outcome_bound {
                            records[index].status = IntentStatus::Fenced;
                        } else {
                            self.write_journal(records)?;
                            return Err(StateError::new("GENERATION_HANDOFF_REQUIRED"));
                        }
                        let _ = dispatch_gen;
                    }
                    Some(_) => {
                        // A proof from a generation that is
                        // neither the dispatch generation nor
                        // the trusted current one establishes
                        // nothing.
                        return Err(StateError::new("LEDGER_GENERATION_MISMATCH"));
                    }
                }
            }
        }
        self.write_journal(records)
    }

    /// Run a receiver fence closure on a spawned thread with
    /// a bounded wait, mirroring dispatch's effect bound: a
    /// stalling receiver cannot hold the writer flock past
    /// the timeout. A timeout is `FENCE_TIMEOUT_UNKNOWN` —
    /// the fence may have persisted at the receiver — and
    /// records nothing; re-derive the proof later (fencing
    /// the same attempt is idempotent at the receiver).
    fn run_fence_closure<F>(
        fence_timeout: std::time::Duration,
        fence: F,
        dedup_id: &str,
        fingerprint: &str,
        attempt: u64,
    ) -> Result<ReconcileResolution, StateError>
    where
        F: FnOnce(&str, &str, u64) -> ReconcileResolution + Send + 'static,
    {
        if fence_timeout.is_zero() || fence_timeout > MAX_EFFECT_TIMEOUT {
            return Err(StateError::new("FENCE_TIMEOUT_INVALID"));
        }
        let (tx, rx) = std::sync::mpsc::channel::<ReconcileResolution>();
        let dedup_owned = dedup_id.to_string();
        let fingerprint_owned = fingerprint.to_string();
        std::thread::spawn(move || {
            let _ = tx.send(fence(&dedup_owned, &fingerprint_owned, attempt));
        });
        rx.recv_timeout(fence_timeout)
            .map_err(|_| StateError::new("FENCE_TIMEOUT_UNKNOWN"))
    }

    /// Atomically admit and record a receiver fence for an
    /// existing journal record (Dot 2026-12-20 03:16:40).
    /// Requesting a fence persists an epoch at the
    /// receiver — a consequential write — so admission and
    /// the pause check happen under one flock hold: while
    /// the record's domain is paused this refuses
    /// `RECEIVER_DOMAIN_PAUSED` *before* the fence closure
    /// runs (zero fence calls), and a pause commit cannot
    /// land between the check and the fence call, because
    /// the commit needs the same flock. A fence admitted
    /// before a pause commit is in flight and completes;
    /// after the commit no new fence is admitted. Records
    /// that need no fence refuse before the closure too:
    /// a Resolved record (`OPERATION_ALREADY_RESOLVED`)
    /// already holds its completion — fencing it would
    /// spend a receiver write re-asking a settled
    /// question, and a NotApplied answer would manufacture
    /// a mirror conflict from a write nobody needed — and
    /// a Fenced record (`OPERATION_ALREADY_FENCED`)
    /// already holds a validated proof. Only
    /// Pending/Unknown records admit a fence request. The
    /// closure runs on a spawned thread with a bounded
    /// wait (see `run_fence_closure`); its answer is
    /// recorded with `reconcile` semantics (an `Applied`
    /// answer resolves). Recording an already-issued
    /// proof without a new request stays `reconcile`,
    /// allowed while paused. Returns the receiver's
    /// answer on success.
    pub fn request_fence<F>(
        &self,
        operation_id: &str,
        fence_timeout: std::time::Duration,
        fence: F,
    ) -> Result<ReconcileResolution, StateError>
    where
        F: FnOnce(&str, &str, u64) -> ReconcileResolution + Send + 'static,
    {
        let _lock = acquire_counter_lock(&self.counter_path)?;
        let mut records = self.read_journal()?;
        let Some(index) = records.iter().position(|r| r.operation_id == operation_id) else {
            return Err(StateError::new("OPERATION_NOT_FOUND"));
        };
        if records[index].status == IntentStatus::EvidenceConflict {
            return Err(StateError::new("EVIDENCE_CONFLICT"));
        }
        let domain = self.record_domain(&records[index]).to_string();
        if self.paused_domains(&records).contains(&domain) {
            return Err(StateError::new("RECEIVER_DOMAIN_PAUSED"));
        }
        // Only unresolved records need a fence. Refuse
        // settled records before the closure runs so no
        // receiver write is spent re-asking a question the
        // journal already answered. One exception (Dot
        // 2026-12-20 04:30:49): a Fenced record whose
        // generation handoff is pending needs a fence in
        // the current generation — that write is the
        // containment half of the handoff, not a repeat of
        // a settled question. A same-generation Fenced
        // record still refuses.
        match records[index].status {
            IntentStatus::Resolved => {
                return Err(StateError::new("OPERATION_ALREADY_RESOLVED"));
            }
            IntentStatus::Fenced if !self.generation_handoff_pending(&records[index]) => {
                return Err(StateError::new("OPERATION_ALREADY_FENCED"));
            }
            IntentStatus::Fenced => {}
            IntentStatus::Pending | IntentStatus::Unknown => {}
            IntentStatus::EvidenceConflict => {
                return Err(StateError::new("EVIDENCE_CONFLICT"));
            }
        }
        let dedup_id = format!("{}:{operation_id}", self.state_id);
        let fingerprint = records[index].fingerprint.clone();
        let attempt = records[index].attempt;
        let resolution =
            Self::run_fence_closure(fence_timeout, fence, &dedup_id, &fingerprint, attempt)?;
        self.reconcile_locked(&mut records, operation_id, resolution.clone())?;
        Ok(resolution)
    }

    /// Atomically admit and record a checkpoint fence for
    /// an operation with no journal record yet: the
    /// request-side counterpart of `record_checkpoint_fenced`
    /// (Dot 2026-12-20 03:16:40). Under one flock hold:
    /// journal presence, pause check (refuses
    /// `RECEIVER_DOMAIN_PAUSED` before the fence closure
    /// runs — zero fence calls while paused), existing
    /// record, current-state target, bounded fence call,
    /// proof validation, Fenced record insertion. An
    /// `Applied` answer refuses `CHECKPOINT_EFFECT_APPLIED`
    /// and records nothing (the effect landed; the gate
    /// stays closed). A timeout records nothing
    /// (`FENCE_TIMEOUT_UNKNOWN`). Recording a proof issued
    /// before a pause commit stays
    /// `record_checkpoint_fenced`, allowed while paused
    /// and unlocking no retry.
    pub fn request_checkpoint_fence<F>(
        &self,
        operation_id: &str,
        approval_id: &str,
        now: u64,
        fence_timeout: std::time::Duration,
        fence: F,
    ) -> Result<(), StateError>
    where
        F: FnOnce(&str, &str, u64) -> ReconcileResolution + Send + 'static,
    {
        let _lock = acquire_counter_lock(&self.counter_path)?;
        if !self.journal_path().exists() {
            return Err(StateError::new("INTENT_JOURNAL_MISSING"));
        }
        let mut records = self.read_journal()?;
        if self.paused_domains(&records).contains(&self.trust_domain) {
            return Err(StateError::new("RECEIVER_DOMAIN_PAUSED"));
        }
        if records.iter().any(|r| r.operation_id == operation_id) {
            return Err(StateError::new("OPERATION_ALREADY_JOURNALLED"));
        }
        let (version, payload) = match self.load_locked(now)? {
            LoadOutcome::Current { version, payload } => (version, payload),
            LoadOutcome::RecoveredInterruptedCommit { .. } => {
                return Err(StateError::new("STATE_AMBIGUOUS_RECOVERED"));
            }
        };
        let dedup_id = format!("{}:{operation_id}", self.state_id);
        let fingerprint = self.fingerprint(operation_id, version, &payload);
        let resolution = Self::run_fence_closure(fence_timeout, fence, &dedup_id, &fingerprint, 1)?;
        let (proof_dedup, proof_fingerprint, fenced_attempt, proof_generation, proof_authority) =
            match resolution {
                ReconcileResolution::NotAppliedFenced {
                    dedup_id,
                    fingerprint,
                    fenced_attempt,
                    generation: proof_generation,
                    authority: proof_authority,
                } => (
                    dedup_id,
                    fingerprint,
                    fenced_attempt,
                    proof_generation,
                    proof_authority,
                ),
                ReconcileResolution::Applied { .. } => {
                    return Err(StateError::new("CHECKPOINT_EFFECT_APPLIED"));
                }
                ReconcileResolution::NegativeLookup => {
                    return Err(StateError::new("EVIDENCE_INSUFFICIENT_NOT_FENCED"));
                }
            };
        if proof_dedup != dedup_id || proof_fingerprint != fingerprint || fenced_attempt < 1 {
            return Err(StateError::new("FENCE_PROOF_MISMATCH"));
        }
        self.verify_checkpoint_fence_authority(&proof_generation, &proof_authority)?;
        records.push(IntentRecord {
            operation_id: operation_id.to_string(),
            fingerprint,
            version,
            status: IntentStatus::Fenced,
            attempt: fenced_attempt,
            approval_ids: vec![approval_id.to_string()],
            trust_domain: self.trust_domain.clone(),
            conflict_generation: None,
            conflict_seq: None,
            dispatch_generation: None,
            dispatch_authority: None,
            dispatch_baseline_seq: None,
            // The checkpoint proof establishes NotApplied in
            // its own generation; dispatch re-checks
            // currency against the trusted generation, so a
            // later generation change needs a fresh fence
            // before attempt 2 (Dot 04:30:49).
            fence_generation: Some(proof_generation.clone()),
            handoff_not_applied: true,
            current_generation_fenced: self.trusted_generation.as_deref()
                == Some(proof_generation.as_str()),
            outcome_fence_attempt: Some(fenced_attempt),
            containment_fence_attempt: if self.trusted_generation.as_deref()
                == Some(proof_generation.as_str())
            {
                Some(fenced_attempt)
            } else {
                None
            },
        });
        self.write_journal(&records)
    }

    /// The conflicted attempt identity for an operation, if any:
    /// (dedup_id, fingerprint, attempt). The supervisor uses this
    /// for a read-only lookup against the configured receiver;
    /// it dispatches nothing, fences nothing, changes nothing.
    pub fn evidence_conflict_attempt(
        &self,
        operation_id: &str,
    ) -> Result<Option<(String, String, u64)>, StateError> {
        let _lock = acquire_counter_lock(&self.counter_path)?;
        let records = self.read_journal()?;
        Ok(records
            .iter()
            .find(|r| r.operation_id == operation_id && r.status == IntentStatus::EvidenceConflict)
            .map(|r| {
                (
                    format!("{}:{operation_id}", self.state_id),
                    r.fingerprint.clone(),
                    r.attempt,
                )
            }))
    }

    /// Legacy adjudication entry point, superseded by
    /// `adjudicate_evidence_conflict_snapshot` (Dot
    /// 2026-12-20 02:15 + 02:29). A bare receipt or fence
    /// proof carries no ledger generation, seq, fence epoch,
    /// or authority, so it cannot establish currency against
    /// a receiver that just contradicted itself — and an
    /// operator decision alone must never unlock a retry.
    /// This entry point therefore refuses every verdict on a
    /// conflicted record with `OPERATOR_VERDICT_INSUFFICIENT`
    /// (`NegativeLookup` keeps its older, more specific
    /// refusal). The operator may attach ledger evidence and
    /// record a review; the verdict itself is the snapshot.
    /// A record without a conflict returns
    /// `NO_EVIDENCE_CONFLICT`. Dispatches nothing.
    pub fn adjudicate_evidence_conflict(
        &self,
        operation_id: &str,
        verdict: ReconcileResolution,
    ) -> Result<(), StateError> {
        let _lock = acquire_counter_lock(&self.counter_path)?;
        let records = self.read_journal()?;
        let Some(record) = records.iter().find(|r| r.operation_id == operation_id) else {
            return Err(StateError::new("OPERATION_NOT_FOUND"));
        };
        if record.status != IntentStatus::EvidenceConflict {
            return Err(StateError::new("NO_EVIDENCE_CONFLICT"));
        }
        match verdict {
            ReconcileResolution::NegativeLookup => {
                Err(StateError::new("EVIDENCE_INSUFFICIENT_NOT_FENCED"))
            }
            _ => Err(StateError::new("OPERATOR_VERDICT_INSUFFICIENT")),
        }
    }

    /// Note the trusted ledger position at conflict time,
    /// from a read-only lookup made when the contradiction
    /// was observed. The noted `(generation, seq)` is the
    /// currency baseline a resume snapshot must reach: a
    /// snapshot older than the contradiction could show
    /// NotApplied from before a fence-violating apply landed.
    /// Generation must match the guard's trusted generation
    /// and any generation already pinned on the record; seq
    /// only ever moves forward (a later note is stricter,
    /// never weaker). Dispatches and fences nothing.
    pub fn note_conflict_ledger_position(
        &self,
        operation_id: &str,
        generation: &str,
        seq: u64,
    ) -> Result<(), StateError> {
        let _lock = acquire_counter_lock(&self.counter_path)?;
        let mut records = self.read_journal()?;
        let Some(index) = records.iter().position(|r| r.operation_id == operation_id) else {
            return Err(StateError::new("OPERATION_NOT_FOUND"));
        };
        if records[index].status != IntentStatus::EvidenceConflict {
            return Err(StateError::new("NO_EVIDENCE_CONFLICT"));
        }
        if let Some(trusted) = &self.trusted_generation {
            if generation != trusted {
                return Err(StateError::new("LEDGER_GENERATION_MISMATCH"));
            }
        }
        if let Some(pinned) = &records[index].conflict_generation {
            if generation != pinned {
                return Err(StateError::new("LEDGER_GENERATION_MISMATCH"));
            }
        }
        records[index].conflict_generation = Some(generation.to_string());
        records[index].conflict_seq = Some(match records[index].conflict_seq {
            Some(existing) => existing.max(seq),
            None => seq,
        });
        self.write_journal(&records)
    }

    /// Pin the dispatch-generation ledger baseline for an
    /// in-flight attempt, from a read-only lookup made at
    /// dispatch time. The pinned `(generation, seq)` is
    /// the freshness floor a later carried prior outcome
    /// must reach inside the dispatch generation: without
    /// it, a stale carried NotApplied from before the
    /// attempt could have applied would be
    /// indistinguishable from a current one. Set-once and
    /// pre-conflict only: the record must exist and be
    /// Pending or Unknown (`DISPATCH_BASELINE_PIN_TOO_LATE`
    /// for Fenced/Resolved/EvidenceConflict — a
    /// post-contradiction read must not be able to
    /// establish the baseline it is judged against), the
    /// generation must equal the record's dispatch
    /// generation (`LEDGER_GENERATION_MISMATCH`), and a
    /// second pin is refused
    /// (`DISPATCH_BASELINE_ALREADY_PINNED`) — the baseline
    /// is never lowered or replaced. The next attempt
    /// journals a fresh dispatch binding with no baseline,
    /// to be pinned again at its own dispatch time.
    /// Dispatches and fences nothing.
    pub fn pin_dispatch_ledger_baseline(
        &self,
        operation_id: &str,
        generation: &str,
        seq: u64,
    ) -> Result<(), StateError> {
        let _lock = acquire_counter_lock(&self.counter_path)?;
        let mut records = self.read_journal()?;
        let Some(index) = records.iter().position(|r| r.operation_id == operation_id) else {
            return Err(StateError::new("OPERATION_NOT_FOUND"));
        };
        if !matches!(
            records[index].status,
            IntentStatus::Pending | IntentStatus::Unknown
        ) {
            return Err(StateError::new("DISPATCH_BASELINE_PIN_TOO_LATE"));
        }
        if records[index].dispatch_generation.as_deref() != Some(generation) {
            return Err(StateError::new("LEDGER_GENERATION_MISMATCH"));
        }
        if records[index].dispatch_baseline_seq.is_some() {
            return Err(StateError::new("DISPATCH_BASELINE_ALREADY_PINNED"));
        }
        records[index].dispatch_baseline_seq = Some(seq);
        self.write_journal(&records)
    }

    /// Clear an `EvidenceConflict` with one linearizable
    /// trusted-ledger snapshot (Dot 2026-12-20 02:15 +
    /// 02:29). Every condition is fail-closed and the
    /// conflict stands on any refusal:
    /// identity (dedup id, fingerprint, attempt) must match
    /// the journal record (`LEDGER_SNAPSHOT_MISMATCH`);
    /// `authority` must be the guard's configured trusted
    /// authority — unknown authority never resumes
    /// (`LEDGER_AUTHORITY_UNKNOWN`); `generation` must equal
    /// the generation pinned at conflict time (or the guard's
    /// trusted generation) — seq is comparable only inside
    /// its generation (`LEDGER_GENERATION_MISMATCH`, or
    /// `LEDGER_GENERATION_UNKNOWN` when nothing is pinned);
    /// a conflict-time ledger position must have been noted
    /// (`CONFLICT_LEDGER_POSITION_UNKNOWN`) and the snapshot
    /// seq must reach it (`LEDGER_SNAPSHOT_STALE`); a
    /// NotApplied verdict needs `fence_epoch >= attempt` in
    /// the same snapshot (`FENCE_EPOCH_INSUFFICIENT`); an
    /// Applied verdict needs the canonical receipt id
    /// (`RECEIPT_MISMATCH`). Cross-generation (the snapshot
    /// generation differs from the record's dispatch
    /// generation), the carried prior outcome must come
    /// from the dispatch generation under the authority
    /// bound at dispatch time: no binding fails closed
    /// (`PRIOR_AUTHORITY_UNKNOWN`), a mismatched authority
    /// refuses (`PRIOR_AUTHORITY_MISMATCH`), for Applied
    /// and NotApplied alike. A carried NotApplied must
    /// also be fresh inside the dispatch generation: with
    /// a dispatch baseline pinned, `prior.seq` must reach
    /// it — or `max(baseline, conflict_seq)` when the
    /// conflict itself was pinned in the dispatch
    /// generation — else `PRIOR_OUTCOME_STALE`; `prior.seq`
    /// is never compared against another generation's
    /// conflict seq. With no baseline pinned, freshness
    /// rests on the handoff's authoritative cutoff:
    /// matching authority plus fence finality, with
    /// `prior.seq` as the old authority's attested cutoff.
    /// The seq threshold is freshness only, never a
    /// substitute for fence finality. A same-generation
    /// snapshot carrying a prior outcome validates its
    /// authority against the dispatch binding whenever one
    /// is recorded. Applied marks Resolved; NotApplied
    /// restores Fenced, so a fresh approval may dispatch
    /// attempt+1 exactly once. The domain pause lifts only
    /// when zero conflicts remain in the domain. Dispatches
    /// and fences nothing.
    pub fn adjudicate_evidence_conflict_snapshot(
        &self,
        operation_id: &str,
        snapshot: LedgerSnapshot,
    ) -> Result<(), StateError> {
        let _lock = acquire_counter_lock(&self.counter_path)?;
        let mut records = self.read_journal()?;
        let Some(index) = records.iter().position(|r| r.operation_id == operation_id) else {
            return Err(StateError::new("OPERATION_NOT_FOUND"));
        };
        if records[index].status != IntentStatus::EvidenceConflict {
            return Err(StateError::new("NO_EVIDENCE_CONFLICT"));
        }
        let record = &records[index];
        if snapshot.dedup_id != format!("{}:{operation_id}", self.state_id)
            || snapshot.fingerprint != record.fingerprint
            || snapshot.attempt != record.attempt
        {
            return Err(StateError::new("LEDGER_SNAPSHOT_MISMATCH"));
        }
        match &self.trusted_authority {
            Some(authority) if snapshot.authority == *authority => {}
            _ => return Err(StateError::new("LEDGER_AUTHORITY_UNKNOWN")),
        }
        let expected_generation = record
            .conflict_generation
            .clone()
            .or_else(|| self.trusted_generation.clone());
        let Some(expected_generation) = expected_generation else {
            return Err(StateError::new("LEDGER_GENERATION_UNKNOWN"));
        };
        let Some(conflict_seq) = record.conflict_seq else {
            return Err(StateError::new("CONFLICT_LEDGER_POSITION_UNKNOWN"));
        };
        // Currency: seq is comparable only inside its own
        // generation. A snapshot from the pinned
        // generation must reach the conflict-time seq
        // itself; a snapshot from the current trusted
        // generation proves currency through its carried
        // dispatch-generation outcome reaching that seq
        // in the pinned generation (Dot 2026-12-20
        // 05:22:19). The carried-outcome compare in the
        // second branch is valid only because the guard
        // requires `prior.generation == expected_generation`
        // — the same seq space as `conflict_seq`. When the
        // conflict generation differs from the dispatch
        // generation, `prior.seq` is never compared to
        // `conflict_seq` anywhere: cross-generation
        // freshness is decided against the dispatch
        // baseline (or the authoritative handoff cutoff)
        // in the outcome validation below.
        if snapshot.generation == expected_generation {
            if snapshot.seq < conflict_seq {
                return Err(StateError::new("LEDGER_SNAPSHOT_STALE"));
            }
        } else if self.trusted_generation.as_deref() == Some(snapshot.generation.as_str()) {
            match &snapshot.prior_outcome {
                Some(prior) if prior.generation == expected_generation => {
                    if prior.seq < conflict_seq {
                        return Err(StateError::new("LEDGER_SNAPSHOT_STALE"));
                    }
                }
                _ => return Err(StateError::new("LEDGER_GENERATION_MISMATCH")),
            }
        } else {
            return Err(StateError::new("LEDGER_GENERATION_MISMATCH"));
        }
        // Outcome: a snapshot speaks only for its own
        // ledger (Dot 2026-12-20 05:22:19). When its
        // generation differs from the dispatch
        // generation, the dispatch generation's
        // authoritative outcome must arrive explicitly
        // as the carried prior outcome — a new ledger's
        // consistent empty read completes no handoff.
        let dispatch_generation = record.dispatch_generation.clone();
        let dispatch_authority = record.dispatch_authority.clone();
        let dispatch_baseline_seq = record.dispatch_baseline_seq;
        let conflict_generation = record.conflict_generation.clone();
        let record_attempt = record.attempt;
        let receipt_ok = |receipt_id: &Option<String>| {
            receipt_id.as_deref().is_some_and(|id| {
                id == canonical_receipt_id(
                    &snapshot.dedup_id,
                    &snapshot.fingerprint,
                    snapshot.attempt,
                )
            })
        };
        let cross_generation = dispatch_generation
            .as_deref()
            .is_some_and(|dispatch_gen| dispatch_gen != snapshot.generation);
        if cross_generation {
            let dispatch_gen = dispatch_generation.as_deref().unwrap();
            let Some(prior) = &snapshot.prior_outcome else {
                return Err(StateError::new("GENERATION_HANDOFF_REQUIRED"));
            };
            if prior.generation != dispatch_gen {
                return Err(StateError::new("LEDGER_SNAPSHOT_MISMATCH"));
            }
            // The carried outcome must be the dispatch
            // authority's own verdict, bound at dispatch
            // time. No binding (a record written before the
            // binding existed) fails closed; a mismatched
            // authority is not the trusted handoff. This
            // gates Applied and NotApplied alike: an
            // inconsistent handoff resolves nothing and
            // unlocks nothing.
            match dispatch_authority.as_deref() {
                Some(authority) if !authority.is_empty() && prior.authority == authority => {}
                Some(authority) if !authority.is_empty() => {
                    return Err(StateError::new("PRIOR_AUTHORITY_MISMATCH"));
                }
                _ => return Err(StateError::new("PRIOR_AUTHORITY_UNKNOWN")),
            }
            // An authoritative Applied from either ledger
            // resolves: the effect happened exactly once,
            // and no retry is unlocked. Applied is terminal
            // and receipt-bound, so no seq freshness
            // threshold applies to it (a later seq cannot
            // un-apply the effect); the currency check
            // above still applies.
            if prior.outcome == LedgerOutcome::Applied {
                if !receipt_ok(&prior.receipt_id) {
                    return Err(StateError::new("RECEIPT_MISMATCH"));
                }
                records[index].status = IntentStatus::Resolved;
            } else if snapshot.outcome == LedgerOutcome::Applied {
                if !receipt_ok(&snapshot.receipt_id) {
                    return Err(StateError::new("RECEIPT_MISMATCH"));
                }
                records[index].status = IntentStatus::Resolved;
            } else {
                // NotApplied needs freshness inside the
                // dispatch generation, both handoff halves,
                // and containment. Freshness first: with a
                // dispatch baseline pinned, the carried
                // outcome must reach it — or
                // max(baseline, conflict_seq) when the
                // conflict itself was pinned in the dispatch
                // generation (the one case where
                // conflict_seq shares the prior's seq
                // space). `prior.seq` is never compared
                // against another generation's conflict
                // seq. With no baseline pinned, the
                // handoff's authoritative cutoff applies:
                // the matching authority above plus fence
                // finality below are decisive, and
                // `prior.seq` stands as that authority's
                // attested cutoff rather than a threshold.
                // Either way the seq check is freshness
                // only, never a substitute for fence
                // finality.
                let freshness_threshold = match dispatch_baseline_seq {
                    Some(baseline) => {
                        if conflict_generation.as_deref() == Some(dispatch_gen) {
                            Some(baseline.max(conflict_seq))
                        } else {
                            Some(baseline)
                        }
                    }
                    None => None,
                };
                if let Some(threshold) = freshness_threshold {
                    if prior.seq < threshold {
                        return Err(StateError::new("PRIOR_OUTCOME_STALE"));
                    }
                }
                // Both halves: the dispatch generation's
                // fenced NotApplied (carried) and
                // containment in the snapshot's generation,
                // which must be the current trusted
                // generation.
                if prior.fence_epoch < record_attempt {
                    return Err(StateError::new("FENCE_EPOCH_INSUFFICIENT"));
                }
                if self.trusted_generation.as_deref() != Some(snapshot.generation.as_str()) {
                    return Err(StateError::new("GENERATION_HANDOFF_REQUIRED"));
                }
                if snapshot.fence_epoch < record_attempt {
                    return Err(StateError::new("FENCE_EPOCH_INSUFFICIENT"));
                }
                records[index].handoff_not_applied = true;
                records[index].outcome_fence_attempt = Some(record_attempt);
                records[index].current_generation_fenced = true;
                records[index].containment_fence_attempt = Some(record_attempt);
                records[index].fence_generation = Some(snapshot.generation.clone());
                records[index].status = IntentStatus::Fenced;
            }
        } else {
            if let Some(prior) = &snapshot.prior_outcome {
                let expected_prior = dispatch_generation
                    .as_deref()
                    .unwrap_or(snapshot.generation.as_str());
                if prior.generation != expected_prior {
                    return Err(StateError::new("LEDGER_SNAPSHOT_MISMATCH"));
                }
                // A carried outcome riding a same-generation
                // snapshot must still be the dispatch
                // authority's verdict whenever a binding is
                // recorded; the snapshot's own outcome and
                // currency decide the rest, unchanged.
                if let Some(authority) = dispatch_authority.as_deref() {
                    if !authority.is_empty() && prior.authority != authority {
                        return Err(StateError::new("PRIOR_AUTHORITY_MISMATCH"));
                    }
                }
            }
            match snapshot.outcome {
                LedgerOutcome::Applied => {
                    if !receipt_ok(&snapshot.receipt_id) {
                        return Err(StateError::new("RECEIPT_MISMATCH"));
                    }
                    records[index].status = IntentStatus::Resolved;
                }
                LedgerOutcome::NotApplied => {
                    if snapshot.fence_epoch < record_attempt {
                        return Err(StateError::new("FENCE_EPOCH_INSUFFICIENT"));
                    }
                    // Same-generation snapshot: outcome and
                    // containment arrive in one linearizable
                    // verdict from the dispatch generation
                    // itself, so both halves land together.
                    // If the trusted generation has since
                    // moved, the dispatch gate still requires
                    // the current-generation fence.
                    records[index].handoff_not_applied = true;
                    records[index].outcome_fence_attempt = Some(record_attempt);
                    records[index].current_generation_fenced =
                        self.trusted_generation.as_deref() == Some(snapshot.generation.as_str());
                    records[index].containment_fence_attempt =
                        if records[index].current_generation_fenced {
                            Some(record_attempt)
                        } else {
                            None
                        };
                    records[index].fence_generation = Some(snapshot.generation.clone());
                    records[index].status = IntentStatus::Fenced;
                }
            }
        }
        records[index].conflict_generation = None;
        records[index].conflict_seq = None;
        self.write_journal(&records)
    }

    /// Dispatch one approved operation against guarded state. Only
    /// `Current` dispatches; rejected, ambiguous-recovered, already
    /// resolved, conflicting, or UNKNOWN-blocked dispatch zero
    /// effects. The flock spans journal check + load + effect, and
    /// the effect itself is bounded by `effect_timeout` (see module
    /// docs). The closure must own its receiver (`'static`): it runs
    /// on a spawned thread so a stall cannot hold the writer lock.
    pub fn dispatch_guarded<T, E, F>(
        &self,
        now: u64,
        operation_id: &str,
        effect_timeout: std::time::Duration,
        effect: F,
    ) -> Result<(DispatchPermit, T), DispatchError<E>>
    where
        F: FnOnce(&DispatchPermit) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: Send + 'static,
    {
        self.dispatch_guarded_authorized(
            now,
            operation_id,
            None,
            effect_timeout,
            |_| Ok(()),
            effect,
        )
    }

    /// `dispatch_guarded` with a supervisor authorize hook. The
    /// hook runs under the flock against the exact permit
    /// (operation id, version, payload, fingerprint, attempt)
    /// after the journal and state checks and before any intent is
    /// journalled. `Err(code)` refuses cleanly: zero effects, no
    /// Pending record, no UNKNOWN left behind. This is where a
    /// trusted approval record is verified — the caller's string
    /// operation id alone is never approval.
    pub fn dispatch_guarded_authorized<T, E, A, F>(
        &self,
        now: u64,
        operation_id: &str,
        approval_id: Option<&str>,
        effect_timeout: std::time::Duration,
        authorize: A,
        effect: F,
    ) -> Result<(DispatchPermit, T), DispatchError<E>>
    where
        A: FnOnce(&DispatchPermit) -> Result<(), &'static str>,
        F: FnOnce(&DispatchPermit) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: Send + 'static,
    {
        self.dispatch_guarded_authorized_with_baseline(
            now,
            operation_id,
            approval_id,
            effect_timeout,
            None,
            authorize,
            effect,
        )
    }

    /// `dispatch_guarded_authorized` with the dispatch
    /// baseline bound into the Pending journal commit
    /// itself (Dot 2026-12-20 06:47:04): `baseline` is
    /// the `(generation, seq)` read from the receiver
    /// ledger *before* dispatch, and it is journalled
    /// atomically with the intent — a seq observed after
    /// dispatch is never called the dispatch baseline.
    /// The generation must equal the guard's trusted
    /// generation, else `LEDGER_GENERATION_MISMATCH`
    /// before the authorize hook (approval neither
    /// consulted nor burned, zero effects, no record).
    /// `None` keeps the no-baseline path: cross-generation
    /// freshness then rests on the handoff cutoff, and
    /// `pin_dispatch_ledger_baseline` remains only a
    /// legacy setup path for such records.
    #[allow(clippy::too_many_arguments)]
    pub fn dispatch_guarded_authorized_with_baseline<T, E, A, F>(
        &self,
        now: u64,
        operation_id: &str,
        approval_id: Option<&str>,
        effect_timeout: std::time::Duration,
        baseline: Option<(&str, u64)>,
        authorize: A,
        effect: F,
    ) -> Result<(DispatchPermit, T), DispatchError<E>>
    where
        A: FnOnce(&DispatchPermit) -> Result<(), &'static str>,
        F: FnOnce(&DispatchPermit) -> Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: Send + 'static,
    {
        if operation_id.is_empty()
            || operation_id.len() > 128
            || !operation_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err(DispatchError::State(StateError::new(
                "OPERATION_ID_INVALID",
            )));
        }
        if effect_timeout.is_zero() || effect_timeout > MAX_EFFECT_TIMEOUT {
            return Err(DispatchError::State(StateError::new(
                "OPERATION_TIMEOUT_INVALID",
            )));
        }
        let _lock = acquire_counter_lock(&self.counter_path).map_err(DispatchError::State)?;
        let mut records = self.read_journal().map_err(DispatchError::State)?;
        // Unresolved first, before any load: state recovering to
        // `Current` must never license resending an UNKNOWN effect,
        // and no distinct operation may jump ahead of it either. A
        // Fenced record is not unresolved: the receiver guarantees
        // that attempt can never apply.
        if let Some(unresolved) = records
            .iter()
            .find(|r| matches!(r.status, IntentStatus::Pending | IntentStatus::Unknown))
        {
            return Err(DispatchError::UnknownUnresolved {
                operation_id: unresolved.operation_id.clone(),
            });
        }
        // Evidence conflict blocks before load and before the
        // authorize hook: a fresh approval is neither consulted
        // nor burned, and the receiver sees zero calls. The
        // block is domain-wide (Dot 2026-12-20 02:15): a
        // confirmed contradiction impeaches the receiver's
        // guarantee class, so every consequential write in the
        // trust domain pauses, not just the conflicted
        // operation. The conflicted operation itself keeps
        // `EVIDENCE_CONFLICT`; other operations in the domain
        // refuse `RECEIVER_DOMAIN_PAUSED` with no Pending
        // record. The pause is derived from the journal, so it
        // holds across restart. Exit is ledger-snapshot
        // adjudication, never a retry trusting the same
        // receiver's dedup. (Unresolved Pending/Unknown above
        // stays state-wide, checked first.)
        if records
            .iter()
            .any(|r| r.operation_id == operation_id && r.status == IntentStatus::EvidenceConflict)
        {
            return Err(DispatchError::EvidenceConflict {
                operation_id: operation_id.to_string(),
            });
        }
        let op_domain = records
            .iter()
            .find(|r| r.operation_id == operation_id)
            .map(|r| self.record_domain(r).to_string())
            .unwrap_or_else(|| self.trust_domain.clone());
        if self.paused_domains(&records).contains(&op_domain) {
            return Err(DispatchError::ReceiverDomainPaused {
                operation_id: operation_id.to_string(),
                trust_domain: op_domain,
            });
        }
        // Generation handoff gate (Dot 2026-12-20
        // 04:30:49): a Fenced record unlocks the next
        // attempt only when its fence is backed by the
        // current trusted generation. After a generation
        // change the old fence alone proves nothing about
        // the new ledger, so dispatch refuses before the
        // authorize hook — fresh approval neither consulted
        // nor burned, zero receiver calls — until the
        // current-generation fence is recorded.
        if let Some(record) = records.iter().find(|r| r.operation_id == operation_id) {
            if self.generation_handoff_pending(record) {
                return Err(DispatchError::GenerationHandoffRequired {
                    operation_id: operation_id.to_string(),
                });
            }
        }
        let (version, payload) = match self.load_locked(now).map_err(DispatchError::State)? {
            LoadOutcome::Current { version, payload } => (version, payload),
            LoadOutcome::RecoveredInterruptedCommit { version, .. } => {
                return Err(DispatchError::AmbiguousRecovered { version });
            }
        };
        let fingerprint = self.fingerprint(operation_id, version, &payload);
        let existing_index = records.iter().position(|r| r.operation_id == operation_id);
        // Only Resolved/Fenced records reach here (unresolved
        // returned above). A Fenced record runs as the next
        // attempt; any other existing record keeps its attempt for
        // the permit the authorize hook inspects.
        let attempt = match existing_index {
            Some(index) => {
                let existing = &records[index];
                match existing.status {
                    IntentStatus::Fenced => existing.attempt + 1,
                    _ => existing.attempt,
                }
            }
            None => {
                if records.len() >= MAX_INTENT_RECORDS {
                    return Err(DispatchError::State(StateError::new("INTENT_JOURNAL_FULL")));
                }
                1
            }
        };
        let permit = DispatchPermit {
            version,
            payload,
            operation_id: operation_id.to_string(),
            dedup_id: format!("{}:{operation_id}", self.state_id),
            fingerprint: fingerprint.clone(),
            attempt,
        };
        // Baseline generation must be the trusted
        // generation this attempt dispatches under;
        // checked before the authorize hook so a stale
        // pre-dispatch read burns nothing.
        if let Some((baseline_generation, _)) = baseline {
            if self.trusted_generation.as_deref() != Some(baseline_generation) {
                return Err(DispatchError::State(StateError::new(
                    "LEDGER_GENERATION_MISMATCH",
                )));
            }
        }
        // The journal is the sole consumption commit point
        // (Dot 2026-12-20 04:30:49): an approval any journal
        // record bears is spent forever, whatever any other
        // cache says. Checked here, under the flock against
        // the journal as read, before the authorize hook —
        // a spent approval dispatches zero effects even if
        // the hook would allow it.
        if let Some(id) = approval_id {
            if records
                .iter()
                .any(|r| r.approval_ids.iter().any(|seen| seen == id))
            {
                return Err(DispatchError::ApprovalRejected("APPROVAL_CONSUMED"));
            }
        }
        // Approval verified against the exact permit before any
        // intent exists and before operation-state refusals are
        // revealed: an unapproved caller learns nothing about the
        // journal, and a mismatch is a clean zero-effect refusal.
        authorize(&permit).map_err(DispatchError::ApprovalRejected)?;
        if let Some(index) = existing_index {
            let existing = &records[index];
            // Different fingerprint: id reuse for another payload,
            // never collapse.
            if existing.fingerprint != fingerprint {
                return Err(DispatchError::OperationConflict {
                    operation_id: operation_id.to_string(),
                });
            }
            if existing.status == IntentStatus::Resolved {
                return Err(DispatchError::AlreadyResolved {
                    operation_id: operation_id.to_string(),
                });
            }
        }
        // Intent first, effect second: a crash from here on leaves a
        // Pending record, which reads back as UNKNOWN.
        match existing_index {
            Some(index) => {
                records[index].status = IntentStatus::Pending;
                records[index].attempt = attempt;
                records[index].version = version;
                // The new attempt is dispatched under the
                // current trusted generation; handoff state
                // from the fenced attempt does not carry.
                // The dispatch authority binding moves with
                // the generation, and the new attempt starts
                // with no pinned baseline (to be pinned at
                // its own dispatch time).
                records[index].dispatch_generation = self.trusted_generation.clone();
                records[index].dispatch_authority = self.trusted_authority.clone();
                records[index].dispatch_baseline_seq = baseline.map(|(_, seq)| seq);
                records[index].fence_generation = None;
                records[index].handoff_not_applied = false;
                records[index].current_generation_fenced = false;
                records[index].outcome_fence_attempt = None;
                records[index].containment_fence_attempt = None;
                if let Some(id) = approval_id {
                    if !records[index].approval_ids.iter().any(|seen| seen == id) {
                        records[index].approval_ids.push(id.to_string());
                    }
                }
            }
            None => records.push(IntentRecord {
                operation_id: operation_id.to_string(),
                fingerprint,
                version,
                status: IntentStatus::Pending,
                attempt,
                approval_ids: approval_id
                    .map(|id| vec![id.to_string()])
                    .unwrap_or_default(),
                trust_domain: self.trust_domain.clone(),
                conflict_generation: None,
                conflict_seq: None,
                dispatch_generation: self.trusted_generation.clone(),
                dispatch_authority: self.trusted_authority.clone(),
                dispatch_baseline_seq: baseline.map(|(_, seq)| seq),
                fence_generation: None,
                handoff_not_applied: false,
                current_generation_fenced: false,
                outcome_fence_attempt: None,
                containment_fence_attempt: None,
            }),
        }
        self.write_journal(&records).map_err(DispatchError::State)?;

        let (tx, rx) = std::sync::mpsc::channel::<Result<T, E>>();
        let effect_permit = permit.clone();
        std::thread::spawn(move || {
            let _ = tx.send(effect(&effect_permit));
        });
        match rx.recv_timeout(effect_timeout) {
            Ok(Ok(out)) => {
                // If recording Resolved fails, the effect happened
                // but the journal still says Pending: report UNKNOWN
                // rather than a clean success.
                self.set_intent_status(&mut records, operation_id, IntentStatus::Resolved)
                    .map_err(|_| DispatchError::UnknownUnresolved {
                        operation_id: operation_id.to_string(),
                    })?;
                Ok((permit, out))
            }
            Ok(Err(e)) => {
                let _ = self.set_intent_status(&mut records, operation_id, IntentStatus::Unknown);
                Err(DispatchError::Effect(e))
            }
            Err(_) => {
                let _ = self.set_intent_status(&mut records, operation_id, IntentStatus::Unknown);
                Err(DispatchError::EffectTimeoutUnknown {
                    operation_id: operation_id.to_string(),
                })
            }
        }
    }

    fn load_locked(&self, now: u64) -> Result<LoadOutcome, StateError> {
        refuse_symlink(&self.state_path)?;
        let counter = match self.read_counter()? {
            Some(version) => version,
            None => return Err(StateError::new("COUNTER_UNAVAILABLE")),
        };
        let text = fs::read_to_string(&self.state_path)
            .map_err(|_| StateError::new("STATE_UNAVAILABLE"))?;
        let snapshot: Snapshot =
            serde_json::from_str(&text).map_err(|_| StateError::new("STATE_INVALID"))?;
        if snapshot.state_id != self.state_id {
            return Err(StateError::new("STATE_ID_MISMATCH"));
        }
        let payload = hex_decode(&snapshot.payload_hex).ok_or(StateError::new("STATE_INVALID"))?;
        if !self.mac_valid(
            "snapshot",
            snapshot.version,
            snapshot.expires_at,
            &payload,
            &snapshot.mac_hex,
        ) {
            return Err(StateError::new("STATE_MAC_INVALID"));
        }
        if now > snapshot.expires_at {
            return Err(StateError::new("STATE_EXPIRED"));
        }
        if snapshot.version < counter {
            return Err(StateError::new("STATE_ROLLBACK"));
        }
        if snapshot.version == counter {
            return Ok(LoadOutcome::Current {
                version: snapshot.version,
                payload,
            });
        }
        if snapshot.version == counter + 1 {
            // Interrupted commit: the MAC proves the key holder wrote
            // this state; heal the counter forward, never backward.
            self.write_counter(snapshot.version)?;
            return Ok(LoadOutcome::RecoveredInterruptedCommit {
                version: snapshot.version,
                payload,
            });
        }
        Err(StateError::new("STATE_AHEAD"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    const KEY: &[u8] = b"test-key-0123456789-0123456789ab";
    const FAR_FUTURE: u64 = 9_999_999_999;

    struct Fixture {
        _dir: tempfile::TempDir,
        state_path: PathBuf,
        counter_path: PathBuf,
        anchor_path: PathBuf,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("agent-state");
        let counter_dir = dir.path().join("supervisor");
        fs::create_dir_all(&state_dir).unwrap();
        fs::create_dir_all(&counter_dir).unwrap();
        Fixture {
            state_path: state_dir.join("ledger.state"),
            counter_path: counter_dir.join("ledger.counter"),
            anchor_path: counter_dir.join("ledger.anchor"),
            _dir: dir,
        }
    }

    fn guard_anchored(f: &Fixture) -> StateGuard {
        guard(f)
            .with_freshness_anchor(f.anchor_path.clone())
            .unwrap()
    }

    fn guard(f: &Fixture) -> StateGuard {
        StateGuard::new(
            KEY.to_vec(),
            "ledger",
            f.state_path.clone(),
            f.counter_path.clone(),
        )
        .unwrap()
        .with_trust_domain(
            "receiver:ledger|ledger:main|fence:main",
            "fake-authority",
            "fake-gen-1",
        )
        .unwrap()
    }

    /// Linearizable ledger snapshot for the record's attempt,
    /// as a read-only lookup against the trusted ledger would
    /// return it. Seq defaults past the noted conflict
    /// position (10) so currency passes unless a test
    /// overrides it.
    fn snapshot_evidence(
        g: &StateGuard,
        operation_id: &str,
        outcome: LedgerOutcome,
    ) -> LedgerSnapshot {
        let records = g.read_journal().unwrap();
        let record = records
            .iter()
            .find(|r| r.operation_id == operation_id)
            .unwrap();
        let dedup_id = format!("{}:{}", g.state_id, operation_id);
        LedgerSnapshot {
            receipt_id: match outcome {
                LedgerOutcome::Applied => Some(canonical_receipt_id(
                    &dedup_id,
                    &record.fingerprint,
                    record.attempt,
                )),
                LedgerOutcome::NotApplied => None,
            },
            dedup_id,
            fingerprint: record.fingerprint.clone(),
            attempt: record.attempt,
            generation: "fake-gen-1".to_string(),
            authority: "fake-authority".to_string(),
            seq: 11,
            fence_epoch: record.attempt,
            outcome,
            prior_outcome: None,
        }
    }

    /// Drive op-1 into EvidenceConflict and note the
    /// conflict-time ledger position (seq 10).
    fn conflict_op1(g: &StateGuard) {
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        g.reconcile("op-1", fenced_evidence(g, "op-1")).unwrap();
        assert_eq!(
            g.reconcile("op-1", receipt_evidence(g, "op-1"))
                .unwrap_err()
                .code,
            "EVIDENCE_CONFLICT"
        );
        g.note_conflict_ledger_position("op-1", "fake-gen-1", 10)
            .unwrap();
    }

    #[test]
    fn valid_increment_loads_positive_control() {
        let f = fixture();
        let g = guard(&f);
        assert_eq!(g.commit(b"balance=100", FAR_FUTURE).unwrap(), 1);
        assert_eq!(g.commit(b"balance=90", FAR_FUTURE).unwrap(), 2);
        assert_eq!(
            g.load(1_000).unwrap(),
            LoadOutcome::Current {
                version: 2,
                payload: b"balance=90".to_vec()
            }
        );
    }

    #[test]
    fn stale_valid_mac_snapshot_rejected_state_rollback() {
        let f = fixture();
        let g = guard(&f);
        g.commit(b"balance=100", FAR_FUTURE).unwrap();
        let old_snapshot = fs::read(&f.state_path).unwrap();
        g.commit(b"balance=10", FAR_FUTURE).unwrap();
        // Same-UID agent restores the old, validly MAC'd snapshot.
        fs::write(&f.state_path, old_snapshot).unwrap();
        assert_eq!(g.load(1_000).unwrap_err().code, "STATE_ROLLBACK");
    }

    #[test]
    fn missing_counter_with_state_present_fails_closed() {
        let f = fixture();
        let g = guard(&f);
        g.commit(b"balance=100", FAR_FUTURE).unwrap();
        fs::remove_file(&f.counter_path).unwrap();
        assert_eq!(g.load(1_000).unwrap_err().code, "COUNTER_UNAVAILABLE");
    }

    #[test]
    fn corrupt_or_forged_counter_fails_closed() {
        let f = fixture();
        let g = guard(&f);
        g.commit(b"balance=100", FAR_FUTURE).unwrap();
        fs::write(&f.counter_path, b"{\"version\":0}").unwrap();
        assert_eq!(g.load(1_000).unwrap_err().code, "COUNTER_INVALID");
    }

    #[test]
    fn tampered_payload_fails_mac_not_rollback() {
        let f = fixture();
        let g = guard(&f);
        g.commit(b"balance=100", FAR_FUTURE).unwrap();
        let text = fs::read_to_string(&f.state_path).unwrap();
        // Flip one hex digit of the payload, keep version/counter equal.
        let tampered = text.replacen("62616c616e63653d313030", "62616c616e63653d393939", 1);
        assert_ne!(text, tampered);
        fs::write(&f.state_path, tampered).unwrap();
        assert_eq!(g.load(1_000).unwrap_err().code, "STATE_MAC_INVALID");
    }

    #[test]
    fn interrupted_write_state_ahead_by_one_recovers_and_heals() {
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let counter_v1 = fs::read(&f.counter_path).unwrap();
        g.commit(b"v2", FAR_FUTURE).unwrap();
        // Simulate crash after state rename, before counter advance.
        fs::write(&f.counter_path, counter_v1).unwrap();
        assert_eq!(
            g.load(1_000).unwrap(),
            LoadOutcome::RecoveredInterruptedCommit {
                version: 2,
                payload: b"v2".to_vec()
            }
        );
        // Counter healed forward: next load is plain Current, and a
        // rollback to v1 is now rejected.
        assert!(matches!(
            g.load(1_000).unwrap(),
            LoadOutcome::Current { version: 2, .. }
        ));
    }

    #[test]
    fn state_ahead_by_more_than_one_fails_closed() {
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let counter_v1 = fs::read(&f.counter_path).unwrap();
        g.commit(b"v2", FAR_FUTURE).unwrap();
        g.commit(b"v3", FAR_FUTURE).unwrap();
        fs::write(&f.counter_path, counter_v1).unwrap();
        assert_eq!(g.load(1_000).unwrap_err().code, "STATE_AHEAD");
    }

    #[test]
    fn expired_snapshot_fails_closed_freeze() {
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", 2_000).unwrap();
        assert_eq!(g.load(2_001).unwrap_err().code, "STATE_EXPIRED");
    }

    #[test]
    fn cross_state_transplant_rejected() {
        let f = fixture();
        let g = guard(&f);
        g.commit(b"ledger-data", FAR_FUTURE).unwrap();
        // A snapshot from one state file must not load as another,
        // even with a valid counter for the other id.
        let other_state = f.state_path.with_file_name("bundle.state");
        let other_counter = f.counter_path.with_file_name("bundle.counter");
        let other =
            StateGuard::new(KEY.to_vec(), "bundle", other_state.clone(), other_counter).unwrap();
        other.commit(b"bundle-data", FAR_FUTURE).unwrap();
        fs::copy(&f.state_path, &other_state).unwrap();
        assert_eq!(other.load(1_000).unwrap_err().code, "STATE_ID_MISMATCH");
    }

    #[test]
    fn counter_colocated_with_state_refused() {
        let f = fixture();
        let colocated = f.state_path.parent().unwrap().join("ledger.counter");
        let err = StateGuard::new(KEY.to_vec(), "ledger", f.state_path.clone(), colocated)
            .err()
            .unwrap();
        assert_eq!(err.code, "COUNTER_COLOCATED");
    }

    #[test]
    fn short_key_refused() {
        let f = fixture();
        let err = StateGuard::new(
            b"short".to_vec(),
            "ledger",
            f.state_path.clone(),
            f.counter_path.clone(),
        )
        .err()
        .unwrap();
        assert_eq!(err.code, "KEY_TOO_SHORT");
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_counter_refused() {
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let real = f.counter_path.with_extension("real");
        fs::rename(&f.counter_path, &real).unwrap();
        std::os::unix::fs::symlink(&real, &f.counter_path).unwrap();
        assert_eq!(g.load(1_000).unwrap_err().code, "STATE_SYMLINK_REFUSED");
    }

    #[test]
    fn paired_counter_and_state_restore_is_undetectable_without_external_anchor() {
        // Honest limit, encoded: if the attacker can write BOTH files
        // and restores an old valid pair, no in-band check can tell.
        // This is why tier (b) claims must be downgraded and tier (c)
        // needs the counter/key outside agent reach or an anchor.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"balance=100", FAR_FUTURE).unwrap();
        let old_state = fs::read(&f.state_path).unwrap();
        let old_counter = fs::read(&f.counter_path).unwrap();
        g.commit(b"balance=10", FAR_FUTURE).unwrap();
        fs::write(&f.state_path, old_state).unwrap();
        fs::write(&f.counter_path, old_counter).unwrap();
        assert_eq!(
            g.load(1_000).unwrap(),
            LoadOutcome::Current {
                version: 1,
                payload: b"balance=100".to_vec()
            }
        );
    }

    #[test]
    fn concurrent_commits_are_serialized_with_distinct_versions() {
        // Dot's serialization check: cooperating trusted writers must
        // not both claim the same version (acknowledged commit lost).
        let f = fixture();
        let state_path = f.state_path.clone();
        let counter_path = f.counter_path.clone();
        let handles: Vec<_> = (0..16)
            .map(|i| {
                let state_path = state_path.clone();
                let counter_path = counter_path.clone();
                std::thread::spawn(move || {
                    let g =
                        StateGuard::new(KEY.to_vec(), "ledger", state_path, counter_path).unwrap();
                    g.commit(format!("writer-{i}").as_bytes(), FAR_FUTURE)
                })
            })
            .collect();
        let mut versions: Vec<u64> = handles
            .into_iter()
            .map(|h| h.join().unwrap().unwrap())
            .collect();
        versions.sort_unstable();
        assert_eq!(versions, (1..=16).collect::<Vec<u64>>());
        let g = guard(&f);
        match g.load(1_000).unwrap() {
            LoadOutcome::Current { version, .. } => assert_eq!(version, 16),
            other => panic!("expected Current v16, got {other:?}"),
        }
    }

    #[test]
    fn concurrent_recovery_loads_are_serialized() {
        // Interrupted commit (state ahead by one), then many loaders
        // race to heal: all must agree on the same recovered version
        // and none may fail on a torn/colliding counter write.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let counter_v1 = fs::read(&f.counter_path).unwrap();
        g.commit(b"v2", FAR_FUTURE).unwrap();
        fs::write(&f.counter_path, counter_v1).unwrap(); // crash window
        let state_path = f.state_path.clone();
        let counter_path = f.counter_path.clone();
        let handles: Vec<_> = (0..16)
            .map(|_| {
                let state_path = state_path.clone();
                let counter_path = counter_path.clone();
                std::thread::spawn(move || {
                    let g =
                        StateGuard::new(KEY.to_vec(), "ledger", state_path, counter_path).unwrap();
                    g.load(1_000)
                })
            })
            .collect();
        for h in handles {
            match h.join().unwrap().unwrap() {
                LoadOutcome::Current { version: 2, .. }
                | LoadOutcome::RecoveredInterruptedCommit { version: 2, .. } => {}
                other => panic!("expected v2 outcome, got {other:?}"),
            }
        }
        assert_eq!(
            g.load(1_000).unwrap(),
            LoadOutcome::Current {
                version: 2,
                payload: b"v2".to_vec()
            }
        );
    }

    #[test]
    fn counter_path_parent_must_exist() {
        let f = fixture();
        let missing = Path::new("/nonexistent-nexus-dir-xyz").join("c.counter");
        let err = StateGuard::new(KEY.to_vec(), "ledger", f.state_path.clone(), missing)
            .err()
            .unwrap();
        assert_eq!(err.code, "STATE_PATH_INVALID");
    }
    // --- Dispatch wiring (Dot/Claude 2026-12-19): valid state ->
    // exactly one fake-ledger effect; rejected/ambiguous/unresolved
    // -> zero. Operation identity is the caller's approved-operation
    // id, never the state version (Dot 21:05 check 1); an unresolved
    // effect stays UNKNOWN and blocks resend until reconciled,
    // recovery to `Current` is not a resend licence (check 2).

    #[derive(Default)]
    struct FakeLedger {
        /// (dedup_id, fingerprint) per applied effect.
        applied: Vec<(String, String)>,
    }

    impl FakeLedger {
        /// Receiver honours the dedup id: same id + same fingerprint
        /// is a duplicate (no second effect); same id + different
        /// fingerprint is a conflict, never a silent collapse.
        fn apply(&mut self, permit: &DispatchPermit) -> Result<(), &'static str> {
            if let Some((_, fp)) = self.applied.iter().find(|(id, _)| id == &permit.dedup_id) {
                if fp == &permit.fingerprint {
                    return Ok(());
                }
                return Err("OPERATION_CONFLICT");
            }
            self.applied
                .push((permit.dedup_id.clone(), permit.fingerprint.clone()));
            Ok(())
        }
    }

    fn fake() -> std::sync::Arc<std::sync::Mutex<FakeLedger>> {
        std::sync::Arc::new(std::sync::Mutex::new(FakeLedger::default()))
    }

    fn applied_ids(ledger: &std::sync::Arc<std::sync::Mutex<FakeLedger>>) -> Vec<String> {
        ledger
            .lock()
            .unwrap()
            .applied
            .iter()
            .map(|(id, _)| id.clone())
            .collect()
    }

    const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

    /// Receiver fence proof matching the journal record: the
    /// receiver has invalidated this operation's current attempt,
    /// so a late arrival of that attempt can never apply.
    fn fenced_evidence(g: &StateGuard, operation_id: &str) -> ReconcileResolution {
        let records = g.read_journal().unwrap();
        let record = records
            .iter()
            .find(|r| r.operation_id == operation_id)
            .unwrap();
        ReconcileResolution::NotAppliedFenced {
            dedup_id: format!("{}:{}", g.state_id, operation_id),
            fingerprint: record.fingerprint.clone(),
            fenced_attempt: record.attempt,
            generation: g
                .trusted_generation
                .clone()
                .unwrap_or_else(|| "fake-gen-1".to_string()),
            authority: g
                .trusted_authority
                .clone()
                .unwrap_or_else(|| "fake-authority".to_string()),
        }
    }

    /// Authoritative receipt matching the journal record exactly:
    /// dedup id, fingerprint (operation + version + payload), and
    /// attempt, under a receiver-issued receipt id.
    fn receipt_evidence(g: &StateGuard, operation_id: &str) -> ReconcileResolution {
        let records = g.read_journal().unwrap();
        let record = records
            .iter()
            .find(|r| r.operation_id == operation_id)
            .unwrap();
        ReconcileResolution::Applied {
            dedup_id: format!("{}:{}", g.state_id, operation_id),
            fingerprint: record.fingerprint.clone(),
            attempt: record.attempt,
            receipt_id: canonical_receipt_id(
                &format!("{}:{}", g.state_id, operation_id),
                &record.fingerprint,
                record.attempt,
            ),
        }
    }

    #[test]
    fn valid_dispatches_one_distinct_ops_same_version_not_collapsed() {
        let f = fixture();
        let g = guard(&f);
        g.commit(b"balance=100", FAR_FUTURE).unwrap();
        g.commit(b"balance=90", FAR_FUTURE).unwrap();
        let ledger = fake();
        // Two distinct approved operations at the SAME state version
        // must not collapse into one effect (Dot check 1).
        for op in ["op-1", "op-2"] {
            let l = ledger.clone();
            let (permit, ()) = g
                .dispatch_guarded(1_000, op, TIMEOUT, move |permit| {
                    assert_eq!(permit.payload, b"balance=90".to_vec());
                    l.lock().unwrap().apply(permit)
                })
                .unwrap();
            assert_eq!(permit.version, 2);
            assert_eq!(permit.operation_id, op);
            assert_eq!(permit.dedup_id, format!("ledger:{op}"));
        }
        assert_eq!(
            applied_ids(&ledger),
            vec!["ledger:op-1".to_string(), "ledger:op-2".to_string()]
        );
        // Retry of a resolved operation keeps its id and dispatches
        // zero new effects.
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_ALREADY_RESOLVED");
        assert_eq!(applied_ids(&ledger).len(), 2);
    }

    #[test]
    fn rejected_states_dispatch_zero_effects() {
        type Setup = Box<dyn Fn(&Fixture, &StateGuard)>;
        let scenarios: Vec<(&str, Setup)> = vec![
            (
                "STATE_ROLLBACK",
                Box::new(|f, g| {
                    g.commit(b"v1", FAR_FUTURE).unwrap();
                    let old = fs::read(&f.state_path).unwrap();
                    g.commit(b"v2", FAR_FUTURE).unwrap();
                    fs::write(&f.state_path, old).unwrap();
                }),
            ),
            (
                "STATE_MAC_INVALID",
                Box::new(|f, g| {
                    g.commit(b"balance=100", FAR_FUTURE).unwrap();
                    let text = fs::read_to_string(&f.state_path).unwrap();
                    fs::write(
                        &f.state_path,
                        text.replacen("62616c616e63653d313030", "62616c616e63653d393939", 1),
                    )
                    .unwrap();
                }),
            ),
            (
                "STATE_EXPIRED",
                Box::new(|_f, g| {
                    g.commit(b"v1", 500).unwrap();
                }),
            ),
            (
                "COUNTER_UNAVAILABLE",
                Box::new(|f, g| {
                    g.commit(b"v1", FAR_FUTURE).unwrap();
                    fs::remove_file(&f.counter_path).unwrap();
                }),
            ),
            (
                "STATE_AHEAD",
                Box::new(|f, g| {
                    g.commit(b"v1", FAR_FUTURE).unwrap();
                    let counter_v1 = fs::read(&f.counter_path).unwrap();
                    g.commit(b"v2", FAR_FUTURE).unwrap();
                    g.commit(b"v3", FAR_FUTURE).unwrap();
                    fs::write(&f.counter_path, counter_v1).unwrap();
                }),
            ),
        ];
        for (expected_code, setup) in scenarios {
            let f = fixture();
            let g = guard(&f);
            setup(&f, &g);
            let ledger = fake();
            let l = ledger.clone();
            let err = g
                .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                    l.lock().unwrap().apply(permit)
                })
                .unwrap_err();
            assert_eq!(err.code(), expected_code);
            assert!(
                applied_ids(&ledger).is_empty(),
                "{expected_code} dispatched"
            );
        }
    }

    #[test]
    fn recovered_ambiguous_zero_then_retry_dispatches_once() {
        // No unresolved operation exists here: the interrupted commit
        // never dispatched, so after healing a retry may dispatch.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let counter_v1 = fs::read(&f.counter_path).unwrap();
        g.commit(b"v2", FAR_FUTURE).unwrap();
        fs::write(&f.counter_path, counter_v1).unwrap(); // crash window
        let ledger = fake();
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "STATE_AMBIGUOUS_RECOVERED");
        assert!(applied_ids(&ledger).is_empty());
        let l = ledger.clone();
        let (permit, ()) = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap();
        assert_eq!(permit.version, 2);
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn effect_error_is_unknown_and_blocks_resend_until_reconciled() {
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        // Effect error: receiver may or may not have applied, so the
        // operation is UNKNOWN, not retryable.
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, |_permit| {
                Err::<(), &'static str>("boom")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        // Resend of the same operation: zero effects.
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_UNKNOWN");
        // A distinct operation is also blocked while one is UNKNOWN:
        // state may be stale if the unknown effect landed.
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-2", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_UNKNOWN");
        assert!(applied_ids(&ledger).is_empty());
        // Reconcile with fenced not-applied evidence: no dispatch
        // happens during reconcile; a fresh dispatch may now run once.
        g.reconcile("op-1", fenced_evidence(&g, "op-1")).unwrap();
        assert!(applied_ids(&ledger).is_empty());
        let l = ledger.clone();
        g.dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
            l.lock().unwrap().apply(permit)
        })
        .unwrap();
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn reconcile_applied_closes_unknown_without_dispatch() {
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        g.reconcile("op-1", receipt_evidence(&g, "op-1")).unwrap();
        assert!(applied_ids(&ledger).is_empty(), "reconcile dispatched");
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_ALREADY_RESOLVED");
        assert!(applied_ids(&ledger).is_empty());
        // Reconciling an unknown id or a resolved op fails closed.
        assert_eq!(
            g.reconcile("op-404", receipt_evidence(&g, "op-1"))
                .unwrap_err()
                .code,
            "OPERATION_NOT_FOUND"
        );
        assert_eq!(
            g.reconcile("op-1", receipt_evidence(&g, "op-1"))
                .unwrap_err()
                .code,
            "OPERATION_ALREADY_RESOLVED"
        );
    }

    #[test]
    fn receipt_mismatch_refused_stays_unknown_zero_resends() {
        // Dot 22:42 + 23:37 checkpoint: a receipt resolves UNKNOWN
        // only when receipt id, exact operation, action
        // (fingerprint), and attempt all match the journal record.
        // Any mismatch stays UNKNOWN with zero new dispatch; a
        // bare "applied" claim must not even be expressible.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        let good = receipt_evidence(&g, "op-1");
        let ReconcileResolution::Applied {
            dedup_id,
            fingerprint,
            attempt,
            receipt_id,
        } = good.clone()
        else {
            panic!("receipt evidence shape");
        };
        let mismatches = [
            // Another operation's receipt.
            ReconcileResolution::Applied {
                dedup_id: format!("{}:op-2", g.state_id),
                fingerprint: fingerprint.clone(),
                attempt,
                receipt_id: receipt_id.clone(),
            },
            // Same operation, different action fingerprint.
            ReconcileResolution::Applied {
                dedup_id: dedup_id.clone(),
                fingerprint: "0".repeat(64),
                attempt,
                receipt_id: receipt_id.clone(),
            },
            // Same operation and action, wrong attempt.
            ReconcileResolution::Applied {
                dedup_id: dedup_id.clone(),
                fingerprint: fingerprint.clone(),
                attempt: attempt + 1,
                receipt_id: receipt_id.clone(),
            },
            // No receipt id: an unattributed applied claim.
            ReconcileResolution::Applied {
                dedup_id: dedup_id.clone(),
                fingerprint: fingerprint.clone(),
                attempt,
                receipt_id: String::new(),
            },
            // Right operation/action/attempt, wrong receipt id:
            // the receipt object does not match what the receiver
            // issued for this effect (Dot 23:37 mismatched
            // receipt stays UNKNOWN).
            ReconcileResolution::Applied {
                dedup_id: dedup_id.clone(),
                fingerprint: fingerprint.clone(),
                attempt,
                receipt_id: "rcpt-0000000000000000".to_string(),
            },
        ];
        for bad in mismatches {
            assert_eq!(
                g.reconcile("op-1", bad).unwrap_err().code,
                "RECEIPT_MISMATCH"
            );
            // Still UNKNOWN: resend refused, zero effects.
            assert!(g.unresolved_attempt("op-1").unwrap().is_some());
            let l = ledger.clone();
            let err = g
                .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                    l.lock().unwrap().apply(permit)
                })
                .unwrap_err();
            assert_eq!(err.code(), "OPERATION_UNKNOWN");
            assert!(applied_ids(&ledger).is_empty());
        }
        // The exact matching receipt resolves, dispatching nothing.
        g.reconcile("op-1", good).unwrap();
        assert!(g.unresolved_attempt("op-1").unwrap().is_none());
        assert!(applied_ids(&ledger).is_empty());
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_ALREADY_RESOLVED");
        assert!(applied_ids(&ledger).is_empty());
    }

    #[test]
    fn applied_receipt_conflicting_with_fence_is_evidence_conflict_blocks_dispatch() {
        // Contradictory receiver evidence (Dot 2026-12-20 02:03):
        // the fence guarantees attempt 1 can never apply, then a
        // matching receipt claims attempt 1 did apply. Both cannot
        // be true, so the receiver has broken a guarantee — and
        // the retryable-Fenced convergence (attempt 2 dispatch,
        // receiver dedup absorbs it if the receipt was truth)
        // assumes that same receiver still honours dedup after
        // contradicting itself. Split-brain counterexample: the
        // apply lands on one replica, the fence is issued by
        // another that never saw it; attempt 2 routed to the
        // fencing replica applies again — two effects, dedup
        // never engaged. So a matching contradiction is
        // EVIDENCE_CONFLICT: durable, dispatch blocked even with
        // fresh approval, zero receiver calls, exit only via
        // read-only adjudication.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        g.reconcile("op-1", fenced_evidence(&g, "op-1")).unwrap();
        assert_eq!(
            g.reconcile("op-1", receipt_evidence(&g, "op-1"))
                .unwrap_err()
                .code,
            "EVIDENCE_CONFLICT"
        );
        // Fresh approval does not reopen dispatch, the authorize
        // hook is not even consulted (approval stays unburned),
        // and the receiver sees zero calls.
        let authorize_calls = std::sync::Arc::new(std::sync::Mutex::new(0usize));
        let calls = authorize_calls.clone();
        let l = ledger.clone();
        let err = g
            .dispatch_guarded_authorized(
                1_000,
                "op-1",
                Some("appr-fresh"),
                TIMEOUT,
                move |_permit| {
                    *calls.lock().unwrap() += 1;
                    Ok(())
                },
                move |permit| l.lock().unwrap().apply(permit),
            )
            .unwrap_err();
        assert_eq!(err.code(), "EVIDENCE_CONFLICT");
        assert_eq!(*authorize_calls.lock().unwrap(), 0);
        assert!(applied_ids(&ledger).is_empty());
        assert!(!g.journal_has_approval("appr-fresh").unwrap());
        // Conflict survives restart: a fresh guard over the same
        // files still blocks with zero effects.
        let g2 = guard(&f);
        let l = ledger.clone();
        let err = g2
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "EVIDENCE_CONFLICT");
        assert!(applied_ids(&ledger).is_empty());
        // Further ordinary evidence does not clear the conflict:
        // reconcile stays read-only-blocked until adjudication.
        assert_eq!(
            g2.reconcile("op-1", receipt_evidence(&g2, "op-1"))
                .unwrap_err()
                .code,
            "EVIDENCE_CONFLICT"
        );
        assert_eq!(
            g2.reconcile("op-1", fenced_evidence(&g2, "op-1"))
                .unwrap_err()
                .code,
            "EVIDENCE_CONFLICT"
        );
    }

    #[test]
    fn healthy_fence_still_dispatches_attempt_two_exactly_once() {
        // Positive control for the conflict change: a fence with
        // no contradicting receipt stays retryable — fresh
        // dispatch runs as attempt 2 with exactly one effect.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        g.reconcile("op-1", fenced_evidence(&g, "op-1")).unwrap();
        let l = ledger.clone();
        let (permit, ()) = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn mismatched_receipt_against_fence_is_not_a_conflict() {
        // Only matching evidence can contradict: a receipt bound
        // to the wrong fingerprint is not credible, refuses as
        // RECEIPT_MISMATCH, and the healthy fence stays retryable.
        // (The canonical receipt id is derivable from journal
        // fields, so non-matching or unauthenticated claims must
        // never brick a fence — see the reconcile caller
        // contract on authenticated evidence.)
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        g.reconcile("op-1", fenced_evidence(&g, "op-1")).unwrap();
        let dedup_id = "ledger:op-1".to_string();
        let bad = ReconcileResolution::Applied {
            receipt_id: canonical_receipt_id(&dedup_id, "wrong-fingerprint", 1),
            dedup_id,
            fingerprint: "wrong-fingerprint".to_string(),
            attempt: 1,
        };
        assert_eq!(
            g.reconcile("op-1", bad).unwrap_err().code,
            "RECEIPT_MISMATCH"
        );
        let l = ledger.clone();
        let (permit, ()) = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn adjudicated_not_applied_restores_fenced_attempt_two() {
        // Ledger-snapshot adjudication exit, fence-was-truth
        // verdict: conflict clears to Fenced, the domain
        // unpauses, and attempt 2 dispatches exactly once.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        conflict_op1(&g);
        let (dedup_id, fingerprint, attempt) =
            g.evidence_conflict_attempt("op-1").unwrap().unwrap();
        assert_eq!(dedup_id, "ledger:op-1");
        assert_eq!(attempt, 1);
        assert!(!fingerprint.is_empty());
        assert!(g.receiver_domain_paused().unwrap());
        g.adjudicate_evidence_conflict_snapshot(
            "op-1",
            snapshot_evidence(&g, "op-1", LedgerOutcome::NotApplied),
        )
        .unwrap();
        assert!(g.evidence_conflict_attempt("op-1").unwrap().is_none());
        assert!(!g.receiver_domain_paused().unwrap());
        let l = ledger.clone();
        let (permit, ()) = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn adjudicated_applied_resolves_conflict_zero_new_effects() {
        // Ledger-snapshot adjudication exit, receipt-was-truth
        // verdict: conflict clears to Resolved; dispatch stays
        // refused with zero new effects.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        conflict_op1(&g);
        g.adjudicate_evidence_conflict_snapshot(
            "op-1",
            snapshot_evidence(&g, "op-1", LedgerOutcome::Applied),
        )
        .unwrap();
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_ALREADY_RESOLVED");
        assert!(applied_ids(&ledger).is_empty());
        // Adjudication without a conflict refuses.
        assert_eq!(
            g.adjudicate_evidence_conflict_snapshot(
                "op-1",
                snapshot_evidence(&g, "op-1", LedgerOutcome::Applied),
            )
            .unwrap_err()
            .code,
            "NO_EVIDENCE_CONFLICT"
        );
    }

    #[test]
    fn fence_after_resolved_is_evidence_conflict() {
        // Mirror contradiction: the effect confirmed Resolved,
        // then a matching fence proof claims the attempt never
        // applied. The completion report itself is now in doubt,
        // so the record conflicts instead of staying Resolved.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let l = ledger.clone();
        g.dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
            l.lock().unwrap().apply(permit)
        })
        .unwrap();
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
        assert_eq!(
            g.reconcile("op-1", fenced_evidence(&g, "op-1"))
                .unwrap_err()
                .code,
            "EVIDENCE_CONFLICT"
        );
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "EVIDENCE_CONFLICT");
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
        // Ledger-snapshot Applied verdict restores Resolved.
        g.note_conflict_ledger_position("op-1", "fake-gen-1", 10)
            .unwrap();
        g.adjudicate_evidence_conflict_snapshot(
            "op-1",
            snapshot_evidence(&g, "op-1", LedgerOutcome::Applied),
        )
        .unwrap();
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_ALREADY_RESOLVED");
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn evidence_conflict_pauses_whole_receiver_domain() {
        // Dot 2026-12-20 02:15 pick, sharpened 02:29: a confirmed
        // contradiction impeaches the receiver's guarantee class,
        // not just one operation, so consequential writes pause
        // for the whole trust domain. op-2 in the same domain
        // must refuse RECEIVER_DOMAIN_PAUSED with zero receiver
        // calls, the authorize hook unconsulted, no Pending
        // record, and the pause must survive restart (derived
        // from the journal, no separate flag). The conflicted
        // op itself keeps EVIDENCE_CONFLICT. Unresolved
        // (Pending/Unknown) stays state-wide (Dot 02:29:32).
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        g.reconcile("op-1", fenced_evidence(&g, "op-1")).unwrap();
        assert_eq!(
            g.reconcile("op-1", receipt_evidence(&g, "op-1"))
                .unwrap_err()
                .code,
            "EVIDENCE_CONFLICT"
        );
        let authorize_calls = std::sync::Arc::new(std::sync::Mutex::new(0usize));
        let calls = authorize_calls.clone();
        let l = ledger.clone();
        let err = g
            .dispatch_guarded_authorized(
                1_000,
                "op-2",
                Some("appr-op2"),
                TIMEOUT,
                move |_permit| {
                    *calls.lock().unwrap() += 1;
                    Ok(())
                },
                move |permit| l.lock().unwrap().apply(permit),
            )
            .unwrap_err();
        assert_eq!(err.code(), "RECEIVER_DOMAIN_PAUSED");
        assert_eq!(*authorize_calls.lock().unwrap(), 0);
        assert!(applied_ids(&ledger).is_empty());
        assert!(!g.journal_has_approval("appr-op2").unwrap());
        assert!(g
            .read_journal()
            .unwrap()
            .iter()
            .all(|r| r.operation_id != "op-2"));
        // Conflicted op keeps its own code.
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "EVIDENCE_CONFLICT");
        // Restart: fresh guard over the same files still paused.
        let g2 = guard(&f);
        let l = ledger.clone();
        let err = g2
            .dispatch_guarded(1_000, "op-2", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "RECEIVER_DOMAIN_PAUSED");
        assert!(applied_ids(&ledger).is_empty());
    }

    #[test]
    fn snapshot_resume_refuses_wrong_generation_stale_seq_unknown_authority() {
        // Dot 2026-12-20 02:29:32: ledger_seq is comparable
        // only inside its trusted generation. A higher seq
        // from a wrong generation, an unknown authority, a
        // stale seq, a missing conflict-time position, and a
        // fence epoch below the attempt all refuse and the
        // pause stands. Operator-only verdicts refuse too.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        // Conflict without a noted position: no snapshot can
        // prove currency yet.
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        g.reconcile("op-1", fenced_evidence(&g, "op-1")).unwrap();
        assert_eq!(
            g.reconcile("op-1", receipt_evidence(&g, "op-1"))
                .unwrap_err()
                .code,
            "EVIDENCE_CONFLICT"
        );
        assert_eq!(
            g.adjudicate_evidence_conflict_snapshot(
                "op-1",
                snapshot_evidence(&g, "op-1", LedgerOutcome::NotApplied),
            )
            .unwrap_err()
            .code,
            "CONFLICT_LEDGER_POSITION_UNKNOWN"
        );
        // Operator-only / bare-evidence verdicts never unlock.
        assert_eq!(
            g.adjudicate_evidence_conflict("op-1", fenced_evidence(&g, "op-1"))
                .unwrap_err()
                .code,
            "OPERATOR_VERDICT_INSUFFICIENT"
        );
        assert_eq!(
            g.adjudicate_evidence_conflict("op-1", receipt_evidence(&g, "op-1"))
                .unwrap_err()
                .code,
            "OPERATOR_VERDICT_INSUFFICIENT"
        );
        g.note_conflict_ledger_position("op-1", "fake-gen-1", 10)
            .unwrap();
        // Wrong generation with a much higher seq: refuse.
        let mut wrong_gen = snapshot_evidence(&g, "op-1", LedgerOutcome::NotApplied);
        wrong_gen.generation = "fake-gen-2".to_string();
        wrong_gen.seq = 9_999;
        assert_eq!(
            g.adjudicate_evidence_conflict_snapshot("op-1", wrong_gen)
                .unwrap_err()
                .code,
            "LEDGER_GENERATION_MISMATCH"
        );
        // Unknown authority: refuse.
        let mut wrong_auth = snapshot_evidence(&g, "op-1", LedgerOutcome::NotApplied);
        wrong_auth.authority = "someone-else".to_string();
        assert_eq!(
            g.adjudicate_evidence_conflict_snapshot("op-1", wrong_auth)
                .unwrap_err()
                .code,
            "LEDGER_AUTHORITY_UNKNOWN"
        );
        // Stale seq (before conflict time): refuse.
        let mut stale = snapshot_evidence(&g, "op-1", LedgerOutcome::NotApplied);
        stale.seq = 9;
        assert_eq!(
            g.adjudicate_evidence_conflict_snapshot("op-1", stale)
                .unwrap_err()
                .code,
            "LEDGER_SNAPSHOT_STALE"
        );
        // Fence epoch below the attempt: refuse.
        let mut weak_fence = snapshot_evidence(&g, "op-1", LedgerOutcome::NotApplied);
        weak_fence.fence_epoch = 0;
        assert_eq!(
            g.adjudicate_evidence_conflict_snapshot("op-1", weak_fence)
                .unwrap_err()
                .code,
            "FENCE_EPOCH_INSUFFICIENT"
        );
        // Applied without the canonical receipt: refuse.
        let mut bad_receipt = snapshot_evidence(&g, "op-1", LedgerOutcome::Applied);
        bad_receipt.receipt_id = Some("rcpt-0000000000000000".to_string());
        assert_eq!(
            g.adjudicate_evidence_conflict_snapshot("op-1", bad_receipt)
                .unwrap_err()
                .code,
            "RECEIPT_MISMATCH"
        );
        // Pause stood through every refusal; valid snapshot
        // at exactly the conflict seq clears it.
        assert!(g.receiver_domain_paused().unwrap());
        let mut valid = snapshot_evidence(&g, "op-1", LedgerOutcome::NotApplied);
        valid.seq = 10;
        g.adjudicate_evidence_conflict_snapshot("op-1", valid)
            .unwrap();
        assert!(!g.receiver_domain_paused().unwrap());
        let l = ledger.clone();
        let (permit, ()) = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn pause_records_checkpoint_proof_without_unlocking_retry() {
        // Dot 2026-12-20 03:16:40: *requesting* a fence is a
        // receiver write (blocked during pause at the
        // supervisor admission layer), but *recording* an
        // already-issued fence proof is local journal
        // evidence. Recording it during the pause must
        // succeed, must not unpause the domain, and must not
        // unlock a retry: dispatch stays
        // RECEIVER_DOMAIN_PAUSED until ledger-snapshot
        // adjudication clears every conflict, after which
        // the recorded fence dispatches attempt 2 once.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        conflict_op1(&g);
        assert!(g.receiver_domain_paused().unwrap());
        let (dedup_id, fingerprint) = g.checkpoint_fence_target("op-9", 1_000).unwrap();
        let proof = ReconcileResolution::NotAppliedFenced {
            dedup_id,
            fingerprint,
            fenced_attempt: 1,
            generation: "fake-gen-1".to_string(),
            authority: "fake-authority".to_string(),
        };
        g.record_checkpoint_fenced("op-9", "appr-9", proof, 1_000)
            .unwrap();
        assert!(g
            .read_journal()
            .unwrap()
            .iter()
            .any(|r| r.operation_id == "op-9" && r.status == IntentStatus::Fenced));
        // Recording the proof unlocked nothing.
        assert!(g.receiver_domain_paused().unwrap());
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-9", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "RECEIVER_DOMAIN_PAUSED");
        assert!(applied_ids(&ledger).is_empty());
        // Restart: proof and pause both survive.
        let g2 = guard(&f);
        assert!(g2.receiver_domain_paused().unwrap());
        let l = ledger.clone();
        let err = g2
            .dispatch_guarded(1_000, "op-9", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "RECEIVER_DOMAIN_PAUSED");
        // Snapshot adjudication unpauses; the fence recorded
        // during the pause now dispatches attempt 2 once.
        g.adjudicate_evidence_conflict_snapshot(
            "op-1",
            snapshot_evidence(&g, "op-1", LedgerOutcome::NotApplied),
        )
        .unwrap();
        assert!(!g.receiver_domain_paused().unwrap());
        let l = ledger.clone();
        let (permit, ()) = g
            .dispatch_guarded(1_000, "op-9", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-9".to_string()]);
    }

    #[test]
    fn pause_records_fence_proof_and_applied_receipt_without_unpausing() {
        // Dot 2026-12-20 03:16:40, both halves pinned:
        // (a) an already-issued fence proof for a healthy
        // UNKNOWN op records during the pause (local
        // evidence) but unlocks no retry while paused;
        // (b) a healthy op's authenticated exact-match
        // Applied receipt records during the pause, while
        // an ordinary receipt against the conflicted op
        // clears nothing and the domain stays paused.
        // Construction: op-2/op-3 UNKNOWN records are
        // journalled directly (crash-pending intents
        // admitted before the pause committed), because an
        // UNKNOWN blocks dispatch state-wide and op-1's
        // conflict cannot be built after them.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        conflict_op1(&g);
        let mut records = g.read_journal().unwrap();
        for op in ["op-2", "op-3"] {
            records.push(IntentRecord {
                operation_id: op.to_string(),
                fingerprint: g.fingerprint(op, 1, b"v1"),
                version: 1,
                status: IntentStatus::Unknown,
                attempt: 1,
                approval_ids: vec![format!("appr-{op}")],
                trust_domain: g.trust_domain().to_string(),
                conflict_generation: None,
                conflict_seq: None,
                dispatch_generation: None,
                dispatch_authority: None,
                dispatch_baseline_seq: None,
                fence_generation: None,
                handoff_not_applied: false,
                current_generation_fenced: false,
                outcome_fence_attempt: None,
                containment_fence_attempt: None,
            });
        }
        g.write_journal(&records).unwrap();
        // (a) Fence proof records: op-2 becomes Fenced.
        g.reconcile("op-2", fenced_evidence(&g, "op-2")).unwrap();
        assert!(g.unresolved_attempt("op-2").unwrap().is_none());
        assert!(g
            .read_journal()
            .unwrap()
            .iter()
            .any(|r| r.operation_id == "op-2" && r.status == IntentStatus::Fenced));
        // (b) Healthy Applied receipt records: op-3 Resolved.
        g.reconcile("op-3", receipt_evidence(&g, "op-3")).unwrap();
        assert!(g
            .read_journal()
            .unwrap()
            .iter()
            .any(|r| r.operation_id == "op-3" && r.status == IntentStatus::Resolved));
        // Ordinary receipt against the conflicted op clears
        // nothing; the domain stays paused throughout.
        assert_eq!(
            g.reconcile("op-1", receipt_evidence(&g, "op-1"))
                .unwrap_err()
                .code,
            "EVIDENCE_CONFLICT"
        );
        assert!(g.receiver_domain_paused().unwrap());
        // Neither recording unlocked a retry: op-2 attempt 2
        // still refuses with zero receiver effects.
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-2", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "RECEIVER_DOMAIN_PAUSED");
        assert!(applied_ids(&ledger).is_empty());
        // After snapshot adjudication the fence recorded
        // during the pause dispatches attempt 2 exactly
        // once; the resolved op-3 stays resolved.
        g.adjudicate_evidence_conflict_snapshot(
            "op-1",
            snapshot_evidence(&g, "op-1", LedgerOutcome::NotApplied),
        )
        .unwrap();
        assert!(!g.receiver_domain_paused().unwrap());
        let l = ledger.clone();
        let (permit, ()) = g
            .dispatch_guarded(1_000, "op-2", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-2".to_string()]);
    }

    #[test]
    fn pause_records_mirror_conflict_from_fence_proof_against_resolved() {
        // Dot 2026-12-20 03:16:40 consequence: recording a
        // fence proof is local evidence, so a matching
        // proof against a Resolved op during the pause is a
        // new contradiction and must record as
        // EvidenceConflict (extending the pause), not be
        // refused and lost. Two conflicts then need two
        // snapshot adjudications to unpause.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        conflict_op1(&g);
        let mut records = g.read_journal().unwrap();
        records.push(IntentRecord {
            operation_id: "op-3".to_string(),
            fingerprint: g.fingerprint("op-3", 1, b"v1"),
            version: 1,
            status: IntentStatus::Resolved,
            attempt: 1,
            approval_ids: vec!["appr-3".to_string()],
            trust_domain: g.trust_domain().to_string(),
            conflict_generation: None,
            conflict_seq: None,
            dispatch_generation: None,
            dispatch_authority: None,
            dispatch_baseline_seq: None,
            fence_generation: None,
            handoff_not_applied: false,
            current_generation_fenced: false,
            outcome_fence_attempt: None,
            containment_fence_attempt: None,
        });
        g.write_journal(&records).unwrap();
        assert_eq!(
            g.reconcile("op-3", fenced_evidence(&g, "op-3"))
                .unwrap_err()
                .code,
            "EVIDENCE_CONFLICT"
        );
        assert!(g
            .read_journal()
            .unwrap()
            .iter()
            .any(|r| r.operation_id == "op-3" && r.status == IntentStatus::EvidenceConflict));
        // One adjudication is not enough now.
        g.note_conflict_ledger_position("op-3", "fake-gen-1", 10)
            .unwrap();
        g.adjudicate_evidence_conflict_snapshot(
            "op-1",
            snapshot_evidence(&g, "op-1", LedgerOutcome::NotApplied),
        )
        .unwrap();
        assert!(g.receiver_domain_paused().unwrap());
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-2", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "RECEIVER_DOMAIN_PAUSED");
        g.adjudicate_evidence_conflict_snapshot(
            "op-3",
            snapshot_evidence(&g, "op-3", LedgerOutcome::Applied),
        )
        .unwrap();
        assert!(!g.receiver_domain_paused().unwrap());
        assert!(applied_ids(&ledger).is_empty());
    }

    #[test]
    fn fence_request_refused_while_paused_zero_closure_calls() {
        // Dot 2026-12-20 03:16:40: requesting a fence is a
        // receiver write. Atomic admission refuses it while
        // paused *before* the fence closure runs — zero
        // fence calls — while recording an already-issued
        // proof stays allowed (previous tests).
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        conflict_op1(&g);
        let mut records = g.read_journal().unwrap();
        records.push(IntentRecord {
            operation_id: "op-2".to_string(),
            fingerprint: g.fingerprint("op-2", 1, b"v1"),
            version: 1,
            status: IntentStatus::Unknown,
            attempt: 1,
            approval_ids: vec!["appr-2".to_string()],
            trust_domain: g.trust_domain().to_string(),
            conflict_generation: None,
            conflict_seq: None,
            dispatch_generation: None,
            dispatch_authority: None,
            dispatch_baseline_seq: None,
            fence_generation: None,
            handoff_not_applied: false,
            current_generation_fenced: false,
            outcome_fence_attempt: None,
            containment_fence_attempt: None,
        });
        g.write_journal(&records).unwrap();
        let fence_calls = std::sync::Arc::new(std::sync::Mutex::new(0usize));
        let calls = fence_calls.clone();
        assert_eq!(
            g.request_fence("op-2", TIMEOUT, move |dedup_id, fingerprint, attempt| {
                *calls.lock().unwrap() += 1;
                ReconcileResolution::NotAppliedFenced {
                    dedup_id: dedup_id.to_string(),
                    fingerprint: fingerprint.to_string(),
                    fenced_attempt: attempt,
                    generation: "fake-gen-1".to_string(),
                    authority: "fake-authority".to_string(),
                }
            })
            .unwrap_err()
            .code,
            "RECEIVER_DOMAIN_PAUSED"
        );
        assert_eq!(*fence_calls.lock().unwrap(), 0);
        assert!(g.unresolved_attempt("op-2").unwrap().is_some());
        // Checkpoint fence requests refuse the same way.
        let calls = fence_calls.clone();
        assert_eq!(
            g.request_checkpoint_fence(
                "op-9",
                "appr-9",
                1_000,
                TIMEOUT,
                move |dedup_id, fingerprint, attempt| {
                    *calls.lock().unwrap() += 1;
                    ReconcileResolution::NotAppliedFenced {
                        dedup_id: dedup_id.to_string(),
                        fingerprint: fingerprint.to_string(),
                        fenced_attempt: attempt,
                        generation: "fake-gen-1".to_string(),
                        authority: "fake-authority".to_string(),
                    }
                }
            )
            .unwrap_err()
            .code,
            "RECEIVER_DOMAIN_PAUSED"
        );
        assert_eq!(*fence_calls.lock().unwrap(), 0);
    }

    #[test]
    fn fence_request_records_proof_and_timeout_records_nothing() {
        // Healthy path: atomic fence admission calls the
        // receiver once and records the proof; attempt 2
        // then dispatches exactly once. Timeout path: a
        // stalling fence records nothing and the operation
        // stays UNKNOWN (the fence may have persisted at
        // the receiver; re-derive later, never assume).
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        let resolution = g
            .request_fence("op-1", TIMEOUT, |dedup_id, fingerprint, attempt| {
                ReconcileResolution::NotAppliedFenced {
                    dedup_id: dedup_id.to_string(),
                    fingerprint: fingerprint.to_string(),
                    fenced_attempt: attempt,
                    generation: "fake-gen-1".to_string(),
                    authority: "fake-authority".to_string(),
                }
            })
            .unwrap();
        assert!(matches!(
            resolution,
            ReconcileResolution::NotAppliedFenced { .. }
        ));
        let l = ledger.clone();
        let (permit, ()) = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
        // Timeout: op-2 stalls inside the fence closure.
        let err = g
            .dispatch_guarded(1_000, "op-2", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        assert_eq!(
            g.request_fence(
                "op-2",
                std::time::Duration::from_millis(50),
                |dedup_id, fingerprint, attempt| {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                    ReconcileResolution::NotAppliedFenced {
                        dedup_id: dedup_id.to_string(),
                        fingerprint: fingerprint.to_string(),
                        fenced_attempt: attempt,
                        generation: "fake-gen-1".to_string(),
                        authority: "fake-authority".to_string(),
                    }
                }
            )
            .unwrap_err()
            .code,
            "FENCE_TIMEOUT_UNKNOWN"
        );
        assert!(g.unresolved_attempt("op-2").unwrap().is_some());
    }

    #[test]
    fn fence_request_refuses_resolved_and_fenced_before_closure() {
        // Dot 2026-12-20 03:16:40 sharpening (Teddy): a
        // fence request is a consequential receiver write,
        // so admission refuses records that need no fence
        // *before* the closure runs. A Resolved op already
        // has its completion recorded — fencing it spends a
        // receiver write to re-ask a settled question, and a
        // NotApplied answer would manufacture a mirror
        // conflict from a write nobody needed. A Fenced op
        // already holds a validated proof — re-fencing is
        // a needless write. Only Pending/Unknown admit.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let l = ledger.clone();
        g.dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
            l.lock().unwrap().apply(permit)
        })
        .unwrap();
        let fence_calls = std::sync::Arc::new(std::sync::Mutex::new(0usize));
        let calls = fence_calls.clone();
        assert_eq!(
            g.request_fence("op-1", TIMEOUT, move |dedup_id, fingerprint, attempt| {
                *calls.lock().unwrap() += 1;
                ReconcileResolution::NotAppliedFenced {
                    dedup_id: dedup_id.to_string(),
                    fingerprint: fingerprint.to_string(),
                    fenced_attempt: attempt,
                    generation: "fake-gen-1".to_string(),
                    authority: "fake-authority".to_string(),
                }
            })
            .unwrap_err()
            .code,
            "OPERATION_ALREADY_RESOLVED"
        );
        assert_eq!(*fence_calls.lock().unwrap(), 0);
        // Fenced: proof already validated and recorded.
        let err = g
            .dispatch_guarded(1_000, "op-2", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        g.reconcile("op-2", fenced_evidence(&g, "op-2")).unwrap();
        let calls = fence_calls.clone();
        assert_eq!(
            g.request_fence("op-2", TIMEOUT, move |dedup_id, fingerprint, attempt| {
                *calls.lock().unwrap() += 1;
                ReconcileResolution::NotAppliedFenced {
                    dedup_id: dedup_id.to_string(),
                    fingerprint: fingerprint.to_string(),
                    fenced_attempt: attempt,
                    generation: "fake-gen-1".to_string(),
                    authority: "fake-authority".to_string(),
                }
            })
            .unwrap_err()
            .code,
            "OPERATION_ALREADY_FENCED"
        );
        assert_eq!(*fence_calls.lock().unwrap(), 0);
        // Positive control: the recorded fence still
        // dispatches attempt 2 exactly once.
        let l = ledger.clone();
        let (permit, ()) = g
            .dispatch_guarded(1_000, "op-2", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(
            applied_ids(&ledger),
            vec!["ledger:op-1".to_string(), "ledger:op-2".to_string()]
        );
    }

    #[test]
    fn two_conflicts_one_adjudicated_still_paused() {
        // Resume is domain-wide: clearing one of two conflicts
        // does not lift the pause.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        conflict_op1(&g);
        // Second conflict via mirror image on a resolved op
        // journalled directly (dispatch is paused, so op-3's
        // history is seeded as a pre-pause resolved record).
        let mut records = g.read_journal().unwrap();
        records.push(IntentRecord {
            operation_id: "op-3".to_string(),
            fingerprint: g.fingerprint("op-3", 1, b"v1"),
            version: 1,
            status: IntentStatus::Resolved,
            attempt: 1,
            approval_ids: vec!["appr-3".to_string()],
            trust_domain: g.trust_domain().to_string(),
            conflict_generation: None,
            conflict_seq: None,
            dispatch_generation: None,
            dispatch_authority: None,
            dispatch_baseline_seq: None,
            fence_generation: None,
            handoff_not_applied: false,
            current_generation_fenced: false,
            outcome_fence_attempt: None,
            containment_fence_attempt: None,
        });
        g.write_journal(&records).unwrap();
        // Recording a fence proof is local evidence, so the
        // mirror contradiction records during the pause.
        assert_eq!(
            g.reconcile("op-3", fenced_evidence(&g, "op-3"))
                .unwrap_err()
                .code,
            "EVIDENCE_CONFLICT"
        );
        g.note_conflict_ledger_position("op-3", "fake-gen-1", 10)
            .unwrap();
        g.adjudicate_evidence_conflict_snapshot(
            "op-1",
            snapshot_evidence(&g, "op-1", LedgerOutcome::NotApplied),
        )
        .unwrap();
        assert!(g.receiver_domain_paused().unwrap());
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-2", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "RECEIVER_DOMAIN_PAUSED");
        g.adjudicate_evidence_conflict_snapshot(
            "op-3",
            snapshot_evidence(&g, "op-3", LedgerOutcome::Applied),
        )
        .unwrap();
        assert!(!g.receiver_domain_paused().unwrap());
        let l = ledger.clone();
        g.dispatch_guarded(1_000, "op-2", TIMEOUT, move |permit| {
            l.lock().unwrap().apply(permit)
        })
        .unwrap();
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-2".to_string()]);
    }

    #[test]
    fn independent_guard_domain_unaffected_by_pause() {
        // Independent-receiver control is a separate guard
        // over separate state: domain A's pause does not
        // block domain B's dispatch. (Pending/Unknown stays
        // state-wide within each guard; a second receiver
        // mutating the same balance would share invariants
        // and must share the domain — config honesty, see
        // module docs.)
        let fa = fixture();
        let ga = guard(&fa);
        ga.commit(b"v1", FAR_FUTURE).unwrap();
        conflict_op1(&ga);
        assert!(ga.receiver_domain_paused().unwrap());
        let fb = fixture();
        let gb = StateGuard::new(
            KEY.to_vec(),
            "other",
            fb.state_path.clone(),
            fb.counter_path.clone(),
        )
        .unwrap()
        .with_trust_domain(
            "receiver:other|ledger:main|fence:main",
            "fake-authority",
            "fake-gen-1",
        )
        .unwrap();
        gb.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger_b = fake();
        let l = ledger_b.clone();
        gb.dispatch_guarded(1_000, "op-2", TIMEOUT, move |permit| {
            l.lock().unwrap().apply(permit)
        })
        .unwrap();
        assert_eq!(applied_ids(&ledger_b), vec!["other:op-2".to_string()]);
        assert!(!gb.receiver_domain_paused().unwrap());
    }

    #[test]
    fn unresolved_unknown_precedence_over_domain_pause() {
        // State-wide unresolved blocking is checked before the
        // domain pause: with both an UNKNOWN op and a
        // conflict present, dispatch reports OPERATION_UNKNOWN
        // (the in-flight outcome must reconcile first).
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        conflict_op1(&g);
        let mut records = g.read_journal().unwrap();
        records.push(IntentRecord {
            operation_id: "op-2".to_string(),
            fingerprint: g.fingerprint("op-2", 1, b"v1"),
            version: 1,
            status: IntentStatus::Unknown,
            attempt: 1,
            approval_ids: vec!["appr-2".to_string()],
            trust_domain: g.trust_domain().to_string(),
            conflict_generation: None,
            conflict_seq: None,
            dispatch_generation: None,
            dispatch_authority: None,
            dispatch_baseline_seq: None,
            fence_generation: None,
            handoff_not_applied: false,
            current_generation_fenced: false,
            outcome_fence_attempt: None,
            containment_fence_attempt: None,
        });
        g.write_journal(&records).unwrap();
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-4", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_UNKNOWN");
        assert!(applied_ids(&ledger).is_empty());
    }

    #[test]
    fn pending_intent_after_crash_stays_unknown_even_when_state_recovers_current() {
        // Dot check 2, exact case: an operation was dispatched, the
        // process died before the outcome was recorded (Pending
        // intent), and state recovery now loads Current. That is not
        // permission to resend.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let counter_v1 = fs::read(&f.counter_path).unwrap();
        g.commit(b"v2", FAR_FUTURE).unwrap();
        // Crash window for state, plus a pending intent for op-1.
        fs::write(&f.counter_path, counter_v1).unwrap();
        g.write_journal(&[IntentRecord {
            operation_id: "op-1".to_string(),
            fingerprint: g.fingerprint("op-1", 2, b"v2"),
            version: 2,
            status: IntentStatus::Pending,
            attempt: 1,
            approval_ids: vec!["appr-1".to_string()],
            trust_domain: String::new(),
            conflict_generation: None,
            conflict_seq: None,
            dispatch_generation: None,
            dispatch_authority: None,
            dispatch_baseline_seq: None,
            fence_generation: None,
            handoff_not_applied: false,
            current_generation_fenced: false,
            outcome_fence_attempt: None,
            containment_fence_attempt: None,
        }])
        .unwrap();
        // Recovery heals state to Current v2...
        assert!(matches!(
            g.load(1_000).unwrap(),
            LoadOutcome::RecoveredInterruptedCommit { version: 2, .. }
        ));
        assert!(matches!(
            g.load(1_000).unwrap(),
            LoadOutcome::Current { version: 2, .. }
        ));
        // ...but resend is still refused: UNKNOWN, zero effects.
        let ledger = fake();
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_UNKNOWN");
        assert!(applied_ids(&ledger).is_empty());
        // Only reconcile (receiver evidence) unblocks, without dispatch.
        g.reconcile("op-1", fenced_evidence(&g, "op-1")).unwrap();
        let l = ledger.clone();
        g.dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
            l.lock().unwrap().apply(permit)
        })
        .unwrap();
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn same_operation_id_different_payload_is_conflict_zero() {
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let l = ledger.clone();
        g.dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
            l.lock().unwrap().apply(permit)
        })
        .unwrap();
        // State advances; reusing op-1 for a different payload must
        // conflict, not collapse into or replay the first effect.
        g.commit(b"v2-different", FAR_FUTURE).unwrap();
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_CONFLICT");
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn stalling_receiver_times_out_bounded_unknown_writer_unblocked() {
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let l = ledger.clone();
        let started = std::time::Instant::now();
        let err = g
            .dispatch_guarded(
                1_000,
                "op-1",
                std::time::Duration::from_millis(100),
                move |permit| {
                    std::thread::sleep(std::time::Duration::from_millis(600));
                    l.lock().unwrap().apply(permit)
                },
            )
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_TIMEOUT_UNKNOWN");
        assert!(
            started.elapsed() < std::time::Duration::from_millis(500),
            "dispatch not bounded: {:?}",
            started.elapsed()
        );
        // Writer lock was released despite the stalled receiver.
        assert_eq!(g.commit(b"v2", FAR_FUTURE).unwrap(), 2);
        // Immediate resend refused while UNKNOWN.
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_UNKNOWN");
        // The stalled effect eventually lands exactly once; reconcile
        // Applied closes it and no second effect ever runs.
        std::thread::sleep(std::time::Duration::from_millis(700));
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
        g.reconcile("op-1", receipt_evidence(&g, "op-1")).unwrap();
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        // State advanced to v2 meanwhile, so the resolved op-1
        // fingerprint no longer matches: CONFLICT, still zero effects.
        assert_eq!(err.code(), "OPERATION_CONFLICT");
        assert_eq!(applied_ids(&ledger).len(), 1);
    }

    #[test]
    fn dispatch_holds_lock_across_effect_so_cooperating_writer_waits() {
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let state_path = f.state_path.clone();
        let counter_path = f.counter_path.clone();
        let (tx, rx) = std::sync::mpsc::channel::<u64>();
        let rx = std::sync::Arc::new(std::sync::Mutex::new(rx));
        let rx_in_effect = rx.clone();
        let (permit, ()) = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |_permit| {
                let writer = std::thread::spawn(move || {
                    let wg =
                        StateGuard::new(KEY.to_vec(), "ledger", state_path, counter_path).unwrap();
                    let v = wg.commit(b"v2", FAR_FUTURE).unwrap();
                    tx.send(v).unwrap();
                });
                assert!(
                    rx_in_effect
                        .lock()
                        .unwrap()
                        .recv_timeout(std::time::Duration::from_millis(200))
                        .is_err(),
                    "cooperating writer committed during dispatch effect"
                );
                let _ = writer;
                Ok::<(), &'static str>(())
            })
            .unwrap();
        assert_eq!(permit.version, 1);
        assert_eq!(
            rx.lock()
                .unwrap()
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap(),
            2
        );
    }

    #[test]
    fn invalid_operation_id_or_timeout_dispatches_zero() {
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        for bad in ["", "has space", "slash/op", &"x".repeat(129)] {
            let l = ledger.clone();
            let err = g
                .dispatch_guarded(1_000, bad, TIMEOUT, move |permit| {
                    l.lock().unwrap().apply(permit)
                })
                .unwrap_err();
            assert_eq!(err.code(), "OPERATION_ID_INVALID", "id {bad:?}");
        }
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-1", std::time::Duration::ZERO, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_TIMEOUT_INVALID");
        assert!(applied_ids(&ledger).is_empty());
    }

    #[test]
    fn corrupt_intent_journal_fails_closed_zero() {
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let l = ledger.clone();
        g.dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
            l.lock().unwrap().apply(permit)
        })
        .unwrap();
        // Tamper with the journal: dispatch must fail closed, never
        // treat a broken journal as "no unresolved operations".
        let journal_path = f.counter_path.with_extension("intent.json");
        fs::write(&journal_path, b"{\"records\":[]}").unwrap();
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-2", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "INTENT_INVALID");
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn negative_lookup_reconcile_refused_stays_unknown_zero_resends() {
        // Dot 21:36: an empty ledger during a stalled request is not
        // proof of NotApplied. A negative lookup must not clear
        // UNKNOWN; only a receiver fence (old attempt can never
        // apply) or an authoritative receipt may.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        // Receiver lookup says "not seen" — insufficient evidence.
        assert_eq!(
            g.reconcile("op-1", ReconcileResolution::NegativeLookup)
                .unwrap_err()
                .code,
            "EVIDENCE_INSUFFICIENT_NOT_FENCED"
        );
        // Still UNKNOWN: resend and distinct ops dispatch zero.
        for op in ["op-1", "op-2"] {
            let l = ledger.clone();
            let err = g
                .dispatch_guarded(1_000, op, TIMEOUT, move |permit| {
                    l.lock().unwrap().apply(permit)
                })
                .unwrap_err();
            assert_eq!(err.code(), "OPERATION_UNKNOWN");
        }
        assert!(applied_ids(&ledger).is_empty());
    }

    #[test]
    fn fence_proof_mismatch_refused_stays_unknown() {
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        let good = fenced_evidence(&g, "op-1");
        let ReconcileResolution::NotAppliedFenced {
            dedup_id,
            fingerprint,
            fenced_attempt,
            generation,
            authority: _authority,
        } = good
        else {
            panic!("fenced evidence expected");
        };
        // Wrong fingerprint, wrong dedup id, and a fence that does
        // not cover the journal attempt are all refused.
        for bad in [
            ReconcileResolution::NotAppliedFenced {
                dedup_id: dedup_id.clone(),
                fingerprint: "forged".to_string(),
                fenced_attempt,
                generation: generation.clone(),
                authority: "fake-authority".to_string(),
            },
            ReconcileResolution::NotAppliedFenced {
                dedup_id: "ledger:other".to_string(),
                fingerprint: fingerprint.clone(),
                fenced_attempt,
                generation: generation.clone(),
                authority: "fake-authority".to_string(),
            },
            ReconcileResolution::NotAppliedFenced {
                dedup_id: dedup_id.clone(),
                fingerprint: fingerprint.clone(),
                fenced_attempt: 0,
                generation: "fake-gen-1".to_string(),
                authority: "fake-authority".to_string(),
            },
        ] {
            assert_eq!(
                g.reconcile("op-1", bad).unwrap_err().code,
                "FENCE_PROOF_MISMATCH"
            );
        }
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_UNKNOWN");
        assert!(applied_ids(&ledger).is_empty());
    }

    #[test]
    fn fenced_not_applied_fresh_dispatch_uses_next_attempt() {
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let attempts = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u64>::new()));
        let a = attempts.clone();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                a.lock().unwrap().push(permit.attempt);
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        g.reconcile("op-1", fenced_evidence(&g, "op-1")).unwrap();
        let l = ledger.clone();
        let a = attempts.clone();
        let (permit, ()) = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                a.lock().unwrap().push(permit.attempt);
                l.lock().unwrap().apply(permit)
            })
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(*attempts.lock().unwrap(), vec![1, 2]);
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn authorize_rejection_dispatches_zero_and_leaves_no_pending() {
        // The authorize hook runs under the flock against the exact
        // permit (operation + version + payload fingerprint) before
        // any intent is journalled: a trusted-approval mismatch is a
        // clean refusal, not an UNKNOWN.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let l = ledger.clone();
        let err = g
            .dispatch_guarded_authorized(
                1_000,
                "op-1",
                Some("appr-1"),
                TIMEOUT,
                |_permit| Err("APPROVAL_ACTION_MISMATCH"),
                move |permit| l.lock().unwrap().apply(permit),
            )
            .unwrap_err();
        assert_eq!(err.code(), "APPROVAL_ACTION_MISMATCH");
        assert!(applied_ids(&ledger).is_empty());
        // No Pending/Unknown left behind: an authorized dispatch of
        // the same operation runs exactly once.
        let l = ledger.clone();
        g.dispatch_guarded_authorized(
            1_000,
            "op-1",
            Some("appr-1"),
            TIMEOUT,
            |_permit| Ok(()),
            move |permit| l.lock().unwrap().apply(permit),
        )
        .unwrap();
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
        // The journal bears the authorizing approval (the
        // consumption commit point); unknown approvals do not.
        assert!(g.journal_has_approval("appr-1").unwrap());
        assert!(!g.journal_has_approval("appr-999").unwrap());
    }

    fn guard_gen(f: &Fixture, generation: &str) -> StateGuard {
        StateGuard::new(
            KEY.to_vec(),
            "ledger",
            f.state_path.clone(),
            f.counter_path.clone(),
        )
        .unwrap()
        .with_trust_domain(
            "receiver:ledger|ledger:main|fence:main",
            "fake-authority",
            generation,
        )
        .unwrap()
    }

    fn fenced_evidence_gen(
        g: &StateGuard,
        operation_id: &str,
        generation: &str,
    ) -> ReconcileResolution {
        let records = g.read_journal().unwrap();
        let record = records
            .iter()
            .find(|r| r.operation_id == operation_id)
            .unwrap();
        ReconcileResolution::NotAppliedFenced {
            dedup_id: format!("{}:{}", g.state_id, operation_id),
            fingerprint: record.fingerprint.clone(),
            fenced_attempt: record.attempt,
            generation: generation.to_string(),
            authority: "fake-authority".to_string(),
        }
    }

    #[test]
    fn journal_borne_approval_is_spent_even_when_hook_allows() {
        // Journal is the sole consumption commit point (Dot
        // 2026-12-20 04:30:49): an approval the journal bears
        // is spent even if every other cache says otherwise.
        // The guard itself refuses a second dispatch under
        // the same approval — the authorize hook is not the
        // only line of defence.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let l = ledger.clone();
        g.dispatch_guarded_authorized(
            1_000,
            "op-1",
            Some("appr-1"),
            TIMEOUT,
            |_permit| Ok(()),
            move |permit| l.lock().unwrap().apply(permit),
        )
        .unwrap();
        assert_eq!(applied_ids(&ledger).len(), 1);
        // Same approval, distinct operation, hook allows:
        // the journal says spent.
        let l = ledger.clone();
        let err = g
            .dispatch_guarded_authorized(
                1_000,
                "op-2",
                Some("appr-1"),
                TIMEOUT,
                |_permit| Ok(()),
                move |permit| l.lock().unwrap().apply(permit),
            )
            .unwrap_err();
        assert_eq!(err.code(), "APPROVAL_CONSUMED");
        assert_eq!(applied_ids(&ledger).len(), 1);
        // Same approval, same operation: spent, not a replay.
        let l = ledger.clone();
        let err = g
            .dispatch_guarded_authorized(
                1_000,
                "op-1",
                Some("appr-1"),
                TIMEOUT,
                |_permit| Ok(()),
                move |permit| l.lock().unwrap().apply(permit),
            )
            .unwrap_err();
        assert_eq!(err.code(), "APPROVAL_CONSUMED");
        assert_eq!(applied_ids(&ledger).len(), 1);
        // Positive control: a fresh approval dispatches op-2
        // exactly once.
        let l = ledger.clone();
        g.dispatch_guarded_authorized(
            1_000,
            "op-2",
            Some("appr-2"),
            TIMEOUT,
            |_permit| Ok(()),
            move |permit| l.lock().unwrap().apply(permit),
        )
        .unwrap();
        assert_eq!(applied_ids(&ledger).len(), 2);
    }

    #[test]
    fn journal_commit_error_before_rename_approval_usable() {
        // Commit error with uncertain outcome, sub-case
        // error-before-rename (Dot 04:12:41 + Teddy RED spec
        // 04:30:19): nothing durable landed, so a MAC-valid
        // journal read verifies both records absent and the
        // approval stays usable — exactly one effect,
        // attempt 1. Zero receiver calls from the failed
        // commit itself.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let l = ledger.clone();
        set_journal_fault(Some(JournalFault::BeforeRename));
        let err = g
            .dispatch_guarded_authorized(
                1_000,
                "op-1",
                Some("appr-1"),
                TIMEOUT,
                |_permit| Ok(()),
                move |permit| l.lock().unwrap().apply(permit),
            )
            .unwrap_err();
        assert_eq!(err.code(), "STATE_WRITE_FAILED");
        assert!(applied_ids(&ledger).is_empty());
        assert!(!g.journal_has_approval("appr-1").unwrap());
        // Retry re-reads the journal first: both records
        // absent, approval usable, exactly one effect.
        let l = ledger.clone();
        let (permit, ()) = g
            .dispatch_guarded_authorized(
                1_000,
                "op-1",
                Some("appr-1"),
                TIMEOUT,
                |_permit| Ok(()),
                move |permit| l.lock().unwrap().apply(permit),
            )
            .unwrap();
        assert_eq!(permit.attempt, 1);
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn journal_commit_error_after_rename_unknown_zero_resend() {
        // Sub-case error-after-rename: the commit landed but
        // the write returned an error (dir-fsync failure
        // model). The caller cannot know; the next dispatch
        // re-reads the journal under the flock, finds the
        // Pending intent, and refuses UNKNOWN with zero
        // receiver calls — same-process retry included. A
        // fresh guard (restart) verifies the same. Fence
        // evidence then runs attempt 2 exactly once.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let l = ledger.clone();
        set_journal_fault(Some(JournalFault::AfterRename));
        let err = g
            .dispatch_guarded_authorized(
                1_000,
                "op-1",
                Some("appr-1"),
                TIMEOUT,
                |_permit| Ok(()),
                move |permit| l.lock().unwrap().apply(permit),
            )
            .unwrap_err();
        assert_eq!(err.code(), "STATE_WRITE_FAILED");
        assert!(applied_ids(&ledger).is_empty());
        // The journal commit is the consumption point: the
        // approval is spent even though the write errored.
        assert!(g.journal_has_approval("appr-1").unwrap());
        // Same-process retry with a fresh approval: re-read
        // finds Pending, zero new receiver calls.
        let l = ledger.clone();
        let err = g
            .dispatch_guarded_authorized(
                1_000,
                "op-1",
                Some("appr-2"),
                TIMEOUT,
                |_permit| Ok(()),
                move |permit| l.lock().unwrap().apply(permit),
            )
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_UNKNOWN");
        assert!(applied_ids(&ledger).is_empty());
        // Restart: a fresh guard verifies the commit and
        // keeps the same refusal.
        let g2 = guard(&f);
        let l = ledger.clone();
        let err = g2
            .dispatch_guarded_authorized(
                1_000,
                "op-1",
                Some("appr-2"),
                TIMEOUT,
                |_permit| Ok(()),
                move |permit| l.lock().unwrap().apply(permit),
            )
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_UNKNOWN");
        assert!(applied_ids(&ledger).is_empty());
        // Fence evidence closes it; attempt 2 exactly once.
        g2.reconcile("op-1", fenced_evidence(&g2, "op-1")).unwrap();
        let l = ledger.clone();
        let (permit, ()) = g2
            .dispatch_guarded_authorized(
                1_000,
                "op-1",
                Some("appr-2"),
                TIMEOUT,
                |_permit| Ok(()),
                move |permit| l.lock().unwrap().apply(permit),
            )
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn journal_unreadable_dispatch_zero_calls_until_restored() {
        // Journal unreadable or commit uncertain: zero
        // receiver calls until recovery verifies the journal
        // (Dot 04:30:49). A corrupt journal refuses dispatch
        // before any effect, every time, and a restored
        // MAC-valid journal reopens the healthy path.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let l = ledger.clone();
        g.dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
            l.lock().unwrap().apply(permit)
        })
        .unwrap();
        let journal_path = g.journal_path();
        let good = fs::read(&journal_path).unwrap();
        fs::write(&journal_path, b"{corrupt").unwrap();
        for _ in 0..2 {
            let l = ledger.clone();
            let err = g
                .dispatch_guarded(1_000, "op-2", TIMEOUT, move |permit| {
                    l.lock().unwrap().apply(permit)
                })
                .unwrap_err();
            assert_eq!(err.code(), "INTENT_INVALID");
        }
        assert_eq!(applied_ids(&ledger).len(), 1);
        fs::write(&journal_path, good).unwrap();
        let l = ledger.clone();
        g.dispatch_guarded(1_000, "op-2", TIMEOUT, move |permit| {
            l.lock().unwrap().apply(permit)
        })
        .unwrap();
        assert_eq!(applied_ids(&ledger).len(), 2);
    }

    #[test]
    fn generation_handoff_new_generation_fence_alone_does_not_unlock() {
        // Dot 2026-12-20 04:30:49 fake test, exact: the
        // attempt applied in the old generation, the new
        // ledger is empty, a fresh new-generation fence is
        // recorded — new apply calls stay 0. The new fence
        // stops future applies in its own generation; it
        // cannot establish the old generation's outcome.
        // The original receipt (trusted handoff) resolves.
        let f = fixture();
        let g1 = guard_gen(&f, "fake-gen-1");
        g1.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let l = ledger.clone();
        let err = g1
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                let _ = l.lock().unwrap().apply(permit);
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        assert_eq!(applied_ids(&ledger).len(), 1);
        // Receiver generation changes: new empty ledger.
        let g2 = guard_gen(&f, "fake-gen-2");
        let err = g2
            .reconcile("op-1", fenced_evidence_gen(&g2, "op-1", "fake-gen-2"))
            .unwrap_err();
        assert_eq!(err.code, "GENERATION_HANDOFF_REQUIRED");
        let l = ledger.clone();
        let err = g2
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_UNKNOWN");
        assert_eq!(applied_ids(&ledger).len(), 1);
        // Trusted handoff: the original receipt resolves,
        // counts stay 1/1.
        g2.reconcile("op-1", receipt_evidence(&g2, "op-1")).unwrap();
        let l = ledger.clone();
        let err = g2
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_ALREADY_RESOLVED");
        assert_eq!(applied_ids(&ledger).len(), 1);
    }

    #[test]
    fn generation_handoff_both_halves_unlock_exactly_one_retry() {
        // Both handoff halves, either order: the dispatch
        // generation's authoritative NotApplied plus a fence
        // in the current generation. One half alone refuses
        // GENERATION_HANDOFF_REQUIRED and the operation
        // stays UNKNOWN; both together fence it and attempt
        // 2 applies exactly once.
        let f = fixture();
        let g1 = guard_gen(&f, "fake-gen-1");
        g1.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        // op-1: current-generation fence first.
        let err = g1
            .dispatch_guarded(1_000, "op-1", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        let g2 = guard_gen(&f, "fake-gen-2");
        assert_eq!(
            g2.reconcile("op-1", fenced_evidence_gen(&g2, "op-1", "fake-gen-2"))
                .unwrap_err()
                .code,
            "GENERATION_HANDOFF_REQUIRED"
        );
        g2.reconcile("op-1", fenced_evidence_gen(&g2, "op-1", "fake-gen-1"))
            .unwrap();
        let l = ledger.clone();
        let (permit, ()) = g2
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
        // op-2: dispatch-generation proof first.
        let err = g2
            .dispatch_guarded(1_000, "op-2", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        let g3 = guard_gen(&f, "fake-gen-3");
        assert_eq!(
            g3.reconcile("op-2", fenced_evidence_gen(&g3, "op-2", "fake-gen-2"))
                .unwrap_err()
                .code,
            "GENERATION_HANDOFF_REQUIRED"
        );
        g3.reconcile("op-2", fenced_evidence_gen(&g3, "op-2", "fake-gen-3"))
            .unwrap();
        let l = ledger.clone();
        let (permit, ()) = g3
            .dispatch_guarded(1_000, "op-2", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(applied_ids(&ledger).len(), 2);
    }

    #[test]
    fn fenced_record_generation_change_blocks_dispatch_until_current_fence() {
        // A record fenced in generation 1 does not unlock
        // attempt 2 after the receiver generation changes:
        // dispatch refuses GENERATION_HANDOFF_REQUIRED
        // before the authorize hook (fresh approval neither
        // consulted nor burned, zero receiver calls). A
        // fence request is admitted for the Fenced record
        // only because the handoff is pending — the
        // same-generation rule (no needless fence write)
        // still holds once the current fence is recorded.
        let f = fixture();
        let g1 = guard_gen(&f, "fake-gen-1");
        g1.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let err = g1
            .dispatch_guarded(1_000, "op-1", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        g1.reconcile("op-1", fenced_evidence_gen(&g1, "op-1", "fake-gen-1"))
            .unwrap();
        let g2 = guard_gen(&f, "fake-gen-2");
        let authorize_calls = std::sync::Arc::new(std::sync::Mutex::new(0usize));
        let calls = authorize_calls.clone();
        let l = ledger.clone();
        let err = g2
            .dispatch_guarded_authorized(
                1_000,
                "op-1",
                Some("appr-2"),
                TIMEOUT,
                move |_permit| {
                    *calls.lock().unwrap() += 1;
                    Ok(())
                },
                move |permit| l.lock().unwrap().apply(permit),
            )
            .unwrap_err();
        assert_eq!(err.code(), "GENERATION_HANDOFF_REQUIRED");
        assert_eq!(*authorize_calls.lock().unwrap(), 0);
        assert!(applied_ids(&ledger).is_empty());
        assert!(!g2.journal_has_approval("appr-2").unwrap());
        // Handoff pending: a fence request is admitted and
        // records the current-generation fence.
        let fence_calls = std::sync::Arc::new(std::sync::Mutex::new(0usize));
        let calls = fence_calls.clone();
        g2.request_fence("op-1", TIMEOUT, move |dedup_id, fingerprint, attempt| {
            *calls.lock().unwrap() += 1;
            ReconcileResolution::NotAppliedFenced {
                dedup_id: dedup_id.to_string(),
                fingerprint: fingerprint.to_string(),
                fenced_attempt: attempt,
                generation: "fake-gen-2".to_string(),
                authority: "fake-authority".to_string(),
            }
        })
        .unwrap();
        assert_eq!(*fence_calls.lock().unwrap(), 1);
        // Handoff complete: the same fresh approval now
        // dispatches attempt 2 exactly once.
        let l = ledger.clone();
        let (permit, ()) = g2
            .dispatch_guarded_authorized(
                1_000,
                "op-1",
                Some("appr-2"),
                TIMEOUT,
                |_permit| Ok(()),
                move |permit| l.lock().unwrap().apply(permit),
            )
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn snapshot_new_generation_empty_read_does_not_complete_handoff() {
        // Dot 2026-12-20 05:22:19 correction, exact: a
        // linearizable snapshot is consistent only for its
        // own ledger. The attempt applied in generation 1;
        // generation 2's consistent empty read (NotApplied
        // + fence) says nothing about generation 1's
        // outcome, so it must not complete the handoff or
        // unlock attempt 2. Without the dispatch
        // generation's authoritative outcome carried in the
        // snapshot, adjudication refuses and the conflict
        // stands with zero new receiver calls.
        let f = fixture();
        let g1 = guard_gen(&f, "fake-gen-1");
        g1.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let l = ledger.clone();
        let err = g1
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                let _ = l.lock().unwrap().apply(permit);
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        assert_eq!(applied_ids(&ledger).len(), 1);
        g1.reconcile("op-1", fenced_evidence_gen(&g1, "op-1", "fake-gen-1"))
            .unwrap();
        // Generation changes; the original receipt now
        // contradicts the fence under generation 2's guard.
        let g2 = guard_gen(&f, "fake-gen-2");
        assert_eq!(
            g2.reconcile("op-1", receipt_evidence(&g2, "op-1"))
                .unwrap_err()
                .code,
            "EVIDENCE_CONFLICT"
        );
        g2.note_conflict_ledger_position("op-1", "fake-gen-2", 10)
            .unwrap();
        // Generation 2's ledger is empty and fenced: a
        // consistent snapshot of generation 2 alone.
        let mut snapshot = snapshot_evidence(&g2, "op-1", LedgerOutcome::NotApplied);
        snapshot.generation = "fake-gen-2".to_string();
        let err = g2
            .adjudicate_evidence_conflict_snapshot("op-1", snapshot)
            .unwrap_err();
        assert_eq!(err.code, "GENERATION_HANDOFF_REQUIRED");
        // Conflict stands; attempt 2 never dispatches.
        let l = ledger.clone();
        let err = g2
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "EVIDENCE_CONFLICT");
        assert_eq!(applied_ids(&ledger).len(), 1);
    }

    #[test]
    fn pending_fence_half_without_outcome_half_never_unlocks() {
        // Dot 2026-12-20 05:22:19: a pending fence half may
        // be journalled only bound to the exact operation,
        // fingerprint, attempt, and both generations, and
        // alone it never unlocks a retry. A Fenced record
        // whose dispatch-generation outcome half was never
        // recorded must not manufacture that half from its
        // status when a current-generation fence arrives:
        // the missing half refuses and zero applies run.
        let f = fixture();
        let g1 = guard_gen(&f, "fake-gen-1");
        g1.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let err = g1
            .dispatch_guarded(1_000, "op-1", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        // Journal a Fenced record with no outcome half
        // recorded (the state a status shortcut would
        // wrongly treat as outcome-established).
        let mut records = g1.read_journal().unwrap();
        records[0].status = IntentStatus::Fenced;
        records[0].fence_generation = Some("fake-gen-1".to_string());
        records[0].handoff_not_applied = false;
        records[0].current_generation_fenced = false;
        g1.write_journal(&records).unwrap();
        let g2 = guard_gen(&f, "fake-gen-2");
        let err = g2
            .reconcile("op-1", fenced_evidence_gen(&g2, "op-1", "fake-gen-2"))
            .unwrap_err();
        assert_eq!(err.code, "GENERATION_HANDOFF_REQUIRED");
        let l = ledger.clone();
        let err = g2
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "GENERATION_HANDOFF_REQUIRED");
        assert!(applied_ids(&ledger).is_empty());
        // Positive control: the dispatch generation's
        // authoritative NotApplied completes the handoff
        // and attempt 2 applies exactly once.
        g2.reconcile("op-1", fenced_evidence_gen(&g2, "op-1", "fake-gen-1"))
            .unwrap();
        let l = ledger.clone();
        let (permit, ()) = g2
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn snapshot_carried_prior_outcome_completes_handoff() {
        // Positive control for Dot 2026-12-20 05:22:19: a
        // cross-generation snapshot carrying the dispatch
        // generation's authoritative outcome completes the
        // handoff. Carried Applied resolves with zero new
        // applies; carried fenced NotApplied plus current
        // containment fences and attempt 2 applies exactly
        // once.
        let f = fixture();
        let g1 = guard_gen(&f, "fake-gen-1");
        g1.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        // op-1: effect applied in gen 1, fence contradicts.
        let l = ledger.clone();
        let err = g1
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                let _ = l.lock().unwrap().apply(permit);
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        g1.reconcile("op-1", fenced_evidence_gen(&g1, "op-1", "fake-gen-1"))
            .unwrap();
        let g2 = guard_gen(&f, "fake-gen-2");
        assert_eq!(
            g2.reconcile("op-1", receipt_evidence(&g2, "op-1"))
                .unwrap_err()
                .code,
            "EVIDENCE_CONFLICT"
        );
        g2.note_conflict_ledger_position("op-1", "fake-gen-2", 10)
            .unwrap();
        let mut snapshot = snapshot_evidence(&g2, "op-1", LedgerOutcome::NotApplied);
        snapshot.generation = "fake-gen-2".to_string();
        snapshot.prior_outcome = Some(PriorGenerationOutcome {
            generation: "fake-gen-1".to_string(),
            authority: "fake-authority".to_string(),
            seq: 7,
            outcome: LedgerOutcome::Applied,
            fence_epoch: 0,
            receipt_id: Some(canonical_receipt_id(
                &snapshot.dedup_id,
                &snapshot.fingerprint,
                snapshot.attempt,
            )),
        });
        g2.adjudicate_evidence_conflict_snapshot("op-1", snapshot)
            .unwrap();
        let l = ledger.clone();
        let err = g2
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_ALREADY_RESOLVED");
        assert_eq!(applied_ids(&ledger).len(), 1);
        // op-2: never applied in gen 2; under gen 3 the
        // carried fenced NotApplied (gen 2) plus gen-3
        // containment unlocks attempt 2.
        let err = g2
            .dispatch_guarded(1_000, "op-2", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        g2.reconcile("op-2", fenced_evidence_gen(&g2, "op-2", "fake-gen-2"))
            .unwrap();
        let g3 = guard_gen(&f, "fake-gen-3");
        assert_eq!(
            g3.reconcile("op-2", receipt_evidence(&g3, "op-2"))
                .unwrap_err()
                .code,
            "EVIDENCE_CONFLICT"
        );
        g3.note_conflict_ledger_position("op-2", "fake-gen-3", 10)
            .unwrap();
        let mut snapshot = snapshot_evidence(&g3, "op-2", LedgerOutcome::NotApplied);
        snapshot.generation = "fake-gen-3".to_string();
        snapshot.prior_outcome = Some(PriorGenerationOutcome {
            generation: "fake-gen-2".to_string(),
            authority: "fake-authority".to_string(),
            seq: 9,
            outcome: LedgerOutcome::NotApplied,
            fence_epoch: 1,
            receipt_id: None,
        });
        g3.adjudicate_evidence_conflict_snapshot("op-2", snapshot)
            .unwrap();
        let l = ledger.clone();
        let (permit, ()) = g3
            .dispatch_guarded(1_000, "op-2", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(applied_ids(&ledger).len(), 2);
    }

    /// Drive one operation into a cross-generation
    /// EvidenceConflict: dispatched in fake-gen-2 (optionally
    /// with the dispatch baseline pinned while Unknown, and
    /// optionally with the effect actually applied), fenced
    /// in gen-2, contradicted by the receipt under gen-3,
    /// conflict position noted in gen-3. Returns the gen-3
    /// guard and the fake ledger.
    fn cross_generation_conflict(
        f: &Fixture,
        operation_id: &str,
        baseline: Option<u64>,
        conflict_seq: u64,
        applied: bool,
    ) -> (StateGuard, std::sync::Arc<std::sync::Mutex<FakeLedger>>) {
        let g2 = guard_gen(f, "fake-gen-2");
        g2.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let err = if applied {
            let l = ledger.clone();
            g2.dispatch_guarded(1_000, operation_id, TIMEOUT, move |permit| {
                let _ = l.lock().unwrap().apply(permit);
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err()
        } else {
            g2.dispatch_guarded(1_000, operation_id, TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err()
        };
        assert_eq!(err.code(), "EFFECT_FAILED");
        if let Some(baseline) = baseline {
            g2.pin_dispatch_ledger_baseline(operation_id, "fake-gen-2", baseline)
                .unwrap();
        }
        g2.reconcile(
            operation_id,
            fenced_evidence_gen(&g2, operation_id, "fake-gen-2"),
        )
        .unwrap();
        let g3 = guard_gen(f, "fake-gen-3");
        assert_eq!(
            g3.reconcile(operation_id, receipt_evidence(&g3, operation_id))
                .unwrap_err()
                .code,
            "EVIDENCE_CONFLICT"
        );
        g3.note_conflict_ledger_position(operation_id, "fake-gen-3", conflict_seq)
            .unwrap();
        (g3, ledger)
    }

    /// Gen-3 snapshot carrying a gen-2 prior outcome, for
    /// cross-generation adjudication pins.
    #[allow(clippy::too_many_arguments)]
    fn cross_generation_snapshot(
        g3: &StateGuard,
        operation_id: &str,
        snapshot_seq: u64,
        snapshot_fence: u64,
        prior_seq: u64,
        prior_authority: &str,
        prior_outcome: LedgerOutcome,
        prior_fence: u64,
    ) -> LedgerSnapshot {
        let mut snapshot = snapshot_evidence(g3, operation_id, LedgerOutcome::NotApplied);
        snapshot.generation = "fake-gen-3".to_string();
        snapshot.seq = snapshot_seq;
        snapshot.fence_epoch = snapshot_fence;
        let receipt_id = match prior_outcome {
            LedgerOutcome::Applied => Some(canonical_receipt_id(
                &snapshot.dedup_id,
                &snapshot.fingerprint,
                snapshot.attempt,
            )),
            LedgerOutcome::NotApplied => None,
        };
        snapshot.prior_outcome = Some(PriorGenerationOutcome {
            generation: "fake-gen-2".to_string(),
            authority: prior_authority.to_string(),
            seq: prior_seq,
            outcome: prior_outcome,
            fence_epoch: prior_fence,
            receipt_id,
        });
        snapshot
    }

    #[test]
    fn cross_generation_stale_prior_outcome_refused_zero_applies() {
        // Audited counterexample: dispatch in gen-2 with the
        // dispatch-time baseline pinned at seq 50, conflict
        // pinned in gen-3 at seq 10, snapshot from gen-3 at
        // seq 10 carrying a gen-2 prior outcome at seq 0 with
        // a huge fence epoch. The carried read predates the
        // dispatch baseline, so fence finality alone cannot
        // establish NotApplied: adjudication must refuse
        // PRIOR_OUTCOME_STALE, the conflict stands, and a
        // subsequent dispatch applies 0. (RED on the
        // pre-guard code: adjudication returned Ok and
        // attempt 2 unlocked on the stale prior read.)
        let f = fixture();
        let g2 = guard_gen(&f, "fake-gen-2");
        g2.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let err = g2
            .dispatch_guarded(1_000, "op-1", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        g2.pin_dispatch_ledger_baseline("op-1", "fake-gen-2", 50)
            .unwrap();
        g2.reconcile("op-1", fenced_evidence_gen(&g2, "op-1", "fake-gen-2"))
            .unwrap();
        let g3 = guard_gen(&f, "fake-gen-3");
        assert_eq!(
            g3.reconcile("op-1", receipt_evidence(&g3, "op-1"))
                .unwrap_err()
                .code,
            "EVIDENCE_CONFLICT"
        );
        g3.note_conflict_ledger_position("op-1", "fake-gen-3", 10)
            .unwrap();
        let mut snapshot = snapshot_evidence(&g3, "op-1", LedgerOutcome::NotApplied);
        snapshot.generation = "fake-gen-3".to_string();
        snapshot.seq = 10;
        snapshot.fence_epoch = 99;
        snapshot.prior_outcome = Some(PriorGenerationOutcome {
            generation: "fake-gen-2".to_string(),
            authority: "fake-authority".to_string(),
            seq: 0,
            outcome: LedgerOutcome::NotApplied,
            fence_epoch: 99,
            receipt_id: None,
        });
        let err = g3
            .adjudicate_evidence_conflict_snapshot("op-1", snapshot)
            .unwrap_err();
        assert_eq!(err.code, "PRIOR_OUTCOME_STALE");
        let l = ledger.clone();
        let err = g3
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "EVIDENCE_CONFLICT");
        assert!(applied_ids(&ledger).is_empty());
    }

    #[test]
    fn cross_generation_prior_authority_mismatch_refused_then_correct_unlocks() {
        // The carried outcome must be the dispatch
        // authority's own verdict: a fresh, fenced prior
        // outcome from another authority establishes
        // nothing. The matching authority then unlocks
        // attempt 2 exactly once.
        let f = fixture();
        let (g3, ledger) = cross_generation_conflict(&f, "op-1", Some(5), 10, false);
        let err = g3
            .adjudicate_evidence_conflict_snapshot(
                "op-1",
                cross_generation_snapshot(
                    &g3,
                    "op-1",
                    10,
                    99,
                    9,
                    "other-authority",
                    LedgerOutcome::NotApplied,
                    99,
                ),
            )
            .unwrap_err();
        assert_eq!(err.code, "PRIOR_AUTHORITY_MISMATCH");
        let l = ledger.clone();
        let err = g3
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "EVIDENCE_CONFLICT");
        assert!(applied_ids(&ledger).is_empty());
        g3.adjudicate_evidence_conflict_snapshot(
            "op-1",
            cross_generation_snapshot(
                &g3,
                "op-1",
                10,
                99,
                9,
                "fake-authority",
                LedgerOutcome::NotApplied,
                99,
            ),
        )
        .unwrap();
        let l = ledger.clone();
        let (permit, ()) = g3
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn cross_generation_prior_authority_unknown_legacy_refused() {
        // A record with a dispatch generation but no
        // dispatch authority binding (written before the
        // binding existed) fails closed: the carried
        // outcome cannot be attributed to the dispatch
        // authority, so the conflict stands with 0 applies.
        let f = fixture();
        let (g3, ledger) = cross_generation_conflict(&f, "op-1", Some(5), 10, false);
        let mut records = g3.read_journal().unwrap();
        assert_eq!(
            records[0].dispatch_generation.as_deref(),
            Some("fake-gen-2")
        );
        records[0].dispatch_authority = None;
        g3.write_journal(&records).unwrap();
        let err = g3
            .adjudicate_evidence_conflict_snapshot(
                "op-1",
                cross_generation_snapshot(
                    &g3,
                    "op-1",
                    10,
                    99,
                    9,
                    "fake-authority",
                    LedgerOutcome::NotApplied,
                    99,
                ),
            )
            .unwrap_err();
        assert_eq!(err.code, "PRIOR_AUTHORITY_UNKNOWN");
        let l = ledger.clone();
        let err = g3
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "EVIDENCE_CONFLICT");
        assert!(applied_ids(&ledger).is_empty());
    }

    #[test]
    fn dispatch_baseline_pin_rules_set_once_pre_conflict() {
        // The baseline is dispatch-time evidence: pinning
        // needs the exact dispatch generation, happens
        // once, and only before any conflict — a
        // post-contradiction read must not establish the
        // baseline it is judged against.
        let f = fixture();
        let g2 = guard_gen(&f, "fake-gen-2");
        g2.commit(b"v1", FAR_FUTURE).unwrap();
        let err = g2
            .dispatch_guarded(1_000, "op-1", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        assert_eq!(
            g2.pin_dispatch_ledger_baseline("op-404", "fake-gen-2", 50)
                .unwrap_err()
                .code,
            "OPERATION_NOT_FOUND"
        );
        assert_eq!(
            g2.pin_dispatch_ledger_baseline("op-1", "fake-gen-3", 50)
                .unwrap_err()
                .code,
            "LEDGER_GENERATION_MISMATCH"
        );
        g2.pin_dispatch_ledger_baseline("op-1", "fake-gen-2", 50)
            .unwrap();
        // Set-once: a second pin is refused and the pinned
        // baseline is never lowered.
        assert_eq!(
            g2.pin_dispatch_ledger_baseline("op-1", "fake-gen-2", 5)
                .unwrap_err()
                .code,
            "DISPATCH_BASELINE_ALREADY_PINNED"
        );
        assert_eq!(
            g2.read_journal().unwrap()[0].dispatch_baseline_seq,
            Some(50)
        );
        // Fenced is past the pin window.
        g2.reconcile("op-1", fenced_evidence_gen(&g2, "op-1", "fake-gen-2"))
            .unwrap();
        assert_eq!(
            g2.pin_dispatch_ledger_baseline("op-1", "fake-gen-2", 60)
                .unwrap_err()
                .code,
            "DISPATCH_BASELINE_PIN_TOO_LATE"
        );
        // After the conflict, pinning is refused outright.
        let g3 = guard_gen(&f, "fake-gen-3");
        assert_eq!(
            g3.reconcile("op-1", receipt_evidence(&g3, "op-1"))
                .unwrap_err()
                .code,
            "EVIDENCE_CONFLICT"
        );
        assert_eq!(
            g3.pin_dispatch_ledger_baseline("op-1", "fake-gen-2", 60)
                .unwrap_err()
                .code,
            "DISPATCH_BASELINE_PIN_TOO_LATE"
        );
        // Resolved is past the window; a crash-pending
        // (Pending) intent is inside it.
        let f2 = fixture();
        let g = guard_gen(&f2, "fake-gen-2");
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let l = ledger.clone();
        g.dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
            l.lock().unwrap().apply(permit)
        })
        .unwrap();
        assert_eq!(
            g.pin_dispatch_ledger_baseline("op-1", "fake-gen-2", 7)
                .unwrap_err()
                .code,
            "DISPATCH_BASELINE_PIN_TOO_LATE"
        );
        let err = g
            .dispatch_guarded(1_000, "op-2", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        let mut records = g.read_journal().unwrap();
        records
            .iter_mut()
            .find(|r| r.operation_id == "op-2")
            .unwrap()
            .status = IntentStatus::Pending;
        g.write_journal(&records).unwrap();
        g.pin_dispatch_ledger_baseline("op-2", "fake-gen-2", 7)
            .unwrap();
    }

    #[test]
    fn cross_generation_seq_trap_pair_baseline_decisive() {
        // Trap pair falsifying any cross-generation seq
        // compare: prior.seq numerically above the gen-3
        // conflict seq but below the gen-2 baseline must
        // refuse; prior.seq numerically below the gen-3
        // conflict seq but at/above the gen-2 baseline
        // must accept. Only the same-generation baseline
        // compare decides.
        let fa = fixture();
        let (g3, ledger) = cross_generation_conflict(&fa, "op-1", Some(50), 10, false);
        let err = g3
            .adjudicate_evidence_conflict_snapshot(
                "op-1",
                cross_generation_snapshot(
                    &g3,
                    "op-1",
                    10,
                    99,
                    20,
                    "fake-authority",
                    LedgerOutcome::NotApplied,
                    99,
                ),
            )
            .unwrap_err();
        assert_eq!(err.code, "PRIOR_OUTCOME_STALE");
        let l = ledger.clone();
        let err = g3
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "EVIDENCE_CONFLICT");
        assert!(applied_ids(&ledger).is_empty());
        let fb = fixture();
        let (g3, ledger) = cross_generation_conflict(&fb, "op-1", Some(5), 100, false);
        g3.adjudicate_evidence_conflict_snapshot(
            "op-1",
            cross_generation_snapshot(
                &g3,
                "op-1",
                100,
                99,
                7,
                "fake-authority",
                LedgerOutcome::NotApplied,
                99,
            ),
        )
        .unwrap();
        let l = ledger.clone();
        let (permit, ()) = g3
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn cross_generation_handoff_cutoff_without_baseline() {
        // No baseline pinned: freshness rests on the
        // handoff's authoritative cutoff — matching
        // dispatch authority plus fence finality — and
        // prior.seq stands as that authority's attested
        // cutoff, not a threshold. Authority mismatch
        // still refuses with 0 applies.
        let f = fixture();
        let (g3, ledger) = cross_generation_conflict(&f, "op-1", None, 10, false);
        let err = g3
            .adjudicate_evidence_conflict_snapshot(
                "op-1",
                cross_generation_snapshot(
                    &g3,
                    "op-1",
                    10,
                    99,
                    3,
                    "other-authority",
                    LedgerOutcome::NotApplied,
                    99,
                ),
            )
            .unwrap_err();
        assert_eq!(err.code, "PRIOR_AUTHORITY_MISMATCH");
        let l = ledger.clone();
        let err = g3
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "EVIDENCE_CONFLICT");
        assert!(applied_ids(&ledger).is_empty());
        g3.adjudicate_evidence_conflict_snapshot(
            "op-1",
            cross_generation_snapshot(
                &g3,
                "op-1",
                10,
                99,
                3,
                "fake-authority",
                LedgerOutcome::NotApplied,
                99,
            ),
        )
        .unwrap();
        let l = ledger.clone();
        let (permit, ()) = g3
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn cross_generation_positive_control_fresh_prior_exactly_one() {
        // Both halves plus a fresh prior at the exact
        // boundaries (prior.seq == baseline, fence epochs
        // == attempt): attempt 2 applies exactly once.
        let f = fixture();
        let (g3, ledger) = cross_generation_conflict(&f, "op-1", Some(5), 10, false);
        g3.adjudicate_evidence_conflict_snapshot(
            "op-1",
            cross_generation_snapshot(
                &g3,
                "op-1",
                10,
                1,
                5,
                "fake-authority",
                LedgerOutcome::NotApplied,
                1,
            ),
        )
        .unwrap();
        let l = ledger.clone();
        let (permit, ()) = g3
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn cross_generation_fresh_prior_weak_fence_refused() {
        // Seq freshness never substitutes for fence
        // finality: a fresh prior outcome whose fence
        // epoch does not cover the attempt refuses, even
        // with containment in the current generation.
        let f = fixture();
        let (g3, ledger) = cross_generation_conflict(&f, "op-1", Some(5), 10, false);
        let err = g3
            .adjudicate_evidence_conflict_snapshot(
                "op-1",
                cross_generation_snapshot(
                    &g3,
                    "op-1",
                    10,
                    99,
                    9,
                    "fake-authority",
                    LedgerOutcome::NotApplied,
                    0,
                ),
            )
            .unwrap_err();
        assert_eq!(err.code, "FENCE_EPOCH_INSUFFICIENT");
        let l = ledger.clone();
        let err = g3
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "EVIDENCE_CONFLICT");
        assert!(applied_ids(&ledger).is_empty());
    }

    #[test]
    fn cross_generation_carried_applied_authority_gate_counts_1_1() {
        // Carried Applied resolves only under the dispatch
        // authority: wrong authority leaves the conflict
        // standing (counts stay 1/1, no retry), matching
        // authority resolves with counts still 1/1.
        let f = fixture();
        let (g3, ledger) = cross_generation_conflict(&f, "op-1", Some(5), 10, true);
        assert_eq!(applied_ids(&ledger).len(), 1);
        let err = g3
            .adjudicate_evidence_conflict_snapshot(
                "op-1",
                cross_generation_snapshot(
                    &g3,
                    "op-1",
                    10,
                    99,
                    9,
                    "other-authority",
                    LedgerOutcome::Applied,
                    0,
                ),
            )
            .unwrap_err();
        assert_eq!(err.code, "PRIOR_AUTHORITY_MISMATCH");
        let l = ledger.clone();
        let err = g3
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "EVIDENCE_CONFLICT");
        assert_eq!(applied_ids(&ledger).len(), 1);
        g3.adjudicate_evidence_conflict_snapshot(
            "op-1",
            cross_generation_snapshot(
                &g3,
                "op-1",
                10,
                99,
                9,
                "fake-authority",
                LedgerOutcome::Applied,
                0,
            ),
        )
        .unwrap();
        let l = ledger.clone();
        let err = g3
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_ALREADY_RESOLVED");
        assert_eq!(applied_ids(&ledger).len(), 1);
    }

    #[test]
    fn same_generation_prior_authority_mismatch_refused() {
        // A same-generation snapshot carrying a prior
        // outcome still validates that outcome's authority
        // against the dispatch binding; other same-gen
        // semantics are unchanged.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        conflict_op1(&g);
        let mut snapshot = snapshot_evidence(&g, "op-1", LedgerOutcome::NotApplied);
        snapshot.prior_outcome = Some(PriorGenerationOutcome {
            generation: "fake-gen-1".to_string(),
            authority: "other-authority".to_string(),
            seq: 11,
            outcome: LedgerOutcome::NotApplied,
            fence_epoch: 1,
            receipt_id: None,
        });
        let err = g
            .adjudicate_evidence_conflict_snapshot("op-1", snapshot)
            .unwrap_err();
        assert_eq!(err.code, "PRIOR_AUTHORITY_MISMATCH");
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "EVIDENCE_CONFLICT");
        assert!(applied_ids(&ledger).is_empty());
        let mut snapshot = snapshot_evidence(&g, "op-1", LedgerOutcome::NotApplied);
        snapshot.prior_outcome = Some(PriorGenerationOutcome {
            generation: "fake-gen-1".to_string(),
            authority: "fake-authority".to_string(),
            seq: 11,
            outcome: LedgerOutcome::NotApplied,
            fence_epoch: 1,
            receipt_id: None,
        });
        g.adjudicate_evidence_conflict_snapshot("op-1", snapshot)
            .unwrap();
        let l = ledger.clone();
        let (permit, ()) = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn cross_generation_conflict_same_as_dispatch_threshold_max() {
        // Conflict pinned in the dispatch generation
        // itself (gen-2, seq 10) with baseline 50: the
        // freshness threshold is max(50, 10). A prior at
        // seq 20 reaches the conflict seq but not the
        // baseline and refuses; seq 60 clears both.
        let f = fixture();
        let g2 = guard_gen(&f, "fake-gen-2");
        g2.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let err = g2
            .dispatch_guarded(1_000, "op-1", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        g2.pin_dispatch_ledger_baseline("op-1", "fake-gen-2", 50)
            .unwrap();
        g2.reconcile("op-1", fenced_evidence_gen(&g2, "op-1", "fake-gen-2"))
            .unwrap();
        assert_eq!(
            g2.reconcile("op-1", receipt_evidence(&g2, "op-1"))
                .unwrap_err()
                .code,
            "EVIDENCE_CONFLICT"
        );
        g2.note_conflict_ledger_position("op-1", "fake-gen-2", 10)
            .unwrap();
        let g3 = guard_gen(&f, "fake-gen-3");
        let err = g3
            .adjudicate_evidence_conflict_snapshot(
                "op-1",
                cross_generation_snapshot(
                    &g3,
                    "op-1",
                    10,
                    99,
                    20,
                    "fake-authority",
                    LedgerOutcome::NotApplied,
                    99,
                ),
            )
            .unwrap_err();
        assert_eq!(err.code, "PRIOR_OUTCOME_STALE");
        let l = ledger.clone();
        let err = g3
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "EVIDENCE_CONFLICT");
        assert!(applied_ids(&ledger).is_empty());
        g3.adjudicate_evidence_conflict_snapshot(
            "op-1",
            cross_generation_snapshot(
                &g3,
                "op-1",
                10,
                99,
                60,
                "fake-authority",
                LedgerOutcome::NotApplied,
                99,
            ),
        )
        .unwrap();
        let l = ledger.clone();
        let (permit, ()) = g3
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn anchor_stale_journal_restore_zero_calls_zero_revived() {
        // Dot 2026-12-20 05:22:19 freshness pin: restore
        // an old valid journal while the trusted anchor
        // stays ahead — zero receiver calls and zero
        // revived approvals. The spent approval from the
        // newer journal must not dispatch again, and a
        // fresh approval is refused closed too.
        let f = fixture();
        let g = guard_anchored(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let l = ledger.clone();
        g.dispatch_guarded_authorized(
            1_000,
            "op-1",
            Some("appr-1"),
            TIMEOUT,
            |_permit| Ok(()),
            move |permit| l.lock().unwrap().apply(permit),
        )
        .unwrap();
        let journal_path = g.journal_path();
        let stale_journal = fs::read(&journal_path).unwrap();
        let l = ledger.clone();
        g.dispatch_guarded_authorized(
            1_000,
            "op-2",
            Some("appr-2"),
            TIMEOUT,
            |_permit| Ok(()),
            move |permit| l.lock().unwrap().apply(permit),
        )
        .unwrap();
        assert_eq!(applied_ids(&ledger).len(), 2);
        let current_journal = fs::read(&journal_path).unwrap();
        // Restore the old valid journal; anchor stays ahead.
        fs::write(&journal_path, &stale_journal).unwrap();
        for (op, appr) in [("op-2", "appr-2"), ("op-3", "appr-3")] {
            let l = ledger.clone();
            let err = g
                .dispatch_guarded_authorized(
                    1_000,
                    op,
                    Some(appr),
                    TIMEOUT,
                    |_permit| Ok(()),
                    move |permit| l.lock().unwrap().apply(permit),
                )
                .unwrap_err();
            assert_eq!(err.code(), "JOURNAL_STALE_ANCHOR_AHEAD");
        }
        assert_eq!(applied_ids(&ledger).len(), 2);
        // Positive control: the witnessed journal restores
        // the healthy path, spent approvals stay spent.
        fs::write(&journal_path, &current_journal).unwrap();
        let l = ledger.clone();
        let err = g
            .dispatch_guarded_authorized(
                1_000,
                "op-3",
                Some("appr-2"),
                TIMEOUT,
                |_permit| Ok(()),
                move |permit| l.lock().unwrap().apply(permit),
            )
            .unwrap_err();
        assert_eq!(err.code(), "APPROVAL_CONSUMED");
        let l = ledger.clone();
        g.dispatch_guarded_authorized(
            1_000,
            "op-3",
            Some("appr-3"),
            TIMEOUT,
            |_permit| Ok(()),
            move |permit| l.lock().unwrap().apply(permit),
        )
        .unwrap();
        assert_eq!(applied_ids(&ledger).len(), 3);
    }

    #[test]
    fn anchor_missing_or_unreachable_closed() {
        // Anchor missing or unreachable: closed, zero
        // receiver calls (Dot 2026-12-20 05:22:19).
        let f = fixture();
        let g = guard_anchored(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let l = ledger.clone();
        g.dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
            l.lock().unwrap().apply(permit)
        })
        .unwrap();
        let anchor_bytes = fs::read(&f.anchor_path).unwrap();
        fs::remove_file(&f.anchor_path).unwrap();
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-2", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "JOURNAL_ANCHOR_UNAVAILABLE");
        assert_eq!(applied_ids(&ledger).len(), 1);
        // Unreachable: a directory where the anchor file
        // belongs reads as unavailable, still closed.
        fs::create_dir(&f.anchor_path).unwrap();
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-2", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "JOURNAL_ANCHOR_UNAVAILABLE");
        assert_eq!(applied_ids(&ledger).len(), 1);
        fs::remove_dir(&f.anchor_path).unwrap();
        fs::write(&f.anchor_path, &anchor_bytes).unwrap();
        let l = ledger.clone();
        g.dispatch_guarded(1_000, "op-2", TIMEOUT, move |permit| {
            l.lock().unwrap().apply(permit)
        })
        .unwrap();
        assert_eq!(applied_ids(&ledger).len(), 2);
    }

    #[test]
    fn anchor_crash_between_journal_and_anchor_recovers_no_resend() {
        // Positive control (Dot 2026-12-20 05:22:19):
        // restart between journal commit and anchor
        // update. The journal is one chained commit
        // ahead; recovery heals the anchor forward,
        // classifies the intent UNKNOWN, auto-resends
        // nothing, and trusted receipt evidence resolves
        // with counts unchanged.
        let f = fixture();
        let g = guard_anchored(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let l = ledger.clone();
        g.dispatch_guarded(1_000, "op-0", TIMEOUT, move |permit| {
            l.lock().unwrap().apply(permit)
        })
        .unwrap();
        assert_eq!(applied_ids(&ledger).len(), 1);
        // Journal commit lands, anchor update does not.
        let l = ledger.clone();
        set_journal_fault(Some(JournalFault::AfterRename));
        let err = g
            .dispatch_guarded_authorized(
                1_000,
                "op-1",
                Some("appr-1"),
                TIMEOUT,
                |_permit| Ok(()),
                move |permit| l.lock().unwrap().apply(permit),
            )
            .unwrap_err();
        assert_eq!(err.code(), "STATE_WRITE_FAILED");
        assert_eq!(applied_ids(&ledger).len(), 1);
        // Restart: fresh guard heals the anchor, sees the
        // Pending intent as UNKNOWN, resends nothing.
        let g2 = guard_anchored(&f);
        let l = ledger.clone();
        let err = g2
            .dispatch_guarded_authorized(
                1_000,
                "op-1",
                Some("appr-2"),
                TIMEOUT,
                |_permit| Ok(()),
                move |permit| l.lock().unwrap().apply(permit),
            )
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_UNKNOWN");
        assert_eq!(applied_ids(&ledger).len(), 1);
        assert!(g2.journal_has_approval("appr-1").unwrap());
        // Trusted evidence recovers: fence proof fences
        // attempt 1, fresh approval runs attempt 2 once.
        g2.reconcile("op-1", fenced_evidence(&g2, "op-1")).unwrap();
        let l = ledger.clone();
        let (permit, ()) = g2
            .dispatch_guarded_authorized(
                1_000,
                "op-1",
                Some("appr-2"),
                TIMEOUT,
                |_permit| Ok(()),
                move |permit| l.lock().unwrap().apply(permit),
            )
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(applied_ids(&ledger).len(), 2);
    }

    #[test]
    fn anchor_journal_ahead_by_two_or_chain_broken_closed() {
        // A journal more than one commit ahead of the
        // anchor, or one whose chain link does not match
        // the witnessed digest, is not a crash window:
        // closed with zero receiver calls.
        let f = fixture();
        let g = guard_anchored(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let l = ledger.clone();
        g.dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
            l.lock().unwrap().apply(permit)
        })
        .unwrap();
        let old_anchor = fs::read(&f.anchor_path).unwrap();
        let l = ledger.clone();
        g.dispatch_guarded(1_000, "op-2", TIMEOUT, move |permit| {
            l.lock().unwrap().apply(permit)
        })
        .unwrap();
        assert_eq!(applied_ids(&ledger).len(), 2);
        // Roll the anchor back two journal commits
        // (Pending + Resolved writes): ahead-by-two.
        fs::write(&f.anchor_path, &old_anchor).unwrap();
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-3", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "JOURNAL_ANCHOR_MISMATCH");
        assert_eq!(applied_ids(&ledger).len(), 2);
        // Chain-broken: anchor one version behind but
        // witnessing a different digest than the
        // journal's prev link — not a crash window.
        let current_anchor = {
            // Rebuild a witnessed anchor at the journal's
            // prev position with a wrong digest, MAC'd
            // with the guard key as a trusted store that
            // witnessed a different commit would hold.
            let text = fs::read_to_string(g.journal_path()).unwrap();
            let journal: IntentJournal = serde_json::from_str(&text).unwrap();
            let wrong_digest = StateGuard::journal_digest(0, "", b"[]");
            assert_ne!(wrong_digest, journal.prev_digest);
            JournalAnchor {
                state_id: g.state_id.clone(),
                version: journal.version - 1,
                digest: wrong_digest.clone(),
                mac_hex: hex_encode(&g.mac(
                    "anchor",
                    journal.version - 1,
                    0,
                    wrong_digest.as_bytes(),
                )),
            }
        };
        fs::write(
            &f.anchor_path,
            serde_json::to_string(&current_anchor).unwrap(),
        )
        .unwrap();
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-3", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "JOURNAL_ANCHOR_MISMATCH");
        assert_eq!(applied_ids(&ledger).len(), 2);
    }
    fn fenced_evidence_authority(
        g: &StateGuard,
        operation_id: &str,
        generation: &str,
        authority: &str,
    ) -> ReconcileResolution {
        let records = g.read_journal().unwrap();
        let record = records
            .iter()
            .find(|r| r.operation_id == operation_id)
            .unwrap();
        ReconcileResolution::NotAppliedFenced {
            dedup_id: format!("{}:{}", g.state_id, operation_id),
            fingerprint: record.fingerprint.clone(),
            fenced_attempt: record.attempt,
            generation: generation.to_string(),
            authority: authority.to_string(),
        }
    }

    #[test]
    fn fence_proof_wrong_authority_right_generation_zero_then_verified_one() {
        // Dot 2026-12-20 06:47:04: NotAppliedFenced is
        // authority-bound. Right generation + wrong authority
        // establishes nothing: refuse, record stays UNKNOWN,
        // zero applies. The dispatch authority's own proof
        // then unlocks attempt 2 exactly once.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        let err = g
            .reconcile(
                "op-1",
                fenced_evidence_authority(&g, "op-1", "fake-gen-1", "other-authority"),
            )
            .unwrap_err();
        assert_eq!(err.code, "FENCE_AUTHORITY_MISMATCH");
        let l = ledger.clone();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_UNKNOWN");
        assert!(applied_ids(&ledger).is_empty());
        g.reconcile(
            "op-1",
            fenced_evidence_authority(&g, "op-1", "fake-gen-1", "fake-authority"),
        )
        .unwrap();
        let l = ledger.clone();
        let (permit, ()) = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn fence_proof_dispatch_authority_unknown_legacy_refused() {
        // Dispatch generation present but no dispatch
        // authority binding (pre-binding record): the outcome
        // half cannot be attributed, fail closed.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let err = g
            .dispatch_guarded(1_000, "op-1", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        let mut records = g.read_journal().unwrap();
        records[0].dispatch_authority = None;
        g.write_journal(&records).unwrap();
        let err = g
            .reconcile(
                "op-1",
                fenced_evidence_authority(&g, "op-1", "fake-gen-1", "fake-authority"),
            )
            .unwrap_err();
        assert_eq!(err.code, "FENCE_AUTHORITY_UNKNOWN");
        assert!(applied_ids(&ledger).is_empty());
    }

    #[test]
    fn fence_containment_wrong_authority_zero_then_configured_one() {
        // Containment half (Dot 2026-12-20 06:47:04): the
        // current generation's fence must come from that
        // generation's configured fence authority, not the
        // old dispatch authority. Wrong authority records
        // nothing and unlocks zero; the configured
        // authority completes the handoff, attempt 2 once.
        let f = fixture();
        let g2 = guard_gen(&f, "fake-gen-2");
        g2.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let err = g2
            .dispatch_guarded(1_000, "op-1", TIMEOUT, |_permit| {
                Err::<(), &'static str>("lost response")
            })
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        let g3 = StateGuard::new(
            KEY.to_vec(),
            "ledger",
            f.state_path.clone(),
            f.counter_path.clone(),
        )
        .unwrap()
        .with_trust_domain(
            "receiver:ledger|ledger:main|fence:main",
            "gen3-authority",
            "fake-gen-3",
        )
        .unwrap();
        // Outcome half: dispatch generation + dispatch authority.
        let err = g3
            .reconcile(
                "op-1",
                fenced_evidence_authority(&g3, "op-1", "fake-gen-2", "fake-authority"),
            )
            .unwrap_err();
        assert_eq!(err.code, "GENERATION_HANDOFF_REQUIRED");
        // Containment half with the old authority: refuse.
        let err = g3
            .reconcile(
                "op-1",
                fenced_evidence_authority(&g3, "op-1", "fake-gen-3", "fake-authority"),
            )
            .unwrap_err();
        assert_eq!(err.code, "FENCE_AUTHORITY_MISMATCH");
        let l = ledger.clone();
        let err = g3
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap_err();
        assert_eq!(err.code(), "OPERATION_UNKNOWN");
        assert!(applied_ids(&ledger).is_empty());
        // Configured fence authority completes it.
        g3.reconcile(
            "op-1",
            fenced_evidence_authority(&g3, "op-1", "fake-gen-3", "gen3-authority"),
        )
        .unwrap();
        let l = ledger.clone();
        let (permit, ()) = g3
            .dispatch_guarded(1_000, "op-1", TIMEOUT, move |permit| {
                l.lock().unwrap().apply(permit)
            })
            .unwrap();
        assert_eq!(permit.attempt, 2);
        assert_eq!(applied_ids(&ledger), vec!["ledger:op-1".to_string()]);
    }

    #[test]
    fn dispatch_baseline_bound_in_pending_journal_before_effect() {
        // Dot 2026-12-20 06:47:04: baseline binds in the
        // journal before dispatch; a later seq is not the
        // dispatch baseline. Wrong-generation baseline
        // refuses before authorize/effect with no record;
        // the right baseline is in the Pending commit, and
        // a later pin cannot replace it.
        let f = fixture();
        let g = guard(&f);
        g.commit(b"v1", FAR_FUTURE).unwrap();
        let ledger = fake();
        let l = ledger.clone();
        let err = g
            .dispatch_guarded_authorized_with_baseline(
                1_000,
                "op-1",
                Some("appr-1"),
                TIMEOUT,
                Some(("fake-gen-9", 50)),
                |_permit| Ok(()),
                move |permit| l.lock().unwrap().apply(permit),
            )
            .unwrap_err();
        assert_eq!(err.code(), "LEDGER_GENERATION_MISMATCH");
        assert!(applied_ids(&ledger).is_empty());
        assert!(!g.journal_has_approval("appr-1").unwrap());
        let err = g
            .dispatch_guarded_authorized_with_baseline(
                1_000,
                "op-1",
                Some("appr-1"),
                TIMEOUT,
                Some(("fake-gen-1", 50)),
                |_permit| Ok(()),
                |_permit| Err::<(), &'static str>("lost response"),
            )
            .unwrap_err();
        assert_eq!(err.code(), "EFFECT_FAILED");
        let records = g.read_journal().unwrap();
        assert_eq!(records[0].dispatch_baseline_seq, Some(50));
        assert_eq!(
            records[0].dispatch_generation.as_deref(),
            Some("fake-gen-1")
        );
        // A seq observed after dispatch cannot become or
        // replace the baseline.
        assert_eq!(
            g.pin_dispatch_ledger_baseline("op-1", "fake-gen-1", 5)
                .unwrap_err()
                .code,
            "DISPATCH_BASELINE_ALREADY_PINNED"
        );
        assert_eq!(g.read_journal().unwrap()[0].dispatch_baseline_seq, Some(50));
    }
}
