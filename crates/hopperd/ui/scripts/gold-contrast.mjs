// Amber (--ink-gold / --t-gold) small text contrast for every theme, on the 5
// surfaces and on the gold tint. Mirrors the formula in app.css: light themes
// pull the gold 50% toward black, dark ones mix it 60% with white.
//
//   node scripts/gold-contrast.mjs            prints the table
//   node scripts/gold-contrast.mjs --check    exits 1 when any ratio is < 4.5
import { readFileSync } from 'node:fs';
import { MIN, rgb, mix, ratio, surfaces, worst } from '../src/lib/ink.js';

const themes = JSON.parse(readFileSync(new URL('../src/lib/themes.json', import.meta.url), 'utf8'));
const rows = themes.map((t) => {
  const gold = rgb(t.warning);
  const ink = t.dark ? mix(gold, 60, [255, 255, 255]) : mix(gold, 50, [0, 0, 0]);
  const surf = surfaces(t);
  return { name: t.name, plain: worst(gold, surf, gold), ink: worst(ink, surf, gold), page: ratio(ink, surf.page) };
});
console.log('| Theme | Plain gold worst | Gold text worst (5 surfaces + tint) | On page |\n|---|---|---|---|');
for (const r of rows) console.log(`| ${r.name} | ${r.plain.toFixed(2)} | ${r.ink.toFixed(2)} | ${r.page.toFixed(2)} |`);
const bad = rows.filter((r) => r.ink < MIN);
console.log(`\n${rows.length} themes. Gold text below ${MIN}:1 anywhere: ${bad.length}.`);
if (process.argv.includes('--check') && bad.length) process.exit(1);
