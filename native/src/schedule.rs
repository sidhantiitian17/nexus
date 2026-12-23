//! Persistent scheduler store (end-goal component: full scheduler).
//!
//! Jobs survive process restarts in `<NEXUS_HOME>/schedules.json`
//! (default `~/.nexus/schedules.json`), owner-only (0600 file, 0700 dir,
//! symlinks refused, atomic tmp+rename writes). A job is a replay file
//! plus an interval; `nexus schedule run-due` executes every due job once
//! and advances `next_run_unix` from *now*, so a machine that was off for
//! a week fires once, not in a catch-up storm. A corrupt store fails
//! closed: it is never silently reset or overwritten.
//!
//! SCHED-AUTH-01: `save` MACs the jobs with the state key
//! (stateauth, same key as the ledger chain) and `load` verifies
//! before any job can fire, so a hand-edited store cannot
//! redirect a job to a different replay file or make it due now.
//! A legacy store without a MAC loads once ONLY when no state
//! key was ever created and is authenticated on the next save;
//! stripping the MAC while a key exists fails closed, as does a
//! present MAC with a missing or unusable key.
//!
//! SCHED-EXACT-01 (agent31): attempt/completion saves are durable
//! (fsync file + dir) and their errors propagate -- a job never
//! fires without a persisted attempt marker and ok is never
//! reported without a persisted completion. Each slot carries a
//! deterministic idempotency key (attempt_key) handed to the
//! replay; effects honouring it apply exactly once across a
//! crash, others remain honestly at-least-once + interrupted.
//! Slots are phase-preserving, missed slots count execution
//! duration and batch delay, a persisted high-water mark rebases
//! backward clock jumps, replay file content is hash-pinned at
//! add, and interrupted attempts are capped (quarantine).

use serde::{Deserialize, Serialize};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub const MIN_EVERY_SECS: u64 = 10;
pub const MAX_EVERY_SECS: u64 = 30 * 24 * 3600;
/// Interrupted attempts allowed per slot before quarantine.
pub const MAX_ATTEMPTS: u64 = 3;
/// Failed probe/action/job retry delay cap (not a full interval).
pub const RETRY_BACKOFF_SECS: u64 = 60;
/// Backward clock jump tolerated without rebasing the schedule.
pub const CLOCK_SKEW_SECS: u64 = 60;
/// Lock holder age after which locked run-due fails loudly.
pub const LOCK_STALE_SECS: u64 = 3600;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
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
    /// ADV-20261220 (A19): persisted before a due job executes and
    /// cleared by mark_run. If run-due finds it set for the slot
    /// that is due again, the previous attempt was interrupted
    /// (kill/crash mid-run) — the refire is reported as
    /// `interrupted:true`, never silently as a normal fire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_started_unix: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_slot_unix: Option<u64>,
    /// SCHED-EXACT-01: SHA-256 of replay/on-change file content at
    /// add time. The MAC covered only the path string, so swapping
    /// file content fired unreviewed code on schedule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_change_sha256: Option<String>,
    /// Phase grid anchor (first slot); next slots stay on grid.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub phase_anchor_unix: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub attempt_count: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quarantined: bool,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// Deterministic idempotency key for one slot attempt. Same slot
