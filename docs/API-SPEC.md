# Website-to-API compiler (`nexus api-spec`)

Discover snapshot + recorded flow se typed API spec banta hai, jo existing
parameterized replay se chalta hai. Koi naya execution path nahi.

```bash
nexus api-spec input.json --emit-replay search.jsonl [--check-params '{"query":"x","age":42}']
nexus replay search.jsonl --spec spec.json --compact --params '{"query":"alpha-42","age":42}'
```

Input: `{name, url, discover:{url, elements:[...], observed?:[...]},
flow:[steps], params?:{...}, allowUnverifiedExtract?:bool}`
Output spec: `{version:2, name, url, origins:[...], pages,
params:[{name,type,required,description}], replaySha256, returns:[{target,mode,verified}],
unverifiedExtracts, unverifiedReads, replay:[steps]}`

Rules (fail-closed):
- Param type fill target ke element type se infer hota hai
  (number/email/boolean/date/secret/string); declared type override kar sakta hai.
- `fill/click/press` target discover snapshot mein hona lazmi; refs (`e3`)
  stable `#id` mein rewrite hote hain (refs har epoch rotate hote hain).
- `extract` target ko usi page ki evidence chahiye (APISPEC-03, neeche);
  `wait/assert` non-interactive node par ho sakte hain (runtime par
  fail-closed hote hain).
- Disabled target par fill/click reject; unused declared param reject;
  flow op allowlist: navigate/discover/fill/click/press/extract/wait/assert.
- `--check-params` caller params ko spec types ke against validate karta hai
  (APISPEC-04 neeche: origin-bound URLs, scheme/host param compile par hi
  reject).

Measured (local fixture, VM, 2026-12-18): raw discover 609 B, spec 968 B
(ek baar ka kharcha), compile 2.96 ms, replay median 2163 ms cold
(Chrome launch samet), 3 alag params par 3 sahi results.

## Multi-page flows (APISPEC-02, 2026-12-18)

Flow mein `discover` step ke saath `snapshot:{elements:[...]}` dene se page
transition mark hota hai. Uske baad ke targets sirf us page ke snapshot se
verify hote hain — pichle page ka ref/`#id` stale maana jaakar reject hota hai
(pehle page-2 ka ref chup-chaap page-1 ke element par misbind ho sakta tha).
Snapshot compile-time evidence hai, replay mein strip ho jata hai (plain
`discover` chalta hai). Spec mein `pages` count aur har return mein
`page` (0-based) + `verified` (target us page ke discover mein tha ya nahi)
aata hai. Snapshot sirf `discover` step par allowed hai; malformed snapshot
fail-closed reject.

Measured (2-page local fixture, VM, non-root, 2026-12-18): compile 2.7 ms,
spec 1140 B, replay median 2226 ms cold (Chrome launch samet), 3 alag
param sets par 3 sahi `FINAL:<query>:<code>` results, stale page-1 target
compile par reject (rc=2). Raw: reports/baseline-logs/apispec-02.json,
script reports/apispec2-proof.py.

## Page actions (APISPEC-06, 2026-12-23)

`select`, `upload`, `drag` aur `scroll` flow mein chalte hain. Target (aur drag ka `to`) us page ke discover ya, drag
aur scroll ke liye, `observed` mein hona chahiye. `select` ka `value`/`label` param ho sakta hai; `file`, `to`, `by`
literal hi rehte hain. Details: [PAGE-ACTIONS.md](PAGE-ACTIONS.md).

## Verified extract (APISPEC-03, 2026-12-20)

Discover sirf interactive nodes list karta hai — result divs usme kabhi
aate hi nahi, isliye pehle har asal result-extract chup-chaap
`verified:false` ke saath compile ho jata tha. Ab extract target ko
usi page ki evidence chahiye:

- `evidence:"discover"` — target us page ke discover elements mein hai.
- `evidence:"observed"` — recording ke asal extract se evidence:
  `discover.observed` (page 1) ya snapshot ka `observed` (baad ke pages)
  mein `{id, tag?, text?}` entry. Spec mein text nahi jaata (page content
  untrusted hai) — sirf `observedTextSha256` + `observedTextLen`
  fingerprint jaata hai.
