//! Paper run engine: wires feed, calculator, plan, approval, floor and execution.
//! Paper trading only: the one venue here is an in-process model, and nothing
//! in this module can reach a broker. See docs/TRADE-RUN.md.

mod api;
mod calc_json;
pub mod client;
mod engine;
mod input;
mod journal;
mod market;
#[allow(dead_code)] // `decode` is called by the root approve command
pub mod pending;
mod plan;
mod record;
mod server;
#[cfg(test)]
mod tests;
pub(crate) mod text;
mod venue;

use crate::tradecore::exec::session::ist;
use crate::tradecore::grant::ApprovalVerifier;
use crate::tradecore::replay::ScenarioSpec;
use engine::{Engine, Terms, VerifierLoader};
use input::{LiveClock, Paced, Speed, TickInput};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

pub const STATE_DIR_ENV: &str = "NEXUS_TRADE_STATE_DIR";
const LIVE_FLAGS: [&str; 7] = [
    "--source",
    "--state-dir",
    "--capital",
    "--max-loss",
    "--symbols",
    "--speed",
    "--record",
];
const CTL_OPS: [&str; 6] = ["market", "snapshot", "status", "report", "kill", "goal"];
const MAX_CSV: u64 = 32 * 1024 * 1024;

fn load_trusted_verifier() -> Result<Box<dyn ApprovalVerifier>, String> {
    crate::human_approval::load_trusted_verifier().map(|v| Box::new(v) as Box<dyn ApprovalVerifier>)
}

/// Lets the root approve command read a trade plan. The words come first there,
/// so they are taken only when `decode_parts` has matched them to the digest.
pub fn decode_for_approval(
    bytes: &[u8],
) -> Result<crate::human_approval::plan_json::PendingRun, crate::tradecore::types::Refusal> {
    let bad = |e: String| crate::tradecore::types::Refusal::new("HUMAN_PENDING_INVALID", e);
    let raw = std::str::from_utf8(bytes).map_err(|e| bad(e.to_string()))?;
    let (plan, words) = pending::decode_parts(raw).map_err(bad)?;
    Ok(crate::human_approval::plan_json::PendingRun {
        plan,
        facts: words.lines().map(String::from).collect(),
        text: String::new(),
    })
}

pub fn default_dir() -> Option<PathBuf> {
    let home = || Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state"));
    let base = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from);
    let base = base.filter(|p| p.is_absolute()).or_else(home)?;
    Some(base.join("nexus/trade"))
}

fn state_dir(flag: Option<&str>) -> Result<PathBuf, String> {
    let dir = (flag.map(PathBuf::from))
        .or_else(|| std::env::var_os(STATE_DIR_ENV).map(PathBuf::from))
        .or_else(default_dir)
        .ok_or("TRADE_STATE_DIR: set --state-dir")?;
    if !dir.is_absolute() {
        return Err("TRADE_STATE_DIR: use a full path that starts with /".into());
    }
    Ok(dir)
}

/// Private to this user, or refused.
fn prepare(dir: &Path) -> Result<(), String> {
    for d in [dir.to_path_buf(), dir.join("pending"), dir.join("approved")] {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&d)
            .map_err(|_| "TRADE_STATE_DIR: cannot create it")?;
        let md = std::fs::symlink_metadata(&d).map_err(|_| "TRADE_STATE_DIR: cannot read it")?;
        // SAFETY: geteuid has no preconditions and cannot fail.
        if !md.is_dir() || md.uid() != unsafe { libc::geteuid() } || md.mode() & 0o077 != 0 {
            return Err("TRADE_STATE_DIR: it must be your own directory with mode 0700".into());
        }
    }
    Ok(())
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let at = args.iter().position(|a| a == name)?;
    args.get(at + 1).map(String::as_str)
}

