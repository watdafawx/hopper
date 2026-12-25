import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { parse } from 'svelte/compiler';

// A menu item closes its menu, then does its work. The menu's state is null by
// then, and so is everything the template worked out from it: a `{@const}` is
// read again when used, so `act(() => lock(!locked))` threw "Cannot read
// properties of null (reading 'm')" and the click did nothing. The work must
// take what it needs as an argument: `act((m) => lock(m))`.

const kids = (n) =>
  Object.entries(n).flatMap(([k, v]) => (k === 'loc' || !v || typeof v !== 'object' ? [] : (Array.isArray(v) ? v : [v]).filter((x) => x && typeof x === 'object' && (x.type || Array.isArray(x.nodes) || Array.isArray(x.declarations)))));
const walk = (n, f) => {
  f(n);
  kids(n).forEach((k) => walk(k, f));
};
const isFn = (n) => /Function/.test(n.type ?? '');
const bound = (p, out = new Set()) => (walk(p, (n) => n.type === 'Identifier' && out.add(n.name)), out);

/** Names `n` reads that aren't its own parameters, object keys or `.fields`. */
function reads(n, out = new Set()) {
  if (n.type === 'Identifier') out.add(n.name);
  else if (n.type === 'MemberExpression') {
    reads(n.object, out);
    if (n.computed) reads(n.property, out);
  } else if (n.type === 'Property') {
    if (n.computed) reads(n.key, out);
    reads(n.value, out);
  } else if (isFn(n)) {
    const own = new Set(n.params.flatMap((p) => [...bound(p)]));
    for (const x of reads(n.body)) if (!own.has(x)) out.add(x);
  } else kids(n).forEach((k) => reads(k, out));
  return out;
}

/** The variables `n` sets to null (also through a function of `fns`). */
function clears(n, fns, seen = new Set()) {
  const out = new Set();
  walk(n, (x) => {
    if (x.type === 'AssignmentExpression' && x.left.type === 'Identifier' && x.right.type === 'Literal' && x.right.value === null) out.add(x.left.name);
    const f = x.type === 'CallExpression' && x.callee.type === 'Identifier' && !seen.has(x.callee.name) && fns.get(x.callee.name);
    if (f) clears(f.body, fns, new Set([...seen, x.callee.name])).forEach((v) => out.add(v));
  });
  return out;
}

function check(src, name) {
  const ast = parse(src, { modern: true });
  const line = (n) => src.slice(0, n.start).split('\n').length;
  const fns = new Map();
  if (ast.instance) walk(ast.instance.content, (n) => n.type === 'FunctionDeclaration' && fns.set(n.id.name, n));
  // Functions that clear a variable, then call the function they were given.
  const closers = new Map();
  for (const [k, f] of fns) {
    const p = f.params[0]?.type === 'Identifier' && f.params[0].name;
    let calls = false;
    if (p) walk(f.body, (n) => n.type === 'CallExpression' && n.callee.name === p && (calls = true));
    if (calls && clears(f.body, fns).size) closers.set(k, clears(f.body, fns));
  }
  const consts = [];
  walk(ast.fragment, (n) => n.type === 'ConstTag' && n.declaration.declarations.forEach((d) => consts.push([bound(d.id), reads(d.init)])));
  /** `vars` and every `{@const}` worked out from them. */
  const from = (vars) => {
    const all = new Set(vars);
    for (let grew = true; grew; ) {
      grew = false;
      for (const [ids, uses] of consts) for (const id of ids) if (!all.has(id) && [...uses].some((u) => all.has(u))) grew = !!all.add(id);
    }
    return all;
  };
  const found = [];
  const flag = (arrow, gone) => {
    const bad = [...reads(arrow)].filter((x) => gone.has(x));
    if (bad.length) found.push(`${name}:${line(arrow)} reads ${bad.join(', ')} after the menu closed`);
  };
  const calls = (at, closer, gone) => walk(at, (n) => n.type === 'CallExpression' && n.callee.name === closer && n.arguments[0] && flag(fns.get(n.arguments[0].name) ?? n.arguments[0], gone));
  for (const [k, vars] of closers) calls(ast.fragment, k, from(vars));
  // BrowseMenu closes through its page's `onClose`, and hands its items `act`.
  walk(ast.fragment, (n) => {
    if (n.type !== 'Component' || n.name !== 'BrowseMenu') return;
    const prop = (p) => n.attributes.find((a) => a.name === p)?.value?.expression;
    const gone = from(clears(prop('onClose'), fns));
    if (prop('onOpen')) flag(prop('onOpen'), gone);
    calls(n.fragment, 'act', gone);
  });
  return found;
}

test('an item reading its closed menu is flagged, one handed its row is not', () => {
  const page = (item) => `<script>let menu = $state(null); async function act(f) { const m = menu.m; menu = null; await f(m); }</script>
{#if menu}{@const m = menu.m}{@const on = m.on}<button onclick={() => act(${item})}>x</button>{/if}`;
  assert.equal(check(page('(m) => set(m, !on)'), 'x').length, 1);
  assert.equal(check(page('() => set(m)'), 'x').length, 1);
  assert.deepEqual(check(page('(m) => set(m, !m.on)'), 'x'), []);
});

test('no menu item reads its closed menu', () => {
  const dir = new URL('../src/', import.meta.url);
  const pages = fs.readdirSync(dir, { recursive: true }).filter((f) => f.endsWith('.svelte'));
  assert.deepEqual(pages.flatMap((f) => check(fs.readFileSync(new URL(f.replaceAll('\\', '/'), dir), 'utf8'), f)), []);
});
