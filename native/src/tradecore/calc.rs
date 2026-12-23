//! Recomputes an agent's trading numbers exactly.
//!
//! The agent hands in a typed graph (`CalcIr`) instead of an answer. `verify`
//! evaluates it again from the frozen `Snapshot` and returns either a
//! `Certificate` or every mistake it can tell apart, worded so that the agent
//! can redo the work. Orders are built only from a certificate's recomputed
//! values, never from what the agent claimed.
//!
//! What a certificate does not say: that the trade is a good idea. Literals
//! can scale a price (bps), so a silly but well-formed plan still verifies.

#[cfg(test)]
mod corpus;
mod prose;
pub mod snapshot;
#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use super::types::{Canon, Digest, HashFn, Instrument};
pub use snapshot::{Snapshot, Unit};

pub const CALC_UNBOUND_INPUT: &str = "CALC_UNBOUND_INPUT";
pub const CALC_SNAPSHOT_MISMATCH: &str = "CALC_SNAPSHOT_MISMATCH";
pub const CALC_SYMBOL_MISMATCH: &str = "CALC_SYMBOL_MISMATCH";
pub const CALC_UNIT_MISMATCH: &str = "CALC_UNIT_MISMATCH";
pub const CALC_CLAIM_MISMATCH: &str = "CALC_CLAIM_MISMATCH";
pub const CALC_CLAIM_MISSING: &str = "CALC_CLAIM_MISSING";
pub const CALC_OFF_TICK: &str = "CALC_OFF_TICK";
pub const CALC_OFF_LOT: &str = "CALC_OFF_LOT";
pub const CALC_QTY_NOT_POSITIVE: &str = "CALC_QTY_NOT_POSITIVE";
pub const CALC_STOP_NOT_BELOW_LIMIT: &str = "CALC_STOP_NOT_BELOW_LIMIT";
pub const CALC_FOREIGN_PRICE: &str = "CALC_FOREIGN_PRICE";
pub const CALC_OUTSIDE_CIRCUIT: &str = "CALC_OUTSIDE_CIRCUIT";
pub const CALC_UNBACKED_NUMBER: &str = "CALC_UNBACKED_NUMBER";
pub const CALC_DIV_ZERO: &str = "CALC_DIV_ZERO";
pub const CALC_OVERFLOW: &str = "CALC_OVERFLOW";
pub const CALC_GRAPH_INVALID: &str = "CALC_GRAPH_INVALID";
pub const CALC_LITERAL_FORBIDDEN: &str = "CALC_LITERAL_FORBIDDEN";
pub const CALC_ROUNDING_MISSING: &str = "CALC_ROUNDING_MISSING";
pub const CALC_BAD_INSTRUMENT: &str = "CALC_BAD_INSTRUMENT";

const MAX_NODES: usize = 256;
const MAX_LIST: usize = 64;
const MAX_PROSE_BYTES: usize = 16 * 1024;

/// Args are names of inputs, params or earlier nodes. Aggregates (`Sum`,
/// `Mean`, `Min`, `Max`, `Stddev`) take one series or any number of scalars.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Add,
    Sub,
    /// Shares*Paise -> Paise, Lots*Shares(per lot) -> Shares, Count*Count.
    Mul,
    /// x * bps / 10000
    MulBps,
    /// x * (10000 + bps) / 10000
    AddBps,
    /// x * (10000 - bps) / 10000
    SubBps,
    /// Paise/Paise -> Shares or Count, Paise/Count or Paise/Shares -> Paise,
    /// Shares/Shares -> Lots or Count, Count/Count -> Count.
    Div,
    /// a * 10000 / b for two values of one unit, so a percentage can be cited.
    RatioBps,
    Min,
    Max,
    Sum,
    Mean,
    /// Population standard deviation, rounded once from the exact root.
    Stddev,
    /// (series, alpha bps). Starts at the first value; every step is kept to
    /// a millionth of a unit (half-even), then rounded as the node declares.
    Ema,
    /// (prices, volumes): sum(p*v) / sum(v).
    Vwap,
    /// Rounds one value, for example a price onto the tick.
    Round,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rounding {
    /// Toward minus infinity.
    Floor,
    /// Toward plus infinity.
    Ceil,
    HalfEven,
    /// To the instrument's tick; Paise only.
    TickDown,
    TickUp,
    /// To the instrument's lot; Shares only.
    LotDown,
}

