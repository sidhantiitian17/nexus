//! What an agent may ask, as strict JSON. There is no way to approve here, and
//! no field that touches a money limit.

use super::calc_json;
use super::engine::{Certified, Engine};
use super::market::MAX_SNAPSHOT_SYMBOLS;
use super::pending::hex;
use super::plan::{self, Plan, PlanCore, PlanLeg};
use super::text;
use super::venue::VenueOrder;
use crate::human_approval::sha256;
use crate::tradecore::alloc::{
    allocate, filter_universe, AllocPlan, AllocPolicy, Allocation, Candidate, Dropped, Priced,
    Universe, Veto,
};
use crate::tradecore::calc::{verify, Unit};
use crate::tradecore::exec::session::{ist, Phase};
use crate::tradecore::types::{Digest, Instrument, OrderIntent, Refusal, Side};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Map, Value};

const MAX_SNAPSHOTS: usize = 8;
const MAX_CERTS: usize = 200;
const MAX_ITEMS: usize = 64;
const MAX_DISTANCE_BPS: u64 = 200;
const MAX_TICK_AGE_MS: u64 = 5_000;
const WHY_WORDS: &str = "PLAN: a buy of the approved plan. STOP: price fell to the stop. TARGET: price reached \
    the target. DAY_END: sold before the close. RESCUE: money was near the floor. KILL: someone stopped trading. \
    LATE_FILL: a buy filled after it was called off. EARLIER_DAY: left from an earlier day.";

#[derive(Debug)]
pub struct Refused {
    pub code: String,
    pub message: String,
    pub details: Option<Value>,
}

impl Refused {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            details: None,
        }
    }
}

impl From<Refusal> for Refused {
    fn from(r: Refusal) -> Self {
        Self::new(r.code, r.detail)
    }
}

/// `CODE: words`, as the engine's own errors are written.
impl From<String> for Refused {
    fn from(s: String) -> Self {
        let (code, words) = s.split_once(": ").unwrap_or((&s, "refused"));
        Self::new(code, words)
    }
}

