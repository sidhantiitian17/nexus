//! Office files by hand, small enough to read. All names are made up.

use super::office::{Doc, Kind, Mode};
use super::package::Package;
use crate::docgen::zip_stored;
use serde_json::{json, Map, Value};

const W: &str = "xmlns:w=\"w\" xmlns:mc=\"mc\" xmlns:w14=\"w14\"";
const PIC: &[u8] = &[0x89, b'P', b'N', b'G', 0, 1, 2, 3, 0xff];

fn docx(body: &str) -> Vec<u8> {
    let doc = format!(
        "<?xml version=\"1.0\"?><w:document {W}><w:body>{body}<w:sectPr/></w:body></w:document>"
    );
    let head =
        format!("<w:hdr {W}><w:p><w:r><w:t>Purani Company &amp; Sons</w:t></w:r></w:p></w:hdr>");
    zip_stored(&[
        ("[Content_Types].xml", b"<Types/>"),
        ("word/document.xml", doc.as_bytes()),
        (
            "word/_rels/document.xml.rels",
            b"<Relationships><Relationship Id=\"r1\" Type=\"x/header\" Target=\"header1.xml\"/></Relationships>",
        ),
        ("word/header1.xml", head.as_bytes()),
        ("word/media/image1.png", PIC),
    ])
}

fn p(text: &str) -> String {
    format!("<w:p><w:pPr><w:jc w:val=\"left\"/></w:pPr><w:r><w:rPr><w:b/></w:rPr><w:t>{text}</w:t></w:r></w:p>")
}

const FORM: &str = "<w:p><w:r><w:t xml:space=\"preserve\">We, M/s </w:t></w:r>\
    <w:r><w:rPr><w:u/><w:lang w:val=\"en-IN\"/></w:rPr><w:t>____</w:t></w:r>\
    <w:r><w:rPr><w:lang w:val=\"hi-IN\"/><w:u/></w:rPr><w:t>____</w:t></w:r>\
    <w:r><w:t>, agree to clause 4.2.</w:t></w:r></w:p>\
    <w:tbl><w:tr><w:tc><w:p><w:r><w:t>GSTIN</w:t></w:r></w:p></w:tc>\
    <w:tc><w:tcPr/><w:p w14:paraId=\"1\"><w:pPr><w:rPr><w:i/></w:rPr></w:pPr></w:p></w:tc></w:tr>\
    <w:tr><w:tc><w:p><w:r><w:t>Turnover</w:t></w:r></w:p></w:tc><w:tc><w:p/></w:tc></w:tr></w:tbl>\
    <w:p><w:r><w:t>Page </w:t></w:r><w:r><w:fldChar w:fldCharType=\"begin\"/></w:r>\
    <w:r><w:t>7</w:t></w:r><w:r><w:fldChar w:fldCharType=\"end\"/></w:r></w:p>";

fn fills(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn places(d: &Doc) -> Vec<(String, String)> {
    d.view(0)["places"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            let t = x["text"].as_str().map(str::to_string).unwrap_or_else(|| {
                x["pieces"].as_array().map_or("<empty>".into(), |a| {
                    a.iter()
                        .map(|s| s.as_str().unwrap())
                        .collect::<Vec<_>>()
                        .join("|")
                })
            });
            (x["id"].as_str().unwrap().into(), t)
        })
        .collect()
}

fn part(bytes: &[u8], name: &str) -> String {
    Package::read(bytes).unwrap().text(name).unwrap()
}

#[test]
fn a_word_form_lists_its_places_and_leaves_page_numbers_out() {
    let d = Doc::open(&docx(FORM), Kind::Word).unwrap();
    let got = places(&d);
    let want = [
        ("d.1", "We, M/s |________|, agree to clause 4.2."),
        ("d.2", "GSTIN"),
        ("d.3", "<empty>"),
        ("d.4", "Turnover"),
        ("d.5", "<empty>"),
        ("d.6", "Page "),
        ("header1.1", "Purani Company & Sons"),
    ];
    assert_eq!(got, want.map(|(a, b)| (a.to_string(), b.to_string())));
    assert_eq!(d.view(0)["places"][0]["blanks"], 1);
}

