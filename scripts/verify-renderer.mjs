import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { chromium } from 'playwright-core';
import { inspectLinuxRendererSandbox } from '../worker/ops.js';

const HOST_CHROME_PATH = '/opt/google/chrome/chrome';
const INSTALLED_SUPERVISOR_PATH = '/opt/nexus-host/worker/supervisor.js';
const DEFAULT_SAFE_PATH = '/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin';

const SANDBOX_TABLE_LABEL_ALLOWLIST = new Set([
  'SUID Sandbox',
  'Namespace Sandbox',
  'PID namespaces',
  'Network namespaces',
  'Seccomp-BPF sandbox',
  'Seccomp-BPF sandbox supports TSYNC',
  'Yama LSM Enforcing',
  'Layer 1 Sandbox',
]);

const SANDBOX_STATUS_ALLOWLIST = new Set(['Yes', 'No', 'Namespace', 'SUID', 'None']);

function createPrivateShortDirs() {
  const root = fs.mkdtempSync('/tmp/nxv-');
  fs.chmodSync(root, 0o700);
  const dirs = {
    root,
    home: path.join(root, 'h'),
    tmp: path.join(root, 't'),
    xdgConfig: path.join(root, 'c'),
    xdgCache: path.join(root, 'k'),
    xdgData: path.join(root, 'd'),
  };
  for (const dirPath of Object.values(dirs)) {
    fs.mkdirSync(dirPath, { recursive: true, mode: 0o700 });
    fs.chmodSync(dirPath, 0o700);
  }
  return dirs;
}

function buildSanitizedEnv(dirs) {
  return {
    PATH: DEFAULT_SAFE_PATH,
    LANG: 'C.UTF-8',
    LC_ALL: 'C.UTF-8',
    TZ: 'UTC',
    HOME: dirs.home,
    TMPDIR: dirs.tmp,
    XDG_CONFIG_HOME: dirs.xdgConfig,
    XDG_CACHE_HOME: dirs.xdgCache,
    XDG_DATA_HOME: dirs.xdgData,
  };
}

function readProcStatusFields(pid) {
  if (!Number.isInteger(pid) || pid <= 0) {
    return { seccomp: null, seccompFilters: null, noNewPrivs: null, ppid: null };
  }
  let seccomp = null;
  let seccompFilters = null;
  let noNewPrivs = null;
  let ppid = null;

  try {
    const status = fs.readFileSync(`/proc/${pid}/status`, 'utf8');
    const seccompMatch = /^Seccomp:\s*(\d+)/m.exec(status);
    const filtersMatch = /^Seccomp_filters:\s*(\d+)/m.exec(status);
    const nnpMatch = /^NoNewPrivs:\s*(\d+)/m.exec(status);
    seccomp = seccompMatch ? Number(seccompMatch[1]) : null;
    seccompFilters = filtersMatch ? Number(filtersMatch[1]) : null;
    noNewPrivs = nnpMatch ? Number(nnpMatch[1]) : null;
  } catch {
    // Process may have exited
  }

  try {
    const stat = fs.readFileSync(`/proc/${pid}/stat`, 'utf8');
    const rparen = stat.lastIndexOf(')');
    if (rparen !== -1) {
      const rest = stat.slice(rparen + 2).split(' ');
      const parsedPpid = Number(rest[1]);
      if (Number.isInteger(parsedPpid)) {
        ppid = parsedPpid;
      }
    }
  } catch {
    // Process may have exited
  }

  return { seccomp, seccompFilters, noNewPrivs, ppid };
}

function listProcChildren(parentPid) {
  const children = [];
  if (!Number.isInteger(parentPid) || parentPid <= 0) return children;
  try {
    for (const name of fs.readdirSync('/proc')) {
      if (!/^\d+$/.test(name)) continue;
      const pid = Number(name);
      try {
        const stat = fs.readFileSync(`/proc/${name}/stat`, 'utf8');
        const rparen = stat.lastIndexOf(')');
        if (rparen === -1) continue;
        const ppid = Number(stat.slice(rparen + 2).split(' ')[1]);
        if (ppid === parentPid) {
          children.push(pid);
        }
      } catch {
        // Ignore exited processes
      }
    }
  } catch {
    // Ignore /proc read errors
  }
  return children.sort((a, b) => a - b);
}

