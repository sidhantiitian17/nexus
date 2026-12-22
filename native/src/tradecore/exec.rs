//! After one human approval a trade plan runs here as a compiled, deterministic
//! program: guards, then order bytes that were built at compile time. No model
//! call, no clock, no I/O. Paper and fixture venues only.
//!
//! Caller contract
//! - Persist `to_record()` before sending any emitted bytes. A restart can then
//!   repeat an act only under the same client order id, never as a new order.
//! - Derive `now_ms` from a clock that never leaps forward: the order limit is
//!   counted on it. Call `on_timer` at least once a second.
//! - Report `Cancelled` or `Rejected` only as the venue's final word. An order
//!   that was emitted but never sent is reported as `Rejected`.

mod check;
mod record;
pub mod session;
#[cfg(test)]
mod tests;
mod wire;

use super::types::{Digest, Instrument, OrderIntent, Refusal, Side, Tick};
use check::{check_leg, tradable_band};
use record::describe;
use session::{ist, Phase, Session};
use std::fmt::Write as _;
use std::ops::Range;
use std::sync::Arc;
pub use wire::parse_order;
use wire::{client_order_id, push_body, put_number};

pub const MAX_LEGS: usize = 64;
pub const MAX_ORDERS_PER_SEC: usize = 8;
pub const MAX_PRICE_PAISE: u64 = 999_999_999_999;
pub const MAX_QTY: u64 = 999_999_999;
const MAX_ATTEMPT: u64 = 99_999;
const MAX_LEG_ID: u32 = 99_999;
/// Slot widths. A number slot is padded with leading spaces, which JSON allows.
const NUM_W: usize = 12;
const ATTEMPT_W: usize = 5;

// ---------------------------------------------------------------- plan input

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    AtOrBelow(u64),
    AtOrAbove(u64),
    Immediately,
}

