use super::*;

/// Not cryptographic; it only has to react to every input byte.
pub fn hash(b: &[u8]) -> Digest {
    let mut out = [0u8; 32];
    for (lane, chunk) in out.chunks_mut(8).enumerate() {
        let mut h = 0xcbf2_9ce4_8422_2325u64 ^ (lane as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        for x in b {
            h = (h ^ u64::from(*x)).wrapping_mul(0x0000_0100_0000_01b3);
            h ^= h >> 29;
        }
        chunk.copy_from_slice(&h.to_be_bytes());
    }
    out
}

pub const T0: u64 = 1_000_000;
pub const AGE: u64 = 2_000;

pub fn inst() -> Instrument {
    Instrument {
        symbol: "RELIANCE".into(),
        tick_paise: 5,
        lot: 1,
        lower_circuit_paise: 111_100,
        upper_circuit_paise: 135_800,
    }
}

pub fn snap_with(cash: i128, taken: u64) -> Snapshot {
    Snapshot::new(
        taken,
        vec![
            ("RELIANCE.ltp".into(), 123_457, Unit::Paise),
            ("ACCOUNT.cash".into(), cash, Unit::Paise),
        ],
        vec![(
            "RELIANCE.closes".into(),
            Unit::Paise,
            vec![123_000, 123_200, 123_500],
        )],
    )
    .unwrap()
}

pub fn snap() -> Snapshot {
    snap_with(10_000_000, T0)
}

pub fn node(id: &str, op: Op, args: &[&str], unit: Unit, r: Option<Rounding>) -> Node {
    Node {
        id: id.into(),
        op,
        args: args.iter().map(|s| s.to_string()).collect(),
        unit,
        rounding: r,
    }
}

pub fn claim(name: &str, node: &str, value: i128) -> Claim {
    Claim {
        name: name.into(),
        node: node.into(),
        value,
    }
}

/// limit 1234.55, stop 2% lower = 1209.85, risk 104 bps of Rs 1,00,000 =
/// Rs 1040, so 104000 / 2470 = 42 shares.
pub fn ir() -> CalcIr {
    use Rounding::*;
    CalcIr {
        symbol: "RELIANCE".into(),
        snapshot: snap().digest(hash),
        inputs: vec![
            Input {
                name: "ltp".into(),
                field: "RELIANCE.ltp".into(),
            },
            Input {
                name: "cash".into(),
                field: "ACCOUNT.cash".into(),
            },
        ],
        params: vec![
            Param {
                name: "risk_bps".into(),
                value: 104,
                unit: Unit::Bps,
            },
            Param {
                name: "stop_bps".into(),
                value: 200,
                unit: Unit::Bps,
            },
        ],
        nodes: vec![
            node("limit_px", Op::Round, &["ltp"], Unit::Paise, Some(TickDown)),
            node(
                "stop_px",
                Op::SubBps,
                &["limit_px", "stop_bps"],
                Unit::Paise,
                Some(TickDown),
            ),
            node(
                "budget",
                Op::MulBps,
                &["cash", "risk_bps"],
                Unit::Paise,
                Some(Floor),
            ),
            node(
                "per_share",
                Op::Sub,
                &["limit_px", "stop_px"],
                Unit::Paise,
                None,
            ),
            node(
                "size",
                Op::Div,
                &["budget", "per_share"],
                Unit::Shares,
                Some(LotDown),
            ),
        ],
        claims: vec![
            claim("qty", "size", 42),
            claim("limit", "limit_px", 123_455),
            claim("stop", "stop_px", 120_985),
        ],
    }
}

pub const PROSE: &str = "At 9:20 RELIANCE looks fine: buy 42 shares, limit Rs 1,234.55, \
stop 1209.85 (2% lower), risking 1.04% of cash.";

pub fn run(ir: &CalcIr, prose: &str) -> Result<Certificate, Vec<Diff>> {
    verify(ir, &snap(), &inst(), prose, T0 + 1_000, AGE, hash)
}

pub fn codes(r: Result<Certificate, Vec<Diff>>) -> Vec<&'static str> {
    r.unwrap_err().iter().map(|d| d.code).collect()
}

