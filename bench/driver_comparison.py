"""Three implementations on one controlled page. Browse is a driver component benchmark."""
from competitive import R, ExitStack, child, clock, stats, rss, query, read, cmds, sample
import json, shutil

def launch(k,stack,url):
    if k=="browseDriver":
        p=child([str(R/"browse-target/release/browse-pipe-fixture"),url.split(":")[2].split("/")[0]],stack)
        if read(p)!=b"ready\n":raise RuntimeError("driver startup")
    else:
        p=child(cmds[k],stack)
        v,_=query(p,k,0,"navigate",url=url+"?delay=20",waitUntil="domcontentloaded")
        assert v["title"]["text"]=="Nexus Dynamic Fixture"
    return p

ops={
    "extract":dict(target="#result-status",mode="text"),
    "discover":{},
    "fill":dict(target="#query-input",value="sample"),
    "click":dict(target="#submit-btn"),
    "wait":dict(event="text",target="#result-status",text="ready",timeoutMs=3000),
    "result":dict(target="#result-value",mode="text")
}

def perform(p,k,op):
    if k=="browseDriver":
        p.stdin.write(op.encode()+b"\n")
        p.stdin.flush()
        raw=read(p)
        return json.loads(raw),raw
    return query(p,k,1,"extract" if op=="result" else op,**ops[op])

def validate(k,op,v):
    if op=="discover":
        if k=="browseDriver":
            labels=json.dumps(v)
            assert "Search Query" in labels and "Submit Query" in labels
        else:assert {"query-input","submit-btn"}<={e["id"] for e in v["elements"]}
    elif op in ("extract","result"):
        assert (v if k=="browseDriver" else v["text"])==("idle" if op=="extract" else "RESULT:sample")
    elif k=="browseDriver":assert v is True
    elif op=="fill":assert v["confirmed"] is True

def run():
    keys=["nexus","browseDriver","playwright"]
    result={k:{} for k in keys}
    with ExitStack() as stack:
        server=child([shutil.which("node"),"--input-type=module","-e",
            "import {startFixtureServer} from './test/fixtures/server.js';const f=await startFixtureServer();console.log(f.url);process.stdin.resume();process.stdin.on('end',()=>f.close());"],stack)
        url=read(server).decode().strip()
        assert url.startswith("http://127.0.0.1:")
        cold={k:[] for k in keys}
        for i in range(3):
            for k in keys[i:]+keys[:i]:
                with ExitStack() as session:
                    t=clock()
                    launch(k,session,url)
                    cold[k].append((clock()-t)/1e6)
        procs={k:launch(k,stack,url) for k in keys}
        for k,p in procs.items():
            result[k]["coldTitleMs"]=stats(cold[k])
            result[k]["readyKiB"]=rss(p.pid)
        for name,n,steps in [("extract",100,["extract"]),("discover",30,["discover"]),("workflow",20,["fill","click","wait","result"])]:
            vals={k:[] for k in keys}
            for i in range(n):
                j=i%3
                for k in keys[j:]+keys[:j]:
                    t=clock()
                    responses=[perform(procs[k],k,op) for op in steps]
                    ms=(clock()-t)/1e6
                    for op,(v,_) in zip(steps,responses):validate(k,op,v)
                    vals[k].append(ms)
                    if i==0:result[k][name+"FirstReply"]=sample(b"".join(line for _,line in responses))
            for k in keys:result[k][name+"Ms"]=stats(vals[k])
        for k,p in procs.items():result[k]["postWorkflowKiB"]=rss(p.pid)
    print(json.dumps(result,indent=2))

if __name__=="__main__":run()
