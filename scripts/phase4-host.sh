#!/usr/bin/env bash
# Invoke an unchanged copy of the reviewed installer with frozen inputs.
set -euo pipefail
umask 077
cd "$(dirname "$0")/.."
host=/opt/nexus-host
runtime=$PWD/.nexus/runtime
candidate=$runtime/release/phase4.t7gpT8rN
backup=$runtime/restore/before-phase4
old=b2b83d64561c9dfc0af9def5cb5339c452bdd7c6005e933205811c5764d19e4d
new=ef051f2572fac86b682ee5af5e139db32883e9dd5cacd2a604ccea12d033c699
installer=d48578b306405ba639befb8be4a6697c7671f58d57211c0faaddb330955259ae
check() { printf '%s  %s\n' "$1" "$2" | sha256sum --quiet -c -; }
[[ $EUID != 0 && ! -L $host && $(stat -c %u:%g:%a "$host") == 0:0:555 ]] || { echo 'Require normal user and root-owned 0555 host directory' >&2; exit 1; }
check "$installer" scripts/native-deploy.sh
(cd "$candidate"; check 5d8c5915f8401a2044fbb7ca4961aec412cdf74f0e77d47c69c7bf6dadf0d363 SHA256SUMS; sha256sum --quiet -c SHA256SUMS)
for src in "$candidate"/native/deploy/*.service; do
  unit=/etc/systemd/system/${src##*/}
  [[ -f $unit && ! -L $unit && $(stat -c %u:%g "$unit") == 0:0 ]]
  cmp "$unit" "$src"
done
cmp "$host/nexus-supervisor" "$candidate/nexus-supervisor"
verify() {
  check "$1" "$host/nexus"
  for name in nexus nexus-supervisor; do
    [[ ! -L $host/$name && $(stat -c %u:%g:%a "$host/$name") == 0:0:755 ]]
  done
  "$host/nexus" --sandbox-probe
  for op in sandboxProbe fixtureReplay benchmark browserStages; do
    [[ $(systemctl show --value -p Result "nexus-host-$op.service") == success ]]
  done
}
case ${1:-} in
 verify) verify "$new"; exit;;
 verify-rollback) verify "$old"; exit;;
 install)
   check "$old" "$host/nexus"
   mkdir -p "$runtime/restore"
   if [[ ! -e $backup ]]; then mkdir "$backup"; cp "$host/nexus" "$backup/nexus"; fi
   check "$old" "$backup/nexus"
   source_bin=$candidate/nexus; expected=$new;;
 rollback)
   check "$old" "$backup/nexus"
   if [[ -e $host/nexus ]]; then check "$new" "$host/nexus"; fi
   source_bin=$backup/nexus; expected=$old;;
 *) exit 2;;
esac
work=$(mktemp -d "$runtime/host-update.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$work"/{scripts,native,.nexus/runtime/{release,target/release}}
cp scripts/native-deploy.sh "$work/scripts/"
cp "$runtime/release/nexus-host.tar.gz" "$work/.nexus/runtime/release/"
cp -r "$candidate/native/deploy" "$work/native/"
cp "$source_bin" "$work/.nexus/runtime/target/release/nexus"
cp "$candidate/nexus-supervisor" "$work/.nexus/runtime/target/release/"
check "$installer" "$work/scripts/native-deploy.sh"
check "$expected" "$work/.nexus/runtime/target/release/nexus"
bash "$work/scripts/native-deploy.sh"
verify "$expected"
