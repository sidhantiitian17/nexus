# Native A/B/C benchmark

A is the original engine. B uses the unchanged Browse helpers through the
guarded adapter. C uses those same helpers with per-world installation and
fewer protocol round trips. The flags and frozen sources are described in
[UPSTREAM.md](../UPSTREAM.md). This is a component comparison. The stock
Browse workflow is measured in the [separate isolated stock run](STOCK.md).

Chrome 158.0.8127.88, Linux x86-64, disposable profiles and private CDP pipes.
Three warm clients ran in rotating order on the same six-control local form.
Times cover sending a command through parsing the response. The workflow
includes fill, click, an event-driven wait, and readback of the submitted
value. The page adds a 20 ms timer after submit. Correctness assertions run
outside the timer. First initialization is excluded from the warm samples.

## Latency in milliseconds

Each warm row shows P50 / P95 / P99 / P99.9 over 1000 valid observations.
P99.9 has little statistical support at this sample size. Cold navigation
includes client and browser startup through the fixture title, with only
three samples. A dash indicates an unmeasured tail. Targets apply to medians.

| Operation | A | B | C | Target | C meets target |
| --- | --- | --- | --- | --- | --- |
| Cold navigation | 872.493 / — / — / — | 1387.591 / — / — / — | 1042.519 / — / — / — | < 500 | No |
| Text extraction | 1.417 / 1.571 / 1.668 / 1.813 | 1.397 / 1.554 / 1.627 / 2.728 | 1.443 / 1.593 / 1.708 / 3.026 | < 0.4 | No |
| Semantic discovery | 5.92 / 6.608 / 6.87 / 7.759 | 11.876 / 13.649 / 14.987 / 15.809 | 4.464 / 5.121 / 5.591 / 7.44 | < 1 | No |
| Unchanged delta | 5.966 / 6.576 / 6.948 / 9.326 | 11.887 / 13.801 / 14.531 / 21.779 | 4.475 / 5.081 / 6.008 / 13.957 | < 0.5 | No |
| Confirmed fill | 9.805 / 10.662 / 11.142 / 17.688 | 52.097 / 59.357 / 59.968 / 62.413 | 8.097 / 23.125 / 23.775 / 24.23 | — | — |
| Form workflow | 50.079 / 51.016 / 51.849 / 66.237 | 83.281 / 84.214 / 85.318 / 100.615 | 49.947 / 50.991 / 51.578 / 53.329 | < 20 | No |

## Resources and output

Process memory comes from Linux smaps_rollup. Idle means a warmed client
after a 100 ms pause. Active client RSS is the median of five samples
between 200 additional discovery requests. CPU is the change in user and
system ticks for the visible live process tree over that block, divided
by elapsed seconds and ticks per second. One busy core is 100 percent.
Exited or inaccessible processes may be missed. Process tree PSS apportions
shared memory and can include Chrome. Binary bytes exclude Chrome.

| Metric | A | B | C |
| --- | --- | --- | --- |
| Executable bytes | 1662704 | 2113184 | 2116616 |
| Idle client RSS KiB | 3216 | 4896 | 4904 |
| Active client RSS KiB | 3252 | 4936 | 4928 |
| Visible tree PSS after profiling, KiB | 264722 | 270212 | 243581 |
| Discovery CPU % of one core | 100.98 | 105.05 | 110.21 |
| extract bytes / tokens | 199 / 66 | 198 / 66 | 199 / 66 |
| discover bytes / tokens | 923 / 272 | 925 / 272 | 925 / 272 |
| unchanged bytes / tokens | 319 / 112 | 320 / 112 | 319 / 112 |
| fill bytes / tokens | 165 / 56 | 166 / 56 | 165 / 56 |
| workflow bytes / tokens | 734 / 254 | 734 / 254 | 735 / 254 |

Token counts use tiktoken 0.14.0 o200k_base on the first measured reply,
including delimiters and timing fields. Workflow output is the concatenated
four replies. These counts measure potential model input. No model was
called during replay. The unchanged row includes a fresh scan and new action
references. It does not rely on a cached assumption about page state.

Evidence is in [tails.json](variants/tails.json) and [validated.json](variants/validated.json).
Earlier [stock MCP results](../research/MEASUREMENTS.md) measure dispatch
only. The simplified driver in that report used direct DOM expressions for
form actions. It cannot stand in for a production Browse workflow.

## Repeatability and timer diagnostic

Median time in milliseconds on the same binary hashes. The second run
used 100 samples per warm workload. The diagnostic separately requested
a zero-delay timer and a 20 ms timer. Both still use an asynchronous callback.

| Workload | A | B | C |
| --- | --- | --- | --- |
| Repeat discovery | 6.032 | 12.367 | 4.715 |
| Repeat fill | 9.8 | 41.009 | 16.643 |
| Repeat workflow | 49.808 | 83.248 | 50.093 |
| Workflow with 0 ms timer | 49.853 | 83.26 | 49.909 |
| Workflow with 20 ms timer | 49.931 | 83.06 | 49.968 |

Discovery improved in both runs. The fill improvement relative to A did
not repeat. End-to-end form latency was essentially unchanged relative to A.
The timer change alone did not explain the observed workflow latency.
The guarded C binary has higher resident memory and a larger executable
than A. Median discovery latency improved while discovery used a greater
fraction of one CPU core. No general speed or efficiency ranking follows.

## Optimization decisions

The original adapter serialized roughly 440 KB of static source on each
fill, even when the browser had initialized the helpers. C installs once per
world. It reduces target lookup to a single read and returns semantic
metadata alongside handles. The next discovery or session close releases
the grouped handles. Installation cost still applies to a new document.
The target lookup never bypasses uniqueness, visibility, enabled state,
editability, reachability, focus or readback. No side-effect retries were added.

A dirty flag based only on mutations cannot establish fresh layout, computed
style, focus or current form values. C therefore keeps a live scan and reuses
the semantic delta encoder. It moves metadata arrays instead of cloning
them. Capturing arbitrary page data in a persistent CDP buffer or caching
live controls across mutations would extend their lifetime. Neither is
required by this optimization. A further improvement should isolate the
input, click and page response stages under a controlled display clock.

