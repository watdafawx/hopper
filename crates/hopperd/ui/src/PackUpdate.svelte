<script>
  // A server's modpack update, laid out as Hopper desktop's update window:
  // "What's new" (the changelog of every version the update brings, with
  // the pack author's advice on updating picked out) shows at once while
  // the update is prepared; "Changes" holds Your choice, What changes and
  // What stays. By default it's a quick update like the CurseForge app (the
  // server pack's files replace the server's); "Compare with my changes"
  // finds the files edited on the server so they can be kept. Replaced and
  // removed files go to .hopper-backups.
  import { X, ChevronDown, ChevronRight as Caret, TriangleAlert, Package, ServerCog, Server, FileText, Archive, Check,
    ShieldCheck, Settings2, GitCompare, Download, Folder, FolderOpen, Plus } from '@lucide/svelte';
  import { onMount, onDestroy, untrack } from 'svelte';
  import { api, post } from './lib/api.js';
  import { followJob } from './lib/jobs.js';
  import { packJobs } from './lib/packs.svelte.js';
  import { say } from './lib/toast.svelte.js';
  import { ago } from './lib/browse.js';
  import { plural } from './lib/worlds.js';
  import { paintDown, paintOver } from './lib/dragpick.svelte.js';
  import BrowseRich from './BrowseRich.svelte';
  import VersionCard from './lib/VersionCard.svelte';
  import FoldRow from './lib/FoldRow.svelte';
  import { modeOf, builds, cutLines, previewBlocks } from './lib/changelogTrim.js';
  import BrowsePack from './BrowsePack.svelte';
  import { dialog } from './lib/dialog.svelte.js';
  import { rightClear } from './lib/rightclear.js';

  // `file`: the pack version to update to (the newest by default);
  // `onOtherVersion`: opens the pack's Versions and changelogs to pick another.
  let { server, check, file = null, compareFirst = true, onClose, onDone = () => {}, openFiles = null, onOtherVersion = null } = $props();

  const base = $derived(`/servers/${encodeURIComponent(server.id)}`);
  const pack = $derived(check.pack);
  const versions = $derived(check.versions?.length ? check.versions : [...(check.newer || []), check.pack.current]);
  const fileId = untrack(() => file ?? check.newer?.[0]?.id ?? check.pack.current.id);
  const target = $derived(versions.find((v) => v.id === fileId));
  const alive = $derived(['running', 'starting', 'stopping'].includes(server.state));
  const why = $derived(
    !pack.updatable
      ? "Modrinth packs don't publish server packs, so Hopper can't update this server in place. Make a new server from the new version (Overview › New server) and move the world over."
      : target && !target.server_files
        ? `The author of ${pack.name} didn't publish a server pack for ${target.name}, so Hopper can't update the server from it. Pick another version.`
        : '',
  );

  /** 0: What's new, 1: Changes. */
  let tab = $state(0);

  // ---- What's new ----
  let log = $state(null);
  // Long changelogs fold (the newest previews), as in Hopper desktop: which are opened.
  let foldOpen = $state({});
  async function loadLog() {
    try {
      log = await api(`${base}/pack/changelog?file=${encodeURIComponent(fileId)}`);
    } catch (e) {
      log = { error: e.message };
    }
  }

  // ---- preparing the update ----
  let compare = $state(false);
  // A clean update (every pack mod and file becomes the pack's), or keep
  // the server's changes: the server's own choice, else the default.
  let clean = $state(true);
  let plan = $state(null);
  let planErr = $state('');
  let status = $state(null);
  let jobId = null;
  let take = $state(new Set());
  // The plan's own picks, to tell "Suggested" from picks made by hand.
  let defaultTake = $state(new Set());
  let keep = $state(new Set());
  // Mods on the server's own versions go to the pack's too.
  let resetVersions = $state(false);
  let openVersions = $state(false);
  let section = $state(null);
  let filter = $state(0);
  let query = $state('');
  let folders = $state(new Set());
  let openFolders = $state(new Set());
  let openPackOnly = $state(false);
  let diffs = $state({});
  let applying = $state(null);
  let result = $state(null);
  let peek = $state(null);

  /** Stops the comparison running, if any (a pending start is a Symbol). */
  function cancelJob() {
    if (jobId != null && typeof jobId !== 'symbol') post(`/jobs/${jobId}/cancel`).catch(() => {});
  }

  async function prepare() {
    if (why) return;
    cancelJob();
    plan = null;
    planErr = '';
    section = null;
    diffs = {};
    openFolders = new Set();
    openPackOnly = false;
    status = { detail: 'Finding the server pack', progress: null };
    const mine = Symbol();
    jobId = mine;
    let job = null;
    try {
      job = (await post(`${base}/pack/plan`, { file: fileId, compare })).job;
      if (jobId !== mine) return post(`/jobs/${job}/cancel`).catch(() => {});
      jobId = job;
      const r = await followJob(job, (st) => jobId === job && (status = st));
      if (jobId !== job) return;
      plan = r;
      defaults(r);
      // A version picked in Versions and changelogs goes straight to
      // updating when it's a clean update.
      if (!compareFirst && clean && !why && !alive && jobId === job) update();
    } catch (e) {
      // Another comparison took over (or the window closed): not this one's error.
      if (jobId !== mine && jobId !== job) return;
      planErr = e.message;
    }
    jobId = null;
    status = null;
  }

  function setCompare(on) {
    compare = on;
    prepare();
  }

  async function setClean(on) {
    if (clean === on) return;
    clean = on;
    api('/settings/pack-switch', { method: 'PUT', body: { server: server.id, clean: on } }).catch((e) => say(e.message, true));
    section = null;
    // A clean update starts from the quick comparison: the server's edits all give way.
    if (on && plan?.compared) setCompare(false);
    else if (plan) defaults(plan);
  }

  onMount(async () => {
    loadLog();
    clean = await api(`/settings/pack-switch?server=${encodeURIComponent(server.id)}`).then((s) => s.clean, () => true);
    prepare();
  });

  function close() {
    if (applying) return;
    cancelJob();
    jobId = null;
    onClose();
  }
  onDestroy(() => {
    cancelJob();
  });

  // Escape closes the mod page beside it first, then the window (not while
  // it updates, nor under a confirm dialog or the screenshot viewer).
  function onKey(e) {
    if (e.key !== 'Escape' || e.defaultPrevented || dialog.open) return;
    e.preventDefault();
    if (peek) peek = null;
    else close();
  }

  // ---- the plan ----
  const heldVersions = $derived(plan?.kept_versions || []);
  const mods = $derived([...(plan?.mods || []), ...(resetVersions ? heldVersions : [])]);
  /** "6.2.4" from "GeOre-1.21.1-6.2.4.jar" (the part after the shared name). */
  function versionOf(from, to) {
    const a = from.replace(/\.disabled$/i, '').replace(/\.jar$/i, '');
    const b = to.replace(/\.jar$/i, '');
    let i = 0;
    while (i < a.length && i < b.length && a[i] === b[i]) i++;
    while (i > 0 && !/[-_ ]/.test(a[i - 1])) i--;
    return [a.slice(i), b.slice(i)];
  }
  const versionsNote = $derived.by(() => {
    const some = heldVersions.slice(0, 2).map((m) => { const [y, p] = versionOf(m.from, m.to); return `${m.name} ${y} (pack ${p})`; }).join(', ');
    const more = heldVersions.length > 2 ? '…' : '';
    return resetVersions
      ? `They change to the pack's versions: ${some}${more}. The old jars go to .hopper-backups.`
      : `They stay as they are: ${some}${more}.`;
  });
  const files = $derived(plan?.files || []);
  const conflicts = $derived(files.filter((f) => f.action === 'Conflict').map((f) => f.rel));
  const quick = $derived(plan && !plan.base_known);
  const canCompare = $derived(plan && quick && !plan.compared && !!plan.base);
  const written = $derived(files.filter((f) => ['Add', 'Update', 'Merge'].includes(f.action) || (f.action === 'Conflict' && take.has(f.rel))));
  const changesLabel = $derived(
    plan ? `Changes · ${plural(mods.length, 'mod')} · ${plural(written.length, 'file')}`
      : planErr ? "Changes · couldn't prepare"
        : why ? 'Changes'
          : `Changes · preparing${status?.progress != null ? ` ${Math.round(status.progress * 100)}%` : '…'}`,
  );

  function defaults(p) {
    take = new Set(p.take || []);
    defaultTake = new Set(p.take || []);
    keep = new Set();
    resetVersions = false;
    openVersions = false;
    if (clean) {
      take = new Set(p.clean_take || []);
      resetVersions = true;
    }
  }

  // ---- Keep my changes: settings, pack content in folders (as desktop) ----
  const settingsRels = $derived(plan?.sections?.settings || []);
  const groups = $derived(plan?.sections?.content || []);
  const contentRels = $derived(groups.flatMap((g) => g.rels));
  const keepLocal = $derived(new Set(plan?.keep_local || []));
  const packOnly = $derived(plan?.pack_only || []);
  const packOnlyN = $derived(packOnly.reduce((n, g) => n + g.rels.length, 0));
  const nameOf = (rel) => plan?.names?.[rel] || rel;
  const fileOf = (rel) => rel.slice(rel.lastIndexOf('/') + 1);
  const folderLabel = (rel) => groups.find((g) => g.rels.includes(rel))?.label || '';

  /** What a pick for a section or folder gives `rel`: true takes the pack's. */
  function pickFor(rel, p) {
    if (p === 'mine') return false;
    // Without a base, the server's own settings (server.properties…) stay.
    if (p === 'pack') return !(quick && keepLocal.has(rel));
    return defaultTake.has(rel);
  }
  /** The first of `picks` every file of `rels` has now; -1 while they're mixed. */
  const picked = (rels, picks) => picks.findIndex((p) => rels.every((r) => take.has(r) === pickFor(r, p)));
  function pickAll(rels, p) {
    const s = new Set(take);
    for (const r of rels) pickFor(r, p) ? s.add(r) : s.delete(r);
    take = s;
  }
  const settingsPicks = $derived(quick ? [['mine', "Keep the server's"], ['pack', "Pack's"]] : [['suggested', 'Suggested'], ['mine', "Keep the server's"], ['pack', "Pack's"]]);

  // Every row that takes a pick, in the order shown, so a pick dragged
  // down the rows reaches the folders and files alike.
  const pickRows = $derived.by(() => {
    const out = settingsRels.map((r) => ({ key: r, rels: [r] }));
    if (quick) {
      for (const g of groups) {
        out.push({ key: `folder:${g.key}`, rels: g.rels });
        if (openFolders.has(g.key)) out.push(...g.rels.map((r) => ({ key: r, rels: [r] })));
      }
    } else out.push(...contentRels.map((r) => ({ key: r, rels: [r] })));
    return out;
  });
  const pickIx = $derived(new Map(pickRows.map((r, i) => [r.key, i])));
  const paintAt = (i, v) => pickRows[i] && pickAll(pickRows[i].rels, v === 1 ? 'pack' : 'mine');

  function toggleGroup(key) {
    const s = new Set(openFolders);
    s.has(key) ? s.delete(key) : s.add(key);
    openFolders = s;
  }

  const allMine = $derived(conflicts.length > 0 && conflicts.every((r) => !take.has(r)));
  const byHand = $derived(conflicts.some((r) => take.has(r) !== defaultTake.has(r)));

  const afterLine = $derived.by(() => {
    if (!plan || clean || !conflicts.length) return '';
    const pack = conflicts.filter((r) => take.has(r)).length;
    const mine = conflicts.length - pack;
    return [mine && `${mine} the server's`, pack && `${pack} pack's`, 'undo from History'].filter(Boolean).join(' · ');
  });

  // Pressed on Mine / Pack's and dragged down the list: each file takes the same.
  function setTake(rel, theirs) {
    if (take.has(rel) === theirs) return;
    const s = new Set(take);
    theirs ? s.add(rel) : s.delete(rel);
    take = s;
  }

  async function toggleDiff(rel) {
    if (diffs[rel] !== undefined) {
      const { [rel]: _, ...rest } = diffs;
      diffs = rest;
      return;
    }
    diffs = { ...diffs, [rel]: 'loading' };
    try {
      const d = (await api(`${base}/pack/diff?plan=${encodeURIComponent(plan.plan)}&rel=${encodeURIComponent(rel)}`)).diff;
      diffs = { ...diffs, [rel]: d ?? 'Not a text file.' };
    } catch (e) {
      diffs = { ...diffs, [rel]: e.message };
    }
  }
  const lineKind = (l) => (l.startsWith('@@') ? 'dh' : l.startsWith('+') && !l.startsWith('+++') ? 'da' : l.startsWith('-') && !l.startsWith('---') ? 'dr' : '');

  function toggleSection(s) {
    section = section === s ? null : s;
    filter = 0;
    query = '';
    folders = new Set();
  }
  const matches = (t) => !query.trim() || (t || '').toLowerCase().includes(query.trim().toLowerCase());

  /** Files grouped by their top folder: [{ folder, rows, counts }]. */
  function tree(rows) {
    const by = new Map();
    for (const r of rows.filter((r) => matches(r.rel))) {
      const i = r.rel.indexOf('/');
      const top = i < 0 ? 'other' : r.rel.slice(0, i + 1);
      if (!by.has(top)) by.set(top, []);
      by.get(top).push(r);
    }
    return [...by.entries()].sort((a, b) => a[0].localeCompare(b[0])).map(([folder, rows]) => {
      const c = new Map();
      for (const r of rows) c.set(r.chip?.[0] || 'files', (c.get(r.chip?.[0] || 'files') || 0) + 1);
      const counts = [...c.entries()].map(([l, n]) => (l === 'files' && n === 1 ? '1 file' : `${n} ${l.toLowerCase()}`)).join(' · ');
      return { folder, rows, counts };
    });
  }
  function toggleFolder(f) {
    const s = new Set(folders);
    s.has(f) ? s.delete(f) : s.add(f);
    folders = s;
  }
  const LIST_CAP = 300;

  // What changes: mods.
  const added = $derived(mods.filter((m) => m.action === 'Add').length);
  const updated = $derived(mods.filter((m) => m.action === 'Update').length);
  const dropped = $derived(mods.filter((m) => m.action === 'Remove').length);
  const needed = $derived(plan?.needed || []);
  const neededFiles = $derived(new Set(needed.map((n) => n.file.toLowerCase())));
  const modRows = $derived.by(() => {
    const want = [null, 'Add', 'Update', 'Remove'][filter];
    return mods
      .filter((m) => !want || m.action === want)
      .map((m) => {
        const need = m.action === 'Remove' && neededFiles.has(m.from.toLowerCase());
        const kept = need && keep.has(m.from.toLowerCase());
        const chip = { Add: ['Added', 'running'], Update: ['Updated', 'lan'], Remove: kept ? ['Kept', 'starting'] : ['Dropped', 'crashed'] }[m.action];
        const detail = m.action === 'Update' ? `${m.from}  →  ${m.to}` : m.action === 'Add' ? m.to : need ? `⚠ one of yours needs it · ${m.from}` : m.from;
        return { m, chip, detail, need };
      })
      .filter((r) => matches(r.m.name) || matches(r.detail))
      .sort((a, b) => Number(b.need) - Number(a.need) || a.m.name.localeCompare(b.m.name, undefined, { sensitivity: 'base' }));
  });

  // What changes: server pack files.
  const newN = $derived(written.filter((f) => f.action === 'Add').length);
  const mergedN = $derived(written.filter((f) => f.action === 'Merge').length);
  const filesText = $derived(
    !written.length ? 'No server pack files change'
      : !plan?.base_known ? `${plural(written.length, 'server pack file')} written: ${written.length - newN} replaced, ${newN} new`
        : mergedN ? `${plural(written.length, 'server pack file')} updated (${newN} new, ${mergedN} merged)`
          : `${plural(written.length, 'server pack file')} updated (${newN} new)`,
  );
  const fileRows = $derived(
    written
      .filter((f) => (filter === 1 ? f.action !== 'Add' : filter === 2 ? f.action === 'Add' : true))
      .map((f) => ({ rel: f.rel, chip: f.action === 'Add' ? ['New', 'running'] : f.action === 'Merge' ? ['Merged', 'lan'] : ['Replaced', 'acc'], diff: f.action !== 'Add' })),
  );
  const gone = $derived(files.filter((f) => f.action === 'Remove').map((f) => ({ rel: f.rel, chip: ['Removed', 'crashed'], diff: false })));

  // What stays.
  const yourMods = $derived(plan?.your_mods || []);
  const yourFiles = $derived(plan?.your_files || []);
  const stayText = $derived([yourMods.length && `${plural(yourMods.length, 'mod')} not in the server pack`, yourFiles.length && `${yourFiles.length} of the server's own files`].filter(Boolean).join(' · '));
  const needBy = $derived(new Map(needed.map((n) => [n.by.toLowerCase(), n.name])));
  const stayMods = $derived(
    yourMods
      .map((y) => ({ m: y, need: needBy.get(y.name.toLowerCase()) }))
      .filter((r) => matches(r.m.name) || matches(r.m.from))
      .sort((a, b) => Number(!!b.need) - Number(!!a.need) || a.m.name.localeCompare(b.m.name, undefined, { sensitivity: 'base' })),
  );
  const edited = $derived(files.filter((f) => ['KeepYours', 'KeepDropped'].includes(f.action) || (f.action === 'Conflict' && !take.has(f.rel))).map((f) => ({ rel: f.rel, chip: ['Changed by you', ''], diff: true })));

  function toggleKeep(file) {
    const s = new Set(keep);
    const k = file.toLowerCase();
    s.has(k) ? s.delete(k) : s.add(k);
    keep = s;
  }

  function openPeek(project) {
    if (project && project !== '0') peek = project;
  }

  // ---- updating ----
  // Closes on Update and runs in the background, as in desktop: the server
  // page shows how far it got and a toast says how it ended.
  async function update() {
    planErr = '';
    applying = { detail: 'Starting', progress: null };
    const id = server.id, name = server.name;
    const to = target?.name || plan?.server_pack || '';
    let job;
    try {
      ({ job } = await post(`${base}/pack/apply`, { plan_id: plan.plan, take: [...take], keep: [...keep], reset_versions: resetVersions }));
    } catch (e) {
      // The plan is used up either way: prepare it again.
      applying = null;
      say(`${name} didn't update: ${e.message}`, true);
      prepare();
      return;
    }
    packJobs.byId = { ...packJobs.byId, [id]: { to, detail: 'Starting', progress: null } };
    onClose();
    const done = () => {
      const { [id]: _, ...rest } = packJobs.byId;
      packJobs.byId = rest;
    };
    try {
      const r = await followJob(job, (st) => {
        if (packJobs.byId[id]) packJobs.byId = { ...packJobs.byId, [id]: { to, detail: st.detail, progress: st.progress } };
      });
      done();
      say(`${r.headline || `${name} updated to ${r.version}`}. ${String(r.summary || '').replace(/\.$/, '')}.`);
      onDone();
    } catch (e) {
      done();
      say(`${name} didn't update: ${e.message}`, true);
    }
  }

  const cleanText = $derived.by(() => {
    if (!plan) return '';
    const n = (k, one, many, v1, vn) => (k === 1 ? `${one} ${v1}` : `${k} ${many} ${vn}`);
    const out = ["Every pack mod and pack file becomes the server pack's."];
    if (take.size) out.push(`${n(take.size, 'A file that differs', 'files that differ', 'takes', 'take')} the pack's copy.`);
    if (heldVersions.length) out.push(`${n(heldVersions.length, 'A mod on another version', 'mods on other versions', 'takes', 'take')} the pack's.`);
    if (needed.length) out.push(`${n(needed.length, 'A mod the pack drops', 'mods the pack drops', 'goes', 'go')}, though a mod the server added needs it.`);
    return out.join(' ');
  });

  const strip = $derived(
    plan
      ? `${clean ? "Every pack mod and pack file becomes the server pack's, like the CurseForge app." : allMine ? "Mods update to the server pack's; the server's edited files stay as they are." : byHand ? "Mods update to the server pack's; files as you picked them." : plan.base_known ? "Mods and the pack's files update to the server pack's, keeping your edits as picked." : "Pack files are replaced with the server pack's, like the CurseForge app."} The server's own mods and files stay.`
      : planErr ? "The update couldn't be prepared: see Changes."
        : why ? why
          : 'Preparing the update in the background…',
  );
