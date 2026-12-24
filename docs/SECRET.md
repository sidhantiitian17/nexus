# Secret-blind credential provisioning (SECRET-01)

The agent should be able to log in without ever seeing the
password. A human provisions each secret once, bound to an exact
host; the agent names it by id and the engine resolves the value
internally at fill time.

## Provisioning (human, terminal)

```sh
nexus secret put --id bank-login --host bank.example.com   # value read from stdin
nexus secret list                                          # metadata only
nexus secret remove --id bank-login
```

The value is read from stdin only — never argv, which is visible
in process listings. No command prints a value back; `list` shows
id/host/field/created only.

## Agent use

```json
{"op":"fill","selector":"#pw","secretRef":"bank-login"}
```

`fill` takes either `value` (agent-known text) or `secretRef`,
never both. The reply is `{"filled":true,"confirmed":true,
"secretRef":"bank-login","length":N}` — length only, never the
value.

## Fail-closed rules

- **Exact host binding.** The secret fills only when the live
  main-frame host equals the bound host. Subdomains do not match.
  The binding is checked against the tracked host before Chrome
  launches and again against the live-refreshed host at the
  dispatch boundary (a JS navigation between the two checks
  re-verifies, and a document change fails as STALE_REF).
- **Plain fill never touches sensitive fields.** A plain
  `value` fill into a password/one-time-code field refuses with
  `PLAIN_FILL_SENSITIVE_FIELD` before any text is inserted —
  credential fields are `secretRef`-only, so an agent-known
  value can never be typed into them.
- **Sensitive targets only.** The target must be a password or
  one-time-code field, checked in-page before any text is
  inserted. Filling a secret into a visible field would let a
  later `extract` read it back, so that refuses with
  SECRET_TARGET_NOT_SENSITIVE.
- **No value in any channel.** The value is inserted with
  `Input.insertText` and confirmed by length only; it is never
  passed as a JS argument, never appears in replies, errors
  (redacted), list output, or the audit log. Extract and value
  assertions on sensitive fields were already blocked.
- **Audit.** Every resolution attempt appends
  `{ts,id,host,outcome}` to `secrets/audit.jsonl` (0600).
  Outcomes: `filled`, `failed`, `rejected:<code>`.

## Storage

`$NEXUS_HOME/secrets/<id>.json`, file mode 0600 in a 0700
directory, symlink refused, corrupt entries fail closed. Ids are
`[a-z0-9-]{1,64}`; hosts are exact hostnames (no wildcards, no
ports, no paths).

## Honest boundaries

- At rest the value is plaintext in a 0600 file — the same
  protection class as the browser profile's own cookies.
  Encryption with a co-located key would be theatre; a real
  upgrade path is an OS keychain or a hardware-backed store.
- Once filled, the page can read its own field (that is how
  login forms work). The guarantee is that the agent and every
  Nexus output channel stay blind, and that the secret can only
  ever be delivered to its bound host's sensitive field.
- A same-label field repurposed in place is invisible to the
  sensitivity check if it remains a password field on the bound
  host (same boundary as DIFF-03).
- Secret fill composes with permission bundles: under `--bundle`
  the `fill` action must be granted for the host as usual, and
  Fetch interception (FETCH-01) keeps foreign documents from
  loading at all.

## Parallel mode (`nexus parallel`)

A parallel `fill` step may carry `secretRef` with the same
semantics and gates as single JSONL mode:

- **Pre-spawn validation.** Before creating a journal or spawning
  any worker, the parent validates every declared `secretRef`
  against the parent vault: valid id, exists (`SECRET_NOT_FOUND`),
  exact origin host binding (`SECRET_HOST_MISMATCH`), length >= 4
  (`SECRET_VALUE_TOO_SHORT`), no `value` + `secretRef` together,
  and bundle authorization for `fill` at the task origin.
  Refusals emit `details.nextStep` and leave no journal.
- **Scoped provisioning and teardown.** Only the secrets declared
  by a task are written into that task's isolated worker home
  (`secrets/`, 0700 dir, 0600 file, symlink-refusing atomic
  write) — never via argv, env, stdout, journal, or logs. Warm
  pre-spawned workers carry no secrets. A worker that ever held
  provisioned secrets is single-use and never reused
  (WORKER-REUSE-01: only secret-free workers may serve a next
  task, after a verified reset); its `secrets/` directory and
  worker tree are removed on teardown, including after failure
  or kill.
- **Parent-side redaction.** On `run` and `resume` (gated and
  ungated, whether or not any task uses `secretRef`), the parent
  loads all parent-vault values via `values_for_redaction` (fail
  closed with `SECRET_STORE_CORRUPT` before spawning) into the
  engine's all-encodings `SecretRegistry` and redacts every
  worker-derived string (`stepResults`, errors, details,
  `nextStep`) before hashing, truncation/bounding, or emitting.
  The `secretRef` identifier itself is allowed in `stepResults`;
  the secret value never is.

## Discoverability (BLIND-WIZARD-LOGIN-01)

`discover` har element par `sensitive` flag deta hai (password /
one-time-code, `autocomplete` se bhi), taaki agent refusal se pehle
hi `secretRef` chune. Wrapped label (`<label>Password <input></label>`,
bina id/for) aur `aria-labelledby` bhi label dete hain. Poora blind
contract JSONL `{"op":"help"}` aur `nexus help ops` se milta hai --
browser khule bina. Live proof: `reports/blind-wizard-login-proof.py`
(wizard bina-id Next/Finish + login secretRef, 40/40).

## Canary matrix (CANARY-MATRIX-01)

Extract/assert/discover sirf user-visible content dete hain.
Registered-secret redaction un tokens ko nahi jaan sakta jo page
khud chhupa kar rakhta hai, isliye in-page visible rules hi gate
hain (native `JS_EXTRACT_ELEMENT`/`JS_ASSERT_SNAPSHOT` + JS driver
parity):

- **Hidden subtree** (extract text/html/value/structured aur
  assert-failure actual, teeno mein gayab): script/style/noscript/
  template, hidden input, sensitive field, `display:none`,
  `[hidden]`, `aria-hidden="true"`, `opacity:0`, far-offscreen
  (`rect.right < -100`, sirf horizontal -- neeche scroll kiya
  content bana rehta hai), fully-inset `clip-path`, zero-size
  `overflow:hidden`, closed `<details>` ka non-`<summary>` content.
