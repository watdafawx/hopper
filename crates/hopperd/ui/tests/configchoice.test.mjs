import test from 'node:test';
import assert from 'node:assert/strict';
import { CUSTOM, choiceOptions } from '../src/lib/configchoice.js';

const e = { choices: ['CHAT', 'LOG'], default_value: 'LOG' };
const labels = (x, v) => choiceOptions(x, v).map((o) => o.label);

test('the listed values, the default marked, then Custom', () => {
  assert.deepEqual(labels(e, 'CHAT'), ['CHAT', 'LOG · default', 'Custom…']);
  assert.equal(choiceOptions(e, 'CHAT').at(-1).value, CUSTOM);
});

test('a value outside the list shows as typed', () => {
  assert.deepEqual(labels(e, 'my Value'), ['CHAT', 'LOG · default', 'my Value', 'Custom…']);
  assert.deepEqual(labels(e, ''), ['CHAT', 'LOG · default', '(empty)', 'Custom…']);
});

test('an older panel that only sends allowed', () => {
  assert.deepEqual(labels({ allowed: ['A', 'B'] }, 'A'), ['A', 'B', 'Custom…']);
});
