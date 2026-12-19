mod artifact;
mod broker;
mod browse;
mod cdp;
mod engine;
mod ir;
mod program;
mod protection;
mod worker;
mod workflow;

use serde_json::{json, Map, Value};
use signal_hook::consts::signal::{SIGINT, SIGTERM};
use signal_hook::flag;
use std::env;
use std::fs::File;
use std::io::{self, Read, Write};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const MAX_STDIN_LINE_BYTES: usize = 1024 * 1024;
const MAX_REPLAY_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_PARAMS_FILE_BYTES: u64 = 1024 * 1024;
const MAX_ERROR_MSG_BYTES: usize = 512;
const MAX_OUTPUT_LINE_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Interactive,
    Jsonl,
    Replay,
    Worker,
    SandboxProbe,
    Help,
}

struct CliOpts {
    mode: Mode,
    compact: bool,
    replay_file: Option<String>,
    params: Map<String, Value>,
    worker_grant: Option<String>,
    fixture_api: bool,
    policy: Option<protection::Policy>,
    precision: bool,
    eager: bool,
}

fn truncate_utf8(input: &str, max_bytes: usize) -> (String, bool) {
    if input.len() <= max_bytes {
        return (input.to_string(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    (input[..end].to_string(), true)
}

fn make_error_obj(code: &str, message: &str, details: Option<Value>) -> Value {
    let (bounded_msg, _) = truncate_utf8(message, MAX_ERROR_MSG_BYTES);
    let mut err = Map::new();
    err.insert("code".to_string(), Value::String(code.to_string()));
    err.insert("message".to_string(), Value::String(bounded_msg));
    err.insert("retryable".to_string(), Value::Bool(false));
    if let Some(d) = details {
        if d.is_object() {
            err.insert("details".to_string(), d);
        }
    }
    Value::Object(err)
}

fn make_error_response(
    id: Option<Value>,
    op: Option<&str>,
    code: &str,
    message: &str,
    details: Option<Value>,
) -> Value {
    json!({
        "ok": false,
        "id": id.unwrap_or(Value::Null),
        "op": op.map(|s| Value::String(s.to_string())).unwrap_or(Value::Null),
        "error": make_error_obj(code, message, details),
        "modelCalls": 0
    })
}

fn write_json_line(out: &mut impl Write, val: &Value) {
    let serialized = match serde_json::to_string(val) {
        Ok(s) => s,
        Err(_) => serde_json::to_string(&make_error_response(
            None,
            None,
            "INTERNAL_ERROR",
            "Failed to serialize response",
            None,
        ))
        .unwrap_or_else(|_| {
            "{\"ok\":false,\"error\":{\"code\":\"INTERNAL_ERROR\",\"message\":\"Serialization error\"}}"
                .to_string()
        }),
    };

    if serialized.len() <= MAX_OUTPUT_LINE_BYTES {
        let _ = writeln!(out, "{}", serialized);
    } else {
        let id = val.get("id").cloned();
        let op = val.get("op").and_then(|v| v.as_str());
        let fallback = make_error_response(
            id,
            op,
            "OUTPUT_TOO_LARGE",
            "Response exceeded maximum output byte limit",
            None,
        );
        let fallback_str = serde_json::to_string(&fallback).unwrap_or_else(|_| {
            "{\"ok\":false,\"error\":{\"code\":\"OUTPUT_TOO_LARGE\",\"message\":\"Response too large\"}}"
                .to_string()
        });
        let _ = writeln!(out, "{}", fallback_str);
    }
    let _ = out.flush();
}

fn write_stderr_error(code: &str, message: &str) {
    let payload = json!({
        "ok": false,
        "error": make_error_obj(code, message, None)
    });
    let mut err = io::stderr().lock();
    write_json_line(&mut err, &payload);
}

fn read_bounded_file(path: &str, max_bytes: u64) -> Result<String, (String, String)> {
    let file = File::open(path).map_err(|_| {
        (
            "MALFORMED_INPUT".to_string(),
            "Failed to open input file".to_string(),
        )
    })?;
    let meta = file.metadata().map_err(|_| {
        (
            "MALFORMED_INPUT".to_string(),
            "Failed to inspect input file".to_string(),
        )
    })?;
    if !meta.is_file() {
        return Err((
            "MALFORMED_INPUT".to_string(),
            "Input path must be a regular file".to_string(),
        ));
    }
    let mut buf = Vec::new();
    let mut limited = file.take(max_bytes + 1);
    limited.read_to_end(&mut buf).map_err(|_| {
        (
            "MALFORMED_INPUT".to_string(),
            "Failed to read input file".to_string(),
        )
    })?;
    if buf.len() as u64 > max_bytes {
        return Err((
            "MALFORMED_INPUT".to_string(),
            "Input file exceeds maximum allowed size".to_string(),
        ));
    }
    String::from_utf8(buf).map_err(|_| {
        (
            "MALFORMED_INPUT".to_string(),
            "Input file must be valid UTF-8".to_string(),
        )
    })
}

fn print_help() {
    let help = "\
Nexus Native Browser Runtime CLI

Usage:
  nexus [options]                     Interactive REPL (TTY) or JSONL stream (piped stdin)
  nexus --jsonl [options]             Strict JSONL request/response streaming on stdin/stdout
  nexus --interactive [options]       Force interactive line prompt mode
  nexus replay <file.jsonl> [options] Deterministic parameterized batch replay (stop on failure)
  nexus --worker <grant>              Run restricted host worker over fd 3/4
  nexus --sandbox-probe               Run browser sandbox diagnostics

Options:
  --interactive, -i        Force interactive line prompt mode
  --human [--pace fast|balanced|conservative]   Pace website actions
  --allow-page URL [--allow-field '#id'] [--allow-click '#id'] [--allow-tab]
  --actions-per-minute N    Session budget for the granted page
  --eager-input-tasks       Opt into earlier page task execution after input
  --scheduler eco|precision Absolute deadline timer configuration
  --fixture-api            Grant only the bundled JSONL health check
  --jsonl                  Force JSONL streaming mode
  --compact                Emit token-saving compact JSON output (JSONL and replay)
  --params <json>          JSON object of replay parameters
  --params-file <file>     JSON file of replay parameters
  --worker <grant>         Execute restricted worker with grant token
  --sandbox-probe          Probe sandbox capabilities and print diagnostics
  --help, -h               Show this help text

Interactive commands:
  open <url> | discover | click <target> | fill <target> <value> | press [target] <key>
  extract <target> [text|value|html] | wait <selector|text|load|networkidle> [arg] [ms]
  assert <target> <equals|contains|matches|visible> [expected] | ping | reset | exit
";
    let mut out = io::stdout().lock();
    let _ = out.write_all(help.as_bytes());
    let _ = out.flush();
}

fn parse_params_object(
    raw: &str,
    source_name: &str,
) -> Result<Map<String, Value>, (String, String)> {
    let val: Value = serde_json::from_str(raw).map_err(|_| {
        (
            "MALFORMED_INPUT".to_string(),
            format!("Invalid JSON in {}", source_name),
        )
    })?;
    match val {
        Value::Object(map) => Ok(map),
        _ => Err((
            "MALFORMED_INPUT".to_string(),
            format!("{} must be a JSON object", source_name),
        )),
    }
}

fn parse_args() -> Result<CliOpts, (String, String)> {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut mode: Option<Mode> = None;
    let mut compact = false;
    let mut replay_file: Option<String> = None;
    let mut params = Map::new();
    let mut config = protection::Config::default();
    let mut precision = false;
    let mut eager = false;
    let bad = || {
        (
            "MALFORMED_INPUT".to_string(),
            "Invalid protection or scheduling options".to_string(),
        )
    };
    let mut fixture_api = false;
    let mut worker_grant: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--help" | "-h" => {
                mode = Some(Mode::Help);
            }
            "--interactive" | "-i" => {
                mode = Some(Mode::Interactive);
            }
            "--eager-input-tasks" => eager = true,
            "--human" => config.human = true,
            "--allow-tab" => config.tab = true,
            "--pace"
            | "--allow-page"
            | "--allow-field"
            | "--allow-click"
            | "--actions-per-minute"
            | "--scheduler" => {
                i += 1;
                let v = args.get(i).ok_or_else(bad)?.clone();
                match arg.as_str() {
                    "--pace" => config.pace = Some(v),
                    "--allow-page" => config.page = Some(v),
                    "--allow-field" => config.field = Some(v),
                    "--allow-click" => config.click = Some(v),
                    "--actions-per-minute" => config.limit = Some(v.parse().map_err(|_| bad())?),
                    _ => {
                        precision = match v.as_str() {
                            "eco" => false,
                            "precision" => true,
                            _ => return Err(bad()),
                        }
                    }
                }
            }
            "--fixture-api" => fixture_api = true,
            "--jsonl" => {
                mode = Some(Mode::Jsonl);
            }
            "--compact" => {
                compact = true;
            }
            "--sandbox-probe" => {
                mode = Some(Mode::SandboxProbe);
            }
            "--worker" => {
                i += 1;
                if i >= args.len() || args[i].is_empty() {
                    return Err((
                        "MALFORMED_INPUT".to_string(),
                        "Missing grant argument for --worker".to_string(),
                    ));
                }
                mode = Some(Mode::Worker);
                worker_grant = Some(args[i].clone());
            }
            "--params" => {
                i += 1;
                if i >= args.len() {
                    return Err((
                        "MALFORMED_INPUT".to_string(),
                        "Missing JSON argument for --params".to_string(),
                    ));
                }
                params = parse_params_object(&args[i], "--params")?;
            }
            "--params-file" => {
                i += 1;
                if i >= args.len() || args[i].is_empty() {
                    return Err((
                        "MALFORMED_INPUT".to_string(),
                        "Missing file path for --params-file".to_string(),
                    ));
                }
                let content = read_bounded_file(&args[i], MAX_PARAMS_FILE_BYTES)?;
                params = parse_params_object(&content, "--params-file")?;
            }
            "replay" if replay_file.is_none() && mode.is_none() => {
                mode = Some(Mode::Replay);
                if i + 1 < args.len() && !args[i + 1].starts_with('-') {
                    i += 1;
                    replay_file = Some(args[i].clone());
                }
            }
            other => {
                if mode == Some(Mode::Replay) && replay_file.is_none() && !other.starts_with('-') {
                    replay_file = Some(other.to_string());
                } else {
                    return Err((
                        "MALFORMED_INPUT".to_string(),
                        format!("Unknown CLI argument: {}", other),
                    ));
                }
            }
        }
        i += 1;
    }

    let resolved_mode = match mode {
        Some(m) => m,
        None => {
            let is_tty = unsafe { libc::isatty(libc::STDIN_FILENO) == 1 };
            if is_tty {
                Mode::Interactive
            } else {
                Mode::Jsonl
            }
        }
    };

    if resolved_mode == Mode::Replay && replay_file.is_none() {
        return Err((
            "MALFORMED_INPUT".to_string(),
            "replay subcommand requires a JSONL file path".to_string(),
        ));
    }

    if fixture_api && resolved_mode != Mode::Jsonl {
        return Err((
            "MALFORMED_INPUT".into(),
            "Fixture API requires JSONL".into(),
        ));
    }
    if eager
        && !matches!(
            resolved_mode,
            Mode::Jsonl | Mode::Interactive | Mode::SandboxProbe
        )
    {
        return Err(bad());
    }
    let policy = config.build().map_err(|_| bad())?;
    if (precision || policy.is_some()) && !matches!(resolved_mode, Mode::Interactive | Mode::Jsonl)
    {
        return Err(bad());
    }
    Ok(CliOpts {
        policy,
        precision,
        eager,
        mode: resolved_mode,
        compact,
        replay_file,
        params,
        worker_grant,
        fixture_api,
    })
}

