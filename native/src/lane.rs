//! Runs a learned form task without a browser (docs/LANE.md).
//!
//! This file knows nothing of Chrome and makes no system-specific call, so
//! that it can later be built for other systems. The caller brings the
//! permission check and the once-only record. Learning lives in
//! `engine/lane_learn.rs`.
//!
//! Every doubt is a stop. Before the send a stop is harmless and the task can
//! go to the browser; after it the outcome is unknown and nothing is retried.

use html5ever::interface::{ElemName, ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{Attribute, LocalName, Namespace, QualName};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::rc::Rc;
use std::time::Duration;
use url::Url;

const MAX_PAGE: usize = 8 << 20;
const MAX_HOPS: usize = 5;
const WAIT: Duration = Duration::from_secs(15);
/// Says what it is; no other program's name.
const AGENT: &str = "Nexus-lane/0.1";

pub type Inputs = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq)]
pub struct Stop {
    pub code: &'static str,
    pub why: String,
    /// Something may have reached the site.
    pub sent: bool,
}

pub fn stop(code: &'static str, why: impl Into<String>) -> Stop {
    Stop {
        code,
        why: why.into(),
        sent: false,
    }
}

impl Stop {
    fn after_send(mut self) -> Self {
        self.code = "LANE_OUTCOME_UNKNOWN";
        self.sent = true;
        self
    }

    pub fn json(&self) -> Value {
        let next = if self.sent {
            "Look at the site before anything else. Do not send again."
        } else {
            "Nothing was sent. Do this task in the browser, then learn it again."
        };
        json!({"ok": false, "error": {"code": self.code, "message": self.why, "sent": self.sent,
               "retryable": false, "nextStep": next}})
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// `fill`, `select` (by option value) or `check`.
    pub op: String,
    pub target: String,
    #[serde(default)]
    pub value: String,
}

/// What proves the result: this element's text holds this.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub target: String,
    pub contains: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub url: String,
    pub steps: Vec<Step>,
    pub submit: String,
    pub check: Check,
}

/// A learned task. It holds no value that anyone typed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workflow {
    pub version: u32,
    pub task: Task,
    /// Hash of the form's shape and of the page's scripts.
    pub shape: String,
    /// Names of the cookies that the page sets.
    pub cookies: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub body: String,
}

