//! MCP face (BROWSER-GOAL §3.1): newline-delimited JSON-RPC 2.0 over
//! stdin/stdout so any MCP client can drive Nexus. This is only a
//! face: every `tools/call` becomes the same JSONL command and runs
//! through `crate::execute_command` -> `Engine::execute`, so bundle
//! gates, grants, policy and refusals apply unchanged. Grants
//! (`--bundle`, `--fixture-api`, ...) come only from launch flags;
//! tool arguments are a fixed per-tool allowlist and can never carry
//! `op`, `id`, `path` or any grant field.

use serde_json::{json, Map, Value};
use std::io::{self, BufRead, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};

pub const PROTOCOL_VERSION: &str = "2025-06-18";
pub const MAX_LINE_BYTES: usize = 1024 * 1024;

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const NOT_INITIALIZED: i64 = -32002;

/// JSON type of one tool argument ("" = any JSON value).
type Prop = (&'static str, &'static str, &'static str);

struct Tool {
    name: &'static str,
    op: &'static str,
    description: &'static str,
    props: &'static [Prop],
    required: &'static [&'static str],
}

const TARGET: Prop = (
    "target",
    "",
    "Element: a ref from discover (e.g. \"e3\") or a target spec",
);
const REF: Prop = ("ref", "string", "Element ref from discover, e.g. \"e3\"");
const SELECTOR: Prop = ("selector", "string", "CSS selector");
const TIMEOUT: Prop = ("timeoutMs", "integer", "Op timeout in milliseconds");

