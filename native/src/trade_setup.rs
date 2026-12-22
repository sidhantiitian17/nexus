//! One-command trade setup: `nexus trade setup` — user sirf amount
//! aur broker deta hai, baaki (paper book, risk envelope, gym level
//! check, feed adapter chunav) AI seconds mein set karta hai, har
//! kadam plain Hinglish mein. Broker bandha nahi hai: Dhan / Upstox /
//! FYERS / mock — engine ek hi, sirf feed-adapter ka naam badalta
//! hai, kyunki asli adapter `feed::MarketFeed` seam ke peeche aayega.
//!
//! Aaj ki sachchai, code mein bandhi hui: asli broker adapter hai hi
//! nahi, isliye har broker ke liye feed abhi recorded-fixture hai, koi
//! account/credential/signup manga hi nahi jaata (credential flag
//! aaye toh refuse), execution sirf `StrategySession` ke andar wale
//! PaperBook par hai — asli venue tak raasta API mein hai hi nahi.
//! Gym level check sirf pass-bar dikhata hai; pass ka saboot setup
//! ke paas nahi hota, isliye asli paisa hamesha BAND rehta hai.
//! Galat input har jagah fail-closed hai: aadha setup kabhi nahi
//! banta, aur approval ke bina koi order chal hi nahi sakta (ek
//! approval, plan_id hash-binding — TRADE-05 wala flow reuse).

use crate::feed::{open_feed, BrokerKind, FeedAdapter, FeedConfig};
use crate::gym::{GYM_AMOUNT_MINOR, GYM_MAX_LOSS_MINOR};
use crate::gym_curriculum::level_spec;
use crate::strategy::{StrategySession, TradePlan};
use std::io::{BufRead, Write};
use std::path::PathBuf;

/// Setup amount ki hadd (minor/paise): kam se kam Rs 100, zyada se
/// zyada Rs 1 crore — ek-command auto setup isse bada ghara nahi
/// bandhega; bada amount matlab jaan-bujhkar alag, dheere wala setup.
pub const SETUP_MIN_AMOUNT_MINOR: u64 = 10_000;
pub const SETUP_MAX_AMOUNT_MINOR: u64 = 1_000_000_000;
/// Default max loss: amount ka 10%. User chahe toh explicit de sakta
/// hai, lekin amount se zyada kabhi nahi.
pub const SETUP_DEFAULT_MAX_LOSS_BPS: u64 = 1_000;
pub const SETUP_MAX_SESSION_HOURS: u64 = 168;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupError {
    pub code: String,
    pub hinglish: String,
}

impl SetupError {
    fn new(code: &str, hinglish: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            hinglish: hinglish.into(),
        }
    }
}

impl std::fmt::Display for SetupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.hinglish)
    }
}

/// Broker chunav `strategy::BrokerKind` hai (`feed` re-export) —
/// setup apna alag broker-naam nahi banata, warna do jagah sach
/// ghul jayega. Chunav plan hash + journal mein bandha hai:
/// broker badla toh plan_id badla, purani approval lagu nahi,
/// journal replay BROKER_MISMATCH par rukta hai. Naya broker =
/// strategy mein ek variant + feed mein ek adapter.
pub type BrokerChoice = BrokerKind;

fn parse_broker(raw: &str) -> Result<BrokerChoice, SetupError> {
    if raw.trim().eq_ignore_ascii_case("paper") {
        return Ok(BrokerKind::Mock);
    }
    BrokerKind::parse(raw).map_err(|_| {
        SetupError::new(
            "SETUP_BROKER_UNKNOWN",
            format!(
                "'{}' broker abhi setup mein nahi hai. Abhi chalte hain: \
                 dhan, upstox, fyers, mock. Naya broker jud sakta hai — \
                 engine wahi rahega, sirf feed adapter naya lagega. \
                 Kuch set nahi hua.",
                raw.trim()
            ),
        )
    })
}

fn broker_display(broker: BrokerChoice) -> &'static str {
    match broker {
        BrokerKind::Dhan => "Dhan",
        BrokerKind::Upstox => "Upstox",
        BrokerKind::Fyers => "FYERS",
        BrokerKind::Mock => "Mock (koi broker nahi)",
    }
}

/// Chune hue broker ka feed adapter, feed demo wale naam se:
/// `<broker>-recorded-fixture`. Asli live feed abhi kisi ke liye
/// juda nahi hai — recorded format wala adapter hai, daava nahi.
fn feed_adapter_name(broker: BrokerChoice) -> String {
    format!("{}-recorded-fixture", broker.as_str())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupInput {
    pub amount_minor: u64,
    pub broker: BrokerChoice,
    pub max_loss_minor: Option<u64>,
    /// Khaali = default `DEMO` (nakli share, paper seekhne ke liye).
    pub symbols: Vec<String>,
    pub gym_level: u8,
    pub session_hours: u64,
    pub approve: bool,
    /// Diya toh session journaled banta hai (restart-proof);
    /// `*.strategy.paper.journal` naam lazmi.
    pub journal_path: Option<PathBuf>,
}

impl Default for SetupInput {
    fn default() -> Self {
        Self {
            amount_minor: 0,
            broker: BrokerChoice::Mock,
            max_loss_minor: None,
            symbols: Vec::new(),
            gym_level: 1,
            session_hours: 24,
            approve: false,
            journal_path: None,
        }
    }
}

/// Setup ka poora hisaab — plain text aur JSON dono isi se bante
/// hain, taaki dono mein alag baat kabhi na ho.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupReport {
    pub broker: BrokerChoice,
    pub amount_minor: u64,
    pub max_loss_minor: u64,
    pub max_loss_defaulted: bool,
    pub symbols: Vec<String>,
    pub expires_at: u64,
    pub session_hours: u64,
    pub plan_id: String,
    pub approved: bool,
    pub journaled: bool,
    pub gym_level: u8,
    pub gym_level_name: String,
    pub gym_pass_score_bps: u32,
    pub gym_min_attempts: u32,
    pub gym_max_drawdown_bps: u32,
    pub feed_adapter: String,
    /// Hamesha true aaj: asli feed juda hi nahi hai.
    pub feed_mock: bool,
    pub feed_signal_ok: bool,
    pub feed_history_len: usize,
    pub paper_cash_minor: u64,
}

