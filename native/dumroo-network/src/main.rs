use dumroo_agent_network::{
    attack_bad_work, attack_fake_reviews, attack_impersonation, demo_network, example_input,
    Expense, Network, TaskInput, TaskResult,
};
use std::process::ExitCode;

fn input_from(args: &[String]) -> Result<TaskInput, String> {
    if args.is_empty() {
        return Ok(example_input());
    }
    let mut expenses = Vec::new();
    for (index, spec) in args.iter().enumerate() {
        let (category, cents) = spec
            .split_once(':')
            .ok_or_else(|| format!("expense `{spec}` must be category:cents"))?;
        let amount_cents = cents
            .parse::<i64>()
            .map_err(|_| format!("expense amount `{cents}` is not an integer number of cents"))?;
        expenses.push(Expense {
            id: format!("custom-{:03}", index + 1),
            vendor: format!("vendor-{:03}", index + 1),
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

/// Human control: anything but "y" stops the agents before that stage.
fn ask_person(stage: &str) -> bool {
    println!("Allow the {stage} stage? [y/N]");
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer).is_ok() && answer.trim().eq_ignore_ascii_case("y")
}

fn main_result(args: &[String]) -> Result<(), String> {
    let command = args.first().map(String::as_str).unwrap_or("demo");
    match command {
        "demo" => {
            let mut network = demo_network();
            print_profiles(&network);
            let step = args.get(1).map(String::as_str) == Some("--step");
            if step {
                network.require_approval(ask_person);
            }
            let result = network.run_analysis(input_from(&args[if step { 2 } else { 1 }..])?)?;
            print_result(&result);
            println!("Seal check: {}", network.verify_result(&result));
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
                "unknown command `{other}`; use demo, stop, or attack"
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
