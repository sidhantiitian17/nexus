#!/usr/bin/env node
// Real-Chromium SIGTERM cleanup verification (Dot's falsifier, 2026-12-18).
//
// The synthetic supervisor SIGTERM test (test/pipes.test.js) proves a
// process group dies; it does not prove a real Chrome that actually
// started, navigated, and held a profile is cleaned up. Worse, a
// cleanup check that only asserts "zero leftovers" passes vacuously
// when Chrome never started. This verifier therefore refuses to PASS
// unless, BEFORE the signal, it independently observes all of:
//   1. the navigate op returned ok,
//   2. the loopback fixture server recorded a real navigation for
//      this run's tag (server-side, not engine-reported),
//   3. at least one live Chrome process whose --user-data-dir is a
//      /tmp/nx-* profile that appeared after this engine spawned,
//   4. that profile directory exists on disk.
// Missing any of those is INCONCLUSIVE, never PASS — the no-Chrome
// control case below must come out INCONCLUSIVE even though it also
// leaves zero leftovers.
//
// After SIGTERM, within a bounded deadline: the engine must exit
// (graceful signal path = exit code 130), every observed Chrome pid
// of this run must be dead, and the profile directory must be gone.
// Normal exit (exit op) is run as a separate case and reported
// separately; it never counts as SIGTERM evidence. A mid-operation
// SIGTERM case (signal during a 30s wait) checks the signal is
// honoured promptly, not only between commands.
//
// Usage: node scripts/sigterm-chrome-verify.mjs [nexus-binary]
// Env:   NEXUS_BIN overrides the binary path.
// Exit:  0 only if sigterm-idle PASS, sigterm-midop PASS,
//        normal-exit PASS (separate), no-chrome INCONCLUSIVE.
import http from 'node:http';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';

const root = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const bin = process.argv[2] || process.env.NEXUS_BIN ||
  path.join(root, 'native/target/release/nexus');
const DEADLINE_MS = 15000;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// --- /proc observation -------------------------------------------------

function snapshotChrome() {
  // Map pid -> profile root (/tmp/nx-*) for every Chrome process
  // whose cmdline carries an ephemeral Nexus user-data-dir.
  const found = new Map();
  let entries = [];
  try { entries = fs.readdirSync('/proc'); } catch { return found; }
  for (const name of entries) {
    if (!/^\d+$/.test(name)) continue;
    let cmd = '';
    try { cmd = fs.readFileSync(`/proc/${name}/cmdline`, 'utf8'); } catch { continue; }
    const m = cmd.match(/--user-data-dir=(\/tmp\/nx-[^\0/]+)\/u/);
    if (m) found.set(Number(name), m[1]);
  }
  return found;
}

function isDescendantOf(pid, ancestorPid) {
  // Walk the ppid chain: Chrome is spawned by the engine, its
  // helpers descend from it. Ancestry attribution keeps a
  // concurrent run's Chrome (same /tmp/nx-* pattern) from being
  // mistaken for this run's — snapshot diff alone cannot tell
  // two simultaneous engines apart.
  let cur = pid;
  for (let hops = 0; hops < 32; hops++) {
    if (cur === ancestorPid) return true;
    let stat = '';
    try { stat = fs.readFileSync(`/proc/${cur}/stat`, 'utf8'); } catch { return false; }
    const ppid = Number(stat.slice(stat.lastIndexOf(')') + 2).split(' ')[1]);
    if (!ppid || ppid === cur) return false;
    cur = ppid;
  }
  return false;
}

export function allPidsGone(states) {
  // Dot review 2026-12-18: '!== alive' let a zombie count as
  // cleaned up. A zombie is a dead-but-unreaped process: the
  // profile/process table is not clean until the pid is truly
  // gone from /proc. Empty set never passes (vacuous cleanup).
  return states.length > 0 && states.every((st) => st === 'gone');
}

export async function confirmWaitPending({ sendWait, sendPing, windowMs, isAlive }) {
  // Dot review 2026-12-18: a fixed sleep(500) only assumes the
  // wait is pending. The JSONL engine is sequential and has no
  // op-started ack, so confirm by queueing a ping behind the
  // wait: if the engine is really inside the wait, neither the
  // wait nor the ping can settle within the window (sized from
  // a measured baseline ping in runCase). A settled wait, an
  // answered ping, or a dead engine all mean mid-op is unproven.
  let waitSettled = false;
  let pingSettled = false;
  Promise.resolve().then(sendWait).then(
    () => { waitSettled = true; }, () => { waitSettled = true; });
  Promise.resolve().then(sendPing).then(
    () => { pingSettled = true; }, () => { pingSettled = true; });
  const t0 = Date.now();
  while (Date.now() - t0 < windowMs) {
    if (waitSettled || pingSettled) break;
    await sleep(10);
  }
  const waitedMs = Date.now() - t0;
  return {
    confirmed: !waitSettled && !pingSettled && isAlive(),
    waitSettled, pingSettled, windowMs, waitedMs,
  };
}

