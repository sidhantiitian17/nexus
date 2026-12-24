//! Excel sheets: read cells, put values in, keep every style and formula.

use super::package::Package;
use super::xml::{attr, attr_range, escape, scan, splice, unescape, without_attr, Tok};
use super::Fail;
use std::collections::BTreeMap;

const BOOK: &str = "xl/workbook.xml";
const MAX_CELLS: usize = 200_000;

#[derive(Debug, Clone)]
pub struct Cell {
    pub at: (u32, u32), // row, column, from 1
    start: usize,
    end: usize,
    style: String,
    pub formula: bool,
    /// The stored result of a formula, which is out of date after a change.
    result: Option<(usize, usize)>,
    pub text: String,
}

struct Row {
    number: u32,
    start: usize,
    end: usize,
    open_end: usize,
    empty: bool,
}

pub struct Sheet {
    pub name: String,
    pub part: String,
    xml: String,
    pub cells: Vec<Cell>,
    index: BTreeMap<(u32, u32), usize>,
    rows: Vec<Row>,
    /// Start of `</sheetData>`, or the whole empty `<sheetData/>`.
    data: (usize, usize, bool),
    merged: Vec<[u32; 4]>,
    pub protected: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Text(String),
    Number(String),
}

pub fn cell_name(at: (u32, u32)) -> String {
    let mut col = String::new();
    let mut n = at.1;
    while n > 0 {
        n -= 1;
        col.insert(0, (b'A' + (n % 26) as u8) as char);
        n /= 26;
    }
    format!("{col}{}", at.0)
}

pub fn cell_at(name: &str) -> Option<(u32, u32)> {
    let split = name.find(|c: char| c.is_ascii_digit())?;
    let (col, row) = name.split_at(split);
    if col.is_empty() || col.len() > 3 || row.starts_with('0') {
        return None;
    }
    let col = col.bytes().try_fold(0u32, |n, b| {
        b.is_ascii_uppercase()
            .then(|| n * 26 + u32::from(b - b'A') + 1)
    })?;
    let row = row.parse().ok().filter(|r| *r <= 1_048_576)?;
    (col <= 16_384).then_some((row, col))
}

fn broken() -> Fail {
    Fail::new(
        "FILE_UNREADABLE",
        "The Excel file holds XML that Nexus cannot read",
    )
}

