//! Wire-bound consent (BET1-CONSENT-01).
//!
//! Hold the real outgoing request of a consequential action, decode it
//! into human-readable fields, bind the approval to exactly those bytes,
//! and send it at most once per approval, with a per-approval
//! idempotency key so an idempotent receiver applies it exactly once.
//! No silent pass: every refusal has its own error code.
//!
//! Pieces:
//! - [`CanonicalRequest`]: method (uppercased, token chars only), URL
//!   (via `url`: lowercase scheme/host, default port dropped, fragment
//!   dropped, path+query kept), headers (only a meaning allowlist:
//!   `content-type`, `content-encoding`, plus names the caller binds
//!   explicitly; lowercase, sorted; duplicates refused), raw body.
//!   [`CanonicalRequest::digest`] is SHA-256 over a length-prefixed
//!   encoding, so header order never matters and no byte can move
//!   between fields without changing the digest. Unbound headers are
//!   not sent at all (they are reported as dropped), so nothing the
//!   digest does not cover can reach the wire.
//! - [`decode_fields`]: query string, bound headers, and the body
//!   (form-urlencoded, or JSON flattened to dotted paths) as an ordered
//!   (source, name, value) list. Anything a human cannot read reliably
//!   is `opaque` with a reason: unknown or missing content type, a
//!   non-UTF-8 charset or payload, a content encoding (gzip...), and
//!   JSON with duplicate keys (decoder and server parser could disagree
//!   on which value counts). Control and bidi characters are escaped
//!   for display, never shown raw.
//! - Hold policy ([`is_held`]): every non-safe method is held; GET,
//!   HEAD and OPTIONS are held only while an arm window is active.
//! - [`ConsentAuthority`]: checks approvals and cannot make one. A person
//!   signs the exact digest with a root-owned key (`human_approval`). A
//!   digest must have been previewed before it can be asked for; an opaque
//!   one is approvable only in explicit [`ApprovalMode::RawDigest`] mode.
//!   Tokens bind process + digest + expiry + mode + random nonce + label.
//!   [`ConsentAuthority::verify_and_consume`] refuses a bad signature
//!   (`CONSENT_TOKEN_INVALID`), another request
//!   (`CONSENT_DIGEST_MISMATCH`), expiry (`CONSENT_EXPIRED`), an opaque
//!   request under a field-summary token (`CONSENT_OPAQUE_REQUIRES_RAW`)
//!   and reuse (`CONSENT_REPLAYED`).
//! - [`send_once`]: loopback-only HTTP/1.1 sender. The token is
//!   consumed before the first byte leaves (write-ahead); a connect
//!   failure provably sent nothing and releases it; any later failure
//!   keeps it consumed and reports `CONSENT_SEND_OUTCOME_UNKNOWN`,
//!   never a resend. The `Idempotency-Key` header is
//!   SHA-256(digest | nonce): identical bytes approved twice are two
//!   intents with two keys (two legitimate effects), one approval
//!   replayed is one key.
//!
//! Why not `outbox.rs`: `OutboxDb` enqueues inside a `MandateDb` commit
//! with a signed mandate and a persistent SQLite file, built for
//! cross-restart recovery. Consent tokens here name the process that
//! asked, so no token survives a restart; an in-memory
//! consumed-key ledger is therefore complete for at-most-once release.
//! Receiver-side dedupe via the idempotency key covers the lost-response
//! case. A durable deployment (or `paybridge`, which already has a
//! persistent key and journal) can sit on top: it supplies the wire
//! request, uses [`CanonicalRequest::digest`] as its action hash and the
//! idempotency key as its outbox key.
//!
//! Limits, stated plainly:
//! - JSON numbers are shown after f64/i64 parsing; a float with more
//!   precision than f64 is displayed rounded.
//! - `multipart/form-data` and `text/plain` are opaque today.
//! - The sender speaks plain HTTP to loopback only (fixtures); no TLS.
//! - Under a permission bundle the engine's bundle gate refuses these
//!   ops (`BUNDLE_ACTION_NOT_ALLOWED`) until a grantable action exists.
//! - Design note for the browser hook (not wired today): enable CDP
//!   `Fetch.enable` with `requestStage: Request` for all patterns while
//!   a task runs; on `Fetch.requestPaused` build a `CanonicalRequest`
//!   from `request.method/url/headers/postData(Entries)` and run
//!   [`is_held`]. Held requests stay paused until a token verifies
//!   against the same digest, then `Fetch.continueRequest` with the
//!   exact canonical headers plus `Idempotency-Key` (or
//!   `Fetch.failRequest` on deny/timeout). Redirect hops arrive as new
//!   paused requests and need their own approval when they leave the
//!   approved origin. Requests whose body CDP cannot surface
//!   (`hasPostData` without data) are opaque.

use crate::human_approval::{
    self,
    consent_request::{self, ConsentApprovalFile, ConsentRequest},
    files,
};
use crate::tradecore::grant::ApprovalVerifier as _;
use ring::rand::{SecureRandom, SystemRandom};
use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::{Position, Url};