#[test]
fn a_form_takes_values_only_in_empty_places_and_keeps_everything_else() {
    let before = docx(FORM);
    let d = Doc::open(&before, Kind::Word).unwrap();
    let f =
        fills(json!({"d.1": "Asha <Traders> & Co", "d.3": "29ABCDE1234F1Z5", "d.5": "12 lakh"}));
    let out = d.fill(Mode::Form, &f, &[], &[]).unwrap();
    let xml = part(&out.bytes, "word/document.xml");
    assert!(xml.contains("Asha &lt;Traders&gt; &amp; Co"));
    // The empty cell got a run with the format that Word kept for it.
    assert!(xml.contains("<w:r><w:rPr><w:i/></w:rPr><w:t xml:space=\"preserve\">29ABCDE1234F1Z5"));
    assert!(xml.contains("<w:p><w:r><w:t xml:space=\"preserve\">12 lakh</w:t></w:r></w:p>"));
    assert!(xml.contains("<w:t>7</w:t>"), "page number untouched");
    let changed = Package::read(&out.bytes)
        .unwrap()
        .changed_parts(&Package::read(&before).unwrap());
    assert_eq!(changed.unwrap(), ["word/document.xml"]);
    assert_eq!(out.rows[1].place, "GSTIN");
    assert_eq!(out.rows[0].place, "We, M/s …, agree to clause 4.2.");
    // Printed words are out of reach.
    for (id, code) in [("d.2", "NO_EMPTY_PLACE"), ("d.99", "PLACE_UNKNOWN")] {
        let e = d
            .fill(Mode::Form, &fills(json!({id: "x"})), &[], &[])
            .err()
            .unwrap();
        assert_eq!(e.code, code);
    }
    for bad in ["two\nlines", "\u{1}"] {
        let e = d
            .fill(Mode::Form, &fills(json!({"d.3": bad})), &[], &[])
            .err()
            .unwrap();
        assert_eq!(e.code, "TEXT_NOT_ALLOWED");
    }
}

#[test]
fn a_rewrite_forgets_no_old_line_and_can_repeat_or_take_out_lines() {
    let body = format!("{}{}{}", p("Old title"), p("Point one"), p("Point two"));
    let d = Doc::open(&docx(&body), Kind::Word).unwrap();
    let e = d
        .fill(Mode::Rewrite, &fills(json!({"d.1": "New"})), &[], &[])
        .err()
        .unwrap();
    assert_eq!(e.code, "LINES_FORGOTTEN");
    assert_eq!(e.details["ids"], json!(["d.2", "d.3", "header1.1"]));
    let f = json!({"d.1": "New", "d.2": {"lines": ["A", "B", "C"]}, "d.3": {"remove": true}});
    let out = d
        .fill(Mode::Rewrite, &fills(f), &["header1.1".into()], &[])
        .unwrap();
    assert_eq!(out.kept, ["Purani Company & Sons"]);
    let again = Doc::open(&out.bytes, Kind::Word).unwrap();
    let texts: Vec<String> = places(&again).into_iter().map(|x| x.1).collect();
    assert_eq!(texts, ["New", "A", "B", "C", "Purani Company & Sons"]);
    let xml = part(&out.bytes, "word/document.xml");
    assert_eq!(xml.matches("<w:jc w:val=\"left\"/>").count(), 4);
    assert_eq!(xml.matches("<w:b/>").count(), 4);
}

#[test]
fn a_text_box_changes_in_its_copy_for_old_viewers_too() {
    let boxed = |t: &str| format!("<w:txbxContent>{t}</w:txbxContent>");
    let body = format!(
        "<w:p><w:r><mc:AlternateContent><mc:Choice Requires=\"wps\">{}</mc:Choice>\
         <mc:Fallback><w:pict>{}</w:pict></mc:Fallback></mc:AlternateContent></w:r></w:p>",
        boxed(&p("Old client")),
        boxed(&p("Old client"))
    );
    let d = Doc::open(&docx(&body), Kind::Word).unwrap();
    let ids = places(&d);
    assert_eq!(ids.len(), 2, "the copy is not a second place: {ids:?}");
    let f = json!({ids[0].0.clone(): "New client"});
    let out = d
        .fill(Mode::Rewrite, &fills(f), &["header1.1".into()], &[])
        .unwrap();
    let xml = part(&out.bytes, "word/document.xml");
    assert_eq!(xml.matches("New client").count(), 2);
    assert!(!xml.contains("Old client"));
}

