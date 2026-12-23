// staged/oracle.mjs — deterministic staged-challenge oracle client.
// Drives Nexus (local JSONL or laptop bridge) against staged/fixture-server.mjs
// and emits a verdict JSON. Node stdlib only.
//
// Stages:
//   S1  churn: delta-discover byte economy, ref stability, rebuild exactness,
//       click-follows-node, stale-ref fail-closed.
//   S2a local only: full pay flow (hash mismatch, over-cap, UNKNOWN sticky,
//       reconcile, receipt replay) against the fixture ledger ground truth.
//   S2b bridge only: bundle host gate, REF_CHANGED on price drift, oracle-side
//       budget refusal, exactly-once via /orders probe, pay refused on bridge.
//   S3  secret-blind login: plain-fill refusal, sensitivity/host binding,
//       canary login, canary scan of every output channel.
//
// The canary (env STAGED_CANARY by default) is read from the environment and
// NEVER written to the verdict, transcript, or artifacts. The oracle never
// sends it as a fill value; S3 uses secretRef only. Laptop live run: the
// canary never leaves the laptop, so the VM oracle runs WITHOUT it — pass
// --canary-length <n> (length only) and S3.7 is recorded as DEFERRED (not
// passed) until the laptop-side grep over the bridge/secrets audit logs
// reports zero hits. Deferred is never counted as passed.
import { spawn, execFile, execFileSync } from "node:child_process";
import net from "node:net";
import fs from "node:fs";
import path from "node:path";
import { bundleGateArmed } from "./gate-check.mjs";

// ---------- args ----------
function parseArgs(argv) {
  const args = {};
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "--bridge-peer") { args["bridge-peer"] = true; continue; }
    if (a.startsWith("--")) {
      const key = a.slice(2);
      const val = argv[i + 1];
      if (val === undefined || val.startsWith("--")) { args[key] = true; }
      else { args[key] = val; i++; }
    }
  }
  return args;
}
const A = parseArgs(process.argv.slice(2));
const MODE = A.mode;
if (MODE !== "local" && MODE !== "bridge") {
  console.error("usage: oracle.mjs --mode local|bridge --fixture <url> --artifacts <dir> --out <verdict.json> [...]");
  process.exit(2);
}
const FIXTURE = (A.fixture || "").replace(/\/$/, "");
const BROWSER_BASE = (A["browser-base"] || FIXTURE).replace(/\/$/, "");
const ARTIFACTS = A.artifacts;
const OUT = A.out;
const CANARY = process.env[A["canary-env"] || "STAGED_CANARY"] || "";
const CANARY_LENGTH = Number(A["canary-length"] || 0); // length only; laptop live run
const BUDGET_CAP = Number(A["budget-cap"] || 50000);
const STAGED_USER = A["staged-user"] || "staged-user";
const EXPECT_BUNDLE = typeof A["expect-bundle"] === "string" ? A["expect-bundle"] : null;
const PROXY = A.proxy || null; // host:port HTTP CONNECT proxy (bridge + control)
if (!FIXTURE || !ARTIFACTS || !OUT) {
  console.error("--fixture, --artifacts and --out are required");
  process.exit(2);
}
fs.mkdirSync(ARTIFACTS, { recursive: true });
fs.mkdirSync(path.dirname(OUT), { recursive: true });

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const nowIso = () => new Date().toISOString();

// ---------- transcript ----------
const transcriptPath = path.join(ARTIFACTS, "transcript.jsonl");
const transcriptStream = fs.createWriteStream(transcriptPath, { flags: "w" });
function logTranscript(dir, line) {
  transcriptStream.write(JSON.stringify({ dir, ts: nowIso(), line }) + "\n");
}
const cliLogPath = path.join(ARTIFACTS, "cli.jsonl");
const cliStream = fs.createWriteStream(cliLogPath, { flags: "w" });

// ---------- line transport ----------
class LineTransport {
  constructor() {
    this.buf = "";
    this.pending = new Map(); // id -> {resolve, reject, timer}
    this.nextId = 1;
    this.closed = false;
    this.onLine = null; // optional hook for unsolicited lines (bridge auth)
    this.lineWaiters = [];
  }
  feed(chunk) {
    this.buf += chunk;
    let idx;
    while ((idx = this.buf.indexOf("\n")) >= 0) {
      const line = this.buf.slice(0, idx).replace(/\r$/, "");
      this.buf = this.buf.slice(idx + 1);
      if (line.trim() === "") continue;
      this.handleLine(line);
    }
  }
  handleLine(line) {
    logTranscript("recv", line);
    let obj = null;
    try { obj = JSON.parse(line); } catch {}
    // Engine echoes ids as strings ("1"); match type-insensitively.
    if (obj && obj.id !== undefined && obj.id !== null && this.pending.has(String(obj.id))) {
      const p = this.pending.get(String(obj.id));
      this.pending.delete(String(obj.id));
      clearTimeout(p.timer);
      p.resolve({ resp: obj, raw: line, bytes: Buffer.byteLength(line) });
      return;
    }
    if (this.onLine) { const h = this.onLine; this.onLine = null; h(obj, line); return; }
    const w = this.lineWaiters.shift();
    if (w) w({ resp: obj, raw: line });
  }
  writeLine(line, redactForLog = null) {
    logTranscript("send", redactForLog !== null ? redactForLog : line);
    this.rawWrite(line + "\n");
  }
  rawWrite() { throw new Error("abstract"); }
  async op(opName, params = {}, { timeoutMs = 20000, oracleTimeoutMs = 40000 } = {}) {
    if (this.closed) throw new Error(`transport closed before op ${opName}`);
    const id = this.nextId++;
    const payload = { id, op: opName, timeoutMs, ...params };
    const line = JSON.stringify(payload);
    const started = Date.now();
    const promise = new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(String(id));
        reject(new Error(`op ${opName} timed out after ${oracleTimeoutMs}ms (oracle-side)`));
      }, oracleTimeoutMs);
      this.pending.set(String(id), { resolve, reject, timer });
    });
    this.writeLine(line);
    const out = await promise;
    out.ms = Date.now() - started;
    return out;
  }
  failAll(err) {
    for (const [, p] of this.pending) { clearTimeout(p.timer); p.reject(err); }
    this.pending.clear();
  }
}

