use super::super::types::{Instrument, OrderIntent, Refusal, Side, Tick};
use super::session::{day_number, hm, Phase, Session};
use super::*;

/// Epoch ms of an IST wall time on a date.
fn at(date: (u32, u32, u32), ms_of_day: u64) -> u64 {
    day_number(date.0, date.1, date.2).unwrap() * 86_400_000 + ms_of_day - 19_800_000
}

const WED: (u32, u32, u32) = (2026, 12, 23);
const S: u64 = 1_000;

/// 10:00 IST on the plan day.
fn t0() -> u64 {
    at(WED, hm(10, 0))
}

#[derive(Default)]
struct Gate {
    refuse: Option<&'static str>,
    rescue: bool,
    kill: bool,
    allowed: Vec<OrderIntent>,
    released: Vec<(String, u64)>,
}

impl RiskGate for Gate {
    fn allow_buy(&mut self, order: &OrderIntent) -> Result<(), Refusal> {
        if let Some(code) = self.refuse {
            return Err(Refusal::new(code, "test"));
        }
        self.allowed.push(order.clone());
        Ok(())
    }
    fn release_buy(&mut self, order: &OrderIntent, unfilled_qty: u64) {
        self.released
            .push((order.client_order_id.clone(), unfilled_qty));
    }
    fn exits_required(&self) -> bool {
        self.rescue
    }
    fn killed(&self) -> bool {
        self.kill
    }
}

fn leg(leg_id: u32, symbol: &str) -> Leg {
    Leg {
        leg_id,
        instrument: Instrument {
            symbol: symbol.into(),
            tick_paise: 5,
            lot: 1,
            lower_circuit_paise: 9_000,
            upper_circuit_paise: 11_000,
        },
        qty: 100,
        reference_paise: 10_000,
        max_distance_bps: 300,
        limit_paise: 10_005,
        trigger: Trigger::AtOrBelow(10_000),
        stop_paise: 9_800,
        target_paise: Some(10_400),
        max_tick_age_ms: 2_000,
    }
}

fn spec(legs: Vec<Leg>) -> ProgramSpec {
    ProgramSpec {
        plan_digest: [0xab; 32],
        valid_from_ms: at(WED, hm(9, 0)),
        valid_until_ms: at(WED, hm(15, 30)),
        legs,
    }
}

fn session() -> Session {
    Session::nse(&[(2026, 12, 25)]).unwrap()
}

/// A program with its gate, its output buffer and every order it ever sent.
struct Rig {
    p: Program,
    gate: Gate,
    out: Vec<Emit>,
    sent: Vec<(u64, Emit, Vec<u8>)>,
}

impl Rig {
    fn new(legs: Vec<Leg>) -> Self {
        Self::with(&spec(legs))
    }
    fn with(spec: &ProgramSpec) -> Self {
        Self {
            p: compile(spec, &session(), &ExecConfig::default()).unwrap(),
            gate: Gate::default(),
            out: Vec::new(),
            sent: Vec::new(),
        }
    }
    fn keep(&mut self, now: u64) -> usize {
        let mut orders = 0;
        for e in &self.out {
            if e.kind == EmitKind::Order {
                let bytes = self.p.bytes(e).unwrap().to_vec();
                assert_eq!(parse_order(&bytes).as_ref(), Some(&*e.intent));
                self.sent.push((now, e.clone(), bytes));
                orders += 1;
            }
        }
        orders
    }
    /// Feeds one tick stamped `now`; returns how many orders went out.
    fn tick(&mut self, symbol: &str, price: u64, now: u64) -> usize {
        self.raw(symbol, price, now, now)
    }
    fn raw(&mut self, symbol: &str, price: u64, ts_ms: u64, now: u64) -> usize {
        let tick = Tick {
            symbol: symbol.into(),
            price_paise: price,
            volume: 1,
            ts_ms,
        };
        self.out.clear();
        self.p.on_tick(&tick, now, &mut self.gate, &mut self.out);
        self.keep(now)
    }
    fn timer(&mut self, now: u64) -> usize {
        self.out.clear();
        self.p.on_timer(now, &mut self.gate, &mut self.out);
        self.keep(now)
    }
    fn event(&mut self, id: &str, event: OrderEvent) -> Result<(), Refusal> {
        self.p.on_order_event(id, event, &mut self.gate)
    }
    fn last(&self) -> &OrderIntent {
        &self.sent.last().unwrap().1.intent
    }
    fn reasons(&self) -> Vec<Reason> {
        self.p.decisions().iter().map(|d| d.reason).collect()
    }
    fn kinds(&self) -> Vec<(EmitKind, Purpose)> {
        self.out.iter().map(|e| (e.kind, e.purpose)).collect()
    }
    /// Buys `filled` of leg 1 at 10:00:00.
    fn holding(filled: u64) -> Self {
        let mut r = Self::new(vec![leg(1, "INFY")]);
        assert_eq!(r.tick("INFY", 10_000, t0()), 1);
        let id = r.last().client_order_id.clone();
        r.event(&id, OrderEvent::Filled { total_qty: filled })
            .unwrap();
        r
    }
}

fn filled(total_qty: u64) -> OrderEvent {
    OrderEvent::Filled { total_qty }
}

// ------------------------------------------------------------------- entries