pub struct SetupOutcome {
    pub report: SetupReport,
    pub session: StrategySession,
}

/// Indian grouping: 1,00,000 — user ko wahi number dikhe jo woh
/// bolta hai. Input poora rupee hai.
pub fn format_rupees(rupees: u64) -> String {
    let digits = rupees.to_string();
    let bytes = digits.as_bytes();
    if bytes.len() <= 3 {
        return digits;
    }
    let (head, tail) = bytes.split_at(bytes.len() - 3);
    let mut out = String::new();
    for (i, b) in head.iter().enumerate() {
        if i > 0 && (head.len() - i) % 2 == 0 {
            out.push(',');
        }
        out.push(*b as char);
    }
    out.push(',');
    out.push_str(std::str::from_utf8(tail).unwrap_or(""));
    out
}

/// Minor (paise) -> "Rs 1,000" ya paise bache toh "Rs 1,000.50".
fn format_money(minor: u64) -> String {
    if minor.is_multiple_of(100) {
        format!("Rs {}", format_rupees(minor / 100))
    } else {
        format!("Rs {}.{:02}", format_rupees(minor / 100), minor % 100)
    }
}

impl SetupReport {
    /// Plain Hinglish, kadam-dar-kadam. Pehli line hamesha max loss
    /// — sabse bada number sabse pehle, chhote aksharon mein nahi.
    pub fn render_plain(&self) -> String {
        let approval_line = if self.approved {
            "ek approval mil gayi — plan bandh gaya, isse bahar AI ja hi nahi sakta"
        } else {
            "approval baaki hai — bina tumhari ek approval ke koi order nahi chalega"
        };
        let journal_line = if self.journaled {
            "journal file mein bandha hai, restart ke baad bhi wahi haalat wapas aayegi"
        } else {
            "abhi sirf is process ki yaad mein hai — band karte hi gaya; \
             pakka rakhna hai toh --journal <naam>.strategy.paper.journal do"
        };
        let max_loss_note = if self.max_loss_defaulted {
            " (amount ka 10%, AI ne default rakha — badalna hai toh --max-loss do)"
        } else {
            " (tumne khud tay kiya)"
        };
        format!(
            "⚠ SABSE BADA NUMBER — MAX LOSS: {} (paper){max_loss_note}\n\
             Profit ki guarantee NAHI hai. Market mein paisa ghat sakta hai, \
             koi AI isko badal nahi sakta. Jo guarantee bole, woh jhooth hai.\n\
             PAPER MODE — nakli paisa hai, asli paisa/account kahin nahi laga.\n\
             \n\
             Kadam 1 — Tumne diya: amount {}, broker {}.\n\
             Kadam 2 — Risk ghara (envelope) bandha: sirf ye share [{}], \
             kul order {} se zyada kabhi nahi, hamesha limit order \
             (market order kabhi nahi), keemat reference se 10% band ke andar, \
             leverage/short/F&O kabhi nahi, ghara {} ghante mein expire.\n\
             Kadam 3 — Paper book ban gaya: nakli cash {} khaate mein, \
             asli paisa 0. Max loss {} chhoote hi khareedna band, sirf exit.\n\
             Kadam 4 — Gym level {} ({}) check: pass bar {} bps, kam se kam \
             {} attempts, drawdown hadd {} bps. Gym hamesha {} paper par \
             hota hai (max loss {}). Ye sirf bar hai — pass ka saboot setup \
             ke paas nahi, isliye asli paisa BAND hai, sirf paper chalega.\n\
             Kadam 5 — Feed adapter chuna: {} — lekin sach ye hai ki asli \
             {} feed abhi juda nahi hai, aaj usi broker ke recorded format par nakli tick chal rahe hain \
             (unhi se signal bana: {}, history {} tick). Koi login, \
             password ya API key manga hi nahi gaya.\n\
             Kadam 6 — Approval: {approval_line}. Plan pehchan: {}.\n\
             Kadam 7 — Setup {journal_line}.\n\
             Rukna ho toh kill switch — naye order turant band, hamesha tumhare haath mein.",
            format_money(self.max_loss_minor),
            format_money(self.amount_minor),
            broker_display(self.broker),
            self.symbols.join(", "),
            format_money(self.amount_minor),
            self.session_hours,
            format_money(self.paper_cash_minor),
            format_money(self.max_loss_minor),
            self.gym_level,
            self.gym_level_name,
            self.gym_pass_score_bps,
            self.gym_min_attempts,
            self.gym_max_drawdown_bps,
            format_money(GYM_AMOUNT_MINOR),
            format_money(GYM_MAX_LOSS_MINOR),
            self.feed_adapter,
            broker_display(self.broker),
            if self.feed_signal_ok { "haan" } else { "nahi" },
            self.feed_history_len,
            &self.plan_id[..self.plan_id.len().min(8)],
        )
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "mode": "PAPER",
            "realMoney": false,
            "profitGuarantee": false,
            "broker": self.broker.as_str(),
            "amountMinor": self.amount_minor,
            "maxLossMinor": self.max_loss_minor,
            "maxLossDefaulted": self.max_loss_defaulted,
            "symbols": self.symbols,
            "expiresAt": self.expires_at,
            "sessionHours": self.session_hours,
            "planId": self.plan_id,
            "approved": self.approved,
            "journaled": self.journaled,
            "gymLevel": self.gym_level,
            "gymLevelName": self.gym_level_name,
            "gymPassScoreBps": self.gym_pass_score_bps,
            "gymMinAttempts": self.gym_min_attempts,
            "gymMaxDrawdownBps": self.gym_max_drawdown_bps,
            "feedAdapter": self.feed_adapter,
            "feedMock": self.feed_mock,
            "feedSignalOk": self.feed_signal_ok,
            "feedHistoryLen": self.feed_history_len,
            "paperCashMinor": self.paper_cash_minor,
        })
    }
}

