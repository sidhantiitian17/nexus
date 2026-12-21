#!/usr/bin/env bash
# Build a verifiable Nexus install payload from a staged tree.
#   make-payload.sh --src DIR --version V --out nexus-V.tar.gz
# src must contain executable bin/nexus. Writes VERSION + MANIFEST.sha256
# into the payload and refuses symlinks / secret-looking filenames
# (same gate family as scripts/package-slim.sh).
set -euo pipefail

SRC="" VERSION="" OUT=""
die() { printf 'make-payload: ERROR: %s\n' "$*" >&2; exit 1; }
while [[ $# -gt 0 ]]; do
  case "$1" in
    --src)     SRC="$2"; shift 2 ;;
    --version) VERSION="$2"; shift 2 ;;
    --out)     OUT="$2"; shift 2 ;;
    *) die "unknown argument: $1" ;;
  esac
done
[[ -n "$SRC" && -n "$VERSION" && -n "$OUT" ]] || die "--src, --version and --out are required"
[[ -d "$SRC" ]] || die "src not a directory: $SRC"
[[ "$VERSION" =~ ^[A-Za-z0-9][A-Za-z0-9._-]*$ && "$VERSION" != *".."* ]] || die "invalid version: $VERSION"
[[ -x "$SRC/bin/nexus" ]] || die "src missing executable bin/nexus"
if find "$SRC" -type l -print -quit | grep -q .; then die "src contains symlinks; refusing"; fi
if find "$SRC" -type f | grep -qiE '(^|/)(\.env($|\.)|credentials$|.*\.pem$|.*\.key$|id_rsa)'; then
  die "secret-looking filename in src; refusing to package"
fi

STAGE="$(mktemp -d)"; trap 'rm -rf "$STAGE"' EXIT
cp -a "$SRC"/. "$STAGE"/
printf '%s\n' "$VERSION" > "$STAGE/VERSION"
rm -f "$STAGE/MANIFEST.sha256"
( cd "$STAGE" && find . -type f ! -name 'MANIFEST.sha256' -printf '%P\n' | LC_ALL=C sort | while IFS= read -r f; do
    printf '%s  %s\n' "$(sha256sum "$f" | awk '{print $1}')" "$f"
  done ) > "$STAGE.manifest.tmp"
mv "$STAGE.manifest.tmp" "$STAGE/MANIFEST.sha256"

mkdir -p "$(dirname "$OUT")"
# Deterministic tar: sorted names, zero owners, fixed mtime.
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime='2026-01-01 00:00:00' \
    -czf "$OUT" -C "$STAGE" .
printf 'payload: %s\n' "$OUT"
sha256sum "$OUT"
printf 'files in manifest: %s\n' "$(wc -l < "$STAGE/MANIFEST.sha256")"