#[test]
fn trigger_sends_the_prebuilt_bytes_once() {
    let mut r = Rig::new(vec![leg(1, "M&M")]);
    let want = format!(
        "{{\"clientOrderId\":\"nx{}-00001-E00001\",\"symbol\":\"M&M\",\"side\":\"BUY\",\"qty\":100,\"limitPriceMinor\":10005}}",
        "ab".repeat(16)
    );
    let prebuilt = r.p.arena[r.p.legs[0].entry_body.clone()].to_vec();
    assert_eq!(prebuilt, want.as_bytes());
    assert_eq!(r.tick("M&M", 10_001, t0()), 0);
    assert_eq!(r.reasons(), [Reason::TriggerNotMet]);
    assert_eq!(r.tick("M&M", 10_000, t0() + 1), 1);
    assert_eq!(r.sent[0].2, prebuilt);
    assert_eq!(r.gate.allowed, [(*r.sent[0].1.intent).clone()]);
    assert_eq!(r.tick("M&M", 10_000, t0() + 1), 0);
    assert_eq!(r.tick("M&M", 9_999, t0() + 2), 0);
    assert_eq!(r.gate.allowed.len(), 1);
}

/// One tick at the trigger price with a single thing wrong.
fn refused(change: impl Fn(&mut Rig), ts: u64, now: u64, price: u64) -> Vec<Reason> {
    let mut r = Rig::new(vec![leg(1, "INFY")]);
    change(&mut r);
    assert_eq!(r.raw("INFY", price, ts, now), 0);
    assert!(r.out.is_empty() && r.gate.allowed.is_empty());
    r.reasons()
}

#[test]
fn each_guard_alone_sends_nothing() {
    let t = t0();
    let none = |_: &mut Rig| {};
    assert_eq!(
        refused(|r| r.gate.kill = true, t, t, 10_000),
        [Reason::Killed]
    );
    assert_eq!(
        refused(|r| r.gate.rescue = true, t, t, 10_000),
        [Reason::Rescue]
    );
    assert_eq!(refused(none, t - 2_001, t, 10_000), [Reason::StaleTick]);
    assert_eq!(refused(none, t + 1_001, t, 10_000), [Reason::FutureTick]);
    assert_eq!(refused(none, t, t, 0), [Reason::BadPrice]);
    assert_eq!(refused(none, t, t, 9_800), [Reason::PastExit]);
    assert_eq!(refused(none, t, t, 9_699), [Reason::PriceBand]);
    assert_eq!(refused(none, t, t, 10_001), [Reason::TriggerNotMet]);
    let refuse = |r: &mut Rig| r.gate.refuse = Some("FLOOR_BREACH");
    assert_eq!(
        refused(refuse, t, t, 10_000),
        [Reason::GateRefused("FLOOR_BREACH")]
    );
    // The edges just inside all of these do trade.
    for ts in [t - 2_000, t + 1_000] {
        assert_eq!(Rig::new(vec![leg(1, "INFY")]).raw("INFY", 9_805, ts, t), 1);
    }
    // Another symbol's tick is nobody's business here.
    assert_eq!(Rig::new(vec![leg(1, "INFY")]).tick("TCS", 10_000, t), 0);
}

#[test]
fn past_ticks_and_duplicates_do_not_buy() {
    let mut r = Rig::new(vec![leg(1, "INFY")]);
    r.tick("INFY", 10_001, t0());
    r.raw("INFY", 10_000, t0() - 1, t0());
    assert_eq!(r.reasons(), [Reason::OutOfOrderTick]);
    // Refused by the gate, so only the duplicate guard stops the repeat.
    r.gate.refuse = Some("FLOOR_BREACH");
    r.tick("INFY", 10_000, t0() + 1);
    r.gate.refuse = None;
    assert_eq!(r.tick("INFY", 10_000, t0() + 1), 0);
    assert_eq!(r.reasons(), [Reason::DuplicateTick]);
    // A tick from the future must not make later honest ticks look old.
    r.raw("INFY", 10_000, t0() + 60 * S, t0() + 2);
    assert_eq!(r.tick("INFY", 10_000, t0() + 3), 1);
}

#[test]
fn price_at_either_circuit_does_not_buy() {
    for (lower, upper, price) in [(9_850, 11_000, 9_850), (9_000, 10_010, 10_010)] {
        let mut l = leg(1, "INFY");
        l.instrument.lower_circuit_paise = lower;
        l.instrument.upper_circuit_paise = upper;
        l.stop_paise = 9_855;
        l.trigger = Trigger::Immediately;
        let mut r = Rig::new(vec![l]);
        assert_eq!(r.tick("INFY", price, t0()), 0);
        assert_eq!(r.reasons(), [Reason::CircuitBand]);
        assert_eq!(r.tick("INFY", 9_990, t0() + 1), 1);
    }
}

#[test]
fn entries_only_between_open_and_last_entry() {
    let send = |now| Rig::new(vec![leg(1, "INFY")]).tick("INFY", 10_000, now);
    let open = at(WED, hm(9, 15));
    assert_eq!((send(open - 1), send(open)), (0, 1));
    let last = at(WED, hm(14, 45));
    assert_eq!((send(last - 1), send(last)), (1, 0));
    let mut s = spec(vec![leg(1, "INFY")]);
    s.valid_from_ms = t0();
    s.valid_until_ms = t0() + 10;
    let send = |now| {
        let mut r = Rig::with(&s);
        let n = r.tick("INFY", 10_000, now);
        (n, r.reasons()[0])
    };
    assert_eq!(send(t0() - 1), (0, Reason::OutsidePlanWindow));
    assert_eq!(send(t0()), (1, Reason::EntrySent));
    assert_eq!(send(t0() + 9), (1, Reason::EntrySent));
    assert_eq!(send(t0() + 10), (0, Reason::OutsidePlanWindow));
}

