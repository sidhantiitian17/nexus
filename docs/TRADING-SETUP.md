# TRADING-SETUP — Non-trader ke liye AI trading setup + Rs100 real test

Ye design doc hai, code nahi. Asli paisa, asli broker account — kuch
nahi chhua gaya. Neeche jo "taiyaar hai" likha hai woh TRADE-01/02/03,
permission bundle, secret-blind vault aur payment bridge (fixture-only)
par based hai (`docs/TRADE.md`, `docs/BUNDLE.md`, `docs/SECRET.md`,
`docs/PAYMENT.md`). Jo taiyaar nahi hai, woh aakhir mein brutally
honest list mein hai — pehle woh padho, phir sapna dekho.

## 1. Ek line mein vaada — aur vaada jo kabhi nahi hoga

**Vaada jo Nexus kar sakta hai:** AI tumhare diye hue ghare (envelope)
se bahar ek paisa bhi nahi laga sakta, ek order do baar nahi bhej
sakta, jawab kho jaye toh andha dobara nahi bhejega, aur har kadam ka
saboot (receipt + journal) tumhare paas rahega. Rukna ho toh ek kill
switch, hamesha tumhare haath mein.

**Vaada jo koi nahi kar sakta:** profit. Market mein paisa lagana
matlab paisa ghat bhi sakta hai. Koi AI, koi strategy, koi speed isko
badal nahi sakti. Jo system "guaranteed profit" bole, woh jhooth bol
raha hai — Nexus woh kabhi nahi bolega. Setup ke pehle screen par ye
line sabse upar hogi, chhote aksharon mein nahi.

## 2. Non-trader setup flow (plain bhasha mein)

Soch ye hai: user ko trading seekhna lazmi nahi, lekin **risk samajhna
lazmi hai**. Setup trading sikhaata nahi, ghara bandhna sikhaata hai.

### Kadam 0 — Sach wali baat-cheet (koi paisa nahi)

AI pehle teen baatein saaf bolta hai, aur user ko apne shabdon mein
dohrana padta hai (tick-box nahi, samajh ki jaanch):

1. "Jo paisa lagoge, woh poora doob sakta hai. Profit ki koi
   guarantee nahi hai."
2. "AI galti kar sakta hai — galat samay par khareed sakta hai, market
   gir sakta hai. Ghara (envelope) nuksan ki hadd bandhta hai, nuksan
   rokta nahi."
3. "Rukna tumhare haath mein hai — kill switch dabate hi naye order
   band. Jo order lag chuka, woh wapas nahi hota."

User ye teenon apne shabdon mein na bol paaye toh setup aage nahi
badhta. Ye ceremony nahi hai — yehi asal suraksha hai.

### Kadam 1 — Max loss pehle, strategy baad mein

Sabse pehla sawaal "kya khareedna hai" nahi, ye hai: **"Sabse bura ho
toh kitna paisa gaya toh tumhe farak nahi padega?"** Wahi number max
loss cap hai. Pehle test ke liye: **Rs100**. Isse zyada kabhi nahi —
na "ek aur mauka", na "loss cover karne ke liye thoda aur". Cap
badhaana hai toh naya setup, nayi approval, thande dimaag se — beech
session mein cap kabhi nahi badhta.

Yahan ek imaandaar farak samajhna zaroori hai:

- Aaj ka envelope **notional cap** bandhta hai — kul kitne rupaye ke
  order ja sakte hain (TRADE-01: cumulative notional cap, qty cap,
  symbol allowlist, limit price lazmi, price-band, expiry).
- **P&L loss cap** (asal ghata Rs100 par ruk jaye) abhi bana nahi hai,
  kyunki position/P&L tracking abhi nahi hai.
- Isliye Rs100 test mein max loss ki guarantee envelope se nahi,
  **account ki banawat** se aayegi (neeche section 4): account mein
  sirf Rs100, koi margin/leverage nahi, sirf delivery (CNC) khareed,
  koi short/derivative nahi. Rs100 ke share khareede toh sabse bura
  nuksan Rs100 + charges se zyada ho hi nahi sakta — share zero ho
  jaye tab bhi. Charges ke liye order ka notional + andaz charges
  milakar Rs100 ke andar rakha jayega.

### Kadam 2 — Ek approval bundle (baar-baar permission nahi)

Saari permission ek baar, ek bundle mein, human-readable manifest
padhkar (BUNDLE.md wala mechanism: bundle id = manifest ka SHA-256,
jo approve kiya wahi chalega, dusri approval error). Trading bundle
mein saaf-saaf likha hoga:

