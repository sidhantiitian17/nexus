#!/usr/bin/env node
// Gate replay verification: positive control + negative controls.
//
// Positive: the real fixture starts idle/empty with submit count 0 and
// only produces RESULT:<query> after a real submit. The replay must
// pass (exit 0, 11/11 steps), and the fixture server's run-tagged
// ledger must read 0 before the run and exactly 1 after it. The
// ledger is held server-side, so page DOM text alone cannot fake a
// submit that never reached the server; exactly-1 also catches a
// duplicate dispatch or silent retry.
//
// Negative A (pre-filled): expected result already on the page, submit
// is a no-op. Must be rejected at a pre-action assert (r2b/r2c/r2d).
//
// Negative B (Dot's control, 2026-12-18): idle/empty start, submit
// handler is a no-op. Pre-action asserts must PASS and the replay must
// then fail waiting for the effect (wait step), with ledger still 0.
// Rejecting for any other reason (e.g. a crash) does not count.
//
// Negative C (auto-fill cheat): idle/empty start; once the replay
// fills the query, the page itself fills ready/RESULT without any
// submit. (Input-triggered, not a page-load timer: a load timer
// races the pre-action asserts — measured 2026-12-18, 1 of 3 runs
// rejected at step 3 instead of the count step, which proves
// nothing about the count ledger.) Final-value asserts pass here, so
// only the run-tagged submit count (r7b: expected "1", got "0") and
// the server ledger (0) can reject it. This is the falsifier for
// "final text proves the action caused the effect" — it does not.
//
// Negative D (wrong-query cheat, Dot 2026-12-18): the page submits
// a DIFFERENT query (beta-wrong) to the server but displays
// RESULT:alpha-42 with submit count 1. Every DOM assert passes and
// the ledger count reads 1, so a count-only ledger accepts a run
// that submitted the wrong thing. Only exact server-side query
// validation (ledger queries must equal ["alpha-42"]) rejects it.
// The positive control asserts the same equality on the real
// fixture, so the query check itself is falsifiable both ways.
//
// Negative E (unsigned file, no local exception): replay must refuse
// before any step runs, because it needs a signed spec by default.
//
// Usage: node scripts/gate-replay-verify.mjs [nexus-binary]
// Env:   NEXUS_BIN overrides the binary path.
// Exit:  0 only if positive passes AND every negative is rejected
//        for its expected reason.
import http from 'node:http';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { startFixtureServer } from '../test/fixtures/server.js';

const root = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const bin = process.argv[2] || process.env.NEXUS_BIN ||
  path.join(root, 'native/target/release/nexus');
// Chrome's sandbox refuses root, so a root-run verifier spawns the
// engine as nobody (the gate container already runs non-root).
// Least privilege (Dot review 2026-12-18): unpredictable mkdtemp
// dir (0o700), handed to nobody when root-run, replay copy 0o600
// inside it — never a predictable world-readable temp path.
const replayDir = fs.mkdtempSync(path.join(os.tmpdir(), 'nexus-gate-replay-'));
fs.chmodSync(replayDir, 0o700);
const replayFile = path.join(replayDir, 'search-replay.jsonl');
fs.copyFileSync(path.join(root, 'examples/search-replay.jsonl'), replayFile);
fs.chmodSync(replayFile, 0o600);
if (typeof process.getuid === 'function' && process.getuid() === 0) {
  try {
    fs.chownSync(replayDir, 65534, 65534);
    fs.chownSync(replayFile, 65534, 65534);
  } catch (e) { throw new Error(`cannot hand replay dir to nobody: ${e.message}`); }
}

// Step numbers in examples/search-replay.jsonl (1-based):
// r1=1 r2=2 r2b=3 r2c=4 r2d=5 r3=6 r4=7 r5=8 r6=9 r7=10 r7b=11
const STEP = { preFirst: 3, preLast: 5, wait: 8, countPost: 11 };

