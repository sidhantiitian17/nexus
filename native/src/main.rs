mod apispec;
mod artifact;
mod bridge;
mod browse;
mod bundle;
mod cdp;
mod defence;
mod design;
mod docgen;
mod engine;
mod frontier;
mod ide;
mod ir;
mod latency;
mod ledger;
#[allow(dead_code)] // MANDATE-01 prototype, not yet wired into dispatch
mod mandate;
mod ocr;
#[allow(dead_code)] // OUTBOX-01 transactional outbox, not yet wired into dispatch
mod outbox;
mod paybridge;
mod platform;
#[allow(dead_code)] // preview friction metrics, not yet wired into dispatch
mod preview_metrics;
mod profile;
mod program;
mod protection;
mod proxy;
mod research;
mod schedule;
mod secret;
mod stacks;
mod template;
mod tender;
mod trade;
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
    Bridge,
    Schedule,
    Ledger,
    Bundle,
    ApiSpec,
    Pay,
    Secret,
    Trade,
    Docgen,
    Template,
    Tender,
    Ide,
    Design,
    Platform,
    Loop,
    Defence,
    Help,
}

struct CliOpts {
    mode: Mode,
    compact: bool,
    terse: bool,
    replay_file: Option<String>,
    params: Map<String, Value>,
    worker_grant: Option<String>,
    fixture_api: bool,
    policy: Option<protection::Policy>,
    precision: bool,
    eager: bool,
    headed: bool,
    prelaunch: bool,
    profile: Option<String>,
    listen: Option<String>,
    allow_non_loopback: bool,
    token_file: Option<String>,
    trust_peers: Vec<std::net::IpAddr>,
    schedule_args: Vec<String>,
    ledger_args: Vec<String>,
    bundle_args: Vec<String>,
    apispec_args: Vec<String>,
    pay_args: Vec<String>,
    secret_args: Vec<String>,
    trade_args: Vec<String>,
    docgen_args: Vec<String>,
    template_args: Vec<String>,
    tender_args: Vec<String>,
    ide_args: Vec<String>,
    design_args: Vec<String>,
    platform_args: Vec<String>,
    loop_args: Vec<String>,
    defence_args: Vec<String>,
    bundle_id: Option<String>,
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
  nexus bridge --profile <name>       Authenticated JSONL bridge to this machine's profile
  nexus schedule add <name> --every <60s|5m|2h|1d> --file <replay.jsonl> [--profile <name>] [--watch | --on-change <action.jsonl>]
  nexus schedule list|remove <name>|run-due   Persistent scheduler (survives restarts)
  nexus ledger claim|release --agent <id> --scope <url> [--question <q>] [--lease-secs <n>]
  nexus ledger note --kind <FACT|FAIL|OBSERVED|RESULT> --agent <id> --scope <url> [--text <t>] [--citation <url>] [--hash <sha256>]
  nexus ledger delta [--since <seq>] | list | search <query>   Swarm ledger (claim dedup + typed notes)
  nexus ledger corroborate --agent <id> --target <seq> --citation <url> --hash <sha256> [--text <t>]
  nexus ledger dispute --agent <id> --target <seq> --text <reason> [--citation <url> --hash <sha256>]
  nexus ledger digest [--budget-bytes <n>]   Frontier digest: disputed-first, ready gate
  nexus bundle declare --file <manifest.json>   Permission bundle: chunks mein declare, approval text print
  nexus bundle approve --id <id>                Ek approval; uske baad beech mein permission nahi
  nexus bundle check --id <id> --action <op> --site <host>
  nexus bundle spend --id <id> --site <host> --amount-minor <n> --currency <INR> --spend-id <id>
  nexus template demo [--out-dir <dir>]   Template PPT recreation: same design, naya problem, color variation
  nexus template parse <file.pptx>        Asli template parse: geometry/colors/fonts + unsupported list
  nexus trade demo              Deterministic trade core, local fixture (koi asli broker/paisa nahi)
  nexus tender fill <input.json> <output.docx>   Tender form bharo: sensitive fields secretRef se, plain refuse
  nexus tender scan-text <form.txt> <output.json> Text-layer form se field skeleton
  nexus tender scan-image <form.png|jpg|pdf> <skeleton.json> [--lang eng+hin] [--docx out.docx]  Local OCR se scanned form ka skeleton (image bahar nahi jaati)
  nexus tender demo [outdir]    Nakli fixture demo + bench (asli data kabhi nahi)
  nexus ide spec <stack>         Proven workflow machine-readable (rust-cli|web-frontend|backend-api|mobile|data-ml|devops)
  nexus ide new <stack> <spec.json> <outdir>  Stack generator binary ke andar: gated prototype (rust-cli|web-frontend|backend-api|mobile|data-ml|devops)
  nexus ide change <dir> --add-field <name:kind>  Code change + rebuild + test
  nexus platform demo|lessons|plan <spec.json>  Multi-platform setup+GPU shard orchestration (mock, credential secretRef hi)
  nexus defence audit [--runs N]  Read-only machine jaanch: kernel/ports/disk/load/.ssh/firewall/UEFI/failed units, 0 writes 0 network, findings saboot ke saath
  nexus design demo [outdir] | rules   Premium design workflow: niyam machine-readable, UI change ms mein
  nexus ide demo [outdir]        Vibe-coder demo: spec -> app -> gates -> change, numbers ke saath
  nexus bundle status --id <id>                 Budget envelope: spent/remaining/approvals
  nexus secret put --id <id> --host <host>      Secret-blind vault: value stdin se (kabhi argv nahi), host-bound
  nexus secret list                             Sirf metadata (id/host/field), value kabhi nahi
  nexus secret remove --id <id>

Options:
  --interactive, -i        Force interactive line prompt mode
  --human [--pace fast|balanced|conservative]   Pace website actions
  --allow-page URL [--allow-field '#id'] [--allow-click '#id'] [--allow-tab]
  --actions-per-minute N    Session budget for the granted page
  --eager-input-tasks       Opt into earlier page task execution after input
  --prelaunch               Launch Chrome in background at startup (warm first op)
  --profile <name>          Persistent profile vault (human sign-in bridge)
  --bundle <id>             Gate every op through this approved permission bundle
  --headed                  Headed browser for human sign-in ceremony
  --scheduler eco|precision Absolute deadline timer configuration
  --fixture-api            Grant only the bundled JSONL health check
  --jsonl                  Force JSONL streaming mode
  --compact                Emit token-saving compact JSON output (JSONL and replay)
  --terse                  Emit token-minimal terse JSON output (JSONL and replay; wins over --compact)
  --params <json>          JSON object of replay parameters
  --params-file <file>     JSON file of replay parameters
  --worker <grant>         Execute restricted worker with grant token
  --sandbox-probe          Probe sandbox capabilities and print diagnostics
  --listen <addr>          Bridge listen address (default 127.0.0.1:47631, loopback only)
  --allow-non-loopback     Bridge: allow a private overlay address (Tailscale/WireGuard)
  --token-file <path>      Bridge token file (0600); or set NEXUS_BRIDGE_TOKEN
  --trust-peer <ip>        Bridge: trust this private overlay peer (repeatable,
                           needs --allow-non-loopback; no token transfer)
  --help, -h               Show this help text

Interactive commands:
  open <url> | discover | click <target> | fill <target> <value> | press [target] <key>
  extract <target> [text|value|html] | wait <selector|text|load|networkidle|settled> [arg] [ms]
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
    let mut terse = false;
    let mut replay_file: Option<String> = None;
    let mut params = Map::new();
    let mut config = protection::Config::default();
    let mut precision = false;
    let mut eager = false;
    let mut headed = false;
    let mut prelaunch = false;
    let mut profile: Option<String> = None;
    let mut listen: Option<String> = None;
    let mut allow_non_loopback = false;
    let mut token_file: Option<String> = None;
    let mut trust_peers: Vec<std::net::IpAddr> = Vec::new();
    let bad = || {
        (
            "MALFORMED_INPUT".to_string(),
            "Invalid protection or scheduling options".to_string(),
        )
    };
    let mut fixture_api = false;
    let mut schedule_args: Vec<String> = Vec::new();
    let mut ledger_args: Vec<String> = Vec::new();
    let mut apispec_args: Vec<String> = Vec::new();
    let mut bundle_args: Vec<String> = Vec::new();
    let mut pay_args: Vec<String> = Vec::new();
    let mut secret_args: Vec<String> = Vec::new();
    let mut trade_args: Vec<String> = Vec::new();
    let mut docgen_args: Vec<String> = Vec::new();
    let mut template_args: Vec<String> = Vec::new();
    let mut tender_args: Vec<String> = Vec::new();
    let mut ide_args: Vec<String> = Vec::new();
    let mut design_args: Vec<String> = Vec::new();
    let mut platform_args: Vec<String> = Vec::new();
    let mut loop_args: Vec<String> = Vec::new();
    let mut defence_args: Vec<String> = Vec::new();
    let mut bundle_id: Option<String> = None;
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
            "--prelaunch" => prelaunch = true,
            "--headed" => headed = true,
            "bridge" if mode.is_none() => mode = Some(Mode::Bridge),
            "schedule" if mode.is_none() => {
                mode = Some(Mode::Schedule);
                schedule_args = args[i + 1..].to_vec();
                break;
            }
            "ledger" if mode.is_none() => {
                mode = Some(Mode::Ledger);
                ledger_args = args[i + 1..].to_vec();
                break;
            }
            "bundle" if mode.is_none() => {
                mode = Some(Mode::Bundle);
                bundle_args = args[i + 1..].to_vec();
                break;
            }
            "api-spec" if mode.is_none() => {
                mode = Some(Mode::ApiSpec);
                apispec_args = args[i + 1..].to_vec();
                break;
            }
            "pay" if mode.is_none() => {
                mode = Some(Mode::Pay);
                pay_args = args[i + 1..].to_vec();
                break;
            }
            "secret" if mode.is_none() => {
                mode = Some(Mode::Secret);
                secret_args = args[i + 1..].to_vec();
                break;
            }
            "trade" if mode.is_none() => {
                mode = Some(Mode::Trade);
                trade_args = args[i + 1..].to_vec();
                break;
            }
            "docgen" if mode.is_none() => {
                mode = Some(Mode::Docgen);
                docgen_args = args[i + 1..].to_vec();
                break;
            }
            "template" if mode.is_none() => {
                mode = Some(Mode::Template);
                template_args = args[i + 1..].to_vec();
                break;
            }
            "tender" if mode.is_none() => {
                mode = Some(Mode::Tender);
                tender_args = args[i + 1..].to_vec();
                break;
            }
            "ide" if mode.is_none() => {
                mode = Some(Mode::Ide);
                ide_args = args[i + 1..].to_vec();
                break;
            }
            "design" if mode.is_none() => {
                mode = Some(Mode::Design);
                design_args = args[i + 1..].to_vec();
                break;
            }
            "platform" if mode.is_none() => {
                mode = Some(Mode::Platform);
                platform_args = args[i + 1..].to_vec();
                break;
            }
            "loop" if mode.is_none() => {
                mode = Some(Mode::Loop);
                loop_args = args[i + 1..].to_vec();
                break;
            }
            "defence" if mode.is_none() => {
                mode = Some(Mode::Defence);
                defence_args = args[i + 1..].to_vec();
                break;
            }
            "--allow-non-loopback" => allow_non_loopback = true,
            "--listen" => {
                i += 1;
                listen = Some(args.get(i).ok_or_else(bad)?.clone());
            }
            "--token-file" => {
                i += 1;
                token_file = Some(args.get(i).ok_or_else(bad)?.clone());
            }
            "--trust-peer" => {
                i += 1;
                let raw = args.get(i).ok_or_else(bad)?.clone();
                trust_peers.push(bridge::validate_trust_peer(&raw).map_err(|_| bad())?);
            }
            "--profile" => {
                i += 1;
                profile = Some(args.get(i).ok_or_else(bad)?.clone());
            }
            "--bundle" => {
                i += 1;
                bundle_id = Some(args.get(i).ok_or_else(bad)?.clone());
            }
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
            "--terse" => {
                terse = true;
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
    // Prelaunch starts a real browser at process start: only modes
    // that serve browser ops may carry it (never worker/sandbox/
    // schedule), and never with the fixture API, which grants no
    // browser authority and would waste a launch.
    if prelaunch
        && (fixture_api
            || !matches!(
                resolved_mode,
                Mode::Jsonl | Mode::Interactive | Mode::Bridge | Mode::Replay
            ))
    {
        return Err(bad());
    }
    if eager
        && !matches!(
            resolved_mode,
            Mode::Jsonl | Mode::Interactive | Mode::SandboxProbe
        )
    {
        return Err(bad());
    }
    // Profile vault / headed ceremony are human-bridge features: never in
    // worker mode, where the grant must bound all authority.
    if headed && !matches!(resolved_mode, Mode::Jsonl | Mode::Interactive) {
        return Err(bad());
    }
    if profile.is_some()
        && !matches!(
            resolved_mode,
            Mode::Jsonl | Mode::Interactive | Mode::Bridge | Mode::Replay
        )
    {
        return Err(bad());
    }
    // Bundle gate bounds browser authority; worker/sandbox/schedule
    // modes have their own grant models and must not carry it.
    if bundle_id.is_some()
        && !matches!(
            resolved_mode,
            Mode::Jsonl | Mode::Interactive | Mode::Bridge | Mode::Replay
        )
    {
        return Err(bad());
    }
    // The bridge exists to drive a human-signed-in profile; without one it
    // would be a remote-control surface with no purpose. Headed is for the
    // ceremony, never for remote sessions.
    if resolved_mode == Mode::Bridge && (profile.is_none() || headed) {
        return Err(bad());
    }
    // Trusted-peer auth is an overlay identity claim; it is meaningless
    // (and dangerous) on a loopback-only bridge, and only bridge mode
    // may carry it.
    if !trust_peers.is_empty() && (resolved_mode != Mode::Bridge || !allow_non_loopback) {
        return Err(bad());
    }
    if let Some(name) = &profile {
        crate::profile::validate_profile_name(name).map_err(|_| bad())?;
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
        headed,
        prelaunch,
        profile,
        listen,
        allow_non_loopback,
        token_file,
        trust_peers,
        mode: resolved_mode,
        compact,
        terse,
        replay_file,
        params,
        schedule_args,
        ledger_args,
        bundle_args,
        apispec_args,
        pay_args,
        secret_args,
        trade_args,
        docgen_args,
        template_args,
        tender_args,
        ide_args,
        design_args,
        platform_args,
        loop_args,
        defence_args,
        bundle_id,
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
        } else if label.as_str().is_some_and(|s| !s.is_empty()) {
            // Engine emits labels as plain strings; dropping them would
            // make compact discover replies unusable for field choice.
            item.insert("label".to_string(), label.clone());
        }
    }
    if let Some(vp) = obj.get("valuePreview") {
        if vp.is_object() {
            item.insert("valuePreview".to_string(), compact_text_payload(vp));
        } else if vp.as_str().is_some_and(|s| !s.is_empty()) {
            item.insert("valuePreview".to_string(), vp.clone());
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

// ---- Terse output (--terse): token-minimal reply encoding ----
// Spec: docs/TERSE.md. Success: {"i":id,"o":op,"r":result}; error:
// {"i":id,"o":op,"e":{"c":code,"m":message}}. modelCalls appears as "mc"
// only when > 0. Booleans inside results are 1/0. Page-derived text stays
// untrusted by protocol definition; extract keeps an explicit "u":1.

fn terse_bool(v: Option<&Value>) -> Value {
    if v.and_then(|x| x.as_bool()) == Some(true) {
        json!(1)
    } else {
        json!(0)
    }
}

fn terse_text_flags(obj: &Map<String, Value>, out: &mut Map<String, Value>) {
    if obj.get("truncated").and_then(|v| v.as_bool()) == Some(true) {
        out.insert("tr".to_string(), json!(1));
    }
    if obj.get("redacted").and_then(|v| v.as_bool()) == Some(true) {
        out.insert("rd".to_string(), json!(1));
    }
    if let Some(rc) = obj.get("redactedCount") {
        out.insert("rc".to_string(), rc.clone());
    }
    if let Some(rs) = obj.get("redactions") {
        out.insert("rs".to_string(), rs.clone());
    }
}

fn terse_discover_element(el: &Value) -> Value {
    let Some(obj) = el.as_object() else {
        return el.clone();
    };
    let (label_text, label_flags) = match obj.get("label") {
        Some(Value::String(s)) => (s.clone(), Map::new()),
        Some(v) if v.is_object() => {
            let mut flags = Map::new();
            if let Some(o) = v.as_object() {
                terse_text_flags(o, &mut flags);
            }
            (
                v.get("text")
                    .and_then(|t| t.as_str())
                    .unwrap_or("")
                    .to_string(),
                flags,
            )
        }
        _ => (String::new(), Map::new()),
    };
    let mut tuple = vec![
        obj.get("ref").cloned().unwrap_or(Value::Null),
        obj.get("tag").cloned().unwrap_or(Value::Null),
        Value::String(label_text),
    ];
    let mut extras = label_flags;
    let tag = obj.get("tag").and_then(|v| v.as_str()).unwrap_or("");
    // Documented defaults (docs/TERSE.md): absent role means role == tag;
    // absent type on <input> means "text" (the HTML default).
    if let Some(v) = obj.get("type") {
        let redundant = tag == "input" && v.as_str() == Some("text");
        if !redundant && !v.is_null() && v.as_str() != Some("") {
            extras.insert("t".to_string(), v.clone());
        }
    }
    if let Some(v) = obj.get("role") {
        let redundant = v.as_str() == Some(tag);
        if !redundant && !v.is_null() && v.as_str() != Some("") {
            extras.insert("r".to_string(), v.clone());
        }
    }
    if let Some(v) = obj.get("id") {
        if !v.is_null() && v.as_str() != Some("") {
            extras.insert("i".to_string(), v.clone());
        }
    }
    if obj.get("disabled").and_then(|v| v.as_bool()) == Some(true) {
        extras.insert("d".to_string(), json!(1));
    }
    match obj.get("valuePreview") {
        Some(Value::String(s)) if !s.is_empty() => {
            extras.insert("v".to_string(), Value::String(s.clone()));
        }
        Some(v) if v.is_object() => {
            if let Some(t) = v.get("text").and_then(|t| t.as_str()) {
                extras.insert("v".to_string(), Value::String(t.to_string()));
            }
            if let Some(o) = v.as_object() {
                terse_text_flags(o, &mut extras);
            }
        }
        _ => {}
    }
    if !extras.is_empty() {
        tuple.push(Value::Object(extras));
    }
    Value::Array(tuple)
}

fn terse_replay_result(result: &Value) -> Value {
    let compacted = compact_replay_result(result);
    let Some(obj) = compacted.as_object() else {
        return compacted;
    };
    let mut out = Map::new();
    if let Some(v) = obj.get("stepsTotal") {
        out.insert("st".to_string(), v.clone());
    }
    if let Some(v) = obj.get("stepsCompleted") {
        out.insert("sc".to_string(), v.clone());
    }
    let extractions: Vec<Value> = obj
        .get("extractions")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|e| {
                    let res = e.get("result");
                    let mut tuple = vec![
                        e.get("step").cloned().unwrap_or(Value::Null),
                        e.get("id").cloned().unwrap_or(Value::Null),
                        res.and_then(|r| r.get("text"))
                            .cloned()
                            .unwrap_or(Value::Null),
                        res.and_then(|r| r.get("mode"))
                            .cloned()
                            .unwrap_or(Value::Null),
                    ];
                    if let Some(ro) = res.and_then(|r| r.as_object()) {
                        let mut flags = Map::new();
                        terse_text_flags(ro, &mut flags);
                        if !flags.is_empty() {
                            tuple.push(Value::Object(flags));
                        }
                    }
                    Value::Array(tuple)
                })
                .collect()
        })
        .unwrap_or_default();
    out.insert("x".to_string(), Value::Array(extractions));
    if let Some(failures) = obj.get("failures").and_then(|v| v.as_array()) {
        let f: Vec<Value> = failures
            .iter()
            .map(|e| {
                Value::Array(vec![
                    e.get("step").cloned().unwrap_or(Value::Null),
                    e.get("id").cloned().unwrap_or(Value::Null),
                    e.get("op").cloned().unwrap_or(Value::Null),
                    e.get("error")
                        .and_then(|er| er.get("code"))
                        .cloned()
                        .unwrap_or(Value::Null),
                    e.get("error")
                        .and_then(|er| er.get("message"))
                        .cloned()
                        .unwrap_or(Value::Null),
                ])
            })
            .collect();
        out.insert("f".to_string(), Value::Array(f));
    }
    Value::Object(out)
}

