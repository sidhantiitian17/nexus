//! One trade plan: the numbers from the certificates, the words for the person,
//! and the bounded run that the approval signs.

use super::pending::{self, hex};
use super::text;
use crate::human_approval::sha256;
use crate::tradecore::exec::{self, ExecConfig, Program, ProgramSpec, Trigger};
use crate::tradecore::floor::{ChargeTable, FloorPolicy};
use crate::tradecore::grant::{
    Bound, Caps, Origin, PathRule, RunPlan, StepRequest, StepTemplate, MAX_VALUE,
};
use crate::tradecore::types::{Canon, Digest, Instrument, OrderIntent, Side};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// A reserved name that never resolves: this venue exists only in this process.
const VENUE: &str = "http://nexus-paper-venue.invalid";
const ORDER_PATH: &str = "/orders";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanLeg {
    pub leg_id: u32,
    pub symbol: String,
    pub tick: u64,
    pub lot: u64,
    pub lower_circuit: u64,
    pub upper_circuit: u64,
    pub qty: u64,
    pub limit: u64,
    pub stop: u64,
    pub target: Option<u64>,
    /// Buy at or above this price instead of at or below the limit.
    pub breakout: Option<u64>,
    pub reference: u64,
    pub max_distance_bps: u64,
    pub max_tick_age_ms: u64,
    pub money: u64,
    pub worst_loss_at_stop: u64,
    pub certificate: String,
}

/// Everything the approval binds. Any change gives another fingerprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanCore {
    /// Rises with every plan, so an old approval never fits a new plan.
    pub nonce: u64,
    pub source: String,
    pub snapshot: String,
    pub allocation: String,
    /// Fingerprints of the floor policy, the charge table and the session.
    pub floor_policy: String,
    pub charges: String,
    pub session: String,
    pub valid_from_ms: u64,
    pub valid_until_ms: u64,
    pub legs: Vec<PlanLeg>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Plan {
    pub core: PlanCore,
    /// The trade text the person read.
    pub text: String,
}

/// Same field names and order as the executor's own bodies.
pub fn order_body(o: &OrderIntent) -> String {
    format!(
        "{{\"clientOrderId\":\"{}\",\"symbol\":\"{}\",\"side\":\"{}\",\"qty\":{},\"limitPriceMinor\":{}}}",
        o.client_order_id,
        o.symbol,
        if o.side == Side::Buy { "BUY" } else { "SELL" },
        o.qty,
        o.limit_paise
    )
}

pub fn policy_digest(p: &FloorPolicy) -> String {
    let mut c = Canon::new("nexus.trade-run.policy.v1");
    p.canon(&mut c);
    hex(&sha256(c.as_bytes()))
}

pub fn charges_digest(t: &ChargeTable) -> String {
    let mut c = Canon::new("nexus.trade-run.charges.v1");
    t.canon(&mut c);
    hex(&sha256(c.as_bytes()))
}

pub fn session_digest(s: &exec::session::Session, cfg: &ExecConfig) -> String {
    let text = format!("{s:?} {cfg:?}");
    hex(&sha256(
        Canon::new("nexus.trade-run.session.v1")
            .str(&text)
            .as_bytes(),
    ))
}

impl PlanCore {
    pub fn digest(&self) -> Digest {
        // Fixed field order, so equal text means equal plans.
        let json = serde_json::to_string(self).unwrap_or_default();
        sha256(Canon::new("nexus.trade-plan.v1").str(&json).as_bytes())
    }

    /// Names the run. The nonce inside makes it new for every plan.
    fn run_id(&self) -> String {
        format!("paper-{}", hex(&self.digest()[..8]))
    }

    pub fn spec(&self) -> ProgramSpec {
        ProgramSpec {
            plan_digest: self.digest(),
            valid_from_ms: self.valid_from_ms,
            valid_until_ms: self.valid_until_ms,
            legs: (self.legs.iter())
                .map(|l| exec::Leg {
                    leg_id: l.leg_id,
                    instrument: Instrument {
                        symbol: l.symbol.clone(),
                        tick_paise: l.tick,
                        lot: l.lot,
                        lower_circuit_paise: l.lower_circuit,
                        upper_circuit_paise: l.upper_circuit,
                    },
                    qty: l.qty,
                    reference_paise: l.reference,
                    max_distance_bps: l.max_distance_bps,
                    limit_paise: l.limit,
                    trigger: l
                        .breakout
                        .map_or(Trigger::AtOrBelow(l.limit), Trigger::AtOrAbove),
                    stop_paise: l.stop,
                    target_paise: l.target,
                    max_tick_age_ms: l.max_tick_age_ms,
                })
                .collect(),
        }
    }

    /// The buy order of a leg, with the id the executor gives it.
    pub fn entry(&self, leg: &PlanLeg) -> OrderIntent {
        let plan = hex(&self.digest()[..16]);
        OrderIntent {
            client_order_id: format!("nx{plan}-{:05}-E00001", leg.leg_id),
            symbol: leg.symbol.clone(),
            side: Side::Buy,
            qty: leg.qty,
            limit_paise: leg.limit,
        }
    }

    pub fn money(&self) -> u64 {
        self.legs.iter().map(|l| l.money).sum()
    }

