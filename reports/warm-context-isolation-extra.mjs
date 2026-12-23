#!/usr/bin/env node
// Extra storage surfaces: IndexedDB + service worker registration.
// A writes IDB + registers SW; fresh context B must see neither;
// same-context second target must see both (control).
import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { mkdtempSync, rmSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
const sleep = ms => new Promise(r => setTimeout(r, ms));
const srv = createServer((req, res) => {
  if (req.url === "/sw.js") { res.writeHead(200, {"content-type":"text/javascript"}); res.end("self.addEventListener('install',e=>self.skipWaiting());"); }
  else { res.writeHead(200, {"content-type":"text/html"}); res.end("<!doctype html><title>x</title>ok"); }
});
await new Promise(r => srv.listen(0, "127.0.0.1", r));
const url = `http://127.0.0.1:${srv.address().port}/`;
const dir = mkdtempSync(join(tmpdir(), "wc-iso-"));
const args = ["--headless=new","--remote-debugging-port=0",`--user-data-dir=${dir}`,"--no-first-run","--disable-extensions","--disable-gpu","about:blank"];
if (process.getuid?.() === 0) args.splice(1, 0, "--no-sandbox");
const proc = spawn("/opt/google/chrome/chrome", args, {stdio:["ignore","pipe","pipe"]});
async function wsUrl(){const f=join(dir,"DevToolsActivePort");for(let i=0;i<200;i++){try{const[port]=readFileSync(f,"utf8").trim().split("\n");const j=await(await fetch(`http://127.0.0.1:${port}/json/version`)).json();if(j.webSocketDebuggerUrl)return j.webSocketDebuggerUrl;}catch{}await sleep(50);}throw new Error("no cdp");}
const ws = new WebSocket(await wsUrl());
await new Promise((res,rej)=>{ws.addEventListener("open",res,{once:true});ws.addEventListener("error",rej,{once:true});});
let id=0; const pending=new Map(), events=[];
ws.addEventListener("message",ev=>{const m=JSON.parse(ev.data);if(m.id&&pending.has(m.id)){const{res,rej}=pending.get(m.id);pending.delete(m.id);m.error?rej(new Error(JSON.stringify(m.error))):res(m.result);}else events.push(m);});
const send=(method,params={},sessionId)=>{const i=++id;const m={id:i,method,params};if(sessionId)m.sessionId=sessionId;return new Promise((res,rej)=>{pending.set(i,{res,rej});ws.send(JSON.stringify(m));});};
async function waitEv(method,s){for(let i=0;i<500;i++){const j=events.findIndex(e=>e.method===method&&e.sessionId===s);if(j>=0)return events.splice(j,1)[0];await sleep(10);}throw new Error("timeout "+method);}
async function evalJs(s,expr){const r=await send("Runtime.evaluate",{expression:expr,returnByValue:true,awaitPromise:true},s);if(r.exceptionDetails)throw new Error(JSON.stringify(r.exceptionDetails).slice(0,400));return r.result.value;}
async function open(ctx){const{targetId}=await send("Target.createTarget",{url:"about:blank",browserContextId:ctx});const{sessionId}=await send("Target.attachToTarget",{targetId,flatten:true});await send("Page.enable",{},sessionId);const l=waitEv("Page.loadEventFired",sessionId);await send("Page.navigate",{url},sessionId);await l;return{targetId,sessionId};}
const IDB_WRITE = `new Promise((res,rej)=>{const o=indexedDB.open('probe-db',1);o.onupgradeneeded=()=>o.result.createObjectStore('s');o.onsuccess=()=>{const db=o.result;const tx=db.transaction('s','readwrite');tx.objectStore('s').put('A','k');tx.oncomplete=()=>res(true);tx.onerror=()=>rej(tx.error);};o.onerror=()=>rej(o.error);})`;
const IDB_READ = `new Promise(res=>{const o=indexedDB.open('probe-db',1);o.onupgradeneeded=()=>{o.result.createObjectStore('s');};o.onsuccess=()=>{const db=o.result;try{const g=db.transaction('s').objectStore('s').get('k');g.onsuccess=()=>res(g.result??null);g.onerror=()=>res('err');}catch(e){res(null);}};o.onerror=()=>res(null);})`;
try {
  const {browserContextId:ctxA}=await send("Target.createBrowserContext",{});
  const a=await open(ctxA);
  console.log("A idb write", await evalJs(a.sessionId, IDB_WRITE));
  console.log("A sw register", await evalJs(a.sessionId, `navigator.serviceWorker.register('/sw.js').then(r=>r.scope).catch(e=>'ERR:'+e.message)`));
  await sleep(500);
  const {browserContextId:ctxB}=await send("Target.createBrowserContext",{});
  const b=await open(ctxB);
  const bIdb=await evalJs(b.sessionId, IDB_READ);
  const bSw=await evalJs(b.sessionId, `navigator.serviceWorker.getRegistrations().then(rs=>rs.length)`);
  const a2=await open(ctxA);
  const a2Idb=await evalJs(a2.sessionId, IDB_READ);
  const a2Sw=await evalJs(a2.sessionId, `navigator.serviceWorker.getRegistrations().then(rs=>rs.length)`);
  console.log(JSON.stringify({freshB:{indexedDB:bIdb,serviceWorkers:bSw},sameContextA:{indexedDB:a2Idb,serviceWorkers:a2Sw}},null,2));
  const pass = bIdb===null && bSw===0 && a2Idb==="A" && a2Sw>=1;
  console.log(pass?"ISOLATION-EXTRA PASS":"ISOLATION-EXTRA FAIL");
  process.exitCode = pass?0:1;
} finally { proc.kill("SIGKILL"); rmSync(dir,{recursive:true,force:true}); srv.close(); }