/// Terse stable-diff patch: {c:count,d:document,b:base(absent=reset),
/// r:revision,a:[added tuples],h:[[ref,{field:val}]],x:[removed refs],
/// o:[refs in new order],p:{u:url,t:title,f:focus}} — empty a/h/x/p
/// omitted; o present only when order changed (DIFF-03).
fn terse_delta(obj: &Map<String, Value>, delta: &Value) -> Value {
    let d = delta.as_object().cloned().unwrap_or_default();
    let mut out = Map::new();
    out.insert(
        "c".to_string(),
        obj.get("count").cloned().unwrap_or(json!(0)),
    );
    if obj.get("truncated").and_then(|v| v.as_bool()) == Some(true) {
        out.insert("tr".to_string(), json!(1));
    }
    out.insert(
        "d".to_string(),
        d.get("document").cloned().unwrap_or(Value::Null),
    );
    if let Some(b) = d.get("base").filter(|v| !v.is_null()) {
        out.insert("b".to_string(), b.clone());
    }
    out.insert(
        "r".to_string(),
        d.get("revision").cloned().unwrap_or(Value::Null),
    );
    if let Some(a) = d
        .get("added")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        out.insert(
            "a".to_string(),
            Value::Array(a.iter().map(terse_discover_element).collect()),
        );
    }
    if let Some(h) = d
        .get("changed")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        out.insert("h".to_string(), Value::Array(h.clone()));
    }
    if let Some(x) = d
        .get("removed")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        out.insert("x".to_string(), Value::Array(x.clone()));
    }
    if let Some(o) = d
        .get("order")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
        out.insert("o".to_string(), Value::Array(o.clone()));
    }
    if let Some(page) = d.get("page").and_then(Value::as_object) {
        let mut p = Map::new();
        if let Some(u) = page.get("url") {
            p.insert("u".to_string(), u.clone());
        }
        if let Some(t) = page.get("title") {
            p.insert("t".to_string(), t.clone());
        }
        if let Some(f) = page.get("focus") {
            p.insert("f".to_string(), f.clone());
        }
        if !p.is_empty() {
            out.insert("p".to_string(), Value::Object(p));
        }
    }
    Value::Object(out)
}

