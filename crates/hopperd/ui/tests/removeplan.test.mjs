// The same cases as hopper-core/src/removal.rs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { plan, tickAll, needHeading, serverIntro, removeLabel } from '../src/lib/removeplan.js';

// top -> mid -> maid, and kitchen -> maid.
const chain = {
  needs: [{ file: 'kitchen', any: ['maid'] }, { file: 'mid', any: ['maid'] }, { file: 'top', any: ['mid'] }],
  uses: [['kitchen', 'maid'], ['mid', 'maid'], ['top', 'mid']],
};
const set = (...v) => new Set(v);

test('a tick brings in what needs it and unticking takes it out', () => {
  assert.deepEqual(plan(chain, ['maid'], set()).need, ['kitchen', 'mid']);
  assert.deepEqual(plan(chain, ['maid'], set('mid')).need, ['kitchen', 'mid', 'top']);
  assert.deepEqual(plan(chain, ['maid'], set('mid', 'top')).ticked, set('mid', 'top'));
  assert.deepEqual(plan(chain, ['maid'], set('top')).ticked, set());
  assert.deepEqual(tickAll(chain, ['maid'], set()), set('kitchen', 'mid', 'top'));
});

test('a second jar that meets the need keeps it off the list', () => {
  const g = { needs: [{ file: 'user', any: ['a', 'b'] }], uses: [] };
  assert.deepEqual(plan(g, ['a'], set()).need, []);
  assert.deepEqual(plan(g, ['a', 'b'], set()).need, ['user']);
});

test('only libraries nothing else needs are offered', () => {
  const g = { needs: [], uses: [['big', 'lib-a'], ['lib-a', 'lib-deep'], ['big', 'shared'], ['other', 'shared']] };
  assert.deepEqual(plan(g, ['big'], set()).spare, ['lib-a']);
  assert.deepEqual(plan(g, ['big'], set('lib-a')).spare, ['lib-a', 'lib-deep']);
  assert.deepEqual(plan(g, ['big'], set('lib-deep')).ticked, set());
  assert.deepEqual(plan(g, ['big', 'other'], set()).spare, ['lib-a', 'shared']);
});

test('the words', () => {
  assert.equal(serverIntro(1), "It goes to the server's backups. You can undo this from Mods › History.");
  assert.equal(needHeading(2, 1, false), "These mods need it. The server won't start if they stay.");
  assert.equal(needHeading(1, 2, false), "This mod needs them. The server won't start if it stays.");
  assert.equal(removeLabel(1), 'Remove');
  assert.equal(removeLabel(3), 'Remove 3 mods');
});