fn pptx(slide: &str) -> Vec<u8> {
    let slide = format!("<p:sld xmlns:a=\"a\" xmlns:p=\"p\"><p:spTree>{slide}</p:spTree></p:sld>");
    let other = slide.replace("Old", "Second");
    zip_stored(&[
        (
            "ppt/presentation.xml",
            b"<p:presentation><p:sldIdLst><p:sldId id=\"256\" r:id=\"b\"/><p:sldId id=\"257\" r:id=\"a\"/></p:sldIdLst></p:presentation>",
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            b"<Relationships><Relationship Id=\"a\" Type=\"x/slide\" Target=\"slides/slide1.xml\"/>\
              <Relationship Id=\"b\" Type=\"x/slide\" Target=\"/ppt/slides/slide2.xml\"/></Relationships>",
        ),
        ("ppt/slides/slide1.xml", other.as_bytes()),
        ("ppt/slides/slide2.xml", slide.as_bytes()),
        ("ppt/slideMasters/slideMaster1.xml", b"<p:sldMaster/>"),
        ("ppt/charts/chart1.xml", b"<c:chart/>"),
    ])
}

#[test]
fn slides_come_in_show_order_and_long_text_is_caught() {
    let slide = "<p:sp><p:nvSpPr><p:nvPr><p:ph type=\"title\"/></p:nvPr></p:nvSpPr><p:txBody>\
        <a:p><a:r><a:rPr lang=\"en-US\" b=\"1\"/><a:t>Old </a:t></a:r><a:r><a:rPr b=\"1\" lang=\"hi-IN\" dirty=\"0\"/><a:t>title</a:t></a:r>\
        <a:endParaRPr/></a:p></p:txBody></p:sp>\
        <p:sp><p:txBody><a:p><a:fld type=\"slidenum\"><a:t>3</a:t></a:fld></a:p></p:txBody></p:sp>";
    let d = Doc::open(&pptx(slide), Kind::Slides).unwrap();
    assert_eq!(
        places(&d),
        [
            ("s1.1".into(), "Old title".into()),
            ("s2.1".into(), "Second title".into())
        ]
    );
    assert_eq!(d.view(0)["places"][0]["role"], "title");
    let long = "This title is far too long for the box it stands in";
    let f = fills(json!({"s1.1": long, "s2.1": "Next"}));
    let e = d.fill(Mode::Rewrite, &f, &[], &[]).err().unwrap();
    assert_eq!(e.code, "TEXT_TOO_LONG");
    assert_eq!(e.details["lines"][0]["max"], 19);
    let out = d.fill(Mode::Rewrite, &f, &[], &["s1.1".into()]).unwrap();
    assert!(out.notes.iter().any(|n| n.contains("chart")));
    let xml = part(&out.bytes, "ppt/slides/slide2.xml");
    assert!(xml.contains(&format!("<a:rPr lang=\"en-US\" b=\"1\"/><a:t>{long}</a:t>")));
    assert!(xml.contains("<a:t></a:t>") && xml.contains("<a:t>3</a:t>"));
}

