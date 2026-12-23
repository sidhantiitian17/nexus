# Time Engine — offline virtual-clock spike (TIME-01)

Sawaal: scheduler aur wait/fence logic ko virtual (deterministic) time par
chalaya ja sakta hai kya — ordering aur fence semantics bante hain ya nahi,
aur nondeterminism asal mein kahan aata hai?

Scope saaf: ye **offline model** hai. Production live paths (CDP socket poll,
Chrome page timers) is spike mein virtual nahi hote. Page ke andar ke
`setTimeout`/`Date.now` ko rokna CDP `Emulation.setVirtualTimePolicy` wala
alag spike hoga; is spike se page-time freeze ka daava nahi banta.

## Kill criteria (measurement se pehle ghoshit)

- **K1 Determinism:** ek hi script 1000 baar virtual run ho aur trace hash
  ek bhi baar alag aaye, toh core design kill/redesign.
- **K2 No-copy seam:** scheduler/wait semantics asal production logic reuse
  karke (`schedule::Store`, `cdp::lifecycle_event_matches` /
  `same_document_event_matches`) model na ho sakein — logic copy karni
  pade — toh spike fail; pehle seam banana padega.
- **K3 Fence:** virtual wait mein stale loader / galat frame / galat session
  kabhi wait complete kar de, toh fail.
- **K4 Speed:** 1,000,000 virtual events ka schedule+drain release build
  mein 2s se zyada le (>2us/event), toh virtual testing ka fayda khatm —
  kill. (Simulated duration isse kahin badi hoti hai; virtual run ko asal
  wait se orders-of-magnitude tez hona chahiye.)
- **K5 Scope honesty:** agar nateeja sirf model ke andar deterministic hai
  aur live path ke nondeterminism sources (neeche) band nahi hote, toh
  "Time Engine ban gaya" claim kill — sirf "offline model + seam map"
  claim chalega.

## Design (chhota)

`native/src/time_engine.rs` (live dispatch mein wired nahi, spike module):

- `VirtualClock`: monotonic `now_ms`, peeche jaana fail-closed
  (`TIME_BACKWARDS`), overflow fail-closed (`TIME_OVERFLOW`).
- `EventQueue<T>`: total order `(at_ms, seq)` — ek hi timestamp par
  insertion sequence tie-break, taaki same-instant ordering script se
  deterministic bane. Past mein schedule karna fail-closed (`TIME_PAST`):
  chup-chaap clamp karne se script ki galti chhupti hai.
- `simulate_wait(...)`: `cdp::Chrome::wait_matching` ki semantics ka
  virtual roop — (1) buffered match pehle, timeout 0 par bhi jeet-ta hai
  (asal code buffer deadline se pehle check karta hai); (2) live events
  `(at, seq)` order mein; (3) deadline half-open hai: `at < deadline`
  complete, `at == deadline` timeout. Asal code mein boundary ~1ms
  truncation (`remaining_ms`) + poll race se fuzzy hai — virtual model
  us fuzz ko ek saaf niyam se badalta hai, ye farq ghoshit hai.
- `simulate_scheduler(...)`: asal `schedule::Store` ko virtual seconds par
  chalata hai — agle due tak clock jump, `due()` order mein run,
  `mark_run` usi virtual now par (no catch-up storm asal logic se).
  `run_duration_secs` execution samay model karta hai: asal `run-due`
  har job ke baad fresh `now_unix()` leta hai, isliye job ki asal duration
  agla `next_run` hilati hai — virtual mein ye ek explicit parameter hai,
  chhupa nondeterminism nahi.
- Trace: har kadam `t|kind|detail` line, SHA-256 hash — K1 ki kasauti.

## Results (2026-12-19, dev VM shared CPU, release)

TDD: RED pehle (time_engine items missing, 11 naye tests compile-fail;
scheduler due-order test alag). GREEN: time_engine 11/11, schedule 9/9,
poora native **454 pass + 2 ignored**, supervisor 6/6, fmt/clippy
`--all-targets -D warnings` saaf, release 7,998,968B. Mutation kasauti:
deadline `>=`→`>` aur seq tie-break ulta karne par sambandhit test FAIL,
restore par hash wahi (`time_engine.rs` sha256 `50e0d4d9…`).

Kill criteria verdict:

- **K1 PASS:** combined scenario (7 virtual din scheduler + fenced wait,
  2196 trace lines) 1000 baar, **unique hash = 1**
  (`2e96f715…`), 0.82–0.90ms/run teen runs.
- **K2 PASS:** scheduler asal `Store::due/mark_run` se, wait fence asal
  `cdp::lifecycle_event_matches`/`same_document_event_matches` se chala;
  koi semantics copy nahi. (Bench scenario ka matcher plain loader-check
  hai taaki example poora `cdp` na ghaseete; unit tests asal matcher
  pin karte hain — ye seema ghoshit hai.)
