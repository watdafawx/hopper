<script>
  // "Review N updates", as in Hopper desktop: updates grouped Patch, Major
  // and Alpha / beta, each ticked by default except test versions and ones
  // whose new file would stop the server loading; each row opens what
  // changed.
  import { X, ChevronDown, ChevronRight, Download, ArrowRight, TriangleAlert, Lock } from '@lucide/svelte';
  import { untrack } from 'svelte';
  import { api } from './lib/api.js';
  import Changelog from './lib/Changelog.svelte';
  import { dialog } from './lib/dialog.svelte.js';
  import { problems } from './lib/modops.js';
  import { paintDown, paintOver, paintClick } from './lib/dragpick.svelte.js';

  let { server, updates, mods = [], busy = '', onApply, onClose } = $props();
  const GROUPS = [
    ['patch', 'Small fixes', 'running', 'small changes on the version you have'],
    ['major', 'Bigger updates', 'starting', 'new versions: worth a look at what changed'],
    ['pre', 'Alpha / beta', 'crashed', 'test versions, not marked as releases'],
  ];
  // Ticked when the dialog opens; later changes are the user's.
  // A version the user locked out (Lock 1.2.3) is left out too.
  const keptOut = (u) => mods.some((m) => m.project_id === u.project_id && m.locked_version && m.locked_version === u.file);
  // A mod that would be broken but is updating too doesn't hold this one
  // back: the downloaded jars settle it.
  const stops = (u) => {
    const updating = new Set(updates.map((x) => x.name.toLowerCase()));
    return u.issues?.length || u.breaks?.some((b) => !updating.has(b.name.toLowerCase()));
  };
  let picked = $state(untrack(() => new Set(updates.filter((u) => !u.pre_skip && !stops(u) && !keptOut(u)).map((u) => u.project_id))));
  let open = $state(null);
  let notes = $state({});

  const base = $derived(`/servers/${encodeURIComponent(server.id)}`);
  const icon = (u) => mods.find((m) => m.project_id === u.project_id)?.icon;
  const groups = $derived(GROUPS.map(([k, label, tint, about]) => ({ k, label, tint, about, rows: updates.filter((u) => (u.risk || 'major') === k).sort((a, b) => a.name.localeCompare(b.name)) })).filter((g) => g.rows.length));
  const bad = $derived(updates.filter((u) => problems(u).length).length);

  async function toggleNotes(u) {
    open = open === u.project_id ? null : u.project_id;
    if (open && notes[u.project_id] == null) {
      notes[u.project_id] = '…';
      try {
        notes[u.project_id] = (await api(`${base}/mods/changelog?full=1&project=${u.project_id}&file=${u.file_id}`)).markdown || '';
      } catch {
        notes[u.project_id] = '';
      }
    }
  }

  // Pressed on a tick box and dragged down the list: each row takes the same.
  function set(id, on) {
    if (picked.has(id) === on) return;
    const s = new Set(picked);
    on ? s.add(id) : s.delete(id);
    picked = s;
  }

  // Rows in the order shown, across the groups, for painting.
  const order = $derived(groups.flatMap((g) => g.rows.map((u) => u.project_id)));
  const paintAt = (i, v) => order[i] != null && set(order[i], v);

  function flip(id) {
    const s = new Set(picked);
    s.has(id) ? s.delete(id) : s.add(id);
    picked = s;
  }

  function group(g, on) {
    const s = new Set(picked);
    for (const u of g.rows) on ? s.add(u.project_id) : s.delete(u.project_id);
    picked = s;
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && !busy && !dialog.open && onClose()} />