- Evidence na ho toh compile fail-closed reject hota hai
  (`extract target not verified: #x`). Explicit opt-in
  `"allowUnverifiedExtract": true` par compile hota hai, par spec
  `unverifiedExtracts` count mein saaf bolta hai aur return
  `evidence:"none"` rehta hai. Non-boolean opt-in reject.
- Observed validation fail-closed: duplicate id, discover element se
  takraata id, khaali/whitespace id, 4096 chars se lamba text — sab reject.
  Evidence page-scoped hai: dusre page ki evidence verify nahi karti.
- Har return mein `asserted` bhi hai: flow mein usi page par usi target
  ka baad wala `assert` step hai ya nahi — yani spec khud apna result
  check karta hai ya sirf nikaalta hai, ye dikhta hai. Compiler khud
  assert insert nahi karta (parameterized results par recorded text ka
  assert galat hota).

Migration: purane inputs jinme result-div extract bina evidence ke tha
ab reject honge — recording se `observed` jodo (sahi raasta) ya
`allowUnverifiedExtract` explicit set karo. reports/apispec-proof.py
aur apispec2-proof.py dono asal recorded evidence par migrate hue.

Measured (2-page local fixture, VM, non-root, Chrome 159, 2026-12-20):
bina evidence compile rc=2 `APISPEC_INVALID`; observed ke saath compile
3.06 ms, `verified:true evidence:"observed"`, sha/len recorded text se
exact match, spec mein page text kahin nahi; wrong-page evidence rc=2;
replay 2 param sets par exact `FINAL:<query>:<code>`. 14/14 checks.
Raw: reports/baseline-logs/apispec-03.json, script reports/apispec3-proof.py.

Honest limits: evidence compile-time hai — site badal jaaye toh replay
extract runtime par fail hoga, compile-time proof site ke future ki
guarantee nahi. Observed text ka hash sirf fingerprint hai; replay ke
result ko recorded text se milana caller ka kaam hai (parameterized
flows mein text badalta hai, isliye compiler match enforce nahi karta).

## Fail-closed guard (APISPEC-04)

Compiler ab allowlist boundary hai, clone-and-rewrite nahi (lane07 probe:
24 cases mein 22 bypass compile ho gaye the; ab 21 reject + 2 CSS-escape
se safe-compile + baseline legit):

- **Unknown fields fail-closed:** top-level, `discover`/snapshot,
  `observed`, param declaration aur per-op step field allowlist. Runtime
  alias (`selector`/`ref`/`attr`/`secretRef`/`browse`, target object)
  compile par reject — unverified target ya undeclared secret dependency
  spec mein ghus hi nahi sakti. `target` sirf string ref/`#id`, current
  page snapshot se bound. Step `id` lazmi aur unique.
- **Ek placeholder syntax:** exact `{{name}}`. `${...}` (runtime
  substitute karta hai, purana compiler dekhta hi nahi tha), spaced naam,
  unclosed/stray braces — har replay-bound string mein reject. Snapshot
  evidence scan nahi hoti; sirf evidence mein mentioned param unused hai.
- **Origin scope:** har page apna origin declare karta hai
  (`discover.url`, snapshot ka `url`); spec `origins` emit karta hai.
  Spec/navigate URL ka scheme+authority literal http(s) aur declared
  origin mein hona lazmi; param sirf path/query/fragment mein. Scheme/
  host/userinfo/port caller kabhi nahi chun sakta — `{{url}}`,
  `{{scheme}}://...`, `https://{{host}}/` compile par hi reject.
  Target ops ke baad navigate (ya dusre origin par) page UNKNOWN kar
  deta hai: snapshot re-anchor ke bina target op reject, stale snapshot
  se verified misbind band.
- **Snapshot integrity:** duplicate ref/id reject (disabled element
  chup-chaap overwrite nahi), id CSS-escape hokar selector banta hai
  (`result,body` -> `#result\,body`, selector list kabhi nahi), id-less
  element unbindable (target karne par reject), observed evidence ke
  liye recorded `text` lazmi (fingerprint hi evidence hai).
