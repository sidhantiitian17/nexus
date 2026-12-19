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
    host_matches_bytes(pattern.as_bytes(), host.as_bytes())
}

/// Pure byte core of `host_matches`: no allocation, no strings.
/// Exact patterns match case-insensitively (ASCII); a `*.` pattern
/// matches only a host with a non-empty extra label before the
/// suffix (`sub.a.example` yes, `a.example` and `xa.example` no).
/// Extracted like `debit`/`check_budgets` so bounded Kani proves
/// it over symbolic hosts; the allocating string version also
/// OOM-killed CBMC when reached through `authorize` (KANI-02,
/// 2026-12-19). Behaviour matches the previous implementation,
/// except non-ASCII hosts can no longer panic on a char-boundary
/// slice — byte comparison simply returns false.
fn host_matches_bytes(pattern: &[u8], host: &[u8]) -> bool {
    fn eq_ci(a: &[u8], b: &[u8]) -> bool {
        a.len() == b.len()
            && a.iter()
                .zip(b.iter())
                .all(|(x, y)| x.eq_ignore_ascii_case(y))
    }
    if pattern.len() >= 2 && pattern[0] == b'*' && pattern[1] == b'.' {
        let suffix = &pattern[2..];
        host.len() > suffix.len() + 1
            && host[host.len() - suffix.len() - 1] == b'.'
            && eq_ci(&host[host.len() - suffix.len()..], suffix)
    } else {
        eq_ci(pattern, host)
    }
}

/// Pure grant core: per-chunk facts are `(action_granted,
/// host_matched)`. The granting chunk is the first chunk where
/// *both* hold. `matching_chunk` computes the facts (action
/// string equality + `host_matches`) and delegates here.
fn grant_chunk(facts: &[(bool, bool)]) -> Option<usize> {
    facts.iter().position(|&(action, host)| action && host)
}

/// Pure reachability core: a host is declared territory when any
/// chunk's sites match it, whatever actions that chunk grants.
/// `host_declared` computes the per-chunk host flags and
/// delegates here. Reachability is landing territory only; it
/// must never grant an action (KANI-02 proves the separation
/// between this core and `grant_chunk` over all fact combos).
fn any_declared(host_matched: &[bool]) -> bool {
    host_matched.iter().any(|&matched| matched)
}

/// Pure accounting core of a spend: given current debits and caps,
/// decide the new (chunk, total) debits or reject. No allocation,
/// no strings — `spend_as` runs every other check (action, id,
/// duplicate, authorization, currency, cap presence) and then
/// delegates the amount decision here, so this function is the
/// envelope's arithmetic truth. Bounded Kani proves it at full
/// u64 width (see proofs module); error codes match spend_as.
fn debit(
    chunk_spent: u64,
    chunk_cap: u64,
    total_spent: u64,
    total_cap: u64,
    amount: u64,
) -> Result<(u64, u64), &'static str> {
    if amount == 0 {
        return Err("BUNDLE_INVALID");
    }
    let chunk_next = chunk_spent
        .checked_add(amount)
        .ok_or("BUNDLE_BUDGET_EXCEEDED")?;
    if chunk_next > chunk_cap {
        return Err("BUNDLE_BUDGET_EXCEEDED");
    }
    let total_next = total_spent
        .checked_add(amount)
        .ok_or("BUNDLE_BUDGET_EXCEEDED")?;
    if total_next > total_cap {
        return Err("BUNDLE_BUDGET_EXCEEDED");
    }
    Ok((chunk_next, total_next))
}

