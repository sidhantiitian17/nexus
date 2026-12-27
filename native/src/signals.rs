//! Structured research signals layered on the authenticated swarm ledger.
//!
//! Design choices after reviewing the IRYS blackboard (TypeScript `types.ts`,
//! `logic.ts`, `index.ts`) and Python coordinator (`src/loop/state.py`,
//! `resolution.py`, `control.py`, `triage.py`, MIT commit
//! `df4904836f9132288ecc110192798d59ab00f943`, no code copied):
//! - **Single source of truth**: signals are append-only `SIGNAL` and
//!   `SIGNAL_UPDATE` records in `ledger.jsonl` under the existing HMAC hash
//!   chain and exclusive `flock` — no parallel store, no parallel lock, and
//!   no parallel copy of fact state (only `factRefs: [seq, ...]`).
//! - **Strict pinned writer**: caller cannot choose `agent`; identity comes
//!   from `--research-agent <id>`.
//! - **No silent expiry & protected blockers**: reading, listing, digesting,
//!   or advancing time never expires a signal. `EXPIRED` requires an explicit
//!   authenticated append with a non-empty reason and is forbidden for
//!   `CRITICAL` signals, `MISSING_EVIDENCE`, `MISSING_CITATION`, and `HIGH`
//!   `CONTRADICTION` / `SOURCE_CONFLICT` signals (enforced on both write and
//!   history projection so older invalid expiry cannot clear a blocker).
//! - **Evidence-bound closure**: `RESOLVED` requires a non-empty rationale
//!   and the exact citation pair from a linked FACT or corroboration.
//!   Critical support must be independently confirmed and undisputed.
//!   Closing a signal never clears a dispute on a referenced FACT.
//! - **Bounded output**: `list` and `dispute_audit` enforce strict item and
//!   byte-budget caps with priority ordering (`OPEN` / `CRITICAL` first).

use crate::ledger::{self, citation_host, Ledger, Note, NoteKind, SignalData, MAX_TEXT_BYTES};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub const MAX_FACT_REFS: usize = 8;
pub const MAX_SOURCE_REFS: usize = 8;
pub const DEFAULT_LIST_LIMIT: usize = 50;
pub const MAX_LIST_LIMIT: usize = 200;
pub const DEFAULT_LIST_BUDGET_BYTES: usize = 8 * 1024;
pub const MAX_LIST_BUDGET_BYTES: usize = 64 * 1024;
pub const DEFAULT_AUDIT_BUDGET_BYTES: usize = 8 * 1024;
pub const MAX_AUDIT_BUDGET_BYTES: usize = 64 * 1024;

/// Internal append-only `SIGNAL_UPDATE` status used exclusively for monotonic
/// severity escalation during locked canonical dedup in `create`. Intentionally
/// absent from `SignalStatus` so public update/list APIs never accept raw
/// escalation events.
const INTERNAL_STATUS_ESCALATED: &str = "ESCALATED";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SignalKind {
    KnowledgeGap,
    Contradiction,
    MissingCitation,
    FollowUp,
    MissingEvidence,
    SourceConflict,
    UnresolvedQuestion,
    StaleFinding,
}

impl SignalKind {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "KNOWLEDGE_GAP" => Ok(Self::KnowledgeGap),
            "CONTRADICTION" => Ok(Self::Contradiction),
            "MISSING_CITATION" => Ok(Self::MissingCitation),
            "FOLLOW_UP" => Ok(Self::FollowUp),
            "MISSING_EVIDENCE" => Ok(Self::MissingEvidence),
            "SOURCE_CONFLICT" => Ok(Self::SourceConflict),
            "UNRESOLVED_QUESTION" => Ok(Self::UnresolvedQuestion),
            "STALE_FINDING" => Ok(Self::StaleFinding),
            _ => Err("SIGNAL_INVALID".to_string()),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::KnowledgeGap => "KNOWLEDGE_GAP",
            Self::Contradiction => "CONTRADICTION",
            Self::MissingCitation => "MISSING_CITATION",
            Self::FollowUp => "FOLLOW_UP",
            Self::MissingEvidence => "MISSING_EVIDENCE",
            Self::SourceConflict => "SOURCE_CONFLICT",
            Self::UnresolvedQuestion => "UNRESOLVED_QUESTION",
            Self::StaleFinding => "STALE_FINDING",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SignalSeverity {
    Low,
    Medium,
    High,
    Critical,
}

impl SignalSeverity {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "LOW" => Ok(Self::Low),
            "MEDIUM" => Ok(Self::Medium),
            "HIGH" => Ok(Self::High),
            "CRITICAL" => Ok(Self::Critical),
            _ => Err("SIGNAL_INVALID".to_string()),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Low => "LOW",
            Self::Medium => "MEDIUM",
            Self::High => "HIGH",
            Self::Critical => "CRITICAL",
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::Critical => 0,
            Self::High => 1,
            Self::Medium => 2,
            Self::Low => 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SignalStatus {
    Open,
    Acknowledged,
    Resolved,
    Expired,
}

impl SignalStatus {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "OPEN" => Ok(Self::Open),
            "ACKNOWLEDGED" => Ok(Self::Acknowledged),
            "RESOLVED" => Ok(Self::Resolved),
            "EXPIRED" => Ok(Self::Expired),
            _ => Err("SIGNAL_INVALID".to_string()),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Open => "OPEN",
            Self::Acknowledged => "ACKNOWLEDGED",
            Self::Resolved => "RESOLVED",
            Self::Expired => "EXPIRED",
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::Open => 0,
            Self::Acknowledged => 1,
            Self::Expired => 2,
            Self::Resolved => 3,
        }
    }

    fn can_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (
                Self::Open,
                Self::Acknowledged | Self::Resolved | Self::Expired
            ) | (Self::Acknowledged, Self::Resolved | Self::Expired)
        )
    }
}

/// Derived from the authenticated update and its prior ledger prefix.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Resolution {
    target_signal_seq: u64,
    fact_seqs: Vec<u64>,
    evidence_url: String,
    extract_hash: String,
    matched_source: &'static str,
    matched_note_seq: u64,
    rationale: String,
    resolver: String,
    confirmation_refs: Vec<u64>,
    registration_verified: bool,
    structural_linkage_verified: bool,
    semantic_truth_established: bool,
    attestation_note: &'static str,
}

/// Projected view of a signal built strictly from append-only ledger notes.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalView {
    pub seq: u64,
    pub last_seq: u64,
    pub kind: SignalKind,
    pub severity: SignalSeverity,
    pub status: SignalStatus,
    pub scope: String,
    pub created_by: String,
    pub updated_by: String,
    pub text: String,
    pub fact_refs: Vec<u64>,
    pub source_refs: Vec<String>,
    pub dedup_key: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub has_evidence: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub citation_host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution_note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<Resolution>,
    pub history_count: usize,
}

pub type OpErr = (String, &'static str);

pub fn requires_evidence_resolution(kind: SignalKind, severity: SignalSeverity) -> bool {
    severity == SignalSeverity::Critical
        || matches!(
            kind,
            SignalKind::MissingEvidence | SignalKind::MissingCitation
        )
        || (severity == SignalSeverity::High
            && matches!(kind, SignalKind::Contradiction | SignalKind::SourceConflict))
}

/// Shared remediation guidance derived directly from
/// `requires_evidence_resolution` so convergence and synthesis stay aligned and
/// never suggest expiring a protected blocker.
pub fn resolution_guidance(kind: SignalKind, severity: SignalSeverity) -> &'static str {
    if severity == SignalSeverity::Critical {
        "A different agent from the creator must resolve with rationale, undisputed linked factRefs, prior independent corroboration and exact citationUrl/extractHash."
    } else if requires_evidence_resolution(kind, severity) {
        "Resolve with rationale, linked factRefs and exact citationUrl/extractHash."
    } else if kind == SignalKind::StaleFinding {
        "Re-verify and resolve with rationale, linked factRefs and exact citationUrl/extractHash or explicitly expire with reason."
    } else {
        "Resolve with rationale, linked factRefs and exact citationUrl/extractHash or explicitly expire with reason."
    }
}

