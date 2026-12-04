// Ports desktop `lazy_rows` tests: only the rows in view (and a few either
// side) are built, and short lists are built whole.
import test from 'node:test';
import assert from 'node:assert/strict';
import { windowRows, LONG } from '../src/lib/windowing.js';

test('short lists are built whole', () => {
  assert.equal(windowRows(LONG - 1, 50, 0, 600), null);
  assert.notEqual(windowRows(LONG, 50, 0, 600), null);
  // A row height that is not known yet builds whole rather than guess.
  assert.equal(windowRows(1000, 0, 0, 600), null);
  assert.equal(windowRows(1000, NaN, 0, 600), null);
});

test('only the rows in view and a few either side are built', () => {
  const w = windowRows(1000, 50, 5000, 600, 2);
  // Rows 100..112 are in view; two spare each side.
  assert.equal(w.start, 98);
  assert.equal(w.end, 114);
  assert.equal(w.top, 98 * 50);
  assert.equal(w.bottom, (1000 - 114) * 50);
  // The spacers and the built rows add up to the whole list.
  assert.equal(w.top + (w.end - w.start) * 50 + w.bottom, 1000 * 50);
});

test('the top and the end of the list', () => {
  const top = windowRows(1000, 50, 0, 600, 2);
  assert.equal(top.start, 0);
  assert.equal(top.top, 0);
  const end = windowRows(1000, 50, 1000 * 50 - 600, 600, 2);
  assert.equal(end.end, 1000);
  assert.equal(end.bottom, 0);
  // Scrolled past the end (a list that just got shorter): still a valid range.
  const past = windowRows(200, 50, 999999, 600, 2);
  assert.ok(past.start <= past.end && past.end === 200 && past.bottom === 0);
  assert.equal(past.top + (past.end - past.start) * 50 + past.bottom, 200 * 50);
});
