# Nexus modules: declarative workflow packets

A Nexus module, in this slice, is a **declarative JSON packet**: bounded
identifiers, typed input references, an exact-origin permission envelope, a
budget/expiry envelope, and a fixed vocabulary of workflow steps. It is data,
not code.

Read this first, because the honest limits are the design:

- **No arbitrary code.** There is no field for source code, shell commands,
  scripts, or free text, and no code-execution path in this module system.
  Installing, verifying, or exporting a packet never compiles or runs
  AI-written (or human-written) code. A future "AI writes a module on the
  device" feature would need a real sandbox, signing, and review story that
  does not exist yet; nothing here should be read as providing one.
- **No live effects.** Nothing in this slice books a ticket, pays, logs in,
  touches a wallet, or talks to a website. Verification is a deterministic
  fake-data simulator. There is no CAPTCHA or OTP bypass: those are
  `stop_for_user` reasons, full stop.
- **Local library only.** The "library" is a directory on this machine
  (`NEXUS_LIBRARY_DIR`, default `$NEXUS_HOME/library`). There is no public
  registry, no network fetch, no signing authority, no provenance,
  reputation, or review. A packet's SHA-256 is an integrity check against
  the local registry state, not proof of authorship: anyone who can write
  both `packet.json` and `state.json` can forge a consistent pair. Treat
  the library directory and `$NEXUS_HOME` as trusted local input.
- **Privacy gates are structural, not a guarantee.** The schema cannot
  carry literal personal values (inputs are typed references only) and the
  parser rejects obvious email/phone/secret/canary-shaped strings. That is
  a fail-closed guard, not a proof: a determined author could still encode
  meaning in choices of ids, origins, categories, or step shapes. Manual
  export requires explicit consent plus an exact preview-hash match.
  Automatic free-library entry requires prior recorded consent, a verified
  success receipt, and the same schema/canary gates; `library proof`
  shows the packet field inventory and hashes so private-detail absence
  can be inspected.

## CLI

All commands print exactly one JSON line on success:
`{"ok":true,"op":"module-...","result":...,"modelCalls":0}`.
These operations make no model calls. Errors print
`{"ok":false,"error":{"code":...,"message":...}}` and exit non-zero;
malformed invocations (unknown or duplicate flags, missing required
arguments or consent) exit `2` and have no side effect.

```text
nexus module validate <file>            # parse + scan + validate only
nexus module preview <file>             # full preview incl. preview_hash
nexus module install <file>             # install into the local registry
nexus module list                       # compact installed entries
nexus module inspect <id>               # highest installed version of <id>
nexus module verify <id>                # fake-data verification, by id
nexus module verify --file <file>       # fake-data verification, by file
nexus module enable <id>
nexus module disable <id>
nexus module remove <id>                # all installed versions of <id>
nexus module kill-switch                # disable every installed module
nexus module export <id> --out <file> --consent --preview-hash <hash>
nexus module example-ticket --out <file>
nexus module consent grant --accept-free-library [--at <unix>]
nexus module consent revoke [--at <unix>]
nexus module consent status
nexus module record-success <id> --outcome success|failure|unknown|stopped_for_user [--at <unix>]
nexus module auto-contribute <id> [--at <unix>]
nexus library list                      # compact entries from the local dir
nexus library search <term>             # substring match on id / category
nexus library install <id>              # install highest version from library
nexus library proof <id>                # privacy proof for contributed packet
```

Environment:

- `NEXUS_HOME` — registry root (default `~/.nexus`).
- `NEXUS_LIBRARY_DIR` — local library directory (default
  `$NEXUS_HOME/library`).

`inspect`, `enable`, `disable`, `verify <id>`, and `export` act on the
highest installed version of the id. `remove` deletes every installed
version, but loads the module first so a tampered registry is reported
rather than deleted blind.

### Verification exit codes: branch on status, not just exit code

`verify` returns a verification object with `status`
(`success` / `failure` / `unknown`), `checks`, `errors`, and `outcome`.
Callers must branch on `status`/`outcome`, not on the exit code alone: a
`failure` verification arrives in an `ok:true` envelope while exiting `1`
(the command ran, the packet failed), and an `unknown` verification exits
`0` while explicitly not being a success (see below).

## Packet schema (schema_version 1)