- Extract `mode` literal `text|value|html`; `asserted` sirf value
  assert (equals/contains/matches) se, visible-only se nahi. Wait/assert
  unverified target bhi reject, opt-in par `unverifiedReads` count.
  Param type conflict aur secret downgrade reject; secret param sirf
  exact fill value mein, URL/other sink mein nahi.
- `--check-params` spec ko dobara check karta hai: `origins` lazmi
  (purana spec recompile karo), step allowlist, placeholder syntax,
  typed values (number finite, email/date asal parse), aur substitution
  ke baad har URL proper parse + origin declared list se match.

Migration: purane inputs mein `discover.url` (aur har snapshot ka `url`)
jodo, spec/navigate URL literal origin par rakho (param path/query mein),
`${...}` ko `{{...}}` karo, aur step alias fields hatao. Verified
extract (APISPEC-03) semantics waise ke waise hain.

Honest limits: click/press se hone wala navigation compiler ko dikhta
nahi — page transition ke baad snapshot insert karna recorder ka
contract hai. Evidence ab bhi caller-supplied attestation hai, recording
se bound proof nahi.

## Spec/replay binding (APISPEC-05)

Compile ab spec mein `replaySha256` emit karta hai: `replay` steps ka
canonical hash — har step recursively key-sorted canonical JSON, ek
line per step (har line + `\n`), SHA-256 hex. Key order badalne se
hash nahi badalta; ek bhi step badla/extra/reorder hua toh badal jaata hai.

`nexus replay <file.jsonl> --spec <spec.json>` (spec object, ya
`api-spec` output envelope `{result:spec}`) execute ya dry-run se
PEHLE binding verify karta hai, fail-closed (koi step execute nahi,
`APISPEC_INVALID`, rc=1, `details.stepsExecuted:0`):

- Spec parse fail, ya `replaySha256` missing/malformed (purana spec)
  -> refuse, recompile hint ke saath.
- Spec ke apne `replay` steps ka hash `replaySha256` se match nahi
  -> refuse (spec tamper/stale).
- Replay file ke steps (non-empty lines, har line JSON) ka hash match
  nahi -> refuse (replay file spec se bound nahi / tampered).
- `--params`/`--params-file` diye gaye hon toh `validate_params` se
  typed + origin check bhi; fail par refuse. Params na diye hon toh
  param check nahi hota.
- Sab pass toh replay normal chalta hai aur result mein
  `specBound:true` + `replaySha256` evidence aata hai (compact mein bhi
  rehta hai, terse mein `sb:1`). `--spec` replay mode ke bahar refuse.

Honest limits: binding opt-in hai — bina `--spec` replay ab bhi unbound
hai (backward compat). Hash integrity hai, authenticity/signature
nahi: same-UID attacker spec + replay dono badal kar hash dobara
compute kar sakta hai. Hash sirf replay steps ko bind karta hai;
`origins`/`params` jaise dusre spec fields hash mein nahi hain (woh
`validate_params` se re-check hote hain jab params diye jaayein).
Asli authenticity ke liye signed spec chahiye hoga, jo abhi nahi hai.

## Whole-spec binding (APISPEC-06)

APISPEC-05 ka hash sirf replay steps bind karta tha: compile ke baad
`origins` widen karna, param `type` downgrade, `required:false`,
`url`/`secrets`/`returns`/`name`/`pages`/`version` badalna, ya unknown
top-level field jodna — sab `specBound:true` ke saath pass ho jaata tha
(`validate_params` sirf woh tamper pakadta tha jo tampered spec se hi
inconsistent ho, aur sirf jab params diye jaayein).

Compile ab `specSha256` bhi emit karta hai: poore spec object ka
canonical JSON (recursively key-sorted, dono hash fields
`replaySha256`/`specSha256` hata kar) ka SHA-256 hex. `--spec` verify
execute/dry-run se pehle, fail-closed, is kram mein check karta hai:

- Spec JSON object nahi, ya unknown top-level field hai -> refuse.
- `replaySha256` ya `specSha256` missing/malformed (purana
  APISPEC-05 spec) -> refuse, recompile hint ke saath.
- Poora spec `specSha256` se match nahi -> refuse (koi bhi field
  tamper: origins/params/url/secrets/returns/steps).
