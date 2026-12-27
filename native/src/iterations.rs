//! Native Rust iterative research control layered on the authenticated swarm ledger.
//!
//! Design provenance (inspected `dl1683/irys-stateful-swarms`, MIT License,
//! Copyright (c) 2026 Devansh, commit `df4904836f9132288ecc110192798d59ab00f943`,
//! no code copied):
//! - `@iqidis/blackboard-mcp` (`packages/blackboard-mcp/src/index.ts`,
//!   `bb_iterate`): simple counter bump with optional silent expiry of
//!   low/medium signals.
//! - Python coordinator (`src/loop/__init__.py` `run_loop`, `src/loop/control.py`,
//!   `src/loop/state.py`): entry-admission gates before incrementing iteration,
//!   diminishing-returns tracking, stop precedence (convergence before caps),
//!   and explicit snapshots.
//!
//! Adopted principles and hardened differences:
//! - **Single source of truth & lock reuse**: all iteration state is projected
//!   strictly from append-only `ITERATION` records in `ledger.jsonl` under
//!   `ledger::with_locked_ledger` (exclusive POSIX `flock`, STATE-AUTH-01 HMAC
//!   hash chain, fsync). No parallel store or lock file exists.
//! - **No autonomous loop or browser action**: every transition is an explicit
//!   caller-driven MCP step; zero background threads, zero LLM calls, zero
//!   browser operations, and no automatic retry of interrupted iterations
//!   (reusing the workflow safety rule from `workflow.rs`).
//! - **Cooperative cancellation**: mutating functions accept `&AtomicBool`
//!   (matching `worker.rs`, `workflow.rs`, and `parallel.rs`) and refuse to
//!   commit when set, alongside persistent explicit `Cancel` records.
//! - **No silent expiry & no scoring override**: unresolved signals (including
//!   `CRITICAL` and `ACKNOWLEDGED`) are derived live from `signals.rs` and
//!   carried forward verbatim. Convergence delegates to
//!   `convergence::evaluate_from_facts` and also requires zero pending
//!   unresolved iteration questions.
//! - **Code-derived progress**: stagnation compares authenticated ledger
//!   snapshots before and after each iteration — ignoring noise notes and
//!   never trusting caller-reported progress flags.

use crate::convergence;
use crate::ledger::{
    self, IterationEvent, IterationSnapshot, Ledger, NoteKind, MAX_ITERATION_QUESTIONS,
    MAX_ITERATION_QUESTION_BYTES, MAX_TEXT_BYTES,
};
use crate::research;
use crate::signals::{self, SignalSeverity, SignalStatus};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

pub const DEFAULT_MAX_ITERATIONS: u64 = 12;
pub const MAX_MAX_ITERATIONS: u64 = 100;
pub const DEFAULT_BUDGET_UNITS: u64 = 1000;
pub const MAX_BUDGET_UNITS: u64 = 10_000_000;
pub const DEFAULT_MAX_NO_PROGRESS: u64 = 2;
pub const MAX_MAX_NO_PROGRESS: u64 = 20;
pub const DEFAULT_STATUS_LIMIT: usize = 10;
pub const MAX_STATUS_LIMIT: usize = 50;
pub const DEFAULT_STATUS_BUDGET_BYTES: usize = 8 * 1024;
pub const MAX_STATUS_BUDGET_BYTES: usize = 64 * 1024;
const CONTROL_SCOPE: &str = "iteration:control";

pub type OpErr = (String, &'static str);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RunState {
    Idle,
    Open,
    BetweenIterations,
    Stopped,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveAssignment {
    pub seq: u64,
    pub iteration_id: String,
    pub agent: String,
    pub scope: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    pub budget_reserve: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IterationHistoryEntry {
    pub iteration_id: String,
    pub iteration: u64,
    pub status: String,
    pub budget_spent: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress_made: Option<bool>,
    pub no_progress_rounds: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    pub prior_snapshot_hash: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub post_snapshot_hash: Option<String>,
    pub carried_signal_count: usize,
    pub critical_signal_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
}

#[derive(Debug, Clone)]
pub struct IterationState {
    pub configured: bool,
    pub run_state: RunState,
    pub stop_reason: Option<String>,
    pub iteration: u64,
    pub active_iteration_id: Option<String>,
    pub max_iterations: u64,
    pub budget_units: u64,
    pub budget_used: u64,
    pub budget_reserved: u64,
    pub max_no_progress: u64,
    pub no_progress_rounds: u64,
    pub open_snapshot: Option<IterationSnapshot>,
    pub prior_snapshot: Option<IterationSnapshot>,
    pub unresolved_questions: Vec<String>,
    pub active_assignments: Vec<ActiveAssignment>,
    pub history: Vec<IterationHistoryEntry>,
}

pub struct StepRequest<'a> {
    pub action: &'a str,
    pub expected_iteration: u64,
    pub iteration_id: Option<&'a str>,
    pub max_iterations: Option<u64>,
    pub budget_units: Option<u64>,
    pub max_no_progress: Option<u64>,
    pub budget_spend: u64,
    pub questions: &'a [String],
    pub resolved_questions: &'a [String],
    pub rationale: Option<&'a str>,
}

fn normalize_question(raw: &str) -> Result<String, OpErr> {
    let trimmed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.is_empty()
        || trimmed.len() > MAX_ITERATION_QUESTION_BYTES
        || trimmed.chars().any(|c| c.is_control())
    {
        return Err((
            "ITERATION_INVALID".to_string(),
            "Each question must be non-empty, <=256 bytes, without control characters",
        ));
    }
    Ok(trimmed)
}

fn question_key(q: &str) -> String {
    q.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn validate_rationale(raw: Option<&str>, required: bool) -> Result<Option<String>, OpErr> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(t) => {
            if t.len() > MAX_TEXT_BYTES || t.chars().any(|c| c.is_control() && c != '\n') {
                return Err((
                    "ITERATION_INVALID".to_string(),
                    "Rationale must be <=512 bytes without control characters",
                ));
            }
            Ok(Some(t.to_string()))
        }
        None if required => Err((
            "ITERATION_INVALID".to_string(),
            "Non-empty rationale is required",
        )),
        None => Ok(None),
    }
}

