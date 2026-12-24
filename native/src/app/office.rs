//! One way to read and fill a person's own Word, PowerPoint or Excel file.
//!
//! Every place that can take text has an id. A fill names ids and values;
//! the file that comes out is the same file with other texts in it, and that
//! is checked on the finished bytes before anyone gets them.

use super::lines::{self, Change, Dialect, Line};
use super::package::Package;
use super::sheet::{self, Sheet, Styles, Value as CellValue};
use super::{blanks, xml, Fail};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

const MAX_TEXT: usize = 8_000;
/// Places shown in one read. The reader asks for more with `from`.
const PAGE: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Word,
    Slides,
    Excel,
}

impl Kind {
    pub fn of(name: &str) -> Option<Self> {
        match name.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
            "docx" => Some(Self::Word),
            "pptx" => Some(Self::Slides),
            "xlsx" => Some(Self::Excel),
            _ => None,
        }
    }
    pub fn ending(self) -> &'static str {
        match self {
            Self::Word => "docx",
            Self::Slides => "pptx",
            Self::Excel => "xlsx",
        }
    }
}

/// `Form`: only empty places take values and printed words never change.
/// `Rewrite`: new words in the old design, and no old line is forgotten.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Form,
    Rewrite,
}

struct TextPart {
    part: String,
    /// Start of the ids of its lines.
    prefix: String,
    xml: String,
    lines: Vec<Line>,
}

pub struct Doc {
    kind: Kind,
    pkg: Package,
    parts: Vec<TextPart>,
    sheets: Vec<Sheet>,
    styles: Styles,
    title: Option<String>,
}

pub struct Filled {
    pub bytes: Vec<u8>,
    /// What went where, for the person who checks it.
    pub rows: Vec<Row>,
    /// Lines of the original that stayed, so that old text is never a surprise.
    pub kept: Vec<String>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Row {
    pub id: String,
    pub place: String,
    pub value: String,
}

const CORE: &str = "docProps/core.xml";

fn title_range(core: &str) -> Option<(usize, usize)> {
    let open = core.find("<dc:title>")? + "<dc:title>".len();
    Some((open, open + core[open..].find("</dc:title>")?))
}

fn clean_text(s: &str) -> Result<(), Fail> {
    if s.chars()
        .any(|c| c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}'))
    {
        return Err(Fail::new(
            "TEXT_NOT_ALLOWED",
            "A value holds a line break or a control character: send one line per place",
        ));
    }
    if s.len() > MAX_TEXT {
        return Err(Fail::new(
            "TEXT_NOT_ALLOWED",
            "A value is too long for one place",
        ));
    }
    Ok(())
}

impl Doc {
    pub fn open(bytes: &[u8], kind: Kind) -> Result<Self, Fail> {
        let pkg = Package::read(bytes)?;
        let mut doc = Self {
            kind,
            parts: Vec::new(),
            sheets: Vec::new(),
            styles: Styles::read(&pkg)?,
            title: None,
            pkg,
        };
        match kind {
            Kind::Excel => {
                doc.sheets = sheet::read(&doc.pkg)?;
                return Ok(doc);
            }
            Kind::Word => {
                doc.add("word/document.xml", "d".into(), &lines::WORD)?;
                let mut names: Vec<String> = doc
                    .pkg
                    .rels("word/document.xml")?
                    .into_values()
                    .filter(|r| matches!(r.kind.as_str(), "header" | "footer" | "footnotes"))
                    .map(|r| r.part)
                    .collect();
                names.sort();
                names.dedup();
                for n in names {
                    let file = n.rsplit('/').next().unwrap_or(&n);
                    let prefix = file.trim_end_matches(".xml").to_string();
                    doc.add(&n, prefix, &lines::WORD)?;
                }
            }
            Kind::Slides => {
                let show = "ppt/presentation.xml";
                let xml = doc.pkg.text(show)?;
                let rels = doc.pkg.rels(show)?;
                let mut n = 0;
                for tok in xml::scan(&xml)? {
                    if let xml::Tok::Open {
                        name: "p:sldId",
                        start,
                        end,
                        ..
                    } = tok
                    {
                        n += 1;
                        let id = xml::attr(&xml[start..end], "r:id").unwrap_or_default();
                        let Some(slide) = rels.get(&id) else { continue };
                        doc.add(&slide.part, format!("s{n}"), &lines::SLIDE)?;
                        let notes = doc.pkg.rels(&slide.part)?;
                        if let Some(r) = notes.into_values().find(|r| r.kind == "notesSlide") {
                            doc.add(&r.part, format!("n{n}"), &lines::SLIDE)?;
                        }
                    }
                }
            }
        }
        if doc.pkg.has(CORE) {
            let core = doc.pkg.text(CORE)?;
            doc.title = title_range(&core)
                .map(|(a, b)| xml::unescape(&core[a..b]))
                .filter(|t| !t.trim().is_empty());
        }
        Ok(doc)
    }

