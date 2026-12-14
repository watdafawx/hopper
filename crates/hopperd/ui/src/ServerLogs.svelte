<script>
  // A server's Logs & crashes tab, as desktop's (an instance's and a
  // server's are the same there): its crash reports, newest first with
  // Hopper's one-line verdict (the same failure again and its follow-up
  // reports fold under one row), and the picked one read like the
  // crash card (ServerCrash with `given`, with its fixes for the newest); then latest.log and debug.log,
  // followed while the server runs (LogText).
  import { FileWarning, RefreshCw, FileText, Share2, ChevronRight, Trash2 } from '@lucide/svelte';
  import { api, post } from './lib/api.js';
  import { exactLabel, fullDate, plural, whenLabel } from './lib/worlds.js';
  import { bytes } from './lib/format.js';
  import { confirmIt } from './lib/dialog.svelte.js';
  import { say } from './lib/toast.svelte.js';
  import ServerCrash from './ServerCrash.svelte';
  import { crashesChanged } from './lib/crashseen.svelte.js';
  import LogText from './LogText.svelte';
  import ModPeek from './ModPeek.svelte';
  import ProjectPeek from './lib/ProjectPeek.svelte';
  import SelectionBar from './lib/SelectionBar.svelte';
  import { Selection } from './lib/selection.svelte.js';

  /** sub: 'crashes' | 'latest' | 'debug'; go(sub) changes it. */
  import { canShareLog } from './lib/nodes.js';
  let { server, sub = 'crashes', go, onShare, openFile, openMods } = $props();

  const SUBS = [
    ['crashes', 'Crash reports'],
    ['latest', 'latest.log'],
    ['debug', 'debug.log'],
    ['older', 'Older logs'],
  ];
  // "See why" opens on the report the crash notice describes (sub is its path).
  const want = $derived(sub.startsWith('crash-reports/') ? sub : '');
  const view = $derived(SUBS.some(([k]) => k === sub) ? sub : 'crashes');
  const base = $derived(`/servers/${encodeURIComponent(server.id)}`);

  let list = $state(null);
  let listErr = $state('');
  let picked = $state('');
  let read = $state(null);
  let readErr = $state('');
  let peek = $state(null);
  // A mod the server doesn't have (a crash says it needs it): its site page.
  let projectPeek = $state(null);

  // The panel works out a few verdicts per ask; ask again until done.
  let more = 0;
  // The reports of the last list (null before the first), to tell a report that just came.
  let known = null;
  async function loadList() {
    listErr = '';
    clearTimeout(more);
    try {
      const r = await api(`${base}/crashes`);
      list = r.crashes || [];
      // The newest row shows: when nothing is picked, the pick went, or a report
      // that wasn't in the last list is now on top (a crash just came). Otherwise
      // the player's own pick stays (it is kept by file, not by position).
      const top = list.find((c) => !c.lead)?.path || '';
      const arrived = known && top && !known.has(top);
      if (arrived || !list.some((c) => c.path === picked)) picked = (list.some((c) => c.path === want) ? want : '') || top;
      // "See why" on an old crash: its row shows.
      const wanted = want && picked === want && list.find((c) => c.path === want);
      if (wanted && lastOf(wanted) < cutoff) agedOpen = true;
      known = new Set(list.map((c) => c.path));
      sel.retain(list.map((c) => c.path));
      if (picked && !sel.has(picked) && !sel.many) sel.setOne(picked);
      if (r.pending && view === 'crashes') more = setTimeout(loadList, 200);
    } catch (e) {
      list = list || [];
      listErr = e.message;
    }
  }

  // Only the report picked last shows (picking fast).
  let seq = 0;
  async function loadRead(p) {
    const n = ++seq;
    read = null;
    readErr = '';
    if (!p) return;
    try {
      const r = await api(`${base}/crashes/read?path=${encodeURIComponent(p)}`);
      // An empty reply still ends the wait: the "couldn't read" card shows.
      if (n === seq) read = r || { crash: null, report: p };
    } catch (e) {
      if (n === seq) readErr = e?.message || "Hopper couldn't read this report.";
    }
  }

  $effect(() => () => clearTimeout(more));

  // Looked at again when the server stops or crashes (a new report).
  const settled = $derived(server.state === 'crashed' || server.state === 'stopped');
  $effect(() => {
    settled;
    if (view === 'crashes') loadList();
  });
  $effect(() => {
    loadRead(picked);
  });

  const fileOf = (p) => p.split('/').pop();

  // ---- delete: one plain confirm, files go to the server's trash --------
  async function removeFiles(paths, title, body) {
    if (!(await confirmIt(title, { body, ok: 'Delete', danger: true }))) return;
    try {
      const r = await post(`${base}/logs/delete`, { paths });
      say(r.deleted === 1 ? 'Deleted 1 file. It is in the trash (Files › Trash).' : `Deleted ${r.deleted} files. They are in the trash (Files › Trash).`);
      await afterDelete();
    } catch (e) {
      say(e.message, true);
    }
  }
  async function clearAll(what, n) {
    const crashes = what === 'crashes';
    if (!n) return;
    const title = crashes ? `Delete all ${n} crash reports?` : `Delete ${n} older logs?`;
    const body = `${crashes ? 'They' : 'They (not latest.log or debug.log)'} go to the server's trash (Files › Trash), where you can get them back.`;
    if (!(await confirmIt(title, { body, ok: 'Delete', danger: true }))) return;
    try {
      const r = await post(`${base}/logs/clear`, { what });
      say(`Deleted ${plural(r.deleted, 'file')}. They are in the trash (Files › Trash).`);
      await afterDelete();
    } catch (e) {
      say(e.message, true);
    }
  }
  async function afterDelete() {
    picked = '';
    sel.clear();
    oldSel.clear();
    // The server's crash notice reads again: it goes with its reports.
    crashesChanged(server.id);
    await loadList();
    await loadOld();
  }
  // A row takes what folds under it (follow-ups, earlier times) with it.
  const groupOf = (c) => [c.path, ...(c.group || [])];
  function delReport(c) {
    const g = groupOf(c);
    removeFiles(g, g.length > 1 ? `Delete these ${g.length} crash reports?` : 'Delete this crash report?', g.length > 1 ? "They are the report and the ones folded under it; they go to the server's trash (Files › Trash), where you can get them back." : "It goes to the server's trash (Files › Trash), where you can get it back.");
  }
  const delLog = (f) => delLogs([f.path]);
  function delLogs(paths) {
    if (!paths.length) return;
    if (paths.length === 1) return removeFiles(paths, 'Delete this log?', `${fileOf(paths[0])} goes to the server's trash (Files › Trash), where you can get it back.`);
    removeFiles(paths, `Delete these ${paths.length} logs?`, "They go to the server's trash (Files › Trash), where you can get them back.");
  }

  // ---- picking several (Ctrl / Shift, as a file explorer; lib/selection) ----
  // The reports picked; with one, it is the one shown.
  const sel = new Selection();
  const order = $derived([...recentRows, ...(agedOpen ? agedRows : [])].map((c) => c.path));
  /** The picked reports with their follow-ups, each once, in list order. */
  const pickedGroups = (paths) => [...new Set(paths.flatMap((p) => {
    const c = list?.find((x) => x.path === p);
    return c ? groupOf(c) : [p];
  }))];
  /** Deletes the picked reports (Delete key, the bar, a right-click on a picked row). */
  function delPicked() {
    const g = pickedGroups(sel.inOrder(order));
    if (!sel.many) {
      const c = list?.find((x) => x.path === g[0]);
      return c && delReport(c);
    }
    removeFiles(g, `Delete these ${g.length} crash reports?`, "They (with the reports folded under the ones picked) go to the server's trash (Files › Trash), where you can get them back.");
  }
  function repClick(c, e) {
    if (sel.click(c.path, e, order)) picked = c.path;
  }
  function crashKey(e) {
    const act = sel.onKey(e, order, { el: e.currentTarget, onMove: (k) => (picked = k), onDelete: delPicked });
    // Esc back to one: that one is shown.
    if (act === 'changed' && sel.size === 1 && sel.cursor && sel.has(sel.cursor)) picked = sel.cursor;
  }
  // The bar's clear: back to the report shown.
  const clearPicked = () => (picked ? sel.setOne(picked) : sel.clear());

  // The older logs picked.
  const oldSel = new Selection();
  const oldOrder = $derived((old || []).map((f) => f.path));
  const oldKey = (e) => oldSel.onKey(e, oldOrder, { el: e.currentTarget, onDelete: delLogs });

  let old = $state(null);
  async function loadOld() {
    try {
      const r = await api(`${base}/logs`);
      old = (r.logs || []).filter((f) => !f.crash && !f.busy && f.path !== 'logs/latest.log' && f.path !== 'logs/debug.log').sort((a, b) => b.modified - a.modified);
      oldSel.retain(old.map((f) => f.path));
    } catch (e) {
      old = old || [];
    }
  }
  $effect(() => {
    if (view === 'older') loadOld();
  });

  // Folded reports (follow-ups, earlier times of the same failure) show
  // under their row only when it is open, or one of them is the picked one.
  let opened = $state({});
  const rows = $derived(
    (list || []).filter((c) => !c.lead || picked === c.path || opened[c.lead]),
  );
  const pickedRow = $derived(list?.find((c) => c.path === picked));
  // The card's "4 times since 03:49": the row's, or the row it folds under.
  const timesOf = (c) => {
    const row = c?.lead ? list?.find((x) => x.path === c.lead) : c;
    return row?.times > 1 ? { n: row.times, first: row.first } : null;
  };
  const toggle = (p) => (opened = { ...opened, [p]: !opened[p] });
  // Crashes whose last time is over a week ago fold away under "Older
  // crashes" at the bottom (display only: nothing is deleted).
  const WEEK = 7 * 86400;
  const cutoff = $derived.by(() => (list, Date.now() / 1000 - WEEK));
  const lastOf = (c) => (c.lead ? list?.find((x) => x.path === c.lead)?.modified : c.modified) || 0;
  const recentRows = $derived(rows.filter((c) => lastOf(c) >= cutoff));
  const agedRows = $derived(rows.filter((c) => lastOf(c) < cutoff));
  const agedN = $derived(agedRows.filter((c) => !c.lead).length);
  let agedOpen = $state(false);
  // "This week · 3 crashes": reports of the last 7 days, follow-ups aside.
  const weekN = $derived((list || []).filter((c) => !c.follow_up && c.modified >= cutoff).length);
  // The newest crash's row says so.
  const latest = $derived(list?.find((c) => !c.lead)?.path || '');
  // A row's title and how sure (the panel's `row`: "likely X" reads "X" with
  // a Probably chip, as desktop's list).
  const titleOf = (c) => (c.follow_up ? c.title : c.row?.title || c.verdict || fileOf(c.path));
  const sureOf = (c) => (c.follow_up || c.lead ? null : c.row?.certainty || null);
