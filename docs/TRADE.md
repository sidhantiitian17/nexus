# TRADE-01 — Deterministic trade-execution core

Neev hai, asli broker nahi. Koi asli paisa, koi asli site nahi —
local fixture venue par proof hai (`nexus trade demo`).

## Kya bana (`native/src/trade.rs`)

- **Order preview**: symbol allowlist, qty cap, limit price lazmi
  (market order nahi — unbounded price = unbounded risk), reference
  price se price-band (integer bps), envelope expiry, cumulative
  notional cap, order-count cap. Saara paisa integer minor units,
  float kahin nahi. Preview id = SHA-256 hash — same order, same id,
  har machine par.
- **Idempotent submit**: `client_order_id` dobara aaye toh venue ko
  dusri baar call hi nahi hota, purani receipt `duplicate:true` ke
  saath wapas. Kill/expiry ke baad bhi duplicate pehle check hota hai.
- **UNKNOWN par reconcile, kabhi resubmit nahi**: ack kho jaye toh
  notional committed rehta hai (fail-closed), `reconcile` sirf status
  probe karta hai. Probe jawab na de toh UNKNOWN hi rehta hai.
  Rejected saabit ho toh notional release.
- **Kill switch**: naye submits `TRADE_KILL_SWITCH` se rukte hain,
  reconcile chalta rehta hai.
- **Dispatch par re-validation**: preview ke baad envelope badla ho
  (dusre order bhar gaye, expiry) toh submit rukta hai.

## Measured (VM 1.5 shared CPU, Chrome 159)

Decision latency, in-process, n=20,000 (`examples/trade-bench.rs`):
preview p50 1.6µs / p99 3.2µs, submit decision p50 110ns,
duplicate p50 80ns, adversarial reject p50 40ns — 20,000/20,000
out-of-envelope orders reject.

Warm browser ops, local stock-form fixture, n=200/op interleaved
(`reports/trade-latency-bench.py`): ping p50 0.06ms, extract 0.43ms,
discover 1.49ms, fill 2.25ms, click 12.4ms (p99 45ms — VM tail).
Idle ping (100ms gap ke baad) p50 0.21ms / p99 0.54ms.
Settled quiet-50 overshoot p50 1.2ms / p99 2.4ms.
Cold navigate 2.5s — cold start ab bhi sabse bada kharcha hai,
prelaunch use critical path se hatata hai.

## Honest limits — HFT sach

- Colocated HFT firms se muqabla laptop/VM se nahi hoga: unka edge
  exchange ke bagal mein server, FPGA, kernel-bypass hai —
  microseconds. Browser DOM click 12ms hai, woh duniya alag hai.
- Hamara edge wahan hai jahan HFT hai hi nahi: ek insaan ke liye
  deterministic, risk-bounded execution — galti par duplicate order
  kabhi nahi, budget se zyada kabhi nahi, UNKNOWN par andha resubmit
  kabhi nahi, kill switch hamesha. Speed yahan "human se hazaar guna
  tez aur kabhi galat nahi" hai, "exchange se tez" nahi.
- ~~TradeBook in-memory~~ TRADE-03 (2026-12-19) mein journal
  persistence aa gaya (neeche). Venue trait hai,
  asli broker adapter nahi; adapter ko client_order_id idempotency
  aur status query dena hoga warna UNKNOWN reconcile safe nahi.
- Reference price caller deta hai; stale reference par band check
  stale hoga. Position/P&L tracking, partial fills, sell-side
  holdings check — sab agle kadam hain.

## TRADE-02 decision-path bottleneck audit (2026-12-19)

Signal se confirm tak har step naapa gaya (local fixture, warm
prelaunch session, n=100, VM 1.5 shared CPU):

| step | p50 pehle | p50 baad |
|---|---|---|
| signal extract | 0.33ms | 0.30ms |
| discover full / delta | 1.22 / 1.18ms | 1.16 / 1.13ms |
| fill | 1.88ms | 1.76ms |
| click (dispatch) | 11.53ms (10.51ms) | 1.94ms (0.98ms) |
| confirm extract | 0.38ms | 0.33ms |
| e2e signal->confirm | 16.64ms | 6.65ms |
| e2e delta path | 15.41ms | 5.52ms |

Bottleneck click dispatch tha (kul ka ~70%): 3 mouse events
sequential CDP roundtrip mein ja rahe the. Fix: `Chrome::call_batch`
pipelining — saare frames pehle, responses id-match karke kram mein,
events/fetch-guard beech mein handle. Policy path sequential rehta
hai (press se pehle hit-check lazmi). keyDown+keyUp bhi pipeline.

