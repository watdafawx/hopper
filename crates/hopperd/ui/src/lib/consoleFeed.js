// The console's lines as the page keeps them: every line becomes one small
// entry the moment it arrives (its kind worked out once, a number that
// stays with it), the list is capped, and only a tail of it is ever put in
// the page. Plain functions, so they run under node's test runner too.

/** Most lines the page keeps per console (older ones are dropped). */
export const FEED_MAX = 5000;

/**
 * How a console line reads: 'e' error, 'w' warning, 'f' a stack frame
 * (counted with the errors, as desktop's "Errors and warnings only"),
 * 'h' Hopper's own notes, 'j' joins and leaves, 'c' chat, '' plain.
 * (server_control.rs / hopper-core logs.rs)
 */
export function kind(line) {
  if (/\[Hopper\]/.test(line)) return 'h';
  if (/ERROR|FATAL|Exception/.test(line)) return 'e';
  if (/WARN/.test(line)) return 'w';
  if (/^\s+at |^\s*Caused by:|^\s*\.\.\. \d+ more/.test(line)) return 'f';
  if (/ (joined|left) the game/.test(line)) return 'j';
  if (/<[^>]+> /.test(line)) return 'c';
  return '';
}

/**
 * How far a re-read window of lines moved: the fewest lines `old` lost from
 * its top so that what is left starts `now`. `old.length` when they share
 * nothing (a new run). Keys then stay with their lines (desktop's
 * line_select::shift).
 */
export function shift(old, now) {
  if (!old.length) return 0;
  for (let k = 0; k < old.length; k++) {
    const rest = old.length - k;
    if (rest > now.length) continue;
    // Cheap checks first: the first and last kept lines.
    if (old[k] !== now[0] || old[old.length - 1] !== now[rest - 1]) continue;
    let same = true;
    for (let i = 1; i < rest - 1; i++) {
      if (old[k + i] !== now[i]) {
        same = false;
        break;
      }
    }
    if (same) return k;
  }
  return old.length;
}

/**
 * The kept lines: `items` of { text, k, key } (key = the line's number,
 * counted from 0 and never reused) and `next`, the number the next line
 * gets. A class on purpose: Svelte leaves class instances alone, where a
 * plain object or array in `$state` would be wrapped in a proxy that
 * watches every one of thousands of entries.
 */
export class Feed {
  constructor(items, next) {
    this.items = items;
    this.next = next;
  }
}

/**
 * `feed` with `lines` added at the end, or, with `reset`, replaced by them
 * (a new run, or the first read after a reconnect: when they overlap what
 * was there, the numbers stay with their lines). Keeps the last `max`.
 * Returns `feed` itself when nothing changed.
 */
export function ingest(feed, lines, reset = false, max = FEED_MAX) {
  if (!lines.length && !(reset && feed?.items.length)) return feed || new Feed([], 0);
  let base = 0;
  let kept = [];
  if (feed) {
    if (reset) {
      const old = feed.items;
      const s = old.length ? shift(old.map((e) => e.text), lines) : 0;
      base = s < old.length ? old[s].key : feed.next;
    } else {
      base = feed.next;
      kept = feed.items;
    }
  }
  const from = Math.max(0, lines.length - max);
  const add = new Array(lines.length - from);
  for (let i = from; i < lines.length; i++) add[i - from] = { text: lines[i], k: kind(lines[i]), key: base + i };
  let items = kept.length ? kept.concat(add) : add;
  if (items.length > max) items = items.slice(items.length - max);
  return new Feed(items, base + lines.length);
}

/** Does this line pass the filter chip? (the page's chips: all, e, w, j, c) */
function passes(filter, k) {
  return (
    filter === 'all' ||
    (filter === 'e' && (k === 'e' || k === 'f')) ||
    (filter === 'w' && (k === 'w' || k === 'e' || k === 'f')) ||
    (filter === 'j' && k === 'j') ||
    (filter === 'c' && k === 'c')
  );
}

/** One pass over the lines: the ones that pass `filter` and `query`, and
 * how many errors and warnings there are in all. */
export function view(items, filter, query) {
  const q = (query || '').trim().toLowerCase();
  const rows = [];
  let e = 0;
  let w = 0;
  for (let i = 0; i < items.length; i++) {
    const it = items[i];
    if (it.k === 'e') e++;
    else if (it.k === 'w') w++;
    if (passes(filter, it.k) && (!q || it.text.toLowerCase().includes(q))) rows.push(it);
  }
  return { rows, e, w };
}

/** The last `limit` rows (all of them when there are fewer). */
export function tail(rows, limit) {
  return rows.length > limit ? rows.slice(rows.length - limit) : rows;
}

/**
 * Lines that arrive while the page isn't drawing (tab hidden, or several
 * in one frame) wait here and go in together. `take` hands them over.
 */
export class Pending {
  constructor(max = FEED_MAX) {
    this.max = max;
    this.by = new Map();
  }
  get size() {
    return this.by.size;
  }
  /** Adds a console message ({ server, lines, reset }). */
  add(msg) {
    let p = this.by.get(msg.server);
    if (!p || msg.reset) {
      p = { reset: !!msg.reset, lines: [] };
      this.by.set(msg.server, p);
    }
    for (const l of msg.lines) p.lines.push(l);
    // Never more than the feed would keep anyway.
    if (p.lines.length > this.max * 2) p.lines = p.lines.slice(p.lines.length - this.max);
  }
  /** [[server, { reset, lines }]...] and empties it. */
  take() {
    const all = [...this.by];
    this.by.clear();
    return all;
  }
}
