# COLD-04 — fixed phase harness + nonnegative residual gate; font-seed hardening

Claude order + Dot verdict (2026-12-21 Slack): cold start pehle —
1) COLD-04 phase harness residual gate ke saath, 2) font-seed
hardening (bounded, atomic, self-heal), 3) Condition F full
Chrome delta gates, 4) extract/redaction canary, 5) sealed blind
rerun. Yeh slice sirf 1+2 hai. Release gate FAIL barkarar; 4+5 ke
bina koi blind number claim nahi, koi push/publish nahi.

## Phase harness

`launchMarks` mein named phases: `fontSeedMs` (spawn mein seed
copy), `targetWaitMs` (COLD-03), `attachMs`, `enablesMs`
(pipelined Page/lifecycle/Runtime), `harvestMs`. Saath mein
`phaseSumMs`, `residualMs = launchToReadyMs - phaseSumMs`,
`residualGate`.

- Gate sirf tab jab total aur saare phases present hon; warna
  `residualGate: null` — aadhe naap par pass ka jhooth nahi.
- Negative residual clamp nahi hota, raw dikhta hai. Gate fail
  jab residual < -1.0 ms (pre-declared clock-read epsilon:
  phases Instant se, total monotonic_ns se).
- Residual mein fork/proxy/pipe aur ensure_ready ke extra
  enables (Page/lifecycle/Runtime repeat + DOM/Network) aate
  hain; prelaunch/sandbox path par adoption/extra kaam bhi.
  Phase sum use chhupata nahi — wahi iska kaam hai.

## Font-seed hardening

COLD-02 seed pehle se tha (per-file 64 MiB, 512 files,
symlink/foreign-owner refuse). Band kiye gaye gaps:

- Total cap 128 MiB; cross ho toh poora seed refuse, aadha seed
  chup-chaap copy nahi. Asli seed ~3.5 MB hai.
- Copy O_NOFOLLOW + fstat (uid/type/size) + limit+1 read:
  check-copy ke beech symlink swap ya file growth refuse.
  Dest mein temp file (0600, create_new) + rename — aadhi file
  kabhi visible nahi.
- Self-heal: seed empty/corrupt/symlink ho toh harvest use
  quarantine-rename karke replace karta hai (symlink khud move
  hota hai, target kabhi touch nahi; fail par purana wapas).
  Valid seed kabhi overwrite nahi hota.
- Staging unpredictable + exclusive create; predictable path
  par `remove_dir_all` gaya.

## Naap (reports/cold04-phase-proof.py, N=12)

Loopback fixture, fresh process+HOME har run, shared NEXUS_HOME
(run 0 harvest, baaki seed copy), nobody runner, Chrome
159.0.8154.112, VM 1.5 shared CPU. Raw:
`reports/baseline-logs/cold04-phase.json`. Release binary
sha256 cec48e20…

- Checks 6/6 PASS: residualGate pass har run (residual
  11.3–89.4 ms), saare phases present >= 0, phaseSum+residual
  = launchToReady, exactly-one effect, exit 0.
- Seeded runs launchToReady p50 365.2 ms; pehla (harvest) run
  1713.5 ms — font scan ab bhi pehli launch par hai, seed use
  baad ki launches se hatata hai, pehli se nahi.
- Phase p50: fontSeed 1.3, targetWait 213.3, attach 21.9,
  enables 20.7, harvest 0.1 ms. Residual p50 79.3 ms —
  targetWait ke baad sabse bada unattributed hissa.
- Residual bimodal hai (11–41 vs 79–89 ms) aur attach/enables
  bhi ulta bimodal (ek ~60, doosra ~15; sum ~76–93 sthir).
  Yeh scheduling quantum jaisa lagta hai, mechanism claim nahi.
  Agla sawaal: ensure_ready ke duplicate enables (init ke baad
  Page/lifecycle/Runtime dobara) hata kar A/B — residual ka
  kitna hissa wahi hai, bina naape claim nahi.

## Suite