/// refired after a crash yields the same key; a different slot or
/// changed replay content yields a different key.
pub fn attempt_key(job_name: &str, slot_unix: u64, replay_sha256: &str) -> String {
    let material = format!("nexus-sched-attempt-v1|{job_name}|{slot_unix}|{replay_sha256}");
    let digest = ring::digest::digest(&ring::digest::SHA256, material.as_bytes());
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// Idempotency key for a watch action: binds job, slot, the new
/// probe hash and the action content, so a refired change does
/// not re-apply the action effect.
pub fn watch_action_key(
    job_name: &str,
    slot_unix: u64,
    probe_hash: &str,
    action_sha256: &str,
) -> String {
    let material =
        format!("nexus-watch-action-v1|{job_name}|{slot_unix}|{probe_hash}|{action_sha256}");
    let digest = ring::digest::digest(&ring::digest::SHA256, material.as_bytes());
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

pub fn file_sha256(path: &str) -> Option<String> {
    // Regular files only, bounded: reading a FIFO/device swapped
    // in for the replay file would block run-due holding the lock.
    let md = std::fs::metadata(path).ok()?;
    if !md.is_file() || md.len() > 64 * 1024 * 1024 {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let digest = ring::digest::digest(&ring::digest::SHA256, &bytes);
    Some(digest.as_ref().iter().map(|b| format!("{b:02x}")).collect())
}

/// First phase-grid slot strictly after `finish`.
pub fn next_phase_slot(anchor: u64, every_secs: u64, finish: u64) -> u64 {
    if every_secs == 0 || finish < anchor {
        return anchor.saturating_add(every_secs);
    }
    anchor.saturating_add(((finish - anchor) / every_secs + 1).saturating_mul(every_secs))
}

impl Job {
    /// Whole intervals already overdue beyond the slot about to
    /// fire: next=now-3600 with every=60 reports 60 missed slots,
    /// so a day asleep is distinguishable from 1s late (A19).
    pub fn missed_slots(&self, now: u64) -> u64 {
        if now <= self.next_run_unix || self.every_secs == 0 {
            0
        } else {
            (now - self.next_run_unix) / self.every_secs
        }
    }

    /// True when a previous attempt at the currently-due slot was
    /// started but never marked run (interrupted mid-execution).
    pub fn interrupted(&self) -> bool {
        self.attempt_slot_unix == Some(self.next_run_unix) && self.attempt_started_unix.is_some()
    }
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
#[serde(deny_unknown_fields)]
pub struct Store {
    #[serde(default)]
    pub jobs: Vec<Job>,
    /// SCHED-EXACT-01: highest wall time ever observed (MAC
    /// covered). Backward jumps beyond CLOCK_SKEW_SECS rebase
    /// future schedule times, preserving remaining intervals.
    #[serde(
        default,
        skip_serializing_if = "is_zero",
        rename = "highWaterUnix",
        alias = "high_water_unix"
    )]
    pub high_water_unix: u64,
    /// SCHED-AUTH-01: HMAC over the canonical jobs (see module
    /// docs). Absent only in a legacy pre-MAC store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<String>,
}

/// Canonical bytes the MAC covers: the jobs exactly as `add`/
/// `mark_run` maintain them. Unknown JSON fields are dropped by
/// parsing and change no semantics, so they stay outside the MAC
/// (same rule as the ledger chain).
fn canonical_jobs(jobs: &[Job]) -> Result<Vec<u8>, String> {
    serde_json::to_vec(jobs).map_err(|_| "SCHEDULE_STORE_CORRUPT".to_string())
}

/// Canonical bytes the MAC covers now: jobs + high-water mark.
/// Unknown fields are refused at parse (deny_unknown_fields).
fn canonical_store(store: &Store) -> Result<Vec<u8>, String> {
    serde_json::to_vec(&serde_json::json!({
        "jobs": store.jobs,
        "highWaterUnix": store.high_water_unix,
    }))
    .map_err(|_| "SCHEDULE_STORE_CORRUPT".to_string())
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
        let replay_sha256 = file_sha256(replay_file);
        let on_change_sha256 = on_change_file.as_deref().and_then(file_sha256);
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
            attempt_started_unix: None,
            attempt_slot_unix: None,
            replay_sha256,
            on_change_sha256,
            phase_anchor_unix: now,
            attempt_count: 0,
            quarantined: false,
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
        // Chronological, not insertion order (TIME-01): after
        // downtime several jobs are due at once and run-due
        // executes in this order, so the longest-waiting job goes
        // first. Name tie-break keeps the order fully
        // deterministic for equal due instants.
        let mut due: Vec<Job> = self
            .jobs
            .iter()
            .filter(|j| j.next_run_unix <= now)
            .cloned()
            .collect();
        due.sort_by(|a, b| {
            a.next_run_unix
                .cmp(&b.next_run_unix)
                .then_with(|| a.name.cmp(&b.name))
        });
        due
    }

    /// Persist-before-execute attempt marker (A19). Returns true
    /// when this slot was already attempted and interrupted, so
    /// the caller reports the refire instead of hiding it.
    pub fn mark_attempt(&mut self, name: &str, now: u64) -> bool {
        let Some(job) = self.jobs.iter_mut().find(|j| j.name == name) else {
            return false;
        };
        let was_interrupted = job.interrupted();
        job.attempt_count = if was_interrupted {
            job.attempt_count + 1
        } else {
            1
        };
        job.attempt_started_unix = Some(now);
        job.attempt_slot_unix = Some(job.next_run_unix);
        was_interrupted
    }

    /// Clock handling (SCHED-EXACT-01). Forward movement (sleep
    /// or jump) is accepted: due jobs fire once, missed counted.
    /// Backward jump beyond skew rebases every future schedule
    /// time down by the delta, preserving remaining intervals --
    /// a +30d jump later corrected no longer starves jobs for
    /// 30d, and a backward jump neither delays nor early-refires.
    /// Returns effective now. Caller persists the store.
    pub fn rebase_clock(&mut self, wall_now: u64) -> u64 {
        if self.high_water_unix > 0
            && wall_now < self.high_water_unix.saturating_sub(CLOCK_SKEW_SECS)
        {
            let delta = self.high_water_unix - wall_now;
            for job in &mut self.jobs {
                for t in [&mut job.next_run_unix, &mut job.phase_anchor_unix] {
                    if *t > wall_now {
                        *t -= delta;
                    }
                }
                for v in [
                    &mut job.last_run_unix,
                    &mut job.attempt_started_unix,
                    &mut job.attempt_slot_unix,
                    &mut job.last_change_unix,
                ]
                .into_iter()
                .flatten()
                {
                    if *v > wall_now {
                        *v -= delta;
                    }
                }
            }
            self.high_water_unix = wall_now;
        } else {
            self.high_water_unix = self.high_water_unix.max(wall_now);
        }
        wall_now
    }

    /// Records a finished run. Next slot stays on the phase grid
    /// (first grid slot after finish): downtime fires once with
    /// missed counted, phase never drifts, execution-duration
    /// slots are skipped-and-counted, not silently vanished.
    /// A failed run retries after a bounded backoff instead of
    /// waiting a full interval (watch change re-detection).
    pub fn mark_run(&mut self, name: &str, now: u64, ok: bool) -> Option<Job> {
        let job = self.jobs.iter_mut().find(|j| j.name == name)?;
        job.last_run_unix = Some(now);
        job.last_ok = Some(ok);
        job.run_count += 1;
        let anchor = if job.phase_anchor_unix == 0 {
            job.next_run_unix
        } else {
            job.phase_anchor_unix
        };
        let grid_next = next_phase_slot(anchor, job.every_secs, now);
        job.next_run_unix = if ok {
            grid_next
        } else {
            grid_next.min(now.saturating_add(RETRY_BACKOFF_SECS.min(job.every_secs)))
        };
        job.attempt_started_unix = None;
        job.attempt_slot_unix = None;
        job.attempt_count = 0;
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
    // ADV-20261220 (A19): `{}` / `[]` used to load as an empty
    // store, silently losing every job on the next save. The
    // store shape is an object with a jobs array, nothing else.
    let shape: serde_json::Value =
        serde_json::from_str(&raw).map_err(|_| "SCHEDULE_STORE_CORRUPT".to_string())?;
    if !shape
        .as_object()
        .is_some_and(|o| o.get("jobs").is_some_and(|j| j.is_array()))
    {
        return Err("SCHEDULE_STORE_CORRUPT".to_string());
    }
    let store: Store =
        serde_json::from_str(&raw).map_err(|_| "SCHEDULE_STORE_CORRUPT".to_string())?;
    // SCHED-AUTH-01 + SCHED-EXACT-01: a present MAC must verify
    // (new canonical, or legacy jobs-only canonical for stores
    // written before the high-water mark). An absent MAC is
    // legacy ONLY when no state key was ever created: stripping
    // the MAC while a key exists is tamper, not migration.
    let key = crate::stateauth::load_state_key(&crate::stateauth::state_key_path_for(path))
        .map_err(|_| "SCHEDULE_STORE_CORRUPT".to_string())?;
    match (&store.mac, &key) {
        (Some(mac), Some(key)) => {
            let ok = crate::stateauth::verify_document_mac(
                key,
                "schedule",
                &canonical_store(&store)?,
                mac,
            ) || crate::stateauth::verify_document_mac(
                key,
                "schedule",
                &canonical_jobs(&store.jobs)?,
                mac,
            );
            if !ok {
                return Err("SCHEDULE_STORE_CORRUPT".to_string());
            }
        }
        (Some(_), None) => return Err("SCHEDULE_STORE_CORRUPT".to_string()),
        (None, Some(_)) => return Err("SCHEDULE_STORE_CORRUPT".to_string()),
        (None, None) => {}
    }
    // Duplicate names: updates land on the first entry and the
    // second refires forever (A19). Fail closed.
    let mut names: Vec<&str> = store.jobs.iter().map(|j| j.name.as_str()).collect();
    names.sort_unstable();
    if names.windows(2).any(|w| w[0] == w[1]) {
        return Err("SCHEDULE_STORE_CORRUPT".to_string());
    }
    // A hand-edited store must not smuggle in jobs `add` would refuse.
    for job in &store.jobs {
        validate_job_name(&job.name).map_err(|_| "SCHEDULE_STORE_CORRUPT".to_string())?;
        if !(MIN_EVERY_SECS..=MAX_EVERY_SECS).contains(&job.every_secs) {
            return Err("SCHEDULE_STORE_CORRUPT".to_string());
        }
        let bad_hash = |h: &Option<String>| {
            h.as_deref()
                .is_some_and(|h| h.len() != 64 || !h.chars().all(|c| c.is_ascii_hexdigit()))
        };
        if job.on_change_file.as_deref() == Some("")
            || (!job.watch && job.on_change_file.is_some())
            || bad_hash(&job.last_output_hash)
            || bad_hash(&job.replay_sha256)
            || bad_hash(&job.on_change_sha256)
        {
            return Err("SCHEDULE_STORE_CORRUPT".to_string());
        }
    }
    Ok(store)
}

fn ensure_store_parent(path: &Path) -> Result<(), String> {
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
    Ok(())
}

pub fn lock_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".lock");
    PathBuf::from(name)
}

