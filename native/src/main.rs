mod adblock;
mod apispec;
mod artifact;
mod avatar;
mod bridge;
mod browse;
mod bundle;
mod cdp;
mod consent;
mod consent_hold;
mod context_pack;
mod convergence;
mod coverage;
mod cpu_cost;
mod deadline;
mod deadline_sched;
mod decision;
mod decision_sync;
mod defence;
mod design;
mod docgen;
mod engine;
mod errcontract;
mod feed;
mod frontier;
mod gym;
mod gym_curriculum;
mod gym_driver;
mod gym_sim;
mod human_approval;
mod ide;
mod ir;
mod iterations;
mod latency;
mod ledger;
#[allow(dead_code)] // MANDATE-01 prototype, not yet wired into dispatch
mod mandate;
mod mcp;
mod memory;
mod module;
mod ocr;
#[allow(dead_code)] // OUTBOX-01 transactional outbox, not yet wired into dispatch
mod outbox;
mod parallel;
mod paybridge;
mod platform;
#[allow(dead_code)] // preview friction metrics, not yet wired into dispatch
mod preview_metrics;
mod privdrop;
mod profile;
mod program;
mod protection;
mod proxy;
mod replay_guard;
mod replay_journal;
mod research;
mod research_mcp;
mod schedule;
mod secret;
mod signals;
mod stacks;
mod stateauth;
mod strategy;
mod synthesis;
#[allow(dead_code)]
// TATKAL-01 protocol library; CLI wires plan/simulate/status, executor wiring pending
mod tatkal;
mod template;
mod tender;
#[allow(dead_code)]
// agent40 renderer: help wired, status/permission renderers library ke roop mein
mod termux;
#[allow(dead_code)] // TIME-01 virtual-clock spike, not wired into live paths
mod time_engine;
mod trade;
mod trade_goal;
mod trade_run;
mod trade_setup;
mod tradecore;
mod trust;
mod upstox_live;
mod visualize;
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
    Context,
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
    Parallel,
    Loop,
    Defence,
    Decision,
    Approve,
    Module,
    Library,
    Trust,
    Tatkal,
    Avatar,
    Memory,
    Help,
    Version,
}

