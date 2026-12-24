//! The ASCII character in the terminal, and its lip-sync.
//!
//! Pure and deterministic: a frame is a function of time and input, with no
//! clock, network or file state (the caller passes WAV bytes). Lip-sync has
//! two sources that meet in one renderer:
//!   1. text -> viseme timeline (Hinglish and English in Roman letters)
//!   2. WAV amplitude envelope -> how far the mouth is open
//!
//! The 100x43 template stays byte for byte as it is; overlays change only the
//! mouth, the eyes and, while it is animated, the density of single glyphs.
//! Neighbouring sounds are blended (coarticulation), the corners of the mouth
//! stay in place and both lips move together. The hood has a slow breath and
//! sway; a static `show` and the end of `boot` stand still.
//!
//! `--hud` frames the character with real work only: status, spoken words,
//! measured time and the lines the caller passes (`--hud-line`). With nothing
//! real to show the panel stays empty; there is no made-up telemetry. Eye
//! presets, mood and aggression are opt-in. See docs/AVATAR.md.

use serde_json::{json, Value};
use std::process::ExitCode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Idle,
    Listening,
    Thinking,
    Speaking,
    Happy,
    Error,
}

impl State {
    pub fn parse(s: &str) -> Option<State> {
        match s {
            "idle" => Some(State::Idle),
            "listening" => Some(State::Listening),
            "thinking" => Some(State::Thinking),
            "speaking" => Some(State::Speaking),
            "happy" => Some(State::Happy),
            "error" => Some(State::Error),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            State::Idle => "idle",
            State::Listening => "listening",
            State::Thinking => "thinking",
            State::Speaking => "speaking",
            State::Happy => "happy",
            State::Error => "error",
        }
    }
}

/// Munh ki shape class. Har viseme ka openness 0..1 bhi hai taaki
/// JSON consumer smooth animation bana sake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Viseme {
    Rest,
    Closed, // m b p — honth band
    Open,   // a — munh khula
    Wide,   // e i y — chauda
    Round,  // o u w — gol
    Teeth,  // s z f v sh — daant
    Tongue, // l t d n r — jeebh
    Back,   // k g h — gala
    Small,  // halka khula — WAV band 0 / chhoti awaaz
}

impl Viseme {
    pub fn name(self) -> &'static str {
        match self {
            Viseme::Rest => "rest",
            Viseme::Closed => "closed",
            Viseme::Open => "open",
            Viseme::Wide => "wide",
            Viseme::Round => "round",
            Viseme::Teeth => "teeth",
            Viseme::Tongue => "tongue",
            Viseme::Back => "back",
            Viseme::Small => "small",
        }
    }
    /// AVATAR-15: static viseme bhi wahi honth-aakar hai
    /// jo animated frame banata hai (mouth_shape_params) —
    /// kone bandhe, upar patla cupid-bow wala honth, neeche
    /// bhara honth/jabda zyada hilta hai, andar andheri
    /// texture. Circle/rectangle/oval wala dabba gaya.
    /// Rest = band honth (outline gayab nahi hoti).
    pub fn mouth_shape(self) -> [[u8; MOUTH_W]; MOUTH_H] {
        mouth_shape_params(self.lip_params())
    }
}

/// AVATAR-14 continuous lip parameters. Asal honth chaar
/// cheezon se bante hain: jaw kitna khula (aperture), kone
/// kitne phaile (spread, i/e), honth kitne gol aage (round,
/// o/u), aur honth mile hue hain ya nahi (seal, p/b/m).
/// Har frame inhi ka blend hai — pose jump nahi.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LipParams {
    pub aperture: f64,
    pub spread: f64,
    pub round: f64,
    pub seal: f64,
}

impl LipParams {
    pub const REST: LipParams = LipParams {
        aperture: 0.03,
        spread: 0.15,
        round: 0.0,
        seal: 0.3,
    };

    fn clamped(self) -> LipParams {
        LipParams {
            aperture: self.aperture.clamp(0.0, 1.0),
            spread: self.spread.clamp(0.0, 1.0),
            round: self.round.clamp(0.0, 1.0),
            seal: self.seal.clamp(0.0, 1.0),
        }
    }

    fn blend(self, other: LipParams, w: f64) -> LipParams {
        let w = w.clamp(0.0, 1.0);
        LipParams {
            aperture: self.aperture + w * (other.aperture - self.aperture),
            spread: self.spread + w * (other.spread - self.spread),
            round: self.round + w * (other.round - self.round),
            seal: self.seal + w * (other.seal - self.seal),
        }
        .clamped()
    }
}

impl Viseme {
    /// Har viseme ka lip target (research table: seal p/b/m,
    /// gol o/u/w, chauda e/i, bada khula a, daant s/z/f/v,
    /// jeebh wale beech mein, gala wale khule par kam).
    pub fn lip_params(self) -> LipParams {
        let (aperture, spread, round, seal) = match self {
            Viseme::Rest => (0.03, 0.15, 0.0, 0.3),
            Viseme::Closed => (0.0, 0.1, 0.0, 1.0),
            Viseme::Open => (1.0, 0.35, 0.0, 0.0),
            Viseme::Wide => (0.42, 1.0, 0.0, 0.0),
            Viseme::Round => (0.55, 0.0, 1.0, 0.0),
            Viseme::Teeth => (0.28, 0.65, 0.0, 0.1),
            Viseme::Tongue => (0.5, 0.3, 0.1, 0.0),
            Viseme::Back => (0.68, 0.2, 0.25, 0.0),
            Viseme::Small => (0.22, 0.25, 0.1, 0.0),
        };
        LipParams {
            aperture,
            spread,
            round,
            seal,
        }
    }

    /// Dominance (Cohen-Massaro): har viseme samay mein ek
    /// ghanti (bump) hai jo munh ko apni taraf kheenchti hai.
    /// Seal tez aur majboot (p/b/m par honth sach mein
    /// milte hain), rounding lambi (gol honth pehle se
    /// banna shuru hote hain). (sigma_ms, amplitude,
    /// anticipation_factor) — centre se pehle ghanti chaudi,
    /// kyunki honth agle sound ki taiyaari pehle karte hain.
    fn dominance(self) -> (f64, f64, f64) {
        match self {
            Viseme::Closed => (46.0, 3.4, 2.1),
            Viseme::Round => (105.0, 1.15, 1.6),
            Viseme::Open => (95.0, 1.2, 1.3),
            Viseme::Wide => (90.0, 1.0, 1.35),
            Viseme::Rest => (85.0, 0.9, 1.2),
            Viseme::Teeth => (70.0, 0.9, 1.3),
            Viseme::Tongue => (75.0, 0.85, 1.3),
            Viseme::Back => (80.0, 0.9, 1.3),
            Viseme::Small => (80.0, 0.8, 1.3),
        }
    }
}

/// Timeline ke kisi pal par lip params: sab padosi viseme
/// ka dominance-weighted blend. Isi se beech ki position
/// aur anticipation aata hai — koi pose jump nahi.
pub fn lip_params_at(tl: &[TimedViseme], t_ms: f64) -> LipParams {
    // Halka rest baseline: timeline se door munh aaram par.
    let (mut sum_w, mut acc) = (0.12f64, [0.0f64; 4]);
    let rest = LipParams::REST;
    acc[0] += 0.12 * rest.aperture;
    acc[1] += 0.12 * rest.spread;
    acc[2] += 0.12 * rest.round;
    acc[3] += 0.12 * rest.seal;
    for v in tl {
        let centre = v.start_ms as f64 + v.dur_ms as f64 / 2.0;
        let dt = t_ms - centre;
        let (sigma, amp, anticipation) = v.viseme.dominance();
        let sigma = if dt < 0.0 {
            sigma * anticipation
        } else {
            sigma
        };
        if dt.abs() > sigma * 3.0 {
            continue;
        }
        let w = amp * (-(dt / sigma).powi(2)).exp();
        let p = v.viseme.lip_params();
        sum_w += w;
        acc[0] += w * p.aperture;
        acc[1] += w * p.spread;
        acc[2] += w * p.round;
        acc[3] += w * p.seal;
    }
    LipParams {
        aperture: acc[0] / sum_w,
        spread: acc[1] / sum_w,
        round: acc[2] / sum_w,
        seal: acc[3] / sum_w,
    }
    .clamped()
}

/// Lip params -> sabse paas wala viseme label (JSON compat
/// ke liye; asal aakriti params se banti hai, label se nahi).
pub fn classify_lip_params(p: LipParams) -> Viseme {
    if p.seal >= 0.55 {
        return Viseme::Closed;
    }
    if p.aperture < 0.09 {
        return Viseme::Rest;
    }
    const ALL: [Viseme; 9] = [
        Viseme::Rest,
        Viseme::Closed,
        Viseme::Open,
        Viseme::Wide,
        Viseme::Round,
        Viseme::Teeth,
        Viseme::Tongue,
        Viseme::Back,
        Viseme::Small,
    ];
    let mut best = (Viseme::Small, f64::INFINITY);
    for v in ALL {
        let q = v.lip_params();
        let d = (p.aperture - q.aperture).powi(2)
            + 0.7 * (p.spread - q.spread).powi(2)
            + 0.7 * (p.round - q.round).powi(2)
            + (p.seal - q.seal).powi(2);
        if d < best.1 {
            best = (v, d);
        }
    }
    best.0
}

/// Asymmetric smoothing: jaw khulna tez (~50ms), band hona
/// dheere (~100ms) taaki thahraav par munh aaram se band
/// ho; seal lagna sabse tez (~32ms, p/b/m), khulna dheere;
/// spread/round beech mein (~75ms). Yahi human touch hai —
/// har channel apni raftaar se hilta hai.
struct LipAnimator {
    current: LipParams,
}

impl LipAnimator {
    fn new() -> Self {
        LipAnimator {
            current: LipParams::REST,
        }
    }

    fn step(&mut self, target: LipParams, dt_ms: f64) -> LipParams {
        let dt = (dt_ms / 1000.0).max(0.001);
        let alpha = |tau_ms: f64| 1.0 - (-dt / (tau_ms / 1000.0)).exp();
        let c = self.current;
        // AVATAR-16: movement aur subtle — khulna/band
        // dono dheere, sirf seal (p/b/m) tez rehta hai.
        let aperture_tau = if target.seal > 0.6 && target.aperture < c.aperture {
            30.0 // closure: honth milne hon toh munh jaldi band
        } else if target.aperture > c.aperture {
            78.0
        } else {
            135.0
        };
        let seal_tau = if target.seal > c.seal { 32.0 } else { 65.0 };
        self.current = LipParams {
            aperture: c.aperture + alpha(aperture_tau) * (target.aperture - c.aperture),
            spread: c.spread + alpha(95.0) * (target.spread - c.spread),
            round: c.round + alpha(95.0) * (target.round - c.round),
            seal: c.seal + alpha(seal_tau) * (target.seal - c.seal),
        }
        .clamped();
        self.current
    }
}

/// AVATAR-15 continuous params -> honth ki aakriti (5x17). munh
/// circle/rectangle/oval jaisi random aakriti leta tha. Research: asal munh
/// ghira hua dabba nahi hai — do honth ki lakeerein hain jo bandhe hue konon
/// (commissure) par milti hain. Upar wala honth patla, beech mein cupid-bow
/// ka halka jhukaav, kam hilta hai; neeche wala honth bhara hua, jabde ke
/// saath zyada hilta hai. Kone khulne par nahi phailte (chaudaai sirf
/// spread/round se), aam bolne mein munh halka khula slit jaisa rehta hai,
/// bada khulna sirf zor par (aperture dabaa hua), aur andar saaf kaala dabba
/// nahi — andheri asaman texture hai. Khade kinare ('|', '(', ')') bilkul
/// nahi. 0 byte = template rakho.
pub fn mouth_shape_params(p: LipParams) -> [[u8; MOUTH_W]; MOUTH_H] {
    let p = p.clamped();
    let eff = p.aperture * (1.0 - p.seal);
    // Khulna dabaa hua: beech aperture = halka slit, poora
    // khulna sirf aperture ke aakhri hisse mein.
    let e = eff.powf(1.35);
    // Chaudaai sirf spread/round se; aperture kone nahi
    // phailata (asal kone bandhe rehte hain).
    let half = (5.7 + p.spread * 1.35 - p.round * 2.1).clamp(3.2, 7.1);
    // Upar wala honth kam, neeche wala/jabda zyada.
    // AVATAR-16: dono amp halke aur beech aperture aur
    // dabaa hua — aam bolne mein honth bahut kam hilte
    // hain, bada khulna sirf poore zor par.
    // AVATAR-17: upar ka amp/exponent itna rakha ki aam
    // bolne (eff ~0.45) par upar wala bhi seam se ek
    // row uthe, neeche wale ke saath sync mein; pehle
    // threshold ~0.78 tha isliye upar static lagta tha.
    // Poora khulna ab bhi seam se ek hi row hai.
    let up_amp = eff.powf(1.1) * (1.08 - p.round * 0.18);
    let lo_amp = eff.powf(1.05) * (1.38 - p.round * 0.42);
    let centre = (MOUTH_W / 2) as isize;
    // Har column par upar/neeche honth ki lakeer ki unchaai.
    let mut pts: Vec<(isize, f64, f64)> = Vec::new();
    for dx in -centre..=centre {
        let u = dx.unsigned_abs() as f64 / half;
        if u > 1.0 {
            continue;
        }
        // Kone ki taraf lakeerein milti hain, beech mein
        // khula hissa chauda rehta hai (slit, andakar nahi).
        let prof = (1.0 - u.powf(2.8)).max(0.0).powf(0.58);
        // Cupid-bow: do halki chotiyaan (dx +-2), beech
        // mein halka jhukaav (tubercle).
        let peak = half * 0.34;
        let cupid = (0.13 * (-((dx.unsigned_abs() as f64 - peak) / 1.2).powi(2)).exp()
            - 0.12 * (-(dx as f64 / 1.05).powi(2)).exp())
            * (0.15 + 0.85 * (eff * 1.8).min(1.0))
            * (1.0 - p.round * 0.55);
        let mut uy = 2.0 - up_amp * prof - cupid;
        // Halki asamanata: daahina taraf jabda zara zyada
        // khulta hai (asal bolne mein aam hai).
        let asym = if dx > 0 { 1.03 } else { 0.97 };
        let mut ly = 2.0 + lo_amp * prof * asym;
        if u > 0.93 {
            uy = 2.0;
            ly = 2.0;
        }
        pts.push((dx, uy, ly));
    }
    let mut shape = [[0u8; MOUTH_W]; MOUTH_H];
    let col = |dx: isize| (centre + dx) as usize;
    // Andar ka hissa pehle: andheri asaman texture, beech
    // mein sabse gehra. Saaf kaala rectangle kabhi nahi.
    for &(dx, uy, ly) in &pts {
        let (ur, lr) = ((uy + 0.30).floor() as isize, (ly + 0.38).floor() as isize);
        for y in (ur + 1)..lr {
            let x = col(dx);
            shape[y as usize][x] = if p.spread > 0.6 && y == 2 && (dx as f64).abs() < half * 0.7 {
                // Chauda/kam khula: daant ki tooti lakeer.
                if x % 3 == 0 {
                    b':'
                } else {
                    b'='
                }
            } else if dx.abs() <= 1 && (y as f64 - uy).min(ly - y as f64) > 0.65 {
                // Sirf sabse gehra beech ka hissa khaali.
                b' '
            } else if matches!(
                (x * 11 + y as usize * 17 + (dx * dx) as usize + (eff * 12.0) as usize) % 9,
                0 | 4
            ) {
                // AVATAR-20: andar ki texture kam regular,
                // ;:;: wala checkerboard nahi.
                b':'
            } else if (x * 3 + y as usize * 5).is_multiple_of(7) {
                b';'
            } else {
                // AVATAR-16: 0 = template texture bachi
                // rahe, honth ke neeche/andar gayab nahi.
                0
            };
        }
        // Neeche wale honth ki bharaai: zor par lakeer ke
        // neeche beech mein ek halki lakeer aur.
        if e > 0.65 && lr + 1 < MOUTH_H as isize && dx.abs() <= 2 {
            // Beech mein halki chhaon, kinare texture —
            // seedhi lakeer nahi, neeche ki texture bachi.
            shape[(lr + 1) as usize][col(dx)] = match dx {
                0 => b'_',
                -1 => b':',
                _ => b';',
            };
        }
        // Honth ke neeche halki chhaon jo khulne ke saath
        // banti hai — texture gayab nahi hoti, aur chhote
        // badlaav se movement jeevant lagta hai.
        if e <= 0.65 && lr + 1 < MOUTH_H as isize {
            if dx == 0 && eff > 0.25 {
                shape[(lr + 1) as usize][col(dx)] = b':';
            } else if dx.abs() == 1 && eff > 0.5 {
                shape[(lr + 1) as usize][col(dx)] = b';';
            }
        }
        // Halka parta munh: neeche wala honth seam se alag
        // hona shuru, beech mein chhoti lakeer.
        if eff > 0.08 && lr == 2 && dx.abs() <= if eff > 0.27 { 1 } else { 0 } {
            // AVATAR-20: parta hua hint bhi curve mein,
            // seedhi ___ patti nahi.
            shape[3][col(dx)] = if dx == 0 { b'_' } else { b'~' };
        }
    }
    // Honth ki lakeerein.
    for (i, &(dx, uy, ly)) in pts.iter().enumerate() {
        let (ur, lr) = ((uy + 0.30).floor() as isize, (ly + 0.38).floor() as isize);
        let corner = (dx as f64).abs() >= half - 0.6;
        if ur == lr {
            shape[ur as usize][col(dx)] = if corner {
                b','
            } else if dx == 0 {
                b'v'
            } else if p.spread > 0.6 && dx.abs() <= 3 {
                b'='
            } else if dx.abs() <= 2 || (dx.abs() == 3 && eff > 0.15 && p.seal < 0.6) {
                b'~'
            } else {
                b'-'
            };
        } else {
            // AVATAR-16: lakeer kandhon par halki glyph
            // se texture mein ghulti hai, chipki seedhi
            // patti nahi banti.
            shape[ur as usize][col(dx)] = if corner {
                b','
            } else if dx == 0 {
                b'v'
            } else if p.spread > 0.6 && dx.abs() <= 3 {
                b'='
            } else if (dx as f64).abs() <= 0.8 + eff * 1.7 {
                b'~'
            } else {
                b'-'
            };
            shape[lr as usize][col(dx)] = if corner {
                b'\''
            } else if dx.abs() <= 1 {
                // AVATAR-20: beech bhara hissa hi '_',
                // kandhe '~' se curve banate hain —
                // seedhi _____ patti nahi.
                b'_'
            } else if dx.abs() == 2 && eff > 0.25 {
                b'~'
            } else if dx == 3 && eff > 0.45 {
                // Daahina jabda zara zyada: chhota jeevant
                // badlaav, dono taraf ek jaisa nahi.
                b'~'
            } else {
                b'-'
            };
        }
        // Lakeer ek row se doosri row par jaaye toh beech
        // ka kadam bhi lakeer glyph se bharo — tooti lakeer
        // ya khada kinara nahi banta.
        if let Some(&(ndx, nuy, nly)) = pts.get(i + 1) {
            for (a, b, glyph, at_next) in [(uy, nuy, b'~', false), (ly, nly, b'-', true)] {
                let bias = if at_next { 0.38 } else { 0.30 };
                let (ra, rb) = ((a + bias).floor() as isize, (b + bias).floor() as isize);
                if ra != rb {
                    let y = ra.min(rb) + 1;
                    if y < ra.max(rb) || (ra - rb).abs() == 1 {
                        let x = col(if at_next { ndx } else { dx });
                        if shape[y as usize][x] == 0 || shape[y as usize][x] == b' ' {
                            shape[y as usize][x] = glyph;
                        }
                    }
                }
            }
        }
    }
    // Kone seam par bandhe hue.
    shape[2][(centre as f64 - half).round() as usize] = b',';
    shape[2][(centre as f64 + half).round() as usize] = b',';

    // AVATAR-20 detailing: cupid-bow ke upar philtrum ki
    // do halki lakeerein (dim ':'), sirf bolte samay —
    // band munh par template waisa hi. Aur zor par
    // neeche wale honth ke neeche chhaon ka chhota arc
    // (:_:) taaki bharaai dikhe; texture gayab nahi,
    // sirf beech ke teen cell badalte hain.
    if eff > 0.25 && p.round < 0.6 {
        shape[0][col(-2)] = b':';
        shape[0][col(2)] = b':';
    }
    if e > 0.65 {
        shape[MOUTH_H - 1][col(-1)] = b':';
        shape[MOUTH_H - 1][col(0)] = b'_';
        shape[MOUTH_H - 1][col(1)] = b':';
    }

    // AVATAR-18 edge anti-aliasing: patli lakeer ghane
    // number se seedha na takraaye. Kinare ke cell par
    // curve ke sub-cell coverage ke hisaab se beech wali
    // density ka fringe glyph aata hai — number ->
    // fringe -> lakeer. Curve hilne par coverage dheere
    // badalta hai, isliye samay mein bhi number ek
    // jhatke mein gayab/judte nahi. Band munh (eff kam)
    // par fringe nahi, template waisa hi rehta hai.
    if eff > 0.12 {
        let density = |b: u8| -> f64 {
            match b {
                b' ' => 0.0,
                b'.' => 0.08,
                b':' => 0.15,
                b';' => 0.22,
                b',' => 0.18,
                b'\'' => 0.12,
                b'~' | b'_' => 0.30,
                b'-' | b'v' => 0.35,
                b'=' => 0.45,
                b'7' => 0.35,
                b'3' => 0.45,
                b'5' => 0.55,
                b'6' => 0.68,
                b'#' => 0.70,
                b'%' => 0.75,
                b'8' | b'9' => 0.80,
                b'@' => 0.90,
                _ => 0.50,
            }
        };
        // Fringe glyph: template density aur lakeer density
        // (0.35) ka coverage-blend, ramp par sabse paas
        // wala. Blend template ke paas ho toh 0 (template
        // rakho) — number bina wajah nahi hatta.
        let fringe = |y: isize, x: usize, cov: f64| -> u8 {
            // AVATAR-19: fringe sirf kandhon/konon par
            // (|dx| >= 5), jahan curve mudti hai aur block
            // katna dikhta tha. Beech mein lakeer ghani
            // texture se seedha takraati hai — wahi sharp
            // kinara hai. Pehle fringe poori patti thi
            // (ausat 18.9 cell), lakeer unmein ghul gayi.
            if cov < 0.10 || (x as isize - centre).abs() < 5 {
                return 0;
            }
            let template_b = TEMPLATE[MOUTH_ROW + y as usize].as_bytes()[MOUTH_COL + x];
            let td = density(template_b);
            let blended = td * (1.0 - cov) + 0.35 * cov;
            if (blended - td).abs() < 0.10 {
                return 0;
            }
            [
                (b':', 0.15),
                (b';', 0.22),
                (b'7', 0.35),
                (b'3', 0.45),
                (b'5', 0.55),
                (b'6', 0.68),
            ]
            .iter()
            .min_by(|a, b| (a.1 - blended).abs().total_cmp(&(b.1 - blended).abs()))
            .map(|(g, _)| *g)
            .unwrap_or(0)
        };
        let cover = |dist: f64| ((1.35 - dist) / 0.9).clamp(0.0, 0.75);
        for &(dx, uy, ly) in &pts {
            let x = col(dx);
            let (ur, lr) = ((uy + 0.30).floor() as isize, (ly + 0.38).floor() as isize);
            // Upar lakeer ke upar aur neeche lakeer ke
            // neeche fringe (bahar wala kinara) — sirf
            // khaali (template) cell par. Munh ke andar
            // lakeer ke just andar halki andheri texture
            // (';') — andar ka kinara bhi number se seedha
            // na kate, aur andar chamak bhi na aaye.
            for (y, dist) in [
                (ur - 1, uy - (ur - 1) as f64),
                (lr + 1, (lr + 1) as f64 - ly),
            ] {
                if (0..MOUTH_H as isize).contains(&y)
                    && shape[y as usize][x] == 0
                    && y != ur
                    && y != lr
                {
                    shape[y as usize][x] = fringe(y, x, cover(dist).max(0.45));
                }
            }
            if eff > 0.32 {
                for y in [ur + 1, lr - 1] {
                    if y > ur && y < lr && shape[y as usize][x] == 0 {
                        shape[y as usize][x] = b';';
                    }
                }
            }
        }
        // Kone ke bahar horizontal fringe: lakeer ke sire
        // number mein ghulte hue khatm hon, kate hue nahi.
        // Sirf |dx| <= 7 (box kinara template hi rahe).
        if let (Some(&(first_dx, first_uy, first_ly)), Some(&(last_dx, last_uy, last_ly))) =
            (pts.first(), pts.last())
        {
            for (edge_dx, uy, ly, sign) in [
                (first_dx, first_uy, first_ly, -1isize),
                (last_dx, last_uy, last_ly, 1isize),
            ] {
                let (ur, lr) = ((uy + 0.30).floor() as isize, (ly + 0.38).floor() as isize);
                for step in 1..=1isize {
                    let dx = edge_dx + sign * step;
                    if dx.abs() > 7 {
                        continue;
                    }
                    let dist = dx.unsigned_abs() as f64 - half;
                    let cov = ((1.85 - dist) / 1.1).clamp(0.0, 0.80);
                    for y in [ur, 2, lr] {
                        let x = col(dx);
                        if shape[y as usize][x] == 0 {
                            shape[y as usize][x] = fringe(y, x, cov);
                        }
                    }
                }
            }
        }
    }
    shape
}

