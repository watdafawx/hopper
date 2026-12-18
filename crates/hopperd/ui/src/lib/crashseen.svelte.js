// Which server has a crash its Logs & crashes tab hasn't shown yet: the
// tab's red dot. `crashes[id]` is the crash's time (set by CrashStrip);
// opening Logs & crashes marks it seen, per crash, in this browser.
export const crashes = $state({});
const mark = (id, when) => `hopper.logs-seen.${id}.${when}`;

export function unseen(id) {
  const when = crashes[id];
  if (!when) return false;
  try {
    return localStorage.getItem(mark(id, when)) !== '1';
  } catch {
    return true;
  }
}

export function markSeen(id) {
  const when = crashes[id];
  if (!when) return;
  try {
    localStorage.setItem(mark(id, when), '1');
  } catch {}
  crashes[id] = when;
}

// Bumped when a server's crash reports go (Logs & crashes): the crash notice
// reads the server's last crash again. Desktop's `StoreEvent::CrashesChanged`.
export const crashEpoch = $state({});
export function crashesChanged(id) {
  crashEpoch[id] = (crashEpoch[id] || 0) + 1;
}

// The crash card's load bar plays the first time a crash is shown in this
// browser, never again (the key is the crash's time and report).
const played = (id, key) => `hopper.crash-card.${id}.${key}`;

export function cardPlayed(id, key) {
  try {
    return localStorage.getItem(played(id, key)) === '1';
  } catch {
    return true;
  }
}

export function markCardPlayed(id, key) {
  try {
    localStorage.setItem(played(id, key), '1');
  } catch {}
}
