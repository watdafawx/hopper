<script>
  // Remove's question and its Undo, as in Hopper desktop: "Remove X?" with
  // the mods that need it and the libraries nothing else needs (both offered,
  // never ticked; drag down the boxes to tick several), then "Removed X"
  // with Undo for a few seconds.
  // Put once on a page that removes mods (lib/modops.js asks through it).
  import { onMount } from 'svelte';
  import { Trash2, TriangleAlert, Undo2, X } from '@lucide/svelte';
  import BrowsePack from './BrowsePack.svelte';
  import { removing, answerRemove } from './lib/modsremove.svelte.js';
  import { plan, tickAll, serverIntro, needHeading, spareHeading, removeLabel } from './lib/removeplan.js';
  import { undoRemove } from './lib/modops.js';
  import { toast } from './lib/toast.svelte.js';
  import { paintDown, paintOver, paintClick } from './lib/dragpick.svelte.js';

  let ticked = $state(new Set());
  // The server's answer: { graph, mods }, null while it checks.
  let info = $state.raw(null);
  // The mod open beside the question: { source, id }.
  let peek = $state(null);
  let okBtn = $state();
  let undoing = $state(false);
  let timer;

  onMount(() => {
    removing.hosts++;
    return () => {
      removing.hosts--;
      answerRemove(null);
    };
  });

  const q = $derived(removing.ask);
  // A new question starts with nothing extra ticked.
  $effect(() => {
    const ask = q;
    if (!ask) return;
    ticked = new Set();
    info = null;
    peek = null;
    ask.load.then((r) => removing.ask === ask && (info = r));
    queueMicrotask(() => okBtn?.focus());
  });

  const view = $derived(q && info ? plan(info.graph, q.files, ticked) : { need: [], spare: [], ticked: new Set() });
  const count = $derived(q ? q.files.length + view.ticked.size : 0);
  const tickedAll = $derived(view.need.length > 0 && view.need.every((f) => view.ticked.has(f)));

  // What is no longer listed isn't ticked any more.
  const keep = (set) => (ticked = plan(info.graph, q.files, set).ticked);
  function set(list, i, on) {
    const f = list[i];
    if (!f || ticked.has(f) === on) return;
    const s = new Set(ticked);
    on ? s.add(f) : s.delete(f);
    keep(s);
  }
  const setNeed = (i, on) => set(view.need, i, on);
  const setSpare = (i, on) => set(view.spare, i, on);
  function selectAll(on) {
    keep(on ? tickAll(info.graph, q.files, ticked) : new Set([...ticked].filter((f) => !view.need.includes(f))));
  }

  const modOf = (file) => info?.mods[file] || { name: file, icon: '', source: '', project: '' };
  const open = (m) => (peek = { source: m.source, id: m.project });

  // The Undo stays a few seconds, as desktop's toast.
  $effect(() => {
    const u = removing.undo;
    clearTimeout(timer);
    if (u) timer = setTimeout(() => removing.undo === u && (removing.undo = null), 9000);
    return () => clearTimeout(timer);
  });

  async function undo() {
    const u = removing.undo;
    if (!u || undoing) return;
    undoing = true;
    removing.undo = null;
    await undoRemove(u);
    undoing = false;
  }

  function keys(e) {
    if (e.key === 'Escape') {
      e.stopPropagation();
      if (peek) peek = null;
      else answerRemove(null);
    }
  }
</script>