Unknown fields are rejected everywhere, including nested objects. A packet
is at most 256 KiB. The bundled example is
`examples/modules/india-timed-ticket.json`.

| Field | Shape |
|---|---|
| `schema_version` | must be `1` |
| `id` | bounded lowercase slug, 3–64 chars, `[a-z0-9_-]`, no `--`, alphanumeric at both ends |
| `version` | bounded semver `X.Y.Z` (no leading zeros) |
| `category` | `travel_ticket`, `document`, `spreadsheet`, `dashboard`, `prototype`, `job_application`, `research`, `image`, `custom_workflow` |
| `visibility` | `private` or `shareable` |
| `tier` | `premium_private` or `free_contribution` |
| `inputs` | ≤ 32 of `{name, kind, required}`; names are unique lowercase snake_case ≤ 32 chars |
| `permissions` | `{origins, actions, budget, expires_at_unix, data_classes}` |
| `steps` | 1–64 of `{op, input, action, reason}` (`input`/`action`/`reason` nullable) |
| `success` | `{condition, outcome}` (see semantics below) |

Input kinds are **references, never values**: `text_ref`, `secret_ref`,
`date`, `station_code`, `money_minor`, `count`, `choice`. A `secret_ref`
names a secret the user would supply through the vault at run time; no
secret value is ever carried in a packet, and `secret_ref` inputs require
the `account_access` permission.

Permissions:

- `origins`: ≤ 16 unique **exact https origins** (e.g.
  `https://www.irctc.co.in`). No wildcards, paths, queries, fragments,
  userinfo, or trailing-slash/default-port noise — the string must equal
  the serialized origin. Web actions (`observe`, `fill`, `submit`,
  `account_access`) require at least one origin.
- `actions`: 1–6 unique of `schedule`, `observe`, `fill`, `submit`,
  `pay_within_cap`, `account_access`. Every step's action must be declared
  here; undeclared action use fails validation. Declared-but-unused
  permissions are called out as preview warnings.
- `budget`: `null` or `{currency: INR|USD|EUR, max_minor}` with
  `1 ≤ max_minor ≤ 10^12` (minor units: paise/cents). `submit` and
  `pay_within_cap` require a budget cap; `pay_within_cap` also requires
  the `payment_authorization` data class, and `account_access` requires
  `identity_ref`.
- `expires_at_unix`: non-zero. An expired envelope fails verification
  (`status: failure`, `outcome: expired`) even though the packet is
  schema-valid.
- `data_classes`: ≤ 5 unique of `travel_details`, `identity_ref`,
  `payment_authorization`, `contact_ref`, `document_ref`.

Step ops are a fixed vocabulary; each op pins its allowed action and input
kind, so a step cannot quietly do more than its op says:

| Op | Required action | Input / reason rule |
|---|---|---|
| `schedule_at` | `schedule` | a `date` input |
| `require_account_permission` | `account_access` | — |
| `check_wallet_cap` | `pay_within_cap` | a `money_minor` input; budget required |
| `prepare_form` | `fill` or `observe` | — |
| `submit_within_permission` | `submit` | budget required |
| `stop_for_user` | none | `reason` required, no action/input |
| `verify_result` | `observe` | — |

`stop_for_user` reasons: `otp`, `captcha`, `payment_confirmation`,
`outside_permission`, `unknown_result`. These are hard stops for a human,
never things to route around.

Note what the permission envelope is and is not: it is a **declared,
validated bound** on what the workflow may do, checked for internal
consistency (step coverage, budget presence, expiry). In this slice no
executor runs steps against live sites, so installing or enabling a module
grants no live account access and performs no action. Any future executor
must enforce this envelope at run time; until then the envelope is a
contract, not a runtime sandbox.

### Success semantics: `unknown` means unknown

The `success` pair is constrained by whether the packet submits:

- With a `submit_within_permission` step, the only legal declaration is
  `condition: external_result_unknown`, `outcome: unknown`. An external
  submit can never be declared a local completion; whether it booked,
  paid, or failed is unknown until independently observed outside this
  module system. Never assume booked.
- Without a submit step, either `prepared_not_booked` /
  `prepared_not_booked`, or `all_steps_completed` / `completed_local`.

## Preview and the preview hash