fn xlsx() -> Vec<u8> {
    let sheet = "<worksheet><sheetFormatPr/><sheetData>\
        <row r=\"1\" spans=\"1:2\"><c r=\"A1\" s=\"3\" t=\"s\"><v>0</v></c></row>\
        <row r=\"3\" spans=\"1:2\"><c r=\"A3\" t=\"s\"><v>1</v></c><c r=\"B3\" s=\"5\"/><c r=\"D3\" s=\"5\"/></row>\
        <row r=\"4\" ht=\"20\"><c r=\"A4\" t=\"inlineStr\"><is><t>Tax</t></is></c><c r=\"B4\" s=\"5\"><v>18</v></c></row>\
        <row r=\"5\"><c r=\"B5\" s=\"6\"><f>B3+B4</f><v>18</v></c></row></sheetData>\
        <mergeCells count=\"1\"><mergeCell ref=\"A1:B1\"/></mergeCells><pageMargins left=\"1\"/></worksheet>";
    zip_stored(&[
        (
            "xl/workbook.xml",
            b"<workbook><sheets><sheet name=\"Price &amp; Bid\" sheetId=\"1\" r:id=\"r1\"/></sheets><definedNames/><calcPr calcId=\"1\"/></workbook>",
        ),
        (
            "xl/_rels/workbook.xml.rels",
            b"<Relationships><Relationship Id=\"r1\" Type=\"x/worksheet\" Target=\"worksheets/sheet1.xml\"/></Relationships>",
        ),
        (
            "xl/sharedStrings.xml",
            b"<sst><si><t>Price bid</t></si><si><r><t>Ra</t></r><r><t>te</t></r><rPh><t>x</t></rPh></si></sst>",
        ),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
        ("xl/styles.xml", b"<styleSheet/>"),
    ])
}

#[test]
fn an_excel_form_keeps_styles_and_formulas_and_recalculates() {
    let before = xlsx();
    let d = Doc::open(&before, Kind::Excel).unwrap();
    assert_eq!(places(&d)[1], ("Price & Bid!A3".into(), "Rate".into()));
    let f = json!({"Price & Bid!B3": {"number": "1,250.50"}, "Price & Bid!C3": "x<y",
                   "Price & Bid!E3": "end", "Price & Bid!B2": "gap", "Price & Bid!A9": "last"});
    let out = d.fill(Mode::Form, &fills(f), &[], &[]).unwrap();
    let xml = part(&out.bytes, "xl/worksheets/sheet1.xml");
    let row3 = "<row r=\"3\"><c r=\"A3\" t=\"s\"><v>1</v></c><c r=\"B3\" s=\"5\"><v>1250.50</v></c>\
        <c r=\"C3\" t=\"inlineStr\"><is><t xml:space=\"preserve\">x&lt;y</t></is></c><c r=\"D3\" s=\"5\"/>\
        <c r=\"E3\" t=\"inlineStr\"><is><t xml:space=\"preserve\">end</t></is></c></row>";
    assert!(xml.contains(row3), "{xml}");
    let at = |s: &str| xml.find(s).unwrap();
    assert!(at("<row r=\"1\"") < at("<row r=\"2\"") && at("<row r=\"2\"") < at("<row r=\"3\""));
    assert!(at("<row r=\"9\"") > at("<row r=\"5\""));
    assert!(
        xml.contains("<c r=\"B5\" s=\"6\"><f>B3+B4</f></c>"),
        "old result gone"
    );
    assert!(part(&out.bytes, "xl/workbook.xml").contains("fullCalcOnLoad=\"1\""));
    assert_eq!(
        out.rows
            .iter()
            .find(|r| r.id.ends_with("B3"))
            .unwrap()
            .place,
        "Rate (Price & Bid!B3)"
    );
    for (id, v, code) in [
        ("Price & Bid!B5", json!("1"), "FORMULA_KEPT"),
        ("Price & Bid!B1", json!("1"), "PLACE_UNKNOWN"),
        ("Price & Bid!A3", json!("1"), "NO_EMPTY_PLACE"),
        ("Price & Bid!B4", json!({"number": 5}), "NO_EMPTY_PLACE"),
        (
            "Price & Bid!B3",
            json!({"number": "1234567890123456"}),
            "VALUE_NOT_UNDERSTOOD",
        ),
        ("Nowhere!B3", json!("1"), "PLACE_UNKNOWN"),
        (
            "Price & Bid!A3",
            json!({"number": 5, "replace": true}),
            "NO_EMPTY_PLACE",
        ),
    ] {
        let e = d
            .fill(Mode::Form, &fills(json!({id: v})), &[], &[])
            .err()
            .unwrap();
        assert_eq!(e.code, code, "{id}");
    }
}

