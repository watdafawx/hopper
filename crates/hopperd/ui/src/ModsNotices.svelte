<script>
  // The Mods tab's notices on every tab of a server page, as desktop's: a mod in
  // twice, client-only mods on. ("Changed while it runs" is a chip in the header.) The list comes from the
  // Mods tab while it's open; on other tabs it's read here.
  import { untrack } from 'svelte';
  import Notice from './lib/Notice.svelte';
  import { mainClass } from './lib/noticeorder.js';
  import { api } from './lib/api.js';
  import { onChange } from './lib/changes.svelte.js';
  import { removeMods } from './lib/modops.js';
  import { modsShared } from './lib/modsShared.svelte.js';
  import { twiceOf, olderOf, stopTitle, noteText, briefNames, clientOnOf } from './lib/modsnotes.js';

  let { server, openMods } = $props();
  const shared = modsShared();
  const sid = $derived(server.id);
  const base = $derived(`/servers/${encodeURIComponent(sid)}`);
  const alive = $derived(['running', 'starting', 'stopping'].includes(server.state));
  // The Mods tab is open: its list (it reloads it on every change).
  const tabOpen = $derived(!!shared?.list);

  let own = $state(null);
  async function load() {
    const b = base;
    try {
      const d = await api(`${b}/mods/list`);
      if (b === base) own = d;
    } catch {
      // The Mods tab says what went wrong; a notice can wait.
    }
  }
  // Read it here only while the Mods tab isn't open.
  $effect(() => {
    sid;
    if (!tabOpen) untrack(load);
  });
  $effect(() => (tabOpen ? undefined : onChange(sid, ['mods'], load)));

  const data = $derived(tabOpen ? shared.list() : own);
  const mods = $derived(data?.mods || []);
  const twice = $derived(twiceOf(data));
  const stops = $derived(twice.filter((d) => d.problem));
  const notes = $derived(twice.filter((d) => !d.problem));
  const note = $derived(noteText(notes));
  const olderStops = $derived(olderOf(stops));
  const olderNotes = $derived(olderOf(notes));
  const clientOn = $derived(clientOnOf(mods));
  const chip = $derived(tabOpen ? shared.chip?.() : null);

  // Only copies the server says may go: never one the pack lists.
  async function removeExtra(list) {
    const reload = () => (shared?.reload ? shared.reload() : load());
    if (await removeMods(base, list, alive, { onUndo: reload })) reload();
  }
  const showClient = () => (shared?.show ? shared.show('client') : openMods('client'));
</script>

<!-- Same wording and rule as the desktop (install::duplicates, worked out on the server): Fabric and Quilt won't start with both; NeoForge and Forge load the highest version, which is only a note, and nothing at all when every copy is the pack's. A copy the pack lists is never offered for removal. -->
{#snippet stopBtn(fit)}<button class={mainClass(fit)} title="Removes the copy that does nothing. Undo from History." onclick={() => removeExtra(olderStops)}>Remove {olderStops.length === 1 ? 'other copy' : 'other copies'}</button>{/snippet}
{#snippet noteBtn(fit)}<button class={mainClass(fit)} title="Removes the copy that does nothing. Undo from History." onclick={() => removeExtra(olderNotes)}>Remove {olderNotes.length === 1 ? 'other copy' : 'other copies'}</button>{/snippet}
{#if stops.length}
  <Notice id="mods-twice-stop" tier="stop" title={stopTitle(stops.length)} subject={briefNames(stops.map((d) => d.name))} primary={olderStops.length ? stopBtn : null} />
{/if}
{#if notes.length}
  <Notice id="mods-twice" tier="info" title={note.title} subject={note.subject} primary={olderNotes.length ? noteBtn : null} />
{/if}
{#if clientOn && chip !== 'client'}
  <Notice id="mods-client-on" tier="choice" title="{clientOn} client-only mod{clientOn === 1 ? '' : 's'} on" subject="Servers usually don't need {clientOn === 1 ? 'it' : 'them'}, and some won't start with them" closeKey="hopper.client-on.{sid}.{clientOn}">
    {#snippet primary(fit)}<button class={mainClass(fit)} title="Shows only the client-only mods" onclick={showClient}>Show</button>{/snippet}
  </Notice>
{/if}
