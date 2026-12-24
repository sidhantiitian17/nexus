# Nexus scheduler (persistent watch jobs)

Jobs survive restarts. A job is a replay file plus an interval; Nexus
stores them owner-only in `$NEXUS_HOME/schedules.json`
(default `~/.nexus/schedules.json`, 0600 file / 0700 dir, atomic writes,
symlinks refused, corrupt store fails closed and is never auto-reset).

```sh
nexus schedule add price-watch --every 5m --file ./watch.jsonl
nexus schedule add gemini-digest --every 1d --file ./digest.jsonl --profile gemini
nexus schedule list
nexus schedule remove price-watch
nexus schedule run-due
```

- Intervals: `60`, `60s`, `5m`, `2h`, `1d` (bounded 10s..30d).
- First run is due immediately. Slots stay on a phase grid anchored
  at add time: downtime causes one run (never a catch-up storm),
  `missedSlots` counts every skipped slot including batch delay and
  execution duration, and the next slot is the first grid slot after
  the run finishes. A failed run retries after at most 60s instead
  of waiting a full interval.
- `run-due` executes each due job once as
  `nexus replay <file> --allow-unsigned --compact` (plus `--profile`
  when set; the store pins the file's hash at `schedule add`, and a
  file changed later is refused), persists state after every job, prints one
  JSON line per job (`ok`, `ms`, `outputBytes`, `nextRunUnix`), and exits
  non-zero if any job failed. Replay files are stored as absolute paths,
  so `run-due` works from any working directory.
- Triggering is deliberately external and boring: call `run-due` from
  cron, a systemd timer, or the bridge host's own scheduler, e.g.
  `* * * * * /path/to/nexus schedule run-due >> ~/.nexus/schedule.log 2>&1`.
  Nexus does not install a daemon or modify your crontab.
- A scheduled job has exactly the authority of its replay file (and its
  profile, if any). Review replay files like code: they can click, fill,
  and submit on signed-in sites.

## Watch jobs (condition triggers)

```sh
nexus schedule add price-watch --every 5m --file ./probe.jsonl --on-change ./alert.jsonl
nexus schedule add price-watch --every 5m --file ./probe.jsonl --watch   # report only
```

- The probe replay's compact output is SHA-256 hashed each run (volatile
  timing fields stripped). Make the probe end with `extract` of the value
  you watch — that extraction is what the hash sees.
- First successful probe sets the baseline (`baseline:true`,
  `changed:false`) and never fires the action. Later runs report
  `changed:true/false`; on a change the `--on-change` replay runs (same
  profile) and the result carries `actionRan`/`actionOk`/
  `actionOutputBytes`.
- A failed probe reports `changed:null`, keeps the old hash, and exits
  non-zero. A failed action leaves the hash uncommitted, so the next
  probe re-detects the change and retries the action instead of dropping
  it — after a bounded 60s retry, not a full interval.
  `changeCount`/`lastChangeUnix` in `schedule list` count committed
  changes only.
- Cost honesty: every probe is a fresh process, so it pays cold Chrome
  start (~2.4–3.0s measured on the dev VM). Watch intervals under a
  minute are wasteful until a resident/bridge watch mode exists.

## Concurrency: store lock (SCHED-LOCK-01)

- `add`, `remove`, and `run-due` hold an exclusive lock on
  `schedules.json.lock` (0600, symlinks refused) from load through
  save. Two overlapping `run-due` invocations can no longer both see
  the same job due and fire it twice — measured before the fix:
  4 jobs, 8 executions.
- A `run-due` that finds the lock held reports
  `{"due":0,"ran":0,"locked":true,"lockPid":...,"lockAgeSecs":...}`
  and exits 0: for cron this is a normal overlap, the other process
  owns the batch, nothing is lost. A holder older than 1h is
  reported `stale:true` with exit 2 so a hung batch cannot starve
  jobs silently. Replay children are killed after
  `NEXUS_SCHEDULE_REPLAY_TIMEOUT_SECS` (default 3600).
  `add`/`remove` instead fail with `SCHEDULE_LOCKED` (exit 2) so a
  user's change is never silently dropped; retry once the batch
  finishes.
- `list` takes no lock: store writes are atomic renames, so a reader
  always sees a consistent snapshot.
- The lock is an OS `flock` on an open file descriptor, released
  automatically when the holder exits or is killed — a crashed
  `run-due` leaves no stale lock. Crash semantics are unchanged
  (state persists after each job); a job in flight at the moment of
  a crash may fire once more on the next `run-due`, which is the
  documented at-least-once boundary for that single job.
- Honest limit: `flock` is advisory. A process that writes
  `schedules.json` without taking the lock can still race; the
  store's load-time validation catches malformed results, not
  well-formed forgeries — that gap is closed by SCHED-AUTH-01
  below for anything that does not also hold the state key.")

## Store authentication (SCHED-AUTH-01)

- Every `save` MACs the jobs with the state key (`state.key`
  beside the store, 0600, the same key as the ledger chain in
  STATE-AUTH-01); `load` verifies before any job can fire. A
  hand-edited store cannot redirect a job to a different replay
  file or make it due now: tampering fails closed with
  `SCHEDULE_STORE_CORRUPT`, including on `run-due` (nothing fires).
- A legacy store without a MAC loads once only when no state key
  was ever created, and is authenticated on the next save.
  Stripping the MAC while a key exists, or a present MAC with a
  missing/unusable key, fails closed, never downgrades.
- Replay and on-change file *content* is SHA-256 pinned at add
  time (inside the MAC) and verified before firing: editing a
  replay file makes the job refuse with
  `SCHEDULE_REPLAY_CHANGED` until it is removed and re-added.
  Review replay files like code — now the reviewed bytes are the
  bytes that run.
