//! The loss floor: the owner puts in some capital and names a maximum loss,
//! and the balance never goes below the difference.
//!
//! The guarantee is cash that is never deployed, not a stop-loss. A buy is let
//! through only if the floor would survive every open order filling at its
//! limit, every share then being worth nothing, and every exit costing its
//! worst charge. No later price can break that. The rescue level only makes the
//! system stop early; the floor does not depend on it working.
//!
//! Loss is always measured from the original capital, never from a later peak,
//! so profit does not raise the floor and loss does not lower it.

#![allow(unexpected_cfgs)] // `cfg(kani)` is set only by the Kani verifier.

use super::types::{Canon, Digest, HashFn, OrderIntent, Refusal, Side, Tick};
use std::collections::BTreeMap;

pub mod charges;
mod record;
#[cfg(test)]
mod tests;

pub use charges::ChargeTable;
use charges::{add, mul, overflow, sub};

const MAX_CAPITAL: u64 = 1_000_000_000_000_000;
const MAX_PRICE: u64 = 1_000_000_000_000;
const MAX_QTY: u64 = 1_000_000_000;
const MAX_NAME: usize = 64;
const BPS: i128 = 10_000;

fn refuse<T>(code: &'static str, detail: impl Into<String>) -> Result<T, Refusal> {
    Err(Refusal::new(code, detail))
}

/// The core rule. Every amount already promised, the new order, and the cost of
/// getting out of everything must fit above the floor. Overflow means no.
pub fn buy_allowed(cash: i128, floor: i128, open: i128, this: i128, exits: i128) -> bool {
    if open < 0 || this < 0 || exits < 0 {
        return false;
    }
    cash.checked_sub(open)
        .and_then(|left| left.checked_sub(this))
        .and_then(|left| left.checked_sub(exits))
        .is_some_and(|left| left >= floor)
}

/// Tests swap in a wrong rule to prove that the property test notices.
fn gate(cash: i128, floor: i128, open: i128, this: i128, exits: i128) -> bool {
    #[cfg(test)]
    if let Some(wrong) = tests::WRONG_GATE.with(|g| g.get()) {
        return wrong(cash, floor, open, this, exits);
    }
    buy_allowed(cash, floor, open, this, exits)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Paper,
    Other,
}

/// Fixed when the book is made. There is no setter: a different maximum loss
/// needs a new book, which needs a `HumanReset`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FloorPolicy {
    capital: u64,
    max_loss: u64,
    rescue_bps: u64,
    max_exit_orders: u64,
    reserve_squareoff_fee: bool,
    mode: Mode,
}

impl FloorPolicy {
    pub const DEFAULT_RESCUE_BPS: u64 = 6_000;

    pub fn new(
        capital_paise: u64,
        max_loss_paise: u64,
        rescue_bps: u64,
        max_exit_orders_per_position: u64,
        reserve_squareoff_fee: bool,
        mode: Mode,
    ) -> Result<Self, Refusal> {
        if capital_paise == 0 || capital_paise > MAX_CAPITAL {
            return refuse("FLOOR_BAD_POLICY", "capital out of range");
        }
        if max_loss_paise == 0 || max_loss_paise >= capital_paise {
            return refuse(
                "FLOOR_BAD_POLICY",
                "max loss must be above zero and below the capital",
            );
        }
        if rescue_bps == 0 || i128::from(rescue_bps) >= BPS {
            return refuse("FLOOR_BAD_POLICY", "rescue must come before the max loss");
        }
        if max_exit_orders_per_position == 0 || max_exit_orders_per_position > 1_000 {
            return refuse("FLOOR_BAD_POLICY", "exit orders per position out of range");
        }
        if !reserve_squareoff_fee && mode != Mode::Paper {
            return refuse(
                "FLOOR_FEE_RESERVE_REQUIRED",
                "outside paper mode the square-off fee must be kept aside",
            );
        }
        Ok(Self {
            capital: capital_paise,
            max_loss: max_loss_paise,
            rescue_bps,
            max_exit_orders: max_exit_orders_per_position,
            reserve_squareoff_fee,
            mode,
        })
    }

    pub fn capital(&self) -> u64 {
        self.capital
    }
    pub fn max_loss(&self) -> u64 {
        self.max_loss
    }
    pub fn floor(&self) -> u64 {
        self.capital - self.max_loss
    }

    fn fields(&self) -> [u64; 6] {
        [
            self.capital,
            self.max_loss,
            self.rescue_bps,
            self.max_exit_orders,
            u64::from(self.reserve_squareoff_fee),
            u64::from(self.mode == Mode::Paper),
        ]
    }

