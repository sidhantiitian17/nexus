# LOOP-01 — Frontier/worker generation loop

End-goal component 9: the frontier model is the brain, cheap workers
generate, the frontier observes and corrects — without paying
frontier tokens for every draft.

## How it works

```
frontier ── brief + acceptance checks ──▶ worker (command / model / browser)
                                            │ draft
                                            ▼
frontier ◀── verdict (pass | failure codes) ── deterministic verifier
frontier ── failure codes only ──▶ worker (correction round)
```

- The frontier emits a short brief per subtask plus machine-readable
  acceptance checks. It never reads drafts — only verdicts.
- The verifier is pure code (`frontier::verify`), not a model
  opinion: same artifact + same checks ⇒ same verdict.
- Correction rounds carry only failure codes+details back to the
  worker. Rounds are bounded per subtask.
- Frontier byte cost scales with briefs+verdicts, not artifact size
  (measured: 405B total for 1KB, 10KB and 100KB artifacts alike).

## Safety properties (structural)

- A failing artifact is never accepted. Rounds exhausted ⇒ subtask
  FAILED, assembled output withheld (fail-closed).
- Identical resubmission is detected by SHA-256 and fails fast
  (`LOOP_NO_PROGRESS`) instead of burning the round budget.
- Total worker output bytes are capped by `maxWorkerBytes`;
  exceeding it stops the loop (`BUDGET_EXCEEDED`, later subtasks
  `SKIPPED`) with accepted partial work preserved in the report.
- Worker errors, timeouts and oversized output are recorded as
  `WORKER_ERROR`, never treated as passes.
- With `--ledger`, every subtask is claimed on the swarm ledger
  before any worker runs; a claim conflict refuses the whole run
  (`LOOP_CLAIMED_ELSEWHERE`). RESULT/FAIL notes are posted per
  subtask and claims released afterwards.

## CLI

```
nexus loop demo
nexus loop run <spec.json> [--out <file>] [--ledger]
```

Exit codes: 0 = complete, 1 = incomplete (report says why), 2 =
invalid spec/usage. `--out` writes the assembled artifact (0600,
symlink refused) only when the run is complete.

## Spec format

```json
{
  "goal": "quarterly report",
  "frontierId": "frontier-1",
  "maxWorkerBytes": 500000,
  "workerArgv": ["python3", "worker.py"],
  "workerTimeoutMs": 60000,
  "maxArtifactBytes": 1000000,
  "subtasks": [
    {
      "id": "summary",
      "brief": "Write the executive summary.",
      "maxRounds": 3,
      "acceptance": {
        "headings": ["Summary"],
        "containsAll": ["revenue"],
        "containsNone": ["TODO", "Lorem"],
        "minBytes": 500,
        "maxBytes": 20000
      }
    }
  ]
}
```

## Worker contract

The worker command receives one JSON object on stdin:

```json
{"goal": "...", "subtaskId": "summary", "brief": "...", "round": 2,
 "failures": [{"code": "MISSING_HEADING", "detail": "..."}]}
```

and writes the artifact text to stdout. Exit non-zero, timeout, or
output over `maxArtifactBytes` ⇒ `WORKER_ERROR`. No shell is
involved; argv is executed directly.

Acceptance checks: `containsAll`, `containsNone`, `headings`
(markdown heading lines, case-insensitive), `minBytes`, `maxBytes`
(0 = unbounded). Failure codes: `EMPTY`, `TOO_SHORT`, `TOO_LONG`,
`MISSING_TEXT`, `FORBIDDEN_TEXT`, `MISSING_HEADING`.

## Accounting

Every report carries exact byte accounting:

- `frontierOutBytes` — serialized work requests (briefs+feedback)
- `frontierInBytes` — serialized verdicts (drafts are never read)
- `workerOutBytes`, `workerCalls`, `totalRounds`
- `finalBytes` — assembled size; the frontier pays this only if it
  chooses to read the final once for synthesis
- `frontierSoloOutBytes` — what frontier-solo generation would emit

## Honest limits

- Acceptance checks are structural (presence/absence/size/headings),
  not semantic quality. A worker can satisfy every check with
  shallow content; semantic judgement still needs a model or human.
  The verifier guarantees the declared contract, nothing more.
- The browser worker (Gemini-in-Nexus generation) is not wired yet;
  v1 workers are external commands. The engine integration is the
  next step: worker = Nexus browser session, frontier = caller.
- Subtasks run sequentially in v1. Parallel workers are possible
  through the ledger claim design but not implemented here.
- For tiny artifacts the loop overhead (~400B) exceeds solo
  generation; the economics win grows with artifact size and round
  count (see reports/LOOP-01.md measurements).