/// Setup banao — ya poora, ya bilkul nahi. Har jaanch pehle, phir
/// paper book/session, phir feed seam ki kasauti, phir (maanga ho
/// toh) ek approval. Beech mein kuch fail ho toh aadha setup
/// caller ko kabhi nahi milta.
pub fn build_setup(input: &SetupInput, now: u64) -> Result<SetupOutcome, SetupError> {
    if !(SETUP_MIN_AMOUNT_MINOR..=SETUP_MAX_AMOUNT_MINOR).contains(&input.amount_minor) {
        return Err(SetupError::new(
            "SETUP_AMOUNT_RANGE",
            format!(
                "amount {} se {} ke beech hona chahiye (ek-command setup ki hadd). \
                 Kuch set nahi hua.",
                format_money(SETUP_MIN_AMOUNT_MINOR),
                format_money(SETUP_MAX_AMOUNT_MINOR)
            ),
        ));
    }
    let (max_loss_minor, max_loss_defaulted) = match input.max_loss_minor {
        Some(v) => {
            if v == 0 || v > input.amount_minor {
                return Err(SetupError::new(
                    "SETUP_MAX_LOSS_RANGE",
                    "max loss 0 se zyada aur amount se zyada kabhi nahi ho sakta. \
                     Kuch set nahi hua.",
                ));
            }
            (v, false)
        }
        None => (
            (input.amount_minor * SETUP_DEFAULT_MAX_LOSS_BPS / 10_000).max(100),
            true,
        ),
    };
    let gym = level_spec(input.gym_level).ok_or_else(|| {
        SetupError::new(
            "SETUP_GYM_LEVEL",
            "gym level 1 se 5 ke beech hona chahiye. Kuch set nahi hua.",
        )
    })?;
    if input.session_hours == 0 || input.session_hours > SETUP_MAX_SESSION_HOURS {
        return Err(SetupError::new(
            "SETUP_SESSION_HOURS",
            format!(
                "session 1 se {SETUP_MAX_SESSION_HOURS} ghante ke beech rakho. \
                 Kuch set nahi hua."
            ),
        ));
    }
    let expires_at = now
        .checked_add(input.session_hours * 3_600)
        .ok_or_else(|| SetupError::new("SETUP_SESSION_HOURS", "samay ka hisaab phat gaya."))?;
    let symbols: Vec<String> = if input.symbols.is_empty() {
        vec!["DEMO".to_string()]
    } else {
        input
            .symbols
            .iter()
            .map(|s| s.trim().to_ascii_uppercase())
            .collect()
    };
    if symbols.iter().any(|s| s.is_empty()) {
        return Err(SetupError::new(
            "SETUP_SYMBOLS",
            "share ka naam khaali nahi ho sakta. Kuch set nahi hua.",
        ));
    }
    if let Some(path) = &input.journal_path {
        let ok = path
            .file_name()
            .map(|n| n.to_string_lossy().ends_with(".strategy.paper.journal"))
            .unwrap_or(false);
        if !ok {
            return Err(SetupError::new(
                "SETUP_JOURNAL_NAMESPACE",
                "journal file ka naam *.strategy.paper.journal par khatm hona \
                 chahiye, taaki paper/real kabhi ghul na jayein. Kuch set nahi hua.",
            ));
        }
    }
    let plan = TradePlan::new(
        input.broker,
        input.amount_minor,
        max_loss_minor,
        symbols,
        expires_at,
    )
    .map_err(|_| {
        SetupError::new(
            "SETUP_SYMBOLS",
            "share ke naam sirf bade akshar/ank, zyada se zyada 20 akshar. \
                 (M&M jaise nishan wale naam abhi plan mein nahi chalte.) \
                 Kuch set nahi hua.",
        )
    })?;

    // Feed seam ki kasauti pehle: broker ke adapter naam ke peeche
    // aaj mock-fixture hai; nakli tick -> Signal banna chahiye,
    // warna setup aage nahi badhega (fail-closed).
    let (feed_signal_ok, feed_history_len) =
        feed_recorded_check(input.broker, &plan.symbols[0], now);
    if !feed_signal_ok {
        return Err(SetupError::new(
            "SETUP_FEED_CHECK",
            "recorded feed se signal nahi bana — setup rok diya, aadha setup nahi milega.",
        ));
    }

    // Paper book + risk envelope StrategySession ke andar bandhte
    // hain (TRADE-04/05): envelope = symbols + amount notional cap +
    // 10% price band + expiry. Bahar se badla nahi ja sakta.
    let mut session = match &input.journal_path {
        Some(path) => StrategySession::open_journaled(plan.clone(), path),
        None => StrategySession::new(plan.clone()),
    }
    .map_err(|code| {
        SetupError::new(
            &code,
            "paper session nahi bana — wajah upar wale code mein hai. \
             Aadha setup nahi diya gaya.",
        )
    })?;
    let mut approved = false;
    if input.approve {
        session.approve(&plan.plan_id(), now).map_err(|code| {
            SetupError::new(
                &code,
                "approval nahi lagi. Journal wala plan sirf insaan apne \
                 terminal mein approve kar sakta hai: pehle `trade strategy \
                 journal <path> approve --plan-id <id>` chalao, wo command \
                 batayega. Dusri approval kabhi nahi.",
            )
        })?;
        approved = true;
    }
    let account = session.account();
    debug_assert!(!account.real_money);
    Ok(SetupOutcome {
        report: SetupReport {
            broker: input.broker,
            amount_minor: input.amount_minor,
            max_loss_minor,
            max_loss_defaulted,
            symbols: plan.symbols.clone(),
            expires_at,
            session_hours: input.session_hours,
            plan_id: plan.plan_id(),
            approved,
            journaled: input.journal_path.is_some(),
            gym_level: gym.level,
            gym_level_name: gym.name.to_string(),
            gym_pass_score_bps: gym.pass_score_bps,
            gym_min_attempts: gym.min_attempts,
            gym_max_drawdown_bps: gym.max_drawdown_bps,
            feed_adapter: feed_adapter_name(input.broker),
            feed_mock: true,
            feed_signal_ok,
            feed_history_len,
            paper_cash_minor: account.cash_minor,
        },
        session,
    })
}

