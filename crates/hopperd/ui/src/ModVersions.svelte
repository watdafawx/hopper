<script>
  // Versions and changelogs, as in Hopper desktop (versions.rs): every
  // changelog in one scroll, newest first, each version's line (name, date,
  // its own button) staying at the top while its notes are on screen. In the
  // dialog a list on the left jumps to a version and marks the one being
  // read; the side panel shows the scroll alone.
  import { untrack, tick } from 'svelte';
  import { X, Check, Download, RotateCcw, Undo2, Settings2, Lock, LockOpen, ChevronRight, ChevronDown, Layers } from '@lucide/svelte';
  import { api } from './lib/api.js';
  import { ago } from './lib/browse.js';
  import Changelog from './lib/Changelog.svelte';
  import FilesChanges from './lib/FilesChanges.svelte';
  import { dialog as question } from './lib/dialog.svelte.js';
  import { confirmPackChange, installVersion, resetConfig, setLocked } from './lib/modops.js';
  import { isShown } from './lib/shown.js';

  let { server, mod, dialog = false, onChanged = () => {}, onClose = () => {} } = $props();
  let info = $state(null);
  let error = $state('');
  let busy = $state('');
  // Changelogs by file id: with the list up to the update, older ones as they
  // scroll into view. `{ error }` when one couldn't be read.
  let notes = $state({});
  // The versions with no changelog, in the order they came: the first offers
  // to compare the files, a few compare them.
  let blank = $state([]);
  let earlierOpen = $state({});
  let logBox = $state(null);
  let indexBox = $state(null);
  // The version at the top of the scroll.
  let reading = $state(0);

  // Most changelogs to fetch, and versions to compare the files of, at once.
  const MAX_FETCHES = 4;
  const MAX_SCANS = 5;
  const TEST = { Beta: 'beta', Alpha: 'alpha' };

  const base = $derived(`/servers/${encodeURIComponent(server.id)}`);
  const alive = $derived(['running', 'starting', 'stopping'].includes(server.state));
  const key = $derived(mod.file);
  const when = (d) => ago(d) || (d ? new Date(d).toLocaleDateString(undefined, { year: 'numeric', month: 'short', day: 'numeric' }) : '');
  const installed = $derived(info?.versions.find((v) => v.installed));
  const stem = (f) => (f || '').replace(/\.jar(\.disabled)?$/i, '');

  function keep(id, n) {
    notes[id] = n;
    if (!n.error && !n.same_as && !n.markdown?.trim()) blank.push(id);
  }

  async function load() {
    info = null;
    error = '';
    notes = {};
    blank = [];
    earlierOpen = {};
    if (!mod.source) return;
    try {
      const r = await api(`${base}/mods/changelogs?file=${encodeURIComponent(mod.file)}${mod.to_file ? `&to=${mod.to_file}` : ''}`);
      for (const v of r.versions) if (v.notes) keep(v.file_id, v.notes);
      // At the file asked for, else the update on offer, else the installed one.
      const at = [mod.to_file, r.offer].map((id) => r.versions.findIndex((v) => v.file_id === String(id))).find((i) => i >= 0);
      reading = Math.max(0, at ?? r.versions.findIndex((v) => v.installed));
      info = r;
      // A newer file than the last check knew: the table reads its offers again.
      if (r.list_changed) onChanged(false);
    } catch (e) {
      error = e.message;
    }
  }

  // The versions on screen (or close to it), and how many load now: a fast
  // scroll through a long list only asks for the ones it stops at.
  const near = new Set();
  let loading = 0;
  function pump() {
    for (const id of near) {
      if (loading >= MAX_FETCHES) return;
      if (!notes[id]) fetchNotes(id);
    }
  }
  async function fetchNotes(id) {
    const of = info;
    near.delete(id);
    loading++;
    let n;
    try {
      n = await api(`${base}/mods/changelog?project=${of.project_id}&file=${id}`);
    } catch (e) {
      n = { error: e.message };
    }
    loading--;
    if (of === info) {
      keep(id, n);
      // Notes that grow move what is under the top without a scroll event.
      await tick();
      if (dialog && logBox) follow();
    }
    pump();
  }
  function retry(id) {
    delete notes[id];
    fetchNotes(id);
  }

  const sections = () => logBox?.querySelectorAll(':scope > section') || [];
  function jump(i) {
    // One pixel in: offsets are rounded, and a sliver of the version before
    // would be what the browser holds still while changelogs load.
    logBox.scrollTop = i ? sections()[i].offsetTop + 1 : 0;
    reading = i;
  }
  function follow() {
    const all = sections();
    let i = 0;
    while (i + 1 < all.length && all[i + 1].offsetTop <= logBox.scrollTop + 1) i++;
    reading = i;
  }

  async function install(v, label) {
    // A mod the pack ships: asked first, like its row's Update. One with an
    // ordinary offer isn't the pack's; the same file again changes nothing.
    if (mod.from_pack && !mod.update && !v.installed && !(await confirmPackChange(mod.name, installed?.version || stem(mod.file), v.version, v.older))) return;
    busy = `${label} ${mod.name}`;
    if (await installVersion(base, mod, v.file_id, label, alive, (s) => (busy = s))) {
      onChanged(true);
      if (dialog) onClose();
      else load();
    }
  }

  async function unlock() {
    if (await setLocked(base, [mod], false)) {
      info.locked = false;
      onChanged(false);
    }
  }

  // Again only for another mod: the list hands over new objects on every
  // reload, which mustn't fetch the versions again or lose the place.
  $effect(() => {
    key;
    base;
    untrack(load);
  });

  $effect(() => {
    if (!info || !logBox) return;
    if (dialog) untrack(() => jump(reading));
    near.clear();
    const seen = new IntersectionObserver(
      (es) => {
        for (const e of es) near[e.isIntersecting ? 'add' : 'delete'](e.target.dataset.id);
        pump();
      },
      { root: dialog ? logBox : null, rootMargin: '0px 0px 300px 0px' },
    );
    for (const s of sections()) seen.observe(s);
    return () => seen.disconnect();
  });

  // The version being read stays in sight in the list too.
  $effect(() => {
    indexBox?.children[reading]?.scrollIntoView({ block: 'nearest' });
  });