    fn dialect(&self) -> &'static Dialect {
        match self.kind {
            Kind::Slides => &lines::SLIDE,
            _ => &lines::WORD,
        }
    }

    fn add(&mut self, part: &str, prefix: String, d: &Dialect) -> Result<(), Fail> {
        let xml = self.pkg.text(part)?;
        let lines = lines::read(&xml, d)?;
        self.parts.push(TextPart {
            part: part.into(),
            prefix,
            xml,
            lines,
        });
        Ok(())
    }

    /// `(id, part, line)` of every line with text and of every empty table cell.
    fn places(&self) -> Vec<(String, usize, usize)> {
        let mut out = Vec::new();
        for (p, part) in self.parts.iter().enumerate() {
            for (i, line) in part.lines.iter().enumerate() {
                if line.is_old_viewer_copy() {
                    continue;
                }
                let has_text = !line.text().trim().is_empty();
                let empty_cell = line.cell.is_some()
                    && part
                        .lines
                        .iter()
                        .filter(|l| l.cell == line.cell)
                        .all(|l| l.text().trim().is_empty())
                    && part.lines[..i].iter().all(|l| l.cell != line.cell);
                if has_text || empty_cell {
                    out.push((format!("{}.{}", part.prefix, i + 1), p, i));
                }
            }
        }
        out
    }

    /// How long a slide line may get. Slides do not flow like Word pages.
    fn room(&self, line: &Line) -> Option<usize> {
        if self.kind != Kind::Slides || line.pieces.is_empty() {
            return None;
        }
        let now = line.text().chars().count();
        Some((now * 13 / 10).max(now + 10))
    }

    /// What the AI reads. Values that are private are taken out later, on the
    /// way out of Nexus.
    pub fn view(&self, from: usize) -> Value {
        let mut places = Vec::new();
        let total;
        if self.kind == Kind::Excel {
            let mut all = Vec::new();
            for s in &self.sheets {
                for c in &s.cells {
                    if s.hidden_by_merge(c.at) {
                        continue;
                    }
                    let id = format!("{}!{}", s.name, sheet::cell_name(c.at));
                    let mut o = json!({"id": id, "text": c.text});
                    if c.formula {
                        o["formula"] = json!(true);
                    } else if self.styles.locked(s, c) {
                        o["locked"] = json!(true);
                    } else if c.number {
                        o["number"] = json!(true);
                    } else if c.text.trim().is_empty() {
                        o = json!({"id": id, "empty": true});
                    }
                    all.push(o);
                }
            }
            total = all.len();
            places.extend(all.into_iter().skip(from).take(PAGE));
        } else {
            let all = self.places();
            total = all.len() + usize::from(self.title.is_some());
            if let (Some(t), 0) = (&self.title, from) {
                places
                    .push(json!({"id": "title", "text": t, "role": "file title, not on the page"}));
            }
            for (id, p, i) in all.into_iter().skip(from).take(PAGE) {
                let line = &self.parts[p].lines[i];
                let mut o = Map::new();
                o.insert("id".into(), json!(id));
                if line.pieces.is_empty() {
                    o.insert("empty".into(), json!(true));
                } else if line.pieces.len() > 1 {
                    let t: Vec<&str> = line.pieces.iter().map(|p| p.text.as_str()).collect();
                    o.insert("pieces".into(), json!(t));
                } else {
                    o.insert("text".into(), json!(line.text()));
                }
                let texts: Vec<String> = line.pieces.iter().map(|p| p.text.clone()).collect();
                let (holes, boxes) = blanks::count(&texts);
                if holes > 0 {
                    o.insert("blanks".into(), json!(holes));
                }
                if boxes > 0 {
                    o.insert("boxes".into(), json!(boxes));
                }
                if let Some(c) = blanks::choices(&line.text()) {
                    o.insert("choose".into(), json!(c));
                }
                if let Some((t, r, c)) = line.cell {
                    o.insert("cell".into(), json!(format!("table {t} row {r} col {c}")));
                }
                if let Some(r) = &line.role {
                    o.insert("role".into(), json!(r));
                }
                if let Some(m) = self.room(line) {
                    o.insert("max".into(), json!(m));
                }
                places.push(Value::Object(o));
            }
        }
        let mut out = json!({"kind": self.kind.ending(), "places": places, "total": total});
        if from + PAGE < total {
            out["more"] = json!({"from": from + PAGE});
        }
        if self.kind == Kind::Excel {
            out["sheets"] = self
                .sheets
                .iter()
                .map(|s| json!({"name": s.name, "protected": s.protected}))
                .collect();
        }
        out
    }

