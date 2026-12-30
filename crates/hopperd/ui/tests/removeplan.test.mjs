// The same cases as hopper-core/src/removal.rs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { plan, newChange, joinChange, banner, nameList, cantLoad, wontStart, spareLine, fixLabels, needLine, removedText } from '../src/lib/removeplan.js';

// Ars and Artifacts need Curios; Jade needs nothing.
const curios = { needs: [{ file: 'ars', any: ['curios'] }, { file: 'artifacts', any: ['curios'] }], uses: [] };
const on = (...files) => (f) => (files.includes(f) ? 'on' : 'no');

test('a second jar that meets the need keeps it off the list', () => {
  const g = { needs: [{ file: 'user', any: ['a', 'b'] }], uses: [] };
  assert.deepEqual(plan(g, ['a']).need, []);
  assert.deepEqual(plan(g, ['a', 'b']).need, ['user']);
});

test('only libraries nothing else needs are offered', () => {
  const g = { needs: [], uses: [['big', 'lib-a'], ['lib-a', 'lib-deep'], ['big', 'shared'], ['other', 'shared']] };
  assert.deepEqual(plan(g, ['big']).spare, ['lib-a']);
  assert.deepEqual(plan(g, ['big', 'other']).spare, ['lib-a', 'shared']);
  // lib-deep shows once lib-a, which needs it, goes too.
  assert.deepEqual(plan(g, ['big', 'lib-a']).spare, ['lib-deep']);
  assert.deepEqual(plan(g, ['lib-deep']).spare, []);
});

test('a library a staying mod still needs is kept', () => {
  const g = { needs: [{ file: 'addon', any: ['maid'] }], uses: [['addon', 'maid'], ['addon', 'addon-lib']] };
  const p = plan(g, ['maid']);
  assert.deepEqual(p.need, ['addon']);
  assert.deepEqual(p.spare, []);
  assert.deepEqual(plan(g, ['maid', 'addon']).spare, ['addon-lib']);
});

test('removing a mod others need shows them, and clears when it is back', () => {
  const c = newChange('removed', ['curios'], curios, {});
  const b = banner(c, on('ars', 'artifacts', 'jade'));
  assert.deepEqual(b.need, ['ars', 'artifacts']);
  assert.deepEqual(b.gone, ['curios']);
  const back = banner(c, on('ars', 'artifacts', 'jade', 'curios'));
  assert.deepEqual([back.need, back.spare], [[], []]);
});

test('a needer removed too leaves the banner', () => {
  const c = newChange('removed', ['curios'], curios, {});
  assert.deepEqual(banner(c, on('artifacts')).need, ['artifacts']);
  assert.deepEqual(banner(c, on()).need, []);
});

test('a second removal joins the banner and shows it again', () => {
  let c = newChange('removed', ['curios'], curios, { curios: 'Curios API' });
  c.dismissed = true;
  c = joinChange(c, ['geckolib'], { needs: [{ file: 'jade', any: ['geckolib'] }], uses: [] }, { geckolib: 'GeckoLib' });
  assert.equal(c.dismissed, false);
  const b = banner(c, on('ars', 'artifacts', 'jade'));
  assert.deepEqual(b.need, ['ars', 'artifacts', 'jade']);
  assert.deepEqual(b.gone, ['curios', 'geckolib']);
});

test('nothing needing it means no banner', () => {
  const b = banner(newChange('removed', ['jade'], curios, {}), on('ars', 'artifacts'));
  assert.deepEqual([b.need, b.spare], [[], []]);
});

test('spare libraries are offered after a removal but not a switch-off', () => {
  const g = { needs: [], uses: [['big', 'lib']] };
  assert.deepEqual(banner(newChange('removed', ['big'], g, {}), on('lib')).spare, ['lib']);
  assert.deepEqual(banner(newChange('off', ['big'], g, {}), on('lib')).spare, []);
});

test("a mod of the pack's is never offered but still reported", () => {
  const g = { needs: [{ file: 'needy', any: ['big'] }], uses: [['big', 'content'], ['big', 'lib'], ['needy', 'big']] };
  const b = banner(newChange('removed', ['big'], g, {}), on('content', 'lib', 'needy'), (f) => f === 'content' || f === 'needy');
  assert.deepEqual([b.spare, b.need], [['lib'], ['needy']]);
});

test('a removal put back turned off is a switch-off from then on', () => {
  // B was off when it was removed; Put it back restores it off. Ars still can't load.
  const g = { needs: [{ file: 'ars', any: ['b'] }], uses: [] };
  const c = newChange('removed', ['b'], g, {});
  const gone = banner(c, on('ars'));
  assert.deepEqual([gone.kind, gone.need], ['removed', ['ars']]);
  const off = banner(c, (f) => ({ ars: 'on', b: 'off' })[f] || 'no');
  assert.deepEqual([off.kind, off.need, off.gone, off.spare], ['off', ['ars'], ['b'], []]);
  assert.deepEqual(banner(c, on('ars', 'b')).need, []);
});

test('the words', () => {
  assert.equal(needLine(2, 1), '2 mods need it.');
  assert.equal(needLine(1, 3), '1 mod needs them.');
  assert.equal(nameList(['Ars Nouveau', 'Artifacts', 'Jade']), 'Ars Nouveau, Artifacts and 1 more');
  assert.equal(nameList(['A', 'B']), 'A and B');
  assert.equal(cantLoad(3, ['Curios API']), "3 mods can't load without Curios API.");
  assert.equal(cantLoad(1, ['A', 'B', 'C', 'D']), "1 mod can't load without A, B and 2 more.");
  assert.equal(wontStart(['Ars Nouveau', 'Artifacts']), "Ars Nouveau and Artifacts. The server won't start with them on.");
  assert.equal(wontStart(['Ars Nouveau']), "Ars Nouveau. The server won't start with it on.");
  assert.equal(spareLine(['GeckoLib']), 'Nothing else needs GeckoLib now.');
  assert.equal(spareLine(['A', 'B']), 'Nothing else needs 2 libraries now.');
  assert.deepEqual(fixLabels('removed', 1, 3), ['Put it back', 'Remove those too']);
  assert.deepEqual(fixLabels('removed', 2, 1), ['Put them back', 'Remove it too']);
  assert.deepEqual(fixLabels('off', 1, 2), ['Turn it back on', 'Turn those off too']);
  assert.equal(removedText(['Jade']), 'Removed Jade');
  assert.equal(removedText(['a', 'b', 'c']), 'Removed 3 mods');
});
