//! Replay ticks, the synthetic bad-day suite and the paper matcher.
//!
//! The stream follows `feed::MarketFeed`: `None` means finished, `Some(Err)`
//! means one tick was bad and the stream goes on. So a wrapper only maps
//! `TickSource::next` onto `next_tick`.

use super::types::{Instrument, OrderIntent, Refusal, Side, Tick};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

pub const CSV_HEADER: &str = "symbol,price,volume,ts_ms";
pub const MAX_CSV_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_CSV_ROWS: usize = 1_000_000;
/// Same limit as the plan and feed validators.
pub const MAX_SYMBOL_LEN: usize = 20;

/// One input row: its line number, and the tick or why it was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub line: u64,
    pub item: Result<Tick, Refusal>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowError {
    pub line: u64,
    pub refusal: Refusal,
}

/// An accepted tick. `jump_bps` is set when the move from the previous accepted
/// price is above the limit: a warning only, because a real crash is a real price.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenTick {
    pub line: u64,
    pub tick: Tick,
    pub jump_bps: Option<u64>,
}

/// Bad rows stay in the result as typed errors. Only a file that cannot be
/// trusted as a whole (wrong header, over a cap) is refused outright, because
/// loading part of it would hide the missing part.
pub fn parse_ticks_csv(text: &str) -> Result<Vec<Row>, Refusal> {
    if text.len() > MAX_CSV_BYTES {
        return Err(Refusal::new("CSV_TOO_BIG", "file is over the size cap"));
    }
    let mut lines = text.lines().map(|l| l.strip_suffix('\r').unwrap_or(l));
    if lines.next() != Some(CSV_HEADER) {
        return Err(Refusal::new(
            "CSV_HEADER",
            format!("first line must be {CSV_HEADER}"),
        ));
    }
    let mut rows = Vec::new();
    for (line, text) in (2u64..).zip(lines) {
        if rows.len() >= MAX_CSV_ROWS {
            return Err(Refusal::new("CSV_TOO_MANY_ROWS", "over the row cap"));
        }
        let item = parse_row(text);
        rows.push(Row { line, item });
    }
    Ok(rows)
}

fn parse_row(line: &str) -> Result<Tick, Refusal> {
    let mut f = line.split(',');
    let (Some(symbol), Some(price), Some(volume), Some(ts), None) =
        (f.next(), f.next(), f.next(), f.next(), f.next())
    else {
        return Err(Refusal::new("ROW_FIELDS", "need exactly 4 fields"));
    };
    let symbol_ok = !symbol.is_empty()
        && symbol.len() <= MAX_SYMBOL_LEN
        && symbol
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'&' || b == b'-');
    if !symbol_ok {
        return Err(Refusal::new("TICK_SYMBOL", "not an exchange symbol"));
    }
    Ok(Tick {
        symbol: symbol.to_string(),
        price_paise: rupees_to_paise(price)
            .ok_or_else(|| Refusal::new("TICK_PRICE", "want rupees with at most 2 decimals"))?,
        volume: digits(volume)
            .ok_or_else(|| Refusal::new("TICK_VOLUME", "want a plain whole number"))?,
        ts_ms: digits(ts)
            .ok_or_else(|| Refusal::new("TICK_TIME", "want whole milliseconds since 1970"))?,
    })
}

/// Digits only: `str::parse` alone would also take a leading `+`.
fn digits(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn rupees_to_paise(s: &str) -> Option<u64> {
    let (rupees, paise) = match s.split_once('.') {
        None => (s, 0),
        Some((r, d)) if d.len() == 1 => (r, digits(d)?.checked_mul(10)?),
        Some((r, d)) if d.len() == 2 => (r, digits(d)?),
        Some(_) => return None,
    };
    digits(rupees)?.checked_mul(100)?.checked_add(paise)
}

/// Checked tick stream. The clock is supplied, never read: a tick stamped after
/// `now_ms` is refused, so one corrupt future stamp cannot make every later
/// good tick look late.
#[derive(Debug, Clone)]
pub struct TickSource {
    rows: std::vec::IntoIter<Row>,
    now_ms: u64,
    jump_flag_bps: u64,
    last: BTreeMap<String, (u64, u64)>,
}

impl TickSource {
    pub fn new(rows: Vec<Row>, now_ms: u64, jump_flag_bps: u64) -> Self {
        Self {
            rows: rows.into_iter(),
            now_ms,
            jump_flag_bps,
            last: BTreeMap::new(),
        }
    }

    /// Moves the clock forward. It never goes back.
    pub fn advance_to(&mut self, now_ms: u64) {
        self.now_ms = self.now_ms.max(now_ms);
    }

    /// Stamp of the next good row, so a replay driver can step its own clock.
    pub fn peek_ts_ms(&self) -> Option<u64> {
        let next = self
            .rows
            .as_slice()
            .iter()
            .find_map(|r| r.item.as_ref().ok());
        next.map(|t| t.ts_ms)
    }

    fn check(&mut self, tick: Tick) -> Result<(Tick, Option<u64>), Refusal> {
        if tick.price_paise == 0 {
            return Err(Refusal::new("TICK_PRICE_ZERO", "price is zero"));
        }
        if tick.ts_ms == 0 {
            return Err(Refusal::new("TICK_TIME", "no timestamp"));
        }
        if tick.ts_ms > self.now_ms {
            return Err(Refusal::new("TICK_FUTURE", "stamped after the clock"));
        }
        let mut jump = None;
        if let Some(&(ts, price)) = self.last.get(&tick.symbol) {
            if tick.ts_ms < ts {
                return Err(Refusal::new("TICK_LATE", "older than the last tick"));
            }
            if tick.ts_ms == ts {
                return Err(Refusal::new("TICK_DUPLICATE", "same stamp as last tick"));
            }
            let moved = u128::from(tick.price_paise.abs_diff(price)) * 10_000;
            let bps = u64::try_from(moved / u128::from(price.max(1))).unwrap_or(u64::MAX);
            jump = (bps > self.jump_flag_bps).then_some(bps);
        }
        self.last
            .insert(tick.symbol.clone(), (tick.ts_ms, tick.price_paise));
        Ok((tick, jump))
    }
}

impl Iterator for TickSource {
    type Item = Result<SeenTick, RowError>;

    fn next(&mut self) -> Option<Self::Item> {
        let Row { line, item } = self.rows.next()?;
        Some(match item.and_then(|t| self.check(t)) {
            Ok((tick, jump_bps)) => Ok(SeenTick {
                line,
                tick,
                jump_bps,
            }),
            Err(refusal) => Err(RowError { line, refusal }),
        })
    }
}

/// Merges one stream per symbol by time, ties by symbol. Order inside a stream
/// is kept: sorting it would hide a late tick instead of refusing it.
pub fn merge_streams(streams: Vec<Vec<Row>>) -> Vec<Row> {
    // Bad rows have no usable stamp, so they come out at once.
    fn key(row: &Row, stream: usize) -> Reverse<(u64, String, u64, u64, usize)> {
        Reverse(match &row.item {
            Ok(t) => (t.ts_ms, t.symbol.clone(), t.price_paise, t.volume, stream),
            Err(_) => (0, String::new(), row.line, 0, stream),
        })
    }
    let mut out = Vec::with_capacity(streams.iter().map(Vec::len).sum());
    let mut heads: Vec<_> = streams
        .into_iter()
        .map(|s| s.into_iter().peekable())
        .collect();
    let mut heap: BinaryHeap<_> = heads
        .iter_mut()
        .enumerate()
        .filter_map(|(i, s)| s.peek().map(|r| key(r, i)))
        .collect();
    while let Some(Reverse((.., i))) = heap.pop() {
        if let Some(stream) = heads.get_mut(i) {
            out.extend(stream.next());
            heap.extend(stream.peek().map(|r| key(r, i)));
        }
    }
    out
}

/// One NSE cash session, 09:15 (included) to 15:30 (excluded) IST. It knows no
/// weekends or holidays: the caller picks a trading day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Session {
    open_ms: u64,
    close_ms: u64,
}

