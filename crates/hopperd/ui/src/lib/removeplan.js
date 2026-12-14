// What removing mods does to the rest, for the Remove dialog: the same walk
// and words as Hopper desktop (hopper-core/src/removal.rs; keep the two the
// same). `graph` is the server's GET mods/removal.

/**
 * What to list when `removing` go and `ticked` go with them: `need` (mods
 * that won't load without what's going; rows stay put as more are ticked,
 * new ones come at the end), `spare` (libraries nothing staying needs) and
 * `ticked`, the ticks still listed.
 */
export function plan(graph, removing, ticked) {
  const out = new Set(removing);
  const gone = new Set(removing);
  const need = [];
  const users = new Map();
  for (const [user, lib] of graph.uses || []) {
    if (!users.has(lib)) users.set(lib, []);
    users.get(lib).push(user);
  }
  for (;;) {
    const more = new Set();
    for (const n of graph.needs || []) {
      if (!out.has(n.file) && !need.includes(n.file) && n.any.every((f) => gone.has(f))) more.add(n.file);
    }
    need.push(...more);
    const spare = [...users.keys()].filter((lib) => {
      if (out.has(lib) || need.includes(lib)) return false;
      const goes = (f) => f === lib || gone.has(f);
      const by = users.get(lib);
      return by.some((u) => u !== lib && gone.has(u)) && by.every(goes) && (graph.needs || []).every((n) => !n.any.includes(lib) || goes(n.file));
    });
    const before = gone.size;
    for (const t of ticked) if (need.includes(t) || spare.includes(t)) gone.add(t);
    if (gone.size === before) return { need, spare, ticked: new Set([...gone].filter((f) => !out.has(f))) };
  }
}

/** `ticked` with every mod that needs what's going, down the chain. */
export function tickAll(graph, removing, ticked) {
  const t = new Set(ticked);
  for (;;) {
    const before = t.size;
    for (const f of plan(graph, removing, t).need) t.add(f);
    if (t.size === before) return t;
  }
}

/** The dialog's intro on a Hopper Server. */
export const serverIntro = (n) => `${n === 1 ? 'It goes' : 'They go'} to the server's backups. You can undo this from Mods › History.`;

/** Over the mods that need what's going. */
export function needHeading(rows, removing, all) {
  const what = removing === 1 ? 'it' : 'them';
  if (rows === 1) return all ? `This mod needs ${what}, so it's removed too.` : `This mod needs ${what}. The server won't start if it stays.`;
  return all ? `These mods need ${what}, so they're removed too.` : `These mods need ${what}. The server won't start if they stay.`;
}

export const spareHeading = (n) => (n === 1 ? 'Also remove this? Nothing else needs it.' : 'Also remove these? Nothing else needs them.');

/** The confirm button: "Remove", or "Remove 3 mods". */
export const removeLabel = (n) => (n > 1 ? `Remove ${n} mods` : 'Remove');
