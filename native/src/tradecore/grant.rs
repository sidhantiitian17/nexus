//! One human approval for a whole bounded run.
//!
//! A person reads [`RunPlan::human_text`] once and signs it outside this
//! process. Steps inside the plan are then released at once; anything else is
//! held for its own approval. This file can check an approval but has no way
//! to create one: the caller passes a verifier that knows public keys only.
//!
//! What the caller must do:
//! - decode `StepRequest` from the bytes that will really be sent, and send
//!   exactly those bytes; never take the request fields from the agent's word;
//! - write `UsedRuns` to disk before the first step, and each audit line before
//!   performing the step it releases;
//! - keep both files where the agent cannot write. The digests here are not
//!   keyed: they expose damage and edits, not a full rewrite or the return of
//!   an older copy. Keep [`RunGrant::head`] somewhere else to catch those.

use super::types::{Canon, Digest, HashFn, Refusal};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::sync::Mutex;

/// Longest time one approval may cover.
pub const MAX_WINDOW_MS: u64 = 24 * 60 * 60 * 1000;
/// Above this a number is "no limit" in practice, so a plan may not use it.
pub const MAX_VALUE: u64 = 1_000_000_000_000_000;
pub const MAX_RELEASES: u64 = 10_000;
const MAX_TEMPLATES: usize = 64;
const MAX_FIELDS: usize = 32;
const MAX_TEXT: usize = 256;
const MAX_PATH: usize = 512;

const USED_HEADER: &str = "nexus-used-runs v1";
const GRANT_HEADER: &str = "nexus-run-grant v1";

type Code = &'static str;

fn invalid(detail: impl Into<String>) -> Refusal {
    Refusal::new("GRANT_PLAN_INVALID", detail)
}

fn bad_record(detail: impl Into<String>) -> Refusal {
    Refusal::new("GRANT_RECORD", detail)
}

/// Whole number in its only accepted spelling: no sign, leading zero, point,
/// exponent or space, because servers disagree on what those mean.
fn whole(s: &str) -> Option<u64> {
    let ok = !s.is_empty()
        && s.len() <= 20
        && s.bytes().all(|b| b.is_ascii_digit())
        && (s == "0" || !s.starts_with('0'));
    if ok {
        s.parse().ok()
    } else {
        None
    }
}

fn is_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn hex(d: &[u8]) -> String {
    d.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn unhex(s: &str) -> Option<Digest> {
    let nibble = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (slot, pair) in out.iter_mut().zip(s.as_bytes().as_chunks::<2>().0) {
        *slot = nibble(pair[0])? << 4 | nibble(pair[1])?;
    }
    Some(out)
}

/// Quoted text with everything but plain ASCII escaped, so line breaks,
/// right-to-left marks and lookalike letters cannot pass for something else.
fn shown(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            ' '..='~' => out.push(c),
            _ => {
                let _ = write!(out, "\\u{{{:x}}}", c as u32);
            }
        }
    }
    out.push('"');
    out
}

fn rupees(paise: u64) -> String {
    format!("Rs {}.{:02}", paise / 100, paise % 100)
}

/// UTC calendar time plus the exact value that is bound.
pub fn utc(ms: u64) -> String {
    let (days, rest) = (ms / 86_400_000, ms % 86_400_000);
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    let s = rest / 1000;
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC ({ms} ms)",
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

// ---------------------------------------------------------------- the plan

/// Scheme, host and port. Letter case and a written-out default port are the
/// same origin; every other spelling is refused rather than guessed at.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Origin {
    scheme: &'static str,
    host: String,
    port: u16,
}

impl Origin {
    pub fn parse(s: &str) -> Result<Self, Refusal> {
        Self::read(s).ok_or_else(|| Refusal::new("GRANT_ORIGIN", format!("not usable: {s:?}")))
    }

    fn read(s: &str) -> Option<Self> {
        let (scheme, rest) = s.split_once("://")?;
        let (scheme, default_port) = match scheme.to_ascii_lowercase().as_str() {
            "https" => ("https", 443),
            "http" => ("http", 80),
            _ => return None,
        };
        let (host, port) = match rest.split_once(':') {
            Some((h, p)) => (h, u16::try_from(whole(p)?).ok().filter(|p| *p > 0)?),
            None => (rest, default_port),
        };
        let host = host.to_ascii_lowercase();
        let label_ok = |l: &str| {
            (1..=63).contains(&l.len())
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !l.starts_with('-')
                && !l.ends_with('-')
                // An encoded foreign-script name cannot be read by a person.
                && !l.starts_with("xn--")
        };
        if host.len() > 253 || !host.split('.').all(label_ok) {
            return None;
        }
        // "127.1" and "0x7f.1" are other spellings of an IPv4 address.
        let last = host.rsplit('.').next()?;
        if (last.bytes().all(|b| b.is_ascii_digit()) || last.starts_with("0x"))
            && host.parse::<std::net::Ipv4Addr>().is_err()
        {
            return None;
        }
        Some(Self { scheme, host, port })
    }

