#!/usr/bin/env bash
# Nexus sign-in ceremony (Linux/macOS).
#
# Google refuses password sign-in in browsers launched with remote
# debugging / automation flags, even headed. So the ceremony launches a
# PLAIN Chrome window (no CDP, no automation) pointed at the Nexus
# profile directory. The human signs in normally; afterwards Nexus
# reuses that profile headlessly:  nexus --jsonl --profile gemini
set -euo pipefail
cd "$(dirname "$0")/.."

PROFILE="${1:-gemini}"
URL="${2:-https://gemini.google.com/app}"
PROFILE_DIR="$HOME/.nexus/profiles/$PROFILE/u"
mkdir -p "$PROFILE_DIR"
chmod 700 "$HOME/.nexus" "$HOME/.nexus/profiles" "$HOME/.nexus/profiles/$PROFILE" "$PROFILE_DIR" 2>/dev/null || true

CHROME="${NEXUS_CHROME_PATH:-}"
if [ -z "$CHROME" ]; then
  for c in google-chrome google-chrome-stable chromium chromium-browser \
           "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"; do
    if command -v "$c" >/dev/null 2>&1 || [ -x "$c" ]; then CHROME="$c"; break; fi
  done
fi
if [ -z "$CHROME" ]; then
  echo "Chrome/Chromium not found. Install Google Chrome, or set NEXUS_CHROME_PATH." >&2
  exit 1
fi

echo "Opening plain Chrome (no automation) with profile '$PROFILE'."
echo "1. Sign in to your Google account in the window that opens."
echo "2. Confirm Gemini loads signed-in."
echo "3. Close the Chrome window completely."
echo "Your password goes only to Google; Nexus is not running during sign-in."
echo

"$CHROME" --user-data-dir="$PROFILE_DIR" --password-store=basic --no-first-run --no-default-browser-check "$URL"

echo
echo "Ceremony complete. Profile saved under ~/.nexus/profiles/$PROFILE (owner-only)."
