// Ports the fold / preview cases of hopper-core `changelog_trim.rs` and of
// desktop `versions::tests` (Shown::of, fold_row's wording), so the two apps
// decide the same way.
import test from 'node:test';
import assert from 'node:assert/strict';
import {
  isShort, textLines, preview, previewBlocks, hasVisibleText, visibleText, decodeEntities,
  modeOf, modeOfMarkdown, builds, cutLines, foldLabel, CLIP_OVER, PREVIEW_LINES,
} from '../src/lib/changelogTrim.js';

const lines = (n) => Array.from({ length: n }, (_, i) => `- line ${i}`).join('\n');

test('a few short lines are short and a long changelog is not', () => {
  assert.ok(isShort(''));
  assert.ok(isShort('- Fix a crash\n- Add an option'));
  // Rules and blank lines don't count towards the lines (a heading does).
  assert.ok(isShort('## Changes\n\n---\n\n- a\n- b\n- c\n- d\n- e'));
  assert.equal(textLines('- a\n\n- b\n---\n'), 2);
  const seven = Array.from({ length: 7 }, (_, i) => `- line ${i}\n`).join('');
  assert.ok(!isShort(seven));
  // Few lines, but a wall of text.
  assert.ok(!isShort('word '.repeat(150)));
});

test('the character limit counts bytes, as desktop does', () => {
  // 200 three-byte characters: 200 chars but 600 bytes is the limit, 201 is over.
  assert.ok(isShort('€'.repeat(200)));
  assert.ok(!isShort('€'.repeat(201)));
});

test('a preview cuts between top-level lines and keeps nested ones', () => {
  const md = '## Changes\n\n- one\n  - (cherry picked from commit a1)\n- two\n  - (cherry picked from commit b2)\n  - more\n- three\n- four';
  assert.equal(preview(md, 4), '## Changes\n\n- one\n  - (cherry picked from commit a1)\n- two\n  - (cherry picked from commit b2)\n  - more');
  // Short enough: all of it, without trailing blank lines.
  assert.equal(preview('- a\n- b\n\n\n', 10), '- a\n- b');
  assert.equal(preview('', 5), '');
});

test('a preview never stops inside a code fence', () => {
  const md = '- a\n- b\n```\nline 1\nline 2\n\nline 3\n```\n- c';
  assert.equal(preview(md, 3), '- a\n- b\n```\nline 1\nline 2\n\nline 3\n```');
  // A fence left open (text that ends inside one) is closed.
  assert.equal(preview('- a\n```\nx\ny', 2), '- a\n```\nx\ny\n```');
});

test('parsed blocks preview at a block that is not nested', () => {
  const b = (k, d) => ({ k, d, s: [{ t: 'x' }] });
  const blocks = [b('h'), b('li', 0), b('li', 1), b('li', 0), b('li', 1), b('li', 1), b('li', 0)];
  // 4 asked for: the heading, a bullet, its nested one and the next bullet; that bullet's nested ones stay with it.
  assert.equal(previewBlocks(blocks, 4).length, 6);
  assert.equal(previewBlocks(blocks, 100).length, 7);
  assert.deepEqual(previewBlocks([], 3), []);
  // A code block is one block: a cut never lands inside it.
  const code = [b('p'), { k: 'code', s: [{ t: 'a\nb\nc' }] }, b('p')];
  assert.equal(previewBlocks(code, 2).length, 2);
});

test('empty looking changelogs have no text', () => {
  for (const raw of [
    '', '<p></p>', '<p>&nbsp;</p>', '<br/>', '\n\n', '<!-- -->', '<p> </p><br>', '#', '---', '* ',
    '*No changelog for this version.*', '<p><i>No changelog for this version.</i></p>',
  ]) assert.ok(!hasVisibleText(raw), JSON.stringify(raw));
});

test('real text is visible', () => {
  for (const raw of ['Fixed a crash', '<p>Fixed</p>', '## Fixes\n- a', 'a < b', '<img src=x> text']) assert.ok(hasVisibleText(raw), JSON.stringify(raw));
});

test('visible text reads tags, entities and spacing like desktop', () => {
  assert.equal(visibleText('<p>Fixed&nbsp;a  crash</p>'), 'Fixed a crash');
  assert.equal(visibleText('<ul><li>a</li><li>b</li></ul>'), 'a\nb');
  assert.equal(visibleText('x<!-- hidden -->y'), 'xy');
  assert.equal(decodeEntities('caf&eacute; &#x41;&#66; &bogus; & &amp;'), 'café AB &bogus; & &');
  assert.equal(decodeEntities('&constructor;&toString;'), '&constructor;&toString;');
});

test('which mode a card shows in', () => {
  const long = lines(60);
  // The newest shows a preview of a long changelog, the others fold.
  assert.equal(modeOfMarkdown(true, long), 'preview');
  assert.equal(modeOfMarkdown(false, long), 'folded');
  // A medium changelog is whole on the newest card, folded on the rest.
  const medium = lines(25);
  assert.equal(modeOfMarkdown(true, medium), 'whole');
  assert.equal(modeOfMarkdown(false, medium), 'folded');
  // The preview starts just past CLIP_OVER lines.
  assert.equal(modeOfMarkdown(true, lines(CLIP_OVER)), 'whole');
  assert.equal(modeOfMarkdown(true, lines(CLIP_OVER + 1)), 'preview');
  // Short and empty ones are shown whole everywhere.
  for (const first of [true, false]) {
    assert.equal(modeOfMarkdown(first, '- a\n- b'), 'whole');
    assert.equal(modeOfMarkdown(first, ''), 'whole');
    assert.equal(modeOfMarkdown(first, '<p>&nbsp;</p>'), 'whole');
  }
  // From the numbers a server gives for parsed blocks.
  assert.equal(modeOf(false, 40, false), 'folded');
  assert.equal(modeOf(false, 3, true), 'whole');
  assert.equal(modeOf(true, 0, true), 'whole');
});

test('what a mode builds and cuts', () => {
  assert.ok(!builds('folded', false));
  assert.ok(builds('folded', true));
  assert.ok(builds('preview', false));
  assert.ok(builds('whole', false));
  assert.equal(cutLines('preview', false), PREVIEW_LINES);
  assert.equal(cutLines('preview', true), null);
  assert.equal(cutLines('folded', true), null);
  assert.equal(cutLines('whole', false), null);
});

test('the row says what desktop says', () => {
  assert.equal(foldLabel('preview', false, 62), 'Show all 62 lines');
  assert.equal(foldLabel('preview', true, 62), 'Show fewer lines');
  assert.equal(foldLabel('folded', false, 62), 'Show changelog · 62 lines');
  assert.equal(foldLabel('folded', true, 62), 'Hide changelog');
  assert.equal(foldLabel('folded', false, 1), 'Show changelog · 1 line');
});