/// Headers that always take part in the digest when present.
pub const DEFAULT_BOUND_HEADERS: &[&str] = &["content-type", "content-encoding"];
/// Framing / hop-by-hop headers the sender owns; binding them is refused.
const FORBIDDEN_BIND: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "proxy-connection",
    "te",
    "trailer",
    "upgrade",
    "expect",
    "idempotency-key",
];
/// Longest approval lifetime.
pub const MAX_TTL_MS: u64 = 15 * 60 * 1000;
/// Longest arm window (spec v2: max 10 s).
pub const MAX_ARM_MS: u64 = 10_000;
const MAX_BODY: usize = 1 << 20;
/// How long a person's yes to one held request lasts.
const ASK_TTL_MS: u64 = 5 * 60 * 1000;
const MAX_PREVIEWED: usize = 4096;
const MAX_RESPONSE: usize = 64 * 1024;

type CErr = &'static str;

fn sha256_hex(data: &[u8]) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, data).as_ref())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

fn is_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

fn is_token(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(is_tchar)
}

fn is_digest_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Canonical request
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalRequest {
    pub method: String,
    pub url: String,
    /// Lowercase names, sorted by name; only bound headers.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl CanonicalRequest {
    /// Builds the canonical form. Returns it plus the (lowercase,
    /// sorted, unique) names of headers that were dropped because they
    /// are not bound; dropped headers are never sent.
    pub fn new(
        method: &str,
        url: &str,
        headers: &[(String, String)],
        bind_extra: &[String],
        body: Vec<u8>,
    ) -> Result<(Self, Vec<String>), CErr> {
        let method = method.trim().to_ascii_uppercase();
        if method.len() > 32 || !is_token(&method) {
            return Err("CONSENT_BAD_METHOD");
        }
        let mut parsed = Url::parse(url.trim()).map_err(|_| "CONSENT_BAD_URL")?;
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            return Err("CONSENT_BAD_URL");
        }
        parsed.set_fragment(None);
        if body.len() > MAX_BODY {
            return Err("CONSENT_BODY_TOO_LARGE");
        }
        let mut bound: Vec<String> = DEFAULT_BOUND_HEADERS
            .iter()
            .map(|s| s.to_string())
            .collect();
        for name in bind_extra {
            let lower = name.trim().to_ascii_lowercase();
            if !is_token(&lower) {
                return Err("CONSENT_BAD_HEADER");
            }
            if FORBIDDEN_BIND.contains(&lower.as_str()) {
                return Err("CONSENT_HEADER_FORBIDDEN");
            }
            if !bound.contains(&lower) {
                bound.push(lower);
            }
        }
        let mut kept: Vec<(String, String)> = Vec::new();
        let mut dropped: Vec<String> = Vec::new();
        for (name, value) in headers {
            let lower = name.trim().to_ascii_lowercase();
            if !is_token(&lower) || value.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0)) {
                return Err("CONSENT_BAD_HEADER");
            }
            if bound.contains(&lower) {
                if kept.iter().any(|(n, _)| *n == lower) {
                    return Err("CONSENT_DUPLICATE_HEADER");
                }
                let v = value.trim_matches(|c| c == ' ' || c == '\t').to_string();
                kept.push((lower, v));
            } else if !dropped.contains(&lower) {
                dropped.push(lower);
            }
        }
        kept.sort();
        dropped.sort();
        Ok((
            CanonicalRequest {
                method,
                url: parsed.to_string(),
                headers: kept,
                body,
            },
            dropped,
        ))
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// SHA-256 hex over a length-prefixed encoding of every field.
    pub fn digest(&self) -> String {
        fn put(buf: &mut Vec<u8>, b: &[u8]) {
            buf.extend_from_slice(&(b.len() as u64).to_be_bytes());
            buf.extend_from_slice(b);
        }
        let mut buf = Vec::with_capacity(64 + self.body.len());
        put(&mut buf, b"nexus-consent/v1");
        put(&mut buf, self.method.as_bytes());
        put(&mut buf, self.url.as_bytes());
        buf.extend_from_slice(&(self.headers.len() as u64).to_be_bytes());
        for (n, v) in &self.headers {
            put(&mut buf, n.as_bytes());
            put(&mut buf, v.as_bytes());
        }
        put(&mut buf, &self.body);
        sha256_hex(&buf)
    }
}

// ---------------------------------------------------------------------------
// Decoding for humans
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub source: &'static str,
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    pub fields: Vec<Field>,
    pub opaque: bool,
    pub opaque_reason: Option<&'static str>,
}

/// Escapes characters that could mislead a reader: control characters
/// and Unicode bidi / zero-width formatting marks.
fn display_safe(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let deceptive = c.is_control()
            || matches!(c as u32, 0x200B..=0x200F | 0x202A..=0x202E | 0x2066..=0x2069 | 0xFEFF);
        if deceptive {
            out.push_str(&format!("\\u{{{:x}}}", c as u32));
        } else {
            out.push(c);
        }
    }
    out
}

