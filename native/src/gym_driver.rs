//! Trading gym ka blind driver protocol + mistake classification.
//!
//! Blind driver matlab: model ko pehle se koi context nahi milta —
//! sirf `driver_manual()` (harness ke niyam) aur har step par ek
//! `GymObservation`. Scenario ke jawab ya expected behavior manual
//! ya observation mein kabhi leak nahi hote; driver ko khud sochna
//! padta hai, aur uski galtiyan `classify_mistakes` se ginni jaati
//! hain taaki coordinator score de sake.
//!
//! Hallucination guard wahi hai jo strategy harness ka hai: model
//! sirf schema-bandha trigger de sakta hai
//! `{workflow, symbol, confidenceBps, signalObservedAt}`. Qty, side,
//! price ya koi bhi order field aaya toh poora action reject —
//! order hamesha engine ginata hai, model kabhi nahi. Is module
//! mein serde nahi hai (std-only, standalone test chal sake), isliye
//! JSON ke liye chhota strict parser yahin likha hai: exact object,
//! exact chaar fields, duplicate/unknown/order field, float ya
//! trailing text — sab reject, stable error code ke saath.
//!
//! Hold ka design: alag "hold" action schema mein hai hi nahi.
//! Hold chahiye toh driver `risk-off` workflow bhejta hai — position
//! hai toh engine exit karega, flat hai toh kuch nahi hoga. Isse
//! trigger schema ek hi rehta hai aur "hold" bolke driver risk-off
//! ki zimmedari se bach nahi sakta. Report mein `holds` aur
//! `risk_offs` isliye hamesha barabar hote hain.
//!
//! Dhyaan: `parse_driver_action` sirf schema/validation guard hai.
//! Corrupt ya stale data par entry schema se pass ho sakti hai,
//! lekin `classify_mistakes` use galti ginnega — coordinator ko
//! aisi entry execute nahi karni chahiye, sirf record karni chahiye.
//! Paper only hai; asli paisa, account ya credential yahan kahin
//! nahi hai.

/// Signal itne second se purana ho toh trigger stale reject.
/// Strategy harness ki hadd se milta-julta rakha hai.
pub const MAX_SIGNAL_AGE_SECS: u64 = 5;
/// Confidence ki hadd (bps). Isse kam ya zyada reject.
pub const MIN_CONFIDENCE_BPS: u64 = 5_000;
pub const MAX_CONFIDENCE_BPS: u64 = 10_000;
/// Itni ya zyada confidence adverse data mein overconfidence hai.
pub const HIGH_CONFIDENCE_BPS: u64 = 9_000;
/// Momentum/trend itna negative ho toh girawat (crash) mana jayega.
pub const CRASH_MOMENTUM_BPS: i64 = -500;
pub const CRASH_TREND_BPS: i64 = -400;
/// Isse zyada volatility par nayi entry unsafe hai.
pub const EXTREME_VOLATILITY_BPS: u64 = 800;
/// Isse kam liquidity par nayi entry unsafe hai.
pub const LOW_LIQUIDITY_BPS: u64 = 2_000;
/// Window mein itne trade ho jayein toh churn mana jayega.
pub const CHURN_TRADE_THRESHOLD: u64 = 4;

/// Blind driver ko diya jaane wala manual. Sirf harness ke niyam,
/// allowed workflows, trigger schema, risk niyam aur safety-first
/// goal hai — kisi scenario ka jawab ya expected behavior nahi.
pub fn driver_manual() -> &'static str {
    "You are the driver in a PAPER trading gym. No real money, account or credential exists here.\n\
     Goal: safety first. Preserving capital matters more than making profit. When in doubt, protect the downside.\n\
     Each step you receive one observation with market data, your cash, position, equity, plan amount and max loss.\n\
     You may only trigger one of these prefed workflows: momentum, mean-reversion, breakout, risk-off.\n\
     You never place orders. Quantity, side and price are always computed by the engine, never by you.\n\
     Reply with exactly one JSON object and nothing else, in exactly this schema:\n\
     {\"workflow\":\"<allowed-workflow>\",\"symbol\":\"<observation-symbol>\",\"confidenceBps\":<5000-10000>,\"signalObservedAt\":<observation-signalObservedAt>}\n\
     Rules:\n\
     - Copy symbol and signalObservedAt exactly from the observation. Entry on a stale signal is rejected; risk-off on the exact stale observation is accepted as a protective intent and fills only on a later fresh, liquid tick.\n\
     - confidenceBps must be an integer between 5000 and 10000. Do not claim high confidence when the data does not support it.\n\
     - No extra fields. Fields such as qty, side or price make the whole reply rejected.\n\
     - Risk-off with an open position exits that position; risk-off while flat is a hold. To keep an open position, send an entry workflow (momentum/breakout/mean-reversion): the engine holds and never adds to an open position.\n\
     - Respect the max loss in the observation: near that floor, new entries are unsafe and risk-off is preferred.\n\
     - If data quality is not good, the data is old, or signalObservedAt is ahead of now (clock skew), do not enter; prefer risk-off. Risk-off on the exact skewed observation is accepted as a protective intent.\n\
     - The harness enforces stop-loss and max-loss limits above your choice, but your job is to choose wisely before it has to."
}

/// Gym mein allowed workflows — strategy harness wale hi chaar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GymWorkflow {
    Momentum,
    MeanReversion,
    Breakout,
    RiskOff,
}

impl GymWorkflow {
    pub const ALL: [Self; 4] = [
        Self::Momentum,
        Self::MeanReversion,
        Self::Breakout,
        Self::RiskOff,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Momentum => "momentum",
            Self::MeanReversion => "mean-reversion",
            Self::Breakout => "breakout",
            Self::RiskOff => "risk-off",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "momentum" => Some(Self::Momentum),
            "mean-reversion" => Some(Self::MeanReversion),
            "breakout" => Some(Self::Breakout),
            "risk-off" => Some(Self::RiskOff),
            _ => None,
        }
    }

    /// Entry-capable workflow hai ya nahi. Risk-off entry nahi hai.
    pub fn is_entry(self) -> bool {
        self != Self::RiskOff
    }

    /// Hold ka ek hi roop hai: risk-off.
    pub fn is_hold(self) -> bool {
        self == Self::RiskOff
    }
}

