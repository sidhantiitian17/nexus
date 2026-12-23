//! Upstox live quotes, READ ONLY: last price, quantity and time, and candles.
//!
//! Flow: instrument search and quote (tick size, lot, circuit limits), then
//! the feed address from the API, then a WebSocket in the smallest mode.
//! The token goes to one fixed API host and nowhere else. Facts and what is
//! still unconfirmed: docs/UPSTOX-LIVE.md.

#![allow(dead_code)] // wired in by the paper runner

pub mod candles;
mod proto;
#[cfg(test)]
mod tests;
mod wire;

use crate::feed::FeedTick;
use crate::tradecore::types::Instrument;
use candles::Candle;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use wire::{Net, SocketUrl, Token, WsEvent};

/// Vault id and host: `nexus secret put --id upstox-analytics --host api.upstox.com`
pub const SECRET_ID: &str = "upstox-analytics";
pub const SECRET_HOST: &str = wire::API_HOST;

/// First item after the data went bad: act on no earlier price.
pub const STALE: &str = "UPSTOX_STALE";
const FORMAT: &str = "UPSTOX_FORMAT_MISMATCH";
const SYMBOL: &str = "UPSTOX_SYMBOL";
const INSTRUMENT: &str = "UPSTOX_INSTRUMENT_DATA";

const MAX_SYMBOLS: usize = 50;
const MAX_FAULTS: usize = 64;
/// This many unreadable frames and not one good one: the layout is wrong.
const BAD_FRAMES_STOP: u64 = 20;
/// The one-time address may fail by chance; three in a row is a refusal.
const SOCKET_DENIALS_STOP: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exchange {
    Nse,
    Bse,
}

impl Exchange {
    fn name(self) -> &'static str {
        match self {
            Self::Nse => "NSE",
            Self::Bse => "BSE",
        }
    }
    fn segment(self) -> &'static str {
        match self {
            Self::Nse => "NSE_EQ",
            Self::Bse => "BSE_EQ",
        }
    }
}

/// Debug never shows the token.
#[derive(Debug)]
pub struct UpstoxConfig {
    token: Token,
    pub exchange: Exchange,
    /// Waiting ticks; raised to at least one per symbol.
    pub queue: usize,
    /// No complete frame for this long counts as a dead connection. The docs
    /// promise pings but not how often, so we also ping at half of it.
    pub idle: Duration,
    /// Limit for one whole request, or for opening the socket.
    pub timeout: Duration,
    backoff: Duration,
    #[cfg(test)]
    net: Option<Net>,
}

impl UpstoxConfig {
    pub fn new(token: String) -> Result<Self, String> {
        Ok(Self {
            token: Token::new(token)?,
            exchange: Exchange::Nse,
            queue: 1024,
            idle: Duration::from_secs(20),
            timeout: Duration::from_secs(10),
            backoff: Duration::from_millis(500),
            #[cfg(test)]
            net: None,
        })
    }

    /// Reads the token from the vault entry bound to the API host.
    pub fn from_vault(dir: &Path) -> Result<Self, String> {
        let got = crate::secret::get_for_fill(dir, SECRET_ID, SECRET_HOST);
        let outcome = got.as_ref().err().map_or("feed", String::as_str);
        crate::secret::audit(dir, SECRET_ID, SECRET_HOST, outcome);
        Self::new(got?)
    }
}

/// How far the unconfirmed message layout has been checked on real data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Unchecked,
    /// The feed's previous close equals the documented JSON quote's.
    Confirmed,
    /// They differ. It can be the day rolling over, or a wrong layout.
    Doubtful,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Health {
    pub connected: bool,
    /// Set for good; the feed will not try again.
    pub stopped: Option<String>,
    pub last_fault: Option<String>,
    pub reconnects: u64,
    pub dropped: u64,
    pub ticks: u64,
    pub bad_frames: u64,
    pub market_status: Option<String>,
    pub layout: Layout,
}

struct State {
    health: Health,
    ticks: VecDeque<FeedTick>,
    faults: VecDeque<String>,
    fresh: HashSet<String>,
    last: HashMap<String, FeedTick>,
    cap: usize,
    candles: Vec<Candle>,
    notes: VecDeque<String>,
}

