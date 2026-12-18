// Benchmark only. Never log pairing material, raw browser replies or process streams.
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import {spawn} from 'node:child_process'
import {once} from 'node:events'
import {createInterface} from 'node:readline'
import {setTimeout as sleep} from 'node:timers/promises'
import {startFixtureServer} from '../test/fixtures/server.js'
import {getEncoding} from '../.nexus/runtime/token-node/node_modules/js-tiktoken/dist/index.js'
const check=x=>{if(!x) throw Error('check')}
const read=file=>fs.readFileSync(file,'utf8')
const status=pid=>read('/proc/'+pid+'/status')
const rss=pid=>+read('/proc/'+pid+'/smaps_rollup').match(/^Rss:\s+(\d+)/m)[1]
const cpu=pid=>read('/proc/'+pid+'/stat').split(') ')[1].split(' ').slice(11,13).reduce((a,b)=>a+Number(b),0)
const now=()=>performance.now()
const limit=async (p,ms=20000)=>{
  let timer
  try{return await Promise.race([p,new Promise((_,reject)=>{timer=setTimeout(()=>reject(Error('timeout')),ms)})])}
  finally{clearTimeout(timer)}
}
const stats=arr=>{
 const s=arr.slice().sort((a,b)=>a-b)
 const out={n:s.length}
 for(const [name,q,n] of [['p50',.5,2],['p95',.95,20],['p99',.99,100],['p999',.999,1000]])
   if(s.length>=n)out[name]=+s[Math.ceil(q*s.length)-1].toFixed(3)
 return out
}
const kids=[]
let dir,fixture,stage='isolation',stopping=false
const bin=path.resolve('.nexus/runtime/browse-target/release/browse')
function start(exe,args,chrome=false){
 const p=spawn(exe,args,{cwd:dir,env:{HOME:dir,TMPDIR:dir,LANG:'C.UTF-8',PATH:'/usr/bin:/bin',XDG_CONFIG_HOME:dir+'/config',XDG_CACHE_HOME:dir+'/cache'},
   detached:true,stdio:chrome?['ignore','ignore','ignore','pipe','pipe']:['pipe','pipe','ignore']})
 kids.push(p)
 for(const stream of p.stdio)stream?.on('error',()=>{})
 p.on('error',()=>{})
 return p
}
function channel(p,chrome=false){
 let seq=0,buffer='',pending=new Map()
 const input=p.stdio[chrome?3:0],output=p.stdio[chrome?4:1],sep=chrome?'\0':'\n'
 output.setEncoding('utf8')
 output.on('data',chunk=>{
   buffer+=chunk
   if(buffer.length>8388608){p.kill();return}
   let end
   while((end=buffer.indexOf(sep))>=0){
     const line=buffer.slice(0,end)
     buffer=buffer.slice(end+1)
     try{const r=JSON.parse(line);pending.get(r.id)?.({r,line:line+sep});pending.delete(r.id)}catch{}
   }
 })
 return async(method,params={},sessionId)=>{
   const id=++seq
   const answer=new Promise(resolve=>pending.set(id,resolve))
   input.write(JSON.stringify({id,method,params,...(chrome?{sessionId}:{jsonrpc:'2.0'})})+sep)
   const {r,line}=await limit(answer)
   check(!r.error && !r.result?.isError)
   return {data:r.result,line}
 }
}
async function shutdown(){
 if(stopping)return
 stopping=true
 for(const p of kids.reverse())if(p.pid && p.exitCode===null)try{process.kill(-p.pid,'SIGTERM')}catch{}
 await sleep(500)
 for(const p of kids)if(p.pid && p.exitCode===null)try{process.kill(-p.pid,'SIGKILL')}catch{}
 if(fixture)await fixture.close()
 if(dir)fs.rmSync(dir,{recursive:true,force:true,maxRetries:5,retryDelay:100})
}
for(const sig of ['SIGINT','SIGTERM'])process.once(sig,()=>shutdown().finally(()=>process.exit(1)))
async function run(){
 check(process.getuid()!==0 && process.getuid()===1000 && Object.keys(os.networkInterfaces()).join()==='lo')
 check(/^CapEff:\s+0+$/m.test(status('self')) && /^NoNewPrivs:\s+1$/m.test(status('self')))
 check(fs.readdirSync('/sys/class/net').every(k=>k==='lo') || read('/proc/net/dev').trim().split('\n').length===3)
 check(read('/proc/net/route').trim().split('\n').length===1)
 const chromePath=process.argv[2]
 check(chromePath.endsWith('/chromium-1254/chrome-linux64/chrome'))
 const long=process.argv[3]==='measure'
 dir=fs.mkdtempSync('/tmp/nx-stock-')
 const ext=dir+'/extension'
 fs.cpSync('.nexus/runtime/ext-build/dist',ext,{recursive:true})
 const enc=getEncoding('o200k_base')
 fixture=await startFixtureServer()
 const out={isolated:true,version:'0.4.0',executableBytes:fs.statSync(bin).size}
 stage='relay'
 const t=now()
 const relay=start(bin,['serve'])
 relay.stdout.resume()
 for(let i=0;i<100;i++){
    check(relay.exitCode===null)
    try{const r=await fetch('http://127.0.0.1:19988/version',{redirect:'error'});if(r.ok)break}catch{}
    await sleep(50)
 }
 stage='one-time pairing'
 const pair=start(bin,['pair','--wait-seconds','25'])
 const paired=once(pair,'exit')
 const lines=createInterface({input:pair.stdout})
 const code=await limit(new Promise(resolve=>lines.on('line',line=>{
   const match=line.match(/Pairing code: ([A-Z0-9]{4}-[A-Z0-9]{4})/);if(match)resolve(match[1])
 })),6000)
 fs.writeFileSync(ext+'/relay-pairing.json',JSON.stringify({code,port:19988}),{mode:0o600,flag:'wx'})
 stage='chrome startup'
 const proc=start(chromePath,['--headless=new','--remote-debugging-pipe','--user-data-dir='+dir+'/profile',
   '--disable-extensions-except='+ext,'--load-extension='+ext,'--no-first-run','--no-default-browser-check',
   '--disable-background-networking','--disable-sync','--disable-gpu','about:blank'],true)
 const cdp=channel(proc,true)
 out.chrome=(await cdp('Browser.getVersion')).data.product
 stage='sandbox'
 const targetId=(await cdp('Target.createTarget',{url:'chrome://sandbox'})).data.targetId
 const sid=(await cdp('Target.attachToTarget',{targetId,flatten:true})).data.sessionId
 let adequate=false
 for(let i=0;i<30;i++){
    const {data}=await cdp('Runtime.evaluate',{expression:'document.body?.innerText',returnByValue:true},sid)
    const page=data.result?.value||''
    if(/adequately sandboxed/i.test(page)&&!/not adequately sandboxed/i.test(page)){adequate=true;break}
    await sleep(100)
 }
 check(adequate)
 await cdp('Target.closeTarget',{targetId})
 async function verify(){
    const renderers=(await cdp('SystemInfo.getProcessInfo')).data.processInfo.filter(p=>p.type==='renderer')
    check(renderers.length)
    for(const p of renderers){
      const s=status(p.id)
      check(/^Seccomp:\s+2$/m.test(s)&&/^NoNewPrivs:\s+1$/m.test(s)&&/^Seccomp_filters:\s+[1-9]/m.test(s))
    }
    return renderers.length
 }
 stage='extension pairing'
 check((await limit(paired,28000))[0]===0)
 fs.unlinkSync(ext+'/relay-pairing.json')
 out.renderers=await verify()
 stage='mcp initialization'
 const mcp=start(bin,['mcp','--tools','plain'])
 const rpc=channel(mcp)
 await rpc('initialize',{protocolVersion:'2025-06-18',clientInfo:{name:'NexusBench',version:'1'},capabilities:{}})
 mcp.stdin.write(JSON.stringify({jsonrpc:'2.0',method:'notifications/initialized'})+'\n')
 const tool=async(name,args)=>{stage='tool '+name;return rpc('tools/call',{name,arguments:args})}
 const nav=await tool('navigate',{url:fixture.url+'?delay=20'})
 const tab=nav.data.structuredContent?.tab
 stage='owned tab'
 check(tab!==undefined && tab!==null)
 out.firstNavigationMs=+(now()-t).toFixed(2)
 out.pageRenderers=await verify()
 await sleep(250)
 out.idleKiB={relay:rss(relay.pid),connector:rss(mcp.pid)}
 const tasks={
    extract:()=>tool('eval',{tab,expression:"document.querySelector('#result-status').textContent",world:'isolated'}),
    discover:()=>tool('snapshot',{tab,interactive:true,compact:true}),
    fill:i=>tool('fill',{tab,selector:'#query-input',value:'trial-'+i}),
    workflow:async i=>{
      const a=await tasks.fill(i)
      const b=await tool('click',{tab,selector:'#submit-btn'})
      const c=await tool('wait_for',{tab,text:'ready',timeout:5000})
      const d=await tool('eval',{tab,expression:"document.querySelector('#result-value').textContent",world:'isolated'})
      return {data:d.data,line:a.line+b.line+c.line+d.line}
    }
 }
 for(const [name,task] of Object.entries(tasks)){
   const times=[],usage=[],ticks=()=>cpu(mcp.pid)+cpu(relay.pid)
   const begin=ticks(),ts=now()
   const count=long?(['extract','discover'].includes(name)?1000:100):2
   for(let i=-1;i<count;i++){
     const start=now()
     const res=await task(i)
     const elapsed=now()-start
     stage='verify '+name
     const body=JSON.stringify(res.data)
     if(name==='extract')check(res.data.structuredContent?.value==='idle')
     if(name==='discover')check(body.includes('Submit Query')&&body.includes('Search Query'))
     if(name==='workflow')check(res.data.structuredContent?.value==='RESULT:trial-'+i)
     if(name==='fill'){
       const v=await tool('eval',{tab,expression:"document.querySelector('#query-input').value",world:'isolated'})
       check(v.data.structuredContent?.value==='trial-'+i)
     }
     if(i>=0)times.push(elapsed)
     if(i===0)out[name+'Reply']={bytes:Buffer.byteLength(res.line),tokens:enc.encode(res.line).length}
     if(i>=0 && i%5===0)usage.push(rss(mcp.pid)+rss(relay.pid))
   }
   out[name+'Ms']=stats(times)
   const cpuTicks=ticks()-begin,wallMs=Math.round(now()-ts)
   out[name+'Resources']={cpuTicks,wallMs,clientRelayKiB:stats(usage),cpuPctOneCore:+(1000*cpuTicks/wallMs).toFixed(2)}
   if(long) console.error('validated',name,times.length)
 }
 out.afterKiB={relay:rss(relay.pid),connector:rss(mcp.pid)}
 stage='shutdown'
 out.finalRenderers=await verify()
 check(await cdp('Browser.getVersion'))
 return out
}
try{console.log(JSON.stringify(await run(),null,2))}
catch{console.error('stock benchmark stopped at '+stage);process.exitCode=1}
finally{await shutdown()}
