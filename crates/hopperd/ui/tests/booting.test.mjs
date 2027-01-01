import test from 'node:test';
import assert from 'node:assert/strict';
import { booting, busyWord } from '../src/lib/format.js';

test('a start and either half of a restart count as coming up', () => {
  assert.equal(booting({ state: 'starting' }), true);
  assert.equal(booting({ state: 'stopping', progress: { restarting: true } }), true);
  assert.equal(booting({ state: 'stopping', progress: { restarting: false } }), false);
  assert.equal(booting({ state: 'running' }), false);
});

test('the Configs notice says starting, running or nothing', () => {
  assert.equal(busyWord({ state: 'starting' }), 'starting');
  assert.equal(busyWord({ state: 'stopping', progress: { restarting: true } }), 'starting');
  assert.equal(busyWord({ state: 'running' }), 'running');
  assert.equal(busyWord({ state: 'stopped' }), '');
});