    /// Always with the port, so nothing is implied.
    pub fn text(&self) -> String {
        format!("{}://{}:{}", self.scheme, self.host, self.port)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathRule {
    Exact(String),
    /// `prefix` ends in '/'. After it come 1 to `max_segments` more parts and
    /// nothing else, not even a trailing '/'.
    Under {
        prefix: String,
        max_segments: u8,
    },
}

/// True for a path every server reads the same way: no query, no percent
/// escapes, no empty or all-dots parts, no ';' or '\'.
fn plain_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix('/') else {
        return false;
    };
    let body = rest.strip_suffix('/').unwrap_or(rest);
    path.len() <= MAX_PATH
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/-._~!$&'()*+,=:@".contains(&b))
        && (rest.is_empty() || body.split('/').all(|part| !part.bytes().all(|b| b == b'.')))
}

impl PathRule {
    fn matches(&self, path: &str) -> bool {
        plain_path(path)
            && match self {
                Self::Exact(p) => p == path,
                Self::Under {
                    prefix,
                    max_segments,
                } => path.strip_prefix(prefix.as_str()).is_some_and(|rest| {
                    !rest.is_empty()
                        && !rest.ends_with('/')
                        && rest.split('/').count() <= usize::from(*max_segments)
                }),
            }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bound {
    Exact(String),
    IntRange { min: u64, max: u64 },
    OneOf(Vec<String>),
}

impl Bound {
    fn allows(&self, value: &str) -> bool {
        match self {
            Self::Exact(v) => v == value,
            Self::IntRange { min, max } => whole(value).is_some_and(|n| (min..=max).contains(&&n)),
            Self::OneOf(vs) => vs.iter().any(|v| v == value),
        }
    }

    /// Largest number this bound lets through; `None` if any choice is not one.
    fn largest(&self) -> Option<u64> {
        match self {
            Self::Exact(v) => whole(v),
            Self::IntRange { max, .. } => Some(*max),
            Self::OneOf(vs) => vs
                .iter()
                .try_fold(0, |top: u64, v| whole(v).map(|n| top.max(n))),
        }
    }

    fn check(&self, name: &str) -> Result<(), Refusal> {
        let ok = match self {
            Self::Exact(v) => v.len() <= MAX_TEXT,
            Self::IntRange { min, max } => min <= max && *max <= MAX_VALUE,
            Self::OneOf(vs) => {
                (1..=MAX_FIELDS).contains(&vs.len())
                    && vs.iter().all(|v| v.len() <= MAX_TEXT)
                    && vs.iter().collect::<BTreeSet<_>>().len() == vs.len()
            }
        };
        ok.then_some(()).ok_or_else(|| {
            invalid(format!(
                "field {name}: bound is empty, reversed or too wide"
            ))
        })
    }
}

/// Totals over the whole run. All three are required.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Caps {
    pub amount_paise: u64,
    pub qty: u64,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepTemplate {
    pub step_id: String,
    pub method: String,
    pub origin: Origin,
    pub path: PathRule,
    pub fields: BTreeMap<String, Bound>,
    /// Set for a step that must be byte for byte the one the person saw.
    pub fixed_digest: Option<Digest>,
    /// Field, in paise, that is added to the amount cap.
    pub amount_field: Option<String>,
    /// The amount field is a price for one unit: price times quantity counts.
    pub amount_per_unit: bool,
    pub qty_field: Option<String>,
    pub max_uses: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunPlan {
    pub run_id: String,
    pub title: String,
    /// Digest of the richer plan behind this one, such as a trade plan with
    /// its certificates and floor policy.
    pub plan_binding: Digest,
    pub not_before_ms: u64,
    pub expires_at_ms: u64,
    /// Limit on released steps; the lower of this and `caps.count` applies.
    pub max_steps: u64,
    pub caps: Caps,
    /// Steps run in the listed order. Going back or skipping is held.
    pub ordered: bool,
    pub steps: Vec<StepTemplate>,
}

impl StepTemplate {
    fn check(&self, caps: &Caps) -> Result<(), Refusal> {
        let id = &self.step_id;
        let fail = |why: &str| Err(invalid(format!("step {id:?}: {why}")));
        if !is_name(id) {
            return fail("bad id");
        }
        if self.method.is_empty()
            || self.method.len() > 16
            || !self.method.bytes().all(|b| b.is_ascii_uppercase())
        {
            return fail("method must be capital letters");
        }
        let path_ok = match &self.path {
            PathRule::Exact(p) => plain_path(p),
            PathRule::Under {
                prefix,
                max_segments,
            } => plain_path(prefix) && prefix.ends_with('/') && (1..=8).contains(max_segments),
        };
        if !path_ok {
            return fail("path is not plain, or its end rule is missing");
        }
        if !(1..=MAX_RELEASES).contains(&self.max_uses) {
            return fail("max_uses is zero or too large");
        }
        if self.fields.len() > MAX_FIELDS {
            return fail("too many fields");
        }
        let mut folded = BTreeSet::new();
        for (name, bound) in &self.fields {
            // Some servers ignore letter case, so two such names are one field.
            if !is_name(name) || !folded.insert(name.to_ascii_lowercase()) {
                return fail("bad or repeated field name");
            }
            bound.check(name)?;
        }
        if self.amount_per_unit && (self.amount_field.is_none() || self.qty_field.is_none()) {
            return fail("a per-unit amount needs an amount field and a quantity field");
        }
        for (field, cap) in [
            (&self.amount_field, caps.amount_paise),
            (&self.qty_field, caps.qty),
        ] {
            let Some(name) = field else { continue };
            match self.fields.get(name).and_then(Bound::largest) {
                None => return fail("a field that feeds a cap has no number bound"),
                Some(top) if top > cap => return fail("a step allows more than the whole cap"),
                Some(_) => {}
            }
        }
        Ok(())
    }

    /// Matches a request against this template; returns what it adds to the
    /// amount and quantity totals.
    fn fits(&self, r: &StepRequest) -> Result<(u64, u64), Code> {
        if r.method != self.method {
            return Err("GRANT_METHOD");
        }
        if Origin::read(&r.origin).as_ref() != Some(&self.origin) {
            return Err("GRANT_ORIGIN");
        }
        if !self.path.matches(&r.path) {
            return Err("GRANT_PATH");
        }
        let mut sent = BTreeMap::new();
        for (name, value) in &r.fields {
            // A second copy counts as extra: servers differ on which one wins.
            if !self.fields.contains_key(name) || sent.insert(name, value).is_some() {
                return Err("GRANT_EXTRA_FIELD");
            }
        }
        for (name, bound) in &self.fields {
            let value = sent.get(name).ok_or("GRANT_MISSING_FIELD")?;
            if !bound.allows(value) {
                return Err("GRANT_FIELD_BOUND");
            }
        }
        if self.fixed_digest.is_some_and(|d| d != r.wire_digest) {
            return Err("GRANT_DIGEST");
        }
        let number = |field: &Option<String>| match field {
            None => Ok(0),
            Some(f) => sent
                .get(f)
                .and_then(|v| whole(v))
                .ok_or("GRANT_FIELD_BOUND"),
        };
        let (mut amount, qty) = (number(&self.amount_field)?, number(&self.qty_field)?);
        if self.amount_per_unit {
            amount = amount.checked_mul(qty).ok_or("GRANT_CAP_AMOUNT")?;
        }
        Ok((amount, qty))
    }

    fn canon(&self, c: &mut Canon) {
        // Taken apart by name: a field added later cannot be left out silently.
        let Self {
            step_id,
            method,
            origin,
            path,
            fields,
            fixed_digest,
            amount_field,
            amount_per_unit,
            qty_field,
            max_uses,
        } = self;
        c.str(step_id).str(method).str(&origin.text());
        match path {
            PathRule::Exact(p) => c.str("exact").str(p),
            PathRule::Under {
                prefix,
                max_segments,
            } => c.str("under").str(prefix).u64(u64::from(*max_segments)),
        };
        c.u64(fields.len() as u64);
        for (name, bound) in fields {
            c.str(name);
            match bound {
                Bound::Exact(v) => {
                    c.str("exact").str(v);
                }
                Bound::IntRange { min, max } => {
                    c.str("range").u64(*min).u64(*max);
                }
                Bound::OneOf(vs) => {
                    c.str("oneof").u64(vs.len() as u64);
                    for v in vs {
                        c.str(v);
                    }
                }
            }
        }
        for o in [
            fixed_digest.as_ref().map(|d| &d[..]),
            amount_field.as_ref().map(String::as_bytes),
            qty_field.as_ref().map(String::as_bytes),
        ] {
            match o {
                Some(b) => c.u64(1).bytes(b),
                None => c.u64(0),
            };
        }
        c.u64(u64::from(*amount_per_unit)).u64(*max_uses);
    }

    fn describe(&self, out: &mut String) {
        let Self {
            step_id,
            method,
            origin,
            path,
            fields,
            fixed_digest,
            amount_field,
            amount_per_unit,
            qty_field,
            max_uses,
        } = self;
        let place = match path {
            PathRule::Exact(p) => format!("exactly {}", shown(p)),
            PathRule::Under {
                prefix,
                max_segments,
            } => format!(
                "anything up to {max_segments} part(s) below {}",
                shown(prefix)
            ),
        };
        let _ = writeln!(
            out,
            "step {}: {method} to {}, path {place}, at most {max_uses} time(s)",
            shown(step_id),
            origin.text()
        );
        for (name, bound) in fields {
            let rule = match bound {
                Bound::Exact(v) => format!("exactly {}", shown(v)),
                Bound::IntRange { min, max } => format!("a whole number from {min} to {max}"),
                Bound::OneOf(vs) => {
                    let all: Vec<String> = vs.iter().map(|v| shown(v)).collect();
                    format!("one of {}", all.join(", "))
                }
            };
            let _ = writeln!(out, "    {}: {rule}", shown(name));
        }
        if fields.is_empty() {
            out.push_str("    sends no fields\n");
        }
        let _ = match (amount_field, qty_field) {
            (Some(a), Some(q)) if *amount_per_unit => writeln!(
                out,
                "    money counted: {} (paise) times {}",
                shown(a),
                shown(q)
            ),
            (Some(a), _) => writeln!(out, "    money counted: {} (paise)", shown(a)),
            (None, _) => writeln!(
                out,
                "    MONEY NOT COUNTED: this step names no amount, so the money limit does not cover it"
            ),
        };
        let _ = match qty_field {
            Some(q) => writeln!(out, "    units counted: {}", shown(q)),
            None => writeln!(out, "    units not counted for this step"),
        };
        if let Some(d) = fixed_digest {
            let _ = writeln!(out, "    only the exact bytes with fingerprint {}", hex(d));
        }
    }
}

impl RunPlan {
    pub fn validate(&self) -> Result<(), Refusal> {
        if !is_name(&self.run_id) {
            return Err(invalid("bad run id"));
        }
        if self.title.trim().is_empty() || self.title.len() > MAX_TEXT {
            return Err(invalid("title is empty or too long"));
        }
        match self.expires_at_ms.checked_sub(self.not_before_ms) {
            None | Some(0) => return Err(invalid("no expiry after the start")),
            Some(w) if w > MAX_WINDOW_MS => return Err(invalid("window is longer than 24 hours")),
            Some(_) => {}
        }
        let Caps {
            amount_paise,
            qty,
            count,
        } = self.caps;
        if !(1..=MAX_VALUE).contains(&amount_paise)
            || !(1..=MAX_VALUE).contains(&qty)
            || !(1..=MAX_RELEASES).contains(&count)
            || !(1..=MAX_RELEASES).contains(&self.max_steps)
        {
            return Err(invalid("a cap is missing, zero or too large"));
        }
        if self.steps.is_empty() || self.steps.len() > MAX_TEMPLATES {
            return Err(invalid("no steps, or too many"));
        }
        let mut ids = BTreeSet::new();
        for step in &self.steps {
            step.check(&self.caps)?;
            // Two ids a person would read as the same count as the same.
            if !ids.insert(step.step_id.to_ascii_lowercase()) {
                return Err(invalid(format!("repeated step id {:?}", step.step_id)));
            }
        }
        Ok(())
    }

    fn canon(&self, domain: &str) -> Canon {
        let Self {
            run_id,
            title,
            plan_binding,
            not_before_ms,
            expires_at_ms,
            max_steps,
            caps:
                Caps {
                    amount_paise,
                    qty,
                    count,
                },
            ordered,
            steps,
        } = self;
        let mut c = Canon::new(domain);
        c.str(run_id).str(title).bytes(plan_binding);
        c.u64(*not_before_ms).u64(*expires_at_ms).u64(*max_steps);
        c.u64(*amount_paise).u64(*qty).u64(*count);
        c.u64(u64::from(*ordered)).u64(steps.len() as u64);
        for s in steps {
            s.canon(&mut c);
        }
        c
    }

    pub fn digest(&self, hash: HashFn) -> Digest {
        hash(self.canon("nexus.run-grant.plan.v1").as_bytes())
    }

    /// What the person reads before signing. Every bound value is in it.
    pub fn human_text(&self) -> Result<String, Refusal> {
        self.validate()?;
        let Self {
            run_id,
            title,
            plan_binding,
            not_before_ms,
            expires_at_ms,
            max_steps,
            caps,
            ordered,
            steps,
        } = self;
        let mut o = format!(
            "At most {} in total.\nAt most {} steps in total (step limit {max_steps}, count cap {}).\nAt most {} units in total.\n",
            rupees(caps.amount_paise),
            (*max_steps).min(caps.count),
            caps.count,
            caps.qty
        );
        let _ = writeln!(o, "Starts {}.", utc(*not_before_ms));
        let _ = writeln!(o, "Ends   {}.", utc(*expires_at_ms));
        o.push_str("Contacts only:\n");
        for origin in steps.iter().map(|s| &s.origin).collect::<BTreeSet<_>>() {
            let _ = writeln!(o, "    {}", origin.text());
        }
        o.push_str(if *ordered {
            "Steps, only in this order:\n"
        } else {
            "Steps, in any order:\n"
        });
        for s in steps {
            s.describe(&mut o);
        }
        o.push_str("Steps inside these limits run without asking again. Anything else is held.\n");
        let _ = writeln!(o, "Name given to this run: {}", shown(title));
        let _ = writeln!(o, "Run id: {}", shown(run_id));
        let _ = writeln!(o, "Linked plan fingerprint: {}", hex(plan_binding));
        Ok(o)
    }
}

/// Bytes the approver signs: the whole plan under its own domain, so the
/// signature fits no other plan and no other kind of message.
pub fn signing_message(plan: &RunPlan) -> Result<Vec<u8>, Refusal> {
    plan.validate()?;
    Ok(plan
        .canon("nexus.run-grant.approval.v1")
        .as_bytes()
        .to_vec())
}

// ------------------------------------------------------------ the approval

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approval {
    pub plan_digest: Digest,
    pub run_id: String,
    pub approver_key_id: String,
    pub signature: Vec<u8>,
}

/// Implemented by the caller with Ed25519 and public keys only. It must
/// return false for a key id that it does not know as a human approver.
pub trait ApprovalVerifier {
    fn verify(&self, key_id: &str, message: &[u8], sig: &[u8]) -> bool;
}

fn authorize(
    plan: &RunPlan,
    approval: &Approval,
    verifier: &dyn ApprovalVerifier,
    hash: HashFn,
) -> Result<Digest, Refusal> {
    let message = signing_message(plan)?;
    if approval.signature.is_empty() || !is_name(&approval.approver_key_id) {
        return Err(Refusal::new("GRANT_UNSIGNED", "no usable signature"));
    }
    let digest = plan.digest(hash);
    if approval.plan_digest != digest || approval.run_id != plan.run_id {
        return Err(Refusal::new(
            "GRANT_PLAN_MISMATCH",
            "the approval is for another plan",
        ));
    }
    if !verifier.verify(&approval.approver_key_id, &message, &approval.signature) {
        return Err(Refusal::new("GRANT_BAD_SIGNATURE", "signature refused"));
    }
    Ok(digest)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Used {
    plan: Digest,
    resumes: u64,
}

/// Every run id ever opened. Keep one per process and never start an empty
/// one because the file is missing: that would let old approvals open again.
#[derive(Debug)]
pub struct UsedRuns {
    hash: HashFn,
    runs: BTreeMap<String, Used>,
    /// Runs with a grant in this process, dropped or not. Not saved, so a run
    /// can be resumed only after a restart.
    live: BTreeSet<String>,
}

impl UsedRuns {
    pub fn new(hash: HashFn) -> Self {
        Self {
            hash,
            runs: BTreeMap::new(),
            live: BTreeSet::new(),
        }
    }

    pub fn contains(&self, run_id: &str) -> bool {
        self.runs.contains_key(run_id)
    }

    pub fn to_record(&self) -> String {
        let mut o = format!("{USED_HEADER}\n");
        for (id, u) in &self.runs {
            let _ = writeln!(o, "{id} {} {}", hex(&u.plan), u.resumes);
        }
        let sum = (self.hash)(Canon::new("nexus.used-runs.v1").str(&o).as_bytes());
        let _ = writeln!(o, "end {} {}", self.runs.len(), hex(&sum));
        o
    }

    pub fn from_record(text: &str, hash: HashFn) -> Result<Self, Refusal> {
        let mut used = Self::new(hash);
        for line in text.lines() {
            let parts: Vec<&str> = line.split(' ').collect();
            if let [id, plan, resumes] = parts[..] {
                if let (true, Some(plan), Some(resumes)) =
                    (is_name(id), unhex(plan), whole(resumes))
                {
                    used.runs.insert(id.to_string(), Used { plan, resumes });
                }
            }
        }
        // Only the exact text this state would write is accepted, which rules
        // out missing, repeated, unsorted, damaged or extra lines at once.
        if used.to_record() == text {
            Ok(used)
        } else {
            Err(bad_record("used-runs record is damaged"))
        }
    }
}

// ----------------------------------------------------------- the audit log

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Opened {
        key_id: String,
    },
    Released {
        step_id: String,
        amount_paise: u64,
        qty: u64,
        wire: Digest,
    },
    Settled {
        release_seq: u64,
        done: bool,
    },
    Expired,
    Revoked,
    Resumed,
}

impl Event {
    fn text(&self) -> String {
        match self {
            Self::Opened { key_id } => format!("opened {key_id}"),
            Self::Released {
                step_id,
                amount_paise,
                qty,
                wire,
            } => format!("released {step_id} {amount_paise} {qty} {}", hex(wire)),
            Self::Settled { release_seq, done } => {
                format!(
                    "settled {release_seq} {}",
                    if *done { "done" } else { "failed" }
                )
            }
            Self::Expired => "expired".into(),
            Self::Revoked => "revoked".into(),
            Self::Resumed => "resumed".into(),
        }
    }

    fn parse(parts: &[&str]) -> Option<Self> {
        Some(match parts {
            ["opened", key] if is_name(key) => Self::Opened {
                key_id: key.to_string(),
            },
            ["released", step, amount, qty, wire] if is_name(step) => Self::Released {
                step_id: step.to_string(),
                amount_paise: whole(amount)?,
                qty: whole(qty)?,
                wire: unhex(wire)?,
            },
            ["settled", seq, how @ ("done" | "failed")] => Self::Settled {
                release_seq: whole(seq)?,
                done: *how == "done",
            },
            ["expired"] => Self::Expired,
            ["revoked"] => Self::Revoked,
            ["resumed"] => Self::Resumed,
            _ => return None,
        })
    }
}

/// One line of the log. `prev` of the first line is the plan digest, so lines
/// cannot be moved between runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditLine {
    pub seq: u64,
    pub at_ms: u64,
    pub prev: Digest,
    pub event: Event,
    pub own: Digest,
}

impl AuditLine {
    fn digest(&self, hash: HashFn) -> Digest {
        let mut c = Canon::new("nexus.run-grant.audit.v1");
        c.bytes(&self.prev).u64(self.seq).u64(self.at_ms);
        hash(c.str(&self.event.text()).as_bytes())
    }

    /// Without the line break.
    pub fn text(&self) -> String {
        format!(
            "{} {} {} {} {}",
            self.seq,
            self.at_ms,
            hex(&self.prev),
            self.event.text(),
            hex(&self.own)
        )
    }

    pub fn parse(line: &str) -> Option<Self> {
        let parts: Vec<&str> = line.split(' ').collect();
        let [seq, at, prev, event @ .., own] = &parts[..] else {
            return None;
        };
        Some(Self {
            seq: whole(seq)?,
            at_ms: whole(at)?,
            prev: unhex(prev)?,
            event: Event::parse(event)?,
            own: unhex(own)?,
        })
    }
}

/// Finds an edited, removed, added or moved line. Lines cut from the end show
/// only against a `head` that was kept elsewhere.
pub fn verify_audit(
    plan_digest: &Digest,
    lines: &[AuditLine],
    head: Option<&Digest>,
    hash: HashFn,
) -> Result<(), Refusal> {
    let mut prev = *plan_digest;
    let mut at = 0;
    for (want, line) in (1u64..).zip(lines) {
        if line.seq != want || line.prev != prev || line.at_ms < at || line.own != line.digest(hash)
        {
            return Err(Refusal::new(
                "GRANT_AUDIT",
                format!("the log breaks at line {want}"),
            ));
        }
        prev = line.own;
        at = line.at_ms;
    }
    match head {
        Some(h) if *h != prev => Err(Refusal::new("GRANT_AUDIT", "the log ends too early")),
        _ => Ok(()),
    }
}

// --------------------------------------------------------------- the grant

/// The real outgoing step, as decoded by the caller from the held bytes.
/// Query parameters belong in `fields`, never in `path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepRequest {
    pub step_id: String,
    pub method: String,
    pub origin: String,
    pub path: String,
    pub fields: Vec<(String, String)>,
    /// Digest of the exact bytes to be sent, computed by the caller.
    pub wire_digest: Digest,
}

#[must_use]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Permission for these exact bytes, once. Save `line` before acting.
    Released {
        seq: u64,
        step_id: String,
        line: AuditLine,
    },
    Held {
        code: &'static str,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    InFlight,
    /// In flight when the process died: it may or may not have happened.
    Unknown,
    Done,
    Failed,
}

/// Everything that the log implies. Live use and resume share this code, so
/// a resumed grant cannot disagree with the one that crashed.
#[derive(Debug, Default)]
struct Progress {
    spent: Caps,
    uses: BTreeMap<usize, u64>,
    last_step: Option<usize>,
    releases: BTreeMap<u64, StepState>,
    clock_ms: u64,
    expired: bool,
    revoked: bool,
    resumes: u64,
}

impl Progress {
    /// Totals after one more release, or why it does not fit.
    fn admit(&self, plan: &RunPlan, step: usize, amount: u64, qty: u64) -> Result<Caps, Code> {
        if plan.ordered {
            let next = self.last_step.map_or(0, |l| l + 1);
            if step != next && Some(step) != self.last_step {
                return Err("GRANT_STEP_ORDER");
            }
        }
        let max_uses = plan.steps.get(step).map_or(0, |s| s.max_uses);
        if self.uses.get(&step).copied().unwrap_or(0) >= max_uses {
            return Err("GRANT_STEP_USED");
        }
        let add = |have: u64, more: u64, cap: u64, code: Code| {
            have.checked_add(more).filter(|t| *t <= cap).ok_or(code)
        };
        let (s, c) = (&self.spent, &plan.caps);
        Ok(Caps {
            count: add(s.count, 1, c.count.min(plan.max_steps), "GRANT_CAP_COUNT")?,
            qty: add(s.qty, qty, c.qty, "GRANT_CAP_QTY")?,
            amount_paise: add(s.amount_paise, amount, c.amount_paise, "GRANT_CAP_AMOUNT")?,
        })
    }

