// Modpack updates the panel knows of, per server id: { from, to, count }.
// The sidebar shows a dot for these; a server's page checks its own pack
// and writes the answer here too.
import { api } from './api.js';

export const packUpdates = $state({ byId: {} });

// Pack updates running per server id: { to, detail, progress }. The update
// dialog closes on Update (as in desktop), so the server page shows these.
export const packJobs = $state({ byId: {} });

/** Reads every server's cached check (the panel checks stale ones in the background). */
export async function refreshPackUpdates() {
  try {
    packUpdates.byId = (await api('/pack-updates', { home: true })).servers || {};
  } catch {
    // older panel, or signed out: no dots
  }
}

/**
 * The version a check offers as the update (a release for the server's own
 * Minecraft), if any. An older panel sends none: its newest.
 */
export const packOffer = (check) => (check?.offer === undefined ? check?.newer?.[0] : check.newer?.find((v) => v.id === check.offer));

/** One server's check answer (`/servers/{id}/pack/check`), or null when it has none. */
export function notePackCheck(id, check) {
  const n = check?.newer || [];
  const offer = packOffer(check);
  const next = { ...packUpdates.byId };
  if (check?.pack && offer) next[id] = { from: check.pack.current.name, to: offer.name, count: n.length };
  else delete next[id];
  packUpdates.byId = next;
}

/**
 * Two version names without the part they share: "ATM10-2.38" and
 * "ATM10-2.40" → ["2.38", "2.40"]. Cut at a separator, so "1.9" → "1.10"
 * stays whole.
 */
export function shortVersions(a = '', b = '') {
  let i = 0;
  while (i < a.length && i < b.length && a[i] === b[i]) i++;
  const at = i ? Math.max(a.lastIndexOf(' ', i - 1), a.lastIndexOf('-', i - 1), a.lastIndexOf('_', i - 1)) + 1 : 0;
  const sa = a.slice(at).replace(/\.(zip|mrpack)$/i, '').trim();
  const sb = b.slice(at).replace(/\.(zip|mrpack)$/i, '').trim();
  return sa && sb ? [sa, sb] : [a, b];
}
