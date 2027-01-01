<script>
  import { fitTags } from './lib/fitTags.js';
  import { followConfigs } from './lib/configs.svelte.js';
  import { onChange } from './lib/changes.svelte.js';
  import { markSeen as markHistorySeen } from './lib/historySeen.svelte.js';
  // The Mods tab, laid out like Hopper desktop's: a table with Update /
  // What changed (or Changelog) per row, Author, Side, On and Added
  // columns that sort, checkboxes for bulk work (the bar floats at the
  // bottom), a ⋯ / right-click menu, and the side panel a mod's name or
  // icon opens. The keys work as in desktop: ↑ ↓ Home End PgUp PgDn move,
  // Space turns on or off, Enter opens. Unknown jars are identified in the
  // background and updates are checked on CurseForge and Modrinth.
  import { untrack } from 'svelte';
  import { browseHash, seedBrowse } from './lib/browse.js';
  import { isShown, isUnknown, shownBrowse } from './lib/shown.js';
  import CfKey from './CfKey.svelte';
  import Notice from './lib/Notice.svelte';
  import { mainClass } from './lib/noticeorder.js';
  import { modsShared } from './lib/modsShared.svelte.js';
  import { seeMods } from './lib/modsremove.svelte.js';
  import { twiceOf, clientOnOf } from './lib/modsnotes.js';
  import { onDestroy } from 'svelte';
  import DropJars from './DropJars.svelte';
  import ModPeek from './ModPeek.svelte';
  import AuthorPeek from './AuthorPeek.svelte';
  import ModVersions from './ModVersions.svelte';
  import ReviewUpdates from './ReviewUpdates.svelte';
  import ModBackups from './ModBackups.svelte';
  import ModProfiles from './ModProfiles.svelte';
  import SortMenu, { sortDir } from './SortMenu.svelte';
  import ModsConfigPick from './ModsConfigPick.svelte';
  import LoaderVersions from './LoaderVersions.svelte';
  import {
    Search, Plus, ScanSearch, RefreshCw, X, Settings2, Lock, LockOpen, Download, ScrollText, Ellipsis, Trash2,
    Monitor, Server as ServerIcon, ArrowLeftRight, ArrowDown, ArrowUp, ExternalLink, Shuffle, FolderOpen, CircleCheck, Clock,
    CircleOff, CircleQuestionMark, Layers, CircleArrowUp, Archive, TriangleAlert, ArrowRight, ChevronDown, Pencil, Package, Funnel, Check, Columns3, RotateCcw, Info, Link, Unlink, SlidersHorizontal, FlaskConical,
  } from '@lucide/svelte';
  import ModConfigPanel from './ModConfigPanel.svelte';
  import { cfg, loadIndex, modForFile } from './lib/configs.svelte.js';
  import SourceAdd from './SourceAdd.svelte';
  import SourceFind from './SourceFind.svelte';
  import { showSourcesHint } from './lib/sourcehint.js';
  import { api, post, here } from './lib/api.js';
  import { say, hush } from './lib/toast.svelte.js';
  import { ask, confirmIt } from './lib/dialog.svelte.js';
  import { packModsLabel } from './lib/packmods.js';
  import { followJob } from './lib/jobs.js';
  import {
    setOn, removeMods, problems, setLocked, resetConfig, switchSource, setVersionLock, configFiles, versionLocked, wordsMatch, ago, dateOf, confirmPackChange,
  } from './lib/modops.js';
  import { pick, startPick, swept, sweeping, clickSwallowed, tickLabel, countLabel } from './lib/dragpick.svelte.js';
  import { settled } from './lib/settle.svelte.js';
  import { Selection, addKey } from './lib/selection.svelte.js';
  import SelectionBar from './lib/SelectionBar.svelte';
  import { rightClear } from './lib/rightclear.js';

  let { server, openConfigs, sub0 = '' } = $props();
  // The live feed hands over a new `server` object every second; effects
  // that should run once per server key on the id alone.
  const sid = $derived(server.id);
  let sub = $state('mods');
  // The header's History button opens this tab on History (#/server/<id>/mods/history).
  $effect(() => { if (sub0 === 'history') sub = 'backups'; });
  // Looking at History clears the header button's badge.
  $effect(() => { if (sub === 'backups') markHistorySeen(sid); });
  let data = $state(null);
  let filter = $state('');
  // The page's notices on other tabs read the list, the chip and the reload
  // from here while this tab is open; "Show" there opens this tab on a chip.
  const shared = modsShared();
  let chip = $state(untrack(() => shared?.want) || 'all');
  let busy = $state('');
  let identifying = $state('');
  // The notice appears only if identifying lasts, so a quick one doesn't flash it.
  const identifyingShown = settled(() => identifying);
  let lastIdentifying = $state('');
  $effect(() => {
    if (identifying) lastIdentifying = identifying;
  });
  let updates = $state(null);
  // Projects whose installed file the author archived (from the update check).
  let archived = $state(new Set());
  let checking = $state(false);
  let checkedAt = $state(0);
  const checkedAgo = $derived.by(() => {
    if (!checkedAt) return '';
    const s = Math.max(0, Math.round((tick - checkedAt) / 1000));
    return s < 60 ? 'just now' : s < 3600 ? `${Math.floor(s / 60)} min ago` : s < 86400 ? `${Math.floor(s / 3600)} h ago` : `${Math.floor(s / 86400)} d ago`;
  });
  // Moves on every minute so "checked N min ago" stays right.
  let tick = $state(Date.now());
  $effect(() => {
    const t = setInterval(() => (tick = Date.now()), 30000);
    return () => clearInterval(t);
  });
  // The review's updates (all pending, or the selected rows'), or null.
  let reviewing = $state(null);
  // The side panel's mod: its jar, and its project so it stays open when
  // an update or a version change renames the jar.
  let picked = $state(null);
  let versionsFor = $state(null);
  // Newer betas of mods that take releases only, from the last check.
  let betas = $state([]);
  const betaOf = (m) => betas.find((b) => b.from_file === m.file);
  // The versions list opened on the beta: its notes, and the button for it.
  const showBeta = (m, b) => (versionsFor = { ...m, to_file: b.file_id });
  let cfgPick = $state(null);
  // The mod whose config shows in the side panel (in place of its details).
  let cfgFor = $state(null);
  // The author whose projects show in the side panel: `{ pid, name, source }`, from one of their mods.
  let authorFor = $state(null);
  const cfgMod = $derived(cfgFor && cfg.sid === sid ? modForFile(cfgFor.file) : null);
  // Which mods have config files, and changed ones (the icon on each row).
  $effect(() => {
    const id = sid;
    untrack(() => loadIndex(id).catch(() => {}));
  });
  function openCfg(m, e) {
    e?.stopPropagation();
    picked = null;
    authorFor = null;
    cfgFor = cfgFor?.file === m.file ? null : m;
  }
  let loaderOpen = $state(false);
  let backupCount = $state(null);
  let selected = $state(new Set());
  // Ctrl / Shift clicks and keys (lib/selection) on the same picks as the
  // tick boxes and their drag. A plain click on a row doesn't tick it here:
  // the ticks are the picks, and the row's name opens its peek.
  const sel = new Selection({ get: () => selected, set: (s) => (selected = s) });
  let menu = $state(null);
  // Add content's menu (Browse, or GitHub and other links), and the
  // GitHub-or-a-link dialog: { follow: the mod to follow a source, or null }.
  let addMenu = $state(null);
  let sourceFor = $state(null);
  let finding = $state(false);
  // Mods from GitHub and other links are on for this panel.
  let srcOn = $state(false);
  // The setting was read (so this login may change it): the hint under the Unknown view needs it.
  let srcKnown = $state(false);
  let srcHintClosed = $state(false);
  api('/settings/sources').then((r) => { srcOn = r.allowed; srcKnown = true; }).catch(() => {});

  async function trustSource(m) {
    if (!(await confirmIt(`Get updates from ${m.src_publisher}?`, { body: `This mod came with a sync or a pack, pinned to the file its sender had. Files from ${m.src_label} aren't checked by CurseForge or Modrinth; trust ${m.src_publisher} only if you know who publishes it. Hopper never runs anything from a download.`, ok: 'Trust and check for updates' }))) return;
    try {
      await post(`${base}/mods/source/trust`, { file: m.file });
      say(`Updates for ${m.name} come from ${m.src_publisher} now.`);
      checkUpdates(true);
      load();
    } catch (e) {
      say(e.message, true);
    }
  }
  let updating = $state(new Set());
  let done = $state(new Set());
  // The keys' row, shown with a ring while the table has focus.
  let cursor = $state(-1);
  let keys = $state(false);
  let focused = $state(false);
  let catTries = 0;

  const pref = (k, d) => {
    try {
      const v = localStorage.getItem(`hopperd-mods-${k}`);
      return v == null ? d : JSON.parse(v);
    } catch {
      return d;
    }
  };
  const keep = (k, v) => {
    try {
      localStorage.setItem(`hopperd-mods-${k}`, JSON.stringify(v));
    } catch {
      // private mode: not remembered
    }
  };
  let onlyYours = $state(pref('yours', false));
  // "Config changed" combines with the pick, as "Your mods" does.
  let onlyCfg = $state(pref('cfg', false));
  $effect(() => keep('cfg', onlyCfg));
  let updatesFirst = $state(pref('updates-first', true));
  // Desktop's default: newest added first.
  let sort = $state(pref('sort', { col: 'added', desc: true }));
  $effect(() => keep('yours', onlyYours));
  $effect(() => keep('updates-first', updatesFirst));
  // The player's own mods lead (after updates); same toggle as desktop's sort menu.
  let yoursFirst = $state(pref('yours-first', false));
  $effect(() => keep('yours-first', yoursFirst));
  $effect(() => keep('sort', sort));

  // The table's movable columns, as desktop's: drag a header onto another
  // to move it, hide all but On from the columns menu.
  const COLS = ['author', 'side', 'on', 'added'];
  // Saved keys first, then any they lack (a newer panel's column).
  const fixOrder = (v) => {
    const o = (Array.isArray(v) ? v : []).filter((c, i, a) => COLS.includes(c) && a.indexOf(c) === i);
    return [...o, ...COLS.filter((c) => !o.includes(c))];
  };
  let colOrder = $state(fixOrder(pref('col-order', COLS)));
  let colHidden = $state(pref('col-hidden', []).filter((c) => c !== 'on'));
  $effect(() => keep('col-order', colOrder));
  $effect(() => keep('col-hidden', colHidden));

  const base = $derived(`/servers/${encodeURIComponent(server.id)}`);
  const alive = $derived(['running', 'starting', 'stopping'].includes(server.state));
  const mods = $derived(data?.mods || []);
  // "Your mods" only means something on a server made from a pack.
  const hasPack = $derived(!!data?.pack);
  const yours = (m) => hasPack && m.source && !m.from_pack;
  const isArchived = (m) => archived.has(m.project_id) && !done.has(m.project_id);
  const pending = (m) => !!m.update && !m.locked && !done.has(m.project_id);
  // A newer file of a mod the pack ships: its row's own Update only (after a
  // confirm), never Update all or the Updates count.
  const packUp = (m) => !pending(m) && !!m.pack_update && !m.locked && !done.has(m.project_id);
  // How many, over the whole list (as desktop's bar counts them).
  const nPack = $derived(mods.filter(packUp).length);
  // Settings not at the default their config file states (the Configs index).
  const cfgChanged = (m) => cfg.sid === sid && (modForFile(m.file)?.changed || 0) > 0;
  const base0 = $derived(mods.filter((m) => !onlyYours || !hasPack || yours(m)));
  const counts = $derived({
    all: base0.length,
    updates: base0.filter(pending).length,
    pack: base0.filter(packUp).length,
    off: base0.filter((m) => !m.enabled).length,
    archived: base0.filter(isArchived).length,
    client: base0.filter((m) => m.side === 'client').length,
    unknown: base0.filter(isUnknown).length,
    config: base0.filter(cfgChanged).length,
    yours: mods.filter(yours).length,
  });
  // Desktop's All / Updates / Off, then the server's own two when any.
  const CHIPS = [['all', 'All', Layers], ['updates', 'Updates', CircleArrowUp], ['pack', 'Newer than the pack ships', Package], ['off', 'Disabled', CircleOff], ['archived', 'Archived', Archive], ['client', 'Client-only', Monitor], ['unknown', 'Unknown', Info]];
  // The rail: the picks (what is listed) that apply, then the toggles that combine with the pick.
  const rail = $derived([
    ...CHIPS.filter(([k]) => k === 'all' || k === 'updates' || k === 'off' || counts[k] || chip === k).map(([k, label, icon]) => ({ k, label, icon, n: k === 'all' ? mods.length : counts[k], tog: false, on: chip === k })),
    ...(hasPack ? [{ k: 'yours', label: 'Your mods', icon: Plus, n: counts.yours, tog: true, on: onlyYours }] : []),
    ...(counts.config || onlyCfg ? [{ k: 'config', label: 'Config changed', icon: Settings2, n: counts.config, tog: true, on: onlyCfg }] : []),
  ]);
  function railPick(k) {
    if (k === 'yours') onlyYours = !onlyYours;
    else if (k === 'config') onlyCfg = !onlyCfg;
    else chip = k;
  }
  // Arrow keys move across the rail.
  function railKey(e) {
    const dir = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[e.key];
    if (!dir) return;
    const bs = [...e.currentTarget.querySelectorAll('button')];
    const at = bs.indexOf(document.activeElement);
    bs[Math.max(0, Math.min(bs.length - 1, at + dir))]?.focus();
    e.preventDefault();
  }
  const fits = {
    all: () => true, updates: pending, pack: packUp, off: (m) => !m.enabled, archived: isArchived,
    client: (m) => m.side === 'client', unknown: isUnknown,
  };
  // The orders the list can take, named as their column headers are.
  const SORTS = $derived([['name', 'Name'], ['author', 'Author'], ...(hasSide ? [['side', 'Side']] : []), ['on', 'Enabled'], ['added', 'Added']]);
  const by = {
    name: (a, b) => a.name.toLowerCase().localeCompare(b.name.toLowerCase()),
    author: (a, b) => (a.author || '').toLowerCase().localeCompare((b.author || '').toLowerCase()),
    side: (a, b) => (a.side || '').localeCompare(b.side || ''),
    on: (a, b) => Number(a.enabled) - Number(b.enabled),
    added: (a, b) => (a.date_added || '').localeCompare(b.date_added || ''),
  };
  const shown = $derived.by(() => {
    const q = filter.trim();
    const rows = base0.filter((m) => fits[chip](m) && (!onlyCfg || cfgChanged(m)) && (!q || wordsMatch(q, [m.name, m.file, m.author])));
    const cmp = by[sort.col] || by.name;
    rows.sort((a, b) => {
      // Lead groups, as hopper-core's `listorder`: updates, then yours, then the rest.
      const g = (m) => (updatesFirst && pending(m) ? 0 : yoursFirst && yours(m) ? 1 : 2);
      const d = g(a) - g(b);
      if (d) return d;
      const c = cmp(a, b);
      return (sort.desc ? -c : c) || by.name(a, b);
    });
    return rows;
  });
  // No mod says where it runs: no Side column.
  const hasSide = $derived(mods.some((m) => m.side));
  // The columns that fit, as desktop fits them to the room: Author goes
  // first, then Added, then Side (its icon moves next to the name).
  let listW = $state(0);
  const narrow = $derived(listW > 0 && listW <= 640);
  const fitsCol = (c) => {
    const w = listW || 9999;
    if (c === 'author') return w > 1050;
    if (c === 'added') return w > 860;
    if (c === 'side') return hasSide && w > 640;
    return true;
  };
  const cols = $derived(colOrder.filter((c) => c === 'on' || (!colHidden.includes(c) && fitsCol(c))));
  const COL_W = { author: '130px', side: '40px', on: '64px', added: '86px' };
  // Check, icon, name, Update / Changelog, the movable columns, ⋯ and Remove.
  // As the row narrows, as desktop's: Remove moves into the ⋯ menu first, then
  // (the name keeps about 12 characters) the Update column goes in as "Update to X".
  const NAME_MIN = 100;
  const actW = $derived(narrow ? 110 : 190);
  const colsW = $derived(cols.reduce((s, c) => s + parseInt(COL_W[c], 10), 0));
  // Room the name gets with an action column of `a` px and an end column of `e` px (16 padding, 10 gaps).
  const nameRoom = (a, e) => listW - 16 - 22 - 30 - a - colsW - e - 10 * (4 + cols.length);
  const foldDel = $derived(listW > 0 && nameRoom(actW, 74) < NAME_MIN);
  const foldUp = $derived(foldDel && nameRoom(actW, 52) < NAME_MIN);
  const gridCols = $derived(`22px 30px minmax(0, 1fr) ${foldUp ? 0 : actW}px ${cols.map((c) => COL_W[c]).join(' ')} ${foldDel ? 52 : 74}px`);
  // The notices about these live on the page (ModsNotices.svelte); the list's
  // window moves when they come or go.
  const twice = $derived(twiceOf(data));
  const clientOn = $derived(clientOnOf(mods));
  const pickedMod = $derived(picked ? mods.find((m) => m.file === picked.file) || (picked.pid !== '0' && mods.find((m) => m.project_id === picked.pid)) || null : null);
  const peekOf = (m) => ({ file: m.file, pid: m.project_id || '0' });
  // Picks of mods still here (a remove elsewhere drops theirs).
  const selMods = $derived(mods.filter((m) => selected.has(m.file)));
  const selUpdates = $derived(selMods.filter(pending));
  // Lock unless every picked mod is locked already.
  const allLocked = $derived(selMods.filter((m) => m.source).length > 0 && selMods.filter((m) => m.source).every((m) => m.locked));
  const allShownPicked = $derived(shown.length > 0 && shown.every((m) => selected.has(m.file)));

  // Big packs have 1000+ mods: only the rows near the screen are drawn
  // (every row is ROW px tall), the rest is empty space of the same height.
  const ROW = 52;
  const EXTRA = 12;
  let rowsEl = $state();
  let win = $state({ a: 0, b: 40 });
  const visible = $derived(shown.slice(win.a, win.b));
  function measure() {
    if (!rowsEl) return;
    const sc = rowsEl.closest('.scroll');
    const view = sc ? sc.getBoundingClientRect() : { top: 0, height: innerHeight };
    const top = rowsEl.getBoundingClientRect().top - view.top;
    const a = Math.max(0, Math.floor(-top / ROW) - EXTRA);
    const b = Math.max(a + 1, Math.ceil((view.height - top) / ROW) + EXTRA);
    if (a !== win.a || b !== win.b) win = { a, b };
  }
  $effect(() => {
    if (!rowsEl) return;
    const sc = rowsEl.closest('.scroll') || window;
    const on = () => measure();
    sc.addEventListener('scroll', on, { passive: true });
    window.addEventListener('resize', on);
    // measure() reads the window it sets: not a reason to run this again.
    untrack(measure);
    return () => {
      sc.removeEventListener('scroll', on);
      window.removeEventListener('resize', on);
    };
  });
  // The list's length or the banners above it changed: the window moves.
  $effect(() => {
    shown.length;
    [busy, identifying, twice.length, clientOn, sub, data?.curseforge];
    queueMicrotask(measure);
  });
  // The offers on the rows: the table, the review and the counts agree.
  // One per mod: a mod in twice has an offer on each copy.
  const offers = (list) => [...new Map(list.filter(pending).map((m) => [m.project_id, m.update])).values()];
  // A version locked out isn't part of Update all: it only installs on purpose.
  const pendingUpdates = $derived(updates ? offers(mods.filter((m) => !versionLocked(m))) : []);

  // Loads finish after the tab is left; they must not read its state then
  // (Svelte's derived_inert).
  let left = false;
  onDestroy(() => (left = true));

  async function load() {
    if (left) return;
    const b = base;
    try {
      const d = await api(`${b}/mods/list`);
      // Another server opened meanwhile (or the tab was left): not its list.
      if (left || b !== base) return;
      data = d;
      seeMods(b, d.mods || []);
      // Categories arrive from the sites in the background: look again.
      if ((d.categories_pending || d.sides_pending) && catTries++ < 6) setTimeout(() => !left && b === base && load(), 4000);
    } catch (e) {
      if (b === base) say(e.message, true);
    }
  }

  async function loadBackupCount() {
    try {
      backupCount = (await api(`${base}/mod-backups?rows=1`)).sets.length;
    } catch {
      backupCount = null;
    }
  }

  async function run(label, path, body = {}) {
    try {
      const { job } = await post(`${base}/mods/${path}`, body);
      busy = label;
      return await followJob(job, (st) => (busy = st.detail || label));
    } catch (e) {
      say(e.message, true);
      return null;
    } finally {
      busy = '';
      await load();
    }
  }

  /** Identifies unknown jars; on its own once per server per visit. */
  async function identify(auto = false) {
    if (identifying) return;
    identifying = 'Identifying jars on CurseForge and Modrinth';
    try {
      const { job } = await post(`${base}/mods/identify`);
      const r = await followJob(job, (st) => (identifying = st.detail || identifying));
      const moved = r?.moved_to_curseforge ? `; ${r.moved_to_curseforge} now from CurseForge, like the pack` : '';
      if (!auto || r?.identified || r?.moved_to_curseforge) say((r.unknown ? `Identified ${r.identified}; ${r.unknown} still unknown` : `Identified ${r.identified}`) + moved);
      await load();
      checkUpdates(false);
    } catch (e) {
      if (!auto) say(e.message, true);
    } finally {
      identifying = '';
    }
  }

  async function checkUpdates(force) {
    if (left) return;
    checking = true;
    try {
      const r = await api(`${base}/mods/updates${force ? '?force=1' : ''}`);
      if (left) return;
      updates = r.updates;
      betas = r.betas || [];
      checkedAt = Date.now();
      tick = checkedAt;
      archived = new Set(r.archived || []);
      await load();
      if (left) return;
      // GitHub asked this panel to wait: its mods show what was seen earlier, so say so
      // instead of calling everything up to date.
      if (force && r.github_paused) say(r.github_paused);
      else if (force && !updates.length) say(hasPack ? 'Every mod added on top of the pack is up to date.' : 'Every mod is up to date.');
    } catch (e) {
      if (force) say(e.message, true);
    } finally {
      checking = false;
    }
  }

  /** One mod the pack ships, updated alone once the owner ticked that the
   * server will differ from players' copies (the same words as desktop). */
  async function updatePackMod(m) {
    const u = m.pack_update;
    const ok = await confirmPackChange(m.name, u.from, u.to);
    if (ok) applyUpdates([m.project_id], true);
  }

  async function applyUpdates(ids, pack = false) {
    updating = new Set([...updating, ...ids]);
    // `pack`: one mod the pack ships, named alone (the panel refuses more).
    const r = await run(ids.length === 1 ? 'Updating a server mod' : `Updating ${ids.length} server mods`, 'update', pack ? { project_ids: ids, pack: true } : { project_ids: ids });
    updating = new Set([...updating].filter((i) => !ids.includes(i)));
    if (r) {
      const n = r.updated.length;
      const along = r.brought?.length ? `, plus ${r.brought.join(' and ')}, needed for it` : '';
      // One held for a mod it needs says so, with a way to get that mod.
      const held = r.held?.[0];
      const rest = (r.failed || []).filter((f) => f !== held?.mod);
      const bad = (held ? ` ${held.why}.` : '') + (rest.length ? ` ${rest.length} ${held ? 'more ' : ''}not updated: ${rest.slice(0, 3).join(', ')}${rest.length > 3 ? '…' : ''}.` : '');
      const web = r.web ? ` ${r.web} only download from CurseForge's website: get them on its page and drop them in mods/.` : '';
      const done1 = !n && held && !rest.length && !web;
      const text = done1 ? `${held.why}.` : `${n === 1 && ids.length === 1 ? `Updated ${r.updated[0]}` : `Updated ${n}`}${along}.${bad}${web}${n && alive ? ' Restart the server to load them.' : ''}${n ? ' Undo from History.' : ''}`;
      say(text, !n, held?.name ? { label: `Find ${held.name}`, run: () => { hush(); seedBrowse(held.search); location.hash = browseHash('mods', server.id); } } : null);
      // The quiet green "Updated" mark, on the rows that did (the job
      // names them as the server knows them).
      const names = new Set(r.updated);
      const ok = r.updated_ids ?? ids.filter((i) => mods.some((m) => m.project_id === i && (names.has(m.name) || names.has(m.update?.name))));
      done = new Set([...done, ...ok]);
      reviewing = null;
      // Only the ones now in place leave the list (a failed or website-only
      // file is still to come); the rest stay listed while the check runs.
      if (updates) updates = updates.filter((u) => !ok.includes(u.project_id));
      checkUpdates(false);
      loadBackupCount();
    }
  }

  async function changed(big) {
    await load();
    if (big) {
      checkUpdates(false);
      loadBackupCount();
    }
  }

  // The switch only moves once the change is made (a question can cancel it).
  async function toggle(m, e) {
    e?.preventDefault();
    e?.stopPropagation();
    if (e && clickSwallowed()) return;
    if (await setOn(base, [m], !m.enabled)) await load();
  }

  // Remove, with Undo in its toast (it reloads the list once they're back).
  const drop = (list) => removeMods(base, list, alive, { onUndo: () => changed(true) });

  if (shared) {
    shared.want = null;
    Object.assign(shared, { list: () => data, chip: () => chip, show: (c) => (chip = c), reload: () => changed(true), peek: (file) => { const m = data?.mods?.find((x) => x.file === file); if (m) peek(m); } });
  }
  onDestroy(() => shared && Object.assign(shared, { list: null, chip: null, show: null, reload: null, peek: null }));

  async function bulk(kind) {
    const list = selMods;
    let ok = false;
    if (kind === 'on' || kind === 'off') ok = await setOn(base, list, kind === 'on');
    else if (kind === 'lock') ok = await setLocked(base, list.filter((m) => m.source), !allLocked);
    else if (kind === 'remove') ok = await drop(list);
    else if (kind === 'update') return (reviewing = offers(selUpdates));
    if (ok) {
      if (kind === 'remove') selected = new Set();
      changed(kind !== 'on' && kind !== 'off');
    }
  }

  /** An update on a row: a locked-out version only with Shift, as in desktop. */
  function updateOne(m, e) {
    if (clickSwallowed()) return;
    if (versionLocked(m) && !e?.shiftKey) return say('This version is locked: Shift+click Update to install it anyway.');
    if (packUp(m)) return updatePackMod(m);
    applyUpdates([m.project_id]);
  }

  async function lockVersion(m, lock) {
    if (await setVersionLock(base, m, lock ? (m.update || m.pack_update).file : null)) await load();
  }

  async function editConfig(m) {
    if (modForFile(m.file)) return openCfg(m);
    const files = await configFiles(base, m);
    if (!files) return;
    if (!files.length) return say(`No config files named after ${m.name} in config/.`);
    if (files.length === 1) return openEditor(files[0]);
    cfgPick = { mod: m, files };
  }

  function openEditor(f) {
    cfgPick = null;
    location.hash = `${here()}/server/${[server.id, 'edit', ...f.split('/')].map(encodeURIComponent).join('/')}`;
  }

  // Drag across rows, as in desktop: tick boxes tick as the pointer
  // crosses them; switches and Update buttons act on letting go.
  function tickDown(e, m, ix) {
    if (e.shiftKey) return;
    const on = !selected.has(m.file);
    startPick(e, {
      list: 'mods', kind: 'tick', ix, on, selected,
      keyAt: (i) => shown[i]?.file ?? null,
      onTick: (s) => (selected = s),
      label: tickLabel(on),
    });
  }
  function switchDown(e, m, ix) {
    const on = !m.enabled;
    // Only the switches that change.
    const keyAt = (i) => (shown[i] && shown[i].enabled !== on ? shown[i].file : null);
    startPick(e, {
      list: 'mods', kind: 'switch', ix, on, keyAt,
      label: countLabel(on ? 'Turning on' : 'Turning off', on ? 'All on' : 'All off'),
      onCommit: async (files) => {
        // All at once, so what they need is checked once, for the lot.
        if (await setOn(base, mods.filter((x) => files.includes(x.file)), on)) await load();
      },
    });
  }
  // Drag-updates pass over a locked version and one that stops loading.
  const sweepable = (m) => m && pending(m) && !updating.has(m.project_id) && !versionLocked(m) && !problems(m.update).length;
  function updateDown(e, m, ix) {
    startPick(e, {
      list: 'mods', kind: 'action', ix, on: true,
      keyAt: (i) => (sweepable(shown[i]) ? shown[i].project_id : null),
      label: countLabel('Updating', 'No updates'),
      onCommit: (ids) => applyUpdates(ids),
    });
  }
  const swSweep = $derived(sweeping('mods'));

  const order = $derived(shown.map((m) => m.file));

  function check(m, ix, e) {
    e.stopPropagation();
    if (clickSwallowed()) return e.preventDefault();
    const box = e.currentTarget;
    sel.tick(m.file, e, order);
    cursor = ix;
    // Shift+click on a ticked box keeps it ticked: the box flipped itself,
    // and the state didn't change, so nothing would put it back.
    setTimeout(() => (box.checked = selected.has(m.file)));
  }

  // A click puts the keys on the row; Ctrl also picks or unpicks it, Shift
  // picks every row from the last one clicked, like a file explorer.
  function rowClick(m, ix, e) {
    if (clickSwallowed() || e.target.closest('button, input, label, a, .nmlink')) return;
    cursor = ix;
    keys = false;
    rowsEl?.focus({ preventScroll: true });
    if (e.shiftKey || addKey(e)) sel.click(m.file, e, order);
    else {
      sel.anchor = m.file;
      sel.cursor = m.file;
    }
  }

  function peek(m, e) {
    e?.stopPropagation();
    cfgFor = null;
    authorFor = null;
    picked = picked?.file === m.file ? null : peekOf(m);
  }

  /** Opens (or closes) the side panel with everything this mod's author made. */
  function openAuthor(m, e) {
    e?.stopPropagation();
    cfgFor = null;
    picked = null;
    authorFor = authorFor?.pid === m.project_id ? null : { pid: m.project_id, name: m.author, source: m.source };
  }

  /** Moves the key cursor (clamped) and scrolls its row into view. */
  function moveCursor(ix) {
    if (!shown.length) return;
    cursor = Math.max(0, Math.min(shown.length - 1, ix));
    keys = true;
    const sc = rowsEl?.closest('.scroll');
    if (!sc) return;
    const v = sc.getBoundingClientRect();
    const top = rowsEl.getBoundingClientRect().top - v.top + sc.scrollTop + cursor * ROW;
    // Room for the floating selection bar.
    const room = v.height - (selMods.length ? 70 : 8);
    if (top < sc.scrollTop + 40) sc.scrollTop = top - 40;
    else if (top + ROW > sc.scrollTop + room) sc.scrollTop = top + ROW - room;
  }

  function tableKey(e) {
    if (e.target.closest('input, button, a, label, select')) return;
    // Shift+Up / Down stretch the picks from the last row clicked.
    if (e.shiftKey && !addKey(e) && (e.key === 'ArrowUp' || e.key === 'ArrowDown')) {
      sel.cursor = shown[cursor]?.file ?? null;
      const k = sel.step(e.key === 'ArrowUp' ? -1 : 1, true, order);
      if (k != null) moveCursor(order.indexOf(k));
      return e.preventDefault();
    }
    // Ctrl+A picks every row shown; Delete removes the picked ones.
    if ((addKey(e) && e.key.toLowerCase() === 'a') || e.key === 'Delete') return sel.onKey(e, order, { arrows: false, onDelete: () => bulk('remove') });
    const steps = { ArrowUp: -1, ArrowDown: 1, PageUp: -10, PageDown: 10 };
    if (e.key in steps) moveCursor((cursor < 0 ? -1 : cursor) + steps[e.key]);
    else if (e.key === 'Home') moveCursor(0);
    else if (e.key === 'End') moveCursor(shown.length - 1);
    else if (e.key === ' ' && shown[cursor]) toggle(shown[cursor]);
    else if (e.key === 'Enter' && shown[cursor]) (authorFor = null, picked = peekOf(shown[cursor]));
    else return;
    e.preventDefault();
  }

  function checkAll() {
    selected = allShownPicked ? new Set() : new Set(shown.map((m) => m.file));
  }

  // Dates read newest first; text reads A to Z.
  function setSort(col) {
    sort = sort.col === col ? { col, desc: !sort.desc } : { col, desc: col === 'added' };
  }

  /** Moves column `c` to where `to` is, as desktop's move_col. */
  function moveCol(c, to) {
    if (c === to) return;
    const o = colOrder.filter((k) => k !== c);
    const from = colOrder.indexOf(c);
    let at = o.indexOf(to);
    // Dropped on a column to its right: after it; to its left: before it.
    if (at >= from) at += 1;
    o.splice(Math.min(at, o.length), 0, c);
    colOrder = o;
  }

  function setColHidden(c, hide) {
    colHidden = hide ? [...colHidden.filter((k) => k !== c), c] : colHidden.filter((k) => k !== c);
  }

  function resetCols() {
    colOrder = [...COLS];
    colHidden = [];
  }

  // Dragging a header: its name follows the pointer and the header it's
  // over shows where it lands. A drag isn't also a click (a sort).
  let colDrag = $state(null);
  let dragClicked = false;
  function headDown(e, c) {
    if (e.button !== 0) return;
    const sx = e.clientX;
    const sy = e.clientY;
    let moving = false;
    const move = (ev) => {
      if (!moving && Math.hypot(ev.clientX - sx, ev.clientY - sy) < 5) return;
      moving = true;
      const t = document.elementFromPoint(ev.clientX, ev.clientY)?.closest('.th [data-col]');
      const on = t && t.dataset.col !== c ? t.dataset.col : null;
      colDrag = { col: c, x: ev.clientX, y: ev.clientY, on, after: !!on && colOrder.indexOf(on) > colOrder.indexOf(c) };
    };
    const end = (ev) => {
      removeEventListener('pointermove', move);
      removeEventListener('pointerup', end);
      removeEventListener('pointercancel', end);
      if (!moving) return;
      if (ev.type === 'pointerup' && colDrag?.on) moveCol(c, colDrag.on);
      colDrag = null;
      dragClicked = true;
      setTimeout(() => (dragClicked = false));
    };
    addEventListener('pointermove', move);
    addEventListener('pointerup', end);
    addEventListener('pointercancel', end);
  }
  function headClick(c) {
    if (!dragClicked) setSort(c);
  }

  // The columns menu: under its button, or at the pointer on right-click.
  let colMenu = $state(null);
  function openColMenu(e) {
    e.preventDefault();
    e.stopPropagation();
    menu = null;
    const w = 250;
    const h = 380;
    const r = e.type === 'click' ? e.currentTarget.getBoundingClientRect() : null;
    const x = r ? r.right - w : e.clientX;
    const y = r ? r.bottom + 4 : e.clientY;
    colMenu = { x: Math.max(8, Math.min(x, innerWidth - w - 8)), y: Math.max(8, Math.min(y, innerHeight - h - 8)) };
  }

  function clearFilters() {
    filter = '';
    chip = 'all';
    onlyYours = false;
    onlyCfg = false;
  }

  // The ⋯ button opens it under itself; right-click at the pointer.
  function openMenu(m, e) {
    e.preventDefault();
    e.stopPropagation();
    colMenu = null;
    const w = 250;
    const h = 400;
    const r = e.type === 'click' ? e.currentTarget.getBoundingClientRect() : null;
    const x = r ? r.right - w : e.clientX;
    const y = r ? r.bottom + 4 : e.clientY;
    menu = { m, x: Math.max(8, Math.min(x, innerWidth - w - 8)), y: Math.max(8, Math.min(y, innerHeight - h - 8)) };
  }

  // Escape: a menu closes first; then the picks go (not while a dialog is up).
  function escape(e) {
    if (e.key !== 'Escape') return;
    if (menu || colMenu || addMenu) {
      menu = null;
      colMenu = null;
      addMenu = null;
    } else if (!versionsFor && !reviewing && !cfgPick && !loaderOpen && !document.querySelector('.dialog-back') && !e.target.closest?.('input, textarea')) selected = new Set();
  }

  // Add content browses; its arrow (under the button) or a right-click
  // (at the pointer) opens the other ways to add.
  function openAdd(e) {
    e.stopPropagation();
    if (e.type === 'contextmenu') {
      e.preventDefault();
      menu = null;
      colMenu = null;
      addMenu = { x: e.clientX, y: e.clientY };
      return;
    }
    const r = e.currentTarget.parentElement.getBoundingClientRect();
    addMenu = addMenu ? null : { x: r.left, y: r.bottom + 4 };
  }

  async function unfollow(m) {
    try {
      await post(`${base}/mods/source/unfollow`, { file: m.file });
      say(`${m.name} no longer follows its source.`);
      changed(true);
    } catch (e) {
      say(e.message, true);
    }
  }

  async function act(f) {
    const m = menu.m;
    menu = null;
    await f(m);
  }

  async function editMeta() {
    const v = await ask('Minecraft version and loader', `${data.game_version} ${data.loader}`.trim(), {
      body: 'Used to pick mod files. For example: 1.21.1 neoforge-21.1.259 (or fabric, quilt, forge-47.4.0).',
      ok: 'Save',
    });
    if (!v) return;
    const [game_version, loader = ''] = v.trim().split(/\s+/);
    try {
      await api(`${base}/mods/meta`, { method: 'PUT', body: { game_version, loader } });
      load();
    } catch (e) {
      say(e.message, true);
    }
  }

  async function first() {
    picked = null;
    authorFor = null;
    updates = null;
    betas = [];
    data = null;
    selected = new Set();
    done = new Set();
    cursor = -1;
    catTries = 0;
    await load();
    loadBackupCount();
    const key = `hopperd-identified-${sid}`;
    let did = false;
    try {
      did = sessionStorage.getItem(key) === '1';
      sessionStorage.setItem(key, '1');
    } catch {
      // private mode: identify every visit
    }
    // The pack's own jars too: they aren't "Unknown", but may have no name or icon yet.
    if (base0.some((m) => !m.source && !isShown(m)) && !did) identify(true);
    else checkUpdates(false);
  }

  // Once per server: first() reads state, which must not
  // make this run again.
  $effect(() => {
    sid;
    untrack(first);
  });

  const SIDE = { client: [Monitor, 'Client only: players need it, the server usually doesn\'t'], server: [ServerIcon, 'Server only'], both: [ArrowLeftRight, 'Client and server: both need it'] };
  // No side given: a dimmed question mark in the same slot, so it doesn't look like a bug.
  const SIDE_UNKNOWN = [CircleQuestionMark, "Side unknown: the mod doesn't say if it's needed on the server"];
  const sideOf = (m) => SIDE[m.side] || SIDE_UNKNOWN;
  // CurseForge doesn't tag it, Modrinth does: say so where the side shows.
  const fromMr = (m) => (SIDE[m.side] ? ({ modrinth: ' (from Modrinth)', jar: ' (from the jar)' }[m.side_from] ?? '') : '');
  const sideTip = (m) => (fromMr(m) ? sideOf(m)[1].replace(/^[^:]*/, (h) => h + fromMr(m)) : sideOf(m)[1]);
  // Desktop's tags: Client only (gold), Server only (blue), Client + server.
  const SIDE_TAG = { client: ['Client only', 'warnc'], server: ['Server only', 'info'], both: ['Client + server', ''] };
  const ON_HEAD = "Disabled keeps the file but the server doesn't load it (renamed to .disabled). Click to sort.";
  const SIDE_HEAD = 'Where the mod runs:\nClient only: players need it\nServer only\nClient and server: both need it\nHover a row\'s icon for more. Click to sort.';
  const HEADS = { author: ['Author', ''], side: ['Side', SIDE_HEAD], on: ['Enabled', ON_HEAD], added: ['Added', ''] };
  const site = (m) => ((m.source || m.shown_source) === 'modrinth' ? 'Modrinth' : m.source === 'link' ? m.src_label : 'CurseForge');
  // On CurseForge or Modrinth (a mod from GitHub or a link is neither).
  const onSite = (m) => m.source === 'curseforge' || m.source === 'modrinth';
  const isNew = (m) => !!m.date_added && Date.now() - new Date(m.date_added).getTime() < 3 * 86400000;
  const browseOf = (m) => (m.source === 'modrinth' ? m.mr_project : onSite(m) ? m.project_id : '');
  // A mod named in an update's "breaks X", for its icon and side panel.
  const byName = (n) => mods.find((m) => m.name === n) || null;
  // The author is a link when the mod is a CurseForge or Modrinth project (the panel lists their projects from it).
  const authorLink = (m) => !!m.author && onSite(m) && !!m.project_id && m.project_id !== '0';
  const nameTip = (m) => [m.author ? `by ${m.author}` : '', 'Details'].filter(Boolean).join('\n');

  // Changed elsewhere (another tab, Hopper desktop, on disk): show it.
  $effect(() => onChange(sid, ['mods'], () => Promise.all([load(), loadBackupCount()])));

  // Changed elsewhere (another tab, Hopper desktop, on disk): show it.
  $effect(() => followConfigs(sid));
