//! `nexus parallel` — deterministic parallel difficult browser tasks.
//!
//! Integration of Mission Dream lanes 01 (process warm-worker pool),
//! 02 (deterministic scheduler), 03 (JSONL adapter contract), 04
//! (journal/idempotency), 05 (per-origin caps), 06 (CLI contract),
//! 07 (lifecycle/replenish), 08 (worker isolation) and 33
//! (named-profile pool refusal), simplified where the contract was
//! wider than one shippable slice, but with no fake execution:
//! every task really runs in its own `nexus --jsonl --prelaunch`
//! child process with an isolated HOME/NEXUS_HOME/TMPDIR, an
//! allowlisted environment and no named profile.
//!
//! Safety invariants:
//! - Strict CLI and strict task spec, validated before any spawn.
//! - Bounded global concurrency and per-origin cap; admission scans
//!   pending tasks in input order and skips origin-capped tasks
//!   (work-conserving), so dispatch order is a deterministic
//!   function of the spec, caps and completion outcomes.
//! - Workers are pre-spawned up to the concurrency bound,
//!   replenished on checkout, and single-use by default: after one
//!   task a worker is exited/killed (process group), reaped and its
//!   directory wiped. With opt-in `--warm-reuse` (WARM-RESET-01 +
//!   WORKER-REUSE-01) a worker serves the next task ONLY if its
//!   `reset` proves a fresh BrowserContext with an empty cookie jar
//!   (every earlier context disposed; leak canary in
//!   engine/warm_reset.rs), only for the same origin pin it was
//!   spawned with, and never if it ever held provisioned secrets,
//!   hit a transport error, or served MAX_WORKER_TASKS tasks.
//!   Anything else recycles it.
//! - The journal is the sole commit point: `dispatched` is fsynced
//!   before any step is sent to a worker, `terminal` is fsynced
//!   before the completion line is emitted. Records are hash
//!   chained. On resume, committed (terminal) tasks never rerun,
//!   and `dispatched` without `terminal` becomes UNKNOWN — never
//!   blind-retried, whatever the effect class.
//! - Output `task_finished` lines are emitted in input order
//!   (head-of-line buffered), so stdout order is deterministic.
//! - Partial failure exits nonzero. There are no automatic retries.
//! - Agent47 safety veto (Dream-100 measured 200 foreign hits/run
//!   from ungated workers): browser tasks run ONLY under an
//!   approved permission bundle (`--bundle <id>`, validated in the
//!   parent, provisioned into each isolated worker home, worker
//!   spawned `--jsonl --prelaunch --bundle <id> --bundle-origin
//!   <task origin>`) or under an explicit `--allow-ungated` with a
//!   loud stderr warning. Default is refuse. Budget/spend/pay
//!   bundles are refused: per-worker store copies cannot debit a
//!   shared envelope, so parallel spend would multiply the cap.
//! - `task_finished` carries bounded, scrubbed `stepResults`
//!   (extract values included) so answer tasks can complete;
//!   the journal keeps only hashes, never values.

use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_TASKS_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_TASK_LINE_BYTES: usize = 1024 * 1024;
const MAX_WORKER_LINE_BYTES: usize = 512 * 1024;
const MAX_STEPS_PER_TASK: usize = 1000;
const WARM_WAIT_CAP: Duration = Duration::from_millis(5000);

// ---------------------------------------------------------------- errors

#[derive(Debug)]
struct PErr {
    code: &'static str,
    msg: String,
    exit: u8,
}

fn usage(msg: impl Into<String>) -> PErr {
    PErr {
        code: "MALFORMED_INPUT",
        msg: msg.into(),
        exit: 2,
    }
}
fn runtime(code: &'static str, msg: impl Into<String>) -> PErr {
    PErr {
        code,
        msg: msg.into(),
        exit: 1,
    }
}

// ---------------------------------------------------------------- CLI

#[derive(Debug, Clone)]
struct Config {
    jobs: usize,
    per_origin: usize,
    timeout_ms: u64,
    max_tasks: usize,
    /// Agent47: approved permission bundle gating every worker.
    bundle: Option<String>,
    /// Agent47: explicit opt-out of the bundle gate (loud warning).
    allow_ungated: bool,
    /// WARM-RESET-01: opt-in warm worker reuse. After a clean task a
    /// worker is kept only if its `reset` proves a fresh BrowserContext
    /// (engine/warm_reset.rs leak canary); otherwise it is recycled.
    warm_reuse: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            jobs: 8,
            per_origin: 2,
            timeout_ms: 120_000,
            max_tasks: 1000,
            bundle: None,
            allow_ungated: false,
            warm_reuse: false,
        }
    }
}

#[derive(Debug)]
enum Cmd {
    Validate {
        file: String,
        cfg: Config,
    },
    Run {
        file: String,
        journal: String,
        cfg: Config,
        resume: bool,
    },
    Status {
        journal: String,
    },
}

/// Canonical decimal only: `08`, `+8`, `8.0`, `1e3` are typos, not
/// numbers (the pay --ttl-sec lesson from lane 06).
fn parse_canonical_u64(raw: &str, flag: &str) -> Result<u64, PErr> {
    if raw.is_empty()
        || !raw.bytes().all(|b| b.is_ascii_digit())
        || (raw.len() > 1 && raw.starts_with('0'))
    {
        return Err(usage(format!(
            "{flag} requires a canonical decimal integer"
        )));
    }
    raw.parse::<u64>()
        .map_err(|_| usage(format!("{flag} value out of range")))
}

fn parse_cli(args: &[String]) -> Result<Cmd, PErr> {
    let sub = args.first().map(String::as_str).unwrap_or("");
    if !matches!(sub, "validate" | "run" | "resume" | "status") {
        return Err(usage(
            "usage: nexus parallel validate|run|resume <tasks.jsonl> [--journal <path>] [flags] | nexus parallel status --journal <path>",
        ));
    }
    let mut cfg = Config::default();
    let mut file: Option<String> = None;
    let mut journal: Option<String> = None;
    let mut seen: HashSet<&str> = HashSet::new();
    let mut i = 1;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--profile" || arg.starts_with("--profile=") {
            // Lane 33: one signed-in vault cannot back a worker pool,
            // not even a pool of one. Refuse before anything spawns.
            return Err(PErr {
                code: "PROFILE_POOL_FORBIDDEN",
                msg: "parallel workers never use a named profile; each worker gets an ephemeral isolated home".to_string(),
                exit: 2,
            });
        }
        if arg.starts_with("--") {
            if arg.contains('=') || arg == "--" {
                return Err(usage(format!(
                    "unsupported argument form: {}",
                    arg.split('=').next().unwrap_or(arg)
                )));
            }
            let allowed: &[&str] = match sub {
                "validate" => &[
                    "--jobs",
                    "--per-origin",
                    "--max-tasks",
                    "--bundle",
                    "--allow-ungated",
                ],
                "run" | "resume" => &[
                    "--jobs",
                    "--per-origin",
                    "--max-tasks",
                    "--timeout-ms",
                    "--journal",
                    "--bundle",
                    "--allow-ungated",
                    "--warm-reuse",
                ],
                _ => &["--journal"],
            };
            if !allowed.contains(&arg) {
                return Err(usage(format!("{arg} is not valid for parallel {sub}")));
            }
            if !seen.insert(arg) {
                return Err(usage(format!("duplicate argument: {arg}")));
            }
            if arg == "--allow-ungated" {
                cfg.allow_ungated = true;
                i += 1;
                continue;
            }
            if arg == "--warm-reuse" {
                cfg.warm_reuse = true;
                i += 1;
                continue;
            }
            i += 1;
            let value = args
                .get(i)
                .ok_or_else(|| usage(format!("{arg} requires a value")))?;
            if value.is_empty() || value.starts_with('-') {
                return Err(usage(format!("{arg} requires a non-flag value")));
            }
            match arg {
                "--journal" => journal = Some(value.clone()),
                "--bundle" => {
                    if value.trim() != value
                        || value.len() > 128
                        || !value
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
                    {
                        return Err(usage("--bundle requires a bundle id"));
                    }
                    cfg.bundle = Some(value.clone());
                }
                "--jobs" => {
                    let v = parse_canonical_u64(value, arg)?;
                    if !(1..=16).contains(&v) {
                        return Err(usage("--jobs must be in 1..=16"));
                    }
                    cfg.jobs = v as usize;
                }
                "--per-origin" => {
                    let v = parse_canonical_u64(value, arg)?;
                    if !(1..=16).contains(&v) {
                        return Err(usage("--per-origin must be in 1..=16"));
                    }
                    cfg.per_origin = v as usize;
                }
                "--timeout-ms" => {
                    let v = parse_canonical_u64(value, arg)?;
                    if !(100..=3_600_000).contains(&v) {
                        return Err(usage("--timeout-ms must be in 100..=3600000"));
                    }
                    cfg.timeout_ms = v;
                }
                "--max-tasks" => {
                    let v = parse_canonical_u64(value, arg)?;
                    if !(1..=10_000).contains(&v) {
                        return Err(usage("--max-tasks must be in 1..=10000"));
                    }
                    cfg.max_tasks = v as usize;
                }
                _ => unreachable!(),
            }
        } else if arg.starts_with('-') && arg != "-" {
            return Err(usage(format!(
                "unknown argument: {}",
                arg.split('=').next().unwrap_or(arg)
            )));
        } else {
            if sub == "status" {
                return Err(usage("parallel status takes no positional argument"));
            }
            if file.is_some() {
                return Err(usage("exactly one tasks file is allowed"));
            }
            file = Some(arg.to_string());
        }
        i += 1;
    }
    if !seen.contains("--per-origin") && cfg.per_origin > cfg.jobs {
        cfg.per_origin = cfg.jobs; // default cap clamps to a small --jobs
    }
    if cfg.per_origin > cfg.jobs {
        return Err(usage("--per-origin must be <= --jobs"));
    }
    if cfg.bundle.is_some() && cfg.allow_ungated {
        return Err(usage(
            "--bundle and --allow-ungated are mutually exclusive; choose gated or explicitly ungated",
        ));
    }
    match sub {
        "validate" => Ok(Cmd::Validate {
            file: file.ok_or_else(|| usage("parallel validate requires a tasks file"))?,
            cfg,
        }),
        "status" => Ok(Cmd::Status {
            journal: journal.ok_or_else(|| usage("parallel status requires --journal <path>"))?,
        }),
        _ => Ok(Cmd::Run {
            file: file.ok_or_else(|| usage(format!("parallel {sub} requires a tasks file")))?,
            journal: journal
                .ok_or_else(|| usage(format!("parallel {sub} requires --journal <path>")))?,
            cfg,
            resume: sub == "resume",
        }),
    }
}

// ---------------------------------------------------------------- tasks

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect {
    Read,
    Mutating,
}

impl Effect {
    fn as_str(&self) -> &'static str {
        match self {
            Effect::Read => "read",
            Effect::Mutating => "mutating",
        }
    }
}

#[derive(Debug, Clone)]
struct Task {
    seq: usize,
    id: String,
    origin: String,
    idempotency_key: Option<String>,
    effect: Effect,
    steps: Vec<Value>,
    timeout_ms: Option<u64>,
    depends_on: Vec<String>,
}

impl Task {
    fn secret_refs(&self) -> Vec<String> {
        let mut refs: Vec<String> = Vec::new();
        for step in &self.steps {
            if let Some(id) = step
                .get("secretRef")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if !refs.iter().any(|r| r == id) {
                    refs.push(id.to_string());
                }
            }
        }
        refs.sort();
        refs
    }
}

fn valid_id(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn valid_idempotency_key(s: &str) -> bool {
    (8..=128).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// Canonical origin: exactly `scheme://host[:port]`, lowercase host,
/// default port omitted, no userinfo/path/query/fragment (lane 05/06).
fn canonical_origin(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = url.host_str()?;
    if host.is_empty()
        || host.contains('_')
        || host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
    {
        return None;
    }
    let host_disp = if host.contains(':') {
        format!("[{host}]") // IPv6 literal
    } else {
        if !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        {
            return None;
        }
        host.to_string()
    };
    let rebuilt = match url.port() {
        Some(p) => format!("{}://{}:{}", url.scheme(), host_disp, p),
        None => format!("{}://{}", url.scheme(), host_disp),
    };
    if rebuilt == raw {
        Some(rebuilt)
    } else {
        None
    }
}

fn url_origin(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?;
    let host_disp = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    Some(match url.port() {
        Some(p) => format!("{}://{}:{}", url.scheme(), host_disp, p),
        None => format!("{}://{}", url.scheme(), host_disp),
    })
}

/// Duplicate JSON keys at any depth are rejected: serde_json
/// last-wins would be the silent-accept bug in file form (lane 06).
/// Input is already known-valid JSON (serde parsed it first), so
/// this scanner only tracks object key sets.
fn has_duplicate_keys(raw: &str) -> bool {
    struct Scan<'a> {
        b: &'a [u8],
        pos: usize,
    }
    impl<'a> Scan<'a> {
        fn ws(&mut self) {
            while self.pos < self.b.len()
                && matches!(self.b[self.pos], b' ' | b'\t' | b'\n' | b'\r')
            {
                self.pos += 1;
            }
        }
        fn string(&mut self) -> Option<String> {
            if self.b.get(self.pos) != Some(&b'"') {
                return None;
            }
            self.pos += 1;
            let mut out = String::new();
            while self.pos < self.b.len() {
                match self.b[self.pos] {
                    b'"' => {
                        self.pos += 1;
                        return Some(out);
                    }
                    b'\\' => {
                        self.pos += 1;
                        match self.b.get(self.pos) {
                            Some(b'u') => {
                                let hex =
                                    std::str::from_utf8(self.b.get(self.pos + 1..self.pos + 5)?)
                                        .ok()?;
                                let n = u32::from_str_radix(hex, 16).ok()?;
                                out.push(char::from_u32(n).unwrap_or('\u{fffd}'));
                                self.pos += 5;
                            }
                            Some(&c) => {
                                out.push(c as char);
                                self.pos += 1;
                            }
                            None => return None,
                        }
                    }
                    c => {
                        // Copy one UTF-8 char verbatim.
                        let start = self.pos;
                        let mut end = self.pos + 1;
                        if c >= 0x80 {
                            while end < self.b.len() && (self.b[end] & 0xc0) == 0x80 {
                                end += 1;
                            }
                        }
                        out.push_str(std::str::from_utf8(&self.b[start..end]).ok()?);
                        self.pos = end;
                    }
                }
            }
            None
        }
        fn value(&mut self) -> Option<bool> {
            // Returns Some(true) if a duplicate key was found inside.
            self.ws();
            match self.b.get(self.pos) {
                Some(b'{') => {
                    self.pos += 1;
                    let mut keys: HashSet<String> = HashSet::new();
                    let mut dup = false;
                    loop {
                        self.ws();
                        if self.b.get(self.pos) == Some(&b'}') {
                            self.pos += 1;
                            return Some(dup);
                        }
                        let key = self.string()?;
                        if !keys.insert(key) {
                            dup = true;
                        }
                        self.ws();
                        if self.b.get(self.pos) != Some(&b':') {
                            return None;
                        }
                        self.pos += 1;
                        if self.value()? {
                            dup = true;
                        }
                        self.ws();
                        match self.b.get(self.pos) {
                            Some(b',') => self.pos += 1,
                            Some(b'}') => {
                                self.pos += 1;
                                return Some(dup);
                            }
                            _ => return None,
                        }
                    }
                }
                Some(b'[') => {
                    self.pos += 1;
                    let mut dup = false;
                    loop {
                        self.ws();
                        if self.b.get(self.pos) == Some(&b']') {
                            self.pos += 1;
                            return Some(dup);
                        }
                        if self.value()? {
                            dup = true;
                        }
                        self.ws();
                        match self.b.get(self.pos) {
                            Some(b',') => self.pos += 1,
                            Some(b']') => {
                                self.pos += 1;
                                return Some(dup);
                            }
                            _ => return None,
                        }
                    }
                }
                Some(b'"') => {
                    self.string()?;
                    Some(false)
                }
                Some(_) => {
                    while self.pos < self.b.len()
                        && !matches!(
                            self.b[self.pos],
                            b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r'
                        )
                    {
                        self.pos += 1;
                    }
                    Some(false)
                }
                None => None,
            }
        }
    }
    let mut scan = Scan {
        b: raw.as_bytes(),
        pos: 0,
    };
    scan.value().unwrap_or(true)
}

fn parse_tasks(content: &str, cfg: &Config) -> Result<Vec<Task>, PErr> {
    if content.trim().is_empty() {
        return Err(usage("tasks file is empty"));
    }
    let mut tasks: Vec<Task> = Vec::new();
    let mut ids: HashSet<String> = HashSet::new();
    let mut keys: HashSet<String> = HashSet::new();
    for (idx, raw_line) in content.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.trim().is_empty() {
            return Err(usage(format!("tasks line {line_no} is blank")));
        }
        if line.len() > MAX_TASK_LINE_BYTES {
            return Err(usage(format!("tasks line {line_no} exceeds 1 MiB")));
        }
        let value: Value = serde_json::from_str(line)
            .map_err(|_| usage(format!("tasks line {line_no} is not valid JSON")))?;
        if has_duplicate_keys(line) {
            return Err(usage(format!(
                "tasks line {line_no} has duplicate JSON keys"
            )));
        }
        let obj = value
            .as_object()
            .ok_or_else(|| usage(format!("tasks line {line_no} must be a JSON object")))?;
        const ALLOWED: &[&str] = &[
            "id",
            "origin",
            "idempotencyKey",
            "effect",
            "steps",
            "timeoutMs",
            "dependsOn",
        ];
        for k in obj.keys() {
            if k == "profile" {
                return Err(PErr {
                    code: "PROFILE_POOL_FORBIDDEN",
                    msg: format!("tasks line {line_no}: parallel tasks never use a named profile"),
                    exit: 2,
                });
            }
            if !ALLOWED.contains(&k.as_str()) {
                return Err(usage(format!("tasks line {line_no} has unknown key: {k}")));
            }
        }
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| valid_id(s))
            .ok_or_else(|| {
                usage(format!(
                    "tasks line {line_no}: id must match [A-Za-z0-9._-]{{1,64}}"
                ))
            })?
            .to_string();
        if !ids.insert(id.clone()) {
            return Err(usage(format!("duplicate task id: {id}")));
        }
        let origin_raw = obj
            .get("origin")
            .and_then(Value::as_str)
            .ok_or_else(|| usage(format!("task {id}: origin is required")))?;
        let origin = canonical_origin(origin_raw).ok_or_else(|| {
            usage(format!(
                "task {id}: origin must be canonical scheme://host[:port] (lowercase, no path/default port)"
            ))
        })?;
        let effect = match obj.get("effect").and_then(Value::as_str) {
            Some("read") => Effect::Read,
            Some("mutating") => Effect::Mutating,
            _ => {
                return Err(usage(format!(
                    "task {id}: effect must be \"read\" or \"mutating\""
                )))
            }
        };
        let idempotency_key = match obj.get("idempotencyKey") {
            None => None,
            Some(Value::String(s)) if valid_idempotency_key(s) => Some(s.clone()),
            _ => {
                return Err(usage(format!(
                    "task {id}: idempotencyKey must match [A-Za-z0-9._:-]{{8,128}}"
                )))
            }
        };
        if effect == Effect::Mutating && idempotency_key.is_none() {
            return Err(usage(format!(
                "task {id}: mutating tasks require an idempotencyKey so crash-resume is decidable"
            )));
        }
        if let Some(k) = &idempotency_key {
            if !keys.insert(k.clone()) {
                return Err(usage(format!(
                    "duplicate idempotencyKey across tasks (task {id}); one key, one effect"
                )));
            }
        }
        let steps = obj
            .get("steps")
            .and_then(Value::as_array)
            .filter(|s| !s.is_empty() && s.len() <= MAX_STEPS_PER_TASK)
            .ok_or_else(|| {
                usage(format!(
                    "task {id}: steps must be an array of 1..=1000 step objects"
                ))
            })?
            .clone();
        for (sidx, step) in steps.iter().enumerate() {
            let sobj = step
                .as_object()
                .ok_or_else(|| usage(format!("task {id} step {} must be an object", sidx + 1)))?;
            let op = sobj
                .get("op")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 64)
                .ok_or_else(|| {
                    usage(format!(
                        "task {id} step {} requires a non-empty op",
                        sidx + 1
                    ))
                })?;
            if matches!(
                op.to_ascii_lowercase().as_str(),
                "replay" | "parallel" | "exit" | "quit"
            ) {
                return Err(usage(format!(
                    "task {id} step {}: op {op} is not allowed inside a parallel task",
                    sidx + 1
                )));
            }
            if let Some(url) = sobj.get("url").and_then(Value::as_str) {
                if url.contains("://") {
                    match url_origin(url) {
                        Some(o) if o == origin => {}
                        _ => {
                            return Err(usage(format!(
                            "task {id} step {}: url origin does not match declared origin {origin}",
                            sidx + 1
                        )))
                        }
                    }
                }
            }
            if sobj.contains_key("secretRef") {
                if !op.eq_ignore_ascii_case("fill") {
                    return Err(usage(format!(
                        "task {id} step {}: secretRef is only valid on fill steps",
                        sidx + 1
                    )));
                }
                let secret_id = sobj
                    .get("secretRef")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| PErr {
                        code: "SECRET_ID_INVALID",
                        msg: format!(
                            "task {id} step {}: secretRef must be a non-empty string",
                            sidx + 1
                        ),
                        exit: 2,
                    })?;
                if crate::secret::validate_secret_id(secret_id).is_err() {
                    return Err(PErr {
                        code: "SECRET_ID_INVALID",
                        msg: format!(
                            "task {id} step {}: secretRef must match [a-z0-9-]{{1,64}}",
                            sidx + 1
                        ),
                        exit: 2,
                    });
                }
                let has_value = sobj.get("value").map(|v| !v.is_null()).unwrap_or(false);
                if has_value {
                    return Err(usage(format!(
                        "task {id} step {}: fill takes either \"value\" or \"secretRef\", not both",
                        sidx + 1
                    )));
                }
            }
            if serde_json::to_string(step)
                .map(|s| s.len())
                .unwrap_or(usize::MAX)
                > 900_000
            {
                return Err(usage(format!(
                    "task {id} step {} exceeds size limit",
                    sidx + 1
                )));
            }
        }
        let timeout_ms = match obj.get("timeoutMs") {
            None => None,
            Some(v) => {
                let n = v
                    .as_u64()
                    .filter(|n| (100..=3_600_000).contains(n))
                    .ok_or_else(|| {
                        usage(format!(
                            "task {id}: timeoutMs must be an integer in 100..=3600000"
                        ))
                    })?;
                Some(n)
            }
        };
        let depends_on = match obj.get("dependsOn") {
            None => Vec::new(),
            Some(Value::Array(items)) if items.len() <= 64 => {
                let mut deps = Vec::new();
                let mut seen_dep: HashSet<String> = HashSet::new();
                for item in items {
                    let dep = item.as_str().filter(|s| valid_id(s)).ok_or_else(|| {
                        usage(format!("task {id}: dependsOn entries must be task ids"))
                    })?;
                    if dep == id {
                        return Err(usage(format!("task {id} cannot depend on itself")));
                    }
                    if !seen_dep.insert(dep.to_string()) {
                        return Err(usage(format!("task {id}: duplicate dependsOn entry {dep}")));
                    }
                    deps.push(dep.to_string());
                }
                deps
            }
            _ => {
                return Err(usage(format!(
                    "task {id}: dependsOn must be an array of at most 64 ids"
                )))
            }
        };
        tasks.push(Task {
            seq: tasks.len(),
            id,
            origin,
            idempotency_key,
            effect,
            steps,
            timeout_ms,
            depends_on,
        });
        if tasks.len() > cfg.max_tasks {
            return Err(usage(format!(
                "task count exceeds --max-tasks {}",
                cfg.max_tasks
            )));
        }
    }
    // Dependencies must exist and be acyclic (forward refs legal).
    let id_set: HashSet<&str> = tasks.iter().map(|t| t.id.as_str()).collect();
    for t in &tasks {
        for dep in &t.depends_on {
            if !id_set.contains(dep.as_str()) {
                return Err(usage(format!(
                    "task {} depends on unknown task {dep}",
                    t.id
                )));
            }
        }
    }
    let by_id: HashMap<&str, &Task> = tasks.iter().map(|t| (t.id.as_str(), t)).collect();
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        Visiting,
        Done,
    }
    fn visit<'a>(
        id: &'a str,
        by_id: &HashMap<&'a str, &'a Task>,
        marks: &mut HashMap<&'a str, Mark>,
    ) -> bool {
        match marks.get(id) {
            Some(Mark::Done) => return true,
            Some(Mark::Visiting) => return false,
            None => {}
        }
        marks.insert(id, Mark::Visiting);
        for dep in &by_id[id].depends_on {
            if !visit(dep.as_str(), by_id, marks) {
                return false;
            }
        }
        marks.insert(id, Mark::Done);
        true
    }
    let mut marks: HashMap<&str, Mark> = HashMap::new();
    for t in &tasks {
        if !visit(t.id.as_str(), &by_id, &mut marks) {
            return Err(usage("dependsOn graph has a cycle"));
        }
    }
    Ok(tasks)
}

