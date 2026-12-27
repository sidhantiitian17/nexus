#!/usr/bin/env node
// IRYS / Nexus combined hackathon demo (Part 1 + Docs + Signals + Convergence + Iterations + Synthesis + Memory).
//
// Demonstrates against the combined `nexus` binary over stdio MCP (plus CLI
// `nexus ledger digest`, read-only `nexus ledger visualize`, and CLI
// `nexus memory`):
//   1. Isolated temporary NEXUS_HOME (0700) cleaned up on exit.
//   2. Deterministic synthetic local fixtures for multiple independent
//      .example sources served strictly on 127.0.0.1:0 (zero network access).
//   3. Real sandboxed browser extraction (Chrome sandbox enabled, unchanged
//      NEXUS_CHROME_PATH) and real Nexus evidence-capture check verifying
//      loopback citations are refused (evidenceRecorded:false, FACT rejected).
//   4. Explicitly labeled SYNTHETIC_TEST_EVIDENCE seeding in extracts.jsonl
//      (STATE-AUTH-01 HMAC chain) for exact extracted fixture text and
//      synthetic document/resolution fixtures under public-shaped .example URLs,
//      because production Nexus intentionally refuses loopback citations and
//      exposes no extract-registration CLI.
//   5. Default/read-only/pinned-writer MCP sessions (23 research tools; 9 read,
//      14 write), spoofed-agent & unknown-arg rejections, canonical scope claim
//      collision, bound FACT admission, self- and same-host corroboration
//      rejections, independent corroboration reaching ready:true (legacy parity
//      with convergence wrapper omitted), dispute readiness rejection, bounded
//      read pagination, and disputed-state restart persistence.
//   6. Real MCP document revision coverage (deterministic doc_<16-hex> IDs,
//      zero raw body persisted in ledger.jsonl, optional non-blocking doc,
//      unknown-section rejection, partial vs full self-reported read vs
//      extract-verified evidence, revision bump invalidating prior reads &
//      evidence, stale CAS rejection, and bounded coverage read).
//   7. Protected signal expiry refusal (CRITICAL KNOWLEDGE_GAP, LOW
//      MISSING_EVIDENCE, HIGH CONTRADICTION refuse EXPIRED with
//      SIGNAL_TRANSITION_INVALID; ACKNOWLEDGED stays blocking; non-protected
//      LOW STALE_FINDING allows explicit reasoned EXPIRED; closing a
//      CONTRADICTION signal referencing the disputed FACT never clears the
//      dispute).
//   8. Iterative research control: open iter-0001 with unresolved question,
//      successful pinned-agent assignment, duplicate assignment rejection
//      (same and different agent), live carry-forward of unresolved signals
//      and questions into iter-0002 with matching priorSnapshot, interruption
//      recovery status, question closure blocking convergence until resolved
//      with rationale, and STOPPED/CONVERGED terminal stop.
//   9. Combined hard convergence gate and read-only synthesis blocked -> ready
//      with verified citations across all 4 surfaces (nexus_research_convergence,
//      nexus_research_digest, nexus_research_status, CLI `nexus ledger digest`),
//      disputed fact excluded from verifiedFindings, independent explicit
//      dispute resolution with immutable audit history, and final restart
//      persistence verified in a fresh read-only process.
//  10. Read-only `nexus ledger visualize --format json|markdown|mermaid|html`
//      CLI across all 4 formats after readiness: byte-for-byte deterministic
//      repeated exports (3x per format), strict byte budgets, HTML/Mermaid
//      safety checks (no scripts/active links/directives), and zero disk writes.
//  11. Project-scoped `nexus memory` restart persistence, project isolation
//      (MEMORY_PROJECT_MISMATCH + separate store isolation), and hard forget
//      scrubbing verified in fresh CLI processes inside temporary storage only.
//
// Usage:
//   node scripts/irys-demo.mjs [path-to-nexus-binary] [--json]
//
// Defaults to native/target/debug/nexus relative to repo root.
// Never modifies production state, network config, credentials, sandbox,
// evidence-binding rules, or browser policies.

import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const REPO_ROOT = path.dirname(path.dirname(fileURLToPath(import.meta.url)));
const DEFAULT_BIN = path.resolve(REPO_ROOT, 'native', 'target', 'debug', 'nexus');
const JSON_ONLY = process.argv.includes('--json');
const POSITIONAL_ARGS = process.argv.slice(2).filter((a) => !a.startsWith('--'));
const NEXUS_BIN = path.resolve(POSITIONAL_ARGS[0] || process.env.NEXUS_BIN || DEFAULT_BIN);

const RESEARCH_QUESTION = 'batch-r101-settlement';
const FIXTURE_SOURCES = [
  {
    id: 'alpha',
    route: '/sources/alpha.example/report',
    citationUrl: 'https://alpha.example/report',
    title: 'Alpha Clearing Notice (Synthetic Local Fixture)',
    text: 'SYNTHETIC FIXTURE alpha.example: Batch R-101 settlement window is 48 hours.',
  },
  {
    id: 'alphaMirror',
    route: '/sources/cdn.alpha.example/mirror',
    citationUrl: 'https://cdn.alpha.example/mirror',
    title: 'Alpha CDN Mirror (Synthetic Local Fixture)',
    text: 'SYNTHETIC FIXTURE cdn.alpha.example: Mirror copy confirms Batch R-101 settlement window is 48 hours.',
  },
  {
    id: 'beta',
    route: '/sources/beta.example/bulletin',
    citationUrl: 'https://beta.example/bulletin',
    title: 'Beta Depository Bulletin (Synthetic Local Fixture)',
    text: 'SYNTHETIC FIXTURE beta.example: Independent registry confirms Batch R-101 settles in 48 hours.',
  },
  {
    id: 'gamma',
    route: '/sources/gamma.example/erratum',
    citationUrl: 'https://gamma.example/erratum',
    title: 'Gamma Audit Erratum (Synthetic Local Fixture)',
    text: 'SYNTHETIC FIXTURE gamma.example: Correction notice reports Batch R-101 settlement delayed to 72 hours.',
  },
];

// Clearly labeled synthetic local fixtures for document coverage, signal
// resolution, and independent dispute resolution. Never fetched over network.
const DOC_SPEC_URL = 'https://spec.example/r101';
const DOC_SPEC_V1_SENTINEL = 'SYNTHETIC_DOC_V1_BODY_NEVER_PERSISTED_9F3A';
const DOC_SPEC_V1_TEXT = [
  '# Batch R-101 Settlement Spec (Synthetic v1)',
  '',
  '## Scope',
  `${DOC_SPEC_V1_SENTINEL}: synthetic local fixture scope.`,
  '',
  '## Settlement Window',
  'Synthetic v1 notes a 48 hour settlement window.',
  '',
  '## Audit',
  'Synthetic v1 audit trail placeholder.',
].join('\n');

const DOC_SPEC_V2_SENTINEL = 'SYNTHETIC_DOC_V2_BODY_NEVER_PERSISTED_C71E';
const DOC_SPEC_V2_TEXT = [
  '# Batch R-101 Settlement Spec (Synthetic v2)',
  '',
  '## Scope',
  `${DOC_SPEC_V2_SENTINEL}: restated synthetic local fixture scope.`,
  '',
  '## Settlement Window',
  'Synthetic v2 reconciles 48 hour standard with erratum notes.',
  '',
  '## Audit',
  'Synthetic v2 audit reconciliation checklist.',
].join('\n');

const SYNTHETIC_SIGNAL_EVIDENCE = {
  url: 'https://sig-resolve.example/note',
  text: 'SYNTHETIC_TEST_EVIDENCE sig-resolve.example: Verified closure evidence for protected signals.',
};

const SYNTHETIC_DISPUTE_RESOLUTION = {
  url: 'https://audit.example/r101-resolution',
  text: 'SYNTHETIC_TEST_EVIDENCE audit.example: Independent audit resolves gamma erratum in favor of 48 hours.',
};

const EXPECTED_READ_TOOLS = [
  'nexus_research_convergence',
  'nexus_research_coverage',
  'nexus_research_digest',
  'nexus_research_dispute_audit',
  'nexus_research_iteration_status',
  'nexus_research_read',
  'nexus_research_signal_list',
  'nexus_research_status',
  'nexus_research_synthesis',
];

const EXPECTED_SEEDED_URLS = new Set([
  ...FIXTURE_SOURCES.map((s) => s.citationUrl),
  DOC_SPEC_URL,
  SYNTHETIC_SIGNAL_EVIDENCE.url,
  SYNTHETIC_DISPUTE_RESOLUTION.url,
]);

const ITERATION_QUESTION = 'Verify R-101 erratum resolution';
const MEMORY_FORGET_SENTINEL = 'MEM_SYNTHETIC_FORGET_9A7C';

function log(msg) {
  if (!JSON_ONLY) {
    process.stdout.write(`${msg}\n`);
  }
}

function sha256Hex(text) {
  return crypto.createHash('sha256').update(text, 'utf8').digest('hex');
}

function hmacHex(keyBuf, msgBuf) {
  return crypto.createHmac('sha256', keyBuf).update(msgBuf).digest('hex');
}

function escapeHtml(s) {
  return s
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;');
}

function renderFixtureHtml(src) {
  return [
    '<!doctype html>',
    '<html lang="en">',
    '<head>',
    '  <meta charset="utf-8">',
    `  <title>${escapeHtml(src.title)}</title>`,
    '</head>',
    '<body>',
    `  <header><p>Synthetic local fixture for ${escapeHtml(src.citationUrl)} (no external network)</p></header>`,
    `  <main id="evidence">${escapeHtml(src.text)}</main>`,
    '</body>',
    '</html>',
    '',
  ].join('\n');
}

function startFixtureServer() {
  const routes = new Map();
  for (const src of FIXTURE_SOURCES) {
    routes.set(src.route, renderFixtureHtml(src));
  }
  const server = http.createServer((req, res) => {
    const reqUrl = new URL(req.url || '/', 'http://127.0.0.1');
    const body = routes.get(reqUrl.pathname);
    if (!body) {
      res.writeHead(404, {
        'Content-Type': 'text/plain; charset=utf-8',
        'Content-Security-Policy': "default-src 'none'",
      });
      res.end('not found\n');
      return;
    }
    res.writeHead(200, {
      'Content-Type': 'text/html; charset=utf-8',
      'Cache-Control': 'no-store',
      'Content-Security-Policy': "default-src 'none'",
    });
    res.end(body);
  });
  return new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const addr = server.address();
      assert(addr && typeof addr === 'object', 'fixture server must bind ephemeral TCP port');
      resolve({
        baseUrl: `http://127.0.0.1:${addr.port}`,
        close: () => new Promise((r) => server.close(() => r())),
      });
    });
  });
}

/**
 * Seeds a STATE-AUTH-01 HMAC-chained synthetic extract record into
 * `<nexusHome>/extracts.jsonl` matching `ledger::load_extracts_with_head`.
 *
 * TEST/DEMO ONLY: Production Nexus intentionally rejects loopback URLs in
 * `ledger::evidence_ok` and intentionally provides no extract-registration CLI.
 * This helper records exact local synthetic fixture text under synthetic
 * `.example` URLs inside an isolated temporary NEXUS_HOME so the demo can
 * exercise evidence-bound FACT/corroboration/dispute/coverage/signal/
 * convergence flows offline.
 */