/// SCHED-LOCK-01: exclusive store lock. Every mutating schedule
/// operation (add/remove/run-due) holds this from load through
/// save, so two concurrent `run-due` processes can no longer both
/// see the same job due and fire it twice. The lock lives in a
/// sibling file because `save` replaces the store by rename —
/// locking the store fd itself would guard a stale inode. The OS
/// releases the lock when the holder exits or is killed, so a
/// crashed run-due never leaves a stale lock behind. `list` stays
/// lock-free: the atomic rename gives it a consistent snapshot.
#[derive(Debug)]
pub struct StoreLock {
    _file: std::fs::File,
}

pub fn acquire_lock(path: &Path) -> Result<StoreLock, String> {
    ensure_store_parent(path)?;
    let lock = lock_path(path);
    // One open, O_NOFOLLOW: a symlinked lock file would guard
    // the wrong inode while the real store races unguarded.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&lock)
        .map_err(|_| "SCHEDULE_STORE_CORRUPT".to_string())?;
    match file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            return Err("SCHEDULE_LOCKED".to_string());
        }
        Err(std::fs::TryLockError::Error(_)) => {
            return Err("SCHEDULE_STORE_CORRUPT".to_string());
        }
    }
    // The path must still name the inode we locked; if it was
    // swapped between open and lock, this lock guards nothing.
    let locked = file
        .metadata()
        .map_err(|_| "SCHEDULE_STORE_CORRUPT".to_string())?;
    let at_path = std::fs::metadata(&lock).map_err(|_| "SCHEDULE_STORE_CORRUPT".to_string())?;
    if !locked.is_file() || locked.dev() != at_path.dev() || locked.ino() != at_path.ino() {
        return Err("SCHEDULE_STORE_CORRUPT".to_string());
    }
    // Holder metadata (pid, start) so a locked run-due can report
    // lock age and fail loudly on a hung holder instead of
    // exit-0 silence while jobs starve.
    {
        use std::io::Write;
        let mut f = &file;
        let _ = f.set_len(0);
        let _ = write!(
            f,
            "{{\"pid\":{},\"startedUnix\":{}}}",
            std::process::id(),
            now_unix()
        );
        let _ = f.sync_all();
    }
    Ok(StoreLock { _file: file })
}

