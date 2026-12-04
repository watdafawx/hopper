// How a changelog in a list of versions shows: whole, folded behind a
// "Show changelog" row, or a preview with a "Show all" row. The same rules,
// numbers and wording as Hopper desktop (hopper-core `changelog_trim.rs`,
// `versions::Shown` / `fold_row`); keep them in step, and the tests in
// tests/changelogtrim.test.mjs port that file's cases.

/** A changelog this short is shown whole in a list of versions. */
export const SHORT_LINES = 6;
/** The same for the characters: a few very long lines are not short. */
export const SHORT_CHARS = 600;
/** The newest version's changelog is shown whole up to this many lines; a
 * longer one shows its first PREVIEW_LINES and a "Show all" row. */
export const CLIP_OVER = 30;
export const PREVIEW_LINES = 20;
/** What a version with no notes says; never counts as text. */
export const NO_CHANGELOG = 'No changelog for this version.';

const ENTITIES = {
  amp: '&', lt: '<', gt: '>', quot: '"', apos: "'", '#39': "'",
  nbsp: ' ', ensp: ' ', emsp: ' ', thinsp: ' ', hairsp: ' ', numsp: ' ', puncsp: ' ', emsp13: ' ', emsp14: ' ',
  rsquo: "'", lsquo: "'", ldquo: '"', rdquo: '"', mdash: '—', ndash: '–', hellip: '…', middot: '·', bull: '•',
  copy: '©', trade: '™', rarr: '→', larr: '←', deg: '°', times: '×', szlig: 'ß',
};
const MARKS = {
  acute: ['aeiouyAEIOUY', 'áéíóúýÁÉÍÓÚÝ'],
  grave: ['aeiouAEIOU', 'àèìòùÀÈÌÒÙ'],
  circ: ['aeiouAEIOU', 'âêîôûÂÊÎÔÛ'],
  uml: ['aeiouyAEIOU', 'äëïöüÿÄËÏÖÜ'],
  tilde: ['anoANO', 'ãñõÃÑÕ'],
  cedil: ['cC', 'çÇ'],
  ring: ['aA', 'åÅ'],
};

function accented(ent) {
  const key = ent.slice(1);
  if (!ent || !Object.hasOwn(MARKS, key)) return null;
  const m = MARKS[key];
  const i = m[0].indexOf(ent[0]);
  return i < 0 ? null : m[1][i];
}

function codePoint(n) {
  return Number.isInteger(n) && n >= 0 && n <= 0x10ffff && !(n >= 0xd800 && n <= 0xdfff) ? String.fromCodePoint(n) : null;
}