pub fn sha256_hex(data: &[u8]) -> String {
    let d = ring::digest::digest(&ring::digest::SHA256, data);
    d.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// `{{name}}` inside a text; an unknown name is a stop.
pub fn put(text: &str, inputs: &Inputs) -> Result<String, Stop> {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("{{") {
        let (name, tail) = after
            .split_once("}}")
            .ok_or_else(|| stop("LANE_INVALID", "A blank is not closed"))?;
        let v = inputs
            .get(name)
            .ok_or_else(|| stop("LANE_INPUT_MISSING", format!("No value for {name}")))?;
        out.push_str(before);
        out.push_str(v);
        rest = tail;
    }
    out.push_str(rest);
    Ok(out)
}

// ---- The page. ----

struct Node {
    /// None: text.
    name: Option<Rc<QualName>>,
    parent: Option<usize>,
    kids: Vec<usize>,
    attrs: Vec<(String, String)>,
    text: String,
    form: Option<usize>,
    inner: Option<usize>,
}

/// Page tree by the HTML standard's own rules. Unless `all` is set, it keeps
/// text and attributes only where the task can need them.
pub struct Page {
    nodes: RefCell<Vec<Node>>,
    /// Each element name once, however many elements carry it.
    names: RefCell<HashSet<Rc<QualName>>>,
    wanted: String,
    all: bool,
}

#[derive(Debug)]
pub struct Name(Rc<QualName>);
impl ElemName for Name {
    fn ns(&self) -> &Namespace {
        &self.0.ns
    }
    fn local_name(&self) -> &LocalName {
        &self.0.local
    }
}

const FIELDS: &[&str] = &[
    "input", "select", "textarea", "button", "option", "optgroup",
];
const KEEP_ATTRS: &[&str] = &["form", "fieldset", "script", "meta", "base", "object"];
const KEEP_TEXT: &[&str] = &["option", "textarea", "script"];

impl Page {
    /// `wanted` is the id of the element whose text is to be read later.
    pub fn parse(html: &str, wanted: &str, all: bool) -> Page {
        let sink = Page {
            nodes: RefCell::new(Vec::new()),
            names: RefCell::default(),
            wanted: wanted.trim_start_matches('#').to_string(),
            all,
        };
        sink.add(None);
        // In pieces, so that the parser never holds the page a second time.
        let mut p = html5ever::parse_document(sink, Default::default());
        let mut rest = html;
        while !rest.is_empty() {
            let mut at = rest.len().min(16 * 1024);
            while !rest.is_char_boundary(at) {
                at -= 1;
            }
            let (now, later) = rest.split_at(at);
            p.process(now.into());
            rest = later;
        }
        p.finish()
    }

    fn add(&self, name: Option<Rc<QualName>>) -> usize {
        let mut n = self.nodes.borrow_mut();
        n.push(Node {
            name,
            parent: None,
            kids: Vec::new(),
            attrs: Vec::new(),
            text: String::new(),
            form: None,
            inner: None,
        });
        n.len() - 1
    }

    fn keeps_text(&self, mut at: usize) -> bool {
        if self.all {
            return true;
        }
        let n = self.nodes.borrow();
        loop {
            let x = &n[at];
            let local = x.name.as_ref().map_or("", |q| &*q.local);
            let id = x.attrs.iter().find(|(k, _)| k == "id");
            if KEEP_TEXT.contains(&local) || id.is_some_and(|(_, v)| *v == self.wanted) {
                return true;
            }
            match x.parent {
                Some(p) => at = p,
                None => return false,
            }
        }
    }

    fn cut(&self, at: usize) {
        let mut n = self.nodes.borrow_mut();
        if let Some(p) = n[at].parent.take() {
            n[p].kids.retain(|k| *k != at);
        }
    }

    /// Puts a child under `parent`, before `before` or last.
    fn insert(&self, parent: usize, before: Option<usize>, child: NodeOrText<usize>) {
        let pos = |n: &Vec<Node>| {
            before
                .and_then(|b| n[parent].kids.iter().position(|k| *k == b))
                .unwrap_or(n[parent].kids.len())
        };
        let id = match child {
            NodeOrText::AppendNode(id) => {
                self.cut(id);
                id
            }
            NodeOrText::AppendText(t) => {
                if !self.keeps_text(parent) {
                    return;
                }
                let last = {
                    let n = self.nodes.borrow();
                    let i = pos(&n);
                    i.checked_sub(1).map(|i| n[parent].kids[i])
                };
                if let Some(l) = last.filter(|l| self.nodes.borrow()[*l].name.is_none()) {
                    self.nodes.borrow_mut()[l].text.push_str(&t);
                    return;
                }
                let id = self.add(None);
                self.nodes.borrow_mut()[id].text = t.to_string();
                id
            }
        };
        let mut n = self.nodes.borrow_mut();
        let i = pos(&n);
        n[parent].kids.insert(i, id);
        n[id].parent = Some(parent);
    }

    fn local(&self, at: usize) -> String {
        let n = self.nodes.borrow();
        n[at]
            .name
            .as_ref()
            .map_or(String::new(), |q| q.local.to_string())
    }

    fn attr(&self, at: usize, name: &str) -> Option<String> {
        let n = self.nodes.borrow();
        let hit = n[at].attrs.iter().find(|(k, _)| k == name);
        hit.map(|(_, v)| v.clone())
    }

    fn text(&self, at: usize) -> String {
        let n = self.nodes.borrow();
        let mut out = String::new();
        let mut todo = vec![at];
        while let Some(x) = todo.pop() {
            let hidden = n[x].name.as_ref().is_some_and(|q| {
                x != at && matches!(&*q.local, "script" | "style" | "template" | "noscript")
            });
            if !hidden {
                out.push_str(&n[x].text);
                todo.extend(n[x].kids.iter().rev());
            }
        }
        out
    }

    /// Everything under `at`, in page order.
    fn under(&self, at: usize) -> Vec<usize> {
        let n = self.nodes.borrow();
        let mut out = Vec::new();
        let mut todo = vec![at];
        while let Some(x) = todo.pop() {
            out.push(x);
            todo.extend(n[x].kids.iter().rev());
        }
        out
    }

    fn by_id(&self, target: &str) -> Result<usize, Stop> {
        let id = target.trim_start_matches('#');
        let all = self.under(0);
        let mut hits = all
            .iter()
            .filter(|x| self.attr(**x, "id").as_deref() == Some(id));
        match (hits.next(), hits.next()) {
            (Some(x), None) => Ok(*x),
            (None, _) => Err(stop(
                "LANE_PAGE_CHANGED",
                format!("{target} is not on the page"),
            )),
            _ => Err(stop(
                "LANE_PAGE_CHANGED",
                format!("{target} is there twice"),
            )),
        }
    }

    /// The text of the wanted element, as a person would read it.
    pub fn read(&self, target: &str) -> Result<String, Stop> {
        let t = self.text(self.by_id(target)?);
        Ok(t.split_whitespace().collect::<Vec<_>>().join(" "))
    }

    /// The form that the submit button belongs to, and its fields.
    fn form(&self, submit: &str) -> Result<(usize, usize, Vec<usize>), Stop> {
        let button = self.by_id(submit)?;
        let form = self
            .owner(button)
            .ok_or_else(|| stop("LANE_PAGE_CHANGED", "The button belongs to no form"))?;
        let fields = self
            .under(0)
            .into_iter()
            .filter(|x| matches!(&*self.local(*x), "input" | "select" | "textarea" | "button"))
            .filter(|x| self.owner(*x) == Some(form))
            .collect();
        Ok((button, form, fields))
    }

    fn owner(&self, at: usize) -> Option<usize> {
        if let Some(id) = self.attr(at, "form") {
            let hit = self.by_id(&id).ok()?;
            return (self.local(hit) == "form").then_some(hit);
        }
        let n = self.nodes.borrow();
        let mut up = n[at].parent;
        while let Some(p) = up {
            if n[p].name.as_ref().is_some_and(|q| &*q.local == "form") {
                return Some(p);
            }
            up = n[p].parent;
        }
        n[at].form
    }

    /// Changes when the form or any script of the page changes. Values of
    /// hidden fields are left out: sites put fresh tokens there.
    pub fn shape(&self, submit: &str) -> Result<String, Stop> {
        let (_, form, fields) = self.form(submit)?;
        let mut s = String::new();
        let mut line = |x: usize, names: &[&str], text: bool| {
            s.push_str(&self.local(x));
            for k in names {
                s.push_str(&format!("|{k}={:?}", self.attr(x, k)));
            }
            if text {
                s.push_str(&format!("|{:?}", self.text(x)));
            }
            s.push('\n');
        };
        line(
            form,
            &[
                "action",
                "method",
                "enctype",
                "accept-charset",
                "target",
                "novalidate",
                "onsubmit",
            ],
            false,
        );
        for x in fields {
            line(
                x,
                &[
                    "id",
                    "name",
                    "type",
                    "form",
                    "formaction",
                    "formmethod",
                    "formenctype",
                    "required",
                    "maxlength",
                    "minlength",
                    "pattern",
                    "min",
                    "max",
                    "step",
                    "disabled",
                    "readonly",
                    "multiple",
                    "dirname",
                ],
                false,
            );
            for o in self
                .under(x)
                .into_iter()
                .filter(|o| self.local(*o) == "option")
            {
                line(o, &["value", "disabled"], true);
            }
        }
        for x in self.under(0) {
            match &*self.local(x) {
                "script" => line(x, &["src", "type"], true),
                "base" => line(x, &["href"], false),
                "meta" => line(x, &["http-equiv", "charset"], false),
                _ => {}
            }
        }
        Ok(sha256_hex(s.as_bytes()))
    }

    /// The request that a browser without scripts would send for this task.
    pub fn request(&self, at: &str, task: &Task, inputs: &Inputs) -> Result<Request, Stop> {
        let no = |why: String| stop("LANE_UNSUPPORTED", why);
        let (button, form, fields) = self.form(&task.submit)?;
        let mut typed: BTreeMap<usize, String> = BTreeMap::new();
        for s in &task.steps {
            let x = self.by_id(&s.target)?;
            if !fields.contains(&x) {
                return Err(no(format!("{} is not in the form", s.target)));
            }
            let v = put(&s.value, inputs)?;
            self.takes(x, s, &v)?;
            typed.insert(x, v);
        }
        let mut pairs: Vec<(String, String)> = Vec::new();
        for x in fields {
            let name = self.attr(x, "name").unwrap_or_default();
            let kind = self.kind(x);
            let submitter = matches!(&*kind, "submit" | "image" | "button" | "reset");
            let mut set = typed.get(&x).cloned();
            let required = self.attr(x, "required").is_some();
            if self.off(x) {
                if set.is_some() || x == button {
                    return Err(stop("LANE_PAGE_CHANGED", "A field of the task is disabled"));
                }
                continue;
            }
            if self.attr(x, "dirname").is_some() || name == "_charset_" || kind == "image" {
                return Err(no(format!("A form with {name} needs the browser")));
            }
            if submitter && x != button {
                continue;
            }
            let mut values = Vec::new();
            match &*kind {
                "submit" => values.push(self.attr(x, "value").unwrap_or_default()),
                "checkbox" | "radio" => {
                    if kind == "radio" && set.is_some() {
                        return Err(no("Radio buttons are not learned yet".into()));
                    }
                    if set.take().is_some() || self.attr(x, "checked").is_some() {
                        values.push(self.attr(x, "value").unwrap_or_else(|| "on".into()));
                    } else if required {
                        return Err(stop("LANE_INPUT_REFUSED", format!("{name} must be ticked")));
                    }
                }
                "select" => {
                    let opts: Vec<usize> = self
                        .under(x)
                        .into_iter()
                        .filter(|o| self.local(*o) == "option")
                        .collect();
                    if self.attr(x, "multiple").is_some() {
                        return Err(no("Multiple choice is not learned yet".into()));
                    }
                    let on = |o: &&usize| !self.off(**o);
                    let marked = opts.iter().rfind(|o| self.attr(**o, "selected").is_some());
                    let own = marked
                        .or_else(|| opts.iter().find(on))
                        .map(|o| self.option(*o));
                    values.extend(set.or(own));
                    if required && values.iter().all(String::is_empty) {
                        return Err(stop("LANE_INPUT_REFUSED", format!("{name} is required")));
                    }
                }
                "file" | "password" => return Err(no(format!("A {kind} field needs the browser"))),
                _ => {
                    let own = if kind == "textarea" {
                        let t = self.text(x);
                        t.strip_prefix('\n').unwrap_or(&t).to_string()
                    } else {
                        self.attr(x, "value").unwrap_or_default()
                    };
                    let v = set.unwrap_or(own);
                    if required && v.is_empty() && kind != "hidden" {
                        return Err(stop("LANE_INPUT_REFUSED", format!("{name} is required")));
                    }
                    values.push(v);
                }
            }
            if !name.is_empty() {
                pairs.extend(values.into_iter().map(|v| (name.clone(), v)));
            }
        }
        let of = |on_button: &str, on_form: &str| {
            self.attr(button, on_button)
                .or_else(|| self.attr(form, on_form))
        };
        let method = of("formmethod", "method")
            .unwrap_or_default()
            .to_ascii_uppercase();
        let enctype = of("formenctype", "enctype")
            .unwrap_or_default()
            .to_ascii_lowercase();
        let charset = self
            .attr(form, "accept-charset")
            .unwrap_or_else(|| "utf-8".into());
        if method == "DIALOG" || !charset.eq_ignore_ascii_case("utf-8") {
            return Err(no("This kind of form needs the browser".into()));
        }
        let base = self.under(0).into_iter().find(|x| self.local(*x) == "base");
        let bad = |_| stop("LANE_UNSUPPORTED", "The form's address cannot be read");
        let mut root = Url::parse(at).map_err(bad)?;
        if let Some(h) = base.and_then(|b| self.attr(b, "href")) {
            root = root.join(&h).map_err(bad)?;
        }
        let mut url = match of("formaction", "action").filter(|a| !a.trim().is_empty()) {
            Some(a) => root.join(a.trim()).map_err(bad)?,
            None => Url::parse(at).map_err(bad)?,
        };
        url.set_fragment(None);
        // Line ends go out as CR LF, as the standard says.
        let crlf = |s: &str| {
            s.replace("\r\n", "\n")
                .replace('\r', "\n")
                .replace('\n', "\r\n")
        };
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(pairs.iter().map(|(k, v)| (crlf(k), crlf(v))))
            .finish();
        if method == "POST" {
            if !matches!(&*enctype, "" | "application/x-www-form-urlencoded") {
                return Err(no("A multipart form needs the browser".into()));
            }
            return Ok(Request {
                method,
                url: url.into(),
                body,
            });
        }
        url.set_query(Some(&body));
        Ok(Request {
            method: "GET".into(),
            url: url.into(),
            body: String::new(),
        })
    }

    fn kind(&self, x: usize) -> String {
        let local = self.local(x);
        let t = self
            .attr(x, "type")
            .unwrap_or_default()
            .to_ascii_lowercase();
        match &*local {
            "input" => {
                if t.is_empty() {
                    "text".into()
                } else {
                    t
                }
            }
            "button" => {
                if t.is_empty() {
                    "submit".into()
                } else {
                    t
                }
            }
            _ => local,
        }
    }

    fn off(&self, x: usize) -> bool {
        let mut at = Some(x);
        while let Some(p) = at {
            let l = self.local(p);
            if (p == x || l == "fieldset" || l == "optgroup") && self.attr(p, "disabled").is_some()
            {
                return true;
            }
            at = self.nodes.borrow()[p].parent;
        }
        false
    }

    fn option(&self, o: usize) -> String {
        self.attr(o, "value").unwrap_or_else(|| {
            self.text(o)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
    }

    /// Would the browser let a person enter this here?
    fn takes(&self, x: usize, s: &Step, v: &str) -> Result<(), Stop> {
        let kind = self.kind(x);
        let refuse = |why: &str| Err(stop("LANE_INPUT_REFUSED", format!("{} {why}", s.target)));
        let fits = match &*s.op {
            "select" => kind == "select",
            "check" => kind == "checkbox",
            "fill" => matches!(
                &*kind,
                "text" | "search" | "tel" | "email" | "number" | "date" | "textarea"
            ),
            _ => false,
        };
        if !fits || self.attr(x, "readonly").is_some() || self.attr(x, "pattern").is_some() {
            return Err(stop(
                "LANE_UNSUPPORTED",
                format!("{} needs the browser", s.target),
            ));
        }
        if kind == "select" {
            let opts = self
                .under(x)
                .into_iter()
                .filter(|o| self.local(*o) == "option");
            let hits = opts
                .filter(|o| self.option(*o) == v && !self.off(*o))
                .count();
            return if hits == 1 {
                Ok(())
            } else {
                refuse("has no such single option")
            };
        }
        let len = v.encode_utf16().count();
        let limit = |k: &str| self.attr(x, k).and_then(|n| n.trim().parse::<usize>().ok());
        if limit("maxlength").is_some_and(|m| len > m)
            || limit("minlength").is_some_and(|m| len < m)
        {
            return refuse("does not take this length");
        }
        if kind != "textarea" && (v.contains(['\n', '\r']) || v.trim() != v) {
            return refuse("takes one line without spaces around it");
        }
        let digits = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
        let good = match &*kind {
            "date" => {
                let p: Vec<_> = v.split('-').collect();
                p.len() == 3
                    && digits(p[0], 4)
                    && digits(p[1], 2)
                    && digits(p[2], 2)
                    && real_day(&p)
            }
            "number" => !v.is_empty() && v.len() < 16 && v.bytes().all(|b| b.is_ascii_digit()),
            "email" => {
                let ok = |b: u8| b.is_ascii_alphanumeric() || b"@.-_+".contains(&b);
                v.bytes().all(ok)
                    && v.split('@').filter(|p| !p.is_empty()).count() == 2
                    && v.matches('@').count() == 1
            }
            _ => true,
        };
        // Limits of a date or number are text the page may word in ways this
        // does not judge; ISO dates and equal-length digits compare as text.
        let num = |s: &str| s.parse::<u64>().ok();
        let out = |k: &str, less: bool| {
            self.attr(x, k).is_some_and(|m| match &*kind {
                "date" => {
                    if less {
                        *v < *m
                    } else {
                        *v > *m
                    }
                }
                "number" => match (num(v), num(&m)) {
                    (Some(a), Some(b)) => {
                        if less {
                            a < b
                        } else {
                            a > b
                        }
                    }
                    _ => true,
                },
                _ => false,
            })
        };
        if !good || out("min", true) || out("max", false) || self.attr(x, "step").is_some() {
            return refuse("does not take this value");
        }
        Ok(())
    }
}

fn real_day(p: &[&str]) -> bool {
    let n = |s: &str| s.parse::<u32>().unwrap_or(0);
    let (y, m, d) = (n(p[0]), n(p[1]), n(p[2]));
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let last = match m {
        2 => 28 + u32::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => 0,
    };
    y > 0 && (1..=last).contains(&d)
}

impl TreeSink for Page {
    type Handle = usize;
    type Output = Page;
    type ElemName<'a> = Name;

    fn finish(self) -> Page {
        self
    }
    fn parse_error(&self, _: Cow<'static, str>) {}
    fn get_document(&self) -> usize {
        0
    }
    fn elem_name<'a>(&'a self, t: &'a usize) -> Name {
        Name(
            self.nodes.borrow()[*t]
                .name
                .clone()
                .expect("asked for elements only"),
        )
    }
    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> usize {
        let local = name.local.to_string();
        let whole = self.all || FIELDS.contains(&&*local) || KEEP_ATTRS.contains(&&*local);
        let kept = attrs
            .into_iter()
            .filter(|a| whole || &*a.name.local == "id")
            .map(|a| (a.name.local.to_string(), a.value.to_string()))
            .collect();
        let mut names = self.names.borrow_mut();
        let name = names.get(&name).cloned().unwrap_or_else(|| {
            let n = Rc::new(name);
            names.insert(n.clone());
            n
        });
        let id = self.add(Some(name));
        let inner = flags.template.then(|| self.add(None));
        let mut n = self.nodes.borrow_mut();
        n[id].attrs = kept;
        n[id].inner = inner;
        id
    }
    fn create_comment(&self, _: StrTendril) -> usize {
        self.add(None)
    }
    fn create_pi(&self, _: StrTendril, _: StrTendril) -> usize {
        self.add(None)
    }
    fn append(&self, parent: &usize, child: NodeOrText<usize>) {
        self.insert(*parent, None, child);
    }
    fn append_based_on_parent_node(&self, el: &usize, prev: &usize, child: NodeOrText<usize>) {
        if self.nodes.borrow()[*el].parent.is_some() {
            self.append_before_sibling(el, child);
        } else {
            self.append(prev, child);
        }
    }
    fn append_doctype_to_document(&self, _: StrTendril, _: StrTendril, _: StrTendril) {}
    fn get_template_contents(&self, t: &usize) -> usize {
        self.nodes.borrow()[*t]
            .inner
            .expect("asked for templates only")
    }
    fn same_node(&self, x: &usize, y: &usize) -> bool {
        x == y
    }
    fn set_quirks_mode(&self, _: QuirksMode) {}
    fn append_before_sibling(&self, sibling: &usize, child: NodeOrText<usize>) {
        let parent = self.nodes.borrow()[*sibling].parent;
        if let Some(p) = parent {
            self.insert(p, Some(*sibling), child);
        }
    }
    fn add_attrs_if_missing(&self, t: &usize, attrs: Vec<Attribute>) {
        let mut n = self.nodes.borrow_mut();
        for a in attrs {
            let k = a.name.local.to_string();
            if !n[*t].attrs.iter().any(|(x, _)| *x == k) {
                n[*t].attrs.push((k, a.value.to_string()));
            }
        }
    }
    fn associate_with_form(&self, t: &usize, form: &usize, _: (&usize, Option<&usize>)) {
        self.nodes.borrow_mut()[*t].form = Some(*form);
    }
    fn remove_from_parent(&self, t: &usize) {
        self.cut(*t);
    }
    fn reparent_children(&self, from: &usize, to: &usize) {
        let kids = std::mem::take(&mut self.nodes.borrow_mut()[*from].kids);
        for k in kids {
            self.nodes.borrow_mut()[k].parent = None;
            self.insert(*to, None, NodeOrText::AppendNode(k));
        }
    }
}

// ---- The wire. ----

pub struct Answer {
    pub status: u16,
    pub url: String,
    pub html: String,
}

/// Status, headers, body.
type Raw = (u16, Vec<(String, String)>, Vec<u8>);

/// One run's connection to one site, with that site's cookies.
pub struct Wire<'a> {
    /// The permission: may this request leave?
    pub allow: &'a dyn Fn(&str, &str) -> bool,
    pub cookies: BTreeMap<String, String>,
    pub requests: u32,
}

impl Wire<'_> {
    fn once(&mut self, r: &Request, from: Option<&str>) -> Result<Raw, Stop> {
        let bad = |why: &str| stop("LANE_NETWORK", why);
        let url = Url::parse(&r.url).map_err(|_| bad("Bad address"))?;
        if url.scheme() != "http" {
            return Err(stop(
                "LANE_UNSUPPORTED",
                "Only http pages in this experiment",
            ));
        }
        if !(self.allow)(&r.method, &r.url) {
            return Err(stop(
                "LANE_NOT_APPROVED",
                "The permission does not cover this request",
            ));
        }
        let host = url.host_str().ok_or_else(|| bad("No host"))?;
        let port = url.port_or_known_default().unwrap_or(80);
        let addr = (host, port)
            .to_socket_addrs()
            .ok()
            .and_then(|mut a| a.next())
            .ok_or_else(|| bad("The site's name is not known"))?;
        let mut s = TcpStream::connect_timeout(&addr, WAIT).map_err(|_| bad("No connection"))?;
        let _ = s.set_read_timeout(Some(WAIT));
        let _ = s.set_write_timeout(Some(WAIT));
        let path = match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_string(),
        };
        let mut head = format!(
            "{} {path} HTTP/1.1\r\nHost: {}\r\nUser-Agent: {AGENT}\r\nAccept: text/html\r\n\
             Accept-Encoding: identity\r\nConnection: close\r\n",
            r.method,
            &url[url::Position::BeforeHost..url::Position::AfterPort]
        );
        if !self.cookies.is_empty() {
            let all: Vec<_> = self
                .cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            head.push_str(&format!("Cookie: {}\r\n", all.join("; ")));
        }
        if let Some(f) = from {
            head.push_str(&format!(
                "Referer: {f}\r\nOrigin: {}\r\n",
                url.origin().ascii_serialization()
            ));
        }
        if r.method == "POST" {
            head.push_str(&format!(
                "Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n",
                r.body.len()
            ));
        }
        head.push_str("\r\n");
        head.push_str(&r.body);
        self.requests += 1;
        s.write_all(head.as_bytes())
            .map_err(|_| bad("The connection broke"))?;
        let mut raw = Vec::new();
        s.take(MAX_PAGE as u64 + 1)
            .read_to_end(&mut raw)
            .map_err(|_| bad("No full answer"))?;
        let end = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| bad("No answer"))?;
        let top = String::from_utf8_lossy(&raw[..end]).into_owned();
        let mut lines = top.lines();
        let status = lines
            .next()
            .and_then(|l| l.split(' ').nth(1))
            .and_then(|c| c.parse().ok())
            .ok_or_else(|| bad("No status"))?;
        let heads: Vec<(String, String)> = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.to_ascii_lowercase(), v.trim().to_string()))
            .collect();
        let get = |k: &str| heads.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        let mut body = raw.split_off(end + 4);
        drop(raw);
        if get("transfer-encoding").is_some_and(|t| t.eq_ignore_ascii_case("chunked")) {
            body = unchunk(&body).ok_or_else(|| bad("A broken answer"))?;
        } else if let Some(n) = get("content-length") {
            // A cut-off page can look like a whole one.
            if n.parse() != Ok(body.len()) {
                return Err(bad("The answer was cut off"));
            }
        }
        if body.len() >= MAX_PAGE {
            return Err(bad("The page is too large"));
        }
        for (_, v) in heads.iter().filter(|(k, _)| k == "set-cookie") {
            let mut parts = v.split(';');
            if let Some((k, val)) = parts.next().and_then(|p| p.split_once('=')) {
                let rest = parts.collect::<String>().to_ascii_lowercase();
                if rest.contains("max-age=0") || val.is_empty() {
                    self.cookies.remove(k.trim());
                } else {
                    self.cookies.insert(k.trim().into(), val.trim().into());
                }
            }
        }
        Ok((status, heads, body))
    }

    /// Sends and follows redirects on the same origin. A redirect after a POST
    /// is always read with GET; one that asks to send again is a stop.
    pub fn go(&mut self, r: &Request, from: Option<&str>) -> Result<Answer, Stop> {
        let origin = |u: &str| Url::parse(u).map(|u| u.origin().ascii_serialization()).ok();
        let home = origin(&r.url);
        let mut r = r.clone();
        for _ in 0..MAX_HOPS {
            let (status, heads, body) = self.once(&r, from)?;
            let get = |k: &str| heads.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                if matches!(status, 307 | 308) && r.method != "GET" {
                    return Err(stop(
                        "LANE_PAGE_CHANGED",
                        "The site asks to send again elsewhere",
                    ));
                }
                let to = get("location").and_then(|l| Url::parse(&r.url).ok()?.join(l).ok());
                let to = to.ok_or_else(|| stop("LANE_PAGE_CHANGED", "A redirect to nowhere"))?;
                if origin(to.as_str()) != home {
                    return Err(stop("LANE_PAGE_CHANGED", "A redirect to another site"));
                }
                r = Request {
                    method: "GET".into(),
                    url: to.into(),
                    body: String::new(),
                };
                continue;
            }
            let kind = get("content-type").unwrap_or("").to_ascii_lowercase();
            if !kind.starts_with("text/html") {
                return Err(stop("LANE_PAGE_CHANGED", "The answer is no web page"));
            }
            if kind.contains("charset=") && !kind.contains("utf-8") {
                return Err(stop("LANE_UNSUPPORTED", "The page is not in UTF-8"));
            }
            let html = String::from_utf8(body)
                .map_err(|_| stop("LANE_UNSUPPORTED", "The page is not in UTF-8"))?;
            return Ok(Answer {
                status,
                url: r.url,
                html,
            });
        }
        Err(stop("LANE_PAGE_CHANGED", "Too many redirects"))
    }
}

