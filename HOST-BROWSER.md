# Host execution

Production uses a dedicated sandboxed Chrome process over private pipes.
Check the current machine with `bin/nexus --sandbox-probe`. If nested
namespaces prevent startup, use an operator-approved host environment.
Keep the Chrome sandbox, OS isolation and the fixed systemd grants intact.

The native service definitions live under native/deploy. Legacy JS worker
files are kept for the deployment regression suite. Host installers check
the approved local archive and the installed system state. A fresh checkout
contains neither that archive nor the authorized host rollback state.
Do not substitute unknown binaries or relax digest or ownership checks.
