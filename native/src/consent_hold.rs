//! Browser consent hold (BET1-CONSENT-02): wire-bound consent for
//! requests Chrome itself makes.
//!
//! Opt-in per session with the `consent_hold` JSONL op. While on,
//! Chrome's paused `Fetch.requestPaused` requests go through
//! [`ConsentHold::on_paused`]: every non-safe method (and GET/HEAD/
//! OPTIONS while a `consent_arm` window is active) is held, still
//! paused inside Chrome, as a [`CanonicalRequest`] with its digest.
//! Nothing reaches the server until a token that a person signed (see
//! `human_approval`) verifies against that exact digest, or until the
//! request fits a whole run that a person approved before it started.
//!
//! Ops (engine dispatch, all need Chrome):
//! - `consent_hold {on?: bool, holdTtlMs?: u64}`: turn hold mode on
//!   (default) or off. Off fails every still-held request.
//! - `consent_held {waitMs?: u64, min?: u64}`: pumps CDP events for up
//!   to `waitMs` (or until `min` requests are held), expires stale
//!   holds, and lists held requests with decoded fields + digest.
//!   Listing is the preview: each listed digest becomes approvable.
//! - `consent_release {heldId, token}`: verify-and-consume the token
//!   against the held request's canonical bytes, then
//!   `Fetch.continueRequest` with the canonical method/URL/body and
//!   only the bound headers plus `Idempotency-Key`. A token for other
//!   bytes (page JS changed the body or URL) is `CONSENT_DIGEST_MISMATCH`
//!   and the request stays held; a used token is `CONSENT_REPLAYED`.
//! - `consent_deny {heldId}`: `Fetch.failRequest` (BlockedByClient).
//! - `consent_run {planFile, approvalFile}`: opens a run that a person
//!   signed (`nexus approve run <planFile>`). From then on a paused request
//!   that fits the plan continues at once, unchanged, with its audit line
//!   already on disk; every other one is held as before, with the reason in
//!   `runCode`. It opens nothing without that signature, so agents may call
//!   it. The run ends with hold mode, a reset or the browser.
//!
//! Field names in a run's plan say where the value travels:
//! `query.<name>`, `form.<name>`, `json.<path>`, and `header.<name>` for any
//! header that Chrome does not add by itself. A plan that does not name a
//! header therefore does not let it through.
//!
//! One Fetch owner: `cdp.rs::answer_paused` stays the single place that
//! answers pauses. In bundle mode the bundle egress guard decides first
//! (a foreign request is blocked exactly as before, never held); only
//! requests the guard allows reach the hold. Without a bundle, hold
//! mode enables Fetch itself and safe requests continue immediately.
//!
//! Limits, stated plainly:
//! - Chrome's network stack adds headers after the Request stage
//!   (cookies, Host, Content-Length, ...); the hold controls what Nexus
//!   sends in `continueRequest`, not those stack-added headers.
//! - A request whose body CDP does not surface (`hasPostData` without
//!   `postData`/`postDataEntries`, e.g. large uploads) is held but can
//!   only be denied: releasing it would send bytes the digest did not
//!   cover (`CONSENT_BODY_UNAVAILABLE`).
//! - Holds live in the Chrome session; a browser restart drops them
//!   (Chrome cancels its paused requests with it).
//! - A warm `reset` (fresh BrowserContext) fails every still-held
//!   request and re-arms hold mode on the new session when it was on
//!   (`consentHold: true` in the reset result). If the reset falls back
//!   to closing the browser (or the browser dies), the engine keeps a
//!   [`HoldMemory`]: the next launch re-arms hold mode before any page
//!   op runs (`consentHold: false, consentHoldOnRelaunch: true` in the
//!   reset result), failing closed if it cannot. `consent_hold
//!   {on:false}` clears the memory.
//! - A navigating `form.submit()` POST is held like a fetch: Chrome
//!   keeps the paused navigation pending (it is not cancelled while
//!   held), release navigates the page to the response, deny fails the
//!   navigation (error page), and a second release of the same held id
//!   is refused (`CONSENT_NOT_HELD`), so it is never sent twice.
//!   A navigation the page starts while one is held may cancel the
//!   held one inside Chrome. Before a release (and when listing) the
//!   hold probes each held id; a request Chrome already dropped is
//!   removed, its release answers `CONSENT_REQUEST_CANCELLED` and the
//!   token is NOT consumed (no bytes went out). A cancel that lands in
//!   the instant between the probe and `continueRequest` still sends
//!   nothing, but the token is then spent.
//! - Redirect hops arrive as new paused requests; a non-safe redirect
//!   hop is held again and needs its own approval.
//! - A request released by a run gets no `Idempotency-Key`: Chrome sends the
//!   bytes it paused. How the server answered is not recorded either, so the
//!   audit file shows the release as still in flight.
//!
//! Paybridge (design note, not wired): `paybridge` already owns a
//! persistent key, a journal and the outbox. It can sit on this layer by
//! treating a held checkout request as its wire request: use the held
//! digest as the action hash it journals, and record the release's `Idempotency-Key` as its outbox key before calling
//! `consent_release`, so a crash after release is reconciled by key
//! rather than re-sent.