fn compact_text_payload(payload: &Value) -> Value {
    let Some(obj) = payload.as_object() else {
        return payload.clone();
    };
    let mut out = Map::new();
    out.insert(
        "text".to_string(),
        obj.get("text").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "untrusted".to_string(),
        Value::Bool(
            obj.get("untrusted")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        ),
    );
    if obj.get("truncated").and_then(|v| v.as_bool()) == Some(true) {
        out.insert("truncated".to_string(), Value::Bool(true));
    }
    if obj.get("redacted").and_then(|v| v.as_bool()) == Some(true) {
        out.insert("redacted".to_string(), Value::Bool(true));
    }
    if let Some(redactions) = obj.get("redactions") {
        out.insert("redactions".to_string(), redactions.clone());
    }
    if let Some(redacted_count) = obj.get("redactedCount") {
        out.insert("redactedCount".to_string(), redacted_count.clone());
    }
    Value::Object(out)
}

fn compact_error(err: &Value) -> Value {
    let Some(obj) = err.as_object() else {
        return err.clone();
    };
    let mut out = Map::new();
    if let Some(code) = obj.get("code") {
        out.insert("code".to_string(), code.clone());
    }
    if let Some(msg) = obj.get("message") {
        if let Some(s) = msg.as_str() {
            let (bounded, _) = truncate_utf8(s, MAX_ERROR_MSG_BYTES);
            out.insert("message".to_string(), Value::String(bounded));
        } else {
            out.insert("message".to_string(), msg.clone());
        }
    }
    if obj.get("retryable").and_then(|v| v.as_bool()) == Some(true) {
        out.insert("retryable".to_string(), Value::Bool(true));
    }
    if let Some(details) = obj.get("details").and_then(|v| v.as_object()) {
        const PRESERVED_KEYS: &[&str] = &[
            "failedStep",
            "completedSteps",
            "op",
            "ref",
            "param",
            "count",
            "lineNumber",
        ];
        let mut kept = Map::new();
        for key in PRESERVED_KEYS {
            if let Some(val) = details.get(*key) {
                kept.insert((*key).to_string(), val.clone());
            }
        }
        if !kept.is_empty() {
            out.insert("details".to_string(), Value::Object(kept));
        }
    }
    Value::Object(out)
}

