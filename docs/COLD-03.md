# COLD-03 — target discovery: poll kabhi tick nahi karta, bottleneck Chrome startup hai

Claude ke page-fork Tier 0 (2026-12-20 Slack) ka pehla lever:
`Target.getTargets` ka 25 ms poll hata ke event-driven target.
Dot ka counter tha: poll hatane se zyada se zyada ek tick bachta
hai. Naap Dot se bhi aage gaya — tick bachta hi nahi, kyunki
poll kabhi dusri baar chalta hi nahi.

## Kya banaya

- `init_session` ab teen modes mein target dhoondhta hai
  (`NEXUS_TARGET_DISCOVERY`): **Hybrid (default)** — pehle ek
  `getTargets`, page na mile toh `setDiscoverTargets` +
  `targetCreated` event wait, phir discovery band; **Event** aur
  **Poll** ablation controls ek hi binary mein.
- `Target.targetCreated` sanitize hokar sirf (targetId, type,
  blank/other) rakhta hai — URL query buffer mein kabhi nahi
  (POPUP-01 ki wajah). `targetInfoChanged/Destroyed/Crashed`
  drop hote hain taaki bounded buffer se FENCE-01 lifecycle
  events evict na hon. Discovery acquire ke turant baad band;
  band karna fail ho toh init fail.
- Launch marks mein saboot: `targetDiscovery`, `targetWaitMs`,
  `getTargetsCalls`. Event mode mein calls 0 hi poll-hatne ka
  bahar-se-verify hone wala saboot hai.
- 11 naye tests (scripted socketpair peer + pure matcher/
  sanitizer/parse + marks): event dono kram (response se pehle/
  baad), hybrid fast (1 call, discovery on nahi), hybrid slow
  (120 ms delayed target, event wake, 1 call), poll control,
  poll slow (≥3 ticks — quantization ka lab saboot).

## Naap (reports/cold03-target-discovery-proof.py)

Loopback fixture, server-recorded exactly-one effect endpoint
(CDP ACK nahi), teen clocks alag: cold process→effect,
launchMarks ready, warm request→effect. Fresh process+HOME har
run, nobody runner (sandbox on), Chrome 159.0.8154.112, VM
1.5 shared CPU. Raw: `reports/baseline-logs/cold03-target-discovery.json`
(v2) aur `cold03-target-discovery-v1-event-vs-poll.json` (v1).

- **Poll kabhi tick nahi karta:** v1+v2 milakar 48/48 poll runs
  mein `getTargetsCalls=1` — pehla jawab hi page target laata
  hai (Chrome ka DevTools jawab target banne ke baad hi aata
  hai is build/host par). 25 ms sleep dead code hai yahan.
  Claude ka Tier-0 lever is host par ~0 ms ka hai.
- **Mechanism delta noise floor ke neeche hai:** v1 mein event
  targetWait paired median +42.7 ms slow (10/12 blocks); v2 mein
  p50 kram ulta (hybrid 902.9, event 895.8, poll 1024.4 ms) aur
  paired diffs −860…+413 ms. Chrome startup variance (±200–400
  ms) ≤50 ms ke mechanism delta ko N=24 par resolve nahi karti.
  v2 ka pre-registered primary kill (hybrid−poll paired median
  ≤ +10 ms) fire hua (+54.7) — endpoint hi 10 ms resolve nahi
  kar sakta is host par; kill ka kaaran noise floor hai, hybrid
  ka fast path poll ka pehla call hi hai (structural parity).
  Default Hybrid lab saboot par tika hai: slow-target regime
  mein poll ≥3 ticks leta hai, hybrid 1 call + event wake.
- **Asli bottleneck:** targetWait p50 ~900–1150 ms (spawn se
  pehle target jawab tak = Chrome process startup), launchToReady
  p50 ~1045–1240 ms, cold process→effect p50 ~1200–1380 ms.
  Discovery mechanism iska ~0% hai. Tier 0 ke bache levers
  (headless-shell, profile template, process flags) ko isi
  ~1 s startup ko todna hoga — phase marks (spawn→pipe→target→
  attach→enables) agla slice hai, warna har lever ka delta
  isi noise mein doobega.
- **Warm clock:** warm navigate+click→effect p50 31–58 ms.
  Tier 1 ka "≤10 ms request→confirmed click" navigation samet
  is naap par dead hai; session-ready (context+target+attach+
  enables, bina navigate) alag naapna hoga (T1a), request→effect
  (T1b) par 10 ms ka claim nahi banta.
- **Correctness:** 144/144 nonces par exactly-one effect,
  exit 0 har run, marks condition se match. Restore clock
  (Tier 2) yahan nahi hai — woh bana hi nahi.

## Suite

lib 78/78. Bin: root par 596 pass + 3 ROOT_FORBIDDEN (sandboxed
launch root ko mana karta hai); nobody par 597 pass + 2 ide
(cargo PATH / parallel flake — dono root par pass, git_gate
nobody par akela bhi pass). Koi test dono environment mein fail
nahi. Release binary sha256 (proof wala):
368657600b2e6d99815b9df37d12f388dd74052c947bdb77e16aaf77419afe04.

## Imaandaar seema

- getTargetsCalls=1 is Chrome build/host ka vyavhaar hai;
  doosre build/load par target pehle jawab ke baad aa sakta hai —
  wahi regime Hybrid ka event path sambhalta hai, lab test se
  pinned.
- N=24/condition par p99 claim nahi banta. Full protocol
  (N=1000, p99 CI, CPU-ms/PSS) Tier 0 ke agle levers ke saath
  chalega, phase marks ke baad.
- Headless-shell (pinned CfT) abhi naapa nahi gaya — agla
  Tier-0 ablation wahi hai, sandbox parity + correctness suite
  ke saath.
