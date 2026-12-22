//! What a trade costs. Integer paise, every rate is a field, every step rounds
//! up, so a computed charge is never below what a broker's own rounding gives.

use super::super::types::{Canon, Refusal, Side};

/// Rates are parts per 10 million: 1 bps = 1_000, 1% = 100_000.
pub const RATE_SCALE: u64 = 10_000_000;
const SCALE: i128 = RATE_SCALE as i128;
const MAX_FEE: u64 = 1_000_000_000;

/// The six round-ups in one charge, with GST at most 100%, add less than 9
/// paise, and `validate` keeps the proportional part at or under half the
/// value. So `price - charge` cannot reach a new low more than 18 paise above
/// where a search starts.
const SEARCH_WINDOW: u64 = 32;

pub(super) fn overflow() -> Refusal {
    Refusal::new("FLOOR_OVERFLOW", "amount outside the supported range")
}
pub(super) fn add(a: i128, b: i128) -> Result<i128, Refusal> {
    a.checked_add(b).ok_or_else(overflow)
}
pub(super) fn sub(a: i128, b: i128) -> Result<i128, Refusal> {
    a.checked_sub(b).ok_or_else(overflow)
}
pub(super) fn mul(a: i128, b: i128) -> Result<i128, Refusal> {
    a.checked_mul(b).ok_or_else(overflow)
}

/// `value * rate`, rounded up.
fn part(value: i128, rate: u64) -> Result<i128, Refusal> {
    Ok(add(mul(value, i128::from(rate))?, SCALE - 1)? / SCALE)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChargeTable {
    /// Brokerage is the smaller of the flat amount and the rate, per order.
    pub brokerage_flat_paise: u64,
    pub brokerage_rate: u64,
    pub stt_buy_rate: u64,
    pub stt_sell_rate: u64,
    pub exchange_rate: u64,
    pub sebi_rate: u64,
    pub stamp_buy_rate: u64,
    pub stamp_sell_rate: u64,
    /// On brokerage + exchange + SEBI, and on the square-off fee.
    pub gst_rate: u64,
    /// Broker's fee, before GST, for closing a position the user did not.
    pub squareoff_fee_paise: u64,
    /// Fixed amount per executed exit order, tax included (a DP-style fee).
    pub exit_order_fixed_paise: u64,
    /// True: every partial fill is charged as an order of its own.
    pub charge_each_fill: bool,
}

impl ChargeTable {
    /// SAMPLE VALUES, NOT VERIFIED. Recheck every line against the broker's
    /// published table before trusting a result. Brokerage and the square-off
    /// fee come from the project brief; all the others are assumptions.
    pub fn paper_intraday_default() -> Self {
        Self {
            brokerage_flat_paise: 2_000,
            brokerage_rate: 10_000,     // 10 bps
            stt_buy_rate: 0,            // assumption
            stt_sell_rate: 2_500,       // assumption: 0.025%, sell side
            exchange_rate: 297,         // assumption: 0.00297%
            sebi_rate: 10,              // assumption: Rs 10 per crore
            stamp_buy_rate: 300,        // assumption: 0.003%, buy side
            stamp_sell_rate: 0,         // assumption
            gst_rate: 1_800_000,        // 18%
            squareoff_fee_paise: 7_500, // plus GST
            exit_order_fixed_paise: 0,  // assumption: none on intraday
            charge_each_fill: false,
        }
    }

    pub fn validate(&self) -> Result<(), Refusal> {
        let bad = |why: &str| Err(Refusal::new("FLOOR_BAD_CHARGES", why));
        let fees = [
            self.brokerage_flat_paise,
            self.squareoff_fee_paise,
            self.exit_order_fixed_paise,
        ];
        if fees.iter().any(|&f| f > MAX_FEE) {
            return bad("a fixed fee is too large");
        }
        if self.fields()[1..=8].iter().any(|&r| r > RATE_SCALE) {
            return bad("a rate is above 100%");
        }
        let taxed = i128::from(self.brokerage_rate + self.exchange_rate + self.sebi_rate);
        for (stt, stamp) in [
            (self.stt_buy_rate, self.stamp_buy_rate),
            (self.stt_sell_rate, self.stamp_sell_rate),
        ] {
            let total =
                taxed * (SCALE + i128::from(self.gst_rate)) + i128::from(stt + stamp) * SCALE;
            if total > SCALE * SCALE / 2 {
                return bad("rates add up to more than half of the trade");
            }
        }
        Ok(())
    }

    /// Fixed order; the record and the canonical bytes both use it.
    pub(super) fn fields(&self) -> [u64; 12] {
        [
            self.brokerage_flat_paise,
            self.brokerage_rate,
            self.stt_buy_rate,
            self.stt_sell_rate,
            self.exchange_rate,
            self.sebi_rate,
            self.stamp_buy_rate,
            self.stamp_sell_rate,
            self.gst_rate,
            self.squareoff_fee_paise,
            self.exit_order_fixed_paise,
            u64::from(self.charge_each_fill),
        ]
    }

    pub fn canon(&self, c: &mut Canon) {
        c.str("floor-charges-v1");
        for v in self.fields() {
            c.u64(v);
        }
    }

    /// Charge on one executed order (or one fill, when fills are charged
    /// separately). It never falls as the value rises, and splitting a value
    /// never makes the total smaller; every reserve below relies on both.
    pub fn order_charge(&self, side: Side, value: i128) -> Result<i128, Refusal> {
        let (stt, stamp) = match side {
            Side::Buy => (self.stt_buy_rate, self.stamp_buy_rate),
            Side::Sell => (self.stt_sell_rate, self.stamp_sell_rate),
        };
        let brokerage =
            part(value, self.brokerage_rate)?.min(i128::from(self.brokerage_flat_paise));
        let taxed = add(
            brokerage,
            add(
                part(value, self.exchange_rate)?,
                part(value, self.sebi_rate)?,
            )?,
        )?;
        let duties = add(part(value, stt)?, part(value, stamp)?)?;
        add(add(taxed, part(taxed, self.gst_rate)?)?, duties)
    }

    /// Worst case: every single share fills, and is charged, on its own.
    pub fn worst_charge(&self, side: Side, qty: u64, price: u64) -> Result<i128, Refusal> {
        mul(i128::from(qty), self.order_charge(side, i128::from(price))?)
    }

    /// The least that selling one share at `limit` or better can bring in after
    /// its own charge. Negative when the charge is larger than the price.
    pub fn worst_unit_net(&self, limit: u64) -> Result<i128, Refusal> {
        let mut worst = i128::MAX;
        for step in 0..=SEARCH_WINDOW {
            let price = i128::from(limit) + i128::from(step);
            worst = worst.min(sub(price, self.order_charge(Side::Sell, price)?)?);
        }
        Ok(worst)
    }

    /// The most cash that selling one share can cost, over every price.
    pub fn worst_unit_exit_loss(&self) -> Result<i128, Refusal> {
        Ok((-self.worst_unit_net(1)?).max(0))
    }

    pub fn squareoff_fee(&self) -> Result<i128, Refusal> {
        let fee = i128::from(self.squareoff_fee_paise);
        add(fee, part(fee, self.gst_rate)?)
    }
}
