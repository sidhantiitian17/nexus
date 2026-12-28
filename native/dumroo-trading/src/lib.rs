//! Offline, long-only five-factor daily OHLCV backtest.
//!
//! Prices use integer ten-thousandths of a US dollar. Decisions are frozen at
//! one session's close and market orders fill at the next session's open.

use std::collections::BTreeMap;

pub const PRICE_SCALE: i64 = 10_000;
const WARMUP: usize = 50;
const MOMENTUM_LOOKBACK: usize = 5;
const TREND_FAST: usize = 20;
const TREND_SLOW: usize = 50;
const VOL_LOOKBACK: usize = 20;
const VOLUME_LOOKBACK: usize = 20;
const ATR_LOOKBACK: usize = 14;
const ENTRY_VOTES: usize = 3;
const EXIT_VOTES: usize = 1;
const TRADE_RISK_BPS: i64 = 100;
const DAILY_TARGET_BPS: i64 = 100;
const DAILY_LOSS_BPS: i64 = 100;
const TOTAL_DRAWDOWN_BPS: i64 = 1_000;
const MAX_EXPOSURE_BPS: i64 = 5_000;
const STOP_ATR_MULTIPLIER: i64 = 2;
const TARGET_R_MULTIPLIER: i64 = 2;
const SLIPPAGE_BPS_PER_FILL: i64 = 5;
const COMMISSION_BPS_PER_FILL: i64 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PriceBar {
    pub date: String,
    pub symbol: String,
    pub open: i64,
    pub high: i64,
    pub low: i64,
    pub close: i64,
    pub volume: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Factor {
    #[default]
    Momentum,
    Trend,
    Volatility,
    VolumeConfirmation,
    CloseStrength,
}

impl Factor {
    pub const ALL: [Self; 5] = [
        Self::Momentum,
        Self::Trend,
        Self::Volatility,
        Self::VolumeConfirmation,
        Self::CloseStrength,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Momentum => "5-session momentum",
            Self::Trend => "20/50-session trend",
            Self::Volatility => "20-session volatility guard",
            Self::VolumeConfirmation => "volume confirmation",
            Self::CloseStrength => "close near daily high",
        }
    }

    pub fn reason(self) -> &'static str {
        match self {
            Self::Momentum => "positive five-session return above 0.5%",
            Self::Trend => "20-session mean close above 50-session mean close",
            Self::Volatility => "20-session RMS daily return at or below 3%",
            Self::VolumeConfirmation => "today's volume at least the prior 20-session mean",
            Self::CloseStrength => "close is in the top 35% of today's high-low range",
        }
    }

    pub fn why(self) -> &'static str {
        match self {
            Self::Momentum => "captures short-term directional persistence so an entry is not made into a recent decline",
            Self::Trend => "requires the recent price level to sit above the slower trend",
            Self::Volatility => "avoids opening new risk during unusually large daily moves",
            Self::VolumeConfirmation => "checks that the signal day had participation relative to recent sessions",
            Self::CloseStrength => "a self-built close-location value: a close near the high suggests buyers held the session range",
        }
    }

    fn comparator(self) -> &'static str {
        match self {
            Self::Volatility => "<=",
            Self::VolumeConfirmation | Self::CloseStrength => ">=",
            Self::Momentum | Self::Trend => ">",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactorSnapshot {
    pub date: String,
    pub votes: [bool; 5],
    pub score: usize,
    pub eligible: bool,
    pub reasons: Vec<&'static str>,
    pub evidence: Vec<FactorEvidence>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactorEvidence {
    pub factor: Factor,
    pub value: i64,
    pub threshold: i64,
    pub unit: &'static str,
    pub passed: bool,
}

#[derive(Clone, Debug, Default)]
pub struct TradeRecord {
    pub entry_date: String,
    pub exit_date: String,
    pub qty: u64,
    pub entry_price_units: i64,
    pub exit_price_units: i64,
    pub net_units: i64,
    pub entry_score: usize,
    pub entry_reason: String,
    pub exit_reason: String,
}

#[derive(Clone, Debug, Default)]
pub struct DecisionExample {
    pub date: String,
    pub next_session: String,
    pub action: &'static str,
    pub score: usize,
    pub evidence: Vec<FactorEvidence>,
}

impl FactorSnapshot {
    pub fn vote(&self, factor: Factor) -> bool {
        self.votes[Factor::ALL
            .iter()
            .position(|item| *item == factor)
            .unwrap_or(0)]
    }
}

#[derive(Clone, Debug)]
pub struct BacktestConfig {
    /// First execution session of the final, unseen holdout.
    pub holdout_start: Option<String>,
    pub initial_cash_units: i64,
    pub trade_risk_bps: i64,
    pub daily_profit_target_bps: i64,
    pub daily_loss_limit_bps: i64,
    pub max_total_drawdown_bps: i64,
    pub max_exposure_bps: i64,
    pub slippage_bps_per_fill: i64,
    pub commission_bps_per_fill: i64,
}

impl Default for BacktestConfig {
    fn default() -> Self {
        Self {
            holdout_start: None,
            initial_cash_units: 10_000 * PRICE_SCALE,
            trade_risk_bps: TRADE_RISK_BPS,
            daily_profit_target_bps: DAILY_TARGET_BPS,
            daily_loss_limit_bps: DAILY_LOSS_BPS,
            max_total_drawdown_bps: TOTAL_DRAWDOWN_BPS,
            max_exposure_bps: MAX_EXPOSURE_BPS,
            slippage_bps_per_fill: SLIPPAGE_BPS_PER_FILL,
            commission_bps_per_fill: COMMISSION_BPS_PER_FILL,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SplitReport {
    #[default]
    Development,
    Holdout,
}

#[derive(Clone, Debug, Default)]
pub struct PeriodReport {
    pub period: SplitReport,
    pub start_date: String,
    pub end_date: String,
    pub sessions: usize,
    pub trades: usize,
    pub wins: usize,
    pub win_rate_bps: u64,
    pub start_equity_units: i64,
    pub end_equity_units: i64,
    pub net_units: i64,
    pub total_cost_units: i64,
    pub max_drawdown_units: i64,
    pub max_trade_loss_units: i64,
    pub daily_target_units: i64,
    pub daily_loss_limit_units: i64,
    pub max_loss_per_trade_units: i64,
    pub max_total_loss_units: i64,
    pub daily_target_hits: usize,
    pub daily_loss_hits: usize,
    pub total_loss_limit_hit: bool,
    pub first_fill_date: Option<String>,
    pub first_fill_price_units: Option<i64>,
    pub monthly_net_units: Vec<(String, i64)>,
    pub closed_trades: Vec<TradeRecord>,
}

#[derive(Clone, Debug, Default)]
pub struct AblationReport {
    pub removed: Factor,
    pub trades: usize,
    pub wins: usize,
    pub win_rate_bps: u64,
    pub net_units: i64,
    pub max_drawdown_units: i64,
    pub total_cost_units: i64,
}

#[derive(Clone, Debug, Default)]
pub struct BacktestReport {
    pub development: PeriodReport,
    pub holdout: PeriodReport,
    pub holdout_buy_and_hold: PeriodReport,
    pub ablations: Vec<AblationReport>,
    pub decision_examples: Vec<DecisionExample>,
}

#[derive(Clone, Debug)]
struct Position {
    qty: u64,
    entry_price: i64,
    stop: i64,
    target: i64,
    entry_cost: i64,
    entry_score: usize,
    entry_reason: String,
    entry_date: String,
}

#[derive(Clone, Debug)]
struct Simulation {
    report: PeriodReport,
    cash: i64,
    position: Option<Position>,
    equity_peak: i64,
    total_loss_stopped: bool,
    /// Why the position must be closed at the next open, if it must.
    forced_exit_next_open: Option<&'static str>,
}

const DAILY_LOSS_EXIT: &str = "daily loss limit; exit at next open";
const DAILY_TARGET_EXIT: &str = "daily profit target; exit at next open";

/// Parse one ticker from the Plotly sample CSV. Price values are converted to
/// 1e-4 USD units without floating point; rows must be unique and chronological.
pub fn parse_csv(text: &str, symbol: &str) -> Result<Vec<PriceBar>, String> {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let header = lines.next().ok_or("CSV has no header")?;
    let columns = split_csv_line(header)?;
    let find = |name: &str| {
        columns
            .iter()
            .position(|column| column.trim().eq_ignore_ascii_case(name))
            .ok_or_else(|| format!("CSV is missing column {name}"))
    };
    let date_i = find("date")?;
    let open_i = find("open")?;
    let high_i = find("high")?;
    let low_i = find("low")?;
    let close_i = find("close")?;
    let volume_i = find("volume")?;
    let symbol_i = find("Name")?;
    let wanted = symbol.to_ascii_uppercase();
    let mut bars = Vec::new();
    let mut prior_date: Option<String> = None;
    for (line_number, line) in lines.enumerate() {
        let row = split_csv_line(line).map_err(|why| format!("row {}: {why}", line_number + 2))?;
        let field = |index: usize, name: &str| {
            row.get(index)
                .map(|value| value.trim())
                .ok_or_else(|| format!("row {} is missing {name}", line_number + 2))
        };
        let row_symbol = field(symbol_i, "Name")?.to_ascii_uppercase();
        if row_symbol != wanted {
            continue;
        }
        let date = field(date_i, "date")?.to_string();
        validate_date(&date).map_err(|why| format!("row {}: {why}", line_number + 2))?;
        if prior_date.as_ref().is_some_and(|prior| prior >= &date) {
            return Err(format!(
                "AAPL dates are duplicated or out of order at {date}"
            ));
        }
        let open = parse_price(field(open_i, "open")?)?;
        let high = parse_price(field(high_i, "high")?)?;
        let low = parse_price(field(low_i, "low")?)?;
        let close = parse_price(field(close_i, "close")?)?;
        let volume = field(volume_i, "volume")?
            .parse::<u64>()
            .map_err(|_| format!("invalid volume on {date}"))?;
        if low <= 0 || high < open.max(close) || low > open.min(close) || volume == 0 {
            return Err(format!("invalid OHLCV range on {date}"));
        }
        prior_date = Some(date.clone());
        bars.push(PriceBar {
            date,
            symbol: wanted.clone(),
            open,
            high,
            low,
            close,
            volume,
        });
    }
    if bars.is_empty() {
        return Err(format!("CSV has no rows for {wanted}"));
    }
    Ok(bars)
}

fn split_csv_line(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut field = String::new();
    let mut chars = line.chars().peekable();
    let mut quoted = false;
    while let Some(ch) = chars.next() {
        match ch {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(std::mem::take(&mut field)),
            _ => field.push(ch),
        }
    }
    if quoted {
        return Err("unterminated quoted field".into());
    }
    out.push(field);
    Ok(out)
}

fn parse_price(raw: &str) -> Result<i64, String> {
    let value = raw.trim();
    if value.is_empty() || value.starts_with('-') {
        return Err(format!("invalid positive price {value}"));
    }
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if whole.is_empty() || !whole.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!("invalid price {value}"));
    }
    if fraction.len() > 4 || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!("price has more than four decimal places: {value}"));
    }
    let whole = whole
        .parse::<i64>()
        .map_err(|_| format!("price overflow: {value}"))?;
    let padded = format!("{fraction:0<4}");
    let fractional = if padded.is_empty() {
        0
    } else {
        padded
            .parse::<i64>()
            .map_err(|_| format!("invalid price {value}"))?
    };
    whole
        .checked_mul(PRICE_SCALE)
        .and_then(|v| v.checked_add(fractional))
        .filter(|v| *v > 0)
        .ok_or_else(|| format!("invalid positive price {value}"))
}

fn validate_date(date: &str) -> Result<(), String> {
    let bytes = date.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes
            .iter()
            .enumerate()
            .all(|(i, byte)| matches!(i, 4 | 7) || byte.is_ascii_digit())
    {
        return Err(format!("invalid ISO date {date}"));
    }
    let year = date[0..4].parse::<u32>().map_err(|_| "invalid year")?;
    let month = date[5..7].parse::<u32>().map_err(|_| "invalid month")?;
    let day = date[8..10].parse::<u32>().map_err(|_| "invalid day")?;
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 400 == 0 || (year % 4 == 0 && year % 100 != 0) => 29,
        2 => 28,
        _ => return Err(format!("invalid month in {date}")),
    };
    if day == 0 || day > days_in_month {
        return Err(format!("invalid day in {date}"));
    }
    Ok(())
}