fn push(out: &mut Vec<Field>, source: &'static str, name: &str, value: &str) {
    out.push(Field {
        source,
        name: display_safe(name),
        value: display_safe(value),
    });
}

/// form-urlencoded pairs; `None` if any component is not valid UTF-8
/// after percent-decoding (the lossy decoder would hide bytes).
fn form_pairs(raw: &[u8]) -> Option<Vec<(String, String)>> {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(raw)
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    if pairs
        .iter()
        .any(|(k, v)| k.contains('\u{FFFD}') || v.contains('\u{FFFD}'))
    {
        return None;
    }
    Some(pairs)
}

/// JSON value that refuses duplicate object keys.
struct Strict(Value);

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(StrictVisitor)
    }
}

struct StrictVisitor;

impl<'de> Visitor<'de> for StrictVisitor {
    type Value = Strict;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("JSON without duplicate keys")
    }
    fn visit_bool<E>(self, v: bool) -> Result<Strict, E> {
        Ok(Strict(Value::Bool(v)))
    }
    fn visit_i64<E>(self, v: i64) -> Result<Strict, E> {
        Ok(Strict(json!(v)))
    }
    fn visit_u64<E>(self, v: u64) -> Result<Strict, E> {
        Ok(Strict(json!(v)))
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Strict, E> {
        serde_json::Number::from_f64(v)
            .map(|n| Strict(Value::Number(n)))
            .ok_or_else(|| E::custom("non-finite number"))
    }
    fn visit_str<E>(self, v: &str) -> Result<Strict, E> {
        Ok(Strict(Value::String(v.to_string())))
    }
    fn visit_string<E>(self, v: String) -> Result<Strict, E> {
        Ok(Strict(Value::String(v)))
    }
    fn visit_unit<E>(self) -> Result<Strict, E> {
        Ok(Strict(Value::Null))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Strict, A::Error> {
        let mut out = Vec::new();
        while let Some(Strict(v)) = seq.next_element()? {
            out.push(v);
        }
        Ok(Strict(Value::Array(out)))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Strict, A::Error> {
        let mut out = Map::new();
        while let Some(k) = map.next_key::<String>()? {
            if out.contains_key(&k) {
                return Err(de::Error::custom("duplicate key"));
            }
            let Strict(v) = map.next_value()?;
            out.insert(k, v);
        }
        Ok(Strict(Value::Object(out)))
    }
}

fn json_path(prefix: &str, key: &str) -> String {
    let plain = !key.is_empty() && !key.contains(['.', '[', ']', '"']);
    if plain {
        if prefix.is_empty() {
            key.to_string()
        } else {
            format!("{prefix}.{key}")
        }
    } else {
        let quoted = serde_json::to_string(key).unwrap_or_default();
        format!("{prefix}[{quoted}]")
    }
}

fn flatten(prefix: &str, v: &Value, out: &mut Vec<Field>) {
    let name = if prefix.is_empty() { "$" } else { prefix };
    match v {
        Value::Object(m) if m.is_empty() => push(out, "json", name, "{}"),
        Value::Object(m) => {
            for (k, x) in m {
                flatten(&json_path(prefix, k), x, out);
            }
        }
        Value::Array(a) if a.is_empty() => push(out, "json", name, "[]"),
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                flatten(&format!("{prefix}[{i}]"), x, out);
            }
        }
        Value::String(s) => push(out, "json", name, s),
        other => push(out, "json", name, &other.to_string()),
    }
}

fn opaque(mut fields: Vec<Field>, reason: &'static str) -> Decoded {
    fields.retain(|f| f.source != "form" && f.source != "json");
    Decoded {
        fields,
        opaque: true,
        opaque_reason: Some(reason),
    }
}

/// Human-readable fields of a canonical request: query, bound headers,
/// body. Opaque when any part cannot be shown faithfully.
pub fn decode_fields(req: &CanonicalRequest) -> Decoded {
    let mut fields = Vec::new();
    let url = match Url::parse(&req.url) {
        Ok(u) => u,
        Err(_) => return opaque(fields, "bad_url"),
    };
    if let Some(q) = url.query() {
        match form_pairs(q.as_bytes()) {
            Some(pairs) => pairs
                .iter()
                .for_each(|(k, v)| push(&mut fields, "query", k, v)),
            None => return opaque(fields, "not_utf8"),
        }
    }
    for (n, v) in &req.headers {
        push(&mut fields, "header", n, v);
    }
    if req.body.is_empty() {
        return Decoded {
            fields,
            opaque: false,
            opaque_reason: None,
        };
    }
    if req
        .header("content-encoding")
        .is_some_and(|e| !e.eq_ignore_ascii_case("identity"))
    {
        return opaque(fields, "content_encoded");
    }
    let Some(ct) = req.header("content-type") else {
        return opaque(fields, "missing_content_type");
    };
    let mut parts = ct.split(';');
    let media = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    for param in parts {
        let mut kv = param.splitn(2, '=');
        let k = kv.next().unwrap_or("").trim().to_ascii_lowercase();
        let v = kv.next().unwrap_or("").trim().trim_matches('"');
        if k == "charset" && !v.eq_ignore_ascii_case("utf-8") && !v.eq_ignore_ascii_case("utf8") {
            return opaque(fields, "unsupported_charset");
        }
    }
    if media == "application/x-www-form-urlencoded" {
        match form_pairs(&req.body) {
            Some(pairs) => pairs
                .iter()
                .for_each(|(k, v)| push(&mut fields, "form", k, v)),
            None => return opaque(fields, "not_utf8"),
        }
    } else if media == "application/json" || media.ends_with("+json") {
        let Ok(text) = std::str::from_utf8(&req.body) else {
            return opaque(fields, "not_utf8");
        };
        match serde_json::from_str::<Strict>(text) {
            Ok(Strict(v)) => flatten("", &v, &mut fields),
            Err(_) => return opaque(fields, "json_duplicate_or_invalid"),
        }
    } else {
        return opaque(fields, "unsupported_content_type");
    }
    Decoded {
        fields,
        opaque: false,
        opaque_reason: None,
    }
}

