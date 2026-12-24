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
/// Ek approval ki zyada se zyada umar: 30 din. Isse lambi
/// expiry wala bundle declare hi nahi hoga — permission
/// saalon tak zinda rakhna envelope ka maksad hi khatm kar deta hai.
pub const MAX_BUNDLE_LIFETIME_SECS: u64 = 30 * 24 * 60 * 60;
pub const MAX_SENDS_PER_CHUNK: usize = 16;
pub const MAX_FILES_PER_CHUNK: usize = 16;
pub const MAX_TITLE_BYTES: usize = 128;
/// Actions Nexus knows; a bundle cannot grant an action that does not exist.
/// OBSERVE-GRANT-01: "observe" is grantable — it is the
/// least-privilege read (numeric state rows only: no text, names,
/// field values or URLs), so a bundle must be able to grant it
/// without also granting discover/extract. "api" stays
/// non-grantable (separate fixture grant).
pub const KNOWN_ACTIONS: &[&str] = &[
    "navigate", "observe", "discover", "click", "fill", "press", "extract", "wait", "assert",
    "spend", "pay", // Page actions, each in its own word (docs/PAGE-ACTIONS.md).
    "select", "upload", "drag", "scroll",
    // BET1-CONSENT-02: consent_preview/approve/send/arm/hold/held/
    // release/deny authorize as one action; default stays deny.
    "consent",
];

/// One debit request against the envelope.
pub struct SpendRequest<'a> {
    pub action: &'a str,
    pub spend_id: &'a str,
    pub host: &'a str,
    /// Agent47: exact page origin when known. When both are set,
    /// spend authorizes origin-exact; host-only spend never
    /// matches an origin-pinned site (fail closed).
    pub scheme: Option<&'a str>,
    pub port: Option<u16>,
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

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

/// Closed enum of typed fields that an `observeFields` grant may expose.
/// Undeclared or unknown field names fail closed (never silently dropped).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ObserveField {
    Role,
    Label,
    Text,
    ValueOfNonsensitive,
    TableRows,
}

impl ObserveField {
    pub fn as_str(self) -> &'static str {
        match self {
            ObserveField::Role => "role",
            ObserveField::Label => "label",
            ObserveField::Text => "text",
            ObserveField::ValueOfNonsensitive => "value-of-nonsensitive",
            ObserveField::TableRows => "table-rows",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "role" => Some(ObserveField::Role),
            "label" => Some(ObserveField::Label),
            "text" => Some(ObserveField::Text),
            "value-of-nonsensitive" => Some(ObserveField::ValueOfNonsensitive),
            "table-rows" => Some(ObserveField::TableRows),
            _ => None,
        }
    }
}

/// Narrow typed observe grant attached to a chunk (Lane 7 OBSERVE-GRANT).
/// Separate from OBSERVE-GRANT-01 numeric `observe`: only when present
/// may `observe` be called with `fields: [...]`. Requires exact origin
/// patterns (scheme+host+port, no bare host, no wildcard) and a cumulative
/// budget (maxObserves + maxBytes) persisted across reloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObserveGrant {
    pub fields: Vec<ObserveField>,
    pub max_observes: u64,
    pub max_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chunk {
    pub title: String,
    pub sites: Vec<String>,
    pub actions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_minor: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observe_fields: Option<ObserveGrant>,
    /// Paths on this chunk's sites that a page may send data to without a
    /// payment signature, such as `/login`; `ws:/path` for a web socket.
    /// Everything else that a page sends is stopped (`send_allowed`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sends: Option<Vec<String>>,
    /// The only files that `upload` may read, for this chunk's sites.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<UploadFile>>,
}

/// Characters that move the cursor, hide, or change the reading direction.
pub(crate) fn misleading(c: char) -> bool {
    c.is_control()
        || matches!(c as u32,
            0xAD | 0x34F | 0x61C | 0x115F | 0x1160 | 0x17B4 | 0x17B5 | 0x180B..=0x180F
            | 0x2000..=0x200F | 0x2028..=0x202F | 0x205F..=0x206F | 0x3000 | 0x3164
            | 0xE000..=0xF8FF | 0xFE00..=0xFE0F | 0xFEFF | 0xFFA0 | 0xFFF0..=0xFFFD
            | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A | 0xE0000..=0x10FFFF)
}

/// One file that a page may get. The person signs the path and the hash; the
/// agent can only say the name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UploadFile {
    pub name: String,
    pub path: String,
    pub sha256: String,
}

impl UploadFile {
    fn valid(&self) -> bool {
        let word = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b);
        let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        let mut parts = self.path.split('/');
        !self.name.is_empty()
            && self.name.len() <= 64
            && self.name.bytes().all(word)
            && self.sha256.len() == 64
            && self.sha256.bytes().all(hex)
            && self.path.len() <= 1024
            && parts.next() == Some("")
            && parts.all(|p| !p.is_empty() && p != "." && p != "..")
            // The path is read by a person before signing.
            && !self.path.chars().any(misleading)
    }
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

/// The person's signature on one bundle in one store. Made only by
/// `sudo -k nexus approve bundle`; see `human_approval::bundle_request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HumanApproval {
    pub store: String,
    pub key_id: String,
    pub signature: String,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub human: Option<HumanApproval>,
    /// Set while loading: why the approval in the file does not count.
    #[serde(skip)]
    pub approval_refused: Option<&'static str>,
    pub spent_minor: u64,
    pub chunk_spent_minor: Vec<u64>,
    pub spend_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spend_records: Vec<SpendRecord>,
    /// ADV-20261220 (A07): every release leaves a permanent record.
    /// Without it, a spent-reset snapshot is byte-identical to a
    /// legit release of the only debit, and load cannot tell a
    /// forged reset from a real release. Shrinkage transitions
    /// must carry exactly one new release record.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub releases: Vec<ReleaseRecord>,
    /// Lane 7 OBSERVE-GRANT: cumulative persisted observe counters.
    /// Strictly monotone non-decreasing across all snapshots and restarts;
    /// there is no release path for observed counts or bytes.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub observed_count: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub observed_bytes: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chunk_observed_count: Vec<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chunk_observed_bytes: Vec<u64>,
}

/// One released debit, kept forever as audit trail.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseRecord {
    pub spend_id: String,
    pub chunk: usize,
    pub amount_minor: u64,
}

/// Agent47 (Dream-100 safety veto): a bundle site is either a bare
/// host pattern (`www.example.com`, `*.example.com` — legacy
/// territory: any scheme, any port) or an origin pattern
/// (`https://www.example.com`, `http://127.0.0.1:19471`,
/// `https://*.example.com:8443`) which pins scheme class and
/// effective port exactly. Agent23 proved bare-host territory
/// allows https->http downgrade and alt-port local services the
/// approver never saw; origin patterns are how a bundle declares
/// exact territory, and parallel mode requires them (see
/// parallel.rs). Approval text prints sites verbatim, so the
/// scheme:port the approver consents to is what is enforced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SitePattern {
    /// Declared scheme (`http`/`https`); `None` = bare host.
    pub scheme: Option<String>,
    /// Host pattern, possibly `*.`-prefixed.
    pub host: String,
    /// Declared port; `None` with a scheme means the scheme
    /// default (80/443). `None` bare means any port (legacy).
    pub port: Option<u16>,
}

pub fn parse_site_pattern(raw: &str) -> Option<SitePattern> {
    if raw.is_empty() || raw.len() > 320 || raw.trim() != raw {
        return None;
    }
    let (scheme, rest) = match raw.split_once("://") {
        Some((scheme, rest)) => {
            if !matches!(scheme, "http" | "https") {
                return None;
            }
            (Some(scheme.to_string()), rest)
        }
        None => (None, raw),
    };
    if rest.is_empty()
        || rest
            .bytes()
            .any(|b| matches!(b, b'/' | b'?' | b'#' | b'@' | b'\\' | b'%' | b' ') || b < 0x20)
    {
        return None;
    }
    let (host, port) = match rest.rsplit_once(':') {
        Some((host, port_raw)) => {
            // Canonical decimal port only: `080`, `+80`, `0` are
            // typos or traps, never a declared territory.
            if port_raw.is_empty()
                || !port_raw.bytes().all(|b| b.is_ascii_digit())
                || (port_raw.len() > 1 && port_raw.starts_with('0'))
            {
                return None;
            }
            let port: u32 = port_raw.parse().ok()?;
            if !(1..=65535).contains(&port) {
                return None;
            }
            (host, Some(port as u16))
        }
        None => (rest, None),
    };
    if scheme.is_none() && port.is_some() {
        // `host:port` without a scheme is ambiguous territory;
        // declare the full origin instead.
        return None;
    }
    // Bare hosts keep the historical dot requirement. Origin
    // patterns additionally allow the single label `localhost`
    // because scheme+port are pinned and shown at approval.
    let host_ok =
        valid_host_pattern(host) || (scheme.is_some() && host.eq_ignore_ascii_case("localhost"));
    if !host_ok {
        return None;
    }
    Some(SitePattern {
        scheme,
        host: host.to_string(),
        port,
    })
}

