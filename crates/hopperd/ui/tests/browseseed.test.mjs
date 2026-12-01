import test from 'node:test';
import assert from 'node:assert/strict';
import { seedBrowse, takeBrowseSeed, installedWithNeeds } from '../src/lib/browse.js';

test('the Browse seed is taken once', () => {
  seedBrowse('paxi');
  assert.equal(takeBrowseSeed(), 'paxi');
  assert.equal(takeBrowseSeed(), '');
});

test('the install toast counts what came along', () => {
  assert.equal(installedWithNeeds('Sodium', 0), null);
  assert.equal(installedWithNeeds('Sodium', 1), null);
  assert.equal(installedWithNeeds('Sodium', 2), 'Installed Sodium and 1 it needs.');
  assert.equal(installedWithNeeds('Create', 5), 'Installed Create and 4 it needs.');
});
