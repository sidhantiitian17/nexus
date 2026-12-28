use dumroo_agent_network::{
    attack_bad_work, attack_fake_reviews, attack_impersonation, demo_network, example_input,
    Expense, TaskInput, TaskStatus,
};

fn input() -> TaskInput {
    TaskInput {
        expenses: vec![
            Expense {
                id: "tx-1".into(),
                vendor: "Rail".into(),
                category: "travel".into(),
                amount_cents: 12_000,
            },
            Expense {
                id: "tx-2".into(),
                vendor: "Cafe".into(),
                category: "meals".into(),
                amount_cents: 2_450,
            },
            Expense {
                id: "tx-3".into(),
                vendor: "Cab".into(),
                category: "travel".into(),
                amount_cents: 1_600,
            },
            Expense {
                id: "tx-4".into(),
                vendor: "Hotel".into(),
                category: "travel".into(),
                amount_cents: 8_000,
            },
        ],
        budget_cents: 25_000,
    }
}

#[test]
fn autonomous_discovery_runs_three_typed_expense_agents() {
    let mut network = demo_network();
    let result = network
        .run_analysis(input())
        .expect("expense task should finish");
    let report = result.report.as_ref().unwrap();
    assert_eq!(result.status, TaskStatus::Completed);
    assert_eq!(result.team, ["luna-check", "luna-calc", "luna-audit"]);
    assert_eq!(report.expense_count, 4);
    assert_eq!(report.total_cents, 24_050);
    assert_eq!(report.category_totals["travel"], 21_600);
    assert!(!report.over_budget);
    assert!(result.events.iter().any(|e| e.kind == "validated_artifact"));
    assert!(result
        .events
        .iter()
        .any(|e| e.kind == "reconciled_artifact"));
    assert!(result.events.iter().any(|e| e.kind == "verified"));
}

#[test]
fn detects_duplicate_expenses_and_budget_overrun_as_anomalies() {
    let mut task = input();
    task.expenses[1].id = "tx-1".into();
    task.budget_cents = 20_000;
    let mut network = demo_network();
    let result = network.run_analysis(task).unwrap();
    let report = result.report.unwrap();
    assert_eq!(report.duplicate_ids, vec!["tx-1"]);
    assert!(report.over_budget);
}

#[test]
fn profiles_show_owner_capabilities_and_allowed_actions() {
    let network = demo_network();
    let profiles = network.profiles();
    assert!(profiles.len() >= 3);
    assert!(profiles.iter().all(|p| !p.owner.is_empty()));
    assert!(profiles
        .iter()
        .any(|p| p.capabilities.contains("reconcile")));
    assert!(profiles
        .iter()
        .all(|p| p.allowed_actions.contains("submit_artifact")));
}

#[test]
fn impersonation_is_rejected_and_id_only_cannot_mint_a_credential() {
    let mut network = demo_network();
    let before = network.reputation("luna-calc").unwrap();
    assert!(network
        .authenticate("luna-calc", "wrong-secret")
        .is_some_and(|c| !network.verify_credential(&c)));
    let forged = network.authenticate("luna-calc", "forged-secret").unwrap();
    let result = attack_impersonation(&mut network, &forged, "attack-impersonation");
    assert_eq!(result.accepted, 0);
    assert_eq!(network.reputation("luna-calc"), Some(before));
    assert!(result.reason.contains("identity"));
}

#[test]
fn fake_reviews_from_extra_accounts_leave_reputation_unchanged() {
    let mut network = demo_network();
    let task = network.run_analysis(example_input()).unwrap();
    let before = network.reputation("luna-calc").unwrap();
    let result = attack_fake_reviews(&mut network, &task.task_id, "luna-calc");
    assert_eq!(result.accepted, 0);
    assert_eq!(result.rejected, 3);
    assert_eq!(network.reputation("luna-calc"), Some(before));
}

#[test]
fn bad_work_fails_independent_audit_and_replacement_finishes() {
    let mut network = demo_network();
    let result = attack_bad_work(&mut network, input(), "luna-calc");
    assert!(result.attack_attempted);
    assert!(result.bad_work_rejected);
    assert!(result.task_completed_by_replacement);
    assert!(result.reputation_after < result.reputation_before);
}

#[test]
fn human_stop_is_checked_between_agent_stages() {
    let mut network = demo_network();
    network.request_stop_after(1);
    let result = network.run_analysis(input()).unwrap();
    assert_eq!(result.status, TaskStatus::Stopped);
    assert_eq!(result.team, ["luna-check"]);
    assert!(result.report.is_none());
    assert!(result.events.iter().any(|e| e.kind == "stopped"));
}

#[test]
fn stop_handle_can_cancel_before_the_first_agent_stage() {
    let mut network = demo_network();
    network.stop_handle().stop();
    // A pre-start emergency stop prevents the validator from starting.
    let result = network.run_analysis(input()).unwrap();
    assert_eq!(result.status, TaskStatus::Stopped);
    assert!(result.team.is_empty());
}

#[test]
fn action_permissions_are_enforced() {
    let network = demo_network();
    let result = network.try_action("luna-check", "transfer_money");
    assert!(!result.accepted);
    assert!(result.reason.contains("permission"));
}

#[test]
fn signed_result_covers_report_and_visible_history() {
    let mut network = demo_network();
    let mut result = network.run_analysis(input()).unwrap();
    assert!(network.verify_result(&result));
    result.events[0].reason.push_str(" tampered");
    assert!(!network.verify_result(&result));
}

#[test]
fn exact_successful_input_cannot_be_replayed_for_reputation() {
    let mut network = demo_network();
    network.run_analysis(input()).unwrap();
    assert!(network
        .run_analysis(input())
        .unwrap_err()
        .contains("already earned reputation"));
}

#[test]
fn invalid_task_input_is_rejected_before_discovery() {
    let mut network = demo_network();
    let error = network
        .run_analysis(TaskInput {
            expenses: vec![],
            budget_cents: 0,
        })
        .unwrap_err();
    assert!(error.contains("expenses"));
}

#[test]
fn no_identity_key_is_written_in_the_source() {
    let network = demo_network();
    let guess = network
        .authenticate("luna-calc", "luna-calc-local-key")
        .unwrap();
    assert!(!network.verify_credential(&guess));
}

#[test]
fn a_stop_after_the_audit_still_withholds_the_report() {
    let mut network = demo_network();
    network.request_stop_after(3);
    let result = network.run_analysis(input()).unwrap();
    assert_eq!(result.status, TaskStatus::Stopped);
    assert!(result.report.is_none());
    assert_eq!(network.reputation("luna-calc"), Some(50));
}

fn cli(args: &[&str], stdin: &str) -> String {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new(env!("CARGO_BIN_EXE_dumroo-agent-network"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
}

#[test]
fn a_person_can_stop_the_agents_between_stages() {
    let out = cli(&["demo", "--step"], "y\nn\n");
    assert!(out.contains("Stopped"), "{out}");
    assert!(!out.contains("reconciled_artifact"), "{out}");
}

#[test]
fn the_impersonator_claims_the_real_owner_and_fails_on_the_key() {
    let out = cli(&["attack", "impersonation"], "");
    assert!(
        out.contains("Claimed: luna-calc owned by owner-calc"),
        "{out}"
    );
    assert!(out.contains("Rejected: 1"), "{out}");
}

#[test]
fn the_fake_review_report_shows_the_attack_changing_nothing() {
    let out = cli(&["attack", "fake-reviews"], "");
    assert!(out.contains("Accepted: 0\nRejected: 3"), "{out}");
    assert!(out.contains("Target reputation: 52 -> 52"), "{out}");
}
