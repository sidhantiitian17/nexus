#!/usr/bin/env bash
# Nexus one-command installer (agent17, integrated by agent43:
# writes the agent18 uninstall manifest after a successful smoke
# so the prefix is self-uninstalling via share/nexus/uninstall.sh).
#
#   bash install.sh --payload nexus-<version>.tar.gz [--prefix DIR]
#   bash install.sh --rollback [--prefix DIR]
#
# Design invariants:
#   * No sudo, ever. Default prefix is ~/.local; system prefixes are
#     refused unless --allow-system is given explicitly.
#   * Payload integrity: every file must be listed in MANIFEST.sha256
#     and match its SHA-256 before anything becomes visible.
#   * Atomic activation: payload is staged on the same filesystem,
#     renamed into lib/nexus/versions/<version>/, and only then is the
#     lib/nexus/current symlink swapped with rename(2) (mv -T).
#   * Rollback: the previous version is recorded; a failed smoke test
#     auto-rolls-back, and --rollback toggles back manually.
#   * PATH is never edited silently; the exact export line is printed.
set -euo pipefail

PREFIX="${NEXUS_PREFIX:-$HOME/.local}"
PAYLOAD=""
VERSION=""
ROLLBACK=0
DRY_RUN=0
ALLOW_SYSTEM=0
ALLOW_ROOT=0
SMOKE_ARG="--version"

usage() {
  cat <<'EOF'
Usage:
  install.sh --payload <dir|file.tar.gz> [--prefix DIR] [--version V]
             [--smoke-arg ARG] [--dry-run] [--allow-system]
  install.sh --rollback [--prefix DIR]

Defaults: --prefix ~/.local (no sudo), smoke test: nexus --version.
Layout:   <prefix>/lib/nexus/versions/<v>/, <prefix>/lib/nexus/current
          -> versions/<v>, <prefix>/bin/nexus -> ../lib/nexus/current/bin/nexus
EOF
}

die() { printf 'install: ERROR: %s\n' "$*" >&2; exit 1; }
die2() { printf 'install: ERROR: %s\n' "$*" >&2; usage >&2; exit 2; }
say() { printf '%s\n' "$*"; }

while [[ $# -gt 0 ]]; do
  case "$1" in
    --prefix)     [[ $# -ge 2 ]] || die2 "--prefix needs a value"; PREFIX="$2"; shift 2 ;;
    --payload)    [[ $# -ge 2 ]] || die2 "--payload needs a value"; PAYLOAD="$2"; shift 2 ;;
    --version)    [[ $# -ge 2 ]] || die2 "--version needs a value"; VERSION="$2"; shift 2 ;;
    --smoke-arg)  [[ $# -ge 2 ]] || die2 "--smoke-arg needs a value"; SMOKE_ARG="$2"; shift 2 ;;
    --rollback)   ROLLBACK=1; shift ;;
    --dry-run)    DRY_RUN=1; shift ;;
    --allow-system) ALLOW_SYSTEM=1; shift ;;
    --allow-root) ALLOW_ROOT=1; shift ;;
    -h|--help)    usage; exit 0 ;;
    *)            die2 "unknown argument: $1" ;;
  esac
done

# --- prefix safety -----------------------------------------------------------
[[ "$PREFIX" == /* ]] || die "prefix must be an absolute path: $PREFIX"
# Canonicalise without requiring the dir to exist yet.
PREFIX="$(printf '%s' "$PREFIX" | sed -e 's:/*$::')"
[[ -n "$PREFIX" && "$PREFIX" != "/" ]] || die "refusing prefix: /"
if [[ $ALLOW_SYSTEM -eq 0 ]]; then
  case "$PREFIX" in
    /usr|/usr/*|/opt|/opt/*|/etc|/etc/*|/bin|/bin/*|/sbin|/sbin/*|/var|/var/*)
      die "refusing system prefix $PREFIX without --allow-system (no-sudo install: use ~/.local)" ;;
  esac
fi
if [[ "$(id -u)" -eq 0 && $ALLOW_ROOT -eq 0 && $ALLOW_SYSTEM -eq 0 ]]; then
  die "refusing to run as root without --allow-root (installer never needs sudo; run as your normal user)"
fi

LIB="$PREFIX/lib/nexus"
BIN_LINK="$PREFIX/bin/nexus"

valid_version() {
  [[ "$1" =~ ^[A-Za-z0-9][A-Za-z0-9._-]*$ ]] && [[ "$1" != *".."* ]]
}

current_version() {
  if [[ -L "$LIB/current" ]]; then
    local t; t="$(readlink "$LIB/current")"
    printf '%s' "${t##*/}"
  fi
}

