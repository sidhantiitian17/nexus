//! Swarm ledger (SWARM-01): unified memory + hard claim dedup for many
//! agents sharing one Nexus deployment.
//!
//! Coordination lives in infrastructure, not in prompts: an agent claims a
//! canonical scope (normalized URL + question hash) with a lease; a second
//! agent claiming the same scope is refused immediately with the holder's
//! identity, so no two agents do the same work and no tokens are spent
//! negotiating. Typed notes (CLAIM/FACT/FAIL/OBSERVED/RESULT) form an
//! append-only board; agents read only the delta since their last seq.
//! FACT notes require a citation URL and the SHA-256 of the extract they
//! came from, so a fact without evidence cannot enter the ledger.
//!
//! Storage is JSONL at `<NEXUS_HOME>/ledger.jsonl` (default
//! `~/.nexus/ledger.jsonl`), owner-only (0600 file, 0700 dir, symlinks
//! refused). CLI mutations hold an exclusive flock across load+append, so
//! claim compare-and-set is atomic across processes on one machine.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub const DEFAULT_LEASE_SECS: u64 = 900;
pub const MAX_LEASE_SECS: u64 = 86_400;
pub const MAX_TEXT_BYTES: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum NoteKind {
    Claim,
    Fact,
    Fail,
    Observed,
    Result,
    Release,
    Corroborate,
    Dispute,
}

impl NoteKind {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.to_ascii_uppercase().as_str() {
            "CLAIM" => Ok(Self::Claim),
            "FACT" => Ok(Self::Fact),
            "FAIL" => Ok(Self::Fail),
            "OBSERVED" => Ok(Self::Observed),
            "RESULT" => Ok(Self::Result),
            "RELEASE" => Ok(Self::Release),
            "CORROBORATE" => Ok(Self::Corroborate),
            "DISPUTE" => Ok(Self::Dispute),
            _ => Err("LEDGER_INVALID".to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub seq: u64,
    pub ts: u64,
    pub kind: NoteKind,
    pub agent: String,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub citation_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extract_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_expiry: Option<u64>,
    /// For CORROBORATE/DISPUTE: seq of the FACT note they judge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_seq: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClaimConflict {
    pub holder: String,
    pub lease_expiry: u64,
}

/// Registrable-host approximation: last two labels, or three under a
/// common second-level suffix (co.uk, com.au, ...). IPs and single-label
/// hosts (localhost) are returned as-is. This is a heuristic, not the
/// full public-suffix list; it errs toward treating subdomains of one
/// site as one source, which is the safe direction for independence.
pub fn registrable_host(host: &str) -> String {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.parse::<std::net::IpAddr>().is_ok() {
        return host;
    }
    let labels: Vec<&str> = host.split('.').filter(|l| !l.is_empty()).collect();
    if labels.len() <= 2 {
        return labels.join(".");
    }
    let second_level = ["co", "com", "org", "net", "ac", "gov", "edu"];
    if labels[labels.len() - 1].len() == 2 && second_level.contains(&labels[labels.len() - 2]) {
        return labels[labels.len() - 3..].join(".");
    }
    labels[labels.len() - 2..].join(".")
}

pub fn citation_host(url: &str) -> Option<String> {
    url::Url::parse(url)
        .ok()
        .and_then(|p| p.host_str().map(registrable_host))
}

/// Citation URL (http/https with host) + 64-hex extract hash.
pub fn evidence_ok(citation_url: Option<&str>, extract_hash: Option<&str>) -> bool {
    let citation_ok = citation_url.is_some_and(|u| {
        url::Url::parse(u)
            .is_ok_and(|p| matches!(p.scheme(), "http" | "https") && p.host_str().is_some())
    });
    let hash_ok =
        extract_hash.is_some_and(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()));
    citation_ok && hash_ok
}

/// Canonical dedup key: normalized URL (lowercase scheme/host, fragment
/// dropped, default port dropped, trailing slash dropped, query pairs
/// sorted) plus, when a question is given, a hash of the normalized
/// question — so the same page under a different question is a different
/// scope, and the same question with different casing/spacing is not.
pub fn scope_key(url: &str, question: Option<&str>) -> Result<String, String> {
    let parsed = url::Url::parse(url.trim()).map_err(|_| "LEDGER_INVALID".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err("LEDGER_INVALID".to_string());
    }
    let mut key = format!(
        "{}://{}",
        parsed.scheme(),
        parsed.host_str().unwrap().to_ascii_lowercase()
    );
    if let Some(port) = parsed.port() {
        key.push_str(&format!(":{port}"));
    }
    let path = parsed.path().trim_end_matches('/');
    key.push_str(if path.is_empty() { "/" } else { path });
    if let Some(query) = parsed.query() {
        let mut pairs: Vec<&str> = query.split('&').filter(|p| !p.is_empty()).collect();
        pairs.sort_unstable();
        if !pairs.is_empty() {
            key.push('?');
            key.push_str(&pairs.join("&"));
        }
    }
    if let Some(q) = question {
        let normalized = q
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase();
        if !normalized.is_empty() {
            let digest = ring::digest::digest(&ring::digest::SHA256, normalized.as_bytes());
            let hex: String = digest.as_ref()[..8]
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            key.push('#');
            key.push_str(&hex);
        }
    }
    Ok(key)
}

#[derive(Debug, Default)]
pub struct Ledger {
    notes: Vec<Note>,
    claims: HashMap<String, (String, u64)>, // scope -> (agent, lease_expiry)
}

impl Ledger {
    pub fn from_notes(notes: Vec<Note>) -> Self {
        let mut ledger = Ledger {
            notes,
            claims: HashMap::new(),
        };
        for note in &ledger.notes {
            match note.kind {
                NoteKind::Claim => {
                    if let Some(expiry) = note.lease_expiry {
                        ledger
                            .claims
                            .insert(note.scope.clone(), (note.agent.clone(), expiry));
                    }
                }
                NoteKind::Release
                    if ledger
                        .claims
                        .get(&note.scope)
                        .is_some_and(|(agent, _)| agent == &note.agent) =>
                {
                    ledger.claims.remove(&note.scope);
                }
                _ => {}
            }
        }
        ledger
    }

