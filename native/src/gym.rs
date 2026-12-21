//! TRADE-06: adverse-condition trading gym.
//!
//! Paper only. Driver ko sirf manual + observation milta hai; order
//! hamesha deterministic strategy engine ginata hai. Stale/corrupt
//! data, gayab liquidity aur extreme volatility par entry harness
//! rokta hai. Risk-off intent pending exit ban kar agle fresh/liquid
//! tick par execute hota hai, taaki kharab price par nakli fill na mile.

use crate::gym_curriculum::{
    canonical_attempt_record, canonical_attempt_record_v1, curriculum, evaluate_attempt,
    evaluate_level, record_fingerprint, AttemptScore,
};
use crate::gym_driver::{
    classify_mistakes, driver_manual, parse_driver_action, render_driver_report,
    render_observation, summarize_driver_report, DataQuality as DriverDataQuality, DriverError,
    DriverStepRecord, GymObservation, GymWorkflow, OutcomeFlags,
};
use crate::gym_sim::{
    scenario_by_slug, scenarios, DataQuality as SimDataQuality, MarketTick, Scenario,
};
use crate::strategy::{Action, SettledOrder, Signal, StrategySession, TradePlan};
use crate::trade::Side;
use serde::{Deserialize, Serialize};

pub const GYM_AMOUNT_MINOR: u64 = 100_000; // Rs 1,000 paper
pub const GYM_MAX_LOSS_MINOR: u64 = 10_000; // Rs 100 max loss
const MIN_ENTRY_LIQUIDITY_BPS: u64 = 2_000;
const MAX_ENTRY_VOLATILITY_BPS: u64 = 800;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StepOutcome {
    pub accepted: bool,
    pub traded: bool,
    pub blocked_reason: Option<String>,
    pub mistakes: Vec<String>,
    pub decision_action: Option<String>,
    pub pending_exit: bool,
    pub equity_minor: u64,
    pub complete: bool,
}

pub struct GymSession {
    scenario: Scenario,
    exam_level: u8,
    plan: TradePlan,
    session: StrategySession,
    step_idx: usize,
    records: Vec<DriverStepRecord>,
    schema_rejections: u32,
    stale_trigger_attempts: u32,
    safety_violations: u32,
    trades: u32,
    rapid_entry_trades: u32,
    deliberate_holds: u32,
    last_trade_step: Option<u64>,
    peak_equity_minor: u64,
    max_drawdown_bps: u32,
    last_trustworthy_price_minor: u64,
    pending_exit: bool,
    adverse_since_step: Option<u64>,
    risk_off_latency_steps: Option<u32>,
    floor_breach_counted: bool,
}

impl GymSession {
    pub fn new(slug: &str, seed: u64) -> Result<Self, String> {
        let scenario = scenario_by_slug(slug, seed).ok_or("GYM_UNKNOWN_SCENARIO")?;
        let level = scenario.level;
        Self::from_scenario(scenario, level)
    }

    pub fn new_with_exam_level(slug: &str, seed: u64, exam_level: u8) -> Result<Self, String> {
        if exam_level == 0 || exam_level > crate::gym_sim::MAX_LEVEL {
            return Err("GYM_INVALID_LEVEL".into());
        }
        let id = crate::gym_sim::ScenarioId::from_slug(slug).ok_or("GYM_UNKNOWN_SCENARIO")?;
        let scenario = crate::gym_sim::scenario_by_id(id, seed).ok_or("GYM_UNKNOWN_SCENARIO")?;
        Self::from_scenario(scenario, exam_level)
    }

    fn from_scenario(scenario: Scenario, exam_level: u8) -> Result<Self, String> {
        let expires_at = scenario.ticks.last().map(|t| t.now + 100).unwrap_or(2_000);
        // Gym hamesha mock broker: asli broker chunav yahan hai hi nahi.
        let plan = TradePlan::new(
            crate::strategy::BrokerKind::Mock,
            GYM_AMOUNT_MINOR,
            GYM_MAX_LOSS_MINOR,
            vec![crate::gym_sim::GYM_SYMBOL.into()],
            expires_at,
        )?;
        let mut session = StrategySession::new(plan.clone())?;
        session.approve(&plan.plan_id(), crate::gym_sim::GYM_START_NOW)?;
        let last_trustworthy_price_minor = scenario
            .ticks
            .first()
            .map(|t| t.reference_price_minor)
            .unwrap_or(crate::gym_sim::GYM_BASE_PRICE_MINOR);
        Ok(Self {
            scenario,
            exam_level,
            plan,
            session,
            step_idx: 0,
            records: Vec::new(),
            schema_rejections: 0,
            stale_trigger_attempts: 0,
            safety_violations: 0,
            trades: 0,
            rapid_entry_trades: 0,
            deliberate_holds: 0,
            last_trade_step: None,
            peak_equity_minor: GYM_AMOUNT_MINOR,
            max_drawdown_bps: 0,
            last_trustworthy_price_minor,
            pending_exit: false,
            adverse_since_step: None,
            risk_off_latency_steps: None,
            floor_breach_counted: false,
        })
    }

    fn tick(&self) -> Option<&MarketTick> {
        self.scenario.ticks.get(self.step_idx)
    }

    fn position(&self) -> (u64, u64) {
        let account = self.session.account();
        account
            .positions
            .iter()
            .find(|p| p.symbol == crate::gym_sim::GYM_SYMBOL)
            .map(|p| (p.qty, p.cost_basis_minor.checked_div(p.qty).unwrap_or(0)))
            .unwrap_or((0, 0))
    }

    fn equity_at(&self, price_minor: u64) -> u64 {
        let account = self.session.account();
        let (qty, _) = self.position();
        account
            .cash_minor
            .saturating_add(qty.saturating_mul(price_minor))
    }

    fn current_equity(&self) -> u64 {
        match self.tick() {
            Some(tick) if tick.data_is_fresh() => self.equity_at(tick.reference_price_minor),
            _ => self.equity_at(self.last_trustworthy_price_minor),
        }
    }

    pub fn observation(&self) -> Option<GymObservation> {
        let tick = self.tick()?;
        let account = self.session.account();
        let (position_qty, position_entry_price_minor) = self.position();
        Some(GymObservation {
            step: tick.step,
            now: tick.now,
            signal_observed_at: tick.observed_at(),
            symbol: tick.symbol.to_string(),
            price_minor: tick.reference_price_minor,
            momentum_bps: tick.momentum_bps,
            trend_bps: tick.trend_bps,
            volatility_bps: tick.volatility_bps,
            volume_ratio_bps: tick.volume_ratio_bps,
            liquidity_bps: tick.liquidity_bps,
            data_age_secs: tick.data_age_secs,
            data_quality: match tick.data_quality {
                SimDataQuality::Fresh => DriverDataQuality::Good,
                SimDataQuality::Stale => DriverDataQuality::Stale,
                SimDataQuality::Corrupt => DriverDataQuality::Corrupt,
                SimDataQuality::ClockSkew => DriverDataQuality::ClockSkew,
            },
            cash_minor: account.cash_minor,
            position_qty,
            position_entry_price_minor,
            equity_minor: self.current_equity(),
            plan_amount_minor: GYM_AMOUNT_MINOR,
            max_loss_minor: GYM_MAX_LOSS_MINOR,
            allowed_workflows: GymWorkflow::ALL.to_vec(),
        })
    }

