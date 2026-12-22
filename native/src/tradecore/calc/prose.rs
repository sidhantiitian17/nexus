//! Checks that every number an agent writes in its reasoning was computed.
//!
//! How a number is read:
//! - `Rs 1,234.5`, `₹1234.50`, `1234.50 rupees`, `500 paise` are money.
//! - `1.5%`, `150 bps`, `2x` are bps; `42 shares`, `3 lots`, `5 min`, `30 secs`
//!   have the unit they name. `lakh`, `crore`, `k` and the like multiply.
//! - A bare number may be rupees, shares, lots, seconds or a count, never bps
//!   or raw paise: those are how a %-vs-bps or 100x slip reads.
//! - After the name of a claim (`stop at 1209.85`) the number must be that
//!   claim's value, unless it is a distance (`stop 24.70 below`).
//! - Values must match exactly, sign included; `about 1235` is not 1234.55.
//!
//! Exempt, and nothing else: the traded symbol itself (`3MINDIA`), clock times
//! (`9:15`, `15:29:30`), full dates (`2026-12-22`, `22-12-2026`, `22/12/2026`)
//! and a day beside a capitalised month (`22 Dec`, `Dec 22`; a year written
//! there is not exempt).
//!
//! Not seen: numbers spelled out in words, and a real value cited for the
//! wrong thing without a claim's name in front of it. Digits of other scripts
//! are refused, not read.

use super::Unit;

const MONTHS: [&str; 24] = [
    "jan",
    "feb",
    "mar",
    "apr",
    "may",
    "jun",
    "jul",
    "aug",
    "sep",
    "sept",
    "oct",
    "nov",
    "dec",
    "january",
    "february",
    "march",
    "april",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];
/// Longer than any word or claim name that matters; keeps the scan linear.
const MAX_WORD: usize = 65;

/// What the words around a number say it is.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Bare,
    /// The unit, and how many of it one written unit is worth.
    Known(Unit, i128),
    /// A foreign currency, `1e5`, `3rd`, or two units at once.
    Unreadable,
}

struct Text {
    c: Vec<char>,
}

impl Text {
    fn at(&self, i: usize) -> char {
        self.c.get(i).copied().unwrap_or('\0')
    }
    /// The character before `i`, or NUL at the start.
    fn before(&self, i: usize) -> char {
        i.checked_sub(1).map_or('\0', |j| self.at(j))
    }
    fn digit(&self, i: usize) -> bool {
        self.at(i).is_ascii_digit()
    }
    fn skip_spaces(&self, mut i: usize) -> usize {
        while self.at(i).is_whitespace() {
            i += 1;
        }
        i
    }
    fn back_spaces(&self, mut i: usize) -> usize {
        while self.before(i).is_whitespace() {
            i -= 1;
        }
        i
    }
    /// The run of letters, digits and `_` starting at `i`, and where it ends.
    fn word(&self, i: usize) -> (String, usize) {
        let mut j = i;
        while j - i < MAX_WORD && (self.at(j).is_alphanumeric() || self.at(j) == '_') {
            j += 1;
        }
        (self.slice(i, j), j)
    }
    /// The word that ends at `i`, and where it starts.
    fn word_before(&self, i: usize) -> (String, usize) {
        let mut j = i;
        while i - j < MAX_WORD && (self.before(j).is_alphanumeric() || self.before(j) == '_') {
            j -= 1;
        }
        (self.slice(j, i), j)
    }
    fn slice(&self, i: usize, j: usize) -> String {
        self.c[i.min(self.c.len())..j.min(self.c.len())]
            .iter()
            .collect()
    }
    /// Reads exactly `n` digits at `i` as a number.
    fn fixed(&self, i: usize, n: usize) -> Option<u32> {
        (i..i + n).try_fold(0u32, |acc, j| Some(acc * 10 + self.at(j).to_digit(10)?))
    }
}

