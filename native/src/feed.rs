//! Market-data feed adapter seam — broker-agnostic: Dhan,
//! Upstox, FYERS ya mock, setup config/CLI se badlo, recompile
//! nahi. Abhi recorded/mock tick format level par hai.
//!
//! Asli broker API/websocket call, account, credential, signup
//! yahan kahin nahi hai. Seam ye hai: har broker ka adapter
//! (`DhanFeed`/`UpstoxFeed`/`FyersFeed`/`MockFeed`) apne
//! recorded tick format ko normalized `FeedTick` mein badalta
//! hai — symbol shape, rupees-float -> paise, second ->
//! millisecond, cumulative -> interval volume, sab farak
//! adapter ke andar band hai. `FeedConfig` + `open_feed`
//! runtime par adapter chunte hain aur `AnyFeed` ek hi type
//! deta hai, isliye `SignalBuilder`, decision engine
//! (`strategy::decide`) aur paper book ko broker ka pata hi
//! nahi chalta. Baad mein asli broker adapter sirf wahi
//! conversion live packet par karega; engine untouched rahega.
//!
//! Tick validation fail-closed hai: galat symbol, zero price,
//! missing/future/purana timestamp, ya out-of-order/duplicate
//! tick reject hota hai aur history ko pollute nahi karta.
//! Adapter ghadi nahi padhta — caller `now_ms` deta hai (live
//! mein wall clock, backtest replay mein replay clock), isliye
//! same fixture = same Signal, har baar.

use crate::strategy::{Signal, MAX_SIGNAL_AGE_SECS};
use serde::Deserialize;
use std::collections::{HashMap, VecDeque};

/// Normalized feed tick. Price integer paise (minor units),
/// volume is interval mein traded qty, timestamp exchange time
/// milliseconds mein. Dhan jaisi feed ka raw packet is shape
/// mein badalna adapter ka kaam hai, engine ka nahi.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FeedTick {
    pub symbol: String,
    pub price_minor: u64,
    pub volume: u64,
    pub exchange_ts_ms: u64,
}

/// Feed seam. `None` = feed khatm (fixture khatm / stream band),
/// `Some(Err)` = ek tick galat tha, stream jaari reh sakti hai.
pub trait MarketFeed {
    fn next_tick(&mut self) -> Option<Result<FeedTick, String>>;
}

/// Mock/fixture feed: pehle se diye ticks ek-ek karke. Backtest
/// fixture JSON se bhi banta hai (`from_json`), taaki recorded
/// ticks bina code badle replay ho sakein.
pub struct MockFeed {
    ticks: VecDeque<FeedTick>,
}

impl MockFeed {
    pub fn new(ticks: Vec<FeedTick>) -> Self {
        Self {
            ticks: ticks.into(),
        }
    }

    /// Fixture format: `[{"symbol":"DEMO","priceMinor":1000,
    /// "volume":100,"exchangeTsMs":1000000}, ...]`. Unknown field
    /// ya galat shape = poora fixture reject, aadha load nahi.
    pub fn from_json(raw: &str) -> Result<Self, String> {
        let ticks: Vec<FeedTick> =
            serde_json::from_str(raw).map_err(|_| "FEED_FIXTURE_PARSE".to_string())?;
        Ok(Self::new(ticks))
    }
}

impl MarketFeed for MockFeed {
    fn next_tick(&mut self) -> Option<Result<FeedTick, String>> {
        self.ticks.pop_front().map(Ok)
    }
}

/// Broker chunav `strategy::BrokerKind` hai — plan hash aur
/// journal mein bandha hua; feed seam yahan se re-export karta
/// hai taaki adapter chunav aur approved plan ka broker ek hi
/// sach rahe, do paribhasha kabhi ghul na jayein.
pub use crate::strategy::BrokerKind;

/// Feed setup: kaunsa broker + uske symbol-id -> trading symbol
/// map (Dhan securityId, Upstox instrumentKey, FYERS symbol —
/// key broker ki, value hamara normalized symbol). Credential
/// ke liye jagah hi nahi hai: unknown field = poora config
/// reject. JSON: `{"broker":"dhan","symbolMap":{"1333":"DEMO"}}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedConfig {
    pub broker: BrokerKind,
    pub symbol_map: HashMap<String, String>,
}

impl FeedConfig {
    pub fn new(broker: BrokerKind) -> Self {
        Self {
            broker,
            symbol_map: HashMap::new(),
        }
    }

    pub fn from_json(raw: &str) -> Result<Self, String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct RawFeedConfig {
            broker: String,
            #[serde(default)]
            symbol_map: HashMap<String, String>,
        }
        let parsed: RawFeedConfig =
            serde_json::from_str(raw).map_err(|_| "FEED_CONFIG_PARSE".to_string())?;
        Ok(Self {
            broker: BrokerKind::parse(&parsed.broker)?,
            symbol_map: parsed.symbol_map,
        })
    }
}

/// Recorded ticks ki queue: conversion load par ho jaata hai,
/// lekin galat tick per-tick `Err` banke aata hai taaki stream
/// jaari rahe — wahi semantics jo live adapter ki hogi.
struct TickQueue {
    ticks: VecDeque<Result<FeedTick, String>>,
}

impl TickQueue {
    fn next(&mut self) -> Option<Result<FeedTick, String>> {
        self.ticks.pop_front()
    }
}

macro_rules! impl_market_feed {
    ($name:ty) => {
        impl MarketFeed for $name {
            fn next_tick(&mut self) -> Option<Result<FeedTick, String>> {
                self.queue.next()
            }
        }
    };
}

