import assert from 'node:assert/strict';
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import test from 'node:test';
import { launchTimeoutFor, PlaywrightBrowserDriver } from '../src/driver-playwright.js';
import { ErrorCode } from '../src/errors.js';
import { NexusExecutor } from '../src/executor.js';
import {
  buildIsolatedEnv,
  cleanupSessionDir,
  createIsolatedSessionDir,
} from '../src/isolation.js';
import {
  redactCdpUrl,
  redactSensitiveText,
  stripUrlUserinfo,
  validateCdpUrl,
  validateNavigationUrl,
} from '../src/security.js';

const ROOT = process.cwd();
const ISO_RUNTIME = path.join(ROOT, '.nexus', 'runtime', 'isolation-test-tmp');
const CHROME_PATH = process.env.NEXUS_CHROME_PATH || '/opt/google/chrome/chrome';

function makeDomNode(opts) {
  let currentValue = opts.value ?? '';
  let currentText = opts.textContent ?? '';
  const attrs = new Map(Object.entries(opts.attrs || {}));
  if (opts.id) attrs.set('id', opts.id);
  if (opts.type) attrs.set('type', opts.type);
  if (opts.autocomplete) attrs.set('autocomplete', opts.autocomplete);
  if (opts.name) attrs.set('name', opts.name);
  if (opts.placeholder) attrs.set('placeholder', opts.placeholder);
  if (opts.value !== undefined) attrs.set('value', opts.value);

  const node = {
    nodeType: 1,
    tagName: (opts.tag || 'div').toUpperCase(),
    id: opts.id || '',
    type: opts.type || '',
    disabled: Boolean(opts.disabled),
    isConnected: true,
    isContentEditable: Boolean(opts.isContentEditable),
    children: [],
    parentElement: null,
    _valueReads: 0,
    // CANARY-MATRIX-01: html sanitize pair-walk (original/clone)
    // childNodes/attributes/remove maangta hai -- mock ko asal DOM
    // jaisa rakho taaki driver code wahi raasta le jo browser mein.
    get childNodes() {
      return this.children;
    },
    get attributes() {
      return Array.from(attrs.entries()).map(([name, value]) => ({ name, value }));
    },
    remove() {
      if (this.parentElement) {
        const i = this.parentElement.children.indexOf(this);
        if (i !== -1) this.parentElement.children.splice(i, 1);
      }
    },
    getAttribute(key) {
      return attrs.has(key) ? attrs.get(key) : null;
    },
    setAttribute(key, val) {
      attrs.set(key, String(val));
    },
    removeAttribute(key) {
      attrs.delete(key);
      if (key === 'value') currentValue = '';
    },
    get textContent() {
      if (this.children.length > 0) {
        return this.children.map((c) => c.textContent).join(' ');
      }
      return currentText;
    },
    set textContent(v) {
      currentText = String(v);
    },
    get innerHTML() {
      if (this.children.length > 0) {
        return this.children.map((c) => c.outerHTML).join('');
      }
      return currentText;
    },
    get outerHTML() {
      const tag = this.tagName.toLowerCase();
      const attrStr = Array.from(attrs.entries())
        .map(([k, v]) => `${k}="${v}"`)
        .join(' ');
      const open = attrStr ? `<${tag} ${attrStr}>` : `<${tag}>`;
      if (tag === 'input') return open;
      return `${open}${this.innerHTML}</${tag}>`;
    },
    getBoundingClientRect() {
      return { width: 100, height: 24 };
    },
    matches(sel) {
      return matchesSelector(this, sel);
    },
    querySelector(sel) {
      return this.querySelectorAll(sel)[0] || null;
    },
    querySelectorAll(sel) {
      const results = [];
      const visit = (cur) => {
        for (const child of cur.children) {
          if (matchesSelector(child, sel)) results.push(child);
          visit(child);
        }
      };
      visit(this);
      return results;
    },
    cloneNode(deep) {
      const cloned = makeDomNode({
        tag: this.tagName.toLowerCase(),
        id: this.id,
        type: this.type,
        disabled: this.disabled,
        isContentEditable: this.isContentEditable,
        textContent: currentText,
        attrs: Object.fromEntries(attrs.entries()),
      });
      if ('value' in this) {
        Object.defineProperty(cloned, 'value', {
          configurable: true,
          enumerable: true,
          get() { return currentValue; },
          set(v) { currentValue = String(v); },
        });
      }
      if (deep) {
        cloned.children = this.children.map((c) => c.cloneNode(true));
        for (const c of cloned.children) c.parentElement = cloned;
      }
      return cloned;
    },
  };

  if (['input', 'textarea', 'select'].includes((opts.tag || '').toLowerCase())) {
    Object.defineProperty(node, 'value', {
      configurable: true,
      enumerable: true,
      get() {
        node._valueReads += 1;
        return currentValue;
      },
      set(v) {
        currentValue = String(v);
      },
    });
  }

  return node;
}