pub fn valid_site_pattern(raw: &str) -> bool {
    parse_site_pattern(raw).is_some()
}

/// Scheme security class: `https`/`wss` are the secure class,
/// `http`/`ws` the plain class. An origin pattern matches only
/// its own class, so a declared `https://host` territory can
/// never be entered over plaintext `http://`/`ws://` (agent23
/// downgrade), while the same site's `wss://` socket on the
/// declared port stays inside territory.
fn scheme_is_secure(scheme: &str) -> Option<bool> {
    match scheme {
        "https" | "wss" => Some(true),
        "http" | "ws" => Some(false),
        _ => None,
    }
}

fn scheme_default_port(scheme: &str) -> u16 {
    match scheme {
        "https" | "wss" => 443,
        _ => 80,
    }
}

/// Does declared site `pattern` cover the exact origin
/// (scheme, host, effective port)? Bare-host patterns cover any
/// scheme/port on a matching host (legacy, documented residual);
/// origin patterns pin scheme class and effective port.
pub fn site_matches_origin(pattern: &str, scheme: &str, host: &str, port: u16) -> bool {
    let Some(pat) = parse_site_pattern(pattern) else {
        return false;
    };
    if !host_matches(&pat.host, host) {
        return false;
    }
    match &pat.scheme {
        None => scheme_is_secure(scheme).is_some(),
        Some(declared) => {
            scheme_is_secure(declared) == scheme_is_secure(scheme)
                && scheme_is_secure(scheme).is_some()
                && pat.port.unwrap_or_else(|| scheme_default_port(declared)) == port
        }
    }
}

/// SOCKS-layer territory: the proxy sees host:port but no scheme.
/// An origin pattern's port constraint still binds here (declared
/// port or scheme default); scheme itself is enforced one layer
/// up by the Fetch document guard, which sees the full URL.
pub fn site_matches_host_port(pattern: &str, host: &str, port: u16) -> bool {
    let Some(pat) = parse_site_pattern(pattern) else {
        return false;
    };
    if !host_matches(&pat.host, host) {
        return false;
    }
    match &pat.scheme {
        None => true,
        Some(declared) => pat.port.unwrap_or_else(|| scheme_default_port(declared)) == port,
    }
}

/// Host-only territory (legacy `authorize`/`host_declared`
/// callers that cannot name a scheme/port): origin patterns do
/// NOT match here. Judging an origin-pinned site by host alone
/// would reopen the alt-port hole, so it fails closed.
fn site_matches_host_only(pattern: &str, host: &str) -> bool {
    match parse_site_pattern(pattern) {
        Some(pat) => pat.scheme.is_none() && host_matches(&pat.host, host),
        None => false,
    }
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

/// True when `raw` is an exact origin pattern: `http://` or `https://`
/// scheme, non-wildcard host, optional canonical port. No bare hosts and
/// no `*.` wildcards are permitted for typed `observeFields` grants.
pub fn is_exact_origin_pattern(raw: &str) -> bool {
    match parse_site_pattern(raw) {
        Some(pat) => pat.scheme.is_some() && !pat.host.starts_with("*."),
        None => false,
    }
}

/// Pure accounting core for cumulative typed observe debits.
#[allow(clippy::too_many_arguments)]
fn observe_debit(
    chunk_count: u64,
    chunk_max_count: u64,
    total_count: u64,
    total_max_count: u64,
    chunk_bytes: u64,
    chunk_max_bytes: u64,
    total_bytes: u64,
    total_max_bytes: u64,
    add_bytes: u64,
) -> Result<(u64, u64, u64, u64), &'static str> {
    let next_chunk_count = chunk_count
        .checked_add(1)
        .ok_or("OBSERVE_BUDGET_EXCEEDED")?;
    if next_chunk_count > chunk_max_count {
        return Err("OBSERVE_BUDGET_EXCEEDED");
    }
    let next_total_count = total_count
        .checked_add(1)
        .ok_or("OBSERVE_BUDGET_EXCEEDED")?;
    if next_total_count > total_max_count {
        return Err("OBSERVE_BUDGET_EXCEEDED");
    }
    let next_chunk_bytes = chunk_bytes
        .checked_add(add_bytes)
        .ok_or("OBSERVE_BUDGET_EXCEEDED")?;
    if next_chunk_bytes > chunk_max_bytes {
        return Err("OBSERVE_BUDGET_EXCEEDED");
    }
    let next_total_bytes = total_bytes
        .checked_add(add_bytes)
        .ok_or("OBSERVE_BUDGET_EXCEEDED")?;
    if next_total_bytes > total_max_bytes {
        return Err("OBSERVE_BUDGET_EXCEEDED");
    }
    Ok((
        next_chunk_count,
        next_total_count,
        next_chunk_bytes,
        next_total_bytes,
    ))
}

/// An exact path: no query, no pattern, nothing that is spelled two ways.
fn valid_send(raw: &str) -> bool {
    let path = raw.strip_prefix("ws:").unwrap_or(raw);
    let ok = |b: u8| b.is_ascii_alphanumeric() || b"/-_.~".contains(&b);
    path.len() <= 256
        && path.starts_with('/')
        && !path.starts_with("//")
        && path.bytes().all(ok)
        && !path.split('/').any(|p| p == "." || p == "..")
}

/// May the page send this request without a payment signature? Fixed rules
/// over method, address and what the person signed; the page's words are never
/// read. Reading (GET, HEAD, OPTIONS) is no sending. A site can still act on a
/// GET, which this cannot see.
pub fn send_allowed(manifest: &Manifest, method: &str, url: &str) -> bool {
    if matches!(method, "GET" | "HEAD" | "OPTIONS") {
        return true;
    }
    let Ok(u) = url::Url::parse(url) else {
        return false;
    };
    let (Some(host), Some(port)) = (u.host_str(), u.port_or_known_default()) else {
        return false;
    };
    manifest.chunks.iter().any(|c| {
        c.sends.iter().flatten().any(|s| s == u.path())
            && c.sites
                .iter()
                .any(|s| site_matches_origin(s, u.scheme(), host, port))
    })
}

