import assert from 'node:assert/strict';
import test from 'node:test';
import { ErrorCode } from '../src/errors.js';
import { isSensitiveField } from '../src/security.js';
import { MockBrowserDriver } from '../src/driver-mock.js';
import { NexusExecutor } from '../src/executor.js';

test('error contract: PLAIN_FILL_SENSITIVE_FIELD is a stable code', () => {
  assert.equal(ErrorCode.PLAIN_FILL_SENSITIVE_FIELD, 'PLAIN_FILL_SENSITIVE_FIELD');
});

test('error contract: sensitive-field predicate matches native engine rules', () => {
  assert.equal(isSensitiveField({ type: 'password' }), true);
  assert.equal(isSensitiveField({ type: 'PASSWORD' }), true);
  assert.equal(isSensitiveField({ type: 'text', autocomplete: 'current-password' }), true);
  assert.equal(isSensitiveField({ type: 'text', autocomplete: 'section-a new-password' }), true);
  assert.equal(isSensitiveField({ type: 'text', autocomplete: 'one-time-code' }), true);
  assert.equal(isSensitiveField({ type: 'text', autocomplete: 'username' }), false);
  assert.equal(isSensitiveField({ type: 'email' }), false);
  assert.equal(isSensitiveField({}), false);
  assert.equal(isSensitiveField(null), false);
});

test('error contract: JS plain fill refuses a sensitive field, value-free', async () => {
  const driver = new MockBrowserDriver();
  const executor = new NexusExecutor(driver);
  await executor.execute({ op: 'navigate', url: 'https://example.com/login' });
  const el = {
    selector: '#password', tag: 'input', type: 'password', role: 'textbox',
    id: 'password', label: 'Password', value: '', text: '', visible: true,
    disabled: false, interactive: true, connected: true,
  };
  driver.elements.set('#password', el);
  const res = await executor.execute({ op: 'fill', target: '#password', value: 'hunter2-secret' });
  assert.equal(res.ok, false);
  assert.equal(res.error.code, 'PLAIN_FILL_SENSITIVE_FIELD');
  assert.ok(!JSON.stringify(res).includes('hunter2-secret'), 'error must be value-free');
  assert.notEqual(el.value, 'hunter2-secret');
  await executor.execute({ op: 'exit' });
});