fn unchunk(mut b: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let i = b.windows(2).position(|w| w == b"\r\n")?;
        let size = std::str::from_utf8(&b[..i]).ok()?.split(';').next()?.trim();
        let n = usize::from_str_radix(size, 16).ok()?;
        b = &b[i + 2..];
        if n == 0 {
            return Some(out);
        }
        out.extend_from_slice(b.get(..n)?);
        b = b.get(n.checked_add(2)?..)?;
    }
}

/// Reads the task's page and refuses any but the learned one.
pub fn open(
    wire: &mut Wire<'_>,
    task: &Task,
    shape: Option<&str>,
) -> Result<(String, Page, String), Stop> {
    let get = Request {
        method: "GET".into(),
        url: task.url.clone(),
        body: String::new(),
    };
    let a = wire.go(&get, None)?;
    if a.status != 200 {
        return Err(stop(
            "LANE_PAGE_CHANGED",
            format!("The page answers {}", a.status),
        ));
    }
    let page = Page::parse(&a.html, "", false);
    let now = page.shape(&task.submit)?;
    if shape.is_some_and(|s| s != now) {
        return Err(stop(
            "LANE_PAGE_CHANGED",
            "The form or a script is not as it was learned",
        ));
    }
    Ok((a.url, page, now))
}

