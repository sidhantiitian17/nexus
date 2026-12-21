//! TRADE-01 bench: deterministic decision latency of the trade core.
//! Preview (risk validation + hash), submit decision against an
//! instant-fill local fixture, duplicate submit (idempotency hit), and
//! adversarial out-of-envelope previews that must all reject.
//! This measures Nexus-side decision time only — venue/network latency
//! is separate and, on a laptop, dominant. Prints one JSON line.

#[path = "../src/trade.rs"]
#[allow(dead_code)]
mod trade;

use std::collections::HashMap;
use std::time::Instant;
use trade::{Executor, Order, OrderState, RiskEnvelope, Side, TradeBook};

struct InstantFill {
    submits: usize,
}
impl Executor for InstantFill {
    fn submit(&mut self, _order: &Order) -> OrderState {
        self.submits += 1;
        OrderState::Filled
    }
    fn status(&mut self, _id: &str) -> Option<OrderState> {
        Some(OrderState::Filled)
    }
}

fn pct(sorted: &[u128], p: f64) -> u128 {
    let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[idx]
}
fn stats(mut xs: Vec<u128>) -> String {
    xs.sort_unstable();
    format!(
        "{{\"p50Ns\":{},\"p95Ns\":{},\"p99Ns\":{},\"maxNs\":{}}}",
        pct(&xs, 0.50),
        pct(&xs, 0.95),
        pct(&xs, 0.99),
        xs[xs.len() - 1]
    )
}

fn main() {
    let n = 20_000usize;
    let envelope = RiskEnvelope {
        allowed_symbols: vec!["RELIANCE".into()],
        max_notional_minor: u64::MAX / 4,
        max_qty_per_order: 100,
        max_orders: u64::MAX / 4,
        price_band_bps: 200,
        expires_at: u64::MAX / 2,
    };
    let order = |i: usize| Order {
        client_order_id: format!("bench-{i}"),
        symbol: "RELIANCE".into(),
        side: Side::Buy,
        qty: 2,
        limit_price_minor: 250_000,
    };

    let mut book = TradeBook::new(envelope.clone());
    let mut preview_ns = Vec::with_capacity(n);
    let mut previews = Vec::with_capacity(n);
    for i in 0..n {
        let t = Instant::now();
        let p = book.preview(&order(i), 250_000, 1_000).unwrap();
        preview_ns.push(t.elapsed().as_nanos());
        previews.push(p);
    }

    let mut fx = InstantFill { submits: 0 };
    let mut submit_ns = Vec::with_capacity(n);
    for p in &previews {
        let t = Instant::now();
        book.submit(p, 1_000, &mut fx).unwrap();
        submit_ns.push(t.elapsed().as_nanos());
    }
    assert_eq!(fx.submits, n);

    let mut dup_ns = Vec::with_capacity(n);
    for p in &previews {
        let t = Instant::now();
        let r = book.submit(p, 1_000, &mut fx).unwrap();
        dup_ns.push(t.elapsed().as_nanos());
        assert!(r.duplicate);
    }
    assert_eq!(fx.submits, n, "duplicates never reached venue");

    // Adversarial: every out-of-envelope preview must reject.
    let mut rejected = 0usize;
    let mut reject_ns = Vec::with_capacity(n);
    for i in 0..n {
        let mut o = order(i);
        match i % 4 {
            0 => o.symbol = "DOGE".into(),
            1 => o.qty = 10_000,
            2 => o.limit_price_minor = 999_999,
            _ => o.limit_price_minor = 0,
        }
        let t = Instant::now();
        if book.preview(&o, 250_000, 1_000).is_err() {
            rejected += 1;
        }
        reject_ns.push(t.elapsed().as_nanos());
    }

    let mut seen = HashMap::new();
    for p in &previews {
        seen.insert(p.preview_id.clone(), ());
    }
    println!(
        "{{\"n\":{},\"preview\":{},\"submitDecision\":{},\"duplicateSubmit\":{},\"adversarialReject\":{},\"adversarialRejected\":{},\"venueSubmits\":{},\"uniquePreviewIds\":{}}}",
        n,
        stats(preview_ns),
        stats(submit_ns),
        stats(dup_ns),
        stats(reject_ns),
        rejected,
        fx.submits,
        seen.len()
    );
}
