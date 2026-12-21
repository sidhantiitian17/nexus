# LATENCY-01/02 — per-op latency profile

`{"op":"latency"}` session ka profile deta hai: har op ke liye
`n`, `errors`, wall p50/p95/p99/max/total, kul wall mein
`shareOfWallPct`, dispatch aur confirm p50/p95. Ops share ke
descending kram mein hain; pehla hi `bottleneck` hai.
`nexusCpuMs` process CPU hai, `CLOCK_PROCESS_CPUTIME_ID` se seedha
naapa (Chrome CPU ismein nahi). `monotonicNs` raw
`CLOCK_MONOTONIC` hai (libc FFI, koi nayi dependency nahi).

## Imaandaar seema

- `chromePipeSplit: "unattributed"` — Chrome ke andar ka samay aur
  pipe ka samay alag karne ka tight clock bound abhi saboot se nahi
  mila. Enclosure check (`send <= CDP event ts <= receive`, shifted
  timestamp negative control ke saath test mein pin) sirf alignment
  sanity hai; interval chauda ho toh bada offset bhi pass ho sakta
  hai, isliye usse pipe latency kabhi nahi nikali jaati.
- Engine abhi CDP `Network` timestamps surface nahi karta, isliye
  live event join wired nahi hai. Join aane par bhi split tabhi
  milega jab offset bound tight saabit ho; warna unattributed.
- Samples cap 100,000 hai; uske baad `droppedSamples` ginta hai.
  Record ka kharcha ek Vec push hai. Ping ki observed latency
  instrumentation overhead ki bound NAHI hai (Dot correction
  2026-12-19); overhead sirf same-build off/on paired comparison
  se naapa jaata hai — `NEXUS_LATENCY_PROFILE=off` band karta hai.
- `shareOfWallPct` sirf is session ke samples ka share hai
  (`shareScope: session_samples_only` output mein hi hai);
  general workload share nahi. Ek cold navigation se cold p95
  nahi banta. `nexusCpuMs` run-level hai (`cpuScope:
  process_run_level`), per-op CPU delta abhi nahi naapa jaata.
- `launchMarks`: engine start, Chrome launch start, Chrome ready
  (launch + CDP domains; prelaunch mein adoption time, isliye
  `launchToReadyMs` upar ki bound), first navigate start/dispatch
  (Page.navigate, ensure_ready ke baad)/end. Cold case mein
  navigate op hi launch trigger karta hai, isliye
  `readyToFirstNavigateMs` null rehta hai aur sahi stage
  `readyToFirstNavigateDispatchMs` hai. Bachi hui wall ko Chrome
  launch time kabhi mat bolo.
- `latency` op apne summary mein khud nahi aata (record summary ke
  baad hota hai); agla call use dikhayega.
- Bundle mode mein `latency` gate se bahar hai (ping ki tarah,
  read-only local jaankari, page ko nahi chhuta).

## Live naap (VM 1.5 shared CPU, Chrome 159, fixture)

221 samples: navigate (cold, n=1) wall 1694.6ms share 91.9% —
bottleneck cold start hai, warm ops nahi. Warm p50: click 1.54ms,
discover 1.24ms, fill 1.05ms, extract 0.33ms, ping 0.002ms.
Nexus CPU kul 22.9ms. Proof: reports/latency-proof.py, 11/11 do runs.

## LATENCY-02 paired off/on (2026-12-19, Dot review par)

Same release build (sha256 9ec9be47…), 6 pairs alternating order,
fresh process + HOME har cold start, local fixture, bahari
client-side wall. Proof: reports/latency-paired-proof.py 6/6,
raw baseline-logs/latency-02-paired.json.

- Cold navigate external p50: off 1299.8ms, on 1295.5ms (n=6
  har; p95 small-n hai, claim nahi — pehla off run 1945ms
  outlier). Overhead is scale par noise se alag resolve nahi
  hua; sub-0.1ms bound ka claim nahi hai.
- Steady-state external p50 (n=120/op, ping n=600): discover
  1.182→1.212, fill 1.079→1.169, click 1.509→1.609, extract
  0.383→0.387, ping 0.019→0.019ms (off→on). Delta ≤0.1ms,
  p95 dono taraf overlap — noise ke andar.
- On-run marks p50 (n=6): launchToReady 1181.1ms,
  readyToDispatch 0.006ms, dispatchToEnd 112.3ms,
  firstNavigateWall 1293.6ms. Is fixture mein cold wall ka
  bada hissa launch→ready hai — yeh marks se hai, share se
  nahi, aur fixture-scoped hai.
- Nexus CPU (on runs, run-level): 14.5–17.6ms.

