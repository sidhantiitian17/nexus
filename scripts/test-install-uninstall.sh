#!/usr/bin/env bash
# Agent43 end-to-end: package -> clean-prefix install -> upgrade ->
# rollback -> uninstall (foreign kept, leftover 0) -> reinstall ->
# modified-binary refusal -> force uninstall. Fake binary; real
# binary proof lane log mein alag se hai.
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/agent43-install-test.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
PASS=0 FAIL=0
ok()  { PASS=$((PASS+1)); printf 'PASS %s\n' "$1"; }
bad() { FAIL=$((FAIL+1)); printf 'FAIL %s\n' "$1"; }
check() { local name="$1"; shift; if "$@" >/dev/null 2>&1; then ok "$name"; else bad "$name"; fi; }

make_bin() { # make_bin <version> <path>
  cat > "$2" <<EOF
#!/bin/sh
if [ "\$1" = "--version" ]; then echo "nexus $1"; exit 0; fi
echo "nexus $1 help"; exit 0
EOF
  chmod +x "$2"
}
ROOTFLAG=""; [[ "$(id -u)" -eq 0 ]] && ROOTFLAG="--allow-root"
PREFIX="$WORK/prefix"

make_bin 1.0.0 "$WORK/nexus-1"
bash "$HERE/package-install.sh" --binary "$WORK/nexus-1" --version 1.0.0 \
  --out "$WORK/nexus-1.0.0.tar.gz" >"$WORK/pkg1.log" 2>&1
check "01 package payload rc0" test $? -eq 0

out="$(bash "$HERE/install.sh" $ROOTFLAG --prefix "$PREFIX" --payload "$WORK/nexus-1.0.0.tar.gz" 2>&1)"; rc=$?
check "02 clean install rc0" test $rc -eq 0
check "03 bin/nexus --version 1.0.0" test "$("$PREFIX/bin/nexus" --version)" = "nexus 1.0.0"
check "04 uninstall manifest written" test -f "$PREFIX/share/nexus/install-manifest.json"
check "05 uninstaller installed" test -x "$PREFIX/share/nexus/uninstall.sh"

# foreign file must survive everything
mkdir -p "$PREFIX/share/other"; echo foreign > "$PREFIX/share/other/keep.txt"

make_bin 2.0.0 "$WORK/nexus-2"
bash "$HERE/package-install.sh" --binary "$WORK/nexus-2" --version 2.0.0 \
  --out "$WORK/nexus-2.0.0.tar.gz" >/dev/null 2>&1
bash "$HERE/install.sh" $ROOTFLAG --prefix "$PREFIX" --payload "$WORK/nexus-2.0.0.tar.gz" >"$WORK/inst2.log" 2>&1; rc=$?
check "06 upgrade install rc0" test $rc -eq 0
check "07 bin/nexus --version 2.0.0" test "$("$PREFIX/bin/nexus" --version)" = "nexus 2.0.0"

bash "$HERE/install.sh" $ROOTFLAG --prefix "$PREFIX" --rollback >"$WORK/rb.log" 2>&1; rc=$?
check "08 rollback rc0" test $rc -eq 0
check "09 rolled back to 1.0.0" test "$("$PREFIX/bin/nexus" --version)" = "nexus 1.0.0"

out="$(bash "$PREFIX/share/nexus/uninstall.sh" --prefix "$PREFIX" --dry-run 2>&1)"; rc=$?
check "10 uninstall dry-run rc0" test $rc -eq 0
check "11 dry-run deleted nothing" test -x "$PREFIX/bin/nexus"

out="$(bash "$PREFIX/share/nexus/uninstall.sh" --prefix "$PREFIX" 2>&1)"; rc=$?
printf '%s\n' "$out" > "$WORK/uninst1.log"
check "12 uninstall rc0" test $rc -eq 0
check "13 bin/nexus gone" test ! -e "$PREFIX/bin/nexus"
check "14 lib/nexus gone" test ! -e "$PREFIX/lib/nexus"
check "15 foreign file kept" test -f "$PREFIX/share/other/keep.txt"
check "16 leftover only foreign" test "$(find "$PREFIX" -mindepth 1 | wc -l | tr -d ' ')" = "3"

rm -rf "$PREFIX"
bash "$HERE/install.sh" $ROOTFLAG --prefix "$PREFIX" --payload "$WORK/nexus-1.0.0.tar.gz" >/dev/null 2>&1
check "17 reinstall rc0" test $? -eq 0
echo tamper >> "$PREFIX/lib/nexus/versions/1.0.0/bin/nexus"
out="$(bash "$PREFIX/share/nexus/uninstall.sh" --prefix "$PREFIX" 2>&1)"; rc=$?
check "18 modified binary uninstall refuses rc!=0" test $rc -ne 0
check "19 refusal deleted nothing" test -f "$PREFIX/lib/nexus/versions/1.0.0/bin/nexus"
out="$(bash "$PREFIX/share/nexus/uninstall.sh" --prefix "$PREFIX" --purge --force-modified 2>&1)"; rc=$?
printf '%s\n' "$out" > "$WORK/uninst2.log"
check "20 force purge rc0" test $rc -eq 0
check "21 prefix fully gone (leftover 0)" test ! -e "$PREFIX"

out="$(bash "$HERE/uninstall.sh" --prefix "$PREFIX" 2>&1)"; rc=$?
# Agent18 engine idempotent hai: absent prefix = rc0, kuch banta nahi.
check "22 uninstall absent prefix idempotent rc0" test $rc -eq 0
check "23 absent prefix not recreated" test ! -e "$PREFIX"

printf 'RESULT pass=%s fail=%s\n' "$PASS" "$FAIL"
[[ $FAIL -eq 0 ]]
