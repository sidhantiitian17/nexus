#!/usr/bin/env node
// Stands in for the person on a machine that is thrown away after the tests
// (the gate container). It is not part of the program: the program accepts a
// signature only from the key whose public half root has put in /etc/nexus,
// and `init` needs root to put it there.
//
//   init <key file> <user>   as root: new key pair, private half for <user>
//   sign <code>              as that user: signs the waiting permission
//
// Never run `init` on a real machine: whoever can read the key file can then
// approve everything. It refuses where an approver already exists.
import crypto from 'node:crypto';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const DIR = '/etc/nexus';
const fail = (why) => {
  console.error(`test-approver: ${why}`);
  process.exit(1);
};
const rawPublic = (key) =>
  crypto.createPublicKey(key).export({ type: 'spki', format: 'der' }).subarray(-32);
const keyId = (pub) =>
  `human-${crypto.createHash('sha256').update(pub).digest('hex').slice(0, 16)}`;

function init(file, user) {
  if (process.env.NEXUS_DISPOSABLE_MACHINE !== '1') {
    fail('set NEXUS_DISPOSABLE_MACHINE=1, and only on a machine that is one');
  }
  if (fs.existsSync(DIR)) fail(`${DIR} already exists; this machine has a real approver`);
  const { privateKey } = crypto.generateKeyPairSync('ed25519');
  const pub = rawPublic(privateKey);
  fs.mkdirSync(DIR, { mode: 0o755 });
  fs.writeFileSync(
    path.join(DIR, 'approver.pub'),
    JSON.stringify({ keyId: keyId(pub), publicKey: pub.toString('hex') }),
    { mode: 0o644, flag: 'wx' },
  );
  fs.writeFileSync(file, privateKey.export({ type: 'pkcs8', format: 'pem' }), {
    mode: 0o600,
    flag: 'wx',
  });
  execFileSync('chown', [user, file]);
}

// The bytes of human_approval/bundle_request.rs, written a second time on
// purpose: a silent change of the format breaks the tests that use this.
const u64 = (n) => {
  const b = Buffer.alloc(8);
  b.writeBigUInt64BE(BigInt(n));
  return b;
};
const bytes = (b) => Buffer.concat([Buffer.from('b'), u64(b.length), b]);

function sign(code) {
  if (!/^[0-9a-f]{8}$/.test(code)) fail('bad code');
  const key = crypto.createPrivateKey(fs.readFileSync(process.env.NEXUS_TEST_APPROVER_KEY));
  const base = path.join(os.userInfo().homedir, '.nexus/approvals');
  const name = `bundle-${code}.json`;
  const asked = JSON.parse(fs.readFileSync(path.join(base, 'pending', name), 'utf8'));
  const at = Math.floor(Date.now() / 1000);
  const manifest = crypto.createHash('sha256').update(JSON.stringify(asked.manifest)).digest();
  const message = Buffer.concat([
    bytes(Buffer.from('nexus.bundle.approval.v1')),
    bytes(Buffer.from(asked.store)),
    bytes(manifest),
    Buffer.from('u'),
    u64(at),
  ]);
  const human = {
    store: asked.store,
    keyId: keyId(rawPublic(key)),
    signature: crypto.sign(null, message, key).toString('hex'),
  };
  fs.mkdirSync(path.join(base, 'signed'), { recursive: true, mode: 0o700 });
  fs.writeFileSync(path.join(base, 'signed', name), JSON.stringify({ approvedUnix: at, human }), {
    mode: 0o600,
  });
}

const [cmd, ...args] = process.argv.slice(2);
if (cmd === 'init' && args.length === 2) init(...args);
else if (cmd === 'sign' && args.length === 1) sign(args[0]);
else fail('usage: test-approver.mjs init <key file> <user> | sign <code>');
