use super::super::types::{Canon, HashFn, OrderIntent, Side, Tick};
use super::*;
use std::cell::Cell;

type Gate = fn(i128, i128, i128, i128, i128) -> bool;
thread_local! {
    pub(super) static WRONG_GATE: Cell<Option<Gate>> = const { Cell::new(None) };
}

// Not cryptographic; it only has to change when the input does.
fn toy_hash(data: &[u8]) -> [u8; 32] {
    let mut out = [0; 32];
    for (lane, chunk) in out.chunks_mut(8).enumerate() {
        let mut h = 0xcbf2_9ce4_8422_2325_u64 ^ lane as u64;
        for b in data {
            h = (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
        }
        chunk.copy_from_slice(&h.to_be_bytes());
    }
    out
}
const HASH: HashFn = toy_hash;

const FLOOR: i128 = 2_000;

fn table() -> ChargeTable {
    ChargeTable::paper_intraday_default()
}
fn policy(capital: u64, max_loss: u64, fee: bool) -> FloorPolicy {
    FloorPolicy::new(capital, max_loss, 6_000, 3, fee, Mode::Paper).unwrap()
}
/// Rs 100 in, at most Rs 80 lost, square-off fee not reserved.
fn rs100() -> FloorBook {
    FloorBook::new(policy(10_000, 8_000, false), table()).unwrap()
}
fn order(id: &str, symbol: &str, side: Side, qty: u64, limit: u64) -> OrderIntent {
    OrderIntent {
        client_order_id: id.into(),
        symbol: symbol.into(),
        side,
        qty,
        limit_paise: limit,
    }
}
fn buy(id: &str, qty: u64, limit: u64) -> OrderIntent {
    order(id, "AAA", Side::Buy, qty, limit)
}
fn sell(id: &str, qty: u64, limit: u64) -> OrderIntent {
    order(id, "AAA", Side::Sell, qty, limit)
}
fn tick(symbol: &str, price: u64) -> Tick {
    Tick {
        symbol: symbol.into(),
        price_paise: price,
        volume: 0,
        ts_ms: 0,
    }
}
fn code<T: std::fmt::Debug>(r: Result<T, Refusal>) -> &'static str {
    r.unwrap_err().code
}
/// The highest limit at which `qty` shares still pass.
fn largest_limit(b: &FloorBook, symbol: &str, qty: u64) -> u64 {
    let (mut low, mut high) = (0, 1 << 40);
    while high - low > 1 {
        let mid = (low + high) / 2;
        let ok = b
            .clone()
            .reserve_buy(&order("probe", symbol, Side::Buy, qty, mid));
        if ok.is_ok() {
            low = mid
        } else {
            high = mid
        }
    }
    low
}
/// A book holding `qty` AAA bought at `price`.
fn holding(b: &mut FloorBook, qty: u64, price: u64) {
    b.reserve_buy(&buy("b0", qty, price)).unwrap();
    b.on_fill("b0", qty, price).unwrap();
}
fn reload(b: &FloorBook) -> FloorBook {
    FloorBook::from_record(&b.to_record(HASH), &b.policy, &b.table, HASH).unwrap()
}

// ---- the floor under named disasters ----

#[test]
fn everything_deployed_then_price_zero_keeps_the_floor() {
    let mut b = rs100();
    let limit = largest_limit(&b, "AAA", 1);
    assert!((7_900..8_000).contains(&limit), "really deployed: {limit}");
    assert_eq!(code(b.reserve_buy(&buy("x", 1, limit + 1))), "FLOOR_BREACH");
    b.reserve_buy(&buy("b", 1, limit)).unwrap();
    b.on_fill("b", 1, limit).unwrap();
    let report = b.mark(&[tick("AAA", 0)]);
    assert_eq!(report.status, Status::Rescue);
    assert_eq!(report.exit, [("AAA".to_string(), 1)]);
    assert!(b.cash() >= FLOOR && b.equity() >= FLOOR);
    b.reserve_sell(&sell("s", 1, 1)).unwrap();
    b.on_fill("s", 1, 1).unwrap();
    assert!(b.cash() >= FLOOR, "even the exit charge fits: {}", b.cash());
    assert!(b.price_floor_held() && b.all_charges_floor_held());
}

#[test]
fn gap_past_the_rescue_level_still_rescues_above_the_floor() {
    let mut b = rs100();
    holding(&mut b, 10, 700);
    assert_eq!(b.mark(&[tick("AAA", 690)]).status, Status::Trading);
    let report = b.mark(&[tick("AAA", 3)]); // never traded near the level
    assert_eq!(report.status, Status::Rescue);
    assert!(report.loss_paise > 4_800 && report.equity_paise >= FLOOR);
    assert_eq!(code(b.reserve_buy(&buy("n", 1, 5))), "FLOOR_RESCUE");
    b.reserve_sell(&sell("s", 10, 1)).unwrap();
    b.on_fill("s", 10, 3).unwrap();
    assert!(b.cash() >= FLOOR);
}

#[test]
fn rescue_starts_exactly_at_its_level_and_cancels_open_buys() {
    let mut b = rs100();
    holding(&mut b, 1, 6_000); // charge 6 + 1 + 1 + 1 + 2
    b.reserve_buy(&buy("open", 1, 1_000)).unwrap();
    let charge = b.charges_paid() as u64;
    assert_eq!(charge, 6 + 1 + 1 + 1 + 2);
    let above = 6_000 + charge - 4_800 + 1;
    assert_eq!(b.mark(&[tick("AAA", above)]).status, Status::Trading);
    let report = b.mark(&[tick("AAA", above - 1)]);
    assert_eq!((report.status, report.loss_paise), (Status::Rescue, 4_800));
    assert_eq!(report.cancel, ["open"]);
    // A bounce does not reopen buying within the day.
    assert_eq!(b.mark(&[tick("AAA", 9_000)]).status, Status::Rescue);
}

#[test]
fn circuit_lock_with_no_exit_keeps_the_floor() {
    let mut b = rs100();
    holding(&mut b, 1, 7_900);
    for (n, price) in [7_110, 6_399, 5_759, 0].into_iter().enumerate() {
        b.mark(&[tick("AAA", price)]);
        let id = format!("s{n}");
        b.reserve_sell(&sell(&id, 1, price.max(1))).unwrap();
        b.on_cancel(&id, 0).unwrap(); // nobody bought
    }
    assert_eq!(b.held("AAA"), 1);
    assert!(b.cash() >= FLOOR && b.price_floor_held());
}

#[test]
fn many_partial_fills_charged_one_by_one_keep_the_floor() {
    for each in [false, true] {
        let mut t = table();
        t.charge_each_fill = each;
        let mut b = FloorBook::new(policy(10_000, 8_000, false), t).unwrap();
        let limit = largest_limit(&b, "AAA", 50);
        b.reserve_buy(&buy("b", 50, limit)).unwrap();
        for n in 1..=50 {
            assert_eq!(b.on_fill("b", n, limit), Ok(EventOutcome::Applied));
        }
        b.mark(&[tick("AAA", 0)]);
        b.reserve_sell(&sell("s", 50, 1)).unwrap();
        for n in 1..=50 {
            b.on_fill("s", n, 1).unwrap();
        }
        assert!(b.cash() >= FLOOR, "{each}: {}", b.cash());
    }
}

