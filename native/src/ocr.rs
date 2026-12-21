//! OCR-01: local OCR — scanned form image se field skeleton,
//! image machine se bahar kabhi nahi.
//!
//! Route choice (evidence docs/TENDER.md mein): tesseract
//! subprocess, optional external engine. Binary slim rehta hai
//! (traineddata + libs ~12MB alag), engine absent ho toh
//! fail-closed clear error — jhootha skeleton kabhi nahi.
//! Vision-model route reject: form image model ke paas jaana
//! secured-way maksad ke khilaaf hai.
//!
//! Security: argv-only subprocess (shell kabhi nahi), canonical
//! absolute input path (flag-injection nahi), timeout + kill,
//! input size/page caps, stdout cap, PDF render temp dir private
//! (0700, RAII cleanup). Receipt mein sirf keys/confidence —
//! OCR text/value leak nahi. Low-confidence label flag hota hai,
//! bahut low ho toh poora scan refuse.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const MAX_INPUT_BYTES: u64 = 20 * 1024 * 1024;
pub const MAX_PDF_PAGES: usize = 10;
pub const OCR_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_STDOUT_BYTES: usize = 8 * 1024 * 1024;
/// Isse neeche label confidence = scan refuse (aadha galat form
/// chup-chaap nahi niklega).
pub const REFUSE_BELOW_CONF: f32 = 40.0;
/// Isse neeche field skeleton mein flag hota hai (ocrConfidence).
pub const FLAG_BELOW_CONF: f32 = 70.0;

#[derive(Debug, Clone)]
pub struct OcrLine {
    pub text: String,
    pub mean_conf: f32,
    pub min_conf: f32,
    /// Word-level (text, confidence) — blank-line artifacts
    /// low-conf hote hain, label words high; field pehchan
    /// isi fark par tikti hai.
    pub words: Vec<(String, f32)>,
}

#[derive(Debug, Clone)]
pub struct ScannedField {
    pub field: crate::tender::TenderField,
    pub confidence: f32,
    pub min_confidence: f32,
}

/// Tesseract TSV parse: word rows (level 5, conf >= 0) ko
/// (page, block, par, line) se group karke lines. Structural
/// rows (conf -1) bahar.
pub fn parse_tsv(tsv: &str) -> Vec<OcrLine> {
    let mut lines: Vec<OcrLine> = Vec::new();
    let mut cur_key: Option<(String, String, String, String)> = None;
    let mut words: Vec<(String, f32)> = Vec::new();
    let flush = |lines: &mut Vec<OcrLine>, words: &mut Vec<(String, f32)>| {
        if !words.is_empty() {
            let mean = words.iter().map(|(_, c)| c).sum::<f32>() / words.len() as f32;
            let min = words.iter().map(|(_, c)| *c).fold(f32::INFINITY, f32::min);
            lines.push(OcrLine {
                text: words
                    .iter()
                    .map(|(w, _)| w.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
                mean_conf: mean,
                min_conf: min,
                words: std::mem::take(words),
            });
        }
    };
    for row in tsv.lines().skip(1) {
        let cols: Vec<&str> = row.split('\t').collect();
        if cols.len() < 12 || cols[0] != "5" {
            continue;
        }
        let conf: f32 = cols[10].parse().unwrap_or(-1.0);
        let text = cols[11..].join("\t").trim().to_string();
        // conf < 5 wale shabd line/stamp ke tukde hote hain
        // (asli scan mein "PAN:" ke saath conf-0 "a" aaya tha) —
        // noise hai, label ka hissa nahi.
        if conf < 5.0 || text.is_empty() {
            continue;
        }
        let key = (
            cols[1].to_string(),
            cols[2].to_string(),
            cols[3].to_string(),
            cols[4].to_string(),
        );
        if cur_key.as_ref() != Some(&key) {
            flush(&mut lines, &mut words);
            cur_key = Some(key);
        }
        words.push((text, conf));
    }
    flush(&mut lines, &mut words);
    lines
}

fn is_blank_run(s: &str) -> bool {
    // OCR blank ko underscores/dots/dash/em-dash/box-line padhta
    // hai. Khaali rest bhi blank hai (faint line gayab ho sakti
    // hai) — label plausibility alag se check hoti hai.
    let s = s.trim();
    s.is_empty()
        || (s.chars().count() >= 3
            && s.chars()
                .all(|c| matches!(c, '_' | '.' | '-' | '—' | '–' | '~' | '|' | '=' | ' ')))
}

fn strip_numbering(label: &str) -> &str {
    // "1. Company Name", "(a) PAN" jaisi numbering hatao.
    let l = label.trim();
    let bytes = l.as_bytes();
    if bytes.first() == Some(&b'(') {
        if let Some(end) = l.find(')') {
            if end <= 4 {
                return l[end + 1..].trim();
            }
        }
    }
    // OCR numbering ko "“1," / ": 4," / "£1:" jaisa bhi padhta
    // hai — shuru ke punctuation + numbering tokens hatao.
    let mut l = l;
    for _ in 0..3 {
        l = l.trim_start_matches(|c: char| !c.is_alphanumeric());
        let digits: usize = l.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0 && digits <= 3 {
            let rest = &l[digits..];
            if let Some(r) = rest.strip_prefix(['.', ')', ',', ':']) {
                l = r.trim();
                continue;
            }
        }
        break;
    }
    l.trim()
}

/// Hindi tender labels -> canonical key. Devanagari label se
/// ASCII key nahi banta, isliye jaane-pehchane labels ka map.
/// Specific pehle (बैंक खाता, पता se pehle nahi phasna chahiye).
fn hindi_key(label: &str) -> Option<&'static str> {
    const MAP: &[(&str, &str)] = &[
        ("बैंक खाता", "bankAccount"),
        ("जीएसटी", "gstin"),
        ("आईएफएससी", "ifsc"),
        ("कंपनी", "companyName"),
        ("संपर्क", "contactPerson"),
        ("ईमेल", "email"),
        ("मोबाइल", "phone"),
        ("दूरभाष", "phone"),
        ("फ़ोन", "phone"),
        ("फोन", "phone"),
        ("पैन", "pan"),
        ("पता", "address"),
        ("नाम", "name"),
    ];
    MAP.iter()
        .find(|(needle, _)| label.contains(needle))
        .map(|(_, key)| *key)
}