    pub fn notes(&self) -> &[Note] {
        &self.notes
    }

    fn next_seq(&self) -> u64 {
        self.notes.last().map(|n| n.seq + 1).unwrap_or(1)
    }

    /// Atomic compare-and-set claim. Re-claiming your own scope renews the
    /// lease. An expired lease is reclaimable by anyone.
    pub fn claim(
        &mut self,
        agent: &str,
        scope: &str,
        lease_secs: u64,
        now: u64,
    ) -> Result<Note, ClaimConflict> {
        if let Some((holder, expiry)) = self.claims.get(scope) {
            if *expiry > now && holder != agent {
                return Err(ClaimConflict {
                    holder: holder.clone(),
                    lease_expiry: *expiry,
                });
            }
        }
        let lease = lease_secs.clamp(1, MAX_LEASE_SECS);
        let expiry = now.saturating_add(lease);
        let note = Note {
            seq: self.next_seq(),
            ts: now,
            kind: NoteKind::Claim,
            agent: agent.to_string(),
            scope: scope.to_string(),
            text: None,
            citation_url: None,
            extract_hash: None,
            lease_expiry: Some(expiry),
            target_seq: None,
        };
        self.claims
            .insert(scope.to_string(), (agent.to_string(), expiry));
        self.notes.push(note.clone());
        Ok(note)
    }

    /// Only the holder can release; releasing frees the scope immediately.
    pub fn release(&mut self, agent: &str, scope: &str, now: u64) -> Result<Note, String> {
        match self.claims.get(scope) {
            Some((holder, _)) if holder == agent => {}
            _ => return Err("LEDGER_NOT_HOLDER".to_string()),
        }
        self.claims.remove(scope);
        let note = Note {
            seq: self.next_seq(),
            ts: now,
            kind: NoteKind::Release,
            agent: agent.to_string(),
            scope: scope.to_string(),
            text: None,
            citation_url: None,
            extract_hash: None,
            lease_expiry: None,
            target_seq: None,
        };
        self.notes.push(note.clone());
        Ok(note)
    }