#[test]
fn damaged_and_hostile_files_are_refused() {
    let good = docx(FORM);
    let mut cut = good.clone();
    cut.truncate(good.len() / 2);
    let mut flipped = good.clone();
    let at = good.windows(5).position(|w| w == b"GSTIN").unwrap();
    flipped[at] = b'X';
    let dtd = zip_stored(&[(
        "word/document.xml",
        b"<!DOCTYPE x [<!ENTITY a \"b\">]><w:document/>",
    )]);
    let open = zip_stored(&[("word/document.xml", b"<w:document><w:p>")]);
    for bad in [cut, flipped, dtd, open, b"plain".to_vec(), vec![]] {
        let e = Doc::open(&bad, Kind::Word).err().expect("refused");
        assert_eq!(e.code, "FILE_UNREADABLE");
    }
}

#[test]
fn the_same_fill_gives_the_same_bytes() {
    let d = Doc::open(&docx(FORM), Kind::Word).unwrap();
    let f = fills(json!({"d.3": "x"}));
    let a = d.fill(Mode::Form, &f, &[], &[]).unwrap().bytes;
    assert_eq!(a, d.fill(Mode::Form, &f, &[], &[]).unwrap().bytes);
}

fn form_code(d: &Doc, f: Value) -> String {
    match d.fill(Mode::Form, &fills(f), &[], &[]) {
        Ok(o) => part(&o.bytes, "word/document.xml"),
        Err(e) => e.code.to_string(),
    }
}

#[test]
fn ruled_gaps_and_labels_on_one_line_each_take_their_own_value() {
    let gap = "Date of incorporation          (enclose proof)";
    let two = "<w:p><w:r><w:t>Place: </w:t><w:br/><w:t>Date:</w:t></w:r></w:p>";
    let d = Doc::open(&docx(&format!("{}{two}", p(gap))), Kind::Word).unwrap();
    let v = d.view(0);
    assert_eq!(v["places"][0]["blanks"], 1);
    assert_eq!(v["places"][1]["blanks"], 2);
    let xml = form_code(&d, json!({"d.1": "1 May 2019", "d.2": ["Devgaon", null]}));
    assert!(
        xml.contains("incorporation 1 May 2019 (enclose proof)"),
        "{xml}"
    );
    assert!(
        xml.contains("Place: Devgaon<") && xml.contains(">Date:<"),
        "{xml}"
    );
    // One value cannot say which of the two it means.
    assert_eq!(
        form_code(&d, json!({"d.2": "Devgaon"})),
        "BLANKS_DO_NOT_MATCH"
    );
}

#[test]
fn boxes_and_yes_no_cells_take_a_choice_and_nothing_else() {
    let body = format!(
        "{}{}{}",
        p("Type: ☐ Firm ☐ Company"),
        p("Yes / No"),
        p("☐ I hereby declare that all facts are true")
    );
    let d = Doc::open(&docx(&body), Kind::Word).unwrap();
    assert_eq!(d.view(0)["places"][0]["boxes"], 2);
    assert_eq!(d.view(0)["places"][1]["choose"], json!(["Yes", "No"]));
    let xml = form_code(&d, json!({"d.1": [null, "yes"], "d.2": "no"}));
    assert!(xml.contains("Type: ☐ Firm ☒ Company"), "{xml}");
    assert!(xml.contains(">No<") && !xml.contains("Yes / No"), "{xml}");
    assert_eq!(
        form_code(&d, json!({"d.1": ["Asha", null]})),
        "VALUE_NOT_UNDERSTOOD"
    );
    assert_eq!(
        form_code(&d, json!({"d.2": "Perhaps"})),
        "VALUE_NOT_UNDERSTOOD"
    );
    // A declaration is the person's own act.
    assert_eq!(form_code(&d, json!({"d.3": "yes"})), "PERSON_ONLY");
}