// ---------------------------------------------------------------- hashing

fn sha256_hex(data: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, data);
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn canonical_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .iter()
                .map(|k| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(k).unwrap_or_default(),
                        canonical_json(&map[*k])
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", parts.join(","))
        }
        other => serde_json::to_string(other).unwrap_or_else(|_| "null".to_string()),
    }
}

fn spec_hash(tasks: &[Task]) -> String {
    let spec = Value::Array(
        tasks
            .iter()
            .map(|t| {
                json!({
                    "id": t.id,
                    "origin": t.origin,
                    "effect": t.effect.as_str(),
                    "idempotencyKey": t.idempotency_key,
                    "steps": t.steps,
                    "timeoutMs": t.timeout_ms,
                    "dependsOn": t.depends_on,
                })
            })
            .collect(),
    );
    sha256_hex(canonical_json(&spec).as_bytes())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------- gate (agent47)

/// Approved bundle resolved in the parent, provisioned verbatim
/// (latest snapshot only, spent totals preserved) into each
/// worker's isolated NEXUS_HOME. Workers never see the parent
/// store or any other bundle.
#[derive(Debug, Clone)]
struct WorkerGate {
    bundle_id: String,
    bundle: crate::bundle::Bundle,
}

fn origin_parts(origin: &str) -> Option<(String, String, u16)> {
    let url = url::Url::parse(origin).ok()?;
    let host = url.host_str()?.to_ascii_lowercase();
    let port = url.port_or_known_default()?;
    Some((url.scheme().to_string(), host, port))
}

/// Canonical step op for bundle authorization (engine aliases).
fn canonical_op(op: &str) -> &str {
    match op {
        "open" | "goto" => "navigate",
        "scan" => "discover",
        other => other,
    }
}

/// Agent47 default-safe gate decision, made before any spawn:
/// - no browser steps (ping/latency only): no gate needed;
/// - `--allow-ungated`: explicit opt-out, loud stderr warning;
/// - `--bundle <id>`: bundle must exist in the parent store, be
///   approved and unexpired, carry no budget/spend/pay (worker
///   copies cannot debit a shared envelope), and authorize every
///   browser step of every task at its exact task origin;
/// - otherwise refuse (BUNDLE_REQUIRED). This is the Dream-100
///   foreign-hit leak closed at the CLI: ungated parallel
///   browsing is no longer the silent default.
fn resolve_gate(tasks: &[Task], cfg: &Config) -> Result<Option<WorkerGate>, PErr> {
    if !tasks.iter().any(needs_browser) {
        return Ok(None);
    }
    if cfg.allow_ungated {
        eprintln!(
            "WARNING: nexus parallel --allow-ungated: browser workers run WITHOUT a permission bundle;              egress/landing/action gates are OFF and pages may contact foreign origins.              Use --bundle <id> for gated parallel runs."
        );
        return Ok(None);
    }
    let Some(id) = &cfg.bundle else {
        return Err(PErr {
            code: "BUNDLE_REQUIRED",
            msg: "parallel browser tasks require an approved permission bundle (--bundle <id>);                   pass --allow-ungated only if you explicitly accept ungated egress"
                .to_string(),
            exit: 2,
        });
    };
    let path = crate::bundle::bundles_path();
    crate::human_approval::bundle_request::take_if_signed(&path, id);
    let bundles = crate::bundle::load_bundles(&path).map_err(|code| PErr {
        // BUNDLE-IO-01: surface the store I/O kind (e.g.
        // BUNDLE_IO_STORAGE_FULL) instead of masking it as
        // corruption; unknown strings still fail closed.
        code: crate::bundle::static_bundle_error_code(&code),
        msg: format!("permission bundle store unavailable ({code}); refusing to spawn workers"),
        exit: 2,
    })?;
    let Some(bundle) = bundles.into_iter().find(|b| &b.id == id) else {
        return Err(PErr {
            code: "BUNDLE_NOT_FOUND",
            msg: format!("permission bundle {id} not found in parent store"),
            exit: 2,
        });
    };
    let now = crate::bundle::now_unix();
    if bundle.approved_unix.is_none() {
        return Err(PErr {
            code: "BUNDLE_NOT_APPROVED",
            msg: format!("permission bundle {id} is not approved"),
            exit: 2,
        });
    }
    if bundle.manifest.expires_unix <= now {
        return Err(PErr {
            code: "BUNDLE_EXPIRED",
            msg: format!("permission bundle {id} has expired"),
            exit: 2,
        });
    }
    let has_budget = bundle.manifest.total_budget_minor() > 0
        || bundle.manifest.chunks.iter().any(|c| {
            c.budget_minor.is_some() || c.actions.iter().any(|a| a == "spend" || a == "pay")
        });
    if has_budget {
        return Err(PErr {
            code: "PARALLEL_BUNDLE_BUDGET_FORBIDDEN",
            msg: "parallel refuses budget/spend/pay bundles: each worker gets an isolated store copy,                   so debits could not bind one shared envelope and the cap would multiply per worker"
                .to_string(),
            exit: 2,
        });
    }
    let has_observe_fields = bundle
        .manifest
        .chunks
        .iter()
        .any(|c| c.observe_fields.is_some());
    if has_observe_fields {
        return Err(PErr {
            code: "PARALLEL_BUNDLE_BUDGET_FORBIDDEN",
            msg: "parallel refuses observeFields bundles: each worker gets an isolated store copy, so cumulative observe/byte budgets could not bind one shared envelope and would multiply per worker"
                .to_string(),
            exit: 2,
        });
    }
    for task in tasks {
        if !needs_browser(task) {
            continue;
        }
        let Some((scheme, host, port)) = origin_parts(&task.origin) else {
            return Err(usage(format!("task {}: origin is not parseable", task.id)));
        };
        for (idx, step) in task.steps.iter().enumerate() {
            let raw_op = step.get("op").and_then(Value::as_str).unwrap_or("").trim();
            if matches!(raw_op, "ping" | "latency") {
                continue;
            }
            let op = canonical_op(raw_op);
            if matches!(op, "spend" | "pay" | "pay_preview" | "pay_reconcile") {
                return Err(PErr {
                    code: "PARALLEL_BUNDLE_BUDGET_FORBIDDEN",
                    msg: format!(
                        "task {} step {}: spend/pay steps are refused in parallel (shared-envelope debit is not decidable across worker copies)",
                        task.id,
                        idx + 1
                    ),
                    exit: 2,
                });
            }
            if let Err(code) = bundle.authorize_origin(op, &scheme, &host, port, now) {
                return Err(PErr {
                    code: "BUNDLE_NOT_ALLOWED",
                    msg: format!(
                        "task {} step {}: op {op} at {} is outside bundle {id} ({code});                          declare the exact origin (e.g. {}) and action, re-approve, then rerun",
                        task.id,
                        idx + 1,
                        task.origin,
                        task.origin
                    ),
                    exit: 2,
                });
            }
        }
    }
    Ok(Some(WorkerGate {
        bundle_id: id.clone(),
        bundle,
    }))
}

// ---------------------------------------------------------------- secrets

/// Resolved secret held only in parent memory for provisioning into
/// the isolated worker home of a task that explicitly declares it.
/// Custom Debug guarantees the value never reaches logs/panics.
#[derive(Clone)]
struct ResolvedSecret {
    id: String,
    host: String,
    value: String,
}

impl std::fmt::Debug for ResolvedSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedSecret")
            .field("id", &self.id)
            .field("host", &self.host)
            .field("value", &"[REDACTED]")
            .finish()
    }
}

fn static_secret_code(code: &str) -> &'static str {
    match code {
        "SECRET_NOT_FOUND" => "SECRET_NOT_FOUND",
        "SECRET_HOST_MISMATCH" => "SECRET_HOST_MISMATCH",
        "SECRET_ID_INVALID" => "SECRET_ID_INVALID",
        "SECRET_HOST_INVALID" => "SECRET_HOST_INVALID",
        "SECRET_VALUE_TOO_SHORT" => "SECRET_VALUE_TOO_SHORT",
        "SECRET_VALUE_EMPTY" => "SECRET_VALUE_EMPTY",
        _ => "SECRET_STORE_CORRUPT",
    }
}

/// Load every value in the parent secret vault into the engine's
/// all-encodings redaction registry. Fail-closed on any corrupt or
/// unreadable vault (SECRET_STORE_CORRUPT) before spawning anything.
fn load_redaction_registry(secrets_dir: &Path) -> Result<crate::engine::SecretRegistry, PErr> {
    let values = crate::secret::values_for_redaction(secrets_dir).map_err(|_| PErr {
        code: "SECRET_STORE_CORRUPT",
        msg: "secret vault unreadable; refusing to run without redaction".to_string(),
        exit: 2,
    })?;
    let mut reg = crate::engine::SecretRegistry::new();
    for value in &values {
        // Values under 4 chars are refused at fill; match engine
        // behavior by skipping them for redaction.
        let _ = reg.register(value);
    }
    Ok(reg)
}

/// Validate and resolve every `secretRef` declared by `tasks`
/// against the parent vault BEFORE spawning anything or creating
/// a journal. Missing, mismatched, invalid, short, or corrupt
/// entries refuse cleanly without ever emitting a secret value.
fn resolve_secrets(
    tasks: &[Task],
    secrets_dir: &Path,
) -> Result<HashMap<String, ResolvedSecret>, PErr> {
    let mut resolved: HashMap<String, ResolvedSecret> = HashMap::new();
    for task in tasks {
        let refs = task.secret_refs();
        if refs.is_empty() {
            continue;
        }
        let Some((_scheme, host, _port)) = origin_parts(&task.origin) else {
            return Err(usage(format!("task {}: origin is not parseable", task.id)));
        };
        for id in refs {
            let value = crate::secret::get_for_fill(secrets_dir, &id, &host).map_err(|code| {
                let scode = static_secret_code(&code);
                PErr {
                    code: scode,
                    msg: format!("task {}: secretRef \"{id}\" refused ({scode})", task.id),
                    exit: 2,
                }
            })?;
            if value.chars().count() < 4 {
                return Err(PErr {
                    code: "SECRET_VALUE_TOO_SHORT",
                    msg: format!(
                        "task {}: secretRef \"{id}\" value must be at least 4 characters",
                        task.id
                    ),
                    exit: 2,
                });
            }
            resolved
                .entry(id.clone())
                .or_insert_with(|| ResolvedSecret {
                    id,
                    host: host.clone(),
                    value,
                });
        }
    }
    Ok(resolved)
}

/// Return ONLY the secrets declared by this task.
fn task_secrets(task: &Task, resolved: &HashMap<String, ResolvedSecret>) -> Vec<ResolvedSecret> {
    task.secret_refs()
        .into_iter()
        .filter_map(|id| resolved.get(&id).cloned())
        .collect()
}

// ---------------------------------------------------------------- journal

#[derive(Debug, Clone, PartialEq)]
enum TaskJournalState {
    Planned,
    Dispatched {
        attempt: u64,
        dispatch_seq: u64,
    },
    Terminal {
        status: String,
        output_hash: Option<String>,
    },
}

#[derive(Debug)]
struct JournalState {
    run_id: String,
    spec_hash: String,
    task_ids: Vec<String>,
    states: HashMap<String, TaskJournalState>,
    max_dispatch_seq: Option<u64>,
    seq: u64,
    prev_hash: String,
    valid_len: u64,
    torn_tail: bool,
}

struct Journal {
    file: File,
    run_id: String,
    spec_hash: String,
    seq: u64,
    prev_hash: String,
}

fn fsync_dir(path: &Path) {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            if let Ok(dir) = File::open(parent) {
                let _ = dir.sync_all();
            }
        }
    }
}

fn flock_exclusive(file: &File) -> Result<(), PErr> {
    use std::os::unix::io::AsRawFd;
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        return Err(runtime(
            "JOURNAL_LOCKED",
            "another parallel run holds this journal; refusing a second writer",
        ));
    }
    Ok(())
}

impl Journal {
    /// Append one hash-chained record and fsync before returning.
    /// Callers rely on this ordering: dispatched is durable before
    /// steps are sent; terminal is durable before output is emitted.
    fn append(&mut self, event: &str, mut fields: Map<String, Value>) -> Result<(), PErr> {
        self.seq += 1;
        fields.insert("v".to_string(), json!(1));
        fields.insert("seq".to_string(), json!(self.seq));
        fields.insert("runId".to_string(), json!(self.run_id));
        fields.insert("specHash".to_string(), json!(self.spec_hash));
        fields.insert("tsMs".to_string(), json!(now_ms()));
        fields.insert("event".to_string(), json!(event));
        fields.insert("prevHash".to_string(), json!(self.prev_hash));
        let record = Value::Object(fields);
        let hash = sha256_hex(canonical_json(&record).as_bytes());
        let mut obj = record.as_object().cloned().unwrap_or_default();
        obj.insert("recordHash".to_string(), json!(hash));
        let line = serde_json::to_string(&Value::Object(obj))
            .map_err(|_| runtime("JOURNAL_IO", "failed to serialize journal record"))?;
        self.file
            .write_all(line.as_bytes())
            .and_then(|_| self.file.write_all(b"\n"))
            .and_then(|_| self.file.sync_all())
            .map_err(|e| runtime("JOURNAL_IO", format!("journal append failed: {e}")))?;
        self.prev_hash = hash;
        Ok(())
    }

    fn create(path: &Path, spec: &str, tasks: &[Task], cfg: &Config) -> Result<Journal, PErr> {
        if let Ok(md) = std::fs::symlink_metadata(path) {
            if md.file_type().is_symlink() {
                return Err(runtime(
                    "JOURNAL_SYMLINK",
                    "journal path is a symlink; refusing",
                ));
            }
            return Err(runtime(
                "JOURNAL_EXISTS",
                "journal already exists; use resume to continue it or choose a new path",
            ));
        }
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| runtime("JOURNAL_IO", format!("cannot create journal: {e}")))?;
        flock_exclusive(&file)?;
        fsync_dir(path);
        let run_id = sha256_hex(format!("{spec}:{}:{}", std::process::id(), now_ms()).as_bytes())
            [..16]
            .to_string();
        let mut journal = Journal {
            file,
            run_id,
            spec_hash: spec.to_string(),
            seq: 0,
            prev_hash: "0".repeat(64),
        };
        let mut fields = Map::new();
        fields.insert("jobs".to_string(), json!(cfg.jobs));
        fields.insert("perOrigin".to_string(), json!(cfg.per_origin));
        fields.insert("timeoutMs".to_string(), json!(cfg.timeout_ms));
        fields.insert("bundleId".to_string(), json!(cfg.bundle));
        fields.insert("allowUngated".to_string(), json!(cfg.allow_ungated));
        fields.insert(
            "tasks".to_string(),
            Value::Array(
                tasks
                    .iter()
                    .map(|t| {
                        json!({
                            "id": t.id,
                            "origin": t.origin,
                            "effect": t.effect.as_str(),
                            "idempotencyKey": t.idempotency_key,
                        })
                    })
                    .collect(),
            ),
        );
        journal.append("run_started", fields)?;
        Ok(journal)
    }

    fn open_existing(path: &Path, state: &JournalState) -> Result<Journal, PErr> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| runtime("JOURNAL_IO", format!("cannot open journal: {e}")))?;
        flock_exclusive(&file)?;
        if state.torn_tail {
            // A torn tail was never fsync-acknowledged, so the effect
            // it described never started (dispatch happens only after
            // append returns). Truncate it before appending anew.
            file.set_len(state.valid_len)
                .and_then(|_| file.sync_all())
                .map_err(|e| runtime("JOURNAL_IO", format!("journal truncate failed: {e}")))?;
        }
        use std::io::Seek;
        file.seek(io::SeekFrom::End(0))
            .map_err(|e| runtime("JOURNAL_IO", format!("journal seek failed: {e}")))?;
        Ok(Journal {
            file,
            run_id: state.run_id.clone(),
            spec_hash: state.spec_hash.clone(),
            seq: state.seq,
            prev_hash: state.prev_hash.clone(),
        })
    }
}