/// `name` in the graph stands for `field` in the snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    pub name: String,
    pub field: String,
}

/// The only place a literal may appear, and only as Bps, Secs or Count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub value: i128,
    pub unit: Unit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub id: String,
    pub op: Op,
    pub args: Vec<String>,
    pub unit: Unit,
    pub rounding: Option<Rounding>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub name: String,
    pub node: String,
    pub value: i128,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalcIr {
    pub symbol: String,
    pub snapshot: Digest,
    pub inputs: Vec<Input>,
    pub params: Vec<Param>,
    pub nodes: Vec<Node>,
    pub claims: Vec<Claim>,
}

/// One mistake, for the agent to fix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diff {
    pub code: &'static str,
    pub claim: Option<String>,
    pub node: Option<String>,
    pub claimed: Option<i128>,
    pub recomputed: Option<i128>,
    pub text: String,
}

/// Proof that these values were recomputed. Only `verify` can make one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Certificate {
    symbol: String,
    qty: u64,
    limit_paise: u64,
    stop_paise: u64,
    claims: Vec<(String, i128, Unit)>,
    snapshot: Digest,
    snapshot_taken_at_ms: u64,
    digest: Digest,
}

impl Certificate {
    pub fn symbol(&self) -> &str {
        &self.symbol
    }
    pub fn qty(&self) -> u64 {
        self.qty
    }
    pub fn limit_paise(&self) -> u64 {
        self.limit_paise
    }
    pub fn stop_paise(&self) -> u64 {
        self.stop_paise
    }
    /// Every claim with its recomputed value, in the order it was claimed.
    pub fn claims(&self) -> &[(String, i128, Unit)] {
        &self.claims
    }
    pub fn snapshot_digest(&self) -> &Digest {
        &self.snapshot
    }
    /// Lets the executor check the age of the prices again before it acts.
    pub fn snapshot_taken_at_ms(&self) -> u64 {
        self.snapshot_taken_at_ms
    }
    pub fn digest(&self) -> &Digest {
        &self.digest
    }
}

impl Op {
    /// Stable name used inside digests; never rename one.
    pub fn tag(self) -> &'static str {
        match self {
            Op::Add => "add",
            Op::Sub => "sub",
            Op::Mul => "mul",
            Op::MulBps => "mul_bps",
            Op::AddBps => "add_bps",
            Op::SubBps => "sub_bps",
            Op::Div => "div",
            Op::RatioBps => "ratio_bps",
            Op::Min => "min",
            Op::Max => "max",
            Op::Sum => "sum",
            Op::Mean => "mean",
            Op::Stddev => "stddev",
            Op::Ema => "ema",
            Op::Vwap => "vwap",
            Op::Round => "round",
        }
    }

    fn aggregates(self) -> bool {
        matches!(self, Op::Min | Op::Max | Op::Sum | Op::Mean | Op::Stddev)
    }

    /// Exact ops need no rounding; every other op must state one, even when
    /// today's numbers happen to divide evenly.
    fn exact(self) -> bool {
        matches!(
            self,
            Op::Add | Op::Sub | Op::Mul | Op::Min | Op::Max | Op::Sum
        )
    }
}

impl Rounding {
    /// Stable name used inside digests; never rename one.
    pub fn tag(self) -> &'static str {
        match self {
            Rounding::Floor => "floor",
            Rounding::Ceil => "ceil",
            Rounding::HalfEven => "half_even",
            Rounding::TickDown => "tick_down",
            Rounding::TickUp => "tick_up",
            Rounding::LotDown => "lot_down",
        }
    }
}

