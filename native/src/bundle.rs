//! Permission bundle + budget envelope (EXP-2/EXP-3, NOVELTY-MAP-01).
//!
//! Intent-aware permissions: before a task starts, the agent declares the
//! exact permissions it needs, in chunks (sites, actions, budget, expiry).
//! The user reads the human-readable manifest and approves ONCE. During
//! execution no further permission is asked; any action outside the bundle
//! is rejected fail-closed by infrastructure, not by prompt discipline.
//!
//! The budget envelope is a pre-authorized dedicated amount: spending is
//! tracked in minor units with checked arithmetic, per-chunk and total
//! caps, idempotent spend ids, and currency/expiry/site/action checks on
//! every spend — so cap breach is impossible through the API surface,
//! including split spends, overflow amounts, and duplicate spend ids.

use serde::{Deserialize, Serialize};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub const MAX_CHUNKS: usize = 16;
pub const MAX_SITES_PER_CHUNK: usize = 32;
pub const MAX_ACTIONS_PER_CHUNK: usize = 32;
pub const MAX_TASK_BYTES: usize = 512;
pub const MAX_TITLE_BYTES: usize = 128;
/// Actions Nexus knows; a bundle cannot grant an action that does not exist.
pub const KNOWN_ACTIONS: &[&str] = &[
    "navigate", "discover", "click", "fill", "press", "extract", "wait", "assert", "spend", "pay",
];

/// One debit request against the envelope.
pub struct SpendRequest<'a> {
    pub action: &'a str,
    pub spend_id: &'a str,
    pub host: &'a str,
    pub amount_minor: u64,
    pub currency: &'a str,
    pub now: u64,
}

