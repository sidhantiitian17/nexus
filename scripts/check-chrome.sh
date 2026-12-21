#!/usr/bin/env bash
# Fail-closed Chrome check: Nexus is a browser runtime, so a checkout
# without Chrome is not "ready" — it only looks ready until the first
# navigate fails with CHROME_NOT_FOUND. Bootstrap runs this last.
# Mirrors native/src/cdp.rs chrome_candidates().
set -euo pipefail

candidates=()
if [ -n "${NEXUS_CHROME_PATH:-}" ]; then
  # Explicit override means exactly this binary: silently falling back to
  # a different Chrome would make the check lie about what Nexus will run.
  candidates+=("${NEXUS_CHROME_PATH}")
else
  candidates+=(
    "/opt/google/chrome/chrome"
    "/usr/bin/google-chrome-stable"
    "/usr/bin/google-chrome"
    "/usr/bin/chromium"
    "/usr/bin/chromium-browser"
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
    "/Applications/Chromium.app/Contents/MacOS/Chromium"
  )
fi

for c in "${candidates[@]}"; do
  if [ -f "${c}" ] && [ -x "${c}" ]; then
    # Fail-closed: a binary that cannot even report its version is not a
    # working Chrome (broken install, missing libs). Never exit 0 on it.
    if version="$("${c}" --version 2>/dev/null)" && [ -n "${version}" ]; then
      # Exit 0 is not enough: the output must carry a numeric
      # four-part version, and when the caller pinned one (the gate
      # image sets NEXUS_EXPECTED_CHROME_VERSION), it must match
      # exactly — a prefix match (…1120 vs pinned …112) is a
      # different browser than the one the gate claims to test.
      if [[ "${version}" =~ ([0-9]+\.[0-9]+\.[0-9]+\.[0-9]+) ]]; then
        found="${BASH_REMATCH[1]}"
        if [ -z "${NEXUS_EXPECTED_CHROME_VERSION:-}" ] \
           || [ "${found}" = "${NEXUS_EXPECTED_CHROME_VERSION}" ]; then
          echo "Chrome found: ${c} (${version})"
          exit 0
        fi
        echo "Warning: ${c} reports Chrome ${found}, expected pinned ${NEXUS_EXPECTED_CHROME_VERSION}; not usable." >&2
      else
        echo "Warning: ${c} --version gave no numeric version (${version}); not usable." >&2
      fi
    else
      echo "Warning: ${c} exists but --version failed; not usable." >&2
    fi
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