fn compact_discover_element(el: &Value) -> Value {
    let Some(obj) = el.as_object() else {
        return el.clone();
    };
    let mut item = Map::new();
    if let Some(r) = obj.get("ref") {
        item.insert("ref".to_string(), r.clone());
    }
    if let Some(t) = obj.get("tag") {
        item.insert("tag".to_string(), t.clone());
    }
    for key in ["type", "role", "id"] {
        if let Some(v) = obj.get(key) {
            if !v.is_null() && v.as_str() != Some("") {
                item.insert(key.to_string(), v.clone());
            }
        }
    }
    if let Some(label) = obj.get("label") {
        if label.is_object() {
            item.insert("label".to_string(), compact_text_payload(label));
        }
    }
    if let Some(vp) = obj.get("valuePreview") {
        if vp.is_object() {
            item.insert("valuePreview".to_string(), compact_text_payload(vp));
        }
    }
    if obj.get("disabled").and_then(|v| v.as_bool()) == Some(true) {
        item.insert("disabled".to_string(), Value::Bool(true));
    }
    Value::Object(item)
}

fn compact_replay_result(result: &Value) -> Value {
    let empty_vec = Vec::new();
    let steps = result
        .get("steps")
        .and_then(|v| v.as_array())
        .unwrap_or(&empty_vec);

    let mut extractions = Vec::new();
    let mut failures = Vec::new();

    for step in steps {
        let ok = step.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
        let op = step.get("op").and_then(|v| v.as_str());
        if ok && op == Some("extract") {
            if let Some(res) = step.get("result") {
                let mut entry = Map::new();
                if let Some(s) = step.get("step") {
                    entry.insert("step".to_string(), s.clone());
                }
                if let Some(id) = step.get("id") {
                    entry.insert("id".to_string(), id.clone());
                }
                entry.insert("result".to_string(), compact_result(Some("extract"), res));
                extractions.push(Value::Object(entry));
            }
        } else if !ok {
            let mut entry = Map::new();
            if let Some(s) = step.get("step") {
                entry.insert("step".to_string(), s.clone());
            }
            if let Some(id) = step.get("id") {
                entry.insert("id".to_string(), id.clone());
            }
            if let Some(op_val) = step.get("op") {
                entry.insert("op".to_string(), op_val.clone());
            }
            entry.insert("ok".to_string(), Value::Bool(false));
            if let Some(err) = step.get("error") {
                entry.insert("error".to_string(), compact_error(err));
            }
            failures.push(Value::Object(entry));
        }
    }

    let mut out = Map::new();
    out.insert(
        "stepsTotal".to_string(),
        result
            .get("stepsTotal")
            .cloned()
            .unwrap_or_else(|| json!(steps.len())),
    );
    out.insert(
        "stepsCompleted".to_string(),
        result
            .get("stepsCompleted")
            .cloned()
            .unwrap_or_else(|| json!(steps.len())),
    );
    out.insert("extractions".to_string(), Value::Array(extractions));
    if !failures.is_empty() {
        out.insert("failures".to_string(), Value::Array(failures));
    }
    Value::Object(out)
}

