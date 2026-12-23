//! Small protobuf reader for the V3 market feed: just last price, time,
//! quantity, previous close and segment status. Everything else is skipped.
//!
//! The field NUMBERS below are UNCONFIRMED: the docs name the fields but the
//! published .proto file could not be read here (docs/UPSTOX-LIVE.md). Wire
//! types are checked strictly, so a different layout gives an error, and
//! `self_check` compares the result with the documented JSON quote.

const FRAME_BAD: &str = "UPSTOX_FRAME_BAD";
const PRICE: &str = "UPSTOX_PRICE";
const TIME: &str = "UPSTOX_TIME";
const QTY: &str = "UPSTOX_QTY";
const MAX_ENTRIES: usize = 5_000;
const MAX_KEY: usize = 128;
/// Largest price accepted: Rs 10 crore. Keeps the f64 step far below EPS.
const MAX_PAISE: f64 = 1e10;
const EPS_PAISE: f64 = 1e-4;
/// Epoch milliseconds between 2017 and 2099; seconds or microseconds fail.
const TS_RANGE: std::ops::Range<u64> = 1_500_000_000_000..4_100_000_000_000;

mod field {
    pub const RESPONSE_FEEDS: u32 = 2;
    pub const RESPONSE_MARKET_INFO: u32 = 4;
    pub const MAP_KEY: u32 = 1;
    pub const MAP_VALUE: u32 = 2;
    pub const FEED_LTPC: u32 = 1;
    pub const LTPC_LTP: u32 = 1;
    pub const LTPC_LTT: u32 = 2;
    pub const LTPC_LTQ: u32 = 3;
    pub const LTPC_CP: u32 = 4;
    pub const INFO_SEGMENTS: u32 = 1;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Quote {
    pub price_paise: u64,
    pub ts_ms: u64,
    pub qty: u64,
    /// None when absent; only used to check the layout.
    pub close_paise: Option<u64>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Decoded {
    /// One bad instrument does not hide the good ones beside it.
    pub quotes: Vec<(String, Result<Quote, String>)>,
    /// Instruments that carried some other payload than last price.
    pub other: u64,
    pub segments: Vec<(String, u64)>,
}

enum Val<'a> {
    Varint(u64),
    Fixed64([u8; 8]),
    Bytes(&'a [u8]),
    Fixed32,
}

struct Reader<'a> {
    buf: &'a [u8],
}

impl<'a> Reader<'a> {
    fn varint(&mut self) -> Result<u64, String> {
        let mut out = 0u64;
        for i in 0..10 {
            let (&b, rest) = self.buf.split_first().ok_or(FRAME_BAD)?;
            self.buf = rest;
            // The tenth byte may only carry the top bit of a u64.
            if i == 9 && b > 1 {
                return Err(FRAME_BAD.into());
            }
            out |= u64::from(b & 0x7f) << (7 * i);
            if b & 0x80 == 0 {
                return Ok(out);
            }
        }
        Err(FRAME_BAD.into())
    }

    fn take(&mut self, n: u64) -> Result<&'a [u8], String> {
        let n = usize::try_from(n).map_err(|_| FRAME_BAD)?;
        if n > self.buf.len() {
            return Err(FRAME_BAD.into());
        }
        let (head, rest) = self.buf.split_at(n);
        self.buf = rest;
        Ok(head)
    }

    fn next(&mut self) -> Result<Option<(u32, Val<'a>)>, String> {
        if self.buf.is_empty() {
            return Ok(None);
        }
        let tag = u32::try_from(self.varint()?).map_err(|_| FRAME_BAD)?;
        let number = tag >> 3;
        if number == 0 {
            return Err(FRAME_BAD.into());
        }
        let val = match tag & 7 {
            0 => Val::Varint(self.varint()?),
            1 => {
                let mut b = [0u8; 8];
                b.copy_from_slice(self.take(8)?);
                Val::Fixed64(b)
            }
            2 => {
                let n = self.varint()?;
                Val::Bytes(self.take(n)?)
            }
            5 => {
                self.take(4)?;
                Val::Fixed32
            }
            // Groups are long dead; never recurse into one.
            _ => return Err(FRAME_BAD.into()),
        };
        Ok(Some((number, val)))
    }
}

/// Rupees as a double to whole paise. A value that is not a whole paisa is
/// refused, never rounded away.
pub(super) fn paise(rupees: f64) -> Result<u64, String> {
    let p = rupees * 100.0;
    if !p.is_finite() || p <= 0.0 || p > MAX_PAISE {
        return Err(PRICE.into());
    }
    let whole = p.round();
    if (p - whole).abs() > EPS_PAISE || whole < 1.0 {
        return Err(PRICE.into());
    }
    Ok(whole as u64)
}

