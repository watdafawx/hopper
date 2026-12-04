// A long list of same-height rows builds only the rows on screen, as Hopper
// desktop's `lazy_rows.rs` does (there for the per-frame cost of every row;
// here for the cost of creating them all when the list opens). A list shorter
// than LONG is built whole, so the short ones never change.

/** Rows from which a list is windowed (desktop's `lazy_rows::LONG` is 60;
 * the browser builds a row for less, so the web UI starts later). */
export const LONG = 150;

/**
 * Which rows to build for a list of `n` rows `rowH` px tall, in a box
 * `viewH` px tall scrolled to `scrollTop`, with `spare` rows on each side.
 * `top` / `bottom` are the heights of the empty space standing in for the
 * rows before and after, so the scrollbar is the whole list's.
 * `null` when the list is short enough to build whole.
 */
export function windowRows(n, rowH, scrollTop, viewH, spare = 8) {
  if (n < LONG || !(rowH > 0)) return null;
  const first = Math.max(0, Math.floor(scrollTop / rowH) - spare);
  const last = Math.min(n, Math.ceil((scrollTop + viewH) / rowH) + spare);
  const start = Math.min(first, Math.max(0, n - 1));
  const end = Math.max(start, last);
  return { start, end, top: start * rowH, bottom: (n - end) * rowH };
}