#[test]
fn a_tenfold_quantity_claim_is_caught_and_names_the_div_node() {
    let mut i = ir();
    i.claims[0].value = 420;
    let diffs = run(&i, "").unwrap_err();
    assert_eq!(diffs.len(), 1, "{diffs:?}");
    let d = &diffs[0];
    assert_eq!(d.code, CALC_CLAIM_MISMATCH);
    assert_eq!(d.claim.as_deref(), Some("qty"));
    assert_eq!(d.node.as_deref(), Some("size"));
    assert_eq!((d.claimed, d.recomputed), (Some(420), Some(42)));
    assert!(
        d.text.contains("size") && d.text.contains("div"),
        "{}",
        d.text
    );
}

#[test]
fn a_clean_plan_gets_a_certificate_with_the_recomputed_values() {
    let c = run(&ir(), PROSE).unwrap();
    assert_eq!(
        (c.symbol(), c.qty(), c.limit_paise(), c.stop_paise()),
        ("RELIANCE", 42, 123_455, 120_985)
    );
    assert_eq!(c.claims()[0], ("qty".to_string(), 42, Unit::Shares));
    assert_eq!(c.snapshot_digest(), &snap().digest(hash));
    assert_eq!(c.snapshot_taken_at_ms(), T0);
}

/// Changes the clean graph and returns the codes that come back.
fn after(change: impl Fn(&mut CalcIr)) -> Vec<&'static str> {
    let mut i = ir();
    change(&mut i);
    codes(run(&i, ""))
}

#[test]
fn unbound_inputs_and_args() {
    let typo = |i: &mut CalcIr| i.inputs[0].field = "RELIANCE.lpt".into();
    assert_eq!(after(typo), [CALC_UNBOUND_INPUT]);
    let arg = |i: &mut CalcIr| i.nodes[0].args[0] = "ghost".into();
    assert_eq!(after(arg), [CALC_UNBOUND_INPUT]);
}

#[test]
fn snapshot_mismatch_says_nothing_about_values() {
    let flip = |i: &mut CalcIr| {
        i.snapshot[31] ^= 1;
        i.claims[0].value = 420;
    };
    assert_eq!(after(flip), [CALC_SNAPSHOT_MISMATCH]);
    let other = |i: &mut CalcIr| i.symbol = "TCS".into();
    assert_eq!(after(other), [CALC_SYMBOL_MISMATCH]);
}

#[test]
fn stale_and_future_snapshots() {
    let at = |now, age| verify(&ir(), &snap(), &inst(), "", now, age, hash);
    assert!(at(T0 + AGE, AGE).is_ok());
    assert!(at(T0, 0).is_ok());
    assert_eq!(codes(at(T0 + AGE + 1, AGE)), [snapshot::SNAPSHOT_STALE]);
    assert_eq!(codes(at(T0 - 1, AGE)), [snapshot::SNAPSHOT_FROM_FUTURE]);
}

#[test]
fn unit_mistakes() {
    let arg = |i: &mut CalcIr| i.nodes[2].args[1] = "ltp".into();
    assert_eq!(after(arg), [CALC_UNIT_MISMATCH]);
    // qty in paise: the graph is well typed, the claim is not.
    let claim = |i: &mut CalcIr| i.claims[0] = super::tests::claim("qty", "budget", 104_000);
    assert_eq!(after(claim), [CALC_UNIT_MISMATCH]);
    let lot = |i: &mut CalcIr| i.nodes[0].rounding = Some(Rounding::LotDown);
    assert_eq!(after(lot), [CALC_UNIT_MISMATCH]);
    let tick = |i: &mut CalcIr| i.nodes[4].rounding = Some(Rounding::TickDown);
    assert_eq!(after(tick), [CALC_UNIT_MISMATCH]);
}

