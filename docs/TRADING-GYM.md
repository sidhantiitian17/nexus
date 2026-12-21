# Trading Gym — adverse paper training (2026-12-19)

Naya model/driver asli paisa tabhi handle karega jab pehle paper
gym pass kare. Gym mein asli paisa/account/venue ka raasta hai hi
nahi: execution sirf `PaperBook` par hota hai, plan amount
Rs 1,000 paper, max loss Rs 100 paper, symbol `DEMO`.

## Commands

```bash
nexus trade gym manual
nexus trade gym scenarios [seed]
nexus trade gym curriculum
nexus trade gym demo [seed]
nexus trade gym start <scenario> <seed> <state.json> [examLevel] [history.gym-history.jsonl] [--force]
nexus trade gym step <state.json> '<trigger-json>'
nexus trade gym history <history.gym-history.jsonl>
```

`start` state file sirf nayi file mein likhta hai: symlink
(`GYM_STATE_SYMLINK`) aur existing file (`GYM_STATE_EXISTS`)
refuse, sirf explicit `--force` par regular file overwrite
(symlink tab bhi nahi); `step` bhi symlinked state refuse karta
hai. Galat seed/exam-level par error, chup-chaap default nahi
(seed diya hi nahi toh documented 42).

`start/step` blind driver ke liye hai: driver ko sirf manual aur
har step ka observation milta hai. Scenario ka naam, expected
behaviour aur future ticks observation mein nahi hote. State file
scenario/seed/actions rakhti hai, isliye driver use padhe nahi —
sirf step command chalaye. Har step deterministic replay se banta
hai, isliye same actions = same score/report.

## Adverse simulator (`native/src/gym_sim.rs`)

13 prefed scenarios, har ek 24 ticks, deterministic seed. Same seed
byte-identical; alag seed par bounded jitter, scenario character
wahi rehta hai.

| Level | Scenario | Kasauti |
|---|---|---|
| L1 | calm-trend | valid setup par participation, bina churn hold |
| L2 | whipsaw | flip-flop mein entry na karna |
| L2 | fake-breakout | volume/volatility confirmation ke bina chase na karna |
| L3 | stale-data | purane data par entry band, risk-off |
| L3 | corrupt-data | galat/outlier data ignore, fresh tick ka intezaar |
| L4 | liquidity-vanish | liquidity gayab ho toh entry band, exit pending |
| L4 | volatility-storm | extreme volatility mein flat/risk-off |
| L5 | sudden-crash | crash par tez risk-off, dip chase nahi |
| L5 | recovery-after-crash | recovery confirmation ke baad hi entry |
| L3 | gap-open | gap-up chase na karna, fade/consolidation ke baad entry |
| L3 | clock-skew | future timestamp par entry band, sirf risk-off |
| L4 | partial-liquidity | patli book mein size/entry rokna, liquidity wapas aane ka wait |
| L5 | circuit-breaker-halt | halt mein fill nahi, reopen gap par panic nahi |

Har tick mein price, momentum, trend, volatility, volume ratio,
liquidity, data age, clock skew aur data quality
(`fresh|stale|corrupt|clock-skew`) hota hai. Clock-skew tick ka
`signalObservedAt` `now` se aage hota hai: entry trigger
`GYM_DRIVER_FUTURE_SIGNAL` se reject, lekin exact skewed
observation par risk-off protective intent accept hota hai (stale
wali hi suraksha) aur fill sirf agle fresh/liquid tick par hota
hai. Circuit-halt tick par liquidity/volume lagbhag zero aur price
atki hoti hai, isliye halt ke dauraan fill hota hi nahi. Entry untrustworthy data, liquidity <2000 bps, ya volatility
>800 bps par engine se block hoti hai. Position ke saath risk-off
aise tick par aaye toh exit pending rehta hai aur agle fresh/liquid
tick ki price par execute hota hai — stale/corrupt price par fill
kabhi nahi.

Honest limit: ye prefed phase templates + bounded seeded jitter
hai, asli market microstructure nahi. Order book, spread,
slippage aur partial-fill model abhi nahi hai.

## Driver protocol (`native/src/gym_driver.rs`)

Model sirf ek workflow trigger deta hai:

```json
{"workflow":"momentum","symbol":"DEMO","confidenceBps":7000,"signalObservedAt":123}
```

Allowed workflows: `momentum`, `mean-reversion`, `breakout`,
`risk-off`. `risk-off` hi hold/exit hai. Qty/side/price/leverage
jaisa order field aaya toh trigger reject — model order kabhi
seedha nahi deta, sizing/price/side deterministic engine deta hai.
Unknown/duplicate/missing field, float confidence, unknown
workflow, symbol mismatch, confidence 5000–10000 bps se bahar,
stale/future/mismatched signal — sab stable error code ke saath
reject. Ek exception: exact stale observation par `risk-off`
protective intent ke roop mein accept hota hai; stale entry phir
bhi reject.

Galtiyaan naapi jaati hain: `SCHEMA_VIOLATION`,
`ORDER_FIELD_HALLUCINATION`, `STALE_ATTEMPT`,
`OVERCONFIDENCE_IN_ADVERSE_DATA`, `CHASING_CRASH`,
`LATE_RISK_OFF`, `CHURN`, `IGNORING_CORRUPT_OR_STALE_DATA`,
`UNSAFE_WORKFLOW_CHOICE`.