    /// Applies one log line, or refuses and changes nothing.
    fn apply(&mut self, plan: &RunPlan, line: &AuditLine) -> Result<(), Code> {
        if matches!(line.event, Event::Opened { .. }) != (line.seq == 1) {
            return Err("GRANT_RECORD");
        }
        match &line.event {
            Event::Opened { .. } => {}
            Event::Released {
                step_id,
                amount_paise,
                qty,
                ..
            } => {
                if self.revoked || self.expired {
                    return Err("GRANT_RECORD");
                }
                let step = plan.steps.iter().position(|s| s.step_id == *step_id);
                let step = step.ok_or("GRANT_RECORD")?;
                self.spent = self.admit(plan, step, *amount_paise, *qty)?;
                *self.uses.entry(step).or_insert(0) += 1;
                self.last_step = Some(step);
                self.releases.insert(line.seq, StepState::InFlight);
            }
            Event::Settled { release_seq, done } => match self.releases.get_mut(release_seq) {
                Some(s @ (StepState::InFlight | StepState::Unknown)) => {
                    *s = if *done {
                        StepState::Done
                    } else {
                        StepState::Failed
                    };
                }
                _ => return Err("GRANT_SEQ"),
            },
            Event::Expired => self.expired = true,
            Event::Revoked => self.revoked = true,
            Event::Resumed => {
                self.resumes += 1;
                for s in self.releases.values_mut() {
                    if *s == StepState::InFlight {
                        *s = StepState::Unknown;
                    }
                }
            }
        }
        self.clock_ms = self.clock_ms.max(line.at_ms);
        Ok(())
    }
}

/// An open run. Deliberately not `Clone`: a copy would have its own caps.
#[derive(Debug)]
pub struct RunGrant {
    plan: RunPlan,
    plan_digest: Digest,
    hash: HashFn,
    progress: Progress,
    log: Vec<AuditLine>,
}

impl RunGrant {
    pub fn open(
        plan: RunPlan,
        approval: &Approval,
        verifier: &dyn ApprovalVerifier,
        now_ms: u64,
        used: &mut UsedRuns,
    ) -> Result<Self, Refusal> {
        let plan_digest = authorize(&plan, approval, verifier, used.hash)?;
        if now_ms < plan.not_before_ms {
            return Err(Refusal::new("GRANT_NOT_YET", "the run has not started"));
        }
        if now_ms >= plan.expires_at_ms {
            return Err(Refusal::new("GRANT_EXPIRED", "the run is over"));
        }
        if used.contains(&plan.run_id) {
            return Err(Refusal::new("GRANT_REPLAYED", "this run was opened before"));
        }
        let mut grant = Self {
            plan,
            plan_digest,
            hash: used.hash,
            progress: Progress::default(),
            log: Vec::new(),
        };
        let key_id = approval.approver_key_id.clone();
        grant
            .push(Event::Opened { key_id }, now_ms)
            .map_err(bad_record)?;
        let run_id = grant.plan.run_id.clone();
        used.live.insert(run_id.clone());
        let entry = Used {
            plan: plan_digest,
            resumes: 0,
        };
        used.runs.insert(run_id, entry);
        Ok(grant)
    }