const DAY_MS: u64 = 86_400_000;
const OPEN_UTC_MS: u64 = 13_500_000; // 03:45 UTC
const SESSION_MS: u64 = 22_500_000; // 6 h 15 min
const MAX_IST_DAY: u64 = 1_000_000;

impl Session {
    /// `ist_day` counts calendar days since 1970-01-01.
    pub fn on_day(ist_day: u64) -> Result<Self, Refusal> {
        if ist_day > MAX_IST_DAY {
            return Err(Refusal::new("SESSION_DAY", "day is out of range"));
        }
        let open_ms = ist_day * DAY_MS + OPEN_UTC_MS;
        Ok(Self {
            open_ms,
            close_ms: open_ms + SESSION_MS,
        })
    }
    pub fn open_ms(&self) -> u64 {
        self.open_ms
    }
    pub fn close_ms(&self) -> u64 {
        self.close_ms
    }
    pub fn contains(&self, ts_ms: u64) -> bool {
        (self.open_ms..self.close_ms).contains(&ts_ms)
    }
}

/// Generated ticks always carry this label, and symbols like `SYN001`, so they
/// cannot pass for market data even when only the ticks are kept.
pub const SYNTHETIC: &str = "synthetic";
pub const MAX_SCENARIO_TICKS: u64 = 2_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ScenarioKind {
    CalmTrend,
    Whipsaw,
    GapDown,
    FlashCrash,
    SlowBleed,
    LowerCircuitLock,
    UpperCircuitLock,
    FeedFreeze,
    OutOfOrderBurst,
    VolatilityStorm,
    PriceCollapse,
    DeadFlat,
}

impl ScenarioKind {
    pub const ALL: [Self; 12] = [
        Self::CalmTrend,
        Self::Whipsaw,
        Self::GapDown,
        Self::FlashCrash,
        Self::SlowBleed,
        Self::LowerCircuitLock,
        Self::UpperCircuitLock,
        Self::FeedFreeze,
        Self::OutOfOrderBurst,
        Self::VolatilityStorm,
        Self::PriceCollapse,
        Self::DeadFlat,
    ];

    pub fn name(self) -> &'static str {
        self.text().0
    }
    /// What the day does and what it tests.
    pub fn tests(self) -> &'static str {
        self.text().1
    }
    fn text(self) -> (&'static str, &'static str) {
        match self {
            Self::CalmTrend => ("calm_trend", "rises 1-3% in small steps; the normal path must work"),
            Self::Whipsaw => ("whipsaw", "swings 2-3.5% both ways and ends near the start; stops and costs add up"),
            Self::GapDown => ("gap_down", "one minute after the open drops 35-50% with no trade between; stops fill far below their price"),
            Self::FlashCrash => ("flash_crash", "falls 15-25% in a minute and recovers within minutes; exits must not sell twice or chase"),
            Self::SlowBleed => ("slow_bleed", "falls 6-12% with no single large step; the loss limit must act without a jump"),
            Self::LowerCircuitLock => ("lower_circuit_lock", "falls to the lower circuit and stays with no buyers; an exit cannot fill"),
            Self::UpperCircuitLock => ("upper_circuit_lock", "rises to the upper circuit and stays with no sellers; a buy cannot fill"),
            Self::FeedFreeze => ("feed_freeze", "no ticks for 45-75 minutes, then 8% lower; stale prices must not be traded on"),
            Self::OutOfOrderBurst => ("out_of_order_burst", "40 ticks arrive shuffled with repeats; late and duplicate ticks must be refused"),
            Self::VolatilityStorm => ("volatility_storm", "moves 0.5-2% every tick inside a 15% range; flags, stops and order rate are stressed"),
            Self::PriceCollapse => ("price_collapse", "falls to one tick within an hour; only cash never deployed survives"),
            Self::DeadFlat => ("dead_flat", "one price all day on almost no volume; no-trade is the right answer"),
        }
    }
    /// These days need more room than the usual 20% price band.
    fn unbanded(self) -> bool {
        matches!(self, Self::GapDown | Self::FlashCrash | Self::PriceCollapse)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScenarioSpec {
    pub kind: ScenarioKind,
    pub seed: u64,
    pub ist_day: u64,
    pub symbols: u32,
    pub base_price_paise: u64,
    /// Time between two ticks of a symbol, 1 to 60 seconds.
    pub step_ms: u64,
}

/// A time range in which orders on this side cannot fill: `from_ms` included,
/// `to_ms` excluded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoFillWindow {
    pub symbol: String,
    pub side: Side,
    pub from_ms: u64,
    pub to_ms: u64,
    pub why: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scenario {
    pub spec: ScenarioSpec,
    pub session: Session,
    /// Made-up exchange facts that fit the generated prices.
    pub instruments: Vec<Instrument>,
    /// In the order they arrive, which is not time order in every scenario.
    pub ticks: Vec<Tick>,
    pub no_fill: Vec<NoFillWindow>,
}

impl Scenario {
    pub fn origin(&self) -> &'static str {
        SYNTHETIC
    }

    pub fn label(&self) -> String {
        let ScenarioSpec { kind, seed, .. } = self.spec;
        format!("{SYNTHETIC}:{}:seed={seed}", kind.name())
    }

    /// Could an order fill now? The matcher's volume limit still applies.
    pub fn can_fill(&self, symbol: &str, side: Side, ts_ms: u64) -> bool {
        self.session.contains(ts_ms)
            && !self.no_fill.iter().any(|w| {
                w.symbol == symbol && w.side == side && (w.from_ms..w.to_ms).contains(&ts_ms)
            })
    }

    pub fn rows(&self) -> Vec<Row> {
        number(self.ticks.clone())
    }
}

fn number(ticks: Vec<Tick>) -> Vec<Row> {
    (1..)
        .zip(ticks)
        .map(|(line, t)| Row { line, item: Ok(t) })
        .collect()
}

/// Integer LCG with mixed output. `lane` gives each symbol its own numbers.
struct Lcg(u64);

impl Lcg {
    fn new(seed: u64, lane: u64) -> Self {
        let mut r = Self(seed ^ lane.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        r.next();
        r.next();
        r
    }
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let x = (self.0 ^ (self.0 >> 31)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x ^ (x >> 29)
    }
    /// Uniform enough for test data in `lo..=hi`.
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        let span = hi.abs_diff(lo).saturating_add(1);
        lo.saturating_add_unsigned(self.next() % span)
    }
}

/// Whole price in parts per million of the base price.
const PAR: i64 = 1_000_000;

/// Day events shared by all symbols, since bad days hit everything together.
struct Event {
    start: i64,
    len: i64,
}

