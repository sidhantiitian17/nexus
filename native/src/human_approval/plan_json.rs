//! Strict JSON for a `RunPlan`: unknown, missing or repeated names are
//! refused, and the plan must be valid. Used for browser runs, and as the
//! request format until a caller passes its own [`DecodePending`].

#[cfg(test)]
use super::hex;
use super::unhex32;
use crate::tradecore::grant::{Bound, Caps, Origin, PathRule, RunPlan, StepTemplate};
use crate::tradecore::types::Refusal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A request to approve a whole run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRun {
    pub plan: RunPlan,
    /// Shown first, as facts. A decoder may only put in here what it worked
    /// out itself from data whose digest is `plan.plan_binding`, such as the
    /// largest possible loss of a trade plan.
    pub facts: Vec<String>,
    /// Free text by whoever asks. Shown last and marked as unchecked.
    pub text: String,
}

/// Decodes a request. A parameter, so that the trading side can bring its
/// own format without this module knowing it.
pub type DecodePending = fn(&[u8]) -> Result<PendingRun, Refusal>;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PendingJson {
    plan: PlanJson,
    text: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PlanJson {
    version: u8,
    run_id: String,
    title: String,
    plan_binding: String,
    not_before_ms: u64,
    expires_at_ms: u64,
    max_steps: u64,
    caps: CapsJson,
    ordered: bool,
    steps: Vec<StepJson>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CapsJson {
    amount_paise: u64,
    qty: u64,
    count: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StepJson {
    step_id: String,
    method: String,
    origin: String,
    path: PathJson,
    /// A list and not a map, because a repeated name in a JSON map would be
    /// dropped without a word.
    fields: Vec<FieldJson>,
    #[serde(default)]
    fixed_digest: Option<String>,
    #[serde(default)]
    amount_field: Option<String>,
    #[serde(default)]
    amount_per_unit: bool,
    #[serde(default)]
    qty_field: Option<String>,
    max_uses: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
enum PathJson {
    Exact(String),
    #[serde(rename_all = "camelCase")]
    Under {
        prefix: String,
        max_segments: u8,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FieldJson {
    name: String,
    bound: BoundJson,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
enum BoundJson {
    Exact(String),
    IntRange { min: u64, max: u64 },
    OneOf(Vec<String>),
}

fn bad(detail: impl Into<String>) -> Refusal {
    Refusal::new("HUMAN_PENDING_INVALID", detail)
}

impl StepJson {
    fn read(self) -> Result<StepTemplate, Refusal> {
        let mut fields = BTreeMap::new();
        for FieldJson { name, bound } in self.fields {
            let bound = match bound {
                BoundJson::Exact(v) => Bound::Exact(v),
                BoundJson::IntRange { min, max } => Bound::IntRange { min, max },
                BoundJson::OneOf(vs) => Bound::OneOf(vs),
            };
            if fields.insert(name, bound).is_some() {
                return Err(bad("repeated field name"));
            }
        }
        Ok(StepTemplate {
            step_id: self.step_id,
            method: self.method,
            origin: Origin::parse(&self.origin)?,
            path: match self.path {
                PathJson::Exact(p) => PathRule::Exact(p),
                PathJson::Under {
                    prefix,
                    max_segments,
                } => PathRule::Under {
                    prefix,
                    max_segments,
                },
            },
            fields,
            fixed_digest: match self.fixed_digest {
                None => None,
                Some(d) => Some(unhex32(&d).ok_or_else(|| bad("bad fixedDigest"))?),
            },
            amount_field: self.amount_field,
            amount_per_unit: self.amount_per_unit,
            qty_field: self.qty_field,
            max_uses: self.max_uses,
        })
    }

    #[cfg(test)]
    fn of(s: &StepTemplate) -> Self {
        Self {
            step_id: s.step_id.clone(),
            method: s.method.clone(),
            origin: s.origin.text(),
            path: match &s.path {
                PathRule::Exact(p) => PathJson::Exact(p.clone()),
                PathRule::Under {
                    prefix,
                    max_segments,
                } => PathJson::Under {
                    prefix: prefix.clone(),
                    max_segments: *max_segments,
                },
            },
            fields: s
                .fields
                .iter()
                .map(|(name, bound)| FieldJson {
                    name: name.clone(),
                    bound: match bound {
                        Bound::Exact(v) => BoundJson::Exact(v.clone()),
                        Bound::IntRange { min, max } => BoundJson::IntRange {
                            min: *min,
                            max: *max,
                        },
                        Bound::OneOf(vs) => BoundJson::OneOf(vs.clone()),
                    },
                })
                .collect(),
            fixed_digest: s.fixed_digest.map(|d| hex(&d)),
            amount_field: s.amount_field.clone(),
            amount_per_unit: s.amount_per_unit,
            qty_field: s.qty_field.clone(),
            max_uses: s.max_uses,
        }
    }
}

#[cfg(test)]
pub fn encode(plan: &RunPlan, text: &str) -> Result<Vec<u8>, Refusal> {
    plan.validate()?;
    let json = PendingJson {
        plan: PlanJson {
            version: 1,
            run_id: plan.run_id.clone(),
            title: plan.title.clone(),
            plan_binding: hex(&plan.plan_binding),
            not_before_ms: plan.not_before_ms,
            expires_at_ms: plan.expires_at_ms,
            max_steps: plan.max_steps,
            caps: CapsJson {
                amount_paise: plan.caps.amount_paise,
                qty: plan.caps.qty,
                count: plan.caps.count,
            },
            ordered: plan.ordered,
            steps: plan.steps.iter().map(StepJson::of).collect(),
        },
        text: text.into(),
    };
    serde_json::to_vec_pretty(&json).map_err(|e| bad(e.to_string()))
}

pub fn decode(bytes: &[u8]) -> Result<PendingRun, Refusal> {
    let PendingJson { plan: p, text } =
        serde_json::from_slice(bytes).map_err(|e| bad(e.to_string()))?;
    if p.version != 1 {
        return Err(bad("unknown version"));
    }
    let plan = RunPlan {
        run_id: p.run_id,
        title: p.title,
        plan_binding: unhex32(&p.plan_binding).ok_or_else(|| bad("bad planBinding"))?,
        not_before_ms: p.not_before_ms,
        expires_at_ms: p.expires_at_ms,
        max_steps: p.max_steps,
        caps: Caps {
            amount_paise: p.caps.amount_paise,
            qty: p.caps.qty,
            count: p.caps.count,
        },
        ordered: p.ordered,
        steps: p
            .steps
            .into_iter()
            .map(StepJson::read)
            .collect::<Result<_, _>>()?,
    };
    plan.validate()?;
    Ok(PendingRun {
        plan,
        facts: Vec::new(),
        text,
    })
}
