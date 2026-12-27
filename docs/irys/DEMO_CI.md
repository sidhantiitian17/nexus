# IRYS Demo CI Gate (`scripts/irys-demo-ci.mjs`)

Dedicated, fail-closed CI gate verifying `scripts/irys-demo.mjs` end to end
with sandboxed Chrome across 3 consecutive runs, without modifying the
existing `gate` job in `.github/workflows/ci.yml`, `scripts/gate.sh`, or
`scripts/irys-demo.mjs`.

## Files Added / Changed

- Added [scripts/irys-demo-ci.mjs](../../scripts/irys-demo-ci.mjs): fail-closed
  wrapper that executes `node scripts/irys-demo.mjs <binary> --json` 3
  consecutive times with an isolated `0700` `TMPDIR` and detached process
  group per run.
- Added [test/irys-demo-ci.test.js](../../test/irys-demo-ci.test.js): Node
  built-in test suite covering missing gate/wrapper/binary, malformed output
  and missing/extra stages, wrong intermediate blocking states, final `false`
  / non-converged states, restart mismatches, leaked temp state and leaked
  subprocesses, nondeterministic cross-run drift vs `elapsedMs`-only drift,
  and subprocess non-zero exit / timeout.
- Updated [.github/workflows/ci.yml](../../.github/workflows/ci.yml): added a
  separate `irys-demo` job using the same pinned `docker build -t nexus-gate .`
  image and blob-verified Playwright seccomp profile
  (`fddc05fb520affb145404e6f6f647ca96af8087d`) as the existing `gate` job,
  running
  `bash scripts/check-chrome.sh && node --test test/irys-demo-ci.test.js && node scripts/irys-demo-ci.mjs native/target/release/nexus`
  with Chrome sandbox enabled. The existing `gate` job is unchanged.

## Wrapper Invariants (Fail-Closed)

Each of the 3 runs must satisfy:

1. Exit code `0`, no signal termination, within `180000` ms timeout and
   `4 MiB` output cap.
2. Strict single-JSON-object stdout with `ok: true`, `stepsPassed: 13`,
   `stepsTotal: 13`, `isolatedHomeMode: "0700"`, `syntheticFixtures: true`,
   `syntheticSeededEvidence: true`, finite non-negative `elapsedMs`, and the
   exact 13 stage keys.
3. Intermediate blocking and refusal codes across all 13 stages:
   `browserExtraction`, `syntheticEvidenceSeed`, `readOnlySession`,
   `pinnedWritersAndClaims`, `evidenceAndCorroboration`,
   `disputeAndMidRestart`, `docRevisionCoverage`, `protectedSignals`,
   `iterationControlAndCarryForward`, `convergenceAndSynthesisReady`,
   `finalRestartPersistence`, `visualizeExports`,
   `memoryRestartIsolationForget`.
4. Final converged/ready state and mid/final restart persistence parity
   (`noteCount >= midRestartNoteCount`, `headSeq >= midRestartHeadSeq`,
   `pagedSeqsCount === noteCount`, `docRevision === 2`,
   `docEvidenceVerified === true`, `signalsResolved === 3`,
   `signalsExpired === 1`, `disputeAuditResolved === 1`,
   `iterationRunState === "STOPPED"`, `iterationStopReason === "CONVERGED"`,
   `synthesisStatus === "READY"`).
5. Subprocess cleanup verified via `/proc` (process group match and `TMPDIR`
   reference scan) and temp state cleanup verified (per-run `TMPDIR` empty
   before wrapper removes it). On timeout/failure/leak, the wrapper kills the
   process group and any matching subprocesses and exits non-zero.
6. Normalized reproducibility across all 3 runs: only `elapsedMs` is omitted;
   canonical key-sorted JSON must match identically across runs 1, 2, and 3.

## Red / Green Verification Results

### 1. Test-First Red Baseline

Command:

```sh
umask 022 && node --test test/irys-demo-ci.test.js
```

Result: **9 tests, 0 pass, 9 fail** (exit 1, `172.0ms`):

- `CI workflow defines dedicated irys-demo gate with pinned Chrome Docker build and checked seccomp` — failed (`missing dedicated irys-demo job in .github/workflows/ci.yml`).
- Remaining 8 tests — failed (`missing scripts/irys-demo-ci.mjs wrapper`).

### 2. Intermediate Test Run