# Atomic symlink swap: build tmp symlink, rename(2) over the target.
swap_link() { # swap_link <link-path> <target>
  local link="$1" target="$2" tmp
  tmp="$(dirname "$link")/.swap.$$.${RANDOM}"
  ln -s "$target" "$tmp"
  mv -Tf "$tmp" "$link"
}

verify_manifest() { # verify_manifest <dir>
  local dir="$1" manifest="$1/MANIFEST.sha256"
  [[ -f "$manifest" ]] || die "payload has no MANIFEST.sha256"
  local hash path actual count=0
  while read -r hash path; do
    [[ -n "${hash:-}" ]] || continue
    [[ "$hash" =~ ^[0-9a-f]{64}$ ]] || die "manifest: bad sha256 for entry: $path"
    case "$path" in
      /*|*../*|../*|*/..|..) die "manifest: unsafe path: $path" ;;
    esac
    [[ -f "$dir/$path" && ! -L "$dir/$path" ]] || die "manifest: missing or symlinked file: $path"
    actual="$(sha256sum "$dir/$path" | awk '{print $1}')"
    [[ "$actual" == "$hash" ]] || die "checksum mismatch: $path (manifest $hash, actual $actual)"
    count=$((count+1))
  done < "$manifest"
  [[ $count -gt 0 ]] || die "manifest is empty"
  # No unlisted extras: every regular file except the manifest itself
  # must be covered, so nothing rides along unverified.
  local f rel
  while IFS= read -r -d '' f; do
    rel="${f#"$dir"/}"
    [[ "$rel" == "MANIFEST.sha256" ]] && continue
    awk -v p="$rel" '$2 == p { found=1 } END { exit !found }' "$manifest" \
      || die "unlisted file in payload (not in MANIFEST.sha256): $rel"
  done < <(find "$dir" -type f -print0)
  if find "$dir" -type l -print -quit | grep -q .; then
    die "payload contains symlinks; refusing"
  fi
  [[ -x "$dir/bin/nexus" ]] || die "payload missing executable bin/nexus"
  say "manifest OK: $count files verified (sha256)"
}

smoke() { # smoke -> 0 ok
  local out
  out="$(timeout 10 "$BIN_LINK" "$SMOKE_ARG" 2>&1)" || return 1
  [[ -n "$out" ]] || return 1
  say "smoke OK: nexus $SMOKE_ARG -> $out"
}

path_guidance() {
  case ":$PATH:" in
    *":$PREFIX/bin:"*) say "PATH OK: $PREFIX/bin already on PATH" ;;
    *)
      say ""
      say "PATH guidance: $PREFIX/bin is not on your PATH. Add it (installer does not edit your shell rc):"
      case "${SHELL:-}" in
        */fish) say "  fish_add_path $PREFIX/bin" ;;
        */zsh)  say "  echo 'export PATH=\"$PREFIX/bin:\$PATH\"' >> ~/.zshrc && exec zsh" ;;
        *)      say "  echo 'export PATH=\"$PREFIX/bin:\$PATH\"' >> ~/.bashrc && exec bash" ;;
      esac
      say "  or for this shell only: export PATH=\"$PREFIX/bin:\$PATH\""
      ;;
  esac
}


