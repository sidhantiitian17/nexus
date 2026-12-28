//! Section 9 native Rust convergence gate on the authenticated swarm ledger.
//!
//! Adapted and hardened after inspecting `@iqidis/blackboard-mcp`
//! (`bb_convergence`, `logic.ts`, `render/fmt.ts`) and `src/swarm/convergence.py`
//! in `dl1683/irys-stateful-swarms` (MIT commit
//! `df4904836f9132288ecc110192798d59ab00f943`, Copyright (c) 2026 Devansh;
//! no code copied):
//! - **Single decision function**: `evaluate_from_facts` is the sole authority
//!   for `ready` / `converged` across CLI `nexus ledger digest`, MCP
//!   `nexus_research_digest`, MCP `nexus_research_status`, and MCP
//!   `nexus_research_convergence`.
//! - **Hard gates (no scoring override)**: rejects IRYS's heuristic 0-100
//!   `convergenceScore` and any override/bypass flag. Convergence is `true`
//!   if and only if every hard gate passes and `blockers` is empty:
//!   1. Existing RESEARCH-01 gates: `facts > 0`, `disputed == 0`,
//!      `unverified == 0`, `unconfirmed == 0`, `active_claims == 0`
//!      (plus `evidence_registry_corrupt == false`).
//!   2. Required documents (when registered): every required doc is
//!      `fully_read` AND `evidence_verified` (self-reported reading alone
//!      never satisfies verification; optional docs never block).
//!   3. Active signals (`OPEN` or `ACKNOWLEDGED` — acknowledging never clears):
//!      - `CRITICAL` severity (`CRITICAL_SIGNAL`)
//!      - `MISSING_EVIDENCE` / `MISSING_CITATION` (`MISSING_REQUIRED_EVIDENCE`)
//!      - `STALE_FINDING` (`STALE_EVIDENCE`)
//!      - `FOLLOW_UP` / `UNRESOLVED_QUESTION` / `KNOWLEDGE_GAP` /
//!        `CONTRADICTION` / `SOURCE_CONFLICT` (`UNRESOLVED_TASK`)
//!   4. Pending iteration questions projected purely from `NoteKind::Iteration`
//!      via `iterations::project_state` (`UNRESOLVED_ITERATION_QUESTIONS`), with
//!      `evaluate_from_facts_with_open_questions` accepting a prospective count
//!      for atomic `open`/`complete` snapshot computation without recursion.
//! - **Legacy compatibility**: when no extended events (`DOC_REGISTER`,
//!   `DOC_READ`, `SIGNAL`, `SIGNAL_UPDATE`, `ITERATION`) exist and the extract
//!   registry is intact, `has_extended_events` is `false` and `digest`/`status`
//!   omit the optional `convergence` object so legacy workflows stay byte-identical.
//! - **Bounded machine-readable blockers**: sorted highest severity first,
//!   capped by `limit` and `budgetBytes`, with concise bounded explanations.

use crate::coverage::{self, ReadStatus};
use crate::ledger::{Ledger, NoteKind};
use crate::research::{self, FactEval};
use crate::signals::{self, SignalKind, SignalSeverity, SignalStatus};
use serde::Serialize;
use serde_json::{json, Value};

