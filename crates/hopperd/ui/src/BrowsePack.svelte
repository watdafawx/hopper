<script>
  // A project's page, like desktop's Browse detail: icon, "by …" (a link
  // to everything the author made), stats, facts (Minecraft, loaders,
  // where it runs, license), links, screenshots; for a mod or data pack
  // the install card (where it goes and every mod it pulls in); then
  // Description, Versions (each with its changelog), Dependencies and
  // Gallery. A modpack shows which versions have server files and "Make a
  // server from this".
  import { onMount, untrack } from 'svelte';
  import { ArrowLeft, Download, RefreshCw, Clock, ExternalLink, Server, Hammer, Plus, ChevronDown, ChevronRight, ChevronLeft, X, Scale, Check, Monitor, Box, Blocks, Tag, Code, Copy, Bug, BookOpen, MessageCircle, Layers, Images, FileText, CircleCheck, RotateCcw, TriangleAlert, Info } from '@lucide/svelte';
  import { api } from './lib/api.js';
  import { session } from './lib/me.svelte.js';
  import { SITE, TYPES, SIDE, LOADER_NAME, count, ago, date, preset, size, andList, browseHash, store } from './lib/browse.js';
  import BrowseRich from './BrowseRich.svelte';
  import FeaturedTag from './lib/FeaturedTag.svelte';
  import Brand from './lib/Brand.svelte';
  import { say } from './lib/toast.svelte.js';
  import Changelog from './lib/Changelog.svelte';
  import Comments from './lib/Comments.svelte';
  import { commentsLabel, prefetchComments } from './lib/comments.svelte.js';
  import Issues from './lib/Issues.svelte';
  import VersionCard from './lib/VersionCard.svelte';
  import BrowseMenu from './BrowseMenu.svelte';
  import { packQuery, packPage, preloadNow, warm, cancelWarm } from './lib/prefetch.js';

  // `target`: the server mods and data packs install into (Browse's
  // "Install into"); `busy`: what its install of this project is doing.
  // `onBack`: shown as a peek beside a dialog, which closes it; projects
  // opened from it (a dependency, the author's) open in place.
  // `backLabel`: what the back button says when there's no project to go back to.
  // `onCategory(name)`: filters Browse by a category, when `canFilter(name)`.
  let { source, id, type = 'modpacks', target = null, mc = '', loader = '', back = '/browse', busy = '', onMake, onInstall, onBack = null, backLabel = '', onCategory = null, canFilter = null } = $props();

  // The project shown: the one asked for, or one opened from it in a peek.
  let cur = $state(untrack(() => ({ source, id, type })));
  let trail = $state([]); // in a peek: where Back goes, { source, id, type, name }
  const kind = $derived(cur.type);
  const packs = $derived(kind === 'modpacks');
  const T = $derived(TYPES[kind] || TYPES.mods);

  let p = $state(null);
  let error = $state('');
  let tab = $state('description');
  let versions = $state(null);
  let vError = $state('');
  let onlyMatching = $state(untrack(() => !!(mc || loader)));
  let openLog = $state({});
  // The install card's dependency list: the player's own fold, kept across visits; null follows the default.
  let depsOpen = $state(store('install-deps') === 'open' ? true : store('install-deps') === 'closed' ? false : null);
  function toggleDeps(open) {
    depsOpen = !open;
    store('install-deps', depsOpen ? 'open' : 'closed');
  }
  let logs = $state({});
  let viewer = $state(-1);
  let deps = $state(null); // null: loading; [] or the list; { error }
  let plan = $state(null); // 'loading', the plan, { error }, or null
  // What the file needs, with versions, held against the server (read after the plan shows; null until then or when it can't be read).
  let needs = $state(null);
  const problems = $derived(needs?.problems ?? 0);
  const updates = $derived(needs?.updates ?? 0);
  const unchecked = $derived(needs?.unchecked ?? 0);
  const needOf = (id) => needs?.needs.find((n) => n.kind === 'needs' && n.id === String(id));
  const conflicts = $derived(needs?.needs.filter((n) => n.kind === 'conflict') ?? []);
  const toneClass = { ok: 'running', up: 'acc', bad: 'crashed', unk: '' };
  const modsText = (n) => `${n} required mod${n === 1 ? '' : 's'}`;
  let author = $state(null); // 'loading', { name, url, projects }, { error }
  let menu = $state(null); // a listed project's right-click menu: { r, x, y }

  // The compact bar, as on desktop: pinned once the install card (or the
  // header, without one) has scrolled away. The observer fires only when
  // that line is crossed, so scrolling itself costs nothing; the bar lies
  // over the page, so showing it moves nothing.
  let fold = $state(null);
  let tabsEl = $state(null);
  let barEl = $state(null);
  let stuck = $state(false);
  $effect(() => {
    if (!fold) return;
    const io = new IntersectionObserver(([e]) => {
      stuck = !e.isIntersecting && e.boundingClientRect.top < (e.rootBounds?.top ?? 0);
    });
    io.observe(fold);
    return () => io.disconnect();
  });
  function pickTab(t) {
    tab = t;
    // Past the page's own tabs, tuck them under the bar so the new tab
    // reads from its start.
    if (stuck && tabsEl && barEl && tabsEl.getBoundingClientRect().bottom < barEl.getBoundingClientRect().bottom) {
      tabsEl.style.scrollMarginTop = `${barEl.offsetHeight - tabsEl.offsetHeight}px`;
      tabsEl.scrollIntoView({ block: 'start' });
    }
  }

  const filterText = $derived([mc, LOADER_NAME[loader]].filter(Boolean).join(' · '));
  const have = $derived(p?.installed || null);
  const sameFile = (v) => !!have && have.same_project && have.file_id === v.id;
  const newest = $derived(versions?.find((v) => v.type === 'release') || versions?.[0] || null);
  // Same words as Versions and changelogs: a newer file than the installed
  // one updates, an older one rolls back; another loader's or Minecraft
  // version's file switches. CurseForge ids grow with each upload;
  // Modrinth's are hashes, so its files go by date.
  const fitsTarget = (v) =>
    (!mc || v.mc_version === mc) && (!isMods || !loader || !v.loaders.length || v.loaders.some((l) => l.toLowerCase() === loader));
  const age = (v) => {
    if (!have?.same_project || !fitsTarget(v)) return 0;
    if (cur.source !== 'modrinth') return Math.sign(Number(v.id) - Number(have.file_id));
    return v.date > have.date ? 1 : v.date < have.date ? -1 : 0;
  };
  const upTo = $derived(versions?.find((v) => age(v) > 0) || null);
  const fileVerb = (v) => {
    if (!have) return 'Install';
    const a = age(v);
    return a > 0 ? `Update to ${v.version || v.name}` : a < 0 ? `Roll back to ${v.version || v.name}` : 'Switch';
  };
  const isMods = $derived(kind === 'mods');
  const canInstall = $derived(!!target && (!isMods || !!target.loader));
  // Only CurseForge has comments (its website's, desktop's Comments tab).
  const hasComments = $derived(p?.source === 'curseforge' && !!p?.num);
  // The first page is asked for in the background, so the tab is ready and
  // shows its count.
  $effect(() => {
    if (hasComments) prefetchComments(p.num);
  });
  // Its GitHub issues (desktop's Issues tab), when its tracker is on GitHub.
  const issuesRepo = $derived(p?.num ? p?.issues_repo || '' : '');
  const otherSite = $derived(cur.source === 'modrinth' ? 'CurseForge' : 'Modrinth');
  // Desktop's facts: Minecraft (first five, the rest in a tooltip), loaders, where it runs.
  const mcs = $derived(p?.all_versions?.length ? p.all_versions : p?.mc_versions || []);
  // The source link comes named after its git host ("GitHub", "Codeberg"), which gets its logo.
  const LINK_ICON = { Source: Code, Issues: Bug, Wiki: BookOpen, Discord: MessageCircle };
  // Desktop's loader colors (theme::palette).
  const LOADER_COLOR = { neoforge: 'hsl(20 75% 60%)', forge: 'hsl(215 35% 65%)', fabric: 'hsl(38 45% 70%)', quilt: 'hsl(270 55% 70%)' };
  async function copyLink(url) {
    try { await navigator.clipboard.writeText(url); say('Copied the link.'); } catch { say(url); }
  }

  function reset() {
    p = null;
    error = '';
    tab = 'description';
    versions = null;
    vError = '';
    openLog = {};
    logs = {};
    viewer = -1;
    deps = null;
    plan = null;
    author = null;
    menu = null;
  }

  /** The page, from Browse's hover fetch when it's there; `fresh` asks again (after an install). */
  async function load(fresh = false) {
    const my = cur;
    try {
      const r = await packPage(packQuery(my.source, my.id, my.type, target?.id || ''), { fresh });
      if (my !== cur) return;
      p = r;
      loadPlan();
      if (my.type !== 'modpacks') loadDeps();
    } catch (e) {
      if (my === cur) error = e.message;
    }
  }

  async function loadVersions() {
    const my = cur;
    versions = null;
    vError = '';
    const u = new URLSearchParams({ source: my.source, id: my.id, type: my.type });
    if (onlyMatching && mc) u.set('mc', mc);
    if (onlyMatching && loader && my.type === 'mods') u.set('loader', loader);
    try {
      const v = (await api(`/browse/versions?${u}`)).versions;
      if (my === cur) versions = v;
    } catch (e) {
      if (my !== cur) return;
      vError = e.message;
      versions = [];
    }
  }

  /** What installing it into the target also downloads (mods only, like desktop). */
  async function loadPlan() {
    plan = null;
    needs = null;
    if (!isMods || !target?.loader || have || !p) return;
    const my = cur;
    plan = 'loading';
    try {
      const r = await api(`/browse/plan?into=${encodeURIComponent(target.id)}&project=${p.num}`);
      if (my !== cur) return;
      plan = r;
      // The versions come after the plan and never hold the Install button; a failed read leaves the card as it was.
      api(`/browse/needs?into=${encodeURIComponent(target.id)}&project=${p.num}&file=${r.file.id}`)
        .then((n) => { if (my === cur) needs = n; })
        .catch(() => {});
    } catch (e) {
      if (my === cur) plan = { error: e.message };
    }
  }

  async function loadDeps() {
    const my = cur;
    deps = null;
    const u = new URLSearchParams({ project: p.num });
    if (mc) u.set('mc', mc);
    if (loader && isMods) u.set('loader', loader);
    if (target && isMods) u.set('into', target.id);
    try {
      const d = (await api(`/browse/deps?${u}`)).deps;
      if (my === cur) deps = d;
    } catch (e) {
      if (my === cur) deps = { error: e.message };
    }
  }

  async function showAuthor() {
    if (!p?.author) return;
    const my = cur;
    author = 'loading';
    try {
      const r = await api(`/browse/author?project=${p.num}`);
      if (my === cur) author = r;
    } catch (e) {
      if (my === cur) author = { error: e.message };
    }
  }

  async function toggleLog(v) {
    openLog = { ...openLog, [v.id]: !openLog[v.id] };
    // A failed one is asked again when it's opened again.
    if (!openLog[v.id] || v.changelog || (logs[v.id] && !logs[v.id].error)) return;
    const my = cur;
    logs = { ...logs, [v.id]: 'loading' };
    try {
      const log = (await api(`/browse/changelog?id=${encodeURIComponent(my.id)}&file=${encodeURIComponent(v.id)}`)).changelog;
      if (my === cur) logs = { ...logs, [v.id]: log };
    } catch (e) {
      if (my === cur) logs = { ...logs, [v.id]: { error: e.message } };
    }
  }

  function setOnly(on) {
    onlyMatching = on;
    loadVersions();
  }

  // What the top "Back" button says in a peek, and the same button in the
  // compact bar (an X when it just closes the peek), so either state can leave.
  const backIsClose = $derived(!!onBack && !trail.length && !backLabel);
  const backTip = $derived(trail.length ? `Back to ${trail[trail.length - 1].name}` : backLabel || 'Close');

  function goBack() {
    if (onBack && trail.length) {
      const prev = trail[trail.length - 1];
      trail = trail.slice(0, -1);
      openHere(prev);
      return;
    }
    if (onBack) return onBack();
    location.hash = back;
  }

  function openHere(to) {
    cur = { source: to.source, id: to.id, type: to.type };
    reset();
    load();
    loadVersions();
  }

  /**
   * Opens another project (a dependency, one the install pulls in, one by
   * the author). On Browse it's a page of its own, so Back works; in a peek
   * it opens in place. Kinds Browse doesn't show open on their site.
   */
  function openProject(r) {
    const k = r.kind || 'mods';
    if (!TYPES[k]) return window.open(r.url, '_blank', 'noopener');
    if (onBack) {
      trail = [...trail, { ...cur, name: p?.name || '' }];
      openHere({ source: r.source, id: r.id, type: k });
      return;
    }
    const into = TYPES[k].into ? target?.id || '' : '';
    location.hash = `${browseHash(k, into)}/${r.source}/${encodeURIComponent(r.id)}`;
  }

  /** A description's link to a project: opens it like a dependency; a
   * link the panel can't place opens in a new tab. */
  async function openLink(url) {
    try {
      const { project } = await api(`/browse/link?url=${encodeURIComponent(url)}`);
      if (project) return openProject(project);
    } catch {
      // Not found: the site's page instead.
    }
    window.open(url, '_blank', 'noopener');
  }

  /** Installs the newest fitting file, or `v`; then shows what's there now. */
  async function install(v = null) {
    const r = await onInstall?.(p, v);
    if (r) load(true);
  }

  function make(v = null) {
    onMake(preset(p, v || newest));
  }

  function key(e) {
    if (viewer < 0) return;
    // Handled here: a dialog under the viewer (the update window) stays open.
    if (e.key === 'Escape') (e.preventDefault(), (viewer = -1));
    else if (e.key === 'ArrowRight') viewer = (viewer + 1) % p.gallery.length;
    else if (e.key === 'ArrowLeft') viewer = (viewer - 1 + p.gallery.length) % p.gallery.length;
  }

  onMount(() => {
    load();
    loadVersions();
  });

  // The install row follows the server picked under "Install into": a
  // change of it with the page open asks again, instead of leaving the old
  // server's state (or none) on it.
  let lastInto = untrack(() => target?.id || '');
  $effect(() => {
    const now = target?.id || '';
    if (now === lastInto) return;
    lastInto = now;
    untrack(() => load(true));
  });

  // The viewer's next and previous pictures load as it opens, so the
  // arrows show them at once.
  $effect(() => {
    const g = p?.gallery;
    if (viewer < 0 || !g?.length) return;
    const n = g.length;
    for (const i of [(viewer + 1) % n, (viewer - 1 + n) % n]) preloadNow(g[i].url);
  });

  // While the page is open, its gallery's full-size pictures warm up in the
  // background (a couple at a time, the first dozen), so a click on the
  // strip opens a sharp picture. Leaving the page stops them.
  $effect(() => {
    const g = p?.gallery;
    if (!g?.length) return;
    const group = {};
    const t = setTimeout(() => warm(g.slice(0, 12).map((x) => x.url), group), 500);
    return () => (clearTimeout(t), cancelWarm(group));
  });
