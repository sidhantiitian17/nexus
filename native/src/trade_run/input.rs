//! Where ticks come from. Replay and synthetic sources carry their own clock.

use crate::feed::FeedTick;
use crate::tradecore::exec::session::ist;
use crate::tradecore::replay::{self, Row, ScenarioKind, ScenarioSpec, TickSource};
use crate::tradecore::types::{Instrument, Tick};
use crate::upstox_live::candles::Candle;
use crate::upstox_live::{self, UpstoxConfig, UpstoxLive};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

pub trait TickInput {
    /// `None` means nothing yet; see `ended`.
    fn poll(&mut self, wait_ms: u64) -> Option<Result<FeedTick, String>>;
    fn instruments(&self) -> Vec<Instrument>;
    /// Market time now, in epoch milliseconds. It never goes back.
    fn now_ms(&mut self) -> u64;
    fn ended(&self) -> bool {
        false
    }
    /// Ticks from before the restart point, for charts only.
    fn history(&mut self) -> Vec<Tick> {
        Vec::new()
    }
    /// Price history from the exchange that is new since the last call.
    fn candles(&mut self) -> Vec<Candle> {
        Vec::new()
    }
    /// Something the person should read, once.
    fn note(&mut self) -> Option<String> {
        None
    }
}

/// Milliseconds since boot, counting time asleep. Unlike the wall clock it does
/// not jump when the time is corrected.
fn boot_ms() -> u64 {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `t` is a valid timespec for the kernel to write.
    if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut t) } != 0 {
        return 0;
    }
    t.tv_sec as u64 * 1_000 + t.tv_nsec as u64 / 1_000_000
}

/// Wall time read once, then carried forward by the boot clock.
pub struct LiveClock {
    wall: u64,
    boot: u64,
}

