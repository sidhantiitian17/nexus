//! Error contract (docs/ERROR-CONTRACT.md): one exit-code scheme and
//! strict argument checking for CLI modes. Error bodies stay
//! `{code, message, retryable, details?}` via `make_error_obj`;
//! messages and details are value-free (never echo argument values).

/// Exit classes: 0 success, 1 runtime refusal/failure, 2 usage or
/// malformed input, 130 interrupted by signal. Unknown codes are
/// runtime failures (1), never usage — fail closed.
pub fn exit_code_for(code: &str) -> u8 {
    match code {
        "MALFORMED_INPUT" | "UNSUPPORTED_OP" | "INVALID_URL" | "INVALID_CDP_URL"
        | "MISSING_PARAM" | "BUNDLE_INVALID" | "LEDGER_INVALID" => 2,
        _ => 1,
    }
}

/// A strict-args rejection: a value-free message plus a typed
/// `next_step` hint. The hint names a flag and a correction kind; it
/// is never an executable replacement command, never carries a value,
/// and is never auto-applied — a corrected command goes through
/// normal approval like any other. Gate tests replay each hint kind
/// in a fixture harness and require a clean argv.
#[derive(Debug)]
pub struct ArgError {
    pub message: String,
    pub next_step_kind: &'static str,
    pub next_step_flag: Option<String>,
}

impl ArgError {
    fn new(message: String, next_step_kind: &'static str, flag: Option<&str>) -> Self {
        ArgError {
            message,
            next_step_kind,
            next_step_flag: flag.map(str::to_string),
        }
    }
}

/// Strictly validate the arguments after a subcommand: only `allowed`
/// flags, each exactly once and each followed by a value. Stray
/// positionals, unknown flags, duplicates and missing values are
/// rejected. The error message names flags only, never values, so a
/// stray secret on the command line is not echoed back.
pub fn check_args(args: &[String], allowed: &[&str]) -> Result<(), ArgError> {
    let mut seen: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if !arg.starts_with("--") {
            return Err(ArgError::new(
                "unexpected positional argument".to_string(),
                "remove_positional",
                None,
            ));
        }
        if !allowed.contains(&arg) {
            // Value-free: `--bogus=<secret>` ka value kabhi echo
            // nahi, sirf flag naam (CLI-STRICT-03).
            let flag = arg.split('=').next().unwrap_or(arg);
            return Err(ArgError::new(
                format!("unknown argument {flag}"),
                "drop_or_correct_flag",
                Some(flag),
            ));
        }
        if seen.contains(&arg) {
            return Err(ArgError::new(
                format!("duplicate argument {arg}"),
                "keep_one_occurrence",
                Some(arg),
            ));
        }
        seen.push(arg);
        // CLI-STRICT-07 (agent16): empty/flag-jaisi value
        // missing-value hai (pay --hash --ttl-secs mein hash
        // literal flag banta tha, ttl default par sign hota tha;
        // bundle --id "" downstream not-found deta tha).
        match args.get(i + 1) {
            Some(v) if !v.is_empty() && !(v.starts_with('-') && v.len() > 1) => {}
            _ => {
                return Err(ArgError::new(
                    format!("argument {arg} needs a value"),
                    "supply_value",
                    Some(arg),
                ))
            }
        }
        i += 2;
    }
    Ok(())
}

/// Typed recovery contract for browser/session errors (Agent15).
///
/// `retryable` means: resending the *same logical request* is safe
/// **after** performing `next_step_kind`, because the failure is
/// known to have happened before any side effect was dispatched
/// (stale/unknown ref, blocked click, browser never launched), or
/// the step is a pure re-observation (re-wait). It never means
/// "retry immediately, blind".
///
/// Fail-closed rules:
/// - Unknown outcome (TIMEOUT, SESSION_CLOSED, NAVIGATION_FAILED,
///   CLICK_NOT_DELIVERED, PAY_UNKNOWN, INTERNAL_ERROR, ...) is
///   `retryable: false` with a verify/reconcile next step. A blind
///   agent must re-observe state before deciding; it must never
///   auto-retry a request whose side effect may already have landed.
/// - Policy/bundle/secret refusals are `retryable: false`; the next
///   step names the approval/provisioning fix, never a bypass.
/// - Unknown codes return `None`: no invented hint, retryable stays
///   false at the call site.
/// - Every string here is a static literal: no argument values, URLs,
///   page content or secret values can leak through this table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ErrorContract {
    pub retryable: bool,
    pub next_step_kind: &'static str,
    pub next_step_message: &'static str,
}

const fn spec(retryable: bool, kind: &'static str, msg: &'static str) -> ErrorContract {
    ErrorContract {
        retryable,
        next_step_kind: kind,
        next_step_message: msg,
    }
}

