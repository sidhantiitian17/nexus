//! Native deterministic read-only research synthesis over the authenticated swarm ledger.
//!
//! Adapted and hardened after inspecting `@iqidis/blackboard-mcp`
//! (`packages/blackboard-mcp/src/index.ts` `bb_synthesis` and
//! `packages/blackboard-mcp/src/render/fmt.ts` `renderSynthesis`) and
//! `src/swarm/synthesis_packet.py` in `dl1683/irys-stateful-swarms` (MIT commit
//! `df4904836f9132288ecc110192798d59ab00f943`, Copyright (c) 2026 Devansh;
//! no code copied).
//!
//! Hardened differences from IRYS `bb_synthesis`:
//! - **Single readiness authority**: reuses `convergence::evaluate_from_facts`
//!   and `research::evaluate_facts` directly; no heuristic confidence threshold,
//!   no `convergenceScore`, no override or bypass flag.
//! - **Verified-only separation**: only `FACT` notes that are evidence-bound,
//!   undisputed, and independently corroborated (via
//!   `ledger::corroboration_valid`) appear in `verifiedFindings`. Disputed,
//!   unconfirmed, and unverified facts are strictly segregated into `disputes`
//!   and `missingInfo`.
//! - **No invented citations**: `citations` contains only real recorded
//!   `citation_url` + `extract_hash` pairs from ledger notes, flagged with
//!   live `ledger::evidence_bound` verification status.
//! - **Safe Markdown**: all untrusted dynamic text passes through `md_safe`
//!   (strips ANSI escapes, C0/C1 controls, Unicode bidi/zero-width chars,
//!   collapses whitespace, truncates on UTF-8 char boundaries, and escapes
//!   HTML/Markdown metacharacters) before rendering under fixed headings.
//! - **Explicit truncation & strict byte budgets**: trims lowest-priority
//!   items first while keeping JSON and Markdown counts consistent, never
//!   overflowing `budget_bytes` when the minimal envelope fits.

use crate::convergence::{self, ConvergenceBlocker, DocumentGateSummary, GateSummary};
use crate::coverage::{self, ReadStatus};
use crate::ledger::{self, citation_host, Ledger, Note, NoteKind};
use crate::research;
use crate::signals::{self, SignalKind, SignalSeverity, SignalStatus};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub const DEFAULT_LIMIT: usize = 50;
pub const MAX_LIMIT: usize = 200;
pub const DEFAULT_BUDGET_BYTES: usize = 16 * 1024;
pub const MAX_BUDGET_BYTES: usize = 256 * 1024;