    /// Every formula cell: its name for a person, and its stored result.
    pub fn formulas(&self) -> Vec<Row> {
        let mut out = Vec::new();
        for s in &self.sheets {
            for c in s.cells.iter().filter(|c| c.formula) {
                let id = format!("{}!{}", s.name, sheet::cell_name(c.at));
                let label = s.label(c.at);
                out.push(Row {
                    place: if label.is_empty() {
                        id.clone()
                    } else {
                        format!("{label} ({id})")
                    },
                    id,
                    value: sheet::shown(&c.text, self.styles.is_date(c)),
                });
            }
        }
        out
    }

    /// Does a formula fetch from another file, a server or a program?
    pub fn reaches_out(&self) -> bool {
        self.pkg
            .names()
            .any(|n| n.starts_with("xl/externalLinks/") || n == "xl/connections.xml")
            || self.sheets.iter().any(Sheet::fetches)
    }

    /// What Nexus did not and cannot change in this file.
    fn notes(&self) -> Vec<String> {
        let count = |start: &str| {
            self.pkg
                .names()
                .filter(|n| n.starts_with(start) && n.ends_with(".xml"))
                .count()
        };
        let mut out = Vec::new();
        let dir = match self.kind {
            Kind::Word => "word",
            Kind::Slides => "ppt",
            Kind::Excel => "xl",
        };
        let charts = count(&format!("{dir}/charts/chart"));
        if charts > 0 && self.kind != Kind::Excel {
            out.push(format!("{charts} chart mein purana data hi hai"));
        }
        if charts > 0 && self.kind == Kind::Excel {
            out.push("chart file khulne par naye number lega".into());
        }
        if count("xl/pivotCache/pivotCacheDefinition") > 0 {
            out.push("Pivot table mein purana data hai: Excel mein Refresh All dabayein".into());
        }
        if count(&format!("{dir}/diagrams/data")) > 0 {
            out.push("SmartArt ka text nahi badla".into());
        }
        if self
            .pkg
            .names()
            .any(|n| n.starts_with(&format!("{dir}/comments")))
        {
            out.push("File mein purane comments hain".into());
        }
        if self
            .pkg
            .names()
            .any(|n| n.starts_with("docProps/thumbnail"))
        {
            out.push(
                "File ki chhoti tasveer (preview) purani hai, Save karne par badal jayegi".into(),
            );
        }
        if self.pkg.names().any(|n| n.starts_with("_xmlsignatures/")) {
            out.push("File par digital signature tha, woh ab maanya nahi rahega".into());
        }
        out
    }

