//! Turns HTML into plain text and links without a browser. Scripts never
//! run, hidden text is left out, and emails and phone numbers are removed
//! before anything is kept.

use url::Url;

pub const REMOVED: &str = "[removed]";

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Link {
    pub url: String,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct Parsed {
    pub title: String,
    /// One block per line, spaces collapsed.
    pub text: String,
    pub links: Vec<Link>,
    pub canonical: Option<String>,
    pub noindex: bool,
}

const VOID: [&str; 14] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];
const SKIP: [&str; 9] = [
    "script", "style", "noscript", "template", "svg", "iframe", "textarea", "select", "object",
];
const INLINE: [&str; 18] = [
    "a", "abbr", "b", "bdi", "cite", "code", "em", "font", "i", "mark", "q", "s", "small", "span",
    "strong", "sub", "sup", "u",
];
/// Page furniture: links are followed, words are not evidence.
const CHROME: [&str; 3] = ["nav", "footer", "aside"];

fn decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let end = rest.bytes().take(12).position(|b| b == b';');
        let known = end.and_then(|e| {
            let name = &rest[1..e];
            let c = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" | "lsquo" | "rsquo" => '\'',
                "ldquo" | "rdquo" => '"',
                "nbsp" => ' ',
                "ndash" | "mdash" => '-',
                "hellip" => '…',
                "deg" => '°',
                _ => {
                    let n = name.strip_prefix('#')?;
                    let code = match n.strip_prefix(['x', 'X']) {
                        Some(h) => u32::from_str_radix(h, 16).ok()?,
                        None => n.parse().ok()?,
                    };
                    char::from_u32(code)?
                }
            };
            Some((c, e))
        });
        match known {
            Some((c, e)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// End of the tag that starts at 0 (`<`), quotes respected.
fn tag_end(s: &str) -> Option<usize> {
    let mut quote = None;
    let mut after_eq = false;
    for (i, b) in s.bytes().enumerate().skip(1) {
        match (quote, b) {
            (Some(q), _) if q == b => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') if after_eq => quote = Some(b),
            (None, b'>') => return Some(i),
            _ => {}
        }
        after_eq = b == b'=' || (after_eq && b.is_ascii_whitespace());
    }
    None
}

fn attrs(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = s.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
    while !rest.is_empty() {
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '=' || c == '/')
            .unwrap_or(rest.len());
        let name = rest[..end].to_ascii_lowercase();
        rest = rest[end..].trim_start();
        let mut value = String::new();
        if let Some(r) = rest.strip_prefix('=') {
            let r = r.trim_start();
            let (v, tail) = match r.chars().next() {
                Some(q @ ('"' | '\'')) => match r[1..].find(q) {
                    Some(e) => (&r[1..1 + e], &r[e + 2..]),
                    None => (&r[1..], ""),
                },
                _ => r.split_at(r.find(char::is_whitespace).unwrap_or(r.len())),
            };
            value = decode(v);
            rest = tail;
        } else if end == 0 {
            // Junk such as a stray quote: step over one character.
            let n = rest.chars().next().map_or(0, char::len_utf8);
            rest = &rest[n..];
        }
        if !name.is_empty() {
            out.push((name, value));
        }
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        if out.len() > 64 {
            break;
        }
    }
    out
}

fn hides(a: &[(String, String)]) -> bool {
    a.iter().any(|(k, v)| match k.as_str() {
        "hidden" => true,
        "aria-hidden" => v.eq_ignore_ascii_case("true"),
        "style" => {
            let v: String = v.to_ascii_lowercase().split_whitespace().collect();
            let v = format!("{v};");
            [
                "display:none",
                "visibility:hidden",
                "opacity:0;",
                "font-size:0",
            ]
            .iter()
            .any(|p| v.contains(p))
        }
        _ => false,
    })
}

/// The address of a page as the swarm knows it: no fragment, web only.
pub fn clean(base: &Url, href: &str) -> Option<Url> {
    let mut u = base.join(href.trim()).ok()?;
    if !matches!(u.scheme(), "http" | "https")
        || !u.username().is_empty()
        || u.password().is_some()
        || u.as_str().len() > 1024
    {
        return None;
    }
    u.set_fragment(None);
    Some(u)
}

struct Open {
    name: String,
    hidden: bool,
    chrome: bool,
}

pub fn parse(body: &str, base: &Url) -> Parsed {
    let mut out = Parsed::default();
    let mut stack: Vec<Open> = Vec::new();
    let mut block = String::new();
    let mut text = String::new();
    let mut anchor: Option<Link> = None;
    let mut in_title = false;
    let mut nofollow_page = false;
    let mut rest = body;
    let flush = |block: &mut String, text: &mut String| {
        let line = squash(block);
        if !line.is_empty() {
            text.push_str(&line);
            text.push('\n');
        }
        block.clear();
    };
    loop {
        let at = rest.find('<').unwrap_or(rest.len());
        if at > 0 {
            let words = decode(&rest[..at]);
            if in_title {
                out.title.push_str(&words);
            } else {
                if let Some(l) = anchor.as_mut() {
                    l.text.push_str(&words);
                }
                if !stack.last().is_some_and(|o| o.hidden || o.chrome) {
                    block.push_str(&words);
                }
            }
        }
        rest = &rest[at..];
        if rest.is_empty() {
            break;
        }
        if let Some(r) = rest.strip_prefix("<!--") {
            rest = r.find("-->").map_or("", |e| &r[e + 3..]);
            continue;
        }
        let closing = rest.starts_with("</");
        let body_at = if closing { 2 } else { 1 };
        let starts_tag = rest[body_at..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '!' || c == '?');
        if !starts_tag {
            if !stack.last().is_some_and(|o| o.hidden || o.chrome) && !in_title {
                block.push('<');
            }
            rest = &rest[1..];
            continue;
        }
        let Some(end) = tag_end(rest) else { break };
        let tag = &rest[body_at..end];
        rest = &rest[end + 1..];
        let cut = tag
            .find(|c: char| c.is_whitespace() || c == '/')
            .unwrap_or(tag.len());
        let name = tag[..cut].to_ascii_lowercase();
        if !INLINE.contains(&name.as_str()) {
            flush(&mut block, &mut text);
        }
        if closing {
            if name == "title" {
                in_title = false;
            }
            if name == "a" {
                if let Some(mut l) = anchor.take() {
                    l.text = squash(&l.text).chars().take(120).collect();
                    out.links.push(l);
                }
            }
            if let Some(i) = stack.iter().rposition(|o| o.name == name) {
                stack.truncate(i);
            }
            continue;
        }
        let a = attrs(&tag[cut..]);
        let get = |k: &str| a.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        if SKIP.contains(&name.as_str()) {
            if !tag.ends_with('/') {
                let close = format!("</{name}");
                let low = rest.to_ascii_lowercase();
                rest = low.find(&close).map_or("", |e| &rest[e..]);
            }
            continue;
        }
        let up = stack.last();
        let hidden = up.is_some_and(|o| o.hidden) || hides(&a);
        let chrome = up.is_some_and(|o| o.chrome) || CHROME.contains(&name.as_str());
        match name.as_str() {
            "title" => in_title = out.title.is_empty() && !hidden,
            "meta" => {
                let robots = get("name")
                    .is_some_and(|n| matches!(&*n.to_ascii_lowercase(), "robots" | "nexusswarm"));
                if robots {
                    let c = get("content").unwrap_or("").to_ascii_lowercase();
                    let has = |w: &str| c.split(',').any(|p| p.trim() == w);
                    nofollow_page |= has("nofollow") || has("none");
                    out.noindex |= has("noindex") || has("none") || has("noai");
                }
            }
            "link" if get("rel").is_some_and(|r| r.eq_ignore_ascii_case("canonical")) => {
                out.canonical = get("href").and_then(|h| clean(base, h)).map(String::from);
            }
            "a" if !hidden => {
                if let Some(l) = anchor.take() {
                    out.links.push(l);
                }
                let nofollow = get("rel").is_some_and(|r| {
                    r.split_whitespace()
                        .any(|w| w.eq_ignore_ascii_case("nofollow"))
                });
                anchor = get("href")
                    .filter(|_| !nofollow)
                    .and_then(|h| clean(base, h))
                    .map(|u| Link {
                        url: u.into(),
                        text: String::new(),
                    });
            }
            _ => {}
        }
        if !VOID.contains(&name.as_str()) && !tag.ends_with('/') && stack.len() < 512 {
            stack.push(Open {
                name,
                hidden,
                chrome,
            });
        }
    }
    out.links.extend(anchor);
    if nofollow_page {
        out.links.clear();
    }
    flush(&mut block, &mut text);
    out.title = redact(&squash(&out.title)).chars().take(200).collect();
    out.text = redact(&text);
    out
}

/// Removes email addresses and anything with the digits of a phone number.
/// It would rather remove a long number than keep someone's phone.
pub fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let words: Vec<String> = line
            .split(' ')
            .map(|w| match w.split_once('@') {
                Some((a, b)) if !a.is_empty() && b.contains('.') => REMOVED.to_string(),
                _ => w.to_string(),
            })
            .collect();
        let line = words.join(" ");
        let phoney = |c: char| c.is_ascii_digit() || " +()-.".contains(c);
        let mut rest = line.as_str();
        while let Some(at) = rest.find(|c: char| c.is_ascii_digit() || c == '+' || c == '(') {
            out.push_str(&rest[..at]);
            rest = &rest[at..];
            let end = rest.find(|c| !phoney(c)).unwrap_or(rest.len());
            let run = rest[..end].trim_end_matches(|c: char| !c.is_ascii_digit());
            let digits = run.bytes().filter(u8::is_ascii_digit).count();
            let end = if digits >= 10 { run.len() } else { end.max(1) };
            out.push_str(if digits >= 10 { REMOVED } else { &rest[..end] });
            rest = &rest[end..];
        }
        out.push_str(rest);
    }
    out
}

/// Exact pieces of the page text. A stop inside a number or after a short
/// title such as "Dr." does not end a sentence.
pub fn sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut from = 0;
        let mut it = line.char_indices().peekable();
        while let Some((i, c)) = it.next() {
            if !matches!(c, '.' | '!' | '?' | '।') {
                continue;
            }
            let next = i + c.len_utf8();
            let gap = it.peek().is_none_or(|(_, n)| *n == ' ');
            let last = line[from..i].rsplit(' ').next().unwrap_or("");
            let title = c == '.'
                && matches!(
                    last,
                    "Dr" | "Mr" | "Mrs" | "Ms" | "St" | "No" | "Rs" | "vs" | "approx"
                );
            if gap && !title {
                out.push(line[from..next].trim());
                from = next;
            }
        }
        out.push(line[from..].trim());
    }
    out.retain(|s| !s.is_empty());
    out
}
