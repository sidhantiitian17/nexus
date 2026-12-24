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
nexus bundle declare --file manifest.json   # bundle id + tumhare liye command
sudo -k nexus approve bundle <code>         # sirf tum, apne terminal aur password se
nexus bundle approve --id <id>              # sign ko store mein lagata hai; khud approve nahi karta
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

Approval sirf insaan ka hai (2026-12-22). Agent `declare` kar sakta hai, approve nahi: `bundle approve`
bina sign ke `BUNDLE_HUMAN_ONLY` deta hai. Sign root ki key se banta hai aur poore manifest ke hash, store
file aur samay par hota hai; store padhne wala har process use jaanchta hai. Sign ke baad alag se kuch
chalana zaroori nahi, agla use khud use lagata hai. Details aur hadd: [HUMAN-APPROVAL.md](HUMAN-APPROVAL.md).

### Page kya bhej sakta hai (2026-12-22)

`click` aur `press` se kharidari ya order nahi hota. Button ka naam nahi padha jaata; rule network par hai:
page ki har request jo GET, HEAD ya OPTIONS nahi hai, browser se nikalne se pehle ruk jaati hai, jab tak

- uska exact path chunk ke `sends` mein na ho (`"sends": ["/login"]`, sirf us chunk ki sites par), ya
- `pay` chal raha ho, yaani us payment par insaan ka sign ho, ya
- hold mode mein insaan ne wahi request approve ki ho.

Ruki hui request par `click`/`press` `SEND_NOT_APPROVED` deta hai; ping ka `fetchBlocked.sends` ginti deta hai.
Web socket bhi page ko tabhi milta hai jab `sends` mein `ws:/path` ho. Test: `engine/sends_tests.rs`.

Bina `--bundle` wale session mein bhi yahi rok hai. Har site padhi ja sakti hai, click aur scroll chalta hai,
par GET, HEAD aur OPTIONS ke alawa request sirf isi machine ko ja sakti hai (`localhost`, `127.x`, `::1`).
Login ya search form ke liye us site ki permission chahiye. Action page ke do turn ruk kar jawab deta hai; jo
request uske baad ruke, agla jawab use `sendsStoppedSinceLastAnswer` mein ginta hai. Naap (23 Dec 2026, local
page, median, n=75): click 23.7 se 29.4 ms, halka page 33.9 se 37.3 ms, 60 file wala page 97 se 125 ms.

Yeh rule kya nahi pakadta: site jo GET par hi order le le; worker ya dusre origin ke frame ke andar ka web
socket; `sends` mein insaan ka diya hua path jo asal mein order karta ho; aur signed payment ke dauraan page ki
baaki requests.

Rules jo infrastructure enforce karta hai:

- `spend` action bina `budgetMinor` cap ke declare hi nahi ho sakta.
- Site pattern exact host ya `*.domain` (bare `*` invalid; wildcard bare
  domain ya lookalike suffix match nahi karta).
- Action sirf known Nexus ops; unknown action grant nahi ho sakta.
- Bundle id = manifest ke SHA-256 ka pehla 64 bit, sirf naam; sign poore hash par — jo approve kiya, wahi chalega;
  manifest badla toh naya bundle, nayi approval.
- Approvals-per-task structurally 1 hai: dusri approval error hai.
- `select`, `upload`, `drag`, `scroll` alag alag actions hain; `upload` ko chunk ke `files` (naam, path, sha256) chahiye.
  Details: [PAGE-ACTIONS.md](PAGE-ACTIONS.md).
- Expiry hadd: `expiresUnix` ab se 30 din se aage hai toh declare
  refuse (`BUNDLE_EXPIRY_TOO_FAR`) — ek approval saalon tak zinda nahi.
- Storage `$NEXUS_HOME/bundles.jsonl`, 0600/0700, symlink refuse, corrupt
  ya tampered snapshot (cap badha kar) fail-closed. Store I/O failure
  (disk full, permission, read-only FS) `BUNDLE_CORRUPT` nahi banta —
  kind ke saath `BUNDLE_IO_*` code aata hai (BUNDLE-IO-01,
  docs/ERROR-CONTRACT.md); refuse phir bhi fail-closed hi hota hai.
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
steps individually gate hote hain. api bundle-grantable nahi.
Ping bundle status (approvals/spent/remaining) deta hai.