// ---------------------------------------------------------------------------
// Hold policy
// ---------------------------------------------------------------------------

pub fn is_safe_method(method: &str) -> bool {
    matches!(method, "GET" | "HEAD" | "OPTIONS")
}

/// Non-safe methods are always held; safe ones only inside an arm window.
pub fn is_held(method: &str, armed: bool) -> bool {
    armed || !is_safe_method(&method.to_ascii_uppercase())
}

// ---------------------------------------------------------------------------
// Approval authority
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalMode {
    /// The human approved the decoded field summary.
    Fields,
    /// The human approved the raw digest of an opaque request.
    RawDigest,
}

impl ApprovalMode {
    pub fn tag(self) -> &'static str {
        match self {
            ApprovalMode::Fields => "f",
            ApprovalMode::RawDigest => "r",
        }
    }
}

#[cfg(test)]
#[derive(Debug, Clone)]
pub struct Approval {
    pub token: String,
    pub idempotency_key: String,
}

#[derive(Debug, Clone)]
pub struct Verified {
    pub digest: String,
    pub label: String,
    pub expires_at_ms: u64,
    pub idempotency_key: String,
}

#[derive(Debug, Clone)]
pub struct Preview {
    pub held: bool,
    pub digest: String,
    pub decoded: Decoded,
}

fn idempotency_key(digest: &str, nonce_hex: &str) -> String {
    sha256_hex(format!("nexus-consent-idem/v1|{digest}|{nonce_hex}").as_bytes())
}

/// Method and address: facts from the request itself, not an agent's words.
fn ask_label(req: &CanonicalRequest) -> String {
    let place = req.url.split(['?', '#']).next().unwrap_or("");
    let label: String = format!("{} {place}", req.method);
    label.chars().take(200).collect::<String>().trim().into()
}

pub struct ConsentAuthority {
    /// Random name of this process. A signed approval carries it, so it can
    /// not outlive the `consumed` list below.
    session: [u8; 32],
    /// digest -> opaque flag, for digests a human has been shown.
    previewed: HashMap<String, bool>,
    previewed_order: VecDeque<String>,
    /// Digests whose request file is already on disk.
    asked: HashSet<String>,
    /// idempotency key -> token expiry (pruned once expired).
    consumed: HashMap<String, u64>,
    armed_until_ms: u64,
    /// Stands in for the person in tests of what happens after the yes.
    #[cfg(test)]
    test_signer: Option<human_approval::SigningKey>,
}

impl Default for ConsentAuthority {
    fn default() -> Self {
        Self::new()
    }
}

impl ConsentAuthority {
    pub fn new() -> Self {
        let mut session = [0u8; 32];
        SystemRandom::new().fill(&mut session).expect("system rng");
        ConsentAuthority {
            session,
            previewed: HashMap::new(),
            previewed_order: VecDeque::new(),
            asked: HashSet::new(),
            consumed: HashMap::new(),
            armed_until_ms: 0,
            #[cfg(test)]
            test_signer: None,
        }
    }

    pub fn arm(&mut self, now: u64, ttl_ms: u64) -> Result<u64, CErr> {
        if ttl_ms == 0 || ttl_ms > MAX_ARM_MS {
            return Err("CONSENT_BAD_TTL");
        }
        self.armed_until_ms = now + ttl_ms;
        Ok(self.armed_until_ms)
    }

    pub fn armed(&self, now: u64) -> bool {
        now < self.armed_until_ms
    }

    /// Decodes and records the digest as shown, so it may be approved.
    pub fn preview(&mut self, req: &CanonicalRequest, now: u64) -> Preview {
        let digest = req.digest();
        let decoded = decode_fields(req);
        if self
            .previewed
            .insert(digest.clone(), decoded.opaque)
            .is_none()
        {
            self.previewed_order.push_back(digest.clone());
            while self.previewed_order.len() > MAX_PREVIEWED {
                if let Some(old) = self.previewed_order.pop_front() {
                    self.previewed.remove(&old);
                    self.asked.remove(&old);
                }
            }
        }
        Preview {
            held: is_held(&req.method, self.armed(now)),
            digest,
            decoded,
        }
    }