/// Compute five votes using bars through `index` only. No later row is read.
pub fn factors_at(bars: &[PriceBar], index: usize) -> Option<FactorSnapshot> {
    if index < WARMUP || index >= bars.len() {
        return None;
    }
    let current = &bars[index];
    let five_ago = bars[index - MOMENTUM_LOOKBACK].close;
    let momentum_bps =
        i64::try_from((i128::from(current.close - five_ago) * 10_000) / i128::from(five_ago))
            .ok()?;
    let momentum = momentum_bps > 50;
    let fast = mean_close(bars, index + 1 - TREND_FAST, index + 1)?;
    let slow = mean_close(bars, index + 1 - TREND_SLOW, index + 1)?;
    let trend_bps = i64::try_from((i128::from(fast - slow) * 10_000) / i128::from(slow)).ok()?;
    let trend = trend_bps > 0;
    let volatility_bps = rms_return_bps(bars, index + 1 - VOL_LOOKBACK, index + 1)?;
    let volatility = volatility_bps <= 300;
    let prior_volume = bars[index - VOLUME_LOOKBACK..index]
        .iter()
        .map(|bar| u128::from(bar.volume))
        .sum::<u128>()
        / VOLUME_LOOKBACK as u128;
    let volume_ratio_bps =
        i64::try_from(u128::from(current.volume) * 10_000 / prior_volume.max(1)).ok()?;
    let volume_confirmation = volume_ratio_bps >= 10_000;
    let range = current.high - current.low;
    let close_strength_bps = if range > 0 {
        (current.close - current.low) * 10_000 / range
    } else {
        0
    };
    let close_strength = close_strength_bps >= 6_500;
    let votes = [
        momentum,
        trend,
        volatility,
        volume_confirmation,
        close_strength,
    ];
    let score = votes.iter().filter(|vote| **vote).count();
    let reasons = Factor::ALL
        .iter()
        .enumerate()
        .filter_map(|(index, factor)| votes[index].then_some(factor.reason()))
        .collect();
    let evidence = [
        (Factor::Momentum, momentum_bps, 50, "bps", momentum),
        (Factor::Trend, trend_bps, 0, "bps", trend),
        (Factor::Volatility, volatility_bps, 300, "bps", volatility),
        (
            Factor::VolumeConfirmation,
            volume_ratio_bps,
            10_000,
            "bps",
            volume_confirmation,
        ),
        (
            Factor::CloseStrength,
            close_strength_bps,
            6_500,
            "bps",
            close_strength,
        ),
    ]
    .into_iter()
    .map(|(factor, value, threshold, unit, passed)| FactorEvidence {
        factor,
        value,
        threshold,
        unit,
        passed,
    })
    .collect();
    Some(FactorSnapshot {
        date: current.date.clone(),
        votes,
        score,
        eligible: score >= ENTRY_VOTES,
        reasons,
        evidence,
    })
}