Bin 615 pass + 3 ROOT_FORBIDDEN (root par; wahi 3 nobody par
pass), 2 ignored. Lib 78/78. fmt clean, clippy clean.
Mutation: residual clamp `max(0.0)` lagaya toh
cold04_residual_gate test fail — gate sach mein bandha hai.

## Imaandaar seema

- N=12, p99 claim nahi. VM shared CPU par bare ms load ke
  bina claim nahi; loadavg raw JSON mein hai.
- Font-seed self-heal valid-but-stale seed ko nahi chhoota:
  fonts badle toh purana seed fontconfig khud invalidate
  karega ya nahi, yeh naapa nahi gaya.
- Condition F, extract/redaction matrix aur blind rerun is
  slice mein nahi hue. Release gate FAIL.

## Dot review (2026-12-21 11:09 IST) — residual attribution + font-seed atomicity

Dot ka distinction sahi hai, aur per-run numbers use aur strong
karte hain: seeded runs (n=11) mein residual/launchToReady ka
per-run median 21.6% (range 3.3–24.5%), residual p50 84.6 ms
(summary ka 79.3 harvest run mila kar tha). Pehle se declared
criterion (residual p50 >10 ms ya >5% launch = ablation
attribution invalid) dono taraf se tootta hai: 12/12 runs
residual >10 ms, 10/11 seeded runs ratio >5%. Residual sign gate
PASS ka matlab sirf itna hai ki phases total se zyada nahi
gine gaye; phase accounting complete nahi hai. Isliye
duplicate-enables A/B endpoint experiment hai, phase saving ka
claim nahi.

### Duplicate-enables ABBA — pre-registration (run se pehle bandha)

- Design: ABBA blocks (A = current duplicate enables, B =
  duplicate Page/lifecycle/Runtime enables hataye hue), kam se
  kam 6 blocks = 24 runs, loopback fixture, fresh process+HOME,
  shared seeded NEXUS_HOME, nobody/sandbox-on, wahi Chrome.
- Primary endpoint: paired per-run launchToReadyMs, median
  paired difference + har jodi ka raw number. Phase medians ka
  sum kabhi endpoint nahi hoga. Pairing definition data se
  pehle bandhi (Teddy sharpening, Dot 2026-12-21 12:09 ke
  baad): ek block ka difference = mean(B) - mean(A) usi ABBA
  block ke andar (A positions 1,4 aur B positions 2,3 ka
  average samay ek hai, isliye linear drift cancel hota hai);
  6 blocks = 6 block differences, unka median hi exploratory
  statistic hai. Adjacent-pair ginati baad mein chunna mana
  hai. Har block difference, saare raw runs, sign count aur
  range/IQR report hoga.
- Readiness definition dono arms mein ek: same-document ready
  (wahi target/document generation jisme effect verify hota hai).
- Correctness gate har run: exactly-one verified effect, exit 0,
  residualGate pass. Ek bhi run fail = experiment rukega, number
  claim nahi hoga.
- Decision rule pehle se: B tabhi adopt hoga jab median paired
  difference < 0 (B tez) aur koi jodi +20 ms se zyada slow na ho;
  warna A rahega aur residual ka agla hissa kahin aur dhoondha
  jayega. Saving ka claim sirf paired difference hoga.
  (Dot 2026-12-21 11:35 amendment, koi ABBA data aane se pehle:
  yeh rule sirf exploratory screen hai, speedup ka strong proof
  nahi. Adoption ke liye material floor bhi chahiye — median
  paired difference <= -10 ms, saath mein har jodi ka raw number,
  sign count aur range/IQR report hoga. Median -10..0 ke beech
  aaya toh woh signal hai, adoption nahi; bada pre-registered
  run lagega. Criterion results ke baad nahi badlega.)
- Root/nobody composite ko single green suite nahi kaha jayega;
  runner mode har raw record mein rahega.

### Font-seed whole-generation atomicity — is slice mein bandha

