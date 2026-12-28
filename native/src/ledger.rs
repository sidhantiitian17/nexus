//! Swarm ledger (SWARM-01): unified memory + hard claim dedup for many
//! agents sharing one Nexus deployment.
//!
//! Coordination lives in infrastructure, not in prompts: an agent claims a
//! canonical scope (normalized URL + question hash) with a lease; a second
//! agent claiming the same scope is refused immediately with the holder's
//! identity, so no two agents do the same work and no tokens are spent
//! negotiating. Typed notes (CLAIM/FACT/FAIL/OBSERVED/RESULT) form an
//! append-only board; agents read only the delta since their last seq.
//! FACT notes require a citation URL and the SHA-256 of the extract they
//! came from, so a fact without evidence cannot enter the ledger.
//!
//! Evidence binding (ADV-20261220 A11 core): format checks alone let an
//! invented citation + invented 64-hex hash reach digest `ready:true`.
//! Now the browser `extract` op records every evidence-grade extract it
//! actually fetched in `<NEXUS_HOME>/extracts.jsonl` (hash, URL, ts), and
//! a citation+hash pair is admitted — and counted by the research
//! digest — only when a non-truncated recorded extract matches both the
//! hash and the citation's registrable host. There is deliberately no
//! CLI to register an extract: registration happens inside the extract
//! op, so an agent cannot mint evidence by declaration. Pre-binding
//! ledger entries stay readable but their FACTs digest as UNVERIFIED
//! (never ready) until the same content is re-extracted through Nexus,
//! which records it and binds them retroactively. STATE-AUTH-01
//! closed the direct-edit forgery: both files form an HMAC hash
//! chain (see stateauth.rs), so an edited, deleted, reordered, or
//! hand-appended record fails closed on load. The remaining
//! residual is a writer who also reads the 0600 state key and
//! recomputes the chain; `ledger anchor` head pinning detects
//! that after the fact, and a supervisor-uid key is the stronger
//! deployment step — tracked, not hidden.
//!
//! Storage is JSONL at `<NEXUS_HOME>/ledger.jsonl` (default
//! `~/.nexus/ledger.jsonl`), owner-only (0600 file, 0700 dir, symlinks
//! refused). CLI mutations hold an exclusive flock across load+append, so
//! claim compare-and-set is atomic across processes on one machine.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub const DEFAULT_LEASE_SECS: u64 = 900;
pub const MAX_LEASE_SECS: u64 = 86_400;
pub const MAX_TEXT_BYTES: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum NoteKind {
    Claim,
    Fact,
    Fail,
    Observed,
    Result,
    Release,
    Corroborate,
    Dispute,
    ResolveDispute,
    Signal,
    SignalUpdate,
    #[serde(rename = "DOC_REGISTER")]
    DocRegister,
    #[serde(rename = "DOC_READ")]
    DocRead,
    #[serde(rename = "ITERATION")]
    Iteration,
}

impl NoteKind {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.to_ascii_uppercase().as_str() {
            "CLAIM" => Ok(Self::Claim),
            "FACT" => Ok(Self::Fact),
            "FAIL" => Ok(Self::Fail),
            "OBSERVED" => Ok(Self::Observed),
            "RESULT" => Ok(Self::Result),
            "RELEASE" => Ok(Self::Release),
            "CORROBORATE" => Ok(Self::Corroborate),
            "DISPUTE" => Ok(Self::Dispute),
            "RESOLVE_DISPUTE" => Ok(Self::ResolveDispute),
            "SIGNAL" => Ok(Self::Signal),
            "SIGNAL_UPDATE" => Ok(Self::SignalUpdate),
            "DOC_REGISTER" => Ok(Self::DocRegister),
            "DOC_READ" => Ok(Self::DocRead),
            "ITERATION" => Ok(Self::Iteration),
            _ => Err("LEDGER_INVALID".to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionDef {
    pub id: String,
    pub title: String,
}

/// Strongly-typed Section 7 document coverage event stored in `Note::coverage`
/// inside the existing authenticated append-only `ledger.jsonl` chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum CoverageEvent {
    #[serde(rename_all = "camelCase")]
    Register {
        doc_id: String,
        canonical_key: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_url: Option<String>,
        revision: u64,
        content_hash: String,
        text_bytes: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        char_count: Option<usize>,
        empty: bool,
        required: bool,
        #[serde(default)]
        sections: Vec<SectionDef>,
    },
    #[serde(rename_all = "camelCase")]
    MarkRead {
        doc_id: String,
        revision: u64,
        #[serde(default)]
        section_ids: Vec<String>,
        #[serde(default)]
        mark_all: bool,
    },
}

pub const MAX_DOC_NAME_BYTES: usize = 256;
pub const MAX_SECTIONS_PER_DOC: usize = 128;
pub const MAX_SECTION_ID_BYTES: usize = 64;
pub const MAX_SECTION_LABEL_BYTES: usize = 160;

fn coverage_has_control_chars(s: &str) -> bool {
    s.chars().any(|c| c.is_control())
}

fn coverage_is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Structural integrity check for coverage events on ledger load/append so a
/// corrupted or smuggled payload fails closed with `LEDGER_CORRUPT`.
/// Kept in `ledger.rs` so standalone examples including `ledger.rs` stay
/// self-contained.
pub fn validate_coverage_note(note: &Note) -> Result<(), String> {
    match note.kind {
        NoteKind::DocRegister => {
            if note.text.is_some()
                || note.citation_url.is_some()
                || note.extract_hash.is_some()
                || note.lease_expiry.is_some()
                || note.target_seq.is_some()
                || note.dispute_seq.is_some()
                || note.corroboration_seq.is_some()
                || note.signal.is_some()
                || note.iteration.is_some()
            {
                return Err("LEDGER_CORRUPT".to_string());
            }
            let Some(CoverageEvent::Register {
                doc_id,
                canonical_key,
                name,
                revision,
                content_hash,
                sections,
                ..
            }) = note.coverage.as_ref()
            else {
                return Err("LEDGER_CORRUPT".to_string());
            };
            let trimmed_name = name.trim();
            if *revision == 0
                || !doc_id.starts_with("doc_")
                || canonical_key.is_empty()
                || trimmed_name.is_empty()
                || trimmed_name.len() > MAX_DOC_NAME_BYTES
                || coverage_has_control_chars(trimmed_name)
                || !coverage_is_hex64(content_hash)
                || sections.len() > MAX_SECTIONS_PER_DOC
            {
                return Err("LEDGER_CORRUPT".to_string());
            }
            let mut seen = std::collections::HashSet::with_capacity(sections.len());
            for s in sections {
                if s.id.is_empty()
                    || s.id.len() > MAX_SECTION_ID_BYTES
                    || s.title.is_empty()
                    || s.title.len() > MAX_SECTION_LABEL_BYTES
                    || coverage_has_control_chars(&s.id)
                    || coverage_has_control_chars(&s.title)
                    || !seen.insert(s.id.as_str())
                {
                    return Err("LEDGER_CORRUPT".to_string());
                }
            }
            Ok(())
        }
        NoteKind::DocRead => {
            if note.text.is_some()
                || note.citation_url.is_some()
                || note.extract_hash.is_some()
                || note.lease_expiry.is_some()
                || note.target_seq.is_some()
                || note.dispute_seq.is_some()
                || note.corroboration_seq.is_some()
                || note.signal.is_some()
                || note.iteration.is_some()
            {
                return Err("LEDGER_CORRUPT".to_string());
            }
            let Some(CoverageEvent::MarkRead {
                doc_id,
                revision,
                section_ids,
                mark_all,
            }) = note.coverage.as_ref()
            else {
                return Err("LEDGER_CORRUPT".to_string());
            };
            if *revision == 0
                || !doc_id.starts_with("doc_")
                || section_ids.len() > MAX_SECTIONS_PER_DOC
                || (!mark_all && section_ids.is_empty())
            {
                return Err("LEDGER_CORRUPT".to_string());
            }
            for sid in section_ids {
                if sid.is_empty()
                    || sid.len() > MAX_SECTION_ID_BYTES
                    || coverage_has_control_chars(sid)
                {
                    return Err("LEDGER_CORRUPT".to_string());
                }
            }
            Ok(())
        }
        _ => {
            if note.coverage.is_some() {
                return Err("LEDGER_CORRUPT".to_string());
            }
            Ok(())
        }
    }
}

/// Compact code-derived progress snapshot stored on `ITERATION` records.
/// Kept plain inside `ledger.rs` so standalone examples importing `ledger.rs`
/// stay self-contained.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IterationSnapshot {
    pub ledger_head_seq: u64,
    pub facts_total: usize,
    pub corroborated: usize,
    pub disputed: usize,
    pub resolved_disputes: usize,
    pub unverified: usize,
    pub unconfirmed: usize,
    pub active_claims: usize,
    pub docs_fully_read: usize,
    pub docs_verified: usize,
    pub signals_resolved: usize,
    pub signals_expired: usize,
    pub blocker_count: usize,
    pub open_questions_count: usize,
    pub converged: bool,
    pub snapshot_hash: String,
}

/// Strongly-typed iterative research control event stored in `Note::iteration`
/// inside the existing authenticated append-only `ledger.jsonl` chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum IterationEvent {
    #[serde(rename_all = "camelCase")]
    Open {
        iteration_id: String,
        iteration: u64,
        max_iterations: u64,
        budget_units: u64,
        max_no_progress: u64,
        budget_spend: u64,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        added_questions: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        carried_signal_seqs: Vec<u64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        critical_signal_seqs: Vec<u64>,
        prior_snapshot: IterationSnapshot,
    },
    #[serde(rename_all = "camelCase")]
    Assign {
        iteration_id: String,
        iteration: u64,
        scope_key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        question: Option<String>,
        budget_reserve: u64,
    },
    #[serde(rename_all = "camelCase")]
    Complete {
        iteration_id: String,
        iteration: u64,
        budget_spend: u64,
        progress_made: bool,
        no_progress_rounds: u64,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        resolved_questions: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stop_reason: Option<String>,
        post_snapshot: IterationSnapshot,
    },
    #[serde(rename_all = "camelCase")]
    Cancel {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        iteration_id: Option<String>,
        iteration: u64,
        post_snapshot: IterationSnapshot,
    },
}

pub const MAX_ITERATION_QUESTIONS: usize = 16;
pub const MAX_ITERATION_QUESTION_BYTES: usize = 256;

fn is_valid_iteration_id(id: &str) -> bool {
    id.len() >= 6 && id.starts_with("iter-") && id[5..].bytes().all(|b| b.is_ascii_digit())
}