- **Inherited text state**: `visibility:hidden`, `font-size:0`,
  transparent/rgba-alpha-0 `color` -- descendant override
  (`font-size:14px`, `color:black`, `visibility:visible`) phir se
  visible hai.
- **Html mode** hamesha clone par pair-walk sanitize hota hai:
  hidden subtree gayab, descendant attributes allowlist
  (id/class/name/type/role/aria-*/alt/placeholder...),
  `href`/`src`/`action`/`formaction`/`cite` ka query+fragment
  strip aur non-http(s)/mailto/tel scheme drop, `value` sirf
  non-sensitive input/button par (option value visible nahi hai).
  Root ke apne attrs `innerHTML` mein pehle bhi nahi aate the.
  Visible form values (textarea/select `value` mode) waisi hi.
- **Discover label**: `display:none`/`visibility:hidden` `<label>`
  element skip hota hai (placeholder/name fallback); `aria-labelledby`
  wala sr-only rasta legit a11y hai, woh nahi tootta. Teenon
  assocLabel copies (discover/revalidate/resolve-target) identical;
  browse-discover vendored capture ke hidden-label name ko bhi
  fallback se badalta hai.

Live proof: `reports/canary-matrix-proof.py` (24/24, asal release
binary + Chrome, nobody). Honest limits: `clip-path` sirf
inset/circle(0) pehchanta hai (polygon/path nahi); 1px sr-only
box (width/height 1px) zero-size rule mein nahi aata; visible
label ke andar chhupa nested span label text mein aa sakta hai;
data:/javascript: URL html mode mein drop hote hain.

## Label nested-hidden (LABEL-HIDDEN-01)

Visible `<label>`/button/link/`aria-labelledby` target ke andar
nested hidden descendant (display:none, visibility:hidden,
opacity:0, font-size:0, transparent color, far-offscreen,
fully-inset clip-path, zero-size overflow-hidden, aria-hidden,
closed `<details>` non-summary) ka text discover name mein
verbatim leak hota tha -- CANARY-MATRIX-01 ka honest limit.
`visibleText` ab clone ki jagah original par read-only walk hai
(clone par computed style nahi milta): hard-hidden subtree poora
skip, soft state (visibility/font/color) computed style se taaki
descendant override phir visible rahe. Root ka apna hard-hidden
nahi lagta, isliye sr-only `aria-labelledby` target bacha rehta
hai; label element pehle hi `labelVisible` se gate hai. Teenon
copies (discover/revalidate/resolve-target) identical, JS parity
`src/driver-playwright.js` mein bhi wahi walk.

Live proof: `reports/label-hidden-proof.py` (28/28 do runs, asal
release binary + Chrome, nobody; RED 15/28). Honest limits:
shadow-root ke andar ka label text walk mein nahi aata (pehle bhi
nahi aata tha); root element khud opacity:0 ho toh labelVisible
use nahi rokta (aria sr-only se takraav ke kaaran chhoda).

## Label root-hidden (LABEL-ROOT-01)

LABEL-HIDDEN-01 ka bacha limit: `<label>` element khud hard-hidden
ho -- opacity:0, fully-inset clip-path, far-offscreen
(rect.right < -100), zero-size overflow-hidden, aria-hidden,
wrapping label opacity -- toh poora text discover name mein
verbatim leak hota tha, kyunki `labelVisible` sirf
display/visibility dekhta tha. Ab `labelVisible` wahi hard-hidden
rules label root par lagata hai (teenon engine copies +
browse-discover identical, contract pin; JS parity
`src/driver-playwright.js` mein label gate pehle tha hi nahi, ab
hai). Hidden-root label skip hota hai, placeholder/name fallback
chalta hai. `aria-labelledby` sr-only rasta jaan-boojh kar waisa
hi hai -- woh author ka explicit a11y naam hai.

Live proof: `reports/label-root-proof.py` (23/23 do runs, asal
release binary + Chrome, nobody; RED 11/23, 6 channel leak).
Honest limits: sr-only `<label for>` pattern (offscreen/clip)
ab naam nahi dega -- placeholder/name fallback chalega, ye
security-side tradeoff hai; clip-path sirf inset/circle(0);
button/link element khud opacity:0 ho toh discover use ab bhi
naam ke saath list karta hai (candidate filter display/visibility
hi dekhta hai) -- alag cycle ka kaam.

## Candidate root/ancestor-hidden (CANDIDATE-HIDDEN-01)

LABEL-ROOT-01 ka bacha limit: candidate element khud ya uska
composed ancestor (shadow host / frameElement samet) hard-hidden
ho -- opacity:0, fully-inset clip-path, far-offscreen
(rect.right < -100), zero-size overflow-hidden, aria-hidden --
toh default discover use naam ke saath list karta tha: invisible
honeypot control agent ko dikhta tha aur click-by-ref bhi ho
sakta tha. Ab `JS_DISCOVER_ELEMENTS` ka `hardHidden` ancestor
walk (memoized verdict) aise candidate default discover se bahar
rakhta hai; browse-mode discover (visible-only) mein bhi wahi
filter hai, kyunki vendored capture ancestor-hidden candidate de
deta tha. JS parity `src/driver-playwright.js` mein bhi hai.
Ancestor visibility nahi dekha jaata -- descendant override
visible ho sakta hai, woh element ke apne computed style mein
dikhta hai. `includeHidden:true` explicit opt-in hai: sr-only
custom checkbox / visually-hidden file input jaisi legitimate
pattern wahan se milegi, default mein nahi.

Live proof: `reports/candidate-hidden-proof.py` (29/29 do runs,
asal release binary + Chrome, nobody; RED 10/19 pehle, browse
ancestor leak alag probe se mila). Honest limits: fade-in
animation ke beech opacity:0 wala control us pal discover mein
nahi aayega; font-size:0/transparent-text wala candidate (box
visible) ab bhi list hota hai; discover ke baad hidden ho jaane
wale ref par click revalidate hidden-state nahi dekhta (agla
cycle); clip-path sirf inset/circle(0).

## Revalidate hidden-state (REVALIDATE-HIDDEN-01)