function matchesSelector(node, selectorList) {
  const parts = selectorList.split(',').map((s) => s.trim()).filter(Boolean);
  return parts.some((sel) => {
    if (sel === '*') return true;
    if (sel.startsWith('#')) return node.id === sel.slice(1);
    if (sel === 'input[type="password"]' || sel === '[type="password"]') {
      return node.getAttribute('type') === 'password';
    }
    if (sel.startsWith('[autocomplete*=')) {
      const token = sel.slice(sel.indexOf('"') + 1, sel.lastIndexOf('"'));
      return (node.getAttribute('autocomplete') || '').includes(token);
    }
    if (sel === 'input:not([type="hidden"])') {
      return node.tagName === 'INPUT' && node.getAttribute('type') !== 'hidden';
    }
    if (sel === '[contenteditable]') return node.isContentEditable;
    if (sel === '[autocomplete]') return node.getAttribute('autocomplete') !== null;
    return node.tagName.toLowerCase() === sel;
  });
}

function createDriverWithDomHarness() {
  const form = makeDomNode({ tag: 'form', id: 'auth-form' });
  const userInput = makeDomNode({
    tag: 'input',
    id: 'user-field',
    type: 'text',
    name: 'username',
    value: 'canary-prefill-user',
  });
  const pwInput = makeDomNode({
    tag: 'input',
    id: 'pw-field',
    type: 'password',
    autocomplete: 'current-password',
    name: 'password',
    value: 'canary-prefill-pw',
  });
  const otpInput = makeDomNode({
    tag: 'input',
    id: 'otp-field',
    type: 'text',
    autocomplete: 'one-time-code',
    name: 'otp',
    value: 'canary-otp-928411',
  });
  const secretTa = makeDomNode({
    tag: 'textarea',
    id: 'secret-ta',
    autocomplete: 'new-password',
    name: 'recovery',
    value: 'canary-ta-secret',
    textContent: 'canary-ta-secret',
  });
  const normalInput = makeDomNode({
    tag: 'input',
    id: 'normal-field',
    type: 'text',
    name: 'note',
    placeholder: 'Public note',
    value: '',
  });
  const disabledPw = makeDomNode({
    tag: 'input',
    id: 'disabled-pw',
    type: 'password',
    disabled: true,
    value: 'canary-disabled-pw',
  });
  const readonlyBox = makeDomNode({
    tag: 'div',
    id: 'readonly-box',
    textContent: 'non-editable',
  });
  const submitBtn = makeDomNode({
    tag: 'button',
    id: 'submit-btn',
    type: 'submit',
    textContent: 'Sign In',
  });
  form.children.push(
    userInput,
    pwInput,
    otpInput,
    secretTa,
    normalInput,
    disabledPw,
    readonlyBox,
    submitBtn
  );
  for (const c of form.children) c.parentElement = form;

  const allNodes = [
    form,
    userInput,
    pwInput,
    otpInput,
    secretTa,
    normalInput,
    disabledPw,
    readonlyBox,
    submitBtn,
  ];

  const withGlobals = (fn) => {
    const prevDoc = globalThis.document;
    const prevWin = globalThis.window;
    const prevCss = globalThis.CSS;
    globalThis.document = {
      nodeType: 9,
      querySelector: (sel) => allNodes.find((n) => matchesSelector(n, sel)) || null,
      querySelectorAll: (sel) => allNodes.filter((n) => matchesSelector(n, sel)),
    };
    globalThis.window = {
      getComputedStyle: () => ({ display: 'block', visibility: 'visible' }),
    };
    globalThis.CSS = { escape: (s) => s };
    try {
      return fn();
    } finally {
      globalThis.document = prevDoc;
      globalThis.window = prevWin;
      globalThis.CSS = prevCss;
    }
  };

  const makeHandle = (node) => ({
    asElement() { return this; },
    async evaluate(fn, arg) {
      return withGlobals(() => fn(node, arg));
    },
    async fill(val) {
      if (node.disabled || node.tagName === 'DIV') {
        throw new Error(`elementHandle.fill: Element is not editable.\nCall log:\n  - fill("${val}")`);
      }
      node.value = val;
    },
    async dispose() {},
  });

  const driver = new PlaywrightBrowserDriver({ runtimeDir: ISO_RUNTIME });
  driver.page = {
    isClosed: () => false,
    url: () => 'http://127.0.0.1:4321/login',
    title: async () => 'Isolation Harness',
    async evaluateHandle(fn, arg) {
      const result = withGlobals(() => fn(arg));
      return {
        async evaluate(evalFn, evalArg) {
          return withGlobals(() => evalFn(result, evalArg));
        },
        async getProperties() {
          const map = new Map();
          result.forEach((el, idx) => map.set(String(idx), makeHandle(el)));
          return map;
        },
        async dispose() {},
      };
    },
    locator(sel) {
      const matched = allNodes.filter((n) => matchesSelector(n, sel));
      return {
        count: async () => matched.length,
        elementHandle: async () => (matched[0] ? makeHandle(matched[0]) : null),
      };
    },
  };

  return { driver, nodes: { form, userInput, pwInput, otpInput, secretTa, normalInput, disabledPw, readonlyBox } };
}

