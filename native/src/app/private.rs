//! Private values stay on this device. The AI sees `{{GSTIN}}`, never the
//! number behind it.
//!
//! - The person's saved details ("facts") are known by name.
//! - Values that look private in a file (PAN, GSTIN, IFSC, UPI id, long
//!   numbers, e-mail) get a name of their own, such as `{{hidden:PAN 1}}`.
//! - What the person types when Nexus asks is known as `{{ask:label}}`.
//!
//! `Shield::hide` runs on every word that leaves for the AI, `Shield::reveal`
//! on every value that comes back. Anything else in a file, such as names and
//! prices that the person did not save, is read by the AI as it stands.

use super::Fail;
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Fact {
    pub name: String,
    pub value: String,
}

/// Shorter values would hide ordinary words and numbers all over a text.
pub const SHORTEST: usize = 4;

pub fn check_fact(f: &Fact) -> Result<(), Fail> {
    let name_ok = !f.name.trim().is_empty()
        && f.name.chars().count() <= 60
        && !f.name.contains(['{', '}', ':'])
        && !f.name.chars().any(char::is_control);
    if !name_ok {
        return Err(Fail::new(
            "FACT_INVALID",
            "Naam 1 se 60 akshar ka ho, aur usme : { } na ho",
        ));
    }
    if f.value.trim().is_empty()
        || f.value.chars().count() > 500
        || f.value.chars().any(char::is_control)
        || f.value.contains("{{")
    {
        return Err(Fail::new(
            "FACT_INVALID",
            "Value ek line ki ho, 500 akshar tak",
        ));
    }
    Ok(())
}

/// Private values of one job, by token.
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct Shield {
    /// token -> value
    known: BTreeMap<String, String>,
}

fn separator(c: char) -> bool {
    matches!(
        c,
        ' ' | '-' | '/' | '.' | ',' | '_' | '\u{a0}' | '\u{2011}' | '\u{2013}'
    )
}

/// Letters and digits only, upper case, each with its place in the text.
fn skeleton(s: &str) -> Vec<(char, usize, usize)> {
    s.char_indices()
        .filter(|(_, c)| !separator(*c))
        .flat_map(|(i, c)| {
            let end = i + c.len_utf8();
            c.to_uppercase().map(move |u| (u, i, end))
        })
        .collect()
}

fn key(s: &str) -> Vec<char> {
    skeleton(s).into_iter().map(|x| x.0).collect()
}

fn token(name: &str) -> String {
    format!("{{{{{name}}}}}")
}