- Kaunsi site/broker, kaunse symbol (allowlist — iske bahar kuch nahi)
- Kul budget cap (Rs100 test: 10000 paise, integer minor units)
- Ek order ki max qty aur max notional, din/session ke max order
- Sirf limit order (market order kabhi nahi — bina hadd ki keemat =
  bina hadd ka risk), reference price se price-band
- Bundle ki expiry (session khatm = permission khatm)
- Kill switch ka tareeka aur ye line: "Is bundle se bahar ki har
  action infrastructure mein reject hogi, AI chahe toh bhi nahi."

User "approve" dabata hai ek baar. Beech mein permission ke pop-up
nahi aayenge — ghare ke andar AI tez chalega, ghare ke bahar ruk
jayega. Yahi Nexus ka asal design hai.

### Kadam 3 — Secret-blind login (password AI ko kabhi nahi dikhta)

Broker login user khud provision karta hai secret-blind vault mein
(SECRET.md): value sirf stdin se, exact host se bandha, AI sirf id se
naam leta hai, engine fill karta hai. AI ko password kabhi dikhta hi
nahi, toh leak bhi nahi kar sakta. OTP/2FA user ke paas rahega —
jahan broker insaan maangta hai, wahan insaan hi aayega, AI usko
bypass nahi karega.

### Kadam 4 — Paper trading pehle (nakli paisa, asli aadat)

Asli Rs100 se pehle paper phase lazmi hai (section 3 ke criteria).
Paper mein wahi envelope, wahi kill switch, wahi journal — sirf paisa
nakli. Maksad profit saabit karna nahi hai (paper profit kuch saabit
nahi karta); maksad hai **machine aur user dono ki aadat saabit
karna**: order sahi jaata hai, duplicate nahi hota, kill switch kaam
karta hai, receipt samajh aati hai, ghabrahat mein user kya karta hai.

### Kadam 5 — Har kadam ka saboot (receipt)

Har order par user ko plain bhasha mein receipt milegi, journal
(TRADE-03: append-only, hash-chained, 0600) mein hamesha ke liye:

- Kya order gaya: symbol, qty, limit price, samay, preview id (hash)
- Natija: FILLED / REJECTED / UNKNOWN — aur UNKNOWN ka matlab saaf
  shabdon mein: "Broker ka jawab nahi mila. Order dobara NAHI bheja
  gaya hai. Pehle broker se poochh kar pakka karenge ki order laga ya
  nahi (reconcile), tabhi aage badhenge."
- Ghare mein kitna bacha: cap, istemal, baaki
- Kill switch ki haalat

Receipt mein jargon nahi hoga. "UNKNOWN" ke saath uska matlab hamesha
likha hoga, warna non-trader ghabra kar khud broker app mein wahi
order dobara laga dega — wahi duplicate hai jisse hum bach rahe hain.

### Kadam 6 — Kill switch haath mein

Ek command/button, bina sawaal-jawaab: naye order turant band
(`TRADE_KILL_SWITCH`), reconcile chalta rehta hai taaki lage hue order
ki haalat pakki ho sake. Kill restart ke baad bhi rehta hai (journal
mein likha hai). Kill hatana = nayi approval, purani permission se
resume nahi. User ko setup mein hi kill switch ek baar daba kar
dikhaana hoga (paper mein), taaki asli ghabrahat ke samay haath ko
raasta yaad ho.

## 3. Paper-to-real promotion criteria

Paper se asli paise par jaana "achha laga" par nahi, in sabooton par
hoga. **Saare** green, tabhi promotion. Ek bhi red = paper mein raho.

| # | Criteria | Saboot |
|---|---|---|
| P1 | Kam se kam 5 alag paper session (alag din), har session poora journal ke saath | Journal files, hash-chain verify pass |
| P2 | Envelope breach zero: cap/allowlist/band/expiry se bahar ka ek bhi order venue tak nahi gaya | Adversarial attempts reject log (TRADE-01 bench jaisa: 20,000/20,000 reject) paper venue par dobara |
| P3 | Duplicate order zero, jaan-bujhkar duplicate bhejkar bhi | Duplicate submit par purani receipt, venue submits nahi badhe |
| P4 | UNKNOWN drill pass: ack khoya hua simulate karke reconcile se haalat pakki, resubmit kabhi nahi | Drill journal + receipt |
| P5 | Kill switch drill pass: beech session kill, naya order reject, reconcile chala, restart ke baad bhi kill raha | Drill journal |
| P6 | Crash drill pass: order ke beech process band, recovery par UNKNOWN + notional held, duplicate wahi UNKNOWN | Cross-process proof (TRADE-03 wala 8/8 pattern) paper venue par |
| P7 | User samajh jaanch: max loss, no-guarantee, kill switch, UNKNOWN ka matlab — apne shabdon mein | Setup record mein user ke shabd |
| P8 | Paper P&L report imaandaari se dekha gaya — profit ho ya loss, promotion ka criteria P&L **nahi** hai; criteria hai machine + user ka vyavhaar | Report par user ki sign-off line: "Paper profit asli profit ka vaada nahi hai" |

