<script>
  // After a crashed start: the panel's read of the crash, laid out like
  // Hopper desktop's crash card (logs.rs crash_card, logs/crash_story.rs):
  // when a mod stopped the server from starting and the crash came after,
  // the fix first, then "What happened" in order; otherwise the headline
  // and each mod it names, most certain first, with Certain / Likely /
  // Possible and why. Mod names carry their icon and open the mod peek.
  // With `given` (a report picked in Logs & crashes: {crash, report, names,
  // lingered}) it shows that one instead, read-only: no fixes from an old
  // report.
  import { issueUrl } from './lib/report.js';
  import { AlertTriangle, FileText, Share2, RefreshCw, Undo2, PowerOff, Trash2, Check, ChevronDown, ChevronRight, Info, Download, Bug } from '@lucide/svelte';
  import { api, post } from './lib/api.js';
  import { followJob } from './lib/jobs.js';
  import { removeMods, setOn } from './lib/modops.js';
  import { relative } from './lib/worlds.js';
  import { say } from './lib/toast.svelte.js';
  import { confirmIt } from './lib/dialog.svelte.js';
  import { exactLabel, fullDate } from './lib/worlds.js';
  import CrashTurnOff from './CrashTurnOff.svelte';
  import PushPlayers from './lib/PushPlayers.svelte';
  import { untrack } from 'svelte';
  import { ModIds } from './lib/modids.svelte.js';
  import { readIds, LOADERS } from './lib/modids.js';

  // times: {n, first} when the picked report's failure came more than once.
  // onPeek(mod): an installed mod's panel; onProject({source, id}): a mod the
  // server doesn't have, as its site lists it.
  import { canShareLog } from './lib/nodes.js';
  let { server, onPeek, onProject = null, onShare, openFile, given = null, fixes = false, times = null } = $props();
  // Fixes (put back, turn off) are for the crash the server last had: a
  // picked report shows them only when it is that one (`fixes`).
  const canFix = $derived(!given || fixes);
  // The mods the crash names: the first two, the rest a click away.
  const FOLD = 2;
  let more = $state(false);
  // The head's Share menu.
  let shareOpen = $state(false);
  const fold = (list) => (more ? list : list.slice(0, FOLD));

  const sid = $derived(server.id);
  const base = $derived(`/servers/${encodeURIComponent(server.id)}`);
  const alive = $derived(['running', 'starting', 'stopping'].includes(server.state));
  // Looked at again when the server stops or crashes (a new start's result).
  const settled = $derived(server.state === 'crashed' || server.state === 'stopped');
  let crash = $state(null);
  // What Hopper changed for each setting turned off since (lines: [isNew, text]).
  let changes = $state([]);
  // A changed setting being sent to players (the push dialog's items).
  let pushing = $state(null);
  let report = $state(null);
  let lingered = $state(null);
  let mods = $state([]);
  // Where each mod id the crash says is missing stands now: installed
  // since, the game or its loader, or still missing (the panel's read).
  let needsNow = $state({});
  // Mod ids being added from this card (id -> what the job says).
  let adding = $state({});
  let checking = $state(false);
  // Mods (jars) whose "Why?" list is open (what Hopper weighed for each).
  let whyOpen = $state({})
  // What was weighed, less what the sentence above already says.
  const moreFacts = (s) => (s.facts || []).filter((f) => !(s.why || '').includes(f.text));
  let busy = $state(false);
  // A change put back from this card: (jar now in mods, version back).
  let back = $state(null);
  // Only the newest look counts (the state can flip while one is out).
  let seq = 0;
  // "Turn off…" open: the mods it would turn off, to tick first.
  let picking = $state(false);

  async function load() {
    const n = ++seq;
    checking = true;
    try {
      const r = await api(`${base}/crash`);
      const m = r.crash ? (await api(`${base}/mods/list`)).mods || [] : [];
      if (n !== seq) return;
      if (crash?.when !== r.crash?.when) back = null;
      picking = false;
      crash = r.crash;
      report = r.report;
      lingered = r.lingered || null;
      changes = r.changes || [];
      needsNow = r.needs || {};
      mods = m;
    } catch {
      if (n === seq) crash = null;
    } finally {
      if (n === seq) checking = false;
    }
  }

  // A picked report: only the mods list is fetched (icons, on or off).
  async function loadGiven(g) {
    const n = ++seq;
    crash = g.crash;
    report = g.report;
    lingered = g.lingered || null;
    needsNow = g.needs || {};
    back = null;
    picking = false;
    try {
      const m = g.crash ? (await api(`${base}/mods/list`)).mods || [] : [];
      if (n === seq) mods = m;
    } catch {
      // names come from the report then, without icons
    }
  }

  $effect(() => {
    sid;
    ids.reset();
    if (given) loadGiven(given);
    else if (settled) load();
    else {
      seq++;
      crash = null;
      checking = false;
    }
  });

  // What each mod id the card names stands for here (its name and icon, or
  // the project a mod site lists), asked of the panel once per id.
  const ids = new ModIds();
  const wantIds = $derived.by(() => {
    const want = new Set();
    for (const s of crash?.suspects || []) {
      for (const [id] of s.needs || []) want.add(id);
      // A reason names its mod by id; a report whose jar is gone has no name for it.
      if (s.mod_id && !modOf(s.file_name) && !given?.names?.[s.file_name]) want.add(s.mod_id);
    }
    for (const sw of [...(crash?.switches || []), ...(crash?.switched_off || [])]) if (sw.mod_id && !fileOfMod(sw.mod_id)) want.add(sw.mod_id);
    return [...want];
  });
  $effect(() => {
    const list = wantIds;
    if (list.length) untrack(() => ids.ask(base, list));
  });
  // The name a card says for an id, once known.
  const idName = (id) => ids.nameOf(id, (f) => nameOf(f));
  // Each id a reason or step names that has a name, read as that name.
  const needNames = $derived.by(() => {
    const m = new Map();
    for (const s of crash?.suspects || []) for (const [id] of s.needs || []) if (idName(id)) m.set(id, idName(id));
    return m;
  });

  const needState = (id) => needsNow[id] || 'missing';
  // Once everything a mod needs is installed, "Add what it needs" is done:
  // the step says to start again, and the "Or …" step after it stays.
  const stepsOf = (s) =>
    s.needs?.length && s.needs.every(([id]) => needState(id) === 'installed')
      ? (s.steps || []).map((t) => (/^add what /i.test(t) ? 'It has what it needs now. Start the server to try again.' : t))
      : s.steps || [];

  // The card's Install for a mod the crash says is missing: found by its id
  // on Modrinth or CurseForge and added with what it needs (the desktop's
  // button). The server starts again by hand.
  async function installNeed(id) {
    adding = { ...adding, [id]: 'Adding…' };
    try {
      const { job } = await post(`${base}/mods/install-needed`, { mod_id: id });
      // The job says "Looking up arcane_framework": by its name once known.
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

  const bare = (f) => (f || '').toLowerCase().replace(/\.disabled$/, '');
  const modOf = (file) => mods.find((m) => bare(m.file) === bare(file));
  const nameOf = (file, fallback = '') => modOf(file)?.name || given?.names?.[file] || fallback || (file || '').replace(/\.disabled$/, '').replace(/\.jar$/, '');
  const isOn = (file) => modOf(file)?.enabled !== false;

  const suspects = $derived(crash?.suspects || []);
  // The mod that stopped the server, when the crash came after it.
  const st = $derived(crash?.stopped && suspects.some((s) => s.file_name === crash.stopped.file_name) ? crash.stopped : null);
  const rootSuspect = $derived(st ? suspects.find((s) => s.file_name === st.file_name) : null);
  // The change the error names; once put back from here the crash no
  // longer names it, so the card keeps it to say so.
  const changed = $derived(rootSuspect?.changed || (st && back ? back.ch : null));
  // A mod made for an older version of the mod it changes, after that mod
  // was updated: undoing the update is the second choice, after turning
  // the mod off (same as the desktop card).
  const undoUpdate = $derived(st ? null : suspects.find((s) => s.partner && s.changed)?.changed || null);
  // Certain and Likely, apart from errors that only followed from another mod's failure (knock-on: never turned off).
  // Plain words for how sure the engine is, same as the desktop app (Sure / Probably / Maybe).
  const wordOf = (c) => ({ Certain: 'Sure', Likely: 'Probably', Possible: 'Maybe' })[c] || c;
  const dotsOf = (c) => ({ Certain: 3, Likely: 2, Possible: 1 })[c] || 1;
  const likely = $derived(suspects.filter((s) => s.certainty !== 'Possible' && !s.knock_on));
  // Turned off, or removed: Certain and Likely mods still on and here, apart from client-only ones (they go) and a timing problem inside a mod (start again first, same as hopper-core's `to_turn_off`).
  const toTurnOff = $derived(likely.filter((s) => !s.client_only && !s.timing && modOf(s.file_name) && isOn(s.file_name)));
  const offAlready = $derived(likely.filter((s) => !s.client_only && !s.timing && modOf(s.file_name) && !isOn(s.file_name)));
  // The report's own error, after the mod that stopped loading.
  // Mods the loader named only because they read the stopped mod's unbound
  // value (same test as hopper-core's only_read).
  const onlyRead = (s) => s.certainty === 'Possible' && (s.why || '').startsWith('It was reading');
  const readers = $derived(suspects.filter(onlyRead));
  const knock = $derived(suspects.filter((s) => (s.knock_on || s.certainty === 'Possible') && !onlyRead(s) && s.file_name !== crash?.stopped?.file_name));
  const knockOn = $derived(knock.some((s) => s.knock_on));
  // The rest of the mods the crash names, beside the one that stopped it.
  const others = $derived(st ? suspects.filter((s) => s.file_name !== st.file_name && !onlyRead(s)) : []);
  const knockError = $derived((crash?.headline || '').split(' · ').slice(1).join(' · ') || crash?.headline || '');
  // A cause that isn't one mod, said by the crash itself, comes first.
  const note = $derived(
    crash?.advice ||
    {
      Memory: 'Java ran out of memory. Give the server more in its Java settings.',
      Native: 'Java itself crashed. Try another Java in the server\'s Java settings.',
      Unknown: "Hopper couldn't tell which mod. The crash report has the details.",
    }[crash?.kind] || null,
  );
  const versions = (ch) => (ch.from && ch.to ? ` (${ch.from} → ${ch.to})` : '');
  // Mod ids in a reason read as names.
  // The ids of mods it says are missing too (their names come from the panel).
  const named = (why) => readIds(suspects.reduce((w, s) => (s.mod_id && (modOf(s.file_name) || given?.names?.[s.file_name]) ? w.replaceAll(` ${s.mod_id} `, ` ${nameOf(s.file_name)} `).replaceAll(` ${s.mod_id},`, ` ${nameOf(s.file_name)},`).replaceAll(` ${s.mod_id}.`, ` ${nameOf(s.file_name)}.`) : w), why || ''), needNames);

  // Only the mods ticked in the list "Turn off…" opened.
  async function turnOff(files) {
    busy = true;
    const ms = files.map(modOf).filter(Boolean);
    if (ms.length && (await setOn(base, ms, false, alive))) {
      picking = false;
      await load();
    }
    busy = false;
  }

  async function remove(s) {
    busy = true;
    if (await removeMods(base, [modOf(s.file_name)], alive)) await load();
    busy = false;
  }

  // Settings in the crash's mods' configs that work around it, keeping the
  // mod (hopper-core crashconfig.rs). A mixin option, a mod's support for
  // another mod or a limit comes first and changes on one click, then shows
  // the change and can be undone; turning off an item deletes the ones in
  // worlds, so that one asks first.
  const switches = $derived(crash?.switches || []);
  const switchedOff = $derived(crash?.switched_off || []);
  const isItem = (sw) => !sw.kind || sw.kind === 'item';
  // A changed one keeps its place, so the card doesn't jump after the click.
  const first = $derived([...switches, ...switchedOff].some((sw) => !isItem(sw)));
  const sq = (t) => (t || '').toLowerCase().replace(/[^a-z0-9]/g, '');
  const fileOfMod = (id) => suspects.find((s) => s.mod_id === id)?.file_name || mods.find((m) => sq(m.file).startsWith(sq(id)))?.file;
  const fileName = (sw) => sw.file.split('/').pop();
  const fromText = (sw) => sw.from || 'true';
  const toText = (sw) => sw.to || 'false';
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

  async function putBack(ch) {
    busy = true;
    try {
      const r = await post(`${base}/crash/put-back`, { file: ch.file_name });
      say(`${ch.from || 'The older version'} is back. ${ch.to || 'The newer one'} is in Mods › History.`);
      const keep = { file: r.back, from: ch.from, name: ch.name, ch };
      await load();
      back = keep;
    } catch (e) {
      say(e.message, true);
    } finally {
      busy = false;
    }
  }
</script>

{#snippet mod(file, fallback = '')}
  {@const m = modOf(file)}
  {#if m}
    <button class="mod" title="Open {m.name}" onclick={() => onPeek(m)}>{#if m.icon}<img src={m.icon} alt="" width="18" height="18" loading="lazy" />{:else}<span class="ph"></span>{/if}<b>{m.name}</b></button>
  {:else}
    <span class="mod" title={file}><span class="ph"></span><b>{nameOf(file, fallback)}</b></span>
  {/if}
{/snippet}

<!-- A mod the crash names by id ("needs arcane_framework"): the jar the server
     has (the same name and icon), the project a mod site lists (its page opens
     beside the card), the game or loader by its name; the id itself, quieter,
     only while the panel is still looking or when nothing is found. -->
{#snippet idMod(id)}
  {@const r = ids.refs[id]}
  {#if r?.kind === 'installed'}
    {@render mod(r.file)}
  {:else if r?.kind === 'project'}
    <button class="mod" title="Open {r.name}" onclick={() => onProject?.(r)}>{#if r.icon}<img src={r.icon} alt="" width="18" height="18" loading="lazy" />{:else}<span class="ph"></span>{/if}<b>{r.name}</b></button>
  {:else if r?.kind === 'loader' || LOADERS[id]}
    <span class="mod"><b>{LOADERS[id] || id}</b></span>
  {:else}
    <code class="rawid" title={r ? 'Hopper found no mod with this id' : 'Looking this mod up…'}>{id}</code>
  {/if}
{/snippet}

{#snippet tag(c)}
  <span class="chip tag {c.toLowerCase()}"><span class="dots" aria-hidden="true">{#each [0, 1, 2] as d (d)}<i class:on={d < dotsOf(c)}></i>{/each}</span>{wordOf(c)}</span>
{/snippet}

<!-- How sure, or "Waiting on another mod" for an error that only followed from another mod's failure. -->
{#snippet sTag(s)}
  {#if s.knock_on}<span class="chip tag knockon" title="This error only followed from another mod's failure, so it is probably not the cause.">Waiting on another mod</span>{:else}{@render tag(s.certainty)}{/if}
{/snippet}

<!-- The other mod a suspect's error is about, and what to do, in order. -->
{#snippet help(s)}
  {#if s.partner}
    <div class="line tiny partner"><span class="muted">Doesn't match</span>{@render mod(s.partner.file_name, s.partner.name)}{#if s.partner.version}<span class="muted">{s.partner.version} (installed)</span>{/if}</div>
  {/if}
  {#if stepsOf(s).length}
    <div class="todo">
      <span class="tiny muted b">What to do</span>
      <ol>{#each stepsOf(s) as t, k (k)}<li class="tiny"><span class="muted">{k + 1}.</span><span>{named(t)}</span></li>{/each}</ol>
    </div>
  {/if}
{/snippet}

{#snippet susRow(s)}
  <div class="sus" class:dim={s.knock_on}>
    <div class="who">{@render mod(s.file_name)}</div>
    <div class="grade">{@render sTag(s)}</div>
    <div class="why">
      <div class="tiny muted">{named(s.why)}</div>
      {#each s.needs || [] as [id, ver] (id)}
        {@const ns = needState(id)}
        <div class="tiny need">
          <span>Needs</span>{@render idMod(id)}{#if ver}<span class="ver">{ver}</span>{/if}
          {#if ns === 'installed'}
            <span class="done"><Check size={12} />Installed</span>
          {:else if ns === 'loader'}
            <span class="muted">Change it in the loader versions (the loader in the page header)</span>
          {:else}
            <button class="btn sm pri" disabled={!!adding[id]} title="From Modrinth or CurseForge, with what it needs" onclick={() => installNeed(id)}>{#if adding[id]}<span class="spinner"></span>{adding[id]}{:else}<Download size={12} />Install{/if}</button>
          {/if}
        </div>
      {/each}
      {@render help(s)}
      {#if (s.facts || []).length > 1 && moreFacts(s).length}
        <button class="btn ghost sm whybtn" aria-expanded={!!whyOpen[s.file_name]} onclick={() => (whyOpen[s.file_name] = !whyOpen[s.file_name])}>
          {#if whyOpen[s.file_name]}<ChevronDown size={12} />Hide why{:else}<ChevronRight size={12} />Why?{/if}
        </button>
        {#if whyOpen[s.file_name]}
          <ul class="facts">
            {#each moreFacts(s) as f, k (k)}
              <li><span class="mark" class:up={f.weight > 0} class:down={f.weight < 0}>{f.weight > 0 ? '+' : f.weight < 0 ? '−' : '·'}</span><span class="tiny muted">{named(f.text)}</span></li>
            {/each}
          </ul>
        {/if}
      {/if}
    </div>
    {#if canFix && s.client_only && modOf(s.file_name)}
      <button class="btn sm" disabled={busy || alive} title={alive ? 'Stop the server first' : `Moves ${s.file_name} to .hopper-backups`} onclick={() => remove(s)}><Trash2 size={13} />Remove from server</button>
    {/if}
  </div>
{/snippet}

{#snippet moreBtn(total)}
  {#if total > FOLD}
    <button class="btn ghost sm morebtn" aria-expanded={more} onclick={() => (more = !more)}>{#if more}<ChevronDown size={13} />Show fewer{:else}<ChevronRight size={13} />Show {total - FOLD} more{/if}</button>
  {/if}
{/snippet}

{#snippet picker()}
  {#if picking && toTurnOff.length}
    <CrashTurnOff suspects={toTurnOff} {mod} tag={sTag} {named} {nameOf} {busy} onConfirm={turnOff} onCancel={() => (picking = false)} />
  {/if}
{/snippet}

{#snippet actions()}
  {#if toTurnOff.length}
    {#if !picking}<button class="btn sm" disabled={busy} title="Shows which mods first, and why. Turn them back on in Mods." onclick={() => (picking = true)}><PowerOff size={13} />{toTurnOff.length === 1 ? `Turn off ${nameOf(toTurnOff[0].file_name)}…` : `Turn off ${toTurnOff.length} mods…`}</button>{/if}
  {:else if offAlready.length}
    <span class="done"><Check size={13} />{offAlready.length === 1 ? `${nameOf(offAlready[0].file_name)} is off` : `${offAlready.length} mods are off`}</span>
    <span class="tiny muted">Start the server to try again.</span>
  {/if}
{/snippet}

{#snippet switchRows()}
  {#each switches as sw, i (sw.file + sw.key)}
    <div class="sw">
      {#if isItem(sw)}
        <div class="line">
          <span>{(i === 0 && !first && (toTurnOff.length || changed)) || (first && i > 0) ? 'Or keep' : 'Keep'}</span>{#if fileOfMod(sw.mod_id)}{@render mod(fileOfMod(sw.mod_id))}{:else}{@render idMod(sw.mod_id)}{/if}<span>and turn off only the item that broke:</span><code>{sw.key} = true</code><span class="tiny muted">in {sw.file}, line {sw.line}</span>
        </div>
        <div class="row acts">
          <button class="btn sm" disabled={busy || alive} title={alive ? 'Stop the server first: it may write its config back when it stops.' : 'Sets it to false after you confirm. The old config goes to Backups.'} onclick={() => switchOff(sw)}><PowerOff size={13} />Turn off {sw.label}…</button>
          <button class="btn sm ghost" title="Opens the file in the editor" onclick={() => openFile(sw.file)}><FileText size={13} />Open config</button>
        </div>
        <div class="tiny warnline"><b>Existing {sw.label} will be deleted.</b> Every {sw.label} already in the worlds goes away the next time they load.</div>
      {:else}
        <div class="line strong">
          <span>{sw.kind === 'limit' ? `Raise ${sw.label} in` : `Turn off ${sw.label} in`}</span>{#if fileOfMod(sw.mod_id)}{@render mod(fileOfMod(sw.mod_id))}{:else}{@render idMod(sw.mod_id)}{/if}{#if sw.kind === 'limit'}<span>to {toText(sw)}</span>{/if}<span class="tiny muted">({sw.file} · {sw.key})</span>
        </div>
        {#if sw.why}<div class="tiny muted">{sw.why}</div>{/if}
        <div class="row acts">
          <button class="btn sm" class:pri={i === 0} disabled={busy || alive} title={alive ? 'Stop the server first: it may write its config back when it stops.' : 'Changes this one setting. The old file goes to Backups, and Undo puts it back.'} onclick={() => switchOff(sw)}><PowerOff size={13} />{action(sw)}</button>
          <button class="btn sm ghost" title="Opens the file in the editor" onclick={() => openFile(sw.file)}><FileText size={13} />Open config</button>
        </div>
      {/if}
    </div>
  {/each}
  {#each switchedOff as sw, i (sw.file + sw.key)}
    <div class="sw">
      <div class="line"><span class="done"><Check size={13} />{doneText(sw)}</span><span class="tiny muted">{changes[i]?.length ? 'Start the server to try again. The old file is in Mods › History.' : `${sw.key} = ${toText(sw)} in ${fileName(sw)}. Start the server to try again.`}</span></div>
      {#if changes[i]?.length}
        <div class="diff">
          <div class="tiny muted">{sw.file}</div>
          {#each changes[i] as [isNew, text], k (k)}<div class="dl" class:add={isNew} class:del={!isNew}>{isNew ? '+' : '-'} {text.trim()}</div>{/each}
        </div>
      {/if}
      <div class="row acts">
        {#if sw.shared}<button class="btn sm" disabled={busy} title="Players' Hopper shows the change and applies it on one click" onclick={() => (pushing = sw)}>Send to players…</button>{/if}
        <button class="btn sm ghost" disabled={busy || alive} title={alive ? 'Stop the server first' : `Sets ${sw.key} = ${fromText(sw)} again. The config as it is now goes to Backups.`} onclick={() => switchOn(sw)}><Undo2 size={13} />{isItem(sw) ? 'Turn it back on' : 'Undo'}</button>
      </div>
    </div>
  {/each}
{/snippet}

<svelte:window onclick={() => (shareOpen = false)} />
{#if pushing}<PushPlayers {server} items={pushItems(pushing)} onClose={() => (pushing = null)} />{/if}

{#if crash && (settled || given)}
  <div class="crash" class:plain={!!given}>
    <div class="row head">
      <span class="what-chip"><AlertTriangle size={13} />{crash.stuck ? 'The server got stuck starting' : 'The server crashed'}</span><span class="muted when" title={fullDate(crash.when)}>{exactLabel(crash.when)}</span>{#if times}<span class="chip crashed" title={fullDate(times.first)}>{times.n} times since {exactLabel(times.first).replace('Today · ', '')}</span>{/if}
      <span class="grow"></span>
      {#if report || crash.source}
        <!-- Share and "Report a wrong cause" under one menu, out of the fixes' way (desktop's crash_list::share_menu). -->
        <div class="sharew">
          <button class="btn sm" aria-haspopup="menu" aria-expanded={shareOpen} title="Share this report on mclo.gs, or report a crash Hopper read wrong" onclick={(e) => { e.stopPropagation(); shareOpen = !shareOpen; }}><Share2 size={13} />Share<ChevronDown size={12} /></button>
          {#if shareOpen}
            <div class="popover menu smenu" role="menu" tabindex="-1" onclick={() => (shareOpen = false)} onkeydown={(e) => e.key === 'Escape' && (shareOpen = false)}>
              {#if canShareLog(server)}<button class="menu-item" role="menuitem" onclick={() => onShare(report || crash.source)}><Share2 size={13} />Share on mclo.gs</button>{/if}
              <a class="menu-item" role="menuitem" href={issueUrl(`Crash: ${crash.headline || 'the server crashed'}`)} target="_blank" rel="noopener"><Bug size={13} />Report a wrong cause to Hopper</a>
            </div>
          {/if}
        </div>
      {/if}
      {#if report}<button class="btn sm" title="Opens the crash report file" onclick={() => openFile(report)}><FileText size={13} />Open report</button>{/if}
      {#if !given}<button class="btn sm ghost icon" title="Look again" disabled={checking} onclick={load}><RefreshCw size={13} /></button>{/if}
    </div>

    {#if st}
      <div class="line">{@render mod(st.file_name)}<span>stopped the server from starting</span>{@render tag('Certain')}</div>
      {#if canFix && (changed || toTurnOff.length || offAlready.length || switches.length || switchedOff.length)}
        <div class="fix">
          {#if changed}
            {@const isBack = back && back.name === changed.name}
            <div class="line strong">{@render mod(isBack ? back.file : changed.file_name)}<span>was updated {relative(changed.when)}{versions(changed)}</span></div>
            <div class="row acts">
              {#if isBack}
                <span class="done"><Check size={13} />{back.from || 'The older version'} is back</span>
                <span class="tiny muted">Start the server to try again. Mods › History has the newer one.</span>
              {:else}
                <button class="btn sm pri" disabled={busy || alive} title={alive ? 'Stop the server first' : 'Swaps in the copy Hopper kept. The newer one goes to Mods › History, so you can undo this there.'} onclick={() => putBack(changed)}><Undo2 size={13} />{changed.from ? `Roll back to ${changed.from}` : 'Roll back to the older version'}</button>
                {@render actions()}
                <span class="tiny muted">{changed.to ? `${changed.to} goes to Backups.` : 'The newer one goes to Backups.'}</span>
              {/if}
            </div>
            {@render picker()}
          {:else if first}
            {@render switchRows()}
            {#if toTurnOff.length || offAlready.length}<div class="row acts or"><span class="tiny muted">Or</span>{@render actions()}</div>{@render picker()}{/if}
          {:else if toTurnOff.length || offAlready.length}
            <div class="row acts">{@render actions()}</div>
            {@render picker()}
          {/if}
          {#if changed || !first}{@render switchRows()}{/if}
        </div>
      {/if}
      <b class="what">What happened</b>
      <ol class="steps">
        {#if changed}
          <li><span class="n">1</span><div class="line">{@render mod(back && back.name === changed.name ? back.file : changed.file_name)}<span>{changed.from && changed.to ? `was updated from ${changed.from} to ${changed.to}, ${relative(changed.when)}.` : `was updated ${relative(changed.when)}.`}</span></div></li>
        {/if}
        <li>
          <span class="n cause">{changed ? 2 : 1}</span>
          <div>
            <div class="line">{@render mod(st.file_name)}{@render tag('Certain')}<span>{st.error ? 'stopped loading with this error:' : 'failed while the server was loading.'}</span></div>
            {#if st.error}<div class="tiny muted quote">"{st.error}"</div>{/if}
            {#each readers as s (s.file_name)}<div class="line muted">{@render mod(s.file_name)}<span>was reading it when it failed.</span>{@render tag('Possible')}</div>{/each}
            {#if rootSuspect}{@render help(rootSuspect)}{/if}
          </div>
        </li>
        {#if st.skipped?.length}
          <li><span class="n">{changed ? 3 : 2}</span><div class="line"><span>Loading went on broken. {st.skipped.length === 1 ? '1 mod that needs it was' : `${st.skipped.length} mods that need it were`} skipped:</span>{#each st.skipped as f (f)}{@render mod(f)}{/each}</div></li>
        {/if}
        {#if knock.length}
          <li class="knock">
            <span class="n">{1 + (changed ? 1 : 0) + 1 + (st.skipped?.length ? 1 : 0)}</span>
            <div>
              <div class="line"><span>Then the server crashed in</span>{#each knock as s (s.file_name)}{@render mod(s.file_name)}{/each}<span>{knockOn ? `(waiting on another mod, probably not the cause). That's the report's own error, which only followed from step ${changed ? 2 : 1}:` : "(Maybe). That's the report's own error, which only followed from another mod:"}</span></div>
              {#if knockError}<div class="tiny muted">{knockError}</div>{/if}
            </div>
          </li>
        {/if}
      </ol>
      {#if others.length}
        <b class="what">Other mods in this crash</b>
        <div class="rows">{#each fold(others) as s (s.file_name)}{@render susRow(s)}{/each}</div>
        {@render moreBtn(others.length)}
      {/if}
    {:else}
      {#if crash.headline}<div class="headline">{crash.headline}</div>{/if}
      {#if likely.length}
        <div class="line"><span class="muted">{likely.length === 1 ? 'Most likely cause:' : 'Most likely causes:'}</span><b>{likely.map((s) => nameOf(s.file_name)).join(', ')}</b></div>
      {/if}
      {#if suspects.length}
        <div class="tiny muted">Mods in this crash, most likely first:</div>
        <div class="rows">
          {#each fold(suspects) as s (s.file_name)}{@render susRow(s)}
          {/each}
        </div>
        {@render moreBtn(suspects.length)}
      {/if}
      {#if note}<div class="note">{note}</div>{/if}
      {#if canFix && first}
        <div class="switches fixfirst"><b class="tiny muted">What to do</b>{@render switchRows()}</div>
        {#if toTurnOff.length || offAlready.length}<div class="row acts or"><span class="tiny muted">Or</span>{@render actions()}</div>{@render picker()}{/if}
      {:else}
        {#if canFix && (toTurnOff.length || offAlready.length || (undoUpdate && !offAlready.length))}
          <div class="row acts">
            {@render actions()}
            {#if undoUpdate && !offAlready.length}<button class="btn sm" disabled={busy || alive} title={alive ? 'Stop the server first' : `Puts back ${undoUpdate.name} ${undoUpdate.from} from History. It may help.`} onclick={() => putBack(undoUpdate)}><Undo2 size={13} />Undo the {undoUpdate.name} update</button>{/if}
          </div>
          {@render picker()}
        {/if}
        {#if canFix && (switches.length || switchedOff.length)}<div class="switches">{@render switchRows()}</div>{/if}
      {/if}
    {/if}

    {#if lingered}<div class="tiny muted">{lingered}</div>{/if}
    {#if given?.follow_note}<div class="tiny muted follow"><Info size={12} />{given.follow_note}</div>{/if}
  </div>
{/if}

<style>
  .crash { container-type: inline-size; display: flex; flex-direction: column; gap: 8px; padding: 14px 16px; margin-bottom: 10px; border: 1px solid #ef444499; border-radius: var(--radius-lg); background: #ef44440f; }
  /* In Logs & crashes the card is a plain panel: the words, not a red frame, say what happened. */
  .crash.plain { border-color: var(--line); background: var(--base); padding: 16px 18px; margin-bottom: 0; gap: 10px; }
  .head { gap: 8px; flex-wrap: wrap; }
  .what-chip { display: inline-flex; align-items: center; gap: 6px; height: 24px; padding: 0 9px; border-radius: var(--radius-sm); background: var(--red-dim); color: var(--ink-red); font-size: 13px; font-weight: 600; white-space: nowrap; }
  .sharew { position: relative; }
  .smenu { position: absolute; right: 0; top: calc(100% + 4px); z-index: 40; min-width: 250px; }
  .follow { display: flex; gap: 6px; align-items: flex-start; }
  .follow :global(svg) { flex: none; margin-top: 2px; }
  .when { font-size: 12.5px; }
  .grow { flex: 1; min-width: 0; }
  /* Words and mod names flow as one sentence that wraps anywhere. */
  .line { font-size: 13px; line-height: 22px; }
  .line > :global(*) { margin-right: 5px; vertical-align: middle; }
  .strong { font-weight: 600; }
  .headline { font-size: 13px; font-weight: 500; display: -webkit-box; -webkit-line-clamp: 2; line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; }
  .fix { display: flex; flex-direction: column; gap: 8px; padding: 12px; border-radius: var(--radius); border: 1px solid #f9731659; background: #f9731612; }
  .acts { gap: 6px; flex-wrap: wrap; align-items: center; }
  .what { font-size: 13px; font-weight: 600; padding-top: 4px; }
  .steps { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 6px; }
  .steps li { display: flex; gap: 8px; align-items: flex-start; font-size: 13px; }
  .steps li > div { flex: 1; min-width: 0; }
  .n { flex: none; width: 20px; height: 20px; border-radius: 50%; display: inline-flex; align-items: center; justify-content: center; font-size: 11.5px; background: #a1a1aa33; color: var(--subtle); }
  .n.cause { background: var(--red); color: #fff; }
  .knock { color: var(--subtle); }
  .quote { white-space: normal; }
  .rows { display: flex; flex-direction: column; }
  .sus { display: flex; gap: 12px; align-items: flex-start; padding: 4px 0; }
  .who { flex: none; width: 14rem; min-width: 0; }
  .grade { flex: none; width: 5rem; }
  .why { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px; overflow-wrap: anywhere; }
  .why .tiny, .quote, .steps .tiny { white-space: normal; overflow-wrap: anywhere; }
  .need { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; color: var(--ink-gold); }
  .need .ver { font-family: var(--mono, monospace); }
  .need .muted { color: var(--muted); }
  /* An id nothing was found for (or not yet): quiet, in the code style. */
  .rawid { color: var(--muted); font-size: 12px; overflow-wrap: anywhere; }
  .morebtn { align-self: flex-start; gap: 4px; padding: 0 6px; }
  .whybtn { align-self: flex-start; gap: 4px; padding: 0 4px; margin-left: -4px; }
  .facts { list-style: none; margin: 2px 0 0; padding: 6px 8px; display: flex; flex-direction: column; gap: 2px; border-radius: var(--radius); background: var(--raise); }
  .facts li { display: flex; gap: 8px; align-items: flex-start; }
  .mark { flex: none; width: 10px; font-size: 12px; color: var(--subtle); }
  .mark.up { color: var(--t-green); }
  .mark.down { color: var(--red-text); }
  .note { font-size: 13px; }
  .switches, .sw { display: flex; flex-direction: column; gap: 6px; }
  .fixfirst { padding: 10px 12px; border-radius: var(--radius); border: 1px solid #f9731659; background: #f9731612; }
  .or { align-items: center; }
  .warnline { color: var(--t-gold); white-space: normal; }
  .diff { display: flex; flex-direction: column; gap: 2px; padding: 6px 8px; border-radius: var(--radius); border: 1px solid var(--line, #27272a); background: var(--bg, #0a0a0b); font-family: var(--mono, Consolas, monospace); font-size: 12px; }
  .dl { padding: 1px 4px; border-radius: var(--radius-sm); white-space: pre-wrap; overflow-wrap: anywhere; }
  .dl.add { color: var(--ink-green); background: #22c55e14; }
  .dl.del { color: var(--ink-red); background: #ef444414; }
  code { font-family: var(--mono, Consolas, monospace); font-size: 12px; color: var(--t-gold); }
  .mod { display: inline-flex; align-items: center; gap: 7px; flex: none; color: var(--text); padding: 0; max-width: 100%; }
  button.mod:hover b { color: var(--t-acc); }
  .mod img, .ph { width: 18px; height: 18px; border-radius: var(--radius-sm); background: var(--raise); flex: none; display: inline-block; }
  .mod b { font-weight: 600; font-size: 13px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .tag { font-size: 14px; font-weight: 600; padding: 2px 10px; display: inline-flex; align-items: center; gap: 6px; }
  .tag .dots { display: inline-flex; gap: 2px; }
  .tag .dots i { width: 6px; height: 6px; border-radius: 50%; background: currentColor; opacity: 0.3; }
  .tag .dots i.on { opacity: 1; }
  .tag.certain { color: var(--ink-green); background: var(--green-dim); }
  .tag.likely { color: var(--ink-gold); background: var(--gold-dim); }
  .tag.possible { color: var(--subtle); }
  .tag.knockon { color: var(--muted); }
  .dim { opacity: .7; }
  .partner { line-height: 20px; }
  .partner .mod b { font-size: 12px; }
  .todo { display: flex; flex-direction: column; gap: 1px; margin-top: 3px; }
  .todo .b { font-weight: 600; }
  .todo ol { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 1px; }
  .todo li { display: flex; gap: 6px; white-space: normal; overflow-wrap: anywhere; }
  .todo li > :first-child { flex: none; width: 1rem; }
  .done { display: inline-flex; align-items: center; gap: 5px; font-size: 12px; color: var(--t-green); border: 1px solid #22c55e55; border-radius: var(--radius); padding: 2px 8px; }
  /* A narrow card (beside the console): the reason goes under the name. */
  @container (max-width: 620px) {
    .sus { flex-wrap: wrap; row-gap: 2px; }
    .who { width: auto; max-width: calc(100% - 6rem); }
    .grade { width: auto; }
    .why { flex-basis: 100%; padding-left: 25px; }
  }
</style>
