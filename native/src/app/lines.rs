//! The lines of text in Word and PowerPoint XML, and how to change one
//! without touching its format.
//!
//! A line is one paragraph. Its text is split into pieces: neighbouring runs
//! with the same format count as one piece, because Word cuts runs at random.

use super::xml::{attr, escape, scan, splice, unescape, without_attr, Tok};
use super::Fail;

type Edit = (usize, usize, String);

/// Element names that differ between Word and PowerPoint.
pub struct Dialect {
    p: &'static str,
    r: &'static str,
    t: &'static str,
    rpr: &'static str,
    ppr: &'static str,
    end_rpr: &'static str,
    table: &'static str,
    row: &'static str,
    cell: &'static str,
    t_open: &'static str,
}

pub const WORD: Dialect = Dialect {
    p: "w:p",
    r: "w:r",
    t: "w:t",
    rpr: "w:rPr",
    ppr: "w:pPr",
    end_rpr: "",
    table: "w:tbl",
    row: "w:tr",
    cell: "w:tc",
    t_open: "<w:t xml:space=\"preserve\">",
};

pub const SLIDE: Dialect = Dialect {
    p: "a:p",
    r: "a:r",
    t: "a:t",
    rpr: "a:rPr",
    ppr: "a:pPr",
    end_rpr: "a:endParaRPr",
    table: "a:tbl",
    row: "a:tr",
    cell: "a:tc",
    t_open: "<a:t>",
};

/// Anything of this kind inside a line means it cannot be repeated or taken
/// out: the thing would be doubled or lost.
const ANCHORED: &[&str] = &[
    "w:drawing",
    "w:pict",
    "w:object",
    "w:sectPr",
    "w:commentReference",
    "w:commentRangeStart",
    "w:footnoteReference",
    "w:endnoteReference",
    "w:fldChar",
    "w:fldSimple",
    "w:hyperlink",
    "w:bookmarkStart",
    "w:sdt",
    "mc:AlternateContent",
    "a:fld",
];

/// Between two runs these change nothing that a reader sees.
const HARMLESS: &[&str] = &[
    "w:proofErr",
    "w:lastRenderedPageBreak",
    "w:bookmarkStart",
    "w:bookmarkEnd",
    "w:noBreakHyphen",
];

#[derive(Debug, Clone)]
pub struct Piece {
    pub text: String,
    /// Whole text elements, and which of them takes the new text.
    texts: Vec<(usize, usize)>,
    main: usize,
}

#[derive(Debug, Clone)]
pub struct Line {
    start: usize,
    end: usize,
    open_end: usize,
    self_closed: bool,
    pub pieces: Vec<Piece>,
    /// Every text element of the line, also those with no text in them.
    holes: Vec<(usize, usize)>,
    anchored: bool,
    /// Opening position of the element that holds this line.
    holder: usize,
    /// Table, row and column, counted from 1.
    pub cell: Option<(usize, usize, usize)>,
    /// Block of alternatives, whether this is the old-viewer copy, position in it.
    copy: Option<(usize, bool, usize)>,
    pub role: Option<String>,
    empty_format: String,
}

impl Line {
    pub fn text(&self) -> String {
        self.pieces.iter().map(|p| p.text.as_str()).collect()
    }
    pub fn is_old_viewer_copy(&self) -> bool {
        matches!(self.copy, Some((_, true, _)))
    }
}

/// The new state of one line.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// One text per piece.
    Pieces(Vec<String>),
    /// The first text goes here, the others into copies of this line below it.
    Lines(Vec<String>),
    Remove,
}

fn plain_format(rpr: &str) -> String {
    // Language and spell-check marks are not format.
    let mut s = rpr.to_string();
    for name in ["lang", "altLang", "dirty", "err", "smtClean", "noProof"] {
        s = without_attr(&s, name);
    }
    for tag in ["<w:lang", "<w:noProof"] {
        while let Some(i) = s.find(tag) {
            let Some(len) = s[i..].find('>') else { break };
            s.replace_range(i..=i + len, "");
        }
    }
    let empty = |t: &str| s.replace([' ', '/'], "") == t;
    if empty("<w:rPr><w:rPr>") || empty("<a:rPr>") || empty("<a:rPr><a:rPr>") {
        return String::new();
    }
    s
}

