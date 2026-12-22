//! Injected mistakes against varied clean plans, from a fixed seed.
//!
//! The rates only describe this corpus. They say nothing about how often a
//! real agent errs, or about kinds of mistake that are not injected here.
//! Clean numbers come from `Plan::work`, which does the sums its own way
//! instead of asking the code under test.

use super::tests::{claim, hash, node};
use super::*;
use Unit::*;

struct Lcg(u64);

impl Lcg {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = (self.0)
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % n
    }
    fn between(&mut self, lo: i128, hi: i128) -> i128 {
        lo + i128::from(self.below((hi - lo + 1) as u64))
    }
    fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len() as u64) as usize]
    }
}

const T0: u64 = 50_000_000;
const AGE: u64 = 3_000;

#[derive(Clone)]
struct Plan {
    /// 0: ltp and a % stop. 1: EMA capped at ltp, two-sigma stop. 2: VWAP.
    kind: u64,
    symbol: &'static str,
    tick: i128,
    lot: i128,
    ltp: i128,
    cash: i128,
    closes: Vec<i128>,
    volumes: Vec<i128>,
    risk: i128,
    stop: i128,
    alpha: i128,
    style: u64,
    /// Which snapping steps the author forgot, to make honest off-tick or
    /// off-lot plans.
    snap_limit: bool,
    snap_stop: bool,
    snap_qty: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Work {
    qty: i128,
    limit: i128,
    stop: i128,
    budget: i128,
}

fn down(v: i128, step: i128) -> i128 {
    v - v.rem_euclid(step)
}

impl Plan {
    fn random(r: &mut Lcg) -> Plan {
        loop {
            let ltp = r.between(5_000, 400_000);
            let len = r.between(5, 30);
            let near = |r: &mut Lcg| ltp + r.between(-ltp / 60, ltp / 60);
            let p = Plan {
                kind: r.below(3),
                symbol: r.pick(&["RELIANCE", "TCS", "M&M", "3MINDIA", "BAJAJ-AUTO"]),
                tick: r.pick(&[1, 5, 5, 10]),
                lot: r.pick(&[1, 1, 5, 25]),
                ltp,
                cash: r.between(500_000, 90_000_000),
                closes: (0..len).map(|_| near(r)).collect(),
                volumes: (0..len).map(|_| r.between(1, 90_000)).collect(),
                risk: r.between(20, 300),
                stop: r.between(50, 600),
                alpha: r.between(500, 6_000),
                style: r.below(4),
                snap_limit: true,
                snap_stop: true,
                snap_qty: true,
            };
            // Only keep plans a sane author would send.
            if let Some(w) = p.work() {
                if w.qty > 0 && w.stop < w.limit && w.stop > ltp * 81 / 100 {
                    return p;
                }
            }
        }
    }

    fn work(&self) -> Option<Work> {
        let tick = |on: bool| if on { self.tick } else { 1 };
        let n = self.closes.len() as i128;
        let limit = match self.kind {
            0 => down(self.ltp, tick(self.snap_limit)),
            1 => {
                let mut e = self.closes[0] * 1_000_000;
                for c in &self.closes[1..] {
                    let x = c * 1_000_000 * self.alpha + e * (10_000 - self.alpha);
                    let (q, twice) = (x / 10_000, 2 * (x % 10_000));
                    e = q + i128::from(twice > 10_000 || twice == 10_000 && q % 2 == 1);
                }
                down((e / 1_000_000).min(self.ltp), tick(self.snap_limit))
            }
            _ => {
                let vol: i128 = self.volumes.iter().sum();
                let paid: i128 = self
                    .closes
                    .iter()
                    .zip(&self.volumes)
                    .map(|(c, v)| c * v)
                    .sum();
                let step = tick(self.snap_limit);
                let mut up = down(paid / vol, step);
                while up * vol < paid {
                    up += step;
                }
                up
            }
        };
        let stop = if self.kind == 1 {
            // Largest d with (d*n)^2 <= n*sum(x^2) - sum(x)^2, by counting up.
            let sum: i128 = self.closes.iter().sum();
            let spread = n * self.closes.iter().map(|c| c * c).sum::<i128>() - sum * sum;
            let mut d = 0;
            while ((d + 1) * n) * ((d + 1) * n) <= spread {
                d += 1;
            }
            limit - 2 * d
        } else {
            (limit * (10_000 - self.stop)).div_euclid(10_000)
        };
        let stop = down(stop, tick(self.snap_stop));
        let budget = self.cash * self.risk / 10_000;
        if limit <= stop || limit <= 0 {
            return None;
        }
        let shares = (budget / (limit - stop)).min(self.cash / limit);
        let qty = down(shares, if self.snap_qty { self.lot } else { 1 });
        Some(Work {
            qty,
            limit,
            stop,
            budget,
        })
    }