#[test]
fn interleaved_orders_cannot_promise_the_same_money_twice() {
    let mut b = rs100();
    b.reserve_buy(&buy("a", 1, 4_000)).unwrap();
    b.reserve_buy(&order("b", "BBB", Side::Buy, 1, 3_900))
        .unwrap();
    assert_eq!(b.cash(), 10_000, "nothing filled yet");
    let late = order("c", "CCC", Side::Buy, 1, 100);
    assert_eq!(code(b.reserve_buy(&late)), "FLOOR_BREACH");
    b.on_fill("a", 1, 4_000).unwrap();
    assert_eq!(code(b.reserve_buy(&late)), "FLOOR_BREACH");
    b.on_cancel("b", 0).unwrap();
    b.reserve_buy(&late).unwrap();
}

#[test]
fn lost_ack_stays_reserved_and_a_late_fill_is_covered() {
    let mut b = rs100();
    b.reserve_buy(&buy("a", 1, 7_900)).unwrap();
    assert_eq!(code(b.charge_squareoff("AAA")), "FLOOR_NO_POSITION");
    b.on_unknown("a").unwrap();
    assert_eq!(b.unknown_orders(), ["a"]);
    assert_eq!(code(b.reserve_buy(&buy("a2", 1, 7_900))), "FLOOR_BREACH");
    assert_eq!(b.on_fill("a", 1, 7_900), Ok(EventOutcome::Applied));
    b.mark(&[tick("AAA", 0)]);
    assert!(b.cash() >= FLOOR);
    assert!(b.unknown_orders().is_empty());
}

#[test]
fn crash_and_restart_mid_trade_loses_nothing() {
    let mut b = rs100();
    b.reserve_buy(&buy("a", 10, 500)).unwrap();
    b.on_fill("a", 4, 490).unwrap();
    b.on_unknown("a").unwrap();
    b.reserve_sell(&sell("s", 2, 480)).unwrap();
    let mut c = reload(&b);
    assert_eq!(b, c);
    let mut heard = b.clone();
    heard.on_fill("a", 5, 490).unwrap();
    assert!(heard.unknown_orders().is_empty(), "a fill is an answer");
    // The reservation survived, so the same buy is refused by both.
    let more = order("m", "BBB", Side::Buy, 1, 3_500);
    assert_eq!(code(b.reserve_buy(&more)), "FLOOR_BREACH");
    assert_eq!(code(c.reserve_buy(&more)), "FLOOR_BREACH");
    assert_eq!(c.on_fill("a", 4, 490), Ok(EventOutcome::Duplicate));
    assert_eq!(c.on_fill("a", 10, 500), Ok(EventOutcome::Applied));
    assert_eq!(c.held("AAA"), 10);
}

#[test]
fn profit_then_loss_is_measured_from_the_original_capital() {
    let mut b = rs100();
    holding(&mut b, 1, 7_000);
    let top = b.mark(&[tick("AAA", 20_000)]);
    assert!(top.loss_paise < 0);
    // Far below the peak, still above the level counted from the capital.
    assert_eq!(b.mark(&[tick("AAA", 2_300)]).status, Status::Trading);
    assert_eq!(b.mark(&[tick("AAA", 2_000)]).status, Status::Rescue);
    assert!(b.cash() >= FLOOR);
}

// ---- charges ----

#[test]
fn charges_round_up_and_match_a_hand_calculation() {
    let t = table();
    // Rs 1,000: brokerage 100, exchange 2.97, SEBI 0.1, stamp 3, GST on 104.
    assert_eq!(t.order_charge(Side::Buy, 100_000), Ok(100 + 3 + 1 + 3 + 19));
    // The sell pays STT 25 and no stamp duty.
    assert_eq!(
        t.order_charge(Side::Sell, 100_000),
        Ok(100 + 3 + 1 + 25 + 19)
    );
    // Rs 1,00,000: 10 bps would be Rs 100, so the flat Rs 20 applies.
    assert_eq!(
        t.order_charge(Side::Buy, 10_000_000),
        Ok(2_000 + 297 + 10 + 300 + 416)
    );
    assert_eq!(t.order_charge(Side::Buy, 0), Ok(0));
    assert_eq!(t.squareoff_fee(), Ok(8_850));
    let mut high = table();
    high.exchange_rate = 4_500_000; // with GST, over half
    assert_eq!(code(high.validate()), "FLOOR_BAD_CHARGES");
    high.exchange_rate = u64::MAX;
    assert_eq!(code(high.validate()), "FLOOR_BAD_CHARGES");
}

#[test]
fn one_order_in_parts_is_charged_once_unless_the_table_says_otherwise() {
    let mut t = table();
    let paid = |t: &ChargeTable| {
        let mut b = FloorBook::new(policy(1_000_000, 800_000, false), t.clone()).unwrap();
        b.reserve_buy(&buy("b", 10, 10_000)).unwrap();
        for n in 1..=10 {
            b.on_fill("b", n, 10_000).unwrap();
        }
        b.charges_paid()
    };
    assert_eq!(paid(&t), t.order_charge(Side::Buy, 100_000).unwrap());
    t.charge_each_fill = true;
    assert_eq!(paid(&t), t.worst_charge(Side::Buy, 10, 10_000).unwrap());
}

#[test]
fn splitting_an_order_never_costs_less_and_the_worst_exit_loss_is_exact() {
    let t = table();
    for side in [Side::Buy, Side::Sell] {
        for (a, b) in [
            (1, 1),
            (7, 993),
            (999, 1_001),
            (1_999_999, 5),
            (3_000_000, 3_000_000),
        ] {
            let split = t.order_charge(side, a).unwrap() + t.order_charge(side, b).unwrap();
            assert!(t.order_charge(side, a + b).unwrap() <= split);
        }
    }
    // One paisa sold pays five one-paisa round-ups.
    assert_eq!(t.worst_unit_exit_loss(), Ok(4));
    // Compared with trying every higher price one by one.
    let mut worst = i128::MAX;
    for price in (1..50_000).rev() {
        worst = worst.min(i128::from(price) - t.worst_charge(Side::Sell, 1, price).unwrap());
        if price < 49_000 {
            assert_eq!(t.worst_unit_net(price), Ok(worst), "{price}");
        }
    }
    assert_eq!(worst, -4);
}