/// AVATAR-06 eye preset (RaOne v7 render.h profile()): (aperture, angle,
/// gain, span) asal package ke number hain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EyePreset {
    Film,
    Wrath,
    Arena,
}

impl EyePreset {
    pub fn parse(s: &str) -> Option<EyePreset> {
        match s {
            "film" => Some(EyePreset::Film),
            "wrath" => Some(EyePreset::Wrath),
            "arena" => Some(EyePreset::Arena),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            EyePreset::Film => "film",
            EyePreset::Wrath => "wrath",
            EyePreset::Arena => "arena",
        }
    }
    pub fn params(self) -> (f64, f64, f64, f64) {
        match self {
            EyePreset::Film => (1.0, 0.0, 1.0, 1.0),
            EyePreset::Wrath => (1.55, 0.035, 1.18, 1.025),
            EyePreset::Arena => (2.55, -0.128, 1.045, 0.97),
        }
    }
    fn eye_strings(self) -> [&'static str; 2] {
        // Astra quantization: aperture -> luminous width,
        // angle -> slope glyph, span -> wrath anchors bahar.
        match self {
            EyePreset::Film => ["  @@;  ", "  ;@@  "],
            EyePreset::Wrath => [" /@@;::", "::;@@\\ "],
            EyePreset::Arena => ["\\@@@;::", "::;@@@/"],
        }
    }
}

/// AVATAR-06 mood (RaOne v7 mood 0-3): calm/angry/alert/smirk. Angry = rage
/// (aura dugna, brow neeche), alert = surprise (opening +16%, brow upar),
/// smirk = smile (asymmetric lift).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mood {
    Calm,
    Alert,
    Angry,
    Smirk,
}

impl Mood {
    pub fn parse(s: &str) -> Option<Mood> {
        match s {
            "calm" => Some(Mood::Calm),
            "alert" => Some(Mood::Alert),
            "angry" => Some(Mood::Angry),
            "smirk" => Some(Mood::Smirk),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Mood::Calm => "calm",
            Mood::Alert => "alert",
            Mood::Angry => "angry",
            Mood::Smirk => "smirk",
        }
    }
}

/// Opt-in style. Default film/calm, koi accent/aggression nahi;
/// CLI par koi style flag na ho toh ye banta hi nahi aur purana
/// render raasta byte-by-byte waisa rehta hai.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AvatarStyle {
    pub eyes: EyePreset,
    pub mood: Mood,
    pub aggression: bool,
}

impl Default for AvatarStyle {
    fn default() -> Self {
        AvatarStyle {
            eyes: EyePreset::Film,
            mood: Mood::Calm,
            aggression: false,
        }
    }
}

/// RaOne v7 lips.py pose table: (opening, rounding, spreading, closure) har
/// pose ke asal number.
#[allow(dead_code)] // phoneme-track consumer ke liye public API
pub fn lip_pose(name: &str) -> Option<[f64; 4]> {
    Some(match name {
        "rest" => [0.0, 0.0, 0.0, 0.0],
        "seal" => [0.0, 0.0, 0.0, 1.0],
        "bite" => [0.12, 0.0, 0.28, 0.36],
        "wide" => [0.41, 0.0, 1.0, 0.0],
        "open" => [0.99, 0.0, 0.12, 0.0],
        "oh" => [0.68, 0.81, 0.0, 0.0],
        "oo" => [0.38, 1.0, 0.0, 0.0],
        "mid" => [0.62, 0.0, 0.14, 0.0],
        "teeth" => [0.15, 0.0, 0.48, 0.0],
        "tongue" => [0.31, 0.04, 0.16, 0.0],
        "sh" => [0.26, 0.56, 0.0, 0.0],
        _ => return None,
    })
}

/// Package pose -> Nexus ke 8 viseme (Astra mapping).
#[allow(dead_code)] // phoneme-track consumer ke liye public API
pub fn lip_pose_viseme(name: &str) -> Option<Viseme> {
    Some(match name {
        "rest" => Viseme::Rest,
        "seal" => Viseme::Closed,
        "bite" | "teeth" => Viseme::Teeth,
        "wide" => Viseme::Wide,
        "open" | "mid" => Viseme::Open,
        "oh" | "oo" => Viseme::Round,
        "tongue" => Viseme::Tongue,
        "sh" => Viseme::Back,
        _ => return None,
    })
}

/// Coarticulation kernel (lips.py track): -40..+40ms par
/// weights 1,2,4,2,1 / 10. Munh ek pose se doosri mein
/// ghul kar jaata hai, jhatke se nahi.
#[allow(dead_code)] // phoneme-track consumer ke liye public API
pub fn coarticulate(samples: [[f64; 4]; 5]) -> [f64; 4] {
    const W: [f64; 5] = [1.0, 2.0, 4.0, 2.0, 1.0];
    let mut out = [0.0f64; 4];
    for (sample, w) in samples.iter().zip(W.iter()) {
        for j in 0..4 {
            out[j] += sample[j] * w / 10.0;
        }
    }
    out
}

/// Filtered lip vector -> viseme. Seal >= .5 par munh band
/// (m/b/p par honth sach mein milte hain), warna sabse paas
/// wala package prototype (squared Euclidean, table order tie).
#[allow(dead_code)] // phoneme-track consumer ke liye public API
pub fn classify_lip_pose(v: [f64; 4]) -> Viseme {
    if v[3] >= 0.5 {
        return Viseme::Closed;
    }
    const NAMES: [&str; 11] = [
        "rest", "seal", "bite", "wide", "open", "oh", "oo", "mid", "teeth", "tongue", "sh",
    ];
    let mut best = ("rest", f64::INFINITY);
    for name in NAMES {
        let p = lip_pose(name).expect("table pose");
        let d: f64 = (0..4).map(|j| (v[j] - p[j]).powi(2)).sum();
        if d < best.1 {
            best = (name, d);
        }
    }
    lip_pose_viseme(best.0).expect("mapped pose")
}

pub const FRAME_W: usize = 100;
pub const FRAME_H: usize = 43;
// AVATAR-03: pehle 29/44 tha (chin highlight par). Photo anatomy:
// eyes row 17, lip seam eyes->chin ka ~65% => centre col 50
// (aankhon ke centres 41/58 ka midpoint 49.5). Astra estimate.
// AVATAR-13: envelope rows 24-28, band seam beech row 26 par;
// upper lip khulne par row 24 tak, lower row 28 tak.
pub const MOUTH_ROW: usize = 24;
pub const MOUTH_COL: usize = 42;
pub const MOUTH_W: usize = 17;
pub const MOUTH_H: usize = 5;

const EYE_ROW: usize = 17;
const EYE_W: usize = 7;

const fn avatar_pad_row(s: &str) -> [u8; FRAME_W] {
    let input = s.as_bytes();
    assert!(input.len() <= FRAME_W);
    let mut out = [b' '; FRAME_W];
    let mut i = 0;
    while i < input.len() {
        assert!(input[i] >= b' ' && input[i] <= b'~');
        out[i] = input[i];
        i += 1;
    }
    out
}

macro_rules! avatar_row {
    ($s:literal) => {{
        const BYTES: [u8; FRAME_W] = avatar_pad_row($s);
        const TEXT: &str = match std::str::from_utf8(&BYTES) {
            Ok(s) => s,
            Err(_) => panic!("avatar template must be ASCII"),
        };
        TEXT
    }};
}

pub const TEMPLATE: [&str; 43] = [
    avatar_row!(""),
    avatar_row!("                                        ;;;;;;;;::;;;:;;;;;:"),
    avatar_row!("                                    :;8;;;;:;;;;;;;;;;;;;;;;;;;"),
    avatar_row!("                                  ;898;;;;88888888;;88888888;;88;"),
    avatar_row!("                                ;9998;;;89988888;;;;88888888;;;;89;"),
    avatar_row!("                               898;;;;;9998;;;;;;888888888888;;;;898"),
    avatar_row!("                             :99;;;8888888;;;;8999999998;88888888;;8;"),
    avatar_row!("                            ;8;8889999898;;88999999999998888;;88998;88"),
    avatar_row!("                           898899998898;;;8999#######9999998;;;;8899998"),
    avatar_row!("                          89999999988;;;;;99##988;;8899#9998;;;;;;999998"),
    avatar_row!("                         ;999999898;;;;;99#98:         89#998;;;;;899999;"),
    avatar_row!("                        :99998;;98;;;;8999;              89998;;;;;;89999"),
    avatar_row!("                        9999;;;98;;;89#9;       :;::       8999;;;;;;99998"),
    avatar_row!("                       8998;;;88::;9#98     :;;;;;;;;;;      999;;;;;;8999;"),
    avatar_row!("                      ;998;;;;;:;99#8     ;;;;888888;;;;;     ;998;;;;;;899"),
    avatar_row!("                      998;;;;;;8998   :;;8889888;88;8888888;:   9#9;;;;;;898"),
    avatar_row!("                     8#9;;;;899#8     ;;;;888898;88;899888;;;:   89998;;;;99"),
    avatar_row!("                     998;;;9998       8#@@#98 ;; 88 ;;:89#@@#8     9998;;;;98"),
    avatar_row!("                    898;;89#9;    ;:   89998;    98    ;8999;   :   89998;;89"),
    avatar_row!("                    98::8##9      ;88;;:   :;;; ;98: ;;;    :;88;    ;9#98;;98"),
    avatar_row!("                   89  9#98        :888888888; :8#9;  ;;88899988;      8998;89"),
    avatar_row!("                   9; 9#8        ::  ;89#9888 ;89@#88:;8888998;  :      ;998;8;"),
    avatar_row!("                  88 998          ;    898;88:889##888:888;88   ;         89988"),
    avatar_row!("                  8;99:           :;    8;8888;      :8998;8;  :;          ;998"),
    avatar_row!("                 ;898     ;;       ;:   ;;8999988;;889999988;:;;:      ;;    99;"),
    avatar_row!("                 ;98       ;;      :;   ;88888888888;;889@#8;;;;:     ;8;     98"),
    avatar_row!("                 89    ;;;:;8;      ;;::;88;;;;89999888;;998;;;;      88  ;;  88"),
    avatar_row!("                 ;98     ;8;88       :;:;88888;;;;;;;8999988;;;      88:  8;;;9;"),
    avatar_row!("                  ;98     :898;         ;;888888889888899988;       88:  ;8899;"),
    avatar_row!("                    998     ;98          :;8889##@@##98899;        ;8;  :9998"),
    avatar_row!("                     8998    88            :;8899999988;;          88  ;9988"),
    avatar_row!("                    ;8 899;  88      ;;       ::;;;;;;       :     9; 898 88"),
    avatar_row!("                    ;9; ;99; 8;      :;;:                  ;;;     8;;98 ;99"),
    avatar_row!("                    89;; :98:8         ;;;    :;;;;;;;    ;;;      ;;89  ;899;"),
    avatar_row!("                 ;99#9;;  888;          ;8;   ;;89988;   ;8;        ;98 :;;8##99;"),
    avatar_row!("             ;89999;99;;; ;8;   ;;;;;:   ;8;  :;8998;;  ;;   :;;;;   89  ;;89;999998;"),
    avatar_row!("          ;899999998 898; :8  ;888888888;  ;;  ;;998;  ;;8888898888;  8; ;89; 8999999998;"),
    avatar_row!("       ;88998;;99999; 8888;8          ;8898;;:  ;88;  89988;       ;: 8;898; 8999998;;89998;"),
    avatar_row!("    ;;888;;;:;;;89999;  ;;8888888;;      :8898;  8; ;988       ;;;8888888; :8999998;;;:;;;888;;"),
    avatar_row!("  ;8;;;;;;;;;;;;;;99#988;    ;;8899988;      888;; 88;     ;88999888;:   ;8899999;;;;;;;;;;;;;;8;"),
    avatar_row!(" ;8;;;;;;;;;;;;;;;;899988;;;;;:   :;8888888:   :;;;;   ;899988;;   ::;;;;8899988;;;;;;;;;;;;;;;;88"),
    avatar_row!(":;;;;;;;;;;;;;;;;;;;  :;;;;;;;;;;;;:   ;;888;;;  :  ;88888;   :;;;;;;;;;;;;;:::;;;;;;;;;;;;;;;;;;;;"),
    avatar_row!("                                                    ::"),
];

fn avatar_eye_columns() -> [usize; 2] {
    [
        TEMPLATE[EYE_ROW]
            .find("8#@@#98")
            .expect("left template eye"),
        TEMPLATE[EYE_ROW]
            .find("89#@@#8")
            .expect("right template eye"),
    ]
}

fn avatar_overlay(row: &mut String, col: usize, width: usize, text: &str) {
    assert!(text.is_ascii());
    assert_eq!(text.len(), width);
    assert!(col + width <= row.len());
    row.replace_range(col..col + width, text);
}

pub fn render_frame(state: State, viseme: Viseme, t_ms: u64) -> Vec<String> {
    render_frame_eyes(state, viseme, t_ms, None)
}

/// AVATAR-08 corner fill: sirf dono upar wale corner
/// (rows 10-16, chehre ke dono taraf ke khaali hisse jo
/// kaale dark jaise dikhte the) halki ':'/';' texture se
/// bharte hain. Uske neeche sab pehle jaisa — template ke
/// asal glyph ek bhi nahi badalta, munh/aankh overlay iske
/// baad lagta hai.
fn avatar_fill_corner_dark(rows: &mut [String]) {
    for (row, line) in rows.iter_mut().enumerate().take(17).skip(10) {
        let mut bytes = line.clone().into_bytes();
        let Some(first) = bytes.iter().position(|b| *b != b' ') else {
            continue;
        };
        let last = bytes.iter().rposition(|b| *b != b' ').unwrap();
        for (col, cell) in bytes.iter_mut().enumerate().take(last + 1).skip(first) {
            if *cell == b' ' {
                *cell = if (row * 31 + col * 17) % 3 == 0 {
                    b';'
                } else {
                    b':'
                };
            }
        }
        *line = String::from_utf8(bytes).expect("fill ASCII hai");
    }
}

/// Eye override boot ignition / speech-onset accent ke liye hai;
/// None par state wali aankhein (blink samet) lagti hain.
fn render_frame_eyes(
    state: State,
    viseme: Viseme,
    t_ms: u64,
    eye_override: Option<[&str; 2]>,
) -> Vec<String> {
    render_frame_shape(state, viseme.mouth_shape(), t_ms, eye_override)
}

/// AVATAR-14: animated frame continuous lip params se.
fn render_frame_lip(
    state: State,
    params: LipParams,
    t_ms: u64,
    eye_override: Option<[&str; 2]>,
) -> Vec<String> {
    render_frame_shape(state, mouth_shape_params(params), t_ms, eye_override)
}

fn render_frame_shape(
    state: State,
    shape: [[u8; MOUTH_W]; MOUTH_H],
    t_ms: u64,
    eye_override: Option<[&str; 2]>,
) -> Vec<String> {
    let mut rows: Vec<String> = TEMPLATE.iter().map(|s| (*s).to_owned()).collect();
    avatar_fill_corner_dark(&mut rows);

    // AVATAR-13: rest par bhi band honth ki outline rehti hai.
    // Shape ka 0 byte template texture preserve karta hai —
    // sirf asal lips badalte hain, rectangle erase nahi hota.
    {
        for (offset, line) in shape.iter().enumerate() {
            let row = &mut rows[MOUTH_ROW + offset];
            let mut bytes = row.clone().into_bytes();
            for (i, &b) in line.iter().enumerate() {
                if b != 0 {
                    bytes[MOUTH_COL + i] = b;
                }
            }
            *row = String::from_utf8(bytes).expect("mouth shape ASCII hai");
        }
    }

    // AVATAR-04 (Astra Ra-One frames 42:30): chhoti narrow, halki asymmetric
    // bright slits — bade round LED eyes nahi. Halo sirf ek dim ';' hai,
    // baaki andhera (space) chehre mein ghulta hai.
    let blink = t_ms % 3400 < 120;
    let eyes = if let Some(over) = eye_override {
        over
    } else if blink {
        [" ;---; ", " ;---; "]
    } else {
        match state {
            State::Idle | State::Speaking => ["  @@;  ", "  ;@@  "],
            State::Listening => ["  OO;  ", "  ;OO  "],
            State::Thinking => ["  @@;  ", " ;---; "],
            State::Happy => ["  ^^;  ", "  ;^^  "],
            State::Error => ["  XX;  ", "  ;XX  "],
        }
    };
    for (col, text) in avatar_eye_columns().iter().zip(eyes.iter()) {
        avatar_overlay(&mut rows[EYE_ROW], *col, EYE_W, text);
    }

    debug_assert_eq!(rows.len(), FRAME_H);
    debug_assert!(rows.iter().all(|r| r.is_ascii() && r.len() == FRAME_W));
    rows
}

/// AVATAR-21 alive motion ke phase: saans (breath) aur
/// sar ka halka sway. Deterministic — clock/random nahi,
/// t_ms hi sach hai. Saans ~13/min (4.6s), sway 7.3s,
/// dono ka mel kabhi ek jaisa dohraav nahi banata.
fn alive_phase(t_ms: u64) -> (f64, f64) {
    let t = t_ms as f64;
    let breath = (std::f64::consts::TAU * t / 4600.0).sin();
    let sway = (std::f64::consts::TAU * t / 7300.0 + 1.3).sin();
    (breath, sway)
}

/// AVATAR-21: hoodie/chehre mein halka jeevant motion.
/// Geometry shift nahi hota (chehra bigdega, cartoon
/// lagega) — sirf glyph density ke chhote badlaav:
/// hood fold aur kandhe saans ke saath halke ghane/
/// halke hote hain, hoodie kinare par saans/sway se
/// halki ':' rekha aati-jaati hai (silhouette saans
/// leta hai), gaal/jabde ki dim texture bahut halki
/// badalti hai. Honth (rows 24-28, cols 42-58) aur
/// aankh wali row bilkul untouched — lip-sync aur
/// blink waisa hi. energy = bolne ka aperture (0 idle),
/// motion halka tez hota hai, kabhi zyada nahi.
fn apply_alive_motion(rows: &mut [String], t_ms: u64, energy: f64) {
    let (breath, sway) = alive_phase(t_ms);
    let amp = 0.78 + 0.42 * energy.clamp(0.0, 1.0);
    let t = t_ms as f64;
    // 1) Density wave: saans upar se neeche behti hai
    //    (hood -> chehra -> kandhe), isliye row ke saath
    //    phase peeche rehta hai. Sirf sparse chune hue
    //    halke glyph (':'/';') ek kadam badalte hain.
    for (row, line) in rows.iter_mut().enumerate().skip(1) {
        if row == EYE_ROW {
            continue;
        }
        let wave =
            breath * amp + 0.38 * (std::f64::consts::TAU * t / 4600.0 - row as f64 * 0.32).sin();
        let mut bytes = line.clone().into_bytes();
        for (col, cell) in bytes.iter_mut().enumerate() {
            let mouth = (MOUTH_ROW..MOUTH_ROW + MOUTH_H).contains(&row)
                && (MOUTH_COL..MOUTH_COL + MOUTH_W).contains(&col);
            if mouth {
                continue;
            }
            let face = (18..=33).contains(&row) && (33..=67).contains(&col);
            // Chehra sabse halka, hoodie/kandhe zyada.
            let (sparse, up, down) = if face {
                (7usize, 0.80f64, -0.90f64)
            } else if row >= 34 {
                (6usize, 0.62f64, -0.78f64)
            } else {
                (7usize, 0.68f64, -0.82f64)
            };
            if (row * 31 + col * 17) % sparse != 0 {
                continue;
            }
            *cell = match *cell {
                b':' if wave > up => b';',
                b';' if wave > up + 0.34 && !face => b'8',
                b';' if wave < down => b':',
                other => other,
            };
        }
        *line = String::from_utf8(bytes).expect("motion ASCII hai");
    }
    // 2) Silhouette saans: hoodie/kandhe ke bahari kinare
    //    ke just bahar halki ':' rekha saans aur sway ke
    //    saath aati-jaati hai. Ek taraf sway se zyada,
    //    doosri taraf kam — sar ka halka jhukaav lagta
    //    hai, poora chehra hilta nahi. Template glyph
    //    kabhi mitta nahi, sirf khaali cell bharte hain.
    for row in 2..=41usize {
        if row == EYE_ROW {
            continue;
        }
        let template = TEMPLATE[row].as_bytes();
        let Some(first) = template.iter().position(|b| *b != b' ') else {
            continue;
        };
        let last = template.iter().rposition(|b| *b != b' ').unwrap();
        // Kinare ka hissa safar karta hai: har row ek saath
        // nahi phoolti, leher neeche behti hai.
        let travel = 0.30 * (std::f64::consts::TAU * t / 4600.0 - row as f64 * 0.45).sin();
        let left = breath * 0.55 * amp + sway * 0.62 + travel;
        let right = breath * 0.55 * amp - sway * 0.62 + travel;
        let mut bytes = rows[row].clone().into_bytes();
        if left > 0.78 && first > 0 && bytes[first - 1] == b' ' {
            bytes[first - 1] = if left > 1.02 { b';' } else { b':' };
        }
        if right > 0.78 && last + 1 < FRAME_W && bytes[last + 1] == b' ' {
            bytes[last + 1] = if right > 1.02 { b';' } else { b':' };
        }
        rows[row] = String::from_utf8(bytes).expect("motion ASCII hai");
    }
}

/// AVATAR-21 idle frames: chup baithe bhi saans/sway
/// chale, blink waisa hi, munh band. CPU na ke barabar:
/// frame function hi hai, diff-redraw par sirf badli
/// linein likhti hain.
pub fn idle_frames(duration_ms: u64, fps: u32) -> Vec<Value> {
    let step = (1000 / fps.max(1) as u64).max(1);
    let mut frames = Vec::new();
    let mut t = 0u64;
    while t < duration_ms.max(1) {
        let mut rows = render_frame(State::Idle, Viseme::Rest, t);
        apply_alive_motion(&mut rows, t, 0.0);
        let (breath, sway) = alive_phase(t);
        let round3 = |x: f64| (x * 1000.0).round() / 1000.0;
        frames.push(json!({
            "tMs": t,
            "state": "idle",
            "viseme": "rest",
            "openness": 0.0,
            "lip": {"aperture": 0.0, "spread": 0.12, "round": 0.0, "seal": 0.25},
            "motion": {"breath": round3(breath), "sway": round3(sway)},
            "word": "",
            "frame": rows,
        }));
        t += step;
    }
    frames
}

fn avatar_set_cell(rows: &mut [String], row: usize, col: usize, b: u8) {
    if row < rows.len() && col < FRAME_W {
        let mut bytes = rows[row].clone().into_bytes();
        if col < bytes.len() {
            bytes[col] = b;
            rows[row] = String::from_utf8(bytes).expect("style ASCII hai");
        }
    }
}

/// AVATAR-06 style overlay kisi bhi frame par: eye preset +
/// mood brow/core aur aggression aura.
/// replace_eyes false ho toh aankhein waisi (boot ignition /
/// blink ke liye), baaki overlay phir bhi lagta hai.
fn apply_style_overlay(rows: &mut [String], style: AvatarStyle, replace_eyes: bool) {
    let eye_cols = avatar_eye_columns();
    if replace_eyes {
        let mut eyes = style.eyes.eye_strings();
        if matches!(style.mood, Mood::Alert | Mood::Angry) {
            // Opening zyada (alert +16%, rage +5.8%): halo ';'
            // bhi jal uthta hai.
            eyes = match style.eyes {
                EyePreset::Film => ["  @@@  ", "  @@@  "],
                EyePreset::Wrath => [" /@@@::", "::@@@\\ "],
                EyePreset::Arena => ["\\@@@@::", "::@@@@/"],
            };
        }
        for (i, (col, text)) in eye_cols.iter().zip(eyes.iter()).enumerate() {
            // Wrath span 1.025: anchors ek-ek column bahar.
            let shift = if style.eyes == EyePreset::Wrath {
                if i == 0 {
                    -1isize
                } else {
                    1
                }
            } else {
                0
            };
            let at = (*col as isize + shift).max(0) as usize;
            avatar_overlay(&mut rows[EYE_ROW], at, EYE_W, text);
        }
    }
    // Preset brow/hood + core glyph (row 18, slit centre).
    let (brow_row, brow): (usize, [&str; 2]) = match style.eyes {
        EyePreset::Film => (16, ["_______", "_______"]),
        EyePreset::Wrath => (16, [" \\___/ ", " \\___/ "]),
        EyePreset::Arena => (15, ["_______", "_______"]),
    };
    for (col, text) in eye_cols.iter().zip(brow.iter()) {
        avatar_overlay(&mut rows[brow_row], *col, EYE_W, text);
    }
    if style.eyes == EyePreset::Arena {
        for col in eye_cols {
            avatar_overlay(&mut rows[16], col, EYE_W, ":.:::.:");
        }
    }
    // Mood brow preset ko override karta hai.
    match style.mood {
        Mood::Alert => {
            for col in eye_cols {
                avatar_overlay(&mut rows[15], col, EYE_W, "_______");
            }
        }
        Mood::Angry => {
            avatar_overlay(&mut rows[16], eye_cols[0], EYE_W, " \\_____");
            avatar_overlay(&mut rows[16], eye_cols[1], EYE_W, "_____/ ");
            for col in eye_cols {
                avatar_overlay(&mut rows[18], col, EYE_W, ".......");
            }
        }
        Mood::Smirk => {
            avatar_overlay(&mut rows[15], eye_cols[1], EYE_W, "_______");
            // Asymmetric mouth lift: daahina kona upar.
            avatar_set_cell(rows, MOUTH_ROW + 2, MOUTH_COL + MOUTH_W - 2, b'/');
            avatar_set_cell(rows, MOUTH_ROW + 1, MOUTH_COL + MOUTH_W - 2, b';');
        }
        Mood::Calm => {}
    }
    let core = match style.eyes {
        EyePreset::Film => b'.',
        EyePreset::Wrath => b':',
        EyePreset::Arena => b'*',
    };
    for col in eye_cols {
        avatar_set_cell(rows, 18, col + 3, core);
    }
    if style.aggression {
        // Aura dugna (package: 10+10*rage): dono taraf do
        // column ki ':' deewaar, rows 15-19.
        for row in 15..=19usize {
            for col in [30usize, 31, 70, 71] {
                avatar_set_cell(rows, row, col, b':');
            }
        }
    }
}

