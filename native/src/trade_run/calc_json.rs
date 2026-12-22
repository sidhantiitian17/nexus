//! Strict JSON for the agent's calculation graph, and its mistakes on the way
//! back, each with a hint on how to redo the work.

use super::pending::{undigest, unhex};
use crate::tradecore::calc::{CalcIr, Claim, Diff, Input, Node, Op, Param, Rounding, Unit};
use serde::Deserialize;
use serde_json::{json, Value};

const OPS: [Op; 16] = [
    Op::Add,
    Op::Sub,
    Op::Mul,
    Op::MulBps,
    Op::AddBps,
    Op::SubBps,
    Op::Div,
    Op::RatioBps,
    Op::Min,
    Op::Max,
    Op::Sum,
    Op::Mean,
    Op::Stddev,
    Op::Ema,
    Op::Vwap,
    Op::Round,
];
const UNITS: [Unit; 6] = [
    Unit::Paise,
    Unit::Bps,
    Unit::Shares,
    Unit::Lots,
    Unit::Secs,
    Unit::Count,
];
const ROUNDINGS: [Rounding; 6] = [
    Rounding::Floor,
    Rounding::Ceil,
    Rounding::HalfEven,
    Rounding::TickDown,
    Rounding::TickUp,
    Rounding::LotDown,
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct IrJson {
    symbol: String,
    snapshot: String,
    inputs: Vec<InputJson>,
    #[serde(default)]
    params: Vec<ParamJson>,
    nodes: Vec<NodeJson>,
    claims: Vec<ClaimJson>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InputJson {
    name: String,
    field: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ParamJson {
    name: String,
    value: i64,
    unit: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NodeJson {
    id: String,
    op: String,
    args: Vec<String>,
    unit: String,
    #[serde(default)]
    rounding: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClaimJson {
    name: String,
    node: String,
    value: i64,
}

/// Looks a word up by its stable tag. The error lists the accepted words and
/// never repeats the agent's.
fn word<T: Copy>(all: &[T], tag: fn(T) -> &'static str, s: &str) -> Result<T, String> {
    all.iter().copied().find(|t| tag(*t) == s).ok_or_else(|| {
        let names: Vec<_> = all.iter().map(|t| tag(*t)).collect();
        format!("use one of: {}", names.join(", "))
    })
}

pub fn parse(v: &Value) -> Result<CalcIr, String> {
    let ir: IrJson = serde_json::from_value(v.clone()).map_err(|e| {
        let mut why = e.to_string();
        why.truncate(why.floor_char_boundary(200));
        why
    })?;
    // Not a digest at all is the same mistake as another snapshot's digest.
    let snapshot = undigest(&ir.snapshot)
        .or_else(|| unhex(&ir.snapshot).map(|_| [0; 32]))
        .ok_or("snapshot must be the digest from trade_snapshot")?;
    let unit = |s: &str| word(&UNITS, Unit::tag, s);
    Ok(CalcIr {
        symbol: ir.symbol,
        snapshot,
        inputs: (ir.inputs.into_iter())
            .map(|i| Input {
                name: i.name,
                field: i.field,
            })
            .collect(),
        params: (ir.params.into_iter())
            .map(|p| {
                Ok(Param {
                    name: p.name,
                    value: i128::from(p.value),
                    unit: unit(&p.unit)?,
                })
            })
            .collect::<Result<_, String>>()?,
        nodes: (ir.nodes.into_iter())
            .map(|n| {
                Ok(Node {
                    id: n.id,
                    op: word(&OPS, Op::tag, &n.op)?,
                    args: n.args,
                    unit: unit(&n.unit)?,
                    rounding: (n.rounding)
                        .map(|r| word(&ROUNDINGS, Rounding::tag, &r))
                        .transpose()?,
                })
            })
            .collect::<Result<_, String>>()?,
        claims: (ir.claims.into_iter())
            .map(|c| Claim {
                name: c.name,
                node: c.node,
                value: i128::from(c.value),
            })
            .collect(),
    })
}

/// A number, or a string when JSON readers could not hold it exactly.
pub fn number(v: i128) -> Value {
    i64::try_from(v).map_or_else(|_| json!(v.to_string()), |n| json!(n))
}

fn hint(code: &str) -> &'static str {
    match code {
        "CALC_CLAIM_MISMATCH" => {
            "Work the node out again from its inputs. If the graph is right, claim the recomputed value; if not, fix the graph."
        }
        "CALC_CLAIM_MISSING" => "Add claims named qty (shares), limit (paise) and stop (paise).",
        "CALC_UNBOUND_INPUT" => "Use only field names that trade_snapshot listed.",
        "CALC_SNAPSHOT_MISMATCH" => "Copy the digest of the newest trade_snapshot and redo the numbers on it.",
        "SNAPSHOT_STALE" | "SNAPSHOT_FROM_FUTURE" => "Call trade_snapshot again and redo the numbers on it.",
        "CALC_UNIT_MISMATCH" => "Check paise, rupees, bps and shares; each node's unit must follow from its args.",
        "CALC_OFF_TICK" => "Round the price node with tick_down or tick_up.",
        "CALC_OFF_LOT" => "Round the quantity node with lot_down.",
        "CALC_QTY_NOT_POSITIVE" => "The budget does not buy one lot. Pick a cheaper stock, or no trade.",
        "CALC_STOP_NOT_BELOW_LIMIT" => "For a buy the stop must be lower than the limit.",
        "CALC_FOREIGN_PRICE" => "Start limit and stop from this symbol's own price fields.",
        "CALC_OUTSIDE_CIRCUIT" => "Keep limit and stop between the two circuit prices.",
        "CALC_UNBACKED_NUMBER" => "Every number in the text must come from a node, an input or a used param. Compute it or remove it.",
        "CALC_LITERAL_FORBIDDEN" => "Params may only be bps, secs or count. Take money and quantities from the snapshot.",
        "CALC_ROUNDING_MISSING" => "State the rounding of this node.",
        "CALC_DIV_ZERO" => "The divisor is zero in this snapshot; use another field.",
        _ => "Fix the graph as the text says and check again.",
    }
}

pub fn diffs(list: &[Diff]) -> Vec<Value> {
    let row = |d: &Diff| {
        json!({
            "code": d.code,
            "claim": d.claim,
            "node": d.node,
            "claimed": d.claimed.map(number),
            "recomputed": d.recomputed.map(number),
            "text": d.text,
            "hint": hint(d.code),
        })
    };
    list.iter().map(row).collect()
}