fn snapshot_hash(snap: &IterationSnapshot) -> String {
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let payload = format!(
        "{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}",
        snap.facts_total,
        snap.corroborated,
        snap.disputed,
        snap.resolved_disputes,
        snap.unverified,
        snap.unconfirmed,
        snap.active_claims,
        snap.docs_fully_read,
        snap.docs_verified,
        snap.signals_resolved,
        snap.signals_expired,
        snap.blocker_count,
        snap.open_questions_count,
    );
    ctx.update(payload.as_bytes());
    ctx.finish().as_ref()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn compute_snapshot(
    ledger: &Ledger,
    open_questions_count: usize,
    now: u64,
) -> (IterationSnapshot, Vec<u64>, Vec<u64>, bool) {
    let (facts, _) = research::evaluate_facts(ledger, now);
    let decision =
        convergence::evaluate_from_facts_with_open_questions(ledger, &facts, open_questions_count);
    let all_signals = signals::project_signals(ledger);
    let mut carried_signal_seqs: Vec<u64> = Vec::new();
    let mut critical_signal_seqs: Vec<u64> = Vec::new();
    for s in &all_signals {
        if matches!(s.status, SignalStatus::Open | SignalStatus::Acknowledged) {
            carried_signal_seqs.push(s.seq);
            if s.severity == SignalSeverity::Critical {
                critical_signal_seqs.push(s.seq);
            }
        }
    }
    carried_signal_seqs.sort_unstable();
    critical_signal_seqs.sort_unstable();
    let critical_blocked =
        !critical_signal_seqs.is_empty() || facts.disputed > 0 || facts.evidence_registry_corrupt;

    let mut snap = IterationSnapshot {
        ledger_head_seq: ledger.head_seq(),
        facts_total: facts.facts,
        corroborated: facts.corroborated,
        disputed: facts.disputed,
        resolved_disputes: facts.resolved_disputes,
        unverified: facts.unverified,
        unconfirmed: facts.unconfirmed,
        active_claims: facts.active_claims,
        docs_fully_read: decision.gate_summary.documents.fully_read,
        docs_verified: decision.gate_summary.documents.verified,
        signals_resolved: decision.gate_summary.signals.resolved,
        signals_expired: decision.gate_summary.signals.expired,
        blocker_count: decision.blockers.len(),
        open_questions_count,
        converged: decision.converged,
        snapshot_hash: String::new(),
    };
    snap.snapshot_hash = snapshot_hash(&snap);
    (
        snap,
        carried_signal_seqs,
        critical_signal_seqs,
        critical_blocked,
    )
}

/// Strict code-derived progress check. Ignores noise notes (`OBSERVED`,
/// `FAIL`, `RESULT`, `CLAIM`, `ITERATION`, duplicate acknowledgements),
/// signal expiry, question churn, and claim release/expiry so agents cannot
/// stall stagnation detection without real evidence progress.
fn made_progress(pre: &IterationSnapshot, post: &IterationSnapshot) -> bool {
    post.corroborated > pre.corroborated
        || post.resolved_disputes > pre.resolved_disputes
        || post.facts_total > pre.facts_total
        || post.unverified < pre.unverified
        || post.unconfirmed < pre.unconfirmed
        || post.disputed < pre.disputed
        || post.docs_fully_read > pre.docs_fully_read
        || post.docs_verified > pre.docs_verified
        || post.signals_resolved > pre.signals_resolved
}

fn determine_stop_reason(
    converged: bool,
    iteration: u64,
    max_iterations: u64,
    budget_used: u64,
    budget_units: u64,
    no_progress_rounds: u64,
    max_no_progress: u64,
) -> Option<&'static str> {
    if converged {
        Some("CONVERGED")
    } else if iteration >= max_iterations {
        Some("MAX_ITERATIONS_EXHAUSTED")
    } else if budget_used >= budget_units {
        Some("BUDGET_EXHAUSTED")
    } else if no_progress_rounds >= max_no_progress {
        Some("STAGNATION")
    } else {
        None
    }
}

/// Deterministically replay append-only `ITERATION` records from the ledger.
pub fn project_state(ledger: &Ledger) -> IterationState {
    let mut state = IterationState {
        configured: false,
        run_state: RunState::Idle,
        stop_reason: None,
        iteration: 0,
        active_iteration_id: None,
        max_iterations: DEFAULT_MAX_ITERATIONS,
        budget_units: DEFAULT_BUDGET_UNITS,
        budget_used: 0,
        budget_reserved: 0,
        max_no_progress: DEFAULT_MAX_NO_PROGRESS,
        no_progress_rounds: 0,
        open_snapshot: None,
        prior_snapshot: None,
        unresolved_questions: Vec::new(),
        active_assignments: Vec::new(),
        history: Vec::new(),
    };

    let mut q_index: HashMap<String, usize> = HashMap::new();
    let mut hist_index: HashMap<String, usize> = HashMap::new();

    for note in ledger.notes() {
        if note.kind != NoteKind::Iteration {
            continue;
        }
        let Some(event) = note.iteration.as_ref() else {
            continue;
        };
        match event {
            IterationEvent::Open {
                iteration_id,
                iteration,
                max_iterations,
                budget_units,
                max_no_progress,
                budget_spend,
                added_questions,
                carried_signal_seqs,
                critical_signal_seqs,
                prior_snapshot,
            } => {
                state.configured = true;
                state.run_state = RunState::Open;
                state.iteration = *iteration;
                state.active_iteration_id = Some(iteration_id.clone());
                state.max_iterations = *max_iterations;
                state.budget_units = *budget_units;
                state.max_no_progress = *max_no_progress;
                state.budget_used = state.budget_used.saturating_add(*budget_spend);
                state.budget_reserved = 0;
                state.active_assignments.clear();
                state.open_snapshot = Some(prior_snapshot.clone());
                state.prior_snapshot = Some(prior_snapshot.clone());
                for q in added_questions {
                    let key = question_key(q);
                    if let std::collections::hash_map::Entry::Vacant(e) = q_index.entry(key) {
                        e.insert(state.unresolved_questions.len());
                        state.unresolved_questions.push(q.clone());
                    }
                }
                let idx = state.history.len();
                hist_index.insert(iteration_id.clone(), idx);
                state.history.push(IterationHistoryEntry {
                    iteration_id: iteration_id.clone(),
                    iteration: *iteration,
                    status: "OPEN".to_string(),
                    budget_spent: *budget_spend,
                    progress_made: None,
                    no_progress_rounds: state.no_progress_rounds,
                    stop_reason: None,
                    prior_snapshot_hash: prior_snapshot.snapshot_hash.clone(),
                    post_snapshot_hash: None,
                    carried_signal_count: carried_signal_seqs.len(),
                    critical_signal_count: critical_signal_seqs.len(),
                    rationale: None,
                });
            }
            IterationEvent::Assign {
                iteration_id,
                scope_key,
                question,
                budget_reserve,
                ..
            } => {
                if state.active_iteration_id.as_deref() == Some(iteration_id.as_str()) {
                    state.budget_reserved = state.budget_reserved.saturating_add(*budget_reserve);
                    state.active_assignments.push(ActiveAssignment {
                        seq: note.seq,
                        iteration_id: iteration_id.clone(),
                        agent: note.agent.clone(),
                        scope: scope_key.clone(),
                        question: question.clone(),
                        budget_reserve: *budget_reserve,
                    });
                }
            }
            IterationEvent::Complete {
                iteration_id,
                budget_spend,
                progress_made,
                no_progress_rounds,
                resolved_questions,
                stop_reason,
                post_snapshot,
                ..
            } => {
                state.budget_used = state.budget_used.saturating_add(*budget_spend);
                state.budget_reserved = 0;
                state.active_assignments.clear();
                state.active_iteration_id = None;
                state.open_snapshot = None;
                state.prior_snapshot = Some(post_snapshot.clone());
                state.no_progress_rounds = *no_progress_rounds;
                if !resolved_questions.is_empty() {
                    let removed: HashSet<String> =
                        resolved_questions.iter().map(|q| question_key(q)).collect();
                    state
                        .unresolved_questions
                        .retain(|q| !removed.contains(&question_key(q)));
                    q_index.clear();
                    for (i, q) in state.unresolved_questions.iter().enumerate() {
                        q_index.insert(question_key(q), i);
                    }
                }
                if let Some(reason) = stop_reason {
                    state.run_state = RunState::Stopped;
                    state.stop_reason = Some(reason.clone());
                } else {
                    state.run_state = RunState::BetweenIterations;
                }
                if let Some(&idx) = hist_index.get(iteration_id) {
                    let entry = &mut state.history[idx];
                    entry.status = if stop_reason.is_some() {
                        "STOPPED".to_string()
                    } else {
                        "COMPLETED".to_string()
                    };
                    entry.budget_spent = entry.budget_spent.saturating_add(*budget_spend);
                    entry.progress_made = Some(*progress_made);
                    entry.no_progress_rounds = *no_progress_rounds;
                    entry.stop_reason = stop_reason.clone();
                    entry.post_snapshot_hash = Some(post_snapshot.snapshot_hash.clone());
                    entry.rationale = note.text.clone();
                }
            }
            IterationEvent::Cancel {
                iteration_id,
                post_snapshot,
                ..
            } => {
                state.run_state = RunState::Cancelled;
                state.stop_reason = Some("CANCELLED".to_string());
                state.active_iteration_id = None;
                state.open_snapshot = None;
                state.prior_snapshot = Some(post_snapshot.clone());
                state.budget_reserved = 0;
                state.active_assignments.clear();
                if let Some(id) = iteration_id {
                    if let Some(&idx) = hist_index.get(id) {
                        let entry = &mut state.history[idx];
                        entry.status = "CANCELLED".to_string();
                        entry.stop_reason = Some("CANCELLED".to_string());
                        entry.post_snapshot_hash = Some(post_snapshot.snapshot_hash.clone());
                        entry.rationale = note.text.clone();
                    }
                }
            }
        }
    }

    state
}

