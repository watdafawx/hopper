<script>
  // The crash card (design/crash-card.md): what the panel read from a crash
  // report, in one of three answers. Sure: one mod, Hopper is sure. Narrowed:
  // one to three mods, Hopper doesn't say which. Unsure: no mod to name.
  // The engine decides (hopper_core::crashdetect::card); this draws it, the
  // same words as the desktop app. Copy for AI uploads the report and log to
  // mclo.gs and copies a short neutral prompt with the links.
  // `path` is the report under the server folder; `fixes` is true for the
  // newest crash of a stopped server (an old report is read-only).
  import { untrack } from 'svelte';
  import { AlertTriangle, Bot, Bug, Check, ChevronDown, ChevronRight, Copy, Download, ExternalLink, FileText, History, Info, MemoryStick, Minus, Plus, Power, PowerOff, RefreshCw, Share2, Trash2, Undo2, ArrowUp, X } from '@lucide/svelte';
  import { api, post } from './lib/api.js';
  import { say } from './lib/toast.svelte.js';
  import { copyText } from './lib/browse.js';
  import { download } from './lib/transfers.svelte.js';
  import { setOn, removeMods } from './lib/modops.js';
  import { followJob } from './lib/jobs.js';
  import { confirmIt } from './lib/dialog.svelte.js';
  import { ModIds } from './lib/modids.svelte.js';
  import { readIds, LOADERS } from './lib/modids.js';
  import { issueUrl } from './lib/report.js';
  import PushPlayers from './lib/PushPlayers.svelte';
  import { exactLabel, fullDate } from './lib/worlds.js';
  import { canShareLog } from './lib/nodes.js';
  import { crashEpoch, cardPlayed, markCardPlayed } from './lib/crashseen.svelte.js';
  import { onChange } from './lib/changes.svelte.js';
  import { SERVER_LABELS, STAGES, whileWhat, stopAt, tickerEnd, passing, changeText, sureWhy, offLabel, onLabel, removedText, withGaps, openable } from './lib/crashcard.js';
  import CrashTurnOff from './CrashTurnOff.svelte';

  // onPeek(mod): an installed mod's panel; onProject({source, id}): a mod the server doesn't have, as its site
  // lists it. times: {n, first} when this failure came more than once.
  let { server, path, fixes = false, times = null, onPeek, onProject = null, onShare, openFile, openHistory, openMemory } = $props();

  const sid = $derived(server.id);
  const base = $derived(`/servers/${encodeURIComponent(server.id)}`);
  const alive = $derived(['running', 'starting', 'stopping'].includes(server.state));
  const settled = $derived(server.state === 'crashed' || server.state === 'stopped');

  let data = $state(null);
  let mods = $state([]);
  let err = $state('');
  let loading = $state(false);
  let details = $state(false);
  let busy = $state(false);
  // Turn off with more than one mod (a mod and its add-ons): the list to tick first.
  let picking = $state(null);
  let checking = $state(false);
  // Copy for AI: the one-line notice before the first upload, the upload, the text when the clipboard refuses.
  let aiAsk = $state(false);
  let aiBusy = $state(false);
  let aiText = $state('');
  let aiCopied = $state(false);
  // Where each mod id the crash says is missing stands now (installed since, the game or its loader, still missing).
  let needsNow = $state({});
  // Mod ids being added from this card (id -> what the job says).
  let adding = $state({});
  // A changed setting being sent to players (the push dialog's items).
  let pushing = $state(null);
  // A change put back from this card: {from, name}.
  let back = $state(null);
  // "Undo those changes": running, and what it put back and what it couldn't.
  let undoing = $state(false);
  let undone = $state(null);
  let seq = 0;
  // Fold the long chip lists.
  let allFailed = $state(false);
  let allNearby = $state(false);
  const CHIPS = 12;

  const card = $derived(data?.card || null);
  const verdict = $derived(card?.verdict || null);
  const labels = SERVER_LABELS;

  async function load() {
    const n = ++seq;
    loading = true;
    err = '';
    try {
      const q = path ? `?path=${encodeURIComponent(path)}` : '';
      const [r, m] = await Promise.all([api(`${base}/crash/card${q}`), api(`${base}/mods/list`).catch(() => ({ mods: [] }))]);
      if (n !== seq) return;
      if (data?.when !== r.when) back = null;
      data = r;
      mods = m.mods || [];
      needsNow = r.needs || {};
      picking = null;
    } catch (e) {
      if (n === seq) err = e?.message || "Hopper couldn't read this report.";
    } finally {
      if (n === seq) loading = false;
    }
  }

  $effect(() => {
    sid;
    path;
    // Reports deleted in Logs & crashes: read again.
    crashEpoch[sid];
    details = false;
    aiAsk = false;
    aiText = '';
    data = null;
    back = null;
    undone = null;
    ids.reset();
    untrack(load);
  });
  // Mods changed (the card's own fixes, a toast's Undo, someone else): the
  // card says how they are now.
  $effect(() => onChange(sid, ['mods'], load, { own: true }));

  // ---- mods -------------------------------------------------------------
  const bare = (f) => (f || '').toLowerCase().replace(/\.disabled$/, '');
  const modOf = (file) => mods.find((m) => bare(m.file) === bare(file));
  const isOn = (file) => modOf(file)?.enabled !== false;
  const initial = (n) => (n || '?').trim().charAt(0).toUpperCase();
  const on = $derived(mods.filter((m) => m.enabled !== false));

  // ---- the bar and its ticker ----------------------------------------------
  const stageIx = $derived(Math.max(0, STAGES.indexOf(card?.stage)));
  const modCount = $derived(on.length);
  const labelOf = (i) => (i === 2 && stageIx === 2 && modCount ? `Loading ${modCount.toLocaleString()} ${modCount === 1 ? "mod" : "mods"}` : labels[i]);
  const ticker = $derived(card ? [...passing(on.map((m) => m.name)).map((n) => `Loading ${n}…`), tickerEnd(verdict, card.headline, card.memory)] : []);
  // The bar plays the first time this crash is shown in this browser (0.7 s, beside the answer); never again.
  const playKey = $derived(`${data?.when ?? ''}.${card?.report ?? path}`);
  let playing = $state(false);
  $effect(() => {
    if (!card) return;
    const key = playKey;
    untrack(() => {
      playing = !cardPlayed(sid, key);
      if (playing) markCardPlayed(sid, key);
    });
  });

  // ---- Copy for AI --------------------------------------------------------------
  const TOLD = 'hopper.crash-ai-told';
  const told = () => {
    try {
      return localStorage.getItem(TOLD) === '1';
    } catch {
      return true;
    }
  };
  function copyAi() {
    if (aiBusy) return;
    if (!told()) {
      aiAsk = true;
      return;
    }
    uploadAi();
  }
  async function uploadAi() {
    aiAsk = false;
    aiBusy = true;
    aiText = '';
    try {
      localStorage.setItem(TOLD, '1');
    } catch {}
    try {
      const { prompt } = await post(`${base}/crash/ai`, { path: path || '' });
      if (await copyText(prompt)) {
        aiCopied = true;
        setTimeout(() => (aiCopied = false), 2500);
        say('Copied. Paste it into a chat with an AI.');
      } else {
        aiText = prompt;
      }
    } catch (e) {
      say(e.message, true);
    } finally {
      aiBusy = false;
    }
  }

  // ---- fixes ---------------------------------------------------------------------
  // Turning off acts at once for one mod; a mod with add-ons asks which to turn off first.
  // The mods that need it (through any mod id it carries) are ticked too: left on, they'd be missing it.
  const unitOf = (c) => ({ file_name: c.file_name, name: c.name, why: c.why, add_ons: c.add_ons || [] });
  function offClick(c) {
    const items = [
      { file_name: c.file_name, why: c.why },
      ...(c.add_ons || []).map((a) => ({ file_name: a.file_name, why: `An add-on of ${c.name}. It needs it.` })),
      ...(c.needed_by || []).map((a) => ({ file_name: a.file_name, why: `It needs ${c.name}, so it can't stay on without it.` })),
    ].filter((s) => modOf(s.file_name) && isOn(s.file_name));
    if (items.length === 1) turnOff([items[0].file_name]);
    else if (items.length) picking = items;
  }
  async function turnOnFiles(files) {
    busy = true;
    const ms = files.map(modOf).filter(Boolean);
    if (ms.length && (await setOn(base, ms, true))) await load();
    busy = false;
  }
  async function turnOff(files) {
    busy = true;
    const ms = files.map(modOf).filter(Boolean);
    if (ms.length && (await setOn(base, ms, false))) {
      picking = null;
      await load();
    }
    busy = false;
  }

  // "Check for an update": asks for new versions now; the mod's panel shows the one found.
  async function checkUpdate(c) {
    checking = true;
    try {
      await api(`${base}/mods/updates?force=1`);
      mods = (await api(`${base}/mods/list`)).mods || mods;
      const m = modOf(c.file_name);
      if (m?.update) {
        say(`${c.name} ${m.update.to} is out.`);
        onPeek(m);
      } else say(`${c.name} is up to date.`);
    } catch (e) {
      say(e.message, true);
    } finally {
      checking = false;
    }
  }

  // ---- what the crash names, for the fixes -------------------------------------------
  // The panel's own read of the crash (its suspects with the mods they need, the
  // steps, the config switches): the card above decides who is to blame; these
  // are the ways to fix it that the older card had too.
  const ids = new ModIds();
  const crash = $derived(data?.crash || null);
  const suspects = $derived(crash?.suspects || []);
  const susOf = (file) => suspects.find((s) => s.file_name === file) || null;
  const needSuspects = $derived(suspects.filter((s) => s.needs?.length && !s.knock_on));
  const switches = $derived(crash?.switches || []);
  const switchedOff = $derived(crash?.switched_off || []);
  const isItem = (sw) => !sw.kind || sw.kind === 'item';
  const entries = $derived(card?.changes?.entries || []);
  const sq = (t) => (t || '').toLowerCase().replace(/[^a-z0-9]/g, '');
  const fileOfMod = (id) => suspects.find((s) => s.mod_id === id)?.file_name || mods.find((m) => sq(m.file).startsWith(sq(id)))?.file;
  const wantIds = $derived.by(() => {
    const want = new Set();
    for (const s of needSuspects) for (const [id] of s.needs) want.add(id);
    for (const sw of [...switches, ...switchedOff]) if (sw.mod_id && !fileOfMod(sw.mod_id)) want.add(sw.mod_id);
    return [...want];
  });
  $effect(() => {
    const list = wantIds;
    if (list.length) untrack(() => ids.ask(base, list));
  });
  const idName = (id) => ids.nameOf(id, (f) => modOf(f)?.name || f);
  const needNames = $derived.by(() => {
    const m = new Map();
    for (const s of needSuspects) for (const [id] of s.needs) if (idName(id)) m.set(id, idName(id));
    return m;
  });
  const named = (t) => readIds(t || '', needNames);
  const needState = (id) => needsNow[id] || 'missing';
  // Each mod the crash says is missing once, with everything that needs it, in order.
  const needRows = $derived.by(() => {
    const m = new Map();
    for (const s of needSuspects)
      for (const [id, ver] of s.needs) {
        const row = m.get(id) || { id, ver, who: [] };
        if (!row.who.includes(s)) row.who.push(s);
        m.set(id, row);
      }
    return [...m.values()];
  });
  const missing = $derived(needRows.filter((r) => needState(r.id) === 'missing'));
  // Once everything a mod needs is installed, "Add what it needs" is done.
  const stepsOf = (s) =>
    s.needs?.length && s.needs.every(([id]) => needState(id) === 'installed')
      ? (s.steps || []).map((t) => (/^add what /i.test(t) ? 'It has what it needs now. Start the server to try again.' : t))
      : s.steps || [];
  const stepSuspects = $derived(suspects.filter((s) => !s.knock_on && s.certainty !== 'Possible' && stepsOf(s).length));
  // The lead's own update: rolling it back is the fix. A mod made for an older version of the mod it
  // changes, after that one was updated: undoing the update is a second choice.
  const rollback = $derived(data?.rollback || null);
  const undoUpdate = $derived(rollback ? null : suspects.find((s) => s.partner && s.changed)?.changed || null);
  // "Undo those changes" needs a start that worked to go back to, and a change
  // it can undo: an added or switched mod, or one History kept the older copy of.
  const canUndo = $derived(!!card?.changes?.since && entries.some((e) => e.kept || ['added', 'turned_on', 'turned_off'].includes(e.kind)));
  // The one filled button of the answer: a missing mod to add, the update to roll back, the mod to turn
  // off (Sure), a setting that works around the crash, else Copy for AI.
  const primary = $derived.by(() => {
    if (!verdict) return '';
    if (fixes && missing.length) return 'install';
    if (verdict.case === 'sure') return !fixes ? '' : rollback && !back ? 'rollback' : 'off';
    if (fixes && switches.some((sw) => !isItem(sw))) return 'switch';
    return 'ai';
  });
  // A cause that isn't one mod, said by the crash itself.
  const note = $derived(data?.advice || { Memory: 'Java ran out of memory. Give the server more in its Java settings.', Native: "Java itself crashed. Try another Java in the server's Java settings." }[data?.kind] || '');

  // The card's Install for a mod the crash says is missing: found by its id on Modrinth or CurseForge and
  // added with what it needs. The server starts again by hand.
  async function installNeed(id) {
    adding = { ...adding, [id]: 'Adding…' };
    try {
      const { job } = await post(`${base}/mods/install-needed`, { mod_id: id });
      const r = await followJob(job, (st) => (adding = { ...adding, [id]: readIds(st.detail, new Map([[id, idName(id)]])) || 'Adding…' }));
      needsNow = { ...needsNow, [id]: 'installed' };
      say(`Added ${(r?.added?.length ? r.added : [idName(id) || id]).join(', ')}. Start the server to try again.`);
      ids.ask(base, [id], true);
      try {
        mods = (await api(`${base}/mods/list`)).mods || mods;
      } catch {
        // the card keeps the mods it had
      }
    } catch (e) {
      say(e.message, true);
    } finally {
      const { [id]: _done, ...rest } = adding;
      adding = rest;
    }
  }

  async function putBack(ch) {
    busy = true;
    try {
      const r = await post(`${base}/crash/put-back`, { file: ch.file_name });
      say(`${ch.from || 'The older version'} is back. ${ch.to || 'The newer one'} is in Mods › History.`);
      const keep = { file: r.back, from: ch.from, name: ch.name };
      await load();
      back = keep;
    } catch (e) {
      say(e.message, true);
    } finally {
      busy = false;
    }
  }

  // A mod that only works on a player's PC: out of the server (it goes to History, with Undo).
  async function removeFromServer(c) {
    busy = true;
    if (await removeMods(base, [modOf(c.file_name)], alive)) await load();
    busy = false;
  }

  // "Undo those changes": every change since the server last worked is undone, as one row in History.
  async function undoAll() {
    undoing = true;
    try {
      const r = await post(`${base}/crash/undo-changes`, {});
      undone = r;
      say(r.done.length ? `Undid ${r.done.length === 1 ? '1 change' : `${r.done.length} changes`}. Start again to check; Mods › History can undo this.` : 'Nothing was undone.', !r.done.length);
      await load();
    } catch (e) {
      say(e.message, true);
    } finally {
      undoing = false;
    }
  }

  // Settings in the crash's mods' configs that work around it, keeping the mod. An item's switch asks first
  // (it deletes the ones in worlds); the rest change on one click, show the change and can be undone.
  const fromText = (sw) => sw.from || 'true';
  const toText = (sw) => sw.to || 'false';
  const fileName = (sw) => sw.file.split('/').pop();
  const action = (sw) => (sw.kind === 'limit' ? `Raise ${sw.label} to ${toText(sw)}` : `Turn off ${sw.label}`);
  const doneText = (sw) => (sw.kind === 'limit' ? `${sw.label} is ${toText(sw)}` : `${sw.label} is off`);
  async function switchOff(sw) {
    if (isItem(sw)) {
      const ok = await confirmIt(`Turn off ${sw.label}?`, {
        body: `Sets ${sw.key} to false in ${sw.file}, line ${sw.line}. Every ${sw.label} already in the worlds goes away. The config as it was goes to Mods › History.`,
        ok: 'Turn off',
      });
      if (!ok) return;
    }
    busy = true;
    try {
      await post(`${base}/crash/switch-off`, { file: sw.file, key: sw.key });
      say(`${doneText(sw)}. The old config is in Mods › History. Start the server to try again.`);
      await load();
    } catch (e) {
      say(e.message, true);
    } finally {
      busy = false;
    }
  }
  async function switchOn(sw) {
    busy = true;
    try {
      await post(`${base}/crash/switch-on`, { file: sw.file, key: sw.key });
      say(`${sw.kind === 'limit' ? `${sw.label} is ${fromText(sw)}` : `${sw.label} is on`} again. The config as it was is in Mods › History.`);
      await load();
    } catch (e) {
      say(e.message, true);
    } finally {
      busy = false;
    }
  }
  // The change as the push dialog takes it: players' Hopper applies it.
  const pushItems = (sw) => [{ rel: sw.file, client_rel: sw.file, diffs: [{ path: sw.path || [], key: sw.key, label: sw.label, client: fromText(sw), server: toText(sw) }] }];

  // ---- details -------------------------------------------------------------------
  const failed = $derived(card?.knock_ons?.failed || []);
  const nearby = $derived(card?.knock_ons?.nearby || []);
  const tookDown = $derived(failed.length + nearby.length);
  const lines = $derived(withGaps(card?.excerpt?.lines || []));
  const KIND = { added: Plus, updated: ArrowUp, rolled_back: Undo2, removed: Minus, turned_on: Power, turned_off: PowerOff };
  const day = (t) => exactLabel(t).replace(' · ', ', ').replace(/:\d\d$/, '');
  const kindLabel = (e) => (e.kind === 'updated' ? 'Updated' : e.kind === 'added' ? 'Added' : e.kind === 'removed' ? 'Removed' : e.kind === 'rolled_back' ? 'Rolled back' : e.kind === 'turned_on' ? 'Turned on' : 'Turned off');
  const files = $derived(
    card
      ? [
          { id: 'report', label: 'Crash report', rel: card.report },
          ...(card.log_file ? [{ id: 'log', label: 'Server log', rel: card.log_file }] : []),
        ]
      : [],
  );
  let copiedPath = $state('');
  async function copyPath(f) {
    if (await copyText(f.rel)) {
      copiedPath = f.id;
      setTimeout(() => (copiedPath = ''), 2000);
    }
  }
  const fileUrl = (rel) => `/api/v1/fs/${encodeURIComponent(server.id)}/file?path=${encodeURIComponent(rel)}`;
