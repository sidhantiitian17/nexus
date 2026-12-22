//! Turns the verified candidates of many analysts into one plan.
//! No model and no debate: the same inputs, in any order, give the same bytes.
//!
//! When analysts disagree on a symbol:
//! 1. one veto drops the symbol;
//! 2. the candidate with the smallest verified quantity is used as a whole,
//!    because its certificate covers its own limit and stop and no mixture;
//! 3. the lowest confidence and the lowest expected move of the group apply;
//! 4. a different sector for the same symbol drops it, since one is wrong.
//!
//! A malformed candidate is dropped alone and has no vote.

use super::types::{Canon, Digest, HashFn, Instrument, Refusal};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

const BPS: u128 = 10_000;
pub const MAX_CANDIDATES: usize = 10_000;
/// Bounds that keep every product below far inside `u128`.
const MAX_UNIT: u64 = 1_000_000_000_000;
const MAX_DEPLOYABLE: u64 = 1_000_000_000_000_000;

/// One analyst's buy idea, already checked. `verified_qty` is what the
/// certificate covers: a maximum, never raised here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub symbol: String,
    pub verified_qty: u64,
    pub limit_paise: u64,
    pub stop_paise: u64,
    pub target_paise: Option<u64>,
    pub confidence_bps: u64,
    pub sector: String,
    pub certificate: Digest,
    pub reference_price_paise: u64,
    pub analyst_id: String,
    pub expected_move_bps: u64,
}

