#!/usr/bin/env bash
# Build the one-command install payload (agent43 integration):
#   bash scripts/package-install.sh --binary PATH --version V --out nexus-V.tar.gz
# Payload = bin/nexus + share/nexus/{nexus_uninstall.py,uninstall.sh}
# so install.sh can write the agent18 uninstall manifest and the
# installed prefix is self-uninstalling. Manifest/checksum and
# secret-filename gates live in make-payload.sh (agent17).
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
BINARY="" VERSION="" OUT=""
die() { printf 'package-install: ERROR: %s\n' "$*" >&2; exit 1; }
while [[ $# -gt 0 ]]; do
  case "$1" in
    --binary)  [[ $# -ge 2 ]] || die "--binary needs a value"; BINARY="$2"; shift 2 ;;
    --version) [[ $# -ge 2 ]] || die "--version needs a value"; VERSION="$2"; shift 2 ;;
    --out)     [[ $# -ge 2 ]] || die "--out needs a value"; OUT="$2"; shift 2 ;;
    -h|--help) printf 'Usage: package-install.sh --binary PATH --version V --out FILE.tar.gz\n'; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done
[[ -n "$BINARY" && -n "$VERSION" && -n "$OUT" ]] || die "--binary, --version and --out are required"
[[ -x "$BINARY" ]] || die "binary not executable: $BINARY"
STAGE="$(mktemp -d)"; trap 'rm -rf "$STAGE"' EXIT
mkdir -p "$STAGE/bin" "$STAGE/share/nexus"
cp "$BINARY" "$STAGE/bin/nexus"; chmod +x "$STAGE/bin/nexus"
cp "$HERE/nexus_uninstall.py" "$STAGE/share/nexus/nexus_uninstall.py"
cp "$HERE/uninstall.sh" "$STAGE/share/nexus/uninstall.sh"
chmod +x "$STAGE/share/nexus/nexus_uninstall.py" "$STAGE/share/nexus/uninstall.sh"
bash "$HERE/make-payload.sh" --src "$STAGE" --version "$VERSION" --out "$OUT"
