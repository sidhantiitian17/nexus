//! LOOP-01: frontier/worker generation loop (end-goal component 9).
//!
//! The frontier model is the expensive brain; workers are cheap
//! generators (a browser-driven model, a CLI model, a script). The
//! loop keeps the frontier out of the draft traffic: the frontier
//! emits a short brief per subtask plus machine-readable acceptance
//! checks, a worker generates, and a *deterministic verifier* (pure
//! code, not a model opinion) judges the artifact. The frontier reads
//! only verdicts — never drafts — and correction rounds carry only
//! the failure codes back to the worker. That is the token economics:
//! frontier bytes scale with briefs+verdicts, not with artifact size.
//!
//! Safety properties are structural, not prompt-based:
//! - a failing artifact is never accepted (rounds exhausted = FAILED,
//!   assembled output withheld, fail-closed);
//! - identical resubmission is detected by hash and fails fast
//!   (LOOP_NO_PROGRESS) instead of burning the round budget;
//! - total worker bytes are capped by a declared budget; exceeding it
//!   stops the loop with partial results preserved, never truncated
//!   into a silent "success";
//! - worker errors/timeouts/oversized output are recorded as errors,
//!   never treated as passes.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const DEFAULT_WORKER_TIMEOUT_MS: u64 = 30_000;
pub const DEFAULT_MAX_ARTIFACT_BYTES: usize = 1_000_000;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Acceptance {
    #[serde(default)]
    pub contains_all: Vec<String>,
    #[serde(default)]
    pub contains_none: Vec<String>,
    #[serde(default)]
    pub headings: Vec<String>,
    #[serde(default)]
    pub min_bytes: usize,
    #[serde(default)]
    pub max_bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Subtask {
    pub id: String,
    pub brief: String,
    #[serde(default)]
    pub acceptance: Acceptance,
    #[serde(default = "default_max_rounds")]
    pub max_rounds: u32,
}

fn default_max_rounds() -> u32 {
    3
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaskSpec {
    pub goal: String,
    #[serde(default = "default_frontier_id")]
    pub frontier_id: String,
    pub subtasks: Vec<Subtask>,
    /// Hard cap on total worker output bytes across every round.
    pub max_worker_bytes: usize,
    /// Worker argv for `loop run` (command worker). Ignored by the
    /// in-process engine; the CLI builds the worker from it.
    #[serde(default)]
    pub worker_argv: Vec<String>,
    #[serde(default = "default_timeout_ms")]
    pub worker_timeout_ms: u64,
    #[serde(default = "default_max_artifact_bytes")]
    pub max_artifact_bytes: usize,
}

fn default_frontier_id() -> String {
    "frontier".to_string()
}
fn default_timeout_ms() -> u64 {
    DEFAULT_WORKER_TIMEOUT_MS
}
fn default_max_artifact_bytes() -> usize {
    DEFAULT_MAX_ARTIFACT_BYTES
}

impl TaskSpec {
    pub fn from_json(raw: &str) -> Result<Self, String> {
        let spec: TaskSpec = serde_json::from_str(raw).map_err(|e| format!("LOOP_INVALID: {e}"))?;
        spec.validate()?;
        Ok(spec)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.goal.trim().is_empty() {
            return Err("LOOP_INVALID: goal is empty".into());
        }
        if self.subtasks.is_empty() {
            return Err("LOOP_INVALID: no subtasks".into());
        }
        if self.max_worker_bytes == 0 {
            return Err("LOOP_INVALID: maxWorkerBytes must be > 0".into());
        }
        let mut seen = HashSet::new();
        for st in &self.subtasks {
            if st.id.trim().is_empty() || !seen.insert(st.id.clone()) {
                return Err(format!(
                    "LOOP_INVALID: duplicate or empty subtask id {:?}",
                    st.id
                ));
            }
            if st.brief.trim().is_empty() {
                return Err(format!("LOOP_INVALID: subtask {} brief is empty", st.id));
            }
            if st.max_rounds == 0 {
                return Err(format!(
                    "LOOP_INVALID: subtask {} maxRounds must be >= 1",
                    st.id
                ));
            }
            let a = &st.acceptance;
            if a.max_bytes > 0 && a.max_bytes < a.min_bytes {
                return Err(format!(
                    "LOOP_INVALID: subtask {} maxBytes < minBytes",
                    st.id
                ));
            }
            for needle in a
                .contains_all
                .iter()
                .chain(a.contains_none.iter())
                .chain(a.headings.iter())
            {
                if needle.trim().is_empty() {
                    return Err(format!(
                        "LOOP_INVALID: subtask {} has an empty acceptance needle",
                        st.id
                    ));
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CheckFailure {
    pub code: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Verdict {
    pub pass: bool,
    pub failures: Vec<CheckFailure>,
}

fn fail(code: &str, detail: String) -> CheckFailure {
    CheckFailure {
        code: code.to_string(),
        detail,
    }
}

/// Deterministic acceptance check. Pure: same artifact + same
/// acceptance always yields the same verdict.
pub fn verify(artifact: &str, acceptance: &Acceptance) -> Verdict {
    let mut failures = Vec::new();
    if artifact.trim().is_empty() {
        failures.push(fail("EMPTY", "artifact is empty".into()));
        return Verdict {
            pass: false,
            failures,
        };
    }
    let bytes = artifact.len();
    if bytes < acceptance.min_bytes {
        failures.push(fail(
            "TOO_SHORT",
            format!("{bytes} bytes < minBytes {}", acceptance.min_bytes),
        ));
    }
    if acceptance.max_bytes > 0 && bytes > acceptance.max_bytes {
        failures.push(fail(
            "TOO_LONG",
            format!("{bytes} bytes > maxBytes {}", acceptance.max_bytes),
        ));
    }
    for needle in &acceptance.contains_all {
        if !artifact.contains(needle.as_str()) {
            failures.push(fail(
                "MISSING_TEXT",
                format!("missing required text {needle:?}"),
            ));
        }
    }
    for needle in &acceptance.contains_none {
        if artifact.contains(needle.as_str()) {
            failures.push(fail(
                "FORBIDDEN_TEXT",
                format!("contains forbidden text {needle:?}"),
            ));
        }
    }
    for heading in &acceptance.headings {
        let want = heading.trim().to_lowercase();
        let found = artifact.lines().any(|line| {
            let t = line.trim_start();
            t.starts_with('#')
                && t.trim_start_matches('#')
                    .trim()
                    .to_lowercase()
                    .contains(&want)
        });
        if !found {
            failures.push(fail(
                "MISSING_HEADING",
                format!("missing heading {heading:?}"),
            ));
        }
    }
    Verdict {
        pass: failures.is_empty(),
        failures,
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WorkRequest {
    pub goal: String,
    pub subtask_id: String,
    pub brief: String,
    pub round: u32,
    /// Failure codes+details from the previous round; empty on round 1.
    pub failures: Vec<CheckFailure>,
}

pub trait Worker {
    fn generate(&mut self, request: &WorkRequest) -> Result<String, String>;
}

/// Worker backed by an external command: the request is written as
/// JSON to stdin, the artifact is read from stdout. No shell is
/// involved; argv is executed directly.
pub struct CommandWorker {
    pub argv: Vec<String>,
    pub timeout: Duration,
    pub max_artifact_bytes: usize,
}

impl CommandWorker {
    pub fn new(argv: Vec<String>, timeout_ms: u64, max_artifact_bytes: usize) -> Self {
        CommandWorker {
            argv,
            timeout: Duration::from_millis(timeout_ms.max(1)),
            max_artifact_bytes: max_artifact_bytes.max(1),
        }
    }
}

impl Worker for CommandWorker {
    fn generate(&mut self, request: &WorkRequest) -> Result<String, String> {
        let (program, args) = self
            .argv
            .split_first()
            .ok_or_else(|| "LOOP_WORKER_INVALID: empty worker argv".to_string())?;
        let payload =
            serde_json::to_string(request).map_err(|e| format!("LOOP_WORKER_INVALID: {e}"))?;
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("LOOP_WORKER_SPAWN: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(payload.as_bytes());
        }
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| "LOOP_WORKER_SPAWN: no stdout pipe".to_string())?;
        let cap = self.max_artifact_bytes;
        let reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 8192];
            loop {
                match stdout.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        if buf.len() > cap {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            buf
        });
        let deadline = Instant::now() + self.timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = reader.join();
                        return Err("LOOP_WORKER_TIMEOUT".to_string());
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => return Err(format!("LOOP_WORKER_SPAWN: {e}")),
            }
        };
        let bytes = reader
            .join()
            .map_err(|_| "LOOP_WORKER_SPAWN: reader thread lost".to_string())?;
        if bytes.len() > self.max_artifact_bytes {
            return Err(format!(
                "LOOP_WORKER_OVERSIZED: > {} bytes",
                self.max_artifact_bytes
            ));
        }
        if !status.success() {
            return Err(format!(
                "LOOP_WORKER_EXIT: worker exited with {}",
                status
                    .code()
                    .map_or_else(|| "signal".into(), |c| c.to_string())
            ));
        }
        String::from_utf8(bytes).map_err(|_| "LOOP_WORKER_INVALID: stdout is not UTF-8".into())
    }
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Accounting {
    /// Bytes the frontier emitted: serialized work requests
    /// (brief + failure feedback).
    pub frontier_out_bytes: usize,
    /// Bytes the frontier read: serialized verdicts only. Drafts are
    /// never counted here because the frontier never reads them.
    pub frontier_in_bytes: usize,
    pub worker_out_bytes: usize,
    pub worker_calls: usize,
    pub total_rounds: usize,
    /// Size of the assembled final artifact (0 when incomplete). The
    /// frontier pays this only if it chooses to read the final once
    /// for synthesis; it is reported separately, never hidden.
    pub final_bytes: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SubtaskReport {
    pub id: String,
    /// ACCEPTED | EXHAUSTED | NO_PROGRESS | WORKER_ERROR |
    /// BUDGET_EXCEEDED | SKIPPED
    pub status: String,
    pub rounds_used: usize,
    /// Failure codes per attempted round, in order.
    pub failure_history: Vec<Vec<String>>,
    pub artifact_bytes: usize,
    /// Present only when ACCEPTED.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LoopReport {
    pub goal: String,
    pub complete: bool,
    pub subtasks: Vec<SubtaskReport>,
    /// Assembled final artifact; present only when every subtask was
    /// accepted (fail-closed: no partial artifact poses as final).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assembled: Option<String>,
    pub accounting: Accounting,
}

fn artifact_hash(artifact: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, artifact.as_bytes());
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// Run the frontier/worker loop. `on_subtask` is called with each
/// finished subtask report (the CLI uses it for ledger RESULT/FAIL
/// notes); pass a no-op for the pure engine.
pub fn run_loop<W: Worker>(
    spec: &TaskSpec,
    worker: &mut W,
    on_subtask: &mut dyn FnMut(&SubtaskReport),
) -> Result<LoopReport, String> {
    spec.validate()?;
    let mut accounting = Accounting::default();
    let mut reports: Vec<SubtaskReport> = Vec::new();
    let mut accepted: Vec<(usize, String)> = Vec::new();
    let mut budget_blown = false;

    for (idx, subtask) in spec.subtasks.iter().enumerate() {
        if budget_blown {
            let report = SubtaskReport {
                id: subtask.id.clone(),
                status: "SKIPPED".into(),
                rounds_used: 0,
                failure_history: Vec::new(),
                artifact_bytes: 0,
                artifact: None,
                error: Some("LOOP_BUDGET_EXCEEDED".into()),
            };
            on_subtask(&report);
            reports.push(report);
            continue;
        }
        let mut report = SubtaskReport {
            id: subtask.id.clone(),
            status: "EXHAUSTED".into(),
            rounds_used: 0,
            failure_history: Vec::new(),
            artifact_bytes: 0,
            artifact: None,
            error: None,
        };
        let mut failures: Vec<CheckFailure> = Vec::new();
        let mut prev_hash: Option<String> = None;
        for round in 1..=subtask.max_rounds {
            let request = WorkRequest {
                goal: spec.goal.clone(),
                subtask_id: subtask.id.clone(),
                brief: subtask.brief.clone(),
                round,
                failures: failures.clone(),
            };
            accounting.frontier_out_bytes += serde_json::to_string(&request).map_or(0, |j| j.len());
            accounting.worker_calls += 1;
            accounting.total_rounds += 1;
            report.rounds_used = round as usize;
            let artifact = match worker.generate(&request) {
                Ok(a) => a,
                Err(e) => {
                    report.status = "WORKER_ERROR".into();
                    report.error = Some(e);
                    break;
                }
            };
            accounting.worker_out_bytes += artifact.len();
            report.artifact_bytes = artifact.len();
            if accounting.worker_out_bytes > spec.max_worker_bytes {
                report.status = "BUDGET_EXCEEDED".into();
                report.error = Some("LOOP_BUDGET_EXCEEDED".into());
                budget_blown = true;
                break;
            }
            let hash = artifact_hash(&artifact);
            if prev_hash.as_deref() == Some(hash.as_str()) {
                report.status = "NO_PROGRESS".into();
                report.error = Some("LOOP_NO_PROGRESS".into());
                break;
            }
            prev_hash = Some(hash);
            let verdict = verify(&artifact, &subtask.acceptance);
            accounting.frontier_in_bytes += serde_json::to_string(&verdict).map_or(0, |j| j.len());
            report
                .failure_history
                .push(verdict.failures.iter().map(|f| f.code.clone()).collect());
            if verdict.pass {
                report.status = "ACCEPTED".into();
                report.artifact = Some(artifact.clone());
                accepted.push((idx, artifact));
                break;
            }
            failures = verdict.failures;
        }
        on_subtask(&report);
        reports.push(report);
    }

    let complete = reports.iter().all(|r| r.status == "ACCEPTED");
    let assembled = if complete {
        accepted.sort_by_key(|(i, _)| *i);
        let text = accepted
            .iter()
            .map(|(_, a)| a.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        accounting.final_bytes = text.len();
        Some(text)
    } else {
        None
    };
    Ok(LoopReport {
        goal: spec.goal.clone(),
        complete,
        subtasks: reports,
        assembled,
        accounting,
    })
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn loop_scope(goal: &str, subtask_id: &str) -> Result<String, String> {
    crate::ledger::scope_key(
        "https://nexus.local/loop",
        Some(&format!("{goal}:{subtask_id}")),
    )
}

/// Report JSON with artifact bodies replaced by sizes+hashes: the
/// frontier-facing receipt never carries drafts.
fn receipt_json(report: &LoopReport) -> serde_json::Value {
    let subtasks: Vec<serde_json::Value> = report
        .subtasks
        .iter()
        .map(|s| {
            serde_json::json!({
                "id": s.id,
                "status": s.status,
                "roundsUsed": s.rounds_used,
                "failureHistory": s.failure_history,
                "artifactBytes": s.artifact_bytes,
                "artifactSha256": s.artifact.as_deref().map(artifact_hash),
                "error": s.error,
            })
        })
        .collect();
    let solo_out = report.accounting.final_bytes;
    let loop_frontier = report.accounting.frontier_out_bytes + report.accounting.frontier_in_bytes;
    serde_json::json!({
        "goal": report.goal,
        "complete": report.complete,
        "subtasks": subtasks,
        "assembledBytes": report.assembled.as_ref().map_or(0, |a| a.len()),
        "assembledSha256": report.assembled.as_deref().map(artifact_hash),
        "accounting": report.accounting,
        "frontierSoloOutBytes": solo_out,
        "frontierLoopBytes": loop_frontier,
    })
}

struct DemoWorker {
    calls: usize,
}

impl Worker for DemoWorker {
    fn generate(&mut self, request: &WorkRequest) -> Result<String, String> {
        self.calls += 1;
        match (request.subtask_id.as_str(), request.round) {
            ("intro", _) => Ok("# Intro\nNexus loop demo intro, done.".into()),
            ("body", 1) => Ok("draft body with TODO still inside, done".into()),
            ("body", _) => Ok(format!(
                "# Body\n{}\nCorrected body, done.",
                "Worker-generated detail. ".repeat(40)
            )),
            ("stuck", _) => Ok("same stuck draft".into()),
            _ => Err("demo worker: unknown subtask".into()),
        }
    }
}

fn demo_spec(stuck: bool) -> TaskSpec {
    let mut subtasks = vec![
        Subtask {
            id: "intro".into(),
            brief: "Write the intro with an Intro heading.".into(),
            acceptance: Acceptance {
                headings: vec!["Intro".into()],
                contains_all: vec!["done".into()],
                ..Default::default()
            },
            max_rounds: 3,
        },
        Subtask {
            id: "body".into(),
            brief: "Write the body with a Body heading, no TODOs.".into(),
            acceptance: Acceptance {
                headings: vec!["Body".into()],
                contains_all: vec!["done".into()],
                contains_none: vec!["TODO".into()],
                ..Default::default()
            },
            max_rounds: 3,
        },
    ];
    if stuck {
        subtasks.push(Subtask {
            id: "stuck".into(),
            brief: "Write the stuck section.".into(),
            acceptance: Acceptance {
                contains_all: vec!["never-present".into()],
                ..Default::default()
            },
            max_rounds: 5,
        });
    }
    TaskSpec {
        goal: "loop demo".into(),
        frontier_id: "frontier-demo".into(),
        subtasks,
        max_worker_bytes: 1_000_000,
        worker_argv: Vec::new(),
        worker_timeout_ms: 1000,
        max_artifact_bytes: 1_000_000,
    }
}

fn write_out_file(path: &str, content: &str) -> Result<(), String> {
    let p = std::path::Path::new(path);
    if std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err("LOOP_INVALID: --out path is a symlink".into());
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(p)
        .map_err(|e| format!("LOOP_INVALID: cannot write --out: {e}"))?;
    f.write_all(content.as_bytes())
        .map_err(|e| format!("LOOP_INVALID: cannot write --out: {e}"))
}

/// CLI-STRICT-03: loop mode strict args. Pehle `loop demo extra`
/// chal jaata tha, `loop run spec --out` (bina value) chup-chaap
/// out=None ho jaata tha, duplicate --out mein aakhri jeet
/// jaata tha. Validation worker spawn / ledger claim se pehle.
pub fn validate_loop_args(args: &[String]) -> Result<(), ()> {
    match args.first().map(String::as_str) {
        Some("demo") => {
            if args.len() == 1 {
                Ok(())
            } else {
                Err(())
            }
        }
        Some("run") => {
            match args.get(1) {
                Some(spec) if !spec.is_empty() && !spec.starts_with('-') => {}
                _ => return Err(()),
            }
            let (mut out_seen, mut ledger_seen) = (false, false);
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--out" if !out_seen => {
                        out_seen = true;
                        // CLI-STRICT-07: --out --ledger mein
                        // ledger out-path ban jaata tha, claim gayab.
                        match args.get(i + 1) {
                            Some(v) if !v.is_empty() && !(v.starts_with('-') && v.len() > 1) => {}
                            _ => return Err(()),
                        }
                        i += 2;
                    }
                    "--ledger" if !ledger_seen => {
                        ledger_seen = true;
                        i += 1;
                    }
                    _ => return Err(()),
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

pub fn run_loop_mode(args: &[String]) -> std::process::ExitCode {
    use std::process::ExitCode;
    let mut out = std::io::stdout();
    let emit = |out: &mut std::io::Stdout, value: &serde_json::Value| {
        let _ = writeln!(out, "{value}");
    };
    if validate_loop_args(args).is_err() {
        eprintln!("usage: nexus loop demo | run <spec.json> [--out <file>] [--ledger]");
        return ExitCode::from(2);
    }
    match args.first().map(String::as_str) {
        Some("demo") => {
            let mut w1 = DemoWorker { calls: 0 };
            let good = run_loop(&demo_spec(false), &mut w1, &mut |_| {});
            let mut w2 = DemoWorker { calls: 0 };
            let stuck = run_loop(&demo_spec(true), &mut w2, &mut |_| {});
            match (good, stuck) {
                (Ok(good), Ok(stuck)) => {
                    emit(
                        &mut out,
                        &serde_json::json!({
                            "ok": true, "op": "loop-demo",
                            "result": {
                                "correctedRun": receipt_json(&good),
                                "stuckRun": receipt_json(&stuck),
                            },
                            "modelCalls": 0,
                        }),
                    );
                    ExitCode::SUCCESS
                }
                _ => ExitCode::from(2),
            }
        }
        Some("run") => {
            let spec_path = match args.get(1) {
                Some(p) => p.clone(),
                None => {
                    eprintln!("usage: nexus loop run <spec.json> [--out <file>] [--ledger]");
                    return ExitCode::from(2);
                }
            };
            let mut out_path: Option<String> = None;
            let mut use_ledger = false;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--out" => {
                        out_path = args.get(i + 1).cloned();
                        i += 2;
                    }
                    "--ledger" => {
                        use_ledger = true;
                        i += 1;
                    }
                    _other => {
                        eprintln!("usage: nexus loop run <spec.json> [--out <file>] [--ledger]");
                        return ExitCode::from(2);
                    }
                }
            }
            let raw = match std::fs::read_to_string(&spec_path) {
                Ok(r) => r,
                Err(e) => {
                    emit(
                        &mut out,
                        &serde_json::json!({"ok": false, "op": "loop-run",
                        "error": {"code": "LOOP_INVALID", "message": format!("cannot read spec: {e}")}}),
                    );
                    return ExitCode::from(2);
                }
            };
            let spec = match TaskSpec::from_json(&raw) {
                Ok(s) => s,
                Err(e) => {
                    emit(
                        &mut out,
                        &serde_json::json!({"ok": false, "op": "loop-run",
                        "error": {"code": "LOOP_INVALID", "message": e}}),
                    );
                    return ExitCode::from(2);
                }
            };
            if spec.worker_argv.is_empty() {
                emit(
                    &mut out,
                    &serde_json::json!({"ok": false, "op": "loop-run",
                    "error": {"code": "LOOP_INVALID", "message": "spec.workerArgv is empty"}}),
                );
                return ExitCode::from(2);
            }
            // Ledger: claim every subtask before any worker runs; a
            // conflict refuses the whole run (no partial double-work).
            let mut claimed: Vec<String> = Vec::new();
            if use_ledger {
                let path = crate::ledger::ledger_path();
                let now = now_secs();
                for subtask in &spec.subtasks {
                    let scope = match loop_scope(&spec.goal, &subtask.id) {
                        Ok(s) => s,
                        Err(e) => {
                            emit(
                                &mut out,
                                &serde_json::json!({"ok": false, "op": "loop-run",
                                "error": {"code": "LOOP_INVALID", "message": e}}),
                            );
                            return ExitCode::from(2);
                        }
                    };
                    let agent = spec.frontier_id.clone();
                    let result = crate::ledger::with_locked_ledger(&path, |l| {
                        match l.claim(&agent, &scope, crate::ledger::DEFAULT_LEASE_SECS, now) {
                            Ok(note) => Ok((true, Some(note))),
                            Err(_) => Ok((false, None)),
                        }
                    });
                    match result {
                        Ok(true) => claimed.push(scope),
                        Ok(false) => {
                            emit(
                                &mut out,
                                &serde_json::json!({"ok": false, "op": "loop-run",
                                "error": {"code": "LOOP_CLAIMED_ELSEWHERE",
                                          "message": format!("subtask {} is claimed by another loop", subtask.id)}}),
                            );
                            return ExitCode::from(2);
                        }
                        Err(code) => {
                            emit(
                                &mut out,
                                &serde_json::json!({"ok": false, "op": "loop-run",
                                "error": {"code": code, "message": "ledger unavailable"}}),
                            );
                            return ExitCode::from(2);
                        }
                    }
                }
            }
            let mut worker = CommandWorker::new(
                spec.worker_argv.clone(),
                spec.worker_timeout_ms,
                spec.max_artifact_bytes,
            );
            let mut note_error: Option<String> = None;
            let mut on_subtask = |report: &SubtaskReport| {
                if !use_ledger {
                    return;
                }
                let path = crate::ledger::ledger_path();
                let scope = match loop_scope(&spec.goal, &report.id) {
                    Ok(s) => s,
                    Err(e) => {
                        note_error = Some(e);
                        return;
                    }
                };
                let kind = if report.status == "ACCEPTED" {
                    crate::ledger::NoteKind::Result
                } else {
                    crate::ledger::NoteKind::Fail
                };
                let text = format!(
                    "loop {} rounds={} bytes={}",
                    report.status, report.rounds_used, report.artifact_bytes
                );
                let agent = spec.frontier_id.clone();
                let now = now_secs();
                let hash = report.artifact.as_deref().map(artifact_hash);
                let result = crate::ledger::with_locked_ledger(&path, |l| {
                    let note = l.note(
                        kind,
                        &agent,
                        &scope,
                        Some(&text),
                        None,
                        hash.as_deref(),
                        now,
                    )?;
                    Ok((note.seq, Some(note)))
                });
                if let Err(code) = result {
                    note_error = Some(code);
                }
            };
            let report = run_loop(&spec, &mut worker, &mut on_subtask);
            if use_ledger {
                let path = crate::ledger::ledger_path();
                let now = now_secs();
                for scope in &claimed {
                    let agent = spec.frontier_id.clone();
                    let _ = crate::ledger::with_locked_ledger(&path, |l| {
                        let note = l.release(&agent, scope, now)?;
                        Ok((note.seq, Some(note)))
                    });
                }
            }
            match report {
                Ok(report) => {
                    let mut result = receipt_json(&report);
                    let mut out_written = false;
                    if let (Some(path), Some(text)) = (&out_path, &report.assembled) {
                        match write_out_file(path, text) {
                            Ok(()) => out_written = true,
                            Err(e) => {
                                emit(
                                    &mut out,
                                    &serde_json::json!({"ok": false, "op": "loop-run",
                                    "error": {"code": "LOOP_INVALID", "message": e}}),
                                );
                                return ExitCode::from(2);
                            }
                        }
                    }
                    result["outWritten"] = serde_json::json!(out_written);
                    if let Some(e) = note_error {
                        result["ledgerNoteError"] = serde_json::json!(e);
                    }
                    emit(
                        &mut out,
                        &serde_json::json!({"ok": report.complete, "op": "loop-run",
                            "result": result, "modelCalls": 0}),
                    );
                    if report.complete {
                        ExitCode::SUCCESS
                    } else {
                        ExitCode::FAILURE
                    }
                }
                Err(e) => {
                    emit(
                        &mut out,
                        &serde_json::json!({"ok": false, "op": "loop-run",
                        "error": {"code": "LOOP_INVALID", "message": e}}),
                    );
                    ExitCode::from(2)
                }
            }
        }
        _ => {
            eprintln!(
                "usage: nexus loop demo | nexus loop run <spec.json> [--out <file>] [--ledger]"
            );
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(subtasks: Vec<Subtask>, budget: usize) -> TaskSpec {
        TaskSpec {
            goal: "test goal".into(),
            frontier_id: "frontier-test".into(),
            subtasks,
            max_worker_bytes: budget,
            worker_argv: Vec::new(),
            worker_timeout_ms: 1000,
            max_artifact_bytes: 1_000_000,
        }
    }

    fn subtask(id: &str, acceptance: Acceptance, rounds: u32) -> Subtask {
        Subtask {
            id: id.into(),
            brief: format!("write {id}"),
            acceptance,
            max_rounds: rounds,
        }
    }

    struct ScriptedWorker {
        replies: Vec<Result<String, String>>,
        seen_failures: Vec<Vec<String>>,
    }

    impl Worker for ScriptedWorker {
        fn generate(&mut self, request: &WorkRequest) -> Result<String, String> {
            self.seen_failures
                .push(request.failures.iter().map(|f| f.code.clone()).collect());
            if self.replies.is_empty() {
                return Err("no scripted reply left".into());
            }
            self.replies.remove(0)
        }
    }

    #[test]
    fn verify_catches_each_failure_kind() {
        let a = Acceptance {
            contains_all: vec!["needle".into()],
            contains_none: vec!["banned".into()],
            headings: vec!["Intro".into()],
            min_bytes: 10,
            max_bytes: 100,
        };
        assert_eq!(verify("", &a).failures[0].code, "EMPTY");
        let codes = |v: &Verdict| {
            v.failures
                .iter()
                .map(|f| f.code.clone())
                .collect::<Vec<_>>()
        };
        assert!(codes(&verify("short", &a)).contains(&"TOO_SHORT".to_string()));
        let long = "x".repeat(101);
        assert!(codes(&verify(&long, &a)).contains(&"TOO_LONG".to_string()));
        let v = verify("# Intro\nsome needle here", &a);
        assert!(v.pass, "expected pass, got {:?}", v.failures);
        let v = verify("# Intro\nnothing here", &a);
        assert!(codes(&v).contains(&"MISSING_TEXT".to_string()));
        let v = verify("# Intro\nneedle and banned", &a);
        assert!(codes(&v).contains(&"FORBIDDEN_TEXT".to_string()));
        let v = verify("Intro without hashes, needle", &a);
        assert!(codes(&v).contains(&"MISSING_HEADING".to_string()));
        // Heading match is case-insensitive and level-agnostic.
        assert!(verify("### intro\nneedle", &a).pass);
    }

    #[test]
    fn loop_accepts_after_correction_round() {
        let a = Acceptance {
            headings: vec!["Summary".into()],
            contains_all: vec!["done".into()],
            ..Default::default()
        };
        let s = spec(vec![subtask("one", a, 3)], 100_000);
        let mut w = ScriptedWorker {
            replies: vec![
                Ok("draft without heading, done".into()),
                Ok("# Summary\ndone".into()),
            ],
            seen_failures: Vec::new(),
        };
        let report = run_loop(&s, &mut w, &mut |_| {}).unwrap();
        assert!(report.complete);
        assert_eq!(report.subtasks[0].status, "ACCEPTED");
        assert_eq!(report.subtasks[0].rounds_used, 2);
        assert_eq!(
            report.subtasks[0].failure_history,
            vec![vec!["MISSING_HEADING".to_string()], Vec::<String>::new()]
        );
        // Round 2 request carried the failure back to the worker.
        assert_eq!(w.seen_failures[0], Vec::<String>::new());
        assert_eq!(w.seen_failures[1], vec!["MISSING_HEADING".to_string()]);
        assert_eq!(report.assembled.as_deref(), Some("# Summary\ndone"));
        assert_eq!(report.accounting.worker_calls, 2);
    }

    #[test]
    fn loop_no_progress_fails_fast() {
        let a = Acceptance {
            contains_all: vec!["never".into()],
            ..Default::default()
        };
        let s = spec(vec![subtask("one", a, 5)], 100_000);
        let mut w = ScriptedWorker {
            replies: vec![
                Ok("same draft".into()),
                Ok("same draft".into()),
                Ok("same draft".into()),
            ],
            seen_failures: Vec::new(),
        };
        let report = run_loop(&s, &mut w, &mut |_| {}).unwrap();
        assert!(!report.complete);
        assert_eq!(report.subtasks[0].status, "NO_PROGRESS");
        assert_eq!(
            report.accounting.worker_calls, 2,
            "must fail fast, not burn 5 rounds"
        );
        assert!(report.assembled.is_none());
        assert!(report.subtasks[0].artifact.is_none());
    }

    #[test]
    fn loop_exhausts_rounds_and_never_accepts_failing() {
        let a = Acceptance {
            contains_all: vec!["never".into()],
            ..Default::default()
        };
        let s = spec(vec![subtask("one", a, 3)], 100_000);
        let mut w = ScriptedWorker {
            replies: vec![
                Ok("draft one".into()),
                Ok("draft two".into()),
                Ok("draft three".into()),
            ],
            seen_failures: Vec::new(),
        };
        let report = run_loop(&s, &mut w, &mut |_| {}).unwrap();
        assert_eq!(report.subtasks[0].status, "EXHAUSTED");
        assert_eq!(report.subtasks[0].rounds_used, 3);
        assert!(report.subtasks[0].artifact.is_none());
        assert!(report.assembled.is_none());
        assert!(!report.complete);
    }

    #[test]
    fn loop_budget_exceeded_stops_and_preserves_partial() {
        let ok = Acceptance {
            contains_all: vec!["ok".into()],
            ..Default::default()
        };
        let s = spec(
            vec![
                subtask("one", ok.clone(), 2),
                subtask("two", ok.clone(), 2),
                subtask("three", ok, 2),
            ],
            50,
        );
        let mut w = ScriptedWorker {
            replies: vec![Ok("ok".into()), Ok("x".repeat(100)), Ok("ok".into())],
            seen_failures: Vec::new(),
        };
        let report = run_loop(&s, &mut w, &mut |_| {}).unwrap();
        assert_eq!(report.subtasks[0].status, "ACCEPTED");
        assert_eq!(report.subtasks[1].status, "BUDGET_EXCEEDED");
        assert_eq!(report.subtasks[2].status, "SKIPPED");
        assert_eq!(report.accounting.worker_calls, 2);
        assert!(report.assembled.is_none());
        // Accepted partial work is preserved in the report.
        assert_eq!(report.subtasks[0].artifact.as_deref(), Some("ok"));
    }

    #[test]
    fn loop_invalid_spec_rejected_before_any_worker_call() {
        let mut w = ScriptedWorker {
            replies: vec![Ok("ok".into())],
            seen_failures: Vec::new(),
        };
        let dup = spec(
            vec![
                subtask("one", Acceptance::default(), 1),
                subtask("one", Acceptance::default(), 1),
            ],
            1000,
        );
        assert!(run_loop(&dup, &mut w, &mut |_| {})
            .unwrap_err()
            .starts_with("LOOP_INVALID"));
        let zero_rounds = spec(vec![subtask("one", Acceptance::default(), 0)], 1000);
        assert!(run_loop(&zero_rounds, &mut w, &mut |_| {})
            .unwrap_err()
            .starts_with("LOOP_INVALID"));
        let inverted = spec(
            vec![subtask(
                "one",
                Acceptance {
                    min_bytes: 10,
                    max_bytes: 5,
                    ..Default::default()
                },
                1,
            )],
            1000,
        );
        assert!(run_loop(&inverted, &mut w, &mut |_| {})
            .unwrap_err()
            .starts_with("LOOP_INVALID"));
        assert_eq!(w.seen_failures.len(), 0, "worker must never be called");
        // JSON surface rejects unknown fields and bad shapes.
        assert!(TaskSpec::from_json("{}").is_err());
        assert!(TaskSpec::from_json("not json").is_err());
    }

    #[test]
    fn accounting_frontier_reads_verdicts_not_drafts() {
        let big = format!("# Big\n{}", "y".repeat(50_000));
        let a = Acceptance {
            headings: vec!["Big".into()],
            ..Default::default()
        };
        let s = spec(vec![subtask("one", a, 2)], 1_000_000);
        let mut w = ScriptedWorker {
            replies: vec![Ok(big)],
            seen_failures: Vec::new(),
        };
        let report = run_loop(&s, &mut w, &mut |_| {}).unwrap();
        assert!(report.complete);
        assert!(report.accounting.worker_out_bytes > 50_000);
        assert!(
            report.accounting.frontier_in_bytes < 200,
            "frontier read {} bytes for a 50KB draft",
            report.accounting.frontier_in_bytes
        );
        assert!(report.accounting.frontier_out_bytes < 500);
        assert_eq!(
            report.accounting.final_bytes,
            report.assembled.unwrap().len()
        );
    }

    #[test]
    fn worker_error_recorded_not_accepted() {
        let s = spec(vec![subtask("one", Acceptance::default(), 3)], 1000);
        let mut w = ScriptedWorker {
            replies: vec![Err("LOOP_WORKER_TIMEOUT".into())],
            seen_failures: Vec::new(),
        };
        let report = run_loop(&s, &mut w, &mut |_| {}).unwrap();
        assert_eq!(report.subtasks[0].status, "WORKER_ERROR");
        assert_eq!(
            report.subtasks[0].error.as_deref(),
            Some("LOOP_WORKER_TIMEOUT")
        );
        assert!(!report.complete);
    }

    #[test]
    fn assembled_in_spec_order_only_when_complete() {
        let ok = Acceptance {
            contains_all: vec!["ok".into()],
            ..Default::default()
        };
        let s = spec(vec![subtask("a", ok.clone(), 1), subtask("b", ok, 1)], 1000);
        let mut w = ScriptedWorker {
            replies: vec![Ok("first ok".into()), Ok("second ok".into())],
            seen_failures: Vec::new(),
        };
        let report = run_loop(&s, &mut w, &mut |_| {}).unwrap();
        assert_eq!(report.assembled.as_deref(), Some("first ok\n\nsecond ok"));
    }

    #[test]
    fn command_worker_roundtrip_timeout_and_oversize() {
        let req = WorkRequest {
            goal: "g".into(),
            subtask_id: "one".into(),
            brief: "b".into(),
            round: 1,
            failures: Vec::new(),
        };
        let mut ok = CommandWorker::new(
            vec![
                "sh".into(),
                "-c".into(),
                "cat >/dev/null; printf '# T\\nbody'".into(),
            ],
            5_000,
            1_000_000,
        );
        assert_eq!(ok.generate(&req).unwrap(), "# T\nbody");

        let mut slow = CommandWorker::new(
            vec!["sh".into(), "-c".into(), "sleep 5".into()],
            100,
            1_000_000,
        );
        assert_eq!(slow.generate(&req).unwrap_err(), "LOOP_WORKER_TIMEOUT");

        let mut big = CommandWorker::new(
            vec![
                "sh".into(),
                "-c".into(),
                "cat >/dev/null; printf 'xxxxxxxxxxxxxxxxxxxx'".into(),
            ],
            5_000,
            10,
        );
        assert!(big
            .generate(&req)
            .unwrap_err()
            .starts_with("LOOP_WORKER_OVERSIZED"));

        let mut bad = CommandWorker::new(
            vec!["sh".into(), "-c".into(), "exit 3".into()],
            5_000,
            1_000_000,
        );
        assert!(bad
            .generate(&req)
            .unwrap_err()
            .starts_with("LOOP_WORKER_EXIT"));
    }

    #[test]
    fn loop_args_strict_no_trailing_or_silent_flag() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(validate_loop_args(&a(&["demo"])).is_ok());
        assert!(validate_loop_args(&a(&["demo", "extra"])).is_err());
        assert!(validate_loop_args(&a(&["run", "spec.json"])).is_ok());
        assert!(validate_loop_args(&a(&["run", "spec.json", "--ledger"])).is_ok());
        assert!(validate_loop_args(&a(&["run", "spec.json", "--out", "o.json"])).is_ok());
        // --out bina value: pehle chup-chaap None ho jaata tha.
        assert!(validate_loop_args(&a(&["run", "spec.json", "--out"])).is_err());
        assert!(validate_loop_args(&a(&["run", "spec.json", "--out", "a", "--out", "b"])).is_err());
        assert!(validate_loop_args(&a(&["run", "spec.json", "--ledger", "--ledger"])).is_err());
        assert!(validate_loop_args(&a(&["run", "spec.json", "--bogus"])).is_err());
        assert!(validate_loop_args(&a(&["run"])).is_err());
        assert!(validate_loop_args(&a(&["run", "--ledger"])).is_err());
        assert!(validate_loop_args(&a(&["bogus"])).is_ok());
    }
}
