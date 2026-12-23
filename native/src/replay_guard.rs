//! REPLAY-GUARD-01 (Mission Dream agent09): preflight classifier +
//! non-idempotent duplicate guard for generic replay.
//!
//! Problem in current source (read-only inspection, extracted tree):
//! `main.rs::execute_replay` and `engine.rs::op_replay` are two parallel
//! generic-replay loops. Both interleave validation with execution: a
//! malformed/unknown/nested step at position N is discovered only after
//! steps 1..N-1 (possibly click/pay/spend) have already taken effect.
//! Neither requires an idempotency key, neither can dry-run, and the same
//! replay can be submitted twice, duplicating non-idempotent effects.
//! (`stopOnFailure` already defaults to true and partial failure already
//! yields top-level `ok:false` via REPLAY-HONEST-01 in the inspected tree;
//! this module keeps that contract and closes the preflight/duplicate gap.)
//!
//! Contract enforced here, before any step is dispatched:
//! 1. Every op is classified by effect (see [`classify_op`]). Unknown ops
//!    and session-control ops (`exit`/`reset`/nested `replay`) are refused.
//! 2. Every effect step (idempotent write, non-idempotent, opaque `api`)
//!    must carry an `idempotencyKey`, or inherit a derived key
//!    `"<replayKey>#<step>"` from a replay-level `idempotencyKey`.
//! 3. Duplicate keys inside one replay, key reuse with a different step
//!    fingerprint, and keys already claimed in the registry are refused
//!    with zero steps executed.
//! 4. `stopOnFailure` defaults to true; a non-bool value is malformed,
//!    never silently defaulted. `stopOnFailure:false` is refused when the
//!    replay contains any effect step (effects must never run after a
//!    failed prerequisite; continue-on-failure is read-only-only).
//! 5. `dryRun:true` validates everything and executes zero steps; it does
//!    not claim keys. Already-claimed keys are reported, not fatal, in
//!    dry-run so a caller can see what a real run would refuse.
//! 6. Execution claims each effect key in the registry *before* dispatch
//!    (claim = point of no return). An ambiguous failure of an effect step
//!    is outcome UNKNOWN: execution stops regardless of `stopOnFailure`,
//!    top-level `ok:false`, `retrySafe:false`, and the key stays claimed
//!    forever until an explicit reconcile outside replay. No blind retry.
//!
//! Integrated by Agent42 (Mission Dream) verbatim from agent09
//! `src/lib.rs` + its 33 tests as the in-module test suite below;
//! wiring lives in main.rs `execute_replay_guarded` and engine.rs
//! `op_replay`, sharing the Engine-owned registry.
//!
//! Integration: materialize ALL steps first (param substitution), then
//! [`preflight`], then [`execute_plan`] with `engine.execute` as dispatch.
//! The registry must be durable across restarts for the duplicate guard to
//! mean anything (reuse the outbox/journal store); [`MemoryRegistry`] is
//! the reference semantics + test double, not production storage.

use serde_json::{json, Map, Value};
use std::collections::HashMap;

pub const MAX_REPLAY_STEPS: usize = 512;
pub const MIN_KEY_LEN: usize = 8;
pub const MAX_KEY_LEN: usize = 128;

/// Effect class of a single replay step op.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectClass {
    /// No state change: safe to repeat, no key required.
    ReadOnly,
    /// Sets state to a value; repeating the same step converges to the
    /// same end state (navigate, fill, pay_reconcile). Key required so a
    /// whole-replay resubmission is still detectable.
    IdempotentWrite,
    /// Repeating may apply the effect again (click submit, press Enter,
    /// spend, pay). Key required; duplicate refused; ambiguous failure
    /// is UNKNOWN, never retry-safe.
    NonIdempotent,
    /// Opaque effect (`api` contract): treated as non-idempotent.
    UnknownEffect,
    /// Session control: never allowed inside generic replay.
    ForbiddenInReplay,
    /// Not a supported op at all.
    UnknownOp,
}

impl EffectClass {
    pub fn as_str(&self) -> &'static str {
        match self {
            EffectClass::ReadOnly => "read_only",
            EffectClass::IdempotentWrite => "idempotent_write",
            EffectClass::NonIdempotent => "non_idempotent",
            EffectClass::UnknownEffect => "unknown_effect",
            EffectClass::ForbiddenInReplay => "forbidden_in_replay",
            EffectClass::UnknownOp => "unknown_op",
        }
    }
    /// True when the step can change the world and therefore needs a key.
    pub fn is_effect(&self) -> bool {
        matches!(
            self,
            EffectClass::IdempotentWrite | EffectClass::NonIdempotent | EffectClass::UnknownEffect
        )
    }
    /// True when a repeat could double-apply (strictest handling).
    pub fn is_non_idempotent(&self) -> bool {
        matches!(
            self,
            EffectClass::NonIdempotent | EffectClass::UnknownEffect
        )
    }
}

/// Canonicalize an op name exactly like `engine.rs` dispatch does
/// (trim, lowercase, alias map), so preflight cannot be bypassed with
/// `" Click "` or `"goto"` spellings the engine would still execute.
pub fn canonical_op(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "open" | "goto" => "navigate".to_string(),
        "scan" => "discover".to_string(),
        "quit" => "exit".to_string(),
        other => other.to_string(),
    }
}

