//! Last prices and 1-minute bars, and the frozen snapshot agents work from.

use crate::tradecore::calc::{Snapshot, Unit};
use crate::tradecore::exec::session::ist;
use crate::tradecore::types::{Instrument, Refusal, Tick};
use crate::upstox_live::candles::Candle;
use std::collections::BTreeMap;

const MINUTE: u64 = 60_000;
const MAX_BARS: usize = 400;
const SNAPSHOT_BARS: usize = 60;
const RECENT: usize = 64;
const MAX_DAYS: usize = 30;
/// Keeps a snapshot well inside the calculator's entry limit.
pub const MAX_SNAPSHOT_SYMBOLS: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bar {
    pub minute_ms: u64,
    pub open: u64,
    pub high: u64,
    pub low: u64,
    pub close: u64,
    pub volume: u64,
}

impl Bar {
    fn of(c: &Candle) -> Self {
        Self {
            minute_ms: c.start_ms,
            open: c.open,
            high: c.high,
            low: c.low,
            close: c.close,
            volume: c.volume,
        }
    }
}

/// What the exchange says about one stock, whether or not a tick has come.
#[derive(Debug, Default)]
struct Told {
    /// Today, by start of the minute. The last one may still be growing.
    minutes: BTreeMap<u64, Bar>,
    /// Earlier days, by start of the day.
    days: BTreeMap<u64, Bar>,
    /// A minute that starts before this is finished.
    done_before: u64,
}

#[derive(Debug, Clone)]
pub struct Series {
    pub last: Tick,
    pub open: u64,
    pub high: u64,
    pub low: u64,
    pub volume: u64,
    pub bars: Vec<Bar>,
    pub recent: Vec<u64>,
    /// The day's figures cover the whole day so far, not only what was seen.
    pub whole_day: bool,
}

#[derive(Debug, Default)]
pub struct Market(pub BTreeMap<String, Series>, BTreeMap<String, Told>);

impl Market {
    /// False for a late or repeated tick, which changes nothing.
    pub fn note(&mut self, t: &Tick) -> bool {
        let (p, minute_ms) = (t.price_paise, t.ts_ms / MINUTE * MINUTE);
        let s = self.0.entry(t.symbol.clone()).or_insert_with(|| Series {
            last: Tick {
                ts_ms: 0,
                ..t.clone()
            },
            open: p,
            high: p,
            low: p,
            volume: 0,
            bars: Vec::new(),
            recent: Vec::new(),
            whole_day: false,
        });
        let first = s.last.ts_ms == 0;
        if t.ts_ms <= s.last.ts_ms {
            return false;
        }
        (s.last.price_paise, s.last.volume, s.last.ts_ms) = (p, t.volume, t.ts_ms);
        s.high = s.high.max(p);
        s.low = s.low.min(p);
        // The exchange has already counted this trade in a finished minute.
        let told = self.1.get(&t.symbol);
        let counted = told
            .is_some_and(|h| minute_ms < h.done_before && h.minutes.contains_key(&minute_ms))
            || s.bars.last().is_some_and(|b| b.minute_ms > minute_ms);
        if !counted {
            s.volume = s.volume.saturating_add(t.volume);
        }
        match s.bars.last_mut().filter(|b| b.minute_ms == minute_ms) {
            _ if counted => {}
            Some(b) => {
                b.high = b.high.max(p);
                b.low = b.low.min(p);
                b.close = p;
                b.volume = b.volume.saturating_add(t.volume);
            }
            None => {
                if s.bars.len() >= MAX_BARS {
                    s.bars.remove(0);
                }
                s.bars.push(Bar {
                    minute_ms,
                    open: p,
                    high: p,
                    low: p,
                    close: p,
                    volume: t.volume,
                });
            }
        }
        if s.recent.len() >= RECENT {
            s.recent.remove(0);
        }
        s.recent.push(p);
        if first && told.is_some() {
            self.merge_candles();
        }
        true
    }

    /// Keeps a candle of `day` or an earlier day; `merge_candles` uses them.
    pub fn take_candle(&mut self, c: &Candle, day: u64, now_ms: u64) {
        let of = ist(c.start_ms).map(|d| d.0);
        let told = self.1.entry(c.symbol.clone()).or_default();
        told.done_before = told.done_before.max(now_ms / MINUTE * MINUTE);
        if !c.sane() || c.start_ms > now_ms {
            return;
        }
        if c.daily && of.is_some_and(|d| d < day) {
            told.days.insert(c.start_ms, Bar::of(c));
            while told.days.len() > MAX_DAYS {
                told.days.pop_first();
            }
        } else if !c.daily && of == Some(day) && c.start_ms.is_multiple_of(MINUTE) {
            told.minutes.insert(c.start_ms, Bar::of(c));
        }
    }

