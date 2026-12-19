# Chrome execution boundary

## Current host

Standalone Chrome 158.0.8127.88 passed headless execution as UID 1000.
The native probe verified six of six renderers with NoNewPrivs 1 and
seccomp mode 2. See PROGRESS.md for separate service acceptance.

## Earlier nested execution evidence

The standalone column comes from the operator. The nested column comes
from the Codex-launched Antigravity shell in logs/nested.txt under
.nexus/runtime. Namespace IDs describe these processes at capture time.

| Check | Standalone | Nested |
| --- | --- | --- |
| AppArmor | unconfined | local-bwrap (unconfined) |
| NoNewPrivs | 0 | 1 |
| Seccomp mode / filters | 0 / 0 | 2 / 3 |
| User namespace | 4026531837 | 4026532724 |
| PID namespace | 4026531836 | 4026532728 |
| Network namespace | 4026531833 | 4026532733 |
| Chrome | 0, HTML | 133 with default home, 134 with writable home |

Both nested capability masks are zero. UID and GID maps each contain
`1000 1000 1`. The Chrome mount is ro,nosuid,nodev,relatime. The default
home produced desktop-file errors and a Crashpad database failure. The
private-home trace shows clone(CLONE_NEWUSER | SIGCHLD) returning ENOSYS
immediately before SIGABRT in process 37 (writable-run2.strace, lines 69–70).
The trace cannot assign the denial to a specific filter. The Codex shell
itself showed one seccomp filter. Playwright uses chromiumSandbox true
and a debugging pipe. Its stderr independently records credentials.cc:131.

Linux [seccomp](https://man7.org/linux/man-pages/man2/seccomp.2.html)
can return an errno for a filtered call. Both nosuid and NoNewPrivs
prevent setuid elevation under [execve](https://man7.org/linux/man-pages/man2/execve.2.html).

## Authorized worker

The [deployment guide](worker/deploy/README.md) covers the offline release
and five fixed operations. Deployment needs a trusted host operator or an
approved restricted launcher. This session has neither a host connection
nor permission to start processes outside the managed sandbox.

Each host-owned service supplies a fixed grant and matching request.
The supervisor and worker check the grant independently. Only the
supervisor holds the request and reply pipes. The host does not execute
commands from the checkout. No agent receives a host shell or access to
service management. Never grant access to a personal browser or profile.

1. Run sandboxProbe. Require Chrome's positive sandbox page and Linux
   renderer checks. A failed or unavailable probe blocks browser operations.
2. Run fixtureReplay in the private network. Require a verified extraction,
   a passing assertion and matching raw and compact output.
3. Run benchmark and browserStages. Keep only the numeric results and
   success indicators. Compare timing definitions in BENCHMARKS.md.
4. Leave publicReplay disabled until the operator enforces the separate
   egress policy. Only the fixed example.com document is in scope.

All operations are anonymous. Credentials and secret handles are outside
this grant. No resolver or secret store is connected. Additional sites,
authentication or operations require a separate authorization and review.
