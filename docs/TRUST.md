# Nexus Trust Safety (TRUST-01)

Nexus ka ek faida: user ko phishing, fraud websites aur sasta-deal
trap se bachana. Price/option comparison mein jis platform ki
pehchan/trust pakki na ho, use saaf **not verified** bola jayega —
sabse sasta hone par bhi woh verified ke barabar safe nahi dikhega.

## Labels

- `verified` — exact known-brand origin, user-trusted origin, ya exact
  expected origin. Sirf HTTPS kabhi verified nahi banata.
- `not_verified` — pehchan/trust establish nahi hua. Default yahi hai.
- `suspicious` — phishing/fraud sanket: brand lookalike
  (edit-distance/homograph-ish), brand subdomain/path trap, punycode,
  IP host, HTTP sensitive page, redirect/landing mismatch, sensitive
  form unverified origin par, seller/refund/contact gayab, urgent
  cheap-deal language (weak), price median se bahut kam.
- `blocked` — high-risk: URL credentials/@ confusion, IP/HTTP par
  payment/login/card, lookalike + sensitive form. Sensitive action
  refuse; override bhi blocked ko nahi kholta.

## Price comparison

- Recommended sirf sabse sasta **verified** option hota hai.
- Sabse sasta overall alag dikhta hai, warning ke saath:
  “Sasta hai, lekin verified nahi hai.”
- Koi verified option na ho to recommendation nahi di jati.
- Suspicious/blocked kabhi recommended nahi hote.
- Not verified par login/payment/submit se pehle explicit user
  override chahiye, origin + action + expiry scoped.

## Human handoff UX

User bas goal bataye. AI + Nexus maximum kaam background mein kare:
khoj, comparison, trust jaanch, page/form taiyaar. User ke liye sirf
important page/step khule — payment, CAPTCHA, OTP, final consequential
approval, ya trust stop. Har handoff mein exact reason, prepared state,
resume token aur resume action hota hai. User woh step kare, phir
Nexus resume karke kaam complete aur verify kare. Baar-baar manual
navigation nahi. OTP/password Nexus kabhi collect nahi karta.

## CLI

```text
nexus trust check <url> [--brand <brand>] [--expected-origin <origin>]
  [--action browse|login|payment|otp|card|submit] [--form password,otp]
  [--seller-identity yes|no] [--refund-policy yes|no] [--contact yes|no]
  [--urgent] [--redirect-from <url>] [--at <unix>]
nexus trust compare --file <offers.json>
nexus trust registry list|add <origin> --confirm|remove <origin>
nexus trust override grant <origin> --action <action> --expires-at <unix> --confirm
nexus trust override list|revoke <origin> --action <action>
sudo -k nexus approve yes <code>        # sirf tum, apne terminal aur password se
```

`registry add` aur `override grant` agent khud pakka nahi kar sakta: pehli
baar `TRUST_HUMAN_ONLY` aur tumhara command aata hai, sign ke baad wahi
command chalta hai. Registry file mein haath se likhi entry ka koi asar nahi.
Hatana (`remove`, `revoke`) bina sign ke hota hai.

Output compact JSON: label, decision
(`allow|warn|stop_for_user|allow_with_override|block`), typed reason
codes, Hinglish/English explanation, handoff, receipt SHA-256.
URL ke credentials/path/query output mein echo nahi hote.

## Registry

Chhota known-brand seed hai (Amazon, Flipkart, IRCTC, Google,
Microsoft, Apple, Paytm, PhonePe, Razorpay, SBI, HDFC, ICICI) —
comprehensive hone ka daava nahi. Update mechanism: signed/versioned
brand registry future launch ka kaam hai; abhi seed code mein hai aur
user apna trusted origin explicit `--confirm` se jod/hata sakta hai.
Local registry `$NEXUS_HOME/trust-registry.json`, atomic write, 0600,
hash integrity; tamper par fail-closed.

## Honest limits

Local signals fraud ya legitimacy prove nahi karte. Koi live threat
feed, domain-age ya reputation source abhi nahi hai, isliye aisa koi
daava nahi. False positive/negative mumkin hain: naya asal business
not_verified dikhega, aur saaf dikhne wala fraud pakda nahi bhi ja
sakta. Isiliye verified par bhi amount/details confirm karna hai, aur
not_verified ko kabhi verified jaisa pesh nahi karna hai.
Release gate abhi FAIL/NO-GO hai.

## Main-screen contract

AI options Nexus main screen par batayega; user ko sirf relevant info
dikhega — result-first option cards: naam/id, price, verified /
not_verified / suspicious / blocked label, recommendation aur warning.
AI reasoning backend mein rahegi, screen par nahi. User workflow
approval dega; approval `workflow_hash` se bandha hoga jo cards,
prices, labels aur recommendation ko bind karta hai — approval ke baad
kuch badle to hash badlega aur dobara approval lagega. Phir Nexus
execute karke result verify karega aur sahi info/result direct screen
par dega. Provider user dega; Nexus independent AI tool jaisa feel
dega, provider peeche rahega.

Target: almost pura web AI agents ko milliseconds mein accuracy ke
saath access mile. Zero-mistake ka absolute daava nahi hai; verification
aur fail-closed gates se mistake chance negligible rakhna target hai —
pakka na ho to rukna, guess karke aage badhna nahi.

## Option images

Har option card ke saath image aayegi, taki user product dekh ke final
kare. Pehle exact product image as-it-is (`image_source: product`),
variant ke saath (`image_variant`, `image_hash`, `image_alt`). Product
image na mile to site ka relevant screenshot fallback
(`image_source: screenshot`) saaf label/warning ke saath:
`site_screenshot_fallback_not_product_photo`. Image gayab ho to
`product_image_missing`, hash/variant mismatch ho to
`image_hash_mismatch_variant_check` warning. AI-generated substitute
image kabhi nahi dikhegi (`ai_generated_image_not_allowed`).

Fast thumbnail/cache: card mein `thumbnail_key` (image URL + variant ka
hash) hota hai; Nexus thumbnail ek baar bana/cache karke screen par
turant dikhaye, asal image background mein verify ho. Image hash
workflow approval hash mein bhi bandha hai — approval ke baad image
badle to dobara approval.

## Deterministic, Skydive-jaisa lekin pakka

Speed aur computer-use ki taakat achhe computer-use agents jaisi, lekin
core mechanism screenshot-guessing nahi. Same goal + same verified state = same approved workflow, same
checks, same result. State badle to workflow hash badlega, checks
dobara chalenge, zaroorat par dobara approval. Screenshot sirf user ko
dikhane/fallback ke liye hai, faisla verified state aur deterministic
checks se hoga.

## Hands-free dictate

Claude, Codex aur Gemini-Antigravity ke native dictate feature ko Nexus
se direct access dena direction hai: user bolkar goal de, options sune/
dekhe, approval bole, result sune — hands-free. Provider support
verified hue bina claim nahi hoga: jis provider ka native dictate
Nexus se sach mein judta hai wahi supported bola jayega. Fallback saaf
hai: provider dictate na mile to Nexus apna voice input/typed goal lega,
aur payment/CAPTCHA/OTP/final approval hamesha user ke important step
par hi hoga, dictate se bypass nahi.
