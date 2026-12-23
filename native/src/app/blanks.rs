//! The empty places of a form line: `____`, `.....`, `[Name of bidder]`.
//!
//! In a form only these places take text. The printed words around them can
//! not be changed, whatever the AI sends.

use super::Fail;
use std::ops::Range;

pub fn find(text: &str) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut i = 0;
    while i < chars.len() {
        let (at, c) = chars[i];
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
            _ => {
                i += 1;
                continue;
            }
        };
        let inner = &text[at + 1..];
        match inner.find(close).filter(|n| *n > 0 && *n <= 80) {
            Some(n) if !inner[..n].contains(c) => {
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

/// Puts one value into each empty place. `None` leaves that place empty.
pub fn fill(pieces: &[String], values: &[Option<String>]) -> Result<Vec<String>, Fail> {
    let all = pieces.concat();
    let count: usize = pieces.iter().map(|p| find(p).len()).sum();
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
            if !last.is_empty() && !last.ends_with(char::is_whitespace) {
                last.push(' ');
            }
            last.push_str(v);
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
    Ok(pieces
        .iter()
        .map(|p| {
            let mut out = String::new();
            let mut at = 0;
            for r in find(p) {
                out.push_str(&p[at..r.start]);
                match next.next() {
                    Some(Some(v)) => out.push_str(v),
                    _ => out.push_str(&p[r.clone()]),
                }
                at = r.end;
            }
            out.push_str(&p[at..]);
            out
        })
        .collect())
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
