// Bounded bytecode with forward branches. Only a failed text assertion can branch.
// Unroll loops before executing anything. Never automatically retry input.
use crate::{engine::Engine, make_error_response, program, protection};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
enum Step {
    Fill {
        target: String,
        value: String,
    },
    Click {
        target: String,
    },
    Tab {},
    Observe {},
    At {
        us: u64,
    },
    Wait {
        target: String,
        text: String,
        ms: u64,
    },
    Assert {
        target: String,
        equals: String,
    },
    When {
        target: String,
        equals: String,
        then: Vec<Step>,
        #[serde(default)]
        otherwise: Vec<Step>,
    },
    Repeat {
        count: u8,
        steps: Vec<Step>,
    },
    RetryWait {
        target: String,
        text: String,
        ms: u64,
        attempts: u8,
    },
    Health {},
    Checkpoint {},
}
pub struct Checkpoint {
    code: Vec<Instr>,
    pc: usize,
    start: u64,
}
#[derive(Clone)]
pub(crate) enum Instr {
    Retry(Value, u8),
    Pause,
    Run(Value),
    Branch(Value, usize),
    Jump(usize),
    At(u64),
}
fn compile(steps: &[Step], out: &mut Vec<Instr>, depth: u8, engine: &Engine) -> Option<()> {
    if depth > 6 {
        return None;
    }
    for step in steps {
        if out.len() >= 128 {
            return None;
        }
        let allowed = |op, target| {
            engine
                .policy
                .as_ref()
                .is_some_and(|p| p.permits(op, target))
        };
        let cmd = match step {
            Step::Fill { target, value }
                if allowed("fill", Some(target.as_str())) && value.len() <= 4096 =>
            {
                json!({"op":"fill","target":target,"value":value,"browse":true})
            }
            Step::Click { target } if allowed("click", Some(target.as_str())) => {
                json!({"op":"click","target":target})
            }
            Step::Tab {} if allowed("press", None) => json!({"op":"press","key":"Tab"}),
            Step::Checkpoint {} if depth == 0 => {
                out.push(Instr::Pause);
                continue;
            }
            Step::Health {} if engine.fixture_api.is_some() => {
                json!({"op":"api","contract":"fixture.health"})
            }
            Step::Observe {} => json!({"op":"observe"}),
            Step::RetryWait {
                target,
                text,
                ms,
                attempts,
            } if protection::id(target)
                && !text.is_empty()
                && (10..=2000).contains(ms)
                && (1..=3).contains(attempts) =>
            {
                out.push(Instr::Retry(
                    json!({"op":"wait","event":"text","target":target,"text":text,"timeoutMs":ms}),
                    *attempts,
                ));
                continue;
            }
            Step::Wait { target, text, ms }
                if protection::id(target) && !text.is_empty() && (10..=5000).contains(ms) =>
            {
                json!({"op":"wait","event":"text","target":target,"text":text,"timeoutMs":ms})
            }
            Step::Assert { target, equals } if protection::id(target) => {
                json!({"op":"assert","target":target,"equals":equals})
            }
            Step::At { us } if *us <= 5_000_000 => {
                out.push(Instr::At(*us));
                continue;
            }
            Step::Repeat { count, steps } if (1..=16).contains(count) && !steps.is_empty() => {
                for _ in 0..*count {
                    compile(steps, out, depth + 1, engine)?
                }
                continue;
            }
            Step::When {
                target,
                equals,
                then,
                otherwise,
            } if protection::id(target) => {
                let pos = out.len();
                out.push(Instr::Jump(0));
                compile(then, out, depth + 1, engine)?;
                let end = out.len();
                out.push(Instr::Jump(0));
                out[pos] = Instr::Branch(
                    json!({"op":"assert","target":target,"equals":equals}),
                    end + 1,
                );
                compile(otherwise, out, depth + 1, engine)?;
                out[end] = Instr::Jump(out.len());
                continue;
            }
            _ => return None,
        };
        out.push(Instr::Run(cmd));
    }
    (out.len() <= 128).then_some(())
}

