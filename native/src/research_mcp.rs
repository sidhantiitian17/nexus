//! Typed strict MCP face for the swarm research ledger (SWARM-01 / RESEARCH-01).
//!
//! Design:
//! - Reuses `ledger.rs` (canonical scope keys, evidence binding, HMAC hash
//!   chain, exclusive `flock` CAS) and `research.rs` (priority-ordered,
//!   byte-budgeted digest and ready gate) directly — zero duplicated business
//!   logic and zero separate lock files.
//! - Exposed only when the launcher explicitly passes `--research` with `--mcp`.
//!   Write tools require a launcher-fixed `--research-agent <id>`; no tool
//!   schema accepts `agent`, `path`, `grant`, `bundle`, `op`, or `id`.
//! - Every read/digest/status result is strictly bounded by item limits and
//!   byte budgets so an agent cannot pull an unbounded ledger into context.

use crate::coverage::{self, MarkReadRequest, RegisterDocRequest};
use crate::ledger::{self, ClaimError, Ledger, NoteKind};
use crate::research;
use serde_json::{json, Map, Value};
use std::path::Path;

pub const DEFAULT_READ_LIMIT: usize = 50;
pub const MAX_READ_LIMIT: usize = 200;
pub const DEFAULT_READ_BUDGET_BYTES: usize = 16 * 1024;
pub const MAX_READ_BUDGET_BYTES: usize = 256 * 1024;
pub const MIN_BUDGET_BYTES: usize = 256;
pub const DEFAULT_DIGEST_BUDGET_BYTES: usize = 4096;
pub const MAX_DIGEST_BUDGET_BYTES: usize = 64 * 1024;
pub const DEFAULT_STATUS_BUDGET_BYTES: usize = 4096;
pub const MAX_STATUS_BUDGET_BYTES: usize = 64 * 1024;
pub const MAX_ACTIVE_CLAIMS_RETURNED: usize = 32;
pub const DEFAULT_COVERAGE_LIMIT: usize = 20;
pub const MAX_COVERAGE_LIMIT: usize = 100;
pub const DEFAULT_SECTION_LIMIT: usize = 32;

/// Launcher-supplied research MCP configuration.
#[derive(Debug, Clone)]
pub struct ResearchConfig {
    /// Fixed agent identity for write tools. `None` = read-only research mode.
    pub agent: Option<String>,
}

pub(crate) type Prop = (&'static str, &'static str, &'static str);

pub(crate) struct ResearchTool {
    pub name: &'static str,
    pub write: bool,
    pub description: &'static str,
    pub props: &'static [Prop],
    pub required: &'static [&'static str],
}