struct Open<'a> {
    name: &'a str,
    start: usize,
}

pub fn read(xml: &str, d: &Dialect) -> Result<Vec<Line>, Fail> {
    let toks = scan(xml)?;
    let mut stack: Vec<Open> = Vec::new();
    let mut open_lines: Vec<(Line, bool, String)> = Vec::new(); // line, split, last format
    let mut out: Vec<Line> = Vec::new();
    let mut run_format = String::new();
    let mut run_texts: Vec<(usize, usize, String)> = Vec::new();
    let mut tables: Vec<(usize, usize, usize)> = Vec::new(); // number, row, col
    let mut table_count = 0;
    let mut role: Option<String> = None;
    let mut field_depth = 0usize;
    let mut blocks: Vec<(usize, bool, usize)> = Vec::new(); // id, old copy, next line
    let mut block_count = 0;
    let broken = || Fail::new("FILE_UNREADABLE", "The file holds XML that does not close");

    // Closing work shared by `</x>` and `<x/>`.
    macro_rules! run_end {
        () => {
            if let Some((line, split, last)) = open_lines.last_mut() {
                if field_depth == 0 && !run_texts.is_empty() {
                    let text: String = run_texts.iter().map(|t| t.2.as_str()).collect();
                    let format = plain_format(&run_format);
                    let blank = text.trim().is_empty();
                    let ranges = run_texts.iter().map(|t| (t.0, t.1));
                    line.holes.extend(ranges.clone());
                    let joins = !*split
                        && line
                            .pieces
                            .last()
                            .is_some_and(|p| blank || p.text.trim().is_empty() || *last == format);
                    match line.pieces.last_mut().filter(|_| joins) {
                        Some(p) => {
                            if p.text.trim().is_empty() && !blank {
                                p.main = p.texts.len();
                                *last = format;
                            }
                            p.text.push_str(&text);
                            p.texts.extend(ranges);
                        }
                        None => {
                            line.pieces.push(Piece {
                                text,
                                texts: ranges.collect(),
                                main: 0,
                            });
                            *last = format;
                        }
                    }
                    *split = false;
                }
            }
            run_texts.clear();
        };
    }

    for tok in &toks {
        match *tok {
            Tok::Open {
                name,
                start,
                end,
                empty,
            } => {
                if ANCHORED.contains(&name) {
                    for (l, _, _) in &mut open_lines {
                        l.anchored = true;
                    }
                }
                let parent = stack.last().map_or("", |o| o.name);
                match name {
                    "p:sp" => role = None,
                    "p:ph" => {
                        role = Some(attr(&xml[start..end], "type").unwrap_or("body".into()));
                    }
                    "w:fldChar" => match attr(&xml[start..end], "w:fldCharType").as_deref() {
                        Some("begin") => field_depth += 1,
                        Some("end") => field_depth = field_depth.saturating_sub(1),
                        _ => {}
                    },
                    "mc:AlternateContent" if !empty => {
                        block_count += 1;
                        blocks.push((block_count, false, 0));
                    }
                    "mc:Choice" | "mc:Fallback" => {
                        if let Some(b) = blocks.last_mut() {
                            b.1 = name == "mc:Fallback";
                            b.2 = 0;
                        }
                    }
                    n if n == d.table && !empty => {
                        table_count += 1;
                        tables.push((table_count, 0, 0));
                    }
                    n if n == d.row => {
                        if let Some(t) = tables.last_mut() {
                            t.1 += 1;
                            t.2 = 0;
                        }
                    }
                    n if n == d.cell => {
                        if let Some(t) = tables.last_mut() {
                            t.2 += 1;
                        }
                    }
                    n if n == d.p => {
                        for (l, _, _) in &mut open_lines {
                            l.anchored = true;
                        }
                        let copy = blocks.last_mut().map(|b| {
                            b.2 += 1;
                            (b.0, b.1, b.2)
                        });
                        let line = Line {
                            start,
                            end,
                            open_end: end,
                            self_closed: empty,
                            pieces: Vec::new(),
                            holes: Vec::new(),
                            anchored: false,
                            holder: stack.last().map_or(0, |o| o.start),
                            cell: tables.last().copied().filter(|t| t.2 > 0),
                            copy,
                            role: role.clone(),
                            empty_format: String::new(),
                        };
                        if empty {
                            out.push(line);
                        } else {
                            open_lines.push((line, true, String::new()));
                        }
                    }
                    n if n == d.r => {
                        run_format.clear();
                        run_texts.clear();
                    }
                    n if n == d.rpr && empty && parent == d.r => {
                        run_format = xml[start..end].to_string();
                    }
                    n if n == d.end_rpr && empty => {
                        if let Some((l, _, _)) = open_lines.last_mut() {
                            l.empty_format = xml[start..end].replacen(d.end_rpr, d.rpr, 1);
                        }
                    }
                    n if n == d.t && parent == d.r => {
                        if empty {
                            run_texts.push((start, end, String::new()));
                        }
                    }
                    n if parent == d.r && n != d.rpr => {
                        // A break, tab or picture inside a run parts the text.
                        if !HARMLESS.contains(&n) {
                            run_end!();
                            if let Some((_, split, _)) = open_lines.last_mut() {
                                *split = true;
                            }
                        }
                    }
                    n if parent == d.p && n != d.ppr && !HARMLESS.contains(&n) => {
                        if let Some((_, split, _)) = open_lines.last_mut() {
                            *split = true;
                        }
                    }
                    _ => {}
                }
                if !empty {
                    stack.push(Open { name, start });
                }
            }
            Tok::Close { name, end, .. } => {
                let open = stack.pop().filter(|o| o.name == name).ok_or_else(broken)?;
                let parent = stack.last().map_or("", |o| o.name);
                match name {
                    "mc:AlternateContent" => {
                        blocks.pop();
                    }
                    n if n == d.table => {
                        tables.pop();
                    }
                    n if n == d.rpr && parent == d.r => {
                        run_format = xml[open.start..end].to_string();
                    }
                    n if n == d.rpr && parent == d.ppr => {
                        if let Some((l, _, _)) = open_lines.last_mut() {
                            l.empty_format = xml[open.start..end].to_string();
                        }
                    }
                    n if n == d.end_rpr => {
                        if let Some((l, _, _)) = open_lines.last_mut() {
                            l.empty_format = xml[open.start..end].replace(d.end_rpr, d.rpr);
                        }
                    }
                    n if n == d.t && parent == d.r => {
                        let raw = &xml[open.start..end];
                        let from = raw.find('>').ok_or_else(broken)? + 1;
                        let to = raw.rfind("</").ok_or_else(broken)?;
                        run_texts.push((open.start, end, unescape(&raw[from..to])));
                    }
                    n if n == d.r => {
                        run_end!();
                    }
                    n if n == d.p => {
                        let (mut line, _, _) = open_lines.pop().ok_or_else(broken)?;
                        line.end = end;
                        line.pieces.retain(|p| !p.text.is_empty());
                        out.push(line);
                    }
                    _ => {}
                }
            }
            Tok::Text { .. } => {}
        }
    }
    if !stack.is_empty() {
        return Err(broken());
    }
    out.sort_by_key(|l| l.start);
    Ok(out)
}