fn check_stop_flag(stop: &AtomicBool) -> Result<(), OpErr> {
    if stop.load(Ordering::Relaxed) {
        return Err((
            "ITERATION_CANCELLED".to_string(),
            "Cooperative worker cancellation requested",
        ));
    }
    Ok(())
}

fn serialized_len(v: &Value) -> usize {
    serde_json::to_string(v).map_or(usize::MAX, |s| s.len())
}

#[allow(clippy::too_many_arguments)]
fn build_step_reply(
    state: &IterationState,
    iteration_id: &str,
    carried_signal_seqs: &[u64],
    critical_signal_seqs: &[u64],
    critical_blocked: bool,
    progress_made: Option<bool>,
    prior_snapshot: Option<&IterationSnapshot>,
    post_snapshot: Option<&IterationSnapshot>,
    converged: bool,
) -> Value {
    let mut obj = json!({
        "runState": state.run_state,
        "stopReason": state.stop_reason,
        "iteration": state.iteration,
        "iterationId": iteration_id,
        "activeIterationId": state.active_iteration_id,
        "maxIterations": state.max_iterations,
        "iterationsRemaining": state.max_iterations.saturating_sub(state.iteration),
        "budgetUnits": state.budget_units,
        "budgetUsed": state.budget_used,
        "budgetReserved": state.budget_reserved,
        "budgetRemaining": state.budget_units.saturating_sub(state.budget_used),
        "maxNoProgress": state.max_no_progress,
        "noProgressRounds": state.no_progress_rounds,
        "interrupted": state.run_state == RunState::Open,
        "criticalBlocked": critical_blocked,
        "converged": converged,
        "carriedForward": {
            "signalSeqs": carried_signal_seqs,
            "criticalSignalSeqs": critical_signal_seqs,
            "unresolvedQuestions": state.unresolved_questions,
        }
    });
    if let Some(p) = progress_made {
        obj["progressMade"] = json!(p);
    }
    if let Some(s) = prior_snapshot {
        obj["priorSnapshot"] = serde_json::to_value(s).unwrap_or(Value::Null);
    }
    if let Some(s) = post_snapshot {
        obj["postSnapshot"] = serde_json::to_value(s).unwrap_or(Value::Null);
    }
    obj
}

pub fn step(
    path: &Path,
    agent: &str,
    req: StepRequest<'_>,
    now: u64,
    stop: &AtomicBool,
) -> Result<Value, OpErr> {
    check_stop_flag(stop)?;
    match req.action.trim().to_ascii_lowercase().as_str() {
        "open" => open_iteration(path, agent, &req, now, stop),
        "complete" => complete_iteration(path, agent, &req, now, stop),
        _ => Err((
            "ITERATION_INVALID".to_string(),
            "action must be \"open\" or \"complete\"",
        )),
    }
}

