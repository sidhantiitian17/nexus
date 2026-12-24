#!/usr/bin/env node
// Stands in for the person on a machine that is thrown away after the tests
// (the gate container). It is not part of the program: the program accepts a
// signature only from the key whose public half root has put in /etc/nexus,
// and `init` needs root to put it there.
//
//   init <key file> <user>   as root: new key pair, private half for <user>
//   sign <kind> <code>       as that user: signs the waiting bundle, payment or yes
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

// The bytes of human_approval/{bundle_request,payment_request,standing}.rs, written a second time on
// purpose: a silent change of the format breaks the tests that use this.
const u64 = (n) => {
  const b = Buffer.alloc(8);
  b.writeBigUInt64BE(BigInt(n));
  return b;
};
const bytes = (v) => {
  const b = Buffer.from(v);
  return Buffer.concat([Buffer.from('b'), u64(b.length), b]);
};
const num = (n) => Buffer.concat([Buffer.from('u'), u64(n)]);
const sha256 = (s) => crypto.createHash('sha256').update(s).digest();

function sign(kind, code) {
  if (!['bundle', 'payment', 'yes'].includes(kind) || !/^[0-9a-f]{8}$/.test(code)) fail('bad code');
  const key = crypto.createPrivateKey(fs.readFileSync(process.env.NEXUS_TEST_APPROVER_KEY));
  const base = path.join(os.userInfo().homedir, '.nexus/approvals');
  const name = `${kind}-${code}.json`;
  const asked = JSON.parse(fs.readFileSync(path.join(base, 'pending', name), 'utf8'));
  const at = Math.floor(Date.now() / 1000);
  const put = (...parts) => crypto.sign(null, Buffer.concat(parts), key).toString('hex');
  const id = keyId(rawPublic(key));
  let answer;
  if (kind === 'bundle') {
    const signature = put(
      bytes('nexus.bundle.approval.v1'),
      bytes(asked.store),
      bytes(sha256(JSON.stringify(asked.manifest))),
      num(at),
    );
    answer = { approvedUnix: at, human: { store: asked.store, keyId: id, signature } };
  } else if (kind === 'yes') {
    const signature = put(
      bytes('nexus.standing.approval.v1'),
      bytes(asked.home),
      bytes(sha256(JSON.stringify(asked.what))),
      num(at),
    );
    answer = { approvedUnix: at, keyId: id, signature };
  } else {
    const { what, action, revision, bundle, ttlSecs } = asked.what;
    if (what !== 'pay') fail('only payments');
    const body = { v: 1, op: 'pay', ...action };
    const sorted = Object.fromEntries(Object.entries(body).sort(([x], [y]) => (x < y ? -1 : 1)));
    const mandateId = `pay-${crypto.randomBytes(16).toString('hex')}`;
    const expiresUnix = at + ttlSecs;
    const signature = put(
      bytes('nexus.payment.approval.v1'),
      bytes(asked.journal),
      bytes(mandateId),
      bytes(sha256(JSON.stringify(sorted)).toString('hex')),
      num(revision),
      num(expiresUnix),
      bytes(bundle),
    );
    answer = { mandateId, expiresUnix, keyId: id, signature };
  }
  fs.mkdirSync(path.join(base, 'signed'), { recursive: true, mode: 0o700 });
  fs.writeFileSync(path.join(base, 'signed', name), JSON.stringify(answer), {
    mode: 0o600,
  });
}

const [cmd, ...args] = process.argv.slice(2);
if (cmd === 'init' && args.length === 2) init(...args);
else if (cmd === 'sign' && args.length === 2) sign(...args);
else fail('usage: test-approver.mjs init <key file> <user> | sign <kind> <code>');