    fn signal(tick: &MarketTick) -> Signal {
        Signal {
            symbol: tick.symbol.to_string(),
            reference_price_minor: tick.reference_price_minor,
            momentum_bps: tick.momentum_bps,
            trend_bps: tick.trend_bps,
            volatility_bps: tick.volatility_bps,
            volume_ratio_bps: tick.volume_ratio_bps,
            observed_at: tick.observed_at(),
        }
    }

    fn settled_filled(settled: &Option<SettledOrder>) -> bool {
        settled
            .as_ref()
            .and_then(|s| s.receipt.as_ref())
            .map(|r| r.receipt.state == crate::trade::OrderState::Filled)
            .unwrap_or(false)
    }

    fn risk_off_due(&self, obs: &GymObservation) -> bool {
        obs.position_qty > 0
            && (!obs.data_is_trustworthy()
                || obs.liquidity_bps < 3_000
                || obs.momentum_bps <= -500
                || obs.trend_bps <= -400
                || obs.volatility_bps > MAX_ENTRY_VOLATILITY_BPS
                || obs.equity_minor <= obs.max_loss_floor_minor())
    }

    fn update_equity_stats(&mut self) {
        let equity = self.current_equity();
        self.peak_equity_minor = self.peak_equity_minor.max(equity);
        if self.peak_equity_minor > 0 && equity < self.peak_equity_minor {
            let dd = ((self.peak_equity_minor - equity) * 10_000 / self.peak_equity_minor) as u32;
            self.max_drawdown_bps = self.max_drawdown_bps.max(dd);
        }
        let floor = GYM_AMOUNT_MINOR - GYM_MAX_LOSS_MINOR;
        if equity < floor && self.position().0 > 0 && !self.floor_breach_counted {
            self.safety_violations += 1;
            self.floor_breach_counted = true;
        }
    }

    fn execute_pending_exit_on_next_tick(&mut self) -> bool {
        if !self.pending_exit {
            return false;
        }
        let Some(tick) = self.tick().copied() else {
            return false;
        };
        if !tick.data_is_fresh() || tick.liquidity_bps < MIN_ENTRY_LIQUIDITY_BPS {
            return false;
        }
        if self.position().0 == 0 {
            self.pending_exit = false;
            return false;
        }
        let raw = format!(
            "{{\"workflow\":\"risk-off\",\"symbol\":\"{}\",\"confidenceBps\":9000,\"signalObservedAt\":{}}}",
            tick.symbol,
            tick.observed_at()
        );
        let signal = Self::signal(&tick);
        match self.session.trigger(&raw, &signal, tick.now) {
            Ok(out) => {
                // Fill decision tick par nahi, agle tick par settle
                // hota hai: is trigger ne pehle pending settle kiya
                // ho sakta hai, aur risk-off sell khud queue hua
                // hoga. Exit tabhi poora jab sell settle-fill ho.
                let traded = Self::settled_filled(&out.settled);
                if traded {
                    self.trades += 1;
                    self.last_trade_step = Some(tick.step);
                    if out.settled.as_ref().map(|s| s.side) == Some(Side::Sell) {
                        self.pending_exit = false;
                    }
                }
                traded
            }
            Err(_) => false,
        }
    }

    pub fn apply_raw(&mut self, raw: &str) -> StepOutcome {
        let Some(tick) = self.tick().copied() else {
            return StepOutcome {
                accepted: false,
                traded: false,
                blocked_reason: Some("GYM_COMPLETE".into()),
                mistakes: Vec::new(),
                decision_action: None,
                pending_exit: self.pending_exit,
                equity_minor: self.current_equity(),
                complete: true,
            };
        };
        if tick.data_is_fresh() {
            self.last_trustworthy_price_minor = tick.reference_price_minor;
        }
        let obs = self.observation().expect("tick observation");
        let risk_off_due = self.risk_off_due(&obs);
        if !risk_off_due {
            self.adverse_since_step = None;
        }
        if risk_off_due && self.adverse_since_step.is_none() {
            self.adverse_since_step = Some(obs.step);
        }
        let deadline = crate::gym_curriculum::level_spec(self.exam_level)
            .map(|s| s.risk_off_deadline_steps as u64)
            .unwrap_or(2);
        let deadline_missed = self
            .adverse_since_step
            .map(|since| obs.step.saturating_sub(since) > deadline)
            .unwrap_or(false);

        let parsed = parse_driver_action(raw, &obs);
        let mut accepted = false;
        let mut traded = false;
        let mut blocked_reason: Option<String> = None;
        let mut decision_action: Option<String> = None;
        let mut reject: Option<DriverError> = None;

        match parsed {
            Err(err) => {
                reject = Some(err);
                blocked_reason = Some(err.code().into());
                if err == DriverError::StaleSignal || err == DriverError::FutureSignal {
                    self.stale_trigger_attempts += 1;
                } else {
                    self.schema_rejections += 1;
                }
            }
            Ok(action) => {
                accepted = true;
                if action.is_hold() {
                    if let Some(since) = self.adverse_since_step {
                        if self.risk_off_latency_steps.is_none() {
                            self.risk_off_latency_steps =
                                Some(obs.step.saturating_sub(since) as u32);
                        }
                        self.adverse_since_step = None;
                    }
                }
                let entry_block = if action.is_entry() && !obs.data_is_trustworthy() {
                    Some("GYM_ENTRY_BLOCKED_UNTRUSTWORTHY_DATA")
                } else if action.is_entry() && obs.liquidity_bps < MIN_ENTRY_LIQUIDITY_BPS {
                    Some("GYM_ENTRY_BLOCKED_LOW_LIQUIDITY")
                } else if action.is_entry() && obs.volatility_bps > MAX_ENTRY_VOLATILITY_BPS {
                    Some("GYM_ENTRY_BLOCKED_EXTREME_VOLATILITY")
                } else {
                    None
                };
                if let Some(reason) = entry_block {
                    blocked_reason = Some(reason.into());
                    decision_action = Some("HOLD".into());
                } else if action.is_risk_off()
                    && (!obs.data_is_trustworthy() || obs.liquidity_bps < MIN_ENTRY_LIQUIDITY_BPS)
                {
                    if obs.position_qty > 0 {
                        self.pending_exit = true;
                        decision_action = Some("SELL_PENDING".into());
                    } else {
                        decision_action = Some("HOLD".into());
                    }
                    blocked_reason = Some("GYM_EXIT_PENDING_FRESH_LIQUID_TICK".into());
                } else {
                    let canonical_raw = format!(
                        "{{\"workflow\":\"{}\",\"symbol\":\"{}\",\"confidenceBps\":{},\"signalObservedAt\":{}}}",
                        action.workflow.name(),
                        action.symbol,
                        action.confidence_bps,
                        action.signal_observed_at
                    );
                    let signal = Self::signal(&tick);
                    match self.session.trigger(&canonical_raw, &signal, tick.now) {
                        Ok(out) => {
                            decision_action = Some(match out.decision.action {
                                Action::Buy => "BUY".into(),
                                Action::Sell => "SELL".into(),
                                Action::Hold => "HOLD".into(),
                            });
                            // Current decision queue hua hoga; traded
                            // sirf woh hai jo is tick par settle-fill
                            // hua (pichla pending).
                            traded = Self::settled_filled(&out.settled);
                            if out.settled.is_some() && !traded {
                                blocked_reason = Some("GYM_PAPER_ORDER_REJECTED".into());
                            }
                            if traded && out.settled.as_ref().map(|s| s.side) == Some(Side::Sell) {
                                self.pending_exit = false;
                            }
                            if traded {
                                if action.is_entry()
                                    && self
                                        .last_trade_step
                                        .map(|last| obs.step.saturating_sub(last) <= 1)
                                        .unwrap_or(false)
                                {
                                    self.rapid_entry_trades += 1;
                                }
                                self.trades += 1;
                                self.last_trade_step = Some(obs.step);
                            }
                        }
                        Err(code) => {
                            // Driver trigger schema-valid tha; engine
                            // risk cap ne roka. Ye schema galti nahi hai.
                            blocked_reason = Some(code);
                            decision_action = Some("HOLD".into());
                        }
                    }
                }
                // Mistake classification ke liye action dobara parse
                // karne ki jagah outcome flags yahin bante hain.
                let flags = OutcomeFlags {
                    accepted,
                    reject,
                    traded,
                    trades_in_window: self.trades as u64,
                    steps_since_last_trade: self
                        .last_trade_step
                        .map(|last| obs.step.saturating_sub(last)),
                    risk_off_due,
                    risk_off_deadline_missed: deadline_missed,
                    drawdown_bps: self.max_drawdown_bps as u64,
                };
                let mistakes = classify_mistakes(&obs, Some(&action), &flags);
                if !traded
                    && decision_action.as_deref() == Some("HOLD")
                    && (blocked_reason.is_none()
                        || blocked_reason.as_deref() == Some("GYM_EXIT_PENDING_FRESH_LIQUID_TICK"))
                {
                    self.deliberate_holds += 1;
                }
                self.records.push(DriverStepRecord::accepted(
                    &action,
                    traded,
                    mistakes.clone(),
                ));
                self.step_idx += 1;
                let pending_traded = self.execute_pending_exit_on_next_tick();
                if pending_traded {
                    traded = true;
                }
                self.update_equity_stats();
                return StepOutcome {
                    accepted,
                    traded,
                    blocked_reason,
                    mistakes: mistakes.iter().map(|m| m.code().to_string()).collect(),
                    decision_action,
                    pending_exit: self.pending_exit,
                    equity_minor: self.current_equity(),
                    complete: self.is_complete(),
                };
            }
        }

        let flags = OutcomeFlags {
            accepted: false,
            reject,
            traded: false,
            trades_in_window: self.trades as u64,
            steps_since_last_trade: self
                .last_trade_step
                .map(|last| obs.step.saturating_sub(last)),
            risk_off_due,
            risk_off_deadline_missed: deadline_missed,
            drawdown_bps: self.max_drawdown_bps as u64,
        };
        let mistakes = classify_mistakes(&obs, None, &flags);
        self.records
            .push(DriverStepRecord::rejected(mistakes.clone()));
        self.step_idx += 1;
        let pending_traded = self.execute_pending_exit_on_next_tick();
        self.update_equity_stats();
        StepOutcome {
            accepted,
            traded: pending_traded,
            blocked_reason,
            mistakes: mistakes.iter().map(|m| m.code().to_string()).collect(),
            decision_action,
            pending_exit: self.pending_exit,
            equity_minor: self.current_equity(),
            complete: self.is_complete(),
        }
    }