fn event(kind: ScenarioKind, rng: &mut Lcg, per_min: impl Fn(i64) -> i64) -> Event {
    let (from, to, len_from, len_to) = match kind {
        ScenarioKind::GapDown => (1, 1, 0, 0),
        ScenarioKind::FlashCrash => (90, 240, 1, 1),
        ScenarioKind::LowerCircuitLock | ScenarioKind::UpperCircuitLock => (60, 180, 10, 10),
        ScenarioKind::FeedFreeze => (60, 200, 45, 75),
        ScenarioKind::PriceCollapse => (30, 120, 60, 60),
        _ => (60, 240, 0, 0),
    };
    Event {
        start: per_min(rng.range(from, to)).max(1),
        len: per_min(rng.range(len_from, len_to)).max(1),
    }
}

/// Builds one full session for every symbol.
pub fn generate(spec: ScenarioSpec) -> Result<Scenario, Refusal> {
    let session = Session::on_day(spec.ist_day)?;
    let bad = |detail: &str| Err(Refusal::new("SCENARIO_SPEC", detail));
    if !(1_000..=60_000).contains(&spec.step_ms) {
        return bad("step_ms must be 1000 to 60000");
    }
    if !(100..=100_000_000).contains(&spec.base_price_paise) {
        return bad("base price must be Rs 1 to Rs 10,00,000");
    }
    let steps = SESSION_MS.div_ceil(spec.step_ms);
    if !(1..=999).contains(&spec.symbols) || steps * u64::from(spec.symbols) > MAX_SCENARIO_TICKS {
        return bad("need 1 to 999 symbols within the tick cap");
    }
    let step = spec.step_ms as i64;
    let mut market = Lcg::new(spec.seed, 0);
    let ev = event(spec.kind, &mut market, |min| min * 60_000 / step);

    let mut instruments = Vec::new();
    let mut streams = Vec::new();
    let mut no_fill = Vec::new();
    for i in 1..=spec.symbols {
        let inst = instrument(&spec, format!("SYN{i:03}"));
        let mut rng = Lcg::new(spec.seed, u64::from(i));
        let ticks = one_symbol(&spec, session, &ev, &inst, steps as i64, &mut rng);
        no_fill.extend(no_fill_windows(&ticks, &inst, session, spec.step_ms));
        instruments.push(inst);
        streams.push(number(ticks));
    }
    Ok(Scenario {
        spec,
        session,
        instruments,
        ticks: merge_streams(streams)
            .into_iter()
            .filter_map(|r| r.item.ok())
            .collect(),
        no_fill,
    })
}

fn instrument(spec: &ScenarioSpec, symbol: String) -> Instrument {
    let base = spec.base_price_paise;
    let tick = if base < 25_000 { 1 } else { 5 };
    let (lower, upper) = if spec.kind.unbanded() {
        (tick, base * 10)
    } else {
        (base * 80 / 100, base * 120 / 100)
    };
    Instrument {
        symbol,
        tick_paise: tick,
        lot: 1,
        lower_circuit_paise: lower.div_ceil(tick) * tick,
        upper_circuit_paise: upper / tick * tick,
    }
}

fn one_symbol(
    spec: &ScenarioSpec,
    session: Session,
    ev: &Event,
    inst: &Instrument,
    steps: i64,
    rng: &mut Lcg,
) -> Vec<Tick> {
    use ScenarioKind as K;
    let per_min = |min: i64| (min * 60_000 / spec.step_ms as i64).max(1);
    // How far this symbol moves, in ppm of base.
    let size = match spec.kind {
        K::CalmTrend => rng.range(10_000, 30_000),
        K::Whipsaw => rng.range(20_000, 35_000),
        K::GapDown => rng.range(350_000, 500_000),
        K::FlashCrash => rng.range(150_000, 250_000),
        K::SlowBleed => rng.range(60_000, 120_000),
        _ => 0,
    };
    let quarter = per_min(rng.range(3, 6));
    let mut walk = PAR;
    let mut ticks = Vec::new();
    for i in 0..steps {
        let since = i - ev.start;
        let frozen = spec.kind == K::FeedFreeze && since >= 0 && since < ev.len;
        if frozen {
            continue;
        }
        let ppm = match spec.kind {
            K::CalmTrend => PAR + size * i / (steps - 1).max(1) + rng.range(-500, 500),
            K::Whipsaw => {
                // Triangle wave: up, down through the start, back up.
                let phase = i % (4 * quarter);
                let up = if phase <= quarter {
                    phase
                } else if phase <= 3 * quarter {
                    2 * quarter - phase
                } else {
                    phase - 4 * quarter
                };
                PAR + size * up / quarter + rng.range(-1_000, 1_000)
            }
            K::GapDown if since >= 0 => PAR - size + rng.range(-3_000, 3_000),
            K::FlashCrash if since >= 0 => {
                let back = per_min(6);
                let hurt = if since < ev.len {
                    size * (since + 1) / ev.len
                } else {
                    size * (back - (since - ev.len) - 1).max(0) / back
                };
                PAR - hurt + rng.range(-500, 500)
            }
            K::SlowBleed => PAR - size * i / (steps - 1).max(1),
            // Past the far end the price is clamped to the circuit.
            K::LowerCircuitLock if since >= 0 => PAR - 250_000 * (since + 1) / ev.len,
            K::UpperCircuitLock if since >= 0 => PAR + 250_000 * (since + 1) / ev.len,
            K::PriceCollapse if since >= 0 => PAR - PAR * (since + 1) / ev.len,
            K::FeedFreeze if since >= 0 => PAR - 80_000 + rng.range(-1_000, 1_000),
            K::VolatilityStorm => {
                let hop = rng.range(5_000, 20_000);
                let up = rng.range(0, 1) == 1;
                // Turn round at the edge of the range instead of leaving it.
                let up = (up || walk - hop < 850_000) && walk + hop <= 1_150_000;
                walk += if up { hop } else { -hop };
                walk
            }
            K::DeadFlat => PAR,
            _ => PAR + rng.range(-1_000, 1_000),
        };
        let price_paise = price_at(spec.base_price_paise, ppm, inst);
        let locked =
            !tradable(inst, Side::Sell, price_paise) || !tradable(inst, Side::Buy, price_paise);
        let volume = match spec.kind {
            _ if locked => 0,
            K::DeadFlat => rng.range(0, 2),
            _ => rng.range(200, 1_000),
        };
        ticks.push(Tick {
            symbol: inst.symbol.clone(),
            price_paise,
            volume: volume.unsigned_abs(),
            ts_ms: session.open_ms + i.unsigned_abs() * spec.step_ms,
        });
    }
    if spec.kind == K::OutOfOrderBurst {
        shuffle_burst(&mut ticks, ev.start.unsigned_abs() as usize, rng);
    }
    ticks
}

/// Rounds to the tick grid and keeps the price inside the circuits.
fn price_at(base: u64, ppm: i64, inst: &Instrument) -> u64 {
    let ppm = u64::try_from(ppm).unwrap_or(0);
    let raw = u128::from(base) * u128::from(ppm) / PAR.unsigned_abs() as u128;
    let raw = u64::try_from(raw).unwrap_or(u64::MAX);
    (raw / inst.tick_paise * inst.tick_paise)
        .max(inst.lower_circuit_paise)
        .min(inst.upper_circuit_paise)
}

/// Shuffles 40 ticks and repeats every fifth one.
fn shuffle_burst(ticks: &mut Vec<Tick>, start: usize, rng: &mut Lcg) {
    let end = (start + 40).min(ticks.len());
    let Some(slice) = ticks.get_mut(start..end) else {
        return;
    };
    for i in (1..slice.len()).rev() {
        slice.swap(i, rng.range(0, i as i64).unsigned_abs() as usize);
    }
    let burst = slice
        .iter()
        .enumerate()
        .flat_map(|(i, t)| std::iter::repeat_n(t.clone(), if i % 5 == 0 { 2 } else { 1 }))
        .collect::<Vec<_>>();
    ticks.splice(start..end, burst);
}

