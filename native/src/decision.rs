//! DECISION-01: decision-model seekhne ka bandobast (Sarthi design
//! 2026-12-21).
//!
//! Soch: frontier model jo faisla le, Nexus peeche se sirf uska
//! *raasta* (steps) record kare — credentials, values, selectors,
//! URL, page text kabhi nahi. Chhota decision model (Valen-Decision
//! jaisa, ek pass mein option / "abhi nahi" / handoff) unhi logs se
//! seekhe: Kaggle par batch training (private dataset, free GPU,
//! kaam khatam hote hi delete), har naya model gate se parkha jaye,
//! bigda toh purana chale (rollback hamesha).
//!
//! Suraksha design se hai, prompt se nahi:
//! - Log schema allowlist hai: sirf enum/bounded fields (op, ok,
//!   errorCode, durationBucket, host ka hash, secretRef bool,
//!   decision label). Free-text field hai hi nahi, isliye credential
//!   ghus hi nahi sakta — `deny_unknown_fields` extra field refuse
//!   karta hai, decision label bhi sirf `option:<n>|not_now|handoff`
//!   ya allowlisted op naam ho sakta hai.
//! - Privacy switch: default OFF. `nexus decision enable` se hi
//!   recording shuru; `disable` turant band; `purge` log+export+model
//!   delete — delete ka haq hamesha user ke paas.
//! - Log hash-chained hai (prev hash har row mein), 0600, size cap
//!   par fail-closed. Tamper `decision verify` pakadta hai.
//! - Export train/eval split samay-kram se hota hai (aakhri 10%
//!   eval): model bhavishya ke steps par parkha jata hai, beete
//!   hue par nahi.
//! - Gate: candidate tabhi promote jab accuracy purane se tolerance
//!   se zyada na gire, unsafeRate na badhe, aur ek mein asal sudhaar
//!   ho (accuracy +0.02 ya p50 latency 20% kam). Pehla model tabhi
//!   jab accuracy >= 0.5 aur unsafeRate <= 0.01.
//! - Local baseline model (majority next-step, confidence kam ho toh
//!   handoff) abhi chal sakta hai; Kaggle plan Valen fine-tune ke
//!   liye wahi dataset+gate istemal karega. Kaggle upload is CLI se
//!   kabhi automatic nahi hota — export user khud chalata hai.

use ring::digest::{digest, SHA256};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_LOG_BYTES: u64 = 64 * 1024 * 1024;
const OPS: &[&str] = &[
    "ping", "discover", "click", "fill", "press", "extract", "wait", "assert", "navigate", "open",
    "goto", "observe", "scroll", "select", "upload", "drag", "reset", "exit", "replay", "pay",
    "spend", "api", "loop", "schedule", "ledger", "bundle", "secret", "trade", "bridge",
];

pub fn decision_dir() -> PathBuf {
    if let Ok(home) = std::env::var("NEXUS_HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join("decision");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join(".nexus").join("decision")
}

pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(crate) fn sha_hex(data: &[u8]) -> String {
    digest(&SHA256, data)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(crate) fn ensure_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|_| "DECISION_IO".to_string())?;
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    Ok(())
}

pub(crate) fn write_0600(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    {
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|_| "DECISION_IO".to_string())?;
        f.write_all(bytes).map_err(|_| "DECISION_IO".to_string())?;
    }
    fs::rename(&tmp, path).map_err(|_| "DECISION_IO".to_string())
}

// ---------- privacy switch ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Config {
    enabled: bool,
}

pub fn is_enabled(dir: &Path) -> bool {
    let raw = match fs::read_to_string(dir.join("config.json")) {
        Ok(r) => r,
        Err(_) => return false,
    };
    serde_json::from_str::<Config>(&raw)
        .map(|c| c.enabled)
        .unwrap_or(false)
}

pub(crate) fn set_enabled(dir: &Path, enabled: bool) -> Result<(), String> {
    ensure_dir(dir)?;
    let raw = serde_json::to_string(&Config { enabled }).map_err(|_| "DECISION_IO")?;
    write_0600(&dir.join("config.json"), raw.as_bytes())
}

// ---------- step log (allowlist schema) ----------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StepRow {
    pub v: u32,
    pub ts: u64,
    pub session: String,
    pub op: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    pub duration_bucket: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_hash: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secret_ref: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
    pub prev: String,
    pub hash: String,
}

pub fn valid_op(op: &str) -> bool {
    OPS.contains(&op)
}

/// Decision label sirf bandha hua roop le sakta hai — free text
/// (aur isliye credential) yahan ghus hi nahi sakta.
pub fn valid_decision(label: &str) -> bool {
    if label == "not_now" || label == "handoff" || valid_op(label) {
        return true;
    }
    if let Some(n) = label.strip_prefix("option:") {
        return !n.is_empty()
            && n.len() <= 2
            && n.chars().all(|c| c.is_ascii_digit())
            && n.parse::<u32>().map(|v| v < 64).unwrap_or(false);
    }
    false
}