CANDIDATE-HIDDEN-01 ka bacha limit: discover ke baad element ya
uska composed ancestor hard-hidden ho jaye toh act-time revalidate
hidden-state nahi dekhta tha. Click hit-check kuch channel
(opacity/offscreen/clip/display) generic `CLICK_BLOCKED` se rok
deta tha, par aria-hidden ancestor wala click aur opacity:0 input
par fill asal mein chal jaata tha -- visible dekh kar approve kiya
control invisible honeypot ban sakta tha. Ab issued hidden-state
discover meta (native + browse) mein capture hota hai aur
`JS_REVALIDATE` wahi `candidateHidden` hisaab (own
display/visibility, zero box, far-offscreen, composed-ancestor
hardHidden) act-time par naapta hai: visible issued ref hidden ho
toh `REF_CHANGED` with `changed:["hidden"]`, koi bhi op (click/
fill/press) dispatch se pehle rukta hai. `includeHidden:true`
opt-in se issued-hidden ref par ye gate nahi lagta (hidden rahe ya
visible ho jaye, dono chalega -- agent ko pata tha); uska click
hit-check se pehle ki tarah `CLICK_BLOCKED` ho sakta hai, fill
chalega.

Live proof: `reports/revalidate-hidden-proof.py` (22/22 do runs,
asal release binary + Chrome, nobody; RED 12/22 pehle -- aria click
aur opacity fill chal gaya tha). Honest limits: selector/text/role
target (ref nahi) par ye gate nahi -- wahan click hit-check hi hai;
fade-out animation ke beech opacity:0 pakda jayega toh
re-discover karna hoga; inert ancestor aur font-size:0/
transparent-text candidate ab bhi is hisaab se bahar hain.

## Inert candidate/action (INERT-01)

REVALIDATE-HIDDEN-01 ka bacha limit: element khud ya uska composed
ancestor (shadow host / frameElement samet) `inert` ho toh default
discover use enabled control ki tarah list karta tha -- modal ke
peeche ka poora background agent ko actionable dikhta tha.
Discover ke baad inert hue ref par click hit-check se rukta tha,
par fill `ASSERTION_FAILED` deta tha (key kahin aur jaata tha) aur
selector/role target inert input par bhi wahi hota tha; inert
target par press `ok:true` bolta tha jabki key body ko jaata tha.
Ab `inertOf` hisaab teenon extraction copies (discover, discover
meta, revalidate) + browse-discover + JS driver parity mein hai:
inert candidate default discover/browse se bahar,
`includeHidden:true` opt-in par `disabled:true` ke saath wapas
(inert disabled meta mein fold hai). `inert` boolean attribute hai
-- `inert="false"` bhi inert hai. Modal dialog ke bahar ka hissa
browser bina attribute ke inert karta hai; woh `dialog:modal` se
pakda jaata hai (segment-start node -- element / shadow host /
frameElement -- kisi modal dialog ke andar nahi toh inert), isliye
dialog ke andar ke controls bane rehte hain aur background bahar.
Visible issued ref act-time inert ho toh `REF_CHANGED` with
`changed:["disabled","hidden"]`; issued-inert (includeHidden) ref
par revalidate gate nahi, par action guard (fill/secret-fill/
press, selector/text/role target samet) inert ko `disabled`
refusal deta hai -- inert control kabhi act nahi hoga, includeHidden
sirf listing opt-in hai. Observe rows mein modal-background inert
flag bhi aata hai.

Live proof: `reports/inert-proof.py` (43/43 do runs, asal release
binary + Chrome, nobody; RED 17/43 pehle). Honest limits: stacked
modal dialogs mein neeche wale modal ke controls list ho sakte
hain (kisi bhi modal ke andar = not inert; click hit-check wahan
rokega); press detached target par purana behaviour hai; JS parity
unit-proven, live proof native ka; font-size:0/transparent-text
candidate ab bhi hisaab se bahar.

## Text-ghost candidate (TEXT-HIDDEN-01)

INERT-01 ka bacha limit: `font-size:0` ya transparent text fill
(`color` / `-webkit-text-fill-color` alpha-0) wala candidate bada
box rakh kar bhi kuch paint nahi karta tha, phir bhi default
discover use naam ke saath list karta tha aur ghost input par fill
chal jaata tha. Ab `textGhost` hisaab teenon extraction copies
(discover, discover meta, revalidate) + browse-discover + JS driver
parity mein hai: text paint gayab **aur** koi doosra visible paint
nahi -- background/border/outline/box-shadow, underline,
text-shadow, `::before`/`::after` content, visible placeholder,
native widget paint (checkbox/radio/range/select aadi), descendant
icon (svg/img/canvas) ya override text -- toh candidate hidden hai.
Visible shape/icon wala control (font-size:0 icon button,
transparent-text par rang-biranga background) bacha rehta hai,
kyunki woh asal mein dikhta hai. Ancestor font/color inherit hokar
element ke computed style mein hi dikhta hai, isliye ancestor walk
nahi chahiye. Visible issued ref act-time text-ghost ho jaye toh
`REF_CHANGED` with `changed:["hidden"]`; `includeHidden:true`
opt-in par ghost list bhi hoga aur fill/click bhi chalega.

Live proof: `reports/text-hidden-proof.py` (30/30, asal release
binary + Chrome, nobody; RED 19/30 pehle -- 8 ghost channel default
aur browse dono mein list, ghost input fill ok). Honest limits:
text ka rang background ke rang jaisa ho (same-colour camouflage)
ye hisaab nahi pakadta; `text-indent:-9999px` + overflow wala
channel alag hai; descendant scan 200 element tak bounded hai;
JS parity syntax/unit star par hai, live proof native ka.

## Text-ghost candidate (TEXT-HIDDEN-02)

TEXT-HIDDEN-01 ke bache do channel: (a) same-colour camouflage --
text ka rang effective background ke rang jaisa, aur (b) bada
negative `text-indent` jisse text box/clip/document se bahar chala
jaye -- dono bina kisi doosre visible paint ke default discover +
browse mein naam ke saath list hote the aur ghost par click/fill
deliver ho jaata tha. Ab wahi `textGhost` hisaab (teenon extraction
copies + browse-discover + JS driver parity) dono channel pakadta
hai. Camouflage mein colour compare exact computed rgb/rgba
equality hai (near-colour, jaise 254 banam 255, visible maana
jaata hai); effective background element ka apna ya ancestor chain
ka pehla opaque background hai (bounded 64 walk, shadow host /
frameElement samet); beech mein gradient/image/semi-transparent/
unparseable background aaye toh unknown = fail-open, candidate
visible rahega. Koi opaque background na mile toh default canvas
light scheme mein safed maana jaata hai, dark-only scheme mein
unknown. Shape tabhi visible hai jab woh effective/peeche wale
background se alag rang ka ho -- safed text safed background par
grey page ke upar visible safed shape hai, woh bacha rahega.
Indent mein asal paint jagah Range rects + clipping ancestors +
document bounds se naapi jaati hai (overflow visible par box ke
bahar dikhta text, inline link par be-asar indent, aur block icon
-- sab bache rahenge; inline icon indent ke saath khud bahar jaata
hai, woh ghost hai); input par indent magnitude box + value/
placeholder ke anumaanit text width se bada hona chahiye,
textarea par indent channel nahi (sirf pehli line hilti hai).
Visible border/shape/icon/`::before` content/underline/text-shadow/
placeholder/native widget/span-override wala control dono channel
mein bacha rehta hai. Visible issued ref act-time camouflage ya
indent-ghost ho jaye toh `REF_CHANGED` with `changed:["hidden"]`;
`includeHidden:true` opt-in par ghost list bhi hoga aur fill/click
bhi chalega.