/// All `_bps` caps are shares of `deployable_paise`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AllocPolicy {
    pub deployable_paise: u64,
    pub per_symbol_cap_bps: u64,
    pub per_sector_cap_bps: u64,
    pub risk_per_trade_bps: u64,
    pub total_risk_bps: u64,
    pub max_positions: usize,
    pub min_confidence_bps: u64,
    /// 15000 means the expected gain must be 1.5 times the round-trip cost.
    pub min_reward_to_cost_bps: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Veto {
    pub symbol: String,
    pub analyst_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dropped {
    pub symbol: String,
    /// Empty when no analyst was involved.
    pub analyst_id: String,
    pub reason: Refusal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leg {
    pub symbol: String,
    pub qty: u64,
    pub limit_paise: u64,
    pub stop_paise: u64,
    pub target_paise: Option<u64>,
    pub reference_price_paise: u64,
    pub sector: String,
    pub confidence_bps: u64,
    pub expected_move_bps: u64,
    pub money_paise: u64,
    pub round_trip_cost_paise: u64,
    /// Loss if the stop fills at its price, costs included. A gap can lose more.
    pub worst_loss_at_stop_paise: u64,
    /// The certificate that covers this leg.
    pub certificate: Digest,
    /// Every analyst who backed the symbol, with their certificate.
    pub backers: BTreeSet<(String, Digest)>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    pub money_paise: u64,
    pub round_trip_cost_paise: u64,
    pub worst_loss_at_stop_paise: u64,
}

/// Legs are in order of rank, best first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllocPlan {
    pub policy: AllocPolicy,
    pub legs: Vec<Leg>,
    pub dropped: Vec<Dropped>,
    pub totals: Totals,
}

/// A full answer, not a failure: today nothing is worth buying.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoTrade {
    pub policy: AllocPolicy,
    pub reasons: Vec<Refusal>,
    pub dropped: Vec<Dropped>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Allocation {
    Plan(AllocPlan),
    NoTrade(NoTrade),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Priced {
    pub instrument: Instrument,
    pub price_paise: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Affordable {
    pub symbol: String,
    pub price_paise: u64,
    pub lot: u64,
    /// Whole lots that the deployable cash could buy, before costs.
    pub max_qty: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Universe {
    pub kept: Vec<Affordable>,
    pub dropped: Vec<Dropped>,
}

impl Universe {
    /// `NOTHING_AFFORDABLE` is a normal answer that leads to a no-trade day.
    pub fn status(&self) -> &'static str {
        if self.kept.is_empty() {
            "NOTHING_AFFORDABLE"
        } else {
            "OK"
        }
    }
}

fn dropped(symbol: &str, analyst_id: &str, code: &'static str, detail: &str) -> Dropped {
    Dropped {
        symbol: symbol.to_string(),
        analyst_id: analyst_id.to_string(),
        reason: Refusal::new(code, detail),
    }
}

fn sort_dropped(list: &mut [Dropped]) {
    list.sort_by(|a, b| {
        let key = |d: &Dropped| (d.symbol.clone(), d.analyst_id.clone(), d.reason.code);
        key(a)
            .cmp(&key(b))
            .then_with(|| a.reason.detail.cmp(&b.reason.detail))
    });
}

/// Keeps the instruments of which one whole lot fits in the deployable cash.
pub fn filter_universe(items: &[Priced], deployable_paise: u64) -> Universe {
    let mut count: BTreeMap<&str, usize> = BTreeMap::new();
    for i in items {
        *count.entry(&i.instrument.symbol).or_default() += 1;
    }
    let mut kept = Vec::new();
    let mut out = Vec::new();
    for Priced {
        instrument: inst,
        price_paise: price,
    } in items
    {
        let lot_cost = u128::from(*price) * u128::from(inst.lot);
        let why = if count.get(inst.symbol.as_str()) != Some(&1) {
            Some(("DUPLICATE_SYMBOL", "listed more than once"))
        } else if *price == 0 || inst.lot == 0 {
            Some(("BAD_INSTRUMENT", "price or lot is zero"))
        } else if *price <= inst.lower_circuit_paise || *price >= inst.upper_circuit_paise {
            Some(("CIRCUIT_LOCKED", "at or outside a circuit limit"))
        } else if lot_cost > u128::from(deployable_paise) {
            Some((
                "UNAFFORDABLE",
                "one lot costs more than the deployable cash",
            ))
        } else {
            None
        };
        match why {
            Some((code, detail)) => out.push(dropped(&inst.symbol, "", code, detail)),
            None => kept.push(Affordable {
                symbol: inst.symbol.clone(),
                price_paise: *price,
                lot: inst.lot,
                max_qty: deployable_paise / price / inst.lot * inst.lot,
            }),
        }
    }
    kept.sort_by(|a, b| a.symbol.cmp(&b.symbol));
    sort_dropped(&mut out);
    Universe { kept, dropped: out }
}

fn check_policy(p: &AllocPolicy) -> Result<(), Refusal> {
    let shares = [
        p.per_symbol_cap_bps,
        p.per_sector_cap_bps,
        p.risk_per_trade_bps,
        p.total_risk_bps,
        p.min_confidence_bps,
    ];
    if shares.iter().any(|s| u128::from(*s) > BPS) {
        return Err(Refusal::new("POLICY", "a share is above 10000 bps"));
    }
    if u128::from(p.min_reward_to_cost_bps) < BPS {
        return Err(Refusal::new(
            "POLICY",
            "would accept trades that lose to costs",
        ));
    }
    if p.deployable_paise > MAX_DEPLOYABLE {
        return Err(Refusal::new("POLICY", "deployable cash is out of range"));
    }
    Ok(())
}

fn candidate_fault(c: &Candidate, inst: &Instrument) -> Option<&'static str> {
    let (tick, target) = (inst.tick_paise, c.target_paise.unwrap_or(0));
    if tick == 0 || inst.lot == 0 || inst.lot > MAX_UNIT {
        Some("instrument has a bad tick or lot")
    } else if c.verified_qty > MAX_UNIT || c.limit_paise > MAX_UNIT {
        Some("number out of range")
    } else if c.stop_paise >= c.limit_paise {
        Some("stop must be below the limit")
    } else if c.stop_paise <= inst.lower_circuit_paise {
        // At the lower circuit there are no buyers, so this stop cannot fill.
        Some("stop must be above the lower circuit")
    } else if c.limit_paise > inst.upper_circuit_paise {
        Some("limit is above the upper circuit")
    } else if c.target_paise.is_some() && target <= c.limit_paise {
        Some("target must be above the limit")
    } else if target > inst.upper_circuit_paise {
        Some("target is above the upper circuit")
    } else if !c.limit_paise.is_multiple_of(tick)
        || !c.stop_paise.is_multiple_of(tick)
        || target % tick != 0
    {
        Some("price is off the grid")
    } else if u128::from(c.confidence_bps) > BPS {
        Some("confidence is above 10000 bps")
    } else if c.reference_price_paise == 0 {
        Some("no reference price")
    } else if c.sector.is_empty() || c.analyst_id.is_empty() {
        Some("no sector or analyst")
    } else if c.certificate == [0; 32] {
        Some("no certificate")
    } else {
        None
    }
}

/// Smallest quantity first; the other fields only make the order total.
fn tightest_first(a: &Candidate, b: &Candidate) -> std::cmp::Ordering {
    let key = |c: &Candidate| {
        (
            (c.verified_qty, c.limit_paise, Reverse(c.stop_paise)),
            (c.target_paise, c.confidence_bps, c.expected_move_bps),
            (c.reference_price_paise, c.certificate),
        )
    };
    key(a)
        .cmp(&key(b))
        .then_with(|| a.analyst_id.cmp(&b.analyst_id))
}

struct Idea {
    base: Candidate,
    lot: u64,
    backers: BTreeSet<(String, Digest)>,
}

/// What is still free while legs are added.
struct Room {
    cash: u128,
    risk: u128,
    sectors: BTreeMap<String, u128>,
}

#[derive(Clone, Copy)]
struct Size {
    qty: u64,
    money: u128,
    cost: u128,
    loss: u128,
}

/// Builds the plan. `round_trip_cost_paise(candidate, qty)` is the caller's cost
/// model for buying and selling that quantity. It must not fall as the quantity
/// grows; if it does, a leg can come out smaller than possible, never over a cap.
pub fn allocate(
    candidates: &[Candidate],
    vetoes: &[Veto],
    instruments: &[Instrument],
    policy: &AllocPolicy,
    round_trip_cost_paise: &dyn Fn(&Candidate, u64) -> Result<u64, Refusal>,
) -> Result<Allocation, Refusal> {
    check_policy(policy)?;
    if candidates.len() > MAX_CANDIDATES {
        return Err(Refusal::new("TOO_MANY_CANDIDATES", "over the cap"));
    }
    let mut facts = BTreeMap::new();
    for i in instruments {
        if facts.insert(i.symbol.as_str(), i).is_some() {
            return Err(Refusal::new("DUPLICATE_SYMBOL", "instrument listed twice"));
        }
    }
    let mut out = Vec::new();
    let mut ideas = merge_analysts(candidates, vetoes, &facts, policy, &mut out);
    // Best expected gain per rupee first. Symbols are unique by now, so the
    // order is total and does not depend on the input order.
    ideas.sort_by(|a, b| {
        let key = |i: &Idea| {
            let c = &i.base;
            let score = u128::from(c.confidence_bps) * u128::from(c.expected_move_bps);
            Reverse((score, c.confidence_bps))
        };
        key(a)
            .cmp(&key(b))
            .then_with(|| a.base.symbol.cmp(&b.base.symbol))
    });

    let share = |bps: u64| u128::from(policy.deployable_paise) * u128::from(bps) / BPS;
    let mut room = Room {
        cash: u128::from(policy.deployable_paise),
        risk: share(policy.total_risk_bps),
        sectors: BTreeMap::new(),
    };
    let mut legs: Vec<Leg> = Vec::new();
    for idea in ideas {
        let c = &idea.base;
        let sized = if legs.len() >= policy.max_positions {
            Err(("MAX_POSITIONS", "better ideas took every position"))
        } else {
            let sector = room.sectors.get(&c.sector).copied().unwrap_or(0);
            let fits = |qty| {
                let cost = round_trip_cost_paise(c, qty)
                    .map_err(|_| ("COST_UNKNOWN", "the cost model refused"))?;
                let size = size_of(c, qty, cost);
                let sector_left = share(policy.per_sector_cap_bps).saturating_sub(sector);
                if size.money > u128::from(policy.deployable_paise) {
                    Err((
                        "UNAFFORDABLE",
                        "one lot costs more than the deployable cash",
                    ))
                } else if size.money + size.cost > room.cash {
                    Err((
                        "CASH_USED",
                        "not enough cash left for one lot and its costs",
                    ))
                } else if size.money > share(policy.per_symbol_cap_bps) {
                    Err(("SYMBOL_CAP", "one lot is over the cap per symbol"))
                } else if size.money > sector_left {
                    Err(("SECTOR_CAP", "one lot is over what is left for the sector"))
                } else if size.loss > share(policy.risk_per_trade_bps) {
                    Err(("TRADE_RISK", "one lot risks more than one trade may"))
                } else if size.loss > room.risk {
                    Err(("TOTAL_RISK", "one lot is over the risk that is left"))
                } else {
                    Ok(size)
                }
            };
            largest(c.verified_qty / idea.lot, idea.lot, fits)
        };
        // Checked at the final size: a flat fee weighs more on a small leg.
        match sized.and_then(|size| covers_costs(c, &size, policy).map(|()| size)) {
            Err((code, detail)) => out.extend(
                idea.backers
                    .iter()
                    .map(|(analyst, _)| dropped(&c.symbol, analyst, code, detail)),
            ),
            Ok(size) => {
                room.cash -= size.money + size.cost;
                room.risk -= size.loss;
                *room.sectors.entry(c.sector.clone()).or_default() += size.money;
                legs.push(leg(idea, &size));
            }
        }
    }
    sort_dropped(&mut out);
    Ok(finish(policy, legs, out))
}

/// Applies the disagreement rule from the top of this file.
fn merge_analysts(
    candidates: &[Candidate],
    vetoes: &[Veto],
    facts: &BTreeMap<&str, &Instrument>,
    policy: &AllocPolicy,
    out: &mut Vec<Dropped>,
) -> Vec<Idea> {
    let vetoed: BTreeSet<&str> = vetoes.iter().map(|v| v.symbol.as_str()).collect();
    let mut groups: BTreeMap<&str, Vec<&Candidate>> = BTreeMap::new();
    for c in candidates {
        let fault = match facts.get(c.symbol.as_str()) {
            _ if vetoed.contains(c.symbol.as_str()) => {
                Some(("VETOED", "an analyst vetoed this symbol"))
            }
            None => Some(("NO_INSTRUMENT", "not in the instrument master")),
            Some(inst) => candidate_fault(c, inst).map(|why| ("BAD_CANDIDATE", why)),
        };
        match fault {
            Some((code, detail)) => out.push(dropped(&c.symbol, &c.analyst_id, code, detail)),
            None => groups.entry(&c.symbol).or_default().push(c),
        }
    }
    let mut ideas = Vec::new();
    for (symbol, mut group) in groups {
        group.sort_by(|a, b| tightest_first(a, b));
        let (Some(first), Some(inst)) = (group.first(), facts.get(symbol)) else {
            continue;
        };
        let mut base = Candidate::clone(first);
        for c in &group {
            base.confidence_bps = base.confidence_bps.min(c.confidence_bps);
            base.expected_move_bps = base.expected_move_bps.min(c.expected_move_bps);
        }
        let why = if group.iter().any(|c| c.sector != base.sector) {
            Some(("SECTOR_CONFLICT", "analysts name different sectors"))
        } else if base.confidence_bps < policy.min_confidence_bps {
            Some((
                "LOW_CONFIDENCE",
                "the least sure analyst is below the minimum",
            ))
        } else if base.verified_qty < inst.lot {
            Some(("BELOW_ONE_LOT", "verified quantity is less than one lot"))
        } else {
            None
        };
        match why {
            Some((code, detail)) => out.extend(
                group
                    .iter()
                    .map(|c| dropped(symbol, &c.analyst_id, code, detail)),
            ),
            None => ideas.push(Idea {
                base,
                lot: inst.lot,
                backers: group
                    .iter()
                    .map(|c| (c.analyst_id.clone(), c.certificate))
                    .collect(),
            }),
        }
    }
    ideas
}

type Why = (&'static str, &'static str);

fn size_of(c: &Candidate, qty: u64, cost: u64) -> Size {
    let (q, cost) = (u128::from(qty), u128::from(cost));
    Size {
        qty,
        money: q * u128::from(c.limit_paise),
        cost,
        loss: q * u128::from(c.limit_paise.saturating_sub(c.stop_paise)) + cost,
    }
}

/// Largest whole-lot size that fits. Only a size that was itself checked is
/// returned. When one lot does not fit, its reason is the answer.
fn largest(max_lots: u64, lot: u64, fits: impl Fn(u64) -> Result<Size, Why>) -> Result<Size, Why> {
    let mut best = fits(lot)?;
    let (mut lo, mut hi) = (1, max_lots);
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        match fits(mid * lot) {
            Ok(size) => (lo, best) = (mid, size),
            Err(_) => hi = mid - 1,
        }
    }
    Ok(best)
}

fn covers_costs(c: &Candidate, size: &Size, policy: &AllocPolicy) -> Result<(), Why> {
    // A move past the target earns nothing, since the target order sells there.
    let to_target = c.target_paise.map_or(u128::MAX, |t| {
        u128::from(size.qty) * u128::from(t.saturating_sub(c.limit_paise)) * BPS
    });
    let move_bps = u128::from(c.expected_move_bps).min(BPS * BPS);
    let gain = (size.money * move_bps).min(to_target);
    if gain < size.cost * u128::from(policy.min_reward_to_cost_bps) || gain == 0 {
        return Err(("COSTS_EAT_IT", "expected gain does not cover the costs"));
    }
    Ok(())
}

/// Sizes are at most the deployable cash, so they fit.
fn paise(v: u128) -> u64 {
    u64::try_from(v).unwrap_or(u64::MAX)
}

fn leg(idea: Idea, size: &Size) -> Leg {
    let c = idea.base;
    Leg {
        symbol: c.symbol,
        qty: size.qty,
        limit_paise: c.limit_paise,
        stop_paise: c.stop_paise,
        target_paise: c.target_paise,
        reference_price_paise: c.reference_price_paise,
        sector: c.sector,
        confidence_bps: c.confidence_bps,
        expected_move_bps: c.expected_move_bps,
        money_paise: paise(size.money),
        round_trip_cost_paise: paise(size.cost),
        worst_loss_at_stop_paise: paise(size.loss),
        certificate: c.certificate,
        backers: idea.backers,
    }
}

fn finish(policy: &AllocPolicy, legs: Vec<Leg>, dropped: Vec<Dropped>) -> Allocation {
    if !legs.is_empty() {
        let sum = |f: fn(&Leg) -> u64| paise(legs.iter().map(|l| u128::from(f(l))).sum());
        return Allocation::Plan(AllocPlan {
            policy: *policy,
            totals: Totals {
                money_paise: sum(|l| l.money_paise),
                round_trip_cost_paise: sum(|l| l.round_trip_cost_paise),
                worst_loss_at_stop_paise: sum(|l| l.worst_loss_at_stop_paise),
            },
            legs,
            dropped,
        });
    }
    let codes: BTreeSet<&'static str> = dropped.iter().map(|d| d.reason.code).collect();
    let reasons = if codes.is_empty() {
        vec![Refusal::new("NO_CANDIDATES", "no analyst proposed a trade")]
    } else if codes.iter().all(|c| *c == "UNAFFORDABLE") {
        vec![Refusal::new(
            "NOTHING_AFFORDABLE",
            "one lot of every candidate costs more than the deployable cash",
        )]
    } else {
        let n = |code| dropped.iter().filter(|d| d.reason.code == code).count();
        codes
            .iter()
            .map(|code| Refusal::new(code, format!("{} dropped", n(*code))))
            .collect()
    };
    Allocation::NoTrade(NoTrade {
        policy: *policy,
        reasons,
        dropped,
    })
}

fn canon_policy(c: &mut Canon, p: &AllocPolicy) {
    c.u64(p.deployable_paise)
        .u64(p.per_symbol_cap_bps)
        .u64(p.per_sector_cap_bps)
        .u64(p.risk_per_trade_bps)
        .u64(p.total_risk_bps)
        .u64(p.max_positions as u64)
        .u64(p.min_confidence_bps)
        .u64(p.min_reward_to_cost_bps);
}

fn canon_dropped(c: &mut Canon, list: &[Dropped]) {
    c.u64(list.len() as u64);
    for d in list {
        c.str(&d.symbol)
            .str(&d.analyst_id)
            .str(d.reason.code)
            .str(&d.reason.detail);
    }
}

impl Allocation {
    /// Covers every field a human approves, the policy and all certificates.
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut c;
        match self {
            Self::Plan(p) => {
                c = Canon::new("nexus.alloc.plan.v1");
                canon_policy(&mut c, &p.policy);
                c.u64(p.legs.len() as u64);
                for l in &p.legs {
                    c.str(&l.symbol)
                        .u64(l.qty)
                        .u64(l.limit_paise)
                        .u64(l.stop_paise)
                        .u64(u64::from(l.target_paise.is_some()))
                        .u64(l.target_paise.unwrap_or(0))
                        .u64(l.reference_price_paise)
                        .str(&l.sector)
                        .u64(l.confidence_bps)
                        .u64(l.expected_move_bps)
                        .u64(l.money_paise)
                        .u64(l.round_trip_cost_paise)
                        .u64(l.worst_loss_at_stop_paise)
                        .bytes(&l.certificate)
                        .u64(l.backers.len() as u64);
                    for (analyst, certificate) in &l.backers {
                        c.str(analyst).bytes(certificate);
                    }
                }
                c.u64(p.totals.money_paise)
                    .u64(p.totals.round_trip_cost_paise)
                    .u64(p.totals.worst_loss_at_stop_paise);
                canon_dropped(&mut c, &p.dropped);
            }
            Self::NoTrade(n) => {
                c = Canon::new("nexus.alloc.no_trade.v1");
                canon_policy(&mut c, &n.policy);
                c.u64(n.reasons.len() as u64);
                for r in &n.reasons {
                    c.str(r.code).str(&r.detail);
                }
                canon_dropped(&mut c, &n.dropped);
            }
        }
        c.as_bytes().to_vec()
    }

    pub fn digest(&self, hash: HashFn) -> Digest {
        hash(&self.canonical_bytes())
    }
}