/// Replay and verify a journal. Hash chain, sequence and state
/// transitions are all checked; any corruption fails closed.
fn replay_journal(path: &Path) -> Result<JournalState, PErr> {
    if let Ok(md) = std::fs::symlink_metadata(path) {
        if md.file_type().is_symlink() {
            return Err(runtime(
                "JOURNAL_SYMLINK",
                "journal path is a symlink; refusing",
            ));
        }
    }
    let content = std::fs::read(path)
        .map_err(|e| runtime("JOURNAL_IO", format!("cannot read journal: {e}")))?;
    if content.is_empty() {
        return Err(runtime("JOURNAL_CORRUPT", "journal is empty"));
    }
    let text = String::from_utf8(content)
        .map_err(|_| runtime("JOURNAL_CORRUPT", "journal is not UTF-8"))?;
    let torn_tail = !text.ends_with('\n');
    let complete = if torn_tail {
        match text.rfind('\n') {
            Some(idx) => &text[..=idx],
            None => "",
        }
    } else {
        &text[..]
    };
    if complete.is_empty() {
        return Err(runtime(
            "JOURNAL_CORRUPT",
            "journal has no complete records",
        ));
    }
    let corrupt = |msg: &str| runtime("JOURNAL_CORRUPT", msg.to_string());
    let mut state = JournalState {
        run_id: String::new(),
        spec_hash: String::new(),
        task_ids: Vec::new(),
        states: HashMap::new(),
        max_dispatch_seq: None,
        seq: 0,
        prev_hash: "0".repeat(64),
        valid_len: complete.len() as u64,
        torn_tail,
    };
    for (idx, line) in complete.lines().enumerate() {
        let record: Value =
            serde_json::from_str(line).map_err(|_| corrupt("journal record is not valid JSON"))?;
        let obj = record
            .as_object()
            .ok_or_else(|| corrupt("journal record is not an object"))?;
        let record_hash = obj
            .get("recordHash")
            .and_then(Value::as_str)
            .ok_or_else(|| corrupt("journal record missing recordHash"))?
            .to_string();
        let mut unsigned = obj.clone();
        unsigned.remove("recordHash");
        if sha256_hex(canonical_json(&Value::Object(unsigned)).as_bytes()) != record_hash {
            return Err(corrupt(
                "journal hash chain broken (tampered or torn record)",
            ));
        }
        if obj.get("prevHash").and_then(Value::as_str) != Some(state.prev_hash.as_str()) {
            return Err(corrupt("journal prevHash chain broken"));
        }
        let seq = obj
            .get("seq")
            .and_then(Value::as_u64)
            .ok_or_else(|| corrupt("journal record missing seq"))?;
        if seq != state.seq + 1 {
            return Err(corrupt("journal sequence gap"));
        }
        state.seq = seq;
        state.prev_hash = record_hash;
        let event = obj.get("event").and_then(Value::as_str).unwrap_or("");
        if idx == 0 {
            if event != "run_started" {
                return Err(corrupt("journal does not start with run_started"));
            }
            state.run_id = obj
                .get("runId")
                .and_then(Value::as_str)
                .ok_or_else(|| corrupt("run_started missing runId"))?
                .to_string();
            state.spec_hash = obj
                .get("specHash")
                .and_then(Value::as_str)
                .ok_or_else(|| corrupt("run_started missing specHash"))?
                .to_string();
            let tasks = obj
                .get("tasks")
                .and_then(Value::as_array)
                .ok_or_else(|| corrupt("run_started missing tasks"))?;
            for t in tasks {
                let id = t
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| corrupt("run_started task missing id"))?
                    .to_string();
                if state
                    .states
                    .insert(id.clone(), TaskJournalState::Planned)
                    .is_some()
                {
                    return Err(corrupt("run_started has duplicate task id"));
                }
                state.task_ids.push(id);
            }
            continue;
        }
        if obj.get("runId").and_then(Value::as_str) != Some(state.run_id.as_str())
            || obj.get("specHash").and_then(Value::as_str) != Some(state.spec_hash.as_str())
        {
            return Err(corrupt("journal record runId/specHash mismatch"));
        }
        let task_id = obj
            .get("taskId")
            .and_then(Value::as_str)
            .ok_or_else(|| corrupt("journal record missing taskId"))?
            .to_string();
        let current = state
            .states
            .get(&task_id)
            .cloned()
            .ok_or_else(|| corrupt("journal record for unknown task"))?;
        match event {
            "dispatched" => {
                if current != TaskJournalState::Planned {
                    return Err(corrupt("dispatched after non-planned state"));
                }
                let attempt = obj.get("attempt").and_then(Value::as_u64).unwrap_or(1);
                let dispatch_seq = obj.get("dispatchSeq").and_then(Value::as_u64).unwrap_or(0);
                state.max_dispatch_seq = Some(
                    state
                        .max_dispatch_seq
                        .map(|m| m.max(dispatch_seq))
                        .unwrap_or(dispatch_seq),
                );
                state.states.insert(
                    task_id,
                    TaskJournalState::Dispatched {
                        attempt,
                        dispatch_seq,
                    },
                );
            }
            "terminal" => {
                if matches!(current, TaskJournalState::Terminal { .. }) {
                    return Err(corrupt("duplicate terminal record"));
                }
                let status = obj
                    .get("status")
                    .and_then(Value::as_str)
                    .ok_or_else(|| corrupt("terminal record missing status"))?
                    .to_string();
                if !matches!(
                    status.as_str(),
                    "succeeded"
                        | "failed"
                        | "timed_out"
                        | "cancelled"
                        | "skipped_dependency"
                        | "unknown"
                ) {
                    return Err(corrupt("terminal record has unknown status"));
                }
                let output_hash = obj
                    .get("outputHash")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                state.states.insert(
                    task_id,
                    TaskJournalState::Terminal {
                        status,
                        output_hash,
                    },
                );
            }
            _ => return Err(corrupt("journal record has unknown event")),
        }
    }
    Ok(state)
}

#[derive(Debug, Default, Clone)]
struct Counts {
    total: usize,
    succeeded: usize,
    failed: usize,
    timed_out: usize,
    cancelled: usize,
    skipped_dependency: usize,
    unknown: usize,
    dispatched: usize,
    planned: usize,
}

impl Counts {
    fn add_status(&mut self, status: &str) {
        match status {
            "succeeded" => self.succeeded += 1,
            "failed" => self.failed += 1,
            "timed_out" => self.timed_out += 1,
            "cancelled" => self.cancelled += 1,
            "skipped_dependency" => self.skipped_dependency += 1,
            "unknown" => self.unknown += 1,
            "dispatched" => self.dispatched += 1,
            _ => self.planned += 1,
        }
    }
    fn all_succeeded(&self) -> bool {
        self.total > 0 && self.succeeded == self.total
    }
    fn to_json(&self) -> Value {
        json!({
            "total": self.total,
            "succeeded": self.succeeded,
            "failed": self.failed,
            "timedOut": self.timed_out,
            "cancelled": self.cancelled,
            "skippedDependency": self.skipped_dependency,
            "unknown": self.unknown,
            "dispatched": self.dispatched,
            "planned": self.planned,
        })
    }
}

// ---------------------------------------------------------------- workers

enum LineEvent {
    Line(String),
    Oversize,
    Eof,
}

struct Worker {
    id: u64,
    pid: u32,
    child: Child,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<LineEvent>,
    dir: PathBuf,
    /// Agent47: exact task origin this worker is pinned to
    /// (`--bundle-origin`); `None` only for ungated/non-browser.
    pin: Option<String>,
    /// WORKER-REUSE-01: true if this worker was ever provisioned
    /// with task secrets. Such a worker is never reused: its home
    /// holds credential material for one task only.
    has_secrets: bool,
    /// Tasks this worker has already served (0 = fresh spawn).
    tasks_served: u64,
}

static POOL_COUNTER: AtomicU64 = AtomicU64::new(0);

fn make_private_dir(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
}

/// Pool-root bases, preference order mein. Short root /tmp ke
/// neeche: Chrome unix-socket paths worker TMPDIR ke andar
/// 108-byte sun_path limit se bahut neeche rehte hain (lane 08).
/// BUNDLE-IO-02: /tmp full/read-only ho toh operator ka TMPDIR
/// fallback hai, lekin sirf bounded shape mein — absolute,
/// `..` bina, 40 byte tak — taaki sun_path budget bache aur
/// relative/ajeeb env value pool ko kahin aur na le jaaye.
/// TMPDIR operator ka apna env hai (std::env::temp_dir bhi wahi
/// padhta hai); root phir bhi create_dir + 0700 private banta hai.
fn pool_bases_from(tmpdir: Option<&str>) -> Vec<PathBuf> {
    let mut bases = vec![PathBuf::from("/tmp")];
    if let Some(raw) = tmpdir {
        let candidate = PathBuf::from(raw);
        let bounded = candidate.is_absolute()
            && candidate != Path::new("/")
            && candidate.as_os_str().len() <= 40
            && !candidate
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir));
        if bounded && !bases.contains(&candidate) {
            bases.push(candidate);
        }
    }
    bases
}

fn make_pool_root_from(bases: &[PathBuf]) -> Result<PathBuf, PErr> {
    let mut last_err: Option<io::Error> = None;
    for base in bases {
        for _ in 0..100 {
            let n = POOL_COUNTER.fetch_add(1, Ordering::Relaxed);
            let root = base.join(format!("nxp{}-{}", std::process::id(), n));
            match std::fs::create_dir(&root) {
                Ok(()) => {
                    match std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)) {
                        Ok(()) => return Ok(root),
                        Err(e) => {
                            let _ = std::fs::remove_dir(&root);
                            last_err = Some(e);
                            break;
                        }
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    last_err = Some(e);
                    break;
                }
            }
        }
    }
    match last_err {
        Some(e) => Err(runtime(
            "WORKER_SPAWN_FAILED",
            format!("pool root create: {e}"),
        )),
        None => Err(runtime("WORKER_SPAWN_FAILED", "cannot allocate pool root")),
    }
}

fn make_pool_root() -> Result<PathBuf, PErr> {
    let tmpdir = std::env::var("TMPDIR").ok();
    make_pool_root_from(&pool_bases_from(tmpdir.as_deref()))
}

type Registry = Arc<Mutex<HashMap<u64, u32>>>;

fn spawn_worker(
    root: &Path,
    exe: &Path,
    id: u64,
    registry: &Registry,
    gate: Option<&WorkerGate>,
    pin: Option<&str>,
    secrets: &[ResolvedSecret],
) -> Result<Worker, PErr> {
    let dir = root.join(format!("w{id}"));
    let home = dir.join("h");
    let nexus_home = dir.join("n");
    let tmp = dir.join("t");
    let profile_root = dir.join("p");
    let xdg_config = dir.join("xc");
    let xdg_cache = dir.join("xa");
    let xdg_data = dir.join("xd");
    let xdg_runtime = dir.join("xr");
    for d in [
        &dir,
        &home,
        &nexus_home,
        &tmp,
        &profile_root,
        &xdg_config,
        &xdg_cache,
        &xdg_data,
        &xdg_runtime,
    ] {
        make_private_dir(d)
            .map_err(|e| runtime("WORKER_SPAWN_FAILED", format!("worker dir create: {e}")))?;
    }
    // Agent47: provision the approved bundle into the isolated
    // worker home BEFORE spawn. Only this bundle's latest
    // snapshot (spent totals preserved, never reset), written
    // through the same 0600 append path the store itself uses.
    // The parent store is never shared, symlinked or mounted.
    if let Some(gate) = gate {
        let store = nexus_home.join("bundles.jsonl");
        if let Err(code) = crate::bundle::append_bundle(&store, &gate.bundle) {
            let _ = std::fs::remove_dir_all(&dir);
            // BUNDLE-IO-01: `code` now names the I/O kind (e.g.
            // BUNDLE_IO_STORAGE_FULL on a full pool filesystem)
            // instead of hiding it behind BUNDLE_CORRUPT.
            let hint = match code.as_str() {
                "BUNDLE_IO_STORAGE_FULL" | "BUNDLE_IO_QUOTA_EXCEEDED" => {
                    "; free space on the worker pool filesystem, then retry"
                }
                _ => "",
            };
            return Err(runtime(
                "WORKER_SPAWN_FAILED",
                format!("worker bundle provision failed ({code}){hint}"),
            ));
        }
    }
    // SECRET-PARALLEL: provision ONLY the secrets this task
    // declares into the isolated worker home (0700 dir, 0600 file,
    // no symlink following). Never via argv, env, stdout, journal
    // or logs.
    if !secrets.is_empty() {
        let worker_secrets = nexus_home.join("secrets");
        if let Err(e) = make_private_dir(&worker_secrets) {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(runtime(
                "WORKER_SPAWN_FAILED",
                format!("worker secrets dir create: {e}"),
            ));
        }
        for s in secrets {
            if let Err(code) =
                crate::secret::put_secret(&worker_secrets, &s.id, &s.host, "", &s.value)
            {
                let _ = std::fs::remove_dir_all(&worker_secrets);
                let _ = std::fs::remove_dir_all(&dir);
                return Err(runtime(
                    static_secret_code(&code),
                    format!("worker secret provision failed ({code})"),
                ));
            }
        }
    }
    let mut cmd = Command::new(exe);
    cmd.args(["--jsonl", "--prelaunch"]); // never --profile (lane 33)
    if let Some(gate) = gate {
        let pin = match pin {
            Some(p) => p,
            None => {
                let _ = std::fs::remove_dir_all(nexus_home.join("secrets"));
                let _ = std::fs::remove_dir_all(&dir);
                return Err(runtime(
                    "WORKER_SPAWN_FAILED",
                    "gated worker requires an exact task-origin pin",
                ));
            }
        };
        cmd.args(["--bundle", &gate.bundle_id, "--bundle-origin", pin]);
    }
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &home)
        .env("NEXUS_HOME", &nexus_home)
        .env("TMPDIR", &tmp)
        .env("NEXUS_PROFILE_ROOT", &profile_root)
        .env("XDG_CONFIG_HOME", &xdg_config)
        .env("XDG_CACHE_HOME", &xdg_cache)
        .env("XDG_DATA_HOME", &xdg_data)
        .env("XDG_RUNTIME_DIR", &xdg_runtime)
        .env("LANG", "C.UTF-8")
        .env("NEXUS_PARALLEL_WORKER_ID", id.to_string())
        .current_dir(&home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Chrome discovery override is the one parent variable allowed
    // through; it names a binary, it carries no authority or secret.
    if let Ok(chrome) = std::env::var("NEXUS_CHROME_PATH") {
        if !chrome.is_empty() {
            cmd.env("NEXUS_CHROME_PATH", chrome);
        }
    }
    let parent_pid = std::process::id() as libc::pid_t;
    unsafe {
        cmd.pre_exec(move || {
            // Own process group so timeout/cancel kills the worker
            // tree; PDEATHSIG so a dead scheduler never orphans it.
            // Chrome itself gets PDEATHSIG from the worker (cdp.rs).
            if libc::setpgid(0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != parent_pid {
                libc::_exit(1);
            }
            Ok(())
        });
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_dir_all(nexus_home.join("secrets"));
            let _ = std::fs::remove_dir_all(&dir);
            return Err(runtime("WORKER_SPAWN_FAILED", format!("worker spawn: {e}")));
        }
    };
    let pid = child.id();
    registry.lock().unwrap().insert(id, pid);
    let stdin = child.stdin.take();
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let (tx, rx) = mpsc::channel::<LineEvent>();
    std::thread::spawn(move || {
        let mut buf: Vec<u8> = Vec::with_capacity(8192);
        let mut chunk = [0u8; 8192];
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) => {
                    let _ = tx.send(LineEvent::Eof);
                    return;
                }
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                        let line: Vec<u8> = buf.drain(..=pos).collect();
                        if line.len() > MAX_WORKER_LINE_BYTES + 1 {
                            let _ = tx.send(LineEvent::Oversize);
                            return;
                        }
                        let text = String::from_utf8_lossy(&line).trim_end().to_string();
                        if tx.send(LineEvent::Line(text)).is_err() {
                            return;
                        }
                    }
                    if buf.len() > MAX_WORKER_LINE_BYTES {
                        let _ = tx.send(LineEvent::Oversize);
                        return;
                    }
                }
                Err(_) => {
                    let _ = tx.send(LineEvent::Eof);
                    return;
                }
            }
        }
    });
    std::thread::spawn(move || {
        // Drain stderr so a chatty worker cannot deadlock on a full
        // pipe. Contents are discarded: diagnostics stay value-free.
        let mut chunk = [0u8; 8192];
        loop {
            match stderr.read(&mut chunk) {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
        }
    });
    Ok(Worker {
        id,
        pid,
        child,
        stdin,
        lines: rx,
        dir,
        pin: pin.map(str::to_string),
        has_secrets: !secrets.is_empty(),
        tasks_served: 0,
    })
}

fn kill_group(pid: u32, signal: libc::c_int) {
    unsafe {
        libc::kill(-(pid as libc::pid_t), signal);
    }
}