Live proof: `reports/text-hidden-02-proof.py` (38/38, asal release
binary + Chrome, nobody; RED 24/38 pehle -- 9 ghost channel
default aur browse dono mein list, visible->ghost click/fill
deliver; mutation camo+indent band par 25/38 FAIL). Honest limits:
near-colour camouflage aur semi-transparent same-rgb text exact
equality se bahar hai; overlapping non-ancestor paint (peeche
rakha doosra element) model nahi hota; bada text-shadow offset
(>200px) fail-open visible maana jaata hai; descendant scan 200
element tak bounded hai; JS parity syntax/unit star par hai, live
proof native ka.

## Text-ghost candidate (TEXT-HIDDEN-03)

TEXT-HIDDEN-02 ke bache do channel: (a) near-colour camouflage --
text ka rang background ke itna paas ki padhna namumkin, par exact
equality se bahar -- aur (b) semi-transparent text jiska
alpha-blended effective rang background ke barabar/near ho -- dono
bina kisi doosre visible paint ke default discover + browse mein
naam ke saath list hote the aur ghost par click/fill deliver ho
jaata tha. Ab wahi `textGhost` hisaab (teenon extraction copies +
browse-discover + JS driver parity) `ghostColor` se dono pakadta
hai: fill ko effective background par alpha-blend karke
(effective = fg*alpha + bg*(1-alpha)) WCAG relative-luminance
contrast ratio < 1.25 aur blended max channel delta <= 40 ho toh
paint ghost hai. Threshold conservative hai -- WCAG AA (4.5 normal,
3 large) se bahut neeche: grey-230/white ratio 1.248 ghost,
grey-225 1.308 keep, black alpha .08 (eff ratio 1.196) ghost,
alpha .10 (1.254) keep, asal halki UI #aaa/white 2.32, grey-200
1.67, black alpha .20 1.61 -- sab bache rehte hain. Delta guard
hue-different equal-luminance text (red banam green148, ratio
~1.0 par rang saaf alag) ko ghost nahi banata. Same-rgb
semi-transparent ka blended rang har alpha par background hi hai,
woh bhi yahin pakda jaata hai. Camo mode ke visible-paint rescue
(border/shape/outline/text-shadow/underline/pseudo/placeholder/
descendant override) bhi ab exact equality ki jagah yahi
`ghostColor` hisaab use karte hain, taaki near-colour border ya
near-colour span ghost ko bacha na le; visible border/shape/span
wala control bacha rehta hai. Effective background, gradient/
image/semi-transparent unknown fail-open, `REF_CHANGED` with
`changed:["hidden"]`, aur `includeHidden:true` opt-in
TEXT-HIDDEN-02 jaisa hi hai.

Live proof: `reports/text-hidden-03-proof.py` (41/41, asal release
binary + Chrome, nobody; RED 23/41 pehle -- 13 ghost channel
default aur browse dono mein list, visible->ghost click/fill
deliver; mutation engine teenon copies `ghostColor` band par
24/41 FAIL, restore hash wahi). Honest limits: threshold ke upar
wala low-contrast text (ratio >= 1.25, jaise grey-225/white ya
black alpha .10) ab bhi list hoga -- woh halka hai par padha ja
sakta hai, use ghost banana asal UI todta; element/ancestor
`opacity` se halka hua text is hisaab se bahar hai (sirf fill
alpha blend hota hai); overlapping non-ancestor paint model nahi
hota; descendant scan 200 element tak bounded hai; JS parity
syntax/unit star par hai, live proof native ka.

## Text-ghost candidate (TEXT-HIDDEN-04)

TEXT-HIDDEN-03 ka bacha channel: element/ancestor partial
`opacity` se halka hua candidate -- `opacity:0` hard-hidden pehle
se tha, par element `opacity:0.05`, ancestor `opacity:0.08`, dono
ka product (`0.3*0.3=0.09`), ya `filter:opacity(0.05)` wala
candidate naam ke saath list hota tha aur click/fill deliver ho
jaata tha. Ab wahi `textGhost` hisaab (teenon extraction copies +
browse-discover + JS driver parity, paanchon ek jaisi) effective
opacity naapta hai: element + composed ancestor chain (shadow
host / frameElement samet, bounded 64) ke `opacity` aur
`filter:opacity()` ka product, aur effective text alpha = fill
alpha * opacity product par TEXT-HIDDEN-03 wala hi `ghostColor`
faisla (alpha-blend, WCAG contrast ratio < 1.25 aur blended max
channel delta <= 40). Boundary black-on-white: opacity .05 ratio
1.117 ghost, .08 1.196 ghost, product .09 1.225 ghost, .10 1.254
keep, .20 1.606 keep, .50 3.977 keep, ancestor .9 keep.
Visible-paint rescue bhi effective opacity se fade hota hai --
faded border/shape/outline/shadow/underline/pseudo/placeholder/
descendant override ghost ko bacha nahi sakta, aur descendant apni
opacity se ancestor opacity cancel nahi kar sakta (product hi
chalega); jahan product kaafi hai (jaise .5 par kala border/span/
placeholder) wahan keep-case bane rehte hain. Native paint
(canvas/img/select/checkbox jaise widget, jinka rang unknown hai)
tabhi ghost hai jab sabse zyada contrast wala paint (kala ya
safed) us scale par effective aur peeche wale background dono par
ghost ho. Unknown/unparseable opacity ya filter, aur
gradient/image/semi-transparent background, fail-open hai --
candidate visible rahega (unknown != transparent).
`includeHidden:true` opt-in aur visible->ghost transition par
`REF_CHANGED` with `changed:["hidden"]` pehle jaisa hi hai.