/// Classify a canonical op. Table covers every op in
/// `engine.rs::is_supported_op` (34 ops, `exit` included); anything
/// else is `UnknownOp`.
pub fn classify_op(canonical: &str) -> EffectClass {
    match canonical {
        // Pure reads / waits / journal reads. pay_preview only reads the
        // live page and builds the action; the debit is `pay`.
        // deadline_compile only validates and caches a plan in memory;
        // consent_preview only decodes and digests the held request.
        // deadline_status and consent_held only report armed/held state.
        "ping" | "observe" | "discover" | "extract" | "wait" | "assert" | "latency"
        | "pay_status" | "pay_preview" | "deadline_compile" | "consent_preview"
        | "deadline_status" | "consent_held" => EffectClass::ReadOnly,
        // State-setting. NOTE: navigate is only idempotent for safe GET
        // targets; a side-effecting GET URL is indistinguishable here,
        // which is exactly why the key is still required.
        // deadline_cancel and consent_deny only REMOVE effects (stop an
        // armed send; fail one held request): repeating converges to the
        // same end state and can never put bytes on the wire, so they are
        // allowed, but keyed so a resubmitted replay is still detected.
        "navigate" | "fill" | "scroll" | "pay_reconcile" | "deadline_cancel" | "consent_deny" => {
            EffectClass::IdempotentWrite
        }
        // deadline_run fires the compiled request at the deadline;
        // consent_send puts the approved bytes on the wire. Both are
        // effects that must never repeat on a replay. deadline_arm schedules
        // a send; consent_release lets a held request through.
        // A choice, a file or a drop often submits by itself.
        "click" | "press" | "select" | "upload" | "drag" | "spend" | "pay" | "deadline_run"
        | "consent_send" | "deadline_arm" | "consent_release" => EffectClass::NonIdempotent,
        "api" => EffectClass::UnknownEffect,
        // consent_approve mints an approval and consent_arm opens a GET
        // hold window: a replay script must never grant its own consent.
        // consent_hold switches the browser hold on/off (off denies every
        // held request): session control, never scripted.
        "exit" | "reset" | "replay" | "consent_approve" | "consent_arm" | "consent_hold"
        | "consent_run" => EffectClass::ForbiddenInReplay,
        // The paper engine has its own journal and its own once-only rules;
        // a browser replay must never drive it.
        "trade_goal" | "trade_market" | "trade_snapshot" | "trade_check" | "trade_propose"
        | "trade_status" | "trade_report" | "trade_kill" | "trade_approve" => {
            EffectClass::ForbiddenInReplay
        }
        _ => EffectClass::UnknownOp,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    /// 1-based step index, or 0 for replay-level problems.
    pub step: usize,
    pub code: &'static str,
    pub message: String,
}

impl Violation {
    fn new(step: usize, code: &'static str, message: impl Into<String>) -> Self {
        Violation {
            step,
            code,
            message: message.into(),
        }
    }
    pub fn to_json(&self) -> Value {
        json!({"step": self.step, "code": self.code, "message": self.message})
    }
}

#[derive(Debug, Clone)]
pub struct PlannedStep {
    /// 1-based index.
    pub index: usize,
    pub op: String,
    pub class: EffectClass,
    /// Effective idempotency key (explicit or derived), if any.
    pub key: Option<String>,
    /// Stable fingerprint of the step body (key/id excluded).
    pub fingerprint: String,
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub steps: Vec<PlannedStep>,
    pub dry_run: bool,
    pub stop_on_failure: bool,
    pub warnings: Vec<String>,
    /// Keys already claimed in the registry (dry-run reporting only;
    /// a real run refuses instead of returning a plan).
    pub already_claimed: Vec<String>,
}

impl Plan {
    pub fn effect_count(&self) -> usize {
        self.steps.iter().filter(|s| s.class.is_effect()).count()
    }
    pub fn non_idempotent_count(&self) -> usize {
        self.steps
            .iter()
            .filter(|s| s.class.is_non_idempotent())
            .count()
    }
    pub fn summary_json(&self) -> Value {
        json!({
            "dryRun": self.dry_run,
            "stopOnFailure": self.stop_on_failure,
            "stepsTotal": self.steps.len(),
            "effectSteps": self.effect_count(),
            "nonIdempotentSteps": self.non_idempotent_count(),
            "warnings": self.warnings,
            "alreadyClaimed": self.already_claimed,
            "steps": self.steps.iter().map(|s| json!({
                "step": s.index, "op": s.op, "effectClass": s.class.as_str(),
                "idempotencyKey": s.key, "fingerprint": s.fingerprint,
            })).collect::<Vec<_>>(),
        })
    }
}

fn valid_key(key: &str) -> bool {
    (MIN_KEY_LEN..=MAX_KEY_LEN).contains(&key.len())
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
}

/// FNV-1a 64 over canonical JSON of the step with `id`/`idempotencyKey`
/// removed. serde_json's default Map is key-sorted, so the encoding is
/// deterministic for equal step bodies. (Fingerprint for duplicate
/// detection, not a security hash.)
pub fn step_fingerprint(step: &Value) -> String {
    let mut body = step.clone();
    if let Some(obj) = body.as_object_mut() {
        obj.remove("id");
        obj.remove("idempotencyKey");
        if let Some(op) = obj.get("op").and_then(Value::as_str) {
            let canon = canonical_op(op);
            obj.insert("op".to_string(), Value::String(canon));
        }
    }
    let bytes = serde_json::to_vec(&body).unwrap_or_default();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("fnv1a64:{hash:016x}")
}

const REPLAY_FIELDS: &[&str] = &[
    "id",
    "op",
    "path",
    "steps",
    "params",
    "stopOnFailure",
    "dryRun",
    "idempotencyKey",
];

fn strict_bool(
    obj: &Map<String, Value>,
    field: &str,
    default: bool,
    violations: &mut Vec<Violation>,
) -> bool {
    match obj.get(field) {
        None => default,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            violations.push(Violation::new(
                0,
                "MALFORMED_INPUT",
                format!("replay \"{field}\" must be a boolean"),
            ));
            default
        }
    }
}

