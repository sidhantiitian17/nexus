//! The file a person approves: one bounded run, and the words that describe it.
//!
//! Any program of the same user can write this file, so nothing in it is
//! trusted. The signature covers the `RunPlan`, and its `plan_binding` is the
//! hash of the trade text. So every word shown is either generated from the
//! signed plan or hashed into it, and changed words make `decode` refuse.

use crate::human_approval::sha256;
use crate::tradecore::grant::{Bound, Caps, Origin, PathRule, RunPlan, StepTemplate};
use crate::tradecore::types::{Canon, Digest};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const FORMAT: &str = "nexus-pending-plan-v1";
pub const MAX_BYTES: usize = 256 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FileJson {
    format: String,
    plan: PlanJson,
    human_text: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PlanJson {
    run_id: String,
    title: String,
    plan_binding: String,
    not_before_ms: u64,
    expires_at_ms: u64,
    max_steps: u64,
    cap_amount_paise: u64,
    cap_qty: u64,
    cap_count: u64,
    ordered: bool,
    steps: Vec<StepJson>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StepJson {
    step_id: String,
    method: String,
    origin: String,
    path: PathJson,
    /// A list, not an object: a repeated name must not disappear in parsing.
    fields: Vec<(String, BoundJson)>,
    fixed_digest: Option<String>,
    amount_field: Option<String>,
    amount_per_unit: bool,
    qty_field: Option<String>,
    max_uses: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
enum PathJson {
    Exact(String),
    Under { prefix: String, segments: u8 },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
enum BoundJson {
    Exact(String),
    Range { min: u64, max: u64 },
    OneOf(Vec<String>),
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Lowercase hex of any even length.
pub fn unhex(s: &str) -> Option<Vec<u8>> {
    let nibble = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    if !s.len().is_multiple_of(2) {
        return None;
    }
    s.as_bytes()
        .chunks(2)
        .map(|p| Some(nibble(p[0])? << 4 | nibble(p[1])?))
        .collect()
}

pub fn undigest(s: &str) -> Option<Digest> {
    unhex(s)?.try_into().ok()
}

/// Goes into `RunPlan::plan_binding`: ties the trade text to the signature.
pub fn bind_text(trade_text: &str) -> Digest {
    sha256(
        Canon::new("nexus.trade-run.text.v1")
            .str(trade_text)
            .as_bytes(),
    )
}

/// What the person reads: the trade first, then the exact limits of the run.
pub fn full_text(plan: &RunPlan, trade_text: &str) -> Result<String, String> {
    let run = plan.human_text().map_err(|r| r.code.to_string())?;
    Ok(format!("{trade_text}{run}"))
}

/// Canonical file text. `human_text` is the output of [`full_text`].
pub fn encode(plan: &RunPlan, human_text: &str) -> String {
    let steps = plan.steps.iter().map(|s| StepJson {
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
                segments: *max_segments,
            },
        },
        fields: (s.fields.iter())
            .map(|(name, b)| {
                let bound = match b {
                    Bound::Exact(v) => BoundJson::Exact(v.clone()),
                    Bound::IntRange { min, max } => BoundJson::Range {
                        min: *min,
                        max: *max,
                    },
                    Bound::OneOf(v) => BoundJson::OneOf(v.clone()),
                };
                (name.clone(), bound)
            })
            .collect(),
        fixed_digest: s.fixed_digest.map(|d| hex(&d)),
        amount_field: s.amount_field.clone(),
        amount_per_unit: s.amount_per_unit,
        qty_field: s.qty_field.clone(),
        max_uses: s.max_uses,
    });
    let file = FileJson {
        format: FORMAT.into(),
        plan: PlanJson {
            run_id: plan.run_id.clone(),
            title: plan.title.clone(),
            plan_binding: hex(&plan.plan_binding),
            not_before_ms: plan.not_before_ms,
            expires_at_ms: plan.expires_at_ms,
            max_steps: plan.max_steps,
            cap_amount_paise: plan.caps.amount_paise,
            cap_qty: plan.caps.qty,
            cap_count: plan.caps.count,
            ordered: plan.ordered,
            steps: steps.collect(),
        },
        human_text: human_text.into(),
    };
    // Strings and whole numbers only, which always serialize.
    let mut text = serde_json::to_string_pretty(&file).unwrap_or_default();
    text.push('\n');
    text
}

/// Rebuilds the exact plan and the text to show. Refuses anything that
/// `encode` would not have written byte for byte.
pub fn decode(raw: &str) -> Result<(RunPlan, String), String> {
    let (plan, trade_text) = decode_parts(raw)?;
    let text = full_text(&plan, &trade_text)?;
    Ok((plan, text))
}

/// Like [`decode`], but only the trade text, for a screen that prints the
/// plan's own limits itself. The words are checked against `plan_binding`.
pub fn decode_parts(raw: &str) -> Result<(RunPlan, String), String> {
    let bad = |why: &str| format!("TRADE_PLAN_FILE_INVALID: {why}");
    if raw.len() > MAX_BYTES {
        return Err(bad("too large"));
    }
    let file: FileJson = serde_json::from_str(raw).map_err(|_| bad("not a pending plan"))?;
    if file.format != FORMAT {
        return Err(bad("unknown format"));
    }
    let digest = |s: &str| undigest(s).ok_or_else(|| bad("bad fingerprint"));
    let p = file.plan;
    let mut steps = Vec::with_capacity(p.steps.len());
    for s in p.steps {
        let mut fields = BTreeMap::new();
        for (name, b) in s.fields {
            let bound = match b {
                BoundJson::Exact(v) => Bound::Exact(v),
                BoundJson::Range { min, max } => Bound::IntRange { min, max },
                BoundJson::OneOf(v) => Bound::OneOf(v),
            };
            if fields.insert(name, bound).is_some() {
                return Err(bad("a field is listed twice"));
            }
        }
        steps.push(StepTemplate {
            step_id: s.step_id,
            method: s.method,
            origin: Origin::parse(&s.origin).map_err(|r| bad(r.code))?,
            path: match s.path {
                PathJson::Exact(p) => PathRule::Exact(p),
                PathJson::Under { prefix, segments } => PathRule::Under {
                    prefix,
                    max_segments: segments,
                },
            },
            fields,
            fixed_digest: s.fixed_digest.as_deref().map(digest).transpose()?,
            amount_field: s.amount_field,
            amount_per_unit: s.amount_per_unit,
            qty_field: s.qty_field,
            max_uses: s.max_uses,
        });
    }
    let plan = RunPlan {
        run_id: p.run_id,
        title: p.title,
        plan_binding: digest(&p.plan_binding)?,
        not_before_ms: p.not_before_ms,
        expires_at_ms: p.expires_at_ms,
        max_steps: p.max_steps,
        caps: Caps {
            amount_paise: p.cap_amount_paise,
            qty: p.cap_qty,
            count: p.cap_count,
        },
        ordered: p.ordered,
        steps,
    };
    let run_text = plan.human_text().map_err(|r| bad(&r.detail))?;
    // A control character could hide or repaint lines in the terminal.
    if !(file.human_text.bytes()).all(|b| b == b'\n' || (b' '..=b'~').contains(&b)) {
        return Err(bad("the text holds characters that are not plain"));
    }
    let trade_text = (file.human_text.strip_suffix(run_text.as_str()))
        .ok_or_else(|| bad("the text does not describe this plan"))?;
    if bind_text(trade_text) != plan.plan_binding {
        return Err(bad("the trade text was changed"));
    }
    if encode(&plan, &file.human_text) != raw {
        return Err(bad("not in canonical form"));
    }
    let trade_text = trade_text.to_string();
    Ok((plan, trade_text))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A valid plan bound to `trade_text`; other modules may use it in tests.
    pub fn sample_plan(run_id: &str, trade_text: &str) -> RunPlan {
        let text = |s: &str| Bound::Exact(s.into());
        RunPlan {
            run_id: run_id.into(),
            title: "Nexus paper trade".into(),
            plan_binding: bind_text(trade_text),
            not_before_ms: 1_000,
            expires_at_ms: 61_000,
            max_steps: 1,
            caps: Caps {
                amount_paise: 5_000,
                qty: 1,
                count: 1,
            },
            ordered: false,
            steps: vec![StepTemplate {
                step_id: "buy-1".into(),
                method: "POST".into(),
                origin: Origin::parse("http://paper-venue.invalid").unwrap(),
                path: PathRule::Exact("/orders".into()),
                fields: BTreeMap::from([
                    ("symbol".into(), text("SYN001")),
                    ("side".into(), Bound::OneOf(vec!["BUY".into()])),
                    ("qty".into(), Bound::IntRange { min: 1, max: 1 }),
                    ("limitPriceMinor".into(), text("5000")),
                ]),
                fixed_digest: Some([7; 32]),
                amount_field: Some("limitPriceMinor".into()),
                amount_per_unit: true,
                qty_field: Some("qty".into()),
                max_uses: 1,
            }],
        }
    }

    const TEXT: &str = "Max loss Rs 80.00.\n\n";

    fn file() -> (RunPlan, String, String) {
        let plan = sample_plan("paper-1", TEXT);
        let text = full_text(&plan, TEXT).unwrap();
        let raw = encode(&plan, &text);
        (plan, text, raw)
    }

    #[test]
    fn a_plan_file_reads_back_exactly() {
        let (plan, text, raw) = file();
        assert_eq!(decode(&raw).unwrap(), (plan, text));
    }

    #[test]
    fn a_changed_word_or_number_is_refused() {
        let (_, _, raw) = file();
        for (from, to) in [
            ("Max loss Rs 80.00", "Max loss Rs 10.00"),
            ("Max loss Rs 80.00.\\n\\n", ""),
            ("At most Rs 50.00", "At most Rs 5.00"),
            ("\"capQty\": 1", "\"capQty\": 9"),
            ("\"capQty\": 1", "\"capQty\": 1, \"extra\": 1"),
            ("\"capQty\": 1", "\"capQty\":  1"),
            ("Max loss", "Max\\u001b[2Kloss"),
            ("nexus-pending-plan-v1", "nexus-pending-plan-v2"),
        ] {
            assert!(raw.contains(from), "{from}");
            let changed = raw.replacen(from, to, 1);
            let err = decode(&changed).unwrap_err();
            assert!(err.starts_with("TRADE_PLAN_FILE_INVALID"), "{to}: {err}");
        }
        assert!(decode("").is_err() && decode(&"x".repeat(MAX_BYTES + 1)).is_err());
    }
}
