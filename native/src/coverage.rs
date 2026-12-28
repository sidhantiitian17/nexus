//! Section 7 document coverage tracking on the authenticated swarm ledger.
//!
//! Adapted and hardened from `@iqidis/blackboard-mcp`
//! (`dl1683/irys-stateful-swarms`, commit
//! `df4904836f9132288ecc110192798d59ab00f943`, MIT License,
//! Copyright (c) 2026 Devansh).
//!
//! Key hardening over the upstream TypeScript implementation:
//! - Persists durable append-only `DOC_REGISTER` / `DOC_READ` events inside the
//!   existing HMAC hash-chained `ledger.jsonl` under its exclusive `flock` —
//!   zero parallel lock files, zero parallel fact stores.
//! - **Zero persisted raw document content**: transient `text` is hashed in
//!   memory (SHA-256), measured (bytes + Unicode scalar count), and scanned
//!   for Markdown headings, then discarded immediately.
//! - Stable deterministic document IDs (`doc_<16-hex>`) and Unicode-safe
//!   section IDs (`sec_<12-hex>`); duplicate registrations dedup idempotently;
//!   explicit duplicate section identifiers are refused.
//! - Unknown section IDs are strictly refused (`COVERAGE_UNKNOWN_SECTION`).
//! - Explicit revision CAS (`expectedRevision`) prevents stale updates and
//!   content/section changes bump `revision` and invalidate prior read marks.
//! - Distinguishes **self-reported reading progress** (`readStatus`,
//!   `coveragePct`, per-agent progress) from **independently verified
//!   evidence** (`evidenceVerified`, derived dynamically from
//!   `Ledger::evidence_bound` and `FACT` notes in the same ledger).
//! - Bounded JSON snapshots (`limit`, `sectionLimit`, `budgetBytes`).
//! - Reusable `CoverageState`, `CoverageSummary`, `CoverageBlocker`, and
//!   `compute_coverage` interfaces for subsequent signal/convergence modules.

