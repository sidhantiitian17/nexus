# Lane: a learned form task without a browser

Status: experiment. Kill criteria below were committed before any lane code existed (23 Dec 2026).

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