/// Recycle a single-use worker: close stdin, TERM the process
/// group, KILL after grace, reap, wipe its directory.
fn recycle_worker(mut worker: Worker, registry: &Registry) {
    drop(worker.stdin.take());
    let deadline = Instant::now() + Duration::from_millis(300);
    let mut reaped = false;
    while Instant::now() < deadline {
        match worker.child.try_wait() {
            Ok(Some(_)) => {
                reaped = true;
                break;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(_) => break,
        }
    }
    if !reaped {
        kill_group(worker.pid, libc::SIGTERM);
        let deadline = Instant::now() + Duration::from_millis(700);
        while Instant::now() < deadline {
            match worker.child.try_wait() {
                Ok(Some(_)) => {
                    reaped = true;
                    break;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(_) => break,
            }
        }
    }
    if !reaped {
        kill_group(worker.pid, libc::SIGKILL);
    }
    let _ = worker.child.wait();
    registry.lock().unwrap().remove(&worker.id);
    // SECRET-PARALLEL: remove provisioned secrets first (defense
    // in depth), then wipe the entire worker directory tree.
    let worker_secrets = worker.dir.join("n").join("secrets");
    if worker_secrets.exists() {
        for attempt in 0..5 {
            match std::fs::remove_dir_all(&worker_secrets) {
                Ok(()) => break,
                Err(_) if attempt < 4 => std::thread::sleep(Duration::from_millis(20)),
                Err(_) => {}
            }
        }
    }
    // Chrome dies via PDEATHSIG when the worker dies; give it a few
    // retries to release files before wiping the worker tree.
    for attempt in 0..10 {
        match std::fs::remove_dir_all(&worker.dir) {
            Ok(()) => break,
            Err(_) if attempt < 9 => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => {}
        }
    }
}

// ---------------------------------------------------------------- executor

#[derive(Debug, Clone)]
struct Outcome {
    seq: usize,
    status: String,
    code: Option<String>,
    message: Option<String>,
    duration_ms: u64,
    steps_total: usize,
    steps_succeeded: usize,
    steps_failed: usize,
    output_hash: Option<String>,
    warm_ready: bool,
    dispatch_seq: Option<u64>,
    attempt: u64,
    skipped_duplicate: bool,
    /// Agent47: bounded scrubbed per-step results (extract
    /// values included) for `task_finished`; never journaled.
    step_results: Vec<Value>,
    step_results_truncated: bool,
    /// WORKER-REUSE-01: which worker served the task, whether it
    /// had already served an earlier task, and whether the
    /// post-task verified reset passed (worker returned to pool).
    worker_id: Option<u64>,
    worker_reused: bool,
    reset_verified: bool,
}

impl Outcome {
    fn pre_terminal(task: &Task, status: &str, output_hash: Option<String>) -> Outcome {
        Outcome {
            seq: task.seq,
            status: status.to_string(),
            code: None,
            message: None,
            duration_ms: 0,
            steps_total: task.steps.len(),
            steps_succeeded: 0,
            steps_failed: 0,
            output_hash,
            warm_ready: false,
            dispatch_seq: None,
            attempt: 1,
            skipped_duplicate: status == "succeeded",
            step_results: Vec::new(),
            step_results_truncated: false,
            worker_id: None,
            worker_reused: false,
            reset_verified: false,
        }
    }
}

/// WORKER-REUSE-01: hard cap on tasks per worker process. Bounds
/// slow accumulation (memory, profile growth, helper state) even
/// when every reset verifies; the pool respawns past the cap.
const MAX_WORKER_TASKS: u64 = 50;

/// WORKER-REUSE-01 eligibility, decided BEFORE the reset call.
/// All must hold: transport stayed clean for the whole task (no
/// timeout/crash/desync/oversize), the worker never held secrets,
/// the run is not cancelled, and the worker is under the task cap.
/// The reset reply itself is verified separately
/// (`reset_reply_verified`); eligibility alone never reuses.
fn reuse_eligible(
    has_secrets: bool,
    transport_clean: bool,
    cancelled: bool,
    tasks_served: u64,
) -> bool {
    !has_secrets && transport_clean && !cancelled && tasks_served < MAX_WORKER_TASKS
}

/// The reset reply must prove isolation, not just claim it:
/// ok + reset:true + cookiesCleared:true (engine re-reads the jar
/// empty before reporting that). A browser task whose browser is
/// somehow not running has nothing verified — refuse reuse. A
/// non-browser task with no browser running has no page state to
/// leak, so reset:true alone suffices there.
fn reset_reply_verified(reply: &Value, needs_browser: bool) -> bool {
    if reply.get("ok").and_then(Value::as_bool) != Some(true) {
        return false;
    }
    let result = reply.get("result").cloned().unwrap_or(Value::Null);
    if result.get("reset").and_then(Value::as_bool) != Some(true) {
        return false;
    }
    if result.get("cookiesCleared").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    !needs_browser && result.get("browserRunning").and_then(Value::as_bool) == Some(false)
}

enum CallError {
    Timeout,
    Crash,
    Desync(String),
    Oversize,
}

impl CallError {
    fn code(&self) -> &'static str {
        match self {
            CallError::Timeout => "WORKER_TIMEOUT",
            CallError::Crash => "WORKER_CRASH",
            CallError::Desync(_) => "PROTOCOL_DESYNC",
            CallError::Oversize => "OUTPUT_TOO_LARGE",
        }
    }
    fn message(&self) -> String {
        match self {
            CallError::Timeout => "task deadline exceeded; worker process group killed".to_string(),
            CallError::Crash => "worker exited or closed its stream mid-task".to_string(),
            CallError::Desync(m) => m.clone(),
            CallError::Oversize => "worker reply exceeded 512 KiB line cap".to_string(),
        }
    }
}

/// One correlated JSONL request/reply on a worker stream (lane 03):
/// our id, exact id match, bounded line, deadline enforced by the
/// caller-supplied instant. A mismatched reply is desync: fail
/// closed, never reuse the worker (it is single-use anyway).
fn worker_call(
    worker: &mut Worker,
    request: &Value,
    expect_op: &str,
    deadline: Instant,
) -> Result<Value, CallError> {
    let line = serde_json::to_string(request)
        .map_err(|_| CallError::Desync("request serialization failed".to_string()))?;
    let stdin = worker.stdin.as_mut().ok_or(CallError::Crash)?;
    stdin
        .write_all(line.as_bytes())
        .and_then(|_| stdin.write_all(b"\n"))
        .and_then(|_| stdin.flush())
        .map_err(|_| CallError::Crash)?;
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(CallError::Timeout);
    }
    match worker.lines.recv_timeout(remaining) {
        Ok(LineEvent::Line(text)) => {
            let reply: Value = serde_json::from_str(&text)
                .map_err(|_| CallError::Desync("worker reply is not valid JSON".to_string()))?;
            let want_id = request.get("id").and_then(Value::as_str).unwrap_or("");
            if reply.get("id").and_then(Value::as_str) != Some(want_id) {
                return Err(CallError::Desync("worker reply id mismatch".to_string()));
            }
            let ok = reply
                .get("ok")
                .and_then(Value::as_bool)
                .ok_or_else(|| CallError::Desync("worker reply missing ok".to_string()))?;
            if ok {
                // Successful replies carry the canonical op; aliases
                // (open/goto/scan/quit) canonicalize in the engine.
                let canonical = match expect_op {
                    "open" | "goto" => "navigate",
                    "scan" => "discover",
                    other => other,
                };
                if reply.get("op").and_then(Value::as_str) != Some(canonical) {
                    return Err(CallError::Desync("worker reply op mismatch".to_string()));
                }
            }
            Ok(reply)
        }
        Ok(LineEvent::Oversize) => Err(CallError::Oversize),
        Ok(LineEvent::Eof) => Err(CallError::Crash),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(CallError::Timeout),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(CallError::Crash),
    }
}

fn needs_browser(task: &Task) -> bool {
    task.steps.iter().any(|s| {
        let op = s.get("op").and_then(Value::as_str).unwrap_or("");
        !matches!(op, "ping" | "latency")
    })
}

const MAX_STEP_RESULT_BYTES: usize = 4096;
const MAX_STEP_RESULTS_BYTES: usize = 32768;

/// Agent47: recursive scrub for step results leaving the worker.
/// Engine already redacts registered secret values; this is the
/// parallel-layer belt: values under credential-looking keys
/// never reach stdout, whatever the page/extract returned.
fn scrub_step_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    let lower = k.to_ascii_lowercase();
                    // SECRET-PARALLEL: the secretRef identifier is
                    // non-sensitive metadata and allowed in
                    // stepResults; values under credential-looking
                    // keys stay scrubbed.
                    let is_ref_id = matches!(lower.as_str(), "secretref" | "secret_ref");
                    let sensitive = !is_ref_id
                        && [
                            "password",
                            "passwd",
                            "secret",
                            "token",
                            "credential",
                            "cookie",
                            "authorization",
                            "api_key",
                            "apikey",
                            "private_key",
                        ]
                        .iter()
                        .any(|needle| lower.contains(needle));
                    if sensitive {
                        (k.clone(), json!("[redacted]"))
                    } else {
                        (k.clone(), scrub_step_value(v))
                    }
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(scrub_step_value).collect()),
        other => other.clone(),
    }
}

/// Redact every known parent-vault secret (all encodings) BEFORE
/// scrubbing, serialization, hashing or truncation, then bound one
/// step result: oversize payloads become an explicit truncation
/// record with byte count + hash, never a silent cut and never an
/// unbounded stdout line.
fn bound_step_result_with(mut value: Value, redactor: &crate::engine::SecretRegistry) -> Value {
    if !redactor.is_empty() {
        redactor.redact_value(&mut value);
    }
    let scrubbed = scrub_step_value(&value);
    let serialized = serde_json::to_string(&scrubbed).unwrap_or_default();
    if serialized.len() <= MAX_STEP_RESULT_BYTES {
        scrubbed
    } else {
        json!({
            "truncated": true,
            "bytes": serialized.len(),
            "sha256": sha256_hex(serialized.as_bytes()),
        })
    }
}

#[cfg(test)]
fn bound_step_result(value: Value) -> Value {
    let empty = crate::engine::SecretRegistry::new();
    bound_step_result_with(value, &empty)
}

fn push_step_result(outcome: &mut Outcome, entry: Value, redactor: &crate::engine::SecretRegistry) {
    let entry = bound_step_result_with(entry, redactor);
    let used: usize = outcome
        .step_results
        .iter()
        .map(|v| serde_json::to_string(v).map(|s| s.len()).unwrap_or(0))
        .sum();
    let size = serde_json::to_string(&entry).map(|s| s.len()).unwrap_or(0);
    if used + size > MAX_STEP_RESULTS_BYTES {
        outcome.step_results_truncated = true;
        return;
    }
    outcome.step_results.push(entry);
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn run_task_with_warm_cap(
    worker: Worker,
    task: Task,
    timeout_ms: u64,
    dispatch_seq: u64,
    cancelled: Arc<AtomicBool>,
    registry: Registry,
    redactor: Arc<crate::engine::SecretRegistry>,
    warm_wait_cap: Duration,
) -> (Outcome, Option<Worker>) {
    run_task_core(
        worker,
        task,
        timeout_ms,
        dispatch_seq,
        cancelled,
        registry,
        redactor,
        warm_wait_cap,
        true,
    )
}

/// WARM-RESET-01: ask the worker for an isolated reset. True only
/// when the engine proves a fresh BrowserContext (or never launched
/// a browser) AND the reply shows the state it cleared
/// (`reset_reply_verified`); anything else means the worker must be
/// recycled.
fn warm_reset_isolated(worker: &mut Worker, task: &Task) -> bool {
    let req = json!({"id": format!("p:{}:reset", task.id), "op": "reset", "timeoutMs": 15000});
    match worker_call(
        worker,
        &req,
        "reset",
        Instant::now() + Duration::from_millis(16_000),
    ) {
        Ok(reply) => {
            reset_reply_isolated(&reply) && reset_reply_verified(&reply, needs_browser(task))
        }
        Err(_) => false,
    }
}

/// Only these two isolation words mean nothing of the last task is left.
fn reset_reply_isolated(reply: &Value) -> bool {
    matches!(
        reply
            .get("result")
            .and_then(|r| r.get("isolation"))
            .and_then(Value::as_str),
        Some("fresh_context" | "no_browser")
    )
}

/// Runs one task. With `reuse`, a worker whose task ended without a
/// transport error and whose reset proves isolation is handed back
/// (`Some`) instead of being recycled.
#[allow(clippy::too_many_arguments)]
fn run_task_core(
    mut worker: Worker,
    task: Task,
    timeout_ms: u64,
    dispatch_seq: u64,
    cancelled: Arc<AtomicBool>,
    registry: Registry,
    redactor: Arc<crate::engine::SecretRegistry>,
    warm_wait_cap: Duration,
    reuse: bool,
) -> (Outcome, Option<Worker>) {
    let started = Instant::now();
    let deadline = started + Duration::from_millis(timeout_ms);
    let mut outcome = Outcome {
        seq: task.seq,
        status: "failed".to_string(),
        code: None,
        message: None,
        duration_ms: 0,
        steps_total: task.steps.len(),
        steps_succeeded: 0,
        steps_failed: 0,
        output_hash: None,
        warm_ready: false,
        dispatch_seq: Some(dispatch_seq),
        attempt: 1,
        skipped_duplicate: false,
        step_results: Vec::new(),
        step_results_truncated: false,
        worker_id: Some(worker.id),
        worker_reused: worker.tasks_served > 0,
        reset_verified: false,
    };
    let mut hash_chain = "0".repeat(64);
    let mut transport_error: Option<CallError> = None;
    let mut any_step_dispatched = false;

    // Warm proof: poll ping until the prelaunched Chrome is ready
    // (bounded). A single in-flight ping is bounded by the TASK
    // deadline so a slow reply while Chrome is still launching does
    // not kill a healthy worker; warm_wait_cap only decides when to
    // stop polling and proceed to the steps.
    if needs_browser(&task) {
        let warm_deadline = std::cmp::min(deadline, Instant::now() + warm_wait_cap);
        let mut poll = 0u64;
        loop {
            poll += 1;
            let req = json!({"id": format!("p:{}:warm{poll}", task.id), "op": "ping"});
            match worker_call(&mut worker, &req, "ping", deadline) {
                Ok(reply) => {
                    let result = reply.get("result").cloned().unwrap_or(Value::Null);
                    let prelaunch = result
                        .get("prelaunch")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if prelaunch == "ready"
                        || result.get("warm").and_then(Value::as_bool) == Some(true)
                    {
                        outcome.warm_ready = true;
                        break;
                    }
                    if prelaunch == "failed" || prelaunch == "off" {
                        break;
                    }
                    if Instant::now() >= warm_deadline {
                        break;
                    }
                    let sleep_for = warm_deadline
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(50));
                    if !sleep_for.is_zero() {
                        std::thread::sleep(sleep_for);
                    }
                }
                Err(e) => {
                    // Warm-poll transport failure before any step:
                    // no effect could have been dispatched to the
                    // page, so the outcome is `failed` (not
                    // `unknown`). Still no silent retry: the
                    // terminal journal record keeps exactly-once.
                    transport_error = Some(e);
                    break;
                }
            }
        }
    }

    if transport_error.is_none() {
        for (idx, step) in task.steps.iter().enumerate() {
            let mut request = step.as_object().cloned().unwrap_or_default();
            let op = request
                .get("op")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            request.insert(
                "id".to_string(),
                json!(format!("p:{}:{}", task.id, idx + 1)),
            );
            if !request.contains_key("timeoutMs") {
                let remaining_ms = deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis() as u64;
                request.insert(
                    "timeoutMs".to_string(),
                    json!(remaining_ms.clamp(10, 60_000)),
                );
            }
            any_step_dispatched = true;
            match worker_call(&mut worker, &Value::Object(request), &op, deadline) {
                Ok(mut reply) => {
                    // SECRET-PARALLEL: redact every worker-derived
                    // string (result, error, message, details,
                    // nextStep) with the parent vault's
                    // all-encodings registry BEFORE hashing,
                    // truncation/bounding, or emitting.
                    if !redactor.is_empty() {
                        redactor.redact_value(&mut reply);
                    }
                    hash_chain =
                        sha256_hex(format!("{hash_chain}{}", canonical_json(&reply)).as_bytes());
                    let ok = reply.get("ok").and_then(Value::as_bool) == Some(true);
                    // Agent47: bounded step result (extract value
                    // included) so answer tasks can complete from
                    // parallel output alone. Error entries carry
                    // code + bounded message (+ redacted details).
                    if ok {
                        push_step_result(
                            &mut outcome,
                            json!({
                                "step": idx + 1,
                                "op": op,
                                "ok": true,
                                "result": reply.get("result").cloned().unwrap_or(Value::Null),
                            }),
                            &redactor,
                        );
                    } else {
                        let err = reply.get("error").cloned().unwrap_or(Value::Null);
                        let mut err_obj = json!({
                            "code": err.get("code").and_then(Value::as_str).unwrap_or("STEP_FAILED"),
                            "message": err.get("message").and_then(Value::as_str)
                                .map(|m| m.chars().take(512).collect::<String>())
                                .unwrap_or_default(),
                        });
                        if let Some(details) = err.get("details").filter(|d| !d.is_null()) {
                            if let Some(m) = err_obj.as_object_mut() {
                                m.insert("details".to_string(), details.clone());
                            }
                        }
                        push_step_result(
                            &mut outcome,
                            json!({
                                "step": idx + 1,
                                "op": op,
                                "ok": false,
                                "error": err_obj,
                            }),
                            &redactor,
                        );
                    }
                    if ok {
                        outcome.steps_succeeded += 1;
                    } else {
                        outcome.steps_failed += 1;
                        let err = reply.get("error").cloned().unwrap_or(Value::Null);
                        outcome.code = err
                            .get("code")
                            .and_then(Value::as_str)
                            .map(|s| s.chars().take(64).collect());
                        outcome.message = err
                            .get("message")
                            .and_then(Value::as_str)
                            .map(|s| s.chars().take(512).collect());
                        break; // stop on first failed step
                    }
                }
                Err(e) => {
                    transport_error = Some(e);
                    break;
                }
            }
        }
    }

    match transport_error {
        None => {
            outcome.status =
                if outcome.steps_failed == 0 && outcome.steps_succeeded == outcome.steps_total {
                    "succeeded".to_string()
                } else {
                    "failed".to_string()
                };
            // Known outcome. With warm reuse on and an eligible worker,
            // prove isolation with a verified reset and hand the
            // worker back (same pin only — checkout enforces that);
            // otherwise ask it to exit cleanly so Chrome closes
            // through the engine, then recycle.
            outcome.reset_verified = reuse
                && reuse_eligible(
                    worker.has_secrets,
                    true,
                    cancelled.load(Ordering::Relaxed),
                    worker.tasks_served,
                )
                && warm_reset_isolated(&mut worker, &task);
            if !outcome.reset_verified {
                let req = json!({"id": format!("p:{}:exit", task.id), "op": "exit"});
                let _ = worker_call(
                    &mut worker,
                    &req,
                    "exit",
                    Instant::now() + Duration::from_millis(2000),
                );
            }
        }
        Some(e) => {
            if !any_step_dispatched {
                // No step was ever sent to the worker, so no effect
                // can have happened. Classify as `failed` (never
                // `unknown`) and do not retry.
                outcome.status = "failed".to_string();
                outcome.code = Some(
                    match &e {
                        CallError::Timeout => "WORKER_TIMEOUT_BEFORE_DISPATCH",
                        CallError::Crash => "WORKER_CRASH_BEFORE_DISPATCH",
                        CallError::Desync(_) => "PROTOCOL_DESYNC_BEFORE_DISPATCH",
                        CallError::Oversize => "OUTPUT_TOO_LARGE_BEFORE_DISPATCH",
                    }
                    .to_string(),
                );
                outcome.message = Some(format!(
                    "{} (no step was dispatched; task not retried)",
                    e.message()
                ));
            } else {
                // Timeout/crash/desync mid-task: for a mutating task
                // the effect may or may not have applied — that is
                // UNKNOWN, never a blind retry. Read tasks get the
                // precise class.
                outcome.status = if cancelled.load(Ordering::Relaxed) && task.effect == Effect::Read
                {
                    "cancelled".to_string()
                } else if task.effect == Effect::Mutating {
                    "unknown".to_string()
                } else if matches!(e, CallError::Timeout) {
                    "timed_out".to_string()
                } else {
                    "failed".to_string()
                };
                outcome.code = Some(e.code().to_string());
                outcome.message = Some(e.message());
            }
            if outcome.steps_succeeded + outcome.steps_failed < outcome.steps_total {
                outcome.steps_failed += 1;
            }
        }
    }
    outcome.output_hash = Some(hash_chain);
    outcome.duration_ms = started.elapsed().as_millis() as u64;
    if outcome.reset_verified {
        worker.tasks_served += 1;
        (outcome, Some(worker))
    } else {
        recycle_worker(worker, &registry);
        (outcome, None)
    }
}

// ---------------------------------------------------------------- scheduler

#[derive(Clone, PartialEq)]
enum RunState {
    Pending,
    Running,
    Done(String),
}

/// Deterministic admission (lanes 02+05): a pending task may run
/// iff every dependency succeeded, a global slot is free, and its
/// origin is under cap. The scan itself is input order; a capped
/// origin is skipped, never head-of-line blocking disjoint origins.
fn admissible(
    task: &Task,
    states: &[RunState],
    seq_by_id: &HashMap<String, usize>,
    running: usize,
    jobs: usize,
    origin_running: &HashMap<String, usize>,
    per_origin: usize,
) -> bool {
    if running >= jobs {
        return false;
    }
    if origin_running.get(&task.origin).copied().unwrap_or(0) >= per_origin {
        return false;
    }
    task.depends_on.iter().all(|dep| {
        matches!(
            seq_by_id.get(dep).map(|s| &states[*s]),
            Some(RunState::Done(status)) if status == "succeeded"
        )
    })
}

/// CPU-DECOMP-01: measured 2026-12-22, one gated worker launch
/// costs ~1.89 CPU-s while a whole reused form task costs
/// ~0.30 CPU-s, so dispatch must prefer tasks an idle worker is
/// already pinned for. A task is warm iff an idle worker carries
/// its exact pin; secret tasks are never warm (fresh worker with
/// only their secrets, SECRET-PARALLEL unchanged).
fn idle_pin_match(
    idle_pins: &[Option<String>],
    want_pin: &Option<String>,
    has_secrets: bool,
) -> bool {
    !has_secrets && idle_pins.iter().any(|pin| pin == want_pin)
}

/// CPU-DECOMP-01: a cold dispatch (no idle pin match) that would
/// recycle a warm idle worker to stay within the pool bound is
/// deferred while other tasks run, when some pending task can
/// still use an idle pin. Never defers at running==0, so the
/// scheduler always makes progress; a deferred task dispatches
/// cold once no pending task matches an idle pin.
fn cold_dispatch_deferred(
    running: usize,
    idle_len: usize,
    jobs: usize,
    pending_matches_idle: bool,
) -> bool {
    running > 0 && idle_len > 0 && idle_len + running >= jobs && pending_matches_idle
}