/// Fixed allowlist: MCP tool name -> JSONL op. Nothing else is
/// reachable through this face, and no tool exposes op/id/path or
/// any grant (bundle, fixture API, profile): those are launch flags.
const TOOLS: &[Tool] = &[
    Tool {
        name: "ping",
        op: "ping",
        description: "Health and readiness (no browser launch): sandbox, Chrome, bundle status.",
        props: &[],
        required: &[],
    },
    Tool {
        name: "navigate",
        op: "navigate",
        description: "Open a URL in the sandboxed browser (launches Chrome on first use).",
        props: &[
            ("url", "string", "Absolute http(s) URL"),
            (
                "waitUntil",
                "string",
                "domcontentloaded | load | networkidle",
            ),
            TIMEOUT,
        ],
        required: &["url"],
    },
    Tool {
        name: "discover",
        op: "discover",
        description: "List interactive elements on the page with stable refs.",
        props: &[("limit", "integer", "Max elements"), TIMEOUT],
        required: &[],
    },
    Tool {
        name: "click",
        op: "click",
        description: "Click an element (hit-checked, epoch-guarded).",
        props: &[TARGET, REF, SELECTOR, TIMEOUT],
        required: &[],
    },
    Tool {
        name: "fill",
        op: "fill",
        description: "Fill a field with a value or a vault secretRef (secrets never echoed).",
        props: &[
            TARGET,
            REF,
            SELECTOR,
            ("value", "string", "Text to enter"),
            ("secretRef", "string", "Vault secret reference"),
            TIMEOUT,
        ],
        required: &[],
    },
    Tool {
        name: "press",
        op: "press",
        description: "Press a key, optionally on an element.",
        props: &[
            ("key", "string", "Key name, e.g. Enter"),
            TARGET,
            REF,
            SELECTOR,
            TIMEOUT,
        ],
        required: &["key"],
    },
    Tool {
        name: "select",
        op: "select",
        description: "Choose in a dropdown by option value or visible label. A refusal lists the \
                      options.",
        props: &[
            TARGET,
            REF,
            SELECTOR,
            ("value", "", "Option value, or a list for a multiple choice"),
            ("label", "", "Visible option text, or a list; use instead of value"),
            TIMEOUT,
        ],
        required: &[],
    },
    Tool {
        name: "upload",
        op: "upload",
        description: "Put a file into a file field. Only files that the approved permission lists, \
                      by their name there; never a path.",
        props: &[
            TARGET,
            REF,
            SELECTOR,
            ("file", "", "File name in the permission, or a list of names"),
            TIMEOUT,
        ],
        required: &["file"],
    },
    Tool {
        name: "drag",
        op: "drag",
        description: "Drag an element onto another one, or by a distance. Fails if nothing changed.",
        props: &[
            TARGET,
            REF,
            SELECTOR,
            ("to", "", "Where to drop it: ref, CSS selector or target object"),
            ("by", "object", "Or a distance in pixels: {x, y}"),
            TIMEOUT,
        ],
        required: &[],
    },
    Tool {
        name: "scroll",
        op: "scroll",
        description: "Scroll an element into view, or the page or a scrolling part to an end or by \
                      a distance. Says whether the end is reached.",
        props: &[
            TARGET,
            REF,
            SELECTOR,
            ("to", "string", "top | bottom | left | right"),
            ("by", "object", "Or a distance in pixels: {x, y}"),
            TIMEOUT,
        ],
        required: &[],
    },
    Tool {
        name: "extract",
        op: "extract",
        description: "Extract text/value/attr/structured data from the page or an element.",
        props: &[
            TARGET,
            REF,
            SELECTOR,
            ("mode", "string", "text | value | attr | html | structured"),
            ("attr", "string", "Attribute name for mode=attr"),
            ("maxRows", "integer", "Row cap for structured mode"),
            TIMEOUT,
        ],
        required: &[],
    },
    Tool {
        name: "wait",
        op: "wait",
        description: "Wait for an event (load, text, dom_change, settled, ...).",
        props: &[
            ("event", "string", "Event to wait for"),
            ("state", "string", "Load state"),
            ("text", "string", "Text to wait for"),
            TARGET,
            REF,
            SELECTOR,
            TIMEOUT,
        ],
        required: &[],
    },
    Tool {
        name: "assert",
        op: "assert",
        description: "Assert page/element state (visible, contains, equals, matches).",
        props: &[
            TARGET,
            REF,
            SELECTOR,
            ("mode", "string", "Assertion mode"),
            ("text", "string", "Expected text"),
            ("contains", "string", "Substring"),
            ("equals", "string", "Exact text"),
            ("matches", "string", "Pattern"),
            ("visible", "boolean", "Expected visibility"),
            TIMEOUT,
        ],
        required: &[],
    },
    Tool {
        name: "observe",
        op: "observe",
        description: "Compact page observation (deltas since a prior observe).",
        props: &[
            ("fields", "array", "Fields to include"),
            ("since", "", "Prior observation marker"),
            ("force", "boolean", "Force a full observation"),
            TIMEOUT,
        ],
        required: &[],
    },
    Tool {
        name: "replay",
        op: "replay",
        description: "Run a validated multi-step script (all steps preflighted first).",
        props: &[
            ("steps", "array", "JSONL steps"),
            ("params", "object", "Script parameters"),
            ("strict", "boolean", "Strict mode"),
        ],
        required: &["steps"],
    },
    Tool {
        name: "compile",
        op: "compile",
        description: "Compile a recipe into a reusable plan; returns its digest.",
        props: &[
            ("recipe", "object", "Recipe to compile"),
            ("digest", "string", "Expected digest (optional check)"),
        ],
        required: &["recipe"],
    },
    Tool {
        name: "invoke",
        op: "invoke",
        description: "Run a compiled plan by digest.",
        props: &[("digest", "string", "Plan digest from compile")],
        required: &["digest"],
    },
    Tool {
        name: "spend",
        op: "spend",
        description:
            "Record a spend under the launch-time permission bundle (refused without --bundle).",
        props: &[
            ("amountMinor", "integer", "Amount in minor units"),
            ("currency", "string", "ISO currency"),
            ("spendId", "string", "Idempotency id"),
        ],
        required: &["amountMinor", "currency", "spendId"],
    },
    Tool {
        name: "api",
        op: "api",
        description: "Fixture API contract call (refused without --fixture-api at launch).",
        props: &[("contract", "string", "Contract name, e.g. fixture.health")],
        required: &["contract"],
    },
    Tool {
        name: "reset",
        op: "reset",
        description: "Reset the browser session.",
        props: &[TIMEOUT],
        required: &[],
    },
    Tool {
        name: "pay_preview",
        op: "pay_preview",
        description: "Read amount/target from the live page and ask a human to approve that payment \
                      (refused without --bundle).",
        props: PAY_ACTION_PROPS,
        required: PAY_ACTION_REQUIRED,
    },
    Tool {
        name: "pay",
        op: "pay",
        description: "Execute an approved payment under a signed mandate and the launch-time \
                      permission bundle (refused without --bundle).",
        props: &[
            (
                "mandate",
                "object",
                "approval.mandate from pay_preview, after the person signed",
            ),
            AMOUNT_SELECTOR,
            TARGET_SELECTOR,
            CONFIRM_SELECTOR,
            CONFIRM_TEXT,
            PAY_CURRENCY,
            TIMEOUT,
        ],
        required: &[
            "mandate",
            "amountSelector",
            "targetSelector",
            "confirmSelector",
            "confirmText",
            "currency",
        ],
    },
    Tool {
        name: "pay_status",
        op: "pay_status",
        description: "Read a payment's journal state by mandate id (refused without --bundle).",
        props: &[MANDATE_ID],
        required: &["mandateId"],
    },
    Tool {
        name: "pay_reconcile",
        op: "pay_reconcile",
        description: "Reconcile an UNKNOWN payment against the page (refused without --bundle).",
        props: &[MANDATE_ID, TIMEOUT],
        required: &["mandateId"],
    },
    Tool {
        name: "workflow",
        op: "workflow",
        description: "Run a compiled-at-call workflow of steps (deterministic, no model calls).",
        props: &[("steps", "array", "Workflow steps")],
        required: &["steps"],
    },
    Tool {
        name: "program",
        op: "program",
        description: "Run a timed observation program (ping/discover/wait/extract/assert/observe \
                      at atUs offsets).",
        props: &[("steps", "array", "Program steps with atUs offsets")],
        required: &["steps"],
    },
    Tool {
        name: "latency",
        op: "latency",
        description: "Session latency summary and process CPU (no browser launch).",
        props: &[],
        required: &[],
    },
    Tool {
        name: "deadline_compile",
        op: "deadline_compile",
        description: "Compile and cache a deadline plan; returns its digest (no network).",
        props: &[("plan", "object", "Deadline plan")],
        required: &["plan"],
    },
    Tool {
        name: "deadline_run",
        op: "deadline_run",
        description: "Fire a compiled deadline plan by digest (an effect: sends its request).",
        props: &[
            ("digest", "string", "Digest from deadline_compile"),
            TIMEOUT,
        ],
        required: &["digest"],
    },
    Tool {
        name: "consent_preview",
        op: "consent_preview",
        description: "Decode an outgoing request into human-readable fields and its digest.",
        props: &[CONSENT_REQUEST],
        required: &["request"],
    },
    Tool {
        name: "consent_send",
        op: "consent_send",
        description: "Send exactly the approved request bytes, at most once per approval.",
        props: &[
            (
                "token",
                "string",
                "Approval token a human issued outside MCP",
            ),
            CONSENT_REQUEST,
            TIMEOUT,
        ],
        required: &["token", "request"],
    },
    Tool {
        name: "consent_arm",
        op: "consent_arm",
        description: "Open a window during which safe-method (GET/HEAD/OPTIONS) requests are held.",
        props: &[("ttlMs", "integer", "Arm window in milliseconds")],
        required: &["ttlMs"],
    },
    Tool {
        name: "deadline_arm",
        op: "deadline_arm",
        description: "Arm a compiled deadline plan to fire on a clock or WebSocket trigger \
                      (an effect: it will send the request); returns an armId.",
        props: &[
            ("digest", "string", "Digest from deadline_compile"),
            (
                "trigger",
                "object",
                "Optional trigger (omit for the plan's clock time)",
            ),
        ],
        required: &["digest"],
    },
    Tool {
        name: "deadline_status",
        op: "deadline_status",
        description: "Report the state of an armed deadline (read-only).",
        props: &[ARM_ID],
        required: &["armId"],
    },
    Tool {
        name: "deadline_cancel",
        op: "deadline_cancel",
        description: "Stop an armed deadline; cancelled is true only if nothing fired.",
        props: &[ARM_ID],
        required: &["armId"],
    },
    Tool {
        name: "consent_hold",
        op: "consent_hold",
        description: "Turn the browser consent hold on (requests are paused for approval) \
                      or off (every held request is denied).",
        props: &[
            ("on", "boolean", "true = hold (default), false = off"),
            ("holdTtlMs", "integer", "How long a request may stay held"),
            TIMEOUT,
        ],
        required: &[],
    },
    Tool {
        name: "consent_run",
        op: "consent_run",
        description: "Open a whole run that the person has already approved with the root \
                      command. Requests inside the plan pass at once; anything else stays held.",
        props: &[
            ("planFile", "string", "The approved plan file"),
            ("approvalFile", "string", "The signed approval file"),
            TIMEOUT,
        ],
        required: &["planFile", "approvalFile"],
    },
    Tool {
        name: "consent_held",
        op: "consent_held",
        description: "List requests currently held for consent, optionally waiting for some.",
        props: &[
            (
                "waitMs",
                "integer",
                "Wait up to this long for held requests",
            ),
            ("min", "integer", "Return once at least this many are held"),
            TIMEOUT,
        ],
        required: &[],
    },
    Tool {
        name: "consent_release",
        op: "consent_release",
        description: "Let one held request through with a human-issued approval token \
                      (an effect, at most once per token).",
        props: &[
            HELD_ID,
            (
                "token",
                "string",
                "Approval token a human issued outside MCP",
            ),
            TIMEOUT,
        ],
        required: &["heldId", "token"],
    },
    Tool {
        name: "consent_deny",
        op: "consent_deny",
        description: "Fail one held request so it never reaches the network.",
        props: &[HELD_ID, TIMEOUT],
        required: &["heldId"],
    },
    Tool {
        name: "trade_goal",
        op: "trade_goal",
        description: "PAPER trading: read this first. The goal, the rules, the steps and a worked example.",
        props: &[],
        required: &[],
    },
    Tool {
        name: "trade_market",
        op: "trade_market",
        description: "PAPER trading: live state, stocks this money can buy (and why others are out), \
                      last prices, 1-minute bars.",
        props: &[
            ("symbols", "array", "Only these symbols; all if left out"),
            ("bars", "integer", "1-minute bars per stock, at most 120 (default 15)"),
        ],
        required: &[],
    },
    Tool {
        name: "trade_snapshot",
        op: "trade_snapshot",
        description: "PAPER trading: freeze prices and account fields. Returns the digest and the \
                      field names a calculation may use.",
        props: &[(
            "symbols",
            "array",
            "Symbols to freeze; all affordable ones if left out",
        )],
        required: &[],
    },
    Tool {
        name: "trade_check",
        op: "trade_check",
        description: "PAPER trading: Nexus recomputes your calculation graph. Returns a certificate \
                      or every mistake with a hint. Tries per stock are limited.",
        props: &[
            ("ir", "object", "CalcIr: symbol, snapshot, inputs, params, nodes, claims (see trade_goal)"),
            ("prose", "string", "Your reasoning; every number in it must be computed in ir"),
        ],
        required: &["ir", "prose"],
    },
    Tool {
        name: "trade_propose",
        op: "trade_propose",
        description: "PAPER trading: build one plan from certificates, or no trade. An empty candidates list means \
                      no trade and takes a waiting plan back. Returns the text and the command with which the PERSON can approve. Nothing is bought by this.",
        props: &[
            (
                "candidates",
                "array",
                "Objects: certificate, analyst, sector, confidenceBps, targetPaise? (the calculation needs a claim named target)",
            ),
            ("vetoes", "array", "Objects: symbol, analyst"),
            ("validMinutes", "integer", "How long buying may go on, 1 to 360 (default 60)"),
        ],
        required: &["candidates"],
    },
    Tool {
        name: "trade_status",
        op: "trade_status",
        description: "PAPER trading: plan, positions, cash, floor and why the program waits.",
        props: &[],
        required: &[],
    },
    Tool {
        name: "trade_kill",
        op: "trade_kill",
        description: "PAPER trading: stop all buying for today and sell what is held.",
        props: &[],
        required: &[],
    },
    Tool {
        name: "trade_report",
        op: "trade_report",
        description: "PAPER trading: results per day and overall, after charges, with drawdown.",
        props: &[],
        required: &[],
    },
];

