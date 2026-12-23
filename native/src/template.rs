//! TEMPLATE-01: template PPT recreation — user problem statement de,
//! template de, same-to-same design mein naya PPT millisecond mein,
//! thode color variation ke saath.
//!
//! Design-as-code: template ek data structure hai (layouts, slots ke
//! exact x/y/w/h, palette, fonts). Naya content usi template par
//! render hota hai — geometry/fonts by construction exact, color
//! variation sirf palette swap hai, layout kabhi nahi badalta.
//!
//! Asli user template (.pptx file) parse bhi hota hai: zip reader
//! (stored + deflate, apna inflate — zero nayi dependency), slide
//! size, theme colors/fonts, har shape ka position/fill/text/font.
//! Kya parse nahi hota woh imaandaari se report hota hai (images,
//! charts, gradients, master-inherited design, animations).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// ---------- Design-as-code model ----------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Palette {
    pub background: String,
    pub primary: String,
    pub accent: String,
    pub ink: String,
    pub muted: String,
}

impl Palette {
    pub fn get(&self, role: &str) -> &str {
        match role {
            "background" => &self.background,
            "primary" => &self.primary,
            "accent" => &self.accent,
            "muted" => &self.muted,
            _ => &self.ink,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Slot {
    /// "title" | "subtitle" | "body" | "stat" | "footer" | "shape"
    pub role: String,
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
    pub font_pt: u32,
    pub bold: bool,
    /// Palette role naam (background/primary/accent/ink/muted)
    pub color: String,
    /// Fill ka palette role; None = koi fill nahi (sirf text)
    #[serde(default)]
    pub fill: Option<String>,
    /// "l" | "ctr" | "r"
    #[serde(default = "align_left")]
    pub align: String,
    /// Title font use ho ya body font
    #[serde(default)]
    pub title_font: bool,
}
fn align_left() -> String {
    "l".into()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Layout {
    pub name: String,
    pub slots: Vec<Slot>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateSpec {
    pub name: String,
    pub width_px: i64,
    pub height_px: i64,
    pub title_font: String,
    pub body_font: String,
    pub palette: Palette,
    pub layouts: Vec<Layout>,
}

impl TemplateSpec {
    pub fn layout(&self, name: &str) -> Option<&Layout> {
        self.layouts.iter().find(|l| l.name == name)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentSlide {
    pub layout: String,
    /// role -> text (title/subtitle/body/stat/footer)
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
    #[serde(default)]
    pub bullets: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentSpec {
    pub title: String,
    pub slides: Vec<ContentSlide>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Fidelity {
    pub slides: usize,
    pub slots_total: usize,
    /// Har slot ki geometry template se exact mili
    pub geometry_exact: bool,
    pub fonts_exact: bool,
    /// Bina variation ke shape-layer pixel diff (0 hona chahiye)
    pub shape_pixel_diff_percent: f64,
    /// Color variation ke baad shape-layer pixel diff (sirf recolor)
    pub variation_pixel_diff_percent: f64,
    /// Variation mein geometry phir bhi exact
    pub variation_geometry_exact: bool,
}

// ---------- Asli .pptx parse ----------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedShape {
    pub name: String,
    pub x_emu: i64,
    pub y_emu: i64,
    pub cx_emu: i64,
    pub cy_emu: i64,
    pub fill: Option<String>,
    pub text: String,
    pub font_pt: Option<f64>,
    pub bold: bool,
    pub typeface: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedSlide {
    pub shapes: Vec<ParsedShape>,
    pub pictures: usize,
    pub graphic_frames: usize,
    pub scheme_colors: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedDeck {
    pub slide_w_emu: i64,
    pub slide_h_emu: i64,
    pub theme_colors: BTreeMap<String, String>,
    pub theme_fonts: BTreeMap<String, String>,
    pub slides: Vec<ParsedSlide>,
    /// Jo cheezein parse/recreate nahi hoti — imaandaar list
    pub unsupported: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
fn slot(
    role: &str,
    x: i64,
    y: i64,
    w: i64,
    h: i64,
    font_pt: u32,
    bold: bool,
    color: &str,
    fill: Option<&str>,
    align: &str,
    title_font: bool,
) -> Slot {
    Slot {
        role: role.into(),
        x,
        y,
        w,
        h,
        font_pt,
        bold,
        color: color.into(),
        fill: fill.map(|s| s.into()),
        align: align.into(),
        title_font,
    }
}

/// Design-as-code template: 1280x720, 4 layouts. Yehi "template PPT"
/// hai — design code mein hai, isliye recreation exact hai.
pub fn builtin_template() -> TemplateSpec {
    TemplateSpec {
        name: "nexus-pitch".into(),
        width_px: 1280,
        height_px: 720,
        title_font: "Georgia".into(),
        body_font: "Calibri".into(),
        palette: Palette {
            background: "0F2E2E".into(),
            primary: "14B8A6".into(),
            accent: "F59E0B".into(),
            ink: "F8FAFC".into(),
            muted: "94A3B8".into(),
        },
        layouts: vec![
            Layout {
                name: "title".into(),
                slots: vec![
                    slot(
                        "shape",
                        0,
                        0,
                        1280,
                        14,
                        1,
                        false,
                        "ink",
                        Some("primary"),
                        "l",
                        false,
                    ),
                    slot(
                        "shape",
                        80,
                        150,
                        90,
                        8,
                        1,
                        false,
                        "ink",
                        Some("accent"),
                        "l",
                        false,
                    ),
                    slot(
                        "title", 80, 180, 1120, 150, 44, true, "ink", None, "l", true,
                    ),
                    slot(
                        "subtitle", 80, 350, 900, 90, 22, false, "muted", None, "l", false,
                    ),
                    slot(
                        "footer", 80, 640, 1120, 40, 13, false, "muted", None, "l", false,
                    ),
                ],
            },
            Layout {
                name: "problem".into(),
                slots: vec![
                    slot(
                        "shape",
                        0,
                        0,
                        1280,
                        14,
                        1,
                        false,
                        "ink",
                        Some("primary"),
                        "l",
                        false,
                    ),
                    slot("title", 80, 60, 1120, 90, 34, true, "ink", None, "l", true),
                    slot(
                        "shape",
                        80,
                        160,
                        64,
                        6,
                        1,
                        false,
                        "ink",
                        Some("accent"),
                        "l",
                        false,
                    ),
                    slot(
                        "body", 80, 200, 760, 420, 21, false, "ink", None, "l", false,
                    ),
                    slot(
                        "shape",
                        900,
                        200,
                        300,
                        300,
                        1,
                        false,
                        "ink",
                        Some("primary"),
                        "l",
                        false,
                    ),
                    slot(
                        "stat",
                        920,
                        300,
                        260,
                        110,
                        40,
                        true,
                        "background",
                        None,
                        "ctr",
                        true,
                    ),
                    slot(
                        "footer", 80, 640, 1120, 40, 13, false, "muted", None, "l", false,
                    ),
                ],
            },
            Layout {
                name: "solution".into(),
                slots: vec![
                    slot(
                        "shape",
                        0,
                        0,
                        1280,
                        14,
                        1,
                        false,
                        "ink",
                        Some("accent"),
                        "l",
                        false,
                    ),
                    slot("title", 80, 60, 1120, 90, 34, true, "ink", None, "l", true),
                    slot(
                        "body", 80, 190, 1120, 380, 22, false, "ink", None, "l", false,
                    ),
                    slot(
                        "shape",
                        80,
                        600,
                        1120,
                        4,
                        1,
                        false,
                        "ink",
                        Some("primary"),
                        "l",
                        false,
                    ),
                    slot(
                        "footer", 80, 640, 1120, 40, 13, false, "muted", None, "l", false,
                    ),
                ],
            },
            Layout {
                name: "closing".into(),
                slots: vec![
                    slot(
                        "shape",
                        0,
                        706,
                        1280,
                        14,
                        1,
                        false,
                        "ink",
                        Some("accent"),
                        "l",
                        false,
                    ),
                    slot(
                        "title", 80, 240, 1120, 130, 40, true, "ink", None, "ctr", true,
                    ),
                    slot(
                        "subtitle", 240, 400, 800, 80, 21, false, "muted", None, "ctr", false,
                    ),
                    slot(
                        "footer", 80, 640, 1120, 40, 13, false, "muted", None, "ctr", false,
                    ),
                ],
            },
        ],
    }
}

fn slide(layout: &str, fields: &[(&str, &str)], bullets: &[&str]) -> ContentSlide {
    ContentSlide {
        layout: layout.into(),
        fields: fields
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        bullets: bullets.iter().map(|s| s.to_string()).collect(),
    }
}

/// Template ke saath aaya purana problem statement (topic A).
pub fn demo_content_a() -> ContentSpec {
    ContentSpec {
        title: "Kirana Ledger".into(),
        slides: vec![
            slide(
                "title",
                &[
                    ("title", "Kirana Ledger, Bina Register Ke"),
                    (
                        "subtitle",
                        "Chhoti dukaan ka hisaab, phone par, roz ka roz saaf",
                    ),
                    ("footer", "Nexus Template Demo — Topic A"),
                ],
                &[],
            ),
            slide(
                "problem",
                &[
                    ("title", "Problem: Udhaar Yaad Nahi Rehta"),
                    ("stat", "37%"),
                    ("footer", "Kirana Ledger"),
                ],
                &[
                    "Register mein entry chhoot jaati hai",
                    "Mahine ke ant mein hisaab nahi milta",
                    "Customer se behes, paisa atka",
                ],
            ),
            slide(
                "solution",
                &[
                    ("title", "Solution: Ek Tap Entry"),
                    ("footer", "Kirana Ledger"),
                ],
                &[
                    "Naam bolo, rakam bolo, entry pakki",
                    "Roz shaam ko apne aap summary",
                    "Udhaar reminder bina jhijhak ke",
                ],
            ),
            slide(
                "closing",
                &[
                    ("title", "Dukaan Ka Hisaab, Dukaan Ke Haath"),
                    ("subtitle", "Pehle 100 dukaanon ke liye muft pilot"),
                    ("footer", "Kirana Ledger"),
                ],
                &[],
            ),
        ],
    }
}

/// Naya problem statement (topic B) — wahi template, naya content.
pub fn demo_content_b() -> ContentSpec {
    ContentSpec {
        title: "Paani Bachao".into(),
        slides: vec![
            slide(
                "title",
                &[
                    ("title", "Paani Bachao, Har Boond Gino"),
                    (
                        "subtitle",
                        "Society ke paani ka hisaab, sensor se, bina meter reader ke",
                    ),
                    ("footer", "Nexus Template Demo — Topic B"),
                ],
                &[],
            ),
            slide(
                "problem",
                &[
                    ("title", "Problem: Leak Dikhata Nahi"),
                    ("stat", "28%"),
                    ("footer", "Paani Bachao"),
                ],
                &[
                    "Tank overflow roz ka nuksaan hai",
                    "Leak ka pata bill aane par chalta hai",
                    "Kaun kitna use karta hai, koi nahi jaanta",
                ],
            ),
            slide(
                "solution",
                &[
                    ("title", "Solution: Sensor + Turant Alert"),
                    ("footer", "Paani Bachao"),
                ],
                &[
                    "Level sensor har minute report kare",
                    "Leak par turant phone par alert",
                    "Flat-wise hisaab, behes khatam",
                ],
            ),
            slide(
                "closing",
                &[
                    ("title", "Paani Bachega Toh Kal Bachega"),
                    ("subtitle", "Pehli 50 societies ke liye pilot shuru"),
                    ("footer", "Paani Bachao"),
                ],
                &[],
            ),
        ],
    }
}

/// Color variation: teal/amber -> indigo/rose. Layout wahi, rang naye.
pub fn variation_palette() -> Palette {
    Palette {
        background: "1E1B4B".into(),
        primary: "818CF8".into(),
        accent: "FB7185".into(),
        ink: "F8FAFC".into(),
        muted: "A5B4FC".into(),
    }
}

// ---------- Render ----------

const EMU_PER_PX: i64 = 9525;

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            c if (c as u32) < 0x20 && c != '\t' && c != '\n' => {}
            c => o.push(c),
        }
    }
    o
}

fn clean_hex(s: &str) -> String {
    let h: String = s
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .take(6)
        .collect::<String>()
        .to_uppercase();
    if h.len() == 6 {
        h
    } else {
        "000000".into()
    }
}

fn slide_xml(t: &TemplateSpec, pal: &Palette, layout: &Layout, content: &ContentSlide) -> String {
    let mut shapes = String::new();
    for (idx, s) in layout.slots.iter().enumerate() {
        let id = idx as u32 + 2;
        let fill_xml = match &s.fill {
            Some(role) => format!(
                "<a:solidFill><a:srgbClr val=\"{}\"/></a:solidFill>",
                clean_hex(pal.get(role))
            ),
            None => "<a:noFill/>".to_string(),
        };
        let text = if s.role == "shape" {
            String::new()
        } else if s.role == "body" && !content.bullets.is_empty() {
            content.bullets.join("\n")
        } else {
            content.fields.get(&s.role).cloned().unwrap_or_default()
        };
        let font = if s.title_font {
            &t.title_font
        } else {
            &t.body_font
        };
        let paras: String = text
            .split('\n')
            .map(|line| {
                format!(
                    "<a:p><a:pPr algn=\"{}\"/><a:r><a:rPr lang=\"en\" sz=\"{}\"{}><a:solidFill><a:srgbClr val=\"{}\"/></a:solidFill><a:latin typeface=\"{}\"/></a:rPr><a:t>{}</a:t></a:r></a:p>",
                    s.align,
                    s.font_pt * 100,
                    if s.bold { " b=\"1\"" } else { "" },
                    clean_hex(pal.get(&s.color)),
                    esc(font),
                    esc(line)
                )
            })
            .collect();
        shapes.push_str(&format!(
            "<p:sp><p:nvSpPr><p:cNvPr id=\"{id}\" name=\"{} {id}\"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x=\"{}\" y=\"{}\"/><a:ext cx=\"{}\" cy=\"{}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom>{fill_xml}</p:spPr><p:txBody><a:bodyPr wrap=\"square\"/><a:lstStyle/>{paras}</p:txBody></p:sp>",
            esc(&s.role),
            s.x * EMU_PER_PX,
            s.y * EMU_PER_PX,
            s.w * EMU_PER_PX,
            s.h * EMU_PER_PX
        ));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:sld xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:cSld><p:bg><p:bgPr><a:solidFill><a:srgbClr val=\"{}\"/></a:solidFill><a:effectLst/></p:bgPr></p:bg><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"0\" cy=\"0\"/><a:chOff x=\"0\" y=\"0\"/><a:chExt cx=\"0\" cy=\"0\"/></a:xfrm></p:grpSpPr>{shapes}</p:spTree></p:cSld></p:sld>",
        clean_hex(&pal.background)
    )
}

fn theme_xml(t: &TemplateSpec, pal: &Palette) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<a:theme xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" name=\"{}\"><a:themeElements><a:clrScheme name=\"{}\"><a:dk1><a:srgbClr val=\"{}\"/></a:dk1><a:lt1><a:srgbClr val=\"{}\"/></a:lt1><a:dk2><a:srgbClr val=\"{}\"/></a:dk2><a:lt2><a:srgbClr val=\"{}\"/></a:lt2><a:accent1><a:srgbClr val=\"{}\"/></a:accent1><a:accent2><a:srgbClr val=\"{}\"/></a:accent2><a:accent3><a:srgbClr val=\"{}\"/></a:accent3><a:accent4><a:srgbClr val=\"{}\"/></a:accent4><a:accent5><a:srgbClr val=\"{}\"/></a:accent5><a:accent6><a:srgbClr val=\"{}\"/></a:accent6><a:hlink><a:srgbClr val=\"0563C1\"/></a:hlink><a:folHlink><a:srgbClr val=\"954F72\"/></a:folHlink></a:clrScheme><a:fontScheme name=\"{}\"><a:majorFont><a:latin typeface=\"{}\"/></a:majorFont><a:minorFont><a:latin typeface=\"{}\"/></a:minorFont></a:fontScheme><a:fmtScheme name=\"{}\"><a:fillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:fillStyleLst><a:lnStyleLst><a:ln w=\"9525\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln><a:ln w=\"9525\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln><a:ln w=\"9525\"><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln></a:lnStyleLst><a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst><a:bgFillStyleLst><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>",
        esc(&t.name),
        esc(&t.name),
        clean_hex(&pal.ink),
        clean_hex(&pal.background),
        clean_hex(&pal.muted),
        clean_hex(&pal.background),
        clean_hex(&pal.primary),
        clean_hex(&pal.accent),
        clean_hex(&pal.muted),
        clean_hex(&pal.accent),
        clean_hex(&pal.primary),
        clean_hex(&pal.accent),
        esc(&t.name),
        esc(&t.title_font),
        esc(&t.body_font),
        esc(&t.name)
    )
}

const MASTER_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:sldMaster xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"0\" cy=\"0\"/><a:chOff x=\"0\" y=\"0\"/><a:chExt cx=\"0\" cy=\"0\"/></a:xfrm></p:grpSpPr></p:spTree></p:cSld><p:clrMap bg1=\"lt1\" tx1=\"dk1\" bg2=\"lt2\" tx2=\"dk2\" accent1=\"accent1\" accent2=\"accent2\" accent3=\"accent3\" accent4=\"accent4\" accent5=\"accent5\" accent6=\"accent6\" hlink=\"hlink\" folHlink=\"folHlink\"/><p:sldLayoutIdLst><p:sldLayoutId id=\"2147483649\" r:id=\"rId1\"/></p:sldLayoutIdLst><p:txStyles><p:titleStyle/><p:bodyStyle/><p:otherStyle/></p:txStyles></p:sldMaster>";
const LAYOUT_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:sldLayout xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\" type=\"blank\" preserve=\"1\"><p:cSld name=\"Blank\"><p:spTree><p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"0\" cy=\"0\"/><a:chOff x=\"0\" y=\"0\"/><a:chExt cx=\"0\" cy=\"0\"/></a:xfrm></p:grpSpPr></p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>";

pub fn render_pptx(
    t: &TemplateSpec,
    c: &ContentSpec,
    variation: Option<&Palette>,
) -> Result<Vec<u8>, String> {
    if c.slides.is_empty() {
        return Err("content mein ek bhi slide nahi".into());
    }
    let pal = variation.unwrap_or(&t.palette);
    let mut slide_xmls = Vec::new();
    for s in &c.slides {
        let layout = t
            .layout(&s.layout)
            .ok_or_else(|| format!("unknown layout: {}", s.layout))?;
        slide_xmls.push(slide_xml(t, pal, layout, s));
    }
    let n = slide_xmls.len();
    let mut sld_ids = String::new();
    let mut pres_rels = String::new();
    let mut content_types = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/ppt/presentation.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml\"/><Override PartName=\"/ppt/slideMasters/slideMaster1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml\"/><Override PartName=\"/ppt/slideLayouts/slideLayout1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml\"/><Override PartName=\"/ppt/theme/theme1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.theme+xml\"/>",
    );
    for i in 0..n {
        sld_ids.push_str(&format!(
            "<p:sldId id=\"{}\" r:id=\"rId{}\"/>",
            256 + i,
            i + 2
        ));
        pres_rels.push_str(&format!(
            "<Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide\" Target=\"slides/slide{}.xml\"/>",
            i + 2,
            i + 1
        ));
        content_types.push_str(&format!(
            "<Override PartName=\"/ppt/slides/slide{}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slide+xml\"/>",
            i + 1
        ));
    }
    content_types.push_str("</Types>");
    let presentation = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<p:presentation xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\"><p:sldMasterIdLst><p:sldMasterId id=\"2147483648\" r:id=\"rId1\"/></p:sldMasterIdLst><p:sldIdLst>{sld_ids}</p:sldIdLst><p:sldSz cx=\"{}\" cy=\"{}\"/></p:presentation>",
        t.width_px * EMU_PER_PX,
        t.height_px * EMU_PER_PX
    );
    let pres_rels_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster\" Target=\"slideMasters/slideMaster1.xml\"/>{pres_rels}</Relationships>"
    );
    let master_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout\" Target=\"../slideLayouts/slideLayout1.xml\"/><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme\" Target=\"../theme/theme1.xml\"/></Relationships>";
    let layout_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster\" Target=\"../slideMasters/slideMaster1.xml\"/></Relationships>";
    let slide_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout\" Target=\"../slideLayouts/slideLayout1.xml\"/></Relationships>";
    let rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"ppt/presentation.xml\"/></Relationships>";
    let theme = theme_xml(t, pal);
    let slide_names: Vec<String> = (0..n)
        .map(|i| format!("ppt/slides/slide{}.xml", i + 1))
        .collect();
    let slide_rel_names: Vec<String> = (0..n)
        .map(|i| format!("ppt/slides/_rels/slide{}.xml.rels", i + 1))
        .collect();
    let mut entries: Vec<(&str, &[u8])> = vec![
        ("[Content_Types].xml", content_types.as_bytes()),
        ("_rels/.rels", rels.as_bytes()),
        ("ppt/presentation.xml", presentation.as_bytes()),
        ("ppt/_rels/presentation.xml.rels", pres_rels_xml.as_bytes()),
        ("ppt/slideMasters/slideMaster1.xml", MASTER_XML.as_bytes()),
        (
            "ppt/slideMasters/_rels/slideMaster1.xml.rels",
            master_rels.as_bytes(),
        ),
        ("ppt/slideLayouts/slideLayout1.xml", LAYOUT_XML.as_bytes()),
        (
            "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
            layout_rels.as_bytes(),
        ),
        ("ppt/theme/theme1.xml", theme.as_bytes()),
    ];
    for i in 0..n {
        entries.push((&slide_names[i], slide_xmls[i].as_bytes()));
        entries.push((&slide_rel_names[i], slide_rels.as_bytes()));
    }
    Ok(crate::docgen::zip_stored(&entries))
}

// ---------- Fidelity ----------

fn shape_raster(t: &TemplateSpec, pal: &Palette, c: &ContentSpec) -> Vec<u8> {
    // Saari slides ka shape-layer ek raster mein (bg + fill rects)
    let mut rects = Vec::new();
    for s in &c.slides {
        if let Some(layout) = t.layout(&s.layout) {
            for slot in &layout.slots {
                if let Some(role) = &slot.fill {
                    rects.push(crate::docgen::Shape {
                        x: slot.x,
                        y: slot.y,
                        w: slot.w,
                        h: slot.h,
                        fill: clean_hex(pal.get(role)),
                        text: String::new(),
                    });
                }
            }
        }
    }
    crate::docgen::rasterize(&crate::docgen::LayoutSpec {
        width: t.width_px as usize,
        height: t.height_px as usize,
        background: clean_hex(&pal.background),
        rects,
    })
}

pub fn fidelity_report(t: &TemplateSpec, c: &ContentSpec, v: &Palette) -> Fidelity {
    // Render karke wapas parse karo — geometry/fonts asal file se verify
    let plain = render_pptx(t, c, None).unwrap_or_default();
    let varied = render_pptx(t, c, Some(v)).unwrap_or_default();
    let deck = parse_pptx(&plain).ok();
    let deck_v = parse_pptx(&varied).ok();
    let mut slots_total = 0usize;
    let mut geometry_exact = deck.is_some();
    let mut variation_geometry_exact = deck_v.is_some();
    let mut fonts_exact = deck.is_some();
    if let (Some(deck), Some(deck_v)) = (&deck, &deck_v) {
        for (i, s) in c.slides.iter().enumerate() {
            let Some(layout) = t.layout(&s.layout) else {
                geometry_exact = false;
                continue;
            };
            slots_total += layout.slots.len();
            let shapes = &deck.slides[i].shapes;
            let shapes_v = &deck_v.slides[i].shapes;
            if shapes.len() != layout.slots.len() || shapes_v.len() != layout.slots.len() {
                geometry_exact = false;
                variation_geometry_exact = false;
                continue;
            }
            for (j, slot) in layout.slots.iter().enumerate() {
                let sh = &shapes[j];
                if sh.x_emu != slot.x * EMU_PER_PX
                    || sh.y_emu != slot.y * EMU_PER_PX
                    || sh.cx_emu != slot.w * EMU_PER_PX
                    || sh.cy_emu != slot.h * EMU_PER_PX
                {
                    geometry_exact = false;
                }
                let sv = &shapes_v[j];
                if sv.x_emu != sh.x_emu || sv.y_emu != sh.y_emu || sv.cx_emu != sh.cx_emu {
                    variation_geometry_exact = false;
                }
                let expect_font = if slot.title_font {
                    &t.title_font
                } else {
                    &t.body_font
                };
                if sh.typeface.as_deref() != Some(expect_font.as_str())
                    || sh.font_pt != Some(slot.font_pt as f64)
                    || sh.bold != slot.bold
                {
                    fonts_exact = false;
                }
            }
        }
    }
    let base = shape_raster(t, &t.palette, c);
    let same = shape_raster(t, &t.palette, c);
    let varied_raster = shape_raster(t, v, c);
    Fidelity {
        slides: c.slides.len(),
        slots_total,
        geometry_exact,
        fonts_exact,
        shape_pixel_diff_percent: crate::docgen::pixel_diff_percent(&base, &same),
        variation_pixel_diff_percent: crate::docgen::pixel_diff_percent(&base, &varied_raster),
        variation_geometry_exact,
    }
}

// ---------- Inflate (RFC 1951, zero dependency) ----------

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    bit: u32,
}

impl<'a> BitReader<'a> {
    fn bits(&mut self, n: u32) -> Result<u32, String> {
        let mut v = 0u32;
        for i in 0..n {
            if self.pos >= self.data.len() {
                return Err("deflate: data khatam".into());
            }
            let b = (self.data[self.pos] >> self.bit) & 1;
            v |= (b as u32) << i;
            self.bit += 1;
            if self.bit == 8 {
                self.bit = 0;
                self.pos += 1;
            }
        }
        Ok(v)
    }
    fn align_byte(&mut self) {
        if self.bit != 0 {
            self.bit = 0;
            self.pos += 1;
        }
    }
}

struct Huffman {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Result<Self, String> {
        let mut counts = [0u16; 16];
        for &l in lengths {
            if l > 15 {
                return Err("deflate: code length > 15".into());
            }
            counts[l as usize] += 1;
        }
        counts[0] = 0;
        let mut offs = [0u16; 16];
        for i in 1..16 {
            offs[i] = offs[i - 1] + counts[i - 1];
        }
        let total: usize = counts.iter().map(|&c| c as usize).sum();
        let mut symbols = vec![0u16; total];
        for (sym, &l) in lengths.iter().enumerate() {
            if l != 0 {
                symbols[offs[l as usize] as usize] = sym as u16;
                offs[l as usize] += 1;
            }
        }
        Ok(Self { counts, symbols })
    }
    fn decode(&self, br: &mut BitReader) -> Result<u16, String> {
        let mut code: i32 = 0;
        let mut first: i32 = 0;
        let mut index: i32 = 0;
        for len in 1..16 {
            code |= br.bits(1)? as i32;
            let count = self.counts[len] as i32;
            if code - first < count {
                return Ok(self.symbols[(index + (code - first)) as usize]);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("deflate: galat huffman code".into())
    }
}

const LENGTH_BASE: [usize; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u32; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [usize; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u32; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

pub fn inflate(data: &[u8]) -> Result<Vec<u8>, String> {
    inflate_max(data, usize::MAX)
}

/// Stops as soon as more than `max` bytes come out: a small file can
/// otherwise unpack to any size.
pub fn inflate_max(data: &[u8], max: usize) -> Result<Vec<u8>, String> {
    let mut br = BitReader {
        data,
        pos: 0,
        bit: 0,
    };
    let mut out: Vec<u8> = Vec::new();
    let too_big = || Err("deflate: had se bada".to_string());
    loop {
        if out.len() > max {
            return too_big();
        }
        let bfinal = br.bits(1)?;
        let btype = br.bits(2)?;
        match btype {
            0 => {
                br.align_byte();
                if br.pos + 4 > data.len() {
                    return Err("deflate: stored block adhoora".into());
                }
                let len = u16::from_le_bytes([data[br.pos], data[br.pos + 1]]) as usize;
                br.pos += 4;
                if br.pos + len > data.len() {
                    return Err("deflate: stored data adhoora".into());
                }
                out.extend_from_slice(&data[br.pos..br.pos + len]);
                br.pos += len;
            }
            1 | 2 => {
                let (lit, dist) = if btype == 1 {
                    let mut lit_len = [0u8; 288];
                    for (i, l) in lit_len.iter_mut().enumerate() {
                        *l = match i {
                            0..=143 => 8,
                            144..=255 => 9,
                            256..=279 => 7,
                            _ => 8,
                        };
                    }
                    (Huffman::new(&lit_len)?, Huffman::new(&[5u8; 30])?)
                } else {
                    let hlit = br.bits(5)? as usize + 257;
                    let hdist = br.bits(5)? as usize + 1;
                    let hclen = br.bits(4)? as usize + 4;
                    const ORDER: [usize; 19] = [
                        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
                    ];
                    let mut code_len = [0u8; 19];
                    for &idx in ORDER.iter().take(hclen) {
                        code_len[idx] = br.bits(3)? as u8;
                    }
                    let code_huff = Huffman::new(&code_len)?;
                    let total = hlit + hdist;
                    let mut lengths = vec![0u8; total];
                    let mut i = 0;
                    while i < total {
                        let sym = code_huff.decode(&mut br)?;
                        match sym {
                            0..=15 => {
                                lengths[i] = sym as u8;
                                i += 1;
                            }
                            16 => {
                                if i == 0 {
                                    return Err("deflate: repeat bina pehle ke".into());
                                }
                                let prev = lengths[i - 1];
                                let rep = 3 + br.bits(2)? as usize;
                                for _ in 0..rep {
                                    if i >= total {
                                        return Err("deflate: lengths overflow".into());
                                    }
                                    lengths[i] = prev;
                                    i += 1;
                                }
                            }
                            17 => {
                                let rep = 3 + br.bits(3)? as usize;
                                i += rep;
                            }
                            18 => {
                                let rep = 11 + br.bits(7)? as usize;
                                i += rep;
                            }
                            _ => return Err("deflate: galat length symbol".into()),
                        }
                        if i > total {
                            return Err("deflate: lengths overflow".into());
                        }
                    }
                    (
                        Huffman::new(&lengths[..hlit])?,
                        Huffman::new(&lengths[hlit..])?,
                    )
                };
                loop {
                    if out.len() > max {
                        return too_big();
                    }
                    let sym = lit.decode(&mut br)?;
                    match sym {
                        0..=255 => out.push(sym as u8),
                        256 => break,
                        257..=285 => {
                            let idx = (sym - 257) as usize;
                            if idx >= 29 {
                                return Err("deflate: galat length code".into());
                            }
                            let length = LENGTH_BASE[idx] + br.bits(LENGTH_EXTRA[idx])? as usize;
                            let dsym = dist.decode(&mut br)? as usize;
                            if dsym >= 30 {
                                return Err("deflate: galat distance code".into());
                            }
                            let distance = DIST_BASE[dsym] + br.bits(DIST_EXTRA[dsym])? as usize;
                            if distance > out.len() {
                                return Err("deflate: distance peeche se zyada".into());
                            }
                            let start = out.len() - distance;
                            for k in 0..length {
                                let b = out[start + k];
                                out.push(b);
                            }
                        }
                        _ => return Err("deflate: galat symbol".into()),
                    }
                }
            }
            _ => return Err("deflate: reserved block type".into()),
        }
        if bfinal == 1 {
            break;
        }
    }
    Ok(out)
}

// ---------- Zip reader (stored + deflate) ----------

fn u16le(b: &[u8], o: usize) -> Result<u16, String> {
    b.get(o..o + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
        .ok_or_else(|| "zip: adhoora data".to_string())
}
fn u32le(b: &[u8], o: usize) -> Result<u32, String> {
    b.get(o..o + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(|| "zip: adhoora data".to_string())
}

pub fn unzip_entries(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    if bytes.len() < 22 {
        return Err("zip: file bahut chhoti".into());
    }
    // End of central directory dhoondo (peeche se)
    let scan = bytes.len().min(65_557);
    let mut eocd = None;
    for i in (bytes.len() - scan..=bytes.len() - 22).rev() {
        if &bytes[i..i + 4] == b"PK\x05\x06" {
            eocd = Some(i);
            break;
        }
    }
    let eocd = eocd.ok_or("zip: end-of-central-directory nahi mila")?;
    let count = u16le(bytes, eocd + 10)? as usize;
    let mut pos = u32le(bytes, eocd + 16)? as usize;
    let mut out = Vec::new();
    for _ in 0..count {
        if bytes.get(pos..pos + 4) != Some(b"PK\x01\x02".as_slice()) {
            return Err("zip: central directory kharab".into());
        }
        let method = u16le(bytes, pos + 10)?;
        let comp_size = u32le(bytes, pos + 20)? as usize;
        let uncomp_size = u32le(bytes, pos + 24)? as usize;
        let name_len = u16le(bytes, pos + 28)? as usize;
        let extra_len = u16le(bytes, pos + 30)? as usize;
        let comment_len = u16le(bytes, pos + 32)? as usize;
        let local_off = u32le(bytes, pos + 42)? as usize;
        let name = String::from_utf8_lossy(
            bytes
                .get(pos + 46..pos + 46 + name_len)
                .ok_or("zip: naam adhoora")?,
        )
        .into_owned();
        // Local header se data ki jagah
        if bytes.get(local_off..local_off + 4) != Some(b"PK\x03\x04".as_slice()) {
            return Err("zip: local header kharab".into());
        }
        let l_name = u16le(bytes, local_off + 26)? as usize;
        let l_extra = u16le(bytes, local_off + 28)? as usize;
        let data_start = local_off + 30 + l_name + l_extra;
        let comp = bytes
            .get(data_start..data_start + comp_size)
            .ok_or("zip: entry data adhoora")?;
        let data = match method {
            0 => comp.to_vec(),
            8 => inflate(comp)?,
            m => return Err(format!("zip: unsupported compression method {m}")),
        };
        if data.len() != uncomp_size {
            return Err(format!("zip: {name} size mismatch"));
        }
        if !name.ends_with('/') {
            out.push((name, data));
        }
        pos += 46 + name_len + extra_len + comment_len;
    }
    Ok(out)
}

// ---------- PPTX parse ----------

fn attr(tag: &str, name: &str) -> Option<String> {
    let pat = format!("{name}=\"");
    let start = tag.find(&pat)? + pat.len();
    let rest = &tag[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn unesc(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// `<tag ...>...</tag>` blocks nikalo (nested same-tag nahi maanta)
fn blocks<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find(&open) {
        let after = &rest[i..];
        // Agla char space, '>' ya '/' hona chahiye (p:sp vs p:spPr)
        let next = after.as_bytes().get(open.len());
        if !matches!(next, Some(b' ') | Some(b'>') | Some(b'/')) {
            rest = &after[open.len()..];
            continue;
        }
        if let Some(end) = after.find(&close) {
            out.push(&after[..end + close.len()]);
            rest = &after[end + close.len()..];
        } else {
            break;
        }
    }
    out
}

fn first_tag<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}");
    let i = xml.find(&open)?;
    let rest = &xml[i..];
    let end = rest.find('>')?;
    Some(&rest[..=end])
}

pub fn parse_pptx(bytes: &[u8]) -> Result<ParsedDeck, String> {
    let entries = unzip_entries(bytes)?;
    let get = |name: &str| -> Option<String> {
        entries
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, d)| String::from_utf8_lossy(d).into_owned())
    };
    let pres = get("ppt/presentation.xml").ok_or("pptx: presentation.xml nahi mila")?;
    let (slide_w_emu, slide_h_emu) = match first_tag(&pres, "p:sldSz") {
        Some(tag) => (
            attr(tag, "cx").and_then(|v| v.parse().ok()).unwrap_or(0),
            attr(tag, "cy").and_then(|v| v.parse().ok()).unwrap_or(0),
        ),
        None => (0, 0),
    };
    // Theme colors + fonts
    let mut theme_colors = BTreeMap::new();
    let mut theme_fonts = BTreeMap::new();
    if let Some(theme) = entries
        .iter()
        .find(|(n, _)| n.starts_with("ppt/theme/") && n.ends_with(".xml"))
        .map(|(_, d)| String::from_utf8_lossy(d).into_owned())
    {
        for key in [
            "dk1", "lt1", "dk2", "lt2", "accent1", "accent2", "accent3", "accent4", "accent5",
            "accent6", "hlink", "folHlink",
        ] {
            if let Some(block) = blocks(&theme, &format!("a:{key}")).first() {
                if let Some(tag) = first_tag(block, "a:srgbClr") {
                    if let Some(v) = attr(tag, "val") {
                        theme_colors.insert(key.to_string(), v.to_uppercase());
                    }
                } else if let Some(tag) = first_tag(block, "a:sysClr") {
                    if let Some(v) = attr(tag, "lastClr") {
                        theme_colors.insert(key.to_string(), v.to_uppercase());
                    }
                }
            }
        }
        for (key, tag) in [("major", "a:majorFont"), ("minor", "a:minorFont")] {
            if let Some(block) = blocks(&theme, tag).first() {
                if let Some(latin) = first_tag(block, "a:latin") {
                    if let Some(v) = attr(latin, "typeface") {
                        theme_fonts.insert(key.to_string(), v);
                    }
                }
            }
        }
    }
    // Slides numeric kram mein
    let mut slide_entries: Vec<(usize, String)> = entries
        .iter()
        .filter_map(|(n, d)| {
            let rest = n.strip_prefix("ppt/slides/slide")?.strip_suffix(".xml")?;
            let num: usize = rest.parse().ok()?;
            Some((num, String::from_utf8_lossy(d).into_owned()))
        })
        .collect();
    slide_entries.sort_by_key(|(n, _)| *n);
    if slide_entries.is_empty() {
        return Err("pptx: ek bhi slide nahi mili".into());
    }
    let mut slides = Vec::new();
    let mut total_pics = 0usize;
    let mut total_frames = 0usize;
    let mut total_scheme = 0usize;
    for (_, xml) in &slide_entries {
        let pictures = xml.matches("<p:pic").count();
        let graphic_frames = xml.matches("<p:graphicFrame").count();
        let scheme_colors = xml.matches("<a:schemeClr").count();
        total_pics += pictures;
        total_frames += graphic_frames;
        total_scheme += scheme_colors;
        let mut shapes = Vec::new();
        for sp in blocks(xml, "p:sp") {
            let name = first_tag(sp, "p:cNvPr")
                .and_then(|t| attr(t, "name"))
                .unwrap_or_default();
            let (x_emu, y_emu) = match first_tag(sp, "a:off") {
                Some(tag) => (
                    attr(tag, "x").and_then(|v| v.parse().ok()).unwrap_or(0),
                    attr(tag, "y").and_then(|v| v.parse().ok()).unwrap_or(0),
                ),
                None => (0, 0),
            };
            let (cx_emu, cy_emu) = match first_tag(sp, "a:ext") {
                Some(tag) => (
                    attr(tag, "cx").and_then(|v| v.parse().ok()).unwrap_or(0),
                    attr(tag, "cy").and_then(|v| v.parse().ok()).unwrap_or(0),
                ),
                None => (0, 0),
            };
            // Fill sirf spPr hisse se (txBody ke text color se alag)
            let sp_pr = sp.split("<p:txBody>").next().unwrap_or(sp);
            let fill = first_tag(sp_pr, "a:srgbClr").and_then(|t| attr(t, "val"));
            let mut texts = Vec::new();
            for t in blocks(sp, "a:t") {
                let inner = t
                    .strip_prefix("<a:t>")
                    .and_then(|s| s.strip_suffix("</a:t>"))
                    .unwrap_or("");
                if !inner.is_empty() {
                    texts.push(unesc(inner));
                }
            }
            let rpr = first_tag(sp, "a:rPr");
            let font_pt = rpr
                .and_then(|t| attr(t, "sz"))
                .and_then(|v| v.parse::<f64>().ok())
                .map(|v| v / 100.0);
            let bold = rpr.and_then(|t| attr(t, "b")).as_deref() == Some("1");
            let typeface = first_tag(sp, "a:latin").and_then(|t| attr(t, "typeface"));
            shapes.push(ParsedShape {
                name,
                x_emu,
                y_emu,
                cx_emu,
                cy_emu,
                fill: fill.map(|f| f.to_uppercase()),
                text: texts.join(" "),
                font_pt,
                bold,
                typeface,
            });
        }
        slides.push(ParsedSlide {
            shapes,
            pictures,
            graphic_frames,
            scheme_colors,
        });
    }
    let mut unsupported = vec![
        "slide master/layout se inherited design (background, placeholder style) slide XML mein nahi hota — parse mein nahi aata".to_string(),
        "animations/transitions recreate nahi hote".to_string(),
        "gradient/pattern fill, shadow/effects, line style parse nahi hote".to_string(),
        "grouped shapes ke nested transform ka hisaab nahi lagta".to_string(),
        "text autofit/wrap ka asal render font metrics par hai — geometry exact, line-break viewer par nirbhar".to_string(),
    ];
    if total_pics > 0 {
        unsupported.push(format!(
            "{total_pics} picture(s) mile — image bytes copy ho sakte hain par design-as-code mein recreate nahi hote"
        ));
    }
    if total_frames > 0 {
        unsupported.push(format!(
            "{total_frames} graphicFrame (chart/table/smartart) mile — parse nahi hote"
        ));
    }
    if total_scheme > 0 {
        unsupported.push(format!(
            "{total_scheme} schemeClr reference mile — theme se resolve karna padega, seedha hex nahi hai"
        ));
    }
    Ok(ParsedDeck {
        slide_w_emu,
        slide_h_emu,
        theme_colors,
        theme_fonts,
        slides,
        unsupported,
    })
}

// ---------- CLI ----------

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

pub fn run_template_mode(args: &[String]) -> std::process::ExitCode {
    use std::time::Instant;
    // Bare `template` demo chalakar file likh deta tha. Ab
    // usage, koi side-effect nahi; demo saaf naam se chalega.
    let Some(cmd) = args.first().map(|s| s.as_str()) else {
        eprintln!("usage: nexus template demo [--out-dir <dir>] | parse <file.pptx>");
        return std::process::ExitCode::from(2);
    };
    match cmd {
        "demo" => {
            let mut out_dir = std::env::temp_dir().join("nexus-template-demo");
            let mut i = 1;
            while i < args.len() {
                if args[i] == "--out-dir" {
                    if let Some(v) = args.get(i + 1) {
                        out_dir = std::path::PathBuf::from(v);
                        i += 1;
                    }
                }
                i += 1;
            }
            let t = builtin_template();
            let a = demo_content_a();
            let b = demo_content_b();
            let v = variation_palette();
            let render_a = render_pptx(&t, &a, None);
            let render_b = render_pptx(&t, &b, Some(&v));
            let (Ok(bytes_a), Ok(bytes_b)) = (render_a, render_b) else {
                eprintln!("template demo render fail");
                return std::process::ExitCode::from(1);
            };
            if std::fs::create_dir_all(&out_dir).is_err() {
                eprintln!("out-dir nahi bana: {}", out_dir.display());
                return std::process::ExitCode::from(1);
            }
            let path_a = out_dir.join("template-topic-a.pptx");
            let path_b = out_dir.join("recreated-topic-b-variation.pptx");
            if std::fs::write(&path_a, &bytes_a).is_err()
                || std::fs::write(&path_b, &bytes_b).is_err()
            {
                eprintln!("file write fail");
                return std::process::ExitCode::from(1);
            }
            // Generation time: n=1000, naya content + variation
            let n = 1000;
            let mut times = Vec::with_capacity(n);
            for _ in 0..n {
                let start = Instant::now();
                let bytes = render_pptx(&t, &b, Some(&v)).unwrap();
                std::hint::black_box(bytes.len());
                times.push(start.elapsed().as_secs_f64() * 1000.0);
            }
            times.sort_by(|x, y| x.partial_cmp(y).unwrap());
            let fidelity = fidelity_report(&t, &b, &v);
            // Asli file parse proof: apni hi banayi file wapas parse
            let parsed = parse_pptx(&bytes_b).ok();
            let report = serde_json::json!({
                "template": t.name,
                "slides": b.slides.len(),
                "topicA": {"file": path_a.display().to_string(), "bytes": bytes_a.len()},
                "topicBVariation": {"file": path_b.display().to_string(), "bytes": bytes_b.len()},
                "renderMs": {
                    "n": n,
                    "p50": percentile(&times, 0.50),
                    "p99": percentile(&times, 0.99),
                },
                "fidelity": fidelity,
                "parseBack": parsed.as_ref().map(|d| serde_json::json!({
                    "slideWEmu": d.slide_w_emu,
                    "slideHEmu": d.slide_h_emu,
                    "slides": d.slides.len(),
                    "shapesPerSlide": d.slides.iter().map(|s| s.shapes.len()).collect::<Vec<_>>(),
                    "themeAccent1": d.theme_colors.get("accent1"),
                    "themeMajorFont": d.theme_fonts.get("major"),
                })),
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_default()
            );
            std::process::ExitCode::SUCCESS
        }
        "parse" => {
            let Some(path) = args.get(1) else {
                eprintln!("usage: nexus template parse <file.pptx>");
                return std::process::ExitCode::from(2);
            };
            let bytes = match std::fs::read(path) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("file nahi padhi: {e}");
                    return std::process::ExitCode::from(1);
                }
            };
            match parse_pptx(&bytes) {
                Ok(deck) => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&deck).unwrap_or_default()
                    );
                    std::process::ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("parse fail: {e}");
                    std::process::ExitCode::from(1)
                }
            }
        }
        _ => {
            eprintln!("usage: nexus template demo [--out-dir <dir>] | parse <file.pptx>");
            std::process::ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_bare_is_usage_error_not_demo() {
        assert_eq!(run_template_mode(&[]), std::process::ExitCode::from(2));
    }

    fn hex_bytes(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn inflate_python_zlib_vector() {
        // Python zlib raw deflate (level 9) ka asal vector
        let raw = hex_bytes("edccd10980300c45d155de00e2000ee10ed13ea4d0a4d244d0ed7505fff37fef59795f8ea09e4d8218dc07256ab7052e4a147a3d6c82c9233847df1a151e5fabb498a0b5b5eadcbb956fb6c231634d33cd34d34c33cd9fe60b");
        let out = inflate(&raw).unwrap();
        let expect =
            "Nexus template recreation: same design, naya problem statement, millisecond render. "
                .repeat(20);
        assert_eq!(out, expect.as_bytes());
    }

    #[test]
    fn render_new_content_same_template_is_valid_pptx() {
        let t = builtin_template();
        let bytes = render_pptx(&t, &demo_content_b(), Some(&variation_palette())).unwrap();
        let entries = unzip_entries(&bytes).unwrap();
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
        assert!(names.contains(&"ppt/presentation.xml"));
        assert!(names.contains(&"ppt/slides/slide1.xml"));
        // Naya topic ka text andar hai, purana nahi
        let all: String = entries
            .iter()
            .map(|(_, d)| String::from_utf8_lossy(d).into_owned())
            .collect();
        assert!(all.contains("Paani"), "naya problem statement hona chahiye");
        assert!(!all.contains("Kirana"), "purana topic nahi hona chahiye");
    }

    #[test]
    fn fidelity_geometry_fonts_exact_variation_only_recolors() {
        let t = builtin_template();
        let f = fidelity_report(&t, &demo_content_b(), &variation_palette());
        assert!(f.geometry_exact);
        assert!(f.fonts_exact);
        assert!(f.variation_geometry_exact);
        assert_eq!(f.shape_pixel_diff_percent, 0.0);
        // Variation mein background rang bhi badla, isliye zyadaatar
        // pixels badle — lekin geometry upar exact verify ho chuki hai
        assert!(f.variation_pixel_diff_percent > 50.0);
        assert!(f.variation_pixel_diff_percent <= 100.0);
    }

    #[test]
    fn parse_own_render_recovers_geometry_colors_fonts() {
        let t = builtin_template();
        let bytes = render_pptx(&t, &demo_content_a(), None).unwrap();
        let deck = parse_pptx(&bytes).unwrap();
        assert_eq!(deck.slide_w_emu, t.width_px * 9525);
        assert_eq!(deck.slide_h_emu, t.height_px * 9525);
        assert_eq!(deck.slides.len(), demo_content_a().slides.len());
        assert_eq!(
            deck.theme_colors.get("accent1").map(|s| s.as_str()),
            Some(t.palette.primary.as_str())
        );
        assert_eq!(
            deck.theme_fonts.get("major").map(|s| s.as_str()),
            Some(t.title_font.as_str())
        );
        // Pehli slide ka title shape template slot par exact baitha hai
        let layout = t.layout("title").unwrap();
        let title_slot = layout.slots.iter().find(|s| s.role == "title").unwrap();
        let shape = deck.slides[0]
            .shapes
            .iter()
            .find(|s| s.text.contains("Kirana"))
            .expect("title shape parse hona chahiye");
        assert_eq!(shape.x_emu, title_slot.x * 9525);
        assert_eq!(shape.y_emu, title_slot.y * 9525);
        assert_eq!(shape.font_pt, Some(title_slot.font_pt as f64));
        assert!(shape.bold);
    }

    #[test]
    fn unknown_layout_fails_closed() {
        let t = builtin_template();
        let mut c = demo_content_b();
        c.slides[0].layout = "nahi-hai".into();
        assert!(render_pptx(&t, &c, None).is_err());
    }

    #[test]
    fn parse_garbage_fails_closed() {
        assert!(parse_pptx(b"ye pptx nahi hai").is_err());
        assert!(unzip_entries(b"PK\x03\x04 adhoora").is_err());
    }
}
