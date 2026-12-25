// Mod actions shared by the Mods table, its menu, the bulk bar, the side
// panel and the Versions dialog, so each one acts and words things the same
// way (as Hopper desktop does): removing acts at once with one toast and
// Undo, and what a remove or switch-off leaves broken is a banner above the
// list (see modsremove.svelte.js).
import { api, post } from './api.js';
import { say } from './toast.svelte.js';
import { confirmIt, confirmGate } from './dialog.svelte.js';
import { packRollbackNote, packUpdateNote } from './packmods.js';
import { followJob } from './jobs.js';
import { plainError } from './plainError.js';
import { removing, loadGraph, modsChanged, noteRemoved, noteOff } from './modsremove.svelte.js';

const what = (mods) => (mods.length === 1 ? mods[0].name : `${mods.length} mods`);
const restart = (alive) => (alive ? ' Restart the server to apply.' : '');

/**
 * Turns mods on or off, no question first. Turning off, the mods that need
 * them get the banner (it has the way back); the switch is the undo. True
 * when anything changed.
 */
export async function setOn(base, mods, on) {
  try {
    // What the others need of these, as of before they go off.
    const info = on ? null : await loadGraph(base);
    await post(`${base}/mods/toggle-many`, { files: mods.map((m) => m.file), enabled: on });
    modsChanged(base);
    if (info) noteOff({ base, mods, info });
    return true;
  } catch (e) {
    say(e.message, true);
    return false;
  }
}

/**
 * Removes mods (moved to .hopper-backups) at once, no question. "Removed X"
 * offers Undo (one toast: a remove while it's open joins it); the mods that
 * need what went are the banner's. `onUndo` runs after Undo put them back.
 */
export async function removeMods(base, mods, alive, { onUndo = () => {} } = {}) {
  // What the others need of these, as of before they go.
  const info = await loadGraph(base);
  try {
    const r = await post(`${base}/mods/remove-many`, { files: mods.map((m) => m.file) });
    modsChanged(base);
    // It stopped partway: say why, and offer Undo for the ones that went.
    if (r.error) {
      say(r.error, true);
      mods = mods.filter((m) => r.files.includes(m.file));
    }
    if (r.undo) noteRemoved({ base, mods, info, token: r.undo, alive, onUndo });
    else say(`Removed ${what(mods)}. It's in Mods › History.${restart(alive)}`);
    return true;
  } catch (e) {
    say(e.message, true);
    return false;
  }
}

/** Undo of an install: takes out the files it brought in, together (one change in Mods › History). */
export async function takeOut(base, files) {
  try {
    const r = await post(`${base}/mods/remove-many`, { files });
    if (r.error) throw new Error(r.error);
    say(`Took out ${r.removed === 1 ? 'the mod' : `${r.removed} mods`}. Undo in Mods › History.`);
    return true;
  } catch (e) {
    say(plainError(e.message), true);
    return false;
  }
}

/** Puts removed files back by the server's tokens, all in one go. */
async function putBackTokens(base, tokens, onUndo) {
  try {
    let restored = 0;
    let restartNeeded = false;
    for (const token of new Set(tokens)) {
      const r = await post(`${base}/mods/undo-remove`, { token });
      restored += r.restored;
      restartNeeded ||= !!r.restart_needed;
    }
    modsChanged(base);
    say(`Put back ${restored === 1 ? '1 mod' : `${restored} mods`}.${restartNeeded ? ' Restart the server to load them.' : ''}`);
    onUndo?.();
    return true;
  } catch (e) {
    say(e.message, true);
    return false;
  }
}