    /// Append a typed note. FACT requires citation URL + 64-hex extract
    /// hash; CLAIM/RELEASE go through claim()/release(), not here.
    #[allow(clippy::too_many_arguments)]
    pub fn note(
        &mut self,
        kind: NoteKind,
        agent: &str,
        scope: &str,
        text: Option<&str>,
        citation_url: Option<&str>,
        extract_hash: Option<&str>,
        now: u64,
    ) -> Result<Note, String> {
        if matches!(
            kind,
            NoteKind::Claim | NoteKind::Release | NoteKind::Corroborate | NoteKind::Dispute
        ) {
            return Err("LEDGER_INVALID".to_string());
        }
        if text.is_some_and(|t| t.len() > MAX_TEXT_BYTES) {
            return Err("LEDGER_INVALID".to_string());
        }
        if kind == NoteKind::Fact && !evidence_ok(citation_url, extract_hash) {
            return Err("LEDGER_FACT_UNVERIFIED".to_string());
        }
        let note = Note {
            seq: self.next_seq(),
            ts: now,
            kind,
            agent: agent.to_string(),
            scope: scope.to_string(),
            text: text.map(str::to_string),
            citation_url: citation_url.map(str::to_string),
            extract_hash: extract_hash.map(|h| h.to_ascii_lowercase()),
            lease_expiry: None,
            target_seq: None,
        };
        self.notes.push(note.clone());
        Ok(note)
    }

    fn fact_target(&self, target_seq: u64) -> Result<Note, String> {
        self.notes
            .iter()
            .find(|n| n.seq == target_seq && n.kind == NoteKind::Fact)
            .cloned()
            .ok_or_else(|| "RESEARCH_TARGET_INVALID".to_string())
    }

    fn already_judged(&self, kind: NoteKind, agent: &str, target_seq: u64) -> bool {
        self.notes
            .iter()
            .any(|n| n.kind == kind && n.agent == agent && n.target_seq == Some(target_seq))
    }

    /// RESEARCH-01: confirm another agent's FACT with evidence from a
    /// different registrable host. Self-confirmation, same-source
    /// echoes, evidence-free votes and repeat votes are all refused —
    /// independence is enforced here, not requested in a prompt.
    pub fn corroborate(
        &mut self,
        agent: &str,
        target_seq: u64,
        citation_url: Option<&str>,
        extract_hash: Option<&str>,
        text: Option<&str>,
        now: u64,
    ) -> Result<Note, String> {
        let fact = self.fact_target(target_seq)?;
        if fact.agent == agent {
            return Err("RESEARCH_SELF_CORROBORATION".to_string());
        }
        if !evidence_ok(citation_url, extract_hash) {
            return Err("LEDGER_FACT_UNVERIFIED".to_string());
        }
        let mine = citation_host(citation_url.unwrap());
        let theirs = fact.citation_url.as_deref().and_then(citation_host);
        if mine.is_none() || mine == theirs {
            return Err("RESEARCH_NOT_INDEPENDENT".to_string());
        }
        if self.already_judged(NoteKind::Corroborate, agent, target_seq) {
            return Err("RESEARCH_DUPLICATE".to_string());
        }
        if text.is_some_and(|t| t.len() > MAX_TEXT_BYTES) {
            return Err("LEDGER_INVALID".to_string());
        }
        let note = Note {
            seq: self.next_seq(),
            ts: now,
            kind: NoteKind::Corroborate,
            agent: agent.to_string(),
            scope: fact.scope.clone(),
            text: text.map(str::to_string),
            citation_url: citation_url.map(str::to_string),
            extract_hash: extract_hash.map(|h| h.to_ascii_lowercase()),
            lease_expiry: None,
            target_seq: Some(target_seq),
        };
        self.notes.push(note.clone());
        Ok(note)
    }