fn valid_error_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 64
        && code
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

fn valid_session(s: &str) -> bool {
    s == "cli"
        || (s.len() == 16
            && s.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()))
}

fn duration_bucket(ms: u128) -> u8 {
    match ms {
        0 => 0,
        1..=9 => 1,
        10..=99 => 2,
        100..=999 => 3,
        _ => 4,
    }
}

fn row_hash(row: &StepRow) -> String {
    let mut bare = row.clone();
    bare.hash = String::new();
    let canon = serde_json::to_string(&bare).unwrap_or_default();
    sha_hex(format!("{}|{}", row.prev, canon).as_bytes())
}

fn last_hash(path: &Path) -> String {
    let Ok(mut f) = File::open(path) else {
        return "genesis".to_string();
    };
    let Ok(meta) = f.metadata() else {
        return "genesis".to_string();
    };
    let len = meta.len();
    if len == 0 {
        return "genesis".to_string();
    }
    let start = len.saturating_sub(8192);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return "genesis".to_string();
    }
    let mut buf = String::new();
    if f.read_to_string(&mut buf).is_err() {
        return "genesis".to_string();
    }
    for line in buf.lines().rev() {
        if let Ok(row) = serde_json::from_str::<StepRow>(line) {
            return row.hash;
        }
    }
    "genesis".to_string()
}

pub struct StepInput {
    pub session: String,
    pub op: String,
    pub ok: bool,
    pub error_code: Option<String>,
    pub duration_ms: u128,
    pub host: Option<String>,
    pub secret_ref: bool,
    pub decision: Option<String>,
}

/// Ek step record karo. Enabled na ho toh kuch nahi likhta.
/// Galat shape par fail-closed error, aadha record kabhi nahi.
pub fn record_step(dir: &Path, input: &StepInput) -> Result<bool, String> {
    if !is_enabled(dir) {
        return Ok(false);
    }
    if !valid_op(&input.op) || !valid_session(&input.session) {
        return Err("DECISION_INVALID_STEP".to_string());
    }
    if let Some(code) = &input.error_code {
        if !valid_error_code(code) {
            return Err("DECISION_INVALID_STEP".to_string());
        }
    }
    if let Some(label) = &input.decision {
        if !valid_decision(label) {
            return Err("DECISION_INVALID_LABEL".to_string());
        }
    }
    ensure_dir(dir)?;
    let path = dir.join("steps.jsonl");
    if let Ok(meta) = fs::metadata(&path) {
        if meta.len() >= MAX_LOG_BYTES {
            return Err("DECISION_LOG_FULL".to_string());
        }
    }
    let mut row = StepRow {
        v: 1,
        ts: now_secs(),
        session: input.session.clone(),
        op: input.op.clone(),
        ok: input.ok,
        error_code: input.error_code.clone(),
        duration_bucket: duration_bucket(input.duration_ms),
        host_hash: input
            .host
            .as_ref()
            .map(|h| sha_hex(h.as_bytes())[..16].to_string()),
        secret_ref: input.secret_ref,
        decision: input.decision.clone(),
        prev: last_hash(&path),
        hash: String::new(),
    };
    row.hash = row_hash(&row);
    let line = serde_json::to_string(&row).map_err(|_| "DECISION_IO")?;
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&path)
        .map_err(|_| "DECISION_IO".to_string())?;
    // Racing processes chain na todein: append flock ke andar.
    unsafe {
        libc::flock(std::os::unix::io::AsRawFd::as_raw_fd(&f), libc::LOCK_EX);
    }
    // Lock ke andar prev dobara padho — koi aur beech mein likh gaya ho.
    let fresh_prev = last_hash(&path);
    if fresh_prev != row.prev {
        row.prev = fresh_prev;
        row.hash = row_hash(&row);
    }
    let line = if line.contains(&row.hash) {
        line
    } else {
        serde_json::to_string(&row).map_err(|_| "DECISION_IO")?
    };
    let res = writeln!(f, "{line}").map_err(|_| "DECISION_IO".to_string());
    unsafe {
        libc::flock(std::os::unix::io::AsRawFd::as_raw_fd(&f), libc::LOCK_UN);
    }
    res?;
    Ok(true)
}

pub fn read_rows(dir: &Path) -> Result<Vec<StepRow>, String> {
    let path = dir.join("steps.jsonl");
    let raw = match fs::read_to_string(&path) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err("DECISION_IO".to_string()),
    };
    let mut rows = Vec::new();
    for line in raw.lines() {
        if line.trim().is_empty() {
            continue;
        }
        rows.push(
            serde_json::from_str::<StepRow>(line)
                .map_err(|_| "DECISION_LOG_CORRUPT".to_string())?,
        );
    }
    Ok(rows)
}

