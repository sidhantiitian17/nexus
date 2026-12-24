// The sample shop with real React, in a folder of its own, for the builder tests.
import { spawn } from 'node:child_process';
import { cpSync, mkdtempSync, rmSync, statSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const built = (kind) => {
  const file = path.join(root, 'native/target', kind, 'nexus');
  return { file, at: statSync(file, { throwIfNoEntry: false })?.mtimeMs ?? 0 };
};
// The later build: an old one would test old code.
export const nexus = process.env.NEXUS_BIN
  || [built('debug'), built('release')].sort((a, b) => b.at - a.at)[0].file;

export function shop(t) {
  const home = mkdtempSync(path.join(tmpdir(), 'nexus-build-'));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const dir = path.join(home, 'shop');
  cpSync(path.join(root, 'examples/react-shop'), dir, { recursive: true });
  for (const p of ['react', 'react-dom', 'scheduler']) {
    cpSync(path.join(root, 'node_modules', p), path.join(dir, 'node_modules', p), { recursive: true });
  }
  return { home, dir, env: { ...process.env, HOME: home, NEXUS_HOME: path.join(home, '.nexus') } };
}

export async function open(t, { dir, env }) {
  const app = spawn(nexus, ['build', dir, '--no-open'], { env, stdio: ['ignore', 'pipe', 'inherit'] });
  t.after(() => app.kill('SIGKILL'));
  for await (const line of createInterface({ input: app.stdout })) {
    if (line.startsWith('http://')) return { app, link: line };
  }
  throw new Error('nexus build did not start');
}
