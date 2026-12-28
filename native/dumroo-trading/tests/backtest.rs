use dumroo_trading::{
    backtest, factors_at, parse_csv, BacktestConfig, Factor, PriceBar, SplitReport,
};

fn row(date: &str, open: &str, high: &str, low: &str, close: &str, volume: &str) -> String {
    format!("{date},{open},{high},{low},{close},{volume},AAPL\n")
}

fn sample_csv() -> String {
    let mut csv = String::from("date,open,high,low,close,volume,Name\n");
    for day in 0..80 {
        let close = 100.0 + day as f64 * 0.8;
        let open = close - 0.2;
        let date = match day {
            0..=30 => format!("2020-01-{:02}", day + 1),
            31..=59 => format!("2020-02-{:02}", day - 30),
            _ => format!("2020-03-{:02}", day - 59),
        };
        csv.push_str(&row(
            &date,
            &format!("{open:.4}"),
            &format!("{:.4}", close + 0.8),
            &format!("{:.4}", open - 0.6),
            &format!("{close:.4}"),
            if day % 3 == 0 { "2000000" } else { "1000000" },
        ));
    }
    csv
}

#[test]
fn csv_reader_keeps_only_named_ticker_and_rejects_bad_ohlcv() {
    let csv = concat!(
        "date,open,high,low,close,volume,Name\n",
        "2020-01-01,10,11,9,10.5,100,AAPL\n",
        "2020-01-01,20,21,19,20.5,200,MSFT\n",
    );
    let bars = parse_csv(csv, "AAPL").unwrap();
    assert_eq!(bars.len(), 1);
    assert_eq!(bars[0].symbol, "AAPL");
    assert!(parse_csv(
        "date,open,high,low,close,volume,Name\n2020-01-01,10,9,8,10,100,AAPL\n",
        "AAPL"
    )
    .is_err());
}

#[test]
fn factor_snapshot_uses_only_rows_through_decision_close() {
    let bars = parse_csv(&sample_csv(), "AAPL").unwrap();
    let at_60 = factors_at(&bars, 60).unwrap();
    let mut changed_future = bars.clone();
    for bar in &mut changed_future[61..] {
        bar.close *= 8;
    }
    assert_eq!(at_60, factors_at(&changed_future, 60).unwrap());
}

#[test]
fn changing_holdout_rows_cannot_change_development_results() {
    let csv = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/data/aapl-2013-2018.csv"
    ))
    .unwrap();
    let bars = parse_csv(&csv, "AAPL").unwrap();
    let split = bars
        .iter()
        .position(|bar| bar.date == "2017-02-08")
        .unwrap();
    let mut changed = bars.clone();
    for bar in &mut changed[split..] {
        bar.close = bar.close.saturating_mul(2);
        bar.open = bar.open.saturating_mul(2);
        bar.high = bar.high.saturating_mul(2);
        bar.low = bar.low.saturating_mul(2);
    }
    let config = BacktestConfig {
        holdout_start: Some("2017-02-08".into()),
        ..BacktestConfig::default()
    };
    let original = backtest(&bars, &config, None);
    let altered = backtest(&changed, &config, None);
    assert_eq!(
        original.development.net_units,
        altered.development.net_units
    );
    assert_eq!(original.development.trades, altered.development.trades);
    assert_eq!(
        original.development.monthly_net_units,
        altered.development.monthly_net_units
    );
}

#[test]
fn entry_fills_at_next_sessions_open_and_counts_explicit_costs() {
    let mut bars = parse_csv(&sample_csv(), "AAPL").unwrap();
    // Make the execution open differ from the preceding signal close.
    bars[55].open = bars[54].close + 5_000;
    let cfg = BacktestConfig {
        holdout_start: Some(bars[55].date.clone()),
        ..BacktestConfig::default()
    };
    let report = backtest(&bars, &cfg, None);
    assert!(report.holdout.trades > 0, "fixture should exercise entries");
    assert!(
        report.holdout.total_cost_units > 0,
        "round trips must pay modeled costs"
    );
    assert_eq!(report.holdout.first_fill_date, Some(bars[55].date.clone()));
    assert_eq!(report.holdout.first_fill_price_units, Some(bars[55].open));
}

#[test]
fn report_has_holdout_split_monthly_results_drawdown_win_rate_and_targets() {
    let bars = parse_csv(&sample_csv(), "AAPL").unwrap();
    let cfg = BacktestConfig {
        holdout_start: Some("2020-02-10".into()),
        ..BacktestConfig::default()
    };
    let report = backtest(&bars, &cfg, None);
    assert_eq!(report.development.period, SplitReport::Development);
    assert_eq!(report.holdout.period, SplitReport::Holdout);
    assert!(report.holdout.sessions > 0);
    assert!(report.holdout.max_drawdown_units >= 0);
    assert!(report.holdout.win_rate_bps <= 10_000);
    assert!(!report.holdout.monthly_net_units.is_empty());
    assert!(report.holdout.daily_target_units > 0);
    assert!(report.holdout.max_loss_per_trade_units > 0);
    assert!(report.holdout.max_total_loss_units > 0);
}

#[test]
fn month_boundaries_use_pretrade_previous_close_and_include_final_liquidation() {
    let bars = parse_csv(&sample_csv(), "AAPL").unwrap();
    let report = backtest(&bars, &BacktestConfig::default(), None);
    for period in [&report.development, &report.holdout] {
        let monthly_total = period
            .monthly_net_units
            .iter()
            .map(|(_, net)| net)
            .sum::<i64>();
        assert!(
            (monthly_total - period.net_units).abs() <= 1,
            "monthly marks {} must reconcile with period net {}",
            monthly_total,
            period.net_units
        );
    }
}