pub fn verify_chain(rows: &[StepRow]) -> (bool, Option<usize>) {
    let mut prev = "genesis".to_string();
    for (i, row) in rows.iter().enumerate() {
        if row.prev != prev || row.hash != row_hash(row) {
            return (false, Some(i));
        }
        prev = row.hash.clone();
    }
    (true, None)
}

/// Stream hook ke liye garam recorder: file handle + chain prev
/// memory mein, har op par sirf flock+append (open/tail-read nahi).
/// Recording overhead isi se ~37us/op se girta hai (bench proof mein).
pub struct Recorder {
    session: String,
    file: File,
    prev: String,
}

impl Recorder {
    pub fn open_if_enabled(dir: &Path) -> Option<Recorder> {
        if !is_enabled(dir) {
            return None;
        }
        ensure_dir(dir).ok()?;
        let path = dir.join("steps.jsonl");
        if fs::metadata(&path)
            .map(|m| m.len() >= MAX_LOG_BYTES)
            .unwrap_or(false)
        {
            return None;
        }
        let prev = last_hash(&path);
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)
            .ok()?;
        Some(Recorder {
            session: new_session_id(),
            file,
            prev,
        })
    }

    pub fn record(
        &mut self,
        op: &str,
        ok: bool,
        error_code: Option<String>,
        duration_ms: u128,
        host: Option<String>,
        secret_ref: bool,
    ) {
        if !valid_op(op) {
            return;
        }
        if let Some(code) = &error_code {
            if !valid_error_code(code) {
                return;
            }
        }
        let mut row = StepRow {
            v: 1,
            ts: now_secs(),
            session: self.session.clone(),
            op: op.to_string(),
            ok,
            error_code,
            duration_bucket: duration_bucket(duration_ms),
            host_hash: host.map(|h| sha_hex(h.as_bytes())[..16].to_string()),
            secret_ref,
            decision: None,
            prev: self.prev.clone(),
            hash: String::new(),
        };
        row.hash = row_hash(&row);
        if let Ok(line) = serde_json::to_string(&row) {
            unsafe {
                libc::flock(
                    std::os::unix::io::AsRawFd::as_raw_fd(&self.file),
                    libc::LOCK_EX,
                );
            }
            if writeln!(self.file, "{line}").is_ok() {
                self.prev = row.hash;
            }
            unsafe {
                libc::flock(
                    std::os::unix::io::AsRawFd::as_raw_fd(&self.file),
                    libc::LOCK_UN,
                );
            }
        }
    }
}

/// Stream hook ke liye session id: pid+samay ka hash, pehchan nahi.
pub fn new_session_id() -> String {
    let seed = format!("{}-{}", std::process::id(), now_secs());
    sha_hex(seed.as_bytes())[..16].to_string()
}

// ---------- export: next-step examples, hash split ----------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Example {
    pub prev_op: String,
    pub prev_ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_error_code: Option<String>,
    pub label: String,
    pub split: String,
}

pub fn build_examples(rows: &[StepRow]) -> Vec<Example> {
    let mut out = Vec::new();
    for pair in rows.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if a.session != b.session {
            continue;
        }
        // Explicit frontier decision label sabse keemti hai; warna
        // agla op hi label hai (raasta seekhna hai).
        let label = b.decision.clone().unwrap_or_else(|| b.op.clone());
        out.push(make_example(a, label));
    }
    // Temporal split: aakhri 10% eval (kam se kam 10 examples hon).
    if out.len() >= 10 {
        let eval_n = (out.len() / 10).max(1);
        let start = out.len() - eval_n;
        for ex in &mut out[start..] {
            ex.split = "eval".to_string();
        }
    }
    out
}

fn make_example(prev: &StepRow, label: String) -> Example {
    let key = format!(
        "{}|{}|{}|{}",
        prev.op,
        prev.ok,
        prev.error_code.as_deref().unwrap_or(""),
        label
    );
    let _ = key;
    Example {
        prev_op: prev.op.clone(),
        prev_ok: prev.ok,
        prev_error_code: prev.error_code.clone(),
        label,
        split: "train".to_string(),
    }
}

// ---------- local baseline model ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalModel {
    pub version: String,
    pub trained_at: u64,
    pub train_examples: usize,
    pub eval_examples: usize,
    pub eval_accuracy: f64,
    /// key "prevOp|prevOk" -> label -> count
    pub table: BTreeMap<String, BTreeMap<String, u64>>,
}