#[test]
fn unfilled_entry_is_released_once_and_cancelled_when_buying_ends() {
    let mut r = Rig::holding(30);
    let id = r.last().client_order_id.clone();
    r.timer(at(WED, hm(14, 45)) - 1);
    assert_eq!(r.kinds(), []);
    r.timer(at(WED, hm(14, 45)));
    assert_eq!(r.kinds(), [(EmitKind::Cancel, Purpose::Entry)]);
    r.timer(at(WED, hm(14, 45)) + 499);
    assert_eq!(r.kinds(), []);
    r.timer(at(WED, hm(14, 45)) + 500);
    assert_eq!(r.kinds(), [(EmitKind::Cancel, Purpose::Entry)]);
    r.event(&id, OrderEvent::Cancelled { total_filled: 40 })
        .unwrap();
    r.event(&id, OrderEvent::Cancelled { total_filled: 40 })
        .unwrap();
    assert_eq!(r.gate.released, [(id.clone(), 60)]);
    assert_eq!(r.p.position(1), Some((40, 40)));
    // The venue changes its mind after the money was released: sell it all.
    r.event(&id, filled(50)).unwrap();
    assert_eq!(r.gate.released.len(), 1);
    assert_eq!(r.tick("INFY", 10_000, at(WED, hm(14, 46))), 1);
    assert_eq!((r.last().side, r.last().qty), (Side::Sell, 50));
}

#[test]
fn rejected_entry_is_never_tried_again() {
    let mut r = Rig::new(vec![leg(1, "INFY")]);
    r.tick("INFY", 10_000, t0());
    let id = r.last().client_order_id.clone();
    r.event(&id, OrderEvent::Rejected).unwrap();
    assert_eq!(r.gate.released, [(id, 100)]);
    assert_eq!(r.tick("INFY", 9_999, t0() + 5 * S), 0);
    assert!(r.p.finished(t0() + 5 * S));
}

// --------------------------------------------------------------------- exits

#[test]
fn gap_past_the_stop_exits_at_the_gap_price() {
    let mut r = Rig::holding(100);
    assert_eq!(r.tick("INFY", 9_801, t0() + S), 0);
    assert_eq!(r.tick("INFY", 9_331, t0() + 2 * S), 1);
    // 9331 less 50 bps (47, rounded up) is 9284, down to the 5 paise grid.
    assert_eq!((r.last().qty, r.last().limit_paise), (100, 9_280));
    assert_eq!(r.reasons(), [Reason::ExitSent(ExitReason::Stop)]);
    // One live exit at a time, however long the price stays there.
    assert_eq!(r.tick("INFY", 9_334, t0() + 9 * S), 0);
    assert!(r.kinds().is_empty());
}

#[test]
fn target_exits_and_a_bounce_does_not_undo_a_stop() {
    let mut r = Rig::holding(100);
    assert_eq!(r.tick("INFY", 10_399, t0() + S), 0);
    // A target seen six seconds late is not a price to sell on.
    assert_eq!(r.raw("INFY", 10_400, t0() + S + 1, t0() + 7 * S + 1), 0);
    assert_eq!(r.tick("INFY", 10_300, t0() + 8 * S - 1), 0);
    assert_eq!(r.tick("INFY", 10_400, t0() + 8 * S), 1);
    assert_eq!(r.reasons(), [Reason::ExitSent(ExitReason::Target)]);
    let mut r = Rig::holding(100);
    r.tick("INFY", 9_800, t0() + S);
    let id = r.last().client_order_id.clone();
    r.event(&id, OrderEvent::Rejected).unwrap();
    assert_eq!(r.tick("INFY", 10_100, t0() + S + 499), 0);
    assert_eq!(r.tick("INFY", 10_100, t0() + S + 500), 1);
    assert!(r.last().client_order_id.ends_with("-00001-X00002"));
    assert_ne!(r.last().client_order_id, id);
}

#[test]
fn flattens_at_three_and_retries_the_next_morning() {
    let flat = at(WED, hm(15, 0));
    let mut r = Rig::holding(100);
    assert_eq!(r.tick("INFY", 10_100, flat - 1), 0);
    assert_eq!(r.timer(flat), 1);
    assert_eq!(r.reasons(), [Reason::ExitSent(ExitReason::Flatten)]);
    let mut r = Rig::holding(100);
    let close = at(WED, hm(15, 30));
    assert_eq!(r.tick("INFY", 10_100, close), 0);
    let shut = Reason::ExitCannotFill(CannotFill::MarketClosed);
    assert_eq!((r.reasons(), shut.code()), (vec![shut], "EXIT_CANNOT_FILL"));
    assert_eq!(r.tick("INFY", 10_100, at((2026, 12, 24), hm(9, 15)) - 1), 0);
    assert_eq!(r.tick("INFY", 10_100, at((2026, 12, 24), hm(9, 15))), 1);
}

