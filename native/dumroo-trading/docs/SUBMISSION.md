# Dumroo Hackathon 1: five-factor trading system (one page)

Setup: [SETUP.md](SETUP.md). Full backtest report: [backtest-report.md](../results/backtest-report.md). Demo: `./demo.sh`.

## Design

AAPL daily bars, 2013-02-08 to 2018-02-07 (1,259 sessions). Five factors, one vote each: 5-session momentum (recent direction), 20/50-session trend (slower direction), 20-session volatility guard (no new risk in unusually large moves), volume confirmation (participation), and our own close-location factor (a close near the day's high suggests buyers held the range). Buy on 3 of 5; exit on 1 or fewer, a stop, a 2R target or a daily or total limit; otherwise stay out. Signals at a close fill at the next open, with 5 bps slippage and 1 bp commission per fill.

**Targets and limits** on $10,000: daily profit target $100, daily loss limit $100, planned loss per trade $100, total loss limit $1,000, at most 50% of equity in the position.

## Result on the held-out year (2017-02-08 onward)

| | Net after costs | Win rate | Largest drawdown |
|---|---:|---:|---:|
| Strategy | $408.18 | 47.0% (8 of 17) | $342.71 |
| Buy and hold, 50% | $1,064.58 | one trade | $865.26 |

The strategy earned less than buy and hold, with less than half the drawdown. In one-factor-removed runs on the same year, removing any factor lowered the net result; volume confirmation mattered least. These runs are diagnostics, not used to tune.

## Limits, and what was left out and why

- Daily bars cannot show intraday order, so a bar touching stop and target counts as a stop.
- A gap can pass the stop: the largest one-trade loss was $105.64 in the held-out year and $218.89 in development.
- Daily limits act at the next open, not inside the day.
- Development peak-to-trough drawdown reached $1,290.79; the $1,000 limit is measured from starting capital and was not hit.
- One ticker, to keep the test small enough to check by hand. Dividends and taxes (no such fields in the data) and market impact (no order-book data) are left out.
- The holdout was visible while the simulator was checked; no rule was tuned from it.
- The sample comes from the Plotly datasets repository, which does not name its original source.

## AI log

**Used for:** factor definitions, risk rules, tests, documentation and finding a public dataset. **Got wrong, and changed or rejected:** truncated dollar labels; wrong month boundary; a stop-gap test that asserted nothing; a proposal to fetch data at run time (rejected for a checked-in file); monthly rows missing the final liquidation; profit-target exits labelled as loss-limit exits. Full notes: [AI-LOG.md](AI-LOG.md).
