//! Last prices and 1-minute bars, and the frozen snapshot agents work from.

use crate::tradecore::calc::{Snapshot, Unit};
use crate::tradecore::types::{Instrument, Refusal, Tick};
use std::collections::BTreeMap;

const MINUTE: u64 = 60_000;
const MAX_BARS: usize = 400;
const SNAPSHOT_BARS: usize = 60;
const RECENT: usize = 64;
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

#[derive(Debug, Clone)]
pub struct Series {
    pub last: Tick,
    pub open: u64,
    pub high: u64,
    pub low: u64,
    pub volume: u64,
    pub bars: Vec<Bar>,
    pub recent: Vec<u64>,
}

#[derive(Debug, Default)]
pub struct Market(pub BTreeMap<String, Series>);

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
        });
        if t.ts_ms <= s.last.ts_ms {
            return false;
        }
        (s.last.price_paise, s.last.volume, s.last.ts_ms) = (p, t.volume, t.ts_ms);
        s.high = s.high.max(p);
        s.low = s.low.min(p);
        s.volume = s.volume.saturating_add(t.volume);
        match s.bars.last_mut().filter(|b| b.minute_ms == minute_ms) {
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
        true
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
            let recent = s.recent.iter().map(|p| i128::from(*p)).collect();
            series.push((name("ticks"), Unit::Paise, recent));
        }
        Snapshot::new(now_ms, fields, series)
    }
}