OBSERVE-GRANT-01 (2026-12-21): `observe` ab bundle-grantable hai.
Woh sabse kam-privilege wala read hai (sirf numeric state rows — text,
naam, field value, URL kuch nahi), phir bhi pehle bundle `extract`
(poora text) grant kar sakta tha aur `observe` nahi, jo agent ko
bhaari read par majboor karta tha. Ab `[navigate, observe]` jaisa
least-privilege bundle declare/approve hokar chalta hai; observe
grant na ho toh `BUNDLE_NOT_ALLOWED` (pehle
`BUNDLE_ACTION_NOT_ALLOWED` tha), aur observe dispatch se pehle
discover/extract ki tarah dobara authorize hota hai taaki gate aur
read ke beech commit hua foreign navigation state rows na de de.
Proof: `reports/observe-grant-proof.py` 18/18 do runs (RED 3/7),
raw `reports/baseline-logs/observe-grant-01.log`.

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

## Egress guard (2026-12-19, EGRESS-01)

FETCH-01/POPUP-01 ka khula asset limit band: bundle territory ab
har network request par lagti hai, sirf documents par nahi. Fetch
patterns se `resourceType` filter hata — main session aur har
guarded popup/OOPIF session par har request pause hota hai aur
wahi bundle guard host authorize karta hai (`egress_allow` pure
decision, cdp.rs). Foreign script page privileges ke saath code
chalata hai, foreign pixel/fetch/beacon page data bahar le jaata
hai, foreign stylesheet selector-based exfiltration kar sakta hai
— teeno ek hi rule se band: undeclared host ko koi network request
nahi jaayegi. Bundle author CDN host declare kare toh woh chalega
(wildcard chunks maujood hain); non-bundle mode par koi asar nahi.

- Blocked subresource `Fetch.failRequest {BlockedByClient}` se
  network error banta hai jo page handle kar sakta hai (script
  onerror, fetch rejection, broken image) — synthetic 204 page
  code se jhooth bolta ki data aa gaya. Document ka 204 page-
  preservation wala raasta waisa hi hai. Foreign server kabhi hit
  nahi hota; ping `fetchBlocked.egress` count aur `lastHost` deta
  hai (host only, query kabhi nahi).
- Non-document `data:` URL allowed hai — inline bytes hain, koi
  server hit hota hi nahi. `data:` document guard ke paas jaata
  hai aur refuse hota hai. `blob:` ka inner origin declared ho
  tabhi chalega; `file:`/extension/ajeeb schemes fail-closed.
- Guard ab per-subresource chalta hai, isliye parsed bundle store
  `(mtime, len)` key par cache hota hai: koi bhi store write
  (spend/approve/tamper) key badalta hai aur agla request fresh
  parse karta hai; expiry har request par live clock se judge
  hoti hai; failed load kabhi cache nahi hota.

Evidence: RED asal Chrome 159 fixture (`reports/egress-proof.py`,
raw `egress-01-red.json`): foreign script/css/pixel/exfil-POST/
beacon/websocket — har channel 5 hits. GREEN raw `egress-01.json`
mein hai (numbers PROGRESS-LOG mein). FETCH-01 aur POPUP-01 proofs
dobara PASS.

## Egress gate and worker guard (2026-12-20, EGRESS-02)

EGRESS-01 ka CDP Fetch guard WebSocket handshakes pause nahi karta tha aur
worker targets bina guard ke release hote the (freeze gate live RED:
`localhost` par 7 hits reported). EGRESS-02 do layers ko ek hi
`bundle_host_guard` rule se jodta hai:

- **In-process loopback SOCKS5 egress gate (`native/src/proxy.rs`)**:
  `start_egress_gate` Chrome spawn se pehle bind hota hai. Har TCP
  connection exact SOCKS5 parsing (no-auth only, CONNECT only,
  domain/IPv4/IPv6; malformed/truncated/empty/non-ASCII/control/`%`/port 0/
  BIND/UDP reject) se guzarta hai. Host `url` crate se normalize hota hai
  (lowercase, canonical IP, trailing dot preserved) aur `guard(host)`
  DNS lookup, direct dial, ya upstream CONNECT se **pehle** chalta hai.
  Denied reply `0x02` aur host-only `last_blocked_host`. `NO_PROXY` aur
  loopback/link-local sirf routing hints hain, kabhi guard bypass nahi.
  Upstream `CONNECT` exact HTTP `200` status maangta hai aur failure ya
  refusal par direct fallback kabhi nahi karta. Handshake/connect timeouts
  aur connection cap (`256`) enforced hain. `proxy_from_env_checked` sirf
  `http` proxy scheme accept karta hai; invalid configured proxy error
  banata hai (silent direct fallback nahi).
- **Launch aur network flags (`native/src/cdp.rs`, `native/src/engine.rs`)**:
  `LaunchOpts` mein `egress_guard` aur `egress_bundle_id` jode gaye;
  `Engine::launch_opts()` teenon launch sites (`start_prelaunch`, sandbox,
  `ensure_ready`) par use hota hai. Bundle mode mein Chrome flags:
  `--proxy-server=socks5://127.0.0.1:PORT`, `--proxy-bypass-list=<-loopback>`,
  `--disable-quic`, `--webrtc-ip-handling-policy=disable_non_proxied_udp`.
  Gate start failure = `EGRESS_GATE_FAILED`, non-bundle bridge failure =
  `PROXY_BRIDGE_FAILED`, invalid env proxy = `PROXY_CONFIG_INVALID`.
  `ensure_fetch_guard` gate ke bina ya alag bundle id wale Chrome ko
  close aur refuse (`EGRESS_GATE_REQUIRED`) karta hai. `bundle_status`
  `proxyEgress {allowed, blocked, lastBlockedHost}` alag expose karta hai.
- **Worker target guard (`native/src/cdp.rs`)**:
  `GuardedKind::Worker` joda gaya. `worker`, `shared_worker` aur
  `service_worker` targets `egress_allow("Worker", ...)` se judge hote
  hain: declared, `blob:` declared, `data:`, aur empty URL
  `GuardedRelease` hote hain; foreign ya unparseable URL `TerminateWorker`
  (kabhi resume nahi, close + `egress` count + host-only `last_host`).
  `Fetch.enable` ack par resume; worker `-32601` error par sirf active
  egress gate ke saath gate-only resume; kisi bhi dusre error (ya gate ke
  bina `-32601`) par terminate. Detach `guarded_sessions` aur
  `pending_guarded_release` dono saaf karta hai. Blocked worker
  document/script/subresource hamesha `egress` mein count hota hai,
  `main` ya `popup` mein nahi.

Live proof (2026-12-20, release binary, declared `127.0.0.1`, foreign
`localhost`, server-side hit oracle): RED foreign hits **7** (page/blob/
declared/shared/service worker WebSocket + shared/service worker fetch)
→ GREEN foreign hits **0**, checks **20/20**; page aur blob/declared/
shared/service — har worker type ka declared fetch aur declared
WebSocket echo chala, service worker ka foreign WebSocket attempt record
hua aur `error` aaya, declared WSS echo chala aur foreign WSS `error`.
WebRTC: bundle mode mein ICE candidates **0** (gathering complete),
non-bundle control mein **2** host candidates; foreign STUN UDP packets
bundle mein **0** (is VM mein UDP send loopback par bhi `EPERM` hai,
isliye packet-level positive control yahan measure nahi ho sakta —
`--webrtc-ip-handling-policy` switch naam installed Chrome binary mein
verify kiya gaya). Non-bundle positive control mein foreign hits **11**,
foreign WS aur WSS echo chale, isliye zero meaningful hai. `NO_PROXY=*`
ke saath bhi wahi proof **20/20** PASS. EGRESS-01 proof dobara **14/14**
(foreign script/css/pixel/exfil/beacon/WebSocket sab 0). Declared
external `https://example.com/` SOCKS gate → upstream CONNECT se khula
(status 200); foreign `https://example.org/` navigation
`BUNDLE_NOT_ALLOWED`. Invalid env proxy (`socks5://...`) launch par
`PROXY_CONFIG_INVALID` se fail-closed; explicit `:80` proxy port aur
empty-password token auth parse hote hain (unit tests). Regression:
fmt/clippy clean, native **658 pass** (lib 78 + main 540 + supervisor 40,
2 ignored), Node **84 pass** (52 unit + 2 e2e + 30 worker).