async function readChromeSandboxReport(page) {
  await page.goto('chrome://sandbox', { waitUntil: 'domcontentloaded', timeout: 10000 });
  const raw = await page.evaluate(() => {
    const bodyText = (document.body?.innerText || '').replace(/\s+/g, ' ').trim();
    const rows = Array.from(document.querySelectorAll('table tr')).map((tr) => {
      const cells = Array.from(tr.querySelectorAll('th, td')).map((c) => c.textContent.trim());
      return { label: cells[0] || '', status: cells[1] || '' };
    });
    return { bodyText, rows };
  });

  const normalized = raw.bodyText.toLowerCase();
  const notAdequatelySandboxed = normalized.includes('not adequately sandboxed');
  const adequatelySandboxed =
    !notAdequatelySandboxed && normalized.includes('you are adequately sandboxed');

  let verificationPhrase = 'unmatched';
  if (adequatelySandboxed) {
    verificationPhrase = 'You are adequately sandboxed.';
  } else if (notAdequatelySandboxed) {
    verificationPhrase = 'You are NOT adequately sandboxed.';
  }

  const table = [];
  const labelBools = {};
  for (const row of raw.rows) {
    if (!SANDBOX_TABLE_LABEL_ALLOWLIST.has(row.label)) continue;
    const status = SANDBOX_STATUS_ALLOWLIST.has(row.status) ? row.status : 'Unknown';
    table.push({ label: row.label, status });
    if (status === 'Yes' || status === 'No') {
      labelBools[row.label] = status === 'Yes';
    }
  }

  return {
    adequatelySandboxed,
    notAdequatelySandboxed,
    verificationPhrase,
    booleans: labelBools,
    table,
  };
}

function pickBoundedSupervisorStatus(parsed, expectedOp) {
  if (!parsed || typeof parsed !== 'object') {
    return { ok: false, op: expectedOp, errorCode: 'INVALID_REPLY' };
  }
  const res = parsed.result && typeof parsed.result === 'object' ? parsed.result : {};
  const boundedResult = {};
  for (const [k, v] of Object.entries(res)) {
    if (typeof v === 'boolean' || (typeof v === 'number' && Number.isFinite(v))) {
      boundedResult[k] = v;
    }
  }
  return {
    ok: Boolean(parsed.ok),
    id: parsed.id === 'host' ? 'host' : 'unexpected',
    op: parsed.op === expectedOp ? expectedOp : 'unexpected',
    errorCode: typeof parsed.error?.code === 'string' ? parsed.error.code : null,
    result: boundedResult,
  };
}

function runInstalledSupervisor(op, cleanEnv, timeoutMs = 45000) {
  return new Promise((resolve) => {
    const child = spawn(process.execPath, [INSTALLED_SUPERVISOR_PATH, '--grant', op], {
      env: cleanEnv,
      stdio: ['pipe', 'pipe', 'ignore'],
    });

    const chunks = [];
    let bytes = 0;
    let settled = false;

    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      try { child.kill('SIGKILL'); } catch {}
      resolve({ ok: false, op, errorCode: 'TIMEOUT', exitCode: null });
    }, timeoutMs);

    child.stdout.on('data', (chunk) => {
      bytes += chunk.byteLength;
      if (bytes <= 65536) {
        chunks.push(chunk);
      }
    });

    child.on('error', () => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve({ ok: false, op, errorCode: 'SPAWN_FAILED', exitCode: null });
    });

    child.on('close', (code) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      try {
        const parsed = JSON.parse(Buffer.concat(chunks).toString('utf8'));
        resolve({ ...pickBoundedSupervisorStatus(parsed, op), exitCode: code });
      } catch {
        resolve({ ok: false, op, errorCode: 'PARSE_FAILED', exitCode: code });
      }
    });

    child.stdin.end(`${JSON.stringify({ id: 'host', op })}\n`);
  });
}

