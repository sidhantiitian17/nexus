# Nexus Host Worker & Supervisor Deployment Controls

This directory provides host-owned Linux `systemd` oneshot unit templates for running `worker/supervisor.js` and `worker/worker.js` on a standalone Linux host. **Nothing in this repository modifies host state or installs units automatically.**

## Fixed Per-Op Service Units

Each operation uses a dedicated, fixed unit file with matching `--grant <op>` and bounded `StandardInput=data` / `StandardInputText={"id":"host","op":"<op>"}`:

- [nexus-host-sandboxProbe.service](file:///home/prashast-sidhant/nexus/worker/deploy/nexus-host-sandboxProbe.service) — default local unit (`PrivateNetwork=yes`, loopback only)
- [nexus-host-fixtureReplay.service](file:///home/prashast-sidhant/nexus/worker/deploy/nexus-host-fixtureReplay.service) — default local unit (`PrivateNetwork=yes`, loopback only)
- [nexus-host-benchmark.service](file:///home/prashast-sidhant/nexus/worker/deploy/nexus-host-benchmark.service) — default local unit (`PrivateNetwork=yes`, loopback only)
- [nexus-host-browserStages.service](file:///home/prashast-sidhant/nexus/worker/deploy/nexus-host-browserStages.service) — fixed local unit for staged browser lifecycle verification (`PrivateNetwork=yes`, loopback only; supported in `worker/protocol.js` and `worker/ops.js`)
- [nexus-host-publicReplay.service](file:///home/prashast-sidhant/nexus/worker/deploy/nexus-host-publicReplay.service) — separate unit, **disabled by default** (`ConditionPathExists=/etc/nexus-host/public-replay-egress.policy`, `IPAddressDeny=any`) until an independently enforced outbound restriction to the fixed `example.com` HTTPS endpoint (including DNS) is configured and confirmed

## Architecture & Trust Boundaries

1. **Single-request, private-pipe worker (`worker/worker.js`)**
   - Spawned by `worker/supervisor.js` with `detached: true` (dedicated process group) and private inherited pipes on file descriptors `3` (request) and `4` (response).
   - `stdin` and `stdout` are ignored in the child; `stderr` is bounded and never logged raw.
   - Accepts strictly one bounded JSON object (`<= 512` bytes) with only `{ id, op }`. Unknown fields, prototype keys, paths, URLs, scripts, and params are rejected.
   - Each unit supplies its exact fixed payload via `StandardInput=data` and `StandardInputText={"id":"host","op":"..."}`.

2. **Independent Supervisor Grant (`--grant <op>`)**
   - Fixed CLI enum in `worker/protocol.js`: `fixtureReplay`, `benchmark`, `publicReplay`, `sandboxProbe`, and `browserStages`.
   - Both the supervisor and the worker independently verify `req.op === grant`.

3. **Unprivileged Runtime, Clean Environment & Credential Isolation**
   - Units run with `DynamicUser=yes` (ephemeral unprivileged UID/GID, no persistent home or credentials).
   - `ExecStart` invokes `/usr/bin/env -i PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin LANG=C.UTF-8 HOME=/tmp TMPDIR=/tmp /usr/bin/node /opt/nexus-host/worker/supervisor.js ...` against immutable `/opt/nexus-host` (`ProtectSystem=strict`, `ReadOnlyPaths=/opt/nexus-host`, `ProtectHome=yes`, `PrivateTmp=yes`, `RemoveIPC=yes`).
   - No shell wrappers, no debug ports, no ambient overrides (`NEXUS_CDP_URL`, `NODE_OPTIONS`, `LD_PRELOAD`, etc.), and no credentials (`LoadCredential`, `EnvironmentFile`, `NEXUS_SECRET*`, etc.).

4. **Native Sandbox Syscall/Namespace Bounds, Cgroup Cleanup & Network Isolation**
   - Explicit cgroup cleanup and bounds: `Type=oneshot`, `RemainAfterExit=no`, `KillMode=control-group`, `KillSignal=SIGTERM`, `SendSIGKILL=yes`, `TimeoutStartSec=45`, `TimeoutStopSec=10`, `MemoryMax=1G`, `TasksMax=128`, `CPUQuota=100%`, `LimitNOFILE=1024`.
   - Chrome native sandbox compatibility without broad permissions: `RestrictNamespaces=user pid net` (permits only user, PID, and network namespace creation) and `SystemCallFilter=@system-service` with `~@privileged @resources @mount @obsolete @debug @raw-io @reboot @swap @module @cpu-emulation` plus explicit `chroot seccomp prctl clone clone3 unshare` (avoiding `@sandbox` while keeping `NoNewPrivileges=yes`, empty `CapabilityBoundingSet=`, and unit-level `PrivateNetwork=yes`).
   - No `[Install]` section: units are never enabled at boot.
   - Local units (`sandboxProbe`, `fixtureReplay`, `benchmark`, `browserStages`) enforce `PrivateNetwork=yes`, `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6`, `IPAddressDeny=any`, and `IPAddressAllow=localhost`.
   - `publicReplay` enforces `IPAddressDeny=any` and `ConditionPathExists=/etc/nexus-host/public-replay-egress.policy`. Never configure `IPAddressAllow=any` or unrestricted egress.

## Operator Installation (Reviewed Bundle Only)

Security rules for host operators:
- **Never transfer executables directly from a live AI/agent workspace.** Export and verify a reviewed release bundle (e.g. signed tarball or verified git tag checkout) in a separate host-owned staging directory first.
- **Never grant an AI/agent a host shell** or `sudo`/`systemctl` access.
- **No broad exceptions** (no `PrivateNetwork=no` on local units, no `IPAddressAllow=any`, no `RestrictNamespaces=no`, no `CapabilityBoundingSet` additions).

Exact operator commands for offline integrity validation, installation into a **fresh immutable root** (`/opt/nexus-host`), and sanitized result retrieval via the systemd journal:

```bash
set -eu

# 0. Offline integrity validation of the release tarball before unpacking
#    Verify against the separately recorded trusted release SHA256 first (do not rely solely on a co-located .sha256 file).
cd /srv/nexus-reviewed-release
printf '%s  %s\n' '<TRUSTED_RELEASE_SHA256>' 'nexus-host.tar.gz' | sha256sum -c -
sha256sum -c nexus-host.tar.gz.sha256
# Inspect archive entries: verify only allowlisted paths, no symlinks, no special files, no '..'
tar -tvzf nexus-host.tar.gz

# 1. Unpack into a fresh staging directory and install into a fresh immutable root-owned /opt/nexus-host
#    (Fail if /srv/nexus-staging or /opt/nexus-host already exists; never unpack over a stale, dirty, or agent-writable directory.)
sudo test ! -e /srv/nexus-staging
sudo install -d -o root -g root -m 0755 /srv/nexus-staging
sudo tar --no-same-owner -xzf /srv/nexus-reviewed-release/nexus-host.tar.gz -C /srv/nexus-staging
sudo test ! -e /opt/nexus-host
sudo install -d -o root -g root -m 0755 /opt/nexus-host
sudo cp -a /srv/nexus-staging/. /opt/nexus-host/
sudo chown -R root:root /opt/nexus-host
sudo chmod -R a-w,a+rX /opt/nexus-host

# 2. Install fixed local oneshot units (do NOT enable at boot)
sudo install -o root -g root -m 0644 /opt/nexus-host/worker/deploy/nexus-host-sandboxProbe.service /etc/systemd/system/nexus-host-sandboxProbe.service
sudo install -o root -g root -m 0644 /opt/nexus-host/worker/deploy/nexus-host-fixtureReplay.service /etc/systemd/system/nexus-host-fixtureReplay.service
sudo install -o root -g root -m 0644 /opt/nexus-host/worker/deploy/nexus-host-benchmark.service /etc/systemd/system/nexus-host-benchmark.service
sudo install -o root -g root -m 0644 /opt/nexus-host/worker/deploy/nexus-host-browserStages.service /etc/systemd/system/nexus-host-browserStages.service
sudo install -o root -g root -m 0644 /opt/nexus-host/worker/deploy/nexus-host-publicReplay.service /etc/systemd/system/nexus-host-publicReplay.service

# 3. Validate unit syntax and reload systemd
sudo systemd-analyze verify /etc/systemd/system/nexus-host-sandboxProbe.service \
  /etc/systemd/system/nexus-host-fixtureReplay.service \
  /etc/systemd/system/nexus-host-benchmark.service \
  /etc/systemd/system/nexus-host-browserStages.service \
  /etc/systemd/system/nexus-host-publicReplay.service
sudo systemctl daemon-reload

# 4. Run fixed local oneshot units (verify sandboxProbe first)
sudo systemctl start nexus-host-sandboxProbe.service
sudo systemctl start nexus-host-fixtureReplay.service
sudo systemctl start nexus-host-benchmark.service
sudo systemctl start nexus-host-browserStages.service

# 5. Retrieve sanitized JSON results via the systemd journal (no raw stderr or secrets)
sudo journalctl -u nexus-host-sandboxProbe.service -n 20 --no-pager -o cat
sudo journalctl -u nexus-host-browserStages.service -n 20 --no-pager -o cat
```

### Optional `publicReplay` Activation (Independently Enforced Egress Restriction Required)

`nexus-host-publicReplay.service` is **disabled until confirmed** (`ConditionPathExists=/etc/nexus-host/public-replay-egress.policy` and `IPAddressDeny=any`).
**Do NOT enable via the marker file alone:** creating `/etc/nexus-host/public-replay-egress.policy` alone does not authorize or enable network egress (`IPAddressDeny=any` still blocks all traffic). You must first configure and confirm an **independently enforced** restriction to the fixed `example.com` HTTPS endpoint (TCP 443) including DNS (reviewed resolver IP or pinned endpoint), with **no arbitrary egress** (never `IPAddressAllow=any`, never `0.0.0.0/0`):

```bash
# 1. Configure and confirm an independently enforced host firewall (e.g. nftables) allowing ONLY:
#    - Outbound TCP 443 to the reviewed fixed example.com IP(s)/CIDR(s)
#    - Outbound DNS (UDP/TCP 53) ONLY to the reviewed host DNS resolver (or omit DNS if pinned)
#    - Deny all other egress (no arbitrary egress).
# 2. Create a dedicated systemd drop-in matching those exact reviewed IPs/CIDRs (never IPAddressAllow=any)
sudo install -d -o root -g root -m 0755 /etc/systemd/system/nexus-host-publicReplay.service.d
# Write /etc/systemd/system/nexus-host-publicReplay.service.d/egress.conf with explicit:
#   [Service]
#   IPAddressAllow=<reviewed-example.com-cidr> <reviewed-dns-resolver-ip>

# 3. Only after confirming the independent firewall and drop-in rules are active, create the policy marker
sudo install -d -o root -g root -m 0755 /etc/nexus-host
sudo install -o root -g root -m 0644 /dev/null /etc/nexus-host/public-replay-egress.policy

# 4. Reload, invoke explicitly, and inspect sanitized journal output
sudo systemctl daemon-reload
sudo systemctl start nexus-host-publicReplay.service
sudo journalctl -u nexus-host-publicReplay.service -n 20 --no-pager -o cat
```