const HOLE: &str = "<T/>";

fn text_element(d: &Dialect, text: &str, hole: bool) -> String {
    if hole {
        return HOLE.into();
    }
    format!("{}{}</{}>", d.t_open, escape(text), d.t)
}

fn piece_edits(d: &Dialect, line: &Line, texts: &[String], hole: bool) -> Vec<Edit> {
    if hole {
        return line.holes.iter().map(|h| (h.0, h.1, HOLE.into())).collect();
    }
    let mut out = Vec::new();
    for (piece, new) in line.pieces.iter().zip(texts) {
        for (i, (s, e)) in piece.texts.iter().enumerate() {
            let t = if i == piece.main { new.as_str() } else { "" };
            out.push((*s, *e, text_element(d, t, false)));
        }
    }
    out
}

/// Text for a line that has no run yet.
fn insert_edit(d: &Dialect, xml: &str, line: &Line, text: &str, hole: bool) -> Edit {
    let run = format!(
        "<{r}>{f}{t}</{r}>",
        r = d.r,
        f = line.empty_format,
        t = text_element(d, text, hole)
    );
    if line.self_closed {
        let open = xml[line.start..line.end].trim_end_matches("/>").trim_end();
        return (line.start, line.end, format!("{open}>{run}</{}>", d.p));
    }
    // Before the closing mark, and before endParaRPr where there is one.
    let body = &xml[line.open_end..line.end];
    let end = if d.end_rpr.is_empty() {
        None
    } else {
        body.rfind(&format!("<{}", d.end_rpr))
    };
    let at = line.open_end + end.or_else(|| body.rfind("</")).unwrap_or(0);
    (at, at, run)
}