/// Pure budget rules of manifest validation, over per-chunk facts
/// (grants spend/pay?, budget cap). Spend/pay permission without
/// a cap is exactly what the envelope exists to prevent; a cap
/// without a spend/pay grant is meaningless; zero caps and a
/// budget sum overflowing u64 are invalid. Returns whether any
/// chunk carries a budget (currency then required). Extracted
/// like `debit` so bounded Kani proves it at full u64 width;
/// `Manifest::validate` delegates here after its string checks.
fn check_budgets(facts: &[(bool, Option<u64>)]) -> Result<bool, &'static str> {
    let mut any_budget = false;
    let mut total: u64 = 0;
    for &(has_spend, budget) in facts {
        match budget {
            Some(b) => {
                if b == 0 || !has_spend {
                    return Err("BUNDLE_INVALID");
                }
                any_budget = true;
                total = total.checked_add(b).ok_or("BUNDLE_INVALID")?;
            }
            None => {
                if has_spend {
                    return Err("BUNDLE_INVALID");
                }
            }
        }
    }
    Ok(any_budget)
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
        let mut budget_facts: Vec<(bool, Option<u64>)> = Vec::new();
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
            budget_facts.push((
                chunk.actions.iter().any(|a| a == "spend" || a == "pay"),
                chunk.budget_minor,
            ));
        }
        let any_budget = check_budgets(&budget_facts).map_err(|_| bad())?;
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
        let facts: Vec<(bool, bool)> = self
            .manifest
            .chunks
            .iter()
            .map(|chunk| {
                (
                    chunk.actions.iter().any(|a| a == action),
                    chunk.sites.iter().any(|s| host_matches(s, host)),
                )
            })
            .collect();
        grant_chunk(&facts)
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
        let host_matched: Vec<bool> = self
            .manifest
            .chunks
            .iter()
            .map(|chunk| chunk.sites.iter().any(|s| host_matches(s, host)))
            .collect();
        if any_declared(&host_matched) {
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
        let chunk_cap = self.manifest.chunks[idx]
            .budget_minor
            .ok_or_else(|| "BUNDLE_NOT_ALLOWED".to_string())?;
        let (chunk_next, total_next) = debit(
            self.chunk_spent_minor[idx],
            chunk_cap,
            self.spent_minor,
            self.manifest.total_budget_minor(),
            amount_minor,
        )
        .map_err(str::to_string)?;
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
    fn reachability_does_not_grant_action_at_bundle_level() {
        // KANI-02 concrete pin: pay.irctc.co.in is declared
        // territory (wildcard chunk), but `fill`/`extract` are
        // not granted there, so authorize must still reject.
        let mut b = Bundle::declare(manifest(), 1_000_000).unwrap();
        b.approve(1_000_001).unwrap();
        assert!(b.host_declared("pay.irctc.co.in", 1_000_002).is_ok());
        assert!(b.authorize("fill", "pay.irctc.co.in", 1_000_002).is_err());
        assert!(b
            .authorize("extract", "pay.irctc.co.in", 1_000_002)
            .is_err());
        // Granted action on the same declared host still works,
        // and an undeclared host rejects even a granted action.
        assert!(b.authorize("click", "pay.irctc.co.in", 1_000_002).is_ok());
        assert!(b.host_declared("evil.example.com", 1_000_002).is_err());
        assert!(b.authorize("click", "evil.example.com", 1_000_002).is_err());
    }

    #[test]
    fn host_matches_bytes_boundary_table() {
        assert!(host_matches_bytes(b"a.example", b"a.example"));
        assert!(host_matches_bytes(b"A.Example", b"a.example"));
        assert!(!host_matches_bytes(b"a.example", b"sub.a.example"));
        assert!(host_matches_bytes(b"*.a.example", b"sub.a.example"));
        assert!(host_matches_bytes(b"*.a.example", b"SUB.A.EXAMPLE"));
        assert!(!host_matches_bytes(b"*.a.example", b"a.example"));
        assert!(!host_matches_bytes(b"*.a.example", b"xa.example"));
        assert!(!host_matches_bytes(b"*.a.example", b".a.example"));
        assert!(!host_matches_bytes(b"*.a.example", b"sub.b.example"));
        assert_eq!(grant_chunk(&[(false, true)]), None);
        assert_eq!(grant_chunk(&[(false, true), (true, true)]), Some(1));
        assert!(any_declared(&[false, true]));
        assert!(!any_declared(&[false, false]));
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

/// Bounded-Kani proofs (KANI-01, 2026-12-19). Scope is deliberate
/// and stated per harness: numeric/accounting invariants over at
/// most 2 chunks with fixed short strings and fully symbolic u64
/// amounts, caps and timestamps. String-heavy paths (host pattern
/// matching, human-readable text) stay with unit tests — Kani's
/// string support would make those proofs theatre, and an
/// unstubbed first attempt OOM-killed CBMC on this 6 GiB VM.
/// Where a harness stubs a helper, the property proven is exactly
/// the part that remains, and the stub is named in the harness.
/// Bundles are constructed directly (pub fields) so no proof calls
/// ring SHA-256 through `Manifest::id`.
#[cfg(kani)]
mod proofs {
    use super::*;

    fn spend_chunk(site: &str, cap: u64) -> Chunk {
        Chunk {
            title: "c".to_string(),
            sites: vec![site.to_string()],
            actions: vec!["spend".to_string()],
            budget_minor: Some(cap),
        }
    }

    fn approved_bundle(chunks: Vec<Chunk>, expires_unix: u64) -> Bundle {
        let n = chunks.len();
        Bundle {
            id: "kani".to_string(),
            manifest: Manifest {
                task: "t".to_string(),
                currency: Some("INR".to_string()),
                expires_unix,
                chunks,
            },
            declared_unix: 0,
            approved_unix: Some(0),
            approvals: 1,
            spent_minor: 0,
            chunk_spent_minor: vec![0; n],
            spend_ids: Vec::new(),
            spend_records: Vec::new(),
        }
    }

    /// The accounting core, proven at full u64 width with every
    /// input symbolic: caps, prior debits and amounts, including
    /// overflow-scale values. Two composed debits (split spends)
    /// never breach either cap, successful debits are exact, and
    /// rejection happens only for zero amount or a cap breach
    /// (checked-add overflow included). Prior debits are assumed
    /// within caps — the invariant this proof maintains.
    /// Spend-level composition OOM-killed CBMC on this 6 GiB VM
    /// through spend_as's String/Vec machinery, which is why the
    /// core was extracted into `debit`; spend_as delegates its
    /// amount decision here, and the single-spend boundary and
    /// duplicate-id behaviour are proven at spend level below.
    #[kani::proof]
    fn debit_core_caps_exactness_and_rejection() {
        let chunk_spent: u64 = kani::any();
        let chunk_cap: u64 = kani::any();
        let total_spent: u64 = kani::any();
        let total_cap: u64 = kani::any();
        let amount: u64 = kani::any();
        kani::assume(chunk_spent <= chunk_cap);
        kani::assume(total_spent <= total_cap);
        match debit(chunk_spent, chunk_cap, total_spent, total_cap, amount) {
            Ok((c1, t1)) => {
                assert!(amount >= 1);
                assert!(c1 <= chunk_cap && t1 <= total_cap);
                assert_eq!(c1, chunk_spent + amount);
                assert_eq!(t1, total_spent + amount);
                let amount2: u64 = kani::any();
                if let Ok((c2, t2)) = debit(c1, chunk_cap, t1, total_cap, amount2) {
                    assert!(c2 <= chunk_cap && t2 <= total_cap);
                    assert_eq!(c2, c1 + amount2);
                    assert_eq!(t2, t1 + amount2);
                }
            }
            Err(_) => {
                let chunk_breach = chunk_spent
                    .checked_add(amount)
                    .map_or(true, |n| n > chunk_cap);
                let total_breach = total_spent
                    .checked_add(amount)
                    .map_or(true, |n| n > total_cap);
                assert!(amount == 0 || chunk_breach || total_breach);
            }
        }
    }

    fn stub_authorize_ok0(
        _b: &Bundle,
        _action: &str,
        _host: &str,
        _now: u64,
    ) -> Result<usize, String> {
        Ok(0)
    }

    /// Single-spend boundary at full u64 width: amount 0 rejects,
    /// 1..=cap debits exactly, anything above cap (overflow-scale
    /// included) rejects with state unchanged. Authorization is
    /// stubbed to grant chunk 0, isolating the amount logic.
    #[kani::proof]
    #[kani::unwind(6)]
    #[kani::stub(Bundle::authorize, stub_authorize_ok0)]
    fn spend_amount_boundary_full_width() {
        let mut b = approved_bundle(vec![spend_chunk("a.example", 1000)], 1000);
        let amt: u64 = kani::any();
        let r = b.spend("s1", "a.example", amt, "INR", 20);
        if amt >= 1 && amt <= 1000 {
            assert!(r.is_ok());
            assert_eq!(b.spent_minor, amt);
        } else {
            assert!(r.is_err());
            assert_eq!(b.spent_minor, 0);
            assert!(b.spend_ids.is_empty());
        }
    }

    /// A recorded spend id can never debit twice. The bundle is
    /// constructed in its post-first-spend state (id recorded,
    /// symbolic amount within cap already debited) and the
    /// duplicate attempt must reject with state unchanged, for
    /// any duplicate amount below 4096. Two live spend_as calls
    /// OOM-killed CBMC on this VM; the guard being proven is the
    /// duplicate check itself, which this exercises directly.
    #[kani::proof]
    #[kani::unwind(6)]
    #[kani::stub(Bundle::authorize, stub_authorize_ok0)]
    fn spend_duplicate_id_rejected() {
        let amt1: u64 = kani::any();
        kani::assume(amt1 >= 1 && amt1 <= 1000);
        let mut b = approved_bundle(vec![spend_chunk("a.example", 1000)], 1000);
        b.spent_minor = amt1;
        b.chunk_spent_minor[0] = amt1;
        b.spend_ids.push("s1".to_string());
        let amt2: u64 = kani::any();
        kani::assume(amt2 < 4096);
        assert!(b.spend("s1", "a.example", amt2, "INR", 20).is_err());
        assert_eq!(b.spent_minor, amt1);
        assert_eq!(b.chunk_spent_minor[0], amt1);
    }

    /// Chunk matching, abstracted: match or no match. The
    /// authorize proof then covers the fail-closed gates
    /// (approval, expiry, known-action) for every matching
    /// outcome; matching exactness stays with unit tests.
    fn stub_matching_chunk(_b: &Bundle, _action: &str, _host: &str) -> Option<usize> {
        if kani::any() {
            Some(0)
        } else {
            None
        }
    }

    /// Ok implies approved, unexpired and a known action — for all
    /// symbolic timestamps, approval states and matching outcomes.
    /// Equivalently: unapproved, expired or unknown-action always
    /// rejects, whatever the chunks say.
    #[kani::proof]
    #[kani::unwind(12)]
    #[kani::stub(Bundle::matching_chunk, stub_matching_chunk)]
    fn authorize_gates_are_fail_closed() {
        let expires: u64 = kani::any();
        let now: u64 = kani::any();
        let approved: bool = kani::any();
        let pick: u8 = kani::any();
        kani::assume(pick < 3);
        // "click" and "spend" are known actions; "bogus" is not.
        let action = ["click", "spend", "bogus"][pick as usize];
        let chunk = Chunk {
            title: "c".to_string(),
            sites: vec!["a.example".to_string()],
            actions: vec!["click".to_string()],
            budget_minor: None,
        };
        let mut b = approved_bundle(vec![chunk], expires);
        if !approved {
            b.approved_unix = None;
        }
        let r = b.authorize(action, "a.example", now);
        if r.is_ok() {
            assert!(approved);
            assert!(expires > now);
            assert!(pick < 2);
        }
        if !approved || expires <= now || pick == 2 {
            assert!(r.is_err());
        }
    }

    /// Budget rules at full u64 width, three chunks with symbolic
    /// spend-grant flags and symbolic caps: check_budgets accepts
    /// iff every spend grant is capped, every cap is non-zero and
    /// attached to a spend grant, and the cap sum fits u64; the
    /// any-budget flag is exact. Manifest::validate delegates
    /// here after its string checks (unit-tested); a whole-
    /// validate harness was still in symbolic execution at a
    /// 240 s timeout on this VM, which is why the core was
    /// extracted, same as `debit`.
    #[kani::proof]
    #[kani::unwind(4)]
    fn check_budgets_rules_exact() {
        let facts: [(bool, Option<u64>); 3] = [
            (kani::any(), kani::any()),
            (kani::any(), kani::any()),
            (kani::any(), kani::any()),
        ];
        let mut expect_ok = true;
        let mut expect_any = false;
        let mut sum: u64 = 0;
        for &(has_spend, budget) in &facts {
            match budget {
                Some(b) => {
                    if b == 0 || !has_spend {
                        expect_ok = false;
                    }
                    expect_any = true;
                    match sum.checked_add(b) {
                        Some(n) => sum = n,
                        None => expect_ok = false,
                    }
                }
                None => {
                    if has_spend {
                        expect_ok = false;
                    }
                }
            }
        }
        match check_budgets(&facts) {
            Ok(any_budget) => {
                assert!(expect_ok);
                assert_eq!(any_budget, expect_any);
            }
            Err(_) => assert!(!expect_ok),
        }
    }

    /// KANI-02 (Dot spec, 2026-12-19): reachability must not
    /// grant action rights. Dot's two-input form: hold the
    /// parsed host, the action and the grants fixed, vary only
    /// reachability. Two direct attempts through real
    /// `authorize`/`host_declared` (symbolic timestamps, then
    /// concrete two-bundle) both OOM-killed CBMC on this 6 GiB
    /// VM (~435 s each) through String/Vec machinery, so the
    /// decision cores were extracted exactly like `debit` and
    /// `check_budgets`: `grant_chunk` (first chunk where action
    /// AND host both match) and `any_declared` (any host match,
    /// action-blind). This harness proves the separation over
    /// all symbolic fact combos for three chunks: a grant needs
    /// a chunk granting the action on a matching host; declared
    /// territory with no action grant anywhere grants nothing.
    /// Composition: wrappers compute facts with action string
    /// equality (unit-tested) and `host_matches_bytes` (proven
    /// below); approval/expiry/known-action gates are proven
    /// symbolically by `authorize_gates_are_fail_closed`.
    /// Concrete controls pin the declared-but-ungranted case so
    /// a reject-everything core cannot pass either.
    #[kani::proof]
    #[kani::unwind(4)]
    fn reachability_does_not_grant_action() {
        let facts: [(bool, bool); 3] = [
            (kani::any(), kani::any()),
            (kani::any(), kani::any()),
            (kani::any(), kani::any()),
        ];
        let grant = grant_chunk(&facts);
        let declared = any_declared(&[facts[0].1, facts[1].1, facts[2].1]);
        assert_eq!(declared, facts.iter().any(|&(_, host)| host));
        match grant {
            Some(i) => {
                assert!(facts[i].0 && facts[i].1);
                for j in 0..i {
                    assert!(!(facts[j].0 && facts[j].1));
                }
                assert!(declared);
            }
            None => {
                for &(action, host) in &facts {
                    assert!(!(action && host));
                }
            }
        }
        // The KANI-02 property in one line: no action grant
        // anywhere means no grant, however reachable the host is.
        if facts.iter().all(|&(action, _)| !action) {
            assert!(grant.is_none());
        }
        // Concrete controls: declared-but-ungranted rejects,
        // granted-on-declared grants, granted-on-undeclared
        // rejects.
        assert!(any_declared(&[true]));
        assert_eq!(grant_chunk(&[(false, true)]), None);
        assert_eq!(grant_chunk(&[(true, true)]), Some(0));
        assert_eq!(grant_chunk(&[(true, false)]), None);
        assert_eq!(grant_chunk(&[(false, true), (true, true)]), Some(1));
    }

    /// Host-pattern exactness over symbolic hosts (bounded
    /// length): a wildcard match implies a non-empty extra
    /// label, the dot guard, and a case-insensitive suffix; an
    /// exact match implies case-insensitive equality. Concrete
    /// table pins the boundary cases (`xa.example` must not
    /// match `*.a.example`, empty label must not match).
    #[kani::proof]
    #[kani::unwind(16)]
    fn host_matches_bytes_exact_and_wildcard() {
        assert!(host_matches_bytes(b"a.example", b"a.example"));
        assert!(host_matches_bytes(b"A.Example", b"a.example"));
        assert!(!host_matches_bytes(b"a.example", b"sub.a.example"));
        assert!(host_matches_bytes(b"*.a.example", b"sub.a.example"));
        assert!(host_matches_bytes(b"*.a.example", b"SUB.A.EXAMPLE"));
        assert!(!host_matches_bytes(b"*.a.example", b"a.example"));
        assert!(!host_matches_bytes(b"*.a.example", b"xa.example"));
        assert!(!host_matches_bytes(b"*.a.example", b".a.example"));
        assert!(!host_matches_bytes(b"*.a.example", b"sub.b.example"));
        let host: [u8; 13] = kani::any();
        let len: usize = kani::any();
        kani::assume(len <= 13);
        let h = &host[..len];
        if host_matches_bytes(b"*.a.example", h) {
            assert!(len > 10);
            assert_eq!(h[len - 10], b'.');
            for (i, &c) in b"a.example".iter().enumerate() {
                assert!(h[len - 9 + i].eq_ignore_ascii_case(&c));
            }
        }
        if host_matches_bytes(b"a.example", h) {
            assert_eq!(len, 9);
            for (i, &c) in b"a.example".iter().enumerate() {
                assert!(h[i].eq_ignore_ascii_case(&c));
            }
        }
    }
}