impl State {
    fn new(cap: usize) -> Self {
        Self {
            health: Health {
                connected: false,
                stopped: None,
                last_fault: None,
                reconnects: 0,
                dropped: 0,
                ticks: 0,
                bad_frames: 0,
                market_status: None,
                layout: Layout::Unchecked,
            },
            ticks: VecDeque::new(),
            faults: VecDeque::new(),
            fresh: HashSet::new(),
            last: HashMap::new(),
            cap,
            candles: Vec::new(),
            notes: VecDeque::new(),
        }
    }

    fn fault(&mut self, code: &str) {
        self.health.last_fault = Some(code.to_string());
        if self.faults.back().map(String::as_str) != Some(code) {
            if self.faults.len() >= MAX_FAULTS {
                self.faults.pop_front();
            }
            self.faults.push_back(code.to_string());
        }
    }

    /// Prices from before a drop must not be acted on, so they go too.
    fn go_stale(&mut self, why: &str) {
        self.health.connected = false;
        self.fresh.clear();
        self.health.dropped += self.ticks.len() as u64;
        self.ticks.clear();
        self.fault(STALE);
        self.health.last_fault = Some(why.to_string());
    }

    fn push(&mut self, tick: FeedTick) {
        self.fresh.insert(tick.symbol.clone());
        match self.last.get(&tick.symbol) {
            // The feed repeats a tick when only the close changed, and sends
            // the current state again after a reconnect.
            Some(last) if *last == tick => return,
            Some(last) if last.exchange_ts_ms > tick.exchange_ts_ms => {
                self.health.dropped += 1;
                return;
            }
            _ => {}
        }
        self.last.insert(tick.symbol.clone(), tick.clone());
        if self.ticks.len() >= self.cap {
            self.evict(&tick.symbol);
            self.health.dropped += 1;
        }
        self.ticks.push_back(tick);
        self.health.ticks += 1;
    }

    /// Drops the oldest tick that has a newer one of the same symbol. There
    /// is always one, because the queue holds at least one per symbol.
    fn evict(&mut self, incoming: &str) {
        let mut seen = HashSet::from([incoming]);
        let mut victim = 0;
        for (i, t) in self.ticks.iter().enumerate().rev() {
            if !seen.insert(t.symbol.as_str()) {
                victim = i;
            }
        }
        self.ticks.remove(victim);
    }
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    stop: AtomicBool,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct Listed {
    key: String,
    prev_close: Option<u64>,
    instrument: Instrument,
}

struct Ctx {
    net: Net,
    token: Token,
    listed: BTreeMap<String, Listed>,
    idle: Duration,
    backoff: Duration,
    shared: Shared,
}

pub struct UpstoxLive {
    ctx: Arc<Ctx>,
    worker: Option<std::thread::JoinHandle<()>>,
}

/// How often today's candles are asked for again.
const CANDLES_EVERY: Duration = Duration::from_secs(65);

impl std::fmt::Debug for UpstoxLive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpstoxLive")
            .field("health", &self.health())
            .finish_non_exhaustive()
    }
}

impl UpstoxLive {
    /// Looks up the symbols, then starts the feed in the background. Symbols
    /// are equity trading symbols, capital letters and digits only, as the
    /// rest of Nexus expects. Any symbol that cannot be resolved is an error.
    pub fn connect(symbols: &[String], cfg: UpstoxConfig) -> Result<Self, String> {
        let plain = |s: &String| {
            (1..=20).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        };
        let unique: HashSet<_> = symbols.iter().collect();
        if symbols.is_empty()
            || symbols.len() > MAX_SYMBOLS
            || unique.len() != symbols.len()
            || !symbols.iter().all(plain)
        {
            return Err(SYMBOL.into());
        }
        #[cfg(test)]
        let net = cfg.net.ok_or("UPSTOX_TEST_WITHOUT_FAKE")?;
        #[cfg(not(test))]
        let net = Net::new(cfg.timeout)?;
        let shared = Shared {
            state: Mutex::new(State::new(cfg.queue.max(symbols.len()).min(65_536))),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
        };
        let listed = look_up(&net, &cfg.token, symbols, cfg.exchange, &shared.stop)?;
        let ctx = Arc::new(Ctx {
            net,
            token: cfg.token,
            listed,
            idle: cfg.idle,
            backoff: cfg.backoff,
            shared,
        });
        let run = ctx.clone();
        let worker = std::thread::Builder::new()
            .name("upstox-live".into())
            .spawn(move || run.run())
            .map_err(|_| "UPSTOX_THREAD")?;
        Ok(Self {
            ctx,
            worker: Some(worker),
        })
    }

