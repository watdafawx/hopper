<script>
  // The Mods tab's notices on every tab of a server page, as desktop's: required
  // mods missing, a mod in twice, client-only mods on. ("Changed while it runs" is a chip in the header.) The list comes from the
  // Mods tab while it's open; on other tabs it's read here.
  import { untrack } from 'svelte';
  import { TriangleAlert, PackageX, Download } from '@lucide/svelte';
  import Notice from './lib/Notice.svelte';
  import { mainClass } from './lib/noticeorder.js';
  import { api, post } from './lib/api.js';
  import { followJob } from './lib/jobs.js';
  import { say } from './lib/toast.svelte.js';
  import { lookOnly } from './lib/me.svelte.js';
  import { ModIds } from './lib/modids.svelte.js';
  import { onChange } from './lib/changes.svelte.js';
  import { removeMods, putBack, takeToo } from './lib/modops.js';
  import { modsShared } from './lib/modsShared.svelte.js';
  import { removing, dismissChange, seeMods } from './lib/modsremove.svelte.js';
  import { banner, cantLoad, wontStart, spareLine, fixLabels } from './lib/removeplan.js';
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
      if (b === base) {
        own = d;
        seeMods(b, d.mods || []);
      }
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

  // What the last remove or switch-off left broken (lib/modsremove.svelte.js), judged by the list as it is now.
  const bare = (f) => f.replace(/\.disabled$/, '').toLowerCase();
  const modOf = (f) => mods.find((m) => bare(m.file) === bare(f));
  // The name the player saw when it changed wins: a turned-off jar is listed by its file name.
  const nameOf = (f) => removing.change?.names[f] || modOf(f)?.name || f;
  const change = $derived(removing.change && removing.change.base === base && !removing.change.dismissed ? removing.change : null);
  // Where a file is: on, installed but off, or gone (a removed mod that comes back off is a switch-off to undo).
  const has = (f) => {
    const m = modOf(f);
    return !m ? 'no' : m.enabled ? 'on' : 'off';
  };
  const bn = $derived(change && data ? banner(change, has, (f) => !!modOf(f)?.from_pack) : null);
  const labels = $derived(bn && change ? fixLabels(bn.kind, bn.gone.length, bn.need.length) : ['', '']);
  const reload = () => (shared?.reload ? shared.reload() : load());

  // Required mods that are missing (hopper-core missingmods, as desktop's). Reading the jars is
  // slow, so only when the list changed.
  let problems = $state(null);
  const listKey = $derived(data ? `${sid} ${mods.map((m) => `${m.file}${m.enabled ? '+' : '-'}`).join()}` : '');
  async function loadProblems() {
    const b = base;
    try {
      const r = await api(`${b}/mods/problems`);
      if (b === base) problems = r;
    } catch {
      // The Mods tab says what went wrong; a notice can wait.
    }
  }
  $effect(() => {
    if (listKey) untrack(loadProblems);
  });
  const need = $derived.by(() => {
    const r = problems?.required;
    if (!r) return null;
    // What the notice after a removal or switch-off already says isn't said twice.
    const covered = new Set((bn?.need || []).map(bare));
    const rows = r.rows.filter((x) => !covered.has(bare(x.file)));
    return rows.length ? { ...r, rows } : null;
  });
  const loadedFine = $derived(!!problems?.loaded_fine);
  const installIds = $derived((need?.install || []).filter((id) => need.rows.some((r) => r.needs.some((n) => n.needs === id))));
  const ids = new ModIds();
  $effect(() => {
    const want = (need?.rows || []).flatMap((r) => r.needs.map((n) => n.needs));
    const b = base;
    if (want.length) untrack(() => ids.ask(b, want));
  });
  const depName = (id) => ids.nameOf(id, (f) => modOf(f)?.name) || id;
  const needSubject = $derived(need ? briefNames(need.rows.flatMap((r) => r.needs.map((n) => `${depName(n.needs)} (for ${r.name})`))) : '');
  let installing = $state({});
  const busyInstall = $derived(Object.keys(installing).length > 0);
  async function install(list) {
    const b = base;
    for (const id of list) {
      if (installing[id]) continue;
      installing = { ...installing, [id]: true };
      try {
        const { job } = await post(`${b}/mods/install-needed`, { mod_id: id });
        const r = await followJob(job);
        say(`Added ${r?.added?.length ? r.added.join(', ') : depName(id)}.`);
      } catch (e) {
        say(`${depName(id)}: ${e.message}`, true);
      }
      const { [id]: _, ...rest } = installing;
      installing = rest;
    }
    await reload();
    loadProblems();
  }
  async function enable(file) {
    try {
      await post(`${base}/mods/toggle`, { file: file.replace(/\.disabled$/, ''), enabled: true });
    } catch (e) {
      say(e.message, true);
    }
    await reload();
    loadProblems();
  }
  const asMods = (files) => files.map((f) => ({ file: modOf(f)?.file || f, name: nameOf(f), icon: modOf(f)?.icon || '' }));
  const openMod = (f) => (shared?.peek ? shared.peek(modOf(f)?.file) : openMods());
  const fixBack = () => putBack({ ...change, kind: bn.kind }, asMods(bn.gone), reload);
  const fixToo = () => takeToo({ ...change, kind: bn.kind }, asMods(bn.need), alive, reload);
  const dropSpare = (files) => removeMods(base, asMods(files), alive, { onUndo: reload });
  const showClient = () => (shared?.show ? shared.show('client') : openMods('client'));
</script>

