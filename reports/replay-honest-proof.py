import json, subprocess, os, tempfile, sys
BIN="/tmp/nexus-replay-honest"
def run(cmds, extra=[]):
    home=tempfile.mkdtemp(prefix="nexus-replay-honest-")
    os.chmod(home,0o777)
    env=dict(os.environ, HOME=home, NEXUS_HOME=home+"/.nexus")
    inp="\n".join(json.dumps(c) for c in cmds)+"\n"
    p=subprocess.run(["setpriv","--reuid=65534","--regid=65534","--clear-groups",BIN,"--jsonl"]+extra,
                     input=inp, capture_output=True, text=True, env=env, timeout=60)
    return [json.loads(l) for l in p.stdout.strip().splitlines() if l.strip()]
checks=[]
def ck(name, cond, detail=""):
    checks.append((name,bool(cond),detail)); print(("PASS " if cond else "FAIL ")+name, detail)
partial={"id":"r1","op":"replay","stopOnFailure":False,
         "steps":[{"op":"ping"},{"op":"spend","amountMinor":5,"currency":"INR","spendId":"s-1"},{"op":"ping"}]}
r=run([partial])[0]
ck("partial ok:false", r.get("ok") is False, str(r.get("ok")))
ck("code REPLAY_STEP_FAILURES", r.get("error",{}).get("code")=="REPLAY_STEP_FAILURES")
ck("failedSteps [2]", r.get("error",{}).get("details",{}).get("failedSteps")==[2])
ck("result counts", r.get("result",{}).get("stepsSucceeded")==2 and r.get("result",{}).get("stepsFailed")==1)
ck("all 3 step records kept", len(r.get("result",{}).get("steps",[]))==3)
rc=run([partial],["--compact"])[0]
ck("compact ok:false+failedSteps", rc.get("ok") is False and rc.get("error",{}).get("details",{}).get("failedSteps")==[2], json.dumps(rc)[:200])
rt=run([partial],["--terse"])[0]
ck("terse error code+failedSteps", rt.get("e",{}).get("c")=="REPLAY_STEP_FAILURES" and rt.get("e",{}).get("d",{}).get("failedSteps")==[2], json.dumps(rt)[:200])
ok=run([{"id":"r2","op":"replay","stopOnFailure":False,"steps":[{"op":"ping"},{"op":"ping"}]}])[0]
ck("all-pass ok:true", ok.get("ok") is True and ok.get("result",{}).get("stepsFailed")==0)
stop=run([{"id":"r3","op":"replay","stopOnFailure":True,"steps":[{"op":"ping"},{"op":"spend","amountMinor":5,"currency":"INR","spendId":"s-1"},{"op":"ping"}]}])[0]
ck("stopOnFailure:true unchanged", stop.get("ok") is False and stop.get("error",{}).get("details",{}).get("failedStep")==2)
passed=sum(1 for _,c,_ in checks if c)
print(f"{passed}/{len(checks)}")
sys.exit(0 if passed==len(checks) else 1)
