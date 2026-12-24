//! The commands of an agent, and the answers of the person.
//!
//! An agent reads, plans, runs planned steps and finishes. It has no command
//! to approve, to open a path by itself or to put a file anywhere but in the
//! job's own folder. What a step may touch comes from the plan, and Nexus
//! writes the plan's words itself.

use super::job::{Ask, Entry, InFile, Output, Status, Step, StepState, Store, MAX_FILES};
use super::office::{Doc, Kind, Mode, Row};
use super::private::{Fact, Shield};
use super::recalc;
use super::{io_fail, now_ms, write_new, write_private, Fail};
use crate::{docgen, human_approval};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

pub const MAX_FILE: usize = 25 * 1024 * 1024;
const MAX_STEPS: usize = 40;
const MAX_PLANS: u32 = 8;
/// Below the shortest time limit that an MCP client is known to use.
const HOLD: Duration = Duration::from_secs(45);

struct Action {
    name: &'static str,
    args: &'static [&'static str],
    /// Reaches outside the job's folder, so the person decides.
    person: bool,
    about: &'static str,
}

const ACTIONS: &[Action] = &[
    Action {
        name: "fill_form",
        args: &["file", "output"],
        person: false,
        about: "Fill the empty places of a Word, Excel or PowerPoint form. Printed words never change. app_run takes `fills`.",
    },
    Action {
        name: "rewrite",
        args: &["file", "output"],
        person: false,
        about: "Same design, new words: every line of the file must be in `fills` or in `keep`.",
    },
    Action {
        name: "new_file",
        args: &["output"],
        person: false,
        about: "Make a new .docx, .xlsx or .pptx without a template. app_run takes `spec`: \
                docx {title, paragraphs:[{text, style: body|heading}], table:[[..]]}; \
                xlsx {sheetName, rows:[[text or number]]}; pptx {title, slides:[{title, bullets:[..]}]}.",
    },
    Action {
        name: "open_path",
        args: &["path"],
        person: true,
        about: "Read one more file from the person's home folder. The person is asked.",
    },
    Action {
        name: "save_copy",
        args: &["output", "folder"],
        person: true,
        about: "Put a finished file into a folder of the person. The person is asked. Never replaces a file.",
    },
];

/// A file name that is only a name.
pub fn clean_name(name: &str) -> Result<String, Fail> {
    let name = name.trim();
    let ok = !name.is_empty()
        && name.chars().count() <= 120
        && !name.starts_with('.')
        && !name.contains(['/', '\\', '{', '}', '"', '<', '>', '|', ':', '*', '?'])
        && !name.chars().any(char::is_control);
    if ok {
        Ok(name.into())
    } else {
        Err(Fail::new("NAME_INVALID", "This cannot be a file name"))
    }
}

fn home() -> Result<PathBuf, Fail> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .and_then(|h| h.canonicalize().ok())
        .ok_or_else(|| Fail::new("PATH_NOT_ALLOWED", "The home folder is not known"))
}

/// The real path, only inside the home folder and never a hidden place such
/// as `.ssh` or `.config`.
fn own_path(path: &str) -> Result<PathBuf, Fail> {
    let no = || {
        Fail::new(
            "PATH_NOT_ALLOWED",
            "Only an existing, visible file or folder inside the person's home folder",
        )
    };
    let home = home()?;
    let path = match path.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(path),
    };
    if !path.is_absolute() {
        return Err(no());
    }
    let real = path.canonicalize().map_err(|_| no())?;
    let inside = real.strip_prefix(&home).map_err(|_| no())?;
    let hidden = |c: Component| c.as_os_str().to_string_lossy().starts_with('.');
    if inside.components().any(hidden) {
        return Err(no());
    }
    Ok(real)
}

fn text_arg<'a>(v: &'a Value, name: &str) -> Result<&'a str, Fail> {
    v.get(name)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| Fail::new("MALFORMED_INPUT", format!("`{name}` is missing")))
}

