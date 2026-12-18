# Phase 3 browser pipeline

The production CLI uses private CDP pipes and the existing managed Chrome
profile. All runs here used disposable local fixtures and native sandboxing.
The profile uses test-only instrumentation and checks the browser sandbox.
No upstream or installed service files changed. Frozen A, B and C retain
their existing hashes.

## Trace experiment

The test marks input, submit, DOM mutation, ready and animation frames in
the isolated world. It matches Chrome trace timestamps to Linux monotonic
command windows. Each warm sample fills, clicks, waits for ready and checks
the extracted result. The zero-delay fixture still schedules an asynchronous
timer. Values below are medians over 40 workflows, in milliseconds except
counts. The CDP total includes browser work and waiting. JS, layout, dispatch,
acknowledgment and native spans overlap. They cannot be added together.

| Stage | Original C with tracing | Phase 3 with tracing |
|---|---:|---:|
| Zero-delay workflow | 49.933 | 33.396 |
| 20 ms timer workflow | 50.018 | 49.833 |
| Frames at zero delay | 3 | 2 |
| Frame interval | 16.695 | 16.661 |
| CDP commands | 18 | 15 |
| Combined CDP round trips | 49.601 | 33.095 |
| Target resolution | 6.143 | 2.224 |
| Guarded fill preparation | 14.705 | 2.569 |
| Fill through confirmation | 20.373 | 7.699 |
| Click through confirmation | 18.370 | 14.005 |
| Mouse press to renderer event | 1.006 | 0.926 |
| Press event to CDP return | 1.275 | 1.019 |
| Mouse release to renderer event | 0.675 | 0.585 |
| Release event to CDP return | 1.468 | 1.298 |
| Submit to ready mutation | 13.913 | 14.701 |
| Wait command | 9.966 | 11.403 |
| Style tree update | 0.558 | 0.443 |
| Layout | 0.279 | 0.272 |
| Renderer FunctionCall events | 1.197 | 0.884 |
| Renderer EventDispatch | 1.766 | 1.493 |
| Request validation | 0.009 | 0.008 |
| Engine response serialization | 0.029 | 0.023 |

The [initial trace](phase3/before.json) and [second trace](phase3/after.json)
support a frame-related delay. The [selector-only run](phase3/selector-only.json)
gave 49.344 ms versus 49.961 ms for C. The [next run](phase3/paired.json)
gave 33.335 ms versus 49.949 ms. Browse normally awaits an IntersectionObserver
callback for visible pages. A positive synchronous geometry check now avoids
that wait for a single fully visible box in a simple viewport. Complex or
clipped layouts keep the original scroll helper. Both paths still require
editable state, hit testing, focus, secret checks, native text input and
confirmation. Only unique CSS lookup changed for clicks. The engine still
waits for each move, press and release acknowledgment.

This experiment does not isolate the exact Chromium queue responsible for
the asynchronous timer or prove an unavoidable CDP floor. Keep dependent
inputs sequential. A Chromium fork and lower-level IPC are unjustified.
Tracing affects frame pacing. The independent paired runs omit tracing.

## Scheduling

[Final measurements](phase3/dispatch.jsonl) use 1,000 absolute deadlines
6 ms apart per condition. The scheduler thread ran on logical CPU 0,
with Chrome launched before pinning. Loaded adds one competing spin thread
on that CPU. Idle means no intentional burner. Other host load was uncontrolled.
All columns are microseconds after the deadline. Dispatch is just before
the CDP pipe write. The isolated JS mark is the first measured renderer
execution point. Browser transport ingress is unobserved. Completion includes
the CDP return to the caller.

| Condition and event | P50 | P95 | P99 | P99.9 | Max | Over 1 ms |
|---|---:|---:|---:|---:|---:|---:|
| Idle wake |136|637|1815|2859|2979|20|
| Idle dispatch |164|670|1840|2874|3009|20|
| Idle JS mark |1019|1497|2545|3594|3899|520|
| Idle completion |1672|2195|3292|4548|4674|973|
| Loaded wake |64|84|95|105|109|0|
| Loaded dispatch |73|98|114|138|145|0|
| Loaded JS mark |628|804|905|1074|1096|4|
| Loaded completion |1959|1975|1989|2025|2053|881|

All 1,000 wakes per condition were strictly late. No completion crossed
the next period. Idle P99 failed the 1 ms goal in both runs. Loaded P99
passed twice. [First run](phase3/scheduler.jsonl) measured dispatch at
command entry. Treat the two dispatch measurements separately. These
observations provide no hard real-time guarantee.

## Reproduction

Run from the repository root after the local offline build.

```sh
bash scripts/build-abc.sh --check
bash scripts/native-test.sh --release --bin nexus timeline::profile -- --ignored --nocapture | python3 bench/trace_summary.py
bash scripts/native-test.sh --release --bin nexus timeline::scheduler -- --ignored --nocapture
python3 bench/observe_regression.py
python3 bench/browse_regression.py --workspace
python3 bench/phase3.py 1000
```

## Paired release measurements

[Final run](phase3/final.json) on the six-control fixture with a zero-delay
timer. Two separate clients alternate first position. Each warm operation
uses 1,000 samples after three warmups, measured in milliseconds from Python
request creation through parsed JSONL response. The workflow uses four
commands and verifies each submitted value. Cold includes launch through
first local HTTP navigation, with only three fresh processes per variant.
The observation pair runs after the other workloads in blocks on NEXUS.
It compares the same limited projection with and without recollecting nodes.
It does not include role/name discovery or actionable references.

| Operation | P50 | P95 | P99 | P99.9 |
|---|---:|---:|---:|---:|
| C guarded workflow |35.025|50.839|51.377|51.734|
| Phase 3 guarded workflow |33.319|34.403|34.791|37.799|
| C text |0.483|1.343|1.457|1.546|
| Phase 3 text |0.507|1.452|1.530|1.588|
| C Browse discovery |4.200|4.796|5.617|7.114|
| Phase 3 Browse discovery |4.176|4.866|5.754|6.625|
| Phase 3 forced observation |0.239|0.286|0.368|1.018|
| Phase 3 unchanged observation |0.213|0.258|0.320|0.762|
| C cold navigation |568.558|—|—|—|
| Phase 3 cold navigation |562.166|—|—|—|

Only the unchanged median met its target in this run. The pilot observed
1.415 ms for unchanged processing. The small text median regressed 0.024 ms
in the long run. No meaningful discovery speedup is established.
The baseline shifted between runs. The 1,000-sample workflow reduction
was 4.9% at P50 and 32.3% at P99. P99.9 has one sample above it.

A sampled observation reply shrank from 331 bytes and 178 o200k_base tokens
to 189 bytes and 73 tokens. Timing fields and random revision IDs affect
token counts. Binary size rose from 2,116,616 to 2,140,944 bytes.
Client RSS ended at 4,944 KiB for C and 4,924 KiB for Phase 3.

A [repeat trace](phase3/renderer.json) mapped Chrome's ThreadControllerImpl
task names to RunTask. The zero-delay workflow spent 5.408 ms in aggregate
renderer main-thread tasks at the median, with 11.725 ms in the mouse-move
round trip and 15.476 ms from submit to ready. Total medians were 33.199 ms
and 33.136 ms for 0 and 20 ms timers. Mouse-move timing varied across runs.
Frame alignment is consistent with the data, but specific queue delays and
browser ingress times remain unresolved.