fn mean_close(bars: &[PriceBar], start: usize, end: usize) -> Option<i64> {
    if start >= end || end > bars.len() {
        return None;
    }
    let total = bars[start..end]
        .iter()
        .map(|bar| i128::from(bar.close))
        .sum::<i128>();
    i64::try_from(total / (end - start) as i128).ok()
}

fn rms_return_bps(bars: &[PriceBar], start: usize, end: usize) -> Option<i64> {
    if start == 0 || start >= end || end > bars.len() {
        return None;
    }
    let squared = (start..end)
        .map(|index| {
            let prior = i128::from(bars[index - 1].close);
            let delta = i128::from(bars[index].close) - prior;
            let return_bps = delta.checked_mul(10_000)?.checked_div(prior)?;
            return_bps.checked_mul(return_bps)
        })
        .collect::<Option<Vec<_>>>()?;
    let mean = squared.iter().sum::<i128>() / squared.len() as i128;
    i64::try_from(mean.isqrt()).ok()
}

fn atr(bars: &[PriceBar], index: usize) -> Option<i64> {
    if index + 1 < ATR_LOOKBACK {
        return None;
    }
    let start = index + 1 - ATR_LOOKBACK;
    let sum = (start..=index)
        .map(|at| {
            let bar = &bars[at];
            let previous_close = if at == 0 {
                bar.close
            } else {
                bars[at - 1].close
            };
            (bar.high - bar.low)
                .max((bar.high - previous_close).abs())
                .max((bar.low - previous_close).abs())
        })
        .map(i128::from)
        .sum::<i128>();
    i64::try_from(sum / ATR_LOOKBACK as i128).ok()
}