</script>

<svelte:window onkeydown={key} />

{#snippet row(r, right)}
  <button class="prow row-hover" class:compact={right.compact} title={r.summary} onclick={() => openProject(r)} oncontextmenu={(e) => { e.preventDefault(); menu = { r, x: e.clientX, y: e.clientY }; }}>
    {#if r.icon}<img src={r.icon} alt="" width="28" height="28" loading="lazy" />{:else}<span class="pico"></span>{/if}
    <span class="grow col"><span class="small ell">{r.name}</span>{#if right.sub && !right.compact}<span class="tiny muted ell">{right.sub}</span>{/if}</span>
    {@render right.tags()}
  </button>
{/snippet}

<!-- The tab buttons, for the page row and the compact bar. Narrow rows drop the counts, then
     show the other tabs as icons (desktop's widgets::fit_tabs); the open tab keeps its label. -->
{#snippet tabBtns(pick)}
  {#snippet tb(id, Icon, label, n)}
    <button class:tab-sel={tab === id} title={n ? `${label} ${n}` : label} aria-label={n ? `${label} ${n}` : label} onclick={() => pick(id)}><span class="ti"><Icon size={16} /></span><span class="tl">{label}</span>{#if n !== '' && n != null}<span class="tn"> {n}</span>{/if}</button>
  {/snippet}
  {@render tb('description', FileText, 'Description', '')}
  {@render tb('versions', Download, 'Versions', versions ? versions.length : '')}
  {#if !packs}{@render tb('deps', Layers, 'Dependencies', Array.isArray(deps) ? deps.length : '')}{/if}
  {#if p.gallery.length}{@render tb('gallery', Images, 'Gallery', p.gallery.length)}{/if}
  {#if hasComments}{@render tb('comments', MessageCircle, 'Comments', commentsLabel(p.num).slice('Comments'.length).trim())}{/if}
  {#if issuesRepo}{@render tb('issues', Bug, 'Issues', '')}{/if}
{/snippet}
<!-- The install card's button; the compact bar shows the same one. -->
{#snippet act()}
  {#if busy}<span class="busy small"><span class="spinner"></span><span class="ell">{busy}</span></span>
  {:else if have?.update}<button class="btn pri {p.source}" title={have.enabled === false ? 'A newer file is out; replaces the installed one, which stays disabled' : 'A newer file is out; replaces the installed one'} onclick={() => install()}><Download size={14} />Update</button>
  {:else if have}<span class="chip running"><Check size={11} />Installed</span>
  {:else if target}<button class="btn pri {p.source}" disabled={!canInstall || p.distribution === false} onclick={() => install()}><Download size={14} />{problems ? 'Install anyway' : 'Install'}</button>{/if}
{/snippet}

<div class="pack">
  <div class="row"><button class="btn sm ghost" onclick={goBack}><ArrowLeft size={14} />{onBack ? (trail.length ? `Back to ${trail[trail.length - 1].name}` : backLabel || 'Close') : 'Browse'}</button>
    <span class="tiny muted">{T.label}{filterText ? ` · ${filterText}` : ''}{target && !packs ? ` · into ${target.name}` : ''}</span></div>

  {#if error}
    <div class="empty-state"><span class="es-ic"><TriangleAlert size={18} /></span><b>Couldn't load that project</b><p>Check your connection and try again. ({error})</p><button class="btn sm" onclick={() => { error = ''; load(); }}>Retry</button></div>
  {:else if !p}
    <div class="hd"><div class="ico sk"></div><div class="col grow"><div class="sk line" style:width="40%"></div><div class="sk line" style:width="25%"></div><div class="sk line" style:width="60%"></div></div></div>
    <div class="sk block"></div>
  {:else}
    {#if !author}
      <div class="pkbar-pin">
        <div class="pkbar" class:on={stuck} bind:this={barEl} inert={!stuck}>
          <div class="row pkbr">
            {#if p.icon}<img src={p.icon} alt="" width="28" height="28" />{:else}<span class="pico"></span>{/if}
            <div class="col grow"><b class="small ell">{p.name}</b>{#if p.author}<span class="tiny muted ell">by {p.author}</span>{/if}</div>
            <span class="dl tiny sdl"><Download size={11} />{count(p.downloads)}</span>
            {#if !packs && target}{@render act()}{/if}
            {#if onBack}<button class="btn sm ghost icon pkx" title={backTip} aria-label={backTip} onclick={goBack}>{#if backIsClose}<X size={14} />{:else}<ArrowLeft size={14} />{/if}</button>{/if}
          </div>
          <div class="tabs stabs">
            {@render tabBtns(pickTab)}
          </div>
        </div>
      </div>
    {/if}
    <div class="hd">
      {#if p.icon}<img class="ico" src={p.icon} alt="" width="72" height="72" />{:else}<span class="ico"></span>{/if}
      <div class="col grow info">
        <h2>{p.name}</h2>
        {#if p.featured}<div class="fr"><FeaturedTag tag={p.featured} /></div>{/if}
        {#if p.author}<button class="by small" title="Everything {p.author} made" onclick={showAuthor}>by {p.author}</button>{/if}
        <div class="meta">
          <span class="dl"><Download size={12} />{count(p.downloads)} downloads</span>
          {#if ago(p.updated)}<span class="up"><RefreshCw size={12} />Updated {ago(p.updated).toLowerCase()}</span>{/if}
          {#if ago(p.created)}<span class="cr" title={date(p.created)}><Clock size={12} />Created {ago(p.created).toLowerCase()}</span>{/if}
          {#if p.categories.length}
            {@const cs = p.categories.slice(0, 3)}
            <span class="cats"><Tag size={12} />{#each cs as c, i (c)}{#if onCategory && canFilter?.(c)}<button class="catlink" title="Show only {c}" onclick={() => onCategory(c)}>{c}</button>{:else}<span>{c}</span>{/if}{i + 1 < cs.length ? ', ' : ''}{/each}</span>
          {/if}
        </div>
        <div class="facts">
          {#if mcs.length}<span class="grp vers" title={mcs.join(', ')}><Box size={12} class="v" />{#each mcs.slice(0, 5) as v (v)}<span class="chip">{v}</span>{/each}{#if mcs.length > 5}<span class="chip">+{mcs.length - 5}</span>{/if}</span>{/if}
          {#if p.loaders.length && !['datapacks'].includes(kind)}<span class="grp"><Blocks size={12} class="l" />{#each p.loaders as l (l)}<span class="chip ld"><Brand name={l} size={11} color={LOADER_COLOR[l.toLowerCase()]} />{l}</span>{/each}</span>{/if}
          {#if SIDE[p.side]}<span class="grp"><Monitor size={12} class="s" /><span class="chip">{SIDE[p.side]}</span></span>{/if}
          {#if p.license}<span class="grp muted"><Scale size={12} />{p.license}</span>{/if}
        </div>
        <div class="row wrap links">
          <!-- The link sits beside "Open on …" as one split pill, as the
               desktop does: the same page, ready to paste. -->
          <span class="sitepair">
            <a class="btn sm {p.source}" href={p.url} target="_blank" rel="noreferrer noopener"><Brand name={p.source} />Open on {SITE[p.source]}</a>
            <button class="btn sm {p.source} icon" title="Copy link" aria-label="Copy link" onclick={() => copyLink(p.url)}><Copy size={13} /></button>
          </span>
          {#if packs}
            {#if p.server_files}<span class="chip running" title="The pack author's own server files"><Server size={11} />Server files</span>
            {:else}<span class="chip starting" title="This pack has no official server files: Hopper builds the server from the pack, leaving client-only mods out"><Hammer size={11} />From client pack</span>{/if}
          {:else if p.side === 'client'}<span class="chip starting" title="It says it runs on the client only: a server doesn't need it"><Monitor size={11} />Client only</span>{/if}
          {#each p.links as l (l.url)}
            {@const LIcon = LINK_ICON[l.label]}
            <span class="sitepair">
              <a class="btn sm" href={l.url} title={l.url} target="_blank" rel="noreferrer noopener">{#if LIcon}<LIcon size={13} />{:else}<Brand name={l.label} />{/if}{l.label}</a>
              <button class="btn sm icon" title="Copy link" aria-label="Copy {l.label} link" onclick={() => copyLink(l.url)}><Copy size={13} /></button>
            </span>
          {/each}
        </div>
      </div>
      {#if packs && session.owner}
        <div class="mk">
          <button class="btn pri" onclick={() => make()} disabled={versions === null && !vError}><Plus size={14} />Make a server from this</button>
          <span class="tiny muted">{newest ? `Newest: ${newest.name}` : versions === null ? 'Looking up versions…' : ''}{newest ? ' · or pick a version below' : ''}</span>
        </div>
      {/if}
    </div>

    {#if have && have.enabled === false && target}
      <div class="note warn"><Info size={14} /><span>Off in {target.name}. Updating or switching versions keeps it off; turn it on in the Mods tab.</span></div>
    {/if}
    {#if p.distribution === false && !packs && target}
      <div class="note warn"><TriangleAlert size={14} /><span>The author only allows downloads from the CurseForge website, so the panel can't download it. Get it from its page, then add the jar in the server's Mods tab.</span></div>
    {/if}

    {#if !packs && (target || !onBack)}
      <!-- The install box: where it goes and every mod it pulls in (desktop's install card). -->
      <div class="icard">
        <div class="row ich">
          <div class="col grow">
            {#if !target}
              <b>Install into a server</b><span class="small muted">Pick a server under Install into to add this.</span>
            {:else if have}
              <b class="ell">{have.update ? `A newer file is out for ${target.name}` : `Installed on ${target.name}`}</b>
              <span class="small muted ell" title={have.file}>{have.file}{have.same_project ? '' : ` (from ${otherSite})`}</span>
            {:else}
              <span class="ell"><span class="muted">Into</span> <b>{target.name}</b></span>
              {#if isMods && !target.loader}<span class="small warn">{target.name} has no mod loader, so it can't run mods.</span>
              {:else if !isMods}<span class="small muted">The newest for Minecraft {target.game_version || 'it runs'}.</span>
              {:else if plan === 'loading' || plan === null}<span class="small muted row"><span class="spinner"></span>Checking what it needs</span>
              {:else if plan.error}<span class="small muted">{plan.error}</span>
              {:else if problems}<span class="small warn row"><TriangleAlert size={13} />Won't start as it is: see below</span>
              {:else if !plan.extra.length && !updates && (!needs || unchecked)}<span class="small muted row"><Layers size={13} />Nothing else to download · versions not checked · {size(plan.total)}</span>
              {:else if !plan.extra.length && !updates}<span class="small ok row"><CircleCheck size={13} />Nothing else needed · {size(plan.total)}</span>
              {:else}<span class="small row" class:warn={updates} class:muted={!updates}><Layers size={13} />{#if !plan.extra.length}Updates {updates === 1 ? '1 mod it needs' : `${updates} mods it needs`}{:else}Also downloads {modsText(plan.extra.length)}{#if updates} and updates {updates}{/if}{/if} · {size(plan.total + (needs?.update_bytes ?? 0))} total</span>{/if}
              {#if isMods && plan?.file?.many_versions}<span class="small many row"><Layers size={13} />{plan.file.many_versions}</span>{/if}
            {/if}
          </div>
          {@render act()}
        </div>
        {#if target && !have && plan && plan !== 'loading' && !plan.error}
          {@const on = plan.kept.filter((k) => k.on)}
          {@const off = plan.kept.filter((k) => !k.on).map((k) => k.name)}
          {#if plan.extra.length || on.length || conflicts.length}
            <!-- Folded by default when long or when nothing is downloaded; the choice is remembered (desktop's install card). A problem is never folded away by default. -->
            {@const compact = plan.extra.length + on.length + conflicts.length > 2}
            {@const open = depsOpen ?? (problems > 0 || (plan.extra.length > 0 && plan.extra.length + on.length + conflicts.length <= 3))}
            <div class="also">
              <button class="lbl fold" aria-expanded={open} onclick={() => toggleDeps(open)}>{#if open}<ChevronDown size={12} />{:else}<ChevronRight size={12} />{/if}{plan.extra.length ? 'Also downloads' : on.length ? `Already on ${target.name}` : "Won't work together"}</button>
              {#if open}
                {#each plan.extra as d (d.source + d.id)}
                  {@const nd = needOf(d.num)}
                  {#snippet tags()}{#if nd?.chip}<span class="chip {toneClass[nd.chip.tone]}">{nd.chip.label}</span>{:else}<span class="tiny muted">{size(d.size)}</span>{/if}{/snippet}
                  {@render row(d, { sub: nd ? (d.by ? `Needed by ${d.by} · ${nd.detail}` : nd.detail) : d.by ? `Needed by ${d.by}` : 'Required', tags, compact: compact && !nd?.chip })}
                {/each}
                {#if plan.extra.length && on.length}<div class="lbl sub">Already on {target.name}</div>{/if}
                {#each on as k (k.source + k.id)}
                  {@const nk = needOf(k.id)}
                  {#snippet tags()}{#if nk?.chip}<span class="chip {toneClass[nk.chip.tone]}">{nk.chip.label}</span>{:else}<span class="tiny muted">{compact ? 'Installed' : 'Already installed'}</span>{/if}{/snippet}
                  {@render row({ ...k, kind: 'mods' }, { sub: nk ? nk.detail : 'Required', tags, compact: compact && !nk?.chip })}
                {/each}
                {#if conflicts.length && (plan.extra.length || on.length)}<div class="lbl sub">Won't work together</div>{/if}
                {#each conflicts as c (c.source + c.id)}
                  {#snippet tags()}{#if c.chip}<span class="chip {toneClass[c.chip.tone]}">{c.chip.label}</span>{/if}{/snippet}
                  {@render row({ ...c, kind: 'mods' }, { sub: c.detail, tags, compact: false })}
                {/each}
              {/if}
            </div>
          {/if}
          {#if off.length}<div class="line warn"><RotateCcw size={12} />Turns back on: {andList(off)}</div>{/if}
          {#each plan.notes as n (n)}<div class="line warn"><TriangleAlert size={12} />{n}</div>{/each}
        {/if}
      </div>
    {/if}
    <!-- Where the compact bar starts: under the install card, or the header. -->
    <div class="fold" bind:this={fold}></div>

    {#if p.gallery.length}
      <div class="strip">
        {#each p.gallery.slice(0, 5) as g, i (g.url)}<button class="shot" title={g.title} onclick={() => (viewer = i)}><img src={g.thumb} alt={g.title} fetchpriority="high" /></button>{/each}
        {#if p.gallery.length > 5}<button class="shot more" onclick={() => (tab = 'gallery')}>+{p.gallery.length - 5}</button>{/if}
      </div>
    {/if}

    {#if author}
      <div class="row ah">
        <button class="btn sm ghost" onclick={() => (author = null)}><ArrowLeft size={13} />Back to {p.name}</button>
        <span class="sp"></span>
        {#if author.url}<a class="btn sm ghost" href={author.url} target="_blank" rel="noreferrer noopener"><ExternalLink size={13} />Open on {SITE[p.source]}</a>{/if}
      </div>
      <div class="col">
        <b>{p.author}</b>
        <span class="small muted">{author === 'loading' ? 'Loading projects' : author.error ? `On ${SITE[p.source]}` : `${author.projects.length} projects · ${count(author.projects.reduce((n, x) => n + (x.downloads || 0), 0))} downloads`}</span>
      </div>
      <div class="plist">
        {#if author === 'loading'}
          {#each Array(5) as _, i (i)}<div class="skel"><i></i></div>{/each}
        {:else if author.error}<div class="small err">{author.error}</div>
        {:else}
          {#each author.projects as r (r.source + r.id)}
            {#snippet tags()}<span class="tiny dl"><Download size={11} />{count(r.downloads)}</span>{#if TYPES[r.kind] && r.kind !== kind}<span class="chip">{TYPES[r.kind].label}</span>{:else if !TYPES[r.kind]}<ExternalLink size={12} />{/if}{/snippet}
            {@render row(r, { sub: r.summary, tags })}
          {:else}<div class="small muted pad">No projects found.</div>{/each}
        {/if}
      </div>
    {:else}
      <div class="tabs" bind:this={tabsEl}>
        {@render tabBtns((t) => (tab = t))}
      </div>

      {#if tab === 'description'}
        <div class="desc"><BrowseRich blocks={p.description} empty={p.summary || 'No description.'} onProject={openLink} /></div>
      {:else if tab === 'versions'}
        <div class="row wrap">
          {#if mc || loader}<label class="cbl"><span class="switch"><input type="checkbox" checked={onlyMatching} onchange={(e) => setOnly(e.currentTarget.checked)} /><span></span></span>Only {filterText}</label>{/if}
          {#if packs}<span class="tiny muted">Versions with server files use them; the others are built from the client pack with client-only mods left out.</span>
          {:else if target}<span class="tiny muted">Install a version to add that one to {target.name}{have ? ' in place of the one it has' : ''}.</span>{/if}
        </div>
        {#if vError}<div class="err">{vError}</div>{/if}
        <div class="vt">
          <div class="vr vh"><span>Version</span><span>Minecraft</span><span>Released</span><span>{packs ? 'Server' : ''}</span><span></span></div>
          {#if versions === null}
            {#each Array(5) as _, i (i)}<div class="vr"><span class="sk line"></span><span class="sk line"></span><span class="sk line"></span><span class="sk line"></span><span></span></div>{/each}
          {:else}
            {#each versions as v (v.id)}
              <div class="vr" class:row-sel={packs ? v === newest : sameFile(v)}>
                <span class="vcol"><span class="vn ell" title={v.title}>{v.name} {#if v.type}<span class="chip {v.type === 'release' ? 'running' : v.type === 'beta' ? 'starting' : 'crashed'}">{v.type[0].toUpperCase() + v.type.slice(1)}</span>{/if}</span>
                  {#if v.many_versions}<span class="tiny many row"><Layers size={11} />{v.many_versions}</span>{/if}</span>
                <span class="small">{v.many_versions_range || v.mc_version}{v.loaders.length ? ` · ${v.loaders.join(', ')}` : ''}</span>
                <span class="tiny muted" title={date(v.date)}>{ago(v.date) || date(v.date)}</span>
                <span>{#if !packs}{#if sameFile(v)}<span class="chip running"><Check size={11} />Installed</span>{/if}
                  {:else if v.server_files}<span class="chip running"><Server size={11} />Server files</span>{:else}<span class="chip starting"><Hammer size={11} />From client pack</span>{/if}</span>
                <span class="row end">
                  <button class="btn sm ghost" onclick={() => toggleLog(v)}>{#if openLog[v.id]}<ChevronDown size={13} />{:else}<ChevronRight size={13} />{/if}Changelog</button>
                  {#if !packs}{#if target && !sameFile(v)}<button class="btn sm {v === upTo ? `pri ${p.source}` : ''}" disabled={!!busy || !canInstall || have?.locked || p.distribution === false} title={busy ? 'Another version of it is installing' : have?.locked ? 'Locked: unlock it in the Mods tab to switch versions' : ''} onclick={() => install(v)}>{#if v === upTo}<Download size={13} />{/if}{fileVerb(v)}</button>{/if}
                  {:else if session.owner}<button class="btn sm" onclick={() => make(v)}>Make a server</button>{/if}
                </span>
              </div>
              {#if openLog[v.id]}
                {@const log = v.changelog || logs[v.id]}
                <div class="cl">
                  <VersionCard name={v.name} release={v.type ? v.type[0].toUpperCase() + v.type.slice(1) : ''} date={ago(v.date) || date(v.date)} installed={!packs && sameFile(v)}>
                    {#if log === 'loading' || !log}<span class="small muted">Loading the changelog…</span>
                    {:else if log.error}<span class="err">{log.error}</span>
                    {:else}<Changelog blocks={log} />{/if}
                  </VersionCard>
                </div>
              {/if}
            {:else}
              <div class="small muted pad">No versions{onlyMatching && filterText ? ` for ${filterText}` : ''}.</div>
            {/each}
          {/if}
        </div>
      {:else if tab === 'issues' && issuesRepo}
        <Issues project={p.num} repo={issuesRepo} />
      {:else if tab === 'comments' && hasComments}
        <Comments project={p.num} url={p.url} />
      {:else if tab === 'deps'}
        <div class="plist">
          {#if deps === null}
            {#each Array(3) as _, i (i)}<div class="skel"><i></i></div>{/each}
          {:else if deps.error}<div class="small err">{deps.error}</div>
          {:else}
            {#each deps as d (d.source + d.id)}
              {#snippet tags()}<span class="chip {d.relation === 'required' ? 'starting' : d.relation === 'incompatible' ? 'crashed' : ''}">{d.relation === 'required' ? 'Required' : d.relation === 'incompatible' ? 'Incompatible' : 'Optional'}</span>{#if d.installed}<span class="chip running">Installed</span>{/if}{/snippet}
              {@render row(d, { sub: '', tags })}
            {:else}<div class="small muted pad">No dependencies.</div>{/each}
          {/if}
        </div>
      {:else}
        <div class="grid">
          {#each p.gallery as g, i (g.url)}<button class="tile" onclick={() => (viewer = i)}><img src={g.thumb} alt={g.title} loading="lazy" />{#if g.title}<span class="tiny ell">{g.title}</span>{/if}</button>{/each}
        </div>
      {/if}
    {/if}
  {/if}
</div>

{#if menu}
  {@const r = menu.r}
  <BrowseMenu at={menu} onClose={() => (menu = null)} onOpen={() => openProject(r)} />
{/if}

{#if viewer >= 0 && p}
  {@const g = p.gallery[viewer]}
  <div class="viewer" role="presentation" onclick={(e) => e.target === e.currentTarget && (viewer = -1)}>
    <button class="vbtn close" title="Close" onclick={() => (viewer = -1)}><X size={18} /></button>
    {#if p.gallery.length > 1}<button class="vbtn prev" title="Previous" onclick={() => (viewer = (viewer - 1 + p.gallery.length) % p.gallery.length)}><ChevronLeft size={22} /></button>{/if}
    <figure><img src={g.url} alt={g.title} style:background-image="url({g.thumb})" />{#if g.title}<figcaption>{g.title}</figcaption>{/if}<div class="tiny muted">{viewer + 1} / {p.gallery.length}</div></figure>
    {#if p.gallery.length > 1}<button class="vbtn next" title="Next" onclick={() => (viewer = (viewer + 1) % p.gallery.length)}><ChevronRight size={22} /></button>{/if}
  </div>
{/if}

<style>
  .pack { display: flex; flex-direction: column; gap: 16px; padding: 18px; }
  .grow { flex: 1; min-width: 0; }
  .hd { display: flex; gap: 16px; align-items: flex-start; }
  .ico { width: 72px; height: 72px; border-radius: var(--radius-lg); object-fit: cover; background: var(--raise); flex: none; display: block; }
  /* One spacing scale, as on desktop: the byline hugs the name, rows sit 8px apart, buttons 12px under. */
  .info { gap: 0; }
  .info h2 { font-size: 20px; font-weight: 700; line-height: 24px; }
  .fr { margin-top: 4px; }
  .by { align-self: flex-start; color: var(--muted); padding: 0; margin-top: 2px; }
  .by:hover { color: var(--t-acc); text-decoration: underline; }
  .meta { display: flex; gap: 8px 12px; flex-wrap: wrap; font-size: 12px; color: var(--muted); margin-top: 8px; }
  .meta .cats { flex-basis: 100%; }
  .meta > span { display: inline-flex; align-items: center; gap: 4px; }
  .meta .dl, .dl { color: var(--t-blue); display: inline-flex; align-items: center; gap: 3px; }
  .meta .up { color: var(--t-green); }
  .meta .cr { color: var(--t-gold); }
  .catlink { color: inherit; font: inherit; padding: 0; }
  .catlink:hover { color: var(--text); text-decoration: underline; }
  .facts { display: flex; gap: 8px 12px; flex-wrap: wrap; font-size: 11.5px; margin-top: 8px; }
  .facts .vers { flex-basis: 100%; }
  .chip.ld { display: inline-flex; align-items: center; gap: 4px; }
  .grp { display: inline-flex; align-items: center; gap: 4px; flex-wrap: wrap; }
  .grp :global(.v) { color: var(--t-blue); }
  .grp :global(.l) { color: var(--t-gold); }
  .grp :global(.s) { color: var(--t-green); }
  .links { gap: 6px; margin-top: 12px; }
  .links a.curseforge, .links button.curseforge { color: var(--t-acc); }
  .links a.modrinth, .links button.modrinth { color: #1bd96a; }
  /* "Open on CurseForge" and its project id: one pill, as the desktop does. */
  .sitepair { display: inline-flex; }
  .sitepair .btn:first-child { border-top-right-radius: 0; border-bottom-right-radius: 0; }
  .sitepair .btn:last-child { border-top-left-radius: 0; border-bottom-left-radius: 0; border-left: 0; padding-left: 6px; padding-right: 6px; }
  .wrap { flex-wrap: wrap; }
  .mk { display: flex; flex-direction: column; align-items: flex-end; gap: 4px; flex: none; max-width: 280px; }
  .busy { display: inline-flex; align-items: center; gap: 6px; color: var(--t-gold); max-width: 260px; min-width: 0; }
  .note { display: flex; gap: 8px; align-items: flex-start; font-size: 12.5px; }
  .note :global(svg) { flex: none; margin-top: 2px; }
  .warn { color: var(--t-gold); }
  .ok { color: var(--t-green); }
  /* The install card: desktop's secondary box with the plan under it. */
  /* A bar closing the header, as on desktop: lines above and below, no box. */
  .icard { display: flex; flex-direction: column; gap: 10px; padding: 10px 0; max-width: 860px; border-top: 1px solid var(--line); border-bottom: 1px solid var(--line); }
  .ich { gap: 12px; align-items: center; }
  .ich .col { gap: 2px; }
  .ich .row { gap: 6px; }
  .btn.pri.modrinth { background: #1bd96a; border-color: #1bd96a; color: #06210f; }
  .also { border-top: 1px solid var(--line); padding-top: 8px; display: flex; flex-direction: column; gap: 1px; }
  .also .lbl { padding: 0 8px 4px; }
  /* The bare .fold rule below is the zero-height scroll sentinel; this button shares its class name, so undo it here. */
  .also .lbl.fold { display: flex; align-items: center; gap: 6px; width: 100%; text-align: left; padding-bottom: 4px; height: auto; margin-top: 0; }
  .also .lbl.fold:hover { color: var(--text); }
  .also .lbl.sub { padding-top: 8px; }
  .line { display: flex; gap: 6px; align-items: flex-start; padding: 0 8px; font-size: 11.5px; }
  .line :global(svg) { flex: none; margin-top: 2px; }
  .prow { display: flex; align-items: center; gap: 10px; padding: 6px 8px; border-radius: var(--radius); text-align: left; width: 100%; min-width: 0; }
  .prow img, .pico { width: 28px; height: 28px; border-radius: var(--radius); object-fit: cover; background: var(--raise); flex: none; display: block; }
  .prow .col { gap: 0; }
  /* Past two mods: one line each, so the list stays short. */
  .prow.compact { padding-top: 2px; padding-bottom: 2px; }
  .prow.compact img, .prow.compact .pico { width: 20px; height: 20px; }
  .plist { display: flex; flex-direction: column; gap: 1px; max-width: 860px; }
  .ah { gap: 6px; }
  .strip { display: flex; gap: 8px; overflow: hidden; }
  .shot { flex: none; width: 170px; height: 96px; border-radius: var(--radius); overflow: hidden; background: var(--raise); border: 1px solid var(--line); }
  .shot img { width: 100%; height: 100%; object-fit: cover; display: block; }
  .shot:hover { border-color: var(--line2); }
  .shot.more { width: 64px; color: var(--subtle); }
  /* The compact bar: a zero-height sticky pin, so the page doesn't move
     when it shows; the bar fades and slides in over it. */
  .pkbar-pin { position: sticky; top: 0; height: 0; margin-bottom: -16px; z-index: 20; }
  .pkbar { position: absolute; top: 0; left: -18px; right: -18px; padding: 8px 18px 0; background: var(--surface); border-bottom: 1px solid var(--line); box-shadow: 0 6px 14px #0006; container-type: inline-size; opacity: 0; transform: translateY(-6px); pointer-events: none; transition: opacity 120ms ease-out, transform 120ms ease-out; }
  .pkbar.on { opacity: 1; transform: none; pointer-events: auto; }
  .pkbr { gap: 10px; align-items: center; }
  .pkbr img, .pkbr .pico { width: 28px; height: 28px; border-radius: var(--radius); flex: none; background: var(--raise); }
  .pkbr .col { gap: 0; min-width: 0; }
  .pkx { flex: none; padding: 3px 5px; }
  .sdl { display: inline-flex; align-items: center; gap: 4px; color: var(--t-blue); flex: none; }
  .stabs { border-bottom: 0; margin-top: 2px; flex-wrap: nowrap; }
  /* Narrow: the downloads go first; name and author truncate. */
  @container (max-width: 460px) { .sdl { display: none; } }
  @media (prefers-reduced-motion: reduce) { .pkbar { transition: none; } }
  .fold { height: 0; margin-top: -16px; }
  /* One line at any width, never wrapped or clipped: the counts go first, then the tabs that aren't open
     shrink to icons (desktop's widgets::fit_tabs). Scrolling is only the last resort. */
  .tabs { display: flex; flex-wrap: nowrap; border-bottom: 1px solid var(--line); overflow-x: auto; scrollbar-width: none; container-type: inline-size; }
  .tabs button { padding: 7px 0; color: var(--subtle); flex: none; white-space: nowrap; }
  .tabs button + button { margin-left: 18px; }
  .ti { display: none; }
  /* Svelte trims the space at the start of the count's span, so the gap to the label is drawn here. */
  .tn::before { content: '\00a0'; }
  @container (max-width: 520px) { .tn { display: none; } }
  @container (max-width: 440px) {
    .tabs button + button { margin-left: 10px; }
    .tabs button:not(.tab-sel) .tl { display: none; }
    .tabs button:not(.tab-sel) .ti { display: inline-flex; align-items: center; padding: 0 4px; }
  }
  /* A phone-wide panel (about 290 px or less): five tabs (the open label + four icons) still fit without scrolling. */
  @container (max-width: 230px) {
    .tabs button + button { margin-left: 6px; }
    .tabs button:not(.tab-sel) .ti { padding: 0 3px; }
  }
  .tabs button:hover { color: var(--text); }
  .desc { max-width: 860px; }
  .cbl { display: inline-flex; align-items: center; gap: 6px; font-size: 12.5px; color: var(--subtle); cursor: pointer; }
  .vt { border: 1px solid var(--line); border-radius: var(--radius-lg); overflow: hidden; }
  .vr { display: grid; grid-template-columns: minmax(0, 1fr) 170px 110px 150px auto; gap: 10px; align-items: center; padding: 7px 10px; border-bottom: 1px solid var(--line); }
  .vr:last-child { border-bottom: 0; }
  .vr:hover:not(.vh):not(.row-sel) { background: var(--hover); }
  .vh { background: var(--surface); color: var(--muted); font-size: 10.5px; text-transform: uppercase; letter-spacing: 0.06em; font-weight: 600; }
  .vn { font-weight: 600; }
  .vcol { display: flex; flex-direction: column; gap: 1px; min-width: 0; }
  /* "One file for many Minecraft versions": desktop's info-blue line; wraps under its icon in a narrow list. */
  .many { color: var(--t-blue); align-items: flex-start; gap: 4px; }
  .many :global(svg) { flex: none; margin-top: 2px; }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .end { justify-content: flex-end; gap: 4px; }
  .cl { padding: 8px 14px 10px 22px; border-bottom: 1px solid var(--line); background: var(--bg); max-height: 420px; overflow: auto; }
  .pad { padding: 12px; }
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(220px, 1fr)); gap: 10px; }
  .tile { display: flex; flex-direction: column; gap: 4px; text-align: left; color: var(--subtle); }
  .tile img { width: 100%; aspect-ratio: 16 / 9; object-fit: cover; border-radius: var(--radius); background: var(--raise); border: 1px solid var(--line); }
  /* The page's loading shapes: the shared skeleton colour and pulse (app.css .skel). */
  .sk { background: var(--skeleton); border-radius: var(--radius); animation: sk 1.4s ease-in-out infinite; }
  .sk.line { height: 12px; display: block; margin: 4px 0; border-radius: 99px; }
  .sk.block { height: 220px; }
  @keyframes sk { 50% { opacity: .45; } }
  .viewer { position: fixed; inset: 0; background: #000d; z-index: 60; display: flex; align-items: center; justify-content: center; padding: 40px 64px; }
  .viewer figure { margin: 0; display: flex; flex-direction: column; align-items: center; gap: 8px; max-width: 100%; max-height: 100%; }
  .viewer img { max-width: 100%; max-height: calc(100vh - 140px); border-radius: var(--radius); object-fit: contain; }
  /* The small copy shows under the full image while it streams in. */
  .viewer figure img { background: center / contain no-repeat; }
  .viewer figcaption { color: var(--text); }
  .vbtn { position: absolute; color: var(--text); background: #ffffff14; border-radius: var(--radius); padding: 8px; display: grid; }
  .vbtn:hover { background: #ffffff26; }
  .close { top: 16px; right: 16px; }
  .prev { left: 14px; top: 50%; }
  .next { right: 14px; top: 50%; }
  @media (max-width: 900px) {
    .hd { flex-wrap: wrap; }
    .mk { align-items: flex-start; width: 100%; }
    .vr { grid-template-columns: minmax(0, 1fr) auto; }
    .vr > span:nth-child(2), .vr > span:nth-child(3) { display: none; }
    .vr > span:nth-child(4) { display: none; }
    .vh { display: none; }
  }
</style>