fn terse_result(op: Option<&str>, result: &Value) -> Value {
    let Some(obj) = result.as_object() else {
        return result.clone();
    };
    match op {
        Some("ping") => json!({ "p": terse_bool(obj.get("pong")) }),
        Some("exit") => json!({ "x": terse_bool(obj.get("exited")) }),
        Some("reset") => json!({ "r": terse_bool(obj.get("reset")) }),
        Some("navigate") => {
            let mut out = Map::new();
            out.insert(
                "u".to_string(),
                obj.get("url").cloned().unwrap_or(Value::Null),
            );
            out.insert(
                "s".to_string(),
                obj.get("status").cloned().unwrap_or(Value::Null),
            );
            if let Some(title) = obj.get("title").and_then(|t| t.as_object()) {
                out.insert(
                    "t".to_string(),
                    title.get("text").cloned().unwrap_or(Value::Null),
                );
                terse_text_flags(title, &mut out);
            }
            Value::Object(out)
        }
        Some("discover") => {
            if let Some(delta) = obj.get("delta") {
                return terse_delta(obj, delta);
            }
            let elements: Vec<Value> = obj
                .get("elements")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().map(terse_discover_element).collect())
                .unwrap_or_default();
            let mut out = Map::new();
            out.insert(
                "c".to_string(),
                obj.get("count")
                    .cloned()
                    .unwrap_or_else(|| json!(elements.len())),
            );
            out.insert("e".to_string(), Value::Array(elements));
            if obj.get("truncated").and_then(|v| v.as_bool()) == Some(true) {
                out.insert("tr".to_string(), json!(1));
            }
            Value::Object(out)
        }
        Some("click") => {
            let mut out = Map::new();
            out.insert("c".to_string(), terse_bool(obj.get("clicked")));
            if let Some(sc) = obj.get("stillConnected") {
                out.insert("sc".to_string(), terse_bool(Some(sc)));
            }
            Value::Object(out)
        }
        Some("fill") => {
            let mut out = Map::new();
            out.insert("f".to_string(), terse_bool(obj.get("filled")));
            if let Some(conf) = obj.get("confirmed") {
                out.insert("c".to_string(), terse_bool(Some(conf)));
            }
            Value::Object(out)
        }
        Some("press") => json!({ "p": obj.get("pressed").cloned().unwrap_or(Value::Null) }),
        Some("extract") => {
            let mut out = Map::new();
            out.insert(
                "t".to_string(),
                obj.get("text").cloned().unwrap_or(Value::Null),
            );
            out.insert(
                "m".to_string(),
                obj.get("mode").cloned().unwrap_or(Value::Null),
            );
            if obj.get("untrusted").and_then(|v| v.as_bool()) != Some(false) {
                out.insert("u".to_string(), json!(1));
            }
            terse_text_flags(obj, &mut out);
            Value::Object(out)
        }
        Some("wait") => json!({
            "w": obj.get("waited").cloned().unwrap_or(Value::Null),
            "s": terse_bool(obj.get("satisfied"))
        }),
        Some("assert") => {
            let mut out = Map::new();
            out.insert("p".to_string(), terse_bool(obj.get("passed")));
            if let Some(vis) = obj.get("visible") {
                out.insert("v".to_string(), terse_bool(Some(vis)));
            }
            Value::Object(out)
        }
        Some("replay") => terse_replay_result(result),
        _ => result.clone(),
    }
}