    /// RESEARCH-01: dispute a FACT. A reason is mandatory; citation +
    /// hash are optional counter-evidence but must come as a pair.
    /// The author disputing their own fact is a retraction and counts.
    pub fn dispute(
        &mut self,
        agent: &str,
        target_seq: u64,
        text: Option<&str>,
        citation_url: Option<&str>,
        extract_hash: Option<&str>,
        now: u64,
    ) -> Result<Note, String> {
        let fact = self.fact_target(target_seq)?;
        let reason = text.map(str::trim).filter(|t| !t.is_empty());
        if reason.is_none() || reason.is_some_and(|t| t.len() > MAX_TEXT_BYTES) {
            return Err("RESEARCH_INVALID".to_string());
        }
        if (citation_url.is_some() || extract_hash.is_some())
            && !evidence_ok(citation_url, extract_hash)
        {
            return Err("LEDGER_FACT_UNVERIFIED".to_string());
        }
        if self.already_judged(NoteKind::Dispute, agent, target_seq) {
            return Err("RESEARCH_DUPLICATE".to_string());
        }
        let note = Note {
            seq: self.next_seq(),
            ts: now,
            kind: NoteKind::Dispute,
            agent: agent.to_string(),
            scope: fact.scope.clone(),
            text: reason.map(str::to_string),
            citation_url: citation_url.map(str::to_string),
            extract_hash: extract_hash.map(|h| h.to_ascii_lowercase()),
            lease_expiry: None,
            target_seq: Some(target_seq),
        };
        self.notes.push(note.clone());
        Ok(note)
    }

    /// Only notes after `since_seq` — agents never re-read the whole board.
    pub fn delta(&self, since_seq: u64) -> Vec<Note> {
        self.notes()
            .iter()
            .filter(|n| n.seq > since_seq)
            .cloned()
            .collect()
    }

    pub fn search(&self, query: &str) -> Vec<Note> {
        let q = query.to_ascii_lowercase();
        self.notes()
            .iter()
            .filter(|n| {
                n.agent.to_ascii_lowercase().contains(&q)
                    || n.scope.to_ascii_lowercase().contains(&q)
                    || n.text
                        .as_deref()
                        .is_some_and(|t| t.to_ascii_lowercase().contains(&q))
            })
            .cloned()
            .collect()
    }

    /// Live claims right now — what an agent checks before picking work.
    pub fn active_claims(&self, now: u64) -> Vec<(String, String, u64)> {
        let mut out: Vec<(String, String, u64)> = self
            .claims
            .keys()
            .filter_map(|scope| {
                self.holder(scope, now)
                    .map(|(agent, expiry)| (scope.clone(), agent, expiry))
            })
            .collect();
        out.sort();
        out
    }