fn open_iteration(
    path: &Path,
    agent: &str,
    req: &StepRequest<'_>,
    now: u64,
    stop: &AtomicBool,
) -> Result<Value, OpErr> {
    if !req.resolved_questions.is_empty() {
        return Err((
            "ITERATION_INVALID".to_string(),
            "resolvedQuestions is only valid when action is \"complete\"",
        ));
    }
    if req.iteration_id.is_some() {
        return Err((
            "ITERATION_INVALID".to_string(),
            "iterationId is assigned automatically on open",
        ));
    }
    let rationale = validate_rationale(req.rationale, false)?;
    let mut normalized_questions: Vec<String> = Vec::with_capacity(req.questions.len());
    for q in req.questions {
        normalized_questions.push(normalize_question(q)?);
    }

    ledger::with_locked_ledger(path, |l| {
        check_stop_flag(stop).map_err(|(c, _)| c)?;
        let state = project_state(l);
        if matches!(state.run_state, RunState::Stopped | RunState::Cancelled) {
            return Err("ITERATION_STOPPED".to_string());
        }
        if state.run_state == RunState::Open {
            return Err("ITERATION_INTERRUPTED".to_string());
        }
        if req.expected_iteration != state.iteration {
            return Err("ITERATION_CONFLICT".to_string());
        }

        let (max_iterations, budget_units, max_no_progress) = if state.configured {
            if req
                .max_iterations
                .is_some_and(|v| v != state.max_iterations)
                || req.budget_units.is_some_and(|v| v != state.budget_units)
                || req
                    .max_no_progress
                    .is_some_and(|v| v != state.max_no_progress)
            {
                return Err("ITERATION_INVALID".to_string());
            }
            (
                state.max_iterations,
                state.budget_units,
                state.max_no_progress,
            )
        } else {
            let max_i = req.max_iterations.unwrap_or(DEFAULT_MAX_ITERATIONS);
            let bud = req.budget_units.unwrap_or(DEFAULT_BUDGET_UNITS);
            let max_np = req.max_no_progress.unwrap_or(DEFAULT_MAX_NO_PROGRESS);
            if !(1..=MAX_MAX_ITERATIONS).contains(&max_i)
                || !(1..=MAX_BUDGET_UNITS).contains(&bud)
                || !(1..=MAX_MAX_NO_PROGRESS).contains(&max_np)
            {
                return Err("ITERATION_INVALID".to_string());
            }
            (max_i, bud, max_np)
        };

        // Entry-admission gates BEFORE incrementing iteration.
        if state.iteration >= max_iterations || state.no_progress_rounds >= max_no_progress {
            return Err("ITERATION_STOPPED".to_string());
        }
        if state.budget_used >= budget_units
            || state.budget_used.saturating_add(req.budget_spend) > budget_units
        {
            return Err("ITERATION_BUDGET_EXHAUSTED".to_string());
        }

        let mut existing_keys: HashSet<String> = state
            .unresolved_questions
            .iter()
            .map(|q| question_key(q))
            .collect();
        let mut added_questions: Vec<String> = Vec::new();
        for q in normalized_questions {
            let key = question_key(&q);
            if existing_keys.insert(key) {
                added_questions.push(q);
            }
        }
        let next_q_count = state.unresolved_questions.len() + added_questions.len();
        if next_q_count > MAX_ITERATION_QUESTIONS {
            return Err("ITERATION_INVALID".to_string());
        }

        let (prior_snapshot, carried_signal_seqs, critical_signal_seqs, critical_blocked) =
            compute_snapshot(l, next_q_count, now);
        let next_iter = state.iteration + 1;
        let iteration_id = format!("iter-{next_iter:04}");

        let event = IterationEvent::Open {
            iteration_id: iteration_id.clone(),
            iteration: next_iter,
            max_iterations,
            budget_units,
            max_no_progress,
            budget_spend: req.budget_spend,
            added_questions,
            carried_signal_seqs: carried_signal_seqs.clone(),
            critical_signal_seqs: critical_signal_seqs.clone(),
            prior_snapshot: prior_snapshot.clone(),
        };
        let note =
            l.push_iteration_event(agent, CONTROL_SCOPE, rationale.as_deref(), event, now)?;
        let mut projected = state;
        // Update projected view directly from the accepted event.
        if let Some(IterationEvent::Open {
            added_questions: added,
            ..
        }) = note.iteration.as_ref()
        {
            projected.configured = true;
            projected.run_state = RunState::Open;
            projected.iteration = next_iter;
            projected.active_iteration_id = Some(iteration_id.clone());
            projected.max_iterations = max_iterations;
            projected.budget_units = budget_units;
            projected.max_no_progress = max_no_progress;
            projected.budget_used = projected.budget_used.saturating_add(req.budget_spend);
            projected.budget_reserved = 0;
            projected.active_assignments.clear();
            projected.unresolved_questions.extend(added.iter().cloned());
        }

        let reply = build_step_reply(
            &projected,
            &iteration_id,
            &carried_signal_seqs,
            &critical_signal_seqs,
            critical_blocked,
            None,
            Some(&prior_snapshot),
            None,
            prior_snapshot.converged,
        );
        Ok((reply, Some(note)))
    })
    .map_err(|code| (code.clone(), err_message(&code)))
}

fn complete_iteration(
    path: &Path,
    agent: &str,
    req: &StepRequest<'_>,
    now: u64,
    stop: &AtomicBool,
) -> Result<Value, OpErr> {
    if !req.questions.is_empty() {
        return Err((
            "ITERATION_INVALID".to_string(),
            "questions can only be added when action is \"open\"",
        ));
    }
    if req.max_iterations.is_some() || req.budget_units.is_some() || req.max_no_progress.is_some() {
        return Err((
            "ITERATION_INVALID".to_string(),
            "Caps cannot be modified during complete",
        ));
    }
    let iter_id_req = req.iteration_id.ok_or_else(|| {
        (
            "ITERATION_INVALID".to_string(),
            "iterationId is required when action is \"complete\"",
        )
    })?;
    let rationale = validate_rationale(req.rationale, !req.resolved_questions.is_empty())?;
    let mut norm_resolved: Vec<String> = Vec::with_capacity(req.resolved_questions.len());
    for q in req.resolved_questions {
        norm_resolved.push(normalize_question(q)?);
    }

    ledger::with_locked_ledger(path, |l| {
        check_stop_flag(stop).map_err(|(c, _)| c)?;
        let state = project_state(l);
        if matches!(state.run_state, RunState::Stopped | RunState::Cancelled) {
            return Err("ITERATION_STOPPED".to_string());
        }
        if state.run_state != RunState::Open {
            return Err("ITERATION_NOT_FOUND".to_string());
        }
        let Some(active_id) = state.active_iteration_id.as_deref() else {
            return Err("ITERATION_NOT_FOUND".to_string());
        };
        if req.expected_iteration != state.iteration || iter_id_req != active_id {
            return Err("ITERATION_CONFLICT".to_string());
        }

        let open_keys: HashSet<String> = state
            .unresolved_questions
            .iter()
            .map(|q| question_key(q))
            .collect();
        let mut resolved_dedup: Vec<String> = Vec::new();
        let mut resolved_keys: HashSet<String> = HashSet::new();
        for q in norm_resolved {
            let key = question_key(&q);
            if !open_keys.contains(&key) {
                return Err("ITERATION_INVALID".to_string());
            }
            if resolved_keys.insert(key) {
                resolved_dedup.push(q);
            }
        }
        let remaining_questions: Vec<String> = state
            .unresolved_questions
            .iter()
            .filter(|q| !resolved_keys.contains(&question_key(q)))
            .cloned()
            .collect();

        let (post_snapshot, carried_signal_seqs, critical_signal_seqs, critical_blocked) =
            compute_snapshot(l, remaining_questions.len(), now);
        let progress = state
            .open_snapshot
            .as_ref()
            .is_some_and(|pre| made_progress(pre, &post_snapshot));
        let next_no_progress = if progress {
            0
        } else {
            state.no_progress_rounds.saturating_add(1)
        };
        let next_budget_used = state.budget_used.saturating_add(req.budget_spend);
        let stop_reason = determine_stop_reason(
            post_snapshot.converged,
            state.iteration,
            state.max_iterations,
            next_budget_used,
            state.budget_units,
            next_no_progress,
            state.max_no_progress,
        );

        let iteration_id = active_id.to_string();
        let event = IterationEvent::Complete {
            iteration_id: iteration_id.clone(),
            iteration: state.iteration,
            budget_spend: req.budget_spend,
            progress_made: progress,
            no_progress_rounds: next_no_progress,
            resolved_questions: resolved_dedup,
            stop_reason: stop_reason.map(str::to_string),
            post_snapshot: post_snapshot.clone(),
        };
        let note =
            l.push_iteration_event(agent, CONTROL_SCOPE, rationale.as_deref(), event, now)?;

        let mut projected = state;
        projected.budget_used = next_budget_used;
        projected.budget_reserved = 0;
        projected.active_assignments.clear();
        projected.active_iteration_id = None;
        projected.no_progress_rounds = next_no_progress;
        projected.unresolved_questions = remaining_questions;
        projected.stop_reason = stop_reason.map(str::to_string);
        projected.run_state = if stop_reason.is_some() {
            RunState::Stopped
        } else {
            RunState::BetweenIterations
        };

        let reply = build_step_reply(
            &projected,
            &iteration_id,
            &carried_signal_seqs,
            &critical_signal_seqs,
            critical_blocked,
            Some(progress),
            projected.open_snapshot.as_ref(),
            Some(&post_snapshot),
            post_snapshot.converged,
        );
        Ok((reply, Some(note)))
    })
    .map_err(|code| (code.clone(), err_message(&code)))
}

