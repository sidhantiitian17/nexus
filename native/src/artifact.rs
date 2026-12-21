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

// ---- agent14 (Mission Dream lane 14): artifact tests ----
// Appended verbatim to artifact.rs by the lane patch. Browser-free:
// compile/store/subscribe/forget/emit-noop contracts only. Artifact
// state is an in-memory BTreeMap keyed by content digest; there is no
// filesystem path anywhere in this module, so the traversal cases
// assert that path-shaped digests/targets are inert invalid keys.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Engine;
    use serde_json::{json, Value};
    use std::sync::atomic::AtomicBool;

    fn stop() -> AtomicBool {
        AtomicBool::new(false)
    }

    fn recipe(steps: Value) -> Value {
        json!({"version": 1, "steps": steps})
    }

    fn compile(engine: &mut Engine, recipe: Value) -> Value {
        command(
            engine,
            &json!({"id": 1, "op": "compile", "recipe": recipe}),
            &stop(),
        )
    }

    fn compile_ok(engine: &mut Engine, recipe: Value) -> (String, u64) {
        let r = compile(engine, recipe);
        assert_eq!(r["ok"], true, "compile must succeed: {r}");
        assert_eq!(r["modelCalls"], 0);
        assert_eq!(r["result"]["version"], 1);
        (
            r["result"]["digest"].as_str().unwrap().to_string(),
            r["result"]["instructions"].as_u64().unwrap(),
        )
    }

    fn observe_recipe() -> Value {
        recipe(json!([{"op": "observe"}]))
    }

    #[test]
    fn compile_valid_recipe_digest_shape_and_known_vector() {
        let mut engine = Engine::new();
        let (digest, instructions) = compile_ok(&mut engine, observe_recipe());
        assert_eq!(instructions, 1);
        assert_eq!(digest.len(), 64);
        assert!(digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        // SHA-256 of the canonical bytes {"steps":[{"op":"observe"}],"version":1}
        assert_eq!(
            digest,
            "64d5a7261d3a9f71c43c7d5beaf4d044f438deec945948be1c55b3de9eb32f03"
        );
        assert_eq!(engine.store.plans.len(), 1);
        assert!(engine.store.plans.contains_key(&digest));
    }

    #[test]
    fn digest_function_known_vectors() {
        assert_eq!(
            digest(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            digest(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn compile_is_deterministic_across_engines_and_key_order() {
        let a: Value = serde_json::from_str(
            r##"{"version":1,"bindings":{"who":"Ada","n":3},
                "steps":[{"op":"repeat","count":{"var":"n"},
                          "steps":[{"op":"assert","target":"#s","equals":{"var":"who"}}]}]}"##,
        )
        .unwrap();
        // Same recipe, every object written in a different key order.
        let b: Value = serde_json::from_str(
            r##"{ "steps" : [ { "steps" : [ { "equals" : {"var":"who"},
                        "target" : "#s", "op" : "assert" } ],
                        "count" : {"var":"n"}, "op" : "repeat" } ],
                 "bindings" : {"n":3,"who":"Ada"}, "version" : 1 }"##,
        )
        .unwrap();
        let mut e1 = Engine::new();
        let mut e2 = Engine::new();
        let r1 = compile(&mut e1, a);
        let r2 = compile(&mut e2, b);
        assert_eq!(r1["ok"], true, "{r1}");
        assert_eq!(r1, r2, "compile output must be byte-identical");
        assert_eq!(r1["result"]["instructions"], 3);
        // Recompiling in the same engine returns the identical result.
        let again = compile(
            &mut e1,
            serde_json::from_str(
                r##"{"version":1,"bindings":{"who":"Ada","n":3},
                    "steps":[{"op":"repeat","count":{"var":"n"},
                              "steps":[{"op":"assert","target":"#s","equals":{"var":"who"}}]}]}"##,
            )
            .unwrap(),
        );
        assert_eq!(again, r1);
        assert_eq!(e1.store.plans.len(), 1);
    }

    #[test]
    fn explicit_empty_bindings_change_digest_not_instructions() {
        let mut e1 = Engine::new();
        let mut e2 = Engine::new();
        let (d1, i1) = compile_ok(&mut e1, observe_recipe());
        let (d2, i2) = compile_ok(
            &mut e2,
            json!({"version": 1, "bindings": {}, "steps": [{"op": "observe"}]}),
        );
        assert_eq!(i1, i2);
        assert_ne!(d1, d2, "digest covers the recipe as supplied");
        assert_eq!(
            d2,
            "4185f563a5e026703667a42f21cd1e9286012bd3192b79b2e590756f6045b136"
        );
    }

    #[test]
    fn invalid_recipe_shapes_are_rejected() {
        let cases = [
            json!(null),
            json!([]),
            json!({"steps": [{"op": "observe"}]}),
            json!({"version": 1}),
            json!({"version": 0, "steps": [{"op": "observe"}]}),
            json!({"version": 2, "steps": [{"op": "observe"}]}),
            json!({"version": "1", "steps": [{"op": "observe"}]}),
            json!({"version": 1, "steps": []}),
            json!({"version": 1, "steps": {}}),
            json!({"version": 1, "steps": [{"op": "observe"}], "extra": true}),
            json!({"version": 1, "bindings": [], "steps": [{"op": "observe"}]}),
            json!({"version": 1, "steps": [{"op": "nope"}]}),
            json!({"version": 1, "steps": [{"op": "click", "target": "#go"}]}),
            json!({"version": 1, "steps": [{"op": "fill", "target": "#n", "value": "x"}]}),
            json!({"version": 1, "steps": [{"op": "health"}]}),
            json!({"version": 1, "steps": [42]}),
            json!({"version": 1, "steps": [{"target": "#s"}]}),
        ];
        for (i, bad) in cases.iter().enumerate() {
            let mut engine = Engine::new();
            let r = compile(&mut engine, bad.clone());
            assert_eq!(r["ok"], false, "case {i} must fail: {bad}");
            assert_eq!(r["error"]["code"], "INVALID_ARTIFACT", "case {i}");
            assert_eq!(engine.store.plans.len(), 0, "case {i} stored a plan");
        }
    }

    #[test]
    fn binding_scalar_rules_and_count_cap() {
        // 32 bindings compile; 33 do not.
        let mk = |n: usize| {
            let bindings: serde_json::Map<String, Value> =
                (0..n).map(|i| (format!("k{i}"), json!(i))).collect();
            json!({"version": 1, "bindings": bindings, "steps": [{"op": "observe"}]})
        };
        let mut engine = Engine::new();
        assert_eq!(compile(&mut engine, mk(32))["ok"], true);
        let mut engine = Engine::new();
        assert_eq!(compile(&mut engine, mk(33))["ok"], false);
        // Scalar values: bool / i64 / short string only.
        for good in [json!(true), json!(-7), json!(0), json!("x".repeat(4096))] {
            let mut engine = Engine::new();
            let r = compile(
                &mut engine,
                json!({"version":1,"bindings":{"v":good},"steps":[{"op":"observe"}]}),
            );
            assert_eq!(r["ok"], true, "binding must compile: {r}");
        }
        for bad in [
            json!(null),
            json!(1.5),
            json!([]),
            json!({}),
            json!("x".repeat(4097)),
            json!(u64::MAX),
        ] {
            let mut engine = Engine::new();
            let r = compile(
                &mut engine,
                json!({"version":1,"bindings":{"v":bad},"steps":[{"op":"observe"}]}),
            );
            assert_eq!(r["ok"], false, "binding must be rejected");
            assert_eq!(engine.store.plans.len(), 0);
        }
    }

    #[test]
    fn recipe_byte_cap_is_enforced() {
        let mut engine = Engine::new();
        let big = recipe(json!([{"op":"assert","target":"#s","equals":"x".repeat(66_000)}]));
        let r = compile(&mut engine, big);
        assert_eq!(r["ok"], false);
        assert_eq!(r["error"]["code"], "INVALID_ARTIFACT");
        assert_eq!(engine.store.plans.len(), 0);
    }

    #[test]
    fn var_substitution_valid_paths() {
        let mut engine = Engine::new();
        // String into assert.equals and wait.text, i64 into repeat.count,
        // bool into choose.condition.
        let (digest, instructions) = compile_ok(
            &mut engine,
            json!({"version":1,
            "bindings":{"want":"Ready","n":2,"flag":true},
            "steps":[
              {"op":"assert","target":"#s","equals":{"var":"want"}},
              {"op":"wait","target":"#s","text":{"var":"want"},"ms":100},
              {"op":"repeat","count":{"var":"n"},"steps":[{"op":"observe"}]},
              {"op":"choose","condition":{"var":"flag"},
               "then":[{"op":"observe"},{"op":"observe"}],
               "otherwise":[{"op":"observe"}]}
            ]}),
        );
        assert_eq!(instructions, 1 + 1 + 2 + 2);
        assert_eq!(digest.len(), 64);
        // flag=false selects the otherwise branch.
        let mut engine = Engine::new();
        let (_, instructions) = compile_ok(
            &mut engine,
            json!({"version":1,"bindings":{"flag":false},
                   "steps":[{"op":"choose","condition":{"var":"flag"},
                             "then":[{"op":"observe"},{"op":"observe"}],
                             "otherwise":[{"op":"observe"}]}]}),
        );
        assert_eq!(instructions, 1);
    }

    #[test]
    fn var_substitution_invalid_paths() {
        let cases = [
            // Unknown var.
            json!({"version":1,"steps":[{"op":"assert","target":"#s","equals":{"var":"nope"}}]}),
            // var object with an extra key.
            json!({"version":1,"bindings":{"v":"x"},
                   "steps":[{"op":"assert","target":"#s","equals":{"var":"v","extra":1}}]}),
            // var name not a string.
            json!({"version":1,"bindings":{"v":"x"},
                   "steps":[{"op":"assert","target":"#s","equals":{"var":1}}]}),
            // op can never come from a binding, even a valid one.
            json!({"version":1,"bindings":{"v":"observe"},"steps":[{"op":{"var":"v"}}]}),
            // target can never come from a binding, even a valid id.
            json!({"version":1,"bindings":{"v":"#status"},
                   "steps":[{"op":"assert","target":{"var":"v"},"equals":"x"}]}),
            // Wrong scalar type for the slot.
            json!({"version":1,"bindings":{"v":3},
                   "steps":[{"op":"assert","target":"#s","equals":{"var":"v"}}]}),
            json!({"version":1,"bindings":{"v":"x"},
                   "steps":[{"op":"repeat","count":{"var":"v"},"steps":[{"op":"observe"}]}]}),
            json!({"version":1,"bindings":{"v":0},
                   "steps":[{"op":"repeat","count":{"var":"v"},"steps":[{"op":"observe"}]}]}),
            json!({"version":1,"bindings":{"v":17},
                   "steps":[{"op":"repeat","count":{"var":"v"},"steps":[{"op":"observe"}]}]}),
            json!({"version":1,"bindings":{"v":300},
                   "steps":[{"op":"repeat","count":{"var":"v"},"steps":[{"op":"observe"}]}]}),
            json!({"version":1,"bindings":{"v":-1},
                   "steps":[{"op":"repeat","count":{"var":"v"},"steps":[{"op":"observe"}]}]}),
            // Traversal-shaped var name is just an unknown binding.
            json!({"version":1,"bindings":{"v":"x"},
                   "steps":[{"op":"assert","target":"#s","equals":{"var":"../../etc/passwd"}}]}),
        ];
        for (i, bad) in cases.iter().enumerate() {
            let mut engine = Engine::new();
            let r = compile(&mut engine, bad.clone());
            assert_eq!(r["ok"], false, "case {i} must fail: {bad}");
            assert_eq!(engine.store.plans.len(), 0, "case {i} stored a plan");
        }
    }

    #[test]
    fn var_expansion_budget_boundary_is_exact() {
        // One 4096-byte binding expanded into N assert steps: the
        // 65536-byte resolve budget admits exactly 16 expansions.
        let mk = |n: usize| {
            let steps: Vec<Value> = (0..n)
                .map(|_| json!({"op":"assert","target":"#s","equals":{"var":"v"}}))
                .collect();
            json!({"version":1,"bindings":{"v":"x".repeat(4096)},"steps":steps})
        };
        let mut engine = Engine::new();
        let (_, instructions) = compile_ok(&mut engine, mk(16));
        assert_eq!(instructions, 16);
        let mut engine = Engine::new();
        let r = compile(&mut engine, mk(17));
        assert_eq!(r["ok"], false, "17 expansions exceed the budget");
        assert_eq!(engine.store.plans.len(), 0);
    }

    #[test]
    fn choose_lowering_rules() {
        // Unselected branch steps are discarded before workflow
        // validation: a click with no policy grant there is inert.
        let mut engine = Engine::new();
        let (_, instructions) = compile_ok(
            &mut engine,
            json!({"version":1,"steps":[
                {"op":"choose","condition":false,
                 "then":[{"op":"click","target":"#go"}],
                 "otherwise":[{"op":"observe"}]}]}),
        );
        assert_eq!(instructions, 1);
        // But choose *shape* is validated in both branches during lowering.
        let mut engine = Engine::new();
        let r = compile(
            &mut engine,
            json!({"version":1,"steps":[
                {"op":"choose","condition":false,
                 "then":[{"op":"choose","condition":true,"then":[{"op":"observe"}]}],
                 "otherwise":[{"op":"observe"}]}]}),
        );
        assert_eq!(r["ok"], false);
        // Shape violations.
        for bad in [
            json!([{"op":"choose","condition":true,"then":[{"op":"observe"}]}]),
            json!([{"op":"choose","condition":true,"then":[{"op":"observe"}],
                    "otherwise":[],"extra":1}]),
            json!([{"op":"choose","condition":"yes","then":[{"op":"observe"}],
                    "otherwise":[]}]),
            json!([{"op":"choose","condition":true,"then":{"op":"observe"},
                    "otherwise":[]}]),
            json!([{"op":"choose","condition":true,"then":[],
                    "otherwise":[]}]),
        ] {
            let mut engine = Engine::new();
            assert_eq!(
                compile(&mut engine, recipe(bad.clone()))["ok"],
                false,
                "{bad}"
            );
        }
        // choose nested inside repeat steps lowers in place.
        let mut engine = Engine::new();
        let (_, instructions) = compile_ok(
            &mut engine,
            recipe(json!([{"op":"repeat","count":2,"steps":[
                {"op":"choose","condition":true,
                 "then":[{"op":"observe"}],"otherwise":[{"op":"observe"},{"op":"observe"}]}
            ]}])),
        );
        assert_eq!(instructions, 2);
    }

    fn nested_choose(depth: usize) -> Value {
        let mut step = json!({"op": "observe"});
        for _ in 0..depth {
            step = json!({"op":"choose","condition":true,
                          "then":[step],"otherwise":[{"op":"observe"}]});
        }
        recipe(json!([step]))
    }

    #[test]
    fn choose_nesting_depth_cap_is_exact() {
        let mut engine = Engine::new();
        assert_eq!(compile(&mut engine, nested_choose(6))["ok"], true);
        let mut engine = Engine::new();
        assert_eq!(compile(&mut engine, nested_choose(7))["ok"], false);
    }

    #[test]
    fn supplied_digest_mismatch_cannot_overwrite_a_plan() {
        let mut engine = Engine::new();
        let (victim, _) = compile_ok(&mut engine, observe_recipe());
        let attacker = recipe(json!([{"op":"assert","target":"#s","equals":"pwned"}]));
        // Different recipe presented under the victim digest: rejected,
        // victim plan untouched, attacker plan not stored.
        let r = command(
            &mut engine,
            &json!({"id":1,"op":"compile","recipe":attacker,"digest":victim}),
            &stop(),
        );
        assert_eq!(r["ok"], false);
        assert_eq!(r["error"]["code"], "INVALID_ARTIFACT");
        assert_eq!(engine.store.plans.len(), 1);
        assert!(engine.store.plans.contains_key(&victim));
        // Correct supplied digest compiles; garbage digest does not.
        let r = command(
            &mut engine,
            &json!({"id":1,"op":"compile","recipe":observe_recipe(),"digest":victim}),
            &stop(),
        );
        assert_eq!(r["ok"], true);
        let r = command(
            &mut engine,
            &json!({"id":1,"op":"compile","recipe":observe_recipe(),
                    "digest":"../../etc/passwd"}),
            &stop(),
        );
        assert_eq!(r["ok"], false);
        assert_eq!(engine.store.plans.len(), 1);
    }

    #[test]
    fn overwrite_semantics_same_recipe_idempotent_distinct_recipe_separate() {
        let mut engine = Engine::new();
        let (d1, i1) = compile_ok(&mut engine, observe_recipe());
        let (d1_again, i1_again) = compile_ok(&mut engine, observe_recipe());
        assert_eq!(d1, d1_again);
        assert_eq!(i1, i1_again);
        assert_eq!(
            engine.store.plans.len(),
            1,
            "same content overwrites its own slot"
        );
        let (d2, _) = compile_ok(
            &mut engine,
            recipe(json!([{"op":"assert","target":"#s","equals":"x"}])),
        );
        assert_ne!(d1, d2);
        assert_eq!(engine.store.plans.len(), 2);
        assert!(engine.store.plans.contains_key(&d1), "first plan preserved");
        // An unused binding is part of the content identity.
        let (d3, _) = compile_ok(
            &mut engine,
            json!({"version":1,"bindings":{"unused":"x"},"steps":[{"op":"observe"}]}),
        );
        assert_ne!(d1, d3);
        assert_eq!(engine.store.plans.len(), 3);
    }

    #[test]
    fn traversal_and_malformed_digests_are_inert() {
        let mut engine = Engine::new();
        let (real, _) = compile_ok(&mut engine, observe_recipe());
        let bad_digests = [
            "../../etc/passwd".to_string(),
            "/etc/passwd".to_string(),
            "..%2f..%2fetc%2fpasswd".to_string(),
            "a/b".to_string(),
            "".to_string(),
            "A".repeat(64),
            "g".repeat(64),
            "a".repeat(63),
            "a".repeat(65),
            format!("{real}/../x"),
            format!("../{real}"),
        ];
        for bad in &bad_digests {
            for op in ["invoke", "forget", "unsubscribe", "listen"] {
                let r = command(&mut engine, &json!({"id":1,"op":op,"digest":bad}), &stop());
                assert_eq!(r["ok"], false, "{op} digest {bad:?}");
                assert_eq!(r["error"]["code"], "INVALID_ARTIFACT", "{op} {bad:?}");
            }
            let r = command(
                &mut engine,
                &json!({"id":1,"op":"subscribe","digest":bad,
                        "event":{"kind":"completed"}}),
                &stop(),
            );
            assert_eq!(r["ok"], false, "subscribe digest {bad:?}");
        }
        // Non-string and missing digests.
        for cmd in [
            json!({"id":1,"op":"invoke","digest":42}),
            json!({"id":1,"op":"invoke","digest":null}),
            json!({"id":1,"op":"invoke"}),
            json!({"id":1,"op":"forget","digest":["../../etc/passwd"]}),
        ] {
            let r = command(&mut engine, &cmd, &stop());
            assert_eq!(r["ok"], false, "{cmd}");
            assert_eq!(r["error"]["code"], "INVALID_ARTIFACT", "{cmd}");
        }
        assert_eq!(engine.store.plans.len(), 1, "real plan untouched");
        assert!(engine.store.plans.contains_key(&real));
        assert_eq!(engine.store.subscriptions.len(), 0);
    }

    #[test]
    fn traversal_targets_in_recipes_and_events_are_rejected() {
        for target in ["../../etc/passwd", "#../x", "#a/b", "/etc/passwd"] {
            let mut engine = Engine::new();
            let r = compile(
                &mut engine,
                recipe(json!([{"op":"assert","target":target,"equals":"x"}])),
            );
            assert_eq!(r["ok"], false, "recipe target {target:?}");
            let (d, _) = compile_ok(&mut engine, observe_recipe());
            let r = command(
                &mut engine,
                &json!({"id":1,"op":"subscribe","digest":d,
                        "event":{"kind":"text","target":target,"text":"x","ms":10}}),
                &stop(),
            );
            assert_eq!(r["ok"], false, "event target {target:?}");
        }
    }

    #[test]
    fn store_full_at_16_and_recompile_still_allowed() {
        let mut engine = Engine::new();
        let mut digests = Vec::new();
        for i in 0..16 {
            let (d, _) = compile_ok(
                &mut engine,
                recipe(json!([{"op":"assert","target":"#s","equals":i.to_string()}])),
            );
            digests.push(d);
        }
        assert_eq!(engine.store.plans.len(), 16);
        let r = compile(
            &mut engine,
            recipe(json!([{"op":"assert","target":"#s","equals":"seventeen"}])),
        );
        assert_eq!(r["ok"], false);
        assert_eq!(r["error"]["code"], "STORE_FULL");
        assert_eq!(engine.store.plans.len(), 16);
        // Overwriting an existing slot is allowed while full.
        let (d, _) = compile_ok(
            &mut engine,
            recipe(json!([{"op":"assert","target":"#s","equals":"0"}])),
        );
        assert_eq!(d, digests[0]);
        // Forgetting one frees a slot for the previously rejected recipe.
        let r = command(
            &mut engine,
            &json!({"id":1,"op":"forget","digest":digests[1]}),
            &stop(),
        );
        assert_eq!(r["ok"], true);
        assert_eq!(
            compile(
                &mut engine,
                recipe(json!([{"op":"assert","target":"#s","equals":"seventeen"}])),
            )["ok"],
            true
        );
        assert_eq!(engine.store.plans.len(), 16);
    }

    #[test]
    fn extra_command_fields_are_rejected_without_side_effects() {
        let mut engine = Engine::new();
        let (d, _) = compile_ok(&mut engine, observe_recipe());
        let cases = [
            json!({"id":1,"op":"compile","recipe":observe_recipe(),"path":"/tmp/x"}),
            json!({"id":1,"op":"invoke","digest":d,"steps":[]}),
            json!({"id":1,"op":"forget","digest":d,"force":true}),
            json!({"id":1,"op":"unsubscribe","digest":d,"all":true}),
            json!({"id":1,"op":"listen","digest":d,"timeoutMs":1}),
            json!({"id":1,"op":"subscribe","digest":d,
                   "event":{"kind":"completed"},"once":true}),
            json!({"id":1,"op":"bogus","digest":d}),
        ];
        for cmd in &cases {
            let r = command(&mut engine, cmd, &stop());
            assert_eq!(r["ok"], false, "{cmd}");
            assert_eq!(r["error"]["code"], "INVALID_ARTIFACT", "{cmd}");
        }
        assert_eq!(
            engine.store.plans.len(),
            1,
            "forget-with-extra must not remove"
        );
        assert_eq!(engine.store.subscriptions.len(), 0);
    }

    #[test]
    fn subscribe_valid_events_and_overwrite() {
        let mut engine = Engine::new();
        let (d, _) = compile_ok(&mut engine, observe_recipe());
        for event in [
            json!({"kind":"text","target":"#s","text":"Ready","ms":10}),
            json!({"kind":"text","target":"#s","text":"x".repeat(512),"ms":5000}),
            json!({"kind":"mutation","target":"#s","ms":10}),
            json!({"kind":"mutation","target":"#s","ms":5000}),
            json!({"kind":"deadline","afterUs":0}),
            json!({"kind":"deadline","afterUs":5_000_000}),
            json!({"kind":"completed"}),
        ] {
            let r = command(
                &mut engine,
                &json!({"id":1,"op":"subscribe","digest":d,"event":event}),
                &stop(),
            );
            assert_eq!(r["ok"], true, "event {event}");
            assert_eq!(r["result"]["armed"], true);
            // Re-subscribing the same digest replaces, never stacks.
            assert_eq!(engine.store.subscriptions.len(), 1);
        }
        assert!(matches!(
            engine.store.subscriptions.get(&d),
            Some(Event::Completed {})
        ));
    }

    #[test]
    fn subscribe_invalid_events_are_rejected() {
        let mut engine = Engine::new();
        let (d, _) = compile_ok(&mut engine, observe_recipe());
        for event in [
            json!({"kind":"text","target":"#s","text":"x","ms":9}),
            json!({"kind":"text","target":"#s","text":"x","ms":5001}),
            json!({"kind":"text","target":"#s","text":"","ms":10}),
            json!({"kind":"text","target":"#s","text":"x".repeat(513),"ms":10}),
            json!({"kind":"mutation","target":"#s","ms":9}),
            json!({"kind":"mutation","target":"#s","ms":5001}),
            json!({"kind":"deadline","afterUs":5_000_001}),
            json!({"kind":"deadline","afterUs":-1}),
            json!({"kind":"health"}),
            json!({"kind":"nope"}),
            json!({"kind":"completed","extra":true}),
            json!({"kind":"text","target":"#s","ms":10}),
            json!({"target":"#s"}),
            json!(null),
        ] {
            let r = command(
                &mut engine,
                &json!({"id":1,"op":"subscribe","digest":d,"event":event}),
                &stop(),
            );
            assert_eq!(r["ok"], false, "event {event}");
            assert_eq!(r["error"]["code"], "INVALID_ARTIFACT", "event {event}");
        }
        assert_eq!(engine.store.subscriptions.len(), 0);
    }

    #[test]
    fn forget_and_unsubscribe_semantics() {
        let mut engine = Engine::new();
        let (d, _) = compile_ok(&mut engine, observe_recipe());
        let sub = |engine: &mut Engine| {
            command(
                engine,
                &json!({"id":1,"op":"subscribe","digest":d,
                        "event":{"kind":"completed"}}),
                &stop(),
            )
        };
        assert_eq!(sub(&mut engine)["ok"], true);
        // Unsubscribe removes only the subscription, plan survives.
        let r = command(
            &mut engine,
            &json!({"id":1,"op":"unsubscribe","digest":d}),
            &stop(),
        );
        assert_eq!(r["ok"], true);
        assert_eq!(r["result"]["removed"], true);
        let r = command(
            &mut engine,
            &json!({"id":1,"op":"unsubscribe","digest":d}),
            &stop(),
        );
        assert_eq!(r["ok"], true);
        assert_eq!(
            r["result"]["removed"], false,
            "second unsubscribe is a no-op"
        );
        assert_eq!(engine.store.plans.len(), 1);
        // Forget removes plan and subscription together; then it is gone.
        assert_eq!(sub(&mut engine)["ok"], true);
        let r = command(
            &mut engine,
            &json!({"id":1,"op":"forget","digest":d}),
            &stop(),
        );
        assert_eq!(r["ok"], true);
        assert_eq!(r["result"]["removed"], true);
        assert_eq!(engine.store.plans.len(), 0);
        assert_eq!(engine.store.subscriptions.len(), 0);
        for op in ["forget", "unsubscribe", "invoke", "listen"] {
            let r = command(&mut engine, &json!({"id":1,"op":op,"digest":d}), &stop());
            assert_eq!(r["ok"], false, "{op} after forget");
            assert_eq!(r["error"]["code"], "INVALID_ARTIFACT", "{op} after forget");
        }
    }

    #[test]
    fn listen_requires_a_listenable_subscription() {
        let mut engine = Engine::new();
        let (d, _) = compile_ok(&mut engine, observe_recipe());
        // No subscription at all.
        let r = command(
            &mut engine,
            &json!({"id":1,"op":"listen","digest":d}),
            &stop(),
        );
        assert_eq!(r["ok"], false);
        assert_eq!(r["error"]["code"], "INVALID_ARTIFACT");
        // Completed is emit-only; listen on it is invalid, not a hang.
        let r = command(
            &mut engine,
            &json!({"id":1,"op":"subscribe","digest":d,
                    "event":{"kind":"completed"}}),
            &stop(),
        );
        assert_eq!(r["ok"], true);
        let r = command(
            &mut engine,
            &json!({"id":1,"op":"listen","digest":d}),
            &stop(),
        );
        assert_eq!(r["ok"], false);
        assert_eq!(r["error"]["code"], "INVALID_ARTIFACT");
    }

    #[test]
    fn emit_is_a_noop_without_a_matching_subscription() {
        let mut engine = Engine::new();
        let (d, _) = compile_ok(&mut engine, observe_recipe());
        let ok_result = json!({"id":1,"op":"workflow","ok":true,
                               "result":{"executed":0},"modelCalls":0});
        // No subscriptions.
        let out = emit(
            &mut engine,
            &json!({"op":"workflow"}),
            ok_result.clone(),
            &stop(),
        );
        assert_eq!(out, ok_result);
        // Completed subscription armed, but result failed / paused /
        // from a non-triggering op: result passes through unchanged
        // and the plan is never executed.
        let r = command(
            &mut engine,
            &json!({"id":1,"op":"subscribe","digest":d,
                    "event":{"kind":"completed"}}),
            &stop(),
        );
        assert_eq!(r["ok"], true);
        for (cmd, result) in [
            (
                json!({"op":"workflow"}),
                json!({"id":1,"op":"workflow","ok":false,
                    "error":{"code":"WORKFLOW_FAILED"},"modelCalls":0}),
            ),
            (
                json!({"op":"workflow"}),
                json!({"id":1,"op":"workflow","ok":true,
                    "result":{"paused":true},"modelCalls":0}),
            ),
            (json!({"op":"observe"}), ok_result.clone()),
            (json!({"op":"compile"}), ok_result.clone()),
        ] {
            let out = emit(&mut engine, &cmd, result.clone(), &stop());
            assert_eq!(out, result, "emit must not touch {cmd} / {result}");
            assert!(out.get("reactions").is_none());
        }
    }

    #[test]
    fn scalar_and_resolve_units() {
        assert!(scalar(&json!(true)));
        assert!(scalar(&json!(-1)));
        assert!(scalar(&json!("x".repeat(4096))));
        assert!(!scalar(&json!(1.5)));
        assert!(!scalar(&json!(null)));
        assert!(!scalar(&json!([])));
        assert!(!scalar(&json!("x".repeat(4097))));
        // Resolve depth cap and budget accounting, directly.
        let vars: BTreeMap<String, Value> =
            [("v".to_string(), json!("hello"))].into_iter().collect();
        let mut deep = json!({"var": "v"});
        for _ in 0..25 {
            deep = json!([deep]);
        }
        let mut budget = 65536;
        assert!(resolve(&mut deep, &vars, 0, &mut budget).is_none());
        let mut value = json!({"equals": {"var": "v"}});
        let mut budget = 4;
        assert!(
            resolve(&mut value, &vars, 0, &mut budget).is_none(),
            "5-byte expansion exceeds a 4-byte budget"
        );
        let mut value = json!({"equals": {"var": "v"}});
        let mut budget = 5;
        assert!(resolve(&mut value, &vars, 0, &mut budget).is_some());
        assert_eq!(value, json!({"equals": "hello"}));
        assert_eq!(budget, 0);
    }

    #[test]
    fn lower_units() {
        assert!(lower(vec![json!({"target": "#s"})], 0).is_none());
        assert!(lower(vec![json!({"op": "repeat", "steps": {}})], 0).is_none());
        let lowered = lower(
            vec![json!({"op":"choose","condition":true,
                        "then":[{"op":"observe"}],
                        "otherwise":[{"op":"observe"},{"op":"observe"}]})],
            0,
        )
        .unwrap();
        assert_eq!(lowered, vec![json!({"op": "observe"})]);
    }

    #[test]
    fn compile_with_policy_grant_and_without() {
        // Fill compiles only when the engine carries the exact grant;
        // the artifact itself can never widen authority.
        let fill = recipe(json!([{"op":"fill","target":"#name","value":"Ada"}]));
        let mut engine = Engine::new();
        assert_eq!(compile(&mut engine, fill.clone())["ok"], false);
        engine.policy = crate::protection::Config {
            human: true,
            page: Some("https://example.com/".to_string()),
            field: Some("#name".to_string()),
            ..Default::default()
        }
        .build()
        .expect("policy config builds");
        let (_, instructions) = compile_ok(&mut engine, fill);
        assert_eq!(instructions, 1);
    }
}