    /// Next tick or fault, waiting up to `wait_ms`. None: nothing yet.
    /// After a stop, every call returns the reason.
    pub fn poll(&mut self, wait_ms: u64) -> Option<Result<FeedTick, String>> {
        let end = Instant::now() + Duration::from_millis(wait_ms.min(60_000));
        let mut st = self.ctx.shared.lock();
        loop {
            if let Some(code) = st.faults.pop_front() {
                return Some(Err(code));
            }
            if let Some(tick) = st.ticks.pop_front() {
                return Some(Ok(tick));
            }
            if let Some(code) = &st.health.stopped {
                return Some(Err(code.clone()));
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            let woken = self.ctx.shared.wake.wait_timeout(st, left);
            st = woken.unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Starts fetching price history beside the feed.
    pub fn watch_candles(&self) -> Result<(), String> {
        self.watch_candles_every(CANDLES_EVERY)
    }

    fn watch_candles_every(&self, every: Duration) -> Result<(), String> {
        let ctx = self.ctx.clone();
        std::thread::Builder::new()
            .name("upstox-candles".into())
            .spawn(move || ctx.watch_candles(every))
            .map(|_| ())
            .map_err(|_| "UPSTOX_THREAD".into())
    }

    /// Candles that are new or have changed since the last call.
    pub fn candles(&self) -> Vec<Candle> {
        std::mem::take(&mut self.ctx.shared.lock().candles)
    }

    pub fn note(&self) -> Option<String> {
        self.ctx.shared.lock().notes.pop_front()
    }

    pub fn instruments(&self) -> Vec<Instrument> {
        let all = self.ctx.listed.values();
        all.map(|l| l.instrument.clone()).collect()
    }

    pub fn health(&self) -> Health {
        self.ctx.shared.lock().health.clone()
    }

    /// True until this symbol has a price from the present connection.
    pub fn is_stale(&self, symbol: &str) -> bool {
        !self.ctx.shared.lock().fresh.contains(symbol)
    }
}

impl Drop for UpstoxLive {
    fn drop(&mut self) {
        self.ctx.shared.stop.store(true, Ordering::SeqCst);
        // A name lookup cannot be interrupted, so do not wait for ever.
        let end = Instant::now() + Duration::from_secs(2);
        if let Some(w) = self.worker.take() {
            while !w.is_finished() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(5));
            }
            if w.is_finished() {
                let _ = w.join();
            }
        }
    }
}

// ----------------------------------------------------------- instruments

/// Tick sizes are whole paise. The docs give no unit; their samples (10.0 for
/// RELIANCE, 5.0 for JOCIL) only make sense as paise.
fn whole(v: &Value, max: f64) -> Option<u64> {
    let n = v.as_f64()?;
    ((1.0..=max).contains(&n) && n.fract() == 0.0).then_some(n as u64)
}

fn look_up(
    net: &Net,
    token: &Token,
    symbols: &[String],
    exchange: Exchange,
    stop: &AtomicBool,
) -> Result<BTreeMap<String, Listed>, String> {
    let mut found = Vec::new();
    for symbol in symbols {
        let reply = net.api_get(
            wire::PATH_SEARCH,
            &[
                ("query", symbol),
                ("exchanges", exchange.name()),
                ("segments", "EQ"),
                ("records", "30"),
            ],
            token,
            stop,
        )?;
        let rows = reply["data"].as_array().ok_or("UPSTOX_REPLY_BAD")?;
        // Search matches parts of names, so take the exact one or nothing.
        let mut exact = rows.iter().filter(|r| {
            r["trading_symbol"] == json!(symbol) && r["segment"] == json!(exchange.segment())
        });
        let (Some(row), None) = (exact.next(), exact.next()) else {
            return Err(SYMBOL.into());
        };
        let key = row["instrument_key"].as_str().unwrap_or("");
        let isin = key
            .strip_prefix(exchange.segment())
            .and_then(|k| k.strip_prefix('|'));
        if !isin.is_some_and(|i| i.len() == 12 && i.bytes().all(|b| b.is_ascii_alphanumeric())) {
            return Err(INSTRUMENT.into());
        }
        let tick = whole(&row["tick_size"], 10_000.0).ok_or(INSTRUMENT)?;
        let lot = whole(&row["lot_size"], 1e9).ok_or(INSTRUMENT)?;
        found.push((symbol.clone(), key.to_string(), tick, lot));
    }
    let keys: Vec<&str> = found.iter().map(|f| f.1.as_str()).collect();
    let quotes = quotes(net, token, &keys, stop)?;
    let mut listed = BTreeMap::new();
    for (symbol, key, tick_paise, lot) in found {
        let quote = quotes.get(&key).ok_or(INSTRUMENT)?;
        let rupees = |name: &str| quote[name].as_f64().and_then(|p| proto::paise(p).ok());
        let prev_close = rupees("prev_close_price");
        let band = (rupees("lower_circuit_limit"), rupees("upper_circuit_limit"));
        let (lower, upper) = match (band, prev_close) {
            ((Some(l), Some(u)), _) if l < u => (l, u),
            // No limits in the reply: assume a 2% band around the close,
            // tighter than a normal one, so it can only refuse too much.
            (_, Some(c)) => (c - c / 50, c + c / 50),
            _ => return Err(INSTRUMENT.into()),
        };
        let instrument = Instrument {
            symbol: symbol.clone(),
            tick_paise,
            lot,
            lower_circuit_paise: lower,
            upper_circuit_paise: upper,
        };
        listed.insert(
            symbol,
            Listed {
                key,
                prev_close,
                instrument,
            },
        );
    }
    Ok(listed)
}

/// Documented JSON quotes by instrument key.
fn quotes(
    net: &Net,
    token: &Token,
    keys: &[&str],
    stop: &AtomicBool,
) -> Result<HashMap<String, Value>, String> {
    let query = [("instrument_key", keys.join(","))];
    let query = query.each_ref().map(|(k, v)| (*k, v.as_str()));
    let mut reply = net.api_get(wire::PATH_QUOTES, &query, token, stop)?;
    let Value::Object(rows) = reply["data"].take() else {
        return Err("UPSTOX_REPLY_BAD".into());
    };
    // Rows are named by symbol; the key we asked for is inside.
    let named = |v: Value| Some((v["instrument_token"].as_str()?.to_string(), v));
    Ok(rows.into_iter().filter_map(|(_, v)| named(v)).collect())
}

// ------------------------------------------------------------------ feed

/// Trying again cannot help with these, and would hammer the server.
fn is_final(code: &str) -> bool {
    [
        wire::TOKEN_REFUSED,
        wire::REDIRECT_REFUSED,
        wire::SOCKET_REFUSED,
        FORMAT,
    ]
    .contains(&code)
}

/// 1x, 2x, 4x .. capped at 60x, plus up to half as much again. The spread
/// comes from a counter, so it needs no clock and no random source.
fn backoff(base: Duration, failures: u32, counter: u64) -> Duration {
    let wait = base * (1u32 << failures.saturating_sub(1).min(6)).min(60);
    let mut x = counter.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let half = (wait.as_millis() as u64 / 2).max(1);
    wait + Duration::from_millis((x ^ (x >> 27)) % half)
}

impl Ctx {
    fn stopped(&self) -> bool {
        self.shared.stop.load(Ordering::SeqCst)
    }

    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        let out = f(&mut self.shared.lock());
        self.shared.wake.notify_all();
        out
    }

