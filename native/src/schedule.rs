//! Persistent scheduler store (end-goal component: full scheduler).
//!
//! Jobs survive process restarts in `<NEXUS_HOME>/schedules.json`
//! (default `~/.nexus/schedules.json`), owner-only (0600 file, 0700 dir,
//! symlinks refused, atomic tmp+rename writes). A job is a replay file
//! plus an interval; `nexus schedule run-due` executes every due job once
//! and advances `next_run_unix` from *now*, so a machine that was off for
//! a week fires once, not in a catch-up storm. A corrupt store fails
//! closed: it is never silently reset or overwritten.

use serde::{Deserialize, Serialize};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub const MIN_EVERY_SECS: u64 = 10;
pub const MAX_EVERY_SECS: u64 = 30 * 24 * 3600;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub name: String,
    pub every_secs: u64,
    pub replay_file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    pub next_run_unix: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_unix: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_ok: Option<bool>,
    #[serde(default)]
    pub run_count: u64,
    /// Watch job: probe output is hashed each run; a change is reported
    /// (`changed:true`) and, when `on_change_file` is set, fires that
    /// replay. First successful probe only sets the baseline.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub watch: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_change_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_output_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_change_unix: Option<u64>,
    #[serde(default)]
    pub change_count: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeClass {
    Baseline,
    Unchanged,
    Changed,
}

/// Keys whose values legitimately differ between identical runs; hashing
/// them would report a change on every probe.
const VOLATILE_KEYS: [&str; 8] = [
    "ms",
    "coldStartMs",
    "durationMs",
    "elapsedMs",
    "maxLatenessUs",
    "nextRunUnix",
    "lastRunUnix",
    "timestampUnix",
];

fn strip_volatile(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            map.retain(|k, _| !VOLATILE_KEYS.contains(&k.as_str()));
            for v in map.values_mut() {
                strip_volatile(v);
            }
        }
        serde_json::Value::Array(items) => {
            for v in items {
                strip_volatile(v);
            }
        }
        _ => {}
    }
}

/// SHA-256 of a probe replay's stdout, canonicalised per JSON line with
/// volatile timing fields removed. Non-JSON lines hash as raw bytes.
pub fn output_hash(stdout: &[u8]) -> String {
    let mut canonical = Vec::with_capacity(stdout.len());
    for line in stdout.split(|b| *b == b'\n') {
        if line.iter().all(|b| b.is_ascii_whitespace()) {
            continue;
        }
        match serde_json::from_slice::<serde_json::Value>(line) {
            Ok(mut v) => {
                strip_volatile(&mut v);
                canonical.extend_from_slice(v.to_string().as_bytes());
            }
            Err(_) => canonical.extend_from_slice(line),
        }
        canonical.push(b'\n');
    }
    let digest = ring::digest::digest(&ring::digest::SHA256, &canonical);
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Store {
    #[serde(default)]
    pub jobs: Vec<Job>,
}

pub fn validate_job_name(name: &str) -> Result<(), String> {
    crate::profile::validate_profile_name(name).map_err(|_| "SCHEDULE_INVALID".to_string())
}

/// Accepts `60`, `60s`, `5m`, `2h`, `1d`. Bounded so a typo cannot create
/// a busy-loop or a job that effectively never runs.
pub fn parse_every(raw: &str) -> Result<u64, String> {
    let raw = raw.trim();
    let (digits, mult) = match raw.chars().last() {
        Some('s') => (&raw[..raw.len() - 1], 1u64),
        Some('m') => (&raw[..raw.len() - 1], 60),
        Some('h') => (&raw[..raw.len() - 1], 3600),
        Some('d') => (&raw[..raw.len() - 1], 86_400),
        _ => (raw, 1),
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return Err("SCHEDULE_INVALID".to_string());
    }
    let secs = digits
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(mult))
        .ok_or_else(|| "SCHEDULE_INVALID".to_string())?;
    if !(MIN_EVERY_SECS..=MAX_EVERY_SECS).contains(&secs) {
        return Err("SCHEDULE_INVALID".to_string());
    }
    Ok(secs)
}

impl Store {
    /// Adds a job due immediately (first run on next `run-due`).
    pub fn add(
        &mut self,
        name: &str,
        every_secs: u64,
        replay_file: &str,
        profile: Option<String>,
        now: u64,
    ) -> Result<Job, String> {
        self.add_inner(name, every_secs, replay_file, profile, false, None, now)
    }