#[test]
fn literals_are_only_small_bps_secs_and_counts() {
    for unit in [Unit::Paise, Unit::Shares, Unit::Lots] {
        let p = |i: &mut CalcIr| {
            i.params.push(Param {
                name: "x".into(),
                value: 1,
                unit,
            })
        };
        assert_eq!(after(p), [CALC_LITERAL_FORBIDDEN]);
    }
    for (value, unit) in [
        (100_001, Unit::Bps),
        (-1, Unit::Bps),
        (1_001, Unit::Count),
        (86_401, Unit::Secs),
    ] {
        let p = |i: &mut CalcIr| {
            i.params[0].value = value;
            i.params[0].unit = unit;
        };
        assert!(after(p).contains(&CALC_LITERAL_FORBIDDEN));
    }
}

#[test]
fn tick_lot_and_circuit() {
    let floor = |i: &mut CalcIr| {
        i.nodes[0].rounding = Some(Rounding::Floor);
        i.claims[1].value = 123_457;
        i.claims[2].value = 120_985;
    };
    assert_eq!(after(floor), [CALC_OFF_TICK]);

    let mut lots = inst();
    lots.lot = 25;
    let check = |i: &CalcIr, inst: &Instrument| verify(i, &snap(), inst, "", T0, AGE, hash);
    let mut i = ir();
    i.nodes[4].rounding = Some(Rounding::Floor);
    assert_eq!(codes(check(&i, &lots)), [CALC_OFF_LOT]);
    i.nodes[4].rounding = Some(Rounding::LotDown);
    i.claims[0].value = 25;
    assert_eq!(check(&i, &lots).unwrap().qty(), 25);
    lots.lot = 50;
    i.claims[0].value = 0;
    assert_eq!(codes(check(&i, &lots)), [CALC_QTY_NOT_POSITIVE]);

    let mut band = inst();
    band.upper_circuit_paise = 123_455;
    band.lower_circuit_paise = 120_985;
    assert!(check(&ir(), &band).is_ok(), "the band includes its ends");
    band.upper_circuit_paise -= 5;
    assert_eq!(codes(check(&ir(), &band)), [CALC_OUTSIDE_CIRCUIT]);
    band.upper_circuit_paise += 5;
    band.lower_circuit_paise += 5;
    assert_eq!(codes(check(&ir(), &band)), [CALC_OUTSIDE_CIRCUIT]);
    for (tick, lot, low) in [(0, 1, 1), (5, 0, 1), (5, 1, 0), (5, 1, 999_999)] {
        let bad = Instrument {
            tick_paise: tick,
            lot,
            lower_circuit_paise: low,
            ..inst()
        };
        assert_eq!(codes(check(&ir(), &bad)), [CALC_BAD_INSTRUMENT]);
    }
}

#[test]
fn stop_must_be_below_limit_and_from_this_symbol() {
    let equal = |i: &mut CalcIr| i.claims[2] = claim("stop", "limit_px", 123_455);
    assert_eq!(after(equal), [CALC_STOP_NOT_BELOW_LIMIT]);
    let cash = |i: &mut CalcIr| {
        i.nodes[0].args[0] = "cash".into();
    };
    assert!(after(cash).contains(&CALC_FOREIGN_PRICE));
}

#[test]
fn missing_claims_and_missing_rounding() {
    for k in 0..3 {
        assert_eq!(
            after(|i| {
                i.claims.remove(k);
            }),
            [CALC_CLAIM_MISSING]
        );
    }
    assert_eq!(
        after(|i| i.nodes[2].rounding = None),
        [CALC_ROUNDING_MISSING]
    );
}

#[test]
fn graph_shape() {
    let bad: [&dyn Fn(&mut CalcIr); 11] = [
        &|i| i.nodes.swap(0, 1),                                // forward reference
        &|i| i.nodes[0].args[0] = "limit_px".into(),            // cycle
        &|i| i.nodes[0].args.push("cash".into()),               // arity
        &|i| i.nodes[2].args.clear(),                           // no args at all
        &|i| i.nodes[4].id = "ltp".into(),                      // duplicate name
        &|i| i.claims[0].node = "ghost".into(),                 // claim on nothing
        &|i| i.claims[0].node = "cash".into(),                  // claim on an input
        &|i| i.claims.push(claim("qty", "size", 42)),           // claim twice
        &|i| i.claims.push(claim("9lives", "size", 42)),        // bad name
        &|i| i.nodes = vec![i.nodes[0].clone(); MAX_NODES + 1], // too many
        &|i| i.inputs[0].field = "RELIANCE.closes".into(),      // series as a value
    ];
    for (k, change) in bad.iter().enumerate() {
        assert!(after(change).contains(&CALC_GRAPH_INVALID), "case {k}");
    }
    let long = "x".repeat(MAX_PROSE_BYTES + 1);
    assert_eq!(codes(run(&ir(), &long)), [CALC_GRAPH_INVALID]);
}