#[test]
fn an_exit_that_costs_more_than_it_brings_is_held_and_reported() {
    let mut t = table();
    t.exit_order_fixed_paise = 100;
    let mut b = FloorBook::new(policy(10_000, 8_000, false), t).unwrap();
    holding(&mut b, 10, 700);
    b.mark(&[tick("AAA", 1)]);
    for n in 1..=3 {
        let id = format!("s{n}");
        b.reserve_sell(&sell(&id, 1, 1)).unwrap();
        b.on_fill(&id, 1, 1).unwrap();
    }
    let cash = b.cash();
    assert_eq!(
        code(b.reserve_sell(&sell("s4", 7, 1))),
        "EXIT_NOT_WORTH_CHARGE"
    );
    assert_eq!((b.cash(), b.held("AAA")), (cash, 7));
    assert_eq!(b.not_worth_exit(), [("AAA".to_string(), 7)]);
    assert!(cash >= FLOOR);
    // Seven shares at 50 bring 350, but the first could fill alone.
    assert_eq!(
        code(b.reserve_sell(&sell("s5", 7, 50))),
        "EXIT_NOT_WORTH_CHARGE"
    );
    b.reserve_sell(&sell("s6", 7, 110)).unwrap();
    b.on_fill("s6", 1, 110).unwrap();
    assert!(b.cash() >= cash && b.not_worth_exit().is_empty());
}

#[test]
fn an_exit_order_that_never_filled_does_not_use_up_a_slot() {
    let mut b = rs100();
    holding(&mut b, 1, 7_000);
    for n in 0..20 {
        let id = format!("s{n}");
        b.reserve_sell(&sell(&id, 1, 1)).unwrap();
        b.on_cancel(&id, 0).unwrap();
    }
    assert_eq!(b.positions["AAA"].exit_slots, 3);
}

#[test]
fn buying_more_reserves_new_exit_orders_and_a_new_squareoff_fee() {
    let mut b = FloorBook::new(policy(100_000, 80_000, true), table()).unwrap();
    holding(&mut b, 10, 700);
    for n in 0..3 {
        let id = format!("s{n}");
        b.reserve_sell(&sell(&id, 1, 1)).unwrap();
        b.on_fill(&id, 1, 1).unwrap();
    }
    assert_eq!(
        code(b.reserve_sell(&sell("s3", 1, 1))),
        "EXIT_NOT_WORTH_CHARGE"
    );
    b.charge_squareoff("AAA").unwrap();
    assert_eq!(b.commitments(None).unwrap(), (0, 7 * 4));
    b.reserve_buy(&buy("b1", 1, 700)).unwrap();
    assert_eq!(b.commitments(None).unwrap().1, 8 * 4 + 8_850);
    b.reserve_sell(&sell("s4", 1, 1)).unwrap();
    b.charge_squareoff("AAA").unwrap();
    assert!(b.all_charges_floor_held());
}

#[test]
fn cancelling_a_part_filled_exit_does_not_grow_the_exit_reserve() {
    let mut t = table();
    t.exit_order_fixed_paise = 150;
    let mut b = FloorBook::new(policy(10_000, 8_000, false), t).unwrap();
    holding(&mut b, 5, 500);
    let reserve = |b: &FloorBook| b.commitments(None).unwrap().1;
    assert_eq!(reserve(&b), 5 * 4 + 3 * 150);
    b.reserve_sell(&sell("s", 5, 1)).unwrap();
    assert_eq!(reserve(&b), 5 * 4 + 3 * 150);
    b.on_fill("s", 1, 1).unwrap();
    assert_eq!(reserve(&b), 4 * 4 + 2 * 150);
    b.on_cancel("s", 1).unwrap();
    assert_eq!(reserve(&b), 4 * 4 + 2 * 150);
}

// ---- square-off fee ----

#[test]
fn rs100_with_the_fee_reserved_allows_no_trade_at_all() {
    let mut b = FloorBook::new(policy(10_000, 8_000, true), table()).unwrap();
    assert_eq!(code(b.reserve_buy(&buy("b", 1, 1))), "FLOOR_BREACH");
    b.close_day(Overnight::MustBeFlat).unwrap();
    assert_eq!(b.status(), Status::Ended);
}

#[test]
fn an_unreserved_fee_breaks_only_the_all_charges_result() {
    let mut b = rs100();
    holding(&mut b, 1, 7_000);
    assert_eq!(b.charge_squareoff("AAA"), Ok(8_850));
    assert!(b.cash() < 0);
    assert!(b.price_floor_held() && !b.all_charges_floor_held());
    assert_eq!(
        code(b.charge_squareoff("AAA")),
        "FLOOR_SQUAREOFF_ALREADY_CHARGED"
    );
    assert_eq!(code(b.charge_squareoff("ZZZ")), "FLOOR_NO_POSITION");
    // Winning the money back does not rewrite what happened.
    b.reserve_sell(&sell("s", 1, 90_000)).unwrap();
    b.on_fill("s", 1, 90_000).unwrap();
    assert!(b.cash() > 10_000 && !b.all_charges_floor_held());
    assert_eq!(reload(&b), b);
}

/// Unreachable through the API, so set by hand: the results must still notice.
#[test]
fn a_broken_floor_is_never_reported_as_held() {
    let mut b = rs100();
    b.cash = FLOOR - 1;
    b.settle();
    b.cash = 10_000;
    b.settle();
    assert!(!b.price_floor_held() && !b.all_charges_floor_held());
}

#[test]
fn a_reserved_fee_keeps_both_results_true() {
    let mut b = FloorBook::new(policy(50_000, 40_000, true), table()).unwrap();
    let limit = largest_limit(&b, "AAA", 1);
    assert!(limit > 30_000);
    holding(&mut b, 1, limit);
    b.mark(&[tick("AAA", 0)]);
    b.charge_squareoff("AAA").unwrap();
    assert!(b.cash() >= 10_000);
    assert!(b.price_floor_held() && b.all_charges_floor_held());
}

#[test]
fn leaving_the_fee_out_is_paper_only() {
    let other = FloorPolicy::new(10_000, 8_000, 6_000, 3, false, Mode::Other);
    assert_eq!(code(other), "FLOOR_FEE_RESERVE_REQUIRED");
    assert!(FloorPolicy::new(10_000, 8_000, 6_000, 3, true, Mode::Other).is_ok());
}

// ---- venue events ----

#[test]
fn no_short_and_no_leverage() {
    let mut b = rs100();
    assert_eq!(
        code(b.reserve_sell(&sell("s", 1, 10))),
        "SELL_EXCEEDS_HOLDING"
    );
    b.reserve_buy(&buy("b", 3, 100)).unwrap();
    assert_eq!(
        code(b.reserve_sell(&sell("s", 1, 10))),
        "SELL_EXCEEDS_HOLDING"
    );
    b.on_fill("b", 3, 100).unwrap();
    b.reserve_sell(&sell("s1", 2, 100)).unwrap();
    assert_eq!(
        code(b.reserve_sell(&sell("s2", 2, 100))),
        "SELL_EXCEEDS_HOLDING"
    );
    b.reserve_sell(&sell("s3", 1, 100)).unwrap();
    assert_eq!(code(b.reserve_buy(&sell("w", 1, 1))), "FLOOR_BAD_ORDER");
    assert_eq!(code(b.reserve_sell(&buy("w", 1, 1))), "FLOOR_BAD_ORDER");
}

