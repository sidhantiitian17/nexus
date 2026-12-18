"""Same release, stock and opt-in Chrome scheduling. Independent sequential sessions."""
from profile_abc import abc,ExitStack,R,stats,child
from competitive import query,clock
import json,hashlib
binary=R/'target/release/nexus'
def run():
    out={'sha256':hashlib.sha256(binary.read_bytes()).hexdigest()}
    with ExitStack() as stack:
        base=abc.server(stack)
        for delay in (0,20):
            url=base.replace('delay=20',f'delay={delay}')
            runs={m:[] for m in ['stock','eager']}
            for mode in ['stock','eager','eager','stock']:
                with ExitStack() as s:
                    p=child([str(binary),'--jsonl']+(['--eager-input-tasks'] if mode=='eager' else []),s)
                    assert query(p,'N',0,'navigate',url=url)[0]['status']==200
                    for i in range(-4,500 if not delay else 50):
                        ms,_=abc.trial(p,'N',i,'workflow')
                        if i>=0:runs[mode].append(ms)
            out[str(delay)]={k:stats(v)|dict(underFrame=sum(x<1000/60 for x in v)) for k,v in runs.items()}
    return out
if __name__=='__main__':
    if not __debug__:raise RuntimeError("Assertions required")
    print(json.dumps(run(),indent=2))
