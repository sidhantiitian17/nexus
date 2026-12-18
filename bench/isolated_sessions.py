"""Local-only checks for extraction, profile isolation, active RSS and concurrent dispatch."""
import json, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from competitive import ExitStack, child, cmds, query, send, receive, read, clock, stats, rss

class Handler(BaseHTTPRequestHandler):
    def log_message(self,*args): pass
    def do_GET(self):
        self.send_response(200)
        self.send_header('Content-Type','text/html')
        self.end_headers()
        self.wfile.write(b"""<title>Isolation</title><input id=private type=password value=TEST_SENTINEL_42>
        <input id=otp autocomplete=one-time-code value=TEST_SENTINEL_42>
        <button>A</button><button>B</button><p id=state></p>
        <script>let s=localStorage.getItem('test');if(!s){s=location.pathname;localStorage.setItem('test',s)}
        document.querySelector('#state').textContent=s;</script>""")

def check(p):
    for i,(op,args,code) in enumerate([
        ('extract',dict(target='#private',mode='value'),'UNSUPPORTED_OP'),
        ('extract',dict(target='#otp',mode='value'),'UNSUPPORTED_OP'),
        ('extract',dict(target='button'),'AMBIGUOUS_TARGET'),
        ('extract',dict(target='#absent'),'TARGET_NOT_FOUND'),
        ('discover',dict(delta=1),'MALFORMED_INPUT'),
        ('program',dict(steps=[dict(op='click',target='button')]),'MALFORMED_INPUT'),
        ('program',dict(steps=[dict(op='extract',target='#private',mode='value')]),'MALFORMED_INPUT')]):
        send(p,'nexus',i,op,**args)
        raw=read(p)
        assert b'TEST_SENTINEL_42' not in raw
        assert json.loads(raw)['error']['code']==code
    assert b'TEST_SENTINEL_42' not in query(p,'nexus',8,'extract',target='body',mode='html')[1]

def run():
    result={}
    with ThreadingHTTPServer(('127.0.0.1',0),Handler) as server:
        threading.Thread(target=server.serve_forever,daemon=True).start()
        try:
            for k in ['nexus','playwright']:
                with ExitStack() as s:
                    ps=[child(cmds[k],s) for _ in range(2)]
                    for i,p in enumerate(ps):
                        query(p,k,1,'navigate',url=f'http://127.0.0.1:{server.server_port}/session{i}')
                    if k=='nexus':check(ps[0])
                    lat=[]
                    active=[]
                    for i in range(100):
                        t=clock()
                        for p in ps:send(p,k,i,'extract',target='#state',mode='text')
                        if i%10==0:active.append(sum(rss(p.pid) for p in ps))
                        responses=[receive(p,k,i)[0]['text'] for p in ps]
                        if i%10:lat.append((clock()-t)/1e6)
                        assert responses==['/session0','/session1']
                    result[k]=dict(twoClientBatchMs=stats(lat),activeClientSumKiB=stats(active),isolated=True)
            result['nexus']['securityChecks']=8
        finally:server.shutdown()
    print(json.dumps(result))
if __name__=='__main__':run()
