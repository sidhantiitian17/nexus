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
- TradeBook abhi in-memory hai — process crash par journal recovery
  nahi (paybridge/outbox pattern se agla kadam). Venue trait hai,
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
