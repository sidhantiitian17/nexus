//! What the formulas of a filled Excel file come to, worked out by the
//! LibreOffice of this computer where it has one.
//!
//! Nexus has no calculator of its own and says so. The results are only shown:
//! the file that the person gets holds no stored result, so Excel works them
//! out itself.

use super::office::{Doc, Kind, Row};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// An agent's command may take 45 seconds in all.
const LIMIT: Duration = Duration::from_secs(25);
const SHOWN: usize = 200;

pub struct Checked {
    pub rows: Vec<Row>,
    /// Cells whose formula ends in an error such as #DIV/0!.
    pub errors: Vec<String>,
    pub note: String,
}

fn program() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .flat_map(|d| [d.join("soffice"), d.join("libreoffice")])
        .find(|p| p.is_absolute() && p.is_file())
}

pub fn check(filled: &[u8]) -> Checked {
    check_with(program().as_deref(), filled, LIMIT)
}

fn check_with(program: Option<&Path>, filled: &[u8], limit: Duration) -> Checked {
    let not = |why: &str| {
        Checked {
        rows: Vec::new(),
        errors: Vec::new(),
        note: format!("Formula ke nateeje jaanche nahi gaye ({why}). Excel file khulte hi hisaab karega, tab dekh lein."),
    }
    };
    let Ok(doc) = Doc::open(filled, Kind::Excel) else {
        return not("file dobara nahi khuli");
    };
    let formulas = doc.formulas();
    if formulas.is_empty() {
        return Checked {
            rows: Vec::new(),
            errors: Vec::new(),
            note: String::new(),
        };
    }
    // A formula that fetches from elsewhere would send for it from here.
    if doc.reaches_out() {
        return not("file doosri file ya website se data leti hai");
    }
    let Some(program) = program else {
        return not("is computer par LibreOffice nahi hai");
    };
    let Some(bytes) = run(program, filled, limit) else {
        return not("LibreOffice ne jawab nahi diya");
    };
    let Ok(done) = Doc::open(&bytes, Kind::Excel) else {
        return not("LibreOffice ka jawab nahi padha gaya");
    };
    let results = done.formulas();
    let mut rows = Vec::new();
    let mut errors = Vec::new();
    for f in &formulas {
        // Every formula of ours must have come back with a result.
        let Some(r) = results.iter().find(|r| r.id == f.id && !r.value.is_empty()) else {
            return not("kuch formula ka nateeja nahi mila");
        };
        if r.value.starts_with('#') || r.value.starts_with("Err:") {
            errors.push(f.id.clone());
        }
        rows.push(Row {
            id: f.id.clone(),
            place: f.place.clone(),
            value: r.value.clone(),
        });
    }
    let mut note = "Nateeje is computer ke LibreOffice ne nikale. File mein Excel khud hisaab karega; phone ya mail ke preview mein yeh khaane khaali dikh sakte hain.".to_string();
    if rows.len() > SHOWN {
        note.push_str(&format!(
            " {} mein se pehle {SHOWN} dikhaye hain.",
            rows.len()
        ));
        rows.sort_by_key(|r| !errors.contains(&r.id));
        rows.truncate(SHOWN);
    }
    Checked { rows, errors, note }
}