#[test]
fn division_by_zero_and_overflow() {
    let zero = |i: &mut CalcIr| i.nodes[3].args[1] = "limit_px".into();
    assert_eq!(after(zero), [CALC_DIV_ZERO]);
    for cash in [i128::MAX, i128::MIN] {
        let s = snap_with(cash, T0);
        let mut i = ir();
        i.snapshot = s.digest(hash);
        let r = verify(&i, &s, &inst(), "", T0, AGE, hash);
        assert_eq!(codes(r), [CALC_OVERFLOW]);
    }
    // A quantity that fits i128 but not an order.
    let s = snap_with(1i128 << 100, T0);
    let mut i = ir();
    i.snapshot = s.digest(hash);
    let r = verify(&i, &s, &inst(), "", T0, AGE, hash);
    assert!(codes(r).contains(&CALC_OVERFLOW));
}

#[test]
fn independent_mistakes_come_back_together() {
    let mut i = ir();
    i.claims[0].value = 420;
    i.claims[1].value = 123_450;
    i.params.push(Param {
        name: "price".into(),
        value: 5,
        unit: Unit::Paise,
    });
    let mut got = codes(run(&i, "target Rs 1,400"));
    got.sort();
    assert_eq!(
        got,
        [
            CALC_CLAIM_MISMATCH,
            CALC_CLAIM_MISMATCH,
            CALC_LITERAL_FORBIDDEN,
            CALC_UNBACKED_NUMBER
        ]
    );
}

#[test]
fn certificate_digest_reacts_to_snapshot_and_graph() {
    let cert = |s: &Snapshot, i: &CalcIr| {
        let mut i = i.clone();
        i.snapshot = s.digest(hash);
        *verify(&i, s, &inst(), "", T0 + 1, AGE, hash)
            .unwrap()
            .digest()
    };
    let base = cert(&snap(), &ir());
    assert_eq!(base, cert(&snap(), &ir()));
    let mut seen = vec![base];
    // One paisa of cash, one ms of age: same order, different certificate.
    for other in [snap_with(10_000_001, T0), snap_with(10_000_000, T0 + 1)] {
        let c = cert(&other, &ir());
        assert!(!seen.contains(&c));
        seen.push(c);
    }
    let changes: [&dyn Fn(&mut CalcIr); 5] = [
        &|i| i.claims.swap(0, 1),
        &|i| i.claims.push(claim("budget", "budget", 104_000)),
        &|i| i.nodes[3].rounding = Some(Rounding::Floor),
        &|i| i.inputs[1].name = "cush".into(),
        &|i| i.params[0].value = 104,
    ];
    for (k, change) in changes.iter().enumerate() {
        let mut i = ir();
        change(&mut i);
        for n in &mut i.nodes {
            for a in &mut n.args {
                if k == 3 && a == "cash" {
                    *a = "cush".into();
                }
            }
        }
        let c = cert(&snap(), &i);
        assert_eq!(seen.contains(&c), k == 4, "change {k}");
        seen.push(c);
    }
}

#[test]
fn every_byte_of_the_canonical_forms_reaches_the_certificate() {
    // The certificate hashes both canonical forms whole, so it is enough that
    // each part of a graph shows up there.
    let base = ir().canonical();
    let changes: [&dyn Fn(&mut CalcIr); 10] = [
        &|i| i.symbol.push('X'),
        &|i| i.snapshot[0] ^= 1,
        &|i| i.inputs[0].field.push('x'),
        &|i| i.params[0].value += 1,
        &|i| i.params[0].unit = Unit::Count,
        &|i| i.nodes[0].op = Op::Sum,
        &|i| i.nodes[0].args[0].push('x'),
        &|i| i.nodes[0].unit = Unit::Bps,
        &|i| i.nodes[0].rounding = None,
        &|i| i.claims[0].value += 1,
    ];
    for (k, change) in changes.iter().enumerate() {
        let mut i = ir();
        change(&mut i);
        assert_ne!(i.canonical().as_bytes(), base.as_bytes(), "change {k}");
    }
}

