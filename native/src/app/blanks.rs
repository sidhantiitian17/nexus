//! The empty places of a form line: `____`, `.....`, `[Name of bidder]`, a
//! ruled gap, a tick box, `(to be filled)`.
//!
//! In a form only these places take text. The printed words around them can
//! not be changed, whatever the AI sends.

use super::Fail;
use std::ops::Range;

const BOXES: [char; 2] = ['☐', '□'];
const TICKED: &str = "☒";
/// Word's own words in a content control that nobody has filled.
const HINTS: [&str; 4] = [
    "Click or tap here to enter text.",
    "Click here to enter text.",
    "Click or tap to enter a date.",
    "Click here to enter a date.",
];
/// Fewer spaces than this only set words apart.
const GAP: usize = 6;

fn is_box(text: &str) -> bool {
    text.chars().all(|c| BOXES.contains(&c)) && !text.is_empty()
}

/// Words in brackets that ask for a value, and do not ask someone else.
fn asks(inner: &str) -> bool {
    let t = inner.trim().to_lowercase();
    let starts = [
        "to be filled",
        "please specify",
        "please fill",
        "specify",
        "insert ",
        "fill in",
    ];
    let ours = ["bidder", "tenderer", "applicant"];
    starts.iter().any(|s| t.starts_with(s))
        && (!t.contains(" by ") || ours.iter().any(|o| t.contains(o)))
}

