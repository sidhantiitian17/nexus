//! One payment that waits for a person, and the money of an unclear payment
//! that someone wants back. Both are signed one by one: a permission bundle
//! only names a site and a limit, never a single payment.
//!
//! The journal file is part of what is signed. It is what makes a payment
//! happen once, so the same approval must not count beside an empty journal.

use super::files::{self, User};
use super::{hex, sha256, short_code, signed_by_person, unhex, SigningKey};
use crate::mandate::ActionMandate;
use crate::paybridge::{format_minor, parse_amount_minor, PayAction, SignedPayment};
use crate::tradecore::types::{Canon, Digest, Refusal};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::path::Path;

pub const KIND: &str = "payment";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "what",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum What {
    Pay {
        action: PayAction,
        revision: u64,
        bundle: String,
        ttl_secs: u64,
    },
    /// Give the money held for an unclear payment back to the limit.
    Release {
        mandate_id: String,
        host: String,
        amount_minor: u64,
        currency: String,
        evidence: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PaymentRequest {
    version: u32,
    journal: String,
    what: What,
}

/// The person's answer, as the root command writes it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PaymentAnswer {
    mandate_id: String,
    expires_unix: u64,
    key_id: String,
    signature: String,
}

/// What the engine or the command line gets back when it asks.
pub enum Asked {
    Approved(SignedPayment),
    /// The command for the person.
    Waiting(String),
}

fn bad(detail: impl Into<String>) -> Refusal {
    Refusal::new("HUMAN_PENDING_INVALID", detail)
}

fn pay_message(journal: &str, m: &ActionMandate) -> Vec<u8> {
    let mut c = Canon::new("nexus.payment.approval.v1");
    c.str(journal).str(&m.id).str(&m.action_hash);
    c.u64(m.revision).u64(m.expires_unix).str(&m.audience);
    c.as_bytes().to_vec()
}

/// Plain words of a host or an id: nothing that could look like our own lines.
fn plain(s: &str) -> bool {
    let ok = |b: u8| b.is_ascii_alphanumeric() || b"-.:[]_".contains(&b);
    !s.is_empty() && s.len() <= 256 && s.bytes().all(ok)
}

impl PaymentRequest {
    pub fn new(journal: &Path, what: What) -> Result<Self, String> {
        Ok(Self {
            version: 1,
            journal: super::full_path(journal).ok_or("PAY_JOURNAL_UNAVAILABLE")?,
            what,
        })
    }

    pub fn digest(&self) -> Digest {
        let mut c = Canon::new("nexus.payment.request.v1");
        c.str(&self.journal);
        match &self.what {
            What::Pay {
                action,
                revision,
                bundle,
                ttl_secs,
            } => c
                .str("pay")
                .str(&action.hash())
                .u64(*revision)
                .str(bundle)
                .u64(*ttl_secs),
            What::Release {
                mandate_id,
                host,
                amount_minor,
                currency,
                evidence,
            } => c
                .str("release")
                .str(mandate_id)
                .str(host)
                .u64(*amount_minor)
                .str(currency)
                .str(evidence),
        };
        sha256(c.as_bytes())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Refusal> {
        let r: Self = serde_json::from_slice(bytes).map_err(|e| bad(e.to_string()))?;
        let (host, currency, id) = match &r.what {
            What::Pay {
                action: a,
                bundle,
                ttl_secs,
                ..
            } => {
                // The amount that is shown must be the one on the page.
                if parse_amount_minor(&a.amount_text, &a.currency) != Ok(a.amount_minor) {
                    return Err(bad("the amount does not match the text on the page"));
                }
                if !(30..=3600).contains(ttl_secs) {
                    return Err(bad("bad lifetime"));
                }
                (&a.host, &a.currency, bundle)
            }
            What::Release {
                host,
                currency,
                mandate_id,
                ..
            } => (host, currency, mandate_id),
        };
        let currency_ok = currency.len() == 3 && currency.bytes().all(|b| b.is_ascii_uppercase());
        if r.version != 1 || !r.journal.starts_with('/') || !currency_ok {
            return Err(bad("not a payment request"));
        }
        if !plain(host) || !plain(id) {
            return Err(bad("bad site or id"));
        }
        Ok(r)
    }

    pub fn human_text(&self) -> String {
        let mut o = String::new();
        match &self.what {
            What::Pay {
                action: a,
                bundle,
                ttl_secs,
                ..
            } => {
                let sum = format!("{} {}", a.currency, format_minor(a.amount_minor));
                let _ = writeln!(o, "Pay {sum}, one time, to the site {}", a.host);
                let _ = writeln!(o, "Within {ttl_secs} seconds from your yes.");
                o.push_str("If the amount, the site or the page changes, nothing is paid.\n");
                let _ = writeln!(o, "Under permission: {bundle}");
                let _ = writeln!(o, "Payment fingerprint: {}", a.hash());
            }
            What::Release {
                mandate_id,
                host,
                amount_minor,
                currency,
                ..
            } => {
                let sum = format!("{currency} {}", format_minor(*amount_minor));
                let _ = writeln!(o, "Count {sum} for {host} as NOT PAID.");
                o.push_str(
                    "Nexus does not know if this money left your account. Look there first. If it \
                     did, the same amount can be spent a second time.\n",
                );
                let _ = writeln!(o, "Payment id: {mandate_id}");
            }
        }
        let _ = writeln!(o, "Kept in: {}", self.journal);
        o
    }

    /// Words of the page or of the asker.
    pub fn claim(&self) -> String {
        match &self.what {
            What::Pay { action: a, .. } => format!(
                "Button on the page: {}\nSign of success on the page: {}\n",
                a.target_label, a.confirm_text
            ),
            What::Release { evidence, .. } => format!("{evidence}\n"),
        }
    }

    pub fn sign(&self, key: &SigningKey, now: u64, nonce: &[u8; 16]) -> PaymentAnswer {
        let (id, expires, message) = match &self.what {
            What::Pay { ttl_secs, .. } => {
                let id = format!("pay-{}", hex(nonce));
                let m = self.mandate(&id, now.saturating_add(*ttl_secs));
                (id, m.expires_unix, pay_message(&self.journal, &m))
            }
            What::Release { mandate_id, .. } => (mandate_id.clone(), 0, self.digest().to_vec()),
        };
        PaymentAnswer {
            mandate_id: id,
            expires_unix: expires,
            key_id: key.key_id().to_string(),
            signature: hex(&key.sign(&message)),
        }
    }

    fn mandate(&self, id: &str, expires_unix: u64) -> ActionMandate {
        let (action_hash, revision, audience) = match &self.what {
            What::Pay {
                action,
                revision,
                bundle,
                ..
            } => (action.hash(), *revision, bundle.clone()),
            What::Release { .. } => Default::default(),
        };
        ActionMandate {
            id: id.to_string(),
            action_hash,
            revision,
            expires_unix,
            audience,
        }
    }

    fn answer(&self, user: &User) -> Option<PaymentAnswer> {
        let code = short_code(&self.digest());
        let bytes = files::read(user, files::SIGNED, KIND, &code, files::MAX_APPROVAL).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn ask(&self, user: &User) -> Result<String, String> {
        let code = short_code(&self.digest());
        let body = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        files::write(user, files::PENDING, KIND, &code, &body).map_err(super::text)?;
        Ok(format!("sudo -k nexus approve payment {code}"))
    }
}

/// Did the person sign exactly this payment, for this journal?
pub fn verify(journal: &Path, signed: &SignedPayment) -> Result<(), &'static str> {
    let journal = super::full_path(journal).ok_or("PAY_JOURNAL_UNAVAILABLE")?;
    let signature = unhex(&signed.signature).ok_or("BAD_SIGNATURE")?;
    let message = pay_message(&journal, &signed.mandate);
    match signed_by_person(&signed.key_id, &message, &signature) {
        Ok(true) => Ok(()),
        _ => Err("BAD_SIGNATURE"),
    }
}

/// The person's approval of this payment if there is one that can still be
/// used; otherwise leaves the request for them. `used` knows the journal.
pub fn pay(
    journal: &Path,
    what: What,
    now: u64,
    used: impl Fn(&str) -> bool,
) -> Result<Asked, String> {
    let request = PaymentRequest::new(journal, what)?;
    let user = User::me().ok_or("HUMAN_PENDING_UNSAFE")?;
    if let Some(a) = request.answer(&user) {
        let signed = SignedPayment {
            mandate: request.mandate(&a.mandate_id, a.expires_unix),
            key_id: a.key_id,
            signature: a.signature,
        };
        if verify(journal, &signed).is_ok() && now <= a.expires_unix && !used(&a.mandate_id) {
            return Ok(Asked::Approved(signed));
        }
        files::forget(&user, KIND, &short_code(&request.digest()));
    }
    request.ask(&user).map(Asked::Waiting)
}

/// Has the person signed this release? If not, leaves the request for them and
/// returns their command. A release works once: the journal closes the entry.
pub fn release(journal: &Path, what: What) -> Result<(), String> {
    let request = PaymentRequest::new(journal, what)?;
    let user = User::me().ok_or("HUMAN_PENDING_UNSAFE")?;
    let signed = request.answer(&user).is_some_and(|a| {
        unhex(&a.signature)
            .is_some_and(|s| signed_by_person(&a.key_id, &request.digest(), &s) == Ok(true))
    });
    if signed {
        return Ok(());
    }
    Err(request.ask(&user)?)
}

#[cfg(test)]
pub fn sign_for_test(journal: &Path, mandate: ActionMandate) -> SignedPayment {
    let key = super::tests::shared_key();
    let message = pay_message(&super::full_path(journal).unwrap(), &mandate);
    SignedPayment {
        key_id: key.key_id().to_string(),
        signature: hex(&key.sign(&message)),
        mandate,
    }
}
