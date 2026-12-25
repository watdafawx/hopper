// What a remove or a switch-off leaves for the page, as in Hopper desktop:
// removing acts at once, one toast (<RemoveToast>) says so with Undo, and a
// banner above the list (<ModsNotices>) says which mods can't load now,
// until that's fixed. A second remove while the toast is open joins it.
import { api } from './api.js';
import { plan, newChange, joinChange } from './removeplan.js';

export const removing = $state({
  /** The open toast: { base, tokens, names, files, alive, onUndo, at }. */
  undo: null,
  /** The banner's state (see removeplan.js's newChange), with its `base`. */
  change: null,
});

// The server's mods/removal (what each jar needs, each mod's name and icon)
// is read ahead, while the mods folder is as it is: once a mod is gone its
// jar can't say what needed it. `rev` counts changes to a server's mods, so
// an answer from before one is never used after it.
const graphs = new Map();
const revs = new Map();

/** A server's mods changed: what was read before is out of date. */
export function modsChanged(base) {
  revs.set(base, (revs.get(base) || 0) + 1);
}

/** `{ graph, mods }` of the server as it is now (read ahead when the Mods tab loads it). */
export function loadGraph(base) {
  const rev = revs.get(base) || 0;
  const hit = graphs.get(base);
  if (hit && hit.rev === rev) return hit.promise;
  // The lists are extras: a remove still goes ahead without them.
  const promise = api(`${base}/mods/removal`).catch(() => ({ graph: {}, mods: {} }));
  graphs.set(base, { rev, promise });
  return promise;
}

/** The mods that can't load now because of `files` (removed, or off): how many the toast says. */
const needing = (graph, files) => plan(graph || {}, files).need;

// The graph knows a mod by its jar's name; a turned-off one is listed (and moved) as "x.jar.disabled".
const bare = (f) => f.replace(/\.disabled$/, '');
const bareKeys = (o) => Object.fromEntries(Object.entries(o).map(([f, v]) => [bare(f), v]));
// A turned-off mod is listed by its file name: the panel knows its real one.
const shownName = (m, info) => (/\.jar(\.disabled)?$/i.test(m.name || '') ? info.mods?.[bare(m.file)]?.name || m.name : m.name);

function startChange(base, kind, files, info, names, tokens) {
  const c = removing.change;
  const graph = info.graph || {};
  files = files.map(bare);
  names = bareKeys(names);
  tokens = bareKeys(tokens);
  // A change of the same kind joins the banner (what is back isn't counted: removeplan's banner).
  if (c && c.base === base && c.kind === kind) removing.change = { base, ...joinChange(c, files, graph, names, tokens) };
  else removing.change = { base, ...newChange(kind, files, graph, names, tokens) };
}

/**
 * A remove went through: the toast (joined with the one that's open) and
 * the banner. `token` puts the files back; `onUndo` runs after it did.
 */
export function noteRemoved({ base, mods, info, token, alive, onUndo }) {
  const files = mods.map((m) => bare(m.file));
  const open = removing.undo?.base === base ? removing.undo : null;
  mods = mods.map((m) => ({ ...m, name: shownName(m, info) }));
  const names = Object.fromEntries(mods.map((m) => [m.file, m.name]));
  const tokens = token ? Object.fromEntries(files.map((f) => [f, token])) : {};
  startChange(base, 'removed', files, info, names, tokens);
  const all = [...(open?.files || []), ...files];
  removing.undo = {
    base,
    tokens: [...(open?.tokens || []), ...(token ? [token] : [])],
    names: [...(open?.names || []), ...mods.map((m) => m.name)],
    files: all,
    // What needs them, as of before they went.
    need: needing(removing.change.graph, all).filter((f) => !all.includes(f)).length,
    alive,
    onUndo,
    at: Date.now(),
  };
}

/**
 * A data pack went to the server's trash: the same one toast, its Undo takes
 * it out of there. A second one while it's open joins it; it doesn't join a
 * mods toast (their ways back differ).
 */
export function noteTrashed({ base, name, names = [name], ids, onUndo }) {
  const open = removing.undo?.base === base && removing.undo.trash ? removing.undo : null;
  removing.undo = {
    base,
    trash: [...(open?.trash || []), ...ids],
    names: [...(open?.names || []), ...names],
    noun: 'pack',
    tokens: [],
    files: [],
    need: 0,
    alive: false,
    onUndo,
    at: Date.now(),
  };
}

/** Mods were turned off: the banner only (the switch is the undo). */
export function noteOff({ base, mods, info }) {
  mods = mods.map((m) => ({ ...m, name: shownName(m, info) }));
  const names = Object.fromEntries(mods.map((m) => [m.file, m.name]));
  startChange(base, 'off', mods.map((m) => m.file), info, names, {});
}

/** The ✕: hidden until the next change. */
export function dismissChange() {
  if (removing.change) removing.change = { ...removing.change, dismissed: true };
}

export function clearChange() {
  removing.change = null;
}

// The mods a server had when last seen, so a change to them is noticed once.
const seen = new Map();

/** A fresh mods list: when the mods changed, read what each one needs ahead (for the next remove). */
export function seeMods(base, mods) {
  const sig = mods.map((m) => `${m.file}:${m.enabled ? 1 : 0}`).join('|');
  if (seen.get(base) === sig) return;
  seen.set(base, sig);
  modsChanged(base);
  loadGraph(base);
}