<div class="dialog-back" role="presentation" onclick={(e) => e.target === e.currentTarget && !busy && onClose()}>
  <div class="box popover col">
    <h3 class="row">Review {updates.length} update{updates.length === 1 ? '' : 's'}<span class="sp"></span><button class="btn sm ghost icon" title="Close" disabled={!!busy} onclick={onClose}><X size={14} /></button></h3>
    <div class="small subtle">The jars they replace go to Mods › History, so each one can be rolled back.{server.state === 'running' ? ' Restart the server afterwards to load them.' : ''}</div>
    <div class="row wrap small">
      {#each groups as g (g.k)}<span class="row gap4"><span class="chip {g.tint}">{g.label}</span><span class="muted">{g.rows.filter((u) => picked.has(u.project_id)).length} of {g.rows.length}</span></span>{/each}
    </div>
    {#if bad}<div class="row small redt"><TriangleAlert size={14} />Some updates conflict with installed mods. Any that still can't load after downloading stay as they are.</div>{/if}
    <div class="list">
      {#each groups as g (g.k)}
        {@const all = g.rows.every((u) => picked.has(u.project_id))}
        <div class="gh row">
          <input type="checkbox" checked={all} onchange={() => group(g, !all)} />
          <span class="chip {g.tint}">{g.label}</span><span class="tiny muted ell">{g.rows.length} {g.rows.length === 1 ? 'mod' : 'mods'} · {g.about}</span>
        </div>
        {#each g.rows as u (u.project_id)}
          {@const on = picked.has(u.project_id)}
          <div class="u row-hover" class:dim={!on} role="presentation" onpointerenter={(e) => paintOver(e, 'review', order.indexOf(u.project_id), paintAt)}>
            <div class="row">
              <input type="checkbox" checked={on} onpointerdown={(e) => paintDown(e, 'review', order.indexOf(u.project_id), !on, paintAt)} onclick={(e) => paintClick(e, () => flip(u.project_id))} />
              {#if icon(u)}<img src={icon(u)} alt="" width="20" height="20" loading="lazy" />{:else}<span class="ph"></span>{/if}
              <button class="nm grow" onclick={() => toggleNotes(u)} title="What changed">{#if open === u.project_id}<ChevronDown size={13} />{:else}<ChevronRight size={13} />{/if}<span class="ell">{u.name}</span></button>
              <span class="vchip"><span class="ell muted">{u.from}</span><ArrowRight size={11} /><span class="ell to">{u.to}</span></span>
            </div>
            {#if keptOut(u)}<div class="kept tiny muted" title="Keep this version: the update stays listed, but only installs when ticked here or with Shift+click"><Lock size={11} />{u.to} is locked: you keep {u.from}</div>{/if}
            {#if problems(u).length}<div class="prob tiny" title="{problems(u).join('; ')}. Hopper doesn't add or turn on mods with an update."><TriangleAlert size={11} /><span class="ell">{problems(u).join('; ')}</span></div>{/if}
            {#if open === u.project_id}<div class="notes">{#if notes[u.project_id] === '…'}<span class="small muted">Loading…</span>{:else}<Changelog markdown={notes[u.project_id]} />{/if}</div>{/if}
          </div>
        {/each}
      {/each}
    </div>
    {#if busy}<div class="small gold row"><span class="spinner"></span>{busy}</div>{/if}
    <div class="row end">
      <button class="btn" disabled={!!busy} onclick={onClose}>Cancel</button>
      <button class="btn pri" disabled={!picked.size || !!busy} onclick={() => onApply([...picked])}><Download size={14} />Update {picked.size}</button>
    </div>
  </div>
</div>

<style>
  .box { width: min(680px, 100%); max-height: calc(100vh - var(--dialog-top) - 16px); gap: 10px; padding: 18px; }
  .box h3 { margin: 0; font-size: 15px; font-weight: 600; }
  .list { overflow: auto; display: flex; flex-direction: column; gap: 2px; min-height: 0; }
  .gh { gap: 8px; padding: 8px 4px 4px; }
  .gap4 { gap: 4px; }
  .u { padding: 4px 4px 4px 24px; border-radius: var(--radius); }
  .u.dim .nm, .u.dim img, .u.dim .vchip { opacity: 0.55; }
  .u img, .ph { width: 20px; height: 20px; border-radius: var(--radius-sm); background: var(--raise); flex: none; }
  .nm { display: flex; gap: 6px; align-items: center; text-align: left; min-width: 0; font-size: 13px; }
  .grow { flex: 1; }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .vchip { display: inline-flex; align-items: center; gap: 4px; max-width: 240px; min-width: 0; padding: 1px 7px; border-radius: var(--radius-sm); background: var(--acc-dim); font-size: 11.5px; color: var(--ink-acc); flex: none; }
  .to { color: var(--t-acc); }
  .prob { display: flex; align-items: center; gap: 4px; color: var(--red-text); margin: 2px 0 0 52px; min-width: 0; }
  .kept { display: flex; align-items: center; gap: 4px; margin: 2px 0 0 52px; }
  .redt { color: var(--red-text); gap: 6px; }
  .wrap { flex-wrap: wrap; }
  .notes { margin: 6px 0 2px 52px; background: var(--base); border: 1px solid var(--line); border-radius: var(--radius); padding: 6px 10px; max-height: 240px; overflow: auto; overflow-wrap: anywhere; }
  .end { justify-content: flex-end; }
  .icon { padding: 3px 5px; }
  .gold { color: var(--t-gold); }
  input[type='checkbox'] { width: 15px; height: 15px; accent-color: var(--acc); flex: none; }
</style>
