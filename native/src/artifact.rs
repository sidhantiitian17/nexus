// Portable artifacts contain validated, non-secret recipes. Raw opcodes are never trusted.
use crate::{engine::Engine, make_error_response, program, workflow};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::atomic::AtomicBool};

#[derive(Default)]
pub struct Store {
    plans: BTreeMap<String, Vec<workflow::Instr>>,
    subscriptions: BTreeMap<String, Event>,
}
#[derive(Deserialize, Clone)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
enum Event {
    Text {
        target: String,
        text: String,
        ms: u64,
    },
    Mutation {
        target: String,
        ms: u64,
    },
    Deadline {
        #[serde(rename = "afterUs")]
        after: u64,
    },
    Health {},
    Completed {},
}
impl Event {
    fn valid(&self) -> bool {
        match self {
            Event::Text { target, text, ms } => {
                crate::protection::id(target)
                    && !text.is_empty()
                    && text.len() <= 512
                    && (10..=5000).contains(ms)
            }
            Event::Mutation { target, ms } => {
                crate::protection::id(target) && (10..=5000).contains(ms)
            }
            Event::Deadline { after } => *after <= 5_000_000,
            _ => true,
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Recipe {
    version: u32,
    #[serde(default)]
    bindings: BTreeMap<String, Value>,
    steps: Vec<Value>,
}
fn scalar(v: &Value) -> bool {
    v.is_boolean() || v.is_i64() || v.as_str().is_some_and(|s| s.len() <= 4096)
}
fn resolve(
    v: &mut Value,
    vars: &BTreeMap<String, Value>,
    depth: usize,
    budget: &mut usize,
) -> Option<()> {
    if depth > 20 {
        return None;
    }
    match v {
        Value::Object(o) if o.contains_key("var") => {
            if o.len() != 1 {
                return None;
            }
            let x = vars.get(o["var"].as_str()?)?;
            *budget = budget.checked_sub(x.as_str().map_or(8, str::len))?;
            *v = x.clone()
        }
        Value::Object(o) => {
            for (k, x) in o {
                if matches!(k.as_str(), "op" | "target") && !x.is_string() {
                    return None;
                }
                resolve(x, vars, depth + 1, budget)?;
            }
        }
        Value::Array(a) => {
            for x in a {
                resolve(x, vars, depth + 1, budget)?
            }
        }
        _ => {}
    }
    Some(())
}
fn lower(steps: Vec<Value>, depth: usize) -> Option<Vec<Value>> {
    if depth > 6 {
        return None;
    }
    let mut out = vec![];
    for mut step in steps {
        match step["op"].as_str()? {
            "choose" => {
                let obj = step.as_object()?;
                if obj.len() != 4 {
                    return None;
                }
                let flag = obj.get("condition")?.as_bool()?;
                let left = lower(obj.get("then")?.as_array()?.clone(), depth + 1)?;
                let right = lower(obj.get("otherwise")?.as_array()?.clone(), depth + 1)?;
                out.extend(if flag { left } else { right });
            }
            _ => {
                for key in ["then", "otherwise", "steps"] {
                    if let Some(val) = step.get_mut(key) {
                        *val = Value::Array(lower(val.take().as_array()?.clone(), depth + 1)?);
                    }
                }
                out.push(step)
            }
        }
        if out.len() > 128 {
            return None;
        }
    }
    Some(out)
}
fn digest(raw: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, raw)
        .as_ref()
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}
fn prepare(engine: &Engine, recipe: &Value) -> Option<(String, Vec<workflow::Instr>)> {
    let bytes = serde_json::to_vec(recipe).ok()?;
    if bytes.len() > 65536 {
        return None;
    }
    let mut r: Recipe = serde_json::from_value(recipe.clone()).ok()?;
    if r.version != 1 || r.bindings.len() > 32 || !r.bindings.values().all(scalar) {
        return None;
    }
    let mut budget = 65536;
    for v in &mut r.steps {
        resolve(v, &r.bindings, 0, &mut budget)?
    }
    let steps = lower(r.steps, 0)?;
    let code = workflow::prepare(engine, &Value::Array(steps))?;
    Some((digest(&bytes), code))
}
fn fail(cmd: &Value, reason: &'static str) -> Value {
    make_error_response(
        cmd.get("id").cloned(),
        cmd["op"].as_str(),
        reason,
        "Artifact operation stopped",
        None,
    )
}
pub fn command(engine: &mut Engine, cmd: &Value, stop: &AtomicBool) -> Value {
    let invalid = || fail(cmd, "INVALID_ARTIFACT");
    let op = cmd["op"].as_str().unwrap_or("");
    let exact = |fields: &[&str]| {
        cmd.as_object().is_some_and(|o| {
            o.keys()
                .all(|k| matches!(k.as_str(), "op" | "id") || fields.contains(&k.as_str()))
        })
    };
    let success = |r: Value| json!({"op":op,"id":cmd["id"],"ok":true,"result":r,"modelCalls":0});
    if op == "compile" {
        if !exact(&["recipe", "digest"]) {
            return invalid();
        }
        let Some((key, code)) = prepare(engine, &cmd["recipe"]) else {
            return invalid();
        };
        if cmd.get("digest").is_some_and(|v| v != &key) {
            return invalid();
        }
        let plans = &mut engine.store.plans;
        if plans.len() >= 16 && !plans.contains_key(&key) {
            return fail(cmd, "STORE_FULL");
        }
        let count = code.len();
        plans.insert(key.clone(), code);
        return success(json!({"digest":key,"instructions":count,"version":1}));
    }
    let Some(key) = cmd["digest"].as_str() else {
        return invalid();
    };
    if !engine.store.plans.contains_key(key) {
        return invalid();
    }
    if op == "subscribe" && exact(&["digest", "event"]) {
        let Ok(ev) = serde_json::from_value::<Event>(cmd["event"].clone()) else {
            return invalid();
        };
        if !ev.valid() || matches!(ev, Event::Health {}) && engine.fixture_api.is_none() {
            return invalid();
        }
        engine.store.subscriptions.insert(key.to_owned(), ev);
        return success(json!({"armed":true}));
    }
    if !exact(&["digest"]) {
        return invalid();
    }
    match op {
        "forget" => {
            engine.store.plans.remove(key);
            engine.store.subscriptions.remove(key);
            success(json!({"removed":true}))
        }
        "unsubscribe" => {
            success(json!({"removed":engine.store.subscriptions.remove(key).is_some()}))
        }
        "listen" => {
            let Some(ev) = engine.store.subscriptions.get(key).cloned() else {
                return invalid();
            };
            let wait = match ev {
                Event::Text { target, text, ms } => {
                    json!({"op":"wait","event":"text","target":target,"text":text,"timeoutMs":ms})
                }
                Event::Mutation { target, ms } => {
                    json!({"op":"wait","event":"dom_change","target":target,"timeoutMs":ms})
                }
                Event::Deadline { after } => {
                    if !program::scheduled(
                        program::mono_ns() + after * 1000,
                        stop,
                        engine.precision,
                    ) {
                        return fail(cmd, "INTERRUPTED");
                    }
                    Value::Null
                }
                _ => return invalid(),
            };
            if !wait.is_null() && engine.execute(&wait)["ok"] != true {
                return fail(cmd, "EVENT_MISSED");
            }
            execute(engine, cmd, key, stop)
        }
        "invoke" => execute(engine, cmd, key, stop),
        _ => invalid(),
    }
}
fn execute(engine: &mut Engine, cmd: &Value, key: &str, stop: &AtomicBool) -> Value {
    let code = engine.store.plans[key].clone();
    engine.paused = None;
    workflow::execute(engine, cmd, stop, code, 0, program::mono_ns())
}
// Only top-level successful commands emit events. Reactions cannot recurse.
pub fn emit(engine: &mut Engine, cmd: &Value, mut result: Value, stop: &AtomicBool) -> Value {
    if result["ok"] != true
        || engine.store.subscriptions.is_empty()
        || result["result"]["paused"] == true
    {
        return result;
    }
    let keys: Vec<_> = engine
        .store
        .subscriptions
        .iter()
        .filter(|(_, ev)| match ev {
            Event::Health {} => cmd["op"] == "api" && result["result"]["healthy"] == true,
            Event::Completed {} => {
                matches!(cmd["op"].as_str(), Some("workflow" | "resume" | "invoke"))
            }
            _ => false,
        })
        .map(|(k, _)| k.clone())
        .collect();
    let mut records = vec![];
    for key in keys {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        let response = execute(engine, cmd, &key, stop);
        let ok = response["ok"] == true;
        records.push(json!({"digest":key,"ok":ok,"code":response["error"]["code"]}));
        if !ok || response["result"]["paused"] == true {
            break;
        }
    }
    if !records.is_empty() {
        result["reactions"] = Value::Array(records)
    }
    result
}