Live proof: `reports/text-hidden-04-proof.py` (43/43, asal release
binary + Chrome, nobody; RED 20/43 pehle -- 18 ghost channel
default mein list, browse mein bhi, visible->opacity click/fill
aur visible->ancestor-opacity click deliver; mutation engine
teenon copies `opacityProduct` band par 21/43 FAIL, restore hash
wahi). Honest limits: threshold ke upar wala faded text (ratio
>= 1.25, jaise black opacity .10) ab bhi list hoga -- halka par
padha ja sakta hai; gradient/image/semi-transparent background par
faded candidate fail-open list hoga; `filter:url(...)` unknown
fail-open hai, doosre filter function (blur waghera) paint
visibility model nahi hote; overlapping non-ancestor paint model
nahi hota; ancestor walk 64 aur descendant scan 200 element tak
bounded hai; JS parity syntax/unit star par hai, live proof
native ka.

## Geometry-ghost candidate (GEO-HIDDEN-01)

Geometry se gayab candidate naam ke saath list hota tha: far-above
document (`top:-10000px`, `transform:translateY(-10000px)`, ancestor
par wahi) -- pehle sirf `rect.right < -100` horizontal check tha --
aur transform `scaleX(0)` / `scaleY(0)` / `scale(0.001)` jahan rect
ka ek dim ~0 hai par consider sirf dono-dim-zero rokta tha.
`geoHidden` hisaab (discover / meta / revalidate / browse-discover /
JS driver, paanchon copies ek jaisi): rect width ya height < 1px
ghost; document-coord `rect.right + scrollX < -100` ya
`rect.bottom + scrollY < -100` ghost, taaki scroll ke baad upar/left
wala asal control bacha rahe; self/ancestor `position:fixed` ho toh
viewport rect hi hisaab hai (scroll fixed ko document mein wapas
nahi laata). `includeHidden:true` opt-in aur visible->ghost
transition par `REF_CHANGED` with `changed:["hidden"]` pehle jaisa.

Live proof: `reports/geo-hidden-proof.py` (37/37, asal release
binary + Chrome, nobody; RED 21/37 pehle -- 11 ghost channel default
mein list, browse mein 5, visible->top-offscreen input fill deliver;
mutation engine teenon copies `geoHidden` band par 21/37 FAIL,
restore hash wahi). Honest limits: <1px dim wala control ab list
nahi hoga chahe overflow-visible text bahar paint ho
(`includeHidden` raasta hai); far-right/far-below (carousel,
below-fold) jaan-bujh kar bacha hai; extract/label far-above text
GEO-TEXT-01 se band hai (neeche); transformed ancestor ke andar fixed ka
hisaab viewport wala hi hai; JS parity syntax/unit star par hai,
live proof native ka.

## Geometry-ghost text (GEO-TEXT-01)

Candidate band hone ke baad wahi geometry text channel mein khula
tha: extract, label/name aur assert sirf `rect.right < -100`
(horizontal) dekhte the, isliye far-above document
(`top:-10000px`, `transform:translateY(-10000px)`, fixed wahi),
transform `scaleX(0)` / `scaleY(0)` / `scale(0.001)` aur ancestor
scale/top ka text extract (text/html/structured, direct target
samet) mein verbatim, `label[for]` se discover naam mein, visible
button ke andar nested span se naam mein (browse vendored naam
samet) aur assert actual-echo mein leak hota tha.
`geoTextHidden` hisaab (discover meta / revalidate / resolve-target
visibleText+labelVisible, browse-discover, extract, assert, JS
driver -- sab copies ek jaisi): document-coord
`rect.right + scrollX < -100` ya `rect.bottom + scrollY < -100`
ghost, taaki scroll ke baad asal scrolled-past text bacha rahe
(purana horizontal check horizontal scroll par poora box khaali kar
deta tha); self/ancestor `position:fixed` ho toh viewport rect hi
hisaab hai. Scale-ghost: rect dim < 1px, layout size >= 1px, aur
self/ancestor par asal `transform`/`scale`/`zoom` -- aakhri shart
isliye ki inline fragmented ya font-size:0 span ka rect dim 0 ho
sakta hai jabki descendant override (font-size:14px) paint asal
hai; `width:0`/`height:0` overflow-visible paint (layout 0) bhi
bacha rahega, candidate GEO-HIDDEN-01 se yahi farq hai. sr-only
`aria-labelledby` (a11y naam) jaan-bujh kar bacha hai; browse mein
nested ghost span ka text vendored naam se hat-ta hai
(`stripGeoGhostText`, aria-label/labelledby nahi chhedta).

Live proof: `reports/geo-text-proof.py` (78/78, asal release binary
+ Chrome, nobody; RED 30/77 pehle -- label/button naam, extract
text/html/structured, direct extract, assert echo, browse naam,
scroll ke baad bhi leak, horizontal scroll par asal text gayab;
mutation engine aath copies `geoTextHidden` band par 32/77 FAIL,
restore hash wahi). Regression: geo-hidden 37/37, label-root
23/23, label-hidden 28/28, extract-script 12/12, canary-matrix
24/24. Honest limits: geo-ghost ancestor ke andar counter-transform
ya reposition karke wapas dikhne wala descendant bhi chhupa rahega
(secret ke liye fail-closed, asal text kho sakta hai); far-right/
far-below text jaan-bujh kar bacha hai; text-indent/camo/partial-
opacity text channel PAINT-TEXT-01 se band hai (neeche); iframe ke andar direct extract par frame
geometry nahi lagti; JS parity syntax/unit star par hai, live
proof native ka.

## Paint-ghost text (PAINT-TEXT-01)

