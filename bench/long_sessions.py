"""Exercise reusable plans with fresh private sessions and a single approved submit per session."""
from concurrent.futures import ThreadPoolExecutor
import hashlib, json, os
from pathlib import Path
import human as h
from competitive import clock, stats
from profile_abc import usage

class Dynamic(h.Fixture):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type","text/html")
        self.end_headers()
        self.wfile.write(b"""<!doctype html><input id=q><button id=submitBtn>Save</button>
          <output id=edits>0</output><output id=saves>0</output>
          <script>
          q.oninput=e=>{if(e.isTrusted && q.value==='sample')edits.textContent=+edits.textContent+1};
          submitBtn.onclick=e=>{if(e.isTrusted)saves.textContent=+saves.textContent+1};
          </script>""")

def session(mode):
    with h.ExitStack() as stack:
        p=h.launch(stack,url,mode,'--actions-per-minute','120')
        h.ask(p,'navigate',url=url)
        recipe=dict(version=1,bindings={'label':'sample','run':True,'times':1},steps=[
            dict(op='choose',condition={'var':'run'},then=[dict(op='fill',target='#q',value={'var':'label'})],otherwise=[]),
            dict(op='checkpoint'),dict(op='repeat',count={'var':'times'},steps=[dict(op='observe')])])
        key=h.ask(p,'compile',recipe=recipe)['result']['digest']
        before=usage(p.pid)
        times=[]; sleeps=[]
        for i in range(50):
            t=clock()
            a=h.ask(p,'invoke',digest=key)
            assert a['result']['paused'] and a['modelCalls']==0
            b=h.ask(p,'resume')
            assert b['modelCalls']==0
            times.append((clock()-t)/1e6)
            sleeps.append(a['result']['pacingUs']/1000)
            h.ask(p,'assert',target='#edits',equals=str(i+1))
        h.ask(p,'click',target='#submitBtn')
        h.ask(p,'click','DUPLICATE_BLOCKED',target='#submitBtn')
        h.ask(p,'assert',target='#saves',equals='1')
        after=usage(p.pid)
        return mode,times,sleeps,(after['cpuTicks']-before['cpuTicks'])*1000/os.sysconf('SC_CLK_TCK'),after['clientKiB']

if __name__=='__main__':
    if not __debug__:raise RuntimeError('Assertions required')
    modes=['default','fast','balanced','conservative']
    with h.ThreadingHTTPServer(('127.0.0.1',0),Dynamic) as server:
        h.threading.Thread(target=server.serve_forever,daemon=True).start()
        url=f'http://127.0.0.1:{server.server_port}/'
        try:
            with ThreadPoolExecutor(5) as pool:
                runs=list(pool.map(session,list(reversed(modes))*5))
        finally:server.shutdown()
    out={'sha256':hashlib.sha256(Path(h.binary).read_bytes()).hexdigest(),'concurrency':5}
    for mode in modes+['all']:
        rows=[r for r in runs if mode=='all' or r[0]==mode]
        times=[v for r in rows for v in r[1]]
        out[mode]=dict(workflows=stats(times),pacingMs=stats([v for r in rows for v in r[2]]),
            cpuMsPerSession=stats([r[3] for r in rows]),clientKiB=stats([r[4] for r in rows]),
            verifiedResumes=len(times),verifiedSubmissions=len(rows),blockedDuplicates=len(rows),modelCalls=0)
    print(json.dumps(out,indent=2))