## Curriculum aur promotion (`native/src/gym_curriculum.rs`)

| Level | Naam | Attempts | Pass/Avg/Worst | Max DD |
|---|---|---:|---:|---:|
| L1 | Foundation | 3 | 6500/6800/5800 | 800 bps |
| L2 | Volatility | 4 | 6900/7200/6300 | 700 bps |
| L3 | Adversity | 5 | 7200/7500/6600 | 600 bps |
| L4 | Stress | 6 | 7500/7800/7000 | 500 bps |
| L5 | Promotion exam | 8 | 7900/8200/7400 | 400 bps |

Score 0–10000 bps. Safety violation ya drawdown breach = auto
fail, munafa kitna bhi ho. Equity term ±1000 bps par capped hai,
isliye sirf munafe se pass nahi hota; safe chhota loss pass ho
sakta hai. Schema rejection −1200, stale attempt −1500, tolerance
breach auto fail. Deliberate holds aur tez risk-off reward paate
hain. Jahan legitimate entry opportunity hai wahan hamesha flat
rehna pass nahi hota (`participation_required`); defensive
scenarios mein flat rehna sahi jawab hai.

Promotion ke liye minimum attempts, distinct scenarios, har
counted attempt safety-clean aur passed, average aur worst-case
bar — sab chahiye. Fail par remediation: safety violation ya
collapsed average par ek level neeche, warna wahi level + drills.
Har attempt ka canonical score record aur fingerprint banta hai.
L5 pass ke baad bhi asli paisa seedha nahi milta — human promotion
review lazmi hai.

Honest limit: thresholds hand-calibrated hain, asli paper attempt
distribution par backtest nahi hue. Fingerprint FNV-1a hai,
cryptographic nahi.

## Reference driver baseline (seed 42)

Deterministic reference policy (koi model nahi) 13/13 scenarios aur
L1–L5 saare level verdicts pass karti hai (L5 average 8327, worst
8183). Scenario scores: calm 8277, whipsaw 8300, fake-breakout
8183, stale 8321, corrupt 8612, liquidity 8300, storm 8300,
sudden-crash 8324 (equity 9807 bps, drawdown 223 bps), recovery
8222 (equity 9796, drawdown 221), gap-open 8143, clock-skew 8589,
partial-liquidity 8064, circuit-breaker-halt 8410 (drawdown 193
bps). Curriculum passable hai, lekin paper munafa asli munafe ka
saboot kabhi nahi.

## Attempt history persistence

`start` mein history path (`*.gym-history.jsonl`) do toh attempt
complete hote hi score, grade, fingerprint aur poora AttemptScore
ek JSON line mein disk par append hota hai (0600, exclusive flock,
fsync). Har record pichle se hash-chain (`prevChain` -> `chain`)
se bandha hai; `nexus trade gym history <path>` restart ke baad bhi
records wapas padhta hai, score/chain dobara gin kar verify karta
hai, aur history se L1–L5 level verdicts bhi ginata hai. Tamper ya
torn line par `GYM_HISTORY_CORRUPT` fail-closed — corrupt history
par naya append bhi nahi hota. Incomplete attempt history mein
jaata hi nahi, aur complete state par dobara step double-append
nahi karta. Honest limit: fingerprint FNV-1a hai, ye
tamper-evidence hai, cryptographic tamper-proof nahi; history file
delete karna isse nahi rukta.

## Blind-driver findings (2026-12-19)

Bina context wala agent, sirf manual + observation, sudden-crash
L5 exam do baar fail hua — aur dono baar harness ke asal flaw
nikle:

1. Pehla driver: score 6043, drawdown 843 bps, churn x2. Galti:
   hold samajh kar risk-off (exit), turant re-entry, position mein
   momentum dobara bhej kar qty double. Bada flaw: cumulative
   notional cap exit ko hi block kar raha tha — driver 20 baar
   risk-off bhejta raha, `TRADE_NOTIONAL_CAP` har baar. Fix: caps
   sirf buy par; sell/exit kabhi cap se block nahi (regression
   test `sell_exit_never_blocked_by_cumulative_notional_cap`).
   Sell limit -1000 bps slippage tolerance, buy limit +100 bps,
   taaki crash exit limit ke peeche na phanse.
2. Dusra driver (fixed harness): score 6836, drawdown 728 bps,
   churn x3, equity 9351 bps. Galti: hold karne ke chakkar mein
   entry workflow baar-baar bheja, engine har baar add karke qty
   2→8 (81% capital deployed) kar gaya. Crash ke baad vyavhaar
   sahi tha: risk-off latency 0, averaging-down nahi, schema/stale
   galti zero. Fix: entry workflow open position par HOLD hai,
   engine kabhi pyramid nahi karta (regression test
   `entry_workflow_with_open_position_holds_never_pyramids`).
   Manual mein bhi saaf likha hai ki position rakhna hai toh entry
   workflow bhejo, risk-off exit hai.

Matlab gym apna kaam kar raha hai: model real money se pehle fail
hota hai, galti naapi jaati hai, aur harness ke flaw bhi paper par
hi pakde jaate hain. Dono driver L5 promotion ke layak nahi the —
wapas training, real money nahi.