/// One plan line for a person to read. Text only, amounts in rupees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenRow {
    pub symbol: String,
    pub qty: String,
    pub limit: String,
    pub stop: String,
    pub money_used: String,
    pub worst_loss_at_stop: String,
    pub share_of_capital: String,
}

fn rupees(paise: u64) -> String {
    format!("Rs {}.{:02}", paise / 100, paise % 100)
}

impl AllocPlan {
    pub fn screen_rows(&self) -> Vec<ScreenRow> {
        let capital = u128::from(self.policy.deployable_paise.max(1));
        self.legs
            .iter()
            .map(|l| {
                let share = paise(u128::from(l.money_paise) * BPS / capital);
                ScreenRow {
                    symbol: l.symbol.clone(),
                    qty: l.qty.to_string(),
                    limit: rupees(l.limit_paise),
                    stop: rupees(l.stop_paise),
                    money_used: rupees(l.money_paise),
                    worst_loss_at_stop: rupees(l.worst_loss_at_stop_paise),
                    share_of_capital: format!("{}.{:02}%", share / 100, share % 100),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rng(u64);
    impl Rng {
        fn below(&mut self, n: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) % n.max(1)
        }
    }

    fn inst(symbol: &str, lot: u64) -> Instrument {
        Instrument {
            symbol: symbol.into(),
            tick_paise: 1,
            lot,
            lower_circuit_paise: 1,
            upper_circuit_paise: 1_000_000,
        }
    }

    fn cand(symbol: &str, analyst: &str, qty: u64, limit: u64, stop: u64) -> Candidate {
        Candidate {
            symbol: symbol.into(),
            verified_qty: qty,
            limit_paise: limit,
            stop_paise: stop,
            target_paise: None,
            confidence_bps: 7_000,
            sector: format!("SEC{}", symbol.len()),
            certificate: [analyst.as_bytes()[0]; 32],
            reference_price_paise: limit,
            analyst_id: analyst.into(),
            expected_move_bps: 300,
        }
    }

    fn policy(deployable: u64) -> AllocPolicy {
        AllocPolicy {
            deployable_paise: deployable,
            per_symbol_cap_bps: 5_000,
            per_sector_cap_bps: 6_000,
            risk_per_trade_bps: 200,
            total_risk_bps: 500,
            max_positions: 4,
            min_confidence_bps: 5_000,
            min_reward_to_cost_bps: 15_000,
        }
    }

    fn cheap(c: &Candidate, qty: u64) -> Result<u64, Refusal> {
        Ok(qty.saturating_mul(c.limit_paise) / 1_000 + 1)
    }

    #[test]
    fn input_order_never_changes_the_plan() {
        let insts: Vec<_> = ["AA", "BB", "CCC", "DDD", "EEEE"]
            .map(|s| inst(s, 1))
            .into();
        let mut cs = vec![
            cand("AA", "x", 50, 1_000, 990),
            cand("AA", "y", 50, 1_000, 990),
            cand("AA", "z", 40, 1_010, 1_000),
            cand("BB", "x", 90, 2_000, 1_985),
            cand("CCC", "x", 90, 2_000, 1_985),
            cand("DDD", "x", 90, 2_000, 1_985),
            cand("DDD", "y", 90, 2_000, 1_985),
            cand("EEEE", "w", 7, 500, 495),
            cand("EEEE", "v", 7, 500, 495),
            cand("NOPE", "v", 7, 500, 495),
        ];
        // Same analyst, same trade, but another certificate and reference.
        let mut twin = cand("EEEE", "v", 7, 500, 495);
        (twin.certificate, twin.reference_price_paise) = ([9; 32], 499);
        cs.push(twin);
        let mut same = cand("CCC", "y", 90, 2_000, 1_985);
        same.certificate = cs[4].certificate;
        cs.push(same);
        let p = AllocPolicy {
            max_positions: 9,
            ..policy(500_000)
        };
        // Reads the analyst too, so even that tie must be broken the same way.
        let fee =
            |c: &Candidate, q: u64| Ok(q * c.limit_paise / 1_000 + u64::from(c.analyst_id == "x"));
        let first = allocate(&cs, &[], &insts, &p, &fee)
            .unwrap()
            .canonical_bytes();
        let ranked = plan(allocate(&cs, &[], &insts, &p, &fee).unwrap());
        let order: Vec<_> = ranked.legs.iter().map(|l| l.symbol.as_str()).collect();
        assert_eq!(order, ["AA", "BB", "CCC", "DDD", "EEEE"]);
        let mut r = Rng(1);
        for _ in 0..1_000 {
            for i in (1..cs.len()).rev() {
                cs.swap(i, r.below(i as u64 + 1) as usize);
            }
            let again = allocate(&cs, &[], &insts, &p, &fee).unwrap();
            assert_eq!(again.canonical_bytes(), first);
        }
    }

    fn run(cs: &[Candidate], insts: &[Instrument], p: &AllocPolicy) -> Allocation {
        allocate(cs, &[], insts, p, &cheap).unwrap()
    }

    fn plan(a: Allocation) -> AllocPlan {
        match a {
            Allocation::Plan(p) => p,
            Allocation::NoTrade(n) => panic!("no trade: {:?}", n.reasons),
        }
    }

    fn codes(a: &Allocation) -> Vec<&'static str> {
        let Allocation::NoTrade(n) = a else {
            panic!("a plan came out: {a:?}");
        };
        n.reasons.iter().map(|r| r.code).collect()
    }

    /// Every share at 100%, so that a test can tighten the one it is about.
    fn open_policy(deployable: u64) -> AllocPolicy {
        AllocPolicy {
            per_symbol_cap_bps: 10_000,
            per_sector_cap_bps: 10_000,
            risk_per_trade_bps: 10_000,
            total_risk_bps: 10_000,
            max_positions: 9,
            min_confidence_bps: 0,
            min_reward_to_cost_bps: 10_000,
            deployable_paise: deployable,
        }
    }

    #[test]
    fn no_trade_is_a_normal_answer() {
        let none = run(&[], &[], &policy(8_000));
        assert_eq!(codes(&none), ["NO_CANDIDATES"]);
        // Rs 80 to use and every share costs more than that.
        let insts = [inst("AA", 1), inst("BB", 1)];
        let cs = [
            cand("AA", "x", 5, 8_001, 7_900),
            cand("BB", "x", 5, 90_000, 89_000),
        ];
        let dear = run(&cs, &insts, &policy(8_000));
        assert_eq!(codes(&dear), ["NOTHING_AFFORDABLE"]);
        assert_ne!(none.canonical_bytes(), dear.canonical_bytes());
        // Affordable but over the 50% symbol cap is a different reason.
        let cs = [cand("AA", "x", 5, 7_000, 6_990)];
        assert_eq!(codes(&run(&cs, &insts, &policy(8_000))), ["SYMBOL_CAP"]);
        assert_eq!(codes(&run(&cs, &insts, &policy(0))), ["NOTHING_AFFORDABLE"]);
    }

    #[test]
    fn universe_keeps_only_affordable_whole_lots() {
        let p = |symbol: &str, lot, price_paise| Priced {
            instrument: inst(symbol, lot),
            price_paise,
        };
        let items = [
            p("Z", 1, 8_000),
            p("A", 3, 1_000),
            p("DEAR", 1, 8_001),
            p("LOTS", 9, 1_000),
            p("ZERO", 1, 0),
            p("NOLOT", 0, 10),
            p("LOW", 1, 1),
            p("TWICE", 1, 10),
            p("TWICE", 1, 20),
        ];
        let u = filter_universe(&items, 8_000);
        let kept: Vec<_> = u
            .kept
            .iter()
            .map(|k| (k.symbol.as_str(), k.max_qty))
            .collect();
        assert_eq!(kept, [("A", 6), ("Z", 1)]);
        let out: Vec<_> = u
            .dropped
            .iter()
            .map(|d| (d.symbol.as_str(), d.reason.code))
            .collect();
        assert_eq!(
            out,
            [
                ("DEAR", "UNAFFORDABLE"),
                ("LOTS", "UNAFFORDABLE"),
                ("LOW", "CIRCUIT_LOCKED"),
                ("NOLOT", "BAD_INSTRUMENT"),
                ("TWICE", "DUPLICATE_SYMBOL"),
                ("TWICE", "DUPLICATE_SYMBOL"),
                ("ZERO", "BAD_INSTRUMENT"),
            ]
        );
        assert_eq!(
            (u.status(), filter_universe(&[], 1).status()),
            ("OK", "NOTHING_AFFORDABLE")
        );
        let mut top = p("TOP", 1, 500);
        top.instrument.upper_circuit_paise = 500;
        assert!(filter_universe(&[top], u64::MAX).kept.is_empty());
    }

    #[test]
    fn disagreement_takes_the_tightest_view_and_a_veto_drops() {
        let insts = [inst("AA", 1)];
        let mut wide = cand("AA", "x", 50, 1_000, 990);
        wide.confidence_bps = 6_000;
        let mut tight = cand("AA", "y", 20, 1_005, 985);
        tight.expected_move_bps = 900;
        let both = [wide.clone(), tight.clone()];
        let p = plan(run(&both, &insts, &open_policy(1_000_000)));
        let l = &p.legs[0];
        assert_eq!(
            (p.legs.len(), l.qty, l.limit_paise, l.stop_paise),
            (1, 20, 1_005, 985)
        );
        assert_eq!((l.confidence_bps, l.expected_move_bps), (6_000, 300));
        assert_eq!(l.certificate, tight.certificate);
        assert_eq!(l.backers.len(), 2);

        let strict = AllocPolicy {
            min_confidence_bps: 6_001,
            ..open_policy(1_000_000)
        };
        assert_eq!(codes(&run(&both, &insts, &strict)), ["LOW_CONFIDENCE"]);

        let veto = Veto {
            symbol: "AA".into(),
            analyst_id: "z".into(),
        };
        let v = allocate(&both, &[veto], &insts, &open_policy(1_000_000), &cheap).unwrap();
        assert_eq!(codes(&v), ["VETOED"]);

        tight.sector = "OTHER".into();
        let split = run(&[wide, tight], &insts, &open_policy(1_000_000));
        assert_eq!(codes(&split), ["SECTOR_CONFLICT"]);
    }

    #[test]
    fn each_limit_stops_a_trade_under_its_own_name() {
        let insts = [inst("AA", 10), inst("BB", 10)];
        // One lot: Rs 100 of stock, Re 1 lost at the stop, 11 paise of costs.
        let a = cand("AA", "x", 10, 1_000, 990);
        let mut b = cand("BB", "x", 10, 1_000, 990);
        b.confidence_bps = 6_000;
        let why = |p: AllocPolicy| {
            let out = plan(run(&[a.clone(), b.clone()], &insts, &p));
            assert_eq!((out.legs.len(), out.legs[0].symbol.as_str()), (1, "AA"));
            out.dropped[0].reason.code
        };
        let open = open_policy(100_000);
        let one = |p: AllocPolicy| codes(&run(std::slice::from_ref(&a), &insts, &p));
        assert_eq!(
            plan(run(&[a.clone(), b.clone()], &insts, &open)).legs.len(),
            2
        );
        assert_eq!(
            why(AllocPolicy {
                max_positions: 1,
                ..open
            }),
            "MAX_POSITIONS"
        );
        assert_eq!(
            why(AllocPolicy {
                deployable_paise: 20_021,
                ..open
            }),
            "CASH_USED"
        );
        assert_eq!(
            why(AllocPolicy {
                per_sector_cap_bps: 1_999,
                ..open
            }),
            "SECTOR_CAP"
        );
        assert_eq!(
            why(AllocPolicy {
                total_risk_bps: 22,
                ..open
            }),
            "TOTAL_RISK"
        );
        assert_eq!(
            one(AllocPolicy {
                per_symbol_cap_bps: 999,
                ..open
            }),
            ["SYMBOL_CAP"]
        );
        assert_eq!(
            one(AllocPolicy {
                risk_per_trade_bps: 11,
                ..open
            }),
            ["TRADE_RISK"]
        );
        // Exactly at each limit still fits.
        let edge = AllocPolicy {
            deployable_paise: 20_022,
            max_positions: 2,
            per_symbol_cap_bps: 5_000,
            ..open
        };
        assert_eq!(
            plan(run(&[a.clone(), b.clone()], &insts, &edge)).legs.len(),
            2
        );
        let small = Candidate {
            verified_qty: 9,
            ..a.clone()
        };
        assert_eq!(codes(&run(&[small], &insts, &open)), ["BELOW_ONE_LOT"]);
        let odd = Candidate {
            verified_qty: 29,
            ..a.clone()
        };
        assert_eq!(plan(run(&[odd], &insts, &open)).legs[0].qty, 20);
    }

    #[test]
    fn a_trade_must_beat_its_costs_by_the_margin() {
        let insts = [inst("AA", 1)];
        let p = AllocPolicy {
            min_reward_to_cost_bps: 15_000,
            ..open_policy(1_000_000)
        };
        // 10 shares at Rs 10 with a 3% move: Rs 3 of gain.
        let c = cand("AA", "x", 10, 1_000, 990);
        let with = |c: &Candidate, fee: u64| {
            allocate(std::slice::from_ref(c), &[], &insts, &p, &|_, _| Ok(fee)).unwrap()
        };
        assert_eq!(plan(with(&c, 200)).legs[0].qty, 10);
        assert_eq!(codes(&with(&c, 201)), ["COSTS_EAT_IT"]);
        // The gain stops at the target, whatever move is claimed.
        let near = Candidate {
            target_paise: Some(1_010),
            ..c.clone()
        };
        assert_eq!(codes(&with(&near, 200)), ["COSTS_EAT_IT"]);
        assert_eq!(plan(with(&near, 66)).legs.len(), 1);
        let still = Candidate {
            expected_move_bps: 0,
            ..c.clone()
        };
        assert_eq!(codes(&with(&still, 0)), ["COSTS_EAT_IT"]);
        let unknown = allocate(&[c], &[], &insts, &p, &|_, _| Err(Refusal::new("X", ""))).unwrap();
        assert_eq!(codes(&unknown), ["COST_UNKNOWN"]);
    }

    #[test]
    fn bad_input_is_dropped_or_refused() {
        let mut i = inst("AA", 1);
        (i.tick_paise, i.lower_circuit_paise, i.upper_circuit_paise) = (5, 900, 1_100);
        let c = cand("AA", "x", 10, 1_000, 950);
        assert_eq!(
            plan(run(
                std::slice::from_ref(&c),
                std::slice::from_ref(&i),
                &open_policy(1_000_000)
            ))
            .legs
            .len(),
            1
        );
        for bad in [
            Candidate {
                stop_paise: 1_000,
                ..c.clone()
            },
            Candidate {
                stop_paise: 900,
                ..c.clone()
            },
            Candidate {
                stop_paise: 951,
                ..c.clone()
            },
            Candidate {
                limit_paise: 1_001,
                ..c.clone()
            },
            Candidate {
                limit_paise: 1_105,
                ..c.clone()
            },
            Candidate {
                limit_paise: u64::MAX,
                ..c.clone()
            },
            Candidate {
                target_paise: Some(1_000),
                ..c.clone()
            },
            Candidate {
                target_paise: Some(0),
                ..c.clone()
            },
            Candidate {
                target_paise: Some(1_051),
                ..c.clone()
            },
            Candidate {
                target_paise: Some(1_105),
                ..c.clone()
            },
            Candidate {
                verified_qty: u64::MAX,
                ..c.clone()
            },
            Candidate {
                confidence_bps: 10_001,
                ..c.clone()
            },
            Candidate {
                reference_price_paise: 0,
                ..c.clone()
            },
            Candidate {
                sector: String::new(),
                ..c.clone()
            },
            Candidate {
                analyst_id: String::new(),
                ..c.clone()
            },
            Candidate {
                certificate: [0; 32],
                ..c.clone()
            },
        ] {
            let a = run(
                std::slice::from_ref(&bad),
                std::slice::from_ref(&i),
                &open_policy(1_000_000),
            );
            assert_eq!(codes(&a), ["BAD_CANDIDATE"], "{bad:?}");
        }
        for broken in [
            Instrument {
                tick_paise: 0,
                ..i.clone()
            },
            Instrument {
                lot: 0,
                ..i.clone()
            },
            Instrument {
                lot: u64::MAX,
                ..i.clone()
            },
        ] {
            assert_eq!(
                codes(&run(
                    std::slice::from_ref(&c),
                    &[broken],
                    &open_policy(9_999)
                )),
                ["BAD_CANDIDATE"]
            );
        }
        assert_eq!(
            codes(&run(std::slice::from_ref(&c), &[], &open_policy(9_999))),
            ["NO_INSTRUMENT"]
        );

        let ok = open_policy(1);
        let err = |cs: &[Candidate], is: &[Instrument], p| {
            allocate(cs, &[], is, &p, &cheap).unwrap_err().code
        };
        for p in [
            AllocPolicy {
                per_symbol_cap_bps: 10_001,
                ..ok
            },
            AllocPolicy {
                per_sector_cap_bps: 10_001,
                ..ok
            },
            AllocPolicy {
                risk_per_trade_bps: 10_001,
                ..ok
            },
            AllocPolicy {
                total_risk_bps: 10_001,
                ..ok
            },
            AllocPolicy {
                min_confidence_bps: 10_001,
                ..ok
            },
            AllocPolicy {
                min_reward_to_cost_bps: 9_999,
                ..ok
            },
            AllocPolicy {
                deployable_paise: u64::MAX,
                ..ok
            },
        ] {
            assert_eq!(err(&[], &[], p), "POLICY");
        }
        assert_eq!(err(&[], &[i.clone(), i], ok), "DUPLICATE_SYMBOL");
        assert_eq!(
            err(&vec![c; MAX_CANDIDATES + 1], &[], ok),
            "TOO_MANY_CANDIDATES"
        );
    }

    #[test]
    fn extreme_numbers_do_not_overflow() {
        let top = MAX_UNIT;
        let mut i = inst("AA", 1);
        i.upper_circuit_paise = u64::MAX;
        let mut c = cand("AA", "x", top, top, 2);
        c.expected_move_bps = u64::MAX;
        let p = AllocPolicy {
            min_reward_to_cost_bps: u64::MAX,
            ..open_policy(MAX_DEPLOYABLE)
        };
        for fee in [0, 1, u64::MAX] {
            for q in [&p, &open_policy(MAX_DEPLOYABLE)] {
                allocate(
                    std::slice::from_ref(&c),
                    &[],
                    std::slice::from_ref(&i),
                    q,
                    &|_, _| Ok(fee),
                )
                .unwrap();
            }
        }
        c.target_paise = Some(u64::MAX);
        run(&[c], &[i], &p);
    }

    #[test]
    fn canonical_bytes_cover_every_field() {
        let insts = [inst("AA", 1), inst("BB", 1)];
        let mut c = cand("AA", "x", 5, 1_000, 990);
        c.target_paise = Some(1_100);
        let a = run(
            &[c.clone(), cand("BB", "x", 0, 1_000, 990)],
            &insts,
            &open_policy(100_000),
        );
        let base = a.canonical_bytes();
        let p = plan(a);
        let edits: [fn(&mut AllocPlan); 26] = [
            |p| p.policy.deployable_paise += 1,
            |p| p.policy.per_symbol_cap_bps += 1,
            |p| p.policy.per_sector_cap_bps += 1,
            |p| p.policy.risk_per_trade_bps += 1,
            |p| p.policy.total_risk_bps += 1,
            |p| p.policy.max_positions += 1,
            |p| p.policy.min_confidence_bps += 1,
            |p| p.policy.min_reward_to_cost_bps += 1,
            |p| p.legs[0].symbol.push('X'),
            |p| p.legs[0].qty += 1,
            |p| p.legs[0].limit_paise += 1,
            |p| p.legs[0].stop_paise += 1,
            |p| p.legs[0].target_paise = None,
            |p| p.legs[0].reference_price_paise += 1,
            |p| p.legs[0].sector.push('X'),
            |p| p.legs[0].confidence_bps += 1,
            |p| p.legs[0].expected_move_bps += 1,
            |p| p.legs[0].money_paise += 1,
            |p| p.legs[0].round_trip_cost_paise += 1,
            |p| p.legs[0].worst_loss_at_stop_paise += 1,
            |p| p.legs[0].certificate[31] ^= 1,
            |p| p.legs[0].backers.clear(),
            |p| p.totals.money_paise += 1,
            |p| p.totals.round_trip_cost_paise += 1,
            |p| p.totals.worst_loss_at_stop_paise += 1,
            |p| p.dropped.clear(),
        ];
        for (n, edit) in edits.iter().enumerate() {
            let mut q = p.clone();
            edit(&mut q);
            assert_ne!(Allocation::Plan(q).canonical_bytes(), base, "edit {n}");
        }
        let Allocation::NoTrade(n) = run(&[c], &insts, &open_policy(100)) else {
            panic!("nothing is affordable");
        };
        let base_no = Allocation::NoTrade(n.clone()).canonical_bytes();
        let edits: [fn(&mut NoTrade); 5] = [
            |n| n.policy.deployable_paise += 1,
            |n| n.reasons[0].code = "X",
            |n| n.reasons[0].detail.push('X'),
            |n| n.dropped[0].reason.detail.push('X'),
            |n| n.dropped.clear(),
        ];
        for (i, edit) in edits.iter().enumerate() {
            let mut q = n.clone();
            edit(&mut q);
            assert_ne!(
                Allocation::NoTrade(q).canonical_bytes(),
                base_no,
                "edit {i}"
            );
        }
        fn toy(b: &[u8]) -> Digest {
            let mut d = [0; 32];
            b.iter()
                .enumerate()
                .for_each(|(i, x)| d[i % 32] ^= x.rotate_left(i as u32 / 32));
            d
        }
        let whole = Allocation::Plan(p);
        assert_eq!(whole.digest(toy), toy(&base));
    }

    #[test]
    fn screen_rows_are_plain_rupees() {
        let c = cand("AA", "x", 3, 1_250, 1_205);
        let p = plan(run(&[c], &[inst("AA", 1)], &open_policy(8_000)));
        let r = &p.screen_rows()[0];
        assert_eq!(
            [
                &r.symbol,
                &r.qty,
                &r.limit,
                &r.stop,
                &r.money_used,
                &r.worst_loss_at_stop
            ],
            ["AA", "3", "Rs 12.50", "Rs 12.05", "Rs 37.50", "Rs 1.39"]
        );
        assert_eq!(r.share_of_capital, "46.87%");
    }

    /// Recomputes every limit from scratch for 20,000 random days.
    #[test]
    fn caps_hold_for_random_candidate_sets() {
        let mut r = Rng(99);
        let (mut plans, mut idle) = (0, 0);
        for round in 0..20_000 {
            let names = ["AA", "BB", "CCC", "DDD", "EEEE", "FFFF"];
            let insts: Vec<_> = names.map(|n| inst(n, 1 + r.below(4))).into();
            let p = AllocPolicy {
                deployable_paise: r.below(200_000),
                per_symbol_cap_bps: r.below(10_001),
                per_sector_cap_bps: r.below(10_001),
                risk_per_trade_bps: r.below(1_000),
                total_risk_bps: r.below(2_000),
                max_positions: r.below(5) as usize,
                min_confidence_bps: r.below(5_000),
                min_reward_to_cost_bps: 10_000 + r.below(20_000),
            };
            let mut cs: Vec<_> = (0..r.below(12))
                .map(|_| {
                    let limit = 100 + r.below(9_000);
                    let mut c = cand(
                        names[r.below(6) as usize],
                        ["x", "y", "z"][r.below(3) as usize],
                        r.below(200),
                        limit,
                        limit - 1 - r.below(limit / 10),
                    );
                    c.confidence_bps = r.below(10_001);
                    c.expected_move_bps = r.below(1_000);
                    c.target_paise = (r.below(2) == 0).then(|| limit + 1 + r.below(500));
                    c
                })
                .collect();
            let vetoes: Vec<_> = (0..r.below(2))
                .map(|_| Veto {
                    symbol: names[r.below(6) as usize].into(),
                    analyst_id: "v".into(),
                })
                .collect();
            let (flat, rate) = (r.below(60), r.below(100));
            let cost = |c: &Candidate, q: u64| Ok(flat + q * c.limit_paise * rate / 10_000);
            let a = allocate(&cs, &vetoes, &insts, &p, &cost).unwrap();
            cs.reverse();
            let again = allocate(&cs, &vetoes, &insts, &p, &cost).unwrap();
            assert_eq!(a, again, "round {round}");
            let plan = match a {
                Allocation::NoTrade(n) => {
                    assert!(!n.reasons.is_empty());
                    idle += 1;
                    continue;
                }
                Allocation::Plan(plan) => plan,
            };
            plans += 1;
            let cap = |bps: u64| p.deployable_paise * bps / 10_000;
            let (mut cash, mut risk) = (p.deployable_paise, cap(p.total_risk_bps));
            let mut sectors: BTreeMap<&str, u64> = BTreeMap::new();
            assert!(plan.legs.len() <= p.max_positions);
            for l in &plan.legs {
                let own: Vec<_> = cs.iter().filter(|c| c.symbol == l.symbol).collect();
                let lot = insts.iter().find(|i| i.symbol == l.symbol).unwrap().lot;
                let verified = own.iter().map(|c| c.verified_qty).min().unwrap();
                assert!(l.qty > 0 && l.qty <= verified && l.qty % lot == 0);
                assert!(vetoes.iter().all(|v| v.symbol != l.symbol));
                assert!(own.iter().all(|c| c.confidence_bps >= p.min_confidence_bps));
                let covered = |c: &&&Candidate| {
                    (c.verified_qty, c.limit_paise, c.stop_paise)
                        == (verified, l.limit_paise, l.stop_paise)
                };
                let base = own.iter().find(covered).unwrap();
                let used = sectors.entry(&l.sector).or_default();
                let fits = |q: u64| {
                    let (money, fee) = (q * l.limit_paise, cost(base, q).unwrap());
                    let loss = q * (l.limit_paise - l.stop_paise) + fee;
                    let ok = money + fee <= cash
                        && money <= cap(p.per_symbol_cap_bps)
                        && *used + money <= cap(p.per_sector_cap_bps)
                        && loss <= cap(p.risk_per_trade_bps)
                        && loss <= risk;
                    (ok, money, fee, loss)
                };
                let (ok, money, fee, loss) = fits(l.qty);
                assert!(ok, "round {round} {l:?} {p:?}");
                assert_eq!(
                    (
                        l.money_paise,
                        l.round_trip_cost_paise,
                        l.worst_loss_at_stop_paise
                    ),
                    (money, fee, loss)
                );
                // And it is not needlessly small.
                assert!(l.qty + lot > verified || !fits(l.qty + lot).0);
                assert!(money * l.expected_move_bps >= fee * p.min_reward_to_cost_bps);
                (cash, risk) = (cash - money - fee, risk - loss);
                *used += money;
            }
            let t = plan.totals;
            let deployed = t.money_paise + t.round_trip_cost_paise;
            assert_eq!(deployed, p.deployable_paise - cash);
            assert_eq!(t.worst_loss_at_stop_paise, cap(p.total_risk_bps) - risk);
        }
        assert!(plans > 2_000 && idle > 2_000, "{plans} {idle}");
    }
}
