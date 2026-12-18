#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
pin=$(cat research/BROWSE_COMMIT)
[[ "$pin" == "634445343fa56ea359527c35412cd7aec0c97e50" ]]
(cd native/vendor/browse && sha256sum -c SHA256SUMS)
if [[ -d research/browse/.git ]]; then
  [[ "$(git -C research/browse rev-parse HEAD)" == "$pin" ]]
  for f in src/scripts.rs js/{capture,helpers,naming,injected-script}.js; do
    git -C research/browse show "$pin:rust/crates/browse-page/$f" | cmp - "native/vendor/browse/$f"
  done
  git -C research/browse show "$pin:LICENSE" | cmp - native/vendor/browse/LICENSE
fi