</script>

<svelte:window onclick={() => { menu = null; colMenu = null; addMenu = null; }} oncontextmenu={() => { menu = null; colMenu = null; addMenu = null; }} onkeydown={escape} />

{#snippet sortHead(col, label, cls, tip)}
  <button class={cls} class:act={sort.col === col} title={tip} onclick={() => setSort(col)}>{label}{#if sort.col === col}{#if sort.desc}<ArrowDown size={11} />{:else}<ArrowUp size={11} />{/if}{/if}</button>
{/snippet}

<!-- A movable column's header: click sorts, drag moves it. -->
{#snippet colHead(c)}
  {@const [label, tip] = HEADS[c]}
  <button class="c-{c} mv" class:act={sort.col === c} class:dragged={colDrag?.col === c} class:dropl={colDrag?.on === c && !colDrag.after} class:dropr={colDrag?.on === c && colDrag.after}
    data-col={c} title={tip} onpointerdown={(e) => headDown(e, c)} onclick={() => headClick(c)}>{label}{#if sort.col === c}{#if sort.desc}<ArrowDown size={11} />{:else}<ArrowUp size={11} />{/if}{/if}</button>
{/snippet}

<!-- A row's cell in a movable column. -->
{#snippet modCell(c, m, ix, swOn)}
  {#if c === 'author'}{#if authorLink(m)}<button class="c-author by ell" class:on={authorFor?.pid === m.project_id} title="Everything {m.author} made" onclick={(e) => openAuthor(m, e)}>{m.author}</button>{:else}<span class="c-author muted ell" title={m.author}>{m.author}</span>{/if}
  {:else if c === 'side'}{@const I = sideOf(m)[0]}<span class="c-side muted" class:unk={!SIDE[m.side]} title={sideTip(m)}><I size={13} /></span>
  {:else if c === 'on'}<span class="c-on"><label class="switch" class:pend={swOn !== m.enabled} title={m.enabled ? 'Turn off' : 'Turn on'} onpointerdown={(e) => switchDown(e, m, ix)}><input type="checkbox" checked={swOn} onclick={(e) => toggle(m, e)} /><span></span></label></span>
  {:else}<span class="c-added muted" title={dateOf(m.date_added)}>{ago(m.date_added)}</span>{/if}
{/snippet}

{#snippet cfKeyForm()}<CfKey inline onSaved={() => { load(); checkUpdates(true); }} />{/snippet}

<DropJars {server} onAdded={() => { load(); identify(true); }} />
<div class="card">
  <nav class="subtabs">
    <button class="tab" class:tab-sel={sub === 'mods'} onclick={() => (sub = 'mods')}>Mods{data ? ` ${mods.length}` : ''}</button>
    <button class="tab" class:tab-sel={sub === 'backups'} onclick={() => (sub = 'backups')}>History{backupCount ? ` ${backupCount}` : ''}</button>
    <span class="sp"></span>
    {#if data}
      <button class="chip meta" title={/^(neoforge|forge|fabric|quilt)/i.test(data.loader || '') ? 'Loader versions and changelog' : 'Minecraft version and loader: change'} onclick={() => (/^(neoforge|forge|fabric|quilt)/i.test(data.loader || '') ? (loaderOpen = true) : editMeta())}><Settings2 size={11} />{data.game_version || 'version?'} · {data.loader || 'loader?'}</button>
      {#if data.pack}<span class="chip acc" title="Pack mods update through Update from server pack, or one at a time from their row">{data.pack}</span>{/if}
    {/if}
  </nav>

  {#if sub === 'backups'}
    <ModBackups {server} onChanged={() => { load(); loadBackupCount(); checkUpdates(false); }} />
  {:else if data && !mods.length}
    <!-- Truly empty: no toolbar or columns, the same empty state as every content tab (desktop's empty_top). -->
    <div class="empty-state top"><span class="es-ic"><Package size={20} /></span><b>No mods yet</b><p>Add content finds mods for this server, or drop .jar files on the window.</p><div class="row" style="justify-content:center"><a class="btn sm pri" href="#{browseHash('mods', server.id)}"><Plus size={13} />Add mods</a>{#if srcOn}<button class="btn sm" onclick={() => (sourceFor = { follow: null })}><Link size={13} />From GitHub or a link…</button>{/if}</div></div>
  {:else}
    <!-- Laid out as desktop's: actions, search, what's listed (Filter), in what order (Sort). -->
    <div class="row toolbar">
      <!-- The arrow only shows with mods from links on: Browse is then the only way to add. -->
      {#if srcOn}<span class="addsplit"><a class="btn sm" href="#{browseHash('mods', server.id)}" title="Add content" oncontextmenu={openAdd}><Plus size={13} /><span class="lb">Add content</span></a><button class="btn sm" title="Other ways to add" aria-label="Other ways to add" aria-haspopup="menu" aria-expanded={!!addMenu} onclick={openAdd}><ChevronDown size={12} /></button></span>{:else}<a class="btn sm" href="#{browseHash('mods', server.id)}" title="Add content"><Plus size={13} /><span class="lb">Add content</span></a>{/if}
      <span class="row upd">
        <!-- The last check's results stay up while a new one runs; with results on screen the refresh button spins instead, so nothing moves. -->
        <!-- Update all and the check button are one split button; with nothing to update the check button stands alone. -->
        {#if pendingUpdates.length}<span class="usplit"><button class="btn sm pri" disabled={!!busy} title="Review {pendingUpdates.length === 1 ? '1 update' : `${pendingUpdates.length} updates`}, then update" onclick={() => (reviewing = pendingUpdates)}><Download size={13} /><span class="lb">Update all (</span>{pendingUpdates.length}<span class="lb">)</span></button><button class="btn sm pri icon" disabled={checking} aria-label="Check for updates" title={checking ? 'Checking for updates' : `Check for updates${checkedAgo ? ` · checked ${checkedAgo}` : ''}`} onclick={() => checkUpdates(true)}><span class:spin={checking} class="rf"><RefreshCw size={13} /></span></button></span>
        {:else}{#if updates && !checking && nPack}<!-- Only the pack's own mods have newer files: not "Up to date", and a click lists them. --><button class="btn sm ghost pkn" title="These mods come with the pack. Update one on its own from its row; the pack's players keep the pack's version." onclick={() => (chip = 'pack')}><Package size={13} /><span class="pk-full">{packModsLabel(nPack, data?.pack_newer)}</span><span class="pk-short">{packModsLabel(nPack, null, true)}</span></button>
        {:else if updates && !checking}<span class="small okt row lb"><CircleCheck size={14} />Up to date</span>{/if}
        <button class="btn sm ghost icon" disabled={checking} aria-label="Check for updates" title={checking ? 'Checking for updates' : `Check for updates${checkedAgo ? ` · checked ${checkedAgo}` : ''}`} onclick={() => checkUpdates(true)}><span class:spin={checking} class="rf"><RefreshCw size={13} /></span></button>{/if}
        {#if checking && !pendingUpdates.length}<span class="small muted row"><span class="spinner blue"></span>Checking for updates</span>{/if}
      </span>
      <span class="vr"></span>
      <div class="input find"><Search size={13} /><input use:rightClear placeholder="Search" bind:value={filter} />{#if filter}<button class="clr" title="Clear" onclick={() => (filter = '')}><X size={12} /></button>{/if}</div>
      <div class="seg icons fr" role="group" aria-label="Filter" onkeydown={railKey}>
        {#each rail as r, i (r.k)}
          {#if r.tog && !rail[i - 1]?.tog}<span class="sep"></span>{/if}
          <button class="si" class:tog={r.tog} style:--bw={String(r.n ?? 0).length} aria-pressed={r.on} aria-label="{r.label}, {r.n}" data-tip="{r.label} · {r.n}" onclick={() => railPick(r.k)}>
            <span class="ico"><r.icon size={14} />{#if r.k === 'updates' && r.n && !r.on}<span class="bdg"><i>{r.n}</i></span>{/if}</span><span class="lbw"><span><span class="rl">{r.label}</span><span class="ct">{r.n}</span></span></span>
          </button>
        {/each}
      </div>
      <SortMenu choices={SORTS} {sort} bind:updatesFirst bind:yoursFirst {hasPack} onSort={setSort} />
      <span class="sp"></span>
      {#if counts.unknown}<button class="btn sm ghost" disabled={!!identifying} onclick={() => identify(false)} title="Look jars up on CurseForge and Modrinth"><ScanSearch size={13} /><span class="lb">Identify </span>{counts.unknown}</button>{/if}
      {#if srcOn && counts.unknown}<button class="btn sm ghost" onclick={() => (finding = true)} title="Jars that link to their GitHub repo can follow it for updates"><Link size={13} /><span class="lb">Find sources for </span>{counts.unknown}<span class="lb"> unknown mod{counts.unknown === 1 ? '' : 's'}</span></button>{/if}
      <ModProfiles {base} {alive} onChanged={() => changed(false)} />
    </div>
    <!-- The notes go to the notice slot above the server's tabs. -->
    {#if identifyingShown.shown}<Notice id="mods-identifying" tier="info" icon={ScanSearch} title={identifying || lastIdentifying} subject="Names, icons and updates fill in when it's done" />{/if}
    {#if showSourcesHint({ known: srcKnown, allowed: srcOn, chip, unknown: counts.unknown, closed: srcHintClosed })}
      <Notice id="mods-src-hint" tier="info" title="Their sources may not have come along" subject="Mods from links is off" onclose={() => (srcHintClosed = true)}>
        {#snippet primary(fit)}<a class={mainClass(fit)} href="#/settings/content">{fit.narrow ? 'Turn on' : 'Turn it on in Settings'}</a>{/snippet}
      </Notice>
    {/if}
    {#if busy}<div class="busy small"><span class="spinner"></span>{busy}</div>{/if}
    {#if data && !data.curseforge}
      <Notice id="mods-cf-key" tier="info" title="CurseForge needs an API key" subject="For search, identify and updates. Modrinth works without one" details={cfKeyForm}>
        {#snippet primary(fit)}<a class={mainClass(fit)} href="https://console.curseforge.com/" target="_blank" rel="noreferrer" title="Opens console.curseforge.com: sign in, open API keys and copy your key">Get a key</a>{/snippet}
      </Notice>
    {/if}

    <div class="split">
      <div class="list" class:sidein={hasSide && !cols.includes('side')} class:narrow class:foldup={foldUp} class:folded={foldDel} style:--cols={gridCols} bind:clientWidth={listW}>
        <div class="tr th" oncontextmenu={openColMenu} role="row" tabindex="-1">
          <span class="c-ck"><input type="checkbox" checked={allShownPicked} onchange={checkAll} title="Select all shown" /></span>
          <span></span>
          {@render sortHead('name', 'Name', 'c-name', '')}
          <span class="c-act"></span>
          {#each cols as c (c)}{@render colHead(c)}{/each}
          <span class="c-end row"><button class="ib" class:on={!!colMenu} title="Columns · or right-click a header" aria-haspopup="menu" aria-expanded={!!colMenu} onclick={(e) => (colMenu ? (e.stopPropagation(), (colMenu = null)) : openColMenu(e))}><Columns3 size={14} /></button></span>
        </div>
        <div class="rows" data-pick-list="mods" bind:this={rowsEl} style:height="{shown.length * ROW}px" role="grid" tabindex="0"
          onkeydown={tableKey} onfocus={() => (focused = true)} onblur={() => (focused = false)}
          onpointermove={() => keys && (keys = false)}>
        <div class="win" style:transform="translateY({win.a * ROW}px)">
        {#each visible as m, vi (m.file)}
          {@const ix = win.a + vi}
          {@const up = pending(m) ? m.update : packUp(m) ? m.pack_update : null}
          {@const po = packUp(m)}
          {@const vl = versionLocked(m)}
          {@const breaking = !!problems(up).length && !vl}
          {@const brk = up?.breaks || []}
          {@const swOn = swSweep === 'switch' && swept('mods', ix) ? pick.on : m.enabled}
          {@const sel = selected.has(m.file)}
          {@const ver = up ? null : m.short_version || m.version}
          {@const cats = m.categories || []}
          <div class="tr mod row-hover" class:off={!m.enabled} class:row-sel={sel} class:sel class:peeked={picked?.file === m.file && !sel} class:menu={menu?.m === m}
            class:kc={focused && cursor === ix} class:keys={keys && cursor === ix} class:yours={yours(m)} role="row" tabindex="-1" data-pick-ix={ix}
            onclick={(e) => rowClick(m, ix, e)}
            onkeydown={() => {}}
            oncontextmenu={(e) => openMenu(m, e)}>
            <span class="c-ck"><input type="checkbox" checked={sel} onpointerdown={(e) => tickDown(e, m, ix)} onclick={(e) => check(m, ix, e)} /></span>
            <button class="nmlink thumb" title={nameTip(m)} onclick={(e) => peek(m, e)}>{#if m.icon}<img src={m.icon} alt="" width="30" height="30" loading="lazy" />{:else}<span class="ph sm"></span>{/if}</button>
            <div class="c-name">
              <div class="nm">
                <button class="nmlink ell" title={nameTip(m)} onclick={(e) => peek(m, e)}>{m.name}</button>
                {#if hasSide}{@const I = sideOf(m)[0]}<span class="side-in muted" class:unk={!SIDE[m.side]} title={sideTip(m)}><I size={12} /></span>{/if}
                {#if m.locked}<span class="lk" title="Updates ignored. Right-click to allow them."><Lock size={11} /></span>{/if}
              </div>
              <div class="tags">
                <!-- The version chip keeps its room: tags that don't fit whole fold into "+n", last first. -->
                <span class="tagrow" use:fitTags>
                {#if isNew(m) && !yours(m)}<span class="chip tag okc">New</span>{/if}
                {#if yours(m)}<span class="yours" title="Not from the pack: you added this"><span class="own"><Plus size={10} />Your mod</span></span>{/if}
                {#if isUnknown(m)}<span class="chip tag">Unknown</span>{/if}
                {#if m.doubt}<span class="chip tag warnc" title={m.doubt}>May not work</span>{/if}
                {#if SIDE_TAG[m.side]}<span class="chip tag {SIDE_TAG[m.side][1]}" title={fromMr(m) ? `${SIDE_TAG[m.side][0]}${fromMr(m)}` : undefined}>{SIDE_TAG[m.side][0]}</span>{/if}
                {#if !(up && (vl || breaking))}
                  {#each cats.slice(0, 2) as c (c)}<span class="chip tag">{c}</span>{/each}
                  {#if cats.length > 2}<span class="tiny muted" title={cats.slice(2).join(', ')}>+{cats.length - 2}</span>{/if}
                {/if}
                {#if m.source === 'modrinth' && !m.cf_shipped}<span class="chip tag mr">Modrinth</span>{/if}
                {#if m.src_label}<span class="chip tag info">{m.src_label}</span>{/if}
                <!-- An older copy kept turned off beside this one: the mod used to list twice. -->
                {#if m.extra_files?.length}<button class="chip tag warnc" title={`Also here, turned off: ${m.extra_files.join(', ')}. It's an older copy of this mod, so the list showed the mod twice. Click to remove ${m.extra_files.length === 1 ? 'it' : 'them'}.`} onclick={async (e) => { e.stopPropagation(); if (await drop(m.extra_files.map((f) => ({ file: f, name: `${m.name} (old copy)` })))) changed(true); }}>{m.extra_files.length === 1 ? 'Old copy' : `${m.extra_files.length} old copies`}</button>{/if}
                {#if srcOn && isUnknown(m) && !m.from_pack}<button class="srcp" onclick={(e) => { e.stopPropagation(); sourceFor = { follow: m }; }}>Add a source to get updates</button>{/if}
                {#if srcOn && m.src_trusted === false}<button class="srcp" onclick={(e) => { e.stopPropagation(); trustSource(m); }}>Turn on updates from {m.src_publisher}</button>{/if}
                {#if up?.changed}<span class="chip tag bad" title="The file of the installed release was replaced at its source without a new release. Hopper won't install it on its own; install it from Versions if you trust the change.">Changed at source</span>{/if}
                <span class="chip tag fold" style="visibility: hidden"></span>
                </span>
                {#if up}
                  <button class="vchip upc" class:warnv={breaking} class:lockv={vl} title={`${m.file}
Change version`} onclick={(e) => { e.stopPropagation(); versionsFor = m; }}><span class="ell muted">{up.from}</span><ArrowRight size={10} /><b class="ell">{up.to}</b><span class="chev"><ChevronDown size={10} /></span></button>
                  <!-- Lock / breaks chips after the version chip fold into their own "+n" like the tags before it. -->
                  {#if vl || breaking}<span class="tagrow post" use:fitTags>
                  {#if vl}<button class="chip tag lockt" title="{up.to} is locked: you keep this version. Click to unlock." onclick={(e) => { e.stopPropagation(); lockVersion(m, false); }}><Lock size={10} />{up.to} locked</button>
                  {:else if breaking}
                    {#if brk.length}{@const bm = byName(brk[0].name)}<button class="chip tag brk" title={brk.map((b) => `${b.name} needs ${b.needs}`).join('; ')} onclick={(e) => { e.stopPropagation(); if (bm) peek(bm); }}>breaks {#if bm?.icon}<img src={bm.icon} alt="" width="12" height="12" />{/if}<span class="ell">{brk[0].name}</span>{#if brk.length > 1}<span>+{brk.length - 1}</span>{/if}</button>{/if}
                    <button class="chip tag lockt" title="Keep this version: the update stays listed, but only installs with Shift+click" onclick={(e) => { e.stopPropagation(); lockVersion(m, true); }}><Lock size={10} />Lock {up.to}</button>{/if}
                  <span class="chip tag fold" style="visibility: hidden"></span></span>{/if}
                {:else if ver}
                  {#if m.source}<button class="vchip" title={`${m.file}
Change version`} onclick={(e) => { e.stopPropagation(); versionsFor = m; }}><span class="ell">{ver}</span><span class="chev"><ChevronDown size={10} /></span></button>
                  {:else}<span class="vchip plain" title={m.file}><span class="ell">{ver}</span></span>{/if}
                {/if}
              </div>
            </div>
            <div class="c-act">
              {#if foldUp}
              {:else if done.has(m.project_id)}<span class="okt small row"><CircleCheck size={13} />Updated</span>
              {:else if up}
                {#if isArchived(m)}<span class="archw" title="The author archived this version. Update to get the newer one."><TriangleAlert size={14} /></span>{/if}
                <div class="splitb" class:warnb={breaking} class:lockb={vl}>
                  <button class="lead" class:lit={swSweep === 'action' && swept('mods', ix)} disabled={updating.has(m.project_id) || !!busy}
                    title={vl ? `${up.to} is locked: you keep ${up.from}.\nShift+click to update anyway, or click the lock tag to unlock.` : breaking ? `${up.from}  →  ${up.file}\nThis stops the server loading: ${problems(up).join('; ')}` : !m.enabled ? `${up.from}  →  ${up.file}\nIt stays disabled after updating: turn it on in the On column.` : po ? `${up.from}  →  ${up.file}\nThe pack ships this mod: updating it here makes the server differ from players' copies.` : `${up.from}  →  ${up.file}`}
                    onpointerdown={(e) => sweepable(m) && updateDown(e, m, ix)} onclick={(e) => updateOne(m, e)}>{#if updating.has(m.project_id)}<span class="spinner"></span>Updating{:else}{#if vl}<Lock size={12} />{:else if breaking}<TriangleAlert size={12} />{:else}<Download size={12} />{/if}Update{/if}</button>
                  <button onclick={() => (versionsFor = m)}>What changed</button>
                </div>
              {:else if m.source}
                {#if isArchived(m)}<span class="chip tag warnc" title="The author archived this version. No newer version on CurseForge.">Archived</span>{/if}
                {#if betaOf(m)}{@const b = betaOf(m)}<button class="btn sm ghost betab" title="A beta is out: {b.file}&#10;Click to see what changed." onclick={() => showBeta(m, b)}><FlaskConical size={13} /><span class="betal">Beta available</span></button>
                {:else}<button class="btn sm ghostcl" onclick={() => (versionsFor = m)} title="Versions and changelogs"><ScrollText size={12} />Changelog</button>{/if}
              {/if}
            </div>
            {#each cols as c (c)}{@render modCell(c, m, ix, swOn)}{/each}
            <span class="c-end row">
              {#if cfg.sid === sid}{@const cm = modForFile(m.file)}{#if cm}<button class="ib cfg" class:chg={cm.changed > 0} class:on={cfgFor?.file === m.file} title={cm.changed ? `Config: ${cm.changed} setting${cm.changed === 1 ? '' : 's'} not at default` : 'Config'} aria-label="{m.name} config" onclick={(e) => openCfg(m, e)}><SlidersHorizontal size={13} /></button>{/if}{/if}
              <button class="ib more" title="More" onclick={(e) => openMenu(m, e)}><Ellipsis size={14} /></button>
              {#if !foldDel}<button class="ib del" title="Remove (undo from History)" onclick={async (e) => { e.stopPropagation(); if (await drop([m])) changed(true); }}><Trash2 size={13} /></button>{/if}
            </span>
          </div>
        {/each}
        </div>
        </div>
        {#if !data}
          <div class="skels">{#each [0, 1, 2, 3, 4, 5] as i (i)}<div class="skel"><i></i></div>{/each}</div>
        {:else if !shown.length}
          {@const filtered = !!filter.trim() || chip !== 'all' || onlyCfg || (onlyYours && hasPack)}
          {#if chip === 'updates' && !filter.trim() && !(onlyYours && hasPack) && nPack}
            <!-- Only the pack's own mods have newer files: say so, and list them. -->
            <div class="empty-state"><span class="es-ic"><CircleCheck size={20} /></span><b>Your mods are up to date</b><p>Some mods the pack ships have newer files. They update one at a time.</p><button class="btn sm" onclick={() => (chip = 'pack')}>Newer than the pack ships ({nPack})</button></div>
          {:else if chip === 'updates' && !filter.trim() && !(onlyYours && hasPack)}
            <div class="empty-state"><span class="es-ic"><CircleCheck size={20} /></span><b>All up to date</b><p>Every item here is on its newest version.</p><button class="btn sm" onclick={() => (chip = 'all')}>Show all</button></div>
          {:else if filtered}
            <div class="empty-state"><span class="es-ic"><Search size={20} /></span><b>Nothing matches</b><p>No item here fits the search and filters.</p><button class="btn sm" onclick={clearFilters}>Clear search and filters</button></div>
          {:else}
            <div class="empty-state"><span class="es-ic"><Package size={20} /></span><b>No mods yet</b><p>Add content finds mods for this server, or drop .jar files on the window.</p><div class="row" style="justify-content:center"><a class="btn sm pri" href="#{browseHash('mods', server.id)}"><Plus size={13} />Add mods</a>{#if srcOn}<button class="btn sm" onclick={() => (sourceFor = { follow: null })}><Link size={13} />From GitHub or a link…</button>{/if}</div></div>
          {/if}
        {/if}
      </div>
      {#if authorFor}<AuthorPeek project={authorFor.pid} name={authorFor.name} source={authorFor.source} {mods} onClose={() => (authorFor = null)} onOpenMod={(m) => { authorFor = null; picked = peekOf(m); }} />
      {:else if cfgFor && cfgMod}<ModConfigPanel {server} mod={cfgFor} cmod={cfgMod} onClose={() => (cfgFor = null)} onOpenPage={openConfigs ? () => openConfigs(cfgMod.key) : null} />
      {:else if pickedMod}<ModPeek {server} mod={pickedMod} onClose={() => (picked = null)} onChanged={changed} onUpdate={(m) => updateOne(m)} onFollow={(m) => (sourceFor = { follow: m })} onAuthor={authorLink(pickedMod) ? () => openAuthor(pickedMod) : null} onConfig={cfg.sid === sid && modForFile(pickedMod.file) ? () => openCfg(pickedMod) : null} />{/if}
    </div>

    {#if selMods.length}
      <!-- Floats over the table, bottom centre, so the list doesn't jump. -->
      <SelectionBar n={selMods.length} onDelete={() => bulk('remove')} deleteLabel="Remove" deleteTitle="Kept in .hopper-backups (Mods › History)" onClear={() => (selected = new Set())}>
        <button class="btn sm ghost" onclick={() => bulk('on')}><CircleCheck size={13} />Enable</button>
        <button class="btn sm ghost" onclick={() => bulk('off')}><CircleOff size={13} />Disable</button>
        {#if selMods.some((m) => m.source)}<button class="btn sm ghost" title={allLocked ? 'Allow updates again' : 'Keep this version: updates are ignored'} onclick={() => bulk('lock')}>{#if allLocked}<LockOpen size={13} />Unlock{:else}<Lock size={13} />Lock{/if}</button>{/if}
        {#if selUpdates.length}<button class="btn sm pri" disabled={!!busy} onclick={() => bulk('update')}><Download size={13} />Update {selUpdates.length}</button>{/if}
      </SelectionBar>
    {/if}
  {/if}
</div>

{#if menu}
  {@const m = menu.m}
  {@const mup = pending(m) ? m.update : packUp(m) ? m.pack_update : null}
  {@const mvl = versionLocked(m)}
  <div class="ctx popover menu" style:left="{menu.x}px" style:top="{menu.y}px" role="menu" tabindex="-1" onclick={(e) => e.stopPropagation()} onkeydown={() => {}}>
    {#if foldUp && mup}<button class="menu-item" disabled={updating.has(m.project_id) || !!busy} onclick={(e) => act((m) => updateOne(m, e))}><Download size={13} /><span class="ell">Update to {mup.to}</span></button><div class="menu-sep"></div>{/if}
    {#if m.source && browseOf(m)}<a class="menu-item" href="#{browseHash('mods', server.id)}/{m.source}/{encodeURIComponent(browseOf(m))}" onclick={() => (menu = null)}><Search size={13} />Open in Browse</a>
    {:else if shownBrowse(m)}{@const sb = shownBrowse(m)}<a class="menu-item" href="#{browseHash('mods', server.id)}/{sb.source}/{encodeURIComponent(sb.id)}" onclick={() => (menu = null)}><Search size={13} />Open in Browse</a>{/if}
    {#if m.source}<button class="menu-item" onclick={() => act((m) => (versionsFor = m))}><Clock size={13} />Versions and changelogs</button>{/if}
    <button class="menu-item" onclick={() => act(() => (location.hash = `${here()}/server/${encodeURIComponent(server.id)}/files/mods`))}><FolderOpen size={13} />Show in Files</button>
    {#if m.source}<button class="menu-item" onclick={() => act(editConfig)}><Pencil size={13} />Edit config…</button>{/if}
    {#if m.source}<button class="menu-item" onclick={() => act((m) => resetConfig(base, m))}><Settings2 size={13} />Reset config…</button>{/if}
    {#if m.page && m.source !== 'link'}<a class="menu-item" href={m.page} target="_blank" rel="noreferrer" onclick={() => (menu = null)}><ExternalLink size={13} />Open on {site(m)}</a>{/if}
    {#if onSite(m)}<button class="menu-item" onclick={() => act(async (m) => (await switchSource(base, m, alive, (s) => (busy = s))) && changed(true))}><Shuffle size={13} />Switch to {m.source === 'modrinth' ? 'CurseForge' : 'Modrinth'}</button>{/if}
    <div class="menu-sep"></div>
    {#if m.source === 'link'}
      {#if m.src_page}<a class="menu-item" href={m.src_page} target="_blank" rel="noreferrer" onclick={() => (menu = null)}><ExternalLink size={13} />Open on {m.src_label}</a>{/if}
      <button class="menu-item" onclick={() => act((m) => (sourceFor = { follow: m }))}><Link size={13} />Change source…</button>
      <button class="menu-item" onclick={() => act(unfollow)}><Unlink size={13} />Stop following</button>
    {:else if !isShown(m)}
      <button class="menu-item" onclick={() => act((m) => (sourceFor = { follow: m }))}><Link size={13} />Follow a source…</button>
    {/if}
    {#if mup}<button class="menu-item" onclick={() => act((m) => lockVersion(m, !versionLocked(m)))}>{#if mvl}<LockOpen size={13} /><span class="ell">Unlock {mup.to}</span>{:else}<Lock size={13} /><span class="ell">Lock {mup.to} (keep {mup.from})</span>{/if}</button>{/if}
    {#if m.source}<button class="menu-item" onclick={() => act(async (m) => (await setLocked(base, [m], !m.locked)) && changed(true))}>{#if m.locked}<LockOpen size={13} />Allow updates{:else}<Lock size={13} />Ignore updates{/if}</button>{/if}
    <button class="menu-item" onclick={() => act((m) => toggle(m))}><span class="noi"></span>{m.enabled ? 'Disable' : 'Enable'}</button>
    <div class="menu-sep"></div>
    <button class="menu-item bad" onclick={() => act(async (m) => (await drop([m])) && changed(true))}><Trash2 size={13} />Remove</button>
  </div>
{/if}

{#if colMenu}
  <div class="ctx popover menu" style:left="{colMenu.x}px" style:top="{colMenu.y}px" role="menu" tabindex="-1" onclick={(e) => e.stopPropagation()} onkeydown={() => {}}>
    <div class="menu-label">Sort by</div>
    {#each SORTS as [col, label] (col)}
      {@const on = sort.col === col}
      <button class="menu-item" role="menuitemradio" aria-checked={on} onclick={() => { colMenu = null; setSort(col); }}>
        <span class="menu-ck">{#if on}<Check size={13} />{/if}</span>{label}
        {#if on}<span class="menu-dir">{sortDir(col, sort.desc)}{#if sort.desc}<ArrowDown size={12} />{:else}<ArrowUp size={12} />{/if}</span>{/if}
      </button>
    {/each}
    <div class="menu-sep"></div>
    <div class="menu-label">Columns</div>
    {#each [['author', 'Author'], ...(hasSide ? [['side', 'Side']] : []), ['added', 'Added']] as [c, label] (c)}
      {@const on = !colHidden.includes(c)}
      <button class="menu-item" role="menuitemcheckbox" aria-checked={on} onclick={() => { colMenu = null; setColHidden(c, on); }}>
        <span class="menu-ck">{#if on}<Check size={13} />{/if}</span>{label}
      </button>
    {/each}
    <div class="menu-sep"></div>
    <button class="menu-item" onclick={() => { colMenu = null; resetCols(); }}><RotateCcw size={13} />Reset columns</button>
    <div class="menu-label">Drag a header to move its column</div>
  </div>
{/if}

{#if colDrag}<div class="colghost popover" style:left="{colDrag.x + 12}px" style:top="{colDrag.y + 10}px">{HEADS[colDrag.col][0]}</div>{/if}

{#if loaderOpen}<LoaderVersions {server} onClose={() => (loaderOpen = false)} onChanged={() => changed(true)} />{/if}
{#if addMenu && srcOn}
  <div class="ctx popover menu" style:left="{addMenu.x}px" style:top="{addMenu.y}px" role="menu" tabindex="-1" onclick={(e) => e.stopPropagation()} onkeydown={() => {}}>
    <a class="menu-item" href="#{browseHash('mods', server.id)}" onclick={() => (addMenu = null)}><Search size={13} />Browse CurseForge and Modrinth</a>
    <button class="menu-item" onclick={() => { addMenu = null; sourceFor = { follow: null }; }}><Link size={13} />From GitHub or a link…</button>
  </div>
{/if}
{#if finding}<SourceFind {server} onClose={() => (finding = false)} onChanged={changed} />{/if}
{#if sourceFor}<SourceAdd {server} follow={sourceFor.follow} onClose={() => (sourceFor = null)} onChanged={changed} />{/if}
{#if versionsFor}<ModVersions {server} mod={versionsFor} dialog onClose={() => (versionsFor = null)} onChanged={changed} />{/if}
{#if cfgPick}<ModsConfigPick mod={cfgPick.mod} files={cfgPick.files} onPick={openEditor} onClose={() => (cfgPick = null)} />{/if}
{#if reviewing?.length}<ReviewUpdates {server} updates={reviewing} {mods} {busy} onApply={applyUpdates} onClose={() => (reviewing = null)} />{/if}

<style>
  .card { display: flex; flex-direction: column; gap: 8px; }
  .subtabs { display: flex; align-items: center; gap: 4px; border-bottom: 1px solid var(--line); }
  /* Tabs: underline (app.css .tab-sel, desktop's tab_selected). */
  .tab { padding: 6px 12px; color: var(--subtle); }
  .tab:hover { color: var(--text); }
  .subtabs .chip { margin-bottom: 6px; }
  /* One line at any width, as desktop's Mods toolbar: labels give way to
     icons and the search narrows instead of the bar wrapping. */
  .toolbar { gap: 6px 10px; flex-wrap: nowrap; min-width: 0; container: mbar / inline-size; }
  .toolbar > :global(*) { flex: none; }
  .toolbar .find { flex: 0 1 224px; min-width: 90px; }
  /* "Pack mods can update separately (N)": full, then its short form, then
     gone (the filter keeps the count), as desktop's bar gives way. */
  .pkn .pk-short { display: none; }
  /* The label is the one thing in the bar that may shorten: when a long pack
     version still doesn't fit, it ends in "…" instead of pushing Sort and
     Profiles off the card. The search's big shrink factor narrows it to its
     minimum first. */
  .toolbar .find { flex-shrink: 10000; }
  .toolbar .upd { flex: 0 1 auto; min-width: 0; }
  .toolbar .pkn { min-width: 0; flex: 0 1 auto; overflow: hidden; }
  .pkn .pk-full, .pkn .pk-short { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; min-width: 0; }
  @container mbar (max-width: 1180px) {
    .pkn .pk-full { display: none; }
    .pkn .pk-short { display: inline; }
  }
  /* The chosen filter keeps its icon and count; a long name ("Newer than
     the pack ships") would push the sort button off the card. */
  @container mbar (max-width: 1000px) {
    .toolbar .fr .rl { display: none; }
  }
  @container mbar (max-width: 900px) {
    .toolbar :global(.lb) { display: none; }
  }
  @container mbar (max-width: 720px) {
    .toolbar .pkn { display: none; }
  }
  @container mbar (max-width: 640px) {
    .toolbar .vr { display: none; }
  }
  @container mbar (max-width: 560px) {
    .toolbar .find { min-width: 64px; }
  }
  /* Phone wide: two lines beat buttons off the screen. (A container query can't
     restyle the bar it measures.) */
  @media (max-width: 480px) {
    .toolbar { flex-wrap: wrap; }
    .toolbar .find { min-width: 120px; flex-grow: 1; }
    .toolbar > .sp { display: none; }
  }
  .usplit { display: inline-flex; flex: none; }
  .usplit .btn:first-child { border-top-right-radius: 0; border-bottom-right-radius: 0; }
  .usplit .btn:last-child { border-top-left-radius: 0; border-bottom-left-radius: 0; border-left: 1px solid #1c0d0240; }
  .rf { display: inline-flex; }
  .rf.spin { animation: rf-spin 1s linear infinite; }
  @keyframes rf-spin { to { transform: rotate(360deg); } }
  .toolbar .vr { margin: 0; }
  .cbl { display: inline-flex; align-items: center; gap: 6px; font-size: 12.5px; color: var(--subtle); cursor: pointer; padding: 0 4px; }
  .cbl input, .c-ck input { width: 15px; height: 15px; accent-color: var(--acc); }
  .upd { gap: 4px; flex: none; }
  .meta { gap: 4px; }
  .find { padding: 3px 8px; width: 224px; font-weight: 400; }
  .clr { color: var(--muted); display: grid; }
  .wrap { flex-wrap: wrap; }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .okt { color: var(--t-green); gap: 5px; }
  .link { color: var(--t-acc); text-decoration: underline; font-size: 12px; }
  .busy { display: flex; align-items: center; gap: 8px; color: var(--t-gold); }
  .spinner.blue { color: var(--t-blue); }
  .vr { width: 1px; height: 20px; background: var(--line2); margin: 0 2px; }
  .bad { color: var(--red-text); }
  .split { display: flex; gap: 12px; align-items: flex-start; }
  .addsplit { display: inline-flex; }
  .addsplit > .btn:first-child { border-top-right-radius: 0; border-bottom-right-radius: 0; }
  .addsplit > .btn:last-child { border-left: 0; border-top-left-radius: 0; border-bottom-left-radius: 0; padding-left: 6px; padding-right: 6px; }
  .list { flex: 1; min-width: 0; }
  /* Desktop's columns: check, icon, name, Update / Changelog, Author, Side, On, Added, menu. */
  /* Check, icon, name, Update / Changelog, the movable columns in the user's order, menu (--cols, built in the script). */
  .tr { display: grid; grid-template-columns: var(--cols); gap: 10px; align-items: center; padding: 6px 8px; position: relative; border-radius: var(--radius); }
  .th { color: var(--muted); font-size: 11px; padding-top: 2px; padding-bottom: 6px; border-bottom: 1px solid var(--line); border-radius: 0; }
  .th button { display: inline-flex; align-items: center; gap: 3px; color: var(--muted); font-size: 11.5px; font-weight: 500; text-align: left; }
  .th button:hover, .th button.act { color: var(--text); }
  .th { user-select: none; }
  .th .mv { cursor: grab; align-self: stretch; }
  .th .mv.dragged { opacity: 0.45; }
  /* Where a dragged header lands: before or after this one. */
  .th .mv.dropl { box-shadow: inset 2px 0 0 var(--acc); }
  .th .mv.dropr { box-shadow: inset -2px 0 0 var(--acc); }
  .th .c-end { justify-content: flex-end; }
  .th .ib.on { color: var(--text); background: #ffffff10; }
  .colghost { position: fixed; z-index: 90; pointer-events: none; padding: 4px 10px; font-size: 11.5px; font-weight: 500; }
  .mod { cursor: default; height: 52px; overflow: hidden; }
  .rows { position: relative; outline: none; }
  .rows:focus-visible { box-shadow: none; }
  .win { will-change: transform; }
  /* Hover and selected: app.css .row-hover / .row-sel. The side panel's row keeps the hover wash. */
  .mod.peeked { background-color: var(--hover); }
  .mod.kc { box-shadow: inset 0 0 0 2px var(--acc); }
  .mod.yours::before { content: ''; position: absolute; left: 0; top: 10px; bottom: 10px; width: 2px; border-radius: 2px; background: var(--gold); }
  .mod.sel.yours::before { display: none; }
  .mod.off .c-name, .mod.off .thumb { opacity: 0.55; }
  .thumb { display: grid; border-radius: var(--radius); }
  .mod img { border-radius: var(--radius); background: var(--raise); flex: none; display: block; }
  .nm { font-weight: 500; display: flex; gap: 6px; align-items: center; min-width: 0; }
  /* The author in a row: quiet like the other cells, a link on hover. */
  .by { text-align: left; padding: 0; color: var(--muted); cursor: pointer; }
  .by:hover, .by.on { color: var(--t-acc); text-decoration: underline; }
  .nmlink { text-align: left; font-weight: 500; cursor: pointer; }
  .nm .nmlink:hover { color: var(--t-acc); }
  .side-in { display: none; }
  .unk { opacity: 0.75; }
  .lk { color: var(--muted); display: grid; }
  .tags { display: flex; gap: 4px; align-items: center; margin-top: 2px; min-width: 0; overflow: hidden; flex-wrap: nowrap; }
  /* The tag rows give up their room first (big shrink factor), so the version chip keeps its width and only ever squeezes by the 4px gap when both rows are empty. */
  .tagrow { position: relative; display: flex; flex-wrap: nowrap; align-items: center; gap: 4px; height: 20px; overflow: hidden; min-width: 0; flex: 0 1000 auto; }
  .tagrow.post { flex-shrink: 100; }
  .tagrow > .brk { flex: none; }
  .tagrow > .fold { position: absolute; top: 50%; transform: translateY(-50%); left: 0; }
  /* Things to act on come first, so they are the last to drop out. */
  .tagrow > button.warnc, .tagrow > .srcp, .tagrow > .bad { order: -1; }
  .tag { font-size: 10.5px; padding: 0 6px; flex: none; }
  .tag.gold { color: var(--ink-gold); background: var(--gold-dim); }
  .tag.warnc { color: var(--ink-gold); background: var(--gold-dim); }
  .tag.info { color: var(--ink-blue); background: var(--blue-dim); }
  .tag.okc, .tag.mr { color: var(--ink-green); background: var(--green-dim); }
  .lockt { gap: 3px; cursor: pointer; }
  .brk { gap: 4px; color: var(--ink-red); background: var(--red-dim); max-width: 160px; min-width: 0; flex: 0 1 auto; }
  .brk img { border-radius: var(--radius-sm); flex: none; }
  .lockt:hover { color: var(--text); }
  /* The version chip: click to pick another version; with an update, installed → offered. */
  .vchip { display: inline-flex; align-items: center; gap: 4px; flex: 0 1 auto; max-width: min(200px, 100%); min-width: 0; padding: 0 6px; border-radius: var(--radius-sm); font-size: 10.5px; line-height: 17px; background: #ffffff0d; color: var(--ink-muted); }
  .vchip .chev { visibility: hidden; display: grid; color: var(--t-acc); flex: none; }
  .vchip:not(.plain):hover { background: var(--acc-dim); color: var(--ink-acc); }
  .vchip:hover .chev { visibility: visible; }
  .vchip.upc { background: var(--acc-dim); color: var(--ink-acc); }
  .vchip.upc b { font-weight: 600; }
  .vchip.upc:hover { background: #f9731640; }
  .vchip.warnv { background: var(--gold-dim); color: var(--ink-gold); }
  .vchip.lockv { background: #ffffff0d; color: var(--ink-muted); }
  .c-act { display: flex; justify-content: flex-start; align-items: center; gap: 6px; }
  .archw { display: inline-flex; color: var(--t-gold); flex: none; cursor: help; }
  .c-on { display: flex; }
  .c-end { gap: 2px; justify-content: flex-end; }
  .ib { color: var(--muted); padding: 3px; border-radius: var(--radius); display: grid; }
  .ib:hover { color: var(--text); background: #ffffff10; }
  .ib.del:hover { color: var(--red-text); }
  /* Hover-only controls stay shown on the picked row, the key row and the row whose menu is open. */
  .mod .more, .mod .ghostcl, .mod .cfg { visibility: hidden; }
  /* The config icon: shown on hover when the mod has config files, always (orange) when one is changed. */
  .mod:hover .cfg, .mod.sel .cfg, .mod.keys .cfg, .mod.peeked .cfg, .cfg.chg, .cfg.on { visibility: visible; }
  .ib.cfg.chg { color: var(--t-acc); }
  .ib.cfg.on { color: var(--text); background: #ffffff10; }
  .mod:hover .more, .mod:hover .ghostcl, .mod.sel .more, .mod.sel .ghostcl, .mod.keys .more, .mod.keys .ghostcl, .mod.menu .more, .mod.menu .ghostcl, .mod.peeked .more, .mod.peeked .ghostcl { visibility: visible; }
  /* Folded: the ⋯ menu holds Remove (and Update), so it is always there to reach, and the empty Update column takes no hit area. */
  .folded .mod .more { visibility: visible; }
  .foldup .c-act { overflow: hidden; }
  .ib:focus-visible { outline: 2px solid var(--acc); outline-offset: 1px; }
  .ghostcl { color: var(--subtle); gap: 5px; }
  .betab { color: var(--ink-violet); gap: 5px; white-space: nowrap; }
  .narrow .betal { display: none; }
  .splitb { display: inline-flex; border: 1px solid var(--line2); border-radius: var(--radius); overflow: hidden; font-size: 12px; max-width: 100%; }
  .splitb button { padding: 3px 8px; display: inline-flex; align-items: center; gap: 5px; white-space: nowrap; color: var(--subtle); }
  .splitb button:hover:not(:disabled) { background: #ffffff10; color: var(--text); }
  .splitb .lead { color: var(--text); border-right: 1px solid var(--line2); }
  .splitb button:disabled { opacity: 0.7; }
  .splitb .lead.lit { background: var(--acc); color: #1a1a1f; }
  .splitb.warnb { border-color: #eab30866; }
  .splitb.warnb .lead { color: var(--t-gold); border-right-color: #eab30866; }
  .splitb.lockb .lead { opacity: 0.6; }
  .switch.pend span { outline: 2px dashed var(--acc); outline-offset: 2px; }
  /* No Side column (hidden, or no room): its icon sits next to the name. */
  .sidein .side-in { display: grid; }
  /* Narrow: Update shrinks to its icon. */
  .narrow .splitb button:not(.lead) { display: none; }
  .narrow .ghostcl { font-size: 0; gap: 0; }
  .ph { width: 34px; height: 34px; border-radius: var(--radius); background: var(--raise); flex: none; display: block; }
  .ph.sm { width: 30px; height: 30px; }
  .icon { padding: 3px 5px; }
  /* Loading rows: app.css .skel (desktop's skeleton_rows). */
  .skels { display: flex; flex-direction: column; gap: 4px; padding-top: 6px; }
  .ctx { position: fixed; z-index: 80; width: 250px; display: flex; flex-direction: column; }
  .ctx .menu-item { min-width: 0; }
  .ctx .bad { color: var(--red-text); }
  .noi { width: 13px; flex: none; }
  .srcp { font-size: 11px; color: var(--subtle); padding: 0 4px; border-radius: var(--radius-sm); text-decoration: underline dotted; }
  .srcp:hover { color: var(--text); background: var(--hover, rgba(255,255,255,.06)); }
</style>
