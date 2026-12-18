"""Fresh grants per submission, interleaved modes, aggregate-only evidence."""
import human as h
import concurrent.futures as cf
import hashlib, json, os, sys, time
from pathlib import Path
from competitive import stats, clock
modes=['default','fast','balanced','conservative']
def trial(i):
    mode=modes[i%4]
    stage='launch'
    try:
        with h.ExitStack() as s:
            started=clock()
            p=h.launch(s,url,mode)
            h.ask(p,'navigate',url=url)
            before=h.usage(p.pid)
            stage='workflow'
            t=clock()
            r=h.ask(p,'workflow',steps=h.steps[:-1]+[dict(op='checkpoint'),h.steps[-1]])
            assert r['modelCalls']==0 and r['result']['paused']
            stage='resume'
            assert h.ask(p,'resume')['modelCalls']==0
            duration=(clock()-t)/1e6
            stage='duplicate'
            h.ask(p,'click','DUPLICATE_BLOCKED',target='#submitBtn')
            h.ask(p,'assert',target='#count',equals='1')
            after=h.usage(p.pid)
            stage='cleanup'
            result=dict(mode=mode,elapsedMs=(clock()-started)/1e6,workflowMs=duration,pacingMs=r['result']['pacingUs']/1000,clientKiB=after['clientKiB'],pssKiB=after['visibleTreePssKiB'],cpuMs=(after['cpuTicks']-before['cpuTicks'])*1000/os.sysconf('SC_CLK_TCK'))
        return result
    except Exception:
        return dict(mode=mode,error=stage)
if __name__=='__main__':
    if not __debug__:raise RuntimeError('assertions required')
    h.binary=str(Path(sys.argv[1]).resolve())
    digest=hashlib.sha256(Path(h.binary).read_bytes()).hexdigest()
    count=int(sys.argv[2])
    jobs=4
    start=time.monotonic()
    with h.ThreadingHTTPServer(('127.0.0.1',0),h.Fixture) as server:
        h.threading.Thread(target=server.serve_forever,daemon=True).start()
        url=f'http://127.0.0.1:{server.server_port}/'
        rows=[]
        try:
            with cf.ThreadPoolExecutor(jobs) as pool:
                for row in pool.map(trial,range(count)):
                    rows.append(row)
                    if len(rows)%20==0:print(len(rows),sum('error' in x for x in rows),file=sys.stderr,flush=True)
        finally:server.shutdown()
    out={'sha256':digest,'seconds':time.monotonic()-start,'concurrency':jobs}
    for m in modes+['all']:
        group=[r for r in rows if m=='all' or r['mode']==m]
        passed=[r for r in group if 'error' not in r]
        out[m]=dict(attempts=len(group),verified=len(passed),errors={s:sum(r.get('error')==s for r in group) for s in ['launch','workflow','resume','duplicate','cleanup']})
        if passed:
            for k in passed[0]:
                if k!='mode':out[m][k]=stats([r[k] for r in passed])
    print(json.dumps(out,indent=2))
