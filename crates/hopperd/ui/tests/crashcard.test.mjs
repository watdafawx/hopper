import test from 'node:test';
import assert from 'node:assert/strict';
import { stopAt, SERVER_LABELS, whileWhat, tickerEnd, passing, changeText, sureWhy, offLabel, removedText, withGaps, openable } from '../src/lib/crashcard.js';

test('the stop marker sits in the middle of its stage column', () => {
  assert.equal(stopAt('Java', SERVER_LABELS), 10);
  assert.equal(stopAt('Loading mods', SERVER_LABELS), 50);
  assert.equal(stopAt('Running', SERVER_LABELS), 90);
});

test('a crash in a running server is "while running"', () => {
  assert.equal(whileWhat('world'), 'while running');
  assert.equal(whileWhat('mods'), 'while starting');
});

test('the ticker ends on what Hopper can say', () => {
  assert.equal(tickerEnd({ case: 'sure', suspect: { name: 'Hephaestus' } }), 'Stopped: Hephaestus');
  assert.equal(tickerEnd({ case: 'narrowed', candidates: [{ name: 'A' }, { name: 'B' }, { name: 'C' }] }), 'One of 3 mods');
  assert.equal(tickerEnd({ case: 'narrowed', candidates: [{ name: 'A' }] }), 'Stopped: A?');
  assert.equal(tickerEnd({ case: 'unsure' }), "A mod Hopper can't name");
  assert.equal(tickerEnd({ case: 'unsure' }, undefined, true), 'Stopped: out of memory');
});

test('the ticker shows the same few names every time', () => {
  const names = Array.from({ length: 100 }, (_, i) => `Mod ${i}`);
  const a = passing(names);
  assert.equal(a.length, 7);
  assert.deepEqual(a, passing(names));
  assert.deepEqual(passing(['A', 'A', 'B']), ['A', 'B']);
});

test('changes read as plain sentences', () => {
  assert.equal(changeText({ kind: 'updated', name: 'Hephaestus', from: '1.0.20', to: '1.0.21' }), 'Hephaestus updated (1.0.20 → 1.0.21)');
  assert.equal(changeText({ kind: 'added', name: 'X', from: '', to: '2' }), 'X added (2)');
  assert.equal(changeText({ kind: 'removed', name: 'X', from: '1', to: '' }), 'X removed');
  assert.equal(changeText({ kind: 'turned_off', name: 'X' }), 'X turned off');
});

test('"we are sure" says why in one line', () => {
  const ev = (check, yes) => ({ check, yes, title: '', text: '' });
  const both = { evidence: [ev('first_to_fail', true), ev('names_one', true)], verdict: { suspect: { why: 'Because.' } } };
  assert.equal(sureWhy(both), 'Its own error came first and names only this mod.');
  const one = { evidence: [ev('first_to_fail', true), ev('names_one', false)], verdict: { suspect: { why: 'Because.' } } };
  assert.equal(sureWhy(one), 'Because.');
});

test('turning off names the add-ons that go with it', () => {
  assert.equal(offLabel({ name: 'Hephaestus', add_ons: [{}, {}] }), 'Turn off Hephaestus and its 2 add-ons');
  assert.equal(offLabel({ name: 'Hephaestus', add_ons: [{}] }), 'Turn off Hephaestus and its add-on');
  assert.equal(offLabel({ name: 'Hephaestus', add_ons: [] }), 'Turn off Hephaestus');
  assert.equal(offLabel({ name: 'Hephaestus', add_ons: [{}, {}] }, true), 'Turn off it and its 2 add-ons');
});

test('the mods that need it go with it, add-ons counted in', () => {
  assert.equal(offLabel({ name: 'Polymorph+', add_ons: [], needed_by: [{}, {}] }), 'Turn off Polymorph+ and the 2 mods that need it');
  assert.equal(offLabel({ name: 'Polymorph+', add_ons: [], needed_by: [{}] }), 'Turn off Polymorph+ and the mod that needs it');
  assert.equal(offLabel({ name: 'Hephaestus', add_ons: [{}], needed_by: [{}] }), 'Turn off Hephaestus and the 2 mods that need it');
});

test('a mod removed since the crash says so instead of a button', () => {
  assert.equal(removedText({ name: 'Hephaestus', now: 'on' }), null);
  assert.equal(removedText({ name: 'Hephaestus', now: 'off' }), null);
  assert.equal(removedText({ name: 'Hephaestus', now: 'gone' }), 'Hephaestus was removed since the crash');
  assert.equal(removedText({ name: 'Hephaestus', now: 'gone', gone_since: Date.UTC(2026, 11, 18, 12) / 1000 }), 'Hephaestus was removed on 18 Dec');
});

test('lines that are not next to each other get a gap between them', () => {
  const out = withGaps([{ number: 10 }, { number: 11 }, { number: 40 }]);
  assert.deepEqual(out.map((l) => l.gap || l.number), [10, 11, true, 40]);
});

test('only plain text opens in the editor', () => {
  assert.equal(openable('logs/latest.log'), true);
  assert.equal(openable('logs/2026-12-17-6.log.gz'), false);
  assert.equal(openable(''), false);
});