/// Every command of an agent comes through here, and so does every word that
/// goes back to it.
pub fn agent_call(store: &Store, id: &str, cmd: &Value) -> Value {
    let op = cmd.get("op").and_then(Value::as_str).unwrap_or("");
    let start = Instant::now();
    let mut waited = Duration::ZERO;
    let over = store.lock().entry(id).map(|e| !e.job.status.running());
    let result = match over {
        Ok(true) => Err(Fail::new("JOB_OVER", "This job has ended: stop now")),
        Err(f) => Err(f),
        Ok(false) => match op {
            "app_look" => look(store, id),
            "app_read" => read(store, id, cmd),
            "app_plan" => plan(store, id, cmd),
            "app_run" => run(store, id, cmd, &mut waited),
            "app_finish" => finish(store, id, cmd),
            _ => Err(Fail::new("UNSUPPORTED_OP", "Unknown command")),
        },
    };
    let (mut reply, outcome) = match result {
        Ok(v) => (v, "ok"),
        Err(f) => (f.reply(), f.code),
    };
    if outcome == "ok" {
        reply["ok"] = json!(true);
    }
    let ms = (start.elapsed().saturating_sub(waited)).as_secs_f64() * 1000.0;
    let step = cmd.get("step").and_then(Value::as_str).unwrap_or("");
    let step = if step.len() <= 4 { step } else { "" };
    store.log(id, op, step, outcome, ms);
    let hidden = store.change(id, |e| {
        e.job.calls += 1;
        e.job.nexus_ms += ms;
        let new = &e.job.notes[e.job.notes_read..];
        if !new.is_empty() {
            reply["personSays"] = json!(new);
            e.job.notes_read = e.job.notes.len();
        }
        e.live.shield.hide_all(&mut reply);
        Ok(())
    });
    match hidden {
        Ok(()) => reply,
        // Nothing leaves that was not looked at.
        Err(f) => f.reply(),
    }
}

fn look(store: &Store, id: &str) -> Result<Value, Fail> {
    let mut st = store.lock();
    let facts: Vec<String> = st.facts.iter().map(|f| f.name.clone()).collect();
    let e = st.entry(id)?;
    e.job.notes_read = e.job.notes.len();
    let files: Vec<Value> = e
        .job
        .files
        .iter()
        .map(|f| json!({"id": f.id, "name": f.name, "bytes": f.size}))
        .collect();
    let made: Vec<&str> = e.job.outputs.iter().map(|o| o.name.as_str()).collect();
    let actions: Vec<Value> = ACTIONS
        .iter()
        .map(
            |a| json!({"action": a.name, "args": a.args, "asksPerson": a.person, "about": a.about}),
        )
        .collect();
    Ok(json!({
        "job": e.job.task,
        "laterWords": e.job.notes,
        "files": files,
        "alreadyMade": made,
        "savedDetails": facts,
        "actions": actions,
    }))
}

fn job_file(e: &Entry, fid: &str) -> Result<InFile, Fail> {
    e.job
        .files
        .iter()
        .find(|f| f.id == fid)
        .cloned()
        .ok_or_else(|| Fail::new("FILE_UNKNOWN", "There is no file with this id in the job"))
}

fn read(store: &Store, id: &str, cmd: &Value) -> Result<Value, Fail> {
    let fid = text_arg(cmd, "file")?;
    let from = cmd.get("from").and_then(Value::as_u64).unwrap_or(0) as usize;
    let file = job_file(store.lock().entry(id)?, fid)?;
    let bytes = std::fs::read(store.job_dir(id).join("in").join(&file.id)).map_err(io_fail)?;
    if let Some(kind) = Kind::of(&file.name) {
        return Ok(Doc::open(&bytes, kind)?.view(from));
    }
    let ending = file.name.rsplit('.').next().unwrap_or("").to_lowercase();
    if !matches!(ending.as_str(), "txt" | "csv" | "md" | "json" | "tsv") {
        return Err(Fail::new(
            "FILE_KIND_UNKNOWN",
            "Nexus reads .docx, .xlsx, .pptx, .txt, .csv, .md and .json so far, not this kind",
        ));
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| Fail::new("FILE_UNREADABLE", "The file is not UTF-8 text"))?;
    const CHARS: usize = 60_000;
    let page: String = text.chars().skip(from).take(CHARS).collect();
    let mut out = json!({"text": page});
    if text.chars().count() > from + CHARS {
        out["more"] = json!({"from": from + CHARS});
    }
    Ok(out)
}

