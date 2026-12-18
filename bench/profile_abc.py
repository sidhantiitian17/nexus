"""Profile fixed browser clients and their owned process trees without tracing payloads."""
import json, os, time, hashlib, sys
from pathlib import Path
from competitive import R, child, rss, sample, ExitStack, stats, clock
from importlib.util import spec_from_file_location, module_from_spec
spec=spec_from_file_location("fixture_abc", Path(__file__).with_name("abc.py"))
abc=module_from_spec(spec)
spec.loader.exec_module(abc)

def usage(pid):
    # Linux /proc. Separately retain client RSS and live descendants' aggregate PSS.
    pending=[pid]
    seen=set()
    ticks=pss=0
    while pending:
        proc=pending.pop()
        if proc in seen:continue
        seen.add(proc)
        d=Path('/proc')/str(proc)
        try:
            fields=(d/'stat').read_text().rsplit(')',1)[1].split()
            ticks+=int(fields[11])+int(fields[12])
            for f in (d/'task').glob('*/children'):pending.extend(map(int,f.read_text().split()))
            pss+=int((d/'smaps_rollup').read_text().split('Pss:')[1].split()[0])
        except (FileNotFoundError,ProcessLookupError,PermissionError,IndexError):continue
    return {'clientKiB':rss(pid),'visibleTreePssKiB':pss,'processes':len(seen),'cpuTicks':ticks}

def run(n):
    keys='ABC'
    paths={k:R/'abc'/k for k in keys}
    report={k:dict(bytes=p.stat().st_size,sha256=hashlib.sha256(p.read_bytes()).hexdigest()) for k,p in paths.items()}
    with ExitStack() as stack:
        url=abc.server(stack)
        cold={k:[] for k in keys}
        for i in range(3):
            for k in keys[i:]+keys[:i]:
                with ExitStack() as s:
                    t=clock()
                    p=child([str(paths[k]),'--jsonl'],s)
                    value,_=abc.do(p,k,1,'navigate',url=url)
                    elapsed=(clock()-t)/1e6
                    assert value['title']['text']=='Nexus Dynamic Fixture'
                    cold[k].append(elapsed)
        ps={k:child([str(paths[k]),'--jsonl'],stack) for k in keys}
        for k,p in ps.items():
            report[k]['coldMs']=stats(cold[k])
            abc.do(p,k,0,'navigate',url=url)
            for task in ['discover','fill','extract']:abc.trial(p,k,1,task)
            time.sleep(.1)
            report[k]['idle']=usage(p.pid)
        for task in ['extract','discover','unchanged','fill','workflow']:
            runs={k:[] for k in keys}
            if task=='unchanged':
                for k,p in ps.items():abc.do(p,k,1,'discover',delta=True)
            for i in range(n):
                j=i%3
                for k in keys[j:]+keys[:j]:
                    if task=='unchanged':
                        start=clock()
                        data,line=abc.do(ps[k],k,i,'discover',delta=True)
                        ms=(clock()-start)/1e6
                        assert data['count']==6 and data['delta']['base'] is not None and not data['delta']['changed']
                    else:ms,line=abc.trial(ps[k],k,i,task)
                    runs[k].append(ms)
                    if i==0:report[k][task+'Reply']=sample(line)
            for k in keys:report[k][task+'Ms']=stats(runs[k])
            print(task,n,file=sys.stderr,flush=True)
        for k,p in ps.items():
            before=usage(p.pid)
            t=clock()
            mem=[]
            for i in range(200):
                abc.trial(p,k,i,'discover')
                if i%40==0:mem.append(rss(p.pid))
            seconds=(clock()-t)/1e9
            after=usage(p.pid)
            report[k]['post']=after
            report[k]['activeClientKiB']=stats(mem)
            report[k]['discoveryCpuPctOneCore']=round(100*(after['cpuTicks']-before['cpuTicks'])/os.sysconf('SC_CLK_TCK')/seconds,2)
    print(json.dumps(report,indent=2))
if __name__=='__main__':
    if not __debug__:raise RuntimeError("Assertions required")
    run(1000 if '--tails' in sys.argv else 100)