</script>

{#snippet chip(v)}<span class="chip {TEST[v.release] || (v.release === 'Release' ? 'running' : '')}" class:test={TEST[v.release]}>{v.release}</span>{/snippet}

{#snippet mine()}<span class="chip test inst"><Check size={12} strokeWidth={3} />Installed</span>{/snippet}

{#snippet section(v)}
  {@const n = notes[v.file_id]}
  <section data-id={v.file_id}>
    <div class="line {TEST[v.release] || ''}" class:inst={v.installed}>
      <b class="ell" title={v.name}>{v.title}</b>{@render chip(v)}<span class="small quiet nowrap" title={v.date ? new Date(v.date).toLocaleString() : ''}>{when(v.date)}</span>
      <span class="sp"></span>
      {#if v.installed}{@render mine()}
      {:else}<button class="btn sm act" class:pri={v.file_id === info.offer} disabled={info.locked || !!busy} onclick={() => install(v, v.older ? 'Rolling back' : 'Updating')}>{#if v.older}<Undo2 size={13} />{:else}<Download size={13} />{/if}<span class="ell">{v.older ? 'Roll back to' : 'Update to'} {v.version}</span></button>{/if}
    </div>
    <div class="body col">
      {#if v.installed}
        <div class="row wrap">
          <button class="btn sm" disabled={info.locked || !!busy} title="Download this version again in place of the installed file" onclick={() => install(v, 'Reinstalling')}><RotateCcw size={13} />Reinstall</button>
          <button class="btn sm ghost" title="Move this mod's config files to backups so it writes fresh defaults" onclick={() => resetConfig(base, mod)}><Settings2 size={13} />Reset config</button>
        </div>
      {/if}
      {#if v.many_versions}<div class="tiny many row"><Layers size={11} />{v.many_versions}</div>{/if}
      {#if !n}<div class="small muted row"><span class="spinner blue"></span>Loading the changelog</div>
      {:else if n.error}<div class="row"><span class="err small grow">{n.error}</span><button class="btn sm" onclick={() => retry(v.file_id)}>Try again</button></div>
      {:else if n.same_as}<div class="small muted"><i>Same notes as {n.same_as}</i></div>
      {:else if !n.markdown?.trim()}<FilesChanges {base} file={mod.file} project={info.project_id} version={v.file_id} enabled={info.files_changes} scan={blank.indexOf(v.file_id) < MAX_SCANS} offer={blank[0] === v.file_id} />
      {:else}<Changelog markdown={n.markdown} />{/if}
      {#if n?.earlier_count}
        <button class="row ohead small muted" aria-expanded={!!earlierOpen[v.file_id]} onclick={() => (earlierOpen[v.file_id] = !earlierOpen[v.file_id])}>{#if earlierOpen[v.file_id]}<ChevronDown size={13} />{:else}<ChevronRight size={13} />{/if}Earlier versions ({n.earlier_count})</button>
        {#if earlierOpen[v.file_id]}<Changelog markdown={n.earlier} />{/if}
      {/if}
    </div>
  </section>
{/snippet}

{#snippet status()}Installed {installed?.version || stem(mod.file)}{info ? ` · ${info.behind}` : ''}{/snippet}

{#snippet notices()}
  {#if info?.locked}
    <div class="locknote row small"><Lock size={14} /><span class="grow">Locked: Hopper keeps this version. Unlock it to update or switch.</span><button class="btn sm" onclick={unlock}><LockOpen size={13} />Unlock</button></div>
  {/if}
  {#if busy}<div class="busy small"><span class="spinner"></span>{busy}</div>{/if}
  {#if !mod.source && isShown(mod)}
    <div class="small muted">This jar comes with the modpack, so the pack updates it. There are no versions to pick here.</div>
  {:else if !mod.source}
    <div class="small muted">Hopper doesn't know where this jar is from yet, so there are no versions or changelogs. Identify looks it up on CurseForge and Modrinth.</div>
  {:else if error}
    <div class="err small">{error}</div>
  {:else if !info}
    <div class="small muted row"><span class="spinner blue"></span>Fetching versions</div>
  {/if}
{/snippet}

<svelte:window onkeydown={(e) => dialog && e.key === 'Escape' && !busy && !question.open && onClose()} />

{#if dialog}
  <div class="dialog-back" role="presentation" onclick={(e) => e.target === e.currentTarget && !busy && onClose()}>
    <div class="box popover" class:ready={info} role="dialog" aria-label="Versions and changelogs">
      <div class="head row">
        {#if mod.icon}<img src={mod.icon} alt="" width="40" height="40" />{:else}<span class="ph"></span>{/if}
        <div class="grow"><b class="nm">{mod.name}</b><div class="small muted">{@render status()}</div></div>
        <button class="btn sm ghost icon" title="Close" disabled={!!busy} onclick={onClose}><X size={14} /></button>
      </div>
      <div class="notices col">{@render notices()}</div>
      {#if info}
        <div class="panes">
          <nav class="index" bind:this={indexBox} aria-label="Versions">
            {#each info.versions as v, i (v.file_id)}
              <button class="jump" class:row-sel={i === reading} class:row-hover={i !== reading} class:inst-row={v.installed && i !== reading} aria-current={i === reading} title={v.name} onclick={() => jump(i)}>
                <span class="row"><b class="ell">{v.title}</b>{@render chip(v)}</span>
                <span class="row"><span class="small muted ell">{when(v.date)}</span>{#if v.installed}{@render mine()}{/if}</span>
              </button>
            {/each}
          </nav>
          <!-- svelte-ignore a11y_no_noninteractive_tabindex (a scroll area: the arrow keys scroll it) -->
          <div class="log" bind:this={logBox} onscroll={follow} tabindex="0" role="region" aria-label="Changelogs">
            {#each info.versions as v (v.file_id)}{@render section(v)}{/each}
          </div>
        </div>
      {/if}
    </div>
  </div>
{:else}
  <div class="small muted">{@render status()}</div>
  <div class="col">{@render notices()}</div>
  {#if info}<div class="inl" bind:this={logBox}>{#each info.versions as v (v.file_id)}{@render section(v)}{/each}</div>{/if}
{/if}

<style>
  .box { width: min(840px, 100%); display: flex; flex-direction: column; overflow: hidden; }
  .box.ready { height: 720px; }
  .head { gap: 12px; padding: 14px 18px; flex: none; }
  .head img, .ph { width: 40px; height: 40px; border-radius: var(--radius); background: var(--raise); flex: none; }
  .nm { font-size: 15px; font-weight: 600; overflow-wrap: anywhere; }
  .notices { padding: 0 18px 14px; flex: none; }
  .notices:not(:has(*)) { display: none; }
  .panes { flex: 1; min-height: 0; display: flex; border-top: 1px solid var(--line); }
  .index { width: 210px; flex: none; overflow: auto; border-right: 1px solid var(--line); }
  .jump { display: flex; flex-direction: column; gap: 2px; width: 100%; padding: 8px 14px; text-align: left; border-bottom: 1px solid var(--line); }
  .jump .row { gap: 6px; }
  .log { --under: var(--popover); flex: 1; min-width: 0; overflow: auto; position: relative; }
  .log:focus-visible { outline: none; box-shadow: inset 0 0 0 2px var(--acc); }
  /* So the last version can scroll up to the top too. */
  .log > section:last-child { min-height: 100%; }
  .line { position: sticky; top: 0; z-index: 1; display: flex; align-items: center; gap: 8px; min-height: 48px; padding: 8px 18px; border-top: 2px solid color-mix(in srgb, var(--text) 40%, var(--under)); background: var(--band); --band: color-mix(in srgb, var(--text) 10%, var(--under)); }
  .line b { font-size: 16px; }
  .quiet { color: color-mix(in srgb, var(--text) 80%, var(--under)); }
  /* The installed version: a green chip, row and band. A beta or alpha keeps its own colour on the band. */
  .inst { --test: var(--solid-green); }
  .jump.inst-row { background-color: color-mix(in srgb, var(--solid-green) 12%, transparent); background-image: linear-gradient(var(--solid-green), var(--solid-green)); background-size: 3px calc(100% - 8px); background-position: 0 50%; background-repeat: no-repeat; }
  .jump.inst-row:hover { background-color: var(--hover); }
  /* A beta or alpha: a solid chip here and in the list, and its version's band tinted and barred in the same colour. */
  .beta { --test: var(--solid-violet); }
  .alpha { --test: var(--solid-gold); }
  .chip.test { background: var(--test); color: var(--solid-ink); font-weight: 700; text-transform: uppercase; }
  .line .chip.test { height: 23px; font-size: 13px; }
  .line:is(.beta, .alpha, .inst) { background: color-mix(in srgb, var(--test) 18%, var(--band)); box-shadow: inset 3px 0 var(--test); }
  /* The space under the notes is the section's own, so a line pushed out by the next one keeps it too. */
  section { padding-bottom: 24px; }
  .body { padding: 10px 18px 0; }
  .inl { --under: var(--surface); margin: 0 -14px; }
  .inl .line { padding: 8px 14px; }
  .inl .body { padding: 8px 14px 0; }
  .grow { flex: 1; min-width: 0; }
  .wrap { flex-wrap: wrap; }
  .chip { flex: none; }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .nowrap { white-space: nowrap; flex: none; }
  .act { min-width: 0; max-width: 100%; }
  .act :global(svg) { flex: none; }
  .many { color: var(--t-blue); align-items: flex-start; gap: 4px; }
  .many :global(svg) { flex: none; margin-top: 2px; }
  .ohead { gap: 6px; text-align: left; font-size: 12.5px; }
  .locknote { gap: 8px; background: var(--raise); border-radius: var(--radius-lg); padding: 8px 10px; }
  .icon { padding: 3px 5px; align-self: flex-start; }
  .busy { display: flex; align-items: center; gap: 8px; color: var(--t-gold); }
  .spinner.blue { color: var(--t-blue); }
  /* Little room: a narrower list, then the list above the changelogs, and a version's button on a second line. */
  @media (max-width: 760px) { .index { width: 165px; } .line { flex-wrap: wrap; } }
  @media (max-width: 560px) { .panes { flex-direction: column; } .index { width: auto; height: 28%; border-right: 0; border-bottom: 1px solid var(--line); } }
</style>
