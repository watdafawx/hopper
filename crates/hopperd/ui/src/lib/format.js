export function bytes(b) {
  if (!b) return '0 B';
  const u = ['B', 'KB', 'MB', 'GB', 'TB'];
  let i = 0;
  while (b >= 1024 && i < u.length - 1) {
    b /= 1024;
    i++;
  }
  return `${b.toFixed(b >= 100 || i === 0 ? 0 : 1)} ${u[i]}`;
}

export function uptime(s) {
  if (s == null) return '';
  const d = Math.floor(s / 86400);
  const h = Math.floor((s % 86400) / 3600);
  const m = Math.floor((s % 3600) / 60);
  if (d) return `${d} d ${h} h`;
  if (h) return `${h} h ${m} m`;
  if (m) return `${m} m`;
  return `${s} s`;
}

/** An -Xmx value ("12G") in bytes. */
export function xmx(v) {
  const m = /^(\d+)([kKmMgG]?)/.exec(v || '');
  if (!m) return 0;
  const mult = { k: 1024, m: 1024 ** 2, g: 1024 ** 3 }[m[2].toLowerCase()] || 1;
  return Number(m[1]) * mult;
}

/** Hover text for a server's RAM. The number is the whole Java process, and
 * -Xmx only caps Java's heap, so a server above its setting is normal. */
export function memTitle(used, cap) {
  if (!cap) return `The server uses ${bytes(used)}.`;
  const set = `The server uses ${bytes(used)}. Its memory setting lets Java use up to ${bytes(cap)}.`;
  return used > cap ? `${set} Java also uses some memory outside that limit, so going over it is normal.` : set;
}

const LOADER_NAMES = { neoforge: 'NeoForge', forge: 'Forge', fabric: 'Fabric', quilt: 'Quilt', paper: 'Paper', purpur: 'Purpur', vanilla: 'Vanilla' };

/** "neoforge 21.1.259" as "NeoForge 21.1.259", or just "NeoForge" with nameOnly. */
export function loaderText(l, nameOnly = false) {
  if (!l) return '';
  const [id, ...rest] = l.split(' ');
  const name = LOADER_NAMES[id.toLowerCase()] || id;
  return nameOnly ? name : [name, ...rest].join(' ');
}

const COLORS = ['#84cc16', '#60a5fa', '#f472b6', '#f59e0b', '#a78bfa', '#14b8a6', '#ef4444', '#a3a3ad'];

export function color(name) {
  let h = 0;
  for (const c of name) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  return COLORS[h % COLORS.length];
}

export const stateLabel = {
  stopped: 'Stopped',
  starting: 'Starting',
  running: 'Running',
  stopping: 'Stopping',
  crashed: 'Crashed',
  sleeping: 'Sleeping',
  wake_failed: "Couldn't wake",
};

/** A server's state for its pill and colour: a stopped server the router
 * answers for is "sleeping", one whose wake didn't come up "wake_failed". */
export const stateKey = (s) =>
  s.wake_failed && (s.state === 'stopped' || s.state === 'crashed') ? 'wake_failed' : s.sleep_after_minutes && s.state === 'stopped' ? 'sleeping' : s.state;

/** Coming up: a start or a restart is under way. */
export const booting = (s) => s.state === 'starting' || !!s.progress?.restarting;
/** What the Configs notice says about a server that reads saved settings at its next restart
 * ('' when it isn't up), as desktop's `server_busy_word`. */
export const busyWord = (s) => (booting(s) ? 'starting' : s.state === 'running' ? 'running' : '');

/** The state pill's tooltip for a sleeping server, or one that didn't wake. */
export function stateTip(s) {
  const k = stateKey(s);
  if (k === 'sleeping') return s.wakes_on_join ? 'Stopped while nobody is on. Joining starts it.' : "Stopped while nobody is on. Joining doesn't start it.";
  if (k === 'wake_failed') return "A player woke it, but it didn't start. Joining won't try again until it's started here.";
  return undefined;
}

/** A server's state in words; a stop that is saving its worlds says so,
 * a start how far it has got. */
export const stateText = (s) => {
  if (s.progress) return progressPill(s.progress);
  if (s.state === 'stopping' && s.saving) return 'Saving worlds…';
  if (s.state === 'starting' && s.boot) return `Starting ${s.boot.percent}%`;
  return stateLabel[stateKey(s)];
};

/** The state pill while starting or stopping, as desktop words it
 * (hopper-core `Progress::pill`). */
export function progressPill(p) {
  if (p.kind === 'stop') return p.stuck ? 'Not stopping' : p.restarting ? 'Restarting' : 'Stopping';
  return `${p.restarting ? 'Restarting' : 'Starting'} ${p.percent}%`;
}

/** A start's or stop's steps for a tooltip, one a line. */
export const progressSteps = (p) =>
  (p?.steps || []).map((x) => `${x.state === 'done' ? '✓' : x.state === 'now' ? '▶' : '·'} ${x.label}`).join('\n');

