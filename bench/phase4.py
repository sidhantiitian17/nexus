"""Alternate matched native clients on the same fixture. Compare full semantic rows."""
import hashlib,json
from competitive import R,ExitStack,child,query,clock,stats
from profile_abc import abc
def run():
    paths={'previous':R/'phase4/previous','current':R/'target/release/nexus'}
    report={k:dict(binaryBytes=p.stat().st_size,sha256=hashlib.sha256(p.read_bytes()).hexdigest()) for k,p in paths.items()}
    with ExitStack() as stack:
        url=abc.server(stack).replace('delay=20','delay=0')
        ps={k:child([str(path),'--jsonl'],stack) for k,path in paths.items()}
        for k,p in ps.items():assert query(p,'N',1,'navigate',url=url)[0]['status']==200
        rev={k:query(p,'N',2,'observe')[0]['revision'] for k,p in ps.items()}
        for op in ['ping','observe','extract','discover','workflow']:
            times={k:[] for k in ps}
            for i in range(-4,100 if op=='workflow' else 1000):
                replies=[]
                for k in list(ps)[::1 if i%2 else -1]:
                    p=ps[k]
                    if op=='workflow':
                        ms,line=abc.trial(p,'N',i,op)
                    else:
                        args={'target':'#result-status'} if op=='extract' else {'since':rev[k]} if op=='observe' else {}
                        t=clock()
                        result,line=query(p,'N',i,op,**args)
                        ms=(clock()-t)/1e6
                        if op=='observe':assert result['unchanged']
                        if op=='extract':assert result['text']=='idle'
                        if op=='discover':
                            assert len(result['elements'])==6 and not result['truncated']
                            replies.append(result['elements'])
                    if i>=0:times[k].append(ms)
                if op=='discover':assert replies[0]==replies[1]
            for k in ps:report[k][op+'Ms']=stats(times[k])
    return report
if __name__=='__main__':
    if not __debug__:raise RuntimeError("Assertions required")
    print(json.dumps(run(),indent=2))
