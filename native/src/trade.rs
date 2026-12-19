//! TRADE-01: deterministic trade-execution core (local fixture only).
//!
//! Neev, asli broker nahi: order preview risk envelope se bandha hai,
//! submit client_order_id par idempotent hai (duplicate kabhi execute
//! nahi hota), UNKNOWN par resubmit kabhi nahi — sirf reconcile, aur
//! kill switch naye submits fail-closed rokta hai. Saara paisa integer
//! minor units (paise), price bhi integer — float kahin nahi, isliye
//! preview id aur notional har machine par byte-identical.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Side {
    Buy,
    Sell,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Order {
    pub client_order_id: String,
    pub symbol: String,
    pub side: Side,
    pub qty: u64,
    /// Limit price, integer minor units per share. 0 = invalid (no market
    /// orders in v1: unbounded price = unbounded risk).
    pub limit_price_minor: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RiskEnvelope {
    pub allowed_symbols: Vec<String>,
    pub max_notional_minor: u64,
    pub max_qty_per_order: u64,
    pub max_orders: u64,
    /// Max deviation of limit price from reference price, basis points.
    pub price_band_bps: u64,
    pub expires_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub preview_id: String,
    pub order: Order,
    pub notional_minor: u64,
    pub reference_price_minor: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum OrderState {
    Filled,
    Rejected,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    pub client_order_id: String,
    pub state: OrderState,
    pub notional_minor: u64,
    pub duplicate: bool,
}

/// Venue abstraction. Local fixture implements this in tests/proofs;
/// a real broker adapter must honour client_order_id idempotency and
/// status query, or UNKNOWN can never reconcile safely.
pub trait Executor {
    fn submit(&mut self, order: &Order) -> OrderState;
    fn status(&mut self, client_order_id: &str) -> Option<OrderState>;
}

pub struct TradeBook {
    envelope: RiskEnvelope,
    receipts: HashMap<String, Receipt>,
    committed_notional_minor: u64,
    submitted_orders: u64,
    killed: bool,
}

impl TradeBook {
    pub fn new(envelope: RiskEnvelope) -> Self {
        Self {
            envelope,
            receipts: HashMap::new(),
            committed_notional_minor: 0,
            submitted_orders: 0,
            killed: false,
        }
    }

    pub fn kill(&mut self) {
        self.killed = true;
    }
    pub fn is_killed(&self) -> bool {
        self.killed
    }
    pub fn committed_notional_minor(&self) -> u64 {
        self.committed_notional_minor
    }

    fn validate(&self, order: &Order, reference_price_minor: u64, now: u64) -> Result<u64, String> {
        if order.client_order_id.is_empty() || order.client_order_id.len() > 64 {
            return Err("TRADE_BAD_ORDER_ID".into());
        }
        if now > self.envelope.expires_at {
            return Err("TRADE_ENVELOPE_EXPIRED".into());
        }
        if !self
            .envelope
            .allowed_symbols
            .iter()
            .any(|s| s == &order.symbol)
        {
            return Err("TRADE_SYMBOL_NOT_ALLOWED".into());
        }
        if order.qty == 0 || order.qty > self.envelope.max_qty_per_order {
            return Err("TRADE_QTY_CAP".into());
        }
        if order.limit_price_minor == 0 || reference_price_minor == 0 {
            return Err("TRADE_NO_LIMIT_PRICE".into());
        }
        // Price band in integer bps: |limit-ref| * 10000 <= ref * band.
        let diff = order.limit_price_minor.abs_diff(reference_price_minor) as u128;
        if diff * 10_000 > reference_price_minor as u128 * self.envelope.price_band_bps as u128 {
            return Err("TRADE_PRICE_BAND".into());
        }
        let notional = order
            .qty
            .checked_mul(order.limit_price_minor)
            .ok_or("TRADE_NOTIONAL_OVERFLOW")?;
        if self.committed_notional_minor.saturating_add(notional) > self.envelope.max_notional_minor
        {
            return Err("TRADE_NOTIONAL_CAP".into());
        }
        if self.submitted_orders >= self.envelope.max_orders {
            return Err("TRADE_ORDER_COUNT_CAP".into());
        }
        Ok(notional)
    }

    pub fn preview(
        &self,
        order: &Order,
        reference_price_minor: u64,
        now: u64,
    ) -> Result<Preview, String> {
        let notional_minor = self.validate(order, reference_price_minor, now)?;
        let canonical = serde_json::to_string(&(order, reference_price_minor, notional_minor))
            .unwrap_or_default();
        let digest = ring::digest::digest(&ring::digest::SHA256, canonical.as_bytes());
        let preview_id = digest
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()[..16]
            .to_string();
        Ok(Preview {
            preview_id,
            order: order.clone(),
            notional_minor,
            reference_price_minor,
        })
    }

    pub fn submit<E: Executor>(
        &mut self,
        preview: &Preview,
        now: u64,
        executor: &mut E,
    ) -> Result<Receipt, String> {
        // Idempotency first: a known client_order_id never re-executes,
        // even after kill/expiry — the venue already has it.
        if let Some(existing) = self.receipts.get(&preview.order.client_order_id) {
            let mut r = existing.clone();
            r.duplicate = true;
            return Ok(r);
        }
        if self.killed {
            return Err("TRADE_KILL_SWITCH".into());
        }
        // Re-validate at dispatch: envelope state may have moved since
        // preview (other orders filled, expiry passed).
        let notional = self.validate(&preview.order, preview.reference_price_minor, now)?;
        if notional != preview.notional_minor {
            return Err("TRADE_PREVIEW_MISMATCH".into());
        }
        // Commit before dispatch: Unknown still holds notional until
        // reconcile proves Rejected. Fail-closed on money.
        self.committed_notional_minor += notional;
        self.submitted_orders += 1;
        let state = executor.submit(&preview.order);
        if state == OrderState::Rejected {
            self.committed_notional_minor -= notional;
        }
        let receipt = Receipt {
            client_order_id: preview.order.client_order_id.clone(),
            state,
            notional_minor: notional,
            duplicate: false,
        };
        self.receipts
            .insert(receipt.client_order_id.clone(), receipt.clone());
        Ok(receipt)
    }

    pub fn reconcile<E: Executor>(
        &mut self,
        client_order_id: &str,
        executor: &mut E,
    ) -> Result<Receipt, String> {
        let existing = self
            .receipts
            .get(client_order_id)
            .cloned()
            .ok_or("TRADE_UNKNOWN_ORDER")?;
        if existing.state != OrderState::Unknown {
            return Ok(existing);
        }
        // Probe only. No probe answer = stay Unknown, never resubmit.
        match executor.status(client_order_id) {
            Some(OrderState::Filled) => {
                let mut r = existing;
                r.state = OrderState::Filled;
                self.receipts.insert(client_order_id.into(), r.clone());
                Ok(r)
            }
            Some(OrderState::Rejected) => {
                self.committed_notional_minor -= existing.notional_minor;
                let mut r = existing;
                r.state = OrderState::Rejected;
                self.receipts.insert(client_order_id.into(), r.clone());
                Ok(r)
            }
            _ => Ok(existing),
        }
    }
}

/// Local fixture venue for `nexus trade demo`: first submit ack is lost
/// (Unknown, venue actually filled), rest fill instantly. No real
/// broker, no real money — this proves the core semantics end to end.
struct DemoVenue {
    submits: usize,
    venue: HashMap<String, OrderState>,
}
impl Executor for DemoVenue {
    fn submit(&mut self, order: &Order) -> OrderState {
        self.submits += 1;
        self.venue
            .insert(order.client_order_id.clone(), OrderState::Filled);
        if self.submits == 1 {
            OrderState::Unknown
        } else {
            OrderState::Filled
        }
    }
    fn status(&mut self, client_order_id: &str) -> Option<OrderState> {
        self.venue.get(client_order_id).copied()
    }
}

pub fn run_trade_mode(args: &[String]) -> std::process::ExitCode {
    if args.first().map(String::as_str) != Some("demo") {
        eprintln!("usage: nexus trade demo");
        return std::process::ExitCode::from(2);
    }
    let envelope = RiskEnvelope {
        allowed_symbols: vec!["RELIANCE".into()],
        max_notional_minor: 1_000_000,
        max_qty_per_order: 100,
        max_orders: 3,
        price_band_bps: 200,
        expires_at: 2_000,
    };
    let mut book = TradeBook::new(envelope);
    let mut venue = DemoVenue {
        submits: 0,
        venue: HashMap::new(),
    };
    let order = Order {
        client_order_id: "demo-1".into(),
        symbol: "RELIANCE".into(),
        side: Side::Buy,
        qty: 2,
        limit_price_minor: 250_000,
    };
    let preview = book.preview(&order, 250_000, 1_000).unwrap();
    let first = book.submit(&preview, 1_000, &mut venue).unwrap();
    let dup = book.submit(&preview, 1_000, &mut venue).unwrap();
    let reconciled = book.reconcile("demo-1", &mut venue).unwrap();
    book.kill();
    let order2 = Order {
        client_order_id: "demo-2".into(),
        ..order.clone()
    };
    let preview2 = book.preview(&order2, 250_000, 1_000).unwrap();
    let after_kill = book.submit(&preview2, 1_000, &mut venue);
    let out = serde_json::json!({
        "fixture": "local-demo-venue",
        "realMoney": false,
        "previewId": preview.preview_id,
        "notionalMinor": preview.notional_minor,
        "first": first,
        "duplicate": dup,
        "reconciled": reconciled,
        "venueSubmits": venue.submits,
        "afterKill": after_kill.err(),
        "committedNotionalMinor": book.committed_notional_minor(),
        "killed": book.is_killed(),
    });
    println!("{out}");
    let ok = first.state == OrderState::Unknown
        && dup.duplicate
        && reconciled.state == OrderState::Filled
        && venue.submits == 1;
    if ok {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope() -> RiskEnvelope {
        RiskEnvelope {
            allowed_symbols: vec!["RELIANCE".into(), "TCS".into()],
            max_notional_minor: 1_000_000, // Rs 10,000
            max_qty_per_order: 100,
            max_orders: 3,
            price_band_bps: 200, // 2%
            expires_at: 2_000,
        }
    }
    fn order(id: &str) -> Order {
        Order {
            client_order_id: id.into(),
            symbol: "RELIANCE".into(),
            side: Side::Buy,
            qty: 2,
            limit_price_minor: 250_000, // Rs 2,500.00
        }
    }

    struct Fixture {
        submits: usize,
        script: Vec<OrderState>,
        venue: HashMap<String, OrderState>,
    }
    impl Fixture {
        fn new(script: Vec<OrderState>) -> Self {
            Self {
                submits: 0,
                script,
                venue: HashMap::new(),
            }
        }
    }
    impl Executor for Fixture {
        fn submit(&mut self, order: &Order) -> OrderState {
            self.submits += 1;
            let state = if self.script.is_empty() {
                OrderState::Filled
            } else {
                self.script.remove(0)
            };
            // Venue actually filled even when the ack was lost (Unknown).
            let venue_state = if state == OrderState::Unknown {
                OrderState::Filled
            } else {
                state
            };
            self.venue
                .insert(order.client_order_id.clone(), venue_state);
            state
        }
        fn status(&mut self, client_order_id: &str) -> Option<OrderState> {
            self.venue.get(client_order_id).copied()
        }
    }

    #[test]
    fn preview_is_deterministic_and_integer_exact() {
        let book = TradeBook::new(envelope());
        let a = book.preview(&order("o1"), 250_000, 1_000).unwrap();
        let b = book.preview(&order("o1"), 250_000, 1_000).unwrap();
        assert_eq!(a.preview_id, b.preview_id);
        assert_eq!(a.notional_minor, 500_000); // 2 x 250000
    }

    #[test]
    fn preview_rejects_out_of_envelope_orders() {
        let book = TradeBook::new(envelope());
        let mut o = order("x");
        o.symbol = "DOGE".into();
        assert!(
            book.preview(&o, 250_000, 1_000).is_err(),
            "symbol allowlist"
        );
        let mut o = order("x");
        o.qty = 101;
        assert!(book.preview(&o, 250_000, 1_000).is_err(), "qty cap");
        let mut o = order("x");
        o.qty = 0;
        assert!(book.preview(&o, 250_000, 1_000).is_err(), "zero qty");
        let mut o = order("x");
        o.limit_price_minor = 0;
        assert!(book.preview(&o, 250_000, 1_000).is_err(), "no market order");
        // 3% above reference, band is 2%
        let mut o = order("x");
        o.limit_price_minor = 257_500;
        assert!(book.preview(&o, 250_000, 1_000).is_err(), "price band");
        assert!(
            book.preview(&order("x"), 250_000, 2_001).is_err(),
            "expired"
        );
        assert!(
            book.preview(&order(""), 250_000, 1_000).is_err(),
            "empty id"
        );
    }

    #[test]
    fn submit_is_idempotent_duplicate_never_reexecutes() {
        let mut book = TradeBook::new(envelope());
        let mut fx = Fixture::new(vec![]);
        let p = book.preview(&order("o1"), 250_000, 1_000).unwrap();
        let r1 = book.submit(&p, 1_000, &mut fx).unwrap();
        let r2 = book.submit(&p, 1_000, &mut fx).unwrap();
        assert_eq!(r1.state, OrderState::Filled);
        assert!(!r1.duplicate && r2.duplicate);
        assert_eq!(fx.submits, 1, "venue saw exactly one submit");
        assert_eq!(book.committed_notional_minor(), 500_000);
    }

    #[test]
    fn cumulative_notional_and_order_count_caps_hold() {
        let mut book = TradeBook::new(envelope());
        let mut fx = Fixture::new(vec![]);
        for i in 0..2 {
            let mut o = order(&format!("o{i}"));
            o.qty = 2; // 500k each, total = envelope exactly
            let p = book.preview(&o, 250_000, 1_000).unwrap();
            book.submit(&p, 1_000, &mut fx).unwrap();
        }
        let mut o = order("o3");
        o.qty = 1;
        let p = book.preview(&o, 250_000, 1_000);
        assert!(p.is_err(), "third order breaches cumulative notional");
    }

    #[test]
    fn unknown_reconciles_without_resubmit() {
        let mut book = TradeBook::new(envelope());
        let mut fx = Fixture::new(vec![OrderState::Unknown]);
        let mut o = order("o1");
        o.qty = 2;
        let p = book.preview(&o, 250_000, 1_000).unwrap();
        let r = book.submit(&p, 1_000, &mut fx).unwrap();
        assert_eq!(r.state, OrderState::Unknown);
        // Duplicate submit while unknown: still no second venue call.
        let r2 = book.submit(&p, 1_000, &mut fx).unwrap();
        assert!(r2.duplicate && fx.submits == 1);
        let r3 = book.reconcile("o1", &mut fx).unwrap();
        assert_eq!(r3.state, OrderState::Filled);
        assert_eq!(fx.submits, 1, "reconcile never resubmits");
    }

    #[test]
    fn kill_switch_blocks_new_submits_but_not_reconcile() {
        let mut book = TradeBook::new(envelope());
        let mut fx = Fixture::new(vec![OrderState::Unknown]);
        let mut o = order("o1");
        o.qty = 2;
        let p = book.preview(&o, 250_000, 1_000).unwrap();
        book.submit(&p, 1_000, &mut fx).unwrap();
        book.kill();
        assert!(book.is_killed());
        let mut o2 = order("o2");
        o2.qty = 1;
        let p2 = book.preview(&o2, 250_000, 1_000).unwrap();
        assert!(book.submit(&p2, 1_000, &mut fx).is_err(), "killed");
        assert_eq!(fx.submits, 1);
        let r = book.reconcile("o1", &mut fx).unwrap();
        assert_eq!(r.state, OrderState::Filled, "reconcile survives kill");
    }

    #[test]
    fn rejected_order_releases_notional() {
        let mut book = TradeBook::new(envelope());
        let mut fx = Fixture::new(vec![OrderState::Rejected]);
        let mut o = order("o1");
        o.qty = 4; // 1_000_000 = whole envelope
        let p = book.preview(&o, 250_000, 1_000).unwrap();
        let r = book.submit(&p, 1_000, &mut fx).unwrap();
        assert_eq!(r.state, OrderState::Rejected);
        assert_eq!(book.committed_notional_minor(), 0);
        // Envelope free again for a fresh order id.
        let mut fx2 = Fixture::new(vec![]);
        let mut o2 = order("o2");
        o2.qty = 4;
        let p2 = book.preview(&o2, 250_000, 1_000).unwrap();
        assert_eq!(
            book.submit(&p2, 1_000, &mut fx2).unwrap().state,
            OrderState::Filled
        );
    }
}