/// `hole`: write a hole in place of every text, to compare everything else.
fn build(xml: &str, d: &Dialect, lines: &[Line], changes: &[Option<Change>], hole: bool) -> String {
    let mut edits: Vec<Edit> = Vec::new();
    for (line, change) in lines.iter().zip(changes) {
        match change {
            None => {
                if hole {
                    edits.extend(piece_edits(d, line, &[], true));
                }
            }
            Some(Change::Pieces(t)) if line.pieces.is_empty() => {
                if hole {
                    edits.extend(piece_edits(d, line, &[], true));
                }
                edits.push(insert_edit(d, xml, line, &t.concat(), hole));
            }
            Some(Change::Pieces(t)) => edits.extend(piece_edits(d, line, t, hole)),
            Some(Change::Lines(t)) => {
                let first = [t[0].clone()];
                edits.extend(piece_edits(d, line, &first, hole));
                let mut copies = String::new();
                for text in &t[1..] {
                    let shifted: Vec<Edit> = piece_edits(d, line, std::slice::from_ref(text), hole)
                        .into_iter()
                        .map(|(s, e, n)| (s - line.start, e - line.start, n))
                        .collect();
                    let copy = splice(&xml[line.start..line.end], shifted);
                    let cut = copy.find('>').unwrap_or(0);
                    let open = without_attr(&copy[..cut], "w14:paraId");
                    copies.push_str(&without_attr(&open, "w14:textId"));
                    copies.push_str(&copy[cut..]);
                }
                edits.push((line.end, line.end, copies));
            }
            Some(Change::Remove) => edits.push((line.start, line.end, String::new())),
        }
    }
    splice(xml, edits)
}

/// Can this change be made to line `at`? `Remove` of the only line in its box
/// becomes an empty line, since the box needs one.
pub fn check(lines: &[Line], at: usize, change: Change) -> Result<Change, Fail> {
    let line = &lines[at];
    match &change {
        Change::Pieces(t) => {
            if t.len() != line.pieces.len().max(1) {
                return Err(Fail::new(
                    "PIECES_DO_NOT_MATCH",
                    format!("This line needs {} texts, one per piece", line.pieces.len()),
                ));
            }
        }
        Change::Lines(t) => {
            if line.anchored || line.pieces.len() != 1 || t.is_empty() {
                return Err(Fail::new(
                    "LINE_NOT_REPEATABLE",
                    "This line cannot be repeated: it has mixed format or holds more than text",
                ));
            }
        }
        Change::Remove => {
            if line.anchored {
                return Err(Fail::new(
                    "LINE_NOT_REPEATABLE",
                    "This line cannot be taken out: it holds more than text",
                ));
            }
            let last = lines.iter().filter(|l| l.holder == line.holder).count() < 2;
            if last || line.cell.is_some() {
                return Ok(Change::Pieces(vec![
                    String::new();
                    line.pieces.len().max(1)
                ]));
            }
        }
    }
    Ok(change)
}