fn name_key(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

impl Shield {
    pub fn learn(&mut self, name: &str, value: &str) {
        self.known.insert(name.trim().into(), value.trim().into());
    }

    pub fn learn_facts(&mut self, facts: &[Fact]) {
        for f in facts {
            self.learn(&f.name, &f.value);
        }
    }

    fn value_of(&self, name: &str) -> Option<&String> {
        let want = name_key(name);
        self.known
            .iter()
            .find(|(n, _)| name_key(n) == want)
            .map(|(_, v)| v)
    }

    /// The text with every private value replaced by its token.
    pub fn hide(&mut self, text: &str) -> String {
        let text = self.hide_known(text);
        self.hide_patterns(&text)
    }

    fn hide_known(&self, text: &str) -> String {
        let mut values: Vec<(Vec<char>, &str)> = self
            .known
            .iter()
            .map(|(n, v)| (key(v), n.as_str()))
            .filter(|(k, _)| k.len() >= SHORTEST)
            .collect();
        values.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then(a.1.cmp(b.1)));
        if values.is_empty() {
            return text.into();
        }
        let sk = skeleton(text);
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        let mut i = 0;
        while i < sk.len() {
            let hit = values.iter().find(|(k, _)| {
                sk.len() - i >= k.len()
                    && sk[i..i + k.len()].iter().zip(k).all(|(a, b)| a.0 == *b)
                    && (k.len() >= 8 || whole_word(text, sk[i].1, sk[i + k.len() - 1].2))
            });
            // Inside a token there is nothing to hide.
            if text[sk[i].1..].starts_with("{{") {
                let end = text[sk[i].1..]
                    .find("}}")
                    .map_or(text.len(), |n| sk[i].1 + n + 2);
                while i < sk.len() && sk[i].1 < end {
                    i += 1;
                }
                continue;
            }
            match hit {
                Some((k, name)) => {
                    out.push_str(&text[at..sk[i].1]);
                    out.push_str(&token(name));
                    at = sk[i + k.len() - 1].2;
                    i += k.len();
                }
                None => i += 1,
            }
        }
        out.push_str(&text[at..]);
        out
    }

    fn hide_patterns(&mut self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while !rest.is_empty() {
            if rest.starts_with("{{") {
                let end = rest.find("}}").map_or(rest.len(), |n| n + 2);
                out.push_str(&rest[..end]);
                rest = &rest[end..];
                continue;
            }
            let Some(first) = rest.chars().next() else {
                break;
            };
            if !first.is_alphanumeric() {
                out.push(first);
                rest = &rest[first.len_utf8()..];
                continue;
            }
            let (len, kind) = private_run(rest);
            let word = &rest[..len];
            match kind {
                Some(kind) => {
                    let name = self.name_for(kind, word);
                    out.push_str(&token(&name));
                }
                None => out.push_str(word),
            }
            rest = &rest[len..];
        }
        out
    }

    fn name_for(&mut self, kind: &str, value: &str) -> String {
        let k = key(value);
        let start = format!("hidden:{kind} ");
        let old = self
            .known
            .iter()
            .find(|(n, v)| n.starts_with(&start) && key(v) == k)
            .map(|(n, _)| n.clone());
        old.unwrap_or_else(|| {
            let n = self.known.keys().filter(|n| n.starts_with(&start)).count() + 1;
            let name = format!("{start}{n}");
            self.known.insert(name.clone(), value.into());
            name
        })
    }

    /// Labels of `{{ask:...}}` that nobody has answered.
    pub fn open_questions(&self, v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) => {
                for name in tokens(s) {
                    if name_key(name).starts_with("ask:")
                        && self.value_of(name).is_none()
                        && !out.iter().any(|o| name_key(o) == name_key(name))
                    {
                        out.push(name.into());
                    }
                }
            }
            Value::Array(a) => a.iter().for_each(|x| self.open_questions(x, out)),
            Value::Object(o) => o.values().for_each(|x| self.open_questions(x, out)),
            _ => {}
        }
    }

    /// Puts the values in. A place whose question was left unanswered comes
    /// back as `Null`, so it stays empty and is never made up.
    pub fn reveal(&self, v: &Value, skipped: &mut Vec<String>) -> Result<Value, Fail> {
        Ok(match v {
            Value::String(s) => {
                let mut out = String::new();
                let mut rest = s.as_str();
                while let Some(i) = rest.find("{{") {
                    out.push_str(&rest[..i]);
                    let end = rest[i..]
                        .find("}}")
                        .ok_or_else(|| Fail::new("FACT_UNKNOWN", "A {{name}} is not closed"))?;
                    let name = rest[i + 2..i + end].trim();
                    match self.value_of(name) {
                        Some(v) if v.is_empty() => {
                            skipped.push(name.trim_start_matches("ask:").trim().into());
                            return Ok(Value::Null);
                        }
                        Some(v) => out.push_str(v),
                        None => {
                            return Err(Fail::new(
                                "FACT_UNKNOWN",
                                "There is no saved detail with this name: write {{ask:label}} and the person is asked",
                            )
                            .with(json!({"name": name})))
                        }
                    }
                    rest = &rest[i + end + 2..];
                }
                out.push_str(rest);
                Value::String(out)
            }
            Value::Array(a) => Value::Array(
                a.iter()
                    .map(|x| self.reveal(x, skipped))
                    .collect::<Result<_, _>>()?,
            ),
            Value::Object(o) => Value::Object(
                o.iter()
                    .map(|(k, x)| Ok((k.clone(), self.reveal(x, skipped)?)))
                    .collect::<Result<_, Fail>>()?,
            ),
            other => other.clone(),
        })
    }

    /// Every text inside a reply to the AI.
    pub fn hide_all(&mut self, v: &mut Value) {
        match v {
            Value::String(s) => *s = self.hide(s),
            Value::Array(a) => a.iter_mut().for_each(|x| self.hide_all(x)),
            Value::Object(o) => o.values_mut().for_each(|x| self.hide_all(x)),
            _ => {}
        }
    }
}

pub fn tokens(s: &str) -> impl Iterator<Item = &str> {
    s.split("{{")
        .skip(1)
        .filter_map(|t| t.split_once("}}").map(|x| x.0.trim()))
}

fn whole_word(text: &str, start: usize, end: usize) -> bool {
    let before = text[..start].chars().next_back();
    let after = text[end..].chars().next();
    !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
}