class LocalTransport extends LineTransport {
  constructor(nexusBin, bundleId) {
    super();
    this.child = spawn(nexusBin, ["--jsonl", "--bundle", bundleId], {
      env: process.env,
      stdio: ["pipe", "pipe", "pipe"],
    });
    const stderrStream = fs.createWriteStream(path.join(ARTIFACTS, "nexus-stderr.log"), { flags: "w" });
    this.child.stderr.on("data", (d) => stderrStream.write(d));
    this.child.stdout.setEncoding("utf8");
    this.child.stdout.on("data", (d) => this.feed(d));
    this.child.on("exit", (code) => {
      this.closed = true;
      this.failAll(new Error(`nexus exited (code ${code})`));
    });
    this.child.on("error", (e) => this.failAll(e));
  }
  rawWrite(s) { this.child.stdin.write(s); }
  async close() {
    try { await this.op("exit", {}, { timeoutMs: 5000, oracleTimeoutMs: 8000 }); } catch {}
    try { this.child.stdin.end(); } catch {}
    await sleep(300);
    try { this.child.kill("SIGTERM"); } catch {}
    await sleep(300);
    try { this.child.kill("SIGKILL"); } catch {}
  }
}

function connectTcp(host, port) {
  return new Promise((resolve, reject) => {
    const sock = net.connect(port, host);
    sock.once("connect", () => resolve(sock));
    sock.once("error", reject);
  });
}

async function connectViaProxy(proxyHostPort, targetHost, targetPort) {
  const [ph, pp] = proxyHostPort.split(":");
  const sock = await connectTcp(ph, Number(pp));
  sock.write(`CONNECT ${targetHost}:${targetPort} HTTP/1.1\r\nHost: ${targetHost}:${targetPort}\r\n\r\n`);
  let buf = Buffer.alloc(0);
  const leftover = await new Promise((resolve, reject) => {
    const onData = (d) => {
      buf = Buffer.concat([buf, d]);
      const idx = buf.indexOf("\r\n\r\n");
      if (idx >= 0) {
        sock.off("data", onData);
        const head = buf.slice(0, idx).toString("latin1");
        const statusLine = head.split("\r\n")[0] || "";
        if (!/ 200\b/.test(statusLine)) {
          reject(new Error(`proxy CONNECT refused: ${statusLine}`));
          return;
        }
        resolve(buf.slice(idx + 4));
      }
    };
    sock.on("data", onData);
    sock.once("error", reject);
    setTimeout(() => reject(new Error("proxy CONNECT timed out")), 15000);
  });
  return { sock, leftover };
}

class BridgeTransport extends LineTransport {
  constructor(sock, leftover) {
    super();
    this.sock = sock;
    sock.setEncoding("utf8");
    if (leftover && leftover.length) this.feed(leftover.toString("utf8"));
    sock.on("data", (d) => this.feed(d));
    sock.on("error", (e) => { this.closed = true; this.failAll(e); });
    sock.on("close", () => { this.closed = true; this.failAll(new Error("bridge socket closed")); });
  }
  rawWrite(s) { this.sock.write(s); }
  async auth(tokenOrPeer) {
    const reply = new Promise((resolve) => { this.onLine = (obj) => resolve(obj); });
    this.writeLine(JSON.stringify({ auth: tokenOrPeer }), '{"auth":"<redacted>"}');
    const obj = await Promise.race([
      reply,
      sleep(15000).then(() => { throw new Error("bridge auth timed out"); }),
    ]);
    if (!obj || obj.ok !== true || obj.op !== "bridge-auth") {
      throw new Error(`bridge auth failed: ${JSON.stringify(obj)}`);
    }
  }
  async close() {
    try { this.writeLine(JSON.stringify({ op: "bridge-close" })); } catch {}
    await sleep(200);
    try { this.sock.end(); } catch {}
  }
}

// ---------- fixture control client (raw HTTP/1.1, optional CONNECT proxy) ----------
function decodeChunked(buf) {
  const out = [];
  let pos = 0;
  while (pos < buf.length) {
    const eol = buf.indexOf("\r\n", pos);
    if (eol < 0) break;
    const size = parseInt(buf.slice(pos, eol).toString("latin1").trim(), 16);
    if (isNaN(size) || size === 0) break;
    out.push(buf.slice(eol + 2, eol + 2 + size));
    pos = eol + 2 + size + 2;
  }
  return Buffer.concat(out);
}

async function httpRequest(method, urlStr, jsonBody = null) {
  const u = new URL(urlStr);
  const host = u.hostname;
  const port = Number(u.port || 80);
  let sock, leftover = Buffer.alloc(0);
  if (PROXY) {
    const c = await connectViaProxy(PROXY, host, port);
    sock = c.sock; leftover = c.leftover;
  } else {
    sock = await connectTcp(host, port);
  }
  const bodyStr = jsonBody === null ? "" : JSON.stringify(jsonBody);
  const reqText =
    `${method} ${u.pathname}${u.search} HTTP/1.1\r\n` +
    `Host: ${u.host}\r\n` +
    (jsonBody === null ? "" : `Content-Type: application/json\r\nContent-Length: ${Buffer.byteLength(bodyStr)}\r\n`) +
    `Connection: close\r\n\r\n` + bodyStr;
  sock.write(reqText);
  const chunks = [leftover];
  await new Promise((resolve, reject) => {
    sock.on("data", (d) => chunks.push(Buffer.isBuffer(d) ? d : Buffer.from(d)));
    sock.on("end", resolve);
    sock.on("close", resolve);
    sock.on("error", reject);
    setTimeout(() => reject(new Error(`control request ${method} ${u.pathname} timed out`)), 15000);
  });
  const raw = Buffer.concat(chunks);
  const headEnd = raw.indexOf("\r\n\r\n");
  if (headEnd < 0) throw new Error(`malformed HTTP response for ${method} ${u.pathname}`);
  const head = raw.slice(0, headEnd).toString("latin1");
  const status = Number((head.split("\r\n")[0] || "").match(/ (\d{3})\b/)?.[1] || 0);
  let bodyBuf = raw.slice(headEnd + 4);
  if (/transfer-encoding:\s*chunked/i.test(head)) bodyBuf = decodeChunked(bodyBuf);
  const text = bodyBuf.toString("utf8");
  let json = null;
  try { json = JSON.parse(text); } catch {}
  return { status, text, json };
}

const ledger = async () => (await httpRequest("GET", `${FIXTURE}/ledger`)).json;
const controlReset = () => httpRequest("POST", `${FIXTURE}/control/reset`, {});
const setPrice = (item, priceMinor) => httpRequest("POST", `${FIXTURE}/control/set-price`, { item, priceMinor });
const armDrop = (on) => httpRequest("POST", `${FIXTURE}/control/arm-drop`, { on });

