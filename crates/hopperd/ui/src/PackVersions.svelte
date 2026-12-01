<script>
  // A server's modpack versions and changelogs, as Hopper desktop's
  // Versions window: how far behind it is, then every version newest first
  // with its changelog. "Update to this" on a newer one and "Switch to
  // this" on an older one open the update window for that version.
  import { X, Download, Server, ChevronDown, ChevronRight, Package, ExternalLink, ArrowRightLeft, GitCompare } from '@lucide/svelte';
  import { untrack } from 'svelte';
  import { api } from './lib/api.js';
  import { ago } from './lib/browse.js';
  import BrowseRich from './BrowseRich.svelte';
  import { dialog } from './lib/dialog.svelte.js';

  let { server, check, onPick, onClose } = $props();
  const pack = $derived(check.pack);
  const cur = $derived(pack.current);
  const versions = $derived(check.versions?.length ? check.versions : [...(check.newer || []), cur]);
  const newer = $derived(check.newer || []);
  const ix = (v) => versions.findIndex((x) => x.id === v.id);
  const curIx = $derived(ix(cur));

  let logs = $state({});
  let open = $state(untrack(() => ({ [check.newer?.[0]?.id ?? check.pack.current.id]: true })));
  let mrLogs = null;

  async function loadLog(v) {
    if (logs[v.id]) return;
    logs[v.id] = 'loading';
    try {
      if (pack.source === 'modrinth') {
        mrLogs ??= api(`/browse/versions?source=modrinth&id=${encodeURIComponent(pack.project)}`).then((r) => Object.fromEntries((r.versions || []).map((x) => [x.id, x.changelog])));
        logs[v.id] = (await mrLogs)[v.id] || [];
      } else {
        logs[v.id] = (await api(`/browse/changelog?id=${encodeURIComponent(pack.project)}&file=${encodeURIComponent(v.id)}`)).changelog || [];
      }
    } catch (e) {
      logs[v.id] = { error: e.message };
    }
  }
  $effect(() => {
    for (const v of versions) if (open[v.id]) untrack(() => loadLog(v));
  });

  // A running server can't change version: as in the update window and
  // desktop, it's stopped by the player, not for them.
  const alive = $derived(['running', 'starting', 'stopping'].includes(server.state));
  const why = (v) =>
    alive ? 'Stop the server first'
      : !pack.updatable ? "Modrinth packs don't publish server packs, so the server can't change version in place."
      : !v.server_files ? 'No server pack for this version.'
        : '';
  const verb = (v) => (curIx >= 0 && ix(v) > curIx ? 'Switch to this' : 'Update to this');

  // How Update and Switch treat the server's changes, remembered per server.
  let clean = $state(null);
  api(`/settings/pack-switch?server=${encodeURIComponent(untrack(() => server.id))}`).then((s) => (clean = s.clean), () => (clean = true));
  function setClean(on) {
    clean = on;
    api('/settings/pack-switch', { method: 'PUT', body: { server: server.id, clean: on } }).catch(() => {});
  }
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && !e.defaultPrevented && !dialog.open && (e.preventDefault(), onClose())} />

