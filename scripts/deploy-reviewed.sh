#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 1 || -z "${1:-}" ]]; then
  echo "Usage: $0 <reviewed-archive.tgz>" >&2
  exit 2
fi

ARCHIVE="$1"
EXPECTED_SHA="caf2402baabe79f185aba513e19e5fa308c1e28eddd074a8f3a766476d8dd87f"

test -f "$ARCHIVE"
printf '%s  %s\n' "$EXPECTED_SHA" "$ARCHIVE" | sha256sum -c -

sudo -n test ! -e /opt/nexus-host
sudo -n test ! -e /etc/systemd/system/nexus-host-sandboxProbe.service
sudo -n test ! -e /etc/systemd/system/nexus-host-fixtureReplay.service
sudo -n test ! -e /etc/systemd/system/nexus-host-benchmark.service
sudo -n test ! -e /etc/systemd/system/nexus-host-browserStages.service

sudo -n install -d -o root -g root -m 0755 /opt/nexus-host
sudo -n install -o root -g root -m 0444 "$ARCHIVE" /opt/nexus-host/verified.tgz
printf '%s  %s\n' "$EXPECTED_SHA" /opt/nexus-host/verified.tgz | sha256sum -c -

sudo -n tar --no-same-owner -xzf /opt/nexus-host/verified.tgz -C /opt/nexus-host
sudo -n chown -R root:root /opt/nexus-host
sudo -n chmod -R a-w,a+rX /opt/nexus-host

sudo -n install -o root -g root -m 0644 /opt/nexus-host/worker/deploy/nexus-host-sandboxProbe.service /etc/systemd/system/nexus-host-sandboxProbe.service
sudo -n install -o root -g root -m 0644 /opt/nexus-host/worker/deploy/nexus-host-fixtureReplay.service /etc/systemd/system/nexus-host-fixtureReplay.service
sudo -n install -o root -g root -m 0644 /opt/nexus-host/worker/deploy/nexus-host-benchmark.service /etc/systemd/system/nexus-host-benchmark.service
sudo -n install -o root -g root -m 0644 /opt/nexus-host/worker/deploy/nexus-host-browserStages.service /etc/systemd/system/nexus-host-browserStages.service

sudo -n systemd-analyze verify \
  /etc/systemd/system/nexus-host-sandboxProbe.service \
  /etc/systemd/system/nexus-host-fixtureReplay.service \
  /etc/systemd/system/nexus-host-benchmark.service \
  /etc/systemd/system/nexus-host-browserStages.service

sudo -n systemctl daemon-reload

sudo -n systemctl start nexus-host-sandboxProbe.service
sudo -n systemctl start nexus-host-fixtureReplay.service
sudo -n systemctl start nexus-host-benchmark.service
sudo -n systemctl start nexus-host-browserStages.service

sudo -n journalctl -u nexus-host-sandboxProbe.service -n 20 --no-pager -o cat
sudo -n journalctl -u nexus-host-fixtureReplay.service -n 20 --no-pager -o cat
sudo -n journalctl -u nexus-host-benchmark.service -n 20 --no-pager -o cat
sudo -n journalctl -u nexus-host-browserStages.service -n 20 --no-pager -o cat