{#snippet modName(m)}
  {#if m.icon}<img src={m.icon} alt="" width="18" height="18" loading="lazy" />{:else}<span class="ph"></span>{/if}
  <span class="ell">{m.name}</span>
{/snippet}

{#snippet link(m, file)}
  {#if m.project}
    <button type="button" class="ml" title={file} onclick={() => open(m)}>{@render modName(m)}</button>
  {:else}
    <span class="ml" title={file}>{@render modName(m)}</span>
  {/if}
{/snippet}

{#snippet rows(list, group, setAt)}
  {#each list as file, i (file)}
    {@const m = modOf(file)}
    {@const on = view.ticked.has(file)}
    <div class="row orow row-hover" role="presentation" onpointerenter={(e) => paintOver(e, group, i, setAt)}>
      <input type="checkbox" aria-label={m.name} checked={on} onpointerdown={(e) => paintDown(e, group, i, !on, setAt)} onclick={(e) => paintClick(e, () => setAt(i, !on))} />
      {@render link(m, file)}
    </div>
  {/each}
{/snippet}

{#if q}
  <div class="dialog-back" role="presentation" onclick={(e) => e.target === e.currentTarget && answerRemove(null)} onkeydown={keys}>
    <div class="pair">
      <form class="box popover" onsubmit={(e) => { e.preventDefault(); answerRemove([...view.ticked]); }}>
        <h3 class="row">
          {#if q.files.length === 1}
            <span>Remove</span>
            <span class="row title">{@render link({ ...modOf(q.files[0]), name: q.name, icon: q.icon }, q.files[0])}<span>?</span></span>
          {:else}
            Remove {q.name}?
          {/if}
        </h3>
        <p class="small">{serverIntro(count)}</p>
        {#if !info || view.need.length || view.spare.length}
          <div class="lists">
            {#if view.need.length}
              <div class="sec">
                <div class="row head">
                  <div class="row nh" class:warn={!tickedAll}>
                    {#if !tickedAll}<TriangleAlert size={14} />{/if}
                    <span>{needHeading(view.need.length, q.files.length, tickedAll)}</span>
                  </div>
                  {#if view.need.length > 1}
                    <label class="row all"><input type="checkbox" checked={tickedAll} onchange={(e) => selectAll(e.currentTarget.checked)} />Select all</label>
                  {/if}
                </div>
                {@render rows(view.need, 'need', setNeed)}
              </div>
            {/if}
            {#if view.spare.length}
              <div class="sec">
                <div class="row head"><div class="nh">{spareHeading(view.spare.length)}</div></div>
                {@render rows(view.spare, 'spare', setSpare)}
              </div>
            {/if}
            {#if !info}
              <div class="row small muted checking"><span class="spinner"></span>Checking what the other mods need…</div>
            {/if}
          </div>
        {/if}
        <div class="row end">
          <button type="button" class="btn" onclick={() => answerRemove(null)}>Cancel</button>
          <button class="btn danger" bind:this={okBtn}><Trash2 size={13} />{removeLabel(count)}</button>
        </div>
      </form>
      {#if peek}
        <div class="peek popover">
          {#key peek}<BrowsePack source={peek.source} id={peek.id} type="mods" onBack={() => (peek = null)} />{/key}
        </div>
      {/if}
    </div>
  </div>
{/if}

{#if removing.undo}
  <!-- Above the panel's own toast when both show. -->
  <div class="toast undo" class:up={!!toast.text} role="status">
    <span class="grow">{removing.undo.text}</span>
    <button class="btn sm" disabled={undoing} onclick={undo}><Undo2 size={13} />Undo</button>
    <button class="btn sm ghost icon" title="Close" onclick={() => (removing.undo = null)}><X size={13} /></button>
  </div>
{/if}

<style>
  .pair { display: flex; gap: 14px; align-items: flex-start; max-width: 100%; }
  .box { width: min(460px, calc(100vw - 32px)); display: flex; flex-direction: column; gap: 12px; padding: 18px; max-height: calc(100dvh - var(--dialog-top) - 16px); }
  .box h3 { margin: 0; font-size: 15px; font-weight: 600; gap: 6px; min-width: 0; }
  .title { gap: 0; min-width: 0; }
  /* Long lists scroll; the intro and the buttons stay in view. */
  .lists { display: flex; flex-direction: column; gap: 12px; overflow: auto; min-height: 0; flex: 0 1 auto; }
  .sec { display: flex; flex-direction: column; flex: none; }
  .head { gap: 8px; align-items: flex-start; padding-bottom: 4px; font-size: 12.5px; }
  .nh { flex: 1; min-width: 0; gap: 8px; align-items: flex-start; font-weight: 600; }
  .nh :global(svg) { flex: none; margin-top: 2px; }
  .warn { color: var(--ink-gold); }
  .all { flex: none; gap: 6px; cursor: pointer; }
  .orow { gap: 8px; padding: 3px 4px; border-radius: var(--radius); font-size: 12.5px; }
  input[type='checkbox'] { width: 15px; height: 15px; accent-color: var(--acc); flex: none; cursor: pointer; }
  .ml { display: flex; align-items: center; gap: 6px; min-width: 0; font: inherit; color: inherit; background: none; border: 0; padding: 0; text-align: left; }
  button.ml { cursor: pointer; }
  button.ml:hover { color: var(--t-acc); }
  .ml img, .ph { width: 18px; height: 18px; border-radius: var(--radius-sm); background: var(--raise); flex: none; }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .checking { gap: 8px; }
  .peek { width: 460px; max-width: calc(100vw - 32px); flex: none; height: calc(100dvh - var(--dialog-top) - 24px); overflow: auto; }
  @media (max-width: 1000px) { .peek { position: fixed; right: 16px; top: var(--dialog-top); z-index: 61; } }
  .end { justify-content: flex-end; flex: none; }
  .grow { flex: 1; min-width: 0; }
  .undo { align-items: center; }
  .undo.up { bottom: calc(74px + var(--ndock-h, 0px)); }
  .icon { padding: 3px 5px; }
</style>