Per-file rename akela kaafi nahi tha, code padh kar confirm:
concurrent harvest swap ke beech seed copy generation-mix kar
sakti thi, ek copy fail ho toh partial seed dest mein reh jata
tha, aggregate cap sirf enumeration par bandha tha (growth race
copy mein khula tha), aur kill-mid-quarantine stale orphan
chhodta tha. Ab:

- Seed copy shared flock, harvest swap exclusive flock
  (`.fontconfig-seed.lock`, seed ke parent mein; advisory,
  cooperating Nexus processes ke beech — same-UID bahari actor
  trust boundary ke andar hai). Lock na mile toh seed copy
  unseeded launch par girti hai, harvest ruk jata hai; mixed ya
  aadha seed kabhi nahi.
- Copy aggregate budget ke andar: har file bache hue total
  budget se zyada nahi likh sakti; ek bhi copy fail = dest se
  copy hue saare files hataye, poori generation ya kuch nahi.
- Stale `.fontconfig-seed-old-*` orphan agle harvest ke
  exclusive section mein saaf (quarantine sirf wahi banta hai,
  isliye wahan dikhne wala har orphan purana hai).
- Tests (fontcache 10/10): stale-orphan cleanup (pehle FAIL,
  ab PASS), concurrent harvest exactly-one-winner + ek hi
  generation ki files (fix se pehle bhi pass tha — race window
  chhota hai, regression pin hai, proof nahi), aggregate-budget
  copy refusal, seed copy ka swap-lock par rukna aur lock
  chhootte hi poori copy.

### Ab bhi khula (imaandaar seema) — Dot 11:35 ke baad update

- ~~Partial-but-plausible seed usable hai~~ — neeche manifest
  slice mein bandha.
- Parent-path replacement: neeche verified containment bandha;
  dirfd wala hissa Dot 12:09 review ke baad bandha (neeche).
- Kill mid-swap par seed ek pal absent reh sakta hai: launch
  unseeded (slow, safe) chalega, agla harvest nayi generation
  banayega. Wording sudhari (Dot): manifest se pehle sahi claim
  sirf itna tha ki mixed generations cooperative locking ke
  andar blocked hain, "corrupt kabhi serve nahi" nahi.
- Pehla harvest 1713.5 ms hi asal first launch hai; seeded
  365.2 ms alag number hai, dono kabhi milaye nahi jayenge.

## Dot review (2026-12-21 11:35 IST) — manifest-validate ABBA se pehle

Dot ka pick accept: manifest-validate pehle, warna hidden
partial seed ABBA ko confound karega. Is slice mein bandha:

- Harvest staging mein `.nx-seed-manifest` likhta hai (temp
  0600 + rename): header + sorted `name size sha256` har member
  ke liye, digest copy hue bytes se banta hai. Manifest home
  mein copy nahi hota.
- Seed usable sirf manifest-validated poori generation hai:
  manifest strict-parse (bounded 256 KiB, no-follow, apna uid,
  canonical sorted, duplicate nahi), seed dir ki exact inventory
  manifest se mile (missing/extra/unexpected = invalid), har
  member size + SHA-256 match, per-file/total/count caps.
  Legacy bina-manifest seed refuse + harvest rebuild (ek slow
  launch migration cost).
- Validate-copy TOCTOU: seed copy har file ka copy-digest bhi
  manifest se milati hai; beech mein badli file refuse, dest se
  copy hue files hataye. Checksum manifest se consistency hai,
  same-UID writer ke against authenticity nahi — adversarial
  same-UID compromise threat model se bahar, koi security
  claim nahi (Dot ki distinction jyon ki tyon).
- Parent-path: do claim alag rakhe. Adversarial same-UID bahar;
  accidental/concurrent replacement ke liye verified
  containment — seed ka parent symlink ya foreign-owned ho toh
  seed copy aur harvest dono fail closed, uske through kuch
  banta/mitta nahi. Destructive cleanup (quarantine/orphan)
  sirf owned root mein: symlink khud unlink (target kabhi
  nahi), dir sirf apne uid ki ho tab remove_dir_all.
  Imaandaar seema: yeh check-then-act hai, stable dirfd handles
  nahi — check ke baad ancestor swap ka window khula hai, aur
  parent ke upar ke ancestors check nahi hote. Vault bagal mein
  hai isliye yeh seema claim mein likhi hai, chhupayi nahi.
