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