fn shared_strings(pkg: &Package) -> Result<Vec<String>, Fail> {
    const PART: &str = "xl/sharedStrings.xml";
    let mut out = Vec::new();
    if !pkg.has(PART) {
        return Ok(out);
    }
    let xml = pkg.text(PART)?;
    let mut in_t = false;
    let mut phonetic = false;
    for tok in scan(&xml)? {
        match tok {
            Tok::Open { name: "si", .. } => out.push(String::new()),
            Tok::Open {
                name: "t", empty, ..
            } => in_t = !empty,
            Tok::Close { name: "t", .. } => in_t = false,
            Tok::Open {
                name: "rPh", empty, ..
            } => phonetic = !empty,
            Tok::Close { name: "rPh", .. } => phonetic = false,
            Tok::Text { start, end } if in_t && !phonetic => {
                if let Some(s) = out.last_mut() {
                    s.push_str(&unescape(&xml[start..end]));
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

fn read_sheet(name: String, part: String, xml: String, shared: &[String]) -> Result<Sheet, Fail> {
    let mut s = Sheet {
        name,
        part,
        xml: String::new(),
        cells: Vec::new(),
        index: BTreeMap::new(),
        rows: Vec::new(),
        data: (0, 0, false),
        merged: Vec::new(),
        protected: false,
    };
    let mut kind = String::new();
    let mut inside = ""; // "v", "t" or "f" of the current cell
    let mut value_start = 0;
    let mut in_cell = false;
    for tok in scan(&xml)? {
        match tok {
            Tok::Open {
                name,
                start,
                end,
                empty,
            } => {
                let tag = &xml[start..end];
                match name {
                    "sheetData" if empty => s.data = (start, end, true),
                    "row" => {
                        let number = match attr(tag, "r") {
                            Some(r) => r.parse().map_err(|_| broken())?,
                            None => s.rows.last().map_or(1, |r| r.number + 1),
                        };
                        s.rows.push(Row {
                            number,
                            start,
                            end,
                            open_end: end,
                            empty,
                        });
                    }
                    "c" => {
                        let row = s.rows.last().ok_or_else(broken)?.number;
                        let at = match attr(tag, "r") {
                            Some(r) => cell_at(&r).ok_or_else(broken)?,
                            None => {
                                let before = s.cells.last().filter(|c| c.at.0 == row);
                                (row, before.map_or(1, |c| c.at.1 + 1))
                            }
                        };
                        if s.cells.len() >= MAX_CELLS {
                            return Err(Fail::new("FILE_TOO_BIG", "The sheet has too many cells"));
                        }
                        kind = attr(tag, "t").unwrap_or_default();
                        in_cell = !empty;
                        s.cells.push(Cell {
                            at,
                            start,
                            end,
                            style: attr(tag, "s").unwrap_or_default(),
                            formula: false,
                            result: None,
                            text: String::new(),
                        });
                    }
                    "f" if in_cell => {
                        if let Some(c) = s.cells.last_mut() {
                            c.formula = true;
                        }
                    }
                    "v" | "t" if in_cell && !empty => {
                        inside = name;
                        value_start = start;
                    }
                    "mergeCell" => {
                        let r = attr(tag, "ref").unwrap_or_default();
                        if let Some((a, b)) = r.split_once(':') {
                            if let (Some(a), Some(b)) = (cell_at(a), cell_at(b)) {
                                s.merged.push([a.0, a.1, b.0, b.1]);
                            }
                        }
                    }
                    "sheetProtection" => {
                        s.protected = attr(tag, "sheet").is_some_and(|v| v == "1" || v == "true");
                    }
                    _ => {}
                }
            }
            Tok::Close { name, start, end } => match name {
                "sheetData" => s.data = (start, start, false),
                "row" => s.rows.last_mut().ok_or_else(broken)?.end = end,
                "c" => {
                    in_cell = false;
                    s.cells.last_mut().ok_or_else(broken)?.end = end;
                }
                "v" if in_cell => {
                    inside = "";
                    if let Some(c) = s.cells.last_mut().filter(|c| c.formula) {
                        c.result = Some((value_start, end));
                    }
                }
                "t" => inside = "",
                _ => {}
            },
            Tok::Text { start, end } => {
                if inside.is_empty() || !in_cell {
                    continue;
                }
                let raw = unescape(&xml[start..end]);
                let text = if kind == "s" && inside == "v" {
                    let n: usize = raw.trim().parse().map_err(|_| broken())?;
                    shared.get(n).cloned().ok_or_else(broken)?
                } else {
                    raw
                };
                s.cells.last_mut().ok_or_else(broken)?.text.push_str(&text);
            }
        }
    }
    if s.data == (0, 0, false) {
        return Err(broken());
    }
    s.xml = xml;
    s.index = s.cells.iter().enumerate().map(|(i, c)| (c.at, i)).collect();
    if s.index.len() != s.cells.len() {
        return Err(broken());
    }
    Ok(s)
}

pub fn read(pkg: &Package) -> Result<Vec<Sheet>, Fail> {
    let shared = shared_strings(pkg)?;
    let rels = pkg.rels(BOOK)?;
    let book = pkg.text(BOOK)?;
    let mut out = Vec::new();
    for tok in scan(&book)? {
        if let Tok::Open {
            name: "sheet",
            start,
            end,
            ..
        } = tok
        {
            let tag = &book[start..end];
            let Some(rel) = attr(tag, "r:id").and_then(|id| rels.get(&id)) else {
                continue;
            };
            if rel.kind != "worksheet" {
                continue; // a chart sheet
            }
            let name = attr(tag, "name").unwrap_or_default();
            out.push(read_sheet(
                name,
                rel.part.clone(),
                pkg.text(&rel.part)?,
                &shared,
            )?);
        }
    }
    if out.is_empty() {
        return Err(broken());
    }
    Ok(out)
}

fn cell_xml(at: (u32, u32), style: &str, v: &Value) -> String {
    let r = cell_name(at);
    let s = if style.is_empty() {
        String::new()
    } else {
        format!(" s=\"{}\"", escape(style))
    };
    match v {
        Value::Text(t) if t.is_empty() => format!("<c r=\"{r}\"{s}/>"),
        Value::Text(t) => format!(
            "<c r=\"{r}\"{s} t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>",
            escape(t)
        ),
        Value::Number(n) => format!("<c r=\"{r}\"{s}><v>{n}</v></c>"),
    }
}

impl Sheet {
    pub fn cell(&self, at: (u32, u32)) -> Option<&Cell> {
        self.index.get(&at).map(|i| &self.cells[*i])
    }

    fn row_cells(&self, row: u32) -> impl DoubleEndedIterator<Item = &Cell> {
        self.index
            .range((row, 0)..=(row, u32::MAX))
            .map(|(_, i)| &self.cells[*i])
    }

    /// Only the top left cell of a merged area shows its value.
    pub fn hidden_by_merge(&self, at: (u32, u32)) -> bool {
        self.merged.iter().any(|m| {
            (m[0]..=m[2]).contains(&at.0) && (m[1]..=m[3]).contains(&at.1) && at != (m[0], m[1])
        })
    }

    /// What a reader calls this cell: the words to its left and its column's
    /// heading. A number is a value, not a name.
    pub fn label(&self, at: (u32, u32)) -> String {
        let named = |c: &&Cell| !c.formula && c.text.chars().any(char::is_alphabetic);
        let left = self
            .row_cells(at.0)
            .rev()
            .filter(|c| c.at.1 < at.1)
            .find(named);
        let above = (1..at.0)
            .rev()
            .take(500)
            .filter_map(|r| self.cell((r, at.1)))
            .find(named);
        let words = |c: &Cell| c.text.trim().to_string();
        match (left, above) {
            (Some(l), Some(a)) => format!("{} / {}", words(l), words(a)),
            (l, a) => l.or(a).map(words).unwrap_or_default(),
        }
    }

    fn with_values(&self, new: &BTreeMap<(u32, u32), Value>) -> String {
        let xml = &self.xml;
        let mut edits = Vec::new();
        for c in &self.cells {
            if let Some((s, e)) = c.result {
                edits.push((s, e, String::new()));
            }
        }
        let mut by_row: BTreeMap<u32, BTreeMap<u32, &Value>> = BTreeMap::new();
        for (at, v) in new {
            by_row.entry(at.0).or_default().insert(at.1, v);
        }
        for (number, mut cols) in by_row {
            let row = self.rows.iter().find(|r| r.number == number);
            let Some(row) = row else {
                let cells: String = cols
                    .iter()
                    .map(|(c, v)| cell_xml((number, *c), "", v))
                    .collect();
                let new_row = format!("<row r=\"{number}\">{cells}</row>");
                match self.rows.iter().find(|r| r.number > number) {
                    Some(next) => edits.push((next.start, next.start, new_row)),
                    None if self.data.2 => edits.push((
                        self.data.0,
                        self.data.1,
                        format!("<sheetData>{new_row}</sheetData>"),
                    )),
                    None => edits.push((self.data.0, self.data.0, new_row)),
                }
                continue;
            };
            if row.empty {
                let cells: String = cols
                    .iter()
                    .map(|(c, v)| cell_xml((number, *c), "", v))
                    .collect();
                let open = xml[row.start..row.end].trim_end_matches("/>").trim_end();
                let open = without_attr(open, "spans");
                edits.push((row.start, row.end, format!("{open}>{cells}</row>")));
                continue;
            }
            let open = &xml[row.start..row.open_end];
            if let Some((r, _)) = attr_range(open, "spans") {
                edits.push((row.start + r.start, row.start + r.end, String::new()));
            }
            let mut at = row.open_end;
            for c in self.row_cells(number) {
                let later = cols.split_off(&c.at.1);
                for (col, v) in std::mem::replace(&mut cols, later) {
                    edits.push((at, at, cell_xml((number, col), "", v)));
                }
                if let Some(v) = cols.remove(&c.at.1) {
                    edits.push((c.start, c.end, cell_xml(c.at, &c.style, v)));
                }
                at = c.end;
            }
            for (col, v) in cols {
                edits.push((at, at, cell_xml((number, col), "", v)));
            }
        }
        splice(xml, edits)
    }
}

/// Everything a cell holds, apart from the stored result of a formula.
fn content(s: &Sheet, c: &Cell) -> String {
    match c.result {
        Some((a, b)) => format!("{}{}", &s.xml[c.start..a], &s.xml[b..c.end]),
        None => s.xml[c.start..c.end].to_string(),
    }
}

fn around(s: &Sheet) -> (String, String) {
    let first = s.rows.first().map_or(s.data.0, |r| r.start);
    let head = s.xml[..first].trim_end_matches("<sheetData>").to_string();
    let tail = &s.xml[s.data.1..];
    let tail = tail.trim_start_matches("</sheetData>").to_string();
    (head, tail)
}

/// New XML per changed part.
pub fn apply(
    pkg: &Package,
    sheets: &[Sheet],
    new: &BTreeMap<usize, BTreeMap<(u32, u32), Value>>,
) -> Result<BTreeMap<String, String>, Fail> {
    let differs = || {
        Fail::new(
            "FORMAT_CHECK_FAILED",
            "The result differs from the original in more than the values, so it was thrown away",
        )
    };
    let shared = shared_strings(pkg)?;
    let mut out = BTreeMap::new();
    let none = BTreeMap::new();
    let mut formulas = false;
    for (i, s) in sheets.iter().enumerate() {
        let values = new.get(&i).unwrap_or(&none);
        formulas |= s.cells.iter().any(|c| c.formula);
        let xml = s.with_values(values);
        // Read it again: every other cell, row and setting must be the same.
        let again = read_sheet(s.name.clone(), s.part.clone(), xml, &shared)?;
        if around(s) != around(&again) {
            return Err(differs());
        }
        let mut seen = 0;
        for c in &again.cells {
            match values.get(&c.at) {
                Some(v) => {
                    seen += 1;
                    let style = s.cell(c.at).map_or("", |o| o.style.as_str());
                    if content(&again, c) != cell_xml(c.at, style, v) {
                        return Err(differs());
                    }
                }
                None => {
                    let same = s.cell(c.at).map(|o| content(s, o));
                    if same.as_deref() != Some(content(&again, c).as_str()) {
                        return Err(differs());
                    }
                }
            }
        }
        let added = values.keys().filter(|at| s.cell(**at).is_none()).count();
        if seen != values.len() || again.cells.len() != s.cells.len() + added {
            return Err(differs());
        }
        if again.xml != s.xml {
            out.insert(s.part.clone(), again.xml);
        }
    }
    if formulas && !out.is_empty() {
        out.insert(BOOK.into(), recalculate(&pkg.text(BOOK)?)?);
    }
    Ok(out)
}

/// Tells Excel to work out every formula when the file is opened.
fn recalculate(book: &str) -> Result<String, Fail> {
    let mut after = None;
    for tok in scan(book)? {
        match tok {
            Tok::Open {
                name: "calcPr",
                start,
                end,
                ..
            } => {
                let tag = without_attr(&book[start..end], "fullCalcOnLoad");
                let tag = tag.replacen("<calcPr", "<calcPr fullCalcOnLoad=\"1\"", 1);
                return Ok(splice(book, vec![(start, end, tag)]));
            }
            Tok::Close {
                name: "sheets" | "functionGroups" | "externalReferences" | "definedNames",
                end,
                ..
            } => after = Some(end),
            _ => {}
        }
    }
    let at = after.ok_or_else(broken)?;
    let tag = "<calcPr fullCalcOnLoad=\"1\"/>".to_string();
    Ok(splice(book, vec![(at, at, tag)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_names_go_both_ways() {
        for n in ["A1", "Z9", "AA10", "XFD1048576"] {
            assert_eq!(cell_name(cell_at(n).unwrap()), n);
        }
        for n in ["", "A", "1", "a1", "A0", "XFE1", "A1048577", "A1B"] {
            assert!(cell_at(n).is_none(), "{n}");
        }
    }
}