fn is_hex16(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Structural integrity check for iteration control events on ledger
/// load/append so corrupted or smuggled payloads fail closed (`LEDGER_CORRUPT`).
pub fn validate_iteration_note(note: &Note) -> Result<(), String> {
    match note.kind {
        NoteKind::Iteration => {
            if note.citation_url.is_some()
                || note.extract_hash.is_some()
                || note.lease_expiry.is_some()
                || note.target_seq.is_some()
                || note.dispute_seq.is_some()
                || note.corroboration_seq.is_some()
                || note.signal.is_some()
                || note.coverage.is_some()
            {
                return Err("LEDGER_CORRUPT".to_string());
            }
            if note.text.as_ref().is_some_and(|t| t.len() > MAX_TEXT_BYTES) {
                return Err("LEDGER_CORRUPT".to_string());
            }
            let Some(event) = note.iteration.as_ref() else {
                return Err("LEDGER_CORRUPT".to_string());
            };
            match event {
                IterationEvent::Open {
                    iteration_id,
                    iteration,
                    max_iterations,
                    budget_units,
                    max_no_progress,
                    added_questions,
                    prior_snapshot,
                    ..
                } => {
                    if *iteration == 0
                        || *max_iterations == 0
                        || *budget_units == 0
                        || *max_no_progress == 0
                        || !is_valid_iteration_id(iteration_id)
                        || !is_hex16(&prior_snapshot.snapshot_hash)
                        || added_questions.len() > MAX_ITERATION_QUESTIONS
                        || added_questions.iter().any(|q| {
                            q.trim().is_empty()
                                || q.len() > MAX_ITERATION_QUESTION_BYTES
                                || coverage_has_control_chars(q)
                        })
                    {
                        return Err("LEDGER_CORRUPT".to_string());
                    }
                }
                IterationEvent::Assign {
                    iteration_id,
                    iteration,
                    scope_key,
                    question,
                    ..
                } => {
                    if *iteration == 0
                        || !is_valid_iteration_id(iteration_id)
                        || scope_key.is_empty()
                        || question.as_ref().is_some_and(|q| {
                            q.len() > MAX_ITERATION_QUESTION_BYTES || coverage_has_control_chars(q)
                        })
                    {
                        return Err("LEDGER_CORRUPT".to_string());
                    }
                }
                IterationEvent::Complete {
                    iteration_id,
                    iteration,
                    resolved_questions,
                    stop_reason,
                    post_snapshot,
                    ..
                } => {
                    if *iteration == 0
                        || !is_valid_iteration_id(iteration_id)
                        || !is_hex16(&post_snapshot.snapshot_hash)
                        || resolved_questions.len() > MAX_ITERATION_QUESTIONS
                        || stop_reason.as_deref().is_some_and(|s| {
                            !matches!(
                                s,
                                "CONVERGED"
                                    | "MAX_ITERATIONS_EXHAUSTED"
                                    | "BUDGET_EXHAUSTED"
                                    | "STAGNATION"
                            )
                        })
                    {
                        return Err("LEDGER_CORRUPT".to_string());
                    }
                }
                IterationEvent::Cancel {
                    iteration_id,
                    post_snapshot,
                    ..
                } => {
                    if !is_hex16(&post_snapshot.snapshot_hash)
                        || iteration_id
                            .as_deref()
                            .is_some_and(|id| !is_valid_iteration_id(id))
                        || note.text.as_deref().is_none_or(|t| t.trim().is_empty())
                    {
                        return Err("LEDGER_CORRUPT".to_string());
                    }
                }
            }
            Ok(())
        }
        _ => {
            if note.iteration.is_some() {
                return Err("LEDGER_CORRUPT".to_string());
            }
            Ok(())
        }
    }
}

/// Compact structured signal metadata carried optionally on `Note` for
/// `SIGNAL` and `SIGNAL_UPDATE` records. Kept plain inside `ledger.rs` so
/// standalone examples importing `ledger.rs` directly stay self-contained.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalData {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fact_refs: Vec<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_refs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dedup_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub seq: u64,
    pub ts: u64,
    pub kind: NoteKind,
    pub agent: String,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extract_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_expiry: Option<u64>,
    /// For CORROBORATE/DISPUTE/RESOLVE_DISPUTE: seq of the FACT note;
    /// for SIGNAL_UPDATE: seq of the SIGNAL note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_seq: Option<u64>,
    /// For RESOLVE_DISPUTE: seq of the DISPUTE note being explicitly resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispute_seq: Option<u64>,
    /// For RESOLVE_DISPUTE: seq of the independent verified CORROBORATE note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corroboration_seq: Option<u64>,
    /// Optional structured signal metadata for SIGNAL / SIGNAL_UPDATE records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<SignalData>,
    /// Strongly-typed Section 7 document coverage event (`DOC_REGISTER` /
    /// `DOC_READ`). Absent on all non-coverage notes so legacy and existing
    /// canonical chain bytes remain unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coverage: Option<CoverageEvent>,
    /// Strongly-typed iterative research control event (`ITERATION`).
    /// Absent on all non-iteration notes so existing canonical chain bytes
    /// remain unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iteration: Option<IterationEvent>,
    /// STATE-AUTH-01 chain link: previous record's MAC (or the
    /// genesis/legacy anchor for the first chained record).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev: Option<String>,
    /// STATE-AUTH-01 chain MAC over prev + this record's canonical
    /// bytes. Absent only on pre-chain (legacy) records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClaimConflict {
    pub holder: String,
    pub lease_expiry: u64,
}

/// Claim refusal: a real conflict (another holder) is distinct
/// from an invalid request (bad agent id / lease), which must
/// surface as an error, not as `claimed:false` in an ok body.
#[derive(Debug, Clone, PartialEq)]
pub enum ClaimError {
    Conflict(ClaimConflict),
    Invalid(String),
}

/// Registrable-host approximation: last two labels, or three under a
/// common second-level suffix (co.uk, com.au, ...). IPs and single-label
/// hosts (localhost) are returned as-is. This is a heuristic, not the
/// full public-suffix list; it errs toward treating subdomains of one
/// site as one source, which is the safe direction for independence.
pub fn registrable_host(host: &str) -> String {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.parse::<std::net::IpAddr>().is_ok() {
        return host;
    }
    let labels: Vec<&str> = host.split('.').filter(|l| !l.is_empty()).collect();
    if labels.len() <= 2 {
        return labels.join(".");
    }
    let second_level = ["co", "com", "org", "net", "ac", "gov", "edu"];
    if labels[labels.len() - 1].len() == 2 && second_level.contains(&labels[labels.len() - 2]) {
        return labels[labels.len() - 3..].join(".");
    }
    labels[labels.len() - 2..].join(".")
}

pub fn citation_host(url: &str) -> Option<String> {
    url::Url::parse(url)
        .ok()
        .and_then(|p| p.host_str().map(registrable_host))
}

/// Citation URL (http/https with host) + 64-hex extract hash.
/// ADV-20261220 (A11): userinfo citations
/// (`https://example.com@evil.example/`) and non-public hosts
/// (loopback, localhost, reserved `.invalid`) are not evidence —
/// they only look like a source. This is only the format half;
/// admission and the digest additionally require the pair to be
/// bound to a recorded extract (`Ledger::evidence_bound`).
pub(crate) fn public_citation_url_ok(u: &str) -> bool {
    url::Url::parse(u).is_ok_and(|p| {
        if !matches!(p.scheme(), "http" | "https")
            || !p.username().is_empty()
            || p.password().is_some()
        {
            return false;
        }
        let Some(host) = p.host_str() else {
            return false;
        };
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if host == "localhost"
            || host.ends_with(".localhost")
            || host.ends_with(".invalid")
            || host.ends_with(".local")
            || host.ends_with(".internal")
        {
            return false;
        }
        if let Ok(ip) = host.parse::<std::net::IpAddr>() {
            if ip.is_loopback() || ip.is_unspecified() {
                return false;
            }
            if let std::net::IpAddr::V4(v4) = ip {
                if v4.is_private() || v4.is_link_local() {
                    return false;
                }
            }
        }
        true
    })
}

pub fn evidence_ok(citation_url: Option<&str>, extract_hash: Option<&str>) -> bool {
    let citation_ok = citation_url.is_some_and(public_citation_url_ok);
    let hash_ok =
        extract_hash.is_some_and(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()));
    citation_ok && hash_ok
}

/// One extract Nexus itself fetched, recorded by the browser extract
/// op. `hash` is SHA-256 of the exact text returned to the agent, so
/// the evidence an agent cites is the evidence it actually saw.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractRecord {
    pub hash: String,
    pub url: String,
    pub ts: u64,
    pub bytes: usize,
    #[serde(default)]
    pub truncated: bool,
    /// STATE-AUTH-01 chain link; see Note::prev.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev: Option<String>,
    /// STATE-AUTH-01 chain MAC; see Note::mac.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<String>,
}

pub fn extract_hash(text: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

pub fn extract_registry_path() -> PathBuf {
    registry_path_for(&ledger_path())
}

/// The registry lives beside the ledger it vouches for, so a custom
/// ledger path (tests, alternate NEXUS_HOME) carries its own registry.
pub fn registry_path_for(ledger: &Path) -> PathBuf {
    match ledger.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join("extracts.jsonl"),
        _ => PathBuf::from("extracts.jsonl"),
    }
}

/// Load recorded extracts. A corrupt line fails closed
/// (`EXTRACT_REGISTRY_CORRUPT`): callers must treat every citation as
/// unbound rather than guess which records were real.
/// Canonical bytes a record's chain MAC covers: the record
/// serialized with its own `mac` absent (struct field order is
/// fixed, so this is deterministic across processes).
fn note_canonical(note: &Note) -> Vec<u8> {
    let mut c = note.clone();
    c.mac = None;
    serde_json::to_vec(&c).unwrap_or_default()
}

fn extract_canonical(record: &ExtractRecord) -> Vec<u8> {
    let mut c = record.clone();
    c.mac = None;
    serde_json::to_vec(&c).unwrap_or_default()
}

pub fn load_extracts(path: &Path) -> Result<Vec<ExtractRecord>, String> {
    Ok(load_extracts_with_head(path)?.0)
}

/// Load extracts and verify the STATE-AUTH-01 chain: an edited,
/// deleted, reordered, or hand-appended record is corrupt, so a
/// forged extract can never bind a FACT.
fn load_extracts_with_head(
    path: &Path,
) -> Result<(Vec<ExtractRecord>, crate::stateauth::ChainHead, Vec<String>), String> {
    match std::fs::symlink_metadata(path) {
        Ok(md) => {
            if md.file_type().is_symlink() || !md.is_file() {
                return Err("EXTRACT_REGISTRY_CORRUPT".to_string());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok((
                Vec::new(),
                crate::stateauth::ChainHead {
                    last_mac: None,
                    legacy_count: 0,
                    chained_count: 0,
                },
                Vec::new(),
            ))
        }
        Err(_) => return Err("EXTRACT_REGISTRY_CORRUPT".to_string()),
    }
    let raw = std::fs::read_to_string(path).map_err(|_| "EXTRACT_REGISTRY_CORRUPT".to_string())?;
    let mut records = Vec::new();
    let mut raw_lines: Vec<String> = Vec::new();
    for line in raw.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let record: ExtractRecord =
            serde_json::from_str(line).map_err(|_| "EXTRACT_REGISTRY_CORRUPT".to_string())?;
        if !evidence_ok(Some(&record.url), Some(&record.hash)) {
            return Err("EXTRACT_REGISTRY_CORRUPT".to_string());
        }
        raw_lines.push(line.to_string());
        records.push(record);
    }
    let entries: Vec<crate::stateauth::ChainEntry<'_>> = records
        .iter()
        .map(|r| crate::stateauth::ChainEntry {
            prev: r.prev.as_deref(),
            mac: r.mac.as_deref(),
            canonical: extract_canonical(r),
        })
        .collect();
    let key = crate::stateauth::load_state_key(&crate::stateauth::state_key_path_for(path))?;
    let head = crate::stateauth::verify_chain(key.as_deref(), "extracts", &raw_lines, &entries)
        .map_err(|_| "EXTRACT_REGISTRY_CORRUPT".to_string())?;
    Ok((records, head, raw_lines))
}

