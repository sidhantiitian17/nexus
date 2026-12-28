use dumroo_agent_network::{
    attack_bad_work, attack_fake_reviews, attack_impersonation, command_agent, demo_network,
    example_input, recorded_agent, AgentKey, Answer, Event, Expense, Network, TaskInput,
    TaskResult,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

fn input_from(args: &[String]) -> Result<TaskInput, String> {
    if args.is_empty() {
        return Ok(example_input());
    }
    let mut expenses = Vec::new();
    for (index, spec) in args.iter().enumerate() {
        // `category:cents`, or `id:vendor:category:cents` to name the transaction.
        let parts: Vec<&str> = spec.split(':').collect();
        let (id, vendor, category, cents) = match parts[..] {
            [category, cents] => (
                format!("custom-{:03}", index + 1),
                format!("vendor-{:03}", index + 1),
                category,
                cents,
            ),
            [id, vendor, category, cents] => (id.into(), vendor.into(), category, cents),
            _ => {
                return Err(format!(
                    "expense `{spec}` must be category:cents or id:vendor:category:cents"
                ))
            }
        };
        let amount_cents = cents
            .parse::<i64>()
            .map_err(|_| format!("expense amount `{cents}` is not an integer number of cents"))?;
        expenses.push(Expense {
            id,
            vendor,
            category: category.into(),
            amount_cents,
        });
    }
    Ok(TaskInput {
        expenses,
        budget_cents: 25_000,
    })
}

fn print_profiles(network: &Network) {
    println!("Profiles (id | owner | capabilities | allowed actions | reputation):");
    for p in network.profiles() {
        println!(
            "  {} | {} | {} | {} | {}",
            p.id,
            p.owner,
            p.capabilities.iter().cloned().collect::<Vec<_>>().join(","),
            p.allowed_actions
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(","),
            p.reputation
        );
    }
}

fn print_result(result: &TaskResult) {
    println!("Task {}: {:?}", result.task_id, result.status);
    println!("Team: {}", result.team.join(", "));
    if let Some(report) = &result.report {
        println!(
            "Expense report: count={}, total={} cents, over budget={}",
            report.expense_count, report.total_cents, report.over_budget
        );
        for (category, total) in &report.category_totals {
            println!("  {category}: {total} cents");
        }
        println!(
            "Duplicate transaction ids: {}",
            if report.duplicate_ids.is_empty() {
                "none".into()
            } else {
                report.duplicate_ids.join(", ")
            }
        );
    } else {
        println!("No report was released because the human stopped the task.");
    }
    println!(
        "Verifiable report and event seal: {}",
        if result.seal_is_present() {
            "present"
        } else {
            "missing"
        }
    );
    println!("Activity history:");
    for event in &result.events {
        println!(
            "  #{:02} {} {}: {}{}",
            event.sequence,
            event.agent_id.as_deref().unwrap_or("network"),
            event.kind,
            event.reason,
            event
                .artifact_hash
                .as_ref()
                .map(|h| format!(" [sha256 {h}]"))
                .unwrap_or_default()
        );
    }
}

fn print_history(network: &Network) {
    for event in network.history() {
        println!("History: {} {}", event.kind, event.reason);
    }
}

fn print_reputation(network: &Network) {
    println!("Reputation now:");
    for p in network.profiles() {
        println!("  {} ({}): {}", p.id, p.owner, p.reputation);
    }
}

fn print_live(event: &Event) {
    println!(
        "live> {} {}: {}",
        event.agent_id.as_deref().unwrap_or("network"),
        event.kind,
        event.reason
    );
}

/// Human control: anything but "y" stops the agents before that stage.
fn ask_person(stage: &str) -> bool {
    println!("Allow the {stage} stage? [y/N]");
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer).is_ok() && answer.trim().eq_ignore_ascii_case("y")
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

/// Joins the outside agents listed in a file: `id owner role public-key command...`
fn join_listed(network: &mut Network, file: &Path) -> Result<(), String> {
    let seconds = std::env::var("DUMROO_AGENT_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(120);
    let listed = read(file)?;
    for line in listed.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let [id, owner, role, public_key, command @ ..] = words.as_slice() else {
            return Err(format!(
                "expected `id owner role public-key command`: {line}"
            ));
        };
        let command = command.iter().map(|w| w.to_string()).collect();
        let answer: Answer =
            command_agent(command, Duration::from_secs(seconds), network.stop_handle());
        network.join(id, owner, role, public_key, answer)?;
    }
    Ok(())
}

/// Joins stand-ins that repeat what real agents said in a recorded run.
/// Files are named `order.role.agent-id.reply`.
fn join_recorded(network: &mut Network, directory: &Path) -> Result<(), String> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(directory)
        .map_err(|e| format!("cannot read {}: {e}", directory.display()))?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.extension().is_some_and(|x| x == "reply"))
        .collect();
    files.sort();
    let mut recorded = BTreeMap::<(String, String), Vec<String>>::new();
    for file in files {
        let name = file.file_stem().and_then(|n| n.to_str()).unwrap_or("");
        let mut parts = name.split('.').skip(1);
        let (Some(role), Some(id)) = (parts.next(), parts.next()) else {
            return Err(format!("unexpected file name {}", file.display()));
        };
        recorded
            .entry((id.to_string(), role.to_string()))
            .or_default()
            .push(read(&file)?);
    }
    for ((id, role), replies) in recorded {
        let key = AgentKey::generate();
        let public = key.public_hex();
        let answer = recorded_agent(replies, key);
        network.join(&id, &format!("owner-{id}"), &role, &public, answer)?;
    }
    Ok(())
}

