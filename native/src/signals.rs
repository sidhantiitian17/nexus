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
//!   plus a `citationUrl` + `extractHash` pair bound to a complete recorded
//!   extract. Closing a signal never clears a dispute on a referenced `FACT`.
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
    pub history_count: usize,
}

pub type OpErr = (String, &'static str);

fn requires_evidence_resolution(kind: SignalKind, severity: SignalSeverity) -> bool {
    severity == SignalSeverity::Critical
        || matches!(
            kind,
            SignalKind::MissingEvidence | SignalKind::MissingCitation
        )
        || (severity == SignalSeverity::High
            && matches!(kind, SignalKind::Contradiction | SignalKind::SourceConflict))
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
                let Ok(next_status) = SignalStatus::parse(&data.status) else {
                    continue;
                };
                if !view.status.can_transition_to(next_status) {
                    continue;
                }
                if next_status == SignalStatus::Resolved {
                    let has_rationale = note.text.as_deref().is_some_and(|t| !t.trim().is_empty());
                    let bound = ledger
                        .evidence_bound(note.citation_url.as_deref(), note.extract_hash.as_deref());
                    if !has_rationale || !bound {
                        continue;
                    }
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
        if let Some(existing) = project_signals(l).into_iter().find(|s| {
            s.dedup_key == dedup_key
                && matches!(s.status, SignalStatus::Open | SignalStatus::Acknowledged)
        }) {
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
        if next_status == SignalStatus::Resolved {
            validate_required_evidence(l, citation_url, extract_hash)?;
        } else {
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
            let res = update(
                &ledger_path,
                "agent-b",
                seq,
                "RESOLVED",
                Some("resolved with bound extract"),
                &[],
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
}
