// What the Mods tab's notices read from a server's mods list, as desktop's
// (addons_extra.rs): the same mod in twice and client-only mods turned on.
// Pure, so the Mods tab and the page's notices on other tabs agree.

/**
 * The mods in twice worth saying, as the server worked them out with the
 * desktop's code (install::duplicates): which copy loads, and nothing at all
 * for a mod the pack ships twice on purpose. Each is { name, note, files,
 * loads, problem, removable }.
 */
export const twiceOf = (data) => (Array.isArray(data?.duplicates) ? data.duplicates : []);

/** The copies the notice may offer to remove: never one the pack lists, never the one that loads. */
export function olderOf(twice) {
  const seen = new Set();
  return twice
    .flatMap((d) => (d.removable || []).map((file) => ({ file, name: `${d.name} (extra copy)` })))
    .filter((m) => !seen.has(m.file) && seen.add(m.file));
}

/** Fabric and Quilt: "N mods are in twice: the game won't start with both" (desktop's title). */
export const stopTitle = (n) => `${n} mod${n === 1 ? ' is' : 's are'} in twice: the game won't start with both`;

/** The quiet note, as desktop's: one mod gets its name and the version that loads, several get a count. */
export function noteText(list) {
  if (list.length === 1) {
    const n = list[0].note || '';
    return { title: `${list[0].name} is in twice`, subject: n.includes('. ') ? n.slice(n.indexOf('. ') + 2) : n };
  }
  return { title: `${list.length} mods are in twice`, subject: 'Only the highest version of each loads; the other copies do nothing.' };
}

/** Client-only mods that are turned on. */
export const clientOnOf = (mods) => mods.filter((m) => m.side === 'client' && m.enabled).length;

/** A notice's subject from names: "A, B, C" or "A, B and 4 more" (desktop's brief_names). */
export function briefNames(names) {
  const n = [...new Set(names.filter(Boolean))];
  return n.length <= 3 ? n.join(', ') : `${n[0]}, ${n[1]} and ${n.length - 2} more`;
}
