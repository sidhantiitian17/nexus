# Nexus Tatkal Contention Protocol (TATKAL-01)

Problem: Tatkal 10:00 par sab ek hi second
submit karte hain. Overlapping berth/segment par strict locking hai
— do log ek hi berth, overlapping stations par, ek hi second mein
nahi baith sakte. Bank/UPI callbacks threads aur holds latka dete
hain, phir retry wave aati hai. Ye sirf traffic volume nahi,
extreme contention hai strict consistency ke saath.

## Sach pehle

Nexus IRCTC ka backend nahi badal sakta. Berth locking, queue aur
payment callback ki gati server ki hai. **Berth ki guarantee Nexus
nahi deta.** Nexus sirf user-side ek legitimate koshish ko
deterministic aur contention-safe banata hai, taaki user apni hi
retry wave, duplicate submit ya double payment se na haare.

Legitimate hi: ek account, CAPTCHA/OTP user khud karega,
multi-account nahi, bypass/evasion nahi, hammering nahi. IRCTC
terms follow honge. Live booking is slice mein nahi hai.

## Predeclared plan

Pehle se approved plan, approval hash se bandha:

- Journey/account/passenger sirf typed refs (`passenger-ref-1`),
  personal values (naam, email, phone) plan mein nahi.
- Ranked alternatives: train/class/date/from/to/segment refs,
  har alternative ka max fare, waitlist allowed hai ya nahi.
- Wallet cap hard: koi fare/payment cap se upar nahi.
- Opening time, expiry, max attempts, retry window, backoff,
  jitter seed, clock-skew tolerance.
- Approval ke baad plan badla to hash mismatch, refuse.

Schedule receipt: prepare-by, ready-by, CAPTCHA handoff time,
submit-not-before (opening), expiry — exact, pehle se.

## State machine

```text
prepared -> ready -> waiting_open -> captcha_handoff -> submit_once
  -> payment_handoff -> payment_pending -> confirmed
  -> failed | unknown | alternatives | stop_for_user
```

- Opening se pehle submit refuse. Clock skew tolerance se zyada
  ho to stop_for_user.
- CAPTCHA handoff sirf important step par; user CAPTCHA kare,
  phir Nexus aage badhe. OTP bhi user ka.
- **Single-flight lease:** ek plan ka ek hi in-flight submit.
  Duplicate/concurrent submit refuse.
- Crash/restart par mid-submit ya mid-payment session `unknown`
  bankar aata hai — pehle reconcile, phir kuch aur.

## Retry policy

- Sirf definitive busy response (429/503/server-busy) par retry.
- Bounded exponential backoff + deterministic jitter (seed se;
  same plan = same schedule), max attempts plan-wide, retry
  window bandha, `Retry-After` floor ki tarah respect.
- **Submit outcome unknown (timeout/drop) ho to retry bilkul
  nahi** jab tak reconcile na ho. Lease bandha rehta hai.
- Isse retry wave mein Nexus apna hissa nahi badhata: sab ek
  second dobara nahi toot padte, backoff faila deta hai.

## Payment

- Amount approved fare cap aur wallet cap dono ke andar, warna stop.
- Payment ek hi baar start. Pending/unknown par dusra payment
  ya dusra submit refuse.
- Late/duplicate callback idempotent: wahi receipt dobara aaye
  to ignore-count, dusri receipt aaye to stop_for_user.
- Confirmed sirf verified receipt se. Unverified receipt kabhi
  confirmed nahi banata.

## Alternatives

Primary sold-out/fail ho to sirf pehle se approved ranked
alternative chalega, relevant-only card ke saath (rank, train,
class, date, segment, max fare, waitlist). Boundary ke bahar ka
option = stop_for_user, guess nahi.

## CLI

```text
nexus tatkal plan --file <plan.json> [--approve --confirm]
sudo -k nexus approve yes <code>        # sirf tum, apne terminal aur password se
nexus tatkal simulate [--users N] [--berths N] [--seed N]
nexus tatkal status --plan-id <id>
```

Agent apna plan khud approve nahi kar sakta. `--approve --confirm` pehli
baar `TATKAL_HUMAN_ONLY` aur tumhara command deta hai; sign ke baad wahi
command plan store karta hai. Bina sign wala stored plan `status` par bhi
refuse hota hai.

Strict parsing, value-free errors, compact JSON. Stored plan
`$NEXUS_HOME/tatkal/<plan-id>.json`, atomic, 0600, hash integrity;
tamper par fail-closed.

## Simulation

1000 simulated users ek hi second, overlapping segment intervals,
bounded server capacity per tick, payment callback delays +
duplicate callbacks, kuch submits unknown timeout. Nexus policy
vs naive retry-all ke numbers `nexus tatkal simulate` deta hai:
duplicate submits, retry amplification, unknown double-pay,
confirmed unique berth, alternatives offered.

## Honest limits

- Backend locking/queue Nexus solve nahi karta; berth guarantee nahi.
- Live IRCTC booking, login, CAPTCHA/OTP handling, asal payment
  is slice mein nahi hai — protocol + simulation hai.
- Simulation model hai, asal IRCTC load ka daava nahi.
- Ek user ka protocol sabke liye contention khatm nahi karta;
  ye user ko apni galti (duplicate/retry-storm/double-pay) se
  bachata hai aur server par bojh kam rakhta hai.
- Release gate abhi FAIL/NO-GO hai.