Candidate par TEXT-HIDDEN-01..04 band hone ke baad wahi paint
text channel mein khula tha: extract, label/name aur assert sirf
visibility / font-size:0 / transparent `color` dekhte the, isliye
same/near-colour camouflage, semi-transparent fill, partial
opacity (self/ancestor/`filter:opacity()`), `-webkit-text-fill-
color` transparent/camo aur bada negative `text-indent` ka text
extract (text/html/structured, direct target aur value mode
samet) mein verbatim, `label[for]` se discover naam mein, visible
button ke nested span se naam mein (browse vendored naam samet)
aur assert actual-echo mein leak hota tha. `paintTextHidden`
hisaab candidate wala hi hai (discover meta / revalidate /
resolve-target visibleText, browse-discover labelVisible+strip,
extract, assert, JS driver -- sab copies ek jaisi): alpha-blended
fill (composed ancestor opacity product samet) ka WCAG contrast
effective background se < 1.25 aur max channel delta <= 40 toh
ghost; unknown background (gradient/image/semi-transparent/dark
canvas) fail-open; `background-clip:text`, visible text-shadow /
text-stroke rescue; descendant colour override bacha rahega,
ancestor opacity cancel nahi ho sakta; shape/border rescue yahan
nahi (woh candidate ko dikhata hai, text ko nahi). Label paint-
ghost ho toh naam placeholder fallback par jaata hai, label ke
andar ka visible descendant naam mein bacha rahega (browse mein
poora label strip hota hai). `indentTextHidden`: text node ke
Range rects clip/document se poori tarah bahar hon tabhi ghost --
dusri line ka text aur chhota indent bacha rahega. sr-only
`aria-labelledby` jaan-bujh kar bacha hai.

Live proof: `reports/paint-text-proof.py` (73/73, asal release
binary + Chrome, nobody; RED 25/73 pehle -- label/button naam,
extract text/html/structured, direct extract/value, assert echo,
browse naam leak, aur background-clip:text/text-shadow keep
galat gayab; mutation engine paanch copies paint+indent band par
49/73 FAIL, restore hash wahi). Regression: geo-text 78/78,
geo-hidden 37/37, label-hidden 28/28, label-root 23/23,
extract-script 12/12, canary-matrix 24/24, text-hidden-04 43/43.
Honest limits: unparseable rang (oklch/display-p3 computed)
fail-open hai, candidate jaisa hi; gradient/image background par
camo text bacha rahega (unknown = fail-open); browse mein paint-
ghost label ke andar ka visible descendant bhi strip hota hai;
text-indent sirf direct text node par naapa jaata hai, nested
element ka indent uske apne text node par lagta hai; JS parity
syntax/unit star par hai, live proof native ka.

## Modern colour-space ghost (COLORSPACE-01)

PAINT-TEXT-01 ka honest limit: colour parser sirf `rgb()/rgba()`
samajhta tha, isliye computed `oklch(1 0 0)` / `oklab()` / `lab()` /
`lch()` / `color(display-p3 ...)` / `color(srgb ...)` parse null
hota tha aur camo ghost fail-open leak hota tha -- candidate
(discover/meta/revalidate/browse), extract, label naam, assert
echo sab mein; background modern space mein ho toh effective-bg
bhi unknown ban jaata tha, aur text-shadow ka modern rang rescue
hisaab se bahar tha. Ab sab 14 parser copies (`parseColor` +
`paintParseColor`: engine 8, browse-discover 2, JS driver 4) ek
jaisi CSS Color 4 conversion karte hain -- oklch/oklab (Oklab
matrix), lab/lch (D50 -> Bradford D65 -> XYZ -> sRGB),
`color(srgb|srgb-linear|display-p3|rec2020)`, `hsl/hwb` -- gamut
ke bahar clamp, alpha slash/percent/`none` samet. Shadow colour
extraction bhi modern functions pakadta hai: camo shadow rescue
nahi deta, visible modern shadow rescue deta hai. Contrast hisaab
aur thresholds bilkul wahi (TEXT-HIDDEN/PAINT-TEXT), isliye visible
modern-colour text (oklch black/grey, p3 red, dark-bg oklch white)
bacha rahega.

Live proof: `reports/colorspace-proof.py` (46/46, asal release
binary + Chrome 159, nobody; RED 17/46 pehle -- 12 extract/assert
ghost, label/button/candidate naam, browse naam leak; mutation
engine oklch branch band par 31/46 FAIL, restore hash wahi).
Regression: paint-text 73/73, geo-text 78/78, text-hidden-04
43/43. Honest limits: `color(a98-rgb|prophoto-rgb|xyz*)` ab bhi
unparseable = fail-open; gradient/image background par camo bacha
hai (unknown = fail-open, jaan-bujh kar); wide-gamut rang sRGB
clamp se naapa jaata hai, asal display par thoda farak ho sakta
hai par camo/keep boundary ke paas hi matter karega; JS parity
syntax/unit star par, live proof native ka.

## Solid-gradient background ghost (GRADIENT-BG-01)

COLORSPACE-01 ka honest limit: gradient/image background unknown
maana jaata tha (fail-open), isliye `linear-gradient(#fff,#fff)`
jaisi solid gradient par white text candidate (discover/meta/
revalidate/browse), extract, label naam, button nested naam aur
assert echo sab mein leak hota tha -- gradient asal mein ek hi
rang tha, par hisaab use dekh hi nahi raha tha. Ab sab 14 copies
(candidate `solidGradientBg` 5: engine 3 + browse 1 + JS driver 1;
paint `paintSolidGradientBg` 9: engine 5 + browse 1 + JS driver 3)
ek jaisa hisaab karte hain: har background layer
linear/radial/conic (repeating samet) gradient ho aur saare colour
stops ek dusre se <=8 channel / <=0.02 alpha ke andar hon toh
effective background wahi solid rang hai -- upar wali opaque layer
neeche wali (url() samet) ko dhak deti hai, transparent gradient
ignore hota hai, semi-solid gradient apne opaque
`backgroundColor` par composite hota hai. Shape rescue bhi
rang-aware hai: solid gradient shape tabhi rescue jab woh peeche
wale background se alag ho, border wala candidate listed rahega
(uska paint-ghost naam khaali rahega). `background-clip:text` par
solid gradient ka rang hi text paint hai -- peeche wale background
se ghost ho toh text ghost, dark solid clip text bacha rahega.
Contrast hisaab aur thresholds bilkul wahi
(TEXT-HIDDEN/PAINT-TEXT).

Live proof: `reports/gradient-bg-proof.py` (45/45, asal release
binary + Chrome 159, nobody; RED 15/45 pehle -- 11 extract/assert
ghost, label/button/candidate/opacity naam, browse naam leak;
mutation engine ki 8 copies band par 17/45 FAIL, restore hash
wahi). Regression: colorspace 46/46, paint-text 73/73,
text-hidden-02 38/38, text-hidden-04 43/43. Honest limits: asal
multi-colour gradient (stops >8 channel alag) aur `url()`/image-set
background ab bhi unknown = fail-open; semi-solid gradient
transparent background par ancestor se composite nahi hota (unknown);
chhota `background-size` (patch gradient) unknown fail-open;
`color-mix()`/var() stop unknown; JS parity syntax/unit star par,
live proof native ka.

