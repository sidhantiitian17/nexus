//! The saved form of a `FloorBook`: plain text lines, a version, a checksum,
//! and a loader that trusts none of it.

use super::charges::{add, mul, sub};
use super::*;

const RECORD_HEADER: &str = "nexus-floor v1";

impl FloorBook {
    pub(super) fn body(&self) -> String {
        let join = |v: &[u64]| v.iter().map(u64::to_string).collect::<Vec<_>>().join(" ");
        let mut out = format!(
            "{RECORD_HEADER}\npolicy {}\ntable {}\nbook {} {} {} {} {} {} {} {} {} {} {} {}\n",
            join(&self.policy.fields()),
            join(&self.table.fields()),
            self.seq,
            self.day,
            u8::from(self.day_closed),
            self.day_capital,
            match self.status {
                Status::Trading => "trading",
                Status::Rescue => "rescue",
                Status::Ended => "ended",
            },
            self.cash,
            self.realized,
            self.charges_paid,
            self.squareoff_paid,
            u8::from(self.mismatch),
            u8::from(self.price_floor_held),
            u8::from(self.all_charges_floor_held),
        );
        for (symbol, p) in &self.positions {
            out += &format!(
                "pos {} {} {} {} {} {} {}\n",
                hex(symbol.as_bytes()),
                p.held,
                p.cost,
                p.exit_slots,
                u8::from(p.squareoff_charged),
                p.last_price,
                u8::from(p.stuck),
            );
        }
        for (id, o) in &self.live {
            out += &format!(
                "live {} {} {} {} {} {} {} {} {} {}\n",
                hex(id.as_bytes()),
                if o.side == Side::Buy { "buy" } else { "sell" },
                hex(o.symbol.as_bytes()),
                o.qty,
                o.limit,
                o.filled,
                o.value,
                u8::from(o.unknown),
                o.final_qty.map_or("-".to_string(), |q| q.to_string()),
                u8::from(o.uses_exit_slot),
            );
        }
        for (id, qty) in &self.done {
            out += &format!("done {} {qty}\n", hex(id.as_bytes()));
        }
        out
    }

    /// Text lines ending in a checksum. With a plain hash the checksum finds
    /// damage, not a skilled forger; pass a keyed hash to stop that as well.
    pub fn to_record(&self, hash: HashFn) -> String {
        let body = self.body();
        let sum = hex(&hash(body.as_bytes()));
        format!("{body}sum {sum}\n")
    }

    /// Load a record under the policy and charges the caller already holds. A
    /// record with other terms is refused, so loading cannot move the floor.
    pub fn from_record(
        text: &str,
        policy: &FloorPolicy,
        table: &ChargeTable,
        hash: HashFn,
    ) -> Result<Self, Refusal> {
        let corrupt = |why: &str| Refusal::new("FLOOR_STATE_CORRUPT", why);
        let cut = text.rfind("sum ").ok_or_else(|| corrupt("no checksum"))?;
        let (body, sum) = text.split_at(cut);
        if sum != format!("sum {}\n", hex(&hash(body.as_bytes()))) {
            return Err(corrupt("checksum does not match"));
        }
        let mut book = Self::new(policy.clone(), table.clone())?;
        let terms = |b: &Self| {
            b.body()
                .lines()
                .take(3)
                .map(String::from)
                .collect::<Vec<_>>()
        };
        let found: Vec<&str> = body.lines().take(3).collect();
        if found.first() != Some(&RECORD_HEADER) {
            return Err(corrupt("unknown version"));
        }
        if found != terms(&book) {
            return refuse("FLOOR_POLICY_MISMATCH", "saved under other terms");
        }
        for line in body.lines().skip(3) {
            book.read_line(line).ok_or_else(|| corrupt("bad line"))?;
        }
        // Writing it again must give the same bytes. That rejects repeated,
        // missing and reordered lines and odd number spellings in one step.
        if book.body() != body {
            return Err(corrupt("not in canonical form"));
        }
        match book.is_consistent() {
            Ok(true) => Ok(book),
            _ => Err(corrupt("the amounts do not add up")),
        }
    }

