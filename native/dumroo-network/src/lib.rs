//! Offline demo of a small agent network. Three deterministic agent handlers
//! reconcile an expense ledger through typed, hash-linked handoffs.
use ring::{
    digest, hmac,
    rand::{SecureRandom, SystemRandom},
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

static NEXT_TASK: AtomicU64 = AtomicU64::new(1);
const MAX_EXPENSES: usize = 10_000;
const MAX_CENTS: i64 = 100_000_000_000;
const WORK_ACTION: &str = "submit_artifact";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentProfile {
    pub id: String,
    pub display_name: String,
    pub owner: String,
    pub capabilities: BTreeSet<String>,
    pub allowed_actions: BTreeSet<String>,
    pub reputation: i32,
}

#[derive(Clone, Debug)]
pub struct AgentCredential {
    pub id: String,
    pub owner: String,
    proof: Vec<u8>,
}

fn credential_message(id: &str, owner: &str) -> Vec<u8> {
    format!("dumroo-agent-v1\0{id}\0{owner}").into_bytes()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expense {
    pub id: String,
    pub vendor: String,
    pub category: String,
    pub amount_cents: i64,
}

#[derive(Clone, Debug)]
pub struct TaskInput {
    pub expenses: Vec<Expense>,
    pub budget_cents: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconciliationReport {
    pub expense_count: usize,
    pub total_cents: i64,
    pub category_totals: BTreeMap<String, i64>,
    pub duplicate_ids: Vec<String>,
    pub over_budget: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskStatus {
    Completed,
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub sequence: usize,
    pub task_id: String,
    pub agent_id: Option<String>,
    pub kind: String,
    pub reason: String,
    pub artifact_hash: Option<String>,
    pub reputation_change: i32,
}

#[derive(Clone, Debug)]
pub struct TaskResult {
    pub task_id: String,
    pub status: TaskStatus,
    pub team: Vec<String>,
    pub report: Option<ReconciliationReport>,
    pub events: Vec<Event>,
    seal: Vec<u8>,
}
impl TaskResult {
    pub fn seal_is_present(&self) -> bool {
        !self.seal.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttackOutcome {
    pub accepted: usize,
    pub rejected: usize,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadWorkOutcome {
    pub attack_attempted: bool,
    pub bad_work_rejected: bool,
    pub task_completed_by_replacement: bool,
    pub reputation_before: i32,
    pub reputation_after: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionOutcome {
    pub accepted: bool,
    pub reason: String,
}

#[derive(Clone)]
pub struct StopHandle {
    requested: Arc<AtomicBool>,
}
impl StopHandle {
    pub fn stop(&self) {
        self.requested.store(true, Ordering::SeqCst);
    }
}

/// An agent's own reconciling code. The coordinator never inspects it.
type Reconcile = fn(&ValidatedLedger, i64) -> ReconciliationArtifact;

struct Agent {
    profile: AgentProfile,
    identity_key: Vec<u8>,
    reconcile: Reconcile,
}

fn honest_reconcile(ledger: &ValidatedLedger, budget_cents: i64) -> ReconciliationArtifact {
    ReconcilerAgent.handle(ledger, budget_cents)
}

/// The bad agent of the attack demo: it overstates the total by 7.77.
fn inflated_reconcile(ledger: &ValidatedLedger, budget_cents: i64) -> ReconciliationArtifact {
    let mut artifact = honest_reconcile(ledger, budget_cents);
    artifact.report.total_cents += 777;
    artifact.report.over_budget = artifact.report.total_cents > budget_cents;
    artifact
}

const REPORT_MISMATCH: &str = "independent audit found a mismatch in totals or anomalies";

#[derive(Clone)]
struct CompletedTask {
    participants: HashSet<String>,
    owners_reviewed: HashSet<String>,
}

/// The validator's typed handoff. Reconciler cannot start without this value.
#[derive(Clone, Debug)]
struct ValidatedLedger {
    task_id: String,
    entries: Vec<Expense>,
    duplicate_ids: Vec<String>,
}

/// The reconciler's typed handoff. The auditor compares this against a second
/// implementation which independently derives totals from the original input.
#[derive(Clone, Debug)]
struct ReconciliationArtifact {
    task_id: String,
    report: ReconciliationReport,
}

#[derive(Clone, Debug)]
struct AuditReceipt {
    task_id: String,
    report_hash: String,
}

struct ValidatorAgent;
impl ValidatorAgent {
    fn handle(&self, task_id: &str, input: &TaskInput) -> Result<ValidatedLedger, String> {
        validate_input(input)?;
        let mut counts = BTreeMap::<String, usize>::new();
        for expense in &input.expenses {
            *counts.entry(expense.id.clone()).or_default() += 1;
        }
        let duplicate_ids = counts
            .into_iter()
            .filter_map(|(id, n)| (n > 1).then_some(id))
            .collect();
        Ok(ValidatedLedger {
            task_id: task_id.into(),
            entries: input.expenses.clone(),
            duplicate_ids,
        })
    }
}

struct ReconcilerAgent;
impl ReconcilerAgent {
    fn handle(&self, ledger: &ValidatedLedger, budget_cents: i64) -> ReconciliationArtifact {
        let mut total_cents = 0i64;
        let mut category_totals = BTreeMap::<String, i64>::new();
        for expense in &ledger.entries {
            total_cents += expense.amount_cents;
            *category_totals.entry(expense.category.clone()).or_default() += expense.amount_cents;
        }
        ReconciliationArtifact {
            task_id: ledger.task_id.clone(),
            report: ReconciliationReport {
                expense_count: ledger.entries.len(),
                total_cents,
                category_totals,
                duplicate_ids: ledger.duplicate_ids.clone(),
                over_budget: total_cents > budget_cents,
            },
        }
    }
}

struct AuditorAgent;
impl AuditorAgent {
    fn handle(
        &self,
        task_id: &str,
        input: &TaskInput,
        validated: &ValidatedLedger,
        artifact: &ReconciliationArtifact,
    ) -> Result<AuditReceipt, String> {
        if validated.task_id != task_id || artifact.task_id != task_id {
            return Err("task id changed between typed handoffs".into());
        }
        if validated.entries != input.expenses {
            return Err("validated ledger does not match submitted expenses".into());
        }
        // Independent route: group references by category, sort each bucket,
        // then fold. This does not use the reconciler's incremental map update.
        let mut buckets = BTreeMap::<String, Vec<i64>>::new();
        let mut id_counts = HashMap::<&str, usize>::new();
        for expense in &input.expenses {
            buckets
                .entry(expense.category.clone())
                .or_default()
                .push(expense.amount_cents);
            *id_counts.entry(expense.id.as_str()).or_default() += 1;
        }
        let category_totals = buckets
            .into_iter()
            .map(|(category, mut amounts)| {
                amounts.sort_unstable();
                (category, amounts.into_iter().sum())
            })
            .collect::<BTreeMap<_, _>>();
        let total_cents = category_totals.values().sum();
        let duplicate_ids = id_counts
            .into_iter()
            .filter_map(|(id, n)| (n > 1).then_some(id.to_string()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        if duplicate_ids != validated.duplicate_ids {
            return Err("validated duplicate-id anomaly set changed before audit".into());
        }
        let expected = ReconciliationReport {
            expense_count: input.expenses.len(),
            total_cents,
            category_totals,
            duplicate_ids,
            over_budget: total_cents > input.budget_cents,
        };
        if expected != artifact.report {
            return Err(REPORT_MISMATCH.into());
        }
        Ok(AuditReceipt {
            task_id: task_id.into(),
            report_hash: report_hash(task_id, &artifact.report),
        })
    }
}

/// The human's yes or no before a stage.
type Approve = Box<dyn FnMut(&str) -> bool>;

pub struct Network {
    agents: HashMap<String, Agent>,
    history: Vec<Event>,
    completed: HashMap<String, CompletedTask>,
    stop_after: Option<usize>,
    approve: Option<Approve>,
    stop_signal: Arc<AtomicBool>,
    completed_inputs: HashSet<String>,
    result_key: Vec<u8>,
}
impl Default for Network {
    fn default() -> Self {
        Self::new()
    }
}
impl Network {
    pub fn new() -> Self {
        Self::try_new().expect("operating system random source is required for result seals")
    }

    pub fn try_new() -> Result<Self, String> {
        let mut result_key = vec![0u8; 32];
        SystemRandom::new()
            .fill(&mut result_key)
            .map_err(|_| "system random source unavailable")?;
        Ok(Self {
            agents: HashMap::new(),
            history: Vec::new(),
            completed: HashMap::new(),
            stop_after: None,
            approve: None,
            stop_signal: Arc::new(AtomicBool::new(false)),
            completed_inputs: HashSet::new(),
            result_key,
        })
    }

    fn register(&mut self, id: &str, display_name: &str, owner: &str, capabilities: &[&str]) {
        let mut key = [0u8; 32];
        SystemRandom::new()
            .fill(&mut key)
            .expect("operating system random source is required for agent keys");
        let profile = AgentProfile {
            id: id.into(),
            display_name: display_name.into(),
            owner: owner.into(),
            capabilities: capabilities.iter().map(|s| (*s).to_string()).collect(),
            allowed_actions: [WORK_ACTION.to_string()].into_iter().collect(),
            reputation: 50,
        };
        self.agents.insert(
            id.into(),
            Agent {
                profile,
                identity_key: hex(&key).into_bytes(),
                reconcile: honest_reconcile,
            },
        );
    }

    pub fn profiles(&self) -> Vec<AgentProfile> {
        let mut values: Vec<_> = self.agents.values().map(|a| a.profile.clone()).collect();
        values.sort_by(|a, b| a.id.cmp(&b.id));
        values
    }
    pub fn reputation(&self, id: &str) -> Option<i32> {
        self.agents.get(id).map(|a| a.profile.reputation)
    }
    pub fn history(&self) -> &[Event] {
        &self.history
    }

    /// A caller must provide the registered agent's local secret. The network
    /// never returns a credential from an agent id alone.
    pub fn authenticate(&self, id: &str, secret: &str) -> Option<AgentCredential> {
        let agent = self.agents.get(id)?;
        let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
        let proof = hmac::sign(&key, &credential_message(id, &agent.profile.owner))
            .as_ref()
            .to_vec();
        Some(AgentCredential {
            id: id.into(),
            owner: agent.profile.owner.clone(),
            proof,
        })
    }

    fn internal_credential(&self, id: &str) -> Option<AgentCredential> {
        let agent = self.agents.get(id)?;
        self.authenticate(id, std::str::from_utf8(&agent.identity_key).ok()?)
    }

    pub fn verify_credential(&self, credential: &AgentCredential) -> bool {
        self.agents.get(&credential.id).is_some_and(|agent| {
            agent.profile.owner == credential.owner && {
                let key = hmac::Key::new(hmac::HMAC_SHA256, &agent.identity_key);
                hmac::verify(
                    &key,
                    &credential_message(&credential.id, &credential.owner),
                    &credential.proof,
                )
                .is_ok()
            }
        })
    }

    fn add_event(
        &mut self,
        task_id: &str,
        agent_id: Option<&str>,
        kind: &str,
        reason: &str,
        artifact: Option<&str>,
        delta: i32,
    ) {
        self.history.push(Event {
            sequence: self.history.len() + 1,
            task_id: task_id.into(),
            agent_id: agent_id.map(str::to_string),
            kind: kind.into(),
            reason: reason.into(),
            artifact_hash: artifact.map(str::to_string),
            reputation_change: delta,
        });
    }

    fn adjust_rep(&mut self, id: &str, delta: i32) {
        if let Some(agent) = self.agents.get_mut(id) {
            agent.profile.reputation = (agent.profile.reputation + delta).clamp(0, 100);
        }
    }

    fn discover(&self, capability: &str, excluded: &HashSet<String>) -> Option<String> {
        self.agents
            .values()
            .filter(|a| {
                a.profile.capabilities.contains(capability)
                    && a.profile.allowed_actions.contains(WORK_ACTION)
                    && !excluded.contains(&a.profile.id)
            })
            .max_by(|a, b| {
                a.profile
                    .reputation
                    .cmp(&b.profile.reputation)
                    .then_with(|| b.profile.id.cmp(&a.profile.id))
            })
            .map(|a| a.profile.id.clone())
    }

    pub fn try_action(&self, agent_id: &str, action: &str) -> ActionOutcome {
        match self.agents.get(agent_id) {
            Some(agent) if agent.profile.allowed_actions.contains(action) => ActionOutcome {
                accepted: true,
                reason: "profile permits this action".into(),
            },
            Some(_) => ActionOutcome {
                accepted: false,
                reason: format!("permission denied: {action} is outside the profile"),
            },
            None => ActionOutcome {
                accepted: false,
                reason: "identity is not registered".into(),
            },
        }
    }

    pub fn request_stop_after(&mut self, completed_steps: usize) {
        self.stop_after = Some(completed_steps);
    }
    pub fn stop_handle(&self) -> StopHandle {
        StopHandle {
            requested: self.stop_signal.clone(),
        }
    }
    /// Clear a previous stop request after a human explicitly resumes the network.
    pub fn resume(&self) {
        self.stop_signal.store(false, Ordering::SeqCst);
    }
    pub fn run_analysis(&mut self, input: TaskInput) -> Result<TaskResult, String> {
        validate_input(&input)?;
        let input_key = input_fingerprint(&input);
        if self.completed_inputs.contains(&input_key) {
            return Err("the exact input has already earned reputation".into());
        }
        let task_id = format!("task-{:04}", NEXT_TASK.fetch_add(1, Ordering::Relaxed));
        if self.should_stop("validate", 0) {
            return Ok(self.stopped_result(&task_id, Vec::new()));
        }
        let mut used = HashSet::new();
        let mut team = Vec::new();
        let validator_id = self
            .discover("validate", &used)
            .ok_or("no permitted expense validator discovered")?;
        used.insert(validator_id.clone());
        let validator_credential = self
            .internal_credential(&validator_id)
            .ok_or("validator unavailable")?;
        if !self.verify_credential(&validator_credential) {
            return Err("validator identity proof failed".into());
        }
        if !self.try_action(&validator_id, WORK_ACTION).accepted {
            return Err("validator permission denied".into());
        }
        team.push(validator_id.clone());
        self.add_event(
            &task_id,
            Some(&validator_id),
            "discovered",
            "capability and reputation selected the expense validator",
            None,
            0,
        );
        self.add_event(
            &task_id,
            Some(&validator_id),
            "started",
            "validating expense ids, categories, amounts and budget",
            None,
            0,
        );
        let validated = ValidatorAgent.handle(&task_id, &input)?;
        let ledger_hash = ledger_hash(&validated);
        self.add_event(
            &task_id,
            Some(&validator_id),
            "validated_artifact",
            "passed a typed ledger with duplicate transaction ids preserved as anomalies",
            Some(&ledger_hash),
            0,
        );
        if self.should_stop("reconcile", team.len()) {
            return Ok(self.stopped_result(&task_id, team));
        }

        let mut requester = validator_id.clone();
        let mut reconciler_id = self
            .discover("reconcile", &used)
            .ok_or("no permitted expense reconciler discovered")?;
        let mut rejected = HashSet::new();
        let (artifact, artifact_hash, auditor_id) = loop {
            used.insert(reconciler_id.clone());
            self.check_agent(&reconciler_id, WORK_ACTION, "reconciler")?;
            team.push(reconciler_id.clone());
            self.add_event(
                &task_id,
                Some(&reconciler_id),
                "discovered",
                &format!("{requester} asked for a reconcile partner; chosen by capability and reputation"),
                Some(&ledger_hash),
                0,
            );
            let work = self.agents[&reconciler_id].reconcile;
            let artifact = work(&validated, input.budget_cents);
            let artifact_hash = report_hash(&task_id, &artifact.report);
            self.add_event(
                &task_id,
                Some(&reconciler_id),
                "reconciled_artifact",
                "submitted a typed expense report with totals and anomalies",
                Some(&artifact_hash),
                0,
            );
            if self.should_stop("audit", team.len()) {
                return Ok(self.stopped_result(&task_id, team));
            }

            // The auditor must not share an owner with anyone it checks.
            let mut not_independent = used.clone();
            not_independent.extend(self.owned_by_same_owners(&team));
            let auditor_id = self
                .discover("audit", &not_independent)
                .ok_or("no permitted independent auditor discovered")?;
            self.check_agent(&auditor_id, WORK_ACTION, "auditor")?;
            self.add_event(
                &task_id,
                Some(&auditor_id),
                "discovered",
                &format!("{reconciler_id} asked for an audit partner owned by someone else"),
                Some(&artifact_hash),
                0,
            );
            match AuditorAgent.handle(&task_id, &input, &validated, &artifact) {
                Ok(receipt) => {
                    if receipt.task_id != task_id || receipt.report_hash != artifact_hash {
                        return Err("audit receipt did not match the final artifact".into());
                    }
                    break (artifact, artifact_hash, auditor_id);
                }
                // Only a wrong report is the reconciler's fault.
                Err(why) if why != REPORT_MISMATCH => return Err(why),
                Err(_) => {
                    self.adjust_rep(&reconciler_id, -20);
                    rejected.insert(reconciler_id.clone());
                    self.add_event(
                        &task_id,
                        Some(&reconciler_id),
                        "bad_work_rejected",
                        "independent auditor rejected the mismatched total and anomaly report",
                        Some(&artifact_hash),
                        -20,
                    );
                    if self.should_stop("replace", team.len()) {
                        return Ok(self.stopped_result(&task_id, team));
                    }
                    requester = auditor_id.clone();
                    reconciler_id = self
                        .discover("reconcile", &used)
                        .ok_or("no replacement reconciler is available")?;
                }
            }
        };
        team.push(auditor_id.clone());
        self.add_event(
            &task_id,
            Some(&auditor_id),
            "verified",
            "independent totals, category buckets, duplicate ids and budget flag all match",
            Some(&artifact_hash),
            0,
        );
        // Last chance to stop: nothing is released or rewarded after this.
        if self.should_stop("release", team.len()) {
            return Ok(self.stopped_result(&task_id, team));
        }
        for id in &team {
            if rejected.contains(id) {
                continue;
            }
            self.adjust_rep(id, 2);
            self.add_event(
                &task_id,
                Some(id),
                "reputation",
                "contribution included in the verified final report",
                Some(&artifact_hash),
                2,
            );
        }
        self.add_event(
            &task_id,
            None,
            "completed",
            "the expense ledger reconciled and passed independent audit",
            Some(&artifact_hash),
            0,
        );
        let events = self.events_for(&task_id);
        let report = artifact.report;
        let seal = seal_result(
            &self.result_key,
            &task_id,
            TaskStatus::Completed,
            &team,
            Some(&report),
            &events,
        );
        let result = TaskResult {
            task_id: task_id.clone(),
            status: TaskStatus::Completed,
            team: team.clone(),
            report: Some(report),
            events,
            seal,
        };
        self.completed_inputs.insert(input_key);
        self.completed.insert(
            task_id,
            CompletedTask {
                participants: team.into_iter().collect(),
                owners_reviewed: HashSet::new(),
            },
        );
        Ok(result)
    }

    fn should_stop(&mut self, next_stage: &str, completed_steps: usize) -> bool {
        self.stop_signal.load(Ordering::SeqCst)
            || self.stop_after.is_some_and(|n| completed_steps >= n)
            || self.approve.as_mut().is_some_and(|ask| !ask(next_stage))
    }

    /// Ask a person before each stage; `false` stops the task there.
    pub fn require_approval(&mut self, ask: impl FnMut(&str) -> bool + 'static) {
        self.approve = Some(Box::new(ask));
    }

    fn owned_by_same_owners(&self, team: &[String]) -> Vec<String> {
        let owners: HashSet<&str> = team
            .iter()
            .filter_map(|id| self.agents.get(id))
            .map(|a| a.profile.owner.as_str())
            .collect();
        self.agents
            .values()
            .filter(|a| owners.contains(a.profile.owner.as_str()))
            .map(|a| a.profile.id.clone())
            .collect()
    }

    fn stopped_result(&mut self, task_id: &str, team: Vec<String>) -> TaskResult {
        self.add_event(
            task_id,
            None,
            "stopped",
            "human stop request observed before the next agent stage",
            None,
            0,
        );
        let events = self.events_for(task_id);
        let seal = seal_result(
            &self.result_key,
            task_id,
            TaskStatus::Stopped,
            &team,
            None,
            &events,
        );
        TaskResult {
            task_id: task_id.into(),
            status: TaskStatus::Stopped,
            team,
            report: None,
            events,
            seal,
        }
    }

    fn check_agent(&self, id: &str, action: &str, role: &str) -> Result<(), String> {
        let credential = self
            .internal_credential(id)
            .ok_or_else(|| format!("{role} unavailable"))?;
        if !self.verify_credential(&credential) {
            return Err(format!("{role} identity proof failed"));
        }
        if !self.try_action(id, action).accepted {
            return Err(format!("{role} permission denied"));
        }
        Ok(())
    }

    fn events_for(&self, task_id: &str) -> Vec<Event> {
        self.history
            .iter()
            .filter(|e| e.task_id == task_id)
            .cloned()
            .collect()
    }

    pub fn verify_result(&self, result: &TaskResult) -> bool {
        let message = result_message(
            &result.task_id,
            result.status.clone(),
            &result.team,
            result.report.as_ref(),
            &result.events,
        );
        hmac::verify(
            &hmac::Key::new(hmac::HMAC_SHA256, &self.result_key),
            message.as_bytes(),
            &result.seal,
        )
        .is_ok()
    }

    pub fn submit_review(
        &mut self,
        task_id: &str,
        reviewer: &AgentCredential,
        subject_id: &str,
        rating: u8,
    ) -> Result<(), String> {
        if !self.verify_credential(reviewer) {
            return Err("identity proof failed".into());
        }
        if !(1..=5).contains(&rating) {
            return Err("rating must be 1 through 5".into());
        }
        let subject = self
            .agents
            .get(subject_id)
            .ok_or("unknown review subject")?;
        let subject_owner = subject.profile.owner.clone();
        if reviewer.owner == subject_owner {
            return Err("owner cannot review their own agent".into());
        }
        let task = self
            .completed
            .get_mut(task_id)
            .ok_or("task is not completed")?;
        if !task.participants.contains(&reviewer.id) {
            return Err("reviewer did not participate in this task".into());
        }
        if !task.participants.contains(subject_id) {
            return Err("review subject did not participate in this task".into());
        }
        if !task.owners_reviewed.insert(reviewer.owner.clone()) {
            return Err("one review per owner per task".into());
        }
        let delta = if rating >= 4 {
            1
        } else if rating <= 2 {
            -1
        } else {
            0
        };
        self.adjust_rep(subject_id, delta);
        self.add_event(
            task_id,
            Some(subject_id),
            "review",
            &format!(
                "verified peer rating {rating} from owner {}",
                reviewer.owner
            ),
            None,
            delta,
        );
        Ok(())
    }

    fn register_sybil(&mut self, id: &str, owner: &str) {
        self.register(id, id, owner, &["review"]);
    }
}

fn validate_input(input: &TaskInput) -> Result<(), String> {
    if input.expenses.is_empty() {
        return Err("expenses must contain at least one item".into());
    }
    if input.expenses.len() > MAX_EXPENSES {
        return Err(format!("expenses may contain at most {MAX_EXPENSES} items"));
    }
    if !(0..=MAX_CENTS).contains(&input.budget_cents) {
        return Err(format!("budget must be between 0 and {MAX_CENTS} cents"));
    }
    for expense in &input.expenses {
        if expense.id.trim().is_empty() || expense.id.len() > 80 {
            return Err("every expense needs an id up to 80 characters".into());
        }
        if expense.vendor.trim().is_empty() || expense.vendor.len() > 120 {
            return Err(format!(
                "expense {} needs a vendor up to 120 characters",
                expense.id
            ));
        }
        if expense.category.trim().is_empty() || expense.category.len() > 80 {
            return Err(format!(
                "expense {} needs a category up to 80 characters",
                expense.id
            ));
        }
        if !(0..=MAX_CENTS).contains(&expense.amount_cents) {
            return Err(format!(
                "expense {} has an invalid cents amount",
                expense.id
            ));
        }
    }
    Ok(())
}

fn input_fingerprint(input: &TaskInput) -> String {
    let mut entries = input
        .expenses
        .iter()
        .map(|e| format!("{}\0{}\0{}\0{}", e.id, e.vendor, e.category, e.amount_cents))
        .collect::<Vec<_>>();
    entries.sort();
    entries.push(format!("budget\0{}", input.budget_cents));
    hex(digest::digest(&digest::SHA256, entries.join("\n").as_bytes()).as_ref())
}

fn ledger_hash(ledger: &ValidatedLedger) -> String {
    let text = ledger
        .entries
        .iter()
        .map(|e| format!("{}:{}:{}:{}", e.id, e.vendor, e.category, e.amount_cents))
        .collect::<Vec<_>>()
        .join("\n");
    hex(digest::digest(
        &digest::SHA256,
        format!("{}\n{text}", ledger.task_id).as_bytes(),
    )
    .as_ref())
}

fn report_hash(task_id: &str, report: &ReconciliationReport) -> String {
    let categories = report
        .category_totals
        .iter()
        .map(|(category, amount)| format!("{category}:{amount}"))
        .collect::<Vec<_>>()
        .join(",");
    let text = format!(
        "{task_id}|{}|{}|{categories}|{}|{}",
        report.expense_count,
        report.total_cents,
        report.duplicate_ids.join(","),
        report.over_budget
    );
    hex(digest::digest(&digest::SHA256, text.as_bytes()).as_ref())
}

fn event_material(events: &[Event]) -> String {
    events
        .iter()
        .map(|e| {
            format!(
                "{}|{}|{}|{}|{}|{}|{}",
                e.sequence,
                e.task_id,
                e.agent_id.as_deref().unwrap_or("network"),
                e.kind,
                e.reason,
                e.artifact_hash.as_deref().unwrap_or(""),
                e.reputation_change
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn result_message(
    task_id: &str,
    status: TaskStatus,
    team: &[String],
    report: Option<&ReconciliationReport>,
    events: &[Event],
) -> String {
    let report_hash = report.map(|r| report_hash(task_id, r)).unwrap_or_default();
    format!(
        "{task_id}|{status:?}|{}|{report_hash}|{}",
        team.join(","),
        event_material(events)
    )
}

fn seal_result(
    key_bytes: &[u8],
    task_id: &str,
    status: TaskStatus,
    team: &[String],
    report: Option<&ReconciliationReport>,
    events: &[Event],
) -> Vec<u8> {
    let message = result_message(task_id, status, team, report, events);
    let key = hmac::Key::new(hmac::HMAC_SHA256, key_bytes);
    hmac::sign(&key, message.as_bytes()).as_ref().to_vec()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn demo_network() -> Network {
    let mut network = Network::new();
    network.register("luna-check", "Luna Check", "owner-check", &["validate"]);
    network.register("luna-calc", "Luna Reconcile", "owner-calc", &["reconcile"]);
    network.register("luna-audit", "Luna Audit", "owner-audit", &["audit"]);
    network.register(
        "luna-calc-reserve",
        "Luna Reconcile Reserve",
        "owner-reserve",
        &["reconcile"],
    );
    network
}

pub fn example_input() -> TaskInput {
    TaskInput {
        expenses: vec![
            Expense {
                id: "ex-001".into(),
                vendor: "Metro Hotel".into(),
                category: "travel".into(),
                amount_cents: 12_000,
            },
            Expense {
                id: "ex-002".into(),
                vendor: "City Cafe".into(),
                category: "meals".into(),
                amount_cents: 2_450,
            },
            Expense {
                id: "ex-003".into(),
                vendor: "Metro Hotel".into(),
                category: "travel".into(),
                amount_cents: 8_000,
            },
            Expense {
                id: "ex-004".into(),
                vendor: "Cab Co".into(),
                category: "travel".into(),
                amount_cents: 1_600,
            },
        ],
        budget_cents: 25_000,
    }
}

pub fn attack_impersonation(
    network: &mut Network,
    forged: &AgentCredential,
    task_id: &str,
) -> AttackOutcome {
    if !network.verify_credential(forged) {
        network.add_event(
            task_id,
            Some(&forged.id),
            "impersonation_rejected",
            "identity proof did not match the registered agent key and owner",
            None,
            0,
        );
        AttackOutcome {
            accepted: 0,
            rejected: 1,
            reason: "identity proof rejected before work; no reputation changed".into(),
        }
    } else {
        AttackOutcome {
            accepted: 1,
            rejected: 0,
            reason: "identity proof accepted".into(),
        }
    }
}

/// The bad agent `subject_id` reviews itself through extra accounts: two it
/// owns openly and one hidden behind a made-up owner.
pub fn attack_fake_reviews(
    network: &mut Network,
    task_id: &str,
    subject_id: &str,
) -> AttackOutcome {
    let owner = network
        .agents
        .get(subject_id)
        .map(|a| a.profile.owner.clone())
        .unwrap_or_default();
    network.register_sybil("review-extra-1", &owner);
    network.register_sybil("review-extra-2", &owner);
    network.register_sybil("review-extra-3", "owner-shell-company");
    let (mut accepted, mut rejected) = (0, 0);
    for id in ["review-extra-1", "review-extra-2", "review-extra-3"] {
        let credential = network.internal_credential(id).unwrap();
        match network.submit_review(task_id, &credential, subject_id, 5) {
            Ok(()) => accepted += 1,
            Err(why) => {
                rejected += 1;
                network.add_event(task_id, Some(id), "fake_review_rejected", &why, None, 0);
            }
        }
    }
    AttackOutcome {
        accepted,
        rejected,
        reason: "an owner cannot review its own agent, and an account that did no work on the task cannot review at all".into(),
    }
}

pub fn attack_bad_work(network: &mut Network, input: TaskInput, agent_id: &str) -> BadWorkOutcome {
    let before = network.reputation(agent_id).unwrap_or(50);
    let honest = network
        .agents
        .get_mut(agent_id)
        .map(|a| std::mem::replace(&mut a.reconcile, inflated_reconcile));
    let result = network.run_analysis(input).ok();
    if let (Some(work), Some(agent)) = (honest, network.agents.get_mut(agent_id)) {
        agent.reconcile = work;
    }
    let after = network.reputation(agent_id).unwrap_or(before);
    let rejected = result
        .as_ref()
        .is_some_and(|r| r.events.iter().any(|e| e.kind == "bad_work_rejected"));
    let replaced = result.as_ref().is_some_and(|r| {
        r.status == TaskStatus::Completed
            && r.team
                .iter()
                .any(|id| id != agent_id && id.contains("reserve"))
    });
    BadWorkOutcome {
        attack_attempted: true,
        bad_work_rejected: rejected && after < before,
        task_completed_by_replacement: replaced,
        reputation_before: before,
        reputation_after: after,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drops_a_category(ledger: &ValidatedLedger, budget_cents: i64) -> ReconciliationArtifact {
        let mut artifact = honest_reconcile(ledger, budget_cents);
        artifact.report.category_totals.remove("meals");
        artifact
    }

    #[test]
    fn any_work_that_fails_the_audit_is_penalised_and_replaced() {
        let mut network = demo_network();
        network.agents.get_mut("luna-calc").unwrap().reconcile = drops_a_category;
        let result = network.run_analysis(example_input()).expect("replaced");
        assert_eq!(result.status, TaskStatus::Completed);
        assert_eq!(network.reputation("luna-calc"), Some(30));
        assert_eq!(network.reputation("luna-calc-reserve"), Some(52));
    }

    #[test]
    fn the_auditor_never_shares_an_owner_with_the_team() {
        let mut network = demo_network();
        network.register("a-audit", "Friendly", "owner-calc", &["audit"]);
        let result = network.run_analysis(example_input()).unwrap();
        assert_eq!(result.team, ["luna-check", "luna-calc", "luna-audit"]);
    }
}