    pub fn holder(&self, scope: &str, now: u64) -> Option<(String, u64)> {
        self.claims
            .get(scope)
            .filter(|(_, expiry)| *expiry > now)
            .cloned()
    }
}

pub fn ledger_path() -> PathBuf {
    if let Ok(home) = std::env::var("NEXUS_HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join("ledger.jsonl");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join(".nexus").join("ledger.jsonl")
}

/// Load notes from JSONL. A corrupt line fails closed: the ledger is
/// never silently truncated or reset.
pub fn load_notes(path: &Path) -> Result<Vec<Note>, String> {
    match std::fs::symlink_metadata(path) {
        Ok(md) => {
            if md.file_type().is_symlink() || !md.is_file() {
                return Err("LEDGER_CORRUPT".to_string());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err("LEDGER_CORRUPT".to_string()),
    }
    let raw = std::fs::read_to_string(path).map_err(|_| "LEDGER_CORRUPT".to_string())?;
    let mut notes = Vec::new();
    for line in raw.lines() {
        if line.trim().is_empty() {
            continue;
        }
        notes.push(serde_json::from_str::<Note>(line).map_err(|_| "LEDGER_CORRUPT".to_string())?);
    }
    Ok(notes)
}

/// Append one note as a JSON line and fsync before returning.
fn ensure_parent_private(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            match std::fs::symlink_metadata(parent) {
                Ok(md) if md.file_type().is_symlink() || !md.is_dir() => {
                    return Err("LEDGER_CORRUPT".to_string())
                }
                Ok(_) => {}
                Err(_) => {
                    std::fs::create_dir_all(parent).map_err(|_| "LEDGER_CORRUPT".to_string())?
                }
            }
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
                .map_err(|_| "LEDGER_CORRUPT".to_string())?;
        }
    }
    Ok(())
}

pub fn append_note(path: &Path, note: &Note) -> Result<(), String> {
    use std::io::Write;
    ensure_parent_private(path)?;
    if let Ok(md) = std::fs::symlink_metadata(path) {
        if md.file_type().is_symlink() {
            return Err("LEDGER_CORRUPT".to_string());
        }
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|_| "LEDGER_CORRUPT".to_string())?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|_| "LEDGER_CORRUPT".to_string())?;
    let line = serde_json::to_string(note).map_err(|_| "LEDGER_CORRUPT".to_string())?;
    writeln!(file, "{line}").map_err(|_| "LEDGER_CORRUPT".to_string())?;
    file.sync_all().map_err(|_| "LEDGER_CORRUPT".to_string())?;
    Ok(())
}

/// Run `f` against the on-disk ledger under an exclusive flock, appending
/// any note `f` produced. This is what makes claim CAS atomic across
/// CLI processes, not just threads.
pub fn with_locked_ledger<T>(
    path: &Path,
    f: impl FnOnce(&mut Ledger) -> Result<(T, Option<Note>), String>,
) -> Result<T, String> {
    use std::os::unix::io::AsRawFd;
    ensure_parent_private(path)?;
    let lock_path = path.with_extension("jsonl.lock");
    let lock_file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|_| "LEDGER_CORRUPT".to_string())?;
    std::fs::set_permissions(&lock_path, std::fs::Permissions::from_mode(0o600))
        .map_err(|_| "LEDGER_CORRUPT".to_string())?;
    // SAFETY: fd is valid for the lifetime of lock_file; flock blocks
    // until the exclusive lock is held and releases on close.
    if unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err("LEDGER_CORRUPT".to_string());
    }
    let result = (|| {
        let mut ledger = Ledger::from_notes(load_notes(path)?);
        let (value, note) = f(&mut ledger)?;
        if let Some(note) = note {
            append_note(path, &note)?;
        }
        Ok(value)
    })();
    unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_UN) };
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    #[test]
    fn scope_key_canonicalizes_url_and_question() {
        let a = scope_key(
            "HTTPS://Example.COM:443/page/?b=2&a=1#frag",
            Some("What  is X?"),
        )
        .unwrap();
        let b = scope_key("https://example.com/page?a=1&b=2", Some("what is x?")).unwrap();
        assert_eq!(a, b);
        let c = scope_key(
            "https://example.com/page?a=1&b=2",
            Some("different question"),
        )
        .unwrap();
        assert_ne!(a, c);
        assert!(scope_key("not a url", None).is_err());
        assert!(scope_key("ftp://example.com/x", None).is_err());
    }

    #[test]
    fn duplicate_claim_rejected_with_holder_info() {
        let mut l = Ledger::default();
        let scope = scope_key("https://example.com/a", Some("q")).unwrap();
        l.claim("agent-1", &scope, 900, 1000).unwrap();
        let err = l.claim("agent-2", &scope, 900, 1001).unwrap_err();
        assert_eq!(err.holder, "agent-1");
        assert_eq!(err.lease_expiry, 1900);
        // Holder renewing its own lease is fine.
        l.claim("agent-1", &scope, 900, 1500).unwrap();
        assert_eq!(l.holder(&scope, 1500), Some(("agent-1".into(), 2400)));
    }

    #[test]
    fn expired_lease_reclaimable_and_release_frees_scope() {
        let mut l = Ledger::default();
        let scope = scope_key("https://example.com/a", None).unwrap();
        l.claim("agent-1", &scope, 60, 1000).unwrap();
        assert!(l.claim("agent-2", &scope, 60, 1059).is_err());
        l.claim("agent-2", &scope, 60, 1060).unwrap();
        // Non-holder cannot release.
        assert!(l.release("agent-1", &scope, 1061).is_err());
        l.release("agent-2", &scope, 1061).unwrap();
        assert_eq!(l.holder(&scope, 1061), None);
        l.claim("agent-3", &scope, 60, 1062).unwrap();
    }

    #[test]
    fn fact_requires_citation_and_hash() {
        let mut l = Ledger::default();
        let scope = scope_key("https://example.com/a", None).unwrap();
        assert!(l
            .note(NoteKind::Fact, "a", &scope, Some("x"), None, Some(HASH), 1)
            .is_err());
        assert!(l
            .note(
                NoteKind::Fact,
                "a",
                &scope,
                Some("x"),
                Some("https://example.com/a"),
                None,
                1
            )
            .is_err());
        assert!(l
            .note(
                NoteKind::Fact,
                "a",
                &scope,
                Some("x"),
                Some("https://example.com/a"),
                Some("short"),
                1
            )
            .is_err());
        l.note(
            NoteKind::Fact,
            "a",
            &scope,
            Some("x"),
            Some("https://example.com/a"),
            Some(HASH),
            1,
        )
        .unwrap();
        // FAIL/OBSERVED/RESULT need no citation; CLAIM via note() refused.
        l.note(NoteKind::Fail, "a", &scope, Some("paywall"), None, None, 2)
            .unwrap();
        assert!(l
            .note(NoteKind::Claim, "a", &scope, None, None, None, 3)
            .is_err());
    }

    #[test]
    fn delta_returns_only_new_notes_and_search_matches() {
        let mut l = Ledger::default();
        let scope = scope_key("https://example.com/a", None).unwrap();
        l.claim("agent-1", &scope, 900, 100).unwrap();
        l.note(
            NoteKind::Fail,
            "agent-1",
            &scope,
            Some("Paywall hit"),
            None,
            None,
            101,
        )
        .unwrap();
        let all = l.delta(0);
        assert_eq!(all.len(), 2);
        let new = l.delta(all[0].seq);
        assert_eq!(new.len(), 1);
        assert_eq!(new[0].kind, NoteKind::Fail);
        assert_eq!(l.delta(new[0].seq).len(), 0);
        assert_eq!(l.search("paywall").len(), 1);
        assert_eq!(l.search("agent-1").len(), 2);
        assert_eq!(l.search("nope").len(), 0);
    }

    #[test]
    fn concurrent_claims_exactly_one_wins() {
        let ledger = Arc::new(Mutex::new(Ledger::default()));
        let scope = scope_key("https://example.com/race", Some("q")).unwrap();
        let mut handles = Vec::new();
        for i in 0..32 {
            let ledger = Arc::clone(&ledger);
            let scope = scope.clone();
            handles.push(std::thread::spawn(move || {
                ledger
                    .lock()
                    .unwrap()
                    .claim(&format!("agent-{i}"), &scope, 900, 1000)
                    .is_ok()
            }));
        }
        let wins = handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .filter(|w| *w)
            .count();
        assert_eq!(wins, 1);
    }

    #[test]
    fn jsonl_roundtrip_rebuilds_claims_and_corrupt_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.jsonl");
        let scope = scope_key("https://example.com/a", None).unwrap();
        let mut l = Ledger::default();
        let n1 = l.claim("agent-1", &scope, 900, 1000).unwrap();
        append_note(&path, &n1).unwrap();
        let loaded = Ledger::from_notes(load_notes(&path).unwrap());
        assert_eq!(loaded.holder(&scope, 1001), Some(("agent-1".into(), 1900)));
        // Corrupt line must fail closed, not reset.
        std::fs::write(&path, "{not json}\n").unwrap();
        assert!(load_notes(&path).is_err());
    }
}