</script>

{#snippet icon(c, size = 'lg')}
  {@const m = modOf(c.file_name)}
  {#if m?.icon}<img class="ico {size}" src={m.icon} alt="" loading="lazy" />{:else}<span class="ico {size} ph" aria-hidden="true">{initial(c.name)}</span>{/if}
{/snippet}

<!-- A mod's name: its icon and a link that opens its panel beside the card. -->
{#snippet mod(c, small = false, bare = false)}
  {@const m = modOf(c.file_name)}
  {#if m}
    <button class="mod" title="Open {c.name}" onclick={() => onPeek(m)}>{#if !bare}{#if m.icon}<img src={m.icon} alt="" width="18" height="18" loading="lazy" />{:else}<span class="ph sm">{initial(c.name)}</span>{/if}{/if}<b class:small>{c.name}</b></button>
  {:else}
    <span class="mod" title={c.file_name}>{#if !bare}<span class="ph sm">{initial(c.name)}</span>{/if}<b class:small>{c.name}</b></span>
  {/if}
{/snippet}

{#snippet noTag(_s)}{/snippet}

{#snippet modFile(file)}{@render mod({ file_name: file, name: modOf(file)?.name || file })}{/snippet}

{#snippet offButton(c, main = false, long = false)}
  {#if removedText(c)}
    <span class="done"><Check size={13} />{removedText(c)}</span>
  {:else if !isOn(c.file_name)}
    <span class="done"><Check size={13} />{c.name} is off</span>
  {:else}
    <button class="btn" class:pri={main} disabled={busy || !modOf(c.file_name)} title="You can turn it back on in Mods, and History can undo it." onclick={() => offClick(c)}><PowerOff size={14} />{main || long || c.add_ons?.length || c.needed_by?.length ? offLabel(c) : 'Turn off'}</button>
  {/if}
{/snippet}

<!-- A mod the crash names by id ("needs arcane_framework"): the jar the server has (the same name and icon),
     the project a mod site lists (its page opens beside the card), the game or loader by its name; the id
     itself, quieter, only while the panel is still looking or when nothing is found. -->
{#snippet idMod(id)}
  {@const r = ids.refs[id]}
  {#if r?.kind === 'installed'}
    {@render modFile(r.file)}
  {:else if r?.kind === 'project'}
    <button class="mod" title="Open {r.name}" onclick={() => onProject?.(r)}>{#if r.icon}<img src={r.icon} alt="" width="18" height="18" loading="lazy" />{:else}<span class="ph sm">{initial(r.name)}</span>{/if}<b>{r.name}</b></button>
  {:else if r?.kind === 'loader' || LOADERS[id]}
    <span class="mod"><b>{LOADERS[id] || id}</b></span>
  {:else}
    <code class="rawid" title={r ? 'Hopper found no mod with this id' : 'Looking this mod up…'}>{id}</code>
  {/if}
{/snippet}

<!-- The mods the crash says are missing, each with Install (the first one is the card's filled button when nothing better is). -->
{#snippet needsBlock()}
  {#if fixes && needSuspects.length}
    <div class="fixes">
      {#each needRows as { id, ver, who } (id)}
          {@const ns = needState(id)}
          {@const first = missing[0]?.id === id}
          {@const s = who[0]}
          <div class="need">
            <span>{modOf(s.file_name)?.name || s.file_name.replace(/\.disabled$/, '').replace(/\.jar$/, '')}{who.length > 1 ? ` and ${who.length - 1} more need` : ' needs'}</span>{@render idMod(id)}{#if ver}<span class="ver">{ver}</span>{/if}
            {#if ns === 'installed'}
              <span class="done"><Check size={13} />Installed</span><span class="tiny muted">Start the server to try again.</span>
            {:else if ns === 'loader'}
              <span class="muted">Change it in the loader versions (the loader in the page header)</span>
            {:else}
              <button class="btn" class:pri={first && primary === 'install'} disabled={!!adding[id]} title="From Modrinth or CurseForge, with what it needs" onclick={() => installNeed(id)}>{#if adding[id]}<span class="spinner"></span>{adding[id]}{:else}<Download size={14} />Install{idName(id) ? ` ${idName(id)}` : ''}{/if}</button>
            {/if}
          </div>
      {/each}
    </div>
  {/if}
{/snippet}

{#snippet rollBtn(ch, main = false)}
  {#if back}
    <span class="done"><Check size={13} />{back.from || 'The older version'} is back</span><span class="tiny muted">Start the server to try again. Undo from Mods › History.</span>
  {:else}
    <button class="btn" class:pri={main} disabled={busy || alive} title={alive ? 'Stop the server first' : 'Swaps in the copy Hopper kept. The newer one goes to Mods › History, so you can undo this there.'} onclick={() => putBack(ch)}><Undo2 size={14} />{main ? (ch.from ? `Roll back to ${ch.from}` : 'Roll back to the older version') : `Undo the ${ch.name} update`}</button>
  {/if}
{/snippet}

<!-- A mod that only works on a player's PC: out of the server. -->
{#snippet moreFixes(c)}
  {#if fixes && susOf(c.file_name)?.client_only && modOf(c.file_name)}
    <button class="btn" disabled={busy || alive} title={alive ? 'Stop the server first' : `Moves ${c.file_name} to .hopper-backups`} onclick={() => removeFromServer(c)}><Trash2 size={14} />Remove from server</button>
  {/if}
{/snippet}

<!-- Settings that work around the crash while keeping the mod. -->
{#snippet switchBlock()}
  {#if fixes && (switches.length || switchedOff.length)}
    {@const firstNon = switches.findIndex((sw) => !isItem(sw))}
    <div class="fixes switches">
      <span class="tiny muted b">{primary === 'switch' ? 'What to do' : 'Or keep the mod and change a setting'}</span>
      {#each switches as sw, i (sw.file + sw.key)}
        <div class="sw">
          {#if isItem(sw)}
            <div class="line">
              <span>Keep</span>{#if fileOfMod(sw.mod_id)}{@render modFile(fileOfMod(sw.mod_id))}{:else}{@render idMod(sw.mod_id)}{/if}<span>and turn off only the item that broke:</span><code>{sw.key} = true</code><span class="tiny muted">in {sw.file}, line {sw.line}</span>
            </div>
            <div class="row acts">
              <button class="btn" disabled={busy || alive} title={alive ? 'Stop the server first: it may write its config back when it stops.' : 'Sets it to false after you confirm. The old config goes to Mods › History.'} onclick={() => switchOff(sw)}><PowerOff size={14} />Turn off {sw.label}…</button>
              <button class="btn ghost" title="Opens the file in the editor" onclick={() => openFile(sw.file)}><FileText size={14} />Open config</button>
            </div>
            <div class="tiny warnline"><b>Existing {sw.label} will be deleted.</b> Every {sw.label} already in the worlds goes away the next time they load.</div>
          {:else}
            <div class="line strong">
              <span>{sw.kind === 'limit' ? `Raise ${sw.label} in` : `Turn off ${sw.label} in`}</span>{#if fileOfMod(sw.mod_id)}{@render modFile(fileOfMod(sw.mod_id))}{:else}{@render idMod(sw.mod_id)}{/if}{#if sw.kind === 'limit'}<span>to {toText(sw)}</span>{/if}<span class="tiny muted">({sw.file} · {sw.key})</span>
            </div>
            {#if sw.why}<div class="tiny muted">{sw.why}</div>{/if}
            <div class="row acts">
              <button class="btn" class:pri={i === firstNon && primary === 'switch'} disabled={busy || alive} title={alive ? 'Stop the server first: it may write its config back when it stops.' : 'Changes this one setting. The old file goes to Mods › History, and Undo puts it back.'} onclick={() => switchOff(sw)}><PowerOff size={14} />{action(sw)}</button>
              <button class="btn ghost" title="Opens the file in the editor" onclick={() => openFile(sw.file)}><FileText size={14} />Open config</button>
            </div>
          {/if}
        </div>
      {/each}
      {#each switchedOff as sw, i (sw.file + sw.key)}
        <div class="sw">
          <div class="line"><span class="done"><Check size={13} />{doneText(sw)}</span><span class="tiny muted">{data.changes?.[i]?.length ? 'Start the server to try again. The old file is in Mods › History.' : `${sw.key} = ${toText(sw)} in ${fileName(sw)}. Start the server to try again.`}</span></div>
          {#if data.changes?.[i]?.length}
            <div class="diff">
              <div class="tiny muted">{sw.file}</div>
              {#each data.changes[i] as [isNew, text], k (k)}<div class="dl" class:add={isNew} class:del={!isNew}>{isNew ? '+' : '-'} {text.trim()}</div>{/each}
            </div>
          {/if}
          <div class="row acts">
            {#if sw.shared}<button class="btn" disabled={busy} title="Players' Hopper shows the change and applies it on one click" onclick={() => (pushing = sw)}>Send to players…</button>{/if}
            <button class="btn ghost" disabled={busy || alive} title={alive ? 'Stop the server first' : `Sets ${sw.key} = ${fromText(sw)} again. The config as it is now goes to Mods › History.`} onclick={() => switchOn(sw)}><Undo2 size={14} />{isItem(sw) ? 'Turn it back on' : 'Undo'}</button>
          </div>
        </div>
      {/each}
    </div>
  {/if}
{/snippet}

{#snippet copyButton(main = false)}
  <button class="btn" class:pri={main} class:ghostish={!main} disabled={aiBusy} title="Uploads the report and log to mclo.gs and copies a short message to paste into an AI chat" onclick={copyAi}>
    {#if aiBusy}<span class="spinner"></span>Uploading…{:else if aiCopied}<Check size={14} />Copied{:else}<Bot size={14} />Copy for AI{/if}
  </button>
{/snippet}

{#if pushing}<PushPlayers {server} items={pushItems(pushing)} onClose={() => (pushing = null)} />{/if}

{#if loading && !card && !err}
  <div class="muted small row"><span class="spinner"></span>Reading the report…</div>
{:else if err}
  <div class="card col">
    <b class="small">Hopper couldn't read this report</b>
    <p class="tiny err">{err}</p>
    <div class="row acts">
      <button class="btn sm" onclick={load}><RefreshCw size={13} />Try again</button>
      {#if path}<button class="btn sm" onclick={() => openFile(path)}><FileText size={13} />Open report</button>{/if}
    </div>
  </div>
{:else if data && !card}
  <div class="card col">
    <b class="small">Hopper couldn't read this report</b>
    <p class="tiny muted">It may not be a Minecraft crash report. Open it to see what it says.</p>
    <div class="row acts">
      {#if path}<button class="btn sm" onclick={() => openFile(path)}><FileText size={13} />Open report</button>{/if}
      {#if path && canShareLog(server)}<button class="btn sm" onclick={() => onShare(path)}><Share2 size={13} />Share on mclo.gs</button>{/if}
    </div>
  </div>
{:else if card}
  <section class="crash" aria-label="What Hopper found in the crash" class:playing>
    <header class="head">
      <span class="what"><AlertTriangle size={14} />{data.stuck_line ? 'The server got stuck starting' : `The server crashed ${whileWhat(card.stage)}`}</span>
      <span class="when" title={fullDate(data.when)}>{exactLabel(data.when)}</span>
      {#if times}<span class="chip crashed" title={fullDate(times.first)}>{times.n} times since {exactLabel(times.first).replace('Today · ', '')}</span>{/if}
      <span class="grow"></span>
      <!-- Only the "sure" answer has no Copy for AI of its own. -->
      {#if verdict.case === 'sure'}{@render copyButton(false)}{/if}
    </header>

    {#if aiAsk}
      <div class="ainote" role="status">
        <span>Copy for AI uploads the crash report and log to mclo.gs, with your user folder and names hidden, and copies a short message with the two links.</span>
        <span class="row acts"><button class="btn sm" onclick={uploadAi}>Upload and copy</button><button class="btn sm ghost" onclick={() => (aiAsk = false)}>Cancel</button></span>
      </div>
    {/if}
    {#if aiText}
      <div class="ainote col">
        <span>The browser wouldn't copy it. Select the text and copy it yourself:</span>
        <textarea class="aitext" readonly rows="4" onfocus={(e) => e.currentTarget.select()}>{aiText}</textarea>
      </div>
    {/if}

    <!-- How far the server got. The answer below shows at once; this plays beside it the first time. -->
    <div class="load" style:--n={ticker.length - 1}>
      <div class="ticker">
        <span class="tlabel">{card.stage === 'world' ? 'While running:' : 'Starting the server:'}</span>
        <div class="twin" aria-hidden="true"><div class="tick">{#each ticker as t, i (i)}<div class="trow" class:last={i === ticker.length - 1} class:sure={i === ticker.length - 1 && verdict.case === 'sure'}>{t}</div>{/each}</div></div>
      </div>
      <div class="bar" role="img" aria-label="The server stopped at {labels[stageIx]}, step {stageIx + 1} of {labels.length}">
        <div class="fill" style:width="{stopAt(labels[stageIx], labels)}%"></div>
        <div class="stop" style:left="{stopAt(labels[stageIx], labels)}%"><X size={12} strokeWidth={4} /></div>
      </div>
      <div class="stages">{#each labels as _, i (i)}<span class:here={i === stageIx} class:past={i < stageIx}>{labelOf(i)}</span>{/each}</div>
    </div>

    <!-- The answer. -->
    {#if verdict.case === 'sure'}
      {@const s = verdict.suspect}
      {@const sm = modOf(s.file_name)}
      <div class="answer">
        <div class="who">
          {#if sm}<button class="iconbtn" title="Open {s.name}" onclick={() => onPeek(sm)}>{@render icon(s)}</button>{:else}{@render icon(s)}{/if}
          <div class="said">
            <h2>{#if sm}<button class="nm" onclick={() => onPeek(sm)}>{s.name}</button>{:else}{s.name}{/if} {s.turn_on?.length ? 'is turned off, and the pack needs it.' : 'stopped the server here.'}</h2>
            <div class="why"><span class="verd sure">We're sure</span><span class="muted">{sureWhy(card)}</span></div>
          </div>
        </div>
        {@render needsBlock()}
        {#if fixes && s.turn_on?.length}
          {@const off = s.turn_on.filter((f) => !isOn(f))}
          <div class="row acts">
            {#if off.length}
              <button class="btn pri" disabled={busy} onclick={() => turnOnFiles(off)}><Undo2 size={14} />{onLabel(s)}</button>
            {:else}
              <span class="done"><Check size={13} />{s.name} is on</span><span class="tiny muted">Start the server to try again.</span>
            {/if}
          </div>
        {:else if fixes}
          <div class="row acts">
            {#if rollback}{@render rollBtn(rollback, primary === 'rollback')}{/if}
            {@render offButton(s, primary === 'off', true)}
            <button class="btn" disabled={checking || !modOf(s.file_name)} onclick={() => checkUpdate(s)}>{#if checking}<span class="spinner"></span>Checking…{:else}Check for an update{/if}</button>
            {@render moreFixes(s)}
            {#if undoUpdate}{@render rollBtn(undoUpdate)}{/if}
          </div>
          {#if rollback && !back}<div class="tiny muted">Rolling back is safe. The newer version goes to History, so you can undo it there.</div>{/if}
          {#if !isOn(s.file_name)}<div class="tiny muted">Start the server to try again.</div>{/if}
        {/if}
        {@render switchBlock()}
        {#if failed.length}<p class="note">{failed.length === 1 ? '1 other mod' : `${failed.length} other mods`} failed only because of it. Leave {failed.length === 1 ? 'it' : 'them'} on.</p>{/if}
      </div>
    {:else if verdict.case === 'narrowed' && verdict.candidates.length === 1}
      {@const c = verdict.candidates[0]}
      {@const cm = modOf(c.file_name)}
      <div class="answer">
        <div class="who">
          {#if cm}<button class="iconbtn" title="Open {c.name}" onclick={() => onPeek(cm)}>{@render icon(c)}</button>{:else}{@render icon(c)}{/if}
          <div class="said">
            <h2>Most likely {#if cm}<button class="nm" onclick={() => onPeek(cm)}>{c.name}</button>{:else}{c.name}{/if}, but Hopper isn't sure.</h2>
            <div class="why"><span class="verd maybe">Not sure</span><span class="muted">{c.why}</span></div>
          </div>
        </div>
        {@render needsBlock()}
        <div class="row acts">
          {@render copyButton(primary === 'ai')}
          {#if fixes}{@render offButton(c)}{@render moreFixes(c)}{#if undoUpdate}{@render rollBtn(undoUpdate)}{/if}{/if}
        </div>
        {#if fixes && !isOn(c.file_name)}<div class="tiny muted">Start the server to try again.</div>{/if}
        {@render switchBlock()}
        {#if failed.length}<p class="note">{failed.length === 1 ? '1 other mod' : `${failed.length} other mods`} failed only because of the first error. Leave {failed.length === 1 ? 'it' : 'them'} on.</p>{/if}
      </div>
    {:else if verdict.case === 'narrowed'}
      <div class="answer">
        <div class="said">
          <h2>It stopped in one of these {verdict.candidates.length} mods.</h2>
          <p class="muted sub">The log points at them but doesn't say which one. Hopper won't guess.</p>
        </div>
        <ul class="cands">
          {#each verdict.candidates as c (c.file_name)}
            <li class="cand">
              {@render icon(c, 'md')}
              <div class="ctext">
                {@render mod(c, false, true)}
                {#if c.pair_of}<span class="tiny muted">Goes with {verdict.candidates.find((x) => x.file_name === c.pair_of)?.name || 'the one above'}</span>{/if}
                {#if c.changed}<span class="chip warn">{kindLabel(c.changed)} {day(c.changed.when)}</span>{/if}
              </div>
              {#if fixes}{@render offButton(c)}{@render moreFixes(c)}{/if}
            </li>
          {/each}
        </ul>
        {@render needsBlock()}
        <div class="row acts">{@render copyButton(primary === 'ai')}{#if fixes && undoUpdate}{@render rollBtn(undoUpdate)}{/if}<span class="tiny muted hint">Uploads the report and log to mclo.gs and copies a short message to paste into an AI chat.</span></div>
        {@render switchBlock()}
        {#if failed.length}<p class="note">{failed.length === 1 ? '1 other mod' : `${failed.length} other mods`} failed only because of the first error. Leave {failed.length === 1 ? 'it' : 'them'} on.</p>{/if}
      </div>
    {:else if card.memory}
      <!-- No mod to turn off, and no changes to undo: the fix is more memory. -->
      <div class="answer">
        <div class="said">
          <h2>The server ran out of memory.</h2>
          <p class="muted sub">{note}</p>
        </div>
        <div class="row acts">
          <button class="btn pri" onclick={openMemory}><MemoryStick size={14} />Change memory</button>
          {@render copyButton(false)}
        </div>
      </div>
    {:else}
      <div class="answer">
        <div class="said">
          <h2>{card.headline || "Hopper can't tell which mod this was."}</h2>
          <p class="muted sub">
            {card.headline ? "The server can't start without what's listed here. Installing it fixes this." : note || "The log doesn't point at a mod, so Hopper won't guess."}
            {#if entries.length && !card.headline}
              {entries.length === 1 ? '1 mod changed' : `${entries.length} mods changed`} {card.changes.since ? 'since the server last worked' : 'in the two weeks before the crash'}. The cause may be among {entries.length === 1 ? 'it' : 'them'}.
            {/if}
          </p>
        </div>
        {@render needsBlock()}
        <div class="row acts">
          {@render copyButton(primary === 'ai')}
          {#if entries.length}<button class="btn" onclick={openHistory}><History size={14} />See what changed</button>{/if}
          {#if fixes && canUndo}<button class="btn" disabled={undoing || busy || alive} title={alive ? 'Stop the server first' : 'Puts back the older copies History kept, turns added mods off and switched mods back, as one History entry you can undo.'} onclick={undoAll}>{#if undoing}<span class="spinner"></span>Undoing…{:else}<Undo2 size={14} />Undo those changes{/if}</button>{/if}
        </div>
        {#if undone}
          <div class="tiny muted undone">
            {#if undone.done.length}<span class="done"><Check size={13} />Undone: {undone.done.join(', ')}.</span> Start the server to try again.{/if}
            {#each undone.left as l (l.name)}<div>{l.name}: {l.why}</div>{/each}
          </div>
        {/if}
        {@render switchBlock()}
      </div>
    {/if}

    {#if data.stuck_line}<p class="note">{data.stuck_line}</p>{/if}
    {#if note && verdict.case !== 'unsure'}<p class="note">{note}</p>{/if}
    {#if data.lingered}<div class="tiny muted">{data.lingered}</div>{/if}
    {#if data.follow_note}<div class="tiny muted follow"><Info size={12} />{data.follow_note}</div>{/if}

    {#if picking}
      <CrashTurnOff suspects={picking} mod={modFile} tag={noTag} named={(t) => t} nameOf={(f) => modOf(f)?.name || f} {busy} onConfirm={turnOff} onCancel={() => (picking = null)} />
    {/if}

    <footer class="foot">
      <button class="link" aria-expanded={details} onclick={() => (details = !details)}>{#if details}<ChevronDown size={13} />Hide details{:else}<ChevronRight size={13} />Show details{/if}</button>
      {#if canShareLog(server)}<button class="link" title="Puts the report on mclo.gs, after showing what is hidden" onclick={() => onShare(card.report)}><Share2 size={13} />Share with someone who can help</button>{/if}
      <button class="link" onclick={() => openFile(card.report)}><FileText size={13} />Open report</button>
      <a class="link" href={issueUrl(`Crash: ${crash?.headline || 'the server crashed'}`)} target="_blank" rel="noopener" title="Tell Hopper's makers it named the wrong mod"><Bug size={13} />Report a wrong cause</a>
      {#if !path || fixes}<button class="link end" disabled={loading} title="Look again" aria-label="Look again" onclick={load}><RefreshCw size={13} /></button>{/if}
    </footer>

    {#if details}
      <div class="details">
        <section>
          <h3>{verdict.case === 'sure' || card.memory ? 'Why Hopper is sure' : "Why Hopper isn't sure"}</h3>
          <ul class="proof">
            {#each card.evidence as ev (ev.check)}
              <li><span class="mark" class:yes={ev.yes} aria-label={ev.yes ? 'Yes' : 'No'}>{#if ev.yes}<Check size={12} strokeWidth={3} />{:else}<X size={12} strokeWidth={3} />{/if}</span><div class="et"><b>{ev.title}</b><span class="muted">{ev.text}</span></div></li>
            {/each}
          </ul>
        </section>

        {#if stepSuspects.length}
          <section>
            <h3>What to do</h3>
            {#each stepSuspects as s (s.file_name)}
              <div class="steps">
                <b>{modOf(s.file_name)?.name || s.file_name.replace(/\.disabled$/, '').replace(/\.jar$/, '')}</b>
                <ol>{#each stepsOf(s) as t, k (k)}<li><span class="muted">{k + 1}.</span><span>{named(t)}</span></li>{/each}</ol>
              </div>
            {/each}
          </section>
        {/if}

        {#if tookDown}
          <section>
            <h3>What it took down ({tookDown === 1 ? '1 mod' : `${tookDown} mods`}, leave {tookDown === 1 ? 'it' : 'them'} on)</h3>
            {#if failed.length}
              <div class="group">
                <span class="gl">Failed because {card.knock_ons.because_of?.name || 'the first mod'} failed ({failed.length})</span>
                <div class="chips">{#each allFailed ? failed : failed.slice(0, CHIPS) as k (k.file_name)}<span class="kchip">{@render mod(k, true)}</span>{/each}</div>
                {#if failed.length > CHIPS}<button class="link more" onclick={() => (allFailed = !allFailed)}>{allFailed ? 'Show fewer' : `Show ${failed.length - CHIPS} more`}</button>{/if}
              </div>
            {/if}
            {#if nearby.length}
              <div class="group">
                <span class="gl">Were only running nearby ({nearby.length})</span>
                <div class="chips">{#each allNearby ? nearby : nearby.slice(0, CHIPS) as k (k.file_name)}<span class="kchip">{@render mod(k, true)}</span>{/each}</div>
                {#if nearby.length > CHIPS}<button class="link more" onclick={() => (allNearby = !allNearby)}>{allNearby ? 'Show fewer' : `Show ${nearby.length - CHIPS} more`}</button>{/if}
              </div>
            {/if}
          </section>
        {/if}

        <section>
          <h3>Since it last worked</h3>
          {#if !card.changes.since}<p class="tiny muted">Hopper hasn't seen this server start fine, so these are the changes from the two weeks before the crash.</p>{/if}
          <ul class="changes">
            {#if card.changes.since}
              <li><span class="cw">{day(card.changes.since)}</span><span class="cm ok"><Check size={12} strokeWidth={3} /></span><span class="ct">Last start that worked</span></li>
            {/if}
            {#each entries as e (e.kind + e.file_name + e.when)}
              {@const KindIcon = KIND[e.kind] || Minus}
              <li><span class="cw">{day(e.when)}</span><span class="cm"><KindIcon size={12} strokeWidth={2.5} /></span><span class="ct">{changeText(e)}</span>{#if e.involved}<span class="chip warn">involved</span>{/if}</li>
            {/each}
            <li><span class="cw">{day(data.when)}</span><span class="cm bad"><X size={12} strokeWidth={3} /></span><span class="ct">This crash</span></li>
            {#if card.changes.since && !entries.length}<li class="none"><span class="cw"></span><span class="cm"></span><span class="ct muted">No mods changed since then.</span></li>{/if}
          </ul>
          <button class="link more" onclick={openHistory}><History size={13} />Open History</button>
        </section>

        {#if lines.length}
          <section>
            <h3>The error, from the log</h3>
            <div class="code" role="region" aria-label="Lines from {card.excerpt.file}">
              {#each lines as l (l.number)}
                {#if l.gap}
                  <div class="ln gapln"><span class="no"></span><span class="tx">…</span></div>
                {:else}
                  <div class="ln" class:first={l.first_error} class:names={l.names_mod && !l.first_error}><span class="no">{l.number.toLocaleString()}</span><span class="tx">{l.text}</span></div>
                {/if}
              {/each}
            </div>
            <span class="tiny muted">From {card.excerpt.file}. Highlighted: the first error, and the lines that name the mod.</span>
          </section>
        {/if}

        <section>
          <h3>Files</h3>
          <div class="files">
            {#each files as f (f.id)}
              <div class="frow">
                <span class="fl">{f.label}</span>
                <span class="fp" title={f.rel}>{f.rel}</span>
                <span class="fa">
                  <span class="split">
                    {#if openable(f.rel)}<button class="btn sm" onclick={() => openFile(f.rel)}><ExternalLink size={13} />Open</button>{/if}
                    <button class="btn sm" aria-label="Copy path of {f.label}" onclick={() => copyPath(f)}>{#if copiedPath === f.id}<Check size={12} />Copied{:else}<Copy size={12} />Path{/if}</button>
                  </span>
                  <button class="btn sm" onclick={() => download(fileUrl(f.rel))}><Download size={13} />Download</button>
                </span>
              </div>
            {/each}
          </div>
        </section>
      </div>
    {/if}
  </section>
{/if}

<style>
  .crash { container-type: inline-size; display: flex; flex-direction: column; gap: 16px; padding: 16px 18px; border: 1px solid color-mix(in srgb, var(--red) 40%, var(--line)); border-radius: var(--radius-lg); background: var(--surface); }
  .head { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 10px; }
  .what { display: inline-flex; align-items: center; gap: 6px; font-size: 14px; font-weight: 600; color: var(--ink-red); }
  .when { font-size: 12.5px; color: var(--muted); }
  .grow { flex: 1; min-width: 0; }
  .acts { gap: 8px; flex-wrap: wrap; }
  .err { color: var(--red-text); }
  .btn.ghostish { background: none; }
  .ainote { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px 14px; padding: 10px 12px; border-radius: var(--radius); background: var(--raise); font-size: 12.5px; line-height: 1.45; }
  .ainote > span:first-child { flex: 1 1 300px; min-width: 0; }
  .aitext { width: 100%; font-family: var(--mono); font-size: 12px; padding: 6px 8px; border-radius: var(--radius); border: 1px solid var(--input-line); background: var(--base); resize: vertical; }

  /* The load bar: how far the server got. */
  .load { display: flex; flex-direction: column; gap: 14px; padding: 16px 18px 14px; border-radius: var(--radius-lg); background: var(--base); border: 1px solid var(--line); --row: 28px; }
  .ticker { display: flex; align-items: center; gap: 12px; height: var(--row); }
  .tlabel { flex: none; font-size: 12.5px; color: var(--muted); }
  .twin { flex: 1; min-width: 0; height: var(--row); overflow: hidden; }
  .tick { transform: translateY(calc(var(--n) * var(--row) * -1)); }
  .trow { height: var(--row); display: flex; align-items: center; font-size: 15px; font-weight: 600; color: var(--subtle); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .trow.last { color: var(--ink-gold); }
  .trow.last.sure { color: var(--ink-red); }
  .bar { position: relative; height: 10px; border-radius: 999px; background: var(--raise); }
  .fill { position: absolute; inset: 0 auto 0 0; border-radius: 999px; background: var(--green); }
  .stop { position: absolute; top: -6px; width: 22px; height: 22px; margin-left: -11px; border-radius: 50%; background: var(--red); color: #fff; display: flex; align-items: center; justify-content: center; }
  .stages { display: grid; grid-template-columns: repeat(5, minmax(0, 1fr)); font-size: 12px; color: var(--muted); text-align: center; }
  .stages span { padding: 0 3px; overflow-wrap: anywhere; line-height: 1.3; }
  .stages .past { color: var(--subtle); }
  .stages .here { color: var(--ink-red); font-weight: 600; }
  /* Only the first time this crash is shown; none when the browser asks for less motion. */
  .playing .tick { animation: tick .7s steps(var(--n), end) both; }
  .playing .fill { animation: fill .7s cubic-bezier(.25, .7, .35, 1) both; }
  .playing .stop { animation: stopin .7s cubic-bezier(.25, .7, .35, 1) both, pulse 1s ease-out .7s 2; }
  @keyframes tick { from { transform: translateY(0); } }
  @keyframes fill { from { width: 0; } }
  @keyframes stopin { from { left: 0; } }
  @keyframes pulse { from { box-shadow: 0 0 0 0 color-mix(in srgb, var(--red) 70%, transparent); } to { box-shadow: 0 0 0 12px transparent; } }
  @media (prefers-reduced-motion: reduce) { .playing .tick, .playing .fill, .playing .stop { animation: none; } }

  /* The answer. */
  .answer { display: flex; flex-direction: column; gap: 14px; }
  .who { display: flex; align-items: center; gap: 16px; }
  .said { display: flex; flex-direction: column; gap: 6px; min-width: 0; }
  h2 { font-size: 22px; line-height: 1.25; font-weight: 600; overflow-wrap: anywhere; }
  .sub { font-size: 13.5px; line-height: 1.5; max-width: 70ch; }
  .why { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 10px; font-size: 13px; }
  .verd { display: inline-flex; align-items: center; height: 22px; padding: 0 10px; border-radius: 999px; font-weight: 600; font-size: 12.5px; }
  .verd.sure { color: var(--ink-green); background: var(--green-dim); }
  .verd.maybe { color: var(--ink-gold); background: var(--gold-dim); }
  .note { font-size: 13px; color: var(--subtle); }
  .nm { font: inherit; font-weight: inherit; color: inherit; text-decoration: underline; text-decoration-color: color-mix(in srgb, currentColor 35%, transparent); text-underline-offset: 3px; padding: 0; }
  .nm:hover { color: var(--t-acc); text-decoration-color: currentColor; }
  .iconbtn { padding: 0; border-radius: 12px; flex: none; display: inline-flex; }
  .ico { flex: none; border-radius: 12px; object-fit: cover; background: var(--raise); }
  .ico.lg { width: 60px; height: 60px; box-shadow: 0 0 0 3px var(--red); }
  .answer:has(.verd.maybe) .ico.lg { box-shadow: none; }
  .ico.md { width: 36px; height: 36px; border-radius: 8px; }
  .ph { display: inline-flex; align-items: center; justify-content: center; font-weight: 700; color: var(--ink-acc); background: var(--acc-dim); }
  .ico.lg.ph { font-size: 24px; }
  .ico.md.ph { font-size: 15px; }
  .ph.sm { width: 18px; height: 18px; border-radius: var(--radius-sm); font-size: 11px; flex: none; }
  .btn { padding: 8px 14px; font-size: 14px; min-height: 36px; }
  .hint { max-width: 46ch; }
  .cands { list-style: none; display: flex; flex-direction: column; gap: 8px; }
  .cand { display: flex; align-items: center; gap: 12px; padding: 10px 12px; border: 1px solid var(--line); border-radius: var(--radius); background: var(--base); }
  .ctext { flex: 1; min-width: 0; display: flex; flex-wrap: wrap; align-items: center; gap: 2px 10px; }
  .done { display: inline-flex; align-items: center; gap: 5px; font-size: 13px; color: var(--t-green); }
  .undone { display: flex; flex-direction: column; gap: 2px; }
  .follow { display: flex; gap: 6px; align-items: flex-start; }
  .follow :global(svg) { flex: none; margin-top: 2px; }
  /* The ways to fix it besides turning the mod off: what a crash needs, and settings that work around it. */
  .fixes { display: flex; flex-direction: column; gap: 10px; padding: 12px 14px; border-radius: var(--radius); border: 1px solid var(--line); background: var(--base); }
  .need { display: flex; align-items: center; flex-wrap: wrap; gap: 6px 10px; font-size: 13px; }
  .need .ver { font-family: var(--mono); color: var(--muted); }
  .rawid { color: var(--muted); font-size: 12px; overflow-wrap: anywhere; }
  .sw { display: flex; flex-direction: column; gap: 6px; }
  .sw + .sw { padding-top: 10px; border-top: 1px solid var(--line); }
  .line { font-size: 13px; line-height: 24px; }
  .line > :global(*) { margin-right: 6px; vertical-align: middle; }
  .strong { font-weight: 600; }
  .b { font-weight: 600; }
  .warnline { color: var(--t-gold); white-space: normal; }
  .diff { display: flex; flex-direction: column; gap: 2px; padding: 6px 8px; border-radius: var(--radius); border: 1px solid var(--line); background: var(--term); font-family: var(--mono); font-size: 12px; }
  .dl { padding: 1px 4px; border-radius: var(--radius-sm); white-space: pre-wrap; overflow-wrap: anywhere; }
  .dl.add { color: var(--ink-green); background: var(--green-dim); }
  .dl.del { color: var(--ink-red); background: var(--red-dim); }
  code { font-family: var(--mono); font-size: 12px; color: var(--t-gold); }
  .steps { display: flex; flex-direction: column; gap: 2px; font-size: 13px; }
  .steps ol { list-style: none; display: flex; flex-direction: column; gap: 2px; }
  .steps li { display: flex; gap: 6px; }
  .steps li > :first-child { flex: none; width: 1rem; }

  .mod { display: inline-flex; align-items: center; gap: 7px; max-width: 100%; color: var(--text); padding: 0; min-width: 0; }
  button.mod:hover b { color: var(--t-acc); }
  .mod img { width: 18px; height: 18px; border-radius: var(--radius-sm); flex: none; }
  .mod b { font-weight: 600; font-size: 14px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .mod b.small { font-size: 12.5px; }

  .foot { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 18px; padding-top: 12px; border-top: 1px solid var(--line); }
  .link { display: inline-flex; align-items: center; gap: 5px; font-size: 13px; color: var(--subtle); padding: 2px 0; border-radius: var(--radius-sm); }
  .link:hover:not(:disabled) { color: var(--text); }
  .link.end { margin-left: auto; }
  .more { margin-top: 4px; }

  /* Details. */
  .details { display: flex; flex-direction: column; gap: 22px; padding-top: 4px; }
  .details section { display: flex; flex-direction: column; gap: 10px; min-width: 0; }
  h3 { font-size: 11px; text-transform: uppercase; letter-spacing: .06em; color: var(--muted); font-weight: 600; }
  .proof { list-style: none; display: flex; flex-direction: column; gap: 10px; }
  .et { display: flex; flex-direction: column; min-width: 0; overflow-wrap: anywhere; }
  .proof li { display: flex; gap: 10px; align-items: flex-start; font-size: 13px; line-height: 1.45; }
  .mark { flex: none; width: 20px; height: 20px; margin-top: 1px; border-radius: 50%; display: inline-flex; align-items: center; justify-content: center; color: var(--ink-red); background: var(--red-dim); }
  .mark.yes { color: var(--ink-green); background: var(--green-dim); }
  .group { display: flex; flex-direction: column; gap: 6px; }
  .gl { font-size: 13px; font-weight: 600; }
  .chips { display: flex; flex-wrap: wrap; gap: 6px; }
  .kchip { display: inline-flex; align-items: center; max-width: 100%; padding: 3px 8px; border-radius: var(--radius-sm); background: var(--raise); }
  .changes { list-style: none; display: flex; flex-direction: column; }
  .changes li { display: grid; grid-template-columns: 8.5rem 22px minmax(0, 1fr) auto; align-items: center; gap: 4px 10px; padding: 7px 0; border-top: 1px solid var(--line); font-size: 13px; }
  .changes li:first-child { border-top: 0; }
  .cw { font-size: 12px; color: var(--muted); }
  .cm { width: 22px; height: 22px; border-radius: var(--radius-sm); display: inline-flex; align-items: center; justify-content: center; color: var(--ink-blue); background: var(--blue-dim); }
  .cm.ok { color: var(--ink-green); background: var(--green-dim); }
  .cm.bad { color: var(--ink-red); background: var(--red-dim); }
  .ct { min-width: 0; overflow-wrap: anywhere; }
  .code { border: 1px solid var(--line); border-radius: var(--radius); background: var(--term); overflow: hidden; padding: 6px 0; font-family: var(--mono); font-size: 12px; line-height: 18px; }
  .ln { display: flex; gap: 12px; padding: 0 12px; color: var(--subtle); }
  .no { flex: none; width: 5.5ch; text-align: right; color: var(--ink-muted); user-select: none; }
  .tx { min-width: 0; white-space: pre-wrap; overflow-wrap: anywhere; }
  .ln.names { background: color-mix(in srgb, var(--red) 12%, transparent); color: var(--text); }
  .ln.first { background: color-mix(in srgb, var(--red) 24%, transparent); color: var(--text); }
  .gapln { color: var(--muted); }
  .files { display: flex; flex-direction: column; }
  .frow { display: grid; grid-template-columns: 7.5rem minmax(0, 1fr) auto; align-items: center; gap: 6px 12px; padding: 8px 0; border-top: 1px solid var(--line); }
  .frow:first-child { border-top: 0; }
  .fl { font-size: 13px; font-weight: 600; }
  .fp { font-family: var(--mono); font-size: 12px; color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .fa { display: inline-flex; gap: 8px; flex-wrap: wrap; justify-content: flex-end; }
  /* Open and Path are one control. */
  .split { display: inline-flex; }
  .split .btn { border-radius: 0; }
  .split .btn:first-child { border-radius: var(--radius) 0 0 var(--radius); }
  .split .btn:last-child { border-radius: 0 var(--radius) var(--radius) 0; margin-left: -1px; }
  .split .btn:only-child { border-radius: var(--radius); }
  .btn.sm { min-height: 28px; font-size: 12px; padding: 3px 9px; }

  @container (max-width: 560px) {
    h2 { font-size: 18px; }
    .ico.lg { width: 48px; height: 48px; }
    .who { gap: 12px; }
    .acts .btn { flex: 1 1 auto; justify-content: center; }
    .cand { flex-wrap: wrap; }
    .ctext { flex-basis: calc(100% - 48px); }
    .cand :global(.btn) { margin-left: 48px; }
    .changes li { grid-template-columns: 22px minmax(0, 1fr) auto; }
    .changes .cw { grid-column: 1 / -1; padding-top: 2px; }
    .frow { grid-template-columns: minmax(0, 1fr); }
    .fa { justify-content: flex-start; }
    .stages { font-size: 11px; }
    .crash { padding: 14px; }
    .load { padding: 14px 12px 12px; }
    .tlabel { display: none; }
  }
</style>