    /// Finished minutes come from the exchange; the running one, and any that
    /// the exchange has not sent, stay as seen in the ticks.
    pub fn merge_candles(&mut self) {
        for (symbol, told) in &self.1 {
            let Some(s) = self.0.get_mut(symbol) else {
                continue;
            };
            let Some(first) = told.minutes.values().next() else {
                continue;
            };
            let mut bars: BTreeMap<u64, Bar> = s.bars.iter().map(|b| (b.minute_ms, *b)).collect();
            for (at, c) in &told.minutes {
                bars.entry(*at)
                    .and_modify(|b| {
                        if *at < told.done_before {
                            *b = *c;
                        } else {
                            b.open = c.open;
                            b.high = b.high.max(c.high);
                            b.low = b.low.min(c.low);
                            b.volume = b.volume.max(c.volume);
                        }
                    })
                    .or_insert(*c);
            }
            s.high = bars.values().map(|b| b.high).fold(s.high, u64::max);
            s.low = bars.values().map(|b| b.low).fold(s.low, u64::min);
            s.volume = bars.values().fold(0, |v, b| v.saturating_add(b.volume));
            s.open = first.open;
            s.whole_day = true;
            let skip = bars.len().saturating_sub(MAX_BARS);
            s.bars = bars.into_values().skip(skip).collect();
        }
    }

    /// Earlier days, oldest first.
    pub fn days(&self, symbol: &str) -> Vec<Bar> {
        let told = self.1.get(symbol);
        told.map_or(Vec::new(), |h| h.days.values().copied().collect())
    }

    pub fn last(&self, symbol: &str) -> Option<&Tick> {
        self.0.get(symbol).map(|s| &s.last)
    }