/** `&amp;`, `&nbsp;`, `&#39;` and `&#x27;` as the characters they stand for. */
export function decodeEntities(s) {
  if (!s.includes('&')) return s;
  let out = '';
  let rest = s;
  for (let i = rest.indexOf('&'); i >= 0; i = rest.indexOf('&')) {
    out += rest.slice(0, i);
    rest = rest.slice(i);
    const end = rest.slice(0, 10).indexOf(';');
    if (end < 0) {
      out += '&';
      rest = rest.slice(1);
      continue;
    }
    const ent = rest.slice(1, end);
    let ch = Object.hasOwn(ENTITIES, ent) ? ENTITIES[ent] : accented(ent);
    if (ch == null && /^#x[0-9a-f]+$/i.test(ent)) ch = codePoint(parseInt(ent.slice(2), 16));
    else if (ch == null && /^#[0-9]+$/.test(ent)) ch = codePoint(parseInt(ent.slice(1), 10));
    if (ch == null) {
      out += '&';
      rest = rest.slice(1);
    } else {
      out += ch;
      rest = rest.slice(end + 1);
    }
  }
  return out + rest;
}

const BLOCK_TAGS = new Set(['br', 'p', 'div', 'li', 'ul', 'ol', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'tr', 'hr', 'pre', 'blockquote']);
const MARKUP_ONLY = /^[#\-*_=>`|~\\ +:]*$/;

/** What a reader would see of a changelog: tags, comments, entities
 * (`&nbsp;`), markdown marks alone on a line (`#`, `---`, `*`) and extra
 * whitespace gone. Empty when nothing would be read, and for the "No
 * changelog" placeholder. */
export function visibleText(raw) {
  let text = '';
  let rest = raw || '';
  for (let i = rest.indexOf('<'); i >= 0; i = rest.indexOf('<')) {
    text += rest.slice(0, i);
    rest = rest.slice(i);
    if (rest.startsWith('<!--')) {
      const e = rest.indexOf('-->', 4);
      rest = e < 0 ? '' : rest.slice(e + 3);
      continue;
    }
    // A real tag starts with a letter, `/` or `!`; a lone `<` is text.
    const isTag = /^[A-Za-z/!]/.test(rest.slice(1, 2));
    const e = rest.indexOf('>');
    if (isTag && e >= 0) {
      const name = rest.slice(1, e).replace(/^\/+/, '').split(/[^A-Za-z0-9]/)[0];
      text += BLOCK_TAGS.has(name.toLowerCase()) ? '\n' : ' ';
      rest = rest.slice(e + 1);
    } else {
      text += '<';
      rest = rest.slice(1);
    }
  }
  text += rest;
  text = decodeEntities(text).replace(/[ ​﻿]/g, ' ');
  const lines = text
    .split(/\r?\n/)
    .map((l) => l.split(/\s+/).filter(Boolean).join(' '))
    .filter((l) => !MARKUP_ONLY.test(l));
  const out = lines.join('\n');
  return out.replace(/^[*_\s]+|[*_\s]+$/g, '') === NO_CHANGELOG ? '' : out;
}

/** Whether a changelog has anything to read. */
export const hasVisibleText = (raw) => visibleText(raw) !== '';

/** Lines of a changelog that are more than markup ("---", "#"). */
export function textLines(raw) {
  const t = visibleText(raw);
  return t ? t.split('\n').length : 0;
}

const bytes = (s) => new TextEncoder().encode(s || '').length;

/** Whether a changelog is short enough to show whole (see SHORT_LINES). */
export const isShort = (raw) => textLines(raw) <= SHORT_LINES && bytes(raw) <= SHORT_CHARS;

/** The start of a markdown changelog: about `max` lines, cut where a new
 * top-level line begins (an indented line belongs to the bullet above it) and
 * never inside a code fence (one still open at the cut is closed). */
export function preview(md, max) {
  const all = (md || '').split(/\r?\n/);
  if (all.at(-1) === '') all.pop();
  const out = [];
  let count = 0;
  let fence = false;
  for (const line of all) {
    const t = line.trimStart();
    const blank = t === '';
    if (!blank && count >= max && !fence && t.length === line.length) break;
    if (t.startsWith('```') || t.startsWith('~~~')) fence = !fence;
    if (!blank) count++;
    out.push(line);
  }
  while (out.length && out.at(-1).trim() === '') out.pop();
  let s = out.join('\n');
  if (fence) s += '\n```';
  return s;
}

/** The same cut for a changelog that arrives as hopper-core's parsed blocks
 * (`k`: p, h, li, ol, hr, code, row, video; a list item's `d` is its depth):
 * about `max` blocks, cut where a block that is not nested begins. A code
 * block is one block, so a cut never lands inside one. */
export function previewBlocks(blocks, max) {
  const out = [];
  for (const b of blocks || []) {
    const nested = (b.k === 'li' || b.k === 'ol') && (b.d || 0) > 0;
    if (out.length >= max && !nested) break;
    out.push(b);
  }
  return out;
}

/** How a card shows its changelog: `whole`, `folded` (nothing but a row until
 * opened) or `preview` (the first lines and a row to show the rest). `first`
 * is the newest card; `lines` the lines a reader would count and `short`
 * whether it is short (a changelog with no lines is `whole`). */
export function modeOf(first, lines, short) {
  if (!lines) return 'whole';
  if (first) return lines > CLIP_OVER ? 'preview' : 'whole';
  return short ? 'whole' : 'folded';
}

/** `modeOf` for markdown text. */
export const modeOfMarkdown = (first, md) => modeOf(first, textLines(md), isShort(md));

/** What a card needs from its markdown, read once (a pass over the text):
 * how many lines a reader counts and how it shows. */
export function cardInfo(first, md) {
  const lines = textLines(md);
  return { lines, mode: modeOf(first, lines, lines <= SHORT_LINES && bytes(md) <= SHORT_CHARS) };
}

/** Whether the changelog text is built at all (`open` is the card's toggle). */
export const builds = (mode, open) => mode !== 'folded' || open;

/** How many lines to build: the preview's while it is shut, else all. */
export const cutLines = (mode, open) => (mode === 'preview' && !open ? PREVIEW_LINES : null);

/** The row that opens and closes a long changelog. */
export function foldLabel(mode, open, lines) {
  const n = `${lines} line${lines === 1 ? '' : 's'}`;
  if (mode === 'preview') return open ? 'Show fewer lines' : `Show all ${n}`;
  return open ? 'Hide changelog' : `Show changelog · ${n}`;
}