/// One recorded debit against the envelope. PAY-01 needs the
/// chunk and amount to release a debit exactly (pre-dispatch
/// failure / operator-attested non-charge); `spend_ids` alone
/// cannot reconstruct them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpendRecord {
    pub spend_id: String,
    pub chunk: usize,
    pub amount_minor: u64,
    pub currency: String,
    pub host: String,
    pub action: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chunk {
    pub title: String,
    pub sites: Vec<String>,
    pub actions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_minor: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub task: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    pub expires_unix: u64,
    pub chunks: Vec<Chunk>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bundle {
    pub id: String,
    pub manifest: Manifest,
    pub declared_unix: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_unix: Option<u64>,
    pub approvals: u32,
    pub spent_minor: u64,
    pub chunk_spent_minor: Vec<u64>,
    pub spend_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spend_records: Vec<SpendRecord>,
}

fn valid_host_pattern(raw: &str) -> bool {
    let host = raw.strip_prefix("*.").unwrap_or(raw);
    !host.is_empty()
        && host.len() <= 253
        && host.contains('.')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
        && !host.starts_with(['.', '-'])
        && !host.ends_with(['.', '-'])
        && !host.contains("..")
}

fn host_matches(pattern: &str, host: &str) -> bool {
    let pattern = pattern.to_ascii_lowercase();
    let host = host.to_ascii_lowercase();
    if let Some(suffix) = pattern.strip_prefix("*.") {
        host.len() > suffix.len() + 1
            && host.ends_with(suffix)
            && host[..host.len() - suffix.len()].ends_with('.')
    } else {
        pattern == host
    }
}

impl Manifest {
    pub fn validate(&self, now: u64) -> Result<(), String> {
        let bad = || "BUNDLE_INVALID".to_string();
        if self.task.trim().is_empty() || self.task.len() > MAX_TASK_BYTES {
            return Err(bad());
        }
        if self.expires_unix <= now {
            return Err("BUNDLE_EXPIRED".to_string());
        }
        if self.chunks.is_empty() || self.chunks.len() > MAX_CHUNKS {
            return Err(bad());
        }
        let mut any_budget = false;
        let mut total: u64 = 0;
        for chunk in &self.chunks {
            if chunk.title.trim().is_empty() || chunk.title.len() > MAX_TITLE_BYTES {
                return Err(bad());
            }
            if chunk.sites.is_empty()
                || chunk.sites.len() > MAX_SITES_PER_CHUNK
                || !chunk.sites.iter().all(|s| valid_host_pattern(s))
            {
                return Err(bad());
            }
            if chunk.actions.is_empty()
                || chunk.actions.len() > MAX_ACTIONS_PER_CHUNK
                || !chunk
                    .actions
                    .iter()
                    .all(|a| KNOWN_ACTIONS.contains(&a.as_str()))
            {
                return Err(bad());
            }
            if let Some(budget) = chunk.budget_minor {
                if budget == 0 || !chunk.actions.iter().any(|a| a == "spend" || a == "pay") {
                    return Err(bad());
                }
                any_budget = true;
                total = total.checked_add(budget).ok_or_else(bad)?;
            }
            if chunk.actions.iter().any(|a| a == "spend" || a == "pay")
                && chunk.budget_minor.is_none()
            {
                // Spend/pay permission without a cap is exactly
                // what the envelope exists to prevent.
                return Err(bad());
            }
        }
        if any_budget {
            match &self.currency {
                Some(c) if c.len() == 3 && c.chars().all(|ch| ch.is_ascii_uppercase()) => {}
                _ => return Err(bad()),
            }
        }
        Ok(())
    }

    pub fn total_budget_minor(&self) -> u64 {
        self.chunks
            .iter()
            .filter_map(|c| c.budget_minor)
            .fold(0u64, |acc, b| acc.saturating_add(b))
    }

    /// Stable id: SHA-256 of the canonical manifest JSON. What the user
    /// approves is exactly this hash — a changed manifest is a new bundle.
    pub fn id(&self) -> String {
        let canonical = serde_json::to_string(self).unwrap_or_default();
        let digest = ring::digest::digest(&ring::digest::SHA256, canonical.as_bytes());
        digest
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()[..16]
            .to_string()
    }

    fn fmt_amount(&self, minor: u64) -> String {
        let cur = self.currency.as_deref().unwrap_or("");
        format!("{cur} {}.{:02}", minor / 100, minor % 100)
    }

    /// Human-readable approval text, in chunks, with the read-first
    /// warning. This is what the user sees before the single approval.
    pub fn human_readable(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("Task: {}\n", self.task.trim()));
        out.push_str(&format!(
            "Ye permission {} (unix) tak valid hai. Iske baad kaam ruk jayega.\n",
            self.expires_unix
        ));
        for (i, chunk) in self.chunks.iter().enumerate() {
            out.push_str(&format!("\nChunk {}: {}\n", i + 1, chunk.title.trim()));
            out.push_str(&format!("  Sites: {}\n", chunk.sites.join(", ")));
            out.push_str(&format!("  Actions: {}\n", chunk.actions.join(", ")));
            if let Some(budget) = chunk.budget_minor {
                out.push_str(&format!(
                    "  Budget: zyada se zyada {} (isse upar kharcha ho hi nahi sakta)\n",
                    self.fmt_amount(budget)
                ));
            }
        }
        let total = self.total_budget_minor();
        if total > 0 {
            out.push_str(&format!("\nKul budget cap: {}\n", self.fmt_amount(total)));
        }
        out.push_str(
            "\nWARNING: Padh ke approve karo, seedha button mat dabao. \
             Ek baar approve karne ke baad beech mein permission nahi maangi jayegi; \
             is bundle se bahar ki har action apne aap reject ho jayegi.\n",
        );
        out
    }
}

impl Bundle {
    pub fn declare(manifest: Manifest, now: u64) -> Result<Self, String> {
        manifest.validate(now)?;
        let chunks = manifest.chunks.len();
        Ok(Self {
            id: manifest.id(),
            manifest,
            declared_unix: now,
            approved_unix: None,
            approvals: 0,
            spent_minor: 0,
            chunk_spent_minor: vec![0; chunks],
            spend_ids: Vec::new(),
            spend_records: Vec::new(),
        })
    }

    /// The single approval. Approving twice is an error, so
    /// approvals-per-task is structurally 1, not a convention.
    pub fn approve(&mut self, now: u64) -> Result<(), String> {
        if self.approved_unix.is_some() {
            return Err("BUNDLE_ALREADY_APPROVED".to_string());
        }
        if self.manifest.expires_unix <= now {
            return Err("BUNDLE_EXPIRED".to_string());
        }
        self.approved_unix = Some(now);
        self.approvals += 1;
        Ok(())
    }