impl CalcIr {
    /// Lists carry their length and nodes keep their order, so two different
    /// graphs never share an encoding.
    pub fn canonical(&self) -> Canon {
        let mut c = Canon::new("nexus.calc.ir.v1");
        c.str(&self.symbol).bytes(&self.snapshot);
        c.u64(self.inputs.len() as u64);
        for i in &self.inputs {
            c.str(&i.name).str(&i.field);
        }
        c.u64(self.params.len() as u64);
        for p in &self.params {
            c.str(&p.name).i128(p.value).str(p.unit.tag());
        }
        c.u64(self.nodes.len() as u64);
        for n in &self.nodes {
            c.str(&n.id).str(n.op.tag()).u64(n.args.len() as u64);
            for a in &n.args {
                c.str(a);
            }
            c.str(n.unit.tag());
            c.str(n.rounding.map_or("exact", Rounding::tag));
        }
        c.u64(self.claims.len() as u64);
        for k in &self.claims {
            c.str(&k.name).str(&k.node).i128(k.value);
        }
        c
    }
}

/// A named value during evaluation. `val` is `None` once something it depends
/// on is wrong, so that one mistake is not reported again downstream.
struct Slot<'a> {
    unit: Option<Unit>,
    series: bool,
    val: Option<Cow<'a, [i128]>>,
    /// Depends on a price field of the traded symbol itself.
    own_price: bool,
}

impl Slot<'_> {
    fn scalar(&self) -> Option<i128> {
        match (self.series, self.val.as_deref()) {
            (false, Some([v])) => Some(*v),
            _ => None,
        }
    }
}

fn diff(code: &'static str, node: Option<&str>, text: String) -> Diff {
    Diff {
        code,
        claim: None,
        node: node.map(str::to_string),
        claimed: None,
        recomputed: None,
        text,
    }
}

/// How a value is written back to the agent.
fn show(v: i128, unit: Unit) -> String {
    match unit {
        Unit::Paise => {
            let sign = if v < 0 { "-" } else { "" };
            let a = v.unsigned_abs();
            format!("{v} paise (Rs {sign}{}.{:02})", a / 100, a % 100)
        }
        _ => format!("{v} {}", unit.tag()),
    }
}