fn compact_result(op: Option<&str>, result: &Value) -> Value {
    let Some(obj) = result.as_object() else {
        return result.clone();
    };
    match op {
        Some("ping") => json!({
            "pong": obj.get("pong").and_then(|v| v.as_bool()).unwrap_or(false)
        }),
        Some("exit") => json!({
            "exited": obj.get("exited").and_then(|v| v.as_bool()).unwrap_or(false)
        }),
        Some("reset") => json!({
            "reset": obj.get("reset").and_then(|v| v.as_bool()).unwrap_or(false)
        }),
        Some("navigate") => {
            let mut out = Map::new();
            out.insert(
                "url".to_string(),
                obj.get("url").cloned().unwrap_or(Value::Null),
            );
            out.insert(
                "status".to_string(),
                obj.get("status").cloned().unwrap_or(Value::Null),
            );
            if let Some(title) = obj.get("title") {
                if title.is_object() {
                    out.insert("title".to_string(), compact_text_payload(title));
                }
            }
            Value::Object(out)
        }
        Some("discover") => {
            if obj.contains_key("delta") {
                return Value::Object(obj.clone());
            }
            let elements: Vec<Value> = obj
                .get("elements")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().map(compact_discover_element).collect())
                .unwrap_or_default();
            let count = obj
                .get("count")
                .cloned()
                .unwrap_or_else(|| json!(elements.len()));
            let mut out = Map::new();
            out.insert("count".to_string(), count);
            out.insert("elements".to_string(), Value::Array(elements));
            if obj.get("truncated").and_then(|v| v.as_bool()) == Some(true) {
                out.insert("truncated".to_string(), Value::Bool(true));
            }
            Value::Object(out)
        }
        Some("click") => {
            let mut out = Map::new();
            out.insert(
                "clicked".to_string(),
                Value::Bool(
                    obj.get("clicked")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                ),
            );
            if let Some(sc) = obj.get("stillConnected").and_then(|v| v.as_bool()) {
                out.insert("stillConnected".to_string(), Value::Bool(sc));
            }
            Value::Object(out)
        }
        Some("fill") => {
            let mut out = Map::new();
            out.insert(
                "filled".to_string(),
                Value::Bool(obj.get("filled").and_then(|v| v.as_bool()).unwrap_or(false)),
            );
            if let Some(conf) = obj.get("confirmed").and_then(|v| v.as_bool()) {
                out.insert("confirmed".to_string(), Value::Bool(conf));
            }
            Value::Object(out)
        }
        Some("press") => json!({
            "pressed": obj.get("pressed").cloned().unwrap_or(Value::Null)
        }),
        Some("extract") => {
            let compacted = compact_text_payload(result);
            let mut out = compacted.as_object().cloned().unwrap_or_default();
            out.insert(
                "mode".to_string(),
                obj.get("mode").cloned().unwrap_or(Value::Null),
            );
            Value::Object(out)
        }
        Some("wait") => json!({
            "waited": obj.get("waited").cloned().unwrap_or(Value::Null),
            "satisfied": obj.get("satisfied").and_then(|v| v.as_bool()).unwrap_or(false)
        }),
        Some("assert") => {
            let mut out = Map::new();
            out.insert(
                "passed".to_string(),
                Value::Bool(obj.get("passed").and_then(|v| v.as_bool()).unwrap_or(false)),
            );
            if let Some(vis) = obj.get("visible").and_then(|v| v.as_bool()) {
                out.insert("visible".to_string(), Value::Bool(vis));
            }
            Value::Object(out)
        }
        Some("replay") => compact_replay_result(result),
        _ => result.clone(),
    }
}

fn compact_response(response: &Value) -> Value {
    let Some(obj) = response.as_object() else {
        return response.clone();
    };
    let ok = obj.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
    let op = obj.get("op").and_then(|v| v.as_str());

    let mut out = Map::new();
    out.insert("ok".to_string(), Value::Bool(ok));
    if let Some(id) = obj.get("id") {
        out.insert("id".to_string(), id.clone());
    }
    if let Some(op_val) = obj.get("op") {
        out.insert("op".to_string(), op_val.clone());
    }
    if let Some(mc) = obj.get("modelCalls") {
        out.insert("modelCalls".to_string(), mc.clone());
    }
    if ok {
        if let Some(res) = obj.get("result") {
            out.insert("result".to_string(), compact_result(op, res));
        }
    } else if let Some(err) = obj.get("error") {
        out.insert("error".to_string(), compact_error(err));
    }
    Value::Object(out)
}

fn tokenize_interactive_line(line: &str) -> Result<Vec<String>, (String, String)> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for ch in line.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                current.push(ch);
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            continue;
        }
        if ch.is_whitespace() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(ch);
    }

    if escaped || quote.is_some() {
        return Err((
            "MALFORMED_INPUT".to_string(),
            "Unterminated escape or quote in command".to_string(),
        ));
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    Ok(tokens)
}