const MAX_FINDING_TEXT_BYTES: usize = 240;
const MAX_REASON_TEXT_BYTES: usize = 180;
const MAX_DOC_NAME_BYTES: usize = 80;
const MAX_SCOPE_BYTES: usize = 160;
const MAX_URL_DISPLAY_BYTES: usize = 180;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadinessSummary {
    pub ready: bool,
    pub converged: bool,
    pub status: &'static str,
    pub has_extended_events: bool,
    pub blocker_count: usize,
    pub evidence_registry_corrupt: bool,
    pub resolved_disputes: usize,
    pub gate_summary: GateSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceRef {
    pub bound: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub citation_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub citation_host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extract_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CorroborationSource {
    pub seq: u64,
    pub agent: String,
    pub citation_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub citation_host: Option<String>,
    pub extract_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndependentCorroboration {
    pub count: usize,
    pub sources: Vec<CorroborationSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifiedFinding {
    pub seq: u64,
    pub scope: String,
    pub agent: String,
    pub text: String,
    pub evidence: EvidenceRef,
    pub independent_corroboration: IndependentCorroboration,
    pub citation_ids: Vec<String>,
    pub resolved_disputes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CitationEntry {
    pub id: String,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    pub extract_hash: String,
    pub verified: bool,
    pub referenced_by: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisputeItem {
    pub fact_seq: u64,
    pub scope: String,
    pub fact_author: String,
    pub fact_text: String,
    pub dispute_seq: u64,
    pub disputer: String,
    pub reason: String,
    pub evidence_bound: bool,
    pub has_counter_evidence: bool,
    pub citation_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingInfoItem {
    pub kind: String,
    pub severity: String,
    pub status: String,
    #[serde(rename = "ref")]
    pub ref_id: String,
    pub text: String,
    pub evidence_bound: bool,
    pub citation_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guidance: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverageDocView {
    pub doc_id: String,
    pub name: String,
    pub revision: u64,
    pub required: bool,
    pub read_status: ReadStatus,
    pub coverage_pct: f64,
    pub evidence_verified: bool,
    pub bound_fact_count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverageSummaryView {
    #[serde(flatten)]
    pub gate: DocumentGateSummary,
    pub required_coverage_pct: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FollowUpItem {
    pub kind: String,
    pub severity: String,
    pub status: String,
    #[serde(rename = "ref")]
    pub ref_id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guidance: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SectionTruncation {
    pub total: usize,
    pub returned: usize,
    pub omitted: usize,
    pub truncated: bool,
}

impl SectionTruncation {
    fn from_counts(total: usize, returned: usize) -> Self {
        let omitted = total.saturating_sub(returned);
        Self {
            total,
            returned,
            omitted,
            truncated: omitted > 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CountsSummary {
    pub verified_findings: usize,
    pub citations: usize,
    pub disputes: usize,
    pub resolved_disputes: usize,
    pub unverified_facts: usize,
    pub unconfirmed_facts: usize,
    pub missing_info: usize,
    pub documents: usize,
    pub remaining_blockers: usize,
    pub follow_ups: usize,
    pub active_claims: usize,
}

#[derive(Debug, Clone)]
pub struct SynthesisData {
    pub readiness: ReadinessSummary,
    pub verified_findings: Vec<VerifiedFinding>,
    pub citations: Vec<CitationEntry>,
    pub disputes: Vec<DisputeItem>,
    pub missing_info: Vec<MissingInfoItem>,
    pub coverage_summary: CoverageSummaryView,
    pub documents: Vec<CoverageDocView>,
    pub remaining_blockers: Vec<ConvergenceBlocker>,
    pub follow_ups: Vec<FollowUpItem>,
    pub counts: CountsSummary,
}

/// Strip ANSI escape sequences, C0/C1 control characters, Unicode bidi
/// overrides/isolates, and zero-width characters; collapse whitespace to single
/// ASCII spaces.
fn sanitize_plain(s: &str) -> String {
    let mut cleaned = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    let mut prev_esc = false;
                    for next in chars.by_ref() {
                        if next == '\x07' || (prev_esc && next == '\\') {
                            break;
                        }
                        prev_esc = next == '\x1b';
                    }
                }
                _ => {}
            }
            continue;
        }
        if matches!(
            c,
            '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{2069}'
                | '\u{FEFF}'
        ) {
            continue;
        }
        if c == '\n' || c == '\r' || c == '\t' {
            cleaned.push(' ');
            continue;
        }
        if c.is_control() {
            continue;
        }
        cleaned.push(c);
    }
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// UTF-8 char-boundary-safe truncation with explicit `...` suffix.
fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    if max_bytes <= 3 {
        let mut end = max_bytes;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        return s[..end].to_string();
    }
    let mut end = max_bytes - 3;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &s[..end])
}

fn plain_snippet(s: &str, max_bytes: usize) -> String {
    truncate_utf8(&sanitize_plain(s), max_bytes)
}

/// Escape untrusted text for safe inline Markdown output (no HTML, links,
/// images, headings, fences, tables, ANSI escapes, bidi overrides, or CR/LF).
pub fn md_safe(s: &str, max_raw_bytes: usize) -> String {
    let snippet = plain_snippet(s, max_raw_bytes);
    let mut out = String::with_capacity(snippet.len());
    for c in snippet.chars() {
        if matches!(
            c,
            '\\' | '`' | '*' | '_' | '[' | ']' | '(' | ')' | '<' | '>' | '|' | '#' | '~' | '!'
        ) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn severity_rank(s: &str) -> u8 {
    match s {
        "CRITICAL" => 0,
        "HIGH" => 1,
        "MEDIUM" => 2,
        "LOW" => 3,
        _ => 4,
    }
}

fn status_rank(s: &str) -> u8 {
    match s {
        "OPEN" => 0,
        "ACKNOWLEDGED" => 1,
        _ => 2,
    }
}

struct CitationBuilder {
    entries: BTreeMap<(String, String), BTreeSet<String>>,
}

impl CitationBuilder {
    fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    fn record(&mut self, url: &str, hash: &str, ref_label: String) -> (String, String) {
        let key = (url.to_string(), hash.to_ascii_lowercase());
        self.entries
            .entry(key.clone())
            .or_default()
            .insert(ref_label);
        key
    }

    fn finalize(self, ledger: &Ledger) -> (Vec<CitationEntry>, HashMap<(String, String), String>) {
        let mut list = Vec::with_capacity(self.entries.len());
        let mut ids = HashMap::with_capacity(self.entries.len());
        for (idx, ((url, hash), refs)) in self.entries.into_iter().enumerate() {
            let id = format!("cit:{}", idx + 1);
            let verified = ledger.evidence_bound(Some(&url), Some(&hash));
            let host = citation_host(&url);
            ids.insert((url.clone(), hash.clone()), id.clone());
            list.push(CitationEntry {
                id,
                url,
                host,
                extract_hash: hash,
                verified,
                referenced_by: refs.into_iter().collect(),
            });
        }
        (list, ids)
    }
}

/// Build the full deterministic synthesis projection from the authenticated
/// ledger, reusing `research::evaluate_facts`, `convergence::evaluate_from_facts`,
/// `coverage::compute_coverage`, and `signals::project_signals`.
pub fn project(ledger: &Ledger, now: u64) -> SynthesisData {
    let (fact_eval, fact_statuses) = research::evaluate_facts(ledger, now);
    let decision = convergence::evaluate_from_facts(ledger, &fact_eval);
    let cov_state = coverage::compute_coverage(ledger);
    let cov_sum = coverage::coverage_summary(&cov_state);
    let all_signals = signals::project_signals(ledger);

    let notes_by_seq: HashMap<u64, &Note> = ledger.notes().iter().map(|n| (n.seq, n)).collect();
    let facts_by_seq: HashMap<u64, &Note> = ledger
        .notes()
        .iter()
        .filter(|n| n.kind == NoteKind::Fact)
        .map(|n| (n.seq, n))
        .collect();

    // Identify validly resolved dispute seqs using the ledger's single validator.
    let mut resolved_dispute_seqs: HashSet<u64> = HashSet::new();
    for note in ledger.notes() {
        if note.kind != NoteKind::ResolveDispute {
            continue;
        }
        let (Some(fact_seq), Some(disp_seq), Some(corr_seq)) =
            (note.target_seq, note.dispute_seq, note.corroboration_seq)
        else {
            continue;
        };
        let (Some(&fact), Some(&disp), Some(&corr)) = (
            facts_by_seq.get(&fact_seq),
            notes_by_seq.get(&disp_seq),
            notes_by_seq.get(&corr_seq),
        ) else {
            continue;
        };
        if ledger::dispute_resolution_valid(ledger, note, fact, disp, corr) {
            resolved_dispute_seqs.insert(disp_seq);
        }
    }

    let mut valid_corrobs_by_fact: BTreeMap<u64, Vec<&Note>> = BTreeMap::new();
    let mut active_disputes_by_fact: BTreeMap<u64, Vec<&Note>> = BTreeMap::new();
    for note in ledger.notes() {
        match (note.kind, note.target_seq) {
            (NoteKind::Corroborate, Some(target)) => {
                if let Some(&fact) = facts_by_seq.get(&target) {
                    if ledger::corroboration_valid(ledger, note, fact) {
                        valid_corrobs_by_fact.entry(target).or_default().push(note);
                    }
                }
            }
            (NoteKind::Dispute, Some(target)) if !resolved_dispute_seqs.contains(&note.seq) => {
                active_disputes_by_fact
                    .entry(target)
                    .or_default()
                    .push(note);
            }
            _ => {}
        }
    }
    for list in valid_corrobs_by_fact.values_mut() {
        list.sort_by_key(|n| n.seq);
    }
    for list in active_disputes_by_fact.values_mut() {
        list.sort_by_key(|n| n.seq);
    }

    // Collect only real citations from ledger records (never invent any).
    let mut cit_builder = CitationBuilder::new();
    let mut fact_cit_key: HashMap<u64, (String, String)> = HashMap::new();
    let mut note_cit_key: HashMap<u64, (String, String)> = HashMap::new();

    for fs in &fact_statuses {
        if let Some(&fact_note) = facts_by_seq.get(&fs.seq) {
            if let (Some(url), Some(hash)) = (
                fact_note.citation_url.as_deref(),
                fact_note.extract_hash.as_deref(),
            ) {
                let key = cit_builder.record(url, hash, format!("fact:{}", fs.seq));
                fact_cit_key.insert(fs.seq, key);
            }
        }
        if fs.status == "CORROBORATED" {
            if let Some(corrobs) = valid_corrobs_by_fact.get(&fs.seq) {
                for c in corrobs {
                    if let (Some(url), Some(hash)) =
                        (c.citation_url.as_deref(), c.extract_hash.as_deref())
                    {
                        let key = cit_builder.record(url, hash, format!("corr:{}", c.seq));
                        note_cit_key.insert(c.seq, key);
                    }
                }
            }
        }
        if fs.status == "DISPUTED" {
            if let Some(disps) = active_disputes_by_fact.get(&fs.seq) {
                for d in disps {
                    if let (Some(url), Some(hash)) =
                        (d.citation_url.as_deref(), d.extract_hash.as_deref())
                    {
                        let key = cit_builder.record(url, hash, format!("dispute:{}", d.seq));
                        note_cit_key.insert(d.seq, key);
                    }
                }
            }
        }
    }

    let (citations, cit_ids) = cit_builder.finalize(ledger);

    // 1. Verified findings (STRICTLY status == "CORROBORATED" with bound evidence
    //    and >= 1 valid independent corroboration).
    let mut verified_findings: Vec<VerifiedFinding> = Vec::new();
    let mut disputes: Vec<DisputeItem> = Vec::new();
    let mut missing_info: Vec<MissingInfoItem> = Vec::new();

    for fs in &fact_statuses {
        let Some(&fact_note) = facts_by_seq.get(&fs.seq) else {
            continue;
        };
        let fact_cit_id = fact_cit_key
            .get(&fs.seq)
            .and_then(|k| cit_ids.get(k))
            .cloned();
        match fs.status.as_str() {
            "CORROBORATED" => {
                if !fs.evidence_bound || fs.disputes > 0 {
                    continue;
                }
                let mut sources: Vec<CorroborationSource> = Vec::new();
                let mut cids: BTreeSet<String> = BTreeSet::new();
                if let Some(ref cid) = fact_cit_id {
                    cids.insert(cid.clone());
                }
                if let Some(corrobs) = valid_corrobs_by_fact.get(&fs.seq) {
                    for c in corrobs {
                        let Some(cid) = note_cit_key.get(&c.seq).and_then(|k| cit_ids.get(k))
                        else {
                            continue;
                        };
                        let Some(hash) = c.extract_hash.as_deref() else {
                            continue;
                        };
                        cids.insert(cid.clone());
                        sources.push(CorroborationSource {
                            seq: c.seq,
                            agent: c.agent.clone(),
                            citation_id: cid.clone(),
                            citation_host: c.citation_url.as_deref().and_then(citation_host),
                            extract_hash: hash.to_ascii_lowercase(),
                        });
                    }
                }
                if sources.is_empty() {
                    continue;
                }
                verified_findings.push(VerifiedFinding {
                    seq: fs.seq,
                    scope: plain_snippet(&fs.scope, MAX_SCOPE_BYTES),
                    agent: fs.agent.clone(),
                    text: plain_snippet(
                        fact_note.text.as_deref().unwrap_or(""),
                        MAX_FINDING_TEXT_BYTES,
                    ),
                    evidence: EvidenceRef {
                        bound: true,
                        citation_id: fact_cit_id,
                        citation_host: fs.citation_host.clone(),
                        extract_hash: fact_note
                            .extract_hash
                            .as_deref()
                            .map(str::to_ascii_lowercase),
                    },
                    independent_corroboration: IndependentCorroboration {
                        count: sources.len(),
                        sources,
                    },
                    citation_ids: cids.into_iter().collect(),
                    resolved_disputes: fs.resolved_disputes,
                });
            }
            "DISPUTED" => {
                if let Some(disps) = active_disputes_by_fact.get(&fs.seq) {
                    for d in disps {
                        let mut cids: BTreeSet<String> = BTreeSet::new();
                        if let Some(ref cid) = fact_cit_id {
                            cids.insert(cid.clone());
                        }
                        if let Some(cid) = note_cit_key.get(&d.seq).and_then(|k| cit_ids.get(k)) {
                            cids.insert(cid.clone());
                        }
                        let has_counter = d.citation_url.is_some()
                            && d.extract_hash.is_some()
                            && ledger.evidence_bound(
                                d.citation_url.as_deref(),
                                d.extract_hash.as_deref(),
                            );
                        disputes.push(DisputeItem {
                            fact_seq: fs.seq,
                            scope: plain_snippet(&fs.scope, MAX_SCOPE_BYTES),
                            fact_author: fs.agent.clone(),
                            fact_text: plain_snippet(
                                fact_note.text.as_deref().unwrap_or(""),
                                MAX_FINDING_TEXT_BYTES,
                            ),
                            dispute_seq: d.seq,
                            disputer: d.agent.clone(),
                            reason: plain_snippet(
                                d.text.as_deref().unwrap_or(""),
                                MAX_REASON_TEXT_BYTES,
                            ),
                            evidence_bound: fs.evidence_bound,
                            has_counter_evidence: has_counter,
                            citation_ids: cids.into_iter().collect(),
                        });
                    }
                }
            }
            "UNVERIFIED" => {
                let mut cids = Vec::new();
                if let Some(cid) = fact_cit_id {
                    cids.push(cid);
                }
                missing_info.push(MissingInfoItem {
                    kind: "UNVERIFIED_FACT".to_string(),
                    severity: "HIGH".to_string(),
                    status: "UNVERIFIED".to_string(),
                    ref_id: format!("fact:{}", fs.seq),
                    text: plain_snippet(
                        fact_note.text.as_deref().unwrap_or(""),
                        MAX_REASON_TEXT_BYTES,
                    ),
                    evidence_bound: false,
                    citation_ids: cids,
                    guidance: None,
                });
            }
            "UNCONFIRMED" => {
                let mut cids = Vec::new();
                if let Some(cid) = fact_cit_id {
                    cids.push(cid);
                }
                missing_info.push(MissingInfoItem {
                    kind: "UNCONFIRMED_FACT".to_string(),
                    severity: "MEDIUM".to_string(),
                    status: "UNCONFIRMED".to_string(),
                    ref_id: format!("fact:{}", fs.seq),
                    text: plain_snippet(
                        fact_note.text.as_deref().unwrap_or(""),
                        MAX_REASON_TEXT_BYTES,
                    ),
                    evidence_bound: true,
                    citation_ids: cids,
                    guidance: None,
                });
            }
            _ => {}
        }
    }
    verified_findings.sort_by_key(|f| f.seq);
    disputes.sort_by_key(|d| (d.fact_seq, d.dispute_seq));

    // 2. Coverage documents (required first, then optional; sorted by doc_id).
    let mut documents: Vec<CoverageDocView> = Vec::with_capacity(cov_state.documents.len());
    for doc in cov_state.documents.values() {
        let name = plain_snippet(&doc.name, MAX_DOC_NAME_BYTES);
        if doc.required && (doc.read_status != ReadStatus::FullyRead || !doc.evidence_verified) {
            let reason = match (doc.read_status, doc.evidence_verified) {
                (ReadStatus::Unread, false) => {
                    format!(
                        "Required document '{name}' (rev {}) is unread and unverified",
                        doc.revision
                    )
                }
                (ReadStatus::PartiallyRead, false) => {
                    format!(
                        "Required document '{name}' (rev {}) is partially read ({:.2}%) and unverified",
                        doc.revision, doc.coverage_pct
                    )
                }
                (ReadStatus::FullyRead, false) => {
                    format!("Required document '{name}' (rev {}) is fully read but not extract-verified", doc.revision)
                }
                (ReadStatus::Unread, true) => {
                    format!(
                        "Required document '{name}' (rev {}) is unread on current revision",
                        doc.revision
                    )
                }
                (ReadStatus::PartiallyRead, true) => {
                    format!(
                        "Required document '{name}' (rev {}) is partially read ({:.2}%)",
                        doc.revision, doc.coverage_pct
                    )
                }
                (ReadStatus::FullyRead, true) => unreachable!(),
            };
            missing_info.push(MissingInfoItem {
                kind: "REQUIRED_DOC_INCOMPLETE".to_string(),
                severity: "HIGH".to_string(),
                status: match doc.read_status {
                    ReadStatus::Unread => "UNREAD",
                    ReadStatus::PartiallyRead => "PARTIALLY_READ",
                    ReadStatus::FullyRead => "UNVERIFIED",
                }
                .to_string(),
                ref_id: format!("doc:{}", doc.doc_id),
                text: plain_snippet(&reason, MAX_REASON_TEXT_BYTES),
                evidence_bound: doc.evidence_verified,
                citation_ids: Vec::new(),
                guidance: None,
            });
        }
        documents.push(CoverageDocView {
            doc_id: doc.doc_id.clone(),
            name,
            revision: doc.revision,
            required: doc.required,
            read_status: doc.read_status,
            coverage_pct: doc.coverage_pct,
            evidence_verified: doc.evidence_verified,
            bound_fact_count: doc.bound_fact_seqs.len(),
        });
    }
    documents.sort_by(|a, b| (!a.required, &a.doc_id).cmp(&(!b.required, &b.doc_id)));

    // 3. Signals -> missing_info vs follow_ups (both OPEN and ACKNOWLEDGED are active).
    let mut follow_ups: Vec<FollowUpItem> = Vec::new();
    for sig in &all_signals {
        let status_str = match sig.status {
            SignalStatus::Open => "OPEN",
            SignalStatus::Acknowledged => "ACKNOWLEDGED",
            SignalStatus::Resolved | SignalStatus::Expired => continue,
        };
        let sev_str = match sig.severity {
            SignalSeverity::Critical => "CRITICAL",
            SignalSeverity::High => "HIGH",
            SignalSeverity::Medium => "MEDIUM",
            SignalSeverity::Low => "LOW",
        };
        let ref_id = format!("sig:{}", sig.seq);
        let text = plain_snippet(&sig.text, MAX_REASON_TEXT_BYTES);
        let guidance = Some(signals::resolution_guidance(sig.kind, sig.severity).to_string());
        match sig.kind {
            SignalKind::MissingEvidence
            | SignalKind::MissingCitation
            | SignalKind::KnowledgeGap
            | SignalKind::StaleFinding
            | SignalKind::Contradiction
            | SignalKind::SourceConflict => {
                missing_info.push(MissingInfoItem {
                    kind: sig.kind.as_str().to_string(),
                    severity: sev_str.to_string(),
                    status: status_str.to_string(),
                    ref_id,
                    text,
                    evidence_bound: sig.has_evidence,
                    citation_ids: Vec::new(),
                    guidance,
                });
            }
            SignalKind::FollowUp | SignalKind::UnresolvedQuestion => {
                follow_ups.push(FollowUpItem {
                    kind: sig.kind.as_str().to_string(),
                    severity: sev_str.to_string(),
                    status: status_str.to_string(),
                    ref_id,
                    text,
                    guidance,
                });
            }
        }
    }

    // Active claim leases are explicit follow-ups awaiting release/expiry.
    let mut active_claims = ledger.active_claims(now);
    active_claims.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let active_claim_count = active_claims.len();
    for (scope, holder, expiry) in active_claims {
        follow_ups.push(FollowUpItem {
            kind: "ACTIVE_CLAIM".to_string(),
            severity: "MEDIUM".to_string(),
            status: "OPEN".to_string(),
            ref_id: format!("claim:{holder}"),
            text: plain_snippet(
                &format!("Claim held by {holder} on {scope} until {expiry}"),
                MAX_REASON_TEXT_BYTES,
            ),
            guidance: None,
        });
    }

    missing_info.sort_by(|a, b| {
        (
            severity_rank(&a.severity),
            status_rank(&a.status),
            &a.kind,
            &a.ref_id,
        )
            .cmp(&(
                severity_rank(&b.severity),
                status_rank(&b.status),
                &b.kind,
                &b.ref_id,
            ))
    });
    follow_ups.sort_by(|a, b| {
        (
            severity_rank(&a.severity),
            status_rank(&a.status),
            &a.kind,
            &a.ref_id,
        )
            .cmp(&(
                severity_rank(&b.severity),
                status_rank(&b.status),
                &b.kind,
                &b.ref_id,
            ))
    });

    let remaining_blockers = decision.blockers;
    let readiness = ReadinessSummary {
        ready: decision.converged,
        converged: decision.converged,
        status: if decision.converged {
            "READY"
        } else {
            "NOT_READY"
        },
        has_extended_events: decision.has_extended_events,
        blocker_count: remaining_blockers.len(),
        evidence_registry_corrupt: fact_eval.evidence_registry_corrupt,
        resolved_disputes: fact_eval.resolved_disputes,
        gate_summary: decision.gate_summary,
    };

    let counts = CountsSummary {
        verified_findings: verified_findings.len(),
        citations: citations.len(),
        disputes: disputes.len(),
        resolved_disputes: fact_eval.resolved_disputes,
        unverified_facts: fact_eval.unverified,
        unconfirmed_facts: fact_eval.unconfirmed,
        missing_info: missing_info.len(),
        documents: documents.len(),
        remaining_blockers: remaining_blockers.len(),
        follow_ups: follow_ups.len(),
        active_claims: active_claim_count,
    };

    let coverage_summary = CoverageSummaryView {
        gate: readiness.gate_summary.documents.clone(),
        required_coverage_pct: cov_sum.required_coverage_pct,
    };

    SynthesisData {
        readiness,
        verified_findings,
        citations,
        disputes,
        missing_info,
        coverage_summary,
        documents,
        remaining_blockers,
        follow_ups,
        counts,
    }
}

#[allow(clippy::too_many_arguments)]
fn render_markdown(
    data: &SynthesisData,
    verified: &[VerifiedFinding],
    citations: &[CitationEntry],
    disputes: &[DisputeItem],
    missing: &[MissingInfoItem],
    docs: &[CoverageDocView],
    blockers: &[ConvergenceBlocker],
    follow_ups: &[FollowUpItem],
    trunc_sections: &[(&str, &SectionTruncation)],
    truncated: bool,
) -> String {
    let mut lines: Vec<String> = Vec::new();
    lines.push("# Research Synthesis".to_string());
    lines.push(String::new());

    lines.push("## Readiness".to_string());
    lines.push(format!(
        "- Status: {} (converged: {}, blockers: {}, evidenceRegistryCorrupt: {})",
        md_safe(data.readiness.status, 32),
        data.readiness.converged,
        data.readiness.blocker_count,
        data.readiness.evidence_registry_corrupt
    ));
    lines.push(format!(
        "- Facts: {} total, {} corroborated, {} disputed, {} resolved disputes, {} unverified, {} unconfirmed",
        data.counts.verified_findings + data.counts.disputes + data.counts.unverified_facts + data.counts.unconfirmed_facts,
        data.readiness.gate_summary.facts.corroborated,
        data.readiness.gate_summary.facts.disputed,
        data.counts.resolved_disputes,
        data.counts.unverified_facts,
        data.counts.unconfirmed_facts
    ));
    lines.push(String::new());

    lines.push("## Verified Findings".to_string());
    if verified.is_empty() {
        lines.push("- None.".to_string());
    } else {
        for f in verified {
            let cites = if f.citation_ids.is_empty() {
                "none".to_string()
            } else {
                f.citation_ids
                    .iter()
                    .map(|c| md_safe(c, 32))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            lines.push(format!(
                "- fact:{} [{}] (by {}, corroborations: {}, citations: {}) {}",
                f.seq,
                md_safe("VERIFIED", 16),
                md_safe(&f.agent, 64),
                f.independent_corroboration.count,
                cites,
                md_safe(&f.text, MAX_FINDING_TEXT_BYTES)
            ));
        }
    }
    lines.push(String::new());

    lines.push("## Evidence and Citations".to_string());
    if citations.is_empty() {
        lines.push("- None.".to_string());
    } else {
        for c in citations {
            lines.push(format!(
                "- {} [{}] {} (hash: {}, refs: {})",
                md_safe(&c.id, 32),
                if c.verified { "BOUND" } else { "UNVERIFIED" },
                md_safe(&c.url, MAX_URL_DISPLAY_BYTES),
                md_safe(&c.extract_hash, 64),
                c.referenced_by
                    .iter()
                    .map(|r| md_safe(r, 32))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    lines.push(String::new());

    lines.push("## Disputes".to_string());
    if disputes.is_empty() {
        lines.push("- None.".to_string());
    } else {
        for d in disputes {
            lines.push(format!(
                "- fact:{} dispute:{} (by {}, counterEvidence: {}): {} | claim: {}",
                d.fact_seq,
                d.dispute_seq,
                md_safe(&d.disputer, 64),
                d.has_counter_evidence,
                md_safe(&d.reason, MAX_REASON_TEXT_BYTES),
                md_safe(&d.fact_text, MAX_FINDING_TEXT_BYTES)
            ));
        }
    }
    lines.push(String::new());

    lines.push("## Missing Information".to_string());
    if missing.is_empty() {
        lines.push("- None.".to_string());
    } else {
        for m in missing {
            if let Some(ref g) = m.guidance {
                lines.push(format!(
                    "- {} [{} / {}] ({}): {} | {}",
                    md_safe(&m.ref_id, 64),
                    md_safe(&m.kind, 48),
                    md_safe(&m.status, 32),
                    md_safe(&m.severity, 16),
                    md_safe(&m.text, MAX_REASON_TEXT_BYTES),
                    md_safe(g, MAX_REASON_TEXT_BYTES)
                ));
            } else {
                lines.push(format!(
                    "- {} [{} / {}] ({}): {}",
                    md_safe(&m.ref_id, 64),
                    md_safe(&m.kind, 48),
                    md_safe(&m.status, 32),
                    md_safe(&m.severity, 16),
                    md_safe(&m.text, MAX_REASON_TEXT_BYTES)
                ));
            }
        }
    }
    lines.push(String::new());

    lines.push("## Coverage".to_string());
    lines.push(format!(
        "- Summary: {} total ({} required, {} optional), required coverage {:.2}%, complete: {}, verified: {}",
        data.coverage_summary.gate.total,
        data.coverage_summary.gate.required,
        data.coverage_summary.gate.optional,
        data.coverage_summary.required_coverage_pct,
        data.coverage_summary.gate.complete,
        data.coverage_summary.gate.verified
    ));
    for doc in docs {
        let status = match doc.read_status {
            ReadStatus::Unread => "unread",
            ReadStatus::PartiallyRead => "partially_read",
            ReadStatus::FullyRead => "fully_read",
        };
        lines.push(format!(
            "- {} ({}, rev {}, {}, {:.2}%, verified: {})",
            md_safe(&doc.name, MAX_DOC_NAME_BYTES),
            if doc.required { "required" } else { "optional" },
            doc.revision,
            status,
            doc.coverage_pct,
            doc.evidence_verified
        ));
    }
    lines.push(String::new());

    lines.push("## Remaining Blockers".to_string());
    if blockers.is_empty() {
        lines.push("- None.".to_string());
    } else {
        for b in blockers {
            lines.push(format!(
                "- [{}] {} ({}): {}",
                md_safe(&b.severity, 16),
                md_safe(&b.code, 48),
                md_safe(&b.ref_id, 64),
                md_safe(&b.explanation, MAX_REASON_TEXT_BYTES)
            ));
        }
    }
    lines.push(String::new());

    lines.push("## Follow-Ups".to_string());
    if follow_ups.is_empty() {
        lines.push("- None.".to_string());
    } else {
        for fu in follow_ups {
            if let Some(ref g) = fu.guidance {
                lines.push(format!(
                    "- {} [{} / {}] ({}): {} | {}",
                    md_safe(&fu.ref_id, 64),
                    md_safe(&fu.kind, 48),
                    md_safe(&fu.status, 32),
                    md_safe(&fu.severity, 16),
                    md_safe(&fu.text, MAX_REASON_TEXT_BYTES),
                    md_safe(g, MAX_REASON_TEXT_BYTES)
                ));
            } else {
                lines.push(format!(
                    "- {} [{} / {}] ({}): {}",
                    md_safe(&fu.ref_id, 64),
                    md_safe(&fu.kind, 48),
                    md_safe(&fu.status, 32),
                    md_safe(&fu.severity, 16),
                    md_safe(&fu.text, MAX_REASON_TEXT_BYTES)
                ));
            }
        }
    }

    if truncated {
        lines.push(String::new());
        lines.push("## Truncation".to_string());
        let parts: Vec<String> = trunc_sections
            .iter()
            .filter(|(_, s)| s.omitted > 0)
            .map(|(name, s)| format!("{name}: omitted {} of {}", s.omitted, s.total))
            .collect();
        if parts.is_empty() {
            lines.push("- Truncated due to byte budget.".to_string());
        } else {
            lines.push(format!(
                "- Truncated due to limit or byte budget ({}).",
                parts.join("; ")
            ));
        }
    }

    lines.join("\n")
}

fn serialized_len(val: &Value) -> usize {
    serde_json::to_string(val).map_or(usize::MAX, |s| s.len())
}

#[derive(Clone, Copy)]
struct SliceCaps {
    verified: usize,
    citations: usize,
    disputes: usize,
    missing: usize,
    docs: usize,
    blockers: usize,
    follow_ups: usize,
}

impl SliceCaps {
    fn total_kept(self) -> usize {
        self.verified
            + self.citations
            + self.disputes
            + self.missing
            + self.docs
            + self.blockers
            + self.follow_ups
    }
}

/// Minimal decision envelope guaranteed `<= 256` bytes even when
/// `evidence_registry_corrupt` is `true`, `status` is `NOT_READY`, and
/// `omitted` is `usize::MAX`.
fn minimal_envelope(data: &SynthesisData, omitted: usize) -> Value {
    let mut readiness = json!({
        "ready": data.readiness.ready,
        "converged": data.readiness.converged,
        "status": data.readiness.status
    });
    if data.readiness.evidence_registry_corrupt {
        readiness["evidenceRegistryCorrupt"] = json!(true);
    }
    json!({
        "readiness": readiness,
        "verifiedFindings": [],
        "truncation": {
            "truncated": true,
            "minimalEnvelopeOnly": true,
            "omitted": omitted
        },
        "markdown": format!("# Synthesis\n{} (trunc)", data.readiness.status)
    })
}

/// Serialize a strictly bounded deterministic synthesis report containing both
/// structured JSON and safe human-readable Markdown. Never overflows
/// `budget_bytes` when the minimal decision envelope fits.
pub fn bounded_report(data: &SynthesisData, limit: usize, budget_bytes: usize) -> Value {
    let mut caps = SliceCaps {
        verified: data.verified_findings.len().min(limit),
        citations: data.citations.len().min(limit),
        disputes: data.disputes.len().min(limit),
        missing: data.missing_info.len().min(limit),
        docs: data.documents.len().min(limit),
        blockers: data.remaining_blockers.len().min(limit),
        follow_ups: data.follow_ups.len().min(limit),
    };

    let build = |c: SliceCaps, include_markdown: bool, md_truncated: bool| -> Value {
        let vf = &data.verified_findings[..c.verified];
        let cit = &data.citations[..c.citations];
        let disp = &data.disputes[..c.disputes];
        let miss = &data.missing_info[..c.missing];
        let docs = &data.documents[..c.docs];
        let blk = &data.remaining_blockers[..c.blockers];
        let fu = &data.follow_ups[..c.follow_ups];

        let t_vf = SectionTruncation::from_counts(data.verified_findings.len(), vf.len());
        let t_cit = SectionTruncation::from_counts(data.citations.len(), cit.len());
        let t_disp = SectionTruncation::from_counts(data.disputes.len(), disp.len());
        let t_miss = SectionTruncation::from_counts(data.missing_info.len(), miss.len());
        let t_docs = SectionTruncation::from_counts(data.documents.len(), docs.len());
        let t_blk = SectionTruncation::from_counts(data.remaining_blockers.len(), blk.len());
        let t_fu = SectionTruncation::from_counts(data.follow_ups.len(), fu.len());

        let any_truncated = md_truncated
            || t_vf.truncated
            || t_cit.truncated
            || t_disp.truncated
            || t_miss.truncated
            || t_docs.truncated
            || t_blk.truncated
            || t_fu.truncated;

        let markdown = if include_markdown {
            render_markdown(
                data,
                vf,
                cit,
                disp,
                miss,
                docs,
                blk,
                fu,
                &[
                    ("verifiedFindings", &t_vf),
                    ("citations", &t_cit),
                    ("disputes", &t_disp),
                    ("missingInfo", &t_miss),
                    ("documents", &t_docs),
                    ("remainingBlockers", &t_blk),
                    ("followUps", &t_fu),
                ],
                any_truncated,
            )
        } else {
            format!(
                "# Research Synthesis\nStatus: {}{}",
                data.readiness.status,
                if any_truncated { " (Truncated)" } else { "" }
            )
        };

        json!({
            "readiness": data.readiness,
            "verifiedFindings": vf,
            "citations": cit,
            "disputes": disp,
            "missingInfo": miss,
            "coverage": {
                "summary": data.coverage_summary,
                "documents": docs
            },
            "remainingBlockers": blk,
            "followUps": fu,
            "counts": data.counts,
            "truncation": {
                "truncated": any_truncated,
                "budgetBytes": budget_bytes,
                "limit": limit,
                "minimalEnvelopeOnly": false,
                "markdownTruncated": md_truncated,
                "sections": {
                    "verifiedFindings": t_vf,
                    "citations": t_cit,
                    "disputes": t_disp,
                    "missingInfo": t_miss,
                    "documents": t_docs,
                    "remainingBlockers": t_blk,
                    "followUps": t_fu
                }
            },
            "markdown": markdown
        })
    };

    let mut candidate = build(caps, true, false);
    if serialized_len(&candidate) <= budget_bytes {
        return candidate;
    }

    // Drop lowest-priority items first so disputes, blockers, and missing info
    // survive longest under tight budgets.
    while caps.total_kept() > 0 {
        if caps.docs > 0 {
            caps.docs -= 1;
        } else if caps.follow_ups > 0 {
            caps.follow_ups -= 1;
        } else if caps.citations > 0 {
            caps.citations -= 1;
        } else if caps.verified > 0 {
            caps.verified -= 1;
        } else if caps.missing > 0 {
            caps.missing -= 1;
        } else if caps.disputes > 0 {
            caps.disputes -= 1;
        } else if caps.blockers > 0 {
            caps.blockers -= 1;
        }
        candidate = build(caps, true, false);
        if serialized_len(&candidate) <= budget_bytes {
            return candidate;
        }
    }

    // Try full structured JSON with compact safe Markdown header.
    candidate = build(caps, false, true);
    if serialized_len(&candidate) <= budget_bytes {
        return candidate;
    }

    // Minimal envelope guaranteed <= 256 bytes; explicitly flags truncation
    // and never lists unverified/disputed items as verified.
    let total_items = data.verified_findings.len()
        + data.citations.len()
        + data.disputes.len()
        + data.missing_info.len()
        + data.documents.len()
        + data.remaining_blockers.len()
        + data.follow_ups.len();
    minimal_envelope(data, total_items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::{scope_key, ExtractRecord, Note, SignalData};

    const H1: &str = "1111111111111111111111111111111111111111111111111111111111111111";
    const H2: &str = "2222222222222222222222222222222222222222222222222222222222222222";
    const H3: &str = "3333333333333333333333333333333333333333333333333333333333333333";

    fn seed(l: &mut Ledger, url: &str, hash: &str) {
        l.add_extract(ExtractRecord {
            hash: hash.to_string(),
            url: url.to_string(),
            ts: 1,
            bytes: 32,
            truncated: false,
            prev: None,
            mac: None,
        });
    }

    #[test]
    fn empty_ledger_is_deterministic_not_ready_and_has_zero_citations() {
        let l = Ledger::default();
        let d1 = project(&l, 100);
        let d2 = project(&l, 100);
        assert_eq!(
            serde_json::to_string(&bounded_report(&d1, 50, 16384)).unwrap(),
            serde_json::to_string(&bounded_report(&d2, 50, 16384)).unwrap()
        );
        assert!(!d1.readiness.ready);
        assert!(d1.verified_findings.is_empty());
        assert!(d1.citations.is_empty());
        assert_eq!(d1.remaining_blockers[0].code, "NO_FACTS");
    }

    #[test]
    fn md_safe_strips_ansi_bidi_controls_and_escapes_markdown_and_utf8() {
        let input = "\x1b[31mhi\x1b[0m \x1b]0;title\x07\u{202e}<b>[x](javascript:1)</b>\n## Fake `code` | a |";
        let escaped = md_safe(input, 200);
        assert!(!escaped.contains('\x1b'));
        assert!(!escaped.contains('\u{202e}'));
        assert!(!escaped.contains('\n'));
        assert!(!escaped.contains("<b>"));
        assert!(!escaped.contains("[x]("));
        assert!(!escaped.contains("`code`"));
        assert!(escaped.contains("\\<b\\>"));
        assert!(escaped.contains("\\#\\# Fake"));

        // Multibyte UTF-8 truncation must never panic or split a scalar value.
        let multi = "नमस्ते🚀नमस्ते🚀";
        let trunc = md_safe(multi, 10);
        assert!(trunc.ends_with("..."));
        assert!(trunc.is_char_boundary(trunc.len()));
    }

    #[test]
    fn unverified_unconfirmed_and_disputed_never_enter_verified_findings() {
        let mut l = Ledger::from_notes(vec![Note {
            seq: 1,
            ts: 10,
            kind: NoteKind::Fact,
            agent: "alice".into(),
            scope: "https://unbound.example/f".into(),
            text: Some("unbound claim".into()),
            citation_url: Some("https://unbound.example/f".into()),
            extract_hash: Some(H1.into()),
            lease_expiry: None,
            target_seq: None,
            dispute_seq: None,
            corroboration_seq: None,
            signal: None,
            coverage: None,
            iteration: None,
            prev: None,
            mac: None,
        }]);
        seed(&mut l, "https://solo.example/f", H2);
        seed(&mut l, "https://disp.example/f", H3);
        let s_solo = scope_key("https://solo.example/f", None).unwrap();
        l.note(
            NoteKind::Fact,
            "alice",
            &s_solo,
            Some("solo claim"),
            Some("https://solo.example/f"),
            Some(H2),
            11,
        )
        .unwrap();
        let s_disp = scope_key("https://disp.example/f", None).unwrap();
        let f_disp = l
            .note(
                NoteKind::Fact,
                "alice",
                &s_disp,
                Some("disputed claim"),
                Some("https://disp.example/f"),
                Some(H3),
                12,
            )
            .unwrap();
        l.dispute("bob", f_disp.seq, Some("conflicts"), None, None, 13)
            .unwrap();

        let data = project(&l, 50);
        assert!(!data.readiness.ready);
        assert!(data.verified_findings.is_empty());
        assert_eq!(data.disputes.len(), 1);
        assert_eq!(data.missing_info.len(), 2);
        let cit_unbound = data
            .citations
            .iter()
            .find(|c| c.extract_hash == H1)
            .unwrap();
        assert!(!cit_unbound.verified);
    }

    #[test]
    fn acknowledged_signal_stays_visible_and_blocks_readiness() {
        let mut l = Ledger::default();
        seed(&mut l, "https://a.example/f", H1);
        seed(&mut l, "https://b.example/f", H2);
        let s = scope_key("https://a.example/f", None).unwrap();
        let f = l
            .note(
                NoteKind::Fact,
                "alice",
                &s,
                Some("fact"),
                Some("https://a.example/f"),
                Some(H1),
                10,
            )
            .unwrap();
        l.corroborate(
            "bob",
            f.seq,
            Some("https://b.example/f"),
            Some(H2),
            None,
            11,
        )
        .unwrap();
        let mut notes = l.notes().to_vec();
        notes.push(Note {
            seq: 3,
            ts: 12,
            kind: NoteKind::Signal,
            agent: "carol".into(),
            scope: s.clone(),
            text: Some("check tail latency".into()),
            citation_url: None,
            extract_hash: None,
            lease_expiry: None,
            target_seq: None,
            dispute_seq: None,
            corroboration_seq: None,
            signal: Some(SignalData {
                kind: Some("FOLLOW_UP".into()),
                severity: Some("HIGH".into()),
                status: "OPEN".into(),
                fact_refs: vec![f.seq],
                source_refs: vec![],
                dedup_key: None,
            }),
            coverage: None,
            iteration: None,
            prev: None,
            mac: None,
        });
        notes.push(Note {
            seq: 4,
            ts: 13,
            kind: NoteKind::SignalUpdate,
            agent: "bob".into(),
            scope: s,
            text: Some("seen".into()),
            citation_url: None,
            extract_hash: None,
            lease_expiry: None,
            target_seq: Some(3),
            dispute_seq: None,
            corroboration_seq: None,
            signal: Some(SignalData {
                kind: None,
                severity: None,
                status: "ACKNOWLEDGED".into(),
                fact_refs: vec![],
                source_refs: vec![],
                dedup_key: None,
            }),
            coverage: None,
            iteration: None,
            prev: None,
            mac: None,
        });
        let mut rebuilt = Ledger::from_notes(notes);
        seed(&mut rebuilt, "https://a.example/f", H1);
        seed(&mut rebuilt, "https://b.example/f", H2);

        let data = project(&rebuilt, 50);
        assert!(!data.readiness.ready);
        assert_eq!(data.follow_ups.len(), 1);
        assert_eq!(data.follow_ups[0].status, "ACKNOWLEDGED");
    }

    #[test]
    fn tight_budget_never_overflows_256_bytes() {
        let mut l = Ledger::default();
        seed(&mut l, "https://a.example/f", H1);
        seed(&mut l, "https://b.example/f", H2);
        let s = scope_key("https://a.example/f", None).unwrap();
        let f = l
            .note(
                NoteKind::Fact,
                "alice",
                &s,
                Some("A long verified fact for testing strict minimal envelope budget bounds"),
                Some("https://a.example/f"),
                Some(H1),
                10,
            )
            .unwrap();
        l.corroborate(
            "bob",
            f.seq,
            Some("https://b.example/f"),
            Some(H2),
            None,
            11,
        )
        .unwrap();
        let data = project(&l, 50);
        for budget in [256usize, 512, 1024] {
            let v = bounded_report(&data, 50, budget);
            let bytes = serde_json::to_string(&v).unwrap().len();
            assert!(bytes <= budget, "budget {budget} got {bytes}: {v}");
            assert_eq!(v["truncation"]["truncated"], true);
        }
    }

    #[test]
    fn corrupt_registry_minimal_envelope_stays_within_256_bytes() {
        let mut l = Ledger::default();
        seed(&mut l, "https://a.example/f", H1);
        seed(&mut l, "https://b.example/f", H2);
        let s = scope_key("https://a.example/f", None).unwrap();
        let f = l
            .note(
                NoteKind::Fact,
                "alice",
                &s,
                Some("Verified baseline fact whose registry becomes corrupt"),
                Some("https://a.example/f"),
                Some(H1),
                10,
            )
            .unwrap();
        l.corroborate(
            "bob",
            f.seq,
            Some("https://b.example/f"),
            Some(H2),
            None,
            11,
        )
        .unwrap();
        let mut data = project(&l, 50);
        data.readiness.ready = false;
        data.readiness.converged = false;
        data.readiness.status = "NOT_READY";
        data.readiness.evidence_registry_corrupt = true;
        data.verified_findings.clear();

        let v = bounded_report(&data, 50, 256);
        let bytes = serde_json::to_string(&v).unwrap().len();
        assert!(
            bytes <= 256,
            "corrupt minimal envelope exceeded 256: {bytes} bytes: {v}"
        );
        assert_eq!(v["readiness"]["ready"], false);
        assert_eq!(v["readiness"]["converged"], false);
        assert_eq!(v["readiness"]["status"], "NOT_READY");
        assert_eq!(v["readiness"]["evidenceRegistryCorrupt"], true);
        assert!(v["verifiedFindings"].as_array().unwrap().is_empty());
        assert_eq!(v["truncation"]["truncated"], true);
        assert_eq!(v["truncation"]["minimalEnvelopeOnly"], true);

        // Worst-case realistic corrupt envelope with 1000 omitted items also fits <= 256.
        for i in 0..1000usize {
            data.follow_ups.push(FollowUpItem {
                kind: "FOLLOW_UP".into(),
                severity: "LOW".into(),
                status: "OPEN".into(),
                ref_id: format!("sig:{i}"),
                text: "filler".into(),
                guidance: None,
            });
        }
        let v_many = bounded_report(&data, 50, 256);
        let bytes_many = serde_json::to_string(&v_many).unwrap().len();
        assert!(
            bytes_many <= 256,
            "corrupt minimal envelope (1000+ items) exceeded 256: {bytes_many} bytes: {v_many}"
        );
        assert_eq!(v_many["readiness"]["evidenceRegistryCorrupt"], true);
        assert_eq!(v_many["truncation"]["minimalEnvelopeOnly"], true);
    }

    #[test]
    fn corrupt_registry_minimal_envelope_usize_max_fits_256_bytes() {
        let mut data = project(&Ledger::default(), 100);
        data.readiness.ready = false;
        data.readiness.converged = false;
        data.readiness.status = "NOT_READY";
        data.readiness.evidence_registry_corrupt = true;
        data.verified_findings.clear();

        let v = minimal_envelope(&data, usize::MAX);
        let bytes = serde_json::to_string(&v).unwrap().len();
        assert!(
            bytes <= 256,
            "corrupt minimal envelope (usize::MAX) exceeded 256: {bytes} bytes: {v}"
        );
        assert_eq!(v["readiness"]["ready"], false);
        assert_eq!(v["readiness"]["converged"], false);
        assert_eq!(v["readiness"]["status"], "NOT_READY");
        assert_eq!(v["readiness"]["evidenceRegistryCorrupt"], true);
        assert!(v["verifiedFindings"].as_array().unwrap().is_empty());
        assert_eq!(v["truncation"]["truncated"], true);
        assert_eq!(v["truncation"]["minimalEnvelopeOnly"], true);
        assert_eq!(v["truncation"]["omitted"], json!(usize::MAX));
    }

    #[test]
    fn protected_blocker_clears_only_after_evidence_backed_resolution() {
        let mut l = Ledger::default();
        seed(&mut l, "https://a.example/f", H1);
        seed(&mut l, "https://b.example/f", H2);
        seed(&mut l, "https://c.example/e", H3);
        let s = scope_key("https://a.example/f", None).unwrap();
        let f = l
            .note(
                NoteKind::Fact,
                "alice",
                &s,
                Some("baseline fact"),
                Some("https://a.example/f"),
                Some(H1),
                10,
            )
            .unwrap();
        l.corroborate(
            "bob",
            f.seq,
            Some("https://b.example/f"),
            Some(H2),
            None,
            11,
        )
        .unwrap();

        let rebuild = |notes: Vec<Note>| {
            let mut r = Ledger::from_notes(notes);
            seed(&mut r, "https://a.example/f", H1);
            seed(&mut r, "https://b.example/f", H2);
            seed(&mut r, "https://c.example/e", H3);
            r
        };

        let mut notes = l.notes().to_vec();
        let push_sig = |notes: &mut Vec<Note>,
                        kind: Option<&str>,
                        sev: Option<&str>,
                        status: &str,
                        text: &str,
                        target: Option<u64>,
                        cite: Option<&str>,
                        hash: Option<&str>|
         -> u64 {
            let seq = notes.last().map_or(1, |n| n.seq + 1);
            notes.push(Note {
                seq,
                ts: 20 + seq,
                kind: if target.is_some() {
                    NoteKind::SignalUpdate
                } else {
                    NoteKind::Signal
                },
                agent: if target.is_some() { "dave" } else { "carol" }.into(),
                scope: s.clone(),
                text: Some(text.into()),
                citation_url: cite.map(str::to_string),
                extract_hash: hash.map(str::to_string),
                lease_expiry: None,
                target_seq: target,
                dispute_seq: None,
                corroboration_seq: None,
                signal: Some(SignalData {
                    kind: kind.map(str::to_string),
                    severity: sev.map(str::to_string),
                    status: status.into(),
                    fact_refs: if status == "RESOLVED" {
                        vec![f.seq]
                    } else {
                        vec![]
                    },
                    source_refs: vec![],
                    dedup_key: None,
                }),
                coverage: None,
                iteration: None,
                prev: None,
                mac: None,
            });
            seq
        };

        let s_crit = push_sig(
            &mut notes,
            Some("KNOWLEDGE_GAP"),
            Some("CRITICAL"),
            "OPEN",
            "critical gap",
            None,
            None,
            None,
        );
        let s_miss = push_sig(
            &mut notes,
            Some("MISSING_EVIDENCE"),
            Some("LOW"),
            "OPEN",
            "missing evidence",
            None,
            None,
            None,
        );
        let d_open = project(&rebuild(notes.clone()), 100);
        assert!(!d_open.readiness.ready);
        assert_eq!(d_open.missing_info.len(), 2);

        // Acknowledge and attempt invalid EXPIRED (even with bound evidence) -> still blocked.
        push_sig(
            &mut notes,
            None,
            None,
            "ACKNOWLEDGED",
            "triaged",
            Some(s_miss),
            None,
            None,
        );
        push_sig(
            &mut notes,
            None,
            None,
            "EXPIRED",
            "cannot expire critical",
            Some(s_crit),
            Some("https://c.example/e"),
            Some(H3),
        );
        push_sig(
            &mut notes,
            None,
            None,
            "EXPIRED",
            "cannot expire missing evidence",
            Some(s_miss),
            None,
            None,
        );
        // Attempt RESOLVED without bound evidence -> still blocked.
        push_sig(
            &mut notes,
            None,
            None,
            "RESOLVED",
            "unsupported closure",
            Some(s_crit),
            None,
            None,
        );
        let d_blocked = project(&rebuild(notes.clone()), 100);
        assert!(!d_blocked.readiness.ready);
        assert_eq!(d_blocked.missing_info.len(), 2);
        assert!(d_blocked
            .remaining_blockers
            .iter()
            .any(|b| b.code == "CRITICAL_SIGNAL"));
        assert!(d_blocked
            .remaining_blockers
            .iter()
            .any(|b| b.code == "MISSING_REQUIRED_EVIDENCE"));

        // Evidence-backed resolution of first protected blocker keeps second blocking.
        push_sig(
            &mut notes,
            None,
            None,
            "RESOLVED",
            "resolved with evidence",
            Some(s_crit),
            Some("https://a.example/f"),
            Some(H1),
        );
        let d_partial = project(&rebuild(notes.clone()), 100);
        assert!(!d_partial.readiness.ready);
        assert_eq!(d_partial.missing_info.len(), 1);
        assert!(d_partial
            .remaining_blockers
            .iter()
            .all(|b| b.code != "CRITICAL_SIGNAL"));
        assert!(d_partial
            .remaining_blockers
            .iter()
            .any(|b| b.code == "MISSING_REQUIRED_EVIDENCE"));

        // Evidence-backed resolution of final protected blocker clears synthesis to READY.
        push_sig(
            &mut notes,
            None,
            None,
            "RESOLVED",
            "resolved missing evidence",
            Some(s_miss),
            Some("https://a.example/f"),
            Some(H1),
        );
        let d_ready = project(&rebuild(notes), 100);
        assert!(d_ready.readiness.ready);
        assert!(d_ready.readiness.converged);
        assert!(d_ready.missing_info.is_empty());
        assert!(d_ready.remaining_blockers.is_empty());
        assert_eq!(d_ready.verified_findings.len(), 1);
    }

    #[test]
    fn synthesis_signal_guidance_matches_shared_expiry_policy() {
        let all_kinds = [
            "KNOWLEDGE_GAP",
            "CONTRADICTION",
            "MISSING_CITATION",
            "FOLLOW_UP",
            "MISSING_EVIDENCE",
            "SOURCE_CONFLICT",
            "UNRESOLVED_QUESTION",
            "STALE_FINDING",
        ];
        let all_severities = ["LOW", "MEDIUM", "HIGH", "CRITICAL"];
        for kind in all_kinds {
            for sev in all_severities {
                let protected = sev == "CRITICAL"
                    || matches!(kind, "MISSING_EVIDENCE" | "MISSING_CITATION")
                    || (sev == "HIGH" && matches!(kind, "CONTRADICTION" | "SOURCE_CONFLICT"));
                let mut l = Ledger::default();
                seed(&mut l, "https://a.example/f", H1);
                seed(&mut l, "https://b.example/f", H2);
                let s = scope_key("https://a.example/f", None).unwrap();
                let f = l
                    .note(
                        NoteKind::Fact,
                        "alice",
                        &s,
                        Some("baseline fact"),
                        Some("https://a.example/f"),
                        Some(H1),
                        10,
                    )
                    .unwrap();
                l.corroborate(
                    "bob",
                    f.seq,
                    Some("https://b.example/f"),
                    Some(H2),
                    None,
                    11,
                )
                .unwrap();
                let mut notes = l.notes().to_vec();
                notes.push(Note {
                    seq: 3,
                    ts: 12,
                    kind: NoteKind::Signal,
                    agent: "carol".into(),
                    scope: s,
                    text: Some("policy guidance item".into()),
                    citation_url: None,
                    extract_hash: None,
                    lease_expiry: None,
                    target_seq: None,
                    dispute_seq: None,
                    corroboration_seq: None,
                    signal: Some(SignalData {
                        kind: Some(kind.into()),
                        severity: Some(sev.into()),
                        status: "OPEN".into(),
                        fact_refs: vec![],
                        source_refs: vec![],
                        dedup_key: None,
                    }),
                    coverage: None,
                    iteration: None,
                    prev: None,
                    mac: None,
                });
                let mut rebuilt = Ledger::from_notes(notes);
                seed(&mut rebuilt, "https://a.example/f", H1);
                seed(&mut rebuilt, "https://b.example/f", H2);

                let data = project(&rebuilt, 100);
                let report = bounded_report(&data, 50, 16384);
                let md = report["markdown"].as_str().unwrap().to_ascii_lowercase();
                if protected {
                    assert!(
                        !md.contains("expire"),
                        "protected {kind}/{sev} markdown suggests expiry:\n{md}"
                    );
                } else {
                    assert!(
                        md.contains("explicitly expire"),
                        "low-risk {kind}/{sev} markdown missing expiry option:\n{md}"
                    );
                }

                // Signal entry in missingInfo or followUps must carry matching guidance.
                let guidance_values: Vec<&str> = report["missingInfo"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .chain(report["followUps"].as_array().unwrap().iter())
                    .filter(|item| item["ref"] == "sig:3")
                    .filter_map(|item| item["guidance"].as_str())
                    .collect();
                assert_eq!(
                    guidance_values.len(),
                    1,
                    "missing guidance field for {kind}/{sev}: {report}"
                );
                let g = guidance_values[0].to_ascii_lowercase();
                if protected {
                    assert!(
                        !g.contains("expire"),
                        "protected {kind}/{sev} guidance suggests expiry: {g}"
                    );
                } else {
                    assert!(
                        g.contains("explicitly expire"),
                        "low-risk {kind}/{sev} guidance missing expiry option: {g}"
                    );
                }
            }
        }
    }
}