    /// Checks what a person may be asked to approve. This makes no approval:
    /// only the root command of `human_approval` can sign one.
    fn askable(
        &self,
        digest: &str,
        label: &str,
        ttl_ms: u64,
        mode: ApprovalMode,
    ) -> Result<(), CErr> {
        if !is_digest_hex(digest) {
            return Err("CONSENT_BAD_DIGEST");
        }
        if !consent_request::label_ok(label) {
            return Err("CONSENT_BAD_LABEL");
        }
        if ttl_ms == 0 || ttl_ms > MAX_TTL_MS {
            return Err("CONSENT_BAD_TTL");
        }
        let opaque = *self.previewed.get(digest).ok_or("CONSENT_NOT_PREVIEWED")?;
        if opaque && mode != ApprovalMode::RawDigest {
            return Err("CONSENT_OPAQUE_REQUIRES_RAW");
        }
        Ok(())
    }

    /// Test stand-in for the person: same checks and same token as the real
    /// way, signed with a key that exists only in this test.
    #[cfg(test)]
    pub fn issue_approval(
        &mut self,
        digest: &str,
        label: &str,
        ttl_ms: u64,
        mode: ApprovalMode,
        now: u64,
    ) -> Result<Approval, CErr> {
        self.askable(digest, label, ttl_ms, mode)?;
        let key = self
            .test_signer
            .get_or_insert_with(human_approval::SigningKey::throwaway);
        let mut nonce = [0u8; 16];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| "CONSENT_INTERNAL")?;
        let expires_at_ms = now + ttl_ms;
        Ok(Approval {
            token: consent_request::sign_token(
                key,
                &self.session,
                digest,
                label,
                mode,
                expires_at_ms,
                &nonce,
            ),
            idempotency_key: idempotency_key(digest, &hex(&nonce)),
        })
    }

    fn signature_ok(&self, key_id: &str, message: &[u8], sig: &[u8]) -> Result<bool, CErr> {
        #[cfg(test)]
        if let Some(k) = &self.test_signer {
            return Ok(k.verifier().verify(key_id, message, sig));
        }
        let verifier =
            human_approval::load_trusted_verifier().map_err(|_| "CONSENT_NO_APPROVER")?;
        Ok(verifier.verify(key_id, message, sig))
    }

    /// Checks a token against a request without consuming it.
    pub fn verify(&self, token: &str, req: &CanonicalRequest, now: u64) -> Result<Verified, CErr> {
        const BAD: CErr = "CONSENT_TOKEN_INVALID";
        let parts: Vec<&str> = token.split('.').collect();
        let [prefix, digest, exp, mode, nonce_hex, label_hex, key_id, sig] = parts[..] else {
            return Err(BAD);
        };
        if prefix != consent_request::TOKEN_PREFIX || !is_digest_hex(digest) {
            return Err(BAD);
        }
        // The signature covers the text before the key id, not a re-reading
        // of it: another spelling would count as another, unused approval.
        let body = &token[..token.len() - key_id.len() - sig.len() - 2];
        let sig = human_approval::unhex(sig).ok_or(BAD)?;
        if !self.signature_ok(key_id, &consent_request::message(&self.session, body), &sig)? {
            return Err(BAD);
        }
        let expires_at_ms: u64 = exp.parse().map_err(|_| BAD)?;
        let mode = match mode {
            "f" => ApprovalMode::Fields,
            "r" => ApprovalMode::RawDigest,
            _ => return Err(BAD),
        };
        let label = String::from_utf8(unhex(label_hex).ok_or(BAD)?).map_err(|_| BAD)?;
        if req.digest() != digest {
            return Err("CONSENT_DIGEST_MISMATCH");
        }
        if now >= expires_at_ms {
            return Err("CONSENT_EXPIRED");
        }
        if mode == ApprovalMode::Fields && decode_fields(req).opaque {
            return Err("CONSENT_OPAQUE_REQUIRES_RAW");
        }
        let key = idempotency_key(digest, nonce_hex);
        if self.consumed.contains_key(&key) {
            return Err("CONSENT_REPLAYED");
        }
        Ok(Verified {
            digest: digest.to_string(),
            label,
            expires_at_ms,
            idempotency_key: key,
        })
    }

    /// Puts a previewed request where the person's root command reads it, and
    /// says how to approve it. Once that has happened, the answer also holds
    /// the signed token. Nothing in here can approve anything.
    pub fn ask_human(&mut self, req: &CanonicalRequest, now: u64) -> Value {
        let digest = req.digest();
        let ask = ConsentRequest {
            session: self.session,
            label: ask_label(req),
            ttl_ms: ASK_TTL_MS,
            request: req.clone(),
        };
        let Some(code) = ask.code() else {
            return Value::Null;
        };
        if let Err(e) = self.askable(&digest, &ask.label, ask.ttl_ms, ask.mode()) {
            return json!({ "error": e });
        }
        let Some(user) = files::User::me() else {
            return json!({ "error": "HUMAN_USER_UNKNOWN" });
        };
        const KIND: &str = consent_request::KIND;
        if !self.asked.contains(&digest) {
            let saved = ask
                .encode()
                .and_then(|b| files::write(&user, files::PENDING, KIND, &code, &b));
            if let Err(r) = saved {
                return json!({ "error": r.code });
            }
            self.asked.insert(digest);
        }
        let token = files::read(&user, files::SIGNED, KIND, &code, files::MAX_APPROVAL)
            .ok()
            .and_then(|b| serde_json::from_slice::<ConsentApprovalFile>(&b).ok())
            .map(|f| f.token)
            .filter(|t| self.verify(t, req, now).is_ok());
        json!({
            "code": code,
            "humanCommand": format!("sudo -k nexus approve consent {code}"),
            "approved": token.is_some(),
            "token": token,
        })
    }

    /// The request is gone or sent: its files are of no more use, and they
    /// may hold private values.
    pub fn done_with(&mut self, digest: &str) {
        if self.asked.remove(digest) {
            if let (Some(user), Some(d)) = (files::User::me(), human_approval::unhex32(digest)) {
                files::forget(
                    &user,
                    consent_request::KIND,
                    &human_approval::short_code(&d),
                );
            }
        }
    }

    /// Verifies and marks the approval used. Single use.
    pub fn verify_and_consume(
        &mut self,
        token: &str,
        req: &CanonicalRequest,
        now: u64,
    ) -> Result<Verified, CErr> {
        let v = self.verify(token, req, now)?;
        // An expired token can never verify again, so its entry is moot.
        self.consumed.retain(|_, exp| *exp > now);
        self.consumed
            .insert(v.idempotency_key.clone(), v.expires_at_ms);
        Ok(v)
    }

    /// Undo a consumption whose request provably never left.
    fn release(&mut self, idempotency_key: &str) {
        self.consumed.remove(idempotency_key);
    }
}

