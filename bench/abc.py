"""Controlled A/B/C browser benchmark. Keep original engines and imports separate."""
import json,sys,shutil,hashlib
from competitive import R,ExitStack,child,read,query,clock,stats,sample,send

def server(stack):
    p=child([shutil.which('node'),'--input-type=module','-e',
         "import {startFixtureServer} from './test/fixtures/server.js';const f=await startFixtureServer();console.log(f.url);process.stdin.resume();process.stdin.on('end',()=>f.close());"],stack)
    u=read(p).decode().strip()
    assert u.startswith("http://127.0.0.1:")
    return u+"?delay=20"

def do(p,k,i,op,**args):
    if op in ('discover','fill') and k!='A':args['browse']=True
    return query(p,k,i,op,**args)

def trial(p,k,i,task):
    t=clock()
    if task=='discover':
        result,line=do(p,k,i,'discover')
        elapsed=(clock()-t)/1e6
        assert result['count']==6 and not result['truncated']
        assert {e['id'] for e in result['elements']}=={'query-input','submit-btn','ephemeral-btn','mutate-btn','dup-1','dup-2'}
        assert len({e['ref'] for e in result['elements']})==6
    elif task=='extract':
        result,line=do(p,k,i,'extract',target='#result-status')
        elapsed=(clock()-t)/1e6
        assert result['text']=='idle'
    else:
        value=f'trial-{i}'
        r,line=do(p,k,i,'fill',target='#query-input',value=value)
        if task=='workflow':
            _,l2=do(p,k,i,'click',target='#submit-btn')
            _,l3=do(p,k,i,'wait',event='text',text='ready',target='#result-status')
            v,l4=do(p,k,i,'extract',target='#result-value')
            elapsed=(clock()-t)/1e6
            assert v['text']=='RESULT:'+value
            line+=l2+l3+l4
        else:elapsed=(clock()-t)/1e6
        assert r['confirmed'] is True
    return elapsed,line

def run(keys):
    paths={k:R/'abc'/k for k in keys}
    report={k:{'sha256':hashlib.sha256(v.read_bytes()).hexdigest(),'bytes':v.stat().st_size} for k,v in paths.items()}
    with ExitStack() as s:
        url=server(s)
        ps={k:child([str(path),'--jsonl'],s) for k,path in paths.items()}
        for k,p in ps.items():
            assert do(p,k,0,'navigate',url=url)[0]['status']==200
        for task,n in [('discover',100),('fill',100),('extract',100),('workflow',30)]:
            samples={k:[] for k in ps}
            for i in range(-3,n):
                j=i%len(keys)
                for k in keys[j:]+keys[:j]:
                    ms,line=trial(ps[k],k,i,task)
                    if i==-3:report[k][task+'FirstMs']=round(ms,3)
                    if i>=0:samples[k].append(ms)
                    if i==0:report[k][task+'Reply']=sample(line)
            for k in keys:report[k][task+'Ms']=stats(samples[k])
        for k,p in ps.items():
            before=do(p,k,1,'discover',delta=True)[0]['delta']
            after=do(p,k,2,'discover',delta=True)[0]['delta']
            assert not after['changed'] and not after['added'] and not after['removed']
            do(p,k,3,'click',target='#mutate-btn')
            assert do(p,k,4,'discover')[0]['count']==5
            for sel,code in [('.dup-btn','AMBIGUOUS_TARGET'),('#absent','TARGET_NOT_FOUND')]:
                send(p,k,5,'fill',target=sel,value='unused',browse=k!='A')
                assert json.loads(read(p))['error']['code']==code
            do(p,k,6,'navigate',url=url)
            trial(p,k,7,'discover')
            trial(p,k,8,'fill')
            report[k]['parity']=True
    print(json.dumps(report,indent=2))
if __name__=='__main__':
    if not __debug__:raise RuntimeError("Assertions required")
    run('AB' if '--baseline' in sys.argv else 'ABC')