struct CliOpts {
    mode: Mode,
    compact: bool,
    terse: bool,
    replay_file: Option<String>,
    replay_idempotency_key: Option<String>,
    replay_dry_run: bool,
    replay_spec: Option<String>,
    replay_spec_pubkey: Option<String>,
    replay_allow_unsigned: bool,
    replay_spec_revocations: Option<String>,
    params: Map<String, Value>,
    params_seen: bool,
    worker_grant: Option<String>,
    fixture_api: bool,
    mcp: bool,
    research: bool,
    research_agent: Option<String>,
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
    context_args: Vec<String>,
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
    parallel_args: Vec<String>,
    loop_args: Vec<String>,
    defence_args: Vec<String>,
    decision_args: Vec<String>,
    approve_args: Vec<String>,
    module_args: Vec<String>,
    library_args: Vec<String>,
    trust_args: Vec<String>,
    tatkal_args: Vec<String>,
    avatar_args: Vec<String>,
    memory_args: Vec<String>,
    avatar_hud: bool,
    bundle_id: Option<String>,
    bundle_origin: Option<String>,
    help_topic: Option<String>,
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
    let contract = errcontract::error_contract_for(code);
    let mut err = Map::new();
    err.insert("code".to_string(), Value::String(code.to_string()));
    err.insert("message".to_string(), Value::String(bounded_msg));
    // Same contract as engine::EngineError::to_json: retryable only
    // when resending after details.nextStep is known-safe.
    err.insert(
        "retryable".to_string(),
        Value::Bool(contract.map(|c| c.retryable).unwrap_or(false)),
    );
    let mut details = details.filter(|d| d.is_object());
    if let Some(c) = contract {
        let step = json!({"kind": c.next_step_kind, "message": c.next_step_message});
        match details {
            Some(Value::Object(ref mut map)) => {
                // Strict-args hints (drop_or_correct_flag, ...) are more
                // specific than the generic fix_input hint: keep them.
                map.entry("nextStep".to_string()).or_insert(step);
            }
            None => details = Some(json!({"nextStep": step})),
            Some(_) => unreachable!("details filtered to objects above"),
        }
    }
    if let Some(d) = details {
        err.insert("details".to_string(), d);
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

/// Value-free `details` for a strict-args rejection: the typed
/// next_step hint (kind + flag name only, never a value).
fn arg_error_details(e: &errcontract::ArgError) -> Value {
    let mut step = Map::new();
    step.insert(
        "kind".to_string(),
        Value::String(e.next_step_kind.to_string()),
    );
    if let Some(flag) = &e.next_step_flag {
        step.insert("flag".to_string(), Value::String(flag.clone()));
    }
    let mut details = Map::new();
    details.insert("nextStep".to_string(), Value::Object(step));
    Value::Object(details)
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

fn version_line() -> String {
    format!("nexus {}", env!("CARGO_PKG_VERSION"))
}

const HELP_TEXT: &str = "\
Nexus Native Browser Runtime CLI

Usage:
  nexus [options]                     Interactive REPL (TTY) or JSONL stream (piped stdin)
  nexus --jsonl [options]             Strict JSONL request/response streaming on stdin/stdout
  nexus --jsonl --avatar-hud          Wahi stream + stderr par avatar HUD, side mein har op ki asal linein
  nexus --interactive [options]       Force interactive line prompt mode
  nexus replay <file.jsonl> [options] Deterministic parameterized batch replay (stop on failure; --spec binds it to an api-spec)
  nexus --worker <grant>              Run restricted host worker over fd 3/4
  nexus --sandbox-probe               Run browser sandbox diagnostics
  nexus bridge --profile <name> --bundle <id> [--headed]  Authenticated JSONL bridge to this machine's profile
                           (--headed: visible Chrome here, owner watches live)
  nexus schedule add <name> --every <60s|5m|2h|1d> --file <replay.jsonl> [--profile <name>] [--watch | --on-change <action.jsonl>]
  nexus schedule list|remove <name>|run-due   Persistent scheduler (survives restarts)
  nexus ledger claim|release --agent <id> --scope <url> [--question <q>] [--lease-secs <n>]
  nexus ledger note --kind <FACT|FAIL|OBSERVED|RESULT> --agent <id> --scope <url> [--text <t>] [--citation <url>] [--hash <sha256>]
  nexus ledger delta [--since <seq>] | list | search <query>   Swarm ledger (claim dedup + typed notes)
  nexus ledger corroborate --agent <id> --target <seq> --citation <url> --hash <sha256> [--text <t>]
  nexus ledger dispute --agent <id> --target <seq> --text <reason> [--citation <url> --hash <sha256>]
  nexus ledger digest [--budget-bytes <n>]   Frontier digest: disputed-first, ready gate
  nexus ledger visualize --format <json|markdown|mermaid|html> [--budget-bytes <n>] [--max-nodes <n>] [--max-edges <n>] [--max-items <n>] [--max-label-bytes <n>] [--direction <TD|LR>]   Read-only bounded research visualization
  nexus context pack --query <q> (--manifest <m.json> | --file <p>...) [--root <dir>] [--budget-bytes <n>] [--budget-tokens <n>] [--max-spans <n>] [--format json|compact] [--intent answer|explore|find_all]   Deterministic source-bound context pack (no ML/network/ledger)
  nexus context open --file <p> --start-byte <n> [--end-byte <m>] [--max-bytes <k>] [--expect-sha256 <64hex>]   Verify and read exact UTF-8 byte range
  nexus bundle declare --file <manifest.json>   Permission bundle: chunks mein declare, approval text print (optional observeFields: {fields, maxObserves, maxBytes} on exact origins)
  nexus bundle approve --id <id>                Tumhare sudo wale sign ko lagata hai; khud approve nahi karta
  nexus bundle check --id <id> --action <op> --site <host>
  nexus bundle spend --id <id> --site <host> --amount-minor <n> --currency <INR> --spend-id <id>
  nexus template demo [--out-dir <dir>]   Template PPT recreation: same design, naya problem, color variation
  nexus template parse <file.pptx>        Asli template parse: geometry/colors/fonts + unsupported list
  sudo -k nexus approve init              Make the approver key (once per machine; root and your password)
  sudo -k nexus approve run <plan.json>   Approve a whole bounded run before it starts
  sudo -k nexus approve consent|strategy <code>   Approve one held request, or one strategy journal
  sudo -k nexus trade approve <code>      Approve a trading run
  nexus trade demo              Deterministic trade core, local fixture (koi asli broker/paisa nahi)
  nexus trade paper demo|open|submit|reconcile|status|kill   Paper trading: nakli paisa, journaled, asli venue tak raasta hi nahi
  nexus trade strategy demo|journal <path> status|approve --plan-id <id>|queue|settle|kill   Deterministic strategy: ek explicit approval, model sirf workflow trigger, paper execution, journaled session restart-proof
  nexus trade feed demo [--broker mock|dhan|upstox|fyers | --config <json>] | brokers   Broker-agnostic recorded feed -> Signal -> paper fill (asli broker feed nahi)
  nexus trade gym manual|scenarios|curriculum|demo|start|step   Adverse-condition paper gym: blind driver, curriculum, promotion gate
  nexus trade setup [--amount <rupee> --broker dhan|upstox|fyers|mock]   One-command paper setup: amount+broker do, baaki AI set kare, max loss sabse bada, profit guarantee nahi
  nexus tender fill <input.json> <output.docx>   Tender form bharo: sensitive fields secretRef se, plain refuse
  nexus tender scan-text <form.txt> <output.json> Text-layer form se field skeleton
  nexus tender scan-image <form.png|jpg|pdf> <skeleton.json> [--lang eng+hin] [--docx out.docx]  Local OCR se scanned form ka skeleton (image bahar nahi jaati)
  nexus tender demo [outdir]    Nakli fixture demo + bench (asli data kabhi nahi)
  nexus ide spec <stack>         Proven workflow machine-readable (rust-cli|web-frontend|backend-api|mobile|data-ml|devops)
  nexus ide new <stack> <spec.json> <outdir>  Stack generator binary ke andar: gated prototype (rust-cli|web-frontend|backend-api|mobile|data-ml|devops)
  nexus ide change <dir> --add-field <name:kind>  Code change + rebuild + test
  nexus platform demo|lessons|plan <spec.json>  Multi-platform setup+GPU shard orchestration (mock, credential secretRef hi)
  nexus defence audit [--runs N]  Read-only machine jaanch: kernel/ports/disk/load/.ssh/firewall/UEFI/failed units, 0 writes 0 network, findings saboot ke saath
  nexus parallel validate <tasks.jsonl> --bundle <id> [--jobs N] [--per-origin N]  Parallel task spec jaanch (koi browser nahi khulta)
  nexus parallel run|resume <tasks.jsonl> --journal <path> --bundle <id> [--jobs N] [--per-origin N]  Difficult tasks parallel: warm worker pool, journal, duplicate-effect rok
  nexus parallel status --journal <path>  Journal se run ka haal (read-only)
  nexus design demo [outdir] | rules   Premium design workflow: niyam machine-readable, UI change ms mein
  nexus ide demo [outdir]        Vibe-coder demo: spec -> app -> gates -> change, numbers ke saath
  nexus bundle status --id <id>                 Budget envelope: spent/remaining/approvals
  nexus api-spec <input.json> [--emit-replay <file.jsonl>] [--check-params <json>] [--sign-key <keyfile>] [--spec-ttl-secs <secs>] [--library]  Website-to-API spec compile + replay (signed with --sign-key; --spec-ttl-secs expiry stamp, hash/signature-bound; --library = library-bound, sign key lazmi, default 30-day expiry, ttl max 90 din (7776000s) cap)
  nexus api-spec --gen-sign-key <keyfile>  Ed25519 sign key banao (0600, overwrite refuse; signerPubkey print hota hai, private kabhi nahi)
  nexus api-spec --make-revocations <input.json> --sign-key <keyfile>  Signed spec revocation list banao (input: revokedSpecSha256/revokedSignerPubkeys/ttlSecs, max 90 din)
  nexus docgen demo [outdir] | gen <docx|xlsx|pptx> <input.json> <output> | bench  Local document generation (network nahi)
  nexus secret put --id <id> --host <host>      Secret-blind vault: value stdin se (kabhi argv nahi), host-bound
  nexus secret list                             Sirf metadata (id/host/field), value kabhi nahi
  nexus secret remove --id <id>
  nexus decision status|enable|disable|purge|verify   Decision-model seekh: steps-only log (credentials kabhi nahi), privacy switch default band
  nexus decision record --op <op> --decision <option:n|not_now|handoff> [--outcome ok|error] [--host <host>]
  nexus decision export --out <file> | train-local | predict --prev-op <op> --prev-ok <true|false>
  nexus decision gate --candidate <metrics.json> | rollback | train-plan   Gate parkhe tabhi naya model; Kaggle batch plan private, delete-after-run
  nexus decision identity init|show|join-request|approve --request <hex>|install-cert --cert <hex>   Login key: ek user, multiple device, shared secret kabhi nahi
  nexus avatar show [--state idle|listening|thinking|speaking|happy|error] [--color red|blue|green|yellow] [--eyes film|wrath|arena] [--mood calm|alert|angry|smirk] [--aggression on|off] [--hacker] [--hud] [--hud-line <asal work line>] [--json]   Laal-hood ASCII character, rang user badal sakta hai (NEXUS_AVATAR_COLOR bhi)
  nexus avatar speak --text <text> [--fps N] [--duration-ms N]   Text se lip-sync frames (JSON)
  nexus avatar wav --file <voice.wav> [--fps N]   Awaaz ke amplitude se lip-sync frames (JSON)
  nexus avatar play --text <text> [--fps N] [--color <rang>] [--no-hacker]   Terminal mein hacker-feel animation, munh shabd-sync, CPU na ke barabar
  nexus avatar idle [--duration-ms N] [--fps N] [--json]   Chup baithe saans/sway motion, hoodie/chehra jeevant, CPU na ke barabar
  nexus module validate|preview <file> | install <file> | list | inspect <id>   Declarative module packet jaanch/preview/install (code execute nahi hota)
  nexus module verify <id>|--file <file> | enable|disable|remove <id> | kill-switch   Fake-data verify; kill-switch sab module band
  nexus module export <id> --out <file> --consent --preview-hash <hash>   Contribution export sirf consent + preview-hash match par
  nexus module example-ticket --out <file>   India timed-ticket example packet (live booking nahi)
  nexus module consent grant --accept-free-library | revoke | status   Free workflow library consent pehle, kabhi bhi wapas
  nexus module record-success <id> --outcome success|failure|unknown|stopped_for_user   Sirf verified success receipt
  nexus module auto-contribute <id>   Consent + success + privacy gate par free workflow local library mein
  nexus library list|search <term>|install <id>|proof <id>   Local module library: khojo, install, privacy proof
  nexus trust check <url> [--brand <brand>] [--action browse|login|payment|otp|card|submit]   Phishing/fraud jaanch; unknown = not_verified
  nexus trust compare --file <offers.json>   Price comparison; sasta not_verified recommended nahi hoga
  nexus trust registry list|add <origin> --confirm|remove <origin>   Apna trusted origin, explicit confirm par
  nexus trust override grant <origin> --action <action> --expires-at <unix> --confirm|list|revoke <origin> --action <action>
  nexus tatkal plan --file <plan.json> [--approve --confirm]   Predeclared Tatkal plan jaanch/approve (live booking nahi, berth guarantee nahi)
  nexus tatkal simulate [--users N] [--berths N] [--seed N]   10AM contention simulation: Nexus policy vs naive retry-all
  nexus tatkal status --plan-id <id>   Stored plan state; crash ke baad unknown = pehle reconcile
  nexus decision sync status|enable --target kaggle|drive|disable|bundle --out <file>|merge --out <file> --bundle <file>...|upload --bundle <file>   Relevant logs hi, signed bundle, upload sirf marzi+connect par

Options:
  --interactive, -i        Force interactive line prompt mode
  --human [--pace fast|balanced|conservative]   Pace website actions
  --allow-page URL [--allow-field '#id'] [--allow-click '#id'] [--allow-tab]
  --actions-per-minute N    Session budget for the granted page
  --eager-input-tasks       Opt into earlier page task execution after input
  --prelaunch               Launch Chrome in background at startup (warm first op)
  --profile <name>          Persistent profile vault (human sign-in bridge)
  --bundle <id>             Gate every op through this approved permission bundle
  --bundle-origin <origin>  Pin bundle territory to this exact scheme://host:port
  --headed                  Headed browser: human sign-in ceremony, or bridge live view
                           (nexus bridge --headed shows Chrome on this machine so the
                           profile owner can watch live; needs a local display session)
  --scheduler eco|precision Absolute deadline timer configuration
  --fixture-api            Grant only the bundled JSONL health check
  --jsonl                  Force JSONL streaming mode
  --compact                Emit token-saving compact JSON output (JSONL and replay)
  --terse                  Emit token-minimal terse JSON output (JSONL and replay; wins over --compact)
  --params <json>          JSON object of replay parameters
  --params-file <file>     JSON file of replay parameters
  --idempotency-key <key>  Replay-level idempotency key (replay mode only;
                           effect steps derive per-step keys from it)
  --dry-run                Replay preflight only, execute 0 steps (replay mode)
  --spec <spec.json>       Replay only: verify replay steps and whole spec
                           (replaySha256 + specSha256) before executing; fail-closed
  --spec-pubkey <64hex>    Replay only, requires --spec: pin the Ed25519 signer
                           (signed spec + matching pin hi chalega; fail-closed)
  --allow-unsigned         Replay only, explicit local-dev opt-out: bina
                           signature/pin/expiry chalega, result mein
                           unsignedDev:true; library-bound spec par refuse.
                           Default (bina flag) replay fail-closed hai:
                           signature + pin + expiry teeno lazmi
  --spec-revocations <file> Replay only, requires --spec + --spec-pubkey;
                           library-bound spec ke liye required hai:
                           signed fresh revocation list check; library
                           par list 7 din se purani (stale) refuse,
                           fresh (age <= 7 din) lazmi; library spec
                           ki remaining expiry 90 din (7776000s) cap
                           se zyada ho toh bhi refuse; revoked
                           spec/signer, tampered/stale/wrong-key list
                           sab fail-closed, --allow-unsigned waive nahi karta
  --worker <grant>         Execute restricted worker with grant token
  --sandbox-probe          Probe sandbox capabilities and print diagnostics
  --listen <addr>          Bridge listen address (default 127.0.0.1:47631, loopback only)
  --allow-non-loopback     Bridge: allow a private overlay address (Tailscale/WireGuard)
  --token-file <path>      Bridge token file (0600); or set NEXUS_BRIDGE_TOKEN
  --trust-peer <ip>        Bridge: trust this private overlay peer (repeatable,
                           needs --allow-non-loopback; no token transfer)
  --help, -h               Show this help text
  nexus help [topic]       Chhoti task-grouped help (ops|parallel|bundle|install|errors|status)
  --version, -V            Show version

Interactive commands:
  open <url> | discover | click <target> | fill <target> <value> | press [target] <key>
  select <target> <option text> | upload <target> <file name in the permission>
  drag <target> <target> | scroll <target|top|bottom|left|right>
  extract <target> [text|value|html] | wait <selector|text|load|networkidle|settled> [arg] [ms]
  assert <target> <equals|contains|matches|visible> [expected] | ping | reset | exit
";

fn print_help() {
    let mut out = io::stdout().lock();
    let _ = out.write_all(HELP_TEXT.as_bytes());
    let _ = out.flush();
}

/// Agent40 terminal UX: `nexus help [topic]` chhoti task-grouped
/// help deta hai (termux::render_help); `--help` purana poora
/// HELP_TEXT hi rehta hai taaki existing help cells na tootein.
/// Unknown topic = exit 2, value-free (topic echo nahi hota).
fn print_help_topic(topic: &str) -> ExitCode {
    match termux::render_help(topic) {
        Ok(text) => {
            let mut out = io::stdout().lock();
            let _ = out.write_all(text.as_bytes());
            let _ = out.flush();
            ExitCode::SUCCESS
        }
        Err(msg) => {
            eprintln!("ERROR {msg}");
            ExitCode::from(2)
        }
    }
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
    parse_args_from(env::args().skip(1).collect())
}

/// CLI-STRICT-04: ek mode hi chalega. Dusra alag mode flag
/// chup-chaap pehle ko nahi badlega (bridge ... --jsonl bridge
/// ko hi gayab kar deta tha); wahi mode dobara idempotent hai.
/// --help/--version jaankari hai: woh hamesha jeet-ta hai aur
/// kabhi execute nahi karta, chahe pehle aaye ya baad mein.
fn set_mode(mode: &mut Option<Mode>, new: Mode) -> Result<(), (String, String)> {
    match *mode {
        None => {
            *mode = Some(new);
            Ok(())
        }
        Some(m) if m == new => Ok(()),
        Some(Mode::Help | Mode::Version) => Ok(()),
        _ if matches!(new, Mode::Help | Mode::Version) => {
            *mode = Some(new);
            Ok(())
        }
        Some(_) => Err((
            "MALFORMED_INPUT".to_string(),
            "Conflicting CLI modes; pass exactly one mode".to_string(),
        )),
    }
}

fn parse_args_from(args: Vec<String>) -> Result<CliOpts, (String, String)> {
    let mut mode: Option<Mode> = None;
    let mut compact = false;
    let mut terse = false;
    let mut avatar_hud = false;
    let mut replay_file: Option<String> = None;
    let mut replay_idempotency_key: Option<String> = None;
    let mut replay_dry_run = false;
    let mut replay_spec: Option<String> = None;
    let mut replay_spec_pubkey: Option<String> = None;
    let mut replay_allow_unsigned = false;
    let mut replay_spec_revocations: Option<String> = None;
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
    // CLI-STRICT-04: singleton value flags dobara aayein toh
    // refuse — pehle aakhri chup-chaap jeet-ta tha, matlab
    // --bundle A --bundle B B ke neeche chal jaata tha.
    // --trust-peer jaan-bujhkar multi hai, is list mein nahi.
    let mut seen_singletons: std::collections::HashSet<&'static str> = Default::default();
    let dup = |flag: &str| {
        (
            "MALFORMED_INPUT".to_string(),
            format!("Duplicate CLI argument: {flag}"),
        )
    };
    let mut fixture_api = false;
    let mut mcp = false;
    let mut research = false;
    let mut research_agent: Option<String> = None;
    let mut schedule_args: Vec<String> = Vec::new();
    let mut ledger_args: Vec<String> = Vec::new();
    let mut context_args: Vec<String> = Vec::new();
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
    let mut parallel_args: Vec<String> = Vec::new();
    let mut loop_args: Vec<String> = Vec::new();
    let mut defence_args: Vec<String> = Vec::new();
    let mut decision_args: Vec<String> = Vec::new();
    let mut approve_args: Vec<String> = Vec::new();
    let mut module_args: Vec<String> = Vec::new();
    let mut library_args: Vec<String> = Vec::new();
    let mut trust_args: Vec<String> = Vec::new();
    let mut tatkal_args: Vec<String> = Vec::new();
    let mut avatar_args: Vec<String> = Vec::new();
    let mut memory_args: Vec<String> = Vec::new();
    let mut bundle_id: Option<String> = None;
    let mut bundle_origin: Option<String> = None;
    let mut worker_grant: Option<String> = None;
    let mut help_topic: Option<String> = None;
    let mut params_seen = false;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--help" | "-h" => set_mode(&mut mode, Mode::Help)?,
            "--version" | "-V" => set_mode(&mut mode, Mode::Version)?,
            "--interactive" | "-i" => set_mode(&mut mode, Mode::Interactive)?,
            // CLI-STRICT-07 (agent16): bool flags bhi singleton;
            // --compact --compact chup-chaap accept tha.
            "--eager-input-tasks" => {
                if !seen_singletons.insert("--eager-input-tasks") {
                    return Err(dup("--eager-input-tasks"));
                }
                eager = true;
            }
            "--prelaunch" => {
                if !seen_singletons.insert("--prelaunch") {
                    return Err(dup("--prelaunch"));
                }
                prelaunch = true;
            }
            "--headed" => {
                if !seen_singletons.insert("--headed") {
                    return Err(dup("--headed"));
                }
                headed = true;
            }
            "bridge" if mode.is_none() => mode = Some(Mode::Bridge),
            "help" if mode.is_none() => {
                // Agent40: nexus help [topic]; zyada/flag-jaisa
                // arg refuse, topic ki jaanch render_help karega.
                let rest = &args[i + 1..];
                help_topic = Some(match rest.len() {
                    0 => "root".to_string(),
                    1 if !rest[0].starts_with('-') && !rest[0].is_empty() => rest[0].clone(),
                    _ => return Err(bad()),
                });
                mode = Some(Mode::Help);
                break;
            }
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
            "context" if mode.is_none() => {
                mode = Some(Mode::Context);
                context_args = args[i + 1..].to_vec();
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
            "approve" if mode.is_none() => {
                mode = Some(Mode::Approve);
                approve_args = args[i + 1..].to_vec();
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
            "parallel" if mode.is_none() => {
                mode = Some(Mode::Parallel);
                parallel_args = args[i + 1..].to_vec();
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
            "decision" if mode.is_none() => {
                mode = Some(Mode::Decision);
                decision_args = args[i + 1..].to_vec();
                break;
            }
            "module" if mode.is_none() => {
                mode = Some(Mode::Module);
                module_args = args[i + 1..].to_vec();
                break;
            }
            "library" if mode.is_none() => {
                mode = Some(Mode::Library);
                library_args = args[i + 1..].to_vec();
                break;
            }
            "trust" if mode.is_none() => {
                mode = Some(Mode::Trust);
                trust_args = args[i + 1..].to_vec();
                break;
            }
            "tatkal" if mode.is_none() => {
                mode = Some(Mode::Tatkal);
                tatkal_args = args[i + 1..].to_vec();
                break;
            }
            "avatar" if mode.is_none() => {
                mode = Some(Mode::Avatar);
                avatar_args = args[i + 1..].to_vec();
                break;
            }
            "memory" if mode.is_none() => {
                mode = Some(Mode::Memory);
                memory_args = args[i + 1..].to_vec();
                break;
            }
            "--allow-non-loopback" => {
                if !seen_singletons.insert("--allow-non-loopback") {
                    return Err(dup("--allow-non-loopback"));
                }
                allow_non_loopback = true;
            }
            "--listen" => {
                if !seen_singletons.insert("--listen") {
                    return Err(dup("--listen"));
                }
                i += 1;
                // CLI-STRICT-07: --listen --token-file x mein
                // listen literal flag ban jaata tha, token gayab.
                match args.get(i) {
                    Some(v) if !v.is_empty() && !v.starts_with('-') => listen = Some(v.clone()),
                    _ => return Err(bad()),
                }
            }
            "--token-file" => {
                if !seen_singletons.insert("--token-file") {
                    return Err(dup("--token-file"));
                }
                i += 1;
                match args.get(i) {
                    Some(v) if !v.is_empty() && !(v.starts_with('-') && v.len() > 1) => {
                        token_file = Some(v.clone())
                    }
                    _ => return Err(bad()),
                }
            }
            "--trust-peer" => {
                i += 1;
                let raw = match args.get(i) {
                    Some(v) if !v.is_empty() && !v.starts_with('-') => v.clone(),
                    _ => return Err(bad()),
                };
                trust_peers.push(bridge::validate_trust_peer(&raw).map_err(|_| bad())?);
            }
            "--profile" => {
                if !seen_singletons.insert("--profile") {
                    return Err(dup("--profile"));
                }
                i += 1;
                // --profile --bundle b1: profile-name "--bundle"
                // valid tha, bundle chup-chaap gayab ho jaata tha.
                match args.get(i) {
                    Some(v) if !v.is_empty() && !v.starts_with('-') => profile = Some(v.clone()),
                    _ => return Err(bad()),
                }
            }
            "--bundle" => {
                if !seen_singletons.insert("--bundle") {
                    return Err(dup("--bundle"));
                }
                i += 1;
                let id = args.get(i).ok_or_else(bad)?;
                if id.trim().is_empty() || id.starts_with('-') {
                    return Err((
                        "MALFORMED_INPUT".to_string(),
                        "Missing or empty bundle id for --bundle".to_string(),
                    ));
                }
                bundle_id = Some(id.clone());
            }
            "--bundle-origin" => {
                // Agent47: exact-origin pin, only meaningful with
                // --bundle (validated after parse). Canonical
                // scheme://host[:port] only; anything else refuses
                // here rather than silently widening territory.
                if !seen_singletons.insert("--bundle-origin") {
                    return Err(dup("--bundle-origin"));
                }
                i += 1;
                let v = args.get(i).ok_or_else(bad)?;
                if v.trim().is_empty() || v.starts_with('-') {
                    return Err(bad());
                }
                bundle_origin = Some(v.clone());
            }
            "--human" => {
                if !seen_singletons.insert("--human") {
                    return Err(dup("--human"));
                }
                config.human = true;
            }
            "--allow-tab" => {
                if !seen_singletons.insert("--allow-tab") {
                    return Err(dup("--allow-tab"));
                }
                config.tab = true;
            }
            "--pace"
            | "--allow-page"
            | "--allow-field"
            | "--allow-click"
            | "--actions-per-minute"
            | "--scheduler" => {
                let flag: &'static str = match arg.as_str() {
                    "--pace" => "--pace",
                    "--allow-page" => "--allow-page",
                    "--allow-field" => "--allow-field",
                    "--allow-click" => "--allow-click",
                    "--actions-per-minute" => "--actions-per-minute",
                    _ => "--scheduler",
                };
                if !seen_singletons.insert(flag) {
                    return Err(dup(flag));
                }
                i += 1;
                let v = match args.get(i) {
                    Some(v) if !v.is_empty() && !(v.starts_with('-') && v.len() > 1) => v.clone(),
                    _ => return Err(bad()),
                };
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
            "--fixture-api" => {
                if !seen_singletons.insert("--fixture-api") {
                    return Err(dup("--fixture-api"));
                }
                fixture_api = true;
            }
            "--jsonl" => set_mode(&mut mode, Mode::Jsonl)?,
            // MCP face: JSONL mode (same gates/grants), MCP framing.
            "--mcp" => {
                if !seen_singletons.insert("--mcp") {
                    return Err(dup("--mcp"));
                }
                set_mode(&mut mode, Mode::Jsonl)?;
                mcp = true;
            }
            "--research" => {
                if !seen_singletons.insert("--research") {
                    return Err(dup("--research"));
                }
                research = true;
            }
            "--research-agent" => {
                if !seen_singletons.insert("--research-agent") {
                    return Err(dup("--research-agent"));
                }
                i += 1;
                let id = args.get(i).ok_or_else(|| {
                    (
                        "MALFORMED_INPUT".to_string(),
                        "Missing agent id for --research-agent".to_string(),
                    )
                })?;
                if id.is_empty() || id.starts_with('-') || !ledger::valid_agent_id(id) {
                    return Err((
                        "MALFORMED_INPUT".to_string(),
                        "Invalid agent id for --research-agent".to_string(),
                    ));
                }
                research_agent = Some(id.clone());
            }
            "--compact" => {
                if !seen_singletons.insert("--compact") {
                    return Err(dup("--compact"));
                }
                compact = true;
            }
            "--terse" => {
                if !seen_singletons.insert("--terse") {
                    return Err(dup("--terse"));
                }
                terse = true;
            }
            // AVATAR-22: asal kaam se judaa HUD (stderr).
            "--avatar-hud" => {
                if !seen_singletons.insert("--avatar-hud") {
                    return Err(dup("--avatar-hud"));
                }
                avatar_hud = true;
            }
            "--sandbox-probe" => set_mode(&mut mode, Mode::SandboxProbe)?,
            "--worker" => {
                if !seen_singletons.insert("--worker") {
                    return Err(dup("--worker"));
                }
                i += 1;
                // --worker --jsonl: grant="--jsonl", mode swallow.
                if i >= args.len() || args[i].is_empty() || args[i].starts_with('-') {
                    return Err((
                        "MALFORMED_INPUT".to_string(),
                        "Missing grant argument for --worker".to_string(),
                    ));
                }
                set_mode(&mut mode, Mode::Worker)?;
                worker_grant = Some(args[i].clone());
            }
            "--params" => {
                if !seen_singletons.insert("--params") {
                    return Err(dup("--params"));
                }
                i += 1;
                if i >= args.len() || args[i].is_empty() {
                    return Err((
                        "MALFORMED_INPUT".to_string(),
                        "Missing JSON argument for --params".to_string(),
                    ));
                }
                params_seen = true;
                params = parse_params_object(&args[i], "--params")?;
            }
            "--params-file" => {
                // --params aur --params-file ek hi singleton:
                // dono aayein toh kaun jeeta, chup-chaap tay nahi.
                if !seen_singletons.insert("--params") {
                    return Err(dup("--params-file"));
                }
                i += 1;
                if i >= args.len()
                    || args[i].is_empty()
                    || (args[i].starts_with('-') && args[i].len() > 1)
                {
                    return Err((
                        "MALFORMED_INPUT".to_string(),
                        "Missing file path for --params-file".to_string(),
                    ));
                }
                params_seen = true;
                let content = read_bounded_file(&args[i], MAX_PARAMS_FILE_BYTES)?;
                params = parse_params_object(&content, "--params-file")?;
            }
            "--idempotency-key" => {
                if !seen_singletons.insert("--idempotency-key") {
                    return Err(dup("--idempotency-key"));
                }
                i += 1;
                if i >= args.len() || args[i].is_empty() || args[i].starts_with('-') {
                    return Err((
                        "MALFORMED_INPUT".to_string(),
                        "Missing idempotency key for --idempotency-key".to_string(),
                    ));
                }
                replay_idempotency_key = Some(args[i].clone());
            }
            "--dry-run" => {
                if !seen_singletons.insert("--dry-run") {
                    return Err(dup("--dry-run"));
                }
                replay_dry_run = true;
            }
            "--spec" => {
                if !seen_singletons.insert("--spec") {
                    return Err(dup("--spec"));
                }
                i += 1;
                if i >= args.len() || args[i].is_empty() || args[i].starts_with('-') {
                    return Err((
                        "MALFORMED_INPUT".to_string(),
                        "Missing spec file path for --spec".to_string(),
                    ));
                }
                replay_spec = Some(args[i].clone());
            }
            "--allow-unsigned" => {
                if !seen_singletons.insert("--allow-unsigned") {
                    return Err(dup("--allow-unsigned"));
                }
                replay_allow_unsigned = true;
            }
            "--spec-pubkey" => {
                if !seen_singletons.insert("--spec-pubkey") {
                    return Err(dup("--spec-pubkey"));
                }
                i += 1;
                if i >= args.len() || args[i].is_empty() || args[i].starts_with('-') {
                    return Err((
                        "MALFORMED_INPUT".to_string(),
                        "Missing signer pubkey for --spec-pubkey".to_string(),
                    ));
                }
                replay_spec_pubkey = Some(args[i].clone());
            }
            "--spec-revocations" => {
                if !seen_singletons.insert("--spec-revocations") {
                    return Err(dup("--spec-revocations"));
                }
                i += 1;
                if i >= args.len() || args[i].is_empty() || args[i].starts_with('-') {
                    return Err((
                        "MALFORMED_INPUT".to_string(),
                        "Missing revocation list path for --spec-revocations".to_string(),
                    ));
                }
                replay_spec_revocations = Some(args[i].clone());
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
                        // Value-free: --bogus=<secret> must not echo
                        // the value back (A20 credential echo).
                        format!(
                            "Unknown CLI argument: {}",
                            other.split('=').next().unwrap_or(other)
                        ),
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

    // --help/--version sirf jaankari hai: saath wale mode options
    // (bridge --profile/--bundle --help) use rok nahi sakte.
    let info_mode = matches!(resolved_mode, Mode::Help | Mode::Version);
    // CLI-STRICT-07 (agent16): --compact schedule list /
    // --params {} ledger list chup-chaap ignore ho jaate the.
    // Bridge bhi compact/terse use karta hai (TERSE-BRIDGE-01),
    // isliye Bridge gate mein shaamil hai (agent16 patch se farak).
    if !info_mode
        && (compact || terse)
        && !matches!(
            resolved_mode,
            Mode::Jsonl | Mode::Interactive | Mode::Replay | Mode::Bridge
        )
    {
        return Err(bad());
    }
    if mcp && (compact || terse) {
        return Err(bad());
    }
    if !info_mode && research && !mcp {
        return Err((
            "MALFORMED_INPUT".to_string(),
            "--research requires --mcp".to_string(),
        ));
    }
    if !info_mode && research_agent.is_some() && !research {
        return Err((
            "MALFORMED_INPUT".to_string(),
            "--research-agent requires --research".to_string(),
        ));
    }
    if !info_mode && params_seen && resolved_mode != Mode::Replay {
        return Err(bad());
    }
    if fixture_api && resolved_mode != Mode::Jsonl && !info_mode {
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
        && !info_mode
        && (fixture_api
            || !matches!(
                resolved_mode,
                Mode::Jsonl | Mode::Interactive | Mode::Bridge | Mode::Replay
            ))
    {
        return Err(bad());
    }
    if eager
        && !info_mode
        && !matches!(
            resolved_mode,
            Mode::Jsonl | Mode::Interactive | Mode::SandboxProbe
        )
    {
        return Err(bad());
    }
    // Profile vault / headed are human-bridge features: never in
    // worker mode, where the grant must bound all authority. Bridge
    // may be headed so the profile owner can watch a staged test
    // live on the same machine that owns the profile; the remote
    // peer still only drives allowlisted ops — headed changes
    // visibility, not authority.
    if headed
        && !info_mode
        && !matches!(
            resolved_mode,
            Mode::Jsonl | Mode::Interactive | Mode::Bridge
        )
    {
        return Err(bad());
    }
    if profile.is_some()
        && !info_mode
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
        && !info_mode
        && !matches!(
            resolved_mode,
            Mode::Jsonl | Mode::Interactive | Mode::Bridge | Mode::Replay
        )
    {
        return Err(bad());
    }
    // Agent47: an origin pin without its bundle would be a
    // silently-ignored safety flag; refuse. The pin must be a
    // canonical origin exactly as `nexus parallel` declares it.
    if bundle_origin.is_some() && !info_mode {
        if bundle_id.is_none()
            || !matches!(
                resolved_mode,
                Mode::Jsonl | Mode::Interactive | Mode::Bridge | Mode::Replay
            )
        {
            return Err((
                "MALFORMED_INPUT".to_string(),
                "--bundle-origin requires --bundle <id>".to_string(),
            ));
        }
        let pin = bundle_origin.as_deref().unwrap_or_default();
        let canonical = engine::origin_from_url(pin).is_some_and(|(scheme, host, port)| {
            matches!(scheme.as_str(), "http" | "https")
                && (pin == format!("{scheme}://{host}")
                    && port == if scheme == "https" { 443 } else { 80 }
                    || pin == format!("{scheme}://{host}:{port}"))
        });
        if !canonical {
            return Err((
                "MALFORMED_INPUT".to_string(),
                "--bundle-origin must be canonical scheme://host[:port]".to_string(),
            ));
        }
    }
    // The bridge exists to drive a human-signed-in profile; without one it
    // would be a remote-control surface with no purpose. Headed bridge is
    // allowed: the owner watches live on this same machine while the
    // remote peer still only drives allowlisted ops. Headed changes
    // visibility, not authority (same allowlist/audit/auth; root still
    // refused by privdrop, and a local display session is required).
    if resolved_mode == Mode::Bridge && profile.is_none() {
        return Err(bad());
    }
    // Every bridge must be gated by an approved permission bundle.
    // There is no opt-out flag: ungated bridges bypass egress and
    // action controls completely.
    if resolved_mode == Mode::Bridge && bundle_id.is_none() {
        return Err((
            "BUNDLE_REQUIRED".to_string(),
            "Bridge requires an approved permission bundle (--bundle <id>)".to_string(),
        ));
    }
    // Trusted-peer auth is an overlay identity claim; it is meaningless
    // (and dangerous) on a loopback-only bridge, and only bridge mode
    // may carry it.
    if !info_mode
        && !trust_peers.is_empty()
        && (resolved_mode != Mode::Bridge || !allow_non_loopback)
    {
        return Err(bad());
    }
    // REPLAY-GUARD-01: replay-only flags refuse outside replay
    // mode instead of being silently ignored.
    if !info_mode && resolved_mode != Mode::Replay {
        for (present, flag) in [
            (replay_idempotency_key.is_some(), "--idempotency-key"),
            (replay_dry_run, "--dry-run"),
            (replay_spec.is_some(), "--spec"),
            (replay_spec_pubkey.is_some(), "--spec-pubkey"),
            (replay_allow_unsigned, "--allow-unsigned"),
            (replay_spec_revocations.is_some(), "--spec-revocations"),
        ] {
            if present {
                return Err((
                    "MALFORMED_INPUT".to_string(),
                    format!("{flag} is only valid with replay mode"),
                ));
            }
        }
    }
    // APISPEC-07: pin bina --spec ke meaningless hai — chup-chaap
    // ignore hua toh chalane wala samjhega signature check hua.
    if !info_mode && replay_spec_revocations.is_some() && replay_spec.is_none() {
        return Err((
            "MALFORMED_INPUT".to_string(),
            "--spec-revocations requires --spec <spec.json>".to_string(),
        ));
    }
    if !info_mode && replay_spec_pubkey.is_some() && replay_spec.is_none() {
        return Err((
            "MALFORMED_INPUT".to_string(),
            "--spec-pubkey requires --spec <spec.json>".to_string(),
        ));
    }
    // CLI-STRICT-04: bridge-only flags bridge ke bahar refuse —
    // pehle --jsonl --listen/--allow-non-loopback chup-chaap
    // ignore ho jaate the, chalane wale ko lagta tha bridge
    // bandha hai jabki koi socket khula hi nahi tha.
    if !info_mode && resolved_mode != Mode::Bridge {
        for (present, flag) in [
            (listen.is_some(), "--listen"),
            (token_file.is_some(), "--token-file"),
            (allow_non_loopback, "--allow-non-loopback"),
        ] {
            if present {
                return Err((
                    "MALFORMED_INPUT".to_string(),
                    format!("{flag} is only valid with bridge mode"),
                ));
            }
        }
    }
    if let Some(name) = &profile {
        if !info_mode {
            crate::profile::validate_profile_name(name).map_err(|_| bad())?;
        }
    }
    let policy = if info_mode {
        None
    } else {
        config.build().map_err(|_| bad())?
    };
    if !info_mode
        && (precision || policy.is_some())
        && !matches!(resolved_mode, Mode::Interactive | Mode::Jsonl)
    {
        return Err(bad());
    }
    Ok(CliOpts {
        mcp,
        research,
        research_agent,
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
        replay_idempotency_key,
        replay_dry_run,
        replay_spec,
        replay_spec_pubkey,
        replay_allow_unsigned,
        replay_spec_revocations,
        params,
        params_seen,
        schedule_args,
        ledger_args,
        context_args,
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
        parallel_args,
        loop_args,
        defence_args,
        decision_args,
        approve_args,
        module_args,
        library_args,
        trust_args,
        tatkal_args,
        avatar_args,
        memory_args,
        avatar_hud,
        bundle_id,
        bundle_origin,
        worker_grant,
        fixture_api,
        help_topic,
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
            "failedSteps",
            "invalidSteps",
            "stepsExecuted",
            "stepsTotal",
            "stepsSucceeded",
            "stepsFailed",
            "completedSteps",
            "op",
            "ref",
            "param",
            "count",
            "lineNumber",
            "cause",
            "nextStep",
            "runningAsRoot",
            "phase",
            "specBound",
            "libraryBound",
            "unsignedDev",
            "specExpiresAtUnix",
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
    if obj.get("sensitive").and_then(|v| v.as_bool()) == Some(true) {
        item.insert("sensitive".to_string(), Value::Bool(true));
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
    // APISPEC-05/06/07/08 binding + signature + expiry evidence
    // survives compaction.
    for key in [
        "specBound",
        "libraryBound",
        "unsignedDev",
        "replaySha256",
        "specSha256",
        "specSigned",
        "signerPubkey",
        "specExpiresAtUnix",
        "revocationsChecked",
        "revocationIssuedAtUnix",
        "revocationExpiresAtUnix",
    ] {
        if let Some(v) = result.get(key) {
            out.insert(key.to_string(), v.clone());
        }
    }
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
            "pong": obj.get("pong").and_then(|v| v.as_bool()).unwrap_or(false),
            "healthy": obj.get("healthy").and_then(|v| v.as_bool()).unwrap_or(false),
            "launchable": obj.get("launchable").cloned().unwrap_or(Value::Null),
            "blockers": obj.get("blockers").cloned().unwrap_or(json!([]))
        }),
        Some("exit") => json!({
            "exited": obj.get("exited").and_then(|v| v.as_bool()).unwrap_or(false)
        }),
        Some("reset") => json!({
            "reset": obj.get("reset").and_then(|v| v.as_bool()).unwrap_or(false),
            "clearedOrigins": obj.get("clearedOrigins").and_then(|v| v.as_u64()).unwrap_or(0),
            "cookiesCleared": obj.get("cookiesCleared").and_then(|v| v.as_bool()).unwrap_or(false)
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
        Some(op @ ("select" | "upload" | "drag" | "scroll")) => {
            let keep: &[&str] = match op {
                "select" => &["selected", "changed", "confirmed", "navigated"],
                "upload" => &["uploaded", "confirmed", "files", "navigated"],
                "drag" => &["dragged", "confirmed", "changed", "navigated"],
                _ => &["moved", "inView", "y", "atStart", "atEnd"],
            };
            let kept = keep
                .iter()
                .filter_map(|k| Some((k.to_string(), obj.get(*k)?.clone())));
            Value::Object(kept.collect())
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
            // Evidence binding fields must survive compaction: they are
            // what a ledger FACT cites.
            for key in ["evidenceRecorded", "extractHash", "citationUrl"] {
                if let Some(v) = obj.get(key) {
                    out.insert(key.to_string(), v.clone());
                }
            }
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
    if obj.get("sensitive").and_then(|v| v.as_bool()) == Some(true) {
        extras.insert("s".to_string(), json!(1));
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
    if obj.get("specBound").and_then(|v| v.as_bool()) == Some(true) {
        out.insert("sb".to_string(), json!(1));
    }
    if obj.get("specSigned").and_then(|v| v.as_bool()) == Some(true) {
        out.insert("ss".to_string(), json!(1));
    }
    // APISPEC-08: se:1 = spec carries a (verified, unexpired)
    // expiresAtUnix; the value itself stays in full/compact output.
    if obj.get("unsignedDev").and_then(|v| v.as_bool()) == Some(true) {
        out.insert("ud".to_string(), json!(1));
    }
    if obj.get("libraryBound").and_then(|v| v.as_bool()) == Some(true) {
        out.insert("lb".to_string(), json!(1));
    }
    if obj.get("revocationsChecked").and_then(|v| v.as_bool()) == Some(true) {
        out.insert("rv".to_string(), json!(1));
    }
    if obj
        .get("specExpiresAtUnix")
        .and_then(|v| v.as_i64())
        .is_some_and(|v| v > 0)
    {
        out.insert("se".to_string(), json!(1));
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
        Some("ping") => json!({
            "p": terse_bool(obj.get("pong")),
            "h": terse_bool(obj.get("healthy"))
        }),
        Some("exit") => json!({ "x": terse_bool(obj.get("exited")) }),
        Some("reset") => json!({
            "r": terse_bool(obj.get("reset")),
            "co": obj.get("clearedOrigins").and_then(|v| v.as_u64()).unwrap_or(0)
        }),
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
        Some("select") => json!({ "s": terse_bool(obj.get("selected")),
                                  "c": terse_bool(obj.get("confirmed")) }),
        Some("upload") => json!({ "up": terse_bool(obj.get("uploaded")),
                                  "c": terse_bool(obj.get("confirmed")) }),
        Some("drag") => json!({ "dr": terse_bool(obj.get("dragged")),
                                "c": terse_bool(obj.get("confirmed")) }),
        Some("scroll") => json!({ "m": terse_bool(obj.get("moved")),
                                  "end": terse_bool(obj.get("atEnd")) }),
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
            if let Some(h) = obj.get("extractHash") {
                out.insert("eh".to_string(), h.clone());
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
        "select" | "upload" | "drag" => {
            if args.len() < 2 {
                return Err((
                    "MALFORMED_INPUT".to_string(),
                    format!(
                        "Usage: {cmd} <target> {}",
                        match cmd.as_str() {
                            "select" => "<visible option text>",
                            "upload" => "<file name in the permission>",
                            _ => "<target to drop on>",
                        }
                    ),
                ));
            }
            match cmd.as_str() {
                "select" => {
                    json!({ "op": "select", "target": args[0], "label": args[1..].join(" ") })
                }
                "upload" => json!({ "op": "upload", "target": args[0], "file": args[1] }),
                _ => json!({ "op": "drag", "target": args[0], "to": args[1] }),
            }
        }
        "scroll" => match args {
            [] => {
                return Err((
                    "MALFORMED_INPUT".to_string(),
                    "Usage: scroll <target|top|bottom|left|right>".to_string(),
                ))
            }
            [to, ..] if matches!(to.as_str(), "top" | "bottom" | "left" | "right") => {
                json!({ "op": "scroll", "to": to })
            }
            [target, ..] => json!({ "op": "scroll", "target": target }),
        },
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

/// Mainline-compatible default replay path (when `strict` is absent or false).
/// Preserves REPLAY-HONEST-01, REPLAY-PREFLIGHT-01/02, and REPLAY-IDEMP-01
/// (1-128 char keys, durable journal, unkeyed effect steps allowed,
/// stopOnFailure:false allowed with effect steps). `dryRun:true` validates
/// everything, executes zero steps, and claims nothing.
fn execute_replay_default(
    engine: &mut engine::Engine,
    id: Option<Value>,
    cmd: &Value,
    term_flag: &AtomicBool,
) -> Value {
    let Some(obj) = cmd.as_object() else {
        return make_error_response(
            id,
            Some("replay"),
            "MALFORMED_INPUT",
            "replay command must be a JSON object",
            Some(json!({"stepsExecuted": 0})),
        );
    };
    let Some(steps) = obj.get("steps").and_then(Value::as_array) else {
        return make_error_response(
            id,
            Some("replay"),
            "MALFORMED_INPUT",
            "replay requires a \"steps\" array",
            None,
        );
    };
    let params = obj
        .get("params")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let stop_on_failure = obj
        .get("stopOnFailure")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let dry_run = match obj.get("dryRun") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            return make_error_response(
                id,
                Some("replay"),
                "MALFORMED_INPUT",
                "replay \"dryRun\" must be a boolean",
                Some(json!({"stepsExecuted": 0})),
            );
        }
    };

    // REPLAY-IDEMP-01: key shape pehle — galat key par zero steps.
    let idempotency_key = match replay_journal::validate_key(obj.get("idempotencyKey")) {
        Ok(k) => k,
        Err(()) => {
            return make_error_response(
                id,
                Some("replay"),
                "MALFORMED_INPUT",
                "idempotencyKey must be a 1-128 char string without whitespace",
                Some(json!({"stepsExecuted": 0})),
            );
        }
    };
    // REPLAY-PREFLIGHT-01: pehle saare steps materialize + validate;
    // ek bhi invalid toh zero steps execute honge, stopOnFailure
    // kuch bhi ho (engine op_replay wala hi niyam).
    let mut materialized_steps: Vec<Value> = Vec::with_capacity(steps.len());
    let mut invalid_steps: Vec<Value> = Vec::new();
    for (idx, step) in steps.iter().enumerate() {
        match substitute_params(step, &params) {
            Ok(m) => {
                if let Some((code, message)) = engine::validate_replay_step(&m) {
                    invalid_steps.push(json!({
                        "step": idx + 1,
                        "code": code,
                        "message": message,
                    }));
                }
                materialized_steps.push(m);
            }
            Err((code, msg, _details)) => {
                invalid_steps.push(json!({
                    "step": idx + 1,
                    "code": code,
                    "message": msg,
                }));
                materialized_steps.push(Value::Null);
            }
        }
    }
    if !invalid_steps.is_empty() {
        return make_error_response(
            id,
            Some("replay"),
            "REPLAY_PREFLIGHT_FAILED",
            &format!(
                "Replay preflight failed: {} of {} step(s) invalid, no steps executed",
                invalid_steps.len(),
                steps.len()
            ),
            Some(json!({
                "invalidSteps": invalid_steps,
                "stepsTotal": steps.len(),
                "stepsExecuted": 0
            })),
        );
    }

    if dry_run {
        return json!({
            "ok": true,
            "id": id.unwrap_or_else(|| Value::String("replay".to_string())),
            "op": "replay",
            "modelCalls": 0,
            "result": {
                "dryRun": true,
                "stepsTotal": steps.len(),
                "stepsCompleted": 0,
                "stepsExecuted": 0,
                "stepsSucceeded": 0,
                "stepsFailed": 0,
                "modelCalls": 0,
            }
        });
    }

    // REPLAY-IDEMP-01: claim execution se pehle, disk par —
    // duplicate/conflict par zero steps (engine op_replay wala
    // hi niyam, ek hi journal).
    let claim = match &idempotency_key {
        Some(key) => {
            let fp = replay_journal::fingerprint(&materialized_steps, stop_on_failure);
            match replay_journal::claim(&engine.replay_journal_dir, key, &fp) {
                replay_journal::Claim::Fresh(h) => Some(h),
                replay_journal::Claim::Duplicate { prior_outcome } => {
                    return make_error_response(
                        id,
                        Some("replay"),
                        "REPLAY_DUPLICATE",
                        "Replay idempotency key already claimed; no steps executed",
                        Some(json!({"priorOutcome": prior_outcome, "stepsExecuted": 0})),
                    );
                }
                replay_journal::Claim::Conflict => {
                    return make_error_response(
                        id,
                        Some("replay"),
                        "REPLAY_IDEMPOTENCY_CONFLICT",
                        "Idempotency key was claimed for a different replay spec",
                        Some(json!({"stepsExecuted": 0})),
                    );
                }
                replay_journal::Claim::Corrupt => {
                    return make_error_response(
                        id,
                        Some("replay"),
                        "REPLAY_JOURNAL_CORRUPT",
                        "Replay idempotency record is corrupt; refusing to execute",
                        Some(json!({"stepsExecuted": 0})),
                    );
                }
                replay_journal::Claim::Unavailable => {
                    return make_error_response(
                        id,
                        Some("replay"),
                        "REPLAY_JOURNAL_UNAVAILABLE",
                        "Replay idempotency journal unavailable; refusing to execute",
                        Some(json!({"stepsExecuted": 0})),
                    );
                }
            }
        }
        None => None,
    };

    let mut step_results = Vec::with_capacity(steps.len());
    for (idx, materialized) in materialized_steps.iter().enumerate() {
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

        let res = engine.execute(materialized);
        let mut entry = res.as_object().cloned().unwrap_or_default();
        entry.insert("step".to_string(), json!(idx + 1));
        let step_ok = res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
        step_results.push(Value::Object(entry));

        if !step_ok && stop_on_failure {
            if let Some(h) = &claim {
                h.complete("failed");
            }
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

    // REPLAY-HONEST-01: stop_on_failure=false par bhi failed step
    // top-level ok ko false karega — "aage badho" ka matlab failure
    // chhupana nahi hai. Result phir bhi poora milta hai taaki
    // caller har step ka haal dekh sake.
    let failed_steps: Vec<Value> = step_results
        .iter()
        .filter(|s| s.get("ok").and_then(|v| v.as_bool()) != Some(true))
        .filter_map(|s| s.get("step").cloned())
        .collect();
    let steps_failed = failed_steps.len();
    let steps_succeeded = step_results.len() - steps_failed;
    let result = json!({
        "stepsTotal": steps.len(),
        "stepsCompleted": step_results.len(),
        "stepsSucceeded": steps_succeeded,
        "stepsFailed": steps_failed,
        "modelCalls": 0,
        "steps": step_results
    });
    if steps_failed > 0 {
        if let Some(h) = &claim {
            h.complete("failed");
        }
        let mut resp = make_error_response(
            id,
            Some("replay"),
            "REPLAY_STEP_FAILURES",
            &format!(
                "Replay finished with {steps_failed} of {} step(s) failed",
                steps.len()
            ),
            Some(json!({
                "failedSteps": failed_steps,
                "stepsTotal": steps.len(),
                "stepsSucceeded": steps_succeeded,
                "stepsFailed": steps_failed
            })),
        );
        if let Some(obj) = resp.as_object_mut() {
            obj.insert("result".to_string(), result);
        }
        return resp;
    }
    if let Some(h) = &claim {
        h.complete("succeeded");
    }
    json!({
        "ok": true,
        "id": id.unwrap_or_else(|| Value::String("replay".to_string())),
        "op": "replay",
        "modelCalls": 0,
        "result": result
    })
}

/// REPLAY-GUARD-01 (agent09, wired by agent42): guarded replay
/// for the JSONL/CLI entry point. Opt-in via `"strict": true`;
/// absent or `false` dispatches to `execute_replay_default`.
fn execute_replay_guarded(
    engine: &mut engine::Engine,
    id: Option<Value>,
    cmd: &Value,
    term_flag: &AtomicBool,
) -> Value {
    let strict = match cmd.as_object().and_then(|o| o.get("strict")) {
        None | Some(Value::Bool(false)) => false,
        Some(Value::Bool(true)) => true,
        Some(_) => {
            return make_error_response(
                id,
                Some("replay"),
                "MALFORMED_INPUT",
                "replay \"strict\" must be a boolean",
                Some(json!({"stepsExecuted": 0})),
            );
        }
    };
    if !strict {
        return execute_replay_default(engine, id, cmd, term_flag);
    }
    let empty_params = Map::new();
    let params = match cmd.get("params") {
        None => &empty_params,
        Some(Value::Object(m)) => m,
        Some(_) => {
            return make_error_response(
                id,
                Some("replay"),
                "MALFORMED_INPUT",
                "replay \"params\" must be an object",
                None,
            )
        }
    };
    let Some(raw_steps) = cmd.get("steps").and_then(Value::as_array) else {
        return make_error_response(
            id,
            Some("replay"),
            "MALFORMED_INPUT",
            "replay requires a \"steps\" array",
            None,
        );
    };
    let mut steps = Vec::with_capacity(raw_steps.len());
    let mut sub_errors: Vec<(usize, &'static str, String)> = Vec::new();
    for (i, raw) in raw_steps.iter().enumerate() {
        match substitute_params(raw, params) {
            Ok(m) => steps.push(m),
            Err((code, msg, _details)) => {
                let code_static = match code.as_str() {
                    "MISSING_PARAM" => "MISSING_PARAM",
                    "MALFORMED_INPUT" => "MALFORMED_INPUT",
                    _ => "INTERNAL_ERROR",
                };
                sub_errors.push((i + 1, code_static, msg));
                steps.push(raw.clone());
            }
        }
    }
    let mut materialized_cmd = cmd.clone();
    if let Some(m) = materialized_cmd.as_object_mut() {
        m.insert("steps".to_string(), Value::Array(steps.clone()));
        // timeoutMs is an envelope field, not replay semantics;
        // strict selects this guarded path rather than a guard field.
        m.remove("timeoutMs");
        m.remove("strict");
    }
    let guard_result =
        replay_guard::preflight(&materialized_cmd, &|k| engine.replay_key_claimed(k));
    let mut invalid_steps: Vec<Value> = Vec::new();
    for (i, m) in steps.iter().enumerate() {
        let step_num = i + 1;
        if let Some((_, code, message)) = sub_errors.iter().find(|(s, _, _)| *s == step_num) {
            invalid_steps.push(json!({
                "step": step_num,
                "code": code,
                "message": message,
            }));
        } else if let Some((code, message)) = engine::validate_replay_step(m) {
            invalid_steps.push(json!({
                "step": step_num,
                "code": code,
                "message": message,
            }));
        }
    }
    let plan = match guard_result {
        Ok(p) => p,
        Err(violations) => {
            let mut merged: Vec<Value> = violations.iter().map(|v| v.to_json()).collect();
            let covered: std::collections::HashSet<u64> =
                violations.iter().map(|v| v.step as u64).collect();
            for item in &invalid_steps {
                if let Some(step_num) = item.get("step").and_then(Value::as_u64) {
                    if !covered.contains(&step_num) {
                        merged.push(item.clone());
                    }
                }
            }
            merged.sort_by_key(|v| v.get("step").and_then(Value::as_u64).unwrap_or(0));
            return make_error_response(
                id,
                Some("replay"),
                "REPLAY_PREFLIGHT_REFUSED",
                &format!(
                    "Replay refused in preflight: {} violation(s), 0 steps executed",
                    merged.len()
                ),
                Some(json!({
                    "violations": merged,
                    "stepsExecuted": 0,
                    "stepsTotal": steps.len(),
                })),
            );
        }
    };
    if !invalid_steps.is_empty() {
        return make_error_response(
            id,
            Some("replay"),
            "REPLAY_PREFLIGHT_FAILED",
            &format!(
                "Replay preflight failed: {} of {} step(s) invalid, no steps executed",
                invalid_steps.len(),
                steps.len()
            ),
            Some(json!({
                "invalidSteps": invalid_steps,
                "stepsTotal": steps.len(),
                "stepsExecuted": 0,
            })),
        );
    }
    if plan.dry_run {
        return json!({
            "ok": true,
            "id": id.unwrap_or_else(|| Value::String("replay".to_string())),
            "op": "replay",
            "modelCalls": 0,
            "result": {
                "dryRun": true,
                "stepsTotal": steps.len(),
                "stepsCompleted": 0,
                "stepsExecuted": 0,
                "stepsSucceeded": 0,
                "stepsFailed": 0,
                "modelCalls": 0,
                "plan": plan.summary_json(),
            }
        });
    }
    // REPLAY-IDEMP-01: durable disk claim when replay carries idempotencyKey.
    let idempotency_key = match replay_journal::validate_key(cmd.get("idempotencyKey")) {
        Ok(k) => k,
        Err(()) => {
            return make_error_response(
                id,
                Some("replay"),
                "MALFORMED_INPUT",
                "idempotencyKey must be a 1-128 char string without whitespace",
                Some(json!({"stepsExecuted": 0})),
            );
        }
    };
    let claim = match &idempotency_key {
        Some(key) => {
            let fp = replay_journal::fingerprint(&steps, plan.stop_on_failure);
            match replay_journal::claim(&engine.replay_journal_dir, key, &fp) {
                replay_journal::Claim::Fresh(h) => Some(h),
                replay_journal::Claim::Duplicate { prior_outcome } => {
                    return make_error_response(
                        id,
                        Some("replay"),
                        "REPLAY_DUPLICATE",
                        "Replay idempotency key already claimed; no steps executed",
                        Some(json!({"priorOutcome": prior_outcome, "stepsExecuted": 0})),
                    );
                }
                replay_journal::Claim::Conflict => {
                    return make_error_response(
                        id,
                        Some("replay"),
                        "REPLAY_IDEMPOTENCY_CONFLICT",
                        "Idempotency key was claimed for a different replay spec",
                        Some(json!({"stepsExecuted": 0})),
                    );
                }
                replay_journal::Claim::Corrupt => {
                    return make_error_response(
                        id,
                        Some("replay"),
                        "REPLAY_JOURNAL_CORRUPT",
                        "Replay idempotency record is corrupt; refusing to execute",
                        Some(json!({"stepsExecuted": 0})),
                    );
                }
                replay_journal::Claim::Unavailable => {
                    return make_error_response(
                        id,
                        Some("replay"),
                        "REPLAY_JOURNAL_UNAVAILABLE",
                        "Replay idempotency journal unavailable; refusing to execute",
                        Some(json!({"stepsExecuted": 0})),
                    );
                }
            }
        }
        None => None,
    };
    let mut registry = engine.take_replay_registry();
    let report = replay_guard::execute_plan(&plan, &steps, &mut registry, &mut |_planned, body| {
        if term_flag.load(Ordering::Relaxed) {
            return json!({
                "ok": false,
                "op": body.get("op").cloned().unwrap_or(Value::Null),
                "error": {"code": "SESSION_CLOSED",
                          "message": "Replay interrupted by signal"},
            });
        }
        engine.execute(body)
    });
    engine.put_replay_registry(registry);
    if let Some(h) = &claim {
        h.complete(if report.ok {
            "succeeded"
        } else if report.unknown_step.is_some() {
            "started_or_unknown"
        } else {
            "failed"
        });
    }
    let failed_steps: Vec<Value> = report
        .results
        .iter()
        .filter(|r| r.get("ok").and_then(Value::as_bool) != Some(true))
        .filter_map(|r| r.get("step").cloned())
        .collect();
    let result = json!({
        "dryRun": false,
        "stepsTotal": steps.len(),
        "stepsCompleted": report.results.len(),
        "stepsExecuted": report.executed,
        "stepsSucceeded": report.succeeded,
        "stepsFailed": report.failed,
        "retrySafe": report.ok,
        "modelCalls": 0,
        "steps": report.results,
    });
    if report.ok {
        return json!({
            "ok": true,
            "id": id.unwrap_or_else(|| Value::String("replay".to_string())),
            "op": "replay",
            "modelCalls": 0,
            "result": result
        });
    }
    let stopped = report.stopped_at.unwrap_or(0);
    let failed_entry = result
        .get("steps")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|r| r.get("step").and_then(Value::as_u64) == Some(stopped as u64))
        })
        .cloned();
    let cause = failed_entry
        .as_ref()
        .and_then(|r| r.get("error").cloned())
        .unwrap_or(Value::Null);
    let cause_code = cause
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("INTERNAL_ERROR")
        .to_string();
    let mut resp = if term_flag.load(Ordering::Relaxed) && cause_code == "SESSION_CLOSED" {
        make_error_response(
            id,
            Some("replay"),
            "SESSION_CLOSED",
            "Replay interrupted by signal",
            Some(json!({
                "failedStep": stopped,
                "completedSteps": stopped.saturating_sub(1),
                "stepsExecuted": report.executed,
            })),
        )
    } else if let Some(unknown) = report.unknown_step {
        make_error_response(
            id,
            Some("replay"),
            "REPLAY_OUTCOME_UNKNOWN",
            &format!(
                "Replay stopped at step {unknown}: effect outcome unknown; verify state, do not blind-retry"
            ),
            Some(json!({
                "unknownStep": unknown,
                "failedStep": unknown,
                "retrySafe": false,
                "cause": cause,
                "stepsTotal": steps.len(),
                "stepsExecuted": report.executed,
                "stepsSucceeded": report.succeeded,
                "stepsFailed": report.failed,
            })),
        )
    } else if matches!(
        report.code,
        Some("DUPLICATE_IDEMPOTENCY_KEY" | "IDEMPOTENCY_KEY_CONFLICT")
    ) {
        make_error_response(
            id,
            Some("replay"),
            report.code.unwrap(),
            &format!(
                "Replay stopped at step {stopped}: idempotencyKey already claimed; step not dispatched"
            ),
            Some(json!({
                "failedStep": stopped,
                "cause": cause,
                "stepsTotal": steps.len(),
                "stepsExecuted": report.executed,
            })),
        )
    } else if plan.stop_on_failure && stopped > 0 {
        // Preserve the pre-guard stop shape: top code is the
        // failed step's code, cause carries the step error.
        let err_msg = cause
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Step failed");
        let step_op = failed_entry
            .as_ref()
            .and_then(|r| r.get("op"))
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        make_error_response(
            id,
            Some("replay"),
            &cause_code,
            &format!("Replay stopped at step {stopped} ({step_op}): {err_msg}"),
            Some(json!({
                "failedStep": stopped,
                "op": step_op,
                "cause": cause,
                "completedSteps": stopped - 1,
                "stepsExecuted": report.executed,
            })),
        )
    } else {
        // REPLAY-HONEST-01: continue-on-failure (read-only only
        // under the guard) still reports top-level ok:false.
        make_error_response(
            id,
            Some("replay"),
            "REPLAY_STEP_FAILURES",
            &format!(
                "Replay finished with {} of {} step(s) failed",
                report.failed,
                steps.len()
            ),
            Some(json!({
                "failedSteps": failed_steps,
                "stepsTotal": steps.len(),
                "stepsSucceeded": report.succeeded,
                "stepsFailed": report.failed,
                "stepsExecuted": report.executed,
            })),
        )
    };
    if let Some(obj) = resp.as_object_mut() {
        obj.insert("result".to_string(), result);
    }
    resp
}

/// Compatibility shim for tests holding steps+params separately;
/// the guarded path above is the only production execution path.
#[cfg(test)]
fn execute_replay(
    engine: &mut engine::Engine,
    id: Option<Value>,
    steps: &[Value],
    params: &Map<String, Value>,
    stop_on_failure: bool,
    idempotency_key: Option<&Value>,
    term_flag: &AtomicBool,
) -> Value {
    let mut cmd = json!({
        "op": "replay",
        "steps": steps,
        "params": params,
        "stopOnFailure": stop_on_failure,
    });
    if let Some(k) = idempotency_key {
        cmd["idempotencyKey"] = k.clone();
    }
    execute_replay_guarded(engine, id, &cmd, term_flag)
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
        // The paper engine is a process of its own; this only carries messages.
        Some(op) if op.starts_with("trade_") => return trade_run::client::execute(cmd),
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
        return execute_replay_guarded(engine, id, cmd, term_flag);
    }

    engine.execute(cmd)
}

enum LineRead {
    Line(String),
    TooLong,
    Eof,
    Interrupted,
}

fn read_stdin_line(
    engine: &mut engine::Engine,
    buf: &mut Vec<u8>,
    term_flag: &AtomicBool,
) -> LineRead {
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
        // The page may ask for something while no command runs.
        let waited = engine.serve_idle(libc::STDIN_FILENO, 100);
        let wait = if waited { 0 } else { 100 };
        let rc = unsafe { libc::poll(&mut pfd as *mut libc::pollfd, 1, wait) };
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
    avatar_hud: bool,
    term_flag: &AtomicBool,
) -> ExitCode {
    let mut out = io::stdout().lock();
    let mut buf = Vec::with_capacity(4096);
    let mut exited = false;
    // DECISION-01: steps-only tracking, sirf privacy switch on ho
    // tab. Op/outcome/errorCode/duration/host-hash/secretRef-bool
    // hi record hota hai — value, target, URL, page text kabhi nahi.
    let decision_dir = decision::decision_dir();
    let mut decision_recorder = decision::Recorder::open_if_enabled(&decision_dir);
    // AVATAR-22: asal kaam se judaa HUD stderr par; stdout
    // JSONL bilkul waisa hi. Shuru mein shaant READY frame,
    // phir har op ke baad usi op ki asal linein.
    let hud_started = std::time::Instant::now();
    let mut work_hud = avatar_hud.then(avatar::WorkHud::new);
    if let Some(hud) = &work_hud {
        eprintln!("{}", hud.render_color(0));
    }

    if interactive {
        let _ = out.write_all(b"nexus> ");
        let _ = out.flush();
    }

    loop {
        let line = match read_stdin_line(engine, &mut buf, term_flag) {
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

        let step_started = std::time::Instant::now();
        let step_cmd: Option<Value> = if interactive {
            parse_interactive_input(trimmed).ok().flatten()
        } else {
            serde_json::from_str::<Value>(trimmed).ok()
        };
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

        if let Some(recorder) = &mut decision_recorder {
            if let Some(cmd) = &step_cmd {
                if let Some(op) = cmd.get("op").and_then(|v| v.as_str()) {
                    let host = cmd
                        .get("url")
                        .and_then(|v| v.as_str())
                        .and_then(|u| url::Url::parse(u).ok())
                        .and_then(|u| u.host_str().map(str::to_string));
                    recorder.record(
                        op,
                        response
                            .get("ok")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false),
                        response
                            .get("error")
                            .and_then(|e| e.get("code"))
                            .and_then(|v| v.as_str())
                            .map(str::to_string),
                        step_started.elapsed().as_millis(),
                        host,
                        cmd.get("secretRef").is_some(),
                    );
                }
            }
        }

        let output = if !interactive && terse {
            terse_response(&response)
        } else if !interactive && compact {
            compact_response(&response)
        } else {
            response.clone()
        };
        write_json_line(&mut out, &output);
        if let (Some(hud), Some(cmd)) = (&mut work_hud, &step_cmd) {
            hud.push(cmd, &response);
            eprintln!(
                "{}",
                hud.render_color(hud_started.elapsed().as_millis() as u64)
            );
        }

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

/// APISPEC-05/06/07/08: read + parse the --spec file and verify the
/// replay steps and whole spec are bound (apispec::verify_spec_binding),
/// plus the Ed25519 signature against the optional --spec-pubkey pin
/// and the APISPEC-08 expiry. Runs before any step executes; every
/// failure refuses with zero steps run. Params are validated only
/// when the caller gave them. The error tuple also carries the
/// spec's `expiresAtUnix` when it is a positive integer, so refusal
/// details can show the expiry that was enforced (malformed values
/// are never echoed as evidence).
fn verify_replay_spec_binding(
    spec_path: &str,
    steps: &[Value],
    params: Option<&Value>,
    pin: Option<&str>,
    allow_unsigned: bool,
    revocations_path: Option<&str>,
) -> Result<apispec::SpecBinding, (String, String, Option<i64>)> {
    let raw = read_bounded_file(spec_path, MAX_REPLAY_FILE_BYTES)
        .map_err(|(code, msg)| (code, msg, None))?;
    let parsed: Value = serde_json::from_str(&raw).map_err(|e| {
        (
            "APISPEC_INVALID".to_string(),
            format!("spec file is not JSON: {e} (recompile with `nexus api-spec`)"),
            None,
        )
    })?;
    // Accept the spec object itself or the `api-spec` output envelope
    // ({ok,op,result:spec}) so `api-spec ... > spec.json` just works;
    // hash checks below are identical either way, still fail-closed.
    let spec = if parsed.get("replaySha256").is_none() {
        parsed.get("result").cloned().unwrap_or(parsed)
    } else {
        parsed
    };
    let expires = spec
        .get("expiresAtUnix")
        .and_then(|v| v.as_i64())
        .filter(|v| *v > 0);
    // APISPEC-10: supplied revocation list is read + parsed here;
    // a missing/malformed file refuses before any step (never
    // silently treated as "no revocations").
    let revocations = match revocations_path {
        Some(path) => {
            let raw = read_bounded_file(path, MAX_REPLAY_FILE_BYTES)
                .map_err(|(code, msg)| (code, msg, expires))?;
            let parsed: Value = serde_json::from_str(&raw).map_err(|e| {
                (
                    "APISPEC_INVALID".to_string(),
                    format!("revocation list file is not JSON: {e} (refusing)"),
                    expires,
                )
            })?;
            Some(if parsed.get("revokedSpecSha256").is_none() {
                parsed.get("result").cloned().unwrap_or(parsed)
            } else {
                parsed
            })
        }
        None => None,
    };
    let verified = if allow_unsigned {
        apispec::verify_spec_binding_allow_unsigned_dev_with_revocations(
            &spec,
            steps,
            params,
            pin,
            revocations.as_ref(),
        )
    } else {
        apispec::verify_spec_binding_with_revocations(
            &spec,
            steps,
            params,
            pin,
            revocations.as_ref(),
        )
    };
    verified.map_err(|msg| ("APISPEC_INVALID".to_string(), msg, expires))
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

    // APISPEC-09 default fail-closed: --spec binding (signature +
    // pin + expiry) verified before execute/dry-run (0 steps on
    // refusal). Without --spec replay refuses too, unless the
    // explicit local-dev --allow-unsigned opt-out was given.
    let mut spec_binding: Option<apispec::SpecBinding> = None;
    if let Some(spec_path) = &opts.replay_spec {
        let params = if opts.params_seen {
            Some(Value::Object(opts.params.clone()))
        } else {
            None
        };
        match verify_replay_spec_binding(
            spec_path,
            &steps,
            params.as_ref(),
            opts.replay_spec_pubkey.as_deref(),
            opts.replay_allow_unsigned,
            opts.replay_spec_revocations.as_deref(),
        ) {
            Ok(binding) => spec_binding = Some(binding),
            Err((code, msg, expires)) => {
                let mut details = json!({"specBound": false, "stepsExecuted": 0});
                if let Some(expires) = expires {
                    details["specExpiresAtUnix"] = json!(expires);
                }
                let resp = make_error_response(
                    Some(Value::String("replay".to_string())),
                    Some("replay"),
                    &code,
                    &msg,
                    Some(details),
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
        }
    } else if !opts.replay_allow_unsigned {
        let resp = make_error_response(
            Some(Value::String("replay".to_string())),
            Some("replay"),
            "APISPEC_INVALID",
            "replay requires --spec with signature, --spec-pubkey pin and expiry by default (APISPEC-09 fail-closed; local dev may pass --allow-unsigned explicitly)",
            Some(json!({"specBound": false, "unsignedDev": false, "stepsExecuted": 0})),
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

    let mut cmd = json!({
        "op": "replay",
        "steps": steps,
        "params": opts.params,
        "stopOnFailure": true,
        "dryRun": opts.replay_dry_run,
    });
    if let Some(k) = &opts.replay_idempotency_key {
        cmd["idempotencyKey"] = json!(k);
    }
    let mut res = execute_replay_guarded(
        engine,
        Some(Value::String("replay".to_string())),
        &cmd,
        term_flag,
    );
    if let Some(binding) = &spec_binding {
        // Binding evidence alongside (never replacing) existing fields:
        // in result on success, in error.details when the bound replay
        // itself then fails (e.g. preflight), so "binding passed" is
        // never silently lost.
        let evidence = |map: &mut Map<String, Value>| {
            map.insert("specBound".to_string(), json!(true));
            map.insert("libraryBound".to_string(), json!(binding.library_bound));
            map.insert("unsignedDev".to_string(), json!(binding.unsigned_dev));
            map.insert("replaySha256".to_string(), json!(binding.replay_sha256));
            map.insert("specSha256".to_string(), json!(binding.spec_sha256));
            if let Some(signer) = &binding.signer_pubkey {
                map.insert("specSigned".to_string(), json!(true));
                map.insert("signerPubkey".to_string(), json!(signer));
            }
            if let Some(expires) = binding.expires_at_unix {
                map.insert("specExpiresAtUnix".to_string(), json!(expires));
            }
            if binding.revocations_checked {
                map.insert("revocationsChecked".to_string(), json!(true));
                if let Some(issued) = binding.revocation_issued_at_unix {
                    map.insert("revocationIssuedAtUnix".to_string(), json!(issued));
                }
                if let Some(expires) = binding.revocation_expires_at_unix {
                    map.insert("revocationExpiresAtUnix".to_string(), json!(expires));
                }
            }
        };
        if let Some(result) = res.get_mut("result").and_then(Value::as_object_mut) {
            evidence(result);
        } else if let Some(details) = res
            .get_mut("error")
            .and_then(|e| e.get_mut("details"))
            .and_then(Value::as_object_mut)
        {
            evidence(details);
        }
    }
    if spec_binding.is_none() && opts.replay_allow_unsigned {
        // No-spec local-dev opt-out evidence, same placement rule.
        let evidence = |map: &mut Map<String, Value>| {
            map.insert("specBound".to_string(), json!(false));
            map.insert("libraryBound".to_string(), json!(false));
            map.insert("unsignedDev".to_string(), json!(true));
        };
        if let Some(result) = res.get_mut("result").and_then(Value::as_object_mut) {
            evidence(result);
        } else if let Some(details) = res
            .get_mut("error")
            .and_then(|e| e.get_mut("details"))
            .and_then(Value::as_object_mut)
        {
            evidence(details);
        }
    }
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
        Ok(_) => {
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
        Err(code) => {
            let (code, message, details) = if code == "ROOT_FORBIDDEN" {
                (
                    "ROOT_FORBIDDEN",
                    "Chrome root user ke saath sandbox mein nahi chal sakta. Nexus ko normal (non-root) user se chalao.",
                    Some(json!({
                        "runningAsRoot": true,
                        "cause": "ROOT_FORBIDDEN",
                        "nextStep": {
                            "kind": "rerun_as_non_root",
                            "message": "Run Nexus as a normal non-root user, then retry. Do not add --no-sandbox."
                        }
                    })),
                )
            } else if code == "CHROME_NOT_FOUND" {
                (
                    "CHROME_NOT_FOUND",
                    "Chrome/Chromium binary nahi mila.",
                    Some(json!({
                        "cause": "CHROME_NOT_FOUND",
                        "nextStep": {
                            "kind": "install_chrome_or_set_path",
                            "message": "Install Chrome/Chromium or set NEXUS_CHROME_PATH, then retry."
                        }
                    })),
                )
            } else {
                (
                    "SANDBOX_PROBE_FAILED",
                    "Chrome sandbox verification failed",
                    None,
                )
            };
            write_json_line(
                &mut out,
                &make_error_response(None, Some("sandbox-probe"), code, message, details),
            );
            ExitCode::from(1)
        }
    }
}

/// Validate the bridge's required permission bundle before binding
/// the listen socket, opening the audit log, or launching Chrome.
/// Every unusable state returns a distinct error code (fail closed).
fn validate_bridge_bundle(
    bundle_id: Option<&str>,
    path: &std::path::Path,
    now: u64,
) -> Result<String, (&'static str, &'static str)> {
    let Some(id) = bundle_id.filter(|s| !s.trim().is_empty()) else {
        return Err((
            "BUNDLE_REQUIRED",
            "Bridge requires an approved permission bundle (--bundle <id>)",
        ));
    };
    human_approval::bundle_request::take_if_signed(path, id);
    let bundles = bundle::load_bundles(path).map_err(|code| {
        // BUNDLE-IO-01: I/O kind surfaces distinctly; only genuine
        // corruption keeps the corrupt code/message.
        let code = bundle::static_bundle_error_code(&code);
        let msg = if code == "BUNDLE_CORRUPT" {
            "Bundle store is unreadable or corrupt"
        } else {
            "Bundle store is unavailable due to an I/O error"
        };
        (code, msg)
    })?;
    let Some(bundle) = bundles.into_iter().find(|b| b.id == id) else {
        return Err(("BUNDLE_NOT_FOUND", "Permission bundle id not found"));
    };
    if bundle.approved_unix.is_none() {
        return Err(("BUNDLE_NOT_APPROVED", "Permission bundle is not approved"));
    }
    if bundle.manifest.expires_unix <= now {
        return Err(("BUNDLE_EXPIRED", "Permission bundle has expired"));
    }
    Ok(id.to_string())
}

fn run_bridge_mode(opts: CliOpts) -> ExitCode {
    run_bridge_mode_with_bundle_path(opts, &bundle::bundles_path()).0
}

/// Bridge startup path. The bundle is validated first, before the
/// token is loaded, the listen socket is bound, the audit log is
/// opened, or Chrome is launched. The refusal code is returned
/// alongside the exit code so tests can prove which gate refused
/// (a bind failure on an occupied port must not masquerade as a
/// bundle refusal, or vice versa).
fn run_bridge_mode_with_bundle_path(
    opts: CliOpts,
    bundle_path: &std::path::Path,
) -> (ExitCode, Option<&'static str>) {
    let bundle_id =
        match validate_bridge_bundle(opts.bundle_id.as_deref(), bundle_path, bundle::now_unix()) {
            Ok(id) => id,
            Err((code, msg)) => {
                write_stderr_error(code, msg);
                return (ExitCode::from(errcontract::exit_code_for(code)), Some(code));
            }
        };
    // With trusted peers the overlay identity is the auth, so the token
    // is optional; without them it is mandatory.
    let token = match bridge::load_token(opts.token_file.as_deref()) {
        Ok(t) => Some(t),
        Err(_) if !opts.trust_peers.is_empty() => {
            // Agent32: explicit --token-file jo load na ho (0644,
            // symlink, weak) chup-chaap peer-only mode mein
            // downgrade nahi hoga bina shor ke.
            if opts.token_file.is_some() {
                eprintln!("WARNING: bridge token file could not be loaded; continuing in trusted-peer-only mode (token auth OFF)");
            }
            None
        }
        Err(code) => {
            write_stderr_error(&code, "Bridge token missing or invalid");
            return (ExitCode::from(2), None);
        }
    };
    let listen = opts.listen.as_deref().unwrap_or(bridge::DEFAULT_LISTEN);
    let addr = match bridge::validate_listen(listen, opts.allow_non_loopback) {
        Ok(a) => a,
        Err(code) => {
            write_stderr_error(&code, "Bridge listen address refused");
            return (ExitCode::from(2), None);
        }
    };
    let listener = match std::net::TcpListener::bind(addr) {
        Ok(l) => l,
        Err(_) => {
            write_stderr_error("BRIDGE_BIND_FAILED", "Could not bind bridge listen address");
            return (ExitCode::from(1), Some("BRIDGE_BIND_FAILED"));
        }
    };
    let mut audit_file = match bridge::open_audit_log() {
        Ok(f) => f,
        Err(code) => {
            write_stderr_error(&code, "Could not open bridge audit log");
            return (ExitCode::from(1), None);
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
    engine.bundle_id = Some(bundle_id.clone());
    engine.bundle_origin_pin = opts
        .bundle_origin
        .as_deref()
        .and_then(engine::origin_from_url);
    // Headed bridge: visible Chrome on this machine so the profile
    // owner can watch the staged test live. Set before prelaunch so
    // a prelaunched browser is also headed.
    engine.headed = opts.headed;
    if opts.prelaunch {
        engine.start_prelaunch();
    }
    // TERSE-BRIDGE-01: --terse/--compact are the bridge's default
    // reply format (previously silently ignored in bridge mode); a
    // client may override per connection via the auth line's
    // "format" field. Terse wins over compact, as in stream mode.
    let default_format = if opts.terse {
        bridge::ReplyFormat::Terse
    } else if opts.compact {
        bridge::ReplyFormat::Compact
    } else {
        bridge::ReplyFormat::Full
    };
    eprintln!(
        "nexus bridge listening on {} (profile: {}, bundle: {}, trusted peers: {}, headed: {}, default format: {}). Ctrl-C to stop.",
        addr,
        opts.profile.as_deref().unwrap_or(""),
        bundle_id,
        opts.trust_peers.len(),
        opts.headed,
        default_format.as_str()
    );
    bridge::serve(
        listener,
        bridge::ServeConfig::hardened(token.as_deref(), &opts.trust_peers, default_format, None),
        |cmd| engine.execute(cmd),
        // Agent32: audit write fail = connection band (fail-closed),
        // command chalte nahi rahenge bina audit ke.
        |rec| writeln!(audit_file, "{}", rec).is_ok() && audit_file.flush().is_ok(),
        |format, resp| match format {
            bridge::ReplyFormat::Full => resp.clone(),
            bridge::ReplyFormat::Compact => compact_response(resp),
            bridge::ReplyFormat::Terse => terse_response(resp),
        },
        &term_flag,
    );
    let _ = engine.execute(&json!({ "op": "exit" }));
    if term_flag.load(Ordering::Relaxed) {
        (ExitCode::from(130), None)
    } else {
        (ExitCode::SUCCESS, None)
    }
}

/// CLI-STRICT-01: subcommand args fail-closed. Pehle trailing/
/// unknown/duplicate args chup-chaap ignore hote the
/// (`schedule run-due --force` jobs fire kar deta tha, typo wala
/// ledger flag gayab ho jaata tha). Har subcommand apne allowed
/// value/bool flags aur positional hadd ghoshit karta hai;
/// usse bahar kuch bhi = error, koi side-effect nahi.
fn validate_flag_args(
    args: &[String],
    value_flags: &[&str],
    bool_flags: &[&str],
    max_positional: usize,
) -> Result<(), String> {
    let mut seen: Vec<&str> = Vec::new();
    let mut positional = 0usize;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        // CLI-STRICT-07 (agent16): empty arg kabhi positional/
        // value nahi (schedule remove "" validator se nikalta tha).
        if arg.is_empty() {
            return Err("empty argument".to_string());
        }
        if value_flags.contains(&arg) || bool_flags.contains(&arg) {
            if seen.contains(&arg) {
                return Err(format!("duplicate argument: {arg}"));
            }
            seen.push(arg);
            if value_flags.contains(&arg) {
                // Flag-jaisi/empty value missing-value hi hai:
                // --profile --watch mein watch gayab ho jaata tha,
                // --question --agent mein question literal banta tha.
                // Single "-" ab bhi valid value hai.
                match args.get(i + 1) {
                    Some(v) if !v.is_empty() && !(v.starts_with('-') && v.len() > 1) => {}
                    _ => return Err(format!("{arg} needs a value")),
                }
                i += 1;
            }
        } else if arg.starts_with('-') && arg.len() > 1 {
            return Err(format!(
                "unknown argument: {}",
                arg.split('=').next().unwrap_or(arg)
            ));
        } else {
            positional += 1;
            if positional > max_positional {
                return Err("unexpected argument".to_string());
            }
        }
        i += 1;
    }
    Ok(())
}

/// CLI-STRICT-07 (agent16): sirf max-positional kaafi nahi —
/// required positional/flag gayab ho toh validator hi refuse kare.
fn positional_count(args: &[String], value_flags: &[&str]) -> usize {
    let mut n = 0;
    let mut i = 0;
    while i < args.len() {
        if value_flags.contains(&args[i].as_str()) {
            i += 2;
        } else if args[i].starts_with('-') && args[i].len() > 1 {
            i += 1;
        } else {
            n += 1;
            i += 1;
        }
    }
    n
}

fn require_exact(
    args: &[String],
    value_flags: &[&str],
    bool_flags: &[&str],
    exact_positional: usize,
    required_flags: &[&str],
) -> Result<(), String> {
    validate_flag_args(args, value_flags, bool_flags, exact_positional)?;
    if positional_count(args, value_flags) != exact_positional {
        return Err("missing required argument".to_string());
    }
    for f in required_flags {
        if !args.iter().any(|a| a == f) {
            return Err(format!("{f} is required"));
        }
    }
    Ok(())
}

fn validate_schedule_args(args: &[String]) -> Result<(), String> {
    let rest = &args[1.min(args.len())..];
    match args.first().map(String::as_str) {
        Some("list") | Some("run-due") => validate_flag_args(rest, &[], &[], 0),
        Some("remove") => require_exact(rest, &[], &[], 1, &[]),
        Some("add") => require_exact(
            rest,
            &["--every", "--file", "--profile", "--on-change"],
            &["--watch"],
            1,
            &["--every", "--file"],
        ),
        _ => Ok(()), // unknown subcommand: existing usage error
    }
}

fn validate_ledger_args(args: &[String]) -> Result<(), String> {
    let rest = &args[1.min(args.len())..];
    match args.first().map(String::as_str) {
        Some("claim") => require_exact(
            rest,
            &["--agent", "--scope", "--question", "--lease-secs"],
            &[],
            0,
            &["--agent", "--scope"],
        ),
        Some("release") => require_exact(
            rest,
            &["--agent", "--scope", "--question"],
            &[],
            0,
            &["--agent", "--scope"],
        ),
        Some("note") => require_exact(
            rest,
            &[
                "--kind",
                "--agent",
                "--scope",
                "--question",
                "--text",
                "--citation",
                "--hash",
            ],
            &[],
            0,
            &["--kind", "--agent", "--scope"],
        ),
        Some("corroborate") | Some("dispute") => require_exact(
            rest,
            &["--agent", "--target", "--text", "--citation", "--hash"],
            &[],
            0,
            &["--agent", "--target"],
        ),
        Some("delta") | Some("list") => validate_flag_args(rest, &["--since"], &[], 0),
        Some("digest") => validate_flag_args(rest, &["--budget-bytes"], &[], 0),
        Some("visualize") => require_exact(
            rest,
            &[
                "--format",
                "--budget-bytes",
                "--max-nodes",
                "--max-edges",
                "--max-items",
                "--max-label-bytes",
                "--direction",
            ],
            &[],
            0,
            &["--format"],
        ),
        Some("search") => require_exact(rest, &[], &[], 1, &[]),
        Some("anchor") => {
            validate_flag_args(rest, &["--expect-ledger", "--expect-extracts"], &[], 0)
        }
        _ => Ok(()),
    }
}

/// CLI-STRICT-03: demo/docgen/ide/template/tender/trade parivar
/// ke bache silent-accepts (adversarial A20: 15 commands unknown/
/// trailing/empty arg par rc0 se chal jaate the, file/journal
/// side-effect ke saath). Wahi CLI-STRICT-01 pattern: dispatch se
/// pehle arity, value-free error, rc2, koi side-effect nahi.
/// Empty arg aur flag-jaisi value (`--out-dir --bogus`) bhi
/// missing-value hi hai — warna `--bogus` naam ka dir ban jaata.
fn validate_strict_args(
    args: &[String],
    value_flags: &[&str],
    max_positional: usize,
) -> Result<(), String> {
    if args.iter().any(|a| a.is_empty()) {
        return Err("empty argument".to_string());
    }
    for pair in args.windows(2) {
        if value_flags.contains(&pair[0].as_str()) && pair[1].starts_with('-') && pair[1].len() > 1
        {
            return Err(format!("{} needs a value", pair[0]));
        }
    }
    validate_flag_args(args, value_flags, &[], max_positional)
}

fn validate_template_args(args: &[String]) -> Result<(), String> {
    let rest = &args[1.min(args.len())..];
    match args.first().map(String::as_str) {
        Some("demo") => validate_strict_args(rest, &["--out-dir"], 0),
        Some("parse") => require_exact(rest, &[], &[], 1, &[]),
        _ => Ok(()), // unknown subcommand: existing usage error
    }
}

fn validate_tender_args(args: &[String]) -> Result<(), String> {
    let rest = &args[1.min(args.len())..];
    match args.first().map(String::as_str) {
        Some("fill") | Some("scan-text") => require_exact(rest, &[], &[], 2, &[]),
        Some("scan-image") => require_exact(rest, &["--lang", "--docx"], &[], 2, &[]),
        Some("demo") => validate_strict_args(rest, &[], 1),
        _ => Ok(()),
    }
}

fn validate_ide_args(args: &[String]) -> Result<(), String> {
    let rest = &args[1.min(args.len())..];
    match args.first().map(String::as_str) {
        Some("spec") => require_exact(rest, &[], &[], 1, &[]),
        // new <stack> <spec.json> <outdir> | purana <spec.json> <outdir>
        // (2..=3; sirf 0/1 positional band hai, CLI-STRICT-07)
        Some("new") => {
            validate_strict_args(rest, &[], 3)?;
            if positional_count(rest, &[]) < 2 {
                return Err("missing required argument".to_string());
            }
            Ok(())
        }
        Some("change") => require_exact(rest, &["--add-field"], &[], 1, &[]),
        Some("demo") => validate_strict_args(rest, &[], 2),
        _ => Ok(()),
    }
}

fn validate_design_args(args: &[String]) -> Result<(), String> {
    let rest = &args[1.min(args.len())..];
    match args.first().map(String::as_str) {
        Some("demo") => validate_strict_args(rest, &[], 1),
        Some("rules") => validate_strict_args(rest, &[], 0),
        _ => Ok(()),
    }
}

/// APISPEC-08: --spec-ttl-secs value strict parse. Digits only,
/// positive, fits i64: "0", "-5", "1.5", "abc", "+60", " 60" and
/// overflowing values all refuse (never a silent no-expiry spec).
fn parse_spec_ttl_secs(raw: &str) -> Result<i64, String> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err("--spec-ttl-secs must be a positive integer".to_string());
    }
    match raw.parse::<i64>() {
        Ok(v) if v > 0 => Ok(v),
        _ => Err("--spec-ttl-secs must be a positive integer".to_string()),
    }
}

/// CLI-STRICT-06: api-spec strict. Pehle ye ekmatra subcommand
/// bina validator ke tha — unknown/typo flag chup-chaap ignore
/// hokar ok:true rc0 milta tha (replay file banti hi nahi thi,
/// params check hota hi nahi tha). Shape: ek input positional,
/// --emit-replay <path> aur --check-params <json> ek-ek baar.
/// APISPEC-07: --sign-key <path> bhi ek baar; standalone
/// --gen-sign-key <path> akela hi chalega (input/flags ke saath nahi).
/// APISPEC-08: --spec-ttl-secs <positive int> bhi ek baar, value
/// strict parse hoti hai; --gen-sign-key ke saath combine refuse
/// (standalone shape upar hi band hai).
fn validate_apispec_args(args: &[String]) -> Result<(), String> {
    if args.first().map(String::as_str) == Some("--make-revocations") {
        if args.len() == 4
            && !args[1].is_empty()
            && !args[1].starts_with('-')
            && args[2] == "--sign-key"
            && !args[3].is_empty()
            && !args[3].starts_with('-')
        {
            return Ok(());
        }
        return Err(
            "Usage: api-spec --make-revocations <input.json> --sign-key <keyfile>".to_string(),
        );
    }
    if args.first().map(String::as_str) == Some("--gen-sign-key") {
        if args.len() == 2 && !args[1].is_empty() && !args[1].starts_with('-') {
            return Ok(());
        }
        return Err("Usage: api-spec --gen-sign-key <keyfile>".to_string());
    }
    if args.is_empty() || args[0].starts_with('-') {
        return Err(
            "Usage: api-spec <input.json> [--emit-replay <file.jsonl>] [--check-params <json>] [--sign-key <keyfile>] [--spec-ttl-secs <secs>] [--library] | api-spec --gen-sign-key <keyfile>"
                .to_string(),
        );
    }
    if args.iter().any(|a| a.is_empty()) {
        return Err("empty argument".to_string());
    }
    for pair in args.windows(2) {
        if [
            "--emit-replay",
            "--check-params",
            "--sign-key",
            "--spec-ttl-secs",
        ]
        .contains(&pair[0].as_str())
            && pair[1].starts_with('-')
            && pair[1].len() > 1
        {
            return Err(format!("{} needs a value", pair[0]));
        }
    }
    validate_flag_args(
        args,
        &[
            "--emit-replay",
            "--check-params",
            "--sign-key",
            "--spec-ttl-secs",
        ],
        &["--library"],
        1,
    )?;
    if let Some(pos) = args.iter().position(|a| a == "--spec-ttl-secs") {
        let raw = args
            .get(pos + 1)
            .ok_or_else(|| "--spec-ttl-secs needs a value".to_string())?;
        parse_spec_ttl_secs(raw)?;
    }
    Ok(())
}

fn validate_module_args(args: &[String]) -> Result<(), String> {
    let rest = &args[1.min(args.len())..];
    match args.first().map(String::as_str) {
        Some("validate" | "preview" | "install" | "inspect" | "enable" | "disable" | "remove") => {
            require_exact(rest, &[], &[], 1, &[])
        }
        Some("list" | "kill-switch") => require_exact(rest, &[], &[], 0, &[]),
        Some("verify") => {
            if rest.iter().any(|a| a == "--file") {
                require_exact(rest, &["--file"], &[], 0, &["--file"])
            } else {
                require_exact(rest, &[], &[], 1, &[])
            }
        }
        Some("export") => require_exact(
            rest,
            &["--out", "--preview-hash"],
            &["--consent"],
            1,
            &["--out", "--preview-hash", "--consent"],
        ),
        Some("example-ticket") => require_exact(rest, &["--out"], &[], 0, &["--out"]),
        Some("consent") => match rest.first().map(String::as_str) {
            Some("grant") => require_exact(
                &rest[1..],
                &["--at"],
                &["--accept-free-library"],
                0,
                &["--accept-free-library"],
            ),
            Some("revoke") => require_exact(&rest[1..], &["--at"], &[], 0, &[]),
            Some("status") => require_exact(&rest[1..], &[], &[], 0, &[]),
            _ => Err("missing required argument".to_string()),
        },
        Some("record-success") => {
            require_exact(rest, &["--outcome", "--at"], &[], 1, &["--outcome"])
        }
        Some("auto-contribute") => require_exact(rest, &["--at"], &[], 1, &[]),
        _ => Ok(()),
    }
}

fn validate_library_args(args: &[String]) -> Result<(), String> {
    let rest = &args[1.min(args.len())..];
    match args.first().map(String::as_str) {
        Some("list") => require_exact(rest, &[], &[], 0, &[]),
        Some("search" | "install" | "proof") => require_exact(rest, &[], &[], 1, &[]),
        _ => Ok(()),
    }
}

fn validate_trust_args(args: &[String]) -> Result<(), String> {
    let rest = &args[1.min(args.len())..];
    match args.first().map(String::as_str) {
        Some("check") => require_exact(
            rest,
            &[
                "--brand",
                "--expected-origin",
                "--action",
                "--form",
                "--seller-identity",
                "--refund-policy",
                "--contact",
                "--redirect-from",
                "--at",
            ],
            &["--urgent"],
            1,
            &[],
        ),
        Some("compare") => require_exact(rest, &["--file", "--at"], &[], 0, &["--file"]),
        Some("registry") => match rest.first().map(String::as_str) {
            Some("list") => require_exact(&rest[1..], &[], &[], 0, &[]),
            Some("add") => require_exact(&rest[1..], &[], &["--confirm"], 1, &["--confirm"]),
            Some("remove") => require_exact(&rest[1..], &[], &[], 1, &[]),
            _ => Err("missing required argument".to_string()),
        },
        Some("override") => match rest.first().map(String::as_str) {
            Some("list") => require_exact(&rest[1..], &[], &[], 0, &[]),
            Some("grant") => require_exact(
                &rest[1..],
                &["--action", "--expires-at"],
                &["--confirm"],
                1,
                &["--action", "--expires-at", "--confirm"],
            ),
            Some("revoke") => require_exact(&rest[1..], &["--action"], &[], 1, &["--action"]),
            _ => Err("missing required argument".to_string()),
        },
        _ => Ok(()),
    }
}

fn validate_tatkal_args(args: &[String]) -> Result<(), String> {
    let rest = &args[1.min(args.len())..];
    match args.first().map(String::as_str) {
        Some("plan") => {
            if rest.iter().any(|a| a == "--approve") {
                require_exact(
                    rest,
                    &["--file"],
                    &["--approve", "--confirm"],
                    0,
                    &["--file", "--approve", "--confirm"],
                )
            } else {
                require_exact(rest, &["--file"], &[], 0, &["--file"])
            }
        }
        Some("simulate") => require_exact(rest, &["--users", "--berths", "--seed"], &[], 0, &[]),
        Some("status") => require_exact(rest, &["--plan-id"], &[], 0, &["--plan-id"]),
        _ => Ok(()),
    }
}

fn validate_docgen_args(args: &[String]) -> Result<(), String> {
    let rest = &args[1.min(args.len())..];
    match args.first().map(String::as_str) {
        Some("demo") => validate_strict_args(rest, &[], 1),
        Some("gen") => require_exact(rest, &[], &[], 3, &[]),
        Some("bench") => validate_strict_args(rest, &[], 0),
        _ => Ok(()),
    }
}

/// CLI-STRICT-05: trade ke saare fall-through cells strict.
/// Pehle gym scenarios/demo trailing arg, feed duplicate
/// --broker (aakhri chup-chaap jeeta), paper/gym-step/strategy
/// extra arg file-load/mutation tak jaate the. Validation
/// dispatch se pehle hai: galat args par journal/state file
/// chhuta hi nahi. Setup ka apna parser duplicate/unknown
/// pehle se band karta hai; yahan sirf flag-jaisi value
/// (`--journal --approve` = "--approve" naam ka journal)
/// band hai, taaki uska credential-refusal message bacha rahe.
/// Unknown subcommand existing usage error par rehta hai.
fn validate_trade_args(args: &[String]) -> Result<(), String> {
    let first = args.first().map(String::as_str);
    let second = args.get(1).map(String::as_str);
    match (first, second) {
        (Some("approve"), _) => validate_strict_args(&args[1..], &[], 1),
        (Some("live-check"), _) => validate_strict_args(&args[1..], &["--symbols", "--seconds"], 0),
        (Some("live" | "ctl" | "goal"), _) => trade_run::validate_args(args),
        (Some("paper"), Some("demo")) => validate_strict_args(&args[2..], &[], 0),
        (Some("paper"), Some("open" | "status" | "kill")) => {
            require_exact(&args[2..], &[], &[], 2, &[])
        }
        (Some("paper"), Some("submit" | "reconcile")) => {
            require_exact(&args[2..], &[], &[], 3, &[])
        }
        (Some("gym"), Some("manual" | "curriculum")) => validate_strict_args(&args[2..], &[], 0),
        (Some("gym"), Some("scenarios" | "demo")) => validate_strict_args(&args[2..], &[], 1),
        (Some("gym"), Some("start")) => {
            // slug seed path ke baad [examLevel] [history] [--force];
            // --force ek hi baar, unknown flag band.
            if args[2.min(args.len())..].iter().any(|a| a.is_empty()) {
                return Err("empty argument".to_string());
            }
            validate_flag_args(&args[5.min(args.len())..], &[], &["--force"], 2)
        }
        (Some("gym"), Some("step")) => validate_strict_args(&args[2..], &[], 2),
        (Some("gym"), Some("history")) => validate_strict_args(&args[2..], &[], 1),
        (Some("feed"), Some("brokers")) => validate_strict_args(&args[2..], &[], 0),
        (Some("feed"), Some("demo")) => {
            // Usage `--broker <name> | --config <json>`: dono ek
            // saath ya duplicate = aakhri chup-chaap jeet-ta tha.
            let rest = &args[2..];
            let has_broker = rest.iter().any(|a| a == "--broker");
            let has_config = rest.iter().any(|a| a == "--config");
            if has_broker && has_config {
                return Err("--broker and --config are alternatives".to_string());
            }
            validate_strict_args(rest, &["--broker", "--config"], 0)
        }
        (Some("strategy"), Some("journal")) => {
            // CLI-STRICT-07: empty path/step validator se nikal
            // jaata tha (sirf args[4..] check hota tha).
            match (args.get(2), args.get(3)) {
                (Some(p), Some(st)) if !p.is_empty() && !st.is_empty() => {}
                _ => return Err("missing required argument".to_string()),
            }
            // journal <path> <step> [--plan-id <id> sirf approve par];
            // status par plan-id ya duplicate plan-id chup-chaap
            // ignore/last-wins tha.
            match args.get(3).map(String::as_str) {
                Some("approve") => {
                    validate_strict_args(&args[4.min(args.len())..], &["--plan-id"], 0)
                }
                Some("status" | "queue" | "settle" | "kill") => {
                    validate_strict_args(&args[4.min(args.len())..], &[], 0)
                }
                _ => Ok(()),
            }
        }
        (Some("setup"), _) => {
            const VALUE_FLAGS: [&str; 7] = [
                "--amount",
                "--broker",
                "--max-loss",
                "--symbols",
                "--gym-level",
                "--hours",
                "--journal",
            ];
            for pair in args[1..].windows(2) {
                if VALUE_FLAGS.contains(&pair[0].as_str())
                    && pair[1].starts_with('-')
                    && pair[1].len() > 1
                {
                    return Err(format!("{} needs a value", pair[0]));
                }
            }
            Ok(())
        }
        (Some("journal-submit"), _) | (Some("journal-recover"), _) => {
            require_exact(&args[1..], &[], &[], 2, &[])
        }
        _ => Ok(()),
    }
}

/// `--help`/`-h` kisi bhi subcommand par help dega, execute nahi
/// karega (A20: 66 help cells fail — kahin chala, kahin error).
/// Value ki jagah literal `--help` bhi help hi maana jaayega,
/// aam CLI rivaj ki tarah; side-effect se pehle rukta hai.
fn help_requested(args: &[String]) -> bool {
    args.iter().any(|a| a == "--help" || a == "-h")
}

/// Subcommand modes ke captured args, help/strict gate ke liye.
fn subcommand_args(opts: &CliOpts) -> Option<(&'static str, &[String])> {
    match opts.mode {
        Mode::Schedule => Some(("schedule", &opts.schedule_args)),
        Mode::Ledger => Some(("ledger", &opts.ledger_args)),
        Mode::Context => Some(("context", &opts.context_args)),
        Mode::Bundle => Some(("bundle", &opts.bundle_args)),
        Mode::ApiSpec => Some(("api-spec", &opts.apispec_args)),
        Mode::Pay => Some(("pay", &opts.pay_args)),
        Mode::Secret => Some(("secret", &opts.secret_args)),
        Mode::Trade => Some(("trade", &opts.trade_args)),
        Mode::Docgen => Some(("docgen", &opts.docgen_args)),
        Mode::Template => Some(("template", &opts.template_args)),
        Mode::Tender => Some(("tender", &opts.tender_args)),
        Mode::Ide => Some(("ide", &opts.ide_args)),
        Mode::Design => Some(("design", &opts.design_args)),
        Mode::Platform => Some(("platform", &opts.platform_args)),
        Mode::Parallel => Some(("parallel", &opts.parallel_args)),
        Mode::Loop => Some(("loop", &opts.loop_args)),
        Mode::Defence => Some(("defence", &opts.defence_args)),
        Mode::Decision => Some(("decision", &opts.decision_args)),
        Mode::Approve => Some(("approve", &opts.approve_args)),
        Mode::Module => Some(("module", &opts.module_args)),
        Mode::Library => Some(("library", &opts.library_args)),
        Mode::Trust => Some(("trust", &opts.trust_args)),
        Mode::Tatkal => Some(("tatkal", &opts.tatkal_args)),
        Mode::Avatar => Some(("avatar", &opts.avatar_args)),
        Mode::Memory => Some(("memory", &opts.memory_args)),
        _ => None,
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
    // CLI-STRICT-01: arity pehle, lock/load/fire baad mein —
    // galat args par koi job fire nahi hoga.
    if let Err(msg) = validate_schedule_args(args) {
        return fail(&mut out, "SCHEDULE_INVALID", &msg);
    }
    let path = schedule::store_path();
    // SCHED-LOCK-01: mutating ops hold the store lock from load
    // through save. Without it, two concurrent run-due processes
    // both saw the same jobs due and fired every job twice.
    // run-due treats contention as a normal cron overlap (the
    // other process owns the batch; exit 0, nothing lost);
    // add/remove fail closed so a user's change is never
    // silently dropped. list stays lock-free (atomic rename
    // gives it a consistent snapshot).
    let _store_lock = match args.first().map(String::as_str) {
        Some("add") | Some("remove") | Some("run-due") => match schedule::acquire_lock(&path) {
            Ok(lock) => Some(lock),
            Err(code) if code == "SCHEDULE_LOCKED" => {
                if args.first().map(String::as_str) == Some("run-due") {
                    // SCHED-EXACT-01: normal overlap exits 0, but a
                    // hung holder must not starve jobs silently
                    // forever -- stale lock fails loudly for cron.
                    let (lock_pid, lock_age) = match schedule::lock_metadata(&path) {
                        Some((pid, started)) => (
                            json!(pid),
                            json!(schedule::now_unix().saturating_sub(started)),
                        ),
                        None => (Value::Null, Value::Null),
                    };
                    let stale = lock_age
                        .as_u64()
                        .is_some_and(|age| age > schedule::LOCK_STALE_SECS);
                    write_json_line(
                        &mut out,
                        &json!({"ok": !stale, "op": "schedule-run",
                        "result": {"due": 0, "ran": 0, "locked": true,
                        "lockPid": lock_pid, "lockAgeSecs": lock_age,
                        "stale": stale}, "modelCalls": 0}),
                    );
                    return if stale {
                        ExitCode::from(2)
                    } else {
                        ExitCode::SUCCESS
                    };
                }
                return fail(
                    &mut out,
                    &code,
                    "Another schedule operation is in progress; retry in a moment",
                );
            }
            Err(code) => return fail(&mut out, &code, "Schedule store lock unavailable"),
        },
        _ => None,
    };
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
    // SCHED-EXACT-01: mutating ops rebase the clock (backward
    // jump correction) and persist the high-water mark before
    // anything can fire. A persist failure here fires nothing.
    let effective_now = schedule::now_unix();
    if matches!(
        args.first().map(String::as_str),
        Some("add" | "remove" | "run-due")
    ) {
        store.rebase_clock(effective_now);
        if let Err(code) = schedule::save(&path, &store) {
            return fail(&mut out, &code, "Could not persist schedule store");
        }
    }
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
                store.add_watch(&name, every_secs, &file, profile, on_change, effective_now)
            } else {
                store.add(&name, every_secs, &file, profile, effective_now)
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
            let now = effective_now;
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
            // Replay child with timeout + stable slot idempotency
            // key. Agent43 handed the key only via env, but the
            // Agent42 replay guard refuses unkeyed effect steps:
            // without --idempotency-key every scheduled effect
            // file would fail preflight. attempt_key binds
            // job+slot+replay-content-hash, so an interrupted
            // refire of the same slot reuses the exact key and a
            // new slot gets a new one. Env stays for scripts.
            // A hung replay previously held the store lock forever
            // and every later run-due silently reported locked.
            let timeout_secs: u64 = env::var("NEXUS_SCHEDULE_REPLAY_TIMEOUT_SECS")
                .ok()
                .and_then(|v| v.parse().ok())
                .filter(|v| *v > 0)
                .unwrap_or(3600);
            let run_replay =
                |file: &str, profile: &Option<String>, attempt_key: &str, slot: u64| {
                    let mut cmd = std::process::Command::new(&exe);
                    // The store pins this file's hash from the day it was
                    // added, so an unsigned local file is allowed here.
                    cmd.arg("replay")
                        .arg(file)
                        .arg("--allow-unsigned")
                        .arg("--compact")
                        .arg("--idempotency-key")
                        .arg(attempt_key);
                    if let Some(p) = profile {
                        cmd.arg("--profile").arg(p);
                    }
                    cmd.env("NEXUS_SCHEDULE_ATTEMPT_ID", attempt_key);
                    cmd.env("NEXUS_SCHEDULE_SLOT_UNIX", slot.to_string());
                    cmd.stdout(std::process::Stdio::piped());
                    cmd.stderr(std::process::Stdio::null());
                    // Own process group: timeout kills the whole
                    // tree, not just the replay parent (orphan
                    // grandchildren previously kept the effect --
                    // and the stdout pipe -- alive).
                    {
                        use std::os::unix::process::CommandExt;
                        cmd.process_group(0);
                    }
                    let mut child = match cmd.spawn() {
                        Ok(c) => c,
                        Err(_) => return (false, Vec::new()),
                    };
                    let child_pid = child.id();
                    let mut stdout_pipe = child.stdout.take();
                    let (tx, rx) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        let mut buf = Vec::new();
                        if let Some(pipe) = stdout_pipe.as_mut() {
                            let _ = pipe.read_to_end(&mut buf);
                        }
                        let _ = tx.send(buf);
                    });
                    let deadline =
                        std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
                    let status = loop {
                        match child.try_wait() {
                            Ok(Some(st)) => break Some(st),
                            Ok(None) => {
                                if std::time::Instant::now() >= deadline {
                                    unsafe {
                                        libc::kill(-(child_pid as i32), libc::SIGKILL);
                                    }
                                    let _ = child.kill();
                                    break child.wait().ok();
                                }
                                std::thread::sleep(std::time::Duration::from_millis(10));
                            }
                            Err(_) => break None,
                        }
                    };
                    // Bounded wait for pipe EOF: a grandchild
                    // holding stdout must not hang run-due (and
                    // the store lock) past the child timeout.
                    let stdout = rx
                        .recv_timeout(std::time::Duration::from_secs(5))
                        .unwrap_or_default();
                    (status.is_some_and(|st| st.success()), stdout)
                };
            let mut all_ok = true;
            for job in &due {
                let started = std::time::Instant::now();
                let slot = job.next_run_unix;
                // Quarantined poison job: skip loudly, batch proceeds.
                if job.quarantined {
                    all_ok = false;
                    write_json_line(
                        &mut out,
                        &json!({"ok": false, "id": job.name, "op": "schedule-run",
                        "result": {"ran": false, "quarantined": true,
                        "slotUnix": slot, "attemptCount": job.attempt_count},
                        "modelCalls": 0}),
                    );
                    continue;
                }
                // Replay content pinning: approved content or no fire.
                let pin_ok =
                    job.replay_sha256.as_ref().is_none_or(|h| {
                        schedule::file_sha256(&job.replay_file).as_ref() == Some(h)
                    }) && match (&job.on_change_file, &job.on_change_sha256) {
                        (Some(f), Some(h)) => schedule::file_sha256(f).as_ref() == Some(h),
                        _ => true,
                    };
                if !pin_ok {
                    all_ok = false;
                    write_json_line(
                        &mut out,
                        &json!({"ok": false, "id": job.name, "op": "schedule-run",
                        "result": {"ran": false, "error": "SCHEDULE_REPLAY_CHANGED",
                        "slotUnix": slot}, "modelCalls": 0}),
                    );
                    continue;
                }
                // Interrupted too many times: quarantine instead of
                // head-of-line blocking every later job forever.
                if job.interrupted() && job.attempt_count >= schedule::MAX_ATTEMPTS {
                    if let Some(j) = store.jobs.iter_mut().find(|j| j.name == job.name) {
                        j.quarantined = true;
                    }
                    if let Err(code) = schedule::save(&path, &store) {
                        return fail(&mut out, &code, "Could not persist schedule store");
                    }
                    all_ok = false;
                    write_json_line(
                        &mut out,
                        &json!({"ok": false, "id": job.name, "op": "schedule-run",
                        "result": {"ran": false, "quarantined": true,
                        "interrupted": true, "slotUnix": slot,
                        "attemptCount": job.attempt_count}, "modelCalls": 0}),
                    );
                    continue;
                }
                // A19 + SCHED-EXACT-01: attempt marker MUST persist
                // before execute. Save errors were ignored
                // (`let _ =`), so a full disk fired jobs with no
                // marker and refired them silently as normal.
                let interrupted = store.mark_attempt(&job.name, schedule::now_unix());
                if let Err(code) = schedule::save(&path, &store) {
                    write_json_line(
                        &mut out,
                        &json!({"ok": false, "id": job.name, "op": "schedule-run",
                        "result": {"ran": false, "error": code, "slotUnix": slot},
                        "modelCalls": 0}),
                    );
                    return ExitCode::from(2);
                }
                let attempt_key = schedule::attempt_key(
                    &job.name,
                    slot,
                    job.replay_sha256.as_deref().unwrap_or(""),
                );
                let (probe_ok, stdout) =
                    run_replay(&job.replay_file, &job.profile, &attempt_key, slot);
                let bytes = stdout.len();
                let mut watch_fields = json!({});
                let mut job_ok = probe_ok;
                if job.watch {
                    if probe_ok {
                        let hash = schedule::output_hash(&stdout);
                        let class = store.classify_probe(&job.name, &hash);
                        let changed = class == schedule::ProbeClass::Changed;
                        let mut action_ok = true;
                        let mut action_bytes = 0usize;
                        if changed {
                            if let Some(action) = &job.on_change_file {
                                let akey = schedule::watch_action_key(
                                    &job.name,
                                    slot,
                                    &hash,
                                    job.on_change_sha256.as_deref().unwrap_or(""),
                                );
                                let (ok, aout) = run_replay(action, &job.profile, &akey, slot);
                                action_ok = ok;
                                action_bytes = aout.len();
                            }
                        }
                        // Failed action: hash stays uncommitted, retry
                        // after bounded backoff (mark_run), same
                        // action key on refire of the same slot.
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
                let finish = schedule::now_unix();
                // Missed counted at finish: batch delay and
                // execution duration slots are reported, not lost.
                let missed = job.missed_slots(finish);
                store.high_water_unix = store.high_water_unix.max(finish);
                let done = store.mark_run(&job.name, finish, job_ok);
                // Completion (incl. watch hash commit) MUST persist
                // before ok is reported; failure is loud and the
                // refire carries the same attempt key.
                if let Err(code) = schedule::save(&path, &store) {
                    write_json_line(
                        &mut out,
                        &json!({"ok": false, "id": job.name, "op": "schedule-run",
                        "result": {"ran": true, "error": code, "slotUnix": slot,
                        "attemptKey": attempt_key, "interrupted": interrupted},
                        "modelCalls": 0}),
                    );
                    return ExitCode::from(2);
                }
                let mut result = json!({"ran": true, "outputBytes": bytes,
                    "ms": (started.elapsed().as_secs_f64() * 1000.0).round(),
                    "slotUnix": slot,
                    "missedSlots": missed,
                    "interrupted": interrupted,
                    "attemptKey": attempt_key,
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

/// CLI-STRICT-02: pay mode strict args (secret/bundle wala
/// errcontract::check_args reuse — value-free error + typed
/// next_step). Pehle typo wala flag ignore ho jaata tha:
/// `--ttl-sec 30` par mandate chup-chaap 300s default par sign
/// hota tha, duplicate --hash mein pehla jeet jaata tha, aur
/// `pay init-key extra` key bana deta tha. Validation har
/// side-effect (key creation, signing, journal/bundle write)
/// se pehle chalti hai.
fn validate_pay_args(args: &[String]) -> Result<(), errcontract::ArgError> {
    let allowed: &[&str] = match args.first().map(String::as_str) {
        Some("init-key") => &[],
        Some("approve") => &["--preview-file", "--hash", "--ttl-secs"],
        Some("status") => &["--mandate"],
        Some("release") => &["--mandate", "--evidence"],
        _ => return Ok(()), // unknown subcommand: existing usage error
    };
    errcontract::check_args(&args[1..], allowed)
}

/// Mandate TTL: absent = documented 300s default; present hai
/// toh exact parse + 30..=3600 range, warna error. Garbage
/// value par silent default kabhi nahi — approver ne jo
/// window maangi wahi milegi ya mandate sign hi nahi hoga.
fn parse_pay_ttl(raw: Option<&str>) -> Result<u64, ()> {
    match raw {
        None => Ok(300),
        Some(v) => match v.parse::<u64>() {
            Ok(ttl) if (30..=3600).contains(&ttl) => Ok(ttl),
            _ => Err(()),
        },
    }
}

/// PAY-01 operator CLI: the human side of the payment bridge.
/// `approve` asks a person and hands over what they signed with
/// `sudo -k nexus approve payment`; it cannot approve. `release`
/// is the only path that returns a held debit: it demands
/// recorded evidence and, for an unclear payment, a signature.
fn run_pay_mode(args: &[String]) -> ExitCode {
    use human_approval::payment_request;
    let mut out = io::stdout().lock();
    // CLI-STRICT-02: exit mapping bhi migrate — usage/
    // malformed = 2, runtime refusal (PAY_NOT_FOUND,
    // HASH_MISMATCH, ...) = 1, docs/ERROR-CONTRACT.md ke
    // hisaab se. Pehle har pay failure 2 tha.
    let fail = |out: &mut io::StdoutLock<'_>, code: &str, msg: &str| {
        write_json_line(
            out,
            &make_error_response(None, Some("pay"), code, msg, None),
        );
        ExitCode::from(errcontract::exit_code_for(code))
    };
    if let Err(e) = validate_pay_args(args) {
        write_json_line(
            &mut out,
            &make_error_response(
                None,
                Some("pay"),
                "MALFORMED_INPUT",
                &e.message,
                Some(arg_error_details(&e)),
            ),
        );
        return ExitCode::from(errcontract::exit_code_for("MALFORMED_INPUT"));
    }
    let opt = |name: &str| -> Option<String> {
        args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
    };
    match args.first().map(String::as_str) {
        // The key was the user's own, so an agent could sign with it.
        Some("init-key") => fail(
            &mut out,
            "PAY_HUMAN_ONLY",
            "Payments have no key of their own now; the person sets up the approver once: \
             sudo -k nexus approve init",
        ),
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
            let ttl: u64 = match parse_pay_ttl(opt("--ttl-secs").as_deref()) {
                Ok(ttl) => ttl,
                Err(()) => {
                    return fail(&mut out, "MALFORMED_INPUT", "--ttl-secs must be 30..=3600")
                }
            };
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
            let path = paybridge::journal_path();
            let journal = match paybridge::PayJournal::open(&path) {
                Ok(j) => j,
                Err(code) => return fail(&mut out, code, "Payment journal unavailable"),
            };
            match journal.is_unclear(&action) {
                Ok(false) => {}
                Ok(true) => return fail(
                    &mut out,
                    "PAY_UNKNOWN",
                    "A payment of this amount to this site is still unclear; reconcile it first",
                ),
                Err(code) => return fail(&mut out, code, "Payment journal read failed"),
            }
            let approval_text = action.approval_text(revision, &computed);
            let what = payment_request::What::Pay {
                action,
                revision,
                bundle: bundle_id,
                ttl_secs: ttl,
            };
            let used = |id: &str| !matches!(journal.get(id), Ok(None));
            // Hands over the person's signature. It cannot make one.
            match payment_request::pay(&path, what, schedule::now_unix(), used) {
                Ok(payment_request::Asked::Approved(signed)) => {
                    write_json_line(
                        &mut out,
                        &json!({
                            "ok": true,
                            "op": "pay-approve",
                            "mandate": signed.to_value(),
                            "approvalText": approval_text,
                        }),
                    );
                    ExitCode::SUCCESS
                }
                Ok(payment_request::Asked::Waiting(command)) => fail(
                    &mut out,
                    "PAY_HUMAN_ONLY",
                    &format!("Only a person can approve, in their own terminal: {command}"),
                ),
                Err(why) => fail(
                    &mut out,
                    "PAY_HUMAN_ONLY",
                    &format!("Only a person can approve; the request was not saved: {why}"),
                ),
            }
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
            // Money that may have left is the person's call: given back
            // wrongly, the same limit is spent twice.
            if entry.state.effective() == paybridge::JournalState::Unknown {
                let what = payment_request::What::Release {
                    mandate_id: mandate_id.clone(),
                    host: entry.host.clone(),
                    amount_minor: entry.amount_minor,
                    currency: entry.currency.clone(),
                    evidence: evidence.clone(),
                };
                if let Err(ask) = payment_request::release(&paybridge::journal_path(), what) {
                    return fail(
                        &mut out,
                        "PAY_HUMAN_ONLY",
                        &format!("Only a person can say that this was not paid: {ask}"),
                    );
                }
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
        ExitCode::from(errcontract::exit_code_for(code))
    };
    let allowed: &[&str] = match args.first().map(String::as_str) {
        Some("put") => &["--id", "--host", "--field"],
        Some("list") => &[],
        Some("remove") => &["--id"],
        _ => &[],
    };
    if matches!(
        args.first().map(String::as_str),
        Some("put" | "list" | "remove")
    ) {
        if let Err(e) = errcontract::check_args(&args[1..], allowed) {
            write_json_line(
                &mut out,
                &make_error_response(
                    None,
                    Some("secret"),
                    "MALFORMED_INPUT",
                    &e.message,
                    Some(arg_error_details(&e)),
                ),
            );
            return ExitCode::from(errcontract::exit_code_for("MALFORMED_INPUT"));
        }
    }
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
            let value = match secret::read_secret_value() {
                Ok(v) => v,
                Err(code) => return fail(&mut out, &code, "secret put refused"),
            };
            match secret::put_secret(&dir, &id, &host, &field, &value) {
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
        ExitCode::from(errcontract::exit_code_for(code))
    };
    let allowed: &[&str] = match args.first().map(String::as_str) {
        Some("declare") => &["--file"],
        Some("approve" | "status") => &["--id"],
        Some("check") => &["--id", "--action", "--site"],
        Some("spend") => &[
            "--id",
            "--site",
            "--amount-minor",
            "--currency",
            "--spend-id",
        ],
        _ => &[],
    };
    if matches!(
        args.first().map(String::as_str),
        Some("declare" | "approve" | "status" | "check" | "spend")
    ) {
        if let Err(e) = errcontract::check_args(&args[1..], allowed) {
            write_json_line(
                &mut out,
                &make_error_response(
                    None,
                    Some("bundle"),
                    "MALFORMED_INPUT",
                    &e.message,
                    Some(arg_error_details(&e)),
                ),
            );
            return ExitCode::from(errcontract::exit_code_for("MALFORMED_INPUT"));
        }
    }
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
    // The person's signature may have come since the last call.
    if let (Some("check" | "spend" | "status"), Some(id)) =
        (args.first().map(String::as_str), opt("--id"))
    {
        human_approval::bundle_request::take_if_signed(&path, &id);
    }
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
                Ok(((value, declared.clone()), Some(declared)))
            });
            match result {
                Ok((mut value, declared)) => {
                    value["approval"] =
                        match human_approval::bundle_request::request(&path, &declared) {
                            Ok(command) => json!({"approved": false, "humanCommand": command}),
                            Err(why) => {
                                json!({"approved": false, "humanCommand": null, "why": why})
                            }
                        };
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
            // Takes in the person's signature. It cannot make one.
            match human_approval::bundle_request::take_signed(&path, &id) {
                Ok(b) => {
                    write_json_line(
                        &mut out,
                        &json!({"ok": true, "op": "bundle-approve", "id": b.id,
                                "approvals": b.approvals}),
                    );
                    ExitCode::SUCCESS
                }
                Err(code) if code == "BUNDLE_HUMAN_ONLY" => {
                    let asked = bundle::load_bundles(&path).and_then(|all| {
                        let b = all.iter().find(|b| b.id == id).ok_or("BUNDLE_NOT_FOUND")?;
                        human_approval::bundle_request::request(&path, b)
                    });
                    match asked {
                        Ok(command) => fail(
                            &mut out,
                            &code,
                            &format!("Only a person can approve, in their own terminal: {command}"),
                        ),
                        Err(why) => fail(
                            &mut out,
                            &code,
                            &format!("Only a person can approve; the request was not saved: {why}"),
                        ),
                    }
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
                // Agent47: --site may be a bare host (legacy) or
                // an exact origin; origin sites judge origin-exact.
                match engine::origin_from_url(&site) {
                    Some((scheme, host, port)) => {
                        b.authorize_origin(&action, &scheme, &host, port, now)
                    }
                    None => b.authorize(&action, &site, now),
                }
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
                let (spend_scheme, spend_host, spend_port) = match engine::origin_from_url(&site) {
                    Some((scheme, host, port)) => (Some(scheme), host, Some(port)),
                    None => (None, site.clone(), None),
                };
                let remaining = bundles[idx].spend_as(bundle::SpendRequest {
                    action: "spend",
                    spend_id: &spend_id,
                    host: &spend_host,
                    scheme: spend_scheme.as_deref(),
                    port: spend_port,
                    amount_minor: amount,
                    currency: &currency,
                    now,
                })?;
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
                                    "approvalRefused": b.approval_refused,
                                    "expiresUnix": b.manifest.expires_unix,
                                    "currency": b.manifest.currency,
                                    "capMinor": b.manifest.total_budget_minor(),
                                    "spentMinor": b.spent_minor,
                                    "remainingMinor": b.remaining_minor(),
                                    "observedCount": b.observed_count,
                                    "observedBytes": b.observed_bytes,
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

/// Ledger numeric option: option diya hi nahi toh documented
/// default; diya gaya lekin value gayab/galat hai toh Err —
/// chup-chaap default lena fail-open hai (`--since abc` par
/// since=0 poora ledger de deta tha).
fn ledger_opt_u64(args: &[String], name: &str, default: u64) -> Result<u64, ()> {
    match args.iter().position(|a| a == name) {
        None => Ok(default),
        Some(i) => args
            .get(i + 1)
            .and_then(|v| v.parse::<u64>().ok())
            .ok_or(()),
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
    if let Err(msg) = validate_ledger_args(args) {
        return fail(&mut out, "LEDGER_INVALID", &msg);
    }
    let path = ledger::ledger_path();
    let now = schedule::now_unix();
    let scope_raw = |out: &mut io::StdoutLock<'_>| -> Result<(String, Option<String>), ExitCode> {
        let raw = opt("--scope")
            .ok_or_else(|| fail(out, "LEDGER_INVALID", "ledger needs --scope <url>"))?;
        Ok((raw, opt("--question")))
    };
    match args.first().map(String::as_str) {
        Some("claim") => {
            let agent = match opt("--agent") {
                Some(a) => a,
                None => return fail(&mut out, "LEDGER_INVALID", "ledger claim needs --agent"),
            };
            let (raw_scope, question) = match scope_raw(&mut out) {
                Ok(s) => s,
                Err(code) => return code,
            };
            let lease = match ledger_opt_u64(args, "--lease-secs", ledger::DEFAULT_LEASE_SECS) {
                Ok(v) => v,
                Err(()) => {
                    return fail(
                        &mut out,
                        "LEDGER_INVALID",
                        "--lease-secs number hona chahiye",
                    )
                }
            };
            match research_mcp::claim(&path, &agent, &raw_scope, question.as_deref(), lease, now) {
                Ok(result) => {
                    write_json_line(
                        &mut out,
                        &json!({"ok": true, "op": "ledger-claim",
                                "result": result, "modelCalls": 0}),
                    );
                    ExitCode::SUCCESS
                }
                Err((code, msg)) => fail(&mut out, &code, msg),
            }
        }
        Some("release") => {
            let agent = match opt("--agent") {
                Some(a) => a,
                None => return fail(&mut out, "LEDGER_INVALID", "ledger release needs --agent"),
            };
            let (raw_scope, question) = match scope_raw(&mut out) {
                Ok(s) => s,
                Err(code) => return code,
            };
            match research_mcp::release(&path, &agent, &raw_scope, question.as_deref(), now) {
                Ok(result) => {
                    write_json_line(
                        &mut out,
                        &json!({"ok": true, "op": "ledger-release",
                                "result": result, "modelCalls": 0}),
                    );
                    ExitCode::SUCCESS
                }
                Err((code, msg)) => fail(&mut out, &code, msg),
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
            let (raw_scope, question) = match scope_raw(&mut out) {
                Ok(s) => s,
                Err(code) => return code,
            };
            let (text, citation, hash) = (opt("--text"), opt("--citation"), opt("--hash"));
            match research_mcp::note(
                &path,
                &agent,
                &kind_raw,
                &raw_scope,
                question.as_deref(),
                text.as_deref(),
                citation.as_deref(),
                hash.as_deref(),
                now,
            ) {
                Ok(result) => {
                    write_json_line(
                        &mut out,
                        &json!({"ok": true, "op": "ledger-note",
                                "result": result, "modelCalls": 0}),
                    );
                    ExitCode::SUCCESS
                }
                Err((code, msg)) => fail(&mut out, &code, msg),
            }
        }
        Some("delta") | Some("list") => {
            let since = match ledger_opt_u64(args, "--since", 0) {
                Ok(v) => v,
                Err(()) => return fail(&mut out, "LEDGER_INVALID", "--since number hona chahiye"),
            };
            match ledger::load_notes(&path) {
                Ok(notes) => {
                    let l = ledger::Ledger::from_notes(notes);
                    let delta = l.delta(since);
                    // Never echo a bogus cursor: --since past head
                    // reports the real head, so a client trusting
                    // lastSeq cannot skip future notes (A11 C1/C2).
                    let last = delta
                        .last()
                        .map(|n| n.seq)
                        .unwrap_or_else(|| since.min(l.head_seq()));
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
            let result = if dispute {
                research_mcp::dispute(
                    &path,
                    &agent,
                    target,
                    text.as_deref(),
                    citation.as_deref(),
                    hash.as_deref(),
                    now,
                )
            } else {
                research_mcp::corroborate(
                    &path,
                    &agent,
                    target,
                    citation.as_deref(),
                    hash.as_deref(),
                    text.as_deref(),
                    now,
                )
            };
            match result {
                Ok(result) => {
                    write_json_line(
                        &mut out,
                        &json!({"ok": true,
                                "op": if dispute { "ledger-dispute" } else { "ledger-corroborate" },
                                "result": result, "modelCalls": 0}),
                    );
                    ExitCode::SUCCESS
                }
                Err((code, msg)) => fail(&mut out, &code, msg),
            }
        }
        Some("digest") => {
            let budget = match ledger_opt_u64(args, "--budget-bytes", 4096) {
                Ok(v) => usize::try_from(v).unwrap_or(usize::MAX),
                Err(()) => {
                    return fail(
                        &mut out,
                        "LEDGER_INVALID",
                        "--budget-bytes number hona chahiye",
                    )
                }
            };
            match research_mcp::digest_json(&path, budget, now) {
                Ok(digest) => {
                    write_json_line(
                        &mut out,
                        &json!({"ok": true, "op": "ledger-digest",
                                "result": digest, "modelCalls": 0}),
                    );
                    ExitCode::SUCCESS
                }
                Err((code, msg)) => fail(&mut out, &code, msg),
            }
        }
        Some("visualize") => {
            let fmt_raw = match opt("--format") {
                Some(f) => f,
                None => return fail(&mut out, "LEDGER_INVALID", "ledger visualize needs --format"),
            };
            let format = match visualize::Format::parse(&fmt_raw) {
                Ok(f) => f,
                Err(msg) => return fail(&mut out, "LEDGER_INVALID", msg),
            };
            let direction = match opt("--direction") {
                Some(raw) => match visualize::Direction::parse(&raw) {
                    Ok(d) => d,
                    Err(msg) => return fail(&mut out, "LEDGER_INVALID", msg),
                },
                None => visualize::Direction::Td,
            };
            let parse_usize = |name: &str, default: usize| -> Result<usize, ExitCode> {
                match ledger_opt_u64(args, name, default as u64) {
                    Ok(v) => usize::try_from(v).map_err(|_| {
                        ExitCode::from(2)
                    }),
                    Err(()) => Err(ExitCode::from(2)),
                }
            };
            let opts = match (
                parse_usize("--budget-bytes", visualize::DEFAULT_BUDGET_BYTES),
                parse_usize("--max-nodes", visualize::DEFAULT_MAX_NODES),
                parse_usize("--max-edges", visualize::DEFAULT_MAX_EDGES),
                parse_usize("--max-items", visualize::DEFAULT_MAX_ITEMS),
                parse_usize("--max-label-bytes", visualize::DEFAULT_MAX_LABEL_BYTES),
            ) {
                (Ok(budget_bytes), Ok(max_nodes), Ok(max_edges), Ok(max_items), Ok(max_label_bytes)) => {
                    visualize::ExportOptions {
                        format,
                        budget_bytes,
                        max_nodes,
                        max_edges,
                        max_items,
                        max_label_bytes,
                        direction,
                    }
                }
                _ => {
                    return fail(
                        &mut out,
                        "LEDGER_INVALID",
                        "ledger visualize numeric bound invalid",
                    )
                }
            };
            match ledger::load_ledger(&path) {
                Ok(l) => match visualize::export_ledger(&l, opts, now) {
                    Ok(rendered) => {
                        let _ = out.write_all(rendered.as_bytes());
                        if !rendered.ends_with('\n') {
                            let _ = out.write_all(b"\n");
                        }
                        let _ = out.flush();
                        ExitCode::SUCCESS
                    }
                    Err((code, msg)) => fail(&mut out, code, msg),
                },
                Err(code) => fail(&mut out, &code, "Ledger unreadable; refusing to reset it"),
            }
        }
        Some("search") => {
            let query = match args.get(1) {
                Some(q) if !q.trim().is_empty() => q.clone(),
                _ => {
                    return fail(
                        &mut out,
                        "LEDGER_INVALID",
                        "Usage: ledger search <query> (empty query refused)",
                    )
                }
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
        Some("anchor") => {
            // STATE-AUTH-01: print both chain heads so an operator
            // can pin them outside the machine; --expect-* turns a
            // head change (including a key-holder recompute) into a
            // loud refusal instead of silent acceptance.
            match ledger::anchor_for(&path) {
                Ok((l, e)) => {
                    let expect_l = opt("--expect-ledger");
                    let expect_e = opt("--expect-extracts");
                    let mismatch = expect_l
                        .as_deref()
                        .is_some_and(|x| Some(x) != l.head_mac.as_deref())
                        || expect_e
                            .as_deref()
                            .is_some_and(|x| Some(x) != e.head_mac.as_deref());
                    if mismatch {
                        return fail(
                            &mut out,
                            "STATE_ANCHOR_MISMATCH",
                            "Chain head differs from the pinned anchor; state may have been rewritten",
                        );
                    }
                    write_json_line(
                        &mut out,
                        &json!({"ok": true, "op": "ledger-anchor",
                                "result": {"ledger": l, "extracts": e},
                                "modelCalls": 0}),
                    );
                    ExitCode::SUCCESS
                }
                Err(code) => fail(
                    &mut out,
                    &code,
                    "Chain verification failed; refusing to vouch for state",
                ),
            }
        }
        _ => fail(
            &mut out,
            "LEDGER_INVALID",
            "Usage: ledger claim|release|note|corroborate|dispute|digest|visualize|delta|list|search|anchor",
        ),
    }
}

fn run_context_mode(args: &[String]) -> ExitCode {
    let mut out = io::stdout().lock();
    let cmd = match context_pack::parse_command(args) {
        Ok(c) => c,
        Err((code, msg)) => {
            write_json_line(
                &mut out,
                &make_error_response(None, Some("context"), code, &msg, None),
            );
            return ExitCode::from(2);
        }
    };
    match context_pack::execute(cmd) {
        Ok(val) => {
            write_json_line(&mut out, &val);
            ExitCode::SUCCESS
        }
        Err((code, msg)) => {
            write_json_line(
                &mut out,
                &make_error_response(None, Some("context"), code, &msg, None),
            );
            ExitCode::from(2)
        }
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
    // APISPEC-10 standalone revocation-list creation: operator
    // input + sign key (0600-only, contents never echo) -> signed
    // list envelope. Validator already fixed the exact shape.
    if args.first().map(String::as_str) == Some("--make-revocations") {
        let (Some(input_path), Some(key_path)) = (args.get(1), args.get(3)) else {
            return fail(
                &mut out,
                "Usage: api-spec --make-revocations <input.json> --sign-key <keyfile>",
            );
        };
        let raw = match std::fs::read_to_string(input_path) {
            Ok(r) => r,
            Err(e) => return fail(&mut out, &format!("cannot read revocations input: {e}")),
        };
        let input: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => return fail(&mut out, &format!("revocations input is not JSON: {e}")),
        };
        let meta = match std::fs::metadata(key_path) {
            Ok(m) => m,
            Err(e) => return fail(&mut out, &format!("cannot read sign key file: {e}")),
        };
        if !meta.is_file() || meta.len() > 4096 {
            return fail(&mut out, "sign key file is not a small regular file");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.mode() & 0o077 != 0 {
                return fail(
                    &mut out,
                    "sign key file is group/other-readable (chmod 600 required)",
                );
            }
        }
        let key_hex = match std::fs::read_to_string(key_path) {
            Ok(k) => k,
            Err(e) => return fail(&mut out, &format!("cannot read sign key file: {e}")),
        };
        match apispec::create_revocation_list(&input, key_hex.trim(), apispec::now_unix()) {
            Ok(list) => {
                let _ = writeln!(out, "{}", json!({"ok":true,"op":"api-spec","result":list}));
                return ExitCode::SUCCESS;
            }
            Err(e) => return fail(&mut out, &e),
        }
    }
    // APISPEC-07 standalone key generation: pkcs8 hex in a fresh
    // 0600 file (overwrite refused); only the pubkey is printed.
    if args.first().map(String::as_str) == Some("--gen-sign-key") {
        let Some(key_path) = args.get(1) else {
            return fail(&mut out, "Usage: api-spec --gen-sign-key <keyfile>");
        };
        let (pkcs8_hex, pubkey) = match apispec::generate_sign_key() {
            Ok(k) => k,
            Err(e) => return fail(&mut out, &e),
        };
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = match opts.open(key_path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                return fail(&mut out, "sign key file already exists (overwrite refused)");
            }
            Err(e) => return fail(&mut out, &format!("cannot create sign key file: {e}")),
        };
        if let Err(e) = writeln!(file, "{pkcs8_hex}") {
            return fail(&mut out, &format!("cannot write sign key file: {e}"));
        }
        let _ = writeln!(
            out,
            "{}",
            json!({"ok":true,"op":"api-spec","result":{"signerPubkey":pubkey,"created":true}})
        );
        return ExitCode::SUCCESS;
    }
    let Some(input_path) = args.first() else {
        return fail(
            &mut out,
            "Usage: api-spec <input.json> [--emit-replay <file.jsonl>] [--sign-key <keyfile>] [--spec-ttl-secs <secs>] [--library]",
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
    let mut spec = match apispec::compile(&input) {
        Ok(s) => s,
        Err(e) => return fail(&mut out, &e),
    };
    // APISPEC-09: --library stamps libraryBound:true before
    // TTL/signing (hash+signature bind the marker), requires a
    // sign key, and defaults expiry to 30 days when no TTL given.
    let library_bound = args.iter().any(|a| a == "--library");
    if library_bound {
        if !args.iter().any(|a| a == "--sign-key") {
            return fail(
                &mut out,
                "library-bound spec requires --sign-key (unsigned library compile refused)",
            );
        }
        if let Err(e) = apispec::mark_library_bound(&mut spec) {
            return fail(&mut out, &e);
        }
    }
    // APISPEC-08: stamp expiry BEFORE signing, so specSha256 (and
    // the signature over it) bind expiresAtUnix. Validator already
    // strict-parsed the value; parse again defensively.
    if library_bound && !args.iter().any(|a| a == "--spec-ttl-secs") {
        if let Err(e) = apispec::apply_spec_ttl(
            &mut spec,
            apispec::LIBRARY_DEFAULT_TTL_SECS,
            apispec::now_unix(),
        ) {
            return fail(&mut out, &e);
        }
    }
    if let Some(pos) = args.iter().position(|a| a == "--spec-ttl-secs") {
        let Some(raw_ttl) = args.get(pos + 1) else {
            return fail(&mut out, "--spec-ttl-secs needs a value");
        };
        let ttl = match parse_spec_ttl_secs(raw_ttl) {
            Ok(v) => v,
            Err(e) => return fail(&mut out, &e),
        };
        if let Err(e) = apispec::apply_spec_ttl(&mut spec, ttl, apispec::now_unix()) {
            return fail(&mut out, &e);
        }
    }
    // APISPEC-07: sign before emit/check so a bad key emits nothing.
    // Key file must not be group/other-readable; contents never echo.
    if let Some(pos) = args.iter().position(|a| a == "--sign-key") {
        let Some(key_path) = args.get(pos + 1) else {
            return fail(&mut out, "--sign-key requires a path");
        };
        let meta = match std::fs::metadata(key_path) {
            Ok(m) => m,
            Err(e) => return fail(&mut out, &format!("cannot read sign key file: {e}")),
        };
        if !meta.is_file() || meta.len() > 4096 {
            return fail(&mut out, "sign key file is not a small regular file");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.mode() & 0o077 != 0 {
                return fail(
                    &mut out,
                    "sign key file is group/other-readable (chmod 600 required)",
                );
            }
        }
        let key_hex = match std::fs::read_to_string(key_path) {
            Ok(k) => k,
            Err(e) => return fail(&mut out, &format!("cannot read sign key file: {e}")),
        };
        if let Err(e) = apispec::sign_spec(&mut spec, key_hex.trim()) {
            return fail(&mut out, &e);
        }
    }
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

fn module_ok(out: &mut io::StdoutLock<'_>, op: &str, result: Value) -> ExitCode {
    write_json_line(
        out,
        &json!({"ok": true, "op": op, "result": result, "modelCalls": 0}),
    );
    ExitCode::SUCCESS
}

fn module_fail(out: &mut io::StdoutLock<'_>, family: &str, code: &str, msg: &str) -> ExitCode {
    write_json_line(
        out,
        &make_error_response(None, Some(family), code, msg, None),
    );
    ExitCode::from(errcontract::exit_code_for(code))
}

fn module_error_code(msg: &str) -> &'static str {
    let m = msg.to_ascii_lowercase();
    if m.contains("tamper") || m.contains("hash mismatch") || m.contains("integrity") {
        "MODULE_TAMPERED"
    } else if m.contains("not found") || m.contains("no such") {
        "MODULE_NOT_FOUND"
    } else if m.contains("consent") {
        "MODULE_CONSENT_REQUIRED"
    } else if m.contains("preview") {
        "MODULE_PREVIEW_MISMATCH"
    } else if m.contains("premium") || m.contains("private") {
        "MODULE_TIER_PRIVATE"
    } else if m.contains("conflict") {
        "MODULE_VERSION_CONFLICT"
    } else if m.contains("privacy") || m.contains("canary") || m.contains("personal") {
        "MODULE_PRIVACY_BLOCKED"
    } else {
        "MODULE_INVALID"
    }
}

fn module_fail_err(out: &mut io::StdoutLock<'_>, family: &str, err: String) -> ExitCode {
    // Module errors may contain local paths; CLI messages stay static
    // and value-free so a refusal can never echo a canary or secret.
    let code = module_error_code(&err);
    module_fail(
        out,
        family,
        code,
        "Module operation refused; check packet, permissions, consent, and local registry state",
    )
}

fn read_module_packet_file(path: &str) -> Result<module::Packet, String> {
    let bytes =
        std::fs::read(path).map_err(|_| "module packet file could not be read".to_string())?;
    if bytes.len() > module::MAX_PACKET_BYTES {
        return Err("module packet file exceeds maximum allowed size".to_string());
    }
    module::parse_packet(&bytes)
}

fn compact_installed(m: &module::InstalledModule) -> Value {
    json!({
        "id": m.id, "version": m.version,
        "category": serde_json::to_value(m.category).unwrap_or(Value::Null),
        "visibility": serde_json::to_value(m.visibility).unwrap_or(Value::Null),
        "tier": serde_json::to_value(m.tier).unwrap_or(Value::Null),
        "enabled": m.enabled, "sha256": m.sha256,
    })
}

fn compact_library(e: &module::LibraryEntry) -> Value {
    json!({
        "id": e.id, "version": e.version,
        "category": serde_json::to_value(e.category).unwrap_or(Value::Null),
        "visibility": serde_json::to_value(e.visibility).unwrap_or(Value::Null),
        "tier": serde_json::to_value(e.tier).unwrap_or(Value::Null),
        "sha256": e.sha256,
    })
}

fn flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].as_str())
}

fn positional_arg(args: &[String], value_flags: &[&str]) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        if value_flags.contains(&args[i].as_str()) {
            i += 2;
        } else if args[i].starts_with('-') && args[i].len() > 1 {
            i += 1;
        } else {
            return Some(args[i].clone());
        }
    }
    None
}

fn module_now_unix(args: &[String]) -> Result<u64, String> {
    match flag_value(args, "--at") {
        Some(raw) => raw
            .parse::<u64>()
            .ok()
            .filter(|v| *v > 0)
            .ok_or_else(|| "invalid timestamp".to_string()),
        None => Ok(std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)),
    }
}

fn compact_consent(record: Option<&module::ConsentRecord>) -> Value {
    match record {
        Some(r) => json!({
            "granted": r.granted,
            "scope": serde_json::to_value(r.scope).unwrap_or(Value::Null),
            "granted_at_unix": r.granted_at_unix,
            "revoked_at_unix": r.revoked_at_unix,
            "consent_text_version": r.consent_text_version,
            "consent_text_sha256": r.consent_text_sha256,
            "record_sha256": r.record_sha256,
            "consent_text": module::FREE_CONTRIBUTION_CONSENT_TEXT,
        }),
        None => json!({
            "granted": false,
            "scope": "free_contribution_auto_library",
            "record_sha256": Value::Null,
            "consent_text_version": module::FREE_CONTRIBUTION_CONSENT_TEXT_VERSION,
            "consent_text": module::FREE_CONTRIBUTION_CONSENT_TEXT,
        }),
    }
}

fn run_module_mode(args: &[String]) -> ExitCode {
    let mut out = io::stdout().lock();
    let Some(cmd) = args.first().map(String::as_str) else {
        return module_fail(&mut out, "module", "MALFORMED_INPUT", "Usage: nexus module validate|preview|install|list|inspect|verify|enable|disable|remove|kill-switch|export|example-ticket|consent|record-success|auto-contribute");
    };
    let rest = &args[1..];
    match cmd {
        "validate" | "preview" => {
            let packet = match read_module_packet_file(&rest[0]) {
                Ok(p) => p,
                Err(e) => return module_fail_err(&mut out, "module", e),
            };
            if cmd == "preview" {
                module_ok(&mut out, "module-preview", module::preview_packet(&packet))
            } else {
                let verification = module::verify_packet(&packet);
                module_ok(&mut out, "module-validate", json!({
                    "valid": true,
                    "id": packet.id,
                    "version": packet.version,
                    "sha256": module::packet_sha256(&packet),
                    "verification": serde_json::to_value(&verification).unwrap_or(Value::Null),
                }))
            }
        }
        "example-ticket" => {
            let Some(out_path) = flag_value(rest, "--out") else {
                return module_fail(&mut out, "module", "MALFORMED_INPUT", "module example-ticket requires --out <file>");
            };
            let packet = module::india_timed_ticket_packet();
            let bytes = match serde_json::to_vec_pretty(&packet) {
                Ok(b) => b,
                Err(_) => return module_fail(&mut out, "module", "MODULE_INVALID", "Example packet could not be encoded"),
            };
            if std::fs::write(out_path, &bytes).is_err() {
                return module_fail(&mut out, "module", "MODULE_INVALID", "Example packet file could not be written");
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(out_path, std::fs::Permissions::from_mode(0o600));
            }
            module_ok(&mut out, "module-example-ticket", json!({
                "id": packet.id, "version": packet.version,
                "sha256": module::packet_sha256(&packet),
                "liveBooking": false,
            }))
        }
        "install" => {
            let store = module::ModuleStore::from_env();
            match store.install_file(std::path::Path::new(&rest[0])) {
                Ok(m) => module_ok(&mut out, "module-install", compact_installed(&m)),
                Err(e) => module_fail_err(&mut out, "module", e),
            }
        }
        "list" => {
            let store = module::ModuleStore::from_env();
            match store.list() {
                Ok(items) => module_ok(&mut out, "module-list", json!({
                    "modules": items.iter().map(compact_installed).collect::<Vec<_>>()
                })),
                Err(e) => module_fail_err(&mut out, "module", e),
            }
        }
        "inspect" => {
            let store = module::ModuleStore::from_env();
            match store.inspect(&rest[0]) {
                Ok(m) => {
                    let packet_path = std::path::Path::new(&m.path).join("packet.json");
                    let preview = std::fs::read(&packet_path)
                        .ok()
                        .and_then(|b| module::parse_packet(&b).ok())
                        .map(|p| module::preview_packet(&p));
                    let mut result = compact_installed(&m);
                    if let (Some(obj), Some(preview)) = (result.as_object_mut(), preview) {
                        obj.insert("preview".to_string(), preview);
                    }
                    module_ok(&mut out, "module-inspect", result)
                }
                Err(e) => module_fail_err(&mut out, "module", e),
            }
        }
        "verify" => {
            let packet = if let Some(file) = flag_value(rest, "--file") {
                match read_module_packet_file(file) {
                    Ok(p) => p,
                    Err(e) => return module_fail_err(&mut out, "module", e),
                }
            } else {
                let store = module::ModuleStore::from_env();
                let installed = match store.inspect(&rest[0]) {
                    Ok(m) => m,
                    Err(e) => return module_fail_err(&mut out, "module", e),
                };
                let packet_path = std::path::Path::new(&installed.path).join("packet.json");
                match read_module_packet_file(&packet_path.to_string_lossy()) {
                    Ok(p) => p,
                    Err(e) => return module_fail_err(&mut out, "module", e),
                }
            };
            let verification = module::verify_packet(&packet);
            let failed = verification.status == module::VerificationStatus::Failure;
            let code = module_ok(&mut out, "module-verify", json!({
                "id": packet.id,
                "version": packet.version,
                "sha256": module::packet_sha256(&packet),
                "verification": serde_json::to_value(&verification).unwrap_or(Value::Null),
            }));
            if failed { ExitCode::from(1) } else { code }
        }
        "enable" | "disable" => {
            let store = module::ModuleStore::from_env();
            match store.set_enabled(&rest[0], cmd == "enable") {
                Ok(m) => module_ok(&mut out, if cmd == "enable" { "module-enable" } else { "module-disable" }, compact_installed(&m)),
                Err(e) => module_fail_err(&mut out, "module", e),
            }
        }
        "remove" => {
            let store = module::ModuleStore::from_env();
            match store.remove(&rest[0]) {
                Ok(()) => module_ok(&mut out, "module-remove", json!({"removed": true})),
                Err(e) => module_fail_err(&mut out, "module", e),
            }
        }
        "kill-switch" => {
            let store = module::ModuleStore::from_env();
            match store.kill_switch() {
                Ok(changed) => module_ok(&mut out, "module-kill-switch", json!({"disabled": changed})),
                Err(e) => module_fail_err(&mut out, "module", e),
            }
        }
        "consent" => {
            let store = module::ModuleStore::from_env();
            match rest.first().map(String::as_str) {
                Some("grant") => {
                    let from = match module_now_unix(rest) {
                        Ok(v) => v,
                        Err(e) => return module_fail_err(&mut out, "module", e),
                    };
                    let what = human_approval::standing::What::free_library();
                    // The consent counts from the person's yes. A caller can
                    // only name a later time, never an earlier one.
                    let now = match standing_yes(&mut out, "module", "MODULE_HUMAN_ONLY", what) {
                        Ok(since) => from.max(since),
                        Err(code) => return code,
                    };
                    match store.grant_free_contribution_consent_at(now) {
                        Ok(record) => module_ok(
                            &mut out,
                            "module-consent-grant",
                            compact_consent(Some(&record)),
                        ),
                        Err(e) => module_fail_err(&mut out, "module", e),
                    }
                }
                Some("revoke") => {
                    let now = match module_now_unix(rest) {
                        Ok(v) => v,
                        Err(e) => return module_fail_err(&mut out, "module", e),
                    };
                    if human_approval::standing::Standing::from_env()
                        .map_err(str::to_string)
                        .and_then(|s| {
                            s.forget(&human_approval::standing::What::free_library())
                                .map_err(human_approval::text)
                        })
                        .is_err()
                    {
                        return module_fail_err(&mut out, "module", "consent revoke failed".into());
                    }
                    match store.revoke_free_contribution_consent_at(now) {
                        Ok(record) => module_ok(
                            &mut out,
                            "module-consent-revoke",
                            compact_consent(Some(&record)),
                        ),
                        Err(e) => module_fail_err(&mut out, "module", e),
                    }
                }
                Some("status") => match store.free_contribution_consent_status() {
                    Ok(record) => module_ok(
                        &mut out,
                        "module-consent-status",
                        compact_consent(record.as_ref()),
                    ),
                    Err(e) => module_fail_err(&mut out, "module", e),
                },
                _ => module_fail(
                    &mut out,
                    "module",
                    "MALFORMED_INPUT",
                    "Usage: nexus module consent grant --accept-free-library | revoke | status",
                ),
            }
        }
        "record-success" => {
            let Some(id) = positional_arg(rest, &["--outcome", "--at"]) else {
                return module_fail(&mut out, "module", "MALFORMED_INPUT", "module record-success requires a module id");
            };
            let outcome = match flag_value(rest, "--outcome") {
                Some("success") => module::WorkflowOutcome::Success,
                Some("failure") => module::WorkflowOutcome::Failure,
                Some("unknown") => module::WorkflowOutcome::Unknown,
                Some("stopped_for_user") => module::WorkflowOutcome::StoppedForUser,
                _ => {
                    return module_fail(
                        &mut out,
                        "module",
                        "MALFORMED_INPUT",
                        "module record-success --outcome must be success|failure|unknown|stopped_for_user",
                    )
                }
            };
            let now = match module_now_unix(rest) {
                Ok(v) => v,
                Err(e) => return module_fail_err(&mut out, "module", e),
            };
            let store = module::ModuleStore::from_env();
            match store.record_workflow_outcome_at(&id, outcome, now) {
                Ok(receipt) => module_ok(
                    &mut out,
                    "module-record-success",
                    serde_json::to_value(&receipt).unwrap_or(Value::Null),
                ),
                Err(e) => module_fail_err(&mut out, "module", e),
            }
        }
        "auto-contribute" => {
            let Some(id) = positional_arg(rest, &["--at"]) else {
                return module_fail(&mut out, "module", "MALFORMED_INPUT", "module auto-contribute requires a module id");
            };
            let now = match module_now_unix(rest) {
                Ok(v) => v,
                Err(e) => return module_fail_err(&mut out, "module", e),
            };
            let store = module::ModuleStore::from_env();
            // A consent record that the person did not sign is no consent.
            if store
                .free_contribution_consent_status()
                .is_ok_and(|c| c.is_some_and(|c| c.granted))
                && !has_standing_yes(&human_approval::standing::What::free_library())
            {
                return module_fail(
                    &mut out,
                    "module",
                    "MODULE_HUMAN_ONLY",
                    "The stored consent carries no approval by the person; nothing was shared",
                );
            }
            match store.auto_contribute_at(&id, now) {
                Ok(result) => {
                    let refused = matches!(
                        result.status,
                        module::ContributionStatus::Refused
                            | module::ContributionStatus::Quarantined
                    );
                    let code = module_ok(
                        &mut out,
                        "module-auto-contribute",
                        serde_json::to_value(&result).unwrap_or(Value::Null),
                    );
                    if refused {
                        ExitCode::from(1)
                    } else {
                        code
                    }
                }
                Err(e) => module_fail_err(&mut out, "module", e),
            }
        }
        "export" => {
            let Some(id) = positional_arg(rest, &["--out", "--preview-hash"]) else {
                return module_fail(&mut out, "module", "MALFORMED_INPUT", "module export requires a module id");
            };
            let (Some(out_path), Some(preview_hash)) = (flag_value(rest, "--out"), flag_value(rest, "--preview-hash")) else {
                return module_fail(&mut out, "module", "MALFORMED_INPUT", "module export requires --out and --preview-hash");
            };
            let consent = rest.iter().any(|a| a == "--consent");
            let store = module::ModuleStore::from_env();
            match store.export_contribution(&id, std::path::Path::new(out_path), consent, preview_hash) {
                Ok(hash) => module_ok(&mut out, "module-export", json!({"sha256": hash, "exported": true})),
                Err(e) => module_fail_err(&mut out, "module", e),
            }
        }
        _ => module_fail(&mut out, "module", "MALFORMED_INPUT", "Usage: nexus module validate|preview|install|list|inspect|verify|enable|disable|remove|kill-switch|export|example-ticket|consent|record-success|auto-contribute"),
    }
}

fn run_library_mode(args: &[String]) -> ExitCode {
    let mut out = io::stdout().lock();
    let Some(cmd) = args.first().map(String::as_str) else {
        return module_fail(
            &mut out,
            "library",
            "MALFORMED_INPUT",
            "Usage: nexus library list|search <term>|install <id>|proof <id>",
        );
    };
    let rest = &args[1..];
    let store = module::ModuleStore::from_env();
    match cmd {
        "list" => match store.library_list() {
            Ok(items) => module_ok(
                &mut out,
                "library-list",
                json!({
                    "modules": items.iter().map(compact_library).collect::<Vec<_>>()
                }),
            ),
            Err(e) => module_fail_err(&mut out, "library", e),
        },
        "search" => match store.library_search(&rest[0]) {
            Ok(items) => module_ok(
                &mut out,
                "library-search",
                json!({
                    "modules": items.iter().map(compact_library).collect::<Vec<_>>()
                }),
            ),
            Err(e) => module_fail_err(&mut out, "library", e),
        },
        "proof" => match store.library_privacy_proof(&rest[0]) {
            Ok(proof) => module_ok(&mut out, "library-proof", proof),
            Err(e) => module_fail_err(&mut out, "library", e),
        },
        "install" => match store.library_install(&rest[0]) {
            Ok(m) => module_ok(&mut out, "library-install", compact_installed(&m)),
            Err(e) => module_fail_err(&mut out, "library", e),
        },
        _ => module_fail(
            &mut out,
            "library",
            "MALFORMED_INPUT",
            "Usage: nexus library list|search <term>|install <id>|proof <id>",
        ),
    }
}

fn trust_now(args: &[String]) -> Result<u64, String> {
    match flag_value(args, "--at") {
        Some(v) => v.parse::<u64>().map_err(|_| "time invalid".to_string()),
        None => Ok(std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)),
    }
}
fn trust_bool(args: &[String], flag: &str) -> Result<Option<bool>, String> {
    match flag_value(args, flag) {
        None => Ok(None),
        Some("yes") => Ok(Some(true)),
        Some("no") => Ok(Some(false)),
        _ => Err("boolean flag invalid".to_string()),
    }
}
/// A yes that only the person can give. `Ok(since)` when their signature is
/// there; otherwise the answer tells which command they have to run.
fn standing_yes(
    out: &mut io::StdoutLock<'_>,
    family: &str,
    code: &str,
    what: human_approval::standing::What,
) -> Result<u64, ExitCode> {
    use human_approval::standing::{Asked, Standing};
    match Standing::from_env()
        .map_err(str::to_string)
        .and_then(|s| s.ask(what).map_err(human_approval::text))
    {
        Ok(Asked::Yes(since)) => Ok(since),
        Ok(Asked::Ask(command)) => Err(module_fail(
            out,
            family,
            code,
            &format!("Only the person can allow this, in their own terminal: {command}"),
        )),
        Err(why) => Err(module_fail(
            out,
            family,
            code,
            &format!("Only the person can allow this, and it cannot be asked now ({why})"),
        )),
    }
}

/// Was exactly this signed by the person, for this Nexus home?
fn has_standing_yes(what: &human_approval::standing::What) -> bool {
    human_approval::standing::Standing::from_env().is_ok_and(|s| s.since(what).is_some())
}

/// The trusted sites and exceptions that the person signed. Whatever else
/// stands in the registry file counts for nothing.
fn signed_trust(
    store: &trust::TrustStore,
) -> Result<(Vec<String>, Vec<trust::OverrideGrant>), String> {
    use human_approval::standing::What;
    let mut origins = store.trusted_origins()?;
    origins.retain(|o| has_standing_yes(&What::TrustOrigin { origin: o.clone() }));
    let mut overrides = store.overrides()?;
    overrides.retain(|g| has_standing_yes(&override_yes(g)));
    Ok((origins, overrides))
}

fn override_yes(g: &trust::OverrideGrant) -> human_approval::standing::What {
    human_approval::standing::What::TrustOverride {
        origin: g.origin.clone(),
        action: g.action,
        expires: g.expires_at_unix,
    }
}

fn run_trust_mode(args: &[String]) -> ExitCode {
    let mut out = io::stdout().lock();
    let fail =
        |out: &mut io::StdoutLock<'_>, msg: &str| module_fail(out, "trust", "MALFORMED_INPUT", msg);
    let Some(cmd) = args.first().map(String::as_str) else {
        return fail(
            &mut out,
            "Usage: nexus trust check|compare|registry|override",
        );
    };
    let rest = &args[1..];
    let store = trust::TrustStore::from_env();
    match cmd {
        "check" => {
            let Some(url) = positional_arg(
                rest,
                &[
                    "--brand",
                    "--expected-origin",
                    "--action",
                    "--form",
                    "--seller-identity",
                    "--refund-policy",
                    "--contact",
                    "--redirect-from",
                    "--at",
                ],
            ) else {
                return fail(&mut out, "trust check requires a url");
            };
            let action = match flag_value(rest, "--action") {
                Some(v) => match trust::TrustAction::parse(v) {
                    Ok(a) => a,
                    Err(_) => return fail(&mut out, "action invalid"),
                },
                None => trust::TrustAction::Browse,
            };
            let now = match trust_now(rest) {
                Ok(v) => v,
                Err(_) => return fail(&mut out, "time invalid"),
            };
            let seller = match trust_bool(rest, "--seller-identity") {
                Ok(v) => v,
                Err(_) => return fail(&mut out, "boolean flag invalid"),
            };
            let refund = match trust_bool(rest, "--refund-policy") {
                Ok(v) => v,
                Err(_) => return fail(&mut out, "boolean flag invalid"),
            };
            let contact = match trust_bool(rest, "--contact") {
                Ok(v) => v,
                Err(_) => return fail(&mut out, "boolean flag invalid"),
            };
            let input = trust::AssessInput {
                url,
                brand: flag_value(rest, "--brand").map(str::to_string),
                expected_origin: flag_value(rest, "--expected-origin").map(str::to_string),
                action,
                form_fields: flag_value(rest, "--form")
                    .map(|v| v.split(',').map(str::to_string).collect())
                    .unwrap_or_default(),
                seller_identity: seller,
                refund_policy: refund,
                contact,
                urgent_language: rest.iter().any(|a| a == "--urgent"),
                redirect_from: flag_value(rest, "--redirect-from").map(str::to_string),
                now_unix: now,
            };
            match signed_trust(&store).and_then(|(t, o)| trust::assess_with(&input, &t, &o)) {
                Ok(a) => module_ok(
                    &mut out,
                    "trust-check",
                    serde_json::to_value(a).unwrap_or(Value::Null),
                ),
                Err(_) => fail(
                    &mut out,
                    "Trust check refused; url or local registry invalid",
                ),
            }
        }
        "compare" => {
            let Some(path) = flag_value(rest, "--file") else {
                return fail(&mut out, "compare requires --file");
            };
            let bytes = match std::fs::read(path) {
                Ok(b) if b.len() <= 1_000_000 => b,
                _ => return fail(&mut out, "offers file could not be read"),
            };
            let offers: Vec<trust::Offer> = match serde_json::from_slice(&bytes) {
                Ok(v) => v,
                Err(_) => return fail(&mut out, "offers file invalid"),
            };
            let now = match trust_now(rest) {
                Ok(v) => v,
                Err(_) => return fail(&mut out, "time invalid"),
            };
            match signed_trust(&store).and_then(|(t, _)| trust::compare_with(&offers, &t, now)) {
                Ok(c) => module_ok(
                    &mut out,
                    "trust-compare",
                    serde_json::to_value(c).unwrap_or(Value::Null),
                ),
                Err(_) => fail(&mut out, "Trust comparison refused; offers invalid"),
            }
        }
        "registry" => {
            let sub = rest.first().map(String::as_str).unwrap_or("");
            let r = &rest[1.min(rest.len())..];
            match sub {
                "list" => match signed_trust(&store).map(|(t, _)| t) {
                    Ok(items) => module_ok(
                        &mut out,
                        "trust-registry-list",
                        json!({"trusted_origins": items}),
                    ),
                    Err(_) => fail(&mut out, "Trust registry invalid or tampered"),
                },
                "add" => {
                    const REFUSED: &str =
                        "Trusted origin refused; explicit confirmation and https origin required";
                    let origin = match trust::normalize_origin(&r[0]) {
                        Ok(o) if o.starts_with("https://") => o,
                        _ => return fail(&mut out, REFUSED),
                    };
                    let what = human_approval::standing::What::TrustOrigin { origin };
                    if let Err(code) = standing_yes(&mut out, "trust", "TRUST_HUMAN_ONLY", what) {
                        return code;
                    }
                    match store.add_trusted(&r[0], r.iter().any(|a| a == "--confirm")) {
                        Ok(origin) => module_ok(
                            &mut out,
                            "trust-registry-add",
                            json!({"origin": origin, "trusted": true}),
                        ),
                        Err(_) => fail(&mut out, REFUSED),
                    }
                }
                "remove" => match store.remove_trusted(&r[0]) {
                    Ok(removed) => {
                        if let (Ok(origin), Ok(s)) = (
                            trust::normalize_origin(&r[0]),
                            human_approval::standing::Standing::from_env(),
                        ) {
                            let what = human_approval::standing::What::TrustOrigin { origin };
                            if s.forget(&what).is_err() {
                                return fail(&mut out, "Trusted origin removal refused");
                            }
                        }
                        module_ok(
                            &mut out,
                            "trust-registry-remove",
                            json!({"removed": removed}),
                        )
                    }
                    Err(_) => fail(&mut out, "Trusted origin removal refused"),
                },
                _ => fail(&mut out, "Usage: nexus trust registry list|add|remove"),
            }
        }
        "override" => {
            let sub = rest.first().map(String::as_str).unwrap_or("");
            let r = &rest[1.min(rest.len())..];
            match sub {
                "list" => match signed_trust(&store).map(|(_, o)| o) {
                    Ok(items) => module_ok(
                        &mut out,
                        "trust-override-list",
                        json!({"overrides": serde_json::to_value(items).unwrap_or(Value::Null)}),
                    ),
                    Err(_) => fail(&mut out, "Trust registry invalid or tampered"),
                },
                "grant" | "revoke" => {
                    let action = match flag_value(r, "--action")
                        .and_then(|v| trust::TrustAction::parse(v).ok())
                    {
                        Some(a) => a,
                        None => return fail(&mut out, "action invalid"),
                    };
                    let Some(origin) = positional_arg(r, &["--action", "--expires-at"]) else {
                        return fail(&mut out, "override requires origin");
                    };
                    if sub == "grant" {
                        let expires = match flag_value(r, "--expires-at")
                            .and_then(|v| v.parse::<u64>().ok())
                        {
                            Some(v) => v,
                            None => return fail(&mut out, "expiry invalid"),
                        };
                        const REFUSED: &str =
                            "Override refused; explicit confirmation, origin and expiry required";
                        let Ok(exact) = trust::normalize_origin(&origin) else {
                            return fail(&mut out, REFUSED);
                        };
                        let what = human_approval::standing::What::TrustOverride {
                            origin: exact,
                            action,
                            expires,
                        };
                        if let Err(code) = standing_yes(&mut out, "trust", "TRUST_HUMAN_ONLY", what)
                        {
                            return code;
                        }
                        match store.grant_override(
                            &origin,
                            action,
                            expires,
                            r.iter().any(|a| a == "--confirm"),
                        ) {
                            Ok(g) => module_ok(
                                &mut out,
                                "trust-override-grant",
                                serde_json::to_value(g).unwrap_or(Value::Null),
                            ),
                            Err(_) => fail(&mut out, REFUSED),
                        }
                    } else {
                        match store.revoke_override(&origin, action) {
                            Ok(removed) => module_ok(
                                &mut out,
                                "trust-override-revoke",
                                json!({"removed": removed}),
                            ),
                            Err(_) => fail(&mut out, "Override removal refused"),
                        }
                    }
                }
                _ => fail(&mut out, "Usage: nexus trust override grant|list|revoke"),
            }
        }
        _ => fail(
            &mut out,
            "Usage: nexus trust check|compare|registry|override",
        ),
    }
}

fn run_tatkal_mode(args: &[String]) -> ExitCode {
    let mut out = io::stdout().lock();
    let fail = |out: &mut io::StdoutLock<'_>, msg: &str| {
        module_fail(out, "tatkal", "MALFORMED_INPUT", msg)
    };
    let Some(cmd) = args.first().map(String::as_str) else {
        return fail(&mut out, "Usage: nexus tatkal plan|simulate|status");
    };
    let rest = &args[1..];
    match cmd {
        "plan" => {
            let Some(path) = flag_value(rest, "--file") else {
                return fail(&mut out, "tatkal plan requires --file");
            };
            let bytes = match std::fs::read(path) {
                Ok(b) if b.len() <= tatkal::MAX_PLAN_BYTES => b,
                _ => return fail(&mut out, "tatkal plan file could not be read"),
            };
            let plan = match tatkal::parse_plan(&bytes) {
                Ok(p) => p,
                Err(_) => return fail(&mut out, "Tatkal plan refused; typed refs, cap, alternatives and approval hash check karo"),
            };
            let approve = rest.iter().any(|a| a == "--approve");
            let mut session = match tatkal::Session::new(plan) {
                Ok(s) => s,
                Err(_) => return fail(&mut out, "Tatkal plan refused"),
            };
            if approve {
                if !rest.iter().any(|a| a == "--confirm") {
                    return fail(&mut out, "tatkal plan approve requires --confirm");
                }
                let what = human_approval::standing::What::tatkal(&session.plan);
                if let Err(code) = standing_yes(&mut out, "tatkal", "TATKAL_HUMAN_ONLY", what) {
                    return code;
                }
                session.plan.approval_hash = Some(session.plan.approval_hash());
                if tatkal::TatkalStore::from_env().save(&session).is_err() {
                    return fail(&mut out, "Tatkal plan could not be stored");
                }
            }
            let mut status = session.status_json();
            status["stored"] = json!(approve);
            status["alternatives"] = json!(session.plan.alternative_cards());
            module_ok(&mut out, "tatkal-plan", status)
        }
        "simulate" => {
            let num = |flag: &str, default: u64| -> Option<u64> {
                match flag_value(rest, flag) {
                    Some(v) => v.parse::<u64>().ok(),
                    None => Some(default),
                }
            };
            let (Some(users), Some(berths), Some(seed)) = (
                num("--users", 1000),
                num("--berths", 180),
                num("--seed", 42),
            ) else {
                return fail(&mut out, "simulate numbers invalid");
            };
            if users == 0 || users > 100_000 || berths == 0 || berths > 100_000 {
                return fail(&mut out, "simulate numbers out of range");
            }
            let (nexus, naive) = tatkal::simulate(users, berths, seed);
            module_ok(
                &mut out,
                "tatkal-simulate",
                json!({
                    "users": users, "berths": berths, "seed": seed,
                    "nexus_policy": serde_json::to_value(&nexus).unwrap_or(Value::Null),
                    "naive_retry_all": serde_json::to_value(&naive).unwrap_or(Value::Null),
                    "berth_guarantee": false, "live_booking": false,
                    "note": "Simulation hai; IRCTC backend locking Nexus nahi badalta",
                }),
            )
        }
        "status" => {
            let Some(plan_id) = flag_value(rest, "--plan-id") else {
                return fail(&mut out, "tatkal status requires --plan-id");
            };
            match tatkal::TatkalStore::from_env().load(plan_id) {
                Ok(session)
                    if !has_standing_yes(&human_approval::standing::What::tatkal(
                        &session.plan,
                    )) =>
                {
                    module_fail(
                        &mut out,
                        "tatkal",
                        "TATKAL_HUMAN_ONLY",
                        "This stored plan carries no approval by the person",
                    )
                }
                Ok(session) => module_ok(&mut out, "tatkal-status", session.status_json()),
                Err(_) => fail(&mut out, "Tatkal plan not found or tampered; fail closed"),
            }
        }
        _ => fail(&mut out, "Usage: nexus tatkal plan|simulate|status"),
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

    // CLI-STRICT-03: subcommand --help/-h help dega, execute nahi;
    // demo-parivar strict arity dispatch (aur har side-effect) se
    // pehle. Platform apna validator khud chalata hai.
    if let Some((_, args)) = subcommand_args(&opts) {
        if help_requested(args) {
            print_help();
            return ExitCode::SUCCESS;
        }
    }
    let strict = match opts.mode {
        Mode::Template => Some(("template", validate_template_args(&opts.template_args))),
        Mode::Tender => Some(("tender", validate_tender_args(&opts.tender_args))),
        Mode::Ide => Some(("ide", validate_ide_args(&opts.ide_args))),
        Mode::Design => Some(("design", validate_design_args(&opts.design_args))),
        Mode::Docgen => Some(("docgen", validate_docgen_args(&opts.docgen_args))),
        Mode::Trade => Some(("trade", validate_trade_args(&opts.trade_args))),
        Mode::ApiSpec => Some(("api-spec", validate_apispec_args(&opts.apispec_args))),
        Mode::Module => Some(("module", validate_module_args(&opts.module_args))),
        Mode::Library => Some(("library", validate_library_args(&opts.library_args))),
        Mode::Trust => Some(("trust", validate_trust_args(&opts.trust_args))),
        Mode::Tatkal => Some(("tatkal", validate_tatkal_args(&opts.tatkal_args))),
        _ => None,
    };
    if let Some((op, Err(msg))) = strict {
        let mut out = io::stdout().lock();
        write_json_line(
            &mut out,
            &make_error_response(None, Some(op), "MALFORMED_INPUT", &msg, None),
        );
        return ExitCode::from(2);
    }

    // BROWSER-CLIENT-01: root par ephemeral browser modes privilege
    // drop karke non-root mein re-exec hote hain (sandbox on);
    // profile/headed root par saaf ROOT_FORBIDDEN refuse.
    let browser_mode = matches!(
        opts.mode,
        Mode::Replay | Mode::Jsonl | Mode::Interactive | Mode::SandboxProbe
    );
    if let privdrop::DropOutcome::Refuse(message) = privdrop::maybe_drop_privileges(
        browser_mode,
        opts.profile.is_some(),
        opts.headed,
        opts.replay_file.as_deref(),
    ) {
        let payload = json!({
            "ok": false,
            "error": make_error_obj(
                "ROOT_FORBIDDEN",
                message,
                Some(json!({
                    "runningAsRoot": true,
                    "cause": "ROOT_FORBIDDEN",
                    "nextStep": {
                        "kind": "rerun_as_non_root",
                        "message": "Run Nexus as a normal non-root user, then retry. Do not add --no-sandbox."
                    }
                })),
            )
        });
        let mut err = io::stderr().lock();
        write_json_line(&mut err, &payload);
        return ExitCode::from(1);
    }

    match opts.mode {
        Mode::Help => match &opts.help_topic {
            Some(topic) => print_help_topic(topic),
            None => {
                print_help();
                ExitCode::SUCCESS
            }
        },
        Mode::Version => {
            println!("{}", version_line());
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
        Mode::Context => run_context_mode(&opts.context_args),
        Mode::Bundle => run_bundle_mode(&opts.bundle_args),
        Mode::ApiSpec => run_apispec_mode(&opts.apispec_args),
        Mode::Pay => run_pay_mode(&opts.pay_args),
        Mode::Secret => run_secret_mode(&opts.secret_args),
        Mode::Trade => {
            if opts.trade_args.first().map(String::as_str) == Some("setup") {
                trade_setup::run_setup_mode(&opts.trade_args[1..])
            } else if opts.trade_args.first().map(String::as_str) == Some("approve") {
                human_approval::command::run_trade_approve(
                    &opts.trade_args[1..],
                    trade_run::decode_for_approval,
                )
            } else if matches!(
                opts.trade_args.first().map(String::as_str),
                Some("live" | "ctl" | "goal")
            ) {
                trade_run::run_cli(&opts.trade_args)
            } else if opts.trade_args.first().map(String::as_str) == Some("live-check") {
                upstox_live::run_self_check_cli(&opts.trade_args[1..])
            } else if opts.trade_args.first().map(String::as_str) == Some("gym") {
                gym::run_gym_mode(&opts.trade_args[1..])
            } else if opts.trade_args.first().map(String::as_str) == Some("feed") {
                feed::run_feed_cli(&opts.trade_args[1..])
            } else if opts.trade_args.first().map(String::as_str) == Some("strategy") {
                if opts.trade_args.get(1).map(String::as_str) == Some("demo")
                    && opts.trade_args.len() == 2
                {
                    strategy::run_strategy_demo()
                } else if opts.trade_args.get(1).map(String::as_str) == Some("journal") {
                    strategy::run_strategy_journal(&opts.trade_args[2..])
                } else {
                    eprintln!(
                        "usage: nexus trade strategy demo|journal <path> status|approve --plan-id <id>|queue|settle|kill"
                    );
                    std::process::ExitCode::from(2)
                }
            } else {
                trade::run_trade_mode(&opts.trade_args)
            }
        }
        Mode::Docgen => docgen::run_docgen_mode(&opts.docgen_args),
        Mode::Template => template::run_template_mode(&opts.template_args),
        Mode::Tender => tender::run_tender_mode(&opts.tender_args),
        Mode::Ide => ide::run_ide_mode(&opts.ide_args),
        Mode::Design => design::run_design_mode(&opts.design_args),
        Mode::Platform => platform::run_platform_mode(&opts.platform_args),
        Mode::Parallel => parallel::run_parallel_mode(&opts.parallel_args),
        Mode::Loop => frontier::run_loop_mode(&opts.loop_args),
        Mode::Defence => defence::run_defence_mode(&opts.defence_args),
        Mode::Decision => decision::run_decision_mode(&opts.decision_args),
        Mode::Approve => human_approval::command::run_approve_mode(&opts.approve_args),
        Mode::Module => run_module_mode(&opts.module_args),
        Mode::Library => run_library_mode(&opts.library_args),
        Mode::Trust => run_trust_mode(&opts.trust_args),
        Mode::Tatkal => run_tatkal_mode(&opts.tatkal_args),
        Mode::Avatar => avatar::run_avatar_mode(&opts.avatar_args),
        Mode::Memory => memory::run_memory_mode(&opts.memory_args),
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
            engine.bundle_origin_pin = opts
                .bundle_origin
                .as_deref()
                .and_then(engine::origin_from_url);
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
                Mode::Jsonl if opts.mcp => {
                    let research_cfg = opts.research.then(|| research_mcp::ResearchConfig {
                        agent: opts.research_agent.clone(),
                    });
                    mcp::run(&mut engine, &term_flag, research_cfg)
                }
                Mode::Jsonl => run_stream_mode(
                    &mut engine,
                    false,
                    opts.compact,
                    opts.terse,
                    opts.avatar_hud,
                    &term_flag,
                ),
                Mode::Interactive => run_stream_mode(
                    &mut engine,
                    true,
                    opts.compact,
                    opts.terse,
                    opts.avatar_hud,
                    &term_flag,
                ),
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
    fn cli_strict_07_flaglike_empty_and_missing_required_fail_closed() {
        // Agent16 table, agent43 integration. Demo outdir cells
        // jaan-bujhkar exact NAHI hain: tender/design/docgen/ide
        // demo ka outdir optional hai (handler default "."), isliye
        // woh rows yahan ok assert hoti hain (parked, REPORT dekho).
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for argv in [
            vec![
                "add",
                "j",
                "--every",
                "1h",
                "--file",
                "r.jsonl",
                "--profile",
                "--watch",
            ],
            vec!["add", "j", "--every", "", "--file", "r.jsonl"],
            vec!["add", "", "--every", "1h", "--file", "r.jsonl"],
            vec!["remove", ""],
            vec!["remove"],
            vec!["add", "j", "--every", "1h"],
            vec!["add", "--every", "1h", "--file", "r.jsonl"],
        ] {
            assert!(
                validate_schedule_args(&a(&argv)).is_err(),
                "schedule {argv:?}"
            );
        }
        for argv in [
            vec![
                "claim",
                "--question",
                "--agent",
                "--agent",
                "a",
                "--scope",
                "https://x.test/",
            ],
            vec!["claim", "--agent", "a"],
            vec!["claim"],
            vec![
                "note",
                "--kind",
                "OBSERVED",
                "--agent",
                "a",
                "--scope",
                "https://x.test/",
                "--citation",
                "https://y.test/",
                "--text",
                "--hash",
            ],
            vec!["search", ""],
            vec!["search"],
            vec!["delta", "--since", "--bogus"],
            vec!["digest", "--budget-bytes", ""],
            vec!["corroborate", "--agent", "a"],
        ] {
            assert!(validate_ledger_args(&a(&argv)).is_err(), "ledger {argv:?}");
        }
        assert!(validate_template_args(&a(&["parse"])).is_err());
        assert!(validate_tender_args(&a(&["fill", "in.json"])).is_err());
        assert!(validate_ide_args(&a(&["spec"])).is_err());
        assert!(validate_ide_args(&a(&["new", "only-one"])).is_err());
        assert!(validate_ide_args(&a(&["new", "spec.json", "out"])).is_ok());
        assert!(validate_ide_args(&a(&["change"])).is_err());
        assert!(validate_docgen_args(&a(&["gen", "docx", "in.json"])).is_err());
        assert!(validate_trade_args(&a(&["journal-submit", "j.journal"])).is_err());
        assert!(validate_trade_args(&a(&["paper", "open", "j.journal"])).is_err());
        assert!(validate_trade_args(&a(&["paper", "submit", "j", "c"])).is_err());
        assert!(validate_trade_args(&a(&["strategy", "journal", "", "status"])).is_err());
        assert!(validate_trade_args(&a(&["strategy", "journal", "j", ""])).is_err());
        // Optional-outdir demo forms ab bhi valid hain.
        assert!(validate_tender_args(&a(&["demo"])).is_ok());
        assert!(validate_design_args(&a(&["demo"])).is_ok());
        assert!(validate_docgen_args(&a(&["demo"])).is_ok());
        // Valid forms pass.
        assert!(validate_schedule_args(&a(&[
            "add", "j", "--every", "1h", "--file", "r.jsonl", "--watch"
        ]))
        .is_ok());
        assert!(
            validate_ledger_args(&a(&["claim", "--agent", "a", "--scope", "https://x.test/"]))
                .is_ok()
        );
        assert!(validate_ledger_args(&a(&["search", "-"])).is_ok());
        assert!(validate_template_args(&a(&["parse", "-"])).is_ok());
    }

    #[test]
    fn cli_strict_07_pay_secret_bundle_flaglike_value_fail_closed() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(validate_pay_args(&a(&[
            "approve",
            "--preview-file",
            "p.json",
            "--hash",
            "--ttl-secs"
        ]))
        .is_err());
        assert!(validate_pay_args(&a(&["status", "--mandate", ""])).is_err());
        assert!(validate_pay_args(&a(&["status", "--mandate", "--bogus"])).is_err());
        assert!(validate_pay_args(&a(&["status", "--mandate", "m1"])).is_ok());
    }

    #[test]
    fn cli_strict_07_top_level_silent_accepts_fail_closed() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for argv in [
            vec!["--compact", "--compact", "--jsonl"],
            vec!["--headed", "--headed", "--jsonl"],
            vec!["--human", "--human", "--jsonl"],
            vec!["--compact", "schedule", "list"],
            vec!["--terse", "pay", "init-key"],
            vec!["--params", "{}", "ledger", "list"],
            vec!["--listen", "--token-file", "t", "bridge"],
            vec!["--token-file", "", "bridge"],
            vec!["--worker", "--jsonl"],
            vec!["--profile", "--bundle", "b1", "--jsonl"],
        ] {
            assert!(parse_args_from(a(&argv)).is_err(), "top {argv:?}");
        }
        assert!(parse_args_from(a(&["--compact", "--jsonl"])).is_ok());
        assert!(parse_args_from(a(&["replay", "r.jsonl", "--params", "{}"])).is_ok());
        // Bridge compact/terse asal feature hai (TERSE-BRIDGE-01).
        assert!(parse_args_from(a(&[
            "--terse",
            "bridge",
            "--profile",
            "p1",
            "--bundle",
            "b1"
        ]))
        .is_ok());
    }

    #[test]
    fn apispec05_spec_flag_replay_only() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(
            parse_args_from(a(&["replay", "r.jsonl", "--spec", "s.json", "--dry-run"])).is_ok()
        );
        // --spec replay ke bahar refuse (replay-only guard pattern).
        assert!(parse_args_from(a(&["--jsonl", "--spec", "s.json"])).is_err());
        assert!(parse_args_from(a(&["replay", "r.jsonl", "--spec"])).is_err());
        assert!(parse_args_from(a(&["replay", "r.jsonl", "--spec", "--dry-run"])).is_err());
        assert!(parse_args_from(a(&[
            "replay", "r.jsonl", "--spec", "s.json", "--spec", "t.json"
        ]))
        .is_err());
    }

    #[test]
    fn apispec07_spec_pubkey_cli_strict() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let pin = "ab".repeat(32);
        // Sahi shape: replay + --spec + --spec-pubkey ek-ek baar.
        let o = parse_args_from(a(&[
            "replay",
            "r.jsonl",
            "--spec",
            "s.json",
            "--spec-pubkey",
            &pin,
            "--dry-run",
        ]))
        .unwrap();
        assert_eq!(o.replay_spec_pubkey.as_deref(), Some(pin.as_str()));
        // Pin bina --spec, duplicate, missing/flaglike value, replay
        // ke bahar — sab refuse (chup-chaap ignore kabhi nahi).
        for argv in [
            vec!["replay", "r.jsonl", "--spec-pubkey", pin.as_str()],
            vec![
                "replay",
                "r.jsonl",
                "--spec",
                "s.json",
                "--spec-pubkey",
                pin.as_str(),
                "--spec-pubkey",
                pin.as_str(),
            ],
            vec!["replay", "r.jsonl", "--spec", "s.json", "--spec-pubkey"],
            vec![
                "replay",
                "r.jsonl",
                "--spec",
                "s.json",
                "--spec-pubkey",
                "--dry-run",
            ],
            vec!["--jsonl", "--spec-pubkey", pin.as_str()],
            vec![
                "replay",
                "r.jsonl",
                "--spec",
                "s.json",
                "--spec-pubke",
                pin.as_str(),
            ],
        ] {
            assert!(parse_args_from(a(&argv)).is_err(), "argv {argv:?}");
        }
        // api-spec validator: gen standalone, sign-key ek baar.
        assert!(validate_apispec_args(&a(&["--gen-sign-key", "k.key"])).is_ok());
        assert!(validate_apispec_args(&a(&["in.json", "--sign-key", "k.key"])).is_ok());
        for bad in [
            validate_apispec_args(&a(&["--gen-sign-key"])),
            validate_apispec_args(&a(&["--gen-sign-key", "k.key", "extra"])),
            validate_apispec_args(&a(&["--gen-sign-key", "a.key", "--gen-sign-key", "b.key"])),
            validate_apispec_args(&a(&["in.json", "--gen-sign-key", "k.key"])),
            validate_apispec_args(&a(&[
                "in.json",
                "--sign-key",
                "a.key",
                "--sign-key",
                "b.key",
            ])),
            validate_apispec_args(&a(&["in.json", "--sign-ke", "k.key"])),
            validate_apispec_args(&a(&["in.json", "--sign-key"])),
        ] {
            assert!(bad.is_err(), "strict hona chahiye tha");
        }
        // Help mein naye flags dikhne chahiye.
        assert!(HELP_TEXT.contains("--gen-sign-key"));
        assert!(HELP_TEXT.contains("--sign-key"));
        assert!(HELP_TEXT.contains("--spec-pubkey"));
    }

    #[test]
    fn apispec08_spec_ttl_cli_strict() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // Sahi shape: ttl akela, aur sign-key ke saath (stamp pehle,
        // sign baad mein -- signature expiry ko bhi bind karta hai).
        assert!(validate_apispec_args(&a(&["in.json", "--spec-ttl-secs", "3600"])).is_ok());
        assert!(validate_apispec_args(&a(&[
            "in.json",
            "--spec-ttl-secs",
            "60",
            "--sign-key",
            "k.key",
        ]))
        .is_ok());
        // 0 / negative / float / non-integer / overflow / duplicate /
        // missing / typo / --gen-sign-key combine: sab refuse.
        for argv in [
            vec!["in.json", "--spec-ttl-secs", "0"],
            vec!["in.json", "--spec-ttl-secs", "-5"],
            vec!["in.json", "--spec-ttl-secs", "1.5"],
            vec!["in.json", "--spec-ttl-secs", "abc"],
            vec!["in.json", "--spec-ttl-secs", "+60"],
            vec!["in.json", "--spec-ttl-secs", "99999999999999999999"],
            vec!["in.json", "--spec-ttl-secs", "60", "--spec-ttl-secs", "120"],
            vec!["in.json", "--spec-ttl-secs"],
            vec!["in.json", "--spec-ttl-sec", "60"],
            vec!["--gen-sign-key", "k.key", "--spec-ttl-secs", "60"],
            vec![
                "in.json",
                "--gen-sign-key",
                "k.key",
                "--spec-ttl-secs",
                "60",
            ],
        ] {
            assert!(
                validate_apispec_args(&a(&argv)).is_err(),
                "argv {argv:?} strict refuse hona chahiye tha"
            );
        }
        assert_eq!(parse_spec_ttl_secs("3600").unwrap(), 3600);
        assert!(parse_spec_ttl_secs("").is_err());
        assert!(HELP_TEXT.contains("--spec-ttl-secs"));
    }

    #[test]
    fn apispec08_expiry_evidence_compact_terse() {
        // Result evidence: compact mein specExpiresAtUnix rehta hai,
        // terse mein sb:1 + se:1 (ss sirf signed par).
        let result = json!({"steps":[],"stepsTotal":3,"stepsCompleted":0,
            "specBound":true,"replaySha256":"a".repeat(64),
            "specSha256":"b".repeat(64),"specExpiresAtUnix":4_600});
        let compacted = compact_replay_result(&result);
        assert_eq!(compacted["specExpiresAtUnix"], json!(4_600));
        let terse = terse_replay_result(&result);
        assert_eq!(terse["sb"], json!(1));
        assert_eq!(terse["se"], json!(1));
        assert!(terse.get("ss").is_none());
        // Bina expiry: se nahi aata (purana behaviour).
        let plain = json!({"steps":[],"stepsTotal":3,"stepsCompleted":0,
            "specBound":true});
        assert!(terse_replay_result(&plain).get("se").is_none());
        assert!(compact_replay_result(&plain)
            .get("specExpiresAtUnix")
            .is_none());
        // Refusal error details: compact mein bhi expiry evidence.
        let err = json!({"code":"APISPEC_INVALID","message":"spec expired",
            "details":{"specBound":false,"stepsExecuted":0,
                       "specExpiresAtUnix":4_600}});
        let compacted_err = compact_error(&err);
        assert_eq!(compacted_err["details"]["specExpiresAtUnix"], json!(4_600));
        assert_eq!(compacted_err["details"]["specBound"], json!(false));
        assert_eq!(compacted_err["details"]["stepsExecuted"], json!(0));
    }

    #[test]
    fn apispec05_replay_spec_binding_files_fail_closed() {
        // Real compiled spec + emitted steps through the file helper
        // run_replay_mode uses before executing anything.
        let input = json!({
            "name":"search","url":"https://example.com/search",
            "discover":{"url":"https://example.com/search","elements":[
                {"ref":"e1","id":"query-input","tag":"input","type":"text","disabled":false},
                {"ref":"e2","id":"age","tag":"input","type":"number","disabled":false}]},
            "flow":[
                {"id":"r1","op":"navigate","url":"https://example.com/search?q={{query}}"},
                {"id":"r2","op":"fill","target":"e1","value":"{{query}}"},
                {"id":"r3","op":"fill","target":"#age","value":"{{age}}"}]});
        let spec = apispec::compile(&input).unwrap();
        let steps = spec["replay"].as_array().unwrap().clone();
        let dir = std::env::temp_dir().join(format!("nexus-apispec05-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let spec_path = dir.join("spec.json");
        let write_spec = |v: &Value| {
            std::fs::write(&spec_path, serde_json::to_string(v).unwrap()).unwrap();
            spec_path.to_str().unwrap().to_string()
        };
        let good = json!({"query":"x","age":42});
        // Legit binding, with and without params.
        let p = write_spec(&spec);
        let binding =
            verify_replay_spec_binding(&p, &steps, Some(&good), None, true, None).unwrap();
        assert_eq!(
            binding.replay_sha256,
            spec["replaySha256"].as_str().unwrap()
        );
        assert_eq!(binding.spec_sha256, spec["specSha256"].as_str().unwrap());
        assert_eq!(binding.signer_pubkey, None);
        // APISPEC-06: field tamper (steps untouched) refuses at the
        // file boundary too; unknown field and old spec likewise.
        let mut widened = spec.clone();
        widened["origins"] = json!(["https://example.com", "https://evil.example"]);
        let p = write_spec(&widened);
        let (_, msg, _) =
            verify_replay_spec_binding(&p, &steps, None, None, true, None).unwrap_err();
        assert!(msg.contains("specSha256"), "{msg}");
        let mut unknown = spec.clone();
        unknown["backdoor"] = json!(true);
        let p = write_spec(&unknown);
        assert!(verify_replay_spec_binding(&p, &steps, None, None, true, None).is_err());
        let mut old06 = spec.clone();
        old06.as_object_mut().unwrap().remove("specSha256");
        let p = write_spec(&old06);
        let (_, msg, _) =
            verify_replay_spec_binding(&p, &steps, None, None, true, None).unwrap_err();
        assert!(msg.contains("recompile"), "{msg}");
        let p = write_spec(&spec);
        assert!(verify_replay_spec_binding(&p, &steps, None, None, true, None).is_ok());
        // Bad params refuse even though steps are bound.
        let bad = json!({"query":"x","age":"nope"});
        assert!(verify_replay_spec_binding(&p, &steps, Some(&bad), None, true, None).is_err());
        // Tampered / extra replay steps refuse.
        let mut tampered = steps.clone();
        tampered[1]["value"] = json!("evil");
        assert!(verify_replay_spec_binding(&p, &tampered, None, None, true, None).is_err());
        let mut extra = steps.clone();
        extra.push(json!({"id":"rx","op":"discover"}));
        assert!(verify_replay_spec_binding(&p, &extra, None, None, true, None).is_err());
        // Tampered spec and old spec (no hash) refuse.
        let mut bad_spec = spec.clone();
        bad_spec["replay"][1]["value"] = json!("evil");
        let p = write_spec(&bad_spec);
        assert!(verify_replay_spec_binding(&p, &steps, None, None, true, None).is_err());
        let mut old_spec = spec.clone();
        old_spec.as_object_mut().unwrap().remove("replaySha256");
        let p = write_spec(&old_spec);
        let (_, msg, _) =
            verify_replay_spec_binding(&p, &steps, None, None, true, None).unwrap_err();
        assert!(msg.contains("recompile"), "{msg}");
        // api-spec output envelope ({result: spec}) also binds.
        let p = write_spec(&json!({"ok":true,"op":"api-spec","result":spec}));
        assert!(verify_replay_spec_binding(&p, &steps, Some(&good), None, true, None).is_ok());
        // Malformed spec JSON and missing spec file refuse.
        std::fs::write(&spec_path, "{not json").unwrap();
        assert!(verify_replay_spec_binding(
            spec_path.to_str().unwrap(),
            &steps,
            None,
            None,
            true,
            None
        )
        .is_err());
        assert!(verify_replay_spec_binding(
            "/nonexistent/spec.json",
            &steps,
            None,
            None,
            true,
            None
        )
        .is_err());
        let _ = std::fs::remove_dir_all(&dir);
        // Binding evidence survives compact; terse keeps sb:1.
        let result = json!({"steps":[],"stepsTotal":3,"stepsCompleted":0,
            "specBound":true,"replaySha256":spec["replaySha256"],
            "specSha256":spec["specSha256"],"specSigned":true,
            "signerPubkey":"ab".repeat(32)});
        let compacted = compact_replay_result(&result);
        assert_eq!(compacted["specBound"], json!(true));
        assert_eq!(compacted["replaySha256"], spec["replaySha256"]);
        assert_eq!(compacted["specSha256"], spec["specSha256"]);
        assert_eq!(compacted["specSigned"], json!(true));
        assert_eq!(compacted["signerPubkey"], json!("ab".repeat(32)));
        assert_eq!(terse_replay_result(&result)["sb"], json!(1));
        assert_eq!(terse_replay_result(&result)["ss"], json!(1));
    }

    #[test]
    fn help_topic_parses_and_never_executes() {
        // Agent40: nexus help [topic]; --help purana HELP_TEXT.
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let o = parse_args_from(a(&["help"])).unwrap();
        assert_eq!(o.mode, Mode::Help);
        assert_eq!(o.help_topic.as_deref(), Some("root"));
        let o = parse_args_from(a(&["help", "install"])).unwrap();
        assert_eq!(o.help_topic.as_deref(), Some("install"));
        assert!(termux::render_help("install").is_ok());
        assert!(termux::render_help("bogus-topic").is_err());
        assert!(parse_args_from(a(&["help", "a", "b"])).is_err());
        assert!(parse_args_from(a(&["help", "--bogus"])).is_err());
        let o = parse_args_from(a(&["--help"])).unwrap();
        assert_eq!(o.help_topic, None);
    }

    #[test]
    fn ledger_numeric_options_fail_closed() {
        // Fail-open defect: `ledger delta --since abc` since=0 le
        // leta tha. Diya gaya galat number = error; option diya
        // hi nahi toh documented default chalega.
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            ledger_opt_u64(&args(&["delta", "--since", "abc"]), "--since", 0),
            Err(())
        );
        assert_eq!(
            ledger_opt_u64(&args(&["delta", "--since", "-1"]), "--since", 0),
            Err(())
        );
        assert_eq!(
            ledger_opt_u64(&args(&["delta", "--since"]), "--since", 0),
            Err(())
        );
        assert_eq!(
            ledger_opt_u64(&args(&["delta", "--since", "7"]), "--since", 0),
            Ok(7)
        );
        assert_eq!(ledger_opt_u64(&args(&["delta"]), "--since", 0), Ok(0));
    }

    #[test]
    fn subcommand_trailing_and_unknown_args_fail_closed() {
        // CLI-STRICT-01: `schedule list extra`, `ledger list
        // extra`, `trade demo extra` chup-chaap chal jaate the —
        // typo wala flag/arg ignore hokar galat kaam ho sakta tha
        // (run-due extra ke saath jobs fire kar deta tha).
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // schedule: exact arity per subcommand
        assert!(validate_schedule_args(&a(&["list"])).is_ok());
        assert!(validate_schedule_args(&a(&["list", "extra"])).is_err());
        assert!(validate_schedule_args(&a(&["run-due", "--force"])).is_err());
        assert!(validate_schedule_args(&a(&["remove", "job1"])).is_ok());
        assert!(validate_schedule_args(&a(&["remove", "job1", "job2"])).is_err());
        assert!(validate_schedule_args(&a(&[
            "add", "j", "--every", "1h", "--file", "r.jsonl", "--watch"
        ]))
        .is_ok());
        assert!(validate_schedule_args(&a(&[
            "add", "j", "--every", "1h", "--every", "2h", "--file", "r.jsonl"
        ]))
        .is_err());
        assert!(validate_schedule_args(&a(&["add", "j", "--bogus", "x"])).is_err());
        assert!(validate_schedule_args(&a(&["add", "j", "--every"])).is_err());
        // ledger: unknown flag / trailing positional / duplicate
        assert!(validate_ledger_args(&a(&["list"])).is_ok());
        assert!(validate_ledger_args(&a(&["list", "extra"])).is_err());
        assert!(validate_ledger_args(&a(&["delta", "--since", "3"])).is_ok());
        assert!(validate_ledger_args(&a(&["delta", "--sinec", "3"])).is_err());
        assert!(validate_ledger_args(&a(&[
            "claim",
            "--agent",
            "a",
            "--scope",
            "https://x.test/",
            "--agent",
            "b"
        ]))
        .is_err());
        assert!(validate_ledger_args(&a(&["search", "query"])).is_ok());
        assert!(validate_ledger_args(&a(&["search", "q1", "q2"])).is_err());
        assert!(validate_ledger_args(&a(&["digest", "--budget-bytes", "10", "x"])).is_err());
        // generic core: value flag needs a value, bool flag no dup
        assert!(validate_flag_args(&a(&["--x"]), &["--x"], &[], 0).is_err());
        assert!(validate_flag_args(&a(&["--w", "--w"]), &[], &["--w"], 0).is_err());
        assert!(validate_flag_args(&a(&["pos"]), &[], &[], 1).is_ok());
    }

    #[test]
    fn pay_args_strict_and_ttl_never_silently_defaults() {
        // CLI-STRICT-02: pay money mode hai — typo wala
        // --ttl-sec ignore hokar mandate 300s default par sign
        // ho jaata tha, duplicate --hash mein pehla chup-chaap
        // jeet jaata tha, init-key extra ke saath key bana deta
        // tha. Sab fail-closed, value kabhi echo nahi.
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(validate_pay_args(&a(&["init-key"])).is_ok());
        assert!(validate_pay_args(&a(&["init-key", "extra"])).is_err());
        assert!(validate_pay_args(&a(&[
            "approve",
            "--preview-file",
            "p.json",
            "--hash",
            "abc",
            "--ttl-secs",
            "30"
        ]))
        .is_ok());
        assert!(validate_pay_args(&a(&[
            "approve",
            "--preview-file",
            "p.json",
            "--hash",
            "abc",
            "--ttl-sec",
            "30"
        ]))
        .is_err());
        assert!(validate_pay_args(&a(&[
            "approve",
            "--preview-file",
            "p.json",
            "--hash",
            "abc",
            "--hash",
            "def"
        ]))
        .is_err());
        assert!(validate_pay_args(&a(&["approve", "--preview-file", "p.json", "--hash"])).is_err());
        assert!(validate_pay_args(&a(&["status", "--mandate", "m1"])).is_ok());
        assert!(validate_pay_args(&a(&["status", "--mandate", "m1", "extra"])).is_err());
        assert!(validate_pay_args(&a(&["release", "--mandate", "m1", "--evidence", "e"])).is_ok());
        assert!(validate_pay_args(&a(&["release", "--mandate", "m1", "--evidnce", "e"])).is_err());
        // Unknown subcommand: existing usage error hi rahega.
        assert!(validate_pay_args(&a(&["bogus"])).is_ok());
        // Stray positional ki value error mein kabhi nahi.
        let err = validate_pay_args(&a(&["status", "s3cr3t-value"])).unwrap_err();
        assert!(!err.message.contains("s3cr3t-value"), "{}", err.message);
        // ttl: absent = 300 default (documented), present par
        // garbage/range-bahar = error, silent default kabhi nahi.
        assert_eq!(parse_pay_ttl(None), Ok(300));
        assert_eq!(parse_pay_ttl(Some("30")), Ok(30));
        assert_eq!(parse_pay_ttl(Some("3600")), Ok(3600));
        assert!(parse_pay_ttl(Some("abc")).is_err());
        assert!(parse_pay_ttl(Some("29")).is_err());
        assert!(parse_pay_ttl(Some("3601")).is_err());
        assert!(parse_pay_ttl(Some("-30")).is_err());
        assert!(parse_pay_ttl(Some("")).is_err());
    }

    #[test]
    fn demo_family_args_strict_and_help_never_executes() {
        // CLI-STRICT-03 (A20): ye 13 commands unknown/trailing/
        // empty arg par rc0 se chal jaate the (platform demo/
        // lessons pehle band ho chuke the); --help bhi execute
        // ya error karta tha. Ab arity dispatch se pehle, help
        // har subcommand par sirf help.
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // Legit roop chalein.
        assert!(validate_template_args(&a(&["demo"])).is_ok());
        assert!(validate_template_args(&a(&["demo", "--out-dir", "out"])).is_ok());
        assert!(validate_template_args(&a(&["parse", "f.pptx"])).is_ok());
        assert!(validate_tender_args(&a(&["demo", "out"])).is_ok());
        assert!(validate_tender_args(&a(&["fill", "in.json", "out.docx"])).is_ok());
        assert!(validate_tender_args(&a(&[
            "scan-image",
            "f.png",
            "s.json",
            "--lang",
            "eng+hin",
            "--docx",
            "o.docx"
        ]))
        .is_ok());
        assert!(validate_ide_args(&a(&["spec", "rust-cli"])).is_ok());
        assert!(validate_ide_args(&a(&["new", "rust-cli", "spec.json", "out"])).is_ok());
        assert!(validate_ide_args(&a(&["new", "spec.json", "out"])).is_ok());
        assert!(validate_ide_args(&a(&["change", "dir", "--add-field", "n:text"])).is_ok());
        assert!(validate_ide_args(&a(&["demo", "rust-cli", "out"])).is_ok());
        assert!(validate_design_args(&a(&["demo", "out"])).is_ok());
        assert!(validate_design_args(&a(&["rules"])).is_ok());
        assert!(validate_docgen_args(&a(&["demo", "out"])).is_ok());
        assert!(validate_docgen_args(&a(&["gen", "docx", "in.json", "out.docx"])).is_ok());
        assert!(validate_docgen_args(&a(&["bench"])).is_ok());
        assert!(validate_trade_args(&a(&["paper", "demo"])).is_ok());
        assert!(validate_trade_args(&a(&["gym", "manual"])).is_ok());
        assert!(validate_trade_args(&a(&["gym", "curriculum"])).is_ok());
        assert!(validate_trade_args(&a(&["journal-submit", "j.journal", "v.json"])).is_ok());
        assert!(validate_trade_args(&a(&["journal-recover", "j.journal", "v.json"])).is_ok());
        // Unknown / trailing / empty: sab band, value echo kabhi nahi.
        for bad in [
            validate_template_args(&a(&["demo", "--bogus"])),
            validate_template_args(&a(&["demo", "--bogus=s3cr3t-value"])),
            validate_template_args(&a(&["demo", "extra"])),
            validate_template_args(&a(&["demo", ""])),
            validate_template_args(&a(&["demo", "--out-dir"])),
            validate_template_args(&a(&["demo", "--out-dir", ""])),
            validate_template_args(&a(&["demo", "--out-dir", "--bogus"])),
            validate_template_args(&a(&["demo", "--out-dir", "a", "--out-dir", "b"])),
            validate_tender_args(&a(&["demo", "out", "extra"])),
            validate_tender_args(&a(&["demo", "--bogus"])),
            validate_ide_args(&a(&["spec", "rust-cli", "extra"])),
            validate_ide_args(&a(&["spec", "--bogus"])),
            validate_design_args(&a(&["demo", "out", "extra"])),
            validate_design_args(&a(&["rules", "--bogus"])),
            validate_design_args(&a(&["rules", ""])),
            validate_docgen_args(&a(&["demo", "out", "--bogus"])),
            validate_docgen_args(&a(&["gen", "docx", "in.json", "out.docx", "extra"])),
            validate_docgen_args(&a(&["bench", "extra"])),
            validate_trade_args(&a(&["paper", "demo", "--bogus"])),
            validate_trade_args(&a(&["gym", "manual", "extra"])),
            validate_trade_args(&a(&["gym", "curriculum", ""])),
            validate_trade_args(&a(&["journal-submit", "j.journal", "v.json", "extra"])),
            validate_trade_args(&a(&["journal-recover", "j.journal", "v.json", "--bogus"])),
        ] {
            let err = bad.unwrap_err();
            assert!(!err.contains("s3cr3t-value"), "{err}");
        }
        // CLI-STRICT-05: trade fall-through cells bhi strict —
        // valid shapes pehle jaise, extra/duplicate/conflict band.
        assert!(validate_trade_args(&a(&["demo"])).is_ok());
        assert!(validate_trade_args(&a(&["gym", "scenarios", "42"])).is_ok());
        assert!(validate_trade_args(&a(&["gym", "scenarios"])).is_ok());
        assert!(validate_trade_args(&a(&["gym", "demo", "42"])).is_ok());
        assert!(validate_trade_args(&a(&[
            "gym",
            "start",
            "sudden-crash",
            "42",
            "s.json",
            "3",
            "h.gym-history.jsonl",
            "--force"
        ]))
        .is_ok());
        assert!(validate_trade_args(&a(&["gym", "step", "s.json", "{}"])).is_ok());
        assert!(validate_trade_args(&a(&["gym", "history", "h.gym-history.jsonl"])).is_ok());
        assert!(validate_trade_args(&a(&["paper", "open", "j.paper.journal", "c.json"])).is_ok());
        assert!(validate_trade_args(&a(&[
            "paper",
            "submit",
            "j.paper.journal",
            "c.json",
            "o.json"
        ]))
        .is_ok());
        assert!(validate_trade_args(&a(&["feed", "brokers"])).is_ok());
        assert!(validate_trade_args(&a(&["feed", "demo", "--broker", "mock"])).is_ok());
        assert!(validate_trade_args(&a(&["feed", "demo", "--config", "{}"])).is_ok());
        assert!(validate_trade_args(&a(&[
            "strategy",
            "journal",
            "s.strategy.paper.journal",
            "approve",
            "--plan-id",
            "abc"
        ]))
        .is_ok());
        assert!(validate_trade_args(&a(&[
            "strategy",
            "journal",
            "s.strategy.paper.journal",
            "kill"
        ]))
        .is_ok());
        assert!(validate_trade_args(&a(&[
            "setup",
            "--amount",
            "100",
            "--broker",
            "mock",
            "--approve"
        ]))
        .is_ok());
        for bad in [
            validate_trade_args(&a(&["gym", "scenarios", "42", "extra"])),
            validate_trade_args(&a(&["gym", "demo", "42", "--bogus"])),
            validate_trade_args(&a(&[
                "gym",
                "start",
                "sudden-crash",
                "42",
                "s.json",
                "--force",
                "--force",
            ])),
            validate_trade_args(&a(&[
                "gym",
                "start",
                "sudden-crash",
                "42",
                "s.json",
                "3",
                "h.gym-history.jsonl",
                "extra",
            ])),
            validate_trade_args(&a(&["gym", "step", "s.json", "{}", "extra"])),
            validate_trade_args(&a(&["gym", "history", "h.gym-history.jsonl", "extra"])),
            validate_trade_args(&a(&["paper", "kill", "j.paper.journal", "c.json", "extra"])),
            validate_trade_args(&a(&[
                "paper",
                "submit",
                "j.paper.journal",
                "c.json",
                "o.json",
                "--bogus",
            ])),
            validate_trade_args(&a(&["feed", "brokers", "extra"])),
            validate_trade_args(&a(&[
                "feed", "demo", "--broker", "mock", "--broker", "dhan",
            ])),
            validate_trade_args(&a(&["feed", "demo", "--broker", "mock", "--config", "{}"])),
            validate_trade_args(&a(&["feed", "demo", "--broker"])),
            validate_trade_args(&a(&[
                "strategy",
                "journal",
                "s.strategy.paper.journal",
                "status",
                "--plan-id",
                "abc",
            ])),
            validate_trade_args(&a(&[
                "strategy",
                "journal",
                "s.strategy.paper.journal",
                "approve",
                "--plan-id",
                "a",
                "--plan-id",
                "b",
            ])),
            validate_trade_args(&a(&[
                "setup",
                "--amount",
                "100",
                "--broker",
                "mock",
                "--journal",
                "--approve",
            ])),
        ] {
            assert!(bad.is_err(), "strict hona chahiye tha");
        }
        // Help: subcommand args mein kahin bhi ho, pehchana jaaye;
        // bina help ke nahi.
        assert!(help_requested(&a(&["list", "--help"])));
        assert!(help_requested(&a(&["demo", "-h"])));
        assert!(help_requested(&a(&["--help"])));
        assert!(!help_requested(&a(&["list"])));
        assert!(!help_requested(&a(&["note", "--text", "help"])));
        // Root par bridge options ke saath --help help hi dega,
        // profile/bundle validation se nahi rukega.
        let opts = parse_args_from(a(&[
            "bridge",
            "--profile",
            "p1",
            "--bundle",
            "b1",
            "--help",
        ]))
        .unwrap();
        assert_eq!(opts.mode, Mode::Help);
        let opts = parse_args_from(a(&["bridge", "--help"])).unwrap();
        assert_eq!(opts.mode, Mode::Help);
    }

    #[test]
    fn cli_strict_06_apispec_args() {
        // Lane 11 finding: api-spec ekmatra subcommand bina
        // validator ke tha — typo flag (--emit-replayy) chup-chaap
        // ignore hokar ok:true rc0 deta tha, replay file banti hi
        // nahi thi. Ab unknown/duplicate/extra/missing-value band.
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(validate_apispec_args(&a(&["in.json"])).is_ok());
        assert!(validate_apispec_args(&a(&["in.json", "--emit-replay", "out.jsonl"])).is_ok());
        assert!(validate_apispec_args(&a(&["in.json", "--check-params", "{}"])).is_ok());
        assert!(validate_apispec_args(&a(&[
            "in.json",
            "--emit-replay",
            "out.jsonl",
            "--check-params",
            "{}"
        ]))
        .is_ok());
        for bad in [
            validate_apispec_args(&a(&[])),
            validate_apispec_args(&a(&["in.json", "--bogus"])),
            validate_apispec_args(&a(&["in.json", "--emit-replayy", "out.jsonl"])),
            validate_apispec_args(&a(&["in.json", "--check-param", "{}"])),
            validate_apispec_args(&a(&["in.json", "extra.json"])),
            validate_apispec_args(&a(&["in.json", "--emit-replay"])),
            validate_apispec_args(&a(&["in.json", "--check-params"])),
            validate_apispec_args(&a(&[
                "in.json",
                "--emit-replay",
                "a.jsonl",
                "--emit-replay",
                "b.jsonl",
            ])),
            validate_apispec_args(&a(&["in.json", "--emit-replay", "--check-params", "{}"])),
            validate_apispec_args(&a(&[""])),
        ] {
            assert!(bad.is_err(), "strict hona chahiye tha");
        }
    }

    #[test]
    fn replay_partial_failure_is_not_ok() {
        // REPLAY-HONEST-01: stopOnFailure=false ka matlab hai "aage
        // badho", "failure chhupa do" nahi. Pehle koi bhi step fail
        // ho, top-level ok:true milta tha — scheduler/model use
        // success samajh leta tha.
        let term = AtomicBool::new(false);
        let params = Map::new();
        // Runtime failure step (bogus op aur galat URL ab
        // REPLAY-PREFLIGHT-01/02 mein pehle hi ruk jaate hain;
        // partial failure ke liye shape-valid lekin state par
        // fail hone wala step chahiye — spend bina bundle).
        let steps = vec![
            json!({"op": "ping"}),
            json!({"op": "spend", "amountMinor": 5, "currency": "INR", "spendId": "s-1"}),
            json!({"op": "ping"}),
        ];
        let mut engine = engine::Engine::new();
        let res = execute_replay(&mut engine, None, &steps, &params, false, None, &term);
        assert_eq!(res["ok"], json!(false), "partial failure ok nahi: {res}");
        assert_eq!(res["error"]["code"], json!("REPLAY_STEP_FAILURES"));
        assert_eq!(res["error"]["details"]["failedSteps"], json!([2]), "{res}");
        assert_eq!(res["result"]["stepsTotal"], json!(3));
        assert_eq!(res["result"]["stepsSucceeded"], json!(2));
        assert_eq!(res["result"]["stepsFailed"], json!(1));
        assert_eq!(res["result"]["steps"].as_array().unwrap().len(), 3);

        // Engine-side replay (op_replay) par bhi wahi niyam.
        let res2 = engine.execute(&json!({
            "op": "replay",
            "stopOnFailure": false,
            "steps": [{"op": "ping"}, {"op": "spend", "amountMinor": 5, "currency": "INR", "spendId": "s-1"}]
        }));
        assert_eq!(res2["ok"], json!(false), "engine replay: {res2}");
        assert_eq!(res2["error"]["code"], json!("REPLAY_STEP_FAILURES"));
        assert_eq!(res2["error"]["details"]["stepsFailed"], json!(1));
        assert_eq!(res2["error"]["details"]["failedSteps"], json!([2]));

        // Sab pass toh ok:true hi rahega.
        let ok_steps = vec![json!({"op": "ping"}), json!({"op": "ping"})];
        let res3 = execute_replay(&mut engine, None, &ok_steps, &params, false, None, &term);
        assert_eq!(res3["ok"], json!(true), "{res3}");
        assert_eq!(res3["result"]["stepsFailed"], json!(0));
        assert_eq!(res3["result"]["stepsSucceeded"], json!(2));
    }

    #[test]
    fn replay_preflight_rejects_before_any_step_executes() {
        // REPLAY-PREFLIGHT-01: spec galat hai toh pehla step bhi nahi
        // chalega. Pehle ping (side-effect witness: latency sample)
        // chal jaata tha, phir bogus op fail hota tha.
        let term = AtomicBool::new(false);
        let params = Map::new();
        let steps = vec![
            json!({"op": "ping"}),
            json!({"op": "bogus-op-xyz"}),
            json!({"op": "replay", "steps": []}),
            json!({"op": "exit"}),
            json!({"op": "ping", "path": "browser"}),
            json!({"op": "ping", "timeoutMs": "soon"}),
            json!({"op": "navigate", "url": "{{missing}}"}),
            json!("not-an-object"),
        ];
        let mut engine = engine::Engine::new();
        // stopOnFailure=false par bhi preflight poora spec rokega.
        let res = execute_replay(&mut engine, None, &steps, &params, false, None, &term);
        assert_eq!(res["ok"], json!(false), "{res}");
        assert_eq!(
            res["error"]["code"],
            json!("REPLAY_PREFLIGHT_FAILED"),
            "{res}"
        );
        let d = &res["error"]["details"];
        assert_eq!(d["stepsExecuted"], json!(0), "{res}");
        let invalid: Vec<i64> = d["invalidSteps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["step"].as_i64().unwrap())
            .collect();
        assert_eq!(invalid, vec![2, 3, 4, 5, 6, 7, 8], "{res}");
        // Witness: ping kabhi execute hi nahi hua — latency mein
        // koi ping sample nahi hona chahiye.
        let lat = engine.execute(&json!({"op": "latency"}));
        let ops = lat["result"]["ops"].as_array().cloned().unwrap_or_default();
        assert!(
            ops.iter().all(|o| o["op"] != json!("ping")),
            "preflight ke baad bhi ping chala: {lat}"
        );

        // Engine-side replay par bhi wahi niyam.
        let res2 = engine.execute(&json!({
            "op": "replay",
            "stopOnFailure": false,
            "steps": [{"op": "ping"}, {"op": "bogus-op-xyz"}]
        }));
        assert_eq!(res2["ok"], json!(false), "{res2}");
        assert_eq!(
            res2["error"]["code"],
            json!("REPLAY_PREFLIGHT_FAILED"),
            "{res2}"
        );
        assert_eq!(res2["error"]["details"]["stepsExecuted"], json!(0));

        // Valid spec (aliases samet) preflight se nikal kar chale.
        let ok_steps = vec![json!({"op": "ping"}), json!({"op": " PING "})];
        let res3 = execute_replay(&mut engine, None, &ok_steps, &params, true, None, &term);
        assert_eq!(res3["ok"], json!(true), "{res3}");
    }

    #[test]
    fn replay_preflight_rejects_missing_per_op_fields() {
        // REPLAY-PREFLIGHT-02: per-op required fields bhi spec
        // stage par pakde jaayein. Pehle [ping, click-bina-target]
        // mein ping chal jaata tha, click runtime par fail hota
        // tha — aadha kaam spec ki galti par.
        let term = AtomicBool::new(false);
        let params = Map::new();
        let steps = vec![
            json!({"op": "ping"}),
            json!({"op": "navigate"}),
            json!({"op": "navigate", "url": "  "}),
            json!({"op": "click"}),
            json!({"op": "click", "target": ""}),
            json!({"op": "fill", "target": "#a"}),
            json!({"op": "fill", "target": "#a", "value": "x", "secretRef": "s1"}),
            json!({"op": "press"}),
            json!({"op": "extract"}),
            json!({"op": "assert", "target": "#a"}),
            json!({"op": "wait", "event": "bogus-event"}),
            json!({"op": "wait", "event": "selector"}),
            json!({"op": "wait", "event": "text"}),
            json!({"op": "spend", "amountMinor": 5}),
            json!({"op": "api", "contract": "nope"}),
            json!({"op": "pay_preview", "amountSelector": "#a"}),
            json!({"op": "pay"}),
            json!({"op": "pay_status"}),
            json!({"op": "pay_reconcile", "mandateId": ""}),
        ];
        let mut engine = engine::Engine::new();
        let res = execute_replay(&mut engine, None, &steps, &params, false, None, &term);
        assert_eq!(res["ok"], json!(false), "{res}");
        assert_eq!(
            res["error"]["code"],
            json!("REPLAY_PREFLIGHT_FAILED"),
            "{res}"
        );
        let d = &res["error"]["details"];
        assert_eq!(d["stepsExecuted"], json!(0), "{res}");
        let invalid: Vec<i64> = d["invalidSteps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["step"].as_i64().unwrap())
            .collect();
        assert_eq!(
            invalid,
            (2..=steps.len() as i64).collect::<Vec<_>>(),
            "{res}"
        );
        // Witness: ping execute nahi hua.
        let lat = engine.execute(&json!({"op": "latency"}));
        let ops = lat["result"]["ops"].as_array().cloned().unwrap_or_default();
        assert!(
            ops.iter().all(|o| o["op"] != json!("ping")),
            "preflight ke baad bhi ping chala: {lat}"
        );

        // Sahi shape wale steps preflight se niklein — runtime
        // failure (page/bundle) preflight ka kaam nahi hai.
        for good in [
            json!({"op": "navigate", "url": "https://example.com/"}),
            json!({"op": "click", "target": "#go"}),
            json!({"op": "click", "ref": "e3"}),
            json!({"op": "fill", "selector": "#a", "value": ""}),
            json!({"op": "fill", "target": {"role": "textbox"}, "secretRef": "s1"}),
            json!({"op": "press", "key": "Enter"}),
            json!({"op": "extract", "target": "#a", "mode": "text"}),
            json!({"op": "assert", "target": "#a", "visible": true}),
            json!({"op": "wait", "event": "load"}),
            json!({"op": "wait", "event": "text", "text": "Done"}),
            json!({"op": "spend", "amountMinor": 5, "currency": "INR", "spendId": "s-1"}),
            json!({"op": "api", "contract": "fixture.health"}),
            json!({"op": "pay_status", "mandateId": "m-1"}),
            json!({"op": "ping"}),
            json!({"op": "discover"}),
            json!({"op": "observe"}),
            json!({"op": "reset"}),
            json!({"op": "latency"}),
        ] {
            assert_eq!(
                engine::validate_replay_step(&good),
                None,
                "valid step preflight mein atka: {good}"
            );
        }
    }

    #[test]
    fn replay_idempotency_key_blocks_duplicate_execution() {
        // REPLAY-IDEMP-01: same key dobara = effect dobara nahi.
        // Pehle key chup-chaap ignore hoti thi, dono replay chal
        // jaate the (RED probe purane binary par).
        let dir =
            std::env::temp_dir().join(format!("nexus-replay-idemp-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let term = AtomicBool::new(false);
        let mut engine = engine::Engine::new();
        engine.replay_journal_dir = dir.clone();
        let cmd = json!({
            "op": "replay", "idempotencyKey": "order-1",
            "steps": [{"op": "ping"}]
        });
        let first = execute_command(&mut engine, &cmd, &term);
        assert_eq!(first["ok"], json!(true), "{first}");
        // Naya Engine (restart) bhi duplicate rokega — claim disk par hai.
        let mut engine2 = engine::Engine::new();
        engine2.replay_journal_dir = dir.clone();
        let dup = execute_command(&mut engine2, &cmd, &term);
        assert_eq!(dup["ok"], json!(false), "{dup}");
        assert_eq!(dup["error"]["code"], json!("REPLAY_DUPLICATE"), "{dup}");
        assert_eq!(dup["error"]["details"]["priorOutcome"], json!("succeeded"));
        assert_eq!(dup["error"]["details"]["stepsExecuted"], json!(0));
        // Witness: engine2 mein ping kabhi chala hi nahi.
        let lat = engine2.execute(&json!({"op": "latency"}));
        let ops = lat["result"]["ops"].as_array().cloned().unwrap_or_default();
        assert!(ops.iter().all(|o| o["op"] != json!("ping")), "{lat}");
        // Wahi key, alag spec = conflict, zero steps.
        let conflict = execute_command(
            &mut engine2,
            &json!({"op": "replay", "idempotencyKey": "order-1",
                    "steps": [{"op": "ping"}, {"op": "ping"}]}),
            &term,
        );
        assert_eq!(
            conflict["error"]["code"],
            json!("REPLAY_IDEMPOTENCY_CONFLICT"),
            "{conflict}"
        );
        // Engine-side op_replay bhi wahi journal maanta hai.
        let dup2 = engine2.execute(&cmd);
        assert_eq!(dup2["error"]["code"], json!("REPLAY_DUPLICATE"), "{dup2}");
        // Galat key shape = MALFORMED, zero steps; bina key purana
        // behaviour (har baar chale) barkarar.
        for bad in [json!(42), json!(""), json!("has space")] {
            let r = execute_command(
                &mut engine2,
                &json!({"op": "replay", "idempotencyKey": bad,
                        "steps": [{"op": "ping"}]}),
                &term,
            );
            assert_eq!(r["error"]["code"], json!("MALFORMED_INPUT"), "{r}");
        }
        let no_key = json!({"op": "replay", "steps": [{"op": "ping"}]});
        assert_eq!(
            execute_command(&mut engine2, &no_key, &term)["ok"],
            json!(true)
        );
        assert_eq!(
            execute_command(&mut engine2, &no_key, &term)["ok"],
            json!(true)
        );
        // Crash-mid-replay: started record par duplicate
        // started_or_unknown ke saath rukega, blind re-run nahi.
        let steps = vec![json!({"op": "ping"})];
        let fp = replay_journal::fingerprint(&steps, true);
        match replay_journal::claim(&dir, "crash-1", &fp) {
            replay_journal::Claim::Fresh(_h) => {}
            _ => panic!("fresh claim expected"),
        }
        let after_crash = execute_command(
            &mut engine2,
            &json!({"op": "replay", "idempotencyKey": "crash-1",
                    "steps": [{"op": "ping"}]}),
            &term,
        );
        assert_eq!(
            after_crash["error"]["details"]["priorOutcome"],
            json!("started_or_unknown"),
            "{after_crash}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replay_guard_wiring_refuses_unkeyed_effect_and_duplicate() {
        // REPLAY-GUARD-01 wiring: effect step bina key ke preflight
        // refuse (0 executed); key ke saath chala replay dobara
        // bhejne par ALREADY_EXECUTED refuse, dono entry points par.
        let dir = std::env::temp_dir().join(format!(
            "nexus-replay-guard-wiring-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let term = AtomicBool::new(false);
        let mut engine = engine::Engine::new();
        engine.replay_journal_dir = dir.clone();
        let unkeyed = execute_command(
            &mut engine,
            &json!({"op": "replay", "strict": true, "steps": [
                {"op": "ping"},
                {"op": "click", "target": "#buy"}
            ]}),
            &term,
        );
        assert_eq!(unkeyed["ok"], json!(false), "{unkeyed}");
        assert_eq!(unkeyed["error"]["code"], json!("REPLAY_PREFLIGHT_REFUSED"));
        assert_eq!(unkeyed["error"]["details"]["stepsExecuted"], json!(0));
        assert_eq!(
            unkeyed["error"]["details"]["violations"][0]["code"],
            json!("MISSING_IDEMPOTENCY_KEY")
        );

        // api step bina grant: Chrome nahi khulta, ACCESS_DENIED fail,
        // par key claim ho chuki hai (claim = point of no return).
        let cmd = json!({
            "op": "replay",
            "strict": true,
            "idempotencyKey": "agent42-run-0001",
            "steps": [{"op": "api", "contract": "fixture.health"}]
        });
        let first = execute_command(&mut engine, &cmd, &term);
        assert_eq!(first["ok"], json!(false), "{first}");
        assert_eq!(first["error"]["code"], json!("ACCESS_DENIED"), "{first}");
        let second = execute_command(&mut engine, &cmd, &term);
        assert_eq!(second["ok"], json!(false), "{second}");
        assert_eq!(second["error"]["code"], json!("REPLAY_PREFLIGHT_REFUSED"));
        assert_eq!(
            second["error"]["details"]["violations"][0]["code"],
            json!("ALREADY_EXECUTED")
        );
        assert_eq!(second["error"]["details"]["stepsExecuted"], json!(0));

        // Engine entry point wahi registry dekhta hai.
        let third = engine.execute(&cmd);
        assert_eq!(third["ok"], json!(false), "{third}");
        assert_eq!(third["error"]["code"], json!("REPLAY_PREFLIGHT_REFUSED"));
        assert_eq!(
            third["error"]["details"]["violations"][0]["code"],
            json!("ALREADY_EXECUTED")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replay_guard_dry_run_executes_and_claims_nothing() {
        let dir = std::env::temp_dir().join(format!(
            "nexus-replay-guard-dry-run-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let term = AtomicBool::new(false);
        let mut engine = engine::Engine::new();
        engine.replay_journal_dir = dir.clone();
        let dry = execute_command(
            &mut engine,
            &json!({
                "op": "replay",
                "strict": true,
                "dryRun": true,
                "idempotencyKey": "agent42-dry-0001",
                "steps": [
                    {"op": "navigate", "url": "https://example.com/"},
                    {"op": "click", "target": "#buy"}
                ]
            }),
            &term,
        );
        assert_eq!(dry["ok"], json!(true), "{dry}");
        assert_eq!(dry["result"]["dryRun"], json!(true));
        assert_eq!(dry["result"]["stepsExecuted"], json!(0));
        assert_eq!(dry["result"]["plan"]["effectSteps"], json!(2));
        assert_eq!(dry["result"]["plan"]["nonIdempotentSteps"], json!(1));
        // Dry-run ne key claim nahi ki: asal run preflight pass
        // karke REPLAY_PREFLIGHT_FAILED (invalid URL) tak jaata hai.
        let real = execute_command(
            &mut engine,
            &json!({
                "op": "replay",
                "strict": true,
                "idempotencyKey": "agent42-dry-0001",
                "steps": [{"op": "navigate", "url": "javascript:alert(1)"}]
            }),
            &term,
        );
        assert_eq!(
            real["error"]["code"],
            json!("REPLAY_PREFLIGHT_FAILED"),
            "{real}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replay_default_vs_strict_unkeyed_effect_step() {
        let dir = std::env::temp_dir().join(format!(
            "nexus-replay-default-vs-strict-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let term = AtomicBool::new(false);
        let mut engine = engine::Engine::new();
        engine.replay_journal_dir = dir.clone();

        // Unkeyed effect step (spend without bundle: shape-valid,
        // fails at runtime without launching Chrome).
        let base_cmd = json!({
            "op": "replay",
            "steps": [{"op": "spend", "amountMinor": 5, "currency": "INR", "spendId": "s-1"}]
        });
        let false_cmd = json!({
            "op": "replay",
            "strict": false,
            "steps": [{"op": "spend", "amountMinor": 5, "currency": "INR", "spendId": "s-1"}]
        });
        let strict_cmd = json!({
            "op": "replay",
            "strict": true,
            "steps": [{"op": "spend", "amountMinor": 5, "currency": "INR", "spendId": "s-1"}]
        });

        // Entry point 1: main.rs execute_command
        for cmd in [&base_cmd, &false_cmd] {
            let r = execute_command(&mut engine, cmd, &term);
            assert_eq!(r["ok"], json!(false), "{r}");
            assert_ne!(
                r["error"]["code"],
                json!("REPLAY_PREFLIGHT_REFUSED"),
                "default mode must allow unkeyed effect step: {r}"
            );
            assert_eq!(r["error"]["details"]["failedStep"], json!(1), "{r}");
        }
        let rs = execute_command(&mut engine, &strict_cmd, &term);
        assert_eq!(rs["ok"], json!(false), "{rs}");
        assert_eq!(
            rs["error"]["code"],
            json!("REPLAY_PREFLIGHT_REFUSED"),
            "{rs}"
        );
        assert_eq!(rs["error"]["details"]["stepsExecuted"], json!(0), "{rs}");
        assert_eq!(
            rs["error"]["details"]["violations"][0]["code"],
            json!("MISSING_IDEMPOTENCY_KEY"),
            "{rs}"
        );

        // Entry point 2: engine.rs op_replay
        for cmd in [&base_cmd, &false_cmd] {
            let r = engine.execute(cmd);
            assert_eq!(r["ok"], json!(false), "{r}");
            assert_ne!(
                r["error"]["code"],
                json!("REPLAY_PREFLIGHT_REFUSED"),
                "default engine mode must allow unkeyed effect step: {r}"
            );
            assert_eq!(r["error"]["details"]["failedStep"], json!(1), "{r}");
        }
        let rs2 = engine.execute(&strict_cmd);
        assert_eq!(rs2["ok"], json!(false), "{rs2}");
        assert_eq!(
            rs2["error"]["code"],
            json!("REPLAY_PREFLIGHT_REFUSED"),
            "{rs2}"
        );
        assert_eq!(rs2["error"]["details"]["stepsExecuted"], json!(0), "{rs2}");
        assert_eq!(
            rs2["error"]["details"]["violations"][0]["code"],
            json!("MISSING_IDEMPOTENCY_KEY"),
            "{rs2}"
        );

        // Non-bool strict is MALFORMED_INPUT in both entry points.
        for bad in [json!("true"), json!(1), json!(null)] {
            let cmd = json!({"op": "replay", "strict": bad, "steps": [{"op": "ping"}]});
            let r1 = execute_command(&mut engine, &cmd, &term);
            assert_eq!(r1["error"]["code"], json!("MALFORMED_INPUT"), "{r1}");
            let r2 = engine.execute(&cmd);
            assert_eq!(r2["error"]["code"], json!("MALFORMED_INPUT"), "{r2}");
        }

        // dryRun:true without strict executes zero steps and claims nothing.
        let dry_cmd = json!({
            "op": "replay",
            "dryRun": true,
            "idempotencyKey": "dry-default-1",
            "steps": [{"op": "ping"}]
        });
        let d1 = execute_command(&mut engine, &dry_cmd, &term);
        assert_eq!(d1["ok"], json!(true), "{d1}");
        assert_eq!(d1["result"]["dryRun"], json!(true));
        assert_eq!(d1["result"]["stepsExecuted"], json!(0));
        let d2 = engine.execute(&dry_cmd);
        assert_eq!(d2["ok"], json!(true), "{d2}");
        assert_eq!(d2["result"]["dryRun"], json!(true));
        assert_eq!(d2["result"]["stepsExecuted"], json!(0));
        assert!(
            !dir.exists() || std::fs::read_dir(&dir).unwrap().next().is_none(),
            "dryRun without strict must not write journal claims"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replay_cli_flags_are_strict_and_replay_only() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let opts = parse_args_from(a(&[
            "replay",
            "flow.jsonl",
            "--idempotency-key",
            "run-00000001",
            "--dry-run",
        ]))
        .unwrap();
        assert_eq!(opts.mode, Mode::Replay);
        assert_eq!(opts.replay_idempotency_key.as_deref(), Some("run-00000001"));
        assert!(opts.replay_dry_run);
        for bad in [
            a(&["replay", "flow.jsonl", "--idempotency-key"]),
            a(&["replay", "flow.jsonl", "--idempotency-key", "--dry-run"]),
            a(&["replay", "flow.jsonl", "--dry-run", "--dry-run"]),
            a(&[
                "replay",
                "flow.jsonl",
                "--idempotency-key",
                "k1",
                "--idempotency-key",
                "k2",
            ]),
            a(&["--jsonl", "--dry-run"]),
            a(&["--jsonl", "--idempotency-key", "run-00000001"]),
        ] {
            assert!(parse_args_from(bad).is_err(), "strict hona chahiye tha");
        }
    }

    #[test]
    fn version_flag_and_help_cover_all_modes() {
        let opts = parse_args_from(vec!["--version".to_string()]).unwrap();
        assert_eq!(opts.mode, Mode::Version);
        let opts = parse_args_from(vec!["-V".to_string()]).unwrap();
        assert_eq!(opts.mode, Mode::Version);
        // Help mein har mode dikhna chahiye — api-spec/docgen
        // pehle gayab the, --version tha hi nahi.
        for needle in [
            "api-spec",
            "docgen",
            "--version",
            "trade gym",
            "trade setup",
        ] {
            assert!(HELP_TEXT.contains(needle), "help mein {needle} nahi");
        }
        assert!(version_line().starts_with("nexus "));
    }

    #[test]
    fn bridge_headed_with_profile_parses_ok() {
        // Headed bridge: profile owner watches the staged test live
        // on the same machine that owns the profile.
        let opts = parse_args_from(vec![
            "bridge".to_string(),
            "--profile".to_string(),
            "staged-test".to_string(),
            "--bundle".to_string(),
            "0123456789abcdef".to_string(),
            "--headed".to_string(),
        ])
        .unwrap();
        assert_eq!(opts.mode, Mode::Bridge);
        assert!(opts.headed);
        assert_eq!(opts.profile.as_deref(), Some("staged-test"));
    }

    #[test]
    fn bridge_headed_without_profile_refused() {
        // Profile stays mandatory for bridge even when headed.
        let r = parse_args_from(vec!["bridge".to_string(), "--headed".to_string()]);
        assert!(r.is_err(), "bridge without profile must refuse");
    }

    #[test]
    fn bridge_without_bundle_refused() {
        let v = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // Ungated bridges are refused: --bundle <id> is mandatory.
        let r = parse_args_from(v(&["bridge", "--profile", "staged-test"]));
        assert!(r.is_err(), "bridge without bundle must refuse");
        assert_eq!(r.err().unwrap().0, "BUNDLE_REQUIRED");

        // Trusted peer, --prelaunch, and --headed without a bundle must refuse.
        for args in [
            vec![
                "bridge",
                "--profile",
                "staged-test",
                "--allow-non-loopback",
                "--listen",
                "100.64.0.1:47631",
                "--trust-peer",
                "100.64.0.2",
            ],
            vec!["bridge", "--profile", "staged-test", "--prelaunch"],
            vec!["bridge", "--profile", "staged-test", "--headed"],
        ] {
            let err = parse_args_from(v(&args)).err().expect("must refuse");
            assert_eq!(err.0, "BUNDLE_REQUIRED", "args={args:?}");
        }

        // Empty ID, whitespace ID, missing value, or flag-as-value must refuse.
        for args in [
            vec!["bridge", "--profile", "staged-test", "--bundle", ""],
            vec!["bridge", "--profile", "staged-test", "--bundle", "   "],
            vec!["bridge", "--profile", "staged-test", "--bundle"],
            vec![
                "bridge",
                "--profile",
                "staged-test",
                "--bundle",
                "--prelaunch",
            ],
        ] {
            assert!(
                parse_args_from(v(&args)).is_err(),
                "invalid --bundle must refuse: {args:?}"
            );
        }
    }

    #[test]
    fn global_parser_refuses_duplicates_conflicts_and_bridge_flags_elsewhere() {
        // CLI-STRICT-04: duplicate singleton value flags used to
        // last-win silently (--bundle A --bundle B ran under B),
        // bridge-only flags were ignored in other modes, and a
        // second mode flag silently replaced the first
        // (bridge ... --jsonl dropped the bridge entirely).
        let v = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for args in [
            vec![
                "bridge",
                "--profile",
                "p1",
                "--bundle",
                "b1",
                "--bundle",
                "b2",
            ],
            vec![
                "bridge",
                "--profile",
                "p1",
                "--profile",
                "p2",
                "--bundle",
                "b1",
            ],
            vec![
                "bridge",
                "--profile",
                "p1",
                "--bundle",
                "b1",
                "--listen",
                "127.0.0.1:1",
                "--listen",
                "127.0.0.1:2",
            ],
            vec![
                "bridge",
                "--profile",
                "p1",
                "--bundle",
                "b1",
                "--token-file",
                "t1",
                "--token-file",
                "t2",
            ],
            vec!["--jsonl", "--params", "{}", "--params", "{}"],
            vec!["--jsonl", "--pace", "1", "--pace", "2"],
            vec!["--worker", "g1", "--worker", "g2"],
            // Bridge-only flags outside bridge: refuse, never ignore.
            vec!["--jsonl", "--listen", "127.0.0.1:9999"],
            vec!["--jsonl", "--token-file", "t1"],
            vec!["--jsonl", "--allow-non-loopback"],
            // Conflicting mode flags: refuse, never last-win.
            vec!["bridge", "--profile", "p1", "--bundle", "b1", "--jsonl"],
            vec!["--jsonl", "--interactive"],
            vec!["--sandbox-probe", "--jsonl"],
            vec!["--jsonl", "--worker", "g1"],
        ] {
            let err = parse_args_from(v(&args)).err().expect("must refuse");
            assert_eq!(err.0, "MALFORMED_INPUT", "args={args:?}");
            // Value-free: the refused values never echo back.
            for secret in ["b2", "p2", "t2", "g2"] {
                assert!(!err.1.contains(secret), "args={args:?} msg={}", err.1);
            }
        }
        // Same mode repeated is idempotent; --trust-peer is
        // multi by design; help still wins over mode options.
        assert!(parse_args_from(v(&["--jsonl", "--jsonl"])).is_ok());
        let opts = parse_args_from(v(&[
            "bridge",
            "--profile",
            "p1",
            "--bundle",
            "b1",
            "--allow-non-loopback",
            "--listen",
            "100.64.0.1:47631",
            "--trust-peer",
            "100.64.0.2",
            "--trust-peer",
            "100.64.0.3",
        ]))
        .unwrap();
        assert_eq!(opts.trust_peers.len(), 2);
        let opts = parse_args_from(v(&["--help", "--jsonl"])).unwrap();
        assert_eq!(opts.mode, Mode::Help);
    }

    #[test]
    fn bridge_start_refuses_unusable_bundle() {
        use std::collections::HashSet;
        use std::time::{SystemTime, UNIX_EPOCH};

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "nexus-t3-bridge-bundle-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let store = dir.join("bundles.jsonl");

        let real_now = bundle::now_unix();
        let declared_at = real_now.saturating_sub(3600);
        let mk_manifest = |task: &str, expires_unix: u64| bundle::Manifest {
            task: task.to_string(),
            currency: None,
            expires_unix,
            chunks: vec![bundle::Chunk {
                title: "read".to_string(),
                sites: vec!["example.com".to_string()],
                actions: vec!["navigate".to_string()],
                budget_minor: None,
                observe_fields: None,
                sends: None,
                files: None,
            }],
        };

        let unapproved =
            bundle::Bundle::declare(mk_manifest("unapproved", real_now + 3600), declared_at)
                .unwrap();
        let unapproved_id = unapproved.id.clone();
        bundle::append_bundle(&store, &unapproved).unwrap();

        let mut expiring = bundle::Bundle::declare(
            mk_manifest("expiring", real_now.saturating_sub(1)),
            declared_at,
        )
        .unwrap();
        expiring.approve_for(&store, declared_at).unwrap();
        let expiring_id = expiring.id.clone();
        bundle::append_bundle(&store, &expiring).unwrap();

        let mut valid =
            bundle::Bundle::declare(mk_manifest("valid", real_now + 3600), declared_at).unwrap();
        valid.approve_for(&store, declared_at).unwrap();
        let valid_id = valid.id.clone();
        bundle::append_bundle(&store, &valid).unwrap();

        // Missing or empty ID fails closed before touching the store.
        assert_eq!(
            validate_bridge_bundle(None, &store, real_now)
                .unwrap_err()
                .0,
            "BUNDLE_REQUIRED"
        );
        assert_eq!(
            validate_bridge_bundle(Some(""), &store, real_now)
                .unwrap_err()
                .0,
            "BUNDLE_REQUIRED"
        );
        assert_eq!(
            validate_bridge_bundle(Some("   "), &store, real_now)
                .unwrap_err()
                .0,
            "BUNDLE_REQUIRED"
        );

        let err_unknown = validate_bridge_bundle(Some("deadbeefdeadbeef"), &store, real_now)
            .unwrap_err()
            .0;
        let err_unapproved = validate_bridge_bundle(Some(&unapproved_id), &store, real_now)
            .unwrap_err()
            .0;
        let err_expired = validate_bridge_bundle(Some(&expiring_id), &store, real_now)
            .unwrap_err()
            .0;

        let corrupt_store = dir.join("corrupt.jsonl");
        std::fs::write(&corrupt_store, "{not valid json\n").unwrap();
        let err_corrupt = validate_bridge_bundle(Some(&valid_id), &corrupt_store, real_now)
            .unwrap_err()
            .0;

        assert_eq!(err_unknown, "BUNDLE_NOT_FOUND");
        assert_eq!(err_unapproved, "BUNDLE_NOT_APPROVED");
        assert_eq!(err_expired, "BUNDLE_EXPIRED");
        assert_eq!(err_corrupt, "BUNDLE_CORRUPT");
        // BUNDLE-IO-01: an I/O-shaped store failure (path is a
        // directory) must not masquerade as corruption.
        let err_io = validate_bridge_bundle(Some(&valid_id), &dir, real_now)
            .unwrap_err()
            .0;
        assert_eq!(err_io, "BUNDLE_IO_IS_A_DIRECTORY");
        let distinct: HashSet<&str> = [err_unknown, err_unapproved, err_expired, err_corrupt]
            .into_iter()
            .collect();
        assert_eq!(
            distinct.len(),
            4,
            "each unusable bundle state must return a distinct error code"
        );

        // Valid bundle succeeds at startup and ping reports its ID.
        assert_eq!(
            validate_bridge_bundle(Some(&valid_id), &store, real_now),
            Ok(valid_id.clone())
        );
        let mut engine = engine::Engine::new();
        engine.bundle_path = store.clone();
        engine.bundle_id = Some(valid_id.clone());
        let ping = engine.execute(&json!({ "op": "ping" }));
        assert_eq!(ping["ok"], true);
        assert_eq!(ping["result"]["bundle"]["id"], valid_id);

        // Bundle that was valid at start (declared_at) but has expired by
        // now refuses the next gated op before launching Chrome.
        assert_eq!(
            validate_bridge_bundle(Some(&expiring_id), &store, declared_at),
            Ok(expiring_id.clone())
        );
        engine.bundle_id = Some(expiring_id);
        let nav = engine.execute(&json!({
            "op": "navigate",
            "url": "https://example.com/"
        }));
        assert_eq!(nav["ok"], false);
        assert_eq!(nav["error"]["code"], "BUNDLE_EXPIRED");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bridge_startup_refuses_unusable_bundle_before_bind() {
        // T3-c mutant pin: startup itself (not just parse, not just
        // the validator) must refuse an unusable bundle before
        // binding. The token is valid and the listen port is
        // already occupied, so if startup skipped bundle validation
        // it would reach bind and refuse with BRIDGE_BIND_FAILED
        // instead -- a different code, failing this test. No Chrome
        // is launched on either path.
        use std::os::unix::fs::PermissionsExt;
        use std::time::{SystemTime, UNIX_EPOCH};

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "nexus-t3-bridge-startup-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // Absent store: the bundle id below is unknown/unusable.
        let store = dir.join("bundles.jsonl");
        let token_file = dir.join("bridge-token");
        std::fs::write(&token_file, "t".repeat(48)).unwrap();
        std::fs::set_permissions(&token_file, std::fs::Permissions::from_mode(0o600)).unwrap();

        let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = occupied.local_addr().unwrap().to_string();

        let mk_opts = |bundle: &str| {
            parse_args_from(vec![
                "bridge".to_string(),
                "--profile".to_string(),
                "staged-test".to_string(),
                "--bundle".to_string(),
                bundle.to_string(),
                "--listen".to_string(),
                addr.clone(),
                "--token-file".to_string(),
                token_file.to_string_lossy().into_owned(),
            ])
            .unwrap()
        };

        let (exit, code) = run_bridge_mode_with_bundle_path(mk_opts("deadbeefdeadbeef"), &store);
        assert_eq!(
            code,
            Some("BUNDLE_NOT_FOUND"),
            "startup must refuse the unusable bundle before bind"
        );
        assert_ne!(exit, ExitCode::SUCCESS);

        // Startup also refuses a missing bundle id even if the
        // parse gate were bypassed.
        let mut no_bundle = mk_opts("deadbeefdeadbeef");
        no_bundle.bundle_id = None;
        let (exit, code) = run_bridge_mode_with_bundle_path(no_bundle, &store);
        assert_eq!(code, Some("BUNDLE_REQUIRED"));
        assert_ne!(exit, ExitCode::SUCCESS);

        drop(occupied);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn worker_headed_refused() {
        // Worker grant bounds all authority: headed ceremony stays
        // refused in worker mode. Grant content is not validated at
        // parse time (only non-empty), so this Err is the headed
        // gate itself.
        let r = parse_args_from(vec![
            "--worker".to_string(),
            "test-grant".to_string(),
            "--headed".to_string(),
        ]);
        assert!(r.is_err(), "worker + headed must refuse");
    }

    #[test]
    fn jsonl_headed_still_ok() {
        let opts = parse_args_from(vec!["--jsonl".to_string(), "--headed".to_string()]).unwrap();
        assert_eq!(opts.mode, Mode::Jsonl);
        assert!(opts.headed);
    }

    #[test]
    fn compact_discover_keeps_string_label() {
        let out = compact_response(&discover_reply(2));
        let els = out["result"]["elements"].as_array().unwrap();
        assert_eq!(els[0]["label"], json!("Enter value 0"));
        assert_eq!(els[1]["label"], json!("Enter value 1"));
    }

    #[test]
    fn typed_page_actions_parse_and_answer_shortly() {
        for (line, op) in [
            (
                "select #city New Delhi",
                json!({"op":"select","target":"#city","label":"New Delhi"}),
            ),
            (
                "upload e4 cv",
                json!({"op":"upload","target":"e4","file":"cv"}),
            ),
            (
                "drag e1 #bin",
                json!({"op":"drag","target":"e1","to":"#bin"}),
            ),
            ("scroll bottom", json!({"op":"scroll","to":"bottom"})),
            ("scroll e7", json!({"op":"scroll","target":"e7"})),
        ] {
            assert_eq!(parse_interactive_input(line).unwrap(), Some(op), "{line}");
        }
        for line in ["select #city", "upload e4", "drag e1", "scroll"] {
            assert!(parse_interactive_input(line).is_err(), "{line}");
        }
        for (op, result, short) in [
            (
                "select",
                json!({"selected":true,"confirmed":true,"url":"https://x"}),
                json!({"s":1,"c":1}),
            ),
            (
                "upload",
                json!({"uploaded":true,"confirmed":false,"bytes":9}),
                json!({"up":1,"c":0}),
            ),
            (
                "drag",
                json!({"dragged":true,"confirmed":true}),
                json!({"dr":1,"c":1}),
            ),
            (
                "scroll",
                json!({"moved":false,"atEnd":true,"y":9}),
                json!({"m":0,"end":1}),
            ),
        ] {
            let reply = json!({"id":"1","op":op,"ok":true,"modelCalls":0,"result":result});
            assert_eq!(terse_response(&reply)["r"], short, "{op}");
            assert_eq!(compact_response(&reply)["ok"], true, "{op}");
        }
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

    #[test]
    fn apispec09_allow_unsigned_and_library_cli_strict() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // --allow-unsigned: replay-only, singleton.
        let o =
            parse_args_from(a(&["replay", "r.jsonl", "--allow-unsigned", "--dry-run"])).unwrap();
        assert!(o.replay_allow_unsigned);
        assert!(parse_args_from(a(&["--jsonl", "--allow-unsigned"])).is_err());
        assert!(parse_args_from(a(&[
            "replay",
            "r.jsonl",
            "--allow-unsigned",
            "--allow-unsigned"
        ]))
        .is_err());
        assert!(parse_args_from(a(&["replay", "r.jsonl", "--allow-unsigne"])).is_err());
        // --library: api-spec bool flag, singleton, typo refuse.
        assert!(
            validate_apispec_args(&a(&["in.json", "--library", "--sign-key", "k.hex"])).is_ok()
        );
        assert!(validate_apispec_args(&a(&["in.json", "--library", "--library"])).is_err());
        assert!(validate_apispec_args(&a(&["in.json", "--libary"])).is_err());
        assert!(HELP_TEXT.contains("--allow-unsigned"));
        assert!(HELP_TEXT.contains("--library"));
        // Evidence: compact keeps unsignedDev/libraryBound, terse ud/lb.
        let result = json!({"steps":[],"stepsTotal":1,"stepsCompleted":1,
            "specBound":false,"libraryBound":false,"unsignedDev":true});
        let compacted = compact_replay_result(&result);
        assert_eq!(compacted["unsignedDev"], json!(true));
        let tersed = terse_replay_result(&result);
        assert_eq!(tersed["ud"], json!(1));
        assert!(tersed.get("lb").is_none());
        let lib_result = json!({"steps":[],"stepsTotal":1,"stepsCompleted":1,
            "specBound":true,"libraryBound":true,"unsignedDev":false});
        assert_eq!(terse_replay_result(&lib_result)["lb"], json!(1));
    }

    #[test]
    fn apispec10_revocations_cli_strict() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let o = parse_args_from(a(&[
            "replay",
            "r.jsonl",
            "--spec",
            "s.json",
            "--spec-pubkey",
            "aa",
            "--spec-revocations",
            "rev.json",
        ]))
        .unwrap();
        assert_eq!(o.replay_spec_revocations.as_deref(), Some("rev.json"));
        for bad in [
            a(&["--jsonl", "--spec-revocations", "rev.json"]),
            a(&[
                "replay",
                "r.jsonl",
                "--allow-unsigned",
                "--spec-revocations",
                "rev.json",
            ]),
            a(&[
                "replay",
                "r.jsonl",
                "--spec",
                "s.json",
                "--spec-revocations",
                "a.json",
                "--spec-revocations",
                "b.json",
            ]),
            a(&[
                "replay",
                "r.jsonl",
                "--spec",
                "s.json",
                "--spec-revocation",
                "rev.json",
            ]),
            a(&[
                "replay",
                "r.jsonl",
                "--spec",
                "s.json",
                "--spec-revocations",
            ]),
        ] {
            assert!(parse_args_from(bad).is_err());
        }
        assert!(validate_apispec_args(&a(&[
            "--make-revocations",
            "in.json",
            "--sign-key",
            "k.key"
        ]))
        .is_ok());
        for bad in [
            a(&["--make-revocations", "in.json"]),
            a(&["--make-revocations", "in.json", "--sign-key"]),
            a(&[
                "in.json",
                "--make-revocations",
                "rev.json",
                "--sign-key",
                "k.key",
            ]),
            a(&[
                "--make-revocations",
                "in.json",
                "--sign-key",
                "k.key",
                "extra",
            ]),
        ] {
            assert!(validate_apispec_args(&bad).is_err(), "{bad:?}");
        }
        assert!(HELP_TEXT.contains("--spec-revocations"));
        assert!(HELP_TEXT.contains("--make-revocations"));
        let result = json!({"steps":[],"stepsTotal":1,"stepsCompleted":1,
            "specBound":true,"revocationsChecked":true,"revocationIssuedAtUnix":1000,"revocationExpiresAtUnix":4600});
        assert_eq!(
            compact_replay_result(&result)["revocationsChecked"],
            json!(true)
        );
        assert_eq!(
            compact_replay_result(&result)["revocationIssuedAtUnix"],
            json!(1000)
        );
        assert_eq!(terse_replay_result(&result)["rv"], json!(1));
    }

    #[test]
    fn module_library_args_strict_and_help_never_executes() {
        let a = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        for ok in [
            a(&["validate", "packet.json"]),
            a(&["preview", "packet.json"]),
            a(&["install", "packet.json"]),
            a(&["list"]),
            a(&["inspect", "india-timed-ticket"]),
            a(&["verify", "india-timed-ticket"]),
            a(&["verify", "--file", "packet.json"]),
            a(&["enable", "india-timed-ticket"]),
            a(&["disable", "india-timed-ticket"]),
            a(&["remove", "india-timed-ticket"]),
            a(&["kill-switch"]),
            a(&[
                "export",
                "india-timed-ticket",
                "--out",
                "out.json",
                "--consent",
                "--preview-hash",
                "abc",
            ]),
            a(&["example-ticket", "--out", "ticket.json"]),
            a(&["consent", "grant", "--accept-free-library"]),
            a(&[
                "consent",
                "grant",
                "--accept-free-library",
                "--at",
                "1800000000",
            ]),
            a(&["consent", "revoke"]),
            a(&["consent", "status"]),
            a(&["record-success", "free-one", "--outcome", "success"]),
            a(&["auto-contribute", "free-one"]),
        ] {
            assert!(validate_module_args(&ok).is_ok(), "{ok:?}");
        }
        for bad in [
            a(&["list", "extra"]),
            a(&["validate"]),
            a(&["validate", "a.json", "b.json"]),
            a(&["verify", "id", "--file", "packet.json"]),
            a(&["verify", "--file"]),
            a(&["export", "id", "--out", "out.json", "--preview-hash", "abc"]),
            a(&["export", "id", "--out", "out.json", "--consent"]),
            a(&[
                "export",
                "id",
                "--out",
                "a.json",
                "--out",
                "b.json",
                "--consent",
                "--preview-hash",
                "abc",
            ]),
            a(&["example-ticket", "--out=path"]),
            a(&["list", "--bogus=s3cr3t"]),
            a(&["consent", "grant"]),
            a(&[
                "consent",
                "grant",
                "--accept-free-library",
                "--accept-free-library",
            ]),
            a(&["consent", "status", "extra"]),
            a(&["record-success", "free-one"]),
            a(&[
                "record-success",
                "free-one",
                "--outcome",
                "success",
                "--outcome",
                "failure",
            ]),
            a(&["auto-contribute", "free-one", "--bogus"]),
        ] {
            let err = validate_module_args(&bad).unwrap_err();
            assert!(!err.contains("s3cr3t"), "{err}");
        }
        assert!(validate_library_args(&a(&["list"])).is_ok());
        assert!(validate_library_args(&a(&["search", "ticket"])).is_ok());
        assert!(validate_library_args(&a(&["install", "india-timed-ticket"])).is_ok());
        assert!(validate_library_args(&a(&["proof", "india-timed-ticket"])).is_ok());
        assert!(validate_library_args(&a(&["proof", "a", "b"])).is_err());
        assert!(validate_library_args(&a(&["search", "a", "b"])).is_err());
        assert!(validate_library_args(&a(&["list", "--bogus"])).is_err());
        let opts = parse_args_from(a(&["module", "list"])).unwrap();
        assert_eq!(opts.mode, Mode::Module);
        assert_eq!(subcommand_args(&opts).map(|(n, _)| n), Some("module"));
        assert!(help_requested(&a(&["list", "--help"])));
        assert!(parse_args_from(a(&["--compact", "module", "list"])).is_err());
        assert!(HELP_TEXT.contains("nexus module validate"));
        assert!(HELP_TEXT.contains("nexus library list"));
        assert!(validate_trust_args(&a(&[
            "check",
            "https://www.amazon.in",
            "--brand",
            "amazon",
            "--action",
            "payment"
        ]))
        .is_ok());
        assert!(
            validate_trust_args(&a(&["check", "https://x.example.com", "--bogus=s3cr3t"])).is_err()
        );
        assert!(validate_trust_args(&a(&["compare"])).is_err());
        assert!(validate_trust_args(&a(&["registry", "add", "https://shop.example.com"])).is_err());
        assert!(validate_trust_args(&a(&[
            "override",
            "grant",
            "https://shop.example.com",
            "--action",
            "payment"
        ]))
        .is_err());
        let opts = parse_args_from(a(&["trust", "registry", "list"])).unwrap();
        assert_eq!(opts.mode, Mode::Trust);
        assert!(HELP_TEXT.contains("nexus trust check"));
        assert!(validate_tatkal_args(&a(&["plan", "--file", "plan.json"])).is_ok());
        assert!(validate_tatkal_args(&a(&["plan", "--file", "plan.json", "--approve"])).is_err());
        assert!(validate_tatkal_args(&a(&[
            "plan",
            "--file",
            "plan.json",
            "--approve",
            "--confirm"
        ]))
        .is_ok());
        assert!(validate_tatkal_args(&a(&["simulate", "--users", "1000"])).is_ok());
        assert!(validate_tatkal_args(&a(&["simulate", "--bogus=s3cr3t"])).is_err());
        assert!(validate_tatkal_args(&a(&["status"])).is_err());
        assert!(validate_tatkal_args(&a(&["status", "--plan-id", "p1", "extra"])).is_err());
        let opts = parse_args_from(a(&["tatkal", "simulate"])).unwrap();
        assert_eq!(opts.mode, Mode::Tatkal);
        assert!(HELP_TEXT.contains("nexus tatkal plan"));
    }
}