#[test]
fn partial_fill_then_stop_sells_only_what_was_bought() {
    let mut r = Rig::holding(37);
    let entry = r.last().client_order_id.clone();
    assert_eq!(r.tick("INFY", 9_700, t0() + S), 1);
    assert_eq!((r.last().side, r.last().qty), (Side::Sell, 37));
    // The rest of the buy is called back at the same moment.
    assert_eq!(
        r.kinds(),
        [
            (EmitKind::Order, Purpose::Exit),
            (EmitKind::Cancel, Purpose::Entry)
        ]
    );
    // Shares that arrive during the exit wait for it to finish.
    let exit = r.last().client_order_id.clone();
    r.event(&entry, OrderEvent::Cancelled { total_filled: 50 })
        .unwrap();
    assert_eq!(r.tick("INFY", 9_700, t0() + 2 * S), 0);
    r.event(&exit, filled(30)).unwrap();
    assert_eq!(r.p.position(1), Some((50, 20)));
    assert_eq!(r.tick("INFY", 9_701, t0() + 2 * S), 0);
    r.event(&exit, filled(37)).unwrap();
    assert_eq!(r.tick("INFY", 9_700, t0() + 3 * S), 1);
    assert_eq!(r.last().qty, 13);
    let exit = r.last().client_order_id.clone();
    r.event(&exit, filled(13)).unwrap();
    assert_eq!(r.p.position(1), Some((50, 0)));
    assert!(r.p.finished(t0() + 3 * S));
    assert_eq!(r.tick("INFY", 9_600, t0() + 9 * S), 0);
}

#[test]
fn impossible_venue_reports_are_refused_and_change_nothing() {
    let mut r = Rig::holding(40);
    let id = r.last().client_order_id.clone();
    let before = r.p.to_record();
    let code = |x: Result<(), Refusal>| x.unwrap_err().code;
    assert_eq!(code(r.event(&id, filled(101))), "FILL_OVER_ORDER");
    assert_eq!(code(r.event(&id, filled(39))), "FILL_WENT_BACK");
    assert_eq!(code(r.event(&id, OrderEvent::Rejected)), "FILL_WENT_BACK");
    assert_eq!(code(r.event("nope", filled(1))), "ORDER_NOT_CURRENT");
    let unsent = r.p.legs[0].exit.client_order_id.clone();
    assert_eq!(code(r.event(&unsent, filled(1))), "ORDER_NOT_CURRENT");
    assert_eq!(r.p.to_record(), before);
}

#[test]
fn a_resting_exit_is_cancelled_and_repriced_when_the_price_runs_away() {
    let mut r = Rig::holding(100);
    r.tick("INFY", 9_800, t0() + S);
    let old = r.last().clone();
    r.tick("INFY", 9_600, t0() + 3 * S - 1);
    assert!(r.kinds().is_empty());
    r.tick("INFY", 9_600, t0() + 3 * S);
    assert_eq!(r.kinds(), [(EmitKind::Cancel, Purpose::Exit)]);
    assert_eq!(r.out[0].intent.client_order_id, old.client_order_id);
    assert_eq!(r.tick("INFY", 9_600, t0() + 3 * S + 1), 0);
    assert!(r.kinds().is_empty());
    r.event(
        &old.client_order_id,
        OrderEvent::Cancelled { total_filled: 60 },
    )
    .unwrap();
    assert_eq!(r.timer(t0() + 3 * S + 2), 1);
    assert_eq!((r.last().qty, r.last().limit_paise), (40, 9_550));
}

#[test]
fn an_exit_that_cannot_fill_says_so_at_a_bounded_rate() {
    let cannot = |why| vec![Reason::ExitCannotFill(why)];
    // No fresh price: nothing to price an order from.
    let mut r = Rig::holding(100);
    r.gate.rescue = true;
    assert_eq!(r.timer(t0() + 5_001), 0);
    assert_eq!(r.reasons(), cannot(CannotFill::NoFreshPrice));
    assert_eq!(r.timer(t0() + 5_500), 0);
    assert!(r.reasons().is_empty());
    assert_eq!(r.timer(t0() + 5_501), 0);
    assert_eq!(r.reasons(), cannot(CannotFill::NoFreshPrice));
    assert_eq!(r.tick("INFY", 9_900, t0() + 5_502), 1);
    // At the lower circuit the order joins the queue at the circuit price.
    let mut r = Rig::holding(100);
    assert_eq!(r.tick("INFY", 9_000, t0() + S), 1);
    assert_eq!(r.last().limit_paise, 9_000);
    let circuit = Reason::ExitCannotFill(CannotFill::LowerCircuit);
    assert_eq!(r.reasons(), [Reason::ExitSent(ExitReason::Stop), circuit]);
    r.timer(t0() + S + 499);
    assert!(r.reasons().is_empty());
    r.timer(t0() + S + 500);
    assert_eq!(r.reasons(), [circuit]);
}

#[test]
fn a_clock_step_back_does_not_make_an_old_price_fresh() {
    let mut r = Rig::holding(100);
    r.gate.kill = true;
    assert_eq!(r.timer(t0() - 3_600 * S), 0);
    let blind = Reason::ExitCannotFill(CannotFill::NoFreshPrice);
    // 09:00 is before the open, so step back to 09:30 instead.
    assert_eq!(r.timer(t0() - 1_800 * S), 0);
    assert_eq!(r.reasons(), [blind]);
}

