import test from 'node:test';
import assert from 'node:assert/strict';
import { twiceOf, olderOf, stopTitle, noteText, clientOnOf, briefNames } from '../src/lib/modsnotes.js';

const m = (project_id, file, extra = {}) => ({ project_id, file, name: `mod ${project_id}`, source: 'curseforge', enabled: true, ...extra });
const dup = (extra = {}) => ({ name: 'CC: Tweaked', note: 'CC: Tweaked is in twice. Only 1.120.2 loads; the other copy does nothing.', files: ['cc-1.120.2.jar', 'cc-1.113.1.jar'], loads: '1.120.2', problem: false, removable: [], ...extra });

test('the notice list is what the server worked out, nothing guessed from the rows', () => {
  // Same project id on two rows: the old guess flagged it; the server's rule says nothing.
  assert.deepEqual(twiceOf({ mods: [m('1', 'a-1.jar'), m('1', 'a-2.jar')] }), []);
  assert.deepEqual(twiceOf({ duplicates: [dup()] }).map((d) => d.name), ['CC: Tweaked']);
  assert.deepEqual(twiceOf(null), []);
});

test('only copies the server marked removable are offered, each once', () => {
  assert.deepEqual(olderOf([dup()]), []);
  const d = dup({ removable: ['cc-1.113.1.jar'] });
  assert.deepEqual(olderOf([d, d]).map((x) => x.file), ['cc-1.113.1.jar']);
});

test('one mod shows the desktop sentence, several show names', () => {
  assert.deepEqual(noteText([dup()]), { title: 'CC: Tweaked is in twice', subject: 'Only 1.120.2 loads; the other copy does nothing.' });
  assert.deepEqual(noteText([dup(), dup({ name: 'B' })]), { title: '2 mods are in twice', subject: 'Only the highest version of each loads; the other copies do nothing.' });
  assert.equal(stopTitle(1), "1 mod is in twice: the game won't start with both");
  assert.equal(stopTitle(2), "2 mods are in twice: the game won't start with both");
});

test('client-only mods that are on are counted', () => {
  assert.equal(clientOnOf([m('1', 'a', { side: 'client' }), m('2', 'b', { side: 'client', enabled: false }), m('3', 'c', { side: 'both' })]), 1);
});

test('names: three listed, more fold into a count, repeats once', () => {
  assert.equal(briefNames(['A', 'B', 'A', 'C']), 'A, B, C');
  assert.equal(briefNames(['A', 'B', 'C', 'D', 'E']), 'A, B and 3 more');
  assert.equal(briefNames(['', 'A']), 'A');
});