type Answer = Result<Value, Refused>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MarketArgs {
    #[serde(default)]
    symbols: Vec<String>,
    #[serde(default)]
    bars: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SnapshotArgs {
    #[serde(default)]
    symbols: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CheckArgs {
    ir: Value,
    prose: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProposeArgs {
    candidates: Vec<CandidateArgs>,
    #[serde(default)]
    vetoes: Vec<VetoArgs>,
    #[serde(default)]
    valid_minutes: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CandidateArgs {
    certificate: String,
    analyst: String,
    sector: String,
    confidence_bps: u64,
    #[serde(default)]
    expected_move_bps: Option<u64>,
    #[serde(default)]
    target_paise: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct VetoArgs {
    symbol: String,
    analyst: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

fn args<T: DeserializeOwned>(cmd: &Map<String, Value>) -> Result<T, Refused> {
    let rest = cmd.iter().filter(|(k, _)| *k != "op" && *k != "id");
    let rest = rest.map(|(k, v)| (k.clone(), v.clone())).collect();
    serde_json::from_value(Value::Object(rest)).map_err(|e| {
        let mut why = e.to_string();
        why.truncate(why.floor_char_boundary(200));
        Refused::new("MALFORMED_INPUT", why)
    })
}

fn dropped(list: &[Dropped]) -> Vec<Value> {
    let row = |d: &Dropped| json!({"symbol": d.symbol, "analyst": d.analyst_id, "code": d.reason.code, "why": d.reason.detail});
    list.iter().map(row).collect()
}

fn percentile(sorted: &[u64], p: usize) -> u64 {
    let at = (sorted.len() * p).div_ceil(100).max(1) - 1;
    sorted.get(at).copied().unwrap_or(0)
}

impl Engine {
    /// Answers one request. Whatever comes in, this returns a reply.
    pub fn handle(&mut self, cmd: &Value) -> Value {
        let id = cmd.get("id").cloned();
        let op = cmd.get("op").and_then(Value::as_str).unwrap_or("");
        let answer = match cmd.as_object() {
            None => Err(Refused::new("MALFORMED_INPUT", "send one JSON object")),
            Some(m) => self.dispatch(op, m),
        };
        reply(id, op, answer)
    }

    fn dispatch(&mut self, op: &str, m: &Map<String, Value>) -> Answer {
        match op {
            "trade_goal" => args::<NoArgs>(m).map(|_| goal()),
            "trade_market" => args(m).and_then(|a| self.market_view(a)),
            "trade_snapshot" => args(m).and_then(|a| self.snapshot(a)),
            "trade_check" => args(m).and_then(|a| self.check(a)),
            "trade_propose" => args(m).and_then(|a| self.propose(a)),
            "trade_status" => args::<NoArgs>(m).map(|_| self.status_view()),
            "trade_report" => args::<NoArgs>(m).map(|_| self.report()),
            "trade_kill" => {
                args::<NoArgs>(m)?;
                self.kill("kill dabaya gaya");
                Ok(self.status_view())
            }
            _ if op.contains("approv") => Err(human_only()),
            _ => Err(Refused::new("UNSUPPORTED_OP", "no such trade op")),
        }
    }

    pub fn max_loss_lines(&self) -> String {
        text::max_loss_lines(self.floor.policy(), &self.table).unwrap_or_default()
    }

    /// The full path, because some systems leave /usr/local/bin out of sudo's.
    /// `-k` makes sudo ask for the password every time.
    pub fn approve_command(&self) -> Option<String> {
        let code = self.pending.as_ref()?.0.code();
        Some(format!("sudo -k /usr/local/bin/nexus trade approve {code}"))
    }

    /// Cash above the floor. This is all that can ever be spent.
    fn deployable(&self) -> u64 {
        let free = self.floor.cash() - i128::from(self.floor.policy().floor());
        u64::try_from(free).unwrap_or(0)
    }

    fn universe(&self) -> Universe {
        let priced: Vec<Priced> = (self.instruments.values())
            .filter_map(|i| {
                Some(Priced {
                    instrument: i.clone(),
                    price_paise: self.market.last(&i.symbol)?.price_paise,
                })
            })
            .collect();
        filter_universe(&priced, self.deployable())
    }

    fn known(&self, symbols: &[String]) -> Result<(), Refused> {
        if symbols.len() > MAX_SNAPSHOT_SYMBOLS {
            return Err(Refused::new("MALFORMED_INPUT", "too many symbols"));
        }
        match symbols.iter().find(|s| !self.instruments.contains_key(*s)) {
            Some(_) => Err(Refused::new(
                "TRADE_SYMBOL_UNKNOWN",
                "use symbols that trade_market lists",
            )),
            None => Ok(()),
        }
    }

    fn market_view(&self, a: MarketArgs) -> Answer {
        self.known(&a.symbols)?;
        let universe = self.universe();
        let count = a.bars.unwrap_or(15).min(120);
        let wanted = |s: &str| a.symbols.is_empty() || a.symbols.iter().any(|w| w == s);
        let stocks: Vec<Value> = (universe.kept.iter())
            .filter(|k| wanted(&k.symbol))
            .take(MAX_SNAPSHOT_SYMBOLS)
            .filter_map(|k| {
                let s = self.market.0.get(&k.symbol)?;
                let i = self.instruments.get(&k.symbol)?;
                let from = s.bars.len().saturating_sub(count);
                let bars: Vec<_> = (s.bars[from..].iter())
                    .map(|b| json!([b.minute_ms, b.open, b.high, b.low, b.close, b.volume]))
                    .collect();
                let days: Vec<_> = (self.market.days(&k.symbol).iter().rev().take(5).rev())
                    .map(|b| {
                        let day = ist(b.minute_ms).map_or(0, |d| d.0);
                        json!([text::iso(day), b.open, b.high, b.low, b.close, b.volume])
                    })
                    .collect();
                Some(json!({
                    "symbol": k.symbol, "ltpPaise": s.last.price_paise, "ltpAtMs": s.last.ts_ms,
                    "ageMs": self.clock.saturating_sub(s.last.ts_ms),
                    "dayOpen": s.open, "dayHigh": s.high, "dayLow": s.low, "dayVolume": s.volume,
                    "tickPaise": i.tick_paise, "lot": i.lot,
                    "lowerCircuit": i.lower_circuit_paise, "upperCircuit": i.upper_circuit_paise,
                    "maxQty": k.max_qty, "bars1m": bars,
                    "dayFiguresFrom": if s.whole_day { "exchange, since the open" } else {
                        "only what Nexus has seen since it started" },
                    "earlierDays": days,
                }))
            })
            .collect();
        let silent = self.instruments.keys();
        let silent: Vec<_> = silent.filter(|s| self.market.last(s).is_none()).collect();
        Ok(json!({
            "paper": true, "source": self.source, "now": text::clock(self.clock), "nowMs": self.clock,
            "phase": self.phase_word(), "universe": universe.status(),
            "deployablePaise": self.deployable(), "stocks": stocks,
            "leftOut": dropped(&universe.dropped), "noTickYet": silent, "badTicks": self.bad_ticks,
            "barFormat": "[minuteMs, open, high, low, close, volume], prices in paise",
        }))
    }

    fn phase_word(&self) -> &'static str {
        if self.day_closed {
            return "day_closed";
        }
        match self.session.phase(self.clock) {
            Phase::Closed => "closed",
            Phase::PreOpen => "pre_open",
            Phase::Entry => "open",
            Phase::ExitOnly => "exits_only",
            Phase::Flatten => "selling_everything",
        }
    }

    fn snapshot(&mut self, a: SnapshotArgs) -> Answer {
        self.known(&a.symbols)?;
        let names: Vec<String> = if a.symbols.is_empty() {
            let kept = self.universe().kept.into_iter().map(|k| k.symbol);
            kept.take(MAX_SNAPSHOT_SYMBOLS).collect()
        } else {
            a.symbols
        };
        let seen = |i: &&Instrument| self.market.last(&i.symbol).is_some();
        let list: Vec<&Instrument> = (names.iter())
            .filter_map(|n| self.instruments.get(n))
            .filter(seen)
            .collect();
        if list.is_empty() {
            return Err(Refused::new(
                "TRADE_NOTHING_TO_FREEZE",
                "no affordable stock has a price yet; no trade is a good answer",
            ));
        }
        let account = [
            ("cash", self.floor.cash()),
            ("deployable", i128::from(self.deployable())),
            ("floor", i128::from(self.floor.policy().floor())),
            ("equity", self.floor.equity()),
        ];
        let snap = self.market.freeze(self.clock, &list, &account)?;
        let digest = snap.digest(sha256);
        let mut fields = Map::new();
        let mut names: Vec<String> = account.map(|(n, _)| format!("ACCOUNT.{n}")).into();
        const FIELDS: [&str; 19] = [
            "prev_close",
            "daily_closes",
            "daily_highs",
            "daily_lows",
            "daily_volumes",
            "ltp",
            "day_open",
            "day_high",
            "day_low",
            "day_volume",
            "tick",
            "lot",
            "lower_circuit",
            "upper_circuit",
            "closes",
            "highs",
            "lows",
            "volumes",
            "ticks",
        ];
        names.extend((list.iter()).flat_map(|i| FIELDS.map(|f| format!("{}.{f}", i.symbol))));
        for name in names {
            if let Some((unit, series, values)) = snap.get(&name) {
                let row = if series {
                    let v: Vec<Value> = values.iter().map(|v| calc_json::number(*v)).collect();
                    json!({"unit": unit.tag(), "series": v})
                } else {
                    json!({"unit": unit.tag(), "value": calc_json::number(values[0])})
                };
                fields.insert(name, row);
            }
        }
        let out = json!({
            "snapshot": hex(&digest), "takenAtMs": self.clock, "takenAt": text::clock(self.clock),
            "validForMs": self.limits.snapshot_max_age_ms, "fields": fields,
        });
        self.snapshots.retain(|s| s.0 != digest);
        while self.snapshots.len() >= MAX_SNAPSHOTS {
            self.snapshots.pop_front();
        }
        self.snapshots.push_back((digest, snap));
        Ok(out)
    }

    fn check(&mut self, a: CheckArgs) -> Answer {
        let ir = calc_json::parse(&a.ir).map_err(|why| Refused::new("MALFORMED_INPUT", why))?;
        let Some(instrument) = self.instruments.get(&ir.symbol) else {
            return Err(Refused::new(
                "TRADE_SYMBOL_UNKNOWN",
                "use a symbol that trade_market lists",
            ));
        };
        let limit = self.limits.redo_limit;
        let tries = self.redo.get(&ir.symbol).copied().unwrap_or(0);
        if tries >= limit {
            return Err(Refused::new(
                "TRADE_REDO_LIMIT",
                "too many wrong tries; this stock is out for this plan",
            ));
        }
        let mine = self.snapshots.iter().find(|s| s.0 == ir.snapshot);
        let Some((digest, snap)) = mine.or(self.snapshots.back()) else {
            return Err(Refused::new(
                "TRADE_NO_SNAPSHOT",
                "call trade_snapshot first",
            ));
        };
        let max_age = self.limits.snapshot_max_age_ms;
        match verify(&ir, snap, instrument, &a.prose, self.clock, max_age, sha256) {
            Ok(cert) => {
                let id = hex(cert.digest());
                let claims: Map<String, Value> = (cert.claims().iter())
                    .map(|(n, v, u)| {
                        let row = json!({"value": calc_json::number(*v), "unit": u.tag()});
                        (n.clone(), row)
                    })
                    .collect();
                let snapshot = *digest;
                if self.certs.len() >= MAX_CERTS {
                    self.certs.clear();
                }
                self.certs.insert(id.clone(), Certified { cert, snapshot });
                Ok(
                    json!({"certified": true, "certificate": id, "symbol": ir.symbol, "claims": claims}),
                )
            }
            Err(diffs) => {
                self.redo.insert(ir.symbol.clone(), tries + 1);
                Ok(json!({
                    "certified": false, "symbol": ir.symbol,
                    "mistakes": calc_json::diffs(&diffs), "triesLeft": limit - tries - 1,
                }))
            }
        }
    }

    // ------------------------------------------------------------ the plan

    fn candidate(&self, a: &CandidateArgs, first: &Digest) -> Result<Candidate, Refused> {
        let unproven = |why: &str| Refused::new("PLAN_CALC_UNVERIFIED", why);
        let held = (self.certs.get(&a.certificate))
            .ok_or_else(|| unproven("no such certificate; pass trade_check first"))?;
        let c = &held.cert;
        if held.snapshot != *first {
            return Err(Refused::new(
                "TRADE_SNAPSHOT_MIXED",
                "all certificates of a plan must use one snapshot",
            ));
        }
        let target = claim(c.claims(), "target")?;
        if a.target_paise.is_some() && a.target_paise != target {
            return Err(unproven("the target is not the checked claim named target"));
        }
        // How far the price may go is part of the calculation, not an opinion.
        let (Some(goal), limit) = (target, c.limit_paise()) else {
            return Err(unproven("the calculation has no claim named target"));
        };
        let move_bps = u128::from(goal.saturating_sub(limit)) * 10_000 / u128::from(limit.max(1));
        let move_bps = u64::try_from(move_bps).unwrap_or(u64::MAX);
        if a.expected_move_bps.is_some_and(|said| said != move_bps) {
            return Err(unproven(&format!(
                "expectedMoveBps does not follow from target and limit, which give {move_bps}; leave it out"
            )));
        }
        let snap = self.snapshots.iter().find(|s| s.0 == held.snapshot);
        let (_, snap) =
            snap.ok_or_else(|| Refused::new("SNAPSHOT_STALE", "that snapshot is gone"))?;
        snap.staleness(self.clock, self.limits.snapshot_max_age_ms)?;
        let price = snap.get(&format!("{}.ltp", c.symbol()));
        let price = price.and_then(|p| u64::try_from(p.2[0]).ok()).unwrap_or(0);
        Ok(Candidate {
            symbol: c.symbol().into(),
            verified_qty: c.qty(),
            limit_paise: c.limit_paise(),
            stop_paise: c.stop_paise(),
            target_paise: target,
            confidence_bps: a.confidence_bps,
            sector: a.sector.clone(),
            certificate: *c.digest(),
            reference_price_paise: price,
            analyst_id: a.analyst.clone(),
            expected_move_bps: move_bps,
        })
    }

    fn propose(&mut self, a: ProposeArgs) -> Answer {
        if let Err(why) = self.can_plan() {
            return Err(Refused::new(why, "a new plan cannot start now"));
        }
        let short = |s: &str| {
            !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| (b' '..=b'~').contains(&b))
        };
        let analysts: std::collections::BTreeSet<&str> =
            a.candidates.iter().map(|c| c.analyst.as_str()).collect();
        if a.candidates.len() > MAX_ITEMS
            || a.vetoes.len() > MAX_ITEMS
            || !(a.candidates.iter()).all(|c| short(&c.analyst) && short(&c.sector))
            || !(a.vetoes.iter()).all(|v| short(&v.symbol) && short(&v.analyst))
        {
            return Err(Refused::new(
                "MALFORMED_INPUT",
                "too many entries, or a name is empty, long or not plain",
            ));
        }
        if analysts.len() > self.limits.max_analysts {
            return Err(Refused::new(
                "TRADE_TOO_MANY_ANALYSTS",
                format!("at most {} analysts", self.limits.max_analysts),
            ));
        }
        let first = (a.candidates.first())
            .and_then(|c| self.certs.get(&c.certificate))
            .map_or([0; 32], |c| c.snapshot);
        let mut candidates = Vec::new();
        for c in &a.candidates {
            candidates.push(self.candidate(c, &first)?);
        }
        let vetoes: Vec<Veto> = (a.vetoes.into_iter())
            .map(|v| Veto {
                symbol: v.symbol,
                analyst_id: v.analyst,
            })
            .collect();
        match self.allocate(&candidates, &vetoes)? {
            Allocation::NoTrade(n) => {
                let back = self.note_no_trade();
                let why = |r: &Refusal| json!({"code": r.code, "why": r.detail});
                let reasons: Vec<Value> = n.reasons.iter().map(why).collect();
                Ok(json!({
                    "decision": "no_trade", "paper": true, "reasons": reasons,
                    "leftOut": dropped(&n.dropped), "withdrawnPlan": back,
                    "next": "This is the final answer for now. Offer the person no plan and no approve command.",
                    "say": "Aaj/abhi koi trade nahi. Paisa surakshit hai, yeh bhi ek achha faisla hai.",
                }))
            }
            Allocation::Plan(p) => self.make_plan(p, &first, a.valid_minutes),
        }
    }

    /// The allocator counts likely costs, the floor worst-case costs. So the
    /// result is tried on a copy of the real book, with less money each time,
    /// until every buy passes together.
    fn allocate(&self, list: &[Candidate], vetoes: &[Veto]) -> Result<Allocation, Refused> {
        let table = &self.table;
        let cost = |c: &Candidate, qty: u64| {
            let value = i128::from(qty) * i128::from(c.limit_paise);
            let both = table.order_charge(Side::Buy, value)?
                + table.order_charge(Side::Sell, value)?
                + i128::from(table.exit_order_fixed_paise);
            u64::try_from(both).map_err(|_| Refusal::new("COST", "out of range"))
        };
        let instruments: Vec<Instrument> = self.instruments.values().cloned().collect();
        let full = self.deployable();
        let mut money = full;
        loop {
            let policy = AllocPolicy {
                deployable_paise: money,
                per_symbol_cap_bps: 7_500,
                per_sector_cap_bps: 10_000,
                risk_per_trade_bps: 500,
                total_risk_bps: 1_000,
                max_positions: self.limits.max_positions,
                min_confidence_bps: 6_000,
                min_reward_to_cost_bps: 15_000,
            };
            let out = allocate(list, vetoes, &instruments, &policy, &cost)?;
            let Allocation::Plan(p) = &out else {
                return Ok(out);
            };
            let mut book = self.floor.clone();
            let fits = p.legs.iter().enumerate().all(|(i, l)| {
                let order = OrderIntent {
                    client_order_id: format!("try-{i}"),
                    symbol: l.symbol.clone(),
                    side: Side::Buy,
                    qty: l.qty,
                    limit_paise: l.limit_paise,
                };
                book.reserve_buy(&order).is_ok()
            });
            if fits {
                return Ok(out);
            }
            money -= (full / 100).max(1).min(money);
        }
    }

    fn make_plan(&mut self, p: AllocPlan, snapshot: &Digest, minutes: Option<u64>) -> Answer {
        let from = self.clock;
        let minutes = minutes.unwrap_or(self.limits.default_valid_minutes);
        if !(1..=360).contains(&minutes) {
            return Err(Refused::new(
                "MALFORMED_INPUT",
                "validMinutes must be 1 to 360",
            ));
        }
        // Buying stops at the last entry time whatever the plan says.
        let mut until = from + minutes * 60_000;
        while self.session.phase(until) != Phase::Entry && until > from + 60_000 {
            until -= 60_000;
        }
        let mut legs = Vec::new();
        for (leg_id, l) in (1u32..).zip(&p.legs) {
            let id = hex(&l.certificate);
            // Limit, stop and quantity come from the certificate or not at all.
            let cert = self.certs.get(&id).map(|c| &c.cert);
            let cert = cert.filter(|c| {
                (c.symbol(), c.limit_paise(), c.stop_paise())
                    == (l.symbol.as_str(), l.limit_paise, l.stop_paise)
                    && (1..=c.qty()).contains(&l.qty)
            });
            let (Some(cert), Some(i)) = (cert, self.instruments.get(&l.symbol)) else {
                return Err(Refused::new(
                    "PLAN_CALC_UNVERIFIED",
                    "a leg has no certificate",
                ));
            };
            legs.push(PlanLeg {
                leg_id,
                symbol: l.symbol.clone(),
                tick: i.tick_paise,
                lot: i.lot,
                lower_circuit: i.lower_circuit_paise,
                upper_circuit: i.upper_circuit_paise,
                qty: l.qty,
                limit: l.limit_paise,
                stop: l.stop_paise,
                target: l.target_paise,
                breakout: claim(cert.claims(), "breakout")?,
                reference: l.reference_price_paise,
                max_distance_bps: MAX_DISTANCE_BPS,
                max_tick_age_ms: MAX_TICK_AGE_MS,
                money: l.money_paise,
                worst_loss_at_stop: l.worst_loss_at_stop_paise,
                certificate: id,
            });
        }
        let left_out = dropped(&p.dropped);
        let core = PlanCore {
            nonce: self.nonce + 1,
            source: self.source.clone(),
            snapshot: hex(snapshot),
            allocation: hex(&Allocation::Plan(p).digest(sha256)),
            floor_policy: plan::policy_digest(self.floor.policy()),
            charges: plan::charges_digest(&self.table),
            session: plan::session_digest(&self.session, &self.cfg),
            valid_from_ms: from,
            valid_until_ms: until,
            legs,
        };
        let plan = Plan::new(core, &self.max_loss_lines(), self.floor.cash());
        // Anything the executor would refuse is refused now, not after approval.
        plan.compile(&self.session, &self.cfg)?;
        self.offer(plan)?;
        self.redo.clear();
        // The person's own window shows the plan too, not only the agent's word.
        if let (Some((plan, _)), Some(line)) = (&self.pending, self.approve_command()) {
            let shown = format!(
                "\n===== NAYA PLAN =====\n{}\nPadh kar theek lage tabhi, doosre terminal mein: {line}",
                plan.text
            );
            self.notes.push(shown);
        }
        let Some((plan, _)) = &self.pending else {
            return Err(Refused::new("INTERNAL_ERROR", "the plan was not kept"));
        };
        Ok(json!({
            "decision": "plan", "paper": true, "code": plan.code(), "text": plan.text,
            "approveCommand": self.approve_command(), "leftOut": left_out,
            "next": "Show the person the text, the code and the approve command, then wait. Only the person can approve. Watch trade_status.",
        }))
    }

    // ------------------------------------------------------------- reading

    fn status_view(&self) -> Value {
        let pending = self.pending.as_ref().map(|(p, _)| {
            json!({
                "code": p.code(), "approveCommand": self.approve_command(),
                "validUntil": text::clock(p.core.valid_until_ms),
                "expired": self.clock >= p.core.valid_until_ms,
                "lastRefusal": self.refused.as_ref().map(|r| &r.1),
            })
        });
        let active = self.active.as_ref().map(|a| {
            let legs: Vec<Value> = (a.plan.core.legs.iter())
                .map(|l| {
                    let (bought, held) = a.program.position(l.leg_id).unwrap_or((0, 0));
                    json!({
                        "symbol": l.symbol, "qty": l.qty, "limitPaise": l.limit, "stopPaise": l.stop,
                        "targetPaise": l.target, "bought": bought, "held": held,
                        "lastReason": self.reasons.get(&l.leg_id),
                    })
                })
                .collect();
            json!({
                "code": a.plan.code(), "finished": a.program.finished(self.clock),
                "buyingAllowed": a.grant.is_some(), "legs": legs,
            })
        });
        let stuck: Vec<String> = self
            .floor
            .not_worth_exit()
            .into_iter()
            .map(|s| s.0)
            .collect();
        json!({
            "paper": true, "source": self.source, "now": text::clock(self.clock), "nowMs": self.clock,
            "phase": self.phase_word(), "maxLoss": self.max_loss_lines(),
            "cashPaise": calc_json::number(self.floor.cash()),
            "equityPaise": calc_json::number(self.floor.equity()),
            "floorPaise": self.floor.policy().floor(),
            "money": format!("{:?}", self.floor.status()).to_lowercase(),
            "killed": self.killed, "engineFailed": self.failed, "held": self.held(),
            "notWorthSelling": stuck, "pendingPlan": pending, "activePlan": active,
        })
    }

    /// Every buy and sale in the order it happened, with its reason.
    fn fills(&self) -> Vec<Value> {
        let orders = self.venue.iter().flat_map(|v| v.orders().values());
        let mut done: Vec<_> = orders.filter(|o| o.cum_qty > 0).collect();
        // A record from before the fill time was kept has the order time.
        let at = |o: &VenueOrder| o.filled_ts_ms.max(o.trigger_ts_ms);
        done.sort_by_key(|o| (at(o), !o.buy));
        done.iter()
            .map(|o| {
                json!({
                    "at": text::clock(at(o)), "atMs": at(o), "symbol": o.symbol,
                    "side": if o.buy { "BUY" } else { "SELL" }, "qty": o.cum_qty,
                    "pricePaise": o.cum_value / o.cum_qty, "limitPaise": o.limit,
                    "why": if o.why.is_empty() { "NOT_RECORDED" } else { &o.why },
                })
            })
            .collect()
    }

    /// Every number of the paper life so far. The word paper stays in it.
    pub fn report(&self) -> Value {
        let trades = |day: Option<u64>| {
            let orders = self.venue.iter().flat_map(|v| v.orders().values());
            let ours = orders.filter(|o| o.buy && o.cum_qty > 0);
            ours.filter(|o| day.is_none() || ist(o.trigger_ts_ms).map(|d| d.0) == day)
                .count()
        };
        let days: Vec<Value> = (self.stats.days.iter())
            .map(|d| {
                json!({
                    "date": text::date(d.day), "source": d.source, "closed": d.closed,
                    "startEquityPaise": d.start_equity, "equityPaise": d.equity,
                    "netAfterChargesPaise": d.equity - d.start_equity,
                    "largestDrawdownPaise": d.max_drawdown,
                    "chargesPaise": d.charges, "squareoffFeesPaise": d.squareoff_fees,
                    "trades": trades(Some(d.day)), "plans": d.plans, "noTradeDecisions": d.no_trades,
                    "priceFloorHeld": d.price_floor_held, "allChargesFloorHeld": d.all_charges_floor_held,
                })
            })
            .collect();
        let f = &self.floor;
        let start = i128::from(self.terms.capital);
        // What the open shares cost; zero when nothing is held.
        let open_cost = start + f.realized() - f.charges_paid() - f.squareoff_paid() - f.cash();
        let sum =
            |g: fn(&super::engine::DayStat) -> u64| self.stats.days.iter().map(g).sum::<u64>();
        let mut decide: Vec<u64> = self.timings.iter().map(|t| t.0).collect();
        let mut both: Vec<u64> = self.timings.iter().map(|t| t.0 + t.1).collect();
        decide.sort_unstable();
        both.sort_unstable();
        json!({
            "paper": true,
            "note": "Yeh PAPER result hai, nakli paisa. Isse asli account ka result saabit nahi hota.",
            "maxLoss": self.max_loss_lines(),
            "overall": {
                "startEquityPaise": self.terms.capital,
                "equityPaise": calc_json::number(f.equity()),
                "netAfterChargesPaise": calc_json::number(f.equity() - start),
                "tradeResultPaise": calc_json::number(f.realized()),
                "openPositionsPaise": calc_json::number(f.equity() - f.cash() - open_cost),
                "chargesPaise": calc_json::number(f.charges_paid()),
                "squareoffFeesPaise": calc_json::number(f.squareoff_paid()),
                "largestDrawdownPaise": self.stats.max_drawdown,
                "trades": trades(None), "plans": sum(|d| d.plans), "noTradeDecisions": sum(|d| d.no_trades),
                "priceFloorHeld": f.price_floor_held(), "allChargesFloorHeld": f.all_charges_floor_held(),
            },
            "days": days,
            "fills": self.fills(),
            "whyWords": WHY_WORDS,
            "tickToPaperOrder": {
                "orders": both.len(),
                "inMemoryNs": {"p50": percentile(&decide, 50), "p99": percentile(&decide, 99)},
                "withRecordOnDiskNs": {"p50": percentile(&both, 50), "p99": percentile(&both, 99)},
            },
        })
    }
}

/// A checked claim that is a price, or nothing if there is no such claim.
fn claim(claims: &[(String, i128, Unit)], name: &str) -> Result<Option<u64>, Refused> {
    let Some((_, v, unit)) = claims.iter().find(|c| c.0 == name) else {
        return Ok(None);
    };
    match (u64::try_from(*v), unit) {
        (Ok(p), Unit::Paise) => Ok(Some(p)),
        _ => Err(Refused::new(
            "PLAN_CALC_UNVERIFIED",
            format!("claim {name} is not a price"),
        )),
    }
}

pub fn goal() -> Value {
    json!({"goal": crate::trade_goal::GOAL, "example": crate::trade_goal::example()})
}

pub fn human_only() -> Refused {
    Refused::new(
        "TRADE_HUMAN_ONLY",
        "only the person can approve a plan, with their own password in their own terminal",
    )
}

pub fn reply(id: Option<Value>, op: &str, answer: Answer) -> Value {
    // Ids are echoed back only when small and simple.
    let id = id.filter(|i| i.is_u64() || i.is_i64() || i.as_str().is_some_and(|s| s.len() <= 128));
    match answer {
        Ok(result) => json!({
            "ok": true, "id": id.unwrap_or(Value::Null), "op": op, "modelCalls": 0, "result": result,
        }),
        Err(r) => {
            let op = Some(op).filter(|o| o.starts_with("trade_") && o.len() <= 32);
            crate::make_error_response(id, op, &r.code, &r.message, r.details)
        }
    }
}