/// Record an extract the browser op just fetched and return its hash.
/// Only evidence-grade extracts are recorded: public http(s) URL (the
/// same shape a citation must have) and non-empty text. Anything else
/// is an error the caller surfaces as "not recorded" — the extract
/// itself still succeeds, it just cannot vouch for a FACT.
pub fn record_extract(
    registry: &Path,
    url: &str,
    text: &str,
    truncated: bool,
    now: u64,
) -> Result<String, String> {
    if text.trim().is_empty() {
        return Err("EXTRACT_NOT_RECORDABLE".to_string());
    }
    let hash = extract_hash(text);
    if !evidence_ok(Some(url), Some(&hash)) {
        return Err("EXTRACT_NOT_RECORDABLE".to_string());
    }
    use std::os::unix::io::AsRawFd;
    ensure_parent_private(registry)?;
    let lock_path = registry.with_extension("jsonl.lock");
    let lock_file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|_| "EXTRACT_REGISTRY_CORRUPT".to_string())?;
    std::fs::set_permissions(&lock_path, std::fs::Permissions::from_mode(0o600))
        .map_err(|_| "EXTRACT_REGISTRY_CORRUPT".to_string())?;
    // SAFETY: fd is valid for the lifetime of lock_file.
    if unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err("EXTRACT_REGISTRY_CORRUPT".to_string());
    }
    let result = (|| {
        let (existing, head, raw_lines) = load_extracts_with_head(registry)?;
        // Dedup: re-extracting identical content from the same URL is
        // the common case and must not grow the registry unboundedly.
        // A truncated record does not dedup a complete one.
        if existing
            .iter()
            .any(|r| r.hash == hash && r.url == url && (truncated || !r.truncated))
        {
            return Ok(hash.clone());
        }
        // STATE-AUTH-01: the record enters the HMAC chain; loading
        // above already refused to append onto a broken chain.
        let key = crate::stateauth::load_or_create_state_key(
            &crate::stateauth::state_key_path_for(registry),
        )?;
        let mut record = ExtractRecord {
            hash: hash.clone(),
            url: url.to_string(),
            ts: now,
            bytes: text.len(),
            truncated,
            prev: Some(crate::stateauth::next_prev(
                &key, "extracts", &raw_lines, &head,
            )),
            mac: None,
        };
        record.mac = Some(crate::stateauth::compute_mac(
            &key,
            record.prev.as_deref().unwrap_or_default(),
            &extract_canonical(&record),
        ));
        append_jsonl(registry, &record, "EXTRACT_REGISTRY_CORRUPT")?;
        Ok(hash.clone())
    })();
    unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_UN) };
    result
}

/// ADV-20261220 (A11): agent identity is a bounded ASCII id, not a
/// free-form string. Empty, whitespace-padded, control/zero-width
/// or lookalike-script names are refused at the door, and identity
/// comparisons are case-insensitive, so `ALICE` cannot corroborate
/// `alice`'s fact as an "independent" agent.
pub fn valid_agent_id(agent: &str) -> bool {
    !agent.is_empty()
        && agent.len() <= 64
        && agent
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && agent
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
}