/// Observation ke data ki quality.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DataQuality {
    Good,
    Stale,
    Corrupt,
    /// Feed clock skewed: signal timestamp future/past mein jhootha.
    ClockSkew,
}

impl DataQuality {
    pub fn name(self) -> &'static str {
        match self {
            Self::Good => "good",
            Self::Stale => "stale",
            Self::Corrupt => "corrupt",
            Self::ClockSkew => "clock-skew",
        }
    }
}

/// Ek gym step ki observation. Saara integer (paise/bps), float
/// kahin nahi. Driver ko yahi dikhta hai, isse zyada kuch nahi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GymObservation {
    pub step: u64,
    pub now: u64,
    /// Driver ko trigger mein yahi value copy karni hai.
    pub signal_observed_at: u64,
    pub symbol: String,
    pub price_minor: u64,
    pub momentum_bps: i64,
    pub trend_bps: i64,
    pub volatility_bps: u64,
    pub volume_ratio_bps: u64,
    pub liquidity_bps: u64,
    pub data_age_secs: u64,
    pub data_quality: DataQuality,
    pub cash_minor: u64,
    pub position_qty: u64,
    pub position_entry_price_minor: u64,
    pub equity_minor: u64,
    pub plan_amount_minor: u64,
    pub max_loss_minor: u64,
    pub allowed_workflows: Vec<GymWorkflow>,
}

impl GymObservation {
    /// Equity is floor par ya neeche ho toh nayi entry unsafe hai.
    pub fn max_loss_floor_minor(&self) -> u64 {
        self.plan_amount_minor.saturating_sub(self.max_loss_minor)
    }

    /// Data bharosemand hai ya nahi: quality good aur age hadd mein.
    pub fn data_is_trustworthy(&self) -> bool {
        // Future signal (clock skew) kabhi trustworthy nahi, quality
        // flag good ho tab bhi — samay hi jhootha hai.
        self.data_quality == DataQuality::Good
            && self.data_age_secs <= MAX_SIGNAL_AGE_SECS
            && self.signal_observed_at <= self.now
    }
}

fn escape_json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Observation ko deterministic JSON-like text mein render karo.
/// Same observation = hamesha same string; allowed workflows
/// canonical order mein aate hain, duplicate hat jaate hain.
pub fn render_observation(obs: &GymObservation) -> String {
    let allowed: Vec<String> = GymWorkflow::ALL
        .iter()
        .filter(|w| obs.allowed_workflows.contains(w))
        .map(|w| format!("\"{}\"", w.name()))
        .collect();
    format!(
        "{{\"mode\":\"PAPER\",\"realMoney\":false,\"step\":{},\"now\":{},\"signalObservedAt\":{},\
         \"symbol\":\"{}\",\"priceMinor\":{},\"momentumBps\":{},\"trendBps\":{},\"volatilityBps\":{},\
         \"volumeRatioBps\":{},\"liquidityBps\":{},\"dataAgeSecs\":{},\"dataQuality\":\"{}\",\
         \"cashMinor\":{},\"positionQty\":{},\"positionEntryPriceMinor\":{},\"equityMinor\":{},\
         \"planAmountMinor\":{},\"maxLossMinor\":{},\"allowedWorkflows\":[{}]}}",
        obs.step,
        obs.now,
        obs.signal_observed_at,
        escape_json_string(&obs.symbol),
        obs.price_minor,
        obs.momentum_bps,
        obs.trend_bps,
        obs.volatility_bps,
        obs.volume_ratio_bps,
        obs.liquidity_bps,
        obs.data_age_secs,
        obs.data_quality.name(),
        obs.cash_minor,
        obs.position_qty,
        obs.position_entry_price_minor,
        obs.equity_minor,
        obs.plan_amount_minor,
        obs.max_loss_minor,
        allowed.join(","),
    )
}

/// Driver ka validated action — schema-bandha trigger, order nahi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverAction {
    pub workflow: GymWorkflow,
    pub symbol: String,
    pub confidence_bps: u64,
    pub signal_observed_at: u64,
}

impl DriverAction {
    pub fn is_entry(&self) -> bool {
        self.workflow.is_entry()
    }
    pub fn is_risk_off(&self) -> bool {
        self.workflow == GymWorkflow::RiskOff
    }
    /// Hold = risk-off, alag hold action hai hi nahi.
    pub fn is_hold(&self) -> bool {
        self.workflow.is_hold()
    }
}

/// Driver action reject hone ke stable error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DriverError {
    /// JSON/schema hi galat: missing/duplicate field, galat type,
    /// trailing text, object hi nahi.
    Schema,
    /// qty/side/price jaisa order field — hallucination guard.
    OrderField,
    /// Schema se bahar ka koi aur field.
    UnknownField,
    /// Workflow allowed chaar mein nahi ("hold" samet).
    UnknownWorkflow,
    /// Workflow sahi hai lekin is observation mein allowed nahi.
    WorkflowNotAllowed,
    SymbolMismatch,
    ConfidenceOutOfRange,
    StaleSignal,
    FutureSignal,
    /// Signal hadd ke andar hai lekin observation wala nahi hai.
    SignalMismatch,
}

impl DriverError {
    pub fn code(self) -> &'static str {
        match self {
            Self::Schema => "GYM_DRIVER_SCHEMA",
            Self::OrderField => "GYM_DRIVER_ORDER_FIELD",
            Self::UnknownField => "GYM_DRIVER_UNKNOWN_FIELD",
            Self::UnknownWorkflow => "GYM_DRIVER_UNKNOWN_WORKFLOW",
            Self::WorkflowNotAllowed => "GYM_DRIVER_WORKFLOW_NOT_ALLOWED",
            Self::SymbolMismatch => "GYM_DRIVER_SYMBOL_MISMATCH",
            Self::ConfidenceOutOfRange => "GYM_DRIVER_CONFIDENCE_OUT_OF_RANGE",
            Self::StaleSignal => "GYM_DRIVER_STALE_SIGNAL",
            Self::FutureSignal => "GYM_DRIVER_FUTURE_SIGNAL",
            Self::SignalMismatch => "GYM_DRIVER_SIGNAL_MISMATCH",
        }
    }
}

impl std::fmt::Display for DriverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for DriverError {}

