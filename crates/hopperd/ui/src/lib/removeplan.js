// What removing or turning off mods does to the rest, and the words for it:
// the same walk and words as Hopper desktop (hopper-core/src/removal.rs; keep
// the two the same). `graph` is the server's GET mods/removal.

/**
 * What `going` (removed or turned off) does to the rest: `need` (mods that
 * won't load without what's going) and `spare` (libraries nothing staying
 * needs).
 */
export function plan(graph, going) {
  const gone = new Set(going);
  const need = [];
  for (const n of graph.needs || []) {
    if (!gone.has(n.file) && !need.includes(n.file) && n.any.every((f) => gone.has(f))) need.push(n.file);
  }
  const users = new Map();
  for (const [user, lib] of graph.uses || []) {
    if (!users.has(lib)) users.set(lib, []);
    users.get(lib).push(user);
  }
  const spare = [...users.keys()].filter((lib) => {
    if (gone.has(lib) || need.includes(lib)) return false;
    const goes = (f) => f === lib || gone.has(f);
    const by = users.get(lib);
    return by.some((u) => u !== lib && gone.has(u)) && by.every(goes) && (graph.needs || []).every((n) => !n.any.includes(lib) || goes(n.file));
  });
  return { need, spare };
}

/** `a` with what `b` knows too (a graph read after an earlier change). */
function merge(a, b) {
  const add = (list, more) => {
    const seen = new Set(list.map((x) => JSON.stringify(x)));
    return [...list, ...more.filter((x) => !seen.has(JSON.stringify(x)))];
  };
  const needs = add(a.needs || [], b.needs || []);
  const uses = add(a.uses || [], b.uses || []);
  return { needs, uses, loose: { ...(b.loose || {}), ...(a.loose || {}) } };
}

/**
 * What the banner above the list is about: files that were removed (`kind`
 * 'removed') or turned off ('off'), what they needed, and how to put them
 * back (`tokens`, by file, for a removal). A second change of the same kind
 * joins it, so the banner stays one.
 */
export function newChange(kind, gone, graph, names, tokens = {}) {
  return { kind, gone: [...gone], graph, names: { ...names }, tokens: { ...tokens }, dismissed: false };
}

export function joinChange(c, gone, graph, names, tokens = {}) {
  return {
    ...c,
    gone: [...c.gone, ...gone.filter((f) => !c.gone.includes(f))],
    graph: merge(c.graph, graph),
    names: { ...c.names, ...names },
    tokens: { ...c.tokens, ...tokens },
    dismissed: false,
  };
}

/**
 * What's wrong now. `has(file)`: where a file is right now, 'on' (installed
 * and turned on), 'off' (installed, turned off) or 'no' (gone): a file that's
 * back on doesn't count as gone, and a mod that was removed or turned off
 * since isn't waiting to load. `kind` is what the banner's buttons do: a
 * removal whose files came back still turned off (a mod that was off when it
 * went) is a switch-off from then on. `packed(file)`: whether the modpack
 * ships it; those are never offered for removal.
 */
export function banner(c, has, packed = () => false) {
  const on = (f) => has(f) === 'on';
  const away = c.gone.filter((f) => !on(f));
  const p = plan(c.graph, away);
  const need = p.need.filter(on);
  const gone = away.filter((g) => (c.graph.needs || []).some((n) => need.includes(n.file) && n.any.includes(g)));
  const kind = c.kind === 'removed' && gone.length && gone.every((f) => has(f) === 'off') ? 'off' : c.kind;
  const spare = kind === 'removed' ? p.spare.filter((f) => on(f) && !packed(f)) : [];
  return { kind, gone, need, spare };
}

/** "A", "A and B", "A, B and 3 more". */
export function nameList(names) {
  if (names.length <= 2) return names.join(' and ');
  return `${names[0]}, ${names[1]} and ${names.length - 2} more`;
}

/** The banner's line: "3 mods can't load without Curios API." */
export const cantLoad = (need, without) => `${need} mod${need === 1 ? '' : 's'} can't load without ${nameList(without)}.`;

/** After who they are: what happens at start. */
export const startTail = (need) => `The server won't start with ${need === 1 ? 'it' : 'them'} on.`;

/** Under the banner's line: who they are, and what happens at start. */
export const wontStart = (need) => `${nameList(need)}. ${startTail(need.length)}`;

/** The banner's line over libraries nothing else needs. */
export const spareLine = (libs) => (libs.length === 1 ? `Nothing else needs ${libs[0]} now.` : `Nothing else needs ${libs.length} libraries now.`);

/** The banner's two buttons: put the files back, or take the mods that need them along. */
export function fixLabels(kind, gone, need) {
  const it = gone === 1 ? 'it' : 'them';
  if (kind === 'removed') return [`Put ${it} back`, `Remove ${need === 1 ? 'it' : 'those'} too`];
  return [`Turn ${it} back on`, `Turn ${need === 1 ? 'it' : 'those'} off too`];
}

/** The toast's line when mods need what went: "2 mods need it." */
export const needLine = (need, going) => `${need} mod${need === 1 ? '' : 's'} need${need === 1 ? 's' : ''} ${going === 1 ? 'it' : 'them'}.`;

/** The toast: "Removed Jade", "Removed 3 mods" (`noun`: what they are). Short: Undo sits beside it. */
export const removedText = (names, noun = 'mod') => (names.length === 1 ? `Removed ${names[0]}` : `Removed ${names.length} ${noun}s`);