fn terse_response(response: &Value) -> Value {
    let Some(obj) = response.as_object() else {
        return response.clone();
    };
    let ok = obj.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
    let op = obj.get("op").and_then(|v| v.as_str());
    let mut out = Map::new();
    if let Some(id) = obj.get("id") {
        out.insert("i".to_string(), id.clone());
    }
    if let Some(op_val) = obj.get("op") {
        out.insert("o".to_string(), op_val.clone());
    }
    if let Some(mc) = obj.get("modelCalls").and_then(|v| v.as_u64()) {
        if mc > 0 {
            out.insert("mc".to_string(), json!(mc));
        }
    }
    if ok {
        if let Some(res) = obj.get("result") {
            out.insert("r".to_string(), terse_result(op, res));
        }
    } else if let Some(err) = obj.get("error") {
        let compacted = compact_error(err);
        let mut e = Map::new();
        if let Some(co) = compacted.as_object() {
            if let Some(c) = co.get("code") {
                e.insert("c".to_string(), c.clone());
            }
            if let Some(m) = co.get("message") {
                e.insert("m".to_string(), m.clone());
            }
            if co.get("retryable").and_then(|v| v.as_bool()) == Some(true) {
                e.insert("r".to_string(), json!(1));
            }
            if let Some(d) = co.get("details") {
                e.insert("d".to_string(), d.clone());
            }
        }
        out.insert("e".to_string(), Value::Object(e));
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
                    "Usage: wait <selector|text|load|networkidle|settled> [arg] [timeoutMs]"
                        .to_string(),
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
                "load" | "domcontentloaded" | "networkidle" | "dom_change" | "settled" => {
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
    terse: bool,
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
                let output = if !interactive && terse {
                    terse_response(&resp)
                } else if !interactive && compact {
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

        let output = if !interactive && terse {
            terse_response(&response)
        } else if !interactive && compact {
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
            let output = if opts.terse {
                terse_response(&resp)
            } else if opts.compact {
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
    let output = if opts.terse {
        terse_response(&res)
    } else if opts.compact {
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

fn run_bridge_mode(opts: CliOpts) -> ExitCode {
    // With trusted peers the overlay identity is the auth, so the token
    // is optional; without them it is mandatory.
    let token = match bridge::load_token(opts.token_file.as_deref()) {
        Ok(t) => Some(t),
        Err(_) if !opts.trust_peers.is_empty() => None,
        Err(code) => {
            write_stderr_error(&code, "Bridge token missing or invalid");
            return ExitCode::from(2);
        }
    };
    let listen = opts.listen.as_deref().unwrap_or(bridge::DEFAULT_LISTEN);
    let addr = match bridge::validate_listen(listen, opts.allow_non_loopback) {
        Ok(a) => a,
        Err(code) => {
            write_stderr_error(&code, "Bridge listen address refused");
            return ExitCode::from(2);
        }
    };
    let listener = match std::net::TcpListener::bind(addr) {
        Ok(l) => l,
        Err(_) => {
            write_stderr_error("BRIDGE_BIND_FAILED", "Could not bind bridge listen address");
            return ExitCode::from(1);
        }
    };
    let mut audit_file = match bridge::open_audit_log() {
        Ok(f) => f,
        Err(code) => {
            write_stderr_error(&code, "Could not open bridge audit log");
            return ExitCode::from(1);
        }
    };
    // Ctrl-C / SIGTERM must stop through the graceful path: signal
    // death skips the engine close that flushes the signed-in
    // profile, losing the session (measured 2026-12-18). Registered
    // before prelaunch so a prelaunched Chrome also polls the flag
    // and a signal mid-operation interrupts its CDP waits.
    let term_flag = Arc::new(AtomicBool::new(false));
    let _ = flag::register(SIGINT, Arc::clone(&term_flag));
    let _ = flag::register(SIGTERM, Arc::clone(&term_flag));
    crate::cdp::register_term_flag(Arc::clone(&term_flag));
    let mut engine = engine::Engine::new();
    engine.profile = opts.profile.clone();
    engine.bundle_id = opts.bundle_id.clone();
    if opts.prelaunch {
        engine.start_prelaunch();
    }
    eprintln!(
        "nexus bridge listening on {} (profile: {}, trusted peers: {}). Ctrl-C to stop.",
        addr,
        opts.profile.as_deref().unwrap_or(""),
        opts.trust_peers.len()
    );
    bridge::serve(
        listener,
        token.as_deref(),
        &opts.trust_peers,
        |cmd| engine.execute(cmd),
        |rec| {
            let _ = writeln!(audit_file, "{}", rec);
            let _ = audit_file.flush();
        },
        None,
        &term_flag,
    );
    let _ = engine.execute(&json!({ "op": "exit" }));
    if term_flag.load(Ordering::Relaxed) {
        ExitCode::from(130)
    } else {
        ExitCode::SUCCESS
    }
}

fn run_schedule_mode(args: &[String]) -> ExitCode {
    let mut out = io::stdout().lock();
    let fail = |out: &mut io::StdoutLock<'_>, code: &str, msg: &str| {
        write_json_line(
            out,
            &make_error_response(None, Some("schedule"), code, msg, None),
        );
        ExitCode::from(2)
    };
    let path = schedule::store_path();
    let mut store = match schedule::load(&path) {
        Ok(s) => s,
        Err(code) => {
            return fail(
                &mut out,
                &code,
                "Schedule store unreadable; refusing to reset it",
            )
        }
    };
    match args.first().map(String::as_str) {
        Some("list") => {
            write_json_line(
                &mut out,
                &json!({"ok": true, "op": "schedule-list",
                "result": {"count": store.jobs.len(), "jobs": store.jobs}, "modelCalls": 0}),
            );
            ExitCode::SUCCESS
        }
        Some("add") => {
            let (mut name, mut every, mut file, mut profile) = (None, None, None, None);
            let (mut watch, mut on_change) = (false, None);
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--every" => { i += 1; every = args.get(i).cloned(); }
                    "--file" => { i += 1; file = args.get(i).cloned(); }
                    "--profile" => { i += 1; profile = args.get(i).cloned(); }
                    "--watch" => watch = true,
                    "--on-change" => { i += 1; on_change = args.get(i).cloned(); watch = true; }
                    other if name.is_none() && !other.starts_with('-') => name = Some(other.to_string()),
                    _ => return fail(&mut out, "SCHEDULE_INVALID", "Usage: schedule add <name> --every <interval> --file <replay.jsonl> [--profile <name>] [--watch | --on-change <action.jsonl>]"),
                }
                i += 1;
            }
            let (Some(name), Some(every), Some(file)) = (name, every, file) else {
                return fail(
                    &mut out,
                    "SCHEDULE_INVALID",
                    "schedule add needs name, --every and --file",
                );
            };
            let every_secs = match schedule::parse_every(&every) {
                Ok(v) => v,
                Err(code) => return fail(&mut out, &code, "Invalid --every interval (10s..30d)"),
            };
            if !std::path::Path::new(&file).is_file() {
                return fail(&mut out, "SCHEDULE_INVALID", "Replay file does not exist");
            }
            if let Some(action) = &on_change {
                if !std::path::Path::new(action).is_file() {
                    return fail(
                        &mut out,
                        "SCHEDULE_INVALID",
                        "On-change file does not exist",
                    );
                }
            }
            // Store absolute paths so run-due works from any cwd (cron).
            let canon = |p: String| {
                std::fs::canonicalize(&p)
                    .map(|c| c.to_string_lossy().into_owned())
                    .unwrap_or(p)
            };
            let file = canon(file);
            let on_change = on_change.map(canon);
            let added = if watch {
                store.add_watch(
                    &name,
                    every_secs,
                    &file,
                    profile,
                    on_change,
                    schedule::now_unix(),
                )
            } else {
                store.add(&name, every_secs, &file, profile, schedule::now_unix())
            };
            match added {
                Ok(job) => match schedule::save(&path, &store) {
                    Ok(()) => {
                        write_json_line(
                            &mut out,
                            &json!({"ok": true, "id": name, "op": "schedule-add",
                            "result": {"job": job}, "modelCalls": 0}),
                        );
                        ExitCode::SUCCESS
                    }
                    Err(code) => fail(&mut out, &code, "Could not save schedule store"),
                },
                Err(code) => fail(&mut out, &code, "Job refused (duplicate or invalid)"),
            }
        }
        Some("remove") => {
            let Some(name) = args.get(1) else {
                return fail(
                    &mut out,
                    "SCHEDULE_INVALID",
                    "Usage: schedule remove <name>",
                );
            };
            if store.remove(name) {
                match schedule::save(&path, &store) {
                    Ok(()) => {
                        write_json_line(
                            &mut out,
                            &json!({"ok": true, "id": name, "op": "schedule-remove",
                            "result": {"removed": true}, "modelCalls": 0}),
                        );
                        ExitCode::SUCCESS
                    }
                    Err(code) => fail(&mut out, &code, "Could not save schedule store"),
                }
            } else {
                fail(&mut out, "SCHEDULE_NOT_FOUND", "No such job")
            }
        }
        Some("run-due") => {
            let now = schedule::now_unix();
            let due = store.due(now);
            if due.is_empty() {
                write_json_line(
                    &mut out,
                    &json!({"ok": true, "op": "schedule-run",
                    "result": {"due": 0, "ran": 0}, "modelCalls": 0}),
                );
                return ExitCode::SUCCESS;
            }
            let exe = match env::current_exe() {
                Ok(e) => e,
                Err(_) => return fail(&mut out, "SCHEDULE_INVALID", "Cannot locate own binary"),
            };
            let run_replay = |file: &str, profile: &Option<String>| {
                let mut cmd = std::process::Command::new(&exe);
                cmd.arg("replay").arg(file).arg("--compact");
                if let Some(p) = profile {
                    cmd.arg("--profile").arg(p);
                }
                cmd.output()
            };
            let mut all_ok = true;
            for job in &due {
                let started = std::time::Instant::now();
                let output = run_replay(&job.replay_file, &job.profile);
                let (probe_ok, bytes) = match &output {
                    Ok(o) => (o.status.success(), o.stdout.len()),
                    Err(_) => (false, 0),
                };
                // Watch jobs: hash the probe output (volatile timing fields
                // stripped). Baseline/unchanged never fire the action; a
                // failed probe reports changed:null and keeps the old hash.
                let mut watch_fields = json!({});
                let mut job_ok = probe_ok;
                if job.watch {
                    if probe_ok {
                        let hash = schedule::output_hash(&output.as_ref().unwrap().stdout);
                        let class = store.classify_probe(&job.name, &hash);
                        let changed = class == schedule::ProbeClass::Changed;
                        let mut action_ok = true;
                        let mut action_bytes = 0usize;
                        if changed {
                            if let Some(action) = &job.on_change_file {
                                match run_replay(action, &job.profile) {
                                    Ok(o) => {
                                        action_ok = o.status.success();
                                        action_bytes = o.stdout.len();
                                    }
                                    Err(_) => action_ok = false,
                                }
                            }
                        }
                        // Failed action: hash stays uncommitted, next probe retries.
                        store.commit_probe(&job.name, &hash, schedule::now_unix(), action_ok);
                        job_ok = probe_ok && action_ok;
                        watch_fields = json!({"watch": true, "changed": changed,
                            "baseline": class == schedule::ProbeClass::Baseline,
                            "actionRan": changed && job.on_change_file.is_some(),
                            "actionOk": if changed && job.on_change_file.is_some() {
                                json!(action_ok) } else { Value::Null },
                            "actionOutputBytes": action_bytes});
                    } else {
                        watch_fields = json!({"watch": true, "changed": Value::Null,
                            "baseline": false, "actionRan": false});
                    }
                }
                all_ok &= job_ok;
                let done = store.mark_run(&job.name, schedule::now_unix(), job_ok);
                // Persist after each job: a crash mid-batch must not re-fire finished jobs.
                let _ = schedule::save(&path, &store);
                let mut result = json!({"ran": true, "outputBytes": bytes,
                    "ms": (started.elapsed().as_secs_f64() * 1000.0).round(),
                    "nextRunUnix": done.map(|d| d.next_run_unix)});
                if let (Some(r), Some(w)) = (result.as_object_mut(), watch_fields.as_object()) {
                    for (k, v) in w {
                        r.insert(k.clone(), v.clone());
                    }
                }
                write_json_line(
                    &mut out,
                    &json!({"ok": job_ok, "id": job.name, "op": "schedule-run",
                    "result": result, "modelCalls": 0}),
                );
            }
            if all_ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        _ => fail(
            &mut out,
            "SCHEDULE_INVALID",
            "Usage: schedule add|list|remove|run-due",
        ),
    }
}

/// PAY-01 operator CLI: the human side of the payment bridge.
/// `approve` is the consent step — the approver must present
/// the exact action hash from the preview they read; the
/// signed mandate binds that hash to the preview's document
/// revision and bundle. `release` is the only path that
/// returns a held debit, and it demands recorded evidence.
fn run_pay_mode(args: &[String]) -> ExitCode {
    let mut out = io::stdout().lock();
    let fail = |out: &mut io::StdoutLock<'_>, code: &str, msg: &str| {
        write_json_line(
            out,
            &make_error_response(None, Some("pay"), code, msg, None),
        );
        ExitCode::from(2)
    };
    let opt = |name: &str| -> Option<String> {
        args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
    };
    match args.first().map(String::as_str) {
        Some("init-key") => match paybridge::init_pay_key() {
            Ok(path) => {
                write_json_line(
                    &mut out,
                    &json!({"ok": true, "op": "pay-init-key", "path": path.to_string_lossy()}),
                );
                ExitCode::SUCCESS
            }
            Err(code) => fail(&mut out, code, "Payment key creation failed"),
        },
        Some("approve") => {
            let (file, hash) = match (opt("--preview-file"), opt("--hash")) {
                (Some(f), Some(h)) => (f, h),
                _ => {
                    return fail(
                        &mut out,
                        "MALFORMED_INPUT",
                        "pay approve needs --preview-file and --hash",
                    )
                }
            };
            let ttl: u64 = opt("--ttl-secs")
                .and_then(|v| v.parse().ok())
                .unwrap_or(300);
            if !(30..=3600).contains(&ttl) {
                return fail(&mut out, "MALFORMED_INPUT", "--ttl-secs must be 30..=3600");
            }
            let raw = match std::fs::read_to_string(&file) {
                Ok(r) if r.len() <= 64 * 1024 => r,
                _ => return fail(&mut out, "MALFORMED_INPUT", "preview file unreadable"),
            };
            let root: Value = match serde_json::from_str(&raw) {
                Ok(v) => v,
                Err(_) => return fail(&mut out, "MALFORMED_INPUT", "preview is not JSON"),
            };
            let preview = root.get("preview").cloned().unwrap_or(root);
            let action_v = match preview.get("action").cloned() {
                Some(v) => v,
                None => return fail(&mut out, "MALFORMED_INPUT", "preview has no action"),
            };
            let get_str = |k: &str| -> Option<String> {
                action_v.get(k).and_then(Value::as_str).map(str::to_string)
            };
            let action = paybridge::PayAction {
                host: match get_str("host") {
                    Some(v) => v,
                    None => return fail(&mut out, "MALFORMED_INPUT", "action.host missing"),
                },
                amount_minor: match action_v.get("amountMinor").and_then(Value::as_u64) {
                    Some(v) => v,
                    None => return fail(&mut out, "MALFORMED_INPUT", "action.amountMinor missing"),
                },
                amount_text: get_str("amountText").unwrap_or_default(),
                currency: get_str("currency").unwrap_or_default(),
                amount_selector: get_str("amountSelector").unwrap_or_default(),
                target_selector: get_str("targetSelector").unwrap_or_default(),
                target_label: get_str("targetLabel").unwrap_or_default(),
                confirm_selector: get_str("confirmSelector").unwrap_or_default(),
                confirm_text: get_str("confirmText").unwrap_or_default(),
            };
            let computed = action.hash();
            let file_hash = preview
                .get("actionHash")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if computed != hash || computed != file_hash {
                return fail(
                    &mut out,
                    "HASH_MISMATCH",
                    "Presented hash does not match the preview action; read the preview again",
                );
            }
            let revision = match preview.get("revision").and_then(Value::as_u64) {
                Some(v) => v,
                None => return fail(&mut out, "MALFORMED_INPUT", "preview.revision missing"),
            };
            let bundle_id = match preview.get("bundleId").and_then(Value::as_str) {
                Some(v) => v.to_string(),
                None => return fail(&mut out, "MALFORMED_INPUT", "preview.bundleId missing"),
            };
            let key = match paybridge::load_pay_key() {
                Ok(k) => k,
                Err(code) => return fail(&mut out, code, "Payment signing key unavailable"),
            };
            let now = schedule::now_unix();
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let mandate_id = format!("pay-{}-{:x}", &computed[..8], nanos);
            let signed = mandate::sign_mandate(
                &key,
                &mandate::ActionMandate {
                    id: mandate_id.clone(),
                    action_hash: computed.clone(),
                    revision,
                    expires_unix: now + ttl,
                    audience: bundle_id.clone(),
                },
            );
            write_json_line(
                &mut out,
                &json!({
                    "ok": true,
                    "op": "pay-approve",
                    "mandate": {
                        "id": signed.mandate.id,
                        "actionHash": signed.mandate.action_hash,
                        "revision": signed.mandate.revision,
                        "expiresUnix": signed.mandate.expires_unix,
                        "audience": signed.mandate.audience,
                        "signature": signed.signature_hex,
                    },
                    "approvalText": action.approval_text(revision, &computed),
                }),
            );
            ExitCode::SUCCESS
        }
        Some("status") => {
            let mandate_id = match opt("--mandate") {
                Some(v) => v,
                None => return fail(&mut out, "MALFORMED_INPUT", "pay status needs --mandate"),
            };
            let journal = match paybridge::PayJournal::open(&paybridge::journal_path()) {
                Ok(j) => j,
                Err(code) => return fail(&mut out, code, "Payment journal unavailable"),
            };
            match journal.get(&mandate_id) {
                Ok(Some(entry)) => {
                    write_json_line(
                        &mut out,
                        &json!({
                            "ok": true,
                            "op": "pay-status",
                            "mandateId": entry.mandate_id,
                            "state": entry.state.effective().as_str(),
                            "audience": entry.audience,
                            "amountMinor": entry.amount_minor,
                            "currency": entry.currency,
                            "host": entry.host,
                            "spendId": entry.spend_id,
                            "receiptEffectId": entry.receipt_effect_id,
                            "detail": entry.detail,
                        }),
                    );
                    ExitCode::SUCCESS
                }
                Ok(None) => fail(&mut out, "PAY_NOT_FOUND", "No such payment mandate"),
                Err(code) => fail(&mut out, code, "Payment journal read failed"),
            }
        }
        Some("release") => {
            let (mandate_id, evidence) = match (opt("--mandate"), opt("--evidence")) {
                (Some(m), Some(e)) if !e.trim().is_empty() => (m, e),
                _ => {
                    return fail(
                        &mut out,
                        "PAY_EVIDENCE_REQUIRED",
                        "pay release needs --mandate and non-empty --evidence",
                    )
                }
            };
            let journal = match paybridge::PayJournal::open(&paybridge::journal_path()) {
                Ok(j) => j,
                Err(code) => return fail(&mut out, code, "Payment journal unavailable"),
            };
            let entry = match journal.get(&mandate_id) {
                Ok(Some(e)) => e,
                Ok(None) => return fail(&mut out, "PAY_NOT_FOUND", "No such payment mandate"),
                Err(code) => return fail(&mut out, code, "Payment journal read failed"),
            };
            if !matches!(
                entry.state.effective(),
                paybridge::JournalState::Unknown | paybridge::JournalState::Debited
            ) {
                return fail(
                    &mut out,
                    "PAY_INVALID_TRANSITION",
                    "Only a DEBITED or UNKNOWN payment can be released",
                );
            }
            // Return the debit first; BUNDLE_SPEND_NOT_FOUND
            // means a previous partial release already returned
            // it, so proceed to the journal transition.
            let path = bundle::bundles_path();
            let audience = entry.audience.clone();
            let spend_id = entry.spend_id.clone();
            let released = bundle::with_locked_bundles(&path, |bundles| {
                let idx = bundles
                    .iter()
                    .position(|b| b.id == audience)
                    .ok_or_else(|| "BUNDLE_NOT_FOUND".to_string())?;
                match bundles[idx].release_spend(&spend_id) {
                    Ok(remaining) => {
                        let snapshot = bundles[idx].clone();
                        Ok((remaining, Some(snapshot)))
                    }
                    Err(code) if code == "BUNDLE_SPEND_NOT_FOUND" => {
                        Ok((bundles[idx].remaining_minor(), None))
                    }
                    Err(code) => Err(code),
                }
            });
            let remaining = match released {
                Ok(r) => r,
                Err(code) => return fail(&mut out, &code, "Debit release failed"),
            };
            match journal.mark_released(&mandate_id, &evidence) {
                Ok(updated) => {
                    write_json_line(
                        &mut out,
                        &json!({
                            "ok": true,
                            "op": "pay-release",
                            "mandateId": updated.mandate_id,
                            "state": updated.state.as_str(),
                            "remainingMinor": remaining,
                        }),
                    );
                    ExitCode::SUCCESS
                }
                Err(code) => fail(&mut out, code, "Journal release failed"),
            }
        }
        _ => fail(
            &mut out,
            "MALFORMED_INPUT",
            "pay needs one of: init-key, approve, status, release",
        ),
    }
}

/// SECRET-01 CLI: human provisioning for host-bound secrets. The
/// value is read from stdin only — never argv (argv is visible in
/// process listings) — and no command prints a value back.
fn run_secret_mode(args: &[String]) -> ExitCode {
    let mut out = io::stdout().lock();
    let fail = |out: &mut io::StdoutLock<'_>, code: &str, msg: &str| {
        write_json_line(
            out,
            &make_error_response(None, Some("secret"), code, msg, None),
        );
        ExitCode::from(2)
    };
    let opt = |name: &str| -> Option<String> {
        args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
    };
    let dir = secret::secrets_dir();
    match args.first().map(String::as_str) {
        Some("put") => {
            let (Some(id), Some(host)) = (opt("--id"), opt("--host")) else {
                return fail(
                    &mut out,
                    "MALFORMED_INPUT",
                    "secret put needs --id and --host",
                );
            };
            let field = opt("--field").unwrap_or_default();
            let mut raw = String::new();
            if io::Read::read_to_string(&mut io::stdin().lock(), &mut raw).is_err() {
                return fail(
                    &mut out,
                    "MALFORMED_INPUT",
                    "secret value unreadable on stdin",
                );
            }
            // One trailing newline is framing, not part of the value.
            let value = raw.strip_suffix('\n').unwrap_or(&raw);
            let value = value.strip_suffix('\r').unwrap_or(value);
            match secret::put_secret(&dir, &id, &host, &field, value) {
                Ok(meta) => {
                    write_json_line(
                        &mut out,
                        &json!({"ok": true, "op": "secret", "result": {"stored": true, "id": meta.id, "host": meta.host, "field": meta.field}}),
                    );
                    ExitCode::from(0)
                }
                Err(code) => fail(&mut out, &code, "secret put refused"),
            }
        }
        Some("list") => match secret::list_secrets(&dir) {
            Ok(metas) => {
                let items: Vec<Value> = metas
                    .iter()
                    .map(|m| {
                        json!({"id": m.id, "host": m.host, "field": m.field, "createdUnix": m.created_unix})
                    })
                    .collect();
                write_json_line(
                    &mut out,
                    &json!({"ok": true, "op": "secret", "result": {"secrets": items}}),
                );
                ExitCode::from(0)
            }
            Err(code) => fail(&mut out, &code, "secret list refused"),
        },
        Some("remove") => {
            let Some(id) = opt("--id") else {
                return fail(&mut out, "MALFORMED_INPUT", "secret remove needs --id");
            };
            match secret::remove_secret(&dir, &id) {
                Ok(()) => {
                    write_json_line(
                        &mut out,
                        &json!({"ok": true, "op": "secret", "result": {"removed": true, "id": id}}),
                    );
                    ExitCode::from(0)
                }
                Err(code) => fail(&mut out, &code, "secret remove refused"),
            }
        }
        _ => fail(&mut out, "MALFORMED_INPUT", "secret needs put|list|remove"),
    }
}

fn run_bundle_mode(args: &[String]) -> ExitCode {
    let mut out = io::stdout().lock();
    let fail = |out: &mut io::StdoutLock<'_>, code: &str, msg: &str| {
        write_json_line(
            out,
            &make_error_response(None, Some("bundle"), code, msg, None),
        );
        ExitCode::from(2)
    };
    let opt = |name: &str| -> Option<String> {
        args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
    };
    let path = bundle::bundles_path();
    let now = schedule::now_unix();
    let find = |bundles: &mut Vec<bundle::Bundle>, id: &str| -> Result<usize, String> {
        bundles
            .iter()
            .position(|b| b.id == id)
            .ok_or_else(|| "BUNDLE_NOT_FOUND".to_string())
    };
    match args.first().map(String::as_str) {
        Some("declare") => {
            let file = match opt("--file") {
                Some(f) => f,
                None => return fail(&mut out, "BUNDLE_INVALID", "bundle declare needs --file"),
            };
            let raw = match std::fs::read_to_string(&file) {
                Ok(r) if r.len() <= 64 * 1024 => r,
                _ => {
                    return fail(
                        &mut out,
                        "BUNDLE_INVALID",
                        "manifest unreadable or too large",
                    )
                }
            };
            let manifest: bundle::Manifest = match serde_json::from_str(&raw) {
                Ok(m) => m,
                Err(_) => return fail(&mut out, "BUNDLE_INVALID", "manifest is not valid JSON"),
            };
            let approval_text = manifest.human_readable();
            let result = bundle::with_locked_bundles(&path, |bundles| {
                let declared = bundle::Bundle::declare(manifest, now)?;
                if bundles.iter().any(|b| b.id == declared.id) {
                    return Err("BUNDLE_EXISTS".to_string());
                }
                let value = json!({"ok": true, "op": "bundle-declare",
                    "id": declared.id, "approvals": 0,
                    "totalBudgetMinor": declared.manifest.total_budget_minor(),
                    "approvalText": approval_text});
                Ok((value, Some(declared)))
            });
            match result {
                Ok(value) => {
                    write_json_line(&mut out, &value);
                    ExitCode::SUCCESS
                }
                Err(code) => fail(&mut out, &code, "Bundle declaration rejected"),
            }
        }
        Some("approve") => {
            let id = match opt("--id") {
                Some(v) => v,
                None => return fail(&mut out, "BUNDLE_INVALID", "bundle approve needs --id"),
            };
            let result = bundle::with_locked_bundles(&path, |bundles| {
                let idx = find(bundles, &id)?;
                bundles[idx].approve(now)?;
                let b = bundles[idx].clone();
                Ok((
                    json!({"ok": true, "op": "bundle-approve", "id": b.id,
                           "approvals": b.approvals}),
                    Some(b),
                ))
            });
            match result {
                Ok(value) => {
                    write_json_line(&mut out, &value);
                    ExitCode::SUCCESS
                }
                Err(code) => fail(&mut out, &code, "Bundle approval rejected"),
            }
        }
        Some("check") => {
            let (id, action, site) = match (opt("--id"), opt("--action"), opt("--site")) {
                (Some(i), Some(a), Some(s)) => (i, a, s),
                _ => {
                    return fail(
                        &mut out,
                        "BUNDLE_INVALID",
                        "bundle check needs --id --action --site",
                    )
                }
            };
            let result = bundle::load_bundles(&path).and_then(|bundles| {
                let b = bundles
                    .iter()
                    .find(|b| b.id == id)
                    .ok_or_else(|| "BUNDLE_NOT_FOUND".to_string())?;
                b.authorize(&action, &site, now)
            });
            match result {
                Ok(chunk) => {
                    write_json_line(
                        &mut out,
                        &json!({"ok": true, "op": "bundle-check", "allowed": true,
                                "chunk": chunk + 1}),
                    );
                    ExitCode::SUCCESS
                }
                Err(code) => fail(&mut out, &code, "Action outside the approved bundle"),
            }
        }
        Some("spend") => {
            let parsed = (
                opt("--id"),
                opt("--site"),
                opt("--amount-minor").and_then(|v| v.parse::<u64>().ok()),
                opt("--currency"),
                opt("--spend-id"),
            );
            let (id, site, amount, currency, spend_id) = match parsed {
                (Some(i), Some(s), Some(a), Some(c), Some(sp)) => (i, s, a, c, sp),
                _ => {
                    return fail(
                        &mut out,
                        "BUNDLE_INVALID",
                        "bundle spend needs --id --site --amount-minor --currency --spend-id",
                    )
                }
            };
            let result = bundle::with_locked_bundles(&path, |bundles| {
                let idx = find(bundles, &id)?;
                let remaining = bundles[idx].spend(&spend_id, &site, amount, &currency, now)?;
                let b = bundles[idx].clone();
                Ok((
                    json!({"ok": true, "op": "bundle-spend", "id": b.id,
                           "spentMinor": b.spent_minor, "remainingMinor": remaining,
                           "approvals": b.approvals}),
                    Some(b),
                ))
            });
            match result {
                Ok(value) => {
                    write_json_line(&mut out, &value);
                    ExitCode::SUCCESS
                }
                Err(code) => fail(&mut out, &code, "Spend rejected by budget envelope"),
            }
        }
        Some("status") => {
            let id = match opt("--id") {
                Some(v) => v,
                None => return fail(&mut out, "BUNDLE_INVALID", "bundle status needs --id"),
            };
            match bundle::load_bundles(&path) {
                Ok(bundles) => match bundles.iter().find(|b| b.id == id) {
                    Some(b) => {
                        write_json_line(
                            &mut out,
                            &json!({"ok": true, "op": "bundle-status", "id": b.id,
                                    "task": b.manifest.task,
                                    "approvals": b.approvals,
                                    "approved": b.approved_unix.is_some(),
                                    "expiresUnix": b.manifest.expires_unix,
                                    "currency": b.manifest.currency,
                                    "capMinor": b.manifest.total_budget_minor(),
                                    "spentMinor": b.spent_minor,
                                    "remainingMinor": b.remaining_minor(),
                                    "spends": b.spend_ids.len()}),
                        );
                        ExitCode::SUCCESS
                    }
                    None => fail(&mut out, "BUNDLE_NOT_FOUND", "No such bundle"),
                },
                Err(code) => fail(&mut out, &code, "Bundle store unreadable"),
            }
        }
        _ => fail(
            &mut out,
            "BUNDLE_INVALID",
            "Usage: bundle declare|approve|check|spend|status",
        ),
    }
}

fn run_ledger_mode(args: &[String]) -> ExitCode {
    let mut out = io::stdout().lock();
    let fail = |out: &mut io::StdoutLock<'_>, code: &str, msg: &str| {
        write_json_line(
            out,
            &make_error_response(None, Some("ledger"), code, msg, None),
        );
        ExitCode::from(2)
    };
    let opt = |name: &str| -> Option<String> {
        args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
    };
    let path = ledger::ledger_path();
    let now = schedule::now_unix();
    let scope_of = |out: &mut io::StdoutLock<'_>| -> Result<String, ExitCode> {
        let raw = opt("--scope")
            .ok_or_else(|| fail(out, "LEDGER_INVALID", "ledger needs --scope <url>"))?;
        ledger::scope_key(&raw, opt("--question").as_deref())
            .map_err(|code| fail(out, &code, "scope must be an http(s) URL"))
    };
    match args.first().map(String::as_str) {
        Some("claim") => {
            let agent = match opt("--agent") {
                Some(a) => a,
                None => return fail(&mut out, "LEDGER_INVALID", "ledger claim needs --agent"),
            };
            let scope = match scope_of(&mut out) {
                Ok(s) => s,
                Err(code) => return code,
            };
            let lease = opt("--lease-secs")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(ledger::DEFAULT_LEASE_SECS);
            let result =
                ledger::with_locked_ledger(&path, |l| match l.claim(&agent, &scope, lease, now) {
                    Ok(note) => Ok((
                        json!({"claimed": true, "scope": scope, "holder": agent,
                               "leaseExpiry": note.lease_expiry, "seq": note.seq}),
                        Some(note),
                    )),
                    Err(conflict) => Ok((
                        json!({"claimed": false, "scope": scope,
                               "holder": conflict.holder,
                               "leaseExpiry": conflict.lease_expiry}),
                        None,
                    )),
                });
            match result {
                Ok(result) => {
                    write_json_line(
                        &mut out,
                        &json!({"ok": true, "op": "ledger-claim",
                                "result": result, "modelCalls": 0}),
                    );
                    ExitCode::SUCCESS
                }
                Err(code) => fail(&mut out, &code, "Ledger unreadable; refusing to reset it"),
            }
        }
        Some("release") => {
            let agent = match opt("--agent") {
                Some(a) => a,
                None => return fail(&mut out, "LEDGER_INVALID", "ledger release needs --agent"),
            };
            let scope = match scope_of(&mut out) {
                Ok(s) => s,
                Err(code) => return code,
            };
            let result = ledger::with_locked_ledger(&path, |l| {
                let note = l.release(&agent, &scope, now)?;
                Ok((note.seq, Some(note)))
            });
            match result {
                Ok(seq) => {
                    write_json_line(
                        &mut out,
                        &json!({"ok": true, "op": "ledger-release",
                                "result": {"released": true, "scope": scope, "seq": seq},
                                "modelCalls": 0}),
                    );
                    ExitCode::SUCCESS
                }
                Err(code) => fail(&mut out, &code, "Only the claim holder can release"),
            }
        }
        Some("note") => {
            let (kind_raw, agent) = match (opt("--kind"), opt("--agent")) {
                (Some(k), Some(a)) => (k, a),
                _ => {
                    return fail(
                        &mut out,
                        "LEDGER_INVALID",
                        "ledger note needs --kind and --agent",
                    )
                }
            };
            let kind = match ledger::NoteKind::parse(&kind_raw) {
                Ok(k) => k,
                Err(code) => {
                    return fail(&mut out, &code, "kind must be FACT|FAIL|OBSERVED|RESULT (CORROBORATE/DISPUTE have their own commands)")
                }
            };
            let scope = match scope_of(&mut out) {
                Ok(s) => s,
                Err(code) => return code,
            };
            let (text, citation, hash) = (opt("--text"), opt("--citation"), opt("--hash"));
            let result = ledger::with_locked_ledger(&path, |l| {
                let note = l.note(
                    kind,
                    &agent,
                    &scope,
                    text.as_deref(),
                    citation.as_deref(),
                    hash.as_deref(),
                    now,
                )?;
                Ok((note.clone(), Some(note)))
            });
            match result {
                Ok(note) => {
                    write_json_line(
                        &mut out,
                        &json!({"ok": true, "op": "ledger-note",
                                "result": {"note": note}, "modelCalls": 0}),
                    );
                    ExitCode::SUCCESS
                }
                Err(code) => fail(
                    &mut out,
                    &code,
                    "FACT needs --citation <url> and --hash <sha256>",
                ),
            }
        }
        Some("delta") | Some("list") => {
            let since = opt("--since")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
            match ledger::load_notes(&path) {
                Ok(notes) => {
                    let l = ledger::Ledger::from_notes(notes);
                    let delta = l.delta(since);
                    let last = delta.last().map(|n| n.seq).unwrap_or(since);
                    let active: Vec<Value> = l
                        .active_claims(now)
                        .into_iter()
                        .map(|(scope, agent, expiry)| {
                            json!({"scope": scope, "holder": agent, "leaseExpiry": expiry})
                        })
                        .collect();
                    write_json_line(
                        &mut out,
                        &json!({"ok": true, "op": "ledger-delta",
                                "result": {"count": delta.len(), "notes": delta,
                                           "lastSeq": last, "activeClaims": active},
                                "modelCalls": 0}),
                    );
                    ExitCode::SUCCESS
                }
                Err(code) => fail(&mut out, &code, "Ledger unreadable; refusing to reset it"),
            }
        }

        Some("corroborate") | Some("dispute") => {
            let dispute = args.first().map(String::as_str) == Some("dispute");
            let (agent, target) = match (
                opt("--agent"),
                opt("--target").and_then(|v| v.parse::<u64>().ok()),
            ) {
                (Some(a), Some(t)) => (a, t),
                _ => {
                    return fail(
                        &mut out,
                        "LEDGER_INVALID",
                        "ledger corroborate|dispute needs --agent and --target <seq>",
                    )
                }
            };
            let (text, citation, hash) = (opt("--text"), opt("--citation"), opt("--hash"));
            let result = ledger::with_locked_ledger(&path, |l| {
                let note = if dispute {
                    l.dispute(
                        &agent,
                        target,
                        text.as_deref(),
                        citation.as_deref(),
                        hash.as_deref(),
                        now,
                    )?
                } else {
                    l.corroborate(
                        &agent,
                        target,
                        citation.as_deref(),
                        hash.as_deref(),
                        text.as_deref(),
                        now,
                    )?
                };
                Ok((note.clone(), Some(note)))
            });
            match result {
                Ok(note) => {
                    write_json_line(
                        &mut out,
                        &json!({"ok": true,
                                "op": if dispute { "ledger-dispute" } else { "ledger-corroborate" },
                                "result": {"note": note}, "modelCalls": 0}),
                    );
                    ExitCode::SUCCESS
                }
                Err(code) => fail(
                    &mut out,
                    &code,
                    "Corroboration needs a different agent + independent-host evidence; dispute needs a reason",
                ),
            }
        }
        Some("digest") => {
            let budget = opt("--budget-bytes")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(4096);
            match ledger::load_notes(&path) {
                Ok(notes) => {
                    let l = ledger::Ledger::from_notes(notes);
                    let digest = research::digest(&l, now, budget);
                    write_json_line(
                        &mut out,
                        &json!({"ok": true, "op": "ledger-digest",
                                "result": digest, "modelCalls": 0}),
                    );
                    ExitCode::SUCCESS
                }
                Err(code) => fail(&mut out, &code, "Ledger unreadable; refusing to reset it"),
            }
        }
        Some("search") => {
            let query = match args.get(1) {
                Some(q) => q.clone(),
                None => return fail(&mut out, "LEDGER_INVALID", "Usage: ledger search <query>"),
            };
            match ledger::load_notes(&path) {
                Ok(notes) => {
                    let l = ledger::Ledger::from_notes(notes);
                    let hits = l.search(&query);
                    write_json_line(
                        &mut out,
                        &json!({"ok": true, "op": "ledger-search",
                                "result": {"count": hits.len(), "notes": hits},
                                "modelCalls": 0}),
                    );
                    ExitCode::SUCCESS
                }
                Err(code) => fail(&mut out, &code, "Ledger unreadable; refusing to reset it"),
            }
        }
        _ => fail(
            &mut out,
            "LEDGER_INVALID",
            "Usage: ledger claim|release|note|corroborate|dispute|digest|delta|list|search",
        ),
    }
}