async function startFixtureServer() {
  const server = http.createServer((req, res) => {
    res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
    res.end('<!doctype html><html><body><input id="pw" type="password" value="canary-pw"></body></html>');
  });
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => resolve());
  });
  const addr = server.address();
  const port = typeof addr === 'object' && addr ? addr.port : 0;
  return {
    url: `http://127.0.0.1:${port}/`,
    close: () => new Promise((resolve) => server.close(() => resolve())),
  };
}

test('isolation: buildIsolatedEnv uses minimal safe headless allowlist and 0700 private dirs', () => {
  const dirs = createIsolatedSessionDir(ISO_RUNTIME);
  try {
    for (const dirPath of Object.values(dirs)) {
      const stat = fs.statSync(dirPath);
      assert.equal(stat.mode & 0o777, 0o700);
    }

    const fakeParentEnv = {
      PATH: '/usr/bin:/bin',
      LANG: 'en_US.UTF-8',
      TZ: 'UTC',
      AWS_ACCESS_KEY_ID: 'CANARY_AWS_KEY_1234',
      AWS_SECRET_ACCESS_KEY: 'canary-aws-secret-91a2',
      OPENAI_API_KEY: 'canary-openai-7b4c',
      GITHUB_TOKEN: 'canary-gh-3d8e',
      NEXUS_CANARY_TOKEN: 'canary-nexus-tok-5512',
      DBUS_SESSION_BUS_ADDRESS: 'unix:path=/run/user/1000/bus',
      XDG_RUNTIME_DIR: '/run/user/1000',
      SSH_AUTH_SOCK: '/tmp/canary-ssh.sock',
      CHROME_USER_DATA_DIR: '/home/canary/.config/google-chrome',
      HTTP_PROXY: 'http://canary-user:canary-pass@127.0.0.1:8888',
      DISPLAY: ':0',
      WAYLAND_DISPLAY: 'wayland-0',
      LD_PRELOAD: '/tmp/canary-preload.so',
    };

    const env = buildIsolatedEnv(dirs, fakeParentEnv);
    const serialized = JSON.stringify(env);

    assert.equal(env.HOME, dirs.home);
    assert.equal(env.XDG_CONFIG_HOME, dirs.xdgConfig);
    assert.equal(env.XDG_CACHE_HOME, dirs.xdgCache);
    assert.equal(env.XDG_DATA_HOME, dirs.xdgData);
    assert.equal(env.TMPDIR, dirs.tmp);
    assert.equal(env.PATH, '/usr/bin:/bin');
    assert.equal(env.LANG, 'en_US.UTF-8');
    assert.equal(env.TZ, 'UTC');

    for (const forbiddenKey of [
      'AWS_ACCESS_KEY_ID',
      'AWS_SECRET_ACCESS_KEY',
      'OPENAI_API_KEY',
      'GITHUB_TOKEN',
      'NEXUS_CANARY_TOKEN',
      'DBUS_SESSION_BUS_ADDRESS',
      'XDG_RUNTIME_DIR',
      'SSH_AUTH_SOCK',
      'CHROME_USER_DATA_DIR',
      'HTTP_PROXY',
      'DISPLAY',
      'WAYLAND_DISPLAY',
      'LD_PRELOAD',
    ]) {
      assert.equal(env[forbiddenKey], undefined);
    }

    assert.ok(!serialized.includes('canary-'));
    assert.ok(!serialized.includes('CANARY_'));
  } finally {
    cleanupSessionDir(dirs.root);
    fs.rmSync(ISO_RUNTIME, { recursive: true, force: true });
  }
});

