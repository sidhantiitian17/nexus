//! Payment bridge (PAY-01): consent-bound, exactly-once browser
//! payments inside the permission-bundle budget envelope.
//!
//! End-goal #5: the payment step is shown to the user (preview),
//! explicit consent turns it into an instant purchase, and the
//! infrastructure — not prompt discipline — guarantees the money
//! moves at most once and never outside the approved envelope.
//!
//! The gap this closes: `spend` debits the envelope but is
//! disconnected from the actual payment click. Debit-then-crash
//! accounts money that never moved; click-then-crash moves money
//! that was never accounted; a double click double-pays while
//! spend-id dedup only protects the accounting. Nothing bound
//! approval to the exact offer, so a price change between
//! preview and click was invisible.
//!
//! Design (browser path has no server to commit atomically, so
//! this is the honest analogue mandate.rs named: dispatch
//! recording with an explicit UNKNOWN outcome):
//! 1. `pay_preview` reads the live page: amount element text
//!    (parsed strictly, raw text kept), pay-target label, host,
//!    document generation. It returns the canonical action body,
//!    its SHA-256 hash and a human-readable approval text. The
//!    preview moves no money and approves nothing.
//! 2. A human approves out-of-band (`nexus pay approve`): the
//!    approver must present the exact action hash they saw; the
//!    signed mandate binds hash + document revision + audience
//!    (bundle id) + expiry (mandate.rs signing).
//! 3. `pay` re-reads the live page and rebuilds the action body
//!    from live values: any drift (price, label, host, document)
//!    fails hash/revision verification before any side effect.
//! 4. The journal (SQLite, WAL FULL) records RESERVED, then the
//!    bundle envelope is debited (spend id `pay:<mandateId>`),
//!    then DISPATCHED is journaled immediately before the mouse
//!    press, then the click is dispatched, then the confirmation
//!    marker is polled: CONFIRMED (receipt) or UNKNOWN.
//! 5. Retry semantics: CONFIRMED replays the receipt without
//!    re-clicking; UNKNOWN never re-clicks — automation does not
//!    guess whether money moved. UNKNOWN resolves only by
//!    `pay_reconcile` (engine verifies the confirmation marker on
//!    the live page) or by operator release with recorded
//!    evidence of non-charge (`nexus pay release`), which is the
//!    only path that returns the debit to the envelope.
//!
//! Debit-first ordering is deliberate: the envelope cap is a
//! hard constraint, so money is reserved before the effect.
//! Failures provably before dispatch (target gone, epoch moved,
//! reauthorization refused) release the debit automatically
//! because the DISPATCHED marker proves the click never
//! happened. Anything at or after DISPATCHED holds the debit
//! until reconciled.
//!
//! Limits, stated plainly:
//! - Confirmation is page-marker based. A merchant that charges
//!   without showing the declared marker yields UNKNOWN, not a
//!   false CONFIRMED; a marker shown without a charge (broken
//!   merchant page) would yield CONFIRMED — the marker is part
//!   of the human-approved action body for exactly this reason.
//! - Same-label element repurposing inside one document is
//!   invisible to label re-reads (same boundary as DIFF-03).
//! - The signing key is a local file (0600). Whoever holds it
//!   can approve; the bridge does not add proof-of-possession
//!   beyond the mandate audience check.
//! - Pay ops are local-terminal only: they are not on the bridge
//!   allowlist. Cross-machine payment approval needs its own
//!   design.

use crate::mandate::{ActionMandate, MandateError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Canonical payment action: everything the human approves.
/// Built from live page reads at preview time and rebuilt from
/// live page reads at pay time; the mandate hash must match the
/// rebuilt body exactly or nothing dispatches.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PayAction {
    pub host: String,
    pub amount_minor: u64,
    /// Normalized amount element text exactly as shown on the
    /// page (whitespace collapsed). Part of the hash: the human
    /// approves what the page displayed.
    pub amount_text: String,
    pub currency: String,
    pub amount_selector: String,
    pub target_selector: String,
    pub target_label: String,
    pub confirm_selector: String,
    pub confirm_text: String,
}

impl PayAction {
    pub fn to_value(&self) -> Value {
        json!({
            "v": 1,
            "op": "pay",
            "host": self.host,
            "amountMinor": self.amount_minor,
            "amountText": self.amount_text,
            "currency": self.currency,
            "amountSelector": self.amount_selector,
            "targetSelector": self.target_selector,
            "targetLabel": self.target_label,
            "confirmSelector": self.confirm_selector,
            "confirmText": self.confirm_text,
        })
    }

