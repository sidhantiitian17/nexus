# Nexus terminal avatar

Avatar supplied red ASCII hooded-face template par based hai. Plain frame
100 columns × 43 rows hai. Leading/internal spaces aur visible characters
template mein stored hain; trailing spaces compile-time par har row ko
100 ASCII bytes tak pad karte hain.

“Byte-by-byte” supplied ASCII grid aur rendered text ke comparison ko refer
karta hai.
Terminal font, cell proportions, palette aur ANSI support appearance badal
sakte hain.

## Template aur animation

Idle/rest frame, blink ke bahar, TEMPLATE ke har byte se match karta hai.
Speaking/rest ka appearance bhi wahi hai.

Mouth overlay zero-indexed rows 24 se 28, columns 42 se 58 par lagta hai:
5 rows × 17 columns. Rest original mouth texture preserve karta hai.
Closed, open, wide, round, teeth, tongue aur back visemes isi rectangle ko
replace karte hain.

Eyes template row 17 par do 7-column regions hain. Aankhein chhoti narrow, halki asymmetric bright
slits hain (`@@` + ek dim `;` halo), bade round LED eyes nahi. Saare
states sirf eye regions badalte hain; template bytes byte-by-byte waisi
hi rehti hain.

Blink deterministic hai: t_ms % 3400 < 120 par dono aankhein band hoti hain.
Blink ke dauran states same eye appearance share kar sakte hain.
Mouth/eye regions ke bahar hood, face aur shoulders unchanged rehte hain.

Renderer clock ya random source nahi padhta. Existing Vec<String> API ki
wajah se frame vector aur row strings allocate hote hain. Playback sirf
badli lines redraw karta hai (diff redraw).

## Colors

Existing CLI/environment color selection retained hai; default red behavior
existing option parsing se aata hai. Red, blue, green, yellow, cyan, magenta
aur white supported hain.

AVATAR-04 three-tier palette har rang par: dim (ANSI 2) = gehra kaala
chehra/texture (rows 11-31, cols 33-67, mouth samet), normal = hood
folds/code, bright (bold) = sirf eye row ke `@`. Chin ke `@` bright nahi
hote. Hacker code bhi isi palette se colorize hota hai. ANSI sequences
strip karne par plain frame bytes preserve hone chahiye.

## Terminal size aur hacker mode

Plain avatar ko kam se kam 100 terminal columns chahiye. Reliable playback
ke liye extra column aur sufficient terminal height rakhein; exact-width
autowrap behavior terminal par depend karta hai.

Hacker mode COLUMNS environment variable use karta hai:

- COLUMNS >= 109: 108-column output, frame ke dono taraf falling code.
- Smaller/missing/invalid COLUMNS: 100-column compact output; animated code
  status header mein hota hai.
- Header/footer bounded ASCII hain; word text ke control/non-ASCII
  characters question marks mein convert hote hain.

COLUMNS actual terminal dimensions ka guaranteed measurement nahi hai.
Resize ke baad caller ko accurate value deni hogi. 100 columns se chhote
terminal mein exact template bina wrapping ke fit nahi ho sakta.
Frame ko silently crop ya scale nahi kiya jata.

Hacker output mein frame ke alawa header aur footer hain: total 45 rows.
Existing playback cursor handling aur terminal resize behavior ko integration
test mein verify karna baaki hai.

## Verification

Rust tests cover:

- Fixed ASCII dimensions and mouth widths.
- Idle/rest equality with TEMPLATE.
- Unchanged bytes outside permitted overlays.
- Distinct viseme shapes and non-blink state appearances.
- Deterministic blink boundaries.
- ANSI round-trip preservation and selectable colors.
- Compact/wide hacker layouts and status-text sanitization.

reports/avatar-proof.py release binary ko exercise karta hai aur expected
template native/src/avatar.rs se read karta hai. Yeh binary/source agreement
check hai; koi alag golden fixture nahi hai.

Existing word-sync, WAV amplitude, argument-validation, playback aur benchmark
checks retained hain. Benchmark threshold acceptance criterion hai, measured
result nahi.

## Lip-sync

- Text se: Hinglish/English akshar -> viseme; lambe swar zyada der, p/b/m par
  poora band. Aas-paas ke sound ek doosre mein ghulte hain (coarticulation).
- WAV se: amplitude envelope, attack/release smoothing aur hysteresis ke saath.
- Honth ke kone bandhe rehte hain, dono honth saath hilte hain, bada khulna
  sirf zor par. Band munh = exact template.
- Hoodie par saans aur halka sway sirf animated frame mein; `show` aur boot ka
  ant sthir hai.

## Boot

`nexus avatar boot`: code ke tukde judte hain, ek scan sweep, aankhein jalti
hain, chhota glitch, phir sthir. HUD mein sirf asal charan likhe jaate hain.

## HUD (`--hud`, 144×47)

- Upar chhota header: naam, status, asal fact (ops/setting) aur naapa samay.
- Neeche beech mein subtitle: jo vaakya sach mein bola ja raha hai.
- Baayein taraf asal work ki taaza 12 linein: op, host, status, count, text ki
  lambai, error code, naapa samay. Fill ki value, page ka text, title, URL ka
  path ya query kabhi nahi dikhte.
- Random, sajawati ya fake line kabhi nahi. Kuch asal na ho to jagah khaali.
- `nexus --avatar` stream mode mein yahi HUD har op ke baad badalta hai; op ke
  beech live progress nahi dikhti.

## Opt-in style

`--eyes film|wrath|arena`, `--mood calm|alert|angry|smirk`,
`--aggression on|off`. Bina flag ke default look byte-by-byte wahi rehta hai.

## Limits

- 100 column (HUD ke liye 144) se chhote terminal mein frame wrap hota hai.
- Viseme akshar aur amplitude se aate hain; asal phoneme track nahi hai.
- Nexus koi awaaz nahi banata aur koi awaaz saath nahi deta; `wav` caller ki
  file bajne ke hisaab se munh hilata hai.
