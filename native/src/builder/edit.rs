//! One change to one source file, at a place the person clicked or a text the
//! agent named. The result must parse, or nothing changes.

use super::compile::{entities, first_problem, jsx_text, quote, source_type, syntax_error};
use super::Fail;
use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{walk, Visit};
use oxc_parser::Parser;
use oxc_span::{GetSpan, Span};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// `at` is `line:column` of the element's `<`, both from 1.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    Text {
        at: String,
        text: String,
    },
    Style {
        at: String,
        name: String,
        value: String,
    },
    Class {
        at: String,
        value: String,
    },
    Remove {
        at: String,
    },
    Replace {
        old: String,
        new: String,
    },
}

#[cfg(test)]
impl Op {
    pub fn text(at: &str, text: &str) -> Self {
        Op::Text {
            at: at.into(),
            text: text.into(),
        }
    }
    pub fn style(at: &str, name: &str, value: &str) -> Self {
        Op::Style {
            at: at.into(),
            name: name.into(),
            value: value.into(),
        }
    }
    pub fn class(at: &str, value: &str) -> Self {
        Op::Class {
            at: at.into(),
            value: value.into(),
        }
    }
    pub fn remove(at: &str) -> Self {
        Op::Remove { at: at.into() }
    }
    pub fn replace(old: &str, new: &str) -> Self {
        Op::Replace {
            old: old.into(),
            new: new.into(),
        }
    }
}

const MAX_NEW: usize = 200_000;

fn offset(src: &str, at: &str) -> Option<u32> {
    let (line, col) = at.split_once(':')?;
    let (line, col): (usize, usize) = (line.parse().ok()?, col.parse().ok()?);
    let start: usize = src
        .split_inclusive('\n')
        .take(line.checked_sub(1)?)
        .map(str::len)
        .sum();
    u32::try_from(start + col.checked_sub(1)?).ok()
}

/// What an edit needs to know of an element, taken out of the parse.
#[derive(Default)]
struct Found {
    span: Span,
    tag: String,
    /// Where a new attribute goes.
    attrs_end: u32,
    children: Span,
    closed_by_itself: bool,
    /// Every child is plain text (or there is none).
    plain: bool,
    in_jsx: bool,
    class: Option<(Span, Option<String>)>,
    style: Option<(Span, Option<Style>)>,
}

#[derive(Default)]
struct Style {
    inner: Span,
    /// name, whole property, its value, the value if it is a literal
    props: Vec<(String, Span, Span, Option<String>)>,
}

struct Finder<'s> {
    src: &'s str,
    at: u32,
    in_jsx: bool,
    found: Option<Found>,
}

impl<'a> Finder<'_> {
    fn take(&self, it: &JSXElement<'a>) -> Found {
        let o = &it.opening_element;
        let name = o.name.span();
        let mut f = Found {
            span: it.span,
            tag: self.src[name.start as usize..name.end as usize].into(),
            attrs_end: o.type_arguments.as_ref().map_or(name.end, |t| t.span.end),
            children: Span::new(
                o.span.end,
                it.closing_element
                    .as_ref()
                    .map_or(o.span.end, |c| c.span.start),
            ),
            closed_by_itself: it.closing_element.is_none(),
            plain: it.children.iter().all(|c| matches!(c, JSXChild::Text(_))),
            in_jsx: self.in_jsx,
            ..Found::default()
        };
        for a in &o.attributes {
            f.attrs_end = a.span().end;
            let JSXAttributeItem::Attribute(a) = a else {
                continue;
            };
            let JSXAttributeName::Identifier(n) = &a.name else {
                continue;
            };
            match n.name.as_str() {
                "className" => {
                    let v = match &a.value {
                        Some(JSXAttributeValue::StringLiteral(s)) => {
                            let s = s.span;
                            Some(entities(
                                &self.src[s.start as usize + 1..s.end as usize - 1],
                            ))
                        }
                        _ => None,
                    };
                    f.class = Some((a.span, v));
                }
                "style" => {
                    let v = match &a.value {
                        Some(JSXAttributeValue::ExpressionContainer(c)) => {
                            match c.expression.as_expression() {
                                Some(Expression::ObjectExpression(o)) => Some(style(o)),
                                _ => None,
                            }
                        }
                        _ => None,
                    };
                    f.style = Some((a.span, v));
                }
                _ => {}
            }
        }
        f
    }
}