test('isolation: long session path uses short 0700 /tmp/nx-* TMPDIR, preserves HOME, and cleans up', () => {
  const longRuntime = path.join(ISO_RUNTIME, 'nested-long-runtime-dir', 'x'.repeat(60));
  const dirs = createIsolatedSessionDir(longRuntime);
  try {
    assert.ok(dirs.tmp.startsWith('/tmp/nx-'), `Expected /tmp/nx-* TMPDIR, got ${dirs.tmp}`);
    assert.ok(dirs.tmp.length <= 40, `Expected short TMPDIR <= 40 chars, got ${dirs.tmp.length}`);
    assert.equal(fs.lstatSync(dirs.tmp).isSymbolicLink(), false);
    assert.equal(fs.lstatSync(dirs.tmp).isDirectory(), true);
    assert.equal(fs.statSync(dirs.tmp).mode & 0o777, 0o700);
    assert.equal(dirs.home, path.join(dirs.root, 'home'));

    const env = buildIsolatedEnv(dirs);
    assert.equal(env.HOME, dirs.home);
    assert.equal(env.TMPDIR, dirs.tmp);

    // Populate short TMPDIR to verify recursive cleanup of mapped directory
    fs.writeFileSync(path.join(dirs.tmp, 'SingletonSocket'), 'sock');
    assert.equal(cleanupSessionDir(dirs.root), true);
    assert.equal(fs.existsSync(dirs.root), false);
    assert.equal(fs.existsSync(dirs.tmp), false);
  } finally {
    cleanupSessionDir(dirs.root);
    fs.rmSync(ISO_RUNTIME, { recursive: true, force: true });
  }
});

