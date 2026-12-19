# Permission Bundle + Budget Envelope (EXP-2/EXP-3)

Intent-aware permissions: task shuru hone se pehle agent exact permissions
chunks mein declare karta hai — sites, actions, budget, expiry. User
human-readable manifest padh kar **ek baar** approve karta hai. Execution ke
beech permission nahi maangi jaati; bundle se bahar ki har action
infrastructure mein fail-closed reject hoti hai.

Budget envelope ek pre-authorized dedicated amount hai: cap se upar spend
API surface se impossible hai — split spends, overflow amounts, duplicate
spend ids, galat currency/site, expired bundle, sab reject. Spend
check-and-debit flock ke andar atomic hai, concurrent agents cap race nahi
kar sakte.

## CLI

```bash
nexus bundle declare --file manifest.json   # approval text + bundle id
nexus bundle approve --id <id>              # ek approval; dusra error
nexus bundle check --id <id> --action fill --site www.example.com
nexus bundle spend --id <id> --site pay.example.com \
  --amount-minor 149999 --currency INR --spend-id s1
nexus bundle status --id <id>               # spent/remaining/approvals
```

Manifest:

```json
{"task":"Train ticket book karo","currency":"INR","expiresUnix":1797611708,
 "chunks":[
  {"title":"Search aur form","sites":["www.irctc.co.in"],
   "actions":["navigate","discover","fill"]},
  {"title":"Payment","sites":["*.irctc.co.in"],
   "actions":["click","spend"],"budgetMinor":150000}]}
```

Rules jo infrastructure enforce karta hai:

- `spend` action bina `budgetMinor` cap ke declare hi nahi ho sakta.
- Site pattern exact host ya `*.domain` (bare `*` invalid; wildcard bare
  domain ya lookalike suffix match nahi karta).
- Action sirf known Nexus ops; unknown action grant nahi ho sakta.
- Bundle id = manifest ka SHA-256 hash — jo approve kiya, wahi chalega;
  manifest badla toh naya bundle, nayi approval.
- Approvals-per-task structurally 1 hai: dusri approval error hai.
- Storage `$NEXUS_HOME/bundles.jsonl`, 0600/0700, symlink refuse, corrupt
  ya tampered snapshot (cap badha kar) fail-closed.
- Amounts minor units (paise/cents) mein, checked arithmetic.

## Evidence (2026-12-18)

- 7 naye tests; cap enforcement band karke RED verify (3 fail), phir GREEN.
- Adversarial benchmark (`native/examples/bundle-bench.rs`, raw
  `reports/baseline-logs/bundle-01.json`): 50 runs, 400 adversarial
  attempts, 400 rejected, **0 breaches**; approvals/task bundle 1 vs
  per-step baseline 12 (12-step task).
- CLI live proof: pre-approval spend reject, ek approval, dusri approval
  reject, bundle ke andar check pass, bahar reject, cap ke andar spend
  pass, 1 paisa over-cap reject, status spent/remaining sahi.

## Engine gate (2026-12-18, BUNDLE-GATE-01)

`nexus --jsonl --bundle <id>` (interactive/bridge/replay bhi): har op
(ping/exit/reset chhod kar) dispatch se pehle bundle se authorize hota
hai — navigate target URL host se, page ops tracked current-page host
se (page nahi = fail-closed). Bundle se bahar ki action Chrome launch
se pehle reject hoti hai. `spend` op engine ke andar hai: current host
par, flock-atomic check-and-debit. Replay container exempt hai, uske
steps individually gate hote hain. observe/api bundle-grantable nahi.
Ping bundle status (approvals/spent/remaining) deta hai.

Evidence: 6 naye engine tests RED→GREEN; asal Chrome fixture task
(navigate/discover/fill/click/extract/spend) **1 approval** mein pass,
extract `RESULT:alpha-42`; 5 adversarial bypass (foreign navigate,
split-over-cap, duplicate spend-id, observe, undeclared press) sab
reject; spent 6000/10000, remaining 4000. Raw:
`reports/baseline-logs/bundle-gate-01.json`.

## Click/press navigation gate (2026-12-18, BUNDLE-GATE-02)

