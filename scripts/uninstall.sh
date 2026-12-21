#!/usr/bin/env bash
# Nexus one-command uninstall (agent17 layout + agent18 engine,
# integrated by agent43, Mission Dream 2026-12-20).
#
#   bash uninstall.sh [--prefix DIR] [--purge] [--dry-run]
#                     [--scan-only] [--force-modified]
#
# Layout contract (install.sh): <prefix>/bin/nexus -> symlink,
# <prefix>/lib/nexus/current -> versions/<v>, real files under
# lib/nexus/versions/<v>/, uninstaller + manifest under
# share/nexus/. The agent18 engine (nexus_uninstall.py) deletes
# ONLY manifest-listed files/dirs; this wrapper additionally
# removes the two verified owned symlinks (bin/nexus, current)
# which the manifest cannot list, then reports leftovers.
# Foreign files are never deleted. User data (~/.nexus, outside
# the prefix) is never touched, --purge included: purge only
# removes manifest-listed userdata inside the prefix (today: none).
set -uo pipefail

PREFIX="${NEXUS_PREFIX:-$HOME/.local}"
PURGE=0 DRY_RUN=0 SCAN_ONLY=0 FORCE=0
usage() {
  cat <<'EOF'
Usage: uninstall.sh [--prefix DIR] [--purge] [--dry-run]
                    [--scan-only] [--force-modified]
Default prefix ~/.local. Removes the installed Nexus program;
foreign files and ~/.nexus user data are never touched.
EOF
}
die() { printf 'uninstall: ERROR: %s\n' "$*" >&2; exit "${2:-1}"; }

while [[ $# -gt 0 ]]; do
  case "$1" in
    --prefix) [[ $# -ge 2 ]] || die "--prefix needs a value" 2; PREFIX="$2"; shift 2 ;;
    --purge) PURGE=1; shift ;;
    --dry-run) DRY_RUN=1; shift ;;
    --scan-only) SCAN_ONLY=1; shift ;;
    --force-modified) FORCE=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) die "unknown argument: $1" 2 ;;
  esac
done
[[ "$PREFIX" == /* ]] || die "prefix must be an absolute path: $PREFIX" 2
PREFIX="$(printf '%s' "$PREFIX" | sed -e 's:/*$::')"
[[ -n "$PREFIX" && "$PREFIX" != "/" ]] || die "refusing prefix: /" 4

# If we are running from inside the prefix, the engine will delete
# this script mid-run; re-exec from a temp copy first.
SELF="$(readlink -f "$0" 2>/dev/null || printf '%s' "$0")"
if [[ -z "${NEXUS_UNINSTALL_REEXEC:-}" ]]; then
  case "$SELF" in
    "$PREFIX"/*)
      TMPSELF="$(mktemp "${TMPDIR:-/tmp}/nexus-uninstall.XXXXXX.sh")"
      cp "$SELF" "$TMPSELF"
      NEXUS_UNINSTALL_REEXEC=1 exec bash "$TMPSELF" \
        --prefix "$PREFIX" \
        $([[ $PURGE -eq 1 ]] && printf '%s' --purge) \
        $([[ $DRY_RUN -eq 1 ]] && printf '%s' --dry-run) \
        $([[ $SCAN_ONLY -eq 1 ]] && printf '%s' --scan-only) \
        $([[ $FORCE -eq 1 ]] && printf '%s' --force-modified)
      ;;
  esac
fi

# Locate the agent18 engine: installed copy first, repo copy second.
ENGINE=""
for cand in "$PREFIX/share/nexus/nexus_uninstall.py" \
            "$(dirname "$SELF")/nexus_uninstall.py"; do
  if [[ -f "$cand" && ! -L "$cand" ]]; then ENGINE="$cand"; break; fi
done
[[ -n "$ENGINE" ]] || die "nexus_uninstall.py not found under $PREFIX/share/nexus or beside this script; ownership unproven, nothing deleted" 3
command -v python3 >/dev/null || die "python3 is required for the uninstall engine" 1

# Verify owned symlinks BEFORE any deletion. A foreign bin/nexus or
# current link means this prefix is not (only) ours: refuse, delete
# nothing.
BIN_LINK="$PREFIX/bin/nexus"
CUR_LINK="$PREFIX/lib/nexus/current"
if [[ -e "$BIN_LINK" || -L "$BIN_LINK" ]]; then
  [[ -L "$BIN_LINK" ]] || die "$BIN_LINK is not a symlink; refusing (foreign file?)" 4
  case "$(readlink "$BIN_LINK")" in
    ../lib/nexus/current/bin/nexus|"$PREFIX"/lib/nexus/current/bin/nexus) : ;;
    *) die "$BIN_LINK points elsewhere ($(readlink "$BIN_LINK")); refusing" 4 ;;
  esac
fi
if [[ -e "$CUR_LINK" || -L "$CUR_LINK" ]]; then
  [[ -L "$CUR_LINK" ]] || die "$CUR_LINK is not a symlink; refusing" 4
  cur_target="$(readlink "$CUR_LINK")"
  case "$cur_target" in
    versions/*)
      ver="${cur_target#versions/}"
      [[ "$ver" =~ ^[A-Za-z0-9][A-Za-z0-9._-]*$ && "$ver" != *".."* && "$ver" != */* ]] \
        || die "$CUR_LINK target invalid: $cur_target; refusing" 4
      ;;
    *) die "$CUR_LINK points elsewhere ($cur_target); refusing" 4 ;;
  esac