fn parse_interactive_input(line: &str) -> Result<Option<Value>, (String, String)> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.starts_with('{') {
        let val: Value = serde_json::from_str(trimmed).map_err(|_| {
            (
                "MALFORMED_INPUT".to_string(),
                "Invalid JSON command".to_string(),
            )
        })?;
        return Ok(Some(val));
    }

    let tokens = tokenize_interactive_line(trimmed)?;
    if tokens.is_empty() {
        return Ok(None);
    }
    let cmd = tokens[0].to_ascii_lowercase();
    let args = &tokens[1..];

    let parsed = match cmd.as_str() {
        "help" | "?" => json!({ "op": "help" }),
        "ping" => json!({ "op": "ping" }),
        "reset" => json!({ "op": "reset" }),
        "exit" | "quit" => json!({ "op": "exit" }),
        "open" | "goto" | "navigate" => {
            if args.is_empty() {
                return Err((
                    "MALFORMED_INPUT".to_string(),
                    "Usage: open <url>".to_string(),
                ));
            }
            json!({ "op": "navigate", "url": args[0] })
        }
        "discover" | "scan" => json!({ "op": "discover" }),
        "click" => {
            if args.is_empty() {
                return Err((
                    "MALFORMED_INPUT".to_string(),
                    "Usage: click <target>".to_string(),
                ));
            }
            json!({ "op": "click", "target": args[0] })
        }
        "fill" => {
            if args.len() < 2 {
                return Err((
                    "MALFORMED_INPUT".to_string(),
                    "Usage: fill <target> <value>".to_string(),
                ));
            }
            json!({ "op": "fill", "target": args[0], "value": args[1..].join(" ") })
        }
        "press" => {
            if args.len() == 1 {
                json!({ "op": "press", "key": args[0] })
            } else if args.len() >= 2 {
                json!({ "op": "press", "target": args[0], "key": args[1] })
            } else {
                return Err((
                    "MALFORMED_INPUT".to_string(),
                    "Usage: press [target] <key>".to_string(),
                ));
            }
        }
        "extract" => {
            if args.is_empty() {
                return Err((
                    "MALFORMED_INPUT".to_string(),
                    "Usage: extract <target> [text|value|html]".to_string(),
                ));
            }
            let mode = args.get(1).map(|s| s.as_str()).unwrap_or("text");
            json!({ "op": "extract", "target": args[0], "mode": mode })
        }
        "wait" => {
            if args.is_empty() {
                return Err((
                    "MALFORMED_INPUT".to_string(),
                    "Usage: wait <selector|text|load|networkidle> [arg] [timeoutMs]".to_string(),
                ));
            }
            let event = args[0].as_str();
            let parse_opt_ms = |idx: usize| -> Result<Option<u64>, (String, String)> {
                if let Some(raw) = args.get(idx) {
                    let n = raw.parse::<u64>().map_err(|_| {
                        (
                            "MALFORMED_INPUT".to_string(),
                            "timeoutMs must be a positive integer".to_string(),
                        )
                    })?;
                    Ok(Some(n))
                } else {
                    Ok(None)
                }
            };
            match event {
                "text" => {
                    if args.len() < 2 {
                        return Err((
                            "MALFORMED_INPUT".to_string(),
                            "Usage: wait text <text> [timeoutMs]".to_string(),
                        ));
                    }
                    let mut obj = json!({ "op": "wait", "event": "text", "text": args[1] });
                    if let Some(ms) = parse_opt_ms(2)? {
                        obj["timeoutMs"] = json!(ms);
                    }
                    obj
                }
                "load" | "domcontentloaded" | "networkidle" | "dom_change" => {
                    let mut obj = json!({ "op": "wait", "event": event });
                    if let Some(ms) = parse_opt_ms(1)? {
                        obj["timeoutMs"] = json!(ms);
                    }
                    obj
                }
                "selector" => {
                    if args.len() < 2 {
                        return Err((
                            "MALFORMED_INPUT".to_string(),
                            "Usage: wait selector <target> [timeoutMs]".to_string(),
                        ));
                    }
                    let mut obj = json!({ "op": "wait", "event": "selector", "target": args[1] });
                    if let Some(ms) = parse_opt_ms(2)? {
                        obj["timeoutMs"] = json!(ms);
                    }
                    obj
                }
                _ => {
                    let mut obj = json!({ "op": "wait", "event": "selector", "target": args[0] });
                    if let Some(ms) = parse_opt_ms(1)? {
                        obj["timeoutMs"] = json!(ms);
                    }
                    obj
                }
            }
        }
        "assert" => {
            if args.len() < 2 {
                return Err((
                    "MALFORMED_INPUT".to_string(),
                    "Usage: assert <target> <equals|contains|matches|visible> [expected]"
                        .to_string(),
                ));
            }
            let target = &args[0];
            let matcher = args[1].as_str();
            match matcher {
                "visible" => {
                    let vis = args.get(2).map(|v| v != "false").unwrap_or(true);
                    json!({ "op": "assert", "target": target, "visible": vis })
                }
                "equals" | "contains" | "matches" => {
                    let expected = args[2..].join(" ");
                    let mut obj = json!({ "op": "assert", "target": target });
                    obj[matcher] = Value::String(expected);
                    obj
                }
                _ => {
                    let expected = args[1..].join(" ");
                    json!({ "op": "assert", "target": target, "equals": expected })
                }
            }
        }
        _ => {
            return Err((
                "UNSUPPORTED_OP".to_string(),
                format!("Unsupported interactive command \"{}\"", cmd),
            ));
        }
    };

    Ok(Some(parsed))
}

fn is_valid_param_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-')
}

fn substitute_string(
    s: &str,
    params: &Map<String, Value>,
) -> Result<Value, (String, String, Option<Value>)> {
    if let Some(inner) = s.strip_prefix("{{").and_then(|r| r.strip_suffix("}}")) {
        if is_valid_param_key(inner) {
            return match params.get(inner) {
                Some(v) if !v.is_null() => Ok(v.clone()),
                _ => Err((
                    "MISSING_PARAM".to_string(),
                    format!("Missing replay parameter \"{}\"", inner),
                    Some(json!({ "param": inner })),
                )),
            };
        }
    }
    if let Some(inner) = s.strip_prefix("${").and_then(|r| r.strip_suffix('}')) {
        if is_valid_param_key(inner) {
            return match params.get(inner) {
                Some(v) if !v.is_null() => Ok(v.clone()),
                _ => Err((
                    "MISSING_PARAM".to_string(),
                    format!("Missing replay parameter \"{}\"", inner),
                    Some(json!({ "param": inner })),
                )),
            };
        }
    }

    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
            if let Some(rel_end) = s[i + 2..].find("}}") {
                let key = &s[i + 2..i + 2 + rel_end];
                if is_valid_param_key(key) {
                    let val = params.get(key).ok_or_else(|| {
                        (
                            "MISSING_PARAM".to_string(),
                            format!("Missing replay parameter \"{}\"", key),
                            Some(json!({ "param": key })),
                        )
                    })?;
                    match val {
                        Value::Object(_) | Value::Array(_) => {
                            return Err((
                                "MALFORMED_INPUT".to_string(),
                                format!(
                                    "Replay parameter \"{}\" cannot be interpolated as object into string",
                                    key
                                ),
                                None,
                            ));
                        }
                        Value::String(st) => out.push_str(st),
                        Value::Number(n) => out.push_str(&n.to_string()),
                        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
                        Value::Null => {
                            return Err((
                                "MISSING_PARAM".to_string(),
                                format!("Missing replay parameter \"{}\"", key),
                                Some(json!({ "param": key })),
                            ));
                        }
                    }
                    i += 2 + rel_end + 2;
                    continue;
                }
            }
        } else if bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
            if let Some(rel_end) = s[i + 2..].find('}') {
                let key = &s[i + 2..i + 2 + rel_end];
                if is_valid_param_key(key) {
                    let val = params.get(key).ok_or_else(|| {
                        (
                            "MISSING_PARAM".to_string(),
                            format!("Missing replay parameter \"{}\"", key),
                            Some(json!({ "param": key })),
                        )
                    })?;
                    match val {
                        Value::Object(_) | Value::Array(_) => {
                            return Err((
                                "MALFORMED_INPUT".to_string(),
                                format!(
                                    "Replay parameter \"{}\" cannot be interpolated as object into string",
                                    key
                                ),
                                None,
                            ));
                        }
                        Value::String(st) => out.push_str(st),
                        Value::Number(n) => out.push_str(&n.to_string()),
                        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
                        Value::Null => {
                            return Err((
                                "MISSING_PARAM".to_string(),
                                format!("Missing replay parameter \"{}\"", key),
                                Some(json!({ "param": key })),
                            ));
                        }
                    }
                    i += 2 + rel_end + 1;
                    continue;
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    Ok(Value::String(out))
}

fn substitute_params(
    val: &Value,
    params: &Map<String, Value>,
) -> Result<Value, (String, String, Option<Value>)> {
    match val {
        Value::String(s) => substitute_string(s, params),
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                out.push(substitute_params(item, params)?);
            }
            Ok(Value::Array(out))
        }
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                out.insert(k.clone(), substitute_params(v, params)?);
            }
            Ok(Value::Object(out))
        }
        other => Ok(other.clone()),
    }
}