    pub fn canon(&self, c: &mut Canon) {
        c.str("floor-policy-v1");
        for v in self.fields() {
            c.u64(v);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Trading,
    /// Loss reached the rescue level: exits only. A new day clears it only if
    /// the loss is back under the level.
    Rescue,
    /// Too little is left to trade. Only a `HumanReset` starts again.
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventOutcome {
    Applied,
    /// Already counted; nothing changed.
    Duplicate,
    /// Cancelled, but fills are still missing, so the money stays reserved.
    AwaitingFills,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Position {
    held: u64,
    /// Gross purchase cost of `held`, without charges.
    cost: i128,
    /// Exit orders whose fixed fee is still reserved.
    exit_slots: u64,
    squareoff_charged: bool,
    last_price: u64,
    /// The last exit attempt was refused as not worth its charge.
    stuck: bool,
    // Sums over the live orders, rebuilt on load.
    buying: u64,
    selling: u64,
    /// Open exits that hold a slot and have not paid its fixed fee yet.
    unpaid_exits: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LiveOrder {
    side: Side,
    symbol: String,
    qty: u64,
    limit: u64,
    filled: u64,
    value: i128,
    unknown: bool,
    /// Final quantity from a cancel that arrived before its fills.
    final_qty: Option<u64>,
    uses_exit_slot: bool,
}

impl LiveOrder {
    fn left(&self) -> u64 {
        self.final_qty.unwrap_or(self.qty) - self.filled
    }
}

/// What the venue says about an order after an unclear period.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VenueTruth {
    pub cum_qty: u64,
    pub cum_value_paise: u64,
    /// True when nothing more can fill, including "no such order" (qty 0).
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkReport {
    pub equity_paise: i128,
    /// Loss from the original capital; negative while in profit.
    pub loss_paise: i128,
    pub status: Status,
    /// During a rescue: what to sell (symbol, quantity not yet on offer).
    pub exit: Vec<(String, u64)>,
    /// During a rescue: open buys to cancel.
    pub cancel: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overnight {
    MustBeFlat,
    CarryPositions,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayClose {
    pub day: u64,
    pub equity_paise: i128,
    pub cash_paise: i128,
    pub carried: Vec<(String, u64)>,
    pub status: Status,
}

/// The single place every buy passes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FloorBook {
    policy: FloorPolicy,
    table: ChargeTable,
    /// Derived from the table: most cash one share's sale can cost.
    unit_exit_loss: i128,
    /// Counts every change, so no two states share a digest.
    seq: u64,
    day: u64,
    day_closed: bool,
    day_capital: i128,
    status: Status,
    cash: i128,
    realized: i128,
    charges_paid: i128,
    squareoff_paid: i128,
    /// The venue reported something this book holds impossible. Buying stops
    /// until a human looks.
    mismatch: bool,
    price_floor_held: bool,
    all_charges_floor_held: bool,
    positions: BTreeMap<String, Position>,
    live: BTreeMap<String, LiveOrder>,
    /// Finished orders of the day and their final quantity.
    done: BTreeMap<String, u64>,
}

impl FloorBook {
    pub fn new(policy: FloorPolicy, table: ChargeTable) -> Result<Self, Refusal> {
        table.validate()?;
        let capital = i128::from(policy.capital);
        Ok(Self {
            unit_exit_loss: table.worst_unit_exit_loss()?,
            policy,
            table,
            seq: 0,
            day: 1,
            day_closed: false,
            day_capital: capital,
            status: Status::Trading,
            cash: capital,
            realized: 0,
            charges_paid: 0,
            squareoff_paid: 0,
            mismatch: false,
            price_floor_held: true,
            all_charges_floor_held: true,
            positions: BTreeMap::new(),
            live: BTreeMap::new(),
            done: BTreeMap::new(),
        })
    }

    pub fn policy(&self) -> &FloorPolicy {
        &self.policy
    }
    pub fn status(&self) -> Status {
        self.status
    }
    pub fn day(&self) -> u64 {
        self.day
    }
    /// Rises with every change. A caller that stores records should refuse one
    /// older than the last it saw.
    pub fn seq(&self) -> u64 {
        self.seq
    }
    pub fn day_capital(&self) -> i128 {
        self.day_capital
    }
    pub fn cash(&self) -> i128 {
        self.cash
    }
    /// Gross profit and loss of closed trades; charges are kept separately.
    pub fn realized(&self) -> i128 {
        self.realized
    }
    /// Order charges, without square-off fees.
    pub fn charges_paid(&self) -> i128 {
        self.charges_paid
    }
    pub fn squareoff_paid(&self) -> i128 {
        self.squareoff_paid
    }
    /// The venue contradicted this book; buying is stopped.
    pub fn venue_mismatch(&self) -> bool {
        self.mismatch
    }
    pub fn held(&self, symbol: &str) -> u64 {
        self.positions.get(symbol).map_or(0, |p| p.held)
    }
    /// Has the floor held in every state so far, square-off fees left out?
    /// Never merge this with `all_charges_floor_held`: they answer different
    /// questions, and once either is false it stays false.
    pub fn price_floor_held(&self) -> bool {
        self.price_floor_held
    }
    /// Has the floor held in every state so far with every charge counted?
    pub fn all_charges_floor_held(&self) -> bool {
        self.all_charges_floor_held
    }
    /// Holdings whose last exit was refused as not worth its charge.
    pub fn not_worth_exit(&self) -> Vec<(String, u64)> {
        let stuck = self.positions.iter().filter(|(_, p)| p.stuck && p.held > 0);
        stuck.map(|(s, p)| (s.clone(), p.held)).collect()
    }

    /// Cash plus holdings at their last price. Prices are capped, not trusted.
    pub fn equity(&self) -> i128 {
        self.positions.values().fold(self.cash, |sum, p| {
            let value = i128::from(p.held).saturating_mul(i128::from(p.last_price));
            sum.saturating_add(value)
        })
    }

    fn loss(&self) -> i128 {
        i128::from(self.policy.capital).saturating_sub(self.equity())
    }

    fn at_rescue_level(&self) -> bool {
        let level = i128::from(self.policy.max_loss) * i128::from(self.policy.rescue_bps);
        self.loss().saturating_mul(BPS) >= level
    }

    /// Worst cost of leaving one position with its shares worth nothing. Each
    /// exit that pays the fixed fee sells at least one share, so there are never
    /// more of them than shares.
    fn exit_cost(&self, units: u64, slots: u64, fee_due: bool) -> Result<i128, Refusal> {
        let shares = mul(i128::from(units), self.unit_exit_loss)?;
        let fixed = i128::from(self.table.exit_order_fixed_paise);
        let orders = mul(i128::from(slots.min(units)), fixed)?;
        let fee = if self.policy.reserve_squareoff_fee && fee_due && units > 0 {
            self.table.squareoff_fee()?
        } else {
            0
        };
        add(add(shares, orders)?, fee)
    }

    /// Money still promised to one live buy: the rest at its limit, each share
    /// charged on its own.
    fn buy_cost(&self, qty: u64, limit: u64) -> Result<i128, Refusal> {
        let value = mul(i128::from(qty), i128::from(limit))?;
        add(value, self.table.worst_charge(Side::Buy, qty, limit)?)
    }

    /// (open buys, exits), as if `extra` had also been accepted.
    fn commitments(&self, extra: Option<&OrderIntent>) -> Result<(i128, i128), Refusal> {
        let (mut open, mut exits) = (0, 0);
        for o in self.live.values() {
            // UNKNOWN orders count like any other: they may have filled.
            if o.side == Side::Buy {
                open = add(open, self.buy_cost(o.left(), o.limit)?)?;
            }
        }
        let mut seen = false;
        for (symbol, p) in &self.positions {
            let (mut units, mut slots, mut fee_due) =
                (p.held + p.buying, p.exit_slots, !p.squareoff_charged);
            if let Some(o) = extra.filter(|o| o.symbol == *symbol) {
                seen = true;
                units += o.qty;
                (slots, fee_due) = (self.policy.max_exit_orders, true);
            }
            let cost = self.exit_cost(units, slots + p.unpaid_exits, fee_due)?;
            exits = add(exits, cost)?;
        }
        if let (Some(o), false) = (extra, seen) {
            let cost = self.exit_cost(o.qty, self.policy.max_exit_orders, true)?;
            exits = add(exits, cost)?;
        }
        Ok((open, exits))
    }

    fn check_new_order(&self, o: &OrderIntent, side: Side) -> Result<(), Refusal> {
        let named = |s: &str| !s.is_empty() && s.len() <= MAX_NAME;
        if o.side != side || !named(&o.client_order_id) || !named(&o.symbol) {
            return refuse("FLOOR_BAD_ORDER", "wrong side, or a bad id or symbol");
        }
        if !(1..=MAX_QTY).contains(&o.qty) || !(1..=MAX_PRICE).contains(&o.limit_paise) {
            return refuse("FLOOR_BAD_ORDER", "quantity or limit out of range");
        }
        let id = &o.client_order_id;
        if self.live.contains_key(id) || self.done.contains_key(id) {
            return refuse("FLOOR_DUPLICATE_ORDER_ID", id.as_str());
        }
        if self.day_closed {
            return refuse("FLOOR_DAY_CLOSED", "open the next day first");
        }
        Ok(())
    }

    /// Reserve the money for a buy, or refuse it. Nothing else may let a buy out.
    pub fn reserve_buy(&mut self, order: &OrderIntent) -> Result<(), Refusal> {
        self.check_new_order(order, Side::Buy)?;
        match self.status {
            Status::Ended => return refuse("FLOOR_ENDED", "trading is over for this capital"),
            Status::Rescue => return refuse("FLOOR_RESCUE", "rescue level reached, exits only"),
            Status::Trading => {}
        }
        if self.mismatch {
            return refuse("FLOOR_VENUE_MISMATCH", "venue and book disagree");
        }
        // Keeps every quantity sum small enough that adding can never overflow.
        let held = self.positions.get(&order.symbol);
        if held.map_or(0, |p| p.held + p.buying) + order.qty > MAX_QTY {
            return refuse("FLOOR_BAD_ORDER", "position too large");
        }
        let this = self.buy_cost(order.qty, order.limit_paise)?;
        let (open, exits) = self.commitments(Some(order))?;
        let floor = i128::from(self.policy.floor());
        if !gate(self.cash, floor, open, this, exits) {
            return refuse(
                "FLOOR_BREACH",
                format!(
                    "cash {} - open buys {open} - this order {this} - exits {exits} < floor {floor}",
                    self.cash
                ),
            );
        }
        let position = self
            .positions
            .entry(order.symbol.clone())
            .or_insert(Position {
                held: 0,
                cost: 0,
                exit_slots: 0,
                squareoff_charged: false,
                last_price: order.limit_paise,
                stuck: false,
                buying: 0,
                selling: 0,
                unpaid_exits: 0,
            });
        position.buying += order.qty;
        position.exit_slots = self.policy.max_exit_orders;
        position.squareoff_charged = false;
        position.stuck = false;
        self.insert_live(order, false);
        Ok(())
    }

    /// Accept an exit. The floor never blocks it. Once the pre-reserved exit
    /// orders are used up, it must pay for itself from its first share on.
    pub fn reserve_sell(&mut self, order: &OrderIntent) -> Result<(), Refusal> {
        self.check_new_order(order, Side::Sell)?;
        let net = self.table.worst_unit_net(order.limit_paise)?;
        let fixed = i128::from(self.table.exit_order_fixed_paise);
        let Some(p) = self
            .positions
            .get_mut(&order.symbol)
            .filter(|p| order.qty <= p.held - p.selling)
        else {
            return refuse("SELL_EXCEEDS_HOLDING", order.symbol.as_str());
        };
        let slot = p.exit_slots > 0;
        if !slot && net < fixed {
            p.stuck = true;
            self.seq += 1;
            return refuse(
                "EXIT_NOT_WORTH_CHARGE",
                "the proceeds may not cover the charge; the position is held",
            );
        }
        p.exit_slots -= u64::from(slot);
        p.unpaid_exits += u64::from(slot);
        p.selling += order.qty;
        p.stuck = false;
        self.insert_live(order, slot);
        Ok(())
    }

    fn insert_live(&mut self, o: &OrderIntent, uses_exit_slot: bool) {
        self.live.insert(
            o.client_order_id.clone(),
            LiveOrder {
                side: o.side,
                symbol: o.symbol.clone(),
                qty: o.qty,
                limit: o.limit_paise,
                filled: 0,
                value: 0,
                unknown: false,
                final_qty: None,
                uses_exit_slot,
            },
        );
        self.settle();
    }

    /// The venue said something impossible: change no money, stop buying.
    fn contradiction<T>(&mut self, code: &'static str, id: &str) -> Result<T, Refusal> {
        self.mismatch = true;
        self.settle();
        refuse(code, id)
    }

    /// For a finished or missing order: `None` means that it is live.
    fn finished(
        &mut self,
        id: &str,
        cum: u64,
        last: bool,
    ) -> Option<Result<EventOutcome, Refusal>> {
        if self.live.contains_key(id) {
            return None;
        }
        Some(match self.done.get(id) {
            None => refuse("FLOOR_UNKNOWN_ORDER", id),
            Some(&end) if cum == end || (cum < end && !last) => Ok(EventOutcome::Duplicate),
            Some(_) => self.contradiction("FLOOR_EVENT_AFTER_FINAL", id),
        })
    }

    /// `cum_qty` is the order's total filled so far and `price_paise` the price
    /// of the part that is new, so a repeated or older event changes nothing.
    pub fn on_fill(
        &mut self,
        id: &str,
        cum_qty: u64,
        price_paise: u64,
    ) -> Result<EventOutcome, Refusal> {
        if let Some(answer) = self.finished(id, cum_qty, false) {
            return answer;
        }
        let filled = self.live.get(id).map_or(0, |o| o.filled);
        if cum_qty <= filled {
            return Ok(EventOutcome::Duplicate);
        }
        let qty = cum_qty - filled;
        let value = mul(i128::from(qty), i128::from(price_paise))?;
        self.apply(id, qty, value)?;
        self.finish_if_complete(id);
        self.settle();
        Ok(EventOutcome::Applied)
    }

    /// Book `qty` new shares worth `value` in total.
    fn apply(&mut self, id: &str, qty: u64, value: i128) -> Result<(), Refusal> {
        let (Some(order), true) = (self.live.get(id), qty > 0) else {
            return refuse("FLOOR_UNKNOWN_ORDER", id);
        };
        if qty > order.left() {
            return self.contradiction("FLOOR_FILL_EXCEEDS_ORDER", id);
        }
        let at_limit = mul(i128::from(qty), i128::from(order.limit))?;
        let ceiling = i128::from(qty) * i128::from(MAX_PRICE);
        let fair = match order.side {
            Side::Buy => i128::from(qty) <= value && value <= at_limit,
            Side::Sell => at_limit <= value && value <= ceiling,
        };
        if !fair {
            return self.contradiction("FLOOR_FILL_WORSE_THAN_LIMIT", id);
        }
        // An order filled in parts is one order, so charge the difference.
        let total = add(order.value, value)?;
        let mut charge = if self.table.charge_each_fill {
            self.table.order_charge(order.side, value)?
        } else {
            sub(
                self.table.order_charge(order.side, total)?,
                self.table.order_charge(order.side, order.value)?,
            )?
        };
        if order.side == Side::Sell && order.filled == 0 {
            charge = add(charge, i128::from(self.table.exit_order_fixed_paise))?;
        }
        let Some(p) = self.positions.get_mut(&order.symbol) else {
            return refuse("FLOOR_UNKNOWN_ORDER", id);
        };
        let charges = add(self.charges_paid, charge)?;
        let price = u64::try_from(value / i128::from(qty)).map_err(|_| overflow())?;
        match order.side {
            Side::Buy => {
                let cash = sub(self.cash, add(value, charge)?)?;
                p.cost = add(p.cost, value)?;
                p.buying -= qty;
                p.held += qty;
                self.cash = cash;
            }
            Side::Sell => {
                let cost = mul(p.cost, i128::from(qty))? / i128::from(p.held);
                let cash = add(self.cash, sub(value, charge)?)?;
                self.realized = add(self.realized, sub(value, cost)?)?;
                p.cost -= cost;
                p.selling -= qty;
                p.held -= qty;
                p.unpaid_exits -= u64::from(order.uses_exit_slot && order.filled == 0);
                self.cash = cash;
            }
        }
        p.last_price = price;
        self.charges_paid = charges;
        if let Some(o) = self.live.get_mut(id) {
            o.filled += qty;
            o.value = total;
            o.unknown = false;
        }
        Ok(())
    }

    fn finish_if_complete(&mut self, id: &str) {
        if self.live.get(id).is_some_and(|o| o.left() == 0) {
            if let Some(o) = self.live.remove(id) {
                self.done.insert(id.to_string(), o.filled);
            }
        }
    }

    /// `final_cum_qty` is the venue's last word. If fills are still missing,
    /// their money stays reserved until they arrive.
    pub fn on_cancel(&mut self, id: &str, final_cum_qty: u64) -> Result<EventOutcome, Refusal> {
        if let Some(answer) = self.finished(id, final_cum_qty, true) {
            return answer;
        }
        let Some(o) = self.live.get_mut(id) else {
            return refuse("FLOOR_UNKNOWN_ORDER", id);
        };
        match o.final_qty {
            Some(end) if end == final_cum_qty => return Ok(EventOutcome::Duplicate),
            Some(_) => return self.contradiction("FLOOR_EVENT_AFTER_FINAL", id),
            None => {}
        }
        if final_cum_qty < o.filled || final_cum_qty > o.qty {
            return self.contradiction("FLOOR_BAD_FINAL_QTY", id);
        }
        let freed = o.qty - final_cum_qty;
        o.final_qty = Some(final_cum_qty);
        let waiting = o.left() > 0;
        if let Some(p) = self.positions.get_mut(&o.symbol) {
            match o.side {
                Side::Buy => p.buying -= freed,
                Side::Sell => p.selling -= freed,
            }
            // Nothing sold, nothing charged: the reserved exit order is unused.
            if o.uses_exit_slot && final_cum_qty == 0 {
                p.unpaid_exits -= 1;
                p.exit_slots = (p.exit_slots + 1).min(self.policy.max_exit_orders);
            }
        }
        self.finish_if_complete(id);
        self.settle();
        Ok(if waiting {
            EventOutcome::AwaitingFills
        } else {
            EventOutcome::Applied
        })
    }

    /// The venue never took the order, so nothing can have filled.
    pub fn on_reject(&mut self, id: &str) -> Result<EventOutcome, Refusal> {
        self.on_cancel(id, 0)
    }

    /// No answer from the venue. The order may be live, so nothing is released.
    pub fn on_unknown(&mut self, id: &str) -> Result<EventOutcome, Refusal> {
        if let Some(answer) = self.finished(id, 0, false) {
            return answer;
        }
        if let Some(o) = self.live.get_mut(id) {
            o.unknown = true;
        }
        self.settle();
        Ok(EventOutcome::Applied)
    }

    /// Orders with no answer, for the caller to look up at the venue.
    pub fn unknown_orders(&self) -> Vec<String> {
        let unknown = self.live.iter().filter(|(_, o)| o.unknown);
        unknown.map(|(id, _)| id.clone()).collect()
    }

    /// The venue's answer about an order. Missed fills are booked as one.
    pub fn on_reconciled(&mut self, id: &str, t: VenueTruth) -> Result<EventOutcome, Refusal> {
        if let Some(answer) = self.finished(id, t.cum_qty, t.done) {
            return answer;
        }
        let (filled, value) = self.live.get(id).map_or((0, 0), |o| (o.filled, o.value));
        if t.cum_qty < filled && !t.done {
            return Ok(EventOutcome::Duplicate); // an older snapshot
        }
        let new_value = i128::from(t.cum_value_paise) - value;
        if t.cum_qty < filled || (t.cum_qty == filled && new_value != 0) {
            return self.contradiction("FLOOR_RECONCILE_MISMATCH", id);
        }
        if t.cum_qty > filled {
            self.apply(id, t.cum_qty - filled, new_value)?;
        }
        if let Some(o) = self.live.get_mut(id) {
            o.unknown = false;
        }
        self.finish_if_complete(id);
        if t.done && self.live.contains_key(id) {
            return self.on_cancel(id, t.cum_qty);
        }
        self.settle();
        Ok(EventOutcome::Applied)
    }

    /// Runs after every change: drop empty positions, latch the two floor
    /// results, and start a rescue if the loss has reached its level.
    fn settle(&mut self) {
        self.seq += 1;
        self.positions.retain(|_, p| p.held + p.buying > 0);
        let floor = i128::from(self.policy.floor());
        self.price_floor_held &= self.cash.saturating_add(self.squareoff_paid) >= floor;
        self.all_charges_floor_held &= self.cash >= floor;
        if self.status == Status::Trading && self.at_rescue_level() {
            self.status = Status::Rescue;
        }
    }

    /// Take in new prices, oldest first. Symbols that are not held are ignored.
    pub fn mark(&mut self, prices: &[Tick]) -> MarkReport {
        for t in prices {
            if let Some(p) = self.positions.get_mut(&t.symbol) {
                p.last_price = t.price_paise.min(MAX_PRICE);
            }
        }
        self.settle();
        let (mut exit, mut cancel) = (Vec::new(), Vec::new());
        if self.status == Status::Rescue {
            let idle = self.positions.iter().map(|(s, p)| (s, p.held - p.selling));
            exit.extend(idle.filter(|i| i.1 > 0).map(|(s, q)| (s.clone(), q)));
            let buys = self.live.iter().filter(|(_, o)| o.side == Side::Buy);
            cancel.extend(buys.map(|(id, _)| id.clone()));
        }
        MarkReport {
            equity_paise: self.equity(),
            loss_paise: self.loss(),
            status: self.status,
            exit,
            cancel,
        }
    }

    /// The broker's fee for a position that could not be exited, once per
    /// position. The shares stay in the book until a sale is reported. If the
    /// fee was not reserved, this can take cash under the floor, and then only
    /// `all_charges_floor_held` turns false.
    pub fn charge_squareoff(&mut self, symbol: &str) -> Result<i128, Refusal> {
        let fee = self.table.squareoff_fee()?;
        let cash = sub(self.cash, fee)?;
        let paid = add(self.squareoff_paid, fee)?;
        match self.positions.get_mut(symbol).filter(|p| p.held > 0) {
            None => return refuse("FLOOR_NO_POSITION", symbol),
            Some(p) if p.squareoff_charged => {
                return refuse("FLOOR_SQUAREOFF_ALREADY_CHARGED", symbol)
            }
            Some(p) => p.squareoff_charged = true,
        }
        self.cash = cash;
        self.squareoff_paid = paid;
        self.settle();
        Ok(fee)
    }

    /// Cost of the cheapest trade that could exist: one share at one paisa.
    fn smallest_trade(&self) -> Result<i128, Refusal> {
        let exits = self.exit_cost(1, self.policy.max_exit_orders, true)?;
        add(self.buy_cost(1, 1)?, exits)
    }

    fn end_if_spent(&mut self) -> Result<(), Refusal> {
        let least = add(i128::from(self.policy.floor()), self.smallest_trade()?)?;
        if self.positions.is_empty() && self.live.is_empty() && self.cash <= least {
            self.status = Status::Ended;
        }
        Ok(())
    }

    pub fn close_day(&mut self, overnight: Overnight) -> Result<DayClose, Refusal> {
        if self.day_closed {
            return refuse("FLOOR_DAY_CLOSED", "already closed");
        }
        if !self.live.is_empty() {
            return refuse("FLOOR_ORDERS_OPEN", "settle every order first");
        }
        if overnight == Overnight::MustBeFlat && !self.positions.is_empty() {
            return refuse("FLOOR_NOT_FLAT", "positions are still open");
        }
        self.end_if_spent()?;
        self.day_closed = true;
        self.day_capital = self.equity();
        self.settle();
        let held = self.positions.iter().map(|(s, p)| (s.clone(), p.held));
        Ok(DayClose {
            day: self.day,
            equity_paise: self.day_capital,
            cash_paise: self.cash,
            carried: held.collect(),
            status: self.status,
        })
    }

    /// The next day starts with exactly what the last one ended with: no
    /// top-up, same floor, same policy.
    pub fn open_day(&mut self) -> Result<(), Refusal> {
        if self.status == Status::Ended {
            return refuse("FLOOR_ENDED", "only a human reset starts again");
        }
        if !self.day_closed {
            return refuse("FLOOR_DAY_OPEN", "close the day first");
        }
        self.day_closed = false;
        self.day += 1;
        self.done.clear();
        self.status = Status::Trading; // `settle` returns it to Rescue if due
        self.settle();
        Ok(())
    }

    /// Start again on terms that a human signed. Needs a flat book.
    pub fn restart(&self, reset: HumanReset, hash: HashFn) -> Result<Self, Refusal> {
        if !self.live.is_empty() || !self.positions.is_empty() {
            return refuse("FLOOR_NOT_FLAT", "close everything before a reset");
        }
        if reset.digest != HumanReset::digest(self, &reset.policy, &reset.table, hash) {
            return refuse("FLOOR_RESET_STALE", "signed for another state");
        }
        let mut book = Self::new(reset.policy, reset.table)?;
        book.seq = self.seq + 1;
        book.day = self.day + 1;
        Ok(book)
    }
}

/// Permission from a human to start again. The fields are private and the only
/// way to make one is a signature check over this exact state and the new
/// terms, so neither a plain call nor an old signature works. The caller must
/// supply a check that an agent cannot satisfy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HumanReset {
    digest: Digest,
    policy: FloorPolicy,
    table: ChargeTable,
}

impl HumanReset {
    /// What the human signs.
    pub fn digest(b: &FloorBook, p: &FloorPolicy, t: &ChargeTable, hash: HashFn) -> Digest {
        let mut c = Canon::new("floor-human-reset-v1");
        c.str(&b.body());
        p.canon(&mut c);
        t.canon(&mut c);
        hash(c.as_bytes())
    }

    pub fn new(
        book: &FloorBook,
        policy: FloorPolicy,
        table: ChargeTable,
        hash: HashFn,
        signed: &dyn Fn(&[u8]) -> bool,
    ) -> Result<Self, Refusal> {
        let digest = Self::digest(book, &policy, &table, hash);
        if !signed(&digest) {
            return refuse("FLOOR_RESET_NOT_SIGNED", "a human must sign the reset");
        }
        Ok(Self {
            digest,
            policy,
            table,
        })
    }
}

/// What a screen must show before the user agrees to anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaxLossStatement {
    pub capital_paise: u64,
    pub max_loss_paise: u64,
    /// This much always stays.
    pub floor_paise: u64,
    /// When false, each position that the broker has to close can cost
    /// `squareoff_fee_paise` more than the max loss above.
    pub squareoff_fee_covered: bool,
    pub squareoff_fee_paise: u64,
    /// Buying and selling the whole deployable amount once, in two orders.
    pub round_trip_charges_paise: u64,
    pub round_trip_charge_bps: u64,
}

pub fn max_loss_statement(p: &FloorPolicy, t: &ChargeTable) -> Result<MaxLossStatement, Refusal> {
    t.validate()?;
    let small = |v: i128| u64::try_from(v).map_err(|_| overflow());
    let value = i128::from(p.max_loss);
    let round_trip = add(
        add(
            t.order_charge(Side::Buy, value)?,
            t.order_charge(Side::Sell, value)?,
        )?,
        i128::from(t.exit_order_fixed_paise),
    )?;
    Ok(MaxLossStatement {
        capital_paise: p.capital,
        max_loss_paise: p.max_loss,
        floor_paise: p.floor(),
        squareoff_fee_covered: p.reserve_squareoff_fee,
        squareoff_fee_paise: small(t.squareoff_fee()?)?,
        round_trip_charges_paise: small(round_trip)?,
        round_trip_charge_bps: small((round_trip * BPS + value - 1) / value)?,
    })
}

/// Smallest capital with which one lot at `price` can be bought while the floor
/// holds with the square-off fee included. `loss_bps` is the max loss as a share
/// of the capital. The answer is tried on a real book, and so is one paisa less.
pub fn min_capital_for(
    table: &ChargeTable,
    price: u64,
    lot: u64,
    loss_bps: u64,
    max_exit_orders: u64,
) -> Result<u64, Refusal> {
    if !(1..10_000).contains(&loss_bps) {
        return refuse("FLOOR_BAD_POLICY", "loss share must be between 0 and 100%");
    }
    let order = OrderIntent {
        client_order_id: "probe".to_string(),
        symbol: "PROBE".to_string(),
        side: Side::Buy,
        qty: lot,
        limit_paise: price,
    };
    let book = |capital: u64| {
        let loss = i128::from(capital) * i128::from(loss_bps) / BPS;
        let loss = u64::try_from(loss).map_err(|_| overflow())?;
        let rescue = FloorPolicy::DEFAULT_RESCUE_BPS;
        let policy = FloorPolicy::new(capital, loss, rescue, max_exit_orders, true, Mode::Other)?;
        FloorBook::new(policy, table.clone())
    };
    let probe = book(MAX_CAPITAL)?;
    probe.check_new_order(&order, Side::Buy)?;
    let need = add(
        probe.buy_cost(lot, price)?,
        probe.commitments(Some(&order))?.1,
    )?;
    let capital = add(mul(need, BPS)?, i128::from(loss_bps) - 1)? / i128::from(loss_bps);
    let capital = u64::try_from(capital).map_err(|_| overflow())?;
    book(capital)?.reserve_buy(&order)?;
    if book(capital - 1).is_ok_and(|mut b| b.reserve_buy(&order).is_ok()) {
        return refuse("FLOOR_INTERNAL", "a smaller capital also passes");
    }
    Ok(capital)
}

/// Results and how to run them: docs/KANI.md, KANI-03. They cover the function
/// `buy_allowed` alone, not the code that works out the amounts given to it.
#[cfg(kani)]
mod proofs {
    use super::buy_allowed;

    /// Too wide to finish here, see KANI-03.
    ///
    /// If a buy is allowed, spending anything up to what was promised leaves at
    /// least the floor, and no input can overflow or panic.
    #[kani::proof]
    fn allowed_buy_keeps_the_floor() {
        let (cash, floor): (i128, i128) = (kani::any(), kani::any());
        let (open, this, exits): (i128, i128, i128) = (kani::any(), kani::any(), kani::any());
        if buy_allowed(cash, floor, open, this, exits) {
            let (a, b, c): (i128, i128, i128) = (kani::any(), kani::any(), kani::any());
            kani::assume(a <= open && b <= this && c <= exits);
            kani::assume(a >= 0 && b >= 0 && c >= 0);
            assert!(cash - a - b - c >= floor);
        }
    }

    /// The same for every amount that fits in 64 bits, far more paise than
    /// there are.
    #[kani::proof]
    fn allowed_buy_keeps_the_floor_64_bit() {
        let v: [i64; 8] = kani::any();
        let [cash, floor, open, this, exits, a, b, c] = v.map(i128::from);
        if buy_allowed(cash, floor, open, this, exits) {
            kani::assume(0 <= a && a <= open && 0 <= b && b <= this && 0 <= c && c <= exits);
            assert!(cash - a - b - c >= floor);
        }
    }

    /// The rule is exact as well as safe: what fits is allowed.
    #[kani::proof]
    fn refuses_only_what_does_not_fit() {
        let v: [i64; 5] = kani::any();
        let [cash, floor, open, this, exits] = v.map(i128::from);
        kani::assume(open >= 0 && this >= 0 && exits >= 0);
        let fits = cash - open - this - exits >= floor;
        assert_eq!(buy_allowed(cash, floor, open, this, exits), fits);
    }

    /// Control: the same claim about a rule that forgets the cost of getting
    /// out. Kani must find the case that breaks the floor, or the proofs above
    /// would prove nothing.
    #[kani::proof]
    #[kani::should_panic]
    fn a_rule_without_exit_costs_breaks_the_floor() {
        let (cash, floor): (i128, i128) = (kani::any(), kani::any());
        let (open, this, exits): (i128, i128, i128) = (kani::any(), kani::any(), kani::any());
        kani::assume(exits >= 0 && cash >= 0 && floor >= 0);
        if buy_allowed(cash, floor, open, this, 0) {
            let left = cash - open - this;
            assert!(left.checked_sub(exits).is_some_and(|l| l >= floor));
        }
    }
}
