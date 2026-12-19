// In-memory, forward-only instruction stream. No external bytecode loader.
use crate::{engine::Engine, make_error_response};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const OPS: [&str; 6] = ["ping", "discover", "wait", "extract", "assert", "observe"];
struct Program {
    code: Vec<u8>,
    operands: Vec<Value>,
}
impl Program {
    fn compile(cmd: &Value) -> Option<Self> {
        let steps = cmd.get("steps")?.as_array()?;
        if steps.is_empty()
            || steps.len() > 128
            || cmd
                .as_object()?
                .keys()
                .any(|k| !matches!(k.as_str(), "op" | "id" | "steps"))
        {
            return None;
        }
        let mut code = Vec::with_capacity(steps.len() * 5);
        let mut operands = Vec::with_capacity(steps.len());
        let mut prev = 0;
        for step in steps {
            let mut args = step.as_object()?.clone();
            let op = args.remove("op")?;
            let opcode = OPS.iter().position(|s| Some(*s) == op.as_str())?;
            let at = match args.remove("atUs") {
                None => prev,
                Some(x) => x.as_u64()?,
            };
            if at < prev || at > 5_000_000 || args.contains_key("id") {
                return None;
            }
            if let Some(ms) = args.get("timeoutMs") {
                if !matches!(ms.as_u64(), Some(10..=60000)) {
                    return None;
                }
            }
            // Keep this observation-only interface narrower than the normal CLI.
            let allowed: &[&str] = match OPS[opcode] {
                "ping" => &[],
                "observe" => &["since", "force"],
                "discover" => &["delta", "limit"],
                "wait" => &["event", "target", "text", "state"],
                "extract" => &["target", "maxBytes"],
                "assert" => &["target", "equals", "contains", "visible"],
                _ => return None,
            };
            if args
                .keys()
                .any(|key| key != "timeoutMs" && !allowed.contains(&key.as_str()))
            {
                return None;
            }
            if matches!(OPS[opcode], "extract" | "assert")
                && args.get("target").and_then(Value::as_str).is_none()
            {
                return None;
            }
            prev = at;
            code.push(opcode as u8);
            code.extend_from_slice(&(at as u32).to_le_bytes());
            operands.push(Value::Object(args));
        }
        Some(Self { code, operands })
    }
}
pub fn run(engine: &mut Engine, cmd: &Value, stop: &AtomicBool) -> Value {
    let fail = |code, msg, i| {
        make_error_response(
            cmd.get("id").cloned(),
            Some("program"),
            code,
            msg,
            Some(json!({"completed":i})),
        )
    };
    let Some(program) = Program::compile(cmd) else {
        return fail("MALFORMED_INPUT", "Invalid observation program", 0);
    };
    let start = Instant::now();
    let origin = mono_ns();
    let mut last = Value::Null;
    let mut late = 0;
    let n = program.operands.len();
    for (i, (inst, mut args)) in program
        .code
        .as_chunks::<5>()
        .0
        .iter()
        .zip(program.operands)
        .enumerate()
    {
        let offset = u32::from_le_bytes(inst[1..].try_into().unwrap());
        let deadline = origin + u64::from(offset) * 1000;
        if !scheduled(deadline, stop, engine.precision) {
            return fail("SESSION_CLOSED", "Interrupted or clock unavailable", i);
        }
        if offset > 0 {
            late = late.max(u128::from((mono_ns() - deadline) / 1000));
        }
        args["op"] = json!(OPS[inst[0] as usize]);
        let remaining = 10000 - start.elapsed().as_millis().min(10000) as u64;
        if remaining < 10 {
            return fail("TIMEOUT", "Program deadline exceeded", i);
        }
        let ms = match args.get("timeoutMs") {
            None => 5000,
            Some(v) => match v.as_u64() {
                Some(x @ 10..=60000) => x,
                _ => return fail("MALFORMED_INPUT", "Invalid timeout", i),
            },
        };
        args["timeoutMs"] = json!(ms.min(remaining));
        let mut result = engine.execute(&args);
        if result["ok"] != true {
            return fail("PROGRAM_FAILED", "Observation failed", i);
        }
        if start.elapsed() > Duration::from_secs(10) {
            return fail("TIMEOUT", "Program deadline exceeded", i + 1);
        }
        last = result["result"].take();
    }
    json!({"id":cmd["id"],"op":"program","ok":true,"modelCalls":0,"result":{"completed":n,"maxLatenessUs":late,"last":last}})
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preflight() {
        for op in [
            "exit", "replay", "fill", "program", "click", "navigate", "eval",
        ] {
            assert!(Program::compile(&json!({"steps":[{"op":"ping"},{"op":op}]})).is_none());
        }
        assert!(Program::compile(
            &json!({"steps":[{"op":"ping","atUs":2},{"op":"ping","atUs":1}]})
        )
        .is_none());
    }
    #[test]
    fn scheduled() {
        let start = Instant::now();
        let r = run(
            &mut Engine::new(),
            &json!({"steps":[{"op":"ping","atUs":1000}]}),
            &AtomicBool::new(false),
        );
        assert_eq!(r["result"]["last"]["pong"], true);
        assert!(start.elapsed() >= Duration::from_micros(1000));
    }
    #[test]
    fn interrupt() {
        assert_eq!(
            run(
                &mut Engine::new(),
                &json!({"steps":[{"op":"ping"}]}),
                &AtomicBool::new(true)
            )["ok"],
            false
        );
    }
}

pub(crate) fn mono_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) },
        0
    );
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

// Absolute slices keep signal cancellation bounded without accumulating drift.
pub(crate) fn until(deadline: u64, stop: &AtomicBool) -> bool {
    while !stop.load(Ordering::Relaxed) {
        let now = mono_ns();
        if now >= deadline {
            return true;
        }
        let next = deadline.min(now + 10_000_000);
        let ts = libc::timespec {
            tv_sec: (next / 1_000_000_000) as _,
            tv_nsec: (next % 1_000_000_000) as _,
        };
        let rc = unsafe {
            libc::clock_nanosleep(
                libc::CLOCK_MONOTONIC,
                libc::TIMER_ABSTIME,
                &ts,
                std::ptr::null_mut(),
            )
        };
        if rc != 0 && rc != libc::EINTR {
            return false;
        }
    }
    false
}

// Linux timer slack is per thread. Restore it before dispatch or launching Chrome.
pub(crate) fn scheduled(deadline: u64, stop: &AtomicBool, precision: bool) -> bool {
    if !precision || mono_ns() >= deadline {
        return until(deadline, stop);
    }
    let saved = unsafe { libc::prctl(libc::PR_GET_TIMERSLACK) };
    if saved <= 0 || unsafe { libc::prctl(libc::PR_SET_TIMERSLACK, 1 as libc::c_ulong) } != 0 {
        return false;
    }
    let ok = until(deadline, stop);
    let restored = unsafe { libc::prctl(libc::PR_SET_TIMERSLACK, saved as libc::c_ulong) };
    restored == 0 && ok
}

#[test]
fn restores_thread_slack_on_success_and_cancellation() {
    let orig = unsafe { libc::prctl(libc::PR_GET_TIMERSLACK) };
    for cancelled in [false, true] {
        assert_eq!(
            scheduled(mono_ns() + 2_000_000, &AtomicBool::new(cancelled), true),
            !cancelled
        );
        assert_eq!(unsafe { libc::prctl(libc::PR_GET_TIMERSLACK) }, orig);
    }
}