#[test]
fn a_clock_step_back_does_not_hold_exits_for_long() {
    let mut r = Rig::new((1..=9).map(|id| leg(id, "INFY")).collect());
    assert_eq!(r.tick("INFY", 10_000, t0()), 8);
    let ids: Vec<_> = r.sent.iter().map(|s| s.1.intent.clone()).collect();
    for o in &ids {
        r.event(&o.client_order_id, filled(100)).unwrap();
    }
    r.gate.kill = true;
    let back = t0() - 1_800 * S;
    // All eight tokens are in use: a full second from the step, no longer.
    let feed = |r: &mut Rig, now| {
        for run in &mut r.p.legs {
            run.st.last_ts = now;
        }
        r.timer(now)
    };
    assert_eq!(feed(&mut r, back), 0);
    assert_eq!(feed(&mut r, back + 1_000), 0);
    assert_eq!(feed(&mut r, back + 1_001), 8);
    // A rejected exit is tried again at once after another step back.
    let id = r.last().client_order_id.clone();
    r.event(&id, OrderEvent::Rejected).unwrap();
    r.p.pacer.sent = [None; MAX_ORDERS_PER_SEC];
    assert_eq!(feed(&mut r, back), 1);
}

#[test]
fn bytes_are_only_given_for_the_order_in_force() {
    let mut r = Rig::holding(100);
    let entry = r.sent[0].1.clone();
    assert_eq!(r.p.bytes(&entry), None);
    r.tick("INFY", 9_700, t0() + S);
    let first = r.out[0].clone();
    r.event(&first.intent.client_order_id, OrderEvent::Rejected)
        .unwrap();
    assert_eq!(r.tick("INFY", 9_600, t0() + 2 * S), 1);
    assert_eq!(r.p.bytes(&first), None);
    assert!(r.p.bytes(&r.out[0]).is_some());
}

#[test]
fn kill_and_rescue_stop_buying_and_sell_everything() {
    for (kill, why) in [(true, ExitReason::Kill), (false, ExitReason::Rescue)] {
        let mut r = Rig::new(vec![leg(1, "INFY"), leg(2, "TCS")]);
        r.tick("INFY", 10_000, t0());
        let id = r.last().client_order_id.clone();
        r.event(&id, filled(100)).unwrap();
        r.gate.kill = kill;
        r.gate.rescue = !kill;
        assert_eq!(r.tick("TCS", 10_000, t0() + 1), 1);
        let halted = if kill { Reason::Killed } else { Reason::Rescue };
        assert_eq!(r.reasons(), [Reason::ExitSent(why), halted]);
        assert_eq!((r.last().side, r.last().qty), (Side::Sell, 100));
        // It stays off even if the signal clears.
        r.gate.kill = false;
        r.gate.rescue = false;
        assert_eq!(r.tick("TCS", 10_000, t0() + 2), 0);
        assert_eq!(r.reasons(), [halted]);
        let mut again = rebuilt(&r);
        assert_eq!(again.tick("TCS", 10_000, t0() + 3), 0);
        assert!(again.reasons().contains(&halted));
    }
}

// --------------------------------------------------------- unknown, restarts

fn rebuilt(r: &Rig) -> Rig {
    let s = spec(r.p.legs.iter().map(|l| l.leg.clone()).collect());
    let record = r.p.to_record();
    let mut fresh = Rig::with(&s);
    fresh.p = Program::from_record(&record, &s, &session(), &ExecConfig::default()).unwrap();
    fresh
}

#[test]
fn unknown_only_asks_and_never_resends_even_after_a_restart() {
    let mut r = Rig::new(vec![leg(1, "INFY")]);
    r.tick("INFY", 10_000, t0());
    let id = r.last().client_order_id.clone();
    r.event(&id, OrderEvent::Unknown).unwrap();
    let mut again = rebuilt(&r);
    // A crash before any report leaves a live order: that is unknown as well.
    let mut live = Rig::new(vec![leg(1, "INFY")]);
    live.tick("INFY", 10_000, t0());
    let mut crashed = rebuilt(&live);
    for r in [&mut r, &mut again, &mut crashed] {
        assert_eq!(r.tick("INFY", 9_990, t0() + S), 0);
        assert_eq!(r.kinds(), [(EmitKind::Reconcile, Purpose::Entry)]);
        assert_eq!(r.out[0].intent.client_order_id, id);
        assert_eq!(r.p.bytes(&r.out[0]), None);
        r.timer(t0() + 2 * S - 1);
        assert!(r.out.is_empty());
        r.timer(t0() + 2 * S);
        assert_eq!(r.kinds(), [(EmitKind::Reconcile, Purpose::Entry)]);
        // Resolved: the fill is guarded by the stop as usual.
        r.event(&id, filled(100)).unwrap();
        assert_eq!(r.tick("INFY", 9_700, t0() + 3 * S), 1);
    }
}

#[test]
fn unknown_exit_blocks_a_second_exit() {
    let mut r = Rig::holding(100);
    r.tick("INFY", 9_700, t0() + S);
    let id = r.last().client_order_id.clone();
    r.event(&id, OrderEvent::Unknown).unwrap();
    let mut again = rebuilt(&r);
    for r in [&mut r, &mut again] {
        for n in 2..20 {
            assert_eq!(r.tick("INFY", 9_700 - n, t0() + n * S), 0);
        }
        r.event(&id, OrderEvent::Cancelled { total_filled: 10 })
            .unwrap();
        assert_eq!(r.tick("INFY", 9_700, t0() + 20 * S), 1);
        assert_eq!(r.last().qty, 90);
        assert!(r.last().client_order_id.ends_with("X00002"));
    }
}