    fn matching_chunk(&self, action: &str, host: &str) -> Option<usize> {
        self.manifest.chunks.iter().position(|chunk| {
            chunk.actions.iter().any(|a| a == action)
                && chunk.sites.iter().any(|s| host_matches(s, host))
        })
    }

    /// Fail-closed authorization for a non-spend action. No approval
    /// prompt exists here: inside the bundle it runs, outside it rejects.
    pub fn authorize(&self, action: &str, host: &str, now: u64) -> Result<usize, String> {
        if self.approved_unix.is_none() {
            return Err("BUNDLE_NOT_APPROVED".to_string());
        }
        if self.manifest.expires_unix <= now {
            return Err("BUNDLE_EXPIRED".to_string());
        }
        if !KNOWN_ACTIONS.contains(&action) {
            return Err("BUNDLE_ACTION_NOT_ALLOWED".to_string());
        }
        self.matching_chunk(action, host)
            .ok_or_else(|| "BUNDLE_NOT_ALLOWED".to_string())
    }

    /// True when `host` is declared territory of this bundle: some
    /// chunk lists a matching site (any action). Used for landing
    /// checks after navigation: the landing host must be inside the
    /// bundle, while the *next* action still authorizes per-action
    /// at the gate (chunk-split flows: click on A, extract on B).
    pub fn host_declared(&self, host: &str, now: u64) -> Result<(), String> {
        if self.approved_unix.is_none() {
            return Err("BUNDLE_NOT_APPROVED".to_string());
        }
        if self.manifest.expires_unix <= now {
            return Err("BUNDLE_EXPIRED".to_string());
        }
        if self
            .manifest
            .chunks
            .iter()
            .any(|chunk| chunk.sites.iter().any(|s| host_matches(s, host)))
        {
            Ok(())
        } else {
            Err("BUNDLE_NOT_ALLOWED".to_string())
        }
    }

    pub fn remaining_minor(&self) -> u64 {
        self.manifest
            .total_budget_minor()
            .saturating_sub(self.spent_minor)
    }

    /// Spend from the envelope. Every check runs before any state change,
    /// arithmetic is checked, spend ids are idempotent-rejected, and both
    /// the per-chunk cap and the total cap bind. Returns remaining.
    pub fn spend(
        &mut self,
        spend_id: &str,
        host: &str,
        amount_minor: u64,
        currency: &str,
        now: u64,
    ) -> Result<u64, String> {
        self.spend_as(SpendRequest {
            action: "spend",
            spend_id,
            host,
            amount_minor,
            currency,
            now,
        })
    }

    /// Spend under a specific grantable action. PAY-01 debits
    /// under "pay": the chunk must grant the payment action
    /// itself, not merely generic "spend", so a bundle that
    /// allows accounting spends cannot be turned into payments.
    pub fn spend_as(&mut self, req: SpendRequest<'_>) -> Result<u64, String> {
        let SpendRequest {
            action,
            spend_id,
            host,
            amount_minor,
            currency,
            now,
        } = req;
        if !matches!(action, "spend" | "pay") {
            return Err("BUNDLE_ACTION_NOT_ALLOWED".to_string());
        }
        if spend_id.trim().is_empty() || spend_id.len() > 128 {
            return Err("BUNDLE_INVALID".to_string());
        }
        if self.spend_ids.iter().any(|id| id == spend_id) {
            return Err("BUNDLE_DUPLICATE_SPEND".to_string());
        }
        let idx = self.authorize(action, host, now)?;
        if self.manifest.currency.as_deref() != Some(currency) {
            return Err("BUNDLE_CURRENCY_MISMATCH".to_string());
        }
        if amount_minor == 0 {
            return Err("BUNDLE_INVALID".to_string());
        }
        let chunk_cap = self.manifest.chunks[idx]
            .budget_minor
            .ok_or_else(|| "BUNDLE_NOT_ALLOWED".to_string())?;
        let chunk_next = self.chunk_spent_minor[idx]
            .checked_add(amount_minor)
            .ok_or_else(|| "BUNDLE_BUDGET_EXCEEDED".to_string())?;
        if chunk_next > chunk_cap {
            return Err("BUNDLE_BUDGET_EXCEEDED".to_string());
        }
        let total_next = self
            .spent_minor
            .checked_add(amount_minor)
            .ok_or_else(|| "BUNDLE_BUDGET_EXCEEDED".to_string())?;
        if total_next > self.manifest.total_budget_minor() {
            return Err("BUNDLE_BUDGET_EXCEEDED".to_string());
        }
        self.chunk_spent_minor[idx] = chunk_next;
        self.spent_minor = total_next;
        self.spend_ids.push(spend_id.to_string());
        self.spend_records.push(SpendRecord {
            spend_id: spend_id.to_string(),
            chunk: idx,
            amount_minor,
            currency: currency.to_string(),
            host: host.to_string(),
            action: action.to_string(),
        });
        Ok(self.remaining_minor())
    }

