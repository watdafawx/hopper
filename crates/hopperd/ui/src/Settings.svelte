<script>
  import { onChange } from './lib/changes.svelte.js';
  import { onDestroy, onMount, untrack } from 'svelte';
  import CopyServer from './CopyServer.svelte';
  import VersionPage from './VersionPage.svelte';
  import { session } from './lib/me.svelte.js';
  // Settings, one section per page like Hopper desktop's settings: a list
  // on the left switches the page, each page is one column (label left,
  // control right). Search finds a setting on any page. Changes to
  // server.properties, memory and the Java arguments all wait in one save
  // bar; Discard puts every one back.
  import { SlidersHorizontal, MemoryStick, Save, Search, Globe, Users, Map as MapIcon, ListTree, X, ImageUp, ArrowRightLeft, Eye, EyeOff } from '@lucide/svelte';
  import { api, here } from './lib/api.js';
  import { say } from './lib/toast.svelte.js';
  import { choose, confirmIt } from './lib/dialog.svelte.js';
  import { leave } from './lib/leave.js';
  import { inSettings, pageMatches, PAGE_HINT, portCheckPath, searchTitle } from './lib/serversettings.js';
  import { openIconPicker } from './lib/iconpick.svelte.js';
  import { onUploaded } from './lib/transfers.svelte.js';
  import Address from './Address.svelte';
  import Sleep from './Sleep.svelte';
  import MotdEditor from './MotdEditor.svelte';
  import Avatar from './Avatar.svelte';
  import JavaPage from './JavaPage.svelte';
  import { flagsToText, withoutMemory } from './lib/jvm.js';
  import { rightClear } from './lib/rightclear.js';

  // `start`: the page to open on (the header's "Minecraft 1.21.1" opens Version).
  let { server, start = '' } = $props();
  // A viewer only looks: the panel turns their saves down, so the controls are off too.
  const viewOnly = $derived(session.role === 'viewer');
  // The live feed hands over a new `server` object every second; effects
  // that should run once per server key on the id alone.
  const sid = $derived(server.id);
  let props = $state(null);
  let values = $state({});
  /** What the form started with (file values, else Minecraft's defaults). */
  let orig = $state({});
  let jvm = $state(null);
  /** The memory slider's two ends in MB: -Xms (0: none) and -Xmx, and
   * what they started at (the server's, else 4 GB and none). */
  let xmx = $state(4096);
  let xms = $state(0);
  let xmxOrig = $state(4096);
  let xmsOrig = $state(0);
  /** The Java arguments box, one per line, and what it loaded with. */
  let flagsText = $state('');
  let flagsOrig = $state('');
  let filter = $state('');
  let saving = $state(false);
  let page = $state(untrack(() => start || 'general'));
  /** The two cards that save on their own (Sleep, Address). */
  let sleepCard = $state(null);
  let addressCard = $state(null);

  /** Pages; groups of server.properties keys on each (a heading, keys). */
  const PAGES = [
    ['general', 'General', SlidersHorizontal, [['Server list', ['motd']], ['Game', ['difficulty', 'gamemode', 'hardcore', 'pvp', 'enable-command-block']]]],
    ['version', 'Version', ArrowRightLeft, []],
    ['players', 'Players & access', Users, [['Players', ['max-players', 'spawn-protection', 'allow-flight']], ['Who can join', ['online-mode', 'white-list']]]],
    ['world', 'World', MapIcon, [['World', ['level-name', 'level-seed']], ['Performance', ['view-distance', 'simulation-distance']]]],
    ['network', 'Network & address', Globe, [['Network', ['server-port']]]],
    ['java', 'Memory & Java', MemoryStick, []],
    ['all', 'All properties', ListTree, []],
  ];
  // The keys desktop masks too: RCON's password, the management server's
  // secret and its keystore password, and any later key named like them.
  const SECRET = /password|secret|token/i;
  let shown = $state({});
  const UNITS = { 'view-distance': 'chunks', 'simulation-distance': 'chunks', 'spawn-protection': 'blocks', 'max-players': 'players' };

  const base = $derived(`/servers/${encodeURIComponent(server.id)}`);
  const q = $derived(filter.trim().toLowerCase());
  const specs = $derived(props?.specs || []);
  const spec = (k) => specs.find((s) => s.key === k);
  const allKeys = $derived([...new Set([...specs.map((s) => s.key), ...Object.keys(values)])].sort());
  const match = (k) => {
    const s = spec(k);
    return `${k} ${s?.label || ''} ${s?.description || ''}`.toLowerCase().includes(q);
  };
  const hits = $derived(q ? allKeys.filter(match) : []);
  const pageHits = $derived(q ? PAGES.filter(([id]) => pageMatches(id, q)) : []);
  // A cleared number box binds null: it's an empty value, not "null".
  const str = (v) => (v == null ? '' : String(v));
  const changed = $derived(Object.keys(values).filter((k) => str(values[k]) !== str(orig[k])));
  // Memory and the Java arguments wait in the save bar with the
  // properties, as in desktop's Settings tab.
  const memDirty = $derived(!!jvm && (Number(xmx) !== xmxOrig || Number(xms) !== xmsOrig));
  const flagsDirty = $derived(!!jvm && flagsText !== flagsOrig);
  const changes = $derived([...changed, ...(memDirty ? ['Memory'] : []), ...(flagsDirty ? ['Java arguments'] : [])]);
  const alive = $derived(['running', 'starting', 'stopping'].includes(server.state));
  // An unknown page in the link (#/server/<id>/settings/<page>) opens
  // General; Start files is part of Memory & Java now.
  const cur = $derived(PAGES.find((p) => p[0] === (page === 'files' ? 'java' : page)) || PAGES[0]);
  const pg = $derived(cur[0]);
  // Sleep and Address stay on the page, hidden, while they hold something
  // that isn't saved: another page or a search doesn't drop it.
  const showSleep = $derived(!q && pg === 'general');
  const showAddress = $derived(!q && pg === 'network');
  const cards = $derived([sleepCard, addressCard].filter((c) => c?.unsaved()));

  /** Reads server.properties into the form (Minecraft's defaults for
   * keys the file doesn't have). */
  async function loadProps() {
    props = await api(`${base}/properties`);
    const v = { ...props.values };
    for (const s of props.specs) if (!(s.key in v)) v[s.key] = s.default;
    values = v;
    orig = { ...v };
  }

  async function load() {
    try {
      await loadProps();
      setJvm(await api(`${base}/jvm`));
    } catch (e) {
      say(e.message, true);
    }
  }

  /** The settings changed elsewhere: read them again, keeping what this
   * form changed and hasn't saved yet on top. */
  async function fromPanel() {
    if (saving) return;
    const mine = Object.fromEntries(changed.map((k) => [k, values[k]]));
    const mem = memDirty ? [xmx, xms] : null;
    const flags = flagsDirty ? flagsText : null;
    await load();
    for (const [k, v] of Object.entries(mine)) values[k] = v;
    if (mem) [xmx, xms] = mem;
    if (flags != null) flagsText = flags;
  }

  /** Keys among `keys` that changed in the file since the form read it
   * (the server, a command or someone else saved it meanwhile). */
  async function changedOnDisk(keys) {
    try {
      const now = (await api(`${base}/properties`)).values || {};
      return keys.filter((k) => k in now && str(now[k]) !== str(orig[k]));
    } catch {
      return [];
    }
  }

  /** Saves everything in the save bar: server.properties, then memory and
   * the Java arguments in one go. A part that saved stops counting as a
   * change, so after a failure only what didn't save is left. */
  async function saveAll() {
    saving = true;
    let restart = false;
    try {
      if (changed.length) {
        const keys = [...changed];
        const clash = await changedOnDisk(keys);
        if (clash.length && !(await confirmIt('Save anyway?', {
          body: `${clash.slice(0, 3).join(', ')}${clash.length > 3 ? '…' : ''} changed in server.properties since you opened Settings. Saving puts your value${clash.length === 1 ? '' : 's'} in place of ${clash.length === 1 ? 'it' : 'them'}.`,
          ok: 'Save anyway',
        }))) return;
        const out = {};
        for (const k of keys) out[k] = str(values[k]);
        restart = (await api(`${base}/properties`, { method: 'PUT', body: { values: out } })).restart_needed || restart;
        orig = { ...orig, ...out };
      }
      if (memDirty || flagsDirty) {
        // The server applies -Xmx, the flags text, then -Xms. The slider
        // sets memory: -Xms / -Xmx typed in the box are left out.
        const body = {};
        if (memDirty) { body.memory_mb = Number(xmx); body.xms_mb = Number(xms); }
        if (flagsDirty) body.flags_text = withoutMemory(flagsText);
        restart = (await api(`${base}/jvm`, { method: 'PUT', body })).restart_needed || restart;
        setJvm(await api(`${base}/jvm`));
      }
      say(restart ? 'Saved. Restart the server to apply.' : 'Saved.');
      await loadProps();
    } catch (e) {
      say(e.message, true);
    } finally {
      saving = false;
    }
  }

  // Leaving Settings by a tab, link, the palette or back/forward: ask first,
  // as the file editor does (Shell puts the old address back meanwhile).
  let leaving = false;
  const unsaved = () => !viewOnly && !leaving && (changes.length > 0 || cards.length > 0);
  const leaveGuard = {
    blocked: (to = '') => unsaved() && !inSettings(to, `${here()}/server/${encodeURIComponent(sid)}/settings`),
    async settle() {
      const r = await choose(`Save ${server.name}'s settings before leaving?`, { body: 'Your changes are dropped unless you save them.', ok: 'Save', alt: 'Discard changes' });
      if (r === 'alt') leaving = true;
      else if (r === 'ok') {
        for (const c of cards) await c.save();
        if (changes.length) await saveAll();
      }
      return r != null && !unsaved();
    },
  };
  leave.guard = leaveGuard;
  function beforeClose(e) {
    if (unsaved()) e.preventDefault();
  }
  onMount(() => addEventListener('beforeunload', beforeClose));
  onDestroy(() => {
    if (leave.guard === leaveGuard) leave.guard = null;
    removeEventListener('beforeunload', beforeClose);
  });

  // The header's "Minecraft 1.21.1" while Settings is open already.
  $effect(() => {
    page = start || 'general';
    filter = '';
  });

  function discard() {
    values = { ...orig };
    xmx = xmxOrig;
    xms = xmsOrig;
    flagsText = flagsOrig;
  }

  function setJvm(j) {
    jvm = j;
    xmxOrig = xmx = j.memory_mb || xmxOrig;
    // -Xms from user_jvm_args.txt; one under 1 GB shows at the slider's start.
    xmsOrig = xms = Math.min(j.xms_mb || 0, xmx);
    flagsOrig = flagsText = flagsToText(j.flags);
  }

  // A new port another server here uses (or something listens on): say so
  // and offer a free one, as the New server form does.
  let portCheck = $state(null);
  let portTimer;
  $effect(() => {
    const p = Number(values['server-port']);
    const id = sid;
    clearTimeout(portTimer);
    if (!props || !p || p === Number(orig['server-port'])) { portCheck = null; return; }
    portTimer = setTimeout(() => api(portCheckPath(id, p)).then((r) => { if (Number(values['server-port']) === p) portCheck = r; }, () => (portCheck = null)), 300);
  });

  const gb = (mb) => (mb >= 1024 ? `${(mb / 1024).toFixed(mb % 1024 ? 1 : 0)} GB` : `${mb} MB`);
  const dirty = (k) => str(values[k]) !== str(orig[k]);

  $effect(() => {
    sid;
    load();
    const off = onUploaded((s, folder) => s === sid && folder === '' && say('Server icon changed. The server list shows it after a restart.'));
    return () => off();
  });

  // Changed elsewhere (another tab, Hopper desktop, on disk): show it.
  $effect(() => onChange(sid, ['server'], fromPanel));
