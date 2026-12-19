#!/usr/bin/env bash
# Start the Nexus laptop bridge for a signed-in profile.
# Usage: bash scripts/bridge.sh <profile> [listen-addr] [trust-peer-ip]
# Default listen is loopback only. Pass your Tailscale IP:port to let
# your agent reach it over the overlay; never a public address.
# trust-peer-ip is your agent device's Tailscale IP (e.g. the "muse"
# device in `tailscale status`): that one peer may then drive the
# profile with no token transfer — the overlay identity is the auth.
set -euo pipefail
cd "$(dirname "$0")/.."

PROFILE="${1:?usage: bridge.sh <profile> [listen-addr] [trust-peer-ip]}"
LISTEN="${2:-127.0.0.1:47631}"
TRUST_PEER="${3:-}"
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

echo "Bridge starting for profile '$PROFILE' on $LISTEN. Ctrl-C to stop; access ends immediately."
exec native/target/release/nexus bridge --profile "$PROFILE" \
  --listen "$LISTEN" --token-file "$TOKEN_FILE" "${EXTRA[@]}"
