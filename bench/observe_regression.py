"""Exercise production JSONL routes against synthetic, isolated local documents."""
from browse_regression import request, executable, ExitStack, child, BaseHTTPRequestHandler, ThreadingHTTPServer, threading

class Page(BaseHTTPRequestHandler):
    def log_message(self,*args):pass
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type","text/html")
        self.end_headers()
        if self.path=='/scroll':
            self.wfile.write(b"""<!doctype html><div style="height:80px;overflow:auto">
            <div style="height:800px"></div><input id=clipped></div>
            <div style="height:3000px"></div><input id=outside>""")
            return
        self.wfile.write(b"""<!doctype html><style>#flag{display:inline}</style>
        <input id=flag type=checkbox><section id=area></section>
        <iframe srcdoc="<button>inside</button>"></iframe>
        <div id=host></div>
        <button id=change>Change</button>
        <script>
        host.attachShadow({mode:'open'}).innerHTML='<button>shadow</button>';
        let i=0;
        change.onclick=()=>{
          switch(i++){
            case 0: area.innerHTML='<button id=dynamic>New</button>';break;
            case 1: flag.checked=true;break;
            case 2: document.styleSheets[0].cssRules[0].style.display='none';break;
            case 3: area.setAttribute('aria-hidden','true');break;
            case 4: area.replaceChildren();break;
            case 5: area.setAttribute('role','link');break;
          }
        }
        </script>""")

def test(url):
    with ExitStack() as stack:
        p,q=[child([executable('N'),'--jsonl']+args,stack) for args in ([],['--fixture-api'])]
        api={'contract':'fixture.health','path':'api'}
        assert request(p,0,'api',reject=True,**api)=='ACCESS_DENIED'
        assert request(q,0,'api',**api)=={'healthy':True}
        for kw in ({'url':url},{'contract':'other'},{'path':'browser'},{'method':'POST'}):
            request(q,0,'api',reject=True,**{**api,**kw})
        request(p,0,'click',path='semantic',target='#change',reject=True)
        request(p,0,'observe',path='browser',reject=True)
        request(p,0,'observe',since=0,reject=True)
        request(p,0,'replay',path='semantic',steps=[dict(op='ping')],reject=True)
        request(q,0,'navigate',url=url+'scroll')
        for target in ['#clipped','#outside']:
            assert request(q,0,'fill',target=target,browse=True,value='safe')['confirmed']
            assert request(q,0,'extract',target=target,mode='value')['text']=='safe' 
        for proc in [p,q]:request(proc,1,'navigate',url=url)
        prev=request(p,2,'observe',path='semantic')
        assert len(prev['rows'])==2
        assert not request(q,2,'observe',since=prev['revision'])['unchanged']
        for i in range(6):
            request(p,3,'click',path='browser',target='#change')
            new=request(p,4,'observe',since=prev['revision'])
            assert not new['unchanged'] and new['rows']!=prev['rows'],i
            assert new==request(p,5,'observe',force=True)
            assert request(p,6,'observe',since=new['revision'])['unchanged']
            prev=new
        assert len(request(q,7,'observe')['rows'])==2
        request(p,8,'navigate',url=url)
        assert not request(p,9,'observe',since=prev['revision'])['unchanged']
        assert request(p,10,'program',steps=[dict(op='observe',atUs=1000)])['completed']==1
if __name__=='__main__':
    if not __debug__:raise RuntimeError('Assertions required')
    with ThreadingHTTPServer(('127.0.0.1',0),Page) as srv:
        threading.Thread(target=srv.serve_forever,daemon=True).start()
        try:test(f'http://127.0.0.1:{srv.server_port}/')
        finally:srv.shutdown()
    print('PASS observation parity, navigation, session isolation and route guards')