#[test]
fn bad_orders_and_huge_numbers_are_refused_without_a_panic() {
    let mut b = rs100();
    for o in [
        buy("", 1, 1),
        buy("z", 0, 1),
        buy("z", 1, 0),
        buy("z", u64::MAX, u64::MAX),
        order("z", "", Side::Buy, 1, 1),
        order("z", &"S".repeat(65), Side::Buy, 1, 1),
    ] {
        assert_eq!(code(b.reserve_buy(&o)), "FLOOR_BAD_ORDER");
    }
    assert_eq!(
        code(b.reserve_buy(&buy("z", MAX_QTY, MAX_PRICE))),
        "FLOOR_BREACH"
    );
    holding(&mut b, 1, 100);
    b.mark(&[tick("AAA", u64::MAX)]);
    assert_eq!(
        code(b.reserve_buy(&buy("z", u64::MAX, 1))),
        "FLOOR_BAD_ORDER"
    );
    let huge = policy(MAX_CAPITAL, MAX_CAPITAL - 1, false);
    let mut h = FloorBook::new(huge, table()).unwrap();
    assert_eq!(
        code(h.reserve_buy(&buy("z", MAX_QTY + 1, 1))),
        "FLOOR_BAD_ORDER"
    );
    h.reserve_buy(&buy("a", MAX_QTY, 1)).unwrap();
    assert_eq!(code(h.reserve_buy(&buy("b", 1, 1))), "FLOOR_BAD_ORDER");
    h.on_fill("a", MAX_QTY, 1).unwrap();
    h.reserve_sell(&sell("s", 1, 1)).unwrap();
    assert_eq!(
        code(h.on_fill("s", 1, MAX_PRICE + 1)),
        "FLOOR_FILL_WORSE_THAN_LIMIT"
    );
    assert!(!buy_allowed(i128::MIN, 0, 1, 1, 1));
    assert!(!buy_allowed(0, i128::MIN, i128::MAX, i128::MAX, i128::MAX));
    assert!(!buy_allowed(0, 0, -1, 0, 0) && !buy_allowed(0, 0, 0, -1, 0));
    assert!(!buy_allowed(0, 0, 0, 0, -1));
}

#[test]
fn repeated_and_late_events_change_nothing() {
    let mut b = rs100();
    b.reserve_buy(&buy("b", 5, 100)).unwrap();
    assert_eq!(
        code(b.reserve_buy(&buy("b", 5, 100))),
        "FLOOR_DUPLICATE_ORDER_ID"
    );
    b.on_fill("b", 3, 100).unwrap();
    let before = b.clone();
    assert_eq!(b.on_fill("b", 3, 100), Ok(EventOutcome::Duplicate));
    assert_eq!(b.on_fill("b", 2, 90), Ok(EventOutcome::Duplicate));
    assert_eq!(b, before);
    b.on_cancel("b", 3).unwrap();
    let before = b.clone();
    assert_eq!(b.on_cancel("b", 3), Ok(EventOutcome::Duplicate));
    assert_eq!(b.on_fill("b", 3, 100), Ok(EventOutcome::Duplicate));
    assert_eq!(b.on_unknown("b"), Ok(EventOutcome::Duplicate));
    assert_eq!(b, before);
    assert_eq!(
        code(b.reserve_buy(&buy("b", 1, 1))),
        "FLOOR_DUPLICATE_ORDER_ID"
    );
    assert_eq!(code(b.on_fill("nope", 1, 1)), "FLOOR_UNKNOWN_ORDER");
}

#[test]
fn a_cancel_that_overtakes_its_fills_keeps_their_money_reserved() {
    let mut b = rs100();
    b.reserve_buy(&buy("b", 2, 3_900)).unwrap();
    assert_eq!(b.on_cancel("b", 1), Ok(EventOutcome::AwaitingFills));
    assert_eq!(b.on_cancel("b", 1), Ok(EventOutcome::Duplicate));
    let other_answer = b.clone().on_cancel("b", 0);
    assert_eq!(code(other_answer), "FLOOR_EVENT_AFTER_FINAL");
    let big = order("c", "CCC", Side::Buy, 1, 4_200);
    assert_eq!(code(b.reserve_buy(&big)), "FLOOR_BREACH");
    assert_eq!(b.on_fill("b", 1, 3_900), Ok(EventOutcome::Applied));
    assert_eq!((b.held("AAA"), b.live.len()), (1, 0));
    b.reserve_buy(&order("d", "CCC", Side::Buy, 1, 3_900))
        .unwrap();
}

#[test]
fn a_contradicting_venue_stops_buying_but_not_exits() {
    type Event = fn(&mut FloorBook) -> Result<EventOutcome, Refusal>;
    let cases: [(Event, &str); 8] = [
        (|b| b.on_fill("o", 2, 501), "FLOOR_FILL_WORSE_THAN_LIMIT"),
        (|b| b.on_fill("o", 2, 0), "FLOOR_FILL_WORSE_THAN_LIMIT"),
        (|b| b.on_fill("o", 6, 500), "FLOOR_FILL_EXCEEDS_ORDER"),
        (|b| b.on_fill("b0", 3, 500), "FLOOR_EVENT_AFTER_FINAL"),
        (|b| b.on_cancel("b0", 1), "FLOOR_EVENT_AFTER_FINAL"),
        (|b| b.on_reject("o"), "FLOOR_BAD_FINAL_QTY"),
        (|b| b.on_cancel("o", 6), "FLOOR_BAD_FINAL_QTY"),
        (
            |b| {
                let truth = VenueTruth {
                    cum_qty: 1,
                    cum_value_paise: 499,
                    done: false,
                };
                b.on_reconciled("o", truth)
            },
            "FLOOR_RECONCILE_MISMATCH",
        ),
    ];
    for (event, want) in cases {
        let mut b = rs100();
        holding(&mut b, 2, 500);
        b.reserve_buy(&buy("o", 5, 500)).unwrap();
        b.on_fill("o", 1, 500).unwrap();
        let cash = b.cash();
        assert_eq!(code(event(&mut b)), want);
        assert_eq!((b.cash(), b.held("AAA")), (cash, 3));
        assert!(b.venue_mismatch() && reload(&b).venue_mismatch());
        assert_eq!(code(b.reserve_buy(&buy("n", 1, 1))), "FLOOR_VENUE_MISMATCH");
        b.reserve_sell(&sell("s", 3, 1)).unwrap();
    }
    let mut b = rs100();
    holding(&mut b, 1, 500);
    b.reserve_sell(&sell("s", 1, 400)).unwrap();
    assert_eq!(code(b.on_fill("s", 1, 399)), "FLOOR_FILL_WORSE_THAN_LIMIT");
}