- Phir APISPEC-05 wale checks waise ke waise: spec ke apne steps aur
  replay file ke steps `replaySha256` se, aur params diye hon toh
  `validate_params`.

Sab pass toh result/error-details mein `specBound:true` ke saath dono
hash (`replaySha256` + `specSha256`) evidence aate hain; compact mein
dono rehte hain, terse mein `sb:1`. Key order badalne se koi hash nahi
badalta.

Honest limits: binding ab bhi opt-in hai (bina `--spec` replay unbound).
Dono hash integrity hain, signature nahi: same-UID attacker spec +
replay dono badal kar dono hash recompute kar sakta hai. Asli
authenticity ke liye signed spec chahiye hoga, jo abhi nahi hai.

## Signed spec (APISPEC-07)

APISPEC-05/06 ke hash integrity hain, signature nahi: same-UID
attacker spec + replay dono badal kar dono hash recompute kar sakta
tha aur `specBound:true` mil jaata tha. APISPEC-07 Ed25519 signature
jodta hai, pin ko trust anchor bana kar:

```bash
nexus api-spec --gen-sign-key sign.key
# -> {"ok":true,"op":"api-spec","result":{"signerPubkey":"<64hex>","created":true}}
#    key file 0600, overwrite refuse, private key kabhi print nahi
nexus api-spec input.json --emit-replay search.jsonl --sign-key sign.key > spec.json
nexus replay search.jsonl --spec spec.json --spec-pubkey <64hex> --params '{...}'
```

- `--sign-key` compile ke baad spec mein `signerPubkey` (64 lowercase
  hex) + `signature` (128 lowercase hex) jodta hai. Signature
  material domain-separated hai:
  `nexus-apispec-v1\n<specSha256>\n<replaySha256>`. Dono signature
  field `specSha256` se excluded hain (hash fields ki tarah), isliye
  signing se hash nahi badalta. Sign-key file group/other-readable
  (0644 jaisi) ya malformed ho toh refuse; stale/tampered spec sign
  nahi hota.
- `--spec-pubkey <64hex>` replay-only hai aur `--spec` maangta hai;
  duplicate/typo/missing-value CLI strict refuse. Verify
  execute/dry-run se pehle, fail-closed (`APISPEC_INVALID`, rc=1,
  `details.stepsExecuted:0`):
  - pin diya + spec unsigned -> refuse.
  - spec signed + pin nahi -> refuse (bina trust anchor signature
    kuch prove nahi karta).
  - `signerPubkey` pin se match nahi (attacker apni key se re-sign)
    -> refuse.
  - signature/signer malformed, ya tamper + dono hash recompute par
    signature verify fail -> refuse.
  - pin malformed (64 lowercase hex nahi) -> refuse.
- Sab pass toh result/error-details mein `specBound:true` + dono
  hash ke saath `specSigned:true` + `signerPubkey` evidence aata hai;
  compact mein bhi rehta hai, terse mein `sb:1` ke saath `ss:1`.
- Unsigned spec + bina pin: APISPEC-06 behaviour waisa ka waisa.

Honest limits: pin out-of-band trust anchor hai — pin jahan se aaya,
bharosa wahi tak; sign key compromise ho jaaye toh signature bekaar
(attacker sahi key se sign kar dega); bina `--spec` replay ab bhi
unbound hai (opt-in); unsigned + bina pin par hash-recompute attacker
ab bhi pass hota hai — authenticity sirf signed + pinned raaste par
hai.

## Spec expiry binding (APISPEC-08)

Bound/signed spec kabhi expire nahi hota tha: purana spec (stale
origins/params) hamesha replay ho sakta tha, aur uski lifetime
bound karne ka koi raasta nahi tha. APISPEC-08 optional expiry
jodta hai:

```bash
nexus api-spec input.json --emit-replay search.jsonl --spec-ttl-secs 3600 [--sign-key sign.key] > spec.json
nexus replay search.jsonl --spec spec.json [--spec-pubkey <64hex>] --params '{...}'
```