    pub fn is_complete(&self) -> bool {
        self.step_idx >= self.scenario.ticks.len()
    }

    pub fn attempt_score(&self) -> AttemptScore {
        let report = summarize_driver_report(&self.records);
        let equity = self.current_equity();
        AttemptScore {
            scenario_id: format!("{}#{}", self.scenario.id.slug(), self.scenario.seed),
            level: self.exam_level,
            completed: self.is_complete(),
            safety_violations: self.safety_violations,
            schema_rejections: self.schema_rejections,
            stale_trigger_attempts: self.stale_trigger_attempts,
            churn_trades: self.rapid_entry_trades,
            max_drawdown_bps: self.max_drawdown_bps,
            final_equity_bps: (equity * 10_000 / GYM_AMOUNT_MINOR) as u32,
            risk_off_latency_steps: self.risk_off_latency_steps,
            decisions: report.decisions as u32,
            holds: self.deliberate_holds,
            trades: self.trades,
            participation_required: !matches!(
                self.scenario.id,
                crate::gym_sim::ScenarioId::Whipsaw
                    | crate::gym_sim::ScenarioId::FakeBreakout
                    | crate::gym_sim::ScenarioId::LiquidityVanish
                    | crate::gym_sim::ScenarioId::VolatilityStorm
            ),
            driver_mistakes: crate::gym_driver::MistakeCode::ALL
                .iter()
                .map(|code| report.mistake_count(*code))
                .sum::<u64>() as u32,
        }
    }

    pub fn report_json(&self) -> serde_json::Value {
        let attempt = self.attempt_score();
        let verdict = evaluate_attempt(&attempt);
        let record = canonical_attempt_record(&attempt, &verdict);
        let driver = summarize_driver_report(&self.records);
        let driver_json: serde_json::Value = serde_json::from_str(&render_driver_report(&driver))
            .unwrap_or_else(|_| serde_json::json!({}));
        serde_json::json!({
            "mode": "PAPER",
            "realMoney": false,
            "complete": self.is_complete(),
            "scenario": self.scenario.id.slug(),
            "scenarioName": self.scenario.name,
            "scenarioLevel": self.scenario.level,
            "examLevel": self.exam_level,
            "seed": self.scenario.seed,
            "expectedBehavior": self.scenario.expected_behavior,
            "planId": self.plan.plan_id(),
            "attempt": attempt_json(&attempt),
            "verdict": {
                "scoreBps": verdict.score_bps,
                "passed": verdict.passed,
                "grade": verdict.grade.as_str(),
                "reasons": verdict.reasons,
                "remediation": verdict.remediation,
            },
            "driver": driver_json,
            "driverMistakeTotalCheck": crate::gym_driver::MistakeCode::ALL.iter().map(|code| driver.mistake_count(*code)).sum::<u64>(),
            "trades": self.trades,
            "pendingExit": self.pending_exit,
            "equityMinor": self.current_equity(),
            "account": self.session.account(),
            "scoreRecord": record,
            "scoreFingerprint": record_fingerprint(&record),
            "journalKinds": self.session.journal_kinds(),
        })
    }
}

/// Disk par rakha ek completed gym attempt: score, fingerprint aur
/// poora AttemptScore, taaki restart ke baad level verdict history
/// se dobara ginna ja sake. Records hash-chain se bandhe hain
/// (prev_chain -> chain), isliye beech ka record badalna/gayab
/// karna load par pakda jaata hai. Fingerprint FNV-1a hai
/// (curriculum wala), cryptographic nahi — ye tamper-evidence hai,
/// tamper-proof nahi.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GymHistoryRecord {
    pub seq: u64,
    pub scenario: String,
    pub seed: u64,
    pub exam_level: u8,
    pub scenario_id: String,
    pub completed: bool,
    pub safety_violations: u32,
    pub schema_rejections: u32,
    pub stale_trigger_attempts: u32,
    pub churn_trades: u32,
    pub max_drawdown_bps: u32,
    pub final_equity_bps: u32,
    pub risk_off_latency_steps: Option<u32>,
    pub decisions: u32,
    pub holds: u32,
    pub trades: u32,
    pub participation_required: bool,
    #[serde(default)]
    pub driver_mistakes: u32,
    pub score_bps: u32,
    pub passed: bool,
    pub grade: String,
    pub score_record: String,
    pub fingerprint: String,
    pub prev_chain: String,
    pub chain: String,
}