fn emit(out: &mut impl Write, value: &Value) {
    if let Ok(line) = serde_json::to_string(value) {
        let _ = out.write_all(line.as_bytes());
        let _ = out.write_all(b"\n");
        let _ = out.flush();
    }
}

fn task_finished_json(
    run_id: &str,
    task: &Task,
    outcome: &Outcome,
    gate: Option<&WorkerGate>,
    redactor: &crate::engine::SecretRegistry,
) -> Value {
    let mut obj = Map::new();
    obj.insert("v".to_string(), json!(1));
    obj.insert("event".to_string(), json!("task_finished"));
    obj.insert("runId".to_string(), json!(run_id));
    obj.insert("taskId".to_string(), json!(task.id));
    obj.insert("inputSeq".to_string(), json!(task.seq));
    obj.insert("dispatchSeq".to_string(), json!(outcome.dispatch_seq));
    obj.insert("attempt".to_string(), json!(outcome.attempt));
    obj.insert("status".to_string(), json!(outcome.status));
    obj.insert("origin".to_string(), json!(task.origin));
    obj.insert("effect".to_string(), json!(task.effect.as_str()));
    obj.insert("idempotencyKey".to_string(), json!(task.idempotency_key));
    obj.insert("durationMs".to_string(), json!(outcome.duration_ms));
    obj.insert("stepsTotal".to_string(), json!(outcome.steps_total));
    obj.insert("stepsSucceeded".to_string(), json!(outcome.steps_succeeded));
    obj.insert("stepsFailed".to_string(), json!(outcome.steps_failed));
    obj.insert("outputHash".to_string(), json!(outcome.output_hash));
    obj.insert("warmReady".to_string(), json!(outcome.warm_ready));
    obj.insert("workerId".to_string(), json!(outcome.worker_id));
    obj.insert("workerReused".to_string(), json!(outcome.worker_reused));
    obj.insert("resetVerified".to_string(), json!(outcome.reset_verified));
    obj.insert("gated".to_string(), json!(gate.is_some()));
    obj.insert(
        "bundleId".to_string(),
        json!(gate.map(|g| g.bundle_id.clone())),
    );
    obj.insert(
        "stepResults".to_string(),
        Value::Array(outcome.step_results.clone()),
    );
    if outcome.step_results_truncated {
        obj.insert("stepResultsTruncated".to_string(), json!(true));
    }
    if outcome.skipped_duplicate {
        obj.insert("skippedDuplicate".to_string(), json!(true));
    }
    if let Some(code) = &outcome.code {
        let contract = crate::errcontract::error_contract_for(code);
        let mut err_obj = json!({
            "code": code,
            "message": outcome.message.clone().unwrap_or_default(),
            "retryable": contract.map(|c| c.retryable).unwrap_or(false),
        });
        if let Some(c) = contract {
            if let Some(m) = err_obj.as_object_mut() {
                m.insert(
                    "details".to_string(),
                    json!({
                        "nextStep": {
                            "kind": c.next_step_kind,
                            "message": c.next_step_message,
                        }
                    }),
                );
            }
        }
        obj.insert("error".to_string(), err_obj);
    }
    let mut val = Value::Object(obj);
    if !redactor.is_empty() {
        redactor.redact_value(&mut val);
    }
    val
}

fn terminal_fields(task: &Task, outcome: &Outcome) -> Map<String, Value> {
    let mut fields = Map::new();
    fields.insert("taskId".to_string(), json!(task.id));
    fields.insert("attempt".to_string(), json!(outcome.attempt));
    fields.insert("dispatchSeq".to_string(), json!(outcome.dispatch_seq));
    fields.insert("status".to_string(), json!(outcome.status));
    fields.insert("code".to_string(), json!(outcome.code));
    fields.insert("durationMs".to_string(), json!(outcome.duration_ms));
    fields.insert("stepsTotal".to_string(), json!(outcome.steps_total));
    fields.insert("stepsSucceeded".to_string(), json!(outcome.steps_succeeded));
    fields.insert("stepsFailed".to_string(), json!(outcome.steps_failed));
    fields.insert("outputHash".to_string(), json!(outcome.output_hash));
    fields.insert("warmReady".to_string(), json!(outcome.warm_ready));
    fields
}

struct PoolGuard {
    idle: Vec<Worker>,
    registry: Registry,
    kill_running_on_drop: bool,
}

impl Drop for PoolGuard {
    fn drop(&mut self) {
        if self.kill_running_on_drop {
            let pids: Vec<u32> = self.registry.lock().unwrap().values().copied().collect();
            for pid in pids {
                kill_group(pid, libc::SIGKILL);
            }
        }
        for worker in self.idle.drain(..) {
            recycle_worker(worker, &self.registry);
        }
    }
}

/// Agent47: pin a gated browser task to its exact declared
/// origin; non-browser and ungated workers carry no pin.
fn task_pin(task: &Task, gate: Option<&WorkerGate>) -> Option<String> {
    if gate.is_some() && needs_browser(task) {
        Some(task.origin.clone())
    } else {
        None
    }
}

/// Agent47: warm-pool replenish with origin-tagged workers.
/// Gated workers are pre-spawned for the pending origins with
/// the fewest idle workers (input order breaks ties), so a
/// multi-origin run still finds warm browsers without ever
/// reusing a worker pinned to another task's origin.
#[allow(clippy::too_many_arguments)]
fn replenish_pool(
    root: &Path,
    exe: &Path,
    pool: &mut PoolGuard,
    registry: &Registry,
    tasks: &[Task],
    states: &[RunState],
    running: usize,
    origin_running: &HashMap<String, usize>,
    cfg: &Config,
    gate: Option<&WorkerGate>,
    next_worker_id: &mut u64,
) {
    // A task that needs a secret always gets its own new worker, so a
    // worker started ahead of time can never serve one: not counted.
    let pending = tasks
        .iter()
        .filter(|t| states[t.seq] == RunState::Pending && t.secret_refs().is_empty())
        .count();
    let target = cfg.jobs.min(pending + running);
    while pool.idle.len() + running < target {
        let idle_pins: Vec<Option<String>> = pool.idle.iter().map(|w| w.pin.clone()).collect();
        let Some(pin) = prewarm_pin(
            tasks,
            states,
            &idle_pins,
            origin_running,
            cfg,
            gate.is_some(),
        ) else {
            break;
        };
        // Gated browser workers are never spawned without a pin.
        let worker_gate = if pin.is_some() { gate } else { None };
        *next_worker_id += 1;
        match spawn_worker(
            root,
            exe,
            *next_worker_id,
            registry,
            worker_gate,
            pin.as_deref(),
            &[],
        ) {
            Ok(w) => pool.idle.push(w),
            Err(_) => break,
        }
    }
}

/// PARALLEL-SCALE-01: which worker to start ahead of time, if any.
/// `None`: nothing pending can use one more. `Some(pin)`: start one for
/// that origin (`Some(None)` serves tasks without a browser, or any task
/// of an ungated run). Every worker is a whole Chrome, so with
/// `--warm-reuse` an origin gets no more workers than `--per-origin`
/// lets run: the ones already there serve the next tasks.
fn prewarm_pin(
    tasks: &[Task],
    states: &[RunState],
    idle_pins: &[Option<String>],
    origin_running: &HashMap<String, usize>,
    cfg: &Config,
    gated: bool,
) -> Option<Option<String>> {
    let waiting = |t: &&Task| states[t.seq] == RunState::Pending && t.secret_refs().is_empty();
    if !gated {
        return tasks.iter().any(|t| waiting(&t)).then_some(None);
    }
    let idle = |pin: Option<&str>| idle_pins.iter().filter(|p| p.as_deref() == pin).count();
    let mut origins: Vec<&str> = Vec::new();
    for task in tasks.iter().filter(waiting).filter(|t| needs_browser(t)) {
        let busy = origin_running.get(&task.origin).copied().unwrap_or(0);
        if !origins.contains(&task.origin.as_str())
            && !(cfg.warm_reuse && busy + idle(Some(&task.origin)) >= cfg.per_origin)
        {
            origins.push(&task.origin);
        }
    }
    if let Some(origin) = origins.into_iter().min_by_key(|o| idle(Some(o))) {
        return Some(Some(origin.to_string()));
    }
    let plain = tasks.iter().filter(waiting).filter(|t| !needs_browser(t));
    (plain.count() > idle(None)).then_some(None)
}