async function main() {
  const dirs = createPrivateShortDirs();
  const sanitizedEnv = buildSanitizedEnv(dirs);

  let browser = null;
  let context = null;
  let cdp = null;

  try {
    browser = await chromium.launch({
      executablePath: HOST_CHROME_PATH,
      chromiumSandbox: true,
      headless: true,
      env: sanitizedEnv,
      args: [
        '--no-first-run',
        '--no-default-browser-check',
        '--disable-background-networking',
        '--disable-sync',
      ],
    });

    context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
    const page = await context.newPage();

    const chromeSandbox = await readChromeSandboxReport(page);

    cdp = await browser.newBrowserCDPSession();
    const sysInfo = await cdp.send('SystemInfo.getProcessInfo');
    const procList = Array.isArray(sysInfo?.processInfo) ? sysInfo.processInfo : [];

    const browserProc = procList.find((p) => p && p.type === 'browser' && Number.isInteger(p.id) && p.id > 0);
    const rendererProcs = procList.filter((p) => p && p.type === 'renderer' && Number.isInteger(p.id) && p.id > 0);

    const browserPid = browserProc ? browserProc.id : 0;
    const browserProcInfo = browserPid
      ? {
          pid: browserPid,
          ...readProcStatusFields(browserPid),
          children: listProcChildren(browserPid),
        }
      : null;

    const rendererProcInfos = rendererProcs.map((p) => ({
      pid: p.id,
      ...readProcStatusFields(p.id),
      children: listProcChildren(p.id),
    }));

    const opsComparison = inspectLinuxRendererSandbox(browserPid);
    const comparisonMatch =
      opsComparison.rendererCount === rendererProcInfos.length &&
      opsComparison.sandboxedRenderers === opsComparison.rendererCount &&
      opsComparison.minSeccompMode === 2 &&
      opsComparison.minNoNewPrivs === 1 &&
      opsComparison.minSeccompFilters >= 1;

    await cdp.detach().catch(() => {});
    cdp = null;
    await context.close().catch(() => {});
    context = null;
    await browser.close().catch(() => {});
    browser = null;

    const cleanSupervisorEnv = {
      PATH: DEFAULT_SAFE_PATH,
      LANG: 'C.UTF-8',
      LC_ALL: 'C.UTF-8',
      TZ: 'UTC',
      HOME: dirs.home,
      TMPDIR: dirs.tmp,
    };

    const supervisorSandboxProbe = await runInstalledSupervisor('sandboxProbe', cleanSupervisorEnv);
    let supervisorFixtureReplay = null;
    if (supervisorSandboxProbe.ok) {
      supervisorFixtureReplay = await runInstalledSupervisor('fixtureReplay', cleanSupervisorEnv);
    }

    const passed =
      chromeSandbox.adequatelySandboxed &&
      comparisonMatch &&
      supervisorSandboxProbe.ok &&
      Boolean(supervisorFixtureReplay?.ok);

    console.log(
      JSON.stringify(
        {
          passed,
          chromeSandbox,
          systemInfo: {
            browser: browserProcInfo,
            renderers: rendererProcInfos,
          },
          opsComparison,
          comparisonMatch,
          supervisor: {
            sandboxProbe: supervisorSandboxProbe,
            fixtureReplay: supervisorFixtureReplay,
          },
        },
        null,
        2
      )
    );

    process.exitCode = passed ? 0 : 1;
  } finally {
    if (cdp) await cdp.detach().catch(() => {});
    if (context) await context.close().catch(() => {});
    if (browser) await browser.close().catch(() => {});
    fs.rmSync(dirs.root, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error(JSON.stringify({ passed: false, error: err?.name || 'Error' }));
  process.exit(1);
});
