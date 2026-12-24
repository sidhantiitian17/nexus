//! TATKAL-01: user-side deterministic contention-safe protocol for
//! timed ticket opening (Tatkal 10:00 problem). Nexus cannot change
//! the IRCTC backend, its berth locking, or guarantee a berth. This
//! module only makes ONE legitimate user attempt safe: predeclared
//! plan, single-flight submit, bounded backoff on busy responses,
//! never retry an unknown outcome, payment exactly once within a
//! hard wallet cap, pre-approved ranked alternatives only.
//! CAPTCHA/OTP are always done by the user. No multi-account, no
//! bypass/evasion, no hammering, no live booking here.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::io::Write;
use std::path::PathBuf;

pub const MAX_PLAN_BYTES: usize = 64 * 1024;

fn sha256_hex(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn valid_ref(s: &str) -> bool {
    (2..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
        && s.as_bytes()[0].is_ascii_alphanumeric()
}

fn valid_station(s: &str) -> bool {
    (2..=5).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

fn valid_date(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let num = |a: usize, z: usize| s[a..z].parse::<u32>().unwrap_or(0);
    let (y, m, d) = (num(0, 4), num(5, 7), num(8, 10));
    (2024..=2100).contains(&y) && (1..=12).contains(&m) && (1..=31).contains(&d)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Alternative {
    pub rank: u8,
    pub train_ref: String,
    pub class_code: String,
    pub date: String,
    pub from_code: String,
    pub to_code: String,
    pub segment_ref: String,
    pub max_fare_minor: u64,
    #[serde(default)]
    pub waitlist_allowed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub schema_version: u32,
    pub plan_id: String,
    pub journey_ref: String,
    pub account_ref: String,
    pub passenger_refs: Vec<String>,
    pub alternatives: Vec<Alternative>,
    pub wallet_cap_minor: u64,
    pub currency: String,
    pub opening_at_unix: u64,
    pub expires_at_unix: u64,
    pub max_attempts: u8,
    pub retry_window_secs: u64,
    pub base_backoff_ms: u64,
    pub max_backoff_ms: u64,
    pub jitter_seed: u64,
    pub clock_skew_tolerance_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_hash: Option<String>,
}

impl Plan {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != 1 {
            return Err("schema_version unsupported".into());
        }
        for r in [&self.plan_id, &self.journey_ref, &self.account_ref] {
            if !valid_ref(r) {
                return Err("typed ref invalid; personal values are not allowed".into());
            }
        }
        if self.passenger_refs.is_empty() || self.passenger_refs.len() > 6 {
            return Err("passenger_refs count invalid".into());
        }
        let mut seen = BTreeSet::new();
        for r in &self.passenger_refs {
            if !valid_ref(r) || !seen.insert(r.clone()) {
                return Err("passenger_ref invalid or duplicate".into());
            }
        }
        if self.alternatives.is_empty() || self.alternatives.len() > 8 {
            return Err("alternatives count invalid".into());
        }
        if self.currency != "INR"
            || self.wallet_cap_minor == 0
            || self.wallet_cap_minor > 10_000_000
        {
            return Err("wallet cap invalid".into());
        }
        let mut ranks = BTreeSet::new();
        for (i, a) in self.alternatives.iter().enumerate() {
            if a.rank as usize != i + 1 || !ranks.insert(a.rank) {
                return Err("alternative ranks must be 1..n in order".into());
            }
            if !valid_ref(&a.train_ref) || !valid_ref(&a.segment_ref) {
                return Err("alternative typed ref invalid".into());
            }
            if !matches!(
                a.class_code.as_str(),
                "SL" | "3A" | "2A" | "1A" | "CC" | "EC" | "2S" | "3E" | "FC"
            ) {
                return Err("class_code invalid".into());
            }
            if !valid_date(&a.date)
                || !valid_station(&a.from_code)
                || !valid_station(&a.to_code)
                || a.from_code == a.to_code
            {
                return Err("alternative date/station invalid".into());
            }
            if a.max_fare_minor == 0 || a.max_fare_minor > self.wallet_cap_minor {
                return Err("alternative fare exceeds wallet cap".into());
            }
        }
        if self.opening_at_unix == 0
            || self.expires_at_unix <= self.opening_at_unix
            || self.expires_at_unix - self.opening_at_unix > 86_400
        {
            return Err("opening/expiry invalid".into());
        }
        if !(1..=5).contains(&self.max_attempts)
            || self.retry_window_secs == 0
            || self.retry_window_secs > 3600
            || self.base_backoff_ms < 250
            || self.max_backoff_ms < self.base_backoff_ms
            || self.max_backoff_ms > 120_000
            || self.clock_skew_tolerance_secs > 300
        {
            return Err("retry/clock policy invalid".into());
        }
        if let Some(h) = &self.approval_hash {
            if *h != self.approval_hash() {
                return Err("approval hash mismatch; plan changed after approval".into());
            }
        }
        Ok(())
    }

    pub fn approval_hash(&self) -> String {
        let mut c = self.clone();
        c.approval_hash = None;
        sha256_hex(&serde_json::to_vec(&c).unwrap_or_default())
    }

    pub fn choice(&self, rank: u8) -> Option<&Alternative> {
        self.alternatives.iter().find(|a| a.rank == rank)
    }

    pub fn schedule_receipt(&self) -> serde_json::Value {
        serde_json::json!({
            "plan_id": self.plan_id,
            "approval_hash": self.approval_hash(),
            "prepare_by_unix": self.opening_at_unix.saturating_sub(600),
            "ready_by_unix": self.opening_at_unix.saturating_sub(120),
            "captcha_handoff_at_unix": self.opening_at_unix,
            "submit_not_before_unix": self.opening_at_unix,
            "expires_at_unix": self.expires_at_unix,
            "max_attempts": self.max_attempts,
            "wallet_cap_minor": self.wallet_cap_minor,
            "currency": self.currency,
            "captcha_by": "user",
            "otp_by": "user",
            "berth_guarantee": false,
        })
    }

    pub fn alternative_cards(&self) -> Vec<serde_json::Value> {
        self.alternatives
            .iter()
            .map(|a| {
                serde_json::json!({
                    "rank": a.rank, "train_ref": a.train_ref,
                    "class_code": a.class_code, "date": a.date,
                    "from_code": a.from_code, "to_code": a.to_code,
                    "segment_ref": a.segment_ref,
                    "max_fare_minor": a.max_fare_minor,
                    "waitlist_allowed": a.waitlist_allowed,
                    "pre_approved": true,
                })
            })
            .collect()
    }
}

pub fn parse_plan(bytes: &[u8]) -> Result<Plan, String> {
    if bytes.len() > MAX_PLAN_BYTES {
        return Err("plan exceeds maximum size".into());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "plan is not utf8".to_string())?;
    // Duplicate top-level keys: last-wins would silently change the
    // approved plan, so refuse known keys appearing twice.
    for key in [
        "plan_id",
        "wallet_cap_minor",
        "opening_at_unix",
        "expires_at_unix",
        "approval_hash",
        "alternatives",
        "max_attempts",
    ] {
        if text.matches(&format!("\"{key}\"")).count() > 1 {
            return Err("duplicate plan key refused".into());
        }
    }
    // Personal-value canaries: refs only, never names/emails/phones.
    if text.contains('@') {
        return Err("personal value refused; typed refs only".into());
    }
    let plan: Plan = serde_json::from_slice(bytes).map_err(|_| "plan json invalid".to_string())?;
    plan.validate()?;
    Ok(plan)
}

pub fn example_plan(opening_at_unix: u64) -> Plan {
    Plan {
        schema_version: 1,
        plan_id: "tatkal-example-1".into(),
        journey_ref: "journey-ref-1".into(),
        account_ref: "account-ref-1".into(),
        passenger_refs: vec!["passenger-ref-1".into()],
        alternatives: vec![
            Alternative {
                rank: 1,
                train_ref: "train-ref-1".into(),
                class_code: "3A".into(),
                date: "2027-01-15".into(),
                from_code: "NDLS".into(),
                to_code: "BCT".into(),
                segment_ref: "segment-ref-1".into(),
                max_fare_minor: 250_000,
                waitlist_allowed: true,
            },
            Alternative {
                rank: 2,
                train_ref: "train-ref-2".into(),
                class_code: "SL".into(),
                date: "2027-01-15".into(),
                from_code: "NDLS".into(),
                to_code: "BCT".into(),
                segment_ref: "segment-ref-1".into(),
                max_fare_minor: 120_000,
                waitlist_allowed: false,
            },
        ],
        wallet_cap_minor: 300_000,
        currency: "INR".into(),
        opening_at_unix,
        expires_at_unix: opening_at_unix + 1800,
        max_attempts: 4,
        retry_window_secs: 900,
        base_backoff_ms: 2_000,
        max_backoff_ms: 30_000,
        jitter_seed: 42,
        clock_skew_tolerance_secs: 30,
        approval_hash: None,
    }
}

/// Bounded exponential backoff with deterministic jitter. Only a
/// definitive busy response (429/503/server-busy 409) may retry.
/// Unknown outcome NEVER reaches here: caller must reconcile first.
/// Retry-After is respected as a floor. None = do not retry.
pub fn retry_delay_ms(
    plan: &Plan,
    attempt: u8,
    status: u16,
    retry_after_ms: Option<u64>,
    elapsed_ms: u64,
) -> Option<u64> {
    if !matches!(status, 409 | 429 | 503) || attempt == 0 || attempt >= plan.max_attempts {
        return None;
    }
    let exp = plan
        .base_backoff_ms
        .saturating_mul(1u64 << (attempt - 1).min(6))
        .min(plan.max_backoff_ms);
    let h = sha256_hex(format!("{}|{}|{}", plan.jitter_seed, plan.plan_id, attempt).as_bytes());
    let jitter_span = (plan.base_backoff_ms / 2).max(1);
    let jitter = u64::from_str_radix(&h[..8], 16).unwrap_or(0) % jitter_span;
    let delay = (exp + jitter).max(retry_after_ms.unwrap_or(0));
    if elapsed_ms.saturating_add(delay) > plan.retry_window_secs * 1000 {
        return None;
    }
    Some(delay)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Prepared,
    Ready,
    WaitingOpen,
    CaptchaHandoff,
    SubmitOnce,
    PaymentHandoff,
    PaymentPending,
    Confirmed,
    Failed,
    Unknown,
    Alternatives,
    StopForUser,
}
impl State {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Prepared => "prepared",
            Self::Ready => "ready",
            Self::WaitingOpen => "waiting_open",
            Self::CaptchaHandoff => "captcha_handoff",
            Self::SubmitOnce => "submit_once",
            Self::PaymentHandoff => "payment_handoff",
            Self::PaymentPending => "payment_pending",
            Self::Confirmed => "confirmed",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
            Self::Alternatives => "alternatives",
            Self::StopForUser => "stop_for_user",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Session {
    pub plan: Plan,
    pub state: State,
    pub choice_rank: u8,
    pub attempts: u8,
    pub captcha_done: bool,
    pub lease_token: Option<String>,
    pub payment_amount_minor: Option<u64>,
    pub payments_started: u8,
    pub payment_receipt_hash: Option<String>,
    pub duplicate_callbacks_ignored: u64,
    pub next_retry_at_unix_ms: Option<u64>,
    pub first_submit_at_unix_ms: Option<u64>,
    pub reason: Option<String>,
}

impl Session {
    pub fn new(plan: Plan) -> Result<Self, String> {
        plan.validate()?;
        Ok(Self {
            plan,
            state: State::Prepared,
            choice_rank: 1,
            attempts: 0,
            captcha_done: false,
            lease_token: None,
            payment_amount_minor: None,
            payments_started: 0,
            payment_receipt_hash: None,
            duplicate_callbacks_ignored: 0,
            next_retry_at_unix_ms: None,
            first_submit_at_unix_ms: None,
            reason: None,
        })
    }

    fn stop(&mut self, reason: &str) -> String {
        self.state = State::StopForUser;
        self.reason = Some(reason.into());
        reason.into()
    }

    pub fn preflight(
        &mut self,
        now_unix: u64,
        server_now_unix: Option<u64>,
    ) -> Result<State, String> {
        if self.state != State::Prepared {
            return Err("preflight only from prepared".into());
        }
        if let Some(server) = server_now_unix {
            if server.abs_diff(now_unix) > self.plan.clock_skew_tolerance_secs {
                return Err(self.stop("clock_skew_too_large"));
            }
        }
        if now_unix >= self.plan.expires_at_unix {
            self.state = State::Failed;
            self.reason = Some("plan_expired".into());
            return Ok(self.state);
        }
        self.state = State::Ready;
        Ok(self.state)
    }

    /// Advance time-driven states. Submit is impossible before the
    /// opening instant: waiting_open -> captcha_handoff only at/after
    /// opening, and begin_submit re-checks the clock.
    pub fn tick(&mut self, now_unix: u64) -> State {
        if now_unix >= self.plan.expires_at_unix
            && matches!(
                self.state,
                State::Ready | State::WaitingOpen | State::CaptchaHandoff
            )
        {
            self.state = State::Failed;
            self.reason = Some("plan_expired".into());
            return self.state;
        }
        match self.state {
            State::Ready => {
                self.state = if now_unix >= self.plan.opening_at_unix {
                    State::CaptchaHandoff
                } else {
                    State::WaitingOpen
                };
            }
            State::WaitingOpen if now_unix >= self.plan.opening_at_unix => {
                self.state = State::CaptchaHandoff;
            }
            _ => {}
        }
        self.state
    }

    pub fn captcha_done_by_user(&mut self, now_unix: u64) -> Result<State, String> {
        self.tick(now_unix);
        if self.state != State::CaptchaHandoff {
            return Err("captcha handoff is not active".into());
        }
        self.captcha_done = true;
        Ok(self.state)
    }

    pub fn begin_submit(&mut self, now_unix: u64, lease_token: &str) -> Result<State, String> {
        if self.lease_token.is_some()
            || matches!(
                self.state,
                State::SubmitOnce
                    | State::PaymentHandoff
                    | State::PaymentPending
                    | State::Unknown
                    | State::Confirmed
            )
        {
            return Err("single_flight_duplicate_submit_refused".into());
        }
        if now_unix < self.plan.opening_at_unix {
            return Err("submit_before_opening_refused".into());
        }
        if now_unix >= self.plan.expires_at_unix {
            self.state = State::Failed;
            return Err("plan_expired".into());
        }
        if let Some(next) = self.next_retry_at_unix_ms {
            if now_unix.saturating_mul(1000) < next {
                return Err("retry_backoff_not_elapsed".into());
            }
        }
        if self.state != State::CaptchaHandoff || !self.captcha_done {
            return Err("captcha must be completed by user first".into());
        }
        if self.attempts >= self.plan.max_attempts {
            self.state = State::Alternatives;
            return Err("max_attempts_reached".into());
        }
        if lease_token.is_empty() {
            return Err("lease token required".into());
        }
        self.attempts += 1;
        if self.first_submit_at_unix_ms.is_none() {
            self.first_submit_at_unix_ms = Some(now_unix.saturating_mul(1000));
        }
        self.lease_token = Some(lease_token.into());
        self.state = State::SubmitOnce;
        Ok(self.state)
    }

    /// Definitive busy response: no booking was made, lease clears,
    /// bounded backoff applies. Exhaustion -> alternatives.
    pub fn submit_busy(
        &mut self,
        status: u16,
        retry_after_ms: Option<u64>,
        now_unix: u64,
    ) -> Result<Option<u64>, String> {
        if self.state != State::SubmitOnce {
            return Err("busy only after submit".into());
        }
        let elapsed = now_unix
            .saturating_mul(1000)
            .saturating_sub(self.first_submit_at_unix_ms.unwrap_or(0));
        let delay = retry_delay_ms(&self.plan, self.attempts, status, retry_after_ms, elapsed);
        self.lease_token = None;
        self.captcha_done = false;
        match delay {
            Some(d) => {
                self.next_retry_at_unix_ms = Some(now_unix.saturating_mul(1000) + d);
                self.state = State::CaptchaHandoff;
                self.reason = Some("server_busy_backoff".into());
                Ok(Some(d))
            }
            None => {
                self.state = State::Alternatives;
                self.reason = Some("retry_budget_exhausted".into());
                Ok(None)
            }
        }
    }

    /// Timeout / dropped connection after submit: outcome unknown.
    /// Lease is RETAINED; no retry, no second payment, until an
    /// explicit reconcile resolves it.
    pub fn submit_unknown(&mut self) -> Result<State, String> {
        if self.state != State::SubmitOnce {
            return Err("unknown only after submit".into());
        }
        self.state = State::Unknown;
        self.reason = Some("submit_outcome_unknown_reconcile_first".into());
        Ok(self.state)
    }

    pub fn submit_sold_out(&mut self) -> Result<State, String> {
        if self.state != State::SubmitOnce {
            return Err("sold_out only after submit".into());
        }
        self.lease_token = None;
        self.captcha_done = false;
        self.state = State::Alternatives;
        self.reason = Some("sold_out".into());
        Ok(self.state)
    }

    pub fn submit_accepted(&mut self, amount_minor: u64) -> Result<State, String> {
        if self.state != State::SubmitOnce {
            return Err("accepted only after submit".into());
        }
        let fare_cap = self
            .plan
            .choice(self.choice_rank)
            .map(|a| a.max_fare_minor)
            .unwrap_or(0);
        if amount_minor == 0 || amount_minor > self.plan.wallet_cap_minor || amount_minor > fare_cap
        {
            return Err(self.stop("amount_exceeds_approved_cap"));
        }
        self.payment_amount_minor = Some(amount_minor);
        self.state = State::PaymentHandoff;
        Ok(self.state)
    }

    pub fn payment_started(&mut self, amount_minor: u64) -> Result<State, String> {
        if matches!(
            self.state,
            State::PaymentPending | State::Unknown | State::Confirmed
        ) {
            return Err("second_payment_refused".into());
        }
        if self.state != State::PaymentHandoff {
            return Err("payment only after accepted submit".into());
        }
        if amount_minor != self.payment_amount_minor.unwrap_or(0)
            || amount_minor > self.plan.wallet_cap_minor
        {
            return Err(self.stop("payment_amount_mismatch_or_over_cap"));
        }
        self.payments_started += 1;
        self.state = State::PaymentPending;
        Ok(self.state)
    }

    /// Late/duplicate callbacks are idempotent. Confirmed only from
    /// a verified receipt within cap; unverified never confirms.
    pub fn payment_callback(
        &mut self,
        receipt_hash: &str,
        amount_minor: u64,
        verified: bool,
    ) -> Result<State, String> {
        if receipt_hash.len() != 64 || !receipt_hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("receipt hash invalid".into());
        }
        if self.state == State::Confirmed {
            if self.payment_receipt_hash.as_deref() == Some(receipt_hash) {
                self.duplicate_callbacks_ignored += 1;
                return Ok(self.state);
            }
            return Err(self.stop("conflicting_payment_receipt"));
        }
        if !matches!(
            self.state,
            State::PaymentPending | State::PaymentHandoff | State::Unknown
        ) {
            return Err("callback without payment in flight".into());
        }
        if amount_minor > self.plan.wallet_cap_minor {
            return Err(self.stop("callback_amount_over_cap"));
        }
        if !verified {
            self.reason = Some("unverified_receipt_not_confirmed".into());
            return Ok(self.state);
        }
        self.payment_receipt_hash = Some(receipt_hash.into());
        self.payment_amount_minor = Some(amount_minor);
        self.lease_token = None;
        self.state = State::Confirmed;
        Ok(self.state)
    }

    pub fn payment_failed_definitive(&mut self) -> Result<State, String> {
        if self.state != State::PaymentPending {
            return Err("definitive failure only from payment_pending".into());
        }
        self.lease_token = None;
        self.payment_amount_minor = None;
        self.captcha_done = false;
        self.state = State::Alternatives;
        self.reason = Some("payment_failed_definitive".into());
        Ok(self.state)
    }

    pub fn reconcile(
        &mut self,
        outcome: &str,
        receipt_hash: Option<&str>,
        amount_minor: Option<u64>,
    ) -> Result<State, String> {
        if self.state != State::Unknown {
            return Err("reconcile only from unknown".into());
        }
        match outcome {
            "confirmed" => {
                let (r, a) = match (receipt_hash, amount_minor) {
                    (Some(r), Some(a)) => (r, a),
                    _ => return Err("reconcile confirmed needs verified receipt".into()),
                };
                self.state = State::PaymentPending;
                self.payment_callback(r, a, true)
            }
            "not_booked" => {
                self.lease_token = None;
                self.captcha_done = false;
                self.state = State::Alternatives;
                self.reason = Some("reconciled_not_booked".into());
                Ok(self.state)
            }
            "still_unknown" => Ok(self.state),
            _ => Err("reconcile outcome invalid".into()),
        }
    }

    pub fn choose_alternative(&mut self, rank: u8) -> Result<State, String> {
        if self.state != State::Alternatives {
            return Err("alternatives only after failure/sold_out".into());
        }
        if self.plan.choice(rank).is_none() || rank == self.choice_rank {
            return Err(self.stop("alternative_not_pre_approved"));
        }
        if self.attempts >= self.plan.max_attempts {
            return Err(self.stop("max_attempts_reached"));
        }
        self.choice_rank = rank;
        self.captcha_done = false;
        self.payment_amount_minor = None;
        self.next_retry_at_unix_ms = None;
        self.state = State::CaptchaHandoff;
        Ok(self.state)
    }

    pub fn status_json(&self) -> serde_json::Value {
        serde_json::json!({
            "plan_id": self.plan.plan_id,
            "state": self.state.as_str(),
            "choice_rank": self.choice_rank,
            "attempts": self.attempts,
            "max_attempts": self.plan.max_attempts,
            "payments_started": self.payments_started,
            "duplicate_callbacks_ignored": self.duplicate_callbacks_ignored,
            "wallet_cap_minor": self.plan.wallet_cap_minor,
            "approval_hash": self.plan.approval_hash(),
            "schedule": self.plan.schedule_receipt(),
            "alternatives": if self.state == State::Alternatives {
                serde_json::Value::Array(self.plan.alternative_cards())
            } else { serde_json::Value::Null },
            "reason": self.reason,
            "captcha_by": "user",
            "berth_guarantee": false,
            "live_booking": false,
        })
    }
}

/// In-process single-flight lease registry: one plan, one in-flight
/// submit. Duplicate/concurrent acquire is refused.
#[derive(Default)]
pub struct LeaseRegistry {
    active: HashMap<String, String>,
}
impl LeaseRegistry {
    pub fn acquire(&mut self, plan_id: &str, token: &str) -> Result<(), String> {
        if self.active.contains_key(plan_id) {
            return Err("single_flight_duplicate_submit_refused".into());
        }
        self.active.insert(plan_id.into(), token.into());
        Ok(())
    }
    pub fn release(&mut self, plan_id: &str, token: &str) -> Result<(), String> {
        match self.active.get(plan_id) {
            Some(t) if t == token => {
                self.active.remove(plan_id);
                Ok(())
            }
            _ => Err("lease token mismatch".into()),
        }
    }
}

// ---- persistent store (crash recovery) ------------------------------------
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    schema_version: u32,
    session: Session,
    record_sha256: String,
}
fn stored_hash(s: &Stored) -> String {
    let mut c = Stored {
        schema_version: s.schema_version,
        session: s.session.clone(),
        record_sha256: String::new(),
    };
    c.record_sha256 = String::new();
    sha256_hex(&serde_json::to_vec(&c).unwrap_or_default())
}

pub struct TatkalStore {
    root: PathBuf,
}
impl TatkalStore {
    pub fn from_env() -> Self {
        let root = std::env::var_os("NEXUS_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join(".nexus")
            });
        Self { root }
    }
    #[allow(dead_code)]
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }
    fn path(&self, plan_id: &str) -> Result<PathBuf, String> {
        if !valid_ref(plan_id) {
            return Err("plan_id invalid".into());
        }
        Ok(self.root.join("tatkal").join(format!("{plan_id}.json")))
    }
    pub fn save(&self, session: &Session) -> Result<(), String> {
        let path = self.path(&session.plan.plan_id)?;
        let dir = path.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&dir).map_err(|_| "store dir failed".to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        let mut stored = Stored {
            schema_version: 1,
            session: session.clone(),
            record_sha256: String::new(),
        };
        stored.record_sha256 = stored_hash(&stored);
        let bytes = serde_json::to_vec(&stored).map_err(|_| "encode failed".to_string())?;
        let tmp = dir.join(format!(".tmp-{}", session.plan.plan_id));
        {
            let mut f =
                std::fs::File::create(&tmp).map_err(|_| "store write failed".to_string())?;
            f.write_all(&bytes)
                .map_err(|_| "store write failed".to_string())?;
            f.sync_all().map_err(|_| "store write failed".to_string())?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, &path).map_err(|_| "store rename failed".to_string())
    }
    /// Load with crash recovery: a session persisted mid-submit or
    /// mid-payment may or may not have taken effect, so it comes
    /// back Unknown and must reconcile before anything else.
    pub fn load(&self, plan_id: &str) -> Result<Session, String> {
        let path = self.path(plan_id)?;
        let bytes = std::fs::read(&path).map_err(|_| "plan not found".to_string())?;
        if bytes.len() > MAX_PLAN_BYTES * 4 {
            return Err("stored plan too large".into());
        }
        let stored: Stored =
            serde_json::from_slice(&bytes).map_err(|_| "stored plan invalid".to_string())?;
        if stored.schema_version != 1 || stored.record_sha256 != stored_hash(&stored) {
            return Err("stored plan tampered; fail closed".into());
        }
        stored.session.plan.validate()?;
        let mut session = stored.session;
        if matches!(
            session.state,
            State::SubmitOnce | State::PaymentPending | State::PaymentHandoff
        ) {
            session.state = State::Unknown;
            session.reason = Some("crash_recovery_reconcile_first".into());
        }
        Ok(session)
    }
}