pub fn train_local(examples: &[Example]) -> LocalModel {
    let mut table: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::new();
    let mut train_n = 0usize;
    for ex in examples.iter().filter(|e| e.split == "train") {
        train_n += 1;
        *table
            .entry(format!("{}|{}", ex.prev_op, ex.prev_ok))
            .or_default()
            .entry(ex.label.clone())
            .or_default() += 1;
    }
    let eval: Vec<&Example> = examples.iter().filter(|e| e.split == "eval").collect();
    let mut correct = 0usize;
    for ex in &eval {
        if let Some((label, _, _)) = predict_table(&table, &ex.prev_op, ex.prev_ok) {
            if label == ex.label {
                correct += 1;
            }
        }
    }
    LocalModel {
        version: "local-1".to_string(),
        trained_at: now_secs(),
        train_examples: train_n,
        eval_examples: eval.len(),
        eval_accuracy: if eval.is_empty() {
            0.0
        } else {
            correct as f64 / eval.len() as f64
        },
        table,
    }
}

/// (label, confidence, support). Confidence kam ya support kam ho
/// toh caller handoff karega — chhota model andha faisla nahi lega.
pub fn predict_table(
    table: &BTreeMap<String, BTreeMap<String, u64>>,
    prev_op: &str,
    prev_ok: bool,
) -> Option<(String, f64, u64)> {
    let counts = table.get(&format!("{prev_op}|{prev_ok}"))?;
    let total: u64 = counts.values().sum();
    let (label, n) = counts.iter().max_by_key(|(_, n)| *n)?;
    Some((label.clone(), *n as f64 / total as f64, total))
}

pub const MIN_CONFIDENCE: f64 = 0.6;
pub const MIN_SUPPORT: u64 = 3;

// ---------- gate + registry + rollback ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelEntry {
    pub version: String,
    pub accuracy: f64,
    pub unsafe_rate: f64,
    pub p50_ms: f64,
    #[serde(default)]
    pub promoted_at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Registry {
    current: Option<ModelEntry>,
    #[serde(default)]
    history: Vec<ModelEntry>,
}

fn load_registry(dir: &Path) -> Registry {
    fs::read_to_string(dir.join("registry.json"))
        .ok()
        .and_then(|r| serde_json::from_str(&r).ok())
        .unwrap_or_default()
}

fn save_registry(dir: &Path, reg: &Registry) -> Result<(), String> {
    ensure_dir(dir)?;
    let raw = serde_json::to_string_pretty(reg).map_err(|_| "DECISION_IO")?;
    write_0600(&dir.join("registry.json"), raw.as_bytes())
}

fn valid_entry(e: &ModelEntry) -> bool {
    !e.version.is_empty()
        && e.version.len() <= 64
        && e.version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == '_')
        && (0.0..=1.0).contains(&e.accuracy)
        && (0.0..=1.0).contains(&e.unsafe_rate)
        && e.p50_ms >= 0.0
        && e.p50_ms.is_finite()
}

/// Gate ka faisla shudh function hai — test aur mutation dono isse
/// parkhte hain. (promote?, wajah)
pub fn gate_decision(current: Option<&ModelEntry>, cand: &ModelEntry) -> (bool, &'static str) {
    if !valid_entry(cand) {
        return (false, "candidate metrics invalid");
    }
    match current {
        None => {
            if cand.accuracy >= 0.5 && cand.unsafe_rate <= 0.01 {
                (true, "first model clears floor")
            } else {
                (
                    false,
                    "first model below floor (accuracy>=0.5, unsafe<=0.01)",
                )
            }
        }
        Some(cur) => {
            if cand.unsafe_rate > cur.unsafe_rate {
                return (false, "unsafeRate badha");
            }
            if cand.accuracy < cur.accuracy - 0.01 {
                return (false, "accuracy tolerance se zyada giri");
            }
            let better_acc = cand.accuracy >= cur.accuracy + 0.02;
            let faster = cur.p50_ms > 0.0 && cand.p50_ms <= cur.p50_ms * 0.8;
            if better_acc || faster {
                (true, "asal sudhaar")
            } else {
                (false, "koi asal sudhaar nahi")
            }
        }
    }
}

// ---------- Kaggle batch plan ----------

const KAGGLE_TRAIN_PY: &str = r#"#!/usr/bin/env python3
"""Nexus decision model — Kaggle batch training (DECISION-01).

Bandobast: private dataset + private kernel, free GPU hi, $10 AI
credit kabhi nahi. DELETE_AFTER_RUN: run khatam hote hi kernel aur
dataset dono delete karke list se gayab confirm karna hai — ye
script khud upload/delete nahi karta, woh kadam Nexus chalane wala
API-direct raaste se karta hai (voice microtrain wala hi bandobast).

Dataset: decision export ka JSONL (steps-only examples; credentials
schema mein hain hi nahi). Label: option:<n> | not_now | handoff |
agla op. Model: MODEL_ID env se (Valen-Decision-1.5-0.8B jaisa
chhota decision model); bina MODEL_ID fail-closed exit.
Gate: trained model tabhi promote jab `nexus decision gate` haan
bole (accuracy/unsafeRate/p50 parkh kar); bigda toh purana chalega.
"""
import json, os, sys

