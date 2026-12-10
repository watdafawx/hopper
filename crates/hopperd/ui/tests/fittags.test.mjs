import test from 'node:test';
import assert from 'node:assert/strict';
import { fitCount } from '../src/lib/fitTags.js';

test('everything fits: all shown, no room kept for +n', () => {
  assert.equal(fitCount([30, 70, 100], 100, 20), 3);
  assert.equal(fitCount([], 50, 20), 0);
});

test('tags that do not fit fold from the end, +n keeps its room', () => {
  assert.equal(fitCount([30, 70, 100], 99, 20), 2);
  assert.equal(fitCount([30, 70, 100], 90, 20), 1);
});

test('a tag is shown whole or folded, never a sliver', () => {
  assert.equal(fitCount([40, 80], 50, 20), 0);
  assert.equal(fitCount([10, 80], 50, 20), 1);
});