`module preview <file>` returns the full packet in compact form — id,
version, category, visibility, tier, inputs, the complete permission
envelope, steps, success declaration — plus `warnings` (e.g. external
submit unknown, budget-bounded payment, unused permissions, secret
references) and `preview_hash`.

`preview_hash` is the SHA-256 of the packet's canonical serialization. It
identifies the exact packet value: reformatting the JSON file does not
change it, changing any field does. Export binds consent to this hash, so
the packet exported is provably the packet previewed.

## Tiers, visibility, and contribution export

- `premium_private` packets must be `private`, and can **never** be
  exported as contributions. Premium work stays on the user's machine.
- `free_contribution` packets may be `private` or `shareable`; only
  `free_contribution` + `shareable` packets may be exported.
- Manual export requires all three: eligible tier/visibility, the explicit
  `--consent` flag, and `--preview-hash` exactly matching the installed
  packet. Wrong hash, missing consent, or a premium/private packet is
  refused and writes no file.
- Automatic free-library entry is separate and launch-shaped: the user
  first records explicit free-contribution consent
  (`module consent grant --accept-free-library`), then a workflow must
  produce a verified success receipt, then `module auto-contribute`
  copies the packet into the local library only if tier/visibility,
  schema, canary, tamper, expiry/permission, consent-prior, and success
  gates all pass. Consent granted after the success does not cover that
  earlier success. Revoking consent blocks future entry and removes local
  auto-contributed library entries; copies already taken elsewhere cannot
  be recalled. Paid/premium workflows never auto-contribute, even if a
  consent record exists.
