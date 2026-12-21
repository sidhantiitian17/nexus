//! DESIGN-01: premium design proven workflow — design ke niyam
//! machine-readable, sadharan page ko design-as-code se premium,
//! UI change millisecond mein, voice command ka text-hissa deterministic.
//!
//! Sach: "premium look" ka ek hissa naapne layak hai (spacing scale,
//! type scale, WCAG contrast, hierarchy, line length) — wahi yahan
//! niyam ban kar enforce hota hai. Baaki hissa (brand, imagery, taste)
//! model/insaan ka hai; ye module use chhupata nahi.
//! Voice: bolne se text tak STT model ka kaam hai (Nexus ke bahar);
//! text aate hi parse+apply+render yahan millisecond se neeche hai.

use serde::{Deserialize, Serialize};

/// 8pt spacing scale ka base (industry practice: 4/8 grid).
pub const SPACING_BASE_PX: u32 = 8;
/// Type scale (px): har size yahi se, beech ka size nahi.
pub const TYPE_SCALE: [u32; 8] = [12, 14, 16, 20, 24, 32, 40, 56];
/// WCAG AA body text contrast 4.5:1 (x100).
pub const CONTRAST_MIN_BODY_X100: u32 = 450;
/// Body line length upper bound (characters) — padhne mein aasan.
pub const MAX_LINE_CH: u32 = 65;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesignRules {
    pub spacing_scale_px: u32,
    pub type_scale_px: Vec<u32>,
    pub contrast_min_body_x100: u32,
    pub contrast_min_large_x100: u32,
    pub max_line_ch: u32,
    pub body_line_height_x100: u32,
    pub heading_line_height_x100: u32,
    pub heading_weight: u32,
    pub body_weight: u32,
    pub radius_px: u32,
    pub workflow: Vec<String>,
}

