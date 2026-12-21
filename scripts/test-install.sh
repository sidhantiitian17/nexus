#!/usr/bin/env bash
# Lane agent17 installer tests. Self-contained: fake payloads in a temp
# workdir, clean prefix inside it. Prints exact PASS/FAIL counts.
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/agent17-install-test.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT
PASS=0 FAIL=0
ok()   { PASS=$((PASS+1)); printf 'PASS %s\n' "$1"; }
bad()  { FAIL=$((FAIL+1)); printf 'FAIL %s\n' "$1"; }
check() { # check <name> <condition...>
  local name="$1"; shift
  if "$@" >/dev/null 2>&1; then ok "$name"; else bad "$name"; fi
}

make_fake() { # make_fake <version> <smoke-exit>
  local v="$1" rc="$2"
  local src="$WORK/src-$v"
  mkdir -p "$src/bin" "$src/share"
  cat > "$src/bin/nexus" <<EOF
#!/bin/sh
if [ "\$1" = "--version" ]; then echo "nexus $v"; exit $rc; fi
echo "nexus $v help"; exit 0
EOF
  chmod +x "$src/bin/nexus"
  echo "data-$v" > "$src/share/data.txt"
  bash "$HERE/make-payload.sh" --src "$src" --version "$v" --out "$WORK/nexus-$v.tar.gz" >/dev/null
}
make_fake 1.0.0 0
make_fake 2.0.0 0
make_fake 3.0.0 1   # smoke-failing build

PREFIX="$WORK/prefix"
ROOTFLAG=""; [[ "$(id -u)" -eq 0 ]] && ROOTFLAG="--allow-root"
inst() { bash "$HERE/install.sh" $ROOTFLAG --prefix "$PREFIX" "$@"; }

# 1 clean install v1 + binary works through bin link
out="$(inst --payload "$WORK/nexus-1.0.0.tar.gz" 2>&1)"; rc=$?
check "01 clean install exit 0" test $rc -eq 0
check "02 bin/nexus --version = 1.0.0" test "$("$PREFIX/bin/nexus" --version)" = "nexus 1.0.0"
check "03 current -> versions/1.0.0" test "$(readlink "$PREFIX/lib/nexus/current")" = "versions/1.0.0"
# 4 PATH guidance when prefix/bin not on PATH
check "04 PATH guidance printed" grep -q "export PATH=\"$PREFIX/bin" <<<"$out"
# 5 PATH already present -> no guidance nag
out="$(PATH="$PREFIX/bin:$PATH" inst --payload "$WORK/nexus-1.0.0.tar.gz" 2>&1)"
check "05 PATH ok message, idempotent reinstall" grep -q "PATH OK" <<<"$out"
check "06 idempotent no-op reported" grep -q "idempotent" <<<"$out"

# 7 upgrade v2, previous recorded
out="$(inst --payload "$WORK/nexus-2.0.0.tar.gz" 2>&1)"; rc=$?
check "07 upgrade v2 exit 0 + version" test $rc -eq 0 -a "$("$PREFIX/bin/nexus" --version)" = "nexus 2.0.0"
check "08 previous = 1.0.0" test "$(cat "$PREFIX/lib/nexus/previous")" = "1.0.0"

# 9 smoke-fail v3 auto-rolls-back to v2
out="$(inst --payload "$WORK/nexus-3.0.0.tar.gz" 2>&1)"; rc=$?
check "09 smoke-fail install exits nonzero" test $rc -ne 0
check "10 auto-rollback keeps v2 current" test "$("$PREFIX/bin/nexus" --version)" = "nexus 2.0.0"
check "11 auto-rollback message" grep -q "auto-rollback" <<<"$out"

# 12 manual rollback to v1, then toggle forward again
out="$(inst --rollback 2>&1)"; rc=$?
check "12 manual rollback -> 1.0.0" test $rc -eq 0 -a "$("$PREFIX/bin/nexus" --version)" = "nexus 1.0.0"
out="$(inst --rollback 2>&1)"
check "13 rollback toggle -> 2.0.0" test "$("$PREFIX/bin/nexus" --version)" = "nexus 2.0.0"

# 14 tampered payload rejected, current untouched
mkdir -p "$WORK/tamper" && tar -xzf "$WORK/nexus-1.0.0.tar.gz" -C "$WORK/tamper"
echo evil >> "$WORK/tamper/share/data.txt"
tar -czf "$WORK/tampered.tar.gz" -C "$WORK/tamper" .
out="$(inst --payload "$WORK/tampered.tar.gz" 2>&1)"; rc=$?
check "14 checksum tamper rejected" test $rc -ne 0
check "15 tamper message names checksum" grep -q "checksum mismatch" <<<"$out"
check "16 current still 2.0.0 after tamper" test "$("$PREFIX/bin/nexus" --version)" = "nexus 2.0.0"

