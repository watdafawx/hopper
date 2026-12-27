<script>
  // World damage after a power cut (hopper_core::worldcheck), in the notice
  // slot: what broke and the repair, or what was repaired.
  import { TriangleAlert, ShieldCheck } from '@lucide/svelte';
  import { post } from './lib/api.js';
  import { say } from './lib/toast.svelte.js';
  import Notice from './lib/Notice.svelte';
  import { mainClass } from './lib/noticeorder.js';

  let { server, canAct = false, start } = $props();
  const w = $derived(server.world_check);
  const stopped = $derived(server.state === 'stopped' || server.state === 'crashed');
  let busy = $state(false);

  const places = (n) => (n === 1 ? '1 damaged place' : `${n} damaged places`);
  const when = (secs) => new Date(secs * 1000).toLocaleString([], { weekday: 'short', hour: '2-digit', minute: '2-digit' });

  async function act(what, then) {
    if (busy) return;
    busy = true;
    try {
      await post(`/servers/${encodeURIComponent(server.id)}/world-check`, what);
      then?.();
    } catch (e) {
      say(e.message, true);
    }
    busy = false;
  }
</script>

{#if w?.damaged?.length}
  <Notice id="world-damaged" tier="stop" icon={TriangleAlert} title="The power cut damaged this world" subject="{places(w.damaged.length)} can't be read" primary={canAct && w.backup_at ? fix : null} actions={canAct ? anyway : null} details={info} />
{:else if w?.fixed?.length}
  <Notice id="world-fixed" tier="info" icon={ShieldCheck} title="Fixed {places(w.fixed.length)} after the power cut" subject="From the backup of {when(w.fixed_from)}" actions={canAct && w.can_undo ? undo : null} details={info} onclose={canAct ? () => act({ do: 'dismiss' }) : null} closable={canAct} />
{/if}

{#snippet fix(fit)}<button class={mainClass(fit)} disabled={busy || !stopped} onclick={() => act({ do: 'fix' })}>{w.damaged.length === 1 ? 'Fix this place' : `Fix these ${w.damaged.length} places`}</button>{/snippet}
{#snippet anyway()}<button class="btn sm" disabled={busy || !stopped} onclick={() => act({ do: 'start_anyway' }, start)}>Start anyway</button>{/snippet}
{#snippet undo()}<button class="btn sm" disabled={busy || !stopped} onclick={() => act({ do: 'undo' })}>Undo</button>{/snippet}
{#snippet info()}
  <div class="col small wc">
    {#each w.damaged.length ? w.damaged : w.fixed as p}<div>{p}</div>{/each}
    {#if w.damaged.length}
      <div class="muted">
        {#if w.backup_at}Starting now would replace these places with new terrain. The fix puts back only these places, from the backup of {when(w.backup_at)}.
        {:else}No backup from before the power cut has these places. Starting replaces them with new terrain.{/if}
      </div>
    {:else}
      <div class="muted">The damaged files are kept in .hopper-backups/before-restore.</div>
    {/if}
    <label class="row"><span class="switch"><input type="checkbox" checked={w.auto} disabled={!canAct || busy} onchange={(e) => act({ do: 'auto', on: e.currentTarget.checked })} /><span></span></span>Fix damage by itself after a power cut</label>
  </div>
{/snippet}

<style>
  .wc { gap: 6px; }
</style>
