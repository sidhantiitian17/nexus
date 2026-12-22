//! One held request, shown to a person and signed for one use.
//!
//! The signature covers a domain of its own, the engine process that holds
//! the request, and the text of the token: digest, expiry, mode, nonce and
//! label. So it fits no other request, process or kind of approval.

use super::{hex, sha256, short_code, unhex, unhex32, SigningKey};
use crate::consent::{decode_fields, ApprovalMode, CanonicalRequest, MAX_TTL_MS};
use crate::tradecore::types::{Canon, Digest, Refusal};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

pub const KIND: &str = "consent";
pub const TOKEN_PREFIX: &str = "cst2";
const DOMAIN: &str = "nexus.consent.approval.v1";
const MAX_LABEL: usize = 200;

fn bad(detail: impl Into<String>) -> Refusal {
    Refusal::new("HUMAN_PENDING_INVALID", detail)
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FileJson {
    version: u8,
    session: String,
    digest: String,
    label: String,
    ttl_ms: u64,
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body_hex: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsentRequest {
    /// Random name of the engine process that holds the request. An approval
    /// dies with that process, because its list of used approvals does too.
    pub session: Digest,
    pub label: String,
    pub ttl_ms: u64,
    pub request: CanonicalRequest,
}

/// What the root command writes back for the engine.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConsentApprovalFile {
    pub digest: String,
    pub expires_at_ms: u64,
    pub token: String,
}

pub fn message(session: &Digest, body: &str) -> Vec<u8> {
    Canon::new(DOMAIN)
        .bytes(session)
        .str(body)
        .as_bytes()
        .to_vec()
}

pub fn label_ok(label: &str) -> bool {
    !label.is_empty() && label.trim() == label && label.chars().count() <= MAX_LABEL
}

/// The only place that makes a consent token.
pub fn sign_token(
    key: &SigningKey,
    session: &Digest,
    digest: &str,
    label: &str,
    mode: ApprovalMode,
    expires_at_ms: u64,
    nonce: &[u8; 16],
) -> String {
    let body = format!(
        "{TOKEN_PREFIX}.{digest}.{expires_at_ms}.{}.{}.{}",
        mode.tag(),
        hex(nonce),
        hex(label.as_bytes())
    );
    let sig = key.sign(&message(session, &body));
    format!("{body}.{}.{}", key.key_id(), hex(&sig))
}

impl ConsentRequest {
    pub fn code(&self) -> Option<String> {
        Some(short_code(&unhex32(&self.request.digest())?))
    }

    pub fn encode(&self) -> Result<Vec<u8>, Refusal> {
        let r = &self.request;
        serde_json::to_vec(&FileJson {
            version: 1,
            session: hex(&self.session),
            digest: r.digest(),
            label: self.label.clone(),
            ttl_ms: self.ttl_ms,
            method: r.method.clone(),
            url: r.url.clone(),
            headers: r.headers.clone(),
            body_hex: hex(&r.body),
        })
        .map_err(|e| bad(e.to_string()))
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Refusal> {
        let f: FileJson = serde_json::from_slice(bytes).map_err(|e| bad(e.to_string()))?;
        let body = unhex(&f.body_hex).ok_or_else(|| bad("bad body"))?;
        let names: Vec<String> = f.headers.iter().map(|(n, _)| n.clone()).collect();
        let (request, _) = CanonicalRequest::new(&f.method, &f.url, &f.headers, &names, body)
            .map_err(|code| bad(code.to_string()))?;
        // Rebuilt, not believed: what is shown must be what gets signed.
        let same = request.method == f.method
            && request.url == f.url
            && request.headers == f.headers
            && request.digest() == f.digest;
        if f.version != 1 || !same {
            return Err(bad("the request does not match its fingerprint"));
        }
        if !label_ok(&f.label) || !(1..=MAX_TTL_MS).contains(&f.ttl_ms) {
            return Err(bad("bad label or lifetime"));
        }
        Ok(Self {
            session: unhex32(&f.session).ok_or_else(|| bad("bad session"))?,
            label: f.label,
            ttl_ms: f.ttl_ms,
            request,
        })
    }

    pub fn mode(&self) -> ApprovalMode {
        if decode_fields(&self.request).opaque {
            ApprovalMode::RawDigest
        } else {
            ApprovalMode::Fields
        }
    }

    pub fn human_text(&self) -> String {
        let d = decode_fields(&self.request);
        let mut o = String::from(
            "No money limit is checked for this request. Any amount is one of the values below.\n",
        );
        let _ = writeln!(
            o,
            "Send this ONE request, one time, within {} seconds from now:",
            self.ttl_ms / 1000
        );
        let _ = writeln!(o, "    {} {}", self.request.method, self.request.url);
        for f in &d.fields {
            let _ = writeln!(o, "    {} {:?} = {:?}", f.source, f.name, f.value);
        }
        if let Some(why) = d.opaque_reason {
            let _ = writeln!(
                o,
                "WARNING: {} bytes of content CANNOT BE SHOWN ({why}). Say yes only if you know \
                 what they are. Fingerprint of the content: {}",
                self.request.body.len(),
                hex(&sha256(&self.request.body))
            );
        } else if d.fields.is_empty() {
            o.push_str("    sends no fields\n");
        }
        let _ = writeln!(o, "Request fingerprint: {}", self.request.digest());
        o
    }

    pub fn sign(
        &self,
        key: &SigningKey,
        now_ms: u64,
        nonce: &[u8; 16],
    ) -> Result<ConsentApprovalFile, Refusal> {
        let digest = self.request.digest();
        let expires_at_ms = now_ms
            .checked_add(self.ttl_ms)
            .ok_or_else(|| bad("bad lifetime"))?;
        Ok(ConsentApprovalFile {
            token: sign_token(
                key,
                &self.session,
                &digest,
                &self.label,
                self.mode(),
                expires_at_ms,
                nonce,
            ),
            expires_at_ms,
            digest,
        })
    }
}