- The exported file is the packet JSON, written atomically with mode
  `0600`. Sharing it further (copying it into someone's library directory)
  is a manual file operation outside Nexus; nothing is uploaded anywhere.

The privacy scan runs on parse — including on install, library read, and
export load — over every string key and value: anything containing `@`
(email-like), known secret/canary-shaped markers (API-key prefixes,
`password=`-style assignments, bearer tokens, private-key headers, canary
markers), or a run of 10+ digits (phone/card-like) is rejected, and the
rejection message does not echo the offending value. Again: structural
guard, not a guarantee. Read the preview; consent binds to the hash of
exactly what you read.

## MODULE-02: prior consent, success receipt, automatic local library entry

Only the person can give this consent: `module consent grant` answers
`MODULE_HUMAN_ONLY` with a command for their own terminal
(`sudo -k nexus approve yes <code>`), and works after they have signed. It
counts from that moment; `--at` can only name a later one. Automatic entry
checks the signature again, and revoking needs none.

Consent is a local hash-bound record at `$NEXUS_HOME/module-consent.json`
(mode `0600`): schema version, scope
`free_contribution_auto_library`, granted/revoked state, timestamps,
consent text version, consent text SHA-256, and record SHA-256. Tampering
with the record invalidates its hash and quarantines auto-contribution.
This is a local consent record, not a legal-validity claim; launch terms
still need legal review.

A success receipt is created only by
`module record-success <id> --outcome success` when the packet's internal
fake-data verification status is `success`. `failure`, `unknown`, and
`stopped_for_user` outcomes never create a success receipt. A submit or
CAPTCHA/OTP-stop packet verifies `unknown`, so claiming success for it is
refused. The receipt is typed and value-free: module id/version, packet
hash, outcome, verification status/outcome, completion timestamp, and
receipt hash. It is stored beside the installed packet as
`success-receipt.json`.

`module auto-contribute <id>` decision order is fail-closed:

1. Tamper/canary/schema load failure -> quarantine record, no library entry.
2. Paid/premium or private packet -> refused, never contributes.
3. Expired/permission-missing/invalid verification -> quarantine.
4. Consent absent, revoked, invalid, or granted after success -> refused
   or quarantined for an invalid record.
5. Success receipt absent/invalid or verification not success -> refused
   or quarantined for an invalid receipt.
6. Library version conflict -> quarantine, existing entry untouched.
7. Otherwise copy packet atomically to
   `$NEXUS_LIBRARY_DIR/<id>--<version>.json` and write a contribution
   receipt under `$NEXUS_LIBRARY_DIR/receipts/`. Repeating the same
   contribution is idempotent (`already_present`).

Quarantine records under `$NEXUS_HOME/quarantine/` contain only typed
reason codes, module id/version when valid, packet hash when available,
and timestamp. They never copy packet content or the offending value.

`library proof <id>` opens the contributed library packet, re-runs schema
and canary scan, and returns: packet hash, recursive field inventory,
typed input references, empty `private_value_fields` and
`free_text_fields`, `canary_scan: pass`, consent record hash, success
receipt hash, contribution receipt hash, and contribution timestamp.
`reports/module02-proof.py` plants fake private values in a local task
context outside Nexus storage and scans the library packet, receipts,
quarantine, and captured CLI output to prove those values do not appear
there, with a negative control proving the scanner can find them in the
local context file.

Honest limits remain: local library only, no public server, signing
authority, provenance/review/revocation service, live execution, payment,
booking, or legal consent-validity claim. A same-UID local attacker who
can rewrite packet, state, consent, and receipts consistently is outside
this slice's threat model.

## Storage, tamper checks, kill switch

Installed modules live under:

```text
$NEXUS_HOME/modules/<id>/<version>/packet.json
$NEXUS_HOME/modules/<id>/<version>/state.json   # {enabled, sha256}
```

- Registry directories are created mode `0700`; `packet.json` and
  `state.json` are written atomically (temp file, fsync, rename) mode
  `0600`. An export target's parent directory belongs to the user and is
  left alone, but the exported file itself is `0600`.
- Every load re-parses, re-scans, and re-validates the packet, checks the
  registry directory matches the packet id/version, and checks
  `state.json`'s hash against the packet's SHA-256. A mismatch is a
  tamper error and the operation refuses — `list` fails closed on a
  tampered or unexpected registry entry rather than skipping it.
- Installing the same id+version with identical content is idempotent;
  the same id+version with different content is a conflict and is refused.
- `enable`/`disable` flip the `enabled` flag in `state.json`.
  `kill-switch` disables every installed module (all versions) and reports
  how many changed. It is a local registry switch: it stops nothing
  external, revokes no account access, and cancels no booking or payment,
  because this slice starts none of those.

## Local library

The library is a flat directory of `*.json` packet files. Listing or
searching re-parses and re-validates every entry and refuses the whole
library if any entry is invalid or not `shareable`; conflicting duplicates
(same id+version, different content) are refused, identical duplicates are
deduplicated. Entries are compact — id, version, category, visibility,
tier, sha256; no path, steps, or permissions — so an AI can search the
library cheaply (`library search <term>` matches id/category substrings)
and install by id with `library install <id>` (highest version wins).
Since `premium_private` packets must be private and library entries must
be shareable, the library in practice holds free contributions only.

This is deliberately not a public registry: no publishing, no signing, no
review, no revocation, no dependency resolution, no update channel. If a
packet file is in your library directory, you (or someone with write
access to your machine) put it there.

## Verification

`verify` is a deterministic simulator over typed fake inputs. It checks
schema and permission coverage, expiry, and budget presence, then walks
the steps in order. Outcomes:

| Situation | `status` | `outcome` |
|---|---|---|
| Invalid packet | `failure` | `invalid` |
| Permission envelope expired | `failure` | `expired` |
| A `stop_for_user` step is reached | `unknown` | `stopped_for_user` |
| A submit step is present | `unknown` | `external_result_unknown` |
| No-submit packet, all checks pass | `success` | `prepared_not_booked` or `completed_local` |

`success` here means "the simulator's checks passed", nothing about the
real world. The bundled `india-timed-ticket` example (free contribution,
shareable, exact IRCTC origin, INR budget cap of 500000 minor units) has a
human-check pause before submit, so it verifies as `unknown` /
`stopped_for_user` — by design. It is an example of the packet shape and permission envelope,
not a booking tool: it holds no account, wallet, or passenger data, and
running it is not implemented in this slice.

## Proof

`reports/module02-proof.py` exercises MODULE-02 consent/success/auto-entry/
privacy-proof/quarantine/revoke/strict-CLI paths end to end.
`reports/module-proof.py` exercises the CLI end to end against a built
binary (`NEXUS_BIN`, else `native/target/release/nexus`, else the debug
build) in temporary `NEXUS_HOME` / `NEXUS_LIBRARY_DIR` directories:
example generation, validate/preview/install/list/inspect, unknown
verification semantics, enable/disable/kill-switch, consent + preview-hash
export gates, premium export refusal, unknown-field and
email/secret/phone canary refusals without echo, library
list/search/install, tamper refusal, file permissions, removal, and
strict-CLI refusals with no side effects. It prints an exact PASS/FAIL
count and exits non-zero on any failure.

## Human-check, pre-declared details, and wallet regulation

This regulation is part of the module contract, not a suggestion:

- **CAPTCHA, OTP, and similar human checks are done by the user.**
  A workflow encodes them only as a typed `stop_for_user` pause/handoff
  (`reason: captcha`, `otp`, or `payment_confirmation`). Nexus must never
  solve, bypass, outsource, or route around a human check.
- **The agent fills only pre-declared details.** Every detail used by a
  workflow must be a typed reference declared in the packet and approved
  in the permission preview before the task starts. The packet carries no
  literal passenger, account, contact, or payment values.
- **The wallet cap is a hard boundary.** Nexus may use only the amount the
  user permitted for that pre-declared task: the packet budget
  (`currency` + `max_minor`), the fare/amount input reference, the exact
  origin, actions, data classes, and expiry together bound the task.
- **Outside the boundary, stop and ask.** If price, route, date,
  passenger details, origin, action, account, or any other material fact
  moves outside the pre-declared permission, the workflow stops for the
  user (`outside_permission`) instead of guessing, widening permission, or
  spending more.
- **Unknown stays unknown.** After a submit/payment step, Nexus must not
  assume success or blindly retry. It reports `unknown` until the result
  is independently observed or reconciled.

The bundled India timed-ticket example encodes this shape: typed
route/date/passenger/class/fare-cap references, `check_wallet_cap`, form
preparation from pre-declared references, a `stop_for_user` CAPTCHA
handoff before submit, and an `unknown` success declaration. It does not
book a ticket or move money in this slice.

## Ambition and proof metrics (not yet proven)

The ambition is the fastest and most secure computer-use experience that
is genuinely usable in India. That is a target, not a claim: this slice
does not prove fastest, most secure, live booking, wallet payment, or
end-to-end computer use.

Future proof must measure, on fixed task sets and real permitted tasks:

- task success / failure / unknown rates, with no fake success;
- wall time from instruction to confirmed result;
- token use per task and per successful task;
- CPU, memory, device cost, provider cost, and Nexus server cost;
- user interventions per task, including CAPTCHA/OTP/payment handoffs;
- recovery from changed pages, network loss, power interruption, process
  restart, and provider/model switching without duplicate effects;
- adversarial gates for permission widening, wallet overspend, secret
  leakage, malicious/tampered modules, and personal-data export.

India constraints are first-class design inputs: Hinglish/Hindi plain
language, UPI/wallet limits, OTP/CAPTCHA completed by the user, low-end
devices, uneven network and power, shared-device caution, and
plain-language permission before any money or account action.

## APISPEC-09: module api-spec binding, library gate fail-closed

A packet may carry an optional `api_spec` binding:
`spec_sha256`, `replay_sha256`, and optionally `signer_pubkey`,
`signature`, `expires_at_unix`. Existing packets without the
field are unchanged (same hash). Structural shape is validated
on parse (64-hex hashes, 64-hex signer, 128-hex signature,
non-zero expiry); the privacy/canary scan exempts only this
closed-schema object, whose long hex strings would otherwise
false-positive the phone/card digit-run scan.

- **Local install** accepts a structurally valid unsigned or
  expired binding (local-dev state, like `--allow-unsigned`).
- **Every library path fail-closes** when a binding is present
  but signer/signature/expiry is missing, expired, malformed, or
  the Ed25519 signature over
  `nexus-apispec-v1\n<spec_sha256>\n<replay_sha256>` does not
  verify: contribution export refuses, auto-contribute
  quarantines with a typed reason (`api_spec_unsigned_or_no_expiry`,
  `api_spec_expired`, `api_spec_signature_invalid`), and library
  list/search/install/proof refuse to serve the entry. There is
  no library opt-out.
- Preview and `library proof` expose the binding evidence
  (hashes, signer pubkey, signed flag, expiry).

Honest limits: the binding proves the named signer vouched for
the two hashes; it does not prove that signer is a trusted
library authority — replay still requires the user's
`--spec-pubkey` pin. No public signing authority, revocation
service, or public library exists yet; release remains
FAIL/NO-GO.