fn parse_jsonl_script(content: &str) -> Result<Vec<Value>, (String, String, Option<Value>)> {
    let mut steps = Vec::new();
    for (idx, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let line_num = idx + 1;
        let parsed: Value = serde_json::from_str(trimmed).map_err(|_| {
            (
                "MALFORMED_INPUT".to_string(),
                format!("Malformed JSON at line {}", line_num),
                Some(json!({ "lineNumber": line_num })),
            )
        })?;
        if !parsed.is_object() {
            return Err((
                "MALFORMED_INPUT".to_string(),
                format!("Line {} must be a JSON object", line_num),
                Some(json!({ "lineNumber": line_num })),
            ));
        }
        steps.push(parsed);
    }
    Ok(steps)
}

fn execute_replay(
    engine: &mut engine::Engine,
    id: Option<Value>,
    steps: &[Value],
    params: &Map<String, Value>,
    stop_on_failure: bool,
    term_flag: &AtomicBool,
) -> Value {
    let mut step_results = Vec::with_capacity(steps.len());
    for (idx, step) in steps.iter().enumerate() {
        if term_flag.load(Ordering::Relaxed) {
            return make_error_response(
                id,
                Some("replay"),
                "SESSION_CLOSED",
                "Replay interrupted by signal",
                Some(json!({
                    "failedStep": idx + 1,
                    "completedSteps": idx
                })),
            );
        }

        let materialized = match substitute_params(step, params) {
            Ok(m) => m,
            Err((code, msg, details)) => {
                let err_obj = make_error_obj(&code, &msg, details);
                if stop_on_failure {
                    return make_error_response(
                        id,
                        Some("replay"),
                        &code,
                        &format!("Replay stopped at step {}: {}", idx + 1, msg),
                        Some(json!({
                            "failedStep": idx + 1,
                            "cause": err_obj,
                            "completedSteps": idx
                        })),
                    );
                }
                step_results.push(json!({
                    "step": idx + 1,
                    "ok": false,
                    "error": err_obj
                }));
                continue;
            }
        };

        let is_nested_replay = materialized
            .get("op")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().eq_ignore_ascii_case("replay"))
            .unwrap_or(false);
        if is_nested_replay {
            let msg = "Nested replay steps are not allowed";
            let err_obj = make_error_obj("MALFORMED_INPUT", msg, None);
            if stop_on_failure {
                return make_error_response(
                    id,
                    Some("replay"),
                    "MALFORMED_INPUT",
                    &format!("Replay stopped at step {}: {}", idx + 1, msg),
                    Some(json!({
                        "failedStep": idx + 1,
                        "cause": err_obj,
                        "completedSteps": idx
                    })),
                );
            }
            step_results.push(json!({
                "step": idx + 1,
                "ok": false,
                "error": err_obj
            }));
            continue;
        }

        let res = engine.execute(&materialized);
        let mut entry = res.as_object().cloned().unwrap_or_default();
        entry.insert("step".to_string(), json!(idx + 1));
        let step_ok = res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
        step_results.push(Value::Object(entry));

        if !step_ok && stop_on_failure {
            let err_code = res
                .get("error")
                .and_then(|e| e.get("code"))
                .and_then(|c| c.as_str())
                .unwrap_or("INTERNAL_ERROR");
            let err_msg = res
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(|m| m.as_str())
                .unwrap_or("Step failed");
            let step_op = res.get("op").and_then(|o| o.as_str()).unwrap_or("unknown");
            return make_error_response(
                id,
                Some("replay"),
                err_code,
                &format!(
                    "Replay stopped at step {} ({}): {}",
                    idx + 1,
                    step_op,
                    err_msg
                ),
                Some(json!({
                    "failedStep": idx + 1,
                    "op": step_op,
                    "cause": res.get("error").cloned().unwrap_or(Value::Null),
                    "completedSteps": idx
                })),
            );
        }
    }

    json!({
        "ok": true,
        "id": id.unwrap_or_else(|| Value::String("replay".to_string())),
        "op": "replay",
        "modelCalls": 0,
        "result": {
            "stepsTotal": steps.len(),
            "stepsCompleted": step_results.len(),
            "modelCalls": 0,
            "steps": step_results
        }
    })
}