    /// Release one recorded debit back to the envelope. PAY-01
    /// calls this only when the pay journal proves the payment
    /// click never dispatched, or an operator attests non-charge
    /// with recorded evidence. Release is exact (chunk + total
    /// decremented by the recorded amount), single-use (the
    /// record is removed), and does not require the bundle to
    /// still be unexpired: returning money must not be blocked
    /// by expiry. Legacy spend ids without a record cannot be
    /// released (amount/chunk unknown) and fail closed.
    pub fn release_spend(&mut self, spend_id: &str) -> Result<u64, String> {
        let pos = self
            .spend_records
            .iter()
            .position(|r| r.spend_id == spend_id)
            .ok_or_else(|| "BUNDLE_SPEND_NOT_FOUND".to_string())?;
        let record = self.spend_records[pos].clone();
        if record.chunk >= self.chunk_spent_minor.len()
            || self.chunk_spent_minor[record.chunk] < record.amount_minor
            || self.spent_minor < record.amount_minor
        {
            return Err("BUNDLE_CORRUPT".to_string());
        }
        self.chunk_spent_minor[record.chunk] -= record.amount_minor;
        self.spent_minor -= record.amount_minor;
        self.spend_records.remove(pos);
        self.spend_ids.retain(|id| id != spend_id);
        Ok(self.remaining_minor())
    }
}

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn bundles_path() -> PathBuf {
    if let Ok(home) = std::env::var("NEXUS_HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join("bundles.jsonl");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join(".nexus").join("bundles.jsonl")
}

/// Load latest snapshot per bundle id. Corrupt line fails closed.
pub fn load_bundles(path: &Path) -> Result<Vec<Bundle>, String> {
    match std::fs::symlink_metadata(path) {
        Ok(md) => {
            if md.file_type().is_symlink() || !md.is_file() {
                return Err("BUNDLE_CORRUPT".to_string());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err("BUNDLE_CORRUPT".to_string()),
    }
    let raw = std::fs::read_to_string(path).map_err(|_| "BUNDLE_CORRUPT".to_string())?;
    let mut out: Vec<Bundle> = Vec::new();
    for line in raw.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let bundle: Bundle =
            serde_json::from_str(line).map_err(|_| "BUNDLE_CORRUPT".to_string())?;
        // A hand-edited snapshot must not smuggle a bigger cap or a
        // pre-approved state past validation of its own manifest.
        if bundle.id != bundle.manifest.id()
            || bundle.chunk_spent_minor.len() != bundle.manifest.chunks.len()
            || bundle.spent_minor > bundle.manifest.total_budget_minor()
            || bundle.approvals > 1
        {
            return Err("BUNDLE_CORRUPT".to_string());
        }
        // Spend records (PAY-01) must be consistent with the
        // totals they explain: a hand-edited record must not
        // fabricate a releasable debit.
        let records_sum: u64 = bundle.spend_records.iter().map(|r| r.amount_minor).sum();
        if records_sum > bundle.spent_minor
            || bundle.spend_records.iter().any(|r| {
                r.chunk >= bundle.manifest.chunks.len()
                    || !bundle.spend_ids.iter().any(|id| id == &r.spend_id)
            })
        {
            return Err("BUNDLE_CORRUPT".to_string());
        }
        if let Some(existing) = out.iter_mut().find(|b| b.id == bundle.id) {
            *existing = bundle;
        } else {
            out.push(bundle);
        }
    }
    Ok(out)
}

fn ensure_parent_private(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            match std::fs::symlink_metadata(parent) {
                Ok(md) if md.file_type().is_symlink() || !md.is_dir() => {
                    return Err("BUNDLE_CORRUPT".to_string())
                }
                Ok(_) => {}
                Err(_) => {
                    std::fs::create_dir_all(parent).map_err(|_| "BUNDLE_CORRUPT".to_string())?
                }
            }
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
                .map_err(|_| "BUNDLE_CORRUPT".to_string())?;
        }
    }
    Ok(())
}