## LATENCY-03 opt-in profiling (2026-12-19, Dot review 12:35 IST par)

Dot ka verdict: attribution ab marks se aati hai; warm click ka
~0.1ms delta ~7% hai aur overlapping p95 se overhead rule out
nahi hota; is evidence par profiling opt-in rakhna better hai.
Accept karke implement kiya:

- `NEXUS_LATENCY_PROFILE` ab opt-in hai: sirf explicit
  `on`/`1`/`true` chalu karta hai. Env absent, `off`/`0`/`false`
  ya ajnabi value — sab band. Band hona summary ke
  `instrumentationEnabled: false` se dikhta hai; khaali profile
  ko "latency nahi hai" nahi padh sakte. Engine constructor
  `with_latency_enabled(bool)` seam ke saath hai taaki tests env
  par nirbhar na hon.
- Paired proof ab tree ke andar hai
  (`reports/latency-paired-proof.py`, pehle tree ke bahar tha —
  rerun kit ka gap tha) aur "default" runs (env bilkul absent)
  bhi pin karta hai: 7/7 checks, raw
  `reports/baseline-logs/latency-03-paired.json`, release binary
  sha256 fe680149…
- Runner mode (Dot review 2026-12-19 13:40 IST): proof script
  pehle root assume karta tha (`chown` + `setpriv` nobody-drop),
  non-root reviewer ke liye documented command pehle step par
  fail hota tha. Ab euid se mode chunta hai: root → nobody-drop,
  non-root → current user, koi chown/setpriv nahi. Mode output
  JSON ke `runnerMode` mein record hota hai. Dono mode mein
  7/7 checks pass (non-root as nobody reproduce RED pehle:
  `setpriv: setgroups failed`).
- Is run ke numbers (fixture, VM shared CPU, Chrome 159): cold
  external p50 off 938.2 / on 934.1 / default 999.2ms
  (n=6/6/2, pehla off run 2229.9 outlier); launchToReady p50
  825.9ms, firstNavigateWall p50 916.5ms. Dhyaan do: isi din ke
  pehle run mein launchToReady p50 1259.6ms tha — is VM par
  cold numbers run-to-run bahut hilte hain, isliye cold delta
  par koi claim nahi; steady-state delta hi signal hai.
- Steady p50 off→on (n=120/op, ping 600): discover
  1.254→1.313, fill 1.165→1.204, click 1.635→1.734, extract
  0.406→0.413, ping 0.019→0.019ms. Default p50 off ke paas
  rahe. Click delta teesre paired run mein bhi ~0.1ms
  (LATENCY-02 +0.100, LATENCY-03 pehla rerun +0.131, final
  +0.099) same direction mein — ab yeh consistent saboot hai
  ki warm click par instrumentation ka asal kharcha ~0.1ms
  hai. Opt-in faisla sahi hai: jise profile chahiye woh
  maange, baaki sab ko kharcha nahi.

## COLD-02 fontconfig seed (2026-12-20)

Claude ke page-fork plan (Tier 0-3) aur Dot ke adversarial review
ke baad Tier 0 parkha gaya. Phase breakdown (raw CDP, Chrome 159,
VM 1.5 shared CPU, n=8): spawn -> first CDP response p50 1149 ms,
attach +51 ms, 3 sequential enables +77 ms. Target poll kabhi
sleep nahi karta (polls=1 har run) -- event-driven discovery se
bachat 0, ulta ek roundtrip extra; woh sujhaav reject. Profile
template copy bhi bekaar (1154 ms). Asal chor fresh HOME mein
fontconfig ka 1875 fonts rescan tha (~930 ms): shared HOME par
wahi stage 214 ms, seed-copy par 183 ms.

Fix: ephemeral launch se pehle harvested fontconfig cache
(3.5 MB, sirf *.cache-* files, symlink/foreign-owner refuse)
fresh home mein copy; pehli launch harvest karti hai
(`$NEXUS_HOME/fontconfig-seed`, kabhi overwrite nahi). Koi
profile/cookie/shared writable state nahi. Opt-out
`NEXUS_NO_FONTCACHE_SEED=1`. Saath mein 3 domain enables
pipelined (76 -> 26 ms stage).

A/B (same binary, seed off vs on, alternating, n=12, loopback
fixture, verified click): cold navigate p50 1415 -> 502 ms
(2.8x), spawn -> verified click p50 1467 -> 543 ms. Pre-change
baseline p50 1474 ms (n=10). Tier 1 warm pool ka purana number
68.6 ms checkout (WARM-CONTEXT.md) ab bhi isse tez hai; Tier 2
microVM clone aur Tier 3 speculation Dot ke kill criteria par
parked hain -- clone-uniqueness/reseed proof ke bina nahi.
