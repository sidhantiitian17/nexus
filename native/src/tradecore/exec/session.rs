//! NSE equity session from epoch milliseconds. IST is a fixed UTC+05:30 with no
//! daylight saving, so this is plain integer maths and never reads a clock.

use super::super::types::Refusal;

const DAY_MS: u64 = 86_400_000;
const IST_OFFSET_MS: u64 = 19_800_000;
const PRE_OPEN_MS: u64 = hm(9, 0);
pub const OPEN_MS: u64 = hm(9, 15);
pub const CLOSE_MS: u64 = hm(15, 30);

/// Milliseconds after IST midnight.
pub const fn hm(hour: u64, minute: u64) -> u64 {
    (hour * 60 + minute) * 60_000
}

/// Every window is half-open: it includes its start and excludes its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Closed,
    /// 09:00 to 09:15: no orders of any kind.
    PreOpen,
    /// New buys allowed.
    Entry,
    /// Past the last entry time: only exits.
    ExitOnly,
    /// We sell what is held, so nothing waits for the broker's square-off.
    Flatten,
}

impl Phase {
    pub fn market_open(self) -> bool {
        matches!(self, Phase::Entry | Phase::ExitOnly | Phase::Flatten)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    last_entry_ms: u64,
    flatten_ms: u64,
    /// Day numbers, sorted, so the hot path never does calendar maths.
    holidays: Vec<u64>,
}

impl Session {
    /// Times are milliseconds after IST midnight, see `hm`.
    pub fn new(
        last_entry_ms: u64,
        flatten_ms: u64,
        holidays: &[(u32, u32, u32)],
    ) -> Result<Self, Refusal> {
        if last_entry_ms <= OPEN_MS || flatten_ms < last_entry_ms || flatten_ms >= CLOSE_MS {
            return Err(Refusal::new(
                "SESSION_TIMES_INVALID",
                "need 09:15 < last entry <= flatten < 15:30 IST",
            ));
        }
        let mut days = Vec::with_capacity(holidays.len());
        for &(y, m, d) in holidays {
            days.push(day_number(y, m, d).ok_or_else(|| {
                Refusal::new("SESSION_HOLIDAY_INVALID", format!("{y:04}-{m:02}-{d:02}"))
            })?);
        }
        days.sort_unstable();
        days.dedup();
        Ok(Self {
            last_entry_ms,
            flatten_ms,
            holidays: days,
        })
    }

    /// Last entry 14:45, flatten from 15:00.
    pub fn nse(holidays: &[(u32, u32, u32)]) -> Result<Self, Refusal> {
        Self::new(hm(14, 45), hm(15, 0), holidays)
    }

    pub fn phase(&self, now_ms: u64) -> Phase {
        let Some((day, t)) = ist(now_ms) else {
            return Phase::Closed;
        };
        if !self.trading_day(day) || !(PRE_OPEN_MS..CLOSE_MS).contains(&t) {
            Phase::Closed
        } else if t < OPEN_MS {
            Phase::PreOpen
        } else if t < self.last_entry_ms {
            Phase::Entry
        } else if t < self.flatten_ms {
            Phase::ExitOnly
        } else {
            Phase::Flatten
        }
    }

    pub fn trading_day(&self, day: u64) -> bool {
        // Day 0 (1970-01-01) was a Thursday, so 0 here is Monday.
        (day % 7 + 3) % 7 < 5 && self.holidays.binary_search(&day).is_err()
    }

    /// Epoch milliseconds at which flattening starts on the IST day of `now_ms`.
    pub fn flatten_at(&self, now_ms: u64) -> Option<u64> {
        let (day, _) = ist(now_ms)?;
        day.checked_mul(DAY_MS)?
            .checked_add(self.flatten_ms)?
            .checked_sub(IST_OFFSET_MS)
    }

    pub(super) fn describe(&self) -> String {
        format!(
            "session {} {} {:?}",
            self.last_entry_ms, self.flatten_ms, self.holidays
        )
    }
}

/// (IST day number since 1970-01-01, milliseconds after IST midnight).
pub fn ist(now_ms: u64) -> Option<(u64, u64)> {
    let local = now_ms.checked_add(IST_OFFSET_MS)?;
    Some((local / DAY_MS, local % DAY_MS))
}

/// Days since 1970-01-01, or None if the date does not exist.
pub fn day_number(year: u32, month: u32, day: u32) -> Option<u64> {
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    let leap = |y: u64| (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400);
    let y = u64::from(year);
    let month_len = match month {
        2 if leap(y) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1..=month_len).contains(&day) {
        return None;
    }
    // Count from 1 March, so the leap day is the last day of a counting year.
    let (y, m) = if month > 2 {
        (y, u64::from(month) - 3)
    } else {
        (y - 1, u64::from(month) + 9)
    };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + u64::from(day) - 1;
    days.checked_sub(719_468)
}