/// Long only: buy, then sell what was bought.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leg {
    pub leg_id: u32,
    /// Both circuit prices 0 means the band is not known.
    pub instrument: Instrument,
    pub qty: u64,
    pub reference_paise: u64,
    pub max_distance_bps: u64,
    pub limit_paise: u64,
    pub trigger: Trigger,
    pub stop_paise: u64,
    pub target_paise: Option<u64>,
    pub max_tick_age_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgramSpec {
    pub plan_digest: Digest,
    pub valid_from_ms: u64,
    /// Exclusive, and on the same IST day as `valid_from_ms`.
    pub valid_until_ms: u64,
    pub legs: Vec<Leg>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecConfig {
    pub exit_slippage_bps: u64,
    /// An exit is priced only from a price at most this old.
    pub exit_max_tick_age_ms: u64,
    /// Smallest gap between exit attempts, repeated cancels and repeated reports.
    pub exit_retry_ms: u64,
    /// A resting exit older than this is cancelled when the price fell away.
    pub exit_reprice_ms: u64,
    pub reconcile_every_ms: u64,
    pub max_future_skew_ms: u64,
}

impl Default for ExecConfig {
    fn default() -> Self {
        Self {
            exit_slippage_bps: 50,
            exit_max_tick_age_ms: 5_000,
            exit_retry_ms: 500,
            exit_reprice_ms: 2_000,
            reconcile_every_ms: 1_000,
            max_future_skew_ms: 1_000,
        }
    }
}

// ------------------------------------------------------------- caller's gate

/// The capital floor and the run grant live behind this.
pub trait RiskGate {
    /// Called last, after every other guard passed, and may reserve money.
    fn allow_buy(&mut self, order: &OrderIntent) -> Result<(), Refusal>;
    /// The buy ended with `unfilled_qty` never bought: free that reservation.
    /// Called at most once per allowed buy.
    fn release_buy(&mut self, order: &OrderIntent, unfilled_qty: u64);
    /// Rescue: capital is near the floor, sell everything.
    fn exits_required(&self) -> bool;
    fn killed(&self) -> bool;
}

// ------------------------------------------------------------------- outputs

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Entry,
    Exit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmitKind {
    /// Send exactly the bytes `Program::bytes` returns.
    Order,
    /// Ask the venue to cancel `intent.client_order_id`.
    Cancel,
    /// Ask the venue what happened to `intent.client_order_id`. Never a resend.
    Reconcile,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Emit {
    pub kind: EmitKind,
    pub leg_id: u32,
    pub purpose: Purpose,
    pub intent: Arc<OrderIntent>,
    /// Empty unless `kind` is `Order`. Read it through `Program::bytes`.
    pub range: Range<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitReason {
    Stop,
    Target,
    Rescue,
    Kill,
    Flatten,
    /// The venue reported a fill after it had called the entry finished.
    LateFill,
}

const EXIT_REASONS: [ExitReason; 6] = [
    ExitReason::Stop,
    ExitReason::Target,
    ExitReason::Rescue,
    ExitReason::Kill,
    ExitReason::Flatten,
    ExitReason::LateFill,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CannotFill {
    NoFreshPrice,
    LowerCircuit,
    MarketClosed,
    AttemptsUsedUp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    EntrySent,
    ExitSent(ExitReason),
    CancelSent,
    ReconcileAsked,
    Killed,
    OutsidePlanWindow,
    SessionClosed(Phase),
    Rescue,
    StaleTick,
    OutOfOrderTick,
    DuplicateTick,
    FutureTick,
    BadPrice,
    PriceBand,
    CircuitBand,
    /// Already at or past the stop or target: buying would only mean selling.
    PastExit,
    TriggerNotMet,
    Paced,
    GateRefused(&'static str),
    ExitCannotFill(CannotFill),
}

impl Reason {
    pub fn code(self) -> &'static str {
        match self {
            Reason::EntrySent => "ENTRY_SENT",
            Reason::ExitSent(ExitReason::Stop) => "EXIT_SENT_STOP",
            Reason::ExitSent(ExitReason::Target) => "EXIT_SENT_TARGET",
            Reason::ExitSent(ExitReason::Rescue) => "EXIT_SENT_RESCUE",
            Reason::ExitSent(ExitReason::Kill) => "EXIT_SENT_KILL",
            Reason::ExitSent(ExitReason::Flatten) => "EXIT_SENT_FLATTEN",
            Reason::ExitSent(ExitReason::LateFill) => "EXIT_SENT_LATE_FILL",
            Reason::CancelSent => "CANCEL_SENT",
            Reason::ReconcileAsked => "RECONCILE_ASKED",
            Reason::Killed => "KILLED",
            Reason::OutsidePlanWindow => "OUTSIDE_PLAN_WINDOW",
            Reason::SessionClosed(_) => "SESSION_NO_ENTRY",
            Reason::Rescue => "RESCUE_ACTIVE",
            Reason::StaleTick => "TICK_STALE",
            Reason::OutOfOrderTick => "TICK_OUT_OF_ORDER",
            Reason::DuplicateTick => "TICK_DUPLICATE",
            Reason::FutureTick => "TICK_FROM_FUTURE",
            Reason::BadPrice => "TICK_BAD_PRICE",
            Reason::PriceBand => "PRICE_OUTSIDE_BAND",
            Reason::CircuitBand => "PRICE_AT_CIRCUIT",
            Reason::PastExit => "PRICE_PAST_EXIT",
            Reason::TriggerNotMet => "TRIGGER_NOT_MET",
            Reason::Paced => "PACED",
            Reason::GateRefused(code) => code,
            Reason::ExitCannotFill(_) => "EXIT_CANNOT_FILL",
        }
    }
}

/// One journal line's worth of why. Fixed size, no heap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    pub leg_id: u32,
    pub now_ms: u64,
    /// Last good price known for the leg, 0 if none.
    pub price_paise: u64,
    pub reason: Reason,
}

/// What the venue said. Quantities are totals for that order, not increments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderEvent {
    Accepted,
    Filled {
        total_qty: u64,
    },
    Cancelled {
        total_filled: u64,
    },
    Rejected,
    /// Outcome not known, for example a timeout. Never resent.
    Unknown,
}

// --------------------------------------------------------------------- pacer

/// A bucket of 8 tokens; each comes back a full second after it was used. A
/// plain refill-rate bucket would let a burst plus its refill beat the limit.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Pacer {
    sent: [Option<u64>; MAX_ORDERS_PER_SEC],
    seen: u64,
}

impl Pacer {
    fn free(sent: Option<u64>, now: u64) -> bool {
        // Strictly more than 1000: whole milliseconds hide the fraction.
        sent.is_none_or(|s| now.saturating_sub(s) > 1_000)
    }

    /// After a step back nobody knows how long ago a token was used, so those
    /// still in use wait a full second from now. A leap forward looks just like
    /// a quiet market, so it is believed: holding exits back would be worse.
    fn observe(&mut self, now: u64) {
        if now < self.seen {
            for s in &mut self.sent {
                *s = s
                    .filter(|s| !Self::free(Some(*s), self.seen))
                    .and(Some(now));
            }
        }
        self.seen = now;
    }

    fn slot(&mut self, now: u64) -> Option<&mut Option<u64>> {
        self.sent.iter_mut().find(|s| Self::free(**s, now))
    }

    fn take(&mut self, now: u64) -> bool {
        self.slot(now).map(|s| *s = Some(now)).is_some()
    }
}

// ----------------------------------------------------------------- leg state

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Order {
    /// Nothing at the venue.
    Idle,
    Live,
    Unknown,
    /// Finished for good. Only an entry ends; an exit goes back to Idle.
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LegState {
    entry: Order,
    exit: Order,
    bought: u64,
    sold: u64,
    /// The exit now at the venue; all 0 when there is none.
    exit_qty: u64,
    exit_limit: u64,
    exit_filled: u64,
    /// Number of the current or next exit attempt.
    attempt: u64,
    /// Once set it stays: a bounce does not call an exit back.
    exit_reason: Option<ExitReason>,
    last_ts: u64,
    last_price: u64,
    last_volume: u64,
    exit_sent_at: Option<u64>,
    entry_cancel_at: Option<u64>,
    exit_cancel_at: Option<u64>,
    asked_at: Option<u64>,
    reported_at: Option<u64>,
}

impl LegState {
    fn new() -> Self {
        Self {
            entry: Order::Idle,
            exit: Order::Idle,
            bought: 0,
            sold: 0,
            exit_qty: 0,
            exit_limit: 0,
            exit_filled: 0,
            attempt: 1,
            exit_reason: None,
            last_ts: 0,
            last_price: 0,
            last_volume: 0,
            exit_sent_at: None,
            entry_cancel_at: None,
            exit_cancel_at: None,
            asked_at: None,
            reported_at: None,
        }
    }

    fn held(&self) -> u64 {
        self.bought.saturating_sub(self.sold)
    }

    /// Something is held, or may still be bought.
    fn exposed(&self) -> bool {
        self.held() > 0 || matches!(self.entry, Order::Live | Order::Unknown)
    }
}

#[derive(Debug, Clone)]
struct LegRun {
    leg: Leg,
    st: LegState,
    /// What the current tick was worth; None when it was usable.
    tick_fault: Option<Reason>,
    entry: Arc<OrderIntent>,
    exit: Arc<OrderIntent>,
    entry_body: Range<usize>,
    exit_body: Range<usize>,
    slots: Slots,
}

/// Where the patchable parts of an exit body start.
#[derive(Debug, Clone, Copy, Default)]
struct Slots {
    attempt: usize,
    qty: usize,
    limit: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Halt {
    Rescue,
    Kill,
}

// ------------------------------------------------------------------- program

#[derive(Debug, Clone)]
pub struct Program {
    spec_text: String,
    valid_from_ms: u64,
    valid_until_ms: u64,
    flatten_at_ms: u64,
    session: Session,
    cfg: ExecConfig,
    legs: Vec<LegRun>,
    /// Every order body, back to back.
    arena: Vec<u8>,
    pacer: Pacer,
    /// A kill or rescue ends this plan's buying for good, even if it clears.
    halt: Option<Halt>,
    decisions: Vec<Decision>,
}

pub fn compile(
    spec: &ProgramSpec,
    session: &Session,
    cfg: &ExecConfig,
) -> Result<Program, Refusal> {
    let bad = |code, detail: &str| Err(Refusal::new(code, detail));
    if cfg.exit_slippage_bps > 1_000
        || cfg.exit_max_tick_age_ms == 0
        || cfg.exit_retry_ms < 100
        || cfg.exit_reprice_ms < cfg.exit_retry_ms
        || cfg.reconcile_every_ms < 100
        || cfg.max_future_skew_ms > 60_000
    {
        return bad("EXEC_CONFIG_INVALID", "a setting is out of range");
    }
    let (Some((day, _)), Some((last_day, _)), Some(flatten_at_ms)) = (
        ist(spec.valid_from_ms),
        ist(spec.valid_until_ms),
        session.flatten_at(spec.valid_from_ms),
    ) else {
        return bad("PLAN_WINDOW_INVALID", "time out of range");
    };
    if spec.valid_from_ms >= spec.valid_until_ms || day != last_day {
        return bad("PLAN_WINDOW_INVALID", "need from < until on one IST day");
    }
    if !session.trading_day(day) {
        return bad("PLAN_NOT_A_TRADING_DAY", "weekend or holiday");
    }
    if spec.legs.is_empty() || spec.legs.len() > MAX_LEGS {
        return bad("PLAN_LEG_COUNT", "need 1 to 64 legs");
    }
    let mut legs: Vec<LegRun> = Vec::with_capacity(spec.legs.len());
    let mut arena = Vec::new();
    for leg in &spec.legs {
        check_leg(leg)?;
        if legs.iter().any(|l| l.leg.leg_id == leg.leg_id) {
            return bad("LEG_ID_DUPLICATE", "leg ids must be unique");
        }
        let intent = |purpose, side, limit_paise| OrderIntent {
            client_order_id: client_order_id(&spec.plan_digest, leg.leg_id, purpose, 1),
            symbol: leg.instrument.symbol.clone(),
            side,
            qty: leg.qty,
            limit_paise,
        };
        let entry = intent(Purpose::Entry, Side::Buy, leg.limit_paise);
        let exit = intent(Purpose::Exit, Side::Sell, leg.limit_paise);
        let (entry_body, _) = push_body(&mut arena, &entry, 0);
        let (exit_body, slots) = push_body(&mut arena, &exit, NUM_W);
        // Read the bytes back: what is sent must be what was approved.
        for (body, want) in [(&entry_body, &entry), (&exit_body, &exit)] {
            if arena.get(body.clone()).and_then(parse_order).as_ref() != Some(want) {
                return bad("ORDER_BYTES_MISMATCH", "bytes do not read back");
            }
        }
        legs.push(LegRun {
            leg: leg.clone(),
            st: LegState::new(),
            tick_fault: None,
            entry: Arc::new(entry),
            exit: Arc::new(exit),
            entry_body,
            exit_body,
            slots,
        });
    }
    Ok(Program {
        spec_text: describe(spec, session, cfg),
        valid_from_ms: spec.valid_from_ms,
        valid_until_ms: spec.valid_until_ms,
        flatten_at_ms,
        session: session.clone(),
        cfg: cfg.clone(),
        decisions: Vec::with_capacity(legs.len() * 4),
        legs,
        arena,
        pacer: Pacer {
            sent: [None; MAX_ORDERS_PER_SEC],
            seen: 0,
        },
        halt: None,
    })
}

impl Program {
    pub fn on_tick(
        &mut self,
        tick: &Tick,
        now_ms: u64,
        gate: &mut dyn RiskGate,
        out: &mut Vec<Emit>,
    ) {
        self.begin(now_ms, gate);
        for run in &mut self.legs {
            if run.leg.instrument.symbol == tick.symbol {
                run.take_tick(tick, now_ms, &self.cfg);
            }
        }
        // Exits first: they get the pacer's tokens before any buy.
        self.manage(now_ms, out);
        for i in 0..self.legs.len() {
            let Some(run) = self.legs.get(i) else { break };
            if run.st.entry != Order::Idle || run.leg.instrument.symbol != tick.symbol {
                continue;
            }
            let reason = match self.buy(i, tick, now_ms, gate, out) {
                Ok(()) => Reason::EntrySent,
                Err(reason) => reason,
            };
            self.note(i, now_ms, reason);
        }
    }

    /// Exits, cancels and reconcile requests only. A buy always needs a tick.
    pub fn on_timer(&mut self, now_ms: u64, gate: &mut dyn RiskGate, out: &mut Vec<Emit>) {
        self.begin(now_ms, gate);
        self.manage(now_ms, out);
    }

    /// The reasons recorded by the last `on_tick` or `on_timer`.
    pub fn decisions(&self) -> &[Decision] {
        &self.decisions
    }

    /// The bytes to send, or None if `emit` is not the order now in force.
    pub fn bytes(&self, emit: &Emit) -> Option<&[u8]> {
        let run = self.legs.iter().find(|r| r.leg.leg_id == emit.leg_id)?;
        let (current, state) = match emit.purpose {
            Purpose::Entry => (&run.entry, run.st.entry),
            Purpose::Exit => (&run.exit, run.st.exit),
        };
        if emit.kind != EmitKind::Order || state != Order::Live || **current != *emit.intent {
            return None;
        }
        self.arena.get(emit.range.clone())
    }

    /// (bought, still held) for a leg.
    pub fn position(&self, leg_id: u32) -> Option<(u64, u64)> {
        let run = self.legs.iter().find(|r| r.leg.leg_id == leg_id)?;
        Some((run.st.bought, run.st.held()))
    }

    /// Nothing held, nothing at the venue, and no buy can still happen.
    pub fn finished(&self, now_ms: u64) -> bool {
        let no_more_buys = self.halt.is_some() || now_ms >= self.valid_until_ms;
        self.legs.iter().all(|r| {
            !r.st.exposed()
                && r.st.exit == Order::Idle
                && (r.st.entry == Order::Ended || no_more_buys)
        })
    }

    /// Applies a venue report. A refused report changes nothing.
    pub fn on_order_event(
        &mut self,
        client_order_id: &str,
        event: OrderEvent,
        gate: &mut dyn RiskGate,
    ) -> Result<(), Refusal> {
        for run in &mut self.legs {
            if run.entry.client_order_id == client_order_id && run.st.entry != Order::Idle {
                run.entry_event(event, gate)?;
            } else if run.exit.client_order_id == client_order_id && run.st.exit != Order::Idle {
                run.exit_event(event)?;
            } else {
                continue;
            }
            // Off the hot path: only the limit is left to patch at tick time.
            if run.st.exit == Order::Idle {
                run.write_exit(&mut self.arena, run.st.held(), run.exit.limit_paise);
            }
            return Ok(());
        }
        Err(Refusal::new(
            "ORDER_NOT_CURRENT",
            "no order at the venue has this id",
        ))
    }

    fn begin(&mut self, now: u64, gate: &dyn RiskGate) {
        self.decisions.clear();
        self.pacer.observe(now);
        if gate.killed() {
            self.halt = Some(Halt::Kill);
        } else if self.halt.is_none() && gate.exits_required() {
            self.halt = Some(Halt::Rescue);
        }
    }

    fn note(&mut self, i: usize, now_ms: u64, reason: Reason) {
        if let Some(run) = self.legs.get(i) {
            self.decisions.push(Decision {
                leg_id: run.leg.leg_id,
                now_ms,
                price_paise: run.st.last_price,
                reason,
            });
        }
    }

    // ---------------------------------------------------------------- buys

    fn buy(
        &mut self,
        i: usize,
        tick: &Tick,
        now: u64,
        gate: &mut dyn RiskGate,
        out: &mut Vec<Emit>,
    ) -> Result<(), Reason> {
        let phase = self.session.phase(now);
        let run = self.legs.get_mut(i).ok_or(Reason::BadPrice)?;
        let leg = &run.leg;
        if self.halt == Some(Halt::Kill) {
            return Err(Reason::Killed);
        }
        if now < self.valid_from_ms || now >= self.valid_until_ms {
            return Err(Reason::OutsidePlanWindow);
        }
        if phase != Phase::Entry {
            return Err(Reason::SessionClosed(phase));
        }
        if self.halt == Some(Halt::Rescue) {
            return Err(Reason::Rescue);
        }
        if now.saturating_sub(tick.ts_ms) > leg.max_tick_age_ms {
            return Err(Reason::StaleTick);
        }
        if let Some(fault) = run.tick_fault {
            return Err(fault);
        }
        let price = tick.price_paise;
        let gap = u128::from(price.abs_diff(leg.reference_paise)) * 10_000;
        if gap > u128::from(leg.reference_paise) * u128::from(leg.max_distance_bps) {
            return Err(Reason::PriceBand);
        }
        let ins = &leg.instrument;
        // At a circuit one side of the book is empty, so equal counts as outside.
        if ins.upper_circuit_paise != 0
            && (price <= ins.lower_circuit_paise || price >= ins.upper_circuit_paise)
        {
            return Err(Reason::CircuitBand);
        }
        if price <= leg.stop_paise || leg.target_paise.is_some_and(|t| price >= t) {
            return Err(Reason::PastExit);
        }
        let met = match leg.trigger {
            Trigger::AtOrBelow(at) => price <= at,
            Trigger::AtOrAbove(at) => price >= at,
            Trigger::Immediately => true,
        };
        if !met {
            return Err(Reason::TriggerNotMet);
        }
        let slot = self.pacer.slot(now).ok_or(Reason::Paced)?;
        gate.allow_buy(&run.entry)
            .map_err(|r| Reason::GateRefused(r.code))?;
        // Nothing below can fail, so a reservation is never left behind here.
        *slot = Some(now);
        run.st.entry = Order::Live;
        out.push(run.emit(EmitKind::Order, Purpose::Entry));
        Ok(())
    }

    // --------------------------------------------------- exits and upkeep

    fn manage(&mut self, now: u64, out: &mut Vec<Emit>) {
        let open = self.session.phase(now).market_open();
        for i in 0..self.legs.len() {
            let Some(run) = self.legs.get_mut(i) else {
                break;
            };
            if !run.st.exposed() {
                continue;
            }
            let forced = match self.halt {
                Some(Halt::Kill) => Some(ExitReason::Kill),
                Some(Halt::Rescue) => Some(ExitReason::Rescue),
                None if now >= self.flatten_at_ms => Some(ExitReason::Flatten),
                None => None,
            };
            run.st.exit_reason = run.st.exit_reason.or(forced);
            if let (Some(why), Order::Idle) = (run.st.exit_reason, run.st.exit) {
                if run.st.held() > 0 {
                    self.sell(i, why, open, now, out);
                }
            }
        }
        for i in 0..self.legs.len() {
            if self.legs.get(i).is_some_and(|r| r.st.exposed()) {
                self.upkeep(i, open, now, out);
            }
        }
    }

    fn sell(&mut self, i: usize, why: ExitReason, open: bool, now: u64, out: &mut Vec<Emit>) {
        let Some(run) = self.legs.get_mut(i) else {
            return;
        };
        let trouble = if !open {
            Some(CannotFill::MarketClosed)
        } else if run.st.attempt > MAX_ATTEMPT {
            Some(CannotFill::AttemptsUsedUp)
        } else if !run.fresh_price(now, &self.cfg) {
            Some(CannotFill::NoFreshPrice)
        } else {
            None
        };
        if let Some(trouble) = trouble {
            self.report(i, trouble, now);
            return;
        }
        if !due(run.st.exit_sent_at, now, self.cfg.exit_retry_ms) {
            return;
        }
        if !self.pacer.take(now) {
            self.note(i, now, Reason::Paced);
            return;
        }
        let (limit, at_circuit) = run.exit_limit(self.cfg.exit_slippage_bps);
        // The quantity and id were written when the last venue report came in.
        let qty = run.exit.qty;
        if let Some(slot) = self.arena.get_mut(run.slots.limit..run.slots.limit + NUM_W) {
            put_number(slot, limit, b' ');
        }
        Arc::make_mut(&mut run.exit).limit_paise = limit;
        run.st.exit = Order::Live;
        run.st.exit_qty = qty;
        run.st.exit_limit = limit;
        run.st.exit_sent_at = Some(now);
        out.push(run.emit(EmitKind::Order, Purpose::Exit));
        self.note(i, now, Reason::ExitSent(why));
        if at_circuit {
            // The order still joins the queue, but there may be no buyer.
            self.report(i, CannotFill::LowerCircuit, now);
        }
    }

    fn report(&mut self, i: usize, trouble: CannotFill, now: u64) {
        if let Some(run) = self.legs.get_mut(i) {
            if due(run.st.reported_at, now, self.cfg.exit_retry_ms) {
                run.st.reported_at = Some(now);
                self.note(i, now, Reason::ExitCannotFill(trouble));
            }
        }
    }

    /// Cancels what should no longer rest, and asks about unknown orders.
    fn upkeep(&mut self, i: usize, open: bool, now: u64, out: &mut Vec<Emit>) {
        let buying_over = self.halt.is_some()
            || now >= self.valid_until_ms
            || self.session.phase(now) != Phase::Entry;
        let Some(run) = self.legs.get_mut(i) else {
            return;
        };
        let st = run.st;
        let retry = self.cfg.exit_retry_ms;
        let drop_entry = st.entry == Order::Live
            && (buying_over || st.exit_reason.is_some())
            && due(st.entry_cancel_at, now, retry);
        let resting = st.exit == Order::Live;
        let fresh = run.fresh_price(now, &self.cfg);
        let (limit, at_circuit) = run.exit_limit(self.cfg.exit_slippage_bps);
        let drop_exit = resting
            && fresh
            && limit < st.exit_limit
            && due(st.exit_sent_at, now, self.cfg.exit_reprice_ms)
            && due(st.exit_cancel_at, now, retry);
        let unknown = [
            (Purpose::Entry, st.entry == Order::Unknown),
            (Purpose::Exit, st.exit == Order::Unknown),
        ];
        let ask = unknown.iter().any(|u| u.1) && due(st.asked_at, now, self.cfg.reconcile_every_ms);
        for (purpose, wanted) in [(Purpose::Exit, drop_exit), (Purpose::Entry, drop_entry)] {
            if !(wanted && open) {
                continue;
            }
            // A cancel is a request to the venue too, so it is paced.
            if !self.pacer.take(now) {
                self.note(i, now, Reason::Paced);
                break;
            }
            if let Some(run) = self.legs.get_mut(i) {
                match purpose {
                    Purpose::Entry => run.st.entry_cancel_at = Some(now),
                    Purpose::Exit => run.st.exit_cancel_at = Some(now),
                }
                out.push(run.emit(EmitKind::Cancel, purpose));
            }
            self.note(i, now, Reason::CancelSent);
        }
        if ask {
            for (purpose, _) in unknown.iter().filter(|u| u.1) {
                if let Some(run) = self.legs.get_mut(i) {
                    run.st.asked_at = Some(now);
                    out.push(run.emit(EmitKind::Reconcile, *purpose));
                }
                self.note(i, now, Reason::ReconcileAsked);
            }
        }
        if resting && !fresh {
            self.report(i, CannotFill::NoFreshPrice, now);
        } else if resting && at_circuit {
            self.report(i, CannotFill::LowerCircuit, now);
        }
    }
}

/// True on the first call, after `every` ms, and after the clock stepped back,
/// so a jump can never silence an exit.
fn due(last: Option<u64>, now: u64, every: u64) -> bool {
    last.is_none_or(|last| now < last || now - last >= every)
}

impl LegRun {
    fn take_tick(&mut self, tick: &Tick, now: u64, cfg: &ExecConfig) {
        let st = &mut self.st;
        self.tick_fault = if tick.ts_ms < st.last_ts {
            Some(Reason::OutOfOrderTick)
        } else if (tick.ts_ms, tick.price_paise, tick.volume)
            == (st.last_ts, st.last_price, st.last_volume)
        {
            Some(Reason::DuplicateTick)
        } else if tick.ts_ms > now.saturating_add(cfg.max_future_skew_ms) {
            // Not remembered: it would make every honest tick look old.
            Some(Reason::FutureTick)
        } else if tick.price_paise == 0 || tick.price_paise > MAX_PRICE_PAISE {
            Some(Reason::BadPrice)
        } else {
            None
        };
        if self.tick_fault.is_some() {
            return;
        }
        st.last_ts = tick.ts_ms;
        st.last_price = tick.price_paise;
        st.last_volume = tick.volume;
        if st.exit_reason.is_none() && st.exposed() {
            let price = tick.price_paise;
            // A late price is enough to stop out, but not to call a target.
            let fresh = now.saturating_sub(tick.ts_ms) <= cfg.exit_max_tick_age_ms;
            if price <= self.leg.stop_paise {
                st.exit_reason = Some(ExitReason::Stop);
            } else if fresh && self.leg.target_paise.is_some_and(|t| price >= t) {
                st.exit_reason = Some(ExitReason::Target);
            }
        }
    }

    fn fresh_price(&self, now: u64, cfg: &ExecConfig) -> bool {
        // The first test matters after the clock stepped back: age reads as 0.
        self.st.last_ts <= now.saturating_add(cfg.max_future_skew_ms)
            && self.st.last_price > 0
            && now.saturating_sub(self.st.last_ts) <= cfg.exit_max_tick_age_ms
    }

    /// Sell limit from the last good price, not from the stop: after a gap the
    /// stop price is no longer there. The flag says the price is at the circuit.
    fn exit_limit(&self, slippage_bps: u64) -> (u64, bool) {
        let ins = &self.leg.instrument;
        let price = self.st.last_price;
        let cut = (u128::from(price) * u128::from(slippage_bps)).div_ceil(10_000);
        let raw = price.saturating_sub(u64::try_from(cut).unwrap_or(price));
        let (low, high) = tradable_band(ins);
        let limit = (raw - raw % ins.tick_paise.max(1)).max(low).min(high);
        (limit, price <= ins.lower_circuit_paise)
    }

    fn emit(&self, kind: EmitKind, purpose: Purpose) -> Emit {
        let (intent, body) = match purpose {
            Purpose::Entry => (&self.entry, &self.entry_body),
            Purpose::Exit => (&self.exit, &self.exit_body),
        };
        Emit {
            kind,
            leg_id: self.leg.leg_id,
            purpose,
            intent: Arc::clone(intent),
            range: match kind {
                EmitKind::Order => body.clone(),
                EmitKind::Cancel | EmitKind::Reconcile => 0..0,
            },
        }
    }

    /// Writes the exit intent and its three slots from the state.
    fn write_exit(&mut self, arena: &mut [u8], qty: u64, limit: u64) {
        let intent = Arc::make_mut(&mut self.exit);
        let id = &mut intent.client_order_id;
        id.truncate(id.len().saturating_sub(ATTEMPT_W));
        let _ = write!(id, "{:05}", self.st.attempt);
        intent.qty = qty;
        intent.limit_paise = limit;
        for (at, width, value, pad) in [
            (self.slots.attempt, ATTEMPT_W, self.st.attempt, b'0'),
            (self.slots.qty, NUM_W, qty, b' '),
            (self.slots.limit, NUM_W, limit, b' '),
        ] {
            if let Some(slot) = arena.get_mut(at..at + width) {
                put_number(slot, value, pad);
            }
        }
    }

    fn entry_event(&mut self, event: OrderEvent, gate: &mut dyn RiskGate) -> Result<(), Refusal> {
        let was_ended = self.st.entry == Order::Ended;
        let (total, last_word) = match event {
            OrderEvent::Accepted | OrderEvent::Unknown => {
                if !was_ended {
                    self.st.entry = live_or_unknown(event);
                }
                return Ok(());
            }
            OrderEvent::Filled { total_qty } => (total_qty, false),
            OrderEvent::Cancelled { total_filled } => (total_filled, true),
            OrderEvent::Rejected => (0, true),
        };
        check_total(total, self.st.bought, self.leg.qty)?;
        if was_ended && total > self.st.bought {
            // Its money may be released already, so do not keep the shares.
            self.st.exit_reason = self.st.exit_reason.or(Some(ExitReason::LateFill));
        }
        self.st.bought = total;
        if was_ended {
            return Ok(());
        }
        if last_word || total == self.leg.qty {
            self.st.entry = Order::Ended;
            if total < self.leg.qty {
                gate.release_buy(&self.entry, self.leg.qty - total);
            }
        } else {
            self.st.entry = Order::Live;
        }
        Ok(())
    }

    fn exit_event(&mut self, event: OrderEvent) -> Result<(), Refusal> {
        let st = &mut self.st;
        let (total, last_word) = match event {
            OrderEvent::Accepted | OrderEvent::Unknown => {
                st.exit = live_or_unknown(event);
                return Ok(());
            }
            OrderEvent::Filled { total_qty } => (total_qty, false),
            OrderEvent::Cancelled { total_filled } => (total_filled, true),
            OrderEvent::Rejected => (0, true),
        };
        check_total(total, st.exit_filled, st.exit_qty)?;
        st.sold += total - st.exit_filled;
        st.exit_filled = total;
        st.exit = Order::Live;
        if last_word || total == st.exit_qty {
            st.exit = Order::Idle;
            st.attempt += 1;
            st.exit_qty = 0;
            st.exit_limit = 0;
            st.exit_filled = 0;
            st.exit_cancel_at = None;
        }
        Ok(())
    }
}

fn live_or_unknown(event: OrderEvent) -> Order {
    if event == OrderEvent::Unknown {
        Order::Unknown
    } else {
        Order::Live
    }
}

fn check_total(total: u64, known: u64, max: u64) -> Result<(), Refusal> {
    if total > max {
        return Err(Refusal::new("FILL_OVER_ORDER", format!("{total} > {max}")));
    }
    if total < known {
        return Err(Refusal::new("FILL_WENT_BACK", format!("{total} < {known}")));
    }
    Ok(())
}
