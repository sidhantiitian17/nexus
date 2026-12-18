"""Reduce test-only CDP events on Linux CLOCK_MONOTONIC. Durations overlap."""
import json, math, sys

def stats(v):
    v=sorted(v)
    return dict(n=len(v),max=max(v,default=None),**{k:v[math.ceil(len(v)*p)-1] for k,p in [('p50',.5),('p95',.95),('p99',.99),('p999',.999)] if len(v)>=round(1/(1-p))})

def summarize(rows):
    frames=sorted(t for n,t,*_ in rows if n=='nxRaf')
    threads={tuple(a) for n,t,d,*a in rows if n=='nxRaf'}
    windows=[(t,t+d) for n,t,d,*a in rows if n=='workflow']
    phases={}
    for l,r in windows:
        group={'cdpCalls':0,'cdpRoundTrips':0}
        native={}
        cdp={'jsCall','prepareFill','insert','confirmFill','free','properties','prepareClick','move','press','release','waitText','otherCdp'}
        for n,t,d,*a in rows:
            if l<=t<r and (not a or tuple(a) in threads):
                group[n]=group.get(n,0)+d
                if n in cdp:
                    group['cdpCalls']+=1
                    group['cdpRoundTrips']+=d
                    native[n]=t,t+d
                if n.startswith('nx'):group[n]=t
                if n=='prepareFill':group['prepareEndToNearestFrameAbs']=min(abs(t+d-f) for f in frames)
        for op,event in [('press','nxDown'),('release','nxUp'),('insert','nxInput')]:
            start,end=native[op]
            group[op+'ToEvent']=group[event]-start
            group[op+'EventToReturn']=end-group[event]
        if 'nxScrolled' in group:group['scrollWait']=group['nxScrolled']-group['nxScroll']
        if 'nxMove' in group:
            start,end=native['move']
            group['moveToEvent']=group['nxMove']-start
            group['moveEventToReturn']=end-group['nxMove']
            group['moveEventNearestFrame']=min(abs(group['nxMove']-f) for f in frames)
        group['submitToReady']=group['nxReady']-group['nxSubmit']
        group['frames']=sum(l<=f<r for f in frames)
        for n,d in group.items():
            if not n.startswith('nx'): phases.setdefault(n,[]).append(d)
    phases['underFrameCount']=[sum(d<16667 for d in phases['workflow'])]
    phases['frameInterval']=[b-a for a,b in zip(frames,frames[1:])]
    return {n:stats(v) for n,v in phases.items()}
if __name__=='__main__':
    print(json.dumps({l.split()[0]:summarize(json.loads(l.split(' ',1)[1])) for l in sys.stdin if l.startswith('PROFILE')},indent=2))