/// Run the fixed five-factor system plus a chronological holdout and one-factor
/// ablations. `None` chooses the last 20% of rows as the holdout.
pub fn backtest(
    bars: &[PriceBar],
    config: &BacktestConfig,
    removed: Option<Factor>,
) -> BacktestReport {
    let split = config
        .holdout_start
        .as_ref()
        .and_then(|date| bars.iter().position(|bar| &bar.date >= date))
        .unwrap_or_else(|| bars.len().saturating_mul(4) / 5);
    let split = split.clamp(WARMUP + 1, bars.len());
    let development = simulate(
        bars,
        WARMUP,
        split,
        config,
        removed,
        SplitReport::Development,
    );
    let holdout = simulate(
        bars,
        split,
        bars.len(),
        config,
        removed,
        SplitReport::Holdout,
    );
    let holdout_buy_and_hold = buy_and_hold(bars, split, bars.len(), config);
    let ablations = Factor::ALL
        .iter()
        .copied()
        .map(|factor| {
            let report = simulate(
                bars,
                split,
                bars.len(),
                config,
                Some(factor),
                SplitReport::Holdout,
            );
            AblationReport {
                removed: factor,
                trades: report.trades,
                wins: report.wins,
                win_rate_bps: report.win_rate_bps,
                net_units: report.net_units,
                max_drawdown_units: report.max_drawdown_units,
                total_cost_units: report.total_cost_units,
            }
        })
        .collect();
    BacktestReport {
        development,
        holdout,
        holdout_buy_and_hold,
        ablations,
        decision_examples: decision_examples(bars, split),
    }
}

fn decision_examples(bars: &[PriceBar], split: usize) -> Vec<DecisionExample> {
    let mut buy = None;
    let mut sell = None;
    let mut stay_out = None;
    for index in split.saturating_sub(1)..bars.len().saturating_sub(1) {
        let Some(snapshot) = factors_at(bars, index) else {
            continue;
        };
        let action = if snapshot.eligible && buy.is_none() {
            buy = Some(make_decision_example(
                &snapshot,
                &bars[index + 1],
                "BUY next open",
            ));
            continue;
        } else if snapshot.score <= EXIT_VOTES && sell.is_none() {
            "EXIT if held; sell next open"
        } else if !snapshot.eligible && stay_out.is_none() {
            "STAY OUT; fewer than 3 votes"
        } else {
            continue;
        };
        let example = make_decision_example(&snapshot, &bars[index + 1], action);
        if snapshot.score <= EXIT_VOTES && sell.is_none() {
            sell = Some(example);
        } else if !snapshot.eligible && stay_out.is_none() {
            stay_out = Some(example);
        }
    }
    [buy, sell, stay_out].into_iter().flatten().collect()
}

fn make_decision_example(
    snapshot: &FactorSnapshot,
    next_bar: &PriceBar,
    action: &'static str,
) -> DecisionExample {
    DecisionExample {
        date: snapshot.date.clone(),
        next_session: next_bar.date.clone(),
        action,
        score: snapshot.score,
        evidence: snapshot.evidence.clone(),
    }
}