// ---------------------------------------------------------------------------
// Sender (loopback fixtures only)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct SendOutcome {
    pub status: u16,
    pub idempotency_key: String,
    pub digest: String,
    pub label: String,
}

fn loopback_target(url: &Url) -> Result<SocketAddr, CErr> {
    if url.scheme() != "http" {
        return Err("CONSENT_TARGET_NOT_LOOPBACK");
    }
    let ip: IpAddr = match url.host() {
        Some(url::Host::Ipv4(v4)) => IpAddr::V4(v4),
        Some(url::Host::Ipv6(v6)) => IpAddr::V6(v6),
        Some(url::Host::Domain(d)) if d.eq_ignore_ascii_case("localhost") => {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        }
        _ => return Err("CONSENT_TARGET_NOT_LOOPBACK"),
    };
    if !ip.is_loopback() {
        return Err("CONSENT_TARGET_NOT_LOOPBACK");
    }
    let port = url.port_or_known_default().ok_or("CONSENT_BAD_URL")?;
    Ok(SocketAddr::new(ip, port))
}

fn wire_bytes(req: &CanonicalRequest, url: &Url, idem: &str) -> Vec<u8> {
    let target = &url[Position::BeforePath..Position::AfterQuery];
    let host = match url.port() {
        Some(p) => format!("{}:{p}", url.host_str().unwrap_or("")),
        None => url.host_str().unwrap_or("").to_string(),
    };
    let mut head = format!(
        "{} {target} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Length: {}\r\nIdempotency-Key: {idem}\r\n",
        req.method,
        req.body.len()
    );
    for (n, v) in &req.headers {
        head.push_str(&format!("{n}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let mut out = head.into_bytes();
    out.extend_from_slice(&req.body);
    out
}

fn parse_status(resp: &[u8]) -> Option<u16> {
    let line_end = resp.windows(2).position(|w| w == b"\r\n")?;
    let line = std::str::from_utf8(&resp[..line_end]).ok()?;
    let mut it = line.split(' ');
    if !it.next()?.starts_with("HTTP/1.") {
        return None;
    }
    let code: u16 = it.next()?.parse().ok()?;
    (100..=599).contains(&code).then_some(code)
}

/// Ledger steps the sender needs; split out so the process-global
/// authority is locked only for these steps, never across network I/O.
enum Step<'a> {
    Consume,
    Release(&'a str),
}

/// Verify the token against `req`, consume it, and send the exact
/// canonical bytes once to a loopback target. Library entry point for
/// callers that own their authority (paybridge, tests); the JSONL op
/// uses the process-global authority through the same `send_with`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn send_once(
    auth: &mut ConsentAuthority,
    token: &str,
    req: &CanonicalRequest,
    now: u64,
    timeout_ms: u64,
) -> Result<SendOutcome, CErr> {
    send_with(req, timeout_ms, &mut |step| match step {
        Step::Consume => auth.verify_and_consume(token, req, now).map(Some),
        Step::Release(k) => {
            auth.release(k);
            Ok(None)
        }
    })
}

fn send_with(
    req: &CanonicalRequest,
    timeout_ms: u64,
    ledger: &mut dyn FnMut(Step) -> Result<Option<Verified>, CErr>,
) -> Result<SendOutcome, CErr> {
    let url = Url::parse(&req.url).map_err(|_| "CONSENT_BAD_URL")?;
    // Refuse a non-loopback target before the token is touched.
    let addr = loopback_target(&url)?;
    let v = ledger(Step::Consume)?.ok_or("CONSENT_INTERNAL")?;
    let timeout = Duration::from_millis(timeout_ms.clamp(50, 120_000));
    let mut stream = match TcpStream::connect_timeout(&addr, timeout) {
        Ok(s) => s,
        Err(_) => {
            // Nothing left this host: the approval stays usable.
            ledger(Step::Release(&v.idempotency_key))?;
            return Err("CONSENT_SEND_UNREACHABLE");
        }
    };
    // From here bytes may have flowed: the approval stays consumed.
    const UNKNOWN: CErr = "CONSENT_SEND_OUTCOME_UNKNOWN";
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|_| UNKNOWN)?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|_| UNKNOWN)?;
    stream
        .write_all(&wire_bytes(req, &url, &v.idempotency_key))
        .map_err(|_| UNKNOWN)?;
    let mut resp = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                resp.extend_from_slice(&buf[..n]);
                if resp.len() >= MAX_RESPONSE {
                    break;
                }
            }
            Err(_) if parse_status(&resp).is_some() => break,
            Err(_) => return Err(UNKNOWN),
        }
    }
    let status = parse_status(&resp).ok_or(UNKNOWN)?;
    Ok(SendOutcome {
        status,
        idempotency_key: v.idempotency_key,
        digest: v.digest,
        label: v.label,
    })
}