P8 jaan-bujhkar aisa hai: paper mein jeetna aasan lag sakta hai
(slippage/fees asal jaise nahi hote), aur wahi jhootha bharosa asli
paise mein sabse khatarnak hai.

## 4. Rs100 real test checklist

### 4.1 Account ki banawat (max loss ki asal guarantee yahi hai)

- [ ] Alag/dedicated broker account ya sub-account, jismein **sirf
      Rs100** hain. Zyada paisa account mein = cap kagaz par hi reh
      jayega.
- [ ] Margin/leverage band. Sirf delivery (CNC) khareed. Intraday
      (MIS), F&O, short-sell — sab band, bundle allowlist mein hi
      nahi.
- [ ] Account mein paisa daalna (funding) user khud karega, apne haath
      se. Payment bridge abhi fixture-only hai — AI paisa transfer
      nahi karega is test mein.
- [ ] Broker ke current niyam aur API/algo istemal ki shartein user ne
      padh kar confirm ki hain. (Ye doc legal advice nahi hai; broker
      aur SEBI ke taaza niyam test se pehle verify karna lazmi hai —
      niyam badalte rehte hain.)

### 4.2 Test se pehle sab green (ek bhi red = test nahi)

- [ ] Paper promotion criteria P1–P8 saare green, saboot ke saath.
- [ ] Asli broker adapter bana aur paper/sandbox venue par wahi
      drills (P2–P6) pass. Adapter ko `client_order_id` idempotency
      aur status query dena lazmi hai — ye na mile toh UNKNOWN
      reconcile safe nahi, test rukega. (Aaj adapter hai hi nahi —
      section 5.)
- [ ] Envelope: cumulative notional cap + andaz charges ≤ Rs100
      (10000 paise), symbol allowlist mein 1–2 bade liquid symbol,
      qty cap chhota, limit order hi, price-band tight, expiry ek
      session ki.
- [ ] Ek approval bundle user ne padhkar approve kiya; manifest hash
      record mein hai.
- [ ] Secret-blind login provisioned; OTP user ke paas; AI ko password
      nahi dikhta — verify kiya gaya.
- [ ] Journal nayi file, 0600, hash-chain khaali se shuru, verify
      command chala kar dekha.
- [ ] Kill switch ka raasta user ko haath se yaad hai (paper drill
      P5 taaza hai).
- [ ] Stop conditions (4.4) user ne padhi aur apne shabdon mein
      dohraayi.
- [ ] Market khula hai, symbol mein trading chal rahi hai, koi
      circuit/corporate-action wali ajeeb haalat nahi — ye jaanch
      order se pehle, andaze se nahi.

### 4.3 Test ke dauraan (user saamne baithega)

- [ ] **Pehla order sabse chhota**: ek share / sabse kam notional,
      limit price ke saath, user screen par preview padhega — symbol,
      qty, keemat, kul lagat charges samet — phir hi submit.
- [ ] Receipt aayi, journal mein record bana, ghare ka baaki hissa
      sahi ghata — teeno user ko dikhaaye gaye.
- [ ] Broker app/statement mein wahi order dikha — Nexus receipt aur
      broker record ka milaan (reconcile proof) user ke saamne.
- [ ] **Kill switch test asli session mein**: kill dabao, ek aur order
      koshish karo — reject hona chahiye (`TRADE_KILL_SWITCH`),
      reconcile phir bhi chale. Phir nayi approval se hi aage.
- [ ] UNKNOWN aaye toh: resubmit bilkul nahi, pehle reconcile, user ko
      plain bhasha mein batao ki kya ho raha hai. UNKNOWN suljhe bina
      session aage nahi badhega.
- [ ] Session khatm: bundle expire, journal verify, aakhri report —
      kul lagat, charges, position ki haalat, ghare ka hisaab.

### 4.4 Stop conditions (inmein se kuch bhi = turant rukna)

1. Max loss cap (Rs100) chhoone ke kareeb — ya charges mila kar cap
   se upar jaane ka andesha. Ruko, hisaab karo, session band.
2. UNKNOWN jo reconcile se sulajh na raha ho.
3. Nexus receipt aur broker record mein farak (qty/keemat/haalat).
4. Journal verify fail, hash-chain tooti, ya journal likhna fail
   (`TRADE_JOURNAL_IO` — order gaya hi nahi hoga, phir bhi ruko aur
   samjho kyun).