/// Chune hue broker ke recorded format mein nakli tick ->
/// `open_feed` -> FeedAdapter -> Signal. Tick nakli hain (Rs 10 ke
/// aas-paas), asli keemat ka koi daava nahi; kasauti ye hai ki
/// chuna hua adapter apna format padhkar signal bana sakta hai —
/// broker badlo toh yahi kasauti us broker ke format par chalti hai.
fn feed_recorded_check(broker: BrokerChoice, symbol: &str, now: u64) -> (bool, usize) {
    if now < 3 {
        return (false, 0);
    }
    let mut config = FeedConfig::new(broker);
    // Har broker ka apna recorded shape; keemat/volume/samaya wahi.
    let rows: Vec<serde_json::Value> = (0..4u64)
        .map(|i| {
            let ltp = [10.00, 10.10, 10.20, 10.30][i as usize];
            let cumulative = [100u64, 200, 300, 600][i as usize];
            match broker {
                BrokerKind::Mock => serde_json::json!({
                    "symbol": symbol,
                    "priceMinor": (ltp * 100.0) as u64,
                    "volume": 100,
                    "exchangeTsMs": (now - 3 + i) * 1_000,
                }),
                BrokerKind::Dhan => serde_json::json!({
                    "securityId": 1333,
                    "ltp": ltp,
                    "volume": cumulative,
                    "ltt": now - 3 + i,
                }),
                BrokerKind::Upstox => serde_json::json!({
                    "instrumentKey": format!("NSE_EQ|{symbol}"),
                    "ltp": ltp,
                    "ltq": 100,
                    "ltt": (now - 3 + i) * 1_000,
                }),
                BrokerKind::Fyers => serde_json::json!({
                    "symbol": format!("NSE:{symbol}-EQ"),
                    "ltp": ltp,
                    "vol_traded_today": cumulative,
                    "exch_feed_time": now - 3 + i,
                }),
            }
        })
        .collect();
    if broker == BrokerKind::Dhan {
        // Dhan securityId se symbol map maangta hai — setup pehle
        // share ke liye demo id bandhta hai; asli id asli adapter
        // ke saath user ke symbol map se aayegi.
        config.symbol_map.insert("1333".into(), symbol.to_string());
    }
    let recorded = serde_json::Value::Array(rows).to_string();
    let feed = match open_feed(&config, &recorded) {
        Ok(feed) if feed.broker() == broker => feed,
        _ => return (false, 0),
    };
    let mut adapter = FeedAdapter::new(feed);
    let mut signal_ok = false;
    for i in 0..4u64 {
        match adapter.next_signal((now - 3 + i) * 1_000) {
            Some(Ok(_)) => signal_ok = true,
            Some(Err(_)) => {}
            None => break,
        }
    }
    (signal_ok, adapter.history_len(symbol))
}

/// Poora rupee parse karo: sirf ank, beech mein comma chalega
/// (10,000). Decimal/negative/akshar = refuse — paisa andaze se
/// kabhi nahi padha jaata.
fn parse_rupees(raw: &str, what: &str) -> Result<u64, SetupError> {
    let cleaned: String = raw.trim().chars().filter(|c| *c != ',').collect();
    if cleaned.is_empty() || !cleaned.chars().all(|c| c.is_ascii_digit()) {
        return Err(SetupError::new(
            "SETUP_AMOUNT_PARSE",
            format!(
                "{what} poora rupee likho, jaise 10000 ya 10,000 — \
                 decimal, minus ya akshar nahi chalega. Kuch set nahi hua."
            ),
        ));
    }
    let rupees: u64 = cleaned
        .parse()
        .map_err(|_| SetupError::new("SETUP_AMOUNT_PARSE", format!("{what} bahut bada hai.")))?;
    rupees
        .checked_mul(100)
        .ok_or_else(|| SetupError::new("SETUP_AMOUNT_PARSE", format!("{what} bahut bada hai.")))
}