Click (link/submit) aur press (Enter form-submit) ke baad engine asal
post-action main frame observe karta hai (`Page.getFrameTree` URL +
loaderId, buffered `Page.frameNavigated`/`frameStartedLoading`
signals). Document replace hua (loaderId badla) toh epoch bump, refs
clear, snapshot invalidate, isolated world reset — navigate jaisa hi.
Navigation commit late ho (form submit key dispatch ke baad commit
hota hai) toh bounded settle: nav-likely target par 250ms start-wait,
phir DOMContentLoaded tak settle (op budget ke andar, max 5s).
Non-navigating click par koi fixed delay nahi — reconcile probe
purane `get_url_and_title` JS round-trip ki jagah leta hai.

Defense in depth: bundle gate har page op se pehle live main-frame
host refresh karta hai (Chrome chal raha ho toh; refresh fail =
fail-closed reject), aur click/fill/press/extract/discover dispatch
se just pehle dobara authorize karte hain. Delayed JS navigation
(setTimeout redirect) bhi agle op par pakda jata hai. Click/press
response ab `navigated` + `epoch` deta hai.

Landing check: navigation (navigate/click/press) ke baad landed
host bundle ki declared territory mein hona chahiye (kisi bhi chunk
ke sites); bahar landing par op khud `BUNDLE_NOT_ALLOWED` fail hota
hai — foreign page par success report nahi hota. Per-action
authorization agle op ke gate par hi rehta hai, isliye chunk-split
flow (click A par, extract B par) chalta hai. Redirect ka final
host bhi landing check se guzarta hai.

Evidence: pehle RED — asal Chrome fixture (127.0.0.1 page se localhost
page ka link) mein agla extract/fill/spend purane host par allow ho
gaya, `SECRET-B` leak, spend debit, epoch 4→4. Fix ke baad 21/21
checks pass (do runs): cross-host click/press aur redirect landing
par op `BUNDLE_NOT_ALLOWED`, delayed-nav ke baad extract/spend
reject, koi leak/debit nahi; same-host navigation par epoch bump +
purana ref `STALE_REF`, extract sahi. Latency (bundle mode, n=50):
non-nav click p50 16.59→16.6ms (noise ke andar), extract p50
0.62→1.15–1.79ms runs ke hisaab se (final run 1.51ms) (gate refresh + dispatch recheck
ki keemat; non-bundle path par zero cost). Naye tests RED→GREEN;
native 92+2 ignored, supervisor 6/6, Node unit 38/38, e2e 2/2,
fmt + clippy -D warnings clean.
Raw: `reports/baseline-logs/bundle-gate-02.json`.

## Fetch document guard (2026-12-18, FETCH-01)

Bundle mode mein Chrome launch ke baad, pehle op se pehle, engine
Fetch domain enable karta hai (`Document` requests, request stage).
Har document request — main frame, subframe, redirect chain ka har
hop — load hone se pehle pause hota hai aur uska host bundle ki
declared territory se authorize hota hai (bundle store har document
par fresh read: expiry/tamper turant effective). Foreign document
synthetic `204` se fulfill hota hai: foreign server hit hi nahi
hota, script nahi chalta, aur current declared page intact rehta
hai (failRequest Chrome ka error page commit karke page destroy kar
deta tha — live measure karke 204 chuna). Op khud
`BUNDLE_NOT_ALLOWED` fail hota hai (blocked-main counter snapshot se);
ping `bundle.fetchBlocked {main, sub, popup, lastHost}` deta hai. Guard
install fail = fail-closed, bundle mode bina guard browse nahi karta.
Paused request har CDP read loop mein synchronously answer hota hai
(buffer karna deadlock hota), headers kabhi event queue mein nahi
jaate. Delayed JS navigation (idle timer) agle op ke gate refresh par
answer hota hai — foreign load phir bhi nahi hota, page intact.

Evidence: pehle RED — foreign document 4 hits, script beacon 4,
redirect hop hit, chain final tak success, delayed nav landing.
Fix ke baad asal Chrome fixture 20/20 (do runs): foreign/hop/beacon/
subframe hits 0, same-host redirect ok, warm navigate median
~25ms bundle+guard (RED ~44ms, VM noise — regression nahi dikha),
blocked click 90ms (settle slice se pehle 5s tha). Native 94+2
ignored, supervisor 6/6, Node unit 38/38, e2e 2/2, fmt/clippy clean.
Raw: `reports/baseline-logs/fetch-01.json` (+ `-red.json`),
script `reports/fetch-proof.py`.

