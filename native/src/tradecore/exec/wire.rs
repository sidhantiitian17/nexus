//! Order bodies: written once at compile time, then only their slots change.

use super::super::types::{Digest, OrderIntent, Side};
use super::{Purpose, Slots, ATTEMPT_W};
use std::fmt::Write as _;
use std::ops::Range;

pub(super) fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// Same act, same id: 128 bits of the plan digest, leg, purpose, attempt.
pub(super) fn client_order_id(
    digest: &Digest,
    leg_id: u32,
    purpose: Purpose,
    attempt: u64,
) -> String {
    let plan = hex(digest.get(..16).unwrap_or(digest));
    let letter = match purpose {
        Purpose::Entry => 'E',
        Purpose::Exit => 'X',
    };
    format!("nx{plan}-{leg_id:05}-{letter}{attempt:05}")
}

/// Same field names and order as `trade::Order`. `width` 0 means unpadded.
pub(super) fn push_body(
    arena: &mut Vec<u8>,
    o: &OrderIntent,
    width: usize,
) -> (Range<usize>, Slots) {
    let start = arena.len();
    arena.extend_from_slice(b"{\"clientOrderId\":\"");
    arena.extend_from_slice(o.client_order_id.as_bytes());
    let attempt = arena.len() - ATTEMPT_W;
    arena.extend_from_slice(b"\",\"symbol\":\"");
    arena.extend_from_slice(o.symbol.as_bytes());
    arena.extend_from_slice(match o.side {
        Side::Buy => b"\",\"side\":\"BUY\",\"qty\":",
        Side::Sell => b"\",\"side\":\"SELL\",\"qty\":" as &[u8],
    });
    let qty = arena.len();
    arena.extend_from_slice(format!("{:>width$}", o.qty).as_bytes());
    arena.extend_from_slice(b",\"limitPriceMinor\":");
    let limit = arena.len();
    arena.extend_from_slice(format!("{:>width$}", o.limit_paise).as_bytes());
    arena.push(b'}');
    let slots = Slots {
        attempt,
        qty,
        limit,
    };
    (start..arena.len(), slots)
}

pub(super) fn put_number(slot: &mut [u8], mut value: u64, pad: u8) {
    let mut first = true;
    for b in slot.iter_mut().rev() {
        *b = if value > 0 || first {
            b'0' + (value % 10) as u8
        } else {
            pad
        };
        value /= 10;
        first = false;
    }
}

/// Strict reader for exactly the bodies written above.
pub fn parse_order(body: &[u8]) -> Option<OrderIntent> {
    let word = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'&')
    };
    let s = std::str::from_utf8(body).ok()?;
    let s = s.strip_prefix("{\"clientOrderId\":\"")?;
    let (id, s) = s.split_once("\",\"symbol\":\"")?;
    let (symbol, s) = s.split_once("\",\"side\":\"")?;
    let (side, s) = s.split_once("\",\"qty\":")?;
    let (qty, s) = s.split_once(",\"limitPriceMinor\":")?;
    let limit = s.strip_suffix('}')?;
    if !word(id) || !word(symbol) {
        return None;
    }
    Some(OrderIntent {
        client_order_id: id.to_string(),
        symbol: symbol.to_string(),
        side: match side {
            "BUY" => Side::Buy,
            "SELL" => Side::Sell,
            _ => return None,
        },
        qty: number(qty.trim_start_matches(' '))?,
        limit_paise: number(limit.trim_start_matches(' '))?,
    })
}

/// Plain decimal only: no sign, no leading zero.
pub(super) fn number(s: &str) -> Option<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) || (s.len() > 1 && s.starts_with('0'))
    {
        return None;
    }
    s.parse().ok()
}