pub(crate) const RESEARCH_TOOLS: &[ResearchTool] = &[
    ResearchTool {
        name: "nexus_research_claim",
        write: true,
        description: "Atomically claim a canonical URL+question scope with a lease under the \
                      launcher-fixed research agent. Returns claimed:false with holder info on \
                      collision.",
        props: &[
            ("scope", "string", "http(s) URL to claim"),
            ("question", "string", "Optional research question"),
            (
                "leaseSecs",
                "integer",
                "Lease duration in seconds (1..=86400, default 900)",
            ),
        ],
        required: &["scope"],
    },
    ResearchTool {
        name: "nexus_research_release",
        write: true,
        description: "Release a scope claimed by the launcher-fixed research agent.",
        props: &[
            ("scope", "string", "http(s) URL of the claimed scope"),
            ("question", "string", "Optional research question"),
        ],
        required: &["scope"],
    },
    ResearchTool {
        name: "nexus_research_note",
        write: true,
        description: "Append a worker note (FAIL, OBSERVED, or RESULT) under the launcher-fixed \
                      agent. Use nexus_research_fact for FACT notes.",
        props: &[
            ("kind", "string", "FAIL | OBSERVED | RESULT"),
            ("scope", "string", "http(s) URL scope"),
            ("question", "string", "Optional research question"),
            ("text", "string", "Optional note text (max 512 bytes)"),
            (
                "citationUrl",
                "string",
                "Optional citation URL (must be paired with extractHash and bound)",
            ),
            (
                "extractHash",
                "string",
                "Optional 64-hex SHA-256 of a recorded extract",
            ),
        ],
        required: &["kind", "scope"],
    },
    ResearchTool {
        name: "nexus_research_fact",
        write: true,
        description: "Append an evidence-bound FACT note under the launcher-fixed agent. \
                      Requires text plus citationUrl and extractHash matching a recorded extract.",
        props: &[
            ("scope", "string", "http(s) URL scope"),
            ("question", "string", "Optional research question"),
            ("text", "string", "Non-empty fact claim (max 512 bytes)"),
            ("citationUrl", "string", "Public http(s) citation URL"),
            (
                "extractHash",
                "string",
                "64-hex SHA-256 of the recorded extract",
            ),
        ],
        required: &["scope", "text", "citationUrl", "extractHash"],
    },
    ResearchTool {
        name: "nexus_research_corroborate",
        write: true,
        description: "Corroborate another agent's FACT with independent bound evidence (different \
                      agent, different registrable host, different extract hash).",
        props: &[
            ("targetSeq", "integer", "Sequence number of the target FACT"),
            (
                "citationUrl",
                "string",
                "Independent public http(s) citation URL",
            ),
            (
                "extractHash",
                "string",
                "64-hex SHA-256 of the recorded extract",
            ),
            ("text", "string", "Optional note text (max 512 bytes)"),
        ],
        required: &["targetSeq", "citationUrl", "extractHash"],
    },
    ResearchTool {
        name: "nexus_research_dispute",
        write: true,
        description:
            "Dispute a FACT with a mandatory reason (optional paired bound counter-evidence).",
        props: &[
            ("targetSeq", "integer", "Sequence number of the target FACT"),
            ("text", "string", "Non-empty dispute reason (max 512 bytes)"),
            (
                "citationUrl",
                "string",
                "Optional counter-evidence URL (paired with extractHash)",
            ),
            (
                "extractHash",
                "string",
                "Optional 64-hex SHA-256 counter-evidence hash",
            ),
        ],
        required: &["targetSeq", "text"],
    },
    ResearchTool {
        name: "nexus_research_read",
        write: false,
        description: "Read a bounded slice of ledger notes (delta since a seq cursor, or search \
                      by query). Returns lastSeq of the last returned note so paging never skips.",
        props: &[
            (
                "since",
                "integer",
                "Return notes with seq > since (default 0)",
            ),
            (
                "query",
                "string",
                "Optional non-empty case-insensitive search query",
            ),
            (
                "limit",
                "integer",
                "Max notes to return (1..=200, default 50)",
            ),
            (
                "budgetBytes",
                "integer",
                "Serialized result byte cap (256..=262144, default 16384)",
            ),
        ],
        required: &[],
    },
    ResearchTool {
        name: "nexus_research_digest",
        write: false,
        description: "Return the byte-budgeted priority-ordered frontier digest (disputed, \
                      unverified, unconfirmed, corroborated) and ready gate.",
        props: &[(
            "budgetBytes",
            "integer",
            "Serialized digest byte cap (256..=65536, default 4096)",
        )],
        required: &[],
    },
    ResearchTool {
        name: "nexus_research_status",
        write: false,
        description:
            "Return a compact, bounded research readiness and coordination status snapshot \
                      (counts, ready gate, bounded active claims, launcher mode).",
        props: &[(
            "budgetBytes",
            "integer",
            "Serialized status byte cap (256..=65536, default 4096)",
        )],
        required: &[],
    },
    ResearchTool {
        name: "nexus_research_signal_create",
        write: true,
        description:
            "Append a structured research signal (KNOWLEDGE_GAP, CONTRADICTION, MISSING_CITATION, \
                      FOLLOW_UP, MISSING_EVIDENCE, SOURCE_CONFLICT, UNRESOLVED_QUESTION, \
                      STALE_FINDING) with severity LOW|MEDIUM|HIGH|CRITICAL under the pinned \
                      agent. Active duplicates retain their sequence and escalate to the highest reported severity.",
        props: &[
            (
                "kind",
                "string",
                "Signal kind (one of the 8 structured kinds)",
            ),
            ("severity", "string", "LOW | MEDIUM | HIGH | CRITICAL"),
            ("scope", "string", "Public http(s) URL scope"),
            ("question", "string", "Optional research question"),
            ("text", "string", "Non-empty signal summary (max 512 bytes)"),
            (
                "factRefs",
                "array",
                "Optional list of existing FACT note seq numbers (max 8)",
            ),
            (
                "sourceRefs",
                "array",
                "Optional list of public http(s) source URLs (max 8)",
            ),
            (
                "citationUrl",
                "string",
                "Optional evidence citation URL (paired with extractHash and bound)",
            ),
            (
                "extractHash",
                "string",
                "Optional 64-hex SHA-256 of a complete recorded extract",
            ),
        ],
        required: &["kind", "severity", "scope", "text"],
    },
    ResearchTool {
        name: "nexus_research_signal_update",
        write: true,
        description:
            "Append an explicit signal status transition (ACKNOWLEDGED, RESOLVED, EXPIRED). \
                      RESOLVED requires rationale, factRefs and exact citationUrl (max 2048 bytes) and extractHash \
                      from a supporting FACT or independent corroboration. CRITICAL requires a non-creator resolver \
                      and prior independent corroboration without active disputes for each FACT. Checks structural \
                      linkage only. EXPIRED requires a reason and is forbidden for CRITICAL, missing citation or \
                      evidence, and HIGH contradiction or source conflict. Signal closure never clears disputes.",
        props: &[
            ("signalSeq", "integer", "Creation seq of the target signal"),
            ("status", "string", "ACKNOWLEDGED | RESOLVED | EXPIRED"),
            (
                "text",
                "string",
                "Rationale (required for RESOLVED and EXPIRED; max 512 bytes)",
            ),
            (
                "factRefs",
                "array",
                "RESOLVED requires 1-8 original FACT refs, or exact scope including question if none. ACK cannot expand eligibility.",
            ),
            (
                "sourceRefs",
                "array",
                "Optional supporting public http(s) source URLs (max 8)",
            ),
            (
                "citationUrl",
                "string",
                "Evidence citation URL (required for RESOLVED; paired with extractHash)",
            ),
            (
                "extractHash",
                "string",
                "64-hex SHA-256 of a complete recorded extract (required for RESOLVED)",
            ),
        ],
        required: &["signalSeq", "status"],
    },
    ResearchTool {
        name: "nexus_research_signal_list",
        write: false,
        description:
            "List projected structured signals ordered active/critical-first with strict item \
                      and byte-budget caps. Never expires or mutates signals.",
        props: &[
            (
                "status",
                "string",
                "Optional status filter (OPEN|ACKNOWLEDGED|RESOLVED|EXPIRED)",
            ),
            ("kind", "string", "Optional signal kind filter"),
            (
                "severity",
                "string",
                "Optional severity filter (LOW|MEDIUM|HIGH|CRITICAL)",
            ),
            ("factSeq", "integer", "Optional FACT seq filter"),
            (
                "limit",
                "integer",
                "Max signals to return (1..=200, default 50)",
            ),
            (
                "budgetBytes",
                "integer",
                "Serialized result byte cap (256..=65536, default 8192)",
            ),
        ],
        required: &[],
    },
    ResearchTool {
        name: "nexus_research_resolve_dispute",
        write: true,
        description:
            "Explicitly resolve one specific DISPUTE on a bound FACT using independent bound \
                      resolution evidence and an existing independent verified CORROBORATE note. \
                      Preserves the original dispute in immutable audit history.",
        props: &[
            ("targetSeq", "integer", "Seq of the disputed FACT"),
            (
                "disputeSeq",
                "integer",
                "Seq of the specific DISPUTE note being resolved",
            ),
            (
                "corroborationSeq",
                "integer",
                "Seq of the independent verified CORROBORATE note on the FACT",
            ),
            (
                "text",
                "string",
                "Non-empty resolution rationale (max 512 bytes)",
            ),
            (
                "citationUrl",
                "string",
                "Independent public http(s) resolution evidence URL",
            ),
            (
                "extractHash",
                "string",
                "64-hex SHA-256 of the complete recorded resolution extract",
            ),
        ],
        required: &[
            "targetSeq",
            "disputeSeq",
            "corroborationSeq",
            "text",
            "citationUrl",
            "extractHash",
        ],
    },
    ResearchTool {
        name: "nexus_research_dispute_audit",
        write: false,
        description:
            "Return a bounded immutable audit history of disputes and their verified explicit \
                      resolutions (active disputes first).",
        props: &[
            ("targetSeq", "integer", "Optional FACT seq filter"),
            (
                "limit",
                "integer",
                "Max dispute rows to return (1..=200, default 50)",
            ),
            (
                "budgetBytes",
                "integer",
                "Serialized result byte cap (256..=65536, default 8192)",
            ),
        ],
        required: &[],
    },
    ResearchTool {
        name: "nexus_research_doc_add",
        write: true,
        description: "Register or revise a document for coverage tracking under the launcher-fixed \
                      agent. Computes a SHA-256 fingerprint and section IDs without persisting \
                      raw document text. Modifying an existing document requires expectedRevision.",
        props: &[
            (
                "name",
                "string",
                "Document name or logical identifier (max 256 bytes)",
            ),
            (
                "sourceUrl",
                "string",
                "Optional http(s) URL used for stable ID and extract-binding verification",
            ),
            (
                "text",
                "string",
                "Optional transient UTF-8 document text (hashed and discarded, never persisted)",
            ),
            (
                "contentHash",
                "string",
                "Optional 64-hex SHA-256 fingerprint (required with textBytes when text is omitted)",
            ),
            (
                "textBytes",
                "integer",
                "Optional UTF-8 byte length (required with contentHash when text is omitted)",
            ),
            (
                "sections",
                "array",
                "Optional explicit section titles (duplicates rejected)",
            ),
            (
                "required",
                "boolean",
                "Whether this document is required for readiness (default true)",
            ),
            (
                "expectedRevision",
                "integer",
                "CAS revision (0 for new doc; current revision required for updates)",
            ),
        ],
        required: &["name"],
    },
    ResearchTool {
        name: "nexus_research_doc_mark_read",
        write: true,
        description: "Record self-reported reading progress for the launcher-fixed agent against \
                      an explicit document revision (CAS). Unknown section IDs are rejected; \
                      reading progress never marks evidence as verified.",
        props: &[
            ("docId", "string", "Stable document ID (doc_<16-hex>)"),
            (
                "expectedRevision",
                "integer",
                "Current document revision (CAS)",
            ),
            (
                "sectionIds",
                "array",
                "Known section IDs (sec_...) read on this revision",
            ),
            (
                "markAll",
                "boolean",
                "Explicitly mark all sections (or acknowledge 0-section doc) read (default false)",
            ),
        ],
        required: &["docId", "expectedRevision"],
    },
    ResearchTool {
        name: "nexus_research_coverage",
        write: false,
        description: "Return a bounded document coverage snapshot (summary, blockers, per-document \
                      and per-agent reading progress, and separate extract verification status).",
        props: &[
            ("docId", "string", "Optional document ID filter"),
            (
                "requiredOnly",
                "boolean",
                "Return only required documents (default false)",
            ),
            (
                "readerFilter",
                "string",
                "Optional agent ID filter for per-agent reading progress",
            ),
            (
                "limit",
                "integer",
                "Max documents to return (1..=100, default 20)",
            ),
            (
                "sectionLimit",
                "integer",
                "Max sections to return per document (0..=128, default 32)",
            ),
            (
                "budgetBytes",
                "integer",
                "Serialized result byte cap (256..=262144, default 16384)",
            ),
        ],
        required: &[],
    },
    ResearchTool {
        name: "nexus_research_convergence",
        write: false,
        description: "Evaluate all hard research convergence gates (facts, disputes, evidence \
                      binding, corroboration, active claims, required document reading and \
                      verification, critical/evidence/stale/task signals) and return bounded \
                      machine-readable blockers with explanations. No scoring override exists.",
        props: &[
            (
                "limit",
                "integer",
                "Max blockers to return (1..=200, default 50)",
            ),
            (
                "budgetBytes",
                "integer",
                "Serialized result byte cap (256..=65536, default 8192)",
            ),
        ],
        required: &[],
    },
    ResearchTool {
        name: "nexus_research_synthesis",
        write: false,
        description: "Produce a deterministic, bounded, read-only research synthesis in both \
                      structured JSON and safely escaped Markdown covering readiness, verified \
                      findings, evidence, independent corroboration, real citations, disputes, \
                      missing info, coverage, remaining blockers, and follow-ups. Uses \
                      convergence gates directly and never invents citations or promotes \
                      disputed, unconfirmed, or unverified facts.",
        props: &[
            (
                "limit",
                "integer",
                "Max items per synthesis section (1..=200, default 50)",
            ),
            (
                "budgetBytes",
                "integer",
                "Serialized result byte cap (256..=262144, default 16384)",
            ),
        ],
        required: &[],
    },
    ResearchTool {
        name: "nexus_research_iteration_step",
        write: true,
        description: "Explicitly open or complete one iterative research control step with CAS \
                      (expectedIteration), persisted caps (maxIterations, budgetUnits, \
                      maxNoProgress), prior snapshots, carried-forward unresolved questions and \
                      signals, code-derived stagnation detection, and deterministic stops. Never \
                      runs an autonomous loop or browser action.",
        props: &[
            ("action", "string", "open | complete"),
            (
                "expectedIteration",
                "integer",
                "CAS expected iteration count (0 before iter-0001; current iteration for open/complete)",
            ),
            (
                "iterationId",
                "string",
                "Active iteration ID (required for complete, e.g. iter-0001)",
            ),
            (
                "maxIterations",
                "integer",
                "Max iterations cap (1..=100, default 12; initial open only)",
            ),
            (
                "budgetUnits",
                "integer",
                "Persisted research budget units (1..=10000000, default 1000; initial open only)",
            ),
            (
                "maxNoProgress",
                "integer",
                "Consecutive no-progress iterations before stagnation stop (1..=20, default 2; initial open only)",
            ),
            (
                "budgetSpend",
                "integer",
                "Budget units spent by this step (default 0)",
            ),
            (
                "questions",
                "array",
                "Unresolved questions to add and carry forward (max 16 total, open only)",
            ),
            (
                "resolvedQuestions",
                "array",
                "Carried-forward questions closed on complete (requires rationale)",
            ),
            (
                "rationale",
                "string",
                "Optional summary rationale (required when resolving questions; max 512 bytes)",
            ),
        ],
        required: &["action", "expectedIteration"],
    },
    ResearchTool {
        name: "nexus_research_iteration_assign",
        write: true,
        description: "Atomically assign a canonical public http(s) scope/question to the \
                      launcher-fixed research agent in the active iteration. Refuses duplicate \
                      assignments, active ledger claims held by another agent, and over-budget \
                      reservations.",
        props: &[
            ("scope", "string", "Public http(s) URL scope"),
            ("question", "string", "Optional research question"),
            (
                "budgetReserve",
                "integer",
                "Budget units reserved for this assignment (default 0)",
            ),
        ],
        required: &["scope"],
    },
    ResearchTool {
        name: "nexus_research_iteration_cancel",
        write: true,
        description: "Explicitly cancel the iterative research run with a mandatory reason. \
                      Persists CANCELLED state and snapshots carried-forward signals and \
                      questions; refuses further iteration steps or assignments.",
        props: &[
            ("reason", "string", "Non-empty cancellation reason (max 512 bytes)"),
            (
                "expectedIteration",
                "integer",
                "Optional CAS expected iteration count",
            ),
        ],
        required: &["reason"],
    },
    ResearchTool {
        name: "nexus_research_iteration_status",
        write: false,
        description: "Return bounded iterative research control status including active \
                      iteration ID, interruption recovery state, prior snapshot, carried-forward \
                      unresolved signals and questions, active assignments, persisted budget, and \
                      deterministic stop reason.",
        props: &[
            (
                "limit",
                "integer",
                "Max recent iteration history entries (1..=50, default 10)",
            ),
            (
                "budgetBytes",
                "integer",
                "Serialized result byte cap (256..=65536, default 8192)",
            ),
        ],
        required: &[],
    },
];

