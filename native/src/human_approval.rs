//! Human approval for whole plans: the crypto half of `tradecore::grant`.
//!
//! The private key belongs to root and is used only by a command the person
//! runs with their password. This process holds the PUBLIC key and can only
//! check approvals, never make one. The public key file and its directory
//! must also be root-owned, or an agent running as the same user could swap
//! in its own key.
#![allow(dead_code)]

use crate::tradecore::{grant::ApprovalVerifier, types::Digest};

pub const KEY_DIR: &str = "/etc/nexus";

pub fn sha256(data: &[u8]) -> Digest {
    let mut out = [0u8; 32];
    out.copy_from_slice(ring::digest::digest(&ring::digest::SHA256, data).as_ref());
    out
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

impl ApprovalVerifier for PublicKeyVerifier {
    fn verify(&self, key_id: &str, message: &[u8], sig: &[u8]) -> bool {
        key_id == self.key_id
            && ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &self.public_key)
                .verify(message, sig)
                .is_ok()
    }
}