fn execute_command(engine: &mut engine::Engine, cmd: &Value, term_flag: &AtomicBool) -> Value {
    match cmd["op"].as_str() {
        Some("revokeFixture") => {
            if cmd
                .as_object()
                .is_some_and(|o| o.keys().all(|k| matches!(k.as_str(), "op" | "id")))
            {
                let revoked = engine.fixture_api.take().is_some();
                return json!({"id":cmd["id"],"op":"revokeFixture","ok":true,"modelCalls":0,"result":{"revoked":revoked}});
            }
            return make_error_response(
                cmd.get("id").cloned(),
                Some("revokeFixture"),
                "MALFORMED_INPUT",
                "Invalid parameters",
                None,
            );
        }
        Some("compile" | "invoke" | "subscribe" | "unsubscribe" | "forget" | "listen") => {
            let r = artifact::command(engine, cmd, term_flag);
            return artifact::emit(engine, cmd, r, term_flag);
        }
        Some("workflow" | "resume") => {
            let r = workflow::run(engine, cmd, term_flag);
            return artifact::emit(engine, cmd, r, term_flag);
        }
        Some("api") => {
            let r = engine.execute(cmd);
            return artifact::emit(engine, cmd, r, term_flag);
        }
        _ => (),
    }
    if cmd.get("op").and_then(Value::as_str) == Some("program") {
        return program::run(engine, cmd, term_flag);
    }
    let is_replay = cmd
        .get("op")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().eq_ignore_ascii_case("replay"))
        .unwrap_or(false);

    if is_replay && cmd.get("path").is_some_and(|p| p != "control") {
        return make_error_response(
            cmd.get("id").cloned(),
            Some("replay"),
            "MALFORMED_INPUT",
            "Operation path mismatch",
            None,
        );
    }
    if is_replay {
        let id = cmd.get("id").cloned();
        let Some(steps) = cmd.get("steps").and_then(|v| v.as_array()) else {
            return make_error_response(
                id,
                Some("replay"),
                "MALFORMED_INPUT",
                "replay requires a \"steps\" array",
                None,
            );
        };
        let params = cmd
            .get("params")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        let stop_on_failure = cmd
            .get("stopOnFailure")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        return execute_replay(engine, id, steps, &params, stop_on_failure, term_flag);
    }

    engine.execute(cmd)
}

enum LineRead {
    Line(String),
    TooLong,
    Eof,
    Interrupted,
}

fn read_stdin_line(buf: &mut Vec<u8>, term_flag: &AtomicBool) -> LineRead {
    let mut discarding = false;
    loop {
        if term_flag.load(Ordering::Relaxed) {
            return LineRead::Interrupted;
        }
        if discarding {
            if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                buf.drain(..=pos);
                return LineRead::TooLong;
            }
            buf.clear();
        } else {
            if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                let mut line_bytes: Vec<u8> = buf.drain(..=pos).collect();
                if line_bytes.ends_with(b"\n") {
                    line_bytes.pop();
                }
                if line_bytes.ends_with(b"\r") {
                    line_bytes.pop();
                }
                if line_bytes.len() > MAX_STDIN_LINE_BYTES {
                    return LineRead::TooLong;
                }
                return LineRead::Line(String::from_utf8_lossy(&line_bytes).into_owned());
            }

            if buf.len() > MAX_STDIN_LINE_BYTES {
                buf.clear();
                discarding = true;
            }
        }

        let mut pfd = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd as *mut libc::pollfd, 1, 100) };
        if rc < 0 {
            let err = io::Error::last_os_error().raw_os_error();
            if err == Some(libc::EINTR) {
                continue;
            }
            return LineRead::Eof;
        }
        if rc == 0 {
            continue;
        }
        if (pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
            let mut chunk = [0u8; 8192];
            let n = unsafe {
                libc::read(
                    libc::STDIN_FILENO,
                    chunk.as_mut_ptr() as *mut libc::c_void,
                    chunk.len(),
                )
            };
            if n < 0 {
                let err = io::Error::last_os_error().raw_os_error();
                if err == Some(libc::EINTR) {
                    continue;
                }
                return LineRead::Eof;
            }
            if n == 0 {
                if discarding {
                    buf.clear();
                    return LineRead::TooLong;
                }
                if !buf.is_empty() {
                    let rem = std::mem::take(buf);
                    if rem.len() > MAX_STDIN_LINE_BYTES {
                        return LineRead::TooLong;
                    }
                    return LineRead::Line(String::from_utf8_lossy(&rem).into_owned());
                }
                return LineRead::Eof;
            }
            buf.extend_from_slice(&chunk[..n as usize]);
        }
    }
}

fn run_stream_mode(
    engine: &mut engine::Engine,
    interactive: bool,
    compact: bool,
    term_flag: &AtomicBool,
) -> ExitCode {
    let mut out = io::stdout().lock();
    let mut buf = Vec::with_capacity(4096);
    let mut exited = false;

    if interactive {
        let _ = out.write_all(b"nexus> ");
        let _ = out.flush();
    }

    loop {
        let line = match read_stdin_line(&mut buf, term_flag) {
            LineRead::Line(l) => l,
            LineRead::TooLong => {
                let resp = make_error_response(
                    None,
                    None,
                    "MALFORMED_INPUT",
                    "Input line exceeds maximum byte limit",
                    None,
                );
                let output = if !interactive && compact {
                    compact_response(&resp)
                } else {
                    resp
                };
                write_json_line(&mut out, &output);
                if interactive {
                    let _ = out.write_all(b"nexus> ");
                    let _ = out.flush();
                }
                continue;
            }
            LineRead::Eof | LineRead::Interrupted => break,
        };

        let trimmed = line.trim();
        if trimmed.is_empty() {
            if interactive {
                let _ = out.write_all(b"nexus> ");
                let _ = out.flush();
            }
            continue;
        }

        let response = if interactive {
            match parse_interactive_input(trimmed) {
                Ok(None) => {
                    let _ = out.write_all(b"nexus> ");
                    let _ = out.flush();
                    continue;
                }
                Ok(Some(cmd)) => {
                    if cmd.get("op").and_then(|v| v.as_str()) == Some("help") {
                        drop(out);
                        print_help();
                        out = io::stdout().lock();
                        let _ = out.write_all(b"nexus> ");
                        let _ = out.flush();
                        continue;
                    }
                    execute_command(engine, &cmd, term_flag)
                }
                Err((code, msg)) => make_error_response(None, None, &code, &msg, None),
            }
        } else {
            match serde_json::from_str::<Value>(trimmed) {
                Ok(cmd) => execute_command(engine, &cmd, term_flag),
                Err(_) => {
                    make_error_response(None, None, "MALFORMED_INPUT", "Invalid JSON command", None)
                }
            }
        };

        let output = if !interactive && compact {
            compact_response(&response)
        } else {
            response.clone()
        };
        write_json_line(&mut out, &output);

        if response.get("op").and_then(|v| v.as_str()) == Some("exit")
            && response.get("ok").and_then(|v| v.as_bool()) == Some(true)
        {
            exited = true;
            break;
        }

        if interactive {
            let _ = out.write_all(b"nexus> ");
            let _ = out.flush();
        }
    }

    if !exited {
        let _ = engine.execute(&json!({ "op": "exit" }));
    }

    if term_flag.load(Ordering::Relaxed) {
        ExitCode::from(130)
    } else {
        ExitCode::SUCCESS
    }
}