const ARM_ID: Prop = ("armId", "string", "Id returned by deadline_arm");
const HELD_ID: Prop = ("heldId", "integer", "Id from consent_held");

/// Ops an agent must never reach through this face. Owner decision
/// (BROWSER-GOAL §3.6): consent approval is HUMAN-ONLY, so an agent can
/// never approve its own consent request. Not listed; a call is refused
/// with CONSENT_HUMAN_ONLY before any argument check or execution.
const HUMAN_ONLY: &[&str] = &["consent_approve", "trade_approve"];

fn human_only_reply(name: &str) -> Value {
    if name == "trade_approve" {
        return crate::trade_run::client::execute(&json!({"op": name}));
    }
    crate::make_error_response(
        None,
        Some(name),
        "CONSENT_HUMAN_ONLY",
        "Consent approval is human-only: an agent cannot approve its own consent request",
        Some(json!({"nextStep": {
            "kind": "human_approval",
            "message": "Ask the human operator to review consent_preview and approve it \
                        outside the agent channel (not via MCP), then pass the token to \
                        consent_send or consent_release"
        }})),
    )
}

const AMOUNT_SELECTOR: Prop = ("amountSelector", "string", "CSS selector of the amount");
const TARGET_SELECTOR: Prop = (
    "targetSelector",
    "string",
    "CSS selector of the payee label",
);
const CONFIRM_SELECTOR: Prop = (
    "confirmSelector",
    "string",
    "CSS selector of the pay button",
);
const CONFIRM_TEXT: Prop = ("confirmText", "string", "Expected pay button text");
const PAY_CURRENCY: Prop = ("currency", "string", "3-letter uppercase ISO currency");
const MANDATE_ID: Prop = ("mandateId", "string", "Mandate id");
const CONSENT_REQUEST: Prop = (
    "request",
    "object",
    "Outgoing request: method, url, headers, body | bodyHex",
);
const PAY_ACTION_PROPS: &[Prop] = &[
    AMOUNT_SELECTOR,
    TARGET_SELECTOR,
    CONFIRM_SELECTOR,
    CONFIRM_TEXT,
    PAY_CURRENCY,
    TIMEOUT,
];
const PAY_ACTION_REQUIRED: &[&str] = &[
    "amountSelector",
    "targetSelector",
    "confirmSelector",
    "confirmText",
    "currency",
];

/// Does `v` match a tool-schema JSON type? ("" = any JSON value.)
fn type_ok(ty: &str, v: &Value) -> bool {
    match ty {
        "" => true,
        "string" => v.is_string(),
        "integer" => v.is_i64() || v.is_u64(),
        "number" => v.is_number(),
        "boolean" => v.is_boolean(),
        "array" => v.is_array(),
        "object" => v.is_object(),
        _ => false,
    }
}

#[cfg(test)]
pub fn tool_names() -> Vec<&'static str> {
    TOOLS.iter().map(|t| t.name).collect()
}

fn tool_json(t: &Tool) -> Value {
    let mut props = Map::new();
    for (name, ty, desc) in t.props {
        let mut p = Map::new();
        if !ty.is_empty() {
            p.insert("type".into(), json!(ty));
        }
        p.insert("description".into(), json!(desc));
        props.insert((*name).into(), Value::Object(p));
    }
    json!({
        "name": t.name,
        "description": t.description,
        "inputSchema": {
            "type": "object",
            "properties": props,
            "required": t.required,
            "additionalProperties": false
        }
    })
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// JSON-RPC error whose `data` is the Nexus error contract
/// (code/message/retryable/details.nextStep), same as JSONL.
fn rpc_error(id: Value, code: i64, nexus_code: &str, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
            "data": crate::make_error_obj(nexus_code, message, None)
        }
    })
}

/// The trading goal comes along because the trade tools are always listed.
fn instructions() -> String {
    format!(
        "Nexus browser runtime. Tools map 1:1 to JSONL ops; grants are fixed at launch.\n\n\
         For the trade_* tools:\n{}",
        crate::trade_goal::GOAL
    )
}

pub struct Server<F> {
    exec: F,
    initialized: bool,
    seq: u64,
    research: Option<crate::research_mcp::ResearchConfig>,
}

impl<F: FnMut(&Value) -> Value> Server<F> {
    pub fn new(exec: F) -> Self {
        Server {
            exec,
            initialized: false,
            seq: 0,
            research: None,
        }
    }

    pub fn with_research(mut self, research: Option<crate::research_mcp::ResearchConfig>) -> Self {
        self.research = research;
        self
    }

    pub fn handle_line(&mut self, line: &[u8]) -> Option<Value> {
        if line.iter().all(u8::is_ascii_whitespace) {
            return None;
        }
        match serde_json::from_slice::<Value>(line) {
            Ok(msg) => self.handle(msg),
            Err(_) => Some(rpc_error(
                Value::Null,
                PARSE_ERROR,
                "MALFORMED_INPUT",
                "Invalid JSON",
            )),
        }
    }