/** Takes data packs out of a server's trash (what Files › Trash does), all in one go. */
async function putBackTrash(base, ids, onUndo) {
  try {
    const fs = base.replace(/^\/servers\//, '/fs/');
    for (const id of ids) await post(`${fs}/trash/restore`, { id });
    say(`Put back ${ids.length === 1 ? '1 pack' : `${ids.length} packs`}.`);
    onUndo?.();
    return true;
  } catch (e) {
    say(e.message, true);
    return false;
  }
}

/** The toast's Undo: puts back everything removed while it was open. */
export async function undoRun() {
  const u = removing.undo;
  if (!u) return false;
  removing.undo = null;
  return u.trash ? putBackTrash(u.base, u.trash, u.onUndo) : putBackTokens(u.base, u.tokens, u.onUndo);
}

/** The banner's "Put it back": the removed files come back, or the mods turn on again. `mods`: { file, name } of the files. */
export async function putBack(change, mods, reload) {
  if (change.kind === 'off') return (await setOn(change.base, mods, true)) && (reload(), true);
  const tokens = mods.map((m) => change.tokens[m.file]).filter(Boolean);
  return putBackTokens(change.base, tokens, reload);
}

/** The banner's "Remove those too" / "Turn those off too": acts on the mods that can't load. */
export async function takeToo(change, mods, alive, reload) {
  const ok = change.kind === 'off' ? await setOn(change.base, mods, false) : await removeMods(change.base, mods, alive, { onUndo: reload });
  if (ok) reload();
  return ok;
}

/** Ignores or allows updates (desktop's lock). */
export async function setLocked(base, mods, locked) {
  try {
    await post(`${base}/mods/lock-many`, { files: mods.map((m) => m.file), locked });
    const w = what(mods);
    say(locked ? `${w} ${mods.length === 1 ? 'stays' : 'stay'} on this version: update checks skip ${mods.length === 1 ? 'it' : 'them'}.` : `${w} ${mods.length === 1 ? 'gets' : 'get'} updates again.`);
    return true;
  } catch (e) {
    say(e.message, true);
    return false;
  }
}

/** Moves a mod's config files to .hopper-backups so it writes fresh ones. */
export async function resetConfig(base, mod) {
  try {
    const { files } = await api(`${base}/mods/config?file=${encodeURIComponent(mod.file)}`);
    if (!files.length) return say(`No config files named after ${mod.name} in config/.`);
    const ok = await confirmIt(`Reset ${mod.name}'s config?`, {
      body: `${files.length === 1 ? 'This file goes' : `These ${files.length} files go`} to .hopper-backups: ${files.join(', ')}. The mod writes fresh ones on the next start.`,
      ok: 'Move to backups',
      danger: true,
    });
    if (!ok) return;
    const r = await post(`${base}/mods/config-reset`, { file: mod.file });
    say(`Moved ${r.reset} file${r.reset === 1 ? '' : 's'} to .hopper-backups.${r.restart_needed ? ' Restart the server to apply.' : ''}`);
  } catch (e) {
    say(e.message, true);
  }
}

/** The same mod from the other site; the old jar goes to History. */
export async function switchSource(base, mod, alive, onStatus = () => {}) {
  try {
    const { job } = await post(`${base}/mods/switch`, { file: mod.file });
    const r = await followJob(job, (st) => onStatus(st.detail || `Switching ${mod.name}`));
    say(`${r.message}${restart(alive)}`);
    return true;
  } catch (e) {
    say(e.message, true);
    return false;
  } finally {
    onStatus('');
  }
}

/**
 * One of the pack's own mods changing version on the server alone: says the
 * server will differ, and only goes once that's ticked (desktop's words, its
 * ask_pack_change). `from` and `to` are versions; `older` is a roll back.
 */
export function confirmPackChange(name, from, to, older = false) {
  const verb = older ? 'Roll back' : 'Update';
  return confirmGate(`${verb} ${name} on the server only?`, {
    body: older ? packRollbackNote : packUpdateNote(from),
    note: "It's recorded in the server's History, where you can undo it.",
    check: 'Let the server differ from the pack',
    ok: `Tick the box to ${verb.toLowerCase()}`,
    okTicked: `${verb} ${name} to ${to}`,
  });
}

/** Installs one version of a mod (update, roll back or reinstall). */
export async function installVersion(base, mod, fileId, label, alive, onStatus = () => {}) {
  try {
    const { job } = await post(`${base}/mods/version`, { file: mod.file, file_id: fileId });
    const r = await followJob(job, (st) => onStatus(st.detail || `${label} ${mod.name}`));
    if (r.web) {
      say(`${mod.name} only downloads from CurseForge's website: get ${r.file} on its page and drop it in mods/.`, true);
      return false;
    }
    say(`${mod.name}: ${label.toLowerCase()} done.${restart(alive)} The old jar is in History.`);
    return true;
  } catch (e) {
    say(e.message, true);
    return false;
  } finally {
    onStatus('');
  }
}

/**
 * Keeps one offered file out (desktop's "Lock 1.2.3 (keep 1.2.2)"), or lets
 * it in again with `version` null.
 */
export async function setVersionLock(base, mod, version) {
  try {
    await post(`${base}/mods/version-lock`, { file: mod.file, version });
    return true;
  } catch (e) {
    say(e.message, true);
    return false;
  }
}

/** A mod's config files in config/, named after it (empty when none). */
export async function configFiles(base, mod) {
  try {
    return (await api(`${base}/mods/config?file=${encodeURIComponent(mod.file)}`)).files || [];
  } catch (e) {
    say(e.message, true);
    return null;
  }
}

/**
 * Why an update would stop the server loading: what the new file needs
 * that isn't there, and the mods it breaks (they need this one at a
 * version range the update leaves), as desktop's tooltip says them.
 */
export const problems = (u) => [
  ...(u?.issues || []),
  ...(u?.breaks || []).map((b) => `stops ${b.name} loading (it needs ${b.needs})`),
];

/** The offered file (an update, or a pack mod's own) is one the user keeps
 * out (desktop's version lock). */
export const versionLocked = (m) => {
  const u = m.update || m.pack_update;
  return !!(u && m.locked_version && m.locked_version === u.file);
};

/**
 * Desktop's list search: every word is in a field, or (3+ letters) its
 * letters come in order in a word starting with the same letter.
 */
export function wordsMatch(query, fields) {
  const fs = fields.map((f) => (f || '').toLowerCase());
  return query.split(/\s+/).filter(Boolean).every((w) => {
    w = w.toLowerCase();
    if (fs.some((f) => f.includes(w))) return true;
    if ([...w].length < 3) return false;
    return fs.some((f) => f.split(/[^\p{L}\p{N}]+/u).some((word) => {
      if (word[0] !== w[0]) return false;
      let i = 0;
      for (const c of word) if (c === w[i]) i++;
      return i >= w.length;
    }));
  });
}

/** "Today", "Yesterday", "3 days ago", "2 weeks ago", "5 months ago", as desktop says them. */
export function ago(d) {
  if (!d) return '';
  const t = new Date(d).getTime();
  // CurseForge writes 0001-01-01 for "never".
  if (!t || t < 946684800000) return '';
  const days = Math.floor(Date.now() / 86400000) - Math.floor(t / 86400000);
  if (days <= 0) return 'Today';
  if (days === 1) return 'Yesterday';
  if (days < 7) return `${days} days ago`;
  if (days < 14) return '1 week ago';
  if (days < 30) return `${Math.floor(days / 7)} weeks ago`;
  if (days < 60) return '1 month ago';
  if (days < 365) return `${Math.floor(days / 30)} months ago`;
  if (days < 730) return '1 year ago';
  return `${Math.floor(days / 365)} years ago`;
}

/** The exact day, "27/09/2026", as desktop's tooltips say it. */
export function dateOf(d) {
  const t = d ? new Date(d) : null;
  if (!t || !t.getTime() || t.getTime() < 946684800000) return '';
  const p = (n) => String(n).padStart(2, '0');
  return `${p(t.getUTCDate())}/${p(t.getUTCMonth() + 1)}/${t.getUTCFullYear()}`;
}
