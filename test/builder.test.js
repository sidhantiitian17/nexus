// `nexus build` with real React, without a browser: the served modules are
// linked and run in Node over a jsdom page. builder-page.e2e.test.js does the
// same loop through the page in Chrome.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { existsSync, readFileSync, symlinkSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { createInterface } from 'node:readline';
import test from 'node:test';
import vm from 'node:vm';
import { JSDOM } from 'jsdom';
import { nexus, open, shop } from './builder-shop.js';

async function person(link) {
  const u = new URL(link);
  let key = u.hash.slice(1);
  const api = async (where, body) => {
    const r = await fetch(new URL(where, u.origin), {
      method: body ? 'POST' : 'GET', headers: { 'x-nexus-key': key }, body: body && JSON.stringify(body),
    });
    return { status: r.status, ...(await r.json()) };
  };
  key = (await api('/api/enter', {})).key;
  return { api, state: () => api('/api/state?since=0') };
}

// Loads an app's page the way a browser would: its module scripts and
// everything they import, from the running server.
async function load(origin) {
  const html = await (await fetch(origin)).text();
  const dom = new JSDOM(html, { url: origin, runScripts: 'outside-only', pretendToBeVisual: true });
  const failed = [];
  dom.window.__nexusFail = (f) => failed.push(f);
  const context = dom.getInternalVMContext();
  const known = new Map();
  const get = (url) => {
    if (!known.has(url)) {
      known.set(url, (async () => {
        const r = await fetch(url);
        const code = await r.text();
        assert.equal(r.status, 200, `${url}: ${code.slice(0, 200)}`);
        return new vm.SourceTextModule(code, { context, identifier: url, initializeImportMeta: () => {} });
      })());
    }
    return known.get(url);
  };
  // jsdom loads no stylesheet, so nothing would end the wait for it.
  dom.window.document.head.append = (l) => setTimeout(() => l.onload?.(), 0);
  for (const s of dom.window.document.querySelectorAll('script[type=module]')) {
    if (s.src.includes('@nexus')) continue;
    const m = await get(s.src);
    await m.link((spec, from) => get(new URL(spec, from.identifier).href));
    await m.evaluate();
  }
  const until = Date.now() + 5000;
  while (!dom.window.document.querySelector('main') && Date.now() < until) await new Promise((ok) => setTimeout(ok, 10));
  t0.push(() => dom.window.close());
  return { document: dom.window.document, window: dom.window, failed, modules: [...known.keys()] };
}
const t0 = [];

const placeOf = (el) => el.getAttribute('data-nx');
const split = (place) => { const [file, l, c] = place.split(':'); return { file, at: `${l}:${c}` }; };

test('a React app runs, is changed on a copy, and the project changes only on accept', async (t) => {
  t.after(() => t0.splice(0).forEach((f) => f()));
  const s = shop(t);
  const source = () => readFileSync(path.join(s.dir, 'src/App.tsx'), 'utf8');
  const original = source();
  const { link } = await open(t, s);
  const me = await person(link);
  const st = await me.state();

  const now = await load(st.now);
  assert.deepEqual(now.failed, []);
  assert.equal(now.document.querySelector('h1').textContent, 'Namoona Dukaan');
  assert.equal(now.document.querySelector('.lead').textContent, 'Garam chai & taaza naashta');
  assert.equal(now.document.querySelectorAll('.card').length, 3);
  assert.equal(now.document.querySelector('img').getAttribute('src'), '/src/logo.svg');
  // It is alive, not a picture: state changes on a click.
  now.document.querySelector('.card button').dispatchEvent(new now.window.MouseEvent('click', { bubbles: true }));
  await new Promise((ok) => setTimeout(ok, 50));
  assert.equal(now.document.querySelector('output').textContent, '1');
  assert.ok(!now.modules.some((m) => /production/.test(m)), 'only development builds are loaded');

  const { file, at } = split(placeOf(now.document.querySelector('h1')));
  assert.equal((await me.api('/api/look', { place: `${file}:${at}` })).text, 'Namoona Dukaan');
  await me.api('/api/change', { file, change: { op: 'text', at, text: 'Nayi Dukaan' } });
  await me.api('/api/change', { file, change: { op: 'style', at, name: 'color', value: 'rgb(200, 0, 0)' } });

  const after = await me.state();
  assert.equal(after.changes.length, 2);
  const copy = await load(after.copy);
  assert.equal(copy.document.querySelector('h1').textContent, 'Nayi Dukaan');
  assert.equal(copy.document.querySelector('h1').style.color, 'rgb(200, 0, 0)');
  assert.equal((await load(after.now)).document.querySelector('h1').textContent, 'Namoona Dukaan');
  assert.equal(source(), original);

  await me.api('/api/undo', {});
  assert.equal((await load(after.copy)).document.querySelector('h1').style.color, '');
  const v = (await me.state()).version;
  assert.equal((await me.api('/api/accept', { version: v })).ok, true);
  assert.equal(source(), original.replace('Namoona Dukaan', 'Nayi Dukaan'));
  assert.equal((await me.api('/api/take-back', {})).ok, true);
  assert.equal(source(), original);
});