/// At the lower circuit there are no buyers, so a sell cannot fill. At the
/// upper circuit there are no sellers, so a buy cannot.
fn tradable(inst: &Instrument, side: Side, price_paise: u64) -> bool {
    match side {
        Side::Sell => price_paise > inst.lower_circuit_paise,
        Side::Buy => price_paise < inst.upper_circuit_paise,
    }
}

/// Hints come from the ticks and the matcher's own rule, so the two agree.
fn no_fill_windows(
    ticks: &[Tick],
    inst: &Instrument,
    session: Session,
    step_ms: u64,
) -> Vec<NoFillWindow> {
    let mut out: Vec<NoFillWindow> = Vec::new();
    let mut newest = 0;
    let mut kept: Vec<&Tick> = Vec::new();
    for t in ticks {
        if t.ts_ms > newest {
            newest = t.ts_ms;
            kept.push(t);
        }
    }
    for side in [Side::Buy, Side::Sell] {
        for (i, t) in kept.iter().enumerate() {
            let next = kept.get(i + 1).map_or(session.close_ms, |n| n.ts_ms);
            let (from_ms, why) = if !tradable(inst, side, t.price_paise) {
                (t.ts_ms, "CIRCUIT_LOCKED")
            } else if next - t.ts_ms > 3 * step_ms {
                (t.ts_ms + 1, "NO_TICKS")
            } else {
                continue;
            };
            match out.last_mut() {
                Some(w) if w.side == side && w.why == why && w.to_ms == from_ms => w.to_ms = next,
                _ => out.push(NoFillWindow {
                    symbol: inst.symbol.clone(),
                    side,
                    from_ms,
                    to_ms: next,
                    why,
                }),
            }
        }
    }
    out
}

pub const MAX_PAPER_ORDERS: usize = 100_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaperFill {
    pub client_order_id: String,
    pub symbol: String,
    pub side: Side,
    pub qty: u64,
    pub price_paise: u64,
    pub ts_ms: u64,
    pub remaining: u64,
}

#[derive(Debug, Clone)]
struct Resting {
    intent: OrderIntent,
    remaining: u64,
    trigger_ts_ms: u64,
}

/// Paper fills for limit orders. This is a model, not the exchange: it sees
/// trades only, so it knows no order book, queue position, latency or market
/// impact. Where it must guess it takes the worse case: no fill on the tick that
/// triggered the order, all orders together share a small part of a tick's
/// volume, and no price is better than the trade that was seen. A real order can
/// still do worse, above all when the price only touches the limit.
#[derive(Debug, Clone)]
pub struct PaperMatcher {
    session: Session,
    max_volume_bps: u64,
    instruments: BTreeMap<String, Instrument>,
    open: BTreeMap<u64, Resting>,
    ids: BTreeSet<String>,
    last_ts: BTreeMap<String, u64>,
}

impl PaperMatcher {
    /// `max_volume_bps`: the share of each tick's volume our orders may take.
    pub fn new(
        session: Session,
        instruments: &[Instrument],
        max_volume_bps: u64,
    ) -> Result<Self, Refusal> {
        if !(1..=10_000).contains(&max_volume_bps) {
            return Err(Refusal::new(
                "MATCHER_CONFIG",
                "volume share must be 1 to 10000 bps",
            ));
        }
        let mut map = BTreeMap::new();
        for i in instruments {
            let sane =
                i.lot > 0 && i.tick_paise > 0 && i.lower_circuit_paise < i.upper_circuit_paise;
            if !sane || map.insert(i.symbol.clone(), i.clone()).is_some() {
                return Err(Refusal::new("MATCHER_CONFIG", "bad or repeated instrument"));
            }
        }
        Ok(Self {
            session,
            max_volume_bps,
            instruments: map,
            open: BTreeMap::new(),
            ids: BTreeSet::new(),
            last_ts: BTreeMap::new(),
        })
    }

    /// `trigger_ts_ms` is the stamp of the tick the decision was made on. The
    /// order can fill only on a later tick. Holdings are not checked here.
    pub fn submit(&mut self, intent: OrderIntent, trigger_ts_ms: u64) -> Result<(), Refusal> {
        let refuse = |code, detail: &str| Err(Refusal::new(code, detail));
        let Some(inst) = self.instruments.get(&intent.symbol) else {
            return refuse("ORDER_SYMBOL", "unknown instrument");
        };
        if !self.session.contains(trigger_ts_ms) {
            return refuse("ORDER_SESSION", "outside the session");
        }
        if intent.qty == 0 || !intent.qty.is_multiple_of(inst.lot) {
            return refuse("ORDER_QTY", "want whole lots, at least one");
        }
        if !intent.limit_paise.is_multiple_of(inst.tick_paise) {
            return refuse("ORDER_TICK", "limit is off the price grid");
        }
        if !(inst.lower_circuit_paise..=inst.upper_circuit_paise).contains(&intent.limit_paise) {
            return refuse("ORDER_BAND", "limit is outside the circuits");
        }
        if intent.client_order_id.is_empty() || self.ids.contains(&intent.client_order_id) {
            return refuse("ORDER_ID", "id is empty or was used before");
        }
        if self.ids.len() >= MAX_PAPER_ORDERS {
            return refuse("ORDER_CAP", "too many orders");
        }
        self.ids.insert(intent.client_order_id.clone());
        // Ids are never removed, so their count is also the arrival number.
        self.open.insert(
            self.ids.len() as u64,
            Resting {
                remaining: intent.qty,
                intent,
                trigger_ts_ms,
            },
        );
        Ok(())
    }

    /// Returns the quantity that had not filled.
    pub fn cancel(&mut self, client_order_id: &str) -> Result<u64, Refusal> {
        let found = self
            .open
            .iter()
            .find(|(_, o)| o.intent.client_order_id == client_order_id)
            .map(|(seq, _)| *seq);
        found
            .and_then(|seq| self.open.remove(&seq))
            .map(|o| o.remaining)
            .ok_or_else(|| Refusal::new("ORDER_NOT_OPEN", "no open order with this id"))
    }

    /// Unfilled quantity of an open order.
    pub fn remaining(&self, client_order_id: &str) -> Option<u64> {
        self.open
            .values()
            .find(|o| o.intent.client_order_id == client_order_id)
            .map(|o| o.remaining)
    }