/// Makes the changes, then reads the result again and proves that only the
/// asked texts are different.
pub fn apply(
    xml: &str,
    d: &Dialect,
    lines: &[Line],
    changes: &mut [Option<Change>],
) -> Result<String, Fail> {
    // The copy for old viewers follows the line it copies.
    for i in 0..lines.len() {
        let Some((block, true, n)) = lines[i].copy else {
            continue;
        };
        let twin = lines.iter().position(|l| l.copy == Some((block, false, n)));
        changes[i] = twin
            .filter(|t| {
                lines[*t].text() == lines[i].text()
                    && lines[*t].pieces.len() == lines[i].pieces.len()
            })
            .and_then(|t| changes[t].clone());
    }
    let out = build(xml, d, lines, changes, false);
    let differs = || {
        Fail::new(
            "FORMAT_CHECK_FAILED",
            "The result differs from the original in more than the text, so it was thrown away",
        )
    };
    let again = read(&out, d)?;
    let nothing = vec![None; again.len()];
    if build(&out, d, &again, &nothing, true) != build(xml, d, lines, changes, true) {
        return Err(differs());
    }
    let mut want = Vec::new();
    for (line, change) in lines.iter().zip(changes.iter()) {
        match change {
            None => want.push(line.text()),
            Some(Change::Pieces(t)) => want.push(t.concat()),
            Some(Change::Lines(t)) => want.extend(t.iter().cloned()),
            Some(Change::Remove) => {}
        }
    }
    if again.iter().map(Line::text).collect::<Vec<_>>() != want {
        return Err(differs());
    }
    Ok(out)
}

/// What Word keeps beside the text of one content control.
#[derive(Default)]
struct Control {
    placeholder: Option<(usize, usize)>,
    /// `w14:checked`, and where its value stands.
    checked: Option<(usize, usize)>,
    /// `PlaceholderText` styles of its runs.
    grey: Vec<(usize, usize)>,
    text: String,
}

fn controls(xml: &str) -> Result<Vec<Control>, Fail> {
    let mut out: Vec<Control> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    let mut in_text = false;
    for tok in scan(xml)? {
        match tok {
            Tok::Open {
                name: "w:sdt",
                empty: false,
                ..
            } => {
                open.push(out.len());
                out.push(Control::default());
            }
            Tok::Close { name: "w:sdt", .. } => {
                open.pop();
            }
            Tok::Open {
                name,
                start,
                end,
                empty,
            } => {
                let Some(c) = open.last().map(|i| &mut out[*i]) else {
                    continue;
                };
                match name {
                    "w:showingPlcHdr" if empty => c.placeholder = Some((start, end)),
                    "w14:checked" if empty => c.checked = Some((start, end)),
                    "w:rStyle" if empty && xml[start..end].contains("\"PlaceholderText\"") => {
                        c.grey.push((start, end));
                    }
                    "w:t" => in_text = !empty,
                    _ => {}
                }
            }
            Tok::Close { name: "w:t", .. } => in_text = false,
            Tok::Text { start, end } if in_text => {
                for i in &open {
                    out[*i].text.push_str(&xml[start..end]);
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

/// A content control says beside its text whether it still shows a hint and
/// whether its box is ticked. Word goes by that, so it follows the new text.
pub fn settle_controls(old: &str, new: String) -> Result<String, Fail> {
    let (before, now) = (controls(old)?, controls(&new)?);
    if before.len() != now.len() {
        return Ok(new); // a rewrite took a line out: nothing was filled in place
    }
    let mut edits = Vec::new();
    for (_, c) in before.iter().zip(&now).filter(|(a, b)| a.text != b.text) {
        if let Some((s, e)) = c.placeholder {
            edits.push((s, e, String::new()));
            edits.extend(c.grey.iter().map(|g| (g.0, g.1, String::new())));
        }
        if let Some((s, e)) = c.checked {
            let on = u8::from(c.text.contains('☒'));
            edits.push((s, e, format!("<w14:checked w14:val=\"{on}\"/>")));
        }
    }
    Ok(splice(&new, edits))
}
