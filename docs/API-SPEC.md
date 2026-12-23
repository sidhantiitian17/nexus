# Website-to-API compiler (`nexus api-spec`)

Discover snapshot + recorded flow se typed API spec banta hai, jo existing
parameterized replay se chalta hai. Koi naya execution path nahi.

```bash
nexus api-spec input.json --emit-replay search.jsonl [--check-params '{"query":"x","age":42}']
nexus replay search.jsonl --compact --params '{"query":"alpha-42","age":42}'
```

Input: `{name, url, discover:{url, elements:[...], observed?:[...]},
flow:[steps], params?:{...}, allowUnverifiedExtract?:bool}`
Output spec: `{version:2, name, url, origins:[...], pages,
params:[{name,type,required,description}], returns:[{target,mode,verified}],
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
se bound proof nahi. Replay khud spec maangta nahi (APISPEC-05: spec
hash / `replay --spec` binding baaki hai).
