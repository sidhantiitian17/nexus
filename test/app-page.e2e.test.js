// The page of `nexus app` in a real Chrome, from the first link to the
// downloaded file. The agent is a stand-in program that speaks MCP.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { createInterface } from 'node:readline';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright-core';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const nexus = process.env.NEXUS_BIN || path.join(root, 'native/target/debug/nexus');
const chrome = process.env.NEXUS_CHROME_PATH || '/opt/google/chrome/chrome';

// Reads its config like an agent does, makes one Word file, asks one value.
const agent = `#!${process.execPath}
const { spawn } = require('node:child_process');
const { readFileSync } = require('node:fs');
const c = JSON.parse(readFileSync(process.argv[process.argv.indexOf('--mcp-config') + 1])).mcpServers.nexus;
console.log(JSON.stringify({ type: 'system', subtype: 'init', tools: ['mcp__nexus__app_look'] }));
const p = spawn(c.command, c.args, { env: { ...process.env, ...c.env }, stdio: ['pipe', 'pipe', 'ignore'] });
const waiting = [];
require('node:readline').createInterface({ input: p.stdout }).on('line', (l) => waiting.shift()(JSON.parse(l)));
let id = 0;
const rpc = (method, params) => new Promise((ok) => {
  waiting.push(ok);
  p.stdin.write(JSON.stringify({ jsonrpc: '2.0', id: ++id, method, params }) + '\\n');
});
const tool = (name, args) => rpc('tools/call', { name, arguments: args });
(async () => {
  await rpc('initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 't', version: '1' } });
  await tool('app_look', {});
  await tool('app_plan', { title: 'Chitthi', steps: [{ action: 'new_file', output: 'Chitthi.docx', why: '<img src=x onerror=alert(1)>' }] });
  await tool('app_run', { step: '1', spec: { title: 'Chitthi', paragraphs: [{ text: '{{Company}}: {{ask:Tareekh}}' }] } });
  await tool('app_finish', { summary: 'Chitthi taiyaar hai.' });
  p.stdin.end();
})();
`;

test('a person gets a file through the page alone', { timeout: 60_000 }, async (t) => {
  const home = mkdtempSync(path.join(tmpdir(), 'nexus-app-'));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const bin = path.join(home, 'bin');
  mkdirSync(bin);
  writeFileSync(path.join(bin, 'claude'), agent);
  chmodSync(path.join(bin, 'claude'), 0o755);
  const app = spawn(nexus, ['app', '--no-open', '--port', '0'], {
    env: { ...process.env, HOME: home, NEXUS_HOME: path.join(home, '.nexus'), PATH: `${bin}:/usr/bin:/bin` },
    stdio: ['ignore', 'pipe', 'inherit'],
  });
  t.after(() => app.kill('SIGKILL'));
  let link;
  for await (const line of createInterface({ input: app.stdout })) {
    if (line.startsWith('http://')) { link = line; break; }
  }
  const browser = await chromium.launch({ executablePath: chrome, headless: true });
  t.after(() => browser.close());
  const page = await browser.newPage({ viewport: { width: 1200, height: 800 } });
  const wrong = [];
  page.on('pageerror', (e) => wrong.push(String(e)));
  page.on('console', (m) => { if (m.type() === 'error') wrong.push(m.text()); });
  page.on('dialog', (d) => { wrong.push(`dialog ${d.message()}`); d.dismiss(); });
  await page.goto(link);
  await page.waitForFunction(() => document.querySelector('#agent').options.length === 1);
  assert.ok(!page.url().includes(link.split('#')[1]), 'the first key leaves the address bar');

  await page.click('#facts-open');
  await page.fill('#facts-text', 'Company: Kaveri Demo Udyog\nGSTIN: 29QWERT6789Y1Z5');
  await page.click('#facts-save');
  await page.waitForSelector('#facts', { state: 'hidden' });

  await page.fill('#words', 'Ek chitthi banao');
  await page.keyboard.press('Enter');
  const box = page.locator('#ask input[type=text]');
  await box.waitFor();
  // Other news must not take away what is half typed.
  await box.pressSequentially('1 January', { delay: 10 });
  await page.evaluate(() => draw());
  await box.pressSequentially(' 2027', { delay: 10 });
  assert.equal(await box.inputValue(), '1 January 2027');
  if (process.env.NEXUS_PAGE_SHOTS) await page.screenshot({ path: `${process.env.NEXUS_PAGE_SHOTS}/ask.png` });
  await page.click('#ask button.main');

  const yes = page.getByRole('button', { name: 'Sab sahi hai, file dein' });
  await yes.waitFor();
  const shown = await page.locator('#result').innerText();
  assert.match(shown, /Kaveri Demo Udyog: 1 January 2027/);
  assert.match(await page.locator('#plan').innerText(), /<img src=x/, 'the AI writes text, not HTML');
  if (process.env.NEXUS_PAGE_SHOTS) await page.screenshot({ path: `${process.env.NEXUS_PAGE_SHOTS}/review.png` });
  const [file] = await Promise.all([page.waitForEvent('download'), yes.click()]);
  assert.equal(file.suggestedFilename(), 'Chitthi.docx');
  assert.ok(readFileSync(await file.path()).includes('Kaveri Demo Udyog: 1 January 2027'));
  await page.reload();
  await page.getByText('ho gaya').waitFor();
  await page.setViewportSize({ width: 390, height: 780 });
  const wide = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
  assert.ok(wide <= 0, `the page is ${wide} px too wide on a phone`);
  if (process.env.NEXUS_PAGE_SHOTS) await page.screenshot({ path: `${process.env.NEXUS_PAGE_SHOTS}/phone.png` });
  assert.deepEqual(wrong, []);
});
