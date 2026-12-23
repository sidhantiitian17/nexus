//! Price history from the exchange, read only: today's 1-minute candles, looked
//! at again every minute, and the last daily candles.
//!
//! The live feed names only the last quantity, so volumes added up from ticks
//! are too low. A finished candle has the whole minute.

use super::wire::{self, RATE_LIMITED, TOKEN_REFUSED};
use super::{proto, Ctx};
use crate::trade_run::text::iso;
use crate::tradecore::exec::session::{day_number, hm, ist, CLOSE_MS, OPEN_MS};
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const BAD: &str = "UPSTOX_CANDLE_BAD";
/// Calendar days to ask for; about 30 of them are trading days.
const DAYS_BACK: u64 = 45;
/// A minute's candle is asked for this long after the minute has ended.
const SETTLE_MS: u64 = 5_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candle {
    pub symbol: String,
    /// A whole day; otherwise one minute.
    pub daily: bool,
    pub start_ms: u64,
    pub open: u64,
    pub high: u64,
    pub low: u64,
    pub close: u64,
    pub volume: u64,
}

impl Candle {
    pub fn sane(&self) -> bool {
        self.low > 0
            && self.low <= self.open.min(self.close)
            && self.high >= self.open.max(self.close)
    }
}

/// `2025-01-01T09:15:00+05:30` only: any other offset is a change we must see.
fn stamp(v: &Value) -> Option<u64> {
    let s = v.as_str()?.strip_suffix("+05:30")?;
    let shape = |i: usize, b: u8| match i {
        4 | 7 => b == b'-',
        10 => b == b'T',
        13 | 16 => b == b':',
        _ => b.is_ascii_digit(),
    };
    if s.len() != 19 || !s.bytes().enumerate().all(|(i, b)| shape(i, b)) {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s[r].parse::<u32>().ok();
    let day = day_number(n(0..4)?, n(5..7)?, n(8..10)?)?;
    let (h, m, sec) = (n(11..13)?, n(14..16)?, n(17..19)?);
    if h > 23 || m > 59 || sec > 59 {
        return None;
    }
    let local = day * 86_400_000 + hm(h.into(), m.into()) + u64::from(sec) * 1_000;
    local.checked_sub(hm(5, 30))
}

/// One odd row refuses the whole reply: a history with holes would look whole.
pub(super) fn parse(reply: &Value, symbol: &str, daily: bool) -> Result<Vec<Candle>, String> {
    let rows = reply["data"]["candles"].as_array().ok_or(BAD)?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let price = |i: usize| proto::paise(row[i].as_f64().ok_or(BAD)?).map_err(|_| BAD);
        let c = Candle {
            symbol: symbol.to_string(),
            daily,
            start_ms: stamp(&row[0]).ok_or(BAD)?,
            open: price(1)?,
            high: price(2)?,
            low: price(3)?,
            close: price(4)?,
            volume: row[5].as_u64().ok_or(BAD)?,
        };
        if !c.sane() {
            return Err(BAD.into());
        }
        out.push(c);
    }
    out.sort_by_key(|c| c.start_ms);
    Ok(out)
}

fn wall_ms() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |d| d.as_millis() as u64)
}

impl Ctx {
    fn fetch(&self, key: &str, symbol: &str, days: Option<u64>) -> Result<Vec<Candle>, String> {
        let (path, to, from) = match days {
            Some(today) => (wire::PATH_DAYS, iso(today - 1), iso(today - DAYS_BACK)),
            None => (wire::PATH_MINUTES, String::new(), String::new()),
        };
        let all = [("{key}", key), ("{to}", &to), ("{from}", &from)];
        let used = if days.is_some() { &all[..] } else { &all[..1] };
        let stop = &self.shared.stop;
        let reply = self.net.api_get(path, used, &self.token, stop)?;
        parse(&reply, symbol, days.is_some())
    }

    /// Runs beside the feed until it stops. Trouble here never touches prices:
    /// the person is told, and the next round tries again.
    pub(super) fn watch_candles(&self, every: Duration) {
        let mut sent: BTreeMap<(String, bool, u64), Candle> = BTreeMap::new();
        let mut whole: BTreeMap<String, bool> = BTreeMap::new();
        let mut today = 0;
        let mut said = String::new();
        while !self.stopped() {
            let Some((day, at)) = ist(wall_ms()) else {
                return;
            };
            if day != today {
                (today, sent, whole) = (day, BTreeMap::new(), BTreeMap::new());
            }
            // Outside market hours today's candles do not change any more.
            let open = (OPEN_MS..CLOSE_MS + 5 * 60_000).contains(&at);
            let (mut good, mut why) = (0, None);
            for (symbol, l) in &self.listed {
                if self.stopped() {
                    return;
                }
                let has_days = whole.get(symbol).copied();
                if has_days == Some(true) && !open {
                    good += 1;
                    continue;
                }
                let days = match has_days {
                    Some(true) => Ok(Vec::new()),
                    _ => self.fetch(&l.key, symbol, Some(day)),
                };
                let minutes = self.fetch(&l.key, symbol, None);
                good += usize::from(days.is_ok() && minutes.is_ok());
                whole.insert(symbol.clone(), days.is_ok() && minutes.is_ok());
                let mut fresh = Vec::new();
                for part in [days, minutes] {
                    match part {
                        Ok(rows) => fresh.extend(rows),
                        Err(code) => why = Some(code),
                    }
                }
                fresh.retain(|c| {
                    let id = (c.symbol.clone(), c.daily, c.start_ms);
                    sent.insert(id, c.clone()).as_ref() != Some(c)
                });
                self.with(|st| st.candles.extend(fresh));
                if matches!(why.as_deref(), Some(TOKEN_REFUSED | RATE_LIMITED)) {
                    break;
                }
            }
            let all = self.listed.len();
            let words = match &why {
                None => format!("Asli purane bhaav mil gaye: {good} stock."),
                Some(code) => format!(
                    "Purane bhaav {all} mein se sirf {good} stock ke mile ({code}). Baaki ke liye agent wahi bhaav dekhega jo engine ne khud dekhe. Trading par asar nahi."
                ),
            };
            if words != said {
                self.with(|st| st.notes.push_back(words.clone()));
                said = words;
            }
            // Asking again with a refused token would only hammer the server.
            if why.as_deref() == Some(TOKEN_REFUSED) {
                return;
            }
            let end = std::time::Instant::now()
                + every.min(Duration::from_millis(
                    60_000 - wall_ms() % 60_000 + SETTLE_MS,
                ));
            while std::time::Instant::now() < end && !self.stopped() {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}