fn canonical_key(label: &str) -> String {
    if let Some(k) = hindi_key(label) {
        return k.to_string();
    }
    let lower = label.to_ascii_lowercase();
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    // "GSTIN No." / "PAN Number" -> saaf key, secretRef bhi saaf.
    if tokens.contains(&"gstin") || tokens.contains(&"gst") {
        return "gstin".to_string();
    }
    if tokens.contains(&"pan") {
        return "pan".to_string();
    }
    if tokens.contains(&"ifsc") {
        return "ifsc".to_string();
    }
    crate::tender::label_to_key(label)
}

fn plausible_label(label: &str) -> bool {
    let label = label.trim();
    let chars = label.chars().count();
    if !(2..=60).contains(&chars) {
        return false;
    }
    if !label.chars().any(|c| c.is_alphabetic()) {
        return false;
    }
    if label.split_whitespace().count() > 7 {
        return false;
    }
    // Heading/declaration shabd field nahi hain.
    let lower = label.to_ascii_lowercase();
    !matches!(
        lower.trim(),
        "note" | "declaration" | "terms" | "terms and conditions" | "annexure"
    )
}

/// OCR lines se field skeleton — wahi roop jo scan-text banata
/// hai. Sensitive label par apne aap secretRef. Bhari hui value
/// wali line field nahi banti (printed sensitive value skeleton
/// mein capture nahi hogi).
///
/// Confidence niyam: label mean < 40 wala candidate drop hota
/// hai aur dropped list mein report hota hai (ek junk line
/// poora scan nahi girayegi, chup-chaap gayab bhi nahi hogi).
/// Kuch bhi na bache, ya overall mean < 60 ho (galat language
/// jaisi haalat), toh poora scan refuse: OCR_LOW_CONFIDENCE.
pub fn lines_to_fields(lines: &[OcrLine]) -> Result<(Vec<ScannedField>, Vec<String>), String> {
    let mut fields: Vec<ScannedField> = Vec::new();
    let mut dropped: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for line in lines {
        let Some((label, confidence, min_confidence)) = field_candidate(line) else {
            continue;
        };
        let label = strip_numbering(&label).to_string();
        if !plausible_label(&label) {
            continue;
        }
        let key = canonical_key(&label);
        if key.is_empty() || !seen.insert(key.clone()) {
            continue;
        }
        if confidence < REFUSE_BELOW_CONF {
            dropped.push(key);
            continue;
        }
        let field = if crate::tender::is_sensitive_key(&key) {
            crate::tender::TenderField {
                secret_ref: Some(format!(
                    "company-{}",
                    key.chars()
                        .flat_map(|c| {
                            if c.is_ascii_uppercase() {
                                vec!['-', c.to_ascii_lowercase()]
                            } else {
                                vec![c]
                            }
                        })
                        .collect::<String>()
                )),
                key,
                label,
                value: None,
            }
        } else {
            crate::tender::TenderField {
                key,
                label,
                value: Some(String::new()),
                secret_ref: None,
            }
        };
        fields.push(ScannedField {
            field,
            confidence,
            min_confidence,
        });
    }
    if fields.is_empty() && !dropped.is_empty() {
        return Err("OCR_LOW_CONFIDENCE".to_string());
    }
    if !fields.is_empty() {
        let mean = fields.iter().map(|f| f.confidence).sum::<f32>() / fields.len() as f32;
        if mean < 60.0 {
            return Err("OCR_LOW_CONFIDENCE".to_string());
        }
    }
    Ok((fields, dropped))
}

