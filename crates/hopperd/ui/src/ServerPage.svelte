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
  import { bytes, uptime, xmx, stateText, stateKey, stateTip, bootLeft, memTitle, loaderText, booting } from './lib/format.js';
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
  import Progress from './Progress.svelte';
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

  // The tabs, in desktop's order for a Hopper Server's servers.
  const TABS = [
    ['console', 'Console', SquareTerminal],
    ['logs', 'Logs & crashes', Stethoscope],
    ['files', 'Files', FolderOpen],
    ['mods', 'Mods', Puzzle],
    ['configs', 'Configs', FileCog],
    ['worlds', 'Worlds', Globe],
    ['datapacks', 'Data packs', Database],
    ['players', 'Players', Users],
    ['backups', 'Backups', Archive],
    ['schedule', 'Schedule', Clock],
    ['settings', 'Settings', Settings2],
  ];
  // Looked at: Logs & crashes' dot goes.
  $effect(() => {
    if (tab === 'logs') markSeen(id);
  });
  const onTab = (t) => (t === 'files' ? filesTab : tab === t);

  // Narrow: the last tabs fold into "More (N)", as the desktop's do. The open tab, and Logs &
  // crashes while it has a crash to show, never fold. Every tab is also drawn in a hidden row,
  // to know how wide it is.
  const TAB_GAP = 20;
  const MORE_W = 96;
  let navW = $state(0);
  let measureW = $state(0);
  let measure = $state(null);
  let sizes = $state([]);
  let moreTabs = $state(false);
  $effect(() => {
    measureW;
    online;
    if (measure) sizes = [...measure.children].map((c) => c.getBoundingClientRect().width);
  });
  const folded = $derived.by(() => {
    const n = TABS.length;
    const avail = navW - 36;
    if (avail <= 0 || sizes.length !== n) return [];
    const pin = TABS.map(([t]) => onTab(t) || (t === 'logs' && unseen(id)));
    const fold = [];
    const width = () => {
      const kept = sizes.filter((_, i) => !fold.includes(i));
      return kept.reduce((a, b) => a + b, 0) + TAB_GAP * Math.max(kept.length - 1, 0) + (fold.length ? MORE_W + TAB_GAP : 0);
    };
    for (let i = n - 1; i >= 0 && width() > avail; i--) if (!pin[i]) fold.push(i);
    return fold.sort((a, b) => a - b);
  });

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
    <div class="ttl" bind:clientWidth={ttlW}>
      <div class="row chips">
        <h2 title="{s.name}\n{s.path}">{s.name}</h2>
        <svelte:element this={pillRun ? 'button' : 'span'} class="chip state {stateKey(s)}" title={pillTip} onclick={pillRun?.onclick}><span class="dot {stateKey(s)}"></span>{stateText(s)}{s.boot && !s.progress ? ` · ${s.boot.label}` : ''}{alive && !s.progress ? ` · ${uptime(s.uptime_secs)}` : ''}{s.exit_code != null ? ` · exit ${s.exit_code}` : ''}</svelte:element>
        {#if s.sending}<button class="chip warn" title="Its files are being sent to another panel. It can't start until that's done. Click to see how far it got." onclick={() => openMove(s)}>Sending</button>
        {:else if packJobs.byId[s.id]}{@const pj = packJobs.byId[s.id]}<span class="chip acc packup" title="{pj.detail || 'Updating'}. Its toast says how it ended."><span class="spinner"></span>Updating{pj.to ? ` to ${shortVersions(packCheck?.pack?.current?.name || '', pj.to)[1]}` : ''}{pj.progress != null ? ` · ${Math.floor(pj.progress * 100)}%` : ''}</span>{:else if packShort}<button class="chip acc packup" title="{packCheck.pack.name}: {packNewer.length} newer version{packNewer.length === 1 ? '' : 's'}. Review the changelog and update." onclick={() => openUpdate()}><PackagePlus size={12} />Pack update {packShort[0]} → {packShort[1]}</button>{/if}
        <SyncChip chips={headChips} room={ttlW > 0 ? Math.max(1, ttlW - 330) : 0} />
      </div>
      <!-- Facts as in desktop's header: icon, then the value; the folder is in the "…" menu. -->
      <div class="facts small">
        {#if s.version}<button class="fact vlink" title="Change Minecraft version (Settings › Version)" onclick={() => nav('settings', 'version')}><span class="fi g"><Box size={13} /></span><span class="ft">Minecraft {s.version}</span></button>{/if}
        {#if s.loader}<svelte:element this={hasLoader ? 'button' : 'span'} class="fact ldr" class:vlink={hasLoader} title={hasLoader ? 'Loader versions and changelog' : undefined} onclick={hasLoader ? () => (loaderOpen = true) : undefined}><span class="fi o"><Blocks size={13} /></span><span class="ft">{loaderText(s.loader)}</span></svelte:element>{/if}
        {#if packCheck?.pack}<button class="fact vlink pk" title="{packCheck.pack.name}: versions and changelogs" onclick={openVersions}><span class="fi b"><Tag size={13} /></span><span class="ft">{packCheck.pack.current.name}</span></button>{/if}
        <span class="fact muted soft">
          <span class="fi"><Globe size={13} /></span>
          {#if s.addresses?.length}<span class="mono ft adr" title={s.addresses.join(', ')}>{s.addresses[0]}{s.addresses.length > 1 ? ` +${s.addresses.length - 1}` : ''}</span><button class="cpi" title="Copy the address" aria-label="Copy the address" onclick={() => copyOf(s.addresses[0], s.addresses[0])}><Copy size={12} /></button>{/if}<span class="mono ft">:{s.port}</span>
        </span>
        {#if s.state === 'running' && !panel}<span class="fact"><span class="fi"><Gauge size={13} /></span><ServerAlerts server={s} part="fact" /></span>{/if}
        {#if stateKey(s) === 'sleeping' && s.wakes_on_join}<span class="fact sleep soft"><span class="ft">Wakes when someone joins</span></span>{/if}
      </div>
      {#if s.progress}
        <!-- How far a start or stop has got; the server list shows players the same. -->
        <Progress server={s} kill={false} />
      {:else if s.state === 'starting' && s.boot}
        <div class="boot" title={s.boot.steps.map((x) => `${x.state === 'done' ? '✔' : x.state === 'now' ? '▶' : '·'} ${x.label}`).join('\n')}>
          <div class="bar" class:b={!s.boot.slow} class:slow={s.boot.slow}><i style="width: {s.boot.percent}%"></i></div>
          <span class="tiny muted">{bootLeft(s.boot)}</span>
        </div>
      {/if}
    </div>
    <div class="row acts">
      <HistoryButton {id} onOpen={() => nav('mods', 'history')} />
      <div class="morewrap">
        <button class="btn icon ghost" title="More" aria-haspopup="menu" aria-expanded={more} onclick={(e) => { e.stopPropagation(); playerMenu = null; moreTabs = false; more = !more; }}><Ellipsis size={15} /></button>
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

  <nav class="tabs" bind:clientWidth={navW}>
    <div class="trow">
      {#each TABS as [t, label, Icon], i (t)}
        {#if !folded.includes(i)}
          <button class:tab-sel={onTab(t)} title={label} onclick={() => nav(t)}><Icon size={14} /><span class="lb">{label}</span>{#if t === 'logs' && tab !== 'logs' && unseen(id)}<i class="dot" title="A crash you haven't looked at"></i>{/if}{t === 'players' && online != null ? ` ${online}` : ''}</button>
        {/if}
      {/each}
    </div>
    {#if folded.length}
      <div class="morewrap">
        <button class="more-tabs" aria-haspopup="menu" aria-expanded={moreTabs} onclick={(e) => { e.stopPropagation(); more = false; playerMenu = null; moreTabs = !moreTabs; }}>More ({folded.length})<ChevronDown size={13} /></button>
        {#if moreTabs}
          <div class="popover menu drop" role="menu">
            {#each folded as i (i)}
              {@const [t, label, Icon] = TABS[i]}
              <button class="menu-item" role="menuitem" onclick={() => ((moreTabs = false), nav(t))}><Icon size={13} />{label}{t === 'players' && online != null ? ` ${online}` : ''}</button>
            {/each}
          </div>
        {/if}
      </div>
    {/if}
    <div class="tclip" aria-hidden="true"><div class="tmeasure" bind:this={measure} bind:clientWidth={measureW}>
      {#each TABS as [t, label, Icon] (t)}
        <button tabindex="-1"><Icon size={14} /><span class="lb">{label}</span>{t === 'logs' && unseen(id) ? '    ' : ''}{t === 'players' && online != null ? ` ${online}` : ''}</button>
      {/each}
    </div></div>
  </nav>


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

<svelte:window onclick={() => { more = false; moreTabs = false; playerMenu = null; }} onkeydown={(e) => { if (e.key === 'Escape') { more = false; moreTabs = false; playerMenu = null; } }} />


{#if relaySetup && s}<VpsRelaySetup server={s} onClose={() => (relaySetup = false)} />{/if}
{#if sharing && s}<ShareLog server={s} path={sharing.path} onClose={() => (sharing = null)} />{/if}
{#if packOpen && s}{#key packFile}<PackUpdate server={s} check={packOpen} file={packFile} onClose={() => (packOpen = null)} onDone={() => checkPack(true)} openHistory={() => nav('mods', 'history')} onOtherVersion={openVersions} />{/key}{/if}
{#if versionsOpen && s}<PackVersions server={s} check={versionsOpen} onPick={openUpdate} onClose={() => (versionsOpen = null)} />{/if}
{#if loaderOpen && s}<LoaderVersions server={s} onClose={() => (loaderOpen = false)} />{/if}
<RemoveToast />
{#if s && session.owner}<RemoveServer bind:this={removal} server={s} bind:inRoot={deletable} />{/if}
<style>
  .pad { padding: 18px; }
  /* One line at any width, as desktop's header: chips and facts ellipsize,
     then the power buttons drop their words; the actions never move down. */
  .head { position: relative; display: flex; align-items: center; gap: 12px; padding: 16px 18px 12px; container: shead / inline-size; }
  .head > :global(*:not(.drift)) { position: relative; z-index: 1; }
  .ttl { flex: 1; min-width: 0; }
  /* The icon is its own "Change icon" button: a pencil over it says so. */
  .change-icon { display: grid; flex: none; padding: 0; border: 0; background: none; border-radius: var(--radius); cursor: pointer; }
  .change-icon > :global(*) { grid-area: 1 / 1; }
  .pencil { display: grid; place-items: center; border-radius: var(--radius); background: #0009; color: #fff; opacity: 0; }
  .change-icon:hover .pencil, .change-icon:focus-visible .pencil { opacity: 1; }
  /* By the title, so a progress bar growing the header doesn't move them. */
  .acts { flex: none; align-self: flex-start; margin-top: 7px; }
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
    /* Narrow: what the server is doing is never cut. The name keeps the first
       line (ellipsized when it alone is too long) and the state drops under it
       whole, wrapping its own words if they are still too long. */
    .chips { flex-wrap: wrap; gap: 2px 8px; }
    .chips h2 { max-width: 100%; }
    .chips > .chip.state { flex: none; max-width: 100%; overflow: visible; white-space: normal; }
  }
  .wrap { flex-wrap: wrap; }
  h2 { font-size: 17px; font-weight: 700; }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .sleep { color: var(--t-gold); }
  .boot { display: flex; align-items: center; gap: 10px; margin-top: 7px; max-width: 520px; }
  .boot .bar { flex: 1; min-width: 80px; }
  .boot .bar.slow i { background: var(--gold); }
  .packup { cursor: pointer; max-width: 320px; overflow: hidden; text-overflow: ellipsis; }
  .packup:hover { filter: brightness(1.2); }
  .facts { display: flex; flex-wrap: nowrap; align-items: center; color: var(--subtle); margin-top: 2px; min-width: 0; overflow: hidden; }
  /* The 16px between facts sits inside each fact, not as a gap: a fact that has
     given up all its room then takes its spacing with it. */
  .facts > .fact + .fact > :first-child { margin-left: 16px; }
  /* Every fact ends in "…" instead of being cut mid-word. A flex row hands its
     shortage out by shrink factor × size, so the least important give way
     first: the address and the sleep note (1000), then the pack version, the
     loader, and last the Minecraft version. */
  .facts > .fact { flex: 0 1 auto; min-width: 0; overflow: hidden; white-space: nowrap; }
  .facts > .fact.ldr { flex-shrink: 2; }
  .facts > .fact.pk { flex-shrink: 4; }
  .facts > .fact.soft { flex-shrink: 1000; }
  .ft { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .facts > .fact.muted .adr { flex-shrink: 1000; }
  .fact { display: inline-flex; align-items: center; gap: 6px; padding: 0; color: inherit; }
  .fi { display: inline-flex; color: var(--muted); flex: none; }
  .fi.g { color: var(--t-green); } .fi.o { color: var(--t-gold); } .fi.b { color: var(--t-blue); }
  .cpi { display: inline-flex; align-items: center; padding: 3px 4px; margin-left: -2px; border-radius: var(--radius-sm); color: var(--muted); }
  .cpi:hover { background: var(--raise); color: var(--text); }
  .vlink:hover { color: var(--t-acc); }
  /* Narrow: the facts take as many lines as they need instead of shrinking to stubs.
     Down here so it wins over the one-line rules above. */
  @container shead (max-width: 620px) {
    .facts { flex-wrap: wrap; gap: 2px 16px; }
    .facts > .fact { flex: none; max-width: 100%; }
    .facts > .fact.soft { flex: 0 1 auto; }
    .facts > .fact + .fact > :first-child { margin-left: 0; }
  }
  .tabs { display: flex; align-items: center; gap: 20px; padding: 0 18px; border-bottom: 1px solid var(--line); margin-bottom: 14px; position: relative; }
  .trow { display: flex; gap: 20px; flex: 1; min-width: 0; overflow-x: auto; }
  /* The hidden tab measuring row is wider than the page; clip it in a zero-size box so it adds nothing to the scroll width. */
  .tclip { position: absolute; left: 0; top: 0; width: 0; height: 0; overflow: hidden; }
  .tmeasure { visibility: hidden; pointer-events: none; display: flex; gap: 20px; width: max-content; }
  .more-tabs { display: inline-flex; align-items: center; gap: 4px; padding: 9px 0; color: var(--subtle); font-weight: 500; white-space: nowrap; }
  .more-tabs:hover { color: var(--text); }
  .tabs button { display: inline-flex; align-items: center; gap: 6px; padding: 9px 0; color: var(--subtle); font-weight: 500; white-space: nowrap; }
  .tabs button:hover { color: var(--text); }
  .tabs button :global(svg) { color: var(--muted); }
  .tabs button.tab-sel :global(svg) { color: var(--t-acc); }
  .morewrap { position: relative; }
  .drop { position: absolute; right: 0; top: calc(100% + 4px); z-index: 40; }
  .menu-item.bad { color: var(--red-text); }
  .menu-item:disabled { opacity: .45; cursor: default; background: none; }
  .pmenu { position: fixed; z-index: 80; }
  .tabs .dot { display: inline-block; width: 7px; height: 7px; border-radius: 50%; background: var(--red); margin-left: 6px; }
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
  @media (max-width: 900px) {
    .split { flex-direction: column; overflow-y: auto; }
    .main { flex: none; min-height: auto; overflow: visible; }
    .rail { width: auto; flex: none; overflow: visible; }
    .main :global(.term) { min-height: 60vh; }
  }
</style>
