"""Render numeric ABC results only after verifying the binary and parity gates."""
from pathlib import Path
import json
root=Path(__file__).resolve().parents[1]
folder=root/'bench/variants'
data=json.loads((folder/'tails.json').read_text())
parity=json.loads((folder/'validated.json').read_text())
keys='ABC'
if any(data[k]['sha256']!=parity[k]['sha256'] or parity[k]['parity']!=True for k in keys):
    raise ValueError("Run parity on the same binaries")
print("""# Native A/B/C benchmark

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
""")
def row(values):print('| '+' | '.join(map(str,values))+' |')
row(['Operation','A','B','C','Target','C meets target'])
row(['---']*6)
for metric,label,target in [('cold','Cold navigation',500),('extract','Text extraction',0.4),('discover','Semantic discovery',1),('unchanged','Unchanged delta',0.5),('fill','Confirmed fill',None),('workflow','Form workflow',20)]:
    def fmt(k):
        v=data[k][metric+'Ms']
        if v['n']!=(3 if metric=='cold' else 1000):raise ValueError("Sample count")
        return ' / '.join(str(v.get(p,'—')) for p in ['p50','p95','p99','p999'])
    row([label,*map(fmt,keys),f'< {target}' if target else '—',('Yes' if data['C'][metric+'Ms']['p50']<target else 'No') if target else '—'])
print("""
## Resources and output

Process memory comes from Linux smaps_rollup. Idle means a warmed client
after a 100 ms pause. Active client RSS is the median of five samples
between 200 additional discovery requests. CPU is the change in user and
system ticks for the visible live process tree over that block, divided
by elapsed seconds and ticks per second. One busy core is 100 percent.
Exited or inaccessible processes may be missed. Process tree PSS apportions
shared memory and can include Chrome. Binary bytes exclude Chrome.
""")
row(['Metric','A','B','C'])
row(['---']*4)
for label,f in [('Executable bytes',lambda v:v['bytes']),
    ('Idle client RSS KiB',lambda v:v['idle']['clientKiB']),
    ('Active client RSS KiB',lambda v:v['activeClientKiB']['p50']),
    ('Visible tree PSS after profiling, KiB',lambda v:v['post']['visibleTreePssKiB']),
    ('Discovery CPU % of one core',lambda v:v['discoveryCpuPctOneCore'])]:
    row([label,*[f(data[k]) for k in keys]])
for metric in ['extract','discover','unchanged','fill','workflow']:
    replies=[data[k][metric+'Reply'] for k in keys]
    row([metric+' bytes / tokens',*[f"{r['bytes']} / {r['tokens']}" for r in replies]])
print("""
Token counts use tiktoken 0.14.0 o200k_base on the first measured reply,
including delimiters and timing fields. Workflow output is the concatenated
four replies. These counts measure potential model input. No model was
called during replay. The unchanged row includes a fresh scan and new action
references. It does not rely on a cached assumption about page state.

Evidence is in [tails.json](variants/tails.json) and [validated.json](variants/validated.json).
Earlier [stock MCP results](../research/MEASUREMENTS.md) measure dispatch
only. The simplified driver in that report used direct DOM expressions for
form actions. It cannot stand in for a production Browse workflow.
""")
repeat=json.loads((folder/'repeat.json').read_text())
delay=json.loads((folder/'delay.json').read_text())
for r in [repeat,delay]:
    if any(r[k]['sha256']!=data[k]['sha256'] for k in keys):raise ValueError('Different binary variants')
print("""## Repeatability and timer diagnostic

Median time in milliseconds on the same binary hashes. The second run
used 100 samples per warm workload. The diagnostic separately requested
a zero-delay timer and a 20 ms timer. Both still use an asynchronous callback.
""")
row(['Workload','A','B','C'])
row(['---']*4)
for label,source,field in [('Repeat discovery',repeat,'discoverMs'),('Repeat fill',repeat,'fillMs'),
    ('Repeat workflow',repeat,'workflowMs'),('Workflow with 0 ms timer',delay,'delay0Ms'),
    ('Workflow with 20 ms timer',delay,'delay20Ms')]:
    row([label,*[source[k][field]['p50'] for k in keys]])
print("""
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
""")
