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
- First run is due immediately; after each run the next is scheduled
  from *now*, so downtime causes one run, never a catch-up storm.
- `run-due` executes each due job once as `nexus replay <file> --compact`
  (plus `--profile` when set), persists state after every job, prints one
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
  it. `changeCount`/`lastChangeUnix` in `schedule list` count committed
  changes only.
- Cost honesty: every probe is a fresh process, so it pays cold Chrome
  start (~2.4–3.0s measured on the dev VM). Watch intervals under a
  minute are wasteful until a resident/bridge watch mode exists.