#[allow(clippy::too_many_arguments)]
fn execute_run(
    tasks: Vec<Task>,
    cfg: Config,
    journal_path: &Path,
    resume: bool,
    spec: &str,
    gate: Option<WorkerGate>,
    resolved_secrets: HashMap<String, ResolvedSecret>,
    redactor: Arc<crate::engine::SecretRegistry>,
    out: &mut impl Write,
) -> Result<ExitCode, PErr> {
    if unsafe { libc::getuid() == 0 || libc::geteuid() == 0 } {
        return Err(runtime(
            "ROOT_FORBIDDEN",
            "parallel workers run sandboxed Chrome; run Nexus as a normal non-root user",
        ));
    }
    let exe = std::env::current_exe()
        .map_err(|e| runtime("WORKER_SPAWN_FAILED", format!("current exe: {e}")))?;

    // Journal first: no worker spawns before the commit point exists.
    let (mut journal, prior) = if resume {
        let state = replay_journal(journal_path)?;
        if state.spec_hash != spec {
            return Err(PErr {
                code: "SPEC_MISMATCH",
                msg: "tasks spec does not match the journal specHash; refusing to resume a different run".to_string(),
                exit: 2,
            });
        }
        let journal = Journal::open_existing(journal_path, &state)?;
        (journal, Some(state))
    } else {
        (Journal::create(journal_path, spec, &tasks, &cfg)?, None)
    };
    let run_id = journal.run_id.clone();
    let seq_by_id: HashMap<String, usize> = tasks.iter().map(|t| (t.id.clone(), t.seq)).collect();
    let mut states: Vec<RunState> = vec![RunState::Pending; tasks.len()];
    let mut outcomes: BTreeMap<usize, Outcome> = BTreeMap::new();
    let mut next_dispatch_seq: u64 = 0;
    let mut skipped_committed = 0usize;

    if let Some(prior) = &prior {
        next_dispatch_seq = prior.max_dispatch_seq.map(|m| m + 1).unwrap_or(0);
        for task in &tasks {
            match prior.states.get(&task.id) {
                Some(TaskJournalState::Terminal {
                    status,
                    output_hash,
                }) => {
                    // Committed duplicate skip: terminal tasks never
                    // rerun, whatever their status was.
                    if status == "succeeded" {
                        skipped_committed += 1;
                    }
                    states[task.seq] = RunState::Done(status.clone());
                    outcomes.insert(
                        task.seq,
                        Outcome::pre_terminal(task, status, output_hash.clone()),
                    );
                }
                Some(TaskJournalState::Dispatched {
                    attempt,
                    dispatch_seq,
                }) => {
                    // Dispatched, outcome unknown: the effect may
                    // have applied. Journal UNKNOWN durably and
                    // never blind-retry it.
                    let mut outcome = Outcome::pre_terminal(task, "unknown", None);
                    outcome.code = Some("DISPATCHED_UNKNOWN".to_string());
                    outcome.message = Some(
                        "task was dispatched before a crash and its outcome is unknown; not retried, reconcile manually"
                            .to_string(),
                    );
                    outcome.attempt = *attempt;
                    outcome.dispatch_seq = Some(*dispatch_seq);
                    journal.append("terminal", terminal_fields(task, &outcome))?;
                    states[task.seq] = RunState::Done("unknown".to_string());
                    outcomes.insert(task.seq, outcome);
                }
                _ => {}
            }
        }
    }

    let root = make_pool_root()?;
    let registry: Registry = Arc::new(Mutex::new(HashMap::new()));
    let mut pool = PoolGuard {
        idle: Vec::new(),
        registry: Arc::clone(&registry),
        kill_running_on_drop: true,
    };
    let cancelled = Arc::new(AtomicBool::new(false));
    let _ =
        signal_hook::flag::register(signal_hook::consts::signal::SIGINT, Arc::clone(&cancelled));
    let _ =
        signal_hook::flag::register(signal_hook::consts::signal::SIGTERM, Arc::clone(&cancelled));

    let started = Instant::now();
    emit(
        out,
        &json!({
            "v": 1,
            "event": "run_started",
            "runId": run_id,
            "tasks": tasks.len(),
            "jobs": cfg.jobs,
            "perOrigin": cfg.per_origin,
            "specHash": spec,
            "resume": resume,
            "skippedCommitted": skipped_committed,
            "gated": gate.is_some(),
            "bundleId": gate.as_ref().map(|g| g.bundle_id.clone()),
            "allowUngated": cfg.allow_ungated,
        }),
    );

    let (outcome_tx, outcome_rx) = mpsc::channel::<(Outcome, Option<Worker>)>();
    let mut running = 0usize;
    let mut origin_running: HashMap<String, usize> = HashMap::new();
    let mut next_worker_id: u64 = 0;
    let mut warm_reused: u64 = 0;
    let mut emit_ptr = 0usize;
    let mut signal_handled = false;
    let mut fatal: Option<PErr> = None;

    // Emit task_finished lines in input order as the prefix completes.
    macro_rules! emit_prefix {
        () => {
            while emit_ptr < tasks.len() {
                match outcomes.get(&emit_ptr) {
                    Some(outcome) => {
                        let line = task_finished_json(
                            &run_id,
                            &tasks[emit_ptr],
                            outcome,
                            gate.as_ref(),
                            &redactor,
                        );
                        emit(out, &line);
                        emit_ptr += 1;
                    }
                    None => break,
                }
            }
        };
    }

    loop {
        let pending = states.iter().filter(|s| **s == RunState::Pending).count();
        if fatal.is_none() && !signal_handled {
            // Replenish the warm pool: pre-spawn up to the bound and
            // replace each checked-out worker so the next task finds
            // a warm browser already launching (lanes 01+07).
            let _ = pending;
            replenish_pool(
                &root,
                &exe,
                &mut pool,
                &registry,
                &tasks,
                &states,
                running,
                &origin_running,
                &cfg,
                gate.as_ref(),
                &mut next_worker_id,
            );

            // Cascade skipped_dependency transitively.
            loop {
                let mut progressed = false;
                for task in &tasks {
                    if states[task.seq] != RunState::Pending {
                        continue;
                    }
                    let dep_failed = task.depends_on.iter().any(|dep| {
                        matches!(
                            seq_by_id.get(dep).map(|s| &states[*s]),
                            Some(RunState::Done(status)) if status != "succeeded"
                        )
                    });
                    if dep_failed {
                        let mut outcome = Outcome::pre_terminal(task, "skipped_dependency", None);
                        outcome.code = Some("DEPENDENCY_FAILED".to_string());
                        outcome.message =
                            Some("a dependency did not succeed; task never dispatched".to_string());
                        if let Err(e) = journal.append("terminal", terminal_fields(task, &outcome))
                        {
                            fatal = Some(e);
                            break;
                        }
                        states[task.seq] = RunState::Done("skipped_dependency".to_string());
                        outcomes.insert(task.seq, outcome);
                        progressed = true;
                    }
                }
                if !progressed || fatal.is_some() {
                    break;
                }
            }

            // Deterministic dispatch scan, input order within
            // each pass. CPU-DECOMP-01: pass 0 dispatches only
            // tasks an idle worker is already pinned for (warm
            // reuse); pass 1 dispatches the rest, deferring a
            // cold dispatch that would recycle a warm worker a
            // pending task can still use. Admission (deps, caps)
            // is identical in both passes; only order changes.
            if fatal.is_none() {
                for pass in 0..2 {
                    if fatal.is_some() {
                        break;
                    }
                    for task in &tasks {
                        if fatal.is_some() {
                            break;
                        }
                        if states[task.seq] != RunState::Pending {
                            continue;
                        }
                        if !admissible(
                            task,
                            &states,
                            &seq_by_id,
                            running,
                            cfg.jobs,
                            &origin_running,
                            cfg.per_origin,
                        ) {
                            continue;
                        }
                        // Agent47: checkout only a worker pinned to
                        // this task's exact origin. No warm match =
                        // spawn fresh for this origin (recycling a
                        // wrong-pin idle worker first if the pool is
                        // full); never borrow another origin's worker.
                        // SECRET-PARALLEL: a task declaring secretRefs
                        // always gets a fresh worker provisioned with
                        // ONLY those secrets; warm workers carry none.
                        let want_pin = task_pin(task, gate.as_ref());
                        let want_secrets = task_secrets(task, &resolved_secrets);
                        let idle_pins: Vec<Option<String>> =
                            pool.idle.iter().map(|w| w.pin.clone()).collect();
                        let warm = idle_pin_match(&idle_pins, &want_pin, !want_secrets.is_empty());
                        if pass == 0 && !warm {
                            continue;
                        }
                        if pass == 1 && !warm {
                            let pending_matches_idle = tasks.iter().any(|t| {
                                states[t.seq] == RunState::Pending
                                    && t.seq != task.seq
                                    && idle_pin_match(
                                        &idle_pins,
                                        &task_pin(t, gate.as_ref()),
                                        !task_secrets(t, &resolved_secrets).is_empty(),
                                    )
                            });
                            if cold_dispatch_deferred(
                                running,
                                pool.idle.len(),
                                cfg.jobs,
                                pending_matches_idle,
                            ) {
                                continue;
                            }
                        }
                        let idle_idx = if want_secrets.is_empty() {
                            pool.idle
                                .iter()
                                .position(|w| w.pin.as_deref() == want_pin.as_deref())
                        } else {
                            None
                        };
                        let worker = match idle_idx {
                            Some(idx) => pool.idle.remove(idx),
                            None => {
                                if pool.idle.len() + running >= cfg.jobs && !pool.idle.is_empty() {
                                    let old = pool.idle.remove(0);
                                    recycle_worker(old, &registry);
                                }
                                next_worker_id += 1;
                                let task_gate = if want_pin.is_some() {
                                    gate.as_ref()
                                } else {
                                    None
                                };
                                match spawn_worker(
                                    &root,
                                    &exe,
                                    next_worker_id,
                                    &registry,
                                    task_gate,
                                    want_pin.as_deref(),
                                    &want_secrets,
                                ) {
                                    Ok(w) => w,
                                    Err(e) => {
                                        let mut outcome =
                                            Outcome::pre_terminal(task, "failed", None);
                                        outcome.code = Some("WORKER_SPAWN_FAILED".to_string());
                                        outcome.message = Some(e.msg.clone());
                                        if let Err(je) = journal
                                            .append("terminal", terminal_fields(task, &outcome))
                                        {
                                            fatal = Some(je);
                                            break;
                                        }
                                        states[task.seq] = RunState::Done("failed".to_string());
                                        outcomes.insert(task.seq, outcome);
                                        continue;
                                    }
                                }
                            }
                        };
                        let dispatch_seq = next_dispatch_seq;
                        let mut fields = Map::new();
                        fields.insert("taskId".to_string(), json!(task.id));
                        fields.insert("attempt".to_string(), json!(1));
                        fields.insert("dispatchSeq".to_string(), json!(dispatch_seq));
                        fields.insert("origin".to_string(), json!(task.origin));
                        fields.insert("effect".to_string(), json!(task.effect.as_str()));
                        fields.insert("idempotencyKey".to_string(), json!(task.idempotency_key));
                        fields.insert("gated".to_string(), json!(gate.is_some()));
                        fields.insert(
                            "bundleId".to_string(),
                            json!(gate.as_ref().map(|g| g.bundle_id.clone())),
                        );
                        fields.insert("pin".to_string(), json!(want_pin));
                        // Dispatched is fsynced BEFORE any step is sent.
                        if let Err(e) = journal.append("dispatched", fields) {
                            pool.idle.push(worker);
                            fatal = Some(e);
                            break;
                        }
                        next_dispatch_seq += 1;
                        states[task.seq] = RunState::Running;
                        running += 1;
                        *origin_running.entry(task.origin.clone()).or_insert(0) += 1;
                        emit(
                            out,
                            &json!({
                                "v": 1,
                                "event": "task_started",
                                "runId": run_id,
                                "taskId": task.id,
                                "inputSeq": task.seq,
                                "dispatchSeq": dispatch_seq,
                                "attempt": 1,
                                "origin": task.origin,
                                "effect": task.effect.as_str(),
                            }),
                        );
                        let tx = outcome_tx.clone();
                        let task_clone = task.clone();
                        let timeout_ms = task.timeout_ms.unwrap_or(cfg.timeout_ms);
                        let cancelled_clone = Arc::clone(&cancelled);
                        let registry_clone = Arc::clone(&registry);
                        let redactor_clone = Arc::clone(&redactor);
                        // WARM-RESET-01: only a worker that carries no
                        // provisioned secrets may ever be reused.
                        let reuse = cfg.warm_reuse && want_secrets.is_empty();
                        std::thread::spawn(move || {
                            let result = run_task_core(
                                worker,
                                task_clone,
                                timeout_ms,
                                dispatch_seq,
                                cancelled_clone,
                                registry_clone,
                                redactor_clone,
                                WARM_WAIT_CAP,
                                reuse,
                            );
                            let _ = tx.send(result);
                        });
                        // Replenish immediately so a replacement warms
                        // while this task runs.
                        replenish_pool(
                            &root,
                            &exe,
                            &mut pool,
                            &registry,
                            &tasks,
                            &states,
                            running,
                            &origin_running,
                            &cfg,
                            gate.as_ref(),
                            &mut next_worker_id,
                        );
                    }
                }
            }
        }

        emit_prefix!();

        let done = states.iter().all(|s| matches!(s, RunState::Done(_)));
        if done && running == 0 {
            break;
        }
        if running == 0 {
            if fatal.is_some() {
                break;
            }
            if signal_handled {
                break;
            }
            // Pending tasks exist but none admissible and nothing
            // running: unreachable with acyclic deps and caps >= 1,
            // but fail closed instead of hanging.
            let mut progressed = false;
            for task in &tasks {
                if states[task.seq] == RunState::Pending {
                    let mut outcome = Outcome::pre_terminal(task, "failed", None);
                    outcome.code = Some("SCHEDULER_STUCK".to_string());
                    outcome.message = Some("no admissible dispatch; failing closed".to_string());
                    journal.append("terminal", terminal_fields(task, &outcome))?;
                    states[task.seq] = RunState::Done("failed".to_string());
                    outcomes.insert(task.seq, outcome);
                    progressed = true;
                }
            }
            if !progressed {
                break;
            }
            continue;
        }

        match outcome_rx.recv_timeout(Duration::from_millis(50)) {
            Ok((outcome, kept)) => {
                running -= 1;
                if let Some(worker) = kept {
                    // Isolated-reset worker goes back to the warm pool
                    // (same pin) while work remains; otherwise retire.
                    let more = states.contains(&RunState::Pending);
                    if more
                        && fatal.is_none()
                        && !signal_handled
                        && !cancelled.load(Ordering::Relaxed)
                    {
                        warm_reused += 1;
                        pool.idle.push(worker);
                    } else {
                        recycle_worker(worker, &registry);
                    }
                }
                let task = &tasks[outcome.seq];
                if let Some(n) = origin_running.get_mut(&task.origin) {
                    *n = n.saturating_sub(1);
                }
                if fatal.is_none() {
                    // Terminal is fsynced BEFORE the completion line.
                    if let Err(e) = journal.append("terminal", terminal_fields(task, &outcome)) {
                        fatal = Some(e);
                        let pids: Vec<u32> = registry.lock().unwrap().values().copied().collect();
                        for pid in pids {
                            kill_group(pid, libc::SIGTERM);
                        }
                    }
                }
                states[outcome.seq] = RunState::Done(outcome.status.clone());
                outcomes.insert(outcome.seq, outcome);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if cancelled.load(Ordering::Relaxed) && !signal_handled {
                    signal_handled = true;
                    // Stop dispatch, kill running worker groups,
                    // journal pending tasks cancelled. Running
                    // mutating tasks resolve as UNKNOWN in their
                    // executor; running read tasks as cancelled.
                    let pids: Vec<u32> = registry.lock().unwrap().values().copied().collect();
                    for pid in pids {
                        kill_group(pid, libc::SIGTERM);
                    }
                    for task in &tasks {
                        if states[task.seq] == RunState::Pending {
                            let mut outcome = Outcome::pre_terminal(task, "cancelled", None);
                            outcome.code = Some("CANCELLED".to_string());
                            outcome.message =
                                Some("run interrupted by signal before dispatch".to_string());
                            if fatal.is_none() {
                                if let Err(e) =
                                    journal.append("terminal", terminal_fields(task, &outcome))
                                {
                                    fatal = Some(e);
                                }
                            }
                            states[task.seq] = RunState::Done("cancelled".to_string());
                            outcomes.insert(task.seq, outcome);
                        }
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if running > 0 && fatal.is_none() {
                    fatal = Some(runtime("INTERNAL_ERROR", "executor channel closed early"));
                }
                break;
            }
        }
    }

    emit_prefix!();
    pool.kill_running_on_drop = false;
    drop(pool);
    for _ in 0..10 {
        if std::fs::remove_dir_all(&root).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    if let Some(e) = fatal {
        return Err(e);
    }
    let mut counts = Counts {
        total: tasks.len(),
        ..Default::default()
    };
    for outcome in outcomes.values() {
        counts.add_status(&outcome.status);
    }
    emit(
        out,
        &json!({
            "v": 1,
            "event": "run_finished",
            "runId": run_id,
            "counts": counts.to_json(),
            "durationMs": started.elapsed().as_millis() as u64,
            "specHash": spec,
            "gated": gate.is_some(),
            "bundleId": gate.as_ref().map(|g| g.bundle_id.clone()),
            "allowUngated": cfg.allow_ungated,
            // WARM-RESET-01 evidence: workers spawned this run and
            // workers returned to the pool after a proven reset.
            "workersSpawned": next_worker_id,
            "warmReused": warm_reused,
            "workersReused": outcomes.values().filter(|o| o.worker_reused).count(),
        }),
    );
    if signal_handled {
        Ok(ExitCode::from(130))
    } else if counts.all_succeeded() {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::from(1))
    }
}

// ---------------------------------------------------------------- entry

fn read_tasks_file(file: &str) -> Result<String, PErr> {
    let bytes = if file == "-" {
        let mut buf = Vec::new();
        io::stdin()
            .lock()
            .take(MAX_TASKS_FILE_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|e| {
                runtime(
                    "MALFORMED_INPUT",
                    format!("cannot read tasks from stdin: {e}"),
                )
            })?;
        buf
    } else {
        let md = std::fs::metadata(file).map_err(|e| PErr {
            code: "MALFORMED_INPUT",
            msg: format!("cannot read tasks file: {e}"),
            exit: 2,
        })?;
        if md.len() > MAX_TASKS_FILE_BYTES {
            return Err(usage("tasks file exceeds 16 MiB"));
        }
        std::fs::read(file).map_err(|e| PErr {
            code: "MALFORMED_INPUT",
            msg: format!("cannot read tasks file: {e}"),
            exit: 2,
        })?
    };
    if bytes.len() as u64 > MAX_TASKS_FILE_BYTES {
        return Err(usage("tasks file exceeds 16 MiB"));
    }
    String::from_utf8(bytes).map_err(|_| usage("tasks file must be valid UTF-8"))
}

fn run_status(journal_path: &Path, out: &mut impl Write) -> Result<ExitCode, PErr> {
    let state = replay_journal(journal_path)?;
    let mut counts = Counts {
        total: state.task_ids.len(),
        ..Default::default()
    };
    let mut task_lines = Vec::new();
    for id in &state.task_ids {
        let (status, output_hash) = match state.states.get(id) {
            Some(TaskJournalState::Terminal {
                status,
                output_hash,
            }) => (status.clone(), output_hash.clone()),
            Some(TaskJournalState::Dispatched { .. }) => ("dispatched".to_string(), None),
            _ => ("planned".to_string(), None),
        };
        counts.add_status(&status);
        task_lines.push(json!({"id": id, "status": status, "outputHash": output_hash}));
    }
    let ok = counts.all_succeeded();
    emit(
        out,
        &json!({
            "ok": ok,
            "op": "parallel",
            "event": "status",
            "runId": state.run_id,
            "specHash": state.spec_hash,
            "counts": counts.to_json(),
            "tasks": task_lines,
            "modelCalls": 0,
        }),
    );
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

fn parallel_error_json(e: &PErr) -> Value {
    let contract = crate::errcontract::error_contract_for(e.code);
    let mut err_obj = json!({
        "code": e.code,
        "message": e.msg,
        "retryable": contract.map(|c| c.retryable).unwrap_or(false),
    });
    if let Some(c) = contract {
        if let Some(m) = err_obj.as_object_mut() {
            m.insert(
                "details".to_string(),
                json!({
                    "nextStep": {
                        "kind": c.next_step_kind,
                        "message": c.next_step_message,
                    }
                }),
            );
        }
    }
    json!({
        "ok": false,
        "op": "parallel",
        "error": err_obj,
        "modelCalls": 0,
    })
}

pub fn run_parallel_mode(args: &[String]) -> ExitCode {
    let mut out = io::stdout().lock();
    let result = (|| -> Result<ExitCode, PErr> {
        match parse_cli(args)? {
            Cmd::Validate { file, cfg } => {
                let content = read_tasks_file(&file)?;
                let tasks = parse_tasks(&content, &cfg)?;
                let gate = resolve_gate(&tasks, &cfg)?;
                let _secrets = resolve_secrets(&tasks, &crate::secret::secrets_dir())?;
                emit(
                    &mut out,
                    &json!({
                        "ok": true,
                        "op": "parallel",
                        "event": "validated",
                        "result": {
                            "tasks": tasks.len(),
                            "specHash": spec_hash(&tasks),
                            "dispatchOrder": tasks.iter().map(|t| t.id.clone()).collect::<Vec<_>>(),
                            "jobs": cfg.jobs,
                            "perOrigin": cfg.per_origin,
                            "gated": gate.is_some(),
                            "bundleId": gate.as_ref().map(|g| g.bundle_id.clone()),
                            "allowUngated": cfg.allow_ungated,
                        },
                        "modelCalls": 0,
                    }),
                );
                Ok(ExitCode::SUCCESS)
            }
            Cmd::Status { journal } => run_status(Path::new(&journal), &mut out),
            Cmd::Run {
                file,
                journal,
                cfg,
                resume,
            } => {
                let content = read_tasks_file(&file)?;
                let tasks = parse_tasks(&content, &cfg)?;
                let spec = spec_hash(&tasks);
                let secrets_dir = crate::secret::secrets_dir();
                // Load the parent vault into the all-encodings
                // redaction registry BEFORE spawning anything or
                // creating the journal (gated and ungated, whether
                // or not any task declares secretRef). Fail closed
                // with SECRET_STORE_CORRUPT on any unreadable vault.
                let redactor = Arc::new(load_redaction_registry(&secrets_dir)?);
                // Gate and secretRef checks resolve before the
                // journal exists: a refused run leaves no journal
                // and spawns nothing.
                let gate = resolve_gate(&tasks, &cfg)?;
                let resolved_secrets = resolve_secrets(&tasks, &secrets_dir)?;
                execute_run(
                    tasks,
                    cfg,
                    Path::new(&journal),
                    resume,
                    &spec,
                    gate,
                    resolved_secrets,
                    redactor,
                    &mut out,
                )
            }
        }
    })();
    match result {
        Ok(code) => code,
        Err(e) => {
            emit(&mut out, &parallel_error_json(&e));
            ExitCode::from(e.exit)
        }
    }
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        Config::default()
    }

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn cli_strict_forms_refused() {
        for bad in [
            vec!["run", "t.jsonl"],                                   // journal required
            vec!["run", "t.jsonl", "--journal"],                      // missing value
            vec!["run", "t.jsonl", "--journal", "j", "--jobs=4"],     // = form
            vec!["run", "t.jsonl", "--journal", "j", "--jobs", "04"], // non-canonical
            vec!["run", "t.jsonl", "--journal", "j", "--jobs", "+4"],
            vec!["run", "t.jsonl", "--journal", "j", "--jobs", "0"],
            vec!["run", "t.jsonl", "--journal", "j", "--jobs", "17"],
            vec![
                "run",
                "t.jsonl",
                "--journal",
                "j",
                "--jobs",
                "2",
                "--per-origin",
                "3",
            ],
            vec!["run", "t.jsonl", "--journal", "j", "--retries", "2"], // no retries feature
            vec![
                "run",
                "t.jsonl",
                "--journal",
                "j",
                "--jobs",
                "2",
                "--jobs",
                "3",
            ],
            vec!["validate", "t.jsonl", "--journal", "j"], // flag not for subcommand
            vec!["status", "--journal", "j", "extra"],
            vec!["bogus", "t.jsonl"],
            vec!["run", "a.jsonl", "b.jsonl", "--journal", "j"],
            vec!["run", "t.jsonl", "--journal", "--jobs"],
        ] {
            assert!(parse_cli(&args(&bad)).is_err(), "should refuse: {bad:?}");
        }
    }

    #[test]
    fn cli_profile_pool_refused() {
        let err = parse_cli(&args(&[
            "run",
            "t.jsonl",
            "--journal",
            "j",
            "--profile",
            "vault",
        ]))
        .unwrap_err();
        assert_eq!(err.code, "PROFILE_POOL_FORBIDDEN");
        assert_eq!(err.exit, 2);
    }

    #[test]
    fn cli_valid_forms_parse() {
        match parse_cli(&args(&[
            "run",
            "t.jsonl",
            "--journal",
            "j",
            "--jobs",
            "4",
            "--per-origin",
            "2",
        ]))
        .unwrap()
        {
            Cmd::Run { cfg, resume, .. } => {
                assert_eq!(cfg.jobs, 4);
                assert_eq!(cfg.per_origin, 2);
                assert!(!resume);
            }
            _ => panic!("expected run"),
        }
        assert!(matches!(
            parse_cli(&args(&["validate", "-"])).unwrap(),
            Cmd::Validate { .. }
        ));
        // --jobs 1 alone clamps the default per-origin cap instead of refusing.
        match parse_cli(&args(&["run", "t.jsonl", "--journal", "j", "--jobs", "1"])).unwrap() {
            Cmd::Run { cfg, .. } => assert_eq!(cfg.per_origin, 1),
            _ => panic!("expected run"),
        }
        assert!(matches!(
            parse_cli(&args(&["status", "--journal", "j"])).unwrap(),
            Cmd::Status { .. }
        ));
    }

    const GOOD: &str = concat!(
        "{\"id\":\"a\",\"origin\":\"https://example.com\",\"effect\":\"read\",\"steps\":[{\"op\":\"ping\"}]}\n",
        "{\"id\":\"b\",\"origin\":\"http://127.0.0.1:8080\",\"effect\":\"mutating\",\"idempotencyKey\":\"checkout-0001\",\"steps\":[{\"op\":\"navigate\",\"url\":\"http://127.0.0.1:8080/x\"}],\"dependsOn\":[\"a\"]}\n",
    );

    #[test]
    fn tasks_valid_parse_and_hash_stable_under_key_reorder() {
        let tasks = parse_tasks(GOOD, &cfg()).unwrap();
        assert_eq!(tasks.len(), 2);
        let reordered = concat!(
            "{\"steps\":[{\"op\":\"ping\"}],\"effect\":\"read\",\"origin\":\"https://example.com\",\"id\":\"a\"}\n",
            "{\"dependsOn\":[\"a\"],\"steps\":[{\"url\":\"http://127.0.0.1:8080/x\",\"op\":\"navigate\"}],\"idempotencyKey\":\"checkout-0001\",\"effect\":\"mutating\",\"origin\":\"http://127.0.0.1:8080\",\"id\":\"b\"}\n",
        );
        let tasks2 = parse_tasks(reordered, &cfg()).unwrap();
        assert_eq!(spec_hash(&tasks), spec_hash(&tasks2));
    }

    #[test]
    fn tasks_invalid_specs_refused() {
        let cases = [
            // mutating without idempotency key
            "{\"id\":\"a\",\"origin\":\"https://example.com\",\"effect\":\"mutating\",\"steps\":[{\"op\":\"ping\"}]}\n",
            // duplicate id
            "{\"id\":\"a\",\"origin\":\"https://example.com\",\"effect\":\"read\",\"steps\":[{\"op\":\"ping\"}]}\n{\"id\":\"a\",\"origin\":\"https://example.com\",\"effect\":\"read\",\"steps\":[{\"op\":\"ping\"}]}\n",
            // duplicate idempotency key
            "{\"id\":\"a\",\"origin\":\"https://example.com\",\"effect\":\"mutating\",\"idempotencyKey\":\"key-00000001\",\"steps\":[{\"op\":\"ping\"}]}\n{\"id\":\"b\",\"origin\":\"https://example.com\",\"effect\":\"mutating\",\"idempotencyKey\":\"key-00000001\",\"steps\":[{\"op\":\"ping\"}]}\n",
            // non-canonical origin (path, default port, uppercase)
            "{\"id\":\"a\",\"origin\":\"https://example.com/\",\"effect\":\"read\",\"steps\":[{\"op\":\"ping\"}]}\n",
            "{\"id\":\"a\",\"origin\":\"https://example.com:443\",\"effect\":\"read\",\"steps\":[{\"op\":\"ping\"}]}\n",
            "{\"id\":\"a\",\"origin\":\"https://EXAMPLE.com\",\"effect\":\"read\",\"steps\":[{\"op\":\"ping\"}]}\n",
            // url origin mismatch with declared origin
            "{\"id\":\"a\",\"origin\":\"https://example.com\",\"effect\":\"read\",\"steps\":[{\"op\":\"navigate\",\"url\":\"https://other.example/\"}]}\n",
            // unknown key / profile key
            "{\"id\":\"a\",\"origin\":\"https://example.com\",\"effect\":\"read\",\"steps\":[{\"op\":\"ping\"}],\"bogus\":1}\n",
            "{\"id\":\"a\",\"origin\":\"https://example.com\",\"effect\":\"read\",\"steps\":[{\"op\":\"ping\"}],\"profile\":\"vault\"}\n",
            // nested replay / exit step
            "{\"id\":\"a\",\"origin\":\"https://example.com\",\"effect\":\"read\",\"steps\":[{\"op\":\"replay\"}]}\n",
            "{\"id\":\"a\",\"origin\":\"https://example.com\",\"effect\":\"read\",\"steps\":[{\"op\":\"exit\"}]}\n",
            // duplicate JSON keys
            "{\"id\":\"a\",\"id\":\"b\",\"origin\":\"https://example.com\",\"effect\":\"read\",\"steps\":[{\"op\":\"ping\"}]}\n",
            // blank line, empty steps, bad effect, unknown dep, cycle
            "{\"id\":\"a\",\"origin\":\"https://example.com\",\"effect\":\"read\",\"steps\":[{\"op\":\"ping\"}]}\n\n",
            "{\"id\":\"a\",\"origin\":\"https://example.com\",\"effect\":\"read\",\"steps\":[]}\n",
            "{\"id\":\"a\",\"origin\":\"https://example.com\",\"effect\":\"write\",\"steps\":[{\"op\":\"ping\"}]}\n",
            "{\"id\":\"a\",\"origin\":\"https://example.com\",\"effect\":\"read\",\"steps\":[{\"op\":\"ping\"}],\"dependsOn\":[\"ghost\"]}\n",
            "{\"id\":\"a\",\"origin\":\"https://example.com\",\"effect\":\"read\",\"steps\":[{\"op\":\"ping\"}],\"dependsOn\":[\"b\"]}\n{\"id\":\"b\",\"origin\":\"https://example.com\",\"effect\":\"read\",\"steps\":[{\"op\":\"ping\"}],\"dependsOn\":[\"a\"]}\n",
        ];
        for case in cases {
            assert!(parse_tasks(case, &cfg()).is_err(), "should refuse: {case}");
        }
        assert!(parse_tasks("", &cfg()).is_err());
        let mut small = cfg();
        small.max_tasks = 1;
        assert!(parse_tasks(GOOD, &small).is_err());
    }

    #[test]
    fn origin_canonicalization() {
        assert_eq!(
            canonical_origin("https://example.com").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            canonical_origin("http://127.0.0.1:8080").as_deref(),
            Some("http://127.0.0.1:8080")
        );
        assert_eq!(canonical_origin("https://user@example.com"), None);
        assert_eq!(canonical_origin("ftp://example.com"), None);
        assert_eq!(canonical_origin("https://example.com?q=1"), None);
        assert_eq!(
            url_origin("https://example.com:443/a/b").as_deref(),
            Some("https://example.com")
        );
    }

    #[test]
    fn duplicate_key_scanner() {
        assert!(has_duplicate_keys("{\"a\":1,\"a\":2}"));
        assert!(has_duplicate_keys("{\"a\":{\"b\":1,\"b\":2}}"));
        assert!(has_duplicate_keys("[{\"x\":1},{\"x\":1,\"x\":2}]"));
        assert!(!has_duplicate_keys("{\"a\":{\"b\":1},\"b\":2}"));
        assert!(!has_duplicate_keys("{\"a\":\"} , \\\"a\\\": 1\"}"));
    }

    #[test]
    fn scheduler_admission_caps_and_deps() {
        let tasks = parse_tasks(
            concat!(
                "{\"id\":\"a\",\"origin\":\"https://one.example\",\"effect\":\"read\",\"steps\":[{\"op\":\"ping\"}]}\n",
                "{\"id\":\"b\",\"origin\":\"https://one.example\",\"effect\":\"read\",\"steps\":[{\"op\":\"ping\"}]}\n",
                "{\"id\":\"c\",\"origin\":\"https://two.example\",\"effect\":\"read\",\"steps\":[{\"op\":\"ping\"}]}\n",
                "{\"id\":\"d\",\"origin\":\"https://two.example\",\"effect\":\"read\",\"steps\":[{\"op\":\"ping\"}],\"dependsOn\":[\"a\"]}\n",
            ),
            &cfg(),
        )
        .unwrap();
        let seq_by_id: HashMap<String, usize> =
            tasks.iter().map(|t| (t.id.clone(), t.seq)).collect();
        let mut states = vec![RunState::Pending; 4];
        let mut origin_running: HashMap<String, usize> = HashMap::new();
        // a running on one.example with per-origin cap 1: b blocked, c free, d dep-blocked.
        states[0] = RunState::Running;
        origin_running.insert("https://one.example".to_string(), 1);
        assert!(!admissible(
            &tasks[1],
            &states,
            &seq_by_id,
            1,
            4,
            &origin_running,
            1
        ));
        assert!(admissible(
            &tasks[2],
            &states,
            &seq_by_id,
            1,
            4,
            &origin_running,
            1
        ));
        assert!(!admissible(
            &tasks[3],
            &states,
            &seq_by_id,
            1,
            4,
            &origin_running,
            1
        ));
        // global cap reached: nothing admissible.
        assert!(!admissible(
            &tasks[2],
            &states,
            &seq_by_id,
            4,
            4,
            &origin_running,
            1
        ));
        // dep succeeded: d admissible.
        states[0] = RunState::Done("succeeded".to_string());
        origin_running.clear();
        assert!(admissible(
            &tasks[3],
            &states,
            &seq_by_id,
            0,
            4,
            &origin_running,
            1
        ));
    }

    #[test]
    fn prewarm_starts_only_workers_a_waiting_task_can_use() {
        let line = |id: &str, port: u16, step: &str| {
            format!(
                "{{\"id\":\"{id}\",\"origin\":\"http://127.0.0.1:{port}\",\"effect\":\"read\",\"steps\":[{step}]}}\n"
            )
        };
        let open = |p: u16| format!("{{\"op\":\"navigate\",\"url\":\"http://127.0.0.1:{p}/\"}}");
        let secret = "{\"op\":\"fill\",\"selector\":\"#p\",\"secretRef\":\"shop-login\"}";
        let origin = |p: u16| Some(format!("http://127.0.0.1:{p}"));
        let warm = Config {
            warm_reuse: true,
            ..cfg()
        };
        let none = HashMap::new();
        let ask = |spec: &str,
                   idle: &[Option<String>],
                   busy: &HashMap<String, usize>,
                   c: &Config,
                   gated| {
            let tasks = parse_tasks(spec, c).unwrap();
            let states = vec![RunState::Pending; tasks.len()];
            prewarm_pin(&tasks, &states, idle, busy, c, gated)
        };

        // Only sign-in tasks wait: each gets its own worker later.
        let login = line("a", 81, &format!("{},{secret}", open(81)));
        assert_eq!(ask(&login, &[], &none, &warm, true), None);
        assert_eq!(ask(&login, &[], &none, &cfg(), false), None);

        // With reuse, an origin never gets more than may run on it (2).
        let one: String = (0..6)
            .map(|i| line(&format!("t{i}"), 81, &open(81)))
            .collect();
        let one_idle = [origin(81)];
        let busy = HashMap::from([(origin(81).unwrap(), 1usize)]);
        assert_eq!(ask(&one, &one_idle, &none, &warm, true), Some(origin(81)));
        assert_eq!(ask(&one, &one_idle, &busy, &warm, true), None);
        // Without reuse a spare worker is the next task's: unchanged.
        assert_eq!(ask(&one, &one_idle, &busy, &cfg(), true), Some(origin(81)));
        // Another origin is still served, the one with fewest idle first.
        let two = format!("{one}{}", line("z", 82, &open(82)));
        assert_eq!(ask(&two, &one_idle, &busy, &warm, true), Some(origin(82)));
    }

    #[test]
    fn warm_pin_dispatch_preference_and_cold_deferral() {
        // CPU-DECOMP-01: a gated task whose pin matches an idle
        // worker is warm; secret tasks never are (fresh worker).
        let pins = vec![
            Some("http://127.0.0.1:1".to_string()),
            Some("http://127.0.0.1:2".to_string()),
        ];
        assert!(idle_pin_match(
            &pins,
            &Some("http://127.0.0.1:2".to_string()),
            false
        ));
        assert!(!idle_pin_match(
            &pins,
            &Some("http://127.0.0.1:3".to_string()),
            false
        ));
        assert!(!idle_pin_match(
            &pins,
            &Some("http://127.0.0.1:2".to_string()),
            true
        ));
        assert!(idle_pin_match(&[None], &None, false));
        assert!(!idle_pin_match(&pins, &None, false));
        // Cold dispatch that would recycle a warm worker is
        // deferred only while other work runs (progress proof:
        // running==0 never defers) and only when a pending task
        // can use an idle pin.
        assert!(cold_dispatch_deferred(3, 1, 4, true));
        assert!(!cold_dispatch_deferred(0, 1, 1, true));
        assert!(!cold_dispatch_deferred(3, 1, 4, false));
        assert!(!cold_dispatch_deferred(1, 1, 4, true));
        assert!(!cold_dispatch_deferred(3, 0, 4, true));
    }

    #[test]
    fn pool_root_tmpdir_fallback_is_bounded_and_private() {
        // BUNDLE-IO-02: /tmp full/read-only ho toh operator ka
        // TMPDIR fallback, lekin sirf bounded safe shape mein —
        // short absolute path, taaki Chrome sun_path limit bache.
        assert_eq!(pool_bases_from(None), vec![PathBuf::from("/tmp")]);
        assert_eq!(
            pool_bases_from(Some("/var/tmp")),
            vec![PathBuf::from("/tmp"), PathBuf::from("/var/tmp")]
        );
        for bad in [
            "",
            "relative/tmp",
            "/",
            "/tmp",
            "/tmp/",
            "/a/../b",
            "/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ] {
            assert_eq!(
                pool_bases_from(Some(bad)),
                vec![PathBuf::from("/tmp")],
                "{bad}"
            );
        }

        let scratch = std::env::temp_dir().join(format!(
            "nxpar-pool-{}-{}",
            std::process::id(),
            POOL_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).unwrap();
        let blocker = scratch.join("blocker-file");
        std::fs::write(&blocker, b"x").unwrap();
        let fallback = scratch.join("fallback");
        std::fs::create_dir_all(&fallback).unwrap();

        // Pehla base kaam kare toh wahi jeet-ta hai (/tmp preference).
        let root = make_pool_root_from(&[fallback.clone(), scratch.clone()]).unwrap();
        assert!(root.starts_with(&fallback), "{root:?}");
        assert_eq!(
            std::fs::metadata(&root).unwrap().permissions().mode() & 0o777,
            0o700
        );
        std::fs::remove_dir_all(&root).unwrap();

        // Pehla base fail (file hai, ENOTDIR) toh fallback base.
        let root = make_pool_root_from(&[blocker.clone(), fallback.clone()]).unwrap();
        assert!(root.starts_with(&fallback), "{root:?}");
        std::fs::remove_dir_all(&root).unwrap();

        // Sab fail toh fail-closed WORKER_SPAWN_FAILED.
        let err = make_pool_root_from(&[blocker]).unwrap_err();
        assert_eq!(err.code, "WORKER_SPAWN_FAILED");
        let _ = std::fs::remove_dir_all(&scratch);
    }

    fn temp_journal(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nxpar-test-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("journal.jsonl")
    }

    #[test]
    fn journal_chain_resume_states_and_tamper_refusal() {
        let tasks = parse_tasks(GOOD, &cfg()).unwrap();
        let spec = spec_hash(&tasks);
        let path = temp_journal("chain");
        {
            let mut journal = Journal::create(&path, &spec, &tasks, &cfg()).unwrap();
            // run refuses an existing journal
            assert!(Journal::create(&path, &spec, &tasks, &cfg()).is_err());
            let mut fields = Map::new();
            fields.insert("taskId".to_string(), json!("a"));
            fields.insert("attempt".to_string(), json!(1));
            fields.insert("dispatchSeq".to_string(), json!(0));
            journal.append("dispatched", fields).unwrap();
            let outcome = Outcome::pre_terminal(&tasks[0], "succeeded", Some("abc".to_string()));
            journal
                .append("terminal", terminal_fields(&tasks[0], &outcome))
                .unwrap();
            let mut fields = Map::new();
            fields.insert("taskId".to_string(), json!("b"));
            fields.insert("attempt".to_string(), json!(1));
            fields.insert("dispatchSeq".to_string(), json!(1));
            journal.append("dispatched", fields).unwrap();
        }
        let state = replay_journal(&path).unwrap();
        assert_eq!(state.spec_hash, spec);
        assert!(matches!(
            state.states.get("a"),
            Some(TaskJournalState::Terminal { status, .. }) if status == "succeeded"
        ));
        // b dispatched without terminal => UNKNOWN classification input
        assert!(matches!(
            state.states.get("b"),
            Some(TaskJournalState::Dispatched { .. })
        ));
        assert_eq!(state.max_dispatch_seq, Some(1));
        // journal file is 0600
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        // tamper: flip a status word, hash chain must refuse
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replace("succeeded", "failed___")).unwrap();
        assert!(replay_journal(&path).is_err());
    }

    #[test]
    fn journal_torn_tail_is_truncated_on_resume_open() {
        let tasks = parse_tasks(GOOD, &cfg()).unwrap();
        let spec = spec_hash(&tasks);
        let path = temp_journal("torn");
        {
            let _journal = Journal::create(&path, &spec, &tasks, &cfg()).unwrap();
        }
        // Simulate crash mid-append: partial record, no newline.
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(b"{\"event\":\"dispatched\",\"taskId\":\"a\"")
            .unwrap();
        drop(f);
        let state = replay_journal(&path).unwrap();
        assert!(state.torn_tail);
        assert_eq!(state.states.get("a"), Some(&TaskJournalState::Planned));
        let _journal = Journal::open_existing(&path, &state).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.ends_with('\n'));
        assert_eq!(text.lines().count(), 1);
    }

    #[test]
    fn counts_partial_failure_never_all_succeeded() {
        let mut counts = Counts {
            total: 2,
            ..Default::default()
        };
        counts.add_status("succeeded");
        counts.add_status("unknown");
        assert!(!counts.all_succeeded());
    }

    // Agent47: default-safe CLI + gate + step-result bounds.
    #[test]
    fn cli_bundle_and_allow_ungated_are_exclusive() {
        let ok = parse_cli(&args(&[
            "run",
            "t.jsonl",
            "--journal",
            "j",
            "--bundle",
            "abc123",
        ]));
        assert!(ok.is_ok());
        let ok = parse_cli(&args(&[
            "run",
            "t.jsonl",
            "--journal",
            "j",
            "--allow-ungated",
        ]));
        assert!(ok.is_ok());
        for bad in [
            vec![
                "run",
                "t.jsonl",
                "--journal",
                "j",
                "--bundle",
                "x",
                "--allow-ungated",
            ],
            vec!["run", "t.jsonl", "--journal", "j", "--bundle"],
            vec!["run", "t.jsonl", "--journal", "j", "--bundle", "a b"],
            vec![
                "run",
                "t.jsonl",
                "--journal",
                "j",
                "--allow-ungated",
                "--allow-ungated",
            ],
            vec!["status", "--journal", "j", "--bundle", "x"],
            vec!["validate", "t.jsonl", "--bundle=x"],
        ] {
            assert!(parse_cli(&args(&bad)).is_err(), "bad {bad:?}");
        }
    }

    #[test]
    fn gate_refuses_browser_tasks_by_default() {
        let tasks = parse_tasks(GOOD, &cfg()).unwrap();
        let err = resolve_gate(&tasks, &cfg()).unwrap_err();
        assert_eq!(err.code, "BUNDLE_REQUIRED");
        assert_eq!(err.exit, 2);
        // Explicit opt-out resolves ungated.
        let mut c = cfg();
        c.allow_ungated = true;
        assert!(resolve_gate(&tasks, &c).unwrap().is_none());
        // Unknown bundle id refuses before spawn. The real store
        // state varies by machine: absent id, corrupt store, or
        // (BUNDLE-IO-01) an unreadable store surfacing its I/O kind.
        let mut c = cfg();
        c.bundle = Some("deadbeefdeadbeef".into());
        let err = resolve_gate(&tasks, &c).unwrap_err();
        assert!(
            matches!(err.code, "BUNDLE_NOT_FOUND" | "BUNDLE_CORRUPT")
                || err.code.starts_with("BUNDLE_IO_"),
            "unexpected code {}",
            err.code
        );
    }

    #[test]
    fn step_results_scrub_and_bound() {
        let scrubbed = scrub_step_value(&json!({
            "value": "CONF-1234",
            "password": "hunter2",
            "nested": {"api_token": "x", "keep": 1}
        }));
        assert_eq!(scrubbed["value"], "CONF-1234");
        assert_eq!(scrubbed["password"], "[redacted]");
        assert_eq!(scrubbed["nested"]["api_token"], "[redacted]");
        assert_eq!(scrubbed["nested"]["keep"], 1);
        let big = bound_step_result(json!({"text": "x".repeat(10000)}));
        assert_eq!(big["truncated"], true);
        assert!(big["bytes"].as_u64().unwrap() > 10000);
        assert_eq!(big["sha256"].as_str().unwrap().len(), 64);
    }

    // SECRET-PARALLEL tests.

    fn b64_std(bytes: &[u8]) -> String {
        const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for c in bytes.chunks(3) {
            let b0 = c[0];
            let b1 = if c.len() > 1 { c[1] } else { 0 };
            let b2 = if c.len() > 2 { c[2] } else { 0 };
            out.push(A[(b0 >> 2) as usize] as char);
            out.push(A[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
            out.push(if c.len() > 1 {
                A[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char
            } else {
                '='
            });
            out.push(if c.len() > 2 {
                A[(b2 & 0x3f) as usize] as char
            } else {
                '='
            });
        }
        out
    }

    fn pct_encode(bytes: &[u8]) -> String {
        const H: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::new();
        for &b in bytes {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                out.push(b as char);
            } else {
                out.push('%');
                out.push(H[(b >> 4) as usize] as char);
                out.push(H[(b & 0x0f) as usize] as char);
            }
        }
        out
    }

    #[test]
    fn secret_ref_parse_validation() {
        let good = "{\"id\":\"t1\",\"origin\":\"http://127.0.0.1:8080\",\"effect\":\"mutating\",\"idempotencyKey\":\"idem-secret-01\",\"steps\":[{\"op\":\"fill\",\"selector\":\"#pass\",\"secretRef\":\"bank-login\"}]}\n";
        let tasks = parse_tasks(good, &cfg()).unwrap();
        assert_eq!(tasks[0].secret_refs(), vec!["bank-login".to_string()]);

        // value + secretRef together refused.
        let both = "{\"id\":\"t1\",\"origin\":\"http://127.0.0.1:8080\",\"effect\":\"read\",\"steps\":[{\"op\":\"fill\",\"selector\":\"#pass\",\"secretRef\":\"bank-login\",\"value\":\"pw\"}]}\n";
        assert!(parse_tasks(both, &cfg()).is_err());

        // secretRef on non-fill op refused.
        let wrong_op = "{\"id\":\"t1\",\"origin\":\"http://127.0.0.1:8080\",\"effect\":\"read\",\"steps\":[{\"op\":\"click\",\"selector\":\"#btn\",\"secretRef\":\"bank-login\"}]}\n";
        assert!(parse_tasks(wrong_op, &cfg()).is_err());

        // Invalid secretRef ids refused with SECRET_ID_INVALID.
        for bad_id in ["", "../escape", "UPPER", "-bad", "bad-"] {
            let line = format!(
                "{{\"id\":\"t1\",\"origin\":\"http://127.0.0.1:8080\",\"effect\":\"read\",\"steps\":[{{\"op\":\"fill\",\"selector\":\"#pass\",\"secretRef\":\"{bad_id}\"}}]}}\n"
            );
            let err = parse_tasks(&line, &cfg()).unwrap_err();
            assert_eq!(err.code, "SECRET_ID_INVALID", "bad_id={bad_id:?}");
        }
    }

    #[test]
    fn secret_resolve_parent_gates_and_next_step() {
        let vault = tempfile::tempdir().unwrap();
        let canary = "Canary!Pw/99=x";
        let other = "OtherSecret#42";
        crate::secret::put_secret(vault.path(), "bank-login", "127.0.0.1", "", canary).unwrap();
        crate::secret::put_secret(vault.path(), "other-login", "127.0.0.1", "", other).unwrap();
        crate::secret::put_secret(vault.path(), "example-login", "example.com", "", other).unwrap();
        crate::secret::put_secret(vault.path(), "tiny", "127.0.0.1", "", "ab").unwrap();

        // Missing secret => SECRET_NOT_FOUND + nextStep.
        let missing = parse_tasks(
            "{\"id\":\"t1\",\"origin\":\"http://127.0.0.1:8080\",\"effect\":\"read\",\"steps\":[{\"op\":\"fill\",\"selector\":\"#pass\",\"secretRef\":\"ghost\"}]}\n",
            &cfg(),
        )
        .unwrap();
        let err = resolve_secrets(&missing, vault.path()).unwrap_err();
        assert_eq!(err.code, "SECRET_NOT_FOUND");
        let ej = parallel_error_json(&err);
        assert_eq!(
            ej["error"]["details"]["nextStep"]["kind"],
            "provision_secret"
        );
        assert!(!ej.to_string().contains(canary));

        // Host mismatch (different host and subdomain) => SECRET_HOST_MISMATCH + nextStep.
        for (secret_id, origin) in [
            ("bank-login", "http://example.com"),
            ("example-login", "http://sub.example.com"),
        ] {
            let line = format!(
                "{{\"id\":\"t1\",\"origin\":\"{origin}\",\"effect\":\"read\",\"steps\":[{{\"op\":\"fill\",\"selector\":\"#pass\",\"secretRef\":\"{secret_id}\"}}]}}\n"
            );
            let tasks = parse_tasks(&line, &cfg()).unwrap();
            let err = resolve_secrets(&tasks, vault.path()).unwrap_err();
            assert_eq!(err.code, "SECRET_HOST_MISMATCH");
            let ej = parallel_error_json(&err);
            assert_eq!(
                ej["error"]["details"]["nextStep"]["kind"],
                "verify_secret_host_binding"
            );
            let ej_s = ej.to_string();
            assert!(!ej_s.contains(canary));
            assert!(!ej_s.contains(other));
        }

        // Too short (<4 chars) => SECRET_VALUE_TOO_SHORT.
        let short = parse_tasks(
            "{\"id\":\"t1\",\"origin\":\"http://127.0.0.1:8080\",\"effect\":\"read\",\"steps\":[{\"op\":\"fill\",\"selector\":\"#pass\",\"secretRef\":\"tiny\"}]}\n",
            &cfg(),
        )
        .unwrap();
        let err = resolve_secrets(&short, vault.path()).unwrap_err();
        assert_eq!(err.code, "SECRET_VALUE_TOO_SHORT");

        // Matching host resolves ONLY the declared secret; Debug hides value.
        let ok = parse_tasks(
            "{\"id\":\"t1\",\"origin\":\"http://127.0.0.1:8080\",\"effect\":\"read\",\"steps\":[{\"op\":\"fill\",\"selector\":\"#pass\",\"secretRef\":\"bank-login\"}]}\n",
            &cfg(),
        )
        .unwrap();
        let resolved = resolve_secrets(&ok, vault.path()).unwrap();
        let only = task_secrets(&ok[0], &resolved);
        assert_eq!(only.len(), 1);
        assert_eq!(only[0].id, "bank-login");
        assert!(!format!("{:?}", only[0]).contains(canary));
        assert!(format!("{:?}", only[0]).contains("[REDACTED]"));
    }

    #[test]
    fn load_redaction_registry_fails_closed_on_corrupt_vault() {
        let vault = tempfile::tempdir().unwrap();
        let absent = vault.path().join("absent");
        assert!(load_redaction_registry(&absent).unwrap().is_empty());

        crate::secret::put_secret(vault.path(), "ok", "127.0.0.1", "", "Canary!Pw/99=x").unwrap();
        assert!(!load_redaction_registry(vault.path()).unwrap().is_empty());

        std::fs::write(vault.path().join("broken.json"), "{corrupt").unwrap();
        let err = load_redaction_registry(vault.path()).unwrap_err();
        assert_eq!(err.code, "SECRET_STORE_CORRUPT");
        let ej = parallel_error_json(&err);
        assert_eq!(
            ej["error"]["details"]["nextStep"]["kind"],
            "repair_secret_vault"
        );
    }

    #[test]
    fn redaction_all_encodings_and_truncation_bound() {
        let canary = "Canary!Pw/99=x";
        let mut reg = crate::engine::SecretRegistry::new();
        reg.register(canary).unwrap();

        let pct = pct_encode(canary.as_bytes());
        let b64 = b64_std(canary.as_bytes());
        let json_esc = canary.replace('/', "\\/");

        let entry = json!({
            "step": 1,
            "op": "extract",
            "ok": true,
            "result": {
                "plain": format!("echo:{canary}:end"),
                "pct": format!("echo:{pct}:end"),
                "b64": format!("echo:{b64}:end"),
                "json_esc": format!("echo:{json_esc}:end"),
            },
            "error": {
                "code": "STEP_FAILED",
                "message": format!("bad {canary} / {pct} / {b64} / {json_esc}"),
                "details": { "hint": canary, "nextStep": { "kind": "x", "message": pct } }
            }
        });
        let bounded = bound_step_result_with(entry, &reg);
        let serialized = serde_json::to_string(&bounded).unwrap();
        assert!(!serialized.contains(canary), "plain leaked: {serialized}");
        assert!(!serialized.contains(&pct), "pct leaked: {serialized}");
        assert!(!serialized.contains(&b64), "b64 leaked: {serialized}");
        assert!(
            !serialized.contains(&json_esc),
            "json_esc leaked: {serialized}"
        );
        assert!(serialized.contains("[REDACTED]"));

        // Secret straddling the 512-char error.message bound: redact
        // BEFORE truncation so no fragment survives.
        let mut raw_msg = "a".repeat(506);
        raw_msg.push_str(canary);
        let mut reply = json!({
            "ok": false,
            "error": { "code": "STEP_FAILED", "message": raw_msg }
        });
        reg.redact_value(&mut reply);
        let truncated: String = reply["error"]["message"]
            .as_str()
            .unwrap()
            .chars()
            .take(512)
            .collect();
        assert!(
            !truncated.contains(&canary[..6]),
            "fragment leaked: {truncated}"
        );
        assert!(!truncated.contains(canary));

        // Secret straddling the 4096-byte step result bound: redact
        // BEFORE serializing/bounding so neither output nor hash
        // sees the secret.
        let mut big_text = "x".repeat(4080);
        big_text.push_str(canary);
        let big = bound_step_result_with(json!({"text": big_text}), &reg);
        let big_s = serde_json::to_string(&big).unwrap();
        assert_eq!(big["truncated"], true);
        assert!(!big_s.contains(canary));
        assert!(!big_s.contains(&canary[..6]));
    }

    #[test]
    fn scrub_preserves_secret_ref_id_and_redacts_secret_values() {
        let scrubbed = scrub_step_value(&json!({
            "filled": true,
            "confirmed": true,
            "secretRef": "bank-login",
            "secret": "nope",
            "password": "nope",
            "length": 14,
        }));
        assert_eq!(scrubbed["secretRef"], "bank-login");
        assert_eq!(scrubbed["secret"], "[redacted]");
        assert_eq!(scrubbed["password"], "[redacted]");
        assert_eq!(scrubbed["length"], 14);
    }

    #[test]
    fn journal_and_task_finished_never_contain_canary() {
        let canary = "Canary!Pw/99=x";
        let mut reg = crate::engine::SecretRegistry::new();
        reg.register(canary).unwrap();
        let tasks = parse_tasks(
            "{\"id\":\"login-1\",\"origin\":\"http://127.0.0.1:8080\",\"effect\":\"mutating\",\"idempotencyKey\":\"idem-login-0001\",\"steps\":[{\"op\":\"fill\",\"selector\":\"#pass\",\"secretRef\":\"bank-login\"}]}\n",
            &cfg(),
        )
        .unwrap();
        let spec = spec_hash(&tasks);
        let path = temp_journal("secret-canary");
        let mut journal = Journal::create(&path, &spec, &tasks, &cfg()).unwrap();
        let mut outcome = Outcome::pre_terminal(&tasks[0], "succeeded", Some("h".to_string()));
        outcome.step_results.push(bound_step_result_with(
            json!({"step": 1, "op": "fill", "ok": true, "result": {"filled": true, "secretRef": "bank-login", "echo": canary}}),
            &reg,
        ));
        journal
            .append("terminal", terminal_fields(&tasks[0], &outcome))
            .unwrap();
        let journal_bytes = std::fs::read_to_string(&path).unwrap();
        assert!(!journal_bytes.contains(canary));

        let finished = task_finished_json("run-1", &tasks[0], &outcome, None, &reg);
        let finished_str = serde_json::to_string(&finished).unwrap();
        assert!(finished_str.contains("bank-login"));
        assert!(!finished_str.contains(canary));
        assert!(finished_str.contains("[REDACTED]"));
    }

    #[test]
    fn gate_refuses_observe_fields_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("bundles.jsonl");
        let now = crate::bundle::now_unix();
        let manifest = crate::bundle::Manifest {
            task: "Parallel observeFields refusal".into(),
            currency: None,
            expires_unix: now + 3600,
            chunks: vec![crate::bundle::Chunk {
                title: "Read".into(),
                sites: vec!["http://127.0.0.1:19471".into()],
                actions: vec!["navigate".into(), "observe".into()],
                budget_minor: None,
                observe_fields: Some(crate::bundle::ObserveGrant {
                    fields: vec![crate::bundle::ObserveField::Role],
                    max_observes: 2,
                    max_bytes: 256,
                }),
                sends: None,
                files: None,
            }],
        };
        let mut b = crate::bundle::Bundle::declare(manifest, now).unwrap();
        b.approve_for(&store, now).unwrap();
        let id = b.id.clone();
        crate::bundle::append_bundle(&store, &b).unwrap();

        let prev = std::env::var_os("NEXUS_HOME");
        std::env::set_var("NEXUS_HOME", dir.path());
        let tasks = parse_tasks(
            "{\"id\":\"t1\",\"origin\":\"http://127.0.0.1:19471\",\"effect\":\"read\",\"steps\":[{\"op\":\"observe\",\"fields\":[\"role\"]}]}\n",
            &cfg(),
        )
        .unwrap();
        let mut c = cfg();
        c.bundle = Some(id);
        let res = resolve_gate(&tasks, &c);
        match prev {
            Some(v) => std::env::set_var("NEXUS_HOME", v),
            None => std::env::remove_var("NEXUS_HOME"),
        }
        let err = res.unwrap_err();
        assert_eq!(err.code, "PARALLEL_BUNDLE_BUDGET_FORBIDDEN");
        assert_eq!(err.exit, 2);
    }

    fn fake_worker(name: &str, script: &str) -> (Worker, PathBuf, PathBuf, Registry) {
        let root = std::env::temp_dir().join(format!("nxpar-fw-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("w1");
        let profile_root = dir.join("p");
        make_private_dir(&profile_root).unwrap();
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script])
            .env("NEXUS_PROFILE_ROOT", &profile_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        unsafe {
            cmd.pre_exec(|| {
                if libc::setpgid(0, 0) != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn().unwrap();
        let pid = child.id();
        let registry: Registry = Arc::new(Mutex::new(HashMap::new()));
        registry.lock().unwrap().insert(1, pid);
        let stdin = child.stdin.take();
        let mut stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel::<LineEvent>();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                match stdout.read(&mut chunk) {
                    Ok(0) | Err(_) => {
                        let _ = tx.send(LineEvent::Eof);
                        return;
                    }
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                            let line: Vec<u8> = buf.drain(..=pos).collect();
                            let text = String::from_utf8_lossy(&line).trim_end().to_string();
                            if tx.send(LineEvent::Line(text)).is_err() {
                                return;
                            }
                        }
                    }
                }
            }
        });
        let worker = Worker {
            id: 1,
            pid,
            child,
            stdin,
            lines: rx,
            dir,
            pin: None,
            has_secrets: false,
            tasks_served: 0,
        };
        (worker, root, profile_root, registry)
    }

    fn mutating_browser_task() -> Task {
        Task {
            seq: 0,
            id: "t1".to_string(),
            origin: "http://127.0.0.1:8080".to_string(),
            idempotency_key: Some("idem-00000001".to_string()),
            effect: Effect::Mutating,
            steps: vec![json!({"op": "navigate", "url": "http://127.0.0.1:8080/x"})],
            timeout_ms: Some(2000),
            depends_on: Vec::new(),
        }
    }

    #[test]
    fn slow_ping_beyond_warm_cap_within_task_deadline_succeeds() {
        let script = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"op":"ping"'*)
      sleep 0.2
      printf '{"id":"%s","ok":true,"op":"ping","result":{"prelaunch":"ready"}}\n' "$id"
      ;;
    *'"op":"reset"'*)
      printf '{"id":"%s","ok":true,"op":"reset","result":{"reset":true,"isolation":"fresh_context","browserRunning":true,"cookiesCleared":true}}\n' "$id"
      ;;
    *'"op":"exit"'*)
      printf '{"id":"%s","ok":true,"op":"exit","result":{}}\n' "$id"
      exit 0
      ;;
    *)
      printf '{"id":"%s","ok":true,"op":"navigate","result":{"url":"http://127.0.0.1:8080/x"}}\n' "$id"
      ;;
  esac