- `--spec-ttl-secs <positive int>` compile ke baad spec mein
  `expiresAtUnix` (integer unix seconds > 0) = ab + ttl set karta
  hai, phir `specSha256` recompute hota hai, aur signing uske baad
  hoti hai. Yani expiry whole-spec hash ke andar hai aur signed
  spec mein signature ke andar bhi: expiry badhaana hash todta hai,
  hash recompute karne par bhi pinned signature verify fail hota
  hai. ttl 0/negative/float/non-integer/overflow, duplicate flag,
  typo, aur `--gen-sign-key` ke saath combine — sab CLI strict
  refuse. Bina flag field absent rehta hai, purana behaviour waisa
  ka waisa.
- Verify execute/dry-run se pehle, fail-closed (`APISPEC_INVALID`,
  rc=1, `details.stepsExecuted:0`), unsigned spec par bhi (field
  hash-bound hai): `expiresAtUnix` malformed ho (string/float/
  bool/0/negative/null) toh refuse; `now >= expiresAtUnix` ho toh
  expired refuse recompile hint ke saath (boundary second bhi dead
  hai). Expired/malformed-expiry spec sign bhi nahi hota.
- Sab pass toh result/error-details mein `specBound:true` ke saath
  `specExpiresAtUnix` evidence aata hai; compact mein bhi rehta
  hai (refusal details mein bhi, jab expiry positive integer ho),
  terse mein `sb:1` ke saath `se:1`.

Honest limits: expiry opt-in hai — field absent matlab koi expiry
nahi, purane spec chalte rahenge. Expiry local clock par nirbhar
hai; clock skew boundary ko utna hi shift kar deta hai. Revocation
nahi hai: expiry se pehle spec wapas lene ka raasta nahi (sign key
rotate karke naya pin dena hi ekmatra cut-off hai, signed raaste
par). Unsigned spec par hash-recompute attacker expiry bhi badha
sakta hai — authenticity sirf signed + pinned raaste par hai.

## Default fail-closed + library-bound spec (APISPEC-09)

Decision 2026-12-23: library spec ke liye signature, pin aur
expiry teeno lazmi; local dev ke liye explicit opt-out. Pehle ye
sab opt-in tha (unsigned/no-expiry/bina-spec replay chup-chaap chal
jaata tha) — **ye backward-compat jaan-boojh kar toda gaya hai**:

```bash
# Library spec compile: sign key lazmi, default 30-day expiry
nexus api-spec input.json --library --sign-key sign.key --emit-replay search.jsonl > spec.json
# Library/pinned replay (default raasta)
nexus replay search.jsonl --spec spec.json --spec-pubkey <64hex>
# Local dev opt-out (explicit, evidence ke saath)
nexus replay search.jsonl --allow-unsigned [--spec unsigned-spec.json]
```

- **Default replay fail-closed hai.** `--spec` ke saath teeno
  lazmi: Ed25519 signature, matching `--spec-pubkey` pin, aur
  present + valid + unexpired `expiresAtUnix`. Ek bhi missing/
  expired/mismatch/malformed = refuse execute se pehle
  (`APISPEC_INVALID`, rc=1, `details.stepsExecuted:0`).
  Bina `--spec` replay bhi default refuse hota hai.
- **`--allow-unsigned` sirf local-dev opt-out hai** (replay-only,
  singleton, strict CLI; replay ke bahar/duplicate/typo refuse).
  Iske saath bina-spec, unsigned spec, ya signed-but-no-expiry
  spec chal sakta hai; jab opt-out ne asal mein koi requirement
  waive ki ho toh result/compact evidence mein `unsignedDev:true`
  (terse `ud:1`) aata hai, bina-spec par `specBound:false` ke
  saath. Pin diya gaya ho toh opt-out pin ko waive nahi karta —
  signature match phir bhi lazmi hai.
- **`api-spec --library`** spec mein `libraryBound:true` stamp
  karta hai (whole-spec hash ke andar, isliye signature ke andar
  bhi), `--sign-key` ke bina refuse hota hai, aur
  `--spec-ttl-secs` na diya ho toh default 30-day
  (2,592,000s) expiry stamp hoti hai. Library-bound spec par
  `--allow-unsigned` hamesha refuse hai — fully valid library
  spec par bhi, aur haath se marker lagaya unsigned spec bhi
  opt-out se nahi chalega. Marker strip/badla toh hash/signature
  verify fail. Safal library replay evidence mein
  `libraryBound:true` (terse `lb:1`) aata hai.