## Wide-gamut colour-space ghost (COLORSPACE-02)

COLORSPACE-01/GRADIENT-BG-01 ka honest limit: parser
`color(a98-rgb|prophoto-rgb|xyz|xyz-d50|xyz-d65 ...)` par null deta
tha. Chrome 159 probe se pakka: ye rang computed style mein waisa
hi serialize hote hain (`color(xyz ...)` -> `color(xyz-d65 ...)`,
alpha percent -> decimal, `none` waisa hi) -- color, background,
text-shadow aur gradient stops sab mein, rgb mein convert nahi
hote. Isliye in spaces mein camo ghost candidate
(discover/meta/revalidate/browse), extract, label naam, button
nested naam, assert echo aur solid-gradient stop sab mein
fail-open leak hota tha. Ab sab 14 parser copies (engine 8,
browse-discover 2, JS driver 4) ek jaisi CSS Color 4 conversion
karte hain: a98-rgb gamma 563/256 (D65 primaries), prophoto-rgb
gamma 1.8 + linear segment `<=0.03125` par `/16` (D50 primaries ->
Bradford D65), `xyz`/`xyz-d65` seedha XYZ -> sRGB, `xyz-d50`
Bradford D65 hokar; alpha slash/percent/`none` pehle jaisa, gamut
ke bahar clamp. Shadow/gradient colour extraction pehle se
generic `color(...)` pakadta tha, wahi kaam aaya. Contrast hisaab
aur thresholds bilkul wahi, isliye visible text in spaces mein
(black/grey/red, dark-bg white, visible shadow) bacha rahega.
Iske saath CSS Color 4 ke saare predefined `color()` spaces parse
hote hain.

Live proof: `reports/colorspace2-proof.py` (49/49, asal release
binary + Chrome 159, nobody; RED 18/49 pehle -- 12 extract/assert
ghost, label/button/candidate naam, browse naam leak; mutation
engine ki 8 copies mein nayi branch band par 20/49 FAIL, restore
hash wahi). Regression: colorspace 46/46, gradient-bg 45/45,
paint-text 73/73. Honest limits: wide-gamut rang sRGB clamp se
naapa jaata hai, asal display par boundary ke paas thoda farak ho
sakta hai; `color-mix()`/relative colour syntax is cycle mein
naapa nahi gaya; asal multi-colour gradient aur `url()`/image-set
background ab bhi unknown = fail-open; semi-solid gradient
transparent background par ancestor composite nahi; JS parity
syntax/unit star par, live proof native ka.

## Semi-solid gradient ancestor composite (SEMI-GRADIENT-01)

Semi-solid gradient with transparent backgroundColor ancestor over an
opaque background now composites through the ancestor chain before the
ghost decision, in all duplicated copies. Live proof:
`reports/semi-gradient-proof.py` (47/47 before GHOST-GRADIENT-IMAGE-01;
46/46 after its data-SVG expectation flip, real Chrome as nobody).
Mutation 20/47 FAIL. Honest limit at that point: genuine multi-colour
gradient and url()/image-set backgrounds remained fail-open, addressed
next by GHOST-GRADIENT-IMAGE-01 within its stated limits.

## Gradient/image background camo (GHOST-GRADIENT-IMAGE-01)

GRADIENT-BG-01/SEMI-GRADIENT-01 ka honest limit: asal multi-colour
gradient, `url()`/image-set background aur chhota `background-size`
patch unknown = fail-open tha, isliye white-to-`#e8e8e8` gradient par
white text, solid white data-SVG par white text aur repeating tile
camo candidate/extract/label/assert/browse sab mein leak hota tha.
Ab background ek rang nahi, rang-range hai: sab 14 copies
(candidate `solidGradientBg` 5 + paint `paintSolidGradientBg` 9)
gradient stops, solid data-SVG (ek rect, saaf fill), image-set ke
saare candidates aur `-webkit-cross-fade` ke rang lo/hi range mein
rakhte hain; layers aur ancestor chain range-composite hote hain
(semi layer transparent ancestor se default canvas tak bhi).
`ghostColor` range-aware hai: text tabhi ghost jab woh range ke har
kone par camo ho -- white-to-black gradient par white text, readable
edge (`#ffffff`->`#bbbbbb`), dark/mixed image aur contrasting
surround wala chhota no-repeat patch bacha rahega. Partial patch
alpha-lo 0 ke saath aata hai taaki patch ke bahar wala ancestor rang
bhi range mein rahe; repeating tile aur full-cover patch (geometry
se naapa) poora background maana jaata hai. Chrome computed style
`color-mix()`/relative colour ko pehle-se-parsed form
(`color(srgb ...)`, oklch/lab/hsl) mein deta hai, isliye woh stops
bhi range mein aate hain. Contrast thresholds wahi purane.

Live proof: `reports/gradient-image-proof.py` (asal release binary +
Chrome, nobody). Honest limits: non-SVG raster image (PNG/JPEG),
multi-shape/pattern/gradient SVG, external `url()` aur unparseable
stop ab bhi unknown = fail-open; gradient interpolation ke beech ke
rang stop-range ke andar maane jaate hain (saturated interpolation
boundary par chhota farak mumkin); overlapping non-ancestor paint
ab bhi unmodelled; JS parity syntax/unit star par, live proof
native ka; release gate ab bhi FAIL/NO-GO.

## Multi-shape data-SVG background camo (GHOST-SVG-MULTI-01)

GHOST-GRADIENT-IMAGE-01 ka honest limit: `svgRange` sirf ek rect,
saaf fill wala data-SVG maanta tha -- multi-shape SVG (do white
halves, full rect + circle), gradient-fill rect
(`fill="url(#g)"`), default-fill (bina `fill` = kala) rects aur
viewBox-full rect unknown = fail-open tha, isliye camo text
candidate/extract/label/assert/browse sab mein leak hota tha.
Ab sab 14 copies deterministic data-SVG ke saare shape paints ka
union rang-range lete hain: rect/circle/ellipse/path/polygon/
polyline/line/text ke fill (default kala samet) aur stroke,
`fill-opacity`/`stroke-opacity`/`opacity`, aur linear/radial
gradient-fill ke stop rang. Rect coverage coordinate-compression
se naapa jaata hai (% geometry ya viewBox units, halves samet):
poora viewport dhaka ho toh alpha-lo sabse kam covering fill
alpha, warna alpha-lo 0 taaki partial patch ke bahar ancestor rang
range mein rahe. viewBox letterbox (preserveAspectRatio meet,
aspect mismatch, `background-size: cover` nahi) par coverage daava
chhod diya jaata hai. Script/image/use/foreignObject/pattern/
filter/mask/animate/style/class, `<g>` inheritance, svg-root
style/class, `currentColor`/`var()` aur 256 se zyada shape ab bhi
unknown = fail-open; readable white/black mix, dark multi,
partial patch par contrasting ancestor aur class/script/external
keeps bache rehte hain. Contrast thresholds wahi purane.