test('security: rejects URL userinfo and redacts CDP endpoint secrets', () => {
  assert.throws(
    () => validateNavigationUrl('https://canary-user:canary-pass@example.com/login'),
    (err) => err.code === ErrorCode.INVALID_URL &&
      !err.message.includes('canary-user') &&
      !err.message.includes('canary-pass')
  );
  assert.throws(
    () => validateNavigationUrl('http://canary-tok@127.0.0.1:8080/'),
    (err) => err.code === ErrorCode.INVALID_URL && !err.message.includes('canary-tok')
  );
  assert.throws(
    () => validateNavigationUrl('https://:canary-pass@example.com/'),
    (err) => err.code === ErrorCode.INVALID_URL && !err.message.includes('canary-pass')
  );
  assert.throws(
    () => validateNavigationUrl('https://@example.com/'),
    (err) => err.code === ErrorCode.INVALID_URL
  );
  assert.throws(
    () => validateNavigationUrl('https://canary-user:canary-pass@bad host'),
    (err) => err.code === ErrorCode.INVALID_URL &&
      !err.message.includes('canary-user') &&
      !err.message.includes('canary-pass')
  );

  assert.throws(
    () => validateCdpUrl('http://canary-user:canary-pass@127.0.0.1:9222/json'),
    (err) => err.code === ErrorCode.INVALID_CDP_URL &&
      !err.message.includes('canary-user') &&
      !err.message.includes('canary-pass')
  );
  assert.throws(
    () => validateCdpUrl('ws://canary-tok@localhost:9222/devtools/browser/canary-uuid'),
    (err) => err.code === ErrorCode.INVALID_CDP_URL &&
      !err.message.includes('canary-tok') &&
      !err.message.includes('canary-uuid')
  );

  assert.equal(
    redactCdpUrl('ws://127.0.0.1:9222/devtools/browser/canary-uuid?token=canary-cdp-secret'),
    'ws://127.0.0.1:9222'
  );
  assert.equal(
    redactCdpUrl('http://canary-user:canary-pass@127.0.0.1:9222/secret'),
    '[redacted]'
  );
  assert.equal(stripUrlUserinfo('https://canary-u:canary-p@example.com/a?x=1'), 'https://example.com/a?x=1');

  const scrubbed = redactSensitiveText(
    'Failed connecting to ws://127.0.0.1:9222/devtools/browser/canary-uuid?token=canary-cdp-secret',
    ['ws://127.0.0.1:9222/devtools/browser/canary-uuid?token=canary-cdp-secret'],
    { redactCdpEndpoints: true }
  );
  assert.ok(!scrubbed.includes('canary-uuid'));
  assert.ok(!scrubbed.includes('canary-cdp-secret'));
});

test('launch timeout stays strictly inside the operation deadline', () => {
  // Regression: launch/connect previously received the full operation
  // deadline, so BROWSER_LAUNCH_FAILED vs TIMEOUT depended on machine load.
  for (const deadline of [10, 60, 100, 250, 1500, 5000, 10000, 60000]) {
    const launch = launchTimeoutFor(deadline);
    assert.ok(launch >= 1, `launch budget for ${deadline}ms must be positive`);
    assert.ok(launch < deadline, `launch budget ${launch} must be < deadline ${deadline}`);
  }
  assert.equal(launchTimeoutFor(1500), 1200);
  assert.equal(launchTimeoutFor(5000), 4500);
  assert.equal(launchTimeoutFor(10000), 9500);
});

