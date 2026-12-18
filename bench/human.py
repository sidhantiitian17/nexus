"""Controlled website-facing actions, no credentials, one grant per fresh process."""
import json,sys,os,threading,hashlib
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
from competitive import R,ExitStack,child,read,send,stats,clock
from profile_abc import usage
binary=str(R/'target/release/nexus')
class Fixture(BaseHTTPRequestHandler):
    def log_message(self,*a):pass
    def do_GET(self):
        self.send_response(429 if self.path=='/limit' else 200)
        self.send_header('Content-Type','text/html')
        self.end_headers()
        self.wfile.write(b"""<!doctype html><form id=f><input id=q><button id=submitBtn>Send</button></form>
        <output id=result>idle</output><span id=count>0</span>
        <script>
        let native=false, changed=false;
        q.oninput=e=>{native=e.isTrusted};
        q.onblur=e=>{changed=e.isTrusted};
        f.onsubmit=e=>{e.preventDefault();count.textContent=Number(count.textContent)+1;
          if(native && changed && e.isTrusted && q.value==='synthetic')setTimeout(()=>result.textContent='ready',0)};
        if(location.pathname==='/challenge')q.onfocus=()=>result.textContent='Account restricted';
        if(location.pathname==='/overlay')submitBtn.onmouseover=()=>submitBtn.style.display='none';
        if(location.pathname==='/auth')result.textContent='Session expired';
        if(location.pathname==='/deny')result.textContent='Automation is prohibited';
        if(location.pathname==='/otp')q.autocomplete='one-time-code';
        </script>""")

def ask(p,op,expect=None,**args):
    send(p,'N',1,op,**args)
    r=json.loads(read(p))
    assert r['ok']==(expect is None) and r.get('error',{}).get('code')==expect,(op,expect,r.get('error',{}).get('code'))
    return r
def launch(stack,url,mode='default',*extra):
    args=[binary,'--jsonl','--allow-page',url,'--allow-field','#q','--allow-click','#submitBtn','--allow-tab','--scheduler','precision']
    if mode!='default':args+=['--human','--pace',mode]
    return child(args+list(extra),stack)
fill=dict(op='fill',target='#q',value='synthetic')
click=dict(op='click',target='#submitBtn')
steps=[dict(op='at',us=1000),dict(op='repeat',count=2,steps=[dict(op='observe')]),
       {'op':'when','target':'#result','equals':'already','then':[click],'otherwise':[fill]},
       dict(op='tab'), click, dict(op='wait',target='#result',text='ready',ms=1500),
       dict(op='assert',target='#count',equals='1')]
def checks(base):
    for name in ['auth','deny','otp','limit','overlay','challenge','budget','valid']:
        url=base+name
        with ExitStack() as s:
            p=launch(s,url,'fast','--actions-per-minute','1' if name=='budget' else '20')
            if name in ['auth','deny','otp','limit']:
                ask(p,'navigate','HANDOFF_REQUIRED',url=url)
                ask(p,'fill','HANDOFF_REQUIRED',target='#q',value='x')
                continue
            ask(p,'navigate',url=url)
            if name=='overlay':ask(p,'click','HANDOFF_REQUIRED',target='#submitBtn')
            if name=='challenge':
                ask(p,'fill','HANDOFF_REQUIRED',target='#q',value='x')
                assert ask(p,'extract',target='#q',mode='value')['result']['text']==''
            if name=='budget':ask(p,'press','BUDGET_EXHAUSTED',key='Tab')
            if name!='valid':continue
            ask(p,'workflow','INVALID_WORKFLOW',steps=[click,dict(op='click',target='#other')])
            ask(p,'workflow','INVALID_WORKFLOW',steps=[dict(op='repeat',count=17,steps=[fill])])
            ask(p,'workflow','INVALID_WORKFLOW',steps=[dict(op='fill',target='#q',value='x',grant=True)])
            ask(p,'click','ACCESS_DENIED',target='#q')
            ask(p,'press','ACCESS_DENIED',key='Enter')
            ask(p,'navigate','ACCESS_DENIED',url=base)
            ask(p,'workflow','INVALID_WORKFLOW',steps=[dict(op='checkpoint'),click])
            paused=ask(p,'workflow',steps=steps[:-1]+[dict(op='checkpoint'),steps[-1]])
            assert paused['result']['paused']
            ask(p,'resume')
            ask(p,'resume','NO_CHECKPOINT')
            ask(p,'reset')
            ask(p,'click','DUPLICATE_BLOCKED',target='#submitBtn')
    with ExitStack() as s:
        p=child([binary,'--jsonl','--fixture-api'],s)
        ask(p,'workflow',steps=[dict(op='health')])
        ask(p,'workflow','INVALID_WORKFLOW',steps=[dict(op='health',url=base)])
    with ExitStack() as s:
        p=child([binary,'--jsonl'],s)
        ask(p,'workflow','INVALID_WORKFLOW',steps=[click])
def run(base,n):
    report={}
    cold=[]
    for mode in ['default','fast','balanced','conservative']:
        data={k:[] for k in ['coldNavigate','workflow','pacing','fill','tab','click','ping','observe','wait','clientKiB','treeCpuMs']}
        for i in range(n):
            with ExitStack() as s:
                start=clock()
                p=launch(s,base,mode)
                ask(p,'navigate',url=base)
                data['coldNavigate'].append((clock()-start)/1e6)
                cold.append(data['coldNavigate'][-1])
                before=usage(p.pid)
                start=clock()
                r=ask(p,'workflow',steps=steps)
                data['workflow'].append((clock()-start)/1e6)
                assert r['modelCalls']==0
                data['pacing'].append(r['result']['pacingUs']/1000)
                for pc,a,b,delay,ok in r['result']['timeline']:
                    if pc in [6,7,8,9]:data[['fill','tab','click','wait'][pc-6]].append((b-a-delay)/1000)
                assert ask(p,'workflow',steps=[dict(op='checkpoint'),steps[-1]])['result']['paused']
                ask(p,'resume')
                ask(p,'click','DUPLICATE_BLOCKED',target='#submitBtn')
                ask(p,'assert',target='#count',equals='1')
                after=usage(p.pid)
                data['clientKiB'].append(after['clientKiB'])
                data['treeCpuMs'].append((after['cpuTicks']-before['cpuTicks'])*1000/os.sysconf('SC_CLK_TCK'))
                rev=ask(p,'observe')['result']['revision']
                for _ in range((1000+n-1)//n):
                    t=clock();ask(p,'ping');data['ping'].append((clock()-t)/1e6)
                    t=clock();obs=ask(p,'observe',since=rev);data['observe'].append((clock()-t)/1e6)
                    assert obs['result']['unchanged']
        report[mode]={k:stats(v) for k,v in data.items()}|dict(successes=n,duplicates=0,blockedRetries=n,verificationResumes=n,modelCalls=0)
    report['allColdMs']=stats(cold)
    report['sha256']=hashlib.sha256((R/'target/release/nexus').read_bytes()).hexdigest()
    return report
if __name__=='__main__':
    if not __debug__:raise RuntimeError('Assertions required')
    with ThreadingHTTPServer(('127.0.0.1',0),Fixture) as server:
        threading.Thread(target=server.serve_forever,daemon=True).start()
        url=f'http://127.0.0.1:{server.server_port}/'
        try:
            if '--check' in sys.argv:checks(url);print('policy and workflow checks passed')
            else:print(json.dumps(run(url,int(sys.argv[1])),indent=2))
        finally:server.shutdown()
