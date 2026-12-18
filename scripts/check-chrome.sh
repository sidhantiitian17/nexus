#!/usr/bin/env bash
# Fail-closed Chrome check: Nexus is a browser runtime, so a checkout
# without Chrome is not "ready" — it only looks ready until the first
# navigate fails with CHROME_NOT_FOUND. Bootstrap runs this last.
# Mirrors native/src/cdp.rs chrome_candidates().
set -euo pipefail

candidates=()
if [ -n "${NEXUS_CHROME_PATH:-}" ]; then
  candidates+=("${NEXUS_CHROME_PATH}")
fi
candidates+=(
  "/opt/google/chrome/chrome"
  "/usr/bin/google-chrome-stable"
  "/usr/bin/google-chrome"
  "/usr/bin/chromium"
  "/usr/bin/chromium-browser"
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
  "/Applications/Chromium.app/Contents/MacOS/Chromium"
)

for c in "${candidates[@]}"; do
  if [ -f "${c}" ] && [ -x "${c}" ]; then
    version="$("${c}" --version 2>/dev/null || echo "version unknown")"
    echo "Chrome found: ${c} (${version})"
    exit 0
  fi
done

echo "Error: no Chrome/Chromium found in an approved location." >&2
echo "Nexus cannot drive a browser without one. Install Google Chrome" >&2
echo "or Chromium, or point NEXUS_CHROME_PATH at an existing binary:" >&2
echo "  Debian/Ubuntu: download google-chrome-stable_current_amd64.deb" >&2
echo "                 from https://dl.google.com/linux/direct/ and" >&2
echo "                 run: sudo apt install ./google-chrome-stable_current_amd64.deb" >&2
echo "  macOS:         install Google Chrome into /Applications" >&2
exit 1