    pub fn fill(
        &self,
        mode: Mode,
        fills: &Map<String, Value>,
        keep: &[String],
        long_ok: &[String],
    ) -> Result<Filled, Fail> {
        if fills.is_empty() {
            return Err(Fail::new(
                "NOTHING_TO_FILL",
                "Send at least one value in `fills`",
            ));
        }
        let (changed, rows, kept) = if self.kind == Kind::Excel {
            self.fill_sheets(mode, fills)?
        } else {
            self.fill_lines(mode, fills, keep, long_ok)?
        };
        let out = self.pkg.with(&changed);
        let bytes = out.bytes();
        // The last word belongs to the finished file, not to the plan for it.
        let touched = Package::read(&bytes)?
            .changed_parts(&self.pkg)
            .unwrap_or_else(|| vec![String::new()]);
        if touched.iter().any(|t| !changed.contains_key(t)) {
            return Err(Fail::new(
                "FORMAT_CHECK_FAILED",
                "Another part of the file changed, so the result was thrown away",
            ));
        }
        Ok(Filled {
            bytes,
            rows,
            kept,
            notes: self.notes(),
        })
    }

    #[allow(clippy::type_complexity)]
    fn fill_lines(
        &self,
        mode: Mode,
        fills: &Map<String, Value>,
        keep: &[String],
        long_ok: &[String],
    ) -> Result<(BTreeMap<String, String>, Vec<Row>, Vec<String>), Fail> {
        let places = self.places();
        let known: BTreeSet<&str> = places
            .iter()
            .map(|p| p.0.as_str())
            .chain(self.title.is_some().then_some("title"))
            .collect();
        let wrong: Vec<&String> = fills
            .keys()
            .chain(keep)
            .filter(|k| !known.contains(k.as_str()))
            .take(20)
            .collect();
        if !wrong.is_empty() {
            return Err(Fail::new("PLACE_UNKNOWN", "These ids are not in the file")
                .with(json!({"ids": wrong})));
        }
        if mode == Mode::Rewrite {
            let forgotten: Vec<&str> = places
                .iter()
                .filter(|(_, p, i)| !self.parts[*p].lines[*i].pieces.is_empty())
                .map(|p| p.0.as_str())
                .chain(self.title.is_some().then_some("title"))
                .filter(|id| !fills.contains_key(*id) && !keep.iter().any(|k| k == id))
                .collect();
            if !forgotten.is_empty() {
                return Err(Fail::new(
                    "LINES_FORGOTTEN",
                    "Old text would stay without anyone deciding so: put each id in `fills` or in `keep`",
                )
                .with(json!({"count": forgotten.len(), "ids": forgotten[..forgotten.len().min(60)]})));
            }
        }
        let mut rows = Vec::new();
        let mut kept = Vec::new();
        let mut too_long = Vec::new();
        let mut changes: Vec<Vec<Option<Change>>> = self
            .parts
            .iter()
            .map(|p| vec![None; p.lines.len()])
            .collect();
        for (id, p, i) in &places {
            let line = &self.parts[*p].lines[*i];
            let Some(v) = fills.get(id) else {
                if mode == Mode::Rewrite && !line.pieces.is_empty() {
                    kept.push(line.text());
                }
                continue;
            };
            let change = match mode {
                Mode::Form => form_change(line, v),
                Mode::Rewrite => rewrite_change(v),
            }
            .and_then(|c| lines::check(&self.parts[*p].lines, *i, c))
            .map_err(|f| f.at(id))?;
            let texts: Vec<String> = match &change {
                Change::Pieces(t) => vec![t.concat()],
                Change::Lines(t) => t.clone(),
                Change::Remove => vec![String::new()],
            };
            if let Some(max) = self.room(line) {
                let longest = texts.iter().map(|t| t.chars().count()).max().unwrap_or(0);
                if longest > max && !long_ok.contains(id) {
                    too_long.push(json!({"id": id, "max": max, "now": longest}));
                }
            }
            for t in texts {
                clean_text(&t).map_err(|f| f.at(id))?;
                let t = match (&change, mode) {
                    (Change::Pieces(p), Mode::Form) => shown(p),
                    _ => t,
                };
                rows.push(Row {
                    id: id.clone(),
                    place: self.place_name(*p, *i),
                    value: t,
                });
            }
            changes[*p][*i] = Some(change);
        }
        if !too_long.is_empty() {
            return Err(Fail::new(
                "TEXT_TOO_LONG",
                "These lines may run out of their box: shorten them, or put the id in `longOk` and the person is told to look",
            )
            .with(json!({"lines": too_long})));
        }
        let mut out = BTreeMap::new();
        for (part, mut change) in self.parts.iter().zip(changes) {
            if change.iter().any(Option::is_some) {
                let new = lines::apply(&part.xml, self.dialect(), &part.lines, &mut change)?;
                let new = lines::settle_controls(&part.xml, new)?;
                out.insert(part.part.clone(), new);
            }
        }
        if let (Some(old), Some(v)) = (&self.title, fills.get("title")) {
            let new = v.as_str().ok_or_else(|| bad_value().at("title"))?;
            clean_text(new)?;
            let core = self.pkg.text(CORE)?;
            if let Some((a, b)) = title_range(&core) {
                let xml = xml::splice(&core, vec![(a, b, xml::escape(new))]);
                out.insert(CORE.into(), xml);
            }
            rows.push(Row {
                id: "title".into(),
                place: format!("File ka title (pehle: {old})"),
                value: new.into(),
            });
        }
        Ok((out, rows, kept))
    }