pub const DEFAULT_LIMIT: usize = 50;
pub const MAX_LIMIT: usize = 200;
pub const DEFAULT_BUDGET_BYTES: usize = 8 * 1024;
pub const MAX_BUDGET_BYTES: usize = 64 * 1024;
pub const MAX_DIGEST_BLOCKERS: usize = 16;
const MAX_SNIPPET_BYTES: usize = 96;
const MAX_DOC_LABEL_BYTES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvergenceBlocker {
    pub code: String,
    pub category: String,
    pub severity: String,
    #[serde(rename = "ref")]
    pub ref_id: String,
    pub explanation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FactGateSummary {
    pub total: usize,
    pub corroborated: usize,
    pub disputed: usize,
    pub resolved_disputes: usize,
    pub unverified: usize,
    pub unconfirmed: usize,
    pub active_claims: usize,
    pub evidence_registry_corrupt: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentGateSummary {
    pub total: usize,
    pub required: usize,
    pub optional: usize,
    pub unread: usize,
    pub partial: usize,
    pub fully_read: usize,
    pub verified: usize,
    pub required_unverified: usize,
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalGateSummary {
    pub total: usize,
    pub open: usize,
    pub acknowledged: usize,
    pub resolved: usize,
    pub expired: usize,
    pub active_critical: usize,
    pub active_required_evidence: usize,
    pub active_stale_evidence: usize,
    pub active_unresolved_tasks: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IterationGateSummary {
    pub open_questions: usize,
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GateSummary {
    pub facts: FactGateSummary,
    pub documents: DocumentGateSummary,
    pub signals: SignalGateSummary,
    pub iterations: IterationGateSummary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvergenceDecision {
    pub converged: bool,
    pub has_extended_events: bool,
    pub gate_summary: GateSummary,
    pub blockers: Vec<ConvergenceBlocker>,
}

/// Compact bounded summary attached to `Digest` / `status` only when extended
/// events (`DOC_*`, `SIGNAL*`) exist or the extract registry is corrupt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DigestConvergence {
    pub converged: bool,
    pub blocker_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blockers: Vec<ConvergenceBlocker>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub blockers_omitted: usize,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

fn is_zero(v: &usize) -> bool {
    *v == 0
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    let trimmed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.len() <= max_bytes {
        return trimmed;
    }
    let mut end = max_bytes.saturating_sub(3);
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &trimmed[..end])
}

fn priority_rank(code: &str) -> u8 {
    match code {
        "EVIDENCE_REGISTRY_CORRUPT" => 0,
        "DISPUTED_FACTS" => 1,
        "CRITICAL_SIGNAL" => 2,
        "UNVERIFIED_FACTS" => 3,
        "MISSING_REQUIRED_EVIDENCE" => 4,
        "COVERAGE_REQUIRED_UNVERIFIED" => 5,
        "COVERAGE_REQUIRED_UNREAD" => 6,
        "COVERAGE_REQUIRED_PARTIAL" => 7,
        "STALE_EVIDENCE" => 8,
        "UNCONFIRMED_FACTS" => 9,
        "ACTIVE_CLAIMS" => 10,
        "UNRESOLVED_TASK" => 11,
        "UNRESOLVED_ITERATION_QUESTIONS" => 12,
        "NO_FACTS" => 13,
        _ => 20,
    }
}

fn has_extended_ledger_events(ledger: &Ledger) -> bool {
    ledger.registry_corrupt()
        || ledger.notes().iter().any(|n| {
            matches!(
                n.kind,
                NoteKind::DocRegister
                    | NoteKind::DocRead
                    | NoteKind::Signal
                    | NoteKind::SignalUpdate
                    | NoteKind::Iteration
            )
        })
}

/// Sole canonical readiness/convergence decision reused across CLI digest,
/// MCP digest, MCP status, and MCP convergence.
pub(crate) fn evaluate_from_facts(ledger: &Ledger, facts: &FactEval) -> ConvergenceDecision {
    let open_iteration_questions = crate::iterations::project_state(ledger)
        .unresolved_questions
        .len();
    evaluate_from_facts_with_open_questions(ledger, facts, open_iteration_questions)
}

/// Evaluate convergence with a prospective pending iteration question count
/// (used by `iterations::compute_snapshot` before appending an `Open`/`Complete`
/// event so closing the last pending question can converge in the same step
/// without recursing back into `evaluate_from_facts`).
pub(crate) fn evaluate_from_facts_with_open_questions(
    ledger: &Ledger,
    facts: &FactEval,
    open_iteration_questions: usize,
) -> ConvergenceDecision {
    let has_extended_events = has_extended_ledger_events(ledger) || open_iteration_questions > 0;
    let mut blockers: Vec<ConvergenceBlocker> = Vec::new();

    // 1. Existing hard gates (always enforced identically to RESEARCH-01).
    if facts.evidence_registry_corrupt {
        blockers.push(ConvergenceBlocker {
            code: "EVIDENCE_REGISTRY_CORRUPT".to_string(),
            category: "evidence".to_string(),
            severity: "CRITICAL".to_string(),
            ref_id: "registry".to_string(),
            explanation: "Extract registry failed integrity verification; all citations are treated as unverified.".to_string(),
        });
    }
    if facts.facts == 0 {
        blockers.push(ConvergenceBlocker {
            code: "NO_FACTS".to_string(),
            category: "fact".to_string(),
            severity: "HIGH".to_string(),
            ref_id: "ledger".to_string(),
            explanation:
                "At least one evidence-bound FACT note is required before research can converge."
                    .to_string(),
        });
    }
    if facts.disputed > 0 {
        blockers.push(ConvergenceBlocker {
            code: "DISPUTED_FACTS".to_string(),
            category: "fact".to_string(),
            severity: "CRITICAL".to_string(),
            ref_id: "facts".to_string(),
            explanation: format!(
                "{} FACT note(s) have active disputes; resolve each dispute with independent evidence and corroboration.",
                facts.disputed
            ),
        });
    }
    if facts.unverified > 0 {
        blockers.push(ConvergenceBlocker {
            code: "UNVERIFIED_FACTS".to_string(),
            category: "fact".to_string(),
            severity: "HIGH".to_string(),
            ref_id: "facts".to_string(),
            explanation: format!(
                "{} FACT note(s) are not bound to a complete recorded extract.",
                facts.unverified
            ),
        });
    }
    if facts.unconfirmed > 0 {
        blockers.push(ConvergenceBlocker {
            code: "UNCONFIRMED_FACTS".to_string(),
            category: "fact".to_string(),
            severity: "MEDIUM".to_string(),
            ref_id: "facts".to_string(),
            explanation: format!(
                "{} FACT note(s) lack independent corroboration from another agent and registrable host.",
                facts.unconfirmed
            ),
        });
    }
    if facts.active_claims > 0 {
        blockers.push(ConvergenceBlocker {
            code: "ACTIVE_CLAIMS".to_string(),
            category: "claim".to_string(),
            severity: "MEDIUM".to_string(),
            ref_id: "claims".to_string(),
            explanation: format!(
                "{} scope claim lease(s) are still active; wait for release or expiry.",
                facts.active_claims
            ),
        });
    }

    // 2. Document coverage & evidence verification gates (required docs only).
    let cov_state = coverage::compute_coverage(ledger);
    let cov_sum = coverage::coverage_summary(&cov_state);
    for doc in cov_state.documents.values() {
        if !doc.required {
            continue;
        }
        let label = truncate_utf8(&doc.name, MAX_DOC_LABEL_BYTES);
        match doc.read_status {
            ReadStatus::Unread => {
                blockers.push(ConvergenceBlocker {
                    code: "COVERAGE_REQUIRED_UNREAD".to_string(),
                    category: "coverage".to_string(),
                    severity: "HIGH".to_string(),
                    ref_id: format!("doc:{}", doc.doc_id),
                    explanation: format!(
                        "Required document '{}' (rev {}) has no reading progress on the current revision.",
                        label, doc.revision
                    ),
                });
            }
            ReadStatus::PartiallyRead => {
                blockers.push(ConvergenceBlocker {
                    code: "COVERAGE_REQUIRED_PARTIAL".to_string(),
                    category: "coverage".to_string(),
                    severity: "HIGH".to_string(),
                    ref_id: format!("doc:{}", doc.doc_id),
                    explanation: format!(
                        "Required document '{}' (rev {}) is only partially read ({:.2}%).",
                        label, doc.revision, doc.coverage_pct
                    ),
                });
            }
            ReadStatus::FullyRead => {}
        }
        if !doc.evidence_verified {
            blockers.push(ConvergenceBlocker {
                code: "COVERAGE_REQUIRED_UNVERIFIED".to_string(),
                category: "coverage".to_string(),
                severity: "HIGH".to_string(),
                ref_id: format!("doc:{}", doc.doc_id),
                explanation: format!(
                    "Required document '{}' (rev {}) is not verified against a complete recorded extract; self-reported reading alone does not verify evidence.",
                    label, doc.revision
                ),
            });
        }
    }

    // 3. Structured signal gates (both OPEN and ACKNOWLEDGED are active).
    let all_signals = signals::project_signals(ledger);
    let mut open_count = 0usize;
    let mut ack_count = 0usize;
    let mut resolved_count = 0usize;
    let mut expired_count = 0usize;
    let mut active_critical = 0usize;
    let mut active_required_evidence = 0usize;
    let mut active_stale_evidence = 0usize;
    let mut active_unresolved_tasks = 0usize;

    for sig in &all_signals {
        match sig.status {
            SignalStatus::Open => open_count += 1,
            SignalStatus::Acknowledged => ack_count += 1,
            SignalStatus::Resolved => {
                resolved_count += 1;
                continue;
            }
            SignalStatus::Expired => {
                expired_count += 1;
                continue;
            }
        }
        let status_str = match sig.status {
            SignalStatus::Open => "OPEN",
            SignalStatus::Acknowledged => "ACKNOWLEDGED",
            SignalStatus::Resolved | SignalStatus::Expired => unreachable!(),
        };
        let snippet = truncate_utf8(&sig.text, MAX_SNIPPET_BYTES);
        let ref_id = format!("seq:{}", sig.seq);
        let guidance = signals::resolution_guidance(sig.kind, sig.severity);

        if sig.severity == SignalSeverity::Critical {
            active_critical += 1;
            blockers.push(ConvergenceBlocker {
                code: "CRITICAL_SIGNAL".to_string(),
                category: "signal".to_string(),
                severity: "CRITICAL".to_string(),
                ref_id: ref_id.clone(),
                explanation: format!(
                    "Active CRITICAL {} signal ({}): '{}'. {}",
                    sig.kind.as_str(),
                    status_str,
                    snippet,
                    guidance
                ),
            });
        }

        match sig.kind {
            SignalKind::MissingEvidence | SignalKind::MissingCitation => {
                active_required_evidence += 1;
                blockers.push(ConvergenceBlocker {
                    code: "MISSING_REQUIRED_EVIDENCE".to_string(),
                    category: "evidence".to_string(),
                    severity: "HIGH".to_string(),
                    ref_id,
                    explanation: format!(
                        "Active {} signal ({}): '{}'. {}",
                        sig.kind.as_str(),
                        status_str,
                        snippet,
                        guidance
                    ),
                });
            }
            SignalKind::StaleFinding => {
                active_stale_evidence += 1;
                blockers.push(ConvergenceBlocker {
                    code: "STALE_EVIDENCE".to_string(),
                    category: "evidence".to_string(),
                    severity: "HIGH".to_string(),
                    ref_id,
                    explanation: format!(
                        "Active STALE_FINDING signal ({}): '{}'. {}",
                        status_str, snippet, guidance
                    ),
                });
            }
            SignalKind::FollowUp
            | SignalKind::UnresolvedQuestion
            | SignalKind::KnowledgeGap
            | SignalKind::Contradiction
            | SignalKind::SourceConflict => {
                active_unresolved_tasks += 1;
                blockers.push(ConvergenceBlocker {
                    code: "UNRESOLVED_TASK".to_string(),
                    category: "task".to_string(),
                    severity: "MEDIUM".to_string(),
                    ref_id,
                    explanation: format!(
                        "Active {} signal ({}): '{}'. {}",
                        sig.kind.as_str(),
                        status_str,
                        snippet,
                        guidance
                    ),
                });
            }
        }
    }

    // 4. Pending iteration questions gate (projected purely from `NoteKind::Iteration`).
    if open_iteration_questions > 0 {
        blockers.push(ConvergenceBlocker {
            code: "UNRESOLVED_ITERATION_QUESTIONS".to_string(),
            category: "iteration".to_string(),
            severity: "MEDIUM".to_string(),
            ref_id: "iterations".to_string(),
            explanation: format!(
                "{} pending iteration question(s) remain unresolved; resolve each with rationale in an iteration complete step.",
                open_iteration_questions
            ),
        });
    }

    // Deterministic priority ordering: highest severity / critical gates first.
    blockers.sort_by(|a, b| {
        (priority_rank(&a.code), &a.code, &a.ref_id).cmp(&(
            priority_rank(&b.code),
            &b.code,
            &b.ref_id,
        ))
    });

    let converged = blockers.is_empty();
    let gate_summary = GateSummary {
        facts: FactGateSummary {
            total: facts.facts,
            corroborated: facts.corroborated,
            disputed: facts.disputed,
            resolved_disputes: facts.resolved_disputes,
            unverified: facts.unverified,
            unconfirmed: facts.unconfirmed,
            active_claims: facts.active_claims,
            evidence_registry_corrupt: facts.evidence_registry_corrupt,
        },
        documents: DocumentGateSummary {
            total: cov_sum.total_docs,
            required: cov_sum.required_docs,
            optional: cov_sum.optional_docs,
            unread: cov_sum.required_unread,
            partial: cov_sum.required_partial,
            fully_read: cov_sum.required_fully_read,
            verified: cov_sum.verified_docs,
            required_unverified: cov_sum.required_unverified,
            complete: cov_sum.required_docs_complete && cov_sum.required_unverified == 0,
        },
        signals: SignalGateSummary {
            total: all_signals.len(),
            open: open_count,
            acknowledged: ack_count,
            resolved: resolved_count,
            expired: expired_count,
            active_critical,
            active_required_evidence,
            active_stale_evidence,
            active_unresolved_tasks,
        },
        iterations: IterationGateSummary {
            open_questions: open_iteration_questions,
            complete: open_iteration_questions == 0,
        },
    };

    ConvergenceDecision {
        converged,
        has_extended_events,
        gate_summary,
        blockers,
    }
}

/// Evaluate convergence directly from a loaded `Ledger`.
pub fn evaluate(ledger: &Ledger, now: u64) -> ConvergenceDecision {
    let (facts, _) = research::evaluate_facts(ledger, now);
    evaluate_from_facts(ledger, &facts)
}

/// Build the compact optional `DigestConvergence` summary when extended events exist.
pub fn digest_summary(decision: &ConvergenceDecision) -> Option<DigestConvergence> {
    if !decision.has_extended_events {
        return None;
    }
    let total = decision.blockers.len();
    let blockers: Vec<ConvergenceBlocker> = decision
        .blockers
        .iter()
        .take(MAX_DIGEST_BLOCKERS)
        .cloned()
        .collect();
    let omitted = total.saturating_sub(blockers.len());
    Some(DigestConvergence {
        converged: decision.converged,
        blocker_count: total,
        blockers,
        blockers_omitted: omitted,
        truncated: omitted > 0,
    })
}

fn serialized_len(val: &Value) -> usize {
    serde_json::to_string(val).map_or(usize::MAX, |s| s.len())
}

/// Serialize a strictly bounded machine-readable convergence report for MCP.
/// Never overflows `budget_bytes` when the minimal decision envelope fits, and
/// never exposes any scoring override or bypass flag.
pub fn bounded_report(decision: &ConvergenceDecision, limit: usize, budget_bytes: usize) -> Value {
    let total = decision.blockers.len();
    let build = |items: &[ConvergenceBlocker], include_summary: bool| -> Value {
        let returned = items.len();
        let omitted = total.saturating_sub(returned);
        if include_summary {
            json!({
                "converged": decision.converged,
                "ready": decision.converged,
                "hasExtendedEvents": decision.has_extended_events,
                "gateSummary": decision.gate_summary,
                "blockerCount": total,
                "returned": returned,
                "omitted": omitted,
                "truncated": omitted > 0,
                "blockers": items
            })
        } else {
            json!({
                "converged": decision.converged,
                "ready": decision.converged,
                "hasExtendedEvents": decision.has_extended_events,
                "blockerCount": total,
                "returned": returned,
                "omitted": omitted,
                "truncated": omitted > 0,
                "blockers": items
            })
        }
    };

    let mut include_summary = true;
    if serialized_len(&build(&[], true)) > budget_bytes {
        include_summary = false;
    }
    let mut out: Vec<ConvergenceBlocker> = Vec::new();
    for blocker in decision.blockers.iter().take(limit) {
        out.push(blocker.clone());
        if serialized_len(&build(&out, include_summary)) > budget_bytes {
            out.pop();
            break;
        }
    }
    build(&out, include_summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coverage::{self, MarkReadRequest, RegisterDocRequest};
    use crate::ledger::{scope_key, ExtractRecord, Note, SignalData};

    const HASH1: &str = "1111111111111111111111111111111111111111111111111111111111111111";
    const HASH2: &str = "2222222222222222222222222222222222222222222222222222222222222222";
    const HASH3: &str = "3333333333333333333333333333333333333333333333333333333333333333";

    fn seed(l: &mut Ledger, url: &str, hash: &str) {
        l.add_extract(ExtractRecord {
            hash: hash.to_string(),
            url: url.to_string(),
            ts: 1,
            bytes: 42,
            truncated: false,
            prev: None,
            mac: None,
        });
    }

    fn base_ledger() -> (Ledger, u64) {
        let mut l = Ledger::default();
        seed(&mut l, "https://a.example/item", HASH1);
        seed(&mut l, "https://b.example/item", HASH2);
        seed(&mut l, "https://c.example/item", HASH3);
        let scope = scope_key("https://a.example/item", None).unwrap();
        let fact = l
            .note(
                NoteKind::Fact,
                "alice",
                &scope,
                Some("metric is 42"),
                Some("https://a.example/item"),
                Some(HASH1),
                10,
            )
            .unwrap();
        l.corroborate(
            "bob",
            fact.seq,
            Some("https://b.example/item"),
            Some(HASH2),
            None,
            11,
        )
        .unwrap();
        (l, fact.seq)
    }

    #[allow(clippy::too_many_arguments)]
    fn push_signal(
        l: &mut Ledger,
        kind: &str,
        severity: &str,
        status: &str,
        text: &str,
        target: Option<u64>,
        cite: Option<&str>,
        hash: Option<&str>,
    ) -> u64 {
        let seq = l.head_seq().saturating_add(1);
        let note = Note {
            seq,
            ts: 20 + seq,
            kind: if target.is_some() {
                NoteKind::SignalUpdate
            } else {
                NoteKind::Signal
            },
            agent: if target.is_some() { "dave" } else { "carol" }.into(),
            scope: "https://a.example/item".into(),
            text: Some(text.into()),
            citation_url: cite.map(str::to_string),
            extract_hash: hash.map(str::to_string),
            lease_expiry: None,
            target_seq: target,
            dispute_seq: None,
            corroboration_seq: None,
            signal: Some(SignalData {
                kind: if target.is_some() {
                    None
                } else {
                    Some(kind.into())
                },
                severity: if target.is_some() {
                    None
                } else {
                    Some(severity.into())
                },
                status: status.into(),
                fact_refs: if status == "RESOLVED" {
                    vec![l.notes()[0].seq]
                } else {
                    vec![]
                },
                source_refs: Vec::new(),
                dedup_key: None,
            }),
            coverage: None,
            iteration: None,
            prev: None,
            mac: None,
        };
        let mut notes = l.notes().to_vec();
        notes.push(note);
        let mut rebuilt = Ledger::from_notes(notes);
        seed(&mut rebuilt, "https://a.example/item", HASH1);
        seed(&mut rebuilt, "https://b.example/item", HASH2);
        seed(&mut rebuilt, "https://c.example/item", HASH3);
        *l = rebuilt;
        seq
    }

    fn codes(d: &ConvergenceDecision) -> Vec<&str> {
        d.blockers.iter().map(|b| b.code.as_str()).collect()
    }

    #[test]
    fn legacy_base_converges_without_extended_events() {
        let (l, _) = base_ledger();
        let d = evaluate(&l, 100);
        assert!(d.converged);
        assert!(!d.has_extended_events);
        assert!(d.blockers.is_empty());
        assert!(digest_summary(&d).is_none());
    }

    #[test]
    fn empty_ledger_blocks_with_no_facts() {
        let d = evaluate(&Ledger::default(), 100);
        assert!(!d.converged);
        assert!(!d.has_extended_events);
        assert_eq!(codes(&d), vec!["NO_FACTS"]);
    }

    #[test]
    fn required_doc_needs_both_full_read_and_verified_evidence() {
        let (mut l, _) = base_ledger();
        let text = "# Doc\n\n## Sec1\nAlpha\n\n## Sec2\nBeta";
        let (h, b, _) = coverage::content_fingerprint(text);
        let (_, outcome) = coverage::apply_register(
            &mut l,
            "alice",
            RegisterDocRequest {
                name: "req.md",
                source_url: Some("https://doc.example/req"),
                text: Some(text),
                content_hash: None,
                text_bytes: None,
                sections: None,
                required: true,
                expected_revision: None,
            },
            30,
        )
        .unwrap();
        let d = evaluate(&l, 100);
        assert!(!d.converged);
        assert!(d.has_extended_events);
        assert!(codes(&d).contains(&"COVERAGE_REQUIRED_UNREAD"));
        assert!(codes(&d).contains(&"COVERAGE_REQUIRED_UNVERIFIED"));

        // Mark all read without extract verification -> STILL blocked.
        coverage::apply_mark_read(
            &mut l,
            "alice",
            MarkReadRequest {
                doc_id: &outcome.doc_id,
                expected_revision: 1,
                section_ids: None,
                mark_all: true,
            },
            31,
        )
        .unwrap();
        let d = evaluate(&l, 100);
        assert!(!d.converged);
        assert_eq!(codes(&d), vec!["COVERAGE_REQUIRED_UNVERIFIED"]);

        // Now bind exact extract -> converged.
        l.add_extract(ExtractRecord {
            hash: h,
            url: "https://doc.example/req".into(),
            ts: 32,
            bytes: b,
            truncated: false,
            prev: None,
            mac: None,
        });
        let d = evaluate(&l, 100);
        assert!(d.converged);
        assert!(d.blockers.is_empty());
    }

    #[test]
    fn signals_block_independently_and_ack_never_clears() {
        for (kind, sev, expected) in [
            ("FOLLOW_UP", "CRITICAL", "CRITICAL_SIGNAL"),
            ("MISSING_EVIDENCE", "LOW", "MISSING_REQUIRED_EVIDENCE"),
            ("MISSING_CITATION", "MEDIUM", "MISSING_REQUIRED_EVIDENCE"),
            ("STALE_FINDING", "LOW", "STALE_EVIDENCE"),
            ("FOLLOW_UP", "LOW", "UNRESOLVED_TASK"),
            ("UNRESOLVED_QUESTION", "HIGH", "UNRESOLVED_TASK"),
            ("KNOWLEDGE_GAP", "MEDIUM", "UNRESOLVED_TASK"),
            ("CONTRADICTION", "HIGH", "UNRESOLVED_TASK"),
            ("SOURCE_CONFLICT", "MEDIUM", "UNRESOLVED_TASK"),
        ] {
            let (mut l, _) = base_ledger();
            let sseq = push_signal(&mut l, kind, sev, "OPEN", "blocker text", None, None, None);
            let d = evaluate(&l, 100);
            assert!(!d.converged);
            assert!(
                codes(&d).contains(&expected),
                "{kind}/{sev}: {:?}",
                codes(&d)
            );

            // ACKNOWLEDGED still blocks.
            push_signal(
                &mut l,
                kind,
                sev,
                "ACKNOWLEDGED",
                "seen",
                Some(sseq),
                None,
                None,
            );
            let d = evaluate(&l, 100);
            assert!(!d.converged);
            assert!(
                codes(&d).contains(&expected),
                "{kind}/{sev} ack: {:?}",
                codes(&d)
            );

            // RESOLVED with bound evidence clears.
            push_signal(
                &mut l,
                kind,
                sev,
                "RESOLVED",
                "fixed",
                Some(sseq),
                Some("https://a.example/item"),
                Some(HASH1),
            );
            let d = evaluate(&l, 100);
            assert!(d.converged, "{kind}/{sev} resolved: {:?}", codes(&d));
        }
    }

    #[test]
    fn bounded_report_never_overflows_budget_or_emits_score() {
        let (mut l, _) = base_ledger();
        for i in 0..10 {
            push_signal(
                &mut l,
                "FOLLOW_UP",
                if i == 0 { "CRITICAL" } else { "LOW" },
                "OPEN",
                &format!("long follow-up task description number {i} needing attention"),
                None,
                None,
                None,
            );
        }
        let d = evaluate(&l, 100);
        assert_eq!(d.blockers[0].code, "CRITICAL_SIGNAL");
        for budget in [256usize, 512, 1024] {
            let r = bounded_report(&d, 50, budget);
            let len = serialized_len(&r);
            assert!(len <= budget, "budget {budget} exceeded: {len}");
            assert_eq!(r["converged"], false);
            assert_eq!(r["ready"], false);
            assert!(r.get("score").is_none());
            assert_eq!(
                r["returned"].as_u64().unwrap() + r["omitted"].as_u64().unwrap(),
                r["blockerCount"].as_u64().unwrap()
            );
        }
    }

    #[test]
    fn utf8_truncation_respects_char_boundaries() {
        let s = "日本語のテスト文字列".repeat(20);
        let out = truncate_utf8(&s, 40);
        assert!(out.len() <= 40);
        assert!(out.ends_with("..."));
    }

    #[test]
    fn pending_iteration_questions_block_convergence_and_clear_when_resolved() {
        use crate::ledger::{IterationEvent, IterationSnapshot};

        let (mut l, _) = base_ledger();
        // Baseline without iteration events keeps legacy behavior.
        let base = evaluate(&l, 100);
        assert!(base.converged);
        assert!(!base.has_extended_events);

        let dummy_snap = IterationSnapshot {
            ledger_head_seq: l.head_seq(),
            facts_total: 1,
            corroborated: 1,
            disputed: 0,
            resolved_disputes: 0,
            unverified: 0,
            unconfirmed: 0,
            active_claims: 0,
            docs_fully_read: 0,
            docs_verified: 0,
            signals_resolved: 0,
            signals_expired: 0,
            blocker_count: 1,
            open_questions_count: 1,
            converged: false,
            snapshot_hash: "0000000000000000".to_string(),
        };
        l.push_iteration_event(
            "alice",
            "iteration:control",
            None,
            IterationEvent::Open {
                iteration_id: "iter-0001".to_string(),
                iteration: 1,
                max_iterations: 4,
                budget_units: 100,
                max_no_progress: 2,
                budget_spend: 0,
                added_questions: vec!["Check tax rate".to_string()],
                carried_signal_seqs: Vec::new(),
                critical_signal_seqs: Vec::new(),
                prior_snapshot: dummy_snap.clone(),
            },
            40,
        )
        .unwrap();

        let blocked = evaluate(&l, 100);
        assert!(!blocked.converged);
        assert!(blocked.has_extended_events);
        assert_eq!(codes(&blocked), vec!["UNRESOLVED_ITERATION_QUESTIONS"]);

        // Prospective zero count allows closing the last pending question to converge in the same step.
        let (facts, _) = research::evaluate_facts(&l, 100);
        let prospective = evaluate_from_facts_with_open_questions(&l, &facts, 0);
        assert!(prospective.converged);
        assert!(prospective.blockers.is_empty());

        // Persisting the resolved question clears the gate on standard evaluate().
        l.push_iteration_event(
            "alice",
            "iteration:control",
            Some("answered"),
            IterationEvent::Complete {
                iteration_id: "iter-0001".to_string(),
                iteration: 1,
                budget_spend: 5,
                progress_made: false,
                no_progress_rounds: 1,
                resolved_questions: vec!["Check tax rate".to_string()],
                stop_reason: Some("CONVERGED".to_string()),
                post_snapshot: dummy_snap,
            },
            41,
        )
        .unwrap();
        let cleared = evaluate(&l, 100);
        assert!(cleared.converged);
        assert!(cleared.blockers.is_empty());
        assert!(cleared.has_extended_events);
    }

    #[test]
    fn signal_guidance_matches_shared_expiry_policy_for_all_categories() {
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
                let (mut l, _) = base_ledger();
                let seq = push_signal(&mut l, kind, sev, "OPEN", "policy check", None, None, None);
                let ref_id = format!("seq:{seq}");
                let d = evaluate(&l, 100);
                let relevant: Vec<&ConvergenceBlocker> =
                    d.blockers.iter().filter(|b| b.ref_id == ref_id).collect();
                assert!(!relevant.is_empty(), "{kind}/{sev} emitted no blocker");
                for b in relevant {
                    let lower = b.explanation.to_ascii_lowercase();
                    if protected {
                        assert!(
                            !lower.contains("expire"),
                            "protected {kind}/{sev} ({}) misleadingly suggests expiry: {}",
                            b.code,
                            b.explanation
                        );
                    } else {
                        assert!(
                            lower.contains("explicitly expire"),
                            "low-risk {kind}/{sev} ({}) should retain expiry guidance: {}",
                            b.code,
                            b.explanation
                        );
                    }
                }
            }
        }
    }
}