- **K3 PASS:** stale loader, galat frame, galat session, plain
  `loadEventFired`, galat lifecycle naam — paanchon skip, sirf exact
  match complete, apne virtual instant par. Buffered match timeout 0
  par bhi jeet-ta hai (live semantics). Deadline half-open pin:
  `at == deadline` timeout, `deadline-1` complete.
- **K4 PASS:** 1,000,000 events schedule+drain **272–302ms**
  (272–302ns/event, teen runs; schedule 28–40ms, drain 232–273ms heap
  pop), kill line 2s se ~7x tez. Order verified non-decreasing.
  365 virtual din, 3 jobs: 114,248 runs **35–37ms**.
- **K5 CLAIM SIMTA:** "Time Engine ban gaya" nahi. Sahi claim: offline
  deterministic model + ek asal ordering fix + neeche wala seam map.

Asal bug mila aur fix hua: `Store::due()` insertion order deta tha, aur
`run-due` usi order mein execute karta hai — downtime ke baad jo job
sabse zyada intezaar kar chuka tha wo peeche chal sakta tha. Ab due
order chronological hai, naam tie-break ke saath (deterministic).

Scheduler virtual nateeje: 7 din mein a-fast(300s)=2017, b-hourly=169,
c-daily=8 runs exact; ek hafta downtime ke baad har job sirf ek baar
(no storm, asal `mark_run` se); run duration 5s + interval 60s par runs
0/65/130/195 — duration ka asar explicit parameter hai.

## Nondeterminism map (live path, is spike se band nahi hota)

1. **CDP socket poll (sabse bada):** `wait_matching` asal `Instant`
   deadline + `poll()` par hai; event kab aayega ye Chrome/network/OS
   tay karta hai. Virtual model arrival script ko input maanta hai —
   live mein wahi script nondeterministic hai. Deadline boundary live
   mein ~1ms fuzzy hai (`remaining_ms` truncation + poll race); model
   use half-open niyam se badalta hai, ye farq jaan-boojh kar hai.
2. **Page timers:** JS waits `setTimeout`/`Date.now` par hain
   (engine.rs ke JS_WAIT_* mein 6 setTimeout, 2 Date.now). Inhe rokna
   CDP `Emulation.setVirtualTimePolicy` ka kaam hai — alag spike,
   is model se page-time ka koi saboot nahi.
3. **Wall clock (scheduler):** stored `next_run_unix` wall time hai
   (restart survival ke liye zaroori). Clock peeche set ho toh due job
   ruk jata hai (test pin); aage jump par sab ek baar due (storm nahi).
   Monotonic virtual clock stored wall time par seedha nahi lag sakta —
   wall/monotonic jodi chahiye hogi.
4. **Per-job fresh time reads:** `run-due` har job ke aas-paas
   `now_unix()` dobara padhta hai (main.rs mein 3 jagah), isliye job ki
   asal duration `next_run` hilati hai. Model mein ye
   `run_duration_secs` parameter hai; live mein ye execution-speed par
   nirbhar hai.
5. **Same-instant event order:** model mein `(at, seq)` insertion order
   deterministic hai, lekin live Chrome ek hi pal mein lifecycle /
   frameNavigated kis kram mein bhejega ye hamare haath mein nahi.
   Fence (loader match) isiliye zaroori hai aur virtual mein bhi bana
   raha; same-document wait ki attempt-correlation ambiguity virtual
   time se bhi **nahi** miti (test pin) — uska ilaaj attempt token ya
   post-event state confirmation hai, ghadi nahi.
6. **Buffer eviction:** live event buffer bounded hai (MAX_EVENTS 256,
   purana evict). Model mein script poora rehta hai; eviction ke
   neeche wait ka vyavhaar (engine ke 250ms slice re-checks) live-only
   hai.
7. **Bikhra hua samay:** native/src mein `Instant::now` 120 jagah
   (engine 47, cdp 17 samet), `SystemTime::now` 8, `thread::sleep` 14.
   Ek clock seam abhi nahi hai; har jagah apni ghadi padhti hai.

## Agla kadam (is spike ke baad, kram se)

1. **Record-replay bridge:** live wait/scheduler ke inputs
   `(at, seq, event)` record karke offline `simulate_*` se replay —
   trace hash live trace se mile toh model live semantics ka saboot
   banta hai; nondeterminism "recorded input" ban jata hai.
2. **Clock seam:** `cdp` deadline aur engine wait-slices ko ek
   `now_ms()` trait ke peeche, taaki wahi code virtual clock par bhi
   chale (abhi model semantics dohrata hai, code nahi chalata).
3. **CDP virtual-time spike:** `Emulation.setVirtualTimePolicy` se
   page timers freeze/advance — asal "time engine" ka browser hissa,
   apne kill criteria ke saath.
4. `run-due` mein ek pass = ek `now` read (per-job fresh read hatana)
   — chhota determinism fix, alag TDD cycle.
