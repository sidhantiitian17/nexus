# DECISION-SYNC-01 — Nexus login key + multi-device training-log sync

Sarthi design (2026-12-21): ek hi user multiple device par same Nexus
chalaye, training logs ko fark na pade; multiple devices se logs
collect hokar user ke connected Kaggle ya Google Drive par upload
hon; Nexus sirf wohi logs banaye jo sachmuch fine-tuning ke liye
relevant hon. Credentials log mein kabhi nahi, privacy switch aur
delete ka haq hamesha, upload user ki marzi se.

## Login key (Google-login jaisa, bina password/server)

- Account = Ed25519 keypair, primary device par `nexus decision
  identity init` se banta hai. `accountId` = public key ke hash ke
  pehle 32 hex — pehchan hai, secret nahi.
- Har device ka apna keypair. Naya device `identity join-request`
  deta hai (sirf device public key), primary `identity approve`
  se device certificate sign karta hai (365 din expiry), naya device
  `identity install-cert` karta hai.
- Koi shared secret device se device nahi jaata. Account private
  key primary se bahar kabhi nahi jaati; `identity show` mein
  private key kabhi nahi dikhti; key files 0600, dir 0700.
- Device kho jaye: cert expiry par rukta hai; revocation list
  (account-signed, sync ke saath failti hai) agla kadam hai.
- Primary kho jaye: account key ka backup hi recovery hai
  (recovery export user ke haath, encrypted, agla kadam). Bina
  backup naya account = nayi pehchan; purane bundles purane
  account ke hi rahenge, merge mein mix nahi honge.

## Sirf relevant logs (relevance filter)

Bundle banne se pehle har device par filter lagta hai:

- Noise ops (`ping`, `reset`, `exit`) drop.
- Exact consecutive duplicates collapse.
- Same-op ok→ok bina decision wala pair irrelevant, drop.
- Decision label (`option:n` / `not_now` / `handoff`), failure aur
  failure-ke-baad-recovery raasta hamesha bachta hai.
- Example schema bandha hai: `prevOp, prevOk, prevErrorCode?,
  label` — host, URL, selector, value, credential ke liye field
  hai hi nahi (DECISION-01 allowlist ke upar).
- Bundle stats mein `rowsIn / noiseDropped / duplicatesCollapsed /
  irrelevantDropped / examplesOut` saaf dikhta hai — kitna kata,
  kitna bacha, chhupa kuch nahi.

## Sync bundle (har device, signed, deterministic)

- `nexus decision sync bundle --out <file>`: recording enabled +
  device cert zaroori, warna fail-closed refuse.
- Bundle mein accountId, deviceId, chain head, filter stats,
  relevant examples, device cert aur device-key signature hai.
- `bundleId` content se banta hai: same log dobara bundle karo toh
  same id — upload dedupe isi se hoga, duplicate upload nahi.
- Tamper signature/cert/bundleId verification mein pakda jata hai.

## Merge (sab devices, ek dataset)

- `nexus decision sync merge --out dataset.jsonl --bundle a.json
  --bundle b.json ...`: har bundle ka cert chain + signature
  verify, account mismatch refuse, example-id se dedupe,
  deterministic kram (ts, deviceId, id), aakhri 10% eval split.
- Output wahi schema hai jo `decision export` deta hai, isliye
  local baseline aur Kaggle fine-tune dono seedha istemal karte
  hain. Device badalne se dataset ka roop nahi badalta.

## Upload adapter (agla kadam, design pakka)

- Opt-in alag hai: `sync enable --target kaggle|drive` recording
  switch se alag marzi hai. Default band; band ho toh upload
  refuse (`SYNC_DISABLED`).
- Enable ke baad bhi jab tak user apna Kaggle/Drive account
  connect na kare (credential vault se, chat mein kabhi nahi),
  upload imaandaar `SYNC_NOT_CONNECTED` deta hai — fake success
  kabhi nahi. Pehle kadam mein yahi implemented hai.
- Kaggle adapter: private dataset (`isPrivate: true`) mein sirf
  naya `bundleId` version ke roop mein, free GPU, $10 AI credit
  kabhi nahi, training ke baad kernel+dataset delete karke gayab
  confirm (voice microtrain wala bandobast).
- Drive adapter: `appDataFolder` (app ke alawa kisi ko nahi
  dikhta) mein `nexus-decision/<accountId>/<bundleId>.json`;
  merge koi bhi device kar sakta hai.
- Automatic matlab: sync enable + account connect ke baad naya
  bundle bante hi peeche upload; har upload log mein dikhega,
  `sync disable` turant rokega.

## Privacy aur delete

- Recording default OFF (DECISION-01), sync default OFF, dono
  alag switch. Dono on hon tabhi data device se bahar ja sakta hai.
- `nexus decision purge` log, model, registry, identity aur sync
  config sab delete karta hai. Remote delete (Kaggle dataset /
  Drive folder) adapter ke saath aayega; tab tak upload hi nahi
  hota, isliye remote par kuch hai hi nahi.
- Log mein steps hi hain; confidential data design se bahar hai.

## Pehla kadam implemented (2026-12-21)

Identity init/show/join/approve/install-cert, relevance filter,
signed deterministic bundle, multi-device merge dedupe ke saath,
sync opt-in fail-closed. Unit tests 6/6, do-device live proof
`reports/decision-sync-proof.py`. Baaki: Kaggle/Drive upload
adapter (user connect ke baad), revocation list, recovery export,
replay/bridge andar ke steps.