fn says(action: &str, a: &BTreeMap<String, String>, e: &Entry) -> String {
    let get = |k: &str| a.get(k).cloned().unwrap_or_default();
    let file = job_file(e, &get("file"))
        .map(|f| f.name)
        .unwrap_or_default();
    match action {
        "fill_form" => format!(
            "“{file}” ki khaali jagah bharna, nayi file “{}”. Chhape hue shabd nahi badlenge.",
            get("output")
        ),
        "rewrite" => format!(
            "“{file}” ke design mein naya text, nayi file “{}”. Asli file waisi hi rahegi.",
            get("output")
        ),
        "new_file" => format!("Nayi file “{}” banana", get("output")),
        "open_path" => format!("Aapke computer se “{}” padhna", get("path")),
        "save_copy" => format!(
            "“{}” ki copy “{}” mein rakhna",
            get("output"),
            get("folder")
        ),
        _ => String::new(),
    }
}

fn plan(store: &Store, id: &str, cmd: &Value) -> Result<Value, Fail> {
    let title = text_arg(cmd, "title")?
        .chars()
        .take(120)
        .collect::<String>();
    let steps = cmd
        .get("steps")
        .and_then(Value::as_array)
        .filter(|s| !s.is_empty() && s.len() <= MAX_STEPS)
        .ok_or_else(|| {
            Fail::new(
                "PLAN_INVALID",
                format!("`steps` needs 1 to {MAX_STEPS} steps"),
            )
        })?;
    let shield = store.lock().entry(id)?.live.shield.clone();
    store.change(id, |e| {
        if e.job.ask.is_some() || e.job.steps.iter().any(|s| s.state == StepState::Running) {
            return Err(Fail::new("PLAN_IN_USE", "A step runs or waits for the person"));
        }
        if e.job.plans >= MAX_PLANS {
            return Err(Fail::new("PLAN_INVALID", "Too many new plans for one job"));
        }
        let mut list: Vec<Step> = e
            .job
            .steps
            .iter()
            .filter(|s| matches!(s.state, StepState::Done | StepState::Refused))
            .cloned()
            .collect();
        let mut made: Vec<String> = e.job.outputs.iter().map(|o| o.name.clone()).collect();
        let first = list.len();
        for (n, s) in steps.iter().enumerate() {
            let name = text_arg(s, "action").map_err(|f| f.with(json!({"stepNumber": n + 1})))?;
            let action = ACTIONS.iter().find(|a| a.name == name).ok_or_else(|| {
                Fail::new("PLAN_INVALID", "Unknown action").with(json!({"stepNumber": n + 1}))
            })?;
            let args = step_args(action, s, e, &shield, &mut made)
                .map_err(|f| f.with(json!({"stepNumber": n + 1})))?;
            let why = s.get("why").and_then(Value::as_str).unwrap_or("");
            list.push(Step {
                id: format!("{}", first + n + 1),
                action: name.into(),
                says: says(name, &args, e),
                args,
                why: why.chars().take(300).collect(),
                needs_person: action.person,
                state: StepState::Planned,
                ms: None,
            });
        }
        e.job.title = title;
        e.job.plans += 1;
        e.job.steps = list;
        if e.job.plan_first {
            e.job.ask = Some(Ask::Plan);
        } else {
            e.job.status = Status::Working;
        }
        let ids: Vec<Value> = e.job.steps[first..]
            .iter()
            .map(|s| json!({"step": s.id, "action": s.action}))
            .collect();
        Ok(json!({"steps": ids, "personReadsFirst": e.job.plan_first,
                  "next": "Call app_run for each step, in order. It waits for the person where it has to."}))
    })
}