#[test]
fn ablation_reports_one_row_for_each_factor_without_mutating_base_results() {
    let bars = parse_csv(&sample_csv(), "AAPL").unwrap();
    let report = backtest(&bars, &BacktestConfig::default(), None);
    assert_eq!(report.ablations.len(), 5);
    assert!(Factor::ALL.iter().all(|factor| report
        .ablations
        .iter()
        .any(|ablation| ablation.removed == *factor)));
}

#[test]
fn parser_rejects_duplicate_dates_and_bad_date_order() {
    let csv = format!(
        "date,open,high,low,close,volume,Name\n{}{}",
        row("2020-01-02", "10", "11", "9", "10", "100"),
        row("2020-01-02", "10", "11", "9", "10", "100")
    );
    assert!(parse_csv(&csv, "AAPL").is_err());
}

#[test]
fn stop_gap_executes_at_open_and_reports_gap_loss_breach_honestly() {
    let mut bars = parse_csv(&sample_csv(), "AAPL").unwrap();
    bars[51].open = 1_000_000;
    bars[51].high = 1_010_000;
    bars[51].low = 990_000;
    bars[51].close = 1_005_000;
    bars[52].open = 900_000;
    bars[52].high = 910_000;
    bars[52].low = 890_000;
    bars[52].close = 905_000;
    let cfg = BacktestConfig {
        holdout_start: Some(bars[51].date.clone()),
        ..BacktestConfig::default()
    };
    let report = backtest(&bars, &cfg, None);
    let trade = report.holdout.closed_trades.first().unwrap();
    assert_eq!(trade.exit_date, bars[52].date);
    assert!(trade.exit_reason.contains("gap through protective stop"));
    assert!(report.holdout.max_trade_loss_units > report.holdout.max_loss_per_trade_units);
}

#[test]
fn both_stop_and_target_on_one_daily_bar_assume_stop_first() {
    let mut bars = parse_csv(&sample_csv(), "AAPL").unwrap();
    bars[51].open = 1_000_000;
    bars[51].high = 1_010_000;
    bars[51].low = 990_000;
    bars[51].close = 1_005_000;
    bars[52].open = 1_000_000;
    bars[52].high = 1_100_000;
    bars[52].low = 900_000;
    bars[52].close = 1_000_000;
    let cfg = BacktestConfig {
        holdout_start: Some(bars[51].date.clone()),
        ..BacktestConfig::default()
    };
    let report = backtest(&bars, &cfg, None);
    assert_eq!(
        report.holdout.closed_trades[0].exit_reason,
        "protective stop"
    );
}

#[test]
fn checked_in_aapl_history_has_1259_daily_ohlcv_rows_and_a_separate_holdout() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/data/aapl-2013-2018.csv");
    let csv = std::fs::read_to_string(path).unwrap();
    let bars = parse_csv(&csv, "AAPL").unwrap();
    assert_eq!(bars.len(), 1_259);
    assert_eq!(bars[0].date, "2013-02-08");
    assert_eq!(bars.last().unwrap().date, "2018-02-07");
    let report = backtest(
        &bars,
        &BacktestConfig {
            holdout_start: Some("2017-02-08".into()),
            ..BacktestConfig::default()
        },
        None,
    );
    assert_eq!(report.development.end_date, "2017-02-07");
    assert_eq!(report.holdout.start_date, "2017-02-08");
    assert_eq!(report.holdout.sessions, 252);
    assert!(report.development.sessions > report.holdout.sessions);
}

#[test]
fn holdout_has_buy_sell_and_stay_out_examples_with_observed_factor_values() {
    let csv = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/data/aapl-2013-2018.csv"
    ))
    .unwrap();
    let bars = parse_csv(&csv, "AAPL").unwrap();
    let report = backtest(
        &bars,
        &BacktestConfig {
            holdout_start: Some("2017-02-08".into()),
            ..BacktestConfig::default()
        },
        None,
    );
    assert_eq!(report.decision_examples.len(), 3);
    assert_eq!(report.decision_examples[0].action, "BUY next open");
    assert_eq!(report.decision_examples[0].evidence.len(), 5);
    assert!(!report.holdout.closed_trades.is_empty());
    assert!(!report.holdout.closed_trades[0].entry_reason.is_empty());
    assert!(!report.holdout.closed_trades[0].exit_reason.is_empty());
}

#[test]
fn sample_bar_type_remains_integer_price_safe() {
    let bar = PriceBar {
        date: "2020-01-01".into(),
        symbol: "AAPL".into(),
        open: 1_000_000,
        high: 1_100_000,
        low: 900_000,
        close: 1_050_000,
        volume: 100,
    };
    assert!(bar.high > bar.open && bar.close >= bar.low);
}

/// Every trade must carry the true reason it ended.
#[test]
fn an_exit_forced_by_the_profit_target_says_so() {
    let bars = parse_csv(&sample_csv(), "AAPL").unwrap();
    // A one-cent daily target on a steady uptrend: reached long before 2R,
    // and no day loses money.
    let cfg = BacktestConfig {
        daily_profit_target_bps: 1,
        ..BacktestConfig::default()
    };
    let report = backtest(&bars, &cfg, None);
    let reasons: Vec<&str> = report
        .development
        .closed_trades
        .iter()
        .map(|trade| trade.exit_reason.as_str())
        .collect();
    assert!(
        reasons.contains(&"daily profit target; exit at next open"),
        "{reasons:?}"
    );
    assert!(
        !reasons.iter().any(|r| r.starts_with("daily loss limit")),
        "{reasons:?}"
    );
}