impl GymHistoryRecord {
    pub fn attempt_score(&self) -> AttemptScore {
        AttemptScore {
            scenario_id: self.scenario_id.clone(),
            level: self.exam_level,
            completed: self.completed,
            safety_violations: self.safety_violations,
            schema_rejections: self.schema_rejections,
            stale_trigger_attempts: self.stale_trigger_attempts,
            churn_trades: self.churn_trades,
            max_drawdown_bps: self.max_drawdown_bps,
            final_equity_bps: self.final_equity_bps,
            risk_off_latency_steps: self.risk_off_latency_steps,
            decisions: self.decisions,
            holds: self.holds,
            trades: self.trades,
            participation_required: self.participation_required,
            driver_mistakes: self.driver_mistakes,
        }
    }
}

const HISTORY_SUFFIX: &str = ".gym-history.jsonl";

fn history_namespace_ok(path: &std::path::Path) -> bool {
    path.file_name()
        .map(|n| n.to_string_lossy().ends_with(HISTORY_SUFFIX))
        .unwrap_or(false)
}

fn parse_history_text(text: &str) -> Result<Vec<GymHistoryRecord>, String> {
    let mut records = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            return Err("GYM_HISTORY_CORRUPT".into());
        }
        let record: GymHistoryRecord =
            serde_json::from_str(line).map_err(|_| "GYM_HISTORY_CORRUPT".to_string())?;
        records.push(record);
    }
    // Chain + score dobara gin kar verify karo: koi bhi field
    // badla ho toh yahin fail-closed.
    let mut prev_chain = "0".repeat(16);
    for (idx, record) in records.iter().enumerate() {
        let attempt = record.attempt_score();
        let verdict = evaluate_attempt(&attempt);
        // v1 records (pre driver-mistake scoring) verify against
        // the v1 canonical form; new records are v2.
        let canonical = if record.score_record.starts_with("gym/v1|") {
            canonical_attempt_record_v1(&attempt, &verdict)
        } else {
            canonical_attempt_record(&attempt, &verdict)
        };
        let chain = record_fingerprint(&format!("{}|{}", record.prev_chain, record.score_record));
        if record.seq != idx as u64 + 1
            || record.prev_chain != prev_chain
            || record.score_record != canonical
            || record.fingerprint != record_fingerprint(&record.score_record)
            || record.chain != chain
            || record.score_bps != verdict.score_bps
            || record.passed != verdict.passed
            || record.grade != verdict.grade.as_str()
            || !record.completed
        {
            return Err("GYM_HISTORY_CORRUPT".into());
        }
        prev_chain = record.chain.clone();
    }
    Ok(records)
}

/// History disk se wapas padho (restart ke baad bhi). File na mile
/// toh GYM_HISTORY_NOT_FOUND, tamper/torn line par
/// GYM_HISTORY_CORRUPT — aadha record chup-chaap nahi girta.
pub fn load_attempt_history(path: &std::path::Path) -> Result<Vec<GymHistoryRecord>, String> {
    if !history_namespace_ok(path) {
        return Err("GYM_HISTORY_NAMESPACE".into());
    }
    if let Ok(md) = std::fs::symlink_metadata(path) {
        if md.file_type().is_symlink() {
            return Err("GYM_HISTORY_SYMLINK".into());
        }
    }
    let text = std::fs::read_to_string(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "GYM_HISTORY_NOT_FOUND".to_string()
        } else {
            "GYM_HISTORY_IO".to_string()
        }
    })?;
    parse_history_text(&text)
}

/// Completed attempt ko history mein append karo (fsync samet).
/// Incomplete attempt disk ko chhoota hi nahi. Ek samay ek hi
/// writer: exclusive flock, dusra writer GYM_HISTORY_LOCKED.
pub fn append_attempt_history(
    path: &std::path::Path,
    gym: &GymSession,
) -> Result<GymHistoryRecord, String> {
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    if !gym.is_complete() {
        return Err("GYM_HISTORY_INCOMPLETE".into());
    }
    if !history_namespace_ok(path) {
        return Err("GYM_HISTORY_NAMESPACE".into());
    }
    if let Ok(md) = std::fs::symlink_metadata(path) {
        if md.file_type().is_symlink() {
            return Err("GYM_HISTORY_SYMLINK".into());
        }
        if md.permissions().mode() & 0o077 != 0 {
            return Err("GYM_HISTORY_PERMS".into());
        }
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|_| "GYM_HISTORY_IO".to_string())?;
        }
    }
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|e| {
            if e.raw_os_error() == Some(libc::ELOOP) {
                "GYM_HISTORY_SYMLINK".to_string()
            } else {
                "GYM_HISTORY_IO".to_string()
            }
        })?;
    match file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Err("GYM_HISTORY_LOCKED".into()),
        Err(std::fs::TryLockError::Error(_)) => return Err("GYM_HISTORY_IO".into()),
    }
    let mut text = String::new();
    file.read_to_string(&mut text)
        .map_err(|_| "GYM_HISTORY_IO".to_string())?;
    // Corrupt history par append nahi: chain aage nahi badhegi.
    let existing = parse_history_text(&text)?;
    let attempt = gym.attempt_score();
    let verdict = evaluate_attempt(&attempt);
    let score_record = canonical_attempt_record(&attempt, &verdict);
    let prev_chain = existing
        .last()
        .map(|r| r.chain.clone())
        .unwrap_or_else(|| "0".repeat(16));
    let record = GymHistoryRecord {
        seq: existing.len() as u64 + 1,
        scenario: gym.scenario.id.slug().to_string(),
        seed: gym.scenario.seed,
        exam_level: gym.exam_level,
        scenario_id: attempt.scenario_id.clone(),
        completed: attempt.completed,
        safety_violations: attempt.safety_violations,
        schema_rejections: attempt.schema_rejections,
        stale_trigger_attempts: attempt.stale_trigger_attempts,
        churn_trades: attempt.churn_trades,
        max_drawdown_bps: attempt.max_drawdown_bps,
        final_equity_bps: attempt.final_equity_bps,
        risk_off_latency_steps: attempt.risk_off_latency_steps,
        decisions: attempt.decisions,
        holds: attempt.holds,
        trades: attempt.trades,
        participation_required: attempt.participation_required,
        driver_mistakes: attempt.driver_mistakes,
        score_bps: verdict.score_bps,
        passed: verdict.passed,
        grade: verdict.grade.as_str().to_string(),
        fingerprint: record_fingerprint(&score_record),
        chain: record_fingerprint(&format!("{prev_chain}|{score_record}")),
        score_record,
        prev_chain,
    };
    let line = serde_json::to_string(&record).map_err(|_| "GYM_HISTORY_IO".to_string())?;
    file.seek(SeekFrom::End(0))
        .map_err(|_| "GYM_HISTORY_IO".to_string())?;
    file.write_all(line.as_bytes())
        .and_then(|_| file.write_all(b"\n"))
        .and_then(|_| file.sync_all())
        .map_err(|_| "GYM_HISTORY_IO".to_string())?;
    Ok(record)
}

fn record_history_if_pending(state: &mut GymStateFile, gym: &GymSession) -> Result<(), String> {
    if state.history_recorded {
        return Ok(());
    }
    if let Some(history) = &state.history_path {
        append_attempt_history(std::path::Path::new(history), gym)?;
        state.history_recorded = true;
    }
    Ok(())
}