fn parse_u64_flag(raw: &str, what: &str) -> Result<u64, SetupError> {
    raw.trim().parse::<u64>().map_err(|_| {
        SetupError::new(
            "SETUP_ARGS",
            format!("{what} sirf poora number hoga. Kuch set nahi hua."),
        )
    })
}

pub const SETUP_USAGE: &str =
    "usage: nexus trade setup --amount <rupee> --broker <dhan|upstox|fyers|mock> \
     [--max-loss <rupee>] [--symbols RELIANCE,TCS] [--gym-level 1-5] [--hours 1-168] \
     [--journal <naam>.strategy.paper.journal] [--approve] [--json]\n\
     Bina flag ke chalao toh amount + broker poochh kar setup dikhayega. \
     Paper/mock hi hai — asli paisa, account ya credential kabhi nahi manga jaata.";

/// CLI args -> input (+ json flag). Anjaan flag, duplicate flag,
/// missing value — sab fail-closed. Credential jaisa flag aaye toh
/// khaas refuse: setup ko credential chahiye hi nahi.
pub fn parse_cli(args: &[String]) -> Result<(SetupInput, bool), SetupError> {
    let mut input = SetupInput::default();
    let mut json = false;
    let mut seen: Vec<&str> = Vec::new();
    let mut have_amount = false;
    let mut have_broker = false;
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let lower = flag.to_ascii_lowercase();
        if ["key", "secret", "password", "token", "pin", "otp"]
            .iter()
            .any(|w| lower.contains(w))
        {
            return Err(SetupError::new(
                "SETUP_CREDENTIAL_REFUSED",
                "credential mat do — setup ko password/API key chahiye hi nahi, \
                 aur AI ko woh kabhi dikhna bhi nahi chahiye. Kuch set nahi hua.",
            ));
        }
        if seen.contains(&flag) {
            return Err(SetupError::new(
                "SETUP_ARGS",
                format!("{flag} do baar diya — ek baar, saaf-saaf do. Kuch set nahi hua."),
            ));
        }
        seen.push(flag);
        let value = |i: &usize| -> Result<&String, SetupError> {
            args.get(i + 1).ok_or_else(|| {
                SetupError::new(
                    "SETUP_ARGS",
                    format!("{flag} ke baad value chahiye.\n{SETUP_USAGE}"),
                )
            })
        };
        match flag {
            "--amount" => {
                input.amount_minor = parse_rupees(value(&i)?, "amount")?;
                have_amount = true;
                i += 2;
            }
            "--broker" => {
                input.broker = parse_broker(value(&i)?)?;
                have_broker = true;
                i += 2;
            }
            "--max-loss" => {
                input.max_loss_minor = Some(parse_rupees(value(&i)?, "max-loss")?);
                i += 2;
            }
            "--symbols" => {
                input.symbols = value(&i)?.split(',').map(str::to_string).collect();
                i += 2;
            }
            "--gym-level" => {
                let v = parse_u64_flag(value(&i)?, "gym-level")?;
                input.gym_level = u8::try_from(v).map_err(|_| {
                    SetupError::new("SETUP_GYM_LEVEL", "gym level 1 se 5 ke beech.")
                })?;
                i += 2;
            }
            "--hours" => {
                input.session_hours = parse_u64_flag(value(&i)?, "hours")?;
                i += 2;
            }
            "--journal" => {
                input.journal_path = Some(PathBuf::from(value(&i)?));
                i += 2;
            }
            "--approve" => {
                input.approve = true;
                i += 1;
            }
            "--json" => {
                json = true;
                i += 1;
            }
            other => {
                return Err(SetupError::new(
                    "SETUP_ARGS",
                    format!("'{other}' samajh nahi aaya.\n{SETUP_USAGE}"),
                ));
            }
        }
    }
    if !have_amount || !have_broker {
        return Err(SetupError::new(
            "SETUP_ARGS",
            format!("amount aur broker dono chahiye — baaki AI set karega.\n{SETUP_USAGE}"),
        ));
    }
    Ok((input, json))
}

#[cfg(test)]
pub fn parse_args(args: &[String]) -> Result<SetupInput, SetupError> {
    parse_cli(args).map(|(input, _json)| input)
}