pub fn assign(
    path: &Path,
    agent: &str,
    scope_url: &str,
    question: Option<&str>,
    budget_reserve: u64,
    now: u64,
    stop: &AtomicBool,
) -> Result<Value, OpErr> {
    check_stop_flag(stop)?;
    let scope_key = ledger::scope_key(scope_url, question)
        .map_err(|code| (code, "scope must be an http(s) URL"))?;
    let norm_q = match question {
        Some(q) if !q.trim().is_empty() => Some(normalize_question(q)?),
        _ => None,
    };

    ledger::with_locked_ledger(path, |l| {
        check_stop_flag(stop).map_err(|(c, _)| c)?;
        let state = project_state(l);
        if matches!(state.run_state, RunState::Stopped | RunState::Cancelled) {
            return Err("ITERATION_STOPPED".to_string());
        }
        if state.run_state != RunState::Open {
            return Err("ITERATION_NOT_FOUND".to_string());
        }
        let Some(active_id) = state.active_iteration_id.as_deref() else {
            return Err("ITERATION_NOT_FOUND".to_string());
        };
        // Duplicate assignment prevention within the active iteration.
        if state
            .active_assignments
            .iter()
            .any(|a| a.scope == scope_key)
        {
            return Err("ITERATION_DUPLICATE_ASSIGNMENT".to_string());
        }
        // Reuse existing ledger lease holder check to avoid duplicating claimed work.
        if let Some((holder, _)) = l.holder(&scope_key, now) {
            if !holder.eq_ignore_ascii_case(agent) {
                return Err("ITERATION_DUPLICATE_ASSIGNMENT".to_string());
            }
        }
        let projected_used = state
            .budget_used
            .saturating_add(state.budget_reserved)
            .saturating_add(budget_reserve);
        if projected_used > state.budget_units {
            return Err("ITERATION_BUDGET_EXHAUSTED".to_string());
        }

        let iteration_id = active_id.to_string();
        let event = IterationEvent::Assign {
            iteration_id: iteration_id.clone(),
            iteration: state.iteration,
            scope_key: scope_key.clone(),
            question: norm_q.clone(),
            budget_reserve,
        };
        let note = l.push_iteration_event(agent, &scope_key, None, event, now)?;
        Ok((
            json!({
                "assigned": true,
                "seq": note.seq,
                "iterationId": iteration_id,
                "iteration": state.iteration,
                "agent": agent,
                "scope": scope_key,
                "question": norm_q,
                "budgetReserve": budget_reserve,
                "budgetReserved": state.budget_reserved.saturating_add(budget_reserve),
                "budgetRemaining": state.budget_units.saturating_sub(state.budget_used)
            }),
            Some(note),
        ))
    })
    .map_err(|code| (code.clone(), err_message(&code)))
}

pub fn cancel(
    path: &Path,
    agent: &str,
    expected_iteration: Option<u64>,
    reason: &str,
    now: u64,
) -> Result<Value, OpErr> {
    let trimmed = validate_rationale(Some(reason), true)?
        .ok_or_else(|| ("ITERATION_INVALID".to_string(), "reason is required"))?;

    ledger::with_locked_ledger(path, |l| {
        let state = project_state(l);
        if matches!(state.run_state, RunState::Stopped | RunState::Cancelled) {
            return Err("ITERATION_STOPPED".to_string());
        }
        if let Some(exp) = expected_iteration {
            if exp != state.iteration {
                return Err("ITERATION_CONFLICT".to_string());
            }
        }
        let (post_snapshot, carried_signal_seqs, critical_signal_seqs, critical_blocked) =
            compute_snapshot(l, state.unresolved_questions.len(), now);
        let active_id = state.active_iteration_id.clone();
        let event = IterationEvent::Cancel {
            iteration_id: active_id.clone(),
            iteration: state.iteration,
            post_snapshot: post_snapshot.clone(),
        };
        let note = l.push_iteration_event(agent, CONTROL_SCOPE, Some(&trimmed), event, now)?;
        Ok((
            json!({
                "runState": RunState::Cancelled,
                "stopReason": "CANCELLED",
                "iteration": state.iteration,
                "cancelledIterationId": active_id,
                "interrupted": false,
                "seq": note.seq,
                "reason": trimmed,
                "budgetUnits": state.budget_units,
                "budgetUsed": state.budget_used,
                "budgetReserved": 0,
                "budgetRemaining": state.budget_units.saturating_sub(state.budget_used),
                "criticalBlocked": critical_blocked,
                "carriedForward": {
                    "signalSeqs": carried_signal_seqs,
                    "criticalSignalSeqs": critical_signal_seqs,
                    "unresolvedQuestions": state.unresolved_questions,
                },
                "postSnapshot": post_snapshot
            }),
            Some(note),
        ))
    })
    .map_err(|code| (code.clone(), err_message(&code)))
}