fn style(o: &ObjectExpression<'_>) -> Style {
    let props = o
        .properties
        .iter()
        .filter_map(|p| match p {
            ObjectPropertyKind::ObjectProperty(p) => {
                let value = match &p.value {
                    Expression::StringLiteral(s) => Some(s.value.display().to_string()),
                    Expression::NumericLiteral(n) => Some(n.value.to_string()),
                    _ => None,
                };
                Some((
                    p.key.static_name()?.display().to_string(),
                    p.span,
                    p.value.span(),
                    value,
                ))
            }
            ObjectPropertyKind::SpreadProperty(_) => None,
        })
        .collect();
    Style {
        inner: Span::new(o.span.start + 1, o.span.end - 1),
        props,
    }
}

impl<'a> Visit<'a> for Finder<'_> {
    fn visit_jsx_element(&mut self, it: &JSXElement<'a>) {
        if it.span.start == self.at {
            self.found = Some(self.take(it));
            return;
        }
        if self.found.is_some() || self.at < it.span.start || self.at > it.span.end {
            return;
        }
        self.in_jsx = false;
        self.visit_jsx_opening_element(&it.opening_element);
        self.kids(&it.children);
    }
    fn visit_jsx_fragment(&mut self, it: &JSXFragment<'a>) {
        self.kids(&it.children);
    }
}

impl Finder<'_> {
    fn kids(&mut self, list: &[JSXChild<'_>]) {
        for c in list {
            self.in_jsx = matches!(c, JSXChild::Element(_) | JSXChild::Fragment(_));
            walk::walk_jsx_child(self, c);
        }
        self.in_jsx = false;
    }
}

fn find(src: &str, file: &str, at: &str) -> Result<Found, Fail> {
    let gone = || {
        Fail::new(
            "ELEMENT_GONE",
            "Yeh hissa code mein nahi mila, dobara click karein",
        )
    };
    let a = Allocator::default();
    let ret = Parser::new(&a, src, source_type(file)).parse();
    if let Some(p) = first_problem(&ret) {
        return Err(syntax_error(src, &p));
    }
    let mut f = Finder {
        src,
        at: offset(src, at).ok_or_else(gone)?,
        in_jsx: false,
        found: None,
    };
    f.visit_program(&ret.program);
    f.found.ok_or_else(gone)
}

fn cut(src: &str, s: Span, new: &str) -> String {
    format!(
        "{}{new}{}",
        &src[..s.start as usize],
        &src[s.end as usize..]
    )
}

fn escape(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '{' => out.push_str("&#123;"),
            '}' => out.push_str("&#125;"),
            c => out.push(c),
        }
    }
    out
}

fn printable(s: &str, max: usize) -> bool {
    s.chars().count() <= max && !s.chars().any(char::is_control)
}

pub fn apply(src: &str, file: &str, op: &Op) -> Result<String, Fail> {
    let new = match op {
        Op::Replace { old, new } => {
            if old.is_empty() || new.len() > MAX_NEW {
                return Err(Fail::new("EDIT_SIZE", "Badlaav khaali hai ya bahut bada"));
            }
            match src.matches(old.as_str()).count() {
                1 => src.replacen(old.as_str(), new, 1),
                0 => {
                    return Err(Fail::new(
                        "OLD_TEXT_NOT_FOUND",
                        "Purana text file mein nahi hai",
                    ))
                }
                _ => {
                    return Err(Fail::new(
                        "OLD_TEXT_NOT_UNIQUE",
                        "Purana text ek se zyada jagah hai, thoda aur text saath dein",
                    ))
                }
            }
        }
        Op::Text { at, text } => {
            let f = find(src, file, at)?;
            if !printable(text, 5_000) || text.trim() != text {
                return Err(Fail::new(
                    "TEXT_INVALID",
                    "Text ek line ka rakhein, bina aage peeche khaali jagah ke",
                ));
            }
            if !f.plain || f.closed_by_itself {
                return Err(Fail::new(
                    "TEXT_IS_DYNAMIC",
                    "Yeh text code se banta hai. Apne shabdon mein likhein, AI badlega",
                ));
            }
            let raw = &src[f.children.start as usize..f.children.end as usize];
            let body = raw.trim_start();
            let before = &raw[..raw.len() - body.len()];
            let after = &body[body.trim_end().len()..];
            cut(src, f.children, &format!("{before}{}{after}", escape(text)))
        }
        Op::Class { at, value } => {
            let f = find(src, file, at)?;
            let ok = |c: char| !c.is_control() && !"\"'<>&{}".contains(c);
            if value.len() > 2_000 || !value.chars().all(ok) {
                return Err(Fail::new(
                    "CLASS_INVALID",
                    "Class ke naam mein yeh akshar nahi chalte",
                ));
            }
            match f.class {
                Some((_, None)) => {
                    return Err(Fail::new(
                        "CLASS_IS_DYNAMIC",
                        "Yeh class code se banti hai. Apne shabdon mein likhein, AI badlega",
                    ))
                }
                Some((s, Some(_))) => cut(src, s, &format!("className=\"{value}\"")),
                None => cut(
                    src,
                    Span::empty(f.attrs_end),
                    &format!(" className=\"{value}\""),
                ),
            }
        }
        Op::Style { at, name, value } => {
            let word = name.starts_with(|c: char| c.is_ascii_lowercase())
                && name.len() <= 60
                && name.chars().all(|c| c.is_ascii_alphanumeric());
            if !word || !printable(value, 300) {
                return Err(Fail::new(
                    "STYLE_INVALID",
                    "Style ka naam ya value sahi nahi",
                ));
            }
            let f = find(src, file, at)?;
            set_style(src, &f, name, value)?
        }
        Op::Remove { at } => {
            let f = find(src, file, at)?;
            if !f.in_jsx {
                return Err(Fail::new(
                    "ELEMENT_IS_ROOT",
                    "Yeh component ka bahari hissa hai ya list se banta hai, seedha nahi hat sakta",
                ));
            }
            // Take its own line with it when nothing else stands there.
            let start = src[..f.span.start as usize]
                .trim_end_matches([' ', '\t'])
                .len();
            let alone =
                src[..start].ends_with('\n') && src[f.span.end as usize..].starts_with('\n');
            let s = if alone {
                Span::new(start as u32 - 1, f.span.end)
            } else {
                f.span
            };
            cut(src, s, "")
        }
    };
    check(&new, file)?;
    Ok(new)
}