    fn handle(&mut self, msg: Value) -> Option<Value> {
        let Some(obj) = msg.as_object() else {
            return Some(rpc_error(
                Value::Null,
                INVALID_REQUEST,
                "MALFORMED_INPUT",
                "Request must be a JSON object (batches unsupported)",
            ));
        };
        let id = obj.get("id").cloned();
        let id_ok = matches!(&id, Some(Value::String(_)))
            || id.as_ref().is_some_and(|v| v.is_i64() || v.is_u64());
        let reply_id = if id_ok {
            id.clone().unwrap_or(Value::Null)
        } else {
            Value::Null
        };
        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Some(rpc_error(
                reply_id,
                INVALID_REQUEST,
                "MALFORMED_INPUT",
                "jsonrpc must be \"2.0\"",
            ));
        }
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            if id.is_some() && (obj.contains_key("result") || obj.contains_key("error")) {
                return None; // a client response; nothing to answer
            }
            return Some(rpc_error(
                reply_id,
                INVALID_REQUEST,
                "MALFORMED_INPUT",
                "Missing method",
            ));
        };
        // Notifications never get a reply and never execute ops.
        id.as_ref()?;
        if !id_ok {
            return Some(rpc_error(
                Value::Null,
                INVALID_REQUEST,
                "MALFORMED_INPUT",
                "id must be a string or integer",
            ));
        }
        let params = obj.get("params");
        match method {
            "initialize" => {
                if !params.is_some_and(Value::is_object) {
                    return Some(rpc_error(
                        reply_id,
                        INVALID_PARAMS,
                        "MALFORMED_INPUT",
                        "initialize params must be an object",
                    ));
                }
                self.initialized = true;
                Some(rpc_result(
                    reply_id,
                    json!({
                        "protocolVersion": PROTOCOL_VERSION,
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "nexus", "version": env!("CARGO_PKG_VERSION")},
                        "instructions": instructions()
                    }),
                ))
            }
            "ping" => Some(rpc_result(reply_id, json!({}))),
            _ if !self.initialized => Some(rpc_error(
                reply_id,
                NOT_INITIALIZED,
                "SESSION_NOT_INITIALIZED",
                "Send initialize first",
            )),
            "tools/list" => {
                let mut tools: Vec<Value> = TOOLS.iter().map(tool_json).collect();
                if let Some(cfg) = &self.research {
                    tools.extend(
                        crate::research_mcp::visible_tools(cfg).map(crate::research_mcp::tool_json),
                    );
                }
                Some(rpc_result(reply_id, json!({"tools": tools})))
            }
            "tools/call" => Some(self.call(reply_id, params)),
            _ => Some(rpc_error(
                reply_id,
                METHOD_NOT_FOUND,
                "UNSUPPORTED_OP",
                "Method not found",
            )),
        }
    }

    fn call(&mut self, id: Value, params: Option<&Value>) -> Value {
        let bad = |msg: &str| rpc_error(id.clone(), INVALID_PARAMS, "MALFORMED_INPUT", msg);
        let Some(p) = params.and_then(Value::as_object) else {
            return bad("tools/call params must be an object");
        };
        let Some(name) = p.get("name").and_then(Value::as_str) else {
            return bad("tools/call requires a string name");
        };
        let args = match p.get("arguments") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(m)) => m.clone(),
            Some(_) => return bad("arguments must be an object"),
        };
        if HUMAN_ONLY.contains(&name) {
            return rpc_result(id, tool_result(&human_only_reply(name)));
        }
        if let Some(rtool) = crate::research_mcp::find_tool(name) {
            let Some(cfg) = &self.research else {
                let reply =
                    crate::make_error_response(None, None, "UNSUPPORTED_OP", "Unknown tool", None);
                return rpc_result(id, tool_result(&reply));
            };
            if rtool.write && cfg.agent.is_none() {
                self.seq += 1;
                let call_id = format!("mcp-{}", self.seq);
                let reply = crate::research_mcp::dispatch(cfg, rtool, &args, &call_id);
                return rpc_result(id, tool_result(&reply));
            }
            for (k, v) in &args {
                let Some((_, ty, _)) = rtool.props.iter().find(|(n, _, _)| n == k) else {
                    return bad("Unknown argument for this tool");
                };
                if !type_ok(ty, v) {
                    return bad(&format!("Argument \"{k}\" must be of type {ty}"));
                }
            }
            if let Some(missing) = rtool.required.iter().find(|r| !args.contains_key(**r)) {
                return bad(&format!("Missing required argument \"{missing}\""));
            }
            self.seq += 1;
            let call_id = format!("mcp-{}", self.seq);
            let reply = crate::research_mcp::dispatch(cfg, rtool, &args, &call_id);
            return rpc_result(id, tool_result(&reply));
        }
        let Some(tool) = TOOLS.iter().find(|t| t.name == name) else {
            let reply =
                crate::make_error_response(None, None, "UNSUPPORTED_OP", "Unknown tool", None);
            return rpc_result(id, tool_result(&reply));
        };
        for (k, v) in &args {
            let Some((_, ty, _)) = tool.props.iter().find(|(n, _, _)| n == k) else {
                return bad("Unknown argument for this tool");
            };
            if !type_ok(ty, v) {
                return bad(&format!("Argument \"{k}\" must be of type {ty}"));
            }
        }
        if let Some(missing) = tool.required.iter().find(|r| !args.contains_key(**r)) {
            return bad(&format!("Missing required argument \"{missing}\""));
        }
        self.seq += 1;
        let mut cmd = args;
        cmd.insert("id".into(), json!(format!("mcp-{}", self.seq)));
        cmd.insert("op".into(), json!(tool.op));
        let reply = (self.exec)(&Value::Object(cmd));
        rpc_result(id, tool_result(&reply))
    }
}

/// Wraps the JSONL reply as an MCP tool result. Same output cap as
/// JSONL `write_json_line` (512 KiB), measured on the escaped text
/// that actually goes on the wire; oversize becomes the same
/// `OUTPUT_TOO_LARGE` contract error, never a truncated payload.
fn tool_result(reply: &Value) -> Value {
    let text = serde_json::to_string(reply).unwrap_or_else(|_| {
        "{\"ok\":false,\"error\":{\"code\":\"INTERNAL_ERROR\",\"message\":\"Serialization error\",\"retryable\":false}}".into()
    });
    let wire_len = serde_json::to_string(&Value::String(text.clone()))
        .map(|s| s.len())
        .unwrap_or(usize::MAX);
    if wire_len > crate::MAX_OUTPUT_LINE_BYTES {
        let capped = crate::make_error_response(
            reply.get("id").cloned(),
            reply.get("op").and_then(Value::as_str),
            "OUTPUT_TOO_LARGE",
            "Response exceeded maximum output byte limit",
            None,
        );
        return tool_result(&capped);
    }
    json!({
        "content": [{"type": "text", "text": text}],
        "isError": reply.get("ok").and_then(Value::as_bool) != Some(true)
    })
}

enum Next {
    Line(Vec<u8>),
    TooLong,
    Eof,
}

/// One newline-terminated record, never buffering more than `max`
/// bytes: an oversize record is drained and reported, not kept.
fn next_line<R: BufRead>(r: &mut R, max: usize) -> io::Result<Next> {
    let mut line = Vec::new();
    let mut too_long = false;
    loop {
        let avail = match r.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if avail.is_empty() {
            return Ok(if too_long {
                Next::TooLong
            } else if line.is_empty() {
                Next::Eof
            } else {
                Next::Line(line)
            });
        }
        let nl = avail.iter().position(|&b| b == b'\n');
        let chunk = &avail[..nl.unwrap_or(avail.len())];
        if !too_long {
            if line.len() + chunk.len() > max {
                too_long = true;
                line = Vec::new();
            } else {
                line.extend_from_slice(chunk);
            }
        }
        let used = nl.map(|p| p + 1).unwrap_or(avail.len());
        r.consume(used);
        if nl.is_some() {
            if too_long {
                return Ok(Next::TooLong);
            }
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(Next::Line(line));
        }
    }
}

fn write_msg<W: Write>(out: &mut W, msg: &Value) -> io::Result<()> {
    let s = serde_json::to_string(msg).map_err(io::Error::other)?;
    out.write_all(s.as_bytes())?;
    out.write_all(b"\n")?;
    out.flush()
}

pub fn serve<R: BufRead, W: Write, F: FnMut(&Value) -> Value>(
    mut reader: R,
    out: &mut W,
    server: &mut Server<F>,
    stop: &AtomicBool,
) {
    while !stop.load(Ordering::Relaxed) {
        let reply = match next_line(&mut reader, MAX_LINE_BYTES) {
            Ok(Next::Line(l)) => server.handle_line(&l),
            Ok(Next::TooLong) => Some(rpc_error(
                Value::Null,
                INVALID_REQUEST,
                "MALFORMED_INPUT",
                "Input line exceeds maximum byte limit",
            )),
            Ok(Next::Eof) | Err(_) => break,
        };
        if let Some(msg) = reply {
            if write_msg(out, &msg).is_err() {
                break;
            }
        }
    }
}