/// Ek line field candidate hai? Returns (label, label mean conf,
/// label min conf). Raaste:
/// 1. Word-level: "Label:" / "Label;" ke baad sirf blank-line
///    artifacts (low-conf ya punctuation tokens) — bhari value
///    ke high-conf shabd line ko field hone se rokte hain.
/// 2. Text-level: "Label ____" (colon OCR mein gayab).
fn field_candidate(line: &OcrLine) -> Option<(String, f32, f32)> {
    // Raasta 1: colon/semicolon wala shabd dhoondo.
    for (idx, (word, _)) in line.words.iter().enumerate() {
        let trimmed = word.trim_end_matches([':', ';']);
        let has_sep =
            trimmed.len() < word.len() && !trimmed.is_empty() || word == ":" || word == ";";
        if !has_sep {
            continue;
        }
        // Colon ke baad ke shabd: high-conf alphanumeric token
        // = bhari value, field nahi.
        let mut label_words: Vec<(String, f32)> = line.words[..idx].to_vec();
        if word != ":" && word != ";" {
            label_words.push((trimmed.to_string(), line.words[idx].1));
        }
        // Numbering token ("1.", "“1,") confidence se bahar.
        let conf_words: Vec<f32> = label_words
            .iter()
            .filter(|(w, _)| w.chars().any(|c| c.is_alphabetic()))
            .map(|(_, c)| *c)
            .collect();
        if conf_words.is_empty() {
            // Colon artifact label se pehle aa gaya (noisy scan:
            // ": 4, Email: ...", "£1: Experience (Years):") —
            // agla colon dhoondo, line mat chhodo.
            continue;
        }
        // Bhari value: high-conf shabd, ya lamba alphanumeric
        // token (GSTIN jaisa, conf 42 par bhi value hi hai).
        // Blank-line artifacts chhote aur low-conf hote hain.
        let filled = line.words[idx + 1..].iter().any(|(w, conf)| {
            let alnum = w.chars().filter(|c| c.is_alphanumeric()).count();
            !is_blank_run(w) && ((*conf >= 60.0 && alnum >= 2) || (*conf >= 25.0 && alnum >= 6))
        });
        if filled {
            return None;
        }
        let label = label_words
            .iter()
            .map(|(w, _)| w.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let mean = conf_words.iter().sum::<f32>() / conf_words.len() as f32;
        let min = conf_words.iter().cloned().fold(f32::INFINITY, f32::min);
        return Some((label, mean, min));
    }
    // Raasta 2: blank-run (underscores/dots/dash) bina colon ke.
    let text = line.text.trim();
    let mut run_start = None;
    let mut run_len = 0usize;
    for (i, c) in text.char_indices() {
        if matches!(c, '_' | '.' | '—' | '–' | '~' | '=') {
            if run_start.is_none() {
                run_start = Some(i);
            }
            run_len += 1;
            if run_len >= 4 {
                break;
            }
        } else if c != ' ' {
            run_start = None;
            run_len = 0;
        }
    }
    match run_start {
        Some(start) if run_len >= 4 && is_blank_run(&text[start..]) => Some((
            text[..start].trim().to_string(),
            line.mean_conf,
            line.min_conf,
        )),
        _ => None,
    }
}

/// Language list validate: `eng`, `eng+hin` jaisi hi chalegi.
/// Flag/shell injection ka raasta band.
pub fn validate_langs(langs: &str) -> Result<(), String> {
    let ok = !langs.is_empty()
        && langs
            .split('+')
            .all(|part| part.len() == 3 && part.chars().all(|c| c.is_ascii_lowercase()));
    if ok {
        Ok(())
    } else {
        Err("OCR_LANG_INVALID".to_string())
    }
}

/// Default langs: Hindi traineddata maujood ho toh eng+hin
/// (tender forms par Hindi labels aam hain), warna sirf eng.
pub fn default_langs() -> String {
    // Bundled engine: installer TESSDATA_PREFIX set karega,
    // tesseract subprocess env inherit karta hai.
    if let Ok(prefix) = std::env::var("TESSDATA_PREFIX") {
        if Path::new(&prefix).join("hin.traineddata").exists() {
            return "eng+hin".to_string();
        }
    }
    for dir in [
        "/usr/share/tesseract-ocr/5/tessdata",
        "/usr/share/tesseract-ocr/4.00/tessdata",
        "/usr/share/tessdata",
        "/opt/homebrew/share/tessdata",
        "/usr/local/share/tessdata",
    ] {
        if Path::new(dir).join("hin.traineddata").exists() {
            return "eng+hin".to_string();
        }
    }
    "eng".to_string()
}

/// Engine khojo: $NEXUS_TESSERACT (absolute path hi, bundling ke
/// liye), warna jaane-pehchane absolute sthan, warna PATH naam.
pub fn resolve_engine() -> PathBuf {
    if let Ok(p) = std::env::var("NEXUS_TESSERACT") {
        let path = PathBuf::from(&p);
        if path.is_absolute() {
            return path;
        }
    }
    for cand in [
        "/usr/bin/tesseract",
        "/usr/local/bin/tesseract",
        "/opt/homebrew/bin/tesseract",
    ] {
        if Path::new(cand).exists() {
            return PathBuf::from(cand);
        }
    }
    PathBuf::from("tesseract")
}

fn check_input(image: &Path, allowed_exts: &[&str]) -> Result<PathBuf, String> {
    let ext = image
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !allowed_exts.contains(&ext.as_str()) {
        return Err("OCR_INPUT_UNSUPPORTED".to_string());
    }
    let md = std::fs::metadata(image).map_err(|_| "OCR_INPUT_UNREADABLE".to_string())?;
    if !md.is_file() {
        return Err("OCR_INPUT_UNREADABLE".to_string());
    }
    if md.len() > MAX_INPUT_BYTES {
        return Err("OCR_INPUT_TOO_LARGE".to_string());
    }
    // Canonical absolute path: "-rf.png" jaisa naam flag nahi
    // ban sakta, symlink ka asli target saaf dikhta hai.
    std::fs::canonicalize(image).map_err(|_| "OCR_INPUT_UNREADABLE".to_string())
}

/// Argv-only subprocess, timeout par kill, stdout cap. Stderr
/// discard (path/value leak ka raasta band). Shell kabhi nahi.
fn run_capture(
    program: &Path,
    args: &[std::ffi::OsString],
    timeout: Duration,
    missing_code: &str,
    failed_code: &str,
    timeout_code: &str,
) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        // Apna process group: timeout par poora ped (engine ke
        // bacche bhi) marega, pipe pakda nahi rahega.
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            missing_code.to_string()
        } else {
            failed_code.to_string()
        }
    })?;
    let mut stdout = child.stdout.take().expect("stdout piped");
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if buf.len() + n > MAX_STDOUT_BYTES {
                        buf.truncate(MAX_STDOUT_BYTES + 1);
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                Err(_) => break,
            }
        }
        buf
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    #[cfg(unix)]
                    unsafe {
                        libc::kill(-(child.id() as i32), libc::SIGKILL);
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    // Reader join nahi: mara hua ped pipe band kar
                    // dega, thread khud khatam hoga. Join karne se
                    // timeout ka matlab hi khatam ho jata hai.
                    drop(reader);
                    return Err(timeout_code.to_string());
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => return Err(failed_code.to_string()),
        }
    };
    let out = reader.join().unwrap_or_default();
    if out.len() > MAX_STDOUT_BYTES {
        return Err("OCR_OUTPUT_TOO_LARGE".to_string());
    }
    if !status.success() {
        return Err(failed_code.to_string());
    }
    Ok(out)
}