/// End of a clock time or full date that starts at `i`.
fn time_or_date(t: &Text, i: usize) -> Option<usize> {
    if t.before(i).is_alphanumeric() || ".,:/".contains(t.before(i)) && t.digit(i.wrapping_sub(2)) {
        return None;
    }
    // `9:15-9:30` may go on after a dash; anything else glued on is not a time.
    let closed = |end: usize| {
        !t.digit(end) && !(".,:/".contains(t.at(end)) && t.digit(end + 1)) && t.at(end) != '%'
    };
    let two = |j: usize, max: u32| t.fixed(j, 2).filter(|v| *v <= max);
    for n in [2, 1] {
        if t.fixed(i, n).is_some_and(|h| h < 24) && t.at(i + n) == ':' {
            let end = i + n + 3;
            if two(i + n + 1, 59).is_some() {
                if t.at(end) == ':' && two(end + 1, 59).is_some() && closed(end + 3) {
                    return Some(end + 3);
                }
                return closed(end).then_some(end);
            }
        }
    }
    let day = |j| two(j, 31).is_some_and(|v| v > 0);
    let month = |j| two(j, 12).is_some_and(|v| v > 0);
    let year = |j| t.fixed(j, 4).is_some_and(|y| (1990..2100).contains(&y));
    let sep = |a: usize, b: usize| t.at(a) == t.at(b) && "-/".contains(t.at(a));
    let iso = year(i) && t.at(i + 4) == '-' && sep(i + 4, i + 7) && month(i + 5) && day(i + 8);
    let dmy = day(i) && sep(i + 2, i + 5) && month(i + 3) && year(i + 6);
    ((iso || dmy) && closed(i + 10) && !(t.at(i + 10) == '-' && t.digit(i + 11))).then_some(i + 10)
}

fn is_month(word: &str) -> bool {
    word.starts_with(|c: char| c.is_ascii_uppercase())
        && MONTHS.contains(&word.to_ascii_lowercase().as_str())
}

/// Digits, commas and one point as (digits, decimal places). Commas must group
/// the Western (1,234,567) or the Indian way (12,34,567).
fn parse(run: &str) -> Option<(i128, u32)> {
    let (int, frac) = run.split_once('.').unwrap_or((run, ""));
    if frac.contains(['.', ',']) {
        return None;
    }
    let groups: Vec<&str> = int.split(',').collect();
    if let [first, middle @ .., last] = groups.as_slice() {
        let sized = |n: usize| {
            (1..=n).contains(&first.len()) && last.len() == 3 && middle.iter().all(|g| g.len() == n)
        };
        if !sized(3) && !sized(2) {
            return None;
        }
    }
    let digits: String = int
        .chars()
        .chain(frac.chars())
        .filter(|c| *c != ',')
        .collect();
    Some((digits.parse().ok()?, u32::try_from(frac.len()).ok()?))
}