## Honest limits

- Egress guard bundle mode tak seemit hai (territory wahi hai).
  Declared host par chalne wala code bundle ke andar maana jaata
  hai — declared host khud compromised ho toh guard nahi bachaata.
- Connect-time enforcement: pehle se khula hua declared WebSocket
  bundle expiry ke baad alive reh sakta hai (naye connections deny
  hote hain).
- Territory host-only hai, isliye declared host par koi bhi port
  allowed hai.
- Persistent profile ke HTTP cache mein pehle se maujood foreign
  script us worker mein chal sakta hai jahan CDP `Fetch` support na
  ho (`-32601`); network egress phir bhi SOCKS5 gate se band rehta hai.
- Redirect-to-foreign, prelaunch bundle mode, persistent-profile cache
  aur WebTransport cells abhi live measure nahi hue; upar wale numbers
  sirf measured cells ke hain.
- Territory host-naam par hai: declared naam agar DNS se loopback/private
  address par resolve ho toh gate wahi dial karega (declared naam ka
  matlab owner ne us host ko territory maana). Local DNS lookup ka
  leakage alag se measure nahi hua.
- Env proxy parsing sakht hai: `https://`, `socks5://` ya bina-scheme
  proxy variable launch rok deta hai (`PROXY_CONFIG_INVALID`), chahe
  baad wala variable valid ho — silent direct fallback kabhi nahi.
  Legacy bridge ka CONNECT wait ab 10s hai (pehle 30s).
- Guarded worker requests Nexus ke CDP pump (op execution) ke dauraan
  answer hote hain; agent idle ho toh background worker fetch agle op
  tak paused reh sakta hai (existing Fetch-guard architecture).
- Popup ka address sirf bundle mode mein jaancha jaata hai; non-bundle mode mein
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
- Currency minor unit 100-per-major assume karta hai (INR/USD/EUR);
  zero-decimal currencies (JPY) ke liye formatting alag chahiye hogi.

## Worker reuse (2026-12-21, WORKER-REUSE-01)

Parallel workers pehle single-use the: har task ek fresh Chrome
launch khaata tha, aur wahi CPU/task ka sabse bada hissa tha
(measured 1.348 CPU-s/task, 12-task gated fixture, jobs=2).
Reuse opt-in hai: `nexus parallel run --warm-reuse`
([WARM-CONTEXT.md](WARM-CONTEXT.md)). Flag ke bina har task ko naya worker
milta hai. Flag ke saath bhi worker tabhi agla task leta hai jab:
transport poora saaf raha ho, worker ne kabhi provisioned secrets
na liye hon, run cancel na hua ho, worker 50-task cap ke andar ho,
aur post-task `reset` dono baatein sabit kare: bilkul naya
BrowserContext (`isolation:"fresh_context"`) aur khaali cookie jar
(`cookiesCleared:true`, engine jar dobara padh kar hi ye deta hai).
Checkout pehle jaisa hi exact origin-pin maangta hai, isliye reused
worker sirf usi origin ke task ko milta hai jis ke liye spawn hua
tha. Secret-declaring task hamesha fresh worker leta hai aur woh
worker kabhi reuse nahi hota.
`task_finished` ab `workerId`, `workerReused`, `resetVerified`
deta hai; `run_finished` mein `workersSpawned`/`workersReused`/`warmReused`.
Purane reset (ek hi context, storage saaf) par measured (usi fixture, asal Chrome, nobody): 12 task, 2 worker,
10 reused, har task ko pichhla cookie/localStorage canary nahi
dikha, CPU/task 0.462 aur 0.384 CPU-s (do runs), wall
13.6s -> 4.9/3.9s. Multi-origin run mein pin mismatch par
worker recycle hokar fresh spawn hota hai, isliye bachat
same-origin batches mein sabse zyada hai.