#[test]
fn a_content_control_stops_being_a_placeholder_once_it_is_filled() {
    let control = |props: &str, run: &str, text: &str| {
        format!("<w:sdt><w:sdtPr>{props}</w:sdtPr><w:sdtContent><w:r>{run}<w:t>{text}</w:t></w:r></w:sdtContent></w:sdt>")
    };
    let hint = "<w:rPr><w:rStyle w:val=\"PlaceholderText\"/></w:rPr>";
    let ask = "Click or tap here to enter text.";
    let tick = "<w14:checkbox><w14:checked w14:val=\"0\"/></w14:checkbox>";
    let body = format!(
        "<w:p><w:r><w:t>Contact: </w:t></w:r>{}</w:p><w:p><w:r><w:t>Other: </w:t></w:r>{}</w:p><w:p>{}<w:r><w:t> MSME</w:t></w:r></w:p>",
        control("<w:showingPlcHdr/><w:text/>", hint, ask),
        control("<w:showingPlcHdr/><w:text/>", hint, ask),
        control(tick, "", "☐")
    );
    let d = Doc::open(&docx(&body), Kind::Word).unwrap();
    let xml = form_code(&d, json!({"d.1": "Asha Rao", "d.3": "yes"}));
    assert!(xml.contains("<w:sdtPr><w:text/></w:sdtPr><w:sdtContent><w:r><w:rPr></w:rPr><w:t xml:space=\"preserve\">Asha Rao</w:t>"), "{xml}");
    assert_eq!(
        xml.matches("<w:showingPlcHdr/>").count(),
        1,
        "the unfilled one stays"
    );
    assert!(
        xml.contains("<w14:checked w14:val=\"1\"/>") && xml.contains("☒"),
        "{xml}"
    );
}

#[test]
fn one_blank_in_two_formats_takes_one_value_and_a_bare_blank_is_named_by_its_row() {
    let body = "<w:p><w:r><w:t>I, </w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>____</w:t></w:r><w:r><w:t>______, agree</w:t></w:r></w:p>\
        <w:tbl><w:tr><w:tc><w:p><w:r><w:t>PAN</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>(to be filled)</w:t></w:r></w:p></w:tc></w:tr></w:tbl>";
    let d = Doc::open(&docx(body), Kind::Word).unwrap();
    assert_eq!(d.view(0)["places"][0]["blanks"], 1);
    let f = fills(json!({"d.1": "Asha", "d.3": "x"}));
    let out = d.fill(Mode::Form, &f, &[], &[]).unwrap();
    assert_eq!(out.rows[0].value, "I, Asha, agree");
    assert_eq!(out.rows[1].place, "PAN");
}

/// A CA's sheet in small: inputs, a rate, a formula, an array formula with
/// its stored results, a locked cell and a date.
fn ca_sheet() -> Vec<u8> {
    let sheet = "<worksheet><sheetData>\
        <row r=\"1\"><c r=\"A1\" t=\"inlineStr\"><is><t>Sales</t></is></c><c r=\"B1\" s=\"1\"><v>0</v></c><c r=\"C1\" s=\"1\"/></row>\
        <row r=\"2\"><c r=\"A2\" t=\"inlineStr\"><is><t>Rate</t></is></c><c r=\"B2\"><v>0.3</v></c><c r=\"C2\"/></row>\
        <row r=\"3\"><c r=\"A3\" t=\"inlineStr\"><is><t>Tax</t></is></c><c r=\"B3\"><f>B1*Rate</f><v>777</v></c>\
        <c r=\"D3\" t=\"str\"><f>IF(B1&gt;0,\"Due\",\"Nil\")</f><v>Nil</v></c></row>\
        <row r=\"4\"><c r=\"B4\"><f t=\"array\" ref=\"B4:B6\">B1:B3*2</f><v>881</v></c></row>\
        <row r=\"5\"><c r=\"B5\"><v>882</v></c></row>\
        <row r=\"7\"><c r=\"A7\" t=\"inlineStr\"><is><t>Per rupee</t></is></c><c r=\"B7\" t=\"e\"><f>B3/C1</f><v>#DIV/0!</v></c></row>\
        </sheetData><sheetProtection sheet=\"1\"/></worksheet>";
    zip_stored(&[
        ("xl/workbook.xml", b"<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><sheets><sheet name=\"Tax\" sheetId=\"1\" r:id=\"r1\"/></sheets><definedNames><definedName name=\"Rate\">Tax!$B$2</definedName></definedNames></workbook>"),
        ("xl/_rels/workbook.xml.rels", b"<Relationships><Relationship Id=\"r1\" Type=\"x/worksheet\" Target=\"worksheets/sheet1.xml\"/></Relationships>"),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
        ("xl/charts/chart1.xml", b"<c:chart><c:v>777</c:v></c:chart>"),
        ("xl/pivotCache/pivotCacheDefinition1.xml", b"<x/>"),
        ("xl/styles.xml", b"<styleSheet><cellStyleXfs><xf/></cellStyleXfs><cellXfs><xf numFmtId=\"0\"/><xf numFmtId=\"14\"><protection locked=\"0\"/></xf></cellXfs></styleSheet>"),
    ])
}