export function waitMarkerSeen(text, id) {
  // Dot review 2026-12-18 22:05 IST: mid-op proof is the engine's
  // request-id wait_entered marker (stderr, NEXUS_TEST_MARKERS=1),
  // not a blocked ping, which an engine stall would also produce.
  for (const line of String(text).split('\n')) {
    try {
      const v = JSON.parse(line.trim());
      if (v.marker === 'wait_entered' && String(v.id) === String(id)) return true;
    } catch { /* not a marker line */ }
  }
  return false;
}

function pidState(pid) {
  // 'gone' | 'zombie' | 'alive'
  try {
    const stat = fs.readFileSync(`/proc/${pid}/stat`, 'utf8');
    const state = stat.slice(stat.lastIndexOf(')') + 2).split(' ')[0];
    return state === 'Z' ? 'zombie' : 'alive';
  } catch {
    return 'gone';
  }
}

// --- fixture server (server-side navigation ledger) --------------------

function startFixture() {
  const navigations = [];
  const server = http.createServer((req, res) => {
    const u = new URL(req.url || '/', 'http://127.0.0.1');
    if (u.pathname === '/') {
      navigations.push({ run: u.searchParams.get('run') || '', at: Date.now() });
    }
    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
    res.end('<!doctype html><html><body><div id="x">sigterm fixture</div></body></html>');
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      resolve({
        url: `http://127.0.0.1:${port}/`,
        navigationsFor: (run) => navigations.filter((n) => n.run === run).length,
        close: () => new Promise((r) => server.close(r)),
      });
    });
  });
}

// --- engine child -------------------------------------------------------

function spawnEngine(extraEnv = {}) {
  const home = fs.mkdtempSync('/tmp/nx-sigterm-home-');
  // Least privilege: mkdtemp is 0o700; when root-run, hand the
  // dir to nobody (the engine uid) instead of world-writable.
  fs.chmodSync(home, 0o700);
  if (typeof process.getuid === 'function' && process.getuid() === 0) {
    try { fs.chownSync(home, 65534, 65534); } catch { fs.chmodSync(home, 0o711); }
  }
  const env = { PATH: process.env.PATH || '/usr/bin:/bin', HOME: home, NEXUS_TEST_MARKERS: '1', ...extraEnv };
  let proc;
  if (typeof process.getuid === 'function' && process.getuid() === 0) {
    // Chrome's sandbox refuses root; run the engine as nobody like
    // the gate does. setpriv execs, so proc.pid is the engine pid.
    proc = spawn('setpriv',
      ['--reuid=nobody', '--regid=nogroup', '--clear-groups', bin, '--jsonl'],
      { env, stdio: ['pipe', 'pipe', 'pipe'] });
  } else {
    proc = spawn(bin, ['--jsonl'], { env, stdio: ['pipe', 'pipe', 'pipe'] });
  }
  proc.stdin.on('error', () => { /* engine died; exitPromise reports it */ });
  const pending = new Map();
  const rl = readline.createInterface({ input: proc.stdout, crlfDelay: Infinity });
  rl.on('line', (line) => {
    const t = line.trim();
    if (!t) return;
    try {
      const parsed = JSON.parse(t);
      const waiter = pending.get(String(parsed.id));
      if (waiter) { pending.delete(String(parsed.id)); waiter.resolve(parsed); }
    } catch { /* ignore non-JSON */ }
  });
  let stderr = '';
  proc.stderr.on('data', (d) => { stderr += d.toString(); });
  const exitPromise = new Promise((resolve) => {
    proc.once('close', (code, signal) => resolve({ code, signal }));
  });
  let seq = 0;
  const request = (payload, timeoutMs = 20000) => new Promise((resolve, reject) => {
    const id = `r${++seq}`;
    const timer = setTimeout(() => { pending.delete(id); reject(new Error(`IPC_TIMEOUT ${payload.op}`)); }, timeoutMs);
    pending.set(id, { resolve: (v) => { clearTimeout(timer); resolve(v); } });
    proc.stdin.write(`${JSON.stringify({ id, ...payload })}\n`);
  });
  const requestWithId = (payload, id, timeoutMs = 20000) => new Promise((resolve, reject) => {
    const timer = setTimeout(() => { pending.delete(id); reject(new Error(`IPC_TIMEOUT ${payload.op}`)); }, timeoutMs);
    pending.set(id, { resolve: (v) => { clearTimeout(timer); resolve(v); } });
    proc.stdin.write(`${JSON.stringify({ id, ...payload })}\n`);
  });
  return { proc, request, requestWithId, exitPromise, home, stderr: () => stderr };
}