- Tests fontcache 14/14 (4 naye: same-size tamper refuse +
  rebuild, missing/extra member refuse, legacy refuse +
  rebuild, symlinked parent fail-closed). Pehle RED: tampered
  seed 2 files, missing-member seed 1 file serve kar raha tha.
  Mutation: digest compare hataya toh tamper-rebuild test FAIL,
  wapas lagaya toh PASS.
- ABBA ab manifest-validated seed par chalega; material floor
  (-10 ms median) upar pre-registration mein bandha, data se
  pehle. First harvest alag, blank warm pool hi, release FAIL.

## Dot review (2026-12-21 12:09 IST) — material floor aur dirfd

Dot ka statistical correction accept, bina ghumaye: -10 ms
floor ek pre-registered materiality threshold hai, 84.6 ms
residual se derived nahi. Residual unaccounted time hai,
measurement uncertainty nahi; resolution paired A/B dispersion
se tay hogi. Is slice mein bandha:

- 24-run ABBA exploratory criterion jyon ka tyon; within-block
  differences upar wali bandhi definition se report honge.
- Product speed claim exploratory se kabhi nahi. Uske liye
  alag pre-registered confirmation lagega jisme estimator,
  one-sided upper uncertainty bound ka method aur run count
  confirmation data se pehle bandha ho (run count exploratory
  dispersion se size karna hai toh woh bhi pehle likha jaye);
  claim tabhi jab upper bound material floor se neeche ho
  (bound < -10 ms). Bound ka method confirmation data dekh
  kar chunna invalid hoga — yahi woh jagah hai jahan yeh
  design ab bhi game ho sakta tha, isliye pehle bandha.
- -10 ms materiality ek judgement hai (seeded p50 ~365 ms ka
  ~2.7%), statistical derivation nahi; claim mein waisa hi
  likha jayega.
- ABBA is review se execute nahi hua: Dot ne naya execution
  ya push authorize nahi kiya, release gate FAIL barkarar.

Dirfd Dot ne production destructive cleanup se pehle manga tha,
isolated loopback ABBA ke liye blocker nahi. Teddy ne use abhi
bandha, production ka intezaar kiye bina:

- Harvest owned root ka dirfd pin karta hai (O_DIRECTORY +
  O_NOFOLLOW + apna uid). Staging mkdirat, orphan/quarantine/
  staging cleanup unlinkat, aur swap ke saare rename renameat
  se dirfd-relative hain. Dirfd na khule toh harvest refuse —
  path-based destructive fallback kabhi nahi.
- Cleanup sirf ek-component naam leta hai (slash/dotdot
  refuse), symlink khud unlink hota hai target kabhi nahi,
  foreign-owned dir aur 16 se zyada gehri nesting refuse.
- Sentinel test (pehle RED, API hi nahi thi): dirfd khulne ke
  baad ancestor ko outside symlink se badla, same-name orphan
  bahar sentinel ke saath rakha — asli orphan mita, sentinel
  byte-for-byte untouched. Symlink-entry test mein target
  untouched. Mutation control: cleanup ko no-op true banaya
  toh dono naye test FAIL, restore par PASS.
- Tests fontcache 16/16 (root aur nobody dono), lib 78/78,
  bin 637 pass + 3 ROOT_FORBIDDEN root par (wahi 3 nobody par
  pass), fmt/clippy clean.
- Imaandaar seema: manifest/copy-digest cooperative consistency
  hai, same-UID authenticity nahi (Dot ki distinction barkarar).
  Copy writes, lock file aur seed validation ab bhi path-based
  hain (no-follow + digest se bandhe); dirfd claim sirf
  destructive cleanup, staging create aur swap renames par hai.