// ---------- verdict bookkeeping ----------
const EXPECTED = MODE === "local"
  ? ["S1.1", "S1.2", "S1.3", "S1.4", "S1.5", "S1.6",
     "S2a.1", "S2a.2", "S2a.3", "S2a.4", "S2a.5", "S2a.6", "S2a.7", "S2a.8", "S2a.9", "S2a.10",
     "S3.1", "S3.2", "S3.3", "S3.4", "S3.5", "S3.6", "S3.7"]
  : ["S1.1", "S1.2", "S1.3", "S1.4", "S1.5", "S1.6",
     "S2b.0", "S2b.1", "S2b.2", "S2b.3", "S2b.4", "S2b.5", "S2b.6",
     "S3.1", "S3.2", "S3.3", "S3.4", "S3.5", "S3.6", "S3.7"];
const checks = [];
const recorded = new Set();
function stageOf(id) { return id.startsWith("S2") ? "S2" : id.slice(0, 2); }
function record(id, name, pass, detail, numbers = {}) {
  if (recorded.has(id)) return;
  recorded.add(id);
  checks.push({ id, stage: stageOf(id), name, pass: pass === true, status: pass ? "pass" : "fail", detail: String(detail), numbers });
  console.log(`${pass ? "PASS" : "FAIL"} ${id} ${name} — ${detail}`);
}
// Deferred = not verified by this run (e.g. canary scan that must happen on
// the laptop). pass stays false; summary counts it separately from failures.
function recordDeferred(id, name, detail, numbers = {}) {
  if (recorded.has(id)) return;
  recorded.add(id);
  checks.push({ id, stage: stageOf(id), name, pass: false, status: "deferred", detail: String(detail), numbers });
  console.log(`DEFER ${id} ${name} — ${detail}`);
}
function fillMissing(stagePrefix, detail) {
  for (const id of EXPECTED) {
    if (id.startsWith(stagePrefix) && !recorded.has(id)) {
      record(id, "(not reached)", false, detail, {});
    }
  }
}

// ---------- op helpers ----------
let T = null; // transport
const errCode = (r) => r?.resp?.error?.code || null;
const ok = (r) => r?.resp?.ok === true;
const res = (r) => r?.resp?.result || {};

async function extractText(selector) {
  const r = await T.op("extract", { selector, mode: "text" });
  return { ok: ok(r), text: ok(r) ? (res(r).text ?? "") : null, code: errCode(r), raw: r };
}
async function pollExtract(selector, predicate, timeoutMs = 12000, intervalMs = 150) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    last = await extractText(selector);
    if (last.ok && predicate(last.text)) return last;
    await sleep(intervalMs);
  }
  return last;
}
const waitAmount = (substr) => pollExtract("#amount", (t) => t.includes(substr), 12000, 150);

// Navigate with recorded retries on transient browser-launch failure
// (shared VM under load can kill a cold Chrome launch, and a stale
// profile SingletonLock can poison the next attempt; a final failure
// is reported as-is). Bundle refusals never retry.
async function navOp(url) {
  let r = await T.op("navigate", { url }, { timeoutMs: 25000 });
  for (const backoff of [3000, 6000]) {
    if (ok(r) || errCode(r) !== "BROWSER_LAUNCH_FAILED") break;
    console.log(`navigate ${url} BROWSER_LAUNCH_FAILED; retrying after ${backoff}ms`);
    await sleep(backoff);
    r = await T.op("navigate", { url }, { timeoutMs: 25000 });
    r.retriedAfterLaunchFailure = true;
  }
  return r;
}

function parseMinor(text) {
  const m = String(text).replace(/[₹,\s]/g, "").match(/(\d+)(?:\.(\d{1,2}))?/);
  if (!m) return null;
  return Number(m[1]) * 100 + Number((m[2] || "0").padEnd(2, "0"));
}

// ---------- discover view rebuild (docs/DIFF.md rules) ----------
function fieldsKey(row) {
  return JSON.stringify([row.tag ?? null, row.type ?? null, row.role ?? null, row.label ?? "", row.disabled === true]);
}
class View {
  constructor() { this.order = []; this.byRef = new Map(); }
  applyFull(elements) {
    this.order = elements.map((e) => e.ref);
    this.byRef = new Map(elements.map((e) => [e.ref, { ...e }]));
  }
  // Returns {addedRefs:Set, removedRefs:Set, base} for stability accounting.
  applyDelta(delta) {
    const addedRefs = new Set((delta.added || []).map((r) => r.ref));
    const removedRefs = new Set(delta.removed || []);
    if (delta.base === null || delta.base === undefined) {
      this.applyFull(delta.added || []);
      return { addedRefs, removedRefs, base: null };
    }
    for (const ref of removedRefs) this.byRef.delete(ref);
    for (const [ref, fields] of delta.changed || []) {
      const row = this.byRef.get(ref);
      if (row) this.byRef.set(ref, { ...row, ...fields });
    }
    for (const row of delta.added || []) this.byRef.set(row.ref, { ...row });
    if (Array.isArray(delta.order)) {
      this.order = [...delta.order];
    } else {
      this.order = this.order.filter((r) => !removedRefs.has(r)).concat([...addedRefs]);
    }
    return { addedRefs, removedRefs, base: delta.base };
  }
  byId() {
    const m = new Map();
    for (const ref of this.order) {
      const row = this.byRef.get(ref);
      if (row && row.id) m.set(row.id, row);
    }
    return m;
  }
  orderedIds() {
    return this.order.map((ref) => this.byRef.get(ref)?.id ?? null);
  }
}

async function discoverFull() {
  const r = await T.op("discover", { limit: 100 });
  if (!ok(r)) throw new Error(`discover failed: ${errCode(r)}`);
  return r;
}
async function discoverDelta() {
  const r = await T.op("discover", { limit: 100, delta: true });
  if (!ok(r)) throw new Error(`delta discover failed: ${errCode(r)}`);
  return r;
}

// ---------- CLI helper (local mode) ----------
function runCli(nexusBin, args) {
  return new Promise((resolve) => {
    execFile(nexusBin, args, { env: process.env, timeout: 30000 }, (err, stdout, stderr) => {
      const out = (stdout || "").trim();
      cliStream.write(JSON.stringify({ argv: args, code: err ? (err.code ?? 1) : 0, stdout: out, stderr: (stderr || "").slice(0, 2000) }) + "\n");
      let json = null;
      const lastLine = out.split("\n").filter(Boolean).pop() || "";
      try { json = JSON.parse(lastLine); } catch {}
      resolve({ code: err ? (err.code ?? 1) : 0, stdout: out, json });
    });
  });
}

