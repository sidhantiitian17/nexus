//! TRADE-05: deterministic strategy setup — trading-firm jaisa
//! khud-decide setup, lekin ghara code mein bandha hai.
//!
//! Plan + ek approval: user amount + broker deta hai, plan plain
//! bhasha mein dikhta hai (broker naam samet), plan_id hash-
//! binding hai broker samet — approval ke baad plan ya broker
//! badla toh approval lagu hi nahi. Dusri approval error hai.
//! Hallucination guard: model sirf prefed workflow trigger kar
//! sakta hai, schema-bandha JSON (deny_unknown_fields — qty/side/
//! price jaise order fields aaye toh reject). Order model kabhi
//! seedha nahi deta; qty/price/side engine ginata hai.
//! Decision engine: same input = same decision + same
//! decision_id, har decision ke reason codes record hote hain.
//! Stop-loss aur max-loss floor workflow se upar hain.
//! Fill decision wale tick par kabhi nahi: order pending rehta
//! hai aur usi symbol ke agle tick (strictly baad ka observed_at)
//! par us tick ke reference price par fill hota hai, agar limit
//! ke andar marketable ho; warna reject/expire. Slippage, fees
//! ya tax ka koi model nahi hai — ye saaf seema hai, result un
//! hisso mein ab bhi optimistic ho sakta hai.
//! Execution sirf PaperBook par hai — asli venue tak raasta API
//! mein hai hi nahi (TRADE-04 structural guarantee). Har trigger,
//! reject samet, hash-chained journal mein likha jaata hai.
//! TRADE-08: `open_journaled` wahi journal file mein fsync karke
//! rakhta hai (`*.strategy.paper.journal`, 0600, single-writer
//! flock, plan-bound header) — restart par approval, pending
//! order, marks, fills, kill aur audit replay se wapas aate
//! hain. Paper fill ka bahari asar nahi hai, isliye settled
//! record fsync se pehle crash = pending wapas, agle tick par
//! settle; duplicate bahari order ka sawaal hi nahi.
//! Asli paisa/account/credential yahan kahin nahi hai.

use crate::human_approval::{self, files};
use crate::trade::{Order, PaperAccount, PaperBook, PaperConfig, PaperReceipt, RiskEnvelope, Side};
use crate::tradecore::{
    grant::ApprovalVerifier as _,
    types::{Canon, Digest, Refusal},
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Workflow {
    Momentum,
    MeanReversion,
    Breakout,
    RiskOff,
}

impl Workflow {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "momentum" => Some(Self::Momentum),
            "mean-reversion" => Some(Self::MeanReversion),
            "breakout" => Some(Self::Breakout),
            "risk-off" => Some(Self::RiskOff),
            _ => None,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Momentum => "momentum",
            Self::MeanReversion => "mean-reversion",
            Self::Breakout => "breakout",
            Self::RiskOff => "risk-off",
        }
    }
}

/// Broker chunav. Plan ka hissa hai, isliye paribhasha yahin
/// hai; `feed` adapter seam ise re-export karta hai
/// (`feed::BrokerKind`) — ek hi sach, do jagah naam nahi.
/// Naya broker = ek variant + feed mein ek adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrokerKind {
    #[default]
    Mock,
    Dhan,
    Upstox,
    Fyers,
}

impl BrokerKind {
    pub const ALL: [Self; 4] = [Self::Mock, Self::Dhan, Self::Upstox, Self::Fyers];

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "mock" => Ok(Self::Mock),
            "dhan" => Ok(Self::Dhan),
            "upstox" => Ok(Self::Upstox),
            "fyers" => Ok(Self::Fyers),
            _ => Err("FEED_BROKER_UNKNOWN".into()),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Mock => "mock",
            Self::Dhan => "dhan",
            Self::Upstox => "upstox",
            Self::Fyers => "fyers",
        }
    }
}

/// User ka diya amount + hadd + broker chunav. Jo approve hota
/// hai wahi bandhta hai: plan_id canonical fields (broker
/// samet) ka SHA-256 hai, ek bhi field badla — broker badla
/// toh bhi — naya plan, nayi approval; purani approval naye
/// broker par lagu hi nahi hoti.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TradePlan {
    /// Purane (v1) journal header mein ye field nahi tha;
    /// default Mock se parse hoga, phir version check use
    /// PLAN_MISMATCH par fail-closed rok dega — purani
    /// approval naye binding par kabhi nahi chalegi.
    #[serde(default)]
    pub broker: BrokerKind,
    pub amount_minor: u64,
    pub max_loss_minor: u64,
    pub symbols: Vec<String>,
    pub expires_at: u64,
}

impl TradePlan {
    pub fn new(
        broker: BrokerKind,
        amount_minor: u64,
        max_loss_minor: u64,
        symbols: Vec<String>,
        expires_at: u64,
    ) -> Result<Self, String> {
        if amount_minor == 0 || max_loss_minor == 0 || max_loss_minor > amount_minor {
            return Err("STRATEGY_PLAN_AMOUNTS".into());
        }
        if symbols.is_empty()
            || symbols.iter().any(|s| {
                s.is_empty()
                    || s.len() > 20
                    || !s
                        .chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            })
        {
            return Err("STRATEGY_PLAN_SYMBOLS".into());
        }
        let mut symbols = symbols;
        symbols.sort();
        symbols.dedup();
        Ok(Self {
            broker,
            amount_minor,
            max_loss_minor,
            symbols,
            expires_at,
        })
    }

    pub fn plan_id(&self) -> String {
        // v2: broker canonical hash mein bandha hai. v1 plan_id
        // (bina broker) ab kisi plan se match nahi karega —
        // purani approval jaan-bujhkar bekaar, fail-closed.
        let canonical = serde_json::to_string(&(
            "nexus.trade.plan.v2",
            "PAPER",
            self.broker.as_str(),
            self.amount_minor,
            self.max_loss_minor,
            &self.symbols,
            self.expires_at,
        ))
        .unwrap_or_default();
        sha16(canonical.as_bytes())
    }

    /// Plain Hinglish plan — approval se pehle user yahi padhta hai.
    pub fn plain_text(&self) -> String {
        format!(
            "PAPER MODE — nakli paisa hai, asli paisa nahi lagega. Profit ki koi guarantee nahi hai.\n\
             Tumne Rs {} diye. Sabse bura ho toh max loss Rs {} — wahan pahunchte hi khareedna band, sirf exit hoga.\n\
             Sirf ye share: {}. Iske bahar kuch nahi. Hamesha limit order, leverage/short/F&O kabhi nahi.\n\
             Broker chunav: {} — ye plan mein bandha hai; broker badla toh ye approval lagu nahi, nayi approval lagegi.\n\
             AI khud decide karega: kab khareedna/bechna hai prefed workflow ke niyamon se, kitne share hadd ke andar.\n\
             AI kabhi nahi karega: amount badhaana, doosra share, broker badalna, samay badhaana, rukne ke baad khud shuru karna.\n\
             Rukna ho toh kill switch — naye order turant band. Plan pehchan: {}",
            self.amount_minor / 100,
            self.max_loss_minor / 100,
            self.symbols.join(", "),
            self.broker.as_str(),
            &self.plan_id()[..8]
        )
    }
}

/// Market signal — saara integer (paise/bps), float kahin nahi.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Signal {
    pub symbol: String,
    pub reference_price_minor: u64,
    pub momentum_bps: i64,
    pub trend_bps: i64,
    pub volatility_bps: u64,
    pub volume_ratio_bps: u64,
    pub observed_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub qty: u64,
    pub entry_price_minor: u64,
}
impl Position {
    pub fn flat() -> Self {
        Self {
            qty: 0,
            entry_price_minor: 0,
        }
    }
}

/// Model ka trigger — schema-bandha. deny_unknown_fields matlab
/// qty/side/price jaisa koi order field aaya toh poora trigger
/// reject: model workflow chunta hai, order kabhi nahi deta.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawTrigger {
    workflow: String,
    symbol: String,
    confidence_bps: u64,
    signal_observed_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelTrigger {
    pub workflow: Workflow,
    pub symbol: String,
    pub confidence_bps: u64,
    pub signal_observed_at: u64,
}

/// Signal kitna purana chalega — isse purana trigger stale reject.
pub const MAX_SIGNAL_AGE_SECS: u64 = 5;
pub const MIN_CONFIDENCE_BPS: u64 = 5_000;

