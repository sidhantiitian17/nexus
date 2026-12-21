#!/usr/bin/env bash
# Start the Nexus laptop bridge for a signed-in profile.
# Usage: bash scripts/bridge.sh <profile> [listen-addr] [trust-peer-ip] [headed]
# Default listen is loopback only. Pass your Tailscale IP:port to let
# your agent reach it over the overlay; never a public address.
# trust-peer-ip is your agent device's Tailscale IP (e.g. the "muse"
# device in `tailscale status`): that one peer may then drive the
# profile with no token transfer — the overlay identity is the auth.
# Optional 4th arg "headed": Chrome opens visibly on THIS machine so
# you can watch the staged test live. Same allowlist/audit/auth —
# headed changes visibility, not authority. Needs a local display
# session (your desktop login). Ctrl-C stops everything.
# Optional env NEXUS_BRIDGE_BUNDLE=<id>: gate every bridge op through
# that approved permission bundle (staged test uses this for its
# budget/host envelope).
# Optional env NEXUS_BRIDGE_FORMAT=terse|compact|full: default reply
# format for bridge clients (a client may override per connection in
# its auth line, "format":"terse"). Default full.
set -euo pipefail
cd "$(dirname "$0")/.."

USAGE="usage: bridge.sh <profile> [listen-addr] [trust-peer-ip] [headed]"
PROFILE="${1:?$USAGE}"
LISTEN="${2:-127.0.0.1:47631}"
TRUST_PEER="${3:-}"
HEADED_ARG="${4:-}"
if [ -n "$HEADED_ARG" ] && [ "$HEADED_ARG" != "headed" ]; then
  echo "unknown 4th argument: $HEADED_ARG (only 'headed' is accepted)" >&2
  echo "$USAGE" >&2
  exit 2
fi
if [ "$#" -gt 4 ]; then
  echo "too many arguments" >&2
  echo "$USAGE" >&2
  exit 2
fi
# Validate the reply-format env before the (slow) cargo build.
case "${NEXUS_BRIDGE_FORMAT:-}" in
  ""|terse|compact|full) ;;
  *) echo "NEXUS_BRIDGE_FORMAT must be terse, compact or full" >&2; exit 2 ;;
esac

TOKEN_FILE="${NEXUS_HOME:-$HOME/.nexus}/bridge-token"

mkdir -p "$(dirname "$TOKEN_FILE")"
chmod 700 "$(dirname "$TOKEN_FILE")" || true
if [ ! -f "$TOKEN_FILE" ]; then
  umask 077
  head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$TOKEN_FILE"
  echo >> "$TOKEN_FILE"
  echo "Generated bridge token at $TOKEN_FILE (0600). Share it only via a secure vault, never chat."
fi
chmod 600 "$TOKEN_FILE"

export PATH="$HOME/.cargo/bin:$PATH"
cargo build --release --locked --manifest-path native/Cargo.toml

EXTRA=()
if [ "$LISTEN" != "127.0.0.1:47631" ]; then
  EXTRA=(--allow-non-loopback)
  echo "WARNING: binding $LISTEN — only do this on a private overlay (Tailscale/WireGuard)."
fi

if [ -n "$TRUST_PEER" ]; then
  if [ "$LISTEN" = "127.0.0.1:47631" ]; then
    echo "trust-peer needs your overlay listen address too, e.g.:" >&2
    echo "  bash scripts/bridge.sh $PROFILE <your-tailscale-ip>:47631 $TRUST_PEER" >&2
    exit 2
  fi
  EXTRA+=(--trust-peer "$TRUST_PEER")
  echo "Trusting overlay peer $TRUST_PEER (no token needed from that device)."
fi

if [ "$HEADED_ARG" = "headed" ]; then
  EXTRA+=(--headed)
  echo "HEADED: a visible Chrome window will open on this machine so you can watch live. Ctrl-C stops everything."
fi

case "${NEXUS_BRIDGE_FORMAT:-}" in
  terse) EXTRA+=(--terse); echo "Default reply format: terse (clients may override in auth line)." ;;
  compact) EXTRA+=(--compact); echo "Default reply format: compact (clients may override in auth line)." ;;
  full) echo "Default reply format: full." ;;
esac

if [ -n "${NEXUS_BRIDGE_BUNDLE:-}" ]; then
  EXTRA+=(--bundle "$NEXUS_BRIDGE_BUNDLE")
  echo "Bundle gate: every op authorized against bundle $NEXUS_BRIDGE_BUNDLE."
else
  echo "REFUSED: bridge requires an approved permission bundle (no opt-out)." >&2
  echo "Set NEXUS_BRIDGE_BUNDLE=<approved-bundle-id> before starting." >&2
  exit 2
fi

echo "Bridge starting for profile '$PROFILE' on $LISTEN. Ctrl-C to stop; access ends immediately."
exec native/target/release/nexus bridge --profile "$PROFILE" \
  --listen "$LISTEN" --token-file "$TOKEN_FILE" "${EXTRA[@]}"
