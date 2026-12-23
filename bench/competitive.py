"""Local benchmark. Never starts a relay or installs a browser extension."""
import os, sys, json, math, time, tempfile, subprocess, signal, select, shutil
from pathlib import Path
from contextlib import ExitStack
ROOT = Path(__file__).resolve().parents[1]
os.chdir(ROOT)
R = ROOT / ".nexus/runtime"
sys.path.insert(0, str(R/"tokens"))
os.environ["TIKTOKEN_CACHE_DIR"]=str(R/"token-cache")
import tiktoken
enc=tiktoken.get_encoding("o200k_base")
clock=time.monotonic_ns
cmds={"nexus":[str(R/"target/release/nexus"),"--jsonl"],
      "browse":[str(R/"browse-target/release/browse"),"mcp"],
      "playwright":[shutil.which("node"),"bench/native-oracle.mjs","--oracle-child"]}
def stats(xs):
    xs=sorted(xs)
    return {"n":len(xs),**{k:round(xs[math.ceil(len(xs)*q)-1],3)
          for k,q,m in [("p50",.5,2),("p95",.95,20),("p99",.99,100),("p999",.999,1000)] if len(xs)>=m}}
def sample(line):
    return {"bytes":len(line),"tokens":len(enc.encode_ordinary(line.decode()))}
def rss(pid):
    return int(Path(f"/proc/{pid}/smaps_rollup").read_text().split("Rss:")[1].split()[0])
def read(proc):
    if not select.select([proc.stdout],[],[],20)[0]:raise TimeoutError()
    line=proc.stdout.readline(524289)
    if not line.endswith(b"\n"):raise RuntimeError("incomplete response")
    return line
def stop(p):
    p.stdin.close()
    try:p.wait(6)
    except subprocess.TimeoutExpired:
        os.killpg(p.pid,signal.SIGKILL)
        p.wait()
    assert p.returncode==0,p.returncode
def child(args,stack):
    tmp=stack.enter_context(tempfile.TemporaryDirectory(prefix="nx-"))
    p=subprocess.Popen(args,env=dict(HOME=tmp,TMPDIR=tmp,PATH="/usr/bin:/bin",LANG="C.UTF-8",XDG_CONFIG_HOME=tmp,XDG_CACHE_HOME=tmp),
                       stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.DEVNULL,start_new_session=True)
    stack.callback(stop,p)
    return p
def send(p,k,i,op="ping",**args):
    msg=({"id":i,"jsonrpc":"2.0","method":"ping"} if k=="browse" else {"id":str(i),"op":op,**args})
    p.stdin.write(json.dumps(msg,separators=(",",":")).encode()+b"\n")
    p.stdin.flush()
def receive(p,k,i):
    line=read(p)
    obj=json.loads(line)
    assert str(obj["id"])==str(i) and "error" not in obj and "result" in obj
    if k!="browse":assert obj["ok"]
    return obj["result"],line
def query(p,k,i,op="ping",**args):
    send(p,k,i,op,**args)
    result,line=receive(p,k,i)
    if op=="ping":assert result=={} if k=="browse" else result["pong"]
    return result,line
def bench(k,args,url):
    out={"executableBytes":Path(args[0]).stat().st_size}
    cold=[]
    for i in range(5):
        with ExitStack() as s:
            t=clock()
            p=child(args,s)
            query(p,k,i)
            cold.append((clock()-t)/1e3)
    out["spawnFirstPingUs"]=stats(cold)
    with ExitStack() as s:
        p=child(args,s)
        for i in range(40):query(p,k,i)
        time.sleep(.1)
        out["idleKiB"]=rss(p.pid)
        warm=[]
        for i in range(1000):
            t=clock()
            _,line=query(p,k,i)
            warm.append((clock()-t)/1e3)
        out.update(warmPingUs=stats(warm),pingReply=sample(line),postPingKiB=rss(p.pid))
        if k!="browse":
            nav,_=query(p,k,1,"navigate",url=url,waitUntil="domcontentloaded")
            assert nav["status"]==200
            full,line=query(p,k,2,"discover")
            assert full["count"]>=6
            out["discover"]=sample(line)
            out["browserReadyClientKiB"]=rss(p.pid)
            if k=="nexus":
                a,_=query(p,k,3,"discover",delta=True)
                b,line=query(p,k,4,"discover",delta=True)
                d=b["delta"]
                assert d["base"]==a["epoch"] and not d["changed"] and not d["added"] and not d["removed"]  # stable refs: unchanged page ships no refs
                out["unchangedDelta"]=sample(line)
                query(p,k,5,"click",target="#mutate-btn")
                c,_=query(p,k,6,"discover",delta=True)
                assert len(c["delta"]["removed"])==1 and c["count"]==full["count"]-1
                query(p,k,7,"navigate",url=url)
                assert query(p,k,8,"discover",delta=True)[0]["delta"]["base"] is None
                query(p,k,9,"click",target="#submit-btn")
                result,line=query(p,k,10,"program",steps=[
                    {"op":"wait","event":"text","target":"#result-status","text":"ready","timeoutMs":2000},
                    {"op":"extract","target":"#result-status"}])
                assert result["last"]["text"]=="ready" and result["completed"]==2
                out["programReply"]=sample(line)
                out["checks"]=["delta","removal","navigation","eventProgram"]
    with ExitStack() as s:
        clients=[child(args,s) for _ in range(4)]
        for p in clients:query(p,k,1)
        batches=[]
        for i in range(200):
            t=clock()
            for p in clients:send(p,k,i)
            for p in clients:
                r,_=receive(p,k,i)
                assert r=={} if k=="browse" else r["pong"]
            batches.append((clock()-t)/1e3)
        out["fourClientBatchUs"]=stats(batches)
    return out
def main():
    with ExitStack() as s:
        server=child([shutil.which("node"),"--input-type=module","-e",
            "import {startFixtureServer} from './test/fixtures/server.js';const f=await startFixtureServer();console.log(f.url);process.stdin.resume();process.stdin.on('end',()=>f.close());"],s)
        url=read(server).decode().strip()
        assert url.startswith("http://127.0.0.1:")
        results={k:bench(k,args,url) for k,args in cmds.items()}
        print(json.dumps(results,indent=2))

if __name__=="__main__":main()