/// One tools/call step: the JSONL dispatcher plus the same decision
/// step record JSONL writes (op/outcome/errorCode/host only).
pub(crate) fn step(
    engine: &mut crate::engine::Engine,
    recorder: &mut Option<crate::decision::Recorder>,
    stop: &AtomicBool,
    cmd: &Value,
) -> Value {
    let started = std::time::Instant::now();
    let response = crate::execute_command(engine, cmd, stop);
    if let (Some(rec), Some(op)) = (recorder.as_mut(), cmd.get("op").and_then(Value::as_str)) {
        let host = cmd
            .get("url")
            .and_then(Value::as_str)
            .and_then(|u| url::Url::parse(u).ok())
            .and_then(|u| u.host_str().map(str::to_string));
        rec.record(
            op,
            response.get("ok").and_then(Value::as_bool).unwrap_or(false),
            response
                .get("error")
                .and_then(|e| e.get("code"))
                .and_then(Value::as_str)
                .map(str::to_string),
            started.elapsed().as_millis(),
            host,
            cmd.get("secretRef").is_some(),
        );
    }
    response
}

/// stdin reader that wakes every 100 ms to honour SIGINT/SIGTERM
/// (the term flag), reporting EOF once it is set.
struct PollStdin<'a, F: FnMut() -> bool> {
    stop: &'a AtomicBool,
    /// Serves the open page while no command runs; true if it waited.
    idle: F,
}

impl<F: FnMut() -> bool> Read for PollStdin<'_, F> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.stop.load(Ordering::Relaxed) {
                return Ok(0);
            }
            let mut pfd = libc::pollfd {
                fd: libc::STDIN_FILENO,
                events: libc::POLLIN,
                revents: 0,
            };
            let wait = if (self.idle)() { 0 } else { 100 };
            let rc = unsafe { libc::poll(&mut pfd, 1, wait) };
            if rc < 0 {
                if io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return Err(io::Error::last_os_error());
            }
            if rc == 0 {
                continue;
            }
            let n = unsafe { libc::read(libc::STDIN_FILENO, buf.as_mut_ptr().cast(), buf.len()) };
            if n < 0 {
                if io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return Err(io::Error::last_os_error());
            }
            return Ok(n as usize);
        }
    }
}