fn step_args(
    action: &Action,
    s: &Value,
    e: &Entry,
    shield: &Shield,
    made: &mut Vec<String>,
) -> Result<BTreeMap<String, String>, Fail> {
    let mut out = BTreeMap::new();
    for arg in action.args {
        let given = text_arg(s, arg)?;
        // A path may hold a private word that the AI knows only by its token.
        let given = match shield.reveal(&json!(given), &mut Vec::new())? {
            Value::String(s) if *arg != "output" => s,
            _ => given.to_string(),
        };
        let value = match *arg {
            "file" => {
                let f = job_file(e, &given)?;
                if Kind::of(&f.name).is_none() {
                    return Err(Fail::new(
                        "FILE_KIND_UNKNOWN",
                        "Only .docx, .xlsx and .pptx files can be filled",
                    ));
                }
                f.id
            }
            "output" => {
                let name = clean_name(&given)?;
                let kind = Kind::of(&name).ok_or_else(|| {
                    Fail::new("NAME_INVALID", "`output` must end in .docx, .xlsx or .pptx")
                })?;
                if action.name == "save_copy" {
                    if !made.contains(&name) {
                        return Err(Fail::new(
                            "PLAN_INVALID",
                            "save_copy needs an `output` that an earlier step makes",
                        ));
                    }
                } else {
                    let from = s.get("file").and_then(Value::as_str);
                    if let Some(f) = from.filter(|_| action.name != "new_file") {
                        if Kind::of(&job_file(e, f)?.name) != Some(kind) {
                            return Err(Fail::new(
                                "NAME_INVALID",
                                "`output` must have the same ending as the file it comes from",
                            ));
                        }
                    }
                    made.push(name.clone());
                }
                name
            }
            _ => {
                let real = own_path(&given)?;
                if real.is_dir() != (*arg == "folder") {
                    return Err(Fail::new("PATH_NOT_ALLOWED", "Not the right kind of path"));
                }
                let text = real
                    .to_str()
                    .ok_or_else(|| Fail::new("PATH_NOT_ALLOWED", "The path is not plain text"))?
                    .to_string();
                if e.job.denied.contains(&format!("{} {text}", action.name)) {
                    return Err(Fail::new(
                        "PERSON_SAID_NO",
                        "The person said no to this already",
                    ));
                }
                text
            }
        };
        out.insert((*arg).to_string(), value);
    }
    Ok(out)
}

fn waiting() -> Value {
    json!({"waiting": "person",
           "next": "The person has not answered yet. Call app_run again with only this `step`."})
}

fn run(store: &Store, id: &str, cmd: &Value, waited: &mut Duration) -> Result<Value, Fail> {
    let sid = text_arg(cmd, "step")?.to_string();
    let hold = Instant::now();
    let over = || Fail::new("JOB_OVER", "This job has ended: stop now");
    // One question at a time: another step may wait for the person.
    let free = store.wait(HOLD, |st| {
        let e = st.entry(id).ok()?;
        let mine = e
            .job
            .steps
            .iter()
            .any(|s| s.id == sid && s.state == StepState::Asking);
        (e.job.ask.is_none() || mine || !e.job.status.running()).then_some(())
    });
    *waited += hold.elapsed();
    if free.is_none() {
        return Ok(waiting());
    }
    let start = store.change(id, |e| {
        if !e.job.status.running() {
            return Err(over());
        }
        if let Some(r) = e.live.results.remove(&sid) {
            return Ok(Next::Result(r));
        }
        let confined = e.live.confined;
        let step = e
            .job
            .steps
            .iter_mut()
            .find(|s| s.id == sid)
            .ok_or_else(|| Fail::new("STEP_NOT_IN_PLAN", "The plan has no such step"))?;
        match step.state {
            StepState::Done => return Err(Fail::new("STEP_ALREADY_DONE", "This step is done")),
            StepState::Refused => return Err(said_no()),
            StepState::Asking | StepState::Running => return Ok(Next::Wait),
            StepState::Planned => {}
        }
        if step.needs_person {
            if !confined {
                return Err(Fail::new(
                    "PERSON_MUST_APPROVE_ELSEWHERE",
                    "This agent could press the button itself, so Nexus takes no yes on the page for it. Finish without this step and tell the person",
                ));
            }
            step.state = StepState::Asking;
            e.job.ask = Some(Ask::Permission { step: sid.clone() });
            e.live.waiting.insert(sid.clone(), cmd.clone());
            return Ok(Next::Wait);
        }
        let mut labels = Vec::new();
        e.live.shield.open_questions(cmd, &mut labels);
        if !labels.is_empty() {
            step.state = StepState::Asking;
            let labels = labels
                .iter()
                .map(|l| l.split_once(':').map_or(l.as_str(), |x| x.1).trim().to_string())
                .collect();
            e.job.ask = Some(Ask::Values {
                step: sid.clone(),
                labels,
            });
            e.live.waiting.insert(sid.clone(), cmd.clone());
            return Ok(Next::Wait);
        }
        step.state = StepState::Running;
        Ok(Next::Go)
    })?;
    match start {
        Next::Go => execute(store, id, &sid, cmd),
        Next::Result(r) => r,
        Next::Wait => {
            let hold = Instant::now();
            let got = store.wait(HOLD, |st| {
                let e = st.entry(id).ok()?;
                if !e.job.status.running() {
                    return Some(Err(over()));
                }
                e.live.results.remove(&sid)
            });
            *waited += hold.elapsed();
            got.unwrap_or_else(|| Ok(waiting()))
        }
    }
}