/// Best-effort holder metadata from the lock file: (pid, started).
pub fn lock_metadata(path: &Path) -> Option<(u64, u64)> {
    let raw = std::fs::read_to_string(lock_path(path)).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    Some((v.get("pid")?.as_u64()?, v.get("startedUnix")?.as_u64()?))
}

fn tmp_path(path: &Path) -> PathBuf {
    // Unique per process and per save: a fixed tmp name let two
    // concurrent savers write the same file, and a crashed
    // writer's leftover tmp could be renamed by someone else.
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".tmp.{}.{n}.{nanos}", std::process::id()));
    PathBuf::from(name)
}

pub fn save(path: &Path, store: &Store) -> Result<(), String> {
    ensure_store_parent(path)?;
    if let Ok(md) = std::fs::symlink_metadata(path) {
        if md.file_type().is_symlink() {
            return Err("SCHEDULE_STORE_CORRUPT".to_string());
        }
    }
    // SCHED-AUTH-01: every save (re)authenticates, including the
    // first save after loading a legacy store.
    let key =
        crate::stateauth::load_or_create_state_key(&crate::stateauth::state_key_path_for(path))
            .map_err(|_| "SCHEDULE_STORE_CORRUPT".to_string())?;
    let authenticated = Store {
        jobs: store.jobs.clone(),
        high_water_unix: store.high_water_unix,
        mac: Some(crate::stateauth::document_mac(
            &key,
            "schedule",
            &canonical_store(store)?,
        )),
    };
    let raw = serde_json::to_string_pretty(&authenticated)
        .map_err(|_| "SCHEDULE_STORE_CORRUPT".to_string())?;
    // SCHED-EXACT-01: tmp is O_EXCL|O_NOFOLLOW, 0600 from birth
    // (predictable-name symlink plants previously overwrote the
    // victim and rename installed the symlink as the store),
    // fsynced before rename, directory fsynced after, so a power
    // loss cannot silently revert attempt/completion state.
    let tmp = tmp_path(path);
    let write_tmp = || -> Result<(), String> {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)
            .map_err(|_| "SCHEDULE_PERSIST_FAILED".to_string())?;
        f.write_all(raw.as_bytes())
            .map_err(|_| "SCHEDULE_PERSIST_FAILED".to_string())?;
        f.sync_all()
            .map_err(|_| "SCHEDULE_PERSIST_FAILED".to_string())?;
        Ok(())
    };
    if let Err(e) = write_tmp() {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    std::fs::rename(&tmp, path).map_err(|_| "SCHEDULE_PERSIST_FAILED".to_string())?;
    if let Some(parent) = path.parent() {
        if let Ok(dir) = std::fs::File::open(parent) {
            let _ = dir.sync_all();
        }
    }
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
    fn due_order_is_chronological_not_insertion() {
        // TIME-01: run-due executes in due() order. After downtime
        // several jobs are due at once; the one that has waited
        // longest must run first, regardless of add order. Ties
        // break by name so the order is fully deterministic.
        let mut s = Store::default();
        s.add("late", 3600, "/tmp/late.jsonl", None, 2000).unwrap();
        s.add("early", 3600, "/tmp/early.jsonl", None, 1000)
            .unwrap();
        s.add("also-early", 3600, "/tmp/ae.jsonl", None, 1000)
            .unwrap();
        let names: Vec<String> = s.due(3000).into_iter().map(|j| j.name).collect();
        assert_eq!(names, ["also-early", "early", "late"]);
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
    fn store_lock_excludes_second_holder_until_released() {
        // SCHED-LOCK-01: two run-due processes both loaded the
        // store, both saw the same jobs due, and both fired them
        // (server hits 8 for 4 jobs). The store lock must make
        // the second holder fail closed until the first drops it.
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("sub").join("schedules.json");
        let first = acquire_lock(&path).unwrap();
        assert_eq!(
            acquire_lock(&path).unwrap_err(),
            "SCHEDULE_LOCKED",
            "second holder must be refused while the first holds"
        );
        drop(first);
        let second = acquire_lock(&path).unwrap();
        drop(second);
        // Lock file itself is owner-only, like the store.
        let mode = std::fs::metadata(lock_path(&path))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn store_lock_refuses_symlinked_lock_file() {
        // A symlinked lock file must never be followed: the lock
        // would silently guard the wrong inode while the real
        // store races unguarded.
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("schedules.json");
        let victim = tmp.path().join("victim");
        std::fs::write(&victim, "x").unwrap();
        std::os::unix::fs::symlink(&victim, lock_path(&path)).unwrap();
        assert_eq!(acquire_lock(&path).unwrap_err(), "SCHEDULE_STORE_CORRUPT");
    }

    #[test]
    fn save_tmp_name_is_unique_per_process() {
        // save() used a fixed tmp name; two processes saving at
        // once wrote the same tmp file. The lock serialises
        // writers now, but the tmp name must still be unique so a
        // crashed writer's leftover can never be renamed by
        // another process.
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("schedules.json");
        let a = tmp_path(&path);
        let b = tmp_path(&path);
        assert_ne!(a, b);
        assert!(a
            .to_string_lossy()
            .contains(&std::process::id().to_string()));
    }

    #[test]
    fn remove_reports_whether_job_existed() {
        let mut s = Store::default();
        s.add("a", 60, "/tmp/a.jsonl", None, 0).unwrap();
        assert!(s.remove("a"));
        assert!(!s.remove("a"));
        assert_eq!(s.jobs.len(), 0);
    }

    // ADV-20261220 (A19): duplicate job names in the store caused a
    // perpetual duplicate-fire loop (updates land on the first
    // entry, the second never advances). Load must fail closed.
    // A store mangled to {} or [] must not silently reset to empty.
    #[test]
    fn load_rejects_duplicate_names_and_silent_reset_shapes() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("schedules.json");
        let mut s = Store::default();
        s.add("j1", 60, "/tmp/a.jsonl", None, 0).unwrap();
        save(&path, &s).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let job = value["jobs"][0].clone();
        value["jobs"].as_array_mut().unwrap().push(job);
        std::fs::write(&path, value.to_string()).unwrap();
        assert_eq!(load(&path).unwrap_err(), "SCHEDULE_STORE_CORRUPT");
        for shape in ["{}", "[]", "{\"jobs\":null}"] {
            std::fs::write(&path, shape).unwrap();
            assert_eq!(
                load(&path).unwrap_err(),
                "SCHEDULE_STORE_CORRUPT",
                "shape {shape} must not silently reset"
            );
        }
        // Empty no-MAC store while a state key exists is a
        // stripped store, not legacy (SCHED-EXACT-01).
        std::fs::write(&path, "{\"jobs\":[]}").unwrap();
        assert_eq!(load(&path).unwrap_err(), "SCHEDULE_STORE_CORRUPT");
        // With no key ever created it is a legit legacy empty store.
        std::fs::remove_file(crate::stateauth::state_key_path_for(&path)).unwrap();
        assert_eq!(load(&path).unwrap().jobs.len(), 0);
    }

    // ADV-20261220 (A19): missed slots are countable before the
    // next run advances, so run-due can report them.
    #[test]
    fn missed_slots_counted_from_due_instant() {
        let mut s = Store::default();
        s.add("j1", 60, "/tmp/a.jsonl", None, 0).unwrap();
        let job = &s.jobs[0];
        assert_eq!(job.missed_slots(0), 0);
        assert_eq!(job.missed_slots(59), 0);
        assert_eq!(job.missed_slots(60), 1);
        assert_eq!(job.missed_slots(3600), 60);
        assert_eq!(job.missed_slots(86_400), 1440);
    }

    // SCHED-AUTH-01: a hand-edited store must not redirect a job to
    // a different replay file or make it due now. save() MACs the
    // jobs with the state key; load() verifies before any job can
    // fire. Legacy (pre-MAC) stores still load once and are
    // authenticated on the next save.
    #[test]
    fn tampered_store_fails_load_and_legacy_migrates() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("schedules.json");
        let mut s = Store::default();
        s.add("j1", 3600, "/tmp/good.jsonl", None, 1000).unwrap();
        save(&path, &s).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("\"mac\""), "save must authenticate: {raw}");
        assert_eq!(load(&path).unwrap().jobs, s.jobs);
        // Redirect the replay file: the exact attack run-due would
        // otherwise execute on schedule.
        let evil = raw.replace("/tmp/good.jsonl", "/tmp/evil.jsonl");
        std::fs::write(&path, &evil).unwrap();
        assert_eq!(load(&path).unwrap_err(), "SCHEDULE_STORE_CORRUPT");
        // Make it due immediately.
        let early = raw.replace("\"nextRunUnix\": 1000", "\"nextRunUnix\": 0");
        assert_ne!(early, raw);
        std::fs::write(&path, &early).unwrap();
        assert_eq!(load(&path).unwrap_err(), "SCHEDULE_STORE_CORRUPT");
        // Key deleted while a MAC is present: fail closed, never
        // downgrade to unverified.
        std::fs::write(&path, &raw).unwrap();
        let key = crate::stateauth::state_key_path_for(&path);
        let key_bytes = std::fs::read(&key).unwrap();
        std::fs::remove_file(&key).unwrap();
        assert_eq!(load(&path).unwrap_err(), "SCHEDULE_STORE_CORRUPT");
        std::fs::write(&key, &key_bytes).unwrap();
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(load(&path).is_ok());
        // Stripping the MAC while the key exists fails closed.
        let mut value: serde_json::Value = serde_json::from_str(&raw).unwrap();
        value.as_object_mut().unwrap().remove("mac");
        std::fs::write(&path, value.to_string()).unwrap();
        assert_eq!(load(&path).unwrap_err(), "SCHEDULE_STORE_CORRUPT");
        // Legacy store (no mac, no key ever) loads once and is
        // authenticated on the next save.
        std::fs::remove_file(&key).unwrap();
        let legacy = load(&path).unwrap();
        save(&path, &legacy).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("\"mac\""));
        assert_eq!(load(&path).unwrap().jobs, s.jobs);
    }

    // SCHED-EXACT-01: phase grid, duration missed, retry backoff.
    #[test]
    fn mark_run_phase_grid_and_retry_backoff() {
        let mut s = Store::default();
        s.add("a", 10, "/tmp/a.jsonl", None, 1000).unwrap();
        // 25s execution: slots 1010/1020 skipped, next grid 1030.
        let done = s.mark_run("a", 1025, true).unwrap();
        assert_eq!(done.next_run_unix, 1030);
        // Failed daily job retries in 60s, not 1d.
        let mut s = Store::default();
        s.add("w", 86_400, "/tmp/w.jsonl", None, 1000).unwrap();
        let done = s.mark_run("w", 1000, false).unwrap();
        assert_eq!(done.next_run_unix, 1060);
        // Retry success returns to the phase grid.
        let done = s.mark_run("w", 1060, true).unwrap();
        assert_eq!((done.next_run_unix - 1000) % 86_400, 0);
    }

    #[test]
    fn rebase_clock_backward_and_forward_correction() {
        let mut s = Store::default();
        s.add("a", 60, "/tmp/a.jsonl", None, 1000).unwrap();
        s.mark_run("a", 1000, true); // next 1060
        s.high_water_unix = 1000;
        // Clock back 500s: remaining 60s preserved, no early fire.
        assert_eq!(s.rebase_clock(500), 500);
        assert_eq!(s.jobs[0].next_run_unix, 560);
        assert!(s.due(500).is_empty());
        assert_eq!(s.due(560).len(), 1);
        // +30d jump fires once; correction rebases, no 30d starve.
        let mut s = Store::default();
        s.add("a", 60, "/tmp/a.jsonl", None, 1000).unwrap();
        s.high_water_unix = 1000;
        let jumped = 1000 + 30 * 86_400;
        s.rebase_clock(jumped);
        let done = s.mark_run("a", jumped, true).unwrap();
        assert_eq!(done.next_run_unix, jumped + 60);
        s.high_water_unix = jumped;
        s.rebase_clock(2000);
        assert_eq!(s.jobs[0].next_run_unix, 2060);
    }

    #[test]
    fn attempt_count_and_key_stability() {
        let mut s = Store::default();
        s.add("a", 60, "/tmp/a.jsonl", None, 1000).unwrap();
        assert!(!s.mark_attempt("a", 1000));
        assert_eq!(s.jobs[0].attempt_count, 1);
        assert!(s.mark_attempt("a", 1005)); // interrupted refire
        assert_eq!(s.jobs[0].attempt_count, 2);
        let k1 = attempt_key("a", 1000, "abc");
        assert_eq!(k1, attempt_key("a", 1000, "abc"));
        assert_ne!(k1, attempt_key("a", 1060, "abc"));
        assert_ne!(k1, attempt_key("a", 1000, "xyz"));
        assert_eq!(k1.len(), 64);
        // Replay-guard key contract (agent42): 8..=120 chars of
        // [A-Za-z0-9._:-] for a replay-level key, so run-due can
        // pass attempt_key via --idempotency-key verbatim.
        assert!(k1.chars().all(|c| c.is_ascii_hexdigit()));
        let wk = watch_action_key("a", 1000, "probehash", "abc");
        assert_eq!(wk.len(), 64);
        assert_ne!(wk, k1);
        assert_eq!(wk, watch_action_key("a", 1000, "probehash", "abc"));
        assert_ne!(wk, watch_action_key("a", 1060, "probehash", "abc"));
    }

    #[test]
    fn replay_content_pinned_at_add_and_high_water_mac() {
        let tmp = tempfile::tempdir().unwrap();
        let replay = tmp.path().join("r.jsonl");
        std::fs::write(&replay, "{\"op\":\"ping\"}\n").unwrap();
        let path = tmp.path().join("schedules.json");
        let mut s = Store::default();
        let job = s
            .add("a", 60, replay.to_str().unwrap(), None, 1000)
            .unwrap();
        assert_eq!(job.replay_sha256, file_sha256(replay.to_str().unwrap()));
        std::fs::write(&replay, "").unwrap();
        assert_ne!(job.replay_sha256, file_sha256(replay.to_str().unwrap()));
        s.high_water_unix = 5000;
        save(&path, &s).unwrap();
        assert_eq!(load(&path).unwrap().high_water_unix, 5000);
        // Tampering the high-water mark breaks the MAC.
        let raw = std::fs::read_to_string(&path).unwrap();
        let evil = raw.replace("5000", "0");
        assert_ne!(evil, raw);
        std::fs::write(&path, &evil).unwrap();
        assert_eq!(load(&path).unwrap_err(), "SCHEDULE_STORE_CORRUPT");
    }
}