- Honest limit: a writer who reads the 0600 key can recompute a
  MAC. Supervisor-uid key custody remains the stronger deployment
  step.

## Exactly-once semantics (SCHED-EXACT-01)

- The attempt marker is persisted (fsync file + directory) before
  a job executes and the completion — including the watch hash
  commit — is persisted before `ok` is reported. A persist failure
  (`SCHEDULE_PERSIST_FAILED`, exit 2) fires nothing new and never
  reports silent success.
- Every slot carries a deterministic idempotency key, reported as
  `attemptKey` and passed to the replay as
  `--idempotency-key <attemptKey>` plus env
  `NEXUS_SCHEDULE_ATTEMPT_ID`, so effect steps pass the
  replay guard (watch actions get a key binding the
  new probe hash). A crash after the effect refires the same slot
  with the same key and `interrupted:true`: effects honouring the
  key apply exactly once. Effects that ignore it remain honestly
  at-least-once — exactly-once for arbitrary side effects is not
  claimable.
- Interrupted attempts are capped at 3 per slot; then the job is
  quarantined (`quarantined:true`, skipped, batch proceeds)
  instead of head-of-line blocking every later job forever.
  Remove and re-add to clear quarantine.
- Clock jumps: a persisted high-water mark (MAC-covered) rebases
  the schedule after a backward jump beyond 60s, preserving
  remaining intervals, so a forward jump later corrected does not
  starve jobs. Forward movement fires due jobs once with
  `missedSlots` counted.

## Armed deadlines (in-process, Bet 9 scheduler hook)

`deadline_run` blocks the engine until T. `deadline_arm` does not: it
takes a `deadline_compile` digest, starts one background thread and
returns at once with an `armId`.

```jsonl
{"id":1,"op":"deadline_compile","plan":{...}}
{"id":2,"op":"deadline_arm","digest":"<sha256>"}
{"id":3,"op":"deadline_status","armId":"arm-1-9f3a01bc"}
{"id":4,"op":"deadline_cancel","armId":"arm-1-9f3a01bc"}
```

- `deadline_status` returns `state`: `pending`, `fired`, `guard_failed`,
  `missed` (T + margin passed, or the wire window ended), `cancelled` or
  `error`, with the same report fields as `deadline_run` once settled.
- Clock trigger (default): the thread sleeps on the wall clock until 3 s
  before T, then hands over to the `deadline_run` path (clock probe,
  live guards, precise fire), so the offset is measured near T.
- Wire-first trigger (`"trigger":{"kind":"ws","url":"ws://127.0.0.1:P/feed",
  "match":[{"field":"/type","equals":"signal"},{"field":"/seq","gte":10}]}`):
  fires on the first text frame (fragmented messages are joined) whose
  JSON matches every clause (`equals`, `gte`, `lte`), and only after the
  plan's live-state guards pass. One matching frame is judged once: a
  failed guard is terminal (`guard_failed`). The window ends at
  T + margin (`missed`). Loopback `ws://` only, like the plan target.
- HTTP-stream triggers (`"kind":"sse"` or `"kind":"ndjson"`, same
  `url` + `match` shape, `http://127.0.0.1:P/feed`): a plain HTTP/1.1
  GET to a loopback stream, chunked or close-delimited. `sse` needs
  `200` + `text/event-stream` and judges each event (its `data:` lines
  joined with `\n`; comments and other fields ignored); `ndjson` judges
  each non-blank line. Same clauses, same guard-before-fire rule, same
  window and states as `ws`; `framesSeen` counts messages. Lines are
  capped at 64 KiB (`TRIGGER_PROTOCOL`, never a match); a stream that
  ends first is `TRIGGER_STREAM_CLOSED`; compressed or non-chunked
  transfer encodings are refused (`TRIGGER_HANDSHAKE_FAILED`).
- Bounds: at most 16 pending arms per process (`DEADLINE_ARM_LIMIT`),
  T within 24 h (checked by `deadline_compile`).
- `deadline_cancel` before the fire has zero effects; it waits up to 3 s
  for the thread to confirm and reports `cancelled: true` only then.
  After a fire it reports the fired state with `cancelled: false`.
- Process exit: pending arms never fire. Arms are not persisted through
  this scheduler store on purpose: `run-due` is cron-driven on a
  ≥10 s grid with no resident process to hold a sub-millisecond timer,
  and re-arming after a crash could fire a plan whose outcome before
  the crash is unknown (breaking exactly-once). A restart must re-arm
  explicitly.

### Wire-trigger latency (release, loopback, 50 runs each)

```sh
cd native
cargo test --release --locked --bin nexus trigger_latency_bench -- --ignored --nocapture
```

Measured 2026-12-21 on the 4-vCPU dev VM (commit on branch
`claude/w4-deadline-stream`). "arrival->fire" is the client-side
`triggerLatencyUs` (socket read of the matching message to the fire
request written, including the live guard GET); "send->arrival" is the
fixture server's clock from writing the matching message to receiving
the fire POST.

| trigger | arrival->fire p50 | p95 | send->arrival p50 | p95 |
|---|---|---|---|---|
| ws     | 290 µs | 492 µs | 410 µs | 768 µs |
| sse    | 281 µs | 448 µs | 410 µs | 628 µs |
| ndjson | 283 µs | 639 µs | 384 µs | 973 µs |

All three are dominated by the guard round-trip; the framing layer adds
no measurable difference. Loopback only: real-network numbers will add
the feed's and target's RTT.