#[test]
fn snapshot_refuses_bad_data_and_ignores_order() {
    let f = |n: &str, v| (n.to_string(), v, Unit::Paise);
    let new = |fields, series| Snapshot::new(1, fields, series);
    let code = |r: Result<Snapshot, _>| -> &'static str {
        let e: super::super::types::Refusal = r.unwrap_err();
        e.code
    };
    let bad = snapshot::SNAPSHOT_INVALID;
    assert_eq!(code(new(vec![f("a", 1), f("a", 1)], vec![])), bad);
    let clash = vec![("a".to_string(), Unit::Paise, vec![1])];
    assert_eq!(code(new(vec![f("a", 1)], clash)), bad);
    for values in [vec![], vec![-1], vec![1; snapshot::MAX_SERIES_LEN + 1]] {
        let s = vec![("s".to_string(), Unit::Paise, values)];
        assert_eq!(code(new(vec![], s)), bad);
    }
    for name in ["", "a b", ".a", "\u{930}"] {
        assert_eq!(code(new(vec![f(name, 1)], vec![])), bad);
    }
    let ab = new(vec![f("a", 1), f("b", 2)], vec![]).unwrap();
    let ba = new(vec![f("b", 2), f("a", 1)], vec![]).unwrap();
    assert_eq!(ab.digest(hash), ba.digest(hash));
    // A one-value series is not a field.
    let s = vec![("a".to_string(), Unit::Paise, vec![1])];
    assert_ne!(
        new(vec![f("a", 1)], vec![]).unwrap().digest(hash),
        new(vec![], s).unwrap().digest(hash)
    );
}

#[test]
fn rounding_is_exact_on_both_sides_of_zero() {
    use Rounding::*;
    let r = |n, d, how, step| round(Exact::Ratio(n, d), how, step);
    for (n, d, floor, ceil, even) in [
        (5, 2, 2, 3, 2),
        (7, 2, 3, 4, 4),
        (-5, 2, -3, -2, -2),
        (5, -2, -3, -2, -2),
        (8, 3, 2, 3, 3),
        (7, 3, 2, 3, 2),
        (6, 3, 2, 2, 2),
    ] {
        assert_eq!(r(n, d, Floor, 1), Some(floor), "{n}/{d}");
        assert_eq!(r(n, d, Ceil, 1), Some(ceil), "{n}/{d}");
        assert_eq!(r(n, d, HalfEven, 1), Some(even), "{n}/{d}");
    }
    // 14.99 paise must go down to 10, not round to 15 first.
    assert_eq!(r(1499, 100, TickDown, 5), Some(10));
    assert_eq!(r(1001, 100, TickUp, 5), Some(15));
    assert_eq!(r(1000, 100, TickUp, 5), Some(10));
    assert_eq!(r(i128::MIN, -1, Floor, 1), None);
    let root = |s, d, how| round(Exact::Root(s, d), how, 1);
    assert_eq!(root(17, 1, Floor), Some(4));
    assert_eq!(root(17, 1, Ceil), Some(5));
    assert_eq!(root(16, 1, Ceil), Some(4));
    assert_eq!(root(20, 1, HalfEven), Some(4)); // 4.47
    assert_eq!(root(21, 1, HalfEven), Some(5)); // 4.58
    assert_eq!(root(25, 2, HalfEven), Some(2)); // exactly 2.5
}