pub(crate) fn find_tool(name: &str) -> Option<&'static ResearchTool> {
    RESEARCH_TOOLS.iter().find(|t| t.name == name)
}

pub(crate) fn visible_tools(cfg: &ResearchConfig) -> impl Iterator<Item = &'static ResearchTool> {
    let can_write = cfg.agent.is_some();
    RESEARCH_TOOLS.iter().filter(move |t| !t.write || can_write)
}

pub(crate) fn tool_json(t: &ResearchTool) -> Value {
    let mut props = Map::new();
    for (name, ty, desc) in t.props {
        let mut p = Map::new();
        p.insert("type".into(), json!(ty));
        p.insert("description".into(), json!(desc));
        if *ty == "array" {
            let item_ty = if *name == "factRefs" {
                "integer"
            } else {
                "string"
            };
            p.insert("items".into(), json!({"type": item_ty}));
        }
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

// ---------------------------------------------------------------------------
// Shared business logic (called by BOTH `run_ledger_mode` and MCP dispatch)
// ---------------------------------------------------------------------------

pub(crate) type OpErr = (String, &'static str);

fn resolve_scope(scope_url: &str, question: Option<&str>) -> Result<String, OpErr> {
    ledger::scope_key(scope_url, question).map_err(|code| (code, "scope must be an http(s) URL"))
}

pub(crate) fn claim(
    path: &Path,
    agent: &str,
    scope_url: &str,
    question: Option<&str>,
    lease_secs: u64,
    now: u64,
) -> Result<Value, OpErr> {
    let scope = resolve_scope(scope_url, question)?;
    ledger::with_locked_ledger(path, |l| match l.claim(agent, &scope, lease_secs, now) {
        Ok(note) => Ok((
            json!({
                "claimed": true,
                "scope": scope,
                "holder": agent,
                "leaseExpiry": note.lease_expiry,
                "seq": note.seq
            }),
            Some(note),
        )),
        Err(ClaimError::Conflict(conflict)) => Ok((
            json!({
                "claimed": false,
                "scope": scope,
                "holder": conflict.holder,
                "leaseExpiry": conflict.lease_expiry
            }),
            None,
        )),
        Err(ClaimError::Invalid(code)) => Err(code),
    })
    .map_err(|code| match code.as_str() {
        "LEDGER_INVALID" => (code, "Invalid agent id or lease duration (1..=86400)"),
        _ => (code, "Ledger unreadable; refusing to reset it"),
    })
}

pub(crate) fn release(
    path: &Path,
    agent: &str,
    scope_url: &str,
    question: Option<&str>,
    now: u64,
) -> Result<Value, OpErr> {
    let scope = resolve_scope(scope_url, question)?;
    let seq = ledger::with_locked_ledger(path, |l| {
        let note = l.release(agent, &scope, now)?;
        Ok((note.seq, Some(note)))
    })
    .map_err(|code| (code, "Only the claim holder can release"))?;
    Ok(json!({"released": true, "scope": scope, "seq": seq}))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn note(
    path: &Path,
    agent: &str,
    kind_raw: &str,
    scope_url: &str,
    question: Option<&str>,
    text: Option<&str>,
    citation_url: Option<&str>,
    extract_hash: Option<&str>,
    now: u64,
) -> Result<Value, OpErr> {
    let kind = NoteKind::parse(kind_raw).map_err(|code| {
        (
            code,
            "kind must be FACT|FAIL|OBSERVED|RESULT (CORROBORATE/DISPUTE have their own commands)",
        )
    })?;
    let scope = resolve_scope(scope_url, question)?;
    let note = ledger::with_locked_ledger(path, |l| {
        let note = l.note(kind, agent, &scope, text, citation_url, extract_hash, now)?;
        Ok((note.clone(), Some(note)))
    })
    .map_err(|code| {
        (
            code,
            "FACT needs --citation <url> and --hash <sha256> of an extract Nexus recorded (run extract first; LEDGER_EVIDENCE_UNBOUND means no recorded extract matches)",
        )
    })?;
    Ok(json!({"note": note}))
}

pub(crate) fn corroborate(
    path: &Path,
    agent: &str,
    target_seq: u64,
    citation_url: Option<&str>,
    extract_hash: Option<&str>,
    text: Option<&str>,
    now: u64,
) -> Result<Value, OpErr> {
    let note = ledger::with_locked_ledger(path, |l| {
        let note = l.corroborate(agent, target_seq, citation_url, extract_hash, text, now)?;
        Ok((note.clone(), Some(note)))
    })
    .map_err(|code| {
        (
            code,
            "Corroboration needs a different agent + independent-host evidence; dispute needs a reason",
        )
    })?;
    Ok(json!({"note": note}))
}

pub(crate) fn dispute(
    path: &Path,
    agent: &str,
    target_seq: u64,
    text: Option<&str>,
    citation_url: Option<&str>,
    extract_hash: Option<&str>,
    now: u64,
) -> Result<Value, OpErr> {
    let note = ledger::with_locked_ledger(path, |l| {
        let note = l.dispute(agent, target_seq, text, citation_url, extract_hash, now)?;
        Ok((note.clone(), Some(note)))
    })
    .map_err(|code| {
        (
            code,
            "Corroboration needs a different agent + independent-host evidence; dispute needs a reason",
        )
    })?;
    Ok(json!({"note": note}))
}

pub(crate) fn digest_json(path: &Path, budget_bytes: usize, now: u64) -> Result<Value, OpErr> {
    let l = ledger::load_ledger(path)
        .map_err(|code| (code, "Ledger unreadable; refusing to reset it"))?;
    let digest = research::digest(&l, now, budget_bytes);
    serde_json::to_value(digest)
        .map_err(|_| ("INTERNAL_ERROR".to_string(), "Failed to serialize digest"))
}

fn serialized_len(val: &Value) -> usize {
    serde_json::to_string(val).map_or(usize::MAX, |s| s.len())
}

fn bounded_active_claims(l: &Ledger, now: u64, max_items: usize) -> (Vec<Value>, usize, bool) {
    let all = l.active_claims(now);
    let total = all.len();
    let mut out = Vec::with_capacity(total.min(max_items));
    for (scope, holder, expiry) in all.into_iter().take(max_items) {
        out.push(json!({
            "scope": scope,
            "holder": holder,
            "leaseExpiry": expiry
        }));
    }
    let omitted = total - out.len();
    (out, omitted, omitted > 0)
}

pub(crate) fn read(
    path: &Path,
    since: u64,
    query: Option<&str>,
    limit: usize,
    budget_bytes: usize,
    now: u64,
) -> Result<Value, OpErr> {
    if let Some(q) = query {
        if q.trim().is_empty() {
            return Err(("LEDGER_INVALID".to_string(), "query must be non-empty"));
        }
    }
    let notes = ledger::load_notes(path)
        .map_err(|code| (code, "Ledger unreadable; refusing to reset it"))?;
    let l = Ledger::from_notes(notes);
    let head = l.head_seq();
    let matched = match query {
        Some(q) => l.search(q),
        None => l.delta(since),
    };
    let total = matched.len();
    let (mut active_claims, mut claims_omitted, mut claims_truncated) =
        bounded_active_claims(&l, now, MAX_ACTIVE_CLAIMS_RETURNED);

    // Build payload starting empty, then admit activeClaims and notes up to budgetBytes.
    let mut out_notes: Vec<Value> = Vec::new();
    let build = |notes: &[Value],
                 claims: &[Value],
                 claims_omitted: usize,
                 claims_truncated: bool|
     -> Value {
        let returned = notes.len();
        let omitted = total.saturating_sub(returned);
        let last_seq = notes
            .last()
            .and_then(|n| n.get("seq").and_then(Value::as_u64))
            .unwrap_or_else(|| since.min(head));
        json!({
            "count": total,
            "returned": returned,
            "omitted": omitted,
            "truncated": omitted > 0,
            "lastSeq": last_seq,
            "notes": notes,
            "activeClaims": claims,
            "claimsOmitted": claims_omitted,
            "claimsTruncated": claims_truncated
        })
    };

    // Fit active claims first (trimmed if budget is tight), leaving room for notes.
    while !active_claims.is_empty()
        && serialized_len(&build(
            &[],
            &active_claims,
            claims_omitted,
            claims_truncated,
        )) > budget_bytes
    {
        active_claims.pop();
        claims_omitted += 1;
        claims_truncated = true;
    }

    for note in matched.into_iter().take(limit) {
        let val = serde_json::to_value(note)
            .map_err(|_| ("INTERNAL_ERROR".to_string(), "Failed to serialize note"))?;
        out_notes.push(val);
        if serialized_len(&build(
            &out_notes,
            &active_claims,
            claims_omitted,
            claims_truncated,
        )) > budget_bytes
        {
            out_notes.pop();
            break;
        }
    }

    Ok(build(
        &out_notes,
        &active_claims,
        claims_omitted,
        claims_truncated,
    ))
}

pub(crate) fn status(
    path: &Path,
    agent: Option<&str>,
    budget_bytes: usize,
    now: u64,
) -> Result<Value, OpErr> {
    let l = ledger::load_ledger(path)
        .map_err(|code| (code, "Ledger unreadable; refusing to reset it"))?;
    let (facts, _) = research::evaluate_facts(&l, now);
    let decision = crate::convergence::evaluate_from_facts(&l, &facts);
    let mut conv = crate::convergence::digest_summary(&decision);
    let head_seq = l.head_seq();
    let note_count = l.notes().len();
    let (mut active_claims, mut claims_omitted, mut claims_truncated) =
        bounded_active_claims(&l, now, MAX_ACTIVE_CLAIMS_RETURNED);

    let build = |claims: &[Value],
                 claims_omitted: usize,
                 claims_truncated: bool,
                 conv_opt: &Option<crate::convergence::DigestConvergence>|
     -> Value {
        let mut obj = json!({
            "ready": decision.converged,
            "facts": facts.facts,
            "corroborated": facts.corroborated,
            "disputed": facts.disputed,
            "unverified": facts.unverified,
            "unconfirmed": facts.unconfirmed,
            "evidenceRegistryCorrupt": facts.evidence_registry_corrupt,
            "fails": facts.fails,
            "noteCount": note_count,
            "headSeq": head_seq,
            "activeClaimCount": facts.active_claims,
            "activeClaims": claims,
            "claimsOmitted": claims_omitted,
            "claimsTruncated": claims_truncated,
            "readOnly": agent.is_none(),
            "researchAgent": agent
        });
        if let Some(c) = conv_opt {
            obj["convergence"] = serde_json::to_value(c).unwrap_or(Value::Null);
        }
        obj
    };

    if let Some(ref mut c) = conv {
        let total_blockers = c.blocker_count;
        while !c.blockers.is_empty()
            && serialized_len(&build(
                &active_claims,
                claims_omitted,
                claims_truncated,
                &Some(c.clone()),
            )) > budget_bytes
        {
            c.blockers.pop();
            c.blockers_omitted = total_blockers.saturating_sub(c.blockers.len());
            c.truncated = c.blockers_omitted > 0;
        }
    }

    while !active_claims.is_empty()
        && serialized_len(&build(
            &active_claims,
            claims_omitted,
            claims_truncated,
            &conv,
        )) > budget_bytes
    {
        active_claims.pop();
        claims_omitted += 1;
        claims_truncated = true;
    }

    if conv.is_some()
        && serialized_len(&build(
            &active_claims,
            claims_omitted,
            claims_truncated,
            &conv,
        )) > budget_bytes
    {
        conv = None;
    }

    Ok(build(
        &active_claims,
        claims_omitted,
        claims_truncated,
        &conv,
    ))
}

pub(crate) fn convergence_json(
    path: &Path,
    limit: usize,
    budget_bytes: usize,
    now: u64,
) -> Result<Value, OpErr> {
    let l = ledger::load_ledger(path)
        .map_err(|code| (code, "Ledger unreadable; refusing to reset it"))?;
    let decision = crate::convergence::evaluate(&l, now);
    Ok(crate::convergence::bounded_report(
        &decision,
        limit,
        budget_bytes,
    ))
}

pub(crate) fn synthesis_json(
    path: &Path,
    limit: usize,
    budget_bytes: usize,
    now: u64,
) -> Result<Value, OpErr> {
    let l = ledger::load_ledger(path)
        .map_err(|code| (code, "Ledger unreadable; refusing to reset it"))?;
    let data = crate::synthesis::project(&l, now);
    Ok(crate::synthesis::bounded_report(&data, limit, budget_bytes))
}

fn coverage_err_msg(code: &str) -> &'static str {
    match code {
        "COVERAGE_REVISION_CONFLICT" => {
            "Document revision conflict (supply matching expectedRevision)"
        }
        "COVERAGE_UNKNOWN_SECTION" => "Unknown section ID for current document revision",
        "COVERAGE_DUPLICATE_SECTION" => "Duplicate section identifier in sections list",
        "COVERAGE_DOC_NOT_FOUND" => "Document ID not found in ledger",
        "COVERAGE_INVALID" => "Invalid document coverage argument",
        "LEDGER_INVALID" => "Invalid agent id or ledger argument",
        _ => "Ledger unreadable; refusing to reset it",
    }
}

pub(crate) fn doc_add(
    path: &Path,
    agent: &str,
    req: RegisterDocRequest<'_>,
    now: u64,
) -> Result<Value, OpErr> {
    let out = ledger::with_locked_ledger(path, |l| {
        let (note, outcome) = coverage::apply_register(l, agent, req, now)?;
        Ok((outcome, note))
    })
    .map_err(|code| {
        let msg = coverage_err_msg(&code);
        (code, msg)
    })?;
    serde_json::to_value(out).map_err(|_| ("INTERNAL_ERROR".to_string(), "Failed to serialize"))
}

pub(crate) fn doc_mark_read(
    path: &Path,
    agent: &str,
    req: MarkReadRequest<'_>,
    now: u64,
) -> Result<Value, OpErr> {
    let out = ledger::with_locked_ledger(path, |l| {
        let (note, outcome) = coverage::apply_mark_read(l, agent, req, now)?;
        Ok((outcome, Some(note)))
    })
    .map_err(|code| {
        let msg = coverage_err_msg(&code);
        (code, msg)
    })?;
    serde_json::to_value(out).map_err(|_| ("INTERNAL_ERROR".to_string(), "Failed to serialize"))
}

pub(crate) fn coverage_snapshot(
    path: &Path,
    doc_id: Option<&str>,
    reader_filter: Option<&str>,
    required_only: bool,
    limit: usize,
    section_limit: usize,
    budget_bytes: usize,
) -> Result<Value, OpErr> {
    let l = ledger::load_ledger(path)
        .map_err(|code| (code, "Ledger unreadable; refusing to reset it"))?;
    let state = coverage::compute_coverage(&l);
    Ok(coverage::bounded_snapshot(
        &state,
        doc_id,
        reader_filter,
        required_only,
        limit,
        section_limit,
        budget_bytes,
    ))
}

// ---------------------------------------------------------------------------
// Strict MCP dispatch
// ---------------------------------------------------------------------------

fn opt_bool(args: &Map<String, Value>, key: &str, default: bool) -> Result<bool, OpErr> {
    match args.get(key) {
        None => Ok(default),
        Some(v) => v
            .as_bool()
            .ok_or_else(|| ("COVERAGE_INVALID".to_string(), "Boolean argument invalid")),
    }
}

fn opt_string_vec(args: &Map<String, Value>, key: &str) -> Result<Option<Vec<String>>, OpErr> {
    match args.get(key) {
        None => Ok(None),
        Some(v) => {
            let arr = v.as_array().ok_or_else(|| {
                (
                    "COVERAGE_INVALID".to_string(),
                    "Array argument must contain strings",
                )
            })?;
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item.as_str().ok_or_else(|| {
                    (
                        "COVERAGE_INVALID".to_string(),
                        "Array argument must contain only strings",
                    )
                })?;
                out.push(s.to_string());
            }
            Ok(Some(out))
        }
    }
}

fn opt_u64_opt(args: &Map<String, Value>, key: &str) -> Result<Option<u64>, OpErr> {
    match args.get(key) {
        None => Ok(None),
        Some(v) => v.as_u64().map(Some).ok_or_else(|| {
            (
                "LEDGER_INVALID".to_string(),
                "Integer argument must be non-negative",
            )
        }),
    }
}

fn opt_usize_opt(args: &Map<String, Value>, key: &str) -> Result<Option<usize>, OpErr> {
    match opt_u64_opt(args, key)? {
        None => Ok(None),
        Some(raw) => usize::try_from(raw).map(Some).map_err(|_| {
            (
                "COVERAGE_INVALID".to_string(),
                "Numeric argument out of range",
            )
        }),
    }
}

fn opt_u64(args: &Map<String, Value>, key: &str, default: u64) -> Result<u64, OpErr> {
    match args.get(key) {
        None => Ok(default),
        Some(v) => v.as_u64().ok_or_else(|| {
            (
                "LEDGER_INVALID".to_string(),
                "Integer argument must be non-negative",
            )
        }),
    }
}

fn opt_bounded_usize(
    args: &Map<String, Value>,
    key: &str,
    default: usize,
    min: usize,
    max: usize,
) -> Result<usize, OpErr> {
    let raw = opt_u64(args, key, default as u64)?;
    let val = usize::try_from(raw).map_err(|_| {
        (
            "LEDGER_INVALID".to_string(),
            "Numeric argument out of range",
        )
    })?;
    if val < min || val > max {
        return Err((
            "LEDGER_INVALID".to_string(),
            "Numeric argument out of range",
        ));
    }
    Ok(val)
}

fn req_str<'a>(args: &'a Map<String, Value>, key: &str) -> Result<&'a str, OpErr> {
    args.get(key).and_then(Value::as_str).ok_or_else(|| {
        (
            "LEDGER_INVALID".to_string(),
            "Missing required string argument",
        )
    })
}