/// Rupees float -> paise integer. Sub-paise price (10.305)
/// chupke se round nahi hota — reject, kyunki woh tick ya toh
/// galat parse hai ya hamari samajh se bahar hai.
fn rupees_to_paise(ltp: f64) -> Result<u64, String> {
    if !ltp.is_finite() || ltp <= 0.0 {
        return Err("FEED_TICK_PRICE".into());
    }
    let paise = ltp * 100.0;
    let rounded = paise.round();
    if (paise - rounded).abs() > 0.001 || rounded < 1.0 || rounded > u64::MAX as f64 {
        return Err("FEED_TICK_PRICE".into());
    }
    Ok(rounded as u64)
}

fn secs_to_ms(secs: u64) -> Result<u64, String> {
    secs.checked_mul(1_000)
        .ok_or_else(|| "FEED_TICK_TIME".to_string())
}

/// Cumulative (din-bhar) volume -> interval volume. Pehla tick:
/// interval = cumulative (recording session ki shuruaat maani
/// jaati hai). Volume ghata matlab din reset ya recording
/// jodi gayi — tick reject, baseline reset, stream aage chalti
/// hai. Reject hue tick par bhi baseline aage badhta hai, taaki
/// agla interval sahi rahe.
#[derive(Default)]
struct CumulativeVolume {
    prev: Option<u64>,
}

impl CumulativeVolume {
    fn interval(&mut self, cumulative: u64) -> Result<u64, String> {
        let prev = self.prev.replace(cumulative);
        match prev {
            None => Ok(cumulative),
            Some(prev) if cumulative >= prev => Ok(cumulative - prev),
            Some(_) => Err("FEED_TICK_VOLUME_RESET".into()),
        }
    }
}

/// Dhan recorded format: `securityId` (map se symbol), `ltp`
/// rupees float, `volume` cumulative, `ltt` epoch second.
/// Map mein nahi securityId = per-tick reject, guess kabhi nahi.
pub struct DhanFeed {
    queue: TickQueue,
}

impl DhanFeed {
    pub fn from_json(raw: &str, symbol_map: &HashMap<String, String>) -> Result<Self, String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct RawTick {
            security_id: u64,
            ltp: f64,
            volume: u64,
            ltt: u64,
        }
        let raw_ticks: Vec<RawTick> =
            serde_json::from_str(raw).map_err(|_| "FEED_FIXTURE_PARSE".to_string())?;
        let mut cumulative = CumulativeVolume::default();
        let ticks = raw_ticks
            .into_iter()
            .map(|tick| {
                let volume = cumulative.interval(tick.volume);
                let symbol = symbol_map
                    .get(&tick.security_id.to_string())
                    .cloned()
                    .ok_or_else(|| "FEED_TICK_SYMBOL_UNKNOWN".to_string());
                Ok(FeedTick {
                    symbol: symbol?,
                    price_minor: rupees_to_paise(tick.ltp)?,
                    volume: volume?,
                    exchange_ts_ms: secs_to_ms(tick.ltt)?,
                })
            })
            .collect();
        Ok(Self {
            queue: TickQueue { ticks },
        })
    }
}

impl_market_feed!(DhanFeed);

/// Upstox recorded format: `instrumentKey` (`NSE_EQ|DEMO`,
/// map override pehle), `ltp` rupees float, `ltq` interval
/// qty, `ltt` epoch millisecond.
pub struct UpstoxFeed {
    queue: TickQueue,
}

impl UpstoxFeed {
    pub fn from_json(raw: &str, symbol_map: &HashMap<String, String>) -> Result<Self, String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct RawTick {
            instrument_key: String,
            ltp: f64,
            ltq: u64,
            ltt: u64,
        }
        let raw_ticks: Vec<RawTick> =
            serde_json::from_str(raw).map_err(|_| "FEED_FIXTURE_PARSE".to_string())?;
        let ticks = raw_ticks
            .into_iter()
            .map(|tick| {
                let symbol = match symbol_map.get(&tick.instrument_key) {
                    Some(symbol) => Ok(symbol.clone()),
                    None => match tick.instrument_key.split_once('|') {
                        Some((_, symbol)) if !symbol.is_empty() => Ok(symbol.to_string()),
                        _ => Err("FEED_TICK_SYMBOL".to_string()),
                    },
                };
                Ok(FeedTick {
                    symbol: symbol?,
                    price_minor: rupees_to_paise(tick.ltp)?,
                    volume: tick.ltq,
                    exchange_ts_ms: tick.ltt,
                })
            })
            .collect();
        Ok(Self {
            queue: TickQueue { ticks },
        })
    }
}

impl_market_feed!(UpstoxFeed);

/// FYERS recorded format: `symbol` (`NSE:DEMO-EQ`, map
/// override pehle), `ltp` rupees float, `vol_traded_today`
/// cumulative, `exch_feed_time` epoch second.
pub struct FyersFeed {
    queue: TickQueue,
}

impl FyersFeed {
    pub fn from_json(raw: &str, symbol_map: &HashMap<String, String>) -> Result<Self, String> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct RawTick {
            symbol: String,
            ltp: f64,
            vol_traded_today: u64,
            exch_feed_time: u64,
        }
        let raw_ticks: Vec<RawTick> =
            serde_json::from_str(raw).map_err(|_| "FEED_FIXTURE_PARSE".to_string())?;
        let mut cumulative = CumulativeVolume::default();
        let ticks = raw_ticks
            .into_iter()
            .map(|tick| {
                let volume = cumulative.interval(tick.vol_traded_today);
                let symbol = match symbol_map.get(&tick.symbol) {
                    Some(symbol) => Ok(symbol.clone()),
                    None => {
                        let rest = tick
                            .symbol
                            .split_once(':')
                            .map(|(_, rest)| rest)
                            .unwrap_or(&tick.symbol);
                        let symbol = rest.strip_suffix("-EQ").unwrap_or(rest);
                        if symbol.is_empty() {
                            Err("FEED_TICK_SYMBOL".to_string())
                        } else {
                            Ok(symbol.to_string())
                        }
                    }
                };
                Ok(FeedTick {
                    symbol: symbol?,
                    price_minor: rupees_to_paise(tick.ltp)?,
                    volume: volume?,
                    exchange_ts_ms: secs_to_ms(tick.exch_feed_time)?,
                })
            })
            .collect();
        Ok(Self {
            queue: TickQueue { ticks },
        })
    }
}

