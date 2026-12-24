//! Declarative self-extending module packets (first slice).
//!
//! A packet is data only: bounded identifiers, typed input references,
//! exact-origin permissions, a budget/expiry envelope and a fixed
//! vocabulary of workflow steps. There is no free-text field and no
//! code execution path in this module: installing, verifying or
//! exporting a packet never runs arbitrary code, never books, never
//! pays and never touches a live account. Verification is a
//! deterministic fake-data simulator; any external submit/payment
//! outcome is reported `unknown`, never live success.
//!
//! Privacy, stated honestly: the schema cannot carry literal personal
//! values (inputs are typed references only) and `parse_packet`
//! rejects obvious email/phone/secret/canary-shaped strings. That is
//! a structural guard, not a privacy guarantee: a determined author
//! could still encode meaning in choices of ids/origins, which is why
//! contribution export requires explicit consent plus an exact
//! preview-hash match, and premium/private packets cannot export.
//!
//! APISPEC-09: a packet may carry an optional `api_spec` binding
//! (spec/replay hashes, signer pubkey, signature, expiry). Local
//! install allows an unsigned/expired binding (local dev), but
//! every library path — export, auto-contribute, library
//! list/install/proof — fail-closes unless the binding is signed,
//! signature-valid over both hashes, and unexpired. There is no
//! library opt-out. A packet with no `api_spec` binding is a
//! no-spec workflow and is unchanged.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const MAX_PACKET_BYTES: usize = 256 * 1024;
pub const EXAMPLE_TICKET_JSON: &str =
    include_str!("../../examples/modules/india-timed-ticket.json");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Category {
    TravelTicket,
    Document,
    Spreadsheet,
    Dashboard,
    Prototype,
    JobApplication,
    Research,
    Image,
    CustomWorkflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Visibility {
    Private,
    Shareable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Tier {
    PremiumPrivate,
    FreeContribution,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum InputKind {
    TextRef,
    SecretRef,
    Date,
    StationCode,
    MoneyMinor,
    Count,
    Choice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Schedule,
    Observe,
    Fill,
    Submit,
    PayWithinCap,
    AccountAccess,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(clippy::upper_case_acronyms)] // ISO currency codes are the wire format
pub enum Currency {
    INR,
    USD,
    EUR,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum DataClass {
    TravelDetails,
    IdentityRef,
    PaymentAuthorization,
    ContactRef,
    DocumentRef,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum StepOp {
    ScheduleAt,
    RequireAccountPermission,
    CheckWalletCap,
    PrepareForm,
    SubmitWithinPermission,
    StopForUser,
    VerifyResult,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum StopReason {
    Otp,
    Captcha,
    PaymentConfirmation,
    OutsidePermission,
    UnknownResult,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SuccessCondition {
    AllStepsCompleted,
    PreparedNotBooked,
    ExternalResultUnknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SuccessOutcome {
    PreparedNotBooked,
    Unknown,
    CompletedLocal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub name: String,
    pub kind: InputKind,
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    pub currency: Currency,
    pub max_minor: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Permissions {
    pub origins: Vec<String>,
    pub actions: Vec<Action>,
    pub budget: Option<Budget>,
    pub expires_at_unix: u64,
    pub data_classes: Vec<DataClass>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub op: StepOp,
    pub input: Option<String>,
    pub action: Option<Action>,
    pub reason: Option<StopReason>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Success {
    pub condition: SuccessCondition,
    pub outcome: SuccessOutcome,
}

/// APISPEC-09 api-spec binding carried by a module packet.
/// Hashes/signature are hex; signer/signature/expiry are optional
/// in the schema so a local-dev packet can exist unsigned, but
/// library paths require all three (see
/// `validate_api_spec_library_gate`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiSpecBinding {
    pub spec_sha256: String,
    pub replay_sha256: String,
    pub signer_pubkey: Option<String>,
    pub signature: Option<String>,
    pub expires_at_unix: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Packet {
    pub schema_version: u32,
    pub id: String,
    pub version: String,
    pub category: Category,
    pub visibility: Visibility,
    pub tier: Tier,
    pub inputs: Vec<Input>,
    pub permissions: Permissions,
    pub steps: Vec<Step>,
    pub success: Success,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_spec: Option<ApiSpecBinding>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledModule {
    pub id: String,
    pub version: String,
    pub category: Category,
    pub visibility: Visibility,
    pub tier: Tier,
    pub enabled: bool,
    pub sha256: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LibraryEntry {
    pub id: String,
    pub version: String,
    pub category: Category,
    pub visibility: Visibility,
    pub tier: Tier,
    pub sha256: String,
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum VerificationStatus {
    Success,
    Failure,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Verification {
    pub status: VerificationStatus,
    pub checks: Vec<String>,
    pub errors: Vec<String>,
    pub outcome: String,
}

pub const FREE_CONTRIBUTION_CONSENT_TEXT_VERSION: u32 = 1;
pub const FREE_CONTRIBUTION_CONSENT_TEXT: &str = "Free plan: safal workflow ka sirf kaam karne ka tareeka, private details ke bina, Nexus free library mein automatically jayega. Paid plan ka workflow private rahega. Consent kabhi bhi wapas liya ja sakta hai.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ConsentScope {
    FreeContributionAutoLibrary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsentRecord {
    pub schema_version: u32,
    pub scope: ConsentScope,
    pub granted: bool,
    pub granted_at_unix: Option<u64>,
    pub revoked_at_unix: Option<u64>,
    pub consent_text_version: u32,
    pub consent_text_sha256: String,
    pub record_sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkflowOutcome {
    Success,
    Failure,
    Unknown,
    StoppedForUser,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuccessReceipt {
    pub schema_version: u32,
    pub module_id: String,
    pub version: String,
    pub packet_sha256: String,
    pub outcome: WorkflowOutcome,
    pub verification_status: VerificationStatus,
    pub verification_outcome: String,
    pub completed_at_unix: u64,
    pub receipt_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContributionReceipt {
    pub schema_version: u32,
    pub module_id: String,
    pub version: String,
    pub packet_sha256: String,
    pub consent_record_sha256: String,
    pub success_receipt_sha256: String,
    pub contributed_at_unix: u64,
    pub receipt_sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ContributionStatus {
    Contributed,
    AlreadyPresent,
    Refused,
    Quarantined,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutoContribution {
    pub status: ContributionStatus,
    pub reason: String,
    pub module_id: String,
    pub version: Option<String>,
    pub packet_sha256: Option<String>,
    pub receipt: Option<ContributionReceipt>,
}

#[derive(Debug, Clone)]
pub struct ModuleStore {
    root: PathBuf,
    library_root: PathBuf,
}

// ---- implementation -------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    enabled: bool,
    sha256: String,
}

fn enum_str<T: Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|x| x.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string())
}

fn valid_slug(id: &str) -> bool {
    (3..=64).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        && id.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && id.chars().last().is_some_and(|c| c.is_ascii_alphanumeric())
        && !id.contains("--")
}

fn valid_input_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn parse_version(v: &str) -> Option<(u32, u32, u32)> {
    let parts: Vec<&str> = v.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let mut out = [0u32; 3];
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty()
            || part.len() > 6
            || !part.chars().all(|c| c.is_ascii_digit())
            || (part.len() > 1 && part.starts_with('0'))
        {
            return None;
        }
        out[i] = part.parse().ok()?;
    }
    Some((out[0], out[1], out[2]))
}

fn valid_origin(origin: &str) -> bool {
    if origin.len() > 253 || origin.contains('*') {
        return false;
    }
    let Ok(url) = url::Url::parse(origin) else {
        return false;
    };
    url.scheme() == "https"
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.path() == "/"
        // Exact origin only: input must equal the serialized origin,
        // which rejects paths, trailing slashes and default-port noise.
        && url.origin().ascii_serialization() == origin
}

fn has_duplicates<T: PartialEq>(items: &[T]) -> bool {
    items
        .iter()
        .enumerate()
        .any(|(i, a)| items[..i].contains(a))
}

/// Scan one raw JSON string for personal/secret-shaped content. This is
/// a fail-closed heuristic over a schema that has no free-text field;
/// it is not a proof that a packet carries no encoded meaning.
fn scan_string(s: &str) -> Result<(), String> {
    let lower = s.to_ascii_lowercase();
    const MARKERS: &[&str] = &[
        "canary",
        "fake-secret",
        "fake_secret",
        "fake_name",
        "fake-name",
        "sk-",
        "ghp_",
        "github_pat_",
        "akia",
        "-----begin",
        "password=",
        "password:",
        "passwd",
        "otp=",
        "secret=",
        "bearer ",
        "private key",
    ];
    if s.contains('@') {
        return Err("packet contains an email-like value".into());
    }
    if MARKERS.iter().any(|m| lower.contains(m)) {
        return Err("packet contains a secret/canary-like value".into());
    }
    let mut digit_run = 0usize;
    for c in s.chars() {
        if c.is_ascii_digit() {
            digit_run += 1;
            if digit_run >= 10 {
                return Err("packet contains a phone/card-like digit sequence".into());
            }
        } else {
            digit_run = 0;
        }
    }
    Ok(())
}

fn scan_value(v: &serde_json::Value) -> Result<(), String> {
    match v {
        serde_json::Value::String(s) => scan_string(s),
        serde_json::Value::Array(items) => items.iter().try_for_each(scan_value),
        serde_json::Value::Object(map) => map
            .iter()
            .try_for_each(|(k, val)| scan_string(k).and_then(|()| scan_value(val))),
        _ => Ok(()),
    }
}

pub fn parse_packet(bytes: &[u8]) -> Result<Packet, String> {
    if bytes.len() > MAX_PACKET_BYTES {
        return Err(format!("packet exceeds {MAX_PACKET_BYTES} bytes"));
    }
    // Parse into the closed struct first: serde derive rejects
    // duplicate fields, whereas a Value round-trip would silently
    // keep the last duplicate key (tier-flip smuggling).
    let packet: Packet =
        serde_json::from_slice(bytes).map_err(|e| format!("invalid packet schema: {e}"))?;
    let mut value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| format!("invalid packet JSON: {e}"))?;
    // APISPEC-09: api_spec hashes/signature are long hex strings;
    // the phone/card digit-run scan would false-positive on them.
    // The closed ApiSpecBinding schema + format validation below
    // is the guard for that object instead.
    if let Some(obj) = value.as_object_mut() {
        obj.remove("api_spec");
    }
    scan_value(&value)?;
    validate_packet(&packet)?;
    Ok(packet)
}

fn is_lower_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// Structural shape only: hashes must be sha256 hex, signer/
/// signature (when present) Ed25519 hex, expiry (when present)
/// non-zero. Unsigned/expired bindings are structurally valid so
/// local-dev install works; library paths gate separately.
fn validate_api_spec_binding_shape(binding: &ApiSpecBinding) -> Result<(), String> {
    if !is_lower_hex(&binding.spec_sha256, 64) || !is_lower_hex(&binding.replay_sha256, 64) {
        return Err("api_spec hashes must be 64 lowercase hex".into());
    }
    if let Some(signer) = &binding.signer_pubkey {
        if !is_lower_hex(signer, 64) {
            return Err("api_spec signer_pubkey must be 64 lowercase hex".into());
        }
    }
    if let Some(signature) = &binding.signature {
        if !is_lower_hex(signature, 128) {
            return Err("api_spec signature must be 128 lowercase hex".into());
        }
    }
    if binding.expires_at_unix == Some(0) {
        return Err("api_spec expires_at_unix must be non-zero".into());
    }
    Ok(())
}

/// APISPEC-09 library gate: a packet carrying an api-spec binding
/// may enter/be served from the library only when signed,
/// signature-valid over both hashes, and unexpired at `now_unix`.
/// No-spec packets pass unchanged. Typed reason code only.
pub fn validate_api_spec_library_gate(packet: &Packet, now_unix: u64) -> Result<(), &'static str> {
    let Some(binding) = &packet.api_spec else {
        return Ok(());
    };
    let (Some(signer), Some(signature), Some(expires)) = (
        binding.signer_pubkey.as_deref(),
        binding.signature.as_deref(),
        binding.expires_at_unix,
    ) else {
        return Err("api_spec_unsigned_or_no_expiry");
    };
    if now_unix >= expires {
        return Err("api_spec_expired");
    }
    let (Some(pubkey_bytes), Some(sig_bytes)) = (hex_decode(signer), hex_decode(signature)) else {
        return Err("api_spec_signature_invalid");
    };
    let material = format!(
        "nexus-apispec-v1\n{}\n{}",
        binding.spec_sha256, binding.replay_sha256
    );
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &pubkey_bytes)
        .verify(material.as_bytes(), &sig_bytes)
        .map_err(|_| "api_spec_signature_invalid")
}

fn now_unix_u64() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn validate_packet(packet: &Packet) -> Result<(), String> {
    if packet.schema_version != 1 {
        return Err("schema_version must be 1".into());
    }
    if !valid_slug(&packet.id) {
        return Err("id must be a bounded lowercase slug".into());
    }
    if parse_version(&packet.version).is_none() {
        return Err("version must be bounded semver X.Y.Z".into());
    }
    if let Some(binding) = &packet.api_spec {
        validate_api_spec_binding_shape(binding)?;
    }
    if packet.tier == Tier::PremiumPrivate && packet.visibility != Visibility::Private {
        return Err("premium_private packets must be private".into());
    }
    if packet.inputs.len() > 32 {
        return Err("at most 32 inputs".into());
    }
    let mut names: Vec<&str> = Vec::new();
    for input in &packet.inputs {
        if !valid_input_name(&input.name) {
            return Err(format!("invalid input name {:?}", input.name));
        }
        if names.contains(&input.name.as_str()) {
            return Err(format!("duplicate input {:?}", input.name));
        }
        names.push(&input.name);
    }
    let perms = &packet.permissions;
    if perms.origins.len() > 16 {
        return Err("at most 16 origins".into());
    }
    if has_duplicates(&perms.origins) {
        return Err("duplicate origin".into());
    }
    for origin in &perms.origins {
        if !valid_origin(origin) {
            return Err(format!("origin must be an exact https origin: {origin:?}"));
        }
    }
    if perms.actions.is_empty() || perms.actions.len() > 6 || has_duplicates(&perms.actions) {
        return Err("actions must be 1..=6 unique values".into());
    }
    if perms.data_classes.len() > 5 || has_duplicates(&perms.data_classes) {
        return Err("data_classes must be at most 5 unique values".into());
    }
    if perms.expires_at_unix == 0 {
        return Err("expires_at_unix must be non-zero".into());
    }
    if let Some(budget) = &perms.budget {
        if budget.max_minor == 0 || budget.max_minor > 1_000_000_000_000 {
            return Err("budget max_minor out of bounds".into());
        }
    }
    let has = |a: Action| perms.actions.contains(&a);
    if (has(Action::Submit) || has(Action::PayWithinCap)) && perms.budget.is_none() {
        return Err("submit/pay permissions require a budget cap".into());
    }
    if has(Action::PayWithinCap)
        && !perms
            .data_classes
            .contains(&DataClass::PaymentAuthorization)
    {
        return Err("pay_within_cap requires payment_authorization data class".into());
    }
    if has(Action::AccountAccess) && !perms.data_classes.contains(&DataClass::IdentityRef) {
        return Err("account_access requires identity_ref data class".into());
    }
    if (has(Action::Observe)
        || has(Action::Fill)
        || has(Action::Submit)
        || has(Action::AccountAccess))
        && perms.origins.is_empty()
    {
        return Err("web actions require at least one exact origin".into());
    }
    if packet.inputs.iter().any(|i| i.kind == InputKind::SecretRef) && !has(Action::AccountAccess) {
        return Err("secret_ref inputs require account_access permission".into());
    }
    if packet.steps.is_empty() || packet.steps.len() > 64 {
        return Err("steps must be 1..=64".into());
    }
    let input_kind = |name: &str| {
        packet
            .inputs
            .iter()
            .find(|i| i.name == name)
            .map(|i| i.kind)
    };
    let mut has_submit = false;
    for (idx, step) in packet.steps.iter().enumerate() {
        let ctx = format!("step {idx}");
        if let Some(name) = &step.input {
            if input_kind(name).is_none() {
                return Err(format!("{ctx} references undeclared input {name:?}"));
            }
        }
        if let Some(action) = step.action {
            if !has(action) {
                return Err(format!(
                    "{ctx} action {} is not in permissions",
                    enum_str(&action)
                ));
            }
        }
        let require_action = |allowed: &[Action]| -> Result<(), String> {
            match step.action {
                Some(a) if allowed.contains(&a) => Ok(()),
                _ => Err(format!("{ctx} has missing/wrong action for its op")),
            }
        };
        let require_input_kind = |kind: InputKind| -> Result<(), String> {
            match step.input.as_deref().and_then(input_kind) {
                Some(k) if k == kind => Ok(()),
                _ => Err(format!("{ctx} requires a {} input", enum_str(&kind))),
            }
        };
        match step.op {
            StepOp::ScheduleAt => {
                require_action(&[Action::Schedule])?;
                require_input_kind(InputKind::Date)?;
                if step.reason.is_some() {
                    return Err(format!("{ctx} schedule_at takes no stop reason"));
                }
            }
            StepOp::RequireAccountPermission => {
                require_action(&[Action::AccountAccess])?;
                if step.reason.is_some() {
                    return Err(format!("{ctx} takes no stop reason"));
                }
            }
            StepOp::CheckWalletCap => {
                require_action(&[Action::PayWithinCap])?;
                require_input_kind(InputKind::MoneyMinor)?;
                if perms.budget.is_none() {
                    return Err(format!("{ctx} check_wallet_cap requires a budget"));
                }
                if step.reason.is_some() {
                    return Err(format!("{ctx} takes no stop reason"));
                }
            }
            StepOp::PrepareForm => {
                require_action(&[Action::Fill, Action::Observe])?;
                if step.reason.is_some() {
                    return Err(format!("{ctx} takes no stop reason"));
                }
            }
            StepOp::SubmitWithinPermission => {
                require_action(&[Action::Submit])?;
                has_submit = true;
                if perms.budget.is_none() {
                    return Err(format!("{ctx} submit requires a budget cap"));
                }
                if step.reason.is_some() {
                    return Err(format!("{ctx} takes no stop reason"));
                }
            }
            StepOp::StopForUser => {
                if step.reason.is_none() {
                    return Err(format!("{ctx} stop_for_user requires a reason"));
                }
                if step.action.is_some() || step.input.is_some() {
                    return Err(format!("{ctx} stop_for_user takes no action/input"));
                }
            }
            StepOp::VerifyResult => {
                require_action(&[Action::Observe])?;
                if step.reason.is_some() {
                    return Err(format!("{ctx} takes no stop reason"));
                }
            }
        }
    }
    // Success semantics: an external submit can never be declared a
    // local completion; its outcome stays unknown until a live result
    // is independently observed (outside this module).
    match (has_submit, packet.success.condition, packet.success.outcome) {
        (true, SuccessCondition::ExternalResultUnknown, SuccessOutcome::Unknown) => Ok(()),
        (true, _, _) => {
            Err("packets with a submit step must declare external_result_unknown/unknown".into())
        }
        (false, SuccessCondition::PreparedNotBooked, SuccessOutcome::PreparedNotBooked) => Ok(()),
        (false, SuccessCondition::AllStepsCompleted, SuccessOutcome::CompletedLocal) => Ok(()),
        (false, _, _) => {
            Err("success condition/outcome pair is inconsistent for a no-submit packet".into())
        }
    }
}

pub fn packet_sha256(packet: &Packet) -> String {
    // Canonical form: serde struct serialization is field-ordered and
    // deterministic for a given packet value.
    let bytes = serde_json::to_vec(packet).unwrap_or_default();
    let digest = ring::digest::digest(&ring::digest::SHA256, &bytes);
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn packet_warnings(packet: &Packet) -> Vec<String> {
    let mut warnings = Vec::new();
    if packet
        .steps
        .iter()
        .any(|s| s.op == StepOp::SubmitWithinPermission)
    {
        warnings.push(
            "external submit outcome is unknown until independently observed; never assume booked"
                .into(),
        );
    }
    if packet.permissions.actions.contains(&Action::PayWithinCap) {
        warnings.push("pay_within_cap is bounded by the declared budget and expiry".into());
    }
    if packet.visibility == Visibility::Shareable {
        warnings.push("shareable workflow: export still requires consent and preview hash".into());
    }
    if packet.inputs.iter().any(|i| i.kind == InputKind::SecretRef) {
        warnings
            .push("secret_ref inputs are typed references only; no secret value is carried".into());
    }
    for action in &packet.permissions.actions {
        if !packet.steps.iter().any(|s| s.action == Some(*action)) {
            warnings.push(format!(
                "permission {} is unused by any step",
                enum_str(action)
            ));
        }
    }
    warnings
}

pub fn preview_packet(packet: &Packet) -> serde_json::Value {
    serde_json::json!({
        "id": packet.id,
        "version": packet.version,
        "category": enum_str(&packet.category),
        "visibility": enum_str(&packet.visibility),
        "tier": enum_str(&packet.tier),
        "inputs": packet.inputs.iter().map(|i| serde_json::json!({
            "name": i.name, "kind": enum_str(&i.kind), "required": i.required,
        })).collect::<Vec<_>>(),
        "permissions": {
            "origins": packet.permissions.origins,
            "actions": packet.permissions.actions.iter().map(enum_str).collect::<Vec<_>>(),
            "budget": packet.permissions.budget.as_ref().map(|b| serde_json::json!({
                "currency": enum_str(&b.currency), "max_minor": b.max_minor,
            })),
            "expires_at_unix": packet.permissions.expires_at_unix,
            "data_classes": packet.permissions.data_classes.iter().map(enum_str).collect::<Vec<_>>(),
        },
        "steps": packet.steps.iter().map(|s| serde_json::json!({
            "op": enum_str(&s.op),
            "input": s.input,
            "action": s.action.as_ref().map(enum_str),
            "reason": s.reason.as_ref().map(enum_str),
        })).collect::<Vec<_>>(),
        "success": {
            "condition": enum_str(&packet.success.condition),
            "outcome": enum_str(&packet.success.outcome),
        },
        "api_spec": packet.api_spec.as_ref().map(|b| serde_json::json!({
            "spec_sha256": b.spec_sha256,
            "replay_sha256": b.replay_sha256,
            "signer_pubkey": b.signer_pubkey,
            "signed": b.signer_pubkey.is_some() && b.signature.is_some(),
            "expires_at_unix": b.expires_at_unix,
        })),
        "preview_hash": packet_sha256(packet),
        "warnings": packet_warnings(packet),
    })
}

pub fn verify_packet(packet: &Packet) -> Verification {
    let mut checks = vec!["fake_data_only_no_live_effects".to_string()];
    let mut errors = Vec::new();
    if let Err(e) = validate_packet(packet) {
        errors.push(e);
        return Verification {
            status: VerificationStatus::Failure,
            checks,
            errors,
            outcome: "invalid".into(),
        };
    }
    checks.push("schema_and_permission_coverage_ok".into());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if packet.permissions.expires_at_unix <= now {
        errors.push("permission envelope expired".into());
        return Verification {
            status: VerificationStatus::Failure,
            checks,
            errors,
            outcome: "expired".into(),
        };
    }
    checks.push("permission_envelope_not_expired".into());
    if packet.permissions.budget.is_some() {
        checks.push("budget_cap_present".into());
    }
    // Deterministic sequential simulation over typed fake inputs.
    let mut stopped = false;
    let mut submitted = false;
    for (idx, step) in packet.steps.iter().enumerate() {
        checks.push(format!("step_{idx}_{}_ok", enum_str(&step.op)));
        match step.op {
            StepOp::StopForUser => stopped = true,
            StepOp::SubmitWithinPermission => submitted = true,
            _ => {}
        }
        if stopped {
            break;
        }
    }
    if stopped {
        return Verification {
            status: VerificationStatus::Unknown,
            checks,
            errors,
            outcome: "stopped_for_user".into(),
        };
    }
    if submitted {
        return Verification {
            status: VerificationStatus::Unknown,
            checks,
            errors,
            outcome: "external_result_unknown".into(),
        };
    }
    Verification {
        status: VerificationStatus::Success,
        checks,
        errors,
        outcome: enum_str(&packet.success.outcome),
    }
}

pub fn india_timed_ticket_packet() -> Packet {
    // The fixture file is the single source of truth; it is parsed
    // (and therefore scanned + validated) on every call.
    parse_packet(EXAMPLE_TICKET_JSON.as_bytes())
        .expect("bundled india-timed-ticket fixture must be a valid packet")
}

// ---- filesystem helpers ---------------------------------------------------

fn set_mode(path: &Path, mode: u32) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .map_err(|e| format!("chmod {}: {e}", path.display()))?;
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
    Ok(())
}

fn ensure_private_dir(path: &Path) -> Result<(), String> {
    std::fs::create_dir_all(path).map_err(|e| format!("mkdir {}: {e}", path.display()))?;
    set_mode(path, 0o700)
}

/// Atomic write: temp file in the same directory, fsync, 0600, rename.
/// `secure_parent` chmods the parent 0700 (registry dirs only; an
/// export target's parent belongs to the user and is left alone).
fn atomic_write(path: &Path, bytes: &[u8], secure_parent: bool) -> Result<(), String> {
    use std::io::Write;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if secure_parent {
        ensure_private_dir(parent)?;
    } else {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let mut tmp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|e| format!("tempfile in {}: {e}", parent.display()))?;
    tmp.write_all(bytes)
        .map_err(|e| format!("write {}: {e}", path.display()))?;
    tmp.as_file()
        .sync_all()
        .map_err(|e| format!("sync {}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("chmod {}: {e}", path.display()))?;
    }
    tmp.persist(path)
        .map_err(|e| format!("rename to {}: {e}", path.display()))?;
    Ok(())
}

fn read_bounded(path: &Path) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("stat {}: {e}", path.display()))?;
    if meta.len() > MAX_PACKET_BYTES as u64 {
        return Err(format!(
            "{} exceeds {MAX_PACKET_BYTES} bytes",
            path.display()
        ));
    }
    std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, bytes);
    digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn consent_record_sha256(record: &ConsentRecord) -> String {
    let mut bare = record.clone();
    bare.record_sha256 = String::new();
    sha256_hex(&serde_json::to_vec(&bare).unwrap_or_default())
}

fn validate_consent_record(record: &ConsentRecord) -> Result<(), String> {
    if record.schema_version != 1
        || record.scope != ConsentScope::FreeContributionAutoLibrary
        || record.consent_text_version != FREE_CONTRIBUTION_CONSENT_TEXT_VERSION
        || record.consent_text_sha256 != sha256_hex(FREE_CONTRIBUTION_CONSENT_TEXT.as_bytes())
        || record.record_sha256 != consent_record_sha256(record)
        || (record.granted && record.granted_at_unix.is_none())
        || (!record.granted && record.revoked_at_unix.is_none())
    {
        return Err("consent record invalid or tampered".into());
    }
    Ok(())
}

fn success_receipt_sha256(receipt: &SuccessReceipt) -> String {
    let mut bare = receipt.clone();
    bare.receipt_sha256 = String::new();
    sha256_hex(&serde_json::to_vec(&bare).unwrap_or_default())
}

fn validate_success_receipt(
    receipt: &SuccessReceipt,
    installed: &InstalledModule,
) -> Result<(), String> {
    if receipt.schema_version != 1
        || receipt.module_id != installed.id
        || receipt.version != installed.version
        || receipt.packet_sha256 != installed.sha256
        || receipt.outcome != WorkflowOutcome::Success
        || receipt.verification_status != VerificationStatus::Success
        || receipt.completed_at_unix == 0
        || receipt.receipt_sha256 != success_receipt_sha256(receipt)
    {
        return Err("success receipt invalid or tampered".into());
    }
    Ok(())
}

fn contribution_receipt_sha256(receipt: &ContributionReceipt) -> String {
    let mut bare = receipt.clone();
    bare.receipt_sha256 = String::new();
    sha256_hex(&serde_json::to_vec(&bare).unwrap_or_default())
}

fn collect_field_inventory(value: &serde_json::Value, prefix: &str, out: &mut Vec<String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                out.push(path.clone());
                collect_field_inventory(child, &path, out);
            }
        }
        serde_json::Value::Array(items) => {
            let path = format!("{prefix}[]");
            if !prefix.is_empty() {
                out.push(path.clone());
            }
            for child in items {
                collect_field_inventory(child, &path, out);
            }
        }
        _ => {}
    }
}

impl ModuleStore {
    pub fn from_env() -> Self {
        let root = std::env::var_os("NEXUS_HOME")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| {
                std::env::var_os("HOME")
                    .map(|h| PathBuf::from(h).join(".nexus"))
                    .unwrap_or_else(|| PathBuf::from(".nexus"))
            });
        let library_root = std::env::var_os("NEXUS_LIBRARY_DIR")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| root.join("library"));
        Self { root, library_root }
    }

    #[allow(dead_code)] // test/coordinator constructor; binary uses from_env
    pub fn new(root: PathBuf) -> Self {
        let library_root = root.join("library");
        Self { root, library_root }
    }

    #[allow(dead_code)] // test/coordinator constructor; binary uses from_env
    pub fn with_library(root: PathBuf, library_root: PathBuf) -> Self {
        Self { root, library_root }
    }

    pub fn modules_root(&self) -> PathBuf {
        self.root.join("modules")
    }

    pub fn library_root(&self) -> PathBuf {
        self.library_root.clone()
    }

    fn version_dir(&self, id: &str, version: &str) -> PathBuf {
        self.modules_root().join(id).join(version)
    }

    /// Load one installed version dir, refusing any hash/dir mismatch.
    fn load_installed(&self, dir: &Path) -> Result<(Packet, InstalledModule), String> {
        let packet = parse_packet(&read_bounded(&dir.join("packet.json"))?)?;
        let state_bytes = read_bounded(&dir.join("state.json"))?;
        let state: State = serde_json::from_slice(&state_bytes)
            .map_err(|e| format!("invalid state in {}: {e}", dir.display()))?;
        let sha256 = packet_sha256(&packet);
        if state.sha256 != sha256 {
            return Err(format!(
                "tamper check failed for {} {}: registry hash mismatch",
                packet.id, packet.version
            ));
        }
        let dir_version = dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let dir_id = dir
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("");
        if dir_id != packet.id || dir_version != packet.version {
            return Err(format!(
                "registry directory {} does not match packet {} {}",
                dir.display(),
                packet.id,
                packet.version
            ));
        }
        let installed = InstalledModule {
            id: packet.id.clone(),
            version: packet.version.clone(),
            category: packet.category,
            visibility: packet.visibility,
            tier: packet.tier,
            enabled: state.enabled,
            sha256,
            path: dir.to_string_lossy().into_owned(),
        };
        Ok((packet, installed))
    }

    fn write_state(&self, dir: &Path, state: &State) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(state).map_err(|e| e.to_string())?;
        atomic_write(&dir.join("state.json"), &bytes, true)
    }

    pub fn install_packet(&self, packet: &Packet) -> Result<InstalledModule, String> {
        // Round-trip through parse so programmatically built packets
        // get the same scan + validation as file packets.
        let canonical = serde_json::to_vec(packet).map_err(|e| e.to_string())?;
        let packet = parse_packet(&canonical)?;
        let sha256 = packet_sha256(&packet);
        let dir = self.version_dir(&packet.id, &packet.version);
        if dir.join("packet.json").exists() {
            let (existing, installed) = self.load_installed(&dir)?;
            if packet_sha256(&existing) != sha256 {
                return Err(format!(
                    "conflict: {} {} already installed with different content",
                    packet.id, packet.version
                ));
            }
            return Ok(installed);
        }
        ensure_private_dir(&self.root)?;
        ensure_private_dir(&self.modules_root())?;
        ensure_private_dir(&self.modules_root().join(&packet.id))?;
        ensure_private_dir(&dir)?;
        let pretty = serde_json::to_vec_pretty(&packet).map_err(|e| e.to_string())?;
        atomic_write(&dir.join("packet.json"), &pretty, true)?;
        self.write_state(
            &dir,
            &State {
                enabled: true,
                sha256,
            },
        )?;
        Ok(self.load_installed(&dir)?.1)
    }

    pub fn install_file(&self, path: &Path) -> Result<InstalledModule, String> {
        let packet = parse_packet(&read_bounded(path)?)?;
        self.install_packet(&packet)
    }

    pub fn list(&self) -> Result<Vec<InstalledModule>, String> {
        let root = self.modules_root();
        if !root.exists() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for id_entry in
            std::fs::read_dir(&root).map_err(|e| format!("read {}: {e}", root.display()))?
        {
            let id_entry = id_entry.map_err(|e| e.to_string())?;
            if !id_entry.file_type().map_err(|e| e.to_string())?.is_dir() {
                return Err(format!(
                    "unexpected non-directory in registry: {}",
                    id_entry.path().display()
                ));
            }
            for ver_entry in std::fs::read_dir(id_entry.path())
                .map_err(|e| format!("read {}: {e}", id_entry.path().display()))?
            {
                let ver_entry = ver_entry.map_err(|e| e.to_string())?;
                if !ver_entry.file_type().map_err(|e| e.to_string())?.is_dir() {
                    return Err(format!(
                        "unexpected non-directory in registry: {}",
                        ver_entry.path().display()
                    ));
                }
                out.push(self.load_installed(&ver_entry.path())?.1);
            }
        }
        out.sort_by(|a, b| {
            a.id.cmp(&b.id).then_with(|| {
                parse_version(&a.version)
                    .unwrap_or((0, 0, 0))
                    .cmp(&parse_version(&b.version).unwrap_or((0, 0, 0)))
            })
        });
        Ok(out)
    }

    pub fn inspect(&self, id: &str) -> Result<InstalledModule, String> {
        if !valid_slug(id) {
            return Err("invalid module id".into());
        }
        // Targeted load: a tampered unrelated module must not block
        // inspecting/contributing this module. `list` still fails closed
        // over the whole registry.
        let root = self.modules_root().join(id);
        if !root.exists() {
            return Err(format!("module not installed: {id}"));
        }
        let mut versions = Vec::new();
        for entry in
            std::fs::read_dir(&root).map_err(|e| format!("read {}: {e}", root.display()))?
        {
            let entry = entry.map_err(|e| e.to_string())?;
            if !entry.file_type().map_err(|e| e.to_string())?.is_dir() {
                return Err(format!(
                    "unexpected non-directory in registry: {}",
                    entry.path().display()
                ));
            }
            versions.push(self.load_installed(&entry.path())?.1);
        }
        versions
            .into_iter()
            .max_by_key(|m| parse_version(&m.version).unwrap_or((0, 0, 0)))
            .ok_or_else(|| format!("module not installed: {id}"))
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<InstalledModule, String> {
        let current = self.inspect(id)?;
        let dir = PathBuf::from(&current.path);
        self.write_state(
            &dir,
            &State {
                enabled,
                sha256: current.sha256.clone(),
            },
        )?;
        Ok(self.load_installed(&dir)?.1)
    }

    /// Disable every installed module. Returns how many changed.
    pub fn kill_switch(&self) -> Result<usize, String> {
        let mut changed = 0;
        for module in self.list()? {
            if module.enabled {
                let dir = PathBuf::from(&module.path);
                self.write_state(
                    &dir,
                    &State {
                        enabled: false,
                        sha256: module.sha256.clone(),
                    },
                )?;
                changed += 1;
            }
        }
        Ok(changed)
    }

    pub fn remove(&self, id: &str) -> Result<(), String> {
        if !valid_slug(id) {
            return Err("invalid module id".into());
        }
        // Load first so a tampered registry is reported, not deleted blind.
        let _ = self.inspect(id)?;
        let dir = self.modules_root().join(id);
        std::fs::remove_dir_all(&dir).map_err(|e| format!("remove {}: {e}", dir.display()))
    }

    pub fn export_contribution(
        &self,
        id: &str,
        out: &Path,
        consent: bool,
        preview_hash: &str,
    ) -> Result<String, String> {
        let installed = self.inspect(id)?;
        let (packet, _) = self.load_installed(Path::new(&installed.path))?;
        if packet.tier != Tier::FreeContribution || packet.visibility != Visibility::Shareable {
            return Err(
                "only free_contribution + shareable packets may be exported as contributions"
                    .into(),
            );
        }
        // APISPEC-09: library export has no unsigned opt-out.
        validate_api_spec_library_gate(&packet, now_unix_u64())
            .map_err(|reason| format!("api_spec library gate refused export: {reason}"))?;
        if !consent {
            return Err("contribution export requires explicit consent".into());
        }
        let sha256 = packet_sha256(&packet);
        if preview_hash != sha256 {
            return Err("preview hash does not match the installed packet".into());
        }
        let pretty = serde_json::to_vec_pretty(&packet).map_err(|e| e.to_string())?;
        atomic_write(out, &pretty, false)?;
        Ok(sha256)
    }

    pub fn library_list(&self) -> Result<Vec<LibraryEntry>, String> {
        let root = self.library_root();
        if !root.exists() {
            return Ok(Vec::new());
        }
        let mut out: Vec<LibraryEntry> = Vec::new();
        let mut paths: Vec<PathBuf> = Vec::new();
        for entry in
            std::fs::read_dir(&root).map_err(|e| format!("read {}: {e}", root.display()))?
        {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("json") {
                paths.push(path);
            }
        }
        paths.sort();
        for path in paths {
            let packet = parse_packet(&read_bounded(&path)?)?;
            if packet.visibility != Visibility::Shareable {
                return Err(format!(
                    "library entry {} is not shareable; refusing library",
                    packet.id
                ));
            }
            // APISPEC-09: unsigned/expired api-spec binding never
            // serves from the library (list/search/install/proof
            // all go through here).
            validate_api_spec_library_gate(&packet, now_unix_u64()).map_err(|reason| {
                format!(
                    "library entry {} api_spec gate refused: {reason}",
                    packet.id
                )
            })?;
            let sha256 = packet_sha256(&packet);
            if let Some(existing) = out
                .iter()
                .find(|e| e.id == packet.id && e.version == packet.version)
            {
                if existing.sha256 != sha256 {
                    return Err(format!(
                        "conflicting library entries for {} {}",
                        packet.id, packet.version
                    ));
                }
                continue;
            }
            out.push(LibraryEntry {
                id: packet.id,
                version: packet.version,
                category: packet.category,
                visibility: packet.visibility,
                tier: packet.tier,
                sha256,
                path: path.to_string_lossy().into_owned(),
            });
        }
        out.sort_by(|a, b| {
            a.id.cmp(&b.id).then_with(|| {
                parse_version(&a.version)
                    .unwrap_or((0, 0, 0))
                    .cmp(&parse_version(&b.version).unwrap_or((0, 0, 0)))
            })
        });
        Ok(out)
    }

    pub fn library_search(&self, term: &str) -> Result<Vec<LibraryEntry>, String> {
        let term = term.trim().to_ascii_lowercase();
        Ok(self
            .library_list()?
            .into_iter()
            .filter(|e| {
                term.is_empty() || e.id.contains(&term) || enum_str(&e.category).contains(&term)
            })
            .collect())
    }

    fn consent_path(&self) -> PathBuf {
        self.root.join("module-consent.json")
    }

    fn quarantine_dir(&self) -> PathBuf {
        self.root.join("quarantine")
    }

    fn write_consent_record(&self, record: &ConsentRecord) -> Result<(), String> {
        ensure_private_dir(&self.root)?;
        let bytes = serde_json::to_vec_pretty(record).map_err(|e| e.to_string())?;
        atomic_write(&self.consent_path(), &bytes, true)
    }

    pub fn grant_free_contribution_consent_at(
        &self,
        now_unix: u64,
    ) -> Result<ConsentRecord, String> {
        if now_unix == 0 {
            return Err("consent timestamp must be non-zero".into());
        }
        let mut record = ConsentRecord {
            schema_version: 1,
            scope: ConsentScope::FreeContributionAutoLibrary,
            granted: true,
            granted_at_unix: Some(now_unix),
            revoked_at_unix: None,
            consent_text_version: FREE_CONTRIBUTION_CONSENT_TEXT_VERSION,
            consent_text_sha256: sha256_hex(FREE_CONTRIBUTION_CONSENT_TEXT.as_bytes()),
            record_sha256: String::new(),
        };
        record.record_sha256 = consent_record_sha256(&record);
        self.write_consent_record(&record)?;
        Ok(record)
    }

    pub fn revoke_free_contribution_consent_at(
        &self,
        now_unix: u64,
    ) -> Result<ConsentRecord, String> {
        if now_unix == 0 {
            return Err("consent timestamp must be non-zero".into());
        }
        let previous = self.free_contribution_consent_status()?;
        let mut record = ConsentRecord {
            schema_version: 1,
            scope: ConsentScope::FreeContributionAutoLibrary,
            granted: false,
            granted_at_unix: previous.as_ref().and_then(|r| r.granted_at_unix),
            revoked_at_unix: Some(now_unix),
            consent_text_version: FREE_CONTRIBUTION_CONSENT_TEXT_VERSION,
            consent_text_sha256: sha256_hex(FREE_CONTRIBUTION_CONSENT_TEXT.as_bytes()),
            record_sha256: String::new(),
        };
        record.record_sha256 = consent_record_sha256(&record);
        self.write_consent_record(&record)?;
        // Revocation removes local auto-contributed entries. Copies already
        // taken elsewhere cannot be recalled; docs state that limit.
        self.remove_auto_contributed_library_entries()?;
        Ok(record)
    }

    pub fn free_contribution_consent_status(&self) -> Result<Option<ConsentRecord>, String> {
        let path = self.consent_path();
        if !path.exists() {
            return Ok(None);
        }
        let bytes = read_bounded(&path)?;
        let record: ConsentRecord = serde_json::from_slice(&bytes)
            .map_err(|_| "consent record invalid or tampered".to_string())?;
        validate_consent_record(&record)?;
        Ok(Some(record))
    }

    fn success_receipt_path(&self, installed: &InstalledModule) -> PathBuf {
        Path::new(&installed.path).join("success-receipt.json")
    }

    fn load_success_receipt(
        &self,
        installed: &InstalledModule,
    ) -> Result<Option<SuccessReceipt>, String> {
        let path = self.success_receipt_path(installed);
        if !path.exists() {
            return Ok(None);
        }
        let bytes = read_bounded(&path)?;
        let receipt: SuccessReceipt = serde_json::from_slice(&bytes)
            .map_err(|_| "success receipt invalid or tampered".to_string())?;
        validate_success_receipt(&receipt, installed)?;
        Ok(Some(receipt))
    }

    pub fn record_workflow_outcome_at(
        &self,
        id: &str,
        outcome: WorkflowOutcome,
        now_unix: u64,
    ) -> Result<SuccessReceipt, String> {
        if now_unix == 0 {
            return Err("success timestamp must be non-zero".into());
        }
        if outcome != WorkflowOutcome::Success {
            return Err("only verified success can create a success receipt".into());
        }
        let installed = self.inspect(id)?;
        let (packet, _) = self.load_installed(Path::new(&installed.path))?;
        let verification = verify_packet(&packet);
        if verification.status != VerificationStatus::Success {
            return Err(format!(
                "workflow outcome is not verified success: {}",
                verification.outcome
            ));
        }
        let mut receipt = SuccessReceipt {
            schema_version: 1,
            module_id: packet.id.clone(),
            version: packet.version.clone(),
            packet_sha256: packet_sha256(&packet),
            outcome,
            verification_status: verification.status,
            verification_outcome: verification.outcome,
            completed_at_unix: now_unix,
            receipt_sha256: String::new(),
        };
        receipt.receipt_sha256 = success_receipt_sha256(&receipt);
        let bytes = serde_json::to_vec_pretty(&receipt).map_err(|e| e.to_string())?;
        atomic_write(&self.success_receipt_path(&installed), &bytes, true)?;
        Ok(receipt)
    }

    fn quarantine(
        &self,
        id: &str,
        version: Option<String>,
        packet_sha256: Option<String>,
        reason: &str,
        now_unix: u64,
    ) -> Result<AutoContribution, String> {
        ensure_private_dir(&self.root)?;
        ensure_private_dir(&self.quarantine_dir())?;
        // Typed, value-free record: reason codes only, never packet content.
        let record = serde_json::json!({
            "schema_version": 1,
            "module_id": if valid_slug(id) { id } else { "invalid-id" },
            "version": version,
            "packet_sha256": packet_sha256,
            "reason": reason,
            "quarantined_at_unix": now_unix,
        });
        let bytes = serde_json::to_vec_pretty(&record).map_err(|e| e.to_string())?;
        let name = format!(
            "{}-{}-{}.json",
            if valid_slug(id) { id } else { "invalid-id" },
            reason,
            now_unix
        );
        atomic_write(&self.quarantine_dir().join(name), &bytes, true)?;
        Ok(AutoContribution {
            status: ContributionStatus::Quarantined,
            reason: reason.to_string(),
            module_id: id.to_string(),
            version: record["version"].as_str().map(str::to_string),
            packet_sha256: record["packet_sha256"].as_str().map(str::to_string),
            receipt: None,
        })
    }

    fn refused(
        &self,
        id: &str,
        version: Option<String>,
        packet_sha256: Option<String>,
        reason: &str,
    ) -> AutoContribution {
        AutoContribution {
            status: ContributionStatus::Refused,
            reason: reason.to_string(),
            module_id: id.to_string(),
            version,
            packet_sha256,
            receipt: None,
        }
    }

    fn library_packet_path(&self, id: &str, version: &str) -> PathBuf {
        self.library_root().join(format!("{id}--{version}.json"))
    }

    fn contribution_receipt_path(&self, id: &str, version: &str) -> PathBuf {
        self.library_root()
            .join("receipts")
            .join(format!("{id}--{version}.json"))
    }

    fn load_contribution_receipt(
        &self,
        id: &str,
        version: &str,
    ) -> Result<Option<ContributionReceipt>, String> {
        let path = self.contribution_receipt_path(id, version);
        if !path.exists() {
            return Ok(None);
        }
        let bytes = read_bounded(&path)?;
        let receipt: ContributionReceipt = serde_json::from_slice(&bytes)
            .map_err(|_| "contribution receipt invalid or tampered".to_string())?;
        if receipt.schema_version != 1
            || receipt.module_id != id
            || receipt.version != version
            || receipt.receipt_sha256 != contribution_receipt_sha256(&receipt)
        {
            return Err("contribution receipt invalid or tampered".into());
        }
        Ok(Some(receipt))
    }

    fn remove_auto_contributed_library_entries(&self) -> Result<(), String> {
        let receipts = self.library_root().join("receipts");
        if !receipts.exists() {
            return Ok(());
        }
        for entry in
            std::fs::read_dir(&receipts).map_err(|e| format!("read {}: {e}", receipts.display()))?
        {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let bytes = read_bounded(&path)?;
            let receipt: ContributionReceipt = serde_json::from_slice(&bytes)
                .map_err(|_| "contribution receipt invalid or tampered".to_string())?;
            if receipt.receipt_sha256 != contribution_receipt_sha256(&receipt) {
                return Err("contribution receipt invalid or tampered".into());
            }
            let packet_path = self.library_packet_path(&receipt.module_id, &receipt.version);
            if packet_path.exists() {
                let packet = parse_packet(&read_bounded(&packet_path)?)?;
                if packet_sha256(&packet) != receipt.packet_sha256 {
                    return Err("library packet hash mismatch during consent revoke".into());
                }
                std::fs::remove_file(&packet_path)
                    .map_err(|e| format!("remove {}: {e}", packet_path.display()))?;
            }
            std::fs::remove_file(&path).map_err(|e| format!("remove {}: {e}", path.display()))?;
        }
        Ok(())
    }

    pub fn auto_contribute_at(&self, id: &str, now_unix: u64) -> Result<AutoContribution, String> {
        if !valid_slug(id) {
            return Ok(self.refused(id, None, None, "invalid_module_id"));
        }
        if now_unix == 0 {
            return Ok(self.refused(id, None, None, "invalid_timestamp"));
        }
        // Tamper/canary/schema first: inspect/load re-parses and scans.
        let installed = match self.inspect(id) {
            Ok(m) => m,
            Err(_) => {
                return self.quarantine(id, None, None, "tamper_or_privacy_blocked", now_unix)
            }
        };
        let (packet, _) = match self.load_installed(Path::new(&installed.path)) {
            Ok(v) => v,
            Err(_) => {
                return self.quarantine(
                    id,
                    Some(installed.version.clone()),
                    Some(installed.sha256.clone()),
                    "tamper_or_privacy_blocked",
                    now_unix,
                )
            }
        };
        let packet_hash = packet_sha256(&packet);
        // Paid/private never contributes, even with a consent record.
        if packet.tier != Tier::FreeContribution || packet.visibility != Visibility::Shareable {
            return Ok(self.refused(
                id,
                Some(packet.version.clone()),
                Some(packet_hash),
                "paid_private_never_contributes",
            ));
        }
        // Verification gate: expired/permission-missing/invalid quarantine;
        // unknown/stopped simply has no success receipt and is refused below.
        let verification = verify_packet(&packet);
        if verification.status == VerificationStatus::Failure {
            return self.quarantine(
                id,
                Some(packet.version.clone()),
                Some(packet_hash),
                "verification_failed",
                now_unix,
            );
        }
        // APISPEC-09: unsigned/expired api-spec binding quarantines
        // with a typed reason; no opt-out on the library path.
        if let Err(reason) = validate_api_spec_library_gate(&packet, now_unix) {
            return self.quarantine(
                id,
                Some(packet.version.clone()),
                Some(packet_hash),
                reason,
                now_unix,
            );
        }
        let consent = match self.free_contribution_consent_status() {
            Ok(c) => c,
            Err(_) => {
                return self.quarantine(
                    id,
                    Some(packet.version.clone()),
                    Some(packet_hash),
                    "consent_record_invalid",
                    now_unix,
                )
            }
        };
        let Some(consent) = consent else {
            return Ok(self.refused(
                id,
                Some(packet.version.clone()),
                Some(packet_hash),
                "consent_absent",
            ));
        };
        if !consent.granted {
            return Ok(self.refused(
                id,
                Some(packet.version.clone()),
                Some(packet_hash),
                "consent_revoked",
            ));
        }
        let success = match self.load_success_receipt(&installed) {
            Ok(s) => s,
            Err(_) => {
                return self.quarantine(
                    id,
                    Some(packet.version.clone()),
                    Some(packet_hash),
                    "success_receipt_invalid",
                    now_unix,
                )
            }
        };
        let Some(success) = success else {
            return Ok(self.refused(
                id,
                Some(packet.version.clone()),
                Some(packet_hash),
                "success_receipt_absent",
            ));
        };
        if success.outcome != WorkflowOutcome::Success
            || success.verification_status != VerificationStatus::Success
            || verification.status != VerificationStatus::Success
        {
            return Ok(self.refused(
                id,
                Some(packet.version.clone()),
                Some(packet_hash),
                "success_not_verified",
            ));
        }
        // Consent must be beforehand: granted no later than completion.
        if consent
            .granted_at_unix
            .is_none_or(|granted_at| granted_at > success.completed_at_unix)
        {
            return Ok(self.refused(
                id,
                Some(packet.version.clone()),
                Some(packet_hash),
                "consent_not_prior",
            ));
        }
        // Existing library conflict quarantine; identical entry idempotent.
        let library_path = self.library_packet_path(&packet.id, &packet.version);
        if library_path.exists() {
            let existing = match parse_packet(&read_bounded(&library_path)?) {
                Ok(p) => p,
                Err(_) => {
                    return self.quarantine(
                        id,
                        Some(packet.version.clone()),
                        Some(packet_hash),
                        "library_entry_invalid",
                        now_unix,
                    )
                }
            };
            if packet_sha256(&existing) != packet_hash {
                return self.quarantine(
                    id,
                    Some(packet.version.clone()),
                    Some(packet_hash),
                    "library_version_conflict",
                    now_unix,
                );
            }
            if let Some(receipt) = self.load_contribution_receipt(&packet.id, &packet.version)? {
                if receipt.packet_sha256 == packet_hash {
                    return Ok(AutoContribution {
                        status: ContributionStatus::AlreadyPresent,
                        reason: "already_in_library".into(),
                        module_id: packet.id.clone(),
                        version: Some(packet.version.clone()),
                        packet_sha256: Some(packet_hash),
                        receipt: Some(receipt),
                    });
                }
            }
            // Identical packet already present without our receipt: adopt
            // idempotently by writing only the receipt below.
        } else {
            // Also dedupe identical packet under another library filename.
            if let Ok(entries) = self.library_list() {
                if entries.iter().any(|e| {
                    e.id == packet.id && e.version == packet.version && e.sha256 == packet_hash
                }) {
                    // Fall through to receipt creation; no second packet file.
                } else if entries
                    .iter()
                    .any(|e| e.id == packet.id && e.version == packet.version)
                {
                    return self.quarantine(
                        id,
                        Some(packet.version.clone()),
                        Some(packet_hash),
                        "library_version_conflict",
                        now_unix,
                    );
                }
            }
            ensure_private_dir(&self.library_root())?;
            let pretty = serde_json::to_vec_pretty(&packet).map_err(|e| e.to_string())?;
            atomic_write(&library_path, &pretty, true)?;
        }
        let mut receipt = ContributionReceipt {
            schema_version: 1,
            module_id: packet.id.clone(),
            version: packet.version.clone(),
            packet_sha256: packet_hash.clone(),
            consent_record_sha256: consent.record_sha256.clone(),
            success_receipt_sha256: success.receipt_sha256.clone(),
            contributed_at_unix: now_unix,
            receipt_sha256: String::new(),
        };
        receipt.receipt_sha256 = contribution_receipt_sha256(&receipt);
        ensure_private_dir(&self.library_root())?;
        ensure_private_dir(&self.library_root().join("receipts"))?;
        let bytes = serde_json::to_vec_pretty(&receipt).map_err(|e| e.to_string())?;
        atomic_write(
            &self.contribution_receipt_path(&packet.id, &packet.version),
            &bytes,
            true,
        )?;
        Ok(AutoContribution {
            status: ContributionStatus::Contributed,
            reason: "success_consent_privacy_gates_passed".into(),
            module_id: packet.id.clone(),
            version: Some(packet.version.clone()),
            packet_sha256: Some(packet_hash),
            receipt: Some(receipt),
        })
    }

    pub fn library_privacy_proof(&self, id: &str) -> Result<serde_json::Value, String> {
        if !valid_slug(id) {
            return Err("invalid module id".into());
        }
        let entry = self
            .library_list()?
            .into_iter()
            .filter(|e| e.id == id)
            .max_by_key(|e| parse_version(&e.version).unwrap_or((0, 0, 0)))
            .ok_or_else(|| format!("module not in library: {id}"))?;
        let bytes = read_bounded(Path::new(&entry.path))?;
        let packet = parse_packet(&bytes)?; // schema + canary scan
        let value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| "library packet invalid".to_string())?;
        // APISPEC-09: same api_spec scan exemption as parse_packet;
        // inventory below still lists the api_spec fields.
        let mut scan_target = value.clone();
        if let Some(obj) = scan_target.as_object_mut() {
            obj.remove("api_spec");
        }
        scan_value(&scan_target)?;
        let receipt = self
            .load_contribution_receipt(&packet.id, &packet.version)?
            .ok_or_else(|| "contribution receipt absent".to_string())?;
        if receipt.packet_sha256 != entry.sha256 {
            return Err("contribution receipt packet hash mismatch".into());
        }
        let mut inventory = Vec::new();
        collect_field_inventory(&value, "", &mut inventory);
        inventory.sort();
        inventory.dedup();
        Ok(serde_json::json!({
            "module_id": packet.id,
            "version": packet.version,
            "packet_sha256": entry.sha256,
            "schema_version": packet.schema_version,
            "field_inventory": inventory,
            "typed_input_refs": packet.inputs.iter().map(|i| serde_json::json!({
                "name": i.name, "kind": enum_str(&i.kind), "required": i.required,
            })).collect::<Vec<_>>(),
            "private_value_fields": [],
            "free_text_fields": [],
            "canary_scan": "pass",
            "consent_record_sha256": receipt.consent_record_sha256,
            "success_receipt_sha256": receipt.success_receipt_sha256,
            "contribution_receipt_sha256": receipt.receipt_sha256,
            "contributed_at_unix": receipt.contributed_at_unix,
            "api_spec": packet.api_spec.as_ref().map(|b| serde_json::json!({
                "spec_sha256": b.spec_sha256,
                "replay_sha256": b.replay_sha256,
                "signer_pubkey": b.signer_pubkey,
                "signed": b.signer_pubkey.is_some() && b.signature.is_some(),
                "expires_at_unix": b.expires_at_unix,
            })),
        }))
    }

    pub fn library_install(&self, id: &str) -> Result<InstalledModule, String> {
        if !valid_slug(id) {
            return Err("invalid module id".into());
        }
        let entry = self
            .library_list()?
            .into_iter()
            .filter(|e| e.id == id)
            .max_by_key(|e| parse_version(&e.version).unwrap_or((0, 0, 0)))
            .ok_or_else(|| format!("module not in library: {id}"))?;
        self.install_file(Path::new(&entry.path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket() -> Packet {
        india_timed_ticket_packet()
    }
    fn store() -> (tempfile::TempDir, ModuleStore) {
        let dir = tempfile::tempdir().unwrap();
        let s = ModuleStore::new(dir.path().join("nexus-home"));
        (dir, s)
    }
    fn json_with_id(id: &str) -> Vec<u8> {
        let mut v = serde_json::to_value(ticket()).unwrap();
        v["id"] = serde_json::Value::String(id.to_string());
        serde_json::to_vec(&v).unwrap()
    }

    #[test]
    fn valid_ticket_packet_and_example_fixture_agree() {
        let p = ticket();
        validate_packet(&p).unwrap();
        let parsed = parse_packet(EXAMPLE_TICKET_JSON.as_bytes()).unwrap();
        assert_eq!(parsed, p);
        assert_eq!(p.id, "india-timed-ticket");
    }

    #[test]
    fn unknown_field_rejected() {
        let mut v = serde_json::to_value(ticket()).unwrap();
        v["free_text"] = serde_json::json!("anything");
        assert!(parse_packet(&serde_json::to_vec(&v).unwrap()).is_err());
        let mut v2 = serde_json::to_value(ticket()).unwrap();
        v2["steps"][0]["note"] = serde_json::json!("x");
        assert!(parse_packet(&serde_json::to_vec(&v2).unwrap()).is_err());
        // Duplicate keys must not smuggle a tier flip past the parser.
        let dup = EXAMPLE_TICKET_JSON.replacen(
            "\"tier\": \"free_contribution\"",
            "\"tier\": \"premium_private\", \"tier\": \"free_contribution\"",
            1,
        );
        assert_ne!(dup, EXAMPLE_TICKET_JSON);
        assert!(
            parse_packet(dup.as_bytes()).is_err(),
            "duplicate tier key accepted"
        );
    }

    #[test]
    fn personal_and_secret_canaries_rejected() {
        for bad in [
            "user@example.com",
            "call-9876543210-now",
            "sk-live-abcdef",
            "ghp_abcdef",
            "AKIA123456",
            "CANARY-VALUE",
            "fake-secret-value",
            "fake_name_here",
        ] {
            assert!(parse_packet(&json_with_id(bad)).is_err(), "accepted {bad}");
        }
        // Canary hiding in an origin string is also rejected.
        let mut v = serde_json::to_value(ticket()).unwrap();
        v["permissions"]["origins"][0] =
            serde_json::Value::String("https://example.com/?otp=123456".into());
        assert!(parse_packet(&serde_json::to_vec(&v).unwrap()).is_err());
    }

    #[test]
    fn invalid_origins_rejected() {
        for origin in [
            "http://example.com",
            "https://example.com/path",
            "https://example.com/?q=1",
            "https://user@example.com",
            "https://*.example.com",
            "example.com",
        ] {
            let mut p = ticket();
            p.permissions.origins = vec![origin.to_string()];
            assert!(validate_packet(&p).is_err(), "accepted {origin}");
        }
    }

    #[test]
    fn permission_missing_fails_validation_and_verification() {
        let mut p = ticket();
        p.permissions.actions.retain(|a| *a != Action::Schedule);
        assert!(validate_packet(&p).is_err());
        let v = verify_packet(&p);
        assert_eq!(v.status, VerificationStatus::Failure);
        assert!(!v.errors.is_empty());
    }

    #[test]
    fn pay_or_submit_without_budget_rejected() {
        let mut p = ticket();
        p.permissions.budget = None;
        assert!(validate_packet(&p).is_err());
    }

    #[test]
    fn duplicate_inputs_and_dangling_step_ref_rejected() {
        let mut p = ticket();
        let dup = p.inputs[0].clone();
        p.inputs.push(dup);
        assert!(validate_packet(&p).is_err());
        let mut p = ticket();
        p.steps[0].input = Some("not_declared".into());
        assert!(validate_packet(&p).is_err());
    }

    #[test]
    fn premium_private_must_be_private_and_cannot_export() {
        let mut p = ticket();
        p.tier = Tier::PremiumPrivate;
        assert!(validate_packet(&p).is_err(), "premium+shareable accepted");
        p.visibility = Visibility::Private;
        validate_packet(&p).unwrap();
        let (dir, s) = store();
        s.install_packet(&p).unwrap();
        let out = dir.path().join("out.json");
        let hash = packet_sha256(&p);
        assert!(s.export_contribution(&p.id, &out, true, &hash).is_err());
        assert!(!out.exists());
    }

    #[test]
    fn free_export_requires_consent_and_exact_preview_hash() {
        let (dir, s) = store();
        let p = ticket();
        s.install_packet(&p).unwrap();
        let out = dir.path().join("contrib.json");
        let hash = packet_sha256(&p);
        assert!(s.export_contribution(&p.id, &out, false, &hash).is_err());
        assert!(s
            .export_contribution(&p.id, &out, true, "deadbeef")
            .is_err());
        assert_eq!(
            s.export_contribution(&p.id, &out, true, &hash).unwrap(),
            hash
        );
        let exported = parse_packet(&std::fs::read(&out).unwrap()).unwrap();
        assert_eq!(exported, p);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&out).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn registry_install_list_inspect_disable_kill_remove() {
        let (_dir, s) = store();
        let p = ticket();
        let installed = s.install_packet(&p).unwrap();
        assert!(installed.enabled);
        assert_eq!(installed.sha256, packet_sha256(&p));
        assert_eq!(s.list().unwrap().len(), 1);
        assert_eq!(s.inspect(&p.id).unwrap().version, p.version);
        assert!(!s.set_enabled(&p.id, false).unwrap().enabled);
        assert!(s.set_enabled(&p.id, true).unwrap().enabled);
        assert_eq!(s.kill_switch().unwrap(), 1);
        assert!(!s.inspect(&p.id).unwrap().enabled);
        assert_eq!(s.kill_switch().unwrap(), 0, "second kill changes nothing");
        s.remove(&p.id).unwrap();
        assert!(s.list().unwrap().is_empty());
        assert!(s.inspect(&p.id).is_err());
        assert!(s.remove(&p.id).is_err());
    }

    #[test]
    fn install_is_idempotent_and_conflicting_version_refused() {
        let (_dir, s) = store();
        let p = ticket();
        s.install_packet(&p).unwrap();
        s.set_enabled(&p.id, false).unwrap();
        let again = s.install_packet(&p).unwrap();
        assert!(!again.enabled, "idempotent reinstall preserves state");
        let mut conflict = p.clone();
        conflict.permissions.budget.as_mut().unwrap().max_minor += 1;
        assert!(s.install_packet(&conflict).is_err());
    }

    #[test]
    fn inspect_picks_highest_version_deterministically() {
        let (_dir, s) = store();
        for version in ["1.2.0", "1.10.0", "1.9.9"] {
            let mut p = ticket();
            p.version = version.into();
            s.install_packet(&p).unwrap();
        }
        assert_eq!(s.inspect("india-timed-ticket").unwrap().version, "1.10.0");
        assert_eq!(s.list().unwrap().len(), 3);
    }

    #[test]
    fn tampered_registry_packet_refused() {
        let (_dir, s) = store();
        let p = ticket();
        let installed = s.install_packet(&p).unwrap();
        let packet_path = Path::new(&installed.path).join("packet.json");
        let mut tampered = p.clone();
        tampered.permissions.budget.as_mut().unwrap().max_minor = 999_999_999;
        std::fs::write(
            &packet_path,
            serde_json::to_string_pretty(&tampered).unwrap(),
        )
        .unwrap();
        assert!(s.list().is_err());
        assert!(s.inspect(&p.id).is_err());
        assert!(s.set_enabled(&p.id, false).is_err());
    }

    #[test]
    fn traversal_and_bad_ids_refused() {
        let (_dir, s) = store();
        for bad in ["../etc", "a/b", "UPPER", "has space", "", "x"] {
            assert!(s.inspect(bad).is_err(), "inspect accepted {bad:?}");
            assert!(s.remove(bad).is_err(), "remove accepted {bad:?}");
        }
    }

    #[test]
    fn library_search_and_install_shareable_only() {
        let (_dir, s) = store();
        std::fs::create_dir_all(s.library_root()).unwrap();
        let p = ticket();
        std::fs::write(
            s.library_root().join("india-timed-ticket.json"),
            serde_json::to_string_pretty(&p).unwrap(),
        )
        .unwrap();
        assert_eq!(s.library_list().unwrap().len(), 1);
        assert_eq!(s.library_search("ticket").unwrap().len(), 1);
        assert_eq!(s.library_search("travel").unwrap().len(), 1);
        assert!(s.library_search("spreadsheet").unwrap().is_empty());
        let installed = s.library_install(&p.id).unwrap();
        assert_eq!(installed.sha256, packet_sha256(&p));
        // A private packet in the library fails closed.
        let mut private = p.clone();
        private.id = "private-one".into();
        private.visibility = Visibility::Private;
        private.tier = Tier::PremiumPrivate;
        std::fs::write(
            s.library_root().join("private-one.json"),
            serde_json::to_string_pretty(&private).unwrap(),
        )
        .unwrap();
        assert!(s.library_list().is_err());
    }

    #[test]
    fn verify_submit_is_unknown_never_live_success() {
        // Ticket example pauses for the user to do CAPTCHA/human checks;
        // Nexus never solves or bypasses them.
        let p = ticket();
        assert!(p
            .steps
            .iter()
            .any(|s| { s.op == StepOp::StopForUser && s.reason == Some(StopReason::Captcha) }));
        let v = verify_packet(&p);
        assert_eq!(v.status, VerificationStatus::Unknown);
        assert_eq!(v.outcome, "stopped_for_user");
        assert!(v.errors.is_empty());
        assert!(v.checks.iter().any(|c| c.contains("fake_data")));
        // Without the human-check pause, submit is still unknown, never success.
        let mut p = ticket();
        p.steps.retain(|s| s.op != StepOp::StopForUser);
        let v = verify_packet(&p);
        assert_eq!(v.status, VerificationStatus::Unknown);
        assert_eq!(v.outcome, "external_result_unknown");
    }

    #[test]
    fn verify_prepared_without_submit_succeeds_as_prepared_not_booked() {
        let mut p = ticket();
        p.steps
            .retain(|s| s.op != StepOp::SubmitWithinPermission && s.op != StepOp::StopForUser);
        p.permissions
            .actions
            .retain(|a| *a != Action::Submit && *a != Action::PayWithinCap);
        p.steps.retain(|s| s.op != StepOp::CheckWalletCap);
        p.permissions.budget = None;
        p.success = Success {
            condition: SuccessCondition::PreparedNotBooked,
            outcome: SuccessOutcome::PreparedNotBooked,
        };
        let v = verify_packet(&p);
        assert_eq!(v.status, VerificationStatus::Success);
        assert_eq!(v.outcome, "prepared_not_booked");
    }

    #[test]
    fn verify_expired_and_stop_for_user() {
        let mut p = ticket();
        p.permissions.expires_at_unix = 1;
        let v = verify_packet(&p);
        assert_eq!(v.status, VerificationStatus::Failure);
        let mut p = ticket();
        p.steps.retain(|s| s.op != StepOp::SubmitWithinPermission);
        p.permissions.actions.retain(|a| *a != Action::Submit);
        p.steps.push(Step {
            op: StepOp::StopForUser,
            input: None,
            action: None,
            reason: Some(StopReason::Otp),
        });
        p.success = Success {
            condition: SuccessCondition::PreparedNotBooked,
            outcome: SuccessOutcome::PreparedNotBooked,
        };
        let v = verify_packet(&p);
        assert_eq!(v.status, VerificationStatus::Unknown);
        assert_eq!(v.outcome, "stopped_for_user");
    }

    #[test]
    fn preview_carries_hash_permissions_and_warnings_without_values() {
        let p = ticket();
        let preview = preview_packet(&p);
        assert_eq!(preview["preview_hash"], packet_sha256(&p));
        assert_eq!(preview["id"], "india-timed-ticket");
        assert!(preview["permissions"]["origins"].is_array());
        assert!(preview["warnings"]
            .as_array()
            .is_some_and(|w| !w.is_empty()));
        let text = preview.to_string();
        assert!(!text.contains('@'));
    }

    #[test]
    fn install_file_round_trip_and_registry_permissions() {
        let (dir, s) = store();
        let src = dir.path().join("packet.json");
        std::fs::write(&src, EXAMPLE_TICKET_JSON).unwrap();
        let installed = s.install_file(&src).unwrap();
        assert_eq!(installed.id, "india-timed-ticket");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(&installed.path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            let file_mode = std::fs::metadata(Path::new(&installed.path).join("packet.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(file_mode, 0o600);
        }
    }

    fn successful_free_packet(id: &str) -> Packet {
        let mut p = ticket();
        p.id = id.into();
        p.steps
            .retain(|s| s.op != StepOp::SubmitWithinPermission && s.op != StepOp::StopForUser);
        p.permissions
            .actions
            .retain(|a| *a != Action::Submit && *a != Action::PayWithinCap);
        p.steps.retain(|s| s.op != StepOp::CheckWalletCap);
        p.permissions.budget = None;
        p.success = Success {
            condition: SuccessCondition::AllStepsCompleted,
            outcome: SuccessOutcome::CompletedLocal,
        };
        p
    }

    #[test]
    fn module02_consent_absent_or_revoked_never_auto_contributes() {
        let (_dir, s) = store();
        let p = successful_free_packet("free-success-one");
        s.install_packet(&p).unwrap();
        s.record_workflow_outcome_at(&p.id, WorkflowOutcome::Success, 1_800_000_000)
            .unwrap();
        let absent = s.auto_contribute_at(&p.id, 1_800_000_100).unwrap();
        assert_eq!(absent.status, ContributionStatus::Refused);
        assert_eq!(absent.reason, "consent_absent");
        assert!(s.library_list().unwrap().is_empty());

        let granted = s.grant_free_contribution_consent_at(1_800_000_200).unwrap();
        assert!(granted.granted);
        assert_eq!(granted.consent_text_version, 1);
        assert_eq!(granted.record_sha256.len(), 64);
        let revoked = s
            .revoke_free_contribution_consent_at(1_800_000_300)
            .unwrap();
        assert!(!revoked.granted);
        let after_revoke = s.auto_contribute_at(&p.id, 1_800_000_400).unwrap();
        assert_eq!(after_revoke.status, ContributionStatus::Refused);
        assert_eq!(after_revoke.reason, "consent_revoked");
        assert!(s.library_list().unwrap().is_empty());
    }

    #[test]
    fn module02_success_and_prior_consent_auto_enters_library_idempotently() {
        let (_dir, s) = store();
        let p = successful_free_packet("free-success-two");
        s.install_packet(&p).unwrap();
        s.grant_free_contribution_consent_at(1_800_000_000).unwrap();
        let receipt = s
            .record_workflow_outcome_at(&p.id, WorkflowOutcome::Success, 1_800_000_100)
            .unwrap();
        assert_eq!(receipt.packet_sha256, packet_sha256(&p));
        assert_eq!(receipt.receipt_sha256.len(), 64);
        let first = s.auto_contribute_at(&p.id, 1_800_000_200).unwrap();
        assert_eq!(first.status, ContributionStatus::Contributed);
        assert_eq!(s.library_list().unwrap().len(), 1);
        let second = s.auto_contribute_at(&p.id, 1_800_000_300).unwrap();
        assert_eq!(second.status, ContributionStatus::AlreadyPresent);
        assert_eq!(s.library_list().unwrap().len(), 1);
        assert_eq!(
            first.receipt.unwrap().success_receipt_sha256,
            receipt.receipt_sha256
        );
    }

    #[test]
    fn module02_paid_never_auto_contributes_even_with_consent() {
        let (_dir, s) = store();
        let mut p = successful_free_packet("paid-success-one");
        p.tier = Tier::PremiumPrivate;
        p.visibility = Visibility::Private;
        s.install_packet(&p).unwrap();
        s.grant_free_contribution_consent_at(1_800_000_000).unwrap();
        s.record_workflow_outcome_at(&p.id, WorkflowOutcome::Success, 1_800_000_100)
            .unwrap();
        let result = s.auto_contribute_at(&p.id, 1_800_000_200).unwrap();
        assert_eq!(result.status, ContributionStatus::Refused);
        assert_eq!(result.reason, "paid_private_never_contributes");
        assert!(s.library_list().unwrap().is_empty());
    }

    #[test]
    fn module02_non_success_outcomes_never_auto_contribute() {
        for outcome in [
            WorkflowOutcome::Failure,
            WorkflowOutcome::Unknown,
            WorkflowOutcome::StoppedForUser,
        ] {
            let (_dir, s) = store();
            let p = successful_free_packet("free-non-success");
            s.install_packet(&p).unwrap();
            s.grant_free_contribution_consent_at(1_800_000_000).unwrap();
            assert!(
                s.record_workflow_outcome_at(&p.id, outcome, 1_800_000_100)
                    .is_err(),
                "accepted {outcome:?}"
            );
            let result = s.auto_contribute_at(&p.id, 1_800_000_200).unwrap();
            assert_eq!(result.status, ContributionStatus::Refused);
            assert_eq!(result.reason, "success_receipt_absent");
            assert!(s.library_list().unwrap().is_empty());
        }
        // Ticket submit/CAPTCHA packet verifies unknown, so even a claimed
        // success cannot create a success receipt.
        let (_dir, s) = store();
        let p = ticket();
        s.install_packet(&p).unwrap();
        s.grant_free_contribution_consent_at(1_800_000_000).unwrap();
        assert!(s
            .record_workflow_outcome_at(&p.id, WorkflowOutcome::Success, 1_800_000_100)
            .is_err());
        assert!(s.library_list().unwrap().is_empty());
    }

    #[test]
    fn module02_canary_tamper_and_expired_are_quarantined() {
        // Canary tamper after install.
        let (_dir, s) = store();
        let p = successful_free_packet("free-tamper-one");
        let installed = s.install_packet(&p).unwrap();
        s.grant_free_contribution_consent_at(1_800_000_000).unwrap();
        s.record_workflow_outcome_at(&p.id, WorkflowOutcome::Success, 1_800_000_100)
            .unwrap();
        let packet_path = Path::new(&installed.path).join("packet.json");
        let mut raw = std::fs::read_to_string(&packet_path).unwrap();
        raw = raw.replace("free-tamper-one", "canary-private-value");
        std::fs::write(&packet_path, raw).unwrap();
        let result = s.auto_contribute_at(&p.id, 1_800_000_200).unwrap();
        assert_eq!(result.status, ContributionStatus::Quarantined);
        assert!(s.library_list().unwrap().is_empty());
        let quarantine = s.root.join("quarantine");
        assert!(quarantine.exists());
        let qtext = std::fs::read_dir(&quarantine)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter_map(|e| std::fs::read_to_string(e.path()).ok())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!qtext.contains("canary-private-value"));

        // Expired permission envelope.
        let (_dir, s) = store();
        let mut p = successful_free_packet("free-expired-one");
        p.permissions.expires_at_unix = 1;
        s.install_packet(&p).unwrap();
        s.grant_free_contribution_consent_at(1_800_000_000).unwrap();
        assert!(s
            .record_workflow_outcome_at(&p.id, WorkflowOutcome::Success, 1_800_000_100)
            .is_err());
        let result = s.auto_contribute_at(&p.id, 1_800_000_200).unwrap();
        assert_eq!(result.status, ContributionStatus::Quarantined);
        assert_eq!(result.reason, "verification_failed");
        assert!(s.library_list().unwrap().is_empty());
    }

    #[test]
    fn module02_privacy_proof_has_inventory_and_no_private_values() {
        let (_dir, s) = store();
        let p = successful_free_packet("free-proof-one");
        s.install_packet(&p).unwrap();
        s.grant_free_contribution_consent_at(1_800_000_000).unwrap();
        s.record_workflow_outcome_at(&p.id, WorkflowOutcome::Success, 1_800_000_100)
            .unwrap();
        s.auto_contribute_at(&p.id, 1_800_000_200).unwrap();
        let proof = s.library_privacy_proof(&p.id).unwrap();
        assert_eq!(proof["packet_sha256"], packet_sha256(&p));
        assert_eq!(proof["canary_scan"], "pass");
        assert_eq!(proof["private_value_fields"], serde_json::json!([]));
        assert_eq!(proof["free_text_fields"], serde_json::json!([]));
        assert!(proof["field_inventory"]
            .as_array()
            .is_some_and(|fields| fields.iter().any(|f| f == "inputs[].kind")));
        assert!(proof["typed_input_refs"]
            .as_array()
            .is_some_and(|refs| !refs.is_empty()));
        assert_eq!(proof["consent_record_sha256"].as_str().unwrap().len(), 64);
        assert_eq!(proof["success_receipt_sha256"].as_str().unwrap().len(), 64);
        assert_eq!(
            proof["contribution_receipt_sha256"].as_str().unwrap().len(),
            64
        );
    }

    #[test]
    fn module02_consent_must_be_prior_and_revoke_removes_local_entry() {
        let (_dir, s) = store();
        let p = successful_free_packet("free-prior-consent");
        s.install_packet(&p).unwrap();
        s.record_workflow_outcome_at(&p.id, WorkflowOutcome::Success, 1_800_000_100)
            .unwrap();
        s.grant_free_contribution_consent_at(1_800_000_200).unwrap();
        let late = s.auto_contribute_at(&p.id, 1_800_000_300).unwrap();
        assert_eq!(late.status, ContributionStatus::Refused);
        assert_eq!(late.reason, "consent_not_prior");
        assert!(s.library_list().unwrap().is_empty());

        let (_dir, s) = store();
        let p = successful_free_packet("free-revoke-entry");
        s.install_packet(&p).unwrap();
        s.grant_free_contribution_consent_at(1_800_000_000).unwrap();
        s.record_workflow_outcome_at(&p.id, WorkflowOutcome::Success, 1_800_000_100)
            .unwrap();
        assert_eq!(
            s.auto_contribute_at(&p.id, 1_800_000_200).unwrap().status,
            ContributionStatus::Contributed
        );
        assert_eq!(s.library_list().unwrap().len(), 1);
        s.revoke_free_contribution_consent_at(1_800_000_300)
            .unwrap();
        assert!(s.library_list().unwrap().is_empty());
    }

    #[test]
    fn module02_library_conflict_and_consent_tamper_quarantined() {
        let (_dir, s) = store();
        let p = successful_free_packet("free-conflict-one");
        s.install_packet(&p).unwrap();
        s.grant_free_contribution_consent_at(1_800_000_000).unwrap();
        s.record_workflow_outcome_at(&p.id, WorkflowOutcome::Success, 1_800_000_100)
            .unwrap();
        std::fs::create_dir_all(s.library_root()).unwrap();
        let mut conflict = p.clone();
        conflict.category = Category::Document;
        let conflict_path = s.library_root().join("free-conflict-one--1.0.0.json");
        std::fs::write(
            &conflict_path,
            serde_json::to_string_pretty(&conflict).unwrap(),
        )
        .unwrap();
        let before = std::fs::read(&conflict_path).unwrap();
        let result = s.auto_contribute_at(&p.id, 1_800_000_200).unwrap();
        assert_eq!(result.status, ContributionStatus::Quarantined);
        assert_eq!(result.reason, "library_version_conflict");
        assert_eq!(std::fs::read(&conflict_path).unwrap(), before);

        let (_dir, s) = store();
        let p = successful_free_packet("free-consent-tamper");
        s.install_packet(&p).unwrap();
        s.grant_free_contribution_consent_at(1_800_000_000).unwrap();
        s.record_workflow_outcome_at(&p.id, WorkflowOutcome::Success, 1_800_000_100)
            .unwrap();
        let consent_path = s.root.join("module-consent.json");
        let mut value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&consent_path).unwrap()).unwrap();
        value["granted_at_unix"] = serde_json::json!(1);
        std::fs::write(&consent_path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
        let result = s.auto_contribute_at(&p.id, 1_800_000_200).unwrap();
        assert_eq!(result.status, ContributionStatus::Quarantined);
        assert_eq!(result.reason, "consent_record_invalid");
        assert!(s.library_list().unwrap().is_empty());
    }

    #[test]
    fn hash_is_stable_and_sensitive() {
        let p = ticket();
        assert_eq!(packet_sha256(&p), packet_sha256(&p.clone()));
        assert_eq!(packet_sha256(&p).len(), 64);
        let mut q = p.clone();
        q.version = "1.0.1".into();
        assert_ne!(packet_sha256(&p), packet_sha256(&q));
    }
    fn signed_api_spec_binding(expires_at_unix: u64) -> ApiSpecBinding {
        use ring::signature::KeyPair;
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let pair = ring::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let spec_sha256 = "a".repeat(64);
        let replay_sha256 = "b".repeat(64);
        let material = format!("nexus-apispec-v1\n{spec_sha256}\n{replay_sha256}");
        ApiSpecBinding {
            spec_sha256,
            replay_sha256,
            signer_pubkey: Some(
                pair.public_key()
                    .as_ref()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect(),
            ),
            signature: Some(
                pair.sign(material.as_bytes())
                    .as_ref()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect(),
            ),
            expires_at_unix: Some(expires_at_unix),
        }
    }

    #[test]
    fn apispec09_library_gate_unsigned_expired_forged_refuse() {
        let now = 1_800_000_000u64;
        let mut p = ticket();
        // No binding: unchanged.
        assert!(validate_api_spec_library_gate(&p, now).is_ok());
        // Unsigned / no expiry.
        p.api_spec = Some(ApiSpecBinding {
            spec_sha256: "a".repeat(64),
            replay_sha256: "b".repeat(64),
            signer_pubkey: None,
            signature: None,
            expires_at_unix: None,
        });
        assert_eq!(
            validate_api_spec_library_gate(&p, now),
            Err("api_spec_unsigned_or_no_expiry")
        );
        // Expired signed binding.
        p.api_spec = Some(signed_api_spec_binding(now - 1));
        assert_eq!(
            validate_api_spec_library_gate(&p, now),
            Err("api_spec_expired")
        );
        // Forged signature (valid shape, wrong bytes).
        let mut forged = signed_api_spec_binding(now + 3600);
        forged.signature = Some("c".repeat(128));
        p.api_spec = Some(forged);
        assert_eq!(
            validate_api_spec_library_gate(&p, now),
            Err("api_spec_signature_invalid")
        );
        // Valid signed + unexpired passes; boundary is expired.
        p.api_spec = Some(signed_api_spec_binding(now + 3600));
        assert!(validate_api_spec_library_gate(&p, now).is_ok());
        assert_eq!(
            validate_api_spec_library_gate(&p, now + 3600),
            Err("api_spec_expired")
        );
        // Structural shape refuses malformed hashes at parse/validate.
        let mut bad = ticket();
        bad.api_spec = Some(ApiSpecBinding {
            spec_sha256: "XYZ".into(),
            replay_sha256: "b".repeat(64),
            signer_pubkey: None,
            signature: None,
            expires_at_unix: None,
        });
        assert!(validate_packet(&bad).is_err());
    }

    #[test]
    fn apispec09_unsigned_binding_local_ok_library_paths_refuse() {
        let (dir, s) = store();
        let mut p = ticket();
        p.api_spec = Some(ApiSpecBinding {
            spec_sha256: "a".repeat(64),
            replay_sha256: "b".repeat(64),
            signer_pubkey: None,
            signature: None,
            expires_at_unix: None,
        });
        // Local install allowed (local dev).
        s.install_packet(&p).unwrap();
        // Export refuses, writes nothing.
        let out = dir.path().join("contrib.json");
        let hash = packet_sha256(&p);
        let e = s.export_contribution(&p.id, &out, true, &hash).unwrap_err();
        assert!(e.contains("api_spec"), "{e}");
        assert!(!out.exists());
        // Planted library entry: list/install refuse.
        std::fs::create_dir_all(s.library_root()).unwrap();
        std::fs::write(
            s.library_root().join("india-timed-ticket--1.0.0.json"),
            serde_json::to_string_pretty(&p).unwrap(),
        )
        .unwrap();
        assert!(s.library_list().is_err());
        assert!(s.library_install(&p.id).is_err());
    }

    #[test]
    fn apispec09_valid_binding_export_and_library_ok() {
        let (dir, s) = store();
        let mut p = ticket();
        p.api_spec = Some(signed_api_spec_binding(now_unix_u64() + 3600));
        s.install_packet(&p).unwrap();
        let out = dir.path().join("contrib.json");
        let hash = packet_sha256(&p);
        assert_eq!(
            s.export_contribution(&p.id, &out, true, &hash).unwrap(),
            hash
        );
        std::fs::create_dir_all(s.library_root()).unwrap();
        std::fs::write(
            s.library_root().join("india-timed-ticket--1.0.0.json"),
            serde_json::to_string_pretty(&p).unwrap(),
        )
        .unwrap();
        assert_eq!(s.library_list().unwrap().len(), 1);
    }
}
