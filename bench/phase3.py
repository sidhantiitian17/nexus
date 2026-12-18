"""Paired JSONL end-to-end measurements. No trace instrumentation during timing."""
from profile_abc import abc, R, child, ExitStack, usage, stats, clock, sample
from competitive import query
import json, hashlib, sys, os

paths={'C':R/'abc/C','N':R/'target/release/nexus'}
def run(n):
    out={k:dict(bytes=p.stat().st_size,sha256=hashlib.sha256(p.read_bytes()).hexdigest()) for k,p in paths.items()}
    with ExitStack() as stack:
        url=abc.server(stack).replace('delay=20','delay=0')
        cold={k:[] for k in paths}
        for i in range(3):
            for k in ('CN' if i%2 else 'NC'):
                with ExitStack() as tmp:
                    start=clock()
                    p=child([str(paths[k]),'--jsonl'],tmp)
                    assert query(p,k,1,'navigate',url=url)[0]['status']==200
                    cold[k].append((clock()-start)/1e6)
        ps={k:child([str(p),'--jsonl'],stack) for k,p in paths.items()}
        for k,p in ps.items():
            out[k]['coldNavigateMs']=stats(cold[k])
            assert query(p,k,1,'navigate',url=url)[0]['status']==200
            out[k]['start']=usage(p.pid)
        for task in ['extract','discover','workflow']:
            samples={k:[] for k in ps}
            for i in range(-3,n):
                for k in ('CN' if i%2 else 'NC'):
                    elapsed,line=abc.trial(ps[k],k,i,task)
                    if i>=0:samples[k].append(elapsed)
                    if i==0:out[k][task+'Reply']=sample(line)
            for k in ps:out[k][task+'Ms']=stats(samples[k])
        for k,p in ps.items():out[k]['end']=usage(p.pid)
        p=ps['N']
        base,raw=query(p,'N',0,'observe')
        assert len(base['rows'])==6
        out['N']['fullReply']=sample(raw)
        for force in (False,True):
            samples=[]
            for i in range(1000):
                t=clock()
                r,line=query(p,'N',i,'observe',since=base['revision'],force=force)
                samples.append((clock()-t)/1e6)
                assert r['unchanged']!=force and r['revision']==base['revision']
                if force:assert r['rows']==base['rows']
                elif i==0:out['N']['unchangedReply']=sample(line)
            out['N']['forcedMs' if force else 'unchangedMs']=stats(samples)
    return out
if __name__=='__main__':
    if not __debug__:raise RuntimeError("Assertions required")
    print(json.dumps(run(int(sys.argv[1]) if len(sys.argv)>1 else 100),indent=2))