fn name_ok(s: &str) -> bool {
    s.len() <= 64
        && s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Size limits and names. These come first because the rest of the work, and
/// the text echoed back, are only bounded once they hold.
fn shape_error(ir: &CalcIr, prose: &str) -> Option<String> {
    if ir.nodes.len() > MAX_NODES
        || ir.inputs.len().max(ir.params.len()).max(ir.claims.len()) > MAX_LIST
        || ir.nodes.iter().any(|n| n.args.len() > MAX_LIST)
        || prose.len() > MAX_PROSE_BYTES
        || ir.symbol.len() > 64
    {
        return Some(format!(
            "too large: at most {MAX_NODES} nodes, {MAX_LIST} inputs, params, claims or args, \
             and {MAX_PROSE_BYTES} bytes of text"
        ));
    }
    let names = (ir.inputs.iter().map(|i| &i.name))
        .chain(ir.params.iter().map(|p| &p.name))
        .chain(ir.nodes.iter().map(|n| &n.id));
    let mut seen = BTreeSet::new();
    for n in names {
        if !name_ok(n) {
            return Some(
                "names are 1-64 ASCII letters, digits or _, starting with a letter".into(),
            );
        }
        if !seen.insert(n) {
            return Some(format!("the name {n} is defined twice"));
        }
    }
    let mut seen = BTreeSet::new();
    for c in &ir.claims {
        if !name_ok(&c.name) || !seen.insert(&c.name) {
            return Some("claim names must be valid and used once".into());
        }
    }
    let refs = (ir.nodes.iter().flat_map(|n| &n.args)).chain(ir.claims.iter().map(|c| &c.node));
    if refs.into_iter().any(|r| !name_ok(r)) || ir.inputs.iter().any(|i| i.field.len() > 64) {
        return Some("a reference is not a valid name".into());
    }
    None
}

/// Literals are caps, windows and percentages only. The ceilings stop a
/// price from being smuggled in as a huge count or multiplier.
fn literal_error(p: &Param) -> Option<String> {
    let max = match p.unit {
        Unit::Bps => 100_000,
        Unit::Secs => 86_400,
        Unit::Count => 1_000,
        Unit::Paise | Unit::Shares | Unit::Lots => {
            return Some(format!(
                "param {} is a literal in {}; prices, cash and quantities must come from the \
                 snapshot or a node",
                p.name,
                p.unit.tag()
            ))
        }
    };
    (!(0..=max).contains(&p.value)).then(|| {
        format!(
            "param {} must be 0 to {max} {}, not {}",
            p.name,
            p.unit.tag(),
            p.value
        )
    })
}

type Fault = (&'static str, String);

/// Checks arity, shape and units without looking at any value.
fn type_error(n: &Node, args: &[(Unit, bool)]) -> Option<Fault> {
    use Unit::*;
    let (op, out) = (n.op, n.unit);
    let arity = match op {
        Op::Round => args.len() == 1,
        _ if op.aggregates() => !args.is_empty(),
        _ => args.len() == 2,
    };
    if !arity {
        return Some((
            CALC_GRAPH_INVALID,
            format!("{} got {} args", op.tag(), args.len()),
        ));
    }
    let shape = match op {
        Op::Ema => args[0].1 && !args[1].1,
        Op::Vwap => args[0].1 && args[1].1,
        _ if op.aggregates() && args.len() == 1 => true,
        _ => args.iter().all(|a| !a.1),
    };
    if !shape {
        return Some((
            CALC_GRAPH_INVALID,
            format!(
                "{} got a series where a single value belongs, or the reverse",
                op.tag()
            ),
        ));
    }
    let a = args[0].0;
    let b = args.get(1).map_or(a, |x| x.0);
    let units = match op {
        Op::Mul => matches!(
            (a, b, out),
            (Shares, Paise, Paise)
                | (Paise, Shares, Paise)
                | (Lots, Shares, Shares)
                | (Shares, Lots, Shares)
                | (Count, Count, Count)
        ),
        Op::Div => matches!(
            (a, b, out),
            (Paise, Paise, Shares | Count)
                | (Paise, Count | Shares, Paise)
                | (Shares, Shares, Lots | Count)
                | (Count, Count, Count)
        ),
        Op::MulBps | Op::AddBps | Op::SubBps | Op::Ema => b == Bps && a == out,
        Op::RatioBps => a == b && out == Bps,
        Op::Vwap => (a, b, out) == (Paise, Shares, Paise),
        _ => args.iter().all(|x| x.0 == out),
    };
    if !units {
        let got: Vec<_> = args.iter().map(|x| x.0.tag()).collect();
        return Some((
            CALC_UNIT_MISMATCH,
            format!("{}({}) cannot give {}", op.tag(), got.join(", "), out.tag()),
        ));
    }
    match n.rounding {
        None if !op.exact() => Some((
            CALC_ROUNDING_MISSING,
            format!("{} must state a rounding", op.tag()),
        )),
        Some(Rounding::TickDown | Rounding::TickUp) if out != Paise => {
            Some((CALC_UNIT_MISMATCH, "only a paise value has a tick".into()))
        }
        Some(Rounding::LotDown) if out != Shares => {
            Some((CALC_UNIT_MISMATCH, "only shares have a lot".into()))
        }
        _ => None,
    }
}

/// The exact result of an op before its one declared rounding.
enum Exact {
    /// num / den
    Ratio(i128, i128),
    /// sqrt(square) / den
    Root(i128, i128),
}

/// Rounds to a multiple of `step`. `None` is overflow.
fn round(x: Exact, r: Rounding, step: i128) -> Option<i128> {
    let (q, exact, half) = match x {
        Exact::Ratio(num, den) => {
            let (num, den) = if den < 0 {
                (num.checked_neg()?, den.checked_neg()?)
            } else {
                (num, den)
            };
            let den = den.checked_mul(step)?;
            let (q, rem) = (num.checked_div_euclid(den)?, num.checked_rem_euclid(den)?);
            (q, rem == 0, rem.cmp(&(den - rem)))
        }
        Exact::Root(square, den) => {
            let den = den.checked_mul(step)?;
            let q = square.checked_isqrt()?.checked_div(den)?;
            let low = q.checked_mul(den)?;
            // Is the root above q + 1/2? Compare 4*square with ((2q+1)*den)^2.
            let mid = q.checked_mul(2)?.checked_add(1)?.checked_mul(den)?;
            let half = square.checked_mul(4)?.cmp(&mid.checked_mul(mid)?);
            (q, low.checked_mul(low)? == square, half)
        }
    };
    let up = match r {
        Rounding::Floor | Rounding::TickDown | Rounding::LotDown => false,
        Rounding::Ceil | Rounding::TickUp => !exact,
        Rounding::HalfEven => match half {
            Ordering::Less => false,
            Ordering::Equal => q % 2 != 0,
            Ordering::Greater => true,
        },
    };
    q.checked_add(up as i128)?.checked_mul(step)
}

const TEN_K: i128 = 10_000;
const EMA_SCALE: i128 = 1_000_000;

/// Checked sum; `None` is overflow, here or in an item.
fn total(mut items: impl Iterator<Item = Option<i128>>) -> Option<i128> {
    items.try_fold(0i128, |acc, v| acc.checked_add(v?))
}

/// Runs one op on values whose arity, shape and units are already checked.
fn exact(op: Op, args: &[&[i128]]) -> Result<Exact, Fault> {
    let flat = || args.iter().flat_map(|a| a.iter().copied());
    let a = args[0][0];
    let b = args.get(1).map_or(0, |x| x[0]);
    let whole = |v: Option<i128>| v.map(|v| Exact::Ratio(v, 1));
    let bps = |f: Option<i128>| Some(Exact::Ratio(a.checked_mul(f?)?, TEN_K));
    let ratio = |num: Option<i128>, den: i128| match (den, num) {
        (0, _) => Err((CALC_DIV_ZERO, format!("{} divides by zero", op.tag()))),
        (_, num) => Ok(num.map(|n| Exact::Ratio(n, den))),
    };
    let out = match op {
        Op::Round => whole(Some(a)),
        Op::Add => whole(a.checked_add(b)),
        Op::Sub => whole(a.checked_sub(b)),
        Op::Mul => whole(a.checked_mul(b)),
        Op::MulBps => bps(Some(b)),
        Op::AddBps => bps(TEN_K.checked_add(b)),
        Op::SubBps => bps(TEN_K.checked_sub(b)),
        Op::Div => ratio(Some(a), b)?,
        Op::RatioBps => ratio(a.checked_mul(TEN_K), b)?,
        Op::Min => whole(flat().min()),
        Op::Max => whole(flat().max()),
        Op::Sum => whole(total(flat().map(Some))),
        Op::Mean => ratio(total(flat().map(Some)), flat().count() as i128)?,
        Op::Stddev => stddev(args),
        Op::Ema => {
            if !(1..=TEN_K).contains(&b) {
                return Err((
                    CALC_GRAPH_INVALID,
                    format!("ema alpha must be 1 to 10000 bps, not {b}"),
                ));
            }
            ema(args[0], b)
        }
        Op::Vwap => {
            let (p, v) = (args[0], args[1]);
            if p.len() != v.len() {
                return Err((
                    CALC_GRAPH_INVALID,
                    format!("vwap got {} prices and {} volumes", p.len(), v.len()),
                ));
            }
            match total(v.iter().map(|x| Some(*x))) {
                Some(vol) => ratio(total(p.iter().zip(v).map(|(p, v)| p.checked_mul(*v))), vol)?,
                None => None,
            }
        }
    };
    out.ok_or_else(|| (CALC_OVERFLOW, format!("{} overflows", op.tag())))
}

/// sqrt(n * sum(x^2) - sum(x)^2) / n
fn stddev(args: &[&[i128]]) -> Option<Exact> {
    let (mut n, mut sum, mut squares) = (0i128, 0i128, 0i128);
    for x in args.iter().flat_map(|a| a.iter()) {
        n += 1;
        sum = sum.checked_add(*x)?;
        squares = squares.checked_add(x.checked_mul(*x)?)?;
    }
    let square = n.checked_mul(squares)?.checked_sub(sum.checked_mul(sum)?)?;
    Some(Exact::Root(square, n))
}

fn ema(series: &[i128], alpha: i128) -> Option<Exact> {
    let mut state = series[0].checked_mul(EMA_SCALE)?;
    for x in &series[1..] {
        let new = x.checked_mul(EMA_SCALE)?.checked_mul(alpha)?;
        let old = state.checked_mul(TEN_K - alpha)?;
        state = round(
            Exact::Ratio(new.checked_add(old)?, TEN_K),
            Rounding::HalfEven,
            1,
        )?;
    }
    Some(Exact::Ratio(state, EMA_SCALE))
}

fn eval(n: &Node, args: &[&[i128]], inst: &Instrument) -> Result<i128, Fault> {
    let step = match n.rounding {
        Some(Rounding::TickDown | Rounding::TickUp) => inst.tick_paise,
        Some(Rounding::LotDown) => inst.lot,
        _ => 1,
    };
    // Exact ops give a whole number, for which Floor changes nothing.
    let r = n.rounding.unwrap_or(Rounding::Floor);
    round(exact(n.op, args)?, r, i128::from(step))
        .ok_or_else(|| (CALC_OVERFLOW, format!("{} overflows", n.op.tag())))
}

/// Evaluates every node in order. `facts` gets mistakes that depend on the
/// snapshot's values, `d` those that hold whatever the values are.
fn evaluate<'a>(
    ir: &'a CalcIr,
    snap: &'a Snapshot,
    inst: &Instrument,
    d: &mut Vec<Diff>,
    facts: &mut Vec<Diff>,
) -> BTreeMap<&'a str, Slot<'a>> {
    let mut slots: BTreeMap<&str, Slot> = BTreeMap::new();
    for i in &ir.inputs {
        let found = snap.get(&i.field);
        if found.is_none() {
            let text = format!("input {} names {}, not in the snapshot", i.name, i.field);
            d.push(diff(CALC_UNBOUND_INPUT, Some(&i.name), text));
        }
        let own = (i.field.strip_prefix(ir.symbol.as_str())).is_some_and(|f| f.starts_with('.'));
        slots.insert(
            &i.name,
            Slot {
                unit: found.map(|f| f.0),
                series: found.is_some_and(|f| f.1),
                val: found.map(|f| Cow::Borrowed(f.2)),
                // An unknown field gets the benefit of the doubt: it is already
                // reported, and the graph cannot pass with it.
                own_price: found.is_none_or(|f| own && f.0 == Unit::Paise),
            },
        );
    }
    for p in &ir.params {
        let error = literal_error(p);
        slots.insert(
            &p.name,
            Slot {
                unit: Some(p.unit),
                series: false,
                val: error.is_none().then(|| Cow::Owned(vec![p.value])),
                own_price: false,
            },
        );
        if let Some(text) = error {
            d.push(diff(CALC_LITERAL_FORBIDDEN, Some(&p.name), text));
        }
    }
    let ids: BTreeSet<&str> = ir.nodes.iter().map(|n| n.id.as_str()).collect();
    for n in &ir.nodes {
        let mut args = Vec::with_capacity(n.args.len());
        for a in &n.args {
            match slots.get(a.as_str()) {
                Some(s) => args.push(s),
                None if ids.contains(a.as_str()) => d.push(diff(
                    CALC_GRAPH_INVALID,
                    Some(&n.id),
                    format!("node {} uses {a} before it is computed", n.id),
                )),
                None => d.push(diff(
                    CALC_UNBOUND_INPUT,
                    Some(&n.id),
                    format!("node {} uses {a}, which nothing defines", n.id),
                )),
            }
        }
        let own_price = args.len() < n.args.len() || args.iter().any(|s| s.own_price);
        let mut val = None;
        if args.len() == n.args.len() {
            let typed: Option<Vec<_>> = args.iter().map(|s| Some((s.unit?, s.series))).collect();
            let fault = typed.as_ref().and_then(|t| type_error(n, t));
            let values: Option<Vec<_>> = args.iter().map(|s| s.val.as_deref()).collect();
            if let Some((code, text)) = fault {
                d.push(diff(code, Some(&n.id), format!("node {}: {text}", n.id)));
            } else if let Some(values) = values {
                match eval(n, &values, inst) {
                    Ok(v) => val = Some(Cow::Owned(vec![v])),
                    Err((code, text)) => {
                        facts.push(diff(code, Some(&n.id), format!("node {}: {text}", n.id)))
                    }
                }
            }
        }
        slots.insert(
            &n.id,
            Slot {
                unit: Some(n.unit),
                series: false,
                val,
                own_price,
            },
        );
    }
    slots
}

/// Recomputed qty, limit and stop as far as they are known, checked against
/// the exchange facts.
fn check_order(
    ir: &CalcIr,
    slots: &BTreeMap<&str, Slot>,
    inst: &Instrument,
    d: &mut Vec<Diff>,
    facts: &mut Vec<Diff>,
) -> [Option<u64>; 3] {
    let mut found = [None; 3];
    let wanted = [
        ("qty", Unit::Shares),
        ("limit", Unit::Paise),
        ("stop", Unit::Paise),
    ];
    for (k, (name, unit)) in wanted.into_iter().enumerate() {
        let Some(c) = ir.claims.iter().find(|c| c.name == name) else {
            let text = format!("a buy needs a claim named {name} in {}", unit.tag());
            d.push(diff(CALC_CLAIM_MISSING, None, text));
            continue;
        };
        // An unknown node was already reported with the claim itself.
        let Some(slot) = slots.get(c.node.as_str()) else {
            continue;
        };
        let say = |list: &mut Vec<Diff>, code, text| {
            let mut x = diff(code, Some(&c.node), text);
            x.claim = Some(name.to_string());
            x.recomputed = slot.scalar();
            list.push(x);
        };
        if slot.unit != Some(unit) {
            let text = format!("claim {name} must come from a node in {}", unit.tag());
            say(d, CALC_UNIT_MISMATCH, text);
            continue;
        }
        if unit == Unit::Paise && !slot.own_price {
            let text = format!("{name} must be derived from a price of {}", ir.symbol);
            say(facts, CALC_FOREIGN_PRICE, text);
        }
        let Some(v) = slot.scalar() else { continue };
        let (tick, lot) = (i128::from(inst.tick_paise), i128::from(inst.lot));
        let band = i128::from(inst.lower_circuit_paise)..=i128::from(inst.upper_circuit_paise);
        if unit == Unit::Shares {
            if v <= 0 {
                let text = format!("qty comes out as {v}; there is nothing to buy");
                say(facts, CALC_QTY_NOT_POSITIVE, text);
            } else if v % lot != 0 {
                let text = format!("qty {v} is not a multiple of the lot {lot}; use lot_down");
                say(facts, CALC_OFF_LOT, text);
            }
        } else {
            if v % tick != 0 {
                let text = format!(
                    "{name} {} is off the {tick} paise tick; use tick_down or tick_up",
                    show(v, unit)
                );
                say(facts, CALC_OFF_TICK, text);
            }
            if !band.contains(&v) {
                let text = format!(
                    "{name} {} is outside the circuit band {} to {} paise",
                    show(v, unit),
                    band.start(),
                    band.end()
                );
                say(facts, CALC_OUTSIDE_CIRCUIT, text);
            }
        }
        found[k] = u64::try_from(v).ok();
        if v > 0 && found[k].is_none() {
            say(
                facts,
                CALC_OVERFLOW,
                format!("{name} does not fit an order"),
            );
        }
    }
    if let [_, Some(limit), Some(stop)] = found {
        if stop >= limit {
            let mut x = diff(
                CALC_STOP_NOT_BELOW_LIMIT,
                None,
                format!("stop {stop} paise must be below limit {limit} paise for a buy"),
            );
            x.claim = Some("stop".into());
            facts.push(x);
        }
    }
    found
}

/// Recomputes `ir` against `snapshot` and audits the agent's text.
///
/// All mistakes that can be told apart are returned together. A node that
/// depends on a broken one stays silent, and nothing is said about values
/// when the graph was written for another snapshot or symbol.
#[allow(clippy::too_many_arguments)]
pub fn verify(
    ir: &CalcIr,
    snapshot: &Snapshot,
    instrument: &Instrument,
    prose: &str,
    now_ms: u64,
    max_age_ms: u64,
    hash: HashFn,
) -> Result<Certificate, Vec<Diff>> {
    if let Some(text) = shape_error(ir, prose) {
        return Err(vec![diff(CALC_GRAPH_INVALID, None, text)]);
    }
    if instrument.tick_paise == 0
        || instrument.lot == 0
        || instrument.lower_circuit_paise == 0
        || instrument.lower_circuit_paise > instrument.upper_circuit_paise
    {
        let text = "tick, lot or circuit band of the instrument is unusable".into();
        return Err(vec![diff(CALC_BAD_INSTRUMENT, None, text)]);
    }
    let mut d = Vec::new();
    let mut facts = Vec::new();
    if let Err(r) = snapshot.staleness(now_ms, max_age_ms) {
        d.push(diff(r.code, None, r.detail));
    }
    let snapshot_digest = snapshot.digest(hash);
    let mut comparable = true;
    if ir.snapshot != snapshot_digest {
        comparable = false;
        let text = "the graph was written for another snapshot; redo it on this one".into();
        d.push(diff(CALC_SNAPSHOT_MISMATCH, None, text));
    }
    if ir.symbol != instrument.symbol {
        comparable = false;
        let text = format!("graph is for {}, not {}", ir.symbol, instrument.symbol);
        d.push(diff(CALC_SYMBOL_MISMATCH, None, text));
    }

    let slots = evaluate(ir, snapshot, instrument, &mut d, &mut facts);
    let node_ids: BTreeSet<&str> = ir.nodes.iter().map(|n| n.id.as_str()).collect();
    let mut claims = Vec::new();
    for c in &ir.claims {
        let node = ir.nodes.iter().find(|n| n.id == c.node);
        let (Some(node), Some(slot)) = (node, slots.get(c.node.as_str())) else {
            let mut x = diff(
                CALC_GRAPH_INVALID,
                Some(&c.node),
                format!("claim {} points at {}, which is not a node", c.name, c.node),
            );
            x.claim = Some(c.name.clone());
            d.push(x);
            continue;
        };
        let Some(v) = slot.scalar() else { continue };
        if v != c.value {
            facts.push(Diff {
                code: CALC_CLAIM_MISMATCH,
                claim: Some(c.name.clone()),
                node: Some(c.node.clone()),
                claimed: Some(c.value),
                recomputed: Some(v),
                text: format!(
                    "claim {} says {}, but node {} ({}) gives {}",
                    c.name,
                    show(c.value, node.unit),
                    node.id,
                    node.op.tag(),
                    show(v, node.unit)
                ),
            });
        }
        claims.push((c.name.clone(), v, node.unit));
    }
    let order = check_order(ir, &slots, instrument, &mut d, &mut facts);

    // What the text may cite. A param counts only if some node uses it, so a
    // number cannot be made respectable by declaring it and leaving it idle.
    // Series elements do not count: thousands of prices would back anything.
    let mut backed: Vec<(Unit, i128)> = Vec::new();
    for (name, slot) in &slots {
        let used = ir.nodes.iter().any(|n| n.args.iter().any(|a| a == name));
        let is_param = ir.params.iter().any(|p| p.name == *name);
        if let (Some(u), Some(v)) = (slot.unit, slot.scalar()) {
            if used || !is_param {
                backed.push((u, v));
            }
        }
    }
    // If a node could not be computed, its claim is unproven, not contradicted.
    for c in &ir.claims {
        if let Some(Slot {
            unit: Some(u),
            val: None,
            ..
        }) = slots.get(c.node.as_str())
        {
            if node_ids.contains(c.node.as_str()) {
                backed.push((*u, c.value));
            }
        }
    }
    for text in prose::audit(prose, &ir.symbol, &backed, &claims) {
        facts.push(diff(CALC_UNBACKED_NUMBER, None, text));
    }

    if comparable {
        d.append(&mut facts);
    }
    let (true, [Some(qty), Some(limit_paise), Some(stop_paise)]) = (d.is_empty(), order) else {
        if d.is_empty() {
            // Unreachable by design; refuse rather than certify if it is not.
            let text = "qty, limit and stop could not be computed".into();
            d.push(diff(CALC_GRAPH_INVALID, None, text));
        }
        return Err(d);
    };
    let mut c = Canon::new("nexus.calc.certificate.v1");
    c.bytes(&snapshot_digest).bytes(ir.canonical().as_bytes());
    c.u64(ir.nodes.len() as u64);
    for n in &ir.nodes {
        // Every node has a value once there are no mistakes.
        c.i128(slots.get(n.id.as_str()).and_then(Slot::scalar).unwrap_or(0));
    }
    Ok(Certificate {
        symbol: ir.symbol.clone(),
        qty,
        limit_paise,
        stop_paise,
        claims,
        snapshot: snapshot_digest,
        snapshot_taken_at_ms: snapshot.taken_at_ms(),
        digest: hash(c.as_bytes()),
    })
}