test('driver CDP isolation: never exposes CDP endpoint secrets in getInfo, ping, or launch errors', async () => {
  const cdpSecretUrl = 'ws://127.0.0.1:59997/devtools/browser/canary-cdp-uuid?token=canary-cdp-secret-991';
  const driver = new PlaywrightBrowserDriver({
    cdpUrl: cdpSecretUrl,
    runtimeDir: ISO_RUNTIME,
  });
  const exec = new NexusExecutor(driver);

  try {
    const info = driver.getInfo();
    assert.equal(info.cdpConfigured, true);
    assert.equal(info.cdpUrl, 'ws://127.0.0.1:59997');
    assert.ok(!JSON.stringify(info).includes('canary-cdp-uuid'));
    assert.ok(!JSON.stringify(info).includes('canary-cdp-secret-991'));

    const ping = await exec.execute({ id: 'ping-cdp', op: 'ping' });
    assert.equal(ping.ok, true);
    assert.ok(!JSON.stringify(ping).includes('canary-cdp-uuid'));
    assert.ok(!JSON.stringify(ping).includes('canary-cdp-secret-991'));

    const nav = await exec.execute({ id: 'nav-cdp', op: 'navigate', url: 'about:blank', timeoutMs: 1500 });
    assert.equal(nav.ok, false);
    assert.equal(nav.error.code, ErrorCode.BROWSER_LAUNCH_FAILED);
    assert.ok(!JSON.stringify(nav).includes('canary-cdp-uuid'));
    assert.ok(!JSON.stringify(nav).includes('canary-cdp-secret-991'));
    assert.equal(nav.error.details?.cdpUrl, undefined);
  } finally {
    await exec.close();
  }

  const cdpUserinfoDriver = new PlaywrightBrowserDriver({
    cdpUrl: 'http://canary-u:canary-p@127.0.0.1:59998/devtools/canary-path?auth=canary-q',
    runtimeDir: ISO_RUNTIME,
  });
  const exec2 = new NexusExecutor(cdpUserinfoDriver);
  try {
    const info2 = cdpUserinfoDriver.getInfo();
    assert.equal(info2.cdpUrl, '[redacted]');
    assert.ok(!JSON.stringify(info2).includes('canary-'));

    const nav2 = await exec2.execute({ id: 'nav-cdp-u', op: 'navigate', url: 'about:blank', timeoutMs: 1500 });
    assert.equal(nav2.ok, false);
    assert.equal(nav2.error.code, ErrorCode.INVALID_CDP_URL);
    assert.ok(!JSON.stringify(nav2).includes('canary-'));
  } finally {
    await exec2.close();
  }
});