/// Ek image par OCR chalao (argv-only, timeout, caps).
pub fn run_ocr_image(
    engine: &Path,
    image: &Path,
    langs: &str,
    timeout: Duration,
) -> Result<Vec<OcrLine>, String> {
    validate_langs(langs)?;
    let image = check_input(
        image,
        &[
            "png", "jpg", "jpeg", "tif", "tiff", "bmp", "webp", "pnm", "pgm", "ppm",
        ],
    )?;
    let args: Vec<std::ffi::OsString> = vec![
        image.into_os_string(),
        "stdout".into(),
        "-l".into(),
        langs.into(),
        "--psm".into(),
        "6".into(),
        "tsv".into(),
    ];
    let out = run_capture(
        engine,
        &args,
        timeout,
        "OCR_ENGINE_MISSING",
        "OCR_ENGINE_FAILED",
        "OCR_TIMEOUT",
    )?;
    Ok(parse_tsv(&String::from_utf8_lossy(&out)))
}

fn resolve_tool(name: &str) -> PathBuf {
    for dir in ["/usr/bin", "/usr/local/bin", "/opt/homebrew/bin"] {
        let cand = Path::new(dir).join(name);
        if cand.exists() {
            return cand;
        }
    }
    PathBuf::from(name)
}

/// Image ya PDF scan: PDF ho toh pdftoppm se private temp dir
/// mein render (page cap), har page OCR, lines jodo.
/// Returns (lines, pages, ocr_ms).
pub fn scan_input(input: &Path, langs: &str) -> Result<(Vec<OcrLine>, usize, f64), String> {
    validate_langs(langs)?;
    let ext = input
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let engine = resolve_engine();
    let t = Instant::now();
    if ext != "pdf" {
        let lines = run_ocr_image(&engine, input, langs, OCR_TIMEOUT)?;
        return Ok((lines, 1, t.elapsed().as_secs_f64() * 1000.0));
    }
    // PDF raasta: poppler (pdftotext wala hi parivaar) se render.
    let pdf = check_input(input, &["pdf"])?;
    let info = run_capture(
        &resolve_tool("pdfinfo"),
        &[pdf.clone().into_os_string()],
        Duration::from_secs(10),
        "OCR_PDF_RENDERER_MISSING",
        "OCR_PDF_UNREADABLE",
        "OCR_TIMEOUT",
    )?;
    let info_text = String::from_utf8_lossy(&info);
    let pages: usize = info_text
        .lines()
        .find_map(|l| l.strip_prefix("Pages:"))
        .and_then(|v| v.trim().parse().ok())
        .ok_or_else(|| "OCR_PDF_UNREADABLE".to_string())?;
    if pages == 0 {
        return Err("OCR_PDF_UNREADABLE".to_string());
    }
    if pages > MAX_PDF_PAGES {
        return Err("OCR_TOO_MANY_PAGES".to_string());
    }
    // Private temp dir (0700), drop par saaf — rendered page
    // images sensitive ho sakti hain, disk par nahi rukengi.
    let tmp = tempfile::Builder::new()
        .prefix("nexus-ocr-")
        .tempdir()
        .map_err(|_| "OCR_TEMP_FAILED".to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o700));
    }
    let prefix = tmp.path().join("page");
    run_capture(
        &resolve_tool("pdftoppm"),
        &[
            "-png".into(),
            "-r".into(),
            "300".into(),
            "-f".into(),
            "1".into(),
            "-l".into(),
            pages.to_string().into(),
            pdf.into_os_string(),
            prefix.clone().into_os_string(),
        ],
        Duration::from_secs(60),
        "OCR_PDF_RENDERER_MISSING",
        "OCR_PDF_UNREADABLE",
        "OCR_TIMEOUT",
    )?;
    let mut page_files: Vec<PathBuf> = std::fs::read_dir(tmp.path())
        .map_err(|_| "OCR_PDF_UNREADABLE".to_string())?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("png"))
        .collect();
    page_files.sort();
    if page_files.is_empty() || page_files.len() > MAX_PDF_PAGES {
        return Err("OCR_PDF_UNREADABLE".to_string());
    }
    let mut all_lines = Vec::new();
    for page in &page_files {
        let lines = run_ocr_image(&engine, page, langs, OCR_TIMEOUT)?;
        all_lines.extend(lines);
    }
    let page_count = page_files.len();
    drop(tmp);
    Ok((all_lines, page_count, t.elapsed().as_secs_f64() * 1000.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tsv(rows: &[(&str, f32, u32)]) -> String {
        // (word, conf, line_num) — block 1 par 1
        let mut s = String::from(
            "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n",
        );
        s.push_str("1\t1\t0\t0\t0\t0\t0\t0\t1000\t1400\t-1\t\n");
        for (i, (w, conf, line)) in rows.iter().enumerate() {
            s.push_str(&format!(
                "5\t1\t1\t1\t{line}\t{}\t10\t10\t50\t20\t{conf}\t{w}\n",
                i + 1
            ));
        }
        s
    }

    fn line(text: &str, conf: f32) -> OcrLine {
        OcrLine {
            text: text.to_string(),
            mean_conf: conf,
            min_conf: conf,
            words: text
                .split_whitespace()
                .map(|w| (w.to_string(), conf))
                .collect(),
        }
    }

    fn line_words(words: &[(&str, f32)]) -> OcrLine {
        let confs: Vec<f32> = words.iter().map(|(_, c)| *c).collect();
        OcrLine {
            text: words.iter().map(|(w, _)| *w).collect::<Vec<_>>().join(" "),
            mean_conf: confs.iter().sum::<f32>() / confs.len() as f32,
            min_conf: confs.iter().cloned().fold(f32::INFINITY, f32::min),
            words: words.iter().map(|(w, c)| (w.to_string(), *c)).collect(),
        }
    }

    #[test]
    fn parse_tsv_groups_words_into_lines_with_confidence() {
        let lines = parse_tsv(&tsv(&[
            ("Company", 96.0, 1),
            ("Name:", 92.0, 1),
            ("GSTIN:", 88.0, 2),
        ]));
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "Company Name:");
        assert!((lines[0].mean_conf - 94.0).abs() < 0.01);
        assert_eq!(lines[0].min_conf, 92.0);
        assert_eq!(lines[1].text, "GSTIN:");
    }

    #[test]
    fn lines_to_fields_english_sensitive_gets_secret_ref() {
        let lines = vec![
            line("TENDER APPLICATION FORM", 95.0),
            line("Company Name: ____________________", 94.0),
            line("GSTIN: ____________________", 93.0),
            line("PAN: ____________", 92.0),
            line("Bank Account Number: ________________", 91.0),
            line("Declaration: We agree to the terms.", 90.0),
        ];
        let (fields, _dropped) = lines_to_fields(&lines).unwrap();
        let keys: Vec<&str> = fields.iter().map(|f| f.field.key.as_str()).collect();
        assert_eq!(
            keys,
            vec!["companyName", "gstin", "pan", "bankAccountNumber"]
        );
        assert_eq!(fields[1].field.secret_ref.as_deref(), Some("company-gstin"));
        assert_eq!(fields[2].field.secret_ref.as_deref(), Some("company-pan"));
        assert_eq!(
            fields[3].field.secret_ref.as_deref(),
            Some("company-bank-account-number")
        );
        assert_eq!(fields[0].field.value.as_deref(), Some(""));
        assert!(fields[0].confidence > 90.0);
    }

    #[test]
    fn lines_to_fields_no_colon_underscore_and_ocr_blank_variants() {
        // OCR blank line ko kabhi underscores, kabhi dash/em-dash
        // padhta hai; colon kabhi gayab bhi hota hai.
        let lines = vec![
            line("Company Name ____________________", 90.0),
            line("Email: ————————————", 88.0),
            line("Phone Number: ....................", 89.0),
        ];
        let (fields, _dropped) = lines_to_fields(&lines).unwrap();
        let keys: Vec<&str> = fields.iter().map(|f| f.field.key.as_str()).collect();
        assert_eq!(keys, vec!["companyName", "email", "phoneNumber"]);
    }

    #[test]
    fn filled_value_line_is_not_a_field() {
        // Bhare form ki scan: printed sensitive value skeleton
        // mein capture nahi honi chahiye.
        let lines = vec![
            line("GSTIN: 27AAECA1234F1Z5", 95.0),
            line("Company Name: Acme Infra Pvt Ltd", 94.0),
        ];
        let (fields, _dropped) = lines_to_fields(&lines).unwrap();
        assert!(fields.is_empty(), "bhari value field bani: {fields:?}");
    }

    #[test]
    fn very_low_confidence_label_refuses_scan() {
        let lines = vec![line("Company Name: ____________________", 25.0)];
        assert_eq!(lines_to_fields(&lines).unwrap_err(), "OCR_LOW_CONFIDENCE");
    }

    #[test]
    fn low_confidence_candidate_dropped_and_reported_not_fatal() {
        // Ek junk line (stamp ka tukda) poora scan nahi girayegi,
        // lekin chup-chaap gayab bhi nahi hogi — dropped mein aayegi.
        let lines = vec![
            line("Company Name: ____________________", 95.0),
            line("OUOUOUUUD: ____________________", 22.0),
            line("GSTIN: ____________________", 93.0),
        ];
        let (fields, dropped) = lines_to_fields(&lines).unwrap();
        assert_eq!(fields.len(), 2);
        assert_eq!(dropped, vec!["ouououuud".to_string()]);
    }

    #[test]
    fn blank_line_artifacts_ignored_by_word_confidence() {
        // Asli noisy scan: colon ke baad line ke tukde low-conf
        // tokens bante hain. Woh bhari value nahi hain.
        let lines = vec![line_words(&[
            ("6.", 96.0),
            ("GSTIN:", 94.0),
            ("Py", 31.0),
            ("|", 57.0),
            ("Oren", 28.0),
        ])];
        let (fields, _) = lines_to_fields(&lines).unwrap();
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].field.key, "gstin");
        assert!(fields[0].confidence > 90.0);
    }

    #[test]
    fn colon_artifact_before_label_does_not_kill_line() {
        let lines = vec![
            line_words(&[(":", 23.0), ("4,", 94.0), ("Email:", 93.0), ("|", 71.0)]),
            line_words(&[
                ("£1:", 40.0),
                ("Experience", 95.0),
                ("(Years):", 94.0),
                ("|", 60.0),
            ]),
        ];
        let (fields, _) = lines_to_fields(&lines).unwrap();
        let keys: Vec<&str> = fields.iter().map(|f| f.field.key.as_str()).collect();
        assert_eq!(keys, vec!["email", "experienceYears"]);
    }

    #[test]
    fn long_low_confidence_value_token_is_filled_not_field() {
        // Bhara GSTIN conf 42 par padha gaya tha — lamba token
        // value hai, blank artifact nahi.
        let lines = vec![line_words(&[("GSTIN:", 91.0), ("27AAECA1234F12Z5", 42.0)])];
        let (fields, _) = lines_to_fields(&lines).unwrap();
        assert!(fields.is_empty());
    }

    #[test]
    fn semicolon_label_separator_accepted() {
        // Hindi scan mein "पता;" aaya tha — colon ka OCR bhai.
        let lines = vec![line("पता; ____________________", 90.0)];
        let (fields, _) = lines_to_fields(&lines).unwrap();
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].field.key, "address");
    }

    #[test]
    fn garbage_overall_confidence_refused() {
        // Galat language (Hindi form, eng OCR) jaisi haalat:
        // fields bane par sab dhundhle — refuse, flag par nahi chhodo.
        let lines = vec![
            line("utChtAta: ____________________", 55.0),
            line("cater: ____________________", 52.0),
            line("atetsa: ____________________", 58.0),
        ];
        assert_eq!(lines_to_fields(&lines).unwrap_err(), "OCR_LOW_CONFIDENCE");
    }

    #[test]
    fn hindi_labels_map_to_canonical_keys() {
        let lines = vec![
            line("कंपनी का नाम: ____________________", 85.0),
            line("पैन: ____________", 84.0),
            line("जीएसटीआईएन: ____________________", 83.0),
            line("पता: ____________________", 86.0),
        ];
        let (fields, _dropped) = lines_to_fields(&lines).unwrap();
        let keys: Vec<&str> = fields.iter().map(|f| f.field.key.as_str()).collect();
        assert_eq!(keys, vec!["companyName", "pan", "gstin", "address"]);
        assert_eq!(fields[1].field.secret_ref.as_deref(), Some("company-pan"));
        assert_eq!(fields[2].field.secret_ref.as_deref(), Some("company-gstin"));
    }

    #[test]
    fn validate_langs_rejects_injection() {
        assert!(validate_langs("eng").is_ok());
        assert!(validate_langs("eng+hin").is_ok());
        for bad in [
            "",
            "-l",
            "eng;rm -rf",
            "eng hin",
            "EN",
            "english",
            "eng+",
            "../eng",
        ] {
            assert_eq!(
                validate_langs(bad).unwrap_err(),
                "OCR_LANG_INVALID",
                "bad lang accept hua: {bad}"
            );
        }
    }

    fn fake_engine(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join("fake-tesseract");
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[test]
    fn run_ocr_image_argv_only_no_shell_injection() {
        let d = tempfile::tempdir().unwrap();
        let engine = fake_engine(
            d.path(),
            "printf 'level\\tpage_num\\tblock_num\\tpar_num\\tline_num\\tword_num\\tleft\\ttop\\twidth\\theight\\tconf\\ttext\\n5\\t1\\t1\\t1\\t1\\t1\\t0\\t0\\t10\\t10\\t95\\tGSTIN:'",
        );
        // Khatarnak naam wali image: shell hota toh pwned banta.
        let img = d.path().join("x;touch pwned.png");
        std::fs::write(&img, b"not-really-png").unwrap();
        let lines = run_ocr_image(&engine, &img, "eng", Duration::from_secs(5)).unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "GSTIN:");
        assert!(!d.path().join("pwned").exists(), "shell injection hua!");
    }

    #[test]
    fn run_ocr_image_missing_engine_fails_closed() {
        let d = tempfile::tempdir().unwrap();
        let img = d.path().join("form.png");
        std::fs::write(&img, b"x").unwrap();
        assert_eq!(
            run_ocr_image(
                Path::new("/nonexistent/tesseract-xyz"),
                &img,
                "eng",
                Duration::from_secs(5)
            )
            .unwrap_err(),
            "OCR_ENGINE_MISSING"
        );
    }

    #[test]
    fn run_ocr_image_timeout_kills_engine() {
        let d = tempfile::tempdir().unwrap();
        let engine = fake_engine(d.path(), "sleep 10");
        let img = d.path().join("form.png");
        std::fs::write(&img, b"x").unwrap();
        let t = std::time::Instant::now();
        assert_eq!(
            run_ocr_image(&engine, &img, "eng", Duration::from_millis(300)).unwrap_err(),
            "OCR_TIMEOUT"
        );
        assert!(
            t.elapsed() < Duration::from_secs(3),
            "timeout par kill nahi hua"
        );
    }

    #[test]
    fn run_ocr_image_rejects_oversize_and_unsupported() {
        let d = tempfile::tempdir().unwrap();
        let engine = fake_engine(d.path(), "exit 0");
        let big = d.path().join("big.png");
        let f = std::fs::File::create(&big).unwrap();
        f.set_len(MAX_INPUT_BYTES + 1).unwrap();
        drop(f);
        assert_eq!(
            run_ocr_image(&engine, &big, "eng", Duration::from_secs(5)).unwrap_err(),
            "OCR_INPUT_TOO_LARGE"
        );
        let exe = d.path().join("form.exe");
        std::fs::write(&exe, b"x").unwrap();
        assert_eq!(
            run_ocr_image(&engine, &exe, "eng", Duration::from_secs(5)).unwrap_err(),
            "OCR_INPUT_UNSUPPORTED"
        );
        let missing = d.path().join("nope.png");
        assert_eq!(
            run_ocr_image(&engine, &missing, "eng", Duration::from_secs(5)).unwrap_err(),
            "OCR_INPUT_UNREADABLE"
        );
    }

    #[test]
    fn run_ocr_image_engine_failure_is_clear_error() {
        let d = tempfile::tempdir().unwrap();
        let engine = fake_engine(d.path(), "echo garbage >&2; exit 3");
        let img = d.path().join("form.png");
        std::fs::write(&img, b"x").unwrap();
        assert_eq!(
            run_ocr_image(&engine, &img, "eng", Duration::from_secs(5)).unwrap_err(),
            "OCR_ENGINE_FAILED"
        );
    }
}
