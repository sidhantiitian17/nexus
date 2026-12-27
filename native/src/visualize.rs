//! Opt-in, read-only, deterministic bounded visualization exporter for the
//! authenticated Nexus research ledger.
//!
//! Design provenance (inspected `dl1683/irys-stateful-swarms`, MIT License,
//! Copyright (c) 2026 Devansh, commit `df4904836f9132288ecc110192798d59ab00f943`,
//! no code copied):
//! - `packages/blackboard-mcp/src/render/mermaid.ts`: typed node/edge visual
//!   distinction, direction (`TD`/`LR`), class definitions, bounded entry cap.
//! - `packages/blackboard-mcp/src/render/html.ts`: single-file report layout
//!   (overview counts, readiness, disputes, missing evidence, document coverage
//!   bars, iteration history, print stylesheet).
//!
//! Hardened differences vs upstream:
//! - Zero `<script>`, zero inline handlers, zero `<link>`, zero `<a>` / active
//!   links, zero external fetches, zero `localStorage`, zero Canvas runtime.
//! - Strictly read-only: loads via `ledger::load_ledger` without creating or
//!   modifying files or lockfiles; tampered ledgers fail closed.
//! - Reuses Nexus projections directly (`research::evaluate_facts`,
//!   `convergence::evaluate_from_facts`, `coverage::compute_coverage`,
//!   `coverage::coverage_summary`, `signals::project_signals`,
//!   `iterations::project_state`, `ledger::corroboration_valid`,
//!   `ledger::dispute_resolution_valid`).
//! - Safe ASCII generated IDs only (never raw untrusted IDs or keywords).
//! - Escapes untrusted labels per target format, strips control characters and
//!   Unicode bidi overrides, truncates on UTF-8 char boundaries.
//! - Enforces deterministic priority ordering, explicit omission counts, and
//!   strict serialized byte budgets across all 4 formats without mid-token cuts.

use crate::convergence::{self, ConvergenceBlocker, ConvergenceDecision};
use crate::coverage::{self, CoverageSummary, ReadStatus};
use crate::iterations::{self, ActiveAssignment, IterationHistoryEntry, RunState};
use crate::ledger::{
    citation_host, corroboration_valid, dispute_resolution_valid, Ledger, NoteKind,
};
use crate::research::{self, FactEval, FactStatus};
use crate::signals::{self, SignalKind, SignalSeverity, SignalStatus, SignalView};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

pub const SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_BUDGET_BYTES: usize = 32 * 1024;
pub const MIN_BUDGET_BYTES: usize = 256;
pub const MAX_BUDGET_BYTES: usize = 256 * 1024;
pub const DEFAULT_MAX_NODES: usize = 80;
pub const MAX_NODES_LIMIT: usize = 500;
pub const DEFAULT_MAX_EDGES: usize = 160;
pub const MAX_EDGES_LIMIT: usize = 1000;
pub const DEFAULT_MAX_ITEMS: usize = 50;
pub const MAX_ITEMS_LIMIT: usize = 200;
pub const DEFAULT_MAX_LABEL_BYTES: usize = 64;
pub const MIN_LABEL_BYTES: usize = 12;
pub const MAX_LABEL_BYTES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Json,
    Markdown,
    Mermaid,
    Html,
}