/// Styled frame: purana render + AVATAR-06 overlay. Blink
/// (t%3400<120) par aankhein band wali hi rehti hain.
pub fn render_frame_styled(
    state: State,
    viseme: Viseme,
    t_ms: u64,
    style: AvatarStyle,
) -> Vec<String> {
    let mut rows = render_frame(state, viseme, t_ms);
    let blink = t_ms % 3400 < 120;
    apply_style_overlay(&mut rows, style, !blink);
    rows
}

/// Frame JSON list par style lagao (speak/wav/boot). Boot par
/// aankhein sirf settle (t>=1500) ke baad badalti hain taaki
/// ignition sequence na toote; aura har frame par.
fn style_frames(frames: &mut [Value], style: AvatarStyle, boot: bool) {
    for f in frames.iter_mut() {
        let t = f["tMs"].as_u64().unwrap_or(0);
        let mut rows: Vec<String> = f["frame"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|r| r.as_str().unwrap_or("").to_string())
                    .collect()
            })
            .unwrap_or_default();
        if rows.len() != FRAME_H {
            continue;
        }
        let blink = rows[EYE_ROW].contains("---");
        let replace_eyes = !blink && (!boot || t >= 1500);
        apply_style_overlay(&mut rows, style, replace_eyes);
        f["frame"] = json!(rows);
        f["eyes"] = json!(style.eyes.name());
        f["mood"] = json!(style.mood.name());
        f["aggression"] = json!(style.aggression);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TimedViseme {
    pub viseme: Viseme,
    pub start_ms: u64,
    pub dur_ms: u64,
    /// Jis shabd ka ye viseme hai — word-sync ke liye.
    pub word: String,
    /// AVATAR-23: jis vaakya ka ye viseme hai — subtitle
    /// ke liye, asal text jaisa (case samet).
    pub sentence: String,
}

/// Text -> viseme timeline. Hinglish digraphs (sh/ch/th/bh...)
/// ek viseme, lambe swar (aa/ee/oo) zyada duration.
pub fn text_to_visemes(text: &str) -> Vec<TimedViseme> {
    let orig: Vec<char> = text.chars().collect();
    let lower: Vec<char> = text.to_lowercase().chars().collect();
    let mut out: Vec<TimedViseme> = Vec::new();
    let mut t: u64 = 0;
    let mut i = 0usize;
    // Shabd seema: word-sync ke liye har viseme apna shabd rakhta hai.
    let word_at = |idx: usize| -> String {
        let mut a = idx;
        while a > 0 && lower[a - 1].is_alphanumeric() {
            a -= 1;
        }
        let mut b = idx;
        while b < lower.len() && lower[b].is_alphanumeric() {
            b += 1;
        }
        lower[a..b].iter().collect()
    };
    // AVATAR-23: vaakya seema (. ! ?) — subtitle asal bola
    // vaakya hai, shabdon ke saath badalta hai.
    let sentence_at = |idx: usize| -> String {
        let mut a = idx.min(orig.len());
        while a > 0 && !matches!(orig[a - 1], '.' | '!' | '?') {
            a -= 1;
        }
        let mut b = idx.min(orig.len());
        while b < orig.len() && !matches!(orig[b], '.' | '!' | '?') {
            b += 1;
        }
        if b < orig.len() {
            b += 1;
        }
        orig[a..b].iter().collect::<String>().trim().to_string()
    };
    let push = |out: &mut Vec<TimedViseme>,
                t: &mut u64,
                v: Viseme,
                dur: u64,
                word: String,
                sentence: String| {
        // Ek jaise lagatar viseme merge: munh bekaar nahi kaanpta.
        if let Some(last) = out.last_mut() {
            if last.viseme == v && last.word == word && last.sentence == sentence {
                last.dur_ms += dur;
                *t += dur;
                return;
            }
        }
        out.push(TimedViseme {
            viseme: v,
            start_ms: *t,
            dur_ms: dur,
            word,
            sentence,
        });
        *t += dur;
    };
    const DIGITS: [&str; 10] = [
        "zero", "ek", "do", "teen", "chaar", "paanch", "chhe", "saat", "aath", "nau",
    ];
    while i < lower.len() {
        let c = lower[i];
        let word = word_at(i);
        let sentence = sentence_at(i);
        if c.is_ascii_digit() {
            // Ank ko bole jaane wale shabd ke viseme mein badlo.
            for v in text_to_visemes(DIGITS[c as usize - '0' as usize]) {
                push(
                    &mut out,
                    &mut t,
                    v.viseme,
                    v.dur_ms,
                    word.clone(),
                    sentence.clone(),
                );
            }
            i += 1;
            continue;
        }
        let two: String = lower[i..].iter().take(2).collect();
        // AVATAR-03: durations ~20% dheere (Astra table), taaki
        // munh natural raftaar se hile, flicker na kare.
        let (viseme, dur, adv): (Viseme, u64, usize) = match two.as_str() {
            "aa" => (Viseme::Open, 210, 2),
            "ee" | "ii" => (Viseme::Wide, 200, 2),
            "oo" | "uu" => (Viseme::Round, 200, 2),
            "sh" | "ch" | "jh" => (Viseme::Teeth, 100, 2),
            "th" | "dh" => (Viseme::Tongue, 100, 2),
            "bh" | "ph" => (Viseme::Closed, 115, 2),
            "kh" | "gh" => (Viseme::Back, 100, 2),
            _ => match c {
                'a' => (Viseme::Open, 140, 1),
                'e' | 'i' | 'y' => (Viseme::Wide, 125, 1),
                'o' | 'u' | 'w' => (Viseme::Round, 130, 1),
                'm' | 'b' | 'p' => (Viseme::Closed, 115, 1),
                'f' | 'v' | 's' | 'z' | 'j' | 'c' => (Viseme::Teeth, 95, 1),
                'l' | 't' | 'd' | 'n' | 'r' => (Viseme::Tongue, 90, 1),
                'k' | 'g' | 'h' | 'q' | 'x' => (Viseme::Back, 95, 1),
                ' ' | '\t' | '\n' => (Viseme::Rest, 105, 1),
                '.' | '!' | '?' => (Viseme::Rest, 260, 1),
                ',' | ';' | ':' => (Viseme::Rest, 175, 1),
                _ => (Viseme::Rest, 45, 1),
            },
        };
        push(&mut out, &mut t, viseme, dur, word, sentence);
        i += adv;
    }
    out
}

pub fn timeline_duration_ms(tl: &[TimedViseme]) -> u64 {
    tl.last().map(|v| v.start_ms + v.dur_ms).unwrap_or(0)
}

/// Timeline ko fps par sample karke frames. duration_ms diya ho
/// toh timeline usi mein stretch/compress (TTS audio ke saath).
/// AVATAR-14 animated frame JSON: aakriti continuous lip
/// params se, label sabse paas wala viseme (compat), aur
/// asal params bhi JSON mein taaki consumer/naap sach dekhe.
fn frame_json_lip(
    t_ms: u64,
    state: State,
    label: Viseme,
    params: LipParams,
    word: &str,
    subtitle: &str,
    eye_override: Option<[&str; 2]>,
) -> Value {
    let round3 = |x: f64| (x * 1000.0).round() / 1000.0;
    // AVATAR-21: bolte samay hoodie/chehra bhi saans le,
    // aperture se halka tez. Honth/aankh untouched.
    let mut rows = render_frame_lip(state, params, t_ms, eye_override);
    apply_alive_motion(&mut rows, t_ms, params.aperture);
    let (breath, sway) = alive_phase(t_ms);
    json!({
        "tMs": t_ms,
        "state": state.name(),
        "viseme": label.name(),
        "openness": round3(params.aperture),
        "lip": {
            "aperture": round3(params.aperture),
            "spread": round3(params.spread),
            "round": round3(params.round),
            "seal": round3(params.seal),
        },
        "word": word,
        "subtitle": subtitle,
        "motion": {"breath": round3(breath), "sway": round3(sway)},
        "frame": rows,
    })
}

/// AVATAR-03 pose-hold (Astra): ek munh-shape kam se kam 160ms
/// rukti hai (12fps par 2 frame), taaki lip-sync dheema aur
/// natural lage, har frame flicker na kare. Silence (Rest) aur
/// speech onset hold bypass karte hain — munh khamoshi mein khula
/// nahi atakta, bolna shuru hote hi der nahi hoti.
fn frames_for_ms(ms: u32, fps: u32) -> usize {
    (u64::from(ms) * u64::from(fps.max(1)))
        .div_ceil(1000)
        .max(1) as usize
}

struct PoseFilter {
    current: Viseme,
    age: usize,
    minimum_frames: usize,
}

impl PoseFilter {
    fn new(fps: u32) -> Self {
        PoseFilter {
            current: Viseme::Rest,
            age: 0,
            minimum_frames: frames_for_ms(160, fps),
        }
    }
    fn step(&mut self, wanted: Viseme) -> Viseme {
        // AVATAR-14: seal (p/b/m) bhi turant — band honth
        // sabse saaf dikhai dene wala cue hai, hold mein
        // ghum nahi hona chahiye. Ye filter ab sirf label
        // ke liye hai; aakriti continuous params se banti hai.
        let silence_or_onset =
            wanted == Viseme::Rest || wanted == Viseme::Closed || self.current == Viseme::Rest;
        if wanted != self.current && (silence_or_onset || self.age >= self.minimum_frames) {
            self.current = wanted;
            self.age = 1;
        } else {
            self.age = self.age.saturating_add(1);
        }
        self.current
    }
}

pub fn speak_frames(text: &str, fps: u32, duration_ms: Option<u64>) -> Vec<Value> {
    let tl = text_to_visemes(text);
    let natural = timeline_duration_ms(&tl).max(1);
    let total = duration_ms.unwrap_or(natural).max(1);
    let step = (1000 / fps.max(1) as u64).max(1);
    let mut frames = Vec::new();
    let mut filter = PoseFilter::new(fps);
    // AVATAR-14: dominance blend (coarticulation) + 35ms
    // lead (munh awaaz se halka aage, taiyaari pehle) +
    // asymmetric smoothing. Pose jump gaya.
    let mut animator = LipAnimator::new();
    let dt_src = step as f64 * natural as f64 / total as f64;
    let mut t = 0u64;
    while t < total {
        // Asli timeline par wahi anupaat wala pal.
        let src = t * natural / total;
        let cur = tl
            .iter()
            .find(|v| src >= v.start_ms && src < v.start_ms + v.dur_ms)
            .or_else(|| tl.last());
        let word = cur.map(|v| v.word.as_str()).unwrap_or("");
        let subtitle = cur.map(|v| v.sentence.as_str()).unwrap_or("");
        let target = lip_params_at(&tl, src as f64 + 35.0);
        let params = animator.step(target, dt_src);
        let label = filter.step(classify_lip_params(params));
        frames.push(frame_json_lip(
            t,
            State::Speaking,
            label,
            params,
            word,
            subtitle,
            None,
        ));
        t += step;
    }
    frames
}

/// Openness band hysteresis (Astra, AVATAR-03): AVATAR-14
/// ke continuous params ke baad label ke liye bhi zaroorat
/// nahi rahi; test contract ke liye rakha hai.
#[cfg(test)]
fn openness_band(previous: u8, openness: f64) -> u8 {
    const ENTER: [f64; 3] = [0.25, 0.50, 0.80];
    const EXIT: [f64; 3] = [0.18, 0.40, 0.65];
    let mut band = previous.min(3);
    while band < 3 && openness >= ENTER[band as usize] {
        band += 1;
    }
    while band > 0 && openness < EXIT[(band - 1) as usize] {
        band -= 1;
    }
    band
}

/// WAV bytes -> lip-sync frames (amplitude envelope).
/// PCM16/8-bit/float32, mono/stereo. Galat WAV = Err, guess nahi.
pub fn wav_frames(bytes: &[u8], fps: u32) -> Result<Vec<Value>, String> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("WAV nahi hai (RIFF/WAVE header gayab)".into());
    }
    let u16le = |b: &[u8]| u16::from_le_bytes([b[0], b[1]]) as usize;
    let u32le = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize;
    let (mut fmt, mut channels, mut rate, mut bits) = (0usize, 0usize, 0usize, 0usize);
    let mut data: Option<&[u8]> = None;
    let mut off = 12usize;
    while off + 8 <= bytes.len() {
        let id = &bytes[off..off + 4];
        let size = u32le(&bytes[off + 4..off + 8]);
        let body = bytes
            .get(off + 8..off + 8 + size)
            .ok_or("WAV chunk kata hua hai")?;
        match id {
            b"fmt " if body.len() >= 16 => {
                fmt = u16le(&body[0..2]);
                channels = u16le(&body[2..4]);
                rate = u32le(&body[4..8]);
                bits = u16le(&body[14..16]);
            }
            b"data" => data = Some(body),
            _ => {}
        }
        off += 8 + size + (size % 2);
    }
    let data = data.ok_or("WAV mein data chunk nahi")?;
    if channels == 0 || channels > 2 || rate == 0 || rate > 192_000 {
        return Err(format!(
            "WAV format asamaanya: channels={channels} rate={rate}"
        ));
    }
    // Mono f32 samples -1..1
    let mut samples: Vec<f32> = Vec::new();
    match (fmt, bits) {
        (1, 16) => {
            for fr in data.chunks_exact(2 * channels) {
                let mut acc = 0f32;
                for ch in 0..channels {
                    acc += i16::from_le_bytes([fr[2 * ch], fr[2 * ch + 1]]) as f32 / 32768.0;
                }
                samples.push(acc / channels as f32);
            }
        }
        (1, 8) => {
            for fr in data.chunks_exact(channels) {
                let acc: f32 = fr.iter().map(|b| (*b as f32 - 128.0) / 128.0).sum();
                samples.push(acc / channels as f32);
            }
        }
        (3, 32) => {
            for fr in data.chunks_exact(4 * channels) {
                let mut acc = 0f32;
                for ch in 0..channels {
                    acc += f32::from_le_bytes([
                        fr[4 * ch],
                        fr[4 * ch + 1],
                        fr[4 * ch + 2],
                        fr[4 * ch + 3],
                    ]);
                }
                samples.push((acc / channels as f32).clamp(-1.0, 1.0));
            }
        }
        _ => {
            return Err(format!(
                "WAV encoding supported nahi: fmt={fmt} bits={bits} (PCM16/8 ya float32 chahiye)"
            ))
        }
    }
    if samples.is_empty() {
        return Err("WAV mein samples nahi".into());
    }
    // AVATAR-14 WAV lip-sync: amplitude band se pose jump
    // gaya (wahi "munh khula khada" wali gadbad thi). Ab
    // continuous target: envelope se aperture (zor par
    // zyada khula), spectral band se spread/round andaaz
    // (unchi frequency = daant/chauda, neechi = gol), chhoti
    // khamoshi par closure dip (stop sound par honth milte
    // hain), ek frame lookahead (taiyaari pehle), aur
    // asymmetric smoothing. Thahraav par dheere band.
    let fps_u = fps.max(1);
    let fps = fps_u as usize;
    // Integer frame boundaries: timing drift nahi.
    let n_frames = (samples.len() * fps).div_ceil(rate);
    // Per frame: RMS + spectral band ratio (low/mid/high).
    // Goertzel 6 frequency par — sasta, deterministic.
    let goertzel = |seg: &[f32], freq: f64| -> f64 {
        if freq >= rate as f64 / 2.0 || seg.is_empty() {
            return 0.0;
        }
        let w = 2.0 * std::f64::consts::PI * freq / rate as f64;
        let coeff = 2.0 * w.cos();
        let (mut s1, mut s2) = (0.0f64, 0.0f64);
        for &x in seg {
            let s0 = x as f64 + coeff * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0)
    };
    let mut stats: Vec<(f64, f64, f64, f64)> = Vec::with_capacity(n_frames);
    for f in 0..n_frames {
        let start = f * rate / fps;
        let end = ((f + 1) * rate / fps).min(samples.len());
        let seg = &samples[start..end.max(start)];
        if seg.is_empty() {
            stats.push((0.0, 0.0, 0.0, 0.0));
            continue;
        }
        let rms = (seg.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / seg.len() as f64).sqrt();
        let low = goertzel(seg, 150.0) + goertzel(seg, 300.0);
        let mid = goertzel(seg, 600.0) + goertzel(seg, 1200.0);
        let high = goertzel(seg, 2400.0) + goertzel(seg, 4800.0);
        let total = (low + mid + high).max(1e-12);
        stats.push((rms, low / total, mid / total, high / total));
    }
    // Normalise: active frames ka 95th percentile RMS = poora khula.
    const ABS_QUIET_RMS: f64 = 0.001;
    let mut active: Vec<f64> = stats
        .iter()
        .map(|s| s.0)
        .filter(|r| *r > ABS_QUIET_RMS)
        .collect();
    if active.is_empty() {
        active.push(ABS_QUIET_RMS);
    }
    active.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p95 =
        active[((active.len() as f64 * 0.95) as usize).min(active.len() - 1)].max(ABS_QUIET_RMS);
    // Envelope time constants: attack tez (35ms), release
    // dheere (90ms). Animator uske upar apni asymmetric
    // smoothing lagata hai — do parat, dono naram.
    let dt = 1.0 / fps as f64;
    let attack = 1.0 - (-dt / 0.035).exp();
    let release = 1.0 - (-dt / 0.090).exp();
    let quiet_needed = frames_for_ms(140, fps_u);
    let step_ms = (1000 / fps) as u64;
    let raw_of = |rms: f64| (rms / p95).clamp(0.0, 1.0);
    let quiet_of = |rms: f64| rms <= ABS_QUIET_RMS || raw_of(rms) < 0.035;
    // Closure dip: bolne ke beech chhoti khamoshi (stop
    // sound p/b/m/t/k) — dono taraf awaaz ho toh honth
    // band ki taraf jayein, khule khade na rahein.
    let closure: Vec<bool> = (0..n_frames)
        .map(|f| {
            quiet_of(stats[f].0)
                && (1..=3).any(|d| f >= d && !quiet_of(stats[f - d].0))
                && (1..=3).any(|d| f + d < n_frames && !quiet_of(stats[f + d].0))
        })
        .collect();
    // Ek frame ka lip target (lookahead blend ke liye alag).
    let target_at = |f: usize, envelope: f64| -> LipParams {
        let (rms, low, mid, high) = stats[f];
        if closure[f] {
            return LipParams {
                aperture: 0.02,
                spread: 0.12,
                round: 0.0,
                seal: 0.85,
            };
        }
        if quiet_of(rms) {
            return LipParams {
                aperture: 0.0,
                spread: 0.12,
                round: 0.0,
                seal: 0.25,
            };
        }
        // Zor par zyada khula, halki awaaz par kam — peak
        // hi poora khulta hai, har frame poora nahi.
        let mut aperture = (envelope.powf(1.15) * 1.02).clamp(0.0, 1.0);
        let mut spread = 0.12 + 0.45 * mid;
        let mut round = 0.0;
        if high > 0.45 && envelope < 0.6 {
            // Sibilant/daant wali awaaz: kam khula, chauda.
            aperture = aperture.min(0.32);
            spread = 0.78;
        } else if low > 0.55 && high < 0.2 && envelope < 0.78 {
            // Neechi frequency ka zor: gol honth andaaz.
            round = 0.65;
            spread = 0.05;
            aperture = aperture.min(0.62);
        }
        LipParams {
            aperture,
            spread,
            round,
            seal: 0.0,
        }
        .clamped()
    };
    let mut frames = Vec::with_capacity(n_frames);
    let mut envelope = 0.0f64;
    let mut speaking = false;
    let mut quiet_frames = 0usize;
    let mut filter = PoseFilter::new(fps_u);
    let mut animator = LipAnimator::new();
    let mut was_speaking = false;
    // Lookahead vajan: ~40ms ki taiyaari, fps ke hisaab se.
    let lookahead_w = (40.0 / (1000.0 / fps as f64) * 0.35).clamp(0.15, 0.45);
    for f in 0..n_frames {
        let rms = stats[f].0;
        let raw = raw_of(rms);
        let alpha = if raw > envelope { attack } else { release };
        envelope += alpha * (raw - envelope);
        let quiet = quiet_of(rms);
        quiet_frames = if quiet { quiet_frames + 1 } else { 0 };
        if !speaking && rms > ABS_QUIET_RMS && raw >= 0.08 {
            speaking = true;
        }
        if quiet_frames >= quiet_needed {
            speaking = false;
        }
        // Target + agle frame ki taiyaari (anticipation).
        let mut target = target_at(f, envelope);
        // Closure frame par lookahead seal ko patla na kare;
        // taiyaari pichhle frame ke lookahead se aati hai.
        if f + 1 < n_frames && !closure[f] {
            let next_raw = raw_of(stats[f + 1].0);
            let next_env = envelope + (next_raw - envelope) * 0.6;
            target = target.blend(target_at(f + 1, next_env), lookahead_w);
        }
        if !speaking {
            target = LipParams {
                aperture: 0.0,
                spread: 0.12,
                round: 0.0,
                seal: 0.25,
            };
        }
        let params = animator.step(target, 1000.0 / fps as f64);
        let label = if !speaking && params.aperture < 0.1 {
            filter.step(Viseme::Rest)
        } else {
            filter.step(classify_lip_params(params))
        };
        // AVATAR-05 speech accent: bolna shuru hote hi aankhein
        // ek frame ke liye zyada jalti hain, phir narrow slits.
        let accent = if speaking && !was_speaking {
            Some(["  @@@  ", "  @@@  "])
        } else {
            None
        };
        was_speaking = speaking;
        frames.push(frame_json_lip(
            f as u64 * step_ms,
            State::Speaking,
            label,
            params,
            "",
            "",
            accent,
        ));
    }
    Ok(frames)
}

/// AVATAR-05 crazy boot kul itni der ka hai; iske baad stillness.
pub const BOOT_DURATION_MS: u64 = 3000;

/// Ek cell kab reveal hoga (ms). Downward code streams: upar ki
/// rows pehle, har column ki apni raftaar, halka hash bikhraav.
/// Deterministic — koi random/clock nahi, frames precompute jaise.
fn boot_reveal_ms(row: usize, col: usize) -> i64 {
    let stream = ((col * 37) % 23) as i64 * 22;
    let hash = ((row as u64 * 2654435761) ^ (col as u64 * 40503)) % 180;
    row as i64 * 14 + stream + hash as i64 - 120
}

/// Crazy boot frames (Astra plan): 0-0.4s code tukde, 0.4-1.1s
/// assembly + scan sweep, 1.1-1.5s eye ignition, 1.5-2.3s
/// localized glitch + settle, 2.3-3s stillness (idle frame,
/// zero badlaav). Chehra/munh glitch se kabhi distort nahi.
pub fn boot_frames(fps: u32) -> Vec<Value> {
    let step = (1000 / fps.max(1) as u64).max(1);
    let mut frames = Vec::new();
    let mut t = 0u64;
    while t <= BOOT_DURATION_MS {
        let (phase, label) = match t {
            0..=399 => ("assemble", "ASSEMBLING"),
            400..=1099 => ("scan", "SCANNING"),
            1100..=1499 => ("ignite", "IGNITION"),
            1500..=2299 => ("settle", "READY"),
            _ => ("still", "READY"),
        };
        let scan_row = if phase == "scan" {
            Some(4 + ((t - 400) * 30 / 700) as usize)
        } else {
            None
        };
        let glitch = (1500..1700).contains(&t);
        let frame: Vec<String> = if t >= 1500 && !glitch {
            // Settle/still: asal idle frame, byte-by-byte wahi.
            render_frame(State::Idle, Viseme::Rest, 1000)
        } else if glitch {
            let mut rows = render_frame(State::Idle, Viseme::Rest, 1000);
            // Localized glitch: sirf hood kinaare ki rows shift,
            // chehra (rows 11-31, cols 33-67) bilkul untouched.
            for row in [8usize, 9, 35, 36] {
                let bytes = rows[row].clone().into_bytes();
                let mut shifted = bytes.clone();
                shifted[18..34].copy_from_slice(&bytes[19..35]);
                shifted[33] = avatar_hacker_glyph(t, row, 33) as u8;
                shifted[68..84].copy_from_slice(&bytes[67..83]);
                shifted[68] = avatar_hacker_glyph(t, row, 68) as u8;
                rows[row] = String::from_utf8(shifted).expect("glitch ASCII hai");
            }
            rows
        } else {
            // Assembly: reveal hue cells asal template, aane wale
            // cells kabhi-kabhi code glyph (girti stream), baaki
            // andhera. Aankhein ignition tak band andhere mein.
            let mut rows: Vec<Vec<u8>> = vec![vec![b' '; FRAME_W]; FRAME_H];
            for (row, line) in TEMPLATE.iter().enumerate() {
                for (col, &b) in line.as_bytes().iter().enumerate() {
                    if b == b' ' {
                        continue;
                    }
                    let reveal = boot_reveal_ms(row, col);
                    if reveal <= t as i64 {
                        rows[row][col] = b;
                    } else if reveal - t as i64 <= 180 && (row * 31 + col * 17) % 3 == 0 {
                        rows[row][col] = avatar_hacker_glyph(t, row, col) as u8;
                    }
                }
            }
            // Scan band par glyph ghana (#) — sweep dikhe.
            if let Some(sr) = scan_row {
                for cell in rows[sr].iter_mut() {
                    if *cell != b' ' {
                        *cell = b'#';
                    }
                }
            }
            let mut rows: Vec<String> = rows
                .into_iter()
                .map(|r| String::from_utf8(r).expect("boot ASCII hai"))
                .collect();
            // Aankhein: ignition se pehle andhera, phir overshoot
            // (#@@@# -> @@@), settle par narrow slits khud aati hain.
            let eyes: [&str; 2] = match t {
                0..=1099 => ["       ", "       "],
                1100..=1299 => [" #@@@# ", " #@@@# "],
                _ => ["  @@@  ", "  @@@  "],
            };
            for (col, text) in avatar_eye_columns().iter().zip(eyes.iter()) {
                avatar_overlay(&mut rows[EYE_ROW], *col, EYE_W, text);
            }
            rows
        };
        frames.push(json!({
            "tMs": t,
            "state": if phase == "still" { "idle" } else { "boot" },
            "phase": phase,
            "label": label,
            "scanRow": scan_row,
            "glitch": glitch,
            "viseme": "rest",
            "openness": 0.0,
            "word": "",
            "frame": frame,
        }));
        t += step;
    }
    frames
}

