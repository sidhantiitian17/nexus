# Payment bridge (PAY-01)

Consent-bound, exactly-once browser payments inside the permission-bundle
budget envelope. The payment step is shown to the user as a preview; explicit
consent (a signed mandate over the exact offer) turns it into an instant
purchase; infrastructure guarantees the money moves at most once and never
outside the approved envelope.

## Why

`spend` debits the envelope but is disconnected from the payment click:
debit-then-crash accounts money that never moved, click-then-crash moves
money never accounted, and a double click double-pays while spend-id dedup
only protects the accounting. Nothing bound approval to the exact offer, so
a price change between preview and click was invisible. PAY-01 wires the
mandate layer (MANDATE-01/02) into dispatch with an honest browser-path
analogue of atomic commit: a dispatch journal with an explicit UNKNOWN
outcome.

## Flow

1. **Preview** (`pay_preview` op, bundle mode, `pay` action grant): reads the
   live page — amount element text (strict parse to minor units; raw text
   kept in the action body), pay-target label, host, document generation —
   and returns the canonical action body, its SHA-256 hash, and a
   human-readable approval text. The confirmation marker must not already
   match before payment (`PAY_MARKER_PREEXISTING`): a previous order's
   banner cannot confirm this payment.
2. **Approve** (`sudo -k nexus approve payment <code>`): only a person can,
   one payment at a time ([HUMAN-APPROVAL.md](HUMAN-APPROVAL.md)). The preview
   returns `approval.humanCommand`; the command shows amount and site and signs
   with the root-held key. The same preview then returns `approval.mandate`.
   The signature binds payment id + action hash + document revision + audience
   (bundle id) + expiry + the journal file. `nexus pay approve` only asks and
   hands over what the person signed (`PAY_HUMAN_ONLY` until then). Until
   2026-12-22 it signed with a key of the user's own, so an agent could approve
   its own payment; `pay init-key` is gone.
3. **Pay** (`pay` op): signature and caller verified first, then the journal
   is consulted — a known mandate reports its recorded outcome (receipt
   replay / `PAY_UNKNOWN` / consumed) before any live-page check, so a
   crashed session's UNKNOWN is never masked as `REVISION_MISMATCH`. For a
   fresh mandate the action is rebuilt from live page values; any drift
   (price, label, host, document generation) fails verification before side
   effects. Then: journal `RESERVED` → envelope debit under the `pay` grant
   (spend id `pay:<mandateId>`) → journal `DEBITED` → target resolve +
   dispatch-boundary reauthorization → journal `DISPATCHED` (fsync) →
   mouse press → confirmation-marker poll → `CONFIRMED` (receipt) or
   `UNKNOWN`.
4. **Status** (`pay_status` op / `nexus pay status`): journal state; works
   after restart with no page loaded. Wrong bundle → `CALLER_MISMATCH`.
5. **Reconcile** (`pay_reconcile` op): for UNKNOWN payments, the engine
   verifies the approved confirmation marker on the live merchant page and
   only then marks CONFIRMED. Automation never guesses non-charge.
6. **Release** (`nexus pay release --mandate <id> --evidence <text>`): the
   only path that returns a held debit to the envelope. For an UNKNOWN payment
   a person must sign that it was not paid, since a wrong answer lets the same
   limit be spent twice. The evidence is recorded; the bundle debit is released exactly
   (chunk + total) and the journal records RELEASED with the evidence.

## The decision

`decide_payment` takes the signed facts, the live page and the clock as
arguments and returns yes or one typed refusal. No model is asked and nothing is
weighed: the same input gives the same answer. A permission bundle never stands
in for the signature on a payment. It names sites and a limit, not a payment, so
both are needed. If one payment of some amount to some site is DISPATCHED or
UNKNOWN, another of that amount to that site is refused with `PAY_UNKNOWN`,
under any approval and any bundle, until the first is settled.

## Failure semantics

- **Debit-first**: the envelope cap is a hard constraint, so money is
  reserved before the effect. Failures provably before dispatch (target
  gone, document moved, reauthorization refused) release the debit
  automatically — the absent `DISPATCHED` marker proves the click never
  happened.
- **UNKNOWN is sticky**: retrying a DISPATCHED/UNKNOWN mandate returns
  `PAY_UNKNOWN` and never re-clicks. It resolves only via reconcile
  (marker verified live) or operator release (evidence recorded).
- **Crash recovery**: RESERVED (crash before debit) and DEBITED (crash
  before dispatch) entries are recovered on retry once stale (>180s, so a
  concurrent in-flight attempt in another process is never mutated);
  DISPATCHED reads as UNKNOWN.
- **Mandates are single-use**: REJECTED/RELEASED/consumed mandates require a
  new preview and approval.
- **Over-cap** debits reject before dispatch (`BUNDLE_BUDGET_EXCEEDED`),
  journal REJECTED, zero charges.

## Bundle integration

- New grantable action `pay`. A budget chunk must grant `spend` or `pay`;
  `pay` without a budget cap is invalid at declare time.
- `spend_as` debits under a specific action; pay debits require the `pay`
  grant itself, so an accounting-only bundle cannot be turned into payments.
- Spend records (chunk, amount, currency, host, action) make release exact;
  legacy spend ids without records cannot be released (fail-closed).
- Pay ops are local-terminal only: they are not on the bridge allowlist.

## Limits

- Confirmation is page-marker based. A merchant that charges without
  showing the declared marker yields UNKNOWN (safe); a marker shown without
  a charge would yield CONFIRMED — the marker is part of the human-approved
  action body for exactly this reason, and pre-existing markers are refused.
- Same-label element repurposing inside one document is invisible to label
  re-reads (same boundary as DIFF-03).
- The signing key is root's. What a stolen password or a changed journal
  file still allows is in [HUMAN-APPROVAL.md](HUMAN-APPROVAL.md).
- Amount parsing assumes 100 minor units per major unit and a single
  unambiguous amount in the selected element; anything else fails closed.
- Exactly-once durability costs latency: journal fsyncs + live re-reads put
  warm pay at ~46ms median vs ~14ms for an unguarded click+spend on the
  proof VM. The unguarded baseline has no crash safety and double-pay
  exposure; the overhead is the price of the guarantee.

## Evidence

2026-12-22, with a person's signature per payment: `staged/run.sh` (real
Chrome, local fixture ledger) 23/23 local and 20/20 bridge, including price
change after the yes, over the limit, a dropped answer that stays UNKNOWN with
money moved once, and reconcile.

Before that, with the old key: `reports/pay-proof.py` (server-side charge
counter): 43/43 checks — happy path, receipt replay, marker-preexisting refusal, in-place
price change → `HASH_MISMATCH`, document change → `REVISION_MISMATCH`,
UNKNOWN + reconcile, over-cap rejection, wrong caller, SIGKILL
mid-dispatch + restart (UNKNOWN, no double charge, reconcile from order
status), operator release, pre-dispatch release. Raw:
`reports/baseline-logs/pay-01.json`.