impl Format {
    pub fn parse(raw: &str) -> Result<Self, &'static str> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "json" => Ok(Self::Json),
            "markdown" | "md" => Ok(Self::Markdown),
            "mermaid" | "mmd" => Ok(Self::Mermaid),
            "html" => Ok(Self::Html),
            _ => Err("--format must be one of json|markdown|mermaid|html"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Direction {
    #[serde(rename = "TD")]
    Td,
    #[serde(rename = "LR")]
    Lr,
}

impl Direction {
    pub fn parse(raw: &str) -> Result<Self, &'static str> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "TD" => Ok(Self::Td),
            "LR" => Ok(Self::Lr),
            _ => Err("--direction must be TD or LR"),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Td => "TD",
            Self::Lr => "LR",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportOptions {
    pub format: Format,
    pub budget_bytes: usize,
    pub max_nodes: usize,
    pub max_edges: usize,
    pub max_items: usize,
    pub max_label_bytes: usize,
    pub direction: Direction,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            format: Format::Json,
            budget_bytes: DEFAULT_BUDGET_BYTES,
            max_nodes: DEFAULT_MAX_NODES,
            max_edges: DEFAULT_MAX_EDGES,
            max_items: DEFAULT_MAX_ITEMS,
            max_label_bytes: DEFAULT_MAX_LABEL_BYTES,
            direction: Direction::Td,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Omissions {
    pub facts: usize,
    pub corroborations: usize,
    pub disputes: usize,
    pub resolved_disputes: usize,
    pub missing_evidence: usize,
    pub signals: usize,
    pub documents: usize,
    pub claims: usize,
    pub assignments: usize,
    pub questions: usize,
    pub history: usize,
    pub blockers: usize,
    pub agents: usize,
    pub nodes: usize,
    pub edges: usize,
    pub invalid_corroborations_ignored: usize,
    pub budget_trimmed: bool,
}

impl Omissions {
    fn total_items(&self) -> usize {
        self.facts
            + self.corroborations
            + self.disputes
            + self.resolved_disputes
            + self.missing_evidence
            + self.signals
            + self.documents
            + self.claims
            + self.assignments
            + self.questions
            + self.history
            + self.blockers
            + self.agents
            + self.nodes
            + self.edges
    }

    fn has_any(&self) -> bool {
        self.total_items() > 0 || self.budget_trimmed
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportCounts {
    pub facts: usize,
    pub corroborated: usize,
    pub disputed: usize,
    pub resolved_disputes: usize,
    pub unverified: usize,
    pub unconfirmed: usize,
    pub corroboration_edges: usize,
    pub active_claims: usize,
    pub active_assignments: usize,
    pub missing_evidence: usize,
    pub signals_total: usize,
    pub signals_active: usize,
    pub documents_total: usize,
    pub documents_required: usize,
    pub documents_verified: usize,
    pub agents: usize,
    pub fails: usize,
    pub evidence_registry_corrupt: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadinessView {
    pub ready: bool,
    pub converged: bool,
    pub has_extended_events: bool,
    pub blocker_count: usize,
    pub blockers: Vec<ConvergenceBlocker>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentOwnership {
    pub agent_id: String,
    pub agent: String,
    pub facts: usize,
    pub corroborations: usize,
    pub disputes: usize,
    pub resolutions: usize,
    pub active_claims: usize,
    pub active_assignments: usize,
    pub docs_read: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimView {
    pub id: String,
    pub agent: String,
    pub scope: String,
    pub lease_expiry: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnershipView {
    pub agents: Vec<AgentOwnership>,
    pub active_claims: Vec<ClaimView>,
    pub assignments: Vec<ActiveAssignment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FactNodeView {
    pub id: String,
    pub seq: u64,
    pub agent: String,
    pub scope: String,
    pub status: String,
    pub evidence_bound: bool,
    pub corroborations: usize,
    pub disputes: usize,
    pub resolved_disputes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub citation_host: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CorroborationEdgeView {
    pub id: String,
    pub seq: u64,
    pub target_fact_seq: u64,
    pub agent: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub citation_host: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisputeView {
    pub id: String,
    pub seq: u64,
    pub target_fact_seq: u64,
    pub agent: String,
    pub reason: String,
    pub counter_evidence_bound: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub citation_host: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedDisputeView {
    pub id: String,
    pub seq: u64,
    pub target_fact_seq: u64,
    pub dispute_seq: u64,
    pub corroboration_seq: u64,
    pub resolver: String,
    pub rationale: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub citation_host: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingEvidenceItem {
    pub id: String,
    pub category: String,
    pub ref_id: String,
    pub severity: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalSummaryView {
    pub id: String,
    pub seq: u64,
    pub kind: String,
    pub severity: String,
    pub status: String,
    pub created_by: String,
    pub text: String,
    pub fact_refs: Vec<u64>,
    pub has_evidence: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentView {
    pub id: String,
    pub doc_id: String,
    pub name: String,
    pub revision: u64,
    pub required: bool,
    pub read_status: String,
    pub coverage_bps: u16,
    pub sections_read: usize,
    pub sections_total: usize,
    pub evidence_verified: bool,
    pub bound_fact_count: usize,
    pub invalidated_read_count: u64,
    pub agent_count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverageView {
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
    pub required_docs_complete: bool,
    pub verified_docs: usize,
    pub unverified_docs: usize,
    pub required_unverified: usize,
    pub invalidated_read_events: u64,
    pub documents: Vec<DocumentView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IterationView {
    pub configured: bool,
    pub run_state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    pub iteration: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_iteration_id: Option<String>,
    pub max_iterations: u64,
    pub budget_units: u64,
    pub budget_used: u64,
    pub budget_reserved: u64,
    pub max_no_progress: u64,
    pub no_progress_rounds: u64,
    pub unresolved_questions: Vec<String>,
    pub history: Vec<IterationHistoryEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphNode {
    pub id: String,
    pub kind: String,
    pub status: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphEdge {
    pub from: String,
    pub to: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphView {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VisualizationExport {
    pub schema_version: u32,
    pub format: Format,
    pub direction: Direction,
    pub counts: ExportCounts,
    pub readiness: ReadinessView,
    pub ownership: OwnershipView,
    pub facts: Vec<FactNodeView>,
    pub corroborations: Vec<CorroborationEdgeView>,
    pub disputes: Vec<DisputeView>,
    pub resolved_disputes: Vec<ResolvedDisputeView>,
    pub missing_evidence: Vec<MissingEvidenceItem>,
    pub signals: Vec<SignalSummaryView>,
    pub coverage: CoverageView,
    pub iterations: IterationView,
    pub graph: GraphView,
    pub omissions: Omissions,
    pub truncated: bool,
}

fn is_forbidden_control(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{0085}'
                | '\u{061c}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
        )
}

/// Remove control chars / bidi overrides, collapse whitespace, and truncate
/// strictly on UTF-8 scalar boundaries.
pub fn sanitize_plain(raw: &str, max_bytes: usize) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    for c in raw.chars() {
        if is_forbidden_control(c) {
            cleaned.push(' ');
        } else {
            cleaned.push(c);
        }
    }
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.len() <= max_bytes {
        return collapsed;
    }
    if max_bytes < 3 {
        let mut end = max_bytes;
        while end > 0 && !collapsed.is_char_boundary(end) {
            end -= 1;
        }
        return collapsed[..end].to_string();
    }
    let mut end = max_bytes - 3;
    while end > 0 && !collapsed.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &collapsed[..end])
}

/// Deterministic safe ASCII identifier matching `^[a-z]+_[0-9a-f]{16}$`.
pub fn safe_id(prefix: &str, key: &str) -> String {
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    ctx.update(prefix.as_bytes());
    ctx.update(b":");
    ctx.update(key.as_bytes());
    let digest = ctx.finish();
    let mut out = String::with_capacity(prefix.len() + 17);
    out.push_str(prefix);
    out.push('_');
    for b in &digest.as_ref()[..8] {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn safe_seq_id(prefix: &str, seq: u64) -> String {
    format!("{prefix}_{seq}")
}

fn esc_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ if is_forbidden_control(c) => out.push(' '),
            _ => out.push(c),
        }
    }
    out
}

fn esc_mermaid(raw: &str, max_bytes: usize) -> String {
    let clean = sanitize_plain(raw, max_bytes);
    let mut out = String::with_capacity(clean.len());
    for c in clean.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '#' => out.push_str("#35;"),
            '%' => out.push_str("&#37;"),
            '`' => out.push_str("&#96;"),
            '[' => out.push_str("&#91;"),
            ']' => out.push_str("&#93;"),
            '{' => out.push_str("&#123;"),
            '}' => out.push_str("&#125;"),
            '(' => out.push_str("&#40;"),
            ')' => out.push_str("&#41;"),
            ';' => out.push_str("&#59;"),
            '|' => out.push_str("&#124;"),
            _ => out.push(c),
        }
    }
    out
}

fn esc_markdown(raw: &str, max_bytes: usize) -> String {
    let clean = sanitize_plain(raw, max_bytes).replace("://", "&#58;//");
    let mut out = String::with_capacity(clean.len());
    for c in clean.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '[' => out.push_str("\\["),
            ']' => out.push_str("\\]"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            '*' => out.push_str("\\*"),
            '_' => out.push_str("\\_"),
            '`' => out.push_str("\\`"),
            '|' => out.push_str("\\|"),
            '#' => out.push_str("\\#"),
            _ => out.push(c),
        }
    }
    out
}

fn read_status_str(s: ReadStatus) -> &'static str {
    match s {
        ReadStatus::Unread => "unread",
        ReadStatus::PartiallyRead => "partially_read",
        ReadStatus::FullyRead => "fully_read",
    }
}

fn signal_severity_str(s: SignalSeverity) -> &'static str {
    match s {
        SignalSeverity::Low => "LOW",
        SignalSeverity::Medium => "MEDIUM",
        SignalSeverity::High => "HIGH",
        SignalSeverity::Critical => "CRITICAL",
    }
}

fn signal_status_str(s: SignalStatus) -> &'static str {
    match s {
        SignalStatus::Open => "OPEN",
        SignalStatus::Acknowledged => "ACKNOWLEDGED",
        SignalStatus::Resolved => "RESOLVED",
        SignalStatus::Expired => "EXPIRED",
    }
}

fn run_state_str(s: RunState) -> &'static str {
    match s {
        RunState::Idle => "IDLE",
        RunState::Open => "OPEN",
        RunState::BetweenIterations => "BETWEEN_ITERATIONS",
        RunState::Stopped => "STOPPED",
        RunState::Cancelled => "CANCELLED",
    }
}

fn fact_rank(status: &str) -> u8 {
    match status {
        "DISPUTED" => 0,
        "UNVERIFIED" => 1,
        "UNCONFIRMED" => 2,
        _ => 3,
    }
}

fn read_status_rank(s: ReadStatus) -> u8 {
    match s {
        ReadStatus::Unread => 0,
        ReadStatus::PartiallyRead => 1,
        ReadStatus::FullyRead => 2,
    }
}

fn scope_display(raw: &str, max_bytes: usize) -> String {
    if let Some(host) = citation_host(raw) {
        return sanitize_plain(&host, max_bytes);
    }
    sanitize_plain(raw, max_bytes)
}

struct FullModel {
    counts: ExportCounts,
    decision: ConvergenceDecision,
    cov_sum: CoverageSummary,
    agents: Vec<AgentOwnership>,
    active_claims: Vec<ClaimView>,
    assignments: Vec<ActiveAssignment>,
    facts: Vec<FactNodeView>,
    corroborations: Vec<CorroborationEdgeView>,
    disputes: Vec<DisputeView>,
    resolved_disputes: Vec<ResolvedDisputeView>,
    missing_evidence: Vec<MissingEvidenceItem>,
    signals: Vec<SignalSummaryView>,
    documents: Vec<DocumentView>,
    iter_configured: bool,
    iter_run_state: &'static str,
    iter_stop_reason: Option<String>,
    iter_num: u64,
    iter_active_id: Option<String>,
    iter_max: u64,
    iter_budget_units: u64,
    iter_budget_used: u64,
    iter_budget_reserved: u64,
    iter_max_no_progress: u64,
    iter_no_progress_rounds: u64,
    questions: Vec<String>,
    history: Vec<IterationHistoryEntry>,
    invalid_corroborations_ignored: usize,
    all_nodes: Vec<GraphNode>,
    all_edges: Vec<GraphEdge>,
}

fn build_full_model(ledger: &Ledger, max_label_bytes: usize, now: u64) -> FullModel {
    let (fact_eval, fact_statuses): (FactEval, Vec<FactStatus>) =
        research::evaluate_facts(ledger, now);
    let decision = convergence::evaluate_from_facts(ledger, &fact_eval);
    let cov_state = coverage::compute_coverage(ledger);
    let cov_sum = coverage::coverage_summary(&cov_state);
    let all_signals: Vec<SignalView> = signals::project_signals(ledger);
    let iter_state = iterations::project_state(ledger);
    let raw_claims = ledger.active_claims(now);

    let notes_by_seq: HashMap<u64, &crate::ledger::Note> =
        ledger.notes().iter().map(|n| (n.seq, n)).collect();
    let facts_by_seq: HashMap<u64, &crate::ledger::Note> = ledger
        .notes()
        .iter()
        .filter(|n| n.kind == NoteKind::Fact)
        .map(|n| (n.seq, n))
        .collect();

    let mut agent_map: BTreeMap<String, AgentOwnership> = BTreeMap::new();
    fn ensure_agent<'a>(
        map: &'a mut BTreeMap<String, AgentOwnership>,
        raw: &str,
        max_label_bytes: usize,
    ) -> &'a mut AgentOwnership {
        let key = raw.to_ascii_lowercase();
        let id = safe_id("agent", &key);
        let label = sanitize_plain(raw, max_label_bytes);
        map.entry(key).or_insert_with(|| AgentOwnership {
            agent_id: id,
            agent: label,
            facts: 0,
            corroborations: 0,
            disputes: 0,
            resolutions: 0,
            active_claims: 0,
            active_assignments: 0,
            docs_read: 0,
        })
    }

    // Valid resolutions & corroborations (reusing ledger validators).
    let mut resolved_dispute_seqs: HashSet<u64> = HashSet::new();
    let mut resolved_disputes: Vec<ResolvedDisputeView> = Vec::new();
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
        if dispute_resolution_valid(ledger, note, fact, disp, corr) {
            resolved_dispute_seqs.insert(disp_seq);
            ensure_agent(&mut agent_map, &note.agent, max_label_bytes).resolutions += 1;
            resolved_disputes.push(ResolvedDisputeView {
                id: safe_seq_id("res", note.seq),
                seq: note.seq,
                target_fact_seq: fact_seq,
                dispute_seq: disp_seq,
                corroboration_seq: corr_seq,
                resolver: sanitize_plain(&note.agent, max_label_bytes),
                rationale: sanitize_plain(note.text.as_deref().unwrap_or(""), max_label_bytes),
                citation_host: note
                    .citation_url
                    .as_deref()
                    .and_then(citation_host)
                    .map(|h| sanitize_plain(&h, max_label_bytes)),
            });
        }
    }
    resolved_disputes.sort_by_key(|r| (r.target_fact_seq, r.seq));

    let mut corroborations: Vec<CorroborationEdgeView> = Vec::new();
    let mut invalid_corroborations_ignored = 0usize;
    let mut disputes: Vec<DisputeView> = Vec::new();
    for note in ledger.notes() {
        match (note.kind, note.target_seq) {
            (NoteKind::Corroborate, Some(target)) => {
                let Some(&fact) = facts_by_seq.get(&target) else {
                    invalid_corroborations_ignored += 1;
                    continue;
                };
                if corroboration_valid(ledger, note, fact) {
                    ensure_agent(&mut agent_map, &note.agent, max_label_bytes).corroborations += 1;
                    corroborations.push(CorroborationEdgeView {
                        id: safe_seq_id("corr", note.seq),
                        seq: note.seq,
                        target_fact_seq: target,
                        agent: sanitize_plain(&note.agent, max_label_bytes),
                        citation_host: note
                            .citation_url
                            .as_deref()
                            .and_then(citation_host)
                            .map(|h| sanitize_plain(&h, max_label_bytes)),
                    });
                } else {
                    invalid_corroborations_ignored += 1;
                }
            }
            (NoteKind::Dispute, Some(target)) if !resolved_dispute_seqs.contains(&note.seq) => {
                ensure_agent(&mut agent_map, &note.agent, max_label_bytes).disputes += 1;
                let bound = ledger
                    .evidence_bound(note.citation_url.as_deref(), note.extract_hash.as_deref());
                disputes.push(DisputeView {
                    id: safe_seq_id("disp", note.seq),
                    seq: note.seq,
                    target_fact_seq: target,
                    agent: sanitize_plain(&note.agent, max_label_bytes),
                    reason: sanitize_plain(note.text.as_deref().unwrap_or(""), max_label_bytes),
                    counter_evidence_bound: bound,
                    citation_host: note
                        .citation_url
                        .as_deref()
                        .and_then(citation_host)
                        .map(|h| sanitize_plain(&h, max_label_bytes)),
                });
            }
            _ => {}
        }
    }
    corroborations.sort_by_key(|c| (c.target_fact_seq, c.seq));
    disputes.sort_by_key(|d| (d.target_fact_seq, d.seq));

    let mut facts: Vec<FactNodeView> = fact_statuses
        .into_iter()
        .map(|f| {
            ensure_agent(&mut agent_map, &f.agent, max_label_bytes).facts += 1;
            FactNodeView {
                id: safe_seq_id("fact", f.seq),
                seq: f.seq,
                agent: sanitize_plain(&f.agent, max_label_bytes),
                scope: scope_display(&f.scope, max_label_bytes),
                status: f.status,
                evidence_bound: f.evidence_bound,
                corroborations: f.corroborations,
                disputes: f.disputes,
                resolved_disputes: f.resolved_disputes,
                citation_host: f.citation_host.map(|h| sanitize_plain(&h, max_label_bytes)),
                text: sanitize_plain(f.text.as_deref().unwrap_or(""), max_label_bytes),
            }
        })
        .collect();
    facts.sort_by_key(|f| (fact_rank(&f.status), f.seq));

    let mut active_claims: Vec<ClaimView> = raw_claims
        .into_iter()
        .map(|(scope, holder, expiry)| {
            ensure_agent(&mut agent_map, &holder, max_label_bytes).active_claims += 1;
            let scope_disp = scope_display(&scope, max_label_bytes);
            ClaimView {
                id: safe_id("claim", &format!("{holder}:{scope}:{expiry}")),
                agent: sanitize_plain(&holder, max_label_bytes),
                scope: scope_disp,
                lease_expiry: expiry,
            }
        })
        .collect();
    active_claims.sort_by(|a, b| {
        (&a.scope, &a.agent, a.lease_expiry).cmp(&(&b.scope, &b.agent, b.lease_expiry))
    });

    let mut assignments: Vec<ActiveAssignment> = iter_state
        .active_assignments
        .into_iter()
        .map(|a| {
            ensure_agent(&mut agent_map, &a.agent, max_label_bytes).active_assignments += 1;
            ActiveAssignment {
                seq: a.seq,
                iteration_id: sanitize_plain(&a.iteration_id, max_label_bytes),
                agent: sanitize_plain(&a.agent, max_label_bytes),
                scope: scope_display(&a.scope, max_label_bytes),
                question: a.question.map(|q| sanitize_plain(&q, max_label_bytes)),
                budget_reserve: a.budget_reserve,
            }
        })
        .collect();
    assignments.sort_by(|a, b| {
        (&a.iteration_id, &a.agent, a.seq).cmp(&(&b.iteration_id, &b.agent, b.seq))
    });

    let mut documents: Vec<DocumentView> = cov_state
        .documents
        .values()
        .map(|d| {
            for ap in &d.agents {
                ensure_agent(&mut agent_map, &ap.agent, max_label_bytes).docs_read += 1;
            }
            DocumentView {
                id: safe_id("doc", &d.doc_id),
                doc_id: sanitize_plain(&d.doc_id, max_label_bytes),
                name: sanitize_plain(&d.name, max_label_bytes),
                revision: d.revision,
                required: d.required,
                read_status: read_status_str(d.read_status).to_string(),
                coverage_bps: d.coverage_bps,
                sections_read: d.sections_read.len(),
                sections_total: d.sections.len(),
                evidence_verified: d.evidence_verified,
                bound_fact_count: d.bound_fact_seqs.len(),
                invalidated_read_count: d.invalidated_read_count,
                agent_count: d.agents.len(),
            }
        })
        .collect();
    documents.sort_by(|a, b| {
        let ra = match a.read_status.as_str() {
            "unread" => read_status_rank(ReadStatus::Unread),
            "partially_read" => read_status_rank(ReadStatus::PartiallyRead),
            _ => read_status_rank(ReadStatus::FullyRead),
        };
        let rb = match b.read_status.as_str() {
            "unread" => read_status_rank(ReadStatus::Unread),
            "partially_read" => read_status_rank(ReadStatus::PartiallyRead),
            _ => read_status_rank(ReadStatus::FullyRead),
        };
        (!a.required, ra, a.evidence_verified, &a.doc_id).cmp(&(
            !b.required,
            rb,
            b.evidence_verified,
            &b.doc_id,
        ))
    });

    let mut missing_evidence: Vec<MissingEvidenceItem> = Vec::new();
    if fact_eval.evidence_registry_corrupt {
        missing_evidence.push(MissingEvidenceItem {
            id: safe_id("miss", "registry"),
            category: "EVIDENCE_REGISTRY_CORRUPT".to_string(),
            ref_id: "registry".to_string(),
            severity: "CRITICAL".to_string(),
            summary: "Extract registry failed integrity verification".to_string(),
        });
    }
    for f in &facts {
        if !f.evidence_bound {
            missing_evidence.push(MissingEvidenceItem {
                id: safe_seq_id("missf", f.seq),
                category: "UNVERIFIED_FACT".to_string(),
                ref_id: format!("fact:{}", f.seq),
                severity: "HIGH".to_string(),
                summary: format!("Fact #{} lacks bound extract: {}", f.seq, f.text),
            });
        }
    }
    for d in cov_state.documents.values() {
        if d.required && !d.evidence_verified {
            missing_evidence.push(MissingEvidenceItem {
                id: safe_id("missd", &d.doc_id),
                category: "UNVERIFIED_DOCUMENT".to_string(),
                ref_id: format!("doc:{}", sanitize_plain(&d.doc_id, max_label_bytes)),
                severity: "HIGH".to_string(),
                summary: format!(
                    "Required doc '{}' (rev {}) is not extract-verified",
                    sanitize_plain(&d.name, max_label_bytes),
                    d.revision
                ),
            });
        }
    }

    let mut signals_active = 0usize;
    let signals_list: Vec<SignalSummaryView> = all_signals
        .iter()
        .map(|s| {
            let active = matches!(s.status, SignalStatus::Open | SignalStatus::Acknowledged);
            if active {
                signals_active += 1;
                if matches!(
                    s.kind,
                    SignalKind::MissingEvidence
                        | SignalKind::MissingCitation
                        | SignalKind::StaleFinding
                ) {
                    missing_evidence.push(MissingEvidenceItem {
                        id: safe_seq_id("misss", s.seq),
                        category: s.kind.as_str().to_string(),
                        ref_id: format!("sig:{}", s.seq),
                        severity: signal_severity_str(s.severity).to_string(),
                        summary: sanitize_plain(&s.text, max_label_bytes),
                    });
                }
            }
            SignalSummaryView {
                id: safe_seq_id("sig", s.seq),
                seq: s.seq,
                kind: s.kind.as_str().to_string(),
                severity: signal_severity_str(s.severity).to_string(),
                status: signal_status_str(s.status).to_string(),
                created_by: sanitize_plain(&s.created_by, max_label_bytes),
                text: sanitize_plain(&s.text, max_label_bytes),
                fact_refs: s.fact_refs.clone(),
                has_evidence: s.has_evidence,
            }
        })
        .collect();

    let sev_rank = |s: &str| match s {
        "CRITICAL" => 0u8,
        "HIGH" => 1,
        "MEDIUM" => 2,
        _ => 3,
    };
    missing_evidence.sort_by(|a, b| {
        (sev_rank(&a.severity), &a.category, &a.ref_id).cmp(&(
            sev_rank(&b.severity),
            &b.category,
            &b.ref_id,
        ))
    });

    let questions: Vec<String> = iter_state
        .unresolved_questions
        .into_iter()
        .map(|q| sanitize_plain(&q, max_label_bytes))
        .collect();
    let history: Vec<IterationHistoryEntry> = iter_state
        .history
        .into_iter()
        .map(|h| IterationHistoryEntry {
            iteration_id: sanitize_plain(&h.iteration_id, max_label_bytes),
            iteration: h.iteration,
            status: h.status,
            budget_spent: h.budget_spent,
            progress_made: h.progress_made,
            no_progress_rounds: h.no_progress_rounds,
            stop_reason: h.stop_reason.map(|s| sanitize_plain(&s, max_label_bytes)),
            prior_snapshot_hash: sanitize_plain(&h.prior_snapshot_hash, 32),
            post_snapshot_hash: h.post_snapshot_hash.map(|s| sanitize_plain(&s, 32)),
            carried_signal_count: h.carried_signal_count,
            critical_signal_count: h.critical_signal_count,
            rationale: h.rationale.map(|s| sanitize_plain(&s, max_label_bytes)),
        })
        .collect();

    let mut agents: Vec<AgentOwnership> = agent_map.into_values().collect();
    agents.sort_by(|a, b| {
        let score_a = a.facts
            + a.corroborations
            + a.disputes
            + a.resolutions
            + a.active_claims
            + a.active_assignments;
        let score_b = b.facts
            + b.corroborations
            + b.disputes
            + b.resolutions
            + b.active_claims
            + b.active_assignments;
        (std::cmp::Reverse(score_a), &a.agent_id).cmp(&(std::cmp::Reverse(score_b), &b.agent_id))
    });

    let counts = ExportCounts {
        facts: fact_eval.facts,
        corroborated: fact_eval.corroborated,
        disputed: fact_eval.disputed,
        resolved_disputes: fact_eval.resolved_disputes,
        unverified: fact_eval.unverified,
        unconfirmed: fact_eval.unconfirmed,
        corroboration_edges: corroborations.len(),
        active_claims: active_claims.len(),
        active_assignments: assignments.len(),
        missing_evidence: missing_evidence.len(),
        signals_total: signals_list.len(),
        signals_active,
        documents_total: cov_sum.total_docs,
        documents_required: cov_sum.required_docs,
        documents_verified: cov_sum.verified_docs,
        agents: agents.len(),
        fails: fact_eval.fails,
        evidence_registry_corrupt: fact_eval.evidence_registry_corrupt,
    };

    // Build deterministic graph nodes & edges in priority order (problems first).
    let mut all_nodes: Vec<GraphNode> = Vec::new();
    let mut node_seen: HashSet<String> = HashSet::new();
    let mut push_node = |id: String, kind: &str, status: &str, label: String| {
        if node_seen.insert(id.clone()) {
            all_nodes.push(GraphNode {
                id,
                kind: kind.to_string(),
                status: status.to_string(),
                label,
            });
        }
    };

    for f in &facts {
        push_node(
            f.id.clone(),
            "fact",
            &f.status.to_ascii_lowercase(),
            format!("F{} [{}] {}", f.seq, f.status, f.text),
        );
    }
    for s in &signals_list {
        let st = if s.status == "OPEN" || s.status == "ACKNOWLEDGED" {
            if s.severity == "CRITICAL" {
                "critical"
            } else {
                "signal_open"
            }
        } else {
            "signal_done"
        };
        push_node(
            s.id.clone(),
            "signal",
            st,
            format!("S{} [{} {}] {}", s.seq, s.kind, s.status, s.text),
        );
    }
    for d in &documents {
        push_node(
            d.id.clone(),
            "document",
            if d.evidence_verified && d.read_status == "fully_read" {
                "doc_ready"
            } else if d.required {
                "doc_required"
            } else {
                "doc_optional"
            },
            format!("DOC {} ({} r{})", d.name, d.read_status, d.revision),
        );
    }
    for a in &agents {
        push_node(
            a.agent_id.clone(),
            "agent",
            "agent",
            format!("AGENT {}", a.agent),
        );
    }
    for f in &facts {
        if let Some(ref h) = f.citation_host {
            push_node(
                safe_id("host", h),
                "host",
                if f.evidence_bound {
                    "bound"
                } else {
                    "unverified"
                },
                format!("HOST {h}"),
            );
        }
    }
    if iter_state.configured {
        let iter_node_id = safe_seq_id("iter", iter_state.iteration);
        push_node(
            iter_node_id,
            "iteration",
            if decision.converged {
                "ready"
            } else {
                "active"
            },
            format!(
                "ITER {} ({})",
                iter_state.iteration,
                run_state_str(iter_state.run_state)
            ),
        );
    }

    let mut all_edges: Vec<GraphEdge> = Vec::new();
    let mut edge_seen: HashSet<(String, String, String)> = HashSet::new();
    let mut push_edge = |from: String, to: String, kind: &str| {
        if node_seen.contains(&from)
            && node_seen.contains(&to)
            && edge_seen.insert((from.clone(), to.clone(), kind.to_string()))
        {
            all_edges.push(GraphEdge {
                from,
                to,
                kind: kind.to_string(),
            });
        }
    };

    for d in &disputes {
        push_edge(
            safe_id("agent", &d.agent.to_ascii_lowercase()),
            safe_seq_id("fact", d.target_fact_seq),
            "disputes",
        );
    }
    for c in &corroborations {
        push_edge(
            safe_id("agent", &c.agent.to_ascii_lowercase()),
            safe_seq_id("fact", c.target_fact_seq),
            "corroborates",
        );
    }
    for r in &resolved_disputes {
        push_edge(
            safe_id("agent", &r.resolver.to_ascii_lowercase()),
            safe_seq_id("fact", r.target_fact_seq),
            "resolved_dispute",
        );
    }
    for s in &signals_list {
        for &fseq in &s.fact_refs {
            push_edge(s.id.clone(), safe_seq_id("fact", fseq), "flags");
        }
    }
    for f in &facts {
        push_edge(
            safe_id("agent", &f.agent.to_ascii_lowercase()),
            f.id.clone(),
            "owns",
        );
        if let Some(ref h) = f.citation_host {
            push_edge(
                safe_id("host", h),
                f.id.clone(),
                if f.evidence_bound {
                    "evidence"
                } else {
                    "unverified_evidence"
                },
            );
        }
    }
    for d in cov_state.documents.values() {
        let did = safe_id("doc", &d.doc_id);
        for &fseq in &d.bound_fact_seqs {
            push_edge(did.clone(), safe_seq_id("fact", fseq), "verified_for");
        }
        for ap in &d.agents {
            push_edge(
                safe_id("agent", &ap.agent.to_ascii_lowercase()),
                did.clone(),
                "reads",
            );
        }
    }
    if iter_state.configured {
        let iter_node_id = safe_seq_id("iter", iter_state.iteration);
        for s in &signals_list {
            if s.status == "OPEN" || s.status == "ACKNOWLEDGED" {
                push_edge(iter_node_id.clone(), s.id.clone(), "carries");
            }
        }
    }

    FullModel {
        counts,
        decision,
        cov_sum,
        agents,
        active_claims,
        assignments,
        facts,
        corroborations,
        disputes,
        resolved_disputes,
        missing_evidence,
        signals: signals_list,
        documents,
        iter_configured: iter_state.configured,
        iter_run_state: run_state_str(iter_state.run_state),
        iter_stop_reason: iter_state
            .stop_reason
            .map(|s| sanitize_plain(&s, max_label_bytes)),
        iter_num: iter_state.iteration,
        iter_active_id: iter_state
            .active_iteration_id
            .map(|s| sanitize_plain(&s, max_label_bytes)),
        iter_max: iter_state.max_iterations,
        iter_budget_units: iter_state.budget_units,
        iter_budget_used: iter_state.budget_used,
        iter_budget_reserved: iter_state.budget_reserved,
        iter_max_no_progress: iter_state.max_no_progress,
        iter_no_progress_rounds: iter_state.no_progress_rounds,
        questions,
        history,
        invalid_corroborations_ignored,
        all_nodes,
        all_edges,
    }
}

#[derive(Debug, Clone, Copy)]
struct Caps {
    items: usize,
    nodes: usize,
    edges: usize,
    include_history: bool,
    include_graph: bool,
    include_agents: bool,
    include_corroborations: bool,
    include_resolutions: bool,
    include_signals: bool,
    include_documents: bool,
    include_claims: bool,
    include_assignments: bool,
    include_questions: bool,
    include_facts: bool,
    include_disputes: bool,
    include_missing: bool,
    include_blockers: bool,
    minimal_style: bool,
    budget_trimmed: bool,
}

impl Caps {
    fn from_options(opts: ExportOptions) -> Self {
        Self {
            items: opts.max_items,
            nodes: opts.max_nodes,
            edges: opts.max_edges,
            include_history: true,
            include_graph: true,
            include_agents: true,
            include_corroborations: true,
            include_resolutions: true,
            include_signals: true,
            include_documents: true,
            include_claims: true,
            include_assignments: true,
            include_questions: true,
            include_facts: true,
            include_disputes: true,
            include_missing: true,
            include_blockers: true,
            minimal_style: false,
            budget_trimmed: false,
        }
    }
}

fn take_slice<T: Clone>(src: &[T], cap: usize, enabled: bool) -> (Vec<T>, usize) {
    if !enabled {
        return (Vec::new(), src.len());
    }
    let taken: Vec<T> = src.iter().take(cap).cloned().collect();
    let omitted = src.len().saturating_sub(taken.len());
    (taken, omitted)
}

fn take_tail<T: Clone>(src: &[T], cap: usize, enabled: bool) -> (Vec<T>, usize) {
    if !enabled {
        return (Vec::new(), src.len());
    }
    if src.len() <= cap {
        return (src.to_vec(), 0);
    }
    let start = src.len() - cap;
    (src[start..].to_vec(), start)
}

fn materialize(full: &FullModel, opts: ExportOptions, caps: Caps) -> VisualizationExport {
    let (facts, om_facts) = take_slice(&full.facts, caps.items, caps.include_facts);
    let (corroborations, om_corr) = take_slice(
        &full.corroborations,
        caps.items,
        caps.include_corroborations,
    );
    let (disputes, om_disp) = take_slice(&full.disputes, caps.items, caps.include_disputes);
    let (resolved_disputes, om_res) = take_slice(
        &full.resolved_disputes,
        caps.items,
        caps.include_resolutions,
    );
    let (missing_evidence, om_miss) =
        take_slice(&full.missing_evidence, caps.items, caps.include_missing);
    let (signals, om_sig) = take_slice(&full.signals, caps.items, caps.include_signals);
    let (documents, om_doc) = take_slice(&full.documents, caps.items, caps.include_documents);
    let (active_claims, om_claims) =
        take_slice(&full.active_claims, caps.items, caps.include_claims);
    let (assignments, om_assign) =
        take_slice(&full.assignments, caps.items, caps.include_assignments);
    let (questions, om_q) = take_slice(&full.questions, caps.items, caps.include_questions);
    let (history, om_hist) = take_tail(&full.history, caps.items, caps.include_history);
    let (blockers, om_blk) = take_slice(&full.decision.blockers, caps.items, caps.include_blockers);
    let (agents, om_agents) = take_slice(&full.agents, caps.items, caps.include_agents);

    let (nodes, om_nodes) = take_slice(&full.all_nodes, caps.nodes, caps.include_graph);
    let node_ids: HashSet<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
    let eligible_edges: Vec<&GraphEdge> = if caps.include_graph {
        full.all_edges
            .iter()
            .filter(|e| node_ids.contains(e.from.as_str()) && node_ids.contains(e.to.as_str()))
            .collect()
    } else {
        Vec::new()
    };
    let edges: Vec<GraphEdge> = eligible_edges
        .iter()
        .take(caps.edges)
        .map(|e| (*e).clone())
        .collect();
    let om_edges = full.all_edges.len().saturating_sub(edges.len());

    let omissions = Omissions {
        facts: om_facts,
        corroborations: om_corr,
        disputes: om_disp,
        resolved_disputes: om_res,
        missing_evidence: om_miss,
        signals: om_sig,
        documents: om_doc,
        claims: om_claims,
        assignments: om_assign,
        questions: om_q,
        history: om_hist,
        blockers: om_blk,
        agents: om_agents,
        nodes: om_nodes,
        edges: om_edges,
        invalid_corroborations_ignored: full.invalid_corroborations_ignored,
        budget_trimmed: caps.budget_trimmed,
    };
    let truncated = omissions.has_any();

    VisualizationExport {
        schema_version: SCHEMA_VERSION,
        format: opts.format,
        direction: opts.direction,
        counts: full.counts.clone(),
        readiness: ReadinessView {
            ready: full.decision.converged,
            converged: full.decision.converged,
            has_extended_events: full.decision.has_extended_events,
            blocker_count: full.decision.blockers.len(),
            blockers,
        },
        ownership: OwnershipView {
            agents,
            active_claims,
            assignments,
        },
        facts,
        corroborations,
        disputes,
        resolved_disputes,
        missing_evidence,
        signals,
        coverage: CoverageView {
            total_docs: full.cov_sum.total_docs,
            required_docs: full.cov_sum.required_docs,
            optional_docs: full.cov_sum.optional_docs,
            unread_docs: full.cov_sum.unread_docs,
            partially_read_docs: full.cov_sum.partially_read_docs,
            fully_read_docs: full.cov_sum.fully_read_docs,
            required_unread: full.cov_sum.required_unread,
            required_partial: full.cov_sum.required_partial,
            required_fully_read: full.cov_sum.required_fully_read,
            required_coverage_bps: full.cov_sum.required_coverage_bps,
            required_docs_complete: full.cov_sum.required_docs_complete,
            verified_docs: full.cov_sum.verified_docs,
            unverified_docs: full.cov_sum.unverified_docs,
            required_unverified: full.cov_sum.required_unverified,
            invalidated_read_events: full.cov_sum.invalidated_read_events,
            documents,
        },
        iterations: IterationView {
            configured: full.iter_configured,
            run_state: full.iter_run_state.to_string(),
            stop_reason: full.iter_stop_reason.clone(),
            iteration: full.iter_num,
            active_iteration_id: full.iter_active_id.clone(),
            max_iterations: full.iter_max,
            budget_units: full.iter_budget_units,
            budget_used: full.iter_budget_used,
            budget_reserved: full.iter_budget_reserved,
            max_no_progress: full.iter_max_no_progress,
            no_progress_rounds: full.iter_no_progress_rounds,
            unresolved_questions: questions,
            history,
        },
        graph: GraphView { nodes, edges },
        omissions,
        truncated,
    }
}

fn render_json(v: &VisualizationExport) -> Result<String, (&'static str, &'static str)> {
    serde_json::to_string(v).map_err(|_| ("LEDGER_INVALID", "Failed to serialize JSON export"))
}

fn render_markdown(v: &VisualizationExport, max_label: usize) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "# Research Ledger Visualization");
    let _ = writeln!(s);
    let _ = writeln!(s, "## Readiness");
    let _ = writeln!(
        s,
        "- Ready: {} | Facts: {} (corroborated {}, disputed {}, unverified {}, unconfirmed {}) | Active claims: {} | Blockers: {}",
        v.readiness.ready,
        v.counts.facts,
        v.counts.corroborated,
        v.counts.disputed,
        v.counts.unverified,
        v.counts.unconfirmed,
        v.counts.active_claims,
        v.readiness.blocker_count
    );
    if v.counts.evidence_registry_corrupt {
        let _ = writeln!(
            s,
            "- WARNING: Extract registry failed integrity verification."
        );
    }
    for b in &v.readiness.blockers {
        let _ = writeln!(
            s,
            "- [{}] {} ({}): {}",
            esc_markdown(&b.severity, 16),
            esc_markdown(&b.code, 48),
            esc_markdown(&b.ref_id, 48),
            esc_markdown(&b.explanation, max_label.saturating_mul(2))
        );
    }

    if !v.ownership.agents.is_empty()
        || !v.ownership.active_claims.is_empty()
        || !v.ownership.assignments.is_empty()
    {
        let _ = writeln!(s);
        let _ = writeln!(s, "## Ownership");
        if !v.ownership.agents.is_empty() {
            let _ = writeln!(
                s,
                "| Agent | Facts | Corr | Disp | Res | Claims | Assign | Docs |"
            );
            let _ = writeln!(
                s,
                "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"
            );
            for a in &v.ownership.agents {
                let _ = writeln!(
                    s,
                    "| {} | {} | {} | {} | {} | {} | {} | {} |",
                    esc_markdown(&a.agent, max_label),
                    a.facts,
                    a.corroborations,
                    a.disputes,
                    a.resolutions,
                    a.active_claims,
                    a.active_assignments,
                    a.docs_read
                );
            }
        }
        for c in &v.ownership.active_claims {
            let _ = writeln!(
                s,
                "- Claim: {} owns {} (expires {})",
                esc_markdown(&c.agent, max_label),
                esc_markdown(&c.scope, max_label),
                c.lease_expiry
            );
        }
        for a in &v.ownership.assignments {
            let _ = writeln!(
                s,
                "- Assignment: {} on {} ({}, reserve {})",
                esc_markdown(&a.agent, max_label),
                esc_markdown(&a.scope, max_label),
                esc_markdown(&a.iteration_id, max_label),
                a.budget_reserve
            );
        }
    }

    if !v.facts.is_empty() || !v.corroborations.is_empty() {
        let _ = writeln!(s);
        let _ = writeln!(s, "## Evidence & Corroboration");
        for f in &v.facts {
            let host = f.citation_host.as_deref().unwrap_or("none");
            let _ = writeln!(
                s,
                "- F{} [{}] agent={} host={} bound={} corr={} disp={}: {}",
                f.seq,
                esc_markdown(&f.status, 16),
                esc_markdown(&f.agent, max_label),
                esc_markdown(host, max_label),
                f.evidence_bound,
                f.corroborations,
                f.disputes,
                esc_markdown(&f.text, max_label)
            );
        }
        for c in &v.corroborations {
            let host = c.citation_host.as_deref().unwrap_or("none");
            let _ = writeln!(
                s,
                "- Corroborates F{}: seq {} by {} via {}",
                c.target_fact_seq,
                c.seq,
                esc_markdown(&c.agent, max_label),
                esc_markdown(host, max_label)
            );
        }
    }

    if !v.disputes.is_empty() || !v.resolved_disputes.is_empty() {
        let _ = writeln!(s);
        let _ = writeln!(s, "## Disputes");
        for d in &v.disputes {
            let _ = writeln!(
                s,
                "- Active D{} on F{} by {} (counterBound={}): {}",
                d.seq,
                d.target_fact_seq,
                esc_markdown(&d.agent, max_label),
                d.counter_evidence_bound,
                esc_markdown(&d.reason, max_label)
            );
        }
        for r in &v.resolved_disputes {
            let _ = writeln!(
                s,
                "- Resolved D{} on F{} via C{} by {} (seq {}): {}",
                r.dispute_seq,
                r.target_fact_seq,
                r.corroboration_seq,
                esc_markdown(&r.resolver, max_label),
                r.seq,
                esc_markdown(&r.rationale, max_label)
            );
        }
    }

    if !v.missing_evidence.is_empty() {
        let _ = writeln!(s);
        let _ = writeln!(s, "## Missing Evidence");
        for m in &v.missing_evidence {
            let _ = writeln!(
                s,
                "- [{}] {} ({}): {}",
                esc_markdown(&m.severity, 16),
                esc_markdown(&m.category, 32),
                esc_markdown(&m.ref_id, max_label),
                esc_markdown(&m.summary, max_label)
            );
        }
    }

    if !v.signals.is_empty() {
        let _ = writeln!(s);
        let _ = writeln!(s, "## Signals");
        for sig in &v.signals {
            let _ = writeln!(
                s,
                "- S{} [{} {} {}] by {}: {}",
                sig.seq,
                esc_markdown(&sig.kind, 32),
                esc_markdown(&sig.severity, 16),
                esc_markdown(&sig.status, 16),
                esc_markdown(&sig.created_by, max_label),
                esc_markdown(&sig.text, max_label)
            );
        }
    }

    if v.coverage.total_docs > 0 || !v.coverage.documents.is_empty() {
        let _ = writeln!(s);
        let _ = writeln!(s, "## Document Coverage");
        let _ = writeln!(
            s,
            "- Total: {} | Required: {} | Verified: {} | Unread req: {} | Partial req: {}",
            v.coverage.total_docs,
            v.coverage.required_docs,
            v.coverage.verified_docs,
            v.coverage.required_unread,
            v.coverage.required_partial
        );
        for d in &v.coverage.documents {
            let pct = f64::from(d.coverage_bps) / 100.0;
            let _ = writeln!(
                s,
                "- {} (r{}, {}): {} {:.2}%, verified={}, sections={}/{}",
                esc_markdown(&d.name, max_label),
                d.revision,
                if d.required { "required" } else { "optional" },
                esc_markdown(&d.read_status, 24),
                pct,
                d.evidence_verified,
                d.sections_read,
                d.sections_total
            );
        }
    }

    if v.iterations.configured
        || !v.iterations.history.is_empty()
        || !v.iterations.unresolved_questions.is_empty()
    {
        let _ = writeln!(s);
        let _ = writeln!(s, "## Iterations");
        let _ = writeln!(
            s,
            "- State: {} | Iteration: {}/{} | Budget: {}/{} (reserved {}) | No-progress: {}/{}",
            esc_markdown(&v.iterations.run_state, 24),
            v.iterations.iteration,
            v.iterations.max_iterations,
            v.iterations.budget_used,
            v.iterations.budget_units,
            v.iterations.budget_reserved,
            v.iterations.no_progress_rounds,
            v.iterations.max_no_progress
        );
        if let Some(ref reason) = v.iterations.stop_reason {
            let _ = writeln!(s, "- Stop reason: {}", esc_markdown(reason, max_label));
        }
        for q in &v.iterations.unresolved_questions {
            let _ = writeln!(s, "- Open question: {}", esc_markdown(q, max_label));
        }
        for h in &v.iterations.history {
            let _ = writeln!(
                s,
                "- #{} {} [{}] spent={} carried={} critical={}",
                h.iteration,
                esc_markdown(&h.iteration_id, max_label),
                esc_markdown(&h.status, 24),
                h.budget_spent,
                h.carried_signal_count,
                h.critical_signal_count
            );
        }
    }

    let _ = writeln!(s);
    let _ = writeln!(s, "## Omissions");
    let _ = writeln!(
        s,
        "- truncated={} budgetTrimmed={} omittedTotal={} (facts={}, corr={}, disp={}, res={}, miss={}, sig={}, docs={}, claims={}, assign={}, q={}, hist={}, blk={}, agents={}, nodes={}, edges={}, invalidCorrIgnored={})",
        v.truncated,
        v.omissions.budget_trimmed,
        v.omissions.total_items(),
        v.omissions.facts,
        v.omissions.corroborations,
        v.omissions.disputes,
        v.omissions.resolved_disputes,
        v.omissions.missing_evidence,
        v.omissions.signals,
        v.omissions.documents,
        v.omissions.claims,
        v.omissions.assignments,
        v.omissions.questions,
        v.omissions.history,
        v.omissions.blockers,
        v.omissions.agents,
        v.omissions.nodes,
        v.omissions.edges,
        v.omissions.invalid_corroborations_ignored
    );
    s
}

fn mermaid_node_line(n: &GraphNode, max_label: usize) -> String {
    let lbl = esc_mermaid(&n.label, max_label);
    match n.kind.as_str() {
        "document" => format!("  {}[/\"{lbl}\"/]", n.id),
        "signal" => format!("  {}((\"{lbl}\"))", n.id),
        "agent" => format!("  {}{{\"{lbl}\"}}", n.id),
        "host" => format!("  {}(\"{lbl}\")", n.id),
        _ => format!("  {}[\"{lbl}\"]", n.id),
    }
}

fn render_mermaid(v: &VisualizationExport, max_label: usize) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "flowchart {}", v.direction.as_str());
    let _ = writeln!(
        s,
        "  %% ready={} facts={} disputed={} unverified={} unconfirmed={} docs={} signals={} iter={}",
        v.readiness.ready,
        v.counts.facts,
        v.counts.disputed,
        v.counts.unverified,
        v.counts.unconfirmed,
        v.counts.documents_total,
        v.counts.signals_total,
        v.iterations.iteration
    );

    let mut by_class: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for n in &v.graph.nodes {
        let _ = writeln!(s, "{}", mermaid_node_line(n, max_label));
        let cls = match (n.kind.as_str(), n.status.as_str()) {
            ("fact", "disputed") => "disputed",
            ("fact", "unverified") => "unverified",
            ("fact", "unconfirmed") => "unconfirmed",
            ("fact", _) => "corroborated",
            ("document", "doc_ready") => "docReady",
            ("document", "doc_required") => "docRequired",
            ("document", _) => "docOptional",
            ("signal", "critical") => "sigCritical",
            ("signal", "signal_open") => "sigOpen",
            ("signal", _) => "sigDone",
            ("agent", _) => "agentNode",
            ("host", "unverified") => "unverified",
            ("host", _) => "hostNode",
            ("iteration", "ready") => "docReady",
            _ => "iterNode",
        };
        by_class.entry(cls).or_default().push(&n.id);
    }

    for e in &v.graph.edges {
        let line = match e.kind.as_str() {
            "disputes" => format!("  {} -. disputes .-> {}", e.from, e.to),
            "corroborates" => format!("  {} -->|corroborates| {}", e.from, e.to),
            "resolved_dispute" => format!("  {} ==>|resolved| {}", e.from, e.to),
            "unverified_evidence" => format!("  {} -. unverified .-> {}", e.from, e.to),
            "evidence" => format!("  {} -->|evidence| {}", e.from, e.to),
            "verified_for" => format!("  {} -->|verified_for| {}", e.from, e.to),
            "reads" => format!("  {} -->|reads| {}", e.from, e.to),
            "owns" => format!("  {} -->|owns| {}", e.from, e.to),
            "flags" => format!("  {} -. flags .-> {}", e.from, e.to),
            "carries" => format!("  {} -->|carries| {}", e.from, e.to),
            _ => format!("  {} -->|rel| {}", e.from, e.to),
        };
        let _ = writeln!(s, "{line}");
    }

    if !v.graph.nodes.is_empty() {
        let _ = writeln!(
            s,
            "  classDef corroborated fill:#0f5132,stroke:#75dd9b,color:#ffffff"
        );
        let _ = writeln!(
            s,
            "  classDef disputed fill:#5c1f1f,stroke:#ff4d4d,color:#ffffff,stroke-width:2px"
        );
        let _ = writeln!(
            s,
            "  classDef unverified fill:#4b3b08,stroke:#ffd166,color:#ffffff"
        );
        let _ = writeln!(
            s,
            "  classDef unconfirmed fill:#123b5d,stroke:#67b7dc,color:#ffffff"
        );
        let _ = writeln!(
            s,
            "  classDef docReady fill:#0f5132,stroke:#75dd9b,color:#ffffff"
        );
        let _ = writeln!(
            s,
            "  classDef docRequired fill:#5c1f1f,stroke:#ff8a8a,color:#ffffff"
        );
        let _ = writeln!(
            s,
            "  classDef docOptional fill:#1f2937,stroke:#9ca3af,color:#ffffff"
        );
        let _ = writeln!(
            s,
            "  classDef sigCritical fill:#5c1f1f,stroke:#ff4d4d,color:#ffffff,stroke-width:2px"
        );
        let _ = writeln!(
            s,
            "  classDef sigOpen fill:#4b3b08,stroke:#ffd166,color:#ffffff"
        );
        let _ = writeln!(
            s,
            "  classDef sigDone fill:#1f4d2e,stroke:#75dd9b,color:#ffffff"
        );
        let _ = writeln!(
            s,
            "  classDef agentNode fill:#3c2f6f,stroke:#b69cff,color:#ffffff"
        );
        let _ = writeln!(
            s,
            "  classDef hostNode fill:#1f2937,stroke:#67b7dc,color:#ffffff"
        );
        let _ = writeln!(
            s,
            "  classDef iterNode fill:#1e293b,stroke:#cbd5e1,color:#ffffff"
        );
        for (cls, ids) in by_class {
            let _ = writeln!(s, "  class {} {cls}", ids.join(","));
        }
    }

    let _ = writeln!(
        s,
        "  %% Omissions: truncated={} budgetTrimmed={} total={} nodes={} edges={} facts={} disp={} corr={} docs={} sig={}",
        v.truncated,
        v.omissions.budget_trimmed,
        v.omissions.total_items(),
        v.omissions.nodes,
        v.omissions.edges,
        v.omissions.facts,
        v.omissions.disputes,
        v.omissions.corroborations,
        v.omissions.documents,
        v.omissions.signals
    );
    s
}

const HTML_STYLE: &str = "\
:root{--bg:#0b0f17;--card:#131a27;--line:#253147;--text:#eef3fc;--muted:#9aa9c4;--good:#69f0ae;--warn:#ffd166;--bad:#ff6b81;--accent:#67b7dc}\
*{box-sizing:border-box}body{margin:0;padding:20px;font:14px/1.45 ui-sans-serif,system-ui,sans-serif;background:var(--bg);color:var(--text)}\
main{max-width:1100px;margin:0 auto}h1{margin:0 0 6px;font-size:22px}h2{margin:0 0 10px;font-size:13px;text-transform:uppercase;letter-spacing:.06em;color:var(--accent)}\
section{background:var(--card);border:1px solid var(--line);border-radius:10px;padding:14px 16px;margin-top:14px}\
.badge{display:inline-block;padding:2px 8px;border-radius:999px;font-size:11px;font-weight:600;border:1px solid var(--line)}\
.ok{color:var(--good)}.warn{color:var(--warn)}.bad{color:var(--bad)}\
.grid{display:grid;grid-template-columns:repeat(auto-fit,minmax(130px,1fr));gap:8px;margin-top:10px}\
.metric{padding:10px;border:1px solid var(--line);border-radius:8px}.metric b{display:block;font-size:20px}.metric span{font-size:11px;color:var(--muted)}\
table{width:100%;border-collapse:collapse;font-size:12px}th,td{text-align:left;padding:6px 8px;border-bottom:1px solid var(--line);vertical-align:top;overflow-wrap:anywhere}\
th{color:var(--muted);font-size:11px;text-transform:uppercase}.bar{height:6px;background:#1e293b;border-radius:999px;overflow:hidden;margin-top:4px}.bar>i{display:block;height:100%;background:var(--good)}\
ul{margin:6px 0 0;padding-left:18px}li{margin:3px 0;overflow-wrap:anywhere}code{font-family:ui-monospace,monospace;font-size:12px}footer{margin-top:14px;color:var(--muted);font-size:11px}\
@media print{body{background:#fff;color:#111}section,.metric{border-color:#ccc;background:#fff}.muted,th,footer{color:#555}}";

fn render_html(v: &VisualizationExport, max_label: usize, minimal_style: bool) -> String {
    let mut s = String::new();
    let _ = write!(
        s,
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none';\"><title>Nexus Research Ledger Visualization</title>"
    );
    if !minimal_style {
        let _ = write!(s, "<style>{HTML_STYLE}</style>");
    }
    let _ = write!(s, "</head><body><main>");

    let ready_cls = if v.readiness.ready { "ok" } else { "bad" };
    let ready_lbl = if v.readiness.ready {
        "READY"
    } else {
        "NOT READY"
    };
    let _ = write!(
        s,
        "<header><h1>Nexus Research Ledger</h1><span class=\"badge {ready_cls}\">{ready_lbl}</span></header>"
    );

    // Readiness & metrics
    let _ = write!(s, "<section id=\"sec_readiness\"><h2>Readiness</h2>");
    if minimal_style {
        let _ = write!(
            s,
            "<p>facts={} corr={} disp={} unv={} unc={} claims={} docs={}/{} sig={} blk={}</p>",
            v.counts.facts,
            v.counts.corroborated,
            v.counts.disputed,
            v.counts.unverified,
            v.counts.unconfirmed,
            v.counts.active_claims,
            v.counts.documents_verified,
            v.counts.documents_total,
            v.counts.signals_active,
            v.readiness.blocker_count
        );
    } else {
        let _ = write!(
            s,
            "<div class=\"grid\">\
<div class=\"metric\"><b>{}</b><span>Facts</span></div>\
<div class=\"metric\"><b class=\"ok\">{}</b><span>Corroborated</span></div>\
<div class=\"metric\"><b class=\"bad\">{}</b><span>Disputed</span></div>\
<div class=\"metric\"><b class=\"warn\">{}</b><span>Unverified</span></div>\
<div class=\"metric\"><b>{}</b><span>Unconfirmed</span></div>\
<div class=\"metric\"><b>{}</b><span>Active Claims</span></div>\
<div class=\"metric\"><b>{}/{}</b><span>Docs Verified</span></div>\
<div class=\"metric\"><b>{}</b><span>Active Signals</span></div>\
<div class=\"metric\"><b>{}</b><span>Blockers</span></div>\
</div>",
            v.counts.facts,
            v.counts.corroborated,
            v.counts.disputed,
            v.counts.unverified,
            v.counts.unconfirmed,
            v.counts.active_claims,
            v.counts.documents_verified,
            v.counts.documents_total,
            v.counts.signals_active,
            v.readiness.blocker_count
        );
    }
    if !v.readiness.blockers.is_empty() {
        let _ = write!(s, "<ul>");
        for b in &v.readiness.blockers {
            let _ = write!(
                s,
                "<li><b>{}</b> <code>{}</code> ({}): {}</li>",
                esc_html(&b.severity),
                esc_html(&b.code),
                esc_html(&b.ref_id),
                esc_html(&sanitize_plain(&b.explanation, max_label.saturating_mul(2)))
            );
        }
        let _ = write!(s, "</ul>");
    }
    let _ = write!(s, "</section>");

    if !v.ownership.agents.is_empty()
        || !v.ownership.active_claims.is_empty()
        || !v.ownership.assignments.is_empty()
    {
        let _ = write!(s, "<section id=\"sec_ownership\"><h2>Ownership</h2>");
        if !v.ownership.agents.is_empty() {
            let _ = write!(s, "<table><thead><tr><th>Agent</th><th>Facts</th><th>Corr</th><th>Disp</th><th>Res</th><th>Claims</th><th>Assign</th><th>Docs</th></tr></thead><tbody>");
            for a in &v.ownership.agents {
                let _ = write!(
                    s,
                    "<tr id=\"{}\"><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                    esc_html(&a.agent_id),
                    esc_html(&a.agent),
                    a.facts,
                    a.corroborations,
                    a.disputes,
                    a.resolutions,
                    a.active_claims,
                    a.active_assignments,
                    a.docs_read
                );
            }
            let _ = write!(s, "</tbody></table>");
        }
        if !v.ownership.active_claims.is_empty() || !v.ownership.assignments.is_empty() {
            let _ = write!(s, "<ul>");
            for c in &v.ownership.active_claims {
                let _ = write!(
                    s,
                    "<li id=\"{}\">Claim: {} owns <code>{}</code> (exp {})</li>",
                    esc_html(&c.id),
                    esc_html(&c.agent),
                    esc_html(&c.scope),
                    c.lease_expiry
                );
            }
            for a in &v.ownership.assignments {
                let _ = write!(
                    s,
                    "<li>Assignment: {} on <code>{}</code> ({}, reserve {})</li>",
                    esc_html(&a.agent),
                    esc_html(&a.scope),
                    esc_html(&a.iteration_id),
                    a.budget_reserve
                );
            }
            let _ = write!(s, "</ul>");
        }
        let _ = write!(s, "</section>");
    }

    if !v.facts.is_empty() || !v.corroborations.is_empty() {
        let _ = write!(
            s,
            "<section id=\"sec_evidence\"><h2>Evidence &amp; Corroboration</h2>"
        );
        if !v.facts.is_empty() {
            let _ = write!(s, "<table><thead><tr><th>Fact</th><th>Status</th><th>Agent</th><th>Host</th><th>Summary</th></tr></thead><tbody>");
            for f in &v.facts {
                let cls = match f.status.as_str() {
                    "CORROBORATED" => "ok",
                    "DISPUTED" => "bad",
                    "UNVERIFIED" => "warn",
                    _ => "",
                };
                let host = f.citation_host.as_deref().unwrap_or("none");
                let _ = write!(
                    s,
                    "<tr id=\"{}\"><td>F{}</td><td class=\"{cls}\">{}</td><td>{}</td><td><code>{}</code></td><td>{}</td></tr>",
                    esc_html(&f.id),
                    f.seq,
                    esc_html(&f.status),
                    esc_html(&f.agent),
                    esc_html(host),
                    esc_html(&f.text)
                );
            }
            let _ = write!(s, "</tbody></table>");
        }
        if !v.corroborations.is_empty() {
            let _ = write!(s, "<ul>");
            for c in &v.corroborations {
                let host = c.citation_host.as_deref().unwrap_or("none");
                let _ = write!(
                    s,
                    "<li id=\"{}\">C{} corroborates F{} by {} via <code>{}</code></li>",
                    esc_html(&c.id),
                    c.seq,
                    c.target_fact_seq,
                    esc_html(&c.agent),
                    esc_html(host)
                );
            }
            let _ = write!(s, "</ul>");
        }
        let _ = write!(s, "</section>");
    }

    if !v.disputes.is_empty() || !v.resolved_disputes.is_empty() {
        let _ = write!(s, "<section id=\"sec_disputes\"><h2>Disputes</h2><ul>");
        for d in &v.disputes {
            let _ = write!(
                s,
                "<li id=\"{}\"><b class=\"bad\">ACTIVE</b> D{} on F{} by {}: {}</li>",
                esc_html(&d.id),
                d.seq,
                d.target_fact_seq,
                esc_html(&d.agent),
                esc_html(&d.reason)
            );
        }
        for r in &v.resolved_disputes {
            let _ = write!(
                s,
                "<li id=\"{}\"><b class=\"ok\">RESOLVED</b> D{} on F{} via C{} by {}: {}</li>",
                esc_html(&r.id),
                r.dispute_seq,
                r.target_fact_seq,
                r.corroboration_seq,
                esc_html(&r.resolver),
                esc_html(&r.rationale)
            );
        }
        let _ = write!(s, "</ul></section>");
    }

    if !v.missing_evidence.is_empty() {
        let _ = write!(
            s,
            "<section id=\"sec_missing\"><h2>Missing Evidence</h2><ul>"
        );
        for m in &v.missing_evidence {
            let _ = write!(
                s,
                "<li id=\"{}\"><b>{}</b> {} (<code>{}</code>): {}</li>",
                esc_html(&m.id),
                esc_html(&m.severity),
                esc_html(&m.category),
                esc_html(&m.ref_id),
                esc_html(&m.summary)
            );
        }
        let _ = write!(s, "</ul></section>");
    }

    if !v.signals.is_empty() {
        let _ = write!(s, "<section id=\"sec_signals\"><h2>Signals</h2><ul>");
        for sig in &v.signals {
            let _ = write!(
                s,
                "<li id=\"{}\">S{} [{} {} {}] by {}: {}</li>",
                esc_html(&sig.id),
                sig.seq,
                esc_html(&sig.kind),
                esc_html(&sig.severity),
                esc_html(&sig.status),
                esc_html(&sig.created_by),
                esc_html(&sig.text)
            );
        }
        let _ = write!(s, "</ul></section>");
    }

    if v.coverage.total_docs > 0 || !v.coverage.documents.is_empty() {
        let _ = write!(s, "<section id=\"sec_coverage\"><h2>Document Coverage</h2>");
        for d in &v.coverage.documents {
            let pct_int = (d.coverage_bps / 100).min(100);
            let pct = f64::from(d.coverage_bps) / 100.0;
            let req = if d.required { "required" } else { "optional" };
            let _ = write!(
                s,
                "<div id=\"{}\"><b>{}</b> (r{}, {req}, {}, verified={}, {}/{}){bar}</div>",
                esc_html(&d.id),
                esc_html(&d.name),
                d.revision,
                esc_html(&d.read_status),
                d.evidence_verified,
                d.sections_read,
                d.sections_total,
                bar = if minimal_style {
                    format!(" {pct:.1}%")
                } else {
                    format!("<div class=\"bar\"><i style=\"width:{pct_int}%\"></i></div>")
                }
            );
        }
        let _ = write!(s, "</section>");
    }

    if v.iterations.configured
        || !v.iterations.history.is_empty()
        || !v.iterations.unresolved_questions.is_empty()
    {
        let _ = write!(s, "<section id=\"sec_iterations\"><h2>Iterations</h2>");
        let _ = write!(
            s,
            "<p>State: <b>{}</b> | Iteration {}/{} | Budget {}/{} (reserved {}) | No-progress {}/{}</p>",
            esc_html(&v.iterations.run_state),
            v.iterations.iteration,
            v.iterations.max_iterations,
            v.iterations.budget_used,
            v.iterations.budget_units,
            v.iterations.budget_reserved,
            v.iterations.no_progress_rounds,
            v.iterations.max_no_progress
        );
        if !v.iterations.unresolved_questions.is_empty() {
            let _ = write!(s, "<ul>");
            for q in &v.iterations.unresolved_questions {
                let _ = write!(s, "<li>Open question: {}</li>", esc_html(q));
            }
            let _ = write!(s, "</ul>");
        }
        if !v.iterations.history.is_empty() {
            let _ = write!(s, "<table><thead><tr><th>Iter</th><th>ID</th><th>Status</th><th>Spent</th><th>Carried</th><th>Critical</th></tr></thead><tbody>");
            for h in &v.iterations.history {
                let _ = write!(
                    s,
                    "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                    h.iteration,
                    esc_html(&h.iteration_id),
                    esc_html(&h.status),
                    h.budget_spent,
                    h.carried_signal_count,
                    h.critical_signal_count
                );
            }
            let _ = write!(s, "</tbody></table>");
        }
        let _ = write!(s, "</section>");
    }

    let _ = write!(
        s,
        "<section id=\"sec_omissions\"><h2>Omissions</h2><p>truncated={} budgetTrimmed={} total={} (facts={} corr={} disp={} res={} miss={} sig={} docs={} claims={} assign={} q={} hist={} blk={} agents={} nodes={} edges={} invalidCorrIgnored={})</p></section>",
        v.truncated,
        v.omissions.budget_trimmed,
        v.omissions.total_items(),
        v.omissions.facts,
        v.omissions.corroborations,
        v.omissions.disputes,
        v.omissions.resolved_disputes,
        v.omissions.missing_evidence,
        v.omissions.signals,
        v.omissions.documents,
        v.omissions.claims,
        v.omissions.assignments,
        v.omissions.questions,
        v.omissions.history,
        v.omissions.blockers,
        v.omissions.agents,
        v.omissions.nodes,
        v.omissions.edges,
        v.omissions.invalid_corroborations_ignored
    );

    let _ = write!(
        s,
        "<footer>Static read-only export by Nexus (no scripts, no external requests, no active links). Layout adapted from IRYS blackboard-mcp (MIT).</footer></main></body></html>"
    );
    s
}

fn render_with_caps(
    full: &FullModel,
    opts: ExportOptions,
    caps: Caps,
) -> Result<String, (&'static str, &'static str)> {
    let view = materialize(full, opts, caps);
    match opts.format {
        Format::Json => render_json(&view),
        Format::Markdown => Ok(render_markdown(&view, opts.max_label_bytes)),
        Format::Mermaid => Ok(render_mermaid(&view, opts.max_label_bytes)),
        Format::Html => Ok(render_html(&view, opts.max_label_bytes, caps.minimal_style)),
    }
}

/// Export a deterministic bounded visualization of the authenticated ledger.
/// Never slices serialized syntax mid-token; instead drops lowest-priority
/// collections and caps monotonically until the output fits `opts.budget_bytes`.
pub fn export_ledger(
    ledger: &Ledger,
    opts: ExportOptions,
    now: u64,
) -> Result<String, (&'static str, &'static str)> {
    if opts.budget_bytes < MIN_BUDGET_BYTES || opts.budget_bytes > MAX_BUDGET_BYTES {
        return Err((
            "LEDGER_INVALID",
            "--budget-bytes must be between 256 and 262144",
        ));
    }
    if opts.max_nodes == 0 || opts.max_nodes > MAX_NODES_LIMIT {
        return Err(("LEDGER_INVALID", "--max-nodes must be between 1 and 500"));
    }
    if opts.max_edges > MAX_EDGES_LIMIT {
        return Err(("LEDGER_INVALID", "--max-edges must be between 0 and 1000"));
    }
    if opts.max_items == 0 || opts.max_items > MAX_ITEMS_LIMIT {
        return Err(("LEDGER_INVALID", "--max-items must be between 1 and 200"));
    }
    if opts.max_label_bytes < MIN_LABEL_BYTES || opts.max_label_bytes > MAX_LABEL_BYTES {
        return Err((
            "LEDGER_INVALID",
            "--max-label-bytes must be between 12 and 256",
        ));
    }

    let full = build_full_model(ledger, opts.max_label_bytes, now);
    let mut caps = Caps::from_options(opts);
    let first = render_with_caps(&full, opts, caps)?;
    if first.len() <= opts.budget_bytes {
        return Ok(first);
    }

    caps.budget_trimmed = true;
    // Try progressively tighter item/graph caps first so high-priority problems stay visible.
    let item_steps = [caps.items / 2, caps.items / 4, 16, 10, 6, 4, 2, 1];
    for step in item_steps {
        let next = step.min(caps.items);
        if next == 0 {
            continue;
        }
        caps.items = next;
        caps.nodes = caps.nodes.min(next.saturating_mul(2).max(4));
        caps.edges = caps.edges.min(next.saturating_mul(2));
        let candidate = render_with_caps(&full, opts, caps)?;
        if candidate.len() <= opts.budget_bytes {
            return Ok(candidate);
        }
    }

    // Drop lowest-priority sections in strict deterministic order.
    let drop_sequence: [fn(&mut Caps); 14] = [
        |c| c.minimal_style = true,
        |c| c.include_history = false,
        |c| c.include_corroborations = false,
        |c| c.include_resolutions = false,
        |c| c.include_agents = false,
        |c| c.include_assignments = false,
        |c| c.include_claims = false,
        |c| c.include_questions = false,
        |c| c.include_signals = false,
        |c| c.include_documents = false,
        |c| c.include_facts = false,
        |c| c.include_missing = false,
        |c| c.include_disputes = false,
        |c| {
            c.include_blockers = false;
            c.include_graph = false;
        },
    ];
    for drop in drop_sequence {
        drop(&mut caps);
        let candidate = render_with_caps(&full, opts, caps)?;
        if candidate.len() <= opts.budget_bytes {
            return Ok(candidate);
        }
    }

    Err((
        "LEDGER_INVALID",
        "--budget-bytes is too small for the minimal format envelope",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::{scope_key, ExtractRecord};

    const H1: &str = "1111111111111111111111111111111111111111111111111111111111111111";
    const H2: &str = "2222222222222222222222222222222222222222222222222222222222222222";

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
    fn sanitize_and_escape_handle_malformed_unicode_and_injections() {
        // Multi-byte UTF-8 boundary truncation must never panic.
        let s = "👩‍🔬日本語परीक्षाاختبار";
        for max in 0..=40 {
            let out = sanitize_plain(s, max);
            assert!(out.len() <= max, "max={max} out={out:?}");
        }
        let bidi = "ok\u{202e}evil\u{202c}\x00\x07\x1b[31m\r\n\ttext";
        let clean = sanitize_plain(bidi, 64);
        assert!(!clean.contains('\u{202e}'));
        assert!(!clean.contains('\x00'));
        assert!(!clean.contains('\x07'));
        assert!(!clean.contains('\n'));

        let evil = "a\"]\n%%{init:{}}%%\nclick a \"https://x\" #quot; `<script>alert(1)</script>` [x](https://evil)";
        let m = esc_mermaid(evil, 200);
        assert!(!m.contains('\n'));
        assert!(!m.contains("%%"));
        assert!(!m.contains('<'));
        assert!(!m.contains('>'));
        assert!(!m.contains('"'));
        assert!(!m.contains('`'));
        assert!(!m.contains('#') || !m.contains("#quot;"));

        let md = esc_markdown(evil, 200);
        assert!(!md.contains("<script>"));
        assert!(!md.contains("[x](https://evil)"));
        assert!(!md.contains("https://"));

        let html = esc_html("<img src=x onerror=\"alert('1')\">");
        assert_eq!(
            html,
            "&lt;img src=x onerror=&quot;alert(&#39;1&#39;)&quot;&gt;"
        );
    }

    #[test]
    fn safe_ids_are_ascii_lowercase_and_keyword_free() {
        for raw in [
            "end",
            "subgraph",
            "class",
            "",
            "123",
            "a b/c<script>",
            "日本語",
        ] {
            let id = safe_id("node", raw);
            assert!(id.starts_with("node_"));
            assert!(id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'));
            assert_eq!(id, safe_id("node", raw));
        }
        assert_ne!(safe_id("agent", "end"), safe_id("agent", "end!"));
    }

    #[test]
    fn deterministic_bounded_large_graph_across_all_formats() {
        let mut l = Ledger::default();
        seed(&mut l, "https://a.example/p", H1);
        seed(&mut l, "https://b.example/p", H2);
        for i in 0..120u64 {
            let scope = scope_key(&format!("https://a.example/item/{i}"), None).unwrap();
            let f = l
                .note(
                    NoteKind::Fact,
                    &format!("worker-{}", i % 12),
                    &scope,
                    Some(&format!("Fact {i} Ω 日本語 <b>tag</b> %%{{x}}%%")),
                    Some("https://a.example/p"),
                    Some(H1),
                    100 + i,
                )
                .unwrap();
            if i % 2 == 0 {
                l.corroborate(
                    &format!("checker-{}", i % 6),
                    f.seq,
                    Some("https://b.example/p"),
                    Some(H2),
                    None,
                    300 + i,
                )
                .unwrap();
            }
            if i % 10 == 0 {
                l.dispute(
                    "auditor",
                    f.seq,
                    Some("Disputed value"),
                    None,
                    None,
                    500 + i,
                )
                .unwrap();
            }
        }

        for fmt in [
            Format::Json,
            Format::Markdown,
            Format::Mermaid,
            Format::Html,
        ] {
            let opts = ExportOptions {
                format: fmt,
                budget_bytes: if fmt == Format::Html { 4096 } else { 2048 },
                max_nodes: 20,
                max_edges: 20,
                max_items: 12,
                max_label_bytes: 48,
                direction: Direction::Lr,
            };
            let a = export_ledger(&l, opts, 1000).unwrap();
            let b = export_ledger(&l, opts, 1000).unwrap();
            assert_eq!(a, b);
            assert!(a.len() <= opts.budget_bytes, "{fmt:?}: {}", a.len());
            if fmt == Format::Json {
                let v: serde_json::Value = serde_json::from_str(&a).unwrap();
                assert_eq!(v["truncated"], true);
            }
            if fmt == Format::Html {
                let lower = a.to_ascii_lowercase();
                assert!(!lower.contains("<script"));
                assert!(!lower.contains("href="));
                assert!(!lower.contains("src="));
            }
        }
    }

    #[test]
    fn reuses_readiness_projection_for_converged_and_blocked_ledgers() {
        let mut l = Ledger::default();
        seed(&mut l, "https://a.example/p", H1);
        seed(&mut l, "https://b.example/p", H2);
        let scope = scope_key("https://a.example/p", None).unwrap();
        let f = l
            .note(
                NoteKind::Fact,
                "alice",
                &scope,
                Some("ok"),
                Some("https://a.example/p"),
                Some(H1),
                10,
            )
            .unwrap();
        let d1 = research::digest(&l, 100, 8192);
        let v1: serde_json::Value =
            serde_json::from_str(&export_ledger(&l, ExportOptions::default(), 100).unwrap())
                .unwrap();
        assert_eq!(v1["readiness"]["ready"], d1.ready);
        assert!(!d1.ready);

        l.corroborate(
            "bob",
            f.seq,
            Some("https://b.example/p"),
            Some(H2),
            None,
            11,
        )
        .unwrap();
        let d2 = research::digest(&l, 100, 8192);
        let v2: serde_json::Value =
            serde_json::from_str(&export_ledger(&l, ExportOptions::default(), 100).unwrap())
                .unwrap();
        assert_eq!(v2["readiness"]["ready"], d2.ready);
        assert!(d2.ready);
    }
}
