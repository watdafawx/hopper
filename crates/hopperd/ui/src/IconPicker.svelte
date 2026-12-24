<script>
  // A server's icon: one of the made-up symbols (the same ones desktop
  // offers) or a PNG from this computer. Either is uploaded as
  // server-icon.png, so the old one stays in History.
  import { api } from './lib/api.js';
  import { iconPick } from './lib/iconpick.svelte.js';
  import { queueUploads } from './lib/transfers.svelte.js';
  import { say } from './lib/toast.svelte.js';
  import { Shuffle, FolderOpen } from '@lucide/svelte';

  let icons = $state([]);
  let marked = $state(-1);
  let box = $state();
  let file = $state();

  async function shuffle() {
    marked = -1;
    try {
      // This panel makes them: an older panel on another machine can't.
      icons = (await api('/icons', { home: true, poll: true })).icons;
    } catch (e) {
      say(e.message, true);
    }
  }

  $effect(() => {
    if (!iconPick.server) return;
    const before = document.activeElement;
    icons = [];
    shuffle();
    box?.focus();
    return () => before?.isConnected && before.focus();
  });

  const close = () => (iconPick.server = null);

  function upload(f) {
    queueUploads(iconPick.server.id, [{ file: f, path: 'server-icon.png' }], true, iconPick.panel);
    close();
  }

  function use() {
    if (marked < 0) return;
    const bytes = Uint8Array.from(atob(icons[marked]), (c) => c.charCodeAt(0));
    upload(new File([bytes], 'server-icon.png', { type: 'image/png' }));
  }

  async function picked(ev) {
    const f = ev.target.files?.[0];
    ev.target.value = '';
    if (!f) return;
    if (f.type !== 'image/png') return say('The server icon has to be a PNG (64 × 64).', true);
    const img = await createImageBitmap(f).catch(() => null);
    if (!img) return say("Couldn't read that picture.", true);
    if (img.width !== 64 || img.height !== 64) say(`That picture is ${img.width} × ${img.height}; Minecraft shows only 64 × 64 icons.`, true);
    upload(f);
  }

  // On the window, so Escape works wherever focus went, and Tab stays inside.
  function keys(e) {
    if (!iconPick.server) return;
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      close();
    } else if (e.key === 'Tab' && box) {
      const els = [...box.querySelectorAll('button:not(:disabled)')];
      const [first, last] = [els[0], els[els.length - 1]];
      const at = document.activeElement;
      if (!box.contains(at) || (e.shiftKey ? at === first || at === box : at === last)) {
        e.preventDefault();
        (e.shiftKey ? last : first)?.focus();
      }
    }
  }
</script>

<svelte:window onkeydowncapture={keys} />

{#if iconPick.server}
  <div class="dialog-back" role="presentation" onclick={(e) => e.target === e.currentTarget && close()}>
    <div class="box popover" role="dialog" aria-modal="true" aria-label="Change icon" tabindex="-1" bind:this={box}>
      <h3>Change icon</h3>
      <div class="grid" role="group" aria-label="Icons">
        {#each icons as png, i}
          <button class="tile" aria-label="Icon {i + 1}" aria-pressed={marked === i} onclick={() => (marked = i)} ondblclick={use}>
            <img src="data:image/png;base64,{png}" alt="" />
          </button>
        {:else}
          {#each { length: 12 } as _}<span class="tile wait"></span>{/each}
        {/each}
      </div>
      <p class="tiny muted">Minecraft's server list shows it after a restart.</p>
      <div class="row">
        <button class="btn" onclick={shuffle}><Shuffle size={14} />Shuffle</button>
        <button class="btn" onclick={() => file.click()}><FolderOpen size={14} />Choose a file…</button>
        <input type="file" accept="image/png" hidden bind:this={file} onchange={picked} />
        <button class="btn pri use" disabled={marked < 0} onclick={use}>Use this icon</button>
      </div>
    </div>
  </div>
{/if}

<style>
  .dialog-back { z-index: 80; }
  .box { width: min(440px, 100%); padding: 18px; display: flex; flex-direction: column; gap: 12px; }
  /* Focused so keys work from the start, but the box itself shows no ring. */
  .box:focus-visible { box-shadow: 0 20px 50px #000b; }
  h3 { margin: 0; font-size: 15px; font-weight: 600; }
  /* The outer tiles' pictures line up with the title and the buttons. */
  .grid { display: grid; grid-template-columns: repeat(6, 56px); justify-content: space-between; row-gap: 4px; margin: 0 -5px; }
  .tile { display: flex; justify-content: center; padding: 5px; border: 0; background: none; border-radius: var(--radius); cursor: pointer; }
  .tile img, .wait::after { width: 46px; height: 46px; border-radius: var(--radius); }
  .wait::after { content: ''; background: var(--skeleton); }
  button.tile:hover { background: var(--hover); }
  button.tile[aria-pressed='true'] { background: var(--acc-dim); box-shadow: inset 0 0 0 2px var(--acc); }
  p { margin: 0; }
  .row { flex-wrap: wrap; }
  .use { margin-left: auto; }
</style>