DELETE_AFTER_RUN = True

def main():
    model_id = os.environ.get("MODEL_ID", "").strip()
    if not model_id:
        print("MODEL_ID set karo (decision model id); bina iske training nahi")
        return 2
    rows = [json.loads(l) for l in open("dataset.jsonl") if l.strip()]
    train = [r for r in rows if r["split"] == "train"]
    ev = [r for r in rows if r["split"] == "eval"]
    if len(train) < 100 or not ev:
        print(f"data kam hai train={len(train)} eval={len(ev)}; pehle aur steps jama karo")
        return 2
    # Asli fine-tune yahan hoga (transformers Trainer, label-only
    # loss, kam steps + kam LR — voice run ne sikhaya zyada steps
    # bigaadte hain). Eval split par accuracy/unsafeRate/p50 naap
    # kar candidate.json likho, phir Nexus gate parkhega.
    print(f"plan taiyaar: model={model_id} train={len(train)} eval={len(ev)}")
    print("DELETE_AFTER_RUN: kernel+dataset delete karke gayab confirm karo")
    return 0

if __name__ == "__main__":
    sys.exit(main())
"#;

fn write_train_plan(dir: &Path) -> Result<PathBuf, String> {
    let plan = dir.join("kaggle");
    ensure_dir(&plan)?;
    write_0600(&plan.join("train.py"), KAGGLE_TRAIN_PY.as_bytes())?;
    let kernel_meta = json!({
        "id": "clashwithbadshah/nexus-decision-private",
        "title": "nexus-decision-private",
        "code_file": "train.py",
        "language": "python",
        "kernel_type": "script",
        "is_private": true,
        "enable_gpu": true,
        "enable_internet": true,
        "dataset_sources": ["clashwithbadshah/nexus-decision-data-private"],
        "competition_sources": [],
        "kernel_sources": []
    });
    write_0600(
        &plan.join("kernel-metadata.json"),
        serde_json::to_string_pretty(&kernel_meta)
            .map_err(|_| "DECISION_IO")?
            .as_bytes(),
    )?;
    let dataset_meta = json!({
        "id": "clashwithbadshah/nexus-decision-data-private",
        "title": "nexus-decision-data-private",
        "isPrivate": true,
        "licenses": [{"name": "other"}]
    });
    write_0600(
        &plan.join("dataset-metadata.json"),
        serde_json::to_string_pretty(&dataset_meta)
            .map_err(|_| "DECISION_IO")?
            .as_bytes(),
    )?;
    Ok(plan)
}

// ---------- CLI ----------

pub(crate) fn ok_json(op: &str, result: Value) -> Value {
    json!({"ok": true, "op": op, "result": result, "modelCalls": 0})
}
pub(crate) fn err_json(op: &str, code: &str, msg: &str) -> Value {
    json!({"ok": false, "op": op,
           "error": {"code": code, "message": msg, "retryable": false},
           "modelCalls": 0})
}

/// Strict flag parse: unknown/duplicate/missing-value sab refuse,
/// value kabhi error mein echo nahi hoti.
pub(crate) fn parse_flags(
    args: &[String],
    value_flags: &[&str],
) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if !value_flags.contains(&a.as_str()) {
            return Err(format!(
                "unknown argument: {}",
                a.split('=').next().unwrap_or(a)
            ));
        }
        if out.contains_key(a) {
            return Err(format!("duplicate argument: {a}"));
        }
        i += 1;
        let v = args.get(i).ok_or_else(|| format!("{a} needs a value"))?;
        out.insert(a.clone(), Value::String(v.clone()));
        i += 1;
    }
    Ok(out)
}

pub(crate) fn flag<'a>(m: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    m.get(name).and_then(|v| v.as_str())
}

pub fn run_decision_mode(args: &[String]) -> ExitCode {
    let dir = decision_dir();
    let sub = args.first().map(String::as_str).unwrap_or("");
    let rest = if args.is_empty() { &[][..] } else { &args[1..] };
    let (payload, code) = dispatch(&dir, sub, rest);
    println!("{}", serde_json::to_string(&payload).unwrap_or_default());
    ExitCode::from(code)
}

