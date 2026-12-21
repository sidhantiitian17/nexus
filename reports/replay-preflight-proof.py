import json, subprocess, os, tempfile, sys
BIN="/tmp/nexus-replay-preflight"
def run(cmds, extra=[]):
    home=tempfile.mkdtemp(prefix="nexus-replay-preflight-")
    os.chmod(home,0o777)
    env=dict(os.environ, HOME=home, NEXUS_HOME=home+"/.nexus")
    inp="\n".join(json.dumps(c) for c in cmds)+"\n"
    p=subprocess.run(["setpriv","--reuid=65534","--regid=65534","--clear-groups",BIN,"--jsonl"]+extra,
                     input=inp, capture_output=True, text=True, env=env, timeout=60)
    return [json.loads(l) for l in p.stdout.strip().splitlines() if l.strip()]
checks=[]
def ck(name, cond, detail=""):
    checks.append((name,bool(cond),detail)); print(("PASS " if cond else "FAIL ")+name, detail)
bad={"id":"p1","op":"replay","stopOnFailure":False,"steps":[
  {"op":"ping"},{"op":"bogus-op-xyz"},{"op":"replay","steps":[]},{"op":"exit"},
  {"op":"ping","path":"browser"},{"op":"ping","timeoutMs":"soon"},
  {"op":"navigate","url":"{{missing}}"},"not-an-object"]}
r,lat=run([bad,{"op":"latency"}])
d=r.get("error",{}).get("details",{})
ck("preflight ok:false", r.get("ok") is False)
ck("code REPLAY_PREFLIGHT_FAILED", r.get("error",{}).get("code")=="REPLAY_PREFLIGHT_FAILED")
ck("stepsExecuted 0", d.get("stepsExecuted")==0, str(d.get("stepsExecuted")))
ck("invalidSteps 2-8 saare", [s["step"] for s in d.get("invalidSteps",[])]==[2,3,4,5,6,7,8],
   str([s["step"] for s in d.get("invalidSteps",[])]))
ops=lat.get("result",{}).get("ops",[])
ck("witness: ping execute hi nahi hua", all(o.get("op")!="ping" for o in ops), json.dumps(ops)[:160])
rc=run([bad],["--compact"])[0]
cd=rc.get("error",{}).get("details",{})
ck("compact invalidSteps+stepsExecuted bache",
   cd.get("stepsExecuted")==0 and len(cd.get("invalidSteps",[]))==7, json.dumps(rc)[:200])
ok=run([{"id":"p2","op":"replay","steps":[{"op":"ping"},{"op":" PING "}]}])[0]
ck("valid spec chala ok:true", ok.get("ok") is True and ok.get("result",{}).get("stepsSucceeded")==2)
partial=run([{"id":"p3","op":"replay","stopOnFailure":False,"steps":[
  {"op":"ping"},{"op":"spend","amountMinor":5,"currency":"INR","spendId":"s-1"},{"op":"ping"}]}])[0]
ck("runtime partial ab bhi REPLAY_STEP_FAILURES",
   partial.get("error",{}).get("code")=="REPLAY_STEP_FAILURES"
   and partial.get("error",{}).get("details",{}).get("failedSteps")==[2])
passed=sum(1 for _,c,_ in checks if c)
print(f"{passed}/{len(checks)}")
sys.exit(0 if passed==len(checks) else 1)