function seedSyntheticExtract(nexusHome, url, text, truncated = false) {
  const keyPath = path.join(nexusHome, 'state.key');
  let key;
  if (fs.existsSync(keyPath)) {
    key = Buffer.from(fs.readFileSync(keyPath, 'utf8').trim(), 'hex');
  } else {
    key = crypto.randomBytes(32);
    fs.writeFileSync(keyPath, key.toString('hex'), { mode: 0o600 });
    fs.chmodSync(keyPath, 0o600);
  }
  const regPath = path.join(nexusHome, 'extracts.jsonl');
  let prev;
  if (fs.existsSync(regPath)) {
    const lines = fs
      .readFileSync(regPath, 'utf8')
      .trim()
      .split('\n')
      .filter(Boolean);
    const last = JSON.parse(lines[lines.length - 1]);
    prev = last.mac;
  } else {
    prev = hmacHex(key, Buffer.from('nexus-state-genesis-v1:extracts', 'utf8'));
  }
  const hash = sha256Hex(text);
  const ts = Math.floor(Date.now() / 1000);
  const bytes = Buffer.byteLength(text, 'utf8');
  // Canonical struct order in ExtractRecord (mac absent):
  // hash, url, ts, bytes, truncated, prev
  const canonical = JSON.stringify({ hash, url, ts, bytes, truncated, prev });
  const msg = Buffer.concat([Buffer.from(prev, 'hex'), Buffer.from(canonical, 'utf8')]);
  const mac = hmacHex(key, msg);
  const line = `${JSON.stringify({ hash, url, ts, bytes, truncated, prev, mac })}\n`;
  fs.appendFileSync(regPath, line, { mode: 0o600 });
  fs.chmodSync(regPath, 0o600);
  return { hash, bytes, url, ts };
}

function cliDigest(binPath, nexusHome, budgetBytes = 8192) {
  const out = execFileSync(binPath, ['ledger', 'digest', '--budget-bytes', String(budgetBytes)], {
    env: {
      ...process.env,
      NEXUS_HOME: nexusHome,
      HOME: nexusHome,
    },
    encoding: 'utf8',
    timeout: 15_000,
  });
  const parsed = JSON.parse(out.trim());
  assert.equal(parsed.ok, true, `cli ledger digest failed: ${out}`);
  return parsed.result;
}

function dirSnapshot(dir) {
  const entries = [];
  if (!fs.existsSync(dir)) return entries;
  for (const name of fs.readdirSync(dir).sort()) {
    const full = path.join(dir, name);
    const st = fs.lstatSync(full);
    if (st.isDirectory()) {
      for (const sub of dirSnapshot(full)) {
        entries.push([`${name}/${sub[0]}`, sub[1]]);
      }
    } else if (st.isFile()) {
      entries.push([name, fs.readFileSync(full).toString('hex')]);
    }
  }
  return entries;
}

function runVisualizeCli(binPath, nexusHome, format) {
  const res = spawnSync(binPath, ['ledger', 'visualize', '--format', format], {
    env: {
      ...process.env,
      NEXUS_HOME: nexusHome,
      HOME: nexusHome,
      NO_COLOR: '1',
    },
    encoding: null,
    timeout: 15_000,
    maxBuffer: 1024 * 1024,
  });
  assert.equal(res.error, undefined, `nexus ledger visualize (${format}) spawn error: ${res.error}`);
  assert.equal(
    res.status,
    0,
    `nexus ledger visualize (${format}) failed (status=${res.status}): ${res.stderr?.toString('utf8') || ''}`,
  );
  return res.stdout;
}

function runMemoryCli(binPath, nexusHome, args) {
  const res = spawnSync(binPath, ['memory', ...args], {
    env: {
      ...process.env,
      NEXUS_HOME: nexusHome,
      HOME: nexusHome,
    },
    cwd: nexusHome,
    encoding: 'utf8',
    timeout: 15_000,
  });
  assert.equal(res.error, undefined, `nexus memory spawn error: ${res.error}`);
  const stdout = (res.stdout || '').trim();
  const parsed = stdout ? JSON.parse(stdout) : null;
  return {
    status: res.status,
    ok: res.status === 0 && parsed?.ok === true,
    body: parsed,
    stderr: (res.stderr || '').trim(),
  };
}

class McpSession {
  constructor(child, label) {
    this.child = child;
    this.label = label;
    this.nextId = 1;
    this.pending = new Map();
    this.stderrChunks = [];
    this.closed = false;

    this.rl = readline.createInterface({ input: child.stdout, crlfDelay: Infinity });
    this.rl.on('line', (line) => {
      if (!line.trim()) return;
      let msg;
      try {
        msg = JSON.parse(line);
      } catch {
        this._failAll(new Error(`[${this.label}] invalid JSON on stdout: ${line.slice(0, 200)}`));
        return;
      }
      if (msg.id !== undefined && this.pending.has(msg.id)) {
        const entry = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        clearTimeout(entry.timer);
        entry.resolve(msg);
      }
    });
    child.stderr.on('data', (chunk) => {
      this.stderrChunks.push(chunk.toString('utf8'));
    });
    child.once('exit', (code, signal) => {
      this.closed = true;
      this.exitInfo = { code, signal };
      this._failAll(
        new Error(
          `[${this.label}] process exited unexpectedly (code=${code}, signal=${signal}): ${this.stderr()}`,
        ),
      );
    });
  }

  stderr() {
    return this.stderrChunks.join('').trim().slice(0, 800);
  }

  _failAll(err) {
    for (const [, entry] of this.pending) {
      clearTimeout(entry.timer);
      entry.reject(err);
    }
    this.pending.clear();
  }

  rpc(method, params = {}, timeoutMs = 30_000) {
    if (this.closed) {
      return Promise.reject(new Error(`[${this.label}] session already closed`));
    }
    const id = this.nextId++;
    const payload = JSON.stringify({ jsonrpc: '2.0', id, method, params });
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`[${this.label}] timeout after ${timeoutMs}ms waiting for ${method} (id=${id})`));
      }, timeoutMs);
      this.pending.set(id, { resolve, reject, timer });
      this.child.stdin.write(`${payload}\n`);
    });
  }

  notify(method, params = {}) {
    if (this.closed) return;
    this.child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', method, params })}\n`);
  }

  async init() {
    const res = await this.rpc('initialize', {
      protocolVersion: '2025-06-18',
      capabilities: {},
      clientInfo: { name: 'irys-demo', version: '2.0.0' },
    });
    assert(res.result, `[${this.label}] initialize failed: ${JSON.stringify(res)}`);
    this.notify('notifications/initialized');
    return res.result;
  }

  async listTools() {
    const res = await this.rpc('tools/list', {});
    assert(Array.isArray(res.result?.tools), `[${this.label}] tools/list invalid: ${JSON.stringify(res)}`);
    return res.result.tools;
  }

  async callRaw(name, args = {}, timeoutMs = 30_000) {
    return this.rpc('tools/call', { name, arguments: args }, timeoutMs);
  }

  async call(name, args = {}, timeoutMs = 30_000) {
    const res = await this.callRaw(name, args, timeoutMs);
    assert(res.result, `[${this.label}] ${name} returned RPC error: ${JSON.stringify(res)}`);
    const isError = Boolean(res.result.isError);
    const text = res.result.content?.[0]?.text;
    assert.equal(typeof text, 'string', `[${this.label}] ${name} missing content[0].text`);
    const envelope = JSON.parse(text);
    return { isError, envelope };
  }

  async close() {
    if (this.closed) return this.exitInfo || { code: 0, signal: null };
    return new Promise((resolve) => {
      const killTimer = setTimeout(() => {
        if (!this.closed) this.child.kill('SIGKILL');
      }, 5_000);
      this.child.once('exit', (code, signal) => {
        clearTimeout(killTimer);
        this.rl.close();
        resolve({ code, signal });
      });
      this.child.stdin.end();
    });
  }
}