function startStaticFixture(html) {
  const ledger = new Map();
  const entry = (run) => {
    if (!ledger.has(run)) ledger.set(run, { submits: 0, queries: [] });
    return ledger.get(run);
  };
  const server = http.createServer((req, res) => {
    const u = new URL(req.url || '/', 'http://127.0.0.1');
    if (u.pathname === '/__submit' && req.method === 'POST') {
      const run = u.searchParams.get('run') || 'default';
      const e = entry(run);
      e.submits += 1;
      e.queries.push(u.searchParams.get('q') ?? '');
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ run, submits: e.submits, queries: e.queries }));
      return;
    }
    if (u.pathname === '/__ledger') {
      const run = u.searchParams.get('run') || 'default';
      const e = ledger.get(run) || { submits: 0, queries: [] };
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ run, submits: e.submits, queries: e.queries }));
      return;
    }
    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
    res.end(html);
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      resolve({
        url: `http://127.0.0.1:${port}/`,
        getSubmits: (run = 'default') => ledger.get(run)?.submits || 0,
        getQueries: (run = 'default') => [...(ledger.get(run)?.queries || [])],
        close: () => new Promise((r) => server.close(r)),
      });
    });
  });
}

const page = (status, value, script) => `<!doctype html><html><body>
  <form id="search-form">
    <input id="query-input" type="text">
    <button id="submit-btn" type="submit">Submit Query</button>
  </form>
  <div id="result-status" role="status">${status}</div>
  <div id="result-value" role="region">${value}</div>
  <div id="submit-count" role="status">0</div>
  <script>${script}</script></body></html>`;

const noopSubmit = `document.getElementById('search-form')
  .addEventListener('submit', (e) => e.preventDefault());`;

function runReplay(url, flags = ['--allow-unsigned']) {
  // The example is an unsigned local fixture. Replay refuses one by default
  // (APISPEC-09), so these controls ask for the local exception by name;
  // negative E below checks that the default itself still refuses.
  // Async spawn is required: the fixture servers live in this
  // process, and a synchronous spawn would block the event loop
  // and starve them (navigate then times out for the wrong reason).
  const params = JSON.stringify({ url, query: 'alpha-42', expected: 'RESULT:alpha-42' });
  const t0 = Date.now();
  return new Promise((resolve) => {
    const child = (typeof process.getuid === 'function' && process.getuid() === 0)
      ? spawn('setpriv', ['--reuid=nobody', '--regid=nogroup', '--clear-groups', bin, 'replay', replayFile, '--params', params, ...flags])
      : spawn(bin, ['replay', replayFile, '--params', params, ...flags]);
    let out = '';
    child.stdout.on('data', (d) => { out += d; });
    child.stderr.on('data', (d) => { out += d; });
    const killer = setTimeout(() => child.kill('SIGKILL'), 60000);
    child.on('close', (status) => {
      clearTimeout(killer);
      let parsed = null;
      try { parsed = JSON.parse(out.trim().split('\n').pop()); } catch { /* keep null */ }
      resolve({ status, out, ms: Date.now() - t0, parsed });
    });
  });
}

function failInfo(r) {
  const d = r.parsed?.error?.details || {};
  return { code: r.parsed?.error?.code || 'UNPARSEABLE', failedStep: d.failedStep, completedSteps: d.completedSteps, op: d.op };
}