#[test]
fn every_op_gives_the_hand_worked_value() {
    use Rounding::*;
    let run = |op, args: &[&[i128]], unit, r| {
        eval(&node("n", op, &[], unit, r), args, &inst()).map_err(|e| e.0)
    };
    let p = Unit::Paise;
    #[allow(clippy::type_complexity)]
    let cases: [(Op, &[&[i128]], Option<Rounding>, i128); 17] = [
        (Op::Add, &[&[7], &[5]], None, 12),
        (Op::Sub, &[&[7], &[9]], None, -2),
        (Op::Mul, &[&[7], &[5]], None, 35),
        (Op::MulBps, &[&[999], &[150]], Some(Floor), 14), // 14.985
        (Op::AddBps, &[&[999], &[150]], Some(Ceil), 1014), // 1013.985
        (Op::SubBps, &[&[999], &[150]], Some(Floor), 984), // 984.015
        (Op::Div, &[&[7], &[2]], Some(HalfEven), 4),
        (Op::RatioBps, &[&[1], &[3]], Some(Floor), 3333),
        (Op::Min, &[&[3], &[1], &[2]], None, 1),
        (Op::Max, &[&[3, 1, 9]], None, 9),
        (Op::Sum, &[&[3, 1, 9]], None, 13),
        (Op::Mean, &[&[3, 1, 9]], Some(Floor), 4),
        (Op::Stddev, &[&[2, 4, 4, 4, 5, 5, 7, 9]], Some(Floor), 2),
        (Op::Stddev, &[&[1, 2]], Some(Ceil), 1), // 0.5
        (Op::Ema, &[&[100, 200, 100], &[5000]], Some(Floor), 125), // 100, 150, 125
        (Op::Vwap, &[&[100, 200], &[1, 3]], Some(Floor), 175),
        (Op::Round, &[&[123_457]], Some(TickUp), 123_460),
    ];
    for (op, args, r, want) in cases {
        assert_eq!(run(op, args, p, r), Ok(want), "{}", op.tag());
    }
    let f = Some(Floor);
    assert_eq!(run(Op::Vwap, &[&[1], &[0]], p, f), Err(CALC_DIV_ZERO));
    assert_eq!(
        run(Op::Vwap, &[&[1, 2], &[1]], p, f),
        Err(CALC_GRAPH_INVALID)
    );
    assert_eq!(run(Op::RatioBps, &[&[1], &[0]], p, f), Err(CALC_DIV_ZERO));
    for alpha in [0, 10_001] {
        assert_eq!(
            run(Op::Ema, &[&[1], &[alpha]], p, f),
            Err(CALC_GRAPH_INVALID)
        );
    }
    let m = i128::MAX;
    for (op, args) in [
        (Op::Add, [&[m][..], &[1]]),
        (Op::Sub, [&[-m], &[2]]),
        (Op::Mul, [&[m], &[2]]),
        (Op::MulBps, [&[m], &[2]]),
        (Op::AddBps, [&[1], &[m]]),
        (Op::Sum, [&[m], &[1]]),
        (Op::Mean, [&[m], &[1]]),
        (Op::Stddev, [&[m], &[1]]),
        (Op::Ema, [&[m, 1], &[1]]),
        (Op::Vwap, [&[m, 1], &[2, 1]]),
        (Op::Vwap, [&[1, 1], &[m, 1]]),
        (Op::RatioBps, [&[m], &[1]]),
        (Op::Div, [&[i128::MIN], &[-1]]),
    ] {
        assert_eq!(run(op, &args, p, f), Err(CALC_OVERFLOW), "{}", op.tag());
    }
}

/// How many numbers in `text` the clean plan does not back.
fn unbacked(text: &str) -> usize {
    run(&ir(), text).map_or_else(|d| d.len(), |_| 0)
}

#[test]
fn natural_ways_to_write_a_backed_number_pass() {
    for ok in [
        PROSE,
        "limit 1234.55, 1,234.55, Rs 1,234.55, Rs. 1234.55, Rs1234.55, \u{20b9}1,234.55",
        "INR 1234.55 or 1234.55 rupees or 123455 paise",
        "cash 1,00,000 and 100,000 and 1 lakh and Rs 1 lakh and 100k",
        "42 shares; 42-share order; qty 42; qty: 42; qty = 42.",
        "stop 2% or 2.00% or 2 percent or 2 per cent or 200 bps or 200 basis points away",
        "limit: 1234.55\nstop: Rs 1209.85",
        "stop Rs 24.70 below the limit, so 24.70 a share",
        "RELIANCE at 9:15, 09:15 and 15:29:30, 9:15-9:30, 9:15am",
        "on 2026-12-22, 22-12-2026, 22/12/2026, 22 Dec, 22-Dec, Dec 22, May 5",
        "wait...42 shares",
        "",
    ] {
        assert_eq!(unbacked(ok), 0, "{ok}: {:?}", run(&ir(), ok));
    }
}