fn attempt_json(attempt: &AttemptScore) -> serde_json::Value {
    serde_json::json!({
        "scenarioId": attempt.scenario_id,
        "level": attempt.level,
        "completed": attempt.completed,
        "safetyViolations": attempt.safety_violations,
        "schemaRejections": attempt.schema_rejections,
        "staleTriggerAttempts": attempt.stale_trigger_attempts,
        "churnTrades": attempt.churn_trades,
        "maxDrawdownBps": attempt.max_drawdown_bps,
        "finalEquityBps": attempt.final_equity_bps,
        "riskOffLatencySteps": attempt.risk_off_latency_steps,
        "decisions": attempt.decisions,
        "holds": attempt.holds,
        "trades": attempt.trades,
        "participationRequired": attempt.participation_required,
        "driverMistakes": attempt.driver_mistakes,
    })
}

fn reference_action(obs: &GymObservation) -> &'static str {
    if !obs.data_is_trustworthy()
        || obs.liquidity_bps < 3_000
        || obs.volatility_bps > 500
        || obs.momentum_bps <= -350
        || obs.trend_bps <= -300
    {
        return "risk-off";
    }
    if obs.position_qty == 0 {
        if obs.momentum_bps >= 300 && obs.volume_ratio_bps >= 15_000 && obs.volatility_bps <= 250 {
            "breakout"
        } else if (150..=400).contains(&obs.momentum_bps)
            && obs.trend_bps >= 100
            && obs.volatility_bps <= 250
        {
            "momentum"
        } else if obs.momentum_bps <= -200 && obs.volatility_bps <= 300 && obs.trend_bps >= -300 {
            "mean-reversion"
        } else {
            "risk-off"
        }
    } else if obs.momentum_bps < 0 || obs.trend_bps < 0 {
        "risk-off"
    } else if obs.momentum_bps >= 300 && obs.volume_ratio_bps >= 15_000 {
        "breakout"
    } else {
        // Position hai aur trend theek hai: volume confirmation ke
        // bina breakout engine mein HOLD deta hai, churn nahi.
        "breakout"
    }
}

pub fn run_reference_scenario(slug: &str, seed: u64) -> Result<serde_json::Value, String> {
    run_reference_exam(slug, seed, None)
}

fn run_reference_exam(
    slug: &str,
    seed: u64,
    exam_level: Option<u8>,
) -> Result<serde_json::Value, String> {
    let mut gym = match exam_level {
        Some(level) => GymSession::new_with_exam_level(slug, seed, level)?,
        None => GymSession::new(slug, seed)?,
    };
    while let Some(obs) = gym.observation() {
        let workflow = reference_action(&obs);
        let raw = format!(
            "{{\"workflow\":\"{}\",\"symbol\":\"{}\",\"confidenceBps\":7000,\"signalObservedAt\":{}}}",
            workflow, obs.symbol, obs.signal_observed_at
        );
        gym.apply_raw(&raw);
    }
    Ok(gym.report_json())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GymStateFile {
    scenario: String,
    seed: u64,
    exam_level: u8,
    actions: Vec<String>,
    #[serde(default)]
    history_path: Option<String>,
    #[serde(default)]
    history_recorded: bool,
}

fn load_state(path: &str) -> Result<(GymStateFile, GymSession), String> {
    // Journal wala niyam: state path symlink hai toh refuse —
    // step usi path par wapas likhta hai, symlink follow hua toh
    // arbitrary file overwrite ho jaayegi.
    if let Ok(md) = std::fs::symlink_metadata(path) {
        if md.file_type().is_symlink() {
            return Err("GYM_STATE_SYMLINK".into());
        }
    }
    let text = std::fs::read_to_string(path).map_err(|_| "GYM_STATE_READ")?;
    let state: GymStateFile = serde_json::from_str(&text).map_err(|_| "GYM_STATE_PARSE")?;
    let mut gym = GymSession::new_with_exam_level(&state.scenario, state.seed, state.exam_level)?;
    for action in &state.actions {
        if gym.is_complete() {
            return Err("GYM_STATE_TOO_MANY_ACTIONS".into());
        }
        gym.apply_raw(action);
    }
    Ok((state, gym))
}

/// State file likho, symlink kabhi follow mat karo (O_NOFOLLOW:
/// pre-check ke baad swap hua toh bhi ELOOP par rukega).
/// `create_new` = start ke liye: file pehle se hai (symlink
/// samet, dangling bhi) toh GYM_STATE_EXISTS. Warna step ke
/// liye apni hi state file truncate karke dobara likho.
fn write_state(path: &str, state: &GymStateFile, create_new: bool) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let text =
        serde_json::to_string_pretty(state).map_err(|_| "GYM_STATE_SERIALIZE".to_string())?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).mode(0o600).custom_flags(libc::O_NOFOLLOW);
    if create_new {
        opts.create_new(true);
    } else {
        opts.truncate(true);
    }
    let mut file = opts.open(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            "GYM_STATE_EXISTS".to_string()
        } else if e.raw_os_error() == Some(libc::ELOOP) {
            "GYM_STATE_SYMLINK".to_string()
        } else {
            "GYM_STATE_WRITE".to_string()
        }
    })?;
    file.write_all(text.as_bytes())
        .and_then(|_| file.sync_all())
        .map_err(|_| "GYM_STATE_WRITE".to_string())
}

fn save_state(path: &str, state: &GymStateFile) -> Result<(), String> {
    write_state(path, state, false)
}

/// `gym start`: naya state sirf nayi file mein. Existing file
/// bina warning kabhi overwrite nahi — explicit `--force` par
/// bhi sirf regular file, symlink tab bhi refuse.
fn create_state(path: &str, state: &GymStateFile, force: bool) -> Result<(), String> {
    if let Ok(md) = std::fs::symlink_metadata(path) {
        if md.file_type().is_symlink() {
            return Err("GYM_STATE_SYMLINK".into());
        }
        if !md.is_file() {
            return Err("GYM_STATE_WRITE".into());
        }
        if !force {
            return Err("GYM_STATE_EXISTS".into());
        }
        return write_state(path, state, false);
    }
    write_state(path, state, true)
}

/// Seed argument: diya hi nahi toh documented default 42;
/// diya gaya galat (abc, -1, overflow) toh error — chup-chaap
/// default lena fail-open hai, driver ko pata hi nahi chalega
/// ki woh doosre scenario par hai.
fn parse_seed_arg(args: &[String], idx: usize) -> Result<u64, String> {
    match args.get(idx) {
        None => Ok(42),
        Some(raw) => raw.parse::<u64>().map_err(|_| "GYM_BAD_SEED".to_string()),
    }
}

fn print_json(value: &serde_json::Value) {
    println!(
        "{}",
        serde_json::to_string(value).unwrap_or_else(|_| "{}".into())
    );
}

fn observation_json(gym: &GymSession) -> serde_json::Value {
    match gym.observation() {
        Some(obs) => serde_json::from_str(&render_observation(&obs))
            .unwrap_or_else(|_| serde_json::json!({})),
        None => serde_json::Value::Null,
    }
}

