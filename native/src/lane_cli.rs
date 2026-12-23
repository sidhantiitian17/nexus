//! `nexus lane learn|run`: the experiment's own commands (docs/LANE.md).

use crate::lane::{self, stop, Inputs, Request, Stop, Task, Wire, Workflow};
use crate::replay_journal::{claim, Claim, ClaimHandle};
use crate::{bundle, engine::Engine};
use serde::Deserialize;
use serde_json::{json, Value};
use std::process::ExitCode;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Lesson {
    task: Task,
    samples: Vec<Inputs>,
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let i = args.iter().position(|a| a == name)?;
    args.get(i + 1).map(String::as_str)
}

fn read<T: serde::de::DeserializeOwned>(args: &[String], name: &str) -> Result<T, Stop> {
    let bad = |why: &str| stop("LANE_INVALID", format!("{name} {why}"));
    let path = flag(args, name).ok_or_else(|| bad("is missing"))?;
    let text = std::fs::read_to_string(path).map_err(|_| bad("cannot be read"))?;
    serde_json::from_str(&text).map_err(|_| bad("is not in the right form"))
}

/// May this request (method, address) leave?
type Gate = Box<dyn Fn(&str, &str) -> bool>;

/// The same rules as for a browser session: with a signed permission its
/// sites, actions and `sends`; without one only pages on this machine.
fn gate(task: &Task, id: Option<&str>) -> Result<Gate, Stop> {
    let Some(id) = id else {
        return Ok(Box::new(|_, url| {
            bundle::send_allowed_unsigned("POST", url)
        }));
    };
    let no = |why: String| stop("LANE_NOT_APPROVED", why);
    let all = bundle::load_bundles(&bundle::bundles_path()).map_err(no)?;
    let b = all
        .into_iter()
        .find(|b| b.id == id)
        .ok_or_else(|| no("No such permission".into()))?;
    let mut words = vec!["navigate", "click", "extract"];
    for s in &task.steps {
        words.push(if s.op == "check" { "click" } else { &s.op });
    }
    let words: Vec<String> = words.into_iter().map(String::from).collect();
    Ok(Box::new(move |method, url| {
        let Ok(u) = url::Url::parse(url) else {
            return false;
        };
        let (Some(h), Some(p)) = (u.host_str(), u.port_or_known_default()) else {
            return false;
        };
        let now = bundle::now_unix();
        words
            .iter()
            .all(|w| b.authorize_origin(w, u.scheme(), h, p, now).is_ok())
            && bundle::send_allowed(&b.manifest, method, url)
    }))
}

fn learn(args: &[String]) -> Result<Value, Stop> {
    let l: Lesson = read(args, "--file")?;
    let id = flag(args, "--bundle");
    let allow = gate(&l.task, id)?;
    let mut e = Engine::new();
    e.bundle_id = id.map(str::to_string);
    let w = e.lane_learn(&l.task, &l.samples, &allow);
    e.execute(&json!({"id": "x", "op": "exit"}));
    Ok(json!({"ok": true, "workflow": w?}))
}

fn run(args: &[String]) -> Result<Value, Stop> {
    let w: Workflow = read(args, "--file")?;
    let inputs: Inputs = flag(args, "--inputs")
        .and_then(|t| serde_json::from_str(t).ok())
        .ok_or_else(|| stop("LANE_INVALID", "--inputs needs {\"name\":\"value\"}"))?;
    let allow = gate(&w.task, flag(args, "--bundle"))?;
    let key = flag(args, "--key").filter(|k| !k.is_empty() && k.len() <= 128);
    let mut held: Option<ClaimHandle> = None;
    let mut once = |r: &Request| {
        let key = key.ok_or_else(|| stop("LANE_KEY_MISSING", "A task that sends needs --key"))?;
        // Not the request itself: a page's fresh token would make every run a
        // new one.
        let what = json!([w.shape, w.task, inputs, r.method]).to_string();
        let dir = bundle::bundles_path().with_file_name("lane-journal");
        match claim(&dir, key, &lane::sha256_hex(what.as_bytes())) {
            Claim::Fresh(h) => {
                held = Some(h);
                Ok(())
            }
            Claim::Duplicate { prior_outcome } => Err(Stop {
                code: "LANE_ALREADY_RUN",
                why: format!("This key was used before; its outcome: {prior_outcome}"),
                sent: true,
            }),
            Claim::Conflict => Err(stop(
                "LANE_KEY_CONFLICT",
                "This key belongs to another task",
            )),
            _ => Err(stop(
                "LANE_JOURNAL",
                "The record of runs cannot be read or written",
            )),
        }
    };
    let mut wire = Wire {
        allow: &*allow,
        cookies: Default::default(),
        requests: 0,
    };
    let r = lane::run(&w, &inputs, &mut wire, &mut once);
    if let Some(h) = held {
        h.complete(if r.is_ok() { "done" } else { "unknown" });
    }
    r
}

pub fn main(args: &[String]) -> ExitCode {
    let r = match args.first().map(String::as_str) {
        Some("learn") => learn(args),
        Some("run") => run(args),
        _ => Err(stop("LANE_INVALID", "Usage: nexus lane learn --file <lesson.json> [--bundle <id>] | nexus lane run --file <workflow.json> --inputs <json> [--key <key>] [--bundle <id>]")),
    };
    let (v, code) = match r {
        Ok(v) => (v, 0),
        Err(s) => (s.json(), 1),
    };
    println!("{v}");
    if std::env::var_os("NEXUS_LANE_MEM").is_some() {
        // For the measurements: this process's own peak and shared-out memory.
        let find = |file: &str, key: &str| {
            let t = std::fs::read_to_string(file).unwrap_or_default();
            let l = t.lines().find(|l| l.starts_with(key)).unwrap_or("");
            l.split_whitespace().nth(1).unwrap_or("0").to_string()
        };
        eprintln!(
            "{} {}",
            find("/proc/self/status", "VmHWM:"),
            find("/proc/self/smaps_rollup", "Pss:")
        );
    }
    ExitCode::from(code)
}