use crate::consent::{self, CanonicalRequest, ConsentAuthority};
use crate::human_approval::{self, files, runs::OpenRun};
use crate::tradecore::grant::{Decision, StepRequest};
use serde_json::{json, Map, Value};
use std::time::{Duration, Instant};

type CErr = &'static str;

/// Most requests held at once; more fail closed.
pub const MAX_HELD: usize = 64;
/// Default and maximum time a request may stay held.
pub const DEFAULT_HOLD_TTL_MS: u64 = consent::MAX_TTL_MS;
const MAX_WAIT_MS: u64 = 30_000;

#[derive(Debug, Clone)]
pub struct HeldRequest {
    pub id: u64,
    request_id: String,
    /// The browser's name for the same request in its network events.
    network_id: Option<String>,
    session: Option<String>,
    pub canonical: CanonicalRequest,
    pub dropped: Vec<String>,
    pub resource_type: String,
    pub held_at_ms: u64,
    pub body_available: bool,
    /// Why an open run did not let this request through.
    pub run_code: Option<&'static str>,
}

/// Headers that Chrome adds by itself. Any other one was set by the page and
/// can change what the request means, so a plan must name it.
fn chrome_header(name: &str) -> bool {
    matches!(
        name,
        "accept"
            | "accept-encoding"
            | "accept-language"
            | "cache-control"
            | "content-length"
            | "content-type"
            | "cookie"
            | "dnt"
            | "origin"
            | "pragma"
            | "priority"
            | "referer"
            | "upgrade-insecure-requests"
            | "user-agent"
    ) || name.starts_with("sec-")
}

/// The step that `params` really is, read from the paused bytes alone. The
/// step id is left empty: which step it is, the plan decides.
fn step_from_paused(params: &Value, req: &CanonicalRequest) -> Result<StepRequest, CErr> {
    const UNREADABLE: CErr = "CONSENT_RUN_UNREADABLE";
    let url = url::Url::parse(&req.url).map_err(|_| UNREADABLE)?;
    let decoded = consent::decode_fields(req);
    if decoded.opaque {
        return Err(UNREADABLE);
    }
    let mut fields = Vec::new();
    for f in decoded.fields.iter().filter(|f| f.source != "header") {
        // Characters that were escaped for display are no longer the value.
        if [&f.name, &f.value].iter().any(|s| s.contains("\\u{")) {
            return Err(UNREADABLE);
        }
        fields.push((format!("{}.{}", f.source, f.name), f.value.clone()));
    }
    let headers = params["request"]["headers"].as_object();
    for (name, value) in headers.into_iter().flatten() {
        let name = name.to_ascii_lowercase();
        if !chrome_header(&name) {
            let value = value.as_str().ok_or(UNREADABLE)?;
            fields.push((format!("header.{name}"), value.to_string()));
        }
    }
    Ok(StepRequest {
        step_id: String::new(),
        method: req.method.clone(),
        origin: url.origin().ascii_serialization(),
        path: url.path().to_string(),
        fields,
        wire_digest: human_approval::unhex32(&req.digest()).ok_or(UNREADABLE)?,
    })
}

/// W4: whether hold mode must come back after a cold (re)launch.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct HoldMemory {
    ttl: Option<u64>,
}

impl HoldMemory {
    /// `Some(ttl)`: hold mode is on with `ttl`. `None` keeps memory.
    pub fn remember(&mut self, ttl: Option<u64>) {
        if ttl.is_some() {
            self.ttl = ttl;
        }
    }

    pub fn forget(&mut self) {
        self.ttl = None;
    }

    pub fn pending_rearm(&self) -> Option<u64> {
        self.ttl
    }

    /// Track a successful `consent_hold` op result.
    pub fn observe(&mut self, op: &str, data: &Value) {
        if op != "consent_hold" {
            return;
        }
        if data["hold"] == true {
            self.remember(Some(
                data["holdTtlMs"].as_u64().unwrap_or(DEFAULT_HOLD_TTL_MS),
            ));
        } else {
            self.forget();
        }
    }
}