impl LiveClock {
    pub fn start() -> Self {
        let wall = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        Self {
            wall,
            boot: boot_ms(),
        }
    }
    pub fn now_ms(&self) -> u64 {
        self.wall + boot_ms().saturating_sub(self.boot)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speed {
    Times(u64),
    Max,
}

/// Recorded or generated rows, paced by a clock of their own.
pub struct Paced {
    ticks: TickSource,
    list: Vec<Instrument>,
    before: Vec<Tick>,
    speed: Speed,
    start_ms: u64,
    started: Instant,
    last_ms: u64,
}

impl Paced {
    /// `after_ms`: rows up to this market time were handled before a restart.
    pub fn new(rows: Vec<Row>, list: Vec<Instrument>, speed: Speed, after_ms: u64) -> Self {
        let mut before = Vec::new();
        let mut newest = 0;
        let mut rest = Vec::new();
        for row in rows {
            if let Ok(t) = &row.item {
                newest = newest.max(t.ts_ms);
            }
            match row.item {
                Ok(t) if newest <= after_ms => before.push(t),
                Err(_) if newest <= after_ms && after_ms > 0 => {}
                item => rest.push(Row { item, ..row }),
            }
        }
        let ticks = TickSource::new(rest, 0, 2_000);
        let start_ms = after_ms.max(ticks.peek_ts_ms().unwrap_or(0));
        Self {
            ticks,
            list,
            before,
            speed,
            start_ms,
            started: Instant::now(),
            last_ms: start_ms,
        }
    }

    /// `replay:<csv>`. The file has no exchange facts, so they are assumed: lot
    /// 1, the usual tick, and a 20% band round the first price. The recorded
    /// day is moved to `day`; times of day stay as they were.
    pub fn from_csv(
        text: &str,
        only: &[String],
        day: u64,
        speed: Speed,
        after: u64,
    ) -> Result<Self, String> {
        let mut rows = replay::parse_ticks_csv(text).map_err(|r| r.code.to_string())?;
        let mut recorded = None;
        for t in rows.iter_mut().filter_map(|r| r.item.as_mut().ok()) {
            let (d, _) = ist(t.ts_ms).ok_or("TRADE_SOURCE_DAYS: a time is out of range")?;
            if *recorded.get_or_insert(d) != d {
                return Err("TRADE_SOURCE_DAYS: one file must hold one day".into());
            }
            let moved = i128::from(t.ts_ms) + (i128::from(day) - i128::from(d)) * 86_400_000;
            t.ts_ms = u64::try_from(moved).map_err(|_| "TRADE_SOURCE_DAYS: out of range")?;
        }
        let wanted = |s: &String| only.is_empty() || only.contains(s);
        rows.retain(|r| r.item.as_ref().map_or(true, |t| wanted(&t.symbol)));
        let mut seen = BTreeSet::new();
        let mut list = Vec::new();
        for t in rows.iter().filter_map(|r| r.item.as_ref().ok()) {
            if t.price_paise == 0 || !seen.insert(t.symbol.clone()) {
                continue;
            }
            let tick = if t.price_paise < 25_000 { 1 } else { 5 };
            list.push(Instrument {
                symbol: t.symbol.clone(),
                tick_paise: tick,
                lot: 1,
                lower_circuit_paise: (t.price_paise / 10 * 8).div_ceil(tick).max(1) * tick,
                upper_circuit_paise: t.price_paise.saturating_mul(12) / 10 / tick * tick,
            });
        }
        if list.is_empty() {
            return Err("TRADE_SOURCE_EMPTY".into());
        }
        Ok(Self::new(rows, list, speed, after))
    }

    /// `synthetic:<scenario>:<seed>` on a given IST day.
    pub fn synthetic(
        spec: ScenarioSpec,
        only: &[String],
        speed: Speed,
        after: u64,
    ) -> Result<Self, String> {
        let s = replay::generate(spec).map_err(|r| r.code.to_string())?;
        let mut rows = s.rows();
        let mut list = s.instruments;
        if !only.is_empty() {
            rows.retain(|r| r.item.as_ref().is_ok_and(|t| only.contains(&t.symbol)));
            list.retain(|i| only.contains(&i.symbol));
        }
        if list.is_empty() {
            return Err("TRADE_SOURCE_EMPTY".into());
        }
        Ok(Self::new(rows, list, speed, after))
    }
}

pub fn scenario(name: &str) -> Option<ScenarioKind> {
    ScenarioKind::ALL.into_iter().find(|k| k.name() == name)
}

impl TickInput for Paced {
    fn poll(&mut self, wait_ms: u64) -> Option<Result<FeedTick, String>> {
        if let Some(next) = self.ticks.peek_ts_ms() {
            let now = match self.speed {
                Speed::Max => next.max(self.last_ms),
                Speed::Times(_) => self.now_ms(),
            };
            if next > now {
                let Speed::Times(n) = self.speed else {
                    return None;
                };
                let left = (next - now).div_ceil(n.max(1));
                std::thread::sleep(Duration::from_millis(left.min(wait_ms)));
                return None;
            }
            self.last_ms = now;
            self.ticks.advance_to(now);
        }
        Some(match self.ticks.next()? {
            Ok(seen) => Ok(FeedTick {
                symbol: seen.tick.symbol,
                price_minor: seen.tick.price_paise,
                volume: seen.tick.volume,
                exchange_ts_ms: seen.tick.ts_ms,
            }),
            Err(e) => Err(e.refusal.code.to_string()),
        })
    }

    fn instruments(&self) -> Vec<Instrument> {
        self.list.clone()
    }

    fn now_ms(&mut self) -> u64 {
        if let Speed::Times(n) = self.speed {
            let gone = self.started.elapsed().as_millis() as u64;
            let now = self.start_ms.saturating_add(gone.saturating_mul(n));
            self.last_ms = self.last_ms.max(now);
        }
        self.last_ms
    }

    fn ended(&self) -> bool {
        self.ticks.peek_ts_ms().is_none()
    }

    fn history(&mut self) -> Vec<Tick> {
        std::mem::take(&mut self.before)
    }
}

struct Upstox {
    live: UpstoxLive,
    clock: LiveClock,
}

impl TickInput for Upstox {
    fn poll(&mut self, wait_ms: u64) -> Option<Result<FeedTick, String>> {
        let got = self.live.poll(wait_ms);
        if self.live.health().stopped.is_some() && matches!(got, Some(Err(_))) {
            // A stopped source answers at once; keep the main loop's pace.
            std::thread::sleep(std::time::Duration::from_millis(wait_ms.min(1_000)));
        }
        got
    }
    fn instruments(&self) -> Vec<Instrument> {
        self.live.instruments()
    }
    fn now_ms(&mut self) -> u64 {
        self.clock.now_ms()
    }
    fn candles(&mut self) -> Vec<Candle> {
        self.live.candles()
    }
    fn note(&mut self) -> Option<String> {
        self.live.note()
    }
}

/// Live prices, read only. The message layout is not confirmed by a page we
/// could read, so a run starts only after the self check has matched live
/// prices with the documented quote.
pub fn upstox(symbols: &[String]) -> Result<Box<dyn TickInput>, String> {
    let dir = crate::secret::secrets_dir();
    println!("Upstox ka live data jaanch raha hoon (30 second tak)...");
    let check = upstox_live::self_check(symbols, UpstoxConfig::from_vault(&dir)?, 30);
    if !check.ok {
        return Err(format!("UPSTOX_CHECK_FAILED: {}", check.lines.join("; ")));
    }
    let live = UpstoxLive::connect(symbols, UpstoxConfig::from_vault(&dir)?)?;
    live.watch_candles()?;
    Ok(Box::new(Upstox {
        live,
        clock: LiveClock::start(),
    }))
}
