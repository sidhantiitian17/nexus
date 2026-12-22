//! A permission bundle that waits for a person, and the signature on it.
//!
//! The signature covers the whole manifest, the store file it is for and the
//! time of the yes. A bundle's `id` is only the first 64 bits of its hash, and
//! someone who writes both manifests can make two that share those, so the
//! full hash is signed. The store is named because the money already spent is
//! counted there: the same approval in an empty store would start from zero.

use super::files::{self, User};
use super::{hex, sha256, short_code, unhex, SigningKey};
use crate::bundle::{Bundle, HumanApproval, Manifest};
use crate::tradecore::{
    grant::{utc, ApprovalVerifier},
    types::{Canon, Digest, Refusal},
};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::path::Path;

pub const KIND: &str = "bundle";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BundleRequest {
    version: u32,
    /// Full path of the bundle store.
    store: String,
    manifest: Manifest,
}

/// The person's answer, as the root command writes it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BundleApprovalFile {
    pub approved_unix: u64,
    pub human: HumanApproval,
}

fn bad(detail: impl Into<String>) -> Refusal {
    Refusal::new("HUMAN_PENDING_INVALID", detail)
}

/// The one spelling of a store's path. The file itself need not exist yet.
fn full_path(store: &Path) -> Option<String> {
    let dir = store.parent().filter(|d| !d.as_os_str().is_empty());
    let dir = std::fs::canonicalize(dir.unwrap_or(Path::new("."))).ok()?;
    Some(dir.join(store.file_name()?).to_str()?.to_string())
}

fn message(store: &str, manifest: &Manifest, approved_unix: u64) -> Vec<u8> {
    let mut c = Canon::new("nexus.bundle.approval.v1");
    c.str(store).bytes(&manifest.digest()).u64(approved_unix);
    c.as_bytes().to_vec()
}

impl BundleRequest {
    pub fn new(store: &Path, manifest: Manifest) -> Result<Self, String> {
        Ok(Self {
            version: 1,
            store: full_path(store).ok_or("BUNDLE_CORRUPT")?,
            manifest,
        })
    }

    pub fn digest(&self) -> Digest {
        sha256(&message(&self.store, &self.manifest, 0))
    }

    pub fn decode(bytes: &[u8], now: u64) -> Result<Self, Refusal> {
        let r: Self = serde_json::from_slice(bytes).map_err(|e| bad(e.to_string()))?;
        if r.version != 1 || !r.store.starts_with('/') {
            return Err(bad("not a permission request"));
        }
        r.manifest.validate(now).map_err(bad)?;
        Ok(r)
    }

    /// What is enforced. The asker's own words are kept out, see [`claim`].
    ///
    /// [`claim`]: Self::claim
    pub fn human_text(&self) -> String {
        let m = &self.manifest;
        let mut o = match m.total_budget_minor() {
            0 => "No spending is allowed.\n".to_string(),
            cap => format!("At most {} may be spent in total.\n", m.fmt_amount(cap)),
        };
        let _ = writeln!(o, "Ends {}.", utc(m.expires_unix.saturating_mul(1000)));
        o.push_str("A browser session with this permission may do only this:\n");
        for (i, c) in m.chunks.iter().enumerate() {
            let _ = writeln!(o, "  {}. on {}", i + 1, c.sites.join(", "));
            let _ = writeln!(o, "     {}", c.actions.join(", "));
            if let Some(cap) = c.budget_minor {
                let _ = writeln!(o, "     spend at most {}", m.fmt_amount(cap));
            }
            if let Some(g) = &c.observe_fields {
                let names: Vec<_> = g.fields.iter().map(|f| f.as_str()).collect();
                let _ = writeln!(
                    o,
                    "     read {} at most {} times, {} bytes",
                    names.join(", "),
                    g.max_observes,
                    g.max_bytes
                );
            }
        }
        let presses = |a: &String| a == "click" || a == "press";
        if m.chunks.iter().any(|c| c.actions.iter().any(presses)) {
            o.push_str(
                "MONEY NOT COUNTED: a click or a key press can order something on these sites \
                 without Nexus knowing the amount.\n",
            );
        }
        o.push_str("Inside these limits nothing is asked again. Anything else is refused.\n");
        let _ = writeln!(o, "Permission id: {}", m.id());
        let _ = writeln!(o, "Kept in: {}", self.store);
        o
    }

    pub fn claim(&self) -> String {
        let mut o = format!("{}\n", self.manifest.task);
        for (i, c) in self.manifest.chunks.iter().enumerate() {
            let _ = writeln!(o, "{}. {}", i + 1, c.title);
        }
        o
    }