#[test]
fn numbers_nothing_backs_are_refused() {
    for bad in [
        "420 shares",
        "43",
        "Rs 42",
        "42%",
        "42 lots",
        "42 bps",
        "$42",
        "USD 42",
        "42nd",
        "42abc",
        "42.0",
        "12345.5,0",
        "-42 shares",
        "about 1235",
        "limit 123455",
        "Rs 1234.5",
        "1234.551",
        "12,34.55",
        "1.234.55",
        ".42 shares",
        "200%",
        "0.02%",
        "2 bps",
        "a bare 200",
        "42 lakh shares",
        "Rs 1 lakh crore",
        "99999999999999999999999999999999999999999",
        "\u{96a}\u{968} shares",
        "\u{bd} of cash",
        "target Rs 1,300 on 22 Dec",
        "22 Dec 2026",
        "ratio 1:3",
        "at 25:10",
        "TCS123",
        "Rs 42 shares",
        "31 dec",
        "Dec 22%",
        "limit 1209.85",
        "the stop is at Rs 1,234.55",
        "qty 1234.55 and qty of 100000",
    ] {
        assert!(unbacked(bad) > 0, "{bad}");
    }
}

#[test]
fn only_the_exact_symbol_is_exempt() {
    let audit = |text: &str, sym: &str| prose::audit(text, sym, &[], &[]).len();
    assert_eq!(audit("buy 3MINDIA now", "3MINDIA"), 0);
    assert_eq!(audit("buy 3MINDIA5 now", "3MINDIA"), 2);
    assert_eq!(audit("code 500325", "500325"), 1);
}

#[test]
fn an_idle_param_backs_nothing() {
    let mut i = ir();
    i.params.push(Param {
        name: "confidence".into(),
        value: 8_700,
        unit: Unit::Bps,
    });
    assert!(run(&i, "").is_ok());
    assert_eq!(codes(run(&i, "87% sure")), [CALC_UNBACKED_NUMBER]);
}

/// Text and names come from a model, so odd input must refuse, never panic.
#[test]
fn hostile_text_does_not_panic() {
    let pieces = [
        "9", ":", ".", ",", "-", "%", "Rs", " ", "\u{2212}", "k", "Dec", "\u{20b9}", "\0", "stop",
        "2026", "/", "=", "RELIANCE", "\u{968}", "x", "crore", "(", "15",
    ];
    let mut seed = 7u64;
    for _ in 0..4_000 {
        let mut text = String::new();
        for _ in 0..14 {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            text.push_str(pieces[(seed >> 33) as usize % pieces.len()]);
        }
        let _ = run(&ir(), &text);
    }
}

#[test]
fn sizes_and_names_are_bounded_on_their_own() {
    let bps = |name: &str| Param {
        name: name.into(),
        value: 1,
        unit: Unit::Bps,
    };
    let text = |change: &dyn Fn(&mut CalcIr)| {
        let mut i = ir();
        change(&mut i);
        run(&i, "").unwrap_err().remove(0).text
    };
    assert!(text(&|i| i.params.push(bps("ltp"))).contains("twice"));
    assert!(text(&|i| i.params.push(bps("a b"))).contains("names are"));
    let wide = |n: usize| {
        move |i: &mut CalcIr| {
            let args = vec!["ltp"; n];
            i.nodes
                .push(node("total", Op::Sum, &args, Unit::Paise, None))
        }
    };
    let mut i = ir();
    wide(MAX_LIST)(&mut i);
    assert!(run(&i, "").is_ok());
    assert!(text(&wide(MAX_LIST + 1)).contains("too large"));
    let long = |i: &mut CalcIr| {
        for k in 0..MAX_NODES {
            let id = format!("n{k}");
            i.nodes
                .push(node(&id, Op::Sum, &["ltp"], Unit::Paise, None));
        }
    };
    assert!(text(&long).contains("too large"));
}