// ---------------------------------------------------------------------------
// JSONL ops (engine hook)
// ---------------------------------------------------------------------------

fn authority() -> &'static Mutex<ConsentAuthority> {
    static AUTH: OnceLock<Mutex<ConsentAuthority>> = OnceLock::new();
    AUTH.get_or_init(|| Mutex::new(ConsentAuthority::new()))
}

/// Runs `f` against the per-process authority (consent_hold.rs uses
/// it to preview and consume against browser-held requests, so CLI and
/// browser approvals share one key and one consumed ledger).
pub(crate) fn with_authority<R>(f: impl FnOnce(&mut ConsentAuthority) -> R) -> Result<R, CErr> {
    let mut auth = authority().lock().map_err(|_| "CONSENT_INTERNAL")?;
    Ok(f(&mut auth))
}

type OpErr = (&'static str, String);

fn op_err(code: &'static str) -> OpErr {
    let msg = match code {
        "CONSENT_DIGEST_MISMATCH" => "Request differs from the approved bytes",
        "CONSENT_REPLAYED" => "Approval already used",
        "CONSENT_EXPIRED" => "Approval expired",
        "CONSENT_TOKEN_INVALID" => "Approval token is not valid",
        "CONSENT_OPAQUE_REQUIRES_RAW" => "Opaque request needs raw-digest approval",
        "CONSENT_HUMAN_ONLY" => {
            "Only a person can approve, with the command that consent_preview or consent_held gives"
        }
        "CONSENT_NO_APPROVER" => {
            "No trusted approver key; a person must run: sudo -k nexus approve init"
        }
        "CONSENT_TARGET_NOT_LOOPBACK" => "Send target must be http loopback",
        "CONSENT_SEND_UNREACHABLE" => "Receiver unreachable; nothing was sent",
        "CONSENT_SEND_OUTCOME_UNKNOWN" => "Send outcome unknown; not retried",
        _ => "Consent operation refused",
    };
    (code, msg.to_string())
}

fn lock() -> Result<std::sync::MutexGuard<'static, ConsentAuthority>, OpErr> {
    authority().lock().map_err(|_| op_err("CONSENT_INTERNAL"))
}

fn req_str<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<&'a str, OpErr> {
    obj.get(key)
        .and_then(Value::as_str)
        .ok_or(("MISSING_PARAM", format!("Missing string param \"{key}\"")))
}

fn req_u64(obj: &Map<String, Value>, key: &str) -> Result<u64, OpErr> {
    obj.get(key)
        .and_then(Value::as_u64)
        .ok_or(("MISSING_PARAM", format!("Missing integer param \"{key}\"")))
}

fn malformed(m: &str) -> OpErr {
    ("MALFORMED_INPUT", m.to_string())
}