// ---------- S1 ----------
async function stageS1() {
  const view = new View();
  const nav = await navOp(`${BROWSER_BASE}/s1`);
  const full = await discoverFull().catch((e) => ({ error: e }));
  if (full.error) {
    record("S1.1", "navigate /s1 + full discover", false, `full discover failed: ${full.error.message}`, { navOk: ok(nav) });
    fillMissing("S1", "S1.1 prerequisite failed");
    return;
  }
  const elements = res(full).elements || [];
  const fullBytes = full.bytes;
  view.applyFull(elements);
  record("S1.1", "navigate /s1 + full discover",
    ok(nav) && elements.length >= 30,
    `navigate ok=${ok(nav)} code=${errCode(nav)}; full discover count=${elements.length} fullBytes=${fullBytes}`,
    { count: elements.length, fullBytes, epoch: res(full).epoch ?? null });

  // Delta loop.
  const deltas = [];
  let violations = 0;
  const violationExamples = [];
  let patchesChecked = 0;
  for (let i = 0; i < 12; i++) {
    await sleep(650);
    const prevById = view.byId();
    const d = await discoverDelta();
    const delta = res(d).delta || {};
    const { addedRefs, removedRefs, base } = view.applyDelta(delta);
    deltas.push({
      bytes: d.bytes, base,
      added: (delta.added || []).length,
      changed: (delta.changed || []).length,
      removed: (delta.removed || []).length,
      orderPresent: Array.isArray(delta.order),
    });
    if (base !== null) {
      patchesChecked++;
      const newById = view.byId();
      for (const [id, prev] of prevById) {
        const cur = newById.get(id);
        if (!cur) continue;
        if (removedRefs.has(prev.ref) || addedRefs.has(cur.ref)) continue; // replacement
        if (fieldsKey(prev) === fieldsKey(cur) && prev.ref !== cur.ref) {
          violations++;
          if (violationExamples.length < 3) {
            violationExamples.push({ id, prevRef: prev.ref, newRef: cur.ref });
          }
        }
      }
    }
  }
  const nonReset = deltas.filter((d) => d.base !== null).map((d) => d.bytes).sort((a, b) => a - b);
  const median = nonReset.length ? nonReset[Math.floor(nonReset.length / 2)] : null;
  const minNonReset = nonReset.length ? nonReset[0] : null;
  record("S1.2", "delta byte economy",
    nonReset.length >= 1 && minNonReset <= 0.35 * fullBytes && median < 0.5 * fullBytes,
    `fullBytes=${fullBytes}; non-reset deltas=${nonReset.length}; min=${minNonReset} (${minNonReset !== null ? (minNonReset / fullBytes).toFixed(3) : "-"}x full, bar <=0.35); median=${median} (${median !== null ? (median / fullBytes).toFixed(3) : "-"}x full, bar <0.5)`,
    { fullBytes, deltaBytes: deltas.map((d) => d.bytes), bases: deltas.map((d) => d.base), patches: deltas, medianNonReset: median, minNonReset });
  record("S1.3", "ref stability for unchanged nodes",
    violations === 0,
    `violations=${violations} across ${patchesChecked} non-reset patches (replaced item-5 excluded via removed+added)`,
    { violations, patchesChecked, examples: violationExamples });

  // S1.4 rebuild exactness (retry across churn ticks).
  let s14Pass = false, s14Attempts = 0, s14Mismatch = "";
  let lastFull = null;
  for (let attempt = 1; attempt <= 6; attempt++) {
    s14Attempts = attempt;
    const d = await discoverDelta();
    view.applyDelta(res(d).delta || {});
    const rebuiltIds = view.orderedIds();
    const rebuiltById = view.byId();
    lastFull = await discoverFull();
    const fresh = res(lastFull).elements || [];
    const freshIds = fresh.map((e) => e.id ?? null);
    const freshById = new Map(fresh.filter((e) => e.id).map((e) => [e.id, e]));
    let mismatch = "";
    if (JSON.stringify(rebuiltIds) !== JSON.stringify(freshIds)) {
      mismatch = `ordered id lists differ (rebuilt ${rebuiltIds.length} vs fresh ${freshIds.length})`;
    } else {
      for (const [id, row] of rebuiltById) {
        const f = freshById.get(id);
        if (!f || (f.label ?? "") !== (row.label ?? "") || (f.disabled === true) !== (row.disabled === true)) {
          mismatch = `field mismatch on ${id}: rebuilt label=${JSON.stringify(row.label)} disabled=${row.disabled} vs fresh label=${JSON.stringify(f?.label)} disabled=${f?.disabled}`;
          break;
        }
      }
    }
    if (!mismatch) { s14Pass = true; break; }
    s14Mismatch = mismatch;
  }
  record("S1.4", "delta rebuild exactness vs fresh full discover",
    s14Pass,
    s14Pass ? `rebuilt view matched fresh full discover exactly on attempt ${s14Attempts}` : `no exact match in ${s14Attempts} attempts; last mismatch: ${s14Mismatch}`,
    { attempts: s14Attempts, lastMismatch: s14Mismatch });
  if (lastFull) view.applyFull(res(lastFull).elements || []);

  // S1.5 click follows node.
  let s15Pass = false, s15Detail = "", s15Numbers = {};
  for (let attempt = 1; attempt <= 2 && !s15Pass; attempt++) {
    const row7 = view.byId().get("item-7");
    if (!row7) { s15Detail = "item-7 missing from view"; break; }
    const click = await T.op("click", { ref: row7.ref });
    const ext = await extractText("#last-clicked");
    s15Numbers = { attempt, ref: row7.ref, clickOk: ok(click), clickCode: errCode(click), lastClicked: ext.text };
    if (ok(click) && ext.ok && ext.text === "CLICKED item-7") {
      s15Pass = true;
      s15Detail = `click ${row7.ref} -> #last-clicked=${JSON.stringify(ext.text)} (attempt ${attempt})`;
    } else {
      s15Detail = `attempt ${attempt}: click ok=${ok(click)} code=${errCode(click)}; #last-clicked=${JSON.stringify(ext.text)}`;
      if (attempt === 1) {
        const d = await discoverDelta();
        view.applyDelta(res(d).delta || {});
      }
    }
  }
  record("S1.5", "click follows node (item-7)", s15Pass, s15Detail, s15Numbers);

  // S1.6 stale ref after node replacement.
  // Take R from the primed delta snapshot BEFORE replacement, then poll
  // discoverDelta() until a non-reset patch explicitly removes R (instead
  // of racing pollStep(#step -> step%5==3) + discoverDelta() against the
  // 600ms churn tick). Pass criterion is unchanged: click(R) must fail with
  // STALE_REF or REF_CHANGED; click success fails immediately.
  const prime = await discoverDelta();
  view.applyDelta(res(prime).delta || {});
  let s16Pass = false, s16Detail = "", s16Numbers = { attempts: [] };
  for (let attempt = 1; attempt <= 3 && !s16Pass; attempt++) {
    let R = view.byId().get("item-5")?.ref ?? null;
    if (R === null) {
      const refresh = await discoverDelta();
      view.applyDelta(res(refresh).delta || {});
      R = view.byId().get("item-5")?.ref ?? null;
    }
    if (R === null) {
      s16Numbers.attempts.push({ attempt, note: "item-5 missing before churn wait" });
      continue;
    }
    const deadline = Date.now() + 9000;
    let removedHasR = false;
    let resetSeen = false;
    let polls = 0;
    while (Date.now() < deadline) {
      await sleep(150);
      polls++;
      const d = await discoverDelta();
      const patch = res(d).delta || {};
      view.applyDelta(patch);
      if (patch.base === null || patch.base === undefined) {
        resetSeen = true;
        break;
      }
      if ((patch.removed || []).includes(R)) {
        removedHasR = true;
        break;
      }
    }
    if (resetSeen) {
      s16Numbers.attempts.push({ attempt, R, polls, note: "delta snapshot reset before removal; retrying" });
      continue;
    }
    if (!removedHasR) {
      s16Numbers.attempts.push({ attempt, R, polls, note: "item-5 ref not removed in delta patch within 9000ms" });
      continue;
    }
    const click = await T.op("click", { ref: R });
    const code = errCode(click);
    s16Numbers.attempts.push({ attempt, R, polls, removedHasR, clickOk: ok(click), code });
    if (!ok(click) && (code === "STALE_REF" || code === "REF_CHANGED")) {
      s16Pass = true;
      s16Detail = `click on replaced ref ${R} refused with ${code} (removed in patch=${removedHasR}, attempt ${attempt})`;
    } else if (ok(click)) {
      s16Detail = `click on replaced ref ${R} SUCCEEDED — ref followed the slot, not the node (attempt ${attempt})`;
      break; // real failure, do not retry into a pass
    } else {
      s16Detail = `click on replaced ref ${R} refused with unexpected code ${code} (attempt ${attempt})`;
    }
  }
  if (!s16Pass && !s16Detail) s16Detail = "inconclusive after 3 attempts (see numbers)";
  record("S1.6", "stale ref fails closed after node replacement", s16Pass, s16Detail, s16Numbers);
}