- Local unsigned compile ab bhi mumkin hai (compile creation hai,
  execution nahi; gate replay par hai) — lekin aisa spec default
  replay mein refuse hoga.

Honest limits: pin ab bhi out-of-band trust anchor hai; sign-key
compromise signature ko bekaar karta hai; revocation nahi hai
(key rotate + naya pin hi cut-off hai); expiry local clock par
hai. `--allow-unsigned` jaan-boojh kar local dev ke liye kamzor
raasta hai — evidence flag dikhta hai, lekin jo chalane wala flag
lagata hai wo khud zimmedaar hai; library raaste par ye flag
kabhi kaam nahi karta. Public library/signing authority ab bhi
nahi hai (local library hi hai), release gate FAIL/NO-GO hai.

## Signed revocation list (APISPEC-10)

Expiry akela expiry se pehle cut-off nahi deta tha: stale/compromised
spec ya compromised signer `expiresAtUnix` tak chalta rehta tha.
APISPEC-10 signed, fresh revocation list jodta hai:

```bash
# input.json: {"revokedSpecSha256":["<64hex>"],"revokedSignerPubkeys":[],"ttlSecs":3600}
nexus api-spec --make-revocations input.json --sign-key sign.key > revocations.json
nexus replay search.jsonl --spec spec.json --spec-pubkey <64hex> --spec-revocations revocations.json
```

- List shape fixed hai: `version:1`, `signerPubkey`, `issuedAtUnix`,
  `expiresAtUnix`, `revokedSpecSha256`, `revokedSignerPubkeys`,
  `signature` (domain-separated canonical JSON par Ed25519).
  Creation par unknown input field, malformed/duplicate entry, aur
  `ttlSecs` 1..90 din ke bahar — sab refuse. Entries sorted sign hoti
  hain; sign key 0600-only, private kabhi print nahi.
- Replay par `--spec-revocations` sirf `--spec` ke saath chalega aur
  pin lazmi hai: list signer pin se match na kare, list
  tampered/unknown-field/malformed/unsorted/duplicate entry wali ho,
  future-issued ho, expired ho, ya lifetime 90 din se zyada ho —
  sab execute se pehle fail-closed (`APISPEC_INVALID`,
  `stepsExecuted:0`). Missing/malformed file bhi refuse, kabhi
  "koi revocation nahi" nahi samjha jaata.
- List spec ka `specSha256` ya signer naam le toh spec revoked
  refuse hota hai — expiry baaki ho tab bhi. `--allow-unsigned`
  revocation check kabhi waive nahi karta.
- Safal check par evidence `revocationsChecked:true` +
  `revocationExpiresAtUnix` (compact mein bhi, terse `rv:1`).

Honest limits: list runner tak pahunchaana operator ka kaam hai —
list na di toh revocation check nahi hota (evidence ki absence hi
yeh kehti hai); freshness list expiry + local clock par hai;
compromised key aisi list sign kar sakta hai jismein entry hi na ho,
isliye list pin ki tarah trusted channel se aani chahiye. Public
revocation distribution/authority ab bhi nahi hai, release gate
FAIL/NO-GO hai.

## Library-bound spec ke liye revocation list lazmi (APISPEC-11)

APISPEC-10 ka honest limit tha: list na di toh revocation check
nahi hota. Library-bound spec public distribution ke liye hai
(APISPEC-09: signature + pin + expiry lazmi, `--allow-unsigned`
refuse), lekin bina list ke revoked library spec apni expiry
(default 30 din) tak chal sakta tha. APISPEC-11 yahi gap band
karta hai:

```bash
nexus replay search.jsonl --spec library-spec.json --spec-pubkey <64hex> --spec-revocations revocations.json
# bina --spec-revocations: APISPEC_INVALID refuse, stepsExecuted:0
```

