# Laptop bridge (remote control of your signed-in Nexus)

The sign-in ceremony puts the signed-in session on **your laptop**.
The bridge lets an authorized agent drive that session without the
session ever leaving your machine.

## How it works

```bash
bash scripts/bridge.sh gemini            # loopback only (default)
bash scripts/bridge.sh gemini 100.x.y.z:47631   # your Tailscale IP
bash scripts/bridge.sh gemini 100.x.y.z:47631 100.a.b.c  # + trust agent peer
bash scripts/bridge.sh gemini 100.x.y.z:47631 100.a.b.c headed  # + watch live
# loopback + headed (watch on this machine only):
bash scripts/bridge.sh gemini 127.0.0.1:47631 "" headed
```

- First run generates a 64-hex-char token at `~/.nexus/bridge-token`
  (0600). It is never printed by the script and never passed on a
  command line.
- The bridge requires `--profile <name>`: it exists only to drive a
  human-signed-in profile.
- Headed bridge (watch live): add the 4th script argument `headed`
  (or `--headed` on the binary directly) and Chrome opens **visibly
  on this machine** so you, the profile owner, can watch a staged
  test happen in real time. Headed changes visibility, not
  authority: the same op allowlist, token/trusted-peer auth and
  audit log apply, and the remote peer gains nothing extra. It
  requires a local display session (your desktop login); run as
  root it is still refused (privdrop: profile/headed never run as
  root). Ctrl-C stops everything, same as headless.
- Protocol: connect, send `{"auth":"<token>"}` as the first line, then
  ordinary Nexus JSONL commands (`navigate`, `discover`, `fill`,
  `press`, `extract`, …). `{"op":"bridge-close"}` ends the session.
- Reply format negotiation (TERSE-BRIDGE-01): the auth line may carry
  `"format":"terse"|"compact"|"full"`; the auth ack confirms the
  negotiated format (`{"ok":true,"op":"bridge-auth","format":"terse"}`).
  No `format` means the server default — `--terse`/`--compact` on the
  bridge command line (or `NEXUS_BRIDGE_FORMAT` for `scripts/bridge.sh`),
  else full, so old clients are unchanged. An unknown format is
  refused with `BRIDGE_FORMAT_UNSUPPORTED` and executes nothing (auth
  is checked first, so format validity is not leaked pre-auth).
  Command replies — including bridge-generated malformed /
  op-not-allowed errors — use the negotiated format; control frames
  (auth ack, bridge-close) always stay full. Measured on a
  15-element form fixture over the real bridge (ping+navigate+discover
  reply bytes): full 2602B, compact 1304B, terse 596B
  (`reports/terse-bridge-proof.py`, 12/12).
- Trusted peer (recommended on Tailscale): pass your agent device's
  Tailscale IP as the third argument (`--trust-peer <ip>`). That one
  peer then authenticates with `{"auth":"peer"}` and **no token ever
  has to be transferred** — on the overlay, the peer address is an
  identity (WireGuard keys + tailnet ACL), not a claim. Only private
  overlay addresses can be trusted (RFC1918 / 100.64.0.0/10 / ULA);
  public and loopback addresses are refused, and trust requires the
  explicit non-loopback bind. Everyone else still needs the token.
- Op allowlist only: `program`, `workflow`, `compile`, `api`,
  `replay`, `exit` and friends are refused remotely.
- Every command is audit-logged to `~/.nexus/bridge-audit.log` (0600)
  with op, `id_hash` (raw client id kabhi nahi), ok, milliseconds
  and target **host only** — never prompts, field values, page
  text, or full URLs. Auth failures, malformed lines, replays and
  rate-limit refusals bhi audited hain; audit write fail ho toh
  connection band ho jaati hai (fail-closed).
- Hardening (agent32, adversarial 64/64): non-loopback bind sirf
  private overlay address par (public/wildcard/link-local flag ke
  saath bhi refuse); oversize line par connection band, resync
  parse kabhi nahi; per-peer auth-fail budget 5 + 60s lockout
  (`BRIDGE_RATE_LIMITED`); per-connection command-id dedup
  (`BRIDGE_REPLAY`); auth line 10s / line completion 30s deadline
  (slow-loris/trickle band); token/audit symlink refuse, audit
  file 0600 par tightened.
- One client at a time. Ctrl-C stops it; access ends immediately.

## Security notes (read these)

- **No TLS in v1.** Bind loopback, or a private overlay address
  (Tailscale/WireGuard, which encrypts transport). The bridge refuses
  non-loopback binds unless you pass `--allow-non-loopback`, which the
  script does only when you give it an explicit address. Never bind a
  public interface / port-forward it to the internet.
- The token is a password to your signed-in browser. Share it only
  through a secure channel (e.g. a vault entry), never in chat, email,
  or a commit. Rotate by deleting `~/.nexus/bridge-token` and
  restarting. With `--trust-peer` you never share it at all; revoke
  that peer by restarting the bridge without it, or removing the
  device from your tailnet.
- Revoke anytime: Ctrl-C the bridge, sign out of the profile, or
  delete `~/.nexus/profiles/<name>`.

## Verified

- Unit + socket integration tests (2026-12-18): wrong token executes
  nothing; right token runs allowlisted ops; `program` is refused;
  audit records redact values and URL paths; non-loopback bind is
  refused without the explicit flag.
- Trusted-peer tests (2026-12-18): trusted peer authenticates with no
  token; `{"auth":"peer"}` from an untrusted peer executes nothing;
  public/loopback trust addresses are refused.
- Headed bridge (2026-12-19, VM under Xvfb, bridge as non-root):
  `staged/headed-proof.sh` — 23/23 checks pass. Headed run: auth +
  navigate (200) + discover (2 elements) over the bridge, and the
  Chrome main process cmdline shows `--start-maximized` with no
  `--headless` flag. Headless control (same bridge, no `--headed`):
  cmdline shows `--headless=new`, proving the flag really switches
  launch mode. Parse tests pin the gates: bridge+profile+headed
  parses, bridge+headed without profile is refused, worker+headed
  is refused.
- Not yet verified: a real cross-machine session (needs the laptop
  ceremony + overlay), and headed bridge on a real laptop display
  (Xvfb stands in for it here). Those are the next proofs, not
  claims.