/// `nexus --mcp`: serve MCP on stdio. Chrome starts lazily on the
/// first browser tool; initialize/tools/list/ping never launch it.
pub fn run(
    engine: &mut crate::engine::Engine,
    stop: &AtomicBool,
    research: Option<crate::research_mcp::ResearchConfig>,
) -> std::process::ExitCode {
    let mut recorder = crate::decision::Recorder::open_if_enabled(&crate::decision::decision_dir());
    // Never borrowed twice: a command runs only when no input is awaited.
    let shared = std::cell::RefCell::new(&mut *engine);
    let idle = || shared.borrow_mut().serve_idle(libc::STDIN_FILENO, 100);
    let reader = io::BufReader::with_capacity(64 * 1024, PollStdin { stop, idle });
    let mut out = io::stdout().lock();
    {
        let mut server =
            Server::new(|cmd: &Value| step(&mut shared.borrow_mut(), &mut recorder, stop, cmd))
                .with_research(research);
        serve(reader, &mut out, &mut server, stop);
    }
    let _ = engine.execute(&json!({"op": "exit"}));
    if stop.load(Ordering::Relaxed) {
        std::process::ExitCode::from(130)
    } else {
        std::process::ExitCode::SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn req(id: i64, method: &str, params: Value) -> Vec<u8> {
        serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .unwrap()
    }

    fn init<F: FnMut(&Value) -> Value>(s: &mut Server<F>) {
        let r = s
            .handle_line(&req(
                0,
                "initialize",
                json!({"protocolVersion":PROTOCOL_VERSION,"capabilities":{},
                       "clientInfo":{"name":"t","version":"0"}}),
            ))
            .expect("initialize replies");
        assert!(r.get("result").is_some(), "{r}");
        assert!(s
            .handle_line(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .is_none());
    }

    /// Fake executor: records every JSONL command, answers ok.
    fn fake() -> (Rc<RefCell<Vec<Value>>>, impl FnMut(&Value) -> Value) {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let s2 = Rc::clone(&seen);
        (seen, move |cmd: &Value| {
            s2.borrow_mut().push(cmd.clone());
            json!({"ok":true,"id":cmd["id"],"op":cmd["op"],"result":{},"modelCalls":0})
        })
    }

    fn tool_call(id: i64, name: &str, args: Value) -> Vec<u8> {
        req(id, "tools/call", json!({"name":name,"arguments":args}))
    }

    fn reply_of(r: &Value) -> Value {
        let text = r["result"]["content"][0]["text"]
            .as_str()
            .expect("text content");
        serde_json::from_str(text).expect("compact JSON reply")
    }

    fn assert_contract(data: &Value, code: &str) {
        assert_eq!(data["code"], code, "{data}");
        assert!(data["message"].is_string(), "{data}");
        assert!(data["retryable"].is_boolean(), "{data}");
    }

    #[test]
    fn mcp_handshake_initialize_then_initialized() {
        let (_, exec) = fake();
        let mut s = Server::new(exec);
        let r = s
            .handle_line(&req(
                1,
                "initialize",
                json!({"protocolVersion":"2025-06-18","capabilities":{},
                       "clientInfo":{"name":"c","version":"1"}}),
            ))
            .unwrap();
        assert_eq!(r["jsonrpc"], "2.0");
        assert_eq!(r["id"], 1);
        assert_eq!(r["result"]["protocolVersion"], PROTOCOL_VERSION);
        assert_eq!(r["result"]["serverInfo"]["name"], "nexus");
        assert_eq!(
            r["result"]["serverInfo"]["version"],
            env!("CARGO_PKG_VERSION")
        );
        assert!(r["result"]["capabilities"]["tools"].is_object());
        assert!(s
            .handle_line(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .is_none());
        // Params must be an object.
        let bad = s.handle_line(&req(2, "initialize", json!(5))).unwrap();
        assert_eq!(bad["error"]["code"], -32602);
    }

    #[test]
    fn mcp_requests_before_initialize_are_refused_except_ping() {
        let (seen, exec) = fake();
        let mut s = Server::new(exec);
        let r = s.handle_line(&req(1, "tools/list", json!({}))).unwrap();
        assert_eq!(r["error"]["code"], -32002);
        let r = s.handle_line(&tool_call(2, "ping", json!({}))).unwrap();
        assert_eq!(r["error"]["code"], -32002);
        assert!(seen.borrow().is_empty());
        let r = s.handle_line(&req(3, "ping", json!({}))).unwrap();
        assert_eq!(r["result"], json!({}));
    }

    #[test]
    fn mcp_tools_list_has_allowlist_with_valid_schemas() {
        let (_, exec) = fake();
        let mut s = Server::new(exec);
        init(&mut s);
        let r = s.handle_line(&req(5, "tools/list", json!({}))).unwrap();
        let tools = r["result"]["tools"].as_array().expect("tools array");
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        for want in [
            "ping", "navigate", "discover", "click", "fill", "press", "extract", "wait", "assert",
            "observe", "replay", "compile", "invoke", "select", "upload", "drag", "scroll",
        ] {
            assert!(names.contains(&want), "missing tool {want}");
        }
        assert_eq!(names, tool_names());
        for t in tools {
            assert!(t["description"].as_str().is_some_and(|d| !d.is_empty()));
            let schema = &t["inputSchema"];
            assert_eq!(schema["type"], "object", "{t}");
            assert_eq!(schema["additionalProperties"], false, "{t}");
            let props = schema["properties"].as_object().expect("properties");
            for k in ["op", "id", "path"] {
                assert!(!props.contains_key(k), "{} exposes {k}", t["name"]);
            }
            for req in schema["required"].as_array().cloned().unwrap_or_default() {
                assert!(props.contains_key(req.as_str().unwrap()), "{t}");
            }
        }
    }

    #[test]
    fn mcp_ping_unknown_method_and_unknown_tool() {
        let (seen, exec) = fake();
        let mut s = Server::new(exec);
        init(&mut s);
        let r = s.handle_line(&req(1, "ping", json!({}))).unwrap();
        assert_eq!(r, json!({"jsonrpc":"2.0","id":1,"result":{}}));
        let r = s.handle_line(&req(2, "resources/list", json!({}))).unwrap();
        assert_eq!(r["error"]["code"], -32601);
        assert_contract(&r["error"]["data"], "UNSUPPORTED_OP");
        let r = s.handle_line(&tool_call(3, "exit", json!({}))).unwrap();
        assert_eq!(r["result"]["isError"], true, "{r}");
        assert_contract(&reply_of(&r)["error"], "UNSUPPORTED_OP");
        assert!(seen.borrow().is_empty(), "unknown tool must not execute");
    }

    #[test]
    fn mcp_malformed_json_and_bad_requests() {
        let (_, exec) = fake();
        let mut s = Server::new(exec);
        let r = s.handle_line(b"{not json").unwrap();
        assert_eq!(r["error"]["code"], -32700);
        assert_eq!(r["id"], Value::Null);
        assert_contract(&r["error"]["data"], "MALFORMED_INPUT");
        let r = s.handle_line(b"[1,2]").unwrap();
        assert_eq!(r["error"]["code"], -32600);
        let r = s
            .handle_line(br#"{"jsonrpc":"1.0","id":4,"method":"ping"}"#)
            .unwrap();
        assert_eq!(r["error"]["code"], -32600);
        assert_eq!(r["id"], 4);
        assert!(s.handle_line(b"   ").is_none());
        // A client response (no method) needs no reply.
        assert!(s
            .handle_line(br#"{"jsonrpc":"2.0","id":9,"result":{}}"#)
            .is_none());
    }

    #[test]
    fn mcp_tools_call_bad_params_are_32602_and_never_execute() {
        let (seen, exec) = fake();
        let mut s = Server::new(exec);
        init(&mut s);
        for params in [
            json!({}),
            json!({"name":7}),
            json!({"name":"click","arguments":"x"}),
            json!({"name":"click","arguments":{"op":"pay"}}),
            json!({"name":"click","arguments":{"path":"control"}}),
            json!({"name":"click","arguments":{"id":"x"}}),
            json!({"name":"click","arguments":{"bundle":"b"}}),
        ] {
            let r = s
                .handle_line(&req(1, "tools/call", params.clone()))
                .unwrap();
            assert_eq!(r["error"]["code"], -32602, "{params} -> {r}");
            assert_contract(&r["error"]["data"], "MALFORMED_INPUT");
        }
        assert!(seen.borrow().is_empty());
    }

    #[test]
    fn mcp_tools_call_builds_jsonl_command() {
        let (seen, exec) = fake();
        let mut s = Server::new(exec);
        init(&mut s);
        let r = s
            .handle_line(&tool_call(7, "click", json!({"ref":"e3","timeoutMs":500})))
            .unwrap();
        assert_eq!(r["result"]["isError"], false, "{r}");
        assert_eq!(r["result"]["content"][0]["type"], "text");
        let cmd = seen.borrow()[0].clone();
        assert_eq!(cmd["op"], "click");
        assert_eq!(cmd["ref"], "e3");
        assert_eq!(cmd["timeoutMs"], 500);
        assert!(cmd["id"].as_str().is_some_and(|i| i.starts_with("mcp-")));
        // Missing arguments == {}.
        s.handle_line(&req(8, "tools/call", json!({"name":"ping"})))
            .unwrap();
        assert_eq!(seen.borrow()[1]["op"], "ping");
        // A notification-shaped tools/call never executes.
        s.handle_line(br#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"ping"}}"#);
        assert_eq!(seen.borrow().len(), 2);
    }

    #[test]
    fn mcp_serve_oversize_line_rejected_and_stream_continues() {
        let (_, exec) = fake();
        let mut s = Server::new(exec);
        let mut input = Vec::new();
        input.extend(req(
            1,
            "initialize",
            json!({"protocolVersion":PROTOCOL_VERSION}),
        ));
        input.push(b'\n');
        input.extend(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
        input.push(b'\n');
        input.extend(std::iter::repeat_n(b'a', MAX_LINE_BYTES + 10));
        input.push(b'\n');
        input.extend(req(2, "ping", json!({})));
        input.extend(b"\r\n");
        input.extend(req(3, "tools/list", json!({}))); // no trailing newline
        let mut out = Vec::new();
        serve(
            io::Cursor::new(input),
            &mut out,
            &mut s,
            &AtomicBool::new(false),
        );
        let lines: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).expect("only protocol JSON on stdout"))
            .collect();
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert!(lines.iter().all(|l| l["jsonrpc"] == "2.0"));
        assert_eq!(lines[0]["id"], 1);
        assert_eq!(lines[1]["error"]["code"], -32600);
        assert_contract(&lines[1]["error"]["data"], "MALFORMED_INPUT");
        assert_eq!(lines[2]["id"], 2);
        assert_eq!(lines[2]["result"], json!({}));
        assert_eq!(lines[3]["id"], 3);
        assert!(lines[3]["result"]["tools"].is_array());
    }

    // --- Real engine, same execute path as JSONL (no Chrome needed) ---

    fn real_server(
        engine: &mut crate::engine::Engine,
        recorder: &mut Option<crate::decision::Recorder>,
    ) -> Vec<Value> {
        let stop = AtomicBool::new(false);
        let mut s = Server::new(|cmd: &Value| step(engine, recorder, &stop, cmd));
        init(&mut s);
        let mut out = Vec::new();
        out.push(s.handle_line(&tool_call(1, "ping", json!({}))).unwrap());
        out.push(
            s.handle_line(&tool_call(2, "api", json!({"contract":"fixture.health"})))
                .unwrap(),
        );
        out.push(
            s.handle_line(&tool_call(
                3,
                "spend",
                json!({"amountMinor":100,"currency":"USD","spendId":"s1"}),
            ))
            .unwrap(),
        );
        out
    }

    #[test]
    fn mcp_real_engine_ping_ok_and_ungranted_ops_refused_like_jsonl() {
        let dir = tempfile::tempdir().unwrap();
        crate::decision::set_enabled(dir.path(), true).unwrap();
        let mut recorder = crate::decision::Recorder::open_if_enabled(dir.path());
        assert!(recorder.is_some());
        let mut engine = crate::engine::Engine::new();
        let out = real_server(&mut engine, &mut recorder);

        // ping works without Chrome.
        assert_eq!(out[0]["result"]["isError"], false, "{}", out[0]);
        assert_eq!(reply_of(&out[0])["result"]["pong"], true);

        // api needs the launch-time --fixture-api grant.
        assert_eq!(out[1]["result"]["isError"], true);
        let api = reply_of(&out[1]);
        assert_contract(&api["error"], "ACCESS_DENIED");

        // Mutating pay-like op without the launch-time --bundle grant:
        // refused by the same engine guard as JSONL.
        assert_eq!(out[2]["result"]["isError"], true);
        let spend = reply_of(&out[2]);
        assert_contract(&spend["error"], "BUNDLE_NOT_ALLOWED");
        let stop = AtomicBool::new(false);
        let jsonl = crate::execute_command(
            &mut engine,
            &json!({"op":"spend","amountMinor":100,"currency":"USD","spendId":"s1"}),
            &stop,
        );
        assert_eq!(jsonl["error"], spend["error"], "MCP and JSONL refuse alike");

        // Refusals land in the same decision step log JSONL writes.
        drop(recorder);
        let log = std::fs::read_to_string(dir.path().join("steps.jsonl")).unwrap();
        assert!(
            log.contains("\"spend\"") && log.contains("BUNDLE_NOT_ALLOWED"),
            "{log}"
        );
        assert!(log.contains("ACCESS_DENIED"), "{log}");
    }

    #[test]
    fn mcp_cli_flag_parses_as_jsonl_face_and_is_strict() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let parse = |v: &[&str]| match crate::parse_args_from(a(v)) {
            Ok(o) => o,
            Err(e) => panic!("{v:?} must parse: {e:?}"),
        };
        let o = parse(&["--mcp"]);
        assert!(o.mcp);
        assert!(matches!(o.mode, crate::Mode::Jsonl));
        let o = parse(&["--mcp", "--fixture-api"]);
        assert!(o.mcp && o.fixture_api);
        for bad in [
            vec!["--mcp", "--mcp"],
            vec!["--mcp", "--compact"],
            vec!["--mcp", "--terse"],
            vec!["--mcp", "--interactive"],
            vec!["--mcp", "bridge"],
        ] {
            assert!(crate::parse_args_from(a(&bad)).is_err(), "{bad:?}");
        }
    }

    // --- Wave 2: new tools, schema enforcement, reply cap ---

    const WAVE2_TOOLS: &[&str] = &[
        "pay_preview",
        "pay",
        "pay_status",
        "pay_reconcile",
        "workflow",
        "program",
        "latency",
        "deadline_compile",
        "deadline_run",
        "consent_preview",
        "consent_send",
        "consent_arm",
    ];

    #[test]
    fn mcp_wave2_tools_listed_and_map_one_to_one_to_jsonl_ops() {
        let (seen, exec) = fake();
        let mut s = Server::new(exec);
        init(&mut s);
        let r = s.handle_line(&req(1, "tools/list", json!({}))).unwrap();
        let tools = r["result"]["tools"].as_array().unwrap();
        for want in WAVE2_TOOLS {
            let t = tools
                .iter()
                .find(|t| t["name"] == *want)
                .unwrap_or_else(|| panic!("missing tool {want}"));
            // Every required field is a typed property.
            for req in t["inputSchema"]["required"].as_array().unwrap() {
                let p = &t["inputSchema"]["properties"][req.as_str().unwrap()];
                assert!(p["type"].is_string(), "{want}.{req} untyped");
            }
        }
        // Minimal valid arguments per tool; each becomes exactly its op.
        let calls = [
            (
                "pay_preview",
                json!({"amountSelector":"#a","targetSelector":"#t",
                "confirmSelector":"#c","confirmText":"Pay","currency":"USD"}),
            ),
            (
                "pay",
                json!({"mandate":{},"amountSelector":"#a","targetSelector":"#t",
                "confirmSelector":"#c","confirmText":"Pay","currency":"USD"}),
            ),
            ("pay_status", json!({"mandateId":"m1"})),
            ("pay_reconcile", json!({"mandateId":"m1"})),
            ("workflow", json!({"steps":[]})),
            ("program", json!({"steps":[]})),
            ("latency", json!({})),
            ("deadline_compile", json!({"plan":{}})),
            ("deadline_run", json!({"digest":"d"})),
            ("consent_preview", json!({"request":{}})),
            ("consent_send", json!({"token":"t","request":{}})),
            ("consent_arm", json!({"ttlMs":1000})),
        ];
        assert_eq!(calls.len(), WAVE2_TOOLS.len());
        for (i, (name, args)) in calls.iter().enumerate() {
            let r = s
                .handle_line(&tool_call(10 + i as i64, name, args.clone()))
                .unwrap();
            assert_eq!(r["result"]["isError"], false, "{name}: {r}");
            assert_eq!(seen.borrow()[i]["op"], *name);
        }
    }

    #[test]
    fn mcp_argument_types_and_required_fields_enforced_never_execute() {
        let (seen, exec) = fake();
        let mut s = Server::new(exec);
        init(&mut s);
        for (name, args) in [
            ("navigate", json!({})),        // missing required url
            ("navigate", json!({"url":5})), // string expected
            ("navigate", json!({"url":"http://x/","timeoutMs":"5"})),
            ("navigate", json!({"url":"http://x/","timeoutMs":1.5})),
            ("navigate", json!({"url":null})),
            (
                "spend",
                json!({"amountMinor":"100","currency":"USD","spendId":"s"}),
            ),
            ("assert", json!({"visible":"yes"})),
            ("observe", json!({"fields":"title"})),
            ("replay", json!({"steps":{}})),
            ("consent_arm", json!({"ttlMs":"1000"})),
            ("consent_arm", json!({})),
            ("consent_send", json!({"token":"t"})),
            ("consent_send", json!({"token":"t","request":"GET /"})),
            ("deadline_compile", json!({"plan":[1]})),
            ("deadline_arm", json!({"digest":"d","trigger":"ws"})),
            ("deadline_arm", json!({})),
            ("deadline_status", json!({"armId":1})),
            ("deadline_cancel", json!({})),
            ("consent_hold", json!({"on":"yes"})),
            ("consent_held", json!({"waitMs":"5"})),
            ("consent_release", json!({"heldId":1})),
            ("consent_release", json!({"heldId":"1","token":"t"})),
            ("consent_deny", json!({})),
            ("pay_status", json!({})),
            (
                "pay",
                json!({"mandate":"sig","amountSelector":"#a","targetSelector":"#t",
                "confirmSelector":"#c","confirmText":"Pay","currency":"USD"}),
            ),
            ("workflow", json!({"steps":"x"})),
        ] {
            let r = s.handle_line(&tool_call(1, name, args.clone())).unwrap();
            assert_eq!(r["error"]["code"], -32602, "{name} {args} -> {r}");
            assert_contract(&r["error"]["data"], "MALFORMED_INPUT");
        }
        assert!(
            seen.borrow().is_empty(),
            "a schema mismatch must never execute"
        );
        // "Any JSON" props (target/since) accept any type.
        let r = s
            .handle_line(&tool_call(2, "click", json!({"target":{"role":"button"}})))
            .unwrap();
        assert_eq!(r["result"]["isError"], false, "{r}");
    }

    #[test]
    fn mcp_oversize_reply_is_capped_like_jsonl() {
        let mut s = Server::new(|cmd: &Value| {
            json!({"ok":true,"id":cmd["id"],"op":cmd["op"],
                   "result":{"blob":"x".repeat(crate::MAX_OUTPUT_LINE_BYTES + 1)}})
        });
        init(&mut s);
        let r = s.handle_line(&tool_call(1, "extract", json!({}))).unwrap();
        assert_eq!(r["result"]["isError"], true, "oversize must be an error");
        let reply = reply_of(&r);
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["op"], "extract");
        assert_contract(&reply["error"], "OUTPUT_TOO_LARGE");
        assert!(serde_json::to_string(&r).unwrap().len() < 4096);
        // A reply just under the cap passes through untouched.
        let mut s = Server::new(|cmd: &Value| {
            json!({"ok":true,"id":cmd["id"],"op":cmd["op"],
                   "result":{"blob":"y".repeat(crate::MAX_OUTPUT_LINE_BYTES - 200)}})
        });
        init(&mut s);
        let r = s.handle_line(&tool_call(1, "extract", json!({}))).unwrap();
        assert_eq!(r["result"]["isError"], false);
    }

    #[test]
    fn mcp_real_engine_wave2_tools_refuse_like_jsonl_without_chrome() {
        let mut engine = crate::engine::Engine::new();
        let mut recorder = None;
        let stop = AtomicBool::new(false);
        let cases: Vec<(&str, Value, &str)> = vec![
            // pay is reachable only because JSONL gates it by the launch-time
            // bundle: no --bundle -> refused before any mandate/page work.
            (
                "pay",
                json!({"mandate":{"id":"m"},"amountSelector":"#a","targetSelector":"#t",
                "confirmSelector":"#c","confirmText":"Pay","currency":"USD"}),
                "BUNDLE_NOT_ALLOWED",
            ),
            (
                "pay_preview",
                json!({"amountSelector":"#a","targetSelector":"#t",
                "confirmSelector":"#c","confirmText":"Pay","currency":"USD"}),
                "BUNDLE_NOT_ALLOWED",
            ),
            (
                "pay_status",
                json!({"mandateId":"m1"}),
                "BUNDLE_NOT_ALLOWED",
            ),
            (
                "pay_reconcile",
                json!({"mandateId":"m1"}),
                "BUNDLE_NOT_ALLOWED",
            ),
            (
                "deadline_run",
                json!({"digest":"no-such-plan"}),
                "DEADLINE_PLAN_NOT_FOUND",
            ),
            ("workflow", json!({"steps":[]}), "INVALID_WORKFLOW"),
            (
                "program",
                json!({"steps":[{"op":"click"}]}),
                "MALFORMED_INPUT",
            ),
        ];
        for (i, (name, args, code)) in cases.into_iter().enumerate() {
            let mcp = {
                let mut s = Server::new(|cmd: &Value| step(&mut engine, &mut recorder, &stop, cmd));
                init(&mut s);
                s.handle_line(&tool_call(i as i64 + 1, name, args.clone()))
                    .unwrap()
            };
            assert_eq!(mcp["result"]["isError"], true, "{name}: {mcp}");
            let reply = reply_of(&mcp);
            assert_contract(&reply["error"], code);
            let mut cmd = args.clone();
            cmd["op"] = json!(name);
            let jsonl = crate::execute_command(&mut engine, &cmd, &stop);
            assert_eq!(jsonl["error"]["code"], reply["error"]["code"], "{name}");
        }
        // latency and consent_preview run without Chrome or grants.
        let mut s = Server::new(|cmd: &Value| step(&mut engine, &mut recorder, &stop, cmd));
        init(&mut s);
        let r = s.handle_line(&tool_call(50, "latency", json!({}))).unwrap();
        assert_eq!(r["result"]["isError"], false, "{r}");
        let r = s
            .handle_line(&tool_call(
                51,
                "consent_preview",
                json!({"request":{"method":"POST","url":"http://127.0.0.1:9/order",
                       "headers":{"content-type":"application/json"},"body":"{\"qty\":1}"}}),
            ))
            .unwrap();
        assert_eq!(r["result"]["isError"], false, "{r}");
        let p = reply_of(&r);
        assert_eq!(p["result"]["held"], true, "{p}");
        assert!(p["result"]["digest"].is_string(), "{p}");
    }

    // --- Wave 3: consent approval is human-only; wave-2 ops as tools ---

    const WAVE3_TOOLS: &[&str] = &[
        "deadline_arm",
        "deadline_status",
        "deadline_cancel",
        "consent_hold",
        "consent_held",
        "consent_release",
        "consent_deny",
    ];

    #[test]
    fn mcp_consent_approve_not_listed_and_no_tool_reaches_it() {
        let (_seen, exec) = fake();
        let mut s = Server::new(exec);
        init(&mut s);
        let r = s.handle_line(&req(1, "tools/list", json!({}))).unwrap();
        let tools = r["result"]["tools"].as_array().unwrap();
        assert!(
            tools.iter().all(|t| t["name"] != "consent_approve"),
            "consent_approve must not be listed"
        );
        assert!(!tool_names().contains(&"consent_approve"));
        assert!(TOOLS.iter().all(|t| t.op != "consent_approve"));
        // The human-only tools are still there.
        for keep in ["consent_preview", "consent_send", "consent_arm"] {
            assert!(tool_names().contains(&keep), "{keep}");
        }
    }

    #[test]
    fn mcp_consent_approve_call_is_human_only_and_never_executes() {
        let (seen, exec) = fake();
        let mut s = Server::new(exec);
        init(&mut s);
        for (i, args) in [
            json!({"digest":"d","label":"l","ttlMs":1000}),
            json!({}),
            json!({"digest":"d","label":"l","ttlMs":1,"rawDigest":1}),
        ]
        .into_iter()
        .enumerate()
        {
            let r = s
                .handle_line(&tool_call(i as i64 + 1, "consent_approve", args))
                .unwrap();
            assert_eq!(r["result"]["isError"], true, "{r}");
            let reply = reply_of(&r);
            assert_eq!(reply["ok"], false);
            assert_eq!(reply["op"], "consent_approve");
            assert_contract(&reply["error"], "CONSENT_HUMAN_ONLY");
            assert_eq!(reply["error"]["retryable"], false);
            let step = &reply["error"]["details"]["nextStep"];
            assert_eq!(step["kind"], "human_approval", "{reply}");
            assert!(
                step["message"].as_str().unwrap().contains("outside"),
                "{step}"
            );
        }
        assert!(seen.borrow().is_empty(), "approval must never execute");
    }

    #[test]
    fn mcp_wave3_tools_listed_and_map_one_to_one_to_jsonl_ops() {
        let (seen, exec) = fake();
        let mut s = Server::new(exec);
        init(&mut s);
        let r = s.handle_line(&req(1, "tools/list", json!({}))).unwrap();
        let tools = r["result"]["tools"].as_array().unwrap();
        for want in WAVE3_TOOLS {
            let t = tools
                .iter()
                .find(|t| t["name"] == *want)
                .unwrap_or_else(|| panic!("missing tool {want}"));
            assert_eq!(t["inputSchema"]["additionalProperties"], false);
            for req in t["inputSchema"]["required"].as_array().unwrap() {
                let p = &t["inputSchema"]["properties"][req.as_str().unwrap()];
                assert!(p["type"].is_string(), "{want}.{req} untyped");
            }
        }
        let calls = [
            (
                "deadline_arm",
                json!({"digest":"d","trigger":{"kind":"clock"}}),
            ),
            ("deadline_status", json!({"armId":"a1"})),
            ("deadline_cancel", json!({"armId":"a1"})),
            ("consent_hold", json!({"on":true,"holdTtlMs":1000})),
            ("consent_held", json!({"waitMs":10,"min":1})),
            ("consent_release", json!({"heldId":1,"token":"t"})),
            ("consent_deny", json!({"heldId":1})),
        ];
        assert_eq!(calls.len(), WAVE3_TOOLS.len());
        for (i, (name, args)) in calls.iter().enumerate() {
            let r = s
                .handle_line(&tool_call(10 + i as i64, name, args.clone()))
                .unwrap();
            assert_eq!(r["result"]["isError"], false, "{name}: {r}");
            assert_eq!(seen.borrow()[i]["op"], *name);
        }
    }

    #[test]
    fn mcp_real_engine_deadline_status_refuses_like_jsonl() {
        let mut engine = crate::engine::Engine::new();
        let mut recorder = None;
        let stop = AtomicBool::new(false);
        for (i, name) in ["deadline_status", "deadline_cancel"]
            .into_iter()
            .enumerate()
        {
            let args = json!({"armId":"no-such-arm"});
            let mcp = {
                let mut s = Server::new(|cmd: &Value| step(&mut engine, &mut recorder, &stop, cmd));
                init(&mut s);
                s.handle_line(&tool_call(i as i64 + 1, name, args.clone()))
                    .unwrap()
            };
            assert_eq!(mcp["result"]["isError"], true, "{name}: {mcp}");
            let reply = reply_of(&mcp);
            assert_contract(&reply["error"], "DEADLINE_ARM_NOT_FOUND");
            let mut cmd = args;
            cmd["op"] = json!(name);
            let jsonl = crate::execute_command(&mut engine, &cmd, &stop);
            assert_eq!(jsonl["error"]["code"], reply["error"]["code"], "{name}");
        }
    }
}