/// User ka chuna rang. Default laal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    Red,
    Blue,
    Green,
    Yellow,
    Cyan,
    Magenta,
    White,
}

impl Color {
    pub fn parse(s: &str) -> Option<Color> {
        match s {
            "red" | "laal" => Some(Color::Red),
            "blue" | "neela" => Some(Color::Blue),
            "green" | "hara" => Some(Color::Green),
            "yellow" | "peela" => Some(Color::Yellow),
            "cyan" => Some(Color::Cyan),
            "magenta" | "gulabi" => Some(Color::Magenta),
            "white" | "safed" => Some(Color::White),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Color::Red => "red",
            Color::Blue => "blue",
            Color::Green => "green",
            Color::Yellow => "yellow",
            Color::Cyan => "cyan",
            Color::Magenta => "magenta",
            Color::White => "white",
        }
    }
    fn codes(self) -> (u8, u8) {
        match self {
            Color::Red => (31, 91),
            Color::Blue => (34, 94),
            Color::Green => (32, 92),
            Color::Yellow => (33, 93),
            Color::Cyan => (36, 96),
            Color::Magenta => (35, 95),
            Color::White => (37, 97),
        }
    }
}

/// AVATAR-04 three-tier palette (Astra Ra-One frames): dim = gehra kaala
/// chehra/texture, normal = hood folds/code, bright = sirf aankhein. Har rang
/// (red/blue/green/yellow...) par wahi tiers — contrast hi likeness hai,
/// poora chehra bright nahi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tier {
    Dim,
    Normal,
    Bright,
}

/// AVATAR-09: aankhon ke upar dono triangle — wahan ka laal hoodie se match
/// karega. Triangle upar chauda (row 11: cols 33-43 aur 57-67), aankhon ki
/// taraf patla (row 16: cols 33-35 aur 65-67). Beech ka maattha ismein nahi
/// aata.
fn avatar_hood_triangle(row: usize, col: usize) -> bool {
    // Har row par baayein triangle ki andar wali seema;
    // daahina uska mirror hai (col -> 100 - col).
    const INNER_LEFT: [usize; 6] = [43, 41, 40, 38, 37, 35];
    if !(11..=16).contains(&row) {
        return false;
    }
    let inner = INNER_LEFT[row - 11];
    (33..=inner).contains(&col) || ((100 - inner)..=67).contains(&col)
}

fn avatar_tier(row: usize, col: usize, ch: char) -> Tier {
    if ch == '@' && row == EYE_ROW {
        return Tier::Bright;
    }
    // AVATAR-13: honth ki outline dim chehre se ek tier upar
    // (normal) taaki movement dikhe; bright sirf aankhein.
    // Daant/jeebh ke glyph (= , _) dim hi rehte hain.
    // AVATAR-19: kinare ke fringe ank (3 5 6 7) dim —
    // AVATAR-18 mein woh lakeer jitne chamakte the isliye
    // kinara dhundhla laga. Ab lakeer normal (pakki),
    // fringe dim (ghula kinara), bright sirf aankhein.
    if (MOUTH_ROW..MOUTH_ROW + MOUTH_H).contains(&row)
        && (MOUTH_COL..MOUTH_COL + MOUTH_W).contains(&col)
        && matches!(
            ch,
            '\\' | '/' | '-' | '\'' | '.' | ',' | '~' | 'v' | '_' | '#'
        )
    {
        return Tier::Normal;
    }
    // AVATAR-09: triangle wali jagah hoodie wala Normal laal,
    // dim patch nahi.
    if avatar_hood_triangle(row, col) {
        return Tier::Normal;
    }
    // AVATAR-08: uske bahar dim pehle wala bada rectangle hi hai (rows 11-31,
    // cols 33-67) — sirf do upar wale corner ka dark hatana tha.
    if (11..=31).contains(&row) && (33..=67).contains(&col) {
        return Tier::Dim;
    }
    Tier::Normal
}

/// Frame ko chune rang mein ANSI do, three-tier ke saath. Code
/// wali lines bhi usi rang mein — hacker feel ek rang ka.
/// Run-length grouping: tier badle tabhi naya code (CPU kam).
pub fn colorize(frame: &[String], color: Color) -> String {
    colorize_with_scan(frame, color, None)
}

/// Scan sweep wala colorize: band (scan_row +- 1) ke glyphs
/// bright tier mein jalte hain, baaki three-tier waisa hi.
/// ANSI strip karne par plain bytes bilkul preserve hote hain.
pub fn colorize_with_scan(frame: &[String], color: Color, scan_row: Option<usize>) -> String {
    colorize_styled(frame, color, scan_row)
}

/// Three-tier colorize. Hacker wrap ke offset sambhalta hai.
/// ANSI strip par plain bytes bilkul preserve.
pub fn colorize_styled(frame: &[String], color: Color, scan_row: Option<usize>) -> String {
    use std::fmt::Write as _;

    let (base, bright) = color.codes();
    // hacker_wrap frame ke upar status line jodta hai aur side
    // code par 4 column offset; hud_wrap (AVATAR-10) par frame
    // row 2 / col 22 se shuru hota hai — tier hisaab asal
    // frame par ho, taaki triangle/dim HUD mein bhi waisa hi.
    let hud = frame.len() == FRAME_H + 4 && frame.first().is_some_and(|r| r.len() == 144);
    let row_offset = if hud {
        2
    } else {
        usize::from(frame.len() == FRAME_H + 2)
    };
    let capacity = frame.iter().map(|r| r.len() + 64).sum::<usize>();
    let mut out = String::with_capacity(capacity);

    for (index, row) in frame.iter().enumerate() {
        if index != 0 {
            out.push('\n');
        }
        let col_offset = if hud {
            22
        } else if row.len() == FRAME_W + 8 {
            4
        } else {
            0
        };
        let frame_row = index.wrapping_sub(row_offset);
        let mut current: Option<Tier> = None;
        for (col, ch) in row.chars().enumerate() {
            // Space kisi tier ka nahi — current tier mein hi chale,
            // bekaar code-switch nahi.
            let frame_col = col.wrapping_sub(col_offset);
            let tier = if ch == ' ' {
                current.unwrap_or(Tier::Normal)
            } else if scan_row.is_some_and(|sr| frame_row.abs_diff(sr) <= 1) {
                Tier::Bright
            } else {
                avatar_tier(frame_row, frame_col, ch)
            };
            if current != Some(tier) {
                match tier {
                    Tier::Dim => write!(&mut out, "\x1b[2;{base}m"),
                    Tier::Normal => write!(&mut out, "\x1b[{base}m"),
                    Tier::Bright => write!(&mut out, "\x1b[1;{bright}m"),
                }
                .expect("writing to String");
                current = Some(tier);
            }
            out.push(ch);
        }
        out.push_str("\x1b[0m");
    }
    out
}

/// Boot assembly ke code-tukde (AVATAR-05 crazy boot ka hissa, animation) —
/// deterministic glyph.
fn avatar_hacker_glyph(t_ms: u64, row: usize, col: usize) -> char {
    const GLYPHS: &[u8] = b"01#@$%<>/\\|+=*";
    let h = (t_ms / 90)
        .wrapping_mul(31)
        .wrapping_add((row as u64).wrapping_mul(17))
        .wrapping_add((col as u64).wrapping_mul(101));
    GLYPHS[(h % GLYPHS.len() as u64) as usize] as char
}

// Status/word text terminal-control sequences inject na kare;
// output predictable single-column ASCII rahe.
fn avatar_status_line(text: &str, width: usize) -> String {
    text.chars()
        .take(width)
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                c
            } else {
                '?'
            }
        })
        .collect()
}

fn hacker_wrap_columns(frame: &[String], _t_ms: u64, word: &str, _columns: usize) -> Vec<String> {
    hacker_wrap_labeled(frame, word, None)
}

/// AVATAR-11: shaant status wrap — random girta code gaya.
/// Sirf asal phase/status upar aur bolta shabd neeche;
/// kuch na ho toh line khaali. Samay ke saath sajawat nahi
/// badalti, isliye diff-redraw bhi shaant rehta hai.
fn hacker_wrap_labeled(frame: &[String], word: &str, label: Option<&str>) -> Vec<String> {
    let mut out = Vec::with_capacity(frame.len() + 2);
    let status = match label {
        Some(l) => avatar_status_line(l, 32),
        None if !word.trim().is_empty() => "SPEAKING".to_string(),
        None => String::new(),
    };
    let header = if status.is_empty() {
        "> NEXUS".to_string()
    } else {
        format!("> NEXUS // {status}")
    };
    out.push(avatar_status_line(&header, FRAME_W));
    out.extend(frame.iter().cloned());
    let word = avatar_status_line(word.trim(), FRAME_W - 8);
    out.push(if word.is_empty() {
        String::new()
    } else {
        format!("> {word}")
    });
    out
}

pub fn hacker_wrap(frame: &[String], t_ms: u64, word: &str) -> Vec<String> {
    let columns = std::env::var("COLUMNS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(FRAME_W);
    hacker_wrap_columns(frame, t_ms, word, columns)
}

/// AVATAR-11 HUD jaankari — har field asal hona chahiye.
/// `work` caller ki di hui asal kaam ki linein hain (kaunsi
/// site khuli, kya mila, kya ruka); `facts` asal chuni
/// setting/naapa number. Jo asal nahi, woh yahan aata hi
/// nahi — panel uss jagah shaant/khaali rehta hai.
pub struct HudInfo<'a> {
    pub status: &'a str,
    pub word: &'a str,
    /// AVATAR-23: asal bola vaakya, HUD ke neeche beech
    /// mein subtitle. Khaali ho toh purana > word.
    pub subtitle: &'a str,
    pub elapsed_ms: Option<u64>,
    pub work: &'a [String],
    pub facts: &'a [String],
}

fn hud_elapsed(ms: u64) -> String {
    if ms < 1000 {
        format!("t {ms}ms")
    } else {
        format!("t {:.1}s", ms as f64 / 1000.0)
    }
}

/// Asal line ko 20-column panel mein lapeto — kat-ti nahi,
/// terminal-control ghus nahi sakta.
fn hud_wrap_line(line: &str, width: usize) -> Vec<String> {
    let clean = avatar_status_line(line.trim(), 400);
    let mut rows = Vec::new();
    let mut cur = String::new();
    for word in clean.split_whitespace() {
        let mut word = word;
        while word.len() > width {
            if !cur.is_empty() {
                rows.push(std::mem::take(&mut cur));
            }
            rows.push(word[..width].to_string());
            word = &word[width..];
        }
        if cur.is_empty() {
            cur = word.to_string();
        } else if cur.len() + 1 + word.len() <= width {
            cur.push(' ');
            cur.push_str(word);
        } else {
            rows.push(std::mem::take(&mut cur));
            cur = word.to_string();
        }
    }
    if !cur.is_empty() {
        rows.push(cur);
    }
    rows
}

/// AVATAR-24 FINAL design: Final look v21 jaisa saaf hai — avatar beech mein
/// byte-by-byte waisa hi, upar chhota header, neeche beech mein subtitle. v22
/// ki asal work line baayein side mein rahegi aur v23 ka subtitle neeche,
/// lekin panel ki khadi lakeerein, WORK heading aur poori unchai bhari linein
/// gayi: side mein sirf taaza 12 asal linein, uske neeche shaant khaali
/// jagah. Daahina hissa shaant; asal fact (ops/setting) aur naapa samay sirf
/// header ke daahine kone mein. Random/sajawati line bilkul nahi — wahi
/// jaankari dobara do toh wahi frame banta hai. Design docs/AVATAR.md mein
/// likha hai.
pub fn hud_wrap_info(frame: &[String], info: &HudInfo) -> Vec<String> {
    const W: usize = 144;
    const SIDE: usize = 20;
    /// Final design: side mein taaza asal linein itni hi.
    const FINAL_WORK_ROWS: usize = 12;
    let status = avatar_status_line(info.status.trim(), 24);
    let word = avatar_status_line(info.word.trim(), 24);
    let side = |text: &str| -> String {
        let mut s = avatar_status_line(text, SIDE);
        while s.len() < SIDE {
            s.push(' ');
        }
        s
    };
    let border = |left: char, right: char| -> String {
        let mut s = String::with_capacity(W);
        s.push(left);
        for _ in 0..W - 2 {
            s.push('-');
        }
        s.push(right);
        s
    };
    // Baayein: asal work linein, lapeti hui, sirf taaza
    // FINAL_WORK_ROWS — purani screen se hat jaati hain,
    // dhyaan taaza kaam par, bheed nahi banti.
    let mut work_rows: Vec<String> = info
        .work
        .iter()
        .flat_map(|l| hud_wrap_line(l, SIDE))
        .collect();
    if work_rows.len() > FINAL_WORK_ROWS {
        work_rows.drain(..work_rows.len() - FINAL_WORK_ROWS);
    }
    // Header (v21 jaisa): baayein pehchan, beech mein asal
    // status, daahine asal fact + naapa samay. Jo asal
    // nahi, woh header mein bhi nahi aata.
    let mut right_parts: Vec<String> = info
        .facts
        .iter()
        .map(|f| avatar_status_line(f.trim(), 32))
        .filter(|f| !f.is_empty())
        .collect();
    if let Some(ms) = info.elapsed_ms {
        right_parts.push(hud_elapsed(ms));
    }
    let right = avatar_status_line(&right_parts.join("  "), 44);
    let mut header = vec![b' '; FRAME_W];
    let place = |buf: &mut [u8], at: usize, text: &str| {
        for (i, b) in text.bytes().enumerate() {
            if at + i < buf.len() {
                buf[at + i] = b;
            }
        }
    };
    place(&mut header, 0, "NEXUS  |  MACHINE VOICE");
    if !status.is_empty() {
        place(&mut header, 28, &status);
    }
    if !right.is_empty() {
        let at = FRAME_W.saturating_sub(right.len());
        place(&mut header, at, &right);
    }
    let header = String::from_utf8(header).expect("header ASCII hai");

    let mut out = Vec::with_capacity(frame.len() + 4);
    out.push(border('/', '\\'));
    out.push(format!("|{} {} {}|", side(""), header, side("")));
    for (row, line) in frame.iter().enumerate() {
        out.push(format!(
            "|{} {} {}|",
            side(work_rows.get(row).map(String::as_str).unwrap_or("")),
            line,
            side("")
        ));
    }
    // Subtitle neeche beech mein, asal bola vaakya; khaali
    // ho toh purana > word fallback waisa hi.
    let subtitle = avatar_status_line(info.subtitle.trim(), FRAME_W - 4);
    let mut mid = if !subtitle.is_empty() {
        let pad = (FRAME_W - subtitle.len()) / 2;
        format!("{}{subtitle}", " ".repeat(pad))
    } else if word.is_empty() {
        String::new()
    } else {
        format!(" > {word}")
    };
    while mid.len() < FRAME_W {
        mid.push(' ');
    }
    out.push(format!("|{} {} {}|", side(""), &mid[..FRAME_W], side("")));
    out.push(border('\\', '/'));
    debug_assert!(out.iter().all(|r| r.is_ascii() && r.len() == W));
    out
}

/// AVATAR-22: URL se sirf host:port — path/query/userinfo kabhi screen par
/// nahi (privacy; line asal kaam ki ho, dhyaan keemti hai).
fn work_host(url: &str) -> Option<String> {
    let rest = url.split("://").nth(1).unwrap_or(url);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit('@').next().unwrap_or("");
    if host.is_empty()
        || !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'))
    {
        return None;
    }
    Some(host.to_string())
}

/// AVATAR-22: video jaisa side code/log, lekin har line asal op ke asal field
/// se — op, host, status, count, text lambai, error code, naapa samay. Fill
/// value, page text, title, URL path/query kabhi nahi. Jo field response mein
/// nahi, uski line banti hi nahi.
pub fn work_lines(cmd: &Value, resp: &Value) -> Vec<String> {
    let op_raw = resp
        .get("op")
        .and_then(Value::as_str)
        .or_else(|| cmd.get("op").and_then(Value::as_str))
        .unwrap_or("op");
    let op = avatar_status_line(op_raw, 24);
    let ok = resp.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let mut lines = vec![format!("> {op} {}", if ok { "ok" } else { "BLOCKED" })];
    let result = resp.get("result");
    let url = result
        .and_then(|r| r.get("url"))
        .and_then(Value::as_str)
        .or_else(|| cmd.get("url").and_then(Value::as_str));
    if let Some(host) = url.and_then(work_host) {
        lines.push(format!("host {host}"));
    }
    if let Some(status) = result.and_then(|r| r.get("status")).and_then(Value::as_u64) {
        lines.push(format!("status {status}"));
    }
    let count = result.and_then(|r| {
        r.get("count").and_then(Value::as_u64).or_else(|| {
            r.get("elements")
                .and_then(Value::as_array)
                .map(|a| a.len() as u64)
        })
    });
    if let Some(n) = count {
        if op == "discover" || op == "browse" {
            lines.push(format!("found {n} controls"));
        } else {
            lines.push(format!("count {n}"));
        }
    }
    if let Some(text) = result.and_then(|r| r.get("text")).and_then(Value::as_str) {
        lines.push(format!("text {} chars", text.chars().count()));
    }
    if let Some(bytes) = result.and_then(|r| r.get("bytes")).and_then(Value::as_u64) {
        lines.push(format!("bytes {bytes}"));
    }
    if result
        .and_then(|r| r.get("truncated"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        lines.push("truncated".to_string());
    }
    if let Some(code) = resp
        .get("error")
        .and_then(|e| e.get("code"))
        .and_then(Value::as_str)
    {
        lines.push(format!("code {}", avatar_status_line(code, 24)));
    }
    if let Some(ms) = resp
        .get("timing")
        .and_then(|t| t.get("totalMs"))
        .and_then(Value::as_f64)
    {
        lines.push(format!("t {}ms", ms.round() as u64));
    }
    lines
}

/// AVATAR-22: asal kaam se judaa HUD. Browser stream har
/// op ke baad `push` karta hai; frame mein side panel
/// mein wahi asal linein chalti hain, taaza aakhir mein.
/// Kaam na ho toh panel shaant — random line kabhi nahi.
pub struct WorkHud {
    lines: Vec<String>,
    ops: usize,
    last_ok: Option<bool>,
}

impl Default for WorkHud {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkHud {
    pub fn new() -> WorkHud {
        WorkHud {
            lines: Vec::new(),
            ops: 0,
            last_ok: None,
        }
    }

    pub fn push(&mut self, cmd: &Value, resp: &Value) {
        self.ops += 1;
        self.last_ok = resp.get("ok").and_then(Value::as_bool);
        self.lines.extend(work_lines(cmd, resp));
        // Panel 43 row ka hai; purani linein chhod do taaki
        // dhyaan taaza kaam par rahe.
        if self.lines.len() > 60 {
            self.lines.drain(..self.lines.len() - 60);
        }
    }

    fn rows(&self, t_ms: u64) -> Vec<String> {
        let state = match self.last_ok {
            Some(false) => State::Error,
            Some(true) => State::Thinking,
            None => State::Idle,
        };
        let mut frame = render_frame(state, Viseme::Rest, t_ms);
        apply_alive_motion(&mut frame, t_ms, 0.2);
        let status = match self.last_ok {
            Some(false) => "BLOCKED",
            Some(true) => "WORKING",
            None => "READY",
        };
        let facts = if self.ops > 0 {
            vec![format!("ops {}", self.ops)]
        } else {
            Vec::new()
        };
        hud_wrap_info(
            &frame,
            &HudInfo {
                status,
                word: "",
                subtitle: "",
                elapsed_ms: if self.ops > 0 { Some(t_ms) } else { None },
                work: &self.lines,
                facts: &facts,
            },
        )
    }

    #[allow(dead_code)] // test/proof API; stream render_color use karta hai
    pub fn render_plain(&self, t_ms: u64) -> String {
        self.rows(t_ms).join("\n")
    }

    pub fn render_color(&self, t_ms: u64) -> String {
        colorize_styled(&self.rows(t_ms), Color::Red, None)
    }
}

struct Opts {
    state: State,
    viseme: Viseme,
    text: Option<String>,
    file: Option<String>,
    fps: u32,
    duration_ms: Option<u64>,
    json: bool,
    color: Option<Color>,
    no_color: bool,
    hacker: Option<bool>,
    hud: bool,
    hud_lines: Vec<String>,
    subtitle: Option<String>,
    eyes: Option<EyePreset>,
    mood: Option<Mood>,
    aggression: Option<bool>,
}

fn parse_opts(rest: &[String]) -> Result<Opts, String> {
    let mut o = Opts {
        state: State::Idle,
        viseme: Viseme::Rest,
        text: None,
        file: None,
        fps: 12,
        duration_ms: None,
        json: false,
        color: None,
        no_color: false,
        hacker: None,
        hud: false,
        hud_lines: Vec::new(),
        subtitle: None,
        eyes: None,
        mood: None,
        aggression: None,
    };
    let mut i = 0;
    while i < rest.len() {
        let a = rest[i].as_str();
        let val = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            rest.get(*i)
                .cloned()
                .ok_or_else(|| format!("{a} ke baad value chahiye"))
        };
        match a {
            "--state" => {
                let v = val(&mut i)?;
                o.state = State::parse(&v).ok_or_else(|| format!("state galat: {v}"))?;
            }
            "--viseme" => {
                let v = val(&mut i)?;
                o.viseme = [
                    Viseme::Rest,
                    Viseme::Closed,
                    Viseme::Open,
                    Viseme::Wide,
                    Viseme::Round,
                    Viseme::Teeth,
                    Viseme::Tongue,
                    Viseme::Back,
                    Viseme::Small,
                ]
                .into_iter()
                .find(|x| x.name() == v)
                .ok_or_else(|| format!("viseme galat: {v}"))?;
            }
            "--text" => o.text = Some(val(&mut i)?),
            "--file" => o.file = Some(val(&mut i)?),
            "--fps" => {
                let v = val(&mut i)?;
                o.fps = v.parse().map_err(|_| format!("fps number nahi: {v}"))?;
                if !(1..=30).contains(&o.fps) {
                    return Err("fps 1..30 hona chahiye".into());
                }
            }
            "--duration-ms" => {
                let v = val(&mut i)?;
                let d: u64 = v
                    .parse()
                    .map_err(|_| format!("duration-ms number nahi: {v}"))?;
                if d == 0 || d > 600_000 {
                    return Err("duration-ms 1..600000 hona chahiye".into());
                }
                o.duration_ms = Some(d);
            }
            "--json" => o.json = true,
            "--color" => {
                // --color akela = laal; --color blue|green|yellow...
                match rest.get(i + 1) {
                    Some(v) if !v.starts_with('-') => {
                        o.color = Some(Color::parse(v).ok_or_else(|| {
                            format!("rang galat: {v} (red|blue|green|yellow|cyan|magenta|white)")
                        })?);
                        i += 1;
                    }
                    _ => o.color = Some(Color::Red),
                }
            }
            "--no-color" => o.no_color = true,
            "--hacker" => o.hacker = Some(true),
            "--hud" => o.hud = true,
            "--no-hud" => o.hud = false,
            // AVATAR-11: asal work line, caller deta hai.
            // HUD khud kuch invent nahi karta.
            "--hud-line" => {
                let v = val(&mut i)?;
                if v.trim().is_empty() || v.chars().count() > 200 {
                    return Err("hud-line khaali ya 200 akshar se lambi hai".into());
                }
                if o.hud_lines.len() >= 24 {
                    return Err("hud-line 24 se zyada nahi".into());
                }
                o.hud_lines.push(v);
                o.hud = true;
            }
            // AVATAR-23: asal bola vaakya subtitle ke liye.
            "--subtitle" => {
                let v = val(&mut i)?;
                if v.trim().is_empty() || v.chars().count() > 200 {
                    return Err("subtitle khaali ya 200 akshar se lamba hai".into());
                }
                o.subtitle = Some(v);
                o.hud = true;
            }
            "--no-hacker" => o.hacker = Some(false),
            "--eyes" => {
                let v = val(&mut i)?;
                o.eyes = Some(
                    EyePreset::parse(&v)
                        .ok_or_else(|| format!("eyes galat: {v} (film|wrath|arena)"))?,
                );
            }
            "--mood" => {
                let v = val(&mut i)?;
                o.mood = Some(
                    Mood::parse(&v)
                        .ok_or_else(|| format!("mood galat: {v} (calm|alert|angry|smirk)"))?,
                );
            }
            "--aggression" => {
                let v = val(&mut i)?;
                o.aggression = Some(match v.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return Err(format!("aggression galat: {v} (on|off)")),
                });
            }
            other => return Err(format!("anjaan flag: {other}")),
        }
        i += 1;
    }
    Ok(o)
}

