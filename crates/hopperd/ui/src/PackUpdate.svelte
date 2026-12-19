<script>
  // A server's modpack update, laid out as Hopper desktop's update window:
  // "What's new" (the changelog of every version the update brings, with
  // the pack author's advice on updating picked out) shows at once while
  // the update is prepared; "Changes" holds what the update does. "Keep
  // changes" (the default) compares the pack with the server's files by
  // itself and asks which of the server's edits stay; "Clean update" takes
  // the pack's files as they are, like the CurseForge app, and offers the
  // server's edits back afterwards. Replaced and removed files go to
  // .hopper-backups (History).
  import { X, ChevronDown, ChevronRight as Caret, TriangleAlert, Package, ServerCog, Server, FileText, Archive, Check,
    ShieldCheck, Settings2, Folder, Plus, Globe, History as HistoryIcon } from '@lucide/svelte';
  import { onMount, onDestroy, untrack } from 'svelte';
  import { api, post } from './lib/api.js';
  import { followJob } from './lib/jobs.js';
  import { packJobs, shortVersions } from './lib/packs.svelte.js';
  import { say } from './lib/toast.svelte.js';
  import { ago } from './lib/browse.js';
  import { plural } from './lib/worlds.js';
  import { paintDown, paintOver, startPick, clickSwallowed, tickLabel } from './lib/dragpick.svelte.js';
  import BrowseRich from './BrowseRich.svelte';
  import VersionCard from './lib/VersionCard.svelte';
  import FoldRow from './lib/FoldRow.svelte';
  import { modeOf, builds, cutLines, previewBlocks } from './lib/changelogTrim.js';
  import BrowsePack from './BrowsePack.svelte';
  import { dialog } from './lib/dialog.svelte.js';
  import { rightClear } from './lib/rightclear.js';

  // `file`: the pack version to update to (the newest by default);
  // `onOtherVersion`: opens the pack's Versions and changelogs to pick another.
  let { server, check, file = null, onClose, onDone = () => {}, openHistory = null, onOtherVersion = null } = $props();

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
        ? `The author hasn't published a server pack for ${target.name} yet, so Hopper can't update this server from it. Pick another version.`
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
  // Keep changes (the default) or a clean update (every pack mod and file
  // becomes the pack's): this server's own last choice, else the default.
  let clean = $state(false);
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
  /** An update that failed: the comparison and the picks stay, so it can be tried again. */
  let updateErr = $state('');
  /** How the update ended, for the screen after it. */
  let result = $state(null);
  let peek = $state(null);
  // After a clean update: the server's edits it replaced, to put back.
  let ticked = $state(new Set());
  let putting = $state(false);
  let putNote = $state(null);
  let moreOpen = $state(false);
  let keptOpen = $state(false);
  /** The window was closed (the page changed) while the update ran. */
  let closed = false;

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
      // Always compared: a clean update lists the server's edits from it, and
      // switching Clean / Keep only resets the picks, never the comparison.
      job = (await post(`${base}/pack/plan`, { file: fileId, compare: true })).job;
      if (jobId !== mine) return post(`/jobs/${job}/cancel`).catch(() => {});
      jobId = job;
      const r = await followJob(job, (st) => jobId === job && (status = st));
      if (jobId !== job) return;
      plan = r;
      defaults(r);
    } catch (e) {
      // Another comparison took over (or the window closed): not this one's error.
      if (jobId !== mine && jobId !== job) return;
      planErr = e.message;
    }
    jobId = null;
    status = null;
  }

  function setClean(on) {
    if (clean === on || applying) return;
    clean = on;
    api('/settings/pack-switch', { method: 'PUT', body: { server: server.id, clean: on } }).catch((e) => say(e.message, true));
    updateErr = '';
    section = null;
    // The same comparison serves both kinds: only the picks start over.
    if (plan) defaults(plan);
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
    closed = true;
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
  // The server pack the server came from is unknown: the server's edits
  // can't be told from the pack's, so every differing file is listed, and
  // nothing is called an edit.
  const unknown = $derived(!!plan && !plan.base_known);
  const actionOf = $derived(new Map(files.map((f) => [f.rel, f.action])));
  // A clean update also takes the pack's copy of files only the server
  // edited (KeepYours) and of merged ones; a file the pack dropped goes.
  // A merge nobody picked is written merged.
  const written = $derived(files.filter((f) => ['Add', 'Update', 'Merge'].includes(f.action) || (['Conflict', 'KeepYours'].includes(f.action) && take.has(f.rel))));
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
    } else if (!p.base_known) {
      // Nobody knows who changed these: they stay the server's unless picked.
      take = new Set();
      defaultTake = new Set();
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

  /** What a pick for a section or folder gives `rel`: true takes the pack's. */
  function pickFor(rel, p) {
    if (p === 'mine') return false;
    // Without a base, the server's own settings (server.properties…) stay.
    if (p === 'pack') return !(unknown && keepLocal.has(rel));
    return defaultTake.has(rel);
  }
  /** The first of `picks` every file of `rels` has now; -1 while they're mixed. */
  const picked = (rels, picks) => picks.findIndex((p) => rels.every((r) => take.has(r) === pickFor(r, p)));
  function pickAll(rels, p) {
    const s = new Set(take);
    for (const r of rels) pickFor(r, p) ? s.add(r) : s.delete(r);
    take = s;
  }
  const settingsPicks = $derived(unknown ? [['mine', "Server's"], ['pack', "Pack's"]] : [['suggested', 'Suggested'], ['mine', "Server's"], ['pack', "Pack's"]]);

  // Every row that takes a pick, in the order shown, so a pick dragged
  // down the rows reaches the folders and files alike.
  const pickRows = $derived.by(() => {
    const out = settingsRels.map((r) => ({ key: r, rels: [r] }));
    for (const g of groups) {
      out.push({ key: `folder:${g.key}`, rels: g.rels });
      if (openFolders.has(g.key)) out.push(...g.rels.map((r) => ({ key: r, rels: [r] })));
    }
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
    if (!plan) return '';
    // Left over in a clean update: the server's own settings (server.properties…).
    if (clean) return `${edited.length ? `${edited.length} the server's · the rest the pack's` : "all the pack's"} · undo from History`;
    const pack = conflicts.filter((r) => take.has(r)).length;
    const mine = conflicts.length - pack;
    if (!mine) return "all the pack's";
    return pack ? `${mine} the server's · the rest the pack's` : "all the server's";
  });

  /** "Astral Sorcery, Better Compatibility Checker and 4 more". */
  const nameList = (names, shown = 2) => {
    const head = names.slice(0, shown);
    const rest = names.length - head.length;
    if (!rest) return head.length > 1 ? `${head.slice(0, -1).join(', ')} and ${head[head.length - 1]}` : head[0] || '';
    return `${head.join(', ')} and ${rest} more`;
  };
  const labelOf = (rel) => plan?.owners?.[rel]?.name || nameOf(rel);
  /** The server's edits a clean update replaces or removes, as the panel counts them (not a file a mod only wrote out again). */
  const replacedRels = $derived(clean ? plan?.clean_replaced || [] : []);
  /** Of those, the files the new pack no longer has: removed, not replaced. */
  const removedEdited = $derived(replacedRels.filter((r) => actionOf.get(r) === 'KeepDropped'));
  /** From the screen's versions: "8.5 → 8.7". */
  const fromTo = $derived(shortVersions(pack.current.name, target?.name || ''));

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
  // A merge a clean update takes the pack's copy of is a replaced file.
  const isMerged = (f) => f.action === 'Merge' && !take.has(f.rel);
  const mergedN = $derived(written.filter(isMerged).length);
  const filesText = $derived(
    !written.length ? 'No server pack files change'
      : !plan?.base_known ? `${plural(written.length, 'server pack file')} written: ${written.length - newN} replaced, ${newN} new`
        : mergedN ? `${plural(written.length, 'server pack file')} updated (${newN} new, ${mergedN} merged)`
          : `${plural(written.length, 'server pack file')} updated (${newN} new)`,
  );
  const fileRows = $derived(
    written
      .filter((f) => (filter === 1 ? f.action !== 'Add' : filter === 2 ? f.action === 'Add' : true))
      .map((f) => ({ rel: f.rel, chip: f.action === 'Add' ? ['New', 'running'] : isMerged(f) ? ['Merged', 'lan'] : ['Replaced', 'acc'], diff: f.action !== 'Add' })),
  );
  // Dropped by the pack: unedited ones always, edited ones when a clean update takes them (removed, not replaced).
  const gone = $derived(files.filter((f) => f.action === 'Remove' || (f.action === 'KeepDropped' && take.has(f.rel))).map((f) => ({ rel: f.rel, chip: ['Removed', 'crashed'], diff: false })));
  const goneEdited = $derived(gone.filter((g) => actionOf.get(g.rel) === 'KeepDropped').length);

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
  // Files the update leaves as the server has them (in a clean update: only the server's own settings, server.properties…).
  const edited = $derived(files.filter((f) => ['KeepYours', 'KeepDropped', 'Conflict'].includes(f.action) && !take.has(f.rel)).map((f) => ({ rel: f.rel, chip: ['Kept', ''], diff: f.action !== 'KeepDropped' })));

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
  // Runs in this window: it shows how far the update got, then how it
  // ended. A failed update keeps the comparison and the picks, so it can be
  // tried again (the panel keeps the plan until an update with it went through).
  async function update() {
    updateErr = '';
    applying = { detail: 'Starting', progress: null };
    const id = server.id, name = server.name;
    const to = target?.name || plan?.server_pack || '';
    const mode = clean ? 'clean' : 'keep';
    // The server's edits that stay (keep changes), for the screen after it.
    const stayed = conflicts.filter((r) => !take.has(r));
    let job;
    try {
      ({ job } = await post(`${base}/pack/apply`, { plan_id: plan.plan, take: [...take], keep: [...keep], reset_versions: resetVersions }));
    } catch (e) {
      applying = null;
      updateErr = kept(e.message);
      // The panel no longer has the comparison (it restarted): make it again.
      if (/comparison is gone/i.test(e.message)) prepare().then(() => (updateErr = 'The comparison was made again: check your picks, then update.'));
      return;
    }
    packJobs.byId = { ...packJobs.byId, [id]: { to, detail: 'Starting', progress: null } };
    const finish = () => {
      const { [id]: _, ...rest } = packJobs.byId;
      packJobs.byId = rest;
    };
    try {
      const r = await followJob(job, (st) => {
        if (!closed) applying = { detail: st.detail, progress: st.progress };
        if (packJobs.byId[id]) packJobs.byId = { ...packJobs.byId, [id]: { to, detail: st.detail, progress: st.progress } };
      });
      finish();
      applying = null;
      result = { ...r, mode, stayed, replaced: r.replaced || [], unknown };
      onDone();
      // The page changed while it ran: a toast says how it ended.
      if (closed) say(`${r.headline || `${name} updated to ${r.version}`}. ${String(r.summary || '').replace(/\.$/, '')}.`);
    } catch (e) {
      finish();
      applying = null;
      if (closed) say(`${name} didn't update: ${e.message}`, true);
      else updateErr = kept(e.message);
    }
  }
  /** A failed update says why, and that nothing picked is lost. */
  const kept = (why) => `${why.replace(/\.?$/, '.')} Your picks are kept: you can try again.`;

  // ---- after a clean update: the server's edits it replaced, to put back ----
  const putRows = $derived(result?.replaced || []);
  const putRemoved = $derived(putRows.filter((f) => f.removed).length);
  /** The heading over the files to put back, worded as what happened to them. */
  const putHeading = $derived(
    result?.unknown ? "Files that differed from the pack's"
      : putRemoved === putRows.length ? "The server's edits that were removed"
        : putRemoved ? "The server's edits that were replaced or removed"
          : "The server's edits that were replaced",
  );
  const shownPut = $derived(moreOpen ? putRows : putRows.slice(0, 2));
  // Drag across the tick boxes to tick (or untick) several.
  function tickDown(e, rel, ix) {
    const on = !ticked.has(rel);
    startPick(e, { list: 'putback', kind: 'tick', ix, on, selected: ticked, keyAt: (i) => putRows[i]?.rel ?? null, onTick: (t) => (ticked = t), label: tickLabel(on) });
  }
  function tickClick(rel, e) {
    if (clickSwallowed()) return e.preventDefault();
    const t = new Set(ticked);
    t.has(rel) ? t.delete(rel) : t.add(rel);
    ticked = t;
  }
  async function putBack() {
    if (putting || !ticked.size) return;
    putting = true;
    putNote = null;
    try {
      const r = await post(`${base}/pack/put-back`, { stamp: result.stamp, files: putRows.filter((f) => ticked.has(f.rel)) });
      const back = new Set(r.restored);
      // What came back leaves the list; the rest stays, to try again or leave.
      result = { ...result, replaced: putRows.filter((f) => !back.has(f.rel)) };
      ticked = new Set([...ticked].filter((rel) => !back.has(rel)));
      putNote = r;
    } catch (e) {
      putNote = { error: e.message };
    } finally {
      putting = false;
    }
  }

  // The window is as tall as its content on the screens after the update and
  // while Changes has only a loading, error or no-server-pack message; the
  // comparison itself (and the update running over it) keeps the full height,
  // so nothing jumps while it works.
  const compact = $derived(!!result || (tab === 1 && !plan));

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

<!-- The owning mod's icon opens its page; a file no mod owns gets a plain file icon in the same slot, so every name lines up. -->
{#snippet ownerIcon(rel)}
  {@const owner = plan.owners?.[rel]}
  {#if owner && owner.project && owner.project !== '0'}
    <button class="oi" title="Open {owner.name}" onclick={() => openPeek(owner.project)}>{#if owner.icon}<img src={owner.icon} alt="" width="20" height="20" loading="lazy" />{:else}<span class="ph"></span>{/if}</button>
  {:else if owner}
    <span class="oi" title={owner.name}>{#if owner.icon}<img src={owner.icon} alt="" width="20" height="20" loading="lazy" />{:else}<span class="ph"></span>{/if}</span>
  {:else}
    <span class="oi none" aria-hidden="true"><FileText size={14} /></span>
  {/if}
{/snippet}

<!-- A file the update replaced or kept: its mod's icon, name and file (and its lines, while the comparison is there). -->
{#snippet editRow(rel, lines)}
  <div class="cf" role="presentation">
    <div class="row row-hover fline">
      {@render ownerIcon(rel)}
      <span class="ell small nm" title={rel}>{labelOf(rel)}</span>
      <span class="ell tiny muted grow" title={rel}>{fileOf(rel)}</span>
      {#if actionOf.get(rel) === 'KeepDropped'}<span class="chip crashed xs" title="The new pack doesn't have this file, so the update removes it.">Removed</span>{/if}
      {#if lines}<button class="btn sm ghost" onclick={() => toggleDiff(rel)}>{diffs[rel] !== undefined ? 'Hide lines' : 'Lines'}</button>{/if}
    </div>
    {#if lines && diffs[rel] !== undefined}{@render diffBlock(diffs[rel])}{/if}
  </div>
{/snippet}

<!-- A replaced (or removed) file to put back: ticked to bring the server's copy back. -->
{#snippet putRow(rel, ix, removed)}
  <label class="pb row row-hover" data-pick-ix={ix}>
    <input type="checkbox" aria-label="Put back {labelOf(rel)}" checked={ticked.has(rel)} disabled={putting} onpointerdown={(e) => tickDown(e, rel, ix)} onclick={(e) => tickClick(rel, e)} />
    {@render ownerIcon(rel)}
    <span class="ell small nm" title={rel}>{labelOf(rel)}</span>
    <span class="ell tiny muted grow" title={rel}>{fileOf(rel)}</span>
    {#if removed}<span class="chip crashed xs" title="The new pack doesn't have this file, so the update removed it.">Removed</span>{/if}
  </label>
{/snippet}

<!-- One file to pick for: its mod and name (settings), or its name as words and its file or folder (pack content). -->
{#snippet fileRow(rel, where)}
  {@const theirs = take.has(rel)}
  {@const owner = plan.owners?.[rel]}
  {@const ix = pickIx.get(rel)}
  {@const fixed = unknown && keepLocal.has(rel)}
  <div class="cf" role="presentation" data-pick-ix={ix} onpointerenter={(e) => paintOver(e, 'conflicts', ix, paintAt)}>
    <div class="row row-hover fline">
      {@render ownerIcon(rel)}
      <span class="ell small nm" title={rel}>{where === 'settings' && owner ? owner.name : nameOf(rel)}</span>
      <span class="ell tiny muted grow" title={rel}>{fileOf(rel)}</span>
      <button class="btn sm ghost" onclick={() => toggleDiff(rel)}>{diffs[rel] !== undefined ? 'Hide lines' : 'Lines'}</button>
      {#if fixed}<span class="chip xs">Always the server's</span>
      {:else}
        <div class="seg xs">
          <button class:on={!theirs} onpointerdown={(e) => paintDown(e, 'conflicts', ix, 0, paintAt)} onclick={() => setTake(rel, false)}>Server's</button>
          <button class:on={theirs} onpointerdown={(e) => paintDown(e, 'conflicts', ix, 1, paintAt)} onclick={() => setTake(rel, true)}>Pack's</button>
        </div>
      {/if}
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
    <div class="box popover col" class:full={!compact}>
      <h3 class="row">
        {#if pack.icon}<img class="pi" src={pack.icon} alt="" width="22" height="22" />{:else}<Package size={16} />{/if}
        <span class="ell">{result ? `${server.name} is on ${fromTo[1]}` : `Update ${server.name}`}</span><span class="sp"></span>
        <button class="btn sm ghost icon" title="Close" disabled={!!applying} onclick={close}><X size={14} /></button>
      </h3>
      <div class="small subtle row wrap cap">
        {#if result}<span>Updated from the server pack.{alive ? '' : ' The server is still stopped.'}</span>{:else}<span class="ell">{fromTo[0]}  →  {fromTo[1]}</span>{/if}
        {#if onOtherVersion && !result}<button class="link tiny" disabled={!!applying} onclick={onOtherVersion}>Other version…</button>{/if}
        {#if !result}
          <span class="sp"></span>
          <div class="seg" role="tablist" aria-label="How the update treats the server's changes">
            <button role="tab" aria-selected={clean} class:on={clean} disabled={!!applying} onclick={() => setClean(true)}>Clean update</button>
            <button role="tab" aria-selected={!clean} class:on={!clean} disabled={!!applying} onclick={() => setClean(false)}>Keep changes</button>
          </div>
        {/if}
      </div>

      {#if result}
        <div class="scroll col">
          {#if result.mode === 'clean'}
            {#if putRows.length}
              <div class="col g0" data-pick-list="putback">
                <div class="row shead">
                  <b class="small">{putHeading}</b><span class="chip xs">{putRows.length}</span>
                  <span class="tiny muted">Tick the ones to put back</span>
                </div>
                {#each shownPut as f, ix (f.rel)}{@render putRow(f.rel, ix, f.removed)}{/each}
                {#if putRows.length > shownPut.length}<button class="lh small more" onclick={() => (moreOpen = true)}><Caret size={13} />{putRows.length - shownPut.length} more</button>{/if}
              </div>
            {:else if !putNote}
              <div class="small row"><Check size={14} class="greent" /><span>{result.unknown ? "None of the server's files differed from the pack's." : "None of the server's own files were edited, so nothing was replaced."}</span></div>
            {/if}
            {#if putNote}
              <div class="col g2 note">
                {#if putNote.error}<div class="small redt row"><TriangleAlert size={14} /><span>{putNote.error}</span></div>{/if}
                {#if putNote.restored?.length}<div class="small row"><Check size={14} class="greent" /><span>{plural(putNote.restored.length, 'file')} put back: {nameList(putNote.restored.map(labelOf), 3)}.{putNote.restart_needed ? ' Restart the server to use them.' : ''}</span></div>{/if}
                {#if putNote.changed?.length}<div class="small row warn"><TriangleAlert size={14} /><span>{nameList(putNote.changed.map(labelOf), 3)} {putNote.changed.length === 1 ? 'was' : 'were'} edited again after the update, so {putNote.changed.length === 1 ? 'it stays' : 'they stay'} as {putNote.changed.length === 1 ? 'it is' : 'they are'}. The server's copy from before the update is in History.</span></div>{/if}
                {#if putNote.appeared?.length}<div class="small row warn"><TriangleAlert size={14} /><span>Something new is now where {nameList(putNote.appeared.map(labelOf), 3)} {putNote.appeared.length === 1 ? 'was' : 'were'}, so {putNote.appeared.length === 1 ? 'it stays' : 'they stay'} as {putNote.appeared.length === 1 ? 'it is' : 'they are'}. The server's copy from before the update is in History.</span></div>{/if}
                {#if putNote.missing?.length}<div class="small row warn"><TriangleAlert size={14} /><span>History no longer has the older copy of {nameList(putNote.missing.map(labelOf), 3)}.</span></div>{/if}
                {#each putNote.failed || [] as f (f.rel)}<div class="small redt row"><TriangleAlert size={14} /><span>{labelOf(f.rel)} couldn't be put back: {f.error}</span></div>{/each}
              </div>
            {/if}
          {:else if result.stayed.length}
            {#snippet keptBody()}<span class="col"><span>{plural(result.stayed.length, 'file')} stayed the server's</span><span class="tiny muted">{nameList(result.stayed.map(fileOf))}</span></span>{/snippet}
            {@render sumRow(Check, 'green', keptOpen, () => (keptOpen = !keptOpen), keptBody)}
            {#if keptOpen}<div class="area">{#each result.stayed.slice(0, LIST_CAP) as rel (rel)}{@render editRow(rel, false)}{/each}</div>{/if}
          {:else}
            <div class="small row"><Check size={14} class="greent" /><span>Every file that differed is now the pack's.</span></div>
          {/if}
          <div class="small row players"><TriangleAlert size={14} class="goldt" /><span>Players need {fromTo[1]} to join. Friends synced in Hopper get it by themselves.</span></div>
        </div>
        <div class="foot">
          <span class="after small ell muted">{#if result.mode === 'clean' && putRows.length}Also in {#if openHistory}<button class="link tiny" onclick={() => { openHistory(); onClose(); }}>History</button>{:else}History{/if}, any time.{:else}Undo from {#if openHistory}<button class="link tiny" onclick={() => { openHistory(); onClose(); }}>History</button>{:else}History{/if}.{/if}</span>
          {#if result.mode === 'clean' && putRows.length}<button class="btn" disabled={!ticked.size || putting} onclick={putBack}>{putting ? 'Putting back…' : 'Put back ticked'}</button>{/if}
          <button class="btn pri" onclick={onClose}>Close</button>
        </div>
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
              <div class="tiny muted">{!clean ? "The panel reads the old server pack's file list and compares it with the server's files." : 'The panel downloads the new server pack and compares it with the server.'} Nothing changes yet.</div>
            </div>
          {:else if clean}
            <div class="notice col">
              <b class="small">The server takes the pack's files as they are</b>
              <div class="small subtle">{unknown ? "You can put the server's own copies back right after." : 'You can put your own edits back right after.'}</div>
            </div>
            <div class="col g0">
              <div class="h">{removedEdited.length && removedEdited.length === replacedRels.length ? 'Removed' : removedEdited.length ? 'Replaced and removed' : 'Replaced'}</div>
              {#snippet replacedBody()}
                {#if replacedRels.length}
                  <span class="col">
                    <span>{plural(replacedRels.length, 'file')} {unknown ? (replacedRels.length === 1 ? "differs from the pack's" : "differ from the pack's") : 'edited on the server'}</span>
                    <span class="tiny muted">{nameList(replacedRels.map(fileOf))}</span>
                    {#if removedEdited.length}<span class="tiny muted">{removedEdited.length} {removedEdited.length === 1 ? 'is' : 'are'} not in the new pack, so {removedEdited.length === 1 ? 'it goes' : 'they go'} instead of being replaced.</span>{/if}
                  </span>
                {:else}<span class="muted">{unknown ? "None of the server's files differ from the pack's" : "None of the server's files are edited"}</span>{/if}
              {/snippet}
              {@render sumRow(replacedRels.length ? TriangleAlert : Check, replacedRels.length ? 'gold' : 'green', replacedRels.length ? section === 'replaced' : null, () => toggleSection('replaced'), replacedBody)}
              {#if section === 'replaced'}<div class="area">{#each replacedRels.slice(0, LIST_CAP) as rel (rel)}{@render editRow(rel, actionOf.get(rel) !== 'KeepDropped')}{/each}{#if replacedRels.length > LIST_CAP}<div class="tiny muted">…{replacedRels.length - LIST_CAP} more</div>{/if}</div>{/if}
            </div>
          {:else}
            <!-- Keep changes: mods on the server's own versions -->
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

            {#if unknown}
              <div class="infobox row"><TriangleAlert size={15} class="goldt" /><span>Hopper can't tell who changed these, so it lists all {plural(conflicts.length, 'file')} that differ. They stay the server's unless you pick the pack's.</span></div>
            {/if}
            <div class="tiles" class:two={unknown}>
              <div class="tile"><b>{conflicts.length}</b><span class="tiny muted">{unknown ? 'differ from the pack · you pick' : 'changed on the server · you pick'}</span></div>
              {#if !unknown}<div class="tile"><b>{packOnlyN}</b><span class="tiny muted">only the pack changed</span></div>{/if}
              <div class="tile"><b>{mods.length}</b><span class="tiny muted">{mods.length === 1 ? 'mod updates' : 'mods update'}</span></div>
            </div>

            {#if !conflicts.length}
              <div class="small row"><Check size={14} class="greent" /><span>{unknown ? "None of the server's files differ from the pack's." : "None of the server's edits clash with the pack's."}</span></div>
            {:else}
              <div class="picks col" data-pick-list="conflicts">
                {#if settingsRels.length}
                  {@const sel = picked(settingsRels, settingsPicks.map(([k]) => k))}
                  <div class="shead row">
                    <b class="small">{unknown ? "Settings that differ from the pack's" : 'Settings changed on the server'}</b><span class="chip xs">{settingsRels.length}</span>
                    <span class="grow"></span>
                    <div class="seg xs">{#each settingsPicks as [k, label], i (k)}<button class:on={sel === i} onclick={() => pickAll(settingsRels, k)}>{label}</button>{/each}</div>
                  </div>
                  {#each settingsRels as rel (rel)}{@render fileRow(rel, 'settings')}{/each}
                {/if}

                {#if contentRels.length}
                  <div class="shead row">
                    <b class="small">{unknown ? "Pack content that differs" : groups.every((g) => ['ftbquests', 'heracles'].includes(g.key)) ? 'Quests edited on the server' : 'Pack content edited on the server'}</b><span class="chip xs">{contentRels.length}</span>
                    <span class="tiny muted ell grow">{unknown ? "Quests, scripts and default configs" : 'The pack changed these too'}</span>
                  </div>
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
                {/if}
              </div>
            {/if}

            {#if !unknown && packOnlyN}
              <div class="ponly row">
                {#if openPackOnly}<ChevronDown size={13} />{:else}<Caret size={13} />{/if}
                <div class="col grow g2">
                  <span class="small">{plural(packOnlyN, 'file')} only the pack changed</span>
                  <span class="tiny muted">{plan.pack_only_line}. They take the pack's copy.</span>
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

            <div class="infobox row"><Globe size={15} /><span>Hopper Server can't see your own pack. To bring your changes along, start the update from Hopper on your PC.</span></div>
          {/if}

          {#if plan && !why && !planErr && tab === 1}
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
                {#snippet goneBody()}{plural(gone.length, 'file')} the pack dropped{goneEdited ? '' : ', unedited'}: to backups{/snippet}
                {@render sumRow(Archive, 'red', section === 'dropped', () => toggleSection('dropped'), goneBody)}
                {#if section === 'dropped'}<div class="area">{@render tools([])}{@render fileTree(gone)}</div>{/if}
              {/if}
            </div>

            <!-- What stays -->
            <div class="col g0">
              <div class="h">{clean ? 'Stays' : 'What stays'}</div>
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
                {#snippet editedBody()}{clean ? `${plural(edited.length, 'file')} of the server's own settings: kept` : `${edited.length} pack files the server ${unknown ? 'has different' : 'changed'}: kept`}{/snippet}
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
        {#if updateErr && plan}<div class="small redt row failed"><TriangleAlert size={14} /><span>{updateErr}</span></div>{/if}
        <div class="foot">
          <span class="after small ell">{#if afterLine}<b>After update</b> <span class="muted">{afterLine}</span>{/if}</span>
          <button class="btn" disabled={!!applying} onclick={close}>Cancel</button>
          <button class="btn pri" disabled={!plan || alive || !!applying} title={alive ? 'Stop the server first' : ''} onclick={update}>
            <ServerCog size={14} />{applying ? 'Updating…' : updateErr && plan ? 'Try again' : 'Update server'}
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
  .box { width: min(780px, calc(100vw - 32px)); max-height: calc(100dvh - var(--dialog-top) - 24px); gap: 10px; padding: 14px; }
  .box.full { height: calc(100dvh - var(--dialog-top) - 24px); }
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
  .notice { border: 1px solid var(--line2); border-radius: var(--radius-lg); padding: 10px 12px; gap: 3px; }
  /* The first text line is 18px tall; the 15px icon is dropped 3px so its ink lines up with that line's ink (measured on screenshots). */
  .infobox { gap: 10px; align-items: flex-start; border: 1px solid var(--line2); border-radius: var(--radius-lg); padding: 9px 12px; font-size: 12.5px; line-height: 18px; color: var(--subtle); }
  .infobox > :global(svg) { flex: none; margin-top: 3px; }
  .note { gap: 4px; }
  .failed { overflow-wrap: anywhere; }
  .pb { gap: 10px; padding: 3px 6px; border-radius: var(--radius); cursor: pointer; }
  .pb input { flex: none; margin: 0; }
  .more { padding-left: 32px; }
  .players { gap: 8px; align-items: flex-start; color: var(--subtle); }
  .players > :global(svg) { margin-top: 2px; }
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
  .tiles.two { grid-template-columns: repeat(2, minmax(0, 1fr)); }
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
  .si.gold { background: var(--gold-dim); color: var(--t-gold); } .si.red { background: var(--red-dim); color: var(--red-text); } .si.green { background: var(--green-dim); color: var(--t-green); }
  .si.mut { background: #ffffff10; color: var(--muted); }
  .sb { flex: 1; min-width: 0; display: flex; align-items: center; gap: 6px; flex-wrap: wrap; font-size: 13px; }
  /* A title with lines under it reads as one row (the mock's), not three blocks 8px apart. */
  .sb > :global(.col) { gap: 1px; }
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
  .foot .btn { justify-content: center; padding: 7px; }
  .icon { padding: 3px 5px; }
  :global(.bluet) { color: var(--t-blue); }
  /* A phone: names get their own line, the pick sits under it, and the footer line wraps above the buttons. */
  @media (max-width: 560px) {
    .fline, .frow, .shead { flex-wrap: wrap; row-gap: 2px; }
    .fline .nm { flex: 1 1 calc(100% - 32px); max-width: none; }
    .fline .grow { margin-left: 28px; flex: 1 1 60px; }
    .frow .fopen { flex: 1 1 100%; }
    .shead .seg { margin-left: auto; }
    .foot { flex-wrap: wrap; row-gap: 8px; }
    .after { flex: 1 0 100%; white-space: normal; overflow: visible; }
    .foot > .btn { flex: 1; min-width: 0; }
  }
  :global(.goldt) { color: var(--t-gold); flex: none; }
  :global(.greent) { color: var(--t-green); flex: none; }
</style>
