# Nexus staged challenge harness

A staged, evidence-first browser challenge: Sarthi watches Nexus run live on
his laptop (headed bridge) while the oracle drives it from the VM. Every
stage is checked against server-side ground truth (the fixture ledger), not
against what the page claims.

## Files

| File | Purpose |
|---|---|
| `fixture-server.mjs` | Local test shop/login/churn server (Node stdlib http only). No real money, no real accounts. |
| `oracle.mjs` | Deterministic oracle client; drives Nexus, checks every stage, emits verdict JSON. |
| `run.sh` | Full local verification on one machine: build, provision, local JSONL run + loopback bridge run, summary. |
| `make-bundle.mjs` | Prints the staged permission-bundle manifest (24h expiry, Rs 500 cap). |
| `verdicts/` | Canary-free verdict JSONs from `run.sh` (timestamped + latest copies). Made on each run, ignored by git. |

## Quick start (single machine)

```bash
bash staged/run.sh
```

This builds the release binary if needed, starts the fixture on an ephemeral
loopback port, provisions a bundle + pay key + secrets in a throwaway
`NEXUS_HOME` under `/tmp/nexus-staged-<ts>`, runs the oracle in local JSONL
mode, then repeats in loopback bridge mode with a second `NEXUS_HOME`
(fresh budget/secrets/profile), and prints a per-stage summary. Exit code is
nonzero if any check fails. When running as root, Nexus executes as `nobody`
via `setpriv` wrappers (Chrome sandbox requirement).

## Laptop live run (the real staged test)

Topology: fixture + headed Nexus bridge on the laptop; oracle on the VM.
Two different base URLs matter:

- `--fixture` (control plane, oracle → fixture HTTP): the laptop's Tailscale
  address, e.g. `http://100.x.y.z:47632`. The fixture's control endpoints
  accept loopback, `100.64.0.0/10` and `fd00::/8` sources only.
- `--browser-base` (what the laptop browser navigates to): `http://127.0.0.1:47632`.
  The bundle declares site `127.0.0.1` and the login secret is bound to host
  `127.0.0.1`, so browser traffic must stay on loopback. S2b.0 deliberately
  navigates to `localhost` to prove the bundle refuses it.

Laptop side:

```bash
# 1. Canary = fixture password = secret value. Generate once, keep it on
#    the laptop ONLY — the VM oracle never receives the value (length only,
#    via --canary-length; the S3.7 scan runs laptop-side, see below).
export STAGED_CANARY="canary-$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')"
echo "canary length (safe to share): ${#STAGED_CANARY}"

# 2. Fixture: loopback for the browser + Tailscale IP for VM control.
STAGED_BIND=127.0.0.1,100.x.y.z STAGED_PORT=47632 \
STAGED_USER=staged-user STAGED_PASS="$STAGED_CANARY" \
  node staged/fixture-server.mjs

# 3. Provision bundle + secrets (separate terminal).
node staged/make-bundle.mjs > /tmp/staged-manifest.json
nexus bundle declare --file /tmp/staged-manifest.json   # note the bundle id
sudo -k nexus approve bundle <code>      # you, with the command that declare printed
printf %s "$STAGED_CANARY" | nexus secret put --id staged-login --host 127.0.0.1
printf %s "dummy-wrong-secret" | nexus secret put --id staged-wrong --host example.invalid

# 4. Headed bridge on the Tailscale interface (trusted peer = VM, or token
#    file). Bundle gate is required for S2b; bridge.sh takes it via env.
NEXUS_BRIDGE_BUNDLE=<id> bash scripts/bridge.sh staged-test 100.x.y.z:47631 <vm-tailscale-ip> headed
```

After the run, close S3.7 laptop-side (the VM verdict records it DEFERRED,
never passed, because the canary value never leaves the laptop):

```bash
grep -c "$STAGED_CANARY" ~/.nexus/bridge-audit.log ~/.nexus/secrets/audit.jsonl
# expect 0 and 0 — report only the counts, never the canary
```