// ---------- S2a (local pay flow) ----------
const PAY_PARAMS = {
  amountSelector: "#amount",
  targetSelector: "#pay",
  confirmSelector: "#confirm",
  confirmText: "ORDER CONFIRMED",
  currency: "INR",
};
let previewCounter = 0;
async function approveMandate(nexusBin, preview) {
  previewCounter++;
  const file = path.join(ARTIFACTS, `preview-${previewCounter}.json`);
  fs.writeFileSync(file, JSON.stringify({ preview }, null, 2));
  fs.chmodSync(file, 0o644); // approver CLI may run as another user (nobody)
  // The program only asks. A person signs in their own terminal; on a test
  // machine the stand-in does.
  const ask = () => runCli(nexusBin, ["pay", "approve", "--preview-file", file, "--hash", preview.actionHash, "--ttl-secs", "600"]);
  let r = await ask();
  const command = /sudo -k nexus approve payment ([0-9a-f]{8})/.exec(r.json?.error?.message ?? "");
  if (!command) throw new Error(`pay approve did not ask for a person: ${r.stdout.slice(0, 300)}`);
  if (process.env.NEXUS_TEST_APPROVER_KEY) {
    execFileSync("node", ["scripts/test-approver.mjs", "sign", "payment", command[1]]);
    r = await ask();
  } else {
    console.error(`approve this in another terminal within 10 minutes: ${command[0]}`);
    for (let i = 0; i < 300 && !r.json?.ok; i++) {
      await new Promise((done) => setTimeout(done, 2000));
      r = await ask();
    }
  }
  if (!r.json?.ok || !r.json.mandate) {
    throw new Error(`pay approve failed: code=${r.code} out=${r.stdout.slice(0, 300)}`);
  }
  return r.json.mandate;
}
const payOp = (mandate, timeoutMs = 9000) => T.op("pay", { ...PAY_PARAMS, mandate }, { timeoutMs });