    pub fn hash(&self) -> String {
        crate::mandate::action_hash(&self.to_value())
    }

    /// Human-readable approval text (the payment "shown to the
    /// user" step). Amount is formatted from minor units with
    /// the page's raw text alongside so formatting cannot hide
    /// a discrepancy.
    pub fn approval_text(&self, revision: u64, action_hash: &str) -> String {
        format!(
            "PAYMENT APPROVAL — padh ke approve karo, seedha button mat dabao\n\
             Merchant host: {}\n\
             Amount: {} {} (page par dikha: \"{}\")\n\
             Pay button: \"{}\" ({})\n\
             Confirmation marker: \"{}\" ({})\n\
             Document revision: {}\n\
             Action hash: {}\n\
             Approve sirf insaan karta hai, apne terminal mein: humanCommand dekho",
            self.host,
            format_minor(self.amount_minor),
            self.currency,
            self.amount_text,
            self.target_label,
            self.target_selector,
            self.confirm_text,
            self.confirm_selector,
            revision,
            action_hash,
        )
    }
}

/// Format minor units as major.minor with two fraction digits.
/// Assumes 100 minor per major (same assumption as bundle.rs).
pub fn format_minor(minor: u64) -> String {
    format!("{}.{:02}", minor / 100, minor % 100)
}

/// Collapse all whitespace runs to single spaces and trim.
pub fn normalize_text(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

const CURRENCY_SYMBOLS: &[(&str, &str)] = &[
    ("\u{20B9}", "INR"), // ₹
    ("$", "USD"),
    ("\u{20AC}", "EUR"), // €
    ("\u{00A3}", "GBP"), // £
];
const CURRENCY_CODES: &[&str] = &["INR", "USD", "EUR", "GBP", "JPY", "AUD", "CAD"];

/// Strictly parse a page amount text into minor units.
///
/// Accepted: optional currency symbol/code matching `currency`,
/// thousands separators (`,` or spaces), digits, optional `.`
/// with 1-2 fraction digits. Rejected (fail-closed): a symbol
/// or code for a different currency, letters, signs, multiple
/// dots, >2 fraction digits, zero, overflow, empty.
pub fn parse_amount_minor(text: &str, currency: &str) -> Result<u64, &'static str> {
    let unreadable = "PAY_AMOUNT_UNREADABLE";
    let mut rest = text.trim().to_string();
    if rest.is_empty() {
        return Err(unreadable);
    }
    // Currency symbol: at most one, must match the declared
    // currency when present.
    for (symbol, code) in CURRENCY_SYMBOLS {
        if rest.contains(symbol) {
            if *code != currency {
                return Err("PAY_CURRENCY_MISMATCH");
            }
            rest = rest.replace(symbol, " ");
        }
    }
    // Currency code token: must match when present.
    for code in CURRENCY_CODES {
        if rest
            .split_whitespace()
            .any(|t| t.eq_ignore_ascii_case(code))
        {
            if *code != currency {
                return Err("PAY_CURRENCY_MISMATCH");
            }
            rest = rest
                .split_whitespace()
                .filter(|t| !t.eq_ignore_ascii_case(code))
                .collect::<Vec<_>>()
                .join(" ");
        }
    }
    // Thousands separators: commas and internal spaces.
    let compact: String = rest.chars().filter(|c| *c != ',' && *c != ' ').collect();
    if compact.is_empty()
        || !compact.chars().all(|c| c.is_ascii_digit() || c == '.')
        || compact.matches('.').count() > 1
    {
        return Err(unreadable);
    }
    let (major, frac_minor) = match compact.split_once('.') {
        Some((maj, frac)) => {
            if maj.is_empty() || frac.is_empty() || frac.len() > 2 {
                return Err(unreadable);
            }
            let frac_val: u64 = frac.parse().map_err(|_| unreadable)?;
            (
                maj,
                if frac.len() == 1 {
                    frac_val * 10
                } else {
                    frac_val
                },
            )
        }
        None => (compact.as_str(), 0),
    };
    let major_val: u64 = major.parse().map_err(|_| unreadable)?;
    let minor = major_val
        .checked_mul(100)
        .and_then(|m| m.checked_add(frac_minor))
        .ok_or(unreadable)?;
    if minor == 0 {
        return Err("PAY_AMOUNT_INVALID");
    }
    Ok(minor)
}