done
"#;
        let (worker, root, _profile_root, registry) = fake_worker("slow-ping", script);
        let (outcome, returned) = run_task_with_warm_cap(
            worker,
            mutating_browser_task(),
            2000,
            0,
            Arc::new(AtomicBool::new(false)),
            Arc::clone(&registry),
            Arc::new(crate::engine::SecretRegistry::new()),
            Duration::from_millis(50),
        );
        assert_eq!(outcome.status, "succeeded", "outcome: {outcome:?}");
        assert!(outcome.reset_verified, "outcome: {outcome:?}");
        let returned = returned.expect("verified reset returns worker to pool");
        assert_eq!(returned.tasks_served, 1);
        recycle_worker(returned, &registry);
        let _ = std::fs::remove_dir_all(&root);
        assert!(outcome.warm_ready);
        assert_eq!(outcome.steps_succeeded, 1);
        assert!(outcome.code.is_none());
    }

    fn reset_script(isolation: &str) -> String {
        reset_script_with(isolation, true)
    }

    fn reset_script_with(isolation: &str, cookies_cleared: bool) -> String {
        format!(
            r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"op":"ping"'*)
      printf '{{"id":"%s","ok":true,"op":"ping","result":{{"prelaunch":"ready"}}}}\n' "$id"
      ;;
    *'"op":"reset"'*)
      printf '{{"id":"%s","ok":true,"op":"reset","result":{{"reset":true,"isolation":"{isolation}","browserRunning":true,"cookiesCleared":{cookies_cleared}}}}}\n' "$id"
      ;;
    *'"op":"exit"'*)
      printf '{{"id":"%s","ok":true,"op":"exit","result":{{}}}}\n' "$id"
      exit 0
      ;;
    *)
      printf '{{"id":"%s","ok":true,"op":"navigate","result":{{"url":"http://127.0.0.1:8080/x"}}}}\n' "$id"
      ;;
  esac
