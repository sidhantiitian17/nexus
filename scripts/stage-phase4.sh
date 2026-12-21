#!/usr/bin/env bash
# Create a local review candidate. Only scripts/native-deploy.sh owns installation.
set -euo pipefail
cd "$(dirname "$0")/.."
umask 077
bash scripts/build-abc.sh --check
root="$PWD/.nexus/runtime"
candidate=$(mktemp -d "$root/release/phase4.XXXXXXXX")
for file in nexus nexus-supervisor; do
  install -m 0555 "$root/target/release/$file" "$candidate/$file"
done
python3 - "$candidate/nexus" <<'PY'
import sys,json,hashlib
with open(sys.argv[1],'rb') as f: digest=hashlib.file_digest(f,'sha256').hexdigest()
for file in ['bench/phase4/eager.json','bench/phase4/final.json']:
    data=json.load(open(file))
    if data.get('current',data)['sha256']!=digest:raise SystemExit('Measured release digest mismatch')
PY
cp --parents -r native/deploy native/notices native/vendor/browse/LICENSE THIRD_PARTY_NOTICES.md ACKNOWLEDGMENTS.md UPSTREAM.md "$candidate/"
(
  cd "$candidate"
  find . -type f ! -name SHA256SUMS -print0 | sort -z | xargs -0 sha256sum >SHA256SUMS
  sha256sum --quiet -c SHA256SUMS
)
printf '%s\n' "$candidate"