## Popup target guard (2026-12-19, POPUP-01)

FETCH-01 ka khula limit band: Fetch guard sirf main session par tha,
isiliye `window.open`, `target=_blank` aur timer popup foreign
document load karke script chala sakte the (RED live: 5 foreign
popup paths load, script beacon 5 baar). Bundle mode mein ab
`Target.setAutoAttach {waitForDebuggerOnStart: true, flatten: true}`
bhi arm hota hai (install fail = fail-closed). Har naya target
document load se pehle paused attach hota hai:

- Live-measured: fresh popup target khaali URL (`""`) ke saath
  attach hota hai, destination ke saath nahi, aur use close karne
  se opener `window.open` ke andar atak jaata hai (click TIMEOUT).
  Isiliye khaali/`about:blank`/declared URL wala page target Fetch
  guard arm karke release hota hai — release tabhi jab
  `Fetch.enable` ka jawab confirm ho jaye; error par target close
  (unguarded popup kabhi nahi chalta). Uske document request ka
  faisla wahi bundle guard karta hai; foreign block hote hi popup
  target close ho jaata hai aur `fetchBlocked.popup` badhta hai
  (main op fail nahi hota).
- Attach par hi foreign URL dikhe toh page/webview target load se
  pehle close; foreign OOPIF iframe paused hi rehta hai (release
  kabhi nahi, document load nahi hota); declared iframe guard ke
  saath release hota hai.
- Worker/service-worker/internal targets turant release hote hain
  taaki page wedge na ho; main target khud attach ho toh popup nahi
  maana jaata (double Fetch.enable se bachaav).
- Attach events kabhi buffer nahi hote (target URL mein query
  secret ho sakta hai); paused request ka jawab usi session ko
  jaata hai jisne pause kiya.

Evidence: RED `reports/baseline-logs/popup-01-red.json` (foreign
hits 5, beacon 5). GREEN asal Chrome 159 fixture 12/12 do runs
(`reports/popup-proof.py`, raw `popup-01.json`): target=_blank,
window.open, blank-then-foreign, timer popup, declared-popup-se-
foreign — sab foreign hits 0, beacon 0, declared popup load hua,
popup counter exactly 5, main page intact, click 15-38ms (wedge
nahi). FETCH-01 proof dobara PASS (subframe samet). Non-bundle
smoke: popup pehle jaisa load. Native 303+2 ignored, supervisor
6/6, fmt/clippy `-D warnings` clean.

## Honest limits

- Guard sirf Document requests rokta hai. Declared page ke
  subresources (script/img/fetch/XHR) foreign host se load ho sakte
  hain — bundle sites navigation territory hain, asset allowlist
  nahi (CDN todna sahi nahi hoga). Foreign script asset chal sakta
  hai; uski navigation phir bhi guard se guzregi. Asset-level policy
  alag design hai.
- Popup guard bundle mode tak seemit hai; non-bundle mode mein
  popup pehle jaisa khulta hai (wahan koi declared territory hi
  nahi hai). Declared popup khula rehta hai aur agent use drive
  nahi karta — uske andar ki foreign navigation block + close hoti
  hai, lekin declared host par uske apne effects bundle ke andar
  maane jaate hain.
- Idle delayed navigation ka paused request agle op tak pause rehta
  hai (load nahi hota, lekin answer bhi nahi milta). Resident
  reader thread bina ye window rehta hai.
- Gate→dispatch TOCTOU ab document level par band hai: dispatch ke
  baad commit hone wali foreign navigation bhi pause+block hoti hai.
  Selector op purane document par dispatch hone ka ~ms window
  theoretical bacha hai, lekin uska navigation result guard se
  bahar nahi ja sakta.
- SPA mein click target khud remove ho jaye (bina navigation) toh
  reconcile 250ms tak navigation-start ka wait kar sakta hai.
- Approval abhi CLI command hai; user ke saamne approval text dikha kar
  haan lena terminal UI ka kaam hai, yahan sirf text + ek-approval
  structure hai.
- Currency minor unit 100-per-major assume karta hai (INR/USD/EUR);
  zero-decimal currencies (JPY) ke liye formatting alag chahiye hogi.