/// Preflight a whole replay command object. `steps` inside must already be
/// param-materialized by the caller (substitute ALL steps first, so a bad
/// param at step N fails with zero effects). `is_claimed` queries the
/// durable key registry. Returns every violation found, not just the
/// first, so dry-run validation is a complete report.
pub fn preflight(cmd: &Value, is_claimed: &dyn Fn(&str) -> bool) -> Result<Plan, Vec<Violation>> {
    let mut violations: Vec<Violation> = Vec::new();
    let Some(obj) = cmd.as_object() else {
        return Err(vec![Violation::new(
            0,
            "MALFORMED_INPUT",
            "replay command must be a JSON object",
        )]);
    };
    for field in obj.keys() {
        if !REPLAY_FIELDS.contains(&field.as_str()) {
            violations.push(Violation::new(
                0,
                "MALFORMED_INPUT",
                format!("unknown replay field \"{field}\""),
            ));
        }
    }
    if let Some(params) = obj.get("params") {
        if !params.is_object() {
            violations.push(Violation::new(
                0,
                "MALFORMED_INPUT",
                "replay \"params\" must be an object",
            ));
        }
    }
    let stop_on_failure = strict_bool(obj, "stopOnFailure", true, &mut violations);
    let dry_run = strict_bool(obj, "dryRun", false, &mut violations);

    let replay_key = match obj.get("idempotencyKey") {
        None => None,
        // Derived step keys append "#<index>", so cap the replay key
        // below MAX_KEY_LEN to keep derived keys inside the limit.
        Some(Value::String(k)) if valid_key(k) && k.len() <= MAX_KEY_LEN - 8 => Some(k.clone()),
        Some(_) => {
            violations.push(Violation::new(
                0,
                "MALFORMED_INPUT",
                format!(
                    "replay \"idempotencyKey\" must be {MIN_KEY_LEN}..={MAX_KEY_LEN} chars of [A-Za-z0-9._:-]"
                ),
            ));
            None
        }
    };

    let steps = match obj.get("steps").and_then(Value::as_array) {
        Some(s) => s.clone(),
        None => {
            violations.push(Violation::new(
                0,
                "MALFORMED_INPUT",
                "replay requires a \"steps\" array",
            ));
            Vec::new()
        }
    };
    if steps.is_empty() {
        violations.push(Violation::new(
            0,
            "MALFORMED_INPUT",
            "replay \"steps\" must not be empty",
        ));
    }
    if steps.len() > MAX_REPLAY_STEPS {
        violations.push(Violation::new(
            0,
            "MALFORMED_INPUT",
            format!(
                "replay has {} steps, max is {MAX_REPLAY_STEPS}",
                steps.len()
            ),
        ));
    }

    let mut planned: Vec<PlannedStep> = Vec::with_capacity(steps.len());
    let mut seen_keys: HashMap<String, (usize, String)> = HashMap::new();
    let mut seen_effect_fingerprints: HashMap<String, usize> = HashMap::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut already_claimed: Vec<String> = Vec::new();
    let mut has_effect = false;

    for (i, step) in steps.iter().enumerate() {
        let index = i + 1;
        let Some(step_obj) = step.as_object() else {
            violations.push(Violation::new(
                index,
                "MALFORMED_INPUT",
                format!("step {index} must be a JSON object"),
            ));
            continue;
        };
        let raw_op = step_obj.get("op").and_then(Value::as_str).unwrap_or("");
        if raw_op.trim().is_empty() {
            violations.push(Violation::new(
                index,
                "MALFORMED_INPUT",
                format!("step {index} requires a non-empty string \"op\""),
            ));
            continue;
        }
        let op = canonical_op(raw_op);
        let class = classify_op(&op);
        match class {
            EffectClass::UnknownOp => violations.push(Violation::new(
                index,
                "UNSUPPORTED_OP",
                format!("step {index}: unsupported op \"{raw_op}\" refused in preflight"),
            )),
            EffectClass::ForbiddenInReplay => violations.push(Violation::new(
                index,
                "FORBIDDEN_IN_REPLAY",
                format!("step {index}: op \"{op}\" is not allowed inside replay"),
            )),
            _ => {}
        }
        if class.is_effect() {
            has_effect = true;
        }

        // Effective key: explicit per-step wins; else derive from the
        // replay-level key. A present-but-invalid key is malformed even
        // on read-only steps (no silent ignore).
        let mut key: Option<String> = None;
        match step_obj.get("idempotencyKey") {
            Some(Value::String(k)) if valid_key(k) => key = Some(k.clone()),
            Some(_) => violations.push(Violation::new(
                index,
                "MALFORMED_INPUT",
                format!(
                    "step {index} \"idempotencyKey\" must be {MIN_KEY_LEN}..={MAX_KEY_LEN} chars of [A-Za-z0-9._:-]"
                ),
            )),
            None => {
                if class.is_effect() {
                    if let Some(rk) = &replay_key {
                        key = Some(format!("{rk}#{index}"));
                    } else {
                        violations.push(Violation::new(
                            index,
                            "MISSING_IDEMPOTENCY_KEY",
                            format!(
                                "step {index} ({op}, {}) requires an idempotencyKey",
                                class.as_str()
                            ),
                        ));
                    }
                }
            }
        }

        let fingerprint = step_fingerprint(step);
        if let Some(k) = &key {
            if let Some((first_step, first_fp)) = seen_keys.get(k) {
                let code = if *first_fp == fingerprint {
                    "DUPLICATE_IDEMPOTENCY_KEY"
                } else {
                    "IDEMPOTENCY_KEY_CONFLICT"
                };
                violations.push(Violation::new(
                    index,
                    code,
                    format!(
                        "step {index} reuses idempotencyKey of step {first_step}{}",
                        if code == "IDEMPOTENCY_KEY_CONFLICT" {
                            " with a different step body"
                        } else {
                            ""
                        }
                    ),
                ));
            } else {
                seen_keys.insert(k.clone(), (index, fingerprint.clone()));
                if is_claimed(k) {
                    if dry_run {
                        already_claimed.push(k.clone());
                    } else {
                        violations.push(Violation::new(
                            index,
                            "ALREADY_EXECUTED",
                            format!(
                                "step {index} idempotencyKey was already claimed; refusing to duplicate the effect"
                            ),
                        ));
                    }
                }
            }
        }
        if class.is_non_idempotent() {
            if let Some(first) = seen_effect_fingerprints.get(&fingerprint) {
                warnings.push(format!(
                    "step {index} is byte-identical to non-idempotent step {first}; distinct keys make the repeat explicit"
                ));
            } else {
                seen_effect_fingerprints.insert(fingerprint.clone(), index);
            }
        }
        planned.push(PlannedStep {
            index,
            op,
            class,
            key,
            fingerprint,
        });
    }

    if !stop_on_failure && has_effect {
        // Even an idempotent write must not run after a failed prerequisite
        // (fill after a failed navigate lands on the wrong page).
        violations.push(Violation::new(
            0,
            "CONTINUATION_AFTER_FAILURE_FORBIDDEN",
            "stopOnFailure:false is refused when the replay contains effect steps",
        ));
    }

    if violations.is_empty() {
        Ok(Plan {
            steps: planned,
            dry_run,
            stop_on_failure,
            warnings,
            already_claimed,
        })
    } else {
        Err(violations)
    }
}

/// Convenience for the CLI replay-file path: steps only, options explicit.
/// Builds the equivalent command object so both entry points share rules.
#[allow(dead_code)] // kept for CLI/report callers + tests
pub fn preflight_steps(
    steps: &[Value],
    replay_key: Option<&str>,
    dry_run: bool,
    is_claimed: &dyn Fn(&str) -> bool,
) -> Result<Plan, Vec<Violation>> {
    let mut cmd = json!({"op": "replay", "steps": steps, "dryRun": dry_run});
    if let Some(k) = replay_key {
        cmd["idempotencyKey"] = json!(k);
    }
    preflight(&cmd, is_claimed)
}

/// Lifecycle of a claimed key. `Unknown` is terminal for replay: only an
/// explicit reconcile (outside replay) may resolve it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyState {
    Claimed,
    Succeeded,
    FailedSafe,
    Unknown,
}

/// Durable key registry contract. Production must back this with the
/// journal/outbox store so claims survive process restart; `claim` must
/// be atomic (insert-if-absent) so parallel workers cannot both win.
pub trait KeyRegistry {
    fn state(&self, key: &str) -> Option<KeyState>;
    /// Atomically claim `key` for `fingerprint`. Err(code) when the key
    /// already exists: "DUPLICATE_IDEMPOTENCY_KEY" (same fingerprint) or
    /// "IDEMPOTENCY_KEY_CONFLICT" (different fingerprint).
    fn claim(&mut self, key: &str, fingerprint: &str) -> Result<(), &'static str>;
    fn settle(&mut self, key: &str, state: KeyState);
}

/// In-memory reference registry (tests / single-process embedding only).
#[derive(Default)]
pub struct MemoryRegistry {
    entries: HashMap<String, (String, KeyState)>,
}

impl KeyRegistry for MemoryRegistry {
    fn state(&self, key: &str) -> Option<KeyState> {
        self.entries.get(key).map(|(_, s)| *s)
    }
    fn claim(&mut self, key: &str, fingerprint: &str) -> Result<(), &'static str> {
        match self.entries.get(key) {
            Some((fp, _)) if fp == fingerprint => Err("DUPLICATE_IDEMPOTENCY_KEY"),
            Some(_) => Err("IDEMPOTENCY_KEY_CONFLICT"),
            None => {
                self.entries.insert(
                    key.to_string(),
                    (fingerprint.to_string(), KeyState::Claimed),
                );
                Ok(())
            }
        }
    }
    fn settle(&mut self, key: &str, state: KeyState) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.1 = state;
        }
    }
}

/// Outcome of one dispatched step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Succeeded,
    /// Failed before/without applying the effect; safe to report and,
    /// for read-only/idempotent replays, to continue past.
    FailedSafe,
    /// The effect may or may not have applied. Never retry blindly.
    Unknown,
}

