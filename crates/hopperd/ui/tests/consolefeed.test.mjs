import test from 'node:test';
import assert from 'node:assert/strict';
import { Feed, FEED_MAX, ingest, view, tail, shift, kind, Pending } from '../src/lib/consoleFeed.js';

const texts = (f) => f.items.map((e) => e.text);

test('lines get a kind once and numbers that never repeat', () => {
  let f = ingest(undefined, ['a', '[x] ERROR boom', 'b']);
  assert.deepEqual(f.items.map((e) => [e.key, e.k]), [[0, ''], [1, 'e'], [2, '']]);
  f = ingest(f, ['c']);
  assert.equal(f.next, 4);
  assert.equal(f.items[3].key, 3);
  assert.equal(kind('Steve joined the game'.replace('Steve', ' Steve')), 'j');
});

test('the feed keeps only the last max lines, numbers stay with them', () => {
  let f = new Feed([], 0);
  for (let i = 0; i < 30; i++) f = ingest(f, [`l${i}`], false, 10);
  assert.equal(f.items.length, 10);
  assert.equal(f.items[0].text, 'l20');
  assert.equal(f.items[0].key, 20);
  assert.equal(f.next, 30);
  // One huge batch: only its tail is turned into entries.
  f = ingest(f, Array.from({ length: 50 }, (_, i) => `b${i}`), false, 10);
  assert.equal(f.items.length, 10);
  assert.equal(f.items[0].text, 'b40');
  assert.equal(f.items[0].key, 70);
  assert.equal(f.next, 80);
});

test('a reset that overlaps keeps the numbers; one that does not carries on', () => {
  let f = ingest(undefined, ['a', 'b', 'c', 'd']);
  f = ingest(f, ['c', 'd', 'e'], true);
  assert.deepEqual(f.items.map((e) => [e.text, e.key]), [['c', 2], ['d', 3], ['e', 4]]);
  assert.equal(f.next, 5);
  f = ingest(f, ['x', 'y'], true);
  assert.deepEqual(f.items.map((e) => [e.text, e.key]), [['x', 5], ['y', 6]]);
});

test('nothing new returns the same feed; first call returns an empty one', () => {
  const f = ingest(undefined, ['a']);
  assert.equal(ingest(f, []), f);
  assert.equal(ingest(undefined, []).items.length, 0);
});

test('shift finds how far a window moved', () => {
  assert.equal(shift(['a', 'b', 'c'], ['b', 'c', 'd']), 1);
  assert.equal(shift(['a', 'b'], ['x', 'y']), 2);
  assert.equal(shift([], ['x']), 0);
});

test('view filters, searches and counts in one pass', () => {
  const f = ingest(undefined, ['hi', 'WARN a', 'ERROR b', '  at x.y(Z)', '<Steve> hello']);
  const all = view(f.items, 'all', '');
  assert.equal(all.rows.length, 5);
  assert.deepEqual([all.e, all.w], [1, 1]);
  assert.equal(view(f.items, 'w', '').rows.length, 3);
  assert.equal(view(f.items, 'c', '').rows.length, 1);
  assert.equal(view(f.items, 'all', ' HELLO ').rows.length, 1);
});

test('tail takes the end, and the same list when it is short', () => {
  const rows = [1, 2, 3, 4];
  assert.deepEqual(tail(rows, 2), [3, 4]);
  assert.equal(tail(rows, 9), rows);
});

test('pending lines join per server, a reset starts over, and the size is capped', () => {
  const p = new Pending(5);
  p.add({ server: 's', lines: ['a', 'b'], reset: false });
  p.add({ server: 's', lines: ['c'], reset: false });
  p.add({ server: 't', lines: ['z'], reset: true });
  assert.equal(p.size, 2);
  p.add({ server: 's', lines: ['r'], reset: true });
  const all = Object.fromEntries(p.take());
  assert.deepEqual(all.s, { reset: true, lines: ['r'] });
  assert.equal(p.size, 0);
  for (let i = 0; i < 100; i++) p.add({ server: 's', lines: [`${i}`], reset: false });
  assert.ok(p.take()[0][1].lines.length <= 10);
});

test('a flood of lines stays within the cap', () => {
  let f;
  for (let i = 0; i < 300; i++) f = ingest(f, Array.from({ length: 1000 }, (_, j) => `line ${i * 1000 + j}`));
  assert.equal(f.items.length, FEED_MAX);
  assert.equal(f.next, 300000);
  assert.equal(texts(f)[FEED_MAX - 1], 'line 299999');
});