pub fn design_rules() -> DesignRules {
    DesignRules {
        spacing_scale_px: SPACING_BASE_PX,
        type_scale_px: TYPE_SCALE.to_vec(),
        contrast_min_body_x100: CONTRAST_MIN_BODY_X100,
        contrast_min_large_x100: 300,
        max_line_ch: MAX_LINE_CH,
        body_line_height_x100: 150,
        heading_line_height_x100: 115,
        heading_weight: 700,
        body_weight: 400,
        radius_px: 12,
        workflow: vec![
            "1. hierarchy: ek hero, ek title, baaki body — size type-scale se".into(),
            "2. spacing: har margin/padding 8pt grid par snap".into(),
            "3. color: text/background contrast WCAG AA >= 4.5:1 enforce".into(),
            "4. typography: body 16px/1.5, line <= 65ch, heading weight 700".into(),
            "5. change: ek change = ek deterministic re-render, niyam dobara check".into(),
        ],
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Element {
    /// hero | title | subtitle | body | button | card | footer
    pub role: String,
    pub text: String,
    pub font_px: u32,
    pub font_weight: u32,
    pub color: String,
    pub background: String,
    pub margin_top: u32,
    pub padding: u32,
    pub line_height_x100: u32,
    pub max_width_ch: u32,
    pub radius_px: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub background: String,
    pub accent: String,
    pub elements: Vec<Element>,
}

/// Sadharan page: jaan-boojh kar bikhra hua (off-grid spacing, random
/// sizes, kamzor contrast) — premiumize ka before.
pub fn plain_page() -> Page {
    let el =
        |role: &str, text: &str, font_px: u32, color: &str, bg: &str, mt: u32, pad: u32| Element {
            role: role.into(),
            text: text.into(),
            font_px,
            font_weight: 400,
            color: color.into(),
            background: bg.into(),
            margin_top: mt,
            padding: pad,
            line_height_x100: 120,
            max_width_ch: 110,
            radius_px: 3,
        };
    Page {
        background: "#ffffff".into(),
        accent: "#888888".into(),
        elements: vec![
            el("hero", "Kirana Ledger", 37, "#999999", "#ffffff", 13, 5),
            el("subtitle", "Roz ka hisaab, bina jhanjhat", 19, "#aaaaaa", "#ffffff", 7, 3),
            el("body", "Udhaar, stock aur munafa ek jagah. Chhoti dukaan ke liye bana hai, bade software jaisa bhaari nahi.", 15, "#bbbbbb", "#ffffff", 11, 9),
            el("button", "Shuru karo", 15, "#ffffff", "#aaaaaa", 17, 6),
            el("card", "Aaj ki bikri: Rs 12,450", 17, "#999999", "#f5f5f5", 21, 13),
            el("footer", "Made in India", 13, "#cccccc", "#ffffff", 29, 4),
        ],
    }
}

fn parse_hex(hex: &str) -> (u32, u32, u32) {
    let h = hex.trim_start_matches('#');
    let v = u32::from_str_radix(h, 16).unwrap_or(0);
    ((v >> 16) & 0xff, (v >> 8) & 0xff, v & 0xff)
}

fn to_hex(r: u32, g: u32, b: u32) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn luminance(hex: &str) -> f64 {
    let (r, g, b) = parse_hex(hex);
    let f = |c: u32| {
        let c = c as f64 / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b)
}

/// WCAG contrast ratio x100 (black/white = 2100).
pub fn contrast_x100(a: &str, b: &str) -> u32 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (((hi + 0.05) / (lo + 0.05)) * 100.0).round() as u32
}

fn snap_spacing(v: u32) -> u32 {
    ((v + SPACING_BASE_PX / 2) / SPACING_BASE_PX) * SPACING_BASE_PX
}

fn snap_type(v: u32) -> u32 {
    *TYPE_SCALE
        .iter()
        .min_by_key(|s| s.abs_diff(v))
        .unwrap_or(&16)
}

/// Contrast AA tak le jao: text ko background se door (kaale ya safed
/// ki taraf, jo zyada contrast de) kadam-kadam badhao. Deterministic.
fn fix_contrast(color: &str, bg: &str) -> String {
    if contrast_x100(color, bg) >= CONTRAST_MIN_BODY_X100 {
        return color.to_string();
    }
    let darken = contrast_x100("#000000", bg) >= contrast_x100("#ffffff", bg);
    let (mut r, mut g, mut b) = parse_hex(color);
    for _ in 0..64 {
        if darken {
            r = r.saturating_sub(8);
            g = g.saturating_sub(8);
            b = b.saturating_sub(8);
        } else {
            r = (r + 8).min(255);
            g = (g + 8).min(255);
            b = (b + 8).min(255);
        }
        let candidate = to_hex(r, g, b);
        if contrast_x100(&candidate, bg) >= CONTRAST_MIN_BODY_X100 {
            return candidate;
        }
        if (darken && r == 0 && g == 0 && b == 0) || (!darken && r == 255 && g == 255 && b == 255) {
            return candidate;
        }
    }
    if darken {
        "#000000".into()
    } else {
        "#ffffff".into()
    }
}

/// Proven workflow apply: content kabhi nahi badalta, sirf design niyam.
pub fn premiumize(page: &Page) -> Page {
    let mut out = page.clone();
    for el in &mut out.elements {
        el.margin_top = snap_spacing(el.margin_top).max(8);
        el.padding = snap_spacing(el.padding);
        el.font_px = snap_type(el.font_px);
        match el.role.as_str() {
            "hero" | "title" => {
                el.font_weight = 700;
                el.line_height_x100 = 115;
            }
            "subtitle" => {
                el.font_weight = 500;
                el.line_height_x100 = 140;
            }
            "button" => {
                el.font_weight = 600;
                el.line_height_x100 = 100;
                el.padding = el.padding.max(16);
                el.radius_px = 12;
                el.background = out.accent.clone();
            }
            "card" => {
                el.line_height_x100 = 150;
                el.padding = el.padding.max(24);
                el.radius_px = 12;
            }
            _ => {
                el.font_weight = 400;
                el.line_height_x100 = 150;
            }
        }
        if el.role == "body" || el.role == "subtitle" {
            el.max_width_ch = MAX_LINE_CH;
        }
        el.color = fix_contrast(&el.color, &el.background);
    }
    out
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Metrics {
    pub spacing_on_scale_pct: u32,
    pub type_scale_pct: u32,
    pub contrast_pass_pct: u32,
    pub min_contrast_x100: u32,
    pub distinct_font_sizes: u32,
    /// 0-100: spacing 30 + type 25 + contrast 35 + hierarchy 10.
    pub score: u32,
}

pub fn metrics(page: &Page) -> Metrics {
    let n = page.elements.len().max(1) as u32;
    let spacing_ok = page
        .elements
        .iter()
        .filter(|e| e.margin_top % SPACING_BASE_PX == 0 && e.padding % SPACING_BASE_PX == 0)
        .count() as u32;
    let type_ok = page
        .elements
        .iter()
        .filter(|e| TYPE_SCALE.contains(&e.font_px))
        .count() as u32;
    let contrasts: Vec<u32> = page
        .elements
        .iter()
        .map(|e| contrast_x100(&e.color, &e.background))
        .collect();
    let contrast_ok = contrasts
        .iter()
        .filter(|c| **c >= CONTRAST_MIN_BODY_X100)
        .count() as u32;
    let mut sizes: Vec<u32> = page.elements.iter().map(|e| e.font_px).collect();
    sizes.sort_unstable();
    sizes.dedup();
    let hero_biggest = page
        .elements
        .iter()
        .max_by_key(|e| e.font_px)
        .map(|e| e.role == "hero" || e.role == "title")
        .unwrap_or(false);
    let spacing_pct = spacing_ok * 100 / n;
    let type_pct = type_ok * 100 / n;
    let contrast_pct = contrast_ok * 100 / n;
    Metrics {
        spacing_on_scale_pct: spacing_pct,
        type_scale_pct: type_pct,
        contrast_pass_pct: contrast_pct,
        min_contrast_x100: contrasts.into_iter().min().unwrap_or(0),
        distinct_font_sizes: sizes.len() as u32,
        score: spacing_pct * 30 / 100
            + type_pct * 25 / 100
            + contrast_pct * 35 / 100
            + if hero_biggest { 10 } else { 0 },
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Design-as-code render: deterministic HTML/CSS string.
pub fn render_html(page: &Page) -> String {
    let mut out = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><style>body{{background:{};font-family:Inter,system-ui,sans-serif;margin:0;padding:48px}}</style></head><body>",
        page.background
    );
    for el in &page.elements {
        out.push_str(&format!(
            "<div class=\"{}\" style=\"font-size:{}px;font-weight:{};color:{};background:{};margin-top:{}px;padding:{}px;line-height:{};max-width:{}ch;border-radius:{}px\">{}</div>",
            el.role,
            el.font_px,
            el.font_weight,
            el.color,
            el.background,
            el.margin_top,
            el.padding,
            el.line_height_x100 as f64 / 100.0,
            el.max_width_ch,
            el.radius_px,
            esc(&el.text)
        ));
    }
    out.push_str("</body></html>");
    out
}

#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    PageBackground(String),
    Accent(String),
    ScaleHeading { steps: i32 },
    ScaleSpacing { steps: i32 },
    SetText { role: String, text: String },
}

/// Ek change apply + niyam dobara enforce (premiumize) — change ke
/// baad bhi contrast/spacing tootta nahi.
pub fn apply_change(page: &Page, change: &Change) -> Page {
    let mut out = page.clone();
    match change {
        Change::PageBackground(hex) => {
            out.background = hex.clone();
            for el in &mut out.elements {
                if el.role != "button" && el.role != "card" {
                    el.background = hex.clone();
                }
            }
        }
        Change::Accent(hex) => {
            out.accent = hex.clone();
            for el in &mut out.elements {
                if el.role == "button" {
                    el.background = hex.clone();
                }
            }
        }
        Change::ScaleHeading { steps } => {
            for el in &mut out.elements {
                if el.role == "hero" || el.role == "title" {
                    let idx = TYPE_SCALE
                        .iter()
                        .position(|s| *s == el.font_px)
                        .unwrap_or(4) as i32;
                    let next = (idx + steps).clamp(0, TYPE_SCALE.len() as i32 - 1);
                    el.font_px = TYPE_SCALE[next as usize];
                }
            }
        }
        Change::ScaleSpacing { steps } => {
            for el in &mut out.elements {
                let delta = steps * SPACING_BASE_PX as i32;
                el.margin_top = (el.margin_top as i32 + delta).max(8) as u32;
            }
        }
        Change::SetText { role, text } => {
            for el in &mut out.elements {
                if &el.role == role {
                    el.text = text.clone();
                }
            }
        }
    }
    premiumize(&out)
}

const NAMED_COLORS: [(&str, &str); 10] = [
    ("indigo", "#4f46e5"),
    ("teal", "#0f766e"),
    ("rose", "#e11d48"),
    ("amber", "#d97706"),
    ("green", "#16a34a"),
    ("hara", "#16a34a"),
    ("blue", "#2563eb"),
    ("neela", "#2563eb"),
    ("black", "#111111"),
    ("white", "#ffffff"),
];

/// Voice command ka text-hissa: deterministic grammar (Hinglish+English).
/// Bolna->text STT model ka kaam hai; yahan se aage sab deterministic.
pub fn parse_voice_command(text: &str) -> Option<Change> {
    let t = text.to_lowercase();
    let color = NAMED_COLORS
        .iter()
        .find(|(name, _)| t.contains(name))
        .map(|(_, hex)| hex.to_string());
    if t.contains("background") {
        if let Some(hex) = color {
            return Some(Change::PageBackground(hex));
        }
    }
    if t.contains("button") || t.contains("accent") {
        if let Some(hex) = color {
            return Some(Change::Accent(hex));
        }
    }
    if (t.contains("heading") || t.contains("title"))
        && (t.contains("bada") || t.contains("bigger") || t.contains("big"))
    {
        return Some(Change::ScaleHeading { steps: 1 });
    }
    if (t.contains("heading") || t.contains("title"))
        && (t.contains("chhota") || t.contains("smaller") || t.contains("small"))
    {
        return Some(Change::ScaleHeading { steps: -1 });
    }
    if t.contains("spacing")
        && (t.contains("badhao") || t.contains("more") || t.contains("increase"))
    {
        return Some(Change::ScaleSpacing { steps: 1 });
    }
    if let Some(rest) = t.strip_prefix("title ") {
        if let Some(text) = rest.strip_suffix(" rakho") {
            if !text.trim().is_empty() {
                return Some(Change::SetText {
                    role: "hero".into(),
                    text: text.trim().to_string(),
                });
            }
        }
    }
    if t.contains("spacing") && (t.contains("kam") || t.contains("less") || t.contains("decrease"))
    {
        return Some(Change::ScaleSpacing { steps: -1 });
    }
    None
}

fn bench<F: FnMut()>(n: usize, mut f: F) -> (f64, f64) {
    let mut samples: Vec<f64> = Vec::with_capacity(n);
    for _ in 0..n {
        let start = std::time::Instant::now();
        f();
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    (samples[n / 2], samples[(n * 99 / 100).min(n - 1)])
}

pub fn run_design_mode(args: &[String]) -> std::process::ExitCode {
    // Bare `design` demo chalakar cwd mein file likh deta tha.
    // Ab usage, koi side-effect nahi; demo saaf naam se chalega.
    let Some(cmd) = args.first().map(|s| s.as_str()) else {
        eprintln!("usage: nexus design demo [outdir] | rules");
        return std::process::ExitCode::from(2);
    };
    match cmd {
        "rules" => {
            println!("{}", serde_json::to_string_pretty(&design_rules()).unwrap());
            std::process::ExitCode::SUCCESS
        }
        "demo" => {
            let out_dir = args.get(1).cloned().unwrap_or_else(|| ".".into());
            let plain = plain_page();
            let premium = premiumize(&plain);
            let _ = std::fs::create_dir_all(&out_dir);
            let _ = std::fs::write(format!("{out_dir}/design-before.html"), render_html(&plain));
            let _ = std::fs::write(
                format!("{out_dir}/design-after.html"),
                render_html(&premium),
            );
            let (render_p50, render_p99) = bench(1000, || {
                std::hint::black_box(render_html(&premiumize(&plain)));
            });
            let voice = "background indigo karo";
            let (voice_p50, voice_p99) = bench(1000, || {
                let change = parse_voice_command(voice).unwrap();
                std::hint::black_box(render_html(&apply_change(&premium, &change)));
            });
            let report = serde_json::json!({
                "ok": true,
                "before": metrics(&plain),
                "after": metrics(&premium),
                "premiumizeRenderMs": {"p50": render_p50, "p99": render_p99, "n": 1000},
                "voiceTextToRenderMs": {"p50": voice_p50, "p99": voice_p99, "n": 1000, "command": voice},
                "note": "STT (bolna->text) model ka kaam hai, is number mein nahi hai",
            });
            println!("{}", serde_json::to_string_pretty(&report).unwrap());
            std::process::ExitCode::SUCCESS
        }
        _ => {
            eprintln!("usage: nexus design demo [outdir] | rules");
            std::process::ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn design_bare_is_usage_error_not_demo() {
        // Bare `design` demo chalakar cwd mein file likh deta tha.
        assert_eq!(run_design_mode(&[]), std::process::ExitCode::from(2));
    }

    #[test]
    fn contrast_black_on_white_is_21() {
        assert_eq!(contrast_x100("#000000", "#ffffff"), 2100);
        assert_eq!(contrast_x100("#ffffff", "#ffffff"), 100);
    }

    #[test]
    fn premiumize_snaps_spacing_and_type_to_scale() {
        let page = plain_page();
        let premium = premiumize(&page);
        for el in &premium.elements {
            assert_eq!(el.margin_top % 8, 0, "{} margin", el.role);
            assert_eq!(el.padding % 8, 0, "{} padding", el.role);
            assert!(
                TYPE_SCALE.contains(&el.font_px),
                "{} font {}",
                el.role,
                el.font_px
            );
        }
    }

    #[test]
    fn premiumize_fixes_contrast_to_wcag_aa() {
        let premium = premiumize(&plain_page());
        let m = metrics(&premium);
        assert_eq!(m.contrast_pass_pct, 100);
        assert!(m.min_contrast_x100 >= 450, "min {}", m.min_contrast_x100);
    }

    #[test]
    fn premium_score_beats_plain() {
        let plain = metrics(&plain_page());
        let premium = metrics(&premiumize(&plain_page()));
        assert!(
            premium.score > plain.score,
            "{} vs {}",
            premium.score,
            plain.score
        );
        assert_eq!(premium.spacing_on_scale_pct, 100);
        assert_eq!(premium.type_scale_pct, 100);
    }

    #[test]
    fn premiumize_is_deterministic_and_idempotent() {
        let once = premiumize(&plain_page());
        let twice = premiumize(&once);
        assert_eq!(once, twice);
        assert_eq!(render_html(&once), render_html(&premiumize(&plain_page())));
    }

    #[test]
    fn content_is_never_changed_by_premiumize() {
        let page = plain_page();
        let premium = premiumize(&page);
        let before: Vec<&str> = page.elements.iter().map(|e| e.text.as_str()).collect();
        let after: Vec<&str> = premium.elements.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(before, after);
    }

    #[test]
    fn voice_commands_parse_hinglish_and_english() {
        assert!(matches!(
            parse_voice_command("background indigo karo"),
            Some(Change::PageBackground(_))
        ));
        assert!(matches!(
            parse_voice_command("heading bada karo"),
            Some(Change::ScaleHeading { .. })
        ));
        assert!(matches!(
            parse_voice_command("spacing badhao"),
            Some(Change::ScaleSpacing { .. })
        ));
        assert!(matches!(
            parse_voice_command("make the button teal"),
            Some(Change::Accent(_))
        ));
        assert!(parse_voice_command("kuch bhi random bakwaas").is_none());
    }

    #[test]
    fn change_applies_and_rerenders() {
        let page = premiumize(&plain_page());
        let changed = apply_change(&page, &Change::Accent("#0f766e".into()));
        assert_ne!(render_html(&page), render_html(&changed));
        // Change ke baad bhi niyam tootte nahi: contrast phir bhi AA.
        assert_eq!(metrics(&changed).contrast_pass_pct, 100);
    }

    #[test]
    fn rules_are_machine_readable() {
        let rules = design_rules();
        let json = serde_json::to_string(&rules).unwrap();
        assert!(json.contains("spacingScalePx"));
        assert!(json.contains("contrastMinBodyX100"));
        assert!(rules.contrast_min_body_x100 >= 450);
    }
}