#[test]
fn record_is_strict() {
    let mut r = Rig::holding(40);
    r.tick("INFY", 9_700, t0() + S);
    let s = spec(vec![leg(1, "INFY")]);
    let load = |text: &str| {
        Program::from_record(text, &s, &session(), &ExecConfig::default())
            .map(|p| p.to_record())
            .map_err(|e| e.code)
    };
    let good = r.p.to_record();
    let settled = load(&good).unwrap();
    assert_eq!(load(&settled).unwrap(), settled);
    for cut in 0..good.len() {
        assert!(load(&good[..cut]).is_err(), "cut at {cut}");
    }
    let (head, state) = good.split_at(good.find("\nleg ").unwrap() + 1);
    let mut words: Vec<&str> = state.trim_end().split(' ').collect();
    assert_eq!((words[3], words[4], words[5]), ("40", "0", "40"));
    // Overfull, oversold, no such order state, sign, leading zero.
    for (at, value) in [
        (3, "101"),
        (4, "41"),
        (5, "41"),
        (1, "4"),
        (8, "+1"),
        (3, "040"),
    ] {
        let old = std::mem::replace(&mut words[at], value);
        let text = format!("{head}{}\n", words.join(" "));
        assert_eq!(load(&text), Err("RECORD_CORRUPT"), "{at} {value}");
        words[at] = old;
    }
    assert_eq!(load(&format!("{good}\n")), Err("RECORD_CORRUPT"));
    let mut other = s.clone();
    other.legs[0].stop_paise -= 5;
    let err = Program::from_record(&good, &other, &session(), &ExecConfig::default());
    assert_eq!(err.unwrap_err().code, "RECORD_OTHER_PLAN");
}

// ---------------------------------------------------------- pacer and replay

/// Small seeded generator, so every run is the same run.
struct Rng(u64);
impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

#[test]
fn exits_take_the_tokens_before_entries() {
    let names: Vec<String> = (0..9).map(|n| format!("S{n}")).collect();
    let mut legs: Vec<Leg> = names.iter().zip(1..).map(|(s, id)| leg(id, s)).collect();
    legs.push(leg(10, "S0"));
    legs[9].trigger = Trigger::AtOrBelow(9_900);
    legs[9].stop_paise = 9_700;
    let mut r = Rig::new(legs);
    for (n, name) in names.iter().enumerate() {
        let now = t0() + n as u64 * 2_000;
        assert_eq!(r.tick(name, 10_000, now), 1);
        let id = r.last().client_order_id.clone();
        r.event(&id, filled(100)).unwrap();
    }
    for name in &names {
        r.tick(name, 9_990, t0() + 30 * S);
    }
    // Leg 1 stops out on the very tick that would let leg 10 buy.
    r.gate.kill = false;
    assert_eq!(r.tick("S0", 9_800, t0() + 31 * S), 2);
    assert_eq!(r.sent[r.sent.len() - 2].1.purpose, Purpose::Exit);
    r.gate.rescue = true;
    // Six of the other eight fit into this second, the last two wait.
    assert_eq!(r.timer(t0() + 31 * S + 1), 6);
    assert_eq!(r.timer(t0() + 32 * S), 0);
    assert!(r.reasons().contains(&Reason::Paced));
    assert_eq!(r.timer(t0() + 32 * S + 1), 2);
}

/// Runs a random day; returns (time, bytes) for every order. Time is the sum
/// of the forward steps the program saw, so a step back never counts as waiting.
fn random_run(seed: u64, jumps: bool) -> Vec<(u64, Vec<u8>)> {
    let mut rng = Rng(seed);
    let legs: Vec<Leg> = (1..=40).map(|id| leg(id, &format!("S{id}"))).collect();
    let mut r = Rig::new(legs);
    let mut open: Vec<String> = Vec::new();
    let (mut now, mut waited, mut log) = (t0(), 0, Vec::new());
    let mut requests: Vec<u64> = Vec::new();
    for step in 0..6_000 {
        let mut ahead = rng.below(60);
        if jumps && rng.below(50) == 0 {
            match rng.below(2) {
                0 => now -= rng.below(5_000),
                _ => ahead += rng.below(5_000),
            }
        }
        now += ahead;
        waited += ahead;
        r.gate.kill = step > 5_500;
        let symbol = format!("S{}", 1 + rng.below(40));
        let before = r.sent.len();
        r.tick(&symbol, 9_700 + rng.below(800), now);
        requests.extend(
            r.out
                .iter()
                .filter(|e| e.kind != EmitKind::Reconcile)
                .map(|_| waited),
        );
        for (_, emit, bytes) in &r.sent[before..] {
            log.push((waited, bytes.clone()));
            open.push(emit.intent.client_order_id.clone());
        }
        if !open.is_empty() && rng.below(2) == 0 {
            let id = open.swap_remove(rng.below(open.len() as u64) as usize);
            let qty = r.sent.iter().find(|s| s.1.intent.client_order_id == id);
            let qty = qty.unwrap().1.intent.qty;
            let part = rng.below(qty + 1);
            let _ = match rng.below(5) {
                0 => r.event(&id, OrderEvent::Unknown),
                1 => r.event(&id, OrderEvent::Rejected),
                2 => r.event(&id, OrderEvent::Cancelled { total_filled: part }),
                _ => r.event(&id, filled(qty)),
            };
        }
        for run in &r.p.legs {
            assert!(run.st.plausible(&run.leg), "{:?}", run.st);
        }
        if rng.below(500) == 0 {
            let sent = std::mem::take(&mut r.sent);
            r = rebuilt(&r);
            r.sent = sent;
        }
    }
    for (i, start) in requests.iter().enumerate() {
        let in_window = requests[i..].iter().take_while(|t| **t - start <= S);
        assert!(in_window.count() <= MAX_ORDERS_PER_SEC, "seed {seed}");
    }
    // One id only ever stands for one order.
    let mut ids: Vec<_> = r.sent.iter().map(|s| &s.1.intent.client_order_id).collect();
    let all = ids.len();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), all);
    assert!(all > 60, "only {all} orders");
    log
}