done
"#
        )
    }

    fn run_reusable(worker: Worker, registry: &Registry, reuse: bool) -> (Outcome, Option<Worker>) {
        run_task_core(
            worker,
            mutating_browser_task(),
            2000,
            0,
            Arc::new(AtomicBool::new(false)),
            Arc::clone(registry),
            Arc::new(crate::engine::SecretRegistry::new()),
            Duration::from_millis(500),
            reuse,
        )
    }

    #[test]
    fn warm_reuse_keeps_worker_after_isolated_reset_and_serves_next_task() {
        let (worker, root, _p, registry) = fake_worker("reuse-ok", &reset_script("fresh_context"));
        let (first, kept) = run_reusable(worker, &registry, true);
        assert_eq!(first.status, "succeeded", "{first:?}");
        let worker = kept.expect("isolated reset keeps the warm worker");
        let pid = worker.pid;
        let (second, kept) = run_reusable(worker, &registry, true);
        assert_eq!(second.status, "succeeded", "{second:?}");
        let worker = kept.expect("still reusable");
        assert_eq!(
            worker.pid, pid,
            "same warm worker process served both tasks"
        );
        recycle_worker(worker, &registry);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn warm_reuse_recycles_unless_reset_proves_fresh_context() {
        for iso in ["browser_closed", "", "about_blank"] {
            let (worker, root, _p, registry) = fake_worker("reuse-no", &reset_script(iso));
            let (outcome, kept) = run_reusable(worker, &registry, true);
            assert_eq!(outcome.status, "succeeded");
            assert!(kept.is_none(), "isolation {iso:?} must not be reused");
            assert!(registry.lock().unwrap().is_empty(), "worker recycled");
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    /// Both proofs are needed: a new context whose cookie jar was not
    /// read back empty is not reused either.
    #[test]
    fn warm_reuse_needs_fresh_context_and_empty_cookie_jar() {
        let (worker, root, _p, registry) =
            fake_worker("reuse-jar", &reset_script_with("fresh_context", false));
        let (outcome, kept) = run_reusable(worker, &registry, true);
        assert_eq!(outcome.status, "succeeded");
        assert!(!outcome.reset_verified);
        assert!(kept.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn warm_reuse_stops_at_the_task_cap_and_for_secret_workers() {
        for (label, secrets, served) in [
            ("reuse-cap", false, MAX_WORKER_TASKS),
            ("reuse-secret", true, 0),
        ] {
            let (mut worker, root, _p, registry) =
                fake_worker(label, &reset_script("fresh_context"));
            worker.has_secrets = secrets;
            worker.tasks_served = served;
            let (outcome, kept) = run_reusable(worker, &registry, true);
            assert_eq!(outcome.status, "succeeded");
            assert!(kept.is_none(), "{label} must be recycled");
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn warm_reuse_off_never_keeps_worker() {
        let (worker, root, _p, registry) = fake_worker("reuse-off", &reset_script("fresh_context"));
        let (_outcome, kept) = run_reusable(worker, &registry, false);
        assert!(kept.is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn warm_reuse_flag_parses_for_run_only() {
        let cmd = parse_cli(&args(&["run", "t.jsonl", "--journal", "j", "--warm-reuse"])).unwrap();
        match cmd {
            Cmd::Run { cfg, .. } => assert!(cfg.warm_reuse),
            _ => panic!("expected run"),
        }
        assert!(parse_cli(&args(&["validate", "t.jsonl", "--warm-reuse"])).is_err());
        let cmd = parse_cli(&args(&["run", "t.jsonl", "--journal", "j"])).unwrap();
        match cmd {
            Cmd::Run { cfg, .. } => assert!(!cfg.warm_reuse, "reuse is opt-in"),
            _ => panic!("expected run"),
        }
    }

    #[test]
    fn transport_failure_before_first_step_is_failed_not_unknown() {
        // Crash during warm ping before any step is dispatched.
        let (worker, root, _profile_root, registry) = fake_worker("crash-pre-step", "exit 1");
        let (outcome, returned) = run_task_with_warm_cap(
            worker,
            mutating_browser_task(),
            2000,
            0,
            Arc::new(AtomicBool::new(false)),
            registry,
            Arc::new(crate::engine::SecretRegistry::new()),
            Duration::from_millis(50),
        );
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(outcome.status, "failed", "outcome: {outcome:?}");
        assert_ne!(outcome.status, "unknown");
        assert_eq!(
            outcome.code.as_deref(),
            Some("WORKER_CRASH_BEFORE_DISPATCH")
        );
        assert!(outcome
            .message
            .as_deref()
            .unwrap_or("")
            .contains("no step was dispatched"));
        assert!(returned.is_none(), "crashed worker never reused");

        // Timeout during warm ping before any step is dispatched.
        let (worker, root, _profile_root, registry) = fake_worker("timeout-pre-step", "sleep 5");
        let (outcome, returned) = run_task_with_warm_cap(
            worker,
            mutating_browser_task(),
            150,
            1,
            Arc::new(AtomicBool::new(false)),
            registry,
            Arc::new(crate::engine::SecretRegistry::new()),
            Duration::from_millis(50),
        );
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(outcome.status, "failed", "outcome: {outcome:?}");
        assert_ne!(outcome.status, "unknown");
        assert_eq!(
            outcome.code.as_deref(),
            Some("WORKER_TIMEOUT_BEFORE_DISPATCH")
        );
        assert!(returned.is_none(), "timed-out worker never reused");
        assert!(outcome
            .message
            .as_deref()
            .unwrap_or("")
            .contains("no step was dispatched"));
    }

    #[test]
    fn worker_reuse_eligibility_matrix() {
        // Clean, secret-free, under cap: eligible.
        assert!(reuse_eligible(false, true, false, 0));
        assert!(reuse_eligible(false, true, false, MAX_WORKER_TASKS - 1));
        // Ever held secrets: never.
        assert!(!reuse_eligible(true, true, false, 0));
        // Transport error: never.
        assert!(!reuse_eligible(false, false, false, 0));
        // Cancelled run: never.
        assert!(!reuse_eligible(false, true, true, 0));
        // At cap: respawn.
        assert!(!reuse_eligible(false, true, false, MAX_WORKER_TASKS));
        // Reset reply must prove isolation.
        let good = json!({"ok": true, "result": {"reset": true,
            "browserRunning": true, "cookiesCleared": true}});
        assert!(reset_reply_verified(&good, true));
        let uncleared = json!({"ok": true, "result": {"reset": true,
            "browserRunning": true, "cookiesCleared": false}});
        assert!(!reset_reply_verified(&uncleared, true));
        assert!(!reset_reply_verified(&uncleared, false));
        let no_browser = json!({"ok": true, "result": {"reset": true,
            "browserRunning": false, "cookiesCleared": false}});
        assert!(!reset_reply_verified(&no_browser, true));
        assert!(reset_reply_verified(&no_browser, false));
        let failed = json!({"ok": false, "result": {"reset": true,
            "cookiesCleared": true}});
        assert!(!reset_reply_verified(&failed, true));
        let missing = json!({"ok": true, "result": {}});
        assert!(!reset_reply_verified(&missing, false));
    }

    #[test]
    fn killed_worker_removes_profile_root() {
        let script = r#"
mkdir -p "$NEXUS_PROFILE_ROOT/nx-leaked"
touch "$NEXUS_PROFILE_ROOT/nx-leaked/SingletonSocket"
trap '' TERM
sleep 30
"#;
        let (worker, root, profile_root, registry) = fake_worker("kill-profile-root", script);
        let marker = profile_root.join("nx-leaked/SingletonSocket");
        let wait_until = Instant::now() + Duration::from_secs(2);
        while !marker.exists() && Instant::now() < wait_until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(marker.exists(), "fake worker should create profile dir");
        let worker_dir = worker.dir.clone();
        recycle_worker(worker, &registry);
        assert!(!profile_root.exists(), "profile root must be removed");
        assert!(!worker_dir.exists(), "worker dir must be removed");
        let _ = std::fs::remove_dir_all(&root);
    }
}