fn run_replay_mode(
    engine: &mut engine::Engine,
    opts: &CliOpts,
    term_flag: &AtomicBool,
) -> ExitCode {
    let path = opts.replay_file.as_deref().unwrap_or("");
    let content = match read_bounded_file(path, MAX_REPLAY_FILE_BYTES) {
        Ok(c) => c,
        Err((code, msg)) => {
            write_stderr_error(&code, &msg);
            return ExitCode::from(2);
        }
    };

    let steps = match parse_jsonl_script(&content) {
        Ok(s) => s,
        Err((code, msg, details)) => {
            let resp = make_error_response(
                Some(Value::String("replay".to_string())),
                Some("replay"),
                &code,
                &msg,
                details,
            );
            let output = if opts.compact {
                compact_response(&resp)
            } else {
                resp
            };
            let mut out = io::stdout().lock();
            write_json_line(&mut out, &output);
            return ExitCode::from(1);
        }
    };

    let res = execute_replay(
        engine,
        Some(Value::String("replay".to_string())),
        &steps,
        &opts.params,
        true,
        term_flag,
    );
    let ok = res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
    let output = if opts.compact {
        compact_response(&res)
    } else {
        res
    };

    let mut out = io::stdout().lock();
    write_json_line(&mut out, &output);

    let _ = engine.execute(&json!({ "op": "exit" }));
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

fn is_sandbox_diag_verified(diag: &Value) -> bool {
    let Some(obj) = diag.as_object() else {
        return false;
    };
    let bools_ok = ["ok", "sandboxed", "chromeSandboxOk", "procVerified"]
        .iter()
        .all(|k| obj.get(*k).and_then(Value::as_bool) == Some(true));
    let nnp_ok = obj.get("noNewPrivs").and_then(Value::as_u64) == Some(1);
    let seccomp_ok = obj.get("seccomp").and_then(Value::as_u64) == Some(2);
    let filters_ok = obj
        .get("seccompFilters")
        .and_then(Value::as_u64)
        .map(|f| f >= 1)
        .unwrap_or(false);
    let renderers = obj
        .get("rendererCount")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let verified = obj.get("verifiedRenderers").and_then(Value::as_u64);
    bools_ok && nnp_ok && seccomp_ok && filters_ok && renderers > 0 && verified == Some(renderers)
}

fn run_sandbox_probe(eager: bool) -> ExitCode {
    let mut engine = engine::Engine::new();
    engine.eager = eager;
    let result = engine.sandbox();
    let _ = engine.execute(&json!({ "op": "exit" }));

    let mut out = io::stdout().lock();
    match result {
        Ok(mut diag) if is_sandbox_diag_verified(&diag) => {
            if let Some(obj) = diag.as_object_mut() {
                obj.remove("browserPid");
            }
            write_json_line(
                &mut out,
                &json!({
                    "ok": true,
                    "op": "sandbox-probe",
                    "result": diag
                }),
            );
            ExitCode::SUCCESS
        }
        Ok(_) | Err(_) => {
            write_json_line(
                &mut out,
                &make_error_response(
                    None,
                    Some("sandbox-probe"),
                    "SANDBOX_PROBE_FAILED",
                    "Chrome sandbox verification failed",
                    None,
                ),
            );
            ExitCode::from(1)
        }
    }
}

fn main() -> ExitCode {
    let opts = match parse_args() {
        Ok(o) => o,
        Err((code, msg)) => {
            write_stderr_error(&code, &msg);
            return ExitCode::from(2);
        }
    };

    match opts.mode {
        Mode::Help => {
            print_help();
            ExitCode::SUCCESS
        }
        Mode::Worker => {
            let grant = opts.worker_grant.as_deref().unwrap_or("");
            let code = worker::run(grant);
            ExitCode::from((code & 0xff) as u8)
        }
        Mode::SandboxProbe => run_sandbox_probe(opts.eager),
        Mode::Replay | Mode::Jsonl | Mode::Interactive => {
            let term_flag = Arc::new(AtomicBool::new(false));
            let _ = flag::register(SIGINT, Arc::clone(&term_flag));
            let _ = flag::register(SIGTERM, Arc::clone(&term_flag));

            let mut engine = engine::Engine::new();
            let mut opts = opts;
            engine.policy = opts.policy.take();
            engine.precision = opts.precision;
            engine.eager = opts.eager;
            if opts.fixture_api {
                engine.fixture_api = worker::FixtureServer::grant();
                if engine.fixture_api.is_none() {
                    return ExitCode::FAILURE;
                }
            }
            match opts.mode {
                Mode::Replay => run_replay_mode(&mut engine, &opts, &term_flag),
                Mode::Jsonl => run_stream_mode(&mut engine, false, opts.compact, &term_flag),
                Mode::Interactive => run_stream_mode(&mut engine, true, opts.compact, &term_flag),
                _ => ExitCode::SUCCESS,
            }
        }
    }
}