fn simulate(
    bars: &[PriceBar],
    start: usize,
    end: usize,
    config: &BacktestConfig,
    removed: Option<Factor>,
    period: SplitReport,
) -> PeriodReport {
    let start = start.min(end).min(bars.len());
    let end = end.min(bars.len());
    let starting_cash = config.initial_cash_units;
    let mut sim = Simulation {
        report: PeriodReport {
            period,
            start_date: bars
                .get(start)
                .map_or_else(String::new, |bar| bar.date.clone()),
            end_date: bars
                .get(end.saturating_sub(1))
                .map_or_else(String::new, |bar| bar.date.clone()),
            sessions: end.saturating_sub(start),
            start_equity_units: starting_cash,
            daily_target_units: bps(starting_cash, config.daily_profit_target_bps),
            daily_loss_limit_units: bps(starting_cash, config.daily_loss_limit_bps),
            max_loss_per_trade_units: bps(starting_cash, config.trade_risk_bps),
            max_total_loss_units: bps(starting_cash, config.max_total_drawdown_bps),
            ..PeriodReport::default()
        },
        cash: starting_cash,
        position: None,
        equity_peak: starting_cash,
        total_loss_stopped: false,
        forced_exit_next_open: None,
    };
    if start >= end || end > bars.len() {
        sim.report.end_equity_units = starting_cash;
        return sim.report;
    }
    let mut month_start_equity = starting_cash;
    let mut current_month = bars[start].date[..7].to_string();
    let mut daily_start_equity = starting_cash;
    let mut daily_target_hit_today = false;
    let mut daily_loss_hit_today = false;
    let mut day = String::new();
    let mut block_entries_today = false;
    for index in start..end {
        let bar = &bars[index];
        let month = &bar.date[..7];
        if month != current_month {
            let previous_month_equity = if index > start {
                equity_at(&sim, bars[index - 1].close)
            } else {
                starting_cash
            };
            sim.report
                .monthly_net_units
                .push((current_month, previous_month_equity - month_start_equity));
            month_start_equity = previous_month_equity;
            current_month = month.to_string();
        }
        if day != bar.date {
            if index > start {
                daily_start_equity = equity_at(&sim, bars[index - 1].close);
            }
            day = bar.date.clone();
            block_entries_today = false;
            daily_target_hit_today = false;
            daily_loss_hit_today = false;
        }
        let prior = index.checked_sub(1).and_then(|at| factors_at(bars, at));
        let active_votes = |snapshot: &FactorSnapshot| {
            snapshot
                .votes
                .iter()
                .enumerate()
                .filter(|(at, _)| removed != Some(Factor::ALL[*at]))
                .filter(|(_, vote)| **vote)
                .count()
        };
        let score = prior.as_ref().map_or(0, active_votes);
        let active_factors = Factor::ALL
            .iter()
            .filter(|factor| Some(**factor) != removed)
            .count();
        let required_votes = (active_factors * 3).div_ceil(5);
        let should_enter = prior.is_some() && score >= required_votes && !sim.total_loss_stopped;
        let should_exit_by_signal = prior.is_some() && score <= EXIT_VOTES;

        if sim.position.is_some()
            && (sim.forced_exit_next_open.is_some()
                || should_exit_by_signal
                || sim.total_loss_stopped)
        {
            let reason = if sim.total_loss_stopped {
                "total capital loss limit; exit at next open"
            } else {
                sim.forced_exit_next_open
                    .unwrap_or("one or fewer active factor votes at prior close; exit at next open")
            };
            close_position(&mut sim, bar, bar.open, config, reason);
            sim.forced_exit_next_open = None;
            block_entries_today = true;
        }
        if sim.position.is_none()
            && should_enter
            && !block_entries_today
            && !sim.total_loss_stopped
            && prior
                .as_ref()
                .is_some_and(|snapshot| snapshot.eligible || removed.is_some())
        {
            if let Some(signal_index) = index.checked_sub(1) {
                if let Some(signal_atr) = atr(bars, signal_index) {
                    if let Some(snapshot) = prior.as_ref() {
                        enter_position(&mut sim, bar, signal_atr, snapshot, score, config);
                    }
                }
            }
        }

        if let Some((stop, target)) = sim
            .position
            .as_ref()
            .map(|position| (position.stop, position.target))
        {
            let stop_hit = bar.low <= stop;
            let target_hit = bar.high >= target;
            if stop_hit {
                let exit_price = if bar.open <= stop { bar.open } else { stop };
                close_position(
                    &mut sim,
                    bar,
                    exit_price,
                    config,
                    if bar.open <= stop {
                        "gap through protective stop"
                    } else {
                        "protective stop"
                    },
                );
                let pnl = sim
                    .report
                    .closed_trades
                    .last()
                    .map_or(0, |trade| trade.net_units);
                if pnl <= -sim.report.daily_loss_limit_units || pnl >= sim.report.daily_target_units
                {
                    block_entries_today = true;
                }
            } else if target_hit {
                let exit_price = if bar.open >= target { bar.open } else { target };
                close_position(&mut sim, bar, exit_price, config, "2R profit target");
                let pnl = sim
                    .report
                    .closed_trades
                    .last()
                    .map_or(0, |trade| trade.net_units);
                if pnl <= -sim.report.daily_loss_limit_units || pnl >= sim.report.daily_target_units
                {
                    block_entries_today = true;
                }
            }
        }

        let equity = equity_at(&sim, bar.close);
        sim.equity_peak = sim.equity_peak.max(equity);
        sim.report.max_drawdown_units = sim.report.max_drawdown_units.max(sim.equity_peak - equity);
        if equity - daily_start_equity <= -sim.report.daily_loss_limit_units {
            if !daily_loss_hit_today {
                sim.report.daily_loss_hits += 1;
                daily_loss_hit_today = true;
            }
            block_entries_today = true;
            if sim.position.is_some() {
                sim.forced_exit_next_open = Some(DAILY_LOSS_EXIT);
            }
        }
        if equity - daily_start_equity >= sim.report.daily_target_units {
            if !daily_target_hit_today {
                sim.report.daily_target_hits += 1;
                daily_target_hit_today = true;
            }
            block_entries_today = true;
            if sim.position.is_some() {
                sim.forced_exit_next_open = Some(DAILY_TARGET_EXIT);
            }
        }
        if equity <= starting_cash - sim.report.max_total_loss_units {
            sim.total_loss_stopped = true;
            sim.report.total_loss_limit_hit = true;
        }
    }
    let final_bar = &bars[end - 1];
    if sim.position.is_some() {
        close_position(
            &mut sim,
            final_bar,
            final_bar.close,
            config,
            "sample boundary liquidation at close",
        );
    }
    let final_equity = sim.cash;
    sim.equity_peak = sim.equity_peak.max(equity_at(&sim, final_bar.close));
    sim.report.max_drawdown_units = sim
        .report
        .max_drawdown_units
        .max(sim.equity_peak - final_equity);
    let final_target_hit = final_equity - daily_start_equity >= sim.report.daily_target_units;
    let final_loss_hit = final_equity - daily_start_equity <= -sim.report.daily_loss_limit_units;
    if final_target_hit && !daily_target_hit_today {
        sim.report.daily_target_hits += 1;
    } else if !final_target_hit && daily_target_hit_today {
        sim.report.daily_target_hits = sim.report.daily_target_hits.saturating_sub(1);
    }
    if final_loss_hit && !daily_loss_hit_today {
        sim.report.daily_loss_hits += 1;
    } else if !final_loss_hit && daily_loss_hit_today {
        sim.report.daily_loss_hits = sim.report.daily_loss_hits.saturating_sub(1);
    }
    if final_equity <= starting_cash - sim.report.max_total_loss_units {
        sim.total_loss_stopped = true;
        sim.report.total_loss_limit_hit = true;
    }
    sim.report.end_equity_units = final_equity;
    sim.report.net_units = final_equity - starting_cash;
    if !current_month.is_empty() {
        sim.report
            .monthly_net_units
            .push((current_month, final_equity - month_start_equity));
    }
    sim.report
}