    /// The request that `body` really makes, read back from its bytes.
    pub fn step_request(&self, body: &[u8]) -> Option<StepRequest> {
        let o = exec::parse_order(body)?;
        let leg = self.legs.iter().find(|l| l.symbol == o.symbol)?;
        let side = if o.side == Side::Buy { "BUY" } else { "SELL" };
        let fields = [
            ("clientOrderId", o.client_order_id),
            ("symbol", o.symbol),
            ("side", side.to_string()),
            ("qty", o.qty.to_string()),
            ("limitPriceMinor", o.limit_paise.to_string()),
        ];
        Some(StepRequest {
            step_id: format!("buy-{}", leg.leg_id),
            method: "POST".into(),
            origin: VENUE.into(),
            path: ORDER_PATH.into(),
            fields: fields.map(|(n, v)| (n.to_string(), v)).into(),
            wire_digest: sha256(body),
        })
    }

    /// Words for the person. Every number comes from this plan.
    pub fn trade_text(&self, max_loss: &str, cash: i128) -> String {
        let mut o = String::from(max_loss);
        let _ = writeln!(o, "\nData: {}", self.source);
        let worst: u64 = self.legs.iter().map(|l| l.worst_loss_at_stop).sum();
        let _ = writeln!(
            o,
            "Abhi cash: {}. Is plan mein zyada se zyada {} lagega (charges alag).",
            text::rs(cash),
            text::rs(self.money())
        );
        let _ = writeln!(
            o,
            "Sab stop apne daam par lage toh is plan ka loss {} hoga (charges ke saath).\n\
             Daam achanak gire toh loss isse zyada ho sakta hai, par upar likhi max loss line wahi rahegi.\n",
            text::rs(worst)
        );
        for l in &self.legs {
            let when = match l.breakout {
                Some(at) => format!("jab daam {} ya upar jaaye", text::rs(at)),
                None => format!("jab daam {} ya neeche ho", text::rs(l.limit)),
            };
            let target = l.target.map_or("koi target nahi".to_string(), |t| {
                format!("target {}", text::rs(t))
            });
            let _ = writeln!(
                o,
                "{}. {}: {} share kharidna, {when}, {} se zyada kabhi nahi.\n   \
                 Stop {} (yahan bech denge), {target}.\n   \
                 Paisa lagega {}. Stop par loss {}.",
                l.leg_id,
                l.symbol,
                l.qty,
                text::rs(l.limit),
                text::rs(l.stop),
                text::rs(l.money),
                text::rs(l.worst_loss_at_stop)
            );
        }
        let _ = write!(
            o,
            "\nProgram yeh karega: upar likhi kharid, har ek sirf ek baar; stop, target, rescue ya kill par bechna; \
             15:00 baje sab bech dena.\n\
             Program yeh kabhi nahi karega: udhaar (margin), short, F&O, koi aur share, zyada quantity, \
             stop neeche karna, naya paisa daalna, asli broker ko order bhejna.\n\
             Kharid ka samay: {} se {} tak. Bechna iske baad bhi chalega.\n\
             Plan fingerprint: {}\n\n\
             Exact limits (English):\n",
            text::clock(self.valid_from_ms),
            text::clock(self.valid_until_ms),
            hex(&self.digest())
        );
        o
    }
}

impl Plan {
    pub fn new(core: PlanCore, max_loss: &str, cash: i128) -> Self {
        let text = core.trade_text(max_loss, cash);
        Self { core, text }
    }

    /// The run the signature covers. Selling is not a step in it: getting out
    /// is always allowed and is limited by what is held.
    pub fn run_plan(&self) -> Result<RunPlan, String> {
        let origin = Origin::parse(VENUE).map_err(|r| r.code.to_string())?;
        let core = &self.core;
        let steps = core.legs.iter().map(|l| {
            let entry = core.entry(l);
            let exact = |v: String| Bound::Exact(v);
            StepTemplate {
                step_id: format!("buy-{}", l.leg_id),
                method: "POST".into(),
                origin: origin.clone(),
                path: PathRule::Exact(ORDER_PATH.into()),
                fields: BTreeMap::from([
                    ("clientOrderId".into(), exact(entry.client_order_id.clone())),
                    ("symbol".into(), exact(l.symbol.clone())),
                    ("side".into(), exact("BUY".into())),
                    ("qty".into(), exact(l.qty.to_string())),
                    ("limitPriceMinor".into(), exact(l.limit.to_string())),
                ]),
                fixed_digest: Some(sha256(order_body(&entry).as_bytes())),
                amount_field: Some("limitPriceMinor".into()),
                amount_per_unit: true,
                qty_field: Some("qty".into()),
                max_uses: 1,
            }
        });
        let count = core.legs.len() as u64;
        let plan = RunPlan {
            run_id: core.run_id(),
            title: "Nexus paper trade".into(),
            plan_binding: pending::bind_text(&self.text),
            not_before_ms: core.valid_from_ms,
            expires_at_ms: core.valid_until_ms,
            max_steps: count,
            caps: Caps {
                amount_paise: core.money().min(MAX_VALUE),
                qty: core.legs.iter().map(|l| l.qty).sum(),
                count,
            },
            ordered: false,
            steps: steps.collect(),
        };
        plan.validate()
            .map_err(|r| format!("{}: {}", r.code, r.detail))?;
        Ok(plan)
    }

    /// What the person types: the start of the fingerprint of the whole run,
    /// as the approve command works it out for itself.
    pub fn code(&self) -> String {
        self.run_plan()
            .map_or_else(|_| "invalid".into(), |run| hex(&run.digest(sha256)[..4]))
    }

    /// The saved text must still name the saved numbers.
    pub fn intact(&self) -> bool {
        self.text.contains(&hex(&self.core.digest()))
    }

    pub fn compile(
        &self,
        session: &exec::session::Session,
        cfg: &ExecConfig,
    ) -> Result<Program, String> {
        exec::compile(&self.core.spec(), session, cfg)
            .map_err(|r| format!("{}: {}", r.code, r.detail))
    }
}
