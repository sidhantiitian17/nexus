# Sign-in, several-page forms and 8 tasks at once (24 Dec 2026, exploratory)

Local pages only, one 4-core machine, release build, pinned Chrome 159. No real
site, no https. Re-run: `reports/blind-forms-proof.py a|b` and
`reports/parallel-scale-bench.py` (both need the test approver).

## Made-up pages, driven by labels only, judged by the server
Set a was written and run first. Set b was written at the same time and run
only after set a's fix, so its first number is the honest one.

| | before | after |
|---|---|---|
| set a (10 pages) | 9, one order sent twice | 10 |
| set b (10 pages) | 4 on its first run | 8 (no longer unseen) |

No wrong or double sends and no secret in any answer in the last runs. In the
first run of set b the test driver itself sent two forms before it had placed
every answer; it now only moves on until everything is placed. That change
alone accounts for `b9`; the fixes below for `b3`, `b6` and `b7`.

Fixed:
- IDLE-SERVE-01: with a permission, what a page asked for between two commands
  waited until the next command, so a slow order looked unsent. It is now
  answered at once, by the same rules (JSONL and MCP).
- ROUTER-WAIT-01: a click in an app with its own router waited 5 s.
  A form that the permission refuses now says so in 0.7 s, not 5.6 s.
- LABEL-CELL-01: old table forms and `<input type=submit>` had no label.
- FILL-MASK-01: a phone field that adds its own spaces was called a failure.
  The answer now carries `regroupedByPage`. Points and commas still fail.

Open:
- A form in a frame from another origin is not seen at all (`b2`).
- A choice whose real box is invisible and only its label shows (`b8`).

## Tasks at once (`--warm-reuse`, 50 ms server delay, 48 form tasks)
| at once | tasks/s | CPU s per task | peak memory (PSS) |
|---|---|---|---|
| 1 | 2.6 | 0.50 | 380 MB |
| 2 | 4.2 | 0.54 | 490 MB |
| 4 | 5.7 | 0.59 | 774 MB |
| 8 | 5.3 | 0.73 | 1261 MB |

Every task succeeded; nothing leaked from one task to another. On 4 cores,
8 at once is no faster than 4: each worker is a whole Chrome, and the
processor is full. The next step is many contexts in one Chrome, not done.

PARALLEL-SCALE-01: with the default `--per-origin 2`, `--jobs 8` on one site
started 8 Chromes though 2 could work. Now 2: 1292 to 488 MB, 16.9 to 11.5
CPU s, 6.7 to 5.3 s (24 tasks, one run each). Sign-in tasks also no longer
start a second, unusable worker each (24 to 12); that saved no time.