    pub fn sign(&self, key: &SigningKey, now: u64) -> BundleApprovalFile {
        BundleApprovalFile {
            approved_unix: now,
            human: HumanApproval {
                store: self.store.clone(),
                key_id: key.key_id().to_string(),
                signature: hex(&key.sign(&message(&self.store, &self.manifest, now))),
            },
        }
    }

    /// Leaves the request for the person and returns their command.
    fn ask(&self, user: &User) -> Result<String, String> {
        let code = short_code(&self.digest());
        let body = serde_json::to_vec(self).map_err(|_| "BUNDLE_CORRUPT")?;
        files::write(user, files::PENDING, KIND, &code, &body).map_err(super::text)?;
        Ok(format!("sudo -k nexus approve bundle {code}"))
    }
}

#[cfg(test)]
pub fn sign_for_test(bundle: &mut Bundle, store: &Path, now: u64) -> Result<(), String> {
    let request = BundleRequest::new(store, bundle.manifest.clone())?;
    bundle.human = Some(request.sign(&super::tests::shared_key(), now).human);
    Ok(())
}

/// Did the person sign exactly this bundle, for this store?
pub fn check(bundle: &Bundle, store: &Path) -> Result<(), &'static str> {
    let (Some(human), Some(at)) = (&bundle.human, bundle.approved_unix) else {
        return Err("BUNDLE_APPROVAL_UNSIGNED");
    };
    // A worker gets a copy of the store. That is fine only when the bundle
    // counts nothing that a copy could start again from zero.
    let counts =
        bundle.manifest.total_budget_minor() > 0 || bundle.manifest.total_observe_max_count() > 0;
    if counts && full_path(store).as_deref() != Some(human.store.as_str()) {
        return Err("BUNDLE_APPROVAL_OTHER_STORE");
    }
    let Some(signature) = unhex(&human.signature) else {
        return Err("BUNDLE_APPROVAL_FORGED");
    };
    let message = message(&human.store, &bundle.manifest, at);
    let signed_with = |v: &super::PublicKeyVerifier| v.verify(&human.key_id, &message, &signature);
    #[cfg(test)]
    if signed_with(&super::tests::shared_key().verifier()) {
        return Ok(());
    }
    match super::load_trusted_verifier() {
        Ok(v) if signed_with(&v) => Ok(()),
        Ok(_) => Err("BUNDLE_APPROVAL_FORGED"),
        Err(_) => Err("HUMAN_KEY_NOT_TRUSTED"),
    }
}

/// The request of an unapproved bundle, ready for the person to sign.
pub fn request(store: &Path, bundle: &Bundle) -> Result<String, String> {
    let user = User::me().ok_or("HUMAN_PENDING_UNSAFE")?;
    BundleRequest::new(store, bundle.manifest.clone())?.ask(&user)
}

/// Takes in the person's signature, if there is one. Approves nothing by
/// itself: without a signature that fits, the bundle stays as it is.
pub fn take_signed(store: &Path, id: &str) -> Result<Bundle, String> {
    let user = User::me().ok_or("BUNDLE_HUMAN_ONLY")?;
    let mut code = String::new();
    let taken = crate::bundle::with_locked_bundles(store, |all| {
        let b = all
            .iter_mut()
            .find(|b| b.id == id)
            .ok_or("BUNDLE_NOT_FOUND")?;
        if b.approved_unix.is_some() {
            return Err("BUNDLE_ALREADY_APPROVED".into());
        }
        code = short_code(&BundleRequest::new(store, b.manifest.clone())?.digest());
        let answer = files::read(&user, files::SIGNED, KIND, &code, files::MAX_APPROVAL)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<BundleApprovalFile>(&bytes).ok())
            .ok_or("BUNDLE_HUMAN_ONLY")?;
        b.approve(crate::bundle::now_unix())?;
        b.approved_unix = Some(answer.approved_unix);
        b.human = Some(answer.human);
        check(b, store).map_err(|_| "BUNDLE_HUMAN_ONLY")?;
        Ok((b.clone(), Some(b.clone())))
    })?;
    files::forget(&user, KIND, &code);
    Ok(taken)
}

/// [`take_signed`] where a bundle is about to be used: one cheap look first,
/// because an approved bundle passes here before every action.
pub fn take_if_signed(store: &Path, id: &str) {
    let waits = |b: &Bundle| b.id == id && b.approved_unix.is_none();
    let open = User::me().filter(|u| files::area(u, files::SIGNED, false).is_ok());
    if open.is_some() && crate::bundle::load_bundles(store).is_ok_and(|all| all.iter().any(waits)) {
        let _ = take_signed(store, id);
    }
}