pub fn find(text: &str) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut i = 0;
    while i < chars.len() {
        let (at, c) = chars[i];
        if let Some(h) = HINTS.iter().find(|h| text[at..].starts_with(*h)) {
            out.push(at..at + h.len());
            i += h.chars().count();
            continue;
        }
        if BOXES.contains(&c) {
            out.push(at..at + c.len_utf8());
            i += 1;
            continue;
        }
        if c.is_whitespace() {
            let run = chars[i..]
                .iter()
                .take_while(|x| x.1.is_whitespace())
                .count();
            let end = chars.get(i + run).map_or(text.len(), |x| x.0);
            let after_blank = out.last().is_some_and(|r| r.end == at);
            if run >= GAP && at > 0 && !after_blank {
                out.push(at..end);
            }
            i += run;
            continue;
        }
        let run = chars[i..].iter().take_while(|x| x.1 == c).count();
        let needed = match c {
            '_' => 3,
            '.' => 5,
            '…' => 2,
            _ => 0,
        };
        if needed > 0 {
            if run >= needed {
                let end = chars.get(i + run).map_or(text.len(), |x| x.0);
                out.push(at..end);
            }
            i += run;
            continue;
        }
        let close = match c {
            '[' => ']',
            '<' => '>',
            '(' => ')',
            _ => {
                i += 1;
                continue;
            }
        };
        let inner = &text[at + 1..];
        match inner.find(close).filter(|n| *n > 0 && *n <= 80) {
            Some(n) if !inner[..n].contains(c) && (c != '(' || asks(&inner[..n])) => {
                out.push(at..at + 1 + n + 1);
                while i < chars.len() && chars[i].0 < at + n + 2 {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    out
}

/// A label that waits for its value: "Name of bidder:".
pub fn asks_after(text: &str) -> bool {
    let t = text.trim_end();
    t.ends_with(':') || t.ends_with(":-") || t.ends_with('=')
}

/// The answers of a cell that only says "Yes / No".
pub fn choices(text: &str) -> Option<Vec<&str>> {
    let all: Vec<&str> = text.split('/').map(str::trim).collect();
    let low = all.join("/").to_lowercase();
    matches!(low.as_str(), "yes/no" | "y/n" | "हाँ/नहीं" | "हां/नहीं").then_some(all)
}

/// Labels on one line, parted by a break or tab, that each wait for a value.
fn waiting(pieces: &[String]) -> usize {
    let n = pieces.iter().filter(|p| asks_after(p)).count();
    if n > 1 && pieces.last().is_some_and(|p| asks_after(p)) {
        n
    } else {
        0
    }
}

/// A ruled blank cut in two by its format: `**____**____` is one place.
fn goes_on(pieces: &[String], i: usize, r: &Range<usize>) -> bool {
    let rule = |c: Option<char>| c.filter(|c| matches!(c, '_' | '.' | '…'));
    let Some(before) = i.checked_sub(1).map(|i| &pieces[i]) else {
        return false;
    };
    r.start == 0
        && rule(pieces[i].chars().next()).is_some()
        && rule(pieces[i].chars().next()) == rule(before.chars().last())
        && find(before).last().is_some_and(|b| b.end == before.len())
}

/// How many values the line takes, when that is not simply one, and how many
/// of them are tick boxes.
pub fn count(pieces: &[String]) -> (usize, usize) {
    let mut n = 0;
    let mut boxes = 0;
    for (i, p) in pieces.iter().enumerate() {
        for r in find(p) {
            if goes_on(pieces, i, &r) {
                continue;
            }
            n += 1;
            boxes += usize::from(is_box(&p[r]));
        }
    }
    (if n == 0 { waiting(pieces) } else { n }, boxes)
}

/// Only the person makes a statement of their own.
fn declares(text: &str) -> bool {
    let t = text.to_lowercase();
    [
        "declar",
        "certif",
        "undertak",
        "swear",
        "affirm",
        "solemn",
        "घोषणा",
        "प्रमाणित",
    ]
    .iter()
    .any(|w| t.contains(w))
}

fn not_a_choice() -> Fail {
    Fail::new(
        "VALUE_NOT_UNDERSTOOD",
        "This place takes a choice: yes or no for a tick box, or one of the printed answers",
    )
}

fn after(label: &str, value: &str) -> String {
    let space = if label.is_empty() || label.ends_with(char::is_whitespace) {
        ""
    } else {
        " "
    };
    format!("{label}{space}{value}")
}

/// Puts one value into each empty place. `None` leaves that place empty.
pub fn fill(pieces: &[String], values: &[Option<String>]) -> Result<Vec<String>, Fail> {
    let all = pieces.concat();
    let (count, boxes) = count(pieces);
    if boxes > 0 && declares(&all) && values.iter().any(Option::is_some) {
        return Err(Fail::new(
            "PERSON_ONLY",
            "This box is a declaration, so only the person ticks it: leave it and say so in the summary",
        ));
    }
    if let (Some(options), [value]) = (choices(&all), values) {
        let mut out = pieces.to_vec();
        if let Some(v) = value {
            let v = v.trim().to_lowercase();
            let hit = options.iter().find(|o| o.to_lowercase() == v);
            let hit = hit.ok_or_else(not_a_choice)?.to_string();
            out = vec![String::new(); pieces.len()];
            out[0] = hit;
        }
        return Ok(out);
    }
    if count == 0 {
        let ok = values.len() == 1 && (all.trim().is_empty() || asks_after(&all));
        if !ok {
            return Err(Fail::new(
                "NO_EMPTY_PLACE",
                "This place has printed text and no empty place, and a form's own words are never changed",
            ));
        }
        let mut out = pieces.to_vec();
        if out.is_empty() {
            out.push(String::new());
        }
        if let (Some(v), Some(last)) = (&values[0], out.last_mut()) {
            *last = after(last, v);
        }
        return Ok(out);
    }
    if values.len() != count {
        return Err(Fail::new(
            "BLANKS_DO_NOT_MATCH",
            format!("This place has {count} empty places, so send {count} values (null leaves one empty)"),
        ));
    }
    let mut next = values.iter();
    if pieces.iter().all(|p| find(p).is_empty()) {
        let one = |p: &String| match asks_after(p).then(|| next.next()) {
            Some(Some(Some(v))) => after(p, v),
            _ => p.clone(),
        };
        return Ok(pieces.iter().map(one).collect());
    }
    let mut out = Vec::new();
    let mut filled = false; // the last blank
    for (i, p) in pieces.iter().enumerate() {
        let mut new = String::new();
        let mut at = 0;
        for r in find(p) {
            new.push_str(&p[at..r.start]);
            let old = &p[r.clone()];
            if goes_on(pieces, i, &r) {
                new.push_str(if filled { "" } else { old });
                at = r.end;
                continue;
            }
            let value = next.next();
            filled = matches!(value, Some(Some(_)));
            match value {
                Some(Some(v)) if is_box(old) => match v.trim().to_lowercase().as_str() {
                    "yes" | "x" | "tick" | "true" | "haan" | "☒" | "☑" | "✓" => {
                        new.push_str(TICKED)
                    }
                    "no" | "false" | "nahi" | "☐" => new.push_str(old),
                    _ => return Err(not_a_choice()),
                },
                Some(Some(v)) if old.trim().is_empty() => {
                    new = after(&new, v);
                    if p[r.end..].starts_with(|c: char| c.is_alphanumeric() || c == '(') {
                        new.push(' ');
                    }
                }
                Some(Some(v)) => new.push_str(v),
                _ => new.push_str(old),
            }
            at = r.end;
        }
        new.push_str(&p[at..]);
        out.push(new);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn empty_places_are_found_and_ordinary_text_is_not() {
        let t = "Name: ______ of M/s ........ dated [DD/MM/YYYY], etc... (see 4.2) 5 < 6";
        let got: Vec<&str> = find(t).into_iter().map(|r| &t[r]).collect();
        assert_eq!(got, ["______", "........", "[DD/MM/YYYY]"]);
        assert!(find("नाम: ____").len() == 1);
        let t = "PAN (to be filled) TAN (to be filled by the department) Place:         Date: ____       Seal";
        let got: Vec<&str> = find(t).into_iter().map(|r| &t[r]).collect();
        assert_eq!(got, ["(to be filled)", "         ", "____"]);
        assert!(find("      Indented heading").is_empty() && find("A   B").is_empty());
    }

    #[test]
    fn printed_words_survive_and_a_wrong_count_is_refused() {
        let p = s(&["We, M/s ____, bid for ", "____"]);
        let v = [Some("Asha".to_string()), None];
        assert_eq!(
            fill(&p, &v).unwrap(),
            s(&["We, M/s Asha, bid for ", "____"])
        );
        assert_eq!(fill(&p, &v[..1]).unwrap_err().code, "BLANKS_DO_NOT_MATCH");
        assert_eq!(
            fill(&s(&["Terms apply"]), &v[..1]).unwrap_err().code,
            "NO_EMPTY_PLACE"
        );
        assert_eq!(fill(&s(&["PAN:"]), &v[..1]).unwrap(), s(&["PAN: Asha"]));
        assert_eq!(fill(&[], &v[..1]).unwrap(), s(&["Asha"]));
    }
}