<!-- Same wording and rule as the desktop (install::duplicates, worked out on the server): Fabric and Quilt won't start with both; NeoForge and Forge load the highest version, which is only a note, and nothing at all when every copy is the pack's. A copy the pack lists is never offered for removal. -->
{#snippet stopBtn(fit)}<button class={mainClass(fit)} title="Removes the copy that does nothing. Undo from History." onclick={() => removeExtra(olderStops)}>Remove {olderStops.length === 1 ? 'other copy' : 'other copies'}</button>{/snippet}
{#snippet noteBtn(fit)}<button class={mainClass(fit)} title="Removes the copy that does nothing. Undo from History." onclick={() => removeExtra(olderNotes)}>Remove {olderNotes.length === 1 ? 'other copy' : 'other copies'}</button>{/snippet}
{#snippet modLink(f)}
  {@const m = modOf(f)}
  <button type="button" class="ml" title={f} onclick={() => openMod(f)}>{#if m?.icon}<img src={m.icon} alt="" width="18" height="18" loading="lazy" />{:else}<span class="ph"></span>{/if}<span class="ell">{nameOf(f)}</span></button>
{/snippet}
{#snippet changeRows()}
  <div class="rows">
    {#each bn.need as f (f)}
      <div class="mrow">{@render modLink(f)}<span class="muted">can't load without {bn.gone.map(nameOf).join(', ')}</span></div>
    {/each}
    {#each bn.spare as f (f)}
      <div class="mrow">{@render modLink(f)}<span class="muted">nothing else needs it</span><button class="btn sm" title="Undo from History" onclick={() => dropSpare([f])}>Remove</button></div>
    {/each}
  </div>
{/snippet}
{#snippet fixBtns(fit)}<button class={mainClass(fit)} onclick={fixBack}>{labels[0]}</button><button class="btn sm" onclick={fixToo}>{labels[1]}</button>{/snippet}
{#snippet spareBtn(fit)}<button class={mainClass(fit)} title="Undo from History" onclick={() => dropSpare(bn.spare)}>Remove {bn.spare.length === 1 ? 'it' : 'them'}</button>{/snippet}
{#snippet installBtn(fit)}<button class={mainClass(fit)} disabled={busyInstall} title="Downloads them from Modrinth or CurseForge, with what they need" onclick={() => install(installIds)}><Download size={13} />{busyInstall ? 'Installing…' : installIds.length > 1 ? `Install all ${installIds.length}` : 'Install'}</button>{/snippet}
{#snippet needRows()}
  <div class="rows">
    {#each need.rows as r (r.file)}
      <div class="mrow">
        {@render modLink(r.file)}<span class="muted">needs</span>
        {#each r.needs as n (n.needs)}
          <span class="need"><b>{depName(n.needs)}</b>{#if n.versions && n.versions !== '*'}<span class="tiny muted">{n.versions}</span>{/if}
            {#if !lookOnly()}
              {#if n.disabled_provider}<button class="btn sm" title={n.disabled_provider} onclick={() => enable(n.disabled_provider)}>Enable it</button>
              {:else}<button class="btn sm" disabled={!!installing[n.needs]} title="Download it from Modrinth or CurseForge, with what it needs" onclick={() => install([n.needs])}>{installing[n.needs] ? 'Installing…' : 'Install'}</button>{/if}
            {/if}
          </span>
        {/each}
      </div>
    {/each}
  </div>
{/snippet}
{#if need}
  <Notice id="mods-missing" tier={loadedFine ? 'info' : 'stop'} icon={PackageX} title={need.title} subject={needSubject} primary={installIds.length && !lookOnly() ? installBtn : null} details={needRows} closeKey={loadedFine ? `hopper.missing.${sid}.${need.rows.map((r) => r.needs.map((n) => `${r.name}>${n.needs}`)).join(';')}` : ''} />
{/if}
{#if bn?.need.length}
  <Notice id="mods-change" tier="choice" icon={TriangleAlert} title={cantLoad(bn.need.length, bn.gone.map(nameOf))} subject={wontStart(bn.need.map(nameOf))} onclose={dismissChange} primary={fixBtns} details={changeRows} />
{:else if bn?.spare.length}
  <Notice id="mods-change" tier="choice" title={spareLine(bn.spare.map(nameOf))} onclose={dismissChange} primary={spareBtn} details={changeRows} />
{/if}
{#if stops.length}
  <Notice id="mods-twice-stop" tier="stop" title={stopTitle(stops.length)} subject={briefNames(stops.map((d) => d.name))} primary={olderStops.length ? stopBtn : null} />
{/if}
{#if notes.length}
  <Notice id="mods-twice" tier="info" title={note.title} subject={note.subject} primary={olderNotes.length ? noteBtn : null} />
{/if}
{#if clientOn && chip !== 'client'}
  <Notice id="mods-client-on" tier="choice" title="{clientOn} client-only mod{clientOn === 1 ? '' : 's'} on" subject="Servers usually don't need {clientOn === 1 ? 'it' : 'them'}, and some won't start with them" closeKey="hopper.client-on.{sid}.{clientOn}" away={tabOpen ? null : () => openMods()}>
    {#snippet primary(fit)}<button class={mainClass(fit)} title="Shows only the client-only mods" onclick={showClient}>Show</button>{/snippet}
  </Notice>
{/if}

<style>
  .need { display: inline-flex; align-items: center; gap: 6px; }
  .rows { display: flex; flex-direction: column; gap: 4px; }
  .mrow { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
  .ml { display: flex; align-items: center; gap: 6px; min-width: 0; font: inherit; color: inherit; background: none; border: 0; padding: 0; text-align: left; cursor: pointer; font-weight: 600; }
  .ml:hover { color: var(--t-acc); }
  .ml img, .ph { width: 18px; height: 18px; border-radius: var(--radius-sm); background: var(--raise); flex: none; }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
</style>