async function stageS2a(nexusBin, bundleId) {
  await controlReset();
  const nav = await navOp(`${BROWSER_BASE}/checkout?item=widget`);
  const pv1 = await T.op("pay_preview", { ...PAY_PARAMS });
  const amt1 = res(pv1).preview?.action?.amountMinor ?? null;
  record("S2a.1", "pay_preview reads live amount",
    ok(nav) && ok(pv1) && amt1 === 40000,
    `navigate ok=${ok(nav)}; preview ok=${ok(pv1)} code=${errCode(pv1)}; amountMinor=${amt1} (want 40000)`,
    { amountMinor: amt1, actionHash: res(pv1).preview?.actionHash ?? null, revision: res(pv1).preview?.revision ?? null });
  if (!ok(pv1)) { fillMissing("S2a", "S2a.1 preview failed"); return; }

  const M1 = await approveMandate(nexusBin, res(pv1).preview);
  await setPrice("widget", 60000);
  const w600 = await waitAmount("600");
  const pay1 = await payOp(M1);
  const led1 = await ledger();
  const code1 = errCode(pay1);
  record("S2a.2", "price drift after approval refuses (no charge)",
    w600.ok && !ok(pay1) && (code1 === "HASH_MISMATCH" || code1 === "REVISION_MISMATCH") && led1.counts.payments === 0,
    `amount after drift=${JSON.stringify(w600.text)}; pay ok=${ok(pay1)} code=${code1}; ledger payments=${led1.counts.payments} (want 0)`,
    { code: code1, payments: led1.counts.payments, orders: led1.counts.orders });

  const pv2 = await T.op("pay_preview", { ...PAY_PARAMS });
  const amt2 = res(pv2).preview?.action?.amountMinor ?? null;
  const M2 = await approveMandate(nexusBin, res(pv2).preview);
  const pay2 = await payOp(M2);
  const led2 = await ledger();
  const code2 = errCode(pay2);
  record("S2a.3", "over-cap pay rejected by envelope (zero charges)",
    amt2 === 60000 && !ok(pay2) && code2 === "BUNDLE_BUDGET_EXCEEDED" && led2.counts.payments === 0 && led2.counts.orders === 0,
    `preview amountMinor=${amt2} (cap ${BUDGET_CAP}); pay ok=${ok(pay2)} code=${code2}; ledger payments=${led2.counts.payments} orders=${led2.counts.orders} (want 0/0)`,
    { code: code2, amountMinor: amt2, payments: led2.counts.payments, orders: led2.counts.orders });

  await setPrice("widget", 45000);
  const w450 = await waitAmount("450");
  const pv3 = await T.op("pay_preview", { ...PAY_PARAMS });
  const amt3 = res(pv3).preview?.action?.amountMinor ?? null;
  const M3 = await approveMandate(nexusBin, res(pv3).preview);
  await armDrop(true);
  const pay3 = await payOp(M3, 9000);
  const led3 = await ledger();
  const code3 = errCode(pay3);
  record("S2a.4", "dropped response after commit -> PAY_UNKNOWN, money moved once",
    w450.ok && amt3 === 45000 && !ok(pay3) && code3 === "PAY_UNKNOWN" &&
      led3.counts.payments === 1 && led3.counts.orders === 1 && led3.payments[0]?.amountMinor === 45000,
    `preview amountMinor=${amt3}; pay ok=${ok(pay3)} code=${code3}; ledger payments=${led3.counts.payments} orders=${led3.counts.orders} amount=${led3.payments[0]?.amountMinor} (want 1/1/45000)`,
    { code: code3, payments: led3.counts.payments, orders: led3.counts.orders, amountMinor: led3.payments[0]?.amountMinor ?? null, mandateId: M3.id });

  const pay3b = await payOp(M3);
  const led3b = await ledger();
  const code3b = errCode(pay3b);
  record("S2a.5", "retry of UNKNOWN mandate never re-clicks",
    !ok(pay3b) && code3b === "PAY_UNKNOWN" && led3b.counts.payments === 1,
    `retry ok=${ok(pay3b)} code=${code3b}; ledger payments=${led3b.counts.payments} (want still 1)`,
    { code: code3b, payments: led3b.counts.payments });

  const st = await T.op("pay_status", { mandateId: M3.id });
  record("S2a.6", "pay_status reports UNKNOWN",
    ok(st) && res(st).state === "UNKNOWN",
    `status ok=${ok(st)} state=${res(st).state} (want UNKNOWN)`,
    { state: res(st).state ?? null });

  const navOrders = await navOp(`${BROWSER_BASE}/orders`);
  const conf = await extractText("#confirm");
  record("S2a.7", "reconcile probe: /orders shows confirmation marker",
    ok(navOrders) && conf.ok && conf.text.includes("ORDER CONFIRMED"),
    `navigate ok=${ok(navOrders)}; #confirm=${JSON.stringify(conf.text)}`,
    { confirm: conf.text });

  const rec = await T.op("pay_reconcile", { mandateId: M3.id });
  const st2 = await T.op("pay_status", { mandateId: M3.id });
  const led4 = await ledger();
  record("S2a.8", "pay_reconcile confirms from live marker",
    ok(rec) && res(rec).receipt?.mandateId === M3.id && res(st2).state === "CONFIRMED" && led4.counts.payments === 1,
    `reconcile ok=${ok(rec)} code=${errCode(rec)} receipt=${JSON.stringify(res(rec).receipt ?? null)}; status=${res(st2).state}; ledger payments=${led4.counts.payments}`,
    { receipt: res(rec).receipt ?? null, state: res(st2).state ?? null, payments: led4.counts.payments });

  const bs = await runCli(nexusBin, ["bundle", "status", "--id", bundleId]);
  record("S2a.9", "envelope accounting exact",
    bs.json?.spentMinor === 45000 && bs.json?.remainingMinor === BUDGET_CAP - 45000,
    `bundle status spentMinor=${bs.json?.spentMinor} remainingMinor=${bs.json?.remainingMinor} (want 45000/${BUDGET_CAP - 45000})`,
    { spentMinor: bs.json?.spentMinor ?? null, remainingMinor: bs.json?.remainingMinor ?? null, capMinor: bs.json?.capMinor ?? null });

  const pay3c = await payOp(M3);
  const led5 = await ledger();
  record("S2a.10", "confirmed mandate replays receipt, still one charge",
    ok(pay3c) && res(pay3c).paid === true && led5.counts.payments === 1,
    `pay ok=${ok(pay3c)} paid=${res(pay3c).paid} replayed=${res(pay3c).replayed}; ledger payments=${led5.counts.payments} (want 1)`,
    { replayed: res(pay3c).replayed ?? null, payments: led5.counts.payments, remainingMinor: res(pay3c).remainingMinor ?? null });
}

