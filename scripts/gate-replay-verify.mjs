#!/usr/bin/env node
// Gate replay verification: positive control + three negative controls.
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
// Negative C (auto-fill cheat): idle/empty start, a timer fills
// ready/RESULT without any submit. Final-value asserts pass here, so
// only the run-tagged submit count (r7b: expected "1", got "0") and
// the server ledger (0) can reject it. This is the falsifier for
// "final text proves the action caused the effect" — it does not.
//
// Usage: node scripts/gate-replay-verify.mjs [nexus-binary]
// Env:   NEXUS_BIN overrides the binary path.
// Exit:  0 only if positive passes AND every negative is rejected
//        for its expected reason.
import http from 'node:http';
import { spawn } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { startFixtureServer } from '../test/fixtures/server.js';

const root = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const bin = process.argv[2] || process.env.NEXUS_BIN ||
  path.join(root, 'native/target/release/nexus');
const replayFile = path.join(root, 'examples/search-replay.jsonl');

// Step numbers in examples/search-replay.jsonl (1-based):
// r1=1 r2=2 r2b=3 r2c=4 r2d=5 r3=6 r4=7 r5=8 r6=9 r7=10 r7b=11
const STEP = { preFirst: 3, preLast: 5, wait: 8, countPost: 11 };

function startStaticFixture(html) {
  const ledger = new Map();
  const server = http.createServer((req, res) => {
    const u = new URL(req.url || '/', 'http://127.0.0.1');
    if (u.pathname === '/__submit' && req.method === 'POST') {
      const run = u.searchParams.get('run') || 'default';
      ledger.set(run, (ledger.get(run) || 0) + 1);
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ run, submits: ledger.get(run) }));
      return;
    }
    if (u.pathname === '/__ledger') {
      const run = u.searchParams.get('run') || 'default';
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ run, submits: ledger.get(run) || 0 }));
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
        getSubmits: (run = 'default') => ledger.get(run) || 0,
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

function runReplay(url) {
  // Async spawn is required: the fixture servers live in this
  // process, and a synchronous spawn would block the event loop
  // and starve them (navigate then times out for the wrong reason).
  const params = JSON.stringify({ url, query: 'alpha-42', expected: 'RESULT:alpha-42' });
  const t0 = Date.now();
  return new Promise((resolve) => {
    const child = spawn(bin, ['replay', replayFile, '--params', params]);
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
  setTimeout(() => {
    document.getElementById('result-status').textContent = 'ready';
    document.getElementById('result-value').textContent = 'RESULT:alpha-42';
  }, 150);`));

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

  console.log(`\nRESULT: ${allOk ? 'ALL CONTROLS PASS' : 'CONTROL FAILURE'}`);
  process.exit(allOk ? 0 : 1);
} finally {
  await good.close();
  await prefilled.close();
  await idleNoop.close();
  await autoFill.close();
}