- `libraryBound:true` spec replay par signed revocation list
  **required** hai: list absent ho toh execute se pehle
  fail-closed refuse (`APISPEC_INVALID`, `details.stepsExecuted:0`,
  message `--spec-revocations required for library-bound spec ...`).
  Valid empty signed list ke saath pass hota hai aur evidence
  `revocationsChecked:true` aata hai; revoked spec/signer pehle
  ki tarah refuse. `--allow-unsigned` library par pehle ki tarah
  refuse hai.
- Non-library spec unchanged hai: list optional hai, di toh
  enforce hoti hai, na di toh evidence ki absence hi batati hai
  ki check nahi hua.

Honest limits: non-library spec par list ab bhi optional hai;
fresh list runner tak pahunchaana operator ka kaam hai; public
revocation distribution/authority ab bhi nahi hai; freshness list
expiry + local clock par hai; release gate FAIL/NO-GO hai.

## Library-bound replay par revocation list freshness (APISPEC-12)

APISPEC-11 ke baad bhi list 89 din purani ho sakti thi (TTL max
90 din): stale empty list replay karke baad ki revocation expiry
tak chhupayi ja sakti thi. APISPEC-12 library-bound replay par
freshness lazmi karta hai:

- `libraryBound:true` spec par signed revocation list ka
  `issuedAtUnix` age **<= 7 din (604800s)** hona chahiye:
  `now - issuedAtUnix > 7 din` ho toh execute se pehle
  fail-closed refuse (`APISPEC_INVALID`, `stepsExecuted:0`,
  message `revocation list stale for library-bound spec ...
  fetch a fresh signed revocation list issued within 7 din`),
  chahe list expiry future mein ho. Age exactly 7 din pass hai
  (boundary injected-clock unit test mein pinned hai). Freshness
  signature verification ke baad check hoti hai, taaki sirf
  authentic list hi stale refuse kare.
- Evidence mein ab `revocationIssuedAtUnix` bhi aata hai
  (`revocationsChecked:true` + `revocationExpiresAtUnix` ke
  saath, compact mein bhi; terse `rv:1` unchanged), taaki list
  ki age audit ho sake.
- Non-library spec unchanged hai: stale-but-unexpired list wahan
  purane rules se chalti hai (list optional, di toh enforce,
  revoked naam ho toh refuse) — freshness bound sirf
  library-bound (public distribution) path par hai.

Honest limits: operator ko library list kam se kam weekly
refresh karke runner tak pahunchaana hoga; non-library par stale
list ab bhi chal sakti hai; freshness local clock par hai (clock
skew boundary shift karta hai); public revocation
distribution/authority ab bhi nahi hai; release gate FAIL/NO-GO
hai.

## Library-bound spec remaining-lifetime cap (APISPEC-13)

APISPEC-09 ka library default 30-din expiry sirf tab lagta tha jab
`--spec-ttl-secs` absent ho: `--library --spec-ttl-secs 3153600000`
(100 saal) signed library spec bana deta tha aur replay fresh
revocation list ke saath century tak pass hota tha. APISPEC-13
library-bound remaining lifetime ko **90 din (7776000s)** par cap
karta hai (revocation list max TTL se aligned):

```bash
nexus api-spec in.json --library --sign-key key --spec-ttl-secs 7776000   # ok
nexus api-spec in.json --library --sign-key key --spec-ttl-secs 7776001   # refuse
```

- Compile time: `--library` ke saath ttl > 90 din refuse hai.
  Bina `--library` long ttl unchanged hai (explicit local choice).
- Verify time: library-bound spec par `expiresAtUnix - now > 90 din`
  ho toh execute se pehle fail-closed refuse (`APISPEC_INVALID`,
  `stepsExecuted:0`), chahe spec hand-crafted signed ho ya cap se
  pehle compile hua ho. Remaining exactly 90 din pass hai
  (injected-clock unit test mein boundary pinned hai).
- Library default 30-din expiry aur non-library behaviour unchanged.

Honest limits: cap remaining lifetime par hai, isliye 90 din se
zyada purana far-future spec tabhi chalega jab remaining 90 din ke
andar aa jaaye; cap local clock par hai (skew boundary shift karta
hai); public revocation distribution/authority ab bhi nahi hai;
release gate FAIL/NO-GO hai.