/// Reads the words after a number: (multiplier, kind, end of what was read).
fn suffix(t: &Text, end: usize) -> (i128, Kind, usize) {
    use Unit::*;
    let (mut mult, mut from) = (1i128, end);
    loop {
        let mut i = from;
        if t.at(i) == '-' && t.at(i + 1).is_alphabetic() {
            i += 1;
        }
        i = t.skip_spaces(i);
        let glued = i == end;
        if t.at(i) == '%' {
            return (mult, Kind::Known(Bps, 100), i + 1);
        }
        let (word, stop) = t.word(i);
        let scale = match word.to_lowercase().as_str() {
            "k" | "thousand" => 1_000,
            "hundred" => 100,
            "l" if glued => 100_000,
            "lakh" | "lakhs" | "lac" | "lacs" => 100_000,
            "million" | "mn" => 1_000_000,
            "crore" | "crores" | "cr" => 10_000_000,
            "billion" | "bn" => 1_000_000_000,
            _ => 1,
        };
        // `1.5 lakh crore` is two multipliers; nobody writes more.
        if scale > 1 && mult < 1_000_000_000 {
            (mult, from) = (mult * scale, stop);
            continue;
        }
        let known = match word.to_lowercase().as_str() {
            "pct" | "percent" => Some((Bps, 100)),
            "per" if t.word(t.skip_spaces(stop)).0.eq_ignore_ascii_case("cent") => Some((Bps, 100)),
            "bps" | "bp" | "basis" => Some((Bps, 1)),
            "x" if glued => Some((Bps, 10_000)),
            "share" | "shares" | "qty" => Some((Shares, 1)),
            "lot" | "lots" => Some((Lots, 1)),
            "s" if glued => Some((Secs, 1)),
            "sec" | "secs" | "second" | "seconds" => Some((Secs, 1)),
            "min" | "mins" | "minute" | "minutes" => Some((Secs, 60)),
            "hr" | "hrs" | "hour" | "hours" => Some((Secs, 3_600)),
            "p" if glued => Some((Paise, 1)),
            "paise" | "paisa" => Some((Paise, 1)),
            "rs" | "inr" | "rupee" | "rupees" => Some((Paise, 100)),
            _ => None,
        };
        return match known {
            Some((u, f)) => (mult, Kind::Known(u, f), stop),
            None if glued && !word.is_empty() => (mult, Kind::Unreadable, stop),
            None => (mult, Kind::Bare, from),
        };
    }
}

/// Reads what stands before a number: (kind, negative, start of what was read).
fn prefix(t: &Text, start: usize) -> (Kind, bool, usize) {
    // A dash after a word or number joins or separates; only a free one negates.
    let sign = |i: usize| {
        "-\u{2212}".contains(t.before(i)) && {
            let c = t.before(i - 1);
            !c.is_alphanumeric() && c != ')' && c != '%'
        }
    };
    let (mut at, mut negative) = (start, false);
    if sign(at) {
        (at, negative) = (at - 1, true);
    }
    let mut j = t.back_spaces(at);
    if t.before(j) == '.' {
        j -= 1;
    }
    let (word, word_at) = t.word_before(j);
    let (kind, from) = match t.before(j) {
        '\u{20b9}' => (Kind::Known(Unit::Paise, 100), j - 1),
        '$' | '\u{20ac}' | '\u{a3}' => (Kind::Unreadable, j - 1),
        _ => match word.to_ascii_lowercase().as_str() {
            "rs" | "inr" => (Kind::Known(Unit::Paise, 100), word_at),
            "usd" | "eur" | "gbp" => (Kind::Unreadable, word_at),
            _ => return (Kind::Bare, negative, at),
        },
    };
    if !negative && sign(from) {
        return (kind, true, from - 1);
    }
    (kind, negative, from)
}

/// The claim named right before a number, as in `stop: Rs 1209.85`.
fn label<'a>(
    t: &Text,
    mut at: usize,
    claims: &'a [(String, i128, Unit)],
) -> Option<&'a (String, i128, Unit)> {
    for _ in 0..3 {
        at = t.back_spaces(at);
        while ":=".contains(t.before(at)) {
            at = t.back_spaces(at - 1);
        }
        let (word, start) = t.word_before(at);
        if let Some(c) = claims.iter().find(|c| c.0.eq_ignore_ascii_case(&word)) {
            return Some(c);
        }
        if !["is", "at", "of", "to", "price"].contains(&word.to_ascii_lowercase().as_str()) {
            return None;
        }
        at = start;
    }
    None
}