impl_market_feed!(FyersFeed);

/// Runtime switch ka type: config jo bhi chune, caller ko ek
/// hi `AnyFeed` milta hai — `FeedAdapter<AnyFeed>` broker
/// badalne par bhi wahi rehta hai, recompile ki baat hi nahi.
pub enum AnyFeed {
    Mock(MockFeed),
    Dhan(DhanFeed),
    Upstox(UpstoxFeed),
    Fyers(FyersFeed),
}

impl AnyFeed {
    pub fn broker(&self) -> BrokerKind {
        match self {
            Self::Mock(_) => BrokerKind::Mock,
            Self::Dhan(_) => BrokerKind::Dhan,
            Self::Upstox(_) => BrokerKind::Upstox,
            Self::Fyers(_) => BrokerKind::Fyers,
        }
    }
}

impl MarketFeed for AnyFeed {
    fn next_tick(&mut self) -> Option<Result<FeedTick, String>> {
        match self {
            Self::Mock(feed) => feed.next_tick(),
            Self::Dhan(feed) => feed.next_tick(),
            Self::Upstox(feed) => feed.next_tick(),
            Self::Fyers(feed) => feed.next_tick(),
        }
    }
}

/// Config + recorded ticks -> chuna hua adapter. Yahi woh
/// ek jagah hai jahan broker ka naam code se milta hai.
pub fn open_feed(config: &FeedConfig, recorded_json: &str) -> Result<AnyFeed, String> {
    Ok(match config.broker {
        BrokerKind::Mock => AnyFeed::Mock(MockFeed::from_json(recorded_json)?),
        BrokerKind::Dhan => AnyFeed::Dhan(DhanFeed::from_json(recorded_json, &config.symbol_map)?),
        BrokerKind::Upstox => {
            AnyFeed::Upstox(UpstoxFeed::from_json(recorded_json, &config.symbol_map)?)
        }
        BrokerKind::Fyers => {
            AnyFeed::Fyers(FyersFeed::from_json(recorded_json, &config.symbol_map)?)
        }
    })
}

/// Signal banane ke liye history ki hadd. Window se purana tick
/// bhool jaata hai; momentum lookback se kam history par Signal
/// fabricate nahi hota (`FEED_INSUFFICIENT_HISTORY`).
pub const FEED_WINDOW_TICKS: usize = 16;
pub const FEED_MIN_HISTORY_TICKS: usize = 4;
pub const FEED_MOMENTUM_LOOKBACK_TICKS: usize = 3;
/// Tick itna purana chalega — strategy ke signal-age niyam se
/// bandha hai, taaki adapter stale Signal bana hi na sake.
pub const FEED_MAX_TICK_AGE_MS: u64 = MAX_SIGNAL_AGE_SECS * 1_000;

/// Tick history -> Signal. Formulae saaf aur integer-only hain:
/// momentum_bps price ka badlaav `FEED_MOMENTUM_LOOKBACK_TICKS`
/// pehle wale tick se bps mein hai; trend_bps badlaav window ke
/// sabse purane tick se hai; volatility_bps window ka (max-min)
/// range / aakhri price hai; volume_ratio_bps aakhri volume /
/// window ka average volume hai (10_000 = average ke barabar).
/// Ye prefed naap hain, koi daava nahi ki ye achhe signal hain.
pub struct SignalBuilder {
    history: HashMap<String, VecDeque<FeedTick>>,
}

impl Default for SignalBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl SignalBuilder {
    pub fn new() -> Self {
        Self {
            history: HashMap::new(),
        }
    }

    pub fn history_len(&self, symbol: &str) -> usize {
        self.history.get(symbol).map(|h| h.len()).unwrap_or(0)
    }

    /// Ek tick lo, Signal do. Reject hua tick history mein nahi
    /// jaata. `FEED_INSUFFICIENT_HISTORY` alag hai: tick record
    /// ho gaya, bas Signal banane layak history abhi nahi hai —
    /// caller agla tick deta rahe.
    pub fn on_tick(&mut self, tick: FeedTick, now_ms: u64) -> Result<Signal, String> {
        validate_tick(&tick, now_ms)?;
        if let Some(last) = self.history.get(&tick.symbol).and_then(|h| h.back()) {
            if tick.exchange_ts_ms <= last.exchange_ts_ms {
                return Err("FEED_TICK_OUT_OF_ORDER".into());
            }
        }
        let history = self.history.entry(tick.symbol.clone()).or_default();
        history.push_back(tick);
        while history.len() > FEED_WINDOW_TICKS {
            history.pop_front();
        }
        if history.len() < FEED_MIN_HISTORY_TICKS {
            return Err("FEED_INSUFFICIENT_HISTORY".into());
        }
        Ok(signal_from_history(history))
    }
}

fn validate_tick(tick: &FeedTick, now_ms: u64) -> Result<(), String> {
    // Symbol plan wale format mein hi: bade akshar/ank, max 20.
    // Chhota akshar ya ajib nishan matlab mapping galat hai —
    // chupke se theek karne ke bajaye reject.
    if tick.symbol.is_empty()
        || tick.symbol.len() > 20
        || !tick
            .symbol
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Err("FEED_TICK_SYMBOL".into());
    }
    if tick.price_minor == 0 {
        return Err("FEED_TICK_PRICE".into());
    }
    if tick.exchange_ts_ms == 0 {
        return Err("FEED_TICK_TIME".into());
    }
    if tick.exchange_ts_ms > now_ms {
        return Err("FEED_TICK_FUTURE".into());
    }
    if now_ms - tick.exchange_ts_ms > FEED_MAX_TICK_AGE_MS {
        return Err("FEED_TICK_STALE".into());
    }
    Ok(())
}