function spawnMcp(binPath, nexusHome, args, label, activeSessions) {
  const env = {
    ...process.env,
    NEXUS_HOME: nexusHome,
    HOME: nexusHome,
  };
  const child = spawn(binPath, args, {
    env,
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  const session = new McpSession(child, label);
  activeSessions.add(session);
  return session;
}

async function closeSession(session, activeSessions) {
  activeSessions.delete(session);
  return session.close();
}

async function assertAllSurfacesAgree(binPath, nexusHome, session, expectedReady) {
  const cli = cliDigest(binPath, nexusHome, 8192);
  const dig = await session.call('nexus_research_digest', { budgetBytes: 8192 });
  const st = await session.call('nexus_research_status', { budgetBytes: 8192 });
  const conv = await session.call('nexus_research_convergence', { budgetBytes: 8192 });
  assert.equal(dig.isError, false, `digest failed: ${JSON.stringify(dig.envelope)}`);
  assert.equal(st.isError, false, `status failed: ${JSON.stringify(st.envelope)}`);
  assert.equal(conv.isError, false, `convergence failed: ${JSON.stringify(conv.envelope)}`);

  assert.equal(cli.ready, expectedReady, `cli digest mismatch: ${JSON.stringify(cli)}`);
  assert.equal(dig.envelope.result.ready, expectedReady, `mcp digest mismatch: ${JSON.stringify(dig.envelope)}`);
  assert.equal(st.envelope.result.ready, expectedReady, `mcp status mismatch: ${JSON.stringify(st.envelope)}`);
  assert.equal(conv.envelope.result.converged, expectedReady, `convergence.converged mismatch: ${JSON.stringify(conv.envelope)}`);
  assert.equal(conv.envelope.result.ready, expectedReady, `convergence.ready mismatch: ${JSON.stringify(conv.envelope)}`);

  // No scoring override field anywhere.
  assert.equal(Object.hasOwn(conv.envelope.result, 'score'), false);
  assert.equal(Object.hasOwn(dig.envelope.result, 'score'), false);
  assert.equal(Object.hasOwn(st.envelope.result, 'score'), false);
  assert.equal(Object.hasOwn(cli, 'score'), false);

  return {
    cli,
    digest: dig.envelope.result,
    status: st.envelope.result,
    convergence: conv.envelope.result,
  };
}

function blockerCodes(convergence) {
  return convergence.blockers.map((b) => b.code);
}

async function runDemo() {
  const startMs = Date.now();
  assert(fs.existsSync(NEXUS_BIN), `nexus binary not found at ${NEXUS_BIN}`);
  fs.accessSync(NEXUS_BIN, fs.constants.X_OK);

  const nodeMajor = Number(process.versions.node.split('.')[0]);
  assert(nodeMajor >= 20, `Node >= 20 required (running ${process.versions.node})`);

  const nexusHome = fs.mkdtempSync(path.join(os.tmpdir(), 'nexus-irys-demo-'));
  fs.chmodSync(nexusHome, 0o700);

  const activeSessions = new Set();
  const fixtureServer = await startFixtureServer();
  const summary = {
    binaryPath: path.relative(REPO_ROOT, NEXUS_BIN) || path.basename(NEXUS_BIN),
    nodeVersion: process.versions.node,
    chromePathConfigured: Boolean(process.env.NEXUS_CHROME_PATH),
    isolatedHomeMode: '0700',
    networkAccess: 'none (127.0.0.1 ephemeral synthetic fixture server only)',
    syntheticFixtures: true,
    syntheticSeededEvidence: true,
    stepsPassed: 0,
    stepsTotal: 13,
    steps: {},
  };

  try {
    log('=== Nexus Combined IRYS Demo (Part 1 + Docs + Signals + Convergence + Iterations + Synthesis + Visualize + Memory) ===');
    log(`Binary: ${summary.binaryPath} | Node: ${summary.nodeVersion} | Isolated NEXUS_HOME (0700)`);
    log('Local synthetic fixtures served on 127.0.0.1 ephemeral port (zero external requests)');

    // [1/12] Real sandboxed browser extraction + real loopback evidence refusal.
    const browser = spawnMcp(NEXUS_BIN, nexusHome, ['--mcp'], 'browser', activeSessions);
    await browser.init();
    const defaultTools = (await browser.listTools()).map((t) => t.name);
    const leaked = defaultTools.filter((n) => n.startsWith('nexus_research_'));
    assert.equal(leaked.length, 0, `default --mcp leaked research tools: ${leaked.join(', ')}`);
    const defCall = await browser.call('nexus_research_status', {});
    assert.equal(defCall.isError, true);
    assert.equal(defCall.envelope.error?.code, 'UNSUPPORTED_OP');

    const extracted = {};
    for (const src of FIXTURE_SOURCES) {
      const url = `${fixtureServer.baseUrl}${src.route}`;
      const nav = await browser.call('navigate', { url, waitUntil: 'load', timeoutMs: 25_000 }, 35_000);
      assert.equal(nav.isError, false, `navigate failed for ${src.id}: ${JSON.stringify(nav.envelope)}`);
      const ext = await browser.call(
        'extract',
        { selector: '#evidence', mode: 'text', timeoutMs: 15_000 },
        25_000,
      );
      assert.equal(ext.isError, false, `extract failed for ${src.id}: ${JSON.stringify(ext.envelope)}`);
      const r = ext.envelope.result;
      assert.equal(r.text, src.text, `extracted text mismatch for ${src.id}`);
      assert.equal(r.untrusted, true, `extract must mark content untrusted for ${src.id}`);
      assert.equal(r.evidenceRecorded, false, `loopback URL must NOT record evidence for ${src.id}`);
      extracted[src.id] = {
        loopbackUrl: url,
        citationUrl: src.citationUrl,
        text: r.text,
        sha256: sha256Hex(r.text),
        bytes: r.bytes,
        untrusted: r.untrusted,
        evidenceRecorded: r.evidenceRecorded,
      };
    }
    const browserExit = await closeSession(browser, activeSessions);
    assert.equal(browserExit.code, 0, `browser MCP exited with ${JSON.stringify(browserExit)}`);
    assert.equal(
      fs.existsSync(path.join(nexusHome, 'extracts.jsonl')),
      false,
      'loopback browser extracts must not create extracts.jsonl',
    );
    summary.steps.browserExtraction = {
      sourcesExtracted: Object.keys(extracted).length,
      sandboxEnabled: true,
      allUntrusted: true,
      allLoopbackEvidenceRecordedFalse: true,
      extractsFileCreatedByLoopback: false,
      defaultMcpResearchTools: 0,
      defaultMcpStatusCode: defCall.envelope.error.code,
    };
    summary.stepsPassed += 1;
    log('[1/13] Sandboxed Chrome extracted 4/4 synthetic local fixtures; loopback evidenceRecorded=false');

    // [2/12] Seed clearly labeled SYNTHETIC_TEST_EVIDENCE for the 4 extracted .example fixtures.
    const seeded = {};
    for (const src of FIXTURE_SOURCES) {
      const rec = seedSyntheticExtract(nexusHome, src.citationUrl, extracted[src.id].text, false);
      assert.equal(rec.hash, extracted[src.id].sha256);
      seeded[src.id] = rec;
    }
    summary.steps.syntheticEvidenceSeed = {
      label: 'SYNTHETIC_TEST_EVIDENCE',
      reason: 'Loopback citations are refused by production evidence_ok and no extract-registration CLI exists.',
      initialSeededCount: Object.keys(seeded).length,
      sources: FIXTURE_SOURCES.map((s) => s.citationUrl),
      chainFormat: 'STATE-AUTH-01 HMAC-SHA256 (state.key 0600, extracts.jsonl 0600)',
    };
    summary.stepsPassed += 1;
    log('[2/13] SYNTHETIC_TEST_EVIDENCE seeded into extracts.jsonl (STATE-AUTH-01) for 4 .example fixtures');

    // [3/12] Read-only MCP session exposes 9 read tools and refuses writes.
    const ro = spawnMcp(NEXUS_BIN, nexusHome, ['--mcp', '--research'], 'readonly', activeSessions);
    await ro.init();
    const roResearchTools = (await ro.listTools())
      .map((t) => t.name)
      .filter((n) => n.startsWith('nexus_research_'))
      .sort();
    assert.deepEqual(roResearchTools, EXPECTED_READ_TOOLS);
    const writeRefusals = {};
    for (const [toolName, args] of [
      ['nexus_research_claim', { scope: 'https://alpha.example/report', question: RESEARCH_QUESTION }],
      ['nexus_research_doc_add', { name: 'refused.md', text: '# Refused' }],
      [
        'nexus_research_signal_create',
        { kind: 'FOLLOW_UP', severity: 'LOW', scope: 'https://alpha.example/report', text: 'refused' },
      ],
      [
        'nexus_research_resolve_dispute',
        {
          targetSeq: 1,
          disputeSeq: 2,
          corroborationSeq: 3,
          text: 'refused',
          citationUrl: SYNTHETIC_DISPUTE_RESOLUTION.url,
          extractHash: '0'.repeat(64),
        },
      ],
      [
        'nexus_research_iteration_step',
        {
          action: 'open',
          expectedIteration: 0,
        },
      ],
    ]) {
      const ref = await ro.call(toolName, args);
      assert.equal(ref.isError, true, `${toolName} must be refused in read-only mode`);
      assert.equal(ref.envelope.error?.code, 'RESEARCH_AGENT_REQUIRED');
      writeRefusals[toolName] = ref.envelope.error.code;
    }
    await closeSession(ro, activeSessions);
    summary.steps.readOnlySession = {
      researchReadTools: roResearchTools,
      readToolCount: roResearchTools.length,
      writeRefusals,
    };
    summary.stepsPassed += 1;
    log('[3/13] Read-only --mcp --research exposed 9 read tools; 5 write families refused (RESEARCH_AGENT_REQUIRED)');

    // [4/12] Pinned writer MCP sessions (23 tools), spoofed-agent & unknown-arg rejections, claim collision.
    const alpha = spawnMcp(
      NEXUS_BIN,
      nexusHome,
      ['--mcp', '--research', '--research-agent', 'worker-alpha'],
      'worker-alpha',
      activeSessions,
    );
    const beta = spawnMcp(
      NEXUS_BIN,
      nexusHome,
      ['--mcp', '--research', '--research-agent', 'worker-beta'],
      'worker-beta',
      activeSessions,
    );
    const gamma = spawnMcp(
      NEXUS_BIN,
      nexusHome,
      ['--mcp', '--research', '--research-agent', 'worker-gamma'],
      'worker-gamma',
      activeSessions,
    );
    const delta = spawnMcp(
      NEXUS_BIN,
      nexusHome,
      ['--mcp', '--research', '--research-agent', 'worker-delta'],
      'worker-delta',
      activeSessions,
    );
    await Promise.all([alpha.init(), beta.init(), gamma.init(), delta.init()]);

    const alphaToolDefs = (await alpha.listTools()).filter((t) => t.name.startsWith('nexus_research_'));
    assert.equal(alphaToolDefs.length, 23, `expected 23 research tools, got ${alphaToolDefs.length}`);

    for (const strictName of [
      'nexus_research_convergence',
      'nexus_research_synthesis',
      'nexus_research_iteration_step',
      'nexus_research_iteration_assign',
      'nexus_research_iteration_cancel',
      'nexus_research_iteration_status',
    ]) {
      const def = alphaToolDefs.find((t) => t.name === strictName);
      assert(def, `missing ${strictName}`);
      assert.equal(def.inputSchema.additionalProperties, false, `${strictName} must forbid additionalProperties`);
      for (const forbidden of ['agent', 'path', 'ledgerPath', 'grant', 'bundle', 'op', 'id', 'score', 'override', 'ignoreSignals', 'allowPartial']) {
        assert.equal(Object.hasOwn(def.inputSchema.properties, forbidden), false, `${strictName} exposes forbidden prop ${forbidden}`);
      }
    }
    const overrideAttempt = await alpha.callRaw('nexus_research_convergence', { override: true });
    assert.equal(overrideAttempt.error?.code, -32602);
    const synthOverrideAttempt = await alpha.callRaw('nexus_research_synthesis', { override: true });
    assert.equal(synthOverrideAttempt.error?.code, -32602);
    const iterSpoofAttempt = await alpha.callRaw('nexus_research_iteration_assign', {
      scope: 'https://alpha.example/report',
      agent: 'worker-beta',
    });
    assert.equal(iterSpoofAttempt.error?.code, -32602);

    const spoofAttempt = await alpha.callRaw('nexus_research_claim', {
      scope: 'https://alpha.example/report',
      agent: 'worker-beta',
    });
    assert.equal(spoofAttempt.error?.code, -32602, `spoofed agent must fail -32602: ${JSON.stringify(spoofAttempt)}`);

    const alphaClaim = await alpha.call('nexus_research_claim', {
      scope: 'https://alpha.example/report',
      question: RESEARCH_QUESTION,
      leaseSecs: 600,
    });
    assert.equal(alphaClaim.isError, false);
    assert.equal(alphaClaim.envelope.result.claimed, true);
    assert.equal(alphaClaim.envelope.result.holder, 'worker-alpha');

    const betaCollision = await beta.call('nexus_research_claim', {
      scope: 'https://ALPHA.example/report/',
      question: RESEARCH_QUESTION,
      leaseSecs: 600,
    });
    assert.equal(betaCollision.isError, false);
    assert.equal(betaCollision.envelope.result.claimed, false);
    assert.equal(betaCollision.envelope.result.holder, 'worker-alpha');

    const betaClaim = await beta.call('nexus_research_claim', {
      scope: 'https://beta.example/bulletin',
      question: RESEARCH_QUESTION,
      leaseSecs: 600,
    });
    assert.equal(betaClaim.isError, false);
    assert.equal(betaClaim.envelope.result.claimed, true);

    summary.steps.pinnedWritersAndClaims = {
      researchToolCount: alphaToolDefs.length,
      spoofedAgentRpcErrorCode: spoofAttempt.error.code,
      convergenceOverrideRpcErrorCode: overrideAttempt.error.code,
      synthesisOverrideRpcErrorCode: synthOverrideAttempt.error.code,
      iterationSpoofRpcErrorCode: iterSpoofAttempt.error.code,
      alphaClaimed: true,
      canonicalCollisionClaimed: false,
      collisionHolder: betaCollision.envelope.result.holder,
      betaSeparateClaimed: true,
    };
    summary.stepsPassed += 1;
    log('[4/13] 23 research tools (9 read, 14 write); spoofed agent & override refused (-32602); canonical claim collision deduplicated');

    // [5/12] Loopback FACT refusal, unbound hash refusal, bound FACT, corroboration independence, legacy parity.
    const loopbackFact = await alpha.call('nexus_research_fact', {
      scope: 'https://alpha.example/report',
      question: RESEARCH_QUESTION,
      text: 'Loopback test fact should be rejected.',
      citationUrl: extracted.alpha.loopbackUrl,
      extractHash: extracted.alpha.sha256,
    });
    assert.equal(loopbackFact.isError, true);
    assert.equal(loopbackFact.envelope.error?.code, 'LEDGER_FACT_UNVERIFIED');

    const unboundFact = await alpha.call('nexus_research_fact', {
      scope: 'https://alpha.example/report',
      question: RESEARCH_QUESTION,
      text: 'Unbound fake hash should be rejected.',
      citationUrl: 'https://alpha.example/report',
      extractHash: '0'.repeat(64),
    });
    assert.equal(unboundFact.isError, true);
    assert.equal(unboundFact.envelope.error?.code, 'LEDGER_EVIDENCE_UNBOUND');

    const factCall = await alpha.call('nexus_research_fact', {
      scope: 'https://alpha.example/report',
      question: RESEARCH_QUESTION,
      text: 'Batch R-101 settlement window is 48 hours (synthetic).',
      citationUrl: seeded.alpha.url,
      extractHash: seeded.alpha.hash,
    });
    assert.equal(factCall.isError, false);
    const factSeq = factCall.envelope.result.note.seq;

    const unconfirmedDigest = await beta.call('nexus_research_digest', { budgetBytes: 4096 });
    assert.equal(unconfirmedDigest.envelope.result.ready, false);
    assert.equal(unconfirmedDigest.envelope.result.unconfirmed, 1);

    const selfCorrob = await alpha.call('nexus_research_corroborate', {
      targetSeq: factSeq,
      citationUrl: seeded.beta.url,
      extractHash: seeded.beta.hash,
      text: 'Self-confirmation attempt.',
    });
    assert.equal(selfCorrob.isError, true);
    assert.equal(selfCorrob.envelope.error?.code, 'RESEARCH_SELF_CORROBORATION');

    const sameHostCorrob = await beta.call('nexus_research_corroborate', {
      targetSeq: factSeq,
      citationUrl: seeded.alphaMirror.url,
      extractHash: seeded.alphaMirror.hash,
      text: 'Subdomain mirror echo attempt.',
    });
    assert.equal(sameHostCorrob.isError, true);
    assert.equal(sameHostCorrob.envelope.error?.code, 'RESEARCH_NOT_INDEPENDENT');

    const validCorrob = await beta.call('nexus_research_corroborate', {
      targetSeq: factSeq,
      citationUrl: seeded.beta.url,
      extractHash: seeded.beta.hash,
      text: 'Independent beta.example confirmation.',
    });
    assert.equal(validCorrob.isError, false);
    const corrobSeq = validCorrob.envelope.result.note.seq;

    const activeClaimDigest = await alpha.call('nexus_research_digest', { budgetBytes: 4096 });
    assert.equal(activeClaimDigest.envelope.result.ready, false);
    assert.equal(activeClaimDigest.envelope.result.activeClaims, 2);

    const alphaRel = await alpha.call('nexus_research_release', {
      scope: 'https://alpha.example/report',
      question: RESEARCH_QUESTION,
    });
    const betaRel = await beta.call('nexus_research_release', {
      scope: 'https://beta.example/bulletin',
      question: RESEARCH_QUESTION,
    });
    assert.equal(alphaRel.isError, false);
    assert.equal(betaRel.isError, false);

    const legacyReady = await assertAllSurfacesAgree(NEXUS_BIN, nexusHome, alpha, true);
    assert.equal(legacyReady.digest.facts, 1);
    assert.equal(legacyReady.digest.corroborated, 1);
    assert.equal(legacyReady.digest.disputed, 0);
    assert.equal(legacyReady.digest.activeClaims, 0);
    assert.equal(legacyReady.convergence.hasExtendedEvents, false);
    assert.equal(legacyReady.convergence.blockerCount, 0);
    assert.equal(Object.hasOwn(legacyReady.digest, 'convergence'), false);
    assert.equal(Object.hasOwn(legacyReady.status, 'convergence'), false);

    summary.steps.evidenceAndCorroboration = {
      loopbackFactRefusal: loopbackFact.envelope.error.code,
      unboundFactRefusal: unboundFact.envelope.error.code,
      factSeq,
      corrobSeq,
      selfCorroborationRefusal: selfCorrob.envelope.error.code,
      sameHostCorroborationRefusal: sameHostCorrob.envelope.error.code,
      activeClaimsBlockedReady: true,
      readyAfterCorroborationAndRelease: true,
      legacyConvergenceWrapperOmitted: true,
    };
    summary.stepsPassed += 1;
    log('[5/13] Corroboration independence enforced; legacy ready:true matched across all 4 surfaces');

    // [6/12] Dispute rejection, bounded read pagination, and Part 1 disputed restart persistence.
    const disputeCall = await gamma.call('nexus_research_dispute', {
      targetSeq: factSeq,
      text: 'Erratum gamma.example reports 72-hour settlement delay (synthetic).',
      citationUrl: seeded.gamma.url,
      extractHash: seeded.gamma.hash,
    });
    assert.equal(disputeCall.isError, false);
    const disputeSeq = disputeCall.envelope.result.note.seq;

    const disputedSurfaces = await assertAllSurfacesAgree(NEXUS_BIN, nexusHome, gamma, false);
    const dRes = disputedSurfaces.digest;
    assert.equal(dRes.facts, 1);
    assert.equal(dRes.disputed, 1);
    assert.equal(dRes.items[0].status, 'DISPUTED');
    assert.equal(dRes.items[0].corroborations, 1);
    assert.equal(dRes.items[0].disputes, 1);

    const preRestartStatus = disputedSurfaces.status;
    const tightRead = await alpha.call('nexus_research_read', {
      since: 0,
      limit: 50,
      budgetBytes: 512,
    });
    const tightReadBytes = Buffer.byteLength(JSON.stringify(tightRead.envelope.result), 'utf8');
    assert(tightReadBytes <= 512, `bounded read exceeded 512 bytes: ${tightReadBytes}`);
    assert.equal(tightRead.envelope.result.truncated, true);

    await Promise.all([
      closeSession(alpha, activeSessions),
      closeSession(beta, activeSessions),
      closeSession(gamma, activeSessions),
      closeSession(delta, activeSessions),
    ]);

    const midRestart = spawnMcp(
      NEXUS_BIN,
      nexusHome,
      ['--mcp', '--research'],
      'mid-restart-readonly',
      activeSessions,
    );
    await midRestart.init();
    const midStatus = await midRestart.call('nexus_research_status', { budgetBytes: 8192 });
    const sMid = midStatus.envelope.result;
    assert.equal(sMid.ready, false);
    assert.equal(sMid.facts, preRestartStatus.facts);
    assert.equal(sMid.disputed, preRestartStatus.disputed);
    assert.equal(sMid.noteCount, preRestartStatus.noteCount);
    assert.equal(sMid.headSeq, preRestartStatus.headSeq);
    assert.equal(sMid.activeClaimCount, 0);

    const midDigest = await midRestart.call('nexus_research_digest', { budgetBytes: 8192 });
    assert.deepEqual(midDigest.envelope.result, dRes);

    const midSeenSeqs = [];
    let midCursor = 0;
    for (let guard = 0; guard < 20; guard += 1) {
      const page = await midRestart.call('nexus_research_read', {
        since: midCursor,
        limit: 2,
        budgetBytes: 4096,
      });
      const notes = page.envelope.result.notes;
      for (const n of notes) midSeenSeqs.push(n.seq);
      if (!page.envelope.result.truncated || notes.length === 0) break;
      assert(page.envelope.result.lastSeq > midCursor, 'mid pagination cursor did not advance');
      midCursor = page.envelope.result.lastSeq;
    }
    assert.equal(midSeenSeqs.length, sMid.noteCount);
    assert.equal(midSeenSeqs[midSeenSeqs.length - 1], sMid.headSeq);
    const midExit = await closeSession(midRestart, activeSessions);
    assert.equal(midExit.code, 0);

    summary.steps.disputeAndMidRestart = {
      disputeSeq,
      readyAfterDispute: dRes.ready,
      disputedCount: dRes.disputed,
      firstDigestStatus: dRes.items[0].status,
      tightReadBytes,
      tightReadTruncated: true,
      midRestartNoteCount: sMid.noteCount,
      midRestartHeadSeq: sMid.headSeq,
      midRestartDigestExactMatch: true,
    };
    summary.stepsPassed += 1;
    log(`[6/13] Dispute flipped ready:false (DISPUTED first); tight read ${tightReadBytes}B <= 512B; restart parity (${sMid.noteCount} notes)`);

    // Re-open writer sessions for doc revision coverage, protected signals, iterations, synthesis, convergence, and resolution.
    const alpha2 = spawnMcp(NEXUS_BIN, nexusHome, ['--mcp', '--research', '--research-agent', 'worker-alpha'], 'worker-alpha-2', activeSessions);
    const beta2 = spawnMcp(NEXUS_BIN, nexusHome, ['--mcp', '--research', '--research-agent', 'worker-beta'], 'worker-beta-2', activeSessions);
    const gamma2 = spawnMcp(NEXUS_BIN, nexusHome, ['--mcp', '--research', '--research-agent', 'worker-gamma'], 'worker-gamma-2', activeSessions);
    const delta2 = spawnMcp(NEXUS_BIN, nexusHome, ['--mcp', '--research', '--research-agent', 'worker-delta'], 'worker-delta-2', activeSessions);
    await Promise.all([alpha2.init(), beta2.init(), gamma2.init(), delta2.init()]);

    // [7/12] Real MCP document revision coverage (metadata-only, CAS, unknown section, rev bump invalidation).
    const optDoc = await alpha2.call('nexus_research_doc_add', {
      name: 'appendix-notes.md',
      text: '# Appendix (Synthetic)\nOptional synthetic note that must not block convergence.',
      required: false,
    });
    assert.equal(optDoc.isError, false);
    assert.match(optDoc.envelope.result.docId, /^doc_[0-9a-f]{16}$/);

    const docV1 = await alpha2.call('nexus_research_doc_add', {
      name: 'settlement-spec.md',
      sourceUrl: DOC_SPEC_URL,
      text: DOC_SPEC_V1_TEXT,
      required: true,
    });
    assert.equal(docV1.isError, false);
    const docId = docV1.envelope.result.docId;
    assert.match(docId, /^doc_[0-9a-f]{16}$/);
    assert.equal(docV1.envelope.result.revision, 1);
    assert.equal(docV1.envelope.result.evidenceVerified, false);
    const v1Sections = docV1.envelope.result.sections;
    assert(v1Sections.length >= 3, `expected >= 3 headings in synthetic doc v1, got ${v1Sections.length}`);

    const ledgerPath = path.join(nexusHome, 'ledger.jsonl');
    const ledgerAfterV1 = fs.readFileSync(ledgerPath, 'utf8');
    assert.equal(ledgerAfterV1.includes(DOC_SPEC_V1_SENTINEL), false, 'raw doc v1 body leaked into ledger.jsonl');

    const badSection = await alpha2.call('nexus_research_doc_mark_read', {
      docId,
      expectedRevision: 1,
      sectionIds: ['sec_deadbeef0000'],
    });
    assert.equal(badSection.isError, true);
    assert.equal(badSection.envelope.error?.code, 'COVERAGE_UNKNOWN_SECTION');

    const partialRead = await alpha2.call('nexus_research_doc_mark_read', {
      docId,
      expectedRevision: 1,
      sectionIds: [v1Sections[0].id],
    });
    assert.equal(partialRead.isError, false);
    assert.equal(partialRead.envelope.result.readStatus, 'partially_read');
    assert.equal(partialRead.envelope.result.evidenceVerified, false);

    const partialConv = await assertAllSurfacesAgree(NEXUS_BIN, nexusHome, alpha2, false);
    assert.equal(partialConv.convergence.hasExtendedEvents, true);
    assert(blockerCodes(partialConv.convergence).includes('COVERAGE_REQUIRED_PARTIAL'));
    assert(blockerCodes(partialConv.convergence).includes('COVERAGE_REQUIRED_UNVERIFIED'));

    const fullSelfRead = await alpha2.call('nexus_research_doc_mark_read', {
      docId,
      expectedRevision: 1,
      sectionIds: v1Sections.slice(1).map((s) => s.id),
    });
    assert.equal(fullSelfRead.isError, false);
    assert.equal(fullSelfRead.envelope.result.readStatus, 'fully_read');
    assert.equal(fullSelfRead.envelope.result.evidenceVerified, false);

    const selfReadConv = await assertAllSurfacesAgree(NEXUS_BIN, nexusHome, alpha2, false);
    assert.equal(blockerCodes(selfReadConv.convergence).includes('COVERAGE_REQUIRED_UNREAD'), false);
    assert.equal(blockerCodes(selfReadConv.convergence).includes('COVERAGE_REQUIRED_PARTIAL'), false);
    assert(blockerCodes(selfReadConv.convergence).includes('COVERAGE_REQUIRED_UNVERIFIED'));

    // Seed SYNTHETIC_TEST_EVIDENCE for rev 1 -> verifies rev 1 coverage.
    seedSyntheticExtract(nexusHome, DOC_SPEC_URL, DOC_SPEC_V1_TEXT, false);
    const v1VerifiedConv = await assertAllSurfacesAgree(NEXUS_BIN, nexusHome, alpha2, false);
    assert.equal(blockerCodes(v1VerifiedConv.convergence).includes('COVERAGE_REQUIRED_UNVERIFIED'), false);

    // Revision bump to rev 2 invalidates prior reads and evidence verification.
    const docV2 = await alpha2.call('nexus_research_doc_add', {
      name: 'settlement-spec.md',
      sourceUrl: DOC_SPEC_URL,
      text: DOC_SPEC_V2_TEXT,
      required: true,
      expectedRevision: 1,
    });
    assert.equal(docV2.isError, false);
    assert.equal(docV2.envelope.result.revision, 2);
    assert.equal(docV2.envelope.result.invalidatedReads, true);
    assert.equal(docV2.envelope.result.evidenceVerified, false);

    const ledgerAfterV2 = fs.readFileSync(ledgerPath, 'utf8');
    assert.equal(ledgerAfterV2.includes(DOC_SPEC_V2_SENTINEL), false, 'raw doc v2 body leaked into ledger.jsonl');

    const staleCas = await alpha2.call('nexus_research_doc_mark_read', {
      docId,
      expectedRevision: 1,
      markAll: true,
    });
    assert.equal(staleCas.isError, true);
    assert.equal(staleCas.envelope.error?.code, 'COVERAGE_REVISION_CONFLICT');

    const v2BlockedConv = await assertAllSurfacesAgree(NEXUS_BIN, nexusHome, alpha2, false);
    assert(blockerCodes(v2BlockedConv.convergence).includes('COVERAGE_REQUIRED_UNREAD'));
    assert(blockerCodes(v2BlockedConv.convergence).includes('COVERAGE_REQUIRED_UNVERIFIED'));

    const tightCov = await alpha2.call('nexus_research_coverage', { budgetBytes: 512 });
    assert.equal(tightCov.isError, false);
    const tightCovBytes = Buffer.byteLength(JSON.stringify(tightCov.envelope.result), 'utf8');
    assert(tightCovBytes <= 512, `bounded coverage exceeded 512 bytes: ${tightCovBytes}`);

    summary.steps.docRevisionCoverage = {
      optionalDocId: optDoc.envelope.result.docId,
      requiredDocId: docId,
      unknownSectionRefusal: badSection.envelope.error.code,
      staleCasRefusal: staleCas.envelope.error.code,
      rawV1Persisted: false,
      rawV2Persisted: false,
      selfReportedReadRemainedUnverified: true,
      rev1VerifiedWithExtract: true,
      rev2InvalidatedReadAndEvidence: true,
      tightCoverageBytes: tightCovBytes,
    };
    summary.stepsPassed += 1;
    log(`[7/13] Doc revision coverage verified (no raw body, unknown section/stale CAS refused, rev 2 invalidated, tight ${tightCovBytes}B)`);

    // [8/12] Protected signal expiry refusal + non-protected expiry + closing signal never clears dispute.
    const sigCrit = await alpha2.call('nexus_research_signal_create', {
      kind: 'KNOWLEDGE_GAP',
      severity: 'CRITICAL',
      scope: 'https://alpha.example/report',
      factRefs: [factSeq],
      text: 'SYNTHETIC critical knowledge gap requiring bound evidence resolution.',
    });
    const sigMissEv = await alpha2.call('nexus_research_signal_create', {
      kind: 'MISSING_EVIDENCE',
      severity: 'LOW',
      scope: 'https://alpha.example/report',
      question: RESEARCH_QUESTION,
      text: 'SYNTHETIC missing evidence protected regardless of severity.',
    });
    const sigContra = await alpha2.call('nexus_research_signal_create', {
      kind: 'CONTRADICTION',
      severity: 'HIGH',
      scope: 'https://alpha.example/report',
      text: 'SYNTHETIC high contradiction referencing disputed fact.',
      factRefs: [factSeq],
    });
    const sigStale = await alpha2.call('nexus_research_signal_create', {
      kind: 'STALE_FINDING',
      severity: 'LOW',
      scope: 'https://alpha.example/report',
      text: 'SYNTHETIC non-protected stale finding eligible for reasoned expiry.',
    });
    for (const s of [sigCrit, sigMissEv, sigContra, sigStale]) {
      assert.equal(s.isError, false, `signal create failed: ${JSON.stringify(s.envelope)}`);
    }
    const critSeq = sigCrit.envelope.result.signal.seq;
    const missEvSeq = sigMissEv.envelope.result.signal.seq;
    const contraSeq = sigContra.envelope.result.signal.seq;
    const staleSeq = sigStale.envelope.result.signal.seq;

    // Acknowledge protected MISSING_EVIDENCE: must still block and refuse EXPIRED.
    const ackMiss = await beta2.call('nexus_research_signal_update', {
      signalSeq: missEvSeq,
      status: 'ACKNOWLEDGED',
      text: 'Triaged synthetic missing evidence.',
    });
    assert.equal(ackMiss.isError, false);

    // Reading/listing/digesting never silently expires any signal.
    const listedBefore = await beta2.call('nexus_research_signal_list', { budgetBytes: 8192 });
    assert.equal(listedBefore.envelope.result.expired, 0);
    assert.equal(listedBefore.envelope.result.open, 3);
    assert.equal(listedBefore.envelope.result.acknowledged, 1);

    const sigEvidence = seedSyntheticExtract(
      nexusHome,
      SYNTHETIC_SIGNAL_EVIDENCE.url,
      SYNTHETIC_SIGNAL_EVIDENCE.text,
      false,
    );

    // All three protected signals MUST refuse EXPIRED (even with bound evidence on CRITICAL).
    const protectedRefs = {};
    for (const [label, seq, withEv] of [
      ['KNOWLEDGE_GAP/CRITICAL', critSeq, true],
      ['MISSING_EVIDENCE/LOW', missEvSeq, false],
      ['CONTRADICTION/HIGH', contraSeq, false],
    ]) {
      const args = {
        signalSeq: seq,
        status: 'EXPIRED',
        text: `Synthetic expiry refusal probe for ${label}.`,
      };
      if (withEv) {
        args.citationUrl = sigEvidence.url;
        args.extractHash = sigEvidence.hash;
      }
      const expTry = await beta2.call('nexus_research_signal_update', args);
      assert.equal(expTry.isError, true, `${label} must refuse EXPIRED`);
      assert.equal(expTry.envelope.error?.code, 'SIGNAL_TRANSITION_INVALID');
      protectedRefs[label] = expTry.envelope.error.code;
    }

    // Non-protected LOW STALE_FINDING can be explicitly expired with rationale.
    const expireStale = await beta2.call('nexus_research_signal_update', {
      signalSeq: staleSeq,
      status: 'EXPIRED',
      text: 'Superseded by synthetic rev 2 research cycle.',
    });
    assert.equal(expireStale.isError, false);
    assert.equal(expireStale.envelope.result.signal.status, 'EXPIRED');

    // Resolving CONTRADICTION referencing disputed FACT never clears the dispute.
    const resolveContra = await beta2.call('nexus_research_signal_update', {
      signalSeq: contraSeq,
      status: 'RESOLVED',
      text: 'Synthetic contradiction triaged with bound evidence.',
      factRefs: [factSeq],
      citationUrl: seeded.alpha.url,
      extractHash: seeded.alpha.hash,
    });
    assert.equal(resolveContra.isError, false);
    const afterContra = await assertAllSurfacesAgree(NEXUS_BIN, nexusHome, beta2, false);
    assert.equal(afterContra.digest.disputed, 1);

    summary.steps.protectedSignals = {
      protectedExpiryRefusals: protectedRefs,
      acknowledgedProtectedStillBlocked: true,
      noSilentExpiryOnRead: true,
      nonProtectedStaleExpiredWithReason: true,
      closingContradictionLeftDisputeActive: true,
    };
    summary.stepsPassed += 1;
    log('[8/13] Protected signals refused EXPIRED (SIGNAL_TRANSITION_INVALID); STALE_FINDING expired with reason; dispute stayed active');

    // [9/12] Iterative research control: open, assign, duplicate rejection, carry-forward, and blocked synthesis.
    const iterOpen1 = await alpha2.call('nexus_research_iteration_step', {
      action: 'open',
      expectedIteration: 0,
      maxIterations: 4,
      budgetUnits: 200,
      maxNoProgress: 2,
      questions: [ITERATION_QUESTION],
    });
    assert.equal(iterOpen1.isError, false, `iter open1 failed: ${JSON.stringify(iterOpen1.envelope)}`);
    assert.equal(iterOpen1.envelope.result.iterationId, 'iter-0001');
    assert.equal(iterOpen1.envelope.result.runState, 'OPEN');

    const iterAssign1 = await alpha2.call('nexus_research_iteration_assign', {
      scope: 'https://Source-A.Example:443/doc/?b=2&a=1',
      question: 'Check R-101  erratum',
      budgetReserve: 20,
    });
    assert.equal(iterAssign1.isError, false, `iter assign failed: ${JSON.stringify(iterAssign1.envelope)}`);
    assert.equal(iterAssign1.envelope.result.agent, 'worker-alpha');
    assert.equal(iterAssign1.envelope.result.iterationId, 'iter-0001');

    const iterDupSame = await alpha2.call('nexus_research_iteration_assign', {
      scope: 'https://source-a.example/doc?a=1&b=2',
      question: 'check r-101 erratum',
    });
    assert.equal(iterDupSame.isError, true);
    assert.equal(iterDupSame.envelope.error?.code, 'ITERATION_DUPLICATE_ASSIGNMENT');

    const iterDupOther = await beta2.call('nexus_research_iteration_assign', {
      scope: 'https://source-a.example/doc?a=1&b=2',
      question: 'check r-101 erratum',
    });
    assert.equal(iterDupOther.isError, true);
    assert.equal(iterDupOther.envelope.error?.code, 'ITERATION_DUPLICATE_ASSIGNMENT');

    const iterStatusOpen = await beta2.call('nexus_research_iteration_status', { budgetBytes: 8192 });
    assert.equal(iterStatusOpen.isError, false);
    assert.equal(iterStatusOpen.envelope.result.interrupted, true);
    assert.equal(iterStatusOpen.envelope.result.recoveryAction, 'COMPLETE_OR_CANCEL');
    assert.deepEqual(iterStatusOpen.envelope.result.carriedForward.unresolvedQuestions, [ITERATION_QUESTION]);
    assert(iterStatusOpen.envelope.result.carriedForward.signalSeqs.includes(critSeq));
    assert(iterStatusOpen.envelope.result.carriedForward.criticalSignalSeqs.includes(critSeq));

    const iterDone1 = await alpha2.call('nexus_research_iteration_step', {
      action: 'complete',
      expectedIteration: 1,
      iterationId: 'iter-0001',
      budgetSpend: 10,
    });
    assert.equal(iterDone1.isError, false, `iter complete1 failed: ${JSON.stringify(iterDone1.envelope)}`);
    assert.equal(iterDone1.envelope.result.runState, 'BETWEEN_ITERATIONS');
    assert.equal(iterDone1.envelope.result.stopReason, null);
    assert.deepEqual(iterDone1.envelope.result.carriedForward.unresolvedQuestions, [ITERATION_QUESTION]);
    assert.equal(iterDone1.envelope.result.budgetUsed, 10);
    assert.equal(iterDone1.envelope.result.budgetRemaining, 190);
    const snap1Hash = iterDone1.envelope.result.postSnapshot.snapshotHash;
    assert.equal(typeof snap1Hash, 'string');

    const iterOpen2 = await beta2.call('nexus_research_iteration_step', {
      action: 'open',
      expectedIteration: 1,
    });
    assert.equal(iterOpen2.isError, false, `iter open2 failed: ${JSON.stringify(iterOpen2.envelope)}`);
    assert.equal(iterOpen2.envelope.result.iterationId, 'iter-0002');
    assert.equal(iterOpen2.envelope.result.priorSnapshot.snapshotHash, snap1Hash);
    assert.deepEqual(iterOpen2.envelope.result.carriedForward.unresolvedQuestions, [ITERATION_QUESTION]);
    assert(iterOpen2.envelope.result.carriedForward.signalSeqs.includes(critSeq));
    assert(iterOpen2.envelope.result.carriedForward.criticalSignalSeqs.includes(critSeq));

    // Synthesis while blocked: disputed fact excluded from verifiedFindings, real citations only.
    const synthBlocked = await beta2.call('nexus_research_synthesis', { budgetBytes: 16384 });
    assert.equal(synthBlocked.isError, false, `synthesis blocked failed: ${JSON.stringify(synthBlocked.envelope)}`);
    const sb = synthBlocked.envelope.result;
    assert.equal(sb.readiness.ready, false);
    assert.equal(sb.readiness.converged, false);
    assert.equal(sb.readiness.status, 'NOT_READY');
    assert.equal(sb.verifiedFindings.length, 0, 'disputed fact must never appear in verifiedFindings');
    assert.equal(sb.disputes.length, 1);
    const sbBlockerCodes = sb.remainingBlockers.map((b) => b.code);
    assert(sbBlockerCodes.includes('DISPUTED_FACTS'), `missing DISPUTED_FACTS in ${JSON.stringify(sbBlockerCodes)}`);
    assert(
      sbBlockerCodes.includes('UNRESOLVED_ITERATION_QUESTIONS'),
      `missing UNRESOLVED_ITERATION_QUESTIONS in ${JSON.stringify(sbBlockerCodes)}`,
    );
    for (const c of sb.citations) {
      assert(EXPECTED_SEEDED_URLS.has(c.url), `unexpected citation URL in blocked synthesis: ${c.url}`);
      assert.equal(c.verified, true);
    }

    summary.steps.iterationControlAndCarryForward = {
      iter1Id: 'iter-0001',
      iter2Id: 'iter-0002',
      assignedAgent: iterAssign1.envelope.result.agent,
      duplicateSameAgentCode: iterDupSame.envelope.error.code,
      duplicateOtherAgentCode: iterDupOther.envelope.error.code,
      interruptedDetected: true,
      priorSnapshotMatched: true,
      questionCarriedForward: true,
      criticalSignalCarriedForward: true,
      blockedSynthesisStatus: sb.readiness.status,
      blockedSynthesisVerifiedFindings: sb.verifiedFindings.length,
    };
    summary.stepsPassed += 1;
    log('[9/13] Iterations: assigned, duplicate refused (same/other agent), carried forward into iter-0002; blocked synthesis excluded disputed fact');

    // [10/12] Combined convergence & synthesis gate: blocked -> ready with evidence & question closure.
    const multiBlocked = await assertAllSurfacesAgree(NEXUS_BIN, nexusHome, delta2, false);
    const mbCodes = blockerCodes(multiBlocked.convergence);
    for (const expected of [
      'DISPUTED_FACTS',
      'CRITICAL_SIGNAL',
      'MISSING_REQUIRED_EVIDENCE',
      'COVERAGE_REQUIRED_UNREAD',
      'COVERAGE_REQUIRED_UNVERIFIED',
      'UNRESOLVED_ITERATION_QUESTIONS',
    ]) {
      assert(mbCodes.includes(expected), `missing expected blocker ${expected}: ${JSON.stringify(multiBlocked.convergence)}`);
    }
    assert.equal(multiBlocked.convergence.blockers[0].severity, 'CRITICAL');

    const tightConv = await delta2.call('nexus_research_convergence', { limit: 20, budgetBytes: 512 });
    assert.equal(tightConv.isError, false);
    const tightConvBytes = Buffer.byteLength(JSON.stringify(tightConv.envelope.result), 'utf8');
    assert(tightConvBytes <= 512, `bounded convergence exceeded 512 bytes: ${tightConvBytes}`);
    assert.equal(tightConv.envelope.result.converged, false);
    assert.equal(
      tightConv.envelope.result.returned + tightConv.envelope.result.omitted,
      tightConv.envelope.result.blockerCount,
    );

    const resolveSignal = (signalSeq) => delta2.call('nexus_research_signal_update', {
      signalSeq,
      status: 'RESOLVED',
      factRefs: [factSeq],
      text: 'Synthetic settlement window confirmed in independent report.',
      citationUrl: seeded.beta.url,
      extractHash: seeded.beta.hash,
    });
    const disputedCritical = await resolveSignal(critSeq);
    assert.equal(disputedCritical.isError, true);
    assert.equal(disputedCritical.envelope.error.code, 'SIGNAL_TRANSITION_INVALID');
    await assertAllSurfacesAgree(NEXUS_BIN, nexusHome, delta2, false);
    const missing = await resolveSignal(missEvSeq);
    assert.equal(missing.isError, false);
    assert.equal(missing.envelope.result.signal.resolution.matchedNoteSeq, corrobSeq);
    await assertAllSurfacesAgree(NEXUS_BIN, nexusHome, delta2, false);

    // Verify doc rev 2 while the critical signal, dispute and question remain open.
    seedSyntheticExtract(nexusHome, DOC_SPEC_URL, DOC_SPEC_V2_TEXT, false);
    const readV2 = await alpha2.call('nexus_research_doc_mark_read', {
      docId,
      expectedRevision: 2,
      markAll: true,
    });
    assert.equal(readV2.isError, false);
    assert.equal(readV2.envelope.result.readStatus, 'fully_read');
    assert.equal(readV2.envelope.result.evidenceVerified, true);
    const disputeAndQuestion = await assertAllSurfacesAgree(NEXUS_BIN, nexusHome, delta2, false);
    assert.deepEqual(
      blockerCodes(disputeAndQuestion.convergence),
      ['DISPUTED_FACTS', 'CRITICAL_SIGNAL', 'UNRESOLVED_TASK', 'UNRESOLVED_ITERATION_QUESTIONS'],
    );

    // Author & disputer cannot resolve the dispute (RESEARCH_NOT_INDEPENDENT).
    const resEvidence = seedSyntheticExtract(
      nexusHome,
      SYNTHETIC_DISPUTE_RESOLUTION.url,
      SYNTHETIC_DISPUTE_RESOLUTION.text,
      false,
    );
    const authorResTry = await alpha2.call('nexus_research_resolve_dispute', {
      targetSeq: factSeq,
      disputeSeq,
      corroborationSeq: corrobSeq,
      text: 'Fact author self-resolution attempt.',
      citationUrl: resEvidence.url,
      extractHash: resEvidence.hash,
    });
    assert.equal(authorResTry.isError, true);
    assert.equal(authorResTry.envelope.error?.code, 'RESEARCH_NOT_INDEPENDENT');

    const disputerResTry = await gamma2.call('nexus_research_resolve_dispute', {
      targetSeq: factSeq,
      disputeSeq,
      corroborationSeq: corrobSeq,
      text: 'Disputer self-resolution attempt.',
      citationUrl: resEvidence.url,
      extractHash: resEvidence.hash,
    });
    assert.equal(disputerResTry.isError, true);
    assert.equal(disputerResTry.envelope.error?.code, 'RESEARCH_NOT_INDEPENDENT');

    // The dispute must close before critical resolution.
    const resolveDispute = await delta2.call('nexus_research_resolve_dispute', {
      targetSeq: factSeq,
      disputeSeq,
      corroborationSeq: corrobSeq,
      text: 'Independent delta audit resolves synthetic erratum with bound evidence.',
      citationUrl: resEvidence.url,
      extractHash: resEvidence.hash,
    });
    assert.equal(resolveDispute.isError, false);

    const afterDispute = await assertAllSurfacesAgree(NEXUS_BIN, nexusHome, delta2, false);
    assert.equal(afterDispute.digest.disputed, 0);
    assert(blockerCodes(afterDispute.convergence).includes('CRITICAL_SIGNAL'));
    const critical = await resolveSignal(critSeq);
    assert.equal(critical.isError, false);
    const relation = critical.envelope.result.signal.resolution;
    assert.deepEqual(relation.confirmationRefs, [corrobSeq]);
    assert.equal(relation.structuralLinkageVerified, true);
    assert.equal(relation.semanticTruthEstablished, false);

    const onlyQuestion = await assertAllSurfacesAgree(NEXUS_BIN, nexusHome, delta2, false);
    assert.deepEqual(blockerCodes(onlyQuestion.convergence), ['UNRESOLVED_ITERATION_QUESTIONS']);

    const synthOnlyQuestion = await delta2.call('nexus_research_synthesis', { budgetBytes: 16384 });
    assert.equal(synthOnlyQuestion.isError, false);
    assert.equal(synthOnlyQuestion.envelope.result.readiness.ready, false);
    assert.deepEqual(
      synthOnlyQuestion.envelope.result.remainingBlockers.map((b) => b.code),
      ['UNRESOLVED_ITERATION_QUESTIONS'],
    );
    assert.equal(synthOnlyQuestion.envelope.result.verifiedFindings.length, 1);

    // Close the carried-forward iteration question with rationale -> CONVERGED & READY!
    const iterDone2 = await delta2.call('nexus_research_iteration_step', {
      action: 'complete',
      expectedIteration: 2,
      iterationId: 'iter-0002',
      budgetSpend: 15,
      resolvedQuestions: [ITERATION_QUESTION],
      rationale: 'Independent delta audit resolved the R-101 erratum with bound evidence.',
    });
    assert.equal(iterDone2.isError, false, `iter complete2 failed: ${JSON.stringify(iterDone2.envelope)}`);
    assert.equal(iterDone2.envelope.result.converged, true);
    assert.equal(iterDone2.envelope.result.stopReason, 'CONVERGED');
    assert.equal(iterDone2.envelope.result.runState, 'STOPPED');
    assert.equal(iterDone2.envelope.result.budgetUsed, 25);
    assert.equal(iterDone2.envelope.result.budgetRemaining, 175);
    assert.deepEqual(iterDone2.envelope.result.carriedForward.unresolvedQuestions, []);

    const stoppedOpenTry = await alpha2.call('nexus_research_iteration_step', {
      action: 'open',
      expectedIteration: 2,
    });
    assert.equal(stoppedOpenTry.isError, true);
    assert.equal(stoppedOpenTry.envelope.error?.code, 'ITERATION_STOPPED');

    const converged = await assertAllSurfacesAgree(NEXUS_BIN, nexusHome, delta2, true);
    assert.equal(converged.convergence.blockerCount, 0);
    assert.equal(converged.convergence.hasExtendedEvents, true);
    assert.equal(converged.digest.disputed, 0);
    assert.equal(converged.digest.resolvedDisputes, 1);

    const synthReady = await delta2.call('nexus_research_synthesis', { budgetBytes: 16384 });
    assert.equal(synthReady.isError, false, `synthesis ready failed: ${JSON.stringify(synthReady.envelope)}`);
    const sr = synthReady.envelope.result;
    assert.equal(sr.readiness.ready, true);
    assert.equal(sr.readiness.converged, true);
    assert.equal(sr.readiness.status, 'READY');
    assert.equal(sr.remainingBlockers.length, 0);
    assert.equal(sr.missingInfo.length, 0);
    assert.equal(sr.disputes.length, 0);
    assert.equal(sr.verifiedFindings.length, 1);
    assert.equal(sr.verifiedFindings[0].seq, factSeq);
    assert(sr.verifiedFindings[0].citationIds.length >= 1);
    assert(sr.citations.length >= 2);
    for (const c of sr.citations) {
      assert(EXPECTED_SEEDED_URLS.has(c.url), `unexpected citation URL in ready synthesis: ${c.url}`);
      assert.equal(c.verified, true);
    }
    assert.equal(typeof sr.markdown, 'string');
    assert(sr.markdown.includes('# Research Synthesis'));
    assert(sr.markdown.includes('## Verified Findings'));

    const preFinalStatus = converged.status;
    summary.steps.convergenceAndSynthesisReady = {
      simultaneousBlockers: mbCodes,
      firstBlockerSeverity: multiBlocked.convergence.blockers[0].severity,
      tightConvergenceBytes: tightConvBytes,
      authorResolveRefusal: authorResTry.envelope.error.code,
      disputerResolveRefusal: disputerResTry.envelope.error.code,
      questionClosedStopReason: iterDone2.envelope.result.stopReason,
      stoppedReopenRefusal: stoppedOpenTry.envelope.error.code,
      allFourSurfacesConverged: true,
      finalBlockerCount: 0,
      resolvedDisputes: converged.digest.resolvedDisputes,
      readySynthesisStatus: sr.readiness.status,
      readySynthesisVerifiedFindings: sr.verifiedFindings.length,
      readySynthesisVerifiedCitations: sr.citations.length,
      budgetUsed: iterDone2.envelope.result.budgetUsed,
      budgetRemaining: iterDone2.envelope.result.budgetRemaining,
    };
    summary.stepsPassed += 1;
    log(`[10/13] Convergence & synthesis blocked->ready across all 4 surfaces (tight ${tightConvBytes}B <= 512B, 0 blockers, ${sr.citations.length} verified citations, STOPPED/CONVERGED)`);

    // [11/12] Final restart persistence: converged state, iterations, synthesis, doc rev 2, signals, dispute audit, cursor paging.
    await Promise.all([
      closeSession(alpha2, activeSessions),
      closeSession(beta2, activeSessions),
      closeSession(gamma2, activeSessions),
      closeSession(delta2, activeSessions),
    ]);

    const finalRo = spawnMcp(
      NEXUS_BIN,
      nexusHome,
      ['--mcp', '--research'],
      'final-restart-readonly',
      activeSessions,
    );
    await finalRo.init();
    const finalSurfaces = await assertAllSurfacesAgree(NEXUS_BIN, nexusHome, finalRo, true);
    assert.equal(finalSurfaces.convergence.hasExtendedEvents, true);
    assert.equal(finalSurfaces.convergence.blockerCount, 0);
    assert.equal(finalSurfaces.status.noteCount, preFinalStatus.noteCount);
    assert.equal(finalSurfaces.status.headSeq, preFinalStatus.headSeq);
    assert.equal(finalSurfaces.digest.disputed, 0);
    assert.equal(finalSurfaces.digest.resolvedDisputes, 1);

    const finalCov = await finalRo.call('nexus_research_coverage', { docId, budgetBytes: 8192 });
    assert.equal(finalCov.isError, false);
    assert.equal(finalCov.envelope.result.documents.length, 1);
    assert.equal(finalCov.envelope.result.documents[0].revision, 2);
    assert.equal(finalCov.envelope.result.documents[0].readStatus, 'fully_read');
    assert.equal(finalCov.envelope.result.documents[0].evidenceVerified, true);

    const finalSignals = await finalRo.call('nexus_research_signal_list', { budgetBytes: 8192 });
    assert.equal(finalSignals.isError, false);
    assert.equal(finalSignals.envelope.result.open, 0);
    assert.equal(finalSignals.envelope.result.acknowledged, 0);
    assert.equal(finalSignals.envelope.result.resolved, 3);
    assert.equal(finalSignals.envelope.result.expired, 1);

    const finalAudit = await finalRo.call('nexus_research_dispute_audit', {
      targetSeq: factSeq,
      budgetBytes: 8192,
    });
    assert.equal(finalAudit.isError, false);
    assert.equal(finalAudit.envelope.result.totalDisputes, 1);
    assert.equal(finalAudit.envelope.result.activeDisputes, 0);
    assert.equal(finalAudit.envelope.result.resolvedDisputes, 1);

    const finalIter = await finalRo.call('nexus_research_iteration_status', { budgetBytes: 8192 });
    assert.equal(finalIter.isError, false);
    assert.equal(finalIter.envelope.result.runState, 'STOPPED');
    assert.equal(finalIter.envelope.result.stopReason, 'CONVERGED');
    assert.equal(finalIter.envelope.result.interrupted, false);
    assert.deepEqual(finalIter.envelope.result.carriedForward.unresolvedQuestions, []);

    const finalSynth = await finalRo.call('nexus_research_synthesis', { budgetBytes: 16384 });
    assert.equal(finalSynth.isError, false);
    assert.equal(finalSynth.envelope.result.readiness.ready, true);
    assert.equal(finalSynth.envelope.result.readiness.status, 'READY');
    assert.equal(finalSynth.envelope.result.verifiedFindings.length, 1);

    const seenSeqs = [];
    let cursor = 0;
    for (let guard = 0; guard < 50; guard += 1) {
      const page = await finalRo.call('nexus_research_read', {
        since: cursor,
        limit: 4,
        budgetBytes: 4096,
      });
      const notes = page.envelope.result.notes;
      for (const n of notes) seenSeqs.push(n.seq);
      if (!page.envelope.result.truncated || notes.length === 0) break;
      assert(page.envelope.result.lastSeq > cursor, 'final pagination cursor did not advance');
      cursor = page.envelope.result.lastSeq;
    }
    assert.equal(seenSeqs.length, finalSurfaces.status.noteCount);
    assert.equal(seenSeqs[seenSeqs.length - 1], finalSurfaces.status.headSeq);

    const finalExit = await closeSession(finalRo, activeSessions);
    assert.equal(finalExit.code, 0, `final restarted session exited with ${JSON.stringify(finalExit)}`);

    summary.steps.finalRestartPersistence = {
      noteCount: finalSurfaces.status.noteCount,
      headSeq: finalSurfaces.status.headSeq,
      pagedSeqsCount: seenSeqs.length,
      converged: true,
      ready: true,
      iterationRunState: finalIter.envelope.result.runState,
      iterationStopReason: finalIter.envelope.result.stopReason,
      synthesisStatus: finalSynth.envelope.result.readiness.status,
      docRevision: 2,
      docEvidenceVerified: true,
      signalsResolved: 3,
      signalsExpired: 1,
      disputeAuditResolved: 1,
    };
    summary.stepsPassed += 1;
    log(`[11/13] Final restart verified (${finalSurfaces.status.noteCount} notes, headSeq=${finalSurfaces.status.headSeq}, STOPPED/CONVERGED, synthesis=READY, doc rev=2 verified)`);

    // [12/13] Read-only `nexus ledger visualize` CLI across all 4 formats after readiness.
    const vizFormats = ['json', 'markdown', 'mermaid', 'html'];
    const vizBefore = dirSnapshot(nexusHome);
    const vizSizes = {};
    for (const fmt of vizFormats) {
      const runs = [];
      for (let r = 0; r < 3; r += 1) {
        runs.push(runVisualizeCli(NEXUS_BIN, nexusHome, fmt));
      }
      assert.equal(Buffer.compare(runs[0], runs[1]), 0, `visualize ${fmt} run 1 != run 2`);
      assert.equal(Buffer.compare(runs[1], runs[2]), 0, `visualize ${fmt} run 2 != run 3`);
      assert(runs[0].length > 0, `visualize ${fmt} output empty`);
      assert(runs[0].length <= 32 * 1024, `visualize ${fmt} exceeded default 32 KiB budget: ${runs[0].length}`);
      const text = runs[0].toString('utf8');
      assert.equal(text.includes(DOC_SPEC_V1_SENTINEL), false, `visualize ${fmt} leaked raw doc v1 body`);
      assert.equal(text.includes(DOC_SPEC_V2_SENTINEL), false, `visualize ${fmt} leaked raw doc v2 body`);
      vizSizes[fmt] = runs[0].length;

      if (fmt === 'json') {
        const v = JSON.parse(text);
        assert.equal(v.schemaVersion, 1);
        assert.equal(v.readiness.ready, true);
        assert.equal(v.readiness.converged, true);
        assert.equal(v.readiness.blockerCount, 0);
        assert.equal(v.facts.length, 1);
        assert(v.corroborations.length >= 1);
        assert.equal(v.disputes.length, 0);
        assert.equal(v.resolvedDisputes.length, 1);
        assert.equal(v.coverage.documents.length, 2);
        assert.equal(v.iterations.runState, 'STOPPED');
        assert.equal(v.iterations.stopReason, 'CONVERGED');
        assert.equal(typeof v.omissions, 'object');
        assert.equal(v.truncated, false);
      } else if (fmt === 'markdown') {
        for (const heading of ['Readiness', 'Ownership', 'Disputes', 'Document Coverage', 'Iterations', 'Omissions']) {
          assert(text.includes(heading), `visualize markdown missing ${heading}`);
        }
        assert.equal(text.toLowerCase().includes('<script'), false, 'visualize markdown contained <script');
      } else if (fmt === 'mermaid') {
        assert(text.startsWith('flowchart TD\n'), 'visualize mermaid must start with flowchart TD');
        assert(text.includes('Omissions'), 'visualize mermaid missing Omissions');
        for (const banned of ['click ', 'href', '%%{init', '<script']) {
          assert.equal(text.toLowerCase().includes(banned), false, `visualize mermaid contained ${banned}`);
        }
        for (const line of text.split('\n')) {
          const trimmed = line.trim();
          const bracketIdx = trimmed.indexOf('[');
          if (bracketIdx > 0 && !trimmed.startsWith('%%')) {
            const left = trimmed.slice(0, bracketIdx);
            assert.match(left, /^[a-z0-9_]+$/, `unsafe mermaid node id in line: ${line}`);
          }
        }
      } else if (fmt === 'html') {
        const lower = text.toLowerCase();
        assert(lower.startsWith('<!doctype html>'), 'visualize html missing doctype');
        assert(lower.includes('content-security-policy'), 'visualize html missing CSP');
        for (const section of ['Readiness', 'Ownership', 'Disputes', 'Document Coverage', 'Iterations', 'Omissions']) {
          assert(text.includes(section), `visualize html missing ${section}`);
        }
        for (const banned of ['<script', '</script', '<link ', '<a ', '<img ', '<iframe', '<object', '<embed', 'javascript:', '@import', 'url(']) {
          assert.equal(lower.includes(banned), false, `visualize html contained ${banned}`);
        }
        let rest = lower;
        while (true) {
          const start = rest.indexOf('<');
          if (start === -1) break;
          const after = rest.slice(start + 1);
          const end = after.indexOf('>');
          assert(end !== -1, 'unclosed HTML tag in visualize html');
          const tag = after.slice(0, end);
          for (const attr of ['href=', 'src=', 'onerror=', 'onload=', 'onclick=']) {
            assert.equal(tag.includes(attr), false, `active attribute ${attr} in tag: <${tag}>`);
          }
          rest = after.slice(end + 1);
        }
      }
    }
    const vizAfter = dirSnapshot(nexusHome);
    assert.deepEqual(vizAfter, vizBefore, 'nexus ledger visualize mutated NEXUS_HOME');

    summary.steps.visualizeExports = {
      formats: vizFormats,
      runsPerFormat: 3,
      allDeterministic: true,
      readOnlyDiskUnchanged: true,
      budgetBytes: 32768,
      bytesByFormat: vizSizes,
      rawDocBodiesAbsent: true,
    };
    summary.stepsPassed += 1;
    log(`[12/13] Read-only visualize CLI verified 4/4 formats x3 (deterministic, disk unchanged: json=${vizSizes.json}B md=${vizSizes.markdown}B mmd=${vizSizes.mermaid}B html=${vizSizes.html}B)`);

    // [13/13] Project-scoped memory: restart persistence, isolation, and hard forget (temp home only).
    const memRootA = path.join(nexusHome, 'mem-proj-a');
    const memRootB = path.join(nexusHome, 'mem-proj-b');

    const initA = runMemoryCli(NEXUS_BIN, nexusHome, ['init', '--root', memRootA, '--project', 'proj-a']);
    assert.equal(initA.ok, true, `memory init proj-a failed: ${JSON.stringify(initA)}`);
    const initB = runMemoryCli(NEXUS_BIN, nexusHome, ['init', '--root', memRootB, '--project', 'proj-b']);
    assert.equal(initB.ok, true, `memory init proj-b failed: ${JSON.stringify(initB)}`);

    const memAdd = runMemoryCli(NEXUS_BIN, nexusHome, [
      'add',
      '--root', memRootA,
      '--project', 'proj-a',
      '--scope', 'demo/r101',
      '--kind', 'decision',
      '--content', `Synthetic decision ${MEMORY_FORGET_SENTINEL}`,
      '--reason', 'Demo restart isolation forget check',
      '--source-kind', 'operator',
      '--source-ref', 'demo:r101',
      '--session', 'demo-sess-1',
    ]);
    assert.equal(memAdd.ok, true, `memory add failed: ${JSON.stringify(memAdd)}`);
    const memId = memAdd.body.entry.id;
    assert.equal(memAdd.body.entry.verification, 'unverified_memory');

    // Fresh CLI process reads back persisted memory.
    const memListA = runMemoryCli(NEXUS_BIN, nexusHome, [
      'list',
      '--root', memRootA,
      '--project', 'proj-a',
      '--scope', 'demo/r101',
    ]);
    assert.equal(memListA.ok, true, `memory list proj-a failed: ${JSON.stringify(memListA)}`);
    assert.equal(memListA.body.items.length, 1);
    assert.equal(memListA.body.items[0].id, memId);
    assert.equal(memListA.body.verification, 'unverified_memory');

    // Isolation: wrong project against root A refused; root B never sees root A.
    const memMismatch = runMemoryCli(NEXUS_BIN, nexusHome, [
      'list',
      '--root', memRootA,
      '--project', 'proj-b',
    ]);
    assert.equal(memMismatch.ok, false);
    assert.equal(memMismatch.body?.error?.code, 'MEMORY_PROJECT_MISMATCH');

    const memListB = runMemoryCli(NEXUS_BIN, nexusHome, [
      'list',
      '--root', memRootB,
      '--project', 'proj-b',
    ]);
    assert.equal(memListB.ok, true, `memory list proj-b failed: ${JSON.stringify(memListB)}`);
    assert.equal(memListB.body.items.length, 0);

    // Hard forget in proj-a scrubs content and survives restart.
    const memForget = runMemoryCli(NEXUS_BIN, nexusHome, [
      'forget',
      '--root', memRootA,
      '--project', 'proj-a',
      '--id', memId,
      '--expected-revision', '1',
    ]);
    assert.equal(memForget.ok, true, `memory forget failed: ${JSON.stringify(memForget)}`);
    assert.equal(memForget.body.state, 'forgotten');

    const memGetAfter = runMemoryCli(NEXUS_BIN, nexusHome, [
      'get',
      '--root', memRootA,
      '--project', 'proj-a',
      '--id', memId,
      '--include-stale',
    ]);
    assert.equal(memGetAfter.ok, false);
    assert.equal(memGetAfter.body?.error?.code, 'MEMORY_NOT_FOUND');

    const memSearchAfter = runMemoryCli(NEXUS_BIN, nexusHome, [
      'search',
      '--root', memRootA,
      '--project', 'proj-a',
      '--query', MEMORY_FORGET_SENTINEL,
      '--include-stale',
    ]);
    assert.equal(memSearchAfter.ok, true, `memory search after forget failed: ${JSON.stringify(memSearchAfter)}`);
    assert.equal(memSearchAfter.body.items.length, 0);

    const memHistAfter = runMemoryCli(NEXUS_BIN, nexusHome, [
      'history',
      '--root', memRootA,
      '--project', 'proj-a',
      '--id', memId,
    ]);
    assert.equal(memHistAfter.ok, true, `memory history after forget failed: ${JSON.stringify(memHistAfter)}`);
    assert.equal(JSON.stringify(memHistAfter.body).includes(MEMORY_FORGET_SENTINEL), false);

    summary.steps.memoryRestartIsolationForget = {
      tempHomeOnly: true,
      verification: memListA.body.verification,
      persistedAcrossRestart: true,
      projectMismatchCode: memMismatch.body.error.code,
      otherProjectItems: memListB.body.items.length,
      forgetState: memForget.body.state,
      getAfterForgetCode: memGetAfter.body.error.code,
      searchAfterForgetItems: memSearchAfter.body.items.length,
      sentinelLeakedInHistory: false,
    };
    summary.stepsPassed += 1;
    summary.elapsedMs = Date.now() - startMs;
    summary.ok = true;

    log('[13/13] Memory verified in temp home: restart persistence, project isolation (MEMORY_PROJECT_MISMATCH), hard forget scrubbed');
    if (JSON_ONLY) {
      process.stdout.write(`${JSON.stringify(summary, null, 2)}\n`);
    } else {
      log(`PASS steps=${summary.stepsPassed}/${summary.stepsTotal} elapsedMs=${summary.elapsedMs} notes=${finalSurfaces.status.noteCount} headSeq=${finalSurfaces.status.headSeq} syntheticFixtures=true`);
    }
  } finally {
    for (const session of [...activeSessions]) {
      await closeSession(session, activeSessions).catch(() => {});
    }
    await fixtureServer.close().catch(() => {});
    fs.rmSync(nexusHome, { recursive: true, force: true });
  }
}

runDemo().catch((err) => {
  process.stderr.write(`FAIL: ${err?.stack || err}\n`);
  process.exit(1);
});