pub fn parse_model_trigger(raw: &str, plan: &TradePlan, now: u64) -> Result<ModelTrigger, String> {
    let parsed: RawTrigger =
        serde_json::from_str(raw).map_err(|_| "STRATEGY_TRIGGER_SCHEMA".to_string())?;
    let workflow = Workflow::parse(&parsed.workflow).ok_or("STRATEGY_TRIGGER_WORKFLOW")?;
    if !plan.symbols.iter().any(|s| s == &parsed.symbol) {
        return Err("STRATEGY_TRIGGER_SYMBOL".into());
    }
    if !(MIN_CONFIDENCE_BPS..=10_000).contains(&parsed.confidence_bps) {
        return Err("STRATEGY_TRIGGER_CONFIDENCE".into());
    }
    if parsed.signal_observed_at > now || now - parsed.signal_observed_at > MAX_SIGNAL_AGE_SECS {
        return Err("STRATEGY_TRIGGER_STALE".into());
    }
    Ok(ModelTrigger {
        workflow,
        symbol: parsed.symbol,
        confidence_bps: parsed.confidence_bps,
        signal_observed_at: parsed.signal_observed_at,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Action {
    Buy,
    Sell,
    Hold,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Decision {
    pub action: Action,
    pub symbol: String,
    pub qty: u64,
    pub limit_price_minor: u64,
    pub reason_codes: Vec<String>,
    pub decision_id: String,
}

fn sha16(bytes: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, bytes);
    digest
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()[..16]
        .to_string()
}

/// Deterministic decision engine. Model ne workflow chuna; yahan
/// ke niyam prefed hain aur har faisle ke kaaran codes mein hain.
/// Same (plan, trigger, signal, position, cash) = same decision_id.
pub fn decide(
    plan: &TradePlan,
    trigger: &ModelTrigger,
    signal: &Signal,
    position: &Position,
    cash_minor: u64,
) -> Decision {
    let price = signal.reference_price_minor.max(1);
    let mut reasons: Vec<String> = Vec::new();
    // Stop-loss sabse upar: entry se max-loss hadd ke andar girna
    // (plan max_loss / amount ka anupaat, kam se kam 2%) = exit.
    let stop_bps = ((plan.max_loss_minor * 10_000) / plan.amount_minor).max(200);
    let (action, qty) = if position.qty > 0
        && position.entry_price_minor > 0
        && price * 10_000 <= position.entry_price_minor * (10_000 - stop_bps.min(9_999))
    {
        reasons.push("STOP_LOSS".into());
        (Action::Sell, position.qty)
    } else {
        match trigger.workflow {
            Workflow::RiskOff => {
                if position.qty > 0 {
                    reasons.push("RISK_OFF_EXIT".into());
                    (Action::Sell, position.qty)
                } else {
                    reasons.push("RISK_OFF_FLAT".into());
                    (Action::Hold, 0)
                }
            }
            Workflow::Momentum => {
                if position.qty > 0 {
                    reasons.push("POSITION_OPEN_HOLD".into());
                    (Action::Hold, 0)
                } else if signal.momentum_bps >= 150
                    && signal.trend_bps >= 100
                    && signal.volatility_bps <= 400
                {
                    reasons.push("MOMENTUM_CONFIRMED".into());
                    // Sizing deterministic tier: momentum jitna tez,
                    // allocation utna, cap amount ka 50%.
                    let alloc_bps = if signal.momentum_bps >= 400 {
                        5_000
                    } else if signal.momentum_bps >= 250 {
                        3_500
                    } else {
                        2_500
                    };
                    buy_qty(plan, cash_minor, price, alloc_bps, &mut reasons)
                } else {
                    reasons.push("MOMENTUM_WEAK".into());
                    (Action::Hold, 0)
                }
            }
            Workflow::MeanReversion => {
                if position.qty > 0 && signal.momentum_bps < 200 {
                    reasons.push("POSITION_OPEN_HOLD".into());
                    (Action::Hold, 0)
                } else if signal.momentum_bps <= -200 && signal.volatility_bps <= 300 {
                    reasons.push("OVERSOLD_REVERSION".into());
                    buy_qty(plan, cash_minor, price, 2_000, &mut reasons)
                } else if signal.momentum_bps >= 200 && position.qty > 0 {
                    reasons.push("REVERSION_COMPLETE".into());
                    (Action::Sell, position.qty)
                } else {
                    reasons.push("NO_REVERSION_SETUP".into());
                    (Action::Hold, 0)
                }
            }
            Workflow::Breakout => {
                if position.qty > 0 {
                    reasons.push("POSITION_OPEN_HOLD".into());
                    (Action::Hold, 0)
                } else if signal.momentum_bps >= 300 && signal.volume_ratio_bps >= 15_000 {
                    reasons.push("BREAKOUT_VOLUME_CONFIRMED".into());
                    buy_qty(plan, cash_minor, price, 4_000, &mut reasons)
                } else {
                    reasons.push("NO_BREAKOUT".into());
                    (Action::Hold, 0)
                }
            }
        }
    };
    // Limit price bandha hua, lekin next-tick fill ke hisaab se:
    // buy reference +100bps (1% tak upar chase, zyada nahi);
    // sell/exit reference -1000bps (10% slippage tolerance) —
    // crash mein exit limit ke peeche phansna sabse bura hai,
    // gym blind-driver ne dikhaya ki tang sell limit position
    // ko exit hi nahi karne deti. Fill hamesha agle tick ke
    // reference par hota hai, limit sirf hadd hai.
    let limit_price_minor = match action {
        Action::Buy => price + (price / 100).max(1),
        Action::Sell => price.saturating_sub((price / 10).max(1)).max(1),
        Action::Hold => price,
    };
    let canonical = serde_json::to_string(&(
        plan.plan_id(),
        trigger.workflow.name(),
        &trigger.symbol,
        signal,
        position.qty,
        position.entry_price_minor,
        cash_minor,
        format!("{action:?}"),
        qty,
        limit_price_minor,
        &reasons,
    ))
    .unwrap_or_default();
    Decision {
        action,
        symbol: trigger.symbol.clone(),
        qty,
        limit_price_minor,
        reason_codes: reasons,
        decision_id: sha16(canonical.as_bytes()),
    }
}

fn buy_qty(
    plan: &TradePlan,
    cash_minor: u64,
    price: u64,
    alloc_bps: u64,
    reasons: &mut Vec<String>,
) -> (Action, u64) {
    let alloc = (plan.amount_minor * alloc_bps / 10_000).min(cash_minor);
    let qty = alloc / price;
    if qty == 0 {
        reasons.push("INSUFFICIENT_FOR_ONE_SHARE".into());
        (Action::Hold, 0)
    } else {
        (Action::Buy, qty)
    }
}

/// Pending order ka agle tick par nateeja. `receipt` hai toh
/// PaperBook tak gaya (Filled ya limit-not-marketable Rejected);
/// `receipt` nahi hai toh preview/submit par hi reject hua aur
/// `reject_reason` mein code hai. Fill price receipt ke andar hai
/// aur hamesha fill tick ka reference price hai, decision tick
/// ka kabhi nahi.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettledOrder {
    pub decision_id: String,
    pub symbol: String,
    pub side: Side,
    pub qty: u64,
    pub limit_price_minor: u64,
    pub decided_at: u64,
    pub fill_tick_observed_at: u64,
    pub receipt: Option<PaperReceipt>,
    pub reject_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerOutcome {
    pub decision: Decision,
    /// Decision Buy/Sell tha aur order agle tick ke liye pending
    /// queue ho gaya (is tick par fill nahi hua).
    pub queued: bool,
    /// Is tick par pehle se pending order settle hua ho toh uska
    /// nateeja; ye current decision ka fill nahi hai.
    pub settled: Option<SettledOrder>,
}

struct PendingOrder {
    order: Order,
    decision_id: String,
    decided_at: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct JournalRecord {
    seq: u64,
    kind: String,
    detail: String,
    prev_hash: String,
    hash: String,
}

/// Journal wale plan ki approval ki maang. Signature apne domain,
/// journal ke poore path aur poore plan par hota hai, isliye wo na
/// doosre journal par chalta hai, na kisi aur kism ki approval par.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApprovalRequest {
    version: u8,
    journal: String,
    plan: TradePlan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignedApproval {
    plan_id: String,
    key_id: String,
    signature: String,
}

impl ApprovalRequest {
    pub const KIND: &'static str = "strategy";

    pub fn new(path: &std::path::Path, plan: TradePlan) -> Result<Self, String> {
        let full = std::fs::canonicalize(path).map_err(|_| "STRATEGY_JOURNAL_IO")?;
        Ok(Self {
            version: 1,
            journal: full.to_str().ok_or("STRATEGY_JOURNAL_IO")?.to_string(),
            plan,
        })
    }

    pub fn plan(&self) -> &TradePlan {
        &self.plan
    }

    fn message(&self) -> Vec<u8> {
        let p = &self.plan;
        let mut c = Canon::new("nexus.strategy.approval.v1");
        c.str(&self.journal).str(p.broker.as_str());
        c.u64(p.amount_minor)
            .u64(p.max_loss_minor)
            .u64(p.expires_at);
        c.u64(p.symbols.len() as u64);
        for s in &p.symbols {
            c.str(s);
        }
        c.as_bytes().to_vec()
    }

    pub fn digest(&self) -> Digest {
        human_approval::sha256(&self.message())
    }

    pub fn encode(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Refusal> {
        let bad = |why: &str| Refusal::new("HUMAN_PENDING_INVALID", why);
        let r: Self = serde_json::from_slice(bytes).map_err(|_| bad("not a strategy request"))?;
        let p = &r.plan;
        // Wahi niyam jo naye plan par lagte hain; aur jo file mein tha wahi
        // dobara likha jaaye, warna kuch aisa tha jo dikhaya nahi jaata.
        let rebuilt = TradePlan::new(
            p.broker,
            p.amount_minor,
            p.max_loss_minor,
            p.symbols.clone(),
            p.expires_at,
        );
        if r.version != 1 || rebuilt.as_ref() != Ok(p) || r.encode() != bytes {
            return Err(bad("the plan is not in its exact form"));
        }
        Ok(r)
    }

    pub fn human_text(&self) -> String {
        let p = &self.plan;
        let rupees = |m: u64| format!("Rs {}.{:02}", m / 100, m % 100);
        format!(
            "Maximum loss set in this plan: {}.\nMoney put in: {}.\nPAPER trading, no real money.\n\
             Shares: {}. Broker: {}.\nEnds at unix time {}.\nJournal: {}\n\n{}\n",
            rupees(p.max_loss_minor),
            rupees(p.amount_minor),
            p.symbols.join(", "),
            p.broker.as_str(),
            p.expires_at,
            self.journal,
            p.plain_text()
        )
    }

    pub fn sign(&self, key: &human_approval::SigningKey) -> SignedApproval {
        SignedApproval {
            plan_id: self.plan.plan_id(),
            key_id: key.key_id().to_string(),
            signature: human_approval::hex(&key.sign(&self.message())),
        }
    }

    fn verify(&self, signed: &SignedApproval) -> Result<(), String> {
        let verifier =
            human_approval::load_trusted_verifier().map_err(|_| "STRATEGY_NO_APPROVER")?;
        let sig = human_approval::unhex(&signed.signature).ok_or("STRATEGY_BAD_SIGNATURE")?;
        if signed.plan_id != self.plan.plan_id()
            || !verifier.verify(&signed.key_id, &self.message(), &sig)
        {
            return Err("STRATEGY_BAD_SIGNATURE".into());
        }
        Ok(())
    }

    /// Root command jahan padhta hai wahan maang rakho; command batao.
    fn ask(&self, user: &files::User) -> Result<String, String> {
        let code = human_approval::short_code(&self.digest());
        files::write(user, files::PENDING, Self::KIND, &code, &self.encode())
            .map_err(human_approval::text)?;
        Ok(format!("sudo -k nexus approve strategy {code}"))
    }

    fn answer(&self, user: &files::User) -> Option<SignedApproval> {
        let code = human_approval::short_code(&self.digest());
        let max = files::MAX_APPROVAL;
        let bytes = files::read(user, files::SIGNED, Self::KIND, &code, max).ok()?;
        serde_json::from_slice(&bytes).ok()
    }
}

/// Approved plan + paper book + hash-chained trigger journal.
/// Approval ek hi baar; bina approval ya expiry ke baad trigger
/// execute nahi hota, lekin journal mein likha zaroor jaata hai.
pub struct StrategySession {
    plan: TradePlan,
    approved_plan_id: Option<String>,
    book: PaperBook,
    journal: Vec<JournalRecord>,
    order_seq: u64,
    /// Har symbol ka aakhri dekha gaya price (mark). Equity mein har
    /// position apne mark par ginti hai — trigger wale symbol ke
    /// price par saari positions ginna multi-symbol mein equity
    /// jhoothi bana deta tha (kabhi floor bypass, kabhi jhootha
    /// block). Mark na ho toh value 0: fail-closed, optimistic
    /// kabhi nahi. Position sirf isi session ke trigger se banti
    /// hai, isliye uska mark hamesha record hota hai.
    marks: HashMap<String, u64>,
    /// Symbol-wise ek pending order: decision tick ke baad agle
    /// tick ka intezaar. Ek symbol par dusra order tab tak queue
    /// nahi hota jab tak pehla settle/expire na ho.
    pending: HashMap<String, PendingOrder>,
    /// TRADE-08 file journal; None = sirf in-memory session.
    file_journal: Option<StrategyJournal>,
}

/// TRADE-08 durable strategy journal. TRADE-03/06 wali hi
/// hifazat: 0600, symlink refuse, replay se pehle exclusive
/// flock, append se pehle inode identity, torn final line
/// truncate, beech corruption/tamper hash-chain par refuse,
/// append fail ke baad is process mein phir append kabhi nahi
/// (broken — reopen karke resume karo).
struct StrategyJournal {
    path: std::path::PathBuf,
    lock_file: std::fs::File,
    seq: u64,
    last_hash: String,
    broken: bool,
}

fn sha256_hex(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl StrategyJournal {
    fn append(&mut self, mut record: serde_json::Value) -> Result<(), String> {
        use std::io::Write;
        use std::os::unix::fs::MetadataExt;
        if self.broken {
            return Err("STRATEGY_JOURNAL_IO".into());
        }
        let same_file = match (std::fs::metadata(&self.path), self.lock_file.metadata()) {
            (Ok(at_path), Ok(locked)) => {
                at_path.dev() == locked.dev() && at_path.ino() == locked.ino()
            }
            _ => false,
        };
        if !same_file {
            self.broken = true;
            return Err("STRATEGY_JOURNAL_IO".into());
        }
        self.seq += 1;
        record["seq"] = serde_json::json!(self.seq);
        record["prev"] = serde_json::json!(self.last_hash);
        let canonical = serde_json::to_string(&record).unwrap_or_default();
        let hash = sha256_hex(format!("{}:{canonical}", self.last_hash).as_bytes());
        record["hash"] = serde_json::json!(hash);
        let line = serde_json::to_string(&record).map_err(|_| "STRATEGY_JOURNAL_IO")?;
        let written = std::fs::OpenOptions::new()
            .append(true)
            .open(&self.path)
            .and_then(|mut file| {
                file.write_all(line.as_bytes())
                    .and_then(|_| file.write_all(b"\n"))
                    .and_then(|_| file.sync_all())
            });
        if written.is_err() {
            self.broken = true;
            return Err("STRATEGY_JOURNAL_IO".into());
        }
        self.last_hash = hash;
        Ok(())
    }
}

impl StrategySession {
    pub fn new(plan: TradePlan) -> Result<Self, String> {
        let book = PaperBook::new(PaperConfig {
            envelope: RiskEnvelope {
                allowed_symbols: plan.symbols.clone(),
                max_notional_minor: plan.amount_minor,
                max_qty_per_order: 1_000_000,
                max_orders: 10_000,
                price_band_bps: 1_000,
                expires_at: plan.expires_at,
            },
            starting_balance_minor: plan.amount_minor,
        })?;
        Ok(Self {
            plan,
            approved_plan_id: None,
            book,
            journal: Vec::new(),
            order_seq: 0,
            marks: HashMap::new(),
            pending: HashMap::new(),
            file_journal: None,
        })
    }

    fn record(&mut self, kind: &str, detail: String) -> Result<(), String> {
        self.record_payload(kind, detail, serde_json::json!({}))
    }

    /// In-memory audit + (journaled session mein) file record
    /// fsync ke saath. File likhna fail = session broken: is
    /// process mein aage koi op nahi, reopen karke aakhri
    /// durable state se resume karo. Caller ko Err milta hai,
    /// jhootha Ok kabhi nahi.
    fn record_payload(
        &mut self,
        kind: &str,
        detail: String,
        payload: serde_json::Value,
    ) -> Result<(), String> {
        if let Some(journal) = &mut self.file_journal {
            let record = serde_json::json!({
                "kind": kind, "detail": detail, "payload": payload,
            });
            journal.append(record)?;
        }
        let seq = self.journal.len() as u64 + 1;
        let prev_hash = self
            .journal
            .last()
            .map(|r| r.hash.clone())
            .unwrap_or_else(|| "genesis".into());
        let hash = sha16(format!("{seq}|{kind}|{detail}|{prev_hash}").as_bytes());
        self.journal.push(JournalRecord {
            seq,
            kind: kind.into(),
            detail,
            prev_hash,
            hash,
        });
        Ok(())
    }

    fn journal_broken(&self) -> bool {
        self.file_journal
            .as_ref()
            .map(|j| j.broken)
            .unwrap_or(false)
    }

    /// TRADE-08: journaled session kholo ya banao. Path
    /// `*.strategy.paper.journal` hona chahiye (paper/real/
    /// strategy confusion ki pehli parat); header plan ke pure
    /// fields (broker samet, hash-chain ke andar) se bandha
    /// hai — broker badla toh STRATEGY_JOURNAL_BROKER_MISMATCH,
    /// baaki plan badla toh STRATEGY_JOURNAL_PLAN_MISMATCH,
    /// dono fail-closed. Replay approval, marks,
    /// pending, fills (PaperBook par dobara preview+submit —
    /// deterministic hai, receipt record se milna chahiye),
    /// kill aur audit wapas laata hai.
    pub fn open_journaled(plan: TradePlan, path: &std::path::Path) -> Result<Self, String> {
        use std::io::{Read, Seek, SeekFrom};
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
        let namespace_ok = path
            .file_name()
            .map(|n| n.to_string_lossy().ends_with(".strategy.paper.journal"))
            .unwrap_or(false);
        if !namespace_ok {
            return Err("STRATEGY_JOURNAL_NAMESPACE".into());
        }
        if let Ok(md) = std::fs::symlink_metadata(path) {
            if md.file_type().is_symlink() {
                return Err("STRATEGY_JOURNAL_SYMLINK".into());
            }
            if md.permissions().mode() & 0o077 != 0 {
                return Err("STRATEGY_JOURNAL_PERMS".into());
            }
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|_| "STRATEGY_JOURNAL_IO")?;
            }
        }
        let mut lock_file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
            .map_err(|e| {
                if e.raw_os_error() == Some(libc::ELOOP) {
                    "STRATEGY_JOURNAL_SYMLINK".to_string()
                } else {
                    "STRATEGY_JOURNAL_IO".to_string()
                }
            })?;
        // Bounded wait: a forked child (any spawn in this process) briefly
        // shares the open file description, and with it the flock, until
        // exec closes it. Wait up to ~100 ms for that to clear; a live
        // writer holds longer and is still refused.
        let mut tries = 0u32;
        loop {
            match lock_file.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) if tries < 20 => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    return Err("STRATEGY_JOURNAL_LOCKED".into());
                }
                Err(std::fs::TryLockError::Error(_)) => {
                    return Err("STRATEGY_JOURNAL_IO".into());
                }
            }
        }
        let locked_md = lock_file.metadata().map_err(|_| "STRATEGY_JOURNAL_IO")?;
        if !locked_md.is_file() {
            return Err("STRATEGY_JOURNAL_IO".into());
        }
        if locked_md.permissions().mode() & 0o077 != 0 {
            return Err("STRATEGY_JOURNAL_PERMS".into());
        }
        match std::fs::metadata(path) {
            Ok(at_path) if at_path.dev() == locked_md.dev() && at_path.ino() == locked_md.ino() => {
            }
            _ => return Err("STRATEGY_JOURNAL_IO".into()),
        }
        let mut session = Self::new(plan)?;
        if locked_md.len() == 0 {
            lock_file.sync_all().map_err(|_| "STRATEGY_JOURNAL_IO")?;
            session.file_journal = Some(StrategyJournal {
                path: path.to_path_buf(),
                lock_file,
                seq: 0,
                last_hash: "0".repeat(64),
                broken: false,
            });
            // Header hash-chain ka pehla record hai: broker
            // plan ke andar bhi hai aur alag field mein bhi —
            // file mein broker badla toh chain hash tootega.
            // version 2 = broker-bound plan; v1 journal replay
            // par PLAN_MISMATCH se rukega (purani approval
            // naye binding par lagu nahi).
            let header = serde_json::json!({
                "kind": "header", "detail": session.plan.plan_id(),
                "payload": {
                    "version": 2, "mode": "PAPER",
                    "broker": session.plan.broker.as_str(),
                    "plan": serde_json::to_value(&session.plan)
                        .map_err(|_| "STRATEGY_JOURNAL_IO")?,
                    "planId": session.plan.plan_id(),
                },
            });
            session.file_journal.as_mut().unwrap().append(header)?;
            return Ok(session);
        }
        lock_file
            .seek(SeekFrom::Start(0))
            .map_err(|_| "STRATEGY_JOURNAL_IO")?;
        let mut raw = Vec::new();
        lock_file
            .read_to_end(&mut raw)
            .map_err(|_| "STRATEGY_JOURNAL_IO")?;
        let text = String::from_utf8(raw).map_err(|_| "STRATEGY_JOURNAL_CORRUPT")?;
        let mut prev = "0".repeat(64);
        let mut seq = 0u64;
        let mut valid_bytes = 0usize;
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        for (i, chunk) in lines.iter().enumerate() {
            let line = chunk.trim_end_matches('\n');
            if line.is_empty() {
                valid_bytes += chunk.len();
                continue;
            }
            let record: serde_json::Value = match serde_json::from_str(line) {
                Ok(v) => v,
                Err(_) if i == lines.len() - 1 => break, // torn tail
                Err(_) => return Err("STRATEGY_JOURNAL_CORRUPT".into()),
            };
            let hash = record["hash"].as_str().ok_or("STRATEGY_JOURNAL_CORRUPT")?;
            let mut unsigned = record.clone();
            unsigned
                .as_object_mut()
                .ok_or("STRATEGY_JOURNAL_CORRUPT")?
                .remove("hash");
            let canonical = serde_json::to_string(&unsigned).unwrap_or_default();
            if record["prev"].as_str() != Some(prev.as_str())
                || record["seq"].as_u64() != Some(seq + 1)
                || sha256_hex(format!("{prev}:{canonical}").as_bytes()) != hash
            {
                return Err("STRATEGY_JOURNAL_CORRUPT".into());
            }
            seq += 1;
            prev = hash.to_string();
            valid_bytes += chunk.len();
            session.replay(&record, path)?;
        }
        if seq == 0 {
            return Err("STRATEGY_JOURNAL_CORRUPT".into());
        }
        if valid_bytes < text.len() {
            lock_file
                .set_len(valid_bytes as u64)
                .and_then(|_| lock_file.sync_all())
                .map_err(|_| "STRATEGY_JOURNAL_IO")?;
        }
        session.file_journal = Some(StrategyJournal {
            path: path.to_path_buf(),
            lock_file,
            seq,
            last_hash: prev,
            broken: false,
        });
        Ok(session)
    }

    /// Ek file record replay karo. Header audit journal mein
    /// nahi jaata (woh file ki pehchan hai, session ka op
    /// nahi); baaki har record in-memory audit mein wahi
    /// kind/detail ke saath wapas aata hai.
    fn replay(&mut self, record: &serde_json::Value, path: &std::path::Path) -> Result<(), String> {
        let corrupt = || "STRATEGY_JOURNAL_CORRUPT".to_string();
        let kind = record["kind"].as_str().ok_or_else(corrupt)?;
        let detail = record["detail"].as_str().ok_or_else(corrupt)?.to_string();
        let payload = &record["payload"];
        match kind {
            "header" => {
                if record["seq"].as_u64() != Some(1) || payload["mode"].as_str() != Some("PAPER") {
                    return Err(corrupt());
                }
                // v1 = broker-binding se pehle ka journal. Uski
                // approval is plan par lagu nahi — corrupt nahi,
                // saaf PLAN_MISMATCH, fail-closed.
                if payload["version"].as_u64() == Some(1) {
                    return Err("STRATEGY_JOURNAL_PLAN_MISMATCH".into());
                }
                if payload["version"].as_u64() != Some(2) {
                    return Err(corrupt());
                }
                let stored: TradePlan =
                    serde_json::from_value(payload["plan"].clone()).map_err(|_| corrupt())?;
                // Broker mismatch alag, saaf code: journal kisi
                // aur broker ke plan ka hai, is session ka nahi.
                if stored.broker != self.plan.broker
                    || payload["broker"].as_str() != Some(self.plan.broker.as_str())
                {
                    return Err("STRATEGY_JOURNAL_BROKER_MISMATCH".into());
                }
                if stored != self.plan || payload["planId"].as_str() != Some(&self.plan.plan_id()) {
                    return Err("STRATEGY_JOURNAL_PLAN_MISMATCH".into());
                }
                return Ok(());
            }
            "approved" => {
                // Approval record bhi broker bandhta hai (hash-
                // chain ke andar): plan_id match ke saath broker
                // field bhi wahi hona chahiye.
                if detail != self.plan.plan_id()
                    || payload["broker"].as_str() != Some(self.plan.broker.as_str())
                    || self.approved_plan_id.is_some()
                {
                    return Err(corrupt());
                }
                // Journal user ki file hai: koi bhi process usme
                // "approved" likh sakta hai. Isliye bina sahi
                // signature wala record approval nahi maana jaata.
                if self.signature_holds(payload, path) {
                    self.approved_plan_id = Some(detail.clone());
                }
            }
            "mark" => {
                let symbol = payload["symbol"].as_str().ok_or_else(corrupt)?;
                let price = payload["priceMinor"]
                    .as_u64()
                    .filter(|p| *p > 0)
                    .ok_or_else(corrupt)?;
                if !self.plan.symbols.iter().any(|s| s == symbol) {
                    return Err(corrupt());
                }
                self.marks.insert(symbol.to_string(), price);
            }
            "order_queued" => {
                let order: Order =
                    serde_json::from_value(payload["order"].clone()).map_err(|_| corrupt())?;
                let decision_id = payload["decisionId"]
                    .as_str()
                    .ok_or_else(corrupt)?
                    .to_string();
                let decided_at = payload["decidedAt"].as_u64().ok_or_else(corrupt)?;
                let order_seq = payload["orderSeq"].as_u64().ok_or_else(corrupt)?;
                if self.pending.contains_key(&order.symbol) || order_seq <= self.order_seq {
                    return Err(corrupt());
                }
                self.order_seq = order_seq;
                self.pending.insert(
                    order.symbol.clone(),
                    PendingOrder {
                        order,
                        decision_id,
                        decided_at,
                    },
                );
            }
            "pending_settled" => {
                let symbol = payload["symbol"].as_str().ok_or_else(corrupt)?;
                let decision_id = payload["decisionId"].as_str().ok_or_else(corrupt)?;
                let pending = self.pending.remove(symbol).ok_or_else(corrupt)?;
                if pending.decision_id != decision_id {
                    return Err(corrupt());
                }
                let order: Order =
                    serde_json::from_value(payload["order"].clone()).map_err(|_| corrupt())?;
                if order != pending.order {
                    return Err(corrupt());
                }
                let reference = payload["referencePriceMinor"]
                    .as_u64()
                    .ok_or_else(corrupt)?;
                let now = payload["now"].as_u64().ok_or_else(corrupt)?;
                // Deterministic paper flow dobara chalao aur
                // record ke nateeje se milao — na mile toh
                // journal jhooth bol raha hai, refuse.
                let outcome = self
                    .book
                    .preview(&order, reference, now)
                    .and_then(|preview| self.book.submit(&preview, now));
                match (
                    outcome,
                    payload["fillPriceMinor"].as_u64(),
                    payload["rejectReason"].as_str(),
                ) {
                    (Ok(receipt), fill, reject) => {
                        if receipt.fill_price_minor != fill || receipt.reason.as_deref() != reject {
                            return Err(corrupt());
                        }
                    }
                    (Err(code), None, Some(reject)) if code == reject => {}
                    _ => return Err(corrupt()),
                }
            }
            "pending_expired" => {
                let ids = payload["decisionIds"].as_array().ok_or_else(corrupt)?;
                for id in ids {
                    let id = id.as_str().ok_or_else(corrupt)?;
                    let symbol = self
                        .pending
                        .iter()
                        .find(|(_, p)| p.decision_id == id)
                        .map(|(s, _)| s.clone())
                        .ok_or_else(corrupt)?;
                    self.pending.remove(&symbol);
                }
            }
            "kill" => {
                self.pending.clear();
                self.book.kill().map_err(|_| corrupt())?;
            }
            _ => {}
        }
        // Audit wapas: file_journal abhi None hai replay ke
        // dauraan, isliye record() sirf in-memory likhega.
        self.record(kind, detail)
    }

    /// Sirf in-memory session ke liye: demo, gym aur recorded feed, jo
    /// isi process mein fixture data par chalte aur mit jaate hain. User ke
    /// journal par bare plan-id kabhi approval nahi hai — wahan sirf
    /// insaan ka signature chalta hai (`approve_signed`).
    pub fn approve(&mut self, plan_id: &str, now: u64) -> Result<(), String> {
        if self.file_journal.is_some() {
            self.record("approve_rejected", "STRATEGY_HUMAN_ONLY".into())?;
            return Err("STRATEGY_HUMAN_ONLY".into());
        }
        self.approve_with(plan_id, now, None)
    }

    fn signature_holds(&self, payload: &serde_json::Value, path: &std::path::Path) -> bool {
        let Ok(signed) = serde_json::from_value::<SignedApproval>(payload["human"].clone()) else {
            return false;
        };
        ApprovalRequest::new(path, self.plan.clone()).is_ok_and(|r| r.verify(&signed).is_ok())
    }

    /// Insaan ne root command se jo sign kiya, wahi journal approve karta hai.
    pub fn approve_signed(&mut self, signed: &SignedApproval, now: u64) -> Result<(), String> {
        let path = match &self.file_journal {
            Some(j) => j.path.clone(),
            None => return Err("STRATEGY_HUMAN_ONLY".into()),
        };
        if let Err(code) =
            ApprovalRequest::new(&path, self.plan.clone()).and_then(|r| r.verify(signed))
        {
            self.record("approve_rejected", code.clone())?;
            return Err(code);
        }
        self.approve_with(&self.plan.plan_id(), now, Some(signed))
    }

    fn approve_with(
        &mut self,
        plan_id: &str,
        now: u64,
        human: Option<&SignedApproval>,
    ) -> Result<(), String> {
        if self.journal_broken() {
            return Err("STRATEGY_JOURNAL_IO".into());
        }
        if self.approved_plan_id.is_some() {
            self.record("approve_rejected", "STRATEGY_ALREADY_APPROVED".into())?;
            return Err("STRATEGY_ALREADY_APPROVED".into());
        }
        if plan_id != self.plan.plan_id() {
            self.record("approve_rejected", "STRATEGY_PLAN_HASH_MISMATCH".into())?;
            return Err("STRATEGY_PLAN_HASH_MISMATCH".into());
        }
        if now > self.plan.expires_at {
            self.record("approve_rejected", "STRATEGY_PLAN_EXPIRED".into())?;
            return Err("STRATEGY_PLAN_EXPIRED".into());
        }
        self.approved_plan_id = Some(plan_id.to_string());
        self.record_payload(
            "approved",
            plan_id.to_string(),
            serde_json::json!({
                "planId": plan_id, "broker": self.plan.broker.as_str(), "human": human,
            }),
        )?;
        Ok(())
    }

    pub fn trigger(
        &mut self,
        raw_model_output: &str,
        signal: &Signal,
        now: u64,
    ) -> Result<TriggerOutcome, String> {
        if self.journal_broken() {
            return Err("STRATEGY_JOURNAL_IO".into());
        }
        if self.approved_plan_id.is_none() {
            self.record("trigger_rejected", "STRATEGY_NOT_APPROVED".into())?;
            return Err("STRATEGY_NOT_APPROVED".into());
        }
        if now > self.plan.expires_at {
            self.expire_all_pending("STRATEGY_PLAN_EXPIRED")?;
            self.record("trigger_rejected", "STRATEGY_PLAN_EXPIRED".into())?;
            return Err("STRATEGY_PLAN_EXPIRED".into());
        }
        let trigger = match parse_model_trigger(raw_model_output, &self.plan, now) {
            Ok(t) => t,
            Err(e) => {
                self.record("trigger_rejected", e.clone())?;
                return Err(e);
            }
        };
        if trigger.symbol != signal.symbol || trigger.signal_observed_at != signal.observed_at {
            self.record("trigger_rejected", "STRATEGY_SIGNAL_MISMATCH".into())?;
            return Err("STRATEGY_SIGNAL_MISMATCH".into());
        }
        if signal.reference_price_minor == 0 {
            self.record("trigger_rejected", "STRATEGY_SIGNAL_PRICE".into())?;
            return Err("STRATEGY_SIGNAL_PRICE".into());
        }
        if self.book.is_killed() {
            self.record("trigger_rejected", "STRATEGY_KILLED".into())?;
            return Err("STRATEGY_KILLED".into());
        }
        self.marks
            .insert(signal.symbol.clone(), signal.reference_price_minor);
        self.record_payload(
            "mark",
            format!("{} {}", signal.symbol, signal.reference_price_minor),
            serde_json::json!({
                "symbol": signal.symbol,
                "priceMinor": signal.reference_price_minor,
                "observedAt": signal.observed_at,
            }),
        )?;
        // Ye tick pehle pending order ke liye "agla tick" hai:
        // pehle woh settle ho, phir nayi decision taaze
        // cash/position par bane. Current decision is tick par
        // fill kabhi nahi hogi.
        let settled = self.settle_pending(signal, now)?;
        let account = self.book.account();
        let pos = account
            .positions
            .iter()
            .find(|p| p.symbol == trigger.symbol);
        let position = Position {
            qty: pos.map(|p| p.qty).unwrap_or(0),
            entry_price_minor: pos
                .filter(|p| p.qty > 0)
                .map(|p| p.cost_basis_minor / p.qty)
                .unwrap_or(0),
        };
        // Doosre symbols ke pending buy ka limit notional cash se
        // pehle hi bandha maano, warna do decisions ek hi cash ko
        // do baar size kar dengi.
        let pending_buy_notional: u128 = self
            .pending
            .values()
            .filter(|p| p.order.side == Side::Buy)
            .map(|p| p.order.qty as u128 * p.order.limit_price_minor as u128)
            .sum();
        let available_cash = (account.cash_minor as u128)
            .saturating_sub(pending_buy_notional)
            .min(u64::MAX as u128) as u64;
        let mut decision = decide(&self.plan, &trigger, signal, &position, available_cash);
        // Max-loss floor: equity amount-max_loss par ya neeche hai
        // toh nayi entry band, sirf exit chalega. Equity har
        // position ko uske apne mark par ginti hai.
        let equity = self.equity_minor_u128(&account);
        if decision.action == Action::Buy
            && equity <= (self.plan.amount_minor - self.plan.max_loss_minor) as u128
        {
            decision.action = Action::Hold;
            decision.qty = 0;
            decision.reason_codes.push("MAX_LOSS_FLOOR".into());
        }
        // Isi symbol par pehle se pending hai (ye tick uske liye
        // agla tick nahi tha) toh dusra order queue nahi hoga.
        if decision.action != Action::Hold && self.pending.contains_key(&decision.symbol) {
            decision.action = Action::Hold;
            decision.qty = 0;
            decision.reason_codes.push("PENDING_ORDER_EXISTS".into());
        }
        self.record(
            "trigger",
            format!(
                "{} {} {:?} qty={} reasons={}",
                trigger.workflow.name(),
                decision.decision_id,
                decision.action,
                decision.qty,
                decision.reason_codes.join(",")
            ),
        )?;
        let queued = if decision.action == Action::Hold {
            false
        } else {
            self.order_seq += 1;
            let order = Order {
                client_order_id: format!("strat-{}-{}", decision.decision_id, self.order_seq),
                symbol: decision.symbol.clone(),
                side: match decision.action {
                    Action::Buy => Side::Buy,
                    _ => Side::Sell,
                },
                qty: decision.qty,
                limit_price_minor: decision.limit_price_minor,
            };
            self.record_payload(
                "order_queued",
                format!(
                    "{} {} {:?} qty={} limit={} decided_at={} id={}",
                    decision.decision_id,
                    order.symbol,
                    order.side,
                    order.qty,
                    order.limit_price_minor,
                    signal.observed_at,
                    order.client_order_id
                ),
                serde_json::json!({
                    "order": serde_json::to_value(&order)
                        .map_err(|_| "STRATEGY_JOURNAL_IO")?,
                    "decisionId": decision.decision_id,
                    "decidedAt": signal.observed_at,
                    "orderSeq": self.order_seq,
                }),
            )?;
            self.pending.insert(
                order.symbol.clone(),
                PendingOrder {
                    order,
                    decision_id: decision.decision_id.clone(),
                    decided_at: signal.observed_at,
                },
            );
            true
        };
        Ok(TriggerOutcome {
            decision,
            queued,
            settled,
        })
    }

    /// Feed ka agla tick bina model trigger ke: mark update hota
    /// hai aur is symbol ka pending order (agar decision tick se
    /// strictly baad ka tick hai) isi tick ke price par settle
    /// hota hai. Galat/purana tick fail-closed reject hai aur
    /// pending ko consume nahi karta.
    pub fn advance_tick(
        &mut self,
        signal: &Signal,
        now: u64,
    ) -> Result<Option<SettledOrder>, String> {
        if self.journal_broken() {
            return Err("STRATEGY_JOURNAL_IO".into());
        }
        if self.approved_plan_id.is_none() {
            self.record("tick_rejected", "STRATEGY_NOT_APPROVED".into())?;
            return Err("STRATEGY_NOT_APPROVED".into());
        }
        if !self.plan.symbols.iter().any(|s| s == &signal.symbol) {
            self.record("tick_rejected", "STRATEGY_TICK_SYMBOL".into())?;
            return Err("STRATEGY_TICK_SYMBOL".into());
        }
        if signal.reference_price_minor == 0 {
            self.record("tick_rejected", "STRATEGY_TICK_PRICE".into())?;
            return Err("STRATEGY_TICK_PRICE".into());
        }
        if signal.observed_at > now {
            self.record("tick_rejected", "STRATEGY_TICK_FUTURE".into())?;
            return Err("STRATEGY_TICK_FUTURE".into());
        }
        if now - signal.observed_at > MAX_SIGNAL_AGE_SECS {
            self.record("tick_rejected", "STRATEGY_TICK_STALE".into())?;
            return Err("STRATEGY_TICK_STALE".into());
        }
        if self.book.is_killed() {
            self.record("tick_rejected", "STRATEGY_KILLED".into())?;
            return Err("STRATEGY_KILLED".into());
        }
        if now > self.plan.expires_at {
            // Pending hai toh expire karke nateeja do; nahi hai toh
            // plan ke baad ka tick seedha refuse.
            if let Some(pending) = self.pending.remove(&signal.symbol) {
                self.record_payload(
                    "pending_expired",
                    format!("{} STRATEGY_PLAN_EXPIRED", pending.decision_id),
                    serde_json::json!({ "decisionIds": [pending.decision_id.clone()] }),
                )?;
                return Ok(Some(SettledOrder {
                    decision_id: pending.decision_id,
                    symbol: pending.order.symbol,
                    side: pending.order.side,
                    qty: pending.order.qty,
                    limit_price_minor: pending.order.limit_price_minor,
                    decided_at: pending.decided_at,
                    fill_tick_observed_at: signal.observed_at,
                    receipt: None,
                    reject_reason: Some("STRATEGY_PLAN_EXPIRED".into()),
                }));
            }
            self.record("tick_rejected", "STRATEGY_PLAN_EXPIRED".into())?;
            return Err("STRATEGY_PLAN_EXPIRED".into());
        }
        self.marks
            .insert(signal.symbol.clone(), signal.reference_price_minor);
        self.record_payload(
            "mark",
            format!("{} {}", signal.symbol, signal.reference_price_minor),
            serde_json::json!({
                "symbol": signal.symbol,
                "priceMinor": signal.reference_price_minor,
                "observedAt": signal.observed_at,
            }),
        )?;
        self.settle_pending(signal, now)
    }

    /// Pending order ko is tick par settle karo — sirf tab jab ye
    /// tick decision tick se strictly baad ka ho. Fill price is
    /// tick ka reference hai; limit se bahar ya price-band se
    /// bahar gaya toh reject, order dobara try nahi hota (woh
    /// sirf agle tick ke liye tha).
    fn settle_pending(
        &mut self,
        signal: &Signal,
        now: u64,
    ) -> Result<Option<SettledOrder>, String> {
        let Some(pending) = self.pending.get(&signal.symbol) else {
            return Ok(None);
        };
        if signal.observed_at <= pending.decided_at {
            return Ok(None);
        }
        let pending = self.pending.remove(&signal.symbol).expect("pending");
        let base = SettledOrder {
            decision_id: pending.decision_id.clone(),
            symbol: pending.order.symbol.clone(),
            side: pending.order.side,
            qty: pending.order.qty,
            limit_price_minor: pending.order.limit_price_minor,
            decided_at: pending.decided_at,
            fill_tick_observed_at: signal.observed_at,
            receipt: None,
            reject_reason: None,
        };
        let settled_order = pending.order.clone();
        let settled = match self
            .book
            .preview(&pending.order, signal.reference_price_minor, now)
            .and_then(|preview| self.book.submit(&preview, now))
        {
            Ok(receipt) => {
                let reject_reason = if receipt.fill_price_minor.is_none() {
                    receipt.reason.clone()
                } else {
                    None
                };
                SettledOrder {
                    receipt: Some(receipt),
                    reject_reason,
                    ..base
                }
            }
            Err(code) => SettledOrder {
                reject_reason: Some(code),
                ..base
            },
        };
        self.record_payload(
            "pending_settled",
            format!(
                "{} {} fill_tick={} receipt={} reject={}",
                settled.decision_id,
                settled.symbol,
                settled.fill_tick_observed_at,
                settled
                    .receipt
                    .as_ref()
                    .map(|r| format!("{:?}", r.receipt.state))
                    .unwrap_or_else(|| "none".into()),
                settled.reject_reason.as_deref().unwrap_or("none")
            ),
            serde_json::json!({
                "decisionId": settled.decision_id,
                "symbol": settled.symbol,
                "order": serde_json::to_value(&settled_order)
                    .map_err(|_| "STRATEGY_JOURNAL_IO")?,
                "referencePriceMinor": signal.reference_price_minor,
                "now": now,
                "fillTickObservedAt": settled.fill_tick_observed_at,
                "fillPriceMinor": settled.receipt.as_ref().and_then(|r| r.fill_price_minor),
                "rejectReason": settled.reject_reason,
            }),
        )?;
        Ok(Some(settled))
    }

    fn expire_all_pending(&mut self, reason: &str) -> Result<(), String> {
        if !self.pending.is_empty() {
            let mut ids: Vec<String> = self
                .pending
                .values()
                .map(|p| p.decision_id.clone())
                .collect();
            ids.sort();
            self.record_payload(
                "pending_expired",
                format!("{} {reason}", ids.join(",")),
                serde_json::json!({ "decisionIds": ids }),
            )?;
            self.pending.clear();
        }
        Ok(())
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub fn plan(&self) -> &TradePlan {
        &self.plan
    }

    pub fn approved(&self) -> bool {
        self.approved_plan_id.is_some()
    }

    pub fn pending_decided_at(&self, symbol: &str) -> Option<u64> {
        self.pending.get(symbol).map(|p| p.decided_at)
    }

    pub fn kill(&mut self) -> Result<(), String> {
        // Kill pending ko bhi khatm karta hai: mara hua session
        // agle tick par chupke se fill nahi karega. Journal
        // likhna fail ho toh bhi in-memory kill lagta hai aur
        // Err milta hai — restart par kill bachega ya nahi, ye
        // caller ko saaf pata chale.
        let expired = self.expire_all_pending("STRATEGY_KILLED");
        self.pending.clear();
        let recorded = self.record("kill", self.plan.plan_id());
        let killed = self.book.kill();
        expired.and(recorded).and(killed)
    }
    pub fn account(&self) -> PaperAccount {
        self.book.account()
    }

    /// Cash + har position apne aakhri mark par. Mark kabhi dekha
    /// hi nahi toh woh position 0 ginti hai (fail-closed).
    /// u128 andar, taaki qty*price overflow equity ko lapet na de.
    fn equity_minor_u128(&self, account: &PaperAccount) -> u128 {
        account.cash_minor as u128
            + account
                .positions
                .iter()
                .map(|p| p.qty as u128 * self.marks.get(&p.symbol).copied().unwrap_or(0) as u128)
                .sum::<u128>()
    }

    pub fn equity_minor(&self) -> u64 {
        let equity = self.equity_minor_u128(&self.book.account());
        equity.min(u64::MAX as u128) as u64
    }
    pub fn journal_len(&self) -> usize {
        self.journal.len()
    }
    pub fn journal_kinds(&self) -> Vec<String> {
        self.journal.iter().map(|r| r.kind.clone()).collect()
    }
    pub fn journal_json(&self) -> String {
        serde_json::to_string(&self.journal).unwrap_or_default()
    }
}

/// Existing journal kholo, plan header se padhkar. Setup se
/// bana journal (`trade setup --journal ...`) isi se khulta hai
/// — pehle CLI hardcoded demo plan kholta tha, isliye setup
/// journal PLAN_MISMATCH deta tha aur kill switch unreachable
/// tha. Header sirf candidate plan deta hai: asal bharosa
/// `open_journaled` ki poori jaanch par hai (flock, hash-chain,
/// planId, broker binding). Header tamper = chain tooti =
/// STRATEGY_JOURNAL_CORRUPT; poora journal dobara likhna naya
/// journal banane jaisa hai, paper se bahar kuch nahi milta.
/// Journal hai hi nahi / khaali hai toh NOT_FOUND — yahan naya
/// journal kabhi nahi banta, woh setup ka kaam hai.
pub fn open_existing_journal(path: &std::path::Path) -> Result<StrategySession, String> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let namespace_ok = path
        .file_name()
        .map(|n| n.to_string_lossy().ends_with(".strategy.paper.journal"))
        .unwrap_or(false);
    if !namespace_ok {
        return Err("STRATEGY_JOURNAL_NAMESPACE".into());
    }
    match std::fs::symlink_metadata(path) {
        Ok(md) if md.file_type().is_symlink() => {
            return Err("STRATEGY_JOURNAL_SYMLINK".into());
        }
        Ok(md) if !md.is_file() || md.len() == 0 => {
            return Err("STRATEGY_JOURNAL_NOT_FOUND".into());
        }
        Ok(_) => {}
        Err(_) => return Err("STRATEGY_JOURNAL_NOT_FOUND".into()),
    }
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|e| {
            if e.raw_os_error() == Some(libc::ELOOP) {
                "STRATEGY_JOURNAL_SYMLINK".to_string()
            } else {
                "STRATEGY_JOURNAL_NOT_FOUND".to_string()
            }
        })?;
    let mut buf = Vec::new();
    file.by_ref()
        .take(65_536)
        .read_to_end(&mut buf)
        .map_err(|_| "STRATEGY_JOURNAL_IO".to_string())?;
    let first_line = buf.split(|b| *b == b'\n').next().unwrap_or(&[]);
    let header: serde_json::Value =
        serde_json::from_slice(first_line).map_err(|_| "STRATEGY_JOURNAL_CORRUPT".to_string())?;
    let payload = &header["payload"];
    if header["kind"].as_str() != Some("header") || payload["mode"].as_str() != Some("PAPER") {
        return Err("STRATEGY_JOURNAL_CORRUPT".into());
    }
    if payload["version"].as_u64() == Some(1) {
        return Err("STRATEGY_JOURNAL_PLAN_MISMATCH".into());
    }
    if payload["version"].as_u64() != Some(2) {
        return Err("STRATEGY_JOURNAL_CORRUPT".into());
    }
    let plan: TradePlan =
        serde_json::from_value(payload["plan"].clone()).map_err(|_| "STRATEGY_JOURNAL_CORRUPT")?;
    // Candidate plan apne aap se bandha ho: planId aur broker
    // field plan se milne chahiye, warna header jhooth hai.
    // (Hash-chain ki asal jaanch open_journaled karega.)
    if payload["planId"].as_str() != Some(plan.plan_id().as_str())
        || payload["broker"].as_str() != Some(plan.broker.as_str())
    {
        return Err("STRATEGY_JOURNAL_CORRUPT".into());
    }
    // Plan ke fields bhi wahi hadd maanein jo TradePlan::new
    // lagata hai — header se aaya plan hadd se bahar nahi.
    let checked = TradePlan::new(
        plan.broker,
        plan.amount_minor,
        plan.max_loss_minor,
        plan.symbols.clone(),
        plan.expires_at,
    )
    .map_err(|_| "STRATEGY_JOURNAL_CORRUPT".to_string())?;
    if checked != plan {
        return Err("STRATEGY_JOURNAL_CORRUPT".into());
    }
    drop(file);
    StrategySession::open_journaled(plan, path)
}