/** "8s", "1m 32s", "12m": to the second, for a time that has passed. */
export function exactTime(secs) {
  const m = Math.floor(secs / 60);
  const r = secs % 60;
  return !m ? `${r}s` : r ? `${m}m ${r}s` : `${m}m`;
}

/** What a server's header says on its second line while it starts or stops:
 * { text, time, tone: 'start' | 'stop' | 'bad', percent }, or null. The same
 * words as desktop's (Progress::line in hosting/progress.rs). */
export function progressLine(s) {
  const p = s?.progress;
  if (!p) {
    // A panel that doesn't say how far it is.
    if (s?.state === 'stopping') return { text: 'Stopping…', time: '', tone: 'stop', percent: 0 };
    if (s?.state === 'starting') return s.boot ? { text: s.boot.label, time: bootLeft(s.boot), tone: s.boot.slow ? 'stop' : 'start', percent: s.boot.percent } : { text: 'Starting…', time: '', tone: 'start', percent: 0 };
    return null;
  }
  const line = (text, time, tone) => ({ text, time, tone, percent: p.percent });
  if (p.stuck) return line('Nothing has happened for a while', p.ends_in_secs != null ? `Hopper ends Java in ${exactTime(p.ends_in_secs)}` : p.short, 'bad');
  if (p.kind === 'stop') return line(p.label, `${exactTime(p.elapsed_secs)} so far`, 'stop');
  const quiet = s.state === 'starting' && s.stuck?.headline;
  if (quiet) {
    const t = /no progress for ([^,)]+)/.exec(quiet)?.[1];
    return line(p.label, t ? `no progress for ${t}` : 'no progress', 'stop');
  }
  if (p.slow) return line(p.label, 'taking longer than usual', 'stop');
  return line(p.label, p.left_secs != null ? `about ${shortTime(p.left_secs)} left` : `${exactTime(p.elapsed_secs)} so far`, 'start');
}

/** "45s", "1m 20s", "3m": rounded like the server list says it. */
export function shortTime(secs) {
  const step = secs < 60 ? 5 : secs < 600 ? 10 : 60;
  const s = Math.max(5, Math.round(secs / step) * step);
  const m = Math.floor(s / 60);
  const r = s % 60;
  if (!m) return `${r}s`;
  return r ? `${m}m ${String(r).padStart(2, '0')}s` : `${m}m`;
}

/** A start's time left in words ("About 1m 20s left (usually 3m 40s)"). */
export function bootLeft(b) {
  if (!b) return '';
  if (b.slow) return `Taking longer than usual (usually ${shortTime(b.usual_secs)})`;
  if (b.left_secs != null) return `About ${shortTime(b.left_secs)} left (usually ${shortTime(b.usual_secs)})`;
  return 'First start: no estimate yet';
}

/** A start's progress for a tooltip: what it is doing, then the time. */
export const bootText = (s) => (s.progress ? `${s.progress.label} · ${s.progress.detail}` : s.state === 'starting' && s.boot ? `${s.boot.label} · ${bootLeft(s.boot)}` : '');

const PRIVATE = [/^10\./, /^192\.168\./, /^172\.(1[6-9]|2\d|3[01])\./, /\.local$/];
const TAILSCALE = [/^100\.(6[4-9]|[7-9]\d|1[01]\d|12[0-7])\./, /\.ts\.net$/];

const VIA = { local: 'Local', lan: 'LAN', tailscale: 'Tailscale', internet: 'Internet' };

/** How this browser reaches the panel. The panel's answer (`via` in /hello)
 * wins: it sees the real client address, also behind a reverse proxy, where
 * a public name can still point at the LAN. The address typed is the guess
 * until it answers. */
export const routeKind = (via) => VIA[via] ?? pathKind();

/** What an address looks like: Local, LAN, Tailscale or Internet. */
export function pathKind(host = location.hostname) {
  if (host === 'localhost' || host === '127.0.0.1' || host === '[::1]') return 'Local';
  if (PRIVATE.some((r) => r.test(host))) return 'LAN';
  if (TAILSCALE.some((r) => r.test(host))) return 'Tailscale';
  return 'Internet';
}

/** How healthy a TPS reading is: 20 is full speed, under 15 players
 * notice, under 10 it's badly lagging. */
/** A player's ping colour in the Players tab: green under 80 ms, amber under
 * 200, red above (desktop's widgets::player_ping_color matches). */
export function pingLevel(ms) {
  return ms < 80 ? 'good' : ms < 200 ? 'warn' : 'bad';
}

/** Time online from a join time (unix seconds): "12m", "1h 05m", "2d 3h"
 * (local_panel::uptime). */
export function onlineFor(joined, now = Date.now() / 1000) {
  const s = Math.max(0, Math.floor(now - joined));
  const d = Math.floor(s / 86400), h = Math.floor(s / 3600) % 24, m = Math.floor(s / 60) % 60;
  if (!d && !h) return `${m}m`;
  if (!d) return `${h}h ${String(m).padStart(2, '0')}m`;
  return `${d}d ${h}h`;
}

export function tpsLevel(tps) {
  return tps >= 15 ? 'good' : tps >= 10 ? 'warn' : 'bad';
}