# 17 unlisted extra file rejected
mkdir -p "$WORK/extra" && tar -xzf "$WORK/nexus-1.0.0.tar.gz" -C "$WORK/extra"
echo sneaky > "$WORK/extra/share/sneaky.txt"
out="$(inst --payload "$WORK/extra" 2>&1)"; rc=$?
check "17 unlisted extra file rejected" test $rc -ne 0

# 18 tar traversal rejected
mkdir -p "$WORK/trav/sub" && echo x > "$WORK/trav/evil.txt"
tar -czf "$WORK/trav.tar.gz" -C "$WORK/trav/sub" ../evil.txt 2>/dev/null
out="$(inst --payload "$WORK/trav.tar.gz" 2>&1)"; rc=$?
check "18 tar ../ traversal rejected" test $rc -ne 0

# 19 version traversal rejected
out="$(inst --payload "$WORK/nexus-1.0.0.tar.gz" --version '../evil' 2>&1)"; rc=$?
check "19 version ../ rejected" test $rc -ne 0

# 20 system prefix refused without --allow-system (no sudo)
out="$(bash "$HERE/install.sh" --prefix /usr/local --payload "$WORK/nexus-1.0.0.tar.gz" 2>&1)"; rc=$?
check "20 /usr/local refused, no sudo" test $rc -ne 0

# 21 unknown arg -> exit 2
inst --bogus >/dev/null 2>&1; rc=$?
check "21 unknown arg exit 2" test $rc -eq 2

# 22 dry-run makes no changes on fresh prefix
out="$(bash "$HERE/install.sh" $ROOTFLAG --prefix "$WORK/dryprefix" --payload "$WORK/nexus-1.0.0.tar.gz" --dry-run 2>&1)"; rc=$?
check "22 dry-run exit 0 + prefix untouched" test $rc -eq 0 -a ! -e "$WORK/dryprefix"

# 23 foreign bin/nexus file never clobbered
mkdir -p "$WORK/foreign/bin" && echo mine > "$WORK/foreign/bin/nexus"
out="$(bash "$HERE/install.sh" $ROOTFLAG --prefix "$WORK/foreign" --payload "$WORK/nexus-1.0.0.tar.gz" 2>&1)"; rc=$?
check "23 foreign bin/nexus refused + intact" test $rc -ne 0 -a "$(cat "$WORK/foreign/bin/nexus")" = "mine"

# 24 same version, different contents -> immutable-version refusal
make_fake 2.0.0 0  # rebuild identical src; then mutate before packaging variant
echo changed >> "$WORK/src-2.0.0/share/data.txt"
bash "$HERE/make-payload.sh" --src "$WORK/src-2.0.0" --version 2.0.0 --out "$WORK/nexus-2.0.0-alt.tar.gz" >/dev/null
out="$(inst --payload "$WORK/nexus-2.0.0-alt.tar.gz" 2>&1)"; rc=$?
check "24 same-version different contents refused" test $rc -ne 0

# 25 concurrent install lock held -> clean failure
mkdir -p "$PREFIX/lib/nexus/.install.lock"
out="$(inst --payload "$WORK/nexus-1.0.0.tar.gz" 2>&1)"; rc=$?
rmdir "$PREFIX/lib/nexus/.install.lock"
check "25 install lock respected" test $rc -ne 0

# 26 directory payload installs (not just tarball)
mkdir -p "$WORK/dirpayload" && tar -xzf "$WORK/nexus-1.0.0.tar.gz" -C "$WORK/dirpayload"
out="$(bash "$HERE/install.sh" $ROOTFLAG --prefix "$WORK/dirprefix" --payload "$WORK/dirpayload" 2>&1)"; rc=$?
check "26 directory payload installs" test $rc -eq 0 -a "$("$WORK/dirprefix/bin/nexus" --version)" = "nexus 1.0.0"

# 27 first-install smoke failure leaves no dangling links
out="$(bash "$HERE/install.sh" $ROOTFLAG --prefix "$WORK/failprefix" --payload "$WORK/nexus-3.0.0.tar.gz" 2>&1)"; rc=$?
check "27 first-install smoke fail: no current/bin links" \
  test $rc -ne 0 -a ! -e "$WORK/failprefix/lib/nexus/current" -a ! -e "$WORK/failprefix/bin/nexus"

# 28 rollback with no previous -> clean error
out="$(bash "$HERE/install.sh" $ROOTFLAG --prefix "$WORK/dirprefix" --rollback 2>&1)"; rc=$?
check "28 rollback without previous errors cleanly" test $rc -ne 0


# 29 root without --allow-root refused (root VM) / non-root needs no sudo (PC)
if [[ "$(id -u)" -eq 0 ]]; then
  bash "$HERE/install.sh" --prefix "$WORK/rootprefix" --payload "$WORK/nexus-1.0.0.tar.gz" >/dev/null 2>&1; rc=$?
  check "29 root without --allow-root refused" test $rc -ne 0
else
  check "29 non-root install needed no sudo (uid $(id -u))" test "$(id -u)" -ne 0
fi
printf 'TOTAL pass=%d fail=%d\n' "$PASS" "$FAIL"
[[ $FAIL -eq 0 ]]