# --- uninstall manifest (agent18 pairing, agent43) ---------------------------
# Payloads built by package-install.sh ship share/nexus/
# {nexus_uninstall.py,uninstall.sh}. After activation we copy them
# to $PREFIX/share/nexus/ and generate install-manifest.json
# listing every owned file/dir (all installed versions), so
# uninstall deletes exactly those and nothing foreign.
preflight_uninstall_slot() { # preflight_uninstall_slot <stage-dir>
  local stage="$1" f dest
  [[ -f "$stage/share/nexus/nexus_uninstall.py" ]] || return 0
  for d in "$PREFIX/share" "$PREFIX/share/nexus"; do
    if [[ -L "$d" ]]; then die "$d is a symlink; refusing to write uninstaller through it"; fi
  done
  for f in nexus_uninstall.py uninstall.sh; do
    dest="$PREFIX/share/nexus/$f"
    [[ -f "$stage/share/nexus/$f" ]] || continue
    if [[ -L "$dest" ]]; then die "$dest is a symlink; refusing"; fi
    if [[ -e "$dest" && ! -f "$PREFIX/share/nexus/install-manifest.json" ]]; then
      if [[ "$(sha256sum "$dest" | awk '{print $1}')" != "$(sha256sum "$stage/share/nexus/$f" | awk '{print $1}')" ]]; then
        die "$dest exists, differs, and no install manifest proves ownership; refusing to overwrite a foreign file"
      fi
    fi
  done
}

write_uninstall_manifest() {
  local src="$LIB/current/share/nexus/nexus_uninstall.py"
  if [[ ! -f "$src" ]]; then
    say "uninstall: payload has no uninstaller; no manifest written (legacy payload)"
    return 0
  fi
  if ! command -v python3 >/dev/null; then
    say "WARNING: python3 not found; uninstall manifest NOT written" >&2
    return 0
  fi
  mkdir -p "$PREFIX/share/nexus"
  local f
  for f in nexus_uninstall.py uninstall.sh; do
    if [[ -f "$LIB/current/share/nexus/$f" ]]; then
      cp "$LIB/current/share/nexus/$f" "$PREFIX/share/nexus/.$f.tmp.$$"
      chmod +x "$PREFIX/share/nexus/.$f.tmp.$$"
      mv -f "$PREFIX/share/nexus/.$f.tmp.$$" "$PREFIX/share/nexus/$f"
    fi
  done
  local args=() rel
  for rel in bin lib lib/nexus lib/nexus/versions share share/nexus; do
    args+=(--program "$rel")
  done
  while IFS= read -r rel; do
    args+=(--program "lib/nexus/versions/$rel")
  done < <(cd "$LIB/versions" && find . -mindepth 1 \( -type d -o -type f \) -printf '%P\n' | LC_ALL=C sort)
  [[ -f "$LIB/previous" ]] && args+=(--program "lib/nexus/previous")
  args+=(--program "share/nexus/nexus_uninstall.py")
  [[ -f "$PREFIX/share/nexus/uninstall.sh" ]] && args+=(--program "share/nexus/uninstall.sh")
  python3 "$PREFIX/share/nexus/nexus_uninstall.py" --make-manifest --prefix "$PREFIX" "${args[@]}"
  say "uninstall: bash $PREFIX/share/nexus/uninstall.sh --prefix $PREFIX"
}

