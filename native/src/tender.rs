//! TENDER-01: tender/form filling — scanned form ka Word roop,
//! company details lightning speed mein, secured way mein.
//!
//! Model sirf public values aur `secretRef` naam deta hai. GST/PAN
//! jaise sensitive fields ka plain value spec mein aana hi refuse
//! hai — value secret-blind vault se, purpose-bound ("tender-form"),
//! seedha bhari file mein jaati hai. Receipt mein sirf field keys,
//! secret lengths, bytes aur SHA-256 — value kabhi nahi. Output
//! file 0600, kyunki bhara form khud sensitive hai.
//!
//! Scanned form: text layer wale PDF/scan se `pdftotext` jaisa text
//! mile toh `scan-text` label lines ko field skeleton mein badalta
//! hai. Asli image scan (text layer nahi) ke liye OCR engine
//! chahiye — woh is binary mein nahi hai, imaandaari se docs mein.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// Vault purpose binding: tender secrets isi naam se bandhe hote
/// hain, kisi website host se nahi. Galat purpose = refuse.
pub const TENDER_PURPOSE: &str = "tender-form";

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TenderField {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_ref: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TenderSpec {
    pub title: String,
    #[serde(default)]
    pub tender_ref: String,
    pub fields: Vec<TenderField>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TenderReceipt {
    pub ok: bool,
    pub fields_filled: usize,
    pub secret_fields: Vec<String>,
    pub secret_lengths: Vec<usize>,
    pub bytes: usize,
    pub sha256: String,
}

/// Sensitive key pehchan: in fields ka plain value kabhi accept
/// nahi hoga, sirf secretRef chalega. Token-based hai — camelCase
/// tod kar exact token match, taaki "companyName" mein chhupa
/// "pan" galti se sensitive na ban jaye.
pub fn is_sensitive_key(key: &str) -> bool {
    const SENSITIVE: &[&str] = &[
        "gst", "gstin", "pan", "aadhaar", "aadhar", "account", "ifsc", "bank", "password",
        "secret", "token", "cin", "tan", "udyam", "msme",
    ];
    let mut tokens: Vec<String> = Vec::new();
    let mut cur = String::new();
    for c in key.chars() {
        if c.is_ascii_uppercase() && !cur.is_empty() {
            tokens.push(std::mem::take(&mut cur));
        }
        if c.is_ascii_alphanumeric() {
            cur.push(c.to_ascii_lowercase());
        } else if !cur.is_empty() {
            tokens.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens.iter().any(|t| SENSITIVE.contains(&t.as_str()))
}

fn sha256_hex(raw: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, raw)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Spec validate + secrets resolve + bhara docx banao. Receipt
/// mein value kabhi nahi aati. Fail-closed har kadam par: galat
/// spec par file banti hi nahi, aadha bhara form kabhi nahi.
pub fn fill_tender(
    spec: &TenderSpec,
    secrets_dir: &Path,
) -> Result<(Vec<u8>, TenderReceipt), String> {
    if spec.title.trim().is_empty() || spec.fields.is_empty() || spec.fields.len() > 200 {
        return Err("TENDER_SPEC_INVALID".to_string());
    }
    let mut seen = std::collections::HashSet::new();
    let mut rows: Vec<Vec<String>> = vec![vec!["Field".into(), "Details".into()]];
    let mut secret_fields = Vec::new();
    let mut secret_lengths = Vec::new();
    for f in &spec.fields {
        if f.key.trim().is_empty() || f.label.trim().is_empty() {
            return Err("TENDER_SPEC_INVALID".to_string());
        }
        if !seen.insert(f.key.clone()) {
            return Err("TENDER_FIELD_DUPLICATE".to_string());
        }
        let value = match (&f.value, &f.secret_ref) {
            (Some(_), Some(_)) => return Err("TENDER_FIELD_AMBIGUOUS".to_string()),
            (None, None) => return Err("TENDER_FIELD_EMPTY".to_string()),
            (Some(v), None) => {
                if is_sensitive_key(&f.key) {
                    // Sensitive value spec/argv/transcript mein aana
                    // hi galat hai — vault se secretRef lao.
                    return Err("TENDER_SECRET_PLAIN_REFUSED".to_string());
                }
                if v.trim().is_empty() {
                    return Err("TENDER_FIELD_EMPTY".to_string());
                }
                v.clone()
            }
            (None, Some(id)) => {
                let resolved = crate::secret::get_for_fill(secrets_dir, id, TENDER_PURPOSE)
                    .inspect_err(|code| {
                        crate::secret::audit(secrets_dir, id, TENDER_PURPOSE, code);
                    })?;
                crate::secret::audit(secrets_dir, id, TENDER_PURPOSE, "filled");
                secret_fields.push(f.key.clone());
                secret_lengths.push(resolved.chars().count());
                resolved
            }
        };
        rows.push(vec![f.label.clone(), value]);
    }
    let mut paragraphs = Vec::new();
    if !spec.tender_ref.trim().is_empty() {
        paragraphs.push(crate::docgen::Para {
            text: format!("Tender Ref: {}", spec.tender_ref.trim()),
            style: "body".into(),
        });
    }
    paragraphs.push(crate::docgen::Para {
        text: "Declaration: The details furnished above are true and correct.".into(),
        style: "body".into(),
    });
    let doc = crate::docgen::DocSpec {
        title: spec.title.clone(),
        paragraphs,
        table: rows,
    };
    let bytes = crate::docgen::gen_docx(&doc);
    let receipt = TenderReceipt {
        ok: true,
        fields_filled: spec.fields.len(),
        secret_fields,
        secret_lengths,
        bytes: bytes.len(),
        sha256: sha256_hex(&bytes),
    };
    Ok((bytes, receipt))
}

/// Bhari file 0600 par likho; symlink target refuse. Bhara form
/// khud sensitive hai, isliye duniya-bhar ke liye readable kabhi
/// nahi.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    if let Ok(md) = std::fs::symlink_metadata(path) {
        if md.file_type().is_symlink() {
            return Err("TENDER_OUTPUT_SYMLINK".to_string());
        }
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(path)
        .map_err(|_| "TENDER_OUTPUT_WRITE_FAILED".to_string())?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))
        .map_err(|_| "TENDER_OUTPUT_WRITE_FAILED".to_string())?;
    file.write_all(bytes)
        .map_err(|_| "TENDER_OUTPUT_WRITE_FAILED".to_string())?;
    file.sync_all()
        .map_err(|_| "TENDER_OUTPUT_WRITE_FAILED".to_string())?;
    Ok(())
}

pub(crate) fn label_to_key(label: &str) -> String {
    let mut key = String::new();
    for (i, word) in label
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .enumerate()
    {
        let lower = word.to_ascii_lowercase();
        if i == 0 {
            key.push_str(&lower);
        } else {
            let mut chars = lower.chars();
            if let Some(first) = chars.next() {
                key.extend(first.to_uppercase());
                key.push_str(chars.as_str());
            }
        }
    }
    key
}

/// Text-layer form text se field skeleton: "Label: ____" wali
/// lines. Sensitive label par secretRef placeholder, baaki par
/// khaali value — bharna model/human ka kaam, structure hamara.
/// Bina underscore/dots wali line field nahi maani jaati (heading
/// aur declaration bahar rahein).
pub fn parse_form_text(text: &str) -> Vec<TenderField> {
    let mut fields = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for line in text.lines() {
        let line = line.trim();
        let Some((label, rest)) = line.split_once(':') else {
            continue;
        };
        let label = label.trim();
        let rest = rest.trim();
        let is_blank = rest.len() >= 3
            && rest
                .chars()
                .all(|c| c == '_' || c == '.' || c == '-' || c == ' ');
        if label.is_empty() || label.len() > 80 || !is_blank {
            continue;
        }
        let key = label_to_key(label);
        if key.is_empty() || !seen.insert(key.clone()) {
            continue;
        }
        if is_sensitive_key(&key) {
            fields.push(TenderField {
                secret_ref: Some(format!("company-{key}")),
                key,
                label: label.to_string(),
                value: None,
            });
        } else {
            fields.push(TenderField {
                key,
                label: label.to_string(),
                value: Some(String::new()),
                secret_ref: None,
            });
        }
    }
    fields
}

fn demo_spec() -> TenderSpec {
    let field =
        |key: &str, label: &str, value: Option<&str>, secret_ref: Option<&str>| TenderField {
            key: key.into(),
            label: label.into(),
            value: value.map(|v| v.to_string()),
            secret_ref: secret_ref.map(|v| v.to_string()),
        };
    TenderSpec {
        title: "Tender Application Form".into(),
        tender_ref: "NIT-2026-001".into(),
        fields: vec![
            field(
                "companyName",
                "Company Name",
                Some("Acme Infra Pvt Ltd"),
                None,
            ),
            field(
                "address",
                "Registered Address",
                Some("Plot 42, MIDC, Pune 411019"),
                None,
            ),
            field("contactPerson", "Contact Person", Some("Demo Person"), None),
            field("email", "Email", Some("tender@acme.example"), None),
            field("phone", "Phone", Some("+91-9000000000"), None),
            field("gstin", "GSTIN", None, Some("company-gstin")),
            field("pan", "PAN", None, Some("company-pan")),
            field(
                "bankAccount",
                "Bank Account Number",
                None,
                Some("company-bank-account"),
            ),
            field("ifsc", "IFSC", None, Some("company-ifsc")),
            field("turnover", "Annual Turnover (INR)", Some("50000000"), None),
            field("experienceYears", "Experience (Years)", Some("12"), None),
            field("bidAmount", "Bid Amount (INR)", Some("4750000"), None),
        ],
    }
}

pub fn run_tender_mode(args: &[String]) -> std::process::ExitCode {
    let cmd = args.first().map(|s| s.as_str()).unwrap_or("");
    let fail = |code: &str| {
        println!(
            "{}",
            serde_json::json!({"ok": false, "op": "tender", "error": {"code": code}})
        );
        std::process::ExitCode::from(2)
    };
    match cmd {
        "fill" => {
            let (Some(input), Some(output)) = (args.get(1), args.get(2)) else {
                eprintln!("usage: nexus tender fill <input.json> <output.docx>");
                return std::process::ExitCode::from(2);
            };
            let raw = match std::fs::read_to_string(input) {
                Ok(r) => r,
                Err(_) => return fail("TENDER_INPUT_UNREADABLE"),
            };
            let spec: TenderSpec = match serde_json::from_str(&raw) {
                Ok(s) => s,
                Err(_) => return fail("TENDER_SPEC_INVALID"),
            };
            let t = std::time::Instant::now();
            let (bytes, receipt) = match fill_tender(&spec, &crate::secret::secrets_dir()) {
                Ok(v) => v,
                Err(code) => return fail(&code),
            };
            if let Err(code) = write_private(Path::new(output), &bytes) {
                return fail(&code);
            }
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            println!(
                "{}",
                serde_json::json!({
                    "ok": true, "op": "tender", "output": output,
                    "fieldsFilled": receipt.fields_filled,
                    "secretFields": receipt.secret_fields,
                    "secretLengths": receipt.secret_lengths,
                    "bytes": receipt.bytes, "sha256": receipt.sha256,
                    "fillMs": ms,
                })
            );
            std::process::ExitCode::SUCCESS
        }
        "scan-text" => {
            let (Some(input), Some(output)) = (args.get(1), args.get(2)) else {
                eprintln!("usage: nexus tender scan-text <form.txt> <output.json>");
                return std::process::ExitCode::from(2);
            };
            let raw = match std::fs::read_to_string(input) {
                Ok(r) => r,
                Err(_) => return fail("TENDER_INPUT_UNREADABLE"),
            };
            let fields = parse_form_text(&raw);
            let skeleton = serde_json::json!({
                "title": "Tender Application Form",
                "tenderRef": "",
                "fields": fields,
            });
            match std::fs::write(output, serde_json::to_string_pretty(&skeleton).unwrap()) {
                Ok(()) => {
                    println!(
                        "{}",
                        serde_json::json!({"ok": true, "op": "tender", "output": output, "fields": fields.len()})
                    );
                    std::process::ExitCode::SUCCESS
                }
                Err(_) => fail("TENDER_OUTPUT_WRITE_FAILED"),
            }
        }
        "scan-image" => {
            // OCR-01: asli image scan / scanned PDF -> wahi field
            // skeleton jo scan-text banata hai, local OCR se.
            // Image machine se bahar kabhi nahi. --docx ho toh
            // OCR lines ka seedha Word bhi (0600).
            let mut positional: Vec<&str> = Vec::new();
            let mut langs: Option<String> = None;
            let mut docx_out: Option<String> = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--lang" => {
                        langs = args.get(i + 1).cloned();
                        i += 2;
                    }
                    "--docx" => {
                        docx_out = args.get(i + 1).cloned();
                        i += 2;
                    }
                    other if other.starts_with("--") => {
                        eprintln!(
                            "usage: nexus tender scan-image <form.png|jpg|pdf> <skeleton.json> [--lang eng+hin] [--docx out.docx]"
                        );
                        return std::process::ExitCode::from(2);
                    }
                    other => {
                        positional.push(other);
                        i += 1;
                    }
                }
            }
            let (Some(input), Some(output)) = (positional.first(), positional.get(1)) else {
                eprintln!(
                    "usage: nexus tender scan-image <form.png|jpg|pdf> <skeleton.json> [--lang eng+hin] [--docx out.docx]"
                );
                return std::process::ExitCode::from(2);
            };
            let langs = langs.unwrap_or_else(crate::ocr::default_langs);
            let (lines, pages, ocr_ms) = match crate::ocr::scan_input(Path::new(input), &langs) {
                Ok(v) => v,
                Err(code) => return fail(&code),
            };
            let (scanned, dropped) = match crate::ocr::lines_to_fields(&lines) {
                Ok(v) => v,
                Err(code) => return fail(&code),
            };
            if scanned.is_empty() && docx_out.is_none() {
                // Koi field nahi mila: jhootha khaali skeleton
                // nahi, saaf error. (--docx ho toh text Word
                // phir bhi kaam ka hai, warning ke saath.)
                return fail("OCR_NO_FIELDS");
            }
            let field_json: Vec<serde_json::Value> = scanned
                .iter()
                .map(|sf| {
                    let mut v = serde_json::to_value(&sf.field).unwrap();
                    v["ocrConfidence"] =
                        serde_json::json!(((sf.confidence as f64) * 10.0).round() / 10.0);
                    v["ocrMinConfidence"] =
                        serde_json::json!(((sf.min_confidence as f64) * 10.0).round() / 10.0);
                    v
                })
                .collect();
            let skeleton = serde_json::json!({
                "title": "Tender Application Form",
                "tenderRef": "",
                "fields": field_json,
            });
            if let Err(code) = write_private(
                Path::new(output),
                serde_json::to_string_pretty(&skeleton).unwrap().as_bytes(),
            ) {
                return fail(&code);
            }
            let mut docx_bytes = None;
            if let Some(docx_path) = &docx_out {
                let doc = crate::docgen::DocSpec {
                    title: "Scanned Document".into(),
                    paragraphs: lines
                        .iter()
                        .map(|l| crate::docgen::Para {
                            text: l.text.clone(),
                            style: "body".into(),
                        })
                        .collect(),
                    table: Vec::new(),
                };
                let bytes = crate::docgen::gen_docx(&doc);
                if let Err(code) = write_private(Path::new(docx_path), &bytes) {
                    return fail(&code);
                }
                docx_bytes = Some(bytes.len());
            }
            // Receipt: sirf keys/confidence/pages/samaye. OCR
            // text ya value kabhi nahi.
            let low: Vec<&str> = scanned
                .iter()
                .filter(|sf| sf.confidence < crate::ocr::FLAG_BELOW_CONF)
                .map(|sf| sf.field.key.as_str())
                .collect();
            let mean_conf = if scanned.is_empty() {
                0.0
            } else {
                scanned.iter().map(|sf| sf.confidence).sum::<f32>() / scanned.len() as f32
            };
            println!(
                "{}",
                serde_json::json!({
                    "ok": true, "op": "tender", "output": output,
                    "fields": scanned.len(),
                    "fieldKeys": scanned.iter().map(|sf| sf.field.key.as_str()).collect::<Vec<_>>(),
                    "lowConfidence": low,
                    "droppedLowConfidence": dropped,
                    "meanConfidence": ((mean_conf as f64) * 10.0).round() / 10.0,
                    "pages": pages, "ocrMs": ocr_ms, "langs": langs,
                    "docx": docx_out, "docxBytes": docx_bytes,
                    "warning": if scanned.is_empty() { Some("OCR_NO_FIELDS") } else { None },
                })
            );
            std::process::ExitCode::SUCCESS
        }
        "demo" => {
            // Nakli fixture: fake secrets vault mein (NEXUS_HOME ke
            // andar), bhara form + bench. Asli data kabhi nahi.
            let outdir = args.get(1).map(|s| s.as_str()).unwrap_or(".");
            let dir = crate::secret::secrets_dir();
            for (id, field, value) in [
                ("company-gstin", "gstin", "27AAECA1234F1Z5"),
                ("company-pan", "pan", "AAECA1234F"),
                ("company-bank-account", "bank-account", "50100234567890"),
                ("company-ifsc", "ifsc", "HDFC0001234"),
            ] {
                if let Err(code) = crate::secret::put_secret(&dir, id, TENDER_PURPOSE, field, value)
                {
                    return fail(&code);
                }
            }
            let spec = demo_spec();
            let n = 1000;
            let mut times = Vec::with_capacity(n);
            let mut last = None;
            for _ in 0..n {
                let t = std::time::Instant::now();
                match fill_tender(&spec, &dir) {
                    Ok(v) => {
                        times.push(t.elapsed().as_secs_f64() * 1000.0);
                        last = Some(v);
                    }
                    Err(code) => return fail(&code),
                }
            }
            times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let (bytes, receipt) = last.unwrap();
            let output = format!("{outdir}/tender-filled.docx");
            if let Err(code) = write_private(Path::new(&output), &bytes) {
                return fail(&code);
            }
            let pct =
                |p: f64| times[((times.len() as f64 * p / 100.0) as usize).min(times.len() - 1)];
            println!(
                "{}",
                serde_json::json!({
                    "ok": true, "op": "tender", "output": output,
                    "fieldsFilled": receipt.fields_filled,
                    "secretFields": receipt.secret_fields,
                    "secretLengths": receipt.secret_lengths,
                    "bytes": receipt.bytes, "sha256": receipt.sha256,
                    "benchN": n, "fillP50Ms": pct(50.0), "fillP99Ms": pct(99.0),
                })
            );
            std::process::ExitCode::SUCCESS
        }
        _ => {
            eprintln!("usage: nexus tender <fill <input.json> <output.docx>|scan-text <form.txt> <output.json>|scan-image <form.png|jpg|pdf> <skeleton.json> [--lang eng+hin] [--docx out.docx]|demo [outdir]>");
            std::process::ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> TenderSpec {
        TenderSpec {
            title: "Tender Application Form".into(),
            tender_ref: "NIT-2026-001".into(),
            fields: vec![
                TenderField {
                    key: "companyName".into(),
                    label: "Company Name".into(),
                    value: Some("Acme Infra Pvt Ltd".into()),
                    secret_ref: None,
                },
                TenderField {
                    key: "gstin".into(),
                    label: "GSTIN".into(),
                    value: None,
                    secret_ref: Some("company-gstin".into()),
                },
                TenderField {
                    key: "pan".into(),
                    label: "PAN".into(),
                    value: None,
                    secret_ref: Some("company-pan".into()),
                },
            ],
        }
    }

    fn vault() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        crate::secret::put_secret(
            d.path(),
            "company-gstin",
            TENDER_PURPOSE,
            "gstin",
            "27AAECA1234F1Z5",
        )
        .unwrap();
        crate::secret::put_secret(d.path(), "company-pan", TENDER_PURPOSE, "pan", "AAECA1234F")
            .unwrap();
        d
    }

    #[test]
    fn fill_puts_secret_in_docx_not_in_receipt() {
        let d = vault();
        let (bytes, receipt) = fill_tender(&spec(), d.path()).unwrap();
        let raw = String::from_utf8_lossy(&bytes);
        assert!(
            raw.contains("27AAECA1234F1Z5"),
            "GSTIN bhari file mein hona chahiye"
        );
        assert!(raw.contains("AAECA1234F"));
        assert!(raw.contains("Acme Infra Pvt Ltd"));
        let receipt_json = serde_json::to_string(&receipt).unwrap();
        assert!(
            !receipt_json.contains("27AAECA1234F1Z5"),
            "receipt mein secret leak"
        );
        assert!(!receipt_json.contains("AAECA1234F"));
        assert_eq!(receipt.fields_filled, 3);
        assert_eq!(receipt.secret_fields, vec!["gstin", "pan"]);
        assert_eq!(receipt.secret_lengths, vec![15, 10]);
        assert_eq!(receipt.bytes, bytes.len());
        assert_eq!(receipt.sha256.len(), 64);
    }

    #[test]
    fn plain_value_for_sensitive_key_refused() {
        let d = vault();
        let mut s = spec();
        s.fields[1].value = Some("27AAECA1234F1Z5".into());
        s.fields[1].secret_ref = None;
        assert_eq!(
            fill_tender(&s, d.path()).unwrap_err(),
            "TENDER_SECRET_PLAIN_REFUSED"
        );
    }

    #[test]
    fn both_value_and_ref_refused() {
        let d = vault();
        let mut s = spec();
        s.fields[0].secret_ref = Some("company-gstin".into());
        assert_eq!(
            fill_tender(&s, d.path()).unwrap_err(),
            "TENDER_FIELD_AMBIGUOUS"
        );
    }

    #[test]
    fn missing_value_refused() {
        let d = vault();
        let mut s = spec();
        s.fields[0].value = None;
        assert_eq!(fill_tender(&s, d.path()).unwrap_err(), "TENDER_FIELD_EMPTY");
    }

    #[test]
    fn duplicate_key_refused() {
        let d = vault();
        let mut s = spec();
        s.fields.push(s.fields[0].clone());
        assert_eq!(
            fill_tender(&s, d.path()).unwrap_err(),
            "TENDER_FIELD_DUPLICATE"
        );
    }

    #[test]
    fn unknown_secret_refused() {
        let d = vault();
        let mut s = spec();
        s.fields[1].secret_ref = Some("nope".into());
        assert_eq!(fill_tender(&s, d.path()).unwrap_err(), "SECRET_NOT_FOUND");
    }

    #[test]
    fn wrong_purpose_secret_refused() {
        let d = tempfile::tempdir().unwrap();
        crate::secret::put_secret(
            d.path(),
            "company-gstin",
            "bank.example.com",
            "gstin",
            "27AAECA1234F1Z5",
        )
        .unwrap();
        crate::secret::put_secret(d.path(), "company-pan", TENDER_PURPOSE, "pan", "AAECA1234F")
            .unwrap();
        assert_eq!(
            fill_tender(&spec(), d.path()).unwrap_err(),
            "SECRET_HOST_MISMATCH"
        );
    }

    #[test]
    fn deterministic_output() {
        let d = vault();
        let (a, ra) = fill_tender(&spec(), d.path()).unwrap();
        let (b, rb) = fill_tender(&spec(), d.path()).unwrap();
        assert_eq!(a, b);
        assert_eq!(ra.sha256, rb.sha256);
    }

    #[test]
    fn write_private_is_0600_and_refuses_symlink() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("filled.docx");
        write_private(&path, b"hello").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let link = d.path().join("link.docx");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert_eq!(
            write_private(&link, b"x").unwrap_err(),
            "TENDER_OUTPUT_SYMLINK"
        );
    }

    #[test]
    fn parse_form_text_extracts_fields() {
        let text = "TENDER APPLICATION FORM\nCompany Name: ____________________\nGSTIN: ____________________\nPAN: ____________\nAddress: ____________________\nDeclaration: We agree to terms.\n";
        let fields = parse_form_text(text);
        let keys: Vec<&str> = fields.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(keys, vec!["companyName", "gstin", "pan", "address"]);
        assert_eq!(fields[1].secret_ref.as_deref(), Some("company-gstin"));
        assert_eq!(fields[2].secret_ref.as_deref(), Some("company-pan"));
        assert_eq!(fields[0].value.as_deref(), Some(""));
        assert!(fields[0].secret_ref.is_none());
    }

    #[test]
    fn sensitive_key_detection() {
        assert!(is_sensitive_key("gstin"));
        assert!(is_sensitive_key("panNumber"));
        assert!(is_sensitive_key("bankAccount"));
        assert!(!is_sensitive_key("companyName"));
        assert!(!is_sensitive_key("address"));
    }
}