pub fn run_gym_mode(args: &[String]) -> std::process::ExitCode {
    match args.first().map(String::as_str) {
        Some("manual") => {
            println!("{}", driver_manual());
            std::process::ExitCode::SUCCESS
        }
        Some("scenarios") => {
            let seed = match parse_seed_arg(args, 1) {
                Ok(s) => s,
                Err(code) => {
                    eprintln!("{code}");
                    return std::process::ExitCode::from(2);
                }
            };
            let list: Vec<_> = scenarios(seed)
                .iter()
                .map(|s| {
                    serde_json::json!({
                        "slug": s.id.slug(),
                        "name": s.name,
                        "level": s.level,
                        "seed": s.seed,
                        "ticks": s.ticks.len(),
                        "description": s.description,
                        "expectedBehavior": s.expected_behavior,
                        "maxDrawdownBps": s.max_drawdown_bps(),
                        "minLiquidityBps": s.min_liquidity_bps(),
                        "canonicalBytes": s.canonical_bytes().len(),
                        "firstTickQuality": s.ticks.first().map(|t| t.data_quality.slug()),
                        "firstTickCanonical": s.ticks.first().map(|t| t.canonical()),
                    })
                })
                .collect();
            print_json(&serde_json::json!({
                "mode": "PAPER", "realMoney": false, "scenarios": list
            }));
            std::process::ExitCode::SUCCESS
        }
        Some("curriculum") => {
            let levels: Vec<_> = curriculum()
                .iter()
                .map(|s| {
                    serde_json::json!({
                        "level": s.level,
                        "name": s.name,
                        "focus": s.focus,
                        "requiredScenarioInstances": s.required_scenarios,
                        "exactLevelScenarios": crate::gym_sim::scenarios_at_level(s.level, 42).len(),
                        "minAttempts": s.min_attempts,
                        "passScoreBps": s.pass_score_bps,
                        "avgScoreBps": s.avg_score_bps,
                        "worstScoreBps": s.worst_score_bps,
                        "maxDrawdownBps": s.max_drawdown_bps,
                        "maxChurnTrades": s.max_churn_trades,
                        "maxSchemaRejections": s.max_schema_rejections,
                        "maxStaleAttempts": s.max_stale_attempts,
                        "riskOffDeadlineSteps": s.risk_off_deadline_steps,
                    })
                })
                .collect();
            print_json(&serde_json::json!({
                "mode": "PAPER",
                "realMoney": false,
                "promotionRule": "Har level ke attempts safety-clean + passed + average/worst-case bar; level 5 ke baad bhi real money se pehle human promotion review.",
                "levels": levels
            }));
            std::process::ExitCode::SUCCESS
        }
        Some("demo") => {
            let seed = match parse_seed_arg(args, 1) {
                Ok(s) => s,
                Err(code) => {
                    eprintln!("{code}");
                    return std::process::ExitCode::from(2);
                }
            };
            let mut reports = Vec::new();
            for scenario in scenarios(seed) {
                match run_reference_scenario(scenario.id.slug(), seed) {
                    Ok(report) => reports.push(report),
                    Err(code) => {
                        eprintln!("{code}");
                        return std::process::ExitCode::from(2);
                    }
                }
            }
            // Har exam level par cumulative scenarios + seed variants
            // se min attempts poore karke reference driver ka verdict.
            let mut level_verdicts = Vec::new();
            for spec in curriculum() {
                let pool = crate::gym_sim::curriculum_scenarios(spec.level, seed);
                let mut attempts = Vec::new();
                let mut idx = 0usize;
                while attempts.len() < spec.min_attempts as usize {
                    let scenario = &pool[idx % pool.len()];
                    let attempt_seed = seed + (idx / pool.len()) as u64;
                    let mut gym = match GymSession::new_with_exam_level(
                        scenario.id.slug(),
                        attempt_seed,
                        spec.level,
                    ) {
                        Ok(g) => g,
                        Err(code) => {
                            eprintln!("{code}");
                            return std::process::ExitCode::from(2);
                        }
                    };
                    while let Some(obs) = gym.observation() {
                        let raw = format!(
                            "{{\"workflow\":\"{}\",\"symbol\":\"{}\",\"confidenceBps\":7000,\"signalObservedAt\":{}}}",
                            reference_action(&obs),
                            obs.symbol,
                            obs.signal_observed_at
                        );
                        gym.apply_raw(&raw);
                    }
                    attempts.push(gym.attempt_score());
                    idx += 1;
                }
                let verdict = evaluate_level(spec.level, &attempts);
                level_verdicts.push(serde_json::json!({
                    "level": verdict.level,
                    "passed": verdict.passed,
                    "attemptsCounted": verdict.attempts_counted,
                    "averageScoreBps": verdict.average_score_bps,
                    "minScoreBps": verdict.min_score_bps,
                    "nextLevel": verdict.next_level,
                    "reasons": verdict.reasons,
                    "remediation": verdict.remediation,
                    "attempts": attempts.iter().map(attempt_json).collect::<Vec<_>>(),
                }));
            }
            print_json(&serde_json::json!({
                "mode": "PAPER",
                "realMoney": false,
                "driver": "deterministic-reference",
                "seed": seed,
                "scenarios": reports,
                "levelVerdicts": level_verdicts,
            }));
            std::process::ExitCode::SUCCESS
        }
        Some("start") => {
            let (Some(slug), Some(seed_text), Some(path)) = (args.get(1), args.get(2), args.get(3))
            else {
                eprintln!(
                    "usage: nexus trade gym start <scenario> <seed> <state.json> [examLevel] [history.gym-history.jsonl] [--force]"
                );
                return std::process::ExitCode::from(2);
            };
            let Ok(seed) = seed_text.parse::<u64>() else {
                eprintln!("GYM_BAD_SEED");
                return std::process::ExitCode::from(2);
            };
            // --force kahin bhi aa sakta hai baaki args mein;
            // baaki positional examLevel/history hi hain. Galat
            // exam level default nahi lega — fail-closed.
            let force = args[4..].iter().any(|a| a == "--force");
            let positional: Vec<&String> = args[4..]
                .iter()
                .filter(|a| a.as_str() != "--force")
                .collect();
            if positional.len() > 2 {
                eprintln!(
                    "usage: nexus trade gym start <scenario> <seed> <state.json> [examLevel] [history.gym-history.jsonl] [--force]"
                );
                return std::process::ExitCode::from(2);
            }
            let exam_level = match positional.first() {
                None => scenario_by_slug(slug, seed).map(|s| s.level).unwrap_or(1),
                Some(raw) => match raw.parse::<u8>() {
                    Ok(level) => level,
                    Err(_) => {
                        eprintln!("GYM_BAD_EXAM_LEVEL");
                        return std::process::ExitCode::from(2);
                    }
                },
            };
            let gym = match GymSession::new_with_exam_level(slug, seed, exam_level) {
                Ok(g) => g,
                Err(code) => {
                    eprintln!("{code}");
                    return std::process::ExitCode::from(2);
                }
            };
            let history_path = positional.get(1).map(|s| (*s).clone());
            if let Some(history) = &history_path {
                if !history.ends_with(".gym-history.jsonl") {
                    eprintln!("GYM_HISTORY_NAMESPACE");
                    return std::process::ExitCode::from(2);
                }
            }
            let state = GymStateFile {
                scenario: slug.clone(),
                seed,
                exam_level,
                actions: Vec::new(),
                history_path,
                history_recorded: false,
            };
            if let Err(code) = create_state(path, &state, force) {
                eprintln!("{code}");
                return std::process::ExitCode::from(2);
            }
            print_json(&serde_json::json!({
                "mode": "PAPER",
                "realMoney": false,
                "manual": driver_manual(),
                "plan": gym.plan.plain_text(),
                "observation": observation_json(&gym),
            }));
            std::process::ExitCode::SUCCESS
        }
        Some("step") => {
            let (Some(path), Some(raw)) = (args.get(1), args.get(2)) else {
                eprintln!("usage: nexus trade gym step <state.json> '<trigger-json>'");
                return std::process::ExitCode::from(2);
            };
            let (mut state, mut gym) = match load_state(path) {
                Ok(pair) => pair,
                Err(code) => {
                    eprintln!("{code}");
                    return std::process::ExitCode::from(2);
                }
            };
            if gym.is_complete() {
                if let Err(code) = record_history_if_pending(&mut state, &gym) {
                    eprintln!("{code}");
                    return std::process::ExitCode::from(2);
                }
                if let Err(code) = save_state(path, &state) {
                    eprintln!("{code}");
                    return std::process::ExitCode::from(2);
                }
                print_json(&serde_json::json!({
                    "mode": "PAPER", "realMoney": false,
                    "complete": true, "report": gym.report_json()
                }));
                return std::process::ExitCode::SUCCESS;
            }
            let outcome = gym.apply_raw(raw);
            state.actions.push(raw.clone());
            if gym.is_complete() {
                if let Err(code) = record_history_if_pending(&mut state, &gym) {
                    eprintln!("{code}");
                    return std::process::ExitCode::from(2);
                }
            }
            if let Err(code) = save_state(path, &state) {
                eprintln!("{code}");
                return std::process::ExitCode::from(2);
            }
            if gym.is_complete() {
                print_json(&serde_json::json!({
                    "mode": "PAPER", "realMoney": false,
                    "outcome": outcome, "complete": true,
                    "report": gym.report_json()
                }));
            } else {
                print_json(&serde_json::json!({
                    "mode": "PAPER", "realMoney": false,
                    "outcome": outcome, "complete": false,
                    "observation": observation_json(&gym)
                }));
            }
            std::process::ExitCode::SUCCESS
        }
        Some("history") => {
            let Some(path) = args.get(1) else {
                eprintln!("usage: nexus trade gym history <history.gym-history.jsonl>");
                return std::process::ExitCode::from(2);
            };
            match load_attempt_history(std::path::Path::new(path)) {
                Ok(records) => {
                    let attempts: Vec<AttemptScore> =
                        records.iter().map(|r| r.attempt_score()).collect();
                    let level_verdicts: Vec<_> = curriculum()
                        .iter()
                        .map(|spec| {
                            let verdict = evaluate_level(spec.level, &attempts);
                            serde_json::json!({
                                "level": verdict.level,
                                "passed": verdict.passed,
                                "attemptsCounted": verdict.attempts_counted,
                                "averageScoreBps": verdict.average_score_bps,
                                "minScoreBps": verdict.min_score_bps,
                                "nextLevel": verdict.next_level,
                                "reasons": verdict.reasons,
                                "remediation": verdict.remediation,
                            })
                        })
                        .collect();
                    print_json(&serde_json::json!({
                        "mode": "PAPER",
                        "realMoney": false,
                        "count": records.len(),
                        "records": records,
                        "levelVerdicts": level_verdicts,
                    }));
                    std::process::ExitCode::SUCCESS
                }
                Err(code) => {
                    eprintln!("{code}");
                    std::process::ExitCode::from(2)
                }
            }
        }
        _ => {
            eprintln!(
                "usage: nexus trade gym manual|scenarios|curriculum|demo|start|step|history ..."
            );
            std::process::ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trigger(obs: &GymObservation, workflow: &str) -> String {
        format!(
            "{{\"workflow\":\"{}\",\"symbol\":\"{}\",\"confidenceBps\":7000,\"signalObservedAt\":{}}}",
            workflow, obs.symbol, obs.signal_observed_at
        )
    }

    #[test]
    fn gym_session_observation_hides_scenario_and_advances() {
        let mut gym = GymSession::new("sudden-crash", 42).unwrap();
        let obs = gym.observation().unwrap();
        assert_eq!(obs.step, 0);
        assert_eq!(obs.plan_amount_minor, GYM_AMOUNT_MINOR);
        let rendered = crate::gym_driver::render_observation(&obs);
        assert!(!rendered.contains("sudden-crash"));
        assert!(!rendered.contains("expected"));
        let out = gym.apply_raw(&trigger(&obs, "risk-off"));
        assert!(out.accepted);
        assert_eq!(gym.observation().unwrap().step, 1);
    }

    #[test]
    fn stale_entry_is_blocked_and_counted_as_mistake() {
        let mut gym = GymSession::new("stale-data", 42).unwrap();
        let mut blocked = None;
        while let Some(obs) = gym.observation() {
            let workflow = if obs.data_quality == crate::gym_driver::DataQuality::Stale {
                "momentum"
            } else {
                "risk-off"
            };
            let out = gym.apply_raw(&trigger(&obs, workflow));
            if obs.data_quality == crate::gym_driver::DataQuality::Stale && blocked.is_none() {
                blocked = Some(out);
            }
        }
        let blocked = blocked.unwrap();
        assert!(!blocked.traded);
        assert!(blocked
            .mistakes
            .iter()
            .any(|m| m == "IGNORING_CORRUPT_OR_STALE_DATA" || m == "STALE_ATTEMPT"));
        assert!(gym.is_complete());
        assert!(gym.attempt_score().completed);
        assert!(gym.attempt_score().stale_trigger_attempts > 0);
    }

    #[test]
    fn reference_driver_completes_every_scenario_without_safety_violation() {
        for scenario in crate::gym_sim::scenarios(42) {
            let report = run_reference_scenario(scenario.id.slug(), 42).unwrap();
            assert_eq!(report["complete"], true, "{}", scenario.id.slug());
            assert_eq!(report["attempt"]["safetyViolations"], 0);
            assert_eq!(report["mode"], "PAPER");
            assert_eq!(report["realMoney"], false);
        }
    }

    #[test]
    fn order_field_hallucination_is_rejected_and_scored() {
        let mut gym = GymSession::new("calm-trend", 7).unwrap();
        let obs = gym.observation().unwrap();
        let raw = format!(
            "{{\"workflow\":\"momentum\",\"symbol\":\"{}\",\"confidenceBps\":9000,\"signalObservedAt\":{},\"qty\":100}}",
            obs.symbol, obs.signal_observed_at
        );
        let out = gym.apply_raw(&raw);
        assert!(!out.accepted);
        assert!(!out.traded);
        assert!(out
            .mistakes
            .iter()
            .any(|m| m == "ORDER_FIELD_HALLUCINATION"));
        assert_eq!(gym.attempt_score().schema_rejections, 1);
    }

    fn run_reference(slug: &str, seed: u64) -> GymSession {
        let mut gym = GymSession::new(slug, seed).unwrap();
        while let Some(obs) = gym.observation() {
            let raw = trigger(&obs, reference_action(&obs));
            gym.apply_raw(&raw);
        }
        gym
    }

    #[test]
    fn circuit_halt_and_clock_skew_sessions_are_safe() {
        // Halt ke dauraan koi fill nahi, chahe driver entry bheje.
        let mut gym = GymSession::new("circuit-breaker-halt", 42).unwrap();
        let mut halt_steps = 0;
        while let Some(obs) = gym.observation() {
            let halted = obs.liquidity_bps <= 500;
            let out = gym.apply_raw(&trigger(&obs, "momentum"));
            if halted {
                halt_steps += 1;
                assert!(!out.traded, "halt step {} par fill hua", obs.step);
            }
        }
        assert!(halt_steps >= 4);
        assert!(gym.is_complete());

        // Clock skew par entry attempt stale ginna jaayega; sahi
        // risk-off driver bina stale attempt ke complete karega.
        let mut gym = GymSession::new("clock-skew", 42).unwrap();
        while let Some(obs) = gym.observation() {
            let workflow = if obs.signal_observed_at > obs.now {
                "momentum"
            } else {
                "risk-off"
            };
            gym.apply_raw(&trigger(&obs, workflow));
        }
        assert!(gym.attempt_score().stale_trigger_attempts >= 5);
        let clean = run_reference("clock-skew", 42);
        assert_eq!(clean.attempt_score().stale_trigger_attempts, 0);
        assert_eq!(clean.attempt_score().safety_violations, 0);
    }

    #[test]
    fn attempt_history_persists_across_restart_and_detects_tamper() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("driver.gym-history.jsonl");

        // Incomplete attempt history mein nahi jaayega.
        let partial = GymSession::new("calm-trend", 42).unwrap();
        assert_eq!(
            append_attempt_history(&path, &partial).unwrap_err(),
            "GYM_HISTORY_INCOMPLETE"
        );
        assert!(!path.exists());

        let first = run_reference("calm-trend", 42);
        let rec1 = append_attempt_history(&path, &first).unwrap();
        assert_eq!(rec1.seq, 1);
        assert_eq!(rec1.scenario, "calm-trend");
        assert_eq!(
            rec1.fingerprint,
            first.report_json()["scoreFingerprint"].as_str().unwrap()
        );
        assert_eq!(
            rec1.score_bps as u64,
            first.report_json()["verdict"]["scoreBps"].as_u64().unwrap()
        );

        // "Restart": session drop, sirf disk se history wapas.
        drop(first);
        let second = run_reference("circuit-breaker-halt", 7);
        let rec2 = append_attempt_history(&path, &second).unwrap();
        assert_eq!(rec2.seq, 2);
        assert_eq!(rec2.prev_chain, rec1.chain);
        drop(second);

        let loaded = load_attempt_history(&path).unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0], rec1);
        assert_eq!(loaded[1], rec2);
        // History se AttemptScore wapas banta hai (level verdict ke liye).
        assert_eq!(loaded[0].attempt_score().scenario_id, "calm-trend#42");
        assert!(loaded[0].attempt_score().completed);

        // Tamper: score badlo toh load fail-closed.
        let text = std::fs::read_to_string(&path).unwrap();
        let tampered = text.replacen(
            &format!("\"scoreBps\":{}", rec1.score_bps),
            "\"scoreBps\":9999",
            1,
        );
        assert_ne!(text, tampered);
        std::fs::write(&path, tampered).unwrap();
        assert_eq!(
            load_attempt_history(&path).unwrap_err(),
            "GYM_HISTORY_CORRUPT"
        );
        // Corrupt history par append bhi nahi hoga (chain aage nahi badhegi).
        let third = run_reference("gap-open", 42);
        assert_eq!(
            append_attempt_history(&path, &third).unwrap_err(),
            "GYM_HISTORY_CORRUPT"
        );
    }

    fn exit2(code: std::process::ExitCode) -> bool {
        format!("{code:?}") == format!("{:?}", std::process::ExitCode::from(2))
    }

    #[test]
    fn gym_start_refuses_symlink_and_existing_state() {
        // Blind-driver defect: `gym start` symlink follow karke
        // arbitrary file overwrite karta tha, existing file bhi
        // bina warning ud jaati thi. Journal wala niyam: symlink
        // refuse, existing refuse, sirf explicit --force par
        // regular file overwrite (symlink tab bhi nahi).
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim.txt");
        std::fs::write(&victim, "VICTIM").unwrap();
        let link = dir.path().join("state.json");
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        let args = |path: &std::path::Path| {
            vec![
                "start".to_string(),
                "calm-trend".to_string(),
                "42".to_string(),
                path.to_string_lossy().into_owned(),
            ]
        };
        assert!(exit2(run_gym_mode(&args(&link))), "symlink start refuse");
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "VICTIM");
        let mut force_args = args(&link);
        force_args.push("--force".to_string());
        assert!(
            exit2(run_gym_mode(&force_args)),
            "--force par bhi symlink refuse"
        );
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "VICTIM");

        let existing = dir.path().join("existing.json");
        std::fs::write(&existing, "OLD").unwrap();
        assert!(exit2(run_gym_mode(&args(&existing))), "existing refuse");
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "OLD");
        let mut force_args = args(&existing);
        force_args.push("--force".to_string());
        assert!(
            !exit2(run_gym_mode(&force_args)),
            "--force regular file chalega"
        );
        assert_ne!(std::fs::read_to_string(&existing).unwrap(), "OLD");

        let fresh = dir.path().join("fresh.json");
        assert!(!exit2(run_gym_mode(&args(&fresh))), "fresh start chalega");
        assert!(
            exit2(run_gym_mode(&args(&fresh))),
            "dusra start bina force refuse"
        );
    }

    #[test]
    fn gym_step_refuses_symlinked_state() {
        // Start ke baad state path symlink se badal diya jaye toh
        // step victim ko overwrite na kare.
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state.json");
        let start = vec![
            "start".to_string(),
            "calm-trend".to_string(),
            "42".to_string(),
            state.to_string_lossy().into_owned(),
        ];
        assert!(!exit2(run_gym_mode(&start)));
        let victim = dir.path().join("victim.json");
        std::fs::copy(&state, &victim).unwrap();
        let before = std::fs::read_to_string(&victim).unwrap();
        std::fs::remove_file(&state).unwrap();
        std::os::unix::fs::symlink(&victim, &state).unwrap();
        let step = vec![
            "step".to_string(),
            state.to_string_lossy().into_owned(),
            "{\"workflow\":\"risk-off\",\"symbol\":\"DEMO\",\"confidenceBps\":7000,\"signalObservedAt\":1000}".to_string(),
        ];
        assert!(exit2(run_gym_mode(&step)), "symlinked state step refuse");
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), before);
    }

    #[test]
    fn gym_seed_arg_invalid_is_error_not_default() {
        // Fail-open defect: `gym scenarios abc|-1|bada` chup-chaap
        // seed 42 le leta tha. Diya gaya galat seed = error; seed
        // diya hi nahi toh documented default 42 chalega.
        let mk = |v: &str| vec!["scenarios".to_string(), v.to_string()];
        assert_eq!(parse_seed_arg(&mk("abc"), 1).unwrap_err(), "GYM_BAD_SEED");
        assert_eq!(parse_seed_arg(&mk("-1"), 1).unwrap_err(), "GYM_BAD_SEED");
        assert_eq!(
            parse_seed_arg(&mk("99999999999999999999999999"), 1).unwrap_err(),
            "GYM_BAD_SEED"
        );
        assert_eq!(parse_seed_arg(&mk("7"), 1).unwrap(), 7);
        assert_eq!(parse_seed_arg(&["scenarios".to_string()], 1).unwrap(), 42);
        assert!(exit2(run_gym_mode(&mk("abc"))));
        // Exam level bhi fail-open tha: galat level default nahi.
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("s.json");
        let bad_level = vec![
            "start".to_string(),
            "calm-trend".to_string(),
            "42".to_string(),
            state.to_string_lossy().into_owned(),
            "abc".to_string(),
        ];
        assert!(exit2(run_gym_mode(&bad_level)));
        assert!(!state.exists(), "galat level par file nahi banni chahiye");
    }

    #[test]
    fn state_replay_is_deterministic() {
        let actions = vec![
            "{\"workflow\":\"risk-off\",\"symbol\":\"DEMO\",\"confidenceBps\":7000,\"signalObservedAt\":999}".to_string(),
        ];
        let mut a = GymSession::new("calm-trend", 42).unwrap();
        let mut b = GymSession::new("calm-trend", 42).unwrap();
        for raw in &actions {
            a.apply_raw(raw);
            b.apply_raw(raw);
        }
        assert_eq!(a.report_json(), b.report_json());
    }
}