/// A payment that a person signed. Nothing in this process can make one.
#[derive(Debug, Clone, PartialEq)]
pub struct SignedPayment {
    pub mandate: ActionMandate,
    pub key_id: String,
    pub signature: String,
}

impl SignedPayment {
    pub fn to_value(&self) -> Value {
        json!({
            "id": self.mandate.id,
            "actionHash": self.mandate.action_hash,
            "revision": self.mandate.revision,
            "expiresUnix": self.mandate.expires_unix,
            "audience": self.mandate.audience,
            "keyId": self.key_id,
            "signature": self.signature,
        })
    }
}

/// May this payment go out? Fixed rules over what was signed, the live page
/// and the clock, all given as arguments: the same input always gives the same
/// answer. The signature is checked before this. Check order: caller (audience
/// must equal the presenting bundle id), hash, revision, expiry.
pub fn decide_payment(
    signed: &ActionMandate,
    caller_audience: &str,
    action: &PayAction,
    revision: u64,
    now_unix: u64,
) -> Result<(), MandateError> {
    // Caller binding before hash/revision: a wrong caller gets
    // no validity oracle about the offer.
    if caller_audience != signed.audience {
        return Err(MandateError::CallerMismatch);
    }
    if action.hash() != signed.action_hash {
        return Err(MandateError::HashMismatch);
    }
    if revision != signed.revision {
        return Err(MandateError::RevisionMismatch);
    }
    if now_unix > signed.expires_unix {
        return Err(MandateError::Expired);
    }
    Ok(())
}