test('an AI changes the copy through its own tools and cannot accept', async (t) => {
  t.after(() => t0.splice(0).forEach((f) => f()));
  const s = shop(t);
  const { link } = await open(t, s);
  const me = await person(link);
  const p = spawn(nexus, ['build', 'mcp', s.dir], { env: s.env, stdio: ['pipe', 'pipe', 'inherit'] });
  t.after(() => p.kill());
  const waiting = [];
  createInterface({ input: p.stdout }).on('line', (l) => waiting.shift()(JSON.parse(l)));
  let id = 0;
  const rpc = (method, params) => new Promise((ok) => {
    waiting.push(ok);
    p.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id: ++id, method, params })}\n`);
  });
  const tool = async (name, args = {}) => JSON.parse((await rpc('tools/call', { name, arguments: args })).result.content[0].text);
  await rpc('initialize', { protocolVersion: '2025-06-18' });
  const names = (await rpc('tools/list', {})).result.tools.map((x) => x.name);
  assert.deepEqual(names, ['builder_next', 'builder_read', 'builder_edit', 'builder_done']);

  // Without a request from the person nothing can be changed.
  const early = await tool('builder_edit', { ask: 1, file: 'src/Card.jsx', old: 'Jodein', new: 'Lein' });
  assert.equal(early.error.code, 'ASK_CLOSED');

  const next = tool('builder_next');
  const button = (await load((await me.state()).now)).document.querySelector('.card button');
  await me.api('/api/ask', { text: 'Isko Lein likho', place: placeOf(button) });
  const ask = await next;
  assert.equal(ask.wants, 'Isko Lein likho');
  assert.equal(ask.element.tag, 'button');
  assert.ok(ask.files.includes('src/Card.jsx') && !ask.files.some((f) => f.includes('node_modules')));

  for (const file of ['../../etc/passwd', '.env', 'node_modules/react/index.js', 'package.json']) {
    assert.ok((await tool('builder_read', { file })).error, file);
  }
  assert.equal((await tool('builder_edit', { ask: 1, file: 'src/Card.jsx', old: '</li>', new: '' })).error.code, 'EDIT_BREAKS_FILE');
  assert.equal((await tool('builder_edit', { ask: 1, file: 'src/Card.jsx', old: 'Jodein', new: 'Lein' })).changed, 'src/Card.jsx');
  assert.equal((await me.api('/api/accept', { version: (await me.state()).version })).error.code, 'ASK_OPEN');
  await tool('builder_done', { ask: 1, note: 'Button ka text badla' });
  for (const name of ['builder_accept', 'accept', 'undo', 'take_back']) {
    assert.equal((await tool(name, { version: 2 })).error.code, 'BUILDER_HUMAN_ONLY');
  }
  assert.match(readFileSync(path.join(s.dir, 'src/Card.jsx'), 'utf8'), /Jodein/);
  const st = await me.state();
  assert.equal(st.changes[0].ask, 1);
  assert.equal((await load(st.copy)).document.querySelector('.card button').textContent, 'Lein');
  assert.equal((await me.api('/api/accept', { version: st.version })).ok, true);
  assert.match(readFileSync(path.join(s.dir, 'src/Card.jsx'), 'utf8'), /Lein/);
});

test('the page needs its key, and nothing outside the project is served', async (t) => {
  const s = shop(t);
  writeFileSync(path.join(s.dir, '.env'), 'SECRET=canary-71');
  writeFileSync(path.join(s.home, 'out.js'), 'canary-71');
  symlinkSync(path.join(s.home, 'out.js'), path.join(s.dir, 'src/out.js'));
  const { link } = await open(t, s);
  const page = new URL(link).origin;
  const st = await (await person(link)).state();
  assert.equal((await fetch(`${page}/api/state?since=0`)).status, 401);
  // The link's key works once.
  const again = await fetch(`${page}/api/enter`, { method: 'POST', headers: { 'x-nexus-key': new URL(link).hash.slice(1) } });
  assert.equal(again.status, 401);
  for (const p of ['/.env', '/src/out.js', '/..%2fout.js', '/%2e%2e/out.js', '/src/..%2f.env', '/.git/config']) {
    const body = await (await fetch(st.now + p)).text();
    assert.ok(!body.includes('canary-71'), p);
  }
  const r = await fetch(st.now);
  assert.match(r.headers.get('content-security-policy'), new RegExp(`frame-ancestors ${page}$`));
  assert.equal(r.headers.get('access-control-allow-origin'), null);
  const { request } = await import('node:http');
  const status = await new Promise((ok) => {
    request(st.now, { headers: { host: 'evil.example' } }, (x) => { x.resume(); ok(x.statusCode); }).end();
  });
  assert.equal(status, 403);
  assert.ok(existsSync(path.join(s.home, '.nexus/builder')));
});