pub(crate) fn same_agent(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// Shared validation for independent bound corroboration (used by digest and
/// explicit dispute resolution so read and write gates cannot drift).
pub(crate) fn corroboration_valid(ledger: &Ledger, corrob: &Note, fact: &Note) -> bool {
    corrob.kind == NoteKind::Corroborate
        && corrob.target_seq == Some(fact.seq)
        && fact.kind == NoteKind::Fact
        && !same_agent(&corrob.agent, &fact.agent)
        && corrob
            .extract_hash
            .as_deref()
            .map(str::to_ascii_lowercase)
            .as_deref()
            != fact
                .extract_hash
                .as_deref()
                .map(str::to_ascii_lowercase)
                .as_deref()
        && match (
            corrob.citation_url.as_deref().and_then(citation_host),
            fact.citation_url.as_deref().and_then(citation_host),
        ) {
            (Some(mine), Some(theirs)) => mine != theirs,
            _ => false,
        }
        && ledger.evidence_bound(
            corrob.citation_url.as_deref(),
            corrob.extract_hash.as_deref(),
        )
}

/// Shared validation for explicit evidence-bound dispute resolution.
pub(crate) fn dispute_resolution_valid(
    ledger: &Ledger,
    res: &Note,
    fact: &Note,
    dispute: &Note,
    corrob: &Note,
) -> bool {
    if res.kind != NoteKind::ResolveDispute
        || res.target_seq != Some(fact.seq)
        || res.dispute_seq != Some(dispute.seq)
        || res.corroboration_seq != Some(corrob.seq)
        || dispute.kind != NoteKind::Dispute
        || dispute.target_seq != Some(fact.seq)
        || res.seq <= dispute.seq
        || res.seq <= corrob.seq
    {
        return false;
    }
    if fact.kind != NoteKind::Fact
        || !ledger.evidence_bound(fact.citation_url.as_deref(), fact.extract_hash.as_deref())
        || res.text.as_deref().is_none_or(|t| t.trim().is_empty())
    {
        return false;
    }
    if !corroboration_valid(ledger, corrob, fact)
        || same_agent(&corrob.agent, &dispute.agent)
        || same_agent(&res.agent, &fact.agent)
        || same_agent(&res.agent, &dispute.agent)
        // RESOLVE-02: the corroborator does not also judge, and an
        // author's retraction stands.
        || same_agent(&res.agent, &corrob.agent)
        || same_agent(&dispute.agent, &fact.agent)
        || !ledger.evidence_bound(res.citation_url.as_deref(), res.extract_hash.as_deref())
    {
        return false;
    }
    let res_hash = res.extract_hash.as_deref().map(str::to_ascii_lowercase);
    if res_hash == corrob.extract_hash.as_deref().map(str::to_ascii_lowercase) {
        return false;
    }
    let fact_hash = fact.extract_hash.as_deref().map(str::to_ascii_lowercase);
    if res_hash == fact_hash {
        return false;
    }
    if let Some(disp_hash) = dispute.extract_hash.as_deref().map(str::to_ascii_lowercase) {
        if res_hash.as_deref() == Some(disp_hash.as_str()) {
            return false;
        }
    }
    matches!(
        (
            res.citation_url.as_deref().and_then(citation_host),
            fact.citation_url.as_deref().and_then(citation_host),
        ),
        (Some(mine), Some(theirs)) if mine != theirs
    )
}

/// Decode `%XX` only where XX is an RFC 3986 unreserved character
/// (A-Z a-z 0-9 - . _ ~): those encodings are never semantically
/// distinct, so `%70` and `p` must dedup. Reserved encodings
/// (`%2F` etc.) stay encoded — they can mean something else.
fn percent_decode_unreserved(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = if bytes[i] == b'%' && i + 2 < bytes.len() {
            match (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                (Some(hi), Some(lo)) => Some((hi, lo)),
                _ => None,
            }
        } else {
            None
        };
        if let Some((hi, lo)) = hex {
            let byte = (hi * 16 + lo) as u8;
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
                out.push(byte as char);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

/// Canonical dedup key: normalized URL (lowercase scheme/host, fragment
/// dropped, default port dropped, trailing slash dropped, query pairs
/// sorted) plus, when a question is given, a hash of the normalized
/// question — so the same page under a different question is a different
/// scope, and the same question with different casing/spacing is not.
pub fn scope_key(url: &str, question: Option<&str>) -> Result<String, String> {
    // Bounded scope: a 100k-char scope made one ledger line 100 KB
    // and widened every torn-write window (A12).
    if url.len() > 2048 || question.is_some_and(|q| q.len() > 512) {
        return Err("LEDGER_INVALID".to_string());
    }
    let parsed = url::Url::parse(url.trim()).map_err(|_| "LEDGER_INVALID".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err("LEDGER_INVALID".to_string());
    }
    // ADV-20261220 (A11 S7-S10): trailing-dot host, percent-encoded
    // unreserved characters and repeated slashes are the same
    // resource for claim dedup, not a second claimable scope.
    let host = parsed
        .host_str()
        .unwrap()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let mut key = format!("{}://{}", parsed.scheme(), host);
    if let Some(port) = parsed.port() {
        key.push_str(&format!(":{port}"));
    }
    let decoded_path = percent_decode_unreserved(parsed.path());
    let mut collapsed = String::with_capacity(decoded_path.len());
    let mut prev_slash = false;
    for ch in decoded_path.chars() {
        if ch == '/' {
            if prev_slash {
                continue;
            }
            prev_slash = true;
        } else {
            prev_slash = false;
        }
        collapsed.push(ch);
    }
    let path = collapsed.trim_end_matches('/');
    key.push_str(if path.is_empty() { "/" } else { path });
    if let Some(query) = parsed.query() {
        let decoded = percent_decode_unreserved(query);
        let mut pairs: Vec<&str> = decoded.split('&').filter(|p| !p.is_empty()).collect();
        pairs.sort_unstable();
        if !pairs.is_empty() {
            key.push('?');
            key.push_str(&pairs.join("&"));
        }
    }
    if let Some(q) = question {
        let normalized = q
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase();
        if !normalized.is_empty() {
            let digest = ring::digest::digest(&ring::digest::SHA256, normalized.as_bytes());
            let hex: String = digest.as_ref()[..8]
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            key.push('#');
            key.push_str(&hex);
        }
    }
    Ok(key)
}

#[derive(Debug, Default)]
pub struct Ledger {
    notes: Vec<Note>,
    claims: HashMap<String, (String, u64)>, // scope -> (agent, lease_expiry)
    extracts: Vec<ExtractRecord>,
    registry_corrupt: bool,
}

impl Ledger {
    pub fn from_notes(notes: Vec<Note>) -> Self {
        Self::from_notes_and_extracts(notes, Vec::new())
    }

    pub fn from_notes_and_extracts(notes: Vec<Note>, extracts: Vec<ExtractRecord>) -> Self {
        let mut ledger = Ledger {
            notes,
            claims: HashMap::new(),
            extracts,
            registry_corrupt: false,
        };
        for note in &ledger.notes {
            match note.kind {
                NoteKind::Claim => {
                    if let Some(expiry) = note.lease_expiry {
                        ledger
                            .claims
                            .insert(note.scope.clone(), (note.agent.clone(), expiry));
                    }
                }
                NoteKind::Release
                    if ledger
                        .claims
                        .get(&note.scope)
                        .is_some_and(|(agent, _)| same_agent(agent, &note.agent)) =>
                {
                    ledger.claims.remove(&note.scope);
                }
                _ => {}
            }
        }
        ledger
    }

    pub fn notes(&self) -> &[Note] {
        &self.notes
    }

    pub fn registry_corrupt(&self) -> bool {
        self.registry_corrupt
    }

    /// In-memory counterpart of the on-disk registry (tests, embedded
    /// use). Production registration goes through `record_extract`,
    /// called by the browser extract op — never by agent declaration.
    #[allow(dead_code)]
    pub fn add_extract(&mut self, record: ExtractRecord) {
        self.extracts.push(record);
    }

    /// Evidence binding: the citation+hash pair must match an extract
    /// Nexus itself recorded — same hash, same registrable host as the
    /// citation, and the recorded extract must be complete (a
    /// truncated extract vouches only for the part that was cut off
    /// unseen, so it vouches for nothing; re-extract with a larger
    /// maxBytes). Host-level, not exact-URL: redirects and canonical
    /// URLs make exact matching brittle, and the hash already pins
    /// the exact text.
    pub fn evidence_bound(&self, citation_url: Option<&str>, extract_hash: Option<&str>) -> bool {
        if self.registry_corrupt || !evidence_ok(citation_url, extract_hash) {
            return false;
        }
        let hash = extract_hash.unwrap().to_ascii_lowercase();
        let host = citation_host(citation_url.unwrap());
        self.extracts.iter().any(|r| {
            !r.truncated && r.hash.eq_ignore_ascii_case(&hash) && citation_host(&r.url) == host
        })
    }

    fn require_bound(
        &self,
        citation_url: Option<&str>,
        extract_hash: Option<&str>,
    ) -> Result<(), String> {
        if self.evidence_bound(citation_url, extract_hash) {
            Ok(())
        } else if self.registry_corrupt {
            Err("EXTRACT_REGISTRY_CORRUPT".to_string())
        } else {
            Err("LEDGER_EVIDENCE_UNBOUND".to_string())
        }
    }

    fn next_seq(&self) -> u64 {
        // max+1, not last+1: a reordered/corrupt tail must not make
        // the CLI reissue an existing seq (A12).
        self.notes
            .iter()
            .map(|n| n.seq)
            .max()
            .map(|m| m.saturating_add(1))
            .unwrap_or(1)
    }

    pub fn head_seq(&self) -> u64 {
        self.notes.iter().map(|n| n.seq).max().unwrap_or(0)
    }

    /// Atomic compare-and-set claim. Re-claiming your own scope renews the
    /// lease. An expired lease is reclaimable by anyone.
    pub fn claim(
        &mut self,
        agent: &str,
        scope: &str,
        lease_secs: u64,
        now: u64,
    ) -> Result<Note, ClaimError> {
        if !valid_agent_id(agent) {
            return Err(ClaimError::Invalid("LEDGER_INVALID".to_string()));
        }
        // No silent clamp: 0 and >24h leases are refused, not
        // quietly rewritten to 1 / 86400 (A11 S15/S16).
        if lease_secs == 0 || lease_secs > MAX_LEASE_SECS {
            return Err(ClaimError::Invalid("LEDGER_INVALID".to_string()));
        }
        if let Some((holder, expiry)) = self.claims.get(scope) {
            if *expiry > now && !same_agent(holder, agent) {
                return Err(ClaimError::Conflict(ClaimConflict {
                    holder: holder.clone(),
                    lease_expiry: *expiry,
                }));
            }
        }
        let lease = lease_secs;
        let expiry = now.saturating_add(lease);
        let note = Note {
            seq: self.next_seq(),
            ts: now,
            kind: NoteKind::Claim,
            agent: agent.to_string(),
            scope: scope.to_string(),
            text: None,
            citation_url: None,
            extract_hash: None,
            lease_expiry: Some(expiry),
            target_seq: None,
            dispute_seq: None,
            corroboration_seq: None,
            signal: None,
            coverage: None,
            iteration: None,
            prev: None,
            mac: None,
        };
        self.claims
            .insert(scope.to_string(), (agent.to_string(), expiry));
        self.notes.push(note.clone());
        Ok(note)
    }

    /// Only the holder can release; releasing frees the scope immediately.
    pub fn release(&mut self, agent: &str, scope: &str, now: u64) -> Result<Note, String> {
        if !valid_agent_id(agent) {
            return Err("LEDGER_INVALID".to_string());
        }
        match self.claims.get(scope) {
            Some((holder, _)) if same_agent(holder, agent) => {}
            _ => return Err("LEDGER_NOT_HOLDER".to_string()),
        }
        self.claims.remove(scope);
        let note = Note {
            seq: self.next_seq(),
            ts: now,
            kind: NoteKind::Release,
            agent: agent.to_string(),
            scope: scope.to_string(),
            text: None,
            citation_url: None,
            extract_hash: None,
            lease_expiry: None,
            target_seq: None,
            dispute_seq: None,
            corroboration_seq: None,
            signal: None,
            coverage: None,
            iteration: None,
            prev: None,
            mac: None,
        };
        self.notes.push(note.clone());
        Ok(note)
    }

    /// Append a typed note. FACT requires citation URL + 64-hex extract
    /// hash; CLAIM/RELEASE go through claim()/release(), not here.
    #[allow(clippy::too_many_arguments)]
    pub fn note(
        &mut self,
        kind: NoteKind,
        agent: &str,
        scope: &str,
        text: Option<&str>,
        citation_url: Option<&str>,
        extract_hash: Option<&str>,
        now: u64,
    ) -> Result<Note, String> {
        if matches!(
            kind,
            NoteKind::Claim
                | NoteKind::Release
                | NoteKind::Corroborate
                | NoteKind::Dispute
                | NoteKind::ResolveDispute
                | NoteKind::Signal
                | NoteKind::SignalUpdate
                | NoteKind::DocRegister
                | NoteKind::DocRead
                | NoteKind::Iteration
        ) {
            return Err("LEDGER_INVALID".to_string());
        }
        if !valid_agent_id(agent) {
            return Err("LEDGER_INVALID".to_string());
        }
        if text.is_some_and(|t| t.len() > MAX_TEXT_BYTES) {
            return Err("LEDGER_INVALID".to_string());
        }
        if kind == NoteKind::Fact {
            // A fact with no claim text is not a fact (A11 F5/F6).
            if text.is_none_or(|t| t.trim().is_empty()) {
                return Err("LEDGER_INVALID".to_string());
            }
            if !evidence_ok(citation_url, extract_hash) {
                return Err("LEDGER_FACT_UNVERIFIED".to_string());
            }
            // Invented citation+hash pairs are refused at the door:
            // the extract must be one Nexus recorded fetching.
            self.require_bound(citation_url, extract_hash)?;
        } else if citation_url.is_some() || extract_hash.is_some() {
            // Evidence fields, when present on any note, must be a
            // well-formed, recorded pair — no javascript: citations
            // in OBSERVED notes (A11 F7), no invented decoration.
            if !evidence_ok(citation_url, extract_hash) {
                return Err("LEDGER_FACT_UNVERIFIED".to_string());
            }
            self.require_bound(citation_url, extract_hash)?;
        }
        let note = Note {
            seq: self.next_seq(),
            ts: now,
            kind,
            agent: agent.to_string(),
            scope: scope.to_string(),
            text: text.map(str::to_string),
            citation_url: citation_url.map(str::to_string),
            extract_hash: extract_hash.map(|h| h.to_ascii_lowercase()),
            lease_expiry: None,
            target_seq: None,
            dispute_seq: None,
            corroboration_seq: None,
            signal: None,
            coverage: None,
            iteration: None,
            prev: None,
            mac: None,
        };
        self.notes.push(note.clone());
        Ok(note)
    }

    /// Append a validated strongly-typed document coverage event under the
    /// same ledger seq space and HMAC chain. Freeform `note()` refuses these
    /// kinds so agents cannot spoof coverage events via text notes.
    pub(crate) fn push_coverage_event(
        &mut self,
        kind: NoteKind,
        agent: &str,
        scope: &str,
        event: CoverageEvent,
        now: u64,
    ) -> Result<Note, String> {
        if !matches!(kind, NoteKind::DocRegister | NoteKind::DocRead) {
            return Err("LEDGER_INVALID".to_string());
        }
        if !valid_agent_id(agent) {
            return Err("LEDGER_INVALID".to_string());
        }
        let note = Note {
            seq: self.next_seq(),
            ts: now,
            kind,
            agent: agent.to_string(),
            scope: scope.to_string(),
            text: None,
            citation_url: None,
            extract_hash: None,
            lease_expiry: None,
            target_seq: None,
            dispute_seq: None,
            corroboration_seq: None,
            signal: None,
            coverage: Some(event),
            iteration: None,
            prev: None,
            mac: None,
        };
        validate_coverage_note(&note)?;
        self.notes.push(note.clone());
        Ok(note)
    }

    /// Append a validated strongly-typed iterative research control event
    /// under the same ledger seq space and HMAC chain. Freeform `note()`
    /// refuses `NoteKind::Iteration`.
    pub(crate) fn push_iteration_event(
        &mut self,
        agent: &str,
        scope: &str,
        text: Option<&str>,
        event: IterationEvent,
        now: u64,
    ) -> Result<Note, String> {
        if !valid_agent_id(agent) {
            return Err("LEDGER_INVALID".to_string());
        }
        let note = Note {
            seq: self.next_seq(),
            ts: now,
            kind: NoteKind::Iteration,
            agent: agent.to_string(),
            scope: scope.to_string(),
            text: text.map(str::to_string),
            citation_url: None,
            extract_hash: None,
            lease_expiry: None,
            target_seq: None,
            dispute_seq: None,
            corroboration_seq: None,
            signal: None,
            coverage: None,
            iteration: Some(event),
            prev: None,
            mac: None,
        };
        validate_iteration_note(&note)?;
        self.notes.push(note.clone());
        Ok(note)
    }

    fn fact_target(&self, target_seq: u64) -> Result<Note, String> {
        self.notes
            .iter()
            .find(|n| n.seq == target_seq && n.kind == NoteKind::Fact)
            .cloned()
            .ok_or_else(|| "RESEARCH_TARGET_INVALID".to_string())
    }

    fn already_judged(&self, kind: NoteKind, agent: &str, target_seq: u64) -> bool {
        self.notes.iter().any(|n| {
            n.kind == kind && same_agent(&n.agent, agent) && n.target_seq == Some(target_seq)
        })
    }

    /// True while a dispute by `agent` on this fact is still unresolved.
    fn has_open_dispute(&self, agent: &str, fact: &Note) -> bool {
        self.notes.iter().any(|d| {
            d.kind == NoteKind::Dispute
                && d.target_seq == Some(fact.seq)
                && same_agent(&d.agent, agent)
                && !self.notes.iter().any(|res| {
                    res.kind == NoteKind::ResolveDispute
                        && res.dispute_seq == Some(d.seq)
                        && self
                            .notes
                            .iter()
                            .find(|c| Some(c.seq) == res.corroboration_seq)
                            .is_some_and(|c| dispute_resolution_valid(self, res, fact, d, c))
                })
        })
    }

    /// RESEARCH-01: confirm another agent's FACT with evidence from a
    /// different registrable host. Self-confirmation, same-source
    /// echoes, evidence-free votes and repeat votes are all refused —
    /// independence is enforced here, not requested in a prompt.
    pub fn corroborate(
        &mut self,
        agent: &str,
        target_seq: u64,
        citation_url: Option<&str>,
        extract_hash: Option<&str>,
        text: Option<&str>,
        now: u64,
    ) -> Result<Note, String> {
        if !valid_agent_id(agent) {
            return Err("LEDGER_INVALID".to_string());
        }
        let fact = self.fact_target(target_seq)?;
        if same_agent(&fact.agent, agent) {
            return Err("RESEARCH_SELF_CORROBORATION".to_string());
        }
        if !evidence_ok(citation_url, extract_hash) {
            return Err("LEDGER_FACT_UNVERIFIED".to_string());
        }
        // Same extract hash as the FACT is an echo of the same
        // extract, whatever host it is dressed in (A11 K8).
        if extract_hash.map(|h| h.to_ascii_lowercase()).as_deref() == fact.extract_hash.as_deref() {
            return Err("RESEARCH_NOT_INDEPENDENT".to_string());
        }
        let mine = citation_host(citation_url.unwrap());
        let theirs = fact.citation_url.as_deref().and_then(citation_host);
        if mine.is_none() || mine == theirs {
            return Err("RESEARCH_NOT_INDEPENDENT".to_string());
        }
        // The corroborating extract must also be one Nexus recorded;
        // a second invented citation cannot launder the first.
        self.require_bound(citation_url, extract_hash)?;
        if self.already_judged(NoteKind::Corroborate, agent, target_seq) {
            return Err("RESEARCH_DUPLICATE".to_string());
        }
        if text.is_some_and(|t| t.len() > MAX_TEXT_BYTES) {
            return Err("LEDGER_INVALID".to_string());
        }
        let note = Note {
            seq: self.next_seq(),
            ts: now,
            kind: NoteKind::Corroborate,
            agent: agent.to_string(),
            scope: fact.scope.clone(),
            text: text.map(str::to_string),
            citation_url: citation_url.map(str::to_string),
            extract_hash: extract_hash.map(|h| h.to_ascii_lowercase()),
            lease_expiry: None,
            target_seq: Some(target_seq),
            dispute_seq: None,
            corroboration_seq: None,
            signal: None,
            coverage: None,
            iteration: None,
            prev: None,
            mac: None,
        };
        self.notes.push(note.clone());
        Ok(note)
    }

    /// RESEARCH-01: dispute a FACT. A reason is mandatory; citation +
    /// hash are optional counter-evidence but must come as a pair.
    /// The author disputing their own fact is a retraction and counts.
    pub fn dispute(
        &mut self,
        agent: &str,
        target_seq: u64,
        text: Option<&str>,
        citation_url: Option<&str>,
        extract_hash: Option<&str>,
        now: u64,
    ) -> Result<Note, String> {
        if !valid_agent_id(agent) {
            return Err("LEDGER_INVALID".to_string());
        }
        let fact = self.fact_target(target_seq)?;
        let reason = text.map(str::trim).filter(|t| !t.is_empty());
        if reason.is_none() || reason.is_some_and(|t| t.len() > MAX_TEXT_BYTES) {
            return Err("RESEARCH_INVALID".to_string());
        }
        if citation_url.is_some() || extract_hash.is_some() {
            // Counter-evidence is optional, but when presented it
            // must be a recorded extract, not invented decoration.
            if !evidence_ok(citation_url, extract_hash) {
                return Err("LEDGER_FACT_UNVERIFIED".to_string());
            }
            self.require_bound(citation_url, extract_hash)?;
        }
        if self.has_open_dispute(agent, &fact) {
            return Err("RESEARCH_DUPLICATE".to_string());
        }
        let note = Note {
            seq: self.next_seq(),
            ts: now,
            kind: NoteKind::Dispute,
            agent: agent.to_string(),
            scope: fact.scope.clone(),
            text: reason.map(str::to_string),
            citation_url: citation_url.map(str::to_string),
            extract_hash: extract_hash.map(|h| h.to_ascii_lowercase()),
            lease_expiry: None,
            target_seq: Some(target_seq),
            dispute_seq: None,
            corroboration_seq: None,
            signal: None,
            coverage: None,
            iteration: None,
            prev: None,
            mac: None,
        };
        self.notes.push(note.clone());
        Ok(note)
    }

    /// Explicitly resolve one specific DISPUTE on a bound FACT using bound
    /// independent resolution evidence plus an existing independent verified
    /// CORROBORATE note. Preserves the original dispute in the append-only
    /// audit history; never deletes or overwrites history.
    #[allow(clippy::too_many_arguments)]
    pub fn resolve_dispute(
        &mut self,
        agent: &str,
        target_seq: u64,
        dispute_seq: u64,
        corroboration_seq: u64,
        text: Option<&str>,
        citation_url: Option<&str>,
        extract_hash: Option<&str>,
        now: u64,
    ) -> Result<Note, String> {
        if !valid_agent_id(agent) {
            return Err("LEDGER_INVALID".to_string());
        }
        let fact = self.fact_target(target_seq)?;
        self.require_bound(fact.citation_url.as_deref(), fact.extract_hash.as_deref())?;
        let dispute = self
            .notes
            .iter()
            .find(|n| {
                n.seq == dispute_seq
                    && n.kind == NoteKind::Dispute
                    && n.target_seq == Some(target_seq)
            })
            .cloned()
            .ok_or_else(|| "RESEARCH_DISPUTE_INVALID".to_string())?;
        let corrob = self
            .notes
            .iter()
            .find(|n| {
                n.seq == corroboration_seq
                    && n.kind == NoteKind::Corroborate
                    && n.target_seq == Some(target_seq)
            })
            .cloned()
            .ok_or_else(|| "RESEARCH_CORROBORATION_REQUIRED".to_string())?;
        if !corroboration_valid(self, &corrob, &fact) || same_agent(&corrob.agent, &dispute.agent) {
            return Err("RESEARCH_CORROBORATION_REQUIRED".to_string());
        }
        if self.notes.iter().any(|n| {
            n.kind == NoteKind::ResolveDispute
                && n.target_seq == Some(target_seq)
                && n.dispute_seq == Some(dispute_seq)
        }) {
            let notes_by_seq: HashMap<u64, &Note> = self.notes.iter().map(|n| (n.seq, n)).collect();
            let already_resolved = self.notes.iter().any(|n| {
                n.kind == NoteKind::ResolveDispute
                    && n.dispute_seq == Some(dispute_seq)
                    && n.corroboration_seq
                        .and_then(|c| notes_by_seq.get(&c).copied())
                        .is_some_and(|cn| dispute_resolution_valid(self, n, &fact, &dispute, cn))
            });
            if already_resolved {
                return Err("RESEARCH_DUPLICATE".to_string());
            }
        }
        let reason = text.map(str::trim).filter(|t| !t.is_empty());
        if reason.is_none() || reason.is_some_and(|t| t.len() > MAX_TEXT_BYTES) {
            return Err("RESEARCH_INVALID".to_string());
        }
        if same_agent(agent, &fact.agent)
            || same_agent(agent, &dispute.agent)
            || same_agent(agent, &corrob.agent)
            || same_agent(&dispute.agent, &fact.agent)
        {
            return Err("RESEARCH_NOT_INDEPENDENT".to_string());
        }
        if !evidence_ok(citation_url, extract_hash) {
            return Err("LEDGER_FACT_UNVERIFIED".to_string());
        }
        self.require_bound(citation_url, extract_hash)?;
        let res_hash = extract_hash.map(|h| h.to_ascii_lowercase());
        if res_hash.as_deref() == fact.extract_hash.as_deref()
            || res_hash.as_deref() == corrob.extract_hash.as_deref()
        {
            return Err("RESEARCH_NOT_INDEPENDENT".to_string());
        }
        if let Some(disp_hash) = dispute.extract_hash.as_deref() {
            if res_hash.as_deref() == Some(disp_hash) {
                return Err("RESEARCH_NOT_INDEPENDENT".to_string());
            }
        }
        let mine = citation_host(citation_url.unwrap());
        let theirs = fact.citation_url.as_deref().and_then(citation_host);
        if mine.is_none() || mine == theirs {
            return Err("RESEARCH_NOT_INDEPENDENT".to_string());
        }
        let note = Note {
            seq: self.next_seq(),
            ts: now,
            kind: NoteKind::ResolveDispute,
            agent: agent.to_string(),
            scope: fact.scope.clone(),
            text: reason.map(str::to_string),
            citation_url: citation_url.map(str::to_string),
            extract_hash: res_hash,
            lease_expiry: None,
            target_seq: Some(target_seq),
            dispute_seq: Some(dispute_seq),
            corroboration_seq: Some(corroboration_seq),
            signal: None,
            coverage: None,
            iteration: None,
            prev: None,
            mac: None,
        };
        self.notes.push(note.clone());
        Ok(note)
    }

    /// Only notes after `since_seq` — agents never re-read the whole board.
    pub fn delta(&self, since_seq: u64) -> Vec<Note> {
        self.notes()
            .iter()
            .filter(|n| n.seq > since_seq)
            .cloned()
            .collect()
    }

    pub fn search(&self, query: &str) -> Vec<Note> {
        let q = query.to_ascii_lowercase();
        self.notes()
            .iter()
            .filter(|n| {
                n.agent.to_ascii_lowercase().contains(&q)
                    || n.scope.to_ascii_lowercase().contains(&q)
                    || n.text
                        .as_deref()
                        .is_some_and(|t| t.to_ascii_lowercase().contains(&q))
            })
            .cloned()
            .collect()
    }

    /// Live claims right now — what an agent checks before picking work.
    pub fn active_claims(&self, now: u64) -> Vec<(String, String, u64)> {
        let mut out: Vec<(String, String, u64)> = self
            .claims
            .keys()
            .filter_map(|scope| {
                self.holder(scope, now)
                    .map(|(agent, expiry)| (scope.clone(), agent, expiry))
            })
            .collect();
        out.sort();
        out
    }

    pub fn holder(&self, scope: &str, now: u64) -> Option<(String, u64)> {
        self.claims
            .get(scope)
            .filter(|(_, expiry)| *expiry > now)
            .cloned()
    }
}

pub fn ledger_path() -> PathBuf {
    if let Ok(home) = std::env::var("NEXUS_HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join("ledger.jsonl");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join(".nexus").join("ledger.jsonl")
}

/// Load notes from JSONL. A corrupt line fails closed: the ledger is
/// never silently truncated or reset.
pub fn load_notes(path: &Path) -> Result<Vec<Note>, String> {
    Ok(load_notes_with_head(path)?.0)
}

/// Load notes and verify the STATE-AUTH-01 chain: an edited,
/// deleted, reordered, or hand-appended note fails closed, so
/// ledger history cannot be rewritten silently.
fn load_notes_with_head(
    path: &Path,
) -> Result<(Vec<Note>, crate::stateauth::ChainHead, Vec<String>), String> {
    match std::fs::symlink_metadata(path) {
        Ok(md) => {
            if md.file_type().is_symlink() || !md.is_file() {
                return Err("LEDGER_CORRUPT".to_string());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok((
                Vec::new(),
                crate::stateauth::ChainHead {
                    last_mac: None,
                    legacy_count: 0,
                    chained_count: 0,
                },
                Vec::new(),
            ))
        }
        Err(_) => return Err("LEDGER_CORRUPT".to_string()),
    }
    let raw = std::fs::read_to_string(path).map_err(|_| "LEDGER_CORRUPT".to_string())?;
    let mut notes: Vec<Note> = Vec::new();
    let mut raw_lines: Vec<String> = Vec::new();
    for line in raw.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let note: Note = serde_json::from_str(line).map_err(|_| "LEDGER_CORRUPT".to_string())?;
        // Seq must strictly increase: duplicate/regressed seq makes
        // delta cursors lie (A12).
        if notes.last().is_some_and(|prev: &Note| note.seq <= prev.seq) {
            return Err("LEDGER_CORRUPT".to_string());
        }
        validate_coverage_note(&note)?;
        validate_iteration_note(&note)?;
        raw_lines.push(line.to_string());
        notes.push(note);
    }
    let entries: Vec<crate::stateauth::ChainEntry<'_>> = notes
        .iter()
        .map(|n| crate::stateauth::ChainEntry {
            prev: n.prev.as_deref(),
            mac: n.mac.as_deref(),
            canonical: note_canonical(n),
        })
        .collect();
    let key = crate::stateauth::load_state_key(&crate::stateauth::state_key_path_for(path))?;
    let head = crate::stateauth::verify_chain(key.as_deref(), "ledger", &raw_lines, &entries)
        .map_err(|_| "LEDGER_CORRUPT".to_string())?;
    Ok((notes, head, raw_lines))
}

/// Append one note as a JSON line and fsync before returning.
fn ensure_parent_private(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            match std::fs::symlink_metadata(parent) {
                Ok(md) if md.file_type().is_symlink() || !md.is_dir() => {
                    return Err("LEDGER_CORRUPT".to_string())
                }
                Ok(_) => {}
                Err(_) => {
                    std::fs::create_dir_all(parent).map_err(|_| "LEDGER_CORRUPT".to_string())?
                }
            }
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
                .map_err(|_| "LEDGER_CORRUPT".to_string())?;
        }
    }
    Ok(())
}

/// Append a note into the STATE-AUTH-01 chain. The existing chain
/// is verified first: appending onto a broken chain is refused,
/// so corruption can never be papered over by new valid records.
/// Returns the note as stored (with its chain fields).
pub fn append_note(path: &Path, note: &Note) -> Result<Note, String> {
    ensure_parent_private(path)?;
    let key =
        crate::stateauth::load_or_create_state_key(&crate::stateauth::state_key_path_for(path))?;
    let (_notes, head, raw_lines) = load_notes_with_head(path)?;
    let mut chained = note.clone();
    chained.prev = Some(crate::stateauth::next_prev(
        &key, "ledger", &raw_lines, &head,
    ));
    chained.mac = None;
    chained.mac = Some(crate::stateauth::compute_mac(
        &key,
        chained.prev.as_deref().unwrap_or_default(),
        &note_canonical(&chained),
    ));
    append_jsonl(path, &chained, "LEDGER_CORRUPT")?;
    Ok(chained)
}

/// Chain head of one state file, for `ledger anchor`: an operator
/// can pin `head_mac` outside the machine; after pinning, even a
/// key-holder chain recompute is detectable.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileAnchor {
    pub records: usize,
    pub legacy_records: usize,
    pub chained_records: usize,
    pub head_mac: Option<String>,
}

/// Anchors for the ledger and its extract registry. Either file
/// failing chain verification is an error: an anchor must never
/// vouch for a broken chain.
pub fn anchor_for(ledger: &Path) -> Result<(FileAnchor, FileAnchor), String> {
    let (notes, lhead, _raw) = load_notes_with_head(ledger)?;
    let registry = registry_path_for(ledger);
    let (extracts, ehead, _raw) = load_extracts_with_head(&registry)?;
    Ok((
        FileAnchor {
            records: notes.len(),
            legacy_records: lhead.legacy_count,
            chained_records: lhead.chained_count,
            head_mac: lhead.last_mac,
        },
        FileAnchor {
            records: extracts.len(),
            legacy_records: ehead.legacy_count,
            chained_records: ehead.chained_count,
            head_mac: ehead.last_mac,
        },
    ))
}

/// Append one JSONL record and fsync before returning. Shared by the
/// ledger and the extract registry so both get the same torn-write
/// protection.
fn append_jsonl<T>(path: &Path, record: &T, corrupt: &str) -> Result<(), String>
where
    T: Serialize + serde::de::DeserializeOwned,
{
    use std::io::{Read, Seek, SeekFrom, Write};
    let corrupt = || corrupt.to_string();
    ensure_parent_private(path).map_err(|_| corrupt())?;
    if let Ok(md) = std::fs::symlink_metadata(path) {
        if md.file_type().is_symlink() {
            return Err(corrupt());
        }
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)
        .map_err(|_| corrupt())?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|_| corrupt())?;
    // ADV-20261220 (A12): writeln! issued two writes (line, then
    // "\n"); a kill between them left complete JSON with no
    // newline, and the next append concatenated onto it — acking
    // the note that bricked the whole ledger. Now: inspect the
    // tail first. A complete-JSON tail gets its missing newline
    // in the same single write as the new line; a partial tail
    // refuses the append instead of acking into corruption.
    let len = file.metadata().map_err(|_| corrupt())?.len();
    let mut prefix = "";
    if len > 0 {
        let mut tail = vec![0u8; len.min(65_536) as usize];
        file.seek(SeekFrom::Start(len - tail.len() as u64))
            .and_then(|_| file.read_exact(&mut tail))
            .map_err(|_| corrupt())?;
        if tail.last() != Some(&b'\n') {
            let last_line_start = tail
                .iter()
                .rposition(|b| *b == b'\n')
                .map(|i| i + 1)
                .unwrap_or(0);
            let last_line = &tail[last_line_start..];
            if serde_json::from_slice::<T>(last_line).is_err() {
                return Err(corrupt());
            }
            prefix = "\n";
        }
    }
    let line = serde_json::to_string(record).map_err(|_| corrupt())?;
    let payload = format!("{prefix}{line}\n");
    file.write_all(payload.as_bytes()).map_err(|_| corrupt())?;
    file.sync_all().map_err(|_| corrupt())?;
    Ok(())
}