#[test]
fn reconciling_books_missed_fills_and_releases_the_rest() {
    let mut b = rs100();
    b.reserve_buy(&buy("b", 5, 1_500)).unwrap();
    b.on_fill("b", 1, 1_500).unwrap();
    b.on_unknown("b").unwrap();
    let truth = |cum_qty, cum_value_paise, done| VenueTruth {
        cum_qty,
        cum_value_paise,
        done,
    };
    let still_open = b.on_reconciled("b", truth(3, 4_400, false));
    assert_eq!(still_open, Ok(EventOutcome::Applied));
    assert_eq!((b.held("AAA"), b.live["b"].unknown), (3, false));
    let old = b.on_reconciled("b", truth(2, 2_900, false));
    assert_eq!(old, Ok(EventOutcome::Duplicate));
    b.on_reconciled("b", truth(3, 4_400, true)).unwrap();
    assert!(b.live.is_empty());
    let charge = b.table.order_charge(Side::Buy, 4_400).unwrap();
    assert_eq!(b.cash(), 10_000 - 4_400 - charge);
    // "No such order" gives everything back.
    b.reserve_buy(&buy("gone", 1, 3_000)).unwrap();
    b.on_unknown("gone").unwrap();
    b.on_reconciled("gone", truth(0, 0, true)).unwrap();
    assert_eq!(b.commitments(None).unwrap(), (0, 3 * 4));
}

// ---- days, resets and terms ----

#[test]
fn the_next_day_keeps_equity_and_floor() {
    let mut b = rs100();
    holding(&mut b, 1, 5_000);
    b.reserve_sell(&sell("s", 1, 3_000)).unwrap();
    assert_eq!(
        code(b.close_day(Overnight::MustBeFlat)),
        "FLOOR_ORDERS_OPEN"
    );
    b.on_fill("s", 1, 3_000).unwrap();
    let cash = b.cash();
    let close = b.close_day(Overnight::MustBeFlat).unwrap();
    assert_eq!((close.equity_paise, close.day), (cash, 1));
    assert_eq!(code(b.reserve_buy(&buy("n", 1, 1))), "FLOOR_DAY_CLOSED");
    assert_eq!(code(b.close_day(Overnight::MustBeFlat)), "FLOOR_DAY_CLOSED");
    let mut b = reload(&b);
    b.open_day().unwrap();
    assert_eq!(code(b.open_day()), "FLOOR_DAY_OPEN");
    assert_eq!((b.day(), b.cash(), b.day_capital()), (2, cash, cash));
    assert_eq!(b.policy().floor(), 2_000);
    let limit = largest_limit(&b, "AAA", 1);
    assert!(i128::from(limit) < cash - FLOOR, "not topped up");
}

#[test]
fn holdings_go_overnight_only_when_asked() {
    let mut b = rs100();
    holding(&mut b, 1, 5_000);
    assert_eq!(code(b.close_day(Overnight::MustBeFlat)), "FLOOR_NOT_FLAT");
    let close = b.close_day(Overnight::CarryPositions).unwrap();
    assert_eq!(close.carried, [("AAA".to_string(), 1)]);
    b.open_day().unwrap();
    assert_eq!(b.mark(&[tick("AAA", 0)]).status, Status::Rescue);
    assert!(b.cash() >= FLOOR);
}

#[test]
fn a_new_day_does_not_forgive_a_rescue() {
    let mut b = rs100();
    holding(&mut b, 1, 7_000);
    b.mark(&[tick("AAA", 1_000)]);
    b.close_day(Overnight::CarryPositions).unwrap();
    b.open_day().unwrap();
    assert_eq!(b.status(), Status::Rescue);
    b.mark(&[tick("AAA", 6_500)]);
    assert_eq!(b.status(), Status::Rescue);
    b.close_day(Overnight::CarryPositions).unwrap();
    b.open_day().unwrap();
    assert_eq!(b.status(), Status::Trading, "the loss itself is gone");
}

/// Loses all it may lose and is over.
fn ended() -> FloorBook {
    let mut b = rs100();
    let limit = largest_limit(&b, "AAA", 1);
    holding(&mut b, 1, limit);
    b.mark(&[tick("AAA", 0)]);
    b.reserve_sell(&sell("s", 1, 1)).unwrap();
    b.on_fill("s", 1, 1).unwrap();
    b.close_day(Overnight::MustBeFlat).unwrap();
    assert_eq!(b.status(), Status::Ended);
    b
}

#[test]
fn ended_is_for_good_without_a_human() {
    let mut b = ended();
    assert!(b.cash() >= FLOOR);
    assert_eq!(code(b.open_day()), "FLOOR_ENDED");
    let mut b = reload(&b);
    assert_eq!(code(b.open_day()), "FLOOR_ENDED");
    b.day_closed = false;
    assert_eq!(code(b.reserve_buy(&buy("n", 1, 1))), "FLOOR_ENDED");
}

#[test]
fn a_reset_needs_a_signature_over_this_state_and_these_terms() {
    let b = ended();
    let new = || policy(10_000, 5_000, false);
    let agent = HumanReset::new(&b, new(), table(), HASH, &|_| false);
    assert_eq!(code(agent), "FLOOR_RESET_NOT_SIGNED");
    // The human signed a max loss of 5,000; the agent tries 9,000 with it.
    let signed = HumanReset::digest(&b, &new(), &table(), HASH);
    let check = |d: &[u8]| d == signed;
    let raised = HumanReset::new(&b, policy(10_000, 9_000, false), table(), HASH, &check);
    assert_eq!(code(raised), "FLOOR_RESET_NOT_SIGNED");
    let reset = HumanReset::new(&b, new(), table(), HASH, &check).unwrap();
    let fresh = b.restart(reset.clone(), HASH).unwrap();
    assert_eq!(
        (fresh.status(), fresh.policy().floor()),
        (Status::Trading, 5_000)
    );
    assert!(fresh.seq() > b.seq() && fresh.day() > b.day());
    assert_eq!(
        code(fresh.restart(reset.clone(), HASH)),
        "FLOOR_RESET_STALE"
    );
    let mut busy = rs100();
    holding(&mut busy, 1, 100);
    assert_eq!(code(busy.restart(reset, HASH)), "FLOOR_NOT_FLAT");
}

#[test]
fn nothing_can_raise_the_max_loss() {
    for (capital, loss) in [(0, 1), (100, 0), (100, 100), (100, 101), (u64::MAX, 5)] {
        let p = FloorPolicy::new(capital, loss, 6_000, 3, true, Mode::Paper);
        assert_eq!(code(p), "FLOOR_BAD_POLICY");
    }
    for (rescue, exits) in [(0, 3), (10_000, 3), (6_000, 0)] {
        let p = FloorPolicy::new(10_000, 8_000, rescue, exits, true, Mode::Paper);
        assert_eq!(code(p), "FLOOR_BAD_POLICY");
    }
    let mut b = rs100();
    holding(&mut b, 1, 3_000);
    let text = b.to_record(HASH);
    for other in [policy(10_000, 9_000, false), policy(10_000, 7_000, false)] {
        let loaded = FloorBook::from_record(&text, &other, &table(), HASH);
        assert_eq!(code(loaded), "FLOOR_POLICY_MISMATCH");
    }
    let mut cheap = table();
    cheap.brokerage_rate = 1;
    let loaded = FloorBook::from_record(&text, b.policy(), &cheap, HASH);
    assert_eq!(code(loaded), "FLOOR_POLICY_MISMATCH");
    // Winning does not deploy the floor either.
    b.reserve_sell(&sell("s", 1, 50_000)).unwrap();
    b.on_fill("s", 1, 50_000).unwrap();
    assert_eq!((b.policy().max_loss(), b.policy().floor()), (8_000, 2_000));
}

