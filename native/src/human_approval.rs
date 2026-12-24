//! Approval by a person, checked by the engine and never made by it.
//!
//! The agent works as the person's own user: it can open a terminal, read
//! that user's files and type any code. So the signing key belongs to root
//! and is used only by `sudo -k nexus ...`, which needs the person's
//! password. This process holds the PUBLIC key and can only check.
//!
//! - `keys`: where the key pair lives and when the public half is trusted
//! - `files`: requests and approvals in the user's own directory
//! - `host`: is sudo really protected, can this binary be trusted
//! - `command`: the root commands that show the text and sign
//! - `bundle_request`: a browser permission and the signature on it
//! - `payment_request`: one payment, or the money of an unclear one
//! - `standing`: a yes that stays, for a site, a ticket plan or the library
//! - `plan_json`: strict JSON for a `RunPlan`
//! - `runs`: opens an approved run and keeps its audit file
//!
//! docs/HUMAN-APPROVAL.md says what this does not protect against.

use crate::tradecore::{
    grant::{self, ApprovalVerifier},
    types::{Digest, Refusal},
};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

pub mod bundle_request;
pub mod command;
pub mod consent_request;
pub mod files;
mod host;
pub mod keys;
pub mod payment_request;
pub mod plan_json;
pub mod runs;
pub mod standing;

pub use keys::{load_trusted_verifier, SigningKey};

/// Hex characters of the short code a person reads and types.
pub const CODE_LEN: usize = 8;

pub fn sha256(data: &[u8]) -> Digest {
    let mut out = [0u8; 32];
    out.copy_from_slice(ring::digest::digest(&ring::digest::SHA256, data).as_ref());
    out
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Lowercase hex only: a second spelling of the same bytes is refused.
pub fn unhex(s: &str) -> Option<Vec<u8>> {
    let nibble = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    let (pairs, rest) = s.as_bytes().as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    pairs
        .iter()
        .map(|p| Some(nibble(p[0])? << 4 | nibble(p[1])?))
        .collect()
}

pub fn unhex32(s: &str) -> Option<Digest> {
    unhex(s)?.try_into().ok()
}

/// The code for a digest: also the only part of a pending file's name that
/// comes from outside, so it must stay plain hex.
pub fn short_code(digest: &Digest) -> String {
    hex(&digest[..CODE_LEN / 2])
}

/// `typed` is the code of `digest`, or any longer beginning of it.
pub fn exact_code(typed: &str, digest: &Digest) -> bool {
    typed.len() >= CODE_LEN && hex(digest).starts_with(typed)
}

pub fn text(r: Refusal) -> String {
    format!("{}: {}", r.code, r.detail)
}

pub struct PublicKeyVerifier {
    key_id: String,
    public_key: Vec<u8>,
}

impl PublicKeyVerifier {
    pub fn new(key_id: String, public_key: Vec<u8>) -> Self {
        Self { key_id, public_key }
    }
}

impl std::fmt::Debug for PublicKeyVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PublicKeyVerifier({})", self.key_id)
    }
}

impl ApprovalVerifier for PublicKeyVerifier {
    fn verify(&self, key_id: &str, message: &[u8], sig: &[u8]) -> bool {
        key_id == self.key_id
            && ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &self.public_key)
                .verify(message, sig)
                .is_ok()
    }
}

/// The one spelling of a file's path. The file itself need not exist yet.
fn full_path(file: &std::path::Path) -> Option<String> {
    let dir = file.parent().filter(|d| !d.as_os_str().is_empty());
    let dir = std::fs::canonicalize(dir.unwrap_or(std::path::Path::new("."))).ok()?;
    Some(dir.join(file.file_name()?).to_str()?.to_string())
}

/// `Err` when this machine has no approver that can be trusted.
fn signed_by_person(key_id: &str, message: &[u8], signature: &[u8]) -> Result<bool, String> {
    #[cfg(test)]
    if tests::shared_key()
        .verifier()
        .verify(key_id, message, signature)
    {
        return Ok(true);
    }
    Ok(load_trusted_verifier()?.verify(key_id, message, signature))
}

/// The approval file for a whole run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunApprovalFile {
    pub plan_digest: String,
    pub run_id: String,
    pub key_id: String,
    pub signature: String,
}

impl RunApprovalFile {
    pub fn sign(plan: &grant::RunPlan, key: &SigningKey) -> Result<Self, Refusal> {
        Ok(Self {
            plan_digest: hex(&plan.digest(sha256)),
            run_id: plan.run_id.clone(),
            key_id: key.key_id().to_string(),
            signature: hex(&key.sign(&grant::signing_message(plan)?)),
        })
    }

    /// Strict decode. The signature itself is checked by `RunGrant::open`.
    pub fn decode(bytes: &[u8]) -> Result<grant::Approval, Refusal> {
        let bad = || Refusal::new("HUMAN_APPROVAL_INVALID", "not an approval file");
        let f: Self = serde_json::from_slice(bytes).map_err(|_| bad())?;
        Ok(grant::Approval {
            plan_digest: unhex32(&f.plan_digest).ok_or_else(bad)?,
            run_id: f.run_id,
            approver_key_id: f.key_id,
            signature: unhex(&f.signature)
                .filter(|s| s.len() == 64)
                .ok_or_else(bad)?,
        })
    }
}

#[cfg(test)]
pub mod tests;