#[test]
fn never_above_eight_requests_in_any_second() {
    for seed in 1..=20 {
        random_run(seed, seed % 2 == 0);
    }
    // And the limit is really reached: the ninth leg waits a full second.
    let legs = (1..=9).map(|id| leg(id, "INFY")).collect();
    let mut r = Rig::new(legs);
    assert_eq!(r.tick("INFY", 10_000, t0()), 8);
    assert_eq!(r.gate.allowed.len(), 8);
    assert_eq!(r.tick("INFY", 9_999, t0() + 1_000), 0);
    assert_eq!(r.tick("INFY", 9_998, t0() + 1_001), 1);
}

#[test]
fn same_ticks_give_the_same_bytes() {
    for seed in [7, 8] {
        assert_eq!(random_run(seed, true), random_run(seed, true));
    }
}

// ------------------------------------------------------- compile and session

#[test]
fn compile_refuses_a_bad_plan() {
    type Change = fn(&mut ProgramSpec);
    let cases: [(Change, &str); 24] = [
        (|s| s.legs.clear(), "PLAN_LEG_COUNT"),
        (
            |s| s.legs = (0..65).map(|i| leg(i, "A")).collect(),
            "PLAN_LEG_COUNT",
        ),
        (|s| s.legs.push(leg(1, "TCS")), "LEG_ID_DUPLICATE"),
        (|s| s.legs[0].leg_id = 100_000, "LEG_ID_INVALID"),
        (
            |s| s.valid_until_ms = s.valid_from_ms,
            "PLAN_WINDOW_INVALID",
        ),
        (|s| s.valid_until_ms += 86_400_000, "PLAN_WINDOW_INVALID"),
        (|s| s.valid_until_ms = u64::MAX, "PLAN_WINDOW_INVALID"),
        (
            |s| {
                s.valid_from_ms += 2 * 86_400_000;
                s.valid_until_ms += 2 * 86_400_000;
            },
            "PLAN_NOT_A_TRADING_DAY",
        ),
        (
            |s| s.legs[0].instrument.symbol = "IN\"FY".into(),
            "LEG_SYMBOL_INVALID",
        ),
        (
            |s| s.legs[0].instrument.symbol = "infy".into(),
            "LEG_SYMBOL_INVALID",
        ),
        (
            |s| s.legs[0].instrument.symbol.clear(),
            "LEG_SYMBOL_INVALID",
        ),
        (
            |s| s.legs[0].instrument.tick_paise = 0,
            "LEG_INSTRUMENT_INVALID",
        ),
        (
            |s| s.legs[0].instrument.upper_circuit_paise = 8_000,
            "LEG_CIRCUIT_INVALID",
        ),
        (|s| s.legs[0].qty = 0, "LEG_QTY_INVALID"),
        (|s| s.legs[0].instrument.lot = 3, "LEG_QTY_INVALID"),
        (|s| s.legs[0].limit_paise = 10_003, "LEG_LIMIT_INVALID"),
        (|s| s.legs[0].limit_paise = 10_305, "LEG_LIMIT_INVALID"),
        (|s| s.legs[0].limit_paise = 11_005, "LEG_LIMIT_INVALID"),
        (
            |s| s.legs[0].max_distance_bps = 2_001,
            "LEG_REFERENCE_INVALID",
        ),
        (|s| s.legs[0].stop_paise = 10_000, "LEG_STOP_INVALID"),
        (|s| s.legs[0].stop_paise = 9_000, "LEG_STOP_INVALID"),
        (
            |s| s.legs[0].target_paise = Some(10_005),
            "LEG_TARGET_INVALID",
        ),
        (
            |s| s.legs[0].trigger = Trigger::AtOrBelow(9_800),
            "LEG_TRIGGER_INVALID",
        ),
        (|s| s.legs[0].max_tick_age_ms = 0, "LEG_TICK_AGE_INVALID"),
    ];
    for (change, code) in cases {
        let mut s = spec(vec![leg(1, "INFY")]);
        change(&mut s);
        let got = compile(&s, &session(), &ExecConfig::default());
        assert_eq!(got.err().map(|e| e.code), Some(code));
    }
    let cfg = ExecConfig {
        exit_slippage_bps: 1_001,
        ..ExecConfig::default()
    };
    let got = compile(&spec(vec![leg(1, "INFY")]), &session(), &cfg);
    assert_eq!(got.unwrap_err().code, "EXEC_CONFIG_INVALID");
}

#[test]
fn extreme_numbers_do_not_panic() {
    let mut l = leg(1, "INFY");
    l.instrument.lower_circuit_paise = 0;
    l.instrument.upper_circuit_paise = 0;
    let mut r = Rig::new(vec![l]);
    let prices = [0, 1, 10_000, MAX_PRICE_PAISE, u64::MAX];
    for now in [t0(), 0, u64::MAX, t0() + 1] {
        for ts in [0, t0(), u64::MAX] {
            for price in prices {
                r.raw("INFY", price, ts, now);
                r.timer(now);
            }
        }
    }
    let mut r = Rig::holding(100);
    // Slippage below the first tick still gives a legal price.
    r.p.legs[0].leg.instrument.lower_circuit_paise = 0;
    r.p.legs[0].leg.instrument.upper_circuit_paise = 0;
    assert_eq!(r.tick("INFY", 1, t0() + S), 1);
    assert_eq!(r.last().limit_paise, 5);
}