/// Interactive raasta: do sawaal (amount, broker), setup dikhao,
/// phir ek approval maango. Khaali/galat jawab = fail-closed;
/// approval par "approve" ke alawa kuch bhi = approval nahi.
pub fn run_interactive<R: BufRead, W: Write>(
    mut reader: R,
    writer: &mut W,
    now: u64,
) -> Result<SetupOutcome, SetupError> {
    let ask = |reader: &mut R, writer: &mut W, prompt: &str| -> Result<String, SetupError> {
        writer
            .write_all(prompt.as_bytes())
            .and_then(|_| writer.flush())
            .map_err(|_| SetupError::new("SETUP_IO", "screen par likh nahi paaya."))?;
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|_| SetupError::new("SETUP_IO", "jawab padh nahi paaya."))?;
        if read == 0 {
            return Err(SetupError::new(
                "SETUP_INPUT_EOF",
                "jawab aaya hi nahi — setup rok diya, kuch set nahi hua.",
            ));
        }
        Ok(line.trim().to_string())
    };
    let amount_raw = ask(
        &mut reader,
        writer,
        "Kitna amount paper mein lagana hai? (poora rupee, jaise 10000): ",
    )?;
    let broker_raw = ask(
        &mut reader,
        writer,
        "Broker kaun sa? (dhan / upstox / fyers / mock): ",
    )?;
    let input = SetupInput {
        amount_minor: parse_rupees(&amount_raw, "amount")?,
        broker: parse_broker(&broker_raw)?,
        ..SetupInput::default()
    };
    let mut outcome = build_setup(&input, now)?;
    writer
        .write_all(outcome.report.render_plain().as_bytes())
        .and_then(|_| writer.write_all(b"\n"))
        .map_err(|_| SetupError::new("SETUP_IO", "screen par likh nahi paaya."))?;
    let answer = ask(
        &mut reader,
        writer,
        "Upar wala setup manzoor hai? Ek approval ke liye 'approve' likho, \
         warna kuch bhi aur likho (koi order nahi chalega): ",
    )
    .unwrap_or_default();
    if answer.eq_ignore_ascii_case("approve") {
        let plan_id = outcome.report.plan_id.clone();
        outcome.session.approve(&plan_id, now).map_err(|code| {
            SetupError::new(&code, "approval nahi lagi — setup approved nahi hai.")
        })?;
        outcome.report.approved = true;
        writer
            .write_all(
                "Ek approval mil gayi. Paper setup taiyaar hai — asli paisa \
                 ab bhi BAND hai, gym pass + tumhari alag manzoori ke bina \
                 kabhi nahi khulega.\n"
                    .as_bytes(),
            )
            .map_err(|_| SetupError::new("SETUP_IO", "screen par likh nahi paaya."))?;
    } else {
        writer
            .write_all(
                "Approval nahi mili — setup sirf dikhaya gaya, koi order \
                 nahi chalega. Jab man ho, phir se chalao.\n"
                    .as_bytes(),
            )
            .map_err(|_| SetupError::new("SETUP_IO", "screen par likh nahi paaya."))?;
    }
    Ok(outcome)
}