fn opt_str<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

fn opt_u64_array(args: &Map<String, Value>, key: &str) -> Result<Vec<u64>, OpErr> {
    let Some(val) = args.get(key) else {
        return Ok(Vec::new());
    };
    let arr = val.as_array().ok_or_else(|| {
        (
            "SIGNAL_INVALID".to_string(),
            "factRefs must be an array of integers",
        )
    })?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let seq = item.as_u64().ok_or_else(|| {
            (
                "SIGNAL_INVALID".to_string(),
                "Every factRef must be a non-negative integer",
            )
        })?;
        out.push(seq);
    }
    Ok(out)
}

fn opt_str_array(args: &Map<String, Value>, key: &str) -> Result<Vec<String>, OpErr> {
    let Some(val) = args.get(key) else {
        return Ok(Vec::new());
    };
    let arr = val.as_array().ok_or_else(|| {
        (
            "SIGNAL_INVALID".to_string(),
            "sourceRefs must be an array of strings",
        )
    })?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().ok_or_else(|| {
            (
                "SIGNAL_INVALID".to_string(),
                "Every sourceRef must be a string",
            )
        })?;
        out.push(s.to_string());
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_dispute(
    path: &Path,
    agent: &str,
    target_seq: u64,
    dispute_seq: u64,
    corroboration_seq: u64,
    text: Option<&str>,
    citation_url: Option<&str>,
    extract_hash: Option<&str>,
    now: u64,
) -> Result<Value, OpErr> {
    let note = ledger::with_locked_ledger(path, |l| {
        let note = l.resolve_dispute(
            agent,
            target_seq,
            dispute_seq,
            corroboration_seq,
            text,
            citation_url,
            extract_hash,
            now,
        )?;
        Ok((note.clone(), Some(note)))
    })
    .map_err(|code| {
        (
            code,
            "Dispute resolution needs an independent resolver, bound independent evidence, and a valid independent corroboration",
        )
    })?;
    Ok(json!({"note": note}))
}

/// Execute a validated `nexus_research_*` tool call. Returns a JSONL-shaped
/// envelope matching every other tool in `mcp.rs`.
pub(crate) fn dispatch(
    cfg: &ResearchConfig,
    tool: &ResearchTool,
    args: &Map<String, Value>,
    call_id: &str,
) -> Value {
    let path = ledger::ledger_path();
    let now = crate::schedule::now_unix();
    let res = dispatch_at(cfg, tool, args, &path, now);
    match res {
        Ok(result) => json!({
            "ok": true,
            "id": call_id,
            "op": tool.name,
            "result": result,
            "modelCalls": 0
        }),
        Err((code, msg)) => crate::make_error_response(
            Some(Value::String(call_id.to_string())),
            Some(tool.name),
            &code,
            msg,
            None,
        ),
    }
}

fn dispatch_at(
    cfg: &ResearchConfig,
    tool: &ResearchTool,
    args: &Map<String, Value>,
    path: &Path,
    now: u64,
) -> Result<Value, OpErr> {
    if tool.write && cfg.agent.is_none() {
        return Err((
            "RESEARCH_AGENT_REQUIRED".to_string(),
            "Research write tools require --research-agent <id> at launch",
        ));
    }
    let agent = cfg.agent.as_deref().unwrap_or("");
    match tool.name {
        "nexus_research_claim" => {
            let scope = req_str(args, "scope")?;
            let question = opt_str(args, "question");
            let lease_secs = opt_u64(args, "leaseSecs", ledger::DEFAULT_LEASE_SECS)?;
            claim(path, agent, scope, question, lease_secs, now)
        }
        "nexus_research_release" => {
            let scope = req_str(args, "scope")?;
            let question = opt_str(args, "question");
            release(path, agent, scope, question, now)
        }
        "nexus_research_note" => {
            let kind_raw = req_str(args, "kind")?;
            if !matches!(
                kind_raw.to_ascii_uppercase().as_str(),
                "FAIL" | "OBSERVED" | "RESULT"
            ) {
                return Err((
                    "LEDGER_INVALID".to_string(),
                    "kind must be FAIL|OBSERVED|RESULT (use nexus_research_fact for FACT)",
                ));
            }
            note(
                path,
                agent,
                kind_raw,
                req_str(args, "scope")?,
                opt_str(args, "question"),
                opt_str(args, "text"),
                opt_str(args, "citationUrl"),
                opt_str(args, "extractHash"),
                now,
            )
        }
        "nexus_research_fact" => note(
            path,
            agent,
            "FACT",
            req_str(args, "scope")?,
            opt_str(args, "question"),
            Some(req_str(args, "text")?),
            Some(req_str(args, "citationUrl")?),
            Some(req_str(args, "extractHash")?),
            now,
        ),
        "nexus_research_corroborate" => corroborate(
            path,
            agent,
            opt_u64(args, "targetSeq", 0)?,
            Some(req_str(args, "citationUrl")?),
            Some(req_str(args, "extractHash")?),
            opt_str(args, "text"),
            now,
        ),
        "nexus_research_dispute" => dispute(
            path,
            agent,
            opt_u64(args, "targetSeq", 0)?,
            Some(req_str(args, "text")?),
            opt_str(args, "citationUrl"),
            opt_str(args, "extractHash"),
            now,
        ),
        "nexus_research_read" => {
            let since = opt_u64(args, "since", 0)?;
            let query = opt_str(args, "query");
            let limit = opt_bounded_usize(args, "limit", DEFAULT_READ_LIMIT, 1, MAX_READ_LIMIT)?;
            let budget = opt_bounded_usize(
                args,
                "budgetBytes",
                DEFAULT_READ_BUDGET_BYTES,
                MIN_BUDGET_BYTES,
                MAX_READ_BUDGET_BYTES,
            )?;
            read(path, since, query, limit, budget, now)
        }
        "nexus_research_digest" => {
            let budget = opt_bounded_usize(
                args,
                "budgetBytes",
                DEFAULT_DIGEST_BUDGET_BYTES,
                MIN_BUDGET_BYTES,
                MAX_DIGEST_BUDGET_BYTES,
            )?;
            digest_json(path, budget, now)
        }
        "nexus_research_status" => {
            let budget = opt_bounded_usize(
                args,
                "budgetBytes",
                DEFAULT_STATUS_BUDGET_BYTES,
                MIN_BUDGET_BYTES,
                MAX_STATUS_BUDGET_BYTES,
            )?;
            status(path, cfg.agent.as_deref(), budget, now)
        }
        "nexus_research_signal_create" => {
            let fact_refs = opt_u64_array(args, "factRefs")?;
            let source_refs = opt_str_array(args, "sourceRefs")?;
            crate::signals::create(
                path,
                agent,
                req_str(args, "kind")?,
                req_str(args, "severity")?,
                req_str(args, "scope")?,
                opt_str(args, "question"),
                req_str(args, "text")?,
                &fact_refs,
                &source_refs,
                opt_str(args, "citationUrl"),
                opt_str(args, "extractHash"),
                now,
            )
        }
        "nexus_research_signal_update" => {
            let fact_refs = opt_u64_array(args, "factRefs")?;
            let source_refs = opt_str_array(args, "sourceRefs")?;
            crate::signals::update(
                path,
                agent,
                opt_u64(args, "signalSeq", 0)?,
                req_str(args, "status")?,
                opt_str(args, "text"),
                &fact_refs,
                &source_refs,
                opt_str(args, "citationUrl"),
                opt_str(args, "extractHash"),
                now,
            )
        }
        "nexus_research_signal_list" => {
            let fact_seq = match args.get("factSeq") {
                None => None,
                Some(v) => Some(v.as_u64().ok_or_else(|| {
                    (
                        "LEDGER_INVALID".to_string(),
                        "Integer argument must be non-negative",
                    )
                })?),
            };
            let limit = opt_bounded_usize(
                args,
                "limit",
                crate::signals::DEFAULT_LIST_LIMIT,
                1,
                crate::signals::MAX_LIST_LIMIT,
            )?;
            let budget = opt_bounded_usize(
                args,
                "budgetBytes",
                crate::signals::DEFAULT_LIST_BUDGET_BYTES,
                MIN_BUDGET_BYTES,
                crate::signals::MAX_LIST_BUDGET_BYTES,
            )?;
            crate::signals::list(
                path,
                opt_str(args, "status"),
                opt_str(args, "kind"),
                opt_str(args, "severity"),
                fact_seq,
                limit,
                budget,
            )
        }
        "nexus_research_resolve_dispute" => resolve_dispute(
            path,
            agent,
            opt_u64(args, "targetSeq", 0)?,
            opt_u64(args, "disputeSeq", 0)?,
            opt_u64(args, "corroborationSeq", 0)?,
            Some(req_str(args, "text")?),
            Some(req_str(args, "citationUrl")?),
            Some(req_str(args, "extractHash")?),
            now,
        ),
        "nexus_research_dispute_audit" => {
            let target_seq = match args.get("targetSeq") {
                None => None,
                Some(v) => Some(v.as_u64().ok_or_else(|| {
                    (
                        "LEDGER_INVALID".to_string(),
                        "Integer argument must be non-negative",
                    )
                })?),
            };
            let limit = opt_bounded_usize(
                args,
                "limit",
                crate::signals::DEFAULT_LIST_LIMIT,
                1,
                crate::signals::MAX_LIST_LIMIT,
            )?;
            let budget = opt_bounded_usize(
                args,
                "budgetBytes",
                crate::signals::DEFAULT_AUDIT_BUDGET_BYTES,
                MIN_BUDGET_BYTES,
                crate::signals::MAX_AUDIT_BUDGET_BYTES,
            )?;
            crate::signals::dispute_audit(path, target_seq, limit, budget)
        }
        "nexus_research_doc_add" => {
            let sections = opt_string_vec(args, "sections")?;
            let required = opt_bool(args, "required", true)?;
            let expected_revision = opt_u64_opt(args, "expectedRevision")?;
            let text_bytes = opt_usize_opt(args, "textBytes")?;
            doc_add(
                path,
                agent,
                RegisterDocRequest {
                    name: req_str(args, "name")?,
                    source_url: opt_str(args, "sourceUrl"),
                    text: opt_str(args, "text"),
                    content_hash: opt_str(args, "contentHash"),
                    text_bytes,
                    sections: sections.as_deref(),
                    required,
                    expected_revision,
                },
                now,
            )
        }
        "nexus_research_doc_mark_read" => {
            let section_ids = opt_string_vec(args, "sectionIds")?;
            let mark_all = opt_bool(args, "markAll", false)?;
            let expected_revision = opt_u64_opt(args, "expectedRevision")?.ok_or_else(|| {
                (
                    "COVERAGE_INVALID".to_string(),
                    "expectedRevision is required",
                )
            })?;
            doc_mark_read(
                path,
                agent,
                MarkReadRequest {
                    doc_id: req_str(args, "docId")?,
                    expected_revision,
                    section_ids: section_ids.as_deref(),
                    mark_all,
                },
                now,
            )
        }
        "nexus_research_coverage" => {
            let required_only = opt_bool(args, "requiredOnly", false)?;
            let limit =
                opt_bounded_usize(args, "limit", DEFAULT_COVERAGE_LIMIT, 1, MAX_COVERAGE_LIMIT)?;
            let section_limit = opt_bounded_usize(
                args,
                "sectionLimit",
                DEFAULT_SECTION_LIMIT,
                0,
                coverage::MAX_SECTIONS_PER_DOC,
            )?;
            let budget = opt_bounded_usize(
                args,
                "budgetBytes",
                DEFAULT_READ_BUDGET_BYTES,
                MIN_BUDGET_BYTES,
                MAX_READ_BUDGET_BYTES,
            )?;
            coverage_snapshot(
                path,
                opt_str(args, "docId"),
                opt_str(args, "readerFilter"),
                required_only,
                limit,
                section_limit,
                budget,
            )
        }
        "nexus_research_convergence" => {
            let limit = opt_bounded_usize(
                args,
                "limit",
                crate::convergence::DEFAULT_LIMIT,
                1,
                crate::convergence::MAX_LIMIT,
            )?;
            let budget = opt_bounded_usize(
                args,
                "budgetBytes",
                crate::convergence::DEFAULT_BUDGET_BYTES,
                MIN_BUDGET_BYTES,
                crate::convergence::MAX_BUDGET_BYTES,
            )?;
            convergence_json(path, limit, budget, now)
        }
        "nexus_research_synthesis" => {
            let limit = opt_bounded_usize(
                args,
                "limit",
                crate::synthesis::DEFAULT_LIMIT,
                1,
                crate::synthesis::MAX_LIMIT,
            )?;
            let budget = opt_bounded_usize(
                args,
                "budgetBytes",
                crate::synthesis::DEFAULT_BUDGET_BYTES,
                MIN_BUDGET_BYTES,
                crate::synthesis::MAX_BUDGET_BYTES,
            )?;
            synthesis_json(path, limit, budget, now)
        }
        "nexus_research_iteration_step" => {
            let stop = std::sync::atomic::AtomicBool::new(false);
            let questions = opt_string_vec(args, "questions")?.unwrap_or_default();
            let resolved_questions = opt_string_vec(args, "resolvedQuestions")?.unwrap_or_default();
            let expected_iteration = opt_u64_opt(args, "expectedIteration")?.ok_or_else(|| {
                (
                    "ITERATION_INVALID".to_string(),
                    "expectedIteration is required",
                )
            })?;
            crate::iterations::step(
                path,
                agent,
                crate::iterations::StepRequest {
                    action: req_str(args, "action")?,
                    expected_iteration,
                    iteration_id: opt_str(args, "iterationId"),
                    max_iterations: opt_u64_opt(args, "maxIterations")?,
                    budget_units: opt_u64_opt(args, "budgetUnits")?,
                    max_no_progress: opt_u64_opt(args, "maxNoProgress")?,
                    budget_spend: opt_u64(args, "budgetSpend", 0)?,
                    questions: &questions,
                    resolved_questions: &resolved_questions,
                    rationale: opt_str(args, "rationale"),
                },
                now,
                &stop,
            )
        }
        "nexus_research_iteration_assign" => {
            let stop = std::sync::atomic::AtomicBool::new(false);
            crate::iterations::assign(
                path,
                agent,
                req_str(args, "scope")?,
                opt_str(args, "question"),
                opt_u64(args, "budgetReserve", 0)?,
                now,
                &stop,
            )
        }
        "nexus_research_iteration_cancel" => crate::iterations::cancel(
            path,
            agent,
            opt_u64_opt(args, "expectedIteration")?,
            req_str(args, "reason")?,
            now,
        ),
        "nexus_research_iteration_status" => {
            let limit = opt_bounded_usize(
                args,
                "limit",
                crate::iterations::DEFAULT_STATUS_LIMIT,
                1,
                crate::iterations::MAX_STATUS_LIMIT,
            )?;
            let budget = opt_bounded_usize(
                args,
                "budgetBytes",
                crate::iterations::DEFAULT_STATUS_BUDGET_BYTES,
                MIN_BUDGET_BYTES,
                crate::iterations::MAX_STATUS_BUDGET_BYTES,
            )?;
            crate::iterations::status(path, limit, budget, now)
        }
        _ => Err(("UNSUPPORTED_OP".to_string(), "Unknown tool")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schemas_never_expose_path_grant_or_agent() {
        assert_eq!(RESEARCH_TOOLS.len(), 23);
        for t in RESEARCH_TOOLS {
            let j = tool_json(t);
            let schema = &j["inputSchema"];
            assert_eq!(schema["type"], "object");
            assert_eq!(schema["additionalProperties"], false);
            let props = schema["properties"].as_object().unwrap();
            for bad in [
                "path",
                "ledgerPath",
                "grant",
                "bundle",
                "op",
                "id",
                "agent",
                "score",
                "override",
                "ignoreSignals",
                "allowPartial",
            ] {
                assert!(!props.contains_key(bad), "{} exposes {bad}", t.name);
            }
        }
    }

    #[test]
    fn bounded_read_pages_and_respects_byte_cap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.jsonl");
        for i in 0..10 {
            note(
                &path,
                "worker-1",
                "OBSERVED",
                &format!("https://s-{i}.example/p"),
                None,
                Some(&"x".repeat(120)),
                None,
                None,
                100 + i,
            )
            .unwrap();
        }
        let r = read(&path, 0, None, 200, 600, 200).unwrap();
        let len = serialized_len(&r);
        assert!(len <= 600, "got {len} bytes");
        assert!(r["truncated"].as_bool().unwrap());
        assert_eq!(
            r["returned"].as_u64().unwrap() + r["omitted"].as_u64().unwrap(),
            10
        );
        let cursor = r["lastSeq"].as_u64().unwrap();
        assert_eq!(cursor, r["returned"].as_u64().unwrap());
    }

    #[test]
    fn status_and_read_only_refuse_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.jsonl");
        let ro = ResearchConfig { agent: None };
        let claim_tool = find_tool("nexus_research_claim").unwrap();
        let err = dispatch_at(
            &ro,
            claim_tool,
            json!({"scope": "https://a.example/"}).as_object().unwrap(),
            &path,
            100,
        )
        .unwrap_err();
        assert_eq!(err.0, "RESEARCH_AGENT_REQUIRED");
        let st = status(&path, None, 4096, 100).unwrap();
        assert_eq!(st["ready"], false);
        assert_eq!(st["readOnly"], true);
        assert_eq!(st["researchAgent"], Value::Null);
    }

    #[test]
    fn bound_fact_and_corroboration_via_dispatch_at() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.jsonl");
        let reg = ledger::registry_path_for(&path);
        let h1 =
            ledger::record_extract(&reg, "https://a.example/x", "fact one", false, 10).unwrap();
        let h2 =
            ledger::record_extract(&reg, "https://b.example/y", "fact two", false, 11).unwrap();
        let cfg_a = ResearchConfig {
            agent: Some("alpha".into()),
        };
        let cfg_b = ResearchConfig {
            agent: Some("beta".into()),
        };
        let fact_tool = find_tool("nexus_research_fact").unwrap();
        let f = dispatch_at(
            &cfg_a,
            fact_tool,
            json!({
                "scope": "https://a.example/x",
                "text": "water boils at 100C",
                "citationUrl": "https://a.example/x",
                "extractHash": h1
            })
            .as_object()
            .unwrap(),
            &path,
            20,
        )
        .unwrap();
        let seq = f["note"]["seq"].as_u64().unwrap();
        let corr_tool = find_tool("nexus_research_corroborate").unwrap();
        let err = dispatch_at(
            &cfg_a,
            corr_tool,
            json!({
                "targetSeq": seq,
                "citationUrl": "https://b.example/y",
                "extractHash": h2
            })
            .as_object()
            .unwrap(),
            &path,
            21,
        )
        .unwrap_err();
        assert_eq!(err.0, "RESEARCH_SELF_CORROBORATION");
        dispatch_at(
            &cfg_b,
            corr_tool,
            json!({
                "targetSeq": seq,
                "citationUrl": "https://b.example/y",
                "extractHash": h2
            })
            .as_object()
            .unwrap(),
            &path,
            22,
        )
        .unwrap();
        let d = digest_json(&path, 4096, 23).unwrap();
        assert_eq!(d["ready"], true);
        assert_eq!(d["corroborated"], 1);
    }
}
