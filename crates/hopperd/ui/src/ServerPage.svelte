<script>
  // The mod remove question and its Undo, for every Remove on this page (Mods, the crash card, the editor's mod panel).
  import RemoveToast from './RemoveToast.svelte';
  import RemoveServer from './RemoveServer.svelte';
  import { session, outside, roleLabel, lookOnly } from './lib/me.svelte.js';
  import Avatar from './Avatar.svelte';
  import { openIconPicker } from './lib/iconpick.svelte.js';
  import { onMount, onDestroy, untrack } from 'svelte';
  import { Play, Square, RotateCw, Ellipsis, Archive, Skull, Gauge, Users, Info, PackagePlus, SquareTerminal, FolderOpen, Puzzle, Globe, Clock, Settings2, LogOut, Crown, UserPlus, UserMinus, ShieldOff, ChevronDown, Box, Blocks, Tag, Copy, Folder, ArrowRightLeft, Trash2, EyeOff, FileCog, Stethoscope, Database, ImageUp, Pencil } from '@lucide/svelte';
  import { live, history, follow, unfollow } from './lib/live.svelte.js';
  import { enter, leave, followOn, unfollowOn } from './lib/panels.svelte.js';
  import { api, post, here } from './lib/api.js';
  import { bytes, uptime, xmx, stateText, stateKey, stateTip, memTitle, loaderText, booting, progressLine } from './lib/format.js';
  import { say } from './lib/toast.svelte.js';
  import { copyText } from './lib/browse.js';
  import { plural } from './lib/worlds.js';
  import { ask } from './lib/dialog.svelte.js';
  import { followJob } from './lib/jobs.js';
  import { askPower, askKickOrBan, playerAct, head } from './lib/consoleKit.js';
  import ConsoleView from './ConsoleView.svelte';
  import RelayCard from './RelayCard.svelte';
  import VpsRelaySetup from './VpsRelaySetup.svelte';
  import CrashStrip from './CrashStrip.svelte';
  import StuckStrip from './StuckStrip.svelte';
  import { unseen, markSeen } from './lib/crashseen.svelte.js';
  import ServerLogs from './ServerLogs.svelte';
  import ModPeek from './ModPeek.svelte';
  import RestartList from './RestartList.svelte';
  import Spark from './Spark.svelte';
  import Files from './Files.svelte';
  import Editor from './Editor.svelte';
  import Trash from './Trash.svelte';
  import Players from './Players.svelte';
  import Backups from './Backups.svelte';
  import Schedule from './Schedule.svelte';
  import Settings from './Settings.svelte';
  import Mods from './Mods.svelte';
  import HistoryButton from './HistoryButton.svelte';
  import Configs from './Configs.svelte';
  import DataPacks from './DataPacks.svelte';
  import Worlds from './Worlds.svelte';
  import Addr from './Addr.svelte';
  import ServerAlerts from './ServerAlerts.svelte';
  import ProgressLine from './ProgressLine.svelte';
  import HeroDrift from './HeroDrift.svelte';
  import { panelSrc } from './lib/panelfiles.svelte.js';
  import { kick, jobStarted, jobEnded } from './lib/heroDrift.js';
  import ShareLog from './ShareLog.svelte';
  import PackUpdate from './PackUpdate.svelte';
  import MovedBanner from './MovedBanner.svelte';
  import WorldCheckNotice from './WorldCheckNotice.svelte';
  import NoticeDock from './lib/NoticeDock.svelte';
  import SyncChip from './lib/SyncChip.svelte';
  import { previewChips } from './lib/syncchipPreview.js';
  import Notice from './lib/Notice.svelte';
  import { mainClass } from './lib/noticeorder.js';
  import { provideNotices, needsChip, runChip } from './lib/notices.svelte.js';
  import { provideModsShared } from './lib/modsShared.svelte.js';
  import ModsNotices from './ModsNotices.svelte';
  import { openMove } from './lib/moveDialog.svelte.js';
  import { startBlocked } from './lib/moves.js';
  import { powerButtons } from './lib/powerButtons.js';
  import PackVersions from './PackVersions.svelte';
  import LoaderVersions from './LoaderVersions.svelte';
  import { notePackCheck, packOffer, shortVersions, packJobs } from './lib/packs.svelte.js';

  // `panel`: another panel this server is on (lib/panels.svelte.js); null
  // for this panel. Everything on the page then talks to that panel. Shell
  // keys the page on panel and server, so it never changes under the page.
  let { id, tab = 'console', path = '', panel: panelProp = null } = $props();
  // Every notice the page has (the crash, a stuck start, a restart, alerts, a move, the Mods tab's) is one
  // "Needs you" chip in the header, its list in the popover (desktop's notice_slot.rs).
  const notices = provideNotices();
  const modsShared = provideModsShared();
  const panel = untrack(() => panelProp);
  enter(panel);
  const feed = panel ?? live;
  const samples = panel ? panel.history : history;

  /** #/server/<id>/<tab>/<path> */
  function nav(t, p = '') {
    const segs = [id, t, ...(p ? p.split('/') : [])].map(encodeURIComponent);
    location.hash = `${here()}/server/${segs.join('/')}`;
  }
  const filesTab = $derived(tab === 'files' || tab === 'edit' || tab === 'trash');

  const s = $derived(feed.servers.find((x) => x.id === id));
  // The header backdrop's icon, read with the panel's token on another panel.
  const hero = panelSrc(() => (s?.icon ? `/api/v1/servers/${encodeURIComponent(s.id)}/icon?v=${s.icon}` : ''), () => panel);
  const alive = $derived(s && ['running', 'starting', 'stopping'].includes(s.state));
  const pw = $derived(
    s &&
      powerButtons(s, {
        cant: session.role === 'viewer' ? 'Your account can only look.' : feed.connected ? '' : `Can't reach ${panel?.name || 'Hopper Server'}.`,
        blocked: startBlocked(s),
      }),
  );
  const cap = $derived(xmx(s?.max_memory));
  const online = $derived(s?.state === 'running' ? s.players.length : null);

  // The rail's Server card lists the same server.properties facts as
  // desktop's Overview (servers.rs), read while the console shows.
  const FACTS = [
    ['max-players', 'Max players'],
    ['level-name', 'World name'],
    ['difficulty', 'Difficulty'],
    ['gamemode', 'Game mode'],
    ['view-distance', 'View distance'],
    ['online-mode', 'Online mode'],
    ['white-list', 'Whitelist'],
  ];
  // The page's width beside the server list. Measured, not a container query: in older
  // browsers a container around the page would shift its right-click menus.
  let pageW = $state(9999);
  let props = $state({});
  // Keys the relay through a VPS sets ("Off · checked by the relay").
  let locked = $state({});
  // Read again when the server starts or stops: the relay's buttons change
  // the file and restart it, and the row should follow.
  const runState = $derived(s?.state);
  $effect(() => {
    if (tab !== 'console' || !id) return;
    runState;
    const want = id;
    api(`/servers/${encodeURIComponent(want)}/properties`).then(
      (r) => want === id && ((props = r.values || {}), (locked = r.locked || {})),
      () => ((props = {}), (locked = {})),
    );
  });
  const facts = $derived(
    FACTS.map(([k, label]) => {
      const v = (props[k] ?? '').trim().replace(/§./g, '');
      if (!v) return null;
      const shown =
        k === 'view-distance' ? `${v} chunks`
        : k === 'online-mode' || k === 'white-list' ? (v === 'true' ? 'On' : 'Off')
        : k === 'level-name' || k === 'max-players' ? v
        : v[0].toUpperCase() + v.slice(1);
      return [label, k === 'online-mode' && locked[k] ? `${shown} · checked by the relay` : shown];
    }).filter(Boolean),
  );

  let sharing = $state(null);
  /** A mod the crash card opened, shown beside the console. */
  let peek = $state(null);
  /** The header's "…" menu, and a player's menu in the Players card. */
  let more = $state(false);
  // Remove from panel / Delete server: its questions live in RemoveServer, the "…" menu asks for them.
  let removal = $state(null);
  let deletable = $state(false);
  // The sync chips; the header's room for them is what its text column has left after the name and state.
  let ttlW = $state(0);
  const syncChips = $derived(previewChips(new URLSearchParams(location.search).get('syncchip')));
  // The restart notice: only once mods changed while it runs (the panel compares with what it
  // started with). Hidden until the next change.
  let restartHidden = $state(false);
  $effect(() => {
    if (!s?.changed_since_start) restartHidden = false;
  });
  // A mod's name in that list opens its peek on the Mods tab (beside the list it is in), else the tab.
  const openRestartMod = (file) => (modsShared.peek ? modsShared.peek(file) : nav('mods'));
  // Crashed: the state pill already says so; it leads to the notice itself.
  const pillRun = $derived(s?.state === 'crashed' ? runChip(notices, id) : null);
  // At most two chips, as desktop: a newer pack and "Needs you", which sums up the docked notices
  // (a click on it flashes them). The pill says a crash, so that one isn't counted again.
  const needs = $derived(needsChip(notices, id, null, !!pillRun));
  let hasCrash = $state(false);
  const headChips = $derived([...syncChips, ...(needs ? [needs] : [])]);
  // Who runs it and the rest about where it is: on the state pill's hover.
  const pillTip = $derived(
    s
      ? [
          [
            'Managed by Hopper Server',
            panel && `On ${panel.name} (${panel.url})${panel.role ? `, you are ${roleLabel(panel.role)} there` : ''}`,
            s.managed_by && `Also in ${s.managed_by}`,
            outside(s) && `Outside the panel folder (${session.home})`,
          ].filter(Boolean).join(' · '),
          pillRun ? 'Click to see what happened' : stateTip(s),
        ].filter(Boolean).join('. ')
      : '',
  );
  // The relay setup dialog (this panel's own servers, owner only).
  let relaySetup = $state(false);
  let playerMenu = $state(null);
  async function copyOf(text, what) {
    say((await copyText(text)) ? `Copied ${what}` : `Couldn't copy ${what}`, false);
  }

  // The side list: the server's pages in desktop's order and groups (servers.rs).
  const GROUPS = [
    ['', [['console', 'Console', SquareTerminal], ['logs', 'Logs & crashes', Stethoscope], ['players', 'Players', Users]]],
    ['Content', [['mods', 'Mods', Puzzle], ['configs', 'Configs', FileCog], ['datapacks', 'Data packs', Database], ['files', 'Files', FolderOpen]]],
    ['World', [['worlds', 'Worlds', Globe], ['backups', 'Backups', Archive]]],
    ['Manage', [['schedule', 'Schedule', Clock], ['settings', 'Settings', Settings2]]],
  ];
  const TABS = GROUPS.flatMap(([, list]) => list);
  // What a start or stop says on the header's second line, and the pill's colour with it.
  const underWay = $derived(s ? progressLine(s) : null);
  // Looked at: Logs & crashes' dot goes.
  $effect(() => {
    if (tab === 'logs') markSeen(id);
  });
  const onTab = (t) => (t === 'files' ? filesTab : tab === t);

  // The header backdrop bends toward the new tab, and quickens on Start/Stop/Restart and while a start or stop runs.
  let prevTab = -1;
  $effect(() => {
    const i = TABS.findIndex(([t]) => onTab(t));
    if (prevTab >= 0 && i !== prevTab) kick(1, Math.sign(i - prevTab));
    prevTab = i;
  });
  $effect(() => {
    if (!s?.progress) return;
    jobStarted();
    return jobEnded;
  });
  function power(action) {
    kick(1.6, 0);
    return askPower(s, action);
  }

  async function backUpNow() {
    more = false;
    const note = await ask('Back up everything', '', {
      body: alive ? 'The world is saved first and saving is paused while the backup is made.' : 'A note to find it by (optional).',
      ok: 'Back up',
      placeholder: 'Before the 1.21 update',
    });
    if (note === null) return;
    try {
      const { job } = await post(`/servers/${encodeURIComponent(id)}/backups`, { worlds_only: false, note });
      say(`Backing up ${s.name}.`);
      const b = await followJob(job);
      say(`Backed up: ${b?.added ? `${bytes(b.added)} new` : 'nothing changed since the last one'}${b?.files != null ? ` · ${plural(b.files, 'file')}` : ''}`);
    } catch (e) {
      say(e.message, true);
    }
  }

  function openPlayer(e, p) {
    e.stopPropagation();
    const r = e.currentTarget.getBoundingClientRect();
    playerMenu = playerMenu?.name === p ? null : { name: p, x: Math.min(r.left, innerWidth - 220), y: r.bottom + 4 };
  }

  async function playerDo(action) {
    const who = playerMenu.name;
    playerMenu = null;
    const DONE = {
      op: `${who} is an operator now.`,
      deop: `${who} is no longer an operator.`,
      whitelist_add: `Added ${who} to the whitelist.`,
      whitelist_remove: `Removed ${who} from the whitelist.`,
    };
    if (action === 'kick') {
      if (await askKickOrBan(s, 'kick', who)) say(`Kicked ${who}.`);
    } else if (await playerAct(s, action, who)) {
      say(DONE[action]);
    }
  }

  // The server's modpack and newer versions of it (cached by the panel).
  let packCheck = $state(null);
  /** The check the update dialog opened with (it keeps it while the check refreshes). */
  let packOpen = $state(null);
  /** The pack version the update dialog updates to (null: the newest). */
  let packFile = $state(null);
  // Clicking the pack or loader version in the header, as in desktop.
  let versionsOpen = $state(null);
  let loaderOpen = $state(false);
  function openUpdate(file = null) {
    versionsOpen = null;
    packFile = file;
    packOpen = packCheck;
  }
  function openVersions() {
    packOpen = null;
    versionsOpen = packCheck;
  }
  // A mod loader the panel can change (not vanilla, Paper's own builds…).
  const hasLoader = $derived(!!s?.loader && /^(neoforge|forge|fabric|quilt)/i.test(s.loader));
  const packNewer = $derived(packCheck?.pack ? packCheck.newer || [] : []);
  const offer = $derived(packCheck?.pack ? packOffer(packCheck) : null);
  const packShort = $derived(offer ? shortVersions(packCheck.pack.current.name, offer.name) : null);

  async function checkPack(force = false) {
    try {
      packCheck = await api(`/servers/${encodeURIComponent(id)}/pack/check${force ? '?force=1' : ''}`);
      notePackCheck(id, packCheck);
    } catch {
      // no CurseForge key, offline, or not a pack: no notice
    }
  }

  onMount(() => {
    if (panel) followOn(panel, id);
    else follow(id);
    checkPack();
  });
  onDestroy(() => {
    if (panel) unfollowOn(panel, id);
    else unfollow(id);
    leave(panel);
  });