fn enter_position(
    sim: &mut Simulation,
    execution_bar: &PriceBar,
    signal_atr: i64,
    snapshot: &FactorSnapshot,
    active_score: usize,
    config: &BacktestConfig,
) {
    if execution_bar.open <= 0 || sim.cash <= 0 || sim.position.is_some() {
        return;
    }
    let stop_distance = (signal_atr.saturating_mul(STOP_ATR_MULTIPLIER))
        .max(execution_bar.open.saturating_mul(200) / 10_000);
    let risk_budget = bps(config.initial_cash_units, config.trade_risk_bps);
    let per_share_cost = transaction_cost(execution_bar.open, 1, config).saturating_add(
        transaction_cost(execution_bar.open.saturating_sub(stop_distance), 1, config),
    );
    let risk_qty =
        (risk_budget / stop_distance.saturating_add(per_share_cost).max(1)).max(0) as u64;
    let equity = equity_at(sim, execution_bar.open);
    let exposure_cap = bps(equity, config.max_exposure_bps).max(0);
    let exposure_qty = (exposure_cap / execution_bar.open).max(0) as u64;
    let cash_qty = (sim.cash / execution_bar.open).max(0) as u64;
    let qty = risk_qty.min(exposure_qty).min(cash_qty);
    if qty == 0 {
        return;
    }
    let cost = transaction_cost(execution_bar.open, qty, config);
    let position = Position {
        qty,
        entry_price: execution_bar.open,
        stop: execution_bar.open.saturating_sub(stop_distance),
        target: execution_bar
            .open
            .saturating_add(stop_distance.saturating_mul(TARGET_R_MULTIPLIER)),
        entry_cost: cost,
        entry_score: active_score,
        entry_reason: snapshot
            .evidence
            .iter()
            .map(|item| {
                format!(
                    "{}={}{} (threshold {}{}, {})",
                    item.factor.name(),
                    item.value,
                    item.unit,
                    item.threshold,
                    item.unit,
                    if item.passed { "pass" } else { "fail" }
                )
            })
            .collect::<Vec<_>>()
            .join("; "),
        entry_date: execution_bar.date.clone(),
    };
    sim.cash -= execution_bar
        .open
        .saturating_mul(qty as i64)
        .saturating_add(cost);
    sim.report.total_cost_units = sim.report.total_cost_units.saturating_add(cost);
    if sim.report.first_fill_date.is_none() {
        sim.report.first_fill_date = Some(execution_bar.date.clone());
        sim.report.first_fill_price_units = Some(execution_bar.open);
    }
    sim.position = Some(position);
}

fn close_position(
    sim: &mut Simulation,
    bar: &PriceBar,
    exit_price: i64,
    config: &BacktestConfig,
    exit_reason: &str,
) -> i64 {
    let Some(position) = sim.position.take() else {
        return 0;
    };
    let cost = transaction_cost(exit_price, position.qty, config);
    let gross = exit_price
        .saturating_sub(position.entry_price)
        .saturating_mul(position.qty as i64);
    let net = gross
        .saturating_sub(position.entry_cost)
        .saturating_sub(cost);
    sim.cash = sim
        .cash
        .saturating_add(exit_price.saturating_mul(position.qty as i64) - cost);
    sim.report.total_cost_units = sim.report.total_cost_units.saturating_add(cost);
    sim.report.trades += 1;
    if net > 0 {
        sim.report.wins += 1;
    }
    sim.report.max_trade_loss_units = sim.report.max_trade_loss_units.max(net.saturating_neg());
    sim.report.closed_trades.push(TradeRecord {
        entry_date: position.entry_date,
        exit_date: bar.date.clone(),
        qty: position.qty,
        entry_price_units: position.entry_price,
        exit_price_units: exit_price,
        net_units: net,
        entry_score: position.entry_score,
        entry_reason: position.entry_reason,
        exit_reason: exit_reason.to_string(),
    });
    sim.report.win_rate_bps =
        (sim.report.wins as u64).saturating_mul(10_000) / sim.report.trades as u64;
    net
}

fn transaction_cost(price: i64, qty: u64, config: &BacktestConfig) -> i64 {
    bps(
        price.saturating_mul(qty as i64),
        config
            .slippage_bps_per_fill
            .saturating_add(config.commission_bps_per_fill),
    )
}

fn equity_at(sim: &Simulation, mark: i64) -> i64 {
    sim.position.as_ref().map_or(sim.cash, |position| {
        sim.cash
            .saturating_add(mark.saturating_mul(position.qty as i64))
    })
}

fn bps(value: i64, rate_bps: i64) -> i64 {
    value.saturating_mul(rate_bps) / 10_000
}