<div class="dialog-back" role="presentation" onclick={(e) => e.target === e.currentTarget && onClose()}>
  <div class="box popover col">
    <h3 class="row">Versions and changelogs<span class="sp"></span><button class="btn sm ghost icon" title="Close" onclick={onClose}><X size={14} /></button></h3>
    <div class="row hd">
      {#if pack.icon}<img class="pi" src={pack.icon} alt="" width="40" height="40" />{:else}<span class="pi ph"><Package size={18} /></span>{/if}
      <div class="col g2 grow">
        <b>{pack.name}</b>
        <span class="small subtle ell">{cur.file_name || cur.name}{newer.length ? `  →  ${newer[0].file_name || newer[0].name}` : ''}</span>
      </div>
      {#if pack.page}<a class="btn sm ghost" href={pack.page} target="_blank" rel="noreferrer noopener"><ExternalLink size={13} />Pack page</a>{/if}
    </div>
    <div class="row">
      {#if newer.length}
        <b class="behind">{newer.length} version{newer.length === 1 ? '' : 's'} behind</b>
        <button class="btn sm pri" disabled={!!why(newer[0])} title={why(newer[0])} onclick={() => onPick(newer[0].id)}><Download size={13} />Update to {newer[0].name}</button>
      {:else}<span class="small subtle">Up to date: {server.name} runs the newest version.</span>{/if}
      {#if pack.updatable && clean != null}
        <span class="sp"></span>
        <div class="seg" role="tablist" aria-label="How updates treat the server's changes">
          <button role="tab" aria-selected={clean} class:on={clean} onclick={() => setClean(true)}>Clean update</button>
          <button role="tab" aria-selected={!clean} class:on={!clean} onclick={() => setClean(false)}>Keep the server's changes</button>
        </div>
      {/if}
    </div>
    {#if pack.updatable && clean != null}
      <div class="tiny muted">{clean
        ? "Like the CurseForge app: every pack mod and pack file becomes the new version's. The server's own mods, worlds and server.properties stay. Undo from History."
        : "Update and Switch open a preview first, to pick which of the server's edits stay."}</div>
    {/if}

    <div class="scroll col">
      {#each versions as v, i (v.id)}
        {@const installed = v.id === cur.id}
        {@const top = i === 0 && !installed}
        <div class="ver" class:top class:installed>
          <div class="row">
            <button class="vh row grow" onclick={() => (open = { ...open, [v.id]: !open[v.id] })}>
              {#if open[v.id]}<ChevronDown size={14} />{:else}<ChevronRight size={14} />{/if}
              <b class="ell">{v.name}</b>
              <span class="chip xs">{v.type ? v.type[0].toUpperCase() + v.type.slice(1) : 'Release'}</span>
              {#if installed}<span class="chip running xs">Installed</span>{/if}
              {#if v.server_files}<span class="chip lan xs" title="This version has a server pack"><Server size={11} />Server files</span>{/if}
              {#if pack.updatable && !v.server_files}<span class="chip xs" title="The author didn't publish a server pack for this version">No server files</span>{/if}
              <span class="tiny muted">{ago(v.date)}</span>
            </button>
            {#if !installed}
              {#if clean}<button class="btn sm ghost" disabled={!!why(v)} title="See what changes before switching, and which of the server's edits stay" onclick={() => onPick(v.id, true)}><GitCompare size={13} />Compare first</button>{/if}
              <button class="btn sm" class:pri={top} disabled={!!why(v)} title={why(v)} onclick={() => onPick(v.id)}>
                {#if verb(v) === 'Switch to this'}<ArrowRightLeft size={13} />{:else}<Download size={13} />{/if}{verb(v)}
              </button>
            {/if}
          </div>
          {#if open[v.id]}
            <div class="notes small">
              {#if logs[v.id] === 'loading' || !logs[v.id]}<span class="muted row"><span class="spinner"></span>Loading the changelog</span>
              {:else if logs[v.id].error}<span class="muted">Couldn't load the changelog: {logs[v.id].error}</span>
              {:else}<BrowseRich blocks={logs[v.id]} empty="No changelog for this version." />{/if}
            </div>
          {/if}
        </div>
      {/each}
    </div>
  </div>
</div>

<style>
  .box { width: min(820px, 100%); height: calc(100dvh - var(--dialog-top) - 24px); gap: 12px; padding: 14px; }
  .box h3 { margin: 0; font-size: 15px; font-weight: 600; }
  .hd { gap: 12px; }
  .pi { border-radius: var(--radius); background: var(--raise); flex: none; display: grid; place-items: center; width: 40px; height: 40px; }
  .g2 { gap: 2px; min-width: 0; }
  .grow { flex: 1; min-width: 0; }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .behind { color: var(--t-acc); }
  .scroll { overflow: auto; min-height: 0; flex: 1; gap: 8px; padding-right: 4px; }
  .ver { border: 1px solid var(--line); border-radius: var(--radius-lg); padding: 8px 12px; display: flex; flex-direction: column; gap: 8px; }
  .ver.top { border-color: var(--acc); }
  .ver.installed { background: #ffffff06; }
  .vh { gap: 8px; text-align: left; }
  .vh:hover b { color: var(--t-acc); }
  .chip.xs { font-size: 10.5px; height: 18px; padding: 0 6px 2px; }
  .notes { padding: 4px 4px 4px 22px; overflow-wrap: anywhere; }
  .icon { padding: 3px 5px; }
  .seg { display: inline-flex; background: var(--base); border-radius: var(--radius); padding: 2px; gap: 2px; flex: none; }
  .seg button { padding: 3px 10px; font-size: 12.5px; color: var(--subtle); border-radius: var(--radius-sm); }
  .seg button.on { background: var(--raise); color: var(--text); box-shadow: 0 0 0 1px var(--line2); }
</style>