/// Stable code -> (retryable, nextStep) mapping. Codes are never
/// renamed once shipped; add new codes here, never repurpose one.
pub fn error_contract_for(code: &str) -> Option<ErrorContract> {
    Some(match code {
        // Pre-dispatch staleness: nothing was acted on. Re-discover
        // (fresh refs / state-diff), then the same logical step is safe.
        "STALE_REF" | "UNKNOWN_REF" | "REF_CHANGED" | "CLICK_BLOCKED" => spec(
            true,
            "rediscover_then_retry",
            "Re-discover the page to get fresh refs, then retry the step once.",
        ),
        "TARGET_NOT_FOUND" => spec(
            true,
            "rediscover_or_wait_then_retry",
            "Wait for the target or re-discover the page, then retry the step once.",
        ),
        "DOCUMENT_REPLACED" => spec(
            true,
            "rewait_on_new_document",
            "The document was replaced; wait again on the new document.",
        ),
        "AMBIGUOUS_TARGET" => spec(
            false,
            "narrow_target",
            "Narrow the target (use a discover ref) so exactly one element matches.",
        ),
        // Unknown outcome: the side effect may have landed. Verify first.
        "TIMEOUT"
        | "CDP_TIMEOUT"
        | "NAVIGATION_FAILED"
        | "CLICK_NOT_DELIVERED"
        | "ASSERTION_FAILED"
        | "INTERNAL_ERROR" => spec(
            false,
            "verify_state_before_retry",
            "Re-observe page state first; retry only if the effect did not happen.",
        ),
        "SESSION_CLOSED"
        | "BROWSER_UNAVAILABLE"
        | "CDP_EOF"
        | "CDP_NO_SESSION"
        | "CDP_CLOSED"
        | "CDP_INTERRUPTED" => spec(
            false,
            "restart_session_verify_state",
            "Restart the session, re-observe state, then decide; do not blind-retry.",
        ),
        // Browser never started: no side effect possible.
        // RESET-ISOLATION-01: isolation clear failed; reset is
        // idempotent and retains its origin set, so one retry is
        // safe. Never reuse the browser until a reset succeeds.
        "RESET_FAILED" => spec(
            true,
            "retry_reset_once",
            "Retry reset once; do not reuse this browser for another task until reset succeeds.",
        ),
        "BROWSER_LAUNCH_FAILED" => spec(
            true,
            "run_sandbox_probe_then_retry",
            "Run the sandbox probe, fix the launch cause, then retry.",
        ),
        "CHROME_NOT_FOUND" => spec(
            true,
            "install_chrome_or_set_path",
            "Install Chrome/Chromium or set NEXUS_CHROME_PATH, then retry.",
        ),
        "CHROME_NOT_EXECUTABLE" => spec(
            true,
            "make_chrome_executable_or_set_path",
            "Make the Chrome binary executable or set NEXUS_CHROME_PATH, then retry.",
        ),
        "ROOT_FORBIDDEN" => spec(
            true,
            "rerun_as_non_root",
            "Run Nexus as a normal non-root user, then retry. Do not add --no-sandbox.",
        ),
        "SANDBOX_PROBE_FAILED"
        | "SANDBOX_FAILED"
        | "SANDBOX_UNAVAILABLE"
        | "SANDBOX_EVIDENCE_MISSING"
        | "SANDBOX_BROWSER_MISMATCH"
        | "SANDBOX_RENDERER_UNBOUND" => spec(
            false,
            "run_sandbox_probe",
            "Run the sandbox probe and fix sandboxing; never weaken it to proceed.",
        ),
        // Human / policy gates: never auto-retry, never bypass.
        "HANDOFF_REQUIRED" => spec(
            false,
            "human_handoff",
            "Stop and hand off to the human; do not retry automatically.",
        ),
        "PLAIN_FILL_SENSITIVE_FIELD" => spec(
            false,
            "use_secret_ref",
            "Fill sensitive fields only via a secretRef; never send the raw value.",
        ),
        "EGRESS_GATE_REQUIRED"
        | "EGRESS_GATE_FAILED"
        | "BUNDLE_NOT_ALLOWED"
        | "BUNDLE_ACTION_NOT_ALLOWED"
        | "BUNDLE_NOT_APPROVED"
        | "BUNDLE_EXPIRED" => spec(
            false,
            "fix_permission_bundle",
            "Get an approved permission bundle covering this action; do not bypass the gate.",
        ),
        "TRADE_CALC_REQUIRED" => spec(
            false,
            "fix_calculation",
            "Send the calculation to trade_check, then trade_propose; a bare order is never taken.",
        ),
        "SEND_NOT_APPROVED" => spec(
            false,
            "human_approval",
            "To pay, use pay_preview and pay. For another form, start with a permission that the person approved and that names its path in `sends`.",
        ),
        "BUNDLE_BUDGET_EXCEEDED" => spec(
            false,
            "request_new_bundle_approval",
            "Budget exhausted; request a newly approved bundle before spending more.",
        ),
        "OBSERVE_FIELD_NOT_ALLOWED" => spec(
            false,
            "fix_permission_bundle",
            "Requested observe field is not declared in this bundle's observeFields grant.",
        ),
        "OBSERVE_BUDGET_EXCEEDED" => spec(
            false,
            "request_new_bundle_approval",
            "Observe grant budget exhausted; request a newly approved bundle to read more.",
        ),
        "OBSERVE_GENERATION_MISMATCH" => spec(
            true,
            "rediscover_then_retry",
            "Document changed between authorization and observe read; no data returned.",
        ),
        "BUNDLE_DUPLICATE_SPEND" => spec(
            false,
            "verify_state_before_retry",
            "This spend already exists; reconcile the ledger, do not spend again.",
        ),
        "SECRET_INPUT_CANCELLED" => spec(
            false,
            "provision_secret",
            "Typing was cancelled; run the same command again.",
        ),
        "SECRET_INPUT_UNREADABLE" => spec(
            false,
            "provision_secret",
            "The value could not be read; run the command in a normal terminal.",
        ),
        "UPSTOX_STALE" | "UPSTOX_RATE_LIMITED" | "UPSTOX_NET" | "UPSTOX_HTTP" | "UPSTOX_TIMEOUT" | "UPSTOX_CLOSED" | "UPSTOX_STALLED" => spec(
            true,
            "wait_for_live_prices",
            "Live prices are away; the engine reconnects by itself. Do not trade on old prices.",
        ),
        "UPSTOX_TOKEN_REFUSED" | "UPSTOX_TOKEN_SHAPE" => spec(
            false,
            "ask_person_for_new_token",
            "The person must store a fresh read-only token on their own machine. Never ask for its value.",
        ),
        "UPSTOX_REDIRECT_REFUSED" | "UPSTOX_SOCKET_REFUSED" | "UPSTOX_SOCKET_DENIED" | "UPSTOX_FORMAT_MISMATCH" | "UPSTOX_TLS_REFUSED" | "UPSTOX_PROTOCOL" | "UPSTOX_STOPPED" | "UPSTOX_SYMBOL" | "UPSTOX_INSTRUMENT_DATA" | "UPSTOX_REPLY_BAD" | "UPSTOX_FRAME_BAD" | "UPSTOX_PRICE" | "UPSTOX_TIME" | "UPSTOX_QTY" | "UPSTOX_ENDPOINT_REFUSED" | "UPSTOX_RANDOM" | "UPSTOX_THREAD" | "UPSTOX_CHECK_FAILED" => spec(
            false,
            "use_replay_source",
            "Live prices cannot be trusted now; run trade live-check, or use the replay source.",
        ),
        "SECRET_NOT_FOUND" => spec(
            false,
            "provision_secret",
            "Provision the secret into the vault first; never paste its value in a request.",
        ),
        "SECRET_HOST_MISMATCH" => spec(
            false,
            "verify_secret_host_binding",
            "Check the secret is bound to this host; do not retry on a mismatched host.",
        ),
        "SECRET_ID_INVALID" => spec(
            false,
            "fix_secret_id",
            "Use a valid secret id matching [a-z0-9-]{1,64} without leading or trailing hyphens.",
        ),
        "SECRET_VALUE_TOO_SHORT" => spec(
            false,
            "provision_secret",
            "Re-provision the secret with at least 4 characters; never send its value in a request.",
        ),
        "SECRET_STORE_CORRUPT" => spec(
            false,
            "repair_secret_vault",
            "Repair or remove the corrupt/symlinked entry in the secret vault before retrying.",
        ),
        // Money unknown-outcome: reconcile, never re-pay blind.
        "PAY_UNKNOWN" | "PAY_STILL_UNKNOWN" => spec(
            false,
            "reconcile_before_retry",
            "Reconcile the payment state first; never re-pay while the outcome is unknown.",
        ),
        // Caller input: a corrected request is a new request.
        "MALFORMED_INPUT" | "INVALID_URL" | "INVALID_CDP_URL" => spec(
            false,
            "fix_input",
            "Correct the malformed input, then send the corrected request.",
        ),
        "MISSING_PARAM" => spec(
            false,
            "supply_missing_param",
            "Supply the missing parameter, then send the corrected request.",
        ),
        "UNSUPPORTED_OP" => spec(
            false,
            "use_supported_op",
            "Use a supported op; check the op name against the API spec.",
        ),
        "OUTPUT_TOO_LARGE" => spec(
            false,
            "narrow_request",
            "Narrow the request (smaller scope/limit) so the response fits.",
        ),
        "REPLAY_STEP_FAILURES" => spec(
            false,
            "inspect_failed_steps",
            "Inspect details.failedSteps and re-observe state before re-running steps.",
        ),
        // REPLAY-GUARD-01: preflight refusal executed 0 steps;
        // fix the replay (keys/ops/flags), never resend as-is.
        "REPLAY_PREFLIGHT_REFUSED"
        | "FORBIDDEN_IN_REPLAY"
        | "CONTINUATION_AFTER_FAILURE_FORBIDDEN" => spec(
            false,
            "fix_replay_preflight",
            "Fix details.violations (keys, ops, flags), then send the corrected replay.",
        ),
        "MISSING_IDEMPOTENCY_KEY" => spec(
            false,
            "supply_idempotency_key",
            "Add an idempotencyKey to the replay or each effect step, then resend.",
        ),
        "DUPLICATE_IDEMPOTENCY_KEY" | "IDEMPOTENCY_KEY_CONFLICT" | "ALREADY_EXECUTED" => spec(
            false,
            "verify_state_before_retry",
            "This idempotency key was already claimed; verify state, do not resubmit the effect.",
        ),
        "REPLAY_OUTCOME_UNKNOWN" => spec(
            false,
            "verify_state_before_retry",
            "Effect outcome is unknown; re-observe state and reconcile, never blind-retry.",
        ),
        // ---- Page actions (docs/PAGE-ACTIONS.md). ----
        "TARGET_NOT_USABLE" => spec(
            true,
            "rediscover_or_wait_then_retry",
            "Nothing was done. Wait until the target is enabled, visible and uncovered, then retry once.",
        ),
        "WRONG_CONTROL" => spec(
            false,
            "use_other_op",
            "Nothing was done. Use the op in details.useOp on this control.",
        ),
        "OPTION_NOT_AVAILABLE" => spec(
            false,
            "pick_listed_option",
            "Nothing was chosen. Pick one enabled entry of details.options, by its value.",
        ),
        "INVALID_FIELD_VALUE" => spec(
            false,
            "fix_value",
            "The field was left alone. Send the value in the form of details.expected, within details.allowed.",
        ),
        "EFFECT_NOT_CONFIRMED" => spec(
            false,
            "verify_state_before_retry",
            "Re-observe page state first; retry only if the effect did not happen.",
        ),
        "UPLOAD_NOT_APPROVED" => spec(
            false,
            "human_approval",
            "Ask for a permission that lists the file (name, path, sha256) for this site; use its name here.",
        ),
        "UPLOAD_FILE_CHANGED" => spec(
            false,
            "request_new_bundle_approval",
            "The file differs from the approved one or is gone. Ask the person; a new file needs a new permission.",
        ),
        "PRESS_SENSITIVE_FIELD" => spec(
            false,
            "use_secret_ref",
            "Printable press into sensitive focus is refused; fill secrets only via secretRef.",
        ),
        // ---- Paper run engine (docs/TRADE-RUN.md). ----
        "TRADE_HUMAN_ONLY"
        | "BUNDLE_HUMAN_ONLY"
        | "PAY_HUMAN_ONLY"
        | "TRUST_HUMAN_ONLY"
        | "TATKAL_HUMAN_ONLY"
        | "MODULE_HUMAN_ONLY" => spec(
            false,
            "human_approval",
            "Show the person the limits and the approve command; only they can run it, in their own terminal.",
        ),
        "HUMAN_KEY_NOT_SET_UP" => spec(
            false,
            "human_setup",
            "The person must first set up their approval key in their own terminal; an agent cannot.",
        ),
        "TRADE_ENGINE_NOT_RUNNING" => spec(
            false,
            "human_start_engine",
            "Ask the person to start the paper engine in their own terminal: scripts/paper-run.sh",
        ),
        "TRADE_ENGINE_NO_REPLY" | "TRADE_ENGINE_FAILED" | "TRADE_JOURNAL_IO" | "TRADE_JOURNAL_CORRUPT" => spec(
            false,
            "ask_human_to_check_engine",
            "The engine stopped or cannot save its record. Tell the person; do not go around it.",
        ),
        "PLAN_CALC_UNVERIFIED" => spec(
            false,
            "check_calculation",
            "Pass trade_check for every candidate and use the certificate ids it returns.",
        ),
        "TRADE_REDO_LIMIT" => spec(
            false,
            "drop_symbol",
            "Leave this stock out of the plan; another stock or no trade is fine.",
        ),
        "TRADE_NO_SNAPSHOT" | "SNAPSHOT_STALE" | "TRADE_SNAPSHOT_MIXED" => spec(
            false,
            "take_new_snapshot",
            "Call trade_snapshot, redo the numbers on it and check them again.",
        ),
        "TRADE_PLAN_ACTIVE" => spec(
            false,
            "watch_status",
            "A plan is running or shares are held. Watch trade_status until it is finished.",
        ),
        "TRADE_KILLED" | "TRADE_RESCUE" | "TRADE_ENDED" | "TRADE_SESSION_OVER" => spec(
            false,
            "stop_for_today",
            "No new plan can start now. Read trade_report; do not look for a way around it.",
        ),
        "TRADE_SYMBOL_UNKNOWN" | "TRADE_NOTHING_TO_FREEZE" => spec(
            false,
            "read_market",
            "Call trade_market and use the stocks it lists.",
        ),
        // ---- Wave 1-3 modules (consent, deadline, MCP, warm reset). ----
        // Caller input: a corrected request is a new request.
        "CONSENT_BAD_METHOD"
        | "CONSENT_BAD_URL"
        | "CONSENT_BAD_HEADER"
        | "CONSENT_HEADER_FORBIDDEN"
        | "CONSENT_DUPLICATE_HEADER"
        | "CONSENT_BODY_TOO_LARGE"
        | "CONSENT_BAD_TTL"
        | "CONSENT_BAD_DIGEST"
        | "CONSENT_BAD_LABEL"
        | "CONSENT_BAD_REQUEST"
        | "CONSENT_TARGET_NOT_LOOPBACK"
        | "TARGET_NOT_LOOPBACK"
        | "DEADLINE_IN_PAST"
        | "DEADLINE_TOO_FAR"
        | "INVALID_WORKFLOW" => spec(
            false,
            "fix_input",
            "Correct the malformed input, then send the corrected request.",
        ),
        // Consent is human-only (owner rule): never self-approve.
        "CONSENT_HUMAN_ONLY" => spec(
            false,
            "human_approval",
            "Ask the human operator to approve outside the agent channel.",
        ),
        // Reasons why a root command of human_approval refused, or why this
        // machine has no approver yet. All of them are the person's to fix.
        "CONSENT_NO_APPROVER"
        | "HUMAN_ROOT_REQUIRED"
        | "HUMAN_SUDO_REQUIRED"
        | "HUMAN_SUDO_CACHED"
        | "HUMAN_SUDO_NOT_PROTECTED"
        | "HUMAN_SUDO_CHECK_FAILED"
        | "HUMAN_BINARY_NOT_TRUSTED"
        | "HUMAN_TTY_REQUIRED"
        | "HUMAN_KEY_EXISTS"
        | "HUMAN_KEY_NOT_TRUSTED"
        | "HUMAN_KEY_INVALID"
        | "HUMAN_KEY_IO"
        | "HUMAN_CODE_WRONG"
        | "HUMAN_USER_SWITCH"
        | "HUMAN_USER_UNKNOWN" => spec(
            false,
            "human_approval",
            "A person must do this in their own terminal; an agent must not try.",
        ),
        "HUMAN_BAD_CODE"
        | "HUMAN_PENDING_NOT_FOUND"
        | "HUMAN_PENDING_UNSAFE"
        | "HUMAN_PENDING_INVALID"
        | "HUMAN_TEXT_TOO_LONG"
        | "HUMAN_APPROVAL_INVALID"
        | "GRANT_PLAN_INVALID"
        | "GRANT_ORIGIN" => spec(
            false,
            "fix_input",
            "Correct the plan or file; a changed plan needs its own human approval.",
        ),
        // A run that cannot open: nothing was released by it.
        "GRANT_UNSIGNED"
        | "GRANT_BAD_SIGNATURE"
        | "GRANT_PLAN_MISMATCH"
        | "GRANT_EXPIRED"
        | "GRANT_REPLAYED"
        | "HUMAN_EXPIRED" => spec(
            false,
            "request_new_human_approval",
            "This approval opens nothing; make a new plan and ask the human again.",
        ),
        "GRANT_NOT_YET" => spec(
            false,
            "wait_for_start",
            "The approved run has not started yet; open it after its start time.",
        ),
        "GRANT_RECORD" | "HUMAN_RUN_STATE" | "HUMAN_FILE_WRITE" => spec(
            false,
            "inspect_approval_state",
            "The approval state on disk is missing or damaged; a person must look at it.",
        ),
        // Why an open run held a request (`runCode`): outside the plan.
        "GRANT_METHOD"
        | "GRANT_PATH"
        | "GRANT_EXTRA_FIELD"
        | "GRANT_MISSING_FIELD"
        | "GRANT_FIELD_BOUND"
        | "GRANT_DIGEST"
        | "GRANT_CAP_AMOUNT"
        | "GRANT_CAP_QTY"
        | "GRANT_CAP_COUNT"
        | "GRANT_STEP_ORDER"
        | "GRANT_STEP_USED"
        | "GRANT_STEP_UNKNOWN"
        | "GRANT_REVOKED" => spec(
            false,
            "request_new_human_approval",
            "The approved run does not cover this request; it is held for its own approval.",
        ),
        "CONSENT_RUN_ACTIVE" => spec(
            false,
            "use_open_run",
            "A run is open already; use it, or turn hold mode off to end it.",
        ),
        "CONSENT_RUN_UNREADABLE" => spec(
            false,
            "request_new_human_approval",
            "The run cannot read this request; it is held for its own human approval.",
        ),
        "CONSENT_NOT_PREVIEWED" => spec(
            false,
            "preview_then_request_approval",
            "Run consent_preview on the exact request, then ask the human to approve it.",
        ),
        "CONSENT_OPAQUE_REQUIRES_RAW" => spec(
            false,
            "request_raw_digest_approval",
            "The body is opaque; ask the human for a raw-digest approval of it.",
        ),
        // Token unusable; nothing was sent with it. A new approval is a
        // new human decision, never an automatic retry.
        "CONSENT_TOKEN_INVALID"
        | "CONSENT_EXPIRED"
        | "CONSENT_DIGEST_MISMATCH"
        | "CONSENT_SEND_UNREACHABLE" => spec(
            false,
            "request_new_human_approval",
            "Nothing was sent; preview again and get a fresh human approval first.",
        ),
        // Approval already used or send outcome unknown: may have landed.
        "CONSENT_REPLAYED" | "CONSENT_SEND_OUTCOME_UNKNOWN" | "CONSENT_INTERNAL" => spec(
            false,
            "verify_state_before_retry",
            "The request may already have been sent; verify state, never resend blind.",
        ),
        "CONSENT_HOLD_OFF" => spec(
            false,
            "enable_consent_hold",
            "Turn consent hold mode on for this session before using held requests.",
        ),
        "CONSENT_HOLD_FAILED" => spec(
            false,
            "restart_session_verify_state",
            "The Fetch hold could not be enabled; restart the session and re-check.",
        ),
        "CONSENT_NOT_HELD" | "CONSENT_HOLD_EXPIRED" => spec(
            false,
            "list_held_requests",
            "List the currently held requests and act on a live id; do not resend.",
        ),
        "CONSENT_REQUEST_CANCELLED" => spec(
            false,
            "list_held_requests",
            "The page cancelled this held request; nothing was sent and the approval is unused. Act on a live held id.",
        ),
        "CONSENT_BODY_UNAVAILABLE" => spec(
            false,
            "deny_held_request",
            "Nexus cannot see this body, so it cannot be approved; deny it instead.",
        ),
        // The hold failed the page's request; the page decides whether
        // to send it again, which is a new held request.
        "CONSENT_UNCANONICAL" | "CONSENT_HOLD_FULL" => spec(
            false,
            "resolve_held_requests",
            "Release or deny held requests, then let the page send again.",
        ),
        // Deadline plans and arms: nothing fired.
        "DEADLINE_PASSED" | "DEADLINE_MISSED" | "TRIGGER_WINDOW_ELAPSED" => spec(
            false,
            "plan_new_deadline",
            "The deadline window is gone and nothing fired; plan a new deadline.",
        ),
        "GUARD_FAILED" => spec(
            false,
            "recheck_guards",
            "No branch guard passed and nothing fired; re-check the page state.",
        ),
        "DEADLINE_PLAN_NOT_FOUND" | "DEADLINE_ARM_NOT_FOUND" => spec(
            false,
            "check_deadline_id",
            "Use an id returned by deadline_plan or deadline_arm in this session.",
        ),
        "DEADLINE_ARM_LIMIT" => spec(
            false,
            "cancel_or_wait_for_armed",
            "Too many armed deadlines; cancel one or wait for one to finish.",
        ),
        "DEADLINE_CONNECT_FAILED" => spec(
            false,
            "check_target_reachable",
            "The target refused the connection; check it is up before planning again.",
        ),
        // Bytes may have left: outcome unknown.
        "DEADLINE_HTTP" => spec(
            false,
            "verify_state_before_retry",
            "The exchange broke mid-way; verify state before any new deadline.",
        ),
        // Pure re-observation: probing the clock again is safe.
        "CLOCK_PROBE_FAILED" => spec(
            true,
            "check_time_endpoint_then_retry",
            "Check the target's time endpoint answers, then probe again.",
        ),
        "TRIGGER_CONNECT_FAILED"
        | "TRIGGER_HANDSHAKE_FAILED"
        | "TRIGGER_PROTOCOL"
        | "TRIGGER_STREAM_CLOSED" => spec(
            false,
            "verify_trigger_then_rearm",
            "The trigger stream failed; check deadline_status, then arm again if needed.",
        ),
        "INTERRUPTED" => spec(
            false,
            "verify_state_before_retry",
            "The op was interrupted; re-observe state before deciding.",
        ),
        // Warm reset / CDP plumbing: the browser state is uncertain.
        "RESET_STALE_TARGET"
        | "RESET_STALE_CONTEXT" | "RESET_COOKIES_REMAIN"
        | "CDP_PROTOCOL_ERROR"
        | "CDP_REMOTE_ERROR"
        | "CDP_SERIALIZE_ERROR" => spec(
            false,
            "restart_session_verify_state",
            "Restart the session, re-observe state, then decide; do not blind-retry.",
        ),
        "ACCESS_DENIED" => spec(
            false,
            "fix_permission_bundle",
            "Get the required grant approved for this action; do not bypass it.",
        ),
        "SESSION_NOT_INITIALIZED" => spec(
            true,
            "initialize_then_retry",
            "Send initialize first; nothing ran, so the request is safe to resend.",
        ),
        // ERRCONTRACT-PARALLEL-01: parallel worker/journal codes.
        // *_BEFORE_DISPATCH and spawn/lock refusals dispatched no
        // step, so no effect can have happened: safe to resend.
        "WORKER_TIMEOUT_BEFORE_DISPATCH"
        | "WORKER_CRASH_BEFORE_DISPATCH"
        | "PROTOCOL_DESYNC_BEFORE_DISPATCH"
        | "WORKER_SPAWN_FAILED" => spec(
            true,
            "retry_task_once",
            "No step was dispatched and no effect happened; retry the task once.",
        ),
        "OUTPUT_TOO_LARGE_BEFORE_DISPATCH" => spec(
            true,
            "narrow_request_then_retry",
            "No step was dispatched; narrow the request, then retry the task once.",
        ),
        "JOURNAL_LOCKED" => spec(
            true,
            "wait_for_journal_then_retry",
            "Another run holds this journal; wait for it to finish, then retry.",
        ),
        // Dispatched/mid-task failures: effect may have landed.
        "WORKER_TIMEOUT"
        | "WORKER_CRASH"
        | "PROTOCOL_DESYNC"
        | "DISPATCHED_UNKNOWN"
        | "SCHEDULER_STUCK" => spec(
            false,
            "verify_state_before_retry",
            "Outcome is unknown; re-observe state and reconcile, never blind-retry.",
        ),
        "STEP_FAILED" | "DEPENDENCY_FAILED" => spec(
            false,
            "inspect_failed_steps",
            "Inspect the failed step or dependency and re-observe state before re-running.",
        ),
        // Journal/spec state: fix the state, never force past it.
        "JOURNAL_CORRUPT" | "JOURNAL_SYMLINK" | "REPLAY_JOURNAL_CORRUPT" => spec(
            false,
            "repair_journal",
            "Journal is corrupt or symlinked; repair or start a fresh journal, do not force it.",
        ),
        "JOURNAL_EXISTS" | "SPEC_MISMATCH" => spec(
            false,
            "use_matching_journal_or_spec",
            "Journal already exists for a different spec; resume that spec or use a fresh journal.",
        ),
        "JOURNAL_IO" | "REPLAY_JOURNAL_UNAVAILABLE" => spec(
            false,
            "fix_journal_path",
            "Journal could not be read or written; fix the path/permissions, then resend.",
        ),
        // Bundle gates in parallel/replay paths: approval fix only.
        "BUNDLE_REQUIRED" | "BUNDLE_NOT_FOUND" | "BUNDLE_INVALID" => spec(
            false,
            "fix_permission_bundle",
            "Declare and approve a permission bundle covering this action first.",
        ),
        "BUNDLE_CORRUPT" => spec(
            false,
            "repair_permission_bundle",
            "Bundle record is corrupt; re-declare and re-approve it, do not bypass the gate.",
        ),
        // BUNDLE-IO-01: store I/O failure is not corruption; the
        // kind is in the code, the fix is storage, not re-approval.
        "BUNDLE_IO_STORAGE_FULL" | "BUNDLE_IO_QUOTA_EXCEEDED" | "BUNDLE_IO_FILE_TOO_LARGE" => {
            spec(
                false,
                "free_storage_space",
                "Storage is full or over quota; free space, then resend. Do not bypass the gate.",
            )
        }
        "BUNDLE_IO_PERMISSION_DENIED"
        | "BUNDLE_IO_READ_ONLY_FILESYSTEM"
        | "BUNDLE_IO_NOT_FOUND"
        | "BUNDLE_IO_ALREADY_EXISTS"
        | "BUNDLE_IO_NOT_A_DIRECTORY"
        | "BUNDLE_IO_IS_A_DIRECTORY"
        | "BUNDLE_IO_TOO_MANY_OPEN_FILES"
        | "BUNDLE_IO_INVALID_FILENAME"
        | "BUNDLE_IO_FILESYSTEM_LOOP"
        | "BUNDLE_IO_INPUT_OUTPUT_ERROR"
        | "BUNDLE_IO_INTERRUPTED"
        | "BUNDLE_IO_OTHER" => spec(
            false,
            "fix_bundle_store",
            "Bundle store I/O failed; fix the path, permissions or filesystem, then resend.",
        ),
        "PARALLEL_BUNDLE_BUDGET_FORBIDDEN" | "PROFILE_POOL_FORBIDDEN" => spec(
            false,
            "fix_parallel_spec",
            "This parallel configuration is forbidden; correct the spec, do not bypass the gate.",
        ),
        "SECRET_HOST_INVALID" => spec(
            false,
            "verify_secret_host_binding",
            "Secret host binding is invalid; re-provision it bound to the exact host.",
        ),
        "SECRET_VALUE_EMPTY" => spec(
            false,
            "provision_secret",
            "Re-provision the secret with a non-empty value; never paste it in a request.",
        ),
        // Replay idempotency: a claimed key is never re-executed.
        "REPLAY_DUPLICATE" | "REPLAY_IDEMPOTENCY_CONFLICT" => spec(
            false,
            "verify_state_before_retry",
            "This replay key was already claimed; check details.priorOutcome, do not re-run effects.",
        ),
        "REPLAY_PREFLIGHT_FAILED" => spec(
            false,
            "fix_replay_preflight",
            "Fix details.invalidSteps; zero steps executed, then send the corrected replay.",
        ),
        // Ledger & research MCP codes (SWARM-01 / RESEARCH-01).
        "LEDGER_INVALID" | "RESEARCH_INVALID" => spec(
            false,
            "fix_input",
            "Fix the invalid ledger or research argument and resend.",
        ),
        "LEDGER_NOT_HOLDER" => spec(
            false,
            "check_claim_holder",
            "Only the current claim holder can release this scope.",
        ),
        "LEDGER_FACT_UNVERIFIED" => spec(
            false,
            "provide_bound_evidence",
            "Provide a public http(s) citation URL and 64-hex extract SHA-256.",
        ),
        "LEDGER_EVIDENCE_UNBOUND" => spec(
            false,
            "extract_before_fact",
            "Extract the cited page through Nexus. For signal resolution use the exact URL and hash from a linked FACT or independent corroboration.",
        ),
        "LEDGER_CORRUPT" | "EXTRACT_REGISTRY_CORRUPT" => spec(
            false,
            "inspect_ledger_integrity",
            "Ledger or extract registry failed integrity verification; do not reset it automatically.",
        ),
        "EXTRACT_NOT_RECORDABLE" => spec(
            false,
            "use_public_extract",
            "Only non-empty extracts from public http(s) URLs can be recorded as evidence.",
        ),
        "RESEARCH_TARGET_INVALID" => spec(
            false,
            "check_target_seq",
            "targetSeq must reference an existing FACT note.",
        ),
        "RESEARCH_SELF_CORROBORATION" | "RESEARCH_NOT_INDEPENDENT" => spec(
            false,
            "use_independent_source",
            "Corroboration requires a different agent, registrable host, and extract hash.",
        ),
        "RESEARCH_DUPLICATE" => spec(
            false,
            "skip_duplicate_vote",
            "This agent has already recorded that judgement for the target FACT.",
        ),
        "RESEARCH_AGENT_REQUIRED" => spec(
            false,
            "configure_launcher",
            "Relaunch with --mcp --research --research-agent <id> to enable research writes.",
        ),
        "SIGNAL_INVALID" => spec(
            false,
            "fix_input",
            "Check signal fields and text (<=512 bytes). RESOLVED requires rationale and 1-8 original FACT refs or exact scope if none.",
        ),
        "SIGNAL_NOT_FOUND" => spec(
            false,
            "check_target_seq",
            "Use the creation seq of an existing structured signal note.",
        ),
        "SIGNAL_TRANSITION_INVALID" => spec(
            false,
            "fix_input",
            "Check current status and protection. Resolve active signals with linked evidence and rationale. Clear disputes before critical resolution. Only unprotected active signals allow reasoned expiry.",
        ),
        "RESEARCH_CORROBORATION_REQUIRED" => spec(
            false,
            "use_independent_source",
            "Record an independent verified CORROBORATE note on the FACT before resolving a dispute or critical signal.",
        ),
        "RESEARCH_DISPUTE_INVALID" => spec(
            false,
            "check_target_seq",
            "Pass the seq of an existing DISPUTE note targeting the specified FACT.",
        ),
        "COVERAGE_INVALID" => spec(
            false,
            "fix_coverage_input",
            "Fix the document coverage argument (name, contentHash+textBytes, sections, or markAll).",
        ),
        "COVERAGE_DUPLICATE_SECTION" => spec(
            false,
            "deduplicate_sections",
            "Remove duplicate section identifiers from the sections array.",
        ),
        "COVERAGE_UNKNOWN_SECTION" => spec(
            false,
            "use_registered_section_id",
            "Use section IDs returned when registering the current document revision.",
        ),
        "COVERAGE_DOC_NOT_FOUND" => spec(
            false,
            "register_document_first",
            "Register the document with nexus_research_doc_add before marking sections read.",
        ),
        "COVERAGE_REQUIRED_LOCKED" => spec(
            false,
            "keep_document_required",
            "Only the agent that made this document required can make it optional.",
        ),
        "COVERAGE_REVISION_CONFLICT" => spec(
            true,
            "refresh_coverage_and_retry",
            "Reload current document revision via nexus_research_coverage and retry with matching expectedRevision.",
        ),
        "ITERATION_INVALID" => spec(
            false,
            "fix_iteration_input",
            "Check iteration action, caps, questions, budgetSpend, budgetReserve, or rationale.",
        ),
        "ITERATION_NOT_FOUND" => spec(
            false,
            "open_iteration_first",
            "Open an active iteration via nexus_research_iteration_step before assigning or completing.",
        ),
        "ITERATION_INTERRUPTED" => spec(
            false,
            "recover_interrupted_iteration",
            "An iteration is already open; inspect nexus_research_iteration_status and explicitly complete or cancel it.",
        ),
        "ITERATION_STOPPED" => spec(
            false,
            "start_new_research_home",
            "The iterative research run has already reached a deterministic stop or cancellation state.",
        ),
        "ITERATION_CONFLICT" => spec(
            true,
            "refresh_iteration_and_retry",
            "Reload nexus_research_iteration_status and retry with matching expectedIteration and iterationId.",
        ),
        "ITERATION_DUPLICATE_ASSIGNMENT" => spec(
            false,
            "skip_duplicate_assignment",
            "That canonical scope/question is already assigned in this iteration or claimed by another agent.",
        ),
        "ITERATION_BUDGET_EXHAUSTED" => spec(
            false,
            "stop_or_reconcile_budget",
            "Requested spend or reservation exceeds the persisted research budget.",
        ),
        "ITERATION_CANCELLED" => spec(
            false,
            "respect_cancellation",
            "Cooperative worker cancellation was requested; no iteration mutation was committed.",
        ),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn usage_codes_exit_2_runtime_codes_exit_1() {
        for code in ["MALFORMED_INPUT", "BUNDLE_INVALID", "LEDGER_INVALID"] {
            assert_eq!(exit_code_for(code), 2, "{code}");
        }
        for code in [
            "BUNDLE_NOT_FOUND",
            "BUNDLE_EXISTS",
            "PLAIN_FILL_SENSITIVE_FIELD",
            "SOME_FUTURE_CODE",
        ] {
            assert_eq!(exit_code_for(code), 1, "{code}");
        }
    }

    #[test]
    fn check_args_accepts_allowed_flags_once() {
        assert!(check_args(&v(&["--id", "a", "--host", "h"]), &["--id", "--host"]).is_ok());
        assert!(check_args(&v(&[]), &[]).is_ok());
    }

    #[test]
    fn check_args_rejects_extra_args_value_free() {
        // Unknown flag: named, its value never echoed.
        let err = check_args(&v(&["--token", "s3cr3t-value"]), &["--id"]).unwrap_err();
        assert!(
            err.message.contains("--token") && !err.message.contains("s3cr3t-value"),
            "{}",
            err.message
        );
        assert_eq!(err.next_step_kind, "drop_or_correct_flag");
        assert_eq!(err.next_step_flag.as_deref(), Some("--token"));
        // `--bogus=<secret>` roop mein bhi value echo nahi hoga.
        let err = check_args(&v(&["--bogus=s3cr3t-value"]), &["--id"]).unwrap_err();
        assert!(!err.message.contains("s3cr3t-value"), "{}", err.message);
        assert_eq!(err.next_step_flag.as_deref(), Some("--bogus"));
        // Stray positional: not echoed at all.
        let err = check_args(&v(&["s3cr3t-value"]), &["--id"]).unwrap_err();
        assert!(!err.message.contains("s3cr3t-value"), "{}", err.message);
        assert_eq!(err.next_step_kind, "remove_positional");
        assert_eq!(err.next_step_flag, None);
        // Duplicate and missing value.
        let err = check_args(&v(&["--id", "a", "--id", "b"]), &["--id"]).unwrap_err();
        assert_eq!(err.next_step_kind, "keep_one_occurrence");
        assert_eq!(err.next_step_flag.as_deref(), Some("--id"));
        let err = check_args(&v(&["--id"]), &["--id"]).unwrap_err();
        assert_eq!(err.next_step_kind, "supply_value");
        assert_eq!(err.next_step_flag.as_deref(), Some("--id"));
        // A flag where a value belongs is consumed as the value by the
        // existing opt() lookup; check_args must not silently accept a
        // trailing known flag with no value.
        assert!(check_args(&v(&["--id", "a", "--host"]), &["--id", "--host"]).is_err());
    }

    /// Hint replay (fixture only): mechanically applying the typed
    /// next_step in a test harness must reach a check_args-clean argv.
    /// Production never auto-applies a hint — any corrected command
    /// still goes through normal approval. A hint that does not replay
    /// clean, or that carries a value, fails this gate.
    #[test]
    fn next_step_replays_to_clean_args() {
        fn apply_hint(args: &[String], err: &ArgError) -> Vec<String> {
            let mut out: Vec<String> = Vec::new();
            let mut i = 0;
            match err.next_step_kind {
                "drop_or_correct_flag" => {
                    let flag = err.next_step_flag.as_deref().unwrap();
                    while i < args.len() {
                        if args[i] == flag {
                            i += 2; // drop flag + its value
                        } else {
                            out.push(args[i].clone());
                            i += 1;
                        }
                    }
                }
                "keep_one_occurrence" => {
                    let flag = err.next_step_flag.as_deref().unwrap();
                    let mut kept = false;
                    while i < args.len() {
                        if args[i] == flag {
                            if kept {
                                i += 2;
                                continue;
                            }
                            kept = true;
                        }
                        out.push(args[i].clone());
                        i += 1;
                    }
                }
                "supply_value" => {
                    out = args.to_vec();
                    out.push("placeholder".to_string());
                }
                "remove_positional" => {
                    while i < args.len() {
                        if args[i].starts_with("--") {
                            out.push(args[i].clone());
                            if i + 1 < args.len() {
                                out.push(args[i + 1].clone());
                            }
                            i += 2;
                        } else {
                            i += 1; // drop the positional, value never read
                        }
                    }
                }
                other => panic!("unknown next_step kind {other}"),
            }
            out
        }

        let cases: Vec<(Vec<String>, &[&str])> = vec![
            (v(&["--token", "s3cr3t-value", "--id", "a"]), &["--id"]),
            (v(&["--id", "a", "--id", "b"]), &["--id"]),
            (v(&["--id", "a", "--host"]), &["--id", "--host"]),
            (v(&["stray", "--id", "a"]), &["--id"]),
        ];
        for (args, allowed) in cases {
            let err = check_args(&args, allowed).unwrap_err();
            assert!(
                !err.message.contains("s3cr3t-value")
                    && err.next_step_flag.as_deref() != Some("s3cr3t-value"),
                "hint must be value-free: {err:?}"
            );
            let fixed = apply_hint(&args, &err);
            assert!(
                check_args(&fixed, allowed).is_ok(),
                "hint {:?} did not replay clean for {args:?} -> {fixed:?}",
                err.next_step_kind
            );
        }
    }

    #[test]
    fn browser_error_contract_retryable_only_when_pre_dispatch() {
        // Safe after nextStep: failure known pre-dispatch / re-observe.
        for code in [
            "STALE_REF",
            "UNKNOWN_REF",
            "REF_CHANGED",
            "CLICK_BLOCKED",
            "TARGET_NOT_FOUND",
            "DOCUMENT_REPLACED",
            "BROWSER_LAUNCH_FAILED",
            "CHROME_NOT_FOUND",
            "CHROME_NOT_EXECUTABLE",
            "ROOT_FORBIDDEN",
        ] {
            let s = error_contract_for(code).unwrap_or_else(|| panic!("{code} unmapped"));
            assert!(s.retryable, "{code} should be retryable after nextStep");
        }
        // Unknown outcome / policy / money: never blind-retry.
        for code in [
            "TIMEOUT",
            "CDP_TIMEOUT",
            "NAVIGATION_FAILED",
            "CLICK_NOT_DELIVERED",
            "SESSION_CLOSED",
            "BROWSER_UNAVAILABLE",
            "CDP_EOF",
            "HANDOFF_REQUIRED",
            "PLAIN_FILL_SENSITIVE_FIELD",
            "EGRESS_GATE_FAILED",
            "BUNDLE_BUDGET_EXCEEDED",
            "BUNDLE_DUPLICATE_SPEND",
            "PAY_UNKNOWN",
            "PAY_STILL_UNKNOWN",
            "INTERNAL_ERROR",
            "AMBIGUOUS_TARGET",
            "MALFORMED_INPUT",
            "REPLAY_STEP_FAILURES",
            "REPLAY_PREFLIGHT_REFUSED",
            "REPLAY_OUTCOME_UNKNOWN",
            "MISSING_IDEMPOTENCY_KEY",
            "DUPLICATE_IDEMPOTENCY_KEY",
            "IDEMPOTENCY_KEY_CONFLICT",
            "ALREADY_EXECUTED",
            "FORBIDDEN_IN_REPLAY",
            "CONTINUATION_AFTER_FAILURE_FORBIDDEN",
            "PRESS_SENSITIVE_FIELD",
        ] {
            let s = error_contract_for(code).unwrap_or_else(|| panic!("{code} unmapped"));
            assert!(!s.retryable, "{code} must not be blind-retryable");
        }
    }

    /// ERRCONTRACT-PARALLEL-01: every code parallel/replay/bundle
    /// actually emits must carry a nextStep, or a blind agent sees
    /// only {code, retryable:false} and cannot tell a safe resend
    /// (nothing dispatched) from an unknown outcome (verify first).
    #[test]
    fn parallel_replay_bundle_codes_have_contract() {
        // Nothing was dispatched / refusal was pre-dispatch: the
        // same logical request is safe after the next step.
        for code in [
            "WORKER_TIMEOUT_BEFORE_DISPATCH",
            "WORKER_CRASH_BEFORE_DISPATCH",
            "PROTOCOL_DESYNC_BEFORE_DISPATCH",
            "OUTPUT_TOO_LARGE_BEFORE_DISPATCH",
            "WORKER_SPAWN_FAILED",
            "JOURNAL_LOCKED",
        ] {
            let s = error_contract_for(code).unwrap_or_else(|| panic!("{code} unmapped"));
            assert!(s.retryable, "{code} pre-dispatch should be retryable");
        }
        // Unknown outcome / policy / corrupt state: never blind-retry.
        for code in [
            "WORKER_TIMEOUT",
            "WORKER_CRASH",
            "PROTOCOL_DESYNC",
            "DISPATCHED_UNKNOWN",
            "STEP_FAILED",
            "DEPENDENCY_FAILED",
            "SCHEDULER_STUCK",
            "JOURNAL_CORRUPT",
            "JOURNAL_EXISTS",
            "JOURNAL_SYMLINK",
            "JOURNAL_IO",
            "SPEC_MISMATCH",
            "BUNDLE_REQUIRED",
            "BUNDLE_NOT_FOUND",
            "BUNDLE_CORRUPT",
            "BUNDLE_IO_STORAGE_FULL",
            "BUNDLE_IO_QUOTA_EXCEEDED",
            "BUNDLE_IO_PERMISSION_DENIED",
            "BUNDLE_IO_READ_ONLY_FILESYSTEM",
            "BUNDLE_IO_NOT_FOUND",
            "BUNDLE_IO_ALREADY_EXISTS",
            "BUNDLE_IO_NOT_A_DIRECTORY",
            "BUNDLE_IO_IS_A_DIRECTORY",
            "BUNDLE_IO_TOO_MANY_OPEN_FILES",
            "BUNDLE_IO_FILE_TOO_LARGE",
            "BUNDLE_IO_INVALID_FILENAME",
            "BUNDLE_IO_FILESYSTEM_LOOP",
            "BUNDLE_IO_INPUT_OUTPUT_ERROR",
            "BUNDLE_IO_INTERRUPTED",
            "BUNDLE_IO_OTHER",
            "BUNDLE_INVALID",
            "PARALLEL_BUNDLE_BUDGET_FORBIDDEN",
            "PROFILE_POOL_FORBIDDEN",
            "SECRET_HOST_INVALID",
            "SECRET_VALUE_EMPTY",
            "REPLAY_DUPLICATE",
            "REPLAY_IDEMPOTENCY_CONFLICT",
            "REPLAY_JOURNAL_CORRUPT",
            "REPLAY_JOURNAL_UNAVAILABLE",
            "REPLAY_PREFLIGHT_FAILED",
        ] {
            let s = error_contract_for(code).unwrap_or_else(|| panic!("{code} unmapped"));
            assert!(!s.retryable, "{code} must not be blind-retryable");
            assert!(
                s.next_step_kind
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c == '_'),
                "{code} kind not snake_case"
            );
            assert!(s.next_step_message.len() <= 160, "{code} hint unbounded");
        }
    }

    #[test]
    fn browser_error_contract_unknown_code_fails_closed() {
        assert!(error_contract_for("SOME_FUTURE_CODE").is_none());
        assert!(error_contract_for("").is_none());
        assert!(error_contract_for("stale_ref").is_none()); // codes are exact
    }

    #[test]
    fn browser_error_contract_hints_are_value_free() {
        // Static literals only: kind is snake_case, message carries no
        // placeholder/canary/URL that could smuggle a value through.
        for code in [
            "STALE_REF",
            "TIMEOUT",
            "SESSION_CLOSED",
            "PAY_UNKNOWN",
            "SECRET_NOT_FOUND",
            "PLAIN_FILL_SENSITIVE_FIELD",
            "ROOT_FORBIDDEN",
        ] {
            let s = error_contract_for(code).unwrap();
            assert!(
                s.next_step_kind
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c == '_'),
                "{} kind not snake_case",
                s.next_step_kind
            );
            for bad in ["s3cr3t", "CANARY", "http://", "https://", "{", "}", "%s"] {
                assert!(
                    !s.next_step_message.contains(bad) && !s.next_step_kind.contains(bad),
                    "{code} hint leaks {bad}"
                );
            }
            assert!(s.next_step_message.len() <= 160, "{code} hint unbounded");
        }
        // Existing shipped kinds are preserved verbatim.
        assert_eq!(
            error_contract_for("ROOT_FORBIDDEN").unwrap().next_step_kind,
            "rerun_as_non_root"
        );
        assert_eq!(
            error_contract_for("CHROME_NOT_FOUND")
                .unwrap()
                .next_step_kind,
            "install_chrome_or_set_path"
        );
    }

    /// Sources of the wave-1..3 modules. Every UPPER_SNAKE string literal
    /// in them is an error code unless listed in NOT_ERROR_CODES, and
    /// every error code must be registered, so new codes cannot drift.
    const NEW_MODULE_SOURCES: &[(&str, &str)] = &[
        ("consent.rs", include_str!("consent.rs")),
        ("consent_hold.rs", include_str!("consent_hold.rs")),
        ("consent_tests.rs", include_str!("consent_tests.rs")),
        (
            "consent_hold_tests.rs",
            include_str!("consent_hold_tests.rs"),
        ),
        (
            "consent_hold_engine_tests.rs",
            include_str!("consent_hold_engine_tests.rs"),
        ),
        ("human_approval.rs", include_str!("human_approval.rs")),
        (
            "human_approval/command.rs",
            include_str!("human_approval/command.rs"),
        ),
        (
            "human_approval/consent_request.rs",
            include_str!("human_approval/consent_request.rs"),
        ),
        (
            "human_approval/files.rs",
            include_str!("human_approval/files.rs"),
        ),
        (
            "human_approval/host.rs",
            include_str!("human_approval/host.rs"),
        ),
        (
            "human_approval/keys.rs",
            include_str!("human_approval/keys.rs"),
        ),
        (
            "human_approval/plan_json.rs",
            include_str!("human_approval/plan_json.rs"),
        ),
        ("deadline.rs", include_str!("deadline.rs")),
        ("deadline_sched.rs", include_str!("deadline_sched.rs")),
        (
            "deadline_sched_tests.rs",
            include_str!("deadline_sched_tests.rs"),
        ),
        ("mcp.rs", include_str!("mcp.rs")),
        ("research_mcp.rs", include_str!("research_mcp.rs")),
        ("engine/warm_reset.rs", include_str!("engine/warm_reset.rs")),
        ("cdp/warm_context.rs", include_str!("cdp/warm_context.rs")),
        ("cpu_cost.rs", include_str!("cpu_cost.rs")),
    ];

    /// Env vars and other non-error UPPER_SNAKE literals in those files.
    const NOT_ERROR_CODES: &[&str] = &[
        "CARGO_PKG_VERSION",
        "NEXUS_NO_CPU_TRIM",
        "LC_ALL",
        "NX_COLD_ITERS",
        "NX_WARM_ITERS",
        "SUDO_UID",
    ];

    /// `"UPPER_SNAKE"` literals (at least one `_`) in `src`.
    fn snake_literals(src: &str) -> Vec<&str> {
        let mut out = Vec::new();
        // Splitting on quotes also yields code between literals, but code
        // is never a bare UPPER_SNAKE run, so this is enough for drift.
        for part in src.split('"') {
            let ok = part.len() > 2
                && part.contains('_')
                && part.starts_with(|c: char| c.is_ascii_uppercase())
                && part
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
            if ok {
                out.push(part);
            }
        }
        out
    }

    #[test]
    fn new_module_error_codes_are_all_registered() {
        let mut missing = Vec::new();
        for (file, src) in NEW_MODULE_SOURCES {
            for code in snake_literals(src) {
                if NOT_ERROR_CODES.contains(&code) {
                    continue;
                }
                if error_contract_for(code).is_none() {
                    missing.push(format!("{file}: {code}"));
                }
            }
        }
        missing.sort();
        missing.dedup();
        assert!(missing.is_empty(), "unregistered error codes: {missing:#?}");
        // Codes without `_` are invisible to the scan: list them here.
        assert!(
            error_contract_for("INTERRUPTED").is_some(),
            "INTERRUPTED unregistered"
        );
    }

    #[test]
    fn new_module_codes_follow_fail_closed_rules() {
        // Approval, send and trigger failures are never blind-retryable.
        for code in [
            "CONSENT_HUMAN_ONLY",
            "BUNDLE_HUMAN_ONLY",
            "PAY_HUMAN_ONLY",
            "TRUST_HUMAN_ONLY",
            "TATKAL_HUMAN_ONLY",
            "MODULE_HUMAN_ONLY",
            "SEND_NOT_APPROVED",
            "CONSENT_SEND_OUTCOME_UNKNOWN",
            "CONSENT_SEND_UNREACHABLE",
            "CONSENT_REPLAYED",
            "CONSENT_TOKEN_INVALID",
            "CONSENT_DIGEST_MISMATCH",
            "CONSENT_EXPIRED",
            "CONSENT_INTERNAL",
            "DEADLINE_HTTP",
            "DEADLINE_MISSED",
            "GUARD_FAILED",
            "TRIGGER_STREAM_CLOSED",
            "RESET_STALE_TARGET",
            "RESET_COOKIES_REMAIN",
            "RESET_STALE_CONTEXT",
        ] {
            let s = error_contract_for(code).unwrap_or_else(|| panic!("{code} unmapped"));
            assert!(!s.retryable, "{code} must not be blind-retryable");
            assert!(s.next_step_message.len() <= 160, "{code} hint unbounded");
            assert!(
                s.next_step_kind
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c == '_'),
                "{code} kind not snake_case"
            );
        }
        // Human-only stays a human handoff, matching mcp.rs's own hint.
        assert_eq!(
            error_contract_for("CONSENT_HUMAN_ONLY")
                .unwrap()
                .next_step_kind,
            "human_approval"
        );
        // Outcome-unknown codes must route a blind agent to verify.
        for code in [
            "CONSENT_SEND_OUTCOME_UNKNOWN",
            "CONSENT_REPLAYED",
            "DEADLINE_HTTP",
        ] {
            assert!(
                error_contract_for(code)
                    .unwrap()
                    .next_step_kind
                    .contains("verify"),
                "{code} must say verify"
            );
        }
        // Pure re-observation is retryable.
        assert!(error_contract_for("CLOCK_PROBE_FAILED").unwrap().retryable);
    }

    #[test]
    fn blind_agent_recovery_decision_table() {
        // A context-blind agent sees only {code, retryable, nextStep.kind}.
        // Its only safe moves: retry-once-after-nextStep iff retryable,
        // else stop/verify/handoff. Simulate that policy over the table.
        fn blind_move(code: &str) -> &'static str {
            match error_contract_for(code) {
                Some(s) if s.retryable => "next_step_then_retry_once",
                Some(s) if s.next_step_kind == "human_handoff" => "stop_handoff",
                Some(s)
                    if s.next_step_kind.contains("verify")
                        || s.next_step_kind.contains("reconcile")
                        || s.next_step_kind.contains("inspect") =>
                {
                    "stop_verify_state"
                }
                Some(_) => "stop_fix_then_new_request",
                None => "stop_unknown_code",
            }
        }
        assert_eq!(blind_move("STALE_REF"), "next_step_then_retry_once");
        assert_eq!(blind_move("DOCUMENT_REPLACED"), "next_step_then_retry_once");
        assert_eq!(blind_move("TIMEOUT"), "stop_verify_state");
        assert_eq!(blind_move("SESSION_CLOSED"), "stop_verify_state");
        assert_eq!(blind_move("PAY_UNKNOWN"), "stop_verify_state");
        assert_eq!(blind_move("HANDOFF_REQUIRED"), "stop_handoff");
        assert_eq!(blind_move("AMBIGUOUS_TARGET"), "stop_fix_then_new_request");
        assert_eq!(blind_move("SOME_FUTURE_CODE"), "stop_unknown_code");
    }
}