#[test]
fn civil_dates_and_nse_hours() {
    assert_eq!(day_number(1970, 1, 1), Some(0));
    assert_eq!(day_number(2000, 2, 29), Some(11_016));
    assert_eq!(day_number(2024, 12, 31), Some(20_088));
    assert_eq!(day_number(2025, 1, 1), Some(20_089));
    assert_eq!(day_number(2026, 12, 23), Some(20_810));
    for bad in [
        (2026, 2, 29),
        (2100, 2, 29),
        (2026, 4, 31),
        (2026, 13, 1),
        (2026, 0, 1),
        (2026, 1, 0),
        (1969, 12, 31),
    ] {
        assert_eq!(day_number(bad.0, bad.1, bad.2), None, "{bad:?}");
    }
    // Every date from 1970 to 2400 follows the one before it.
    let mut want = 0;
    for y in 1970..2400 {
        for m in 1..=12 {
            for d in 1..=31 {
                if let Some(got) = day_number(y, m, d) {
                    assert_eq!(got, want, "{y}-{m}-{d}");
                    want += 1;
                }
            }
        }
    }
    let s = session();
    // 03:45 UTC is 09:15 IST. This stamp is 2026-12-23T03:45:00Z.
    assert_eq!(at(WED, hm(9, 15)), 1_797_997_500_000);
    let phase = |d, t| s.phase(at(d, t));
    for (t, want) in [
        (hm(9, 0) - 1, Phase::Closed),
        (hm(9, 0), Phase::PreOpen),
        (hm(9, 15) - 1, Phase::PreOpen),
        (hm(9, 15), Phase::Entry),
        (hm(14, 45), Phase::ExitOnly),
        (hm(15, 0), Phase::Flatten),
        (hm(15, 30) - 1, Phase::Flatten),
        (hm(15, 30), Phase::Closed),
    ] {
        assert_eq!(phase(WED, t), want);
    }
    let noon = hm(12, 0);
    for d in [(2026, 12, 25), (2026, 12, 26), (2026, 12, 27)] {
        assert_eq!(phase(d, noon), Phase::Closed, "{d:?}");
    }
    for d in [(2026, 12, 28), (2027, 1, 1), (2028, 2, 29)] {
        assert_eq!(phase(d, noon), Phase::Entry, "{d:?}");
    }
    assert_eq!(s.phase(u64::MAX), Phase::Closed);
    assert!(Session::nse(&[(2026, 2, 30)]).is_err());
    for (last, flat) in [
        (hm(9, 15), hm(15, 0)),
        (hm(15, 0), hm(14, 0)),
        (hm(14, 0), hm(15, 30)),
    ] {
        assert!(Session::new(last, flat, &[]).is_err());
    }
}

// ----------------------------------------------------------------- benchmark

/// In-process time only, tick to bytes. No network, no venue, no disk.
/// rustc --edition 2021 -C opt-level=3 --test ... && tc exec::tests::bench --ignored --nocapture
#[test]
#[ignore]
fn bench_tick_to_bytes() {
    use std::hint::black_box;
    use std::time::Instant;
    const N: usize = 200_000;
    let show = |name: &str, mut ns: Vec<u128>| {
        ns.sort_unstable();
        println!(
            "{name}: p50 {} ns, p99 {} ns, p99.9 {} ns, max {} ns",
            ns[N / 2],
            ns[N / 100 * 99],
            ns[N / 1000 * 999],
            ns[N - 1]
        );
    };
    let legs = |n: u32| (1..=n).map(|id| leg(id, &format!("S{id}"))).collect();
    let tick = |price_paise, ts_ms| Tick {
        symbol: "S1".into(),
        price_paise,
        volume: 1,
        ts_ms,
    };
    show(
        "timer alone",
        (0..N)
            .map(|_| Instant::now().elapsed().as_nanos())
            .collect(),
    );
    for n in [1, 8, 64] {
        let fresh = Rig::new(legs(n));
        let mut gate = Gate::default();
        gate.allowed.reserve(2);
        let mut out = Vec::with_capacity(8);
        let mut held = fresh.p.clone();
        held.legs[0].st.entry = Order::Ended;
        held.legs[0].st.bought = 100;
        for (name, start, price) in [
            ("tick -> buy bytes", &fresh.p, 10_000),
            ("tick -> stop exit bytes", &held, 9_700),
        ] {
            let ns = (0..N as u64).map(|k| {
                let mut p = start.clone();
                let tick = tick(price, t0() + k);
                out.clear();
                gate.allowed.clear();
                let begin = Instant::now();
                p.on_tick(black_box(&tick), t0() + k, &mut gate, &mut out);
                let len = black_box(p.bytes(&out[0])).map(<[u8]>::len);
                let took = begin.elapsed().as_nanos();
                assert!(len > Some(100));
                took
            });
            show(&format!("{n} legs, {name}"), ns.collect());
        }
        let mut p = fresh.p.clone();
        let ns = (0..N as u64).map(|k| {
            let tick = tick(10_001 + k % 7, t0() + k);
            out.clear();
            let begin = Instant::now();
            p.on_tick(black_box(&tick), t0() + k, &mut gate, &mut out);
            let took = begin.elapsed().as_nanos();
            assert!(out.is_empty());
            took
        });
        show(&format!("{n} legs, tick -> no order"), ns.collect());
    }
}