pub(crate) fn prepare(engine: &Engine, raw: &Value) -> Option<Vec<Instr>> {
    let steps = serde_json::from_value::<Vec<Step>>(raw.clone()).ok()?;
    let mut code = Vec::new();
    compile(&steps, &mut code, 0, engine)?;
    if code.is_empty() {
        return None;
    }
    for (i, inst) in code.iter().enumerate() {
        // Resume only a verification suffix. Never save or replay an input.
        if matches!(inst, Instr::Pause)
            && (i + 1 == code.len()
                || code[i + 1..].iter().any(|v| match v {
                    Instr::Run(cmd) => {
                        !matches!(cmd["op"].as_str(), Some("observe" | "wait" | "assert"))
                    }
                    Instr::Pause => true,
                    _ => false,
                }))
        {
            return None;
        }
    }
    Some(code)
}
pub fn run(engine: &mut Engine, cmd: &Value, stop: &AtomicBool) -> Value {
    let fail = |code, pc| {
        make_error_response(
            cmd.get("id").cloned(),
            Some("workflow"),
            code,
            "Workflow stopped",
            Some(json!({"pc":pc,"modelCalls":0,"retrySafe":false})),
        )
    };
    let (code, pc, start) = if cmd["op"] == "resume" {
        if !cmd
            .as_object()
            .is_some_and(|o| o.keys().all(|k| matches!(k.as_str(), "id" | "op")))
        {
            return fail("INVALID_WORKFLOW", 0);
        }
        let Some(saved) = engine.paused.take() else {
            return fail("NO_CHECKPOINT", 0);
        };
        (saved.code, saved.pc, saved.start)
    } else {
        if !cmd.as_object().is_some_and(|o| {
            o.keys()
                .all(|k| matches!(k.as_str(), "id" | "op" | "steps"))
        }) {
            return fail("INVALID_WORKFLOW", 0);
        }
        let Some(code) = prepare(engine, &cmd["steps"]) else {
            return fail("INVALID_WORKFLOW", 0);
        };
        engine.paused = None;
        (code, 0, program::mono_ns())
    };
    execute(engine, cmd, stop, code, pc, start)
}
pub(crate) fn execute(
    engine: &mut Engine,
    cmd: &Value,
    stop: &AtomicBool,
    mut code: Vec<Instr>,
    mut pc: usize,
    start: u64,
) -> Value {
    let fail = |code, pc| {
        make_error_response(
            cmd.get("id").cloned(),
            Some("workflow"),
            code,
            "Workflow stopped",
            Some(json!({"pc":pc,"modelCalls":0,"retrySafe":false})),
        )
    };
    let mut log = Vec::new();
    let mut pacing = 0;
    while pc < code.len() {
        let elapsed = (program::mono_ns() - start) / 1000;
        if elapsed >= 9_990_000 || stop.load(Ordering::Relaxed) {
            return fail("INTERRUPTED", pc);
        }
        let mut args = match &code[pc] {
            Instr::Pause => {
                for item in &mut code[..=pc] {
                    *item = Instr::Jump(0)
                }
                engine.paused = Some(Checkpoint {
                    code,
                    pc: pc + 1,
                    start,
                });
                return json!({"id":cmd["id"],"op":"workflow","ok":true,"modelCalls":0,
                    "result":{"paused":true,"next":pc+1,"pacingUs":pacing,"timeline":log}});
            }
            Instr::At(offset) => {
                if !program::scheduled(start + offset * 1000, stop, engine.precision) {
                    return fail("INTERRUPTED", pc);
                }
                pc += 1;
                continue;
            }
            Instr::Jump(dest) => {
                pc = *dest;
                continue;
            }
            Instr::Retry(cmd, _) | Instr::Branch(cmd, _) | Instr::Run(cmd) => cmd.clone(),
        };
        if args["op"] != "api" {
            args["timeoutMs"] = json!(args["timeoutMs"]
                .as_u64()
                .unwrap_or(5000)
                .min(10000 - elapsed / 1000));
        }
        let r = engine.execute(&args);
        let ok = r["ok"] == true;
        let delay = if matches!(args["op"].as_str(), Some("click" | "fill" | "press")) {
            r["policy"]["pacingUs"].as_u64().unwrap_or(0)
        } else {
            0
        };
        pacing += delay;
        log.push(json!([
            pc,
            elapsed,
            (program::mono_ns() - start) / 1000,
            delay,
            ok
        ]));
        if !ok {
            if let Instr::Retry(_, left) = &mut code[pc] {
                if *left > 1 && r["error"]["code"] == "TIMEOUT" {
                    *left -= 1;
                    continue;
                }
            }
            if let Instr::Branch(_, dest) = &code[pc] {
                if r["error"]["code"] == "ASSERTION_FAILED" {
                    pc = *dest;
                    continue;
                }
            }
            let reason = match r["error"]["code"].as_str() {
                Some("HANDOFF_REQUIRED") => "HANDOFF_REQUIRED",
                Some("BUDGET_EXHAUSTED") => "BUDGET_EXHAUSTED",
                Some("DUPLICATE_BLOCKED") => "DUPLICATE_BLOCKED",
                _ => "WORKFLOW_FAILED",
            };
            return fail(reason, pc);
        }
        pc += 1;
    }
    if program::mono_ns() - start > 10_000_000_000 {
        return fail("TIMEOUT", pc);
    }
    json!({"id":cmd["id"],"op":"workflow","ok":true,"modelCalls":0,"result":{"executed":log.len(),"pacingUs":pacing,"timeline":log}})
}