const runTag = `gate-${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
const good = await startFixtureServer();
const prefilled = await startStaticFixture(page('ready', 'RESULT:alpha-42', noopSubmit));
const idleNoop = await startStaticFixture(page('idle', '', noopSubmit));
const autoFill = await startStaticFixture(page('idle', '', `${noopSubmit}
  document.getElementById('query-input').addEventListener('input', () => {
    setTimeout(() => {
      document.getElementById('result-status').textContent = 'ready';
      document.getElementById('result-value').textContent = 'RESULT:alpha-42';
    }, 50);
  }, { once: true });`));
// Negative D: submits beta-wrong to the server, displays the
// expected RESULT and count 1. DOM and count both lie in its favour.
const wrongQuery = await startStaticFixture(page('idle', '', `
  document.getElementById('search-form').addEventListener('submit', (e) => {
    e.preventDefault();
    fetch('/__submit?run=default&q=beta-wrong', { method: 'POST', keepalive: true }).catch(() => {});
    document.getElementById('submit-count').textContent = '1';
    document.getElementById('result-status').textContent = 'ready';
    document.getElementById('result-value').textContent = 'RESULT:alpha-42';
  });`));

let allOk = true;
const check = (label, ok, detail) => {
  console.log(`${label}: ${ok ? 'PASS' : 'FAIL'} — ${detail}`);
  if (!ok) allOk = false;
};

try {
  const before = good.getSubmits(runTag);
  const pos = await runReplay(`${good.url}?run=${runTag}`);
  const after = good.getSubmits(runTag);
  const posSteps = pos.parsed?.result?.stepsCompleted;
  console.log(`POSITIVE control: exit=${pos.status} ms=${pos.ms} steps=${posSteps}/11 ledger ${before}->${after}`);
  check('positive replay', pos.status === 0 && posSteps === 11, `exit=${pos.status} steps=${posSteps}`);
  check('positive ledger exactly-once', before === 0 && after === 1, `run=${runTag} before=${before} after=${after}`);
  const posQueries = good.getQueries(runTag);
  check('positive ledger exact query', JSON.stringify(posQueries) === JSON.stringify(['alpha-42']),
    `queries=${JSON.stringify(posQueries)} expected=["alpha-42"]`);

  const negA = await runReplay(prefilled.url);
  const a = failInfo(negA);
  console.log(`\nNEGATIVE A (pre-filled, submit no-op): exit=${negA.status} ms=${negA.ms} code=${a.code} failedStep=${a.failedStep}`);
  check('negative A rejected at pre-assert',
    negA.status !== 0 && a.code === 'ASSERTION_FAILED' && a.failedStep >= STEP.preFirst && a.failedStep <= STEP.preLast && prefilled.getSubmits() === 0,
    `code=${a.code} failedStep=${a.failedStep} ledger=${prefilled.getSubmits()}`);

  const negB = await runReplay(idleNoop.url);
  const b = failInfo(negB);
  console.log(`\nNEGATIVE B (idle/empty, submit no-op): exit=${negB.status} ms=${negB.ms} code=${b.code} failedStep=${b.failedStep} completed=${b.completedSteps}`);
  check('negative B pre-asserts pass, effect wait fails',
    negB.status !== 0 && b.code === 'TIMEOUT' && b.failedStep === STEP.wait && b.completedSteps >= STEP.preLast && idleNoop.getSubmits() === 0,
    `code=${b.code} failedStep=${b.failedStep} completed=${b.completedSteps} ledger=${idleNoop.getSubmits()}`);

  const negC = await runReplay(autoFill.url);
  const c = failInfo(negC);
  console.log(`\nNEGATIVE C (auto-fill cheat, submit no-op): exit=${negC.status} ms=${negC.ms} code=${c.code} failedStep=${c.failedStep}`);
  check('negative C rejected by submit count, not final text',
    negC.status !== 0 && c.code === 'ASSERTION_FAILED' && c.failedStep === STEP.countPost && autoFill.getSubmits() === 0,
    `code=${c.code} failedStep=${c.failedStep} ledger=${autoFill.getSubmits()}`);

  const negD = await runReplay(wrongQuery.url);
  const dSteps = negD.parsed?.result?.stepsCompleted;
  const dQueries = wrongQuery.getQueries();
  console.log(`\nNEGATIVE D (wrong-query cheat): exit=${negD.status} ms=${negD.ms} steps=${dSteps}/11 ledger=${wrongQuery.getSubmits()} queries=${JSON.stringify(dQueries)}`);
  // The cheat is designed to pass every DOM assert and the count
  // ledger. This check passes only if the server-side exact-query
  // validation is what rejects it: replay green, count 1, but the
  // submitted query is not the one the replay was asked to submit.
  check('negative D rejected by ledger exact query, not DOM or count',
    negD.status === 0 && dSteps === 11 && wrongQuery.getSubmits() === 1 &&
      JSON.stringify(dQueries) !== JSON.stringify(['alpha-42']),
    `exit=${negD.status} steps=${dSteps} ledger=${wrongQuery.getSubmits()} queries=${JSON.stringify(dQueries)}`);

  const eTag = `${runTag}-e`;
  const negE = await runReplay(`${good.url}?run=${eTag}`, []);
  const e = failInfo(negE);
  console.log(`\nNEGATIVE E (unsigned replay, no local exception): exit=${negE.status} ms=${negE.ms} code=${e.code}`);
  check('negative E refused before any step',
    negE.status !== 0 && e.code === 'APISPEC_INVALID' &&
      negE.parsed?.error?.details?.stepsExecuted === 0 && good.getSubmits(eTag) === 0,
    `code=${e.code} ledger=${good.getSubmits(eTag)}`);

  console.log(`\nRESULT: ${allOk ? 'ALL CONTROLS PASS' : 'CONTROL FAILURE'}`);
  process.exitCode = allOk ? 0 : 1; // not process.exit: finally must clean up
} finally {
  await good.close();
  await prefilled.close();
  await idleNoop.close();
  await autoFill.close();
  await wrongQuery.close();
  try { fs.rmSync(replayDir, { recursive: true, force: true }); } catch { /* best effort */ }
}