/// The file after LibreOffice opened and saved it, in a folder that goes away.
fn run(program: &Path, filled: &[u8], limit: Duration) -> Option<Vec<u8>> {
    let dir = tempfile::Builder::new()
        .prefix("nexus-calc-")
        .tempdir()
        .ok()?;
    let input = dir.path().join("in.xlsx");
    super::write_new(&input, filled).ok()?;
    let mut child = Command::new(program)
        .arg(format!(
            "-env:UserInstallation=file://{}/profile",
            dir.path().display()
        ))
        .args([
            "--headless",
            "--norestore",
            "--convert-to",
            "xlsx",
            "--outdir",
        ])
        .arg(dir.path().join("out"))
        .arg(&input)
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("HOME", dir.path())
        .env("TMPDIR", dir.path())
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let group = i32::try_from(child.id()).ok()?;
    let end = Instant::now() + limit;
    let ok = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s.success(),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            _ => break false,
        }
    };
    // soffice starts helpers of its own: none of them outlives the check.
    unsafe { libc::kill(-group, libc::SIGKILL) };
    let _ = child.wait();
    let out = dir.path().join("out/in.xlsx");
    let small = std::fs::metadata(&out).is_ok_and(|m| m.len() <= super::steps::MAX_FILE as u64);
    (ok && small).then(|| std::fs::read(out).ok()).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// B1 is an input, B2 doubles it, B3 divides it by an empty cell.
    fn book(result: &str) -> Vec<u8> {
        let sheet = format!("<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><sheetData>\
            <row r=\"1\"><c r=\"A1\" t=\"inlineStr\"><is><t>Sales</t></is></c><c r=\"B1\"><v>21</v></c></row>\
            <row r=\"2\"><c r=\"A2\" t=\"inlineStr\"><is><t>Double</t></is></c><c r=\"B2\"><f>B1*2</f>{result}</c></row>\
            <row r=\"3\"><c r=\"A3\" t=\"inlineStr\"><is><t>Share</t></is></c><c r=\"B3\"><f>B1/C1</f>{result}</c></row></sheetData></worksheet>");
        let ns = "http://schemas.openxmlformats.org";
        let types = format!("<Types xmlns=\"{ns}/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/><Override PartName=\"/xl/worksheets/sheet1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/></Types>");
        let rel = |kind: &str, to: &str| {
            format!("<Relationships xmlns=\"{ns}/package/2006/relationships\"><Relationship Id=\"r1\" Type=\"{ns}/officeDocument/2006/relationships/{kind}\" Target=\"{to}\"/></Relationships>")
        };
        crate::docgen::zip_stored(&[
            ("[Content_Types].xml", types.as_bytes()),
            ("_rels/.rels", rel("officeDocument", "xl/workbook.xml").as_bytes()),
            ("xl/workbook.xml", format!("<workbook xmlns=\"{ns}/spreadsheetml/2006/main\" xmlns:r=\"{ns}/officeDocument/2006/relationships\"><sheets><sheet name=\"S\" sheetId=\"1\" r:id=\"r1\"/></sheets></workbook>").as_bytes()),
            ("xl/_rels/workbook.xml.rels", rel("worksheet", "worksheets/sheet1.xml").as_bytes()),
            ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
        ])
    }

    fn fake(dir: &Path, script: &str) -> PathBuf {
        let p = dir.join("soffice");
        std::fs::write(&p, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
        p
    }

    #[test]
    fn results_are_shown_only_when_every_formula_came_back() {
        let dir = tempfile::tempdir().unwrap();
        let answer = dir.path().join("answer.xlsx");
        let copy = format!("mkdir -p \"$7\" && cp {} \"$7/in.xlsx\"", answer.display());
        let long = Duration::from_secs(20);
        std::fs::write(&answer, book("<v>42</v>")).unwrap();
        let c = check_with(Some(&fake(dir.path(), &copy)), &book(""), long);
        assert_eq!(c.rows.len(), 2, "{}", c.note);
        assert_eq!(
            (c.rows[0].place.as_str(), c.rows[0].value.as_str()),
            ("Double (S!B2)", "42")
        );
        for (script, limit) in [
            (format!("cp {} /dev/null", answer.display()), long),
            ("exit 1".into(), long),
            ("sleep 30".into(), Duration::from_millis(200)),
            (copy.replace("cp ", "echo x > \"$7/in.xlsx\" # "), long),
        ] {
            let c = check_with(Some(&fake(dir.path(), &script)), &book(""), limit);
            assert!(c.rows.is_empty() && c.note.contains("nahi"), "{script}");
        }
        std::fs::write(&answer, book("")).unwrap(); // no results in it
        let c = check_with(Some(&fake(dir.path(), &copy)), &book(""), long);
        assert!(c.rows.is_empty() && c.note.contains("nateeja nahi mila"));
        let c = check_with(None, &book("<v>999</v>"), long);
        assert!(c.rows.is_empty() && c.note.contains("LibreOffice nahi hai"));
    }

    /// With the real program, where the computer has it.
    #[test]
    fn libreoffice_works_out_the_formulas_and_errors_are_named() {
        let Some(p) = program() else {
            eprintln!("skipped: no LibreOffice here");
            return;
        };
        let c = check_with(Some(&p), &book(""), Duration::from_secs(60));
        assert_eq!(
            c.rows.first().map(|r| r.value.as_str()),
            Some("42"),
            "{}",
            c.note
        );
        assert_eq!(c.errors, ["S!B3"]);
    }
}