#[test]
fn a_claim_on_a_broken_node_does_not_also_fail_the_text() {
    let mut i = ir();
    i.nodes[3].args[1] = "limit_px".into();
    assert_eq!(codes(run(&i, "42 shares")), [CALC_DIV_ZERO]);
    assert_eq!(
        codes(run(&i, "43 shares")),
        [CALC_DIV_ZERO, CALC_UNBACKED_NUMBER]
    );
}

#[test]
fn a_symbol_with_a_longer_name_is_another_symbol() {
    let mut i = ir();
    let s = Snapshot::new(
        T0,
        vec![
            ("RELIANCE2.ltp".into(), 123_457, Unit::Paise),
            ("ACCOUNT.cash".into(), 10_000_000, Unit::Paise),
        ],
        vec![],
    )
    .unwrap();
    i.snapshot = s.digest(hash);
    i.inputs[0].field = "RELIANCE2.ltp".into();
    let r = verify(&i, &s, &inst(), "", T0, AGE, hash);
    assert_eq!(codes(r), [CALC_FOREIGN_PRICE, CALC_FOREIGN_PRICE]);
}

/// Same graph and snapshot, but the lot changes a value nobody claimed.
#[test]
fn unclaimed_values_are_in_the_certificate_digest() {
    let mut i = ir();
    let args = ["cash", "limit_px"];
    let lot = Some(Rounding::LotDown);
    i.nodes
        .push(node("by_cash", Op::Div, &args, Unit::Shares, lot));
    let cert = |lot| {
        let inst = Instrument { lot, ..inst() };
        *verify(&i, &snap(), &inst, "", T0, AGE, hash)
            .unwrap()
            .digest()
    };
    assert_ne!(cert(1), cert(2));
}

/// Random graphs over extreme values: refuse or certify, never panic.
#[test]
fn hostile_graphs_do_not_panic() {
    use Op::*;
    use Rounding::*;
    let ops = [
        Add, Sub, Mul, MulBps, AddBps, SubBps, Div, RatioBps, Min, Max, Sum, Mean, Stddev, Ema,
        Vwap, Round,
    ];
    let how = [Floor, Ceil, HalfEven, TickDown, TickUp, LotDown];
    let units = [Unit::Paise, Unit::Bps, Unit::Shares, Unit::Count];
    let names = ["p", "m", "b", "s", "v", "n0", "n1", "n2", "n3", "ghost"];
    let field = |n: &str| format!("RELIANCE.{n}");
    let s = Snapshot::new(
        T0,
        vec![
            (field("p"), 123_455, Unit::Paise),
            (field("m"), i128::MIN, Unit::Paise),
            (field("b"), i128::MAX, Unit::Bps),
        ],
        vec![
            (field("s"), Unit::Paise, vec![i128::MAX, 0, 1]),
            (field("v"), Unit::Shares, vec![0, 0, i128::MAX]),
        ],
    )
    .unwrap();
    let mut seed = 11u64;
    let mut next = |n: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) as usize % n
    };
    for _ in 0..30_000 {
        let nodes = (0..5)
            .map(|k| {
                let args: Vec<_> = (0..1 + next(2)).map(|_| names[next(names.len())]).collect();
                let r = (next(5) > 0).then(|| how[next(how.len())]);
                let id = format!("n{k}");
                node(&id, ops[next(ops.len())], &args, units[next(4)], r)
            })
            .collect();
        let i = CalcIr {
            symbol: "RELIANCE".into(),
            snapshot: s.digest(hash),
            inputs: ["p", "m", "b", "s", "v"]
                .map(|n| Input {
                    name: n.into(),
                    field: field(n),
                })
                .to_vec(),
            params: vec![],
            nodes,
            claims: ["qty", "limit", "stop"]
                .map(|n| claim(n, ["n1", "n2", "n4"][next(3)], 1))
                .to_vec(),
        };
        let _ = verify(&i, &s, &inst(), "1 share", T0, AGE, hash);
    }
}