    fn run(&self) {
        let (mut failures, mut denials) = (0u32, 0u32);
        let mut counter = 0u64;
        loop {
            let started = Instant::now();
            let mut why = match self.session() {
                Ok(()) => return,
                Err(why) => why,
            };
            if self.stopped() {
                return;
            }
            denials = if why == wire::SOCKET_DENIED {
                denials + 1
            } else {
                0
            };
            if denials >= SOCKET_DENIALS_STOP {
                why = wire::TOKEN_REFUSED.into();
            }
            let stop = is_final(&why);
            self.with(|st| {
                st.go_stale(&why);
                if stop {
                    st.health.stopped = Some(why.clone());
                } else {
                    st.health.reconnects += 1;
                }
            });
            if stop {
                return;
            }
            // Only a connection that lasted clears the count, so one that
            // opens and drops at once still slows down.
            if started.elapsed() >= Duration::from_secs(60) {
                failures = 0;
            }
            failures = failures.saturating_add(1);
            let mut wait = backoff(self.backoff, failures, counter);
            if why == wire::RATE_LIMITED {
                wait = wait.max(self.backoff * 120);
            }
            counter += 1;
            let end = Instant::now() + wait;
            while !self.stopped() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    /// One connection from start to end. Ok only when asked to stop.
    fn session(&self) -> Result<(), String> {
        let stop = &self.shared.stop;
        let reply = self
            .net
            .api_get(wire::PATH_AUTHORIZE, &[], &self.token, stop)?;
        let raw = reply["data"]["authorized_redirect_uri"]
            .as_str()
            .ok_or("UPSTOX_REPLY_BAD")?;
        let url = SocketUrl::check(raw, &self.token)?;
        let mut ws = self.net.ws_open(&url, stop)?;
        let guid = wire::base64(&wire::random_bytes::<12>()?);
        let keys: Vec<&str> = self.listed.values().map(|l| l.key.as_str()).collect();
        let sub = json!({
            "guid": guid,
            "method": "sub",
            "data": {"mode": "ltpc", "instrumentKeys": keys},
        });
        // The docs ask for a binary frame here, not text.
        ws.send(0x2, sub.to_string().as_bytes())?;
        self.with(|st| st.health.connected = true);
        let (mut heard, mut pinged) = (Instant::now(), false);
        loop {
            if self.stopped() {
                let _ = ws.send(0x8, &[]);
                return Ok(());
            }
            match ws.next()? {
                WsEvent::Quiet => {
                    if heard.elapsed() >= self.idle {
                        return Err("UPSTOX_STALLED".into());
                    }
                    if !pinged && heard.elapsed() >= self.idle / 2 {
                        ws.send(0x9, b"nexus")?;
                        pinged = true;
                    }
                    continue;
                }
                WsEvent::Alive => {}
                WsEvent::Binary(data) => self.accept(&data)?,
            }
            (heard, pinged) = (Instant::now(), false);
        }
    }

    fn accept(&self, data: &[u8]) -> Result<(), String> {
        let decoded = proto::decode(data);
        self.with(|st| {
            let decoded = match decoded {
                Ok(d) => d,
                Err(code) => {
                    st.health.bad_frames += 1;
                    st.fault(&code);
                    let hopeless = st.health.ticks == 0 && st.health.bad_frames >= BAD_FRAMES_STOP;
                    return if hopeless {
                        Err(FORMAT.to_string())
                    } else {
                        Ok(())
                    };
                }
            };
            for (key, quote) in decoded.quotes {
                let Some((symbol, listed)) = self.listed.iter().find(|(_, l)| l.key == key) else {
                    continue;
                };
                match quote {
                    Ok(q) => {
                        if st.health.layout != Layout::Confirmed && q.close_paise.is_some() {
                            // The price alone could not tell two swapped
                            // fields apart, so it must differ from the close.
                            let same = q.close_paise == listed.prev_close;
                            if !same {
                                st.health.layout = Layout::Doubtful;
                            } else if listed.prev_close != Some(q.price_paise) {
                                st.health.layout = Layout::Confirmed;
                            }
                        }
                        st.push(FeedTick {
                            symbol: symbol.clone(),
                            price_minor: q.price_paise,
                            volume: q.qty,
                            exchange_ts_ms: q.ts_ms,
                        });
                    }
                    Err(code) => st.fault(&code),
                }
            }
            for (segment, status) in decoded.segments {
                if self.listed.values().any(|l| {
                    l.key
                        .strip_prefix(&segment)
                        .is_some_and(|k| k.starts_with('|'))
                }) {
                    st.health.market_status = Some(proto::status_name(status).into());
                }
            }
            Ok(())
        })
    }
}

// ------------------------------------------------------------ self check

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfCheck {
    /// True only when every symbol ticked and the layout was confirmed
    /// against the documented JSON quote.
    pub ok: bool,
    /// Plain words for the person; holds no secret and no server text.
    pub lines: Vec<String>,
}

fn rupees(paise: u64) -> String {
    format!("Rs {}.{:02}", paise / 100, paise % 100)
}

fn ist(ts_ms: u64) -> String {
    let s = (ts_ms / 1000 + 19_800) % 86_400;
    format!("{:02}:{:02}:{:02} IST", s / 3600, s / 60 % 60, s % 60)
}

/// Run once on the laptop before a live run: connects, listens for up to
/// `seconds`, and says in plain words whether the prices can be read.
pub fn self_check(symbols: &[String], cfg: UpstoxConfig, seconds: u64) -> SelfCheck {
    let mut lines = Vec::new();
    let mut live = match UpstoxLive::connect(symbols, cfg) {
        Ok(live) => live,
        Err(code) => {
            lines.push(format!("Judaav nahi hua: {code}"));
            return SelfCheck { ok: false, lines };
        }
    };
    lines.push(format!("{} share mil gaye.", live.instruments().len()));
    let end = Instant::now() + Duration::from_secs(seconds.clamp(1, 600));
    let mut seen: BTreeMap<String, FeedTick> = BTreeMap::new();
    let mut faults: BTreeMap<String, u64> = BTreeMap::new();
    while Instant::now() < end && live.health().stopped.is_none() {
        match live.poll(200) {
            Some(Ok(t)) => {
                seen.insert(t.symbol.clone(), t);
            }
            Some(Err(code)) => *faults.entry(code).or_default() += 1,
            None => {}
        }
        if seen.len() == symbols.len() && live.health().layout == Layout::Confirmed {
            break;
        }
    }
    let health = live.health();
    let ctx = &live.ctx;
    let keys: Vec<&str> = ctx.listed.values().map(|l| l.key.as_str()).collect();
    // A stopped token must not be sent again.
    let rest = match &health.stopped {
        None => quotes(&ctx.net, &ctx.token, &keys, &ctx.shared.stop).unwrap_or_default(),
        Some(_) => HashMap::new(),
    };
    let mut close = true;
    for (symbol, listed) in &ctx.listed {
        let Some(t) = seen.get(symbol) else {
            lines.push(format!("{symbol}: koi tick nahi aaya."));
            continue;
        };
        let quote = rest.get(&listed.key).and_then(|q| q["last_price"].as_f64());
        let quote = quote.and_then(|p| proto::paise(p).ok());
        // Prices move between the two reads; 1% is a different field.
        let near = quote.is_some_and(|q| q.abs_diff(t.price_minor) <= q / 100);
        close &= near;
        lines.push(format!(
            "{symbol}: {} at {}, qty {} (alag se poocha daam: {}{})",
            rupees(t.price_minor),
            ist(t.exchange_ts_ms),
            t.volume,
            quote.map_or("nahi mila".into(), rupees),
            if near { ", theek" } else { ", MEL NAHI KHAYA" },
        ));
    }
    if let Some(s) = &health.market_status {
        lines.push(format!("Market status: {s} (naam ki pushti baaki)"));
    }
    for (code, n) in &faults {
        lines.push(format!("Dikkat: {code} x{n}"));
    }
    if let Some(code) = &health.stopped {
        lines.push(format!("Feed ruk gaya: {code}"));
    } else if let (false, Some(code)) = (health.connected, &health.last_fault) {
        lines.push(format!("Abhi juda nahi hai, wajah: {code}"));
    }
    let ok = health.stopped.is_none()
        && seen.len() == symbols.len()
        && close
        && health.layout == Layout::Confirmed;
    lines.push(
        match (ok, health.layout) {
            (true, _) => "OK: tick sahi padhe ja rahe hain.",
            (_, Layout::Doubtful) => {
                "ROKO: pichhla close mel nahi khaya, format ki pushti nahi hui."
            }
            _ => "ROKO: pushti poori nahi hui. Market khula ho tab dobara chalao.",
        }
        .into(),
    );
    SelfCheck { ok, lines }
}

/// `nexus trade live-check --symbols RELIANCE,TCS [--seconds 30]`. The token
/// comes from the vault only; there is no option for it.
pub fn run_self_check_cli(args: &[String]) -> std::process::ExitCode {
    const USAGE: &str = "usage: nexus trade live-check --symbols A,B [--seconds 30]";
    let (mut symbols, mut seconds) = (Vec::new(), Some(30));
    for pair in args.chunks(2) {
        match pair {
            [k, v] if k == "--symbols" => symbols = v.split(',').map(String::from).collect(),
            [k, v] if k == "--seconds" => seconds = v.parse().ok(),
            _ => seconds = None,
        }
    }
    let (Some(seconds), false) = (seconds, symbols.is_empty()) else {
        eprintln!("{USAGE}");
        return std::process::ExitCode::from(2);
    };
    let cfg = match UpstoxConfig::from_vault(&crate::secret::secrets_dir()) {
        Ok(cfg) => cfg,
        Err(code) => {
            eprintln!("Token nahi mila: {code}. Pehle chalao: nexus secret put --id {SECRET_ID} --host {SECRET_HOST}");
            return std::process::ExitCode::from(2);
        }
    };
    let report = self_check(&symbols, cfg, seconds);
    for line in &report.lines {
        println!("{line}");
    }
    std::process::ExitCode::from(u8::from(!report.ok))
}