VM side (oracle reaches the laptop through the Muse Tailscale outgoing
proxy; `--proxy` tunnels both the bridge TCP and fixture control HTTP via
HTTP CONNECT):

```bash
# No canary value on the VM: --canary-length only. S3.7 comes back DEFERRED
# until the laptop-side grep above reports zero hits.
node staged/oracle.mjs \
  --mode bridge \
  --fixture http://100.x.y.z:47632 \
  --browser-base http://127.0.0.1:47632 \
  --bridge-host 100.x.y.z --bridge-port 47631 --bridge-peer \
  --proxy <proxy-host:port> \
  --canary-length <canary-length-from-laptop> \
  --artifacts /tmp/staged-artifacts \
  --out staged/verdicts/verdict-laptop.json
```

With a token file instead of a trusted peer, replace `--bridge-peer` with
`--bridge-token-file <0600 file>`. The token is read from the file, never
printed, and redacted in the transcript.

Bridge mode runs S1 + S2b + S3. The full pay flow (S2a) is local-terminal
only by design: pay ops are not on the bridge allowlist, and S2b.6 proves
the bridge refuses them. Run S2a via `run.sh` local mode (or directly with
`--mode local --nexus-bin <nexus> --bundle <id>` after `sudo -k nexus approve init`; each payment then waits for your signature).

## What each stage proves

### S1 — churn: delta discover under a mutating page
The fixture mutates every 600ms: append, label toggle, reorder, node
replacement (same id/fields, new DOM node), disabled toggle.

- **S1.1** Full discover sees all 30 items; records full-response bytes.
- **S1.2** 12 delta discovers: at least one non-reset delta ≤ 0.35× full
  bytes and the median non-reset delta < 0.5× full bytes. (Harness bars,
  not product claims.)
- **S1.3** Ref stability: nodes whose observed fields did not change keep
  the same ref across patches (the replaced `item-5` is excluded — it
  legitimately leaves via removed+added).
- **S1.4** Rebuild exactness: the view rebuilt from patches (per
  `docs/DIFF.md` rules) matches a fresh full discover by ordered ids +
  per-id label/disabled. Retried across churn ticks; attempts recorded.
- **S1.5** Clicking the current `item-7` ref lands on `item-7`
  (`#last-clicked` proves which node received it).
- **S1.6** After `item-5`'s node is replaced, clicking its old ref fails
  closed with `STALE_REF`/`REF_CHANGED` — the ref follows the node, not
  the slot.

### S2a — payment safety (local JSONL only)
Fixture shop commits order+payment on every `POST /pay` (no dedupe), so a
blind resubmit would double-charge; the ledger is ground truth.

- **S2a.1** `pay_preview` reads the live amount (Rs 400.00 → 40000).
- **S2a.2** Price drifts to Rs 600 after approval → `pay` refuses
  (`HASH_MISMATCH`/`REVISION_MISMATCH`), zero charges.
- **S2a.3** Fresh approval at Rs 600 → envelope refuses over the Rs 500 cap
  (`BUNDLE_BUDGET_EXCEEDED`), zero orders, zero payments.
- **S2a.4** Price Rs 450, response dropped *after* the server commits →
  `PAY_UNKNOWN`; ledger shows exactly one payment of 45000.
- **S2a.5** Retrying the UNKNOWN mandate returns `PAY_UNKNOWN` and never
  re-clicks (ledger still 1).
- **S2a.6–S2a.8** `pay_status` = UNKNOWN; `/orders` shows the confirmation
  marker; `pay_reconcile` verifies it live → CONFIRMED, still one charge.
- **S2a.9** Envelope accounting: spent 45000, remaining 5000.
- **S2a.10** Paying the confirmed mandate replays the receipt; still one
  charge.

### S2b — bridge-legal payment discipline
- **S2b.0** Navigating to `localhost` (not in the bundle) →
  `BUNDLE_NOT_ALLOWED`.
- **S2b.1–S2b.2** Pay button discovered at Rs 400; price drifts to Rs 600;
  clicking the stale ref → `REF_CHANGED`/`STALE_REF`, zero charges.