#[test]
fn the_terms_are_part_of_the_plan_bytes() {
    let bytes = |p: &FloorPolicy, t: &ChargeTable| {
        let mut c = Canon::new("plan");
        p.canon(&mut c);
        t.canon(&mut c);
        c.as_bytes().to_vec()
    };
    let base = bytes(&policy(10_000, 8_000, false), &table());
    let variants = [
        FloorPolicy::new(10_001, 8_000, 6_000, 3, false, Mode::Paper),
        FloorPolicy::new(10_000, 8_001, 6_000, 3, false, Mode::Paper),
        FloorPolicy::new(10_000, 8_000, 6_001, 3, false, Mode::Paper),
        FloorPolicy::new(10_000, 8_000, 6_000, 4, false, Mode::Paper),
        FloorPolicy::new(10_000, 8_000, 6_000, 3, true, Mode::Paper),
    ];
    for p in variants {
        assert_ne!(base, bytes(&p.unwrap(), &table()));
    }
    let reserved = policy(10_000, 8_000, true);
    let other = FloorPolicy::new(10_000, 8_000, 6_000, 3, true, Mode::Other).unwrap();
    assert_ne!(bytes(&reserved, &table()), bytes(&other, &table()));
    let mut t = table();
    t.charge_each_fill = true;
    assert_ne!(base, bytes(&policy(10_000, 8_000, false), &t));
}

// ---- the record ----

#[test]
fn a_damaged_record_is_refused() {
    let mut b = rs100();
    b.reserve_buy(&order("id 1\n", "A B", Side::Buy, 4, 900))
        .unwrap();
    b.on_fill("id 1\n", 2, 880).unwrap();
    b.reserve_sell(&order("s", "A B", Side::Sell, 1, 900))
        .unwrap();
    b.reserve_buy(&buy("x", 1, 10)).unwrap();
    b.on_reject("x").unwrap();
    assert_eq!(reload(&b), b);
    let text = b.to_record(HASH);
    let load = |t: &str| FloorBook::from_record(t, b.policy(), &b.table, HASH);
    for end in 0..text.len() {
        assert_eq!(code(load(&text[..end])), "FLOOR_STATE_CORRUPT");
    }
    for at in 0..text.len() {
        let mut bytes = text.clone().into_bytes();
        bytes[at] ^= 1;
        let changed = String::from_utf8(bytes).unwrap();
        assert_eq!(code(load(&changed)), "FLOOR_STATE_CORRUPT", "byte {at}");
    }
    assert_eq!(code(load("")), "FLOOR_STATE_CORRUPT");
}

#[test]
fn a_forged_record_with_a_good_checksum_must_still_add_up() {
    let mut b = rs100();
    b.reserve_buy(&buy("b", 4, 1_500)).unwrap();
    b.on_fill("b", 2, 1_500).unwrap();
    b.reserve_sell(&sell("s", 1, 1_600)).unwrap();
    let body = b.body();
    let load = |body: &str| {
        let sum = record::hex(&HASH(body.as_bytes()));
        FloorBook::from_record(&format!("{body}sum {sum}\n"), b.policy(), &b.table, HASH)
    };
    assert_eq!(load(&body), Ok(b.clone()));
    let cash = b.cash().to_string();
    let forgeries = [
        body.replace(&cash, "9999"),
        body.replace(&cash, &format!("+{cash}")),
        body.replace(&cash, &format!("0{cash}")),
        body.replace("pos ", "pox "),
        body.replace("\nbook 3 ", &format!("\nbook {} ", u64::MAX)),
        body.replace(" buy ", " sell "),
        body.replace("nexus-floor v1", "nexus-floor v2"),
        format!("{body}{}\n", body.lines().last().unwrap()),
        body.lines().take(4).map(|l| format!("{l}\n")).collect(),
        body.replace(" 4 1500 2 3000 ", " 9 1500 2 3000 "), // more promised than fits
        body.replace(" 4 1500 2 3000 ", " 4 1500 2 9000 "),
        body.replace(" 1 1600 0 0 ", " 3 1600 0 0 "), // sells more than held
    ];
    for (n, forged) in forgeries.iter().enumerate() {
        assert_ne!(*forged, body, "forgery {n} changed nothing");
        assert_eq!(code(load(forged)), "FLOOR_STATE_CORRUPT", "forgery {n}");
    }
}

// ---- what the user is told ----

#[test]
fn the_statement_gives_the_exact_numbers() {
    let s = max_loss_statement(&policy(10_000, 8_000, false), &table()).unwrap();
    assert_eq!((s.max_loss_paise, s.floor_paise), (8_000, 2_000));
    assert!(!s.squareoff_fee_covered && s.squareoff_fee_paise == 8_850);
    // Buy 8+1+1+1 and GST 2; sell 8+1+1+2 and GST 2.
    assert_eq!(s.round_trip_charges_paise, 13 + 14);
    assert_eq!(s.round_trip_charge_bps, 34);
    let covered = max_loss_statement(&policy(50_000, 40_000, true), &table()).unwrap();
    assert!(covered.squareoff_fee_covered);
}

#[test]
fn the_smallest_capital_passes_and_one_paisa_less_does_not() {
    for (price, lot, loss_bps) in [(1, 1, 8_000), (7_000, 1, 8_000), (12_345, 15, 3_333)] {
        let capital = min_capital_for(&table(), price, lot, loss_bps, 3).unwrap();
        let passes = |capital: u64| {
            let p = policy(capital, capital * loss_bps / 10_000, true);
            let mut b = FloorBook::new(p, table()).unwrap();
            b.reserve_buy(&buy("b", lot, price)).is_ok()
        };
        assert!(passes(capital) && !passes(capital - 1), "{price} x {lot}");
    }
    // Fee 8,850 + price 7,000 + buy charge 12 + exit 4, as 80% of the capital.
    let rs70 = min_capital_for(&table(), 7_000, 1, 8_000, 3);
    assert_eq!(rs70, Ok(15_866 * 10 / 8 + 1));
    assert_eq!(
        code(min_capital_for(&table(), 1, 0, 8_000, 3)),
        "FLOOR_BAD_ORDER"
    );
    assert_eq!(
        code(min_capital_for(&table(), 1, 1, 10_000, 3)),
        "FLOOR_BAD_POLICY"
    );
}

