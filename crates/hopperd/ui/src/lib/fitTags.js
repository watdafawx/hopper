// How many whole tags fit in `width`. `ends` are each tag's right edge (px from the row's left),
// in order. When some don't fit, a "+n" chip of `chipW` needs room after the last shown tag.
export function fitCount(ends, width, chipW, gap = 4) {
  if (!ends.length || ends[ends.length - 1] <= width) return ends.length;
  let k = ends.length;
  while (k > 0 && ends[k - 1] + gap + chipW > width) k--;
  return k;
}

// Svelte action for the tag row: a tag is shown whole or folded into the row's `.fold` chip ("+n").
// Hidden tags keep their place (visibility), so the row's width doesn't change and can't flip-flop.
export function fitTags(node) {
  const more = node.querySelector(':scope > .fold');
  function run() {
    const box = node.getBoundingClientRect();
    const x0 = box.left;
    const edge = (el) => el.getBoundingClientRect().right - x0;
    const tags = [...node.children].filter((c) => c !== more).sort((a, b) => edge(a) - edge(b));
    for (const t of tags) t.style.visibility = '';
    more.style.visibility = 'hidden';
    const width = box.width;
    const ends = tags.map(edge);
    if (!tags.length || ends[ends.length - 1] <= width) return;
    const names = (from) => tags.slice(from).map((t) => t.textContent.trim()).join(', ');
    more.textContent = `+${tags.length}`;
    const k = fitCount(ends, width, more.getBoundingClientRect().width);
    more.textContent = `+${tags.length - k}`;
    more.title = names(k);
    for (const t of tags.slice(k)) t.style.visibility = 'hidden';
    const left = k ? ends[k - 1] + 4 : 0;
    more.style.left = `${left}px`;
    if (left + more.getBoundingClientRect().width <= width) more.style.visibility = '';
  }
  const ro = new ResizeObserver(run);
  ro.observe(node);
  const mo = new MutationObserver(run);
  mo.observe(node, { childList: true });
  run();
  return { destroy() { ro.disconnect(); mo.disconnect(); } };
}
