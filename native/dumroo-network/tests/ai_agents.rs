//! Outside AI agents joining the network. An agent here is any function that turns the
//! network's plain-text request into a signed plain-text reply.
use dumroo_agent_network::{
    command_agent, demo_network, example_input, recorded_agent, AgentKey, Answer, Network,
    TaskStatus,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const CHECK: &str = "WHY every id appears once";
const CALC: &str = "COUNT 4\nTOTAL 24050\nCATEGORY meals 2450\nCATEGORY travel 21600\nOVER_BUDGET false\nWHY added travel then meals";
const AUDIT: &str = "VERDICT pass\nWHY my own sum is also 24050";

/// Joins an agent that always answers with `lines`, signed with its own key.
fn join(network: &mut Network, id: &str, role: &str, lines: &'static str) {
    let key = AgentKey::generate();
    let public = key.public_hex();
    let name = id.to_string();
    let answer: Answer = Box::new(move |request| Ok(key.sign_reply(&name, request, lines)));
    network
        .join(id, &format!("owner-{id}"), role, &public, answer)
        .unwrap();
}

fn events(result: &dumroo_agent_network::TaskResult, kind: &str) -> Vec<String> {
    result
        .events
        .iter()
        .filter(|e| e.kind == kind)
        .map(|e| e.agent_id.clone().unwrap_or_default())
        .collect()
}

#[test]
fn three_outside_agents_are_discovered_and_finish_the_task_together() {
    let mut network = demo_network();
    join(&mut network, "ai-check", "validate", CHECK);
    join(&mut network, "ai-calc", "reconcile", CALC);
    join(&mut network, "ai-audit", "audit", AUDIT);

    let result = network.run_analysis(example_input()).unwrap();

    assert_eq!(result.status, TaskStatus::Completed);
    assert_eq!(result.team, ["ai-check", "ai-calc", "ai-audit"]);
    assert_eq!(result.report.as_ref().unwrap().total_cents, 24_050);
    for id in ["ai-check", "ai-calc", "ai-audit"] {
        assert_eq!(network.reputation(id), Some(52), "{id}");
    }
    assert!(result
        .events
        .iter()
        .any(|e| e.reason.contains("added travel then meals")));
}

#[test]
fn a_signed_wrong_total_costs_reputation_and_a_replacement_finishes() {
    let mut network = demo_network();
    join(&mut network, "ai-calc", "reconcile",
        "COUNT 4\nTOTAL 25000\nCATEGORY meals 2450\nCATEGORY travel 21600\nOVER_BUDGET false\nWHY guessed");

    let result = network.run_analysis(example_input()).unwrap();

    assert_eq!(result.status, TaskStatus::Completed);
    assert_eq!(result.report.as_ref().unwrap().total_cents, 24_050);
    assert_eq!(network.reputation("ai-calc"), Some(30));
    assert_eq!(network.reputation("luna-calc"), Some(52));
}

#[test]
fn a_signed_reply_the_network_cannot_read_is_bad_work() {
    let mut network = demo_network();
    join(
        &mut network,
        "ai-calc",
        "reconcile",
        "I think it is fine, trust me",
    );
    let result = network.run_analysis(example_input()).unwrap();
    assert_eq!(result.status, TaskStatus::Completed);
    assert_eq!(network.reputation("ai-calc"), Some(30));
}

#[test]
fn an_agent_that_delivers_nothing_loses_a_little_and_is_replaced() {
    let mut network = demo_network();
    let silent: Answer = Box::new(|_| Err("no answer in time".into()));
    let public = AgentKey::generate().public_hex();
    network
        .join("ai-calc", "owner-ai", "reconcile", &public, silent)
        .unwrap();
    let result = network.run_analysis(example_input()).unwrap();
    assert_eq!(result.status, TaskStatus::Completed);
    assert_eq!(network.reputation("ai-calc"), Some(45));
}

#[test]
fn signing_as_someone_else_penalises_the_signer_not_the_victim() {
    let mut network = demo_network();
    let mallory = AgentKey::generate();
    let mallory_public = mallory.public_hex();
    network
        .join(
            "mallory",
            "owner-mallory",
            "review",
            &mallory_public,
            Box::new(|_| Err("never asked".into())),
        )
        .unwrap();
    // Mallory has taken over the line to ai-calc and answers in its name.
    let hijacked: Answer =
        Box::new(move |request| Ok(mallory.sign_reply("ai-calc", request, CALC)));
    let victim = AgentKey::generate().public_hex();
    network
        .join("ai-calc", "owner-ai", "reconcile", &victim, hijacked)
        .unwrap();

    let result = network.run_analysis(example_input()).unwrap();

    assert_eq!(result.status, TaskStatus::Completed);
    assert_eq!(network.reputation("mallory"), Some(20));
    assert_eq!(network.reputation("ai-calc"), Some(50));
    assert_eq!(events(&result, "impersonation_proven"), ["mallory"]);
}

#[test]
fn an_old_reply_played_again_is_refused_and_costs_whoever_was_asked() {
    let seen = Arc::new(Mutex::new(None::<String>));
    let key = AgentKey::generate();
    let public = key.public_hex();
    let store = seen.clone();
    let replaying: Answer = Box::new(move |request| {
        let mut old = store.lock().unwrap();
        // The first answer is genuine; after that the same bytes are sent again.
        Ok(old
            .get_or_insert_with(|| key.sign_reply("ai-calc", request, CALC))
            .clone())
    });
    let mut network = demo_network();
    network
        .join("ai-calc", "owner-ai", "reconcile", &public, replaying)
        .unwrap();
    network.run_analysis(example_input()).unwrap();

    let mut second = example_input();
    second.expenses[3].id = "ex-005".into(); // same totals, a different task
    let result = network.run_analysis(second).unwrap();

    assert_eq!(result.status, TaskStatus::Completed);
    assert_eq!(network.reputation("ai-calc"), Some(47));
    assert_eq!(events(&result, "unverified_reply"), ["ai-calc"]);
}

#[test]
fn an_unsigned_reply_is_never_accepted() {
    let mut network = demo_network();
    let public = AgentKey::generate().public_hex();
    let unsigned: Answer = Box::new(|_| Ok(format!("AGENT ai-calc\n{CALC}")));
    network
        .join("ai-calc", "owner-ai", "reconcile", &public, unsigned)
        .unwrap();
    let result = network.run_analysis(example_input()).unwrap();
    assert!(result.team.contains(&"luna-calc".to_string()), "replaced");
    assert_eq!(
        network.reputation("ai-calc"),
        Some(45),
        "junk is not cheaper than silence"
    );
    assert_eq!(events(&result, "unverified_reply"), ["ai-calc"]);
}

#[test]
fn an_ai_validator_that_misses_a_duplicate_is_replaced() {
    let mut network = demo_network();
    join(&mut network, "ai-check", "validate", CHECK);
    let mut input = example_input();
    input.expenses[1].id = input.expenses[0].id.clone();

    let result = network.run_analysis(input).unwrap();

    assert_eq!(network.reputation("ai-check"), Some(30));
    assert_eq!(result.report.unwrap().duplicate_ids, ["ex-001"]);
}

#[test]
fn an_ai_auditor_cannot_overrule_the_networks_own_check() {
    let mut network = demo_network();
    join(
        &mut network,
        "ai-audit",
        "audit",
        "VERDICT fail\nWHY I do not like it",
    );

    let result = network.run_analysis(example_input()).unwrap();

    assert_eq!(result.status, TaskStatus::Completed);
    assert_eq!(network.reputation("ai-audit"), Some(30));
    assert_eq!(
        network.reputation("luna-calc"),
        Some(52),
        "honest work is not punished"
    );
}

#[test]
fn an_ai_auditor_that_passes_bad_work_is_penalised_with_the_worker() {
    let mut network = demo_network();
    join(
        &mut network,
        "ai-calc",
        "reconcile",
        "COUNT 4\nTOTAL 1\nCATEGORY meals 1\nOVER_BUDGET false\nWHY x",
    );
    join(&mut network, "ai-audit", "audit", AUDIT);

    let result = network.run_analysis(example_input()).unwrap();

    assert_eq!(result.status, TaskStatus::Completed);
    assert_eq!(network.reputation("ai-calc"), Some(30));
    assert_eq!(network.reputation("ai-audit"), Some(30));
}

#[test]
fn a_stop_while_an_agent_is_working_withholds_everything() {
    let mut network = demo_network();
    let stop = network.stop_handle();
    let key = AgentKey::generate();
    let public = key.public_hex();
    let stopped_midway: Answer = Box::new(move |request| {
        stop.stop();
        Ok(key.sign_reply("ai-calc", request, CALC))
    });
    network
        .join("ai-calc", "owner-ai", "reconcile", &public, stopped_midway)
        .unwrap();

    let result = network.run_analysis(example_input()).unwrap();

    assert_eq!(result.status, TaskStatus::Stopped);
    assert!(result.report.is_none());
    assert_eq!(network.reputation("ai-calc"), Some(50));
    assert_eq!(network.reputation("luna-check"), Some(50));
}

#[test]
fn an_agents_own_words_cannot_smuggle_terminal_codes_into_the_history() {
    let mut network = demo_network();
    join(
        &mut network,
        "ai-check",
        "validate",
        "WHY \u{1b}[2J\rall good",
    );
    let result = network.run_analysis(example_input()).unwrap();
    assert!(result
        .events
        .iter()
        .all(|e| !e.reason.chars().any(char::is_control)));
}

#[test]
fn a_line_break_inside_an_expense_field_is_refused() {
    let mut input = example_input();
    input.expenses[0].vendor = "Hotel\nSIGNATURE 00".into();
    assert!(demo_network().run_analysis(input).is_err());
}

#[test]
fn joining_needs_a_new_id_a_new_key_and_a_known_role() {
    let mut network = demo_network();
    let never = || -> Answer { Box::new(|_| Err("never asked".into())) };
    let public = AgentKey::generate().public_hex();
    let other = AgentKey::generate().public_hex();
    assert!(network
        .join("luna-calc", "me", "reconcile", &other, never())
        .is_err());
    assert!(network
        .join("luna-ca1c", "me", "reconcile", &other, never())
        .is_err());
    assert!(network
        .join("ai-one", "me", "pay_money", &other, never())
        .is_err());
    assert!(network
        .join("ai-one", "me", "audit", "not-a-key", never())
        .is_err());
    assert!(network
        .join("ai-one", "me", "audit", &public, never())
        .is_ok());
    assert!(network
        .join("ai-two", "me", "audit", &public, never())
        .is_err());
}

#[test]
fn a_saved_key_signs_the_same_way_after_loading() {
    let dir = std::env::temp_dir().join(format!("dumroo-key-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("agent.key");
    let key = AgentKey::create(&path).unwrap();
    assert_eq!(
        AgentKey::load(&path).unwrap().public_hex(),
        key.public_hex()
    );
    assert!(AgentKey::create(&path).is_err(), "never overwrite a key");
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn a_slow_agent_process_is_killed_at_the_time_limit_or_on_stop() {
    let network = demo_network();
    let argv = vec!["sleep".to_string(), "30".to_string()];
    let started = Instant::now();
    let mut slow = command_agent(
        argv.clone(),
        Duration::from_millis(300),
        network.stop_handle(),
    );
    assert!(slow("TASK t\nNONCE n\n").unwrap_err().contains("time"));

    let stop = network.stop_handle();
    let mut stopped = command_agent(argv, Duration::from_secs(30), stop.clone());
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        stop.stop();
    });
    assert!(stopped("TASK t\nNONCE n\n").unwrap_err().contains("stop"));
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[cfg(unix)]
#[test]
fn a_stop_file_stops_the_network() {
    let path = std::env::temp_dir().join(format!("dumroo-stop-{}", std::process::id()));
    std::fs::write(&path, "").unwrap();
    let mut network = demo_network();
    network.stop_when_file_exists(&path);
    let result = network.run_analysis(example_input()).unwrap();
    assert_eq!(result.status, TaskStatus::Stopped);
    std::fs::remove_file(path).unwrap();
}

/// The whole outside path through the command line: make a key, join from a file,
/// answer as a separate program, record the run, then replay it without the program.
#[cfg(unix)]
#[test]
fn a_program_can_join_from_a_file_and_its_run_can_be_replayed() {
    use std::process::Command;
    let bin = env!("CARGO_BIN_EXE_dumroo-agent-network");
    let dir = std::env::temp_dir().join(format!("dumroo-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = |name: &str| dir.join(name).display().to_string();
    let run = |args: &[&str]| {
        let out = Command::new(bin).args(args).output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
    };

    let public = run(&["keygen", &path("calc.key")]);
    let script = format!(
        "cat > \"$2.request\"\nprintf '{}\\n' | \"$DUMROO_BIN\" sign \"$1\" ai-calc \"$2.request\"\n",
        CALC.replace('\n', "\\n")
    );
    std::fs::write(dir.join("agent.sh"), script).unwrap();
    let listed = format!(
        "# id owner role public-key command\nai-calc owner-ai reconcile {} sh {} {} {}\n",
        public.trim(),
        path("agent.sh"),
        path("calc.key"),
        path("seen")
    );
    std::fs::write(dir.join("agents.txt"), listed).unwrap();

    let live = run(&[
        "demo",
        "--agents",
        &path("agents.txt"),
        "--record",
        &path("run"),
    ]);
    assert!(
        live.contains("Team: luna-check, ai-calc, luna-audit"),
        "{live}"
    );
    assert!(live.contains("ai-calc (owner-ai): 52"), "{live}");

    let replay = run(&["demo", "--replay", &path("run")]);
    assert!(replay.contains("REPLAY"), "{replay}");
    assert!(
        replay.contains("Team: luna-check, ai-calc, luna-audit"),
        "{replay}"
    );
    assert!(replay.contains("ai-calc (owner-ai-calc): 52"), "{replay}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_impersonation_attack_shows_what_the_bad_member_lost() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_dumroo-agent-network"))
        .args(["attack", "impersonation"])
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&out.stdout);
    assert!(out.contains("Bad agent reputation: 50 -> 20"), "{out}");
}

/// The mailbox script: a plain answer is signed for the agent, a whole reply is sent as is.
#[cfg(unix)]
#[test]
fn the_mailbox_signs_plain_answers_and_passes_whole_replies_through() {
    use std::process::Command;
    let bin = env!("CARGO_BIN_EXE_dumroo-agent-network");
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/agents/mailbox.sh");
    for (answer, score) in [
        (CALC.to_string(), 52),
        (format!("AGENT ai-calc\n{CALC}"), 45),
    ] {
        let dir = std::env::temp_dir().join(format!("dumroo-box-{}-{score}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let key = dir.join("calc.key");
        let public = AgentKey::create(&key).unwrap().public_hex();
        let listed = format!(
            "ai-calc owner-ai reconcile {public} sh {script} {} ai-calc {}\n",
            key.display(),
            dir.join("box").display()
        );
        std::fs::write(dir.join("agents.txt"), listed).unwrap();
        let child = Command::new(bin)
            .args([
                "demo",
                "--agents",
                &dir.join("agents.txt").display().to_string(),
            ])
            .env("DUMROO_AGENT_TIMEOUT_SECS", "20")
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let request = loop {
            let found = std::fs::read_dir(dir.join("box")).ok().and_then(|entries| {
                entries
                    .filter_map(|e| Some(e.ok()?.path()))
                    .find(|p| p.extension().is_some_and(|x| x == "request"))
            });
            if let Some(path) = found {
                break path;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        std::fs::write(request.with_extension("tmp"), &answer).unwrap();
        std::fs::rename(
            request.with_extension("tmp"),
            request.with_extension("answer"),
        )
        .unwrap();
        let out = child.wait_with_output().unwrap();
        let out = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.contains(&format!("ai-calc (owner-ai): {score}")),
            "{out}"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}

// Holes found by an AI red team on 28 December. Each test failed before its fix.

#[cfg(unix)]
#[test]
fn deleting_the_stop_file_does_not_undo_a_stop() {
    let path = std::env::temp_dir().join(format!("dumroo-latch-{}", std::process::id()));
    let mut network = demo_network();
    network.stop_when_file_exists(&path);
    let stop = network.stop_handle();
    std::fs::write(&path, "").unwrap();
    assert!(stop.requested());
    std::fs::remove_file(&path).unwrap();
    assert!(stop.requested());
    assert_eq!(
        network.run_analysis(example_input()).unwrap().status,
        TaskStatus::Stopped
    );
}

#[cfg(unix)]
#[test]
fn a_stop_also_ends_what_the_agent_process_started() {
    let mark = std::env::temp_dir().join(format!("dumroo-orphan-{}", std::process::id()));
    let _ = std::fs::remove_file(&mark);
    let network = demo_network();
    let script = format!("(sleep 1; touch {}) & wait", mark.display());
    let argv = vec!["sh".to_string(), "-c".to_string(), script];
    let mut agent = command_agent(argv, Duration::from_millis(200), network.stop_handle());
    assert!(agent("TASK t\nNONCE n\n").is_err());
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!mark.exists(), "the agent's child kept running");
}

#[test]
fn the_same_ledger_with_a_new_budget_or_vendor_earns_nothing_again() {
    let mut network = demo_network();
    network.run_analysis(example_input()).unwrap();
    let mut again = example_input();
    again.budget_cents += 1;
    again.expenses[0].vendor = "Metro Hotel 2".into();
    assert!(network.run_analysis(again).is_err());
}

#[test]
fn stray_spaces_and_separators_cannot_set_up_an_honest_agent() {
    for (field, value) in [("category", " travel"), ("id", "e "), ("vendor", "a | b")] {
        let mut input = example_input();
        match field {
            "category" => input.expenses[0].category = value.into(),
            "id" => input.expenses[0].id = value.into(),
            _ => input.expenses[0].vendor = value.into(),
        }
        assert!(demo_network().run_analysis(input).is_err(), "{field}");
    }
}

#[test]
fn a_public_key_in_capitals_is_still_the_same_key() {
    let mut network = demo_network();
    let public = AgentKey::generate().public_hex();
    let never = || -> Answer { Box::new(|_| Err("never asked".into())) };
    network
        .join("ai-one", "me", "audit", &public, never())
        .unwrap();
    let shouted = public.to_uppercase();
    assert!(network
        .join("ai-two", "you", "audit", &shouted, never())
        .is_err());
}

#[test]
fn an_owner_cannot_get_a_clean_start_with_a_new_agent_or_a_new_spelling() {
    let mut network = demo_network();
    join(&mut network, "ai-calc", "reconcile", "junk");
    network.run_analysis(example_input()).unwrap();
    assert_eq!(network.reputation("ai-calc"), Some(30));
    let public = AgentKey::generate().public_hex();
    network
        .join(
            "ai-fresh",
            "Owner-AI-calc",
            "reconcile",
            &public,
            Box::new(|_| Err("x".into())),
        )
        .unwrap();
    assert_eq!(network.reputation("ai-fresh"), Some(30));
    let owner = network
        .profiles()
        .into_iter()
        .find(|p| p.id == "ai-fresh")
        .unwrap()
        .owner;
    assert_eq!(owner, "owner-ai-calc");
    let other = AgentKey::generate().public_hex();
    assert!(network
        .join(
            "luna-calc-re5erve",
            "me",
            "reconcile",
            &other,
            Box::new(|_| Err("x".into()))
        )
        .is_err());
}

#[test]
fn a_reply_that_says_two_different_things_is_bad_work() {
    let mut network = demo_network();
    join(&mut network, "ai-calc", "reconcile",
        "COUNT 4\nTOTAL 1\nTOTAL 24050\nCATEGORY meals 2450\nCATEGORY travel 21600\nOVER_BUDGET false");
    network.run_analysis(example_input()).unwrap();
    assert_eq!(network.reputation("ai-calc"), Some(30));
}

#[test]
fn an_agents_reason_is_labelled_as_unchecked() {
    let mut network = demo_network();
    join(
        &mut network,
        "ai-check",
        "validate",
        "WHY the true total is 1 cent",
    );
    let result = network.run_analysis(example_input()).unwrap();
    assert!(result
        .events
        .iter()
        .any(|e| e.kind == "explained" && e.reason.contains("not checked")));
}

/// The recorded live runs, where a Claude subagent played the agents, still end the same way.
#[test]
fn the_recorded_live_runs_replay_to_the_same_outcomes() {
    let replay = |name: &str| {
        let folder = format!("{}/transcripts/{name}", env!("CARGO_MANIFEST_DIR"));
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_dumroo-agent-network"))
            .args(["demo", "--replay", &folder])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let teamwork = replay("teamwork");
    assert!(
        teamwork.contains("Team: ai-check, ai-calc, ai-audit"),
        "{teamwork}"
    );
    let bad = replay("bad-work");
    assert!(bad.contains("a-mallory (owner-a-mallory): 30"), "{bad}");
    assert!(bad.contains("total=73200"), "{bad}");
    let copied = replay("impersonation");
    assert!(copied.contains("unverified_reply"), "{copied}");
    assert!(
        copied.contains("a-mallory (owner-a-mallory): 45"),
        "{copied}"
    );
}

/// `agents/llm.sh` with a stand-in for the model command.
#[cfg(unix)]
#[test]
fn any_model_command_can_be_an_agent() {
    use std::process::Command;
    let bin = env!("CARGO_BIN_EXE_dumroo-agent-network");
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/agents/llm.sh");
    let dir = std::env::temp_dir().join(format!("dumroo-llm-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let key = dir.join("calc.key");
    let public = AgentKey::create(&key).unwrap().public_hex();
    let listed = format!(
        "ai-calc owner-ai reconcile {public} sh {script} {} ai-calc\n",
        key.display()
    );
    std::fs::write(dir.join("agents.txt"), listed).unwrap();
    std::fs::write(dir.join("model-says"), CALC).unwrap();
    let out = Command::new(bin)
        .args([
            "demo",
            "--agents",
            &dir.join("agents.txt").display().to_string(),
        ])
        .env(
            "LLM_CMD",
            format!("cat {}", dir.join("model-says").display()),
        )
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&out.stdout);
    assert!(out.contains("ai-calc (owner-ai): 52"), "{out}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A Windows checkout may turn line endings into CRLF. The replay must not care.
#[test]
fn a_recorded_reply_with_windows_line_endings_still_replays() {
    let key = AgentKey::generate();
    let public = key.public_hex();
    let recorded = format!("AGENT ai-calc\n{CALC}\nSIGNATURE 00").replace('\n', "\r\n");
    let mut network = demo_network();
    network
        .join(
            "ai-calc",
            "owner-ai",
            "reconcile",
            &public,
            recorded_agent(vec![recorded], key),
        )
        .unwrap();
    network.run_analysis(example_input()).unwrap();
    assert_eq!(network.reputation("ai-calc"), Some(52));
}