fn change_bps(last: u64, base: u64) -> i64 {
    // i128 andar: bade price par bhi overflow lapet nahi sakta.
    let bps = (last as i128 - base as i128) * 10_000 / base.max(1) as i128;
    bps.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

fn signal_from_history(history: &VecDeque<FeedTick>) -> Signal {
    let last = history.back().expect("history non-empty");
    let momentum_base = &history[history.len() - 1 - FEED_MOMENTUM_LOOKBACK_TICKS];
    let trend_base = history.front().expect("history non-empty");
    let max_price = history.iter().map(|t| t.price_minor).max().unwrap_or(0);
    let min_price = history.iter().map(|t| t.price_minor).min().unwrap_or(0);
    let volatility_bps = ((max_price - min_price) as u128 * 10_000 / last.price_minor as u128)
        .min(u64::MAX as u128) as u64;
    let avg_volume = history.iter().map(|t| t.volume as u128).sum::<u128>() / history.len() as u128;
    let volume_ratio_bps = (last.volume as u128 * 10_000)
        .checked_div(avg_volume)
        .map(|ratio| ratio.min(u64::MAX as u128) as u64)
        .unwrap_or(0);
    Signal {
        symbol: last.symbol.clone(),
        reference_price_minor: last.price_minor,
        momentum_bps: change_bps(last.price_minor, momentum_base.price_minor),
        trend_bps: change_bps(last.price_minor, trend_base.price_minor),
        volatility_bps,
        volume_ratio_bps,
        // Signal ki ghadi second mein hai; millisecond ki bareeki
        // yahin rukti hai. Isliye strategy ka "agla tick" strictly
        // baad ke second wala tick hai — minute-candle backtest
        // ke liye theek, sub-second feed ke liye seema saaf hai.
        observed_at: last.exchange_ts_ms / 1_000,
    }
}

/// Feed + builder joda hua: caller sirf `next_signal(now_ms)`
/// bulata hai. Asli Dhan feed judne par sirf `F` badlega.
pub struct FeedAdapter<F: MarketFeed> {
    feed: F,
    builder: SignalBuilder,
}

impl<F: MarketFeed> FeedAdapter<F> {
    pub fn new(feed: F) -> Self {
        Self {
            feed,
            builder: SignalBuilder::new(),
        }
    }

    pub fn next_signal(&mut self, now_ms: u64) -> Option<Result<Signal, String>> {
        let tick = match self.feed.next_tick()? {
            Ok(tick) => tick,
            Err(code) => return Some(Err(code)),
        };
        Some(self.builder.on_tick(tick, now_ms))
    }

    pub fn history_len(&self, symbol: &str) -> usize {
        self.builder.history_len(symbol)
    }
}

/// Demo ke wahi paanch ticks, har broker ke recorded format
/// mein — switch badlo, Signal/decision/fill number wahi
/// aana chahiye. Saath mein us broker ka default demo config
/// (Dhan ke liye securityId map).
fn demo_recorded(kind: BrokerKind) -> (&'static str, FeedConfig) {
    let mut config = FeedConfig::new(kind);
    let raw = match kind {
        BrokerKind::Mock => {
            r#"[
        {"symbol":"DEMO","priceMinor":1000,"volume":100,"exchangeTsMs":1000000},
        {"symbol":"DEMO","priceMinor":1010,"volume":100,"exchangeTsMs":1001000},
        {"symbol":"DEMO","priceMinor":1020,"volume":100,"exchangeTsMs":1002000},
        {"symbol":"DEMO","priceMinor":1030,"volume":300,"exchangeTsMs":1003000},
        {"symbol":"DEMO","priceMinor":1025,"volume":100,"exchangeTsMs":1004000}
    ]"#
        }
        BrokerKind::Dhan => {
            config.symbol_map.insert("1333".into(), "DEMO".into());
            r#"[
        {"securityId":1333,"ltp":10.00,"volume":100,"ltt":1000},
        {"securityId":1333,"ltp":10.10,"volume":200,"ltt":1001},
        {"securityId":1333,"ltp":10.20,"volume":300,"ltt":1002},
        {"securityId":1333,"ltp":10.30,"volume":600,"ltt":1003},
        {"securityId":1333,"ltp":10.25,"volume":700,"ltt":1004}
    ]"#
        }
        BrokerKind::Upstox => {
            r#"[
        {"instrumentKey":"NSE_EQ|DEMO","ltp":10.00,"ltq":100,"ltt":1000000},
        {"instrumentKey":"NSE_EQ|DEMO","ltp":10.10,"ltq":100,"ltt":1001000},
        {"instrumentKey":"NSE_EQ|DEMO","ltp":10.20,"ltq":100,"ltt":1002000},
        {"instrumentKey":"NSE_EQ|DEMO","ltp":10.30,"ltq":300,"ltt":1003000},
        {"instrumentKey":"NSE_EQ|DEMO","ltp":10.25,"ltq":100,"ltt":1004000}
    ]"#
        }
        BrokerKind::Fyers => {
            r#"[
        {"symbol":"NSE:DEMO-EQ","ltp":10.00,"vol_traded_today":100,"exch_feed_time":1000},
        {"symbol":"NSE:DEMO-EQ","ltp":10.10,"vol_traded_today":200,"exch_feed_time":1001},
        {"symbol":"NSE:DEMO-EQ","ltp":10.20,"vol_traded_today":300,"exch_feed_time":1002},
        {"symbol":"NSE:DEMO-EQ","ltp":10.30,"vol_traded_today":600,"exch_feed_time":1003},
        {"symbol":"NSE:DEMO-EQ","ltp":10.25,"vol_traded_today":700,"exch_feed_time":1004}
    ]"#
        }
    };
    (raw, config)
}