# --- rollback mode -----------------------------------------------------------
if [[ $ROLLBACK -eq 1 ]]; then
  [[ -z "$PAYLOAD" ]] || die2 "--rollback takes no --payload"
  [[ -f "$LIB/previous" ]] || die "no previous version recorded under $LIB; nothing to roll back to"
  prev="$(cat "$LIB/previous")"
  valid_version "$prev" || die "recorded previous version is invalid: $prev"
  [[ -d "$LIB/versions/$prev" ]] || die "previous version dir missing: $LIB/versions/$prev"
  cur="$(current_version)"
  [[ "$prev" != "$cur" ]] || die "previous == current ($cur); nothing to roll back"
  verify_manifest "$LIB/versions/$prev"
  if [[ $DRY_RUN -eq 1 ]]; then
    say "dry-run: would roll back $cur -> $prev under $PREFIX (no changes made)"
    exit 0
  fi
  swap_link "$LIB/current" "versions/$prev"
  # Rollback is reversible: the version we left becomes the new previous.
  printf '%s\n' "$cur" > "$LIB/.previous.tmp.$$" && mv -f "$LIB/.previous.tmp.$$" "$LIB/previous"
  if ! smoke; then
    swap_link "$LIB/current" "versions/$cur"
    printf '%s\n' "$prev" > "$LIB/.previous.tmp.$$" && mv -f "$LIB/.previous.tmp.$$" "$LIB/previous"
    die "smoke failed after rollback to $prev; restored $cur"
  fi
  write_uninstall_manifest
  say "rolled back: $cur -> $prev (prefix $PREFIX)"
  path_guidance
  exit 0
fi

# --- install mode ------------------------------------------------------------
[[ -n "$PAYLOAD" ]] || die2 "--payload is required (or use --rollback)"
[[ -e "$PAYLOAD" ]] || die "payload not found: $PAYLOAD"
if [[ -n "$VERSION" ]]; then
  valid_version "$VERSION" || die "invalid version string: $VERSION"
fi

# Refuse to clobber a foreign bin/nexus before touching anything.
if [[ -e "$BIN_LINK" && ! -L "$BIN_LINK" ]]; then
  die "$BIN_LINK exists and is not a symlink; refusing to overwrite a foreign file"
fi
if [[ -L "$BIN_LINK" ]]; then
  case "$(readlink "$BIN_LINK")" in
    ../lib/nexus/current/bin/nexus|"$LIB"/current/bin/nexus) : ;;
    *) die "$BIN_LINK is a symlink to somewhere else ($(readlink "$BIN_LINK")); refusing to overwrite" ;;
  esac
fi

# Stage. Dry-run stages in a temp dir so the prefix stays untouched;
# real runs stage inside $LIB so the final rename is same-filesystem.
STAGE=""
LOCK=""
cleanup() {
  [[ -n "$STAGE" && -d "$STAGE" ]] && rm -rf "$STAGE"
  [[ -n "$LOCK" && -d "$LOCK" ]] && rmdir "$LOCK" 2>/dev/null || true
}
trap cleanup EXIT

if [[ $DRY_RUN -eq 1 ]]; then
  STAGE="$(mktemp -d)"
else
  mkdir -p "$LIB/versions" "$PREFIX/bin" || die "cannot create $LIB (prefix not writable? no sudo is used)"
  [[ -w "$LIB" ]] || die "prefix not writable: $PREFIX (installer never uses sudo)"
  LOCK="$LIB/.install.lock"
  mkdir "$LOCK" 2>/dev/null || { _lock="$LOCK"; LOCK=""; die "another install is in progress (lock: $_lock); if stale, remove that empty dir"; }
  STAGE="$LIB/.staging.$$"
  rm -rf "$STAGE"; mkdir -p "$STAGE"
fi

if [[ -d "$PAYLOAD" ]]; then
  if find "$PAYLOAD" -type l -print -quit | grep -q .; then
    die "payload dir contains symlinks; refusing"
  fi
  cp -a "$PAYLOAD"/. "$STAGE"/
elif [[ "$PAYLOAD" == *.tar.gz || "$PAYLOAD" == *.tgz ]]; then
  # Reject traversal / absolute / link entries before extracting anything.
  listing="$(tar -tzf "$PAYLOAD")" || die "cannot list payload tarball: $PAYLOAD"
  while IFS= read -r entry; do
    case "$entry" in
      /*|*../*|../*|*/..|..) die "tarball contains unsafe path: $entry" ;;
    esac
  done <<< "$listing"
  if tar -tvzf "$PAYLOAD" | awk '$1 ~ /^[lh]/ {found=1} END {exit !found}'; then
    die "tarball contains symlink/hardlink entries; refusing"
  fi
  tar -xzf "$PAYLOAD" -C "$STAGE" --no-same-owner
