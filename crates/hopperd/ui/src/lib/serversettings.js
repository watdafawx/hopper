// A server's Settings: what its search finds, and where its port is checked.
// Kept apart from the component so it's tested (tests/serversettings.test.mjs).
import { nodeOf } from './nodes.js';

/** Words that find a page (things on it that aren't server.properties keys). */
const PAGE_WORDS = {
  java: 'java memory ram xmx xms gc garbage aikar zgc generator start files run.bat start.bat user_jvm_args flags jvm args arguments script command',
  version: 'version minecraft loader neoforge forge fabric quilt paper purpur upgrade downgrade update',
  general: 'sleep wake idle asleep clone copy template duplicate remove delete',
};

/** What a page found by a search says next to its name. */
export const PAGE_HINT = { version: 'Change Minecraft or loader version', general: 'Sleep, clone, save as template, remove', java: 'Memory, Java arguments, generator and start files' };

/** Whether search `q` (lower case) finds page `id` by what's on it. */
export const pageMatches = (id, q) => !!q && !!PAGE_WORDS[id]?.split(' ').some((w) => w.startsWith(q));

/** The search's heading: the settings it found, or the pages when only
 * those match, or that nothing does. */
export function searchTitle(settings, pages, typed) {
  const [n, what] = settings || !pages ? [settings, 'setting'] : [pages, 'page'];
  return `${n} ${what}${n === 1 ? '' : 's'} matching “${typed}”`;
}

/** The port check for server `id`: on the machine the server runs on, which
 * knows it by the id without its node. */
export function portCheckPath(id, port) {
  const node = nodeOf(id);
  const own = node ? id.slice(node.length + 1) : id;
  return `/servers/port-check?port=${port}&skip=${encodeURIComponent(own)}${node ? `&node=${encodeURIComponent(node)}` : ''}`;
}

/** Whether address `to` (without its #) is still the Settings at `home`
 * (#/server/<id>/settings, any page), so going there keeps what's typed. */
export const inSettings = (to, home) => to === home || to.startsWith(`${home}/`);