/// The run. `once` is asked right before a request that can change something
/// and must keep its answer on disk: true only the first time for this run.
pub fn run(
    w: &Workflow,
    inputs: &Inputs,
    wire: &mut Wire<'_>,
    once: &mut dyn FnMut(&Request) -> Result<(), Stop>,
) -> Result<Value, Stop> {
    if w.version != 1 {
        return Err(stop("LANE_INVALID", "This workflow is of another version"));
    }
    let want = put(&w.task.check.contains, inputs)?;
    let (at, page, _) = open(wire, &w.task, Some(&w.shape))?;
    if w.cookies.iter().any(|c| !wire.cookies.contains_key(c)) {
        return Err(stop(
            "LANE_PAGE_CHANGED",
            "A cookie of the learned page is missing",
        ));
    }
    let req = page.request(&at, &w.task, inputs)?;
    drop(page);
    if !(wire.allow)(&req.method, &req.url) {
        return Err(stop(
            "LANE_NOT_APPROVED",
            "The permission does not cover this send",
        ));
    }
    let sends = req.method != "GET";
    if sends {
        once(&req)?;
    }
    let mark = |s: Stop| if sends { s.after_send() } else { s };
    let a = wire.go(&req, Some(&at)).map_err(mark)?;
    let page = Page::parse(&a.html, &w.task.check.target, false);
    let miss = || {
        stop(
            "LANE_CHECK_FAILED",
            format!("The answer page ({}) does not show the result", a.status),
        )
    };
    let got = page.read(&w.task.check.target).map_err(|_| mark(miss()))?;
    if a.status != 200 || !got.contains(&want) {
        return Err(mark(miss()));
    }
    Ok(json!({"ok": true, "result": got, "browser": false, "requests": wire.requests}))
}