enum Next {
    Go,
    Wait,
    Result(Result<Value, Fail>),
}

fn said_no() -> Fail {
    Fail::new(
        "PERSON_SAID_NO",
        "The person said no to this step. Go on without it, do not ask again",
    )
}

fn execute(store: &Store, id: &str, sid: &str, input: &Value) -> Result<Value, Fail> {
    let start = Instant::now();
    let (step, shield, file) = {
        let mut st = store.lock();
        let e = st.entry(id)?;
        let step = e.job.steps.iter().find(|s| s.id == sid).cloned();
        let step =
            step.ok_or_else(|| Fail::new("STEP_NOT_IN_PLAN", "The plan has no such step"))?;
        let file = step.args.get("file").map(|f| job_file(e, f)).transpose()?;
        (step, e.live.shield.clone(), file)
    };
    let done = act(store, id, &step, input, &shield, file.as_ref());
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    store.change(id, |e| {
        let Some(s) = e.job.steps.iter_mut().find(|s| s.id == sid) else {
            return Err(Fail::new("STEP_NOT_IN_PLAN", "The plan has no such step"));
        };
        match done {
            Ok((reply, made)) => {
                s.state = StepState::Done;
                s.ms = Some(ms);
                match made {
                    Some(Made::Output(o)) => {
                        e.job.outputs.retain(|x| x.name != o.name);
                        e.job.outputs.push(o);
                    }
                    Some(Made::File(f)) => e.job.files.push(f),
                    None => {}
                }
                Ok(reply)
            }
            Err(f) => {
                s.state = StepState::Planned;
                Err(f)
            }
        }
    })
}

enum Made {
    Output(Output),
    File(InFile),
}

fn strings(v: &Value, name: &str, shield: &Shield) -> Result<Vec<String>, Fail> {
    let Some(list) = v.get(name) else {
        return Ok(Vec::new());
    };
    let bad = || Fail::new("MALFORMED_INPUT", format!("`{name}` must be a list of ids"));
    list.as_array()
        .ok_or_else(bad)?
        .iter()
        .map(|x| match shield.reveal(x, &mut Vec::new())? {
            Value::String(s) => Ok(s),
            _ => Err(bad()),
        })
        .collect()
}