#[test]
fn an_array_formula_is_kept_whole_and_no_old_result_survives() {
    let d = Doc::open(&ca_sheet(), Kind::Excel).unwrap();
    let kept = |id: &str| {
        let e = d
            .fill(Mode::Form, &fills(json!({id: {"number": 5}})), &[], &[])
            .err();
        e.unwrap().code
    };
    // B5 has only a stored result, B6 is not even in the file.
    for id in ["Tax!B3", "Tax!B4", "Tax!B5", "Tax!B6"] {
        assert_eq!(kept(id), "FORMULA_KEPT", "{id}");
    }
    let f = fills(json!({"Tax!C1": {"number": 100}}));
    let out = d.fill(Mode::Form, &f, &[], &[]).unwrap();
    let xml = part(&out.bytes, "xl/worksheets/sheet1.xml");
    for old in ["777", "881", "882", "Nil</v>", "#DIV/0!"] {
        assert!(!xml.contains(old), "{old} is still there: {xml}");
    }
    for f in [
        "<f>B1*Rate</f>",
        "<f t=\"array\" ref=\"B4:B6\">B1:B3*2</f>",
        "<c r=\"D3\"><f>IF(",
    ] {
        assert!(xml.contains(f), "{f}: {xml}");
    }
    assert!(part(&out.bytes, "xl/workbook.xml").contains("fullCalcOnLoad=\"1\""));
    assert!(
        out.notes.iter().any(|n| n.contains("chart"))
            && out.notes.iter().any(|n| n.contains("Pivot"))
    );
}

#[test]
fn a_printed_number_changes_only_when_asked_and_the_person_sees_the_old_one() {
    let d = Doc::open(&ca_sheet(), Kind::Excel).unwrap();
    let go = |v: Value| d.fill(Mode::Form, &fills(json!({"Tax!B1": v})), &[], &[]);
    assert_eq!(
        go(json!({"number": 5})).err().unwrap().code,
        "NO_EMPTY_PLACE"
    );
    let out = go(json!({"number": 5, "replace": true})).unwrap();
    assert_eq!(out.rows[0].place, "Sales (Tax!B1), pehle: 0");
    // Words, formulas and locked cells stay, with or without `replace`.
    for (id, code) in [
        ("Tax!A1", "CELL_LOCKED"),
        ("Tax!B3", "FORMULA_KEPT"),
        ("Tax!B2", "CELL_LOCKED"),
        ("Tax!C2", "CELL_LOCKED"),
    ] {
        let e = d.fill(
            Mode::Form,
            &fills(json!({id: {"number": 5, "replace": true}})),
            &[],
            &[],
        );
        assert_eq!(e.err().unwrap().code, code, "{id}");
    }
    let v = d.view(0);
    let cell = |id: &str| {
        v["places"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(cell("Tax!B2")["locked"], true);
    assert_eq!(cell("Tax!B1")["number"], true);
    assert_eq!(cell("Tax!B5")["formula"], true);
}
