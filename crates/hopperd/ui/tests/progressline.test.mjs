import test from 'node:test';
import assert from 'node:assert/strict';
import { progressLine } from '../src/lib/format.js';

const said = (s) => {
  const l = progressLine(s);
  return l && [l.text, l.time, l.tone];
};
const start = { kind: 'start', label: 'Loading 212 mods', elapsed_secs: 32, left_secs: null, percent: 46 };
const stop = { kind: 'stop', label: 'Saving players', elapsed_secs: 4, percent: 20 };

test('a start says what it does and how long is left', () => {
  assert.deepEqual(said({ state: 'starting', progress: start }), ['Loading 212 mods', '32s so far', 'start']);
  assert.deepEqual(said({ state: 'starting', progress: { ...start, left_secs: 200 } }), ['Loading 212 mods', 'about 3m 20s left', 'start']);
  assert.deepEqual(said({ state: 'starting', progress: { ...start, slow: true } }), ['Loading 212 mods', 'taking longer than usual', 'stop']);
});

test('a stuck start says for how long', () => {
  const stuck = { headline: 'survival looks stuck while loading mods (no progress for 4 min, CPU idle)' };
  assert.deepEqual(said({ state: 'starting', progress: start, stuck }), ['Loading 212 mods', 'no progress for 4 min', 'stop']);
});

test('a stop that goes quiet says when Hopper ends it', () => {
  assert.deepEqual(said({ state: 'stopping', progress: stop }), ['Saving players', '4s so far', 'stop']);
  const hung = { ...stop, stuck: true, short: 'Quiet for 45s', ends_in_secs: 75 };
  assert.deepEqual(said({ state: 'stopping', progress: hung }), ['Nothing has happened for a while', 'Hopper ends Java in 1m 15s', 'bad']);
  assert.equal(said({ state: 'stopping', progress: { ...hung, ends_in_secs: null } })[1], 'Quiet for 45s');
});

test('without progress it still says it is starting or stopping, and nothing while it runs', () => {
  assert.deepEqual(said({ state: 'stopping' }), ['Stopping…', '', 'stop']);
  assert.deepEqual(said({ state: 'starting' }), ['Starting…', '', 'start']);
  assert.equal(progressLine({ state: 'running' }), null);
  assert.equal(progressLine(undefined), null);
});