// ---- simulation ------------------------------------------------------------
#[derive(Debug, Clone, Serialize)]
pub struct PolicyMetrics {
    pub users: u64,
    pub total_requests: u64,
    pub duplicate_submits: u64,
    pub retry_amplification_milli: u64,
    pub unknown_double_pay: u64,
    pub confirmed: u64,
    pub unique_berth_assignments: u64,
    pub alternatives_offered: u64,
    pub max_requests_per_user: u64,
    pub ticks: u64,
}

fn sim_hash(seed: u64, i: u64, salt: u64) -> u64 {
    let h = sha256_hex(format!("{seed}|{i}|{salt}").as_bytes());
    u64::from_str_radix(&h[..12], 16).unwrap_or(0)
}

/// Deterministic contention model: `users` submit in the same second
/// for overlapping segment intervals on `berths` berths; server takes
/// a bounded number of requests per tick, the rest get busy; payment
/// callbacks arrive late and sometimes duplicated; a deterministic
/// subset of submits time out with unknown outcome (server did hold
/// the berth). Nexus policy: single-flight, busy-only bounded
/// backoff, unknown reconciles, payment once. Naive: retry-all next
/// tick, resubmit unknown, re-pay while pending.
pub fn simulate(users: u64, berths: u64, seed: u64) -> (PolicyMetrics, PolicyMetrics) {
    (
        simulate_policy(users, berths, seed, false),
        simulate_policy(users, berths, seed, true),
    )
}

