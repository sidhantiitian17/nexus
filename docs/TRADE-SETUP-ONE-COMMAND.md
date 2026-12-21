# One-command trade setup — `nexus trade setup` (paper/mock)

User sirf **amount + broker** deta hai, baaki AI seconds mein set
karta hai. Broker bandha nahi hai — Dhan / Upstox / FYERS / mock,
engine ek hi. Asli paisa, asli account, credential, signup —
kuch nahi chhua jaata; sab paper/recorded-fixture hai.

## Command

```bash
# Interactive: do sawaal (amount, broker), setup dikha, ek approval
nexus trade setup

# Ek command, script/AI ke liye
nexus trade setup --amount 10000 --broker dhan
nexus trade setup --amount 50000 --broker fyers --max-loss 2000 \
  --symbols RELIANCE,TCS --gym-level 3 --hours 8 --approve
nexus trade setup --amount 10000 --broker upstox \
  --journal mera.strategy.paper.journal --approve   # restart-proof
nexus trade setup --amount 10000 --broker mock --json
```

Flags: `--amount` (poora rupee, `10,000` chalega; Rs 100 se
Rs 1 crore), `--broker`, `--max-loss` (default amount ka 10%),
`--symbols` (default `DEMO`), `--gym-level` 1–5 (default 1),
`--hours` 1–168 (default 24), `--journal`, `--approve`, `--json`.

## Har kadam plain Hinglish mein

1. **Max loss sabse pehli, sabse badi line** — uske turant baad
   "Profit ki guarantee NAHI hai" aur PAPER MODE, chhote aksharon
   mein kuch nahi.
2. Risk ghara (envelope): symbol allowlist, kul notional = amount,
   hamesha limit order, reference se 10% price band, leverage/
   short/F&O kabhi nahi, expiry ghanton mein.
3. Paper book ban gaya (`StrategySession` ke andar wala PaperBook,
   TRADE-04/05 reuse): nakli cash = amount, asli paisa 0. Max loss
   chhoote hi khareedna band, sirf exit.
4. Gym level check: us level ka pass bar / min attempts / drawdown
   hadd (`gym_curriculum::level_spec`), gym ka Rs 1,000 paper /
   Rs 100 max loss. **Ye sirf bar hai** — pass ka saboot setup ke
   paas nahi hota, isliye asli paisa hamesha BAND likha aata hai.
5. Feed adapter chunav: broker ke naam ka recorded-fixture adapter
   (`feed::BrokerKind` + `open_feed` reuse — setup apna broker-naam
   nahi banata). Kasauti asal hai: usi broker ke recorded format
   mein nakli tick daalkar Signal banta hai ya nahi, ye setup ke
   andar chalta hai; na bane toh setup fail. Saath mein saaf likha:
   asli feed abhi juda nahi, koi login/password/API key manga hi
   nahi gaya.
6. Approval: bina `--approve` (ya interactive mein `approve` likhe
   bina) koi order chal hi nahi sakta. Ek approval, plan_id
   hash-binding; dusri approval refuse (TRADE-05 flow).
7. Journal diya toh restart-proof (`*.strategy.paper.journal`),
   nahi diya toh saaf likha aata hai ki setup sirf is process ki
   yaad mein hai.
8. Aakhri line: kill switch hamesha user ke haath mein.

`--json` wahi hisaab machine ke liye deta hai (`mode:"PAPER"`,
`realMoney:false`, `profitGuarantee:false`, `feedMock:true`, …) —
plain text aur JSON ek hi `SetupReport` se bante hain.

## Fail-closed, har jagah

Galat amount (0 / Rs 100 se kam / Rs 1 crore se zyada / decimal /
negative), max-loss > amount, anjaan broker, gym level 0/6,
hours 0/169, galat symbol, anjaan/duplicate flag, missing value,
galat journal naam, interactive mein khaali jawab (EOF) — sab
stable error code + Hinglish wajah ke saath refuse, aadha setup
kabhi nahi banta. Credential jaisa flag (`--api-key`, `--password`,
…) khaas refuse hota hai: setup ko credential chahiye hi nahi.

## Honest limits

- **Asli broker feed/adapter abhi juda nahi hai** — teeno broker
  ke recorded-format adapter hain, live websocket/API nahi. Broker
  chunav aaj naam + format bandhta hai, asli connection nahi.
- **Broker chunav plan_id/journal mein bandha nahi hai.**
  `TradePlan` mein broker field nahi hai, isliye approved journal
  se broker wapas nahi milta; report mein dikhta hai bas. Agla
  kadam: broker ko plan canonical hash ya setup-manifest record
  mein bandhna (strategy.rs ka faisla hai, setup ne chhua nahi).
- **Envelope ke andar ke number** (max qty/order, order-count)
  `StrategySession` ke andar bandhe hain, bahar getter nahi hai;
  setup wahi dikhata hai jo plan se pakka hai (notional, band,
  expiry, symbols). Getter aaye toh report seedha wahi padhega.
- Gym check pass ka saboot nahi hai aur asli paisa kholne ka
  raasta setup mein hai hi nahi — woh gym pass + human review ke
  baad ka alag, dheere wala faisla hai.
- Dhan ke liye symbol map mein demo securityId (1333) bandhta hai;
  asli securityId asli adapter ke saath user ke map se aayegi.
- Symbol naam sirf bade akshar/ank (plan ka niyam) — `M&M` jaise
  nishan wale naam abhi nahi chalte.
- Bina `--journal` setup process ke saath mar jaata hai; ye
  jaan-bujhkar hai (cwd mein chupke se file nahi banti), aur
  output mein saaf likha aata hai. Journal plan-bound hai (expiry
  samet), isliye naya session = nayi journal file; purani file par
  alag plan chalaya toh mismatch refuse hoga.

## Code

`native/src/trade_setup.rs` (naya module; `feed.rs`/`trade.rs`/
`strategy.rs` ke andar kuch nahi badla, sirf public API),
`main.rs` mein ek dispatch branch + ek help line. TDD: 14 tests
pehle RED, phir implementation. Setup command ~2ms mein poora
hota hai (debug binary, VM) — seconds wala vaada yahin se hai,
asli feed judne par network samay uske upar lagega.