async function observeRun(before, fixture, runTag, navOk, enginePid) {
  // Poll briefly: Chrome processes/profile appear with navigation.
  // Only pids descending from THIS engine count as observed.
  const deadline = Date.now() + 5000;
  let pids = [];
  let profileRoot = null;
  while (Date.now() < deadline) {
    const now = snapshotChrome();
    pids = [...now.entries()].filter(
      ([pid]) => !before.has(pid) && isDescendantOf(pid, enginePid));
    if (pids.length > 0) { profileRoot = pids[0][1]; break; }
    await sleep(50);
  }
  const alivePids = pids.filter(([pid]) => pidState(pid) === 'alive').map(([pid]) => pid);
  return {
    navOk,
    serverNavigations: fixture.navigationsFor(runTag),
    chromePids: alivePids,
    profileRoot,
    profileExists: profileRoot ? fs.existsSync(profileRoot) : false,
  };
}

function observed(obs) {
  return obs.navOk && obs.serverNavigations >= 1 &&
    obs.chromePids.length >= 1 && obs.profileExists;
}

async function waitCleanup(engine, obs, deadlineMs) {
  const t0 = Date.now();
  const exit = await Promise.race([
    engine.exitPromise,
    sleep(deadlineMs).then(() => null),
  ]);
  let pidsGoneMs = null;
  let profileGoneMs = null;
  while (Date.now() - t0 < deadlineMs) {
    if (pidsGoneMs === null &&
        allPidsGone(obs.chromePids.map((pid) => pidState(pid)))) {
      pidsGoneMs = Date.now() - t0;
    }
    if (profileGoneMs === null && obs.profileRoot && !fs.existsSync(obs.profileRoot)) {
      profileGoneMs = Date.now() - t0;
    }
    if (pidsGoneMs !== null && profileGoneMs !== null) break;
    await sleep(50);
  }
  return { exit, exitMs: exit ? Date.now() - t0 : null, pidsGoneMs, profileGoneMs };
}

async function hardCleanup(engine, obs) {
  try { engine.proc.kill('SIGKILL'); } catch { /* gone */ }
  for (const pid of obs?.chromePids || []) {
    try { process.kill(pid, 'SIGKILL'); } catch { /* gone */ }
  }
  if (obs?.profileRoot) {
    try { fs.rmSync(obs.profileRoot, { recursive: true, force: true }); } catch { /* best effort */ }
  }
  try { fs.rmSync(engine.home, { recursive: true, force: true }); } catch { /* best effort */ }
}

// --- cases ---------------------------------------------------------------