fn act(
    store: &Store,
    id: &str,
    step: &Step,
    input: &Value,
    shield: &Shield,
    file: Option<&InFile>,
) -> Result<(Value, Option<Made>), Fail> {
    let dir = store.job_dir(id);
    let arg = |n: &str| step.args.get(n).cloned().unwrap_or_default();
    match step.action.as_str() {
        "fill_form" | "rewrite" => {
            let file = file.ok_or_else(|| Fail::new("FILE_UNKNOWN", "No file"))?;
            let kind = Kind::of(&file.name).ok_or_else(|| Fail::new("FILE_UNKNOWN", "No file"))?;
            let mode = if step.action == "rewrite" {
                Mode::Rewrite
            } else {
                Mode::Form
            };
            let given = input
                .get("fills")
                .and_then(Value::as_object)
                .ok_or_else(|| {
                    Fail::new("MALFORMED_INPUT", "`fills` must be an object: id to value")
                })?;
            let mut empty = Vec::new();
            let mut fills = Map::new();
            for (k, v) in given {
                let Value::String(place) = shield.reveal(&json!(k), &mut Vec::new())? else {
                    continue;
                };
                let v = shield.reveal(v, &mut empty).map_err(|f| f.at(k))?;
                // Left unanswered: a form place stays empty, an old line must
                // not stay as if it were an answer.
                match (mode, v.is_null()) {
                    (Mode::Form, true) => {}
                    (Mode::Rewrite, true) => {
                        fills.insert(place, json!("________"));
                    }
                    _ => {
                        fills.insert(place, v);
                    }
                }
            }
            if fills.is_empty() && !empty.is_empty() {
                return Err(Fail::new(
                    "NOTHING_TO_FILL",
                    "The person left every value empty",
                ));
            }
            let keep = strings(input, "keep", shield)?;
            let long_ok = strings(input, "longOk", shield)?;
            let unsure = strings(input, "unsure", shield)?;
            let bytes = std::fs::read(dir.join("in").join(&file.id)).map_err(io_fail)?;
            let filled = Doc::open(&bytes, kind)?.fill(mode, &fills, &keep, &long_ok)?;
            let mut notes = filled.notes;
            for l in &long_ok {
                if let Some(r) = filled.rows.iter().find(|r| r.id == *l) {
                    notes.push(format!(
                        "“{}” lamba hai, box se bahar toh nahi gaya dekh lein",
                        r.place
                    ));
                }
            }
            let name = arg("output");
            write_private(&dir.join("out").join(&name), &filled.bytes)?;
            let mut reply = json!({"done": true, "output": name, "filled": filled.rows.len(),
                               "leftEmpty": empty, "oldLinesKept": filled.kept.len()});
            let mut results = Vec::new();
            if kind == Kind::Excel {
                let checked = recalc::check(&filled.bytes);
                if !checked.note.is_empty() {
                    notes.push(checked.note);
                    // A result can give a private value away, so the AI gets
                    // only the names of the cells that end in an error.
                    reply["formulas"] =
                        json!({"workedOut": checked.rows.len(), "errors": checked.errors});
                }
                if !checked.errors.is_empty() {
                    notes.push(format!(
                        "In khaano mein galti aa rahi hai: {}",
                        checked.errors.join(", ")
                    ));
                }
                results = checked.rows;
            }
            Ok((
                reply,
                Some(Made::Output(Output {
                    size: filled.bytes.len(),
                    sha256: human_approval::hex(&human_approval::sha256(&filled.bytes)),
                    name,
                    rows: filled.rows,
                    kept: filled.kept,
                    notes,
                    results,
                    empty,
                    unsure,
                })),
            ))
        }
        "new_file" => {
            let mut empty = Vec::new();
            let spec = input
                .get("spec")
                .filter(|s| s.is_object())
                .ok_or_else(|| Fail::new("MALFORMED_INPUT", "`spec` must be an object"))?;
            let spec = blank_nulls(shield.reveal(spec, &mut empty)?);
            let name = arg("output");
            // The parser's own message can hold a value, so it is not used.
            let bad = |_| {
                Fail::new(
                    "VALUE_NOT_UNDERSTOOD",
                    "`spec` does not have the form that app_look describes",
                )
            };
            let bytes = match Kind::of(&name) {
                Some(Kind::Word) => {
                    docgen::gen_docx(&serde_json::from_value(spec.clone()).map_err(bad)?)
                }
                Some(Kind::Excel) => {
                    docgen::gen_xlsx(&serde_json::from_value(spec.clone()).map_err(bad)?)
                }
                Some(Kind::Slides) => {
                    docgen::gen_pptx(&serde_json::from_value(spec.clone()).map_err(bad)?)
                }
                None => return Err(Fail::new("NAME_INVALID", "Unknown ending")),
            };
            let mut rows = Vec::new();
            all_texts(&spec, &mut rows);
            write_private(&dir.join("out").join(&name), &bytes)?;
            Ok((
                json!({"done": true, "output": name, "leftEmpty": empty}),
                Some(Made::Output(Output {
                    size: bytes.len(),
                    sha256: human_approval::hex(&human_approval::sha256(&bytes)),
                    name,
                    rows,
                    kept: Vec::new(),
                    notes: Vec::new(),
                    results: Vec::new(),
                    empty,
                    unsure: Vec::new(),
                })),
            ))
        }
        "open_path" => {
            // The same check again: the path can have changed since the plan.
            let real = own_path(&arg("path"))?;
            if real.to_str() != Some(arg("path").as_str()) || !real.is_file() {
                return Err(Fail::new("PATH_NOT_ALLOWED", "The file is no longer there"));
            }
            let size = std::fs::metadata(&real).map_err(io_fail)?.len();
            if size > MAX_FILE as u64 {
                return Err(Fail::new("FILE_TOO_BIG", "The file is larger than 25 MB"));
            }
            let bytes = std::fs::read(&real).map_err(io_fail)?;
            let name = real.file_name().and_then(|n| n.to_str()).unwrap_or("file");
            let n = store.lock().entry(id)?.job.files.len() + 1;
            if n > MAX_FILES {
                return Err(Fail::new("FILE_TOO_BIG", "The job has too many files"));
            }
            let f = InFile {
                id: format!("f{n}"),
                name: clean_name(name)?,
                size: bytes.len(),
            };
            write_private(&dir.join("in").join(&f.id), &bytes)?;
            Ok((
                json!({"done": true, "file": f.id, "name": f.name}),
                Some(Made::File(f)),
            ))
        }
        "save_copy" => {
            let folder = own_path(&arg("folder"))?;
            if folder.to_str() != Some(arg("folder").as_str()) || !folder.is_dir() {
                return Err(Fail::new(
                    "PATH_NOT_ALLOWED",
                    "The folder is no longer there",
                ));
            }
            let name = arg("output");
            let bytes = std::fs::read(dir.join("out").join(&name)).map_err(io_fail)?;
            let saved = save_beside(&folder, &name, &bytes)?;
            Ok((json!({"done": true, "savedAs": saved}), None))
        }
        _ => Err(Fail::new("STEP_NOT_IN_PLAN", "Unknown action")),
    }
}