test('driver discovery, extraction, assertion, and fill error isolation with PlaywrightBrowserDriver', async () => {
  const { driver, nodes } = createDriverWithDomHarness();
  const exec = new NexusExecutor(driver);

  // 1. Discovery must not read form values before leaving page and must not emit valuePreview
  const disc = await exec.execute({ id: 'iso-disc', op: 'discover' });
  assert.equal(disc.ok, true);
  assert.equal(nodes.userInput._valueReads, 0);
  assert.equal(nodes.pwInput._valueReads, 0);
  assert.equal(nodes.otpInput._valueReads, 0);
  assert.equal(nodes.secretTa._valueReads, 0);

  for (const el of disc.result.elements) {
    assert.equal('valuePreview' in el, false);
    assert.equal(el.valuePreview, undefined);
  }
  const discJson = JSON.stringify(disc);
  for (const canary of [
    'canary-prefill-user',
    'canary-prefill-pw',
    'canary-otp-928411',
    'canary-ta-secret',
    'canary-disabled-pw',
  ]) {
    assert.ok(!discJson.includes(canary), `discover leaked ${canary}`);
  }

  const pwEl = disc.result.elements.find((e) => e.id === 'pw-field');
  const otpEl = disc.result.elements.find((e) => e.id === 'otp-field');
  const taEl = disc.result.elements.find((e) => e.id === 'secret-ta');
  const normalEl = disc.result.elements.find((e) => e.id === 'normal-field');
  assert.ok(pwEl && otpEl && taEl && normalEl);

  // 2. Plain fill of password/OTP is refused (error contract parity with
  // the native engine); only the secretRef path may fill sensitive fields.
  const fillPw = await exec.execute({
    id: 'iso-fill-pw',
    op: 'fill',
    target: pwEl.ref,
    value: 'canary-live-pw-8821',
  });
  assert.equal(fillPw.ok, false);
  assert.equal(fillPw.error.code, ErrorCode.PLAIN_FILL_SENSITIVE_FIELD);
  assert.ok(!JSON.stringify(fillPw).includes('canary-live-pw-8821'));

  const fillOtp = await exec.execute({
    id: 'iso-fill-otp',
    op: 'fill',
    target: otpEl.ref,
    value: 'canary-live-otp-619482',
  });
  assert.equal(fillOtp.ok, false);
  assert.equal(fillOtp.error.code, ErrorCode.PLAIN_FILL_SENSITIVE_FIELD);
  assert.ok(!JSON.stringify(fillOtp).includes('canary-live-otp-619482'));

  const fillNormal = await exec.execute({
    id: 'iso-fill-normal',
    op: 'fill',
    target: normalEl.ref,
    value: 'canary-public-note',
  });
  assert.equal(fillNormal.ok, true);

  // 3. Block extraction of password / one-time-code fields in all modes and by ref or selector
  for (const [label, target] of [
    ['pw-ref', pwEl.ref],
    ['pw-sel', '#pw-field'],
    ['otp-ref', otpEl.ref],
    ['otp-sel', '#otp-field'],
    ['ta-ref', taEl.ref],
  ]) {
    for (const mode of ['value', 'text', 'html']) {
      const ext = await exec.execute({ id: `ext-${label}-${mode}`, op: 'extract', target, mode });
      assert.equal(ext.ok, false, `Expected extract blocked for ${label}/${mode}`);
      assert.equal(ext.error.code, ErrorCode.UNSUPPORTED_OP);
      const raw = JSON.stringify(ext);
      assert.ok(!raw.includes('canary-live-pw-8821'));
      assert.ok(!raw.includes('canary-live-otp-619482'));
      assert.ok(!raw.includes('canary-prefill-pw'));
      assert.ok(!raw.includes('canary-otp-928411'));
      assert.ok(!raw.includes('canary-ta-secret'));
    }
  }

  // 4. Container HTML/text extraction must scrub embedded password/OTP attributes and text
  const formHtml = await exec.execute({ id: 'ext-form-html', op: 'extract', target: '#auth-form', mode: 'html' });
  assert.equal(formHtml.ok, true);
  for (const secret of ['canary-prefill-pw', 'canary-otp-928411', 'canary-ta-secret', 'canary-disabled-pw', 'canary-live-pw-8821']) {
    assert.ok(!formHtml.result.text.includes(secret), `form html leaked ${secret}`);
  }

  // 5. Non-sensitive input extraction continues to work
  const normalExt = await exec.execute({ id: 'ext-normal', op: 'extract', target: normalEl.ref, mode: 'value' });
  assert.equal(normalExt.ok, true);
  assert.equal(normalExt.result.text, 'canary-public-note');

  // 6. Assert value/text on password or OTP is blocked, while visibility assert still works
  const badAssert = await exec.execute({
    id: 'ass-pw-val',
    op: 'assert',
    target: '#pw-field',
    mode: 'value',
    equals: 'wrong-guess',
  });
  assert.equal(badAssert.ok, false);
  assert.equal(badAssert.error.code, ErrorCode.UNSUPPORTED_OP);
  assert.ok(!JSON.stringify(badAssert).includes('canary-live-pw-8821'));

  const badOtpAssert = await exec.execute({
    id: 'ass-otp-contains',
    op: 'assert',
    target: '#otp-field',
    mode: 'value',
    contains: '999',
  });
  assert.equal(badOtpAssert.ok, false);
  assert.equal(badOtpAssert.error.code, ErrorCode.UNSUPPORTED_OP);
  assert.ok(!JSON.stringify(badOtpAssert).includes('canary-live-otp-619482'));

  const visAssert = await exec.execute({
    id: 'ass-pw-vis',
    op: 'assert',
    target: '#pw-field',
    visible: true,
  });
  assert.equal(visAssert.ok, true);
  assert.equal(visAssert.result.visible, true);
  assert.ok(!JSON.stringify(visAssert).includes('canary-live-pw-8821'));

  // 7. Fill errors and replay stop-on-failure errors scrub both long and short secret values + Call logs
  const failReadonly = await exec.execute({
    id: 'fill-err-div',
    op: 'fill',
    target: '#readonly-box',
    value: 'canary-fill-err-secret-404',
  });
  assert.equal(failReadonly.ok, false);
  assert.ok(!JSON.stringify(failReadonly).includes('canary-fill-err-secret-404'));
  assert.ok(!JSON.stringify(failReadonly).includes('Call log:'));

  const failShort = await exec.execute({
    id: 'fill-err-short',
    op: 'fill',
    target: '#disabled-pw',
    value: '42',
  });
  assert.equal(failShort.ok, false);
  assert.ok(!failShort.error.message.includes('"42"'));
  assert.ok(!JSON.stringify(failShort).includes('Call log:'));

  const replayFail = await exec.execute({
    id: 'replay-fill-err',
    op: 'replay',
    stopOnFailure: true,
    params: { secret: 'canary-replay-secret-777' },
    steps: [{ op: 'fill', target: '#disabled-pw', value: '{{secret}}' }],
  });
  assert.equal(replayFail.ok, false);
  assert.ok(!JSON.stringify(replayFail).includes('canary-replay-secret-777'));
});