pub fn nexus_home() -> PathBuf {
    if let Ok(home) = std::env::var("NEXUS_HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home);
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join(".nexus")
}

pub fn journal_path() -> PathBuf {
    nexus_home().join("pay-journal.db")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JournalState {
    Reserved,
    Debited,
    Dispatched,
    Confirmed,
    Unknown,
    Rejected,
    Released,
}

impl JournalState {
    pub fn as_str(&self) -> &'static str {
        match self {
            JournalState::Reserved => "RESERVED",
            JournalState::Debited => "DEBITED",
            JournalState::Dispatched => "DISPATCHED",
            JournalState::Confirmed => "CONFIRMED",
            JournalState::Unknown => "UNKNOWN",
            JournalState::Rejected => "REJECTED",
            JournalState::Released => "RELEASED",
        }
    }

    fn from_str(s: &str) -> Option<Self> {
        match s {
            "RESERVED" => Some(JournalState::Reserved),
            "DEBITED" => Some(JournalState::Debited),
            "DISPATCHED" => Some(JournalState::Dispatched),
            "CONFIRMED" => Some(JournalState::Confirmed),
            "UNKNOWN" => Some(JournalState::Unknown),
            "REJECTED" => Some(JournalState::Rejected),
            "RELEASED" => Some(JournalState::Released),
            _ => None,
        }
    }

    /// The state callers must act on. DISPATCHED means the click
    /// may or may not have landed (crash window): it is UNKNOWN
    /// for every decision except the in-flight dispatch itself.
    pub fn effective(&self) -> JournalState {
        match self {
            JournalState::Dispatched => JournalState::Unknown,
            other => *other,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct JournalEntry {
    pub mandate_id: String,
    pub state: JournalState,
    pub audience: String,
    pub action_hash: String,
    pub revision: u64,
    pub amount_minor: u64,
    pub currency: String,
    pub host: String,
    pub spend_id: String,
    pub confirm_selector: String,
    pub confirm_text: String,
    pub receipt_effect_id: Option<String>,
    pub detail: String,
    pub updated_unix: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ReserveOutcome {
    /// Fresh reservation; caller may proceed to debit.
    Reserved,
    /// Mandate already confirmed; replay this receipt, never
    /// re-dispatch.
    AlreadyConfirmed { effect_id: String },
    /// Mandate dispatched or unknown: money may have moved.
    /// Never re-dispatch; reconcile first.
    AlreadyUnknown,
    /// Mandate consumed without dispatch (rejected/released) or
    /// reserved by a crashed attempt before debit. A new
    /// preview + approval is required.
    AlreadyConsumed { state: JournalState },
}

pub struct PayJournal {
    conn: Mutex<rusqlite::Connection>,
}

impl PayJournal {
    pub fn open(path: &Path) -> Result<Self, &'static str> {
        use std::os::unix::fs::PermissionsExt;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|_| "PAY_JOURNAL_UNAVAILABLE")?;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        if let Ok(md) = std::fs::symlink_metadata(path) {
            if md.file_type().is_symlink() {
                return Err("PAY_JOURNAL_UNAVAILABLE");
            }
        }
        let conn = rusqlite::Connection::open(path).map_err(|_| "PAY_JOURNAL_UNAVAILABLE")?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA busy_timeout=5000;
             CREATE TABLE IF NOT EXISTS pay_journal (
                 mandate_id TEXT PRIMARY KEY,
                 state TEXT NOT NULL,
                 audience TEXT NOT NULL,
                 action_hash TEXT NOT NULL,
                 revision INTEGER NOT NULL,
                 amount_minor INTEGER NOT NULL,
                 currency TEXT NOT NULL,
                 host TEXT NOT NULL,
                 spend_id TEXT NOT NULL,
                 confirm_selector TEXT NOT NULL,
                 confirm_text TEXT NOT NULL,
                 receipt_effect_id TEXT,
                 detail TEXT NOT NULL DEFAULT '',
                 created_unix INTEGER NOT NULL,
                 updated_unix INTEGER NOT NULL
             );",
        )
        .map_err(|_| "PAY_JOURNAL_UNAVAILABLE")?;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        Ok(PayJournal {
            conn: Mutex::new(conn),
        })
    }

    fn fetch(
        conn: &rusqlite::Connection,
        mandate_id: &str,
    ) -> Result<Option<JournalEntry>, &'static str> {
        conn.query_row(
            "SELECT mandate_id, state, audience, action_hash, revision, amount_minor,
                    currency, host, spend_id, confirm_selector, confirm_text,
                    receipt_effect_id, detail, updated_unix
             FROM pay_journal WHERE mandate_id = ?1",
            rusqlite::params![mandate_id],
            |r| {
                Ok(JournalEntry {
                    mandate_id: r.get(0)?,
                    state: JournalState::from_str(&r.get::<_, String>(1)?)
                        .unwrap_or(JournalState::Unknown),
                    audience: r.get(2)?,
                    action_hash: r.get(3)?,
                    revision: r.get::<_, i64>(4)? as u64,
                    amount_minor: r.get::<_, i64>(5)? as u64,
                    currency: r.get(6)?,
                    host: r.get(7)?,
                    spend_id: r.get(8)?,
                    confirm_selector: r.get(9)?,
                    confirm_text: r.get(10)?,
                    receipt_effect_id: r.get(11)?,
                    detail: r.get(12)?,
                    updated_unix: r.get::<_, i64>(13)? as u64,
                })
            },
        )
        .map(Some)
        .or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            _ => Err("PAY_JOURNAL_UNAVAILABLE"),
        })
    }

    /// Insert a RESERVED entry for a fresh mandate, or report
    /// the existing entry's outcome. Audience is checked before
    /// any state is revealed: a wrong caller gets
    /// CALLER_MISMATCH, never a receipt or state oracle.
    pub fn reserve(
        &self,
        mandate: &ActionMandate,
        action: &PayAction,
        caller_audience: &str,
        now_unix: u64,
    ) -> Result<ReserveOutcome, &'static str> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| "PAY_JOURNAL_UNAVAILABLE")?;
        if let Some(entry) = Self::fetch(&tx, &mandate.id)? {
            if entry.audience != caller_audience {
                return Err("CALLER_MISMATCH");
            }
            return Ok(match entry.state.effective() {
                JournalState::Confirmed => ReserveOutcome::AlreadyConfirmed {
                    effect_id: entry
                        .receipt_effect_id
                        .clone()
                        .unwrap_or_else(|| format!("pay-{}", entry.mandate_id)),
                },
                JournalState::Unknown => ReserveOutcome::AlreadyUnknown,
                JournalState::Reserved => ReserveOutcome::AlreadyConsumed {
                    state: JournalState::Reserved,
                },
                state => ReserveOutcome::AlreadyConsumed { state },
            });
        }
        if Self::unclear(&tx, action)? {
            return Ok(ReserveOutcome::AlreadyUnknown);
        }
        tx.execute(
            "INSERT INTO pay_journal (mandate_id, state, audience, action_hash, revision,
                    amount_minor, currency, host, spend_id, confirm_selector, confirm_text,
                    detail, created_unix, updated_unix)
             VALUES (?1, 'RESERVED', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, '', ?11, ?11)",
            rusqlite::params![
                mandate.id,
                mandate.audience,
                mandate.action_hash,
                mandate.revision as i64,
                action.amount_minor as i64,
                action.currency,
                action.host,
                format!("pay:{}", mandate.id),
                action.confirm_selector,
                action.confirm_text,
                now_unix as i64,
            ],
        )
        .map_err(|_| "PAY_JOURNAL_UNAVAILABLE")?;
        tx.commit().map_err(|_| "PAY_JOURNAL_UNAVAILABLE")?;
        Ok(ReserveOutcome::Reserved)
    }

    /// A payment of this amount to this site went out and its end is not
    /// known. Another one would be a blind retry, under any new approval.
    fn unclear(conn: &rusqlite::Connection, a: &PayAction) -> Result<bool, &'static str> {
        conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM pay_journal WHERE host = ?1 AND amount_minor = ?2
                AND currency = ?3 AND state IN ('DISPATCHED', 'UNKNOWN'))",
            rusqlite::params![a.host, a.amount_minor as i64, a.currency],
            |r| r.get(0),
        )
        .map_err(|_| "PAY_JOURNAL_UNAVAILABLE")
    }

    /// Before a person is asked: is such a payment still unclear?
    pub fn is_unclear(&self, action: &PayAction) -> Result<bool, &'static str> {
        Self::unclear(&self.conn.lock().unwrap(), action)
    }

    fn transition(
        &self,
        mandate_id: &str,
        from: &[JournalState],
        to: JournalState,
        detail: Option<&str>,
    ) -> Result<JournalEntry, &'static str> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| "PAY_JOURNAL_UNAVAILABLE")?;
        let entry = Self::fetch(&tx, mandate_id)?.ok_or("PAY_NOT_FOUND")?;
        if !from.contains(&entry.state) {
            return Err("PAY_INVALID_TRANSITION");
        }
        let now = crate::bundle::now_unix() as i64;
        match detail {
            Some(d) => tx.execute(
                "UPDATE pay_journal SET state = ?1, detail = ?2, updated_unix = ?3
                 WHERE mandate_id = ?4",
                rusqlite::params![to.as_str(), d, now, mandate_id],
            ),
            None => tx.execute(
                "UPDATE pay_journal SET state = ?1, updated_unix = ?2 WHERE mandate_id = ?3",
                rusqlite::params![to.as_str(), now, mandate_id],
            ),
        }
        .map_err(|_| "PAY_JOURNAL_UNAVAILABLE")?;
        let updated = Self::fetch(&tx, mandate_id)?.ok_or("PAY_NOT_FOUND")?;
        tx.commit().map_err(|_| "PAY_JOURNAL_UNAVAILABLE")?;
        Ok(updated)
    }

    pub fn mark_debited(&self, mandate_id: &str) -> Result<(), &'static str> {
        self.transition(
            mandate_id,
            &[JournalState::Reserved],
            JournalState::Debited,
            None,
        )?;
        Ok(())
    }

    pub fn mark_dispatched(&self, mandate_id: &str) -> Result<(), &'static str> {
        self.transition(
            mandate_id,
            &[JournalState::Debited],
            JournalState::Dispatched,
            None,
        )?;
        Ok(())
    }

    pub fn mark_confirmed(&self, mandate_id: &str) -> Result<String, &'static str> {
        let effect_id = format!("pay-{mandate_id}");
        let mut conn = self.conn.lock().unwrap();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| "PAY_JOURNAL_UNAVAILABLE")?;
        let entry = Self::fetch(&tx, mandate_id)?.ok_or("PAY_NOT_FOUND")?;
        if entry.state == JournalState::Confirmed {
            return Ok(entry.receipt_effect_id.unwrap_or(effect_id));
        }
        if !matches!(
            entry.state,
            JournalState::Dispatched | JournalState::Unknown
        ) {
            return Err("PAY_INVALID_TRANSITION");
        }
        let now = crate::bundle::now_unix() as i64;
        tx.execute(
            "UPDATE pay_journal SET state = 'CONFIRMED', receipt_effect_id = ?1,
                    updated_unix = ?2 WHERE mandate_id = ?3",
            rusqlite::params![effect_id, now, mandate_id],
        )
        .map_err(|_| "PAY_JOURNAL_UNAVAILABLE")?;
        tx.commit().map_err(|_| "PAY_JOURNAL_UNAVAILABLE")?;
        Ok(effect_id)
    }

    pub fn mark_unknown(&self, mandate_id: &str, detail: &str) -> Result<(), &'static str> {
        self.transition(
            mandate_id,
            &[JournalState::Dispatched, JournalState::Unknown],
            JournalState::Unknown,
            Some(detail),
        )?;
        Ok(())
    }

    pub fn mark_rejected(&self, mandate_id: &str, detail: &str) -> Result<(), &'static str> {
        self.transition(
            mandate_id,
            &[JournalState::Reserved],
            JournalState::Rejected,
            Some(detail),
        )?;
        Ok(())
    }

    /// Release is the only transition that returns the debit to
    /// the envelope. Allowed from DEBITED (dispatch provably
    /// never happened: no DISPATCHED marker) and from UNKNOWN
    /// with operator evidence of non-charge. Never from
    /// CONFIRMED.
    pub fn mark_released(
        &self,
        mandate_id: &str,
        evidence: &str,
    ) -> Result<JournalEntry, &'static str> {
        if evidence.trim().is_empty() {
            return Err("PAY_EVIDENCE_REQUIRED");
        }
        self.transition(
            mandate_id,
            &[
                JournalState::Debited,
                JournalState::Dispatched,
                JournalState::Unknown,
            ],
            JournalState::Released,
            Some(evidence),
        )
    }

    pub fn get(&self, mandate_id: &str) -> Result<Option<JournalEntry>, &'static str> {
        let conn = self.conn.lock().unwrap();
        Self::fetch(&conn, mandate_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;
    const BUNDLE: &str = "bundle-abc";

    fn action() -> PayAction {
        PayAction {
            host: "shop.example".into(),
            amount_minor: 49900,
            amount_text: "\u{20B9}499.00".into(),
            currency: "INR".into(),
            amount_selector: "#price".into(),
            target_selector: "#pay".into(),
            target_label: "Pay now".into(),
            confirm_selector: "#status".into(),
            confirm_text: "ORDER CONFIRMED".into(),
        }
    }

    fn signed_for(action: &PayAction, revision: u64) -> ActionMandate {
        ActionMandate {
            id: "pay-m-1".into(),
            action_hash: action.hash(),
            revision,
            expires_unix: NOW + 300,
            audience: BUNDLE.into(),
        }
    }

    #[test]
    fn amount_parser_accepts_page_formats() {
        assert_eq!(parse_amount_minor("\u{20B9}499.00", "INR").unwrap(), 49900);
        assert_eq!(
            parse_amount_minor("\u{20B9}1,499.00", "INR").unwrap(),
            149900
        );
        assert_eq!(parse_amount_minor("$0.99", "USD").unwrap(), 99);
        assert_eq!(parse_amount_minor("499", "INR").unwrap(), 49900);
        assert_eq!(parse_amount_minor("499.5", "INR").unwrap(), 49950);
        assert_eq!(parse_amount_minor("INR 250.00", "INR").unwrap(), 25000);
        assert_eq!(parse_amount_minor("  \u{20AC}12.30 ", "EUR").unwrap(), 1230);
    }

    #[test]
    fn amount_parser_rejects_garbage_and_mismatch() {
        assert_eq!(
            parse_amount_minor("$499.00", "INR").unwrap_err(),
            "PAY_CURRENCY_MISMATCH"
        );
        assert_eq!(
            parse_amount_minor("USD 499.00", "INR").unwrap_err(),
            "PAY_CURRENCY_MISMATCH"
        );
        assert!(parse_amount_minor("12.345", "INR").is_err());
        assert!(parse_amount_minor("abc", "INR").is_err());
        assert!(parse_amount_minor("", "INR").is_err());
        assert!(parse_amount_minor("-5.00", "INR").is_err());
        assert!(parse_amount_minor("0.00", "INR").is_err());
        assert!(parse_amount_minor("1.2.3", "INR").is_err());
        assert!(parse_amount_minor("499.00 only", "INR").is_err());
    }

    #[test]
    fn verify_accepts_exact_live_action() {
        let a = action();
        let signed = signed_for(&a, 7);
        decide_payment(&signed, BUNDLE, &a, 7, NOW).unwrap();
    }

    #[test]
    fn verify_rejects_price_change_after_approval() {
        let a = action();
        let signed = signed_for(&a, 7);
        let mut changed = a.clone();
        changed.amount_minor = 59900;
        changed.amount_text = "\u{20B9}599.00".into();
        let err = decide_payment(&signed, BUNDLE, &changed, 7, NOW).unwrap_err();
        assert_eq!(err.code(), "HASH_MISMATCH");
    }

    #[test]
    fn verify_rejects_wrong_caller_before_hash_oracle() {
        let a = action();
        let signed = signed_for(&a, 7);
        let mut changed = a.clone();
        changed.amount_minor = 1;
        let err = decide_payment(&signed, "other-bundle", &changed, 7, NOW).unwrap_err();
        assert_eq!(err.code(), "CALLER_MISMATCH");
    }

    #[test]
    fn verify_rejects_document_revision_change_and_expiry() {
        let a = action();
        let signed = signed_for(&a, 7);
        let err = decide_payment(&signed, BUNDLE, &a, 8, NOW).unwrap_err();
        assert_eq!(err.code(), "REVISION_MISMATCH");
        let err = decide_payment(&signed, BUNDLE, &a, 7, NOW + 301).unwrap_err();
        assert_eq!(err.code(), "EXPIRED");
    }

    #[test]
    fn approval_text_shows_offer_and_hash() {
        let a = action();
        let text = a.approval_text(7, &a.hash());
        assert!(text.contains("shop.example"));
        assert!(text.contains("499.00 INR"));
        assert!(text.contains(&a.hash()));
        assert!(text.contains("Padh ke approve karo") || text.contains("padh ke approve karo"));
    }

    fn journal() -> (tempfile::TempDir, PayJournal) {
        let dir = tempfile::tempdir().unwrap();
        let j = PayJournal::open(&dir.path().join("pay.db")).unwrap();
        (dir, j)
    }

    #[test]
    fn journal_happy_path_and_receipt_replay() {
        let (_dir, j) = journal();
        let a = action();
        let signed = signed_for(&a, 7);
        assert_eq!(
            j.reserve(&signed, &a, BUNDLE, NOW).unwrap(),
            ReserveOutcome::Reserved
        );
        j.mark_debited("pay-m-1").unwrap();
        j.mark_dispatched("pay-m-1").unwrap();
        let effect = j.mark_confirmed("pay-m-1").unwrap();
        assert_eq!(effect, "pay-pay-m-1");
        // Retry: same receipt, no new reservation.
        assert_eq!(
            j.reserve(&signed, &a, BUNDLE, NOW).unwrap(),
            ReserveOutcome::AlreadyConfirmed {
                effect_id: "pay-pay-m-1".into()
            }
        );
        // Wrong caller learns nothing.
        assert_eq!(
            j.reserve(&signed, &a, "other-bundle", NOW).unwrap_err(),
            "CALLER_MISMATCH"
        );
    }

    #[test]
    fn journal_unknown_blocks_redispatch_and_release_needs_evidence() {
        let (_dir, j) = journal();
        let a = action();
        let signed = signed_for(&a, 7);
        j.reserve(&signed, &a, BUNDLE, NOW).unwrap();
        j.mark_debited("pay-m-1").unwrap();
        j.mark_dispatched("pay-m-1").unwrap();
        j.mark_unknown("pay-m-1", "confirm timeout").unwrap();
        assert_eq!(
            j.reserve(&signed, &a, BUNDLE, NOW).unwrap(),
            ReserveOutcome::AlreadyUnknown
        );
        // Release without evidence is refused.
        assert!(j.mark_released("pay-m-1", "").is_err());
        let entry = j
            .mark_released("pay-m-1", "operator checked merchant: no charge")
            .unwrap();
        assert_eq!(entry.state, JournalState::Released);
        assert_eq!(
            j.reserve(&signed, &a, BUNDLE, NOW).unwrap(),
            ReserveOutcome::AlreadyConsumed {
                state: JournalState::Released
            }
        );
    }

    #[test]
    fn journal_crash_states_are_conservative() {
        // DISPATCHED without CONFIRMED (crash in the dispatch
        // window) must read as UNKNOWN: the click may have landed.
        let (dir, j) = journal();
        let a = action();
        let signed = signed_for(&a, 7);
        j.reserve(&signed, &a, BUNDLE, NOW).unwrap();
        j.mark_debited("pay-m-1").unwrap();
        j.mark_dispatched("pay-m-1").unwrap();
        drop(j);
        let j = PayJournal::open(&dir.path().join("pay.db")).unwrap();
        let entry = j.get("pay-m-1").unwrap().unwrap();
        assert_eq!(entry.state.effective(), JournalState::Unknown);
        assert_eq!(
            j.reserve(&signed, &a, BUNDLE, NOW).unwrap(),
            ReserveOutcome::AlreadyUnknown
        );
        // Reconcile can still confirm it.
        j.mark_confirmed("pay-m-1").unwrap();
        assert_eq!(
            j.get("pay-m-1").unwrap().unwrap().state,
            JournalState::Confirmed
        );
    }

    #[test]
    fn journal_rejected_mandate_is_consumed() {
        let (_dir, j) = journal();
        let a = action();
        let signed = signed_for(&a, 7);
        j.reserve(&signed, &a, BUNDLE, NOW).unwrap();
        j.mark_rejected("pay-m-1", "BUNDLE_BUDGET_EXCEEDED")
            .unwrap();
        assert_eq!(
            j.reserve(&signed, &a, BUNDLE, NOW).unwrap(),
            ReserveOutcome::AlreadyConsumed {
                state: JournalState::Rejected
            }
        );
        // Confirmed entries can never be released.
        let signed2 = ActionMandate {
            id: "pay-m-2".into(),
            action_hash: a.hash(),
            revision: 7,
            expires_unix: NOW + 300,
            audience: BUNDLE.into(),
        };
        j.reserve(&signed2, &a, BUNDLE, NOW).unwrap();
        j.mark_debited("pay-m-2").unwrap();
        j.mark_dispatched("pay-m-2").unwrap();
        j.mark_confirmed("pay-m-2").unwrap();
        assert!(j.mark_released("pay-m-2", "evidence").is_err());
    }

    #[test]
    fn journal_debited_not_dispatched_can_release() {
        // Pre-dispatch failure path: debit happened, DISPATCHED
        // marker absent, so the click provably never happened.
        let (_dir, j) = journal();
        let a = action();
        let signed = signed_for(&a, 7);
        j.reserve(&signed, &a, BUNDLE, NOW).unwrap();
        j.mark_debited("pay-m-1").unwrap();
        let entry = j.mark_released("pay-m-1", "pre-dispatch failure").unwrap();
        assert_eq!(entry.state, JournalState::Released);
        assert_eq!(entry.spend_id, "pay:pay-m-1");
    }

    #[test]
    fn an_unclear_payment_blocks_another_of_the_same_under_any_approval() {
        let (_dir, j) = journal();
        let a = action();
        let go = |id: &str, a: &PayAction, bundle: &str| {
            let mut m = signed_for(a, 7);
            m.id = id.into();
            m.audience = bundle.into();
            j.reserve(&m, a, bundle, NOW).unwrap()
        };
        assert_eq!(go("one", &a, BUNDLE), ReserveOutcome::Reserved);
        j.mark_debited("one").unwrap();
        assert!(!j.is_unclear(&a).unwrap());
        j.mark_dispatched("one").unwrap();
        assert!(j.is_unclear(&a).unwrap());
        assert_eq!(go("two", &a, BUNDLE), ReserveOutcome::AlreadyUnknown);
        assert_eq!(
            go("two", &a, "other-bundle"),
            ReserveOutcome::AlreadyUnknown
        );
        assert!(j.get("two").unwrap().is_none());
        let mut dearer = a.clone();
        dearer.amount_minor += 1;
        assert_eq!(go("three", &dearer, BUNDLE), ReserveOutcome::Reserved);
        j.mark_confirmed("one").unwrap();
        assert_eq!(go("two", &a, BUNDLE), ReserveOutcome::Reserved);
    }

    #[test]
    fn the_same_facts_always_give_the_same_decision() {
        let a = action();
        let m = signed_for(&a, 7);
        let mut dearer = a.clone();
        dearer.amount_minor += 1;
        let mut elsewhere = a.clone();
        elsewhere.host = "shop.example.evil".into();
        let cases: [(&str, &PayAction, u64, u64, Option<&str>); 7] = [
            (BUNDLE, &a, 7, NOW, None),
            (BUNDLE, &a, 7, NOW + 300, None),
            (BUNDLE, &a, 7, NOW + 301, Some("EXPIRED")),
            (BUNDLE, &a, 8, NOW, Some("REVISION_MISMATCH")),
            (BUNDLE, &dearer, 7, NOW, Some("HASH_MISMATCH")),
            (BUNDLE, &elsewhere, 7, NOW, Some("HASH_MISMATCH")),
            ("other", &dearer, 8, NOW + 301, Some("CALLER_MISMATCH")),
        ];
        for _ in 0..1000 {
            for (caller, action, revision, now, want) in cases {
                let got = decide_payment(&m, caller, action, revision, now);
                assert_eq!(got.err().map(|e| e.code()), want);
            }
        }
    }
}
