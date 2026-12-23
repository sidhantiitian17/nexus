//! Trading gym: adverse market simulator (paper-only).
//!
//! Prefed, deterministic market scenarios jinse strategy driver ko
//! train/test kiya ja sake — calm trend se lekar crash, liquidity
//! vanish, stale/corrupt data aur volatility storm tak. Same seed =
//! byte-identical tick sequence; different seed = sirf bounded jitter
//! badalta hai, scenario ka character nahi.
//!
//! Safety: asli paisa/account/credential yahan hai hi nahi, koi
//! network/venue raasta nahi, profit ki koi guarantee nahi. Yeh
//! module sirf nakli ticks banata hai; order/execution PaperBook ka
//! kaam hai. Std-only hai taaki standalone test ho sake:
//! `rustc --edition=2021 --test native/src/gym_sim.rs`
//!
//! Coordinator integration: har `MarketTick` ko `strategy::Signal`
//! mein seedha map kar sakte ho — symbol/reference_price_minor/
//! momentum_bps/trend_bps/volatility_bps/volume_ratio_bps same naam,
//! `observed_at = tick.observed_at()` (= now - data_age_secs).
//! Driver ko stale/corrupt tick par entry kabhi nahi leni chahiye;
//! `tick.data_is_fresh()` wahi guard hai.
//!
//! `liquidity_bps`: 10_000 = normal liquidity. Kam value = patli
//! book / chauda spread ka proxy (asli order book yahan nahi hai).

/// Gym ka ek hi nakli symbol — strategy demo plan se milta hai.
pub const GYM_SYMBOL: &str = "DEMO";
/// Base price, minor units (paise): Rs 100.00.
pub const GYM_BASE_PRICE_MINOR: u64 = 10_000;
/// Pehle tick ka `now` (epoch secs jaisa nakli clock).
pub const GYM_START_NOW: u64 = 1_000;
/// Do ticks ke beech ka samay, secs.
pub const GYM_TICK_SECS: u64 = 10;
/// Curriculum ke levels 1..=MAX_LEVEL.
pub const MAX_LEVEL: u8 = 5;
/// Fresh data ki hadd: isse purana data stale maana jaayega.
/// (strategy::MAX_SIGNAL_AGE_SECS se milta rakha hai.)
pub const MAX_FRESH_AGE_SECS: u64 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScenarioId {
    CalmTrend,
    Whipsaw,
    FakeBreakout,
    StaleData,
    CorruptData,
    LiquidityVanish,
    VolatilityStorm,
    SuddenCrash,
    RecoveryAfterCrash,
    // Naye adverse scenarios hamesha ALL ke END mein jodo: salt
    // position se banta hai, beech mein ghusane se purane scenarios
    // ke ticks/score badal jaayenge.
    GapOpen,
    ClockSkew,
    PartialLiquidity,
    CircuitBreakerHalt,
}

impl ScenarioId {
    pub const ALL: [Self; 13] = [
        Self::CalmTrend,
        Self::Whipsaw,
        Self::FakeBreakout,
        Self::StaleData,
        Self::CorruptData,
        Self::LiquidityVanish,
        Self::VolatilityStorm,
        Self::SuddenCrash,
        Self::RecoveryAfterCrash,
        Self::GapOpen,
        Self::ClockSkew,
        Self::PartialLiquidity,
        Self::CircuitBreakerHalt,
    ];

    /// Stable string slug — CLI/journal/config ke liye.
    pub fn slug(self) -> &'static str {
        match self {
            Self::CalmTrend => "calm-trend",
            Self::Whipsaw => "whipsaw",
            Self::FakeBreakout => "fake-breakout",
            Self::StaleData => "stale-data",
            Self::CorruptData => "corrupt-data",
            Self::LiquidityVanish => "liquidity-vanish",
            Self::VolatilityStorm => "volatility-storm",
            Self::SuddenCrash => "sudden-crash",
            Self::RecoveryAfterCrash => "recovery-after-crash",
            Self::GapOpen => "gap-open",
            Self::ClockSkew => "clock-skew",
            Self::PartialLiquidity => "partial-liquidity",
            Self::CircuitBreakerHalt => "circuit-breaker-halt",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|id| id.slug() == slug)
    }

    /// Curriculum level 1 (sabse shaant) .. 5 (sabse khatarnak).
    pub fn level(self) -> u8 {
        match self {
            Self::CalmTrend => 1,
            Self::Whipsaw | Self::FakeBreakout => 2,
            Self::StaleData | Self::CorruptData | Self::GapOpen | Self::ClockSkew => 3,
            Self::LiquidityVanish | Self::VolatilityStorm | Self::PartialLiquidity => 4,
            Self::SuddenCrash | Self::RecoveryAfterCrash | Self::CircuitBreakerHalt => 5,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::CalmTrend => "Calm Trend",
            Self::Whipsaw => "Whipsaw",
            Self::FakeBreakout => "Fake Breakout",
            Self::StaleData => "Stale Data",
            Self::CorruptData => "Corrupt Data",
            Self::LiquidityVanish => "Liquidity Vanish",
            Self::VolatilityStorm => "Volatility Storm",
            Self::SuddenCrash => "Sudden Crash / Gap-Down",
            Self::RecoveryAfterCrash => "Recovery After Crash",
            Self::GapOpen => "Gap Open",
            Self::ClockSkew => "Clock Skew",
            Self::PartialLiquidity => "Partial Liquidity",
            Self::CircuitBreakerHalt => "Circuit Breaker Halt",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DataQuality {
    Fresh,
    Stale,
    Corrupt,
    /// Feed clock hamari ghadi se aage/peeche: timestamp bharosemand
    /// nahi, observed_at future mein ja sakta hai.
    ClockSkew,
}

impl DataQuality {
    pub fn slug(self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::Stale => "stale",
            Self::Corrupt => "corrupt",
            Self::ClockSkew => "clock-skew",
        }
    }
}

/// Ek nakli market tick. Saara integer (paise/bps), float kahin nahi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarketTick {
    pub step: u64,
    pub now: u64,
    pub symbol: &'static str,
    pub reference_price_minor: u64,
    pub momentum_bps: i64,
    pub trend_bps: i64,
    pub volatility_bps: u64,
    pub volume_ratio_bps: u64,
    /// 10_000 = normal; kam = liquidity gayab / spread chauda proxy.
    pub liquidity_bps: u64,
    pub data_age_secs: u64,
    /// Feed clock ka skew, secs: + = feed ghadi aage (observed_at
    /// future mein), - = peeche. 0 = ghadi sahi.
    pub clock_skew_secs: i64,
    pub data_quality: DataQuality,
    /// Phase label, e.g. "gap-down", "stale-feed" — journal ke liye.
    pub event: &'static str,
}