</script>

<!-- One crash row: the verdict (with "Latest" on the newest), then its time
     and a few words ("after updating Large Meals", "happened 3 times"). -->
{#snippet repRow(c)}
  {@const on = sel.many ? sel.has(c.path) : picked === c.path}
  <div class="repw" role="presentation" oncontextmenu={(e) => { e.preventDefault(); sel.many && sel.has(c.path) ? delPicked() : delReport(c); }}>
    <button class="rep row-hover" class:fu={c.lead} class:row-sel={on} role="option" aria-selected={on} data-sel-key={c.path} title={c.path} onclick={(e) => repClick(c, e)}>
      <span class="top">
        <span class="small v" title={titleOf(c)} class:muted={!c.verdict || c.lead}>{titleOf(c)}</span>
        {#if c.path === latest}<span class="chip acc">Latest</span>{/if}
      </span>
      <span class="meta">
        <span class="tiny muted" title={fullDate(c.modified)}>{whenLabel(c.modified)}{#if c.times > 1}{` · happened ${c.times} times`}{:else if c.context}{` · ${c.context}`}{/if}</span>
        {#if sureOf(c)}<span class="chip sure {sureOf(c).toLowerCase()}">{c.row.word}</span>{/if}
      </span>
    </button>
    <button class="btn sm ghost icon del" title={c.group?.length ? 'Delete this report and the ones folded under it' : 'Delete this report'} onclick={() => delReport(c)}><Trash2 size={13} /></button>
  </div>
  {#if c.fold}
    <button class="fold row-hover" aria-expanded={!!opened[c.path]} onclick={() => toggle(c.path)}>
      <ChevronRight size={12} class={opened[c.path] ? 'open' : ''} />
      <span class="tiny muted">{opened[c.path] ? 'Hide them' : c.fold}</span>
    </button>
  {/if}
{/snippet}

<div class="logs">
  <div class="utabs sub" role="tablist" aria-label="Crashes and logs">
    {#each SUBS as [k, label] (k)}
      <button role="tab" aria-selected={view === k} class:tab-sel={view === k} onclick={() => go(k)}>{label}</button>
    {/each}
  </div>

  {#if view === 'crashes'}
    <div class="split">
      <div class="list" role="listbox" tabindex="-1" aria-multiselectable="true" aria-label="Crash reports" onkeydown={crashKey}>
        <div class="row lh"><b>This week · {weekN === 1 ? '1 crash' : `${weekN} crashes`}</b><span class="sp"></span><button class="btn sm ghost" title="Deletes every crash report of this server" disabled={!list?.length} onclick={() => clearAll('crashes', list.length)}><Trash2 size={13} />Clear all</button><button class="btn sm ghost icon" title="Look again" onclick={loadList}><RefreshCw size={13} /></button></div>
        {#if listErr}<div class="small err">{listErr}</div>{/if}
        {#if list === null}
          {#each [0, 1, 2] as k (k)}<div class="skel"><i></i></div>{/each}
        {:else if !list.length}
          <div class="empty-state"><div class="es-ic"><FileWarning size={18} /></div><b>No crash reports</b><p>If the server crashes, its report shows here with what Hopper makes of it.</p></div>
        {:else}
          {#each recentRows as c (c.path)}{@render repRow(c)}{/each}
          {#if agedN}
            <button class="aged row-hover" aria-expanded={agedOpen} onclick={() => (agedOpen = !agedOpen)}>
              <ChevronRight size={13} class={agedOpen ? 'open' : ''} />
              <span class="small">Older crashes ({agedN})</span>
            </button>
            <div class="tiny muted agednote">Crashes older than 7 days fold away here. They come back up if they happen again.</div>
            {#if agedOpen}{#each agedRows as c (c.path)}{@render repRow(c)}{/each}{/if}
          {/if}
          {#if sel.many}<SelectionBar n={sel.size} onDelete={delPicked} onClear={clearPicked} />{/if}
        {/if}
      </div>
      <div class="read">
        {#if readErr}
          <div class="card col">
            <b class="small">Hopper couldn't read this report</b>
            <p class="tiny err">{readErr}</p>
            <div class="row acts">
              <button class="btn sm" onclick={() => loadRead(picked)}><RefreshCw size={13} />Try again</button>
              {#if picked}<button class="btn sm" onclick={() => openFile(picked)}><FileText size={13} />Open report</button>{/if}
            </div>
          </div>
        {:else if picked && !read}
          <div class="muted small row"><span class="spinner"></span>Reading the report…</div>
        {:else if read?.crash}
          <!-- A report the card can't draw still gets a card, never an empty side. -->
          <svelte:boundary onerror={(e) => console.error('crash card', e)}>
            <div class="cardw"><ServerCrash {server} given={read} times={timesOf(pickedRow)} fixes={picked === list?.[0]?.path && settled} onPeek={(m) => ((projectPeek = null), (peek = m))} onProject={(p) => ((peek = null), (projectPeek = p))} {onShare} {openFile} /></div>
            {#snippet failed(error)}
              <div class="card col">
                <b class="small">Hopper couldn't show this report</b>
                <p class="tiny muted">Drawing what it found went wrong ({error?.message || 'unknown error'}). Open the report to see what it says.</p>
                <div class="row acts">
                  <button class="btn sm" onclick={() => openFile(read.report)}><FileText size={13} />Open report</button>
                  {#if canShareLog(server)}<button class="btn sm" onclick={() => onShare(read.report)}><Share2 size={13} />Share on mclo.gs</button>{/if}
                </div>
              </div>
            {/snippet}
          </svelte:boundary>
        {:else if read}
          <div class="card col">
            <b class="small">Hopper couldn't read this report</b>
            <p class="tiny muted">It may not be a Minecraft crash report. Open it to see what it says.</p>
            <div class="row acts">
              <button class="btn sm" onclick={() => openFile(read.report)}><FileText size={13} />Open report</button>
              {#if canShareLog(server)}<button class="btn sm" onclick={() => onShare(read.report)}><Share2 size={13} />Share on mclo.gs</button>{/if}
            </div>
          </div>
        {:else if list?.length}
          <div class="muted small">Pick a crash report to see what Hopper makes of it.</div>
        {/if}
      </div>
      {#if peek}<ModPeek {server} mod={peek} onClose={() => (peek = null)} onChanged={() => {}} onUpdate={() => { peek = null; openMods(); }} />{/if}
      {#if projectPeek}<ProjectPeek source={projectPeek.source} id={projectPeek.id} onClose={() => (projectPeek = null)} />{/if}
    </div>
  {:else if view === 'older'}
    <div class="older card col" role="listbox" tabindex="-1" aria-multiselectable="true" aria-label="Older logs" onkeydown={oldKey}>
      <div class="row lh"><b>Older logs</b><span class="sp"></span><button class="btn sm ghost" title="Deletes every older log; latest.log, debug.log and logs still being written stay" disabled={!old?.length} onclick={() => clearAll('logs', old.length)}><Trash2 size={13} />Clear old logs</button></div>
      {#if old === null}
        {#each [0, 1, 2] as k (k)}<div class="skel"><i></i></div>{/each}
      {:else if !old.length}
        <div class="empty-state"><div class="es-ic"><FileText size={18} /></div><b>No older logs</b><p>The server keeps its last start in latest.log. Older ones show up here.</p></div>
      {:else}
        {#each old as f (f.path)}
          {@const on = oldSel.has(f.path)}
          <div class="orow row-hover" class:row-sel={on} role="presentation" oncontextmenu={(e) => { e.preventDefault(); oldSel.many && on ? delLogs(oldSel.inOrder(oldOrder)) : delLog(f); }}>
            <button class="ob" role="option" aria-selected={on} data-sel-key={f.path} onclick={(e) => oldSel.click(f.path, e, oldOrder)}>
              <span class="small grow name">{fileOf(f.path)}</span>
              <span class="tiny muted" title={fullDate(f.modified)}>{exactLabel(f.modified)}</span>
              <span class="tiny muted sz">{bytes(f.size)}</span>
            </button>
            <button class="btn sm ghost icon" title="Delete this log" onclick={() => delLog(f)}><Trash2 size={13} /></button>
          </div>
        {/each}
        {#if oldSel.many}<SelectionBar n={oldSel.size} onDelete={() => delLogs(oldSel.inOrder(oldOrder))} onClear={() => oldSel.clear()} />{/if}
      {/if}
    </div>
  {:else}
    {#key view}<LogText {server} path={view === 'debug' ? 'logs/debug.log' : 'logs/latest.log'} {onShare} {openFile} />{/key}
  {/if}
</div>

<style>
  .logs { flex: 1; min-height: 0; display: flex; flex-direction: column; gap: 10px; }
  .sub { align-self: flex-start; }
  .split { flex: 1; min-height: 0; display: flex; gap: 16px; align-items: stretch; }
  .list { width: 300px; flex: none; display: flex; flex-direction: column; gap: 2px; padding: 0 12px 10px 0; border-right: 1px solid var(--line); max-height: 100%; overflow: auto; }
  .lh { padding: 0 4px 6px; }
  .lh b { font-size: 12px; font-weight: 600; color: var(--muted); }
  .rep { display: flex; flex-direction: column; align-items: flex-start; gap: 4px; padding: 8px 8px 8px 10px; border-radius: var(--radius); text-align: left; color: var(--text); width: 100%; }
  .repw { display: flex; align-items: center; gap: 2px; }
  .repw .del { opacity: 0; flex: none; }
  .repw:hover .del, .repw:focus-within .del { opacity: 1; }
  .older { max-width: 760px; gap: 2px; }
  .orow { display: flex; align-items: center; gap: 12px; padding: 0 8px 0 0; border-radius: var(--radius); }
  .ob { flex: 1; min-width: 0; display: flex; align-items: center; gap: 12px; padding: 4px 0 4px 8px; text-align: left; color: var(--text); user-select: none; }
  .rep { user-select: none; }
  .orow .name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .orow .sz { width: 64px; text-align: right; }
  .grow { flex: 1; min-width: 0; }
  .fu { padding-left: 22px; }
  .fold { display: flex; align-items: center; gap: 4px; padding: 4px 8px 4px 22px; border-radius: var(--radius); width: 100%; color: var(--muted); text-align: left; }
  .fold :global(.open), .aged :global(.open) { transform: rotate(90deg); }
  .top { display: flex; align-items: flex-start; gap: 8px; width: 100%; }
  .top .v { flex: 1; min-width: 0; }
  .top .chip { flex: none; margin-top: 1px; }
  .aged { display: flex; align-items: center; gap: 6px; margin-top: 10px; padding: 6px 8px; border-radius: var(--radius); width: 100%; color: var(--text); text-align: left; font-weight: 600; }
  .agednote { padding: 0 8px 6px 27px; white-space: normal; }
  .v { white-space: normal; overflow-wrap: anywhere; font-weight: 600; color: var(--text); font-size: 13.5px; display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; line-clamp: 2; overflow: hidden; }
  .meta { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .sure.certain { color: var(--ink-green); background: var(--green-dim); }
  .sure.likely { color: var(--ink-gold); background: var(--gold-dim); }
  .v.muted { color: var(--muted); }
  /* The card stands alone ("Open report" shows the report's own text). */
  .read { flex: 1; min-width: 0; min-height: 0; display: flex; flex-direction: column; gap: 12px; overflow: auto; }
  .cardw { flex: none; }
  .col { display: flex; flex-direction: column; gap: 6px; }
  .acts { gap: 6px; flex-wrap: wrap; }
  @media (max-width: 900px) {
    .split { flex-direction: column; overflow: auto; }
    .list { width: auto; max-height: 40vh; border-right: 0; border-bottom: 1px solid var(--line); padding: 0 0 10px; }
    .read { flex: none; overflow: visible; }
  }
</style>