/// Error codes where an effect step may already have acted before the
/// failure surfaced (dispatch happened, confirmation did not).
const AMBIGUOUS_CODES: &[&str] = &[
    "TIMEOUT",
    "SESSION_CLOSED",
    "BROWSER_UNAVAILABLE",
    "BROWSER_LAUNCH_FAILED",
    "NAVIGATION_FAILED",
    "INTERNAL_ERROR",
    "HANDOFF_REQUIRED",
    "PAY_UNKNOWN",
    "PAY_STILL_UNKNOWN",
];

pub fn classify_outcome(class: EffectClass, result: &Value) -> Outcome {
    match result.get("ok").and_then(Value::as_bool) {
        Some(true) => Outcome::Succeeded,
        Some(false) => {
            if !class.is_effect() {
                return Outcome::FailedSafe;
            }
            let code = result
                .get("error")
                .and_then(|e| e.get("code"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if AMBIGUOUS_CODES.contains(&code) {
                Outcome::Unknown
            } else {
                Outcome::FailedSafe
            }
        }
        // Missing/non-bool ok is a protocol violation: for an effect step
        // the honest verdict is UNKNOWN, never success, never safe-retry.
        None => {
            if class.is_effect() {
                Outcome::Unknown
            } else {
                Outcome::FailedSafe
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct RunReport {
    pub ok: bool,
    /// Top-level error code when `ok` is false.
    pub code: Option<&'static str>,
    pub executed: usize,
    pub succeeded: usize,
    pub failed: usize,
    /// 1-based step whose outcome is UNKNOWN, if any.
    pub unknown_step: Option<usize>,
    pub stopped_at: Option<usize>,
    pub results: Vec<Value>,
}

impl RunReport {
    #[allow(dead_code)] // kept for CLI/report callers + tests
    pub fn to_json(&self) -> Value {
        json!({
            "ok": self.ok,
            "code": self.code,
            "stepsExecuted": self.executed,
            "stepsSucceeded": self.succeeded,
            "stepsFailed": self.failed,
            "unknownStep": self.unknown_step,
            "stoppedAt": self.stopped_at,
            "retrySafe": self.unknown_step.is_none() && self.ok,
            "steps": self.results,
        })
    }
}

/// Execute a preflighted plan. `steps` are the materialized step bodies in
/// plan order; `dispatch` runs one step (engine.execute in production).
/// Dry-run plans execute zero steps. Keys are claimed before dispatch;
/// a claim lost to a concurrent run stops execution before that step.
/// Failure semantics: UNKNOWN always stops; FailedSafe stops when
/// `stop_on_failure` (default), otherwise continues (preflight already
/// refused that combination for non-idempotent replays). Any failure
/// makes the top level `ok:false` (REPLAY-HONEST-01 preserved).
pub fn execute_plan<R: KeyRegistry>(
    plan: &Plan,
    steps: &[Value],
    registry: &mut R,
    dispatch: &mut dyn FnMut(&PlannedStep, &Value) -> Value,
) -> RunReport {
    let mut report = RunReport {
        ok: true,
        code: None,
        executed: 0,
        succeeded: 0,
        failed: 0,
        unknown_step: None,
        stopped_at: None,
        results: Vec::new(),
    };
    if plan.dry_run {
        return report;
    }
    if steps.len() != plan.steps.len() {
        report.ok = false;
        report.code = Some("MALFORMED_INPUT");
        return report;
    }
    for (planned, body) in plan.steps.iter().zip(steps.iter()) {
        if let Some(key) = &planned.key {
            if let Err(code) = registry.claim(key, &planned.fingerprint) {
                report.ok = false;
                report.code = Some(code);
                report.stopped_at = Some(planned.index);
                report.results.push(json!({
                    "step": planned.index, "op": planned.op, "ok": false,
                    "error": {"code": code,
                              "message": "idempotencyKey already claimed; step not dispatched"},
                }));
                return report;
            }
        }
        let result = dispatch(planned, body);
        report.executed += 1;
        let outcome = classify_outcome(planned.class, &result);
        let mut entry = result.as_object().cloned().unwrap_or_default();
        entry.insert("step".to_string(), json!(planned.index));
        entry.insert("effectClass".to_string(), json!(planned.class.as_str()));
        report.results.push(Value::Object(entry));
        if let Some(key) = &planned.key {
            registry.settle(
                key,
                match outcome {
                    Outcome::Succeeded => KeyState::Succeeded,
                    Outcome::FailedSafe => KeyState::FailedSafe,
                    Outcome::Unknown => KeyState::Unknown,
                },
            );
        }
        match outcome {
            Outcome::Succeeded => report.succeeded += 1,
            Outcome::FailedSafe => {
                report.failed += 1;
                if plan.stop_on_failure {
                    report.ok = false;
                    report.code = Some("REPLAY_STEP_FAILURES");
                    report.stopped_at = Some(planned.index);
                    return report;
                }
            }
            Outcome::Unknown => {
                report.failed += 1;
                report.ok = false;
                report.code = Some("REPLAY_OUTCOME_UNKNOWN");
                report.unknown_step = Some(planned.index);
                report.stopped_at = Some(planned.index);
                return report;
            }
        }
    }
    if report.failed > 0 {
        report.ok = false;
        report.code = Some("REPLAY_STEP_FAILURES");
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::cell::Cell;

    fn never_claimed(_: &str) -> bool {
        false
    }
    fn codes(err: &[Violation]) -> Vec<&'static str> {
        err.iter().map(|v| v.code).collect()
    }
    fn ok_result() -> Value {
        json!({"ok": true, "result": {}})
    }
    fn err_result(code: &str) -> Value {
        json!({"ok": false, "error": {"code": code, "message": "x"}})
    }

    // ---------- classification ----------

    #[test]
    fn classify_covers_all_supported_engine_ops() {
        // engine.rs::is_supported_op table (38 ops incl. exit), each
        // classified once.
        let table = [
            ("ping", EffectClass::ReadOnly),
            ("navigate", EffectClass::IdempotentWrite),
            ("observe", EffectClass::ReadOnly),
            ("api", EffectClass::UnknownEffect),
            ("discover", EffectClass::ReadOnly),
            ("click", EffectClass::NonIdempotent),
            ("fill", EffectClass::IdempotentWrite),
            ("press", EffectClass::NonIdempotent),
            ("select", EffectClass::NonIdempotent),
            ("upload", EffectClass::NonIdempotent),
            ("drag", EffectClass::NonIdempotent),
            ("scroll", EffectClass::IdempotentWrite),
            ("extract", EffectClass::ReadOnly),
            ("wait", EffectClass::ReadOnly),
            ("assert", EffectClass::ReadOnly),
            ("replay", EffectClass::ForbiddenInReplay),
            ("spend", EffectClass::NonIdempotent),
            ("pay_preview", EffectClass::ReadOnly),
            ("pay", EffectClass::NonIdempotent),
            ("pay_status", EffectClass::ReadOnly),
            ("pay_reconcile", EffectClass::IdempotentWrite),
            ("reset", EffectClass::ForbiddenInReplay),
            ("latency", EffectClass::ReadOnly),
            ("exit", EffectClass::ForbiddenInReplay),
            ("deadline_compile", EffectClass::ReadOnly),
            ("deadline_run", EffectClass::NonIdempotent),
            ("consent_preview", EffectClass::ReadOnly),
            ("consent_approve", EffectClass::ForbiddenInReplay),
            ("consent_arm", EffectClass::ForbiddenInReplay),
            ("consent_send", EffectClass::NonIdempotent),
            ("deadline_arm", EffectClass::NonIdempotent),
            ("deadline_status", EffectClass::ReadOnly),
            ("deadline_cancel", EffectClass::IdempotentWrite),
            ("consent_hold", EffectClass::ForbiddenInReplay),
            ("consent_run", EffectClass::ForbiddenInReplay),
            ("consent_held", EffectClass::ReadOnly),
            ("consent_release", EffectClass::NonIdempotent),
            ("consent_deny", EffectClass::IdempotentWrite),
        ];
        assert_eq!(table.len(), 38);
        for (op, class) in table {
            assert_eq!(classify_op(op), class, "op {op}");
        }
        for op in ["trade_goal", "trade_propose", "trade_kill", "trade_approve"] {
            assert_eq!(classify_op(op), EffectClass::ForbiddenInReplay, "op {op}");
        }
        assert_eq!(classify_op("bogus-op-xyz"), EffectClass::UnknownOp);
        assert_eq!(classify_op(""), EffectClass::UnknownOp);
    }

    #[test]
    fn canonicalization_matches_engine_aliases() {
        assert_eq!(canonical_op(" Click "), "click");
        assert_eq!(canonical_op("goto"), "navigate");
        assert_eq!(canonical_op("OPEN"), "navigate");
        assert_eq!(canonical_op("scan"), "discover");
        assert_eq!(canonical_op("quit"), "exit");
        // Alias spelling cannot smuggle an effect past preflight.
        let cmd = json!({"op":"replay","steps":[{"op":"goto","url":"https://example.test/"}]});
        assert_eq!(
            codes(&preflight(&cmd, &never_claimed).unwrap_err()),
            ["MISSING_IDEMPOTENCY_KEY"]
        );
    }

    // ---------- preflight: keys ----------

    #[test]
    fn read_only_replay_needs_no_keys() {
        let cmd = json!({"op":"replay","steps":[{"op":"ping"},{"op":"observe"},{"op":"assert"}]});
        let plan = preflight(&cmd, &never_claimed).unwrap();
        assert_eq!(plan.effect_count(), 0);
        assert!(plan.stop_on_failure, "stop-on-failure is the default");
        assert!(!plan.dry_run);
    }

    #[test]
    fn effect_steps_require_idempotency_key() {
        for op in ["click", "press", "pay", "spend", "api", "navigate", "fill"] {
            let cmd = json!({"op":"replay","steps":[{"op":"ping"},{"op":op}]});
            let err = preflight(&cmd, &never_claimed).unwrap_err();
            assert_eq!(codes(&err), ["MISSING_IDEMPOTENCY_KEY"], "op {op}");
            assert_eq!(err[0].step, 2);
        }
    }

    #[test]
    fn per_step_key_and_replay_level_derived_key_both_work() {
        let cmd = json!({"op":"replay","steps":[
            {"op":"navigate","url":"https://example.test/","idempotencyKey":"order-42-nav"},
            {"op":"click","target":"#buy","idempotencyKey":"order-42-buy"}]});
        let plan = preflight(&cmd, &never_claimed).unwrap();
        assert_eq!(plan.steps[1].key.as_deref(), Some("order-42-buy"));

        let cmd = json!({"op":"replay","idempotencyKey":"order-42-run","steps":[
            {"op":"navigate","url":"https://example.test/"},
            {"op":"click","target":"#buy"}]});
        let plan = preflight(&cmd, &never_claimed).unwrap();
        assert_eq!(plan.steps[0].key.as_deref(), Some("order-42-run#1"));
        assert_eq!(plan.steps[1].key.as_deref(), Some("order-42-run#2"));
    }

    #[test]
    fn invalid_keys_are_malformed_never_ignored() {
        for bad in [
            json!("short"),
            json!("has space in it"),
            json!(12345),
            json!("x".repeat(129)),
        ] {
            let cmd = json!({"op":"replay","steps":[{"op":"click","idempotencyKey":bad}]});
            assert_eq!(
                codes(&preflight(&cmd, &never_claimed).unwrap_err()),
                ["MALFORMED_INPUT"]
            );
        }
        // Even on a read-only step a garbage key is refused, not ignored.
        let cmd = json!({"op":"replay","steps":[{"op":"ping","idempotencyKey":"no"}]});
        assert_eq!(
            codes(&preflight(&cmd, &never_claimed).unwrap_err()),
            ["MALFORMED_INPUT"]
        );
        let cmd = json!({"op":"replay","idempotencyKey":"no","steps":[{"op":"ping"}]});
        assert_eq!(
            codes(&preflight(&cmd, &never_claimed).unwrap_err()),
            ["MALFORMED_INPUT"]
        );
    }

    #[test]
    fn duplicate_key_inside_replay_refused() {
        let cmd = json!({"op":"replay","steps":[
            {"op":"click","target":"#buy","idempotencyKey":"order-42-buy"},
            {"op":"click","target":"#buy","idempotencyKey":"order-42-buy"}]});
        assert_eq!(
            codes(&preflight(&cmd, &never_claimed).unwrap_err()),
            ["DUPLICATE_IDEMPOTENCY_KEY"]
        );
    }

    #[test]
    fn key_reuse_with_different_body_is_conflict() {
        let cmd = json!({"op":"replay","steps":[
            {"op":"click","target":"#buy","idempotencyKey":"order-42-key"},
            {"op":"click","target":"#sell","idempotencyKey":"order-42-key"}]});
        assert_eq!(
            codes(&preflight(&cmd, &never_claimed).unwrap_err()),
            ["IDEMPOTENCY_KEY_CONFLICT"]
        );
    }

    #[test]
    fn already_claimed_key_refuses_whole_replay() {
        let cmd = json!({"op":"replay","idempotencyKey":"order-42-run","steps":[
            {"op":"navigate","url":"https://example.test/"},
            {"op":"click","target":"#buy"}]});
        let claimed = |k: &str| k == "order-42-run#2";
        let err = preflight(&cmd, &claimed).unwrap_err();
        assert_eq!(codes(&err), ["ALREADY_EXECUTED"]);
        assert_eq!(err[0].step, 2);
    }

    #[test]
    fn identical_non_idempotent_steps_with_distinct_keys_warn_not_refuse() {
        let cmd = json!({"op":"replay","steps":[
            {"op":"click","target":"#qty-plus","idempotencyKey":"qty-plus-0001"},
            {"op":"click","target":"#qty-plus","idempotencyKey":"qty-plus-0002"}]});
        let plan = preflight(&cmd, &never_claimed).unwrap();
        assert_eq!(plan.warnings.len(), 1);
    }

    // ---------- preflight: shape / forbidden / unknown ----------

    #[test]
    fn unknown_and_forbidden_ops_refused_in_preflight() {
        for (op, code) in [
            ("bogus-op-xyz", "UNSUPPORTED_OP"),
            ("exit", "FORBIDDEN_IN_REPLAY"),
            ("quit", "FORBIDDEN_IN_REPLAY"),
            ("reset", "FORBIDDEN_IN_REPLAY"),
            ("replay", "FORBIDDEN_IN_REPLAY"),
            (" Replay ", "FORBIDDEN_IN_REPLAY"),
        ] {
            let cmd = json!({"op":"replay","steps":[{"op":"ping"},{"op":op}]});
            assert_eq!(
                codes(&preflight(&cmd, &never_claimed).unwrap_err()),
                [code],
                "op {op}"
            );
        }
    }

    #[test]
    fn shape_violations_all_collected_not_first_only() {
        let cmd = json!({"op":"replay","bogusField":1,"params":[1,2],
                         "stopOnFailure":"yes","dryRun":0,
                         "steps":[{"op":"click"}, "not-an-object", {"op":""}, {"op":"nope-op"}]});
        let err = preflight(&cmd, &never_claimed).unwrap_err();
        let got = codes(&err);
        assert!(got.contains(&"MALFORMED_INPUT"), "{got:?}");
        assert!(got.contains(&"MISSING_IDEMPOTENCY_KEY"), "{got:?}");
        assert!(got.contains(&"UNSUPPORTED_OP"), "{got:?}");
        assert!(err.len() >= 7, "complete report, got {err:?}");
    }

    #[test]
    fn empty_missing_and_oversized_steps_refused() {
        assert!(preflight(&json!({"op":"replay","steps":[]}), &never_claimed).is_err());
        assert!(preflight(&json!({"op":"replay"}), &never_claimed).is_err());
        assert!(preflight(&json!({"op":"replay","steps":{}}), &never_claimed).is_err());
        assert!(preflight(&json!([1, 2]), &never_claimed).is_err());
        let big: Vec<Value> = (0..=MAX_REPLAY_STEPS)
            .map(|_| json!({"op":"ping"}))
            .collect();
        let err = preflight(&json!({"op":"replay","steps":big}), &never_claimed).unwrap_err();
        assert_eq!(codes(&err), ["MALFORMED_INPUT"]);
    }

    #[test]
    fn non_bool_flags_never_silently_default() {
        for field in ["stopOnFailure", "dryRun"] {
            let mut cmd = json!({"op":"replay","steps":[{"op":"ping"}]});
            cmd[field] = json!("false");
            assert_eq!(
                codes(&preflight(&cmd, &never_claimed).unwrap_err()),
                ["MALFORMED_INPUT"],
                "field {field}"
            );
        }
    }

    // ---------- stop-on-failure policy ----------

    #[test]
    fn continue_on_failure_refused_with_non_idempotent_steps() {
        let cmd = json!({"op":"replay","stopOnFailure":false,"steps":[
            {"op":"assert"},
            {"op":"click","target":"#buy","idempotencyKey":"order-42-buy"}]});
        assert_eq!(
            codes(&preflight(&cmd, &never_claimed).unwrap_err()),
            ["CONTINUATION_AFTER_FAILURE_FORBIDDEN"]
        );
        // api is opaque-effect: same refusal.
        let cmd = json!({"op":"replay","stopOnFailure":false,"steps":[
            {"op":"api","contract":"fixture.health","idempotencyKey":"api-call-0001"}]});
        assert_eq!(
            codes(&preflight(&cmd, &never_claimed).unwrap_err()),
            ["CONTINUATION_AFTER_FAILURE_FORBIDDEN"]
        );
    }

    #[test]
    fn continue_on_failure_allowed_only_for_read_only() {
        let cmd = json!({"op":"replay","stopOnFailure":false,"steps":[
            {"op":"ping"},{"op":"observe"},{"op":"assert"}]});
        let plan = preflight(&cmd, &never_claimed).unwrap();
        assert!(!plan.stop_on_failure);
        // Even idempotent writes refuse: fill after failed navigate = wrong page.
        let cmd = json!({"op":"replay","stopOnFailure":false,
                         "idempotencyKey":"survey-run-01","steps":[
            {"op":"navigate","url":"https://example.test/"},{"op":"observe"}]});
        assert_eq!(
            codes(&preflight(&cmd, &never_claimed).unwrap_err()),
            ["CONTINUATION_AFTER_FAILURE_FORBIDDEN"]
        );
    }

    #[test]
    fn replay_key_length_capped_for_derived_step_keys() {
        let long = "k".repeat(121);
        let cmd = json!({"op":"replay","idempotencyKey":long,"steps":[{"op":"ping"}]});
        assert_eq!(
            codes(&preflight(&cmd, &never_claimed).unwrap_err()),
            ["MALFORMED_INPUT"]
        );
        let ok_key = "k".repeat(120);
        let cmd = json!({"op":"replay","idempotencyKey":ok_key,"steps":[
            {"op":"click","target":"#buy"}]});
        let plan = preflight(&cmd, &never_claimed).unwrap();
        assert!(plan.steps[0].key.as_ref().unwrap().len() <= MAX_KEY_LEN);
    }

    #[test]
    fn execute_plan_length_mismatch_refuses() {
        let cmd = json!({"op":"replay","steps":[{"op":"ping"},{"op":"ping"}]});
        let plan = preflight(&cmd, &never_claimed).unwrap();
        let mut registry = MemoryRegistry::default();
        let calls = Cell::new(0);
        let report = execute_plan(
            &plan,
            &cmd["steps"].as_array().unwrap()[..1],
            &mut registry,
            &mut |_, _| {
                calls.set(calls.get() + 1);
                ok_result()
            },
        );
        assert!(!report.ok);
        assert_eq!(report.code, Some("MALFORMED_INPUT"));
        assert_eq!(calls.get(), 0);
    }

    // ---------- dry-run ----------

    #[test]
    fn dry_run_validates_reports_claimed_and_executes_zero() {
        let cmd = json!({"op":"replay","dryRun":true,"idempotencyKey":"order-42-run","steps":[
            {"op":"navigate","url":"https://example.test/"},
            {"op":"click","target":"#buy"}]});
        let claimed = |k: &str| k == "order-42-run#2";
        let plan = preflight(&cmd, &claimed).unwrap();
        assert_eq!(plan.already_claimed, ["order-42-run#2"]);
        assert_eq!(plan.non_idempotent_count(), 1);

        let steps = cmd["steps"].as_array().unwrap().clone();
        let mut registry = MemoryRegistry::default();
        let calls = Cell::new(0);
        let report = execute_plan(&plan, &steps, &mut registry, &mut |_, _| {
            calls.set(calls.get() + 1);
            ok_result()
        });
        assert_eq!(calls.get(), 0, "dry-run dispatches nothing");
        assert_eq!(report.executed, 0);
        assert!(
            registry.state("order-42-run#1").is_none(),
            "dry-run claims nothing"
        );
    }

    #[test]
    fn dry_run_still_refuses_invalid_replay() {
        let cmd = json!({"op":"replay","dryRun":true,"steps":[{"op":"click"}]});
        assert_eq!(
            codes(&preflight(&cmd, &never_claimed).unwrap_err()),
            ["MISSING_IDEMPOTENCY_KEY"]
        );
    }

    // ---------- execution semantics ----------

    fn run(
        cmd: &Value,
        registry: &mut MemoryRegistry,
        dispatch: &mut dyn FnMut(&PlannedStep, &Value) -> Value,
    ) -> RunReport {
        let plan = preflight(cmd, &|k| registry.state(k).is_some()).unwrap();
        let steps = cmd["steps"].as_array().unwrap().clone();
        execute_plan(&plan, &steps, registry, dispatch)
    }

    #[test]
    fn refused_preflight_means_zero_dispatches() {
        // The core regression: step 3 is bogus, step 2 is a click. Old loops
        // executed the click, then discovered the problem.
        let cmd = json!({"op":"replay","steps":[
            {"op":"ping"},
            {"op":"click","target":"#buy","idempotencyKey":"order-42-buy"},
            {"op":"bogus-op-xyz"}]});
        assert!(preflight(&cmd, &never_claimed).is_err());
    }

    #[test]
    fn resubmitting_same_replay_duplicates_nothing() {
        let cmd = json!({"op":"replay","idempotencyKey":"order-42-run","steps":[
            {"op":"navigate","url":"https://example.test/"},
            {"op":"click","target":"#buy"}]});
        let mut registry = MemoryRegistry::default();
        let clicks = Cell::new(0);
        let first = run(&cmd, &mut registry, &mut |step, _| {
            if step.op == "click" {
                clicks.set(clicks.get() + 1);
            }
            ok_result()
        });
        assert!(first.ok);
        assert_eq!(clicks.get(), 1);
        // Second submission: preflight refuses before any dispatch.
        let err = preflight(&cmd, &|k| registry.state(k).is_some()).unwrap_err();
        assert_eq!(codes(&err), ["ALREADY_EXECUTED", "ALREADY_EXECUTED"]);
        assert_eq!(clicks.get(), 1, "effect applied exactly once");
    }

    #[test]
    fn claim_race_mid_run_stops_before_dispatch() {
        // Key claimed by a concurrent worker after preflight, before step 2.
        let cmd = json!({"op":"replay","idempotencyKey":"order-42-run","steps":[
            {"op":"ping"},{"op":"click","target":"#buy"}]});
        let plan = preflight(&cmd, &never_claimed).unwrap();
        let steps = cmd["steps"].as_array().unwrap().clone();
        let mut registry = MemoryRegistry::default();
        registry
            .claim("order-42-run#2", &plan.steps[1].fingerprint)
            .unwrap();
        let clicks = Cell::new(0);
        let report = execute_plan(&plan, &steps, &mut registry, &mut |step, _| {
            if step.op == "click" {
                clicks.set(clicks.get() + 1);
            }
            ok_result()
        });
        assert!(!report.ok);
        assert_eq!(report.code, Some("DUPLICATE_IDEMPOTENCY_KEY"));
        assert_eq!(clicks.get(), 0);
    }

    #[test]
    fn stop_on_failure_default_halts_and_top_level_not_ok() {
        let cmd = json!({"op":"replay","steps":[
            {"op":"ping"},{"op":"assert"},{"op":"ping"}]});
        let mut registry = MemoryRegistry::default();
        let calls = Cell::new(0);
        let report = run(&cmd, &mut registry, &mut |step, _| {
            calls.set(calls.get() + 1);
            if step.index == 2 {
                err_result("ASSERTION_FAILED")
            } else {
                ok_result()
            }
        });
        assert!(!report.ok);
        assert_eq!(report.code, Some("REPLAY_STEP_FAILURES"));
        assert_eq!(report.executed, 2, "step 3 never ran");
        assert_eq!(report.stopped_at, Some(2));
    }

    #[test]
    fn continue_on_failure_read_only_still_top_level_not_ok() {
        // REPLAY-HONEST-01 preserved: continue != hide.
        let cmd = json!({"op":"replay","stopOnFailure":false,"steps":[
            {"op":"ping"},{"op":"assert"},{"op":"ping"}]});
        let mut registry = MemoryRegistry::default();
        let report = run(&cmd, &mut registry, &mut |step, _| {
            if step.index == 2 {
                err_result("ASSERTION_FAILED")
            } else {
                ok_result()
            }
        });
        assert!(!report.ok);
        assert_eq!(report.executed, 3);
        assert_eq!(report.succeeded, 2);
        assert_eq!(report.failed, 1);
    }

    #[test]
    fn ambiguous_effect_failure_is_unknown_stops_and_never_retry_safe() {
        for code in ["TIMEOUT", "SESSION_CLOSED", "PAY_UNKNOWN", "INTERNAL_ERROR"] {
            let cmd = json!({"op":"replay","idempotencyKey":"order-42-run","steps":[
                {"op":"click","target":"#buy"},{"op":"ping"}]});
            let mut registry = MemoryRegistry::default();
            let report = run(&cmd, &mut registry, &mut |step, _| {
                if step.index == 1 {
                    err_result(code)
                } else {
                    ok_result()
                }
            });
            assert!(!report.ok, "{code}");
            assert_eq!(report.code, Some("REPLAY_OUTCOME_UNKNOWN"), "{code}");
            assert_eq!(report.unknown_step, Some(1));
            assert_eq!(report.executed, 1, "nothing runs after UNKNOWN");
            assert_eq!(report.to_json()["retrySafe"], json!(false));
            assert_eq!(registry.state("order-42-run#1"), Some(KeyState::Unknown));
            // Resubmission refused: UNKNOWN key stays claimed.
            let err = preflight(&cmd, &|k| registry.state(k).is_some()).unwrap_err();
            assert_eq!(codes(&err), ["ALREADY_EXECUTED"]);
        }
    }

    #[test]
    fn missing_ok_field_on_effect_step_is_unknown_not_success() {
        let cmd = json!({"op":"replay","idempotencyKey":"order-42-run","steps":[
            {"op":"click","target":"#buy"}]});
        let mut registry = MemoryRegistry::default();
        let report = run(&cmd, &mut registry, &mut |_, _| json!({"result": {}}));
        assert!(!report.ok);
        assert_eq!(report.code, Some("REPLAY_OUTCOME_UNKNOWN"));
    }

    #[test]
    fn safe_effect_failure_settles_failed_safe_and_stops_by_default() {
        let cmd = json!({"op":"replay","idempotencyKey":"order-42-run","steps":[
            {"op":"click","target":"#buy"},{"op":"ping"}]});
        let mut registry = MemoryRegistry::default();
        let report = run(&cmd, &mut registry, &mut |step, _| {
            if step.index == 1 {
                err_result("TARGET_NOT_FOUND")
            } else {
                ok_result()
            }
        });
        assert!(!report.ok);
        assert_eq!(report.code, Some("REPLAY_STEP_FAILURES"));
        assert_eq!(report.unknown_step, None);
        assert_eq!(registry.state("order-42-run#1"), Some(KeyState::FailedSafe));
        assert_eq!(report.executed, 1);
    }

    #[test]
    fn read_only_ambiguous_failure_is_failed_safe() {
        assert_eq!(
            classify_outcome(EffectClass::ReadOnly, &err_result("TIMEOUT")),
            Outcome::FailedSafe
        );
        assert_eq!(
            classify_outcome(EffectClass::NonIdempotent, &err_result("TIMEOUT")),
            Outcome::Unknown
        );
        assert_eq!(
            classify_outcome(EffectClass::NonIdempotent, &ok_result()),
            Outcome::Succeeded
        );
    }

    // ---------- registry + fingerprint ----------

    #[test]
    fn registry_claim_semantics() {
        let mut r = MemoryRegistry::default();
        assert!(r.claim("key-00000001", "fp-a").is_ok());
        assert_eq!(
            r.claim("key-00000001", "fp-a"),
            Err("DUPLICATE_IDEMPOTENCY_KEY")
        );
        assert_eq!(
            r.claim("key-00000001", "fp-b"),
            Err("IDEMPOTENCY_KEY_CONFLICT")
        );
        r.settle("key-00000001", KeyState::Unknown);
        assert_eq!(r.state("key-00000001"), Some(KeyState::Unknown));
        assert!(r.state("never-seen-key").is_none());
    }

    #[test]
    fn fingerprint_ignores_id_and_key_but_not_body() {
        let a = json!({"op":"click","target":"#buy","id":1,"idempotencyKey":"key-00000001"});
        let b = json!({"target":"#buy","op":" Click ","id":2,"idempotencyKey":"key-00000002"});
        let c = json!({"op":"click","target":"#sell"});
        assert_eq!(step_fingerprint(&a), step_fingerprint(&b));
        assert_ne!(step_fingerprint(&a), step_fingerprint(&c));
    }

    #[test]
    fn cli_steps_path_shares_rules() {
        let steps = vec![json!({"op":"click","target":"#buy"})];
        assert_eq!(
            codes(&preflight_steps(&steps, None, false, &never_claimed).unwrap_err()),
            ["MISSING_IDEMPOTENCY_KEY"]
        );
        let plan = preflight_steps(&steps, Some("cli-run-00001"), true, &never_claimed).unwrap();
        assert!(plan.dry_run);
        assert_eq!(plan.steps[0].key.as_deref(), Some("cli-run-00001#1"));
    }

    #[test]
    fn plan_summary_json_shape() {
        let cmd = json!({"op":"replay","dryRun":true,"idempotencyKey":"order-42-run","steps":[
            {"op":"ping"},{"op":"click","target":"#buy"}]});
        let plan = preflight(&cmd, &never_claimed).unwrap();
        let s = plan.summary_json();
        assert_eq!(s["stepsTotal"], json!(2));
        assert_eq!(s["effectSteps"], json!(1));
        assert_eq!(s["nonIdempotentSteps"], json!(1));
        assert_eq!(s["steps"][1]["effectClass"], json!("non_idempotent"));
    }

    // ---------- deadline_* / consent_* (wave 2) ----------

    #[test]
    fn deadline_and_consent_previews_are_read_only_in_replay() {
        let cmd = json!({"op":"replay","steps":[
            {"op":"deadline_compile","plan":{}},
            {"op":"consent_preview","request":{"method":"POST","url":"http://127.0.0.1:9/x"}},
            {"op":" Consent_Preview "}]});
        let plan = preflight(&cmd, &never_claimed).unwrap();
        assert_eq!(plan.effect_count(), 0);
    }

    #[test]
    fn consent_send_and_deadline_run_are_guarded_effects_in_replay() {
        for op in ["consent_send", "deadline_run", " DEADLINE_RUN "] {
            let cmd = json!({"op":"replay","steps":[{"op":"ping"},{"op":op}]});
            let err = preflight(&cmd, &never_claimed).unwrap_err();
            assert_eq!(codes(&err), ["MISSING_IDEMPOTENCY_KEY"], "op {op}");
            // With a key it plans as a non-idempotent effect...
            let cmd = json!({"op":"replay","steps":[
                {"op":op,"idempotencyKey":"wave2-effect-1"}]});
            let plan = preflight(&cmd, &never_claimed).unwrap();
            assert_eq!(plan.non_idempotent_count(), 1, "op {op}");
            // ...and a claimed key is never re-dispatched.
            let err = preflight(&cmd, &|_| true).unwrap_err();
            assert_eq!(codes(&err), ["ALREADY_EXECUTED"], "op {op}");
        }
    }

    #[test]
    fn consent_approve_and_arm_are_forbidden_in_replay() {
        // A script must never mint its own consent or open a GET hold
        // window: approval stays a live, human-driven step.
        for op in ["consent_approve", "consent_arm"] {
            let cmd = json!({"op":"replay","steps":[
                {"op":op,"idempotencyKey":"wave2-approve-1"}]});
            let err = preflight(&cmd, &never_claimed).unwrap_err();
            assert_eq!(codes(&err), ["FORBIDDEN_IN_REPLAY"], "op {op}");
        }
    }

    // ---------- deadline_arm/status/cancel, consent_hold/held/release/deny (wave 3) ----------

    #[test]
    fn wave2_status_reads_are_read_only_in_replay() {
        let cmd = json!({"op":"replay","steps":[
            {"op":"deadline_status","armId":"a1"},
            {"op":" Consent_Held ","waitMs":0}]});
        let plan = preflight(&cmd, &never_claimed).unwrap();
        assert_eq!(plan.effect_count(), 0);
    }

    #[test]
    fn deadline_arm_and_consent_release_are_keyed_non_idempotent_effects() {
        for op in ["deadline_arm", "consent_release", " CONSENT_RELEASE "] {
            let cmd = json!({"op":"replay","steps":[{"op":"ping"},{"op":op}]});
            let err = preflight(&cmd, &never_claimed).unwrap_err();
            assert_eq!(codes(&err), ["MISSING_IDEMPOTENCY_KEY"], "op {op}");
            let cmd = json!({"op":"replay","steps":[
                {"op":op,"idempotencyKey":"wave3-effect-1"}]});
            let plan = preflight(&cmd, &never_claimed).unwrap();
            assert_eq!(plan.non_idempotent_count(), 1, "op {op}");
            let err = preflight(&cmd, &|_| true).unwrap_err();
            assert_eq!(codes(&err), ["ALREADY_EXECUTED"], "op {op}");
        }
    }

    #[test]
    fn deadline_cancel_and_consent_deny_are_keyed_idempotent_writes() {
        // They only remove effects (stop an armed send, fail a held
        // request); repeating converges. Still keyed, so a resubmitted
        // replay is detected, but never counted as double-applying.
        for op in ["deadline_cancel", "consent_deny"] {
            let cmd = json!({"op":"replay","steps":[{"op":op}]});
            let err = preflight(&cmd, &never_claimed).unwrap_err();
            assert_eq!(codes(&err), ["MISSING_IDEMPOTENCY_KEY"], "op {op}");
            let cmd = json!({"op":"replay","steps":[
                {"op":op,"idempotencyKey":"wave3-remove-1"}]});
            let plan = preflight(&cmd, &never_claimed).unwrap();
            assert_eq!(plan.effect_count(), 1, "op {op}");
            assert_eq!(plan.non_idempotent_count(), 0, "op {op}");
        }
    }

    #[test]
    fn consent_hold_is_forbidden_in_replay() {
        // Turning the hold on/off is session control (it also denies every
        // held request when switched off): never scripted.
        let cmd = json!({"op":"replay","steps":[
            {"op":"consent_hold","on":false,"idempotencyKey":"wave3-hold-01"}]});
        let err = preflight(&cmd, &never_claimed).unwrap_err();
        assert_eq!(codes(&err), ["FORBIDDEN_IN_REPLAY"]);
    }
}