// ---- agent14 (Mission Dream lane 14): workflow tests ----
// Appended verbatim to workflow.rs by the lane patch. Browser-free:
// prepare/compile, checkpoint/resume and error contracts only; steps
// that would drive Chrome (observe/wait/assert execution, branch and
// retry execution) are covered at compile level, not executed here.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Engine;
    use crate::protection::Config;
    use serde_json::{json, Value};
    use std::sync::atomic::AtomicBool;

    fn describe(code: &[Instr]) -> Vec<String> {
        code.iter()
            .map(|inst| match inst {
                Instr::Retry(cmd, left) => format!("retry:{left}:{cmd}"),
                Instr::Pause => "pause".to_string(),
                Instr::Run(cmd) => format!("run:{cmd}"),
                Instr::Branch(cmd, dest) => format!("branch:{dest}:{cmd}"),
                Instr::Jump(dest) => format!("jump:{dest}"),
                Instr::At(us) => format!("at:{us}"),
            })
            .collect()
    }

    fn prep(steps: Value) -> Option<Vec<String>> {
        let engine = Engine::new();
        prepare(&engine, &steps).map(|code| describe(&code))
    }

    fn policy_engine(tab: bool) -> Engine {
        let mut engine = Engine::new();
        engine.policy = Config {
            human: true,
            page: Some("https://example.com/".to_string()),
            field: Some("#name".to_string()),
            click: Some("#go".to_string()),
            tab,
            ..Default::default()
        }
        .build()
        .expect("policy config builds");
        assert!(engine.policy.is_some());
        engine
    }

    fn prep_policy(steps: Value) -> Option<Vec<String>> {
        let engine = policy_engine(true);
        prepare(&engine, &steps).map(|code| describe(&code))
    }

    #[test]
    fn valid_minimal_steps_compile_to_exact_instructions() {
        assert_eq!(
            prep(json!([{"op": "observe"}])).unwrap(),
            vec![r##"run:{"op":"observe"}"##]
        );
        assert_eq!(prep(json!([{"op": "at", "us": 0}])).unwrap(), vec!["at:0"]);
        assert_eq!(
            prep(json!([{"op": "at", "us": 5_000_000}])).unwrap(),
            vec!["at:5000000"]
        );
        assert_eq!(
            prep(json!([{"op": "assert", "target": "#status", "equals": "Ready"}])).unwrap(),
            vec![r##"run:{"equals":"Ready","op":"assert","target":"#status"}"##]
        );
    }

    #[test]
    fn valid_wait_and_retry_wait_bounds_compile() {
        for ms in [10, 5000] {
            let code = prep(json!([{"op":"wait","target":"#s","text":"Ready","ms":ms}]))
                .unwrap_or_else(|| panic!("wait ms={ms} must compile"));
            assert_eq!(
                code,
                vec![format!(
                    r##"run:{{"event":"text","op":"wait","target":"#s","text":"Ready","timeoutMs":{ms}}}"##
                )]
            );
        }
        for (ms, attempts) in [(10, 1), (2000, 3)] {
            let code = prep(
                json!([{"op":"retryWait","target":"#s","text":"Ready","ms":ms,"attempts":attempts}]),
            )
            .unwrap_or_else(|| panic!("retryWait ms={ms} attempts={attempts} must compile"));
            assert_eq!(
                code,
                vec![format!(
                    r##"retry:{attempts}:{{"event":"text","op":"wait","target":"#s","text":"Ready","timeoutMs":{ms}}}"##
                )]
            );
        }
        // Long wait text has no workflow-level cap (recipe size caps it upstream).
        let long = "x".repeat(4096);
        assert!(prep(json!([{"op":"wait","target":"#s","text":long,"ms":10}])).is_some());
    }

    #[test]
    fn invalid_shapes_and_unknown_ops_are_rejected() {
        let cases = [
            json!([]),
            json!({}),
            json!(null),
            json!("observe"),
            json!([null]),
            json!([42]),
            json!(["observe"]),
            json!([{"op": 1}]),
            json!([{}]),
            json!([{"op": "nope"}]),
            json!([{"op": "navigate", "url": "https://example.com/"}]),
            json!([{"op": "observe", "extra": true}]),
            json!([{"op": "wait", "target": "#s", "ms": 10}]),
            json!([{"op": "assert", "target": "#s"}]),
            json!([{"op": "at"}]),
            json!([{"op": "at", "us": -1}]),
            json!([{"op": "at", "us": 1.5}]),
            json!([{"op": "at", "us": "0"}]),
            json!([{"op": "at", "us": 5_000_001}]),
            json!([{"op": "health"}]),
        ];
        for (i, steps) in cases.iter().enumerate() {
            assert!(
                prep(steps.clone()).is_none(),
                "case {i} must be rejected: {steps}"
            );
        }
    }

    #[test]
    fn invalid_wait_and_retry_bounds_are_rejected() {
        let cases = [
            json!([{"op":"wait","target":"#s","text":"x","ms":9}]),
            json!([{"op":"wait","target":"#s","text":"x","ms":5001}]),
            json!([{"op":"wait","target":"#s","text":"","ms":10}]),
            json!([{"op":"wait","target":"#s","text":"x","ms":-10}]),
            json!([{"op":"wait","target":"#s","text":"x","ms":10.5}]),
            json!([{"op":"retryWait","target":"#s","text":"x","ms":9,"attempts":1}]),
            json!([{"op":"retryWait","target":"#s","text":"x","ms":2001,"attempts":1}]),
            json!([{"op":"retryWait","target":"#s","text":"","ms":10,"attempts":1}]),
            json!([{"op":"retryWait","target":"#s","text":"x","ms":10,"attempts":0}]),
            json!([{"op":"retryWait","target":"#s","text":"x","ms":10,"attempts":4}]),
        ];
        for (i, steps) in cases.iter().enumerate() {
            assert!(
                prep(steps.clone()).is_none(),
                "case {i} must be rejected: {steps}"
            );
        }
    }

    #[test]
    fn target_ids_reject_traversal_and_selector_injection() {
        let bad = [
            "status",
            "#",
            "#1a",
            "#_a",
            "#-a",
            "#a b",
            "#a/b",
            "#../etc",
            "../../etc/passwd",
            "/etc/passwd",
            "#a.b",
            "#a:b",
            "#a[b]",
            "#a>b",
            "#a*",
            "#é",
            "#a\u{0}b",
        ];
        for target in bad {
            assert!(
                prep(json!([{"op":"assert","target":target,"equals":"x"}])).is_none(),
                "target {target:?} must be rejected"
            );
            assert!(
                prep(json!([{"op":"wait","target":target,"text":"x","ms":10}])).is_none(),
                "wait target {target:?} must be rejected"
            );
        }
        // Length boundary: 96 bytes total compiles, 97 does not.
        let ok_id = format!("#{}", "a".repeat(95));
        let long_id = format!("#{}", "a".repeat(96));
        assert!(prep(json!([{"op":"assert","target":ok_id,"equals":"x"}])).is_some());
        assert!(prep(json!([{"op":"assert","target":long_id,"equals":"x"}])).is_none());
        assert!(prep(json!([{"op":"assert","target":"#a-1_B","equals":"x"}])).is_some());
    }

    #[test]
    fn input_steps_require_a_policy_grant() {
        // No policy at all: fill/click/tab never compile.
        for steps in [
            json!([{"op":"fill","target":"#name","value":"x"}]),
            json!([{"op":"click","target":"#go"}]),
            json!([{"op":"tab"}]),
        ] {
            assert!(prep(steps.clone()).is_none(), "{steps} without policy");
        }
        // Exact granted targets compile to exact commands.
        assert_eq!(
            prep_policy(json!([{"op":"fill","target":"#name","value":"Ada"}])).unwrap(),
            vec![r##"run:{"browse":true,"op":"fill","target":"#name","value":"Ada"}"##]
        );
        assert_eq!(
            prep_policy(json!([{"op":"click","target":"#go"}])).unwrap(),
            vec![r##"run:{"op":"click","target":"#go"}"##]
        );
        assert_eq!(
            prep_policy(json!([{"op":"tab"}])).unwrap(),
            vec![r##"run:{"key":"Tab","op":"press"}"##]
        );
        // A grant for one target never authorizes another.
        for steps in [
            json!([{"op":"fill","target":"#other","value":"x"}]),
            json!([{"op":"fill","target":"#go","value":"x"}]),
            json!([{"op":"click","target":"#name"}]),
            json!([{"op":"click","target":"#go2"}]),
        ] {
            assert!(prep_policy(steps.clone()).is_none(), "{steps} wrong target");
        }
        // Tab grant off: tab step rejected even with other grants present.
        let engine = policy_engine(false);
        assert!(prepare(&engine, &json!([{"op":"tab"}])).is_none());
    }

    #[test]
    fn fill_value_byte_cap_is_enforced() {
        assert!(
            prep_policy(json!([{"op":"fill","target":"#name","value":"x".repeat(4096)}])).is_some()
        );
        assert!(
            prep_policy(json!([{"op":"fill","target":"#name","value":"x".repeat(4097)}])).is_none()
        );
        // Cap counts bytes, not chars: 2048 x U+00E9 = 4096 bytes.
        assert!(
            prep_policy(json!([{"op":"fill","target":"#name","value":"é".repeat(2048)}])).is_some()
        );
        assert!(
            prep_policy(json!([{"op":"fill","target":"#name","value":"é".repeat(2049)}])).is_none()
        );
    }

    #[test]
    fn repeat_unrolls_exactly_and_bounds_hold() {
        assert_eq!(
            prep(json!([{"op":"repeat","count":3,"steps":[{"op":"observe"}]}]))
                .unwrap()
                .len(),
            3
        );
        let code = prep(json!([{"op":"repeat","count":2,"steps":[
            {"op":"observe"},
            {"op":"assert","target":"#s","equals":"x"}
        ]}]))
        .unwrap();
        assert_eq!(code.len(), 4);
        assert_eq!(code[0], code[2]);
        assert_eq!(code[1], code[3]);
        assert_eq!(
            prep(json!([{"op":"repeat","count":2,"steps":[
                {"op":"repeat","count":3,"steps":[{"op":"observe"}]}
            ]}]))
            .unwrap()
            .len(),
            6
        );
        for steps in [
            json!([{"op":"repeat","count":0,"steps":[{"op":"observe"}]}]),
            json!([{"op":"repeat","count":17,"steps":[{"op":"observe"}]}]),
            json!([{"op":"repeat","count":1,"steps":[]}]),
            json!([{"op":"repeat","count":1.5,"steps":[{"op":"observe"}]}]),
            json!([{"op":"repeat","count":2,"steps":[{"op":"click","target":"#go"}]}]),
        ] {
            assert!(prep(steps.clone()).is_none(), "{steps} must be rejected");
        }
    }

    #[test]
    fn instruction_cap_128_is_exact() {
        let flat = |n: usize| Value::Array((0..n).map(|_| json!({"op": "observe"})).collect());
        assert_eq!(prep(flat(128)).unwrap().len(), 128);
        assert!(prep(flat(129)).is_none());
        // Unrolled repeats count against the same cap.
        let unrolled = json!([{"op":"repeat","count":16,"steps":[
            {"op":"repeat","count":8,"steps":[{"op":"observe"}]}
        ]}]);
        assert_eq!(prep(unrolled).unwrap().len(), 128);
        let over = json!([
            {"op":"repeat","count":16,"steps":[
                {"op":"repeat","count":8,"steps":[{"op":"observe"}]}
            ]},
            {"op":"observe"}
        ]);
        assert!(prep(over).is_none());
    }

    fn nested_repeat(depth: usize) -> Value {
        let mut step = json!({"op": "observe"});
        for _ in 0..depth {
            step = json!({"op": "repeat", "count": 1, "steps": [step]});
        }
        json!([step])
    }

    #[test]
    fn nesting_depth_cap_is_exact() {
        assert_eq!(prep(nested_repeat(6)).unwrap().len(), 1);
        assert!(prep(nested_repeat(7)).is_none());
        assert!(prep(nested_repeat(20)).is_none());
    }

    #[test]
    fn when_compiles_to_exact_forward_branch_layout() {
        let code = prep(json!([{
            "op":"when","target":"#s","equals":"Ready",
            "then":[{"op":"observe"}],
            "otherwise":[{"op":"observe"},{"op":"observe"}]
        }]))
        .unwrap();
        assert_eq!(
            code,
            vec![
                r##"branch:3:{"equals":"Ready","op":"assert","target":"#s"}"##,
                r##"run:{"op":"observe"}"##,
                "jump:5",
                r##"run:{"op":"observe"}"##,
                r##"run:{"op":"observe"}"##,
            ]
        );
        // otherwise defaults to empty.
        let code = prep(json!([{
            "op":"when","target":"#s","equals":"Ready","then":[{"op":"observe"}]
        }]))
        .unwrap();
        assert_eq!(code.len(), 3);
        assert!(code[0].starts_with("branch:3:"));
        assert_eq!(code[2], "jump:3");
        // Empty then: failed assert lands on the otherwise block.
        let code = prep(json!([{
            "op":"when","target":"#s","equals":"Ready",
            "then":[],"otherwise":[{"op":"observe"}]
        }]))
        .unwrap();
        assert!(code[0].starts_with("branch:2:"));
        assert_eq!(code[1], "jump:3");
        // Invalid inner steps and bad targets reject the whole workflow.
        for steps in [
            json!([{"op":"when","target":"../../x","equals":"y","then":[{"op":"observe"}]}]),
            json!([{"op":"when","target":"#s","equals":"y","then":[{"op":"click","target":"#go"}]}]),
            json!([{"op":"when","target":"#s","equals":"y","then":[],"otherwise":[{"op":"nope"}]}]),
        ] {
            assert!(prep(steps.clone()).is_none(), "{steps} must be rejected");
        }
    }

    #[test]
    fn checkpoint_only_before_a_verification_suffix() {
        for suffix in [
            json!([{"op":"checkpoint"},{"op":"observe"}]),
            json!([{"op":"checkpoint"},{"op":"wait","target":"#s","text":"x","ms":10}]),
            json!([{"op":"checkpoint"},{"op":"assert","target":"#s","equals":"x"}]),
            json!([{"op":"checkpoint"},{"op":"at","us":0}]),
            json!([{"op":"checkpoint"},{"op":"retryWait","target":"#s","text":"x","ms":10,"attempts":2}]),
            json!([{"op":"checkpoint"},
                   {"op":"when","target":"#s","equals":"x","then":[{"op":"observe"}],"otherwise":[{"op":"observe"}]}]),
        ] {
            assert!(prep(suffix.clone()).is_some(), "{suffix} must compile");
        }
        for steps in [
            json!([{"op":"checkpoint"}]),
            json!([{"op":"checkpoint"},{"op":"checkpoint"},{"op":"observe"}]),
            json!([{"op":"repeat","count":1,"steps":[{"op":"checkpoint"},{"op":"observe"}]}]),
            json!([{"op":"when","target":"#s","equals":"x","then":[{"op":"checkpoint"}]}]),
        ] {
            assert!(prep(steps.clone()).is_none(), "{steps} must be rejected");
        }
        // Even with grants, a resumed suffix may never replay input.
        for steps in [
            json!([{"op":"checkpoint"},{"op":"click","target":"#go"}]),
            json!([{"op":"checkpoint"},{"op":"fill","target":"#name","value":"x"}]),
            json!([{"op":"checkpoint"},{"op":"tab"}]),
            json!([{"op":"checkpoint"},{"op":"observe"},{"op":"click","target":"#go"}]),
            json!([{"op":"checkpoint"},
                   {"op":"when","target":"#s","equals":"x","then":[{"op":"click","target":"#go"}]}]),
        ] {
            assert!(
                prep_policy(steps.clone()).is_none(),
                "{steps} must be rejected"
            );
        }
    }

    #[test]
    fn prepare_is_deterministic_across_runs_and_key_order() {
        let steps = json!([
            {"op":"repeat","count":2,"steps":[{"op":"observe"}]},
            {"op":"when","target":"#s","equals":"Ready",
             "then":[{"op":"wait","target":"#s","text":"Ready","ms":100}],
             "otherwise":[{"op":"at","us":5}]},
            {"op":"checkpoint"},
            {"op":"assert","target":"#s","equals":"Done"}
        ]);
        let first = prep(steps.clone()).unwrap();
        for _ in 0..8 {
            assert_eq!(prep(steps.clone()).unwrap(), first);
        }
        // Same steps with object keys in a different order compile identically.
        let reordered: Value = serde_json::from_str(
            r##"[{"steps":[{"op":"observe"}],"count":2,"op":"repeat"},
                {"otherwise":[{"us":5,"op":"at"}],
                 "then":[{"ms":100,"text":"Ready","target":"#s","op":"wait"}],
                 "equals":"Ready","target":"#s","op":"when"},
                {"op":"checkpoint"},
                {"equals":"Done","target":"#s","op":"assert"}]"##,
        )
        .unwrap();
        assert_eq!(prep(reordered).unwrap(), first);
    }

    #[test]
    fn run_at_only_workflow_is_deterministic_and_browser_free() {
        let mut engine = Engine::new();
        let cmd = json!({"id": 7, "op": "workflow", "steps": [{"op": "at", "us": 0}]});
        let stop = AtomicBool::new(false);
        let first = run(&mut engine, &cmd, &stop);
        let second = run(&mut engine, &cmd, &stop);
        assert_eq!(first, second);
        assert_eq!(first["ok"], true);
        assert_eq!(first["id"], 7);
        assert_eq!(first["modelCalls"], 0);
        assert_eq!(first["result"]["executed"], 0);
        assert_eq!(first["result"]["pacingUs"], 0);
        assert_eq!(first["result"]["timeline"], json!([]));
    }

    #[test]
    fn run_invalid_workflow_error_contract() {
        let mut engine = Engine::new();
        let stop = AtomicBool::new(false);
        for cmd in [
            json!({"id": 1, "op": "workflow", "steps": [{"op": "nope"}]}),
            json!({"id": 1, "op": "workflow", "steps": []}),
            json!({"id": 1, "op": "workflow"}),
            json!({"id": 1, "op": "workflow", "steps": [{"op": "at", "us": 0}], "extra": 1}),
            json!({"id": 1, "op": "workflow", "steps": [{"op": "at", "us": 0}], "digest": "x"}),
        ] {
            let r = run(&mut engine, &cmd, &stop);
            assert_eq!(r["ok"], false, "{cmd}");
            assert_eq!(r["error"]["code"], "INVALID_WORKFLOW", "{cmd}");
            assert_eq!(r["error"]["details"]["pc"], 0, "{cmd}");
            assert_eq!(r["error"]["details"]["modelCalls"], 0, "{cmd}");
            assert_eq!(r["error"]["details"]["retrySafe"], false, "{cmd}");
            assert_eq!(r["modelCalls"], 0, "{cmd}");
        }
    }

    #[test]
    fn resume_without_checkpoint_and_bad_resume_shape() {
        let mut engine = Engine::new();
        let stop = AtomicBool::new(false);
        let r = run(&mut engine, &json!({"id": 2, "op": "resume"}), &stop);
        assert_eq!(r["ok"], false);
        assert_eq!(r["error"]["code"], "NO_CHECKPOINT");
        // Extra fields are rejected before the checkpoint lookup.
        let r = run(
            &mut engine,
            &json!({"id": 2, "op": "resume", "steps": [{"op": "at", "us": 0}]}),
            &stop,
        );
        assert_eq!(r["error"]["code"], "INVALID_WORKFLOW");
    }

    #[test]
    fn checkpoint_pause_resume_round_trip() {
        let mut engine = Engine::new();
        let stop = AtomicBool::new(false);
        let cmd = json!({"id": 3, "op": "workflow",
                         "steps": [{"op": "checkpoint"}, {"op": "at", "us": 0}]});
        let r = run(&mut engine, &cmd, &stop);
        assert_eq!(r["ok"], true);
        assert_eq!(r["result"]["paused"], true);
        assert_eq!(r["result"]["next"], 1);
        assert_eq!(r["result"]["timeline"], json!([]));
        // A malformed resume must not consume the checkpoint.
        let r = run(
            &mut engine,
            &json!({"id": 3, "op": "resume", "extra": true}),
            &stop,
        );
        assert_eq!(r["error"]["code"], "INVALID_WORKFLOW");
        let r = run(&mut engine, &json!({"id": 3, "op": "resume"}), &stop);
        assert_eq!(r["ok"], true);
        assert_eq!(r["result"]["executed"], 0);
        // Checkpoint is single-use.
        let r = run(&mut engine, &json!({"id": 3, "op": "resume"}), &stop);
        assert_eq!(r["error"]["code"], "NO_CHECKPOINT");
    }

    #[test]
    fn invalid_new_workflow_preserves_checkpoint_valid_one_clears_it() {
        let mut engine = Engine::new();
        let stop = AtomicBool::new(false);
        let pause = json!({"id": 4, "op": "workflow",
                           "steps": [{"op": "checkpoint"}, {"op": "at", "us": 0}]});
        assert_eq!(run(&mut engine, &pause, &stop)["result"]["paused"], true);
        let bad = json!({"id": 4, "op": "workflow", "steps": [{"op": "nope"}]});
        assert_eq!(run(&mut engine, &bad, &stop)["ok"], false);
        assert_eq!(
            run(&mut engine, &json!({"id": 4, "op": "resume"}), &stop)["ok"],
            true,
            "invalid workflow must not drop the saved checkpoint"
        );
        assert_eq!(run(&mut engine, &pause, &stop)["result"]["paused"], true);
        let fresh = json!({"id": 4, "op": "workflow", "steps": [{"op": "at", "us": 0}]});
        assert_eq!(run(&mut engine, &fresh, &stop)["ok"], true);
        let r = run(&mut engine, &json!({"id": 4, "op": "resume"}), &stop);
        assert_eq!(r["error"]["code"], "NO_CHECKPOINT");
    }

    #[test]
    fn stop_flag_interrupts_before_first_step() {
        let mut engine = Engine::new();
        let cmd = json!({"id": 5, "op": "workflow", "steps": [{"op": "at", "us": 0}]});
        let r = run(&mut engine, &cmd, &AtomicBool::new(true));
        assert_eq!(r["ok"], false);
        assert_eq!(r["error"]["code"], "INTERRUPTED");
        assert_eq!(r["error"]["details"]["pc"], 0);
        assert_eq!(r["error"]["details"]["retrySafe"], false);
    }
}