// ---- random sequences against an independent model ----

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % n
    }
    fn one_in(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }
}

/// An order as the venue sees it. `told` counts the fills the book has heard of.
struct VenueOrder {
    id: String,
    symbol: &'static str,
    side: Side,
    qty: u64,
    limit: u64,
    fills: Vec<(u64, u64)>,
    told: usize,
    /// What the book was told, as (quantity, value) per event.
    booked: Vec<(u64, u64)>,
    closed: bool,
}
impl VenueOrder {
    fn filled(&self) -> u64 {
        self.fills.iter().map(|f| f.0).sum()
    }
    fn heard(&self) -> u64 {
        self.booked.iter().map(|f| f.0).sum()
    }
    fn finished(&self) -> bool {
        self.closed || self.filled() == self.qty
    }
    fn settled(&self) -> bool {
        self.finished() && self.told == self.fills.len()
    }
}

/// The charge written a second time, straight from the rate card.
fn model_charge(t: &ChargeTable, side: Side, value: u64) -> i128 {
    let up = |v: u128, rate: u64| (v * u128::from(rate)).div_ceil(10_000_000);
    let v = u128::from(value);
    let taxed = up(v, t.brokerage_rate).min(t.brokerage_flat_paise.into())
        + up(v, t.exchange_rate)
        + up(v, t.sebi_rate);
    let duty = if side == Side::Buy {
        up(v, t.stamp_buy_rate) + up(v, t.stt_buy_rate)
    } else {
        up(v, t.stamp_sell_rate) + up(v, t.stt_sell_rate)
    };
    (taxed + up(taxed, t.gst_rate) + duty) as i128
}

const SYMBOLS: [&str; 3] = ["AAA", "BBB", "CCC"];

struct Sim {
    rng: Rng,
    book: FloorBook,
    venue: Vec<VenueOrder>,
    capital: i128,
    floor: i128,
    squareoffs: i128,
    all_held: bool,
}