pub fn status(path: &Path, limit: usize, budget_bytes: usize, now: u64) -> Result<Value, OpErr> {
    let l = ledger::load_ledger(path)
        .map_err(|code| (code, "Ledger unreadable; refusing to reset it"))?;
    let state = project_state(&l);
    let (snap, carried_signal_seqs, critical_signal_seqs, critical_blocked) =
        compute_snapshot(&l, state.unresolved_questions.len(), now);

    let total_history = state.history.len();
    let mut history: Vec<IterationHistoryEntry> =
        state.history.into_iter().rev().take(limit).collect();
    history.reverse();
    let mut history_omitted = total_history.saturating_sub(history.len());
    let mut assignments = state.active_assignments;
    let mut questions = state.unresolved_questions;
    let mut sig_seqs = carried_signal_seqs;
    let mut crit_seqs = critical_signal_seqs;
    let interrupted = state.run_state == RunState::Open;
    let recovery_action = if interrupted {
        "COMPLETE_OR_CANCEL"
    } else {
        "NONE"
    };

    let build = |hist: &[IterationHistoryEntry],
                 hist_omitted: usize,
                 assigns: &[ActiveAssignment],
                 qs: &[String],
                 sigs: &[u64],
                 crits: &[u64]|
     -> Value {
        json!({
            "configured": state.configured,
            "runState": state.run_state,
            "stopReason": state.stop_reason,
            "iteration": state.iteration,
            "activeIterationId": state.active_iteration_id,
            "maxIterations": state.max_iterations,
            "iterationsRemaining": state.max_iterations.saturating_sub(state.iteration),
            "budgetUnits": state.budget_units,
            "budgetUsed": state.budget_used,
            "budgetReserved": state.budget_reserved,
            "budgetRemaining": state.budget_units.saturating_sub(state.budget_used),
            "maxNoProgress": state.max_no_progress,
            "noProgressRounds": state.no_progress_rounds,
            "interrupted": interrupted,
            "recoveryAction": recovery_action,
            "criticalBlocked": critical_blocked,
            "converged": snap.converged,
            "blockerCount": snap.blocker_count,
            "priorSnapshot": state.prior_snapshot,
            "carriedForward": {
                "signalSeqs": sigs,
                "criticalSignalSeqs": crits,
                "unresolvedQuestions": qs,
            },
            "activeAssignments": assigns,
            "history": hist,
            "historyOmitted": hist_omitted,
            "truncated": hist_omitted > 0
        })
    };

    while !history.is_empty()
        && serialized_len(&build(
            &history,
            history_omitted,
            &assignments,
            &questions,
            &sig_seqs,
            &crit_seqs,
        )) > budget_bytes
    {
        history.remove(0);
        history_omitted += 1;
    }
    while !assignments.is_empty()
        && serialized_len(&build(
            &history,
            history_omitted,
            &assignments,
            &questions,
            &sig_seqs,
            &crit_seqs,
        )) > budget_bytes
    {
        assignments.pop();
    }
    while !questions.is_empty()
        && serialized_len(&build(
            &history,
            history_omitted,
            &assignments,
            &questions,
            &sig_seqs,
            &crit_seqs,
        )) > budget_bytes
    {
        questions.pop();
    }
    while !sig_seqs.is_empty()
        && serialized_len(&build(
            &history,
            history_omitted,
            &assignments,
            &questions,
            &sig_seqs,
            &crit_seqs,
        )) > budget_bytes
    {
        sig_seqs.pop();
    }
    while !crit_seqs.is_empty()
        && serialized_len(&build(
            &history,
            history_omitted,
            &assignments,
            &questions,
            &sig_seqs,
            &crit_seqs,
        )) > budget_bytes
    {
        crit_seqs.pop();
    }

    Ok(build(
        &history,
        history_omitted,
        &assignments,
        &questions,
        &sig_seqs,
        &crit_seqs,
    ))
}

