<script>
  // The "Restart to load" chip's list: what changed while the server runs, one row per mod or
  // pack (desktop's restart_list.rs). Asked for when the popover opens, not with the server list,
  // because the panel reads History to say who did it.
  import { api } from './lib/api.js';
  import { restartTitle } from './lib/syncchip.js';

  // openMod(file): the Mods tab's peek for a mod still on the server; null when it can't open.
  let { server, openMod = null } = $props();
  const sid = $derived(server.id);
  let rows = $state(null);
  let failed = $state(false);

  $effect(() => {
    const id = sid;
    api(`/servers/${encodeURIComponent(id)}/mods/restart-changes`)
      .then((r) => (rows = r.rows))
      .catch(() => (failed = true));
  });

  const detail = (r) => [r.from && r.to ? `${r.from} → ${r.to}` : '', r.by ? `by ${r.by}` : ''].filter(Boolean).join(' · ');
  const TONE = { Added: 'good', 'Turned on': 'good', Updated: 'info', 'Turned off': 'off', Removed: 'bad' };
</script>

<b>{rows ? restartTitle(rows.length) : 'Restart to load'}</b>
{#if rows?.length}
  <div class="rlist" role="list">
    {#each rows as r (r.file)}
      {@const d = detail(r)}
      <div class="rrow row-hover" role="listitem">
        {#if r.icon}<img src={r.icon} alt="" width="20" height="20" loading="lazy" />{:else}<span class="ph sm"></span>{/if}
        {#if openMod && r.kind !== 'Removed'}
          <button class="nmlink ell" title={r.file} onclick={() => openMod(r.file)}>{r.name}</button>
        {:else}
          <span class="ell" title={r.file}>{r.name}</span>
        {/if}
        <span class="grow"></span>
        {#if d}<span class="muted tiny rd" title={d}>{d}</span>{/if}
        <span class="rk {TONE[r.kind]}">{r.kind}</span>
      </div>
    {/each}
  </div>
{:else if failed || rows}
  <span class="muted small">Restart it to load the changes.</span>
{:else}
  <span class="muted small">Checking…</span>
{/if}

<style>
  .rlist { display: flex; flex-direction: column; max-height: 264px; overflow-y: auto; margin: 0 -4px; }
  .rrow { display: flex; align-items: center; gap: 8px; min-height: 30px; padding: 0 4px; border-radius: var(--radius-sm); }
  .rrow img, .rrow .ph { flex: none; width: 20px; height: 20px; border-radius: 4px; }
  .ell { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .nmlink { padding: 0; border: 0; background: none; color: inherit; font: inherit; text-align: left; cursor: pointer; }
  .nmlink:hover { color: var(--ink-acc); }
  .nmlink:focus-visible { outline: 2px solid var(--acc); outline-offset: 1px; border-radius: 2px; }
  .grow { flex: 1 1 0; min-width: 0; }
  .rd { flex: none; max-width: 10rem; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .rk { flex: none; box-sizing: border-box; height: 20px; line-height: 1; display: inline-flex; align-items: center; padding: 0 8px 2px; border-radius: var(--radius-sm); font-size: 11.5px; white-space: nowrap; background: color-mix(in srgb, var(--text) 8%, transparent); color: var(--ink-muted); }
  .rk.good { background: var(--green-dim); color: var(--ink-green); }
  .rk.info { background: var(--blue-dim); color: var(--ink-blue); }
  .rk.bad { background: var(--red-dim); color: var(--ink-red); }
</style>