/// Length of the word (or spaced number) at the start of `s`, and what kind of
/// private value it looks like.
fn private_run(s: &str) -> (usize, Option<&'static str>) {
    let word_end = s.find(|c: char| !(c.is_alphanumeric())).unwrap_or(s.len());
    // name@bank, a.b@mail.example
    let mail_end = s
        .find(|c: char| !(c.is_ascii_alphanumeric() || "._%+-@".contains(c)))
        .unwrap_or(s.len());
    let mail = s[..mail_end].trim_end_matches(['.', '-', '_']);
    if let Some((user, host)) = mail.split_once('@') {
        if !user.is_empty() && host.len() >= 3 && !host.contains('@') {
            return (mail.len(), Some("email or UPI"));
        }
    }
    if s.starts_with(|c: char| c.is_ascii_digit()) {
        // 1234 5678 9012, 98765-43210: single separators between digits.
        let mut digits = 0;
        let mut end = 0;
        let mut gap = false;
        for (i, c) in s.char_indices() {
            if c.is_ascii_digit() {
                digits += 1;
                end = i + 1;
                gap = false;
            } else if (c == ' ' || c == '-') && !gap {
                gap = true;
            } else {
                if c.is_alphanumeric() && !gap {
                    digits = 0; // the start of a mixed word such as a GSTIN
                }
                break;
            }
        }
        if (9..=18).contains(&digits) {
            return (end, Some("number"));
        }
    }
    let word = &s[..word_end];
    let w: Vec<u8> = word.bytes().map(|b| b.to_ascii_uppercase()).collect();
    let shape = |pattern: &str| {
        w.len() == pattern.len()
            && w.iter().zip(pattern.bytes()).all(|(c, p)| match p {
                b'A' => c.is_ascii_uppercase(),
                b'9' => c.is_ascii_digit(),
                b'*' => c.is_ascii_alphanumeric(),
                p => *c == p,
            })
    };
    let kind = if shape("AAAAA9999A") {
        Some("PAN")
    } else if shape("99AAAAA9999A*Z*") {
        Some("GSTIN")
    } else if shape("AAAA0******") && w[5..].iter().any(u8::is_ascii_digit) {
        Some("IFSC")
    } else if shape("A99999AA9999AAA999999") {
        Some("company number")
    } else {
        None
    };
    if kind.is_none() && word.eq_ignore_ascii_case("udyam") {
        let end = s
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .unwrap_or(s.len());
        if s[..end].bytes().filter(u8::is_ascii_digit).count() >= 7 {
            return (end, Some("Udyam"));
        }
    }
    (word_end.max(1), kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shield() -> Shield {
        let mut s = Shield::default();
        s.learn("GSTIN", "29ABCDE1234F1Z5");
        s.learn("Company", "Asha Traders");
        s.learn("City", "Pune");
        s
    }

    #[test]
    fn known_values_are_hidden_in_any_spelling() {
        let mut s = shield();
        for t in [
            "29ABCDE1234F1Z5",
            "29 abcde-1234 f1z5",
            "No.29ABCDE1234F1Z5x",
        ] {
            let h = s.hide(t);
            assert!(h.contains("{{GSTIN}}"), "{h}");
            assert!(!h.to_uppercase().contains("1234"), "{h}");
        }
        assert_eq!(
            s.hide("M/s ASHA  TRADERS, Pune and Punekar"),
            "M/s {{Company}}, {{City}} and Punekar"
        );
    }

    #[test]
    fn unknown_private_looking_values_get_a_name_and_come_back() {
        let mut s = Shield::default();
        let t = "PAN PQRST6789K, a/c 1234 5678 9012, ifsc HDFC0001234, asha@example.test, \
                 UDYAM-KR-03-0012345, 07PQRST6789K1ZA, U12345MH2010PTC123456, 98765-43210.";
        let h = s.hide(t);
        for bad in [
            "6789", "5678", "0001234", "asha@", "0012345", "PTC", "43210",
        ] {
            assert!(!h.contains(bad), "{bad} in {h}");
        }
        let back = s.reveal(&Value::String(h.clone()), &mut vec![]).unwrap();
        assert_eq!(back, t);
        assert_eq!(s.hide(t), h, "same value, same name");
        let plain = "Rs 1,25,000 on 12-05-2026, clause 4.2.1, ISO 9001, 500 bags";
        assert_eq!(s.hide(plain), plain);
    }

    #[test]
    fn an_unknown_name_is_refused_and_an_unanswered_one_stays_empty() {
        let mut s = shield();
        let e = s.reveal(&json!("{{Turnover}}"), &mut vec![]).unwrap_err();
        assert_eq!(e.code, "FACT_UNKNOWN");
        let v = json!({"a": "Rs {{ask:Turnover}}", "b": ["{{gstin}}"]});
        let mut open = vec![];
        s.open_questions(&v, &mut open);
        assert_eq!(open, ["ask:Turnover"]);
        s.learn("ask:Turnover", "");
        let mut skipped = vec![];
        let got = s.reveal(&v, &mut skipped).unwrap();
        assert_eq!(got, json!({"a": null, "b": ["29ABCDE1234F1Z5"]}));
        assert_eq!(skipped, ["Turnover"]);
    }
}