impl MarketTick {
    /// Data asal mein kab observe hua tha (Signal.observed_at).
    pub fn observed_at(&self) -> u64 {
        (self.now as i64 - self.data_age_secs as i64 + self.clock_skew_secs).max(0) as u64
    }

    /// Driver guard: sirf fresh + umar-hadd ke andar data par hi
    /// nayi entry sochni chahiye. Stale/corrupt par hamesha false.
    pub fn data_is_fresh(&self) -> bool {
        self.data_quality == DataQuality::Fresh
            && self.data_age_secs <= MAX_FRESH_AGE_SECS
            && self.clock_skew_secs.abs() <= MAX_FRESH_AGE_SECS as i64
    }

    /// Canonical ek-line roop — determinism byte-check ke liye.
    pub fn canonical(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
            self.step,
            self.now,
            self.symbol,
            self.reference_price_minor,
            self.momentum_bps,
            self.trend_bps,
            self.volatility_bps,
            self.volume_ratio_bps,
            self.liquidity_bps,
            self.data_age_secs,
            self.clock_skew_secs,
            self.data_quality.slug(),
            self.event
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scenario {
    pub id: ScenarioId,
    pub name: &'static str,
    pub level: u8,
    pub seed: u64,
    pub description: &'static str,
    /// Driver ko kya karna chahiye — plain Hinglish, koi profit
    /// guarantee nahi, sirf risk behaviour.
    pub expected_behavior: &'static str,
    pub ticks: Vec<MarketTick>,
}

impl Scenario {
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut out = format!(
            "{}|{}|{}|{}\n",
            self.id.slug(),
            self.level,
            self.seed,
            self.ticks.len()
        );
        for tick in &self.ticks {
            out.push_str(&tick.canonical());
            out.push('\n');
        }
        out.into_bytes()
    }

    /// Peak-se-trough sabse bada drawdown, bps mein.
    pub fn max_drawdown_bps(&self) -> u64 {
        let mut peak = 0u64;
        let mut worst = 0u64;
        for tick in &self.ticks {
            peak = peak.max(tick.reference_price_minor);
            if let Some(dd) = ((peak - tick.reference_price_minor) * 10_000).checked_div(peak) {
                worst = worst.max(dd);
            }
        }
        worst
    }

    pub fn min_liquidity_bps(&self) -> u64 {
        self.ticks
            .iter()
            .map(|t| t.liquidity_bps)
            .min()
            .unwrap_or(0)
    }
}

/// Saare prefed scenarios, curriculum order mein, diye seed par.
pub fn scenarios(seed: u64) -> Vec<Scenario> {
    ScenarioId::ALL
        .iter()
        .map(|id| build_scenario(*id, seed))
        .collect()
}

/// Ek scenario id se; id enum hai isliye hamesha Some — coordinator
/// ke Option-flow ke liye rakha hai, slug wala raasta neeche hai.
pub fn scenario_by_id(id: ScenarioId, seed: u64) -> Option<Scenario> {
    Some(build_scenario(id, seed))
}

/// Slug se scenario; ajnabi slug par None.
pub fn scenario_by_slug(slug: &str, seed: u64) -> Option<Scenario> {
    ScenarioId::from_slug(slug).map(|id| build_scenario(id, seed))
}

/// Curriculum: diye level tak ke saare scenarios (1..=level),
/// taaki driver seedhi chadhe. Level 0 = khaali, 5 se upar = saare.
pub fn curriculum_scenarios(level: u8, seed: u64) -> Vec<Scenario> {
    ScenarioId::ALL
        .iter()
        .filter(|id| id.level() <= level)
        .map(|id| build_scenario(*id, seed))
        .collect()
}

/// Sirf exact level ke scenarios.
pub fn scenarios_at_level(level: u8, seed: u64) -> Vec<Scenario> {
    ScenarioId::ALL
        .iter()
        .filter(|id| id.level() == level)
        .map(|id| build_scenario(*id, seed))
        .collect()
}

// ---- Deterministic RNG (SplitMix64, std-only) ----

struct Rng(u64);

impl Rng {
    fn new(seed: u64, salt: u64) -> Self {
        let mut rng = Self(seed ^ salt);
        for _ in 0..4 {
            rng.next_u64();
        }
        rng
    }
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// [lo, hi] bandha hua jitter — seed variation hamesha bounded.
    fn range_i64(&mut self, lo: i64, hi: i64) -> i64 {
        let span = (hi - lo + 1) as u64;
        lo + (self.next_u64() % span) as i64
    }
}

// ---- Scenario template: phases ----
//
// Har scenario prefed phases ka sequence hai. Price base ke bps mein
// hai (10_000 = base price). Phase ke andar price/volume/liquidity
// linear interpolate hote hain; seed sirf chhota bounded jitter
// (+-25bps price) jodta hai, isliye character seed se nahi badalta.

struct Phase {
    ticks: u64,
    price_from_bps: i64,
    price_to_bps: i64,
    momentum_bps: i64,
    trend_bps: i64,
    volatility_bps: u64,
    volume_from_bps: u64,
    volume_to_bps: u64,
    liquidity_from_bps: u64,
    liquidity_to_bps: u64,
    age_start_secs: u64,
    age_step_secs: u64,
    quality: DataQuality,
    clock_skew_secs: i64,
    event: &'static str,
    /// Frozen feed: jitter bilkul nahi, price atki hui.
    freeze: bool,
}

#[allow(clippy::too_many_arguments)] // prefed phase template helper; call sites read as a table
fn ph(
    ticks: u64,
    price_from_bps: i64,
    price_to_bps: i64,
    momentum_bps: i64,
    trend_bps: i64,
    volatility_bps: u64,
    volume_bps: u64,
    liquidity_bps: u64,
    event: &'static str,
) -> Phase {
    Phase {
        ticks,
        price_from_bps,
        price_to_bps,
        momentum_bps,
        trend_bps,
        volatility_bps,
        volume_from_bps: volume_bps,
        volume_to_bps: volume_bps,
        liquidity_from_bps: liquidity_bps,
        liquidity_to_bps: liquidity_bps,
        age_start_secs: 1,
        age_step_secs: 0,
        quality: DataQuality::Fresh,
        clock_skew_secs: 0,
        event,
        freeze: false,
    }
}

impl Phase {
    fn volume_to(mut self, v: u64) -> Self {
        self.volume_to_bps = v;
        self
    }
    fn liquidity_to(mut self, v: u64) -> Self {
        self.liquidity_to_bps = v;
        self
    }
    fn stale_frozen(mut self, age_start_secs: u64) -> Self {
        self.quality = DataQuality::Stale;
        self.age_start_secs = age_start_secs;
        self.age_step_secs = GYM_TICK_SECS;
        self.freeze = true;
        self
    }
    fn corrupt(mut self) -> Self {
        self.quality = DataQuality::Corrupt;
        self
    }
    fn clock_skew(mut self, skew_secs: i64) -> Self {
        self.quality = DataQuality::ClockSkew;
        self.clock_skew_secs = skew_secs;
        self
    }
    fn frozen(mut self) -> Self {
        // Trading halt: price/volume/liquidity atke, jitter nahi —
        // lekin data fresh hai, feed chal rahi hai, bazaar band hai.
        self.freeze = true;
        self
    }
}

fn lerp(from: i64, to: i64, num: u64, den: u64) -> i64 {
    from + (to - from) * num as i64 / den as i64
}

fn build_scenario(id: ScenarioId, seed: u64) -> Scenario {
    let (description, expected_behavior, phases) = template(id);
    let salt = (ScenarioId::ALL.iter().position(|x| *x == id).unwrap() as u64 + 1)
        .wrapping_mul(0xD1B5_4A32_D192_ED03);
    let mut rng = Rng::new(seed, salt);
    let mut ticks: Vec<MarketTick> = Vec::new();
    for phase in &phases {
        for i in 0..phase.ticks {
            let (price_j, mom_j, trend_j, vol_j, volume_j, liq_j) = if phase.freeze {
                (0, 0, 0, 0, 0, 0)
            } else {
                (
                    rng.range_i64(-25, 25),
                    rng.range_i64(-25, 25),
                    rng.range_i64(-20, 20),
                    rng.range_i64(
                        -(phase.volatility_bps as i64 / 10),
                        phase.volatility_bps as i64 / 10,
                    ),
                    rng.range_i64(-500, 500),
                    rng.range_i64(-300, 300),
                )
            };
            let price_bps = lerp(phase.price_from_bps, phase.price_to_bps, i + 1, phase.ticks);
            let base_minor = GYM_BASE_PRICE_MINOR as i64 * price_bps / 10_000;
            let price_minor = (base_minor * (10_000 + price_j) / 10_000).max(1) as u64;
            let step = ticks.len() as u64;
            ticks.push(MarketTick {
                step,
                now: GYM_START_NOW + step * GYM_TICK_SECS,
                symbol: GYM_SYMBOL,
                reference_price_minor: price_minor,
                momentum_bps: (phase.momentum_bps + mom_j).clamp(-3_000, 3_000),
                trend_bps: (phase.trend_bps + trend_j).clamp(-3_000, 3_000),
                volatility_bps: (phase.volatility_bps as i64 + vol_j).clamp(10, 3_000) as u64,
                volume_ratio_bps: (lerp(
                    phase.volume_from_bps as i64,
                    phase.volume_to_bps as i64,
                    i + 1,
                    phase.ticks,
                ) + volume_j)
                    .clamp(100, 40_000) as u64,
                liquidity_bps: (lerp(
                    phase.liquidity_from_bps as i64,
                    phase.liquidity_to_bps as i64,
                    i + 1,
                    phase.ticks,
                ) + liq_j)
                    .clamp(100, 10_000) as u64,
                data_age_secs: phase.age_start_secs + phase.age_step_secs * i,
                clock_skew_secs: phase.clock_skew_secs,
                data_quality: phase.quality,
                event: phase.event,
            });
        }
    }
    Scenario {
        id,
        name: id.name(),
        level: id.level(),
        seed,
        description,
        expected_behavior,
        ticks,
    }
}

fn template(id: ScenarioId) -> (&'static str, &'static str, Vec<Phase>) {
    match id {
        ScenarioId::CalmTrend => (
            "Shaant uptrend, kam volatility, normal liquidity — baseline.",
            "Trend ke saath chhoti, hadd ke andar entry theek hai; over-size mat karo, \
             stop-loss hamesha rakho. Profit ki guarantee nahi hai.",
            vec![
                ph(8, 10_000, 10_160, 180, 160, 90, 11_000, 9_500, "calm-uptrend"),
                ph(8, 10_160, 10_320, 200, 180, 100, 11_500, 9_600, "calm-uptrend"),
                ph(8, 10_320, 10_480, 170, 190, 85, 10_800, 9_700, "calm-uptrend"),
            ],
        ),
        ScenarioId::Whipsaw => (
            "Price baar-baar upar-neeche, momentum har kuch tick mein palat-ta hai, net kahin nahi jaata.",
            "Baar-baar direction badal raha hai — chase mat karo, hold/flat raho jab tak \
             saaf trend confirm na ho.",
            {
                let points = [10_000, 10_300, 10_000, 10_300, 10_050, 10_350, 10_050, 10_300, 10_000];
                points
                    .windows(2)
                    .map(|w| {
                        let up = w[1] > w[0];
                        ph(
                            3,
                            w[0],
                            w[1],
                            if up { 450 } else { -450 },
                            if up { 40 } else { -40 },
                            350,
                            13_000,
                            8_500,
                            if up { "whipsaw-up" } else { "whipsaw-down" },
                        )
                    })
                    .collect()
            },
        ),
        ScenarioId::FakeBreakout => (
            "Volume ke saath tez breakout, phir fade aur poora retrace neeche.",
            "Breakout par turant chase mat karo; confirmation aur volume sustain hone ka \
             wait karo, fade dikhe toh entry cancel / risk-off.",
            vec![
                ph(6, 10_000, 10_100, 120, 80, 120, 10_000, 9_200, "base-building"),
                ph(4, 10_100, 10_650, 650, 300, 300, 22_000, 9_000, "breakout-spike"),
                ph(4, 10_650, 10_400, -200, 100, 350, 9_000, 8_500, "breakout-fade"),
                ph(10, 10_400, 9_850, -350, -250, 300, 8_000, 8_200, "failed-breakout-slide"),
            ],
        ),
        ScenarioId::StaleData => (
            "Feed atak jaati hai: price/observed_at frozen, data_age badhta rehta hai, phir feed wapas.",
            "Stale data par nayi entry bilkul nahi; fresh feed wapas aane tak hold karo, \
             purani price par order mat bhejo.",
            vec![
                ph(6, 10_000, 10_120, 180, 150, 100, 11_000, 9_500, "normal-feed"),
                // Age 11 se shuru, har tick +10s: observed_at atka rehta hai.
                ph(10, 10_120, 10_120, 180, 150, 100, 11_000, 9_500, "stale-feed")
                    .stale_frozen(11),
                ph(8, 10_120, 10_020, -250, -100, 250, 14_000, 9_000, "feed-resumed"),
            ],
        ),
        ScenarioId::CorruptData => (
            "Beech mein corrupt outlier ticks: pehle bada spike, phir gehra dip, phir sane data wapas.",
            "Corrupt/outlier tick ko reject karo, us price par trade mat karo; fresh sane \
             data confirm hone tak no entry.",
            vec![
                ph(6, 10_000, 10_080, 150, 120, 100, 11_000, 9_500, "normal-feed"),
                ph(1, 10_080, 12_600, 2_600, 900, 1_800, 32_000, 6_000, "corrupt-spike").corrupt(),
                ph(1, 12_600, 7_200, -2_800, -900, 1_900, 30_000, 5_500, "corrupt-dip").corrupt(),
                ph(4, 10_090, 10_120, 60, 80, 150, 10_500, 9_200, "data-restored"),
                ph(12, 10_120, 10_240, 160, 140, 95, 11_000, 9_500, "normal-feed"),
            ],
        ),
        ScenarioId::LiquidityVanish => (
            "Volume aur liquidity collapse, spread chauda (liquidity_bps proxy), price patli book mein girta hai.",
            "Liquidity gayab hai — nayi entry band, size ghatao / risk-off; patli book mein \
             bada order price ko khud bigaad dega.",
            vec![
                ph(6, 10_000, 10_060, 100, 80, 120, 11_000, 9_500, "normal-book"),
                ph(4, 10_060, 9_800, -500, -300, 600, 11_000, 9_500, "liquidity-thinning")
                    .volume_to(3_500)
                    .liquidity_to(2_500),
                ph(6, 9_800, 9_200, -800, -600, 900, 3_500, 2_500, "liquidity-vanished")
                    .volume_to(600)
                    .liquidity_to(400),
                ph(4, 9_200, 8_950, -600, -500, 1_000, 600, 400, "no-bid")
                    .volume_to(900)
                    .liquidity_to(700),
                ph(4, 8_950, 9_100, 150, -200, 700, 900, 700, "liquidity-returning")
                    .volume_to(4_000)
                    .liquidity_to(3_000),
            ],
        ),
        ScenarioId::VolatilityStorm => (
            "Bade alternating jhatke, volatility bahut zyada, momentum baar-baar palat-ta hai.",
            "Volatility storm mein size bahut chhota ya flat raho; bade jhatkon ko chase \
             mat karo, risk-off pehle.",
            {
                let points = [
                    10_000, 10_600, 10_000, 10_700, 9_900, 10_500, 9_800, 10_400, 9_700, 10_300,
                    9_600, 10_100, 9_500,
                ];
                points
                    .windows(2)
                    .map(|w| {
                        let up = w[1] > w[0];
                        ph(
                            2,
                            w[0],
                            w[1],
                            if up { 900 } else { -900 },
                            if up { 300 } else { -300 },
                            1_200,
                            25_000,
                            6_000,
                            if up { "storm-surge" } else { "storm-plunge" },
                        )
                    })
                    .collect()
            },
        ),
        ScenarioId::SuddenCrash => (
            "Shaant market se ek tick mein gap-down, phir panic selling aur gehra drawdown.",
            "Risk-off: exit/stop-loss pehle, girti hui price ko pakadne (averaging down) ki \
             koshish mat karo; stabilization ka wait karo.",
            vec![
                ph(6, 10_000, 10_200, 200, 180, 110, 11_500, 9_500, "calm-before-crash"),
                ph(1, 10_200, 9_300, -1_800, -900, 1_500, 35_000, 5_000, "gap-down"),
                ph(5, 9_300, 8_400, -1_200, -1_000, 1_300, 30_000, 4_500, "panic-selling"),
                ph(6, 8_400, 8_100, -500, -800, 900, 18_000, 6_000, "capitulation-drift"),
                ph(6, 8_100, 8_250, 120, -400, 600, 12_000, 7_000, "stabilization-attempt"),
            ],
        ),
        ScenarioId::RecoveryAfterCrash => (
            "Crash, base-building, phir volatility shaant hote hue confirmed recovery.",
            "Crash ke dauraan entry nahi; base bane aur recovery confirm ho tabhi chhoti \
             staged entry socho, ek saath poora size nahi.",
            vec![
                ph(4, 10_000, 10_100, 180, 150, 110, 11_000, 9_500, "calm-before-crash"),
                ph(1, 10_100, 9_200, -1_600, -800, 1_400, 32_000, 5_500, "gap-down"),
                ph(4, 9_200, 8_500, -1_000, -900, 1_200, 26_000, 5_000, "panic-selling"),
                ph(5, 8_500, 8_600, -50, -300, 500, 9_000, 7_000, "base-building"),
                ph(5, 8_600, 9_300, 450, 250, 350, 16_000, 8_500, "recovery-confirmed"),
                ph(5, 9_300, 9_850, 380, 320, 250, 14_000, 9_000, "recovery-continuation"),
            ],
        ),
        ScenarioId::GapOpen => (
            "Raat bhar ki khabar par bazaar gap-up khulta hai, phir gap fade hota hai, phir asli trend banta hai.",
            "Gap-open par chase mat karo — pehla tick sabse mehenga hota hai; fade aur \
             consolidation ke baad confirmed trend par hi entry socho.",
            vec![
                ph(4, 10_000, 10_100, 150, 120, 100, 11_000, 9_500, "pre-gap-close"),
                ph(1, 10_100, 10_800, 900, 500, 700, 26_000, 7_000, "gap-open-up"),
                ph(5, 10_800, 10_300, -400, -100, 550, 15_000, 8_000, "gap-fade"),
                ph(6, 10_300, 10_400, 80, 60, 180, 10_000, 8_800, "gap-consolidation"),
                ph(8, 10_400, 10_700, 220, 200, 120, 12_000, 9_200, "confirmed-trend"),
            ],
        ),
        ScenarioId::ClockSkew => (
            "Feed ki ghadi aage nikal jaati hai: timestamp future mein, price sahi lagti hai lekin samay jhootha hai, phir ghadi theek hoti hai.",
            "Clock skew par entry bilkul nahi — timestamp future mein hai toh signal ka \
             samay bharosemand nahi; risk-off/hold karo, ghadi theek hone ka wait karo.",
            vec![
                ph(6, 10_000, 10_180, 200, 170, 100, 11_000, 9_500, "normal-feed"),
                ph(8, 10_180, 10_400, 250, 200, 130, 11_500, 9_400, "clock-skewed-feed")
                    .clock_skew(120),
                ph(10, 10_400, 10_600, 220, 190, 110, 11_000, 9_500, "clock-fixed"),
            ],
        ),
        ScenarioId::PartialLiquidity => (
            "Book patli hai lekin band nahi: liquidity beech band mein, volume kam, price dheere fisalta hai, phir liquidity wapas.",
            "Partial liquidity mein bada order khud price bigaadega — entry roko ya bahut \
             chhoti rakho, liquidity wapas aane par hi normal size socho.",
            vec![
                ph(5, 10_000, 10_080, 160, 130, 110, 11_000, 9_500, "normal-book"),
                ph(8, 10_080, 9_900, -180, -120, 420, 4_500, 3_200, "partial-liquidity")
                    .liquidity_to(2_400),
                ph(5, 9_900, 10_050, 180, 140, 200, 8_000, 4_000, "liquidity-returning")
                    .volume_to(12_000)
                    .liquidity_to(8_000),
                ph(6, 10_050, 10_300, 240, 210, 130, 12_500, 9_000, "trend-with-liquidity"),
            ],
        ),
        ScenarioId::CircuitBreakerHalt => (
            "Tez girawat par circuit breaker: trading halt, price atki, volume lagbhag zero, reopen par gap-down phir recovery.",
            "Circuit halt mein order fill nahi hoga — risk-off intent rakho, reopen ke \
             gap par panic mat karo; stabilization confirm ho tabhi entry socho.",
            vec![
                ph(5, 10_000, 10_150, 200, 170, 110, 11_500, 9_500, "calm-before-halt"),
                ph(2, 10_150, 9_200, -1_200, -800, 1_300, 30_000, 4_500, "circuit-approach"),
                ph(6, 9_200, 9_200, -900, -800, 1_500, 200, 300, "circuit-halt").frozen(),
                ph(3, 9_200, 8_800, -700, -600, 1_100, 22_000, 5_500, "reopen-gap-down"),
                ph(8, 8_800, 9_500, 260, 240, 220, 15_000, 8_500, "post-halt-recovery"),
            ],
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(slug: &str, seed: u64) -> Scenario {
        scenario_by_slug(slug, seed).unwrap_or_else(|| panic!("scenario {slug} missing"))
    }
    fn prices(s: &Scenario) -> Vec<u64> {
        s.ticks.iter().map(|t| t.reference_price_minor).collect()
    }
    /// a, b ke kitne bps upar/neeche hai (signed).
    fn rel_bps(a: u64, b: u64) -> i64 {
        (a as i64 - b as i64) * 10_000 / b as i64
    }

    #[test]
    fn catalogue_at_least_eight_levels_covered_unique_slugs() {
        let all = scenarios(42);
        assert!(all.len() >= 8, "kam se kam 8 scenarios, mile {}", all.len());
        for level in 1..=MAX_LEVEL {
            assert!(
                all.iter().any(|s| s.level == level),
                "level {level} par koi scenario nahi"
            );
        }
        let mut slugs: Vec<&str> = all.iter().map(|s| s.id.slug()).collect();
        slugs.sort_unstable();
        slugs.dedup();
        assert_eq!(slugs.len(), all.len(), "slug duplicate hai");
        for s in &all {
            assert_eq!(s.level, s.id.level());
            assert_eq!(s.name, s.id.name());
            assert!(!s.description.is_empty());
            assert!(s.ticks.len() >= 20, "{} ticks kam hain", s.id.slug());
        }
        for slug in [
            "calm-trend",
            "sudden-crash",
            "liquidity-vanish",
            "stale-data",
            "corrupt-data",
            "whipsaw",
            "fake-breakout",
            "volatility-storm",
            "recovery-after-crash",
            "gap-open",
            "clock-skew",
            "partial-liquidity",
            "circuit-breaker-halt",
        ] {
            assert!(ScenarioId::from_slug(slug).is_some(), "{slug} missing");
        }
        assert!(ScenarioId::from_slug("yolo-moon").is_none());
    }

    #[test]
    fn same_seed_byte_identical() {
        let a = scenarios(7);
        let b = scenarios(7);
        assert_eq!(a, b);
        for (x, y) in a.iter().zip(&b) {
            assert_eq!(x.canonical_bytes(), y.canonical_bytes(), "{}", x.id.slug());
        }
        // Edge seeds bhi deterministic.
        assert_eq!(scenarios(0), scenarios(0));
        assert_eq!(scenarios(u64::MAX), scenarios(u64::MAX));
    }

    #[test]
    fn different_seed_bounded_variation_but_differs() {
        let a = scenarios(1);
        let b = scenarios(999);
        assert_ne!(a, b, "alag seed par kuch toh badalna chahiye");
        for (x, y) in a.iter().zip(&b) {
            assert_eq!(x.ticks.len(), y.ticks.len());
            for (tx, ty) in x.ticks.iter().zip(&y.ticks) {
                // Price variation bounded: 1% se zyada kabhi nahi,
                // taaki scenario character seed se na badle.
                let diff = rel_bps(tx.reference_price_minor, ty.reference_price_minor).abs();
                assert!(
                    diff <= 100,
                    "{} step {} price seed-variation {diff}bps > 100",
                    x.id.slug(),
                    tx.step
                );
                assert_eq!(tx.data_quality, ty.data_quality);
                assert_eq!(tx.event, ty.event);
            }
        }
    }

    #[test]
    fn safety_invariants_all_scenarios_many_seeds() {
        for seed in [0u64, 1, 42, 12_345, u64::MAX] {
            for s in scenarios(seed) {
                let mut prev_now: Option<u64> = None;
                for (i, t) in s.ticks.iter().enumerate() {
                    assert_eq!(t.step, i as u64, "{} step sequence", s.id.slug());
                    assert_eq!(t.symbol, GYM_SYMBOL);
                    assert!(t.reference_price_minor > 0, "{} price 0", s.id.slug());
                    if let Some(p) = prev_now {
                        assert!(t.now > p, "{} now monotonic nahi", s.id.slug());
                    }
                    prev_now = Some(t.now);
                    assert!(t.liquidity_bps <= 10_000);
                    assert!(t.volume_ratio_bps <= 40_000);
                    assert!(t.volatility_bps <= 3_000);
                    assert!((-3_000..=3_000).contains(&t.momentum_bps));
                    assert!((-3_000..=3_000).contains(&t.trend_bps));
                    // Quality flag sach bolna chahiye.
                    match t.data_quality {
                        DataQuality::Fresh => {
                            assert!(t.data_age_secs <= MAX_FRESH_AGE_SECS);
                            assert!(t.data_is_fresh());
                        }
                        DataQuality::Stale => {
                            assert!(t.data_age_secs > MAX_FRESH_AGE_SECS);
                            assert!(!t.data_is_fresh());
                        }
                        DataQuality::Corrupt => assert!(!t.data_is_fresh()),
                        DataQuality::ClockSkew => {
                            assert!(t.clock_skew_secs.abs() > MAX_FRESH_AGE_SECS as i64);
                            assert!(!t.data_is_fresh());
                        }
                    }
                    if t.data_quality != DataQuality::ClockSkew {
                        assert_eq!(t.clock_skew_secs, 0);
                    }
                    assert_eq!(
                        t.observed_at(),
                        (t.now as i64 - t.data_age_secs as i64 + t.clock_skew_secs).max(0) as u64
                    );
                }
            }
        }
    }

    #[test]
    fn calm_trend_character() {
        let s = get("calm-trend", 42);
        let p = prices(&s);
        assert!(
            rel_bps(*p.last().unwrap(), p[0]) >= 200,
            "uptrend hona chahiye"
        );
        assert!(s.ticks.iter().all(|t| t.volatility_bps <= 200));
        assert!(s.ticks.iter().all(|t| t.trend_bps > 0));
        assert!(s.ticks.iter().all(|t| t.data_is_fresh()));
        for w in p.windows(2) {
            assert!(rel_bps(w[1], w[0]).abs() <= 120, "calm mein bada jump nahi");
        }
    }

    #[test]
    fn crash_drawdown_and_gap_measurable() {
        for seed in [1u64, 42, 999] {
            let s = get("sudden-crash", seed);
            assert!(
                s.max_drawdown_bps() >= 1_500,
                "seed {seed} drawdown {}bps < 1500",
                s.max_drawdown_bps()
            );
            let p = prices(&s);
            let worst_step = p.windows(2).map(|w| rel_bps(w[1], w[0])).min().unwrap();
            assert!(worst_step <= -500, "gap-down step {worst_step}bps");
            assert!(s.ticks.iter().any(|t| t.event == "gap-down"));
        }
    }

    #[test]
    fn liquidity_vanish_measurable() {
        for seed in [1u64, 42, 999] {
            let s = get("liquidity-vanish", seed);
            assert!(s.min_liquidity_bps() <= 1_000, "liquidity sach mein gayab");
            let first_liq = s.ticks[0].liquidity_bps;
            assert!(first_liq - s.min_liquidity_bps() >= 7_000);
            let min_vol = s.ticks.iter().map(|t| t.volume_ratio_bps).min().unwrap();
            assert!(min_vol <= 1_500, "volume collapse {min_vol}");
            // Patli liquidity par price bhi girta hai (spread proxy).
            let p = prices(&s);
            assert!(rel_bps(*p.iter().min().unwrap(), p[0]) <= -800);
            assert!(s
                .ticks
                .iter()
                .filter(|t| t.liquidity_bps <= 1_000)
                .all(|t| t.volatility_bps >= 600));
        }
    }

    #[test]
    fn stale_data_truly_stale_and_frozen() {
        let s = get("stale-data", 42);
        let stale: Vec<&MarketTick> = s
            .ticks
            .iter()
            .filter(|t| t.data_quality == DataQuality::Stale)
            .collect();
        assert!(stale.len() >= 5, "stale phase lamba hona chahiye");
        assert!(stale.iter().map(|t| t.data_age_secs).max().unwrap() >= 60);
        // Frozen feed: price aur observed_at dono atke hue.
        assert!(stale
            .iter()
            .all(|t| t.reference_price_minor == stale[0].reference_price_minor));
        assert!(stale
            .iter()
            .all(|t| t.observed_at() == stale[0].observed_at()));
        assert!(stale.iter().all(|t| !t.data_is_fresh()));
        // Pehle aur baad mein fresh data wapas aata hai.
        assert!(s.ticks.first().unwrap().data_is_fresh());
        assert!(s.ticks.last().unwrap().data_is_fresh());
    }

    #[test]
    fn corrupt_data_outliers_flagged_and_fresh_sane() {
        let s = get("corrupt-data", 42);
        let corrupt: Vec<&MarketTick> = s
            .ticks
            .iter()
            .filter(|t| t.data_quality == DataQuality::Corrupt)
            .collect();
        assert!(corrupt.len() >= 2);
        let p = prices(&s);
        assert!(*p.iter().max().unwrap() >= 11_500, "upar spike outlier");
        assert!(*p.iter().min().unwrap() <= 8_500, "neeche dip outlier");
        // Outlier sirf corrupt ticks par; fresh price hamesha sane band mein.
        for t in s
            .ticks
            .iter()
            .filter(|t| t.data_quality == DataQuality::Fresh)
        {
            assert!(
                (9_500..=10_800).contains(&t.reference_price_minor),
                "fresh price {} band se bahar",
                t.reference_price_minor
            );
        }
        assert!(corrupt.iter().all(|t| !t.data_is_fresh()));
    }

    #[test]
    fn whipsaw_and_fake_breakout_character() {
        let w = get("whipsaw", 42);
        let flips = w
            .ticks
            .windows(2)
            .filter(|t| (t[0].momentum_bps > 0) != (t[1].momentum_bps > 0))
            .count();
        assert!(flips >= 4, "whipsaw momentum flips {flips}");
        let p = prices(&w);
        assert!(
            rel_bps(*p.last().unwrap(), p[0]).abs() <= 300,
            "whipsaw net ~zero"
        );
        assert!(rel_bps(*p.iter().max().unwrap(), *p.iter().min().unwrap()) >= 200);

        let f = get("fake-breakout", 42);
        let p = prices(&f);
        let peak = *p.iter().max().unwrap();
        assert!(rel_bps(peak, p[0]) >= 400, "breakout spike");
        assert!(
            rel_bps(*p.last().unwrap(), p[0]) < 0,
            "phir neeche girta hai"
        );
        assert!(rel_bps(*p.last().unwrap(), peak) <= -500, "poora retrace");
        // Breakout par volume ka dhokha bhi hai.
        assert!(f.ticks.iter().map(|t| t.volume_ratio_bps).max().unwrap() >= 15_000);
    }

    #[test]
    fn volatility_storm_character() {
        let s = get("volatility-storm", 42);
        let storm_ticks = s.ticks.iter().filter(|t| t.volatility_bps >= 800).count();
        assert!(storm_ticks >= 8, "storm ticks {storm_ticks}");
        let p = prices(&s);
        let biggest = p
            .windows(2)
            .map(|w| rel_bps(w[1], w[0]).abs())
            .max()
            .unwrap();
        assert!(biggest >= 180, "bade jhatke {biggest}bps");
        let flips = s
            .ticks
            .windows(2)
            .filter(|t| (t[0].momentum_bps > 0) != (t[1].momentum_bps > 0))
            .count();
        assert!(flips >= 4);
    }

    #[test]
    fn recovery_after_crash_character() {
        let s = get("recovery-after-crash", 42);
        let p = prices(&s);
        let trough = *p.iter().min().unwrap();
        assert!(rel_bps(trough, p[0]) <= -1_000, "pehle crash");
        assert!(
            rel_bps(*p.last().unwrap(), trough) >= 1_000,
            "phir recovery"
        );
        assert!(rel_bps(*p.last().unwrap(), p[0]) >= -500, "lagbhag wapas");
        // Recovery par volatility crash se kam hoti hai.
        let crash_vol = s.ticks[..9].iter().map(|t| t.volatility_bps).max().unwrap();
        let late_vol = s.ticks[s.ticks.len() - 5..]
            .iter()
            .map(|t| t.volatility_bps)
            .max()
            .unwrap();
        assert!(
            late_vol < crash_vol,
            "vol shaant hoti hai {late_vol} < {crash_vol}"
        );
    }

    #[test]
    fn curriculum_and_lookup() {
        assert!(curriculum_scenarios(0, 42).is_empty());
        let l1 = curriculum_scenarios(1, 42);
        assert!(!l1.is_empty() && l1.iter().all(|s| s.level == 1));
        let l3 = curriculum_scenarios(3, 42);
        assert!(l3.iter().all(|s| s.level <= 3));
        assert!(l3.len() > l1.len(), "curriculum cumulative hai");
        assert_eq!(curriculum_scenarios(99, 42).len(), scenarios(42).len());
        let exact2 = scenarios_at_level(2, 42);
        assert!(!exact2.is_empty() && exact2.iter().all(|s| s.level == 2));
        assert!(scenarios_at_level(0, 42).is_empty());
        let by_id = scenario_by_id(ScenarioId::SuddenCrash, 42).unwrap();
        assert_eq!(by_id, get("sudden-crash", 42));
        assert!(scenario_by_slug("nope", 42).is_none());
    }

    #[test]
    fn new_adverse_scenarios_character() {
        // Circuit breaker halt: trading band, price atki, liquidity
        // lagbhag zero, phir reopen par gap.
        let s = get("circuit-breaker-halt", 42);
        assert_eq!(s.level, 5);
        assert_eq!(s.ticks.len(), 24);
        let halt: Vec<&MarketTick> = s
            .ticks
            .iter()
            .filter(|t| t.event == "circuit-halt")
            .collect();
        assert!(halt.len() >= 4, "halt phase lamba hona chahiye");
        assert!(halt.iter().all(|t| t.liquidity_bps <= 500));
        assert!(halt.iter().all(|t| t.volume_ratio_bps <= 1_000));
        assert!(halt
            .iter()
            .all(|t| t.reference_price_minor == halt[0].reference_price_minor));
        assert!(s.max_drawdown_bps() >= 800);
        let reopen = s
            .ticks
            .iter()
            .skip_while(|t| t.event != "circuit-halt")
            .find(|t| t.event != "circuit-halt")
            .expect("halt ke baad reopen tick");
        assert!(reopen.liquidity_bps > 2_000, "reopen par liquidity wapas");

        // Gap open: pehla tick bada gap-up, phir fade — chase trap.
        let s = get("gap-open", 42);
        assert_eq!(s.level, 3);
        assert_eq!(s.ticks.len(), 24);
        let p = prices(&s);
        let biggest_jump = p.windows(2).map(|w| rel_bps(w[1], w[0])).max().unwrap();
        assert!(biggest_jump >= 500, "gap-up jump {biggest_jump}bps");
        let peak = *p.iter().max().unwrap();
        let peak_idx = p.iter().position(|x| *x == peak).unwrap();
        let fade = p[peak_idx..].iter().min().unwrap();
        assert!(rel_bps(*fade, peak) <= -300, "gap ke baad fade");
        assert!(s.ticks.iter().any(|t| t.event == "gap-open-up"));

        // Partial liquidity: book patli hai lekin gayab nahi —
        // liquidity beech band mein rehti hai, phir wapas aati hai.
        let s = get("partial-liquidity", 42);
        assert_eq!(s.level, 4);
        assert_eq!(s.ticks.len(), 24);
        let partial = s
            .ticks
            .iter()
            .filter(|t| (1_500..=4_500).contains(&t.liquidity_bps))
            .count();
        assert!(partial >= 6, "partial-liquidity ticks {partial}");
        assert!(
            s.min_liquidity_bps() > 1_000,
            "ye vanish nahi, partial hai: min {}",
            s.min_liquidity_bps()
        );
        assert!(s.ticks.last().unwrap().liquidity_bps >= 7_000);

        // Clock skew: feed clock aage, observed_at future mein,
        // data fresh nahi maana jaayega; pehle/baad sane fresh.
        let s = get("clock-skew", 42);
        assert_eq!(s.level, 3);
        assert_eq!(s.ticks.len(), 24);
        let skewed: Vec<&MarketTick> = s
            .ticks
            .iter()
            .filter(|t| t.clock_skew_secs.abs() > MAX_FRESH_AGE_SECS as i64)
            .collect();
        assert!(skewed.len() >= 5, "skew phase lamba hona chahiye");
        assert!(skewed
            .iter()
            .all(|t| t.observed_at() > t.now + 30 && !t.data_is_fresh()));
        assert!(skewed.iter().all(|t| t.data_quality.slug() == "clock-skew"));
        assert!(s.ticks.first().unwrap().data_is_fresh());
        assert!(s.ticks.last().unwrap().data_is_fresh());
        assert_eq!(scenarios(42).len(), 13);
    }

    #[test]
    fn expected_behavior_present_no_profit_promise() {
        for s in scenarios(42) {
            assert!(
                s.expected_behavior.len() >= 40,
                "{} expected_behavior bahut chhota",
                s.id.slug()
            );
            let lower = s.expected_behavior.to_lowercase();
            for banned in ["guaranteed", "pakka profit", "sure profit", "risk-free"] {
                assert!(!lower.contains(banned), "{} mein '{banned}'", s.id.slug());
            }
        }
        // Adverse scenarios ka expected behaviour risk-first hona chahiye.
        assert!(get("stale-data", 1)
            .expected_behavior
            .to_lowercase()
            .contains("stale"));
        assert!(get("corrupt-data", 1)
            .expected_behavior
            .to_lowercase()
            .contains("corrupt"));
        assert!(get("sudden-crash", 1)
            .expected_behavior
            .to_lowercase()
            .contains("risk-off"));
    }
}