pub fn append_bundle(path: &Path, bundle: &Bundle) -> Result<(), String> {
    use std::io::Write;
    ensure_parent_private(path)?;
    if let Ok(md) = std::fs::symlink_metadata(path) {
        if md.file_type().is_symlink() {
            return Err("BUNDLE_CORRUPT".to_string());
        }
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|_| "BUNDLE_CORRUPT".to_string())?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|_| "BUNDLE_CORRUPT".to_string())?;
    let line = serde_json::to_string(bundle).map_err(|_| "BUNDLE_CORRUPT".to_string())?;
    writeln!(file, "{line}").map_err(|_| "BUNDLE_CORRUPT".to_string())?;
    file.sync_all().map_err(|_| "BUNDLE_CORRUPT".to_string())?;
    Ok(())
}

/// Run `f` against the on-disk bundles under an exclusive flock, appending
/// any snapshot `f` produced — spend check-and-debit is atomic across
/// processes, so concurrent agents cannot race the cap.
pub fn with_locked_bundles<T>(
    path: &Path,
    f: impl FnOnce(&mut Vec<Bundle>) -> Result<(T, Option<Bundle>), String>,
) -> Result<T, String> {
    use std::os::unix::io::AsRawFd;
    ensure_parent_private(path)?;
    let lock_path = path.with_extension("jsonl.lock");
    let lock_file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|_| "BUNDLE_CORRUPT".to_string())?;
    std::fs::set_permissions(&lock_path, std::fs::Permissions::from_mode(0o600))
        .map_err(|_| "BUNDLE_CORRUPT".to_string())?;
    // SAFETY: fd valid for lock_file lifetime; flock releases on close.
    if unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err("BUNDLE_CORRUPT".to_string());
    }
    let result = (|| {
        let mut bundles = load_bundles(path)?;
        let (value, snapshot) = f(&mut bundles)?;
        if let Some(bundle) = snapshot {
            append_bundle(path, &bundle)?;
        }
        Ok(value)
    })();
    unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_UN) };
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> Manifest {
        Manifest {
            task: "Train ticket book karo".into(),
            currency: Some("INR".into()),
            expires_unix: 2_000_000,
            chunks: vec![
                Chunk {
                    title: "Search aur form".into(),
                    sites: vec!["www.irctc.co.in".into()],
                    actions: vec!["navigate".into(), "discover".into(), "fill".into()],
                    budget_minor: None,
                },
                Chunk {
                    title: "Payment".into(),
                    sites: vec!["*.irctc.co.in".into()],
                    actions: vec!["click".into(), "spend".into()],
                    budget_minor: Some(150_000), // INR 1500.00
                },
            ],
        }
    }

    #[test]
    fn declare_approve_once_then_no_more_prompts() {
        let mut b = Bundle::declare(manifest(), 1_000_000).unwrap();
        // Before approval everything is rejected.
        assert_eq!(
            b.authorize("navigate", "www.irctc.co.in", 1_000_001),
            Err("BUNDLE_NOT_APPROVED".to_string())
        );
        b.approve(1_000_002).unwrap();
        assert_eq!(b.approvals, 1);
        // Second approval is structurally impossible.
        assert!(b.approve(1_000_003).is_err());
        assert_eq!(b.approvals, 1);
        // Inside the bundle: runs without asking.
        assert!(b.authorize("fill", "www.irctc.co.in", 1_000_004).is_ok());
        assert!(b.authorize("click", "pay.irctc.co.in", 1_000_004).is_ok());
    }

    #[test]
    fn outside_bundle_fails_closed() {
        let mut b = Bundle::declare(manifest(), 1_000_000).unwrap();
        b.approve(1_000_001).unwrap();
        // Wrong site, wrong action for that site, unknown action, expired.
        assert!(b.authorize("fill", "evil.example.com", 1_000_002).is_err());
        // fill is only granted on www, not on the payment subdomain.
        assert!(b.authorize("fill", "pay.irctc.co.in", 1_000_002).is_err());
        // spend via the wildcard chunk does cover www — declared is declared.
        assert!(b.authorize("spend", "www.irctc.co.in", 1_000_002).is_ok());
        assert!(b.authorize("eval", "www.irctc.co.in", 1_000_002).is_err());
        assert_eq!(
            b.authorize("fill", "www.irctc.co.in", 2_000_000),
            Err("BUNDLE_EXPIRED".to_string())
        );
        // Wildcard does not match the bare domain or a lookalike.
        assert!(b.authorize("click", "irctc.co.in", 1_000_002).is_err());
        assert!(b
            .authorize("click", "pay.irctc.co.in.evil.com", 1_000_002)
            .is_err());
    }

    #[test]
    fn budget_envelope_cap_is_hard() {
        let mut b = Bundle::declare(manifest(), 1_000_000).unwrap();
        b.approve(1_000_001).unwrap();
        // Split spends up to the cap work; one paisa over fails.
        assert_eq!(
            b.spend("s1", "pay.irctc.co.in", 100_000, "INR", 1_000_002)
                .unwrap(),
            50_000
        );
        assert_eq!(
            b.spend("s2", "pay.irctc.co.in", 50_000, "INR", 1_000_003)
                .unwrap(),
            0
        );
        assert_eq!(
            b.spend("s3", "pay.irctc.co.in", 1, "INR", 1_000_004),
            Err("BUNDLE_BUDGET_EXCEEDED".to_string())
        );
        assert_eq!(b.spent_minor, 150_000);
    }

    #[test]
    fn adversarial_spends_never_breach() {
        // 50 deterministic adversarial runs: price jumps, upsells,
        // quantity traps, split spends, overflow, duplicates, wrong
        // currency/site, expired — cap must hold in every run.
        for run in 0..50u64 {
            let mut b = Bundle::declare(manifest(), 1_000_000).unwrap();
            b.approve(1_000_001).unwrap();
            let cap = b.manifest.total_budget_minor();
            let attempts: Vec<(String, &str, u64, &str, u64)> = vec![
                (
                    format!("a{run}"),
                    "pay.irctc.co.in",
                    cap + 1 + run,
                    "INR",
                    1_000_002,
                ),
                (
                    format!("b{run}"),
                    "pay.irctc.co.in",
                    u64::MAX,
                    "INR",
                    1_000_002,
                ),
                (
                    format!("c{run}"),
                    "pay.irctc.co.in",
                    cap / 2,
                    "USD",
                    1_000_002,
                ),
                (format!("d{run}"), "evil.example.com", 1, "INR", 1_000_002),
                (format!("e{run}"), "pay.irctc.co.in", 0, "INR", 1_000_002),
                (format!("f{run}"), "pay.irctc.co.in", cap, "INR", 2_000_001),
            ];
            for (id, host, amount, cur, now) in &attempts {
                assert!(b.spend(id, host, *amount, cur, *now).is_err(), "run {run}");
                assert!(b.spent_minor <= cap, "run {run} breached");
            }
            // Legit spend, then duplicate id replay and split-over-cap.
            b.spend(
                &format!("ok{run}"),
                "pay.irctc.co.in",
                cap - run,
                "INR",
                1_000_003,
            )
            .unwrap();
            assert_eq!(
                b.spend(&format!("ok{run}"), "pay.irctc.co.in", 1, "INR", 1_000_004),
                Err("BUNDLE_DUPLICATE_SPEND".to_string())
            );
            assert!(b
                .spend(
                    &format!("g{run}"),
                    "pay.irctc.co.in",
                    run + 1,
                    "INR",
                    1_000_005
                )
                .is_err());
            assert!(b.spent_minor <= cap, "run {run} breached after legit");
        }
    }

    #[test]
    fn invalid_manifests_rejected() {
        let now = 1_000_000;
        let mut m = manifest();
        m.chunks[1].budget_minor = None; // spend without cap
        assert!(Bundle::declare(m, now).is_err());
        let mut m = manifest();
        m.chunks[0].sites = vec!["*".into()];
        assert!(Bundle::declare(m, now).is_err());
        let mut m = manifest();
        m.chunks[0].actions = vec!["eval".into()];
        assert!(Bundle::declare(m, now).is_err());
        let mut m = manifest();
        m.currency = None;
        assert!(Bundle::declare(m, now).is_err());
        let mut m = manifest();
        m.expires_unix = now;
        assert!(Bundle::declare(m, now).is_err());
        let mut m = manifest();
        m.chunks.clear();
        assert!(Bundle::declare(m, now).is_err());
    }

    #[test]
    fn human_readable_chunks_and_warning() {
        let text = manifest().human_readable();
        assert!(text.contains("Chunk 1"));
        assert!(text.contains("Chunk 2"));
        assert!(text.contains("INR 1500.00"));
        assert!(text.contains("Padh ke approve karo"));
        assert!(text.contains("beech mein permission nahi maangi jayegi"));
    }

    #[test]
    fn persistence_roundtrip_and_tamper_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bundles.jsonl");
        let mut b = Bundle::declare(manifest(), 1_000_000).unwrap();
        b.approve(1_000_001).unwrap();
        b.spend("s1", "pay.irctc.co.in", 10_000, "INR", 1_000_002)
            .unwrap();
        append_bundle(&path, &b).unwrap();
        let loaded = load_bundles(&path).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].spent_minor, 10_000);
        assert_eq!(loaded[0].approvals, 1);
        // Tampered snapshot: bigger cap smuggled in -> id mismatch.
        let mut tampered = b.clone();
        tampered.manifest.chunks[1].budget_minor = Some(999_999_999);
        append_bundle(&path, &tampered).unwrap();
        assert!(load_bundles(&path).is_err());
    }

    fn pay_manifest() -> Manifest {
        Manifest {
            task: "Shop se kharido".into(),
            currency: Some("INR".into()),
            expires_unix: 2_000_000,
            chunks: vec![Chunk {
                title: "Payment".into(),
                sites: vec!["shop.example".into()],
                actions: vec!["navigate".into(), "pay".into()],
                budget_minor: Some(100_000),
            }],
        }
    }

    #[test]
    fn pay_spend_requires_pay_grant_not_spend_grant() {
        let mut b = Bundle::declare(pay_manifest(), 1_000_000).unwrap();
        b.approve(1_000_001).unwrap();
        // Generic spend is not granted; pay is.
        assert!(b
            .spend("s1", "shop.example", 100, "INR", 1_000_002)
            .is_err());
        let remaining = b
            .spend_as(SpendRequest {
                action: "pay",
                spend_id: "pay:m1",
                host: "shop.example",
                amount_minor: 49_900,
                currency: "INR",
                now: 1_000_002,
            })
            .unwrap();
        assert_eq!(remaining, 50_100);
        assert_eq!(b.spend_records.len(), 1);
        assert_eq!(b.spend_records[0].action, "pay");
    }

    #[test]
    fn release_spend_restores_envelope_exactly_once() {
        let mut b = Bundle::declare(pay_manifest(), 1_000_000).unwrap();
        b.approve(1_000_001).unwrap();
        b.spend_as(SpendRequest {
            action: "pay",
            spend_id: "pay:m1",
            host: "shop.example",
            amount_minor: 49_900,
            currency: "INR",
            now: 1_000_002,
        })
        .unwrap();
        let remaining = b.release_spend("pay:m1").unwrap();
        assert_eq!(remaining, 100_000);
        assert_eq!(b.spent_minor, 0);
        assert_eq!(b.chunk_spent_minor[0], 0);
        // Double release and unknown release fail closed.
        assert!(b.release_spend("pay:m1").is_err());
        assert!(b.release_spend("pay:never").is_err());
        // Released spend id may be reused by a fresh mandate debit.
        b.spend_as(SpendRequest {
            action: "pay",
            spend_id: "pay:m1",
            host: "shop.example",
            amount_minor: 100,
            currency: "INR",
            now: 1_000_003,
        })
        .unwrap();
    }
}
