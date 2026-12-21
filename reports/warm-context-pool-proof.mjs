#!/usr/bin/env node
// WARM-CTX-02 — pool-checkout baseline, stage-profiled.
// Run 1 (warm-context-proof.mjs) measured ON-DEMAND fresh contexts:
// p50 296 ms to first verified action vs cold 793 ms (ratio 2.7),
// isolation PASS, hygiene FAIL (target count 2 -> 5, types unknown).
// Self-review: a pool pre-warms slots, so user-felt cost is CHECKOUT
// (navigate + verified action on a pre-created context/target), not
// creation. Creation+dispose is background replenish cost and bounds
// burst depth / sustained rate. This run measures both, stage by
// stage, with production-like Chrome flags (disable-sync/default-apps/
// gpu added), and lists target types for the hygiene verdict.
//
// Pre-registered kills (before this run):
//  K1 pool checkout p50 < 150 ms AND >= 3x faster than same-run cold p50.
//  K2 isolation: fresh context B sees none of A's cookie/localStorage/
//     Cache Storage; same-context second target sees them (control).
//  K3 hygiene: page-target count at end == page-target count after
//     warmup baseline (non-page targets listed, not counted).
// On-demand numbers are reported regardless: they are the burst
// fallback when the pool is empty.

import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { mkdtempSync, rmSync, readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";

const CHROME = process.env.NEXUS_CHROME_PATH || "/opt/google/chrome/chrome";
const OUT = join(dirname(new URL(import.meta.url).pathname), "warm-context-pool-results.json");
const FIXTURE = `<!doctype html><html><head><title>warm-fixture</title></head><body>
<button id="b">go</button><div id="n">0</div>
<script>let n=0;document.getElementById('b').addEventListener('click',()=>{n+=1;document.getElementById('n').textContent=String(n);});window.__ready=true;</script>
</body></html>`;
const sleep = ms => new Promise(r => setTimeout(r, ms));
function pct(s,p){return s[Math.max(0,Math.min(s.length-1,Math.ceil(p/100*s.length)-1))];}
function stats(xs){const s=[...xs].sort((a,b)=>a-b);return{n:s.length,p50:pct(s,50),p95:pct(s,95),min:s[0],max:s[s.length-1],raw:xs.map(x=>Math.round(x*10)/10)};}

async function startFixture(){const srv=createServer((q,r)=>{r.writeHead(200,{"content-type":"text/html","cache-control":"no-store"});r.end(FIXTURE);});await new Promise(r=>srv.listen(0,"127.0.0.1",r));return{srv,url:`http://127.0.0.1:${srv.address().port}/`};}
function launch(dir){const a=["--headless=new","--remote-debugging-port=0",`--user-data-dir=${dir}`,"--no-first-run","--no-default-browser-check","--disable-background-networking","--disable-sync","--disable-default-apps","--disable-extensions","--disable-gpu","--mute-audio","about:blank"];if(process.getuid?.()===0)a.splice(1,0,"--no-sandbox");return spawn(CHROME,a,{stdio:["ignore","pipe","pipe"]});}
async function wsUrl(dir){const f=join(dir,"DevToolsActivePort");const t0=Date.now();while(Date.now()-t0<30000){try{const[port]=readFileSync(f,"utf8").trim().split("\n");const j=await(await fetch(`http://127.0.0.1:${port}/json/version`)).json();if(j.webSocketDebuggerUrl)return j.webSocketDebuggerUrl;}catch{}await sleep(25);}throw new Error("no CDP");}
class Cdp{constructor(ws){this.ws=ws;this.id=0;this.pending=new Map();this.events=[];ws.addEventListener("message",ev=>{const m=JSON.parse(ev.data);if(m.id&&this.pending.has(m.id)){const{res,rej}=this.pending.get(m.id);this.pending.delete(m.id);m.error?rej(new Error(JSON.stringify(m.error))):res(m.result);}else this.events.push(m);});}
static async connect(u){const ws=new WebSocket(u);await new Promise((res,rej)=>{ws.addEventListener("open",res,{once:true});ws.addEventListener("error",rej,{once:true});});return new Cdp(ws);}
send(method,params={},sessionId){const id=++this.id;const m={id,method,params};if(sessionId)m.sessionId=sessionId;return new Promise((res,rej)=>{this.pending.set(id,{res,rej});this.ws.send(JSON.stringify(m));});}
async waitEvent(method,sessionId,timeout=15000){const t0=Date.now();while(Date.now()-t0<timeout){const i=this.events.findIndex(e=>e.method===method&&(!sessionId||e.sessionId===sessionId));if(i>=0)return this.events.splice(i,1)[0];await sleep(2);}throw new Error("timeout "+method);}
close(){try{this.ws.close();}catch{}}}
async function evalJs(cdp,s,expr){const r=await cdp.send("Runtime.evaluate",{expression:expr,returnByValue:true,awaitPromise:true},s);if(r.exceptionDetails)throw new Error(JSON.stringify(r.exceptionDetails).slice(0,300));return r.result.value;}
async function verified(cdp,s){const box=await evalJs(cdp,s,`(()=>{const r=document.getElementById('b').getBoundingClientRect();return{x:r.x+r.width/2,y:r.y+r.height/2}})()`);await cdp.send("Input.dispatchMouseEvent",{type:"mousePressed",x:box.x,y:box.y,button:"left",clickCount:1},s);await cdp.send("Input.dispatchMouseEvent",{type:"mouseReleased",x:box.x,y:box.y,button:"left",clickCount:1},s);const n=await evalJs(cdp,s,`document.getElementById('n').textContent`);if(n!=="1")throw new Error("counter="+n);}
async function makeSlot(cdp){const{browserContextId}=await cdp.send("Target.createBrowserContext",{});const{targetId}=await cdp.send("Target.createTarget",{url:"about:blank",browserContextId});const{sessionId}=await cdp.send("Target.attachToTarget",{targetId,flatten:true});await cdp.send("Page.enable",{},sessionId);await cdp.send("Runtime.enable",{},sessionId);return{browserContextId,targetId,sessionId};}
async function checkout(cdp,slot,url){const loaded=cdp.waitEvent("Page.loadEventFired",slot.sessionId);await cdp.send("Page.navigate",{url},slot.sessionId);await loaded;await verified(cdp,slot.sessionId);}
async function disposeSlot(cdp,slot){await cdp.send("Target.closeTarget",{targetId:slot.targetId});await cdp.send("Target.disposeBrowserContext",{browserContextId:slot.browserContextId});}
async function targetList(cdp){const{targetInfos}=await cdp.send("Target.getTargets");return targetInfos.map(t=>({type:t.type,url:t.url.slice(0,60),ctx:(t.browserContextId||"").slice(0,8)}));}

async function main(){
const{srv,url}=await startFixture();
const R={chrome:CHROME,fixture:url,sandbox:process.getuid?.()===0?"off (root spike)":"on",startedAt:new Date().toISOString()};
// COLD same-run
const cold=[];
for(let i=0;i<8;i++){const dir=mkdtempSync(join(tmpdir(),"wc2-cold-"));const t0=performance.now();const proc=launch(dir);try{const cdp=await Cdp.connect(await wsUrl(dir));const slot={};const{targetId}=await cdp.send("Target.createTarget",{url:"about:blank"});const{sessionId}=await cdp.send("Target.attachToTarget",{targetId,flatten:true});await cdp.send("Page.enable",{},sessionId);await cdp.send("Runtime.enable",{},sessionId);await checkout(cdp,{sessionId},url);cold.push(performance.now()-t0);cdp.close();}finally{proc.kill("SIGKILL");rmSync(dir,{recursive:true,force:true});}}
R.cold={toFirstVerifiedActionMs:stats(cold)};
// WARM
const dir=mkdtempSync(join(tmpdir(),"wc2-warm-"));const proc=launch(dir);
try{
const cdp=await Cdp.connect(await wsUrl(dir));
// warmup navigation so baseline includes Chrome internal targets
const warm=await makeSlot(cdp);await checkout(cdp,warm,url);await disposeSlot(cdp,warm);await sleep(500);
R.targetsAfterWarmup=await targetList(cdp);
// A: on-demand fresh context, stage profiled
const stages={createContext:[],createTarget:[],attachEnable:[],navigateLoad:[],verified:[],total:[],dispose:[]};
for(let i=0;i<20;i++){const t0=performance.now();let t=t0;const{browserContextId}=await cdp.send("Target.createBrowserContext",{});stages.createContext.push(performance.now()-t);t=performance.now();const{targetId}=await cdp.send("Target.createTarget",{url:"about:blank",browserContextId});stages.createTarget.push(performance.now()-t);t=performance.now();const{sessionId}=await cdp.send("Target.attachToTarget",{targetId,flatten:true});await cdp.send("Page.enable",{},sessionId);await cdp.send("Runtime.enable",{},sessionId);stages.attachEnable.push(performance.now()-t);t=performance.now();const loaded=cdp.waitEvent("Page.loadEventFired",sessionId);await cdp.send("Page.navigate",{url},sessionId);await loaded;stages.navigateLoad.push(performance.now()-t);t=performance.now();await verified(cdp,sessionId);stages.verified.push(performance.now()-t);stages.total.push(performance.now()-t0);t=performance.now();await disposeSlot(cdp,{targetId,browserContextId});stages.dispose.push(performance.now()-t);}
R.onDemand={};for(const k in stages)R.onDemand[k+"Ms"]=stats(stages[k]);
// C: pool checkout (prewarm 10 slots, checkout each once, dispose+replenish timed)
const prewarm=[];const pool=[];
for(let i=0;i<10;i++){const t=performance.now();pool.push(await makeSlot(cdp));prewarm.push(performance.now()-t);}
const checkoutMs=[],replenishMs=[];
for(const slot of pool){const t=performance.now();await checkout(cdp,slot,url);checkoutMs.push(performance.now()-t);const td=performance.now();await disposeSlot(cdp,slot);const fresh=await makeSlot(cdp);replenishMs.push(performance.now()-td);await disposeSlot(cdp,fresh);}
R.pool={prewarmSlotMs:stats(prewarm),checkoutToFirstVerifiedActionMs:stats(checkoutMs),disposePlusReplenishMs:stats(replenishMs)};
// isolation repeat
const A=await makeSlot(cdp);await checkout(cdp,A,url);
await evalJs(cdp,A.sessionId,`document.cookie='probe=A; path=/';localStorage.setItem('probe','A');caches.open('probe-cache').then(c=>c.put('/probe',new Response('A'))).then(()=>true)`);
const B=await makeSlot(cdp);await checkout(cdp,B,url);
R.isolation={freshB:{cookie:await evalJs(cdp,B.sessionId,`document.cookie`),localStorage:await evalJs(cdp,B.sessionId,`localStorage.getItem('probe')`),caches:await evalJs(cdp,B.sessionId,`caches.keys()`)}};
const A2target=await cdp.send("Target.createTarget",{url:"about:blank",browserContextId:A.browserContextId});
const A2sess=(await cdp.send("Target.attachToTarget",{targetId:A2target.targetId,flatten:true})).sessionId;
await cdp.send("Page.enable",{},A2sess);const l2=cdp.waitEvent("Page.loadEventFired",A2sess);await cdp.send("Page.navigate",{url},A2sess);await l2;
R.isolation.sameContextA={cookie:await evalJs(cdp,A2sess,`document.cookie`),localStorage:await evalJs(cdp,A2sess,`localStorage.getItem('probe')`)};
await cdp.send("Target.closeTarget",{targetId:A2target.targetId});await disposeSlot(cdp,A);await disposeSlot(cdp,B);
await sleep(1000);R.targetsAtEnd=await targetList(cdp);cdp.close();
}finally{proc.kill("SIGKILL");rmSync(dir,{recursive:true,force:true});srv.close();}
const pageCount=l=>l.filter(t=>t.type==="page").length;
R.verdicts={
K1_poolCheckout:{checkoutP50:R.pool.checkoutToFirstVerifiedActionMs.p50,coldP50:R.cold.toFirstVerifiedActionMs.p50,ratio:Math.round(R.cold.toFirstVerifiedActionMs.p50/R.pool.checkoutToFirstVerifiedActionMs.p50*10)/10,pass:R.pool.checkoutToFirstVerifiedActionMs.p50<150&&R.cold.toFirstVerifiedActionMs.p50/R.pool.checkoutToFirstVerifiedActionMs.p50>=3},
K2_isolation:{pass:R.isolation.freshB.cookie===""&&R.isolation.freshB.localStorage===null&&R.isolation.freshB.caches.length===0&&R.isolation.sameContextA.localStorage==="A"},
K3_hygiene:{basePageTargets:pageCount(R.targetsAfterWarmup),endPageTargets:pageCount(R.targetsAtEnd),pass:pageCount(R.targetsAtEnd)===pageCount(R.targetsAfterWarmup)}};
mkdirSync(dirname(OUT),{recursive:true});writeFileSync(OUT,JSON.stringify(R,null,2));
console.log(JSON.stringify(R,null,2));
const ok=Object.values(R.verdicts).every(v=>v.pass);console.log(ok?"WARM-CTX-02: ALL KILLS SURVIVED":"WARM-CTX-02: KILL TRIGGERED");process.exit(ok?0:1);
}
main().catch(e=>{console.error("ERROR",e);process.exit(2);});
