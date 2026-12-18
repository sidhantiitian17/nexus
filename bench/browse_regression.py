"""Differential and negative checks for the two Browse adapters. Local synthetic pages only."""
from competitive import R, ExitStack, child, query, read, send
from driver_comparison import launch, perform
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import shutil, threading, json, sys
variants="N" if "--workspace" in sys.argv else "BC"
def executable(k):
    return str(R/"target/release/nexus" if k=="N" else R/"abc"/k)

class Fixture(BaseHTTPRequestHandler):
    def log_message(self,*args): pass
    def do_GET(self):
        self.send_response(200)
        self.send_header('Content-Type','text/html')
        self.end_headers()
        self.wfile.write(b"""<!doctype html><title>Boundary fixture</title>
        <style>input,button{display:block;height:30px} #shield {position:absolute;inset:0;background:black}</style>
        <input id=normal aria-label="Ordinary">
        <input id=private type=password value=TEST_SENTINEL_42>
        <input id=otp autocomplete=one-time-code value=TEST_SENTINEL_42>
        <input id=disabled disabled><input id=ro readonly value=TEST_SENTINEL_42>
        <input id=hidden style="display:none">
        <div style="position:relative"><input id=covered><div id=shield></div></div>
        <input id=redirect onfocus="document.querySelector('#other').focus()"><input id=other>
        <button id=replace onclick="const n=document.querySelector('#normal');n.replaceWith(n.cloneNode());">Replace</button>
        <button id=next onclick="location.href='/next'">Next</button>
        <div id=host></div>
        <iframe srcdoc="<input id=framefield>"></iframe>
        <script>document.querySelector('#host').attachShadow({mode:'open'}).innerHTML='<input id=shadowfield>'</script>""")

def request(p,i,op,*,reject=False,**kw):
    send(p,'native',i,op,**kw)
    line=read(p)
    assert b'TEST_SENTINEL_42' not in line
    obj=json.loads(line)
    assert obj['ok'] is not reject,(op,i,obj.get('error',{}).get('code'))
    return obj['error']['code'] if reject else obj['result']

def differential():
    with ExitStack() as s:
        f=child([shutil.which("node"),"--input-type=module","-e",
            "import {startFixtureServer} from './test/fixtures/server.js';const f=await startFixtureServer();console.log(f.url);process.stdin.resume();process.stdin.on('end',()=>f.close());"],s)
        u=read(f).decode().strip()
        assert u.startswith("http://127.0.0.1:")
        driver=launch("browseDriver",s,u)
        raw,_=perform(driver,"browseDriver","discover")
        expected=[(e["role"],e["name"]) for e in raw["entries"] if e.get("selector")]
        assert len(expected)==6
        for k in variants:
            p=child([executable(k),"--jsonl"],s)
            request(p,1,"navigate",url=u+"?delay=20")
            got=request(p,2,"discover",browse=True)["elements"]
            names=[(e["role"],e["label"]) for e in got]
            assert names==expected, k
            assert request(p,3,'fill',target=got[0]['ref'],value='test',browse=True)['confirmed']
            assert request(p,4,'fill',target='#query-input',value='',browse=True)['confirmed']
            assert request(p,5,'extract',target='#query-input',mode='value')['text']==''
        return len(expected)

def guarded(k,url):
    with ExitStack() as s:
        ps=[child([executable(k),'--jsonl'],s) for _ in range(2)]
        for i,p in enumerate(ps):
            request(p,1,'navigate',url=url)
            rows=request(p,2,'discover',browse=True)
            assert not any(e['id'] in ['framefield','shadowfield'] for e in rows['elements'])
            ref=next(e['ref'] for e in rows['elements'] if e['id']=='normal')
            request(p,3,'fill',browse=True,target=ref,value=str(i))
        for i,p in enumerate(ps):
            assert request(p,4,'extract',target='#normal',mode='value')['text']==str(i)
        p=ps[-1]
        errors=[]
        for name in ['private','otp','disabled','ro','hidden','covered','redirect','framefield','shadowfield','absent']:
            errors.append(request(p,5,'fill',target='#'+name,value='blocked',browse=True,reject=True))
        assert errors[:7]==['UNSUPPORTED_OP']*7,errors
        assert errors[7:]==['TARGET_NOT_FOUND']*3,errors
        assert request(p,6,'extract',target='#other',mode='value')['text']==''
        for target in ('[', 'input'):
            request(p,7,'fill',target=target,value='x',browse=True,reject=True)
        request(p,8,'click',target='#replace')
        assert request(p,9,'fill',target=ref,value='stale',browse=True,reject=True)=='STALE_REF'
        assert request(p,10,'extract',target='#normal',mode='value')['text']=='1'  # cloneNode preserves the previous input value
        before=request(p,11,'discover',browse=True,delta=True)
        request(p,12,'navigate',url=url+'next')
        after=request(p,13,'discover',browse=True,delta=True)
        assert after['delta']['base'] is None and before['delta']['document']!=after['delta']['document']
        assert request(p,14,'fill',target='#normal',value='new',browse=True)['confirmed']
        request(p,15,'discover',browse='true',reject=True)
        request(p,16,'discover',browse=True,includeHidden=True,reject=True)
        return True

if __name__=='__main__':
    if not __debug__:raise RuntimeError("Assertions required")
    n=differential()
    with ThreadingHTTPServer(('127.0.0.1',0),Fixture) as server:
        threading.Thread(target=server.serve_forever,daemon=True).start()
        try:
            print(json.dumps(dict(matchedRows=n,guarded={k:guarded(k,f'http://127.0.0.1:{server.server_port}/') for k in variants})))
        finally:server.shutdown()
