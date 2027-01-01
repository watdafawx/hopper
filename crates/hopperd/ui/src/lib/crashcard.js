// Plain words and numbers for the crash card (CrashCard.svelte), kept apart
// from the page so they can be tested. The verdict, stage, evidence and the
// rest come from the panel as the engine worked them out (design/crash-card.md).

/** Where the stop marker sits on the bar: the middle of its stage's column, in percent. */
export const stopAt = (stage, labels) => ((Math.max(0, labels.indexOf(stage)) + 0.5) / labels.length) * 100;

/** The engine's stage names, in bar order. */
export const STAGES = ['java', 'loader', 'mods', 'menu', 'world'];
/** `Stage::labels(server = true)`. */
export const SERVER_LABELS = ['Java', 'Mod loader', 'Loading mods', 'Preparing the world', 'Running'];

/** "while starting" until the server was up and running. */
export const whileWhat = (stage) => (stage === 'world' ? 'while running' : 'while starting');

/** What the ticker ends on, by case. */
export function tickerEnd(verdict, headline, memory = false) {
  if (memory) return 'Stopped: out of memory';
  if (verdict.case === 'sure') return `Stopped: ${verdict.suspect.name}`;
  if (verdict.case === 'narrowed') return verdict.candidates.length === 1 ? `Stopped: ${verdict.candidates[0].name}?` : `One of ${verdict.candidates.length} mods`;
  return headline ? 'Stopped: a missing mod' : "A mod Hopper can't name";
}

/** Up to `n` mod names passing on the ticker, spread over the list (the same ones every time). */
export function passing(names, n = 7) {
  const list = [...new Set(names.filter(Boolean))];
  if (list.length <= n) return list;
  return Array.from({ length: n }, (_, i) => list[Math.floor((i * list.length) / n)]);
}

/** One line of "Since it last worked". */
export function changeText(e) {
  const v = e.from && e.to ? ` (${e.from} → ${e.to})` : e.to && e.kind !== 'removed' ? ` (${e.to})` : '';
  switch (e.kind) {
    case 'added': return `${e.name} added${v}`;
    case 'updated': return `${e.name} updated${v}`;
    case 'rolled_back': return `${e.name} rolled back${v}`;
    case 'removed': return `${e.name} removed`;
    case 'turned_on': return `${e.name} turned on`;
    case 'turned_off': return `${e.name} turned off`;
    default: return e.name;
  }
}

/** The one sentence under "We're sure": the two checks that carry it, else the rules' own reason. */
export function sureWhy(card) {
  const yes = (c) => card.evidence.some((e) => e.check === c && e.yes);
  if (!card.verdict.suspect?.turn_on?.length && yes('first_to_fail') && yes('names_one')) return 'Its own error came first and names only this mod.';
  return card.verdict.suspect?.why || '';
}

/** "Turn X back on", with the mods it needs counted in. */
export function onLabel(c) {
  const n = (c.turn_on?.length || 1) - 1;
  if (!n) return `Turn ${c.name} back on`;
  return `Turn ${c.name} and the ${n === 1 ? 'mod' : `${n} mods`} it needs back on`;
}

/** "Turn off X", "Turn off X and its 2 add-ons", or with other mods that need it
 * "Turn off X and the 2 mods that need it" (its add-ons counted in). */
export function offLabel(c, short = false) {
  const n = c.add_ons?.length || 0;
  const need = c.needed_by?.length || 0;
  const who = short ? 'it' : c.name;
  if (need) return `Turn off ${who} and the ${n + need === 1 ? 'mod that needs' : `${n + need} mods that need`} it`;
  return n ? `Turn off ${who} and its ${n === 1 ? 'add-on' : `${n} add-ons`}` : `Turn off ${who}`;
}

/** A mod the card names that was removed from the folder since the crash: it still counts,
 * and the card says so instead of a button ("X was removed on 18 Dec"). Else null. */
export function removedText(c) {
  if (c.now !== 'gone') return null;
  if (!c.gone_since) return `${c.name} was removed since the crash`;
  const day = new Date(c.gone_since * 1000).toLocaleDateString('en-GB', { day: 'numeric', month: 'short' });
  return `${c.name} was removed on ${day}`;
}

/** The lines the excerpt shows, with a gap marker between lines that aren't next to each other. */
export function withGaps(lines) {
  const out = [];
  let prev = null;
  for (const l of lines) {
    if (prev !== null && l.number > prev + 1) out.push({ gap: true, number: `gap-${l.number}` });
    out.push(l);
    prev = l.number;
  }
  return out;
}

/** How the files rows can be opened: the editor reads plain text only. */
export const openable = (rel) => !!rel && !/\.(gz|zip)$/i.test(rel);
