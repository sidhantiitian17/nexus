//! A standing yes: something that stays allowed until it ends or is taken
//! back, and that an agent must not be able to allow for itself.
//!
//! These commands took a plain `--confirm`, which any program can type:
//! `tatkal plan --approve`, `trust registry add`, `trust override grant` and
//! `module consent grant`. Now they leave a request, the person signs it with
//! `sudo -k nexus approve yes <code>`, and the same command then finds the
//! signature. The signatures are kept in one file beside the stores and are
//! checked each time a stored yes is used, so writing the store by hand
//! allows nothing.

use super::files::{self, User};
use super::{full_path, hex, sha256, short_code, signed_by_person, unhex, SigningKey};
use crate::tradecore::{
    grant::utc,
    types::{Canon, Digest, Refusal},
};
use crate::{module, tatkal, trust};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

pub const KIND: &str = "yes";
/// Beside the stores, in the same Nexus home.
const FILE: &str = "human-yes.json";
const MAX_FILE: u64 = 1 << 20;

/// What the person allows. The text they read is made from this and from
/// nothing else.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "camelCase", deny_unknown_fields)]
pub enum What {
    TatkalPlan {
        plan: Box<tatkal::Plan>,
    },
    TrustOrigin {
        origin: String,
    },
    TrustOverride {
        origin: String,
        action: trust::TrustAction,
        expires: u64,
    },
    FreeLibrary {
        text_version: u32,
        text_sha256: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StandingRequest {
    version: u32,
    /// Full path of the Nexus home that this yes is for.
    home: String,
    what: What,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StandingAnswer {
    approved_unix: u64,
    key_id: String,
    signature: String,
}

fn bad(detail: impl Into<String>) -> Refusal {
    Refusal::new("HUMAN_PENDING_INVALID", detail)
}

impl What {
    pub fn free_library() -> Self {
        Self::FreeLibrary {
            text_version: module::FREE_CONTRIBUTION_CONSENT_TEXT_VERSION,
            text_sha256: hex(&sha256(module::FREE_CONTRIBUTION_CONSENT_TEXT.as_bytes())),
        }
    }

    /// The plan without its own hash of itself, so that one plan is one thing.
    pub fn tatkal(plan: &tatkal::Plan) -> Self {
        let mut plan = plan.clone();
        plan.approval_hash = None;
        Self::TatkalPlan {
            plan: Box::new(plan),
        }
    }

    fn check(&self, now: u64) -> Result<(), Refusal> {
        let over = || Refusal::new("HUMAN_EXPIRED", "the time for this is over");
        match self {
            Self::TatkalPlan { plan } => {
                if plan.approval_hash.is_some() {
                    return Err(bad("a plan that says it is approved already"));
                }
                plan.validate().map_err(bad)?;
                if now >= plan.expires_at_unix {
                    return Err(over());
                }
            }
            Self::TrustOrigin { origin } => exact_https(origin)?,
            Self::TrustOverride {
                origin, expires, ..
            } => {
                exact(origin)?;
                if now >= *expires {
                    return Err(over());
                }
            }
            Self::FreeLibrary {
                text_version,
                text_sha256,
            } => {
                let Self::FreeLibrary {
                    text_version: v,
                    text_sha256: s,
                } = Self::free_library()
                else {
                    return Err(bad("text"));
                };
                if *text_version != v || *text_sha256 != s {
                    return Err(bad("another text than this program's"));
                }
            }
        }
        Ok(())
    }

    fn human_text(&self) -> String {
        let mut o = String::new();
        match self {
            Self::TatkalPlan { plan: p } => {
                let money = |m: u64| format!("{}.{:02} {}", m / 100, m % 100, p.currency);
                let _ = writeln!(
                    o,
                    "Book one ticket and pay at most {}.",
                    money(p.wallet_cap_minor)
                );
                o.push_str("Only these choices, in this order:\n");
                for a in &p.alternatives {
                    let _ = writeln!(
                        o,
                        "  {}. {} class {} on {}, {} to {}, at most {}{}",
                        a.rank,
                        a.train_ref,
                        a.class_code,
                        a.date,
                        a.from_code,
                        a.to_code,
                        money(a.max_fare_minor),
                        if a.waitlist_allowed {
                            ", a waitlist ticket is fine"
                        } else {
                            ""
                        }
                    );
                }
                let _ = writeln!(o, "Passengers: {}", p.passenger_refs.join(", "));
                let _ = writeln!(
                    o,
                    "Not before {}, ends {}, at most {} tries.",
                    utc(p.opening_at_unix.saturating_mul(1000)),
                    utc(p.expires_at_unix.saturating_mul(1000)),
                    p.max_attempts
                );
                o.push_str("CAPTCHA and one-time codes stay yours. A seat is not promised.\n");
                o.push_str("A payment also needs your signature on that payment.\n");
            }
            Self::TrustOrigin { origin } => {
                let _ = writeln!(o, "Treat {origin} as a site you know and trust.");
                o.push_str("The warning that it is not verified will no longer be shown.\n");
                o.push_str("Say yes only if you know this exact address.\n");
            }
            Self::TrustOverride {
                origin,
                action,
                expires,
            } => {
                let _ = writeln!(
                    o,
                    "Allow \"{}\" on {origin}, although this site is NOT verified.",
                    action.as_str()
                );
                let _ = writeln!(o, "Ends {}.", utc(expires.saturating_mul(1000)));
                o.push_str("A site that looks like fraud can cost you money or your account.\n");
            }
            Self::FreeLibrary { .. } => {
                let _ = writeln!(o, "{}", module::FREE_CONTRIBUTION_CONSENT_TEXT);
            }
        }
        o
    }
}

fn exact(origin: &str) -> Result<(), Refusal> {
    match trust::normalize_origin(origin) {
        Ok(o) if o == origin => Ok(()),
        _ => Err(bad("not an exact site address")),
    }
}

fn exact_https(origin: &str) -> Result<(), Refusal> {
    exact(origin)?;
    if origin.starts_with("https://") {
        Ok(())
    } else {
        Err(bad("a trusted site must use https"))
    }
}

fn message(home: &str, what: &What, approved_unix: u64) -> Option<Vec<u8>> {
    let body = serde_json::to_vec(what).ok()?;
    let mut c = Canon::new("nexus.standing.approval.v1");
    c.str(home).bytes(&sha256(&body)).u64(approved_unix);
    Some(c.as_bytes().to_vec())
}

impl StandingRequest {
    pub fn digest(&self) -> Result<Digest, Refusal> {
        message(&self.home, &self.what, 0)
            .map(|m| sha256(&m))
            .ok_or_else(|| bad("not a request"))
    }

    pub fn decode(bytes: &[u8], now: u64) -> Result<Self, Refusal> {
        let r: Self = serde_json::from_slice(bytes).map_err(|e| bad(e.to_string()))?;
        if r.version != 1 || !r.home.starts_with('/') {
            return Err(bad("not a request"));
        }
        r.what.check(now)?;
        Ok(r)
    }

    pub fn human_text(&self) -> String {
        format!("{}Kept in: {}\n", self.what.human_text(), self.home)
    }

    pub fn sign(&self, key: &SigningKey, now: u64) -> Result<StandingAnswer, Refusal> {
        let m = message(&self.home, &self.what, now).ok_or_else(|| bad("not a request"))?;
        Ok(StandingAnswer {
            approved_unix: now,
            key_id: key.key_id().to_string(),
            signature: hex(&key.sign(&m)),
        })
    }
}

/// The signed yeses of one Nexus home.
pub struct Standing {
    file: PathBuf,
    home: String,
}

pub enum Asked {
    /// The person's signature is there; since when.
    Yes(u64),
    /// The command the person has to run.
    Ask(String),
}

impl Standing {
    pub fn open(home: &Path) -> Result<Self, &'static str> {
        std::fs::create_dir_all(home).map_err(|_| "HUMAN_FILE_WRITE")?;
        let file = home.join(FILE);
        let full = full_path(&file).ok_or("HUMAN_FILE_WRITE")?;
        let home = full
            .strip_suffix(FILE)
            .ok_or("HUMAN_FILE_WRITE")?
            .to_string();
        Ok(Self { file, home })
    }

    /// `$NEXUS_HOME`, or `~/.nexus`, as the stores themselves choose it.
    pub fn from_env() -> Result<Self, &'static str> {
        let home = std::env::var_os("NEXUS_HOME")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".nexus")))
            .unwrap_or_else(|| PathBuf::from(".nexus"));
        Self::open(&home)
    }

    fn request(&self, what: What) -> StandingRequest {
        StandingRequest {
            version: 1,
            home: self.home.clone(),
            what,
        }
    }

    fn all(&self) -> BTreeMap<String, StandingAnswer> {
        use std::io::Read as _;
        let mut bytes = Vec::new();
        let read =
            std::fs::File::open(&self.file).and_then(|f| f.take(MAX_FILE).read_to_end(&mut bytes));
        // An unreadable file holds no yes.
        read.ok()
            .and_then(|_| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn holds(&self, what: &What, a: &StandingAnswer) -> bool {
        let (Some(m), Some(sig)) = (
            message(&self.home, what, a.approved_unix),
            unhex(&a.signature),
        ) else {
            return false;
        };
        signed_by_person(&a.key_id, &m, &sig) == Ok(true)
    }

    /// Since when the person has allowed exactly this; None when they have not.
    pub fn since(&self, what: &What) -> Option<u64> {
        let key = hex(&self.request(what.clone()).digest().ok()?);
        let answer = self.all().remove(&key)?;
        self.holds(what, &answer).then_some(answer.approved_unix)
    }

    /// Takes in the person's signature if it is there, else asks for it.
    pub fn ask(&self, what: What) -> Result<Asked, Refusal> {
        let request = self.request(what);
        request.what.check(crate::bundle::now_unix())?;
        if let Some(at) = self.since(&request.what) {
            return Ok(Asked::Yes(at));
        }
        let digest = request.digest()?;
        let code = short_code(&digest);
        let user = User::me().ok_or_else(|| bad("this user has no home"))?;
        let signed = files::read(&user, files::SIGNED, KIND, &code, files::MAX_APPROVAL)
            .ok()
            .and_then(|b| serde_json::from_slice::<StandingAnswer>(&b).ok())
            .filter(|a| self.holds(&request.what, a));
        if let Some(answer) = signed {
            let at = answer.approved_unix;
            let mut all = self.all();
            all.insert(hex(&digest), answer);
            self.write(&all)?;
            files::forget(&user, KIND, &code);
            return Ok(Asked::Yes(at));
        }
        let body = serde_json::to_vec(&request).map_err(|e| bad(e.to_string()))?;
        files::write(&user, files::PENDING, KIND, &code, &body)?;
        Ok(Asked::Ask(format!("sudo -k nexus approve yes {code}")))
    }

    /// Taking a yes back needs no one's signature.
    pub fn forget(&self, what: &What) -> Result<(), Refusal> {
        let mut all = self.all();
        let key = hex(&self.request(what.clone()).digest()?);
        if all.remove(&key).is_some() {
            self.write(&all)?;
        }
        Ok(())
    }

    fn write(&self, all: &BTreeMap<String, StandingAnswer>) -> Result<(), Refusal> {
        use std::io::Write as _;
        use std::os::unix::fs::PermissionsExt as _;
        let io = |e: std::io::Error| Refusal::new("HUMAN_FILE_WRITE", e.to_string());
        let body = serde_json::to_vec(all).map_err(|e| bad(e.to_string()))?;
        let mut tmp = tempfile::NamedTempFile::new_in(&self.home).map_err(io)?;
        tmp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(io)?;
        tmp.write_all(&body).map_err(io)?;
        tmp.as_file().sync_all().map_err(io)?;
        tmp.persist(&self.file).map_err(|e| io(e.error))?;
        Ok(())
    }
}