Preview/submit decision ns-us hai (TRADE-01 bench) — bottleneck
kabhi nahi tha. Cold navigate ~1.6-2.7s hai; prelaunch use decision
path se bahar rakhta hai. Model call ka samay Nexus ke bahar hai —
use hatane ka raasta pre-authorized program/workflow hai, har step
par model nahi. VM tails noisy hain (shared CPU); laptop par
numbers behtar honge. Asli broker/paisa ab bhi nahi chhua gaya.

## TRADE-03 journal persistence (2026-12-19)

`TradeBook::open_journaled(envelope, path)` — append-only JSONL
journal, 0600, symlink/loose-perms refuse, hash-chained records
(header envelope-bound / intent / result / reconciled / kill).

- **INTENT fsync dispatch se pehle**: journal write fail = order
  bheja hi nahi (`TRADE_JOURNAL_IO`, venue submits 0, test-proof).
- **Crash dispatch ke baad, RESULT se pehle** = recovery par
  UNKNOWN, notional committed, duplicate submit wahi UNKNOWN
  lautata hai, reconcile sirf probe — resubmit kabhi nahi.
- RESULT journal na ho paaye toh receipt UNKNOWN (error nahi —
  error naye id par retry uksa sakta hai, wahi duplicate ka raasta).
- Torn final line (crash mid-append) truncate+ignore — woh dispatch
  hua hi nahi tha; beech ki corruption/tamper hash-chain se
  `TRADE_JOURNAL_CORRUPT`, envelope badla toh
  `TRADE_JOURNAL_ENVELOPE_MISMATCH`, kill restart ke baad bhi.
  Append fail ke baad woh process phir kabhi append nahi karta
  (torn tail par chipakne ka risk), reopen karke resume.
- Proof cross-process (`nexus trade journal-submit|journal-recover`,
  local file venue, asli paisa nahi): process1 ack-lost UNKNOWN,
  process2 recovered UNKNOWN + duplicate bina dispatch + reconcile
  FILLED, process3 bhi venue submits kul 1 — 8/8
  (`reports/baseline-logs/trade-journal-01.json`).
- Numbers (VM 1.5 shared CPU, release, n=200 x3): journaled submit
  (2 fsync samet) p50 15.8-16.5us p99 25.7-31.3us, 553B/order,
  401-record replay 1.51-1.56ms. Caveat: VM disk par fsync sasta ho
  sakta hai (virtualised), laptop SSD par number alag hoga — order
  of magnitude wahi, daava sirf itna ki journal decision path ko
  millisecond duniya mein nahi dhakelta.
- Limits: journal compaction nahi (553B/order badhta rahega);
  fsync parent-dir sirf creation par. Single-writer lock TRADE-06
  mein band hua (neeche).

## TRADE-04 paper trading mode (2026-12-19)

Asli paisa test (Rs 100) se pehle ka kadam: poora order flow nakli
paise par. `PaperBook` (`native/src/trade.rs`) + CLI
`nexus trade paper demo|open|submit|reconcile|status|kill`.

- **Structural guarantee, flag nahi**: `PaperBook::submit`/`reconcile`
  koi executor lete hi nahi; paper venue private hai, usmein
  network/file/process code hai hi nahi (sirf HashMap + fill niyam).
  Paper order ke paas asli venue tak jaane ka raasta API mein maujood
  hi nahi. Defence-in-depth: core paper book ko bahari executor aur
  real book ko paper venue — dono refuse karta hai
  (`TRADE_PAPER_BOOK_REAL_VENUE` / `TRADE_REAL_BOOK_PAPER_VENUE`).
- **Mode confusion namumkin, teen paratein**: (1) paper journal ka
  namespace `*.paper.journal` lazmi, real book use kholta hi nahi;
  (2) journal header + har intent mode-bound (hash chain ke andar),
  naam badal kar cross-open bhi `TRADE_JOURNAL_MODE_MISMATCH`;
  (3) preview/receipt par mode stamp, preview hash mein mode bandha —
  paper preview real book mein `TRADE_MODE_MISMATCH`, venue tak baat
  jaati hi nahi. Har paper output par `mode:PAPER, realMoney:false`.
  Purane TRADE-03 journal (mode absent) REAL maane jaate hain.
