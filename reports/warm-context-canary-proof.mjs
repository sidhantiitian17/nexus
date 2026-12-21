#!/usr/bin/env node
// CANARY-01 — leak canary regression fixture (Claude idea, Dot scope:
// regression fixture first, not per-session startup; HTTP cache via
// server request counts, not timing; one leak = fail; pass means the
// pinned Chrome passed these checks, not an isolation certificate).
// Per-storage markers on owned localhost origin. Same-context control
// must show every marker (RED: the check detects sharing), fresh
// context must show none. Also measures canary cycle overhead
// against Claude's 30 ms p50 kill for a per-session variant.
import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { mkdtempSync, rmSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
const sleep = ms => new Promise(r => setTimeout(r, ms));
let cacheHits = 0;
const srv = createServer((req, res) => {
  if (req.url === "/sw.js") { res.writeHead(200, {"content-type":"text/javascript"}); res.end("self.addEventListener('install',e=>self.skipWaiting());"); }
  else if (req.url.startsWith("/cache-probe")) { cacheHits++; res.writeHead(200, {"content-type":"text/plain","cache-control":"public, max-age=3600"}); res.end("cache-marker-A"); }
  else { res.writeHead(200, {"content-type":"text/html"}); res.end("<!doctype html><title>canary</title>ok"); }
});
await new Promise(r => srv.listen(0, "127.0.0.1", r));
const origin = `http://127.0.0.1:${srv.address().port}`;
const dir = mkdtempSync(join(tmpdir(), "canary-"));
const args = ["--headless=new","--remote-debugging-port=0",`--user-data-dir=${dir}`,"--no-first-run","--disable-extensions","--disable-gpu","about:blank"];
if (process.getuid?.() === 0) args.splice(1, 0, "--no-sandbox");
const proc = spawn("/opt/google/chrome/chrome", args, {stdio:["ignore","pipe","pipe"]});
async function wsUrl(){const f=join(dir,"DevToolsActivePort");for(let i=0;i<200;i++){try{const[port]=readFileSync(f,"utf8").trim().split("\n");const j=await(await fetch(`http://127.0.0.1:${port}/json/version`)).json();if(j.webSocketDebuggerUrl)return j.webSocketDebuggerUrl;}catch{}await sleep(50);}throw new Error("no cdp");}
const ws = new WebSocket(await wsUrl());
await new Promise((res,rej)=>{ws.addEventListener("open",res,{once:true});ws.addEventListener("error",rej,{once:true});});
let id=0; const pending=new Map(), events=[];
ws.addEventListener("message",ev=>{const m=JSON.parse(ev.data);if(m.id&&pending.has(m.id)){const{res,rej}=pending.get(m.id);pending.delete(m.id);m.error?rej(new Error(JSON.stringify(m.error))):res(m.result);}else events.push(m);});
const send=(method,params={},sessionId)=>{const i=++id;const m={id:i,method,params};if(sessionId)m.sessionId=sessionId;return new Promise((res,rej)=>{pending.set(i,{res,rej});ws.send(JSON.stringify(m));});};
async function waitEv(method,s){for(let i=0;i<500;i++){const j=events.findIndex(e=>e.method===method&&e.sessionId===s);if(j>=0)return events.splice(j,1)[0];await sleep(5);}throw new Error("timeout "+method);}
async function evalJs(s,expr){const r=await send("Runtime.evaluate",{expression:expr,returnByValue:true,awaitPromise:true},s);if(r.exceptionDetails)throw new Error(JSON.stringify(r.exceptionDetails).slice(0,400));return r.result.value;}
async function open(ctx){const{targetId}=await send("Target.createTarget",{url:"about:blank",browserContextId:ctx});const{sessionId}=await send("Target.attachToTarget",{targetId,flatten:true});await send("Page.enable",{},sessionId);const l=waitEv("Page.loadEventFired",sessionId);await send("Page.navigate",{url:origin+"/"},sessionId);await l;return{targetId,sessionId};}
const SEED = `(async()=>{
  document.cookie='canary=A; path=/';
  localStorage.setItem('canary','A');
  sessionStorage.setItem('canary','A');
  await new Promise((res,rej)=>{const o=indexedDB.open('canary-db',1);o.onupgradeneeded=()=>o.result.createObjectStore('s');o.onsuccess=()=>{const tx=o.result.transaction('s','readwrite');tx.objectStore('s').put('A','k');tx.oncomplete=()=>res(true);tx.onerror=()=>rej(tx.error);};o.onerror=()=>rej(o.error);});
  const c=await caches.open('canary-cache'); await c.put('/canary', new Response('A'));
  await navigator.serviceWorker.register('/sw.js');
  const body=await (await fetch('/cache-probe.txt')).text();
  return body;
})()`;
const READ = `(async()=>{
  const idb=await new Promise(res=>{const o=indexedDB.open('canary-db',1);o.onupgradeneeded=()=>o.result.createObjectStore('s');o.onsuccess=()=>{try{const g=o.result.transaction('s').objectStore('s').get('k');g.onsuccess=()=>res(g.result??null);g.onerror=()=>res(null);}catch(e){res(null);}};o.onerror=()=>res(null);});
  return {
    cookie: document.cookie.includes('canary=A'),
    localStorage: localStorage.getItem('canary'),
    sessionStorage: sessionStorage.getItem('canary'),
    indexedDB: idb,
    cacheStorage: (await caches.keys()).includes('canary-cache'),
    serviceWorkers: (await navigator.serviceWorker.getRegistrations()).length,
  };
})()`;
function pct(s,p){return s[Math.max(0,Math.min(s.length-1,Math.ceil(p/100*s.length)-1))];}
try {
  // Main canary check with HTTP-cache server counts
  const {browserContextId:ctxA}=await send("Target.createBrowserContext",{});
  const a=await open(ctxA);
  const before=cacheHits;
  await evalJs(a.sessionId, SEED); await sleep(400);
  const afterSeed=cacheHits;
  await evalJs(a.sessionId, `fetch('/cache-probe.txt').then(r=>r.text())`);
  const afterARefetch=cacheHits;
  const a2=await open(ctxA);
  const control=await evalJs(a2.sessionId, READ);
  await evalJs(a2.sessionId, `fetch('/cache-probe.txt').then(r=>r.text())`);
  const afterControlFetch=cacheHits;
  const {browserContextId:ctxB}=await send("Target.createBrowserContext",{});
  const b=await open(ctxB);
  const fresh=await evalJs(b.sessionId, READ);
  await evalJs(b.sessionId, `fetch('/cache-probe.txt').then(r=>r.text())`);
  const afterFreshFetch=cacheHits;
  const table={
    cookie:{control:control.cookie,fresh:fresh.cookie},
    localStorage:{control:control.localStorage,fresh:fresh.localStorage},
    sessionStorage:{control:control.sessionStorage,fresh:fresh.sessionStorage,note:"tab-scoped, not context proof"},
    indexedDB:{control:control.indexedDB,fresh:fresh.indexedDB},
    cacheStorage:{control:control.cacheStorage,fresh:fresh.cacheStorage},
    serviceWorkers:{control:control.serviceWorkers,fresh:fresh.serviceWorkers},
    httpCacheServerRequests:{before,afterSeed,afterARefetch,afterControlFetch,afterFreshFetch,
      controlServedFromCache: afterControlFetch===afterSeed,
      freshHitServer: afterFreshFetch===afterControlFetch+1},
  };
  // Overhead: seed+read cycle on fresh pairs (context creation excluded
  // and included variants), n=10
  const seedRead=[], fullCycle=[];
  for(let i=0;i<10;i++){
    const t0=performance.now();
    const {browserContextId:c1}=await send("Target.createBrowserContext",{});
    const s1=await open(c1);
    const t1=performance.now();
    await evalJs(s1.sessionId, SEED);
    const {browserContextId:c2}=await send("Target.createBrowserContext",{});
    const s2=await open(c2);
    await evalJs(s2.sessionId, READ);
    seedRead.push(performance.now()-t1);
    fullCycle.push(performance.now()-t0);
    await send("Target.closeTarget",{targetId:s1.targetId});
    await send("Target.closeTarget",{targetId:s2.targetId});
    await send("Target.disposeBrowserContext",{browserContextId:c1});
    await send("Target.disposeBrowserContext",{browserContextId:c2});
  }
  const sr=[...seedRead].sort((x,y)=>x-y), fc=[...fullCycle].sort((x,y)=>x-y);
  const overhead={seedPlusReadMs:{n:10,p50:pct(sr,50),p95:pct(sr,95),raw:seedRead.map(x=>Math.round(x*10)/10)},
                  fullCycleWithContextsMs:{n:10,p50:pct(fc,50),p95:pct(fc,95),raw:fullCycle.map(x=>Math.round(x*10)/10)}};
  const pass = control.cookie && control.localStorage==="A" && control.indexedDB==="A" && control.cacheStorage && control.serviceWorkers>=1
    && !fresh.cookie && fresh.localStorage===null && fresh.indexedDB===null && !fresh.cacheStorage && fresh.serviceWorkers===0
    && table.httpCacheServerRequests.freshHitServer;
  const out={origin,table,overhead,pass,chrome:"159 headless, root spike --no-sandbox"};
  writeFileSync(join(dirname(new URL(import.meta.url).pathname),"canary-results.json"),JSON.stringify(out,null,2));
  console.log(JSON.stringify(out,null,2));
  console.log(pass?"CANARY PASS":"CANARY FAIL");
  process.exitCode=pass?0:1;
} finally { proc.kill("SIGKILL"); rmSync(dir,{recursive:true,force:true}); srv.close(); }