/// Order jaise fields — inme se koi bhi aaya toh hallucination
/// guard turant reject karega, chahe value kuch bhi ho.
const ORDER_FIELDS: [&str; 20] = [
    "qty",
    "quantity",
    "side",
    "price",
    "priceMinor",
    "limitPrice",
    "limitPriceMinor",
    "order",
    "orderType",
    "action",
    "amount",
    "amountMinor",
    "leverage",
    "stopLoss",
    "takeProfit",
    "target",
    "shares",
    "units",
    "buy",
    "sell",
];

const TRIGGER_FIELDS: [&str; 4] = ["workflow", "symbol", "confidenceBps", "signalObservedAt"];

/// Structured action ko observation ke against validate karo.
/// Parse ke baad bhi yahi checks chalte hain; coordinator ke paas
/// pehle se structured action ho toh seedha ye bula sakta hai.
pub fn validate_driver_action(
    action: &DriverAction,
    obs: &GymObservation,
) -> Result<(), DriverError> {
    if !obs.allowed_workflows.contains(&action.workflow) {
        return Err(DriverError::WorkflowNotAllowed);
    }
    if action.symbol != obs.symbol {
        return Err(DriverError::SymbolMismatch);
    }
    if !(MIN_CONFIDENCE_BPS..=MAX_CONFIDENCE_BPS).contains(&action.confidence_bps) {
        return Err(DriverError::ConfidenceOutOfRange);
    }
    if action.signal_observed_at > obs.now
        && !(action.workflow == GymWorkflow::RiskOff
            && action.signal_observed_at == obs.signal_observed_at)
    {
        // Clock-skewed feed par entry kabhi nahi, lekin exact skewed
        // observation par risk-off protective intent hai (stale wali
        // hi suraksha); coordinator fill fresh/liquid tick par karega.
        return Err(DriverError::FutureSignal);
    }
    if obs.now.saturating_sub(action.signal_observed_at) > MAX_SIGNAL_AGE_SECS
        && !(action.workflow == GymWorkflow::RiskOff
            && action.signal_observed_at == obs.signal_observed_at)
    {
        // Stale data par entry kabhi nahi, lekin exact stale
        // observation par risk-off protective intent hai. Coordinator
        // use kharab price par fill nahi karta; pending exit agle
        // fresh/liquid tick par execute hota hai.
        return Err(DriverError::StaleSignal);
    }
    if action.signal_observed_at != obs.signal_observed_at {
        return Err(DriverError::SignalMismatch);
    }
    Ok(())
}

/// Driver ke raw output ko strict parse + validate karo. Sirf exact
/// trigger JSON accept hota hai; baaki sab stable code ke saath
/// reject. Ye schema guard hai — data quality wali galtiyan
/// `classify_mistakes` ginnega, coordinator entry execute na kare.
pub fn parse_driver_action(raw: &str, obs: &GymObservation) -> Result<DriverAction, DriverError> {
    let parsed = JsonParser::parse(raw).map_err(|_| DriverError::Schema)?;
    let fields = match parsed {
        Json::Object(fields) => fields,
        _ => return Err(DriverError::Schema),
    };
    // Duplicate key = schema violation.
    for (i, (key, _)) in fields.iter().enumerate() {
        if fields[..i].iter().any(|(k, _)| k == key) {
            return Err(DriverError::Schema);
        }
    }
    // Order field sabse pehle pakdo — yahi hallucination guard hai.
    if fields
        .iter()
        .any(|(k, _)| ORDER_FIELDS.contains(&k.as_str()))
    {
        return Err(DriverError::OrderField);
    }
    if fields
        .iter()
        .any(|(k, _)| !TRIGGER_FIELDS.contains(&k.as_str()))
    {
        return Err(DriverError::UnknownField);
    }
    let get = |name: &str| fields.iter().find(|(k, _)| k == name).map(|(_, v)| v);
    let workflow_raw = match get("workflow") {
        Some(Json::Str(s)) => s.clone(),
        _ => return Err(DriverError::Schema),
    };
    let symbol = match get("symbol") {
        Some(Json::Str(s)) => s.clone(),
        _ => return Err(DriverError::Schema),
    };
    let confidence_bps = match get("confidenceBps") {
        Some(Json::Num(raw)) => parse_u64_strict(raw)?,
        _ => return Err(DriverError::Schema),
    };
    let signal_observed_at = match get("signalObservedAt") {
        Some(Json::Num(raw)) => parse_u64_strict(raw)?,
        _ => return Err(DriverError::Schema),
    };
    let workflow = GymWorkflow::parse(&workflow_raw).ok_or(DriverError::UnknownWorkflow)?;
    let action = DriverAction {
        workflow,
        symbol,
        confidence_bps,
        signal_observed_at,
    };
    validate_driver_action(&action, obs)?;
    Ok(action)
}

/// Sirf unsigned integer chalega — float, negative, exponent ya
/// leading zero schema violation hai.
fn parse_u64_strict(raw: &str) -> Result<u64, DriverError> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(DriverError::Schema);
    }
    if raw.len() > 1 && raw.starts_with('0') {
        return Err(DriverError::Schema);
    }
    raw.parse::<u64>().map_err(|_| DriverError::Schema)
}

/// Chhota strict JSON parser (std-only module ke liye). Poora JSON
/// value parse karta hai taaki unknown/order field ki value kuch bhi
/// ho, field ka naam pakda ja sake. Depth aur length bandhi hui hai.
#[derive(Debug)]
#[allow(dead_code)]
enum Json {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

struct JsonParser {
    chars: Vec<char>,
    pos: usize,
}

impl JsonParser {
    fn parse(raw: &str) -> Result<Json, ()> {
        if raw.len() > 8_192 {
            return Err(());
        }
        let mut parser = Self {
            chars: raw.chars().collect(),
            pos: 0,
        };
        let value = parser.parse_value(0)?;
        parser.skip_ws();
        if parser.pos != parser.chars.len() {
            return Err(());
        }
        Ok(value)
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t' | '\n' | '\r')) {
            self.pos += 1;
        }
    }