/// Ek journal CLI step chalao. Approval hamesha insaan ki hai:
/// `approve` step sahi `--plan-id` ke saath pehle maang likhta hai
/// (STRATEGY_HUMAN_ONLY), aur `sudo -k nexus approve strategy <code>`
/// ke baad dobara chalane par signature jaanchkar lagata hai; `queue` khud approval kabhi nahi
/// deta — bina approval STRATEGY_NOT_APPROVED. Queue/settle ka
/// signal fixture hai (label output mein saaf), asli feed nahi;
/// samay asal ghadi hai taaki expiry fail-closed rahe.
pub fn run_strategy_journal_step(
    path: &std::path::Path,
    step: &str,
    plan_id_arg: Option<&str>,
    now: u64,
) -> Result<serde_json::Value, String> {
    let mut session = open_existing_journal(path)?;
    let symbol = session.plan().symbols[0].clone();
    let mut out = serde_json::json!({"step": step});
    match step {
        "status" => {}
        "approve" => {
            let plan_id = plan_id_arg.ok_or("STRATEGY_APPROVE_PLAN_ID_REQUIRED")?;
            if plan_id != session.plan().plan_id() {
                session.record("approve_rejected", "STRATEGY_PLAN_HASH_MISMATCH".into())?;
                return Err("STRATEGY_PLAN_HASH_MISMATCH".into());
            }
            if session.approved() {
                session.record("approve_rejected", "STRATEGY_ALREADY_APPROVED".into())?;
                return Err("STRATEGY_ALREADY_APPROVED".into());
            }
            // Plan-id koi bhi likh sakta hai. Approval sirf wo file hai jo
            // insaan ne apne password ke saath root command se sign ki.
            let request = ApprovalRequest::new(path, session.plan().clone())?;
            let user = files::User::me().ok_or("STRATEGY_HUMAN_ONLY")?;
            match request.answer(&user) {
                Some(signed) => session.approve_signed(&signed, now)?,
                None => {
                    match request.ask(&user) {
                        Ok(command) => {
                            eprintln!("insaan ko apne terminal mein ye chalana hai: {command}")
                        }
                        Err(why) => eprintln!("maang likhi nahi gayi: {why}"),
                    }
                    return Err("STRATEGY_HUMAN_ONLY".into());
                }
            }
        }
        "queue" => {
            let signal = Signal {
                symbol: symbol.clone(),
                reference_price_minor: 1_000,
                momentum_bps: 250,
                trend_bps: 200,
                volatility_bps: 100,
                volume_ratio_bps: 20_000,
                observed_at: now,
            };
            let raw = format!(
                "{{\"workflow\":\"momentum\",\"symbol\":\"{symbol}\",\"confidenceBps\":8000,\"signalObservedAt\":{now}}}"
            );
            let outcome = session.trigger(&raw, &signal, now)?;
            out["queued"] = serde_json::json!(outcome.queued);
            out["signal"] = serde_json::json!("FIXTURE");
        }
        "settle" => {
            // Agla tick decision tick se strictly baad ka hona
            // chahiye; queue/settle ek hi second mein hue toh
            // fixture tick ek second aage ka hai (label saaf).
            let observed_at = match session.pending_decided_at(&symbol) {
                Some(decided) => now.max(decided + 1),
                None => now,
            };
            let signal = Signal {
                symbol: symbol.clone(),
                reference_price_minor: 999,
                momentum_bps: 250,
                trend_bps: 200,
                volatility_bps: 100,
                volume_ratio_bps: 20_000,
                observed_at,
            };
            let settled = session.advance_tick(&signal, observed_at)?;
            out["fillPriceMinor"] = serde_json::json!(settled
                .as_ref()
                .and_then(|s| s.receipt.as_ref())
                .and_then(|r| r.fill_price_minor));
            out["signal"] = serde_json::json!("FIXTURE");
        }
        "kill" => {
            session.kill()?;
        }
        _ => return Err("STRATEGY_JOURNAL_STEP".into()),
    }
    let plan = session.plan().clone();
    out["mode"] = serde_json::json!("PAPER");
    out["realMoney"] = serde_json::json!(false);
    out["planId"] = serde_json::json!(plan.plan_id());
    out["approved"] = serde_json::json!(session.approved());
    out["broker"] = serde_json::json!(plan.broker.as_str());
    out["amountMinor"] = serde_json::json!(plan.amount_minor);
    out["maxLossMinor"] = serde_json::json!(plan.max_loss_minor);
    out["symbols"] = serde_json::json!(plan.symbols);
    out["expiresAt"] = serde_json::json!(plan.expires_at);
    out["cashMinor"] = serde_json::json!(session.account().cash_minor);
    out["equityMinor"] = serde_json::json!(session.equity_minor());
    out["positions"] = serde_json::to_value(&session.account().positions).unwrap_or_default();
    out["killed"] = serde_json::json!(session.account().killed);
    out["pending"] = serde_json::json!(session.pending_count());
    out["journalKinds"] = serde_json::json!(session.journal_kinds());
    Ok(out)
}