/// `name`, or `name (2)` and so on. An existing file is never replaced.
fn save_beside(folder: &Path, name: &str, bytes: &[u8]) -> Result<String, Fail> {
    let (stem, ending) = name.rsplit_once('.').unwrap_or((name, ""));
    for n in 1..100 {
        let try_name = if n == 1 {
            name.to_string()
        } else {
            format!("{stem} ({n}).{ending}")
        };
        match write_new(&folder.join(&try_name), bytes) {
            Ok(()) => return Ok(try_name),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => break,
        }
    }
    Err(Fail::new(
        "PATH_NOT_ALLOWED",
        "Nexus could not write into this folder",
    ))
}

fn blank_nulls(v: Value) -> Value {
    match v {
        Value::Null => json!("________"),
        Value::Array(a) => a.into_iter().map(blank_nulls).collect(),
        Value::Object(o) => o.into_iter().map(|(k, v)| (k, blank_nulls(v))).collect(),
        v => v,
    }
}

fn all_texts(v: &Value, out: &mut Vec<Row>) {
    match v {
        Value::String(s) if !s.trim().is_empty() => out.push(Row {
            id: String::new(),
            place: String::new(),
            value: s.clone(),
        }),
        Value::Number(n) => out.push(Row {
            id: String::new(),
            place: String::new(),
            value: n.to_string(),
        }),
        Value::Array(a) => a.iter().for_each(|x| all_texts(x, out)),
        Value::Object(o) => o
            .iter()
            .filter(|(k, _)| !matches!(k.as_str(), "style" | "fill" | "x" | "y" | "w" | "h"))
            .for_each(|(_, x)| all_texts(x, out)),
        _ => {}
    }
}

fn finish(store: &Store, id: &str, cmd: &Value) -> Result<Value, Fail> {
    let summary: String = text_arg(cmd, "summary")?.chars().take(1_000).collect();
    let could_not = cmd.get("couldNot").and_then(Value::as_bool) == Some(true);
    store.change(id, |e| {
        if e.job.notes_read < e.job.notes.len() {
            return Err(Fail::new(
                "PERSON_ADDED_WORDS",
                "The person wrote something new: read `personSays` and act on it first",
            ));
        }
        let open = |s: &&Step| !matches!(s.state, StepState::Done | StepState::Refused);
        let left: Vec<&str> = e.job.steps.iter().filter(open).map(|s| s.id.as_str()).collect();
        if e.job.ask.is_some() || (!left.is_empty() && !could_not) {
            return Err(Fail::new(
                "STEPS_LEFT",
                "Run these steps first, or send couldNot: true and say in the summary what is missing",
            )
            .with(json!({"steps": left})));
        }
        e.job.message = summary;
        e.job.ended_ms = Some(now_ms());
        e.job.status = if !e.job.outputs.is_empty() {
            Status::Review
        } else if could_not {
            Status::Failed
        } else {
            Status::Done
        };
        Ok(json!({"finished": true}))
    })
}

// What the person does on the page. No agent command leads here.