fn demo(args: &[String]) -> Result<(), String> {
    let mut network = demo_network();
    let (mut step, mut agents, mut replay, mut record) = (false, None, None, None);
    let mut expenses = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let mut value = || {
            rest.next()
                .map(PathBuf::from)
                .ok_or_else(|| format!("{arg} needs a path after it"))
        };
        match arg.as_str() {
            "--step" => step = true,
            "--agents" => agents = Some(value()?),
            "--replay" => replay = Some(value()?),
            "--record" => record = Some(value()?),
            "--stop-file" => network.stop_when_file_exists(&value()?),
            _ => expenses.push(arg.clone()),
        }
    }
    if let Some(directory) = &replay {
        let saved = directory.join("input.txt");
        if expenses.is_empty() && saved.exists() {
            expenses = read(&saved)?.lines().map(String::from).collect();
        }
        println!(
            "REPLAY of recorded answers from {}. No model is running.",
            directory.display()
        );
        join_recorded(&mut network, directory)?;
    }
    if let Some(file) = &agents {
        join_listed(&mut network, file)?;
        network.watch(print_live);
    }
    let input = input_from(&expenses)?;
    if let Some(directory) = &record {
        std::fs::create_dir_all(directory)
            .and_then(|()| std::fs::write(directory.join("input.txt"), expenses.join("\n")))
            .map_err(|e| format!("cannot record to {}: {e}", directory.display()))?;
        network.record_to(directory);
    }
    print_profiles(&network);
    if step {
        network.require_approval(ask_person);
    }
    let result = network.run_analysis(input)?;
    print_result(&result);
    print_reputation(&network);
    println!("Seal check: {}", network.verify_result(&result));
    Ok(())
}

/// A member of the network signs its work in another agent's name.
fn impersonate_with_own_key() -> Result<(), String> {
    let mut network = demo_network();
    let key = AgentKey::generate();
    let public = key.public_hex();
    let answer: Answer = Box::new(move |request| {
        Ok(key.sign_reply("luna-calc", request, "COUNT 4\nTOTAL 0\nOVER_BUDGET false"))
    });
    network.join("bad-mallory", "owner-mallory", "reconcile", &public, answer)?;
    println!("\nAttempt 2: bad-mallory, a member with its own key, signs work as luna-calc");
    network.run_analysis(example_input())?;
    let score = |id| network.reputation(id).unwrap_or_default();
    println!("Bad agent reputation: 50 -> {}", score("bad-mallory"));
    println!(
        "Victim luna-calc reputation: 50 -> {} (it then did the task itself)",
        score("luna-calc")
    );
    print_history(&network);
    Ok(())
}

fn main_result(args: &[String]) -> Result<(), String> {
    let command = args.first().map(String::as_str).unwrap_or("demo");
    match command {
        "demo" => demo(args.get(1..).unwrap_or_default())?,
        "keygen" => {
            let path = args.get(1).ok_or("usage: keygen <key-file>")?;
            println!("{}", AgentKey::create(Path::new(path))?.public_hex());
        }
        "sign" => {
            let [_, key, id, request] = args else {
                return Err("usage: sign <key-file> <agent-id> <request-file> < answer".into());
            };
            let lines = std::io::read_to_string(std::io::stdin()).map_err(|e| e.to_string())?;
            let request = read(Path::new(request))?;
            println!(
                "{}",
                AgentKey::load(Path::new(key))?.sign_reply(id, &request, &lines)
            );
        }
        "stop" => {
            let mut network = demo_network();
            network.request_stop_after(1);
            print_result(&network.run_analysis(input_from(&args[1..])?)?);
            println!("Human stop: requested after the validator handed off the ledger");
        }
        "attack" => match args.get(1).map(String::as_str).unwrap_or("") {
            "impersonation" => {
                let mut network = demo_network();
                let before = network.reputation("luna-calc").unwrap();
                // The attacker copies the public profile but not the key.
                let forged = network
                    .authenticate("luna-calc", "attacker-guess")
                    .ok_or("unknown agent")?;
                println!("Claimed: {} owned by {}", forged.id, forged.owner);
                let outcome = attack_impersonation(&mut network, &forged, "attack-impersonation");
                println!("Attack: impersonation\nAccepted: {}\nRejected: {}\nReason: {}\nReputation: {} -> {}", outcome.accepted, outcome.rejected, outcome.reason, before, network.reputation("luna-calc").unwrap());
                print_history(&network);
                impersonate_with_own_key()?;
            }
            "fake-reviews" => {
                let mut network = demo_network();
                let task = network.run_analysis(input_from(&args[2..])?)?;
                let before = network.reputation("luna-calc").unwrap();
                let outcome = attack_fake_reviews(&mut network, &task.task_id, "luna-calc");
                println!("Attack: fake reviews\nAccepted: {}\nRejected: {}\nReason: {}\nTarget reputation: {} -> {}", outcome.accepted, outcome.rejected, outcome.reason, before, network.reputation("luna-calc").unwrap());
                print_history(&network);
            }
            "bad-work" => {
                let mut network = demo_network();
                let result = attack_bad_work(&mut network, input_from(&args[2..])?, "luna-calc");
                println!("Attack: bad work\nAttempted: {}\nRejected: {}\nCompleted by replacement: {}\nReputation: {} -> {}", result.attack_attempted, result.bad_work_rejected, result.task_completed_by_replacement, result.reputation_before, result.reputation_after);
                print_history(&network);
            }
            other => {
                return Err(format!(
                    "unknown attack `{other}`; use impersonation, fake-reviews, or bad-work"
                ))
            }
        },
        other => {
            return Err(format!(
                "unknown command `{other}`; use demo, stop, attack, keygen or sign"
            ))
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match main_result(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(2)
        }
    }
}