async function runCase(fixture, mode) {
  const runTag = `sigterm-${mode}-${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
  const before = snapshotChrome();
  const extraEnv = mode === 'no-chrome'
    ? { NEXUS_CHROME_PATH: '/nonexistent/nexus-no-chrome' } : {};
  const engine = spawnEngine(extraEnv);
  let obs = null;
  try {
    let navOk = false;
    try {
      const nav = await engine.request(
        { op: 'navigate', url: `${fixture.url}?run=${runTag}`, timeoutMs: 15000 });
      navOk = nav.ok === true;
    } catch { navOk = false; }
    obs = await observeRun(before, fixture, runTag, navOk, engine.proc.pid);
    const pre = `navOk=${obs.navOk} serverNav=${obs.serverNavigations} ` +
      `chromePids=${JSON.stringify(obs.chromePids)} profile=${obs.profileRoot} profileExists=${obs.profileExists}`;

    if (!observed(obs)) {
      // Falsifier: zero leftovers after this must NOT become a PASS.
      engine.proc.kill('SIGTERM');
      await Promise.race([engine.exitPromise, sleep(5000)]);
      const leftovers = obs.chromePids.filter((pid) => pidState(pid) !== 'gone');
      return {
        mode, verdict: 'INCONCLUSIVE', pre,
        detail: `chrome-not-observed; leftovers=${JSON.stringify(leftovers)} (zero leftovers does not upgrade this)`,
      };
    }

    let pendingInfo = '';
    if (mode === 'sigterm-midop') {
      // Mid-op proof (Dot 22:05): the request-id wait_entered
      // marker must appear on stderr. No marker within the window
      // is INCONCLUSIVE -- never signal on an assumption, and a
      // blocked ping (stall-shaped) no longer counts as proof.
      const waitId = `midop-wait-${Date.now()}`;
      engine.requestWithId(
        { op: 'wait', event: 'text', target: '#x', text: 'never-appears', timeoutMs: 30000 },
        waitId, 40000).catch(() => {});
      const markerT0 = Date.now();
      let markerSeen = false;
      while (Date.now() - markerT0 < 10000) {
        if (waitMarkerSeen(engine.stderr(), waitId)) { markerSeen = true; break; }
        if (pidState(engine.proc.pid) !== 'alive') break;
        await sleep(25);
      }
      const markerMs = Date.now() - markerT0;
      pendingInfo = ` waitMarker=${JSON.stringify({ id: waitId, seen: markerSeen, markerMs })}`;
      if (!markerSeen) {
        engine.proc.kill('SIGTERM');
        await Promise.race([engine.exitPromise, sleep(5000)]);
        return {
          mode, verdict: 'INCONCLUSIVE', pre,
          detail: `wait-marker-not-seen;${pendingInfo} (mid-op unproven, not PASS)`,
        };
      }
    }

    const t0 = Date.now();
    if (mode === 'normal-exit') {
      engine.request({ op: 'exit' }, 10000).catch(() => {});
    } else {
      engine.proc.kill('SIGTERM');
    }
    const clean = await waitCleanup(engine, obs, DEADLINE_MS);
    const elapsed = Date.now() - t0;
    const zombies = obs.chromePids.filter((pid) => pidState(pid) === 'zombie');
    const exitOk = mode === 'normal-exit'
      ? clean.exit?.code === 0
      : clean.exit?.code === 130;
    const pass = exitOk && clean.pidsGoneMs !== null &&
      clean.profileGoneMs !== null && zombies.length === 0;
    return {
      mode, verdict: pass ? 'PASS' : 'FAIL', pre,
      detail: `exit=${JSON.stringify(clean.exit)} exitWithinMs=${clean.exitMs} ` +
        `pidsGoneMs=${clean.pidsGoneMs} profileGoneMs=${clean.profileGoneMs} ` +
        `zombies=${JSON.stringify(zombies)} elapsedMs=${elapsed} deadlineMs=${DEADLINE_MS}${pendingInfo}`,
    };
  } finally {
    await hardCleanup(engine, obs);
  }
}

const isMain = process.argv[1] &&
  path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
const fixture = await startFixture();
let allOk = true;
try {
  console.log(`binary: ${bin}`);
  const results = [];
  for (const mode of ['no-chrome', 'sigterm-idle', 'sigterm-midop', 'normal-exit']) {
    const r = await runCase(fixture, mode);
    results.push(r);
    console.log(`\nCASE ${r.mode}: ${r.verdict}`);
    console.log(`  pre-signal: ${r.pre}`);
    console.log(`  ${r.detail}`);
  }
  const byMode = Object.fromEntries(results.map((r) => [r.mode, r.verdict]));
  const checks = [
    ['no-chrome control is INCONCLUSIVE (not vacuous PASS)', byMode['no-chrome'] === 'INCONCLUSIVE'],
    ['sigterm-idle cleanup PASS', byMode['sigterm-idle'] === 'PASS'],
    ['sigterm-midop cleanup PASS', byMode['sigterm-midop'] === 'PASS'],
    ['normal-exit cleanup PASS (reported separately)', byMode['normal-exit'] === 'PASS'],
  ];
  console.log('');
  for (const [label, ok] of checks) {
    console.log(`${label}: ${ok ? 'PASS' : 'FAIL'}`);
    if (!ok) allOk = false;
  }
  console.log(`\nRESULT: ${allOk ? 'ALL CONTROLS PASS' : 'CONTROL FAILURE'}`);
} finally {
  await fixture.close();
}
process.exit(allOk ? 0 : 1);
}