fn err_message(code: &str) -> &'static str {
    match code {
        "ITERATION_INVALID" => "Invalid iteration argument or cap modification attempt",
        "ITERATION_NOT_FOUND" => "No active open iteration exists",
        "ITERATION_INTERRUPTED" => "An iteration is already open; complete or cancel it first",
        "ITERATION_STOPPED" => "Iterative research run has already stopped or been cancelled",
        "ITERATION_CONFLICT" => "Iteration CAS conflict (expectedIteration or iterationId mismatch)",
        "ITERATION_DUPLICATE_ASSIGNMENT" => {
            "Canonical scope/question is already assigned in this iteration or claimed by another agent"
        }
        "ITERATION_BUDGET_EXHAUSTED" => "Insufficient remaining research budget",
        "ITERATION_CANCELLED" => "Cooperative worker cancellation requested",
        "LEDGER_INVALID" => "Invalid agent id or scope URL",
        _ => "Ledger unreadable; refusing to reset it",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed_extract(ledger_path: &Path, url: &str, body: &str) -> String {
        let reg = ledger::registry_path_for(ledger_path);
        ledger::record_extract(&reg, url, body, false, 1).unwrap()
    }

    #[test]
    fn cooperative_stop_flag_aborts_without_mutation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.jsonl");
        let stop = AtomicBool::new(true);
        let err = step(
            &path,
            "alpha",
            StepRequest {
                action: "open",
                expected_iteration: 0,
                iteration_id: None,
                max_iterations: Some(3),
                budget_units: Some(100),
                max_no_progress: Some(2),
                budget_spend: 0,
                questions: &[],
                resolved_questions: &[],
                rationale: None,
            },
            10,
            &stop,
        )
        .unwrap_err();
        assert_eq!(err.0, "ITERATION_CANCELLED");
        assert!(
            !path.exists(),
            "must not create or append ledger when stopped"
        );

        // Open normally, then verify stop flag blocks assign and complete.
        stop.store(false, Ordering::Relaxed);
        step(
            &path,
            "alpha",
            StepRequest {
                action: "open",
                expected_iteration: 0,
                iteration_id: None,
                max_iterations: Some(3),
                budget_units: Some(100),
                max_no_progress: Some(2),
                budget_spend: 0,
                questions: &[],
                resolved_questions: &[],
                rationale: None,
            },
            11,
            &stop,
        )
        .unwrap();
        stop.store(true, Ordering::Relaxed);
        let err_assign =
            assign(&path, "alpha", "https://a.example/x", None, 10, 12, &stop).unwrap_err();
        assert_eq!(err_assign.0, "ITERATION_CANCELLED");
        let err_done = step(
            &path,
            "alpha",
            StepRequest {
                action: "complete",
                expected_iteration: 1,
                iteration_id: Some("iter-0001"),
                max_iterations: None,
                budget_units: None,
                max_no_progress: None,
                budget_spend: 5,
                questions: &[],
                resolved_questions: &[],
                rationale: None,
            },
            13,
            &stop,
        )
        .unwrap_err();
        assert_eq!(err_done.0, "ITERATION_CANCELLED");
        let st = status(&path, 10, 8192, 14).unwrap();
        assert_eq!(st["interrupted"], true);
        assert_eq!(st["budgetUsed"], 0);
    }

    #[test]
    fn cap_inflation_rejected_and_progress_resets_stagnation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.jsonl");
        let h1 = seed_extract(&path, "https://a.example/p", "evidence body");
        let stop = AtomicBool::new(false);

        step(
            &path,
            "alpha",
            StepRequest {
                action: "open",
                expected_iteration: 0,
                iteration_id: None,
                max_iterations: Some(4),
                budget_units: Some(100),
                max_no_progress: Some(2),
                budget_spend: 0,
                questions: &[],
                resolved_questions: &[],
                rationale: None,
            },
            10,
            &stop,
        )
        .unwrap();
        // Round 1: no progress.
        let r1 = step(
            &path,
            "alpha",
            StepRequest {
                action: "complete",
                expected_iteration: 1,
                iteration_id: Some("iter-0001"),
                max_iterations: None,
                budget_units: None,
                max_no_progress: None,
                budget_spend: 5,
                questions: &[],
                resolved_questions: &[],
                rationale: None,
            },
            11,
            &stop,
        )
        .unwrap();
        assert_eq!(r1["noProgressRounds"], 1);

        // Attempt to inflate budget cap is rejected.
        let inflate = step(
            &path,
            "alpha",
            StepRequest {
                action: "open",
                expected_iteration: 1,
                iteration_id: None,
                max_iterations: None,
                budget_units: Some(500),
                max_no_progress: None,
                budget_spend: 0,
                questions: &[],
                resolved_questions: &[],
                rationale: None,
            },
            12,
            &stop,
        )
        .unwrap_err();
        assert_eq!(inflate.0, "ITERATION_INVALID");

        // Round 2: real evidence progress resets stagnation counter to 0.
        step(
            &path,
            "alpha",
            StepRequest {
                action: "open",
                expected_iteration: 1,
                iteration_id: None,
                max_iterations: None,
                budget_units: None,
                max_no_progress: None,
                budget_spend: 0,
                questions: &[],
                resolved_questions: &[],
                rationale: None,
            },
            13,
            &stop,
        )
        .unwrap();
        ledger::with_locked_ledger(&path, |l| {
            let n = l.note(
                NoteKind::Fact,
                "alpha",
                "https://a.example/p",
                Some("Verified fact"),
                Some("https://a.example/p"),
                Some(&h1),
                14,
            )?;
            Ok(((), Some(n)))
        })
        .unwrap();
        let r2 = step(
            &path,
            "alpha",
            StepRequest {
                action: "complete",
                expected_iteration: 2,
                iteration_id: Some("iter-0002"),
                max_iterations: None,
                budget_units: None,
                max_no_progress: None,
                budget_spend: 10,
                questions: &[],
                resolved_questions: &[],
                rationale: None,
            },
            15,
            &stop,
        )
        .unwrap();
        assert_eq!(r2["progressMade"], true);
        assert_eq!(r2["noProgressRounds"], 0);
        assert_eq!(r2["stopReason"], Value::Null);
    }

    #[test]
    fn over_cap_spend_on_complete_triggers_budget_exhausted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.jsonl");
        let stop = AtomicBool::new(false);
        step(
            &path,
            "alpha",
            StepRequest {
                action: "open",
                expected_iteration: 0,
                iteration_id: None,
                max_iterations: Some(5),
                budget_units: Some(20),
                max_no_progress: Some(5),
                budget_spend: 0,
                questions: &[],
                resolved_questions: &[],
                rationale: None,
            },
            10,
            &stop,
        )
        .unwrap();
        let done = step(
            &path,
            "alpha",
            StepRequest {
                action: "complete",
                expected_iteration: 1,
                iteration_id: Some("iter-0001"),
                max_iterations: None,
                budget_units: None,
                max_no_progress: None,
                budget_spend: 35,
                questions: &[],
                resolved_questions: &[],
                rationale: None,
            },
            11,
            &stop,
        )
        .unwrap();
        assert_eq!(done["budgetUsed"], 35);
        assert_eq!(done["budgetRemaining"], 0);
        assert_eq!(done["stopReason"], "BUDGET_EXHAUSTED");
        assert_eq!(done["runState"], "STOPPED");
    }

    fn seed_converged_ledger(path: &Path) {
        let h1 = seed_extract(path, "https://a.example/conv1", "conv body one");
        let h2 = seed_extract(path, "https://b.example/conv2", "conv body two");
        let fact_seq = ledger::with_locked_ledger(path, |l| {
            let fact = l.note(
                NoteKind::Fact,
                "alpha",
                "https://a.example/conv1",
                Some("Metric is 42"),
                Some("https://a.example/conv1"),
                Some(&h1),
                1,
            )?;
            Ok((fact.seq, Some(fact)))
        })
        .unwrap();
        ledger::with_locked_ledger(path, |l| {
            let corr = l.corroborate(
                "beta",
                fact_seq,
                Some("https://b.example/conv2"),
                Some(&h2),
                None,
                2,
            )?;
            Ok(((), Some(corr)))
        })
        .unwrap();
    }

    #[test]
    fn pending_questions_block_converged_stop_and_status() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.jsonl");
        seed_converged_ledger(&path);
        let stop = AtomicBool::new(false);
        let q = vec!["Verify tax rate".to_string()];

        let open1 = step(
            &path,
            "alpha",
            StepRequest {
                action: "open",
                expected_iteration: 0,
                iteration_id: None,
                max_iterations: Some(4),
                budget_units: Some(100),
                max_no_progress: Some(3),
                budget_spend: 0,
                questions: &q,
                resolved_questions: &[],
                rationale: None,
            },
            10,
            &stop,
        )
        .unwrap();
        assert_eq!(open1["converged"], false);
        assert_eq!(open1["priorSnapshot"]["blockerCount"], 1);

        let loaded_open = ledger::load_ledger(&path).unwrap();
        let conv_open = convergence::evaluate(&loaded_open, 11);
        assert!(!conv_open.converged);
        assert!(conv_open
            .blockers
            .iter()
            .any(|b| b.code == "UNRESOLVED_ITERATION_QUESTIONS"));
        let dig_open = research::digest(&loaded_open, 11, 8192);
        assert!(!dig_open.ready);

        let st_open = status(&path, 10, 8192, 11).unwrap();
        assert_eq!(st_open["converged"], false);
        assert_eq!(st_open["blockerCount"], 1);
        assert_eq!(
            st_open["carriedForward"]["unresolvedQuestions"],
            json!(["Verify tax rate"])
        );

        let done1 = step(
            &path,
            "alpha",
            StepRequest {
                action: "complete",
                expected_iteration: 1,
                iteration_id: Some("iter-0001"),
                max_iterations: None,
                budget_units: None,
                max_no_progress: None,
                budget_spend: 5,
                questions: &[],
                resolved_questions: &[],
                rationale: None,
            },
            12,
            &stop,
        )
        .unwrap();
        assert_eq!(done1["converged"], false);
        assert_eq!(done1["postSnapshot"]["blockerCount"], 1);
        assert_eq!(done1["stopReason"], Value::Null);
        assert_eq!(done1["runState"], "BETWEEN_ITERATIONS");
        assert_eq!(
            done1["carriedForward"]["unresolvedQuestions"],
            json!(["Verify tax rate"])
        );

        let st_between = status(&path, 10, 8192, 13).unwrap();
        assert_eq!(st_between["converged"], false);
        assert_eq!(st_between["blockerCount"], 1);
        assert_eq!(st_between["stopReason"], Value::Null);

        // Resolving the final pending question permits CONVERGED stop.
        step(
            &path,
            "alpha",
            StepRequest {
                action: "open",
                expected_iteration: 1,
                iteration_id: None,
                max_iterations: None,
                budget_units: None,
                max_no_progress: None,
                budget_spend: 0,
                questions: &[],
                resolved_questions: &[],
                rationale: None,
            },
            14,
            &stop,
        )
        .unwrap();
        let done2 = step(
            &path,
            "alpha",
            StepRequest {
                action: "complete",
                expected_iteration: 2,
                iteration_id: Some("iter-0002"),
                max_iterations: None,
                budget_units: None,
                max_no_progress: None,
                budget_spend: 5,
                questions: &[],
                resolved_questions: &q,
                rationale: Some("Answered by corroborated fact"),
            },
            15,
            &stop,
        )
        .unwrap();
        assert_eq!(done2["converged"], true);
        assert_eq!(done2["postSnapshot"]["blockerCount"], 0);
        assert_eq!(done2["stopReason"], "CONVERGED");
        assert_eq!(done2["runState"], "STOPPED");
        assert_eq!(done2["carriedForward"]["unresolvedQuestions"], json!([]));

        let loaded_done = ledger::load_ledger(&path).unwrap();
        assert!(convergence::evaluate(&loaded_done, 16).converged);
        assert!(research::digest(&loaded_done, 16, 8192).ready);
    }

    #[test]
    fn question_churn_does_not_defeat_stagnation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.jsonl");
        let stop = AtomicBool::new(false);

        // Round 1: add and resolve a question in the same iteration with no evidence.
        let q1 = vec!["Stall question 1".to_string()];
        step(
            &path,
            "alpha",
            StepRequest {
                action: "open",
                expected_iteration: 0,
                iteration_id: None,
                max_iterations: Some(6),
                budget_units: Some(100),
                max_no_progress: Some(2),
                budget_spend: 0,
                questions: &q1,
                resolved_questions: &[],
                rationale: None,
            },
            10,
            &stop,
        )
        .unwrap();
        let done1 = step(
            &path,
            "alpha",
            StepRequest {
                action: "complete",
                expected_iteration: 1,
                iteration_id: Some("iter-0001"),
                max_iterations: None,
                budget_units: None,
                max_no_progress: None,
                budget_spend: 5,
                questions: &[],
                resolved_questions: &q1,
                rationale: Some("dismissed"),
            },
            11,
            &stop,
        )
        .unwrap();
        assert_eq!(done1["progressMade"], false);
        assert_eq!(done1["noProgressRounds"], 1);
        assert_eq!(done1["stopReason"], Value::Null);

        // Round 2: add two questions, resolve one without evidence -> still stagnates.
        let q2 = vec![
            "Stall question 2".to_string(),
            "Stall question 3".to_string(),
        ];
        step(
            &path,
            "alpha",
            StepRequest {
                action: "open",
                expected_iteration: 1,
                iteration_id: None,
                max_iterations: None,
                budget_units: None,
                max_no_progress: None,
                budget_spend: 0,
                questions: &q2,
                resolved_questions: &[],
                rationale: None,
            },
            12,
            &stop,
        )
        .unwrap();
        let done2 = step(
            &path,
            "alpha",
            StepRequest {
                action: "complete",
                expected_iteration: 2,
                iteration_id: Some("iter-0002"),
                max_iterations: None,
                budget_units: None,
                max_no_progress: None,
                budget_spend: 5,
                questions: &[],
                resolved_questions: &[q2[0].clone()],
                rationale: Some("dismissed without evidence"),
            },
            13,
            &stop,
        )
        .unwrap();
        assert_eq!(done2["progressMade"], false);
        assert_eq!(done2["noProgressRounds"], 2);
        assert_eq!(done2["stopReason"], "STAGNATION");
        assert_eq!(done2["runState"], "STOPPED");
    }

    #[test]
    fn pending_questions_hit_exhaustion_cap_instead_of_converged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.jsonl");
        seed_converged_ledger(&path);
        let stop = AtomicBool::new(false);
        let q = vec!["Unanswered follow-up".to_string()];

        step(
            &path,
            "alpha",
            StepRequest {
                action: "open",
                expected_iteration: 0,
                iteration_id: None,
                max_iterations: Some(1),
                budget_units: Some(100),
                max_no_progress: Some(5),
                budget_spend: 0,
                questions: &q,
                resolved_questions: &[],
                rationale: None,
            },
            10,
            &stop,
        )
        .unwrap();
        let done = step(
            &path,
            "alpha",
            StepRequest {
                action: "complete",
                expected_iteration: 1,
                iteration_id: Some("iter-0001"),
                max_iterations: None,
                budget_units: None,
                max_no_progress: None,
                budget_spend: 5,
                questions: &[],
                resolved_questions: &[],
                rationale: None,
            },
            11,
            &stop,
        )
        .unwrap();
        assert_eq!(done["converged"], false);
        assert_eq!(done["stopReason"], "MAX_ITERATIONS_EXHAUSTED");
        assert_eq!(done["runState"], "STOPPED");
        assert_eq!(
            done["carriedForward"]["unresolvedQuestions"],
            json!(["Unanswered follow-up"])
        );
    }

    #[test]
    fn expiry_only_does_not_count_as_progress() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.jsonl");
        let stop = AtomicBool::new(false);

        let s1 = signals::create(
            &path,
            "alpha",
            "FOLLOW_UP",
            "LOW",
            "https://exp.example/u1",
            None,
            "follow-up one",
            &[],
            &[],
            None,
            None,
            5,
        )
        .unwrap();
        let s1_seq = s1["signal"]["seq"].as_u64().unwrap();
        let s2 = signals::create(
            &path,
            "alpha",
            "FOLLOW_UP",
            "LOW",
            "https://exp.example/u2",
            None,
            "follow-up two",
            &[],
            &[],
            None,
            None,
            6,
        )
        .unwrap();
        let s2_seq = s2["signal"]["seq"].as_u64().unwrap();

        step(
            &path,
            "alpha",
            StepRequest {
                action: "open",
                expected_iteration: 0,
                iteration_id: None,
                max_iterations: Some(6),
                budget_units: Some(100),
                max_no_progress: Some(2),
                budget_spend: 0,
                questions: &[],
                resolved_questions: &[],
                rationale: None,
            },
            10,
            &stop,
        )
        .unwrap();
        signals::update(
            &path,
            "alpha",
            s1_seq,
            "EXPIRED",
            Some("expired one"),
            &[],
            &[],
            None,
            None,
            11,
        )
        .unwrap();
        let done1 = step(
            &path,
            "alpha",
            StepRequest {
                action: "complete",
                expected_iteration: 1,
                iteration_id: Some("iter-0001"),
                max_iterations: None,
                budget_units: None,
                max_no_progress: None,
                budget_spend: 5,
                questions: &[],
                resolved_questions: &[],
                rationale: None,
            },
            12,
            &stop,
        )
        .unwrap();
        assert_eq!(done1["progressMade"], false);
        assert_eq!(done1["noProgressRounds"], 1);
        assert_eq!(done1["stopReason"], Value::Null);

        step(
            &path,
            "alpha",
            StepRequest {
                action: "open",
                expected_iteration: 1,
                iteration_id: None,
                max_iterations: None,
                budget_units: None,
                max_no_progress: None,
                budget_spend: 0,
                questions: &[],
                resolved_questions: &[],
                rationale: None,
            },
            13,
            &stop,
        )
        .unwrap();
        signals::update(
            &path,
            "alpha",
            s2_seq,
            "EXPIRED",
            Some("expired two"),
            &[],
            &[],
            None,
            None,
            14,
        )
        .unwrap();
        let done2 = step(
            &path,
            "alpha",
            StepRequest {
                action: "complete",
                expected_iteration: 2,
                iteration_id: Some("iter-0002"),
                max_iterations: None,
                budget_units: None,
                max_no_progress: None,
                budget_spend: 5,
                questions: &[],
                resolved_questions: &[],
                rationale: None,
            },
            15,
            &stop,
        )
        .unwrap();
        assert_eq!(done2["progressMade"], false);
        assert_eq!(done2["noProgressRounds"], 2);
        assert_eq!(done2["stopReason"], "STAGNATION");
        assert_eq!(done2["runState"], "STOPPED");
    }
}
