# Lane: a learned form task without a browser

Status: experiment, not merged. Kill criteria below were committed before any lane code existed (23 Dec 2026).

Idea: Chrome does a form task once. Nexus reads the same page by itself, without a browser, and builds the request that
it would send. Only if that explains everything Chrome really sent is the task saved. Later runs need no Chrome.

## Kill criteria

Same tasks on local made-up pages, release build, Chrome 159 as the comparison:

1. Peak PSS of a lane run is over 30 MB, or less than 10 times below Chrome's: drop the lane.
2. One wrong answer or wrong effect on a trap page: drop it until fixed. Traps: page changed, script changed, field made
   by script, page drawn by script, login wall, challenge page, expired token, error page with status 200, foreign
   redirect. Stopping is right; before a send it may move up to Chrome, after a send never.
3. One double send in 50 runs that are killed at random moments and then repeated with the same key: drop it.
4. Not faster than a warm Chrome on the same task: no claim about speed.
5. Under 30 % of the user's real tasks can run without Chrome: only an extra, not the main road. Needs real sites.

## Result, 23 Dec 2026 (exploratory, one machine, local made-up site)

Same form task, release build, 30 runs each, repeated twice:

| | Lane (a new process each time) | Chrome 159 (already warm) |
|---|---|---|
| Time p50 / p95 | 6 / 7 ms | 117 / 121 ms |
| Peak memory | 8.1 MB (RSS, so PSS is not higher) | 414 MB (PSS of the process tree) |
| Right | 30 / 30 | 30 / 30 |

Chrome's time includes the engine's own waits after a click.

1. Memory: kept, 51 times below Chrome.
2. Traps: kept. All seven stops before the send happen with nothing sent; all three after it say that the outcome is
   unknown and are not sent again. Five page kinds are refused while learning: a script that adds a field, changes a
   value, draws the form, sets a cookie, or sends by itself.
3. Kill and repeat: kept, 0 double sends in 50 runs, 36 to 42 of them really killed, 21 after the send.
4. Speed: kept for this task.
5. Real tasks: **not measured**. No real site has been tried.

Six guards switched off one at a time (page shape, run key, answer check, unknown outcome, comparison with Chrome,
script cookies): the tests catch each one. The lane code was written before its tests.

## Smaller still

| Try | Before | After | Kept |
|---|---|---|---|
| Keep only fields, scripts and the wanted text (3 MB page, 20,000 rows) | 57 MB, 81 ms | 28 MB, 64 ms | yes |
| Store each element name once | 28 MB | 23.5 MB | yes |
| Feed the parser in pieces | 23.5 MB | 21.7 MB, 61 ms | yes |
| Lane alone instead of all of Nexus (measured, not built) | 13.4 MB program, 8 MB peak | 1.3 MB program, 3 MB peak | next |

The first three were measured with `examples/lane-probe.rs`, which only reads a page. The last one lacks the permission
and journal code, so the real number will be higher. Not tried yet: reusing connections, asking whether the page changed,
a page's own JSON endpoint, and signing a workflow so that a strong machine can learn for a weak one. A saved workflow
holds blanks, not the sample values, but it is not signed.

## Limits

- http only, no TLS; no uploads, passwords, radio buttons or logins.
- A script that behaves differently only for some values can escape two samples. A form that does something on a plain
  GET needs no key. A check without a blank can match a page that says nothing about this run: use one.
- Other systems, by reading the code, nothing built: `lane.rs` has no Linux-only call. The rest of Nexus is one program
  with Unix-only parts (Chrome's pipe, dropping rights, file locks and modes, `/proc`), so the lane must become a crate of
  its own first. Then ARM Linux and Android need their C toolchain for `ring`, and Windows needs a journal and permission
  file without Unix file calls. Mac is closest, but has no `/proc`.