use crate::ledger::{citation_host, scope_key, valid_agent_id, Ledger, Note, NoteKind};
pub use crate::ledger::{
    CoverageEvent, SectionDef, MAX_DOC_NAME_BYTES, MAX_SECTIONS_PER_DOC, MAX_SECTION_LABEL_BYTES,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const MAX_DOC_INPUT_TEXT_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_AGENTS_RETURNED_PER_DOC: usize = 32;
pub const MAX_BLOCKERS_RETURNED: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadStatus {
    Unread,
    PartiallyRead,
    FullyRead,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentReadProgress {
    pub agent: String,
    pub revision: u64,
    pub sections_read: Vec<String>,
    pub acknowledged_all: bool,
    pub read_status: ReadStatus,
    pub coverage_bps: u16,
    pub coverage_pct: f64,
    pub last_seq: u64,
    pub last_ts: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentState {
    pub doc_id: String,
    pub canonical_key: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    pub revision: u64,
    pub content_hash: String,
    pub text_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub char_count: Option<usize>,
    pub empty: bool,
    pub required: bool,
    pub sections: Vec<SectionDef>,
    pub sections_read: Vec<String>,
    pub acknowledged_all: bool,
    pub read_status: ReadStatus,
    pub coverage_bps: u16,
    pub coverage_pct: f64,
    /// Derived solely from `Ledger::evidence_bound` — never from model reads.
    pub evidence_verified: bool,
    /// Existing `FACT` note sequence numbers bound to this doc's hash+host.
    pub bound_fact_seqs: Vec<u64>,
    pub invalidated_read_count: u64,
    pub agents: Vec<AgentReadProgress>,
    pub created_seq: u64,
    pub updated_seq: u64,
    pub updated_ts: u64,
}

/// Machine-readable coverage blocker intended for reuse by subsequent
/// signals (Section 8) and research convergence (Section 9).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverageBlocker {
    pub code: String,
    pub doc_id: String,
    pub name: String,
    pub revision: u64,
    pub required: bool,
    pub read_status: ReadStatus,
    pub coverage_pct: f64,
    pub evidence_verified: bool,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverageSummary {
    pub total_docs: usize,
    pub required_docs: usize,
    pub optional_docs: usize,
    pub unread_docs: usize,
    pub partially_read_docs: usize,
    pub fully_read_docs: usize,
    pub required_unread: usize,
    pub required_partial: usize,
    pub required_fully_read: usize,
    pub required_coverage_bps: u16,
    pub required_coverage_pct: f64,
    /// True when every required document has reached `fully_read`
    /// (self-reported progress; separate from `verified_docs`).
    pub required_docs_complete: bool,
    pub verified_docs: usize,
    pub unverified_docs: usize,
    pub required_unverified: usize,
    pub invalidated_read_events: u64,
}

#[derive(Debug, Clone, Default)]
pub struct CoverageState {
    pub documents: BTreeMap<String, DocumentState>,
}

#[derive(Debug, Clone)]
pub struct RegisterDocRequest<'a> {
    pub name: &'a str,
    pub source_url: Option<&'a str>,
    pub text: Option<&'a str>,
    pub content_hash: Option<&'a str>,
    pub text_bytes: Option<usize>,
    pub sections: Option<&'a [String]>,
    pub required: bool,
    pub expected_revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisterOutcome {
    pub doc_id: String,
    pub canonical_key: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    pub revision: u64,
    pub content_hash: String,
    pub text_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub char_count: Option<usize>,
    pub empty: bool,
    pub required: bool,
    pub sections: Vec<SectionDef>,
    pub read_status: ReadStatus,
    pub coverage_bps: u16,
    pub coverage_pct: f64,
    pub evidence_verified: bool,
    pub duplicate: bool,
    pub changed: bool,
    pub invalidated_reads: bool,
    pub seq: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct MarkReadRequest<'a> {
    pub doc_id: &'a str,
    pub expected_revision: u64,
    pub section_ids: Option<&'a [String]>,
    pub mark_all: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkReadOutcome {
    pub doc_id: String,
    pub revision: u64,
    pub read_status: ReadStatus,
    pub sections_read: Vec<String>,
    pub coverage_bps: u16,
    pub coverage_pct: f64,
    pub agent: String,
    pub agent_read_status: ReadStatus,
    pub agent_sections_read: Vec<String>,
    pub agent_coverage_bps: u16,
    pub agent_coverage_pct: f64,
    pub evidence_verified: bool,
    pub seq: u64,
}

fn hex_prefix(domain: &str, value: &str, bytes: usize) -> String {
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    ctx.update(domain.as_bytes());
    ctx.update(b":");
    ctx.update(value.as_bytes());
    let digest = ctx.finish();
    digest.as_ref()[..bytes]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn collapse_whitespace_lower(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn has_control_chars(s: &str) -> bool {
    s.chars().any(|c| c.is_control())
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Deterministic content fingerprint for transient UTF-8 text:
/// `(sha256_hex_lowercase, byte_len, unicode_scalar_count)`.
pub fn content_fingerprint(text: &str) -> (String, usize, usize) {
    let digest = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
    let hash = digest
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    (hash, text.len(), text.chars().count())
}

/// Resolve a canonical document key from optional `source_url` or logical `name`.
pub fn canonical_doc_key(name: &str, source_url: Option<&str>) -> Result<String, String> {
    if let Some(url) = source_url {
        let key = scope_key(url, None).map_err(|_| "COVERAGE_INVALID".to_string())?;
        return Ok(key);
    }
    let normalized = collapse_whitespace_lower(name);
    if normalized.is_empty() || normalized.len() > MAX_DOC_NAME_BYTES {
        return Err("COVERAGE_INVALID".to_string());
    }
    Ok(format!("name:{normalized}"))
}

/// Stable deterministic document ID (`doc_<16-hex>`).
pub fn doc_id_for(canonical_key: &str) -> String {
    format!("doc_{}", hex_prefix("nexus-doc-v1", canonical_key, 8))
}

/// Stable Unicode-safe section ID (`sec_<12-hex>`).
pub fn section_id_for(title: &str) -> String {
    let normalized = collapse_whitespace_lower(title);
    format!("sec_{}", hex_prefix("nexus-sec-v1", &normalized, 6))
}

fn validate_doc_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_DOC_NAME_BYTES || has_control_chars(trimmed) {
        return Err("COVERAGE_INVALID".to_string());
    }
    Ok(trimmed.to_string())
}

/// Normalize caller-supplied explicit section headings. Rejects empty,
/// oversize, control-containing, or duplicate normalized section identifiers.
pub fn normalize_sections(raw: &[String]) -> Result<Vec<SectionDef>, String> {
    if raw.len() > MAX_SECTIONS_PER_DOC {
        return Err("COVERAGE_INVALID".to_string());
    }
    let mut seen = HashSet::with_capacity(raw.len());
    let mut out = Vec::with_capacity(raw.len());
    for entry in raw {
        let title = entry.trim();
        if title.is_empty() || title.len() > MAX_SECTION_LABEL_BYTES || has_control_chars(title) {
            return Err("COVERAGE_INVALID".to_string());
        }
        let id = section_id_for(title);
        if !seen.insert(id.clone()) {
            return Err("COVERAGE_DUPLICATE_SECTION".to_string());
        }
        out.push(SectionDef {
            id,
            title: title.to_string(),
        });
    }
    Ok(out)
}

/// Auto-detect Markdown ATX headings (`#`..`######`). Duplicate heading titles
/// are disambiguated deterministically with `_2`, `_3`, ... so no section is
/// silently dropped or collided.
pub fn detect_markdown_sections(text: &str) -> Result<Vec<SectionDef>, String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut out = Vec::new();
    for line in text.lines() {
        let bytes = line.as_bytes();
        let mut hashes = 0usize;
        while hashes < bytes.len() && hashes <= 6 && bytes[hashes] == b'#' {
            hashes += 1;
        }
        if hashes == 0 || hashes > 6 || bytes.get(hashes) != Some(&b' ') {
            continue;
        }
        let mut title = line[hashes + 1..].trim();
        // Strip optional ATX closing `#` sequence preceded by whitespace.
        let without_hashes = title.trim_end_matches('#');
        if without_hashes.len() < title.len()
            && (without_hashes.is_empty()
                || without_hashes
                    .chars()
                    .last()
                    .is_some_and(char::is_whitespace))
        {
            title = without_hashes.trim_end();
        }
        if title.is_empty() {
            continue;
        }
        if title.len() > MAX_SECTION_LABEL_BYTES {
            // Bound heading label cleanly at a valid UTF-8 boundary.
            let mut end = MAX_SECTION_LABEL_BYTES;
            while end > 0 && !title.is_char_boundary(end) {
                end -= 1;
            }
            title = title[..end].trim();
            if title.is_empty() {
                continue;
            }
        }
        if has_control_chars(title) {
            continue;
        }
        if out.len() >= MAX_SECTIONS_PER_DOC {
            return Err("COVERAGE_INVALID".to_string());
        }
        let base_id = section_id_for(title);
        let occ = counts.entry(base_id.clone()).or_insert(0);
        *occ += 1;
        let id = if *occ == 1 {
            base_id
        } else {
            format!("{base_id}_{occ}")
        };
        out.push(SectionDef {
            id,
            title: title.to_string(),
        });
    }
    Ok(out)
}

fn progress_for(total: usize, read: usize, ack_all: bool) -> (ReadStatus, u16, f64) {
    if total == 0 {
        if ack_all {
            (ReadStatus::FullyRead, 10_000, 100.0)
        } else {
            (ReadStatus::Unread, 0, 0.0)
        }
    } else if read == 0 {
        (ReadStatus::Unread, 0, 0.0)
    } else if read >= total {
        (ReadStatus::FullyRead, 10_000, 100.0)
    } else {
        let bps = ((read as u64 * 10_000) / total as u64) as u16;
        (ReadStatus::PartiallyRead, bps, bps as f64 / 100.0)
    }
}

/// Pure deterministic fold of document coverage state over `ledger.notes()`
/// and `ledger.evidence_bound()`. Reuses the single swarm ledger source of
/// truth — no separate store or parallel fact table.
pub fn compute_coverage(ledger: &Ledger) -> CoverageState {
    struct Acc {
        doc_id: String,
        canonical_key: String,
        name: String,
        source_url: Option<String>,
        revision: u64,
        content_hash: String,
        text_bytes: usize,
        char_count: Option<usize>,
        empty: bool,
        required: bool,
        sections: Vec<SectionDef>,
        valid_ids: HashSet<String>,
        union_read: HashSet<String>,
        union_ack_all: bool,
        agents: BTreeMap<String, (String, HashSet<String>, bool, u64, u64)>,
        invalidated_read_count: u64,
        created_seq: u64,
        updated_seq: u64,
        updated_ts: u64,
    }

    let mut accs: BTreeMap<String, Acc> = BTreeMap::new();
    let mut facts_by_hash: HashMap<String, Vec<(u64, Option<String>)>> = HashMap::new();

    for note in ledger.notes() {
        match (&note.kind, &note.coverage) {
            (NoteKind::Fact, _) => {
                if let Some(hash) = note.extract_hash.as_deref() {
                    let host = note.citation_url.as_deref().and_then(citation_host);
                    facts_by_hash
                        .entry(hash.to_ascii_lowercase())
                        .or_default()
                        .push((note.seq, host));
                }
            }
            (
                NoteKind::DocRegister,
                Some(CoverageEvent::Register {
                    doc_id,
                    canonical_key,
                    name,
                    source_url,
                    revision,
                    content_hash,
                    text_bytes,
                    char_count,
                    empty,
                    required,
                    sections,
                }),
            ) => {
                let valid_ids: HashSet<String> = sections.iter().map(|s| s.id.clone()).collect();
                match accs.get_mut(doc_id) {
                    None => {
                        accs.insert(
                            doc_id.clone(),
                            Acc {
                                doc_id: doc_id.clone(),
                                canonical_key: canonical_key.clone(),
                                name: name.clone(),
                                source_url: source_url.clone(),
                                revision: *revision,
                                content_hash: content_hash.to_ascii_lowercase(),
                                text_bytes: *text_bytes,
                                char_count: *char_count,
                                empty: *empty,
                                required: *required,
                                sections: sections.clone(),
                                valid_ids,
                                union_read: HashSet::new(),
                                union_ack_all: false,
                                agents: BTreeMap::new(),
                                invalidated_read_count: 0,
                                created_seq: note.seq,
                                updated_seq: note.seq,
                                updated_ts: note.ts,
                            },
                        );
                    }
                    Some(acc) => {
                        let content_changed = acc.content_hash != content_hash.to_ascii_lowercase()
                            || acc.text_bytes != *text_bytes
                            || acc.sections != *sections;
                        acc.name = name.clone();
                        acc.source_url = source_url.clone();
                        acc.revision = *revision;
                        acc.content_hash = content_hash.to_ascii_lowercase();
                        acc.text_bytes = *text_bytes;
                        acc.char_count = *char_count;
                        acc.empty = *empty;
                        acc.required = *required;
                        acc.sections = sections.clone();
                        acc.valid_ids = valid_ids;
                        acc.updated_seq = note.seq;
                        acc.updated_ts = note.ts;
                        if content_changed {
                            // Invalidate all reading progress from prior revision.
                            let prior_marks: u64 = acc
                                .agents
                                .values()
                                .map(|(_, s, ack, _, _)| s.len() as u64 + u64::from(*ack))
                                .sum();
                            acc.invalidated_read_count =
                                acc.invalidated_read_count.saturating_add(prior_marks);
                            acc.union_read.clear();
                            acc.union_ack_all = false;
                            acc.agents.clear();
                        }
                    }
                }
            }
            (
                NoteKind::DocRead,
                Some(CoverageEvent::MarkRead {
                    doc_id,
                    revision,
                    section_ids,
                    mark_all,
                }),
            ) => {
                let Some(acc) = accs.get_mut(doc_id) else {
                    continue;
                };
                if *revision != acc.revision {
                    acc.invalidated_read_count = acc.invalidated_read_count.saturating_add(1);
                    continue;
                }
                let agent_key = note.agent.to_ascii_lowercase();
                let entry = acc.agents.entry(agent_key).or_insert_with(|| {
                    (note.agent.clone(), HashSet::new(), false, note.seq, note.ts)
                });
                entry.3 = note.seq;
                entry.4 = note.ts;
                if *mark_all {
                    entry.2 = true;
                    acc.union_ack_all = true;
                    for s in &acc.sections {
                        entry.1.insert(s.id.clone());
                        acc.union_read.insert(s.id.clone());
                    }
                } else {
                    for sid in section_ids {
                        if acc.valid_ids.contains(sid) {
                            entry.1.insert(sid.clone());
                            acc.union_read.insert(sid.clone());
                        }
                    }
                }
                acc.updated_seq = note.seq;
                acc.updated_ts = note.ts;
            }
            _ => {}
        }
    }

    let mut documents = BTreeMap::new();
    for (doc_id, acc) in accs {
        let total = acc.sections.len();
        let ordered_union: Vec<String> = acc
            .sections
            .iter()
            .filter(|s| acc.union_read.contains(&s.id))
            .map(|s| s.id.clone())
            .collect();
        let (read_status, coverage_bps, coverage_pct) =
            progress_for(total, ordered_union.len(), acc.union_ack_all);

        let mut agents_out = Vec::with_capacity(acc.agents.len());
        for (_, (display_agent, read_set, ack_all, last_seq, last_ts)) in acc.agents {
            let ordered_agent: Vec<String> = acc
                .sections
                .iter()
                .filter(|s| read_set.contains(&s.id))
                .map(|s| s.id.clone())
                .collect();
            let (a_status, a_bps, a_pct) = progress_for(total, ordered_agent.len(), ack_all);
            agents_out.push(AgentReadProgress {
                agent: display_agent,
                revision: acc.revision,
                sections_read: ordered_agent,
                acknowledged_all: ack_all,
                read_status: a_status,
                coverage_bps: a_bps,
                coverage_pct: a_pct,
                last_seq,
                last_ts,
            });
        }

        let evidence_verified = acc
            .source_url
            .as_deref()
            .is_some_and(|u| ledger.evidence_bound(Some(u), Some(&acc.content_hash)));
        let doc_host = acc.source_url.as_deref().and_then(citation_host);
        let bound_fact_seqs = facts_by_hash
            .get(&acc.content_hash)
            .map(|list| {
                list.iter()
                    .filter(|(_, fhost)| doc_host.is_some() && *fhost == doc_host)
                    .map(|(seq, _)| *seq)
                    .collect()
            })
            .unwrap_or_default();

        documents.insert(
            doc_id,
            DocumentState {
                doc_id: acc.doc_id,
                canonical_key: acc.canonical_key,
                name: acc.name,
                source_url: acc.source_url,
                revision: acc.revision,
                content_hash: acc.content_hash,
                text_bytes: acc.text_bytes,
                char_count: acc.char_count,
                empty: acc.empty,
                required: acc.required,
                sections: acc.sections,
                sections_read: ordered_union,
                acknowledged_all: acc.union_ack_all,
                read_status,
                coverage_bps,
                coverage_pct,
                evidence_verified,
                bound_fact_seqs,
                invalidated_read_count: acc.invalidated_read_count,
                agents: agents_out,
                created_seq: acc.created_seq,
                updated_seq: acc.updated_seq,
                updated_ts: acc.updated_ts,
            },
        );
    }

    CoverageState { documents }
}

pub fn coverage_summary(state: &CoverageState) -> CoverageSummary {
    let mut s = CoverageSummary {
        total_docs: state.documents.len(),
        required_docs: 0,
        optional_docs: 0,
        unread_docs: 0,
        partially_read_docs: 0,
        fully_read_docs: 0,
        required_unread: 0,
        required_partial: 0,
        required_fully_read: 0,
        required_coverage_bps: 0,
        required_coverage_pct: 0.0,
        required_docs_complete: true,
        verified_docs: 0,
        unverified_docs: 0,
        required_unverified: 0,
        invalidated_read_events: 0,
    };
    let mut req_bps_sum = 0u64;
    for d in state.documents.values() {
        s.invalidated_read_events = s
            .invalidated_read_events
            .saturating_add(d.invalidated_read_count);
        if d.evidence_verified {
            s.verified_docs += 1;
        } else {
            s.unverified_docs += 1;
        }
        match d.read_status {
            ReadStatus::Unread => s.unread_docs += 1,
            ReadStatus::PartiallyRead => s.partially_read_docs += 1,
            ReadStatus::FullyRead => s.fully_read_docs += 1,
        }
        if d.required {
            s.required_docs += 1;
            req_bps_sum += d.coverage_bps as u64;
            if !d.evidence_verified {
                s.required_unverified += 1;
            }
            match d.read_status {
                ReadStatus::Unread => s.required_unread += 1,
                ReadStatus::PartiallyRead => s.required_partial += 1,
                ReadStatus::FullyRead => s.required_fully_read += 1,
            }
        } else {
            s.optional_docs += 1;
        }
    }
    if s.required_docs > 0 {
        let avg_bps = (req_bps_sum / s.required_docs as u64) as u16;
        s.required_coverage_bps = avg_bps;
        s.required_coverage_pct = avg_bps as f64 / 100.0;
    }
    s.required_docs_complete = s.required_unread == 0 && s.required_partial == 0;
    s
}

/// Machine-readable coverage blockers for convergence (Section 9) and signals
/// (Section 8). Orders unread required documents before partial required docs.
pub fn coverage_blockers(state: &CoverageState) -> Vec<CoverageBlocker> {
    let mut out = Vec::new();
    for d in state.documents.values() {
        if !d.required {
            continue;
        }
        match d.read_status {
            ReadStatus::Unread => out.push(CoverageBlocker {
                code: "COVERAGE_REQUIRED_UNREAD".to_string(),
                doc_id: d.doc_id.clone(),
                name: d.name.clone(),
                revision: d.revision,
                required: d.required,
                read_status: d.read_status,
                coverage_pct: d.coverage_pct,
                evidence_verified: d.evidence_verified,
                reason: "Required document has no reading progress on current revision".to_string(),
            }),
            ReadStatus::PartiallyRead => out.push(CoverageBlocker {
                code: "COVERAGE_REQUIRED_PARTIAL".to_string(),
                doc_id: d.doc_id.clone(),
                name: d.name.clone(),
                revision: d.revision,
                required: d.required,
                read_status: d.read_status,
                coverage_pct: d.coverage_pct,
                evidence_verified: d.evidence_verified,
                reason: "Required document is only partially read on current revision".to_string(),
            }),
            ReadStatus::FullyRead => {}
        }
    }
    out.sort_by_key(|b| {
        let rank = match b.read_status {
            ReadStatus::Unread => 0,
            ReadStatus::PartiallyRead => 1,
            ReadStatus::FullyRead => 2,
        };
        (rank, b.doc_id.clone())
    });
    out
}

/// Register or revise a document inside an already-locked `Ledger`.
/// Returns `(Some(note), outcome)` when state changed and must be appended, or
/// `(None, outcome)` when the registration was an idempotent duplicate.
/// True when `agent` is the one who last turned this document into a
/// required one.
fn required_by(ledger: &Ledger, doc_id: &str, agent: &str) -> bool {
    let mut owner: Option<&str> = None;
    for note in ledger.notes() {
        if let Some(CoverageEvent::Register {
            doc_id: id,
            required,
            ..
        }) = &note.coverage
        {
            if id == doc_id {
                if !*required {
                    owner = None;
                } else if owner.is_none() {
                    owner = Some(&note.agent);
                }
            }
        }
    }
    owner.is_some_and(|o| o.eq_ignore_ascii_case(agent))
}

pub fn apply_register(
    ledger: &mut Ledger,
    agent: &str,
    req: RegisterDocRequest<'_>,
    now: u64,
) -> Result<(Option<Note>, RegisterOutcome), String> {
    if !valid_agent_id(agent) {
        return Err("LEDGER_INVALID".to_string());
    }
    let name = validate_doc_name(req.name)?;
    let source_url = match req.source_url {
        Some(u) => {
            let trimmed = u.trim();
            if trimmed.is_empty() {
                return Err("COVERAGE_INVALID".to_string());
            }
            Some(scope_key(trimmed, None).map_err(|_| "COVERAGE_INVALID".to_string())?)
        }
        None => None,
    };
    let canonical_key = canonical_doc_key(&name, source_url.as_deref())?;
    let doc_id = doc_id_for(&canonical_key);

    let (content_hash, text_bytes, char_count) = match req.text {
        Some(text) => {
            if text.len() > MAX_DOC_INPUT_TEXT_BYTES {
                return Err("COVERAGE_INVALID".to_string());
            }
            let (h, b, c) = content_fingerprint(text);
            if let Some(given_h) = req.content_hash {
                if !is_hex64(given_h) || !given_h.eq_ignore_ascii_case(&h) {
                    return Err("COVERAGE_INVALID".to_string());
                }
            }
            if let Some(given_b) = req.text_bytes {
                if given_b != b {
                    return Err("COVERAGE_INVALID".to_string());
                }
            }
            (h, b, Some(c))
        }
        None => {
            let Some(h) = req.content_hash else {
                return Err("COVERAGE_INVALID".to_string());
            };
            let Some(b) = req.text_bytes else {
                return Err("COVERAGE_INVALID".to_string());
            };
            if !is_hex64(h) {
                return Err("COVERAGE_INVALID".to_string());
            }
            (h.to_ascii_lowercase(), b, None)
        }
    };

    let empty = text_bytes == 0;
    let sections = match req.sections {
        Some(raw) => normalize_sections(raw)?,
        None => match req.text {
            Some(text) => detect_markdown_sections(text)?,
            None => Vec::new(),
        },
    };

    let state = compute_coverage(ledger);
    let evidence_verified = source_url
        .as_deref()
        .is_some_and(|u| ledger.evidence_bound(Some(u), Some(&content_hash)));

    if let Some(existing) = state.documents.get(&doc_id) {
        let same_content = existing.content_hash == content_hash
            && existing.text_bytes == text_bytes
            && existing.sections == sections;
        let same_all = same_content && existing.required == req.required && existing.name == name;

        if same_all {
            if let Some(exp) = req.expected_revision {
                if exp != existing.revision {
                    return Err("COVERAGE_REVISION_CONFLICT".to_string());
                }
            }
            return Ok((
                None,
                RegisterOutcome {
                    doc_id: existing.doc_id.clone(),
                    canonical_key: existing.canonical_key.clone(),
                    name: existing.name.clone(),
                    source_url: existing.source_url.clone(),
                    revision: existing.revision,
                    content_hash: existing.content_hash.clone(),
                    text_bytes: existing.text_bytes,
                    char_count: existing.char_count,
                    empty: existing.empty,
                    required: existing.required,
                    sections: existing.sections.clone(),
                    read_status: existing.read_status,
                    coverage_bps: existing.coverage_bps,
                    coverage_pct: existing.coverage_pct,
                    evidence_verified,
                    duplicate: true,
                    changed: false,
                    invalidated_reads: false,
                    seq: None,
                },
            ));
        }

        // Mutation requires explicit CAS matching current revision.
        if req.expected_revision != Some(existing.revision) {
            return Err("COVERAGE_REVISION_CONFLICT".to_string());
        }
        // REQUIRED-LOCK-01: the gate a document holds is not another
        // agent's to remove.
        if existing.required && !req.required && !required_by(ledger, &doc_id, agent) {
            return Err("COVERAGE_REQUIRED_LOCKED".to_string());
        }
        let revision = existing.revision.saturating_add(1);
        let invalidated_reads =
            !same_content && (!existing.sections_read.is_empty() || existing.acknowledged_all);
        let event = CoverageEvent::Register {
            doc_id: doc_id.clone(),
            canonical_key: canonical_key.clone(),
            name: name.clone(),
            source_url: source_url.clone(),
            revision,
            content_hash: content_hash.clone(),
            text_bytes,
            char_count,
            empty,
            required: req.required,
            sections: sections.clone(),
        };
        let note = ledger.push_coverage_event(NoteKind::DocRegister, agent, &doc_id, event, now)?;
        let (read_status, coverage_bps, coverage_pct) = if same_content {
            (
                existing.read_status,
                existing.coverage_bps,
                existing.coverage_pct,
            )
        } else {
            (ReadStatus::Unread, 0, 0.0)
        };
        Ok((
            Some(note.clone()),
            RegisterOutcome {
                doc_id,
                canonical_key,
                name,
                source_url,
                revision,
                content_hash,
                text_bytes,
                char_count,
                empty,
                required: req.required,
                sections,
                read_status,
                coverage_bps,
                coverage_pct,
                evidence_verified,
                duplicate: false,
                changed: true,
                invalidated_reads,
                seq: Some(note.seq),
            },
        ))
    } else {
        if let Some(exp) = req.expected_revision {
            if exp != 0 {
                return Err("COVERAGE_REVISION_CONFLICT".to_string());
            }
        }
        let revision = 1u64;
        let event = CoverageEvent::Register {
            doc_id: doc_id.clone(),
            canonical_key: canonical_key.clone(),
            name: name.clone(),
            source_url: source_url.clone(),
            revision,
            content_hash: content_hash.clone(),
            text_bytes,
            char_count,
            empty,
            required: req.required,
            sections: sections.clone(),
        };
        let note = ledger.push_coverage_event(NoteKind::DocRegister, agent, &doc_id, event, now)?;
        Ok((
            Some(note.clone()),
            RegisterOutcome {
                doc_id,
                canonical_key,
                name,
                source_url,
                revision,
                content_hash,
                text_bytes,
                char_count,
                empty,
                required: req.required,
                sections,
                read_status: ReadStatus::Unread,
                coverage_bps: 0,
                coverage_pct: 0.0,
                evidence_verified,
                duplicate: false,
                changed: true,
                invalidated_reads: false,
                seq: Some(note.seq),
            },
        ))
    }
}

/// Record self-reported reading progress for the launcher-fixed agent against
/// an explicit revision (CAS). Strictly rejects unknown section IDs.
pub fn apply_mark_read(
    ledger: &mut Ledger,
    agent: &str,
    req: MarkReadRequest<'_>,
    now: u64,
) -> Result<(Note, MarkReadOutcome), String> {
    if !valid_agent_id(agent) {
        return Err("LEDGER_INVALID".to_string());
    }
    let state = compute_coverage(ledger);
    let Some(doc) = state.documents.get(req.doc_id) else {
        return Err("COVERAGE_DOC_NOT_FOUND".to_string());
    };
    if req.expected_revision != doc.revision {
        return Err("COVERAGE_REVISION_CONFLICT".to_string());
    }
    let valid_ids: HashSet<&str> = doc.sections.iter().map(|s| s.id.as_str()).collect();
    let deduped_ids: Vec<String> = if req.mark_all {
        if req.section_ids.is_some_and(|s| !s.is_empty()) {
            return Err("COVERAGE_INVALID".to_string());
        }
        Vec::new()
    } else {
        let Some(raw) = req.section_ids else {
            return Err("COVERAGE_INVALID".to_string());
        };
        if raw.is_empty() {
            return Err("COVERAGE_INVALID".to_string());
        }
        let mut seen = HashSet::new();
        let mut out = Vec::with_capacity(raw.len());
        for sid in raw {
            let trimmed = sid.trim();
            if trimmed.is_empty() || !valid_ids.contains(trimmed) {
                return Err("COVERAGE_UNKNOWN_SECTION".to_string());
            }
            if seen.insert(trimmed) {
                out.push(trimmed.to_string());
            }
        }
        out
    };

    let event = CoverageEvent::MarkRead {
        doc_id: doc.doc_id.clone(),
        revision: doc.revision,
        section_ids: deduped_ids,
        mark_all: req.mark_all,
    };
    let note = ledger.push_coverage_event(NoteKind::DocRead, agent, &doc.doc_id, event, now)?;
    let updated = compute_coverage(ledger);
    let udoc = updated
        .documents
        .get(req.doc_id)
        .ok_or_else(|| "LEDGER_CORRUPT".to_string())?;
    let aprogress = udoc
        .agents
        .iter()
        .find(|a| a.agent.eq_ignore_ascii_case(agent))
        .ok_or_else(|| "LEDGER_CORRUPT".to_string())?;
    Ok((
        note.clone(),
        MarkReadOutcome {
            doc_id: udoc.doc_id.clone(),
            revision: udoc.revision,
            read_status: udoc.read_status,
            sections_read: udoc.sections_read.clone(),
            coverage_bps: udoc.coverage_bps,
            coverage_pct: udoc.coverage_pct,
            agent: aprogress.agent.clone(),
            agent_read_status: aprogress.read_status,
            agent_sections_read: aprogress.sections_read.clone(),
            agent_coverage_bps: aprogress.coverage_bps,
            agent_coverage_pct: aprogress.coverage_pct,
            evidence_verified: udoc.evidence_verified,
            seq: note.seq,
        },
    ))
}

fn serialized_len(val: &Value) -> usize {
    serde_json::to_string(val).map_or(usize::MAX, |s| s.len())
}

fn compact_doc_json(d: &DocumentState, section_limit: usize, reader_filter: Option<&str>) -> Value {
    let total_sections = d.sections.len();
    let sections: Vec<&SectionDef> = d.sections.iter().take(section_limit).collect();
    let sections_omitted = total_sections.saturating_sub(sections.len());

    let agents_iter = d
        .agents
        .iter()
        .filter(|a| reader_filter.is_none_or(|f| a.agent.eq_ignore_ascii_case(f)));
    let filtered_agents: Vec<&AgentReadProgress> = agents_iter.collect();
    let total_agents = filtered_agents.len();
    let agents: Vec<&AgentReadProgress> = filtered_agents
        .into_iter()
        .take(MAX_AGENTS_RETURNED_PER_DOC)
        .collect();
    let agents_omitted = total_agents.saturating_sub(agents.len());

    json!({
        "docId": d.doc_id,
        "name": d.name,
        "sourceUrl": d.source_url,
        "revision": d.revision,
        "contentHash": d.content_hash,
        "textBytes": d.text_bytes,
        "charCount": d.char_count,
        "empty": d.empty,
        "required": d.required,
        "readStatus": d.read_status,
        "coverageBps": d.coverage_bps,
        "coveragePct": d.coverage_pct,
        "evidenceVerified": d.evidence_verified,
        "boundFactSeqs": d.bound_fact_seqs,
        "invalidatedReadCount": d.invalidated_read_count,
        "sectionCount": total_sections,
        "sections": sections,
        "sectionsOmitted": sections_omitted,
        "sectionsRead": d.sections_read,
        "agentCount": total_agents,
        "agents": agents,
        "agentsOmitted": agents_omitted,
        "updatedSeq": d.updated_seq
    })
}

/// Produce a strictly byte-budgeted JSON coverage snapshot. Never overflows
/// `budget_bytes` when the minimal summary envelope itself fits.
pub fn bounded_snapshot(
    state: &CoverageState,
    doc_id: Option<&str>,
    reader_filter: Option<&str>,
    required_only: bool,
    limit: usize,
    section_limit: usize,
    budget_bytes: usize,
) -> Value {
    let summary = coverage_summary(state);
    let all_blockers = coverage_blockers(state);
    let total_blockers = all_blockers.len();

    let matched_docs: Vec<&DocumentState> = state
        .documents
        .values()
        .filter(|d| doc_id.is_none_or(|id| d.doc_id == id))
        .filter(|d| !required_only || d.required)
        .collect();
    let total_docs = matched_docs.len();

    let mut out_blockers: Vec<Value> = all_blockers
        .iter()
        .take(MAX_BLOCKERS_RETURNED)
        .filter_map(|b| serde_json::to_value(b).ok())
        .collect();
    let mut blockers_omitted = total_blockers.saturating_sub(out_blockers.len());

    let mut out_docs: Vec<Value> = Vec::new();
    let build = |docs: &[Value], blockers: &[Value], b_omit: usize| -> Value {
        let returned = docs.len();
        let omitted = total_docs.saturating_sub(returned);
        json!({
            "summary": summary,
            "totalDocs": total_docs,
            "returned": returned,
            "omitted": omitted,
            "truncated": omitted > 0 || b_omit > 0,
            "blockers": blockers,
            "blockersOmitted": b_omit,
            "documents": docs
        })
    };

    // Trim blockers first if the budget is extremely tight.
    while !out_blockers.is_empty()
        && serialized_len(&build(&[], &out_blockers, blockers_omitted)) > budget_bytes
    {
        out_blockers.pop();
        blockers_omitted += 1;
    }

    for d in matched_docs.into_iter().take(limit) {
        out_docs.push(compact_doc_json(d, section_limit, reader_filter));
        if serialized_len(&build(&out_docs, &out_blockers, blockers_omitted)) > budget_bytes {
            out_docs.pop();
            break;
        }
    }

    build(&out_docs, &out_blockers, blockers_omitted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::{scope_key, ExtractRecord};

    fn seed(l: &mut Ledger, url: &str, text: &str) -> String {
        let (h, b, _) = content_fingerprint(text);
        l.add_extract(ExtractRecord {
            hash: h.clone(),
            url: url.to_string(),
            ts: 1,
            bytes: b,
            truncated: false,
            prev: None,
            mac: None,
        });
        h
    }

    #[test]
    fn another_agent_cannot_make_a_required_document_optional() {
        fn req(required: bool, expected_revision: Option<u64>) -> RegisterDocRequest<'static> {
            RegisterDocRequest {
                name: "Spec.md",
                source_url: None,
                text: Some("# A\nbody"),
                content_hash: None,
                text_bytes: None,
                sections: None,
                required,
                expected_revision,
            }
        }
        let mut l = Ledger::default();
        let (_, out) = apply_register(&mut l, "alice", req(true, None), 1).unwrap();
        assert_eq!(
            apply_register(&mut l, "bob", req(false, Some(1)), 2).unwrap_err(),
            "COVERAGE_REQUIRED_LOCKED"
        );
        assert!(compute_coverage(&l).documents[&out.doc_id].required);
        assert!(apply_register(&mut l, "alice", req(false, Some(1)), 3).is_ok());
    }

    #[test]
    fn empty_document_starts_unread_and_zero_percent() {
        let mut l = Ledger::default();
        let (_, out) = apply_register(
            &mut l,
            "agent-a",
            RegisterDocRequest {
                name: "Empty.md",
                source_url: None,
                text: Some(""),
                content_hash: None,
                text_bytes: None,
                sections: None,
                required: true,
                expected_revision: None,
            },
            10,
        )
        .unwrap();
        assert!(out.empty);
        assert_eq!(out.read_status, ReadStatus::Unread);
        assert_eq!(out.coverage_pct, 0.0);
        assert!(!out.evidence_verified);
        let st = compute_coverage(&l);
        assert!(!coverage_summary(&st).required_docs_complete);
        // Empty sectionIds refused; explicit markAll acknowledges without verifying evidence.
        assert_eq!(
            apply_mark_read(
                &mut l,
                "agent-a",
                MarkReadRequest {
                    doc_id: &out.doc_id,
                    expected_revision: 1,
                    section_ids: Some(&[]),
                    mark_all: false,
                },
                11,
            )
            .unwrap_err(),
            "COVERAGE_INVALID"
        );
        let (_, mr) = apply_mark_read(
            &mut l,
            "agent-a",
            MarkReadRequest {
                doc_id: &out.doc_id,
                expected_revision: 1,
                section_ids: None,
                mark_all: true,
            },
            12,
        )
        .unwrap();
        assert_eq!(mr.read_status, ReadStatus::FullyRead);
        assert!(!mr.evidence_verified);
    }

    #[test]
    fn duplicate_doc_dedups_and_duplicate_sections_rejected() {
        let mut l = Ledger::default();
        let (_, first) = apply_register(
            &mut l,
            "a",
            RegisterDocRequest {
                name: "Spec.md",
                source_url: Some("https://Docs.Example.com:443/spec/"),
                text: Some("# Intro\nhello"),
                content_hash: None,
                text_bytes: None,
                sections: None,
                required: true,
                expected_revision: None,
            },
            10,
        )
        .unwrap();
        let (note, second) = apply_register(
            &mut l,
            "b",
            RegisterDocRequest {
                name: "Spec.md",
                source_url: Some("https://docs.example.com/spec#frag"),
                text: Some("# Intro\nhello"),
                content_hash: None,
                text_bytes: None,
                sections: None,
                required: true,
                expected_revision: None,
            },
            11,
        )
        .unwrap();
        assert!(note.is_none());
        assert!(second.duplicate);
        assert!(!second.changed);
        assert_eq!(first.doc_id, second.doc_id);
        assert_eq!(l.notes().len(), 1);

        // Explicit duplicate section identifiers rejected.
        let err = apply_register(
            &mut l,
            "a",
            RegisterDocRequest {
                name: "Dup.md",
                source_url: None,
                text: Some("body"),
                content_hash: None,
                text_bytes: None,
                sections: Some(&["Summary".into(), " summary ".into()]),
                required: true,
                expected_revision: None,
            },
            12,
        )
        .unwrap_err();
        assert_eq!(err, "COVERAGE_DUPLICATE_SECTION");

        // Auto-detected duplicate markdown headings get distinct deterministic IDs.
        let secs = detect_markdown_sections("# Notes\na\n## Notes\nb\n### Notes\nc").unwrap();
        assert_eq!(secs.len(), 3);
        let ids: HashSet<&str> = secs.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids.len(), 3);
    }

    #[test]
    fn unknown_section_partial_full_and_revision_invalidation() {
        let mut l = Ledger::default();
        let (_, d) = apply_register(
            &mut l,
            "a",
            RegisterDocRequest {
                name: "Guide.md",
                source_url: None,
                text: Some("# One\n1\n## Two\n2\n## Three\n3"),
                content_hash: None,
                text_bytes: None,
                sections: None,
                required: true,
                expected_revision: None,
            },
            1,
        )
        .unwrap();
        assert_eq!(
            apply_mark_read(
                &mut l,
                "a",
                MarkReadRequest {
                    doc_id: &d.doc_id,
                    expected_revision: 1,
                    section_ids: Some(&["sec_fake".into()]),
                    mark_all: false,
                },
                2,
            )
            .unwrap_err(),
            "COVERAGE_UNKNOWN_SECTION"
        );
        let (_, p) = apply_mark_read(
            &mut l,
            "a",
            MarkReadRequest {
                doc_id: &d.doc_id,
                expected_revision: 1,
                section_ids: Some(&[d.sections[0].id.clone()]),
                mark_all: false,
            },
            3,
        )
        .unwrap();
        assert_eq!(p.read_status, ReadStatus::PartiallyRead);
        assert_eq!(p.coverage_bps, 3333);
        let (_, full) = apply_mark_read(
            &mut l,
            "b",
            MarkReadRequest {
                doc_id: &d.doc_id,
                expected_revision: 1,
                section_ids: Some(&[d.sections[1].id.clone(), d.sections[2].id.clone()]),
                mark_all: false,
            },
            4,
        )
        .unwrap();
        assert_eq!(full.read_status, ReadStatus::FullyRead);
        assert_eq!(full.coverage_bps, 10_000);
        assert_eq!(full.agent_coverage_bps, 6666);

        // Changing content without CAS fails.
        assert_eq!(
            apply_register(
                &mut l,
                "a",
                RegisterDocRequest {
                    name: "Guide.md",
                    source_url: None,
                    text: Some("# One\nCHANGED"),
                    content_hash: None,
                    text_bytes: None,
                    sections: None,
                    required: true,
                    expected_revision: None,
                },
                5,
            )
            .unwrap_err(),
            "COVERAGE_REVISION_CONFLICT"
        );

        // Changing content WITH CAS bumps revision and invalidates prior reads.
        let (_, rev2) = apply_register(
            &mut l,
            "a",
            RegisterDocRequest {
                name: "Guide.md",
                source_url: None,
                text: Some("# One\nCHANGED"),
                content_hash: None,
                text_bytes: None,
                sections: None,
                required: true,
                expected_revision: Some(1),
            },
            6,
        )
        .unwrap();
        assert_eq!(rev2.revision, 2);
        assert!(rev2.invalidated_reads);
        assert_eq!(rev2.read_status, ReadStatus::Unread);
        let st = compute_coverage(&l);
        assert_eq!(coverage_summary(&st).invalidated_read_events, 3);
        // Stale read on revision 1 is rejected.
        assert_eq!(
            apply_mark_read(
                &mut l,
                "a",
                MarkReadRequest {
                    doc_id: &d.doc_id,
                    expected_revision: 1,
                    section_ids: Some(&[d.sections[0].id.clone()]),
                    mark_all: false,
                },
                7,
            )
            .unwrap_err(),
            "COVERAGE_REVISION_CONFLICT"
        );
    }

    #[test]
    fn unicode_large_doc_no_persisted_content_and_bound_facts() {
        let mut l = Ledger::default();
        let url = "https://src.example/uni";
        let text = format!("# 日本語見出し\n{}\n## Résumé\nfin", "あ".repeat(1_000_000));
        let h = seed(&mut l, url, &text);
        let scope = scope_key(url, None).unwrap();
        let fact = l
            .note(
                NoteKind::Fact,
                "a",
                &scope,
                Some("verified claim"),
                Some(url),
                Some(&h),
                1,
            )
            .unwrap();
        let (note, out) = apply_register(
            &mut l,
            "a",
            RegisterDocRequest {
                name: "Unicode Large.md",
                source_url: Some(url),
                text: Some(&text),
                content_hash: None,
                text_bytes: None,
                sections: None,
                required: true,
                expected_revision: None,
            },
            2,
        )
        .unwrap();
        let stored = serde_json::to_string(&note.unwrap()).unwrap();
        assert!(
            stored.len() < 1024,
            "persisted event too large: {}",
            stored.len()
        );
        assert!(!stored.contains("あああ"));
        assert!(out.evidence_verified);
        assert_eq!(out.text_bytes, text.len());
        assert_eq!(out.char_count, Some(text.chars().count()));
        assert_eq!(out.sections.len(), 2);
        let st = compute_coverage(&l);
        let doc = st.documents.get(&out.doc_id).unwrap();
        assert_eq!(doc.bound_fact_seqs, vec![fact.seq]);
    }
}