fn ltpc(buf: &[u8]) -> Result<Quote, String> {
    let (mut ltp, mut ltt, mut ltq, mut cp) = (0f64, 0u64, 0u64, 0f64);
    let mut r = Reader { buf };
    while let Some((n, v)) = r.next()? {
        match (n, v) {
            (field::LTPC_LTP, Val::Fixed64(b)) => ltp = f64::from_le_bytes(b),
            (field::LTPC_LTT, Val::Varint(x)) => ltt = x,
            (field::LTPC_LTQ, Val::Varint(x)) => ltq = x,
            (field::LTPC_CP, Val::Fixed64(b)) => cp = f64::from_le_bytes(b),
            (field::LTPC_LTP..=field::LTPC_CP, _) => return Err(FRAME_BAD.into()),
            _ => {}
        }
    }
    let price_paise = paise(ltp)?;
    if !TS_RANGE.contains(&ltt) {
        return Err(TIME.into());
    }
    // A negative int64 arrives as a huge u64.
    if ltq > i64::MAX as u64 {
        return Err(QTY.into());
    }
    Ok(Quote {
        price_paise,
        ts_ms: ltt,
        qty: ltq,
        close_paise: paise(cp).ok(),
    })
}

fn map_entry(buf: &[u8]) -> Result<(String, Option<Val<'_>>), String> {
    let mut key = "";
    let mut value = None;
    let mut r = Reader { buf };
    while let Some((n, v)) = r.next()? {
        match (n, v) {
            (field::MAP_KEY, Val::Bytes(b)) if b.len() <= MAX_KEY => {
                key = std::str::from_utf8(b).map_err(|_| FRAME_BAD)?;
            }
            (field::MAP_KEY, _) => return Err(FRAME_BAD.into()),
            (field::MAP_VALUE, v) => value = Some(v),
            _ => {}
        }
    }
    if key.is_empty() {
        return Err(FRAME_BAD.into());
    }
    Ok((key.to_string(), value))
}

fn feed(buf: &[u8]) -> Result<Option<Result<Quote, String>>, String> {
    let mut out = None;
    let mut r = Reader { buf };
    while let Some((n, v)) = r.next()? {
        match (n, v) {
            (field::FEED_LTPC, Val::Bytes(b)) => out = Some(ltpc(b)),
            (field::FEED_LTPC, _) => return Err(FRAME_BAD.into()),
            _ => {}
        }
    }
    Ok(out)
}

pub(super) fn decode(buf: &[u8]) -> Result<Decoded, String> {
    let mut out = Decoded::default();
    let mut entries = 0usize;
    let mut r = Reader { buf };
    while let Some((n, v)) = r.next()? {
        match (n, v) {
            (field::RESPONSE_FEEDS, Val::Bytes(b)) => {
                entries += 1;
                if entries > MAX_ENTRIES {
                    return Err(FRAME_BAD.into());
                }
                let (key, value) = map_entry(b)?;
                match value {
                    Some(Val::Bytes(f)) => match feed(f)? {
                        Some(q) => out.quotes.push((key, q)),
                        None => out.other += 1,
                    },
                    None => out.other += 1,
                    Some(_) => return Err(FRAME_BAD.into()),
                }
            }
            (field::RESPONSE_MARKET_INFO, Val::Bytes(b)) => {
                let mut info = Reader { buf: b };
                while let Some((n, v)) = info.next()? {
                    let (field::INFO_SEGMENTS, Val::Bytes(e)) = (n, v) else {
                        continue;
                    };
                    entries += 1;
                    if entries > MAX_ENTRIES {
                        return Err(FRAME_BAD.into());
                    }
                    match map_entry(e)? {
                        (key, Some(Val::Varint(s))) => out.segments.push((key, s)),
                        (key, None) => out.segments.push((key, 0)),
                        _ => return Err(FRAME_BAD.into()),
                    }
                }
            }
            (field::RESPONSE_FEEDS | field::RESPONSE_MARKET_INFO, _) => {
                return Err(FRAME_BAD.into())
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Status names are documented; their numbers are not confirmed.
pub(super) fn status_name(n: u64) -> &'static str {
    match n {
        0 => "PRE_OPEN_START",
        1 => "PRE_OPEN_END",
        2 => "NORMAL_OPEN",
        3 => "NORMAL_CLOSE",
        4 => "CLOSING_START",
        5 => "CLOSING_END",
        _ => "UNKNOWN",
    }
}
