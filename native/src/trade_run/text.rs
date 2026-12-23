//! Words for the person, in simple Hinglish and plain ASCII.

use crate::tradecore::exec::session::ist;
use crate::tradecore::floor::{
    max_loss_statement, min_capital_for, ChargeTable, FloorPolicy, MaxLossStatement,
};

/// `Rs 80` when there are no paise, else `Rs 80.05`.
pub fn rs(paise: impl Into<i128>) -> String {
    let p: i128 = paise.into();
    let (sign, a) = (if p < 0 { "-" } else { "" }, p.unsigned_abs());
    if a.is_multiple_of(100) {
        format!("{sign}Rs {}", a / 100)
    } else {
        format!("{sign}Rs {}.{:02}", a / 100, a % 100)
    }
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// (year, month 0 to 11, day of month) from days since 1970-01-01.
fn parts(day: u64) -> (u64, u64, u64) {
    let z = day + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let month = (mp + 2) % 12;
    (yoe + era * 400 + u64::from(month < 2), month, d)
}

/// `23 Dec 2026`.
pub fn date(day: u64) -> String {
    let (year, month, d) = parts(day);
    format!("{d} {} {year}", MONTHS[month as usize])
}

/// `2026-12-23`, so that file names sort by date.
pub fn iso(day: u64) -> String {
    let (year, month, d) = parts(day);
    format!("{year:04}-{:02}-{d:02}", month + 1)
}

pub fn clock(ms: u64) -> String {
    let Some((day, t)) = ist(ms) else {
        return "?".into();
    };
    let s = t / 1000;
    format!(
        "{} {:02}:{:02}:{:02} IST",
        date(day),
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

/// Price of the share used to answer "how much would be enough".
const EXAMPLE_PRICE: u64 = 5_000;

/// (statement, smallest capital that also covers one square-off fee).
pub fn statement(p: &FloorPolicy, t: &ChargeTable) -> Result<(MaxLossStatement, u64), String> {
    let s = max_loss_statement(p, t).map_err(|r| r.code.to_string())?;
    let share = u128::from(p.max_loss()) * 10_000 / u128::from(p.capital());
    let loss_bps = (share as u64).clamp(1, 9_999);
    let min = min_capital_for(t, EXAMPLE_PRICE, 1, loss_bps, 1).map_err(|r| r.code.to_string())?;
    Ok((s, min))
}

/// The first thing on every screen and in every plan.
pub fn max_loss_lines(p: &FloorPolicy, t: &ChargeTable) -> Result<String, String> {
    let (s, min) = statement(p, t)?;
    let fee = rs(s.squareoff_fee_paise);
    let mut out = format!(
        "PAPER TRADING, nakli paisa. Max loss {}. {} bachega hi.\n",
        rs(s.max_loss_paise),
        rs(s.floor_paise)
    );
    out += &if s.squareoff_fee_covered {
        format!("Broker ki auto square-off fees ({fee}) bhi isi mein aa jaati hai.\n")
    } else {
        format!(
            "Auto square-off ki fees ({fee} har position par) is hisaab mein NAHI hai.\n\
             Asli account mein auto square-off ki fees lagi toh yeh {} bhi kam ho sakta hai; \
             uske liye kam se kam {} chahiye (ek position, {} ka share).\n",
            rs(s.floor_paise),
            rs(min.div_ceil(100) * 100),
            rs(EXAMPLE_PRICE)
        )
    };
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tradecore::floor::Mode;

    #[test]
    fn first_lines_name_the_loss_the_floor_and_the_uncovered_fee() {
        let t = ChargeTable::paper_intraday_default();
        let p = FloorPolicy::new(10_000, 8_000, 6_000, 5, false, Mode::Paper).unwrap();
        let text = max_loss_lines(&p, &t).unwrap();
        assert!(text.starts_with("PAPER TRADING, nakli paisa. Max loss Rs 80. Rs 20 bachega hi.\n"));
        assert!(text.contains("NAHI") && text.contains("Rs 88.50"), "{text}");
        // 50 + 88.50 + charges must fit in 80% of the capital.
        let (_, min) = statement(&p, &t).unwrap();
        assert!((17_313..17_400).contains(&min), "{min}");
        let covered = FloorPolicy::new(50_000, 40_000, 6_000, 5, true, Mode::Paper).unwrap();
        assert!(!max_loss_lines(&covered, &t).unwrap().contains("NAHI"));
    }

    #[test]
    fn dates_and_money_read_right() {
        assert_eq!(clock(1_797_997_500_000), "23 Dec 2026 09:15:00 IST");
        assert_eq!(
            (date(0), date(59)),
            ("1 Jan 1970".into(), "1 Mar 1970".into())
        );
        assert_eq!(
            (iso(20_810), iso(59)),
            ("2026-12-23".into(), "1970-03-01".into())
        );
        assert_eq!(rs(-105), "-Rs 1.05");
        assert_eq!(rs(8_000u64), "Rs 80");
    }
}
