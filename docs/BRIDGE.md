# Laptop bridge (remote control of your signed-in Nexus)

The sign-in ceremony puts the signed-in session on **your laptop**.
The bridge lets an authorized agent drive that session without the
session ever leaving your machine.

## How it works

```bash
bash scripts/bridge.sh gemini            # loopback only (default)
bash scripts/bridge.sh gemini 100.x.y.z:47631   # your Tailscale IP
bash scripts/bridge.sh gemini 100.x.y.z:47631 100.a.b.c  # + trust agent peer
```

- First run generates a 64-hex-char token at `~/.nexus/bridge-token`
  (0600). It is never printed by the script and never passed on a
  command line.
- The bridge requires `--profile <name>`: it exists only to drive a
  human-signed-in profile. Headed mode is refused.
- Protocol: connect, send `{"auth":"<token>"}` as the first line, then
  ordinary Nexus JSONL commands (`navigate`, `discover`, `fill`,
  `press`, `extract`, …). `{"op":"bridge-close"}` ends the session.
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
  with op, id, ok, milliseconds and target **host only** — never
  prompts, field values, page text, or full URLs.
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
- Not yet verified: a real cross-machine session (needs the laptop
  ceremony + overlay). That is the next proof, not a claim.