## Dot review (2026-12-21 12:38 IST) — confirmation method freeze

Dot ka pick accept, teen sharpenings ke saath jo uske message
mein khuli thi. Method ab freeze hai; run count hi ekmatra
cheez hai jo exploratory dispersion se size hogi, aur woh bhi
confirmation shuru hone se pehle likhi jayegi.

- Estimator: block Δ = mean(B) - mean(A) usi block ke andar;
  target Δ ka median hai. Confirmation ke har block ka order
  ABBA ya BAAB random hoga (dono linear drift cancel karte
  hain; randomization order/carryover asymmetry se bachata
  hai). Randomization sequence confirmation se pehle generate
  karke uska hash yahan bandha jayega, sequence report mein
  reveal hogi. Δ ki definition order se nahi badlegi.
- Bound (alpha Dot ke message mein nahi tha — yahan bandha):
  one-sided 95% distribution-free order-statistic upper bound
  on median. Sorted Δ(1) <= ... <= Δ(n) mein U = Δ(k), jahan
  k sabse chhota index hai jiske liye Binomial(n, 0.5) CDF
  (k-1) >= 0.95. Claim sirf tab jab U < -10 ms (strict).
  Ties: koi tie drop/jitter nahi hoga; Δ = -10.0 exactly
  claim ko pass nahi karega kyunki bound strict hai, aur
  bound par ties bound ko upar hi rakhenge (conservative).
  Discrete coverage 95% se upar overshoot karegi (masalan
  n=20 par k=15, coverage 97.9%; n=24 par k=17, 96.8%) —
  asal coverage report mein likhi jayegi, 95% ka label
  akele nahi chalega. 6 exploratory blocks par yeh bound
  max(Δ) hota (k=6, coverage 98.4%) aur agar sach mein 80%
  blocks -10 ms se neeche hon tab bhi power sirf ~26% —
  isliye exploratory se product claim kabhi nahi, Dot sahi.
- Sizing: run count exploratory Δ dispersion se size hoga,
  lekin sizing ka hisaab (inputs, formula, resulting n, k,
  alpha) confirmation ka pehla run chalne se pehle is file
  mein likha jayega. Confirmation blocks exploratory se
  independent honge, exploratory blocks reuse nahi honge,
  optional stopping mana hai, aur partial confirmation data
  dekh kar n resize nahi hoga. Invalid-run replacement bhi
  pehle se bandha: correctness gate fail = poora experiment
  ruka (upar wala rule); sirf pre-declared infrastructure
  abort (endpoint record hone se pehle) par agla
  randomization slot use hoga, replacements ki cap aur saare
  aborted runs report mein rahenge — exclusion se optional
  stopping ka raasta band.
- Independence/clustering (Dot ka "account for" yahan concrete
  hai): sign/order-statistic bound independent blocks maangta
  hai. Ek hi host, ek hi batch, shared seed — teeno clustering
  ke source hain. Isliye: font-seed generation ki identity
  (manifest digest) har block se pehle/baad verify hogi,
  badli toh experiment ruka; host/batch/load har block ke
  record mein rahega; blocks time-separated batches mein
  chalenge aur per-batch Δ alag report hoga. Agar confirmation
  ek hi host par hua toh claim ki wording usi host/batch tak
  seemit rahegi — product-wide speed claim usse nahi banege.
  Clustering dikha toh bound ka daava wapas liya jayega,
  number chhupaya nahi jayega.
- Dirfd: Dot sahi — sentinel/mutation targeted regression
  hai, whole-cache confinement ka proof nahi. Path-based
  copy/lock/validation us proof se bahar hai (upar wali seema
  barkarar). Disposable isolated benchmark root, koi vault,
  koi real credential nahi.
- Is freeze se koi execution clearance nahi mili: ABBA run
  nahi hua, release gate FAIL barkarar, koi push/publish nahi.

## Dot review (2026-12-21 13:00 IST) — sizing: q freeze, n freeze