    /// Watch job: `replay_file` is the probe; `on_change_file`, when set,
    /// runs only when the probe output hash changes after the baseline.
    pub fn add_watch(
        &mut self,
        name: &str,
        every_secs: u64,
        replay_file: &str,
        profile: Option<String>,
        on_change_file: Option<String>,
        now: u64,
    ) -> Result<Job, String> {
        if on_change_file.as_deref() == Some("") {
            return Err("SCHEDULE_INVALID".to_string());
        }
        self.add_inner(
            name,
            every_secs,
            replay_file,
            profile,
            true,
            on_change_file,
            now,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn add_inner(
        &mut self,
        name: &str,
        every_secs: u64,
        replay_file: &str,
        profile: Option<String>,
        watch: bool,
        on_change_file: Option<String>,
        now: u64,
    ) -> Result<Job, String> {
        validate_job_name(name)?;
        if !(MIN_EVERY_SECS..=MAX_EVERY_SECS).contains(&every_secs) || replay_file.is_empty() {
            return Err("SCHEDULE_INVALID".to_string());
        }
        if let Some(p) = &profile {
            crate::profile::validate_profile_name(p).map_err(|_| "SCHEDULE_INVALID".to_string())?;
        }
        if self.jobs.iter().any(|j| j.name == name) {
            return Err("SCHEDULE_EXISTS".to_string());
        }
        let job = Job {
            name: name.to_string(),
            every_secs,
            replay_file: replay_file.to_string(),
            profile,
            next_run_unix: now,
            last_run_unix: None,
            last_ok: None,
            run_count: 0,
            watch,
            on_change_file,
            last_output_hash: None,
            last_change_unix: None,
            change_count: 0,
        };
        self.jobs.push(job.clone());
        Ok(job)
    }

    pub fn classify_probe(&self, name: &str, hash: &str) -> ProbeClass {
        match self
            .jobs
            .iter()
            .find(|j| j.name == name)
            .and_then(|j| j.last_output_hash.as_deref())
        {
            None => ProbeClass::Baseline,
            Some(prev) if prev == hash => ProbeClass::Unchanged,
            Some(_) => ProbeClass::Changed,
        }
    }

    /// Commits a probe hash. A changed hash is committed (and counted)
    /// only when the on-change action succeeded or there is no action;
    /// a failed action leaves the old hash so the next probe re-detects
    /// the change and retries instead of silently dropping it.
    pub fn commit_probe(&mut self, name: &str, hash: &str, now: u64, action_succeeded: bool) {
        let class = self.classify_probe(name, hash);
        let Some(job) = self.jobs.iter_mut().find(|j| j.name == name) else {
            return;
        };
        match class {
            ProbeClass::Baseline | ProbeClass::Unchanged => {
                job.last_output_hash = Some(hash.to_string());
            }
            ProbeClass::Changed if action_succeeded => {
                job.last_output_hash = Some(hash.to_string());
                job.last_change_unix = Some(now);
                job.change_count += 1;
            }
            ProbeClass::Changed => {}
        }
    }

    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.jobs.len();
        self.jobs.retain(|j| j.name != name);
        self.jobs.len() != before
    }

    pub fn due(&self, now: u64) -> Vec<Job> {
        self.jobs
            .iter()
            .filter(|j| j.next_run_unix <= now)
            .cloned()
            .collect()
    }

    /// Records a finished run and schedules the next one from `now`
    /// (no catch-up storm after downtime).
    pub fn mark_run(&mut self, name: &str, now: u64, ok: bool) -> Option<Job> {
        let job = self.jobs.iter_mut().find(|j| j.name == name)?;
        job.last_run_unix = Some(now);
        job.last_ok = Some(ok);
        job.run_count += 1;
        job.next_run_unix = now.saturating_add(job.every_secs);
        Some(job.clone())
    }
}

pub fn store_path() -> PathBuf {
    if let Ok(home) = std::env::var("NEXUS_HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join("schedules.json");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join(".nexus").join("schedules.json")
}

pub fn load(path: &Path) -> Result<Store, String> {
    match std::fs::symlink_metadata(path) {
        Ok(md) => {
            if md.file_type().is_symlink() || !md.is_file() {
                return Err("SCHEDULE_STORE_CORRUPT".to_string());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Store::default()),
        Err(_) => return Err("SCHEDULE_STORE_CORRUPT".to_string()),
    }
    let raw = std::fs::read_to_string(path).map_err(|_| "SCHEDULE_STORE_CORRUPT".to_string())?;
    if raw.trim().is_empty() {
        return Err("SCHEDULE_STORE_CORRUPT".to_string());
    }
    let store: Store =
        serde_json::from_str(&raw).map_err(|_| "SCHEDULE_STORE_CORRUPT".to_string())?;
    // A hand-edited store must not smuggle in jobs `add` would refuse.
    for job in &store.jobs {
        validate_job_name(&job.name).map_err(|_| "SCHEDULE_STORE_CORRUPT".to_string())?;
        if !(MIN_EVERY_SECS..=MAX_EVERY_SECS).contains(&job.every_secs) {
            return Err("SCHEDULE_STORE_CORRUPT".to_string());
        }
        if job.on_change_file.as_deref() == Some("")
            || (!job.watch && job.on_change_file.is_some())
            || job
                .last_output_hash
                .as_deref()
                .is_some_and(|h| h.len() != 64 || !h.chars().all(|c| c.is_ascii_hexdigit()))
        {
            return Err("SCHEDULE_STORE_CORRUPT".to_string());
        }
    }
    Ok(store)
}

pub fn save(path: &Path, store: &Store) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            match std::fs::symlink_metadata(parent) {
                Ok(md) if md.file_type().is_symlink() || !md.is_dir() => {
                    return Err("SCHEDULE_STORE_CORRUPT".to_string())
                }
                Ok(_) => {}
                Err(_) => std::fs::create_dir_all(parent)
                    .map_err(|_| "SCHEDULE_STORE_CORRUPT".to_string())?,
            }
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
                .map_err(|_| "SCHEDULE_STORE_CORRUPT".to_string())?;
        }
    }
    if let Ok(md) = std::fs::symlink_metadata(path) {
        if md.file_type().is_symlink() {
            return Err("SCHEDULE_STORE_CORRUPT".to_string());
        }
    }
    let raw =
        serde_json::to_string_pretty(store).map_err(|_| "SCHEDULE_STORE_CORRUPT".to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, raw).map_err(|_| "SCHEDULE_STORE_CORRUPT".to_string())?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))
        .map_err(|_| "SCHEDULE_STORE_CORRUPT".to_string())?;
    std::fs::rename(&tmp, path).map_err(|_| "SCHEDULE_STORE_CORRUPT".to_string())?;
    Ok(())
}

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_every_units_and_bounds() {
        assert_eq!(parse_every("60").unwrap(), 60);
        assert_eq!(parse_every("60s").unwrap(), 60);
        assert_eq!(parse_every("5m").unwrap(), 300);
        assert_eq!(parse_every("2h").unwrap(), 7200);
        assert_eq!(parse_every("1d").unwrap(), 86400);
        for bad in ["", "0", "9s", "31d", "-5m", "5x", "m", "1.5h"] {
            assert!(parse_every(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn add_rejects_duplicates_and_bad_names() {
        let mut s = Store::default();
        let job = s
            .add("watch-price", 300, "/tmp/a.jsonl", None, 1000)
            .unwrap();
        assert_eq!(job.next_run_unix, 1000, "first run due immediately");
        assert!(s
            .add("watch-price", 300, "/tmp/a.jsonl", None, 1000)
            .is_err());
        assert!(s.add("../evil", 300, "/tmp/a.jsonl", None, 1000).is_err());
        assert!(s.add("ok-name", 5, "/tmp/a.jsonl", None, 1000).is_err());
        assert_eq!(s.jobs.len(), 1);
    }

    #[test]
    fn due_and_mark_run_no_catchup_storm() {
        let mut s = Store::default();
        s.add("a", 300, "/tmp/a.jsonl", None, 1000).unwrap();
        s.add("b", 3600, "/tmp/b.jsonl", None, 1000).unwrap();
        assert_eq!(s.due(999).len(), 0);
        assert_eq!(s.due(1000).len(), 2);
        // Machine off for a week: run at t=1000+604800, next is now+every.
        let late = 1000 + 604_800;
        let done = s.mark_run("a", late, true).unwrap();
        assert_eq!(done.next_run_unix, late + 300);
        assert_eq!(done.last_run_unix, Some(late));
        assert_eq!(done.last_ok, Some(true));
        assert_eq!(done.run_count, 1);
        assert_eq!(s.due(late).len(), 1, "only b still due");
        assert!(s.mark_run("missing", late, true).is_none());
    }

    #[test]
    fn persistence_roundtrip_private_and_corrupt_fails_closed() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("sub").join("schedules.json");
        // Missing store = empty, not an error.
        assert_eq!(load(&path).unwrap().jobs.len(), 0);
        let mut s = Store::default();
        s.add(
            "gemini-watch",
            3600,
            "/tmp/g.jsonl",
            Some("gemini".into()),
            42,
        )
        .unwrap();
        save(&path, &s).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let back = load(&path).unwrap();
        assert_eq!(back.jobs, s.jobs);
        // Corrupt store must error, never silently reset.
        std::fs::write(&path, "{not json").unwrap();
        assert_eq!(load(&path).unwrap_err(), "SCHEDULE_STORE_CORRUPT");
    }

    #[test]
    fn output_hash_ignores_volatile_timing_fields() {
        let a = br#"{"ok":true,"result":{"extractions":[{"result":{"text":"Rs 499"}}],"ms":12,"coldStartMs":2100}}"#;
        let b = br#"{"ok":true,"result":{"ms":987,"coldStartMs":44,"extractions":[{"result":{"text":"Rs 499"}}]}}"#;
        let c = br#"{"ok":true,"result":{"extractions":[{"result":{"text":"Rs 399"}}]}}"#;
        assert_eq!(
            output_hash(a),
            output_hash(b),
            "timing/key order must not fake a change"
        );
        assert_ne!(
            output_hash(a),
            output_hash(c),
            "real content change must differ"
        );
        assert_eq!(output_hash(a).len(), 64);
        // Non-JSON output still hashes deterministically.
        assert_eq!(output_hash(b"plain"), output_hash(b"plain"));
        assert_ne!(output_hash(b"plain"), output_hash(b"other"));
    }

    #[test]
    fn watch_baseline_then_change_fires_once_and_failed_action_retries() {
        let mut s = Store::default();
        let job = s
            .add_watch(
                "price",
                300,
                "/tmp/probe.jsonl",
                None,
                Some("/tmp/act.jsonl".into()),
                1000,
            )
            .unwrap();
        assert!(job.watch);
        assert_eq!(job.on_change_file.as_deref(), Some("/tmp/act.jsonl"));
        // First success = baseline, no fire.
        assert_eq!(s.classify_probe("price", "h1"), ProbeClass::Baseline);
        s.commit_probe("price", "h1", 1000, true);
        // Same hash = unchanged, no fire.
        assert_eq!(s.classify_probe("price", "h1"), ProbeClass::Unchanged);
        s.commit_probe("price", "h1", 1300, true);
        // New hash = changed; action fails -> hash NOT committed, re-detected next run.
        assert_eq!(s.classify_probe("price", "h2"), ProbeClass::Changed);
        s.commit_probe("price", "h2", 1600, false);
        assert_eq!(
            s.classify_probe("price", "h2"),
            ProbeClass::Changed,
            "failed action must retry"
        );
        assert_eq!(s.jobs[0].change_count, 0);
        // Action succeeds -> committed, counted, no re-fire.
        s.commit_probe("price", "h2", 1900, true);
        assert_eq!(s.classify_probe("price", "h2"), ProbeClass::Unchanged);
        assert_eq!(s.jobs[0].change_count, 1);
        assert_eq!(s.jobs[0].last_change_unix, Some(1900));
    }

    #[test]
    fn watch_report_only_and_validation() {
        let mut s = Store::default();
        // --watch without action file is allowed (report changed flag only).
        let job = s.add_watch("w", 60, "/tmp/p.jsonl", None, None, 0).unwrap();
        assert!(job.watch && job.on_change_file.is_none());
        // Empty action path refused; plain add() is not a watch job.
        assert!(s
            .add_watch("x", 60, "/tmp/p.jsonl", None, Some("".into()), 0)
            .is_err());
        let plain = s.add("plain", 60, "/tmp/p.jsonl", None, 0).unwrap();
        assert!(!plain.watch && plain.last_output_hash.is_none());
    }

    #[test]
    fn remove_reports_whether_job_existed() {
        let mut s = Store::default();
        s.add("a", 60, "/tmp/a.jsonl", None, 0).unwrap();
        assert!(s.remove("a"));
        assert!(!s.remove("a"));
        assert_eq!(s.jobs.len(), 0);
    }
}
