"""Isolate the fixture's timer. No change to the primary workload or guard settings."""
from profile_abc import abc, R, ExitStack, child, stats
from competitive import clock
import json, hashlib

def run():
    report={}
    with ExitStack() as stack:
        url=abc.server(stack)
        assert url.endswith('?delay=20')
        zero=url.replace('?delay=20','?delay=0')
        paths={k:R/'abc'/k for k in 'ABC'}
        for k,path in paths.items():
            report[k]={'sha256':hashlib.sha256(path.read_bytes()).hexdigest()}
        ps={k:child([str(path),'--jsonl'],stack) for k,path in paths.items()}
        for delay,address in [(0,zero),(20,url)]:
            times={k:[] for k in ps}
            for k,p in ps.items():
                v,_=abc.do(p,k,0,'navigate',url=address)
                assert v['title']['text']=='Nexus Dynamic Fixture'
                abc.trial(p,k,-1,'workflow')
            for i in range(100):
                order='ABC'[i%3:]+'ABC'[:i%3]
                for k in order:
                    ms,_=abc.trial(ps[k],k,i,'workflow')
                    times[k].append(ms)
            for k in ps:report[k][f'delay{delay}Ms']=stats(times[k])
    print(json.dumps(report,indent=2))

if __name__=='__main__':
    if not __debug__:raise RuntimeError("Assertions required")
    run()