fn buy_and_hold(
    bars: &[PriceBar],
    start: usize,
    end: usize,
    config: &BacktestConfig,
) -> PeriodReport {
    let start = start.min(bars.len());
    let end = end.min(bars.len());
    let mut report = PeriodReport {
        period: SplitReport::Holdout,
        start_equity_units: config.initial_cash_units,
        daily_target_units: bps(config.initial_cash_units, config.daily_profit_target_bps),
        daily_loss_limit_units: bps(config.initial_cash_units, config.daily_loss_limit_bps),
        max_loss_per_trade_units: bps(config.initial_cash_units, config.trade_risk_bps),
        max_total_loss_units: bps(config.initial_cash_units, config.max_total_drawdown_bps),
        ..PeriodReport::default()
    };
    if start >= end {
        report.end_equity_units = report.start_equity_units;
        return report;
    }
    let first = &bars[start];
    let last = &bars[end - 1];
    report.start_date = first.date.clone();
    report.end_date = last.date.clone();
    report.sessions = end - start;
    report.first_fill_date = Some(first.date.clone());
    report.first_fill_price_units = Some(first.open);
    let budget = bps(config.initial_cash_units, config.max_exposure_bps);
    let qty = (budget / first.open.max(1)).max(0) as u64;
    let entry_cost = transaction_cost(first.open, qty, config);
    let exit_cost = transaction_cost(last.close, qty, config);
    let net = (last.close - first.open)
        .saturating_mul(qty as i64)
        .saturating_sub(entry_cost)
        .saturating_sub(exit_cost);
    report.total_cost_units = entry_cost.saturating_add(exit_cost);
    report.trades = usize::from(qty > 0);
    report.wins = usize::from(qty > 0 && net > 0);
    report.win_rate_bps = (report.wins as u64)
        .saturating_mul(10_000)
        .checked_div(report.trades as u64)
        .unwrap_or(0);
    report.end_equity_units = report.start_equity_units.saturating_add(net);
    report.net_units = net;
    let mut peak = report.start_equity_units;
    for bar in &bars[start..end] {
        let equity = report
            .start_equity_units
            .saturating_sub(first.open.saturating_mul(qty as i64))
            .saturating_sub(entry_cost)
            .saturating_add(bar.close.saturating_mul(qty as i64));
        peak = peak.max(equity);
        report.max_drawdown_units = report.max_drawdown_units.max(peak - equity);
    }
    let mut months = BTreeMap::<String, i64>::new();
    for pair in bars[start..end].windows(2) {
        let change = (pair[1].close - pair[0].close).saturating_mul(qty as i64);
        *months.entry(pair[1].date[..7].to_string()).or_default() += change;
    }
    report.monthly_net_units = months.into_iter().collect();
    report
}

/// Human-readable report content, also used by the CLI and the checked-in result.
pub fn render_report(report: &BacktestReport, config: &BacktestConfig) -> String {
    let mut out = String::new();
    out.push_str("# Dumroo Hackathon 1: five-factor trading report\n\n");
    out.push_str("Product: AAPL common stock · Market: United States · Bars: daily OHLCV\n");
    out.push_str(&format!(
        "Starting paper capital: {} · Daily profit target: {} · Daily loss limit: {} · Planned max loss per trade: {} · Total capital loss limit: {}\n\n",
        dollars(config.initial_cash_units),
        dollars(bps(config.initial_cash_units, config.daily_profit_target_bps)),
        dollars(bps(config.initial_cash_units, config.daily_loss_limit_bps)),
        dollars(bps(config.initial_cash_units, config.trade_risk_bps)),
        dollars(bps(config.initial_cash_units, config.max_total_drawdown_bps)),
    ));
    out.push_str(
        "## Factors\n\n| Factor | Why it is used | Entry vote condition |\n|---|---|---|\n",
    );
    for factor in Factor::ALL {
        out.push_str(&format!(
            "| {} | {} | {} |\n",
            factor.name(),
            factor.why(),
            factor.reason()
        ));
    }
    out.push_str("\nAn entry needs at least 3 of 5 votes. A long position exits after at most 1 vote, at a stop, at a 2R target, or at the sample boundary. Factor inputs use information through the signal day's close. Orders fill at the next session's open. If a daily bar touches both stop and target, the stop is assumed first.\n\n");
    out.push_str("## Cost assumptions\n\nEvery fill pays 5 bps slippage plus 1 bp commission. Cash sizing uses a 1% initial-capital risk budget and a 50% equity exposure cap; the stop distance is the greater of 2× prior 14-session ATR and 2% of the execution open. A gap through a stop can exceed the planned loss cap; this is reported as realized risk rather than hidden.\n\n");
    period_markdown(&mut out, "Development sample", &report.development);
    period_markdown(&mut out, "Unseen final holdout", &report.holdout);
    baseline_markdown(&mut out, &report.holdout_buy_and_hold);
    out.push_str("## Concrete signal examples\n\n");
    if report.decision_examples.is_empty() {
        out.push_str("No factor snapshot was available inside the holdout window.\n\n");
    }
    for example in &report.decision_examples {
        out.push_str(&format!(
            "- **{}** at the {} close ({} votes); next session: {}. Evidence: {}.\n",
            example.action,
            example.date,
            example.score,
            example.next_session,
            evidence_text(&example.evidence),
        ));
    }
    out.push('\n');
    out.push_str("## Closed trade decisions\n\n| Split | Entry → exit | Shares | Entry | Exit | Net | Entry votes and evidence | Exit reason |\n|---|---|---:|---:|---:|---:|---|---|\n");
    for trade in report
        .development
        .closed_trades
        .iter()
        .chain(&report.holdout.closed_trades)
    {
        let split = if report
            .development
            .closed_trades
            .iter()
            .any(|item| std::ptr::eq(item, trade))
        {
            "development"
        } else {
            "holdout"
        };
        out.push_str(&format!(
            "| {split} | {} → {} | {} | {} | {} | {} | {}/5: {} | {} |\n",
            trade.entry_date,
            trade.exit_date,
            trade.qty,
            dollars(trade.entry_price_units),
            dollars(trade.exit_price_units),
            dollars(trade.net_units),
            trade.entry_score,
            trade.entry_reason,
            trade.exit_reason,
        ));
    }
    out.push('\n');
    out.push_str("## Holdout factor ablations\n\nA lower net result after removing a factor is evidence that it helped this holdout under the fixed rules. These are diagnostic comparisons, not a basis for retuning.\n\n| Removed factor | Net without factor | Difference vs all five | Trades | Win rate | Max drawdown | Costs |\n|---|---:|---:|---:|---:|---:|---:|\n");
    for row in &report.ablations {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {:.1}% | {} | {} |\n",
            row.removed.name(),
            dollars(row.net_units),
            dollars(row.net_units - report.holdout.net_units),
            row.trades,
            row.win_rate_bps as f64 / 100.0,
            dollars(row.max_drawdown_units),
            dollars(row.total_cost_units)
        ));
    }
    out.push_str("\n## Development profit by month\n\n| Month | Net after costs |\n|---|---:|\n");
    for (month, net) in &report.development.monthly_net_units {
        out.push_str(&format!("| {month} | {} |\n", dollars(*net)));
    }
    out.push_str("\n## Holdout profit by month\n\n| Month | Net after costs |\n|---|---:|\n");
    for (month, net) in &report.holdout.monthly_net_units {
        out.push_str(&format!("| {month} | {} |\n", dollars(*net)));
    }
    out.push_str("\n## Limits and omissions\n\nThis is a daily-bar paper simulation, not an execution record. Intraday ordering is unknown, spreads are represented by a fixed slippage estimate, and overnight gaps can exceed a stop. The sample CSV is the AAPL subset of `https://raw.githubusercontent.com/plotly/datasets/master/all_stocks_5yr.csv`, with 1,259 sessions from 2013-02-08 through 2018-02-07; the repository has an MIT license, but the CSV's original upstream source is not identified. The fixed holdout begins 2017-02-08; signals use prior data only, and thresholds were not tuned against the holdout. The close-location factor is our own OHLC-derived factor. Dividends, borrow, taxes, and market impact are omitted. The buy-and-hold comparison does not apply the strategy risk stops.\n");
    out
}