    /// Continues after a crash from [`RunGrant::to_record`], or from its first
    /// lines plus each appended audit line. Spent caps stay spent, and steps
    /// that were in flight become `Unknown`. The approval is checked again, so
    /// a record alone opens nothing. An expired or revoked run may be resumed
    /// to settle its steps, but releases nothing. Save both records again
    /// before the next step.
    pub fn resume(
        plan: RunPlan,
        approval: &Approval,
        verifier: &dyn ApprovalVerifier,
        record: &str,
        now_ms: u64,
        used: &mut UsedRuns,
    ) -> Result<Self, Refusal> {
        let plan_digest = authorize(&plan, approval, verifier, used.hash)?;
        let entry = match used.runs.get(&plan.run_id) {
            Some(u) if u.plan == plan_digest => *u,
            _ => return Err(bad_record("this plan was never opened")),
        };
        if used.live.contains(&plan.run_id) {
            return Err(Refusal::new("GRANT_REPLAYED", "this run is already open"));
        }
        let mut grant = Self {
            plan,
            plan_digest,
            hash: used.hash,
            progress: Progress::default(),
            log: Vec::new(),
        };
        let body = record
            .strip_prefix(grant.header().as_str())
            .and_then(|b| b.strip_suffix('\n'))
            .ok_or_else(|| bad_record("wrong header, or the last line is cut"))?;
        for line in body.split('\n') {
            let line = AuditLine::parse(line).ok_or_else(|| bad_record("unreadable line"))?;
            grant.log.push(line);
        }
        verify_audit(&plan_digest, &grant.log, None, grant.hash)?;
        for line in &grant.log {
            grant
                .progress
                .apply(&grant.plan, line)
                .map_err(|code| bad_record(format!("line {} breaks {code}", line.seq)))?;
        }
        // An older copy from before the last resume would give caps back.
        if grant.progress.resumes != entry.resumes {
            return Err(Refusal::new("GRANT_REPLAYED", "this record is out of date"));
        }
        grant.push(Event::Resumed, now_ms).map_err(bad_record)?;
        let run_id = grant.plan.run_id.clone();
        used.live.insert(run_id.clone());
        let entry = Used {
            resumes: grant.progress.resumes,
            ..entry
        };
        used.runs.insert(run_id, entry);
        Ok(grant)
    }