    fn snapshot(&self) -> Snapshot {
        let f = |s: &str| format!("{}.{s}", self.symbol);
        Snapshot::new(
            T0,
            vec![
                (f("ltp"), self.ltp, Paise),
                ("ACCOUNT.cash".into(), self.cash, Paise),
            ],
            vec![
                (f("closes"), Paise, self.closes.clone()),
                (f("volumes"), Shares, self.volumes.clone()),
            ],
        )
        .unwrap()
    }

    fn ir(&self, w: &Work) -> CalcIr {
        use Rounding::*;
        let input = |name: &str, field: String| Input {
            name: name.into(),
            field,
        };
        let f = |s: &str| format!("{}.{s}", self.symbol);
        let mut inputs = vec![input("ltp", f("ltp")), input("cash", "ACCOUNT.cash".into())];
        let mut params = vec![("risk_bps", self.risk)];
        let snap = |on: bool, r| Some(if on { r } else { Floor });
        let limit_r = snap(self.snap_limit, TickDown);
        let stop_r = snap(self.snap_stop, TickDown);
        let mut nodes = match self.kind {
            0 => vec![node("limit_px", Op::Round, &["ltp"], Paise, limit_r)],
            1 => vec![
                node("fair", Op::Ema, &["closes", "alpha"], Paise, Some(Floor)),
                node("limit_px", Op::Min, &["fair", "ltp"], Paise, limit_r),
            ],
            _ => {
                let up = Some(if self.snap_limit { TickUp } else { Ceil });
                vec![node(
                    "limit_px",
                    Op::Vwap,
                    &["closes", "volumes"],
                    Paise,
                    up,
                )]
            }
        };
        if self.kind == 1 {
            params.extend([("alpha", self.alpha), ("width_bps", 20_000)]);
            nodes.push(node("sigma", Op::Stddev, &["closes"], Paise, Some(Floor)));
            let wide = ["sigma", "width_bps"];
            nodes.push(node("wide", Op::MulBps, &wide, Paise, Some(Floor)));
            nodes.push(node(
                "stop_px",
                Op::Sub,
                &["limit_px", "wide"],
                Paise,
                stop_r,
            ));
        } else {
            params.push(("stop_bps", self.stop));
            let args = ["limit_px", "stop_bps"];
            nodes.push(node("stop_px", Op::SubBps, &args, Paise, stop_r));
        }
        if self.kind > 0 {
            inputs.push(input("closes", f("closes")));
        }
        if self.kind == 2 {
            inputs.push(input("volumes", f("volumes")));
        }
        let floor = Some(Floor);
        nodes.extend([
            node("budget", Op::MulBps, &["cash", "risk_bps"], Paise, floor),
            node("per_share", Op::Sub, &["limit_px", "stop_px"], Paise, None),
            node("by_risk", Op::Div, &["budget", "per_share"], Shares, floor),
            node("by_cash", Op::Div, &["cash", "limit_px"], Shares, floor),
            node(
                "size",
                Op::Min,
                &["by_risk", "by_cash"],
                Shares,
                snap(self.snap_qty, LotDown),
            ),
        ]);
        CalcIr {
            symbol: self.symbol.into(),
            snapshot: self.snapshot().digest(hash),
            inputs,
            params: params
                .into_iter()
                .map(|(name, value)| Param {
                    name: name.into(),
                    value,
                    unit: Bps,
                })
                .collect(),
            nodes,
            claims: vec![
                claim("qty", "size", w.qty),
                claim("limit", "limit_px", w.limit),
                claim("stop", "stop_px", w.stop),
                claim("budget", "budget", w.budget),
            ],
        }
    }