/// Returns one line for every number in `prose` that nothing computed backs.
pub fn audit(
    prose: &str,
    symbol: &str,
    backed: &[(Unit, i128)],
    claims: &[(String, i128, Unit)],
) -> Vec<String> {
    let t = Text {
        c: prose.chars().collect(),
    };
    let sym: Vec<char> = symbol.chars().collect();
    // An all-digit symbol would exempt that number everywhere.
    let sym_ok = sym.iter().any(|c| c.is_alphabetic());
    let mut out = Vec::new();
    let mut i = 0;
    while i < t.c.len() {
        let c = t.at(i);
        let free = !t.before(i).is_alphanumeric();
        if sym_ok && free && t.c[i..].starts_with(&sym) && !t.at(i + sym.len()).is_alphanumeric() {
            i += sym.len();
            continue;
        }
        if c.is_numeric() && !c.is_ascii() {
            out.push(format!("write the number at \"{c}\" with the digits 0-9"));
            while t.at(i).is_numeric() {
                i += 1;
            }
            continue;
        }
        // `.5` is a number, the end of `wait...5` is not a decimal point.
        let leading_point = c == '.' && t.digit(i + 1) && free && t.before(i) != '.';
        if !c.is_ascii_digit() && !leading_point {
            i += 1;
            continue;
        }
        if let Some(end) = time_or_date(&t, i) {
            i = end;
            continue;
        }
        let mut end = i;
        while t.digit(end) || ".,".contains(t.at(end)) && t.digit(end + 1) {
            end += 1;
        }
        let run = t.slice(i, end);
        let (pre, negative, from) = prefix(&t, i);
        let (mult, post, to) = suffix(&t, end);
        let kind = match (pre, post) {
            (Kind::Bare, k) | (k, Kind::Bare) => k,
            _ => Kind::Unreadable,
        };
        let plain_day = matches!(run.parse::<u32>(), Ok(1..=31)) && run.len() <= 2;
        if plain_day && !negative && mult == 1 {
            let next = t.skip_spaces(end + usize::from(t.at(end) == '-'));
            let after = pre == Kind::Bare && is_month(&t.word(next).0);
            let prev = t.word_before(t.back_spaces(i)).0;
            if after && t.at(end) != '%' || kind == Kind::Bare && is_month(&prev) {
                i = end;
                continue;
            }
        }
        i = end;
        let shown = t.slice(from, to);
        let readings = parse(&run).map_or(Vec::new(), |(digits, places)| {
            readings(digits, places, mult, negative, kind)
        });
        if !readings.iter().any(|r| backed.contains(r)) {
            out.push(format!(
                "\"{shown}\" matches no input, used param, node or claim; cite a computed value \
                 with its unit, or drop it"
            ));
            continue;
        }
        let next = t.word(t.skip_spaces(to)).0.to_ascii_lowercase();
        if ["below", "above", "away", "under", "over"].contains(&next.as_str()) {
            continue;
        }
        if let Some((name, v, unit)) = label(&t, from, claims) {
            let same_unit = readings.iter().any(|r| r.0 == *unit);
            if same_unit && !readings.contains(&(*unit, *v)) {
                out.push(format!(
                    "\"{shown}\" is written as the {name}, but the computed {name} is {}",
                    super::show(*v, *unit)
                ));
            }
        }
    }
    out
}

/// Every value the written number can stand for, exactly or not at all.
fn readings(
    digits: i128,
    places: u32,
    mult: i128,
    negative: bool,
    kind: Kind,
) -> Vec<(Unit, i128)> {
    let scaled = |factor: i128| {
        let v = digits.checked_mul(mult)?.checked_mul(factor)?;
        let den = 10i128.checked_pow(places)?;
        (v % den == 0).then_some(if negative { -(v / den) } else { v / den })
    };
    let options: &[(Unit, i128)] = match &kind {
        Kind::Unreadable => &[],
        Kind::Known(u, f) => &[(*u, *f)],
        Kind::Bare if places > 0 && mult == 1 => &[(Unit::Paise, 100)],
        Kind::Bare => &[
            (Unit::Paise, 100),
            (Unit::Shares, 1),
            (Unit::Lots, 1),
            (Unit::Count, 1),
            (Unit::Secs, 1),
        ],
    };
    (options.iter())
        .filter_map(|(u, f)| Some((*u, scaled(*f)?)))
        .collect()
}