- **Nakli khata**: starting balance + wahi risk envelope journal
  header mein bandhe (config badla toh `TRADE_PAPER_CONFIG_MISMATCH`).
  Buy available cash (cash − reserved) se, sell position se bandha
  (short nahi). Marketable limit reference price par fill (price
  improvement, limit se kharab kabhi nahi); non-marketable
  `REJECTED` + `PAPER_LIMIT_NOT_MARKETABLE` (resting book v1 mein
  nahi, jhootha fill kabhi nahi). Sell par cost-basis proportional,
  realised P&L integer paise mein.
- **UNKNOWN/kill/journal poora**: ack khoye toh buy ka cash / sell ke
  shares reserved rehte hain (dobara kharch/bikri nahi), duplicate
  bina dispatch, reconcile sirf probe — paper outcome deterministic
  hai isliye crash ke baad reconcile journal intent se jawab banata
  hai, venue file nahi chahiye. Kill switch paper mein bhi, restart
  ke baad bhi; reconcile kill ke bawjud chalta hai. Live/reconcile/
  replay teeno ek hi `paper_settle` chalate hain, isliye recovery
  khata bilkul live jaisa banta hai.
- CLI journaled commands config har baar lete hain
  (since 2026-12-22 refused, `TRADE_CALC_REQUIRED`: an order comes only from a
  checked plan, see TRADE-RUN.md)
  (`paper submit <journal.paper.journal> <config.json> <order.json>`,
  order mein `referencePriceMinor`, `now` optional = unix samay) taaki
  galat journal/config jodi refuse ho.
- Honest limits: reference price caller deta hai (asli market feed
  abhi nahi — stale reference par fill bhi stale); partial fills,
  resting limit orders, short selling, charges/taxes/slippage model
  nahi hai; journal single-writer lock TRADE-06 wala hai. Paper
  munafa asli munafe ka saboot nahi hai — yeh sirf flow, risk aur
  recovery ki kasauti hai.

## TRADE-05 — Deterministic strategy setup (paper)

Trading-firm jaisa khud-decide setup, ghara code mein bandha:
user amount deta hai, plan plain Hinglish mein dikhta hai
(`TradePlan::plain_text`), ek approval (plan_id hash-binding,
dusri approval error), uske baad deterministic workflows paper
mode mein chalte hain. CLI: `nexus trade strategy demo`.

- **Model sirf workflow chunta hai.** Trigger schema-bandha JSON
  hai (`workflow`, `symbol`, `confidenceBps`, `signalObservedAt`,
  `deny_unknown_fields`) — qty/side/price jaisa order field aaya
  toh poora trigger reject. Unknown workflow, universe se bahar
  symbol, confidence 5000–10000 bps se bahar, 5s se purana signal
  — sab reject, aur har reject hash-chained journal mein likha
  jaata hai. Order model kabhi seedha nahi deta.
- **Decision engine deterministic hai.** Prefed workflows:
  momentum, mean-reversion, breakout, risk-off. Sizing amount ke
  tier se (25/35/50%), limit price buy reference +100bps, sell/exit -1000bps slippage tolerance (gym blind-driver finding: tang sell limit crash exit phansa deti thi), stop-loss
  aur max-loss floor workflow se upar. Same input = same
  decision + same `decision_id`, har faisle ke reason codes
  (MOMENTUM_CONFIRMED, STOP_LOSS, MAX_LOSS_FLOOR, ...).
- **Execution sirf PaperBook par** — asli venue tak raasta API
  mein hai hi nahi. Kill switch naye order rokta hai.
- Signal-to-decision latency (guard parse + decide, release,
  n=100k, VM): p50 ~3.5us, p99 ~6.1us.

Imaandaar limits: signal abhi caller deta hai (asli market feed
nahi), strategy
quality par koi daava nahi — ye ghara + determinism ka saboot
hai, munafe ka nahi. Asli paisa/account kahin nahi chhua.

## TRADE-06 journal single-writer lock (2026-12-19)

TRADE-03/04 ka khula limit band: do book/process ek hi journal
khol lein toh dono apni seq/hash state se append karte — chain
phat ti aur duplicate order ka raasta khulta.

- Open par exclusive flock (std `File::try_lock`, nayi dependency
  nahi) replay se **pehle** liya jaata hai, book ki poori zindagi
  held rehta hai; dusra writer `TRADE_JOURNAL_LOCKED` se
  fail-closed refuse (real + paper, ek hi mechanism).
- Lock OS ke paas hai, file mein nahi: crash par process ke saath
  gaya, stale lock recovery ko kabhi nahi rokta. Create-or-open ek
  hi open mein (`O_NOFOLLOW` symlink race bhi band), replay lock
  wali file se hi padhta hai, khaali file = header kabhi likha hi
  nahi (crash create ke turant baad) toh naya journal banta hai.