</script>

{#snippet sumRow(Icon, tint, open, onclick, body)}
  <button class="sum" class:click={open != null} class:row-hover={open != null} disabled={open == null} {onclick}>
    <span class="si {tint}"><Icon size={13} /></span>
    <span class="sb">{@render body()}</span>
    {#if open != null}<span class="show">{open ? 'Hide' : 'Show'}{#if open}<ChevronDown size={12} />{:else}<Caret size={12} />{/if}</span>{/if}
  </button>
{/snippet}

{#snippet tools(tabs)}
  <div class="tools">
    {#if tabs.length > 1}<div class="utabs" role="tablist">{#each tabs as t, i (i)}<button role="tab" aria-selected={filter === i} class:tab-sel={filter === i} onclick={() => (filter = i)}>{t}</button>{/each}</div>{/if}
    <span class="sp"></span>
    <div class="input find"><input use:rightClear placeholder="Search" bind:value={query} /></div>
  </div>
{/snippet}

{#snippet modCell(m)}
  {#if m.project && m.project !== '0'}
    <button class="mc" title="Open {m.name}" onclick={() => openPeek(m.project)}>{#if m.icon}<img src={m.icon} alt="" width="20" height="20" loading="lazy" />{:else}<span class="ph"></span>{/if}<span class="ell">{m.name}</span></button>
  {:else}
    <span class="mc">{#if m.icon}<img src={m.icon} alt="" width="20" height="20" loading="lazy" />{:else}<span class="ph"></span>{/if}<span class="ell">{m.name}</span></span>
  {/if}
{/snippet}

{#snippet fileTree(rows)}
  {@const groups = tree(rows)}
  {#if !groups.length}<div class="tiny muted">{query ? 'No match.' : 'Nothing here.'}</div>
  {:else}
    <div class="tree">
      {#each groups as g (g.folder)}
        {@const open = !!query.trim() || folders.has(g.folder)}
        <button class="fold" onclick={() => toggleFolder(g.folder)}>{#if open}<ChevronDown size={12} />{:else}<Caret size={12} />{/if}<b class="ell">{g.folder}</b><span class="sp"></span><span class="tiny muted">{g.counts}</span></button>
        {#if open}
          {#each g.rows.slice(0, LIST_CAP) as r (r.rel)}
            <div class="fr">
              <span class="ell tiny grow" title={r.rel}>{r.rel.startsWith(g.folder) ? r.rel.slice(g.folder.length) : r.rel}</span>
              {#if r.chip?.[0]}<span class="chip {r.chip[1]} xs">{r.chip[0]}</span>{/if}
              {#if r.diff}<button class="btn sm ghost dbtn" onclick={() => toggleDiff(r.rel)}>{diffs[r.rel] !== undefined ? 'Hide changes' : 'Changes'}</button>{/if}
            </div>
            {#if diffs[r.rel] !== undefined}{@render diffBlock(diffs[r.rel])}{/if}
          {/each}
          {#if g.rows.length > LIST_CAP}<div class="tiny muted fr">…{g.rows.length - LIST_CAP} more in {g.folder}: search to narrow</div>{/if}
        {/if}
      {/each}
    </div>
  {/if}
{/snippet}

<!-- One file to pick for: its mod and name (settings), or its name as words and its file or folder (pack content). -->
{#snippet fileRow(rel, where)}
  {@const theirs = take.has(rel)}
  {@const owner = plan.owners?.[rel]}
  {@const ix = pickIx.get(rel)}
  <div class="cf" role="presentation" data-pick-ix={ix} onpointerenter={(e) => paintOver(e, 'conflicts', ix, paintAt)}>
    <div class="row row-hover fline">
      <!-- The owning mod's icon opens its page; a file no mod owns gets a plain file icon in the same slot, so every name lines up. -->
      {#if owner && owner.project && owner.project !== '0'}
        <button class="oi" title="Open {owner.name}" onclick={() => openPeek(owner.project)}>{#if owner.icon}<img src={owner.icon} alt="" width="20" height="20" loading="lazy" />{:else}<span class="ph"></span>{/if}</button>
      {:else if owner}
        <span class="oi" title={owner.name}>{#if owner.icon}<img src={owner.icon} alt="" width="20" height="20" loading="lazy" />{:else}<span class="ph"></span>{/if}</span>
      {:else}
        <span class="oi none" aria-hidden="true"><FileText size={14} /></span>
      {/if}
      <span class="ell small nm" title={rel}>{where === 'settings' && owner ? owner.name : nameOf(rel)}</span>
      <span class="ell tiny muted grow" title={rel}>{where === 'loose' ? folderLabel(rel) : fileOf(rel)}</span>
      {#if where === 'settings' && quick && keepLocal.has(rel)}<span class="chip xs">kept by default</span>{/if}
      <button class="btn sm ghost" onclick={() => toggleDiff(rel)}>{diffs[rel] !== undefined ? 'Hide lines' : 'Lines'}</button>
      <div class="seg xs">
        <button class:on={!theirs} onpointerdown={(e) => paintDown(e, 'conflicts', ix, 0, paintAt)} onclick={() => setTake(rel, false)}>Server's</button>
        <button class:on={theirs} onpointerdown={(e) => paintDown(e, 'conflicts', ix, 1, paintAt)} onclick={() => setTake(rel, true)}>Pack's</button>
      </div>
    </div>
    {#if diffs[rel] !== undefined}{@render diffBlock(diffs[rel])}{/if}
  </div>
{/snippet}

{#snippet diffBlock(d)}
  {#if d === 'loading'}<div class="tiny muted row diff"><span class="spinner"></span>Loading</div>
  {:else}<pre class="diff">{#each d.split('\n').slice(0, 400) as l, i (i)}<span class={lineKind(l)}>{l.replaceAll('\t', '    ')}{'\n'}</span>{/each}</pre>{/if}
{/snippet}

<svelte:window onkeydown={onKey} />

<div class="dialog-back" role="presentation" onclick={(e) => e.target === e.currentTarget && !applying && close()}>
  <div class="pair">
    <div class="box popover col">
      <h3 class="row">
        {#if pack.icon}<img class="pi" src={pack.icon} alt="" width="22" height="22" />{:else}<Package size={16} />{/if}
        <span class="ell">Update {server.name}</span><span class="sp"></span>
        <button class="btn sm ghost icon" title="Close" disabled={!!applying} onclick={close}><X size={14} /></button>
      </h3>
      <div class="small subtle row wrap cap">
        <!-- A Modrinth pack has no server pack to name. -->
        <span class="ell">{plan?.base || (target?.file_name?.endsWith('.mrpack') ? pack.current.name : `${pack.current.name}'s server pack`)}  →  {plan?.server_pack || target?.file_name || target?.name}</span>
        {#if onOtherVersion && !result}<button class="link tiny" disabled={!!applying} onclick={onOtherVersion}>Other version…</button>{/if}
        {#if !result}
          <span class="sp"></span>
          <div class="seg" role="tablist" aria-label="How the update treats the server's changes">
            <button role="tab" aria-selected={clean} class:on={clean} disabled={!!applying} onclick={() => setClean(true)}>Clean update</button>
            <button role="tab" aria-selected={!clean} class:on={!clean} disabled={!!applying} onclick={() => setClean(false)}>Keep the server's changes</button>
          </div>
        {/if}
      </div>

      {#if result}
        <div class="scroll col">
          <div class="row"><span class="chip running">Updated</span><b>{server.name} is on {result.version}</b></div>
          <div class="small subtle">{result.summary}</div>
          {#if result.backups}
            <div class="small row wrap">Replaced and removed files are in <span class="mono">{result.backups}</span>
              {#if openFiles}<button class="btn sm" onclick={() => { openFiles(result.backups); onClose(); }}><FolderOpen size={13} />Open</button>{/if}
            </div>
          {/if}
          <div class="tiny muted">Players need the same pack version to join: update their instances too.</div>
        </div>
        <div class="foot one"><button class="btn pri" onclick={onClose}>Close</button></div>
      {:else}
        {#if plan?.loader || plan?.mods_note || (plan?.base_known && plan?.base_assumed)}
          <div class="col notes">
            {#if plan.loader}<div class="small row"><ServerCog size={14} class="bluet" />NeoForge {plan.loader.from} → {plan.loader.to}: installed on the server, run script pointed at it.</div>{/if}
            {#if plan.mods_note}<div class="warn small row"><TriangleAlert size={14} /><span>{plan.mods_note}</span></div>{/if}
            {#if plan.base_known && plan.base_assumed}<div class="tiny muted">No record of the server pack this server came from, so it's compared with {plan.base} (the installed version's).</div>{/if}
          </div>
        {/if}

        <nav class="tabs">
          <button class:tab-sel={tab === 0} onclick={() => (tab = 0)}>What's new</button>
          <button class:tab-sel={tab === 1} onclick={() => (tab = 1)}>{changesLabel}</button>
        </nav>

        <div class="scroll col">
          {#if tab === 0}
            {#if !log}<div class="small muted row"><span class="spinner"></span>Loading the changelog</div>
            {:else if log.error}<div class="tiny muted">The changelog couldn't be loaded: {log.error}</div>
            {:else if !log.entries?.length}<div class="small muted">This pack has no changelog.</div>
            {:else}
              {#if log.advice?.length}
                <div class="advice">
                  <div class="row ah"><TriangleAlert size={14} />From the pack author</div>
                  {#each log.advice as a, i (i)}<div>{a}</div>{/each}
                </div>
              {/if}
              {#each log.entries as e, i (e.name)}
                <VersionCard name={e.name} release={e.release} date={ago(e.date)}>
                  {#snippet chips()}{#if e.server_files}<span class="chip lan" title="This version has a server pack"><Server size={11} />Server files</span>{/if}{/snippet}
                  {@const mode = modeOf(i === 0, e.lines ?? 0, e.short ?? true)}
                  {#if mode === 'folded'}<FoldRow {mode} open={!!foldOpen[e.name]} lines={e.lines} onclick={() => (foldOpen[e.name] = !foldOpen[e.name])} />{/if}
                  {#if builds(mode, foldOpen[e.name])}<div class="notesbody small"><BrowseRich blocks={cutLines(mode, foldOpen[e.name]) ? previewBlocks(e.blocks, cutLines(mode, foldOpen[e.name])) : e.blocks} empty="No changelog for this version." /></div>{/if}
                  {#if mode === 'preview'}<FoldRow {mode} open={!!foldOpen[e.name]} lines={e.lines} onclick={() => (foldOpen[e.name] = !foldOpen[e.name])} />{/if}
                </VersionCard>
              {/each}
            {/if}
            <div class="strip small"><span class="acct"><FileText size={14} /></span><span class="grow">{strip}</span><button class="btn sm ghost" onclick={() => (tab = 1)}>See changes ›</button></div>
          {:else if why}
            <div class="warn small row"><TriangleAlert size={14} /><span>{why}</span></div>
          {:else if planErr}
            <div class="small redt row"><TriangleAlert size={14} /><span>{planErr}</span></div>
            <div><button class="btn sm" onclick={prepare}>Try again</button></div>
          {:else if !plan}
            <div class="col prep">
              <div class="small row"><span class="spinner"></span><span class="ell">{status?.detail || 'Preparing'}</span></div>
              <div class="bar" class:busy={status?.progress == null}><i style:width="{status?.progress == null ? 30 : Math.max(2, status.progress * 100)}%"></i></div>
              <div class="tiny muted">{compare ? "The panel reads the old server pack's file list and compares it with the server's files." : 'The panel downloads the new server pack and compares it with the server.'} Nothing changes yet.</div>
            </div>
          {:else}
            {#if clean}
            <div class="choice col">
              <b class="small">Clean update, like the CurseForge app</b>
              <div class="small">{cleanText}</div>
              <div class="small">Stays: the server's own mods and their files, worlds, server.properties.</div>
              <div class="tiny muted">Anything replaced can be undone from History. Pick Keep the server's changes to keep its edits.</div>
            </div>
            {:else}
            <!-- Your choice: mods on the server's own versions -->
            {#if heldVersions.length}
              <div class="choice col">
                <div class="row"><span class="chip acc xs">Your choice</span><b class="small">{heldVersions.length} mod{heldVersions.length === 1 ? '' : 's'} run the server's versions, not the pack's</b></div>
                <div class="seg"><button class:on={!resetVersions} onclick={() => (resetVersions = false)}>Keep the server's</button><button class:on={resetVersions} onclick={() => (resetVersions = true)}>Use the pack's</button></div>
                <div class="tiny muted">{versionsNote}</div>
                <button class="lh small" onclick={() => (openVersions = !openVersions)}>{#if openVersions}<ChevronDown size={13} />Hide the mods{:else}<Caret size={13} />Show the {plural(heldVersions.length, 'mod')}{/if}</button>
                {#if openVersions}
                  <div class="list">
                    {#each heldVersions.slice(0, LIST_CAP) as m (m.from)}
                      <div class="mr row-hover">{@render modCell(m)}<span class="tiny muted ell grow">{m.from} → {m.to}</span><span class="chip xs">Server's</span></div>
                    {/each}
                  </div>
                {/if}
              </div>
            {/if}

            <!-- Keep my changes: the files that differ, as desktop lays them out -->
            {#if conflicts.length || plan.compared}
              {#if quick}
                <div class="topstrip row">
                  <div class="col grow g2">
                    <b class="small">{conflicts.length ? `${plural(conflicts.length, 'server file')} differ from the server pack` : "Compared with the server's changes: none clash with the pack's"}</b>
                    {#if canCompare}<span class="tiny muted">Want only the files edited on the server? Hopper reads the old server pack's file list to compare (no full download).</span>{/if}
                  </div>
                  {#if canCompare}<button class="btn sm" onclick={() => setCompare(true)}><GitCompare size={13} />Compare with my changes</button>{/if}
                </div>
              {:else}
                <div class="tiles">
                  <div class="tile"><b>{conflicts.length}</b><span class="tiny muted">{conflicts.length === 1 ? 'file' : 'files'} changed on the server · you pick</span></div>
                  <div class="tile"><b>{packOnlyN}</b><span class="tiny muted">only the pack changed · they update</span></div>
                  <div class="tile"><b>{mods.length}</b><span class="tiny muted">{mods.length === 1 ? 'mod updates' : 'mods update'}</span></div>
                </div>
              {/if}
              {#if plan.compared}<div class="row"><span class="sp"></span><button class="btn sm ghost" onclick={() => setCompare(false)}>Back to the quick update</button></div>{/if}
              {#if plan.compared && !plan.base_known}<div class="tiny warn row"><TriangleAlert size={12} />No record of the server pack this server came from, so your edits can't be told from the pack's.</div>{/if}

              <div class="picks col" data-pick-list="conflicts">
                {#if settingsRels.length}
                  {@const sel = picked(settingsRels, settingsPicks.map(([k]) => k))}
                  <div class="shead row">
                    <b class="small">{quick ? 'Server settings' : 'Settings changed on the server'}</b><span class="chip xs">{settingsRels.length}</span>
                    <span class="tiny muted ell grow">{quick ? "The server's and the server pack's differ" : ''}</span>
                    <div class="seg xs">{#each settingsPicks as [k, label], i (k)}<button class:on={sel === i} onclick={() => pickAll(settingsRels, k)}>{label}</button>{/each}</div>
                  </div>
                  {#each settingsRels as rel (rel)}{@render fileRow(rel, 'settings')}{/each}
                {/if}

                {#if contentRels.length}
                  <div class="shead row">
                    <b class="small">{quick ? 'Pack content' : 'Pack content edited on the server'}</b><span class="chip xs">{contentRels.length}</span>
                    <span class="tiny muted ell grow">{quick ? "Quests, scripts and default configs that differ from the server pack's" : 'The pack changed these too'}</span>
                  </div>
                  {#if quick}
                    {#each groups as g (g.key)}
                      {@const open = openFolders.has(g.key)}
                      {@const sel = picked(g.rels, ['mine', 'pack'])}
                      {@const mine = g.rels.filter((r) => !take.has(r)).length}
                      {@const ix = pickIx.get(`folder:${g.key}`)}
                      {@const owner = g.key === 'other' || g.key === 'defaultconfigs' ? null : plan.owners?.[g.rels[0]]}
                      <div class="cf row frow row-hover" role="presentation" data-pick-ix={ix} onpointerenter={(e) => paintOver(e, 'conflicts', ix, paintAt)}>
                        <button class="fopen row grow" aria-expanded={open} onclick={() => toggleGroup(g.key)}>
                          {#if open}<ChevronDown size={13} />{:else}<Caret size={13} />{/if}
                          {#if owner}<span class="oi">{#if owner.icon}<img src={owner.icon} alt="" width="20" height="20" loading="lazy" />{:else}<span class="ph"></span>{/if}</span>{:else}<span class="oi none" aria-hidden="true"><Folder size={14} /></span>{/if}
                          <span class="ell small grow">{g.label}</span>
                        </button>
                        <span class="tiny muted">{plural(g.rels.length, 'file')}{sel < 0 && mine ? ` · ${mine} the server's` : ''}</span>
                        <div class="seg xs">
                          <button class:on={sel === 0} onpointerdown={(e) => paintDown(e, 'conflicts', ix, 0, paintAt)} onclick={() => pickAll(g.rels, 'mine')}>Server's</button>
                          <button class:on={sel === 1} onpointerdown={(e) => paintDown(e, 'conflicts', ix, 1, paintAt)} onclick={() => pickAll(g.rels, 'pack')}>Pack's</button>
                        </div>
                      </div>
                      {#if open}<div class="ingroup col">{#each g.rels as rel (rel)}{@render fileRow(rel, 'group')}{/each}</div>{/if}
                    {/each}
                  {:else}
                    {#each contentRels as rel (rel)}{@render fileRow(rel, 'loose')}{/each}
                  {/if}
                {/if}

                {#if !quick && packOnlyN}
                  <div class="ponly row">
                    {#if openPackOnly}<ChevronDown size={13} />{:else}<Caret size={13} />{/if}
                    <div class="col grow g2">
                      <span class="small">{plural(packOnlyN, 'file')} only the pack changed</span>
                      <span class="tiny muted">{plan.pack_only_line}. They take the server pack's copy.</span>
                    </div>
                    <button class="btn sm ghost" onclick={() => (openPackOnly = !openPackOnly)}>{openPackOnly ? 'Hide' : 'Show'}</button>
                  </div>
                  {#if openPackOnly}
                    <div class="ingroup col">
                      {#each packOnly.flatMap((g) => g.rels) as rel (rel)}
                        <div class="cf row"><span class="oi none" aria-hidden="true"><FileText size={14} /></span><span class="ell small nm">{nameOf(rel)}</span><span class="ell tiny muted grow" title={rel}>{rel}</span></div>
                      {/each}
                    </div>
                  {/if}
                {/if}
              </div>
            {/if}
            {/if}

            <!-- What changes -->
            <div class="col g0">
              <div class="h">What changes</div>
              {#snippet modsBody()}
                {#if !mods.length}<span class="muted">No mod changes</span>
                {:else}
                  {plural(mods.length, 'mod')}:
                  {#if added}<span class="chip running xs">{added} added</span>{/if}
                  {#if updated}<span class="chip lan xs">{updated} updated</span>{/if}
                  {#if dropped}<span class="chip crashed xs">{dropped} dropped</span>{/if}
                  {#if needed.length}<span class="chip starting xs">⚠ {needed.length} needed by yours</span>{/if}
                {/if}
              {/snippet}
              {@render sumRow(Package, 'blue', mods.length ? section === 'mods' : null, () => toggleSection('mods'), modsBody)}
              {#if section === 'mods'}
                <div class="area">
                  {#each needed as n (n.file)}
                    {@const kept = keep.has(n.file.toLowerCase())}
                    <div class="need col">
                      <div class="row nh"><TriangleAlert size={14} />The pack drops a mod one of yours needs</div>
                      <div class="row wrap small">{@render modCell({ name: n.by, icon: n.by_icon, project: n.by_project })} needs {@render modCell({ name: n.name, icon: n.icon, project: n.project })}.</div>
                      <div class="small">The new server pack no longer includes it. Without it the server won't start.</div>
                      <div class="row"><button class="btn sm" onclick={() => toggleKeep(n.file)}>{kept ? 'Remove it with the pack' : `Keep ${n.name}`}</button><span class="tiny muted">{kept ? 'Kept: it counts as one of the server\'s own mods from now on, so later updates leave it alone.' : 'Removed with the pack unless you keep it.'}</span></div>
                    </div>
                  {/each}
                  {@render tools([`All ${mods.length}`, `Added ${added}`, `Updated ${updated}`, `Dropped ${dropped}`])}
                  {#if !modRows.length}<div class="tiny muted">{query ? 'No match.' : 'Nothing here.'}</div>
                  {:else}
                    <div class="list">
                      {#each modRows.slice(0, LIST_CAP) as r (r.m.name + r.m.from + r.m.to)}
                        <div class="mr row-hover">{@render modCell(r.m)}<span class="tiny muted ell grow">{r.detail}</span><span class="chip {r.chip[1]} xs">{r.chip[0]}</span></div>
                      {/each}
                      {#if modRows.length > LIST_CAP}<div class="tiny muted mr">…{modRows.length - LIST_CAP} more: search to narrow</div>{/if}
                    </div>
                  {/if}
                  {#if dropped}<div class="tiny muted">Dropped mods go to .hopper-backups.</div>{/if}
                </div>
              {/if}

              {#snippet filesBody()}<span class:muted={!written.length}>{filesText}</span>{/snippet}
              {@render sumRow(FileText, 'acc', written.length ? section === 'files' : null, () => toggleSection('files'), filesBody)}
              {#if section === 'files'}
                <div class="area">
                  {@render tools(['All', `Replaced ${written.length - newN}`, `New ${newN}`])}
                  {@render fileTree(fileRows)}
                  <div class="tiny muted">"Changes" shows the server's copy against the pack's.</div>
                </div>
              {/if}

              {#if gone.length}
                {#snippet goneBody()}{plural(gone.length, 'file')} the pack dropped, unedited: to backups{/snippet}
                {@render sumRow(Archive, 'red', section === 'dropped', () => toggleSection('dropped'), goneBody)}
                {#if section === 'dropped'}<div class="area">{@render tools([])}{@render fileTree(gone)}</div>{/if}
              {/if}
            </div>

            <!-- What stays -->
            <div class="col g0">
              <div class="h">What stays</div>
              {#snippet stayBody()}<span class:muted={!stayText}>{stayText || "Nothing of the server's own in the pack's folders"}</span>{/snippet}
              {@render sumRow(Check, 'green', stayText ? section === 'stays' : null, () => toggleSection('stays'), stayBody)}
              {#if section === 'stays'}
                <div class="area">
                  {@render tools([`Its mods ${yourMods.length}`, `Its files ${yourFiles.length}`])}
                  {#if filter === 0}
                    {#if !stayMods.length}<div class="tiny muted">{query ? 'No match.' : 'Nothing here.'}</div>
                    {:else}
                      <div class="list">
                        {#each stayMods.slice(0, LIST_CAP) as r (r.m.name + r.m.from)}
                          <div class="mr row-hover">{@render modCell(r.m)}<span class="tiny muted ell grow">{r.need ? `⚠ needs ${r.need}, which the pack drops` : r.m.from}</span><span class="yours" class:starting={r.need}><span class="own"><Plus size={10} />Your mod</span></span></div>
                        {/each}
                      </div>
                    {/if}
                  {:else}
                    {@render fileTree(yourFiles.map((rel) => ({ rel, chip: null, diff: false })))}
                    <div class="tiny muted">Scripts, packs and the settings of mods added on top: the pack doesn't ship them, so the update writes next to them, never over them.</div>
                  {/if}
                </div>
              {/if}
              {#if plan.kept?.left_off}<div class="tiny muted indent">{plan.kept.left_off} pack mods the server doesn't have stay off.</div>{/if}
              {#if edited.length}
                {#snippet editedBody()}{edited.length} pack files the server changed: kept{/snippet}
                {@render sumRow(Check, 'green', section === 'edited', () => toggleSection('edited'), editedBody)}
                {#if section === 'edited'}<div class="area">{@render tools([])}{@render fileTree(edited)}</div>{/if}
              {/if}
              {#if plan.mod_made}
                {#snippet madeBody()}<span class="muted">{plural(plan.mod_made, 'settings file')} the pack's mods made: never touched</span>{/snippet}
                {@render sumRow(Settings2, 'mut', null, null, madeBody)}
              {/if}
              {#snippet neverBody()}<span class="muted">The world, ops, whitelist and bans: never touched</span>{/snippet}
              {@render sumRow(ShieldCheck, 'mut', null, null, neverBody)}
            </div>
            <div class="tiny muted aside">Server packs often leave out global datapacks (Paxi, OpenLoader) and configs of mods new to the pack.</div>
          {/if}
        </div>

        {#if applying}
          <div class="col prep">
            <div class="small gold row"><span class="spinner"></span>{applying.detail || 'Updating'}</div>
            <div class="bar" class:busy={applying.progress == null}><i style:width="{applying.progress == null ? 30 : Math.max(2, applying.progress * 100)}%"></i></div>
          </div>
        {/if}
        {#if plan && alive}<div class="small gold">Stop the server first.</div>{/if}
        <div class="foot">
          <span class="after small ell">{#if afterLine}<b>After update</b> <span class="muted">{afterLine}</span>{/if}</span>
          <button class="btn" disabled={!!applying} onclick={close}>Cancel</button>
          <button class="btn pri" disabled={!plan || alive || !!applying} title={alive ? 'Stop the server first' : ''} onclick={update}>
            <Download size={14} />{applying ? 'Updating…' : plan ? 'Update' : why ? 'Update' : 'Update · preparing'}
          </button>
        </div>
      {/if}
    </div>

    {#if peek}
      <div class="peek popover">
        {#key peek}<BrowsePack source="curseforge" id={peek} type="mods" onBack={() => (peek = null)} />{/key}
      </div>
    {/if}
  </div>
</div>

<style>
  .pair { display: flex; gap: 14px; align-items: flex-start; max-width: 100%; }
  .box { width: min(780px, calc(100vw - 32px)); height: calc(100dvh - var(--dialog-top) - 24px); gap: 10px; padding: 14px; }
  .peek { width: 460px; flex: none; height: calc(100dvh - var(--dialog-top) - 24px); overflow: auto; }
  @media (max-width: 1300px) { .peek { position: fixed; right: 16px; top: var(--dialog-top); z-index: 61; } }
  .box h3 { margin: 0; font-size: 15px; font-weight: 600; }
  .pi { border-radius: var(--radius-sm); background: var(--raise); flex: none; }
  .cap { gap: 10px; }
  .link { color: var(--t-acc); text-decoration: underline; }
  .link:disabled { opacity: .5; }
  .notes { gap: 4px; }
  .tabs { display: flex; gap: 20px; border-bottom: 1px solid var(--line); flex: none; }
  .tabs button { padding: 7px 0; color: var(--subtle); font-weight: 500; }
  .scroll { overflow: auto; min-height: 0; flex: 1; gap: 16px; padding-right: 4px; }
  .grow { flex: 1; min-width: 0; }
  .wrap { flex-wrap: wrap; }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .advice { border-left: 2px solid var(--gold); background: #eab3080f; border-radius: 0 var(--radius) var(--radius) 0; padding: 8px 10px 8px 12px; display: flex; flex-direction: column; gap: 3px; font-size: 13px; }
  .ah { color: var(--t-gold); font-weight: 600; gap: 6px; }
  .notesbody { overflow-wrap: anywhere; }
  .strip { display: flex; align-items: center; gap: 10px; background: var(--raise); border-radius: var(--radius-lg); padding: 8px 10px; position: sticky; bottom: 0; }
  .acct { color: var(--t-acc); flex: none; display: grid; }
  .choice { border: 1px solid #f9731655; background: #f973160a; border-radius: var(--radius-lg); padding: 10px 12px; gap: 8px; }
  .seg { display: inline-flex; flex-wrap: wrap; background: var(--base); border-radius: var(--radius); padding: 2px; gap: 2px; align-self: flex-start; flex: none; }
  .seg button { padding: 3px 10px; font-size: 12.5px; color: var(--subtle); border-radius: var(--radius-sm); }
  .seg button.on { background: var(--raise); color: var(--text); box-shadow: 0 0 0 1px var(--line2); }
  .seg.xs button { padding: 1px 8px; font-size: 11.5px; }
  .lh { display: flex; align-items: center; gap: 4px; color: var(--subtle); align-self: flex-start; }
  .lh:hover { color: var(--t-acc); }
  .picks { gap: 2px; user-select: none; }
  /* Long lists: rows off screen aren't laid out (the web's lazy rows). */
  .cf { padding: 1px 0; content-visibility: auto; contain-intrinsic-size: auto 28px; }
  .fline, .frow { gap: 8px; padding: 1px 6px; border-radius: var(--radius); }
  .nm { flex: 0 1 auto; max-width: 260px; }
  .fopen { gap: 6px; text-align: left; min-width: 0; color: inherit; }
  .ingroup { padding-left: 24px; gap: 1px; }
  .shead { gap: 8px; margin: 10px 0 4px; }
  .shead:first-child { margin-top: 0; }
  .topstrip { gap: 12px; background: var(--raise); border-radius: var(--radius-lg); padding: 10px 12px; }
  .tiles { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 8px; }
  .tile { display: flex; flex-direction: column; gap: 2px; background: var(--raise); border-radius: var(--radius-lg); padding: 8px 12px; min-width: 0; }
  .tile b { font-size: 18px; }
  .ponly { gap: 8px; margin-top: 10px; border: 1px solid var(--line); border-radius: var(--radius-lg); padding: 8px 12px; }
  .g2 { gap: 2px; }
  .g0 { gap: 2px; }
  .h { font-weight: 600; font-size: 13.5px; margin-bottom: 2px; }
  .sum { display: flex; align-items: center; gap: 10px; text-align: left; padding: 4px 6px; border-radius: var(--radius); width: 100%; cursor: default; }
  .sum.click { cursor: pointer; }
  .sum:disabled { opacity: 1; }
  .si { width: 20px; height: 20px; border-radius: var(--radius-sm); display: grid; place-items: center; flex: none; }
  .si.blue { background: var(--blue-dim); color: var(--t-blue); } .si.acc { background: var(--acc-dim); color: var(--t-acc); }
  .si.red { background: var(--red-dim); color: var(--red-text); } .si.green { background: var(--green-dim); color: var(--t-green); }
  .si.mut { background: #ffffff10; color: var(--muted); }
  .sb { flex: 1; min-width: 0; display: flex; align-items: center; gap: 6px; flex-wrap: wrap; font-size: 13px; }
  .show { display: inline-flex; align-items: center; gap: 2px; color: var(--muted); font-size: 12px; }
  .sum.click:hover .show { color: var(--t-acc); }
  .area { display: flex; flex-direction: column; gap: 8px; margin: 4px 0 8px 30px; padding: 10px; background: var(--base); border: 1px solid var(--line); border-radius: var(--radius-lg); }
  .tools { display: flex; align-items: center; gap: 8px; }
  .find { padding: 3px 8px; width: 200px; }
  .list, .tree { border: 1px solid var(--line); border-radius: var(--radius); display: flex; flex-direction: column; max-height: 360px; overflow: auto; }
  .mr { display: flex; align-items: center; gap: 12px; padding: 3px 8px; border-bottom: 1px solid #ffffff08; }
  .mc { display: inline-flex; align-items: center; gap: 8px; width: 220px; flex: none; min-width: 0; font-size: 12.5px; text-align: left; }
  button.mc:hover { color: var(--t-acc); }
  .need .mc { width: auto; }
  .oi { display: inline-flex; align-items: center; justify-content: center; width: 20px; height: 20px; flex: none; padding: 0; border-radius: var(--radius-sm); }
  .oi img { display: block; }
  .oi.none { color: var(--muted); }
  .mc img, .ph { width: 20px; height: 20px; border-radius: var(--radius-sm); background: var(--raise); flex: none; }
  .fold { display: flex; align-items: center; gap: 6px; padding: 4px 8px; border-bottom: 1px solid var(--line); text-align: left; font-size: 12.5px; }
  .fold:hover { color: var(--t-acc); }
  .fr { display: flex; align-items: center; gap: 8px; padding: 1px 8px 1px 26px; border-bottom: 1px solid #ffffff08; min-height: 24px; }
  .dbtn { width: 98px; justify-content: flex-end; flex: none; }
  .chip.xs { font-size: 10.5px; height: 18px; padding: 0 6px 2px; }
  .need { border: 1px solid #eab30866; background: #eab3080d; border-radius: var(--radius-lg); padding: 8px 10px; gap: 6px; }
  .nh { color: var(--t-gold); font-weight: 600; font-size: 13px; gap: 6px; }
  .indent { padding-left: 36px; }
  .aside { border-left: 2px solid var(--line2); padding-left: 10px; }
  .diff { margin: 4px 8px; max-height: 260px; overflow: auto; background: var(--term); border: 1px solid var(--line); border-radius: var(--radius); padding: 6px 8px; font: 11.5px/1.5 var(--mono); white-space: pre; color: var(--muted); }
  .diff .da { color: var(--t-green); } .diff .dr { color: var(--red-text); } .diff .dh { color: var(--t-blue); }
  .warn { color: var(--t-gold); gap: 6px; align-items: flex-start; }
  .redt { color: var(--red-text); gap: 6px; align-items: flex-start; }
  .gold { color: var(--t-gold); }
  .prep { gap: 8px; }
  .foot { display: flex; align-items: center; gap: 10px; flex: none; }
  .foot > .btn { min-width: 130px; }
  .after { flex: 1; min-width: 0; }
  .foot.one > .btn { flex: 1; }
  .foot .btn { justify-content: center; padding: 7px; }
  .icon { padding: 3px 5px; }
  :global(.bluet) { color: var(--t-blue); }
</style>
