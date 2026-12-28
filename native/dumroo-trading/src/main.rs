use dumroo_trading::{backtest, parse_csv, render_report, BacktestConfig};
use std::env;
use std::fs;
use std::process::ExitCode;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("dumroo-trading: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut data = String::from("data/aapl-2013-2018.csv");
    let mut report_path = String::from("results/backtest-report.md");
    let mut holdout = String::from("2017-02-08");
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        let value = |name: &str, args: &mut std::iter::Skip<std::env::Args>| {
            args.next().ok_or_else(|| format!("{name} needs a value"))
        };
        match arg.as_str() {
            "--data" => data = value("--data", &mut args)?,
            "--report" => report_path = value("--report", &mut args)?,
            "--holdout-start" => holdout = value("--holdout-start", &mut args)?,
            "--help" | "-h" => {
                println!(
                    "dumroo-trading [--data CSV] [--holdout-start YYYY-MM-DD] [--report PATH]"
                );
                println!("Runs an offline AAPL daily OHLCV paper backtest with fixed costs and risk rules.");
                return Ok(());
            }
            unknown => return Err(format!("unknown argument {unknown}")),
        }
    }

    let csv = fs::read_to_string(&data).map_err(|error| format!("cannot read {data}: {error}"))?;
    let bars = parse_csv(&csv, "AAPL")?;
    if bars.len() < 100 {
        return Err(
            "need at least 100 AAPL daily bars for indicators and a meaningful split".into(),
        );
    }
    let split_index = bars
        .iter()
        .position(|bar| bar.date == holdout)
        .ok_or_else(|| format!("holdout date {holdout} is not present in the CSV"))?;
    if split_index <= 50 || split_index >= bars.len() - 1 {
        return Err(
            "holdout must leave at least 50 warm-up/training bars and one test session".into(),
        );
    }
    let config = BacktestConfig {
        holdout_start: Some(holdout.clone()),
        ..BacktestConfig::default()
    };
    let result = backtest(&bars, &config, None);
    let rendered = render_report(&result, &config);
    if report_path == "-" {
        print!("{rendered}");
    } else {
        if let Some(parent) = std::path::Path::new(&report_path).parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|error| format!("cannot create report directory: {error}"))?;
            }
        }
        fs::write(&report_path, &rendered)
            .map_err(|error| format!("cannot write {report_path}: {error}"))?;
        println!("Wrote {report_path}");
    }
    println!(
        "Data: {} rows, {} through {}; development ends {}, blind holdout starts {}.",
        bars.len(),
        bars[0].date,
        bars[bars.len() - 1].date,
        bars[split_index - 1].date,
        holdout
    );
    Ok(())
}