- Append se pehle path ki inode identity lock wali file se
  milti hai: journal path replace/rename ho gaya toh
  `TRADE_JOURNAL_IO`, dispatch band, intent ajnabi file mein
  kabhi nahi.
- Proof: RED pehle (dusra open khul raha tha, replaced path par
  dispatch ho raha tha), GREEN 2 naye tests, mutation (lock band)
  par test FAIL, restore par hash wahi. Cross-process asal binary
  (`reports/trade-journal-lock-proof.py`): bahari process flock
  rakhe toh `journal-recover` `TRADE_JOURNAL_LOCKED`, venue
  submits 1 hi raha, lock chhutte hi recover+duplicate+reconcile
  pehle jaisa — 5/5 (`reports/baseline-logs/trade-journal-lock-01.json`).
- Honest limits: flock advisory hai — lock na lene wala bahari
  process file phir bhi likh sakta hai (hash chain pakdega, rokega
  nahi); NFS jaise network FS par flock semantics alag ho sakte
  hain (journal local disk ke liye hai); journal compaction ab
  bhi nahi.

## TRADE-08 strategy session journal persistence (2026-12-19)

TRADE-05/07 ka khula limit band: strategy session crash/restart
par approval, pending order, marks aur audit kho deta tha —
pending fill gayab, equity mark-na-hone se jhoothi (fail-closed
0), dusri approval ka raasta khula.

- `StrategySession::open_journaled(plan, path)`: path
  `*.strategy.paper.journal` lazmi (`STRATEGY_JOURNAL_NAMESPACE`),
  header plan ke pure fields + planId se bandha (plan badla toh
  `STRATEGY_JOURNAL_PLAN_MISMATCH`), 0600, symlink/loose-perms
  refuse, replay se pehle exclusive flock (dusra writer
  `STRATEGY_JOURNAL_LOCKED`), append se pehle inode identity,
  hash-chained records fsync ke saath, torn final line truncate,
  beech corruption/tamper `STRATEGY_JOURNAL_CORRUPT`.
- Har mutating op journal mein: approved, mark, trigger,
  order_queued (poora order + orderSeq), pending_settled
  (order + reference + nateeja), pending_expired, kill, aur
  har reject audit. Journal likhna fail = session broken,
  aage ke op `STRATEGY_JOURNAL_IO`, reopen karke aakhri durable
  state se resume; kill journal fail par bhi in-memory lagta
  hai aur Err milta hai.
- Replay: approval/marks/pending/orderSeq/audit wapas; fills
  PaperBook par deterministic preview+submit dobara chala kar
  record ke fill/reject se milaye jaate hain — na mile toh
  corrupt refuse. Paper fill ka bahari asar nahi, isliye
  settled-record fsync se pehle crash = pending wapas, agle
  tick par settle; duplicate bahari order ka sawaal nahi.
  Queue-record fsync ke baad crash (caller ko jawab nahi mila)
  = pending durable, agla tick settle karega; wahi trigger
  dobara bhejne par pending-exists guard dusra order rokta hai.
- CLI cross-process: `nexus trade strategy journal <path>
  status|approve --plan-id <id>|queue|settle|kill`, har step
  alag process. Plan journal header se aata hai (hash-chain
  verify ke saath), isliye `trade setup --journal ...` se bana
  journal yahin khulta hai — kill switch hamesha reachable.
  Approval explicit hai: `queue` khud approval kabhi nahi deta
  (bina approval `STRATEGY_NOT_APPROVED`, journal hai hi nahi
  toh `STRATEGY_JOURNAL_NOT_FOUND`, file banti bhi nahi);
  approval sirf `approve --plan-id <sahi id>` se, dusri kabhi
  nahi. Queue/settle ka signal fixture hai (output mein
  `signal: FIXTURE`), samay asal ghadi taaki expiry fail-closed
  rahe. Proof `reports/strategy-journal-proof.py` 11/11:
  setup (bina approve) → queue refuse → approve → queue
  pending=1 → settle fill 999 cash 7003 → status equity 10000
  pos 3 → dusri approval refuse → kill durable, journal 0600.
- Honest limits: journal compaction nahi; flock advisory hai;
  mark har tick par fsync hai (live feed par tick-rate ke
  hisaab se batching sochna padega); asli Dhan feed/adapter
  ab bhi nahi, signal caller deta hai. Asli paisa/account
  kahin nahi chhua.