pub fn answer(store: &Store, id: &str, v: &Value) -> Result<(), Fail> {
    let yes = v.get("yes").and_then(Value::as_bool) == Some(true);
    let gone = || Fail::new("NOTHING_ASKED", "Yeh sawaal ab khula nahi hai");
    let mut new_facts = Vec::new();
    let go = store.change(id, |e| {
        let ask = e.job.ask.clone().ok_or_else(gone)?;
        let sid = match &ask {
            Ask::Plan => "plan",
            Ask::Permission { step } | Ask::Values { step, .. } => step.as_str(),
        };
        // The answer names what it answers: a late press fits nothing else.
        if v.get("step").and_then(Value::as_str) != Some(sid) {
            return Err(gone());
        }
        e.job.ask = None;
        match &ask {
            Ask::Plan => {
                if yes {
                    e.job.status = Status::Working;
                } else {
                    e.job.status = Status::Stopped;
                    e.job.message = "Aapne plan roka".into();
                    e.job.ended_ms = Some(now_ms());
                }
                return Ok(None);
            }
            Ask::Permission { .. } if !yes => {
                if let Some(s) = e.job.steps.iter_mut().find(|s| s.id == sid) {
                    s.state = StepState::Refused;
                    let path = s.args.get("path").or(s.args.get("folder"));
                    if let Some(p) = path {
                        e.job.denied.push(format!("{} {p}", s.action));
                    }
                }
                e.live.waiting.remove(sid);
                e.live.results.insert(sid.into(), Err(said_no()));
                return Ok(None);
            }
            Ask::Permission { .. } => {}
            Ask::Values { labels, .. } => {
                for l in labels {
                    let given = v
                        .get("values")
                        .and_then(|x| x.get(l))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if !given.is_empty() {
                        super::private::check_fact(&Fact {
                            name: "value".into(),
                            value: given.clone(),
                        })
                        .inspect_err(|_| {
                            // Ask again, with nothing lost.
                            e.job.ask = Some(ask.clone());
                        })?;
                        if v.get("save").and_then(Value::as_bool) == Some(true) {
                            new_facts.push(Fact {
                                name: l.chars().filter(|c| !"{}:".contains(*c)).take(60).collect(),
                                value: given.clone(),
                            });
                        }
                    }
                    e.live.shield.learn(&format!("ask:{l}"), &given);
                }
            }
        }
        if let Some(s) = e.job.steps.iter_mut().find(|s| s.id == sid) {
            s.state = StepState::Running;
        }
        let input = e.live.waiting.remove(sid).ok_or_else(gone)?;
        Ok(Some((sid.to_string(), input)))
    })?;
    if !new_facts.is_empty() {
        let mut all = store.lock().facts.clone();
        for f in new_facts {
            all.retain(|o| !o.name.trim().eq_ignore_ascii_case(f.name.trim()));
            all.push(f);
        }
        store.save_facts(all)?;
    }
    if let Some((sid, input)) = go {
        let result = execute(store, id, &sid, &input);
        store.change(id, |e| {
            e.live.results.insert(sid, result);
            Ok(())
        })?;
    }
    Ok(())
}

/// The person looked at the files and says yes: only now can they be taken.
pub fn approve(store: &Store, id: &str) -> Result<(), Fail> {
    let dir = store.job_dir(id).join("out");
    store.change(id, |e| {
        if e.job.status != Status::Review {
            return Err(Fail::new(
                "NOTHING_ASKED",
                "Is kaam mein dekhne ko kuch nahi hai",
            ));
        }
        for o in &e.job.outputs {
            let bytes = std::fs::read(dir.join(&o.name)).map_err(io_fail)?;
            if human_approval::hex(&human_approval::sha256(&bytes)) != o.sha256 {
                return Err(Fail::new(
                    "FORMAT_CHECK_FAILED",
                    "Yeh file dikhane ke baad badal gayi hai, kaam dobara karein",
                ));
            }
        }
        e.job.status = Status::Done;
        Ok(())
    })?;
    store.log(id, "approve", "", "ok", 0.0);
    Ok(())
}

/// A finished file, for the person only and only after their yes.
pub fn output(store: &Store, id: &str, name: &str) -> Result<Vec<u8>, Fail> {
    let mut st = store.lock();
    let e = st.entry(id)?;
    if e.job.status != Status::Done {
        return Err(Fail::new("NOT_APPROVED", "Pehle file dekh kar haan karein"));
    }
    let o = e.job.outputs.iter().find(|o| o.name == name).cloned();
    drop(st);
    let o = o.ok_or_else(|| Fail::new("FILE_UNKNOWN", "Aisi file is kaam mein nahi hai"))?;
    let bytes = std::fs::read(store.job_dir(id).join("out").join(&o.name)).map_err(io_fail)?;
    if human_approval::hex(&human_approval::sha256(&bytes)) != o.sha256 {
        return Err(Fail::new(
            "FORMAT_CHECK_FAILED",
            "File haan ke baad badal gayi hai",
        ));
    }
    Ok(bytes)
}