/// The same rule for a session without a permission: a page may be read, and
/// may send only to this machine itself, by its fixed names. Any other name,
/// `x.localhost` included, counts as a site.
pub fn send_allowed_unsigned(method: &str, url: &str) -> bool {
    if matches!(method, "GET" | "HEAD" | "OPTIONS") {
        return true;
    }
    match url::Url::parse(url)
        .ok()
        .and_then(|u| Some(u.host()?.to_owned()))
    {
        Some(url::Host::Domain(d)) => d == "localhost",
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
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
        if self.expires_unix > now.saturating_add(MAX_BUNDLE_LIFETIME_SECS) {
            return Err("BUNDLE_EXPIRY_TOO_FAR".to_string());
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
                || !chunk.sites.iter().all(|s| valid_site_pattern(s))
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
            let sends = chunk.sends.as_deref().unwrap_or_default();
            if sends.len() > MAX_SENDS_PER_CHUNK || !sends.iter().all(|s| valid_send(s)) {
                return Err(bad());
            }
            // Files need exact sites and the word `upload`, and the other way
            // round: `upload` without a file could do nothing.
            let files = chunk.files.as_deref().unwrap_or_default();
            let twice = |f: &UploadFile| files.iter().filter(|g| g.name == f.name).count() > 1;
            if files.is_empty() == chunk.actions.iter().any(|a| a == "upload")
                || files.len() > MAX_FILES_PER_CHUNK
                || files.iter().any(|f| !f.valid() || twice(f))
                || (!files.is_empty() && !chunk.sites.iter().all(|s| is_exact_origin_pattern(s)))
            {
                return Err(bad());
            }
            budget_facts.push((
                chunk.actions.iter().any(|a| a == "spend" || a == "pay"),
                chunk.budget_minor,
            ));
            if let Some(og) = &chunk.observe_fields {
                if !chunk.actions.iter().any(|a| a == "observe") {
                    return Err(bad());
                }
                if !chunk.sites.iter().all(|s| is_exact_origin_pattern(s)) {
                    return Err(bad());
                }
                if og.fields.is_empty() || og.max_observes == 0 || og.max_bytes == 0 {
                    return Err(bad());
                }
                let mut seen_fields: Vec<ObserveField> = Vec::with_capacity(og.fields.len());
                for f in &og.fields {
                    if seen_fields.contains(f) {
                        return Err(bad());
                    }
                    seen_fields.push(*f);
                }
            }
        }
        let mut total_obs: u64 = 0;
        let mut total_obs_bytes: u64 = 0;
        for chunk in &self.chunks {
            if let Some(og) = &chunk.observe_fields {
                total_obs = total_obs.checked_add(og.max_observes).ok_or_else(bad)?;
                total_obs_bytes = total_obs_bytes.checked_add(og.max_bytes).ok_or_else(bad)?;
            }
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

    pub fn total_observe_max_count(&self) -> u64 {
        self.chunks
            .iter()
            .filter_map(|c| c.observe_fields.as_ref().map(|g| g.max_observes))
            .fold(0u64, |acc, b| acc.saturating_add(b))
    }

    pub fn total_observe_max_bytes(&self) -> u64 {
        self.chunks
            .iter()
            .filter_map(|c| c.observe_fields.as_ref().map(|g| g.max_bytes))
            .fold(0u64, |acc, b| acc.saturating_add(b))
    }

    /// Stable id: SHA-256 of the canonical manifest JSON. What the user
    /// approves is exactly this hash — a changed manifest is a new bundle.
    pub fn id(&self) -> String {
        self.digest()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()[..16]
            .to_string()
    }

    /// The whole hash. `id` is a short name for it, never proof.
    pub fn digest(&self) -> [u8; 32] {
        let canonical = serde_json::to_string(self).unwrap_or_default();
        let digest = ring::digest::digest(&ring::digest::SHA256, canonical.as_bytes());
        let mut out = [0; 32];
        out.copy_from_slice(digest.as_ref());
        out
    }

    pub fn fmt_amount(&self, minor: u64) -> String {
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
            for f in chunk.files.iter().flatten() {
                out.push_str(&format!("  File: {} (sha256 {})\n", f.path, f.sha256));
            }
            if let Some(og) = &chunk.observe_fields {
                let names: Vec<&str> = og.fields.iter().map(|f| f.as_str()).collect();
                out.push_str(&format!(
                    "  ObserveFields: [{}] (maxObserves: {}, maxBytes: {})\n",
                    names.join(", "),
                    og.max_observes,
                    og.max_bytes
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
        let has_observe_fields = manifest.chunks.iter().any(|c| c.observe_fields.is_some());
        Ok(Self {
            id: manifest.id(),
            manifest,
            declared_unix: now,
            approved_unix: None,
            approvals: 0,
            human: None,
            approval_refused: None,
            spent_minor: 0,
            chunk_spent_minor: vec![0; chunks],
            spend_ids: Vec::new(),
            spend_records: Vec::new(),
            releases: Vec::new(),
            observed_count: 0,
            observed_bytes: 0,
            chunk_observed_count: if has_observe_fields {
                vec![0; chunks]
            } else {
                Vec::new()
            },
            chunk_observed_bytes: if has_observe_fields {
                vec![0; chunks]
            } else {
                Vec::new()
            },
        })
    }

    /// The single approval. Approving twice is an error, so
    /// approvals-per-task is structurally 1, not a convention.
    ///
    /// This changes the value in memory only. In a store it counts for
    /// nothing without the person's signature: `load_bundles` checks.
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

    /// Approved and signed for `store`, as after the root command.
    #[cfg(test)]
    pub fn approve_for(&mut self, store: &Path, now: u64) -> Result<(), String> {
        self.approve(now)?;
        crate::human_approval::bundle_request::sign_for_test(self, store, now)
    }

    fn matching_chunk(&self, action: &str, host: &str) -> Option<usize> {
        let facts: Vec<(bool, bool)> = self
            .manifest
            .chunks
            .iter()
            .map(|chunk| {
                (
                    chunk.actions.iter().any(|a| a == action),
                    chunk.sites.iter().any(|s| site_matches_host_only(s, host)),
                )
            })
            .collect();
        grant_chunk(&facts)
    }

    fn matching_chunk_origin(
        &self,
        action: &str,
        scheme: &str,
        host: &str,
        port: u16,
    ) -> Option<usize> {
        let facts: Vec<(bool, bool)> = self
            .manifest
            .chunks
            .iter()
            .map(|chunk| {
                (
                    chunk.actions.iter().any(|a| a == action),
                    chunk
                        .sites
                        .iter()
                        .any(|s| site_matches_origin(s, scheme, host, port)),
                )
            })
            .collect();
        grant_chunk(&facts)
    }

    fn check_live(&self, now: u64) -> Result<(), String> {
        if self.approved_unix.is_none() {
            return Err("BUNDLE_NOT_APPROVED".to_string());
        }
        if self.manifest.expires_unix <= now {
            return Err("BUNDLE_EXPIRED".to_string());
        }
        Ok(())
    }

    /// Fail-closed authorization for a non-spend action. No approval
    /// prompt exists here: inside the bundle it runs, outside it rejects.
    pub fn authorize(&self, action: &str, host: &str, now: u64) -> Result<usize, String> {
        self.check_live(now)?;
        if !KNOWN_ACTIONS.contains(&action) {
            return Err("BUNDLE_ACTION_NOT_ALLOWED".to_string());
        }
        self.matching_chunk(action, host)
            .ok_or_else(|| "BUNDLE_NOT_ALLOWED".to_string())
    }

    /// Origin-exact authorization (agent47): the action must be
    /// granted on a site covering this exact scheme/host/port.
    /// This is what the engine gate and parallel pre-validation
    /// use; `authorize` remains for host-only legacy callers and
    /// never matches origin-pinned sites.
    pub fn authorize_origin(
        &self,
        action: &str,
        scheme: &str,
        host: &str,
        port: u16,
        now: u64,
    ) -> Result<usize, String> {
        self.check_live(now)?;
        if !KNOWN_ACTIONS.contains(&action) {
            return Err("BUNDLE_ACTION_NOT_ALLOWED".to_string());
        }
        self.matching_chunk_origin(action, scheme, host, port)
            .ok_or_else(|| "BUNDLE_NOT_ALLOWED".to_string())
    }

    /// The file of this name, if a chunk that covers this exact origin lists it.
    pub fn upload_file(
        &self,
        name: &str,
        scheme: &str,
        host: &str,
        port: u16,
        now: u64,
    ) -> Result<&UploadFile, String> {
        self.check_live(now)?;
        self.manifest
            .chunks
            .iter()
            .filter(|c| {
                c.actions.iter().any(|a| a == "upload")
                    && c.sites
                        .iter()
                        .any(|s| site_matches_origin(s, scheme, host, port))
            })
            .flat_map(|c| c.files.iter().flatten())
            .find(|f| f.name == name)
            .ok_or_else(|| "UPLOAD_NOT_APPROVED".to_string())
    }

    /// True when `host` is declared territory of this bundle: some
    /// chunk lists a matching site (any action). Used for landing
    /// checks after navigation: the landing host must be inside the
    /// bundle, while the *next* action still authorizes per-action
    /// at the gate (chunk-split flows: click on A, extract on B).
    // Retained legacy host-only API (tests + host-only callers);
    // origin-pinned sites never match here by design.
    #[allow(dead_code)]
    pub fn host_declared(&self, host: &str, now: u64) -> Result<(), String> {
        self.check_live(now)?;
        let host_matched: Vec<bool> = self
            .manifest
            .chunks
            .iter()
            .map(|chunk| chunk.sites.iter().any(|s| site_matches_host_only(s, host)))
            .collect();
        if any_declared(&host_matched) {
            Ok(())
        } else {
            Err("BUNDLE_NOT_ALLOWED".to_string())
        }
    }

    /// Origin-exact territory (agent47): landing/egress judged on
    /// scheme+host+effective port, not host alone.
    pub fn origin_declared(
        &self,
        scheme: &str,
        host: &str,
        port: u16,
        now: u64,
    ) -> Result<(), String> {
        self.check_live(now)?;
        let matched: Vec<bool> = self
            .manifest
            .chunks
            .iter()
            .map(|chunk| {
                chunk
                    .sites
                    .iter()
                    .any(|s| site_matches_origin(s, scheme, host, port))
            })
            .collect();
        if any_declared(&matched) {
            Ok(())
        } else {
            Err("BUNDLE_NOT_ALLOWED".to_string())
        }
    }

    /// SOCKS-layer territory (agent47): host+port, scheme judged
    /// by the Fetch guard. Origin-pattern ports bind here too.
    pub fn host_port_declared(&self, host: &str, port: u16, now: u64) -> Result<(), String> {
        self.check_live(now)?;
        let matched: Vec<bool> = self
            .manifest
            .chunks
            .iter()
            .map(|chunk| {
                chunk
                    .sites
                    .iter()
                    .any(|s| site_matches_host_port(s, host, port))
            })
            .collect();
        if any_declared(&matched) {
            Ok(())
        } else {
            Err("BUNDLE_NOT_ALLOWED".to_string())
        }
    }

    /// Authorize a typed `observe` request (`fields: [...]`) against
    /// an exact origin and closed field enum. Refuses if no chunk has
    /// `observeFields`, if any requested field is undeclared (never
    /// silently dropped), or if the cumulative observe budget is already
    /// exhausted.
    pub fn authorize_observe_fields(
        &self,
        scheme: &str,
        host: &str,
        port: u16,
        requested: &[ObserveField],
        now: u64,
    ) -> Result<usize, String> {
        self.check_live(now)?;
        if requested.is_empty() {
            return Err("MALFORMED_INPUT".to_string());
        }
        let mut any_grant_matched = false;
        let mut any_fields_matched = false;
        for (i, chunk) in self.manifest.chunks.iter().enumerate() {
            let Some(og) = &chunk.observe_fields else {
                continue;
            };
            if !chunk.actions.iter().any(|a| a == "observe") {
                continue;
            }
            if !chunk
                .sites
                .iter()
                .any(|s| is_exact_origin_pattern(s) && site_matches_origin(s, scheme, host, port))
            {
                continue;
            }
            any_grant_matched = true;
            if !requested.iter().all(|f| og.fields.contains(f)) {
                continue;
            }
            any_fields_matched = true;
            let c_count = self.chunk_observed_count.get(i).copied().unwrap_or(0);
            let c_bytes = self.chunk_observed_bytes.get(i).copied().unwrap_or(0);
            if c_count < og.max_observes
                && c_bytes < og.max_bytes
                && self.observed_count < self.manifest.total_observe_max_count()
                && self.observed_bytes < self.manifest.total_observe_max_bytes()
            {
                return Ok(i);
            }
        }
        if !any_grant_matched {
            Err("BUNDLE_NOT_ALLOWED".to_string())
        } else if !any_fields_matched {
            Err("OBSERVE_FIELD_NOT_ALLOWED".to_string())
        } else {
            Err("OBSERVE_BUDGET_EXCEEDED".to_string())
        }
    }

    /// Debit one typed observe (count +1, bytes +`add_bytes`) from
    /// chunk `chunk_idx` using checked arithmetic. Fails closed without
    /// mutating state if either cap would be breached. Returns
    /// `(remaining_observes, remaining_bytes)` for that chunk.
    pub fn debit_observe(
        &mut self,
        chunk_idx: usize,
        add_bytes: u64,
        now: u64,
    ) -> Result<(u64, u64), String> {
        self.check_live(now)?;
        let chunk = self
            .manifest
            .chunks
            .get(chunk_idx)
            .ok_or_else(|| "BUNDLE_NOT_ALLOWED".to_string())?;
        let og = chunk
            .observe_fields
            .as_ref()
            .ok_or_else(|| "BUNDLE_NOT_ALLOWED".to_string())?;
        let c_count = self
            .chunk_observed_count
            .get(chunk_idx)
            .copied()
            .unwrap_or(0);
        let c_bytes = self
            .chunk_observed_bytes
            .get(chunk_idx)
            .copied()
            .unwrap_or(0);
        let (next_cc, next_tc, next_cb, next_tb) = observe_debit(
            c_count,
            og.max_observes,
            self.observed_count,
            self.manifest.total_observe_max_count(),
            c_bytes,
            og.max_bytes,
            self.observed_bytes,
            self.manifest.total_observe_max_bytes(),
            add_bytes,
        )
        .map_err(str::to_string)?;
        if self.chunk_observed_count.len() != self.manifest.chunks.len() {
            self.chunk_observed_count
                .resize(self.manifest.chunks.len(), 0);
        }
        if self.chunk_observed_bytes.len() != self.manifest.chunks.len() {
            self.chunk_observed_bytes
                .resize(self.manifest.chunks.len(), 0);
        }
        self.chunk_observed_count[chunk_idx] = next_cc;
        self.observed_count = next_tc;
        self.chunk_observed_bytes[chunk_idx] = next_cb;
        self.observed_bytes = next_tb;
        Ok((
            og.max_observes.saturating_sub(next_cc),
            og.max_bytes.saturating_sub(next_cb),
        ))
    }

    pub fn remaining_minor(&self) -> u64 {
        self.manifest
            .total_budget_minor()
            .saturating_sub(self.spent_minor)
    }

    /// Spend from the envelope. Every check runs before any state change,
    /// arithmetic is checked, spend ids are idempotent-rejected, and both
    /// the per-chunk cap and the total cap bind. Returns remaining.
    #[allow(dead_code)] // host-only convenience; spend_as is the origin-aware path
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
            scheme: None,
            port: None,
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
            scheme,
            port,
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
        let idx = match (scheme, port) {
            (Some(scheme), Some(port)) => self.authorize_origin(action, scheme, host, port, now)?,
            _ => self.authorize(action, host, now)?,
        };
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
        self.releases.push(ReleaseRecord {
            spend_id: record.spend_id.clone(),
            chunk: record.chunk,
            amount_minor: record.amount_minor,
        });
        self.spend_records.remove(pos);
        self.spend_ids.retain(|id| id != spend_id);
        Ok(self.remaining_minor())
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, bytes);
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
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

/// Is `next` a snapshot the real writers could have produced from
/// `prev`? Approval is monotone and its timestamp immutable once
/// set; debits only grow (spend ids/records are never dropped)
/// except for a release, which removes exactly one recorded debit
/// and decrements its chunk and the total by that exact amount.
fn legal_transition(prev: &Bundle, next: &Bundle) -> bool {
    if next.approvals < prev.approvals
        || (prev.approved_unix.is_some()
            && (next.approved_unix != prev.approved_unix || next.human != prev.human))
        || next.declared_unix != prev.declared_unix
    {
        return false;
    }
    // Lane 7 OBSERVE-GRANT: observe counters are strictly monotone
    // non-decreasing across all snapshots; they can never be reset
    // or released.
    if next.observed_count < prev.observed_count || next.observed_bytes < prev.observed_bytes {
        return false;
    }
    for i in 0..prev.manifest.chunks.len() {
        let pc = prev.chunk_observed_count.get(i).copied().unwrap_or(0);
        let nc = next.chunk_observed_count.get(i).copied().unwrap_or(0);
        let pb = prev.chunk_observed_bytes.get(i).copied().unwrap_or(0);
        let nb = next.chunk_observed_bytes.get(i).copied().unwrap_or(0);
        if nc < pc || nb < pb {
            return false;
        }
    }
    if next.spent_minor >= prev.spent_minor {
        // Growth (or approve/no-op): nothing already recorded may
        // vanish, and no chunk debit may shrink.
        return prev
            .spend_ids
            .iter()
            .all(|id| next.spend_ids.iter().any(|n| n == id))
            && prev
                .spend_records
                .iter()
                .all(|r| next.spend_records.iter().any(|n| n == r))
            && prev
                .chunk_spent_minor
                .iter()
                .zip(&next.chunk_spent_minor)
                .all(|(p, n)| n >= p)
            && prev
                .releases
                .iter()
                .all(|r| next.releases.iter().any(|n| n == r));
    }
    // Shrinkage is legal only as a single exact release.
    if prev.spend_records.len() != next.spend_records.len() + 1
        || prev.spend_ids.len() != next.spend_ids.len() + 1
    {
        return false;
    }
    let Some(released) = prev
        .spend_records
        .iter()
        .find(|r| !next.spend_records.iter().any(|n| n == *r))
    else {
        return false;
    };
    prev.spent_minor.checked_sub(released.amount_minor) == Some(next.spent_minor)
        && prev
            .chunk_spent_minor
            .iter()
            .zip(&next.chunk_spent_minor)
            .enumerate()
            .all(|(i, (p, n))| {
                if i == released.chunk {
                    p.checked_sub(released.amount_minor) == Some(*n)
                } else {
                    p == n
                }
            })
        && next
            .spend_records
            .iter()
            .all(|r| prev.spend_records.iter().any(|p| p == r))
        && next
            .spend_ids
            .iter()
            .all(|id| prev.spend_ids.iter().any(|p| p == id))
        && !next.spend_ids.iter().any(|id| id == &released.spend_id)
        && next.releases.len() == prev.releases.len() + 1
        && prev
            .releases
            .iter()
            .all(|r| next.releases.iter().any(|n| n == r))
        && next.releases.iter().any(|r| {
            r.spend_id == released.spend_id
                && r.chunk == released.chunk
                && r.amount_minor == released.amount_minor
        })
}

/// BUNDLE-IO-01 (blind rerun 2026-12-24): a full /tmp made worker
/// bundle provisioning fail as `BUNDLE_CORRUPT`, hiding ENOSPC and
/// sending the operator to repair a healthy bundle. I/O failures
/// on the bundle store now surface their `io::ErrorKind` as a
/// distinct finite code; genuine content corruption (unparseable
/// or non-UTF8 snapshot, tampered history, symlinked store) stays
/// `BUNDLE_CORRUPT`. Codes are static literals only — no path,
/// errno string or value can leak through them. Fail-closed is
/// unchanged: every code here still refuses the operation.
pub const BUNDLE_IO_CODES: &[&str] = &[
    "BUNDLE_IO_STORAGE_FULL",
    "BUNDLE_IO_QUOTA_EXCEEDED",
    "BUNDLE_IO_PERMISSION_DENIED",
    "BUNDLE_IO_READ_ONLY_FILESYSTEM",
    "BUNDLE_IO_NOT_FOUND",
    "BUNDLE_IO_ALREADY_EXISTS",
    "BUNDLE_IO_NOT_A_DIRECTORY",
    "BUNDLE_IO_IS_A_DIRECTORY",
    "BUNDLE_IO_TOO_MANY_OPEN_FILES",
    "BUNDLE_IO_FILE_TOO_LARGE",
    "BUNDLE_IO_INVALID_FILENAME",
    "BUNDLE_IO_FILESYSTEM_LOOP",
    "BUNDLE_IO_INPUT_OUTPUT_ERROR",
    "BUNDLE_IO_INTERRUPTED",
    "BUNDLE_IO_OTHER",
];

pub fn bundle_io_error_code(e: &std::io::Error) -> &'static str {
    use std::io::ErrorKind::*;
    // These kinds exist at runtime but their ErrorKind variants
    // are still unstable to name; match the errno instead.
    match e.raw_os_error() {
        Some(libc::EMFILE) | Some(libc::ENFILE) => return "BUNDLE_IO_TOO_MANY_OPEN_FILES",
        Some(libc::ELOOP) => return "BUNDLE_IO_FILESYSTEM_LOOP",
        Some(libc::EIO) => return "BUNDLE_IO_INPUT_OUTPUT_ERROR",
        _ => {}
    }
    match e.kind() {
        StorageFull => "BUNDLE_IO_STORAGE_FULL",
        QuotaExceeded => "BUNDLE_IO_QUOTA_EXCEEDED",
        PermissionDenied => "BUNDLE_IO_PERMISSION_DENIED",
        ReadOnlyFilesystem => "BUNDLE_IO_READ_ONLY_FILESYSTEM",
        NotFound => "BUNDLE_IO_NOT_FOUND",
        AlreadyExists => "BUNDLE_IO_ALREADY_EXISTS",
        NotADirectory => "BUNDLE_IO_NOT_A_DIRECTORY",
        IsADirectory => "BUNDLE_IO_IS_A_DIRECTORY",
        FileTooLarge => "BUNDLE_IO_FILE_TOO_LARGE",
        InvalidFilename => "BUNDLE_IO_INVALID_FILENAME",
        Interrupted => "BUNDLE_IO_INTERRUPTED",
        // Non-UTF8 store content is corruption, not an I/O kind.
        InvalidData => "BUNDLE_CORRUPT",
        _ => "BUNDLE_IO_OTHER",
    }
}

/// Map a bundle-store error string back to a static code for
/// call sites whose error code must be `&'static str` (parallel
/// `PErr`, bridge validation). Unknown strings fail closed as
/// `BUNDLE_CORRUPT` rather than being echoed.
pub fn static_bundle_error_code(code: &str) -> &'static str {
    if let Some(found) = BUNDLE_IO_CODES.iter().find(|c| **c == code) {
        return found;
    }
    "BUNDLE_CORRUPT"
}

/// Load latest snapshot per bundle id. Corrupt line fails closed.
pub fn load_bundles(path: &Path) -> Result<Vec<Bundle>, String> {
    match std::fs::symlink_metadata(path) {
        Ok(md) => {
            if md.file_type().is_symlink() {
                return Err("BUNDLE_CORRUPT".to_string());
            }
            if md.is_dir() {
                return Err("BUNDLE_IO_IS_A_DIRECTORY".to_string());
            }
            if !md.is_file() {
                return Err("BUNDLE_CORRUPT".to_string());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(bundle_io_error_code(&e).to_string()),
    }
    let raw = std::fs::read_to_string(path).map_err(|e| bundle_io_error_code(&e).to_string())?;
    let mut out: Vec<Bundle> = Vec::new();
    for line in raw.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let mut bundle: Bundle =
            serde_json::from_str(line).map_err(|_| "BUNDLE_CORRUPT".to_string())?;
        // A hand-edited snapshot must not smuggle a bigger cap or a
        // pre-approved state past validation of its own manifest.
        // ADV-20261220 (A07): approvals and approved_unix must agree
        // (a forged approvedUnix with approvals=0 spent real budget),
        // and chunk debits must explain the total exactly.
        let chunk_sum = bundle
            .chunk_spent_minor
            .iter()
            .try_fold(0u64, |acc, v| acc.checked_add(*v));
        if bundle.id != bundle.manifest.id()
            || bundle.chunk_spent_minor.len() != bundle.manifest.chunks.len()
            || bundle.spent_minor > bundle.manifest.total_budget_minor()
            || bundle.approvals > 1
            || (bundle.approvals == 1) != bundle.approved_unix.is_some()
            || chunk_sum != Some(bundle.spent_minor)
        {
            return Err("BUNDLE_CORRUPT".to_string());
        }
        // Lane 7 OBSERVE-GRANT: persisted observe counters must match
        // chunk sums and never exceed declared caps.
        let obs_count_sum = if bundle.chunk_observed_count.is_empty() {
            Some(0u64)
        } else if bundle.chunk_observed_count.len() != bundle.manifest.chunks.len() {
            None
        } else {
            bundle
                .chunk_observed_count
                .iter()
                .try_fold(0u64, |acc, v| acc.checked_add(*v))
        };
        let obs_bytes_sum = if bundle.chunk_observed_bytes.is_empty() {
            Some(0u64)
        } else if bundle.chunk_observed_bytes.len() != bundle.manifest.chunks.len() {
            None
        } else {
            bundle
                .chunk_observed_bytes
                .iter()
                .try_fold(0u64, |acc, v| acc.checked_add(*v))
        };
        if obs_count_sum != Some(bundle.observed_count)
            || obs_bytes_sum != Some(bundle.observed_bytes)
            || bundle.observed_count > bundle.manifest.total_observe_max_count()
            || bundle.observed_bytes > bundle.manifest.total_observe_max_bytes()
        {
            return Err("BUNDLE_CORRUPT".to_string());
        }
        // Spend records (PAY-01) must be consistent with the
        // totals they explain: a hand-edited record must not
        // fabricate a releasable debit. Checked sum: MAX + 10001
        // must not wrap back to the spent total (A07).
        let records_sum = bundle
            .spend_records
            .iter()
            .try_fold(0u64, |acc, r| acc.checked_add(r.amount_minor));
        if records_sum.is_none_or(|sum| sum > bundle.spent_minor)
            || bundle.spend_records.iter().any(|r| {
                r.chunk >= bundle.manifest.chunks.len()
                    || !bundle.spend_ids.iter().any(|id| id == &r.spend_id)
            })
        {
            return Err("BUNDLE_CORRUPT".to_string());
        }
        let existing = out.iter_mut().find(|b| b.id == bundle.id);
        // Only the person's signature approves. Anything else that says
        // "approved" (an old store, a hand-edited line) is read as not
        // approved, so that the other bundles stay usable. Once an approval
        // was checked, later lines must repeat it unchanged.
        let checked = existing.as_ref().is_some_and(|e| {
            e.human.is_some() && e.human == bundle.human && e.approved_unix == bundle.approved_unix
        });
        if bundle.approved_unix.is_none() {
            bundle.human = None;
        } else if !checked {
            if let Err(why) = crate::human_approval::bundle_request::check(&bundle, path) {
                bundle.approvals = 0;
                bundle.approved_unix = None;
                bundle.human = None;
                bundle.approval_refused = Some(why);
            }
        }
        if let Some(existing) = existing {
            // ADV-20261220 (A07): history binds later snapshots. The
            // only legal transitions are declare -> approve -> spend
            // (monotone growth) and release of exactly one recorded
            // debit. A spent-reset snapshot appended after a real
            // debit used to resurrect the full cap.
            if !legal_transition(existing, &bundle) {
                return Err("BUNDLE_CORRUPT".to_string());
            }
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
                Ok(md) if md.file_type().is_symlink() => return Err("BUNDLE_CORRUPT".to_string()),
                Ok(md) if !md.is_dir() => return Err("BUNDLE_IO_NOT_A_DIRECTORY".to_string()),
                Ok(_) => {}
                Err(_) => std::fs::create_dir_all(parent)
                    .map_err(|e| bundle_io_error_code(&e).to_string())?,
            }
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| bundle_io_error_code(&e).to_string())?;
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
        .map_err(|e| bundle_io_error_code(&e).to_string())?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| bundle_io_error_code(&e).to_string())?;
    let line = serde_json::to_string(bundle).map_err(|_| "BUNDLE_CORRUPT".to_string())?;
    // Single write of line+newline: writeln! split them, and a
    // kill between the writes tore the snapshot (same class as
    // the A12 ledger brick).
    file.write_all(format!("{line}\n").as_bytes())
        .map_err(|e| bundle_io_error_code(&e).to_string())?;
    file.sync_all()
        .map_err(|e| bundle_io_error_code(&e).to_string())?;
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
        .map_err(|e| bundle_io_error_code(&e).to_string())?;
    std::fs::set_permissions(&lock_path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| bundle_io_error_code(&e).to_string())?;
    // SAFETY: fd valid for lock_file lifetime; flock releases on close.
    if unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(bundle_io_error_code(&std::io::Error::last_os_error()).to_string());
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
                    observe_fields: None,
                    sends: None,
                    files: None,
                },
                Chunk {
                    title: "Payment".into(),
                    sites: vec!["*.irctc.co.in".into()],
                    actions: vec!["click".into(), "spend".into()],
                    budget_minor: Some(150_000), // INR 1500.00
                    observe_fields: None,
                    sends: None,
                    files: None,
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
    fn bundle_expiry_capped_at_thirty_days() {
        // Ek approval saalon tak zinda na rahe: expiry now+30 din
        // se aage = refuse, chahe baaki manifest sahi ho.
        let now = 1_000_000;
        let mut m = manifest();
        m.expires_unix = now + MAX_BUNDLE_LIFETIME_SECS;
        assert!(Bundle::declare(m, now).is_ok(), "theek 30 din chalega");
        let mut m = manifest();
        m.expires_unix = now + MAX_BUNDLE_LIFETIME_SECS + 1;
        assert_eq!(
            Bundle::declare(m, now).err().as_deref(),
            Some("BUNDLE_EXPIRY_TOO_FAR")
        );
        let mut m = manifest();
        m.expires_unix = u64::MAX;
        assert_eq!(
            Bundle::declare(m, now).err().as_deref(),
            Some("BUNDLE_EXPIRY_TOO_FAR")
        );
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
        b.approve_for(&path, 1_000_001).unwrap();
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

    // ADV-20261220 (A07): history in the same file must bind later
    // snapshots. A spent-reset snapshot appended after a real debit
    // is not a fresh bundle; load must fail closed.
    #[test]
    fn load_rejects_spent_reset_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bundles.jsonl");
        let mut b = Bundle::declare(manifest(), 1_000_000).unwrap();
        b.approve_for(&path, 1_000_001).unwrap();
        append_bundle(&path, &b).unwrap();
        b.spend("s1", "pay.irctc.co.in", 10_000, "INR", 1_000_002)
            .unwrap();
        append_bundle(&path, &b).unwrap();
        let mut reset = b.clone();
        reset.spent_minor = 0;
        reset.chunk_spent_minor = vec![0, 0];
        reset.spend_ids.clear();
        reset.spend_records.clear();
        append_bundle(&path, &reset).unwrap();
        assert_eq!(
            load_bundles(&path).unwrap_err(),
            "BUNDLE_CORRUPT".to_string()
        );
    }

    #[test]
    fn load_rejects_approved_unix_forge() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bundles.jsonl");
        let mut b = Bundle::declare(manifest(), 1_000_000).unwrap();
        // approvedUnix set while approvals stays 0.
        b.approved_unix = Some(1_000_001);
        append_bundle(&path, &b).unwrap();
        assert!(load_bundles(&path).is_err());
        // Mirror image: approvals=1 but no approvedUnix.
        let path2 = dir.path().join("bundles2.jsonl");
        let mut b2 = Bundle::declare(manifest(), 1_000_000).unwrap();
        b2.approvals = 1;
        append_bundle(&path2, &b2).unwrap();
        assert!(load_bundles(&path2).is_err());
    }

    #[test]
    fn load_rejects_records_sum_wrap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bundles.jsonl");
        let mut b = Bundle::declare(manifest(), 1_000_000).unwrap();
        b.approve_for(&path, 1_000_001).unwrap();
        b.spend("s1", "pay.irctc.co.in", 10_000, "INR", 1_000_002)
            .unwrap();
        // Records MAX + 10001 wraps an unchecked u64 sum to 10000.
        b.spend_records = vec![
            SpendRecord {
                spend_id: "s1".into(),
                chunk: 1,
                amount_minor: u64::MAX,
                currency: "INR".into(),
                host: "pay.irctc.co.in".into(),
                action: "spend".into(),
            },
            SpendRecord {
                spend_id: "s1".into(),
                chunk: 1,
                amount_minor: 10_001,
                currency: "INR".into(),
                host: "pay.irctc.co.in".into(),
                action: "spend".into(),
            },
        ];
        append_bundle(&path, &b).unwrap();
        assert!(load_bundles(&path).is_err());
    }

    #[test]
    fn load_allows_legit_release_transition() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bundles.jsonl");
        let mut b = Bundle::declare(pay_manifest(), 1_000_000).unwrap();
        append_bundle(&path, &b).unwrap();
        b.approve_for(&path, 1_000_001).unwrap();
        append_bundle(&path, &b).unwrap();
        b.spend_as(SpendRequest {
            action: "pay",
            spend_id: "pay:m1",
            host: "shop.example",
            scheme: None,
            port: None,
            amount_minor: 49_900,
            currency: "INR",
            now: 1_000_002,
        })
        .unwrap();
        append_bundle(&path, &b).unwrap();
        b.release_spend("pay:m1").unwrap();
        append_bundle(&path, &b).unwrap();
        let loaded = load_bundles(&path).unwrap();
        assert_eq!(loaded[0].spent_minor, 0);
        assert_eq!(loaded[0].approvals, 1);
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
                observe_fields: None,
                sends: None,
                files: None,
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
                scheme: None,
                port: None,
                amount_minor: 49_900,
                currency: "INR",
                now: 1_000_002,
            })
            .unwrap();
        assert_eq!(remaining, 50_100);
        assert_eq!(b.spend_records.len(), 1);
        assert_eq!(b.spend_records[0].action, "pay");
    }

    // Agent47: origin-pinned sites (agent23 downgrade/alt-port).
    #[test]
    fn origin_pattern_grammar_and_matching() {
        for ok in [
            "https://bank.example.com",
            "https://bank.example.com:8443",
            "http://127.0.0.1:19471",
            "https://*.example.com:8443",
            "http://localhost:8080",
            "bank.example.com",
            "*.bank.example.com",
        ] {
            assert!(valid_site_pattern(ok), "ok {ok}");
        }
        for bad in [
            "ftp://bank.example.com",
            "https://user@bank.example.com",
            "https://bank.example.com/path",
            "https://bank.example.com:0",
            "https://bank.example.com:080",
            "https://bank.example.com:65536",
            "bank.example.com:8443",
            "HTTPS://bank.example.com",
            "https://bank.example.com.",
            "https://",
            "http://local host:8080",
        ] {
            assert!(!valid_site_pattern(bad), "bad {bad}");
        }
        // Exact origin only: downgrade + alt-port denied.
        assert!(site_matches_origin(
            "https://bank.example.com",
            "https",
            "bank.example.com",
            443
        ));
        assert!(site_matches_origin(
            "https://bank.example.com",
            "wss",
            "bank.example.com",
            443
        ));
        assert!(!site_matches_origin(
            "https://bank.example.com",
            "http",
            "bank.example.com",
            80
        ));
        assert!(!site_matches_origin(
            "https://bank.example.com",
            "ws",
            "bank.example.com",
            443
        ));
        assert!(!site_matches_origin(
            "https://bank.example.com",
            "https",
            "bank.example.com",
            8443
        ));
        assert!(site_matches_origin(
            "http://127.0.0.1:19471",
            "http",
            "127.0.0.1",
            19471
        ));
        assert!(!site_matches_origin(
            "http://127.0.0.1:19471",
            "http",
            "127.0.0.1",
            19472
        ));
        assert!(!site_matches_origin(
            "http://127.0.0.1:19471",
            "https",
            "127.0.0.1",
            19471
        ));
        // Bare host stays legacy any-scheme/port (documented residual).
        assert!(site_matches_origin(
            "bank.example.com",
            "http",
            "bank.example.com",
            8080
        ));
        // SOCKS layer: port binds, scheme judged above.
        assert!(site_matches_host_port(
            "https://bank.example.com",
            "bank.example.com",
            443
        ));
        assert!(!site_matches_host_port(
            "https://bank.example.com",
            "bank.example.com",
            8443
        ));
        assert!(site_matches_host_port(
            "bank.example.com",
            "bank.example.com",
            8443
        ));
        // Host-only judging never matches an origin-pinned site.
        assert!(!site_matches_host_only(
            "https://bank.example.com",
            "bank.example.com"
        ));
        assert!(site_matches_host_only(
            "bank.example.com",
            "bank.example.com"
        ));
    }

    #[test]
    fn origin_bundle_authorizes_exact_origin_only() {
        let manifest = Manifest {
            task: "Dream fixture".into(),
            currency: None,
            expires_unix: 2_000_000,
            chunks: vec![Chunk {
                title: "Fixture".into(),
                sites: vec!["http://127.0.0.1:19471".into()],
                actions: vec!["navigate".into(), "extract".into()],
                budget_minor: None,
                observe_fields: None,
                sends: None,
                files: None,
            }],
        };
        let mut b = Bundle::declare(manifest, 1_000_000).unwrap();
        b.approve(1_000_001).unwrap();
        assert!(b
            .authorize_origin("navigate", "http", "127.0.0.1", 19471, 1_000_002)
            .is_ok());
        // Foreign probe shape: same host, next port.
        assert!(b
            .authorize_origin("navigate", "http", "127.0.0.1", 19472, 1_000_002)
            .is_err());
        assert!(b
            .origin_declared("http", "127.0.0.1", 19472, 1_000_002)
            .is_err());
        assert!(b.host_port_declared("127.0.0.1", 19472, 1_000_002).is_err());
        // Host-only legacy path fails closed for origin sites.
        assert!(b.authorize("navigate", "127.0.0.1", 1_000_002).is_err());
        assert!(b.host_declared("127.0.0.1", 1_000_002).is_err());
        // Approval text shows the exact origin consented to.
        assert!(b
            .manifest
            .human_readable()
            .contains("http://127.0.0.1:19471"));
    }

    #[test]
    fn upload_files_are_named_exact_and_shown() {
        let sha = "a".repeat(64);
        let make = |sites: &str, actions: &str, files: &str| -> Result<(), String> {
            let raw = format!(
                r#"{{"task":"t","expiresUnix":2000,"chunks":[{{"title":"c","sites":["{sites}"],"actions":[{actions}]{files}}}]}}"#
            );
            serde_json::from_str::<Manifest>(&raw)
                .map_err(|e| e.to_string())?
                .validate(1000)
        };
        let site = "https://a.example.com";
        let up = r#""navigate","upload""#;
        let file = |name: &str, path: &str, sha: &str| {
            format!(r#"{{"name":"{name}","path":"{path}","sha256":"{sha}"}}"#)
        };
        let list = |f: &str| format!(r#","files":[{f}]"#);
        let good = file("cv", "/home/me/मेरा cv.pdf", &sha);
        assert_eq!(make(site, up, &list(&good)), Ok(()));
        let long = file("x", &format!("/{}", "a".repeat(1024)), &sha);
        for (sites, actions, files) in [
            (site, up, String::new()),
            (site, up, list("")),
            (site, r#""navigate""#, list(&good)),
            ("a.example.com", up, list(&good)),
            ("https://*.example.com", up, list(&good)),
            (site, up, list(&format!("{good},{good}"))),
            (site, up, list(&file("CV", "/a", &sha))),
            (site, up, list(&file("", "/a", &sha))),
            (site, up, list(&file("cv", "a.txt", &sha))),
            (site, up, list(&file("cv", "/a/../etc/passwd", &sha))),
            (site, up, list(&file("cv", "/a//b", &sha))),
            (site, up, list(&file("cv", "/a/", &sha))),
            (site, up, list(&file("cv", "/a\\u202etxt.exe", &sha))),
            (site, up, list(&file("cv", "/a\\nAllowed", &sha))),
            (site, up, list(&file("cv", "/a", "ABC"))),
            (site, up, list(&file("cv", "/a", &"A".repeat(64)))),
            (site, up, list(&long)),
            (site, up, list(r#"{"name":"cv","path":"/a"}"#)),
        ] {
            assert!(
                make(sites, actions, &files).is_err(),
                "{sites} {actions} {files}"
            );
        }
        let raw = format!(
            r#"{{"task":"t","expiresUnix":2000,"chunks":[{{"title":"c","sites":["{site}"],"actions":[{up}]{}}}]}}"#,
            list(&good)
        );
        let m: Manifest = serde_json::from_str(&raw).unwrap();
        let text = m.human_readable();
        assert!(
            text.contains("/home/me/मेरा cv.pdf") && text.contains(&sha),
            "{text}"
        );
        // Another content is another permission.
        let other: Manifest = serde_json::from_str(&raw.replace(&sha, &"b".repeat(64))).unwrap();
        assert_ne!(m.digest(), other.digest());
    }

    #[test]
    fn release_spend_restores_envelope_exactly_once() {
        let mut b = Bundle::declare(pay_manifest(), 1_000_000).unwrap();
        b.approve(1_000_001).unwrap();
        b.spend_as(SpendRequest {
            action: "pay",
            spend_id: "pay:m1",
            host: "shop.example",
            scheme: None,
            port: None,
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
            scheme: None,
            port: None,
            amount_minor: 100,
            currency: "INR",
            now: 1_000_003,
        })
        .unwrap();
    }

    fn observe_grant_manifest(sites: Vec<&str>, fields: Vec<ObserveField>) -> Manifest {
        Manifest {
            task: "Blind answer read".into(),
            currency: None,
            expires_unix: 2_000_000,
            chunks: vec![Chunk {
                title: "Read fixture".into(),
                sites: sites.into_iter().map(str::to_string).collect(),
                actions: vec!["navigate".into(), "observe".into()],
                budget_minor: None,
                observe_fields: Some(ObserveGrant {
                    fields,
                    max_observes: 2,
                    max_bytes: 100,
                }),
                sends: None,
                files: None,
            }],
        }
    }

    #[test]
    fn observe_field_enum_closed_and_serde_strict() {
        for (raw, expected) in [
            ("role", ObserveField::Role),
            ("label", ObserveField::Label),
            ("text", ObserveField::Text),
            ("value-of-nonsensitive", ObserveField::ValueOfNonsensitive),
            ("table-rows", ObserveField::TableRows),
        ] {
            assert_eq!(ObserveField::parse(raw), Some(expected));
            assert_eq!(expected.as_str(), raw);
        }
        for bad in ["html", "attributes", "script", "value", "password", ""] {
            assert_eq!(ObserveField::parse(bad), None, "bad {bad}");
        }
        // Unknown field in JSON fails deserialization.
        let bad_field_json = r#"{"fields":["role","html"],"maxObserves":2,"maxBytes":100}"#;
        assert!(serde_json::from_str::<ObserveGrant>(bad_field_json).is_err());
        // Unknown key in ObserveGrant JSON fails deserialization (deny_unknown_fields).
        let bad_key_json = r#"{"fields":["role"],"maxObserves":2,"maxBytes":100,"extra":1}"#;
        assert!(serde_json::from_str::<ObserveGrant>(bad_key_json).is_err());
    }

    #[test]
    fn observe_grant_validation_requires_exact_origin_action_and_caps() {
        let now = 1_000_000;
        // Valid exact origin.
        assert!(Bundle::declare(
            observe_grant_manifest(
                vec!["http://127.0.0.1:19471"],
                vec![ObserveField::Role, ObserveField::Label]
            ),
            now
        )
        .is_ok());
        // Bare host refused.
        assert!(Bundle::declare(
            observe_grant_manifest(vec!["example.com"], vec![ObserveField::Role]),
            now
        )
        .is_err());
        // Wildcard origin refused.
        assert!(Bundle::declare(
            observe_grant_manifest(vec!["https://*.example.com"], vec![ObserveField::Role]),
            now
        )
        .is_err());
        // Missing "observe" action refused.
        let mut m =
            observe_grant_manifest(vec!["http://127.0.0.1:19471"], vec![ObserveField::Role]);
        m.chunks[0].actions = vec!["navigate".into()];
        assert!(Bundle::declare(m, now).is_err());
        // Empty fields refused.
        assert!(Bundle::declare(
            observe_grant_manifest(vec!["http://127.0.0.1:19471"], vec![]),
            now
        )
        .is_err());
        // Duplicate fields refused.
        assert!(Bundle::declare(
            observe_grant_manifest(
                vec!["http://127.0.0.1:19471"],
                vec![ObserveField::Role, ObserveField::Role]
            ),
            now
        )
        .is_err());
        // Zero caps refused.
        let mut m =
            observe_grant_manifest(vec!["http://127.0.0.1:19471"], vec![ObserveField::Role]);
        m.chunks[0].observe_fields.as_mut().unwrap().max_observes = 0;
        assert!(Bundle::declare(m, now).is_err());
        let mut m =
            observe_grant_manifest(vec!["http://127.0.0.1:19471"], vec![ObserveField::Role]);
        m.chunks[0].observe_fields.as_mut().unwrap().max_bytes = 0;
        assert!(Bundle::declare(m, now).is_err());
    }

    #[test]
    fn observe_grant_auth_refusals_and_legacy_bundle_unchanged() {
        let now = 1_000_000;
        // Legacy bundle with plain "observe" (no observeFields): numeric ok, fields refused.
        let legacy_m = Manifest {
            task: "Legacy observe".into(),
            currency: None,
            expires_unix: 2_000_000,
            chunks: vec![Chunk {
                title: "Observe".into(),
                sites: vec!["http://127.0.0.1:19471".into()],
                actions: vec!["navigate".into(), "observe".into()],
                budget_minor: None,
                observe_fields: None,
                sends: None,
                files: None,
            }],
        };
        let legacy_json = serde_json::to_string(&legacy_m).unwrap();
        assert!(!legacy_json.contains("observeFields"));
        let mut legacy = Bundle::declare(legacy_m, now).unwrap();
        legacy.approve(now + 1).unwrap();
        assert!(legacy
            .authorize_origin("observe", "http", "127.0.0.1", 19471, now + 2)
            .is_ok());
        assert_eq!(
            legacy.authorize_observe_fields(
                "http",
                "127.0.0.1",
                19471,
                &[ObserveField::Role],
                now + 2
            ),
            Err("BUNDLE_NOT_ALLOWED".to_string())
        );

        // Typed grant bundle: undeclared field refused, foreign origin refused, unapproved refused.
        let m = observe_grant_manifest(
            vec!["http://127.0.0.1:19471"],
            vec![ObserveField::Role, ObserveField::Label],
        );
        let mut b = Bundle::declare(m, now).unwrap();
        assert_eq!(
            b.authorize_observe_fields("http", "127.0.0.1", 19471, &[ObserveField::Role], now + 1),
            Err("BUNDLE_NOT_APPROVED".to_string())
        );
        b.approve(now + 1).unwrap();
        assert_eq!(
            b.authorize_observe_fields(
                "http",
                "127.0.0.1",
                19471,
                &[ObserveField::Role, ObserveField::Text],
                now + 2
            ),
            Err("OBSERVE_FIELD_NOT_ALLOWED".to_string())
        );
        assert_eq!(
            b.authorize_observe_fields("http", "127.0.0.1", 19472, &[ObserveField::Role], now + 2),
            Err("BUNDLE_NOT_ALLOWED".to_string())
        );
        assert_eq!(
            b.authorize_observe_fields(
                "http",
                "127.0.0.1",
                19471,
                &[ObserveField::Role, ObserveField::Label],
                now + 2
            ),
            Ok(0)
        );
    }

    #[test]
    fn observe_grant_budget_exhaustion_and_persistence_monotone() {
        let now = 1_000_000;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bundles.jsonl");
        let m = observe_grant_manifest(vec!["http://127.0.0.1:19471"], vec![ObserveField::Text]);
        let mut b = Bundle::declare(m, now).unwrap();
        b.approve_for(&path, now + 1).unwrap();
        append_bundle(&path, &b).unwrap();

        // First observe: 60 bytes -> 1 observe left, 40 bytes left.
        let (rem_obs, rem_bytes) = b.debit_observe(0, 60, now + 2).unwrap();
        assert_eq!((rem_obs, rem_bytes), (1, 40));
        append_bundle(&path, &b).unwrap();

        // Reload preserves spent totals.
        let loaded = load_bundles(&path).unwrap();
        assert_eq!(loaded[0].observed_count, 1);
        assert_eq!(loaded[0].observed_bytes, 60);

        // Over byte cap fails closed without mutating state.
        let mut reloaded = loaded[0].clone();
        assert_eq!(
            reloaded.debit_observe(0, 41, now + 3),
            Err("OBSERVE_BUDGET_EXCEEDED".to_string())
        );
        assert_eq!(reloaded.observed_count, 1);
        assert_eq!(reloaded.observed_bytes, 60);

        // Exact fit succeeds and exhausts count+bytes.
        assert_eq!(reloaded.debit_observe(0, 40, now + 3).unwrap(), (0, 0));
        append_bundle(&path, &reloaded).unwrap();

        // Further observe refused.
        assert_eq!(
            reloaded.authorize_observe_fields(
                "http",
                "127.0.0.1",
                19471,
                &[ObserveField::Text],
                now + 4
            ),
            Err("OBSERVE_BUDGET_EXCEEDED".to_string())
        );
        assert_eq!(
            reloaded.debit_observe(0, 1, now + 4),
            Err("OBSERVE_BUDGET_EXCEEDED".to_string())
        );

        // Reset snapshot rejected as BUNDLE_CORRUPT.
        let mut reset = reloaded.clone();
        reset.observed_count = 0;
        reset.observed_bytes = 0;
        reset.chunk_observed_count = vec![0];
        reset.chunk_observed_bytes = vec![0];
        append_bundle(&path, &reset).unwrap();
        assert_eq!(
            load_bundles(&path).unwrap_err(),
            "BUNDLE_CORRUPT".to_string()
        );
    }

    #[test]
    fn observe_grant_approval_text_shows_grant_verbatim() {
        let m = observe_grant_manifest(
            vec!["http://127.0.0.1:19471"],
            vec![
                ObserveField::Role,
                ObserveField::Label,
                ObserveField::ValueOfNonsensitive,
            ],
        );
        let text = m.human_readable();
        assert!(text.contains("http://127.0.0.1:19471"), "{text}");
        assert!(text.contains("ObserveFields:"), "{text}");
        assert!(
            text.contains("role, label, value-of-nonsensitive"),
            "{text}"
        );
        assert!(text.contains("maxObserves: 2"), "{text}");
        assert!(text.contains("maxBytes: 100"), "{text}");
    }

    // BUNDLE-IO-01 (blind rerun 2026-12-24): a full /tmp made
    // worker bundle provisioning fail as BUNDLE_CORRUPT, hiding
    // ENOSPC. I/O failures must surface their kind distinctly;
    // genuine content corruption stays BUNDLE_CORRUPT.
    #[test]
    fn append_bundle_parent_is_file_surfaces_io_kind_not_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        let path = blocker.join("bundles.jsonl");
        let b = Bundle::declare(manifest(), 1_000_000).unwrap();
        assert_eq!(
            append_bundle(&path, &b).unwrap_err(),
            "BUNDLE_IO_NOT_A_DIRECTORY".to_string()
        );
    }

    #[test]
    fn load_bundles_directory_path_surfaces_io_kind_not_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            load_bundles(dir.path()).unwrap_err(),
            "BUNDLE_IO_IS_A_DIRECTORY".to_string()
        );
    }

    #[test]
    fn genuine_corruption_stays_bundle_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        // Unparseable content.
        let path = dir.path().join("bundles.jsonl");
        std::fs::write(&path, "{not valid json\n").unwrap();
        assert_eq!(
            load_bundles(&path).unwrap_err(),
            "BUNDLE_CORRUPT".to_string()
        );
        // Non-UTF8 content is corruption, not an I/O kind.
        std::fs::write(&path, [0xff, 0xfe, b'\n']).unwrap();
        assert_eq!(
            load_bundles(&path).unwrap_err(),
            "BUNDLE_CORRUPT".to_string()
        );
        // Symlinked store: tamper shape, stays corrupt on append.
        let target = dir.path().join("target.jsonl");
        std::fs::write(&target, b"").unwrap();
        let link = dir.path().join("link.jsonl");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let b = Bundle::declare(manifest(), 1_000_000).unwrap();
        assert_eq!(
            append_bundle(&link, &b).unwrap_err(),
            "BUNDLE_CORRUPT".to_string()
        );
        assert_eq!(
            load_bundles(&link).unwrap_err(),
            "BUNDLE_CORRUPT".to_string()
        );
    }

    #[test]
    fn bundle_io_error_code_surfaces_kind() {
        // Real errnos, incl. the ENOSPC that started this.
        for (errno, code) in [
            (libc::ENOSPC, "BUNDLE_IO_STORAGE_FULL"),
            (libc::EDQUOT, "BUNDLE_IO_QUOTA_EXCEEDED"),
            (libc::EACCES, "BUNDLE_IO_PERMISSION_DENIED"),
            (libc::EPERM, "BUNDLE_IO_PERMISSION_DENIED"),
            (libc::EROFS, "BUNDLE_IO_READ_ONLY_FILESYSTEM"),
            (libc::ENOENT, "BUNDLE_IO_NOT_FOUND"),
            (libc::EEXIST, "BUNDLE_IO_ALREADY_EXISTS"),
            (libc::ENOTDIR, "BUNDLE_IO_NOT_A_DIRECTORY"),
            (libc::EISDIR, "BUNDLE_IO_IS_A_DIRECTORY"),
            (libc::EMFILE, "BUNDLE_IO_TOO_MANY_OPEN_FILES"),
            (libc::ENFILE, "BUNDLE_IO_TOO_MANY_OPEN_FILES"),
            (libc::EFBIG, "BUNDLE_IO_FILE_TOO_LARGE"),
            (libc::ENAMETOOLONG, "BUNDLE_IO_INVALID_FILENAME"),
            (libc::ELOOP, "BUNDLE_IO_FILESYSTEM_LOOP"),
            (libc::EIO, "BUNDLE_IO_INPUT_OUTPUT_ERROR"),
            (libc::EINTR, "BUNDLE_IO_INTERRUPTED"),
        ] {
            let e = std::io::Error::from_raw_os_error(errno);
            assert_eq!(bundle_io_error_code(&e), code, "errno {errno}");
            assert!(BUNDLE_IO_CODES.contains(&code), "{code} unlisted");
        }
        // Synthetic kind-only errors map the same way.
        assert_eq!(
            bundle_io_error_code(&std::io::Error::from(std::io::ErrorKind::StorageFull)),
            "BUNDLE_IO_STORAGE_FULL"
        );
        // InvalidData is corrupt content; unknown kinds stay finite.
        assert_eq!(
            bundle_io_error_code(&std::io::Error::from(std::io::ErrorKind::InvalidData)),
            "BUNDLE_CORRUPT"
        );
        assert_eq!(
            bundle_io_error_code(&std::io::Error::from_raw_os_error(9999)),
            "BUNDLE_IO_OTHER"
        );
        // Static mapping: known codes pass, anything else fails
        // closed as corrupt and is never echoed.
        for code in BUNDLE_IO_CODES {
            assert_eq!(static_bundle_error_code(code), *code);
            assert!(!code.contains('/'), "{code} must be path-free");
            // Every emitted code has an errcontract entry.
            let s = crate::errcontract::error_contract_for(code)
                .unwrap_or_else(|| panic!("{code} unmapped in errcontract"));
            assert!(!s.retryable, "{code} must not be blind-retryable");
        }
        assert_eq!(static_bundle_error_code("BUNDLE_CORRUPT"), "BUNDLE_CORRUPT");
        assert_eq!(
            static_bundle_error_code("/tmp/secret/path"),
            "BUNDLE_CORRUPT"
        );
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
            observe_fields: None,
            sends: None,
            files: None,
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
            human: None,
            approval_refused: None,
            spent_minor: 0,
            chunk_spent_minor: vec![0; n],
            spend_ids: Vec::new(),
            spend_records: Vec::new(),
            releases: Vec::new(),
            observed_count: 0,
            observed_bytes: 0,
            chunk_observed_count: Vec::new(),
            chunk_observed_bytes: Vec::new(),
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
            observe_fields: None,
            sends: None,
            files: None,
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