pub fn run_avatar_mode(args: &[String]) -> ExitCode {
    let sub = args.first().map(String::as_str).unwrap_or("");
    let rest = if args.is_empty() { &[][..] } else { &args[1..] };
    let fail = |msg: &str| {
        println!("{}", err_json(msg));
        ExitCode::from(2)
    };
    let mut opts = match parse_opts(rest) {
        Ok(o) => o,
        Err(e) => return fail(&e),
    };
    // User ka rang: --color flag, warna NEXUS_AVATAR_COLOR env.
    if opts.color.is_none() {
        if let Ok(env_color) = std::env::var("NEXUS_AVATAR_COLOR") {
            match Color::parse(&env_color) {
                Some(c) => opts.color = Some(c),
                None => return fail(&format!("NEXUS_AVATAR_COLOR galat: {env_color}")),
            }
        }
    }
    let color = opts.color.unwrap_or(Color::Red);
    // AVATAR-06: koi style flag ho tabhi opt-in renderer;
    // warna None aur purana raasta byte-by-byte waisa.
    let style: Option<AvatarStyle> =
        if opts.eyes.is_some() || opts.mood.is_some() || opts.aggression.is_some() {
            let mood = opts.mood.unwrap_or(Mood::Calm);
            Some(AvatarStyle {
                eyes: opts.eyes.unwrap_or(EyePreset::Film),
                mood,
                aggression: opts.aggression.unwrap_or(mood == Mood::Angry),
            })
        } else {
            None
        };
    // AVATAR-11: HUD facts sirf asal chuni setting.
    let hud_facts: Vec<String> = match style {
        Some(st) => {
            let mut v = vec![
                format!("eyes {}", st.eyes.name()),
                format!("mood {}", st.mood.name()),
            ];
            if st.aggression {
                v.push("aggression on".to_string());
            }
            v
        }
        None => Vec::new(),
    };
    match sub {
        "show" => {
            let frame = match style {
                Some(st) => render_frame_styled(opts.state, opts.viseme, 1000, st),
                None => render_frame(opts.state, opts.viseme, 1000),
            };
            let hacker = opts.hacker.unwrap_or(false);
            // Show ek pal ki tasveer hai — naapa samay nahi
            // hai, isliye elapsed None (jhootha t nahi).
            let hud_frame = if opts.hud {
                Some(hud_wrap_info(
                    &frame,
                    &HudInfo {
                        status: &opts.state.name().to_uppercase(),
                        word: "",
                        subtitle: opts.subtitle.as_deref().unwrap_or(""),
                        elapsed_ms: None,
                        work: &opts.hud_lines,
                        facts: &hud_facts,
                    },
                ))
            } else {
                None
            };
            if opts.json {
                println!(
                    "{}",
                    json!({"ok": true, "op": "avatar", "kind": "show",
                    "state": opts.state.name(), "viseme": opts.viseme.name(),
                    "color": color.name(), "hacker": hacker,
                    "eyes": style.map(|st| st.eyes.name()),
                    "mood": style.map(|st| st.mood.name()),
                    "aggression": style.map(|st| st.aggression),
                    "eyeParams": style.map(|st| { let (a,b,c,d)=st.eyes.params(); json!([a,b,c,d]) }),
                    "width": FRAME_W, "height": FRAME_H, "frame": frame,
                    "hud": opts.hud,
                    "hudLines": opts.hud_lines,
                    "hudFrame": hud_frame,
                    "hackerFrame": if hacker { json!(hacker_wrap(&frame, 1000, "")) } else { Value::Null }})
                );
            } else if opts.hud {
                // AVATAR-11 HUD: laal frame, sirf asal linein.
                let wrapped = hud_frame.unwrap_or_default();
                if opts.no_color {
                    println!("{}", wrapped.join("\n"));
                } else {
                    println!("{}", colorize_styled(&wrapped, color, None));
                }
            } else if hacker {
                // Shaant status wrap, usi rang mein.
                let wrapped = hacker_wrap(&frame, 1000, "");
                if opts.no_color {
                    println!("{}", wrapped.join("\n"));
                } else {
                    println!("{}", if style.is_some() { colorize_styled(&wrapped, color, None) } else { colorize(&wrapped, color) });
                }
            } else if opts.color.is_some() || style.is_some() {
                println!("{}", if style.is_some() { colorize_styled(&frame, color, None) } else { colorize(&frame, color) });
            } else {
                println!("{}", frame.join("\n"));
            }
            ExitCode::SUCCESS
        }
        "speak" | "play" => {
            let Some(text) = opts.text.as_deref().filter(|t| !t.trim().is_empty()) else {
                return fail("--text chahiye (khaali nahi)");
            };
            if text.chars().count() > 2000 {
                return fail("text 2000 akshar se zyada hai");
            }
            let mut frames = speak_frames(text, opts.fps, opts.duration_ms);
            if let Some(st) = style {
                style_frames(&mut frames, st, false);
            }
            if sub == "speak" {
                let dur = frames
                    .last()
                    .map(|f| f["tMs"].as_u64().unwrap_or(0) + 1000 / opts.fps as u64)
                    .unwrap_or(0);
                println!(
                    "{}",
                    json!({"ok": true, "op": "avatar", "kind": "speak",
                    "fps": opts.fps, "durationMs": dur, "frameCount": frames.len(),
                    "frames": frames})
                );
                return ExitCode::SUCCESS;
            }
            // play: terminal ke andar animation. Sirf badli hui
            // lines dobara likhte hain (diff redraw) — poora frame
            // har baar nahi, isliye CPU na ke barabar lagta hai.
            use std::io::Write;
            let step = std::time::Duration::from_millis(1000 / opts.fps as u64);
            let mut out = std::io::stdout().lock();
            let _ = write!(out, "\x1b[?25l\x1b[H\x1b[2J");
            let mut prev: Vec<String> = Vec::new();
            let mut prev_word = String::new();
            for f in &frames {
                let frame: Vec<String> = f["frame"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| r.as_str().unwrap().to_string())
                    .collect();
                let word_now = f["word"].as_str().unwrap_or("");
                let wrapped = if opts.hud {
                    hud_wrap_info(
                        &frame,
                        &HudInfo {
                            status: "SPEAKING",
                            word: word_now,
                            subtitle: f["subtitle"].as_str().unwrap_or(""),
                            elapsed_ms: f["tMs"].as_u64(),
                            work: &opts.hud_lines,
                            facts: &hud_facts,
                        },
                    )
                } else if opts.hacker.unwrap_or(true) {
                    hacker_wrap(&frame, f["tMs"].as_u64().unwrap_or(0), word_now)
                } else {
                    frame
                };
                let lines: Vec<String> = if !opts.no_color {
                    colorize_styled(&wrapped, color, None)
                        .lines()
                        .map(str::to_string)
                        .collect()
                } else {
                    wrapped
                };
                for (row, line) in lines.iter().enumerate() {
                    if prev.get(row) != Some(line) {
                        let _ = write!(out, "\x1b[{};1H{}", row + 1, line);
                    }
                }
                let word = f["word"].as_str().unwrap_or("");
                if word != prev_word {
                    let _ = write!(out, "\x1b[{};1H\x1b[2K  {}", lines.len() + 1, word);
                    prev_word = word.to_string();
                }
                prev = lines;
                let _ = out.flush();
                std::thread::sleep(step);
            }
            let rest_frame = match style {
                Some(st) => render_frame_styled(State::Idle, Viseme::Rest, 1000, st),
                None => render_frame(State::Idle, Viseme::Rest, 1000),
            };
            let wrapped = if opts.hud {
                hud_wrap_info(
                    &rest_frame,
                    &HudInfo {
                        status: "READY",
                        word: "",
                        subtitle: "",
                        elapsed_ms: None,
                        work: &opts.hud_lines,
                        facts: &hud_facts,
                    },
                )
            } else if opts.hacker.unwrap_or(true) {
                hacker_wrap(&rest_frame, 1000, "")
            } else {
                rest_frame
            };
            let lines: Vec<String> = if !opts.no_color {
                colorize_styled(&wrapped, color, None)
                    .lines()
                    .map(str::to_string)
                    .collect()
            } else {
                wrapped
            };
            for (row, line) in lines.iter().enumerate() {
                if prev.get(row) != Some(line) {
                    let _ = write!(out, "\x1b[{};1H{}", row + 1, line);
                }
            }
            let _ = writeln!(out, "\x1b[{};1H\x1b[2K\x1b[?25h", lines.len() + 1);
            let _ = out.flush();
            ExitCode::SUCCESS
        }
        "boot" => {
            // Crazy boot: code se chehra, scan, eye ignition,
            // glitch, stillness. --json par frames, warna terminal
            // mein diff-redraw play (stillness mein zero write).
            let mut frames = boot_frames(opts.fps);
            if let Some(st) = style {
                style_frames(&mut frames, st, true);
            }
            if opts.json {
                println!(
                    "{}",
                    json!({"ok": true, "op": "avatar", "kind": "boot",
                    "fps": opts.fps, "durationMs": BOOT_DURATION_MS,
                    "frameCount": frames.len(), "frames": frames})
                );
                return ExitCode::SUCCESS;
            }
            use std::io::Write;
            let step = std::time::Duration::from_millis(1000 / opts.fps as u64);
            let mut out = std::io::stdout().lock();
            let _ = write!(out, "\x1b[?25l\x1b[H\x1b[2J");
            let mut prev: Vec<String> = Vec::new();
            for f in &frames {
                let t = f["tMs"].as_u64().unwrap_or(0);
                let frame: Vec<String> = f["frame"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| r.as_str().unwrap().to_string())
                    .collect();
                // Stillness mein HUD bhi freeze — zero redraw.
                let frozen_t = t.min(1700);
                let wrapped = if opts.hud {
                    hud_wrap_info(
                        &frame,
                        &HudInfo {
                            status: f["label"].as_str().unwrap_or("READY"),
                            word: "",
                            subtitle: "",
                            elapsed_ms: Some(frozen_t),
                            work: &opts.hud_lines,
                            facts: &hud_facts,
                        },
                    )
                } else if opts.hacker.unwrap_or(true) {
                    hacker_wrap_labeled(
                        &frame,
                        "",
                        Some(f["label"].as_str().unwrap_or("READY")),
                    )
                } else {
                    frame
                };
                let scan = f["scanRow"].as_u64().map(|v| v as usize);
                let lines: Vec<String> = if !opts.no_color {
                    if style.is_some() { colorize_styled(&wrapped, color, scan) } else { colorize_with_scan(&wrapped, color, scan) }
                        .lines()
                        .map(str::to_string)
                        .collect()
                } else {
                    wrapped
                };
                for (row, line) in lines.iter().enumerate() {
                    if prev.get(row) != Some(line) {
                        let _ = write!(out, "\x1b[{};1H{}", row + 1, line);
                    }
                }
                prev = lines;
                let _ = out.flush();
                std::thread::sleep(step);
            }
            let _ = writeln!(out, "\x1b[{};1H\x1b[?25h", prev.len() + 1);
            let _ = out.flush();
            ExitCode::SUCCESS
        }
        "idle" => {
            // AVATAR-21: chup baithe saans/sway. --json par
            // frames, warna terminal mein diff-redraw play.
            let dur = opts.duration_ms.unwrap_or(5000);
            let mut frames = idle_frames(dur, opts.fps);
            if let Some(st) = style {
                style_frames(&mut frames, st, false);
            }
            if opts.json {
                println!(
                    "{}",
                    json!({"ok": true, "op": "avatar", "kind": "idle",
                    "fps": opts.fps, "durationMs": dur,
                    "frameCount": frames.len(), "frames": frames})
                );
                return ExitCode::SUCCESS;
            }
            use std::io::Write;
            let step = std::time::Duration::from_millis(1000 / opts.fps as u64);
            let mut out = std::io::stdout().lock();
            let _ = write!(out, "\x1b[?25l\x1b[H\x1b[2J");
            let mut prev: Vec<String> = Vec::new();
            for f in &frames {
                let frame: Vec<String> = f["frame"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| r.as_str().unwrap().to_string())
                    .collect();
                let wrapped = if opts.hud {
                    hud_wrap_info(
                        &frame,
                        &HudInfo {
                            status: "READY",
                            word: "",
                            subtitle: "",
                            elapsed_ms: f["tMs"].as_u64(),
                            work: &opts.hud_lines,
                            facts: &hud_facts,
                        },
                    )
                } else if opts.hacker.unwrap_or(true) {
                    hacker_wrap(&frame, f["tMs"].as_u64().unwrap_or(0), "")
                } else {
                    frame
                };
                let lines: Vec<String> = if !opts.no_color {
                    colorize_styled(&wrapped, color, None)
                        .lines()
                        .map(str::to_string)
                        .collect()
                } else {
                    wrapped
                };
                for (row, line) in lines.iter().enumerate() {
                    if prev.get(row) != Some(line) {
                        let _ = write!(out, "\x1b[{};1H{}", row + 1, line);
                    }
                }
                prev = lines;
                let _ = out.flush();
                std::thread::sleep(step);
            }
            let _ = writeln!(out, "\x1b[{};1H\x1b[?25h", prev.len() + 1);
            let _ = out.flush();
            ExitCode::SUCCESS
        }
        "wav" => {
            let Some(path) = opts.file.as_deref() else {
                return fail("--file <voice.wav> chahiye");
            };
            let bytes = match std::fs::read(path) {
                Ok(b) if b.len() <= 64 * 1024 * 1024 => b,
                Ok(_) => return fail("WAV 64MB se bada hai"),
                Err(e) => return fail(&format!("WAV padh nahi paya: {e}")),
            };
            match wav_frames(&bytes, opts.fps) {
                Ok(mut frames) => {
                    if let Some(st) = style {
                        style_frames(&mut frames, st, false);
                    }
                    let dur = frames
                        .last()
                        .map(|f| f["tMs"].as_u64().unwrap_or(0) + 1000 / opts.fps as u64)
                        .unwrap_or(0);
                    // AVATAR-23: --text transcript diya ho toh
                    // subtitle vaakya lambai ke anupaat se
                    // baant-te hain (andaaz timing; asal shabd
                    // wahi hain jo bole gaye). Text na ho toh
                    // subtitle khaali — jhootha text kabhi nahi.
                    if let Some(text) = opts.text.as_deref().filter(|t| !t.trim().is_empty()) {
                        let sentences: Vec<String> = text_to_visemes(text)
                            .iter()
                            .map(|v| v.sentence.clone())
                            .fold(Vec::new(), |mut acc: Vec<String>, s| {
                                if acc.last() != Some(&s) && !s.is_empty() {
                                    acc.push(s);
                                }
                                acc
                            });
                        let total_chars: usize =
                            sentences.iter().map(|s| s.chars().count()).sum::<usize>().max(1);
                        let mut bounds: Vec<(u64, &String)> = Vec::new();
                        let mut acc = 0usize;
                        for s in &sentences {
                            acc += s.chars().count();
                            bounds.push((dur * acc as u64 / total_chars as u64, s));
                        }
                        for f in frames.iter_mut() {
                            let t = f["tMs"].as_u64().unwrap_or(0);
                            let sub = bounds
                                .iter()
                                .find(|(end, _)| t < *end)
                                .or_else(|| bounds.last())
                                .map(|(_, s)| s.as_str())
                                .unwrap_or("");
                            f["subtitle"] = json!(sub);
                        }
                    }
                    println!(
                        "{}",
                        json!({"ok": true, "op": "avatar", "kind": "wav",
                        "fps": opts.fps, "durationMs": dur, "frameCount": frames.len(),
                        "frames": frames})
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => fail(&e),
            }
        }
        _ => fail("usage: nexus avatar show|speak|wav|play|boot|idle [--eyes film|wrath|arena] [--mood calm|alert|angry|smirk] [--aggression on|off] [--hud] [--hud-line <asal work line>] [flags]"),
    }
}

fn err_json(msg: &str) -> Value {
    json!({"ok": false, "op": "avatar",
           "error": {"code": "MALFORMED_INPUT", "message": msg, "retryable": false}})
}

#[cfg(test)]
#[allow(clippy::needless_range_loop, clippy::needless_update)]
mod tests {
    use super::*;

    const AVATAR_STATES: [State; 6] = [
        State::Idle,
        State::Listening,
        State::Thinking,
        State::Speaking,
        State::Happy,
        State::Error,
    ];

    const AVATAR_VISEMES: [Viseme; 9] = [
        Viseme::Rest,
        Viseme::Closed,
        Viseme::Open,
        Viseme::Wide,
        Viseme::Round,
        Viseme::Teeth,
        Viseme::Tongue,
        Viseme::Back,
        Viseme::Small,
    ];

    fn avatar_strip_ansi(text: &str) -> String {
        let mut out = String::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                assert_eq!(chars.next(), Some('['));
                let mut terminated = false;
                for c in chars.by_ref() {
                    if c == 'm' {
                        terminated = true;
                        break;
                    }
                    assert!(c.is_ascii_digit() || c == ';');
                }
                assert!(terminated);
            } else {
                out.push(c);
            }
        }
        out
    }

    #[test]
    fn frame_is_fixed_ascii_box() {
        assert_eq!((FRAME_W, FRAME_H), (100, 43));
        // AVATAR-13: envelope rows 24-28, band seam row 26,
        // centre col 50. Chin highlight row 29 envelope se bahar.
        assert_eq!((MOUTH_ROW, MOUTH_COL, MOUTH_W, MOUTH_H), (24, 42, 17, 5));
        assert_eq!(MOUTH_ROW + 2 - EYE_ROW, 9);
        assert_eq!(MOUTH_COL + MOUTH_W / 2, 50);
        assert_eq!(29 - (MOUTH_ROW + MOUTH_H), 0);
        for row in TEMPLATE {
            assert!(row.is_ascii());
            assert_eq!(row.len(), 100);
        }
        for st in AVATAR_STATES {
            for v in AVATAR_VISEMES {
                assert!(v
                    .mouth_shape()
                    .iter()
                    .flatten()
                    .all(|b| *b == 0 || b.is_ascii_graphic() || *b == b' '));
                for t in [0, 119, 120, 1000, 3400, u64::MAX] {
                    let frame = render_frame(st, v, t);
                    assert_eq!(frame.len(), FRAME_H);
                    for row in frame {
                        assert!(row.is_ascii(), "{st:?} {v:?} {t}");
                        assert_eq!(row.len(), FRAME_W, "{st:?} {v:?} {t}");
                    }
                }
            }
        }
    }

    #[test]
    fn rest_idle_is_exact_template() {
        // AVATAR-07: template ke asal glyph waisi hi; sirf
        // narrow eye overlay (row 17) aur hood ke andar ke
        // khaali shadow cell (':'/';' fill) badalte hain.
        for st in [State::Idle, State::Speaking] {
            let frame = render_frame(st, Viseme::Rest, 1000);
            for (row, (actual, expected)) in frame.iter().zip(TEMPLATE.iter()).enumerate() {
                for col in 0..FRAME_W {
                    let want = expected.as_bytes()[col];
                    let mouth = (MOUTH_ROW..MOUTH_ROW + MOUTH_H).contains(&row)
                        && (MOUTH_COL..MOUTH_COL + MOUTH_W).contains(&col);
                    if row != EYE_ROW && !mouth && want != b' ' {
                        assert_eq!(actual.as_bytes()[col], want, "row {row} col {col}");
                    }
                }
            }
        }
        // Independent landmarks catch accidental centering/eye substitution.
        assert_eq!(TEMPLATE[0], " ".repeat(100));
        assert_eq!(&TEMPLATE[42][52..54], "::");
        assert!(TEMPLATE[EYE_ROW].contains("8#@@#98 ;; 88 ;;:89#@@#8"));
    }

    #[test]
    fn overlays_never_change_other_template_bytes() {
        let eyes = avatar_eye_columns();
        for st in AVATAR_STATES {
            for v in AVATAR_VISEMES {
                for t in [0, 1000] {
                    let frame = render_frame(st, v, t);
                    for row in 0..FRAME_H {
                        for col in 0..FRAME_W {
                            let mouth = (MOUTH_ROW..MOUTH_ROW + MOUTH_H).contains(&row)
                                && (MOUTH_COL..MOUTH_COL + MOUTH_W).contains(&col);
                            let eye = row == EYE_ROW
                                && eyes.iter().any(|x| (*x..*x + EYE_W).contains(&col));
                            // AVATAR-07: template ke asal glyph
                            // kabhi nahi badalte; khaali shadow
                            // cell fill ho sakta hai.
                            if !mouth && !eye && TEMPLATE[row].as_bytes()[col] != b' ' {
                                assert_eq!(
                                    frame[row].as_bytes()[col],
                                    TEMPLATE[row].as_bytes()[col],
                                    "{st:?} {v:?} t={t} row={row} col={col}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn mouth_changes_with_viseme_and_states_differ() {
        use std::collections::HashSet;

        let base = render_frame(State::Speaking, Viseme::Rest, 1000);
        let mut shapes = HashSet::new();
        for v in AVATAR_VISEMES {
            let frame = render_frame(State::Speaking, v, 1000);
            assert_eq!(&frame[..MOUTH_ROW], &base[..MOUTH_ROW]);
            assert_eq!(&frame[MOUTH_ROW + MOUTH_H..], &base[MOUTH_ROW + MOUTH_H..]);

            for row in MOUTH_ROW..MOUTH_ROW + MOUTH_H {
                assert_eq!(&frame[row][..MOUTH_COL], &base[row][..MOUTH_COL]);
                assert_eq!(
                    &frame[row][MOUTH_COL + MOUTH_W..],
                    &base[row][MOUTH_COL + MOUTH_W..]
                );
            }
            shapes.insert(frame[MOUTH_ROW..MOUTH_ROW + MOUTH_H].to_vec());
        }
        // AVATAR-12: rest = band honth, isliye ek shape kam.
        assert_eq!(shapes.len(), AVATAR_VISEMES.len() - 1);

        let idle = render_frame(State::Idle, Viseme::Rest, 1000);
        assert_eq!(idle, base); // Intentional: same resting eyes and mouth.
        let mut distinct = HashSet::new();
        distinct.insert(idle);
        for st in [
            State::Listening,
            State::Thinking,
            State::Happy,
            State::Error,
        ] {
            assert!(distinct.insert(render_frame(st, Viseme::Rest, 1000)));
        }
        assert_eq!(distinct.len(), 5);
    }

    #[test]
    fn mouth_outline_moves_not_just_erases() {
        // AVATAR-12/13/15: honth ki lakeer dikhe, dono honth
        // khulne par alag hon — sirf beech ke akshar gayab
        // hona movement nahi hai, aur ghira dabba bhi nahi.
        const OUTLINE: &[u8] = b",'\\/-_.~v";
        let region = |v: Viseme| -> Vec<Vec<u8>> {
            let frame = render_frame(State::Speaking, v, 1000);
            (24..=28)
                .map(|r| frame[r].as_bytes()[42..59].to_vec())
                .collect()
        };
        let cavity =
            |v: Viseme| -> usize { region(v).iter().flatten().filter(|b| **b == b' ').count() };
        let outline_cells = |v: Viseme| -> usize {
            region(v)
                .iter()
                .flatten()
                .filter(|b| OUTLINE.contains(b))
                .count()
        };
        // Band: cavity zero, seam outline maujood.
        assert_eq!(cavity(Viseme::Closed), 0, "closed cavity");
        assert!(outline_cells(Viseme::Closed) >= 9, "closed outline");
        // Rest par bhi band honth ki outline (gayab nahi).
        assert_eq!(region(Viseme::Rest), region(Viseme::Closed));
        // Khula/gol/chauda: andar slit + andheri texture,
        // saaf kaala dabba nahi (AVATAR-15).
        // AVATAR-16: andar template texture bachi rehti
        // hai, isliye khaali cavity chhota hai (1..=6).
        assert!(
            (1..=6).contains(&cavity(Viseme::Open)),
            "open slit cavity {}",
            cavity(Viseme::Open)
        );
        assert!(
            cavity(Viseme::Round) <= 6,
            "round chhota munh {}",
            cavity(Viseme::Round)
        );
        assert!(
            cavity(Viseme::Wide) <= 10,
            "wide slit {}",
            cavity(Viseme::Wide)
        );
        for v in [Viseme::Open, Viseme::Round, Viseme::Wide] {
            assert!(outline_cells(v) >= 12, "{v:?} outline {}", outline_cells(v));
            // Khade kinare bilkul nahi.
            let joined: Vec<u8> = region(v).concat();
            assert!(
                !joined.contains(&b'|') && !joined.contains(&b'(') && !joined.contains(&b')'),
                "{v:?} jyamitiya kinara"
            );
        }
        // Neeche wala honth: band row 26, khula row 28.
        let lower = |v: Viseme| -> usize {
            region(v)
                .iter()
                .rposition(|row| row.iter().any(|b| OUTLINE.contains(b)))
                .unwrap()
                + 24
        };
        assert_eq!(lower(Viseme::Closed), 26);
        assert_eq!(lower(Viseme::Open), 28);
        // Closed -> open outline mask sach mein badle (>=6 cell).
        let (a, b) = (region(Viseme::Closed), region(Viseme::Open));
        let changed = a
            .iter()
            .zip(b.iter())
            .flat_map(|(x, y)| x.iter().zip(y.iter()))
            .filter(|(x, y)| OUTLINE.contains(x) != OUTLINE.contains(y))
            .count();
        assert!(changed >= 6, "outline mask changed {changed}");
        // Outline normal tier, bright kabhi nahi (aankhein hi bright).
        let frame = render_frame(State::Speaking, Viseme::Open, 1000);
        for row in 24..=28 {
            for col in 42..59 {
                let ch = frame[row].as_bytes()[col] as char;
                if OUTLINE.contains(&(ch as u8)) {
                    assert_eq!(avatar_tier(row, col, ch), Tier::Normal, "{row} {col} {ch}");
                }
            }
        }
    }

    #[test]
    fn upper_lip_moves_and_mouth_opens_fully() {
        // AVATAR-13/15: upper lip static nahi, par asal
        // honth jaisa — upar wala kam hilta hai (band seam
        // row 26, poora khula centre row 25), neeche wala/
        // jabda zyada (halka row 27, poora row 28). Dono
        // sync mein alag hote hain, dabba nahi banta.
        const OUTLINE: &[u8] = b",\\'/-_.~v";
        let region = |v: Viseme| -> Vec<Vec<u8>> {
            let frame = render_frame(State::Speaking, v, 1000);
            (24..=28)
                .map(|r| frame[r].as_bytes()[42..59].to_vec())
                .collect()
        };
        // Centre col 50 = region index 8.
        let upper = |v: Viseme| -> usize {
            region(v)
                .iter()
                .position(|row| OUTLINE.contains(&row[8]))
                .unwrap()
                + 24
        };
        let lower = |v: Viseme| -> usize {
            region(v)
                .iter()
                .rposition(|row| OUTLINE.contains(&row[8]))
                .unwrap()
                + 24
        };
        let cavity_h =
            |v: Viseme| -> usize { region(v).iter().filter(|row| row[8] == b' ').count() };
        assert_eq!((upper(Viseme::Closed), lower(Viseme::Closed)), (26, 26));
        assert_eq!(cavity_h(Viseme::Closed), 0, "band cavity");
        // Halka: upar seam par hi, neeche wala alag hona shuru.
        assert_eq!((upper(Viseme::Small), lower(Viseme::Small)), (26, 27));
        // Poora khula: upar centre ek row, neeche do row —
        // jabda zyada hilta hai, yahi asal hai.
        assert_eq!((upper(Viseme::Open), lower(Viseme::Open)), (25, 28));
        // AVATAR-16 subtle: poora khula bhi slit unchaai 1.
        assert_eq!(cavity_h(Viseme::Open), 1, "open slit unchaai");
        // Chauda/gol poora nahi khulte: slit hi rehta hai.
        for v in [Viseme::Wide, Viseme::Round] {
            assert!(lower(v) <= 27, "{v:?} slit se zyada khula");
            assert!(cavity_h(v) <= 1, "{v:?} cavity unchaai");
        }
        assert_eq!(upper(Viseme::Closed) - upper(Viseme::Open), 1);
        assert_eq!(lower(Viseme::Open) - lower(Viseme::Closed), 2);
        // Khule munh mein purani band seam ka dash centre par nahi.
        assert_eq!(region(Viseme::Open)[2][8], b' ');
        // Band par rows 24/25/27/28 template jaise (lip sirf seam).
        let closed = render_frame(State::Speaking, Viseme::Closed, 1000);
        for row in [24usize, 25, 27, 28] {
            assert_eq!(
                &closed[row][42..59],
                &TEMPLATE[row][42..59],
                "band row {row} template"
            );
        }
        // Outline normal tier har row par, bright kabhi nahi.
        let frame = render_frame(State::Speaking, Viseme::Open, 1000);
        for row in 24..=28 {
            for col in 42..59 {
                let ch = frame[row].as_bytes()[col] as char;
                if OUTLINE.contains(&(ch as u8)) {
                    assert_eq!(avatar_tier(row, col, ch), Tier::Normal, "{row} {col} {ch}");
                }
            }
        }
    }

    #[test]
    fn blink_is_deterministic() {
        let closed = render_frame(State::Idle, Viseme::Rest, 0);
        let open = render_frame(State::Idle, Viseme::Rest, 1000);
        assert_ne!(closed, open);
        assert_eq!(closed, render_frame(State::Idle, Viseme::Rest, 119));
        assert_eq!(closed, render_frame(State::Idle, Viseme::Rest, 3400));
        assert_eq!(open, render_frame(State::Idle, Viseme::Rest, 120));
        for row in 0..FRAME_H {
            if row != EYE_ROW {
                assert_eq!(closed[row], open[row]);
            }
        }
    }

    #[test]
    fn raone_narrow_eyes_and_three_tier_color() {
        // AVATAR-04 (Astra Ra-One frames): narrow asymmetric bright slits,
        // gehra dim chehra, normal hood, bright sirf aankhein.
        let frame = render_frame(State::Speaking, Viseme::Rest, 1000);
        let eyes: Vec<&str> = avatar_eye_columns()
            .iter()
            .map(|x| &frame[EYE_ROW][*x..*x + EYE_W])
            .collect();
        for eye in &eyes {
            assert_eq!(eye.matches('@').count(), 2, "narrow slit: {eye:?}");
            assert!(!eye.contains('#'), "round LED nahi: {eye:?}");
        }
        assert_ne!(eyes[0], eyes[1], "halki asymmetry");
        // Template ke asal glyph waisi hi; sirf eye overlay,
        // AVATAR-12 band honth outline aur shadow fill badla.
        for row in 0..FRAME_H {
            if row != EYE_ROW {
                for col in 0..FRAME_W {
                    let want = TEMPLATE[row].as_bytes()[col];
                    let mouth = (MOUTH_ROW..MOUTH_ROW + MOUTH_H).contains(&row)
                        && (MOUTH_COL..MOUTH_COL + MOUTH_W).contains(&col);
                    if want != b' ' && !mouth {
                        assert_eq!(frame[row].as_bytes()[col], want, "row {row} col {col}");
                    }
                }
            }
        }
        let colored = colorize(&frame, Color::Red);
        assert!(colored.contains("\x1b[2;31m"), "dim chehra tier");
        assert!(colored.contains("\x1b[31m"), "normal hood tier");
        assert!(colored.contains("\x1b[1;91m"), "bright aankh tier");
        assert_eq!(avatar_strip_ansi(&colored), frame.join("\n"));
        // Bright tier sirf eye row par (chin ke @ bright nahi).
        for (row, line) in colored.split('\n').enumerate() {
            if row != EYE_ROW {
                assert!(!line.contains("\x1b[1;91m"), "row {row} bright");
            }
        }
        // Dim tier eye row ke aas-paas ke chehre par bhi hai.
        let eye_line = colored.split('\n').nth(EYE_ROW).unwrap();
        assert!(eye_line.contains("\x1b[2;31m"), "chehra dim: {eye_line:?}");
    }

    #[test]
    fn colorize_is_red_ansi_and_strips_to_plain() {
        let plain = render_frame(State::Speaking, Viseme::Open, 1000);
        let colored = colorize(&plain, Color::Red);
        assert!(colored.contains("\x1b[31m"));
        assert!(colored.contains("\x1b[1;91m"));
        assert_eq!(avatar_strip_ansi(&colored), plain.join("\n"));
        assert!(!plain.join("\n").contains('\x1b'));

        // AVATAR-04 three-tier: dim chehra, normal hood, bright
        // sirf eye row. Har row ANSI se shuru, reset par khatm.
        assert!(colored.contains("\x1b[2;31m"));
        for (row, colored_row) in colored.split('\n').enumerate() {
            assert!(colored_row.starts_with("\x1b["), "row {row}");
            assert!(colored_row.ends_with("\x1b[0m"), "row {row}");
            if row != EYE_ROW {
                assert!(!colored_row.contains("\x1b[1;91m"), "row {row}");
            }
        }
    }

    #[test]
    fn custom_colors_and_hacker_wrap() {
        let plain = render_frame(State::Speaking, Viseme::Open, 1000);
        for (color, base, bright) in [
            (Color::Red, 31, 91),
            (Color::Blue, 34, 94),
            (Color::Green, 32, 92),
            (Color::Yellow, 33, 93),
            (Color::Cyan, 36, 96),
            (Color::Magenta, 35, 95),
            (Color::White, 37, 97),
        ] {
            let colored = colorize(&plain, color);
            assert!(colored.contains(&format!("\x1b[{base}m")));
            assert!(colored.contains(&format!("\x1b[1;{bright}m")));
            assert_eq!(avatar_strip_ansi(&colored), plain.join("\n"));
            assert_eq!(Color::parse(color.name()), Some(color));
        }
        assert_eq!(Color::parse("laal"), Some(Color::Red));
        assert_eq!(Color::parse("pagal"), None);

        for columns in [80, 100, 108, 109, 120] {
            // AVATAR-11: random girta code gaya — screen par
            // sirf asal status/word, samay ke saath sajawat
            // nahi badalti (user ka attention precious hai).
            let first = hacker_wrap_columns(&plain, 0, "namaste", columns);
            let later = hacker_wrap_columns(&plain, 900, "namaste", columns);
            assert_eq!(first.len(), FRAME_H + 2);
            assert!(first[0].contains("SPEAKING"));
            assert!(first.last().unwrap().contains("namaste"));
            assert_eq!(first, later, "random sajawat nahi badlegi");
            assert_eq!(first, hacker_wrap_columns(&plain, 0, "namaste", columns));

            assert!(first.iter().all(|s| s.is_ascii() && s.len() <= FRAME_W));
            for (row, original) in first[1..FRAME_H + 1].iter().zip(&plain) {
                assert_eq!(row, original);
            }
            let colored = colorize(&first, Color::Green);
            assert!(colored.contains("\x1b[32m"));
            assert_eq!(avatar_strip_ansi(&colored), first.join("\n"));
        }

        let hostile_word = format!("\x1b[2J\n{}", "x".repeat(500));
        let wrapped = hacker_wrap_columns(&plain, 0, &hostile_word, 100);
        assert!(wrapped.iter().all(|s| s.len() <= 100));
        assert!(!wrapped.last().unwrap().contains('\x1b'));
        assert!(!wrapped.last().unwrap().contains('\n'));
    }

    #[test]
    fn hinglish_visemes() {
        let seq = |t: &str| {
            text_to_visemes(t)
                .iter()
                .map(|v| v.viseme)
                .collect::<Vec<_>>()
        };
        // "mama": closed-open-closed-open
        assert_eq!(
            seq("mama"),
            vec![Viseme::Closed, Viseme::Open, Viseme::Closed, Viseme::Open]
        );
        // "oo" gol + lamba
        let oo = text_to_visemes("oo");
        assert_eq!(oo.len(), 1);
        assert_eq!(oo[0].viseme, Viseme::Round);
        assert!(oo[0].dur_ms > text_to_visemes("o")[0].dur_ms);
        // digraph "sh" ek viseme
        assert_eq!(seq("sh"), vec![Viseme::Teeth]);
        assert_eq!(
            seq("bhai"),
            vec![Viseme::Closed, Viseme::Open, Viseme::Wide]
        );
        // viram = rest pause, lamba
        let p = text_to_visemes("a. b");
        assert!(p
            .iter()
            .any(|v| v.viseme == Viseme::Rest && v.dur_ms >= 200));
        // khaali text = khaali timeline
        assert!(text_to_visemes("").is_empty());
        // timeline contiguous
        let tl = text_to_visemes("Namaste bhai, Nexus taiyaar hai");
        for w in tl.windows(2) {
            assert_eq!(w[0].start_ms + w[0].dur_ms, w[1].start_ms);
        }
    }

    #[test]
    fn speak_frames_cover_duration_and_move_mouth() {
        let frames = speak_frames("Namaste bhai", 10, None);
        assert!(frames.len() >= 5);
        let mouths: std::collections::HashSet<String> = frames
            .iter()
            .map(|f| f["viseme"].as_str().unwrap().to_string())
            .collect();
        assert!(mouths.len() >= 3, "munh hilna chahiye: {mouths:?}");
        assert_eq!(frames[0]["tMs"], 0);
        // duration stretch: 2000ms par aakhri frame usi ke paas
        let stretched = speak_frames("Namaste bhai", 10, Some(2000));
        let last_t = stretched.last().unwrap()["tMs"].as_u64().unwrap();
        assert!((1800..=2000).contains(&last_t), "last_t={last_t}");
        assert!(stretched.len() > frames.len());
        // har frame mein poora art
        for f in &frames {
            assert_eq!(f["frame"].as_array().unwrap().len(), FRAME_H);
        }
    }

    fn make_wav(samples: &[i16], rate: u32) -> Vec<u8> {
        let mut b = Vec::new();
        let data_len = (samples.len() * 2) as u32;
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes()); // PCM
        b.extend_from_slice(&1u16.to_le_bytes()); // mono
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * 2).to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            b.extend_from_slice(&s.to_le_bytes());
        }
        b
    }

    #[test]
    fn wav_amplitude_drives_mouth() {
        // 0.5s khamoshi + 0.5s tez awaaz, 24kHz (Kantha jaisa)
        let mut samples = vec![0i16; 12000];
        for i in 0..12000 {
            samples.push(if i % 48 < 24 { 20000 } else { -20000 });
        }
        let frames = wav_frames(&make_wav(&samples, 24000), 10).unwrap();
        assert_eq!(frames.len(), 10);
        let open = |f: &Value| f["openness"].as_f64().unwrap();
        assert!(open(&frames[1]) < 0.1, "khamoshi mein munh band");
        assert!(open(&frames[8]) > 0.7, "tez awaaz mein munh khula");
        assert_eq!(frames[1]["viseme"], "rest");
        // galat WAV refuse
        assert!(wav_frames(b"not a wav at all........", 10).is_err());
        assert!(wav_frames(&[], 10).is_err());
    }

    #[test]
    fn mouth_shape_preserves_template_texture() {
        // 0 byte = template rakho; kinare par texture bachi rehti hai,
        // beech mein khula munh (space) aata hai.
        let shape = Viseme::Open.mouth_shape();
        assert_eq!(shape[0][0], 0);
        assert_eq!(shape[1][MOUTH_W - 1], 0);
        assert!(shape.iter().flatten().any(|b| *b == b' '));
        // AVATAR-13: rest = band honth outline, cavity nahi.
        assert_eq!(Viseme::Rest.mouth_shape(), Viseme::Closed.mouth_shape());
        assert!(!Viseme::Rest
            .mouth_shape()
            .iter()
            .flatten()
            .any(|b| *b == b' '));
        // Render mein mouth rectangle ke kinare template jaise hi.
        let frame = render_frame(State::Speaking, Viseme::Open, 1000);
        assert_eq!(
            frame[MOUTH_ROW].as_bytes()[MOUTH_COL],
            TEMPLATE[MOUTH_ROW].as_bytes()[MOUTH_COL]
        );
        // Chin highlight (row 29) overlay se bahar hai: asal
        // glyph waisi hi (AVATAR-07 fill sirf khaali cell par).
        for row in [29usize, 30] {
            for col in 0..FRAME_W {
                let want = TEMPLATE[row].as_bytes()[col];
                if want != b' ' {
                    assert_eq!(frame[row].as_bytes()[col], want, "row {row} col {col}");
                }
            }
        }
    }

    #[test]
    fn pose_hold_slows_lip_sync() {
        // 12fps par 160ms hold = 2 frame: pose turant nahi badalti,
        // lekin silence turant rest par le jati hai.
        let mut filter = PoseFilter::new(12);
        assert_eq!(filter.step(Viseme::Open), Viseme::Open);
        assert_eq!(filter.step(Viseme::Wide), Viseme::Open);
        assert_eq!(filter.step(Viseme::Wide), Viseme::Wide);
        assert_eq!(filter.step(Viseme::Rest), Viseme::Rest);
        // Onset bhi turant.
        assert_eq!(filter.step(Viseme::Round), Viseme::Round);
    }

    #[test]
    fn hysteresis_rejects_boundary_jitter() {
        let band = openness_band(0, 0.26);
        assert_eq!(band, 1);
        assert_eq!(openness_band(band, 0.23), 1);
        assert_eq!(openness_band(band, 0.17), 0);
    }

    #[test]
    fn text_timing_is_slower() {
        assert_eq!(text_to_visemes("aa")[0].dur_ms, 210);
        assert_eq!(text_to_visemes("m")[0].dur_ms, 115);
        assert_eq!(text_to_visemes("a")[0].dur_ms, 140);
        // Poora vaakya pehle se dheema: "namaste" purana ~675ms tha.
        let total = timeline_duration_ms(&text_to_visemes("namaste"));
        assert!(total >= 780, "namaste duration {total}ms");
    }

    #[test]
    fn wav_viseme_changes_are_bounded() {
        // Tez badalti awaaz par bhi pose-hold changes bandhta hai:
        // 2 second, 12fps = 24 frame, changes <= ~6/second + onset.
        let mut samples = Vec::new();
        for i in 0..48000 {
            let loud = (i / 2000) % 2 == 0;
            let amp = if loud { 24000 } else { 3000 };
            samples.push(if i % 100 < 50 { amp } else { -amp });
        }
        let frames = wav_frames(&make_wav(&samples, 24000), 12).unwrap();
        assert_eq!(frames.len(), 24);
        let changes = frames
            .windows(2)
            .filter(|w| w[0]["viseme"] != w[1]["viseme"])
            .count();
        assert!(changes <= 13, "changes={changes} 24 frame mein");
        // Deterministic: dobara wahi result.
        let again = wav_frames(&make_wav(&samples, 24000), 12).unwrap();
        assert_eq!(frames, again);
    }

    #[test]
    fn boot_code_assembly_ignition_then_stillness() {
        // AVATAR-05 crazy boot (Astra plan): code se chehra bane,
        // scan sweep, aankhein ek baar jalein, chhota glitch,
        // phir stillness — idle par zero badlaav.
        let frames = boot_frames(12);
        assert!(frames.len() >= 30, "boot frames={}", frames.len());
        let phases: Vec<&str> = frames
            .iter()
            .map(|f| f["phase"].as_str().unwrap())
            .collect();
        for want in ["assemble", "scan", "ignite", "settle", "still"] {
            assert!(phases.contains(&want), "phase {want} gayab: {phases:?}");
        }
        // Kram: assemble pehle, still aakhir mein.
        assert_eq!(phases.first(), Some(&"assemble"));
        assert_eq!(phases.last(), Some(&"still"));
        let nonspace = |f: &Value| {
            f["frame"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|r| r.as_str().unwrap().chars())
                .filter(|c| *c != ' ')
                .count()
        };
        let first = nonspace(&frames[0]);
        let last = nonspace(frames.last().unwrap());
        assert!(
            first * 4 < last,
            "pehla frame tukde hi ho: first={first} last={last}"
        );
        // Ignition: overshoot aankhein (@@@) sirf ignite phase mein.
        let eye_text = |f: &Value| f["frame"][EYE_ROW].as_str().unwrap().to_string();
        assert!(frames
            .iter()
            .filter(|f| f["phase"] == "ignite")
            .any(|f| eye_text(f).contains("@@@")));
        assert!(frames
            .iter()
            .filter(|f| f["phase"] == "assemble" || f["phase"] == "scan")
            .all(|f| !eye_text(f).contains("@@")));
        // Scan sweep ka row scan phase mein mile.
        assert!(frames
            .iter()
            .filter(|f| f["phase"] == "scan")
            .all(|f| f["scanRow"].is_number()));
        // Stillness: aakhri frames bilkul ek jaise, idle template.
        let idle = render_frame(State::Idle, Viseme::Rest, 1000);
        for f in frames.iter().filter(|f| f["phase"] == "still") {
            let frame: Vec<String> = f["frame"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r.as_str().unwrap().to_string())
                .collect();
            assert_eq!(frame, idle);
        }
        // Deterministic.
        assert_eq!(frames, boot_frames(12));
    }

    #[test]
    fn boot_glitch_is_localized_outside_face() {
        // Glitch sirf hood kinaare par; chehra/munh kabhi distort nahi.
        let frames = boot_frames(30);
        let idle = render_frame(State::Idle, Viseme::Rest, 1000);
        let glitch = frames
            .iter()
            .find(|f| f["phase"] == "settle" && f["glitch"] == true)
            .expect("settle mein glitch frame ho");
        let frame: Vec<String> = glitch["frame"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r.as_str().unwrap().to_string())
            .collect();
        assert_ne!(frame, idle);
        for row in 11..=31usize {
            assert_eq!(
                &frame[row][33..68],
                &idle[row][33..68],
                "glitch chehre mein ghusa row {row}"
            );
        }
    }

    #[test]
    fn scan_colorize_brightens_band_and_strips_clean() {
        let frame = render_frame(State::Idle, Viseme::Rest, 1000);
        let plain = colorize(&frame, Color::Red);
        let scanned = colorize_with_scan(&frame, Color::Red, Some(17));
        assert_eq!(avatar_strip_ansi(&scanned), frame.join("\n"));
        assert!(
            scanned.matches("\x1b[1;91m").count() > plain.matches("\x1b[1;91m").count(),
            "scan band bright ho"
        );
    }

    // AVATAR-06: eye presets Film/Wrath/Arena, mood calm/alert/angry/smirk,
    // aggression + blue accent binary mein. Default bilkul purana.
    #[test]
    fn raone_v7_eye_presets_and_moods() {
        assert_eq!(EyePreset::Film.params(), (1.0, 0.0, 1.0, 1.0));
        assert_eq!(EyePreset::Wrath.params(), (1.55, 0.035, 1.18, 1.025));
        assert_eq!(EyePreset::Arena.params(), (2.55, -0.128, 1.045, 0.97));
        let film = render_frame_styled(State::Idle, Viseme::Rest, 1000, AvatarStyle::default());
        let wrath = render_frame_styled(
            State::Idle,
            Viseme::Rest,
            1000,
            AvatarStyle {
                eyes: EyePreset::Wrath,
                mood: Mood::Angry,
                aggression: true,
            },
        );
        let arena = render_frame_styled(
            State::Idle,
            Viseme::Rest,
            1000,
            AvatarStyle {
                eyes: EyePreset::Arena,
                mood: Mood::Alert,
                aggression: false,
            },
        );
        assert!(film[EYE_ROW].contains("@@;"));
        assert!(wrath[EYE_ROW].contains("/@@"), "wrath inward slope");
        assert!(arena[EYE_ROW].contains("@@@"), "arena aperture zyada");
        assert_ne!(film, wrath);
        assert_ne!(film, arena);
        // Aggression aura: rows 15-19 dono taraf ':' columns.
        for row in 15..=19usize {
            assert_eq!(&wrath[row][30..32], "::", "aura left row {row}");
            assert_eq!(&wrath[row][70..72], "::", "aura right row {row}");
        }
        // Smirk asymmetric hai, calm se alag.
        let smirk = render_frame_styled(
            State::Idle,
            Viseme::Rest,
            1000,
            AvatarStyle {
                mood: Mood::Smirk,
                ..AvatarStyle::default()
            },
        );
        assert_ne!(smirk, film);
    }

    #[test]
    fn raone_v7_lip_pose_table_and_coarticulation() {
        assert_eq!(lip_pose("seal"), Some([0.0, 0.0, 0.0, 1.0]));
        assert_eq!(lip_pose("oo"), Some([0.38, 1.0, 0.0, 0.0]));
        assert_eq!(lip_pose("anjaan"), None);
        assert_eq!(lip_pose_viseme("seal"), Some(Viseme::Closed));
        assert_eq!(lip_pose_viseme("oh"), Some(Viseme::Round));
        assert_eq!(lip_pose_viseme("sh"), Some(Viseme::Back));
        // Kernel 1,2,4,2,1 / 10, seal>=.5 par munh band.
        let seal = lip_pose("seal").unwrap();
        let open = lip_pose("open").unwrap();
        let mixed = coarticulate([open, open, seal, seal, seal]);
        assert!(mixed[3] >= 0.5, "seal weight {mixed:?}");
        assert_eq!(classify_lip_pose(mixed), Viseme::Closed);
        assert_eq!(classify_lip_pose(open), Viseme::Open);
        assert_eq!(classify_lip_pose(lip_pose("wide").unwrap()), Viseme::Wide);
    }

    #[test]
    fn avatar_no_blue_accent_and_no_black_shadow_outside_face() {
        // AVATAR-07: Blue accent option hi nahi bachega; user ka --color blue
        // alag hai, woh rahega.
        for args in [
            vec!["--accent".to_string(), "blue".to_string()],
            vec!["--accent".to_string(), "none".to_string()],
        ] {
            assert!(parse_opts(&args).is_err(), "--accent ab nahi: {args:?}");
        }
        let frame = render_frame_styled(
            State::Speaking,
            Viseme::Open,
            1000,
            AvatarStyle {
                eyes: EyePreset::Wrath,
                mood: Mood::Angry,
                aggression: true,
                ..AvatarStyle::default()
            },
        );
        let joined = frame.join("\n");
        assert!(!joined.contains("[##]"), "blue core glyph gaya");
        assert!(!joined.contains("[==]"), "blue HUD glyph gaya");
        for row in 20..=23usize {
            assert_ne!(frame[row].as_bytes()[27], b'|', "circuit left row {row}");
            assert_ne!(frame[row].as_bytes()[72], b'|', "circuit right row {row}");
        }
        // Laal rang mein neela ANSI (94) kahin nahi.
        assert!(!colorize(&frame, Color::Red).contains("\x1b[1;94m"));
        // User ka chuna neela rang ab bhi chalega.
        assert!(colorize(&frame, Color::Blue).contains("\x1b[34m"));

        // AVATAR-09: aankhon ke upar dono green triangle wali jagah ka laal
        // hoodie se match karega (Normal tier), alag dim patch nahi. Triangle
        // upar chauda, neeche patla: row 11 par cols 33-43 / 57-67, row 16
        // par sirf cols 33-35 / 65-67. Beech ka chehra dim hi rahega.
        for (row, col) in [
            (11usize, 33usize),
            (11, 38),
            (11, 43),
            (11, 57),
            (11, 62),
            (11, 67),
            (12, 36),
            (12, 41),
            (12, 59),
            (12, 64),
            (14, 38),
            (14, 62),
            (16, 35),
            (16, 65),
        ] {
            assert_eq!(
                avatar_tier(row, col, '9'),
                Tier::Normal,
                "triangle hoodie rang row={row} col={col}"
            );
        }
        // AVATAR-08: Triangle ke bahar dim shading pehle wala bada rectangle
        // (rows 11-31, cols 33-67) hi hai: beech ka maattha aur neeche ka
        // chehra dim rahega.
        for (row, col, ch) in [
            (11usize, 50usize, ':'),
            (12, 50, ':'),
            (14, 40, ';'),
            (14, 60, ';'),
            (16, 50, '8'),
            (31, 38, ';'),
            (20, 50, '8'),
            (25, 50, '8'),
        ] {
            assert_eq!(
                avatar_tier(row, col, ch),
                Tier::Dim,
                "pehle wala dim rectangle row={row} col={col}"
            );
        }
        assert_eq!(avatar_tier(10, 50, '8'), Tier::Normal);
        assert_eq!(avatar_tier(20, 32, '8'), Tier::Normal);

        // Sirf dono upar wale corner (rows 10-16, chehre ke
        // dono taraf ke khaali hisse) bhare honge; uske neeche
        // template ke khaali hisse pehle jaise hi rahenge.
        let idle = render_frame(State::Idle, Viseme::Rest, 1000);
        for (row, col) in [
            (10usize, 46usize),
            (10, 54),
            (12, 41),
            (12, 58),
            (13, 39),
            (13, 60),
            (14, 37),
            (14, 61),
            (15, 35),
            (15, 63),
            (16, 33),
            (16, 64),
        ] {
            assert_ne!(
                idle[row].as_bytes()[col],
                b' ',
                "corner dark gap row {row} col {col}"
            );
        }
        for (row, col) in [(18usize, 31usize), (20, 30), (22, 35), (24, 28)] {
            assert_eq!(
                idle[row].as_bytes()[col],
                b' ',
                "neeche pehle jaisa khaali row {row} col {col}"
            );
        }
    }

    #[test]
    fn hud_interface_side_log_frame_and_status() {
        // AVATAR-10: Laal HUD frame, sab terminal ASCII. AVATAR-11: side
        // panel mein sirf asal work line/status/word/ naapa samay;
        // sajawati/fake line bilkul nahi.
        let frame = render_frame(State::Speaking, Viseme::Open, 1000);
        let work = vec![
            "site: example.com".to_string(),
            "found 12 controls".to_string(),
            "blocked: payment".to_string(),
        ];
        let facts = vec!["eyes wrath".to_string()];
        let hud = hud_wrap_info(
            &frame,
            &HudInfo {
                status: "SPEAKING",
                word: "Namaste",
                subtitle: "",
                elapsed_ms: Some(1200),
                work: &work,
                facts: &facts,
            },
        );
        assert_eq!(hud.len(), FRAME_H + 4);
        assert!(hud.iter().all(|r| r.is_ascii() && r.len() == 144));
        let joined = hud.join("\n");
        for needle in [
            "SPEAKING",
            "Namaste",
            "site: example.com",
            "found 12 controls",
            "blocked: payment",
            "eyes wrath",
            "1.2s",
        ] {
            assert!(joined.contains(needle), "HUD mein asal {needle}");
        }
        // Fake/sajawati linein gayi — inmein se kuch screen
        // par nahi aayega, kyunki ye naapa/asal nahi tha.
        for fake in [
            "SYS ONLINE",
            "STATISTICS LOG",
            "PROGRAM ACTIVE",
            "capturing...",
            "secret.vault",
            "budget.guard",
            "egress.gate",
            "worker.pool",
            "memory.ledger",
            "state.diff",
            "eye.track",
            "signal ::",
            "cpu ::",
            "io.sync",
            "voice.local",
            "lip.sync",
            "hood.mesh",
            "sys.core",
        ] {
            assert!(!joined.contains(fake), "fake line HUD mein nahi: {fake}");
        }
        // Avatar beech mein byte-by-byte waisa hi (col 22 se).
        for (row, line) in frame.iter().enumerate() {
            assert_eq!(&hud[row + 2][22..122], line.as_str(), "row {row}");
        }
        // Wahi asal jaankari dobara = wahi frame. Scroll/
        // random badlaav nahi, dhyaan nahi kheenchta.
        let again = hud_wrap_info(
            &frame,
            &HudInfo {
                status: "SPEAKING",
                word: "Namaste",
                subtitle: "",
                elapsed_ms: Some(1200),
                work: &work,
                facts: &facts,
            },
        );
        assert_eq!(hud, again);
        // Rang: laal hi, neela ANSI kahin nahi; triangle
        // hoodie rang aur maattha dim HUD mein bhi waisa hi.
        let colored = colorize_styled(&hud, Color::Red, None);
        assert!(!colored.contains("\x1b[1;94m") && !colored.contains("\x1b[34m"));
        assert!(colored.contains("\x1b[31m") && colored.contains("\x1b[2;31m"));
        // --hud + asal work line flag parse hote hain.
        let opts = parse_opts(&[
            "--hud".to_string(),
            "--hud-line".to_string(),
            "site: example.com".to_string(),
            "--hud-line".to_string(),
            "found 12 controls".to_string(),
        ])
        .unwrap();
        assert!(opts.hud);
        assert_eq!(opts.hud_lines, work[..2]);
    }

    #[test]
    fn hud_quiet_when_no_real_work_and_long_line_wraps() {
        // Kuch asal na ho toh side panel shaant/khaali —
        // bakwaas se nahi bharta.
        let frame = render_frame(State::Idle, Viseme::Rest, 1000);
        let hud = hud_wrap_info(
            &frame,
            &HudInfo {
                status: "READY",
                word: "",
                subtitle: "",
                elapsed_ms: None,
                work: &[],
                facts: &[],
            },
        );
        assert!(hud[1].contains("READY"));
        for row in &hud[2..45] {
            assert_eq!(row[1..21].trim(), "", "baayein panel shaant: {row}");
            assert_eq!(row[123..143].trim(), "", "daahina panel shaant: {row}");
        }
        assert_eq!(hud[45][1..21].trim(), "");
        assert_eq!(hud[45][123..143].trim(), "");

        // Lambi asal line kat-ti nahi, panel mein lapet-ti
        // hai; terminal-control ghus nahi sakta.
        let work = vec!["opened example.com checkout page".to_string()];
        let hud = hud_wrap_info(
            &frame,
            &HudInfo {
                status: "THINKING",
                word: "",
                subtitle: "",
                elapsed_ms: None,
                work: &work,
                facts: &[],
            },
        );
        let joined = hud.join("\n");
        assert!(joined.contains("opened example.com"));
        assert!(joined.contains("checkout page"));
        let hostile = vec![format!("\x1b[2Jsite: x{}", "y".repeat(200))];
        let hud = hud_wrap_info(
            &frame,
            &HudInfo {
                status: "THINKING",
                word: "",
                subtitle: "",
                elapsed_ms: None,
                work: &hostile,
                facts: &[],
            },
        );
        assert!(hud.iter().all(|r| r.is_ascii() && r.len() == 144));
        assert!(!hud.join("\n").contains('\x1b'));
    }

    #[test]
    fn subtitle_shows_spoken_sentence_at_hud_bottom() {
        // AVATAR-23: v22 HUD video mein neeche boli line gayab thi. Subtitle
        // asal bola vaakya hai, shabdon ke saath badalta hai, random kuch
        // nahi; khaali ho toh purana > word waisa hi.
        let frame = render_frame(State::Speaking, Viseme::Open, 1000);
        let hud = hud_wrap_info(
            &frame,
            &HudInfo {
                status: "SPEAKING",
                word: "taiyaar",
                subtitle: "System taiyaar hai.",
                elapsed_ms: Some(1200),
                work: &[],
                facts: &[],
            },
        );
        assert_eq!(hud.len(), FRAME_H + 4);
        assert!(hud.iter().all(|r| r.is_ascii() && r.len() == 144));
        assert!(
            hud[45][22..122].contains("System taiyaar hai."),
            "neeche subtitle: {}",
            hud[45]
        );
        // Subtitle beech mein hai, side panel shaant waisa hi.
        assert_eq!(hud[45][1..21].trim(), "");
        assert_eq!(hud[45][123..143].trim(), "");
        // Khaali subtitle par purana > word fallback.
        let hud = hud_wrap_info(
            &frame,
            &HudInfo {
                status: "SPEAKING",
                word: "Namaste",
                subtitle: "",
                elapsed_ms: None,
                work: &[],
                facts: &[],
            },
        );
        assert!(hud[45][22..122].contains("> Namaste"), "{}", hud[45]);

        // Speak frame mein subtitle wahi vaakya hai jo us
        // pal bola ja raha hai; vaakya badle toh subtitle
        // bhi usi ke saath badle, teesra kuch kabhi nahi.
        let frames = speak_frames("Nexus online hai. System taiyaar hai.", 24, None);
        let subs: Vec<&str> = frames
            .iter()
            .map(|f| f["subtitle"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(subs.first(), Some(&"Nexus online hai."));
        assert_eq!(subs.last(), Some(&"System taiyaar hai."));
        assert!(
            subs.iter()
                .all(|s| *s == "Nexus online hai." || *s == "System taiyaar hai."),
            "subtitle sirf asal vaakya: {subs:?}"
        );
        let sys = frames
            .iter()
            .find(|f| f["word"].as_str() == Some("system"))
            .expect("system shabd wala frame");
        assert_eq!(sys["subtitle"].as_str(), Some("System taiyaar hai."));
    }

    #[test]
    fn final_v21_design_clean_hud_keeps_real_work_and_subtitle() {
        // AVATAR-24 FINAL: Final look v21 jaisa saaf: avatar beech mein, upar
        // chhota header, neeche subtitle. v22 ki asal work line aur v23 ka
        // subtitle rahenge, lekin panel border/bheed nahi: side mein sirf
        // taaza 12 asal linein, baaki shaant.
        let frame = render_frame(State::Speaking, Viseme::Open, 1000);
        let work: Vec<String> = (0..30).map(|i| format!("op{i} ok")).collect();
        let hud = hud_wrap_info(
            &frame,
            &HudInfo {
                status: "SPEAKING",
                word: "taiyaar",
                subtitle: "System taiyaar hai.",
                elapsed_ms: Some(1800),
                work: &work,
                facts: &["ops 5".to_string()],
            },
        );
        assert_eq!(hud.len(), FRAME_H + 4);
        assert!(hud.iter().all(|r| r.is_ascii() && r.len() == 144));
        assert!(hud[1].contains("NEXUS  |  MACHINE VOICE"), "{}", hud[1]);
        assert!(hud[1].contains("SPEAKING"), "{}", hud[1]);
        assert!(hud[1].contains("t 1.8s"), "{}", hud[1]);
        // Avatar beech mein byte-by-byte waisa hi.
        for (row, line) in frame.iter().enumerate() {
            assert_eq!(&hud[row + 2][22..122], line.as_str(), "row {row}");
        }
        // Panel ki khadi lakeerein gayi — bheed nahi.
        for row in &hud[2..45] {
            assert_eq!(row.as_bytes()[21], b' ', "baayein panel border: {row}");
            assert_eq!(row.as_bytes()[122], b' ', "daahina panel border: {row}");
        }
        let joined = hud.join("\n");
        // Sirf taaza 12 asal linein; purani screen se gayi.
        assert!(joined.contains("op29 ok") && joined.contains("op18 ok"));
        assert!(!joined.contains("op17 ok") && !joined.contains("op0 ok"));
        assert!(!joined.contains("WORK"), "panel heading bheed hai");
        // Work ke neeche baayein hissa shaant, daahina bhi
        // shaant (ops sirf header ke paas asal fact hai).
        for row in &hud[2 + 12..45] {
            assert_eq!(row[1..21].trim(), "", "work ke neeche shaant: {row}");
        }
        assert!(joined.contains("ops 5"));
        // Subtitle neeche beech mein waisa hi.
        assert!(
            hud[45][22..122].contains("System taiyaar hai."),
            "{}",
            hud[45]
        );
        assert_eq!(hud[45][1..21].trim(), "");
        assert_eq!(hud[45][123..143].trim(), "");
    }

    #[test]
    fn wav_speech_onset_eye_accent_once() {
        // Bolna shuru hote hi aankhon ka ek chhota accent (@@@),
        // phir narrow slits — har syllable par flash nahi.
        let mut samples = vec![0i16; 12000];
        for i in 0..36000 {
            samples.push(if i % 100 < 50 { 20000 } else { -20000 });
        }
        let frames = wav_frames(&make_wav(&samples, 24000), 12).unwrap();
        let accents = frames
            .iter()
            .filter(|f| f["frame"][EYE_ROW].as_str().unwrap().contains("@@@"))
            .count();
        assert_eq!(accents, 1, "onset accent ek hi baar");
    }

    // AVATAR-14: Research: asal honth pose se pose jhatke se nahi jaate —
    // coarticulation (Cohen-Massaro dominance), agle sound ki taiyaari pehle,
    // p/b/m par seal, o/u gol, i/e chauda, a bada khula, thahraav par dheere
    // band. Neeche ke test wahi pakadte hain: beech ki position,
    // anticipation, gradual release.
    fn lip_field(f: &Value, key: &str) -> f64 {
        f["lip"][key].as_f64().unwrap_or(f64::NAN)
    }

    fn mouth_cells(f: &Value) -> String {
        let frame = f["frame"].as_array().unwrap();
        (MOUTH_ROW..MOUTH_ROW + MOUTH_H)
            .map(|r| frame[r].as_str().unwrap()[MOUTH_COL..MOUTH_COL + MOUTH_W].to_string())
            .collect::<Vec<_>>()
            .join("/")
    }

    #[test]
    fn human_lip_movement_interpolates_and_anticipates() {
        // "mama": seal -> khula -> seal -> khula. Beech ki
        // position aani chahiye, sirf band/poora khula nahi.
        let frames = speak_frames("mama", 24, None);
        let apertures: Vec<f64> = frames.iter().map(|f| lip_field(f, "aperture")).collect();
        assert!(
            apertures.iter().all(|a| a.is_finite()),
            "har frame mein lip params hon: {apertures:?}"
        );
        let intermediate = apertures.iter().filter(|a| **a > 0.15 && **a < 0.8).count();
        assert!(
            intermediate >= 4,
            "beech ki position kam hai: {intermediate} {apertures:?}"
        );
        let shapes: std::collections::HashSet<String> = frames.iter().map(mouth_cells).collect();
        assert!(shapes.len() >= 6, "distinct mouth shapes: {}", shapes.len());
        // p/b/m seal sach mein lage.
        let seals: Vec<f64> = frames.iter().map(|f| lip_field(f, "seal")).collect();
        assert!(
            seals.iter().any(|s| *s > 0.8),
            "m par seal nahi laga: {seals:?}"
        );
        // Anticipation: doosre m ki awaaz se pehle seal
        // uthna shuru ho (honth taiyaari pehle karte hain).
        let tl = text_to_visemes("ama");
        let m_start = tl[1].start_ms as f64;
        let early = frames
            .iter()
            .filter(|f| {
                let t = f["tMs"].as_f64().unwrap();
                t >= m_start - 90.0 && t < m_start - 20.0
            })
            .map(|f| lip_field(f, "seal"))
            .fold(0.0f64, f64::max);
        assert!(early > 0.25, "seal anticipation nahi: {early}");
        // Gol vs chauda: "oo" round zyada, "ee" spread zyada.
        let oo = speak_frames("oo", 24, None);
        let ee = speak_frames("ee", 24, None);
        let max_of =
            |fs: &[Value], k: &str| fs.iter().map(|f| lip_field(f, k)).fold(0.0f64, f64::max);
        assert!(max_of(&oo, "round") > 0.6, "oo gol nahi");
        assert!(max_of(&ee, "spread") > 0.6, "ee chauda nahi");
        assert!(max_of(&oo, "spread") < max_of(&ee, "spread"));
    }

    #[test]
    fn wav_pause_closes_gradually_never_held_open() {
        // 0.6s tez awaaz, phir 0.8s khamoshi. Thahraav par
        // honth dheere band hon — khula khada na rahe, aur
        // ek frame mein jhatke se band bhi na ho.
        let mut samples = Vec::new();
        for i in 0..14400 {
            samples.push(if i % 100 < 50 { 22000 } else { -22000 });
        }
        samples.extend(vec![0i16; 19200]);
        let frames = wav_frames(&make_wav(&samples, 24000), 24).unwrap();
        let apertures: Vec<f64> = frames.iter().map(|f| lip_field(f, "aperture")).collect();
        assert!(apertures.iter().all(|a| a.is_finite()));
        let peak = apertures.iter().cloned().fold(0.0f64, f64::max);
        assert!(peak > 0.7, "tez awaaz par munh khule: peak={peak}");
        // Khamoshi ke 350ms baad munh band ke paas ho.
        let late: Vec<f64> = frames
            .iter()
            .filter(|f| f["tMs"].as_u64().unwrap() >= 950)
            .map(|f| lip_field(f, "aperture"))
            .collect();
        assert!(
            late.iter().all(|a| *a < 0.15),
            "thahraav par munh khula khada hai: {late:?}"
        );
        // Band hona gradual: khamoshi shuru hone ke baad
        // beech ki value mile, seedha peak->0 jump nahi.
        let decay: Vec<f64> = frames
            .iter()
            .filter(|f| {
                let t = f["tMs"].as_u64().unwrap();
                (600..950).contains(&t)
            })
            .map(|f| lip_field(f, "aperture"))
            .collect();
        assert!(
            decay.iter().any(|a| *a > 0.15 && *a < 0.65),
            "gradual band nahi hua: {decay:?}"
        );
        let max_drop = apertures
            .windows(2)
            .map(|w| w[0] - w[1])
            .fold(0.0f64, f64::max);
        assert!(max_drop < 0.45, "ek frame mein jhatka: drop={max_drop}");
    }

    #[test]
    fn wav_closure_dip_and_stress_opens_more() {
        // Tez - chhoti khamoshi (stop closure) - tez: beech
        // mein munh band ke paas jaye, khula khada na rahe.
        let mut samples = Vec::new();
        for i in 0..9600 {
            samples.push(if i % 100 < 50 { 22000 } else { -22000 });
        }
        samples.extend(vec![0i16; 1920]); // 80ms closure
        for i in 0..9600 {
            samples.push(if i % 100 < 50 { 22000 } else { -22000 });
        }
        let frames = wav_frames(&make_wav(&samples, 24000), 24).unwrap();
        let gap_min = frames
            .iter()
            .filter(|f| {
                let t = f["tMs"].as_u64().unwrap();
                (400..480).contains(&t)
            })
            .map(|f| lip_field(f, "aperture"))
            .fold(1.0f64, f64::min);
        assert!(gap_min < 0.35, "closure par munh band nahi hua: {gap_min}");
        // Zor wali awaaz halki se zyada khole.
        let quiet: Vec<i16> = (0..24000)
            .map(|i| if i % 100 < 50 { 5000 } else { -5000 })
            .collect();
        let mut mixed = quiet.clone();
        mixed.extend((0..24000).map(|i| if i % 100 < 50 { 26000 } else { -26000 }));
        let frames = wav_frames(&make_wav(&mixed, 24000), 24).unwrap();
        let mean = |lo: u64, hi: u64| {
            let v: Vec<f64> = frames
                .iter()
                .filter(|f| {
                    let t = f["tMs"].as_u64().unwrap();
                    t >= lo && t < hi
                })
                .map(|f| lip_field(f, "aperture"))
                .collect();
            v.iter().sum::<f64>() / v.len().max(1) as f64
        };
        assert!(
            mean(1100, 1900) > mean(200, 900) + 0.15,
            "zor par zyada khule: loud={} quiet={}",
            mean(1100, 1900),
            mean(200, 900)
        );
    }

    #[test]
    fn lips_are_lip_shaped_not_geometric() {
        // AVATAR-15: Research: kone (commissure) lagbhag bandhe rehte hain,
        // upar wala honth kam aur neeche wala honth/ jabda zyada hilta hai,
        // upar cupid-bow ka halka jhukaav, neeche bhara honth, aam bolne mein
        // munh halka khula, bada khulna sirf zor par. Aakriti honth ki lakeer
        // hai, ghira hua dabba nahi.
        let shape = |aperture: f64, spread: f64, round: f64| {
            mouth_shape_params(LipParams {
                aperture,
                spread,
                round,
                seal: 0.0,
            })
        };
        let text = |s: &[[u8; MOUTH_W]; MOUTH_H]| {
            s.iter()
                .map(|r| {
                    r.iter()
                        .map(|b| if *b == 0 { '.' } else { *b as char })
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("/")
        };
        // Koi khada kinara / gol ghiraav nahi, kisi bhi pose mein.
        for (ap, sp, rd) in [
            (0.22, 0.25, 0.1),
            (0.5, 0.25, 0.0),
            (0.8, 0.3, 0.0),
            (1.0, 0.35, 0.0),
            (0.42, 1.0, 0.0),
            (0.85, 0.0, 1.0),
        ] {
            let t = text(&shape(ap, sp, rd));
            assert!(
                !t.contains('|') && !t.contains('(') && !t.contains(')'),
                "jyamitiya kinara ap={ap}: {t}"
            );
        }
        // Kone aperture se nahi phailte: halka aur poora
        // khula, kone wahi column par (spread/round hi
        // chaudaai badle, khulna nahi).
        let corner_cols = |s: &[[u8; MOUTH_W]; MOUTH_H]| {
            let row = &s[2];
            (
                row.iter().position(|b| *b == b','),
                row.iter().rposition(|b| *b == b','),
            )
        };
        assert_eq!(
            corner_cols(&shape(0.15, 0.1, 0.0)),
            corner_cols(&shape(0.65, 0.1, 0.0)),
            "kone khulne par phail gaye"
        );
        // Aam bolna halka khula: beech aperture par kaala
        // dabba nahi, munh slit jaisa.
        let mid = shape(0.5, 0.25, 0.0);
        let mid_spaces = mid.iter().flatten().filter(|b| **b == b' ').count();
        assert!(
            mid_spaces <= 8,
            "mid cavity dabba hai: {} {}",
            mid_spaces,
            text(&mid)
        );
        // Poora khulne par bhi andar andheri texture hai,
        // saaf kaala rectangle/oval nahi; aur neeche wala
        // honth upar wale se zyada hila hai (jabda).
        let full = shape(1.0, 0.35, 0.0);
        let full_spaces = full.iter().flatten().filter(|b| **b == b' ').count();
        assert!(
            full_spaces <= 14,
            "full cavity dabba hai: {} {}",
            full_spaces,
            text(&full)
        );
        let centre = MOUTH_W / 2;
        let upper_row = full
            .iter()
            .position(|r| matches!(r[centre], b'~' | b'v' | b'-'))
            .unwrap();
        let lower_row = full.iter().rposition(|r| r[centre] == b'_').unwrap();
        assert!(
            lower_row - 2 > 2 - upper_row,
            "jabda upar honth se zyada hile: upper={upper_row} lower={lower_row} {}",
            text(&full)
        );
        // Cupid-bow: band seam beech mein halka jhuka (v),
        // seedhi lakeer nahi.
        let closed = mouth_shape_params(LipParams {
            aperture: 0.0,
            spread: 0.1,
            round: 0.0,
            seal: 1.0,
        });
        assert_eq!(closed[2][centre], b'v', "cupid dip: {}", text(&closed));
        // Static viseme bhi wahi honth-aakar, dabba nahi.
        for v in [Viseme::Open, Viseme::Wide, Viseme::Round] {
            let t = text(&v.mouth_shape());
            assert!(
                !t.contains('|') && !t.contains('(') && !t.contains(')'),
                "{v:?} jyamitiya hai: {t}"
            );
        }
    }

    #[test]
    fn lips_subtle_texture_below_lips_preserved() {
        // AVATAR-16: Matlab honth ki lakeer chehre ki texture mein ghuli lage
        // (seedhi chipki lakeer nahi), honth ke neeche ki texture bolte samay
        // bachi rahe, aur aam bolne mein khulna halka ho.
        let shape = |aperture: f64| {
            mouth_shape_params(LipParams {
                aperture,
                spread: 0.25,
                round: 0.0,
                seal: 0.0,
            })
        };
        let text = |s: &[[u8; MOUTH_W]; MOUTH_H]| {
            s.iter()
                .map(|r| {
                    r.iter()
                        .map(|b| if *b == 0 { '.' } else { *b as char })
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("/")
        };
        // Neeche ki texture gayab nahi: munh ke andar/neeche
        // ke zyadatar cell 0 hain (template texture bachi),
        // khaali space se mitaya nahi gaya.
        for ap in [0.5, 0.8, 1.0] {
            let s = shape(ap);
            let spaces = s.iter().flatten().filter(|b| **b == b' ').count();
            assert!(
                spaces <= 4,
                "ap={ap} texture space se gayab: {spaces} {}",
                text(&s)
            );
            // Sabse neeche wali row (honth ke neeche) par
            // seedhi '_' lakeer nahi, texture bachi hai.
            let below_bars = s[MOUTH_H - 1].iter().filter(|b| **b == b'_').count();
            assert!(
                below_bars <= 2,
                "ap={ap} honth ke neeche seedhi lakeer: {below_bars} {}",
                text(&s)
            );
        }
        // Neeche wala honth seedhi '_' patti nahi: beech
        // mein bhara, kandhon par halka glyph, kone naram.
        let full = shape(1.0);
        let bars = full.iter().flatten().filter(|b| **b == b'_').count();
        assert!(
            bars <= 6,
            "neeche honth seedhi patti hai: {bars} {}",
            text(&full)
        );
        // Subtle movement: aam bolna (aperture 0.6) par
        // munh ki unchaai band seam se kul 2 row ke andar
        // rahe; poora khulna sirf zor (1.0) par.
        let centre = MOUTH_W / 2;
        let rows_used = |s: &[[u8; MOUTH_W]; MOUTH_H]| {
            let used: Vec<usize> = (0..MOUTH_H)
                .filter(|&y| matches!(s[y][centre], b'~' | b'v' | b'-' | b'_'))
                .collect();
            (*used.first().unwrap(), *used.last().unwrap())
        };
        let (top, bottom) = rows_used(&shape(0.6));
        assert!(
            bottom - top <= 2,
            "aam bolne mein munh zyada khulta hai: top={top} bottom={bottom} {}",
            text(&shape(0.6))
        );
        // Animator bhi naram: ek frame (42ms) mein khulna
        // aadhe se kam rahe, jhatka nahi.
        let mut anim = LipAnimator::new();
        let p = anim.step(
            LipParams {
                aperture: 1.0,
                spread: 0.25,
                round: 0.0,
                seal: 0.0,
            },
            42.0,
        );
        assert!(
            p.aperture < 0.48,
            "ek frame mein munh zyada khul gaya: {}",
            p.aperture
        );
    }

    #[test]
    fn upper_and_lower_lips_move_in_sync() {
        // AVATAR-17: Gadbad: aam bolne ke aperture par neeche wala honth seam
        // se neeche row par chala jaata tha par upar wala seam par hi atka
        // rehta tha — sirf poore zor par uthta tha. Ab dono ek hi aperture
        // band mein seam se alag hote hain: halke par dono seam ke paas, aam
        // bolne par upar ek row upar aur neeche ek row neeche, saath-saath.
        // Subtle wahi: kul unchaai band seam se 2 row ke andar, dabba nahi.
        let shape = |aperture: f64, spread: f64, round: f64| {
            mouth_shape_params(LipParams {
                aperture,
                spread,
                round,
                seal: 0.0,
            })
        };
        let text = |s: &[[u8; MOUTH_W]; MOUTH_H]| {
            s.iter()
                .map(|r| {
                    r.iter()
                        .map(|b| if *b == 0 { '.' } else { *b as char })
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("/")
        };
        let centre = MOUTH_W / 2;
        // Centre par upar/neeche honth ki lakeer ki row.
        let lip_rows = |s: &[[u8; MOUTH_W]; MOUTH_H]| {
            let used: Vec<usize> = (0..MOUTH_H)
                .filter(|&y| matches!(s[y][centre], b'~' | b'v' | b'-' | b'_' | b'='))
                .collect();
            (*used.first().unwrap(), *used.last().unwrap())
        };
        // Halka khulna: dono honth seam (row 2) ke paas,
        // upar wala jhatke se pehle nahi uth jaata.
        assert_eq!(lip_rows(&shape(0.3, 0.25, 0.0)).0, 2, "halka upper");
        // Aam bolna: upar wala ek row upar, neeche wala
        // ek row neeche — dono sync mein seam se alag.
        for ap in [0.45, 0.6] {
            let s = shape(ap, 0.25, 0.0);
            assert_eq!(
                lip_rows(&s),
                (1, 3),
                "ap={ap} dono honth sync mein nahi: {}",
                text(&s)
            );
        }
        // Chauda aur gol pose par bhi upar wala hilta hai,
        // sirf bada khulne par nahi.
        assert_eq!(lip_rows(&shape(0.42, 1.0, 0.0)).0, 1, "wide upper static");
        assert_eq!(lip_rows(&shape(0.55, 0.0, 1.0)).0, 1, "round upper static");
        // Poora khulna bhi subtle seema mein: upar seam se
        // ek row, neeche bharaai samet do row, dabba nahi.
        let full = shape(1.0, 0.35, 0.0);
        assert_eq!(lip_rows(&full), (1, 4), "full {}", text(&full));
        let spaces = full.iter().flatten().filter(|b| **b == b' ').count();
        assert!(spaces <= 4, "full cavity dabba: {spaces} {}", text(&full));
        // Animator ke saath bhi sync: bolne ke target par
        // kuch frame mein dono honth ek saath alag hote
        // hain, upar wala peeche nahi rehta.
        let mut anim = LipAnimator::new();
        let target = LipParams {
            aperture: 0.65,
            spread: 0.25,
            round: 0.0,
            seal: 0.0,
        };
        let mut synced = false;
        for _ in 0..12 {
            let p = anim.step(target, 42.0);
            let s = mouth_shape_params(p);
            if lip_rows(&s) == (1, 3) {
                synced = true;
                break;
            }
        }
        assert!(synced, "animator mein dono honth sync nahi hue");
    }

    #[test]
    fn lip_edges_smooth_antialiased_not_block_cut() {
        // AVATAR-18: Gadbad naap kar: bolte frame mein patli honth lakeer (-
        // ~ _ ,) ghane number (8 9 # @) se seedha takraati thi — ausat 22.7
        // achanak kinara har frame, density jump ek cell mein ~0.45. Ab
        // kinare par coverage ke hisaab se beech wali density ke halke ank (7
        // 3 5 6) aate hain: number -> fringe -> lakeer, kadam chhote, aur
        // curve ke sub-cell hisse se fringe badalta hai taaki samay mein bhi
        // block katna na lage.
        const LIP: &[u8] = b"-~_v,'";
        const DENSE: &[u8] = b"89#@";
        const FRINGE: &[u8] = b"3576";
        let frame_at = |aperture: f64| {
            render_frame_lip(
                State::Speaking,
                LipParams {
                    aperture,
                    spread: 0.25,
                    round: 0.0,
                    seal: 0.0,
                },
                1000,
                None,
            )
        };
        let abrupt = |frame: &[String]| -> usize {
            let mut n = 0;
            for row in MOUTH_ROW..MOUTH_ROW + MOUTH_H {
                for col in MOUTH_COL..MOUTH_COL + MOUTH_W {
                    if LIP.contains(&frame[row].as_bytes()[col]) {
                        for (dr, dc) in [(0isize, 1isize), (0, -1), (1, 0), (-1, 0)] {
                            let (r, c) = (row as isize + dr, col as isize + dc);
                            if DENSE.contains(&frame[r as usize].as_bytes()[c as usize]) {
                                n += 1;
                            }
                        }
                    }
                }
            }
            n
        };
        let fringe_cells = |frame: &[String]| -> usize {
            (MOUTH_ROW..MOUTH_ROW + MOUTH_H)
                .flat_map(|row| frame[row].as_bytes()[MOUTH_COL..MOUTH_COL + MOUTH_W].iter())
                .filter(|b| FRINGE.contains(b))
                .count()
        };
        // Bolte aperture par achanak kinare asal 23 se
        // bahut kam, fringe maujood. AVATAR-19: beech mein
        // lakeer ka ghani texture se seedha takraana sharp
        // kinara hai, isliye seema 8 se 14 — fringe ab
        // sirf kandhon/konon par hai, poori patti nahi.
        for ap in [0.45, 0.65, 0.85] {
            let frame = frame_at(ap);
            assert!(
                abrupt(&frame) <= 14,
                "ap={ap} block kata kinara {} (fringe {})",
                abrupt(&frame),
                fringe_cells(&frame)
            );
            assert!(
                fringe_cells(&frame) >= 6,
                "ap={ap} fringe gayab {}",
                fringe_cells(&frame)
            );
        }
        // Sub-cell ramp: aperture dheere badhne par fringe
        // pattern kadam-dar-kadam badle, ek jhatke mein
        // number gayab/jude nahi.
        let mut patterns = std::collections::HashSet::new();
        for i in 0..=20 {
            let frame = frame_at(0.30 + i as f64 * 0.025);
            let pat: Vec<u8> = (MOUTH_ROW..MOUTH_ROW + MOUTH_H)
                .flat_map(|row| {
                    frame[row].as_bytes()[MOUTH_COL..MOUTH_COL + MOUTH_W]
                        .iter()
                        .map(|b| if FRINGE.contains(b) { *b } else { b'.' })
                        .collect::<Vec<_>>()
                })
                .collect();
            patterns.insert(pat);
        }
        assert!(
            patterns.len() >= 4,
            "fringe ramp nahi, sirf {} pattern",
            patterns.len()
        );
        // Band munh par fringe nahi: template waisa hi
        // (AVATAR-13 band outline sirf seam par).
        let closed = render_frame(State::Speaking, Viseme::Closed, 1000);
        for row in [24usize, 25, 27, 28] {
            assert_eq!(&closed[row][42..59], &TEMPLATE[row][42..59]);
        }
        // Fringe dim tier (AVATAR-19: lakeer normal pakki,
        // fringe halka ghula kinara), bright kabhi nahi —
        // bright sirf aankhein.
        let frame = frame_at(0.65);
        for row in MOUTH_ROW..MOUTH_ROW + MOUTH_H {
            for col in MOUTH_COL..MOUTH_COL + MOUTH_W {
                let ch = frame[row].as_bytes()[col] as char;
                if FRINGE.contains(&(ch as u8)) {
                    assert_eq!(avatar_tier(row, col, ch), Tier::Dim, "{row} {col} {ch}");
                }
            }
        }
    }

    #[test]
    fn lip_edges_sharp_line_dominates_fringe() {
        // AVATAR-19: Naap: bolte frame mein fringe ausat 18.9 cell, honth
        // lakeer 22.6 — kinare ke halke ank poori patti banakar lakeer jitne
        // hi chamakte the, isliye lakeer unmein ghul gayi aur kinara dhundhla
        // laga. Sharp matlab: lakeer pakki aur saaf padhi jaye, fringe sirf
        // patla ghula kinara ho — lakeer se aadha se kam, aur ek tier halka
        // (dim), taaki nazar pehle lakeer par jaye. Block kata bhi na lage:
        // achanak kinara kam hi rahe.
        const LIP: &[u8] = b"-~_v,'=";
        const DENSE: &[u8] = b"89#@";
        const FRINGE: &[u8] = b"3576";
        let frame_at = |aperture: f64| {
            render_frame_lip(
                State::Speaking,
                LipParams {
                    aperture,
                    spread: 0.25,
                    round: 0.0,
                    seal: 0.0,
                },
                1000,
                None,
            )
        };
        let count = |frame: &[String], set: &[u8]| -> usize {
            (MOUTH_ROW..MOUTH_ROW + MOUTH_H)
                .flat_map(|row| frame[row].as_bytes()[MOUTH_COL..MOUTH_COL + MOUTH_W].iter())
                .filter(|b| set.contains(b))
                .count()
        };
        for ap in [0.45, 0.65, 0.85] {
            let frame = frame_at(ap);
            let (lip, fringe) = (count(&frame, LIP), count(&frame, FRINGE));
            assert!(
                fringe * 2 < lip,
                "ap={ap} fringe {fringe} lakeer {lip} par haavi, kinara dhundhla"
            );
            assert!(
                fringe <= 10,
                "ap={ap} fringe patti {fringe} cell, patla kinara nahi"
            );
            // Lakeer pakki: dono honth ki lakeer bina toote
            // lambi chalti hai (beech ke hisse mein har
            // column par lakeer glyph).
            // Upar lakeer row25 par, neeche wali row26-27
            // ke beech kadam leti hai — dono mein har
            // column par lakeer glyph hona chahiye.
            let upper = (45..=55)
                .filter(|&col| LIP.contains(&frame[25].as_bytes()[col]))
                .count();
            let lower = (45..=55)
                .filter(|&col| {
                    LIP.contains(&frame[26].as_bytes()[col])
                        || LIP.contains(&frame[27].as_bytes()[col])
                })
                .count();
            assert!(upper >= 9, "ap={ap} upar lakeer tooti, sirf {upper}/11");
            assert!(lower >= 9, "ap={ap} neeche lakeer tooti, sirf {lower}/11");
            // Block kata bhi nahi: kandhon/konon par lakeer
            // ghane number se seedha na takraaye (wahan
            // fringe ghulata hai). Beech mein lakeer ka
            // ghani texture se seedha takraana hi sharp
            // kinara hai, woh jaan-bujh kar hai.
            let mut abrupt = 0usize;
            for row in MOUTH_ROW..MOUTH_ROW + MOUTH_H {
                for col in MOUTH_COL..MOUTH_COL + MOUTH_W {
                    if (col as isize - 50).abs() >= 4 && LIP.contains(&frame[row].as_bytes()[col]) {
                        for (dr, dc) in [(0isize, 1isize), (0, -1), (1, 0), (-1, 0)] {
                            let (r, c) = (row as isize + dr, col as isize + dc);
                            if DENSE.contains(&frame[r as usize].as_bytes()[c as usize]) {
                                abrupt += 1;
                            }
                        }
                    }
                }
            }
            assert!(abrupt <= 8, "ap={ap} block kata kinara {abrupt}");
            // Tier: lakeer normal (pakki), fringe dim
            // (ghula kinara) — chamak ka farq hi sharp hai.
            for row in MOUTH_ROW..MOUTH_ROW + MOUTH_H {
                for col in MOUTH_COL..MOUTH_COL + MOUTH_W {
                    let ch = frame[row].as_bytes()[col] as char;
                    if FRINGE.contains(&(ch as u8)) {
                        assert_eq!(avatar_tier(row, col, ch), Tier::Dim, "{row} {col} {ch}");
                    }
                    if matches!(ch, '-' | '~' | '_' | 'v') {
                        assert_eq!(avatar_tier(row, col, ch), Tier::Normal, "{row} {col} {ch}");
                    }
                }
            }
        }
    }

    #[test]
    fn lip_detailing_curve_philtrum_and_chin_shadow() {
        // AVATAR-20: Variant jaanch: cupid peaks (^) aur corner arrow (< >)
        // cartoon lage, woh nahi liye. Bareeki teen jagah: (1) neeche wala
        // honth seedhi _____ patti nahi, beech bhara ___ kandhon par ~ se
        // curve; (2) cupid-bow ke upar philtrum ki do halki lakeerein (dim
        // ':') sirf bolte samay; (3) neeche wale honth ke neeche chhaon ka
        // chhota arc (:_:) taaki bharaai dikhe, texture gayab nahi. Band munh
        // par kuch nahi badalta.
        let centre = MOUTH_W / 2;
        let shape_at = |aperture: f64| {
            mouth_shape_params(LipParams {
                aperture,
                spread: 0.25,
                round: 0.0,
                seal: 0.0,
            })
        };
        let text = |s: &[[u8; MOUTH_W]; MOUTH_H]| {
            s.iter()
                .map(|r| String::from_utf8_lossy(r).into_owned())
                .collect::<Vec<_>>()
                .join("/")
        };
        for ap in [0.65, 0.85] {
            let s = shape_at(ap);
            // Neeche wali lakeer: centre '_' wali row.
            let lower = (0..MOUTH_H)
                .rev()
                .find(|&y| s[y][centre] == b'_' && y < MOUTH_H - 1)
                .expect("lower lip row");
            let bars = s[lower].iter().filter(|b| **b == b'_').count();
            assert!(
                bars <= 3,
                "ap={ap} neeche seedhi patti {bars} '_': {}",
                text(&s)
            );
            assert_eq!(
                s[lower][centre - 2],
                b'~',
                "ap={ap} baayein kandha curve nahi: {}",
                text(&s)
            );
            assert_eq!(
                s[lower][centre + 2],
                b'~',
                "ap={ap} daahine kandha curve nahi: {}",
                text(&s)
            );
            // Philtrum: upar wali row mein cupid peaks ke
            // upar halki ':' lakeerein.
            assert_eq!(
                s[0][centre - 2],
                b':',
                "ap={ap} philtrum baayein: {}",
                text(&s)
            );
            assert_eq!(
                s[0][centre + 2],
                b':',
                "ap={ap} philtrum daahine: {}",
                text(&s)
            );
        }
        // Chin shadow arc zor par: sabse neeche wali row
        // mein centre '_' ke dono taraf ':'.
        let s = shape_at(0.85);
        assert_eq!(
            s[MOUTH_H - 1][centre],
            b'_',
            "chin arc centre: {}",
            text(&s)
        );
        assert_eq!(
            s[MOUTH_H - 1][centre - 1],
            b':',
            "chin arc baayein: {}",
            text(&s)
        );
        assert_eq!(
            s[MOUTH_H - 1][centre + 1],
            b':',
            "chin arc daahine: {}",
            text(&s)
        );
        // Band munh: philtrum/shadow kuch nahi, template
        // waisa hi (0 byte).
        let closed = shape_at(0.0);
        assert!(
            closed[0].iter().all(|b| *b == 0),
            "band munh par philtrum: {}",
            text(&closed)
        );
        assert!(
            closed[MOUTH_H - 1].iter().all(|b| *b == 0),
            "band munh par chin shadow: {}",
            text(&closed)
        );
        // Philtrum/shadow dim tier hi rahe, bright kabhi
        // nahi; honth lakeer normal pakki wahi.
        assert_eq!(
            avatar_tier(MOUTH_ROW, MOUTH_COL + centre - 2, ':'),
            Tier::Dim
        );
        assert_eq!(
            avatar_tier(MOUTH_ROW + MOUTH_H - 1, MOUTH_COL + centre - 1, ':'),
            Tier::Dim
        );
    }

    #[test]
    fn hoodie_and_face_breathe_subtly_alive_motion() {
        // AVATAR-21: Sirf honth hilte the, hoodie/chehra tasveer jaisa sthir
        // tha. Chahiye: saans jaisa halka utaar-chadhaav, hoodie kinare ki
        // halki harkat, sar ka bahut halka sway — chup (idle) mein bhi, bolte
        // samay mel mein. Zyada hilna cartoon hoga: badlaav seemit,
        // honth/aankh bilkul untouched, deterministic.
        let idle = idle_frames(9200, 24);
        assert!(idle.len() >= 200, "idle frames {}", idle.len());
        let frame_of = |f: &Value| -> Vec<String> {
            f["frame"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r.as_str().unwrap().to_string())
                .collect()
        };
        let base = render_frame(State::Idle, Viseme::Rest, 1000);
        let mut distinct = std::collections::HashSet::new();
        let mut max_changed = 0usize;
        let mut hood_changed_frames = 0usize;
        let mut shoulder_changed_frames = 0usize;
        for f in &idle {
            let frame = frame_of(f);
            assert_eq!(frame.len(), FRAME_H);
            assert!(frame.iter().all(|r| r.is_ascii() && r.len() == FRAME_W));
            distinct.insert(frame.clone());
            // Honth motion se bilkul untouched; aankh par
            // sirf blink aa sakta hai, motion nahi.
            assert!(
                frame[EYE_ROW] == base[EYE_ROW] || frame[EYE_ROW].contains("---"),
                "aankh hil gayi"
            );
            for row in MOUTH_ROW..MOUTH_ROW + MOUTH_H {
                assert_eq!(
                    &frame[row][MOUTH_COL..MOUTH_COL + MOUTH_W],
                    &base[row][MOUTH_COL..MOUTH_COL + MOUTH_W],
                    "honth hil gaya row {row}"
                );
            }
            let mut changed = 0usize;
            let mut hood = false;
            let mut shoulder = false;
            for row in 0..FRAME_H {
                if row == EYE_ROW {
                    continue;
                }
                for col in 0..FRAME_W {
                    if frame[row].as_bytes()[col] != base[row].as_bytes()[col] {
                        changed += 1;
                        if row <= 16 {
                            hood = true;
                        }
                        if row >= 34 {
                            shoulder = true;
                        }
                    }
                }
            }
            max_changed = max_changed.max(changed);
            if hood {
                hood_changed_frames += 1;
            }
            if shoulder {
                shoulder_changed_frames += 1;
            }
        }
        // Jeevant: kai alag frame, hoodie aur kandhe dono
        // hilte hain; subtle: ek frame mein seemit badlaav.
        assert!(distinct.len() >= 12, "idle distinct {}", distinct.len());
        assert!(
            hood_changed_frames > idle.len() / 3,
            "hoodie motion {hood_changed_frames}/{}",
            idle.len()
        );
        assert!(
            shoulder_changed_frames > idle.len() / 4,
            "kandha/saans motion {shoulder_changed_frames}/{}",
            idle.len()
        );
        assert!(max_changed <= 90, "motion zyada hai: {max_changed} cell");
        assert!(
            max_changed >= 8,
            "motion dikhai hi nahi dega: {max_changed}"
        );
        // Deterministic: wahi samay, wahi frame.
        assert_eq!(idle_frames(9200, 24), idle);
        // Bolte samay bhi hoodie hile, honth waisa hi rahe:
        // speak frame ka munh static lip render se mile.
        let speak = speak_frames("Namaste bhai, system taiyaar hai", 24, Some(9200));
        let speak_distinct: std::collections::HashSet<Vec<String>> =
            speak.iter().map(&frame_of).collect();
        assert!(
            speak_distinct.len() >= 20,
            "speak distinct {}",
            speak_distinct.len()
        );
        let hood_moves = speak.iter().any(|f| {
            let frame = frame_of(f);
            (0..=16).any(|row| frame[row] != base[row])
        });
        assert!(hood_moves, "bolte samay hoodie sthir hai");
    }

    #[test]
    fn work_hud_lines_come_from_real_ops_only() {
        // AVATAR-22: video jaisa side code/log, lekin har line asal kaam se.
        // Line sirf cmd/response ke asal field se bane: op, host (path/query
        // kabhi nahi), status, count, naapa samay, error code. Fill value,
        // page text, title kabhi screen par nahi.
        let nav_cmd = json!({"op":"navigate","url":"http://127.0.0.1:8123/secret-path?token=abc"});
        let nav_resp = json!({"ok":true,"op":"navigate","result":{"url":"http://127.0.0.1:8123/secret-path","status":200,"title":{"text":"Private Title","bytes":13}},"timing":{"totalMs":123.4}});
        let lines = work_lines(&nav_cmd, &nav_resp);
        let joined = lines.join("\n");
        assert!(joined.contains("navigate ok"), "{joined}");
        assert!(joined.contains("127.0.0.1:8123"), "{joined}");
        assert!(joined.contains("status 200"), "{joined}");
        assert!(joined.contains("123ms"), "{joined}");
        for leak in ["secret-path", "token", "Private Title"] {
            assert!(!joined.contains(leak), "leak {leak}: {joined}");
        }
        let disc = work_lines(
            &json!({"op":"discover"}),
            &json!({"ok":true,"op":"discover","result":{"count":7,"elements":[]},"timing":{"totalMs":45.0}}),
        )
        .join("\n");
        assert!(disc.contains("found 7 controls"), "{disc}");
        let fill = work_lines(
            &json!({"op":"fill","ref":"e3","value":"hunter2-secret"}),
            &json!({"ok":true,"op":"fill","result":{},"timing":{"totalMs":9.0}}),
        )
        .join("\n");
        assert!(fill.contains("fill ok"), "{fill}");
        assert!(!fill.contains("hunter2"), "fill value leak: {fill}");
        let blocked = work_lines(
            &json!({"op":"click","ref":"e99"}),
            &json!({"ok":false,"op":"click","error":{"code":"REF_CHANGED"},"timing":{"totalMs":3.0}}),
        )
        .join("\n");
        assert!(blocked.contains("click BLOCKED"), "{blocked}");
        assert!(blocked.contains("REF_CHANGED"), "{blocked}");
        // WorkHud: shuru mein shaant, kaam ke baad asal
        // linein frame mein, fake line kabhi nahi.
        let mut hud = WorkHud::new();
        let quiet = hud.render_plain(0);
        assert!(!quiet.contains("navigate"), "quiet frame mein kaam?");
        hud.push(&nav_cmd, &nav_resp);
        let frame = hud.render_plain(1000);
        assert!(frame.contains("navigate ok"), "{frame}");
        assert!(frame.contains("WORKING") || frame.contains("READY"));
        for fake in ["SYS ONLINE", "STATISTICS LOG", "capturing"] {
            assert!(!frame.contains(fake), "fake line {fake}");
        }
    }
}
