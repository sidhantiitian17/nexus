// The builder's page in a real Chrome: click a part of the app, change it by
// hand, see it on the copy, take a step back, accept, and take that back too.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { chromium } from 'playwright-core';
import { open, shop } from './builder-shop.js';

const chrome = process.env.NEXUS_CHROME_PATH || '/opt/google/chrome/chrome';
const memoryMb = (pid) => Number(/^Pss:\s+(\d+)/m.exec(readFileSync(`/proc/${pid}/smaps_rollup`, 'utf8'))[1]) / 1024;

// Every process of that Chrome: it is started for this test alone.
const chromeMb = () => readdirSync('/proc').filter((p) => /^\d+$/.test(p)).reduce((sum, p) => {
  try {
    return readFileSync(`/proc/${p}/cmdline`, 'utf8').startsWith(chrome) ? sum + memoryMb(p) : sum;
  } catch { return sum; }
}, 0);

test('a person changes a React app by clicking on it', { timeout: 90_000 }, async (t) => {
  const s = shop(t);
  const source = () => readFileSync(path.join(s.dir, 'src/App.tsx'), 'utf8');
  const original = source();
  const { app, link } = await open(t, s);
  const browser = await chromium.launch({ executablePath: chrome, headless: true });
  t.after(() => browser.close());
  const page = await browser.newPage({ viewport: { width: 1400, height: 850 } });
  const problems = [];
  page.on('pageerror', (e) => problems.push(`page: ${e.message}`));
  page.on('console', (m) => { if (m.type() === 'error') problems.push(`console: ${m.text()}`); });

  const began = performance.now();
  await page.goto(link);
  const now = page.frameLocator('#now');
  const copy = page.frameLocator('#copy');
  await now.locator('h1').waitFor();
  await copy.locator('h1').waitFor();
  const opened = performance.now() - began;

  // The stylesheet of the app applies, and its picture loads.
  assert.equal(await copy.locator('.top').evaluate((e) => getComputedStyle(e).display), 'flex');
  assert.ok(await copy.locator('img').evaluate((e) => e.naturalWidth > 0 || e.complete));

  // A click picks the part and does not reach the app's own button.
  await copy.locator('.card button').first().click();
  await page.locator('#panel').waitFor();
  assert.equal(await copy.locator('output').textContent(), '0');
  assert.match(await page.locator('#many').textContent(), /3 jagah/);
  assert.match(await page.locator('#where').textContent(), /^Card, src\/Card\.jsx$/);

  await copy.locator('h1').click();
  await page.waitForFunction(() => document.querySelector('#text').value === 'Namoona Dukaan');
  const times = [];
  for (const [i, words] of ['Ek', 'Do', 'Teen', 'Nayi Dukaan'].entries()) {
    await page.evaluate(() => { delete document.body.dataset.shownMs; });
    await page.locator('#text').fill(words);
    await page.locator('#text').press('Enter');
    await copy.locator('h1', { hasText: words }).waitFor();
    await page.waitForFunction(() => document.body.dataset.shownMs);
    times.push(Number(await page.evaluate(() => document.body.dataset.shownMs)));
    await page.waitForFunction((n) => document.querySelectorAll('#changes li').length === n, i + 1);
  }
  assert.equal(await now.locator('h1').textContent(), 'Namoona Dukaan');
  assert.equal(source(), original);
  assert.match(await page.locator('#changes li').last().textContent(), /Nayi Dukaan/);

  await page.locator('[data-style=color]').fill('rgb(0, 100, 0)');
  await page.locator('[data-style=color]').press('Enter');
  await page.waitForFunction(() => document.querySelectorAll('#changes li').length === 5);
  await copy.locator('h1[style*="0, 100, 0"]').waitFor();
  await page.locator('#undo').click();
  await copy.locator('h1:not([style])', { hasText: 'Nayi Dukaan' }).waitFor();

  // Code cannot press the button that only the person may press.
  await page.evaluate(() => document.querySelector('#accept').click());
  await new Promise((ok) => setTimeout(ok, 200));
  assert.equal(source(), original);
  // The app itself, from inside its view, cannot reach the page.
  const reached = await page.frames().find((f) => f.name() === 'copy' || f.parentFrame())
    .evaluate(async (at) => {
      try { return (await fetch(at, { method: 'POST', body: '{}' })).status; } catch { return 'refused'; }
    }, `${new URL(link).origin}/api/accept`);
  assert.equal(reached, 'refused');

  await page.locator('#accept').click();
  await now.locator('h1', { hasText: 'Nayi Dukaan' }).waitFor();
  assert.equal(source(), original.replace('Namoona Dukaan', 'Nayi Dukaan'));
  await page.locator('#take-back').click();
  await now.locator('h1', { hasText: 'Namoona Dukaan' }).waitFor();
  assert.equal(source(), original);
  assert.deepEqual(problems.filter((p) => !/Failed to load resource.*403|CORS|ERR_FAILED/.test(p)), []);

  times.sort((a, b) => a - b);
  t.diagnostic(`opened both views in ${opened.toFixed(0)} ms; change to shown: ${times.map((x) => x.toFixed(0)).join(', ')} ms; nexus itself ${memoryMb(app.pid).toFixed(1)} MB, Chrome with both views ${chromeMb().toFixed(0)} MB`);
});