/// `nexus trade feed ...` ka CLI hissa feed module ke andar
/// hai taaki main.rs mein sirf ek line lage:
/// `demo [--broker mock|dhan|upstox|fyers | --config <json>]`
/// ya `brokers` (list). Switch runtime par hai — binary wahi.
pub fn run_feed_cli(args: &[String]) -> std::process::ExitCode {
    const USAGE: &str =
        "usage: nexus trade feed demo [--broker mock|dhan|upstox|fyers | --config <json>] | brokers";
    match args.first().map(String::as_str) {
        Some("brokers") if args.len() == 1 => {
            println!(
                "{}",
                serde_json::json!({
                    "brokers": BrokerKind::ALL.map(|kind| kind.as_str()),
                    "switch": "nexus trade feed demo --broker <name> | --config '{\"broker\":\"<name>\",\"symbolMap\":{}}'",
                    "realBrokerFeed": false,
                })
            );
            std::process::ExitCode::SUCCESS
        }
        Some("demo") => {
            let mut config = FeedConfig::new(BrokerKind::Mock);
            let mut rest = &args[1..];
            while !rest.is_empty() {
                let parsed = match (rest[0].as_str(), rest.get(1)) {
                    ("--broker", Some(name)) => BrokerKind::parse(name).map(FeedConfig::new),
                    ("--config", Some(raw)) => FeedConfig::from_json(raw),
                    _ => {
                        eprintln!("{USAGE}");
                        return std::process::ExitCode::from(2);
                    }
                };
                match parsed {
                    Ok(next) => config = next,
                    Err(code) => {
                        eprintln!("{code}");
                        return std::process::ExitCode::from(2);
                    }
                }
                rest = &rest[2..];
            }
            // Demo ticks ke liye default symbol map; user ne
            // apna map diya hai toh wahi chalega.
            if config.symbol_map.is_empty() {
                config.symbol_map = demo_recorded(config.broker).1.symbol_map;
            }
            run_feed_demo_config(&config)
        }
        _ => {
            eprintln!("{USAGE}");
            std::process::ExitCode::from(2)
        }
    }
}