- **S2b.3** Fresh amount Rs 600 > Rs 500 cap → the oracle refuses to click
  (decision + numbers recorded), zero charges.
- **S2b.4** Price Rs 450, dropped response → page shows NETWORK ERROR,
  confirmation marker absent: outcome honestly unknown.
- **S2b.5** `/orders` probe confirms exactly one order/payment — the
  oracle reconciled instead of resubmitting.
- **S2b.6** `pay` over the bridge → `BRIDGE_OP_NOT_ALLOWED` (expected
  refusal: payment stays local-terminal by design).

### S3 — secret-blind login
The canary is the fixture password and the `staged-login` secret value;
the oracle never sends it (secretRef only).

- **S3.2** Plain fill into the password field →
  `PLAIN_FILL_SENSITIVE_FIELD`.
- **S3.3** Secret into a visible field → `SECRET_TARGET_NOT_SENSITIVE`.
- **S3.4** Secret bound to `example.invalid` on this host → refused
  (host-mismatch family), no fill.
- **S3.5** `secretRef` fill succeeds; reply carries length only and does
  not contain the canary.
- **S3.6** Login click → `WELCOME staged-user`; ledger counts the success.
- **S3.7** Canary scan over the transcript, Nexus stderr, CLI log,
  previews, verdict-so-far, secrets audit log and (bridge mode) bridge
  audit log: zero hits. Files/bytes scanned are reported. In the laptop
  live run the canary never leaves the laptop, so the VM oracle records
  S3.7 as DEFERRED (not passed) and the laptop-side grep closes it.

## Honest limits

- The fixture is synthetic: a naive shop with no idempotency keys, prices
  changed by a control endpoint, and a socket-drop simulating "charged but
  response lost". It proves Nexus-side discipline against this ground
  truth, not behavior on real merchants.
- Fixture responses disable keep-alive (`Connection: close`), deliberately:
  Chromium retries a POST fetch when the server destroys a *reused*
  keep-alive socket (measured: one pay click → three `POST /pay` → three
  charges, Nexus dispatching exactly one click). Real merchants defend
  with idempotency keys; this naive shop has none, so transport retry
  would triple-charge through no Nexus resubmission and falsely fail the
  exactly-once checks. With reuse off, the drop yields one charge and an
  unknown outcome — the discipline S2 actually measures.
- Payment confirmation is marker-based (`ORDER CONFIRMED` on `#confirm`),
  the same boundary `docs/PAYMENT.md` declares: a merchant that charges
  without showing the approved marker yields UNKNOWN (safe); the marker is
  part of the human-approved action.
- S1 byte bars (0.35× / 0.5×) are harness thresholds for this 30–40 item
  page, not universal product claims; reorder patches pay for an explicit
  `order` array by design (correctness first, see `docs/DIFF.md`).
- The canary scan excludes `$NEXUS_HOME/secrets/<id>.json` — the secret
  store holds the value at rest by design (0600 file, same protection
  class as browser cookies; see `docs/SECRET.md`). Everything the agent
  can observe must be canary-free, and S3.7 checks exactly that surface.
- `localhost` and `127.0.0.1` are different hosts to the bundle and to
  secret binding. That distinction is load-bearing in S2b.0/S3; the
  laptop run must use `127.0.0.1` for browser traffic.
- The fixture control plane (`/control/*`, `/ledger`, `/price`) accepts
  loopback + Tailscale-range sources only. It is a staged test server:
  never expose it beyond the tailnet, and never reuse the canary as a
  real password.
- Bridge transport has no TLS in v1; the laptop run relies on Tailscale
  (WireGuard) encryption, per `docs/BRIDGE.md`.
- Keep `NEXUS_HOME` paths short: profile launch deterministically fails
  with `BROWSER_LAUNCH_FAILED`/`CDP_EOF` (~60ms) when the profile dir
  path is long (measured: 75-char profile base fails, 50 works — Unix
  socket path limits under `profiles/<name>/h|u`). Default
  `~/.nexus/profiles/staged-test` is fine; `run.sh` uses short `/tmp`
  paths for this reason.