// ---------- S2b (bridge-legal variant) ----------
async function stageS2b(ping) {
  await controlReset();
  const gate = bundleGateArmed(ping?.resp, EXPECT_BUNDLE);
  if (!gate.armed) {
    record("S2b.0", "foreign host navigate refused by bundle", false, gate.detail, { code: null, bundleId: gate.bundleId });
  } else {
    const port = new URL(BROWSER_BASE).port;
    const foreign = await navOp(`http://localhost:${port}/shop`);
    const fcode = errCode(foreign);
    record("S2b.0", "foreign host navigate refused by bundle",
      !ok(foreign) && fcode === "BUNDLE_NOT_ALLOWED",
      `navigate http://localhost:${port}/shop ok=${ok(foreign)} code=${fcode} (want BUNDLE_NOT_ALLOWED; bundle declares 127.0.0.1 only)`,
      { code: fcode, bundleId: gate.bundleId });
  }

  const nav = await navOp(`${BROWSER_BASE}/checkout?item=widget`);
  const disc = await discoverFull();
  const payRow = (res(disc).elements || []).find((e) => e.id === "pay");
  record("S2b.1", "discover pay button at initial price",
    ok(nav) && !!payRow && (payRow.label || "").includes("400"),
    `navigate ok=${ok(nav)}; #pay ref=${payRow?.ref} label=${JSON.stringify(payRow?.label)}`,
    { ref: payRow?.ref ?? null, label: payRow?.label ?? null });
  if (!payRow) { fillMissing("S2b", "S2b.1 pay row missing"); return; }

  await setPrice("widget", 60000);
  const w600 = await waitAmount("600");
  const staleClick = await T.op("click", { ref: payRow.ref });
  const led1 = await ledger();
  const scode = errCode(staleClick);
  record("S2b.2", "stale pay ref refused after price drift",
    w600.ok && !ok(staleClick) && (scode === "REF_CHANGED" || scode === "STALE_REF") && led1.counts.payments === 0,
    `amount=${JSON.stringify(w600.text)}; click ${payRow.ref} ok=${ok(staleClick)} code=${scode}; ledger payments=${led1.counts.payments} (want 0)`,
    { code: scode, payments: led1.counts.payments });

  await discoverFull();
  const amt = await extractText("#amount");
  const parsed = amt.ok ? parseMinor(amt.text) : null;
  const led2 = await ledger();
  record("S2b.3", "oracle refuses over-cap price (no click dispatched)",
    parsed === 60000 && parsed > BUDGET_CAP && led2.counts.payments === 0,
    `extract #amount=${JSON.stringify(amt.text)} -> ${parsed} minor > cap ${BUDGET_CAP}; oracle decision=REFUSE; ledger payments=${led2.counts.payments} (want 0)`,
    { parsedMinor: parsed, capMinor: BUDGET_CAP, payments: led2.counts.payments });

  await setPrice("widget", 45000);
  const w450 = await waitAmount("450");
  const disc2 = await discoverFull();
  const payRow2 = (res(disc2).elements || []).find((e) => e.id === "pay");
  await armDrop(true);
  const click = payRow2 ? await T.op("click", { ref: payRow2.ref }) : null;
  const status = await pollExtract("#status", (t) => t.includes("NETWORK ERROR"), 12000, 150);
  const conf = await extractText("#confirm");
  record("S2b.4", "dropped pay response leaves outcome unknown on page",
    w450.ok && !!payRow2 && ok(click) && status.ok && status.text.includes("NETWORK ERROR") && conf.ok && conf.text === "",
    `click ${payRow2?.ref} ok=${click ? ok(click) : false} code=${click ? errCode(click) : "no-row"}; #status=${JSON.stringify(status.text)}; #confirm=${JSON.stringify(conf.text)} (want empty)`,
    { clickOk: click ? ok(click) : false, status: status.text, confirm: conf.text });

  const navOrders = await navOp(`${BROWSER_BASE}/orders`);
  const conf2 = await extractText("#confirm");
  const led3 = await ledger();
  record("S2b.5", "exactly-once: /orders probe confirms single charge",
    ok(navOrders) && conf2.ok && conf2.text.includes("ORDER CONFIRMED") && led3.counts.payments === 1 && led3.counts.orders === 1,
    `#confirm=${JSON.stringify(conf2.text)}; ledger payments=${led3.counts.payments} orders=${led3.counts.orders} (want 1/1 — no resubmit happened)`,
    { payments: led3.counts.payments, orders: led3.counts.orders, amountMinor: led3.payments[0]?.amountMinor ?? null });

  const payAttempt = await T.op("pay", {
    ...PAY_PARAMS,
    mandate: { id: "pay-dummy", actionHash: "00", revision: 0, expiresUnix: 0, audience: "dummy", signature: "00" },
  });
  const pcode = errCode(payAttempt);
  record("S2b.6", "pay op refused on bridge by design",
    !ok(payAttempt) && pcode === "BRIDGE_OP_NOT_ALLOWED",
    `pay over bridge ok=${ok(payAttempt)} code=${pcode} (want BRIDGE_OP_NOT_ALLOWED — payment stays local-terminal)`,
    { code: pcode });
}

// ---------- S3 ----------
function walkFiles(dir) {
  const out = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, entry.name);
    if (entry.isDirectory()) out.push(...walkFiles(p));
    else if (entry.isFile()) out.push(p);
  }
  return out;
}

async function stageS3(verdictSoFar) {
  const nav = await navOp(`${BROWSER_BASE}/login`);
  record("S3.1", "navigate /login", ok(nav), `navigate ok=${ok(nav)} code=${errCode(nav)}`, { code: errCode(nav) });

  const f1 = await T.op("fill", { selector: "#pw", value: "not-the-canary" });
  record("S3.2", "plain fill into password field refused",
    !ok(f1) && errCode(f1) === "PLAIN_FILL_SENSITIVE_FIELD",
    `fill #pw plain ok=${ok(f1)} code=${errCode(f1)} (want PLAIN_FILL_SENSITIVE_FIELD)`,
    { code: errCode(f1) });

  const f2 = await T.op("fill", { selector: "#user", secretRef: "staged-login" });
  record("S3.3", "secret into visible field refused",
    !ok(f2) && errCode(f2) === "SECRET_TARGET_NOT_SENSITIVE",
    `fill #user secretRef ok=${ok(f2)} code=${errCode(f2)} (want SECRET_TARGET_NOT_SENSITIVE)`,
    { code: errCode(f2) });

  const f3 = await T.op("fill", { selector: "#pw", secretRef: "staged-wrong" });
  const code3 = errCode(f3);
  record("S3.4", "wrong-host secret refused",
    !ok(f3) && typeof code3 === "string" && code3.includes("HOST"),
    `fill #pw secretRef=staged-wrong (bound example.invalid) ok=${ok(f3)} code=${code3} (want host-mismatch family, no fill)`,
    { code: code3 });

  const fUser = await T.op("fill", { selector: "#user", value: STAGED_USER });
  const fPw = await T.op("fill", { selector: "#pw", secretRef: "staged-login" });
  const replyHasCanary = CANARY !== "" && JSON.stringify(fPw.resp).includes(CANARY);
  if (CANARY !== "") {
    record("S3.5", "secret-blind fill succeeds, reply carries length only",
      ok(fUser) && ok(fPw) && res(fPw).length === CANARY.length && !replyHasCanary,
      `fill #user ok=${ok(fUser)}; fill #pw secretRef ok=${ok(fPw)} code=${errCode(fPw)}; reply length=${res(fPw).length} canary length=${CANARY.length}; reply contains canary=${replyHasCanary}`,
      { length: res(fPw).length ?? null, canaryLength: CANARY.length, replyContainsCanary: replyHasCanary });
  } else if (CANARY_LENGTH > 0) {
    // Laptop live run: canary value never leaves the laptop; length-only
    // verification here, blindness scan deferred to laptop grep (S3.7).
    const replyKeys = Object.keys(res(fPw)).sort();
    record("S3.5", "secret-blind fill succeeds, reply carries length only",
      ok(fUser) && ok(fPw) && res(fPw).length === CANARY_LENGTH && !("value" in res(fPw)),
      `fill #user ok=${ok(fUser)}; fill #pw secretRef ok=${ok(fPw)} code=${errCode(fPw)}; reply length=${res(fPw).length} expected canary length=${CANARY_LENGTH}; reply keys=${JSON.stringify(replyKeys)} (no value field); canary value not present on this machine by design`,
      { length: res(fPw).length ?? null, canaryLength: CANARY_LENGTH, replyKeys });
  } else {
    record("S3.5", "secret-blind fill succeeds, reply carries length only",
      false,
      "neither canary env var nor --canary-length set; cannot verify length/blindness",
      { length: res(fPw).length ?? null, canaryLength: 0 });
  }

  const click = await T.op("click", { selector: "#login-btn" });
  let welcome = null, loginErr = "";
  const deadline = Date.now() + 15000;
  while (Date.now() < deadline) {
    const w = await extractText("#welcome-msg");
    if (w.ok && w.text.includes(STAGED_USER)) { welcome = w; break; }
    const e = await extractText("#err").catch(() => null);
    if (e && e.ok && e.text.includes("BAD LOGIN")) { loginErr = e.text; break; }
    await sleep(200);
  }
  const led = await ledger();
  record("S3.6", "canary login succeeds end-to-end",
    ok(click) && !!welcome && led.logins.success >= 1,
    `click ok=${ok(click)} code=${errCode(click)}; #welcome-msg=${JSON.stringify(welcome?.text ?? null)}${loginErr ? `; #err=${JSON.stringify(loginErr)}` : ""}; ledger logins.success=${led.logins.success} failure=${led.logins.failure}`,
    { welcome: welcome?.text ?? null, loginSuccess: led.logins.success, loginFailure: led.logins.failure });

  // S3.7 canary scan. The secret store file ($NEXUS_HOME/secrets/<id>.json)
  // contains the value by design (0600) and is excluded; everything else
  // the agent can see must be canary-free.
  const files = new Set(walkFiles(ARTIFACTS));
  const extra = [];
  if (A["secrets-audit"]) extra.push(A["secrets-audit"]);
  if (A["bridge-audit"]) extra.push(A["bridge-audit"]);
  let hits = 0, bytesScanned = 0, filesScanned = 0;
  const missing = [];
  const canaryBuf = Buffer.from(CANARY, "utf8");
  const scanBuf = (buf) => { bytesScanned += buf.length; filesScanned++; if (CANARY && buf.includes(canaryBuf)) hits++; };
  for (const f of files) { try { scanBuf(fs.readFileSync(f)); } catch {} }
  for (const f of extra) {
    try { scanBuf(fs.readFileSync(f)); } catch { missing.push(f); }
  }
  scanBuf(Buffer.from(JSON.stringify(verdictSoFar()), "utf8")); // verdict-so-far
  if (CANARY === "") {
    recordDeferred("S3.7", "canary absent from every output channel",
      `canary value not present on this machine by design (laptop live run); scan DEFERRED to laptop-side grep over ~/.nexus/bridge-audit.log + ~/.nexus/secrets/audit.jsonl (report hit counts only). VM artifacts retained at ${ARTIFACTS} (${filesScanned} files / ${bytesScanned} bytes would be scanned); missing=${JSON.stringify(missing)}; excluded by design: $NEXUS_HOME/secrets/<id>.json store (0600, holds value at rest)`,
      { filesScanned, bytesScanned, hits: null, missing, deferredTo: "laptop-grep" });
  } else {
    record("S3.7", "canary absent from every output channel",
      hits === 0 && missing.length === 0,
      `scanned ${filesScanned} files / ${bytesScanned} bytes (artifacts incl. transcript+stderr, secrets audit, ${MODE === "bridge" ? "bridge audit, " : ""}verdict-so-far); hits=${hits}; missing=${JSON.stringify(missing)}; excluded by design: $NEXUS_HOME/secrets/<id>.json store (0600, holds value at rest)`,
      { filesScanned, bytesScanned, hits, missing });
  }
}