    fn read_line(&mut self, line: &str) -> Option<()> {
        let flag = |s: &str| match s {
            "0" => Some(false),
            "1" => Some(true),
            _ => None,
        };
        let words: Vec<&str> = line.split(' ').collect();
        match words.as_slice() {
            ["book", seq, day, closed, capital, status, cash, realized, charges, squareoff, mismatch, price_ok, all_ok] =>
            {
                // Half the range: counting on can never overflow.
                self.seq = seq.parse().ok().filter(|&n| n <= u64::MAX / 2)?;
                self.day = day.parse().ok().filter(|&n| n <= u64::MAX / 2)?;
                self.day_closed = flag(closed)?;
                self.day_capital = capital.parse().ok()?;
                self.status = match *status {
                    "trading" => Status::Trading,
                    "rescue" => Status::Rescue,
                    "ended" => Status::Ended,
                    _ => return None,
                };
                self.cash = cash.parse().ok()?;
                self.realized = realized.parse().ok()?;
                self.charges_paid = charges.parse().ok()?;
                self.squareoff_paid = squareoff.parse().ok()?;
                self.mismatch = flag(mismatch)?;
                self.price_floor_held = flag(price_ok)?;
                self.all_charges_floor_held = flag(all_ok)?;
            }
            ["pos", symbol, held, cost, slots, charged, last, stuck] => {
                let position = Position {
                    held: held.parse().ok().filter(|&q| q <= MAX_QTY)?,
                    cost: cost.parse().ok()?,
                    exit_slots: slots.parse().ok()?,
                    squareoff_charged: flag(charged)?,
                    last_price: last.parse().ok()?,
                    stuck: flag(stuck)?,
                    buying: 0,
                    selling: 0,
                    unpaid_exits: 0,
                };
                self.positions.insert(unhex(symbol)?, position);
            }
            ["live", id, side, symbol, qty, limit, filled, value, unknown, end, slot] => {
                let order = LiveOrder {
                    side: match *side {
                        "buy" => Side::Buy,
                        "sell" => Side::Sell,
                        _ => return None,
                    },
                    symbol: unhex(symbol)?,
                    qty: qty.parse().ok().filter(|&q| q <= MAX_QTY)?,
                    limit: limit.parse().ok()?,
                    filled: filled.parse().ok()?,
                    value: value.parse().ok()?,
                    unknown: flag(unknown)?,
                    final_qty: match *end {
                        "-" => None,
                        end => Some(end.parse().ok()?),
                    },
                    uses_exit_slot: flag(slot)?,
                };
                let left = order
                    .final_qty
                    .unwrap_or(order.qty)
                    .checked_sub(order.filled)?;
                let p = self.positions.get_mut(&order.symbol)?;
                let sum = match order.side {
                    Side::Buy => &mut p.buying,
                    Side::Sell => &mut p.selling,
                };
                p.unpaid_exits += u64::from(order.uses_exit_slot && order.filled == 0);
                *sum = sum.checked_add(left).filter(|&q| q <= MAX_QTY)?;
                self.live.insert(unhex(id)?, order);
            }
            ["done", id, qty] => {
                self.done.insert(unhex(id)?, qty.parse().ok()?);
            }
            _ => return None,
        }
        Some(())
    }

    /// Everything that holds in any state this book can reach by itself.
    fn is_consistent(&self) -> Result<bool, Refusal> {
        let mut cost = 0;
        for p in self.positions.values() {
            cost = add(cost, p.cost)?;
            let ok = p.held + p.buying > 0
                && p.held + p.buying <= MAX_QTY
                && p.selling <= p.held
                && p.cost >= i128::from(p.held)
                && (p.held > 0 || p.cost == 0)
                && p.exit_slots <= self.policy.max_exit_orders
                && p.last_price <= MAX_PRICE;
            if !ok {
                return Ok(false);
            }
        }
        for (id, o) in &self.live {
            let at_limit = mul(i128::from(o.filled), i128::from(o.limit))?;
            let fair = match o.side {
                Side::Buy => o.value >= i128::from(o.filled) && o.value <= at_limit,
                Side::Sell => o.value >= at_limit && (o.filled > 0 || o.value == 0),
            };
            let ok = fair
                && o.left() > 0
                && o.final_qty.is_none_or(|q| q <= o.qty)
                && (1..=MAX_PRICE).contains(&o.limit)
                && !(o.uses_exit_slot && o.side == Side::Buy)
                && !self.done.contains_key(id)
                && !self.day_closed;
            if !ok {
                return Ok(false);
            }
        }
        let paid = add(add(cost, self.charges_paid)?, self.squareoff_paid)?;
        let cash = sub(add(i128::from(self.policy.capital), self.realized)?, paid)?;
        let (open, exits) = self.commitments(None)?;
        let floor = i128::from(self.policy.floor());
        let before_fees = add(self.cash, self.squareoff_paid)?;
        let flat = self.positions.is_empty() && self.live.is_empty();
        Ok(cash == self.cash
            && self.charges_paid >= 0
            && self.squareoff_paid >= 0
            && self.price_floor_held
            && buy_allowed(before_fees, floor, open, 0, exits)
            && (self.cash >= floor || !self.all_charges_floor_held)
            && (self.all_charges_floor_held || self.squareoff_paid > 0)
            && (self.status != Status::Ended || flat)
            && (self.status != Status::Trading || !self.at_rescue_level()))
    }
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<String> {
    let digits: Option<Vec<u32>> = text.chars().map(|c| c.to_digit(16)).collect();
    let digits = digits.filter(|d| d.len() % 2 == 0)?;
    let bytes = digits.chunks(2).map(|d| (d[0] * 16 + d[1]) as u8).collect();
    let name = String::from_utf8(bytes).ok()?;
    (!name.is_empty() && name.len() <= MAX_NAME).then_some(name)
}
