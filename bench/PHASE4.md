# Phase 4 measurements and execution boundaries

Google Chrome 158.0.8127.88, Linux, sandboxed disposable profiles and
private CDP pipes. All pages in these runs were local fixtures. The stock
Browse tests remain separate. No real account or external integration
was exercised. Results describe this machine during these runs.

## Renderer investigation

The [source index](phase4/chromium.tsv) lists the exact tagged Chromium
files inspected and the SHA-256 of each Gitiles blob after base64 decoding.
This maps the open source tag to the installed version. Google Chrome's
proprietary build and active field trials were not independently reproduced.

1. [InputHandler](https://chromium.googlesource.com/chromium/src/+/refs/tags/158.0.8127.88/content/browser/devtools/protocol/input_handler.cc#1371)
   resolves the target widget. InputInjector queues the callback, forwards
   the debugger event and handles the queued event's acknowledgment at line 845.
2. [RenderWidgetHostImpl](https://chromium.googlesource.com/chromium/src/+/refs/tags/158.0.8127.88/content/browser/renderer_host/render_widget_host_impl.cc#1690)
   forwards through the input router. [InputRouterImpl](https://chromium.googlesource.com/chromium/src/+/refs/tags/158.0.8127.88/components/input/input_router_impl.cc#715)
   sends a blocking event over [Mojo](https://chromium.googlesource.com/chromium/src/+/refs/tags/158.0.8127.88/third_party/blink/public/mojom/input/input_handler.mojom#567)
   with a callback. Nonblocking and filtered paths also exist.
3. WidgetInputHandlerImpl delegates to WidgetInputHandlerManager.
   The compositor and main-thread queue cooperate to schedule delivery.
   [MainThreadEventQueue](https://chromium.googlesource.com/chromium/src/+/refs/tags/158.0.8127.88/third_party/blink/renderer/platform/widget/input/main_thread_event_queue.cc#890)
   may align mouse movement with animation frames. Mouse down and up are
   outside that classification. Low latency, composition and debugger state
   affect this branch. The aligned dispatch loop starts at line 740.
4. WidgetBaseInputHandler, WebFrameWidgetImpl and Blink's event handler
   route the mouse event to the DOM. MouseEventManager dispatches the
   event. The callback returns through the router to OnMouseEventAck and
   the DevTools input observer. The measurements combine Mojo, queueing
   and dispatch on either side of a capturing JS listener. They do not
   give separate per-hop IPC durations.
5. [DOMTimer](https://chromium.googlesource.com/chromium/src/+/refs/tags/158.0.8127.88/third_party/blink/renderer/core/scheduler/dom_timer.cc#361)
   selects the immediate timer queue for the zero-delay fixture.
   [FrameSchedulerImpl](https://chromium.googlesource.com/chromium/src/+/refs/tags/158.0.8127.88/third_party/blink/renderer/platform/scheduler/main_thread/frame_scheduler_impl.cc#504)
   gives it deferrable traits. [The deferral policy](https://chromium.googlesource.com/chromium/src/+/refs/tags/158.0.8127.88/third_party/blink/renderer/platform/scheduler/main_thread/frame_scheduler_impl.cc#1444)
   and [MainThreadSchedulerImpl](https://chromium.googlesource.com/chromium/src/+/refs/tags/158.0.8127.88/third_party/blink/renderer/platform/scheduler/main_thread/main_thread_scheduler_impl.cc#2848)
   can postpone work pending a frame after discrete input.

[Stock tracing](phase4/normal.json) measured a median 12.122 ms from
mouse-move command entry to the renderer listener. The listener ran
0.145 ms from the nearest frame at the median. Returning to the caller
after the listener took 0.292 ms. This supports frame alignment before
DOM dispatch. The [timer control](phase4/timer-control.json) changed
only the Chrome scheduling feature DeferRendererTasksAfterInput.
Submit to ready fell from 15.371 to 0.300 ms. Mouse-move delivery still
took 10.598 ms. These findings explain the two dominant intervals on this
fixture. The observer callback is a readiness marker, not a paint guarantee.

## Release timing

[ABBA comparison](phase4/eager.json) uses independent fresh sessions,
four warmups per block, native guarded fill, genuine click, wait and verified
extraction. Values are JSONL round trips in milliseconds. Each 0 ms variant
has 1,000 samples and each 20 ms variant has 100.

| Timer and mode | P50 | P95 | P99 | P99.9 | Under 16.667 ms |
|---|---:|---:|---:|---:|---:|
| 0 stock |33.328|34.381|34.838|36.430|0|
| 0 eager |16.682|18.469|19.006|20.432|491|
| 20 stock |33.280|34.046|34.819|—|0|
| 20 eager |33.276|34.023|34.437|—|0|

The browser can finish this genuine workflow within a 60 Hz frame interval
in some trials. The median is slightly longer. Same-frame presentation
was not tested. The 20 ms control shows why the acceleration cannot be
assumed on other pages. Earlier callbacks can alter rendering order.
Keep this setting opt-in. No Chromium fork or C++ patch was required.

[Alternating Phase 3 and Phase 4](phase4/final.json) tested 1,000 warm
samples each on the six-control fixture. Native discovery preserves fresh
action references. Its metadata now travels with the handle array, saving
the separate metadata request and release. All returned rows matched.
The comparison uses native discovery, distinct from opt-in Browse capture.
Times include the Python client, pipes and JSON parsing. Ping is an IPC
and dispatch proxy.

| Operation | Phase 3 P50 | Phase 4 P50 | P95 | P99 | P99.9 |
|---|---:|---:|---:|---:|---:|
| Ping |0.031|0.032|0.040|0.048|0.066|
| Unchanged observation |0.224|0.226|0.278|0.447|1.088|
| Small extraction |0.224|0.224|0.255|0.283|0.323|
| Native discovery |0.942|0.657|0.803|0.962|1.267|

The earlier [paired run](phase4/paired.json) also showed a discovery
improvement. Observation P99.9 rose in the final run. Treat the top
percentile cautiously with just one sample above it. Phase 3 and Phase 4
executables were 2,140,944 and 2,378,232 bytes respectively.

## Absolute deadlines

[Scoped production wait](phase4/scoped.jsonl), 1,000 samples per row,
6 ms period, CLOCK_MONOTONIC with nominal 1 ns resolution. CPU 0 was pinned
for the scheduling thread after Chrome launch. Load adds one spin thread
on the same CPU. Idle has no intentional load. Wake jitter is in µs from
the absolute deadline. All wakes were strictly late. No completion missed
the next period. The end-to-end marker is a browser JS execution proxy,
not direct Chrome ingress.

| Wait | P50 | P95 | P99 | P99.9 | Max | Over 1 ms | Dispatch P99 | JS P99 | Return P99 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Eco idle |70|365|1348|2392|2598|14|1356|1729|2553|
| Precision idle |14|281|1166|2040|2434|12|1172|1465|1814|
| Eco loaded |55|59|62|69|70|0|73|780|1842|
| Precision loaded |4|5|7|10|12|0|12|786|1827|

[Exploration](phase4/scheduler.jsonl) and [repeat](phase4/repeat.jsonl)
held timer slack constant for the entire test thread. Reducing 50,000 ns
to 1 ns improved idle P99 to 640 and 726 µs. Production only changes it
during absolute waits and restores it before dispatch. Idle P99 remains
above target. C3 residency was about 4.1–4.7 seconds per idle six-second
block and zero under deliberate load. That correlation cannot separate
wake-from-sleep delay from runnable queue delay. A 250 µs spin window used
261–278 ms of idle thread CPU per block and worsened P99. A [second wake](phase4/split.jsonl)
1.5 ms early gave 793 µs, then [2,427 µs](phase4/split-repeat.jsonl).
Both ideas remain outside production. No distinct balanced scheduler was
justified. The three human pacing levels are independent.

ACPI temperature samples spanned 47–72 °C in the exploration and repeat.
The battery was charging and power readings were unavailable. Energy cost
and causal thermal impact are unmeasured. No power settings were changed.

## Protected workflows

[Measured release](phase4/release-modes.json) has five fresh sessions per
mode. Each runs a branch, bounded loop, trusted fill, native Tab, blur,
click, event-driven wait and count assertion. It then pauses and resumes a
separate verification suffix and attempts a duplicate click. The observer
and ping tests each contain 1,000 samples per mode. The grants are the same
in all four modes. Default has no added spacing. Cold launch through first
loopback navigation used 20 trials pooled across modes, P50 539.546 ms
and P95 554.055 ms. Network and launch costs overlap in that measurement.

| Median | Workflow ms | Added sleep ms | Fill ms | Tab ms | Click ms | Ping ms | Observe ms | RSS KiB | Tree CPU ms |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Default |51.590|0|23.419|1.107|7.731|0.036|0.201|4960|60|
| Fast |148.889|100.156|23.187|2.679|7.307|0.035|0.203|5048|90|
| Balanced |597.340|539.927|29.750|3.454|7.426|0.037|0.204|5068|140|
| Conservative |1787.052|1738.450|30.579|3.650|7.237|0.037|0.204|5040|140|

Fill, Tab and click subtract measured sleeps, retaining policy and browser
checks. CPU uses differences in visible process tree ticks spanning workflow
and follow-up checks. RSS is the client alone. First fill includes helper
initialization. These timings are distinct from the warmed four-command
form benchmark. All 20 workflows and verification resumes passed. All 20
duplicate attempts were denied, with one observed submission per run.
No AI calls occurred. This measures safe verification continuation only.
It gives no recovery guarantee after process loss, authentication failure
or an uncertain transaction.

## Reproduction

Run from the workspace after the locked build. The paired script requires
the saved Phase 3 binary under .nexus/runtime/phase4/previous. Use
`scripts/build-abc.sh --check` to verify the three separate frozen variants.

```sh
python3 bench/human.py --check
python3 bench/human.py 5
python3 bench/phase4.py
python3 bench/eager.py
bash scripts/native-test.sh --release --bin nexus timeline::profile -- --ignored --nocapture | python3 bench/trace_summary.py
NEXUS_TEST_TIMER_CONTROL=1 bash scripts/native-test.sh --release --bin nexus timeline::profile -- --ignored --nocapture | python3 bench/trace_summary.py
NEXUS_TEST_SCOPED=1 bash scripts/native-test.sh --release --bin nexus timeline::scheduler -- --ignored --nocapture
```