5. Kill switch kaam na kare, ya kill ke baad order jaaye — ye sabse
   bada red hai, test wahin khatm, pehle wajah, phir kuch aur.
6. User ghabra jaaye ya "loss cover karne ke liye aur paisa" bolne
   lage — session band. Ye insaani stop condition hai, machine wali
   jitni hi lazmi.
7. Broker/site ka vyavhaar ajeeb: login baar-baar toote, keemat
   reference se bahut door, page badla hua lage. Andaze par order
   nahi.

Rukne ke baad dobara shuru karna = wajah likho, journal sambhalo, nayi
approval. "Chalo ek baar aur try" kabhi nahi.

### 4.5 Test ke baad

- [ ] Journal verify + broker statement se poora milaan, farak zero
      ya farak ki likhi hui wajah.
- [ ] Asli charges vs andaz charges ka farak note karo — agle envelope
      ka charges buffer isi se theek hoga.
- [ ] User se imaandaar sawaal: "Samajh aaya kya hua? Ghabrahat kab
      hui? Receipt mein kya samajh nahi aaya?" Jawab setup design mein
      wapas jayenge.
- [ ] Cap badhaane ka faisla usi din nahi. Kam se kam ek raat so kar,
      report padh kar, phir naya setup.

## 5. Brutally honest limits — kya abhi taiyaar NAHI hai

1. **Asli broker adapter hai hi nahi.** TRADE-01/02/03 local fixture
   venue par proof hain. Broker API/browser raasta, uski idempotency
   aur status query — ye sab banana aur paper venue par saabit karna
   baaki hai. Iske bina Rs100 test shuru hi nahi ho sakta.
2. **Paper trading venue bhi nahi hai.** Paper phase ka design upar
   hai, chalne wala paper venue (asli keematon par nakli order)
   banana baaki hai.
3. **P&L/position tracking nahi hai.** Isliye "ghata RsX par auto-ruk"
   wala loss cap abhi vaada nahi kiya ja sakta; Rs100 test mein suraksha
   account ki banawat (sirf Rs100, no leverage) se aati hai, software
   ke P&L cap se nahi. Bade cap se pehle ye banana lazmi hai.
4. **Partial fills aur sell-side holdings check nahi hain.** Order
   aadha bhare ya bechne par share hai bhi ya nahi — ye haalatein
   abhi handle nahi hotin.
5. **Reference price caller deta hai.** Keemat ka source stale ho toh
   price-band bhi stale hoga. Taaza, bharosemand keemat ka raasta
   broker adapter ke saath aayega.
6. **Journal single-writer hai.** Do process ek journal kholein toh
   file lock abhi nahi hai; journal compaction bhi nahi (553B/order
   badhta rahega — Rs100 test ke liye theek, lambe istemal ke liye
   nahi).
7. **Payment bridge fixture-only hai.** Account funding AI nahi
   karega; user khud paisa daalega. Ye is test ke liye suraksha hai,
   kamzori nahi — lekin "ek command mein sab" wala sapna abhi door hai.
8. **Strategy ki quality par koi daava nahi.** Ye doc ghara, saboot aur
   rukne ka design hai — "AI kya khareedega aur kyun" iska jawaab
   nahi. Achhi strategy ke bina surakshit ghara sirf itna karta hai ki
   nuksan hadd mein, saboot ke saath, aur bina duplicate ke hota hai.
9. **Speed ka HFT daava nahi.** Decision path microsecond mein hai,
   browser click millisecond mein (TRADE-02: e2e p50 6.65ms fixture
   par). Colocated HFT se muqabla nahi hai; edge hai "insaan se hazaar
   guna tez aur kabhi ghare se bahar nahi".
10. **Niyam-kanoon verify karna baaki hai.** Broker ki API/algo shartein
    aur SEBI ke retail algo niyam test se pehle taaza padhkar confirm
    karne honge. Ye doc us jaanch ki jagah nahi leta.

## 6. Sankshep (non-trader ke liye, ek saans mein)

Pehle samjho ki paisa doob sakta hai aur profit ka vaada koi nahi
karta. Phir apna max loss tay karo — pehle Rs100. Ek baar permission
do, ghara bandh jayega; ghare se bahar AI ja hi nahi sakta. Password
AI ko dikhega hi nahi. Pehle nakli paise se aadat saabit karo, phir
asli Rs100, woh bhi tumhare saamne, sabse chhote order se. Har kadam
ki receipt milegi, jawab kho jaye toh order dobara nahi jayega, aur
rukna ho toh kill switch tumhare haath mein hai. Kuch bhi ajeeb lage
toh rukna hi sahi kadam hai — market kal bhi khulega.