    fn prose(&self, w: &Work, risk: i128, ltp: i128) -> String {
        let rs = |v: i128| format!("{}.{:02}", v / 100, v % 100);
        let (sym, qty) = (self.symbol, w.qty);
        let (limit, stop, budget) = (rs(w.limit), rs(w.stop), rs(w.budget));
        match self.style {
            0 => format!(
                "Buy {qty} shares of {sym}, limit Rs {limit}, stop Rs {stop}. Risking {}% of cash.",
                rs(risk)
            ),
            1 => format!(
                "At 9:20 {sym} trades at {}. Enter {qty} at {limit} and leave at {stop}.",
                rs(ltp)
            ),
            2 => format!(
                "22 Dec: qty {qty}, limit = {limit}, stop is {stop}; budget Rs {budget}, {risk} bps."
            ),
            _ => format!("{sym} looks steady; take the trade."),
        }
    }

    fn case(&self) -> Case {
        // Plans that are off by design still have an order to write down.
        let w = self.work().unwrap();
        Case {
            ir: self.ir(&w),
            snapshot: self.snapshot(),
            instrument: Instrument {
                symbol: self.symbol.into(),
                tick_paise: self.tick as u64,
                lot: self.lot as u64,
                lower_circuit_paise: (self.ltp * 80 / 100) as u64,
                upper_circuit_paise: (self.ltp * 120 / 100) as u64,
            },
            prose: self.prose(&w, self.risk, self.ltp),
            now: T0 + 500,
        }
    }
}

struct Case {
    ir: CalcIr,
    snapshot: Snapshot,
    instrument: Instrument,
    prose: String,
    now: u64,
}

impl Case {
    fn verify(&self) -> Result<Certificate, Vec<Diff>> {
        verify(
            &self.ir,
            &self.snapshot,
            &self.instrument,
            &self.prose,
            self.now,
            AGE,
            hash,
        )
    }
    fn node(&mut self, id: &str) -> &mut Node {
        self.ir.nodes.iter_mut().find(|n| n.id == id).unwrap()
    }
}

const CLASSES: [(&str, &[&str]); 11] = [
    ("off by 10x", &[CALC_CLAIM_MISMATCH]),
    (
        "% vs bps",
        &[
            CALC_CLAIM_MISMATCH,
            CALC_UNBACKED_NUMBER,
            CALC_DIV_ZERO,
            CALC_LITERAL_FORBIDDEN,
        ],
    ),
    ("wrong rounding", &[CALC_CLAIM_MISMATCH]),
    ("off tick", &[CALC_OFF_TICK]),
    ("off lot", &[CALC_OFF_LOT]),
    ("unit mix", &[CALC_UNIT_MISMATCH, CALC_UNBACKED_NUMBER]),
    (
        "stale or changed snapshot",
        &[
            CALC_SNAPSHOT_MISMATCH,
            snapshot::SNAPSHOT_STALE,
            snapshot::SNAPSHOT_FROM_FUTURE,
        ],
    ),
    ("unbound input", &[CALC_UNBOUND_INPUT]),
    ("prose mismatch", &[CALC_UNBACKED_NUMBER]),
    ("overflow", &[CALC_OVERFLOW]),
    (
        "swapped stop and limit",
        &[CALC_STOP_NOT_BELOW_LIMIT, CALC_CLAIM_MISMATCH],
    ),
];

/// Injects one mistake of a class. `None` when it changed no value, which is
/// judged by `Plan::work` and plain comparison, never by `verify`. The text
/// names the variant.
fn inject(class: usize, p: &Plan, r: &mut Lcg) -> Option<(Case, &'static str)> {
    let mut c = p.case();
    let w = p.work().unwrap();
    let variant = match class {
        0 => {
            let k = &mut c.ir.claims[r.below(4) as usize];
            let old = k.value;
            k.value = if r.below(2) == 0 { old * 10 } else { old / 10 };
            (k.value != old).then_some("claim")?
        }
        1 if r.below(3) == 0 => {
            // "150%" for 150 bps.
            let text = p.prose(&w, p.risk * 100, p.ltp);
            if p.style != 0 || text == c.prose {
                return None;
            }
            c.prose = text;
            "text"
        }
        1 => {
            // The params are wrong, the claims and the text are not.
            let mut q = p.clone();
            let name = if r.below(2) == 0 {
                "risk_bps"
            } else {
                "stop_bps"
            };
            let slot = c.ir.params.iter_mut().find(|x| x.name == name)?;
            slot.value = if r.below(2) == 0 {
                slot.value * 100
            } else {
                slot.value / 100
            };
            if name == "risk_bps" {
                q.risk = slot.value;
            } else {
                q.stop = slot.value;
            }
            let cited = name == "risk_bps" && matches!(p.style, 0 | 2);
            (cited || q.work() != Some(w)).then_some("param")?
        }
        2 => {
            // The claim was rounded the other way.
            let (k, v) = match r.below(3) {
                0 => {
                    let mut q = p.clone();
                    q.snap_limit = false;
                    let raw = q.work()?.limit;
                    let low = down(raw, p.tick);
                    let high = if low == raw { low } else { low + p.tick };
                    (1, if w.limit == low { high } else { low })
                }
                1 => {
                    let mut q = p.clone();
                    q.snap_qty = false;
                    let raw = q.work()?.qty;
                    let extra = i128::from(raw % p.lot != 0) * p.lot;
                    (0, down(raw, p.lot) + extra)
                }
                _ => (3, (p.cash * p.risk + 9_999) / 10_000),
            };
            let same = c.ir.claims[k].value == v;
            c.ir.claims[k].value = v;
            (!same).then_some("claim")?
        }
        3 | 4 => {
            // Consistent numbers from an author who forgot to snap.
            let mut q = p.clone();
            match (class, r.below(2)) {
                (4, _) => q.snap_qty = false,
                (_, 0) => q.snap_limit = false,
                _ => q.snap_stop = false,
            }
            let v = q.work()?;
            c = q.case();
            let off = if class == 4 {
                v.qty % p.lot != 0
            } else {
                v.limit % p.tick != 0 || v.stop % p.tick != 0
            };
            off.then_some("rounding")?
        }
        5 => match r.below(5) {
            0 => {
                c.node("size").unit = r.pick(&[Paise, Count, Lots]);
                "declared unit"
            }
            1 => {
                c.node("budget").args[1] = "ltp".into();
                "price as bps"
            }
            2 => {
                c.node("per_share").args[1] = "risk_bps".into();
                "bps as price"
            }
            3 => {
                c.ir.claims[0] = claim("qty", "budget", w.budget);
                "cash as qty"
            }
            _ => {
                let text = c
                    .prose
                    .replace(&format!("{} shares", w.qty), &format!("Rs {}", w.qty));
                if text == c.prose {
                    return None;
                }
                c.prose = text;
                "text"
            }
        },
        6 => match r.below(4) {
            0 => {
                c.now = T0 + AGE + 1 + r.below(100_000);
                "stale"
            }
            1 => {
                c.now = T0 - 1 - r.below(1_000);
                "future"
            }
            2 => {
                c.ir.snapshot[r.below(32) as usize] ^= 1 << r.below(8);
                "digest"
            }
            _ => {
                let mut q = p.clone();
                match r.below(3) {
                    0 => q.ltp += 1,
                    1 => q.cash -= 1,
                    _ => q.closes[2] += 1,
                }
                c.snapshot = q.snapshot();
                "one paisa"
            }
        },
        7 => match r.below(3) {
            0 => {
                let k = r.below(c.ir.inputs.len() as u64) as usize;
                c.ir.inputs[k].field.push('x');
                "field"
            }
            1 => {
                let k = r.below(c.ir.inputs.len() as u64) as usize;
                let gone = c.ir.inputs.remove(k).name;
                let used = c.ir.nodes.iter().any(|n| n.args.contains(&gone));
                used.then_some("input removed")?
            }
            _ => {
                let k = r.below(c.ir.nodes.len() as u64) as usize;
                c.ir.nodes[k].args[0].push('x');
                "arg"
            }
        },
        8 => {
            let (mut said, mut risk, mut ltp) = (w, p.risk, p.ltp);
            let variant = match r.below(6) {
                0 => {
                    said.qty += r.pick(&[-1, 1]);
                    "qty off by one"
                }
                1 => {
                    said.limit += r.pick(&[-p.tick, p.tick]);
                    "limit off by a tick"
                }
                2 => {
                    let mut d: Vec<char> = w.stop.to_string().chars().collect();
                    let k = r.below(d.len() as u64 - 1) as usize;
                    d.swap(k, k + 1);
                    said.stop = d.iter().collect::<String>().parse().unwrap();
                    "stop digits swapped"
                }
                3 => {
                    (said.limit, said.stop) = (w.stop, w.limit);
                    "limit and stop swapped"
                }
                4 => {
                    risk += 1;
                    "risk off by a bp"
                }
                _ => {
                    ltp += p.tick;
                    "old ltp"
                }
            };
            let text = p.prose(&said, risk, ltp);
            if text == c.prose {
                return None;
            }
            c.prose = text;
            variant
        }
        9 => {
            // Claims stay as they were; only the true product can overflow.
            let mut q = p.clone();
            q.cash = i128::MAX / r.between(1, 400);
            c.snapshot = q.snapshot();
            c.ir.snapshot = c.snapshot.digest(hash);
            (q.cash.checked_mul(p.risk).is_none()).then_some("cash")?
        }
        _ => {
            let (a, b) = (c.ir.claims[1].clone(), c.ir.claims[2].clone());
            if r.below(2) == 0 {
                c.ir.claims[1] = claim("limit", &b.node, b.value);
                c.ir.claims[2] = claim("stop", &a.node, a.value);
                "nodes"
            } else {
                c.ir.claims[1].value = b.value;
                c.ir.claims[2].value = a.value;
                "values"
            }
        }
    };
    Some((c, variant))
}

#[test]
fn injected_mistakes_and_clean_plans() {
    const PER_CLASS: usize = 200;
    const CLEAN: usize = 400;
    let mut r = Lcg(20_261_223);

    let mut blocked = 0;
    for _ in 0..CLEAN {
        let p = Plan::random(&mut r);
        let w = p.work().unwrap();
        match p.case().verify() {
            Ok(c) => assert_eq!(
                (c.qty(), c.limit_paise(), c.stop_paise()),
                (w.qty as u64, w.limit as u64, w.stop as u64)
            ),
            Err(d) => {
                blocked += 1;
                println!("false block: {:?} on {:?}", d[0], p.case().prose);
            }
        }
    }
    println!("clean plans: {blocked} of {CLEAN} falsely blocked");

    println!("class                      tried  no-op  mistakes  caught  expected code");
    let mut missed: Vec<(usize, u64, &str)> = Vec::new();
    let (mut mistakes, mut no_ops) = (0, 0);
    for (k, (name, expected)) in CLASSES.iter().enumerate() {
        let (mut real, mut caught, mut right, mut no_op) = (0, 0, 0, 0);
        // Keep drawing until the class has its share of real mistakes.
        while real < PER_CLASS {
            let p = Plan::random(&mut r);
            let Some((case, variant)) = inject(k, &p, &mut r) else {
                no_op += 1;
                continue;
            };
            real += 1;
            match case.verify() {
                Ok(_) => missed.push((k, p.style, variant)),
                Err(d) => {
                    caught += 1;
                    right += usize::from(d.iter().any(|d| expected.contains(&d.code)));
                }
            }
        }
        println!(
            "{name:<26} {:>5}  {no_op:>5}  {real:>8}  {caught:>6}  {right:>13}",
            real + no_op
        );
        assert_eq!(caught, right, "{name}: caught for the wrong reason");
        mistakes += real;
        no_ops += no_op;
    }
    println!(
        "total: {} of {mistakes} caught, {no_ops} no-ops excluded",
        mistakes - missed.len()
    );
    assert_eq!((blocked, mistakes), (0, 11 * PER_CLASS));
    // The one known gap: text that swaps two real prices without naming them
    // ("enter 42 at X and leave at Y"). Orders are not affected; they come
    // from the certificate. Every other injected mistake is caught.
    println!("missed: {} unlabelled swaps in the text", missed.len());
    assert!(missed
        .iter()
        .all(|m| *m == (8, 1, "limit and stop swapped")));
    assert_eq!(missed.len(), 16);
}
