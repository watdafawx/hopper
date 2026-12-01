import test from 'node:test';
import assert from 'node:assert/strict';
import { crashCloseKey } from '../src/lib/crashkey.js';

const a = { when: 100, source: 'crash-reports/crash-1.txt' };

test('the same crash gives the same key', () => {
  assert.equal(crashCloseKey('s1', a), crashCloseKey('s1', { ...a }));
  assert.equal(crashCloseKey('s1', { when: 100, source: 'crash-reports\\crash-1.txt' }), crashCloseKey('s1', a));
});

test('a new crash, or another server, gives another key', () => {
  assert.notEqual(crashCloseKey('s1', { when: 200, source: 'crash-reports/crash-2.txt' }), crashCloseKey('s1', a));
  assert.notEqual(crashCloseKey('s1', { ...a, when: 101 }), crashCloseKey('s1', a));
  assert.notEqual(crashCloseKey('s2', a), crashCloseKey('s1', a));
});

test('no crash has no key (clearing the reports resets it)', () => {
  assert.equal(crashCloseKey('s1', null), '');
});
