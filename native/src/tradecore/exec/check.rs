//! What a leg must satisfy before it may be compiled.

use super::super::types::{Instrument, Refusal};
use super::{Leg, Trigger, MAX_LEG_ID, MAX_PRICE_PAISE, MAX_QTY};

/// Lowest and highest limit the venue would take, on the tick grid.
pub(super) fn tradable_band(ins: &Instrument) -> (u64, u64) {
    let tick = ins.tick_paise.max(1);
    if ins.upper_circuit_paise == 0 {
        return (tick, MAX_PRICE_PAISE - MAX_PRICE_PAISE % tick);
    }
    let low = ins.lower_circuit_paise.div_ceil(tick).saturating_mul(tick);
    let high = ins.upper_circuit_paise - ins.upper_circuit_paise % tick;
    (low.max(tick), high)
}

pub(super) fn check_leg(leg: &Leg) -> Result<(), Refusal> {
    let bad = |code, detail: &str| Err(Refusal::new(code, format!("leg {}: {detail}", leg.leg_id)));
    let ins = &leg.instrument;
    let price_ok = |p: u64| (1..=MAX_PRICE_PAISE).contains(&p);
    if leg.leg_id > MAX_LEG_ID {
        return bad("LEG_ID_INVALID", "at most 99999");
    }
    // This alphabet needs no JSON escaping, so the bodies cannot be broken.
    let symbol_ok = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-' || b == b'&';
    if !(1..=20).contains(&ins.symbol.len()) || !ins.symbol.bytes().all(symbol_ok) {
        return bad("LEG_SYMBOL_INVALID", "1 to 20 of A-Z 0-9 - &");
    }
    if !price_ok(ins.tick_paise) || ins.lot == 0 {
        return bad("LEG_INSTRUMENT_INVALID", "tick and lot must be positive");
    }
    let (low, high) = tradable_band(ins);
    if ins.upper_circuit_paise > MAX_PRICE_PAISE
        || low > high
        || (ins.upper_circuit_paise == 0 && ins.lower_circuit_paise != 0)
    {
        return bad("LEG_CIRCUIT_INVALID", "no price fits the circuit band");
    }
    if !(1..=MAX_QTY).contains(&leg.qty) || !leg.qty.is_multiple_of(ins.lot) {
        return bad("LEG_QTY_INVALID", "need whole lots within the limit");
    }
    if !price_ok(leg.limit_paise) || !leg.limit_paise.is_multiple_of(ins.tick_paise) {
        return bad("LEG_LIMIT_INVALID", "limit must be a multiple of the tick");
    }
    if !(low..=high).contains(&leg.limit_paise) {
        return bad("LEG_LIMIT_INVALID", "limit is outside the circuit band");
    }
    if !price_ok(leg.reference_paise) || !(1..=2_000).contains(&leg.max_distance_bps) {
        return bad(
            "LEG_REFERENCE_INVALID",
            "need a reference and 1 to 2000 bps",
        );
    }
    let gap = u128::from(leg.limit_paise.abs_diff(leg.reference_paise)) * 10_000;
    if gap > u128::from(leg.reference_paise) * u128::from(leg.max_distance_bps) {
        return bad("LEG_LIMIT_INVALID", "limit is outside the price band");
    }
    // At or below the lower circuit a stop could never trade.
    if leg.stop_paise <= ins.lower_circuit_paise
        || leg.stop_paise >= leg.limit_paise
        || leg.stop_paise >= leg.reference_paise
    {
        return bad("LEG_STOP_INVALID", "need circuit < stop < limit, reference");
    }
    if leg
        .target_paise
        .is_some_and(|t| t <= leg.limit_paise || !price_ok(t))
    {
        return bad("LEG_TARGET_INVALID", "target must be above the limit");
    }
    if let Trigger::AtOrBelow(at) | Trigger::AtOrAbove(at) = leg.trigger {
        if !price_ok(at) || at <= leg.stop_paise || leg.target_paise.is_some_and(|t| at >= t) {
            return bad("LEG_TRIGGER_INVALID", "need stop < trigger < target");
        }
    }
    if !(1..=60_000).contains(&leg.max_tick_age_ms) {
        return bad("LEG_TICK_AGE_INVALID", "need 1 to 60000 ms");
    }
    Ok(())
}
