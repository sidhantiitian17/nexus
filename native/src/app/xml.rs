//! A small XML scanner that keeps byte positions, so an edit can replace
//! one text and leave every other byte of the part alone.

use super::Fail;

#[derive(Debug, Clone, Copy)]
pub enum Tok<'a> {
    Open {
        name: &'a str,
        start: usize,
        end: usize,
        empty: bool,
    },
    Close {
        name: &'a str,
        start: usize,
        end: usize,
    },
    Text {
        start: usize,
        end: usize,
    },
}

fn bad() -> Fail {
    Fail::new(
        "FILE_UNREADABLE",
        "The file holds XML that Nexus cannot read",
    )
}

pub fn scan(xml: &str) -> Result<Vec<Tok<'_>>, Fail> {
    let b = xml.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'<' {
            let end = xml[i..].find('<').map_or(b.len(), |n| i + n);
            out.push(Tok::Text { start: i, end });
            i = end;
            continue;
        }
        let rest = &xml[i..];
        if rest.starts_with("<?") {
            i += rest.find("?>").ok_or_else(bad)? + 2;
        } else if rest.starts_with("<!--") {
            i += rest.find("-->").ok_or_else(bad)? + 3;
        } else if rest.starts_with("<!") {
            return Err(bad()); // a DTD or CDATA: Office writes neither
        } else {
            let mut quote = 0u8;
            let len = rest
                .bytes()
                .position(|c| {
                    if quote != 0 {
                        if c == quote {
                            quote = 0;
                        }
                        false
                    } else {
                        if c == b'"' || c == b'\'' {
                            quote = c;
                        }
                        c == b'>'
                    }
                })
                .ok_or_else(bad)?
                + 1;
            let end = i + len;
            let inner = &rest[1..len - 1];
            if let Some(name) = inner.strip_prefix('/') {
                out.push(Tok::Close {
                    name: name.trim_end(),
                    start: i,
                    end,
                });
            } else {
                let name = inner
                    .split(|c: char| c.is_ascii_whitespace() || c == '/')
                    .next()
                    .unwrap_or("");
                out.push(Tok::Open {
                    name,
                    start: i,
                    end,
                    empty: inner.ends_with('/'),
                });
            }
            i = end;
        }
    }
    Ok(out)
}

/// Attribute `name` of one start tag, unescaped.
pub fn attr(tag: &str, name: &str) -> Option<String> {
    attr_range(tag, name).map(|(_, v)| unescape(v))
}

/// Range of ` name="value"` with its leading space, and the raw value.
pub fn attr_range<'a>(tag: &'a str, name: &str) -> Option<(std::ops::Range<usize>, &'a str)> {
    let mut from = 0;
    while let Some(n) = tag[from..].find(name) {
        let at = from + n;
        from = at + name.len();
        let before = tag[..at].chars().next_back()?;
        let after = &tag[from..];
        let Some(q) = after
            .strip_prefix('=')
            .and_then(|a| a.chars().next())
            .filter(|q| *q == '"' || *q == '\'')
        else {
            continue;
        };
        if !before.is_ascii_whitespace() {
            continue;
        }
        let len = after[2..].find(q)?;
        return Some((at - 1..from + 2 + len + 1, &after[2..2 + len]));
    }
    None
}

pub fn without_attr(tag: &str, name: &str) -> String {
    match attr_range(tag, name) {
        Some((r, _)) => format!("{}{}", &tag[..r.start], &tag[r.end..]),
        None => tag.to_string(),
    }
}

pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.find(';').filter(|e| *e <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let name = &rest[1..end];
        let c = match name {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => name
                .strip_prefix("#x")
                .or_else(|| name.strip_prefix("#X"))
                .map(|h| u32::from_str_radix(h, 16))
                .or_else(|| name.strip_prefix('#').map(str::parse))
                .and_then(Result::ok)
                .and_then(char::from_u32),
        };
        match c {
            Some(c) => out.push(c),
            None => out.push_str(&rest[..=end]),
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Replaces ranges that do not overlap. Edits at one place keep their order.
pub fn splice(xml: &str, mut edits: Vec<(usize, usize, String)>) -> String {
    edits.sort_by_key(|e| (e.0, e.1));
    let mut out = String::with_capacity(xml.len() + 256);
    let mut at = 0;
    for (start, end, new) in edits {
        debug_assert!(start >= at, "edits overlap");
        out.push_str(&xml[at..start]);
        out.push_str(&new);
        at = end;
    }
    out.push_str(&xml[at..]);
    out
}