/// CLI demo: recorded ticks -> adapter Signal -> strategy
/// decision queue -> agla tick fill. Asli broker feed/account
/// bilkul nahi; ye seam ka runnable saboot hai.
fn run_feed_demo_config(config: &FeedConfig) -> std::process::ExitCode {
    use crate::strategy::{StrategySession, TradePlan};
    let (fixture, _) = demo_recorded(config.broker);
    let feed = match open_feed(config, fixture) {
        Ok(feed) => feed,
        Err(code) => {
            eprintln!("{code}");
            return std::process::ExitCode::from(2);
        }
    };
    let mut adapter = FeedAdapter::new(feed);
    let plan = match TradePlan::new(config.broker, 100_000, 10_000, vec!["DEMO".into()], 2_000) {
        Ok(plan) => plan,
        Err(code) => {
            eprintln!("{code}");
            return std::process::ExitCode::from(2);
        }
    };
    let mut session = match StrategySession::new(plan.clone()) {
        Ok(session) => session,
        Err(code) => {
            eprintln!("{code}");
            return std::process::ExitCode::from(2);
        }
    };
    if let Err(code) = session.approve(&plan.plan_id(), 999) {
        eprintln!("{code}");
        return std::process::ExitCode::from(2);
    }
    let mut warmup_rejections = 0u64;
    let mut signal = None;
    for i in 0..4 {
        match adapter.next_signal(1_000_000 + i * 1_000) {
            Some(Ok(s)) => signal = Some(s),
            Some(Err(_)) => warmup_rejections += 1,
            None => break,
        }
    }
    let Some(signal) = signal else {
        eprintln!("FEED_INSUFFICIENT_HISTORY");
        return std::process::ExitCode::from(2);
    };
    let raw = format!(
        "{{\"workflow\":\"momentum\",\"symbol\":\"DEMO\",\"confidenceBps\":8000,\"signalObservedAt\":{}}}",
        signal.observed_at
    );
    let outcome = match session.trigger(&raw, &signal, signal.observed_at + 1) {
        Ok(outcome) => outcome,
        Err(code) => {
            eprintln!("{code}");
            return std::process::ExitCode::from(2);
        }
    };
    let pending_after_decision = session.pending_count();
    let next_signal = match adapter.next_signal(1_004_000) {
        Some(Ok(s)) => s,
        _ => {
            eprintln!("FEED_TICK_MISSING");
            return std::process::ExitCode::from(2);
        }
    };
    let settled = session
        .advance_tick(&next_signal, next_signal.observed_at + 1)
        .ok()
        .flatten();
    println!(
        "{}",
        serde_json::json!({
            "mode": "PAPER", "realMoney": false,
            "broker": config.broker.as_str(),
            "feed": format!("{}-recorded-fixture", config.broker.as_str()),
            "realBrokerFeed": false, "realDhanFeed": false,
            "warmupRejections": warmup_rejections,
            "historyLen": adapter.history_len("DEMO"),
            "signal": signal,
            "decision": outcome.decision,
            "queued": outcome.queued,
            "pendingAfterDecision": pending_after_decision,
            "nextTickSignal": next_signal,
            "settledOnNextTick": settled,
            "pendingAfterFill": session.pending_count(),
            "accountCashMinor": session.account().cash_minor,
            "equityMinor": session.equity_minor(),
            "journalKinds": session.journal_kinds(),
        })
    );
    std::process::ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strategy::{Action, StrategySession, TradePlan};

    fn tick(price_minor: u64, volume: u64, exchange_ts_ms: u64) -> FeedTick {
        FeedTick {
            symbol: "DEMO".into(),
            price_minor,
            volume,
            exchange_ts_ms,
        }
    }

    fn rising_ticks() -> Vec<FeedTick> {
        vec![
            tick(1_000, 100, 1_000_000),
            tick(1_010, 100, 1_001_000),
            tick(1_020, 100, 1_002_000),
            tick(1_030, 300, 1_003_000),
        ]
    }

    #[test]
    fn adapter_builds_signal_with_hand_computed_fields() {
        let mut adapter = FeedAdapter::new(MockFeed::new(rising_ticks()));
        // Pehle 3 tick warmup: Signal fabricate nahi hota.
        for now_ms in [1_000_000, 1_001_000, 1_002_000] {
            assert_eq!(
                adapter.next_signal(now_ms).unwrap().unwrap_err(),
                "FEED_INSUFFICIENT_HISTORY"
            );
        }
        let signal = adapter.next_signal(1_003_000).unwrap().unwrap();
        assert_eq!(signal.symbol, "DEMO");
        assert_eq!(signal.reference_price_minor, 1_030);
        // momentum/trend: (1030-1000)*10000/1000 = 300
        assert_eq!(signal.momentum_bps, 300);
        assert_eq!(signal.trend_bps, 300);
        // volatility: (1030-1000)*10000/1030 = 291 (floor)
        assert_eq!(signal.volatility_bps, 291);
        // volume ratio: avg 150, aakhri 300 -> 20000
        assert_eq!(signal.volume_ratio_bps, 20_000);
        assert_eq!(signal.observed_at, 1_003);
        assert!(adapter.next_signal(1_004_000).is_none());
    }

    #[test]
    fn adapter_is_deterministic_for_same_fixture() {
        let collect = || {
            let mut adapter = FeedAdapter::new(MockFeed::new(rising_ticks()));
            (0..4)
                .map(|i| adapter.next_signal(1_000_000 + i * 1_000).unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(collect(), collect());
    }

    #[test]
    fn bad_ticks_reject_fail_closed_and_do_not_pollute_history() {
        let mut builder = SignalBuilder::new();
        // Galat symbol / zero price / missing time.
        let mut bad = tick(1_000, 100, 1_000_000);
        bad.symbol = "demo".into();
        assert_eq!(
            builder.on_tick(bad, 1_000_000).unwrap_err(),
            "FEED_TICK_SYMBOL"
        );
        assert_eq!(
            builder
                .on_tick(tick(0, 100, 1_000_000), 1_000_000)
                .unwrap_err(),
            "FEED_TICK_PRICE"
        );
        assert_eq!(
            builder.on_tick(tick(1_000, 100, 0), 1_000_000).unwrap_err(),
            "FEED_TICK_TIME"
        );
        // Future tick reject; uska bada timestamp history mein
        // gaya hota toh agla sahi tick out-of-order ho jaata.
        assert_eq!(
            builder
                .on_tick(tick(1_000, 100, 2_000_000), 1_000_000)
                .unwrap_err(),
            "FEED_TICK_FUTURE"
        );
        // Purana tick (age > 5s) reject.
        assert_eq!(
            builder
                .on_tick(tick(1_000, 100, 1_000_000), 1_006_000)
                .unwrap_err(),
            "FEED_TICK_STALE"
        );
        assert_eq!(builder.history_len("DEMO"), 0);
        // Sahi tick ab bhi chalta hai; duplicate/out-of-order nahi.
        assert_eq!(
            builder
                .on_tick(tick(1_000, 100, 1_000_000), 1_000_000)
                .unwrap_err(),
            "FEED_INSUFFICIENT_HISTORY"
        );
        assert_eq!(
            builder
                .on_tick(tick(1_001, 100, 1_000_000), 1_000_000)
                .unwrap_err(),
            "FEED_TICK_OUT_OF_ORDER"
        );
        assert_eq!(
            builder
                .on_tick(tick(1_001, 100, 999_000), 1_000_000)
                .unwrap_err(),
            "FEED_TICK_OUT_OF_ORDER"
        );
        assert_eq!(builder.history_len("DEMO"), 1);
    }

    #[test]
    fn fixture_json_loads_and_unknown_fields_reject() {
        let raw = r#"[{"symbol":"DEMO","priceMinor":1000,"volume":100,"exchangeTsMs":1000000}]"#;
        let mut feed = MockFeed::from_json(raw).unwrap();
        assert_eq!(
            feed.next_tick().unwrap().unwrap(),
            tick(1_000, 100, 1_000_000)
        );
        assert!(feed.next_tick().is_none());
        let bad = r#"[{"symbol":"DEMO","priceMinor":1000,"volume":100,"exchangeTsMs":1000000,"token":"x"}]"#;
        assert_eq!(
            MockFeed::from_json(bad).err().as_deref(),
            Some("FEED_FIXTURE_PARSE")
        );
        assert!(MockFeed::from_json("not json").is_err());
    }

    #[test]
    fn feed_signal_drives_session_and_fill_waits_for_next_tick() {
        // Seam ka saboot: mock feed -> Signal -> decision queue ->
        // agla feed tick fill. Engine/book ko feed ka pata nahi.
        let mut ticks = rising_ticks();
        ticks.push(tick(1_025, 100, 1_004_000));
        let mut adapter = FeedAdapter::new(MockFeed::new(ticks));
        let plan = TradePlan::new(
            BrokerKind::Mock,
            100_000,
            10_000,
            vec!["DEMO".into()],
            2_000,
        )
        .unwrap();
        let mut session = StrategySession::new(plan.clone()).unwrap();
        session.approve(&plan.plan_id(), 999).unwrap();
        let mut signal = None;
        for i in 0..4 {
            if let Ok(s) = adapter.next_signal(1_000_000 + i * 1_000).unwrap() {
                signal = Some(s);
            }
        }
        let signal = signal.expect("warmup ke baad signal");
        let raw = format!(
            "{{\"workflow\":\"momentum\",\"symbol\":\"DEMO\",\"confidenceBps\":8000,\"signalObservedAt\":{}}}",
            signal.observed_at
        );
        let out = session
            .trigger(&raw, &signal, signal.observed_at + 1)
            .unwrap();
        assert_eq!(out.decision.action, Action::Buy);
        assert!(out.queued);
        assert_eq!(session.account().cash_minor, 100_000);
        // Agla tick 1025: qty 33 (35000/1030), fill 1025 par,
        // cash 100_000 - 33*1025 = 66_175.
        let next_signal = adapter.next_signal(1_004_000).unwrap().unwrap();
        let settled = session
            .advance_tick(&next_signal, next_signal.observed_at + 1)
            .unwrap()
            .unwrap();
        assert_eq!(
            settled.receipt.as_ref().unwrap().fill_price_minor,
            Some(1_025)
        );
        assert_eq!(session.account().cash_minor, 66_175);
        assert_eq!(session.account().positions[0].qty, 33);
    }

    fn collect_ticks(config: &FeedConfig, raw: &str) -> Vec<Result<FeedTick, String>> {
        let mut feed = open_feed(config, raw).unwrap();
        assert_eq!(feed.broker(), config.broker);
        let mut ticks = Vec::new();
        while let Some(tick) = feed.next_tick() {
            ticks.push(tick);
        }
        ticks
    }

    #[test]
    fn broker_kind_parses_case_insensitively_and_rejects_unknown() {
        assert_eq!(BrokerKind::parse("mock").unwrap(), BrokerKind::Mock);
        assert_eq!(BrokerKind::parse("DHAN").unwrap(), BrokerKind::Dhan);
        assert_eq!(BrokerKind::parse(" Upstox ").unwrap(), BrokerKind::Upstox);
        assert_eq!(BrokerKind::parse("fyers").unwrap(), BrokerKind::Fyers);
        assert_eq!(
            BrokerKind::parse("zerodha").unwrap_err(),
            "FEED_BROKER_UNKNOWN"
        );
        assert_eq!(
            BrokerKind::ALL.map(|kind| kind.as_str()),
            ["mock", "dhan", "upstox", "fyers"]
        );
    }

    #[test]
    fn feed_config_json_switches_broker_and_rejects_credentials() {
        let config =
            FeedConfig::from_json(r#"{"broker":"dhan","symbolMap":{"1333":"DEMO"}}"#).unwrap();
        assert_eq!(config.broker, BrokerKind::Dhan);
        assert_eq!(
            config.symbol_map.get("1333").map(String::as_str),
            Some("DEMO")
        );
        // symbolMap optional hai; broker hi switch hai.
        let config = FeedConfig::from_json(r#"{"broker":"upstox"}"#).unwrap();
        assert_eq!(config.broker, BrokerKind::Upstox);
        assert!(config.symbol_map.is_empty());
        // Credential config mein ghus hi nahi sakta: unknown field
        // = poora config reject, chupke se ignore nahi.
        assert_eq!(
            FeedConfig::from_json(r#"{"broker":"dhan","accessToken":"x"}"#).unwrap_err(),
            "FEED_CONFIG_PARSE"
        );
        assert_eq!(
            FeedConfig::from_json(r#"{"broker":"zerodha"}"#).unwrap_err(),
            "FEED_BROKER_UNKNOWN"
        );
        assert_eq!(
            FeedConfig::from_json("not json").unwrap_err(),
            "FEED_CONFIG_PARSE"
        );
    }

    #[test]
    fn broker_tick_differences_stay_inside_adapters() {
        // Wahi do ticks, chaar recorded format: symbol shape,
        // rupees-float vs paise, second vs millisecond timestamp,
        // cumulative vs interval volume — farak adapter ke andar,
        // bahar ek hi FeedTick.
        let expected = vec![
            Ok(tick(1_000, 100, 1_000_000)),
            Ok(tick(1_035, 350, 1_001_000)),
        ];
        let mock = collect_ticks(
            &FeedConfig::new(BrokerKind::Mock),
            r#"[{"symbol":"DEMO","priceMinor":1000,"volume":100,"exchangeTsMs":1000000},
                {"symbol":"DEMO","priceMinor":1035,"volume":350,"exchangeTsMs":1001000}]"#,
        );
        assert_eq!(mock, expected);
        let mut dhan_config = FeedConfig::new(BrokerKind::Dhan);
        dhan_config.symbol_map.insert("1333".into(), "DEMO".into());
        let dhan = collect_ticks(
            &dhan_config,
            r#"[{"securityId":1333,"ltp":10.00,"volume":100,"ltt":1000},
                {"securityId":1333,"ltp":10.35,"volume":450,"ltt":1001}]"#,
        );
        assert_eq!(dhan, expected);
        let upstox = collect_ticks(
            &FeedConfig::new(BrokerKind::Upstox),
            r#"[{"instrumentKey":"NSE_EQ|DEMO","ltp":10.00,"ltq":100,"ltt":1000000},
                {"instrumentKey":"NSE_EQ|DEMO","ltp":10.35,"ltq":350,"ltt":1001000}]"#,
        );
        assert_eq!(upstox, expected);
        let fyers = collect_ticks(
            &FeedConfig::new(BrokerKind::Fyers),
            r#"[{"symbol":"NSE:DEMO-EQ","ltp":10.00,"vol_traded_today":100,"exch_feed_time":1000},
                {"symbol":"NSE:DEMO-EQ","ltp":10.35,"vol_traded_today":450,"exch_feed_time":1001}]"#,
        );
        assert_eq!(fyers, expected);
    }

    #[test]
    fn every_broker_yields_identical_signal_through_same_adapter_type() {
        // Runtime switch ka saboot: config badla, type wahi
        // FeedAdapter<AnyFeed>, Signal byte-for-byte wahi.
        let mut per_broker = Vec::new();
        for kind in BrokerKind::ALL {
            let (raw, config) = demo_recorded(kind);
            let mut adapter = FeedAdapter::new(open_feed(&config, raw).unwrap());
            let signals = (0..5)
                .map(|i| adapter.next_signal(1_000_000 + i * 1_000).unwrap())
                .collect::<Vec<_>>();
            per_broker.push(signals);
        }
        for signals in &per_broker[1..] {
            assert_eq!(signals, &per_broker[0]);
        }
        let last = per_broker[0][4].as_ref().unwrap();
        assert_eq!(last.reference_price_minor, 1_025);
        // momentum: (1025-1010)*10000/1010 = 148; trend: 250;
        // volatility: 30*10000/1025 = 292; volume avg 140,
        // aakhri 100 -> 7142.
        assert_eq!(last.momentum_bps, 148);
        assert_eq!(last.trend_bps, 250);
        assert_eq!(last.volatility_bps, 292);
        assert_eq!(last.volume_ratio_bps, 7_142);
        assert_eq!(last.observed_at, 1_004);
    }

    #[test]
    fn bad_broker_ticks_reject_per_tick_and_stream_continues() {
        // Dhan: map mein nahi securityId reject, agla tick chalta
        // hai; cumulative baseline reject hue tick se bhi aage
        // badha, isliye interval 200-100=100.
        let mut dhan_config = FeedConfig::new(BrokerKind::Dhan);
        dhan_config.symbol_map.insert("1333".into(), "DEMO".into());
        let ticks = collect_ticks(
            &dhan_config,
            r#"[{"securityId":999,"ltp":10.00,"volume":100,"ltt":1000},
                {"securityId":1333,"ltp":10.10,"volume":200,"ltt":1001}]"#,
        );
        assert_eq!(ticks[0], Err("FEED_TICK_SYMBOL_UNKNOWN".into()));
        assert_eq!(ticks[1], Ok(tick(1_010, 100, 1_001_000)));
        // Cumulative volume ghata (din reset / recording jod):
        // tick reject, baseline reset, agla diff naye se.
        let ticks = collect_ticks(
            &dhan_config,
            r#"[{"securityId":1333,"ltp":10.00,"volume":500,"ltt":1000},
                {"securityId":1333,"ltp":10.10,"volume":200,"ltt":1001},
                {"securityId":1333,"ltp":10.20,"volume":260,"ltt":1002}]"#,
        );
        assert_eq!(ticks[0], Ok(tick(1_000, 500, 1_000_000)));
        assert_eq!(ticks[1], Err("FEED_TICK_VOLUME_RESET".into()));
        assert_eq!(ticks[2], Ok(tick(1_020, 60, 1_002_000)));
        // FYERS: sub-paise price (10.305) chupke se round nahi
        // hota, reject hota hai; agla sahi tick chalta hai.
        let ticks = collect_ticks(
            &FeedConfig::new(BrokerKind::Fyers),
            r#"[{"symbol":"NSE:DEMO-EQ","ltp":10.305,"vol_traded_today":100,"exch_feed_time":1000},
                {"symbol":"NSE:DEMO-EQ","ltp":10.31,"vol_traded_today":200,"exch_feed_time":1001}]"#,
        );
        assert_eq!(ticks[0], Err("FEED_TICK_PRICE".into()));
        assert_eq!(ticks[1], Ok(tick(1_031, 100, 1_001_000)));
        // Upstox: pipe bina instrumentKey se symbol guess nahi.
        let ticks = collect_ticks(
            &FeedConfig::new(BrokerKind::Upstox),
            r#"[{"instrumentKey":"DEMO","ltp":10.00,"ltq":100,"ltt":1000000},
                {"instrumentKey":"NSE_EQ|DEMO","ltp":10.10,"ltq":100,"ltt":1001000}]"#,
        );
        assert_eq!(ticks[0], Err("FEED_TICK_SYMBOL".into()));
        assert_eq!(ticks[1], Ok(tick(1_010, 100, 1_001_000)));
    }

    #[test]
    fn broker_fixture_unknown_fields_reject_whole_fixture() {
        // Recorded tick mein token/extra field = poora fixture
        // reject, har broker par.
        let cases = [
            (
                BrokerKind::Dhan,
                r#"[{"securityId":1333,"ltp":10.0,"volume":1,"ltt":1000,"accessToken":"x"}]"#,
            ),
            (
                BrokerKind::Upstox,
                r#"[{"instrumentKey":"NSE_EQ|DEMO","ltp":10.0,"ltq":1,"ltt":1000000,"accessToken":"x"}]"#,
            ),
            (
                BrokerKind::Fyers,
                r#"[{"symbol":"NSE:DEMO-EQ","ltp":10.0,"vol_traded_today":1,"exch_feed_time":1000,"accessToken":"x"}]"#,
            ),
        ];
        for (kind, raw) in cases {
            assert_eq!(
                open_feed(&FeedConfig::new(kind), raw).err().as_deref(),
                Some("FEED_FIXTURE_PARSE"),
                "{kind:?}"
            );
        }
    }
}