else
  die "payload must be a directory or .tar.gz: $PAYLOAD"
fi

verify_manifest "$STAGE"
[[ $DRY_RUN -eq 0 ]] && preflight_uninstall_slot "$STAGE"

payload_version=""
[[ -f "$STAGE/VERSION" ]] && payload_version="$(tr -d '[:space:]' < "$STAGE/VERSION")"
if [[ -n "$VERSION" && -n "$payload_version" && "$VERSION" != "$payload_version" ]]; then
  die "--version $VERSION does not match payload VERSION $payload_version"
fi
VERSION="${VERSION:-$payload_version}"
[[ -n "$VERSION" ]] || die "no version: pass --version or ship a VERSION file in the payload"
valid_version "$VERSION" || die "invalid version string: $VERSION"

cur="$(current_version)"
dest="$LIB/versions/$VERSION"
manifest_hash="$(sha256sum "$STAGE/MANIFEST.sha256" | awk '{print $1}')"

if [[ $DRY_RUN -eq 1 ]]; then
  say "dry-run: would install nexus $VERSION -> $dest"
  say "dry-run: would swap $LIB/current: ${cur:-<none>} -> $VERSION; bin link $BIN_LINK"
  say "dry-run: no changes made to $PREFIX"
  exit 0
fi

if [[ -d "$dest" ]]; then
  existing_hash="$(sha256sum "$dest/MANIFEST.sha256" | awk '{print $1}')"
  [[ "$existing_hash" == "$manifest_hash" ]] \
    || die "version $VERSION already installed with different contents (manifest $existing_hash != $manifest_hash); versions are immutable, bump the version"
  say "version $VERSION already present with identical manifest; re-activating"
  rm -rf "$STAGE"; STAGE=""
else
  # Atomic publish of the version dir (same filesystem rename).
  mv "$STAGE" "$dest"; STAGE=""
fi

if [[ "$cur" == "$VERSION" ]]; then
  swap_link "$BIN_LINK" "../lib/nexus/current/bin/nexus"
  smoke || die "smoke failed for already-current version $VERSION"
  write_uninstall_manifest
  say "already installed and current: nexus $VERSION at $PREFIX (idempotent no-op)"
  path_guidance
  exit 0
fi

# Record previous, then atomic activation. Save the old pointer so a
# smoke-failure auto-rollback can restore it exactly.
old_previous=""
[[ -f "$LIB/previous" ]] && old_previous="$(cat "$LIB/previous")"
if [[ -n "$cur" ]]; then
  printf '%s\n' "$cur" > "$LIB/.previous.tmp.$$" && mv -f "$LIB/.previous.tmp.$$" "$LIB/previous"
fi
swap_link "$LIB/current" "versions/$VERSION"
swap_link "$BIN_LINK" "../lib/nexus/current/bin/nexus"

if ! smoke; then
  if [[ -n "$old_previous" ]]; then
    printf '%s\n' "$old_previous" > "$LIB/.previous.tmp.$$" && mv -f "$LIB/.previous.tmp.$$" "$LIB/previous"
  else
    rm -f "$LIB/previous"
  fi
  if [[ -n "$cur" ]]; then
    swap_link "$LIB/current" "versions/$cur"
    say "auto-rollback: restored previous version $cur (failed $VERSION kept at $dest for debugging)" >&2
  else
    rm -f "$LIB/current" "$BIN_LINK"
    say "auto-rollback: no previous version; removed current/bin links (failed $VERSION kept at $dest)" >&2
  fi
  die "smoke test failed for nexus $VERSION; install rolled back"
fi

write_uninstall_manifest
say "installed: nexus $VERSION -> $PREFIX (previous: ${cur:-none})"
say "binary: $BIN_LINK -> $(readlink "$BIN_LINK")"
[[ -n "$cur" ]] && say "rollback: bash install.sh --rollback --prefix $PREFIX"
path_guidance
