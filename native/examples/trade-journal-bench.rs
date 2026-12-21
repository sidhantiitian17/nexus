//! TRADE-03 bench: journaled submit latency (INTENT fsync + dispatch
//! to instant fixture + RESULT fsync) and journal replay on reopen.
//! Local disk on this VM; venue/network latency is separate.
#[path = "../src/trade.rs"]
#[allow(dead_code)]
mod trade;
use std::time::Instant;
use trade::{Executor, Order, OrderState, RiskEnvelope, Side, TradeBook};
struct Fill;
impl Executor for Fill {
    fn submit(&mut self, _o: &Order) -> OrderState {
        OrderState::Filled
    }
    fn status(&mut self, _id: &str) -> Option<OrderState> {
        Some(OrderState::Filled)
    }
}
fn pct(sorted: &[u128], p: f64) -> u128 {
    sorted[((sorted.len() as f64 - 1.0) * p).round() as usize]
}
fn main() {
    let n: u64 = std::env::args()
        .nth(1)
        .and_then(|a| a.parse().ok())
        .unwrap_or(200);
    let dir =
        std::env::temp_dir().join(format!("nexus-trade-journal-bench-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("trade.journal");
    let envelope = RiskEnvelope {
        allowed_symbols: vec!["RELIANCE".into()],
        max_notional_minor: u64::MAX / 4,
        max_qty_per_order: 100,
        max_orders: n + 1,
        price_band_bps: 200,
        expires_at: 2_000,
    };
    let mut book = TradeBook::open_journaled(envelope.clone(), &path).unwrap();
    let mut venue = Fill;
    let mut samples = Vec::new();
    for i in 0..n {
        let order = Order {
            client_order_id: format!("bench-{i}"),
            symbol: "RELIANCE".into(),
            side: Side::Buy,
            qty: 1,
            limit_price_minor: 250_000,
        };
        let preview = book.preview(&order, 250_000, 1_000).unwrap();
        let t = Instant::now();
        book.submit(&preview, 1_000, &mut venue).unwrap();
        samples.push(t.elapsed().as_nanos());
    }
    drop(book);
    let journal_bytes = std::fs::metadata(&path).unwrap().len();
    let t = Instant::now();
    let book = TradeBook::open_journaled(envelope, &path).unwrap();
    let replay_ns = t.elapsed().as_nanos();
    assert_eq!(
        book.receipt_state(&format!("bench-{}", n - 1)),
        Some(OrderState::Filled)
    );
    samples.sort_unstable();
    println!(
        "{}",
        serde_json::json!({
            "n": n, "journaledSubmitP50Ns": pct(&samples, 0.50), "journaledSubmitP99Ns": pct(&samples, 0.99),
            "journalBytes": journal_bytes, "bytesPerOrder": journal_bytes / n,
            "replayNs": replay_ns, "records": 2 * n + 1,
        })
    );
    let _ = std::fs::remove_dir_all(&dir);
}