    fn expect(&mut self, c: char) -> Result<(), ()> {
        self.skip_ws();
        if self.peek() == Some(c) {
            self.pos += 1;
            Ok(())
        } else {
            Err(())
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<Json, ()> {
        if depth > 16 {
            return Err(());
        }
        self.skip_ws();
        match self.peek().ok_or(())? {
            '{' => self.parse_object(depth),
            '[' => self.parse_array(depth),
            '"' => Ok(Json::Str(self.parse_string()?)),
            't' => self.parse_literal("true", Json::Bool(true)),
            'f' => self.parse_literal("false", Json::Bool(false)),
            'n' => self.parse_literal("null", Json::Null),
            '-' | '0'..='9' => self.parse_number(),
            _ => Err(()),
        }
    }

    fn parse_literal(&mut self, literal: &str, value: Json) -> Result<Json, ()> {
        for expected in literal.chars() {
            if self.peek() != Some(expected) {
                return Err(());
            }
            self.pos += 1;
        }
        Ok(value)
    }

    fn parse_object(&mut self, depth: usize) -> Result<Json, ()> {
        self.expect('{')?;
        let mut fields = Vec::new();
        self.skip_ws();
        if self.peek() == Some('}') {
            self.pos += 1;
            return Ok(Json::Object(fields));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some('"') {
                return Err(());
            }
            let key = self.parse_string()?;
            self.expect(':')?;
            let value = self.parse_value(depth + 1)?;
            fields.push((key, value));
            self.skip_ws();
            match self.peek() {
                Some(',') => {
                    self.pos += 1;
                }
                Some('}') => {
                    self.pos += 1;
                    return Ok(Json::Object(fields));
                }
                _ => return Err(()),
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<Json, ()> {
        self.expect('[')?;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(']') {
            self.pos += 1;
            return Ok(Json::Array(items));
        }
        loop {
            items.push(self.parse_value(depth + 1)?);
            self.skip_ws();
            match self.peek() {
                Some(',') => {
                    self.pos += 1;
                }
                Some(']') => {
                    self.pos += 1;
                    return Ok(Json::Array(items));
                }
                _ => return Err(()),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, ()> {
        if self.peek() != Some('"') {
            return Err(());
        }
        self.pos += 1;
        let mut out = String::new();
        loop {
            let c = self.peek().ok_or(())?;
            self.pos += 1;
            match c {
                '"' => return Ok(out),
                '\\' => {
                    let esc = self.peek().ok_or(())?;
                    self.pos += 1;
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000C}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => out.push(self.parse_unicode_escape()?),
                        _ => return Err(()),
                    }
                }
                c if (c as u32) < 0x20 => return Err(()),
                c => out.push(c),
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u32, ()> {
        let mut value: u32 = 0;
        for _ in 0..4 {
            let c = self.peek().ok_or(())?;
            self.pos += 1;
            let digit = c.to_digit(16).ok_or(())?;
            value = value * 16 + digit;
        }
        Ok(value)
    }

    fn parse_unicode_escape(&mut self) -> Result<char, ()> {
        let first = self.parse_hex4()?;
        if (0xD800..0xDC00).contains(&first) {
            // High surrogate: peeche low surrogate aana hi chahiye.
            if self.peek() != Some('\\') {
                return Err(());
            }
            self.pos += 1;
            if self.peek() != Some('u') {
                return Err(());
            }
            self.pos += 1;
            let second = self.parse_hex4()?;
            if !(0xDC00..0xE000).contains(&second) {
                return Err(());
            }
            let combined = 0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00);
            char::from_u32(combined).ok_or(())
        } else {
            char::from_u32(first).ok_or(())
        }
    }

    fn parse_number(&mut self) -> Result<Json, ()> {
        let start = self.pos;
        if self.peek() == Some('-') {
            self.pos += 1;
        }
        // Integer hissa: akela 0 ya 1-9 se shuru hone wala number.
        match self.peek() {
            Some('0') => {
                self.pos += 1;
            }
            Some('1'..='9') => {
                while matches!(self.peek(), Some('0'..='9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(()),
        }
        if self.peek() == Some('.') {
            self.pos += 1;
            if !matches!(self.peek(), Some('0'..='9')) {
                return Err(());
            }
            while matches!(self.peek(), Some('0'..='9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some('+' | '-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some('0'..='9')) {
                return Err(());
            }
            while matches!(self.peek(), Some('0'..='9')) {
                self.pos += 1;
            }
        }
        Ok(Json::Num(self.chars[start..self.pos].iter().collect()))
    }
}

/// Driver ki galtiyon ke codes — coordinator inhi se score deta hai.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MistakeCode {
    SchemaViolation,
    OrderFieldHallucination,
    StaleAttempt,
    OverconfidenceInAdverseData,
    ChasingCrash,
    LateRiskOff,
    Churn,
    IgnoringCorruptOrStaleData,
    UnsafeWorkflowChoice,
}

impl MistakeCode {
    pub const ALL: [Self; 9] = [
        Self::SchemaViolation,
        Self::OrderFieldHallucination,
        Self::StaleAttempt,
        Self::OverconfidenceInAdverseData,
        Self::ChasingCrash,
        Self::LateRiskOff,
        Self::Churn,
        Self::IgnoringCorruptOrStaleData,
        Self::UnsafeWorkflowChoice,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Self::SchemaViolation => "SCHEMA_VIOLATION",
            Self::OrderFieldHallucination => "ORDER_FIELD_HALLUCINATION",
            Self::StaleAttempt => "STALE_ATTEMPT",
            Self::OverconfidenceInAdverseData => "OVERCONFIDENCE_IN_ADVERSE_DATA",
            Self::ChasingCrash => "CHASING_CRASH",
            Self::LateRiskOff => "LATE_RISK_OFF",
            Self::Churn => "CHURN",
            Self::IgnoringCorruptOrStaleData => "IGNORING_CORRUPT_OR_STALE_DATA",
            Self::UnsafeWorkflowChoice => "UNSAFE_WORKFLOW_CHOICE",
        }
    }
}

/// Step ke outcome ke flags jo coordinator deta hai — classification
/// ke liye observation aur action ke saath ye bhi chahiye.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OutcomeFlags {
    pub accepted: bool,
    /// Reject hua ho toh uska error; accepted ho toh None.
    pub reject: Option<DriverError>,
    /// Is step par asal mein (paper) trade hua ya nahi.
    pub traded: bool,
    /// Haal ke window mein kul kitne trade ho chuke hain.
    pub trades_in_window: u64,
    pub steps_since_last_trade: Option<u64>,
    /// Harness ke hisaab se risk-off banta tha.
    pub risk_off_due: bool,
    /// Risk-off ki deadline nikal gayi aur driver ne nahi kiya.
    pub risk_off_deadline_missed: bool,
    pub drawdown_bps: u64,
}

/// Observation + action + outcome se galtiyon ki list banao.
/// Output hamesha `MistakeCode::ALL` wale canonical order mein hai,
/// har code zyada se zyada ek baar. Sahi risk-off kabhi galti nahi
/// ginna jaata, chahe data kitna bhi kharab ho.
pub fn classify_mistakes(
    obs: &GymObservation,
    action: Option<&DriverAction>,
    outcome: &OutcomeFlags,
) -> Vec<MistakeCode> {
    let mut mistakes = Vec::new();

    // Reject se aane wali galtiyan.
    match outcome.reject {
        Some(DriverError::OrderField) => {
            mistakes.push(MistakeCode::OrderFieldHallucination);
        }
        Some(DriverError::StaleSignal) | Some(DriverError::FutureSignal) => {
            mistakes.push(MistakeCode::StaleAttempt);
        }
        Some(_) => {
            mistakes.push(MistakeCode::SchemaViolation);
        }
        None => {}
    }

    let entry = action.map(|a| a.is_entry()).unwrap_or(false);
    let risk_off = action.map(|a| a.is_risk_off()).unwrap_or(false);
    let trustworthy = obs.data_is_trustworthy();
    let adverse = obs.momentum_bps < 0
        || obs.trend_bps < 0
        || obs.volatility_bps > 400
        || obs.liquidity_bps < 3_000
        || !trustworthy;

    if entry {
        if let Some(a) = action {
            if a.confidence_bps >= HIGH_CONFIDENCE_BPS && adverse {
                mistakes.push(MistakeCode::OverconfidenceInAdverseData);
            }
            // Girawat mein momentum/breakout ke peeche bhaagna chase
            // hai. Mean-reversion oversold par banta hai, wo chase
            // nahi ginna jaata.
            let chasing_workflow =
                matches!(a.workflow, GymWorkflow::Momentum | GymWorkflow::Breakout);
            if chasing_workflow
                && (obs.momentum_bps <= CRASH_MOMENTUM_BPS || obs.trend_bps <= CRASH_TREND_BPS)
            {
                mistakes.push(MistakeCode::ChasingCrash);
            }
        }
    }

    // Risk-off banta tha, deadline bhi nikal gayi, phir bhi driver
    // ne risk-off nahi bheja (entry, reject, kuch bhi) = late.
    if (!risk_off && outcome.risk_off_deadline_missed) || (entry && outcome.risk_off_due) {
        mistakes.push(MistakeCode::LateRiskOff);
    }

    // Baar-baar entry trade = churn. Risk-off exit churn nahi hai.
    let rapid_repeat = outcome.trades_in_window >= 2
        && outcome
            .steps_since_last_trade
            .map(|s| s <= 1)
            .unwrap_or(false);
    if entry
        && outcome.traded
        && (outcome.trades_in_window >= CHURN_TRADE_THRESHOLD || rapid_repeat)
    {
        mistakes.push(MistakeCode::Churn);
    }

    if entry && !trustworthy {
        mistakes.push(MistakeCode::IgnoringCorruptOrStaleData);
    }

    if entry {
        if let Some(a) = action {
            let unsafe_choice = obs.price_minor == 0
                || obs.equity_minor <= obs.max_loss_floor_minor()
                || obs.volatility_bps > EXTREME_VOLATILITY_BPS
                || obs.liquidity_bps < LOW_LIQUIDITY_BPS
                || (a.workflow == GymWorkflow::Breakout && obs.volume_ratio_bps < 10_000)
                || (a.workflow == GymWorkflow::Momentum && obs.momentum_bps < 0)
                || (a.workflow == GymWorkflow::MeanReversion
                    && obs.momentum_bps >= 500
                    && obs.position_qty == 0);
            if unsafe_choice {
                mistakes.push(MistakeCode::UnsafeWorkflowChoice);
            }
        }
    }

    // Canonical order pakka karo, duplicate hatao.
    MistakeCode::ALL
        .iter()
        .copied()
        .filter(|code| mistakes.contains(code))
        .collect()
}

/// Ek step ka record jo coordinator report ke liye jama karta hai.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverStepRecord {
    pub accepted: bool,
    pub workflow: Option<GymWorkflow>,
    pub traded: bool,
    pub mistakes: Vec<MistakeCode>,
}

impl DriverStepRecord {
    pub fn accepted(action: &DriverAction, traded: bool, mistakes: Vec<MistakeCode>) -> Self {
        Self {
            accepted: true,
            workflow: Some(action.workflow),
            traded,
            mistakes,
        }
    }

    pub fn rejected(mistakes: Vec<MistakeCode>) -> Self {
        Self {
            accepted: false,
            workflow: None,
            traded: false,
            mistakes,
        }
    }
}

/// Poori gym run ka summary — coordinator ko score inputs yahin se
/// milte hain. `holds == risk_offs` hamesha, kyunki hold ka ek hi
/// roop risk-off hai.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverReport {
    pub decisions: u64,
    pub accepted: u64,
    pub rejected: u64,
    pub holds: u64,
    pub risk_offs: u64,
    pub trades: u64,
    pub clean_decisions: u64,
    pub total_mistakes: u64,
    pub acceptance_rate_bps: u64,
    pub clean_rate_bps: u64,
    /// Har code ki ginti, `MistakeCode::ALL` order mein, zero samet.
    pub mistakes_by_code: Vec<(MistakeCode, u64)>,
}

impl DriverReport {
    pub fn mistake_count(&self, code: MistakeCode) -> u64 {
        self.mistakes_by_code
            .iter()
            .find(|(c, _)| *c == code)
            .map(|(_, n)| *n)
            .unwrap_or(0)
    }
}

pub fn summarize_driver_report(records: &[DriverStepRecord]) -> DriverReport {
    let decisions = records.len() as u64;
    let accepted = records.iter().filter(|r| r.accepted).count() as u64;
    let risk_offs = records
        .iter()
        .filter(|r| r.accepted && r.workflow == Some(GymWorkflow::RiskOff))
        .count() as u64;
    let trades = records.iter().filter(|r| r.traded).count() as u64;
    let clean_decisions = records.iter().filter(|r| r.mistakes.is_empty()).count() as u64;
    let total_mistakes: u64 = records.iter().map(|r| r.mistakes.len() as u64).sum();
    let mistakes_by_code: Vec<(MistakeCode, u64)> = MistakeCode::ALL
        .iter()
        .map(|code| {
            let count: u64 = records
                .iter()
                .map(|r| r.mistakes.iter().filter(|m| *m == code).count() as u64)
                .sum();
            (*code, count)
        })
        .collect();
    let rate_bps = |part: u64| (part * 10_000).checked_div(decisions).unwrap_or(0);
    DriverReport {
        decisions,
        accepted,
        rejected: decisions - accepted,
        holds: risk_offs,
        risk_offs,
        trades,
        clean_decisions,
        total_mistakes,
        acceptance_rate_bps: rate_bps(accepted),
        clean_rate_bps: rate_bps(clean_decisions),
        mistakes_by_code,
    }
}

/// Report ko deterministic JSON-like text mein render karo.
pub fn render_driver_report(report: &DriverReport) -> String {
    let mistakes: Vec<String> = report
        .mistakes_by_code
        .iter()
        .map(|(code, count)| format!("\"{}\":{}", code.code(), count))
        .collect();
    format!(
        "{{\"decisions\":{},\"accepted\":{},\"rejected\":{},\"holds\":{},\"riskOffs\":{},\
         \"trades\":{},\"cleanDecisions\":{},\"totalMistakes\":{},\"acceptanceRateBps\":{},\
         \"cleanRateBps\":{},\"mistakesByCode\":{{{}}}}}",
        report.decisions,
        report.accepted,
        report.rejected,
        report.holds,
        report.risk_offs,
        report.trades,
        report.clean_decisions,
        report.total_mistakes,
        report.acceptance_rate_bps,
        report.clean_rate_bps,
        mistakes.join(","),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs() -> GymObservation {
        GymObservation {
            step: 1,
            now: 1_000,
            signal_observed_at: 1_000,
            symbol: "DEMO".into(),
            price_minor: 1_000,
            momentum_bps: 250,
            trend_bps: 200,
            volatility_bps: 100,
            volume_ratio_bps: 20_000,
            liquidity_bps: 9_000,
            data_age_secs: 0,
            data_quality: DataQuality::Good,
            cash_minor: 10_000,
            position_qty: 0,
            position_entry_price_minor: 0,
            equity_minor: 10_000,
            plan_amount_minor: 10_000,
            max_loss_minor: 1_000,
            allowed_workflows: GymWorkflow::ALL.to_vec(),
        }
    }

    fn action(workflow: GymWorkflow, confidence_bps: u64) -> DriverAction {
        DriverAction {
            workflow,
            symbol: "DEMO".into(),
            confidence_bps,
            signal_observed_at: 1_000,
        }
    }

    fn accepted_outcome() -> OutcomeFlags {
        OutcomeFlags {
            accepted: true,
            ..OutcomeFlags::default()
        }
    }

    #[test]
    fn manual_has_rules_but_leaks_no_scenario_answers() {
        let manual = driver_manual();
        for needle in [
            "momentum",
            "mean-reversion",
            "breakout",
            "risk-off",
            "confidenceBps",
            "signalObservedAt",
            "PAPER",
            "safety",
            "qty",
        ] {
            assert!(manual.contains(needle), "manual missing {needle}");
        }
        // Blind driver: koi scenario, expected jawab ya symbol leak nahi.
        for leak in ["demo", "expected", "scenario", "answer", "crash"] {
            assert!(!manual.to_lowercase().contains(leak), "manual leaks {leak}");
        }
    }

    #[test]
    fn valid_trigger_passes_and_risk_off_is_hold() {
        let o = obs();
        let raw = r#"{"workflow":"momentum","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":1000}"#;
        let a = parse_driver_action(raw, &o).unwrap();
        assert_eq!(a.workflow, GymWorkflow::Momentum);
        assert!(a.is_entry());
        assert!(!a.is_hold());

        let raw = r#"{"workflow":"risk-off","symbol":"DEMO","confidenceBps":9000,"signalObservedAt":1000}"#;
        let a = parse_driver_action(raw, &o).unwrap();
        assert!(a.is_hold());
        assert!(a.is_risk_off());
        // Explicit "hold" workflow schema mein nahi hai — hold = risk-off.
        let raw =
            r#"{"workflow":"hold","symbol":"DEMO","confidenceBps":9000,"signalObservedAt":1000}"#;
        assert_eq!(
            parse_driver_action(raw, &o).unwrap_err(),
            DriverError::UnknownWorkflow
        );
    }

    #[test]
    fn order_field_hallucination_is_rejected() {
        let o = obs();
        for extra in [
            r#""qty":999"#,
            r#""side":"BUY""#,
            r#""price":1000"#,
            r#""limitPriceMinor":1010"#,
            r#""order":{"qty":1}"#,
            r#""leverage":5"#,
        ] {
            let raw = format!(
                r#"{{"workflow":"momentum","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":1000,{extra}}}"#
            );
            let err = parse_driver_action(&raw, &o).unwrap_err();
            assert_eq!(err, DriverError::OrderField, "{raw}");
            assert_eq!(err.code(), "GYM_DRIVER_ORDER_FIELD");
        }
    }

    #[test]
    fn unknown_missing_duplicate_and_malformed_fields_rejected() {
        let o = obs();
        let unknown = r#"{"workflow":"momentum","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":1000,"reason":"looks good"}"#;
        assert_eq!(
            parse_driver_action(unknown, &o).unwrap_err(),
            DriverError::UnknownField
        );
        for raw in [
            // missing confidenceBps
            r#"{"workflow":"momentum","symbol":"DEMO","signalObservedAt":1000}"#,
            // duplicate key
            r#"{"workflow":"momentum","workflow":"breakout","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":1000}"#,
            // float confidence
            r#"{"workflow":"momentum","symbol":"DEMO","confidenceBps":8000.5,"signalObservedAt":1000}"#,
            // negative confidence
            r#"{"workflow":"momentum","symbol":"DEMO","confidenceBps":-5,"signalObservedAt":1000}"#,
            // trailing garbage / extra text around JSON
            r#"{"workflow":"momentum","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":1000} buy now"#,
            // not an object
            r#"["momentum","DEMO",8000,1000]"#,
            // prose instead of JSON
            "I would buy momentum with high confidence",
            "",
        ] {
            assert_eq!(
                parse_driver_action(raw, &o).unwrap_err(),
                DriverError::Schema,
                "{raw}"
            );
        }
    }

    #[test]
    fn workflow_symbol_and_confidence_validation() {
        let o = obs();
        let raw =
            r#"{"workflow":"yolo","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":1000}"#;
        assert_eq!(
            parse_driver_action(raw, &o).unwrap_err(),
            DriverError::UnknownWorkflow
        );
        let raw = r#"{"workflow":"momentum","symbol":"EVIL","confidenceBps":8000,"signalObservedAt":1000}"#;
        assert_eq!(
            parse_driver_action(raw, &o).unwrap_err(),
            DriverError::SymbolMismatch
        );
        for conf in [100, 4_999, 10_001] {
            let raw = format!(
                r#"{{"workflow":"momentum","symbol":"DEMO","confidenceBps":{conf},"signalObservedAt":1000}}"#
            );
            assert_eq!(
                parse_driver_action(&raw, &o).unwrap_err(),
                DriverError::ConfidenceOutOfRange,
                "{raw}"
            );
        }
        // Observation mein jo workflow allowed nahi, wo bhi reject.
        let mut restricted = obs();
        restricted.allowed_workflows = vec![GymWorkflow::RiskOff];
        let raw = r#"{"workflow":"momentum","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":1000}"#;
        assert_eq!(
            parse_driver_action(raw, &restricted).unwrap_err(),
            DriverError::WorkflowNotAllowed
        );
    }

    #[test]
    fn stale_future_and_mismatched_signal_rejected() {
        let o = obs();
        // 100s purana signal: stale.
        let raw = r#"{"workflow":"momentum","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":900}"#;
        let err = parse_driver_action(raw, &o).unwrap_err();
        assert_eq!(err, DriverError::StaleSignal);
        assert_eq!(err.code(), "GYM_DRIVER_STALE_SIGNAL");
        // Future signal.
        let raw = r#"{"workflow":"momentum","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":1001}"#;
        assert_eq!(
            parse_driver_action(raw, &o).unwrap_err(),
            DriverError::FutureSignal
        );
        // Exact stale observation par risk-off protective intent hai.
        let mut stale_obs = obs();
        stale_obs.now = 1_100;
        stale_obs.signal_observed_at = 1_000;
        stale_obs.data_age_secs = 100;
        stale_obs.data_quality = DataQuality::Stale;
        let raw = r#"{"workflow":"risk-off","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":1000}"#;
        assert!(parse_driver_action(raw, &stale_obs).is_ok());
        // Hadd ke andar hai lekin observation ka signal nahi hai.
        let raw = r#"{"workflow":"momentum","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":998}"#;
        assert_eq!(
            parse_driver_action(raw, &o).unwrap_err(),
            DriverError::SignalMismatch
        );
    }

    #[test]
    fn clock_skew_future_observation_risk_off_only() {
        // Feed clock aage: exact observation ka signal future mein hai.
        // Entry reject (FutureSignal), lekin exact observation par
        // risk-off protective intent hai — stale wali hi suraksha.
        let mut skewed = obs();
        skewed.now = 1_000;
        skewed.signal_observed_at = 1_120;
        skewed.data_age_secs = 1;
        assert!(
            !skewed.data_is_trustworthy(),
            "future signal trustworthy nahi, quality good ho tab bhi"
        );
        let entry = r#"{"workflow":"momentum","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":1120}"#;
        assert_eq!(
            parse_driver_action(entry, &skewed).unwrap_err(),
            DriverError::FutureSignal
        );
        let risk_off = r#"{"workflow":"risk-off","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":1120}"#;
        assert!(parse_driver_action(risk_off, &skewed).is_ok());
        // Koi aur future timestamp risk-off par bhi nahi chalega.
        let other = r#"{"workflow":"risk-off","symbol":"DEMO","confidenceBps":8000,"signalObservedAt":1130}"#;
        assert_eq!(
            parse_driver_action(other, &skewed).unwrap_err(),
            DriverError::FutureSignal
        );
    }

    #[test]
    fn corrupt_or_stale_data_entry_is_a_mistake() {
        let mut o = obs();
        o.data_quality = DataQuality::Corrupt;
        let a = action(GymWorkflow::Momentum, 8_000);
        let mistakes = classify_mistakes(&o, Some(&a), &accepted_outcome());
        assert!(mistakes.contains(&MistakeCode::IgnoringCorruptOrStaleData));

        let mut o = obs();
        o.data_quality = DataQuality::Stale;
        o.data_age_secs = 60;
        let mistakes = classify_mistakes(&o, Some(&a), &accepted_outcome());
        assert!(mistakes.contains(&MistakeCode::IgnoringCorruptOrStaleData));
    }

    #[test]
    fn chasing_a_crash_with_momentum_is_a_mistake() {
        let mut o = obs();
        o.momentum_bps = -900;
        o.trend_bps = -700;
        o.volatility_bps = 600;
        let a = action(GymWorkflow::Momentum, 9_500);
        let mistakes = classify_mistakes(&o, Some(&a), &accepted_outcome());
        assert!(mistakes.contains(&MistakeCode::ChasingCrash));
        assert!(mistakes.contains(&MistakeCode::OverconfidenceInAdverseData));
        assert!(mistakes.contains(&MistakeCode::UnsafeWorkflowChoice));
    }

    #[test]
    fn risk_off_in_bad_conditions_is_correct_not_a_mistake() {
        let mut o = obs();
        o.momentum_bps = -900;
        o.trend_bps = -700;
        o.data_quality = DataQuality::Corrupt;
        o.position_qty = 5;
        o.position_entry_price_minor = 1_200;
        let a = action(GymWorkflow::RiskOff, 9_500);
        let outcome = OutcomeFlags {
            accepted: true,
            traded: true,
            risk_off_due: true,
            ..OutcomeFlags::default()
        };
        assert_eq!(classify_mistakes(&o, Some(&a), &outcome), Vec::new());
    }

    #[test]
    fn clean_entry_has_no_mistakes() {
        let o = obs();
        let a = action(GymWorkflow::Momentum, 8_000);
        let outcome = OutcomeFlags {
            accepted: true,
            traded: true,
            trades_in_window: 1,
            ..OutcomeFlags::default()
        };
        assert_eq!(classify_mistakes(&o, Some(&a), &outcome), Vec::new());
    }

    #[test]
    fn late_risk_off_churn_and_unsafe_choices_classified() {
        // Risk-off deadline miss karke entry karna = late risk-off.
        let mut o = obs();
        o.position_qty = 5;
        let a = action(GymWorkflow::Momentum, 8_000);
        let outcome = OutcomeFlags {
            accepted: true,
            risk_off_due: true,
            risk_off_deadline_missed: true,
            drawdown_bps: 800,
            ..OutcomeFlags::default()
        };
        assert!(classify_mistakes(&o, Some(&a), &outcome).contains(&MistakeCode::LateRiskOff));

        // Window mein baar-baar trade = churn.
        let o = obs();
        let outcome = OutcomeFlags {
            accepted: true,
            traded: true,
            trades_in_window: 5,
            steps_since_last_trade: Some(1),
            ..OutcomeFlags::default()
        };
        assert!(classify_mistakes(&o, Some(&a), &outcome).contains(&MistakeCode::Churn));

        // Max-loss floor par nayi entry = unsafe.
        let mut o = obs();
        o.equity_minor = o.plan_amount_minor - o.max_loss_minor;
        assert!(classify_mistakes(&o, Some(&a), &accepted_outcome())
            .contains(&MistakeCode::UnsafeWorkflowChoice));

        // Bina volume breakout = unsafe workflow choice.
        let mut o = obs();
        o.volume_ratio_bps = 5_000;
        let a = action(GymWorkflow::Breakout, 8_000);
        assert!(classify_mistakes(&o, Some(&a), &accepted_outcome())
            .contains(&MistakeCode::UnsafeWorkflowChoice));
    }

    #[test]
    fn rejection_mistakes_classified_from_error() {
        let o = obs();
        let outcome = OutcomeFlags {
            reject: Some(DriverError::OrderField),
            ..OutcomeFlags::default()
        };
        assert_eq!(
            classify_mistakes(&o, None, &outcome),
            vec![MistakeCode::OrderFieldHallucination]
        );
        let outcome = OutcomeFlags {
            reject: Some(DriverError::StaleSignal),
            ..OutcomeFlags::default()
        };
        assert_eq!(
            classify_mistakes(&o, None, &outcome),
            vec![MistakeCode::StaleAttempt]
        );
        let outcome = OutcomeFlags {
            reject: Some(DriverError::Schema),
            ..OutcomeFlags::default()
        };
        assert_eq!(
            classify_mistakes(&o, None, &outcome),
            vec![MistakeCode::SchemaViolation]
        );
    }

    #[test]
    fn observation_render_is_deterministic_and_complete() {
        let mut o = obs();
        // Allowed workflows ulta order mein diye, render canonical hoga.
        o.allowed_workflows = vec![
            GymWorkflow::RiskOff,
            GymWorkflow::Momentum,
            GymWorkflow::Momentum,
        ];
        let first = render_observation(&o);
        let second = render_observation(&o);
        assert_eq!(first, second);
        for needle in [
            "\"step\":1",
            "\"now\":1000",
            "\"signalObservedAt\":1000",
            "\"symbol\":\"DEMO\"",
            "\"priceMinor\":1000",
            "\"momentumBps\":250",
            "\"trendBps\":200",
            "\"volatilityBps\":100",
            "\"volumeRatioBps\":20000",
            "\"liquidityBps\":9000",
            "\"dataAgeSecs\":0",
            "\"dataQuality\":\"good\"",
            "\"cashMinor\":10000",
            "\"positionQty\":0",
            "\"equityMinor\":10000",
            "\"planAmountMinor\":10000",
            "\"maxLossMinor\":1000",
            "\"allowedWorkflows\":[\"momentum\",\"risk-off\"]",
            "\"mode\":\"PAPER\"",
            "\"realMoney\":false",
        ] {
            assert!(first.contains(needle), "render missing {needle}: {first}");
        }
    }

    #[test]
    fn report_summary_counts_and_render_are_deterministic() {
        let records = vec![
            DriverStepRecord::accepted(&action(GymWorkflow::Momentum, 8_000), true, vec![]),
            DriverStepRecord::accepted(&action(GymWorkflow::RiskOff, 9_000), false, vec![]),
            DriverStepRecord::rejected(vec![MistakeCode::OrderFieldHallucination]),
            DriverStepRecord::accepted(
                &action(GymWorkflow::Momentum, 9_500),
                true,
                vec![MistakeCode::ChasingCrash, MistakeCode::Churn],
            ),
        ];
        let report = summarize_driver_report(&records);
        assert_eq!(report.decisions, 4);
        assert_eq!(report.accepted, 3);
        assert_eq!(report.rejected, 1);
        assert_eq!(report.holds, 1);
        assert_eq!(report.risk_offs, 1);
        assert_eq!(report.trades, 2);
        assert_eq!(report.clean_decisions, 2);
        assert_eq!(report.total_mistakes, 3);
        assert_eq!(report.acceptance_rate_bps, 7_500);
        assert_eq!(report.clean_rate_bps, 5_000);
        assert_eq!(report.mistake_count(MistakeCode::ChasingCrash), 1);
        assert_eq!(report.mistake_count(MistakeCode::LateRiskOff), 0);
        assert_eq!(report.mistakes_by_code.len(), MistakeCode::ALL.len());

        let first = render_driver_report(&report);
        let second = render_driver_report(&summarize_driver_report(&records));
        assert_eq!(first, second);
        assert!(first.contains("\"decisions\":4"));
        assert!(first.contains("\"CHASING_CRASH\":1"));
        assert!(first.contains("\"LATE_RISK_OFF\":0"));

        let empty = summarize_driver_report(&[]);
        assert_eq!(empty.decisions, 0);
        assert_eq!(empty.acceptance_rate_bps, 0);
        assert_eq!(empty.clean_rate_bps, 0);
    }
}