    /// What a person calls this place: the words around it.
    fn place_name(&self, p: usize, i: usize) -> String {
        let part = &self.parts[p];
        let line = &part.lines[i];
        let own = line.text();
        let bare = blanks::find(&own).iter().map(|r| r.len()).sum::<usize>() == own.trim().len();
        let label = if !bare {
            let mut t = own.clone();
            for r in blanks::find(&own).into_iter().rev() {
                t.replace_range(r, "…");
            }
            t
        } else {
            let near = |row_off: usize, col_off: usize| {
                let (t, r, c) = line.cell?;
                let want = Some((t, r.checked_sub(row_off)?, c.checked_sub(col_off)?));
                let text: Vec<String> = part
                    .lines
                    .iter()
                    .filter(|l| l.cell == want)
                    .map(Line::text)
                    .collect();
                Some(text.join(" ").trim().to_string()).filter(|t| !t.is_empty())
            };
            let left = (1..6).find_map(|n| near(0, n));
            let above = (1..40).find_map(|n| near(n, 0));
            match (left, above) {
                (Some(l), Some(a)) => format!("{l} / {a}"),
                (l, a) => l.or(a).unwrap_or_default(),
            }
        };
        let label: String = label.trim().chars().take(140).collect();
        match self.kind {
            Kind::Slides => format!("Slide {}: {label}", &part.prefix[1..]),
            _ => label,
        }
    }

    #[allow(clippy::type_complexity)]
    fn fill_sheets(
        &self,
        mode: Mode,
        fills: &Map<String, Value>,
    ) -> Result<(BTreeMap<String, String>, Vec<Row>, Vec<String>), Fail> {
        let mut new: BTreeMap<usize, BTreeMap<(u32, u32), CellValue>> = BTreeMap::new();
        let mut rows = Vec::new();
        for (id, v) in fills {
            let place = id.rsplit_once('!').and_then(|(s, c)| {
                let n = self.sheets.iter().position(|x| x.name == s)?;
                Some((n, sheet::cell_at(c)?))
            });
            let Some((n, at)) = place else {
                return Err(
                    Fail::new("PLACE_UNKNOWN", "Write a cell as `Sheet name!B3`")
                        .with(json!({"ids": [id]})),
                );
            };
            let s = &self.sheets[n];
            let old = s.cell(at);
            if s.in_array(at) || old.is_some_and(|c| c.formula) {
                return Err(Fail::new(
                    "FORMULA_KEPT",
                    "This cell holds a formula: fill the cells it adds up instead",
                )
                .at(id));
            }
            if s.hidden_by_merge(at) {
                return Err(Fail::new(
                    "PLACE_UNKNOWN",
                    "This cell is covered by a merged cell: use the first cell of that area",
                )
                .at(id));
            }
            if old.is_some_and(|c| self.styles.locked(s, c)) {
                return Err(Fail::new(
                    "CELL_LOCKED",
                    "The maker of this sheet locked the cell: fill the open cells and tell the person",
                )
                .at(id));
            }
            let text = old.map_or("", |c| c.text.as_str());
            let mut was = String::new();
            let value = if let Some(n) = v.get("number") {
                let replace = v.get("replace") == Some(&json!(true));
                if replace && old.is_some_and(|c| c.number) {
                    was = format!(", pehle: {}", text.trim());
                } else if mode == Mode::Form && !text.trim().is_empty() {
                    return Err(blanks::fill(&[text.to_string()], &[None])
                        .err()
                        .unwrap_or_else(bad_value)
                        .at(id));
                }
                CellValue::Number(number(n).map_err(|f| f.at(id))?)
            } else {
                let new = match mode {
                    Mode::Form => {
                        let pieces = [text.to_string()];
                        let values = blank_values(v).map_err(|f| f.at(id))?;
                        blanks::fill(&pieces, &values)
                            .map_err(|f| f.at(id))?
                            .concat()
                    }
                    Mode::Rewrite => v.as_str().ok_or_else(|| bad_value().at(id))?.to_string(),
                };
                clean_text(&new).map_err(|f| f.at(id))?;
                CellValue::Text(new)
            };
            let label = s.label(at);
            rows.push(Row {
                id: id.clone(),
                place: if label.is_empty() {
                    format!("{id}{was}")
                } else {
                    format!("{label} ({id}){was}")
                },
                value: match &value {
                    CellValue::Text(t) | CellValue::Number(t) => t.clone(),
                },
            });
            new.entry(n).or_default().insert(at, value);
        }
        Ok((
            sheet::apply(&self.pkg, &self.sheets, &new)?,
            rows,
            Vec::new(),
        ))
    }
}