fn rupees(args: &[String], name: &str) -> Result<Option<u64>, String> {
    let Some(v) = flag(args, name) else {
        return Ok(None);
    };
    let ok = !v.is_empty() && v.len() <= 9 && v.bytes().all(|b| b.is_ascii_digit());
    let n = v.parse::<u64>().ok().filter(|n| ok && *n > 0);
    n.map(|n| Some(n * 100))
        .ok_or_else(|| format!("MALFORMED_INPUT: {name} needs whole rupees, like 100"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Source {
    Csv(PathBuf),
    Synthetic(crate::tradecore::replay::ScenarioKind, u64),
    Upstox,
}

fn parse_source(s: &str) -> Result<Source, String> {
    let bad = || {
        "MALFORMED_INPUT: --source is upstox, replay:<recorded day or .csv> or synthetic:<scenario>:<seed>"
            .to_string()
    };
    if s == "upstox" {
        return Ok(Source::Upstox);
    }
    match s.split_once(':') {
        Some(("replay", path)) if !path.is_empty() => Ok(Source::Csv(path.into())),
        Some(("synthetic", rest)) => {
            let (name, seed) = rest.split_once(':').ok_or_else(bad)?;
            let kind = input::scenario(name).ok_or_else(bad)?;
            Ok(Source::Synthetic(kind, seed.parse().map_err(|_| bad())?))
        }
        _ => Err(bad()),
    }
}

/// The date of a practice day: the open one, or the next trading day after
/// today, so that an approval is never already out of date.
fn practice_day(e: &Engine) -> u64 {
    let tomorrow = ist(LiveClock::start().now_ms()).map_or(0, |d| d.0) + 1;
    let mut next = match e.day {
        Some(day) if !e.day_closed => return day,
        Some(day) => tomorrow.max(day + 1),
        None => tomorrow,
    };
    while !e.session.trading_day(next) {
        next += 1;
    }
    next
}

fn open_source(
    s: &Source,
    e: &Engine,
    only: &[String],
    speed: Speed,
) -> Result<Box<dyn TickInput>, String> {
    match s {
        Source::Upstox => input::upstox(only),
        Source::Csv(path) if record::is_recording(path) => {
            let r = record::Recorded::open(path, only, practice_day(e), speed, e.clock)?;
            if r.ended() {
                return Err("TRADE_DAY_CLOSED: no rows after the last saved time".into());
            }
            Ok(Box::new(r))
        }
        Source::Csv(path) => {
            let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            if size > MAX_CSV {
                return Err("CSV_TOO_BIG: over 32 MB".into());
            }
            let text =
                std::fs::read_to_string(path).map_err(|_| "TRADE_SOURCE: cannot read the file")?;
            let p = Paced::from_csv(&text, only, practice_day(e), speed, e.clock)?;
            if p.ended() {
                return Err("TRADE_DAY_CLOSED: no rows after the last saved time".into());
            }
            Ok(Box::new(p))
        }
        Source::Synthetic(kind, seed) => {
            let spec = ScenarioSpec {
                kind: *kind,
                seed: *seed,
                ist_day: practice_day(e),
                symbols: 3,
                base_price_paise: 4_800,
                step_ms: 1_000,
            };
            Ok(Box::new(Paced::synthetic(spec, only, speed, e.clock)?))
        }
    }
}

fn live(args: &[String], loader: VerifierLoader) -> Result<(), String> {
    let source_text = flag(args, "--source").unwrap_or("upstox");
    let source = parse_source(source_text)?;
    let speed = match flag(args, "--speed") {
        None => Speed::Times(1),
        Some("max") => Speed::Max,
        Some(n) => match n.parse::<u64>() {
            Ok(n) if (1..=100_000).contains(&n) => Speed::Times(n),
            _ => return Err("MALFORMED_INPUT: --speed is 1 to 100000, or max".into()),
        },
    };
    if source == Source::Upstox && speed != Speed::Times(1) {
        return Err("MALFORMED_INPUT: live prices have no speed".into());
    }
    // A live day cannot be fetched again later; the other sources can.
    let record = match flag(args, "--record") {
        None => source == Source::Upstox,
        Some("on") => true,
        Some("off") => false,
        Some(_) => return Err("MALFORMED_INPUT: --record is on or off".into()),
    };
    let list = flag(args, "--symbols").unwrap_or("");
    let symbols: Vec<String> = (list.split(',').filter(|s| !s.is_empty()))
        .map(str::to_string)
        .collect();
    let (capital, max_loss) = (rupees(args, "--capital")?, rupees(args, "--max-loss")?);
    let typed = capital.is_some() || max_loss.is_some();
    let terms = Terms::new(
        capital.unwrap_or(10_000),
        max_loss.unwrap_or(8_000),
        source == Source::Upstox,
    );
    let dir = state_dir(flag(args, "--state-dir"))?;
    prepare(&dir)?;
    let mut e = Engine::open(&dir, terms, typed, loader).map_err(explain)?;
    // The root command finds the home in the passwd database. With another HOME
    // (tests, odd setups) the two would never meet, so say it and stay local.
    let user = crate::human_approval::files::User::me();
    e.approvals =
        user.filter(|u| std::env::var_os("HOME").is_some_and(|h| Path::new(&h) == u.home));
    print!("{}", e.max_loss_lines());
    if e.approvals.is_none() {
        println!(
            "HOME is account ka ghar nahi hai, isliye approve command plan nahi dhoondh payega."
        );
    }
    let mut input = open_source(&source, &e, &symbols, speed)?;
    if record {
        input = Box::new(record::Recording::new(input, &dir));
    }
    let history = input.history();
    e.attach(source_text.into(), input.instruments(), &history)?;
    let requests = server::listen(&dir)?;
    let stop = Arc::new(AtomicBool::new(false));
    for sig in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        signal_hook::flag::register(sig, stop.clone()).map_err(|_| "TRADE_SIGNAL")?;
    }
    println!("Data: {source_text}. State: {}", dir.display());
    println!("Engine chalu hai. Is window ko khula rakho; Ctrl-C se rukega.");
    let mut shown = None;
    print!("{}", next_steps(&dir));
    server::drive(&mut e, input.as_mut(), &requests, &stop, &mut |line| {
        if shown.as_deref() != Some(line) {
            println!("{line}");
            shown = Some(line.to_string());
        }
    });
    let _ = std::fs::remove_file(dir.join(server::SOCKET));
    match e.failed.take() {
        Some(why) => Err(format!(
            "{why}: engine ruk gaya. Held (paper): {:?}",
            e.held()
        )),
        None => {
            e.save_all("stop")?;
            println!("Engine band. Wahi command dobara chalao toh wahin se aage chalega.");
            Ok(())
        }
    }
}

fn next_steps(dir: &Path) -> String {
    let (env, flag) = if default_dir().as_deref() == Some(dir) {
        (String::new(), String::new())
    } else {
        let d = dir.display();
        (
            format!(" -e {STATE_DIR_ENV}={d}"),
            format!(" --state-dir {d}"),
        )
    };
    format!(
        "Ab kya karna hai (doosre terminal mein):\n\
         1. Claude Code ko jodo: claude mcp add nexus{env} -- nexus --mcp\n\
         2. Usse bolo: \"trade_goal padho aur kaam shuru karo\"\n\
         3. Plan aaye toh use padho. Theek lage tabhi approve command khud chalao.\n\
         4. Haal dekhna: nexus trade ctl status{flag}\n\
         5. Turant rokna: nexus trade ctl kill{flag}\n"
    )
}

fn explain(why: String) -> String {
    let more = match why.as_str() {
        "TRADE_TERMS_FIXED" => {
            "is state dir ka capital aur max loss pehli baar mein fix ho chuka hai. Woh badal nahi sakta. \
             Bina --capital/--max-loss ke chalao."
        }
        "TRADE_SOURCE_MIXED" => {
            "yeh state dir doosri tarah ke data (practice ya live) ka hai. Alag --state-dir do."
        }
        "TRADE_ENGINE_ALREADY_RUNNING" => "is state dir par ek engine pehle se chal raha hai.",
        "TRADE_JOURNAL_CORRUPT" => {
            "record toota ya badla hua hai, isliye engine nahi chalega. File ko mat badlo."
        }
        _ => return why,
    };
    format!("{why}: {more}")
}

pub fn validate_args(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("live") => {
            crate::errcontract::check_args(&args[1..], &LIVE_FLAGS).map_err(|e| e.message)
        }
        Some("ctl") if args.get(1).is_some_and(|o| CTL_OPS.contains(&o.as_str())) => {
            crate::errcontract::check_args(&args[2..], &["--state-dir"]).map_err(|e| e.message)
        }
        Some("ctl") => Err(format!("trade ctl needs one of: {}", CTL_OPS.join(", "))),
        Some("goal") if args.len() == 1 => Ok(()),
        Some("days") => {
            crate::errcontract::check_args(&args[1..], &["--state-dir"]).map_err(|e| e.message)
        }
        _ => Err("unexpected argument".into()),
    }
}

/// `nexus trade live|ctl|goal|days`.
pub fn run_cli(args: &[String]) -> ExitCode {
    let done = match args.first().map(String::as_str) {
        Some("goal") => {
            println!("{}", crate::trade_goal::GOAL);
            println!("\nExample:\n{:#}", crate::trade_goal::example());
            Ok(())
        }
        Some("days") => {
            state_dir(flag(args, "--state-dir")).map(|dir| print!("{}", record::summary(&dir)))
        }
        Some("ctl") => state_dir(flag(args, "--state-dir")).map(|dir| {
            let op = format!("trade_{}", args.get(1).map_or("status", String::as_str));
            let answer = client::execute_in(&dir, &serde_json::json!({"op": op}));
            println!("{answer:#}");
        }),
        _ => live(&args[1..], Box::new(load_trusted_verifier)),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            let (code, words) = why
                .split_once(": ")
                .unwrap_or((&why, "engine shuru nahi hua"));
            println!(
                "{}",
                crate::make_error_response(None, Some("trade_live"), code, words, None)
            );
            ExitCode::from(crate::errcontract::exit_code_for(code))
        }
    }
}
