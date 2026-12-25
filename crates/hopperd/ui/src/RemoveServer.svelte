<script>
  // The server header's "…" menu (as desktop's): take the server off the panel (the folder
  // stays), or delete it: the folder moves to Recently deleted (.hopper-deleted) in the
  // servers folder for 30 days (Settings › Panel folder can restore it).
  // Servers that run where they are (maybe for another panel too) can only
  // be taken off. This holds the questions only; the page's menu calls them.
  import { api, post } from './lib/api.js';
  import { say } from './lib/toast.svelte.js';
  import { confirmIt } from './lib/dialog.svelte.js';

  // `inRoot`: the server's folder is in the servers folder, so it can be deleted (else only taken off).
  let { server, inRoot = $bindable(false) } = $props();
  let root = $state(null);
  let startPermanent = $state(false);
  const norm = (p) => (p || '').replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase();
  // The path as a derived, so this doesn't rerun with every feed update.
  const where = $derived(norm(server.path));
  $effect(() => {
    inRoot = !!root && where.slice(0, where.lastIndexOf('/')) === norm(root);
  });

  api('/settings/servers-folder').then((r) => ((root = r.path), (startPermanent = !!r.delete_permanently)), () => {});

  export async function takeOff() {
    const ok = await confirmIt(`Remove ${server.name} from the panel?`, {
      body: `The folder stays as it is (${server.path}). Add it again any time with New server › Folder.`,
      ok: 'Remove from panel',
      danger: true,
    });
    if (!ok) return;
    try {
      await post(`/servers/${encodeURIComponent(server.id)}/remove`, { mode: 'remove' });
      say(`${server.name} is off the panel. Its folder is untouched.`);
      location.hash = '/';
    } catch (e) {
      say(e.message, true);
    }
  }

  // Delete opens its own dialog with two choices. Moving is the default (30
  // days to change your mind); deleting for good is one tick box. Settings › Panel folder sets which one it starts on.
  let dlg = $state(null); // { permanent, keep, busy }

  export function openDelete() {
    dlg = { permanent: !!startPermanent, keep: true, busy: false };
  }

  async function del() {
    if (!dlg || dlg.busy) return;
    dlg.busy = true;
    const permanent = dlg.permanent;
    try {
      const r = await post(`/servers/${encodeURIComponent(server.id)}/remove`, {
        mode: 'delete',
        keep_world: dlg.keep,
        permanent,
      });
      const world = r?.kept_world ? `Its world is kept in ${r.kept_world}. ` : '';
      say(permanent ? `${server.name} deleted for good. ${world}` : `${server.name} deleted. ${world}Restore the server within 30 days from Settings › Panel folder.`);
      dlg = null;
      location.hash = '/';
    } catch (e) {
      say(e.message, true);
      if (dlg) dlg.busy = false;
    }
  }

  let box = $state();
  let cancelBtn = $state();
  // Focus Cancel, so Enter never deletes by accident; give focus back to
  // what had it when closed.
  const open = $derived(!!dlg);
  $effect(() => {
    if (!open) return;
    const before = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    cancelBtn?.focus();
    return () => before?.isConnected && before.focus();
  });

  // Escape wherever focus went, and Tab stays inside, as the panel's other dialogs.
  function keys(e) {
    if (!dlg) return;
    if (e.key === 'Escape' && !dlg.busy) {
      e.preventDefault();
      e.stopPropagation();
      dlg = null;
    } else if (e.key === 'Tab' && box) {
      const els = [...box.querySelectorAll('button:not(:disabled), input:not(:disabled)')];
      if (!els.length) return;
      const [first, last] = [els[0], els[els.length - 1]];
      if (!box.contains(document.activeElement)) {
        e.preventDefault();
        first.focus();
      } else if (e.shiftKey && document.activeElement === first) {
        e.preventDefault();
        last.focus();
      } else if (!e.shiftKey && document.activeElement === last) {
        e.preventDefault();
        first.focus();
      }
    }
  }
</script>

<svelte:window onkeydowncapture={keys} />

{#if dlg}
  <div class="dialog-back" role="presentation" onclick={(e) => e.target === e.currentTarget && !dlg.busy && (dlg = null)}>
    <div class="box popover" role="dialog" aria-modal="true" aria-label="Delete {server.name}" bind:this={box}>
      <form class="f" onsubmit={(e) => (e.preventDefault(), del())}>
        <h3>Delete {server.name}?</h3>
        <div class="small muted">This deletes:</div>
        <ul class="goes small">
          <li>Its worlds</li>
          <li>Its mods, configs and every other file</li>
          <li>Its backups</li>
        </ul>
        <label class="row small"><input type="checkbox" bind:checked={dlg.keep} disabled={dlg.busy} />Keep the world (moved to Kept worlds in the servers folder)</label>
        <label class="row small"><input type="checkbox" bind:checked={dlg.permanent} disabled={dlg.busy} />Delete for good now (can't be undone)</label>
        {#if dlg.permanent}
          <p class="small warn-text">It's deleted for good now and can't be restored.</p>
        {:else}
          <p class="small subtle">It moves to Recently deleted (Settings › Panel folder) for 30 days, then goes for good.</p>
        {/if}
        <div class="row end">
          <button type="button" class="btn" bind:this={cancelBtn} disabled={dlg.busy} onclick={() => (dlg = null)}>Cancel</button>
          <button class="btn danger" disabled={dlg.busy}>{dlg.busy ? 'Deleting…' : dlg.permanent ? 'Delete for good' : 'Delete server'}</button>
        </div>
      </form>
    </div>
  </div>
{/if}

<style>
  .dialog-back { z-index: 80; }
  .box { width: min(440px, 100%); padding: 18px; }
  .f { display: flex; flex-direction: column; gap: 12px; }
  .box h3 { margin: 0; font-size: 15px; font-weight: 600; }
  .end { justify-content: flex-end; }
  /* The list desktop's dialog shows, in its quiet box. */
  .goes { list-style: none; margin: 0; padding: 10px 12px; display: flex; flex-direction: column; gap: 6px; border-radius: var(--radius); background: var(--surface); }
  .warn-text { color: var(--danger-text, #f87171); margin: 0; }
</style>