/// Re-arms remembered hold mode on a browser that has none (a cold
/// relaunch). Err = the caller must fail closed (close the browser).
pub fn rearm_on_launch(
    chrome: &mut crate::cdp::Chrome,
    mem: &HoldMemory,
    timeout_ms: u64,
) -> Result<bool, &'static str> {
    match mem.pending_rearm() {
        Some(ttl) if chrome.consent_hold().is_none() => {
            rearm_after_reset(chrome, ttl, timeout_ms).map(|()| true)
        }
        _ => Ok(false),
    }
}

/// Chrome's answer to a command on an interception it already dropped.
pub fn is_dead_interception(msg: Option<&str>) -> bool {
    msg.is_some_and(|m| m.contains("Invalid InterceptionId"))
}

/// The answer to a release of a request that is no longer there. (The light
/// engine gives the second one to `getResponseBody` for live requests too, so
/// it must not be used as a probe.)
fn is_gone(msg: Option<&str>) -> bool {
    is_dead_interception(msg) || msg.is_some_and(|m| m.contains("RequestNotFound"))
}

#[derive(Debug, PartialEq)]
pub enum PausedDecision {
    /// Not held: continue unchanged.
    Continue,
    /// Held; stays paused in Chrome.
    Held(u64),
    /// Fail closed (cannot canonicalize, or too many held).
    Fail(&'static str),
}

/// A CDP command to send to the session that paused the request.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub method: &'static str,
    pub params: Value,
    pub session: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Released {
    pub reply: Reply,
    pub digest: String,
    pub idempotency_key: String,
    pub label: String,
}

#[derive(Debug)]
pub struct ConsentHold {
    pub hold_ttl_ms: u64,
    held: Vec<HeldRequest>,
    next_id: u64,
    pub released: u64,
    pub denied: u64,
    pub expired: u64,
    pub failed_closed: u64,
    pub cancelled: u64,
    cancelled_ids: std::collections::VecDeque<u64>,
    run: Option<OpenRun>,
    /// Requests that an open run let through without waiting.
    pub run_released: u64,
}

impl Default for ConsentHold {
    fn default() -> Self {
        Self::new(DEFAULT_HOLD_TTL_MS)
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(B64[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

pub fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let s = s.trim_end_matches('=');
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = B64.iter().position(|&x| x == c)? as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Builds the canonical request from `Fetch.requestPaused` params.
/// Returns (canonical, dropped header names, body available).
pub fn canonical_from_paused(
    params: &Value,
) -> Result<(CanonicalRequest, Vec<String>, bool), CErr> {
    let req = params.get("request").ok_or("CONSENT_BAD_REQUEST")?;
    let method = req
        .get("method")
        .and_then(Value::as_str)
        .ok_or("CONSENT_BAD_METHOD")?;
    let url = req
        .get("url")
        .and_then(Value::as_str)
        .ok_or("CONSENT_BAD_URL")?;
    let mut headers = Vec::new();
    if let Some(h) = req.get("headers").and_then(Value::as_object) {
        for (k, v) in h {
            if let Some(s) = v.as_str() {
                headers.push((k.clone(), s.to_string()));
            }
        }
    }
    let mut body = Vec::new();
    let mut surfaced = false;
    if let Some(entries) = req.get("postDataEntries").and_then(Value::as_array) {
        for e in entries {
            if let Some(b) = e.get("bytes").and_then(Value::as_str) {
                body.extend(b64_decode(b).ok_or("CONSENT_BAD_REQUEST")?);
                surfaced = true;
            }
        }
    }
    if !surfaced {
        if let Some(pd) = req.get("postData").and_then(Value::as_str) {
            body.extend_from_slice(pd.as_bytes());
            surfaced = true;
        }
    }
    let has_post = req.get("hasPostData").and_then(Value::as_bool) == Some(true);
    let body_available = surfaced || !has_post;
    let (canonical, dropped) = CanonicalRequest::new(method, url, &headers, &[], body)?;
    Ok((canonical, dropped, body_available))
}

impl ConsentHold {
    pub fn new(hold_ttl_ms: u64) -> Self {
        ConsentHold {
            hold_ttl_ms: hold_ttl_ms.clamp(1, DEFAULT_HOLD_TTL_MS),
            held: Vec::new(),
            next_id: 1,
            released: 0,
            denied: 0,
            expired: 0,
            failed_closed: 0,
            cancelled: 0,
            cancelled_ids: std::collections::VecDeque::new(),
            run: None,
            run_released: 0,
        }
    }

    /// One run at a time; a finished one may be replaced.
    pub fn set_run(&mut self, run: OpenRun) {
        self.run = Some(run);
    }

    pub fn run_active(&self, now: u64) -> bool {
        self.run.as_ref().is_some_and(|r| !r.finished(now))
    }

    fn run_json(&self, now: u64) -> Value {
        self.run.as_ref().map_or(Value::Null, |r| {
            let (plan, spent) = (r.plan(), r.spent());
            json!({
                "runId": plan.run_id,
                "active": !r.finished(now),
                "released": self.run_released,
                "expiresAtMs": plan.expires_at_ms,
                "spent": { "amountPaise": spent.amount_paise, "qty": spent.qty, "count": spent.count },
                "caps": { "amountPaise": plan.caps.amount_paise, "qty": plan.caps.qty,
                          "count": plan.caps.count.min(plan.max_steps) },
            })
        })
    }

    /// `Ok` when the open run covers this request and says so on disk.
    fn try_run(
        &mut self,
        params: &Value,
        req: &CanonicalRequest,
        body_available: bool,
        now: u64,
    ) -> Result<(), Option<CErr>> {
        let run = self.run.as_mut().ok_or(None)?;
        if !body_available {
            return Err(Some("CONSENT_BODY_UNAVAILABLE"));
        }
        match run.release(step_from_paused(params, req).map_err(Some)?, now) {
            Decision::Released { .. } => {
                self.run_released += 1;
                Ok(())
            }
            Decision::Held { code } => Err(Some(code)),
        }
    }

    pub fn held(&self) -> &[HeldRequest] {
        &self.held
    }

    /// Chrome request id and session of held request `id`.
    pub fn request_ref(&self, id: u64) -> Option<(String, Option<String>)> {
        self.held
            .iter()
            .find(|h| h.id == id)
            .map(|h| (h.request_id.clone(), h.session.clone()))
    }

    fn digest_of(&self, id: u64) -> Option<String> {
        let h = self.held.iter().find(|h| h.id == id)?;
        Some(h.canonical.digest())
    }

    /// Chrome dropped the paused request `request_id` (page navigated
    /// away, frame gone): forget it, remember its held id as cancelled.
    pub fn on_cancelled(&mut self, request_id: &str) -> Option<u64> {
        let pos = self.held.iter().position(|h| h.request_id == request_id)?;
        let id = self.held.remove(pos).id;
        self.cancelled += 1;
        if self.cancelled_ids.len() >= MAX_HELD {
            self.cancelled_ids.pop_front();
        }
        self.cancelled_ids.push_back(id);
        Some(id)
    }

    /// The browser reports that the page gave up the request `network_id`.
    pub fn on_dropped(&mut self, network_id: &str) {
        let held = self
            .held
            .iter()
            .find(|h| h.network_id.as_deref() == Some(network_id));
        if let Some(rid) = held.map(|h| h.request_id.clone()) {
            self.on_cancelled(&rid);
        }
    }

    /// Released, but the browser says that it was gone: it never left.
    fn on_release_refused(&mut self, id: u64) {
        self.released = self.released.saturating_sub(1);
        self.cancelled += 1;
        if self.cancelled_ids.len() >= MAX_HELD {
            self.cancelled_ids.pop_front();
        }
        self.cancelled_ids.push_back(id);
    }

    #[cfg(test)]
    pub fn cancelled_ids_len(&self) -> usize {
        self.cancelled_ids.len()
    }

    fn position(&self, id: u64) -> Result<usize, CErr> {
        if let Some(pos) = self.held.iter().position(|h| h.id == id) {
            return Ok(pos);
        }
        if self.cancelled_ids.contains(&id) {
            return Err("CONSENT_REQUEST_CANCELLED");
        }
        Err("CONSENT_NOT_HELD")
    }

    /// Decide one paused request. `armed` = a consent arm window is on.
    pub fn on_paused(
        &mut self,
        session: Option<&str>,
        params: &Value,
        armed: bool,
        now: u64,
    ) -> PausedDecision {
        let Some(request_id) = params.get("requestId").and_then(Value::as_str) else {
            // Unanswerable pause stays paused (contained).
            return PausedDecision::Held(0);
        };
        let method = params
            .get("request")
            .and_then(|r| r.get("method"))
            .and_then(Value::as_str)
            .unwrap_or("");
        // A missing method is treated as non-safe: held, never passed.
        if !method.is_empty() && !consent::is_held(method, armed) {
            return PausedDecision::Continue;
        }
        let (canonical, dropped, body_available) = match canonical_from_paused(params) {
            Ok(v) => v,
            Err(_) => {
                self.failed_closed += 1;
                return PausedDecision::Fail("CONSENT_UNCANONICAL");
            }
        };
        let run_code = match self.try_run(params, &canonical, body_available, now) {
            // Continued unchanged: Chrome sends the very bytes read above.
            Ok(()) => return PausedDecision::Continue,
            Err(code) => code,
        };
        if self.held.len() >= MAX_HELD {
            self.failed_closed += 1;
            return PausedDecision::Fail("CONSENT_HOLD_FULL");
        }
        let id = self.next_id;
        self.next_id += 1;
        self.held.push(HeldRequest {
            id,
            request_id: request_id.to_string(),
            network_id: params
                .get("networkId")
                .and_then(Value::as_str)
                .map(str::to_string),
            session: session.map(str::to_string),
            canonical,
            dropped,
            resource_type: params
                .get("resourceType")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            held_at_ms: now,
            body_available,
            run_code,
        });
        PausedDecision::Held(id)
    }

    fn fail_reply(h: &HeldRequest) -> Reply {
        Reply {
            method: "Fetch.failRequest",
            params: json!({ "requestId": h.request_id, "errorReason": "BlockedByClient" }),
            session: h.session.clone(),
        }
    }

    /// Fails every hold older than the hold TTL.
    pub fn expire(&mut self, now: u64) -> Vec<Reply> {
        let ttl = self.hold_ttl_ms;
        let (old, keep): (Vec<_>, Vec<_>) = self
            .held
            .drain(..)
            .partition(|h| now.saturating_sub(h.held_at_ms) >= ttl);
        self.held = keep;
        self.expired += old.len() as u64;
        old.iter().map(Self::fail_reply).collect()
    }

    pub fn deny(&mut self, id: u64) -> Result<Reply, CErr> {
        let pos = self.position(id)?;
        let h = self.held.remove(pos);
        self.denied += 1;
        Ok(Self::fail_reply(&h))
    }

    /// Fails everything (hold mode off).
    pub fn deny_all(&mut self) -> Vec<Reply> {
        if let Some(run) = &mut self.run {
            run.revoke(consent::now_ms());
        }
        let all = std::mem::take(&mut self.held);
        self.denied += all.len() as u64;
        all.iter().map(Self::fail_reply).collect()
    }

    /// Verify-and-consume `token` against held request `id`, then
    /// build the exact `Fetch.continueRequest`. On refusal the request
    /// stays held and the token stays unused.
    pub fn release(
        &mut self,
        id: u64,
        token: &str,
        auth: &mut ConsentAuthority,
        now: u64,
    ) -> Result<Released, CErr> {
        let pos = self.position(id)?;
        if now.saturating_sub(self.held[pos].held_at_ms) >= self.hold_ttl_ms {
            return Err("CONSENT_HOLD_EXPIRED");
        }
        if !self.held[pos].body_available {
            return Err("CONSENT_BODY_UNAVAILABLE");
        }
        let v = auth.verify_and_consume(token, &self.held[pos].canonical, now)?;
        let h = self.held.remove(pos);
        self.released += 1;
        let mut headers: Vec<Value> = h
            .canonical
            .headers
            .iter()
            .map(|(n, val)| json!({ "name": n, "value": val }))
            .collect();
        headers.push(json!({ "name": "Idempotency-Key", "value": v.idempotency_key }));
        let mut params = json!({
            "requestId": h.request_id,
            "method": h.canonical.method,
            "url": h.canonical.url,
            "headers": headers,
        });
        if !h.canonical.body.is_empty() {
            params["postData"] = Value::from(b64_encode(&h.canonical.body));
        }
        Ok(Released {
            reply: Reply {
                method: "Fetch.continueRequest",
                params,
                session: h.session,
            },
            digest: v.digest,
            idempotency_key: v.idempotency_key,
            label: v.label,
        })
    }
}

/// Whether a consent arm window is active (fails closed to armed).
pub fn armed_now() -> bool {
    let now = consent::now_ms();
    consent::with_authority(|a| a.armed(now)).unwrap_or(true)
}

type OpErr = (&'static str, String);

fn op_err(code: &'static str) -> OpErr {
    let msg = match code {
        "CONSENT_NOT_HELD" => "No held request with that id",
        "CONSENT_REQUEST_CANCELLED" => {
            "Chrome cancelled the held request (page navigated away); nothing was sent and the approval is unused"
        }
        "CONSENT_HOLD_OFF" => "Consent hold mode is not on",
        "CONSENT_HOLD_EXPIRED" => "Held request expired",
        "CONSENT_BODY_UNAVAILABLE" => "Request body not visible to Nexus; deny only",
        "CONSENT_DIGEST_MISMATCH" => "Request differs from the approved bytes",
        "CONSENT_REPLAYED" => "Approval already used",
        "CONSENT_EXPIRED" => "Approval expired",
        "CONSENT_TOKEN_INVALID" => "Approval token is not valid",
        "CONSENT_OPAQUE_REQUIRES_RAW" => "Opaque request needs raw-digest approval",
        "CONSENT_NO_APPROVER" => {
            "No trusted approver key; a person must run: sudo -k nexus approve init"
        }
        "CONSENT_RUN_ACTIVE" => "An approved run is already open",
        "CONSENT_HOLD_FAILED" => "Could not enable the Fetch hold",
        "CONSENT_SEND_OUTCOME_UNKNOWN" => "Release outcome unknown; not retried",
        _ => "Consent operation refused",
    };
    (code, msg.to_string())
}

fn read_file(obj: &Map<String, Value>, key: &str, max: u64) -> Result<Vec<u8>, OpErr> {
    let path = obj
        .get(key)
        .and_then(Value::as_str)
        .ok_or(("MISSING_PARAM", format!("Missing string param \"{key}\"")))?;
    let user = files::User::me().ok_or_else(|| op_err("HUMAN_USER_UNKNOWN"))?;
    files::read_named(&user, std::path::Path::new(path), max).map_err(run_err)
}

fn run_err(r: crate::tradecore::types::Refusal) -> OpErr {
    (r.code, r.detail)
}

/// Opens a run that a person signed. The signature is checked against the
/// root-owned key, so an agent that calls this gains nothing by itself.
fn open_run(obj: &Map<String, Value>, now: u64) -> Result<OpenRun, OpErr> {
    let plan = read_file(obj, "planFile", files::MAX_PENDING)?;
    let approval = read_file(obj, "approvalFile", files::MAX_APPROVAL)?;
    let plan = human_approval::plan_json::decode(&plan)
        .map_err(run_err)?
        .plan;
    let approval = human_approval::RunApprovalFile::decode(&approval).map_err(run_err)?;
    let verifier =
        human_approval::load_trusted_verifier().map_err(|_| op_err("CONSENT_NO_APPROVER"))?;
    let user = files::User::me().ok_or_else(|| op_err("HUMAN_USER_UNKNOWN"))?;
    OpenRun::open(&user, plan, &approval, &verifier, now).map_err(run_err)
}

fn req_u64(obj: &Map<String, Value>, key: &str) -> Result<u64, OpErr> {
    obj.get(key)
        .and_then(Value::as_u64)
        .ok_or(("MISSING_PARAM", format!("Missing integer param \"{key}\"")))
}

fn send_replies(chrome: &mut crate::cdp::Chrome, replies: Vec<Reply>) {
    for r in replies {
        chrome.reply_detached(r.method, r.params, r.session.as_deref());
    }
}

/// Asks Chrome whether held request `id` is still paused; drops it
/// when Chrome already cancelled it. A live Request-stage pause
/// answers `getResponseBody` with a different error, so only the
/// dead-interception answer counts as cancelled.
fn probe_cancelled(chrome: &mut crate::cdp::Chrome, id: u64, timeout_ms: u64) -> bool {
    let Some((rid, session)) = chrome.consent_hold().and_then(|h| h.request_ref(id)) else {
        return false;
    };
    let _ = crate::cdp::take_last_remote_error();
    let res = chrome.call_in_session(
        "Fetch.getResponseBody",
        json!({ "requestId": rid }),
        session.as_deref(),
        timeout_ms.min(2000),
    );
    let dead =
        res.is_err() && is_dead_interception(crate::cdp::take_last_remote_error().as_deref());
    if dead {
        if let Some(h) = chrome.consent_hold_mut() {
            h.on_cancelled(&rid);
        }
    }
    dead
}

/// Warm reset, step 1 (before the BrowserContext swap): take hold mode
/// down for the swap. Every still-held request belongs to the context
/// about to be disposed, so it is failed now (never released later
/// into a new lease). Returns the hold TTL when hold mode was on.
pub fn suspend_for_reset(chrome: &mut crate::cdp::Chrome) -> Option<u64> {
    let mut hold = chrome.take_consent_hold()?;
    let ttl = hold.hold_ttl_ms;
    let replies = hold.deny_all();
    send_replies(chrome, replies);
    Some(ttl)
}

/// Warm reset, step 2 (after the swap and the bundle-guard re-arm):
/// turn hold mode back on for the new main session with the same TTL.
/// Without a bundle guard this enables Fetch on the new session; an
/// error means the caller must fail closed (close the browser).
pub fn rearm_after_reset(
    chrome: &mut crate::cdp::Chrome,
    ttl: u64,
    timeout_ms: u64,
) -> Result<(), &'static str> {
    let mut obj = Map::new();
    obj.insert("holdTtlMs".into(), json!(ttl));
    handle_op(chrome, "consent_hold", &obj, timeout_ms)
        .map(|_| ())
        .map_err(|(code, _)| code)
}

/// Engine dispatch for `consent_hold`, `consent_held`,
/// `consent_release`, `consent_deny` and `consent_run`.
pub fn handle_op(
    chrome: &mut crate::cdp::Chrome,
    op: &str,
    obj: &Map<String, Value>,
    timeout_ms: u64,
) -> Result<Value, OpErr> {
    let now = consent::now_ms();
    if op == "consent_hold" {
        let on = obj.get("on").and_then(Value::as_bool).unwrap_or(true);
        if !on {
            let replies = chrome
                .take_consent_hold()
                .map(|mut h| h.deny_all())
                .unwrap_or_default();
            let denied = replies.len();
            send_replies(chrome, replies);
            if !chrome.fetch_guard_active() {
                let _ = chrome.call("Fetch.disable", json!({}), timeout_ms);
            }
            return Ok(json!({ "hold": false, "denied": denied }));
        }
        let ttl = obj
            .get("holdTtlMs")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_HOLD_TTL_MS);
        if chrome.consent_hold().is_none() {
            // Install before Fetch.enable so no pause arrives unheld.
            chrome.set_consent_hold(ConsentHold::new(ttl));
            if !chrome.fetch_guard_active() {
                let enabled = chrome.call(
                    "Fetch.enable",
                    json!({
                        "patterns": [{ "urlPattern": "*", "requestStage": "Request" }],
                        "handleAuthRequests": false
                    }),
                    timeout_ms,
                );
                if enabled.is_err() {
                    chrome.take_consent_hold();
                    return Err(op_err("CONSENT_HOLD_FAILED"));
                }
            }
        } else if let Some(h) = chrome.consent_hold_mut() {
            h.hold_ttl_ms = ttl.clamp(1, DEFAULT_HOLD_TTL_MS);
        }
        let owner = if chrome.fetch_guard_active() {
            "bundle_guard"
        } else {
            "consent_hold"
        };
        let ttl = chrome.consent_hold().map_or(ttl, |h| h.hold_ttl_ms);
        return Ok(json!({ "hold": true, "fetchOwner": owner, "holdTtlMs": ttl }));
    }
    if chrome.consent_hold().is_none() {
        return Err(op_err("CONSENT_HOLD_OFF"));
    }
    match op {
        "consent_run" => {
            let hold = chrome
                .consent_hold_mut()
                .ok_or(op_err("CONSENT_HOLD_OFF"))?;
            if hold.run_active(now) {
                return Err(op_err("CONSENT_RUN_ACTIVE"));
            }
            hold.set_run(open_run(obj, now)?);
            Ok(json!({ "opened": true, "run": hold.run_json(now) }))
        }
        "consent_held" => {
            let wait = obj
                .get("waitMs")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                .min(timeout_ms)
                .min(MAX_WAIT_MS);
            let min = obj.get("min").and_then(Value::as_u64).unwrap_or(u64::MAX) as usize;
            let deadline = Instant::now() + Duration::from_millis(wait);
            loop {
                chrome.wait_any_event(&[], 25);
                let count = chrome.consent_hold().map_or(0, |h| h.held().len());
                if count >= min || Instant::now() >= deadline {
                    break;
                }
            }
            let now = consent::now_ms();
            let replies = chrome
                .consent_hold_mut()
                .map(|h| h.expire(now))
                .unwrap_or_default();
            send_replies(chrome, replies);
            let ids: Vec<u64> = chrome
                .consent_hold()
                .map(|h| h.held().iter().map(|r| r.id).collect())
                .unwrap_or_default();
            for id in ids {
                probe_cancelled(chrome, id, timeout_ms);
            }
            let hold = chrome.consent_hold().ok_or(op_err("CONSENT_HOLD_OFF"))?;
            let mut list = Vec::new();
            for h in hold.held() {
                let (p, approval) = consent::with_authority(|a| {
                    let p = a.preview(&h.canonical, now);
                    let ask = h.body_available.then(|| a.ask_human(&h.canonical, now));
                    (p, ask)
                })
                .map_err(op_err)?;
                let headers: Vec<Value> = h
                    .canonical
                    .headers
                    .iter()
                    .map(|(n, v)| json!([n, v]))
                    .collect();
                list.push(json!({
                    "heldId": h.id,
                    "method": h.canonical.method,
                    "url": h.canonical.url,
                    "resourceType": h.resource_type,
                    "digest": p.digest,
                    "opaque": p.decoded.opaque || !h.body_available,
                    "opaqueReason": if h.body_available { Value::from(p.decoded.opaque_reason) } else { Value::from("body_unavailable") },
                    "approvable": if !h.body_available { "deny_only" } else if p.decoded.opaque { "raw_digest_only" } else { "fields" },
                    "fields": p.decoded.fields.iter().map(|f| json!({"source": f.source, "name": f.name, "value": f.value})).collect::<Vec<_>>(),
                    "approval": approval,
                    "runCode": h.run_code,
                    "headers": headers,
                    "droppedHeaders": h.dropped,
                    "bodyBytes": h.canonical.body.len(),
                    "heldForMs": now.saturating_sub(h.held_at_ms),
                }));
            }
            Ok(json!({
                "held": list,
                "count": hold.held().len(),
                "released": hold.released,
                "denied": hold.denied,
                "expired": hold.expired,
                "failedClosed": hold.failed_closed,
                "cancelled": hold.cancelled,
                "run": hold.run_json(now),
            }))
        }
        "consent_release" => {
            let id = req_u64(obj, "heldId")?;
            let token = obj.get("token").and_then(Value::as_str).ok_or((
                "MISSING_PARAM",
                "Missing string param \"token\"".to_string(),
            ))?;
            // W4: never spend the token on a request Chrome dropped.
            if probe_cancelled(chrome, id, timeout_ms) {
                return Err(op_err("CONSENT_REQUEST_CANCELLED"));
            }
            let hold = chrome
                .consent_hold_mut()
                .ok_or(op_err("CONSENT_HOLD_OFF"))?;
            let rel = consent::with_authority(|a| hold.release(id, token, a, now))
                .map_err(op_err)?
                .map_err(op_err)?;
            // Write-ahead: the token is consumed; a failed write is an
            // unknown outcome, never a resend.
            // Only the browser's own answer says whether the request was
            // still there to be sent.
            let _ = crate::cdp::take_last_remote_error();
            let sent = chrome.call_in_session(
                rel.reply.method,
                rel.reply.params,
                rel.reply.session.as_deref(),
                timeout_ms.clamp(1, 5000),
            );
            if sent.is_err() {
                if !is_gone(crate::cdp::take_last_remote_error().as_deref()) {
                    return Err(op_err("CONSENT_SEND_OUTCOME_UNKNOWN"));
                }
                if let Some(h) = chrome.consent_hold_mut() {
                    h.on_release_refused(id);
                }
                consent::with_authority(|a| a.done_with(&rel.digest)).map_err(op_err)?;
                return Err((
                    "CONSENT_REQUEST_CANCELLED",
                    "The page had already dropped this request; nothing was sent. \
                     This approval is used up, so a new request needs a new one"
                        .to_string(),
                ));
            }
            consent::with_authority(|a| a.done_with(&rel.digest)).map_err(op_err)?;
            Ok(json!({
                "released": true,
                "heldId": id,
                "digest": rel.digest,
                "idempotencyKey": rel.idempotency_key,
                "label": rel.label,
            }))
        }
        "consent_deny" => {
            let id = req_u64(obj, "heldId")?;
            let hold = chrome
                .consent_hold_mut()
                .ok_or(op_err("CONSENT_HOLD_OFF"))?;
            let digest = hold.digest_of(id);
            let r = hold.deny(id).map_err(op_err)?;
            if let Some(d) = digest {
                consent::with_authority(|a| a.done_with(&d)).map_err(op_err)?;
            }
            chrome.reply_detached(r.method, r.params, r.session.as_deref());
            Ok(json!({ "denied": true, "heldId": id }))
        }
        _ => Err((
            "UNSUPPORTED_OP",
            "Unsupported consent operation".to_string(),
        )),
    }
}

#[cfg(test)]
#[path = "consent_hold_tests.rs"]
mod tests;