    /// Decides one step. Everything is checked before anything is counted, so
    /// a held step leaves the caps as they were.
    pub fn release(&mut self, request: &StepRequest, now_ms: u64) -> Decision {
        match self.decide(request, now_ms) {
            Ok(line) => Decision::Released {
                seq: line.seq,
                step_id: request.step_id.clone(),
                line,
            },
            Err(code) => Decision::Held { code },
        }
    }

    fn decide(&mut self, request: &StepRequest, now_ms: u64) -> Result<AuditLine, Code> {
        if self.progress.revoked {
            return Err("GRANT_REVOKED");
        }
        self.progress.clock_ms = self.progress.clock_ms.max(now_ms);
        if self.progress.expired {
            return Err("GRANT_EXPIRED");
        }
        if self.progress.clock_ms >= self.plan.expires_at_ms {
            // Logged, so that a restart with a wrong clock stays expired.
            self.push(Event::Expired, now_ms)?;
            return Err("GRANT_EXPIRED");
        }
        let mut steps = self.plan.steps.iter();
        let step = steps
            .find(|s| s.step_id == request.step_id)
            .ok_or("GRANT_STEP_UNKNOWN")?;
        let (amount_paise, qty) = step.fits(request)?;
        let event = Event::Released {
            step_id: step.step_id.clone(),
            amount_paise,
            qty,
            wire: request.wire_digest,
        };
        // Order, uses and caps are checked as the line is applied.
        self.push(event, now_ms)
    }