fn period_markdown(out: &mut String, title: &str, report: &PeriodReport) {
    out.push_str(&format!("## {title}\n\n"));
    out.push_str(&format!(
        "Dates: {} to {} · Sessions: {} · Net after costs: {} · Wins: {}/{} ({:.1}%) · Peak-to-trough drawdown: {} · Costs: {}\n\n",
        report.start_date,
        report.end_date,
        report.sessions,
        dollars(report.net_units),
        report.wins,
        report.trades,
        report.win_rate_bps as f64 / 100.0,
        dollars(report.max_drawdown_units),
        dollars(report.total_cost_units),
    ));
    out.push_str(&format!(
        "Target checks (close equity): daily profit target {} reached on {} sessions; daily loss limit {} reached on {} sessions; total capital loss limit {} {}. Peak-to-trough drawdown was {}. Largest realized loss on one trade: {}.\n\n",
        dollars(report.daily_target_units), report.daily_target_hits,
        dollars(report.daily_loss_limit_units), report.daily_loss_hits,
        dollars(report.max_total_loss_units),
        if report.total_loss_limit_hit { "was hit" } else { "was not hit" },
        dollars(report.max_drawdown_units),
        dollars(report.max_trade_loss_units),
    ));
}

fn baseline_markdown(out: &mut String, report: &PeriodReport) {
    out.push_str("## Holdout baseline: buy and hold\n\n");
    out.push_str(&format!(
        "Dates: {} to {} · Sessions: {} · Net after costs: {} · One round trip: {} · Peak-to-trough drawdown: {} · Costs: {}\n\nThis comparison uses 50% starting-capital exposure, buys at the first holdout open and sells at the last holdout close. It does not apply the strategy's stops or loss limits.\n\n",
        report.start_date,
        report.end_date,
        report.sessions,
        dollars(report.net_units),
        if report.wins > 0 { "profitable" } else { "not profitable" },
        dollars(report.max_drawdown_units),
        dollars(report.total_cost_units),
    ));
}

fn evidence_text(evidence: &[FactorEvidence]) -> String {
    evidence
        .iter()
        .map(|item| {
            format!(
                "{} {}{} {} {}{}",
                item.factor.name(),
                item.value,
                item.unit,
                item.factor.comparator(),
                item.threshold,
                if item.passed { " pass" } else { " fail" },
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn dollars(units: i64) -> String {
    let negative = units < 0;
    let absolute = units.unsigned_abs();
    let whole = (absolute / PRICE_SCALE as u64).to_string();
    let mut grouped = String::with_capacity(whole.len() + whole.len() / 3);
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    format!(
        "{}${}.{:02}",
        if negative { "-" } else { "" },
        grouped,
        (absolute % PRICE_SCALE as u64) / 100
    )
}