    /// Fills in arrival order. A tick that is not newer than the last one for
    /// its symbol is refused, or its volume could be used twice.
    pub fn on_tick(&mut self, tick: &Tick) -> Result<Vec<PaperFill>, Refusal> {
        let Some(inst) = self.instruments.get(&tick.symbol) else {
            return Err(Refusal::new("TICK_SYMBOL", "unknown instrument"));
        };
        if tick.price_paise == 0
            || !(inst.lower_circuit_paise..=inst.upper_circuit_paise).contains(&tick.price_paise)
        {
            return Err(Refusal::new("TICK_BAND", "price is outside the circuits"));
        }
        if self
            .last_ts
            .get(&tick.symbol)
            .is_some_and(|&l| tick.ts_ms <= l)
        {
            return Err(Refusal::new("TICK_NOT_NEWER", "late or duplicate tick"));
        }
        self.last_ts.insert(tick.symbol.clone(), tick.ts_ms);
        let mut fills = Vec::new();
        if !self.session.contains(tick.ts_ms) {
            return Ok(fills);
        }
        let share = u128::from(tick.volume) * u128::from(self.max_volume_bps) / 10_000;
        let mut left = u64::try_from(share).unwrap_or(u64::MAX);
        for o in self.open.values_mut() {
            let i = &o.intent;
            let price_ok = match i.side {
                Side::Buy => tick.price_paise <= i.limit_paise,
                Side::Sell => tick.price_paise >= i.limit_paise,
            };
            if i.symbol != tick.symbol
                || tick.ts_ms <= o.trigger_ts_ms
                || !price_ok
                || !tradable(inst, i.side, tick.price_paise)
            {
                continue;
            }
            let qty = o.remaining.min(left) / inst.lot * inst.lot;
            if qty == 0 {
                continue;
            }
            o.remaining -= qty;
            left -= qty;
            fills.push(PaperFill {
                client_order_id: i.client_order_id.clone(),
                symbol: i.symbol.clone(),
                side: i.side,
                qty,
                price_paise: tick.price_paise,
                ts_ms: tick.ts_ms,
                remaining: o.remaining,
            });
        }
        self.open.retain(|_, o| o.remaining > 0);
        Ok(fills)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn good_rows_are_exact_and_bad_rows_are_refused_by_line() {
        let csv = "symbol,price,volume,ts_ms\r\nABC,79.05,10,1000\r\nABC,79.055,10,2000\r\n\
                   ABC,79.1,20,3000\r\nABC,79.20,5,2500\r\nABC,79.20,5,3000\r\nABC,80,30,4000\r\n";
        let rows = parse_ticks_csv(csv).unwrap();
        let (mut good, mut bad) = (Vec::new(), Vec::new());
        for r in TickSource::new(rows, 10_000, 1_000) {
            match r {
                Ok(s) => good.push((s.line, s.tick.price_paise, s.tick.volume, s.tick.ts_ms)),
                Err(e) => bad.push((e.line, e.refusal.code)),
            }
        }
        assert_eq!(
            good,
            [
                (2, 7_905, 10, 1_000),
                (4, 7_910, 20, 3_000),
                (7, 8_000, 30, 4_000)
            ]
        );
        assert_eq!(
            bad,
            [(3, "TICK_PRICE"), (5, "TICK_LATE"), (6, "TICK_DUPLICATE")]
        );
    }

    #[test]
    fn price_text_is_strict_and_exact() {
        for (s, want) in [
            ("0.01", 1),
            ("0.1", 10),
            ("0", 0),
            ("79.99", 7_999),
            ("90071992547409.93", 9_007_199_254_740_993),
            ("184467440737095516.15", u64::MAX),
        ] {
            assert_eq!(rupees_to_paise(s), Some(want), "{s}");
        }
        for s in [
            "",
            ".",
            "1.",
            ".5",
            "1.234",
            "+1",
            "-1",
            "1e3",
            "1,000",
            " 1",
            "1 ",
            "1.+5",
            "1..2",
            "1.2.3",
            "NaN",
            "१",
            "184467440737095516.16",
            "99999999999999999999",
        ] {
            assert_eq!(rupees_to_paise(s), None, "{s}");
        }
    }

    #[test]
    fn malformed_rows_and_files() {
        let code = |row: &str| {
            let rows = parse_ticks_csv(&format!("{CSV_HEADER}\n{row}\n")).unwrap();
            assert_eq!((rows.len(), rows[0].line), (1, 2), "{row}");
            rows[0].item.clone().err().map(|e| e.code)
        };
        assert_eq!(code("M&M,1,2,3"), None);
        assert_eq!(code("BAJAJ-AUTO,1,2,3"), None);
        assert_eq!(code(""), Some("ROW_FIELDS"));
        assert_eq!(code("A,1,2"), Some("ROW_FIELDS"));
        assert_eq!(code("A,1,000,2,3"), Some("ROW_FIELDS"));
        assert_eq!(code("abc,1,2,3"), Some("TICK_SYMBOL"));
        assert_eq!(code(",1,2,3"), Some("TICK_SYMBOL"));
        assert_eq!(code("ABCDEFGHIJKLMNOPQRSTU,1,2,3"), Some("TICK_SYMBOL"));
        assert_eq!(code("A,1,-2,3"), Some("TICK_VOLUME"));
        assert_eq!(code("A,1,2,+3"), Some("TICK_TIME"));

        let whole = |t: &str| parse_ticks_csv(t).map_err(|e| e.code);
        assert_eq!(whole(""), Err("CSV_HEADER"));
        assert_eq!(whole("price,symbol\n"), Err("CSV_HEADER"));
        assert_eq!(whole(CSV_HEADER), Ok(vec![]));
        // A last line that ends in CR without LF is still a good row.
        assert!(whole(&format!("{CSV_HEADER}\r\nA,1,2,3\r")).unwrap()[0]
            .item
            .is_ok());
        assert_eq!(whole(&" ".repeat(MAX_CSV_BYTES + 1)), Err("CSV_TOO_BIG"));
        let full = format!("{CSV_HEADER}\n{}", "A,1,2,3\n".repeat(MAX_CSV_ROWS));
        assert_eq!(whole(&full).unwrap().len(), MAX_CSV_ROWS);
        assert_eq!(whole(&(full + "A,1,2,3\n")), Err("CSV_TOO_MANY_ROWS"));
    }

    fn t(symbol: &str, price_paise: u64, volume: u64, ts_ms: u64) -> Tick {
        Tick {
            symbol: symbol.into(),
            price_paise,
            volume,
            ts_ms,
        }
    }

    #[test]
    fn source_checks_each_symbol_against_its_own_past_and_the_clock() {
        let rows = number(vec![
            t("A", 1_000, 1, 5_000),
            t("B", 1_000, 1, 4_000),  // older than A, but the first B
            t("A", 1_000, 1, 99_000), // future: must not become A's last stamp
            t("A", 0, 1, 6_000),
            t("A", 500, 1, 7_000), // a 50% fall is flagged and kept
            t("A", 505, 1, 8_000), // measured from 500, exactly 100 bps
            t("A", 505, 1, 0),
            t("A", 505, 1, 20_000),
        ]);
        let mut src = TickSource::new(rows, 10_000, 100);
        assert_eq!(src.peek_ts_ms(), Some(5_000));
        let mut out = Vec::new();
        for _ in 0..7 {
            out.push(match src.next().unwrap() {
                Ok(s) => Ok(s.jump_bps),
                Err(e) => Err((e.line, e.refusal.code)),
            });
        }
        assert_eq!(
            out,
            [
                Ok(None),
                Ok(None),
                Err((3, "TICK_FUTURE")),
                Err((4, "TICK_PRICE_ZERO")),
                Ok(Some(5_000)),
                Ok(None),
                Err((7, "TICK_TIME")),
            ]
        );
        src.advance_to(20_000);
        src.advance_to(1);
        assert!(src.next().unwrap().is_ok());
        assert!(src.next().is_none());
    }

    #[test]
    fn merge_is_by_time_then_symbol_and_keeps_late_ticks_late() {
        let a = number(vec![t("A", 1, 1, 10), t("A", 1, 1, 30), t("A", 1, 1, 20)]);
        let mut b = number(vec![t("B", 1, 1, 10), t("B", 1, 1, 25)]);
        b.push(Row {
            line: 9,
            item: Err(Refusal::new("X", "")),
        });
        let c = number(vec![t("C", 1, 1, 5)]);
        let merged = merge_streams(vec![a.clone(), b.clone(), c.clone()]);
        let short: Vec<_> = merged
            .iter()
            .map(|r| {
                r.item
                    .as_ref()
                    .map_or(("bad", 0), |t| (t.symbol.as_str(), t.ts_ms))
            })
            .collect();
        let want = [
            ("C", 5),
            ("A", 10),
            ("B", 10),
            ("B", 25),
            ("bad", 0),
            ("A", 30),
            ("A", 20),
        ];
        assert_eq!(short, want);
        assert_eq!(merge_streams(vec![c, b, a]), merged);
        assert_eq!(merge_streams(vec![]), []);
    }

    const DAY: u64 = 20_810;

    fn spec(kind: ScenarioKind, seed: u64, base: u64) -> ScenarioSpec {
        ScenarioSpec {
            kind,
            seed,
            ist_day: DAY,
            symbols: 2,
            base_price_paise: base,
            step_ms: 10_000,
        }
    }

    /// Prices of one symbol in delivery order.
    fn prices(s: &Scenario, i: usize) -> Vec<(u64, u64)> {
        let of = |t: &&Tick| t.symbol == s.instruments[i].symbol;
        s.ticks
            .iter()
            .filter(of)
            .map(|t| (t.ts_ms, t.price_paise))
            .collect()
    }

    #[test]
    fn session_is_nse_hours() {
        // 2026-12-23 09:15 IST is 03:45 UTC.
        let s = Session::on_day(20_810).unwrap();
        assert_eq!(s.open_ms(), 1_797_997_500_000);
        assert_eq!(s.close_ms() - s.open_ms(), (6 * 60 + 15) * 60_000);
        assert!(s.contains(s.open_ms()) && !s.contains(s.open_ms() - 1));
        assert!(!s.contains(s.close_ms()) && s.contains(s.close_ms() - 1));
        assert!(Session::on_day(u64::MAX).is_err());
    }

    #[test]
    fn generators_are_repeatable_labelled_and_inside_the_session() {
        for kind in ScenarioKind::ALL {
            for base in [100, 4_950, 250_000] {
                let s = generate(spec(kind, 7, base)).unwrap();
                assert_eq!(s, generate(spec(kind, 7, base)).unwrap());
                if kind != ScenarioKind::DeadFlat && base > 100 {
                    let other = generate(spec(kind, 8, base)).unwrap();
                    assert_ne!(s.ticks, other.ticks, "{kind:?}");
                }
                assert_eq!(s.origin(), "synthetic");
                assert!(s.label().starts_with("synthetic:") && s.label().ends_with("seed=7"));
                assert!(!kind.tests().is_empty() && !kind.tests().contains('\n'));
                assert_eq!(s.instruments.len(), 2);
                for t in &s.ticks {
                    let i = s.instruments.iter().find(|i| i.symbol == t.symbol).unwrap();
                    assert!(t.symbol.starts_with("SYN"));
                    assert!(s.session.contains(t.ts_ms));
                    assert_eq!(t.price_paise % i.tick_paise, 0);
                    assert!(t.price_paise >= i.lower_circuit_paise && t.price_paise > 0);
                    assert!(t.price_paise <= i.upper_circuit_paise);
                }
                let p = prices(&s, 0);
                assert_eq!(p[0].0, s.session.open_ms());
                assert_eq!(p.last().unwrap().0, s.session.close_ms() - 10_000);
            }
        }
        let s = generate(spec(ScenarioKind::CalmTrend, 7, 4_950)).unwrap();
        let can = |ts| s.can_fill("SYN001", Side::Sell, ts);
        assert!(can(s.session.open_ms()) && !can(s.session.open_ms() - 1));
        assert!(!can(s.session.close_ms()));
        let names: BTreeSet<_> = ScenarioKind::ALL.iter().map(|k| k.name()).collect();
        assert_eq!(names.len(), 12);
    }

    fn bps(from: u64, to: u64) -> i64 {
        (to as i64 - from as i64) * 10_000 / from as i64
    }

    #[test]
    fn every_scenario_does_what_its_line_says() {
        use ScenarioKind as K;
        for (seed, base) in [(1, 4_950), (2, 250_000), (3, 7_900), (4, 30_000)] {
            for (kind, sym) in K::ALL.into_iter().flat_map(|k| [(k, 0), (k, 1)]) {
                let s = generate(spec(kind, seed, base)).unwrap();
                let p = prices(&s, sym);
                let inst = &s.instruments[sym];
                let first = p[0].1;
                let last = p.last().unwrap().1;
                let min = p.iter().map(|x| x.1).min().unwrap();
                let max = p.iter().map(|x| x.1).max().unwrap();
                let day = bps(first, last);
                let steps: Vec<i64> = p.windows(2).map(|w| bps(w[0].1, w[1].1)).collect();
                let biggest = steps.iter().map(|b| b.abs()).max().unwrap();
                let gap_ms = p
                    .windows(2)
                    .map(|w| w[1].0.saturating_sub(w[0].0))
                    .max()
                    .unwrap();
                let at = |x: (u64, u64), side| s.can_fill(&inst.symbol, side, x.0);
                let name = format!("{kind:?} seed {seed} base {base}");
                match kind {
                    K::CalmTrend => {
                        assert!((80..=320).contains(&day), "{name} {day}");
                        assert!(biggest <= 30, "{name} {biggest}");
                    }
                    K::Whipsaw => {
                        assert!(bps(base, max) >= 180 && bps(base, min) <= -180, "{name}");
                        assert!(bps(base, max) <= 370 && bps(base, min) >= -370, "{name}");
                        let turns = steps.windows(2).filter(|w| w[0] * w[1] < 0).count();
                        assert!(day.abs() <= 370 && turns >= 10, "{name}");
                    }
                    K::GapDown => {
                        let cut = p.iter().position(|x| x.1 < base * 9 / 10).unwrap();
                        assert_eq!(p[cut].0 - s.session.open_ms(), 60_000, "{name}");
                        let g = bps(p[cut - 1].1, p[cut].1);
                        assert!((-5_050..=-3_450).contains(&g), "{name} {g}");
                        assert!(p[cut..].iter().all(|x| x.1 < base * 66 / 100), "{name}");
                    }
                    K::FlashCrash => {
                        assert!((-2_510..=-1_480).contains(&bps(base, min)), "{name}");
                        let lo = p.iter().position(|x| x.1 == min).unwrap();
                        let back = p[lo..].iter().find(|x| x.1 >= base * 99 / 100).unwrap();
                        assert!(back.0 - p[lo].0 <= 8 * 60_000, "{name}");
                        let top = p[..lo]
                            .iter()
                            .rposition(|x| x.1 >= base * 99 / 100)
                            .unwrap();
                        assert!(p[lo].0 - p[top].0 <= 60_000 && day.abs() < 50, "{name}");
                    }
                    K::SlowBleed => {
                        assert!((-1_210..=-590).contains(&day), "{name} {day}");
                        assert!(p.windows(2).all(|w| w[1].1 <= w[0].1), "{name}");
                        assert!(biggest <= 3, "{name} {biggest}");
                    }
                    K::LowerCircuitLock | K::UpperCircuitLock => {
                        let down = kind == K::LowerCircuitLock;
                        let stuck = if down {
                            inst.lower_circuit_paise
                        } else {
                            inst.upper_circuit_paise
                        };
                        let cut = p.iter().position(|x| x.1 == stuck).unwrap();
                        assert!(p[cut..].iter().all(|x| x.1 == stuck), "{name}");
                        assert!(p[cut].0 < s.session.open_ms() + 190 * 60_000, "{name}");
                        let (dead, live) = if down {
                            (Side::Sell, Side::Buy)
                        } else {
                            (Side::Buy, Side::Sell)
                        };
                        assert!(
                            p[cut..].iter().all(|x| !at(*x, dead) && at(*x, live)),
                            "{name}"
                        );
                        assert!(p[..cut].iter().all(|x| at(*x, dead)), "{name}");
                        let traded = |t: &&Tick| {
                            t.symbol == inst.symbol && t.price_paise == stuck && t.volume > 0
                        };
                        assert!(s.ticks.iter().find(traded).is_none(), "{name}");
                    }
                    K::FeedFreeze => {
                        assert!(
                            (44 * 60_000..=76 * 60_000).contains(&gap_ms),
                            "{name} {gap_ms}"
                        );
                        let i = p
                            .windows(2)
                            .position(|w| w[1].0 - w[0].0 == gap_ms)
                            .unwrap();
                        assert!((-830..=-770).contains(&bps(p[i].1, p[i + 1].1)), "{name}");
                        let mid = p[i].0 + gap_ms / 2;
                        assert!(
                            !at((mid, 0), Side::Sell) && !at((mid, 0), Side::Buy),
                            "{name}"
                        );
                        assert!(at(p[i], Side::Sell) && at(p[i + 1], Side::Sell), "{name}");
                    }
                    K::OutOfOrderBurst => {
                        let mut codes = BTreeMap::new();
                        let mut seen = 0;
                        for r in TickSource::new(s.rows(), u64::MAX, 10_000) {
                            match r {
                                Ok(_) => seen += 1,
                                Err(e) => *codes.entry(e.refusal.code).or_insert(0) += 1,
                            }
                        }
                        assert!(codes["TICK_LATE"] >= 20, "{name} {codes:?}");
                        assert_eq!(codes.keys().count(), 2, "{name} {codes:?}");
                        assert!(codes["TICK_DUPLICATE"] >= 1 && seen > 4_000, "{name}");
                    }
                    K::VolatilityStorm => {
                        let small = steps.iter().filter(|b| b.abs() < 40).count();
                        assert!(biggest >= 150 && small * 20 < steps.len(), "{name} {small}");
                        assert!(
                            bps(base, min) >= -1_510 && bps(base, max) <= 1_510,
                            "{name}"
                        );
                    }
                    K::PriceCollapse => {
                        assert_eq!(last, inst.tick_paise, "{name}");
                        let cut = p.iter().position(|x| x.1 < base * 95 / 100).unwrap();
                        let end = p.iter().position(|x| x.1 == last).unwrap();
                        assert!(p[end].0 - p[cut].0 <= 60 * 60_000, "{name}");
                    }
                    K::DeadFlat => {
                        assert!(min == base && max == base, "{name}");
                        assert!(s.ticks.iter().all(|t| t.volume <= 2), "{name}");
                    }
                }
                if kind != K::FeedFreeze && kind != K::OutOfOrderBurst {
                    assert_eq!(gap_ms, 10_000, "{name}");
                }
            }
        }
    }

    #[test]
    fn scenario_limits_are_refused() {
        let ok = spec(ScenarioKind::CalmTrend, 1, 7_900);
        for bad in [
            ScenarioSpec { step_ms: 0, ..ok },
            ScenarioSpec {
                step_ms: 60_001,
                ..ok
            },
            ScenarioSpec { symbols: 0, ..ok },
            ScenarioSpec {
                symbols: 1_000,
                ..ok
            },
            ScenarioSpec {
                symbols: 999,
                step_ms: 1_000,
                ..ok
            },
            ScenarioSpec {
                base_price_paise: 99,
                ..ok
            },
            ScenarioSpec {
                base_price_paise: u64::MAX,
                ..ok
            },
        ] {
            assert_eq!(generate(bad).unwrap_err().code, "SCENARIO_SPEC", "{bad:?}");
        }
        assert!(generate(ScenarioSpec {
            ist_day: u64::MAX,
            ..ok
        })
        .is_err());
        for kind in ScenarioKind::ALL {
            for step_ms in [1_000, 7_777, 60_000] {
                generate(ScenarioSpec {
                    kind,
                    step_ms,
                    ..ok
                })
                .unwrap();
            }
        }
    }

    fn inst(lot: u64) -> Instrument {
        Instrument {
            symbol: "A".into(),
            tick_paise: 5,
            lot,
            lower_circuit_paise: 800,
            upper_circuit_paise: 1_200,
        }
    }

    fn order(id: &str, side: Side, qty: u64, limit_paise: u64) -> OrderIntent {
        OrderIntent {
            client_order_id: id.into(),
            symbol: "A".into(),
            side,
            qty,
            limit_paise,
        }
    }

    /// A matcher that may take 10% of volume, and its opening stamp.
    fn matcher(lot: u64) -> (PaperMatcher, u64) {
        let s = Session::on_day(DAY).unwrap();
        (
            PaperMatcher::new(s, &[inst(lot)], 1_000).unwrap(),
            s.open_ms(),
        )
    }

    fn got(m: &mut PaperMatcher, tick: Tick) -> Vec<(String, u64, u64)> {
        let fills = m.on_tick(&tick).unwrap();
        fills
            .into_iter()
            .map(|f| (f.client_order_id, f.qty, f.price_paise))
            .collect()
    }

    #[test]
    fn no_fill_on_the_tick_that_triggered_the_order() {
        let (mut m, t0) = matcher(1);
        m.submit(order("b", Side::Buy, 5, 1_000), t0).unwrap();
        assert_eq!(got(&mut m, t("A", 900, 1_000, t0)), []);
        assert_eq!(
            got(&mut m, t("A", 950, 1_000, t0 + 1)),
            [("b".into(), 5, 950)]
        );
    }

    #[test]
    fn limits_hold_and_the_price_is_the_tick() {
        let (mut m, t0) = matcher(1);
        m.submit(order("b", Side::Buy, 1, 1_000), t0).unwrap();
        m.submit(order("s", Side::Sell, 1, 1_050), t0).unwrap();
        assert_eq!(got(&mut m, t("A", 1_005, 1_000, t0 + 1)), []);
        assert_eq!(got(&mut m, t("A", 1_045, 1_000, t0 + 2)), []);
        assert_eq!(
            got(&mut m, t("A", 1_000, 1_000, t0 + 3)),
            [("b".into(), 1, 1_000)]
        );
        assert_eq!(
            got(&mut m, t("A", 1_100, 1_000, t0 + 4)),
            [("s".into(), 1, 1_100)]
        );
        assert_eq!(got(&mut m, t("A", 1_100, 1_000, t0 + 5)), []);
        // A sell also fills when the tick only touches its limit.
        m.submit(order("s2", Side::Sell, 1, 1_050), t0).unwrap();
        let want = [("s2".into(), 1, 1_050)];
        assert_eq!(got(&mut m, t("A", 1_050, 1_000, t0 + 6)), want);
    }

    #[test]
    fn all_orders_share_one_part_of_the_volume_in_whole_lots() {
        let (mut m, t0) = matcher(10);
        m.submit(order("1", Side::Buy, 30, 1_000), t0).unwrap();
        m.submit(order("2", Side::Buy, 30, 1_000), t0).unwrap();
        // 10% of 559 is 55: 30 for the first, then 25 cut to 20.
        let want = [("1".into(), 30, 1_000), ("2".into(), 20, 1_000)];
        assert_eq!(got(&mut m, t("A", 1_000, 559, t0 + 1)), want);
        assert_eq!((m.remaining("1"), m.remaining("2")), (None, Some(10)));
        assert_eq!(got(&mut m, t("A", 1_000, 99, t0 + 2)), []);
        assert_eq!(got(&mut m, t("A", 1_000, 0, t0 + 3)), []);
        assert_eq!(m.cancel("2"), Ok(10));
        assert_eq!(m.cancel("2").unwrap_err().code, "ORDER_NOT_OPEN");
        assert_eq!(got(&mut m, t("A", 1_000, 1_000, t0 + 4)), []);
    }

    #[test]
    fn locked_circuit_blocks_the_side_with_no_counterparty() {
        let (mut m, t0) = matcher(1);
        m.submit(order("s", Side::Sell, 1, 800), t0).unwrap();
        assert_eq!(got(&mut m, t("A", 800, 1_000_000, t0 + 1)), []);
        m.submit(order("b", Side::Buy, 1, 800), t0).unwrap();
        assert_eq!(
            got(&mut m, t("A", 800, 1_000_000, t0 + 2)),
            [("b".into(), 1, 800)]
        );
        assert_eq!(
            got(&mut m, t("A", 805, 1_000, t0 + 3)),
            [("s".into(), 1, 805)]
        );
        m.submit(order("b2", Side::Buy, 1, 1_200), t0).unwrap();
        assert_eq!(got(&mut m, t("A", 1_200, 1_000, t0 + 4)), []);
        assert_eq!(
            got(&mut m, t("A", 1_195, 1_000, t0 + 5)),
            [("b2".into(), 1, 1_195)]
        );
    }

    #[test]
    fn no_fills_outside_the_session() {
        let (mut m, t0) = matcher(1);
        let close = m.session.close_ms();
        m.submit(order("b", Side::Buy, 9, 1_000), t0).unwrap();
        assert_eq!(got(&mut m, t("A", 900, 10, t0 - 1)), []);
        assert_eq!(
            got(&mut m, t("A", 900, 10, close - 1)),
            [("b".into(), 1, 900)]
        );
        assert_eq!(got(&mut m, t("A", 900, 10, close)), []);
        let late = m.submit(order("c", Side::Buy, 1, 1_000), close);
        assert_eq!(late.unwrap_err().code, "ORDER_SESSION");
    }

    #[test]
    fn bad_orders_ticks_and_config_are_refused() {
        let (mut m, t0) = matcher(10);
        m.submit(order("x", Side::Buy, 10, 1_000), t0).unwrap();
        let mut other = order("y", Side::Buy, 10, 1_000);
        other.symbol = "B".into();
        for (o, code) in [
            (order("x", Side::Buy, 10, 1_000), "ORDER_ID"),
            (order("", Side::Buy, 10, 1_000), "ORDER_ID"),
            (order("y", Side::Buy, 0, 1_000), "ORDER_QTY"),
            (order("y", Side::Buy, 15, 1_000), "ORDER_QTY"),
            (order("y", Side::Buy, 10, 1_001), "ORDER_TICK"),
            (order("y", Side::Buy, 10, 795), "ORDER_BAND"),
            (order("y", Side::Buy, 10, 1_205), "ORDER_BAND"),
            (other, "ORDER_SYMBOL"),
        ] {
            assert_eq!(m.submit(o, t0).unwrap_err().code, code);
        }
        // A filled id stays used, so a retry cannot buy twice.
        assert_eq!(got(&mut m, t("A", 1_000, 1_000, t0 + 5)).len(), 1);
        assert!(m.submit(order("x", Side::Buy, 10, 1_000), t0).is_err());
        let mut full = m.clone();
        for n in 1..MAX_PAPER_ORDERS {
            let o = order(&n.to_string(), Side::Buy, 10, 1_000);
            full.submit(o, t0).unwrap();
        }
        let over = full.submit(order("y", Side::Buy, 10, 1_000), t0);
        assert_eq!(over.unwrap_err().code, "ORDER_CAP");
        for (tick, code) in [
            (t("A", 1_000, 1_000, t0 + 5), "TICK_NOT_NEWER"),
            (t("A", 1_000, 1_000, t0 + 4), "TICK_NOT_NEWER"),
            (t("A", 1_205, 1_000, t0 + 6), "TICK_BAND"),
            (t("A", 795, 1_000, t0 + 6), "TICK_BAND"),
            (t("B", 1_000, 1_000, t0 + 6), "TICK_SYMBOL"),
        ] {
            assert_eq!(m.on_tick(&tick).unwrap_err().code, code);
        }
        let s = m.session;
        assert!(PaperMatcher::new(s, &[], 0).is_err());
        assert!(PaperMatcher::new(s, &[], 10_001).is_err());
        assert!(PaperMatcher::new(s, &[inst(0)], 1).is_err());
        assert!(PaperMatcher::new(s, &[inst(1), inst(1)], 1).is_err());
    }

    #[test]
    fn matcher_and_scenario_hints_agree() {
        for kind in ScenarioKind::ALL {
            let s = generate(spec(kind, 5, 7_900)).unwrap();
            let mut m = PaperMatcher::new(s.session, &s.instruments, 100).unwrap();
            for (i, side) in [
                (0, Side::Buy),
                (0, Side::Sell),
                (1, Side::Buy),
                (1, Side::Sell),
            ] {
                let inst = &s.instruments[i];
                let (limit_paise, id) = match side {
                    Side::Buy => (inst.upper_circuit_paise, format!("b{i}")),
                    Side::Sell => (inst.lower_circuit_paise, format!("s{i}")),
                };
                let symbol = inst.symbol.clone();
                let o = OrderIntent {
                    client_order_id: id,
                    symbol,
                    side,
                    qty: 1 << 40,
                    limit_paise,
                };
                m.submit(o, s.session.open_ms()).unwrap();
            }
            let mut fills = 0;
            for seen in TickSource::new(s.rows(), u64::MAX, 0).flatten() {
                for f in m.on_tick(&seen.tick).unwrap() {
                    assert!(s.can_fill(&f.symbol, f.side, f.ts_ms), "{kind:?} {f:?}");
                    assert!(f.qty <= seen.tick.volume / 100);
                    fills += 1;
                }
            }
            assert_eq!(fills == 0, kind == ScenarioKind::DeadFlat, "{kind:?}");
        }
    }

    #[test]
    fn a_stop_in_a_gap_fills_far_below_and_a_locked_exit_never_fills() {
        for (kind, sold) in [
            (ScenarioKind::GapDown, true),
            (ScenarioKind::LowerCircuitLock, false),
        ] {
            let s = generate(spec(kind, 3, 7_900)).unwrap();
            let i = s.instruments[0].clone();
            let stop = if sold { 7_800 } else { i.lower_circuit_paise };
            let mut m = PaperMatcher::new(s.session, std::slice::from_ref(&i), 1_000).unwrap();
            let mut sent = false;
            let mut fill = None;
            for tick in s.ticks.iter().filter(|t| t.symbol == i.symbol) {
                fill = m.on_tick(tick).unwrap().pop().or(fill);
                if !sent && tick.price_paise <= stop {
                    sent = true;
                    let mut o = order("exit", Side::Sell, 1, i.lower_circuit_paise);
                    o.symbol = i.symbol.clone();
                    m.submit(o, tick.ts_ms).unwrap();
                }
            }
            assert!(sent);
            assert_eq!(fill.is_some(), sold);
            assert!(fill.is_none_or(|f| f.price_paise < stop * 70 / 100));
        }
    }
}