test('real Chrome sandboxed launch probe: preserves chromiumSandbox, scrubs canary env, cleans up session dirs', async () => {
  const server = await startFixtureServer();
  const prevCanaryEnv = process.env.NEXUS_CANARY_PARENT_SECRET;
  process.env.NEXUS_CANARY_PARENT_SECRET = 'canary-parent-secret-7731';
  fs.mkdirSync(ISO_RUNTIME, { recursive: true });

  const driver = new PlaywrightBrowserDriver({
    executablePath: CHROME_PATH,
    runtimeDir: ISO_RUNTIME,
  });
  const exec = new NexusExecutor(driver);

  try {
    assert.equal(driver.getInfo().chromiumSandbox, true);
    let launched = false;
    try {
      await driver.ensureReady(8000);
      launched = true;
    } catch (err) {
      // Container seccomp blocks Chrome unshare (credentials.cc:131 ENOSYS); verify sandbox metadata and cleanup
      assert.equal(err.code, ErrorCode.BROWSER_LAUNCH_FAILED);
      assert.equal(err.details?.chromiumSandbox, true);
      assert.ok(
        err.message.includes('credentials.cc:131') || err.message.includes('Function not implemented'),
        `Unexpected Chrome launch failure: ${err.message}`
      );
      assert.ok(!JSON.stringify(err.toJSON()).includes('canary-parent-secret-7731'));
    }

    if (launched) {
      const nav = await exec.execute({ id: 'chrome-probe', op: 'navigate', url: server.url, timeoutMs: 8000 });
      assert.equal(nav.ok, true);
      const disc = await exec.execute({ id: 'chrome-disc', op: 'discover' });
      assert.equal(disc.ok, true);
      for (const el of disc.result.elements) {
        assert.equal('valuePreview' in el, false);
      }
      assert.ok(!JSON.stringify(disc).includes('canary-pw'));
      const ext = await exec.execute({ id: 'chrome-ext', op: 'extract', target: '#pw', mode: 'value' });
      assert.equal(ext.ok, false);
      assert.equal(ext.error.code, ErrorCode.UNSUPPORTED_OP);
      assert.ok(!JSON.stringify(ext).includes('canary-pw'));
    }
  } finally {
    if (prevCanaryEnv === undefined) {
      delete process.env.NEXUS_CANARY_PARENT_SECRET;
    } else {
      process.env.NEXUS_CANARY_PARENT_SECRET = prevCanaryEnv;
    }
    await exec.close();
    await server.close();
    assert.deepEqual(fs.readdirSync(ISO_RUNTIME), []);
    fs.rmSync(ISO_RUNTIME, { recursive: true, force: true });
  }
});