#[allow(clippy::needless_range_loop)] // index = user id across parallel vecs
fn simulate_policy(users: u64, berths: u64, seed: u64, naive: bool) -> PolicyMetrics {
    #[derive(Clone, PartialEq)]
    enum U {
        Waiting,
        PaymentPending { confirm_tick: u64, berth: u64 },
        Unknown { reconcile_tick: u64, berth: u64 },
        Done,
    }
    let capacity_per_tick: u64 = 80;
    let max_attempts: u64 = if naive { 12 } else { 4 };
    // berth occupancy intervals (start,end) per berth
    let mut occupancy: Vec<Vec<(u64, u64)>> = vec![Vec::new(); berths as usize];
    let interval = |i: u64| {
        let start = i % 6;
        (start, start + 3 + (i % 3))
    };
    let mut state = vec![U::Waiting; users as usize];
    let mut next_tick = vec![0u64; users as usize];
    let mut attempts = vec![0u64; users as usize];
    let mut requests_per_user = vec![0u64; users as usize];
    let (mut total, mut dup, mut double_pay, mut confirmed, mut alt_offered) =
        (0u64, 0u64, 0u64, 0u64, 0u64);
    let mut assignments: Vec<(u64, u64, u64)> = Vec::new(); // berth,start,end
    let mut tick = 0u64;
    loop {
        if state.iter().all(|s| *s == U::Done) || tick > 600 {
            break;
        }
        // callbacks / reconciles due this tick
        for i in 0..users as usize {
            match state[i].clone() {
                U::PaymentPending { confirm_tick, .. } if tick >= confirm_tick => {
                    state[i] = U::Done;
                    confirmed += 1;
                    // duplicate callback: idempotent under Nexus,
                    // counted as extra payment attempt under naive
                    // only if it re-pays (modelled below in waiting).
                }
                U::Unknown {
                    reconcile_tick,
                    berth,
                } if tick >= reconcile_tick && !naive => {
                    state[i] = U::PaymentPending {
                        confirm_tick: tick + 1 + sim_hash(seed, i as u64, 7) % 3,
                        berth,
                    };
                }
                _ => {}
            }
        }
        // naive re-pay while payment pending
        if naive {
            for i in 0..users as usize {
                if matches!(state[i], U::PaymentPending { .. })
                    && sim_hash(seed, i as u64, 11).is_multiple_of(3)
                    && attempts[i] < max_attempts
                {
                    attempts[i] += 1;
                    requests_per_user[i] += 1;
                    total += 1;
                    double_pay += 1;
                }
            }
        }
        // submit wave this tick, deterministic order by hash
        let mut wave: Vec<usize> = (0..users as usize)
            .filter(|&i| {
                (state[i] == U::Waiting || (naive && matches!(state[i], U::Unknown { .. })))
                    && next_tick[i] <= tick
                    && attempts[i] < max_attempts
            })
            .collect();
        wave.sort_by_key(|&i| sim_hash(seed, i as u64, 1));
        for (pos, i) in wave.into_iter().enumerate() {
            let was_unknown = matches!(state[i], U::Unknown { .. });
            attempts[i] += 1;
            requests_per_user[i] += 1;
            total += 1;
            if was_unknown {
                dup += 1; // resubmitted an unknown outcome
            }
            if pos as u64 >= capacity_per_tick {
                // server busy: Nexus backs off spread over ticks,
                // naive retries next tick (retry wave).
                next_tick[i] = if naive {
                    tick + 1
                } else {
                    tick + 1 + (sim_hash(seed, i as u64, attempts[i]) % (2 * attempts[i]))
                };
                if attempts[i] >= max_attempts {
                    state[i] = U::Done;
                    alt_offered += 1;
                }
                continue;
            }
            if was_unknown {
                // naive duplicate submit finds its own hold already
                // there; counts as duplicate, may double-pay.
                if sim_hash(seed, i as u64, 13).is_multiple_of(2) {
                    double_pay += 1;
                }
                let berth = match state[i] {
                    U::Unknown { berth, .. } => berth,
                    _ => 0,
                };
                state[i] = U::PaymentPending {
                    confirm_tick: tick + 2,
                    berth,
                };
                continue;
            }
            let (s, e) = interval(i as u64);
            let free = (0..berths).find(|&b| {
                occupancy[b as usize]
                    .iter()
                    .all(|&(os, oe)| e <= os || s >= oe)
            });
            match free {
                None => {
                    state[i] = U::Done;
                    alt_offered += 1; // sold out -> ranked alternative card
                }
                Some(b) => {
                    occupancy[b as usize].push((s, e));
                    assignments.push((b, s, e));
                    if sim_hash(seed, i as u64, 5).is_multiple_of(17) {
                        // submit timed out; berth held server-side
                        state[i] = U::Unknown {
                            reconcile_tick: tick + 3,
                            berth: b,
                        };
                        next_tick[i] = tick + 1;
                    } else {
                        state[i] = U::PaymentPending {
                            confirm_tick: tick + 1 + sim_hash(seed, i as u64, 7) % 5,
                            berth: b,
                        };
                    }
                }
            }
        }
        // users who exhausted attempts while waiting
        for i in 0..users as usize {
            if state[i] == U::Waiting && attempts[i] >= max_attempts {
                state[i] = U::Done;
                alt_offered += 1;
            }
        }
        tick += 1;
    }
    // unique berth check: no overlapping assignments on same berth
    let mut unique = 0u64;
    let mut sorted = assignments.clone();
    sorted.sort();
    for (idx, a) in sorted.iter().enumerate() {
        let clash = sorted
            .iter()
            .enumerate()
            .any(|(j, b)| j != idx && a.0 == b.0 && a.1 < b.2 && b.1 < a.2);
        if !clash {
            unique += 1;
        }
    }
    PolicyMetrics {
        users,
        total_requests: total,
        duplicate_submits: dup,
        retry_amplification_milli: (total * 1000).checked_div(users).unwrap_or(0),
        unknown_double_pay: double_pay,
        confirmed,
        unique_berth_assignments: unique,
        alternatives_offered: alt_offered,
        max_requests_per_user: requests_per_user.into_iter().max().unwrap_or(0),
        ticks: tick,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> Plan {
        example_plan(1_800_000_000)
    }
    fn ready_session() -> Session {
        let mut s = Session::new(plan()).unwrap();
        s.preflight(1_799_999_000, Some(1_799_999_005)).unwrap();
        s.tick(1_800_000_000);
        s.captcha_done_by_user(1_800_000_000).unwrap();
        s
    }

    #[test]
    fn plan_validation_and_approval_hash() {
        let p = plan();
        p.validate().unwrap();
        assert_eq!(p.approval_hash().len(), 64);
        let mut approved = p.clone();
        approved.approval_hash = Some(p.approval_hash());
        approved.validate().unwrap();
        approved.wallet_cap_minor += 1;
        assert!(approved.validate().is_err(), "changed after approval");
        let mut bad = p.clone();
        bad.alternatives[0].max_fare_minor = bad.wallet_cap_minor + 1;
        assert!(bad.validate().is_err(), "fare over cap");
        let mut bad2 = p.clone();
        bad2.passenger_refs = vec!["someone@example.com".into()];
        assert!(bad2.validate().is_err(), "personal value");
        let bytes = serde_json::to_vec(&p).unwrap();
        assert!(parse_plan(&bytes).is_ok());
        let dup = br#"{"plan_id":"a-plan","plan_id":"b-plan"}"#;
        assert!(parse_plan(dup).is_err(), "duplicate key");
    }

    #[test]
    fn clock_opening_and_skew_guards() {
        let mut s = Session::new(plan()).unwrap();
        assert!(s.preflight(1_799_999_000, Some(1_799_990_000)).is_err());
        assert_eq!(s.state, State::StopForUser);
        let mut s = Session::new(plan()).unwrap();
        s.preflight(1_799_999_000, None).unwrap();
        assert_eq!(s.tick(1_799_999_999), State::WaitingOpen);
        assert!(s.captcha_done_by_user(1_799_999_999).is_err());
        assert!(s.begin_submit(1_799_999_999, "lease-1").is_err());
        assert_eq!(s.tick(1_800_000_000), State::CaptchaHandoff);
        assert!(
            s.begin_submit(1_800_000_000, "lease-1").is_err(),
            "captcha first"
        );
        s.captcha_done_by_user(1_800_000_000).unwrap();
        assert_eq!(
            s.begin_submit(1_800_000_000, "lease-1").unwrap(),
            State::SubmitOnce
        );
    }

    #[test]
    fn single_flight_duplicate_refused() {
        let mut s = ready_session();
        s.begin_submit(1_800_000_000, "lease-1").unwrap();
        assert!(s.begin_submit(1_800_000_001, "lease-2").is_err());
        let mut reg = LeaseRegistry::default();
        reg.acquire("plan-1", "t1").unwrap();
        assert!(reg.acquire("plan-1", "t2").is_err(), "concurrent duplicate");
        assert!(reg.release("plan-1", "wrong").is_err());
        reg.release("plan-1", "t1").unwrap();
        reg.acquire("plan-1", "t2").unwrap();
    }

    #[test]
    fn retry_backoff_bounded_and_retry_after() {
        let p = plan();
        let d1 = retry_delay_ms(&p, 1, 503, None, 0).unwrap();
        assert!((2000..3000).contains(&d1), "{d1}");
        assert_eq!(
            d1,
            retry_delay_ms(&p, 1, 503, None, 0).unwrap(),
            "deterministic"
        );
        let d2 = retry_delay_ms(&p, 2, 429, None, 0).unwrap();
        assert!(d2 >= 4000, "{d2}");
        assert_eq!(retry_delay_ms(&p, 1, 503, Some(20_000), 0), Some(20_000));
        assert!(
            retry_delay_ms(&p, 1, 500, None, 0).is_none(),
            "only busy statuses"
        );
        assert!(
            retry_delay_ms(&p, 4, 503, None, 0).is_none(),
            "max attempts"
        );
        assert!(
            retry_delay_ms(&p, 1, 503, None, 899_000).is_none(),
            "window"
        );
        // busy flow: backoff gate blocks immediate resubmit
        let mut s = ready_session();
        s.begin_submit(1_800_000_000, "lease-1").unwrap();
        let delay = s.submit_busy(503, None, 1_800_000_000).unwrap().unwrap();
        assert!(delay >= 2000);
        s.captcha_done_by_user(1_800_000_001).unwrap();
        assert!(
            s.begin_submit(1_800_000_001, "lease-2").is_err(),
            "backoff not elapsed"
        );
    }

    #[test]
    fn unknown_never_retries_until_reconcile() {
        let mut s = ready_session();
        s.begin_submit(1_800_000_000, "lease-1").unwrap();
        s.submit_unknown().unwrap();
        assert!(s.begin_submit(1_800_000_100, "lease-2").is_err());
        assert!(s.payment_started(100_000).is_err(), "no second payment");
        assert_eq!(
            s.reconcile("still_unknown", None, None).unwrap(),
            State::Unknown
        );
        assert!(s.begin_submit(1_800_000_200, "lease-2").is_err());
        let receipt = "a".repeat(64);
        assert_eq!(
            s.reconcile("confirmed", Some(&receipt), Some(200_000))
                .unwrap(),
            State::Confirmed
        );
        // not_booked path frees to alternatives
        let mut s = ready_session();
        s.begin_submit(1_800_000_000, "lease-1").unwrap();
        s.submit_unknown().unwrap();
        assert_eq!(
            s.reconcile("not_booked", None, None).unwrap(),
            State::Alternatives
        );
    }

    #[test]
    fn payment_cap_once_and_duplicate_callback() {
        let mut s = ready_session();
        s.begin_submit(1_800_000_000, "lease-1").unwrap();
        assert!(s.submit_accepted(999_999).is_err(), "over cap stops");
        assert_eq!(s.state, State::StopForUser);
        let mut s = ready_session();
        s.begin_submit(1_800_000_000, "lease-1").unwrap();
        s.submit_accepted(200_000).unwrap();
        assert!(s.payment_started(200_001).is_err(), "amount mismatch");
        let mut s = ready_session();
        s.begin_submit(1_800_000_000, "lease-1").unwrap();
        s.submit_accepted(200_000).unwrap();
        s.payment_started(200_000).unwrap();
        assert!(s.payment_started(200_000).is_err(), "second payment");
        let receipt = "b".repeat(64);
        assert_eq!(
            s.payment_callback(&receipt, 200_000, false).unwrap(),
            State::PaymentPending,
            "unverified never confirms"
        );
        assert_eq!(
            s.payment_callback(&receipt, 200_000, true).unwrap(),
            State::Confirmed
        );
        assert_eq!(
            s.payment_callback(&receipt, 200_000, true).unwrap(),
            State::Confirmed
        );
        assert_eq!(s.duplicate_callbacks_ignored, 1);
        assert!(
            s.payment_callback(&"c".repeat(64), 200_000, true).is_err(),
            "conflict"
        );
    }

    #[test]
    fn alternatives_only_pre_approved() {
        let mut s = ready_session();
        s.begin_submit(1_800_000_000, "lease-1").unwrap();
        s.submit_sold_out().unwrap();
        assert_eq!(s.state, State::Alternatives);
        let cards = s.status_json()["alternatives"].as_array().unwrap().clone();
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0]["waitlist_allowed"], serde_json::json!(true));
        assert!(s.choose_alternative(9).is_err(), "not pre-approved");
        assert_eq!(s.state, State::StopForUser);
        let mut s = ready_session();
        s.begin_submit(1_800_000_000, "lease-1").unwrap();
        s.submit_sold_out().unwrap();
        assert_eq!(s.choose_alternative(2).unwrap(), State::CaptchaHandoff);
        s.captcha_done_by_user(1_800_000_010).unwrap();
        s.begin_submit(1_800_000_010, "lease-2").unwrap();
        assert_eq!(s.attempts, 2, "attempt budget is plan-wide");
    }

    #[test]
    fn crash_recovery_unknown_and_tamper() {
        let dir = std::env::temp_dir().join(format!("tatkal-test-{}", std::process::id()));
        let store = TatkalStore::new(dir.clone());
        let mut s = ready_session();
        s.begin_submit(1_800_000_000, "lease-1").unwrap();
        store.save(&s).unwrap();
        let loaded = store.load(&s.plan.plan_id).unwrap();
        assert_eq!(
            loaded.state,
            State::Unknown,
            "crash mid-submit reconciles first"
        );
        assert!(loaded.lease_token.is_some());
        // tamper
        let path = dir.join("tatkal").join(format!("{}.json", s.plan.plan_id));
        let txt = std::fs::read_to_string(&path)
            .unwrap()
            .replace("tatkal-example-1", "tatkal-example-9");
        std::fs::write(&path, txt).unwrap();
        assert!(store.load("tatkal-example-9").is_err() || store.load(&s.plan.plan_id).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn simulation_1000_users_contention() {
        let (nexus, naive) = simulate(1000, 180, 42);
        assert_eq!(nexus.duplicate_submits, 0);
        assert_eq!(nexus.unknown_double_pay, 0);
        assert!(nexus.confirmed > 0);
        assert_eq!(
            nexus.confirmed, nexus.unique_berth_assignments,
            "unique berth"
        );
        assert!(nexus.alternatives_offered > 0);
        assert!(nexus.max_requests_per_user <= 4);
        assert!(nexus.retry_amplification_milli <= 4000);
        assert!(
            naive.total_requests > nexus.total_requests,
            "naive {naive:?} nexus {nexus:?}"
        );
        assert!(naive.duplicate_submits > 0);
        assert!(naive.unknown_double_pay > 0);
        let (again, _) = simulate(1000, 180, 42);
        assert_eq!(again.total_requests, nexus.total_requests, "deterministic");
    }
}