fn request_from_json(v: Option<&Value>) -> Result<(CanonicalRequest, Vec<String>), OpErr> {
    let obj = v.and_then(Value::as_object).ok_or((
        "MISSING_PARAM",
        "Missing object param \"request\"".to_string(),
    ))?;
    let method = req_str(obj, "method")?;
    let url = req_str(obj, "url")?;
    let mut headers = Vec::new();
    match obj.get("headers") {
        None | Some(Value::Null) => {}
        Some(Value::Object(m)) => {
            for (k, val) in m {
                let s = val
                    .as_str()
                    .ok_or_else(|| malformed("Header values must be strings"))?;
                headers.push((k.clone(), s.to_string()));
            }
        }
        Some(Value::Array(a)) => {
            for pair in a {
                match pair.as_array().map(Vec::as_slice) {
                    Some([Value::String(n), Value::String(val)]) => {
                        headers.push((n.clone(), val.clone()))
                    }
                    _ => return Err(malformed("Header pairs must be [name, value] strings")),
                }
            }
        }
        Some(_) => return Err(malformed("headers must be an object or array")),
    }
    let mut bind = Vec::new();
    if let Some(b) = obj.get("bindHeaders") {
        let arr = b
            .as_array()
            .ok_or_else(|| malformed("bindHeaders must be an array"))?;
        for n in arr {
            let s = n
                .as_str()
                .ok_or_else(|| malformed("bindHeaders must be strings"))?;
            bind.push(s.to_string());
        }
    }
    let body = match (obj.get("body"), obj.get("bodyHex")) {
        (Some(_), Some(_)) => return Err(malformed("Give body or bodyHex, not both")),
        (Some(b), None) => b
            .as_str()
            .ok_or_else(|| malformed("body must be a string"))?
            .as_bytes()
            .to_vec(),
        (None, Some(hx)) => hx
            .as_str()
            .and_then(unhex)
            .ok_or_else(|| malformed("bodyHex must be hex"))?,
        (None, None) => Vec::new(),
    };
    CanonicalRequest::new(method, url, &headers, &bind, body).map_err(op_err)
}

fn fields_json(d: &Decoded) -> Value {
    Value::Array(
        d.fields
            .iter()
            .map(|f| json!({"source": f.source, "name": f.name, "value": f.value}))
            .collect(),
    )
}

/// Engine dispatch for `consent_preview`, `consent_approve` (refused),
/// `consent_send` and `consent_arm`.
pub fn handle_op(op: &str, obj: &Map<String, Value>, timeout_ms: u64) -> Result<Value, OpErr> {
    let now = now_ms();
    match op {
        "consent_preview" => {
            let (req, dropped) = request_from_json(obj.get("request"))?;
            let mut auth = lock()?;
            let p = auth.preview(&req, now);
            let headers: Vec<Value> = req.headers.iter().map(|(n, v)| json!([n, v])).collect();
            Ok(json!({
                "held": p.held,
                "armed": auth.armed(now),
                "digest": p.digest,
                "opaque": p.decoded.opaque,
                "opaqueReason": p.decoded.opaque_reason,
                "approvable": if p.decoded.opaque { "raw_digest_only" } else { "fields" },
                "fields": fields_json(&p.decoded),
                "approval": auth.ask_human(&req, now),
                "droppedHeaders": dropped,
                "canonical": {
                    "method": req.method,
                    "url": req.url,
                    "headers": headers,
                    "bodyBytes": req.body.len(),
                },
            }))
        }
        // Kept as an op only so that callers get a clear answer. No face of
        // the engine can approve: see `human_approval`.
        "consent_approve" => Err(op_err("CONSENT_HUMAN_ONLY")),
        "consent_send" => {
            let token = req_str(obj, "token")?.to_string();
            let (req, _) = request_from_json(obj.get("request"))?;
            let out = send_with(&req, timeout_ms, &mut |step| {
                let mut auth = authority().lock().map_err(|_| "CONSENT_INTERNAL")?;
                match step {
                    Step::Consume => auth.verify_and_consume(&token, &req, now).map(Some),
                    Step::Release(k) => {
                        auth.release(k);
                        Ok(None)
                    }
                }
            })
            .map_err(op_err)?;
            lock()?.done_with(&out.digest);
            Ok(json!({
                "sent": true,
                "status": out.status,
                "digest": out.digest,
                "idempotencyKey": out.idempotency_key,
                "label": out.label,
            }))
        }
        "consent_arm" => {
            let ttl = req_u64(obj, "ttlMs")?;
            let until = lock()?.arm(now, ttl).map_err(op_err)?;
            Ok(json!({"armedUntilMs": until}))
        }
        _ => Err((
            "UNSUPPORTED_OP",
            "Unsupported consent operation".to_string(),
        )),
    }
}

#[cfg(test)]
#[path = "consent_tests.rs"]
mod tests;

/// A person's yes for the engine tests, through the shared authority.
#[cfg(test)]
pub fn test_approve(digest: &str, label: &str, ttl_ms: u64) -> Approval {
    with_authority(|a| a.issue_approval(digest, label, ttl_ms, ApprovalMode::Fields, now_ms()))
        .unwrap()
        .unwrap()
}
