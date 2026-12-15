<script>
  // "Removed Jade" with Undo, as in Hopper desktop: removing acts at once, no
  // question. One toast for the lot: a remove while it's open joins it, counts
  // up ("Removed 3 mods") and starts its timer over, and Undo puts the whole run
  // back. What the remove left broken is the banner's (ModsNotices.svelte).
  // Put once on a page that removes mods (lib/modops.js's removeMods feeds it).
  import { Undo2, X } from '@lucide/svelte';
  import { removing } from './lib/modsremove.svelte.js';
  import { removedText, needLine } from './lib/removeplan.js';
  import { undoRun } from './lib/modops.js';
  import { toast } from './lib/toast.svelte.js';

  let undoing = $state(false);
  let timer;

  const u = $derived(removing.undo);
  const lines = $derived(u ? [...(u.need ? [needLine(u.need, u.files.length)] : []), ...(u.alive ? ['Restart the server to apply.'] : [])] : []);

  // A few seconds, as desktop's toast; each remove that joins it starts them over.
  $effect(() => {
    const at = u?.at;
    clearTimeout(timer);
    if (at) timer = setTimeout(() => removing.undo?.at === at && (removing.undo = null), 9000);
    return () => clearTimeout(timer);
  });

  async function undo() {
    if (undoing) return;
    undoing = true;
    await undoRun();
    undoing = false;
  }
</script>

{#if u}
  <!-- Above the panel's own toast when both show. -->
  <div class="toast undo" class:up={!!toast.text} role="status">
    <div class="col">
      <span>{removedText(u.names, u.noun)}</span>
      {#each lines as l (l)}<span class="muted small">{l}</span>{/each}
    </div>
    <button class="btn sm" disabled={undoing} onclick={undo}><Undo2 size={13} />Undo</button>
    <button class="btn sm ghost icon" title="Close" onclick={() => (removing.undo = null)}><X size={13} /></button>
  </div>
{/if}

<style>
  .undo { align-items: center; }
  .undo.up { bottom: calc(74px + var(--ndock-h, 0px)); }
  .col { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px; }
  .icon { padding: 3px 5px; }
</style>