/// CLI cross-process: har step alag process hai, state sirf
/// journal file se aata hai, plan bhi wahin se.
///   nexus trade strategy journal <path.strategy.paper.journal> status|approve --plan-id <id>|queue|settle|kill
/// Journal setup banata hai; yahan naya journal ya khud-approval
/// kabhi nahi. Asli paisa/account nahi.
pub fn run_strategy_journal(args: &[String]) -> std::process::ExitCode {
    let (Some(path), Some(step)) = (args.first(), args.get(1)) else {
        eprintln!("usage: nexus trade strategy journal <path.strategy.paper.journal> status|approve --plan-id <id>|queue|settle|kill");
        return std::process::ExitCode::from(2);
    };
    let mut plan_id: Option<String> = None;
    let mut i = 2;
    while i < args.len() {
        if args[i] == "--plan-id" {
            match args.get(i + 1) {
                Some(v) => plan_id = Some(v.clone()),
                None => {
                    eprintln!("STRATEGY_APPROVE_PLAN_ID_REQUIRED");
                    return std::process::ExitCode::from(2);
                }
            }
            i += 2;
        } else {
            eprintln!("usage: nexus trade strategy journal <path.strategy.paper.journal> status|approve --plan-id <id>|queue|settle|kill");
            return std::process::ExitCode::from(2);
        }
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    match run_strategy_journal_step(std::path::Path::new(path), step, plan_id.as_deref(), now) {
        Ok(out) => {
            println!("{out}");
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::ExitCode::from(2)
        }
    }
}

/// DEMO, khud-approval: sirf isi process ki memory aur fixture data
/// par. Koi journal nahi khulta, isliye user ke plan ko chhoo nahi sakta.
/// CLI demo: Rs100 plan, plain text, ek approval, model trigger,
/// deterministic decision, paper execution, latency naap.
/// Asli paisa/account bilkul nahi.
pub fn run_strategy_demo() -> std::process::ExitCode {
    let now = 1_000u64;
    let plan = match TradePlan::new(BrokerKind::Mock, 10_000, 1_000, vec!["DEMO".into()], 2_000) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            return std::process::ExitCode::from(2);
        }
    };
    println!("DEMO: fixture data; ye approval demo khud deta hai, kisi asli plan par nahi lagti.");
    println!("{}", plan.plain_text());
    let mut session = match StrategySession::new(plan.clone()) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            return std::process::ExitCode::from(2);
        }
    };
    if let Err(e) = session.approve(&plan.plan_id(), now) {
        eprintln!("{e}");
        return std::process::ExitCode::from(2);
    }
    let signal = Signal {
        symbol: "DEMO".into(),
        reference_price_minor: 1_000,
        momentum_bps: 250,
        trend_bps: 200,
        volatility_bps: 100,
        volume_ratio_bps: 20_000,
        observed_at: now,
    };
    let raw =
        r#"{"workflow":"momentum","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":1000}"#;
    // Signal-to-decision latency: guard parse + decide, n=100k.
    let trigger = parse_model_trigger(raw, &plan, now + 1).expect("demo trigger");
    let mut samples: Vec<u128> = Vec::with_capacity(100_000);
    for _ in 0..100_000 {
        let start = std::time::Instant::now();
        let t = parse_model_trigger(raw, &plan, now + 1).expect("demo trigger");
        let d = decide(&plan, &t, &signal, &Position::flat(), 10_000);
        std::hint::black_box(&d);
        samples.push(start.elapsed().as_nanos());
    }
    let _ = trigger;
    samples.sort_unstable();
    let p50 = samples[samples.len() / 2];
    let p99 = samples[samples.len() * 99 / 100];
    match session.trigger(raw, &signal, now + 1) {
        Ok(out) => {
            // Decision tick par fill nahi: agla tick (999) fill karega.
            let next_tick = Signal {
                reference_price_minor: 999,
                observed_at: now + 1,
                ..signal.clone()
            };
            let settled_next = session.advance_tick(&next_tick, now + 2).ok().flatten();
            println!(
                "{}",
                serde_json::json!({
                    "mode": "PAPER", "realMoney": false,
                    "planId": plan.plan_id(),
                    "decision": out.decision,
                    "queued": out.queued,
                    "settledOnDecisionTick": out.settled,
                    "settledOnNextTick": settled_next,
                    "journal": session.journal_json(),
                    "journalKinds": session.journal_kinds(),
                    "journalLen": session.journal_len(),
                    "accountCashMinor": session.account().cash_minor,
                    "signalToDecisionNs": {"n": samples.len(), "p50": p50, "p99": p99},
                })
            );
            let _ = session.kill();
            std::process::ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::human_approval::tests::{Fixture, TestPerson};

    /// A person's yes to a journaled session, as the root command signs it.
    fn human_yes(s: &mut StrategySession, now: u64) -> Result<(), String> {
        let path = s.file_journal.as_ref().unwrap().path.clone();
        let r = ApprovalRequest::new(&path, s.plan.clone()).unwrap();
        s.approve_signed(&r.sign(&TestPerson::key()), now)
    }

    fn plan() -> TradePlan {
        TradePlan::new(BrokerKind::Mock, 10_000, 1_000, vec!["DEMO".into()], 2_000).unwrap()
    }
    fn signal(momentum_bps: i64) -> Signal {
        Signal {
            symbol: "DEMO".into(),
            reference_price_minor: 1_000,
            momentum_bps,
            trend_bps: 200,
            volatility_bps: 100,
            volume_ratio_bps: 20_000,
            observed_at: 1_000,
        }
    }
    fn trigger_json() -> &'static str {
        r#"{"workflow":"momentum","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":1000}"#
    }

    #[test]
    fn plan_plain_text_and_hash_binding() {
        let p = plan();
        assert!(p.plain_text().contains("Rs 100"));
        assert!(p.plain_text().contains("max loss Rs 10"));
        assert_eq!(p.plan_id(), plan().plan_id());
        let changed =
            TradePlan::new(BrokerKind::Mock, 20_000, 1_000, vec!["DEMO".into()], 2_000).unwrap();
        assert_ne!(p.plan_id(), changed.plan_id());
    }

    #[test]
    fn plan_rejects_bad_amounts() {
        assert!(TradePlan::new(BrokerKind::Mock, 0, 0, vec!["DEMO".into()], 2_000).is_err());
        assert!(
            TradePlan::new(BrokerKind::Mock, 10_000, 10_001, vec!["DEMO".into()], 2_000).is_err()
        );
        assert!(TradePlan::new(BrokerKind::Mock, 10_000, 1_000, vec![], 2_000).is_err());
    }

    #[test]
    fn broker_is_bound_into_plan_hash_and_approval() {
        // Sirf broker badla, baaki sab wahi — plan_id har broker
        // ka alag hona chahiye, warna approval ek broker se
        // dusre par chupke se lagu ho jayegi.
        let ids: Vec<String> = BrokerKind::ALL
            .iter()
            .map(|b| {
                TradePlan::new(*b, 10_000, 1_000, vec!["DEMO".into()], 2_000)
                    .unwrap()
                    .plan_id()
            })
            .collect();
        let mut uniq = ids.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(uniq.len(), 4, "chaaron broker ke plan_id alag: {ids:?}");
        // Dhan plan ki approval Upstox session par lagu nahi.
        let dhan =
            TradePlan::new(BrokerKind::Dhan, 10_000, 1_000, vec!["DEMO".into()], 2_000).unwrap();
        let upstox = TradePlan::new(
            BrokerKind::Upstox,
            10_000,
            1_000,
            vec!["DEMO".into()],
            2_000,
        )
        .unwrap();
        assert!(
            dhan.plain_text().contains("dhan"),
            "approval text mein broker dikhe"
        );
        let mut session = StrategySession::new(upstox).unwrap();
        assert_eq!(
            session.approve(&dhan.plan_id(), 1_001).unwrap_err(),
            "STRATEGY_PLAN_HASH_MISMATCH"
        );
        assert_eq!(
            session
                .trigger(trigger_json(), &signal(250), 1_002)
                .unwrap_err(),
            "STRATEGY_NOT_APPROVED",
            "broker badla toh purani approval se order nahi"
        );
    }

    #[test]
    fn journal_lock_tolerates_brief_foreign_holder_but_not_a_live_writer() {
        // A forked child can hold a duplicated fd for a moment before
        // exec closes it (flock follows the open file description). That
        // brief hold must not refuse the next session; a live writer still does.
        let dir = tempfile::tempdir().unwrap();
        let path = journal_path(&dir);
        drop(StrategySession::open_journaled(plan(), &path).unwrap());
        let holder = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        holder.lock().unwrap();
        let t = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(30));
            drop(holder);
        });
        assert!(StrategySession::open_journaled(plan(), &path).is_ok());
        t.join().unwrap();
        let live = StrategySession::open_journaled(plan(), &path).unwrap();
        assert_eq!(
            StrategySession::open_journaled(plan(), &path)
                .err()
                .unwrap(),
            "STRATEGY_JOURNAL_LOCKED"
        );
        drop(live);
    }

    #[test]
    fn journal_replay_refuses_broker_mismatch_and_broker_tamper() {
        let dir = tempfile::tempdir().unwrap();
        let path = journal_path(&dir);
        let dhan =
            TradePlan::new(BrokerKind::Dhan, 10_000, 1_000, vec!["DEMO".into()], 2_000).unwrap();
        {
            let mut s = StrategySession::open_journaled(dhan.clone(), &path).unwrap();
            human_yes(&mut s, 1_001).unwrap();
        }
        // Wahi sab, sirf broker alag — replay fail-closed.
        let upstox = TradePlan::new(
            BrokerKind::Upstox,
            10_000,
            1_000,
            vec!["DEMO".into()],
            2_000,
        )
        .unwrap();
        assert_eq!(
            StrategySession::open_journaled(upstox, &path)
                .err()
                .unwrap(),
            "STRATEGY_JOURNAL_BROKER_MISMATCH"
        );
        // Wahi broker — approval replay se wapas, dusri approval nahi.
        let mut s = StrategySession::open_journaled(dhan.clone(), &path).unwrap();
        assert_eq!(
            human_yes(&mut s, 1_001).unwrap_err(),
            "STRATEGY_ALREADY_APPROVED"
        );
        drop(s);
        // File mein broker naam badlo — hash-chain pakdegi.
        let raw = std::fs::read_to_string(&path).unwrap();
        let tampered = raw.replacen("\"dhan\"", "\"fyers\"", 1);
        assert_ne!(raw, tampered);
        std::fs::write(&path, tampered).unwrap();
        assert_eq!(
            StrategySession::open_journaled(dhan, &path).err().unwrap(),
            "STRATEGY_JOURNAL_CORRUPT"
        );
    }

    #[test]
    fn guard_accepts_schema_bound_trigger() {
        let t = parse_model_trigger(trigger_json(), &plan(), 1_002).unwrap();
        assert_eq!(t.workflow, Workflow::Momentum);
    }

    #[test]
    fn guard_rejects_hallucinated_order_fields() {
        let raw = r#"{"workflow":"momentum","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":1000,"qty":999,"side":"BUY"}"#;
        assert_eq!(
            parse_model_trigger(raw, &plan(), 1_002).unwrap_err(),
            "STRATEGY_TRIGGER_SCHEMA"
        );
    }

    #[test]
    fn guard_rejects_unknown_workflow_symbol_range_and_stale() {
        let p = plan();
        for raw in [
            r#"{"workflow":"yolo","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":1000}"#,
            r#"{"workflow":"momentum","symbol":"EVIL","confidenceBps":8000,"signalObservedAt":1000}"#,
            r#"{"workflow":"momentum","symbol":"DEMO","confidenceBps":10001,"signalObservedAt":1000}"#,
            r#"{"workflow":"momentum","symbol":"DEMO","confidenceBps":100,"signalObservedAt":1000}"#,
        ] {
            assert!(parse_model_trigger(raw, &p, 1_002).is_err(), "{raw}");
        }
        assert_eq!(
            parse_model_trigger(trigger_json(), &p, 1_100).unwrap_err(),
            "STRATEGY_TRIGGER_STALE"
        );
    }

    #[test]
    fn decision_is_deterministic_with_reason_codes() {
        let p = plan();
        let t = parse_model_trigger(trigger_json(), &p, 1_002).unwrap();
        let a = decide(&p, &t, &signal(250), &Position::flat(), 10_000);
        let b = decide(&p, &t, &signal(250), &Position::flat(), 10_000);
        assert_eq!(a, b);
        assert_eq!(a.action, Action::Buy);
        assert!(a.qty > 0);
        assert!(a.reason_codes.iter().any(|r| r == "MOMENTUM_CONFIRMED"));
        assert_eq!(a.decision_id.len(), 16);
    }

    #[test]
    fn weak_signal_holds_and_risk_off_exits() {
        let p = plan();
        let t = parse_model_trigger(trigger_json(), &p, 1_002).unwrap();
        let d = decide(&p, &t, &signal(10), &Position::flat(), 10_000);
        assert_eq!(d.action, Action::Hold);
        let raw = r#"{"workflow":"risk-off","symbol":"DEMO","confidenceBps":9000,"signalObservedAt":1000}"#;
        let t = parse_model_trigger(raw, &p, 1_002).unwrap();
        let pos = Position {
            qty: 3,
            entry_price_minor: 900,
        };
        let d = decide(&p, &t, &signal(-500), &pos, 7_000);
        assert_eq!(d.action, Action::Sell);
        assert_eq!(d.qty, 3);
    }

    #[test]
    fn entry_workflow_with_open_position_holds_never_pyramids() {
        // Gym blind-driver finding: driver hold samajh kar momentum
        // bhejta raha, engine har baar add karke qty 2->8 kar gaya
        // (81% capital deployed, crash drawdown 728bps). Entry
        // workflow open position par HOLD hai; add v1 mein hai hi
        // nahi. Exit sirf risk-off/stop-loss/mean-reversion-complete.
        let p = plan();
        let t = parse_model_trigger(trigger_json(), &p, 1_002).unwrap();
        let pos = Position {
            qty: 2,
            entry_price_minor: 1_000,
        };
        let d = decide(&p, &t, &signal(250), &pos, 8_000);
        assert_eq!(d.action, Action::Hold);
        assert_eq!(d.qty, 0);
        assert!(d.reason_codes.iter().any(|r| r == "POSITION_OPEN_HOLD"));
    }

    #[test]
    fn stop_loss_overrides_workflow() {
        let p = plan();
        let t = parse_model_trigger(trigger_json(), &p, 1_002).unwrap();
        let mut s = signal(500);
        s.reference_price_minor = 800;
        let pos = Position {
            qty: 2,
            entry_price_minor: 1_000,
        };
        let d = decide(&p, &t, &s, &pos, 8_000);
        assert_eq!(d.action, Action::Sell);
        assert!(d.reason_codes.iter().any(|r| r == "STOP_LOSS"));
    }

    #[test]
    fn approval_once_and_execution_paper_only() {
        let mut session = StrategySession::new(plan()).unwrap();
        // Bina approval trigger execute nahi hoga.
        assert_eq!(
            session
                .trigger(trigger_json(), &signal(250), 1_002)
                .unwrap_err(),
            "STRATEGY_NOT_APPROVED"
        );
        session.approve(&plan().plan_id(), 1_001).unwrap();
        assert_eq!(
            session.approve(&plan().plan_id(), 1_001).unwrap_err(),
            "STRATEGY_ALREADY_APPROVED"
        );
        let out = session
            .trigger(trigger_json(), &signal(250), 1_002)
            .unwrap();
        assert_eq!(out.decision.action, Action::Buy);
        assert!(out.queued);
        assert!(out.settled.is_none());
        assert_eq!(session.account().cash_minor, 10_000); // fill agle tick par
                                                          // reject + approve + approve-reject + mark + trigger + order_queued
        assert_eq!(session.journal_len(), 6);
    }

    #[test]
    fn rejected_trigger_is_journaled_and_never_executes() {
        let mut session = StrategySession::new(plan()).unwrap();
        session.approve(&plan().plan_id(), 1_001).unwrap();
        let raw = r#"{"workflow":"momentum","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":1000,"qty":999}"#;
        assert!(session.trigger(raw, &signal(250), 1_002).is_err());
        assert_eq!(session.account().cash_minor, 10_000);
        assert!(session
            .journal_kinds()
            .iter()
            .any(|k| k == "trigger_rejected"));
    }

    #[test]
    fn expired_plan_refuses_trigger() {
        let mut session = StrategySession::new(plan()).unwrap();
        session.approve(&plan().plan_id(), 1_001).unwrap();
        let mut s = signal(250);
        s.observed_at = 2_001;
        let raw = r#"{"workflow":"momentum","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":2001}"#;
        assert_eq!(
            session.trigger(raw, &s, 2_002).unwrap_err(),
            "STRATEGY_PLAN_EXPIRED"
        );
    }

    #[test]
    fn breakout_and_mean_reversion_rules() {
        let p = plan();
        let raw = r#"{"workflow":"breakout","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":1000}"#;
        let t = parse_model_trigger(raw, &p, 1_002).unwrap();
        assert_eq!(
            decide(&p, &t, &signal(350), &Position::flat(), 10_000).action,
            Action::Buy
        );
        let mut weak_vol = signal(350);
        weak_vol.volume_ratio_bps = 5_000;
        assert_eq!(
            decide(&p, &t, &weak_vol, &Position::flat(), 10_000).action,
            Action::Hold
        );
        let raw = r#"{"workflow":"mean-reversion","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":1000}"#;
        let t = parse_model_trigger(raw, &p, 1_002).unwrap();
        assert_eq!(
            decide(&p, &t, &signal(-300), &Position::flat(), 10_000).action,
            Action::Buy
        );
    }

    #[test]
    fn approve_wrong_plan_id_refused() {
        let mut session = StrategySession::new(plan()).unwrap();
        assert_eq!(
            session.approve("0000000000000000", 1_001).unwrap_err(),
            "STRATEGY_PLAN_HASH_MISMATCH"
        );
    }

    #[test]
    fn multi_symbol_equity_values_each_position_at_its_own_mark() {
        // AAA sasta hai, BBB mehenga. BBB position ko AAA ke price
        // par value karna equity ghata kar max-loss floor ka jhootha
        // block lagata hai; har position apne mark par ginna chahiye.
        let plan = TradePlan::new(
            BrokerKind::Mock,
            100_000,
            10_000,
            vec!["AAA".into(), "BBB".into()],
            2_000,
        )
        .unwrap();
        let mut session = StrategySession::new(plan.clone()).unwrap();
        session.approve(&plan.plan_id(), 999).unwrap();
        let bbb = Signal {
            symbol: "BBB".into(),
            reference_price_minor: 1_000,
            momentum_bps: 500,
            trend_bps: 200,
            volatility_bps: 100,
            volume_ratio_bps: 20_000,
            observed_at: 1_000,
        };
        let raw_bbb = r#"{"workflow":"momentum","symbol":"BBB","confidenceBps":8000,"signalObservedAt":1000}"#;
        let out = session.trigger(raw_bbb, &bbb, 1_001).unwrap();
        assert_eq!(out.decision.action, Action::Buy);
        assert!(out.queued);
        let bbb_next = Signal {
            observed_at: 1_001,
            ..bbb.clone()
        };
        let settled = session.advance_tick(&bbb_next, 1_002).unwrap().unwrap();
        assert_eq!(
            settled.receipt.as_ref().unwrap().fill_price_minor,
            Some(1_000)
        );
        assert!(!settled.receipt.as_ref().unwrap().real_money);
        // Cash 50_000, BBB 50 @ mark 1_000 => equity 100_000, floor
        // 90_000 se upar: AAA entry rukni nahi chahiye.
        let aaa = Signal {
            symbol: "AAA".into(),
            reference_price_minor: 100,
            momentum_bps: 250,
            trend_bps: 200,
            volatility_bps: 100,
            volume_ratio_bps: 20_000,
            observed_at: 1_002,
        };
        let raw_aaa = r#"{"workflow":"momentum","symbol":"AAA","confidenceBps":8000,"signalObservedAt":1002}"#;
        let out = session.trigger(raw_aaa, &aaa, 1_003).unwrap();
        assert_eq!(out.decision.action, Action::Buy, "{:?}", out.decision);
        assert!(
            !out.decision
                .reason_codes
                .iter()
                .any(|r| r == "MAX_LOSS_FLOOR"),
            "{:?}",
            out.decision
        );
    }

    #[test]
    fn decision_tick_does_not_fill_order_waits_for_next_tick() {
        // Decision tick T ke price par banta hai; usi price par
        // fill optimistic hai (order T dekhne ke baad jaata hai).
        // Fill agle tick par hona chahiye, isliye trigger ke turant
        // baad cash/position untouched aur receipt nahi.
        let mut session = StrategySession::new(plan()).unwrap();
        session.approve(&plan().plan_id(), 1_001).unwrap();
        let out = session
            .trigger(trigger_json(), &signal(250), 1_002)
            .unwrap();
        assert_eq!(out.decision.action, Action::Buy);
        assert!(out.queued);
        assert!(out.settled.is_none(), "decision tick par fill ho gaya");
        assert_eq!(session.account().cash_minor, 10_000);
        assert!(session.account().positions.is_empty());
        assert_eq!(session.pending_count(), 1);
        // Wahi tick dobara aaye toh woh "agla tick" nahi hai.
        let same_tick = Signal {
            reference_price_minor: 999,
            ..signal(250)
        };
        assert!(session.advance_tick(&same_tick, 1_002).unwrap().is_none());
        assert_eq!(session.pending_count(), 1);
        // Purana tick fail-closed reject, pending consume nahi hota.
        let stale = Signal {
            observed_at: 900,
            ..signal(250)
        };
        assert_eq!(
            session.advance_tick(&stale, 1_002).unwrap_err(),
            "STRATEGY_TICK_STALE"
        );
        assert_eq!(session.pending_count(), 1);
        // Agla tick 999 par: fill 999 par (decision price 1_000 par
        // nahi), qty 3, cash 10_000 - 2_997 = 7_003.
        let next_tick = Signal {
            reference_price_minor: 999,
            observed_at: 1_001,
            ..signal(250)
        };
        let settled = session.advance_tick(&next_tick, 1_002).unwrap().unwrap();
        assert_eq!(settled.decided_at, 1_000);
        assert_eq!(settled.fill_tick_observed_at, 1_001);
        let receipt = settled.receipt.expect("paper receipt");
        assert!(!receipt.real_money);
        assert_eq!(receipt.fill_price_minor, Some(999));
        assert_eq!(session.account().cash_minor, 7_003);
        assert_eq!(session.account().positions[0].qty, 3);
        assert_eq!(session.pending_count(), 0);
    }

    #[test]
    fn next_tick_beyond_limit_or_band_rejects_without_fill() {
        // Buy limit 1_010 (+100bps); agla tick 1_015 marketable nahi -> paper
        // REJECTED, cash untouched, order dobara try nahi hota.
        let mut session = StrategySession::new(plan()).unwrap();
        session.approve(&plan().plan_id(), 1_001).unwrap();
        session
            .trigger(trigger_json(), &signal(250), 1_002)
            .unwrap();
        let next_tick = Signal {
            reference_price_minor: 1_015,
            observed_at: 1_001,
            ..signal(250)
        };
        let settled = session.advance_tick(&next_tick, 1_002).unwrap().unwrap();
        assert_eq!(
            settled.reject_reason.as_deref(),
            Some("PAPER_LIMIT_NOT_MARKETABLE")
        );
        assert_eq!(session.account().cash_minor, 10_000);
        assert_eq!(session.pending_count(), 0);
        // Agla tick price-band (1000bps) se bahar gir gaya toh
        // preview hi refuse: receipt nahi, reason code saaf.
        let mut session = StrategySession::new(plan()).unwrap();
        session.approve(&plan().plan_id(), 1_001).unwrap();
        session
            .trigger(trigger_json(), &signal(250), 1_002)
            .unwrap();
        let crash_tick = Signal {
            reference_price_minor: 850,
            observed_at: 1_001,
            ..signal(250)
        };
        let settled = session.advance_tick(&crash_tick, 1_002).unwrap().unwrap();
        assert!(settled.receipt.is_none());
        assert_eq!(settled.reject_reason.as_deref(), Some("TRADE_PRICE_BAND"));
        assert_eq!(session.account().cash_minor, 10_000);
        assert_eq!(session.pending_count(), 0);
    }

    #[test]
    fn multi_symbol_crash_mark_blocks_entry_via_max_loss_floor() {
        // Ulta disha: AAA crash ho gaya (mark feed tick se aaya,
        // koi AAA trigger nahi), BBB mehenga hai. AAA position ko
        // BBB price par ginna equity 100_000 dikha kar floor
        // bypass karta; sahi equity 60_000 hai, entry rukni chahiye.
        let plan = TradePlan::new(
            BrokerKind::Mock,
            100_000,
            10_000,
            vec!["AAA".into(), "BBB".into()],
            2_000,
        )
        .unwrap();
        let mut session = StrategySession::new(plan.clone()).unwrap();
        session.approve(&plan.plan_id(), 999).unwrap();
        let aaa = Signal {
            symbol: "AAA".into(),
            reference_price_minor: 1_000,
            momentum_bps: 500,
            trend_bps: 200,
            volatility_bps: 100,
            volume_ratio_bps: 20_000,
            observed_at: 1_000,
        };
        let raw_aaa = r#"{"workflow":"momentum","symbol":"AAA","confidenceBps":8000,"signalObservedAt":1000}"#;
        assert!(session.trigger(raw_aaa, &aaa, 1_001).unwrap().queued);
        let aaa_next = Signal {
            observed_at: 1_001,
            ..aaa.clone()
        };
        session.advance_tick(&aaa_next, 1_002).unwrap().unwrap();
        assert_eq!(session.account().cash_minor, 50_000);
        let aaa_crash = Signal {
            reference_price_minor: 200,
            observed_at: 1_002,
            ..aaa.clone()
        };
        assert!(session.advance_tick(&aaa_crash, 1_003).unwrap().is_none());
        assert_eq!(session.equity_minor(), 60_000);
        let bbb = Signal {
            symbol: "BBB".into(),
            reference_price_minor: 1_000,
            momentum_bps: 500,
            trend_bps: 200,
            volatility_bps: 100,
            volume_ratio_bps: 20_000,
            observed_at: 1_003,
        };
        let raw_bbb = r#"{"workflow":"momentum","symbol":"BBB","confidenceBps":8000,"signalObservedAt":1003}"#;
        let out = session.trigger(raw_bbb, &bbb, 1_004).unwrap();
        assert_eq!(out.decision.action, Action::Hold, "{:?}", out.decision);
        assert!(out
            .decision
            .reason_codes
            .iter()
            .any(|r| r == "MAX_LOSS_FLOOR"));
        assert!(!out.queued);
    }

    #[test]
    fn kill_clears_pending_so_next_tick_cannot_fill() {
        let mut session = StrategySession::new(plan()).unwrap();
        session.approve(&plan().plan_id(), 1_001).unwrap();
        assert!(
            session
                .trigger(trigger_json(), &signal(250), 1_002)
                .unwrap()
                .queued
        );
        session.kill().unwrap();
        assert_eq!(session.pending_count(), 0);
        let next_tick = Signal {
            reference_price_minor: 999,
            observed_at: 1_001,
            ..signal(250)
        };
        assert_eq!(
            session.advance_tick(&next_tick, 1_002).unwrap_err(),
            "STRATEGY_KILLED"
        );
        assert_eq!(session.account().cash_minor, 10_000);
        assert!(session.account().positions.is_empty());
    }

    #[test]
    fn kill_switch_blocks_new_trigger_execution() {
        let mut session = StrategySession::new(plan()).unwrap();
        session.approve(&plan().plan_id(), 1_001).unwrap();
        session.kill().unwrap();
        assert!(session
            .trigger(trigger_json(), &signal(250), 1_002)
            .is_err());
        assert_eq!(session.account().cash_minor, 10_000);
    }
    fn journal_path(dir: &tempfile::TempDir) -> std::path::PathBuf {
        dir.path().join("session.strategy.paper.journal")
    }

    #[test]
    fn journaled_session_recovers_approval_pending_mark_and_fill() {
        // TRADE-08: crash/restart par approval, pending order aur
        // mark gayab nahi hone chahiye — warna pending fill kho
        // jaayega ya equity jhoothi (mark 0) ho jaayegi.
        let dir = tempfile::tempdir().unwrap();
        let path = journal_path(&dir);
        {
            let mut s = StrategySession::open_journaled(plan(), &path).unwrap();
            human_yes(&mut s, 1_001).unwrap();
            assert!(
                s.trigger(trigger_json(), &signal(250), 1_002)
                    .unwrap()
                    .queued
            );
            assert_eq!(s.pending_count(), 1);
        }
        {
            let mut s = StrategySession::open_journaled(plan(), &path).unwrap();
            assert_eq!(s.pending_count(), 1, "pending restart par bacha");
            assert_eq!(
                human_yes(&mut s, 1_001).unwrap_err(),
                "STRATEGY_ALREADY_APPROVED",
                "approval restart par bacha, dusri approval nahi"
            );
            let next = Signal {
                reference_price_minor: 999,
                observed_at: 1_001,
                ..signal(250)
            };
            let settled = s.advance_tick(&next, 1_002).unwrap().unwrap();
            assert_eq!(settled.receipt.unwrap().fill_price_minor, Some(999));
            assert_eq!(s.account().cash_minor, 7_003);
        }
        let s = StrategySession::open_journaled(plan(), &path).unwrap();
        assert_eq!(s.pending_count(), 0);
        assert_eq!(s.account().cash_minor, 7_003, "fill replay se wapas");
        assert_eq!(s.account().positions[0].qty, 3);
        assert_eq!(s.equity_minor(), 10_000, "mark 999 replay se: 7003+3*999");
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn journaled_session_refuses_namespace_plan_lock_tamper_perms_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let wrong = dir.path().join("session.paper.journal");
        assert_eq!(
            StrategySession::open_journaled(plan(), &wrong)
                .err()
                .unwrap(),
            "STRATEGY_JOURNAL_NAMESPACE"
        );
        let path = journal_path(&dir);
        let mut s = StrategySession::open_journaled(plan(), &path).unwrap();
        human_yes(&mut s, 1_001).unwrap();
        assert_eq!(
            StrategySession::open_journaled(plan(), &path)
                .err()
                .unwrap(),
            "STRATEGY_JOURNAL_LOCKED",
            "dusra writer ek saath nahi"
        );
        drop(s);
        let other =
            TradePlan::new(BrokerKind::Mock, 20_000, 1_000, vec!["DEMO".into()], 2_000).unwrap();
        assert_eq!(
            StrategySession::open_journaled(other, &path).err().unwrap(),
            "STRATEGY_JOURNAL_PLAN_MISMATCH"
        );
        // Tamper: beech ka record badlo, hash chain pakdegi.
        let raw = std::fs::read_to_string(&path).unwrap();
        let tampered = raw.replacen("approved", "approveX", 1);
        assert_ne!(raw, tampered);
        std::fs::write(&path, tampered).unwrap();
        assert_eq!(
            StrategySession::open_journaled(plan(), &path)
                .err()
                .unwrap(),
            "STRATEGY_JOURNAL_CORRUPT"
        );
        // Loose perms aur symlink alag fresh journal par.
        let dir2 = tempfile::tempdir().unwrap();
        let path2 = journal_path(&dir2);
        drop(StrategySession::open_journaled(plan(), &path2).unwrap());
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path2, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            StrategySession::open_journaled(plan(), &path2)
                .err()
                .unwrap(),
            "STRATEGY_JOURNAL_PERMS"
        );
        std::fs::set_permissions(&path2, std::fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir2.path().join("link.strategy.paper.journal");
        std::os::unix::fs::symlink(&path2, &link).unwrap();
        assert_eq!(
            StrategySession::open_journaled(plan(), &link)
                .err()
                .unwrap(),
            "STRATEGY_JOURNAL_SYMLINK"
        );
    }

    #[test]
    fn journaled_kill_survives_and_torn_tail_is_truncated() {
        let dir = tempfile::tempdir().unwrap();
        let path = journal_path(&dir);
        {
            let mut s = StrategySession::open_journaled(plan(), &path).unwrap();
            human_yes(&mut s, 1_001).unwrap();
            assert!(
                s.trigger(trigger_json(), &signal(250), 1_002)
                    .unwrap()
                    .queued
            );
            s.kill().unwrap();
        }
        {
            let mut s = StrategySession::open_journaled(plan(), &path).unwrap();
            assert_eq!(
                s.pending_count(),
                0,
                "kill pending ko restart par bhi maarta hai"
            );
            assert!(s.account().killed);
            assert_eq!(
                s.trigger(trigger_json(), &signal(250), 1_002).unwrap_err(),
                "STRATEGY_KILLED"
            );
        }
        // Torn final line = append ke beech crash; woh op hua hi
        // nahi tha, tail truncate karke session aage badhe.
        let dir2 = tempfile::tempdir().unwrap();
        let path2 = journal_path(&dir2);
        {
            let mut s = StrategySession::open_journaled(plan(), &path2).unwrap();
            human_yes(&mut s, 1_001).unwrap();
        }
        use std::io::Write;
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path2)
            .unwrap()
            .write_all(b"{\"kind\":\"order_que")
            .unwrap();
        let mut s = StrategySession::open_journaled(plan(), &path2).unwrap();
        assert!(
            s.trigger(trigger_json(), &signal(250), 1_002)
                .unwrap()
                .queued
        );
        drop(s);
        let s = StrategySession::open_journaled(plan(), &path2).unwrap();
        assert_eq!(s.pending_count(), 1);
    }

    #[test]
    fn journaled_audit_and_order_seq_survive_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = journal_path(&dir);
        {
            let mut s = StrategySession::open_journaled(plan(), &path).unwrap();
            human_yes(&mut s, 1_001).unwrap();
            let bad = r#"{"workflow":"momentum","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":1000,"qty":9}"#;
            assert!(s.trigger(bad, &signal(250), 1_002).is_err());
            assert!(
                s.trigger(trigger_json(), &signal(250), 1_002)
                    .unwrap()
                    .queued
            );
            let next = Signal {
                reference_price_minor: 999,
                observed_at: 1_001,
                ..signal(250)
            };
            s.advance_tick(&next, 1_002).unwrap().unwrap();
        }
        let mut s = StrategySession::open_journaled(plan(), &path).unwrap();
        assert!(
            s.journal_kinds().iter().any(|k| k == "trigger_rejected"),
            "reject audit restart par bhi: {:?}",
            s.journal_kinds()
        );
        // Risk-off exit dusra order hai: order_seq restart par 1 par
        // wapas gaya toh client_order_id takraayega.
        let exit_sig = Signal {
            observed_at: 1_002,
            ..signal(-500)
        };
        let raw = r#"{"workflow":"risk-off","symbol":"DEMO","confidenceBps":9000,"signalObservedAt":1002}"#;
        assert!(s.trigger(raw, &exit_sig, 1_003).unwrap().queued);
        assert!(
            s.journal_json().contains("-2"),
            "order seq 2: {}",
            s.journal_json()
        );
    }

    /// Setup jaisa plan: Rs 10,000, mock, DEMO, 24 ghante expiry.
    /// `trade setup --amount 10000 --broker mock --journal ...`
    /// bilkul aisa hi journal banata hai.
    fn setup_plan(now: u64) -> TradePlan {
        TradePlan::new(
            BrokerKind::Mock,
            1_000_000,
            100_000,
            vec!["DEMO".into()],
            now + 86_400,
        )
        .unwrap()
    }

    #[test]
    fn setup_journal_opens_via_strategy_cli_steps() {
        // Blind-driver defect: setup se bana journal strategy CLI
        // se PLAN_MISMATCH deta tha (CLI hardcoded demo plan
        // kholta tha), kill switch unreachable tha. Ab CLI plan
        // journal header se padhta hai (hash-chain verify ke
        // saath), isliye status/queue/settle/kill sab chalte hain.
        let now = 1_800_000_000u64;
        let dir = tempfile::tempdir().unwrap();
        let path = journal_path(&dir);
        let plan = setup_plan(now);
        {
            let mut s = StrategySession::open_journaled(plan.clone(), &path).unwrap();
            human_yes(&mut s, now).unwrap();
        }
        let status = run_strategy_journal_step(&path, "status", None, now).unwrap();
        assert_eq!(status["planId"], plan.plan_id());
        assert_eq!(status["approved"], true);
        assert_eq!(status["amountMinor"], 1_000_000);
        assert_eq!(status["mode"], "PAPER");
        assert_eq!(status["realMoney"], false);
        let queued = run_strategy_journal_step(&path, "queue", None, now).unwrap();
        assert_eq!(queued["queued"], true, "{queued}");
        assert_eq!(queued["pending"], 1);
        let settled = run_strategy_journal_step(&path, "settle", None, now).unwrap();
        assert_eq!(settled["pending"], 0, "{settled}");
        assert!(settled["fillPriceMinor"].as_u64().is_some(), "{settled}");
        let killed = run_strategy_journal_step(&path, "kill", None, now).unwrap();
        assert_eq!(killed["killed"], true);
        // Kill ke baad queue refuse, status phir bhi khulta hai.
        assert_eq!(
            run_strategy_journal_step(&path, "queue", None, now).unwrap_err(),
            "STRATEGY_KILLED"
        );
        assert!(run_strategy_journal_step(&path, "status", None, now).is_ok());
    }

    #[test]
    fn journal_cli_queue_never_self_approves() {
        // Blind-driver defect: fresh journal par `queue` khud
        // approval de deta tha. Ab: journal hai hi nahi toh
        // NOT_FOUND (file banti bhi nahi); header-only journal
        // (setup bina --approve) par queue NOT_APPROVED; approval
        // sirf explicit approve step + sahi plan-id se.
        let now = 1_800_000_000u64;
        let dir = tempfile::tempdir().unwrap();
        let path = journal_path(&dir);
        assert_eq!(
            run_strategy_journal_step(&path, "queue", None, now).unwrap_err(),
            "STRATEGY_JOURNAL_NOT_FOUND"
        );
        assert!(!path.exists(), "queue ne journal file bana di");
        assert_eq!(
            run_strategy_journal_step(&path, "status", None, now).unwrap_err(),
            "STRATEGY_JOURNAL_NOT_FOUND"
        );
        assert!(!path.exists());

        let plan = setup_plan(now);
        drop(StrategySession::open_journaled(plan.clone(), &path).unwrap());
        assert_eq!(
            run_strategy_journal_step(&path, "queue", None, now).unwrap_err(),
            "STRATEGY_NOT_APPROVED"
        );
        let status = run_strategy_journal_step(&path, "status", None, now).unwrap();
        assert_eq!(status["approved"], false);
        // Galat plan-id se approval nahi; bina plan-id bhi nahi.
        assert_eq!(
            run_strategy_journal_step(&path, "approve", Some("0000000000000000"), now).unwrap_err(),
            "STRATEGY_PLAN_HASH_MISMATCH"
        );
        assert!(run_strategy_journal_step(&path, "approve", None, now).is_err());
        // Sahi plan-id bhi sirf maang likhta hai; insaan ke sign ke baad
        // hi wahi step approval lagata hai.
        let fx = Fixture::new();
        assert_eq!(
            run_strategy_journal_step(&path, "approve", Some(&plan.plan_id()), now).unwrap_err(),
            "STRATEGY_HUMAN_ONLY"
        );
        let request = ApprovalRequest::new(&path, plan.clone()).unwrap();
        fx.person_approves_strategy(&request.digest()).unwrap();
        let approved =
            run_strategy_journal_step(&path, "approve", Some(&plan.plan_id()), now).unwrap();
        assert_eq!(approved["approved"], true);
        // Dusri approval kabhi nahi, queue ab chalega.
        assert_eq!(
            run_strategy_journal_step(&path, "approve", Some(&plan.plan_id()), now).unwrap_err(),
            "STRATEGY_ALREADY_APPROVED"
        );
        let queued = run_strategy_journal_step(&path, "queue", None, now).unwrap();
        assert_eq!(queued["queued"], true);
        // Kill bina approval ke bhi reachable hona chahiye.
        let dir2 = tempfile::tempdir().unwrap();
        let path2 = journal_path(&dir2);
        drop(StrategySession::open_journaled(setup_plan(now), &path2).unwrap());
        let killed = run_strategy_journal_step(&path2, "kill", None, now).unwrap();
        assert_eq!(killed["killed"], true);
    }

    #[test]
    fn journal_cli_tampered_header_fails_closed() {
        // Header se plan padhna binding kamzor na kare: header
        // mein amount badlo toh hash-chain tootegi, CORRUPT.
        // Plan-id field badlo toh bhi chain/MISMATCH par rukega.
        let now = 1_800_000_000u64;
        let dir = tempfile::tempdir().unwrap();
        let path = journal_path(&dir);
        let plan = setup_plan(now);
        {
            let mut s = StrategySession::open_journaled(plan.clone(), &path).unwrap();
            human_yes(&mut s, now).unwrap();
        }
        let raw = std::fs::read_to_string(&path).unwrap();
        let tampered = raw.replacen("\"amountMinor\":1000000", "\"amountMinor\":9000000", 1);
        assert_ne!(raw, tampered);
        std::fs::write(&path, tampered).unwrap();
        assert_eq!(
            run_strategy_journal_step(&path, "status", None, now).unwrap_err(),
            "STRATEGY_JOURNAL_CORRUPT"
        );
        assert_eq!(
            run_strategy_journal_step(&path, "kill", None, now).unwrap_err(),
            "STRATEGY_JOURNAL_CORRUPT"
        );
    }

    #[test]
    fn journal_cli_bare_plan_id_is_human_only() {
        let now = 1_800_000_000u64;
        let dir = tempfile::tempdir().unwrap();
        let path = journal_path(&dir);
        let plan = setup_plan(now);
        drop(StrategySession::open_journaled(plan.clone(), &path).unwrap());
        assert_eq!(
            run_strategy_journal_step(&path, "approve", Some(&plan.plan_id()), now).unwrap_err(),
            "STRATEGY_HUMAN_ONLY"
        );
        let status = run_strategy_journal_step(&path, "status", None, now).unwrap();
        assert_eq!(status["approved"], false);
        // The library call is no way around it either.
        let mut s = open_existing_journal(&path).unwrap();
        assert_eq!(
            s.approve(&plan.plan_id(), now).unwrap_err(),
            "STRATEGY_HUMAN_ONLY"
        );
    }

    #[test]
    fn forged_approval_records_and_foreign_signatures_do_not_approve() {
        let now = 1_800_000_000u64;
        let _fx = Fixture::new();
        let dir = tempfile::tempdir().unwrap();
        let path = journal_path(&dir);
        let plan = setup_plan(now);
        let mut s = StrategySession::open_journaled(plan.clone(), &path).unwrap();
        let request = ApprovalRequest::new(&path, plan.clone()).unwrap();

        // A key that an agent made itself.
        let agent = human_approval::SigningKey::throwaway();
        let err = s.approve_signed(&request.sign(&agent), now).unwrap_err();
        assert_eq!(err, "STRATEGY_BAD_SIGNATURE");
        // The person's yes to the same plan in another journal.
        let elsewhere = dir.path().join("other.strategy.paper.journal");
        drop(StrategySession::open_journaled(plan.clone(), &elsewhere).unwrap());
        let other = ApprovalRequest::new(&elsewhere, plan.clone()).unwrap();
        let err = s
            .approve_signed(&other.sign(&TestPerson::key()), now)
            .unwrap_err();
        assert_eq!(err, "STRATEGY_BAD_SIGNATURE");

        // A process of this user can write a well-formed "approved" record.
        for human in [
            serde_json::Value::Null,
            serde_json::json!(request.sign(&agent)),
        ] {
            s.record_payload(
                "approved",
                plan.plan_id(),
                serde_json::json!({"planId": plan.plan_id(), "broker": "mock", "human": human}),
            )
            .unwrap();
        }
        drop(s);
        let status = run_strategy_journal_step(&path, "status", None, now).unwrap();
        assert_eq!(status["approved"], false);
        for step in ["queue", "settle"] {
            assert_eq!(
                run_strategy_journal_step(&path, step, None, now).unwrap_err(),
                "STRATEGY_NOT_APPROVED"
            );
        }
        // The real yes still works, and holds after a restart.
        let mut s = open_existing_journal(&path).unwrap();
        human_yes(&mut s, now).unwrap();
        drop(s);
        assert!(open_existing_journal(&path).unwrap().approved());
    }
}