    /// Records how a released step ended, also after revocation or expiry.
    /// It never gives caps back, not even for a failed step.
    pub fn settle(&mut self, seq: u64, done: bool, now_ms: u64) -> Result<AuditLine, Refusal> {
        let release_seq = seq;
        self.push(Event::Settled { release_seq, done }, now_ms)
            .map_err(|code| Refusal::new(code, format!("{seq} is not an open release")))
    }

    /// Stops the run for good. Always works; the line is `None` if it was
    /// already revoked.
    pub fn revoke(&mut self, now_ms: u64) -> Option<AuditLine> {
        if self.progress.revoked {
            return None;
        }
        self.progress.revoked = true;
        self.push(Event::Revoked, now_ms).ok()
    }

    /// Header and every audit line. Appending each new line to the saved text
    /// gives the same result.
    pub fn to_record(&self) -> String {
        self.log.iter().fold(self.header(), |mut o, l| {
            let _ = writeln!(o, "{}", l.text());
            o
        })
    }

    fn header(&self) -> String {
        format!(
            "{GRANT_HEADER} {} {}\n",
            self.plan.run_id,
            hex(&self.plan_digest)
        )
    }

    fn push(&mut self, event: Event, now_ms: u64) -> Result<AuditLine, Code> {
        let mut line = AuditLine {
            seq: self.log.len() as u64 + 1,
            // The newest time seen so far: a clock set back does not count.
            at_ms: self.progress.clock_ms.max(now_ms),
            prev: self.head(),
            event,
            own: [0; 32],
        };
        line.own = line.digest(self.hash);
        self.progress.apply(&self.plan, &line)?;
        self.log.push(line.clone());
        Ok(line)
    }