/// The pieces as a person reads them: a break between two words is a space.
fn shown(pieces: &[String]) -> String {
    let mut out = String::new();
    for p in pieces {
        let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
        if word(out.chars().last()) && word(p.chars().next()) {
            out.push(' ');
        }
        out.push_str(p);
    }
    out
}

fn bad_value() -> Fail {
    Fail::new(
        "VALUE_NOT_UNDERSTOOD",
        "A value is a string, a list of strings, {\"lines\": [...]}, {\"number\": 5} or {\"remove\": true}",
    )
}

fn number(v: &Value) -> Result<String, Fail> {
    let s = match v {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.replace([',', ' '], ""),
        _ => return Err(bad_value()),
    };
    let digits = s.strip_prefix('-').unwrap_or(&s);
    let plain = !digits.is_empty()
        && digits.chars().all(|c| c.is_ascii_digit() || c == '.')
        && digits.matches('.').count() <= 1
        && digits.starts_with(|c: char| c.is_ascii_digit())
        && digits.ends_with(|c: char| c.is_ascii_digit());
    // Excel keeps 15 digits: an account number would lose its end.
    if !plain || digits.chars().filter(char::is_ascii_digit).count() > 15 {
        return Err(Fail::new(
            "VALUE_NOT_UNDERSTOOD",
            "This is not a number of up to 15 digits: send it as text",
        ));
    }
    Ok(s)
}

fn blank_values(v: &Value) -> Result<Vec<Option<String>>, Fail> {
    match v {
        Value::String(s) => Ok(vec![Some(s.clone())]),
        Value::Null => Ok(vec![None]),
        Value::Array(a) => a
            .iter()
            .map(|x| match x {
                Value::String(s) => Ok(Some(s.clone())),
                Value::Null => Ok(None),
                _ => Err(bad_value()),
            })
            .collect(),
        _ => Err(bad_value()),
    }
}

fn form_change(line: &Line, v: &Value) -> Result<Change, Fail> {
    let pieces: Vec<String> = line.pieces.iter().map(|p| p.text.clone()).collect();
    Ok(Change::Pieces(blanks::fill(&pieces, &blank_values(v)?)?))
}

fn rewrite_change(v: &Value) -> Result<Change, Fail> {
    let list = |a: &Vec<Value>| -> Result<Vec<String>, Fail> {
        a.iter()
            .map(|x| x.as_str().map(str::to_string).ok_or_else(bad_value))
            .collect()
    };
    match v {
        Value::String(s) => Ok(Change::Pieces(vec![s.clone()])),
        Value::Array(a) => Ok(Change::Pieces(list(a)?)),
        Value::Object(o) if o.len() == 1 => match (o.get("lines"), o.get("remove")) {
            (Some(Value::Array(a)), _) if a.len() <= 100 => Ok(Change::Lines(list(a)?)),
            (_, Some(Value::Bool(true))) => Ok(Change::Remove),
            _ => Err(bad_value()),
        },
        _ => Err(bad_value()),
    }
}