fn run_apispec_mode(args: &[String]) -> ExitCode {
    let mut out = io::stdout().lock();
    let fail = |out: &mut dyn Write, msg: &str| -> ExitCode {
        let _ = writeln!(
            out,
            "{}",
            make_error_response(None, Some("api-spec"), "APISPEC_INVALID", msg, None)
        );
        ExitCode::from(2)
    };
    let Some(input_path) = args.first() else {
        return fail(
            &mut out,
            "Usage: api-spec <input.json> [--emit-replay <file.jsonl>]",
        );
    };
    let raw = match std::fs::read_to_string(input_path) {
        Ok(r) => r,
        Err(e) => return fail(&mut out, &format!("cannot read input: {e}")),
    };
    let input: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => return fail(&mut out, &format!("input is not JSON: {e}")),
    };
    let spec = match apispec::compile(&input) {
        Ok(s) => s,
        Err(e) => return fail(&mut out, &e),
    };
    if let Some(pos) = args.iter().position(|a| a == "--emit-replay") {
        let Some(path) = args.get(pos + 1) else {
            return fail(&mut out, "--emit-replay requires a path");
        };
        match apispec::replay_jsonl(&spec) {
            Ok(jsonl) => {
                if let Err(e) = std::fs::write(path, jsonl) {
                    return fail(&mut out, &format!("cannot write replay: {e}"));
                }
            }
            Err(e) => return fail(&mut out, &e),
        }
    }
    if let Some(pos) = args.iter().position(|a| a == "--check-params") {
        let Some(raw_params) = args.get(pos + 1) else {
            return fail(&mut out, "--check-params requires a JSON object");
        };
        let params: Value = match serde_json::from_str(raw_params) {
            Ok(v) => v,
            Err(e) => return fail(&mut out, &format!("params not JSON: {e}")),
        };
        if let Err(e) = apispec::validate_params(&spec, &params) {
            return fail(&mut out, &e);
        }
    }
    let _ = writeln!(out, "{}", json!({"ok":true,"op":"api-spec","result":spec}));
    ExitCode::SUCCESS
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
        Mode::Bridge => run_bridge_mode(opts),
        Mode::Schedule => run_schedule_mode(&opts.schedule_args),
        Mode::Ledger => run_ledger_mode(&opts.ledger_args),
        Mode::Bundle => run_bundle_mode(&opts.bundle_args),
        Mode::ApiSpec => run_apispec_mode(&opts.apispec_args),
        Mode::Pay => run_pay_mode(&opts.pay_args),
        Mode::Secret => run_secret_mode(&opts.secret_args),
        Mode::Trade => trade::run_trade_mode(&opts.trade_args),
        Mode::Docgen => docgen::run_docgen_mode(&opts.docgen_args),
        Mode::Template => template::run_template_mode(&opts.template_args),
        Mode::Tender => tender::run_tender_mode(&opts.tender_args),
        Mode::Ide => ide::run_ide_mode(&opts.ide_args),
        Mode::Design => design::run_design_mode(&opts.design_args),
        Mode::Platform => platform::run_platform_mode(&opts.platform_args),
        Mode::Loop => frontier::run_loop_mode(&opts.loop_args),
        Mode::Defence => defence::run_defence_mode(&opts.defence_args),
        Mode::Replay | Mode::Jsonl | Mode::Interactive => {
            let term_flag = Arc::new(AtomicBool::new(false));
            let _ = flag::register(SIGINT, Arc::clone(&term_flag));
            let _ = flag::register(SIGTERM, Arc::clone(&term_flag));
            crate::cdp::register_term_flag(Arc::clone(&term_flag));

            let mut engine = engine::Engine::new();
            let mut opts = opts;
            engine.policy = opts.policy.take();
            engine.precision = opts.precision;
            engine.eager = opts.eager;
            engine.headed = opts.headed;
            engine.profile = opts.profile.clone();
            engine.bundle_id = opts.bundle_id.clone();
            if opts.prelaunch {
                engine.start_prelaunch();
            }
            if opts.fixture_api {
                engine.fixture_api = worker::FixtureServer::grant();
                if engine.fixture_api.is_none() {
                    return ExitCode::FAILURE;
                }
            }
            match opts.mode {
                Mode::Replay => run_replay_mode(&mut engine, &opts, &term_flag),
                Mode::Jsonl => {
                    run_stream_mode(&mut engine, false, opts.compact, opts.terse, &term_flag)
                }
                Mode::Interactive => {
                    run_stream_mode(&mut engine, true, opts.compact, opts.terse, &term_flag)
                }
                _ => ExitCode::SUCCESS,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(v: &Value) -> usize {
        serde_json::to_vec(v).unwrap().len()
    }

    fn discover_reply(n: usize) -> Value {
        let elements: Vec<Value> = (0..n)
            .map(|i| {
                json!({
                    "ref": format!("e{}", i + 1),
                    "tag": "input",
                    "type": "text",
                    "role": "input",
                    "id": format!("f{i}"),
                    "label": format!("Enter value {i}"),
                    "disabled": false
                })
            })
            .collect();
        json!({
            "id": "3", "op": "discover", "ok": true, "modelCalls": 0,
            "result": { "count": n, "elements": elements, "truncated": false }
        })
    }

    #[test]
    fn compact_discover_keeps_string_label() {
        let out = compact_response(&discover_reply(2));
        let els = out["result"]["elements"].as_array().unwrap();
        assert_eq!(els[0]["label"], json!("Enter value 0"));
        assert_eq!(els[1]["label"], json!("Enter value 1"));
    }

    #[test]
    fn terse_fill_byte_budget_and_facts() {
        let reply = json!({
            "id": "4", "op": "fill", "ok": true, "modelCalls": 0,
            "result": { "filled": true, "confirmed": true }
        });
        let out = terse_response(&reply);
        assert_eq!(out["i"], json!("4"));
        assert_eq!(out["o"], json!("fill"));
        assert_eq!(out["r"]["f"], json!(1));
        assert_eq!(out["r"]["c"], json!(1));
        assert!(out.get("mc").is_none(), "modelCalls 0 must be omitted");
        assert!(bytes(&out) <= 48, "terse fill {}B over budget", bytes(&out));
        assert!(bytes(&out) < bytes(&compact_response(&reply)));
    }

    #[test]
    fn terse_discover_tuples_keep_labels_and_shrink() {
        let reply = discover_reply(15);
        let out = terse_response(&reply);
        assert_eq!(out["r"]["c"], json!(15));
        let els = out["r"]["e"].as_array().unwrap();
        assert_eq!(els.len(), 15);
        assert_eq!(els[0][0], json!("e1"));
        assert_eq!(els[0][1], json!("input"));
        assert_eq!(els[0][2], json!("Enter value 0"));
        assert_eq!(els[14][2], json!("Enter value 14"));
        let (tb, cb) = (bytes(&out), bytes(&compact_response(&reply)));
        assert!(tb * 100 < cb * 60, "terse {tb}B not <60% of compact {cb}B");
    }

    #[test]
    fn terse_delta_patch_shrinks_and_keeps_facts() {
        let reply = json!({
            "id": "5", "op": "discover", "ok": true, "modelCalls": 0,
            "result": { "epoch": 3, "count": 15, "truncated": false,
                "delta": { "document": 7, "base": 2, "revision": 3,
                    "added": [{ "ref": "e16", "tag": "button", "type": null,
                                "role": "button", "id": "add", "label": "Add row",
                                "disabled": false }],
                    "changed": [["e3", { "disabled": true }]],
                    "removed": ["e9"],
                    "page": { "title": "Orders (2)", "focus": "e16" },
                    "untrusted": true } }
        });
        let out = terse_response(&reply);
        let r = &out["r"];
        assert_eq!(r["c"], json!(15));
        assert_eq!(r["d"], json!(7));
        assert_eq!(r["b"], json!(2));
        assert_eq!(r["r"], json!(3));
        assert_eq!(r["a"][0][0], json!("e16"));
        assert_eq!(r["a"][0][2], json!("Add row"));
        assert_eq!(r["h"], json!([["e3", { "disabled": true }]]));
        assert_eq!(r["x"], json!(["e9"]));
        assert_eq!(r["p"], json!({"t": "Orders (2)", "f": "e16"}));
        assert!(bytes(&out) < bytes(&reply) / 2);
        // Unchanged patch: no a/h/x/p keys at all.
        let quiet = json!({
            "id": "6", "op": "discover", "ok": true, "modelCalls": 0,
            "result": { "epoch": 4, "count": 15, "truncated": false,
                "delta": { "document": 7, "base": 3, "revision": 4,
                    "added": [], "changed": [], "removed": [],
                    "untrusted": true } }
        });
        let out = terse_response(&quiet);
        assert!(out["r"].get("a").is_none() && out["r"].get("p").is_none());
        assert!(out["r"].get("o").is_none(), "no order change, no o key");
        assert!(bytes(&out) <= 64, "unchanged terse delta {}B", bytes(&out));
        // DIFF-03: explicit order survives terse encoding as o.
        let reordered = json!({
            "id": "7", "op": "discover", "ok": true, "modelCalls": 0,
            "result": { "epoch": 5, "count": 3, "truncated": false,
                "delta": { "document": 7, "base": 4, "revision": 5,
                    "added": [], "changed": [], "removed": [],
                    "order": ["e3", "e1", "e2"],
                    "untrusted": true } }
        });
        let out = terse_response(&reordered);
        assert_eq!(out["r"]["o"], json!(["e3", "e1", "e2"]));
    }

    #[test]
    fn terse_extract_keeps_untrusted_signal() {
        let reply = json!({
            "id": "5", "op": "extract", "ok": true, "modelCalls": 0,
            "result": { "text": "Hello Sarthi", "mode": "text", "untrusted": true, "truncated": false }
        });
        let out = terse_response(&reply);
        assert_eq!(out["r"]["t"], json!("Hello Sarthi"));
        assert_eq!(out["r"]["m"], json!("text"));
        assert_eq!(out["r"]["u"], json!(1));
        assert!(out["r"].get("tr").is_none());
        assert!(bytes(&out) < bytes(&compact_response(&reply)));
    }

    #[test]
    fn terse_error_shape() {
        let reply = json!({
            "id": "9", "op": "fill", "ok": false, "modelCalls": 0,
            "error": { "code": "STALE_REF", "message": "Reference \"e9\" is stale", "retryable": true }
        });
        let out = terse_response(&reply);
        assert_eq!(out["e"]["c"], json!("STALE_REF"));
        assert_eq!(out["e"]["r"], json!(1));
        assert!(out.get("r").is_none());
        assert!(bytes(&out) < bytes(&compact_response(&reply)));
    }

    #[test]
    fn terse_keeps_nonzero_model_calls() {
        let reply = json!({
            "id": "1", "op": "ping", "ok": true, "modelCalls": 2,
            "result": { "pong": true }
        });
        let out = terse_response(&reply);
        assert_eq!(out["mc"], json!(2));
        assert_eq!(out["r"]["p"], json!(1));
    }

    #[test]
    fn terse_navigate_title_plain_string() {
        let reply = json!({
            "id": "2", "op": "navigate", "ok": true, "modelCalls": 0,
            "result": { "url": "http://127.0.0.1/", "status": 200,
                        "title": { "text": "Stock Order Form", "untrusted": true, "truncated": false } }
        });
        let out = terse_response(&reply);
        assert_eq!(out["r"]["t"], json!("Stock Order Form"));
        assert_eq!(out["r"]["s"], json!(200));
        assert!(bytes(&out) < bytes(&compact_response(&reply)));
    }

    #[test]
    fn terse_unknown_op_passes_result_through() {
        let reply = json!({
            "id": "7", "op": "custom-op", "ok": true, "modelCalls": 0,
            "result": { "anything": [1, 2, 3] }
        });
        let out = terse_response(&reply);
        assert_eq!(out["r"], json!({ "anything": [1, 2, 3] }));
        assert_eq!(out["o"], json!("custom-op"));
    }
}