fn normalize_text(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

pub fn compute_dedup_key(
    kind: SignalKind,
    scope: &str,
    fact_refs: &[u64],
    source_refs: &[String],
    text: &str,
) -> String {
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    ctx.update(kind.as_str().as_bytes());
    ctx.update(b"\0");
    ctx.update(scope.as_bytes());
    ctx.update(b"\0");
    for f in fact_refs {
        ctx.update(f.to_string().as_bytes());
        ctx.update(b",");
    }
    ctx.update(b"\0");
    for s in source_refs {
        ctx.update(s.as_bytes());
        ctx.update(b",");
    }
    ctx.update(b"\0");
    ctx.update(normalize_text(text).as_bytes());
    ctx.finish().as_ref()[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn validate_fact_refs(ledger: &Ledger, raw: &[u64]) -> Result<Vec<u64>, OpErr> {
    if raw.len() > MAX_FACT_REFS {
        return Err(("SIGNAL_INVALID".to_string(), "Too many factRefs (max 8)"));
    }
    let facts: HashSet<u64> = ledger
        .notes()
        .iter()
        .filter(|n| n.kind == NoteKind::Fact)
        .map(|n| n.seq)
        .collect();
    let mut refs: Vec<u64> = Vec::with_capacity(raw.len());
    for &seq in raw {
        if seq == 0 || !facts.contains(&seq) {
            return Err((
                "RESEARCH_TARGET_INVALID".to_string(),
                "Every factRef must reference an existing FACT note",
            ));
        }
        refs.push(seq);
    }
    refs.sort_unstable();
    refs.dedup();
    Ok(refs)
}

fn validate_source_refs(raw: &[String]) -> Result<Vec<String>, OpErr> {
    if raw.len() > MAX_SOURCE_REFS {
        return Err(("SIGNAL_INVALID".to_string(), "Too many sourceRefs (max 8)"));
    }
    let mut refs: Vec<String> = Vec::with_capacity(raw.len());
    for item in raw {
        let trimmed = item.trim();
        if trimmed.is_empty() || !ledger::public_citation_url_ok(trimmed) {
            return Err((
                "SIGNAL_INVALID".to_string(),
                "Every sourceRef must be a public http(s) URL without userinfo",
            ));
        }
        let canonical = ledger::scope_key(trimmed, None)
            .map_err(|_| ("SIGNAL_INVALID".to_string(), "Invalid sourceRef URL"))?;
        refs.push(canonical);
    }
    refs.sort_unstable();
    refs.dedup();
    Ok(refs)
}

fn validate_optional_evidence(
    ledger: &Ledger,
    citation_url: Option<&str>,
    extract_hash: Option<&str>,
) -> Result<(), OpErr> {
    if citation_url.is_none() && extract_hash.is_none() {
        return Ok(());
    }
    if !ledger::evidence_ok(citation_url, extract_hash) {
        return Err((
            "LEDGER_FACT_UNVERIFIED".to_string(),
            "Evidence requires a public http(s) citationUrl and 64-hex extractHash",
        ));
    }
    if !ledger.evidence_bound(citation_url, extract_hash) {
        return if ledger.registry_corrupt() {
            Err((
                "EXTRACT_REGISTRY_CORRUPT".to_string(),
                "Extract registry unreadable; refusing unbound evidence",
            ))
        } else {
            Err((
                "LEDGER_EVIDENCE_UNBOUND".to_string(),
                "Evidence must match a complete recorded extract",
            ))
        };
    }
    Ok(())
}

fn validate_required_evidence(
    ledger: &Ledger,
    citation_url: Option<&str>,
    extract_hash: Option<&str>,
) -> Result<(), OpErr> {
    if !ledger::evidence_ok(citation_url, extract_hash) {
        return Err((
            "LEDGER_FACT_UNVERIFIED".to_string(),
            "Resolving a signal requires bound citationUrl and 64-hex extractHash",
        ));
    }
    validate_optional_evidence(ledger, citation_url, extract_hash)
}

fn prior_note(notes: &[Note], seq: u64) -> Option<&Note> {
    notes
        .binary_search_by_key(&seq, |n| n.seq)
        .ok()
        .map(|i| &notes[i])
}

fn valid_confirmation(ledger: &Ledger, fact: &Note, note: &Note) -> bool {
    note.seq > fact.seq
        && note.scope == fact.scope
        && ledger::valid_agent_id(&note.agent)
        && ledger::corroboration_valid(ledger, note, fact)
}

fn has_active_dispute(ledger: &Ledger, prior: &[Note], fact: &Note) -> bool {
    let mut active = HashSet::new();
    for note in prior.iter().filter(|n| n.target_seq == Some(fact.seq)) {
        match note.kind {
            NoteKind::Dispute => {
                active.insert(note.seq);
            }
            NoteKind::ResolveDispute => {
                let (Some(dispute), Some(confirmation)) = (
                    note.dispute_seq.and_then(|seq| prior_note(prior, seq)),
                    note.corroboration_seq
                        .and_then(|seq| prior_note(prior, seq)),
                ) else {
                    continue;
                };
                if valid_confirmation(ledger, fact, confirmation)
                    && ledger::dispute_resolution_valid(ledger, note, fact, dispute, confirmation)
                {
                    active.remove(&dispute.seq);
                }
            }
            _ => {}
        }
    }
    !active.is_empty()
}

// Admission and replay use exactly the same prefix. ACK updates enrich the
// visible refs, but only the original SIGNAL can define the anchor set.
fn validate_resolution(
    ledger: &Ledger,
    signal: &SignalView,
    update: &Note,
) -> Result<Resolution, OpErr> {
    let invalid = || {
        (
            "SIGNAL_INVALID".to_string(),
            "Supply a rationale and 1-8 FACT refs linked to the original signal or its exact scope",
        )
    };
    let data = update.signal.as_ref().ok_or_else(invalid)?;
    let rationale = update
        .text
        .as_deref()
        .filter(|t| !t.trim().is_empty() && t.len() <= MAX_TEXT_BYTES)
        .ok_or_else(invalid)?;
    if update.scope != signal.scope
        || !ledger::valid_agent_id(&update.agent)
        || data.kind.is_some()
        || data.severity.is_some()
        || data.dedup_key.is_some()
        || update.lease_expiry.is_some()
        || update.dispute_seq.is_some()
        || update.corroboration_seq.is_some()
        || update.coverage.is_some()
        || update.iteration.is_some()
    {
        return Err(invalid());
    }
    validate_required_evidence(
        ledger,
        update.citation_url.as_deref(),
        update.extract_hash.as_deref(),
    )?;
    let url = update.citation_url.as_deref().ok_or_else(invalid)?;
    let hash = update.extract_hash.as_deref().ok_or_else(invalid)?;
    if url.len() > 2048 || !(1..=MAX_FACT_REFS).contains(&data.fact_refs.len()) {
        return Err(invalid());
    }
    let notes = ledger.notes();
    let prior = &notes[..notes.partition_point(|n| n.seq < update.seq)];
    let anchors = &prior_note(prior, signal.seq)
        .and_then(|n| n.signal.as_ref())
        .ok_or_else(invalid)?
        .fact_refs;
    let critical = signal.severity == SignalSeverity::Critical;
    if critical && ledger::same_agent(&update.agent, &signal.created_by) {
        return Err((
            "RESEARCH_NOT_INDEPENDENT".into(),
            "Critical resolution requires a different agent from the signal creator",
        ));
    }

    let matches_evidence = |n: &Note| {
        n.citation_url.as_deref() == Some(url)
            && n.extract_hash
                .as_deref()
                .is_some_and(|h| h.eq_ignore_ascii_case(hash))
    };
    let mut matched = None;
    let mut confirmation_refs = Vec::new();
    let mut fact_seqs = data.fact_refs.clone();
    fact_seqs.sort_unstable();
    fact_seqs.dedup();
    for &seq in &fact_seqs {
        let fact = prior_note(prior, seq).ok_or_else(invalid)?;
        let linked = if anchors.is_empty() {
            fact.scope == signal.scope
        } else {
            seq < signal.seq && anchors.contains(&seq)
        };
        if !linked
            || fact.kind != NoteKind::Fact
            || !ledger::valid_agent_id(&fact.agent)
            || fact
                .text
                .as_deref()
                .is_none_or(|t| t.trim().is_empty() || t.len() > MAX_TEXT_BYTES)
            || !ledger.evidence_bound(fact.citation_url.as_deref(), fact.extract_hash.as_deref())
        {
            return Err(invalid());
        }
        if matches_evidence(fact) {
            matched.get_or_insert(("FACT", seq));
        }
        // Keep one confirmation per fact, preferring the cited one.
        let mut confirmation = None;
        for note in prior
            .iter()
            .filter(|n| n.kind == NoteKind::Corroborate && n.target_seq == Some(seq))
        {
            if !valid_confirmation(ledger, fact, note) {
                continue;
            }
            confirmation.get_or_insert(note.seq);
            if matches_evidence(note) {
                matched.get_or_insert(("CORROBORATION", note.seq));
                confirmation = Some(note.seq);
                break;
            }
        }
        if critical {
            let confirmed = confirmation.ok_or_else(|| {
                (
                    "RESEARCH_CORROBORATION_REQUIRED".into(),
                    "Each critical supporting FACT requires prior independent corroboration",
                )
            })?;
            if has_active_dispute(ledger, prior, fact) {
                return Err((
                    "SIGNAL_TRANSITION_INVALID".into(),
                    "Resolve active disputes on critical supporting FACTs first",
                ));
            }
            confirmation_refs.push(confirmed);
        }
    }
    let (matched_source, matched_note_seq) = matched.ok_or_else(|| {
        (
            "LEDGER_EVIDENCE_UNBOUND".into(),
            "Use the exact citationUrl and extractHash of a linked FACT or its independent corroboration",
        )
    })?;
    Ok(Resolution {
        target_signal_seq: signal.seq,
        fact_seqs,
        evidence_url: url.to_string(),
        extract_hash: hash.to_ascii_lowercase(),
        matched_source,
        matched_note_seq,
        rationale: rationale.to_string(),
        resolver: update.agent.clone(),
        confirmation_refs,
        registration_verified: true,
        structural_linkage_verified: true,
        semantic_truth_established: false,
        attestation_note: "Structural linkage verified. Semantic truth is not established.",
    })
}

/// Replay `SIGNAL` and `SIGNAL_UPDATE` notes into projected `SignalView`s.
/// Re-validates transition legality and evidence binding on read so forged
/// or pre-binding resolution transitions can never silently close a signal.
pub fn project_signals(ledger: &Ledger) -> Vec<SignalView> {
    let mut views: Vec<SignalView> = Vec::new();
    let mut by_seq: HashMap<u64, usize> = HashMap::new();

    for note in ledger.notes() {
        match note.kind {
            NoteKind::Signal => {
                let Some(data) = &note.signal else { continue };
                let (Some(kind_raw), Some(sev_raw)) =
                    (data.kind.as_deref(), data.severity.as_deref())
                else {
                    continue;
                };
                let (Ok(kind), Ok(severity), Ok(status)) = (
                    SignalKind::parse(kind_raw),
                    SignalSeverity::parse(sev_raw),
                    SignalStatus::parse(&data.status),
                ) else {
                    continue;
                };
                if status != SignalStatus::Open {
                    continue;
                }
                let text = note.text.clone().unwrap_or_default();
                let dedup_key = data.dedup_key.clone().unwrap_or_else(|| {
                    compute_dedup_key(kind, &note.scope, &data.fact_refs, &data.source_refs, &text)
                });
                let has_evidence = ledger
                    .evidence_bound(note.citation_url.as_deref(), note.extract_hash.as_deref());
                let idx = views.len();
                views.push(SignalView {
                    seq: note.seq,
                    last_seq: note.seq,
                    kind,
                    severity,
                    status: SignalStatus::Open,
                    scope: note.scope.clone(),
                    created_by: note.agent.clone(),
                    updated_by: note.agent.clone(),
                    text,
                    fact_refs: data.fact_refs.clone(),
                    source_refs: data.source_refs.clone(),
                    dedup_key,
                    created_at: note.ts,
                    updated_at: note.ts,
                    has_evidence,
                    citation_host: note.citation_url.as_deref().and_then(citation_host),
                    resolution_note: None,
                    resolution: None,
                    history_count: 1,
                });
                by_seq.insert(note.seq, idx);
            }
            NoteKind::SignalUpdate => {
                let (Some(target), Some(data)) = (note.target_seq, &note.signal) else {
                    continue;
                };
                let Some(&idx) = by_seq.get(&target) else {
                    continue;
                };
                let view = &mut views[idx];
                if data.status == INTERNAL_STATUS_ESCALATED {
                    if !matches!(view.status, SignalStatus::Open | SignalStatus::Acknowledged)
                        || note.scope != view.scope
                        || !ledger::valid_agent_id(&note.agent)
                        || data.kind.is_some()
                        || data.dedup_key.is_some()
                        || !data.fact_refs.is_empty()
                        || !data.source_refs.is_empty()
                        || note.lease_expiry.is_some()
                        || note.dispute_seq.is_some()
                        || note.corroboration_seq.is_some()
                        || note.coverage.is_some()
                        || note.iteration.is_some()
                        || note
                            .text
                            .as_deref()
                            .is_none_or(|t| t.trim().is_empty() || t.len() > MAX_TEXT_BYTES)
                        || note.citation_url.is_some() != note.extract_hash.is_some()
                        || (note.citation_url.is_some()
                            && !ledger::evidence_ok(
                                note.citation_url.as_deref(),
                                note.extract_hash.as_deref(),
                            ))
                    {
                        continue;
                    }
                    let Some(sev_raw) = data.severity.as_deref() else {
                        continue;
                    };
                    let Ok(next_severity) = SignalSeverity::parse(sev_raw) else {
                        continue;
                    };
                    if next_severity.rank() >= view.severity.rank() {
                        continue;
                    }
                    if let Some(cite) = note.citation_url.as_deref() {
                        if ledger.evidence_bound(Some(cite), note.extract_hash.as_deref()) {
                            view.has_evidence = true;
                            view.citation_host = citation_host(cite);
                        }
                    }
                    view.severity = next_severity;
                    view.last_seq = note.seq;
                    view.updated_by = note.agent.clone();
                    view.updated_at = note.ts;
                    view.history_count += 1;
                    continue;
                }
                let Ok(next_status) = SignalStatus::parse(&data.status) else {
                    continue;
                };
                if !view.status.can_transition_to(next_status) {
                    continue;
                }
                if next_status == SignalStatus::Resolved {
                    let Ok(resolution) = validate_resolution(ledger, view, note) else {
                        continue;
                    };
                    view.resolution = Some(resolution);
                    view.has_evidence = true;
                    view.citation_host = note.citation_url.as_deref().and_then(citation_host);
                    view.resolution_note = note.text.clone();
                } else if next_status == SignalStatus::Expired {
                    if requires_evidence_resolution(view.kind, view.severity)
                        || note.text.as_deref().is_none_or(|t| t.trim().is_empty())
                    {
                        continue;
                    }
                    view.resolution_note = note.text.clone();
                } else if let Some(cite) = note.citation_url.as_deref() {
                    if ledger.evidence_bound(Some(cite), note.extract_hash.as_deref()) {
                        view.has_evidence = true;
                        view.citation_host = citation_host(cite);
                    }
                }
                for &f in &data.fact_refs {
                    if !view.fact_refs.contains(&f) && view.fact_refs.len() < MAX_FACT_REFS {
                        view.fact_refs.push(f);
                    }
                }
                view.fact_refs.sort_unstable();
                for s in &data.source_refs {
                    if !view.source_refs.contains(s) && view.source_refs.len() < MAX_SOURCE_REFS {
                        view.source_refs.push(s.clone());
                    }
                }
                view.source_refs.sort_unstable();
                view.status = next_status;
                view.last_seq = note.seq;
                view.updated_by = note.agent.clone();
                view.updated_at = note.ts;
                view.history_count += 1;
            }
            _ => {}
        }
    }
    views
}

fn append_signal_note(
    path: &Path,
    make_note: impl FnOnce(&Ledger) -> Result<(Value, Option<Note>), OpErr>,
) -> Result<Value, OpErr> {
    let mut err_detail: Option<OpErr> = None;
    let res = ledger::with_locked_ledger(path, |l| match make_note(l) {
        Ok((val, note)) => Ok((val, note)),
        Err(e) => {
            let code = e.0.clone();
            err_detail = Some(e);
            Err(code)
        }
    });
    match res {
        Ok(val) => Ok(val),
        Err(code) => {
            if let Some(e) = err_detail {
                Err(e)
            } else {
                Err((code, "Ledger unreadable; refusing to reset it"))
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn create(
    path: &Path,
    agent: &str,
    kind_raw: &str,
    severity_raw: &str,
    scope_url: &str,
    question: Option<&str>,
    text: &str,
    fact_refs_raw: &[u64],
    source_refs_raw: &[String],
    citation_url: Option<&str>,
    extract_hash: Option<&str>,
    now: u64,
) -> Result<Value, OpErr> {
    if !ledger::valid_agent_id(agent) {
        return Err(("LEDGER_INVALID".to_string(), "Invalid agent id"));
    }
    let kind = SignalKind::parse(kind_raw)
        .map_err(|code| (code, "Invalid signal kind (expected one of 8 known kinds)"))?;
    let severity = SignalSeverity::parse(severity_raw)
        .map_err(|code| (code, "Invalid severity (LOW|MEDIUM|HIGH|CRITICAL)"))?;
    let scope = ledger::scope_key(scope_url, question)
        .map_err(|code| (code, "scope must be an http(s) URL"))?;
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_TEXT_BYTES {
        return Err((
            "SIGNAL_INVALID".to_string(),
            "Signal text must be non-empty and <= 512 bytes",
        ));
    }
    let source_refs = validate_source_refs(source_refs_raw)?;

    append_signal_note(path, |l| {
        let fact_refs = validate_fact_refs(l, fact_refs_raw)?;
        validate_optional_evidence(l, citation_url, extract_hash)?;

        let dedup_key = compute_dedup_key(kind, &scope, &fact_refs, &source_refs, trimmed);
        if let Some(mut existing) = project_signals(l).into_iter().find(|s| {
            s.dedup_key == dedup_key
                && matches!(s.status, SignalStatus::Open | SignalStatus::Acknowledged)
        }) {
            if severity.rank() < existing.severity.rank() {
                let seq = l.head_seq().saturating_add(1);
                let note = Note {
                    seq,
                    ts: now,
                    kind: NoteKind::SignalUpdate,
                    agent: agent.to_string(),
                    scope: existing.scope.clone(),
                    text: Some(trimmed.to_string()),
                    citation_url: citation_url.map(str::to_string),
                    extract_hash: extract_hash.map(|h| h.to_ascii_lowercase()),
                    lease_expiry: None,
                    target_seq: Some(existing.seq),
                    dispute_seq: None,
                    corroboration_seq: None,
                    signal: Some(SignalData {
                        kind: None,
                        severity: Some(severity.as_str().to_string()),
                        status: INTERNAL_STATUS_ESCALATED.to_string(),
                        fact_refs: Vec::new(),
                        source_refs: Vec::new(),
                        dedup_key: None,
                    }),
                    coverage: None,
                    iteration: None,
                    prev: None,
                    mac: None,
                };
                existing.severity = severity;
                existing.last_seq = seq;
                existing.updated_by = agent.to_string();
                existing.updated_at = now;
                existing.history_count += 1;
                if let Some(cite) = citation_url {
                    existing.has_evidence = true;
                    existing.citation_host = citation_host(cite);
                }
                return Ok((
                    json!({
                        "created": false,
                        "deduped": true,
                        "escalated": true,
                        "signal": existing
                    }),
                    Some(note),
                ));
            }
            return Ok((
                json!({
                    "created": false,
                    "deduped": true,
                    "signal": existing
                }),
                None,
            ));
        }

        let seq = l.head_seq().saturating_add(1);
        let note = Note {
            seq,
            ts: now,
            kind: NoteKind::Signal,
            agent: agent.to_string(),
            scope: scope.clone(),
            text: Some(trimmed.to_string()),
            citation_url: citation_url.map(str::to_string),
            extract_hash: extract_hash.map(|h| h.to_ascii_lowercase()),
            lease_expiry: None,
            target_seq: None,
            dispute_seq: None,
            corroboration_seq: None,
            signal: Some(SignalData {
                kind: Some(kind.as_str().to_string()),
                severity: Some(severity.as_str().to_string()),
                status: SignalStatus::Open.as_str().to_string(),
                fact_refs: fact_refs.clone(),
                source_refs: source_refs.clone(),
                dedup_key: Some(dedup_key.clone()),
            }),
            coverage: None,
            iteration: None,
            prev: None,
            mac: None,
        };
        let view = SignalView {
            seq,
            last_seq: seq,
            kind,
            severity,
            status: SignalStatus::Open,
            scope,
            created_by: agent.to_string(),
            updated_by: agent.to_string(),
            text: trimmed.to_string(),
            fact_refs,
            source_refs,
            dedup_key,
            created_at: now,
            updated_at: now,
            has_evidence: citation_url.is_some() && extract_hash.is_some(),
            citation_host: citation_url.and_then(citation_host),
            resolution_note: None,
            resolution: None,
            history_count: 1,
        };
        Ok((
            json!({
                "created": true,
                "deduped": false,
                "signal": view
            }),
            Some(note),
        ))
    })
}

#[allow(clippy::too_many_arguments)]
pub fn update(
    path: &Path,
    agent: &str,
    signal_seq: u64,
    next_status_raw: &str,
    text: Option<&str>,
    fact_refs_raw: &[u64],
    source_refs_raw: &[String],
    citation_url: Option<&str>,
    extract_hash: Option<&str>,
    now: u64,
) -> Result<Value, OpErr> {
    if !ledger::valid_agent_id(agent) {
        return Err(("LEDGER_INVALID".to_string(), "Invalid agent id"));
    }
    let next_status = SignalStatus::parse(next_status_raw)
        .map_err(|code| (code, "Invalid status (ACKNOWLEDGED|RESOLVED|EXPIRED)"))?;
    if next_status == SignalStatus::Open {
        return Err((
            "SIGNAL_TRANSITION_INVALID".to_string(),
            "Cannot transition a signal back to OPEN",
        ));
    }
    let trimmed = match text {
        Some(t) => {
            let tr = t.trim();
            if tr.is_empty() || tr.len() > MAX_TEXT_BYTES {
                return Err((
                    "SIGNAL_INVALID".to_string(),
                    "Transition text must be non-empty and <= 512 bytes",
                ));
            }
            Some(tr.to_string())
        }
        None => None,
    };
    if matches!(next_status, SignalStatus::Resolved | SignalStatus::Expired) && trimmed.is_none() {
        return Err((
            "SIGNAL_INVALID".to_string(),
            "RESOLVED and EXPIRED transitions require a non-empty rationale",
        ));
    }
    let source_refs = validate_source_refs(source_refs_raw)?;

    append_signal_note(path, |l| {
        let mut current = project_signals(l)
            .into_iter()
            .find(|s| s.seq == signal_seq)
            .ok_or_else(|| {
                (
                    "SIGNAL_NOT_FOUND".to_string(),
                    "Target signal seq does not exist",
                )
            })?;
        if !current.status.can_transition_to(next_status) {
            return Err((
                "SIGNAL_TRANSITION_INVALID".to_string(),
                "Illegal signal status transition",
            ));
        }
        if next_status == SignalStatus::Expired
            && requires_evidence_resolution(current.kind, current.severity)
        {
            return Err((
                "SIGNAL_TRANSITION_INVALID".to_string(),
                "This signal requires evidence-backed RESOLVED transition and cannot be expired",
            ));
        }
        let fact_refs = validate_fact_refs(l, fact_refs_raw)?;
        if next_status != SignalStatus::Resolved {
            validate_optional_evidence(l, citation_url, extract_hash)?;
        }

        let seq = l.head_seq().saturating_add(1);
        let note = Note {
            seq,
            ts: now,
            kind: NoteKind::SignalUpdate,
            agent: agent.to_string(),
            scope: current.scope.clone(),
            text: trimmed.clone(),
            citation_url: citation_url.map(str::to_string),
            extract_hash: extract_hash.map(|h| h.to_ascii_lowercase()),
            lease_expiry: None,
            target_seq: Some(signal_seq),
            dispute_seq: None,
            corroboration_seq: None,
            signal: Some(SignalData {
                kind: None,
                severity: None,
                status: next_status.as_str().to_string(),
                fact_refs: fact_refs.clone(),
                source_refs: source_refs.clone(),
                dedup_key: None,
            }),
            coverage: None,
            iteration: None,
            prev: None,
            mac: None,
        };
        if next_status == SignalStatus::Resolved {
            current.resolution = Some(validate_resolution(l, &current, &note)?);
        }
        current.status = next_status;
        current.last_seq = seq;
        current.updated_by = agent.to_string();
        current.updated_at = now;
        current.history_count += 1;
        if let Some(cite) = citation_url {
            current.has_evidence = true;
            current.citation_host = citation_host(cite);
        }
        if matches!(next_status, SignalStatus::Resolved | SignalStatus::Expired) {
            current.resolution_note = trimmed;
        }
        for f in fact_refs {
            if !current.fact_refs.contains(&f) && current.fact_refs.len() < MAX_FACT_REFS {
                current.fact_refs.push(f);
            }
        }
        current.fact_refs.sort_unstable();
        for s in source_refs {
            if !current.source_refs.contains(&s) && current.source_refs.len() < MAX_SOURCE_REFS {
                current.source_refs.push(s);
            }
        }
        current.source_refs.sort_unstable();

        Ok((json!({"signal": current}), Some(note)))
    })
}

fn serialized_len(val: &Value) -> usize {
    serde_json::to_string(val).map_or(usize::MAX, |s| s.len())
}

pub fn list(
    path: &Path,
    status_filter: Option<&str>,
    kind_filter: Option<&str>,
    severity_filter: Option<&str>,
    fact_seq: Option<u64>,
    limit: usize,
    budget_bytes: usize,
) -> Result<Value, OpErr> {
    let status_f = status_filter
        .map(SignalStatus::parse)
        .transpose()
        .map_err(|code| (code, "Invalid status filter"))?;
    let kind_f = kind_filter
        .map(SignalKind::parse)
        .transpose()
        .map_err(|code| (code, "Invalid kind filter"))?;
    let sev_f = severity_filter
        .map(SignalSeverity::parse)
        .transpose()
        .map_err(|code| (code, "Invalid severity filter"))?;

    let l = ledger::load_ledger(path)
        .map_err(|code| (code, "Ledger unreadable; refusing to reset it"))?;
    let all = project_signals(&l);

    let open = all
        .iter()
        .filter(|s| s.status == SignalStatus::Open)
        .count();
    let acknowledged = all
        .iter()
        .filter(|s| s.status == SignalStatus::Acknowledged)
        .count();
    let resolved = all
        .iter()
        .filter(|s| s.status == SignalStatus::Resolved)
        .count();
    let expired = all
        .iter()
        .filter(|s| s.status == SignalStatus::Expired)
        .count();
    let critical_open = all
        .iter()
        .filter(|s| s.status == SignalStatus::Open && s.severity == SignalSeverity::Critical)
        .count();

    let mut filtered: Vec<SignalView> = all
        .into_iter()
        .filter(|s| status_f.is_none_or(|f| s.status == f))
        .filter(|s| kind_f.is_none_or(|f| s.kind == f))
        .filter(|s| sev_f.is_none_or(|f| s.severity == f))
        .filter(|s| fact_seq.is_none_or(|f| s.fact_refs.contains(&f)))
        .collect();
    let total = filtered.len();
    filtered.sort_by_key(|s| (s.status.rank(), s.severity.rank(), s.seq));

    let build = |items: &[Value]| -> Value {
        let returned = items.len();
        let omitted = total.saturating_sub(returned);
        json!({
            "total": total,
            "open": open,
            "acknowledged": acknowledged,
            "resolved": resolved,
            "expired": expired,
            "criticalOpen": critical_open,
            "returned": returned,
            "omitted": omitted,
            "truncated": omitted > 0,
            "items": items
        })
    };

    let mut out_items: Vec<Value> = Vec::new();
    for item in filtered.into_iter().take(limit) {
        let val = serde_json::to_value(item)
            .map_err(|_| ("INTERNAL_ERROR".to_string(), "Failed to serialize signal"))?;
        out_items.push(val);
        if serialized_len(&build(&out_items)) > budget_bytes {
            out_items.pop();
            break;
        }
    }
    Ok(build(&out_items))
}

/// Bounded immutable audit view of disputes and their verified resolutions.
pub fn dispute_audit(
    path: &Path,
    target_seq: Option<u64>,
    limit: usize,
    budget_bytes: usize,
) -> Result<Value, OpErr> {
    let l = ledger::load_ledger(path)
        .map_err(|code| (code, "Ledger unreadable; refusing to reset it"))?;
    let notes_by_seq: HashMap<u64, &Note> = l.notes().iter().map(|n| (n.seq, n)).collect();
    let mut resolutions_by_dispute: HashMap<u64, Vec<&Note>> = HashMap::new();

    for n in l.notes() {
        if n.kind != NoteKind::ResolveDispute {
            continue;
        }
        let (Some(fact_seq), Some(disp_seq), Some(corr_seq)) =
            (n.target_seq, n.dispute_seq, n.corroboration_seq)
        else {
            continue;
        };
        let (Some(&fact), Some(&disp), Some(&corr)) = (
            notes_by_seq.get(&fact_seq),
            notes_by_seq.get(&disp_seq),
            notes_by_seq.get(&corr_seq),
        ) else {
            continue;
        };
        if ledger::dispute_resolution_valid(&l, n, fact, disp, corr) {
            resolutions_by_dispute.entry(disp_seq).or_default().push(n);
        }
    }

    let mut rows: Vec<(u8, u64, Value)> = Vec::new();
    let mut active_disputes = 0usize;
    let mut resolved_disputes = 0usize;

    for n in l.notes() {
        if n.kind != NoteKind::Dispute {
            continue;
        }
        let Some(fact_seq) = n.target_seq else {
            continue;
        };
        if target_seq.is_some_and(|t| t != fact_seq) {
            continue;
        }
        let res = resolutions_by_dispute
            .get(&n.seq)
            .and_then(|v| v.first().copied());
        let (status, rank, resolution_json) = if let Some(rn) = res {
            resolved_disputes += 1;
            (
                "RESOLVED",
                1u8,
                json!({
                    "seq": rn.seq,
                    "resolver": rn.agent,
                    "ts": rn.ts,
                    "reason": rn.text,
                    "corroborationSeq": rn.corroboration_seq,
                    "citationHost": rn.citation_url.as_deref().and_then(citation_host),
                    "extractHash": rn.extract_hash
                }),
            )
        } else {
            active_disputes += 1;
            ("ACTIVE", 0u8, Value::Null)
        };
        let mut row = json!({
            "disputeSeq": n.seq,
            "factSeq": fact_seq,
            "disputer": n.agent,
            "reason": n.text,
            "status": status,
            "ts": n.ts,
            "hasCounterEvidence": n.citation_url.is_some() && n.extract_hash.is_some(),
            "citationHost": n.citation_url.as_deref().and_then(citation_host)
        });
        if !resolution_json.is_null() {
            row["resolution"] = resolution_json;
        }
        rows.push((rank, n.seq, row));
    }

    let total = rows.len();
    rows.sort_by_key(|(rank, seq, _)| (*rank, *seq));

    let build = |items: &[Value]| -> Value {
        let returned = items.len();
        let omitted = total.saturating_sub(returned);
        json!({
            "totalDisputes": total,
            "activeDisputes": active_disputes,
            "resolvedDisputes": resolved_disputes,
            "returned": returned,
            "omitted": omitted,
            "truncated": omitted > 0,
            "disputes": items
        })
    };

    let mut out_items: Vec<Value> = Vec::new();
    for (_, _, row) in rows.into_iter().take(limit) {
        out_items.push(row);
        if serialized_len(&build(&out_items)) > budget_bytes {
            out_items.pop();
            break;
        }
    }
    Ok(build(&out_items))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedup_key_normalizes_whitespace_case_and_ref_order() {
        let k1 = compute_dedup_key(
            SignalKind::MissingEvidence,
            "https://a.example/p",
            &[1, 2],
            &["https://a.example/p".into()],
            "Need  Q4  data",
        );
        let k2 = compute_dedup_key(
            SignalKind::MissingEvidence,
            "https://a.example/p",
            &[1, 2],
            &["https://a.example/p".into()],
            "need q4 data",
        );
        assert_eq!(k1, k2);
        let k3 = compute_dedup_key(
            SignalKind::KnowledgeGap,
            "https://a.example/p",
            &[1, 2],
            &["https://a.example/p".into()],
            "need q4 data",
        );
        assert_ne!(k1, k3);
    }

    #[test]
    fn state_machine_enforces_terminal_states() {
        assert!(SignalStatus::Open.can_transition_to(SignalStatus::Acknowledged));
        assert!(SignalStatus::Open.can_transition_to(SignalStatus::Resolved));
        assert!(SignalStatus::Open.can_transition_to(SignalStatus::Expired));
        assert!(SignalStatus::Acknowledged.can_transition_to(SignalStatus::Resolved));
        assert!(SignalStatus::Acknowledged.can_transition_to(SignalStatus::Expired));
        assert!(!SignalStatus::Acknowledged.can_transition_to(SignalStatus::Acknowledged));
        assert!(!SignalStatus::Resolved.can_transition_to(SignalStatus::Open));
        assert!(!SignalStatus::Resolved.can_transition_to(SignalStatus::Expired));
        assert!(!SignalStatus::Expired.can_transition_to(SignalStatus::Resolved));
    }

    #[test]
    fn serde_uses_screaming_snake_case() {
        assert_eq!(
            serde_json::to_string(&SignalKind::KnowledgeGap).unwrap(),
            "\"KNOWLEDGE_GAP\""
        );
        assert_eq!(
            serde_json::to_string(&SignalKind::UnresolvedQuestion).unwrap(),
            "\"UNRESOLVED_QUESTION\""
        );
        assert_eq!(
            serde_json::to_string(&SignalSeverity::Critical).unwrap(),
            "\"CRITICAL\""
        );
        assert_eq!(
            serde_json::to_string(&SignalStatus::Acknowledged).unwrap(),
            "\"ACKNOWLEDGED\""
        );
    }

    fn seed_test_extract(home: &Path, url: &str, text: &str) -> String {
        let reg = home.join("extracts.jsonl");
        ledger::record_extract(&reg, url, text, false, 1000).unwrap()
    }

    fn create_test_signal(
        ledger_path: &Path,
        kind: &str,
        severity: &str,
        scope: &str,
        text: &str,
    ) -> u64 {
        let v = create(
            ledger_path,
            "agent-a",
            kind,
            severity,
            scope,
            None,
            text,
            &[],
            &[],
            None,
            None,
            1000,
        )
        .unwrap();
        v["signal"]["seq"].as_u64().unwrap()
    }

    #[test]
    fn expiry_policy_matrix_blocks_high_risk_and_allows_low_risk() {
        let all_kinds = [
            SignalKind::KnowledgeGap,
            SignalKind::Contradiction,
            SignalKind::MissingCitation,
            SignalKind::FollowUp,
            SignalKind::MissingEvidence,
            SignalKind::SourceConflict,
            SignalKind::UnresolvedQuestion,
            SignalKind::StaleFinding,
        ];
        let all_severities = [
            SignalSeverity::Low,
            SignalSeverity::Medium,
            SignalSeverity::High,
            SignalSeverity::Critical,
        ];
        for kind in all_kinds {
            for severity in all_severities {
                let must_resolve = severity == SignalSeverity::Critical
                    || matches!(
                        kind,
                        SignalKind::MissingEvidence | SignalKind::MissingCitation
                    )
                    || (severity == SignalSeverity::High
                        && matches!(kind, SignalKind::Contradiction | SignalKind::SourceConflict));
                assert_eq!(
                    requires_evidence_resolution(kind, severity),
                    must_resolve,
                    "unexpected expiry policy for {kind:?}/{severity:?}"
                );
            }
        }
    }

    #[test]
    fn update_enforces_expiry_policy_and_preserves_low_risk_expiry() {
        let tmp = tempfile::tempdir().unwrap();
        let ledger_path = tmp.path().join("ledger.jsonl");
        let cite = "https://evidence.example/doc";
        let hash = seed_test_extract(tmp.path(), cite, "bound evidence text");

        let blocked = [
            ("KNOWLEDGE_GAP", "CRITICAL"),
            ("FOLLOW_UP", "CRITICAL"),
            ("CONTRADICTION", "CRITICAL"),
            ("SOURCE_CONFLICT", "CRITICAL"),
            ("STALE_FINDING", "CRITICAL"),
            ("UNRESOLVED_QUESTION", "CRITICAL"),
            ("MISSING_EVIDENCE", "LOW"),
            ("MISSING_EVIDENCE", "MEDIUM"),
            ("MISSING_EVIDENCE", "HIGH"),
            ("MISSING_EVIDENCE", "CRITICAL"),
            ("MISSING_CITATION", "LOW"),
            ("MISSING_CITATION", "MEDIUM"),
            ("MISSING_CITATION", "HIGH"),
            ("MISSING_CITATION", "CRITICAL"),
            ("CONTRADICTION", "HIGH"),
            ("SOURCE_CONFLICT", "HIGH"),
        ];
        for (i, (kind, sev)) in blocked.iter().enumerate() {
            let scope = format!("https://blocked-{i}.example/item");
            let seq = create_test_signal(&ledger_path, kind, sev, &scope, "needs evidence");
            let err = update(
                &ledger_path,
                "agent-a",
                seq,
                "EXPIRED",
                Some("mere reasoned expiry"),
                &[],
                &[],
                if i == 0 { Some(cite) } else { None },
                if i == 0 { Some(hash.as_str()) } else { None },
                1001,
            )
            .unwrap_err();
            assert_eq!(err.0, "SIGNAL_TRANSITION_INVALID", "{kind}/{sev}: {err:?}");
        }

        let allowed = [
            ("KNOWLEDGE_GAP", "LOW"),
            ("KNOWLEDGE_GAP", "MEDIUM"),
            ("KNOWLEDGE_GAP", "HIGH"),
            ("FOLLOW_UP", "LOW"),
            ("FOLLOW_UP", "MEDIUM"),
            ("FOLLOW_UP", "HIGH"),
            ("UNRESOLVED_QUESTION", "LOW"),
            ("UNRESOLVED_QUESTION", "MEDIUM"),
            ("UNRESOLVED_QUESTION", "HIGH"),
            ("STALE_FINDING", "LOW"),
            ("STALE_FINDING", "MEDIUM"),
            ("STALE_FINDING", "HIGH"),
            ("CONTRADICTION", "LOW"),
            ("CONTRADICTION", "MEDIUM"),
            ("SOURCE_CONFLICT", "LOW"),
            ("SOURCE_CONFLICT", "MEDIUM"),
        ];
        for (i, (kind, sev)) in allowed.iter().enumerate() {
            let scope = format!("https://allowed-{i}.example/item");
            let seq = create_test_signal(&ledger_path, kind, sev, &scope, "low risk item");
            let ok = update(
                &ledger_path,
                "agent-a",
                seq,
                "EXPIRED",
                Some("scope superseded"),
                &[],
                &[],
                None,
                None,
                1002,
            )
            .unwrap();
            assert_eq!(ok["signal"]["status"], "EXPIRED", "{kind}/{sev}: {ok}");
        }
    }

    #[test]
    fn projection_ignores_legacy_invalid_expiry_and_allows_resolution() {
        let tmp = tempfile::tempdir().unwrap();
        let ledger_path = tmp.path().join("ledger.jsonl");
        let cite = "https://resolve.example/doc";
        let hash = seed_test_extract(tmp.path(), cite, "verified resolution body");

        let crit_seq = create_test_signal(
            &ledger_path,
            "KNOWLEDGE_GAP",
            "CRITICAL",
            "https://p1.example/doc",
            "critical gap",
        );
        let miss_ev_seq = create_test_signal(
            &ledger_path,
            "MISSING_EVIDENCE",
            "LOW",
            "https://p2.example/doc",
            "missing evidence item",
        );
        update(
            &ledger_path,
            "agent-a",
            miss_ev_seq,
            "ACKNOWLEDGED",
            Some("triaged"),
            &[],
            &[],
            None,
            None,
            1001,
        )
        .unwrap();
        let miss_cite_seq = create_test_signal(
            &ledger_path,
            "MISSING_CITATION",
            "MEDIUM",
            "https://p3.example/doc",
            "missing citation item",
        );
        let high_contra_seq = create_test_signal(
            &ledger_path,
            "CONTRADICTION",
            "HIGH",
            "https://p4.example/doc",
            "high contradiction",
        );
        let high_conflict_seq = create_test_signal(
            &ledger_path,
            "SOURCE_CONFLICT",
            "HIGH",
            "https://p5.example/doc",
            "high conflict",
        );
        let low_seq = create_test_signal(
            &ledger_path,
            "FOLLOW_UP",
            "LOW",
            "https://p6.example/doc",
            "low follow up",
        );

        // Append authenticated historical EXPIRED records for every signal.
        let l = ledger::load_ledger(&ledger_path).unwrap();
        for (next_seq, (target, scope)) in (l.head_seq() + 1..).zip([
            (crit_seq, "https://p1.example/doc"),
            (miss_ev_seq, "https://p2.example/doc"),
            (miss_cite_seq, "https://p3.example/doc"),
            (high_contra_seq, "https://p4.example/doc"),
            (high_conflict_seq, "https://p5.example/doc"),
            (low_seq, "https://p6.example/doc"),
        ]) {
            let note = Note {
                seq: next_seq,
                ts: 1005,
                kind: NoteKind::SignalUpdate,
                agent: "legacy-agent".to_string(),
                scope: scope.to_string(),
                text: Some("older reasoned expiry".to_string()),
                citation_url: None,
                extract_hash: None,
                lease_expiry: None,
                target_seq: Some(target),
                dispute_seq: None,
                corroboration_seq: None,
                signal: Some(SignalData {
                    kind: None,
                    severity: None,
                    status: "EXPIRED".to_string(),
                    fact_refs: vec![],
                    source_refs: if target == crit_seq {
                        vec!["https://injected.example/ignored".to_string()]
                    } else {
                        vec![]
                    },
                    dedup_key: None,
                }),
                coverage: None,
                iteration: None,
                prev: None,
                mac: None,
            };
            ledger::append_note(&ledger_path, &note).unwrap();
        }

        let projected = project_signals(&ledger::load_ledger(&ledger_path).unwrap());
        let find = |seq: u64| projected.iter().find(|s| s.seq == seq).unwrap();

        assert_eq!(find(crit_seq).status, SignalStatus::Open);
        assert_eq!(find(crit_seq).history_count, 1);
        assert!(find(crit_seq).resolution_note.is_none());
        assert!(find(crit_seq).source_refs.is_empty());

        assert_eq!(find(miss_ev_seq).status, SignalStatus::Acknowledged);
        assert_eq!(find(miss_ev_seq).history_count, 2);
        assert!(find(miss_ev_seq).resolution_note.is_none());

        assert_eq!(find(miss_cite_seq).status, SignalStatus::Open);
        assert_eq!(find(high_contra_seq).status, SignalStatus::Open);
        assert_eq!(find(high_conflict_seq).status, SignalStatus::Open);

        assert_eq!(find(low_seq).status, SignalStatus::Expired);
        assert_eq!(find(low_seq).history_count, 2);
        assert_eq!(
            find(low_seq).resolution_note.as_deref(),
            Some("older reasoned expiry")
        );

        // Protected blockers remain resolvable with bound evidence.
        for seq in [
            crit_seq,
            miss_ev_seq,
            miss_cite_seq,
            high_contra_seq,
            high_conflict_seq,
        ] {
            let fact = append_raw_fact(
                &ledger_path,
                "author",
                &find(seq).scope,
                "verified claim",
                cite,
                &hash,
                1007,
            );
            if seq == crit_seq {
                let url = "https://confirm.example/report";
                let independent = seed_test_extract(tmp.path(), url, "second source");
                append_raw_corrob(
                    &ledger_path,
                    "reviewer",
                    fact,
                    url,
                    &independent,
                    "independent review",
                    1008,
                );
            }
            let res = update(
                &ledger_path,
                "agent-b",
                seq,
                "RESOLVED",
                Some("resolved with bound extract"),
                &[fact],
                &[],
                Some(cite),
                Some(&hash),
                1010,
            )
            .unwrap();
            assert_eq!(res["signal"]["status"], "RESOLVED");
            assert_eq!(res["signal"]["hasEvidence"], true);
        }

        let after = project_signals(&ledger::load_ledger(&ledger_path).unwrap());
        for seq in [
            crit_seq,
            miss_ev_seq,
            miss_cite_seq,
            high_contra_seq,
            high_conflict_seq,
        ] {
            let view = after.iter().find(|s| s.seq == seq).unwrap();
            assert_eq!(view.status, SignalStatus::Resolved);
            assert!(view.has_evidence);
            assert_eq!(
                view.resolution_note.as_deref(),
                Some("resolved with bound extract")
            );
        }
    }

    #[test]
    fn dedup_escalates_severity_appends_authenticated_event_and_blocks_expiry() {
        let tmp = tempfile::tempdir().unwrap();
        let ledger_path = tmp.path().join("ledger.jsonl");

        let c1 = create(
            &ledger_path,
            "agent-a",
            "CONTRADICTION",
            "LOW",
            "https://dup.example/doc",
            None,
            "conflicting Q4 margin figure",
            &[],
            &[],
            None,
            None,
            1000,
        )
        .unwrap();
        let orig_seq = c1["signal"]["seq"].as_u64().unwrap();
        assert_eq!(c1["created"], true);
        assert_eq!(c1["signal"]["severity"], "LOW");

        // Second agent dedups canonical match with CRITICAL severity.
        let c2 = create(
            &ledger_path,
            "agent-b",
            "CONTRADICTION",
            "CRITICAL",
            "HTTPS://DUP.EXAMPLE:443/doc/#section",
            None,
            "Conflicting   Q4   margin figure",
            &[],
            &[],
            None,
            None,
            1005,
        )
        .unwrap();
        assert_eq!(c2["created"], false);
        assert_eq!(c2["deduped"], true);
        assert_eq!(c2["signal"]["seq"], orig_seq);
        assert_eq!(c2["signal"]["scope"], "https://dup.example/doc");
        assert_eq!(c2["signal"]["createdBy"], "agent-a");
        assert_eq!(c2["signal"]["updatedBy"], "agent-b");
        assert_eq!(c2["signal"]["severity"], "CRITICAL");
        assert_eq!(c2["signal"]["status"], "OPEN");
        assert_eq!(c2["signal"]["historyCount"], 2);
        let esc_seq = c2["signal"]["lastSeq"].as_u64().unwrap();
        assert!(esc_seq > orig_seq);

        // On-disk authenticated event must be a distinct internal SIGNAL_UPDATE ESCALATED.
        let l = ledger::load_ledger(&ledger_path).unwrap();
        let esc_note = l.notes().iter().find(|n| n.seq == esc_seq).unwrap();
        assert_eq!(esc_note.kind, NoteKind::SignalUpdate);
        assert_eq!(esc_note.target_seq, Some(orig_seq));
        assert_eq!(esc_note.scope, "https://dup.example/doc");
        assert_eq!(esc_note.agent, "agent-b");
        assert!(esc_note.mac.is_some());
        let esc_data = esc_note.signal.as_ref().unwrap();
        assert_eq!(esc_data.status, "ESCALATED");
        assert_eq!(esc_data.severity.as_deref(), Some("CRITICAL"));

        // Expiry MUST now be refused.
        let err = update(
            &ledger_path,
            "agent-a",
            orig_seq,
            "EXPIRED",
            Some("trying to expire after escalation"),
            &[],
            &[],
            None,
            None,
            1010,
        )
        .unwrap_err();
        assert_eq!(err.0, "SIGNAL_TRANSITION_INVALID");

        // Equal and lower severity dedup MUST be idempotent (no ledger append).
        let head_before = l.head_seq();
        for sev in ["CRITICAL", "HIGH", "MEDIUM", "LOW"] {
            let ci = create(
                &ledger_path,
                "agent-c",
                "CONTRADICTION",
                sev,
                "https://dup.example/doc",
                None,
                "conflicting q4 margin figure",
                &[],
                &[],
                None,
                None,
                1015,
            )
            .unwrap();
            assert_eq!(ci["created"], false);
            assert_eq!(ci["deduped"], true);
            assert_eq!(ci["signal"]["seq"], orig_seq);
            assert_eq!(ci["signal"]["severity"], "CRITICAL");
            assert_eq!(ci["signal"]["lastSeq"], esc_seq);
            assert_eq!(ci["signal"]["historyCount"], 2);
            assert_eq!(ci["signal"]["updatedBy"], "agent-b");
        }
        assert_eq!(
            ledger::load_ledger(&ledger_path).unwrap().head_seq(),
            head_before
        );
    }

    #[test]
    fn dedup_escalation_preserves_acknowledged_state() {
        let tmp = tempfile::tempdir().unwrap();
        let ledger_path = tmp.path().join("ledger.jsonl");

        let c1 = create(
            &ledger_path,
            "agent-a",
            "CONTRADICTION",
            "LOW",
            "https://ack-esc.example/doc",
            None,
            "minor contradiction",
            &[],
            &[],
            None,
            None,
            1000,
        )
        .unwrap();
        let seq = c1["signal"]["seq"].as_u64().unwrap();
        update(
            &ledger_path,
            "agent-a",
            seq,
            "ACKNOWLEDGED",
            Some("triaged"),
            &[],
            &[],
            None,
            None,
            1001,
        )
        .unwrap();

        let c2 = create(
            &ledger_path,
            "agent-b",
            "CONTRADICTION",
            "CRITICAL",
            "https://ack-esc.example/doc",
            None,
            "minor contradiction",
            &[],
            &[],
            None,
            None,
            1002,
        )
        .unwrap();
        assert_eq!(c2["created"], false);
        assert_eq!(c2["deduped"], true);
        assert_eq!(c2["signal"]["seq"], seq);
        assert_eq!(c2["signal"]["severity"], "CRITICAL");
        assert_eq!(c2["signal"]["status"], "ACKNOWLEDGED");
        assert_eq!(c2["signal"]["historyCount"], 3);
        assert_eq!(c2["signal"]["createdBy"], "agent-a");
        assert_eq!(c2["signal"]["updatedBy"], "agent-b");

        let replayed = project_signals(&ledger::load_ledger(&ledger_path).unwrap());
        let view = replayed.iter().find(|s| s.seq == seq).unwrap();
        assert_eq!(view.severity, SignalSeverity::Critical);
        assert_eq!(view.status, SignalStatus::Acknowledged);
        assert_eq!(view.history_count, 3);
        assert_eq!(view.updated_by, "agent-b");

        let err = update(
            &ledger_path,
            "agent-a",
            seq,
            "EXPIRED",
            Some("should be refused"),
            &[],
            &[],
            None,
            None,
            1003,
        )
        .unwrap_err();
        assert_eq!(err.0, "SIGNAL_TRANSITION_INVALID");
    }

    #[test]
    fn projection_rejects_malformed_reduction_and_terminal_escalations() {
        let tmp = tempfile::tempdir().unwrap();
        let ledger_path = tmp.path().join("ledger.jsonl");
        let cite = "https://esc-term.example/proof";
        let hash = seed_test_extract(tmp.path(), cite, "verified proof text");

        let active_seq = create_test_signal(
            &ledger_path,
            "FOLLOW_UP",
            "HIGH",
            "https://m1.example/doc",
            "active high signal",
        );
        let expired_seq = create_test_signal(
            &ledger_path,
            "KNOWLEDGE_GAP",
            "LOW",
            "https://m2.example/doc",
            "expired low signal",
        );
        update(
            &ledger_path,
            "agent-a",
            expired_seq,
            "EXPIRED",
            Some("done"),
            &[],
            &[],
            None,
            None,
            1001,
        )
        .unwrap();
        let resolved_seq = create_test_signal(
            &ledger_path,
            "STALE_FINDING",
            "LOW",
            "https://m3.example/doc",
            "resolved low signal",
        );
        let fact = append_raw_fact(
            &ledger_path,
            "author",
            "https://m3.example/doc",
            "verified claim",
            cite,
            &hash,
            1001,
        );
        update(
            &ledger_path,
            "agent-a",
            resolved_seq,
            "RESOLVED",
            Some("fixed"),
            &[fact],
            &[],
            Some(cite),
            Some(&hash),
            1002,
        )
        .unwrap();

        // Direct update/list must never expose raw ESCALATED status.
        assert_eq!(
            update(
                &ledger_path,
                "agent-b",
                active_seq,
                "ESCALATED",
                Some("spoof"),
                &[],
                &[],
                None,
                None,
                1003
            )
            .unwrap_err()
            .0,
            "SIGNAL_INVALID"
        );
        assert_eq!(
            list(&ledger_path, Some("ESCALATED"), None, None, None, 10, 4096)
                .unwrap_err()
                .0,
            "SIGNAL_INVALID"
        );

        let before = project_signals(&ledger::load_ledger(&ledger_path).unwrap());
        let before_active = before.iter().find(|s| s.seq == active_seq).unwrap().clone();
        let before_expired = before
            .iter()
            .find(|s| s.seq == expired_seq)
            .unwrap()
            .clone();
        let before_resolved = before
            .iter()
            .find(|s| s.seq == resolved_seq)
            .unwrap()
            .clone();

        let bad_notes: Vec<(u64, &str, &str, Option<&str>, SignalData)> = vec![
            // Reduction HIGH -> MEDIUM
            (
                active_seq,
                "agent-b",
                "https://m1.example/doc",
                Some("downgrade"),
                SignalData {
                    kind: None,
                    severity: Some("MEDIUM".into()),
                    status: "ESCALATED".into(),
                    fact_refs: vec![],
                    source_refs: vec![],
                    dedup_key: None,
                },
            ),
            // Equal HIGH -> HIGH
            (
                active_seq,
                "agent-b",
                "https://m1.example/doc",
                Some("equal"),
                SignalData {
                    kind: None,
                    severity: Some("HIGH".into()),
                    status: "ESCALATED".into(),
                    fact_refs: vec![],
                    source_refs: vec![],
                    dedup_key: None,
                },
            ),
            // Missing severity
            (
                active_seq,
                "agent-b",
                "https://m1.example/doc",
                Some("missing sev"),
                SignalData {
                    kind: None,
                    severity: None,
                    status: "ESCALATED".into(),
                    fact_refs: vec![],
                    source_refs: vec![],
                    dedup_key: None,
                },
            ),
            // Invalid severity
            (
                active_seq,
                "agent-b",
                "https://m1.example/doc",
                Some("bad sev"),
                SignalData {
                    kind: None,
                    severity: Some("SEVERE".into()),
                    status: "ESCALATED".into(),
                    fact_refs: vec![],
                    source_refs: vec![],
                    dedup_key: None,
                },
            ),
            // Scope mismatch
            (
                active_seq,
                "agent-b",
                "https://wrong-scope.example/doc",
                Some("cross scope"),
                SignalData {
                    kind: None,
                    severity: Some("CRITICAL".into()),
                    status: "ESCALATED".into(),
                    fact_refs: vec![],
                    source_refs: vec![],
                    dedup_key: None,
                },
            ),
            // Invalid agent id
            (
                active_seq,
                "bad agent!",
                "https://m1.example/doc",
                Some("bad agent"),
                SignalData {
                    kind: None,
                    severity: Some("CRITICAL".into()),
                    status: "ESCALATED".into(),
                    fact_refs: vec![],
                    source_refs: vec![],
                    dedup_key: None,
                },
            ),
            // Empty rationale
            (
                active_seq,
                "agent-b",
                "https://m1.example/doc",
                Some("   "),
                SignalData {
                    kind: None,
                    severity: Some("CRITICAL".into()),
                    status: "ESCALATED".into(),
                    fact_refs: vec![],
                    source_refs: vec![],
                    dedup_key: None,
                },
            ),
            // Unexpected kind / dedup_key / fact_refs / source_refs
            (
                active_seq,
                "agent-b",
                "https://m1.example/doc",
                Some("unexpected kind"),
                SignalData {
                    kind: Some("CONTRADICTION".into()),
                    severity: Some("CRITICAL".into()),
                    status: "ESCALATED".into(),
                    fact_refs: vec![],
                    source_refs: vec![],
                    dedup_key: None,
                },
            ),
            (
                active_seq,
                "agent-b",
                "https://m1.example/doc",
                Some("unexpected dedup key"),
                SignalData {
                    kind: None,
                    severity: Some("CRITICAL".into()),
                    status: "ESCALATED".into(),
                    fact_refs: vec![],
                    source_refs: vec![],
                    dedup_key: Some("deadbeef".into()),
                },
            ),
            (
                active_seq,
                "agent-b",
                "https://m1.example/doc",
                Some("unexpected fact ref"),
                SignalData {
                    kind: None,
                    severity: Some("CRITICAL".into()),
                    status: "ESCALATED".into(),
                    fact_refs: vec![1],
                    source_refs: vec![],
                    dedup_key: None,
                },
            ),
            (
                active_seq,
                "agent-b",
                "https://m1.example/doc",
                Some("unexpected source ref"),
                SignalData {
                    kind: None,
                    severity: Some("CRITICAL".into()),
                    status: "ESCALATED".into(),
                    fact_refs: vec![],
                    source_refs: vec!["https://m1.example/extra".into()],
                    dedup_key: None,
                },
            ),
            // Terminal EXPIRED signal
            (
                expired_seq,
                "agent-b",
                "https://m2.example/doc",
                Some("reopen expired"),
                SignalData {
                    kind: None,
                    severity: Some("CRITICAL".into()),
                    status: "ESCALATED".into(),
                    fact_refs: vec![],
                    source_refs: vec![],
                    dedup_key: None,
                },
            ),
            // Terminal RESOLVED signal
            (
                resolved_seq,
                "agent-b",
                "https://m3.example/doc",
                Some("reopen resolved"),
                SignalData {
                    kind: None,
                    severity: Some("CRITICAL".into()),
                    status: "ESCALATED".into(),
                    fact_refs: vec![],
                    source_refs: vec![],
                    dedup_key: None,
                },
            ),
        ];

        let first_seq = ledger::load_ledger(&ledger_path).unwrap().head_seq() + 1;
        for (next_seq, (target, agent, scope, text, signal)) in (first_seq..).zip(bad_notes) {
            let note = Note {
                seq: next_seq,
                ts: 1010 + next_seq,
                kind: NoteKind::SignalUpdate,
                agent: agent.to_string(),
                scope: scope.to_string(),
                text: text.map(str::to_string),
                citation_url: None,
                extract_hash: None,
                lease_expiry: None,
                target_seq: Some(target),
                dispute_seq: None,
                corroboration_seq: None,
                signal: Some(signal),
                coverage: None,
                iteration: None,
                prev: None,
                mac: None,
            };
            ledger::append_note(&ledger_path, &note).unwrap();
        }

        let after = project_signals(&ledger::load_ledger(&ledger_path).unwrap());
        assert_eq!(
            after.iter().find(|s| s.seq == active_seq).unwrap(),
            &before_active
        );
        assert_eq!(
            after.iter().find(|s| s.seq == expired_seq).unwrap(),
            &before_expired
        );
        assert_eq!(
            after.iter().find(|s| s.seq == resolved_seq).unwrap(),
            &before_resolved
        );
    }

    fn append_raw_fact(
        ledger_path: &Path,
        agent: &str,
        scope: &str,
        text: &str,
        url: &str,
        hash: &str,
        ts: u64,
    ) -> u64 {
        let mut l = ledger::load_ledger(ledger_path).unwrap();
        let note = l
            .note(
                NoteKind::Fact,
                agent,
                scope,
                Some(text),
                Some(url),
                Some(hash),
                ts,
            )
            .unwrap();
        ledger::append_note(ledger_path, &note).unwrap().seq
    }

    fn append_raw_corrob(
        ledger_path: &Path,
        agent: &str,
        target_seq: u64,
        url: &str,
        hash: &str,
        text: &str,
        ts: u64,
    ) -> u64 {
        let mut l = ledger::load_ledger(ledger_path).unwrap();
        let note = l
            .corroborate(agent, target_seq, Some(url), Some(hash), Some(text), ts)
            .unwrap();
        ledger::append_note(ledger_path, &note).unwrap().seq
    }

    fn append_raw_dispute(
        ledger_path: &Path,
        agent: &str,
        target_seq: u64,
        text: &str,
        url: Option<&str>,
        hash: Option<&str>,
        ts: u64,
    ) -> u64 {
        let mut l = ledger::load_ledger(ledger_path).unwrap();
        let note = l
            .dispute(agent, target_seq, Some(text), url, hash, ts)
            .unwrap();
        ledger::append_note(ledger_path, &note).unwrap().seq
    }

    #[test]
    fn resolved_rejects_unrelated_extract_missing_refs_ack_refs_and_same_host_mismatch() {
        let tmp = tempfile::tempdir().unwrap();
        let ledger_path = tmp.path().join("ledger.jsonl");

        let rev_url = "https://acme.example/revenue";
        let rev_hash = seed_test_extract(tmp.path(), rev_url, "ACME Q4 revenue $10M");
        let headcount_url = "https://acme.example/headcount";
        let headcount_hash = seed_test_extract(tmp.path(), headcount_url, "ACME headcount 120");
        let same_host_mirror_url = "https://cdn.acme.example/revenue";
        let unrelated_other_url = "https://unrelated.example/note";
        let unrelated_other_hash =
            seed_test_extract(tmp.path(), unrelated_other_url, "unrelated registered text");

        let rev_scope = ledger::scope_key(rev_url, Some("q4-revenue")).unwrap();
        let other_q_scope = ledger::scope_key(rev_url, Some("q4-headcount")).unwrap();
        let headcount_scope = ledger::scope_key(headcount_url, Some("q4-headcount")).unwrap();

        let rev_fact = append_raw_fact(
            &ledger_path,
            "agent-a",
            &rev_scope,
            "Q4 revenue is $10M",
            rev_url,
            &rev_hash,
            1000,
        );
        let ack_fact = append_raw_fact(
            &ledger_path,
            "agent-a",
            &headcount_scope,
            "Headcount is 120",
            headcount_url,
            &headcount_hash,
            1001,
        );
        let wrong_q_fact = append_raw_fact(
            &ledger_path,
            "agent-a",
            &other_q_scope,
            "Different question on same URL",
            rev_url,
            &rev_hash,
            1002,
        );

        let s_ref = create(
            &ledger_path,
            "agent-a",
            "MISSING_EVIDENCE",
            "HIGH",
            rev_url,
            Some("q4-revenue"),
            "verify Q4 revenue",
            &[rev_fact],
            &[],
            None,
            None,
            1003,
        )
        .unwrap()["signal"]["seq"]
            .as_u64()
            .unwrap();

        // ACK adds an unrelated factRef (headcount).
        update(
            &ledger_path,
            "agent-b",
            s_ref,
            "ACKNOWLEDGED",
            Some("triaging"),
            &[ack_fact],
            &[],
            None,
            None,
            1004,
        )
        .unwrap();

        // 1. Missing factRefs.
        let e = update(
            &ledger_path,
            "agent-b",
            s_ref,
            "RESOLVED",
            Some("missing refs"),
            &[],
            &[],
            Some(rev_url),
            Some(&rev_hash),
            1005,
        )
        .unwrap_err();
        assert_eq!(e.0, "SIGNAL_INVALID", "missing refs: {e:?}");

        // 2. ACK-added ref alone.
        let e = update(
            &ledger_path,
            "agent-b",
            s_ref,
            "RESOLVED",
            Some("ack-only ref"),
            &[ack_fact],
            &[],
            Some(headcount_url),
            Some(&headcount_hash),
            1006,
        )
        .unwrap_err();
        assert_eq!(e.0, "SIGNAL_INVALID", "ack-only ref: {e:?}");

        // 3. Original + ACK-added extra ref.
        let e = update(
            &ledger_path,
            "agent-b",
            s_ref,
            "RESOLVED",
            Some("extra ack ref"),
            &[rev_fact, ack_fact],
            &[],
            Some(rev_url),
            Some(&rev_hash),
            1007,
        )
        .unwrap_err();
        assert_eq!(e.0, "SIGNAL_INVALID", "extra ack ref: {e:?}");

        // 4. Valid registered but unrelated extract (headcount vs revenue) with right factRef.
        let e = update(
            &ledger_path,
            "agent-b",
            s_ref,
            "RESOLVED",
            Some("headcount extract for revenue"),
            &[rev_fact],
            &[],
            Some(headcount_url),
            Some(&headcount_hash),
            1008,
        )
        .unwrap_err();
        assert_eq!(e.0, "LEDGER_EVIDENCE_UNBOUND", "headcount vs rev: {e:?}");

        // 5. Same-host different URL with right hash.
        let e = update(
            &ledger_path,
            "agent-b",
            s_ref,
            "RESOLVED",
            Some("wrong url same host"),
            &[rev_fact],
            &[],
            Some(same_host_mirror_url),
            Some(&rev_hash),
            1009,
        )
        .unwrap_err();
        assert_eq!(e.0, "LEDGER_EVIDENCE_UNBOUND", "same host wrong url: {e:?}");

        // 6. Same URL with wrong hash (registered elsewhere).
        let e = update(
            &ledger_path,
            "agent-b",
            s_ref,
            "RESOLVED",
            Some("right url wrong hash"),
            &[rev_fact],
            &[],
            Some(rev_url),
            Some(&headcount_hash),
            1010,
        )
        .unwrap_err();
        assert_eq!(e.0, "LEDGER_EVIDENCE_UNBOUND", "same url wrong hash: {e:?}");

        // 7. Unrelated registered extract from another host.
        let e = update(
            &ledger_path,
            "agent-b",
            s_ref,
            "RESOLVED",
            Some("unrelated other host"),
            &[rev_fact],
            &[],
            Some(unrelated_other_url),
            Some(&unrelated_other_hash),
            1011,
        )
        .unwrap_err();
        assert_eq!(e.0, "LEDGER_EVIDENCE_UNBOUND", "unrelated host: {e:?}");

        // Signal with NO original factRefs: requires exact canonical scope incl question.
        let s_scope = create(
            &ledger_path,
            "agent-a",
            "KNOWLEDGE_GAP",
            "HIGH",
            rev_url,
            Some("q4-revenue"),
            "scope-anchored gap",
            &[],
            &[],
            None,
            None,
            1012,
        )
        .unwrap()["signal"]["seq"]
            .as_u64()
            .unwrap();

        let e = update(
            &ledger_path,
            "agent-b",
            s_scope,
            "RESOLVED",
            Some("wrong question fact"),
            &[wrong_q_fact],
            &[],
            Some(rev_url),
            Some(&rev_hash),
            1013,
        )
        .unwrap_err();
        assert_eq!(e.0, "SIGNAL_INVALID", "wrong question scope: {e:?}");

        // Valid attested resolution.
        let ok = update(
            &ledger_path,
            "agent-b",
            s_ref,
            "RESOLVED",
            Some("verified with exact revenue extract"),
            &[rev_fact],
            &[],
            Some(rev_url),
            Some(&rev_hash),
            1014,
        )
        .unwrap();
        assert_eq!(ok["signal"]["status"], "RESOLVED");
        let rel = &ok["signal"]["resolution"];
        assert_eq!(rel["targetSignalSeq"], s_ref);
        assert_eq!(rel["factSeqs"], json!([rev_fact]));
        assert_eq!(rel["evidenceUrl"], rev_url);
        assert_eq!(rel["extractHash"], rev_hash);
        assert_eq!(rel["matchedSource"], "FACT");
        assert_eq!(rel["matchedNoteSeq"], rev_fact);
        assert_eq!(rel["rationale"], "verified with exact revenue extract");
        assert_eq!(rel["resolver"], "agent-b");
        assert_eq!(rel["confirmationRefs"], json!([]));
        assert_eq!(rel["registrationVerified"], true);
        assert_eq!(rel["structuralLinkageVerified"], true);
        assert_eq!(rel["semanticTruthEstablished"], false);
        assert!(rel["attestationNote"]
            .as_str()
            .unwrap()
            .to_ascii_lowercase()
            .contains("not established"));
    }

    #[test]
    fn critical_resolution_requires_corroboration_independence_and_no_active_dispute() {
        let tmp = tempfile::tempdir().unwrap();
        let ledger_path = tmp.path().join("ledger.jsonl");

        let fact_url = "https://primary.example/report";
        let fact_hash = seed_test_extract(tmp.path(), fact_url, "Primary revenue $10M");
        let corrob_url = "https://secondary.example/filing";
        let corrob_hash = seed_test_extract(tmp.path(), corrob_url, "Independent filing $10M");
        let dispute_url = "https://auditor.example/erratum";
        let dispute_hash = seed_test_extract(tmp.path(), dispute_url, "Erratum disputing $10M");
        let resolve_disp_url = "https://arbiter.example/decision";
        let resolve_disp_hash =
            seed_test_extract(tmp.path(), resolve_disp_url, "Arbiter affirms $10M");

        let scope = ledger::scope_key(fact_url, Some("rev")).unwrap();
        let fact_seq = append_raw_fact(
            &ledger_path,
            "creator",
            &scope,
            "Revenue $10M",
            fact_url,
            &fact_hash,
            1000,
        );
        let crit_seq = create(
            &ledger_path,
            "creator",
            "KNOWLEDGE_GAP",
            "CRITICAL",
            fact_url,
            Some("rev"),
            "critical revenue gap",
            &[fact_seq],
            &[],
            None,
            None,
            1001,
        )
        .unwrap()["signal"]["seq"]
            .as_u64()
            .unwrap();

        // Unconfirmed critical fact -> refused.
        let e = update(
            &ledger_path,
            "resolver",
            crit_seq,
            "RESOLVED",
            Some("unconfirmed critical"),
            &[fact_seq],
            &[],
            Some(fact_url),
            Some(&fact_hash),
            1002,
        )
        .unwrap_err();
        assert_eq!(e.0, "RESEARCH_CORROBORATION_REQUIRED", "{e:?}");

        // Add independent corroboration.
        let corrob_seq = append_raw_corrob(
            &ledger_path,
            "corroborator",
            fact_seq,
            corrob_url,
            &corrob_hash,
            "confirmed independently",
            1003,
        );

        // Self-resolution by signal creator (even case-insensitive) -> refused.
        let e = update(
            &ledger_path,
            "CREATOR",
            crit_seq,
            "RESOLVED",
            Some("self resolve critical"),
            &[fact_seq],
            &[],
            Some(corrob_url),
            Some(&corrob_hash),
            1004,
        )
        .unwrap_err();
        assert_eq!(e.0, "RESEARCH_NOT_INDEPENDENT", "{e:?}");

        // Active dispute on supporting FACT -> refused.
        let dispute_seq = append_raw_dispute(
            &ledger_path,
            "disputer",
            fact_seq,
            "revenue erratum",
            Some(dispute_url),
            Some(&dispute_hash),
            1005,
        );
        let e = update(
            &ledger_path,
            "resolver",
            crit_seq,
            "RESOLVED",
            Some("while disputed"),
            &[fact_seq],
            &[],
            Some(corrob_url),
            Some(&corrob_hash),
            1006,
        )
        .unwrap_err();
        assert_eq!(e.0, "SIGNAL_TRANSITION_INVALID", "{e:?}");

        // Resolve dispute independently -> now CRITICAL resolution succeeds!
        let mut ledger = ledger::load_ledger(&ledger_path).unwrap();
        let clearance = ledger
            .resolve_dispute(
                "resolver",
                fact_seq,
                dispute_seq,
                corrob_seq,
                Some("erratum cleared"),
                Some(resolve_disp_url),
                Some(&resolve_disp_hash),
                1007,
            )
            .unwrap();
        ledger::append_note(&ledger_path, &clearance).unwrap();
        let ok = update(
            &ledger_path,
            "resolver",
            crit_seq,
            "RESOLVED",
            Some("attested critical closure"),
            &[fact_seq],
            &[],
            Some(corrob_url),
            Some(&corrob_hash),
            1008,
        )
        .unwrap();
        assert_eq!(ok["signal"]["status"], "RESOLVED");
        let rel = &ok["signal"]["resolution"];
        assert_eq!(rel["matchedSource"], "CORROBORATION");
        assert_eq!(rel["matchedNoteSeq"], corrob_seq);
        assert_eq!(rel["confirmationRefs"], json!([corrob_seq]));
        assert_eq!(rel["resolver"], "resolver");
        assert_eq!(rel["registrationVerified"], true);
        assert_eq!(rel["structuralLinkageVerified"], true);
        assert_eq!(rel["semanticTruthEstablished"], false);
    }

    #[test]
    fn replay_fails_closed_on_legacy_invalid_resolutions_and_enforces_no_lookahead() {
        let tmp = tempfile::tempdir().unwrap();
        let ledger_path = tmp.path().join("ledger.jsonl");

        let fact_url = "https://replay.example/fact";
        let fact_hash = seed_test_extract(tmp.path(), fact_url, "Replay fact text");
        let corrob_url = "https://replay-corrob.example/confirm";
        let corrob_hash = seed_test_extract(tmp.path(), corrob_url, "Replay corrob text");
        let scope = ledger::scope_key(fact_url, Some("q")).unwrap();

        let sig_lookahead = create(
            &ledger_path,
            "creator",
            "KNOWLEDGE_GAP",
            "CRITICAL",
            fact_url,
            Some("q"),
            "lookahead test signal",
            &[],
            &[],
            None,
            None,
            1000,
        )
        .unwrap()["signal"]["seq"]
            .as_u64()
            .unwrap();

        let sig_missing_refs = create(
            &ledger_path,
            "creator",
            "MISSING_EVIDENCE",
            "HIGH",
            fact_url,
            Some("q"),
            "legacy missing refs",
            &[],
            &[],
            None,
            None,
            1001,
        )
        .unwrap()["signal"]["seq"]
            .as_u64()
            .unwrap();

        let l0 = ledger::load_ledger(&ledger_path).unwrap();
        ledger::append_note(
            &ledger_path,
            &Note {
                seq: l0.head_seq() + 1,
                ts: 1002,
                kind: NoteKind::SignalUpdate,
                agent: "legacy".into(),
                scope: scope.clone(),
                text: Some("old resolution without factRefs".into()),
                citation_url: Some(fact_url.into()),
                extract_hash: Some(fact_hash.clone()),
                lease_expiry: None,
                target_seq: Some(sig_missing_refs),
                dispute_seq: None,
                corroboration_seq: None,
                signal: Some(SignalData {
                    kind: None,
                    severity: None,
                    status: "RESOLVED".into(),
                    fact_refs: vec![],
                    source_refs: vec![],
                    dedup_key: None,
                }),
                coverage: None,
                iteration: None,
                prev: None,
                mac: None,
            },
        )
        .unwrap();

        let future_fact_seq = ledger::load_ledger(&ledger_path).unwrap().head_seq() + 2;
        ledger::append_note(
            &ledger_path,
            &Note {
                seq: future_fact_seq - 1,
                ts: 1003,
                kind: NoteKind::SignalUpdate,
                agent: "resolver".into(),
                scope: scope.clone(),
                text: Some("premature lookahead resolution".into()),
                citation_url: Some(fact_url.into()),
                extract_hash: Some(fact_hash.clone()),
                lease_expiry: None,
                target_seq: Some(sig_lookahead),
                dispute_seq: None,
                corroboration_seq: None,
                signal: Some(SignalData {
                    kind: None,
                    severity: None,
                    status: "RESOLVED".into(),
                    fact_refs: vec![future_fact_seq],
                    source_refs: vec![],
                    dedup_key: None,
                }),
                coverage: None,
                iteration: None,
                prev: None,
                mac: None,
            },
        )
        .unwrap();

        let actual_fact_seq = append_raw_fact(
            &ledger_path,
            "author",
            &scope,
            "Later fact",
            fact_url,
            &fact_hash,
            1004,
        );
        assert_eq!(actual_fact_seq, future_fact_seq);
        let corrob_seq = append_raw_corrob(
            &ledger_path,
            "corroborator",
            actual_fact_seq,
            corrob_url,
            &corrob_hash,
            "later corrob",
            1005,
        );

        let replayed = project_signals(&ledger::load_ledger(&ledger_path).unwrap());
        let v_missing = replayed.iter().find(|s| s.seq == sig_missing_refs).unwrap();
        let v_lookahead = replayed.iter().find(|s| s.seq == sig_lookahead).unwrap();
        assert_eq!(v_missing.status, SignalStatus::Open);
        assert!(v_missing.resolution.is_none());
        assert_eq!(v_lookahead.status, SignalStatus::Open);
        assert!(v_lookahead.resolution.is_none());

        let ok = update(
            &ledger_path,
            "resolver",
            sig_lookahead,
            "RESOLVED",
            Some("now valid with prior fact+corrob"),
            &[actual_fact_seq],
            &[],
            Some(corrob_url),
            Some(&corrob_hash),
            1006,
        )
        .unwrap();
        assert_eq!(ok["signal"]["status"], "RESOLVED");
        assert_eq!(
            ok["signal"]["resolution"]["confirmationRefs"],
            json!([corrob_seq])
        );
    }
}