Live proof: `reports/svg-multi-proof.py` (37/37, asal release
binary + Chrome 159, nobody; RED 15/37 pehle -- 9 extract/assert
ghost, label/button/candidate naam, browse naam leak; mutation
engine ki 8 copies mein multi-shape band par targeted fixture test
FAIL, restore hash wahi). Honest limits: non-SVG raster image
(PNG/JPEG -- sync canvas sampling mumkin nahi, Image data-URL par
bhi synchronously complete nahi hota), external `url()`,
pattern/filter/mask/class/style-driven SVG paint aur overlapping
non-ancestor paint ab bhi unknown/unmodelled = fail-open; JS
parity syntax/unit star par, live proof native ka; release gate
ab bhi FAIL/NO-GO.

## Overlapping non-ancestor paint camo (GHOST-OVERLAP-01)

GHOST-SVG-MULTI-01 ka honest limit: effective background sirf
ancestor chain se naapa jaata tha -- candidate ke peeche paint
hone wala non-ancestor element (absolute sibling overlay,
negative z-index, `pointer-events:none` overlay, semi/gradient
overlay, DOM-order absolute, wrapper ke bahar wala overlay,
do halves) agar text ke rang ka ho aur ancestor rang se alag,
toh asal invisible decoy candidate/extract/label/assert/browse
sab mein leak hota tha; ulta peeche contrast overlay wala asal
visible text ancestor-camo samajh kar galat suppress hota tha.
Ab sab 14 copies (candidate `effectiveBg` 5 + paint
`paintEffectiveBg` 9) bounded overlay scan karte hain: 6000
element / 2000 painted / 16 layer-per-target / 8 text-rect cap,
peeche wale painted layer cell-coverage (coordinate
compression) se ancestor composite par composite hote hain aur
rang-range union banta hai -- partial cover par ancestor rang
union mein rehta hai isliye readable hissa bacha rehta hai,
mix halves bhi. Paint order `elementsFromPoint` stack se
asal browser order hai; `pointer-events:none` ya
viewport-bahar par sibling z-index/DOM fallback hai (dono
static par block background inline text ke peeche). Layer rang
wahi `solidGradientBg` range (gradient/data-SVG samet) opacity
product se scaled; border-radius rect inset se conservative.
Unknown peeche paint (raster/external image, transform,
clip-path, non-opacity filter) cell mein dikhe toh null
fail-open; order unknown (non-sibling `pointer-events:none`,
shadow/frame paar, cap se bada page) layer ignore = purana
fail-open. Contrast thresholds wahi purane.

Live proof: `reports/overlap-proof.py` (42/42, asal release
binary + Chrome 159, nobody; RED 16/42 pehle -- 9 extract/assert
ghost, label/button/candidate/browse naam leak, rescue/contrast
galat suppression; 1500-row page extract ~61ms). Honest limits:
upar wala opaque overlay (occlusion) ab bhi unmodelled hai --
front semi/transparent keep bacha rehta hai lekin front opaque
cover text ko dhak kar bhi leak kar sakta hai; non-sibling
`pointer-events:none` overlay, shadow-DOM/iframe paar ka paint,
6000 se bade page, pseudo-element/box-shadow/border paint
overlay ke roop mein, aur overlay ke andar ke descendant paint
ab bhi fail-open hain; raster/external `url()` background waisa
hi unknown hai; JS parity syntax/unit star par, live proof
native ka; release gate ab bhi FAIL/NO-GO.

## Front opaque occlusion (GHOST-OCCLUSION-01)

GHOST-OVERLAP-01 ka honest limit: text ke upar (front, higher
paint order) opaque overlay poora dhak de toh text asal mein
dikhta nahi, phir bhi extract/assert/label/candidate/browse
mein leak hota tha. Ab wahi bounded overlay scan (6000 element
/ 2000 painted / 16 layer-per-target / 8 text-rect cap, sab 14
copies ek jaisi) front layer bhi naapta hai: har text-rect
cell (coordinate compression) mein front composite alpha ka
lo >= 0.98 ho toh text occluded hai -- result par `occluded`
flag, candidate/label/extract/assert/browse sab se bahar,
apna opaque background wala button bhi. Paint order wahi
`elementsFromPoint` stack + sibling z-index/DOM fallback
(`pointer-events:none` sibling samet); layer alpha wahi
`solidGradientBg` range opacity product se scaled, isliye
gradient/halves/semi-0.98 front cover bhi pakda jaata hai.
Partial cover, semi-transparent front jisme text padha ja
sake, mix gradient (ek hissa readable), `opacity:0`,
`visibility:hidden`, text rect ko na chhoone wala overlay --
sab keeps bache rehte hain. Unknown-alpha front paint
(raster/external image, transform, clip-path, filter) alpha
naapna mumkin nahi, isliye fail-open keep hai -- known opaque
front uske neeche ho toh phir bhi occluded. Threshold 0.98
purana semi wala hi hai: us par text/background ka farq
channel par <= ~5 reh jaata hai, ghost threshold ke andar.

Live proof: `reports/occlusion-proof.py` (40/40, asal release
binary + Chrome 159, nobody; RED 17/40 pehle -- 8 extract/assert
ghost, label/button/opaque-button/browse naam leak, keeps
bache; 1500-row page extract ~66ms). Honest limits: occlusion
current scroll position par naapa jaata hai -- sticky header/
modal ke neeche poora dhaka text us pal suppress hoga, scroll
par dikhne wala hissa agle observe mein wapas aayega;
non-sibling `pointer-events:none` front overlay, descendant
overlay (element ke andar ka paint), shadow-DOM/iframe paar ka
paint, 6000 se bada page, 8 se zyada text-rect, pseudo-element/
box-shadow/border front paint, aur unknown-alpha front paint
ab bhi fail-open hain; JS parity syntax/unit star par, live
proof native ka; release gate ab bhi FAIL/NO-GO.