/// `nexus trade setup ...` — bina flag interactive, flag ke saath
/// ek-command. Dono raaste paper/mock hi hain.
pub fn run_setup_mode(args: &[String]) -> std::process::ExitCode {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if args.is_empty() {
        let stdin = std::io::stdin();
        let mut stdout = std::io::stdout();
        return match run_interactive(stdin.lock(), &mut stdout, now) {
            Ok(_) => std::process::ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e}");
                std::process::ExitCode::from(2)
            }
        };
    }
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        println!("{SETUP_USAGE}");
        return std::process::ExitCode::SUCCESS;
    }
    let (input, json) = match parse_cli(args) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("{e}");
            return std::process::ExitCode::from(2);
        }
    };
    match build_setup(&input, now) {
        Ok(outcome) => {
            if json {
                println!("{}", outcome.report.to_json());
            } else {
                println!("{}", outcome.report.render_plain());
            }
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

    fn input() -> SetupInput {
        SetupInput {
            amount_minor: 1_000_000, // Rs 10,000
            broker: BrokerChoice::Dhan,
            max_loss_minor: None,
            symbols: Vec::new(),
            gym_level: 1,
            session_hours: 24,
            approve: false,
            journal_path: None,
        }
    }

    #[test]
    fn defaults_amount_broker_se_baaki_ai_set_karta_hai() {
        let out = build_setup(&input(), 1_000).unwrap();
        let r = &out.report;
        assert_eq!(r.max_loss_minor, 100_000); // default 10% = Rs 1,000
        assert_eq!(r.symbols, vec!["DEMO".to_string()]);
        assert_eq!(r.expires_at, 1_000 + 24 * 3_600);
        assert!(!r.approved);
        assert_eq!(r.feed_adapter, "dhan-recorded-fixture");
        assert!(r.feed_mock);
        assert!(r.feed_signal_ok);
        assert!(r.feed_history_len >= 4);
        // Paper book sach mein bana: nakli cash = amount, asli paisa nahi.
        let account = out.session.account();
        assert_eq!(account.cash_minor, 1_000_000);
        assert!(!account.real_money);
    }

    #[test]
    fn broker_badla_toh_plan_id_badla_setup_mein_bhi() {
        // Setup ka broker plan hash mein bandha hai: sirf broker
        // alag, baaki sab wahi — plan_id alag, warna ek broker
        // ki approval dusre broker ke setup par lagu hoti.
        let dhan = build_setup(&input(), 1_000).unwrap();
        let mut inp = input();
        inp.broker = BrokerChoice::Upstox;
        let upstox = build_setup(&inp, 1_000).unwrap();
        assert_ne!(dhan.report.plan_id, upstox.report.plan_id);
        assert_eq!(dhan.report.broker, BrokerChoice::Dhan);
        assert_eq!(upstox.report.broker, BrokerChoice::Upstox);
    }

    #[test]
    fn max_loss_sabse_bada_number_aur_guarantee_nahi_saaf() {
        let out = build_setup(&input(), 1_000).unwrap();
        let text = out.report.render_plain();
        let first = text.lines().next().unwrap();
        assert!(first.contains("MAX LOSS"), "pehli line: {first}");
        assert!(first.contains("Rs 1,000"), "pehli line: {first}");
        assert!(text.contains("Profit ki guarantee NAHI hai"));
        assert!(text.contains("PAPER"));
        assert!(text.contains("Dhan"));
        assert!(text.contains("gym") || text.contains("Gym"));
        assert!(text.contains("recorded"));
        assert!(text.contains("approval baaki hai"));
        assert!(text.contains("kill switch"));
    }

    #[test]
    fn approve_ek_hi_baar() {
        let mut inp = input();
        inp.approve = true;
        let mut out = build_setup(&inp, 1_000).unwrap();
        assert!(out.report.approved);
        assert!(out.report.render_plain().contains("ek approval mil gayi"));
        // Dusri approval wahi purani galti hai — session refuse karta hai.
        let plan_id = out.report.plan_id.clone();
        assert!(out.session.approve(&plan_id, 1_001).is_err());
    }

    #[test]
    fn broker_teenon_chalte_hain_anjaan_fail_closed() {
        assert_eq!(parse_broker("dhan").unwrap(), BrokerChoice::Dhan);
        assert_eq!(parse_broker("Upstox").unwrap(), BrokerChoice::Upstox);
        assert_eq!(parse_broker("FYERS").unwrap(), BrokerChoice::Fyers);
        assert_eq!(parse_broker("mock").unwrap(), BrokerChoice::Mock);
        let err = parse_broker("zerodha").unwrap_err();
        assert_eq!(err.code, "SETUP_BROKER_UNKNOWN");
        // Har broker ka apna feed-adapter naam, engine ek hi.
        for (broker, adapter) in [
            (BrokerChoice::Upstox, "upstox-recorded-fixture"),
            (BrokerChoice::Fyers, "fyers-recorded-fixture"),
            (BrokerChoice::Mock, "mock-recorded-fixture"),
        ] {
            let mut inp = input();
            inp.broker = broker;
            let out = build_setup(&inp, 1_000).unwrap();
            assert_eq!(out.report.feed_adapter, adapter);
            assert!(out.report.feed_mock, "asli feed kabhi daava nahi");
        }
    }

    #[test]
    fn galat_amount_fail_closed() {
        for bad in [0u64, 5_000, 2_000_000_000] {
            // 0, Rs 50 (min se kam), Rs 2 crore (1 crore cap se zyada)
            let mut inp = input();
            inp.amount_minor = bad;
            assert_eq!(
                build_setup(&inp, 1_000).err().unwrap().code,
                "SETUP_AMOUNT_RANGE",
                "amount {bad}"
            );
        }
        // CLI parse: float / negative / akshar — sab refuse.
        for raw in ["100.50", "-500", "das-hazaar", ""] {
            let args = vec![
                "--amount".to_string(),
                raw.to_string(),
                "--broker".to_string(),
                "dhan".to_string(),
            ];
            assert!(parse_args(&args).is_err(), "raw {raw:?}");
        }
        // Comma wala Indian amount chalega.
        let ok = parse_args(&[
            "--amount".into(),
            "10,000".into(),
            "--broker".into(),
            "dhan".into(),
        ])
        .unwrap();
        assert_eq!(ok.amount_minor, 1_000_000);
    }

    #[test]
    fn max_loss_explicit_aur_hadd_se_bahar_refuse() {
        let mut inp = input();
        inp.max_loss_minor = Some(50_000); // Rs 500
        assert_eq!(
            build_setup(&inp, 1_000).unwrap().report.max_loss_minor,
            50_000
        );
        for bad in [0u64, 1_000_001] {
            inp.max_loss_minor = Some(bad);
            assert_eq!(
                build_setup(&inp, 1_000).err().unwrap().code,
                "SETUP_MAX_LOSS_RANGE"
            );
        }
    }

    #[test]
    fn gym_level_check_hadd_aur_bar() {
        for bad in [0u8, 6] {
            let mut inp = input();
            inp.gym_level = bad;
            assert_eq!(
                build_setup(&inp, 1_000).err().unwrap().code,
                "SETUP_GYM_LEVEL"
            );
        }
        let mut inp = input();
        inp.gym_level = 5;
        let out = build_setup(&inp, 1_000).unwrap();
        assert_eq!(out.report.gym_level, 5);
        assert!(out.report.gym_pass_score_bps > 0);
        // Gym bar dikhna pass ka saboot nahi — asli paisa band saaf likha ho.
        assert!(out.report.render_plain().contains("asli paisa BAND"));
    }

    #[test]
    fn symbols_normalize_aur_galat_refuse() {
        let mut inp = input();
        inp.symbols = vec!["tcs".into(), "RELIANCE".into(), "TCS".into()];
        let out = build_setup(&inp, 1_000).unwrap();
        assert_eq!(
            out.report.symbols,
            vec!["RELIANCE".to_string(), "TCS".to_string()]
        );
        inp.symbols = vec!["rel iance".into()];
        assert_eq!(
            build_setup(&inp, 1_000).err().unwrap().code,
            "SETUP_SYMBOLS"
        );
    }

    #[test]
    fn session_hours_hadd() {
        for bad in [0u64, 169] {
            let mut inp = input();
            inp.session_hours = bad;
            assert_eq!(
                build_setup(&inp, 1_000).err().unwrap().code,
                "SETUP_SESSION_HOURS"
            );
        }
    }

    #[test]
    fn parse_args_poora_aur_anjaan_flag_refuse() {
        let inp = parse_args(&[
            "--amount".into(),
            "5000".into(),
            "--broker".into(),
            "upstox".into(),
            "--max-loss".into(),
            "250".into(),
            "--symbols".into(),
            "reliance,tcs".into(),
            "--gym-level".into(),
            "3".into(),
            "--hours".into(),
            "8".into(),
            "--approve".into(),
        ])
        .unwrap();
        assert_eq!(inp.amount_minor, 500_000);
        assert_eq!(inp.broker, BrokerChoice::Upstox);
        assert_eq!(inp.max_loss_minor, Some(25_000));
        assert_eq!(inp.gym_level, 3);
        assert_eq!(inp.session_hours, 8);
        assert!(inp.approve);
        // Anjaan flag, credential flag, duplicate flag, missing value.
        for args in [
            vec!["--amount", "5000", "--broker", "dhan", "--leverage", "5"],
            vec!["--amount", "5000", "--broker", "dhan", "--api-key", "x"],
            vec!["--amount", "5000", "--amount", "6000", "--broker", "dhan"],
            vec!["--amount"],
            vec!["--broker", "dhan"],
            vec!["--amount", "5000"],
        ] {
            let args: Vec<String> = args.into_iter().map(String::from).collect();
            assert!(parse_args(&args).is_err(), "{args:?}");
        }
        let cred = parse_args(&[
            "--amount".into(),
            "5000".into(),
            "--broker".into(),
            "dhan".into(),
            "--password".into(),
            "x".into(),
        ])
        .unwrap_err();
        assert_eq!(cred.code, "SETUP_CREDENTIAL_REFUSED");
    }

    #[test]
    fn journaled_setup_restart_proof_aur_galat_naaam_refuse() {
        let dir =
            std::env::temp_dir().join(format!("nexus-trade-setup-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("setup.strategy.paper.journal");
        let _ = std::fs::remove_file(&path);
        let mut inp = input();
        inp.journal_path = Some(path.clone());
        // Journal wala plan setup khud approve nahi kar sakta: wo flag
        // koi bhi agent de sakta hai.
        inp.approve = true;
        assert_eq!(
            build_setup(&inp, 1_000).err().unwrap().code,
            "STRATEGY_HUMAN_ONLY"
        );
        inp.approve = false;
        let out = build_setup(&inp, 1_000).unwrap();
        assert!(out.report.journaled);
        assert!(!out.report.approved);
        drop(out);
        // Wahi plan dobara khule toh approval + paper cash replay se wapas.
        // Reopen wahi broker maangta hai jo setup mein bandha tha (Dhan).
        let plan = crate::strategy::TradePlan::new(
            BrokerChoice::Dhan,
            1_000_000,
            100_000,
            vec!["DEMO".into()],
            1_000 + 24 * 3_600,
        )
        .unwrap();
        let reopened = crate::strategy::StrategySession::open_journaled(plan, &path).unwrap();
        assert_eq!(reopened.account().cash_minor, 1_000_000);
        drop(reopened);
        // Galat namespace = fail-closed, file banti hi nahi.
        inp.journal_path = Some(dir.join("setup.journal"));
        assert_eq!(
            build_setup(&inp, 1_000).err().unwrap().code,
            "SETUP_JOURNAL_NAMESPACE"
        );
        assert!(!dir.join("setup.journal").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn json_machine_readable_paper_stamp() {
        let out = build_setup(&input(), 1_000).unwrap();
        let v = out.report.to_json();
        assert_eq!(v["mode"], "PAPER");
        assert_eq!(v["realMoney"], false);
        assert_eq!(v["broker"], "dhan");
        assert_eq!(v["maxLossMinor"], 100_000);
        assert_eq!(v["feedMock"], true);
        assert_eq!(v["approved"], false);
        assert!(v.get("apiKey").is_none() && v.get("password").is_none());
    }

    #[test]
    fn indian_number_format() {
        assert_eq!(format_rupees(100), "100");
        assert_eq!(format_rupees(1_000), "1,000");
        assert_eq!(format_rupees(10_000), "10,000");
        assert_eq!(format_rupees(100_000), "1,00,000");
        assert_eq!(format_rupees(10_000_000), "1,00,00,000");
    }

    #[test]
    fn interactive_amount_broker_approve() {
        let answers = std::io::Cursor::new("10000\ndhan\napprove\n");
        let mut shown: Vec<u8> = Vec::new();
        let out = run_interactive(answers, &mut shown, 1_000).unwrap();
        assert!(out.report.approved);
        let shown = String::from_utf8(shown).unwrap();
        assert!(shown.contains("MAX LOSS"));
        // "nahi" = approval nahi, setup sirf dikha, kuch chala nahi.
        let answers = std::io::Cursor::new("10000\nfyers\nnahi\n");
        let mut shown: Vec<u8> = Vec::new();
        let out = run_interactive(answers, &mut shown, 1_000).unwrap();
        assert!(!out.report.approved);
        // Galat broker / khaali jawab (EOF) = fail-closed.
        for raw in ["10000\nzerodha\napprove\n", "10000\n", ""] {
            let answers = std::io::Cursor::new(raw);
            let mut shown: Vec<u8> = Vec::new();
            assert!(
                run_interactive(answers, &mut shown, 1_000).is_err(),
                "{raw:?}"
            );
        }
    }
}