fi

ARGS=(--prefix "$PREFIX")
[[ $PURGE -eq 1 ]] && ARGS+=(--purge)
[[ $DRY_RUN -eq 1 ]] && ARGS+=(--dry-run)
[[ $SCAN_ONLY -eq 1 ]] && ARGS+=(--scan-only)
[[ $FORCE -eq 1 ]] && ARGS+=(--force-modified)

python3 "$ENGINE" "${ARGS[@]}"
rc=$?
if [[ $rc -ne 0 ]]; then
  printf 'uninstall: engine refused/failed rc=%s; symlinks untouched\n' "$rc" >&2
  exit $rc
fi
if [[ $DRY_RUN -eq 1 || $SCAN_ONLY -eq 1 ]]; then
  printf 'uninstall: dry/scan only; owned symlinks (bin/nexus, lib/nexus/current) would also be removed by a real run\n'
  exit 0
fi

# Engine succeeded: remove the two verified owned symlinks, then
# any now-empty owned dirs (foreign content keeps its dir).
removed_links=0
for link in "$BIN_LINK" "$CUR_LINK"; do
  if [[ -L "$link" ]]; then rm -f "$link" && removed_links=$((removed_links+1)); fi
done
for d in "$PREFIX/bin" "$PREFIX/lib/nexus/versions" "$PREFIX/lib/nexus" \
         "$PREFIX/lib" "$PREFIX/share/nexus" "$PREFIX/share"; do
  rmdir "$d" 2>/dev/null || true
done
leftover=0
if [[ -d "$PREFIX" ]]; then
  leftover="$(find "$PREFIX" -mindepth 1 | wc -l | tr -d ' ')"
  if [[ "$leftover" -eq 0 ]]; then rmdir "$PREFIX" 2>/dev/null || true; fi
fi
if [[ -d "$PREFIX" ]]; then
  leftover="$(find "$PREFIX" -mindepth 1 | wc -l | tr -d ' ')"
else
  leftover=0
fi
printf 'uninstall: removed owned symlinks=%s leftover_entries=%s prefix=%s\n' \
  "$removed_links" "$leftover" "$PREFIX"
if [[ "$leftover" -gt 0 ]]; then
  printf 'uninstall: remaining entries are foreign/preserved (never deleted):\n'
  find "$PREFIX" -mindepth 1 | LC_ALL=C sort | sed 's/^/  leftover: /'
fi
printf 'uninstall: user data outside prefix (~/.nexus) untouched\n'
exit 0
