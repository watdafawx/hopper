import test from 'node:test';
import assert from 'node:assert/strict';
import { powerButtons } from '../src/lib/powerButtons.js';

/** [says Stop, main works, restart works, kill works] */
const on = (server, o) => {
  const p = powerButtons(server, o);
  return [p.stops, !p.main, !p.restart, !p.kill];
};

test('all three say why they are off', () => {
  assert.deepEqual(on({ state: 'stopped' }), [false, true, false, false]);
  assert.deepEqual(on({ state: 'crashed' }), [false, true, false, false]);
  assert.deepEqual(on({ state: 'running' }), [true, true, true, true]);
  assert.deepEqual(on({ state: 'starting', progress: { kind: 'start' } }), [true, true, false, true]);
  assert.deepEqual(on({ state: 'stopping', progress: { kind: 'stop', stuck: true } }), [true, false, false, true]);
  assert.equal(powerButtons({ state: 'stopped' }, { blocked: 'Moved away' }).main, 'Moved away');
  assert.deepEqual(on({ state: 'running' }, { cant: 'Your account can only look.' }), [true, false, false, false]);
});