fn set_style(src: &str, f: &Found, name: &str, value: &str) -> Result<String, Fail> {
    let new = format!("{name}: {}", quote(value));
    let Some((_, body)) = &f.style else {
        if value.is_empty() {
            return Ok(src.into());
        }
        let at = Span::empty(f.attrs_end);
        return Ok(cut(src, at, &format!(" style={{{{ {new} }}}}")));
    };
    let body = body.as_ref().ok_or_else(|| {
        Fail::new(
            "STYLE_IS_DYNAMIC",
            "Yeh style code se banta hai. Apne shabdon mein likhein, AI badlega",
        )
    })?;
    if let Some((_, whole, val, _)) = body.props.iter().rev().find(|p| p.0 == name) {
        if !value.is_empty() {
            return Ok(cut(src, *val, &quote(value)));
        }
        let rest = &src[whole.end as usize..body.inner.end as usize];
        let comma = rest.trim_start().strip_prefix(',');
        let s = match comma {
            Some(r) => Span::new(whole.start, body.inner.end - r.trim_start().len() as u32),
            // The last one: its comma stands before it.
            None => {
                let b = src[body.inner.start as usize..whole.start as usize].trim_end();
                let b = b.strip_suffix(',').unwrap_or(b);
                Span::new(body.inner.start + b.len() as u32, whole.end)
            }
        };
        return Ok(cut(src, s, ""));
    }
    if value.is_empty() {
        return Ok(src.into());
    }
    let inner = &src[body.inner.start as usize..body.inner.end as usize];
    let text = inner.trim_end();
    let sep = if text.is_empty() || text.ends_with(',') {
        " "
    } else {
        ", "
    };
    let at = Span::empty(body.inner.start + text.len() as u32);
    let tail = if inner.len() == text.len() { " " } else { "" };
    Ok(cut(src, at, &format!("{sep}{new}{tail}")))
}

/// Code files must still parse. CSS is not checked: a browser skips what it
/// cannot read, and the person sees the result before accepting.
fn check(src: &str, file: &str) -> Result<(), Fail> {
    if file.ends_with(".css") {
        return Ok(());
    }
    let a = Allocator::default();
    let ret = Parser::new(&a, src, source_type(file)).parse();
    match first_problem(&ret) {
        None => Ok(()),
        Some(p) => Err(Fail::new("EDIT_BREAKS_FILE", syntax_error(src, &p).message)),
    }
}

pub fn describe(src: &str, file: &str, at: &str) -> Result<Value, Fail> {
    let f = find(src, file, at)?;
    let children = &src[f.children.start as usize..f.children.end as usize];
    let text = (f.plain && !f.closed_by_itself).then(|| jsx_text(children).trim().to_string());
    let mut styles = Map::new();
    if let Some((_, Some(s))) = &f.style {
        for (name, _, _, value) in &s.props {
            styles.insert(name.clone(), json!(value));
        }
    }
    let code: String = src[f.span.start as usize..f.span.end as usize]
        .chars()
        .take(4_000)
        .collect();
    Ok(json!({
        "file": file, "at": at, "tag": f.tag, "text": text, "code": code,
        "class": f.class.as_ref().map_or(Some(String::new()), |c| c.1.clone()),
        "style": styles,
        "styleFixed": !matches!(&f.style, Some((_, None))),
        "removable": f.in_jsx,
    }))
}