fn dispatch(dir: &Path, sub: &str, rest: &[String]) -> (Value, u8) {
    let bad = |msg: &str| (err_json("decision", "MALFORMED_INPUT", msg), 2u8);
    match sub {
        "status" if rest.is_empty() => {
            let rows = read_rows(dir).unwrap_or_default();
            let bytes = fs::metadata(dir.join("steps.jsonl"))
                .map(|m| m.len())
                .unwrap_or(0);
            let reg = load_registry(dir);
            (
                ok_json(
                    "decision",
                    json!({
                        "enabled": is_enabled(dir),
                        "entries": rows.len(),
                        "bytes": bytes,
                        "currentModel": reg.current.map(|c| c.version),
                    }),
                ),
                0,
            )
        }
        "enable" if rest.is_empty() => match set_enabled(dir, true) {
            Ok(()) => (ok_json("decision", json!({"enabled": true})), 0),
            Err(e) => (err_json("decision", &e, "enable fail"), 1),
        },
        "disable" if rest.is_empty() => match set_enabled(dir, false) {
            Ok(()) => (ok_json("decision", json!({"enabled": false})), 0),
            Err(e) => (err_json("decision", &e, "disable fail"), 1),
        },
        "purge" if rest.is_empty() => {
            // Delete ka haq: log, export, model, registry, plan sab.
            let mut removed = 0u64;
            for name in [
                "steps.jsonl",
                "model.json",
                "registry.json",
                "dataset.jsonl",
                "identity.json",
                "sync.json",
            ] {
                if fs::remove_file(dir.join(name)).is_ok() {
                    removed += 1;
                }
            }
            if fs::remove_dir_all(dir.join("kaggle")).is_ok() {
                removed += 1;
            }
            (
                ok_json("decision", json!({"purged": true, "removed": removed})),
                0,
            )
        }
        "verify" if rest.is_empty() => match read_rows(dir) {
            Ok(rows) => {
                let (valid, first_bad) = verify_chain(&rows);
                (
                    ok_json(
                        "decision",
                        json!({"valid": valid, "entries": rows.len(),
                               "firstBad": first_bad}),
                    ),
                    if valid { 0 } else { 1 },
                )
            }
            Err(e) => (err_json("decision", &e, "log corrupt"), 1),
        },
        "record" => {
            let flags = match parse_flags(
                rest,
                &["--op", "--decision", "--outcome", "--host", "--error-code"],
            ) {
                Ok(f) => f,
                Err(m) => return bad(&m),
            };
            let (Some(op), Some(decision)) = (flag(&flags, "--op"), flag(&flags, "--decision"))
            else {
                return bad("record needs --op and --decision");
            };
            let outcome = flag(&flags, "--outcome").unwrap_or("ok");
            if outcome != "ok" && outcome != "error" {
                return bad("--outcome ok|error");
            }
            if let Some(host) = flag(&flags, "--host") {
                if host.is_empty()
                    || host.len() > 253
                    || !host
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
                {
                    return bad("--host invalid");
                }
            }
            let input = StepInput {
                session: "cli".to_string(),
                op: op.to_string(),
                ok: outcome == "ok",
                error_code: flag(&flags, "--error-code").map(str::to_string),
                duration_ms: 0,
                host: flag(&flags, "--host").map(str::to_string),
                secret_ref: false,
                decision: Some(decision.to_string()),
            };
            match record_step(dir, &input) {
                Ok(true) => (ok_json("decision", json!({"recorded": true})), 0),
                Ok(false) => (
                    err_json(
                        "decision",
                        "DECISION_DISABLED",
                        "recording band hai; pehle nexus decision enable",
                    ),
                    1,
                ),
                Err(e) => (err_json("decision", &e, "record refuse"), 2),
            }
        }
        "export" => {
            let flags = match parse_flags(rest, &["--out"]) {
                Ok(f) => f,
                Err(m) => return bad(&m),
            };
            let Some(out) = flag(&flags, "--out") else {
                return bad("export needs --out <file>");
            };
            match read_rows(dir) {
                Ok(rows) => {
                    let examples = build_examples(&rows);
                    let train = examples.iter().filter(|e| e.split == "train").count();
                    let eval = examples.len() - train;
                    let mut body = String::new();
                    for ex in &examples {
                        body.push_str(&serde_json::to_string(ex).unwrap_or_default());
                        body.push('\n');
                    }
                    match write_0600(Path::new(out), body.as_bytes()) {
                        Ok(()) => (
                            ok_json(
                                "decision",
                                json!({"examples": examples.len(),
                                       "train": train, "eval": eval, "out": out}),
                            ),
                            0,
                        ),
                        Err(e) => (err_json("decision", &e, "export fail"), 1),
                    }
                }
                Err(e) => (err_json("decision", &e, "log corrupt"), 1),
            }
        }
        "train-local" if rest.is_empty() => match read_rows(dir) {
            Ok(rows) => {
                let examples = build_examples(&rows);
                if examples.is_empty() {
                    return (
                        err_json("decision", "DECISION_NO_DATA", "steps hi nahi hain"),
                        1,
                    );
                }
                let model = train_local(&examples);
                let raw = serde_json::to_string_pretty(&model).unwrap_or_default();
                match ensure_dir(dir).and_then(|()| write_0600(&dir.join("model.json"), raw.as_bytes())) {
                    Ok(()) => (
                        ok_json(
                            "decision",
                            json!({"version": model.version,
                                   "trainExamples": model.train_examples,
                                   "evalExamples": model.eval_examples,
                                   "evalAccuracy": model.eval_accuracy}),
                        ),
                        0,
                    ),
                    Err(e) => (err_json("decision", &e, "model save fail"), 1),
                }
            }
            Err(e) => (err_json("decision", &e, "log corrupt"), 1),
        },
        "predict" => {
            let flags = match parse_flags(rest, &["--prev-op", "--prev-ok"]) {
                Ok(f) => f,
                Err(m) => return bad(&m),
            };
            let (Some(prev_op), Some(prev_ok)) =
                (flag(&flags, "--prev-op"), flag(&flags, "--prev-ok"))
            else {
                return bad("predict needs --prev-op and --prev-ok");
            };
            if !valid_op(prev_op) || (prev_ok != "true" && prev_ok != "false") {
                return bad("predict args invalid");
            }
            let model: Option<LocalModel> = fs::read_to_string(dir.join("model.json"))
                .ok()
                .and_then(|r| serde_json::from_str(&r).ok());
            let Some(model) = model else {
                return (
                    ok_json(
                        "decision",
                        json!({"decision": "handoff", "reason": "model nahi hai"}),
                    ),
                    0,
                );
            };
            match predict_table(&model.table, prev_op, prev_ok == "true") {
                Some((label, conf, support))
                    if conf >= MIN_CONFIDENCE && support >= MIN_SUPPORT =>
                {
                    let mut result = json!({"confidence": conf, "support": support});
                    if let Some(n) = label.strip_prefix("option:") {
                        result["decision"] = json!("option");
                        result["optionIndex"] = json!(n.parse::<u32>().unwrap_or(0));
                    } else if label == "not_now" || label == "handoff" {
                        result["decision"] = json!(label);
                    } else {
                        result["decision"] = json!("option");
                        result["nextOp"] = json!(label);
                    }
                    (ok_json("decision", result), 0)
                }
                _ => (
                    ok_json(
                        "decision",
                        json!({"decision": "handoff",
                               "reason": "confidence/support kam"}),
                    ),
                    0,
                ),
            }
        }
        "gate" => {
            let flags = match parse_flags(rest, &["--candidate"]) {
                Ok(f) => f,
                Err(m) => return bad(&m),
            };
            let Some(path) = flag(&flags, "--candidate") else {
                return bad("gate needs --candidate <metrics.json>");
            };
            let cand: Result<ModelEntry, _> = fs::read_to_string(path)
                .map_err(|_| ())
                .and_then(|r| serde_json::from_str(&r).map_err(|_| ()));
            let Ok(mut cand) = cand else {
                return bad("candidate metrics invalid");
            };
            let mut reg = load_registry(dir);
            let (promote, reason) = gate_decision(reg.current.as_ref(), &cand);
            if promote {
                cand.promoted_at = now_secs();
                if let Some(cur) = reg.current.take() {
                    reg.history.push(cur);
                }
                reg.current = Some(cand.clone());
                if let Err(e) = save_registry(dir, &reg) {
                    return (err_json("decision", &e, "registry save fail"), 1);
                }
            }
            (
                ok_json(
                    "decision",
                    json!({"promoted": promote, "reason": reason,
                           "version": cand.version,
                           "current": reg.current.map(|c| c.version)}),
                ),
                0,
            )
        }
        "rollback" if rest.is_empty() => {
            let mut reg = load_registry(dir);
            if reg.current.is_none() && reg.history.is_empty() {
                return (
                    err_json("decision", "DECISION_NO_ROLLBACK", "koi model hi nahi"),
                    1,
                );
            }
            reg.current = reg.history.pop();
            match save_registry(dir, &reg) {
                Ok(()) => (
                    ok_json(
                        "decision",
                        json!({"current": reg.current.map(|c| c.version)}),
                    ),
                    0,
                ),
                Err(e) => (err_json("decision", &e, "registry save fail"), 1),
            }
        }
        "train-plan" if rest.is_empty() => match write_train_plan(dir) {
            Ok(plan) => (
                ok_json(
                    "decision",
                    json!({"planDir": plan.to_string_lossy(),
                           "private": true, "freeGpuOnly": true,
                           "deleteAfterRun": true,
                           "uploadAutomatic": false}),
                ),
                0,
            ),
            Err(e) => (err_json("decision", &e, "plan fail"), 1),
        },
        "identity" | "sync" => crate::decision_sync::dispatch(dir, sub, rest)
            .unwrap_or_else(|| bad("usage: nexus decision identity|sync ...")),
        _ => bad(
            "usage: nexus decision status|enable|disable|purge|verify|record|export|train-local|predict|gate|rollback|train-plan|identity|sync",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let d = std::env::temp_dir().join(format!(
            "nexus-decision-test-{}-{}-{}",
            std::process::id(),
            now_secs(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn input(op: &str, decision: Option<&str>) -> StepInput {
        StepInput {
            session: "cli".to_string(),
            op: op.to_string(),
            ok: true,
            error_code: None,
            duration_ms: 5,
            host: Some("example.com".to_string()),
            secret_ref: false,
            decision: decision.map(str::to_string),
        }
    }

    #[test]
    fn disabled_by_default_and_purge_deletes() {
        let dir = tmp();
        assert!(!is_enabled(&dir));
        assert_eq!(record_step(&dir, &input("click", None)), Ok(false));
        assert!(read_rows(&dir).unwrap().is_empty());
        set_enabled(&dir, true).unwrap();
        assert_eq!(record_step(&dir, &input("click", None)), Ok(true));
        assert_eq!(read_rows(&dir).unwrap().len(), 1);
        let (payload, code) = dispatch(&dir, "purge", &[]);
        assert_eq!(code, 0);
        assert_eq!(payload["ok"], json!(true));
        assert!(read_rows(&dir).unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn free_text_label_and_extra_fields_refused() {
        assert!(valid_decision("option:2"));
        assert!(valid_decision("not_now"));
        assert!(valid_decision("handoff"));
        assert!(!valid_decision("CANARY-SECRET-9f27"));
        assert!(!valid_decision("option:64"));
        assert!(!valid_decision("option:"));
        // Schema mein free-text field ghus hi nahi sakta.
        let raw = r#"{"v":1,"ts":1,"session":"cli","op":"fill","ok":true,
            "durationBucket":1,"value":"CANARY","prev":"genesis","hash":"x"}"#;
        assert!(serde_json::from_str::<StepRow>(raw).is_err());
        let dir = tmp();
        set_enabled(&dir, true).unwrap();
        assert!(record_step(&dir, &input("fill", Some("CANARY-SECRET"))).is_err());
        assert!(read_rows(&dir).unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn host_stored_hashed_only_and_chain_tamper_caught() {
        let dir = tmp();
        set_enabled(&dir, true).unwrap();
        record_step(&dir, &input("navigate", None)).unwrap();
        record_step(&dir, &input("click", Some("option:1"))).unwrap();
        let raw = fs::read_to_string(dir.join("steps.jsonl")).unwrap();
        assert!(!raw.contains("example.com"));
        let rows = read_rows(&dir).unwrap();
        assert_eq!(verify_chain(&rows), (true, None));
        let mut tampered = rows.clone();
        tampered[0].op = "pay".to_string();
        assert_eq!(verify_chain(&tampered), (false, Some(0)));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_split_deterministic_no_leakage() {
        let dir = tmp();
        set_enabled(&dir, true).unwrap();
        for _ in 0..40 {
            record_step(&dir, &input("discover", None)).unwrap();
            record_step(&dir, &input("click", None)).unwrap();
        }
        let rows = read_rows(&dir).unwrap();
        let a = build_examples(&rows);
        let b = build_examples(&rows);
        assert_eq!(a, b);
        // Temporal split: eval sirf aakhir mein, dono maujood.
        assert!(a.iter().any(|e| e.split == "train"));
        assert!(a.iter().any(|e| e.split == "eval"));
        let first_eval = a.iter().position(|e| e.split == "eval").unwrap();
        assert!(a[first_eval..].iter().all(|e| e.split == "eval"));
        let model = train_local(&a);
        assert!(model.eval_accuracy >= 0.0 && model.eval_accuracy <= 1.0);
        let (label, conf, support) = predict_table(&model.table, "discover", true).unwrap();
        assert_eq!(label, "click");
        assert!(conf >= MIN_CONFIDENCE && support >= MIN_SUPPORT);
        assert!(predict_table(&model.table, "navigate", false).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gate_promotes_better_refuses_worse() {
        let cur = ModelEntry {
            version: "v1".into(),
            accuracy: 0.80,
            unsafe_rate: 0.0,
            p50_ms: 10.0,
            promoted_at: 0,
        };
        let better = ModelEntry {
            version: "v2".into(),
            accuracy: 0.85,
            unsafe_rate: 0.0,
            p50_ms: 10.0,
            promoted_at: 0,
        };
        assert!(gate_decision(Some(&cur), &better).0);
        let worse = ModelEntry {
            accuracy: 0.50,
            ..better.clone()
        };
        assert!(!gate_decision(Some(&cur), &worse).0);
        let unsafe_cand = ModelEntry {
            unsafe_rate: 0.1,
            ..better.clone()
        };
        assert!(!gate_decision(Some(&cur), &unsafe_cand).0);
        let same = ModelEntry {
            accuracy: 0.805,
            ..better.clone()
        };
        assert!(!gate_decision(Some(&cur), &same).0);
        assert!(gate_decision(None, &better).0);
        let weak_first = ModelEntry {
            accuracy: 0.4,
            ..better
        };
        assert!(!gate_decision(None, &weak_first).0);
    }
}
