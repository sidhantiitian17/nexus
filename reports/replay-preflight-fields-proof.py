import json, subprocess, os, tempfile
BIN="/tmp/nexus-replay-preflight"
def run(cmds, extra=[]):
    home=tempfile.mkdtemp(prefix="nexus-replay-fields-")
    os.chmod(home,0o777)
    env=dict(os.environ, HOME=home, NEXUS_HOME=home+"/.nexus")
    inp="\n".join(json.dumps(c) for c in cmds)+"\n"
    p=subprocess.run(["setpriv","--reuid=65534","--regid=65534","--clear-groups",BIN,"--jsonl"]+extra,
                     input=inp, capture_output=True, text=True, env=env, timeout=60)
    return [json.loads(l) for l in p.stdout.strip().splitlines() if l.strip()]
checks=[]
def ck(name, cond, detail=""):
    checks.append((name,bool(cond))); print(("PASS " if cond else "FAIL ")+name, detail)
bad={"id":"f1","op":"replay","stopOnFailure":False,"steps":[
  {"op":"ping"},{"op":"navigate"},{"op":"click"},{"op":"fill","target":"#a"},
  {"op":"press"},{"op":"assert","target":"#a"},{"op":"wait","event":"selector"},
  {"op":"spend","amountMinor":5},{"op":"pay_status"}]}
r,lat=run([bad,{"op":"latency"}])
d=r.get("error",{}).get("details",{})
ck("preflight ok:false", r.get("ok") is False)
ck("code REPLAY_PREFLIGHT_FAILED", r.get("error",{}).get("code")=="REPLAY_PREFLIGHT_FAILED")
ck("stepsExecuted 0", d.get("stepsExecuted")==0, str(d.get("stepsExecuted")))
ck("invalidSteps 2-9 saare", [s["step"] for s in d.get("invalidSteps",[])]==list(range(2,10)),
   str([s["step"] for s in d.get("invalidSteps",[])]))
ops=lat.get("result",{}).get("ops",[])
ck("witness: ping execute hi nahi hua", all(o.get("op")!="ping" for o in ops), json.dumps(ops)[:160])
# Shape-valid runtime failure ab bhi runtime par hi fail ho (preflight use na roke)
rt=run([{"id":"f2","op":"replay","stopOnFailure":False,"steps":[
  {"op":"ping"},{"op":"spend","amountMinor":5,"currency":"INR","spendId":"s-1"},{"op":"ping"}]}])[0]
ck("runtime partial REPLAY_STEP_FAILURES", rt.get("error",{}).get("code")=="REPLAY_STEP_FAILURES",
   json.dumps(rt.get("error",{}))[:160])
ck("runtime failedSteps [2]", rt.get("error",{}).get("details",{}).get("failedSteps")==[2])
ok=run([{"id":"f3","op":"replay","steps":[{"op":"ping"},{"op":"ping"}]}])[0]
ck("valid spec ok:true", ok.get("ok") is True)
print(f"{sum(1 for _,c in checks if c)}/{len(checks)} checks pass")
raise SystemExit(0 if all(c for _,c in checks) else 1)
