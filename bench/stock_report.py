"""Report only the stock measurement captured by the isolated runner."""
from pathlib import Path
import json
p=Path(__file__).parent/'variants/stock.json'
d=json.loads(p.read_text())
if not d['isolated'] or min(d[k] for k in ['renderers','pageRenderers','finalRenderers'])<1:
    raise ValueError('Missing sandbox gate')
print(f"""# Stock Browse production path

This separate run exercises Browse 0.4.0 at the [pinned source](../UPSTREAM.md)
through its stock MCP executable, loopback relay, original release-mode MV3
extension and browser-owned tab. The extension and binary came from the
same detached commit. No changes were made to Browse sources.

The browser was {d['chrome']} for Testing. The A/B/C run used Chrome
158.0.8127.88. A fresh unprivileged user-mapped network namespace exposed
only loopback. A private CDP pipe was used solely to inspect startup, the
sandbox and renderer process status. Every timed action used MCP tools.
The Chrome sandbox page reported adequate sandboxing. Renderer counts
passing NoNewPrivs and seccomp checks after pairing, during navigation and
at completion were {d['renderers']}, {d['pageRenderers']} and {d['finalRenderers']}.
A disposable HOME, fresh profile and local one-use pairing file were removed
on shutdown. No pairing data or raw MCP responses are included.

The binary was {d['executableBytes']:,} bytes. One fresh launch through
relay startup, pairing, sandbox verification, MCP initialization and
navigation took {d['firstNavigationMs']} ms. This is a single provisioning
observation with more work than A/B/C cold navigation. Connector and relay
RSS were {d['idleKiB']['connector']} and {d['idleKiB']['relay']} KiB after
navigation and a 250 ms pause, then {d['afterKiB']['connector']} and
{d['afterKiB']['relay']} KiB after all samples.

## Measured results

Latency in milliseconds. A dash means the sample count did not support
that percentile. Resource columns cover only the connector and relay.
""")
print('| Tool workload | n | P50 | P95 | P99 | P99.9 | Reply bytes / tokens | Active RSS KiB | CPU % |')
print('|---|---:|---:|---:|---:|---:|---:|---:|---:|')
for k in ['extract','discover','fill','workflow']:
    v=d[k+'Ms']
    r=d[k+'Resources']
    b=d[k+'Reply']
    print('| '+' | '.join(map(str,[k,v['n'],*[v.get(n,'—') for n in ('p50','p95','p99','p999')],f"{b['bytes']} / {b['tokens']}",r['clientRelayKiB']['p50'],r['cpuPctOneCore']]))+' |')
print("""
The timer starts at client dispatch and ends after parsing the tool reply.
Extract calls eval with a fixed isolated-world text read. Discovery calls
snapshot with interactive and compact options. Fill is confirmed by a
separate read outside its latency window. The form workflow includes fill,
click, wait_for and eval with exact result matching on the same 20 ms
fixture. No force flags, test hooks or actionability overrides were used.
These response schemas differ from the [A/B/C benchmark](ABC.md).

The first measured reply or four concatenated workflow replies are counted
with js-tiktoken o200k_base. One warmup is excluded per latency series.
Active RSS is the median combined sample every fifth iteration. CPU uses
Linux ticks (100 Hz) and elapsed time for each whole block including warmup,
validation and sampling. Chrome CPU and memory are excluded. The CPU scope
differs from A/B/C. The raw numeric evidence is in [stock.json](variants/stock.json).
""")