    /// Freezes the named symbols and the account fields.
    pub fn freeze(
        &self,
        now_ms: u64,
        list: &[&Instrument],
        account: &[(&str, i128)],
    ) -> Result<Snapshot, Refusal> {
        let mut fields: Vec<(String, i128, Unit)> = (account.iter())
            .map(|(n, v)| (format!("ACCOUNT.{n}"), *v, Unit::Paise))
            .collect();
        let mut series = Vec::new();
        for i in list {
            let Some(s) = self.0.get(&i.symbol) else {
                continue;
            };
            let name = |f: &str| format!("{}.{f}", i.symbol);
            for (f, v, unit) in [
                ("ltp", s.last.price_paise, Unit::Paise),
                ("day_open", s.open, Unit::Paise),
                ("day_high", s.high, Unit::Paise),
                ("day_low", s.low, Unit::Paise),
                ("tick", i.tick_paise, Unit::Paise),
                ("lower_circuit", i.lower_circuit_paise, Unit::Paise),
                ("upper_circuit", i.upper_circuit_paise, Unit::Paise),
                ("day_volume", s.volume, Unit::Shares),
                ("lot", i.lot, Unit::Shares),
            ] {
                fields.push((name(f), i128::from(v), unit));
            }
            let bars = &s.bars[s.bars.len().saturating_sub(SNAPSHOT_BARS)..];
            let pick = |f: fn(&Bar) -> u64| bars.iter().map(|b| i128::from(f(b))).collect();
            series.push((name("closes"), Unit::Paise, pick(|b| b.close)));
            series.push((name("highs"), Unit::Paise, pick(|b| b.high)));
            series.push((name("lows"), Unit::Paise, pick(|b| b.low)));
            series.push((name("volumes"), Unit::Shares, pick(|b| b.volume)));
            let days = self.days(&i.symbol);
            if let Some(last) = days.last() {
                let pick = |f: fn(&Bar) -> u64| days.iter().map(|b| i128::from(f(b))).collect();
                fields.push((name("prev_close"), i128::from(last.close), Unit::Paise));
                series.push((name("daily_closes"), Unit::Paise, pick(|b| b.close)));
                series.push((name("daily_highs"), Unit::Paise, pick(|b| b.high)));
                series.push((name("daily_lows"), Unit::Paise, pick(|b| b.low)));
                series.push((name("daily_volumes"), Unit::Shares, pick(|b| b.volume)));
            }
            let recent = s.recent.iter().map(|p| i128::from(*p)).collect();
            series.push((name("ticks"), Unit::Paise, recent));
        }
        Snapshot::new(now_ms, fields, series)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 20_810; // 23 Dec 2026
    const OPEN: u64 = 1_797_997_500_000; // 09:15 IST

    fn candle(minute: u64, ohlcv: [u64; 5]) -> Candle {
        let [open, high, low, close, volume] = ohlcv;
        Candle {
            symbol: "IDEA".into(),
            daily: false,
            start_ms: OPEN + minute * MINUTE,
            open,
            high,
            low,
            close,
            volume,
        }
    }

    fn tick(minute: u64, sec: u64, price_paise: u64, volume: u64) -> Tick {
        Tick {
            symbol: "IDEA".into(),
            price_paise,
            volume,
            ts_ms: OPEN + minute * MINUTE + sec * 1_000,
        }
    }

    /// Engine started at 9:45: ticks alone would call 1,080 the open.
    #[test]
    fn a_late_start_still_knows_the_real_open_high_low_and_volume() {
        for candles_first in [true, false] {
            let mut m = Market::default();
            let now = OPEN + 30 * MINUTE + 20_000;
            let feed = |m: &mut Market| {
                assert!(m.note(&tick(30, 10, 1_080, 5)));
                assert!(m.note(&tick(30, 15, 1_082, 5)));
            };
            let told = |m: &mut Market| {
                for c in [
                    candle(0, [1_100, 1_125, 1_095, 1_110, 90_000]),
                    candle(1, [1_110, 1_111, 1_060, 1_070, 50_000]),
                    candle(30, [1_079, 1_081, 1_079, 1_080, 400]), // still growing
                ] {
                    m.take_candle(&c, DAY, now);
                }
                m.merge_candles();
            };
            if candles_first {
                told(&mut m);
                feed(&mut m);
            } else {
                feed(&mut m);
                told(&mut m);
            }
            let s = &m.0["IDEA"];
            assert!(s.whole_day);
            assert_eq!((s.open, s.high, s.low), (1_100, 1_125, 1_060));
            assert!((140_400..=140_410).contains(&s.volume), "{}", s.volume);
            assert_eq!(s.bars.len(), 3);
            assert_eq!(s.last.price_paise, 1_082, "the last price is a tick's");
            assert_eq!((s.bars[2].high, s.bars[2].close), (1_082, 1_082));
        }
    }

    #[test]
    fn a_finished_minute_is_the_exchange_one_and_is_not_counted_twice() {
        let mut m = Market::default();
        m.note(&tick(0, 10, 1_080, 5));
        m.note(&tick(0, 50, 1_085, 5));
        m.note(&tick(1, 2, 1_084, 5));
        let now = OPEN + MINUTE + 6_000;
        m.take_candle(&candle(0, [1_079, 1_090, 1_078, 1_086, 7_000]), DAY, now);
        m.merge_candles();
        let s = &m.0["IDEA"];
        assert_eq!((s.bars[0].volume, s.bars[0].close), (7_000, 1_086));
        assert_eq!((s.high, s.low, s.volume), (1_090, 1_078, 7_005));
        m.merge_candles();
        assert_eq!(m.0["IDEA"].volume, 7_005);
        // The next tick goes on from there.
        m.note(&tick(1, 9, 1_091, 5));
        assert_eq!((m.0["IDEA"].high, m.0["IDEA"].volume), (1_091, 7_010));
    }

    #[test]
    fn earlier_days_are_fields_and_nothing_from_another_day_counts_as_today() {
        let mut m = Market::default();
        m.note(&tick(0, 10, 1_080, 5));
        let day = |back: u64, close: u64| Candle {
            daily: true,
            start_ms: OPEN - 555 * MINUTE - back * 86_400_000,
            ..candle(0, [close, close, close, close, 1_000])
        };
        let mut yesterday = candle(0, [900, 2_000, 1, 950, 9]);
        yesterday.start_ms -= 86_400_000;
        for c in [day(1, 1_070), day(2, 1_060), day(0, 5_000), yesterday] {
            m.take_candle(&c, DAY, OPEN + 20_000);
        }
        // Not sane, and from the future.
        m.take_candle(&candle(0, [10, 5, 20, 10, 1]), DAY, OPEN + 20_000);
        m.take_candle(&candle(9, [9, 9, 9, 9, 1]), DAY, OPEN + 20_000);
        m.merge_candles();
        let s = &m.0["IDEA"];
        assert_eq!((s.high, s.low, s.whole_day), (1_080, 1_080, false));
        let i = Instrument {
            symbol: "IDEA".into(),
            tick_paise: 1,
            lot: 1,
            lower_circuit_paise: 900,
            upper_circuit_paise: 1_300,
        };
        let snap = m.freeze(OPEN + 20_000, &[&i], &[]).unwrap();
        assert_eq!(snap.get("IDEA.prev_close").unwrap().2, [1_070]);
        assert_eq!(snap.get("IDEA.daily_closes").unwrap().2, [1_060, 1_070]);
    }
}
