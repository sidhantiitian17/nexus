//! TRUST-01: local-first phishing/fraud/cheap-deal trust assessment.
//! Deterministic signals only; HTTPS alone never verifies identity.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustLabel {
    Verified,
    NotVerified,
    Suspicious,
    Blocked,
}
impl TrustLabel {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::NotVerified => "not_verified",
            Self::Suspicious => "suspicious",
            Self::Blocked => "blocked",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TrustAction {
    #[default]
    Browse,
    Login,
    Payment,
    Otp,
    Card,
    Submit,
}
impl TrustAction {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "browse" => Ok(Self::Browse),
            "login" => Ok(Self::Login),
            "payment" => Ok(Self::Payment),
            "otp" => Ok(Self::Otp),
            "card" => Ok(Self::Card),
            "submit" => Ok(Self::Submit),
            _ => Err("action invalid".into()),
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Browse => "browse",
            Self::Login => "login",
            Self::Payment => "payment",
            Self::Otp => "otp",
            Self::Card => "card",
            Self::Submit => "submit",
        }
    }
    pub fn sensitive(&self) -> bool {
        !matches!(self, Self::Browse)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssessInput {
    pub url: String,
    #[serde(default)]
    pub brand: Option<String>,
    #[serde(default)]
    pub expected_origin: Option<String>,
    #[serde(default = "default_action")]
    pub action: TrustAction,
    #[serde(default)]
    pub form_fields: Vec<String>,
    #[serde(default)]
    pub seller_identity: Option<bool>,
    #[serde(default)]
    pub refund_policy: Option<bool>,
    #[serde(default)]
    pub contact: Option<bool>,
    #[serde(default)]
    pub urgent_language: bool,
    #[serde(default)]
    pub redirect_from: Option<String>,
    #[serde(default)]
    pub now_unix: u64,
}
fn default_action() -> TrustAction {
    TrustAction::Browse
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Handoff {
    pub required: bool,
    pub step: Option<String>,
    pub reason: Option<String>,
    pub prepared_state: Vec<String>,
    pub resume_token: Option<String>,
    pub resume_action: Option<String>,
    pub user_instruction_hinglish: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Assessment {
    pub label: TrustLabel,
    pub decision: String,
    pub origin: String,
    pub registrable_domain: String,
    pub brand: Option<String>,
    pub reasons: Vec<String>,
    pub explanation_en: String,
    pub explanation_hinglish: String,
    pub override_applied: bool,
    pub handoff: Handoff,
    pub receipt_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    pub id: String,
    pub url: String,
    pub price_minor: u64,
    #[serde(default = "default_currency")]
    pub currency: String,
    #[serde(default)]
    pub brand: Option<String>,
    #[serde(default)]
    pub seller_identity: Option<bool>,
    #[serde(default)]
    pub refund_policy: Option<bool>,
    #[serde(default)]
    pub contact: Option<bool>,
    #[serde(default)]
    pub urgent_language: bool,
    #[serde(default)]
    pub image_url: Option<String>,
    #[serde(default)]
    pub image_source: Option<String>,
    #[serde(default)]
    pub image_variant: Option<String>,
    #[serde(default)]
    pub image_hash: Option<String>,
    #[serde(default)]
    pub expected_image_hash: Option<String>,
    #[serde(default)]
    pub image_alt: Option<String>,
}
fn default_currency() -> String {
    "INR".into()
}

#[derive(Debug, Clone, Serialize)]
pub struct ComparedOffer {
    pub id: String,
    pub price_minor: u64,
    pub currency: String,
    pub label: TrustLabel,
    pub reasons: Vec<String>,
    pub recommended: bool,
    pub warning: Option<String>,
    pub receipt_sha256: String,
    pub image_url: Option<String>,
    pub image_source: String,
    pub image_variant: Option<String>,
    pub image_hash: Option<String>,
    pub image_alt: Option<String>,
    pub image_warning: Option<String>,
    pub thumbnail_key: Option<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct OptionCard {
    pub id: String,
    pub price_minor: u64,
    pub currency: String,
    pub trust_label: TrustLabel,
    pub recommended: bool,
    pub warning: Option<String>,
    pub image_url: Option<String>,
    pub image_source: String,
    pub image_variant: Option<String>,
    pub image_hash: Option<String>,
    pub image_alt: Option<String>,
    pub image_warning: Option<String>,
    pub thumbnail_key: Option<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct ScreenContract {
    pub result_first: bool,
    pub relevant_only: bool,
    pub reasoning_hidden: bool,
    pub headline_hinglish: String,
    pub cards: Vec<OptionCard>,
    pub approval_required: bool,
    pub workflow_hash: String,
    pub execute_after_approval: bool,
    pub verification_target: String,
    pub deterministic: bool,
    pub reproducibility: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct Comparison {
    pub offers: Vec<ComparedOffer>,
    pub cheapest_verified: Option<String>,
    pub cheapest_overall: Option<String>,
    pub recommended: Option<String>,
    pub warning: Option<String>,
    pub median_price_minor: u64,
    pub screen: ScreenContract,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverrideGrant {
    pub origin: String,
    pub action: TrustAction,
    pub expires_at_unix: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RegistryFile {
    schema_version: u32,
    trusted_origins: Vec<String>,
    overrides: Vec<OverrideGrant>,
    record_sha256: String,
}

pub struct TrustStore {
    root: PathBuf,
}
impl TrustStore {
    pub fn from_env() -> Self {
        let root = std::env::var_os("NEXUS_HOME")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| {
                std::env::var_os("HOME")
                    .map(|h| PathBuf::from(h).join(".nexus"))
                    .unwrap_or_else(|| PathBuf::from(".nexus"))
            });
        Self { root }
    }
    #[allow(dead_code)] // test/coordinator constructor; binary uses from_env
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }
    fn path(&self) -> PathBuf {
        self.root.join("trust-registry.json")
    }
}

// ---- implementation -------------------------------------------------------
use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;

fn sha256_hex(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn known_brands() -> Vec<(&'static str, Vec<&'static str>)> {
    vec![
        (
            "amazon",
            vec![
                "https://amazon.in",
                "https://www.amazon.in",
                "https://amazon.com",
                "https://www.amazon.com",
            ],
        ),
        (
            "flipkart",
            vec!["https://flipkart.com", "https://www.flipkart.com"],
        ),
        (
            "irctc",
            vec!["https://irctc.co.in", "https://www.irctc.co.in"],
        ),
        (
            "google",
            vec![
                "https://google.com",
                "https://www.google.com",
                "https://accounts.google.com",
            ],
        ),
        (
            "microsoft",
            vec![
                "https://microsoft.com",
                "https://www.microsoft.com",
                "https://login.microsoftonline.com",
            ],
        ),
        (
            "apple",
            vec![
                "https://apple.com",
                "https://www.apple.com",
                "https://appleid.apple.com",
            ],
        ),
        ("paytm", vec!["https://paytm.com", "https://www.paytm.com"]),
        (
            "phonepe",
            vec!["https://phonepe.com", "https://www.phonepe.com"],
        ),
        (
            "razorpay",
            vec!["https://razorpay.com", "https://www.razorpay.com"],
        ),
        (
            "sbi",
            vec![
                "https://sbi.co.in",
                "https://www.sbi.co.in",
                "https://onlinesbi.sbi",
            ],
        ),
        (
            "hdfcbank",
            vec!["https://hdfcbank.com", "https://www.hdfcbank.com"],
        ),
        (
            "icicibank",
            vec!["https://icicibank.com", "https://www.icicibank.com"],
        ),
    ]
}

struct Parsed {
    origin: String,
    scheme: String,
    host: String,
    path: String,
    has_credentials: bool,
    is_ip: bool,
}
fn parse_url(raw: &str) -> Result<Parsed, String> {
    if raw.is_empty() || raw.len() > 4096 {
        return Err("url invalid".into());
    }
    let u = url::Url::parse(raw).map_err(|_| "url invalid".to_string())?;
    if !matches!(u.scheme(), "http" | "https") {
        return Err("url scheme not allowed".into());
    }
    let host = u.host_str().ok_or("url host missing")?.to_ascii_lowercase();
    let is_ip = host.parse::<std::net::IpAddr>().is_ok();
    let origin = match u.port() {
        Some(p) => format!("{}://{}:{}", u.scheme(), host, p),
        None => format!("{}://{}", u.scheme(), host),
    };
    Ok(Parsed {
        origin,
        scheme: u.scheme().to_string(),
        host,
        path: u.path().to_ascii_lowercase(),
        has_credentials: !u.username().is_empty() || u.password().is_some(),
        is_ip,
    })
}
pub fn normalize_origin(raw: &str) -> Result<String, String> {
    let p = parse_url(raw)?;
    if p.has_credentials {
        return Err("origin must not contain credentials".into());
    }
    Ok(p.origin)
}
fn registrable(host: &str) -> String {
    if host.parse::<std::net::IpAddr>().is_ok() {
        return host.to_string();
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() <= 2 {
        return host.to_string();
    }
    let last2 = parts[parts.len() - 2..].join(".");
    const SECOND: &[&str] = &[
        "co.in", "com.in", "net.in", "org.in", "gov.in", "ac.in", "co.uk", "org.uk", "com.au",
        "co.jp", "com.br",
    ];
    if SECOND.contains(&last2.as_str()) && parts.len() >= 3 {
        parts[parts.len() - 3..].join(".")
    } else {
        last2
    }
}
fn main_label(host: &str) -> String {
    let reg = registrable(host);
    reg.split('.').next().unwrap_or("").to_string()
}
fn normalize_token(s: &str) -> String {
    let mut t = s
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>();
    t = t.replace("rn", "m").replace("vv", "w");
    t.chars()
        .map(|c| match c {
            '0' => 'o',
            '1' => 'l',
            '3' => 'e',
            '4' => 'a',
            '5' => 's',
            '7' => 't',
            '@' => 'a',
            '$' => 's',
            _ => c,
        })
        .collect()
}
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i];
        for j in 1..=b.len() {
            cur.push(std::cmp::min(
                std::cmp::min(prev[j] + 1, cur[j - 1] + 1),
                prev[j - 1] + usize::from(a[i - 1] != b[j - 1]),
            ));
        }
        prev = cur;
    }
    prev[b.len()]
}
fn brand_origins(brand: &str) -> Vec<String> {
    let b = normalize_token(brand);
    for (name, origins) in known_brands() {
        if normalize_token(name) == b {
            return origins.iter().map(|s| s.to_string()).collect();
        }
    }
    vec![]
}
fn detect_brand(input: &AssessInput, parsed: &Parsed) -> Option<String> {
    if let Some(b) = &input.brand {
        let n = normalize_token(b);
        if !n.is_empty() {
            return Some(n);
        }
    }
    // Infer only exact known registrable domain, never from lookalike.
    for (name, origins) in known_brands() {
        if origins.iter().any(|o| {
            normalize_origin(o)
                .map(|x| {
                    registrable(x.split("://").nth(1).unwrap_or("")) == registrable(&parsed.host)
                })
                .unwrap_or(false)
        }) {
            return Some(name.to_string());
        }
    }
    None
}

pub fn assess_with(
    input: &AssessInput,
    trusted: &[String],
    overrides: &[OverrideGrant],
) -> Result<Assessment, String> {
    let parsed = parse_url(&input.url)?;
    let brand = detect_brand(input, &parsed);
    let reg = registrable(&parsed.host);
    let label_main = main_label(&parsed.host);
    let mut reasons: BTreeSet<String> = BTreeSet::new();
    let mut score = 0i32; // weak/strong suspicion
    let mut blocked = false;
    let sensitive = input.action.sensitive();
    let form_sensitive = input.form_fields.iter().any(|f| {
        matches!(
            f.to_ascii_lowercase().as_str(),
            "password" | "otp" | "card" | "cvv" | "pin" | "upi_pin"
        )
    });
    let exact_brand = brand
        .as_deref()
        .map(|b| brand_origins(b).iter().any(|o| o == &parsed.origin))
        .unwrap_or(false);
    let user_trusted = trusted.iter().any(|o| o == &parsed.origin);
    let expected_match = input
        .expected_origin
        .as_deref()
        .map(|e| {
            normalize_origin(e)
                .map(|x| x == parsed.origin)
                .unwrap_or(false)
        })
        .unwrap_or(false);
    let expected_mismatch = input.expected_origin.is_some() && !expected_match;

    if parsed.has_credentials {
        reasons.insert("url_credentials_at_confusion".into());
        score += 60;
        if sensitive || form_sensitive {
            blocked = true;
        }
    }
    if parsed.is_ip {
        reasons.insert("ip_host".into());
        score += 45;
        if sensitive || form_sensitive {
            blocked = true;
        }
    }
    if parsed.scheme == "http" {
        reasons.insert("http_not_https".into());
        score += if sensitive || form_sensitive { 60 } else { 15 };
        if sensitive || form_sensitive {
            blocked = true;
        }
    }
    if parsed.host.split('.').count() >= 5 {
        reasons.insert("excessive_subdomains".into());
        score += 15;
    }
    let tld = parsed.host.rsplit('.').next().unwrap_or("");
    if matches!(
        tld,
        "xyz" | "top" | "click" | "loan" | "win" | "buzz" | "rest" | "quest"
    ) {
        reasons.insert("suspicious_tld_weak".into());
        score += 10;
    }
    if parsed.host.contains("xn--") {
        reasons.insert("punycode_host".into());
        score += 35;
    }

    if let Some(b) = &brand {
        let bn = normalize_token(b);
        let ln = normalize_token(&label_main);
        let subdomains: Vec<&str> = parsed.host.split('.').collect();
        let reg_labels = reg.split('.').count();
        let subs = &subdomains[..subdomains.len().saturating_sub(reg_labels)];
        if !exact_brand && subs.iter().any(|s| normalize_token(s) == bn) {
            reasons.insert("brand_in_subdomain_unrelated_domain".into());
            score += 55;
        }
        if !exact_brand && parsed.path.split('/').any(|s| normalize_token(s) == bn) {
            reasons.insert("brand_in_path_unrelated_domain".into());
            score += 30;
        }
        if !exact_brand && ln != bn {
            if ln.contains(&bn) || bn.contains(&ln) && ln.len() >= 4 {
                reasons.insert("brand_lookalike_contains".into());
                score += 55;
            } else if edit_distance(&ln, &bn) <= 2 && bn.len() >= 4 {
                reasons.insert("brand_lookalike_edit_distance".into());
                score += 55;
            }
        }
        if parsed.host.contains("xn--") && (ln.contains(&bn) || edit_distance(&ln, &bn) <= 3) {
            reasons.insert("punycode_brand_lookalike".into());
            score += 40;
        }
        if !brand_origins(b).is_empty() && !exact_brand && !user_trusted && !expected_match {
            reasons.insert("brand_origin_mismatch".into());
            score += 35;
        }
    }
    if expected_mismatch {
        reasons.insert("expected_origin_mismatch".into());
        score += 45;
    }
    if let Some(from) = &input.redirect_from {
        if let Ok(fp) = parse_url(from) {
            if fp.origin != parsed.origin {
                reasons.insert("redirect_landing_origin_mismatch".into());
                score += 30;
            }
        } else {
            reasons.insert("redirect_source_invalid".into());
            score += 20;
        }
    }
    if form_sensitive && !exact_brand && !user_trusted && !expected_match {
        reasons.insert("sensitive_form_on_unverified_origin".into());
        score += 45;
        if score >= 80 {
            blocked = true;
        }
    }
    if input.urgent_language {
        reasons.insert("urgent_cheap_deal_language_weak".into());
        score += 10;
    }
    if input.seller_identity == Some(false) {
        reasons.insert("seller_identity_missing".into());
        score += 12;
    }
    if input.refund_policy == Some(false) {
        reasons.insert("refund_policy_missing".into());
        score += 8;
    }
    if input.contact == Some(false) {
        reasons.insert("contact_missing".into());
        score += 8;
    }

    let verified_identity = exact_brand || user_trusted || expected_match;
    if verified_identity && !blocked && score < 45 {
        reasons.insert(
            if exact_brand {
                "exact_known_brand_origin"
            } else if user_trusted {
                "user_trusted_origin"
            } else {
                "expected_origin_exact_match"
            }
            .into(),
        );
    } else if !verified_identity {
        reasons.insert("identity_not_established".into());
    }
    if sensitive && score >= 90 {
        blocked = true;
    }
    let label = if blocked {
        TrustLabel::Blocked
    } else if score >= 45 {
        TrustLabel::Suspicious
    } else if verified_identity {
        TrustLabel::Verified
    } else {
        TrustLabel::NotVerified
    };

    let now = input.now_unix;
    let override_applied = matches!(label, TrustLabel::NotVerified | TrustLabel::Suspicious)
        && overrides.iter().any(|o| {
            o.origin == parsed.origin
                && o.action == input.action
                && o.expires_at_unix > now
                && now > 0
        });
    if override_applied {
        reasons.insert("explicit_user_override_scoped".into());
    }

    let decision = match label {
        TrustLabel::Blocked => "block",
        TrustLabel::Verified => "allow",
        TrustLabel::NotVerified | TrustLabel::Suspicious => {
            if override_applied {
                "allow_with_override"
            } else if sensitive {
                "stop_for_user"
            } else {
                "warn"
            }
        }
    }
    .to_string();

    // UX rule: user manual work minimum. Nexus/AI prepares in background;
    // only important step opens for user: payment/OTP/card/CAPTCHA/final
    // approval, or trust stop. Resume token binds origin+action+label.
    let important = matches!(
        input.action,
        TrustAction::Payment | TrustAction::Otp | TrustAction::Card | TrustAction::Login
    );
    let handoff_required =
        label != TrustLabel::Blocked && (important || decision == "stop_for_user");
    let resume_token = if handoff_required {
        Some(sha256_hex(
            format!(
                "{}|{}|{}|{}",
                parsed.origin,
                input.action.as_str(),
                label.as_str(),
                now
            )
            .as_bytes(),
        ))
    } else {
        None
    };
    let handoff = Handoff {
        required: handoff_required,
        step: if handoff_required {
            Some(input.action.as_str().to_string())
        } else {
            None
        },
        reason: if handoff_required {
            Some(if decision == "stop_for_user" {
                "trust_not_verified_or_suspicious".into()
            } else {
                "important_user_step".into()
            })
        } else {
            None
        },
        prepared_state: if handoff_required {
            vec![
                "goal_received".into(),
                "page_prepared".into(),
                "form_prepared".into(),
                "trust_checked".into(),
            ]
        } else {
            vec![]
        },
        resume_token,
        resume_action: if handoff_required {
            Some("nexus_resume_verify_result".into())
        } else {
            None
        },
        user_instruction_hinglish: if handoff_required {
            Some("Sirf ye important step aap karo; baaki Nexus resume karke complete aur verify karega.".into())
        } else {
            None
        },
    };

    let (en,hi)=match label{
        TrustLabel::Verified=>("Verified origin for this action. Still confirm amount/details before paying.","Verified origin hai. Payment se pehle amount/details phir bhi check karo."),
        TrustLabel::NotVerified=>("Not verified: identity/trust could not be established. HTTPS alone is not proof.","Not verified hai: pehchan/trust pakka nahi hua. Sirf HTTPS proof nahi hai."),
        TrustLabel::Suspicious=>("Suspicious: phishing/fraud signals found. Do not enter password, OTP or card.","Suspicious hai: phishing/fraud ke sanket mile. Password, OTP ya card mat daalo."),
        TrustLabel::Blocked=>("Blocked: high-risk phishing/fraud signals. Nexus will not continue this sensitive action.","Blocked hai: zyada risk wale phishing/fraud sanket mile. Nexus ye sensitive kaam aage nahi badhayega."),
    };
    let reasons: Vec<String> = reasons.into_iter().collect();
    let receipt_src = serde_json::json!({"origin":parsed.origin,"domain":reg,"brand":brand,"label":label.as_str(),"decision":decision,"reasons":reasons,"action":input.action.as_str(),"override":override_applied});
    let receipt = sha256_hex(receipt_src.to_string().as_bytes());
    Ok(Assessment {
        label,
        decision,
        origin: parsed.origin,
        registrable_domain: reg,
        brand,
        reasons,
        explanation_en: en.into(),
        explanation_hinglish: hi.into(),
        override_applied,
        handoff,
        receipt_sha256: receipt,
    })
}

fn resolve_image(o: &Offer) -> (Option<String>, String, Option<String>, Option<String>) {
    // Exact product image as-it-is preferred; relevant site screenshot
    // only as labelled fallback; AI-generated substitute never shown.
    let source = o
        .image_source
        .as_deref()
        .unwrap_or(if o.image_url.is_some() {
            "product"
        } else {
            "none"
        });
    match source {
        "product" => {
            if o.image_url.is_none() {
                (
                    None,
                    "none".into(),
                    Some("product_image_missing".into()),
                    None,
                )
            } else if o.expected_image_hash.is_some()
                && o.image_hash.as_deref() != o.expected_image_hash.as_deref()
            {
                (
                    o.image_url.clone(),
                    "product".into(),
                    Some("image_hash_mismatch_variant_check".into()),
                    Some(sha256_hex(
                        format!(
                            "{}|{}",
                            o.image_url.as_deref().unwrap_or(""),
                            o.image_variant.as_deref().unwrap_or("")
                        )
                        .as_bytes(),
                    )),
                )
            } else {
                (
                    o.image_url.clone(),
                    "product".into(),
                    None,
                    Some(sha256_hex(
                        format!(
                            "{}|{}",
                            o.image_url.as_deref().unwrap_or(""),
                            o.image_variant.as_deref().unwrap_or("")
                        )
                        .as_bytes(),
                    )),
                )
            }
        }
        "screenshot" => (
            o.image_url.clone(),
            "screenshot".into(),
            Some("site_screenshot_fallback_not_product_photo".into()),
            o.image_url
                .as_ref()
                .map(|u| sha256_hex(format!("{u}|screenshot").as_bytes())),
        ),
        "ai_generated" => (
            None,
            "none".into(),
            Some("ai_generated_image_not_allowed".into()),
            None,
        ),
        _ => (
            None,
            "none".into(),
            Some("product_image_missing".into()),
            None,
        ),
    }
}

pub fn compare_with(offers: &[Offer], trusted: &[String], now: u64) -> Result<Comparison, String> {
    if offers.is_empty() {
        return Err("offers empty".into());
    }
    if offers.len() > 200 {
        return Err("offers too many".into());
    }
    let currency = &offers[0].currency;
    if offers.iter().any(|o| {
        &o.currency != currency || o.price_minor == 0 || o.id.is_empty() || o.id.len() > 80
    }) {
        return Err("offer invalid".into());
    }
    let mut prices: Vec<u64> = offers.iter().map(|o| o.price_minor).collect();
    prices.sort_unstable();
    let median = prices[prices.len() / 2];
    let mut compared = Vec::new();
    for o in offers {
        let input = AssessInput {
            url: o.url.clone(),
            brand: o.brand.clone(),
            action: TrustAction::Payment,
            seller_identity: o.seller_identity,
            refund_policy: o.refund_policy,
            contact: o.contact,
            urgent_language: o.urgent_language,
            now_unix: now,
            ..Default::default()
        };
        let mut a = assess_with(&input, trusted, &[])?;
        // Too-good price: under 60% of median is a strong cheap-deal trap
        // signal when identity is not verified.
        if median > 0 && o.price_minor * 100 < median * 60 {
            a.reasons.push("price_too_good_vs_median".into());
            if a.label == TrustLabel::NotVerified
                && (o.urgent_language || o.seller_identity == Some(false))
            {
                a.label = TrustLabel::Suspicious;
                a.decision = "stop_for_user".into();
            }
        }
        let (image_url, image_source, image_warning, thumbnail_key) = resolve_image(o);
        if let Some(w) = &image_warning {
            a.reasons.push(w.clone());
        }
        compared.push(ComparedOffer {
            id: o.id.clone(),
            price_minor: o.price_minor,
            currency: o.currency.clone(),
            label: a.label,
            reasons: a.reasons,
            recommended: false,
            warning: None,
            receipt_sha256: a.receipt_sha256,
            image_url,
            image_source,
            image_variant: o.image_variant.clone(),
            image_hash: o.image_hash.clone(),
            image_alt: o.image_alt.clone(),
            image_warning,
            thumbnail_key,
        });
    }
    let cheapest_overall = compared
        .iter()
        .min_by_key(|o| o.price_minor)
        .map(|o| o.id.clone());
    let cheapest_verified = compared
        .iter()
        .filter(|o| o.label == TrustLabel::Verified)
        .min_by_key(|o| o.price_minor)
        .map(|o| o.id.clone());
    let recommended = cheapest_verified.clone();
    let mut warning = None;
    if let (Some(co), Some(cv)) = (cheapest_overall.clone(), cheapest_verified.clone()) {
        if co != cv {
            let cheap = compared.iter().find(|o| o.id == co).unwrap();
            warning = Some(format!(
                "Sasta hai, lekin verified nahi hai ({}). Recommended verified option hai.",
                cheap.label.as_str()
            ));
        }
    } else if cheapest_verified.is_none() {
        warning=Some("Koi verified option nahi hai. Sasta hai, lekin verified nahi hai — recommendation nahi di gayi.".into());
    }
    for o in &mut compared {
        o.recommended = Some(&o.id) == recommended.as_ref();
        if Some(&o.id) == cheapest_overall.as_ref() && !o.recommended {
            o.warning = Some("Sasta hai, lekin verified nahi hai".into());
        }
    }
    // Rank: verified first by price, then not_verified, suspicious, blocked.
    compared.sort_by_key(|o| {
        (
            match o.label {
                TrustLabel::Verified => 0,
                TrustLabel::NotVerified => 1,
                TrustLabel::Suspicious => 2,
                TrustLabel::Blocked => 3,
            },
            o.price_minor,
        )
    });
    let cards: Vec<OptionCard> = compared
        .iter()
        .take(5)
        .map(|o| OptionCard {
            id: o.id.clone(),
            price_minor: o.price_minor,
            currency: o.currency.clone(),
            trust_label: o.label,
            recommended: o.recommended,
            warning: o.warning.clone(),
            image_url: o.image_url.clone(),
            image_source: o.image_source.clone(),
            image_variant: o.image_variant.clone(),
            image_hash: o.image_hash.clone(),
            image_alt: o.image_alt.clone(),
            image_warning: o.image_warning.clone(),
            thumbnail_key: o.thumbnail_key.clone(),
        })
        .collect();
    let workflow_src = serde_json::json!({
        "cards": cards.iter().map(|c| serde_json::json!({"id":c.id,"price":c.price_minor,"label":c.trust_label.as_str(),"recommended":c.recommended})).collect::<Vec<_>>(),
        "recommended": recommended,
        "cheapest_overall": cheapest_overall,
        "now": now,
    });
    let screen = ScreenContract {
        result_first: true,
        relevant_only: true,
        reasoning_hidden: true,
        headline_hinglish: if recommended.is_some() {
            "Verified option taiyaar hai. Approval do, Nexus execute karke verify karega.".into()
        } else {
            "Koi verified option nahi hai. Sasta hai, lekin verified nahi hai.".into()
        },
        cards,
        approval_required: true,
        workflow_hash: sha256_hex(workflow_src.to_string().as_bytes()),
        execute_after_approval: recommended.is_some(),
        verification_target:
            "fail_closed_verification_mistake_chance_negligible_target_not_zero_claim".into(),
        deterministic: true,
        reproducibility:
            "same_goal_same_verified_state_same_approved_workflow_checks_result_no_screenshot_guessing_core"
                .into(),
    };
    Ok(Comparison {
        offers: compared,
        cheapest_verified,
        cheapest_overall,
        recommended,
        warning,
        median_price_minor: median,
        screen,
    })
}

fn registry_hash(r: &RegistryFile) -> String {
    let mut b = r.clone();
    b.record_sha256 = String::new();
    sha256_hex(&serde_json::to_vec(&b).unwrap_or_default())
}
fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)
        .map_err(|_| "registry directory could not be created".to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
    }
    let mut tmp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|_| "registry temp could not be created".to_string())?;
    tmp.write_all(bytes)
        .map_err(|_| "registry write failed".to_string())?;
    tmp.as_file()
        .sync_all()
        .map_err(|_| "registry sync failed".to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|_| "registry chmod failed".to_string())?;
    }
    tmp.persist(path)
        .map_err(|_| "registry rename failed".to_string())?;
    Ok(())
}
impl TrustStore {
    fn load(&self) -> Result<RegistryFile, String> {
        let p = self.path();
        if !p.exists() {
            return Ok(RegistryFile {
                schema_version: 1,
                ..Default::default()
            });
        }
        let bytes =
            std::fs::read(&p).map_err(|_| "trust registry could not be read".to_string())?;
        if bytes.len() > 1_000_000 {
            return Err("trust registry too large".into());
        }
        let r: RegistryFile = serde_json::from_slice(&bytes)
            .map_err(|_| "trust registry invalid or tampered".to_string())?;
        if r.schema_version != 1 || r.record_sha256 != registry_hash(&r) {
            return Err("trust registry invalid or tampered".into());
        }
        Ok(r)
    }
    fn save(&self, r: &RegistryFile) -> Result<(), String> {
        let mut r = r.clone();
        r.schema_version = 1;
        r.trusted_origins.sort();
        r.trusted_origins.dedup();
        r.record_sha256 = registry_hash(&r);
        atomic_write(
            &self.path(),
            &serde_json::to_vec_pretty(&r).map_err(|_| "registry encode failed".to_string())?,
        )
    }
    pub fn trusted_origins(&self) -> Result<Vec<String>, String> {
        Ok(self.load()?.trusted_origins)
    }
    pub fn add_trusted(&self, origin: &str, confirm: bool) -> Result<String, String> {
        if !confirm {
            return Err("explicit confirmation required".into());
        }
        let o = normalize_origin(origin)?;
        if !o.starts_with("https://") {
            return Err("trusted origin must be https".into());
        }
        let mut r = self.load()?;
        if !r.trusted_origins.contains(&o) {
            r.trusted_origins.push(o.clone());
        }
        self.save(&r)?;
        Ok(o)
    }
    pub fn remove_trusted(&self, origin: &str) -> Result<bool, String> {
        let o = normalize_origin(origin)?;
        let mut r = self.load()?;
        let before = r.trusted_origins.len();
        r.trusted_origins.retain(|x| x != &o);
        self.save(&r)?;
        Ok(r.trusted_origins.len() != before)
    }
    pub fn grant_override(
        &self,
        origin: &str,
        action: TrustAction,
        expires: u64,
        confirm: bool,
    ) -> Result<OverrideGrant, String> {
        if !confirm {
            return Err("explicit confirmation required".into());
        }
        if expires == 0 {
            return Err("override expiry required".into());
        }
        let o = normalize_origin(origin)?;
        let g = OverrideGrant {
            origin: o,
            action,
            expires_at_unix: expires,
        };
        let mut r = self.load()?;
        r.overrides
            .retain(|x| !(x.origin == g.origin && x.action == action));
        r.overrides.push(g.clone());
        self.save(&r)?;
        Ok(g)
    }
    pub fn revoke_override(&self, origin: &str, action: TrustAction) -> Result<bool, String> {
        let o = normalize_origin(origin)?;
        let mut r = self.load()?;
        let before = r.overrides.len();
        r.overrides
            .retain(|x| !(x.origin == o && x.action == action));
        self.save(&r)?;
        Ok(r.overrides.len() != before)
    }
    pub fn overrides(&self) -> Result<Vec<OverrideGrant>, String> {
        Ok(self.load()?.overrides)
    }
    /// Reads the registry as it stands. The program itself passes only what the
    /// person signed (`signed_trust` in main.rs) to `assess_with`.
    #[cfg(test)]
    pub fn assess(&self, input: &AssessInput) -> Result<Assessment, String> {
        let r = self.load()?;
        assess_with(input, &r.trusted_origins, &r.overrides)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn input(url: &str) -> AssessInput {
        AssessInput {
            url: url.into(),
            now_unix: 1_800_000_000,
            ..Default::default()
        }
    }
    fn assess(i: &AssessInput) -> Assessment {
        assess_with(i, &[], &[]).unwrap()
    }

    #[test]
    fn genuine_brand_verified_https_unknown_not_verified() {
        let mut i = input("https://www.amazon.in/dp/x");
        i.brand = Some("amazon".into());
        i.action = TrustAction::Payment;
        assert_eq!(assess(&i).label, TrustLabel::Verified);
        let u = assess(&input("https://some-new-shop.example.com/item"));
        assert_eq!(u.label, TrustLabel::NotVerified);
        assert!(u.reasons.iter().any(|r| r == "identity_not_established"));
    }
    #[test]
    fn lookalike_and_brand_subdomain_trap_suspicious_or_blocked() {
        let mut i = input("https://amaz0n.in/login");
        i.brand = Some("amazon".into());
        i.action = TrustAction::Login;
        i.form_fields = vec!["password".into()];
        let a = assess(&i);
        assert!(
            matches!(a.label, TrustLabel::Suspicious | TrustLabel::Blocked),
            "{a:?}"
        );
        let mut j = input("https://amazon.secure-deals.example.com/pay");
        j.brand = Some("amazon".into());
        j.action = TrustAction::Payment;
        let b = assess(&j);
        assert!(matches!(
            b.label,
            TrustLabel::Suspicious | TrustLabel::Blocked
        ));
        assert!(b.reasons.iter().any(|r| r.contains("brand_in_subdomain")));
    }
    #[test]
    fn punycode_ip_http_credentials_blocked_for_sensitive() {
        for url in [
            "https://xn--amzon-5ya.in/login",
            "http://203.0.113.9/pay",
            "https://amazon.in@evil.example.com/pay",
        ] {
            let mut i = input(url);
            i.brand = Some("amazon".into());
            i.action = TrustAction::Payment;
            i.form_fields = vec!["card".into()];
            assert_eq!(assess(&i).label, TrustLabel::Blocked, "{url}");
        }
    }
    #[test]
    fn cheap_unknown_not_recommended_verified_recommended() {
        let offers = vec![
            Offer {
                id: "cheap-unknown".into(),
                url: "https://super-sasta-deals.example.com/x".into(),
                price_minor: 10000,
                currency: "INR".into(),
                brand: Some("amazon".into()),
                seller_identity: Some(false),
                refund_policy: Some(false),
                contact: Some(false),
                urgent_language: true,
                image_url: Some("https://super-sasta-deals.example.com/x.jpg".into()),
                image_source: Some("screenshot".into()),
                image_variant: None,
                image_hash: None,
                expected_image_hash: None,
                image_alt: Some("product".into()),
            },
            Offer {
                id: "amazon".into(),
                url: "https://www.amazon.in/x".into(),
                price_minor: 50000,
                currency: "INR".into(),
                brand: Some("amazon".into()),
                seller_identity: Some(true),
                refund_policy: Some(true),
                contact: Some(true),
                urgent_language: false,
                image_url: Some("https://www.amazon.in/x.jpg".into()),
                image_source: Some("product".into()),
                image_variant: Some("black".into()),
                image_hash: Some("abc123".into()),
                expected_image_hash: Some("abc123".into()),
                image_alt: Some("product black".into()),
            },
            Offer {
                id: "flipkart".into(),
                url: "https://www.flipkart.com/x".into(),
                price_minor: 52000,
                currency: "INR".into(),
                brand: Some("flipkart".into()),
                seller_identity: Some(true),
                refund_policy: Some(true),
                contact: Some(true),
                urgent_language: false,
                image_url: None,
                image_source: None,
                image_variant: None,
                image_hash: None,
                expected_image_hash: None,
                image_alt: None,
            },
        ];
        let c = compare_with(&offers, &[], 1_800_000_000).unwrap();
        assert_eq!(c.cheapest_overall.as_deref(), Some("cheap-unknown"));
        assert_eq!(c.recommended.as_deref(), Some("amazon"));
        assert!(c.warning.as_deref().unwrap_or("").contains("verified nahi"));
        assert!(
            !c.offers
                .iter()
                .find(|o| o.id == "cheap-unknown")
                .unwrap()
                .recommended
        );
    }
    #[test]
    fn all_unknown_no_recommendation() {
        let offers = vec![Offer {
            id: "a".into(),
            url: "https://shop-a.example.com".into(),
            price_minor: 100,
            currency: "INR".into(),
            brand: None,
            seller_identity: None,
            refund_policy: None,
            contact: None,
            urgent_language: false,
            image_url: None,
            image_source: None,
            image_variant: None,
            image_hash: None,
            expected_image_hash: None,
            image_alt: None,
        }];
        let c = compare_with(&offers, &[], 1).unwrap();
        assert_eq!(c.recommended, None);
        assert_eq!(c.cheapest_verified, None);
    }
    #[test]
    fn override_scoped_and_expiry() {
        let mut i = input("https://new-shop.example.com/pay");
        i.action = TrustAction::Payment;
        i.now_unix = 100;
        let ov = vec![OverrideGrant {
            origin: "https://new-shop.example.com".into(),
            action: TrustAction::Payment,
            expires_at_unix: 200,
        }];
        let a = assess_with(&i, &[], &ov).unwrap();
        assert!(a.override_applied);
        assert_eq!(a.decision, "allow_with_override");
        i.now_unix = 300;
        let b = assess_with(&i, &[], &ov).unwrap();
        assert!(!b.override_applied);
        assert_eq!(b.decision, "stop_for_user");
        i.now_unix = 100;
        i.action = TrustAction::Login;
        let c = assess_with(&i, &[], &ov).unwrap();
        assert!(!c.override_applied);
    }
    #[test]
    fn registry_add_remove_tamper() {
        let dir = tempfile::tempdir().unwrap();
        let s = TrustStore::new(dir.path().to_path_buf());
        assert!(s.add_trusted("https://shop.example.com", false).is_err());
        s.add_trusted("https://shop.example.com", true).unwrap();
        assert_eq!(
            s.trusted_origins().unwrap(),
            vec!["https://shop.example.com"]
        );
        let mut i = input("https://shop.example.com/pay");
        i.action = TrustAction::Payment;
        assert_eq!(s.assess(&i).unwrap().label, TrustLabel::Verified);
        assert!(s.remove_trusted("https://shop.example.com").unwrap());
        s.add_trusted("https://shop.example.com", true).unwrap();
        let p = dir.path().join("trust-registry.json");
        let txt = std::fs::read_to_string(&p)
            .unwrap()
            .replace("shop.example.com", "evil.example.com");
        std::fs::write(&p, txt).unwrap();
        assert!(s.trusted_origins().is_err());
    }
    #[test]
    fn handoff_only_important_step_with_resume() {
        let b = assess(&input("https://www.amazon.in/x"));
        assert!(!b.handoff.required);
        let mut i = input("https://www.amazon.in/checkout");
        i.brand = Some("amazon".into());
        i.action = TrustAction::Payment;
        let a = assess(&i);
        assert!(a.handoff.required);
        assert_eq!(a.handoff.step.as_deref(), Some("payment"));
        assert!(a.handoff.resume_token.as_deref().unwrap_or("").len() == 64);
        assert!(a
            .handoff
            .prepared_state
            .iter()
            .any(|x| x == "form_prepared"));
        assert!(a
            .handoff
            .user_instruction_hinglish
            .as_deref()
            .unwrap_or("")
            .contains("Sirf"));
        let mut j = input("https://new-shop.example.com/pay");
        j.action = TrustAction::Payment;
        let c = assess(&j);
        assert!(c.handoff.required);
        assert_eq!(c.decision, "stop_for_user");
    }
    #[test]
    fn receipt_hash_stable_and_no_credentials_echoed() {
        let mut i = input("https://user:secretpass@evil.example.com/pay?otp=123456");
        i.action = TrustAction::Payment;
        let a = assess(&i);
        assert_eq!(a.receipt_sha256.len(), 64);
        let j = serde_json::to_string(&a).unwrap();
        assert!(!j.contains("secretpass"));
        assert!(!j.contains("123456"));
    }
}