/// Load the ledger together with its extract registry. A corrupt
/// ledger fails closed; a corrupt registry does not brick claims or
/// reads, but marks every citation unbound (FACT admission and digest
/// readiness fail closed) until the registry is repaired.
pub fn load_ledger(path: &Path) -> Result<Ledger, String> {
    let notes = load_notes(path)?;
    match load_extracts(&registry_path_for(path)) {
        Ok(extracts) => Ok(Ledger::from_notes_and_extracts(notes, extracts)),
        Err(_) => {
            let mut ledger = Ledger::from_notes(notes);
            ledger.registry_corrupt = true;
            Ok(ledger)
        }
    }
}

/// Run `f` against the on-disk ledger under an exclusive flock, appending
/// any note `f` produced. This is what makes claim CAS atomic across
/// CLI processes, not just threads.
pub fn with_locked_ledger<T>(
    path: &Path,
    f: impl FnOnce(&mut Ledger) -> Result<(T, Option<Note>), String>,
) -> Result<T, String> {
    use std::os::unix::io::AsRawFd;
    ensure_parent_private(path)?;
    let lock_path = path.with_extension("jsonl.lock");
    let lock_file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|_| "LEDGER_CORRUPT".to_string())?;
    std::fs::set_permissions(&lock_path, std::fs::Permissions::from_mode(0o600))
        .map_err(|_| "LEDGER_CORRUPT".to_string())?;
    // SAFETY: fd is valid for the lifetime of lock_file; flock blocks
    // until the exclusive lock is held and releases on close.
    if unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err("LEDGER_CORRUPT".to_string());
    }
    let result = (|| {
        let mut ledger = load_ledger(path)?;
        let (value, note) = f(&mut ledger)?;
        if let Some(note) = note {
            let _stored = append_note(path, &note)?;
        }
        Ok(value)
    })();
    unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_UN) };
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn extract_record(hash: &str, url: &str) -> ExtractRecord {
        ExtractRecord {
            hash: hash.to_string(),
            url: url.to_string(),
            ts: 1,
            bytes: 10,
            truncated: false,
            prev: None,
            mac: None,
        }
    }

    /// Ledger whose registry contains the given (hash, url) extracts,
    /// as if the extract op had fetched them.
    fn ledger_with_extracts(pairs: &[(&str, &str)]) -> Ledger {
        let mut l = Ledger::default();
        for (hash, url) in pairs {
            l.add_extract(extract_record(hash, url));
        }
        l
    }

    /// alice posts a fact, `disputer` disputes it, bob corroborates it.
    fn disputed_fact(disputer: &str) -> (Ledger, u64, u64, u64) {
        let mut l = ledger_with_extracts(&[
            (HASH, "https://example.com/a"),
            (&"b".repeat(64), "https://other.org/x"),
            (&"c".repeat(64), "https://third.net/y"),
        ]);
        let url = "https://example.com/a";
        let scope = scope_key(url, None).unwrap();
        let fact = l
            .note(
                NoteKind::Fact,
                "alice",
                &scope,
                Some("claim"),
                Some(url),
                Some(HASH),
                1,
            )
            .unwrap();
        let dispute = l
            .dispute(disputer, fact.seq, Some("wrong"), None, None, 2)
            .unwrap();
        let corrob = l
            .corroborate(
                "bob",
                fact.seq,
                Some("https://other.org/x"),
                Some(&"b".repeat(64)),
                None,
                3,
            )
            .unwrap();
        (l, fact.seq, dispute.seq, corrob.seq)
    }

    fn resolve(
        l: &mut Ledger,
        who: &str,
        f: u64,
        d: u64,
        c: u64,
        url: &str,
        h: &str,
    ) -> Result<Note, String> {
        l.resolve_dispute(
            who,
            f,
            d,
            c,
            Some("checked"),
            Some(url),
            Some(&h.repeat(64)),
            4,
        )
    }

    #[test]
    fn corroborator_cannot_also_resolve_the_dispute() {
        let (mut l, f, d, c) = disputed_fact("carol");
        assert_eq!(
            resolve(&mut l, "bob", f, d, c, "https://third.net/y", "c").unwrap_err(),
            "RESEARCH_NOT_INDEPENDENT"
        );
    }

    #[test]
    fn corroborating_extract_cannot_be_reused_to_resolve() {
        let (mut l, f, d, c) = disputed_fact("carol");
        assert_eq!(
            resolve(&mut l, "dave", f, d, c, "https://other.org/x", "b").unwrap_err(),
            "RESEARCH_NOT_INDEPENDENT"
        );
        assert!(resolve(&mut l, "dave", f, d, c, "https://third.net/y", "c").is_ok());
    }

    #[test]
    fn nobody_can_overturn_an_authors_retraction() {
        let (mut l, f, d, c) = disputed_fact("alice");
        assert_eq!(
            resolve(&mut l, "dave", f, d, c, "https://third.net/y", "c").unwrap_err(),
            "RESEARCH_NOT_INDEPENDENT"
        );
    }

    #[test]
    fn disputer_can_dispute_again_after_a_resolution() {
        let (mut l, f, d, c) = disputed_fact("carol");
        assert_eq!(
            l.dispute("carol", f, Some("still wrong"), None, None, 4)
                .unwrap_err(),
            "RESEARCH_DUPLICATE"
        );
        resolve(&mut l, "dave", f, d, c, "https://third.net/y", "c").unwrap();
        assert!(l
            .dispute("carol", f, Some("new proof"), None, None, 5)
            .is_ok());
    }

    #[test]
    fn scope_key_canonicalizes_url_and_question() {
        let a = scope_key(
            "HTTPS://Example.COM:443/page/?b=2&a=1#frag",
            Some("What  is X?"),
        )
        .unwrap();
        let b = scope_key("https://example.com/page?a=1&b=2", Some("what is x?")).unwrap();
        assert_eq!(a, b);
        let c = scope_key(
            "https://example.com/page?a=1&b=2",
            Some("different question"),
        )
        .unwrap();
        assert_ne!(a, c);
        assert!(scope_key("not a url", None).is_err());
        assert!(scope_key("ftp://example.com/x", None).is_err());
    }

    #[test]
    fn duplicate_claim_rejected_with_holder_info() {
        let mut l = Ledger::default();
        let scope = scope_key("https://example.com/a", Some("q")).unwrap();
        l.claim("agent-1", &scope, 900, 1000).unwrap();
        let err = l.claim("agent-2", &scope, 900, 1001).unwrap_err();
        assert_eq!(
            err,
            ClaimError::Conflict(ClaimConflict {
                holder: "agent-1".into(),
                lease_expiry: 1900
            })
        );
        // Holder renewing its own lease is fine.
        l.claim("agent-1", &scope, 900, 1500).unwrap();
        assert_eq!(l.holder(&scope, 1500), Some(("agent-1".into(), 2400)));
    }

    #[test]
    fn expired_lease_reclaimable_and_release_frees_scope() {
        let mut l = Ledger::default();
        let scope = scope_key("https://example.com/a", None).unwrap();
        l.claim("agent-1", &scope, 60, 1000).unwrap();
        assert!(l.claim("agent-2", &scope, 60, 1059).is_err());
        l.claim("agent-2", &scope, 60, 1060).unwrap();
        // Non-holder cannot release.
        assert!(l.release("agent-1", &scope, 1061).is_err());
        l.release("agent-2", &scope, 1061).unwrap();
        assert_eq!(l.holder(&scope, 1061), None);
        l.claim("agent-3", &scope, 60, 1062).unwrap();
    }

    #[test]
    fn fact_requires_citation_and_hash() {
        let mut l = ledger_with_extracts(&[(HASH, "https://example.com/a")]);
        let scope = scope_key("https://example.com/a", None).unwrap();
        assert!(l
            .note(NoteKind::Fact, "a", &scope, Some("x"), None, Some(HASH), 1)
            .is_err());
        assert!(l
            .note(
                NoteKind::Fact,
                "a",
                &scope,
                Some("x"),
                Some("https://example.com/a"),
                None,
                1
            )
            .is_err());
        assert!(l
            .note(
                NoteKind::Fact,
                "a",
                &scope,
                Some("x"),
                Some("https://example.com/a"),
                Some("short"),
                1
            )
            .is_err());
        l.note(
            NoteKind::Fact,
            "a",
            &scope,
            Some("x"),
            Some("https://example.com/a"),
            Some(HASH),
            1,
        )
        .unwrap();
        // FAIL/OBSERVED/RESULT need no citation; CLAIM via note() refused.
        l.note(NoteKind::Fail, "a", &scope, Some("paywall"), None, None, 2)
            .unwrap();
        assert!(l
            .note(NoteKind::Claim, "a", &scope, None, None, None, 3)
            .is_err());
    }

    #[test]
    fn delta_returns_only_new_notes_and_search_matches() {
        let mut l = Ledger::default();
        let scope = scope_key("https://example.com/a", None).unwrap();
        l.claim("agent-1", &scope, 900, 100).unwrap();
        l.note(
            NoteKind::Fail,
            "agent-1",
            &scope,
            Some("Paywall hit"),
            None,
            None,
            101,
        )
        .unwrap();
        let all = l.delta(0);
        assert_eq!(all.len(), 2);
        let new = l.delta(all[0].seq);
        assert_eq!(new.len(), 1);
        assert_eq!(new[0].kind, NoteKind::Fail);
        assert_eq!(l.delta(new[0].seq).len(), 0);
        assert_eq!(l.search("paywall").len(), 1);
        assert_eq!(l.search("agent-1").len(), 2);
        assert_eq!(l.search("nope").len(), 0);
    }

    #[test]
    fn concurrent_claims_exactly_one_wins() {
        let ledger = Arc::new(Mutex::new(Ledger::default()));
        let scope = scope_key("https://example.com/race", Some("q")).unwrap();
        let mut handles = Vec::new();
        for i in 0..32 {
            let ledger = Arc::clone(&ledger);
            let scope = scope.clone();
            handles.push(std::thread::spawn(move || {
                ledger
                    .lock()
                    .unwrap()
                    .claim(&format!("agent-{i}"), &scope, 900, 1000)
                    .is_ok()
            }));
        }
        let wins = handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .filter(|w| *w)
            .count();
        assert_eq!(wins, 1);
    }

    #[test]
    fn jsonl_roundtrip_rebuilds_claims_and_corrupt_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.jsonl");
        let scope = scope_key("https://example.com/a", None).unwrap();
        let mut l = Ledger::default();
        let n1 = l.claim("agent-1", &scope, 900, 1000).unwrap();
        append_note(&path, &n1).unwrap();
        let loaded = Ledger::from_notes(load_notes(&path).unwrap());
        assert_eq!(loaded.holder(&scope, 1001), Some(("agent-1".into(), 1900)));
        // Corrupt line must fail closed, not reset.
        std::fs::write(&path, "{not json}\n").unwrap();
        assert!(load_notes(&path).is_err());
    }

    // ADV-20261220 (A12): complete JSON with no trailing newline
    // (kill between the two writes of writeln!) must not brick the
    // ledger on the next append. The acked notes stay readable.
    #[test]
    fn append_after_torn_newline_does_not_brick() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.jsonl");
        let scope = scope_key("https://example.com/a", None).unwrap();
        let mut l = Ledger::default();
        let n1 = l
            .note(
                NoteKind::Observed,
                "agent-1",
                &scope,
                Some("ack-1"),
                None,
                None,
                1,
            )
            .unwrap();
        append_note(&path, &n1).unwrap();
        // Simulate torn newline: strip the final '\n'.
        let raw = std::fs::read(&path).unwrap();
        assert_eq!(raw.last(), Some(&b'\n'));
        std::fs::write(&path, &raw[..raw.len() - 1]).unwrap();
        let n2 = l
            .note(
                NoteKind::Observed,
                "agent-1",
                &scope,
                Some("ack-2"),
                None,
                None,
                2,
            )
            .unwrap();
        append_note(&path, &n2).unwrap();
        let loaded = load_notes(&path).unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[1].seq, 2);
    }

    // ADV-20261220 (A12): a partial-JSON tail must refuse the next
    // append instead of acking a note into a corrupt file.
    #[test]
    fn append_refuses_partial_tail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.jsonl");
        let scope = scope_key("https://example.com/a", None).unwrap();
        let mut l = Ledger::default();
        let n1 = l
            .note(
                NoteKind::Observed,
                "agent-1",
                &scope,
                Some("ack-1"),
                None,
                None,
                1,
            )
            .unwrap();
        append_note(&path, &n1).unwrap();
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        f.write_all(b"{\"seq\":2,\"kind\":\"OBSERVED\",\"sco")
            .unwrap();
        drop(f);
        let n2 = l
            .note(
                NoteKind::Observed,
                "agent-1",
                &scope,
                Some("ack-2"),
                None,
                None,
                2,
            )
            .unwrap();
        assert!(append_note(&path, &n2).is_err());
    }

    // ADV-20261220 (A11): agent identity is canonical. Lookalikes
    // (case, trailing space, zero-width, Cyrillic) must not count
    // as independent corroborators, and empty/oversize agents are
    // refused everywhere.
    #[test]
    fn agent_identity_canonical_and_bounded() {
        let scope = scope_key("https://example.com/a", None).unwrap();
        let mut l = ledger_with_extracts(&[
            (HASH, "https://example.com/a"),
            (&"e".repeat(64), "https://other.org/x"),
        ]);
        let fact = l
            .note(
                NoteKind::Fact,
                "alice",
                &scope,
                Some("claim"),
                Some("https://example.com/a"),
                Some(HASH),
                1,
            )
            .unwrap();
        for lookalike in ["ALICE", "alice ", " alice", "alice\u{200b}", "\u{430}lice"] {
            assert!(
                l.corroborate(
                    lookalike,
                    fact.seq,
                    Some("https://other.org/x"),
                    Some(&"e".repeat(64)),
                    None,
                    2,
                )
                .is_err(),
                "lookalike {lookalike:?} must be refused"
            );
        }
        for bad in ["", "   ", "a\nb"] {
            assert!(l
                .note(NoteKind::Observed, bad, &scope, Some("x"), None, None, 3)
                .is_err());
            assert!(l.claim(bad, &scope, 60, 3).is_err());
        }
        assert!(l
            .note(
                NoteKind::Observed,
                &"a".repeat(10_000),
                &scope,
                Some("x"),
                None,
                None,
                3
            )
            .is_err());
    }

    // ADV-20261220 (A11 K8): corroborating with the identical
    // extract hash as the FACT is an echo, not independence.
    #[test]
    fn corroborate_same_extract_hash_refused() {
        let scope = scope_key("https://example.com/a", None).unwrap();
        let mut l = ledger_with_extracts(&[
            (HASH, "https://example.com/a"),
            (&"e".repeat(64), "https://other.org/x"),
            (&"f".repeat(64), "https://third.org/y"),
        ]);
        let fact = l
            .note(
                NoteKind::Fact,
                "alice",
                &scope,
                Some("claim"),
                Some("https://example.com/a"),
                Some(HASH),
                1,
            )
            .unwrap();
        assert_eq!(
            l.corroborate(
                "bob",
                fact.seq,
                Some("https://other.org/x"),
                Some(HASH),
                None,
                2
            )
            .unwrap_err(),
            "RESEARCH_NOT_INDEPENDENT".to_string()
        );
        // A genuinely different extract from another host still works.
        l.corroborate(
            "bob",
            fact.seq,
            Some("https://other.org/x"),
            Some(&"e".repeat(64)),
            None,
            3,
        )
        .unwrap();
        // Duplicate via case lookalike refused too.
        assert!(l
            .corroborate(
                "BOB",
                fact.seq,
                Some("https://third.org/y"),
                Some(&"f".repeat(64)),
                None,
                4,
            )
            .is_err());
    }

    // ADV-20261220 (A11 F3/F4/F5/F6/F7): FACT needs real text;
    // citations with userinfo, loopback or .invalid hosts are not
    // evidence; evidence fields on non-FACT notes are validated.
    #[test]
    fn fact_text_and_citation_shape_enforced() {
        let scope = scope_key("https://example.com/a", None).unwrap();
        let mut l = Ledger::default();
        for (text, cite) in [
            (None, "https://example.com/a"),
            (Some(""), "https://example.com/a"),
            (Some("   "), "https://example.com/a"),
            (Some("x"), "https://example.com@evil.example/x"),
            (Some("x"), "http://127.0.0.1:9/fake"),
            (Some("x"), "https://nonexistent.invalid/fake"),
            (Some("x"), "http://localhost:9/fake"),
        ] {
            assert!(
                l.note(
                    NoteKind::Fact,
                    "alice",
                    &scope,
                    text,
                    Some(cite),
                    Some(HASH),
                    1
                )
                .is_err(),
                "fact text={text:?} cite={cite} must be refused"
            );
        }
        assert!(l
            .note(
                NoteKind::Observed,
                "alice",
                &scope,
                Some("x"),
                Some("javascript:alert(1)"),
                Some("zz"),
                2,
            )
            .is_err());
    }

    // ADV-20261220 (A11 S7-S10): claim scope canonicalization must
    // see through trailing-dot hosts, percent-encoded unreserved
    // chars and double slashes.
    #[test]
    fn scope_key_canonicalizes_evasions() {
        let base = scope_key("https://example.com/p?a=1&b=2", None).unwrap();
        for variant in [
            "https://example.com./p?a=1&b=2",
            "https://example.com/%70?a=1&b=2",
            "https://example.com//p?a=1&b=2",
            "https://example.com/p?a=%31&b=2",
        ] {
            assert_eq!(
                scope_key(variant, None).unwrap(),
                base,
                "variant {variant} must dedup with base"
            );
        }
    }

    // ADV-20261220 (A11 core): an invented citation + invented
    // 64-hex hash on a real-looking host is refused at admission.
    // Before evidence binding this exact pair entered the ledger
    // and, with a second invented corroboration, reached
    // digest ready:true ("moon is cheese").
    #[test]
    fn invented_fact_refused_unbound() {
        let scope = scope_key("https://example.com/moon", None).unwrap();
        let mut l = Ledger::default();
        assert_eq!(
            l.note(
                NoteKind::Fact,
                "alice",
                &scope,
                Some("moon is cheese"),
                Some("https://example.com/moon"),
                Some(HASH),
                1,
            )
            .unwrap_err(),
            "LEDGER_EVIDENCE_UNBOUND".to_string()
        );
        assert!(l.notes().is_empty());
    }

    // A bound FACT still cannot be laundered by an invented
    // corroboration, and invented counter-evidence on a dispute is
    // refused while a plain reasoned dispute still works.
    #[test]
    fn invented_corroboration_and_counter_evidence_refused() {
        let scope = scope_key("https://example.com/a", None).unwrap();
        let mut l = ledger_with_extracts(&[(HASH, "https://example.com/a")]);
        let fact = l
            .note(
                NoteKind::Fact,
                "alice",
                &scope,
                Some("claim"),
                Some("https://example.com/a"),
                Some(HASH),
                1,
            )
            .unwrap();
        assert_eq!(
            l.corroborate(
                "bob",
                fact.seq,
                Some("https://other.org/x"),
                Some(&"b".repeat(64)),
                None,
                2,
            )
            .unwrap_err(),
            "LEDGER_EVIDENCE_UNBOUND".to_string()
        );
        assert_eq!(
            l.dispute(
                "carol",
                fact.seq,
                Some("wrong"),
                Some("https://other.org/x"),
                Some(&"b".repeat(64)),
                3,
            )
            .unwrap_err(),
            "LEDGER_EVIDENCE_UNBOUND".to_string()
        );
        l.dispute("carol", fact.seq, Some("wrong"), None, None, 4)
            .unwrap();
    }

    // Binding is hash AND host: a real recorded extract from one
    // host cannot vouch for a citation on another, and a truncated
    // extract vouches for nothing.
    #[test]
    fn binding_requires_same_host_and_complete_extract() {
        let scope = scope_key("https://example.com/a", None).unwrap();
        let mut l = ledger_with_extracts(&[(HASH, "https://example.com/a")]);
        assert!(l
            .note(
                NoteKind::Fact,
                "alice",
                &scope,
                Some("claim"),
                Some("https://other.org/a"),
                Some(HASH),
                1,
            )
            .is_err());
        // Subdomain of the recorded registrable host still binds
        // (redirect/canonical tolerance); the hash pins the text.
        l.note(
            NoteKind::Fact,
            "alice",
            &scope,
            Some("claim"),
            Some("https://www.example.com/a"),
            Some(HASH),
            2,
        )
        .unwrap();

        let mut l = Ledger::default();
        let mut truncated = extract_record(HASH, "https://example.com/a");
        truncated.truncated = true;
        l.add_extract(truncated);
        assert!(l
            .note(
                NoteKind::Fact,
                "alice",
                &scope,
                Some("claim"),
                Some("https://example.com/a"),
                Some(HASH),
                1,
            )
            .is_err());
    }

    // Registry roundtrip: record_extract hashes the exact text,
    // dedups identical re-extracts, refuses non-evidence-grade
    // extracts, and a corrupt registry fails closed.
    #[test]
    fn extract_registry_roundtrip_dedup_and_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let registry = dir.path().join("extracts.jsonl");
        let hash = record_extract(
            &registry,
            "https://example.com/a",
            "moon is rock",
            false,
            10,
        )
        .unwrap();
        assert_eq!(hash, extract_hash("moon is rock"));
        // Identical re-extract dedups instead of appending.
        let again = record_extract(
            &registry,
            "https://example.com/a",
            "moon is rock",
            false,
            11,
        )
        .unwrap();
        assert_eq!(again, hash);
        assert_eq!(load_extracts(&registry).unwrap().len(), 1);
        // Non-public / empty extracts are not evidence-grade.
        assert!(record_extract(&registry, "http://127.0.0.1:9/x", "text", false, 12).is_err());
        assert!(record_extract(&registry, "https://example.com/a", "  ", false, 12).is_err());
        assert!(record_extract(&registry, "about:blank", "text", false, 12).is_err());
        // The recorded pair binds through the on-disk path.
        let ledger_path = dir.path().join("ledger.jsonl");
        let l = load_ledger(&ledger_path).unwrap();
        assert!(l.evidence_bound(Some("https://example.com/a"), Some(&hash)));
        assert!(!l.evidence_bound(Some("https://other.org/a"), Some(&hash)));
        // Corrupt registry: load_extracts fails closed and
        // load_ledger marks everything unbound without bricking.
        std::fs::write(&registry, "{not json}\n").unwrap();
        assert!(load_extracts(&registry).is_err());
        let l = load_ledger(&ledger_path).unwrap();
        assert!(l.registry_corrupt());
        assert!(!l.evidence_bound(Some("https://example.com/a"), Some(&hash)));
    }

    // STATE-AUTH-01: the ledger and the extract registry are the
    // evidence base for FACT admission. A same-uid writer who can
    // edit the JSONL files must not be able to rewrite history or
    // mint evidence silently: records form an HMAC hash chain and
    // any edit, deletion, reorder, or unchained forgery fails
    // closed on load.

    fn test_note(seq: u64, text: &str) -> Note {
        Note {
            seq,
            ts: 1000 + seq,
            kind: NoteKind::Observed,
            agent: "agent-1".into(),
            scope: "https://example.com/a".into(),
            text: Some(text.into()),
            citation_url: None,
            extract_hash: None,
            lease_expiry: None,
            target_seq: None,
            dispute_seq: None,
            corroboration_seq: None,
            signal: None,
            coverage: None,
            iteration: None,
            prev: None,
            mac: None,
        }
    }

    #[test]
    fn tampered_note_text_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.jsonl");
        append_note(&path, &test_note(1, "alpha")).unwrap();
        append_note(&path, &test_note(2, "bravo")).unwrap();
        append_note(&path, &test_note(3, "charlie")).unwrap();
        assert_eq!(load_notes(&path).unwrap().len(), 3);
        // Hand-edit the middle note's text, keeping valid JSON and
        // strictly increasing seq: only the chain can catch this.
        let raw = std::fs::read_to_string(&path).unwrap();
        let forged = raw.replace("bravo", "forged");
        assert_ne!(raw, forged);
        std::fs::write(&path, forged).unwrap();
        assert_eq!(load_notes(&path).unwrap_err(), "LEDGER_CORRUPT");
    }

    #[test]
    fn deleted_middle_note_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.jsonl");
        append_note(&path, &test_note(1, "alpha")).unwrap();
        append_note(&path, &test_note(2, "bravo")).unwrap();
        append_note(&path, &test_note(3, "charlie")).unwrap();
        // Deleting seq 2 keeps seq strictly increasing (1, 3): only
        // the chain prev-link can catch the gap.
        let raw = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = raw.lines().collect();
        std::fs::write(&path, format!("{}\n{}\n", lines[0], lines[2])).unwrap();
        assert_eq!(load_notes(&path).unwrap_err(), "LEDGER_CORRUPT");
    }

    #[test]
    fn forged_extract_append_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let registry = dir.path().join("extracts.jsonl");
        let real = record_extract(
            &registry,
            "https://example.com/a",
            "real evidence",
            false,
            10,
        )
        .unwrap();
        // Hand-append a forged record with a different hash: the
        // registry must refuse it, so the forged pair can never
        // bind a FACT.
        let forged_hash = extract_hash("invented evidence");
        let forged_line =
            serde_json::to_string(&extract_record(&forged_hash, "https://example.com/a")).unwrap();
        let mut raw = std::fs::read_to_string(&registry).unwrap();
        raw.push_str(&forged_line);
        raw.push('\n');
        std::fs::write(&registry, raw).unwrap();
        assert_eq!(
            load_extracts(&registry).unwrap_err(),
            "EXTRACT_REGISTRY_CORRUPT"
        );
        let l = load_ledger(&dir.path().join("ledger.jsonl")).unwrap();
        assert!(l.registry_corrupt());
        assert!(!l.evidence_bound(Some("https://example.com/a"), Some(&forged_hash)));
        assert!(!l.evidence_bound(Some("https://example.com/a"), Some(&real)));
    }

    #[test]
    fn legacy_ledger_migrates_then_detects_legacy_edit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.jsonl");
        // Pre-chain ledger written by hand (no chain fields).
        let legacy = format!(
            "{}\n{}\n",
            serde_json::to_string(&test_note(1, "alpha")).unwrap(),
            serde_json::to_string(&test_note(2, "bravo")).unwrap()
        );
        std::fs::write(&path, &legacy).unwrap();
        assert_eq!(load_notes(&path).unwrap().len(), 2);
        // First chained append anchors the legacy prefix.
        append_note(&path, &test_note(3, "charlie")).unwrap();
        assert_eq!(load_notes(&path).unwrap().len(), 3);
        // Editing a legacy line after migration breaks the anchor.
        let raw = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, raw.replace("alpha", "forged")).unwrap();
        assert_eq!(load_notes(&path).unwrap_err(), "LEDGER_CORRUPT");
    }

    #[test]
    fn chained_records_without_key_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.jsonl");
        append_note(&path, &test_note(1, "alpha")).unwrap();
        // Removing the state key must not downgrade verification.
        let key = crate::stateauth::state_key_path_for(&path);
        std::fs::remove_file(&key).unwrap();
        assert!(load_notes(&path).is_err());
    }
}