impl Sim {
    fn new(seed: u64) -> Self {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x5bd1_e995);
        let capital = [10_000, 10_000, 60_000, 2_500_000][rng.below(4) as usize];
        let loss = capital / 100 * (10 + rng.below(89));
        let rescue = 1 + rng.below(9_999);
        let (exits, fee) = (1 + rng.below(4), rng.one_in(2));
        let policy = FloorPolicy::new(capital, loss, rescue, exits, fee, Mode::Paper).unwrap();
        let mut t = table();
        t.charge_each_fill = rng.one_in(2);
        t.exit_order_fixed_paise = [0, 0, 7, 150][rng.below(4) as usize];
        Sim {
            rng,
            book: FloorBook::new(policy, t).unwrap(),
            venue: Vec::new(),
            capital: capital.into(),
            floor: (capital - loss).into(),
            squareoffs: 0,
            all_held: true,
        }
    }

    fn model_cash(&self) -> i128 {
        let t = &self.book.table;
        let mut cash = self.capital - self.squareoffs * 8_850;
        for o in self.venue.iter().filter(|o| !o.booked.is_empty()) {
            let value: u64 = o.booked.iter().map(|f| f.1).sum();
            if o.side == Side::Buy {
                cash -= i128::from(value);
            } else {
                cash += i128::from(value) - i128::from(t.exit_order_fixed_paise);
            }
            cash -= if t.charge_each_fill {
                let each = o.booked.iter().map(|f| model_charge(t, o.side, f.1));
                each.sum()
            } else {
                model_charge(t, o.side, value)
            };
        }
        cash
    }

    fn model_held(&self, symbol: &str) -> i128 {
        let mine = self.venue.iter().filter(|o| o.symbol == symbol);
        mine.map(|o| {
            let sign = if o.side == Side::Buy { 1 } else { -1 };
            sign * i128::from(o.heard())
        })
        .sum()
    }

    fn check(&mut self) -> Result<(), String> {
        let cash = self.model_cash();
        let need = |ok: bool, what: &str| {
            let b = &self.book;
            ok.then_some(())
                .ok_or_else(|| format!("{what}: model cash {cash}, floor {}, {b:?}", self.floor))
        };
        need(cash == self.book.cash(), "cash differs")?;
        for s in SYMBOLS {
            let held = i128::from(self.book.held(s));
            need(held == self.model_held(s), "holding differs")?;
        }
        need(cash + self.squareoffs * 8_850 >= self.floor, "floor broken")?;
        need(self.book.price_floor_held(), "price floor flag")?;
        self.all_held &= cash >= self.floor;
        need(self.book.all_charges_floor_held() == self.all_held, "flag")?;
        need(
            self.all_held || !self.book.policy.reserve_squareoff_fee,
            "reserved fee broke the floor",
        )?;
        need(!self.book.venue_mismatch(), "honest venue called wrong")
    }

    /// The worst future: every open buy fills share by share at its limit,
    /// everything is then worth nothing, every broker fee lands, and each share
    /// is sold alone for one paisa while the book still allows it.
    fn worst_future(&self) -> Result<(), String> {
        let mut b = self.book.clone();
        let fail = |r: Refusal| format!("worst future refused: {r:?}");
        for o in self.venue.iter().filter(|o| !o.settled()) {
            // Fills already made at the venue come at their own prices.
            let mut cum = o.heard();
            for (q, price) in &o.fills[o.told..] {
                cum += q;
                b.on_fill(&o.id, cum, *price).map_err(fail)?;
            }
            let end = if o.closed { cum } else { o.qty };
            while cum < end {
                cum += 1;
                b.on_fill(&o.id, cum, o.limit).map_err(fail)?;
            }
        }
        for s in SYMBOLS {
            b.mark(&[tick(s, 0)]);
            if b.policy.reserve_squareoff_fee && b.held(s) > 0 {
                let _ = b.charge_squareoff(s);
            }
            for n in 0..b.held(s) {
                let id = format!("w{s}{n}");
                if b.reserve_sell(&order(&id, s, Side::Sell, 1, 1)).is_err() {
                    break;
                }
                b.on_fill(&id, 1, 1).map_err(fail)?;
            }
        }
        let left = b.cash() + b.squareoff_paid() * i128::from(!b.policy.reserve_squareoff_fee);
        if left < self.floor || !b.price_floor_held() {
            return Err(format!("worst future ends at {left}, floor {}", self.floor));
        }
        Ok(())
    }

    fn send(&mut self, side: Side, symbol: &'static str, qty: u64, limit: u64) {
        let id = format!("o{}", self.venue.len());
        let o = order(&id, symbol, side, qty, limit);
        let sent = match side {
            Side::Buy => self.book.reserve_buy(&o),
            Side::Sell => self.book.reserve_sell(&o),
        };
        if sent.is_ok() {
            self.venue.push(VenueOrder {
                id,
                symbol,
                side,
                qty,
                limit,
                fills: Vec::new(),
                told: 0,
                booked: Vec::new(),
                closed: false,
            });
        }
    }

    fn tell(&mut self, i: usize) -> Result<(), String> {
        let o = &mut self.venue[i];
        if let Some(&(qty, price)) = o.fills.get(o.told) {
            o.told += 1;
            o.booked.push((qty, qty * price));
            let cum = o.heard();
            let r = self.book.on_fill(&o.id, cum, price);
            if r != Ok(EventOutcome::Applied) {
                return Err(format!("fill not applied: {r:?}"));
            }
        }
        Ok(())
    }

    fn reconcile(&mut self, i: usize) -> Result<(), String> {
        let o = &mut self.venue[i];
        let missed = &o.fills[o.told..];
        let qty = missed.iter().map(|f| f.0).sum();
        if qty > 0 {
            o.booked.push((qty, missed.iter().map(|f| f.0 * f.1).sum()));
            o.told = o.fills.len();
        }
        let truth = VenueTruth {
            cum_qty: o.filled(),
            cum_value_paise: o.fills.iter().map(|f| f.0 * f.1).sum(),
            done: o.finished(),
        };
        let r = self.book.on_reconciled(&o.id, truth);
        r.map(|_| ()).map_err(|r| format!("reconcile: {r:?}"))
    }

    fn cancel(&mut self, i: usize) -> Result<(), String> {
        let o = &mut self.venue[i];
        o.closed = true;
        let r = self.book.on_cancel(&o.id, o.filled());
        r.map(|_| ()).map_err(|r| format!("cancel: {r:?}"))
    }

    fn random_price(&mut self) -> u64 {
        match self.rng.below(10) {
            0 | 1 => 0,
            2 => 1,
            3 => u64::MAX,
            4 => 1 + self.rng.below(50),
            5 => 1_000_000 + self.rng.below(1 << 30),
            _ => 1 + self.rng.below(12_000),
        }
    }

    fn step(&mut self) -> Result<(), String> {
        let symbol = SYMBOLS[self.rng.below(3) as usize];
        let live: Vec<usize> = (0..self.venue.len())
            .filter(|&i| !self.venue[i].settled())
            .collect();
        let pick = (!live.is_empty()).then(|| live[self.rng.below(live.len() as u64) as usize]);
        match (self.rng.below(16), pick) {
            (0..=3, _) => {
                let qty = 1 + self.rng.below(12) * self.rng.below(3);
                let limit = if self.rng.one_in(6) {
                    largest_limit(&self.book, symbol, qty)
                } else {
                    let room = (self.capital as u64 / qty).max(2);
                    1 + self.rng.below([20, room][self.rng.0 as usize % 2])
                };
                self.send(Side::Buy, symbol, qty, limit.max(1));
            }
            (4..=6, Some(i)) => {
                let o = &mut self.venue[i];
                if !o.finished() {
                    let qty = 1 + self.rng.below(o.qty - o.filled());
                    let slip = self.rng.below(3) * self.rng.below(o.limit);
                    let price = match o.side {
                        Side::Buy => o.limit - slip % o.limit,
                        Side::Sell => o.limit + slip,
                    };
                    o.fills.push((qty, price));
                }
                if !self.rng.one_in(4) {
                    self.tell(i)?;
                }
            }
            (7, Some(i)) => self.tell(i)?,
            (8, _) if !self.venue.is_empty() => {
                let i = self.rng.below(self.venue.len() as u64) as usize;
                let old = self.rng.below(self.venue[i].heard() + 1);
                let price = self.random_price();
                // From an earlier day the book may not know the order at all.
                match self.book.on_fill(&self.venue[i].id, old, price) {
                    Ok(EventOutcome::Duplicate) => {}
                    Err(r) if r.code == "FLOOR_UNKNOWN_ORDER" => {}
                    r => return Err(format!("repeat was counted: {r:?}")),
                }
            }
            (9, Some(i)) => {
                let r = self.book.on_unknown(&self.venue[i].id);
                r.map_err(|r| format!("unknown: {r:?}"))?;
            }
            (10, Some(i)) => self.reconcile(i)?,
            (11, Some(i)) => self.cancel(i)?,
            (12, _) => {
                let price = self.random_price();
                self.book.mark(&[tick(symbol, price)]);
            }
            (13, _) => {
                let held = self.book.held(symbol);
                if held > 0 {
                    let limit = [1, 1 + self.rng.below(300), 1 + self.rng.below(12_000)];
                    let limit = limit[self.rng.below(3) as usize];
                    let qty = 1 + self.rng.below(held);
                    self.send(Side::Sell, symbol, qty, limit);
                }
            }
            (14, _) if self.rng.one_in(3) => {
                if self.book.charge_squareoff(symbol).is_ok() {
                    self.squareoffs += 1;
                }
            }
            (14, _) => {
                let record = self.book.to_record(HASH);
                let (p, t) = (&self.book.policy, &self.book.table);
                let loaded = FloorBook::from_record(&record, p, t, HASH);
                if loaded.as_ref() != Ok(&self.book) {
                    return Err(format!("restart changed the book: {loaded:?}"));
                }
            }
            (15, _) if self.rng.one_in(3) && self.book.status() != Status::Ended => {
                for i in live {
                    self.venue[i].closed = true;
                    self.reconcile(i)?;
                }
                let closed = self.book.close_day(Overnight::CarryPositions);
                closed.map_err(|r| format!("close: {r:?}"))?;
                if self.book.status() != Status::Ended {
                    self.book.open_day().map_err(|r| format!("open: {r:?}"))?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn run(seed: u64) -> Result<(), String> {
        let mut sim = Sim::new(seed);
        for n in 0..40 {
            let at = |e| format!("seed {seed} step {n}: {e}");
            sim.step().map_err(at)?;
            sim.check().map_err(at)?;
            if n % 8 == 7 {
                sim.worst_future().map_err(at)?;
            }
        }
        Ok(())
    }
}

#[test]
fn random_sequences_never_break_the_floor() {
    for seed in 0..20_000 {
        if let Err(e) = Sim::run(seed) {
            panic!("{e}");
        }
    }
}

#[test]
fn the_random_test_catches_wrong_rules() {
    let wrong: [(&str, Gate); 5] = [
        ("no check at all", |_, _, _, _, _| true),
        ("open orders forgotten", |c, f, _, t, e| c - t - e >= f),
        ("exit costs forgotten", |c, f, o, t, _| c - o - t >= f),
        ("floor not kept", |c, _, o, t, e| c - o - t - e >= 0),
        ("one paisa too generous", |c, f, o, t, e| {
            c - o - t - e >= f - 1
        }),
    ];
    for (name, gate) in wrong {
        WRONG_GATE.with(|g| g.set(Some(gate)));
        // Other checks trip on a wrong rule too; count only a broken floor.
        let floor_broken = (0..20_000).any(|seed| {
            let e = Sim::run(seed).err().unwrap_or_default();
            e.contains("worst future ends") || e.contains("floor broken")
        });
        WRONG_GATE.with(|g| g.set(None));
        assert!(floor_broken, "not noticed: {name}");
    }
}
