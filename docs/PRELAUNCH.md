# Nexus prelaunch (warm start)

Chrome process startup is the dominant cold cost (measured ~1.6–2.2s
of a ~1.9s cold navigate on the reference VM). `--prelaunch` overlaps
that cost with client think time: the browser is spawned at process
start and CDP session init runs on a background thread, so the first
browser operation adopts an already-warm Chrome instead of paying the
full cold launch inline.

```sh
nexus --jsonl --prelaunch
nexus --jsonl --prelaunch --profile gemini
nexus bridge --profile gemini --bundle <approved-bundle-id> --prelaunch
nexus replay task.jsonl --allow-unsigned --prelaunch
```

- Allowed modes: JSONL, interactive, bridge, replay. Refused (exit 2)
  with `--worker`, `--sandbox-probe`, and `--fixture-api` (the fixture
  grant carries no browser authority, so a launch would be waste).
- `ping` reports `"prelaunch": "off" | "pending" | "ready" | "failed"`
  plus the existing `warm` and `coldStartMs` fields. Ping never
  blocks on the launch; it adopts the result opportunistically.
- Semantics are unchanged when the launch is still running: the first
  browser op waits for it within its own timeout. If the op deadline
  expires first, the op fails with `TIMEOUT` and the launch keeps
  running in the background for the next op. A failed launch surfaces
  once as `BROWSER_LAUNCH_FAILED`; the next op retries inline, exactly
  like the non-prelaunch path.
- The Chrome process is forked on the main thread (it arms
  `PR_SET_PDEATHSIG` against the forking thread; forking from the
  short-lived init thread would kill the browser when that thread
  exits). Only CDP init runs in the background.
- Exit while a launch is pending does not block and does not leak:
  the pending Chrome is closed by a reaper thread when the launch
  settles, and process exit still triggers Chrome's parent-death
  signal plus pipe-EOF self-exit.
- Cost: a Chrome process exists from process start even if no browser
  op ever arrives (ping-only sessions pay memory, not latency). Leave
  `--prelaunch` off for short-lived probe scripts.

Measured (PRELAUNCH-01, reference VM, Chrome 159, interleaved fresh
processes, local fixture): baseline cold navigate median 1908ms;
`--prelaunch` with immediate navigate 1839ms (parity, adoption waits);
`--prelaunch` with 3s think gap 42ms (launch fully hidden). The launch
itself is not faster (`coldStartMs` 1559–2218ms); it is moved off the
critical path.