After adding `scripts/irys-demo-ci.mjs` and the `irys-demo` job:

- **23 tests, 20 pass, 3 fail** (`test/irys-demo-ci.test.js` + `test/gate-scripts.test.js`):
  - Comment wording in `irys-demo` matched the `--no-sandbox` regex guard.
  - Two cleanup assertions used raw `process.kill(pid, 0)`, which still
    succeeds for already-terminated zombie (`Z`) grandchildren awaiting PID 1
    reaping in the container PID namespace.
- Reworded the workflow comment (without changing behavior) and updated the
  test helper to verify PID is either `ESRCH` or state `Z` (never alive).

### 3. Green Unit Suite

Command:

```sh
umask 022 && node --test test/irys-demo-ci.test.js test/gate-scripts.test.js
```

Result: **23 tests, 23 pass, 0 fail** (exit 0, `3663.2ms`):

- `test/irys-demo-ci.test.js`: **9/9 pass**
- `test/gate-scripts.test.js`: **14/14 pass**

### 4. Local Host Real-Binary Verification (3x Sandboxed Chrome)

Environment:

- Node: `v24.22.3`
- `umask`: `022`
- Binary: `../nexus-integration/native/target/release/nexus`
- Chrome: `/opt/.devin/chrome/chrome/linux-156.0.8078.47/chrome-linux64/chrome`
  (sandbox enabled)

Command:

```sh
umask 022 && NEXUS_CHROME_PATH=/opt/.devin/chrome/chrome/linux-156.0.8078.47/chrome-linux64/chrome node scripts/irys-demo-ci.mjs ../nexus-integration/native/target/release/nexus
```

Result (exit 0):

```json
{
  "ok": true,
  "runsCompleted": 3,
  "requiredRuns": 3,
  "reproducible": true,
  "cleanupVerified": true,
  "stepsTotal": 13,
  "binaryPath": "../nexus-integration/native/target/release/nexus",
  "nodeVersion": "24.22.3",
  "notes": 28,
  "headSeq": 28,
  "perRunElapsedMs": [
    1815,
    1878,
    2091
  ],
  "elapsedMsTotal": 6371,
  "normalizedDigestSha256": "333783ae751eed8d51993590337f7ecd2d243fe0768f8bf205e068131455c2dd"
}
```

### 5. Follow-Up: Run `node --test test/irys-demo-ci.test.js` in `irys-demo` Job

- Tightened [test/irys-demo-ci.test.js](../../test/irys-demo-ci.test.js) so the
  workflow test strips comment lines, extracts the `sh -c '...'` command from
  `docker run --rm --security-opt "seccomp=$profile" nexus-gate`, rejects `;`
  and `|`, and requires `&&`-chained `bash scripts/check-chrome.sh`,
  `node --test test/irys-demo-ci.test.js`, and
  `node scripts/irys-demo-ci.mjs native/target/release/nexus`.
- **Red** (`node --test test/irys-demo-ci.test.js`, Node `v24.22.3`): **9 tests,
  8 pass, 1 fail** (`3455.3ms`) — failed on
  `irys-demo job must run node --test test/irys-demo-ci.test.js`.
- Added `node --test test/irys-demo-ci.test.js &&` inside the `irys-demo` job
  only in [.github/workflows/ci.yml](../../.github/workflows/ci.yml). Existing
  `gate` job unchanged.
- **Green** (`node --test test/irys-demo-ci.test.js test/gate-scripts.test.js`,
  Node `v24.22.3`): **23 tests, 23 pass, 0 fail** (`3960.5ms`):
  `test/irys-demo-ci.test.js` 9/9, `test/gate-scripts.test.js` 14/14.
- **Dockerfile compatibility** (static inspection; no `Dockerfile` changes,
  no local `docker build` run): compatible as-is. `node:24-bookworm-slim`
  provides Node 24, `bash`, and `/proc`; no `.dockerignore` exists, so
  `COPY . .` includes `.github/workflows/ci.yml`, `test/irys-demo-ci.test.js`,
  `scripts/irys-demo-ci.mjs`, `scripts/irys-demo.mjs`, and
  `scripts/check-chrome.sh` under `WORKDIR /nexus`; `native/target/release/nexus`
  is built in-image; `USER gate` owns `/nexus` and writes temp fixtures only
  under `os.tmpdir()`; `test/irys-demo-ci.test.js` uses only Node built-ins.