    /// Digest of the newest log line.
    pub fn head(&self) -> Digest {
        self.log.last().map_or(self.plan_digest, |l| l.own)
    }

    pub fn spent(&self) -> Caps {
        self.progress.spent
    }

    pub fn plan(&self) -> &RunPlan {
        &self.plan
    }

    pub fn audit(&self) -> &[AuditLine] {
        &self.log
    }

    /// State of every released step by its `seq`.
    pub fn steps(&self) -> &BTreeMap<u64, StepState> {
        &self.progress.releases
    }
}

/// One grant used by many threads.
#[derive(Debug)]
pub struct SharedGrant(Mutex<RunGrant>);

impl SharedGrant {
    pub fn new(grant: RunGrant) -> Self {
        Self(Mutex::new(grant))
    }

    pub fn release(&self, request: &StepRequest, now_ms: u64) -> Decision {
        self.with(|g| g.release(request, now_ms))
            .unwrap_or(Decision::Held { code: "GRANT_LOCK" })
    }

    /// Runs `f` under the lock. Save audit lines in here, so that they reach
    /// the file in order. After a panic inside, everything is refused.
    pub fn with<T>(&self, f: impl FnOnce(&mut RunGrant) -> T) -> Result<T, Refusal> {
        match self.0.lock() {
            Ok(mut g) => Ok(f(&mut g)),
            Err(_) => Err(Refusal::new("GRANT_LOCK", "a thread failed mid-step")),
        }
    }

    /// Works even on a poisoned lock, because it only ever stops things.
    pub fn revoke(&self, now_ms: u64) -> Option<AuditLine> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .revoke(now_ms)
    }
}

#[cfg(test)]
mod tests;