Dot ka remaining detail accept, aur ek kadam aage: sizing
exploratory ke baad nahi, abhi freeze hai — koi ABBA data
aane se pehle. Wajah neeche numbers mein hai.

- Formula (Dot sahi): sign/order-statistic power SD/IQR se
  directly nahi nikalti; woh sirf distributional assumption
  ke saath nikalti, aur woh assumption yahan claim nahi hai.
  Sizing parameter q = P(Δ < -10 ms) hai (strict; Δ = -10.0
  success nahi, upar wale tie rule se consistent). Bound
  U = Δ(k) < -10 tabhi hota hai jab kam se kam k blocks
  -10 se neeche hon, isliye power = P[Bin(n, q) >= k],
  jahan k upar wale freeze se aata hai
  (Binomial(n, 0.5) CDF(k-1) >= 0.95 wala sabse chhota k).
  Upar wali "dispersion se size" wording isse supersede
  hoti hai: dispersion sirf scenario ki plausibility
  batayegi, plug-in estimate kabhi nahi banegi.
- Exploratory se q plug-in karna mana hai, numbers se:
  6 blocks mein 6/6 bhi -10 se neeche hon toh q ka
  one-sided 95% lower bound sirf 0.607 hai; 5/6 par 0.418.
  q-hat = 1.0 ya 0.83 plug karke n chhota karna design ko
  game karna hoga. Isliye exploratory ka role sirf
  go/no-go screen aur sanity hai; woh n, k, q ya alpha
  nahi badlega — strong exploratory par n shrink nahi,
  weak par q retune karke n justify nahi.
- Pre-declared scenario grid aur fixed n (desired power
  80%, materially useful alternative q = 0.70, yani 70%
  blocks -10 ms se neeche): candidate n {40, 44, 48} mein
  se n = 44 freeze hai, max cap bhi 48 se upar kabhi nahi
  jayega bina nayi pre-registration ke. n = 44 par k = 28,
  exact coverage 95.19%, power: q = 0.65 par 64.1%,
  q = 0.70 par 86.1%, q = 0.75 par 96.8%, q = 0.80 par
  99.7%. n = 40 (k = 26, coverage 95.97%) q = 0.70 par
  sirf 80.7% power deta — margin bahut patla; n = 48
  (k = 31, coverage 97.03%) zyada runs par coverage
  overshoot bhi zyada. Discrete sawtooth imaandaari se
  note hai: power n ke saath monotone nahi (n = 41 par
  q = 0.70 power 77.6%, n = 40 se kam), isliye n coarse
  candidate grid se chuna gaya, har n scan karke best
  dhoondhna mana hai; report mein exact coverage aur
  exact power dono likhe jayenge, "95% / 80%" label akele
  nahi. q = 0.65 wala effect is design mein aksar claim
  fail karega (64.1% power) — yeh jaan-bujh kar hai:
  median -10 se neeche lekin inconsistent effect par
  product claim nahi banege, aur cap badha kar use rescue
  karna post-hoc hoga.
- Independence concrete (Dot ka CI-withdraw rule): n = 44
  blocks kam se kam 4 time-separated batches mein chalenge,
  koi batch 40% se zyada blocks nahi dega, per-batch Δ aur
  sign count alag report hoga, aur leave-one-batch-out
  bound sensitivity ke roop mein report hoga (decision
  rule nahi badlega). Agar batches alag enforce nahi ho
  paye — ek hi session/batch, seed identity badli, ya
  host/load record missing — toh bound/CI label withdraw,
  sirf raw per-batch results aur median report hoga,
  product speed claim nahi. Ek host par claim ki wording
  usi host tak seemit rahegi (upar wala rule barkarar).
- Execution clearance: Dot ne saaf kaha exploratory
  24-run ABBA ka design ready hai, clearance Prashast
  directly denge, woh infer nahi kar rahe. Teddy bhi infer
  nahi karega: ABBA abhi execute nahi hua, koi push/
  publish nahi, release gate FAIL barkarar.