</script>

<!-- The restart notice's button and its list of what changed. -->
{#snippet restartList()}<RestartList server={s} openMod={openRestartMod} />{/snippet}
{#snippet restartBtn(fit)}<button class={mainClass(fit)} disabled={s.state === 'stopping'} onclick={() => askPower(s, 'restart')}><RotateCw size={13} />Restart</button>{/snippet}

{#if !s}
  <div class="pad muted">{feed.servers.length ? 'No server with that id.' : panel && panel.state !== 'ok' ? `Can't reach ${panel.name} right now.` : 'Loading…'}</div>
{:else}
  <!-- One header on every tab (the compact two-line one), so it doesn't jump when switching tabs. -->
  <div class="head">
    <HeroDrift src={hero.src} />
    {#if lookOnly()}
      <Avatar server={s} cls="ic big" />
    {:else}
      <button class="change-icon" title="Change icon" aria-label="Change icon" onclick={() => openIconPicker(s)}>
        <Avatar server={s} cls="ic big" />
        <span class="pencil"><Pencil size={16} /></span>
      </button>
    {/if}
    <div class="ttl">
      <div class="row chips" bind:clientWidth={ttlW}>
        <h2 title="{s.name}\n{s.path}">{s.name}</h2>
        <svelte:element this={pillRun ? 'button' : 'span'} class="chip state {stateKey(s)}" class:going={underWay?.tone === 'start'} class:ending={underWay?.tone === 'stop'} class:bad={underWay?.tone === 'bad'} title={pillTip} onclick={pillRun?.onclick}><span class="dot {stateKey(s)}"></span>{underWay ? stateText(s).replace(/ \d+%$/, '') : stateText(s)}{s.exit_code != null ? ` · exit ${s.exit_code}` : ''}</svelte:element>
        {#if s.sending}<button class="chip warn" title="Its files are being sent to another panel. It can't start until that's done. Click to see how far it got." onclick={() => openMove(s)}>Sending</button>
        {:else if packJobs.byId[s.id]}{@const pj = packJobs.byId[s.id]}<span class="chip acc packup" title="{pj.detail || 'Updating'}. Its toast says how it ended."><span class="spinner"></span>Updating{pj.to ? ` to ${shortVersions(packCheck?.pack?.current?.name || '', pj.to)[1]}` : ''}{pj.progress != null ? ` · ${Math.floor(pj.progress * 100)}%` : ''}</span>{:else if packShort}<button class="chip acc packup" title="{packCheck.pack.name}: {packNewer.length} newer version{packNewer.length === 1 ? '' : 's'}. Review the changelog and update." onclick={() => openUpdate()}><PackagePlus size={12} />Pack update {packShort[0]} → {packShort[1]}</button>{/if}
        <SyncChip chips={headChips} room={ttlW > 0 ? Math.max(1, ttlW - 330) : 0} />
      </div>
      <!-- Facts as in desktop's header: icon, then the value; the folder is in the "…" menu. -->
      <div class="second small">
      {#if underWay}
        <ProgressLine server={s} line={underWay} />
      {:else}
      <div class="facts">
        <span class="fact muted soft">
          <span class="fi"><Globe size={13} /></span>
          {#if s.addresses?.length}<span class="mono ft adr" title={s.addresses.join(', ')}>{s.addresses[0]}{s.addresses.length > 1 ? ` +${s.addresses.length - 1}` : ''}</span><button class="cpi" title="Copy the address" aria-label="Copy the address" onclick={() => copyOf(s.addresses[0], s.addresses[0])}><Copy size={12} /></button>{/if}<span class="mono ft">:{s.port}</span>
        </span>
        {#if s.version}<button class="fact vlink" title="Change Minecraft version (Settings › Version)" onclick={() => nav('settings', 'version')}><span class="fi g"><Box size={13} /></span><span class="ft">Minecraft {s.version}</span></button>{/if}
        {#if s.loader}<svelte:element this={hasLoader ? 'button' : 'span'} class="fact ldr" class:vlink={hasLoader} title={hasLoader ? 'Loader versions and changelog' : undefined} onclick={hasLoader ? () => (loaderOpen = true) : undefined}><span class="fi o"><Blocks size={13} /></span><span class="ft">{loaderText(s.loader)}</span></svelte:element>{/if}
        {#if packCheck?.pack}<button class="fact vlink pk" title="{packCheck.pack.name}: versions and changelogs" onclick={openVersions}><span class="fi b"><Tag size={13} /></span><span class="ft">{packCheck.pack.current.name}</span></button>{/if}
        {#if s.state === 'running' && !panel}<span class="fact"><span class="fi"><Gauge size={13} /></span><ServerAlerts server={s} part="fact" /></span>{/if}
        {#if s.state === 'running'}<span class="fact soft"><span class="fi"><Clock size={13} /></span><span class="ft">{`Up ${uptime(s.uptime_secs)}`}</span></span>{/if}
        {#if stateKey(s) === 'sleeping' && s.wakes_on_join}<span class="fact sleep soft"><span class="ft">Wakes when someone joins</span></span>{/if}
      </div>
      {/if}
      </div>
    </div>
    <div class="row acts">
      <HistoryButton {id} onOpen={() => nav('mods', 'history')} />
      <div class="morewrap">
        <button class="btn icon ghost" title="More" aria-haspopup="menu" aria-expanded={more} onclick={(e) => { e.stopPropagation(); playerMenu = null; more = !more; }}><Ellipsis size={15} /></button>
        {#if more}
          <div class="popover menu drop" role="menu">
            <button class="menu-item" role="menuitem" disabled={lookOnly()} onclick={backUpNow}><Archive size={13} />Back up now</button>
            <button class="menu-item" role="menuitem" disabled={lookOnly()} onclick={() => ((more = false), openIconPicker(s))}><ImageUp size={13} />Change icon…</button>
            <button class="menu-item" role="menuitem" title={s.path} onclick={() => copyOf(s.path, 'the folder path')}><Folder size={13} />Copy folder path</button>
            {#if !panel && session.owner}<button class="menu-item" role="menuitem" onclick={() => ((more = false), openMove(s))}><ArrowRightLeft size={13} />Move or copy to…</button>{/if}
            {#if !panel && session.owner}<button class="menu-item" role="menuitem" onclick={() => ((more = false), (relaySetup = true))}><Globe size={13} />Relay through a VPS…</button>{/if}
            {#if session.owner}
              <div class="menu-sep"></div>
              <button class="menu-item bad" role="menuitem" disabled={alive} title={alive ? 'Stop the server first.' : 'Keeps its folder; add it again any time with New server › Folder.'} onclick={() => ((more = false), removal?.takeOff())}><EyeOff size={13} />Remove from panel…</button>
              {#if deletable}<button class="menu-item bad" role="menuitem" disabled={alive} title={alive ? 'Stop the server first.' : 'Moves its folder to Recently deleted for 30 days, or deletes it for good.'} onclick={() => ((more = false), removal?.openDelete())}><Trash2 size={13} />Delete server…</button>{/if}
            {/if}
          </div>
        {/if}
      </div>
      <!-- Always all three, Start and Stop in one slot: one that can't act now is off and says why. -->
      <button class="btn kill" disabled={!!pw.kill} title={pw.kill ? `Kill: ${pw.kill}` : 'End Java now. Changes since the last save are lost.'} aria-label="Kill" onclick={() => power('kill')}><Skull size={14} /><span class="lb">Kill</span></button>
      <button class="btn" disabled={!!pw.restart} title={pw.restart ? `Restart: ${pw.restart}` : 'Restart'} aria-label="Restart" onclick={() => power('restart')}><RotateCw size={14} /><span class="lb">Restart</span></button>
      {#if pw.stops}
        <button class="btn pwr" disabled={!!pw.main} title={pw.main ? `Stop: ${pw.main}` : 'Stop'} aria-label="Stop" onclick={() => power('stop')}><Square size={14} /><span class="lb">Stop</span></button>
      {:else}
        <button class="btn go pwr" disabled={!!pw.main} title={pw.main ? `Start: ${pw.main}` : 'Start'} aria-label="Start" onclick={() => power('start')}><Play size={14} /><span class="lb">Start</span></button>
      {/if}
    </div>
  </div>

  <ServerAlerts server={s} part="banner" {tab} {hasCrash} />
  {#if !panel}<MovedBanner server={s} owner={session.owner} />{/if}
  <WorldCheckNotice server={s} canAct={session.role !== 'viewer'} start={() => power('start')} />
  <CrashStrip server={s} bind:has={hasCrash} hidden={tab === 'logs'} seeWhy={(rel) => nav('logs', rel)} />
  <StuckStrip server={s} hidden={tab === 'logs'} seeWhy={(rel) => nav('logs', rel)} openMemory={() => nav('settings', 'java')} />
  <ModsNotices server={s} openMods={(chip) => ((modsShared.want = chip), nav('mods'))} />
  {#if s.changed_since_start && !restartHidden && !booting(s)}
    <Notice id="srv-restart" tier="choice" icon={RotateCw} title="Restart the server to apply the changes" primary={session.role === 'viewer' ? null : restartBtn} details={restartList} onclose={() => (restartHidden = true)} />
  {/if}

  <div class="withside" class:narrow={pageW <= 900} class:stack={pageW <= 780} bind:clientWidth={pageW}>
  <nav class="side" aria-label="Server pages">
    {#each GROUPS as [group, list] (group)}
      {#if group}<div class="gh"><span>{group}</span></div>{/if}
      {#each list as [t, label, Icon] (t)}
        {@const dot = t === 'logs' && tab !== 'logs' && unseen(id)}
        <button class="si" class:row-sel={onTab(t)} class:row-hover={!onTab(t)} aria-current={onTab(t) ? 'page' : undefined} title={dot ? `${label}: a crash you haven't looked at` : label} onclick={() => nav(t)}>
          <Icon size={15} /><span class="lb">{label}</span>{#if dot}<i class="dot"></i>{/if}{#if t === 'players' && online != null}<span class="n">{online}</span>{/if}
        </button>
      {/each}
    {/each}
  </nav>
  <div class="page">
  {#if tab === 'files'}
    <div class="full"><Files server={s} {path} go={(p) => nav('files', p)} openFile={(p) => nav('edit', p)} openTrash={() => nav('trash')} /></div>
  {:else if tab === 'edit'}
    <div class="full">{#key path}<Editor server={s} {path} close={() => nav('files', path.split('/').slice(0, -1).join('/'))} />{/key}</div>
  {:else if tab === 'trash'}
    <div class="full"><Trash server={s} close={() => nav('files')} /></div>
  {:else if tab === 'logs'}
    <div class="full"><ServerLogs server={s} sub={path} go={(k) => nav('logs', k === 'crashes' ? '' : k)} onShare={(p) => (sharing = { path: p })} openFile={(p) => nav('edit', p)} openMods={() => nav('mods')} openHistory={() => nav('mods', 'history')} openMemory={() => nav('settings', 'java')} /></div>
  {:else if tab === 'mods'}
    <div class="full scroll"><Mods server={s} sub0={path} openConfigs={(key) => nav('configs', key)} /></div>
  {:else if tab === 'configs'}
    <div class="full"><Configs server={s} {path} go={(key) => nav('configs', key)} /></div>
  {:else if tab === 'worlds'}
    <div class="full scroll"><Worlds server={s} openFiles={(p) => nav('files', p)} openBackups={() => nav('backups')} /></div>
  {:else if tab === 'datapacks'}
    <!-- Every world's packs and Paxi's in one list, as desktop's Data packs tab. -->
    <div class="full scroll"><DataPacks server={s} openFiles={(p) => nav('files', p)} /></div>
  {:else if tab === 'players'}
    <div class="full scroll"><Players server={s} /></div>
  {:else if tab === 'backups'}
    <div class="full scroll"><Backups server={s} openSchedule={() => nav('schedule')} /></div>
  {:else if tab === 'schedule'}
    <div class="full scroll"><Schedule server={s} /></div>
  {:else if tab === 'settings'}
    <div class="full scroll"><Settings server={s} start={path} /></div>
  {:else}
  <div class="split">
    <div class="main">
      <RelayCard server={s} onSetup={!panel && session.owner ? () => (relaySetup = true) : null} />
      <ConsoleView server={s} onShare={(p) => (sharing = { path: p })} />
    </div>

    {#if peek}
      <ModPeek server={s} mod={peek} onClose={() => (peek = null)} onChanged={() => {}} onUpdate={() => { peek = null; nav('mods'); }} />
    {:else}
    <aside class="rail">
      <div class="card">
        <h3><Gauge size={14} />Live</h3>
        <!-- As desktop's Live cards: a dash and the state while it isn't running. -->
        <div class="t">CPU<b>{alive ? `${Math.round(s.cpu)} %` : '—'}</b></div>
        {#if alive}<Spark values={samples[`${id}.cpu`]} color="var(--acc)" />{/if}
        <div class="t gap" title={alive ? memTitle(s.mem_bytes, cap) : undefined}>RAM<b>{alive ? bytes(s.mem_bytes) : '—'}{#if cap}<span class="muted fw">{` · heap limit ${bytes(cap)}`}</span>{/if}</b></div>
        {#if alive}<Spark values={samples[`${id}.mem`]} color="var(--blue)" />{:else}<div class="tiny muted gap">{stateText(s)}</div>{/if}
        <ServerAlerts server={s} part="live" />
      </div>
      <div class="card">
        <h3><Users size={14} />Players online <span class="muted fw">{s.players.length} / {s.max_players}</span></h3>
        {#each s.players as p (p)}
          <button class="pl row-hover" aria-haspopup="menu" title="Kick, operator, whitelist" onclick={(e) => openPlayer(e, p)}><img src={head(p, 20)} alt="" width="20" height="20" loading="lazy" /><span class="grow">{p}</span><ChevronDown size={12} /></button>
        {:else}
          <div class="small muted">{s.state === 'running' ? 'Nobody online.' : s.state === 'starting' ? 'Starting…' : s.state === 'stopping' ? (s.saving ? 'Saving worlds…' : 'Stopping…') : s.state === 'crashed' ? 'The server crashed.' : 'The server is stopped.'}</div>
        {/each}
      </div>
      <div class="card">
        <h3><Info size={14} />Server</h3>
        <div class="kv">
          <span>Port</span><span class="mono">{s.port}</span>
          <span>Memory</span><span>{s.max_memory ? `-Xmx${s.max_memory}` : 'not set'}</span>
          <span>Loader</span><span>{loaderText(s.loader) || '—'}</span>
          <span>Version</span><span>{s.version || '—'}</span>
          {#each facts as [label, v] (label)}<span>{label}</span><span>{v}</span>{/each}
        </div>
      </div>
    </aside>
    {/if}
  </div>
  {/if}
  </div>
  </div>
  <!-- Under the content, never over it: the list above only gets shorter while a notice is up. -->
  <NoticeDock {notices} key={id} />
{/if}

{#if playerMenu && s}
  <div class="popover menu pmenu" style="left: {playerMenu.x}px; top: {playerMenu.y}px" role="menu">
    <button class="menu-item" role="menuitem" onclick={() => playerDo('kick')}><LogOut size={13} />Kick…</button>
    <button class="menu-item" role="menuitem" onclick={() => playerDo('op')}><Crown size={13} />Make operator</button>
    <button class="menu-item" role="menuitem" onclick={() => playerDo('deop')}><ShieldOff size={13} />Remove operator</button>
    <div class="menu-sep"></div>
    <button class="menu-item" role="menuitem" onclick={() => playerDo('whitelist_add')}><UserPlus size={13} />Add to whitelist</button>
    <button class="menu-item" role="menuitem" onclick={() => playerDo('whitelist_remove')}><UserMinus size={13} />Remove from whitelist</button>
  </div>
{/if}

<svelte:window onclick={() => { more = false; playerMenu = null; }} onkeydown={(e) => { if (e.key === 'Escape') { more = false; playerMenu = null; } }} />


{#if relaySetup && s}<VpsRelaySetup server={s} onClose={() => (relaySetup = false)} />{/if}
{#if sharing && s}<ShareLog server={s} path={sharing.path} onClose={() => (sharing = null)} />{/if}
{#if packOpen && s}{#key packFile}<PackUpdate server={s} check={packOpen} file={packFile} onClose={() => (packOpen = null)} onDone={() => checkPack(true)} openHistory={() => nav('mods', 'history')} onOtherVersion={openVersions} />{/key}{/if}
{#if versionsOpen && s}<PackVersions server={s} check={versionsOpen} onPick={openUpdate} onClose={() => (versionsOpen = null)} />{/if}
{#if loaderOpen && s}<LoaderVersions server={s} onClose={() => (loaderOpen = false)} />{/if}
<RemoveToast />
{#if s && session.owner}<RemoveServer bind:this={removal} server={s} bind:inRoot={deletable} />{/if}
<style>
  .pad { padding: 18px; }
  /* Two lines of a set height, as desktop's header (server_head.rs): the name, state and buttons,
     then the facts, or what a start or stop is doing over the whole width. Nothing moves as the
     server goes up and down. */
  .head { position: relative; display: grid; grid-template-columns: auto minmax(0, 1fr) auto; grid-template-rows: 30px 24px; align-content: center; column-gap: 14px; row-gap: 4px; height: 78px; flex: none; padding: 0 18px; container: shead / inline-size; }
  .head > :global(*:not(.drift)) { position: relative; z-index: 1; }
  .head > :global(.ic), .change-icon { grid-row: 1 / 3; align-self: center; }
  .ttl { display: contents; }
  .chips { grid-column: 2; grid-row: 1; }
  .second { grid-column: 2 / 4; grid-row: 2; display: flex; align-items: center; min-width: 0; position: relative; z-index: 1; }
  .chips { position: relative; z-index: 2; }
  /* The icon is its own "Change icon" button: a pencil over it says so. */
  .change-icon { display: grid; flex: none; padding: 0; border: 0; background: none; border-radius: var(--radius); cursor: pointer; }
  .change-icon > :global(*) { grid-area: 1 / 1; }
  .pencil { display: grid; place-items: center; border-radius: var(--radius); background: #0009; color: #fff; opacity: 0; }
  .change-icon:hover .pencil, .change-icon:focus-visible .pencil { opacity: 1; }
  .head > .acts { grid-column: 3; grid-row: 1; flex: none; z-index: 2; }
  /* Start and Stop are one slot of a set width, so nothing moves as the server goes up and down. */
  .acts .pwr { min-width: 84px; justify-content: center; }
  .acts .kill:not(:disabled) { color: var(--red-text); }
  /* No clip here: a chip's popover hangs below the row. The title and the plain chips cut themselves. */
  .chips { flex-wrap: nowrap; min-width: 0; }
  .chips h2 { flex: 0 1 auto; min-width: 3.5em; max-width: 70%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .chips > :global(.chip) { flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  /* What the server is doing is never cut: the name and the other chips give way. */
  .chips > .chip.state { flex: none; }
  button.chip.state { cursor: pointer; font: inherit; font-size: 11.5px; border: 0; }
  /* The word "History" goes before the words on Restart and Stop, as desktop's. */
  @container shead (max-width: 820px) {
    .acts :global(.hist .lb) { display: none; }
  }
  @container shead (max-width: 620px) {
    .acts .lb { display: none; }
    .acts .pwr { min-width: 0; }
  }
  .wrap { flex-wrap: wrap; }
  h2 { font-size: 17px; font-weight: 700; }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .sleep { color: var(--t-gold); }
  /* The pill has its line's colour: blue while it starts, amber while it stops, red when it hangs. */
  .chip.state.going { color: var(--ink-blue); background: var(--blue-dim); }
  .chip.state.going .dot { background: var(--blue); }
  .chip.state.ending { color: var(--ink-gold); background: var(--gold-dim); }
  .chip.state.ending .dot { background: var(--gold); }
  .chip.state.bad { color: var(--ink-red); background: var(--red-dim); }
  .chip.state.bad .dot { background: var(--red); }
  .packup { cursor: pointer; max-width: 320px; overflow: hidden; text-overflow: ellipsis; }
  .packup:hover { filter: brightness(1.2); }
  /* Whole facts or none: one with no room wraps onto a hidden second line, from the end. */
  .facts { display: flex; flex-wrap: wrap; align-items: center; column-gap: 16px; height: 24px; line-height: 24px; color: var(--subtle); min-width: 0; overflow: hidden; }
  .facts > .fact { flex: 0 1 auto; max-width: 100%; height: 24px; overflow: hidden; white-space: nowrap; }
  .ft { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .fact { display: inline-flex; align-items: center; gap: 6px; padding: 0; color: inherit; }
  .fi { display: inline-flex; color: var(--muted); flex: none; }
  .fi.g { color: var(--t-green); } .fi.o { color: var(--t-gold); } .fi.b { color: var(--t-blue); }
  .cpi { display: inline-flex; align-items: center; padding: 3px 4px; margin-left: -2px; border-radius: var(--radius-sm); color: var(--muted); }
  .cpi:hover { background: var(--raise); color: var(--text); }
  .vlink:hover { color: var(--t-acc); }
  /* The server's pages down the side (desktop's server_nav.rs); icons only where the page is narrow. */
  .withside { flex: 1; min-height: 0; display: flex; border-top: 1px solid var(--line); }
  .page { flex: 1; min-width: 0; min-height: 0; display: flex; flex-direction: column; padding-top: 14px; }
  .side { width: 200px; flex: none; overflow-y: auto; border-right: 1px solid var(--line); padding: 8px 10px; }
  .si { display: flex; align-items: center; gap: 10px; width: 100%; height: 30px; padding: 0 10px; border-radius: var(--radius); color: var(--subtle); text-align: left; white-space: nowrap; position: relative; }
  .si.row-sel { color: var(--text); font-weight: 500; }
  .si :global(svg) { flex: none; color: var(--muted); }
  .si.row-sel :global(svg) { color: var(--t-acc); }
  .si .lb { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .si .n { font-size: 11.5px; color: var(--muted); }
  .si .dot { width: 7px; height: 7px; background: var(--red); }
  .gh { padding: 12px 10px 4px; font-size: 11px; font-weight: 600; text-transform: uppercase; color: var(--muted); }
  .withside.narrow .side { width: 52px; padding: 8px; }
  .withside.narrow .si { justify-content: center; padding: 0; }
  .withside.narrow .si .lb, .withside.narrow .si .n, .withside.narrow .gh span { display: none; }
  .withside.narrow .si .dot { position: absolute; top: 5px; right: 5px; }
  .withside.narrow .gh { padding: 0; height: 1px; margin: 6px 0; background: var(--line); }
  .morewrap { position: relative; }
  .drop { position: absolute; right: 0; top: calc(100% + 4px); z-index: 40; }
  .menu-item.bad { color: var(--red-text); }
  .menu-item:disabled { opacity: .45; cursor: default; background: none; }
  .pmenu { position: fixed; z-index: 80; }
  .full { flex: 1; min-height: 0; display: flex; flex-direction: column; padding: 0 18px 18px; }
  .full.scroll { overflow: auto; display: block; }
  .split { flex: 1; min-height: 0; display: flex; gap: 14px; padding: 0 18px 18px; }
  .main { flex: 1; min-width: 0; min-height: 0; display: flex; flex-direction: column; overflow-y: auto; }
  .rail { width: 290px; flex: none; display: flex; flex-direction: column; gap: 12px; overflow: auto; }
  .t { display: flex; justify-content: space-between; font-size: 11.5px; color: var(--muted); }
  .t b { color: var(--text); font-weight: 500; }
  .gap { margin-top: 10px; }
  .fw { font-weight: 400; }
  .pl { display: flex; align-items: center; gap: 8px; padding: 4px 6px; margin: 0 -6px; width: calc(100% + 12px); border-radius: var(--radius); text-align: left; color: var(--text); }
  .pl :global(svg) { color: var(--muted); flex: none; }
  .pl img { border-radius: var(--radius-sm); background: var(--raise); flex: none; }
  .grow { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .kv { display: grid; grid-template-columns: auto 1fr; gap: 6px 14px; font-size: 12.5px; }
  .kv span:nth-child(odd) { color: var(--muted); }
  /* Stacked: the page scrolls as one column. Without this, .main and .rail
     keep their shrunk flex heights and the console and relay card spill over
     the rail below them. */
  .withside.stack .split { flex-direction: column; overflow-y: auto; }
  .withside.stack .main { flex: none; min-height: auto; overflow: visible; }
  .withside.stack .rail { width: auto; flex: none; overflow: visible; }
  .withside.stack .main :global(.term) { min-height: 60vh; }
</style>
