#!/bin/sh
# Fetches the pinned light engine (docs/MOLI.md) for Linux x86-64 and checks it.
# usage: scripts/get-moli.sh <folder>    then: NEXUS_ENGINE=moli NEXUS_MOLI_PATH=<folder>/moli
set -eu
version=1.1.35
archive=e159031746519639418e8f608d7fd5eb87000832e8298bdd3ba1896f106b7df0
to=${1:?usage: get-moli.sh <folder>}
name=moli-x86_64-unknown-linux-gnu
[ "$(uname -s)-$(uname -m)" = Linux-x86_64 ] || { echo "No pinned file for this machine" >&2; exit 1; }
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
curl --proto '=https' --tlsv1.2 -fsSL -o "$work/a.tgz" \
  "https://github.com/lexmount/moli/releases/download/v$version/$name.tar.gz"
echo "$archive  $work/a.tgz" | sha256sum -c - >/dev/null || { echo "Checksum does not match; nothing installed" >&2; exit 1; }
mkdir "$work/x"
tar -xzf "$work/a.tgz" -C "$work/x" --no-same-owner --strip-components=1
mkdir -p "$to"
cp -R "$work/x/licenses" "$work/x/LICENSE-MIT" "$work/x/LICENSE-APACHE" "$to/"
install -m 0755 "$work/x/moli" "$to/moli"
echo "Moli $version is in $to"