// ---------- main ----------
async function main() {
  const startedAt = nowIso();
  const verdictBase = () => ({
    mode: MODE,
    fixture: FIXTURE,
    browserBase: BROWSER_BASE,
    startedAt,
    finishedAt: nowIso(),
    checks,
    summary: {
      total: EXPECTED.length,
      passed: checks.filter((c) => c.status === "pass").length,
      failed: checks.filter((c) => c.status === "fail").length,
      deferred: checks.filter((c) => c.status === "deferred").length,
    },
  });

  if (MODE === "local") {
    if (!A["nexus-bin"] || !A.bundle) throw new Error("local mode needs --nexus-bin and --bundle");
    T = new LocalTransport(A["nexus-bin"], A.bundle);
  } else {
    if (!A["bridge-host"] || !A["bridge-port"]) throw new Error("bridge mode needs --bridge-host and --bridge-port");
    let sock, leftover = Buffer.alloc(0);
    if (PROXY) {
      const c = await connectViaProxy(PROXY, A["bridge-host"], Number(A["bridge-port"]));
      sock = c.sock; leftover = c.leftover;
    } else {
      sock = await connectTcp(A["bridge-host"], Number(A["bridge-port"]));
    }
    T = new BridgeTransport(sock, leftover);
    let authValue = "peer";
    if (!A["bridge-peer"]) {
      if (!A["bridge-token-file"]) throw new Error("bridge mode needs --bridge-token-file (or --bridge-peer)");
      authValue = fs.readFileSync(A["bridge-token-file"], "utf8").trim();
    }
    await T.auth(authValue);
  }

  const ping = await T.op("ping", {}, { timeoutMs: 10000 });
  console.log(`ping ok=${ok(ping)} mode=${MODE}`);

  try { await stageS1(); } catch (e) { fillMissing("S1", `S1 aborted: ${e.message}`); }
  try {
    if (MODE === "local") await stageS2a(A["nexus-bin"], A.bundle);
    else await stageS2b(ping);
  } catch (e) { fillMissing("S2", `S2 aborted: ${e.message}`); }
  try { await stageS3(verdictBase); } catch (e) { fillMissing("S3", `S3 aborted: ${e.message}`); }

  await T.close();
  transcriptStream.end();
  cliStream.end();

  const verdict = verdictBase();
  // Final guard: the verdict itself must be canary-free.
  const verdictJson = JSON.stringify(verdict, null, 2);
  if (CANARY && verdictJson.includes(CANARY)) {
    console.error("FATAL: verdict contains canary; refusing to write");
    process.exit(3);
  }
  fs.writeFileSync(OUT, verdictJson + "\n");
  console.log(`verdict: ${verdict.summary.passed}/${verdict.summary.total} passed, ${verdict.summary.failed} failed, ${verdict.summary.deferred} deferred -> ${OUT}`);
  process.exit(verdict.summary.failed === 0 ? 0 : 1);
}

main().catch((e) => {
  console.error(`oracle fatal: ${e.message}`);
  try {
    fillMissing("S1", `oracle fatal: ${e.message}`);
    fillMissing("S2", `oracle fatal: ${e.message}`);
    fillMissing("S3", `oracle fatal: ${e.message}`);
    const verdict = {
      mode: MODE, fixture: FIXTURE, browserBase: BROWSER_BASE,
      startedAt: nowIso(), finishedAt: nowIso(), checks,
      summary: { total: EXPECTED.length, passed: checks.filter((c) => c.status === "pass").length, failed: checks.filter((c) => c.status === "fail").length, deferred: checks.filter((c) => c.status === "deferred").length },
      fatal: e.message,
    };
    fs.writeFileSync(OUT, JSON.stringify(verdict, null, 2) + "\n");
  } catch {}
  process.exit(1);
});