</script>

<!-- Passwords stay hidden until asked for (the panel may have made them). -->
{#snippet text(k)}
  {#if SECRET.test(k)}
    <div class="input wide"><input type={shown[k] ? 'text' : 'password'} autocomplete="off" bind:value={values[k]} /><button class="btn sm ghost icon" title={shown[k] ? 'Hide' : 'Show'} onclick={() => (shown[k] = !shown[k])}>{#if shown[k]}<EyeOff size={13} />{:else}<Eye size={13} />{/if}</button></div>
  {:else}
    <div class="input wide"><input bind:value={values[k]} /></div>
  {/if}
{/snippet}

<!-- A key the relay through a VPS sets: the reason instead of the usual
     line, a link to the relay card, and the control locked (design/vps-relay.md). -->
{#snippet lockline(why)}
  {why} <a class="relay-link" href="#/server/{encodeURIComponent(sid)}">Relay settings</a>
{/snippet}

{#snippet field(k)}
  {@const s = spec(k)}
  {@const why = props?.locked?.[k]}
  {#if k === 'motd'}
    <!-- The message gets the whole width: tools, two lines and a preview. -->
    <div class="fl full" class:dirty={dirty(k)}>
      <div class="lab"><div>{s?.label || 'Message of the day'}</div><div class="tiny muted">{s?.description || ''} Use variables like {'{pack_version}'} to keep it up to date. <span class="mono key">motd</span></div></div>
      <MotdEditor {server} bind:value={values.motd} vars={props?.motd_vars || {}} />
    </div>
  {:else if s}
    <div class="fl" class:dirty={dirty(k)}>
      <div class="lab"><div>{s.label}</div><div class="tiny muted">{#if why}{@render lockline(why)}{:else}{s.description}{/if} <span class="mono key">{s.key}</span></div></div>
      <fieldset class="ctl" disabled={!!why} title={why ? 'Set by the relay' : undefined}>
        {#if s.kind === 'bool'}
          <label class="switch" title={values[k] === 'true' ? 'On' : 'Off'}><input type="checkbox" checked={values[k] === 'true'} onchange={(e) => (values[k] = e.currentTarget.checked ? 'true' : 'false')} /><span></span></label>
        {:else if s.kind === 'enum'}
          <select class="sel" bind:value={values[k]} aria-label={s.label}>{#each s.options as o (o)}<option value={o}>{o}</option>{/each}</select>
        {:else if s.kind === 'int'}
          <div class="row"><div class="input w"><input type="number" min={s.min} max={s.max} bind:value={values[k]} /></div>{#if UNITS[k]}<span class="tiny muted">{UNITS[k]}</span>{/if}</div>
          {#if k === 'server-port' && portCheck?.message}<div class="tiny port-warn row"><span>{portCheck.message}</span>{#if portCheck.suggest}<button class="btn sm" onclick={() => (values[k] = String(portCheck.suggest))}>Use {portCheck.suggest}</button>{/if}</div>{/if}
        {:else}
          {@render text(k)}
        {/if}
      </fieldset>
    </div>
  {:else}
    <div class="fl" class:dirty={dirty(k)}>
      <div class="lab"><div class="mono small">{k}</div>{#if why}<div class="tiny muted">{@render lockline(why)}</div>{/if}</div>
      <fieldset class="ctl" disabled={!!why} title={why ? 'Set by the relay' : undefined}>{@render text(k)}</fieldset>
    </div>
  {/if}
{/snippet}

<div class="layout">
  <nav class="secs">
    <div class="input find"><Search size={13} /><input use:rightClear placeholder="Find a setting" bind:value={filter} />{#if filter}<button class="x" onclick={() => (filter = '')}><X size={12} /></button>{/if}</div>
    {#each PAGES as [id, label, Icon] (id)}
      <button class="row-hover" class:row-sel={!q && pg === id} onclick={() => { filter = ''; page = id; }}><Icon size={14} />{label}{id === 'all' ? ` ${allKeys.length}` : ''}</button>
    {/each}
  </nav>

  <fieldset class="form" class:wide-java={pg === 'java'} disabled={viewOnly}>
    {#if viewOnly}<div class="small muted viewnote">View only: your account can look at these settings but not change them.</div>{/if}
    {#if !props}
      <div class="skel"><i></i></div><div class="skel"><i></i></div><div class="skel"><i></i></div><div class="skel"><i></i></div>
    {:else if q}
      <h2>{searchTitle(hits.length, pageHits.length, filter)}</h2>
      {#each pageHits as [id, label, Icon] (id)}<button class="pagehit row-hover" onclick={() => { filter = ''; page = id; }}><Icon size={14} />{label}<span class="tiny muted">{PAGE_HINT[id]}</span></button>{/each}
      {#each hits as k (k)}{@render field(k)}{/each}
      {#if !hits.length && !pageHits.length}<div class="small muted">Nothing matches. Try the key name, like view-distance.</div>{/if}
    {:else}
      <h2>{cur[1]}</h2>
      {#each cur[3] as [heading, keys] (heading)}
        <h4>{heading}</h4>
        {#if pg === 'general' && heading === 'Server list'}
          {@render field('motd')}
          <div class="fl">
            <div class="lab"><div>Icon</div><div class="tiny muted">server-icon.png in the server folder, 64 × 64 PNG</div></div>
            <div class="ctl row"><Avatar {server} cls="ic" /><button class="btn sm" onclick={() => openIconPicker(server)}><ImageUp size={13} />Change…</button></div>
          </div>
        {:else}
          {#each keys as k (k)}{@render field(k)}{/each}
        {/if}
      {/each}

      {#if pg === 'version'}
        <VersionPage {server} />
      {/if}
      {#if pg === 'java'}
        {#if jvm}
          <JavaPage {server} {jvm} bind:xms bind:xmx bind:flagsText dirty={{ memory: memDirty, flags: flagsDirty }} />
        {:else}
          <div class="small muted">The panel didn't say how this server starts.</div>
        {/if}
      {:else if pg === 'all'}
        <div class="tiny muted hint">Every key in server.properties. Keys without a description here are shown by name.</div>
        {#each allKeys as k (k)}{@render field(k)}{/each}
      {/if}
    {/if}
    {#if props && (showSleep || sleepCard?.unsaved())}
      <div class="kept" hidden={!showSleep}>
        <h4>Sleep</h4>
        <Sleep bind:this={sleepCard} {server} />
      </div>
    {/if}
    {#if props && showSleep}<CopyServer {server} />{/if}
    {#if props && (showAddress || addressCard?.unsaved())}
      <div class="kept" hidden={!showAddress}>
        <h4>Address players join by</h4>
        <Address bind:this={addressCard} {server} ongeneral={() => (page = 'general')} />
      </div>
    {/if}
  </fieldset>
</div>

{#if changes.length}
  <div class="savebar card row">
    <div class="grow"><div class="small ell">{changes.length} unsaved change{changes.length === 1 ? '' : 's'}: {changes.slice(0, 3).join(', ')}{changes.length > 3 ? '…' : ''}</div>
      {#if alive}<div class="tiny muted">The server is running: restart it to apply.</div>{/if}</div>
    <button class="btn sm" disabled={saving} onclick={discard}>Discard</button>
    <button class="btn sm pri" disabled={saving} onclick={saveAll}><Save size={13} />Save {changes.length}</button>
  </div>
{/if}

<style>
  .layout { display: flex; gap: 18px; align-items: flex-start; padding-bottom: 60px; }
  .secs { width: 210px; flex: none; display: flex; flex-direction: column; gap: 2px; position: sticky; top: 0; }
  .find { padding: 5px 9px; margin-bottom: 8px; }
  .find .x { color: var(--muted); }
  .secs > button { display: flex; align-items: center; gap: 9px; padding: 7px 10px; border-radius: var(--radius); color: var(--subtle); text-align: left; }
  .secs > button.row-sel { color: var(--text); }
  .viewnote { margin-bottom: 6px; }
  .form { border: 0; margin: 0; padding: 0; flex: 1; min-width: 0; max-width: 860px; display: flex; flex-direction: column; }
  .form.wide-java { max-width: 1180px; }
  .form h2 { font-size: 17px; margin-bottom: 6px; }
  .form :global(h4) { font-size: 12px; text-transform: uppercase; letter-spacing: .06em; color: var(--muted); margin: 18px 0 2px; }
  .hint { margin-bottom: 6px; }
  .kept { display: flex; flex-direction: column; }
  .kept[hidden] { display: none; }
  .pagehit { display: flex; align-items: center; gap: 9px; padding: 8px 10px; border: 1px solid var(--line); border-radius: var(--radius-lg); margin-bottom: 6px; text-align: left; }
  .fl { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: 18px; align-items: center; padding: 10px 4px; border-bottom: 1px solid var(--line); }
  .fl.full { grid-template-columns: minmax(0, 1fr); gap: 8px; }
  .fl.dirty { background: var(--acc-dim); border-radius: var(--radius); }
  .lab > div:first-child { font-weight: 500; }
  .key { color: var(--muted); margin-left: 4px; }
  .ctl { display: flex; align-items: center; gap: 8px; justify-content: flex-end; min-width: 0; border: 0; margin: 0; padding: 0; }
  .ctl:disabled :is(input, select) { opacity: .55; cursor: default; }
  /* The plain link orange is too light on the light theme's small grey text (2.2:1); as AddPanel's fix link. */
  .relay-link { color: color-mix(in srgb, var(--acc) 60%, var(--text)); }
  .w { width: 100px; padding: 5px 8px; }
  .wide { width: 300px; padding: 5px 9px; }
  .sel { background: var(--base); border: 1px solid var(--line2); border-radius: var(--radius); padding: 5px 8px; color: var(--text); width: 12rem; font: inherit; }
  .grow { flex: 1; min-width: 0; }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-width: 380px; display: block; }
  .savebar .ell { max-width: none; }
  .savebar { position: fixed; bottom: 18px; left: 50%; transform: translateX(-50%); z-index: 30; gap: 10px; padding: 8px 12px; box-shadow: 0 12px 40px #000c; border-color: #f9731677; width: min(620px, calc(100vw - 32px)); }
  @media (max-width: 900px) { .layout { flex-direction: column; } .secs { width: 100%; position: static; } .fl { grid-template-columns: minmax(0, 1fr); } .ctl { justify-content: flex-start; } .wide { width: 100%; } }
  .port-warn { color: var(--t-gold); gap: 8px; align-items: center; flex-wrap: wrap; margin-top: 6px; }
</style>
