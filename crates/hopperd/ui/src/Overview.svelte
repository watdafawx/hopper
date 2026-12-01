<script>
  import { session, outside, roleLabel, lookOnly, LOOK } from './lib/me.svelte.js';
  import { panels } from './lib/panels.svelte.js';
  import { onOnly } from './lib/panelOff.js';
  import { KIND, kindTip, nodeLight, panelLight, serverCount } from './lib/machines.js';
  import Avatar from './Avatar.svelte';
  import { Play, Square, RotateCw, Terminal, Plus, Server, Compass } from '@lucide/svelte';
  import { live, history } from './lib/live.svelte.js';
  import { bytes, uptime, xmx, stateText, stateKey, stateTip, bootText, memTitle, loaderText } from './lib/format.js';
  import { power } from './lib/power.js';
  import { startBlocked } from './lib/moves.js';
  import { packUpdates } from './lib/packs.svelte.js';
  import Spark from './Spark.svelte';
  import Addr from './Addr.svelte';
  import ServerAlerts from './ServerAlerts.svelte';
  import Progress from './Progress.svelte';
  import NoticeList from './lib/NoticeList.svelte';
  import SyncChip from './lib/SyncChip.svelte';
  import { provideNotices, needsChip } from './lib/notices.svelte.js';

  let { onNew = () => {}, homeName = '' } = $props();

  // Alerts about the PC itself (drive nearly full, memory): the server
  // pages show them too, but this is where they belong.
  const PANEL = { id: '', state: '' };
  // Their notices, in the page's own slot (as a server page's).
  const notices = provideNotices();
  const needs = $derived(needsChip(notices, 'overview', needsList));

  const h = $derived(live.host);
  const players = $derived(live.servers.reduce((n, s) => n + s.players.length, 0));
  const serverMem = $derived(live.servers.reduce((n, s) => n + s.mem_bytes, 0));
  const alive = (s) => s.state === 'running' || s.state === 'starting' || s.state === 'stopping';
  // Running servers first, as in the server list.
  const sorted = (list) => [...list].sort((a, b) => Number(alive(b)) - Number(alive(a)));
  const servers = $derived(sorted(live.servers));
  const loading = $derived(!live.connected && !live.servers.length);
  // The servers by machine, as the server list groups them: this panel's,
  // each node's, then each signed-in panel's. A machine with nothing to show
  // is left out here; the server list and Other machines say why.
  const groups = $derived.by(() => {
    const out = [{ key: 'home', kind: 'home', name: homeName || 'This panel', light: live.connected ? 'running' : 'starting', tip: kindTip('home', { role: roleLabel(session.role) }), servers: servers.filter((s) => !s.node), panel: null }];
    for (const n of live.nodes || []) {
      out.push({ key: `node:${n.id}`, kind: 'node', name: n.name, light: nodeLight(n), tip: kindTip('node', { ceiling: n.ceiling }), servers: servers.filter((s) => s.node === n.id), panel: null, node: n });
    }
    for (const p of onOnly(panels.list)) {
      if (p.state === 'signin') continue;
      out.push({ key: p.id, kind: 'panel', name: p.name, light: panelLight(p), tip: kindTip('panel', { role: p.me ? roleLabel(p.role) : '' }), servers: sorted(p.servers), panel: p });
    }
    return out.filter((g) => g.kind === 'home' || g.servers.length);
  });
  const grouped = $derived(groups.length > 1);
  const anyServers = $derived(groups.some((g) => g.servers.length));
  // Two names, then "+N": the rest are in the tooltip.
  const names = (p) => (p.length > 2 ? `${p.slice(0, 2).join(', ')} +${p.length - 2}` : p.join(', '));
  const href = (s, p = null) => `#${p ? `/p/${encodeURIComponent(p.id)}` : ''}/server/${encodeURIComponent(s.id)}`;
  /** Whether the card may start, stop and restart server `s` of group `g`:
   * not as a viewer there, not on a node this panel may only look at, not
   * while its machine can't be reached. */
  const canAct = (s, g) => !s.stale && (g.panel ? g.panel.state === 'ok' && g.panel.role !== 'viewer' : g.node?.ceiling !== 'look' && !lookOnly());
</script>

{#snippet chips(s, up, p)}
  {#if up}<a class="chip acc" href={href(s)} title="Pack update: {up.from} → {up.to}">Pack update · {up.to}</a>{/if}
  {#if s.managed_by}<span class="chip" title="{s.managed_by} also has this folder">Also in {s.managed_by}</span>{/if}
  {#if !p && outside(s)}<span class="chip" title="It runs where it is, outside the panel folder ({session.home})">Outside the panel folder</span>{/if}
{/snippet}

{#snippet needsList()}<NoticeList {notices} />{/snippet}

<div class="pad">
  <div class="row hd"><h2>Overview</h2>{#if needs}<SyncChip chips={[needs]} />{/if}<span class="sp"></span>
    <a class="btn ghost icon" title="Browse modpacks to make a server from" href="#/browse"><Compass size={15} /></a>
    <button class="btn pri" disabled={lookOnly()} title={lookOnly() ? LOOK : undefined} onclick={onNew}><Plus size={14} />New server</button></div>
  <ServerAlerts server={PANEL} part="banner" />
  <div class="grid4">
    <div class="card stat">
      <div class="lbl">CPU{h?.cpu_name ? ` · ${h.cpu_name.replace(/\(R\)|\(TM\)|CPU|Processor|\d+-Core/g, '').trim()}` : ''}</div>
      <div class="v">{h ? Math.round(h.cpu) : '–'} <span class="u">%</span></div>
      <div class="s">{h?.threads ?? '–'} threads</div>
      <Spark values={history['host.cpu']} color="#f97316" />
    </div>
    <div class="card stat">
      <div class="lbl">Memory</div>
      <div class="v">{h ? bytes(h.mem_used) : '–'} <span class="u">/ {h ? bytes(h.mem_total) : '–'}</span></div>
      <div class="s">{bytes(serverMem)} to servers</div>
      <Spark values={history['host.mem']} color="#38bdf8" />
    </div>
    <div class="card stat">
      <div class="lbl">Disk{h?.disk_mount ? ` · ${h.disk_mount}` : ''}</div>
      <div class="v">{h?.disk_total ? bytes(h.disk_total - h.disk_free) : '–'} <span class="u">/ {h?.disk_total ? bytes(h.disk_total) : '–'}</span></div>
      <div class="s">{h?.disk_total ? `${bytes(h.disk_free)} free` : 'Panel folder not set'}</div>
      <div class="bar g dbar"><i style:width="{h?.disk_total ? ((h.disk_total - h.disk_free) / h.disk_total) * 100 : 0}%"></i></div>
    </div>
    <div class="card stat">
      <div class="lbl">Players online</div>
      <div class="v">{players}</div>
      <div class="s">{live.servers.filter(alive).length} of {live.servers.length} servers up · host up {uptime(h?.uptime_secs)}</div>
    </div>
  </div>

  {#if loading}
    <div class="servers">
      {#each [0, 1] as i (i)}<div class="scard"><div class="skel"><i></i></div><div class="skel"><i></i></div></div>{/each}
    </div>
  {/if}
  {#each groups as g (g.key)}
    {#if grouped}
      <div class="mh">
        <span class="dot {g.light}"></span>
        <b class="mnm" title={g.name}>{g.name}</b>
        <span class="chip" title={g.tip}>{KIND[g.kind]}</span>
        <span class="tiny muted">{serverCount(g.servers.length)}</span>
      </div>
    {/if}
    <div class="servers" class:dim={g.panel && g.panel.state !== 'ok'}>
    {#each g.servers as s (s.id)}
      {@const p = g.panel}
      {@const cap = xmx(s.max_memory)}
      {@const up = p ? null : packUpdates.byId[s.id]}
      {@const on = alive(s)}
      {@const mem = on ? s.mem_bytes : 0}
      <!-- The figure is the whole Java process and -Xmx only caps its heap, so the bar is out of this PC's memory, with a tick at the heap limit: never "10 GB of 8 GB". -->
      {@const span = Math.max(p ? 0 : h?.mem_total || 0, mem, cap)}
      {@const nchips = Number(!!up) + Number(!!s.managed_by) + Number(!p && outside(s))}
      <div class="scard">
        <div class="row">
          <a class="icl" href={href(s, p)}><Avatar server={s} cls="ic" panel={p} /></a>
          <a class="nmw" href={href(s, p)}>
            <div class="nm">{s.name}</div>
            <div class="tiny muted cap" title={[loaderText(s.loader), s.version].filter(Boolean).join(' · ')}>
              {loaderText(s.loader, true) || 'Minecraft'}{s.version ? ` ${s.version}` : ''} · {#if s.addresses?.length}<Addr address={s.addresses[0]} more={s.addresses.length - 1} />{:else}:{s.port}{/if}{on ? ` · up ${uptime(s.uptime_secs)}` : ''}
            </div>
          </a>
          {#if s.state === 'running'}
            {#if !p}<ServerAlerts server={s} part="chip" />{/if}
            <span class="pill running" title="Players online"><span class="glow"></span>{s.players.length} / {s.max_players}</span>
          {:else if s.state === 'stopped'}
            <span class="stopped"><span class="dot"></span>Stopped</span>
          {:else}
            <span class="pill {stateKey(s)}" title={bootText(s) || stateTip(s)}>{stateText(s)}{s.exit_code != null ? ` (${s.exit_code})` : ''}</span>
          {/if}
        </div>
        {#if s.progress}<Progress server={s} />{/if}
        <!-- Status chips get their own row, so they never crowd the buttons. -->
        {#if nchips}<div class="row chips">{@render chips(s, up, p)}</div>{/if}
        <!-- Players show once, in the header pill; the two meters get half the card each. -->
        <div class="meters">
          <div>
            <div class="t">CPU<b>{on ? `${Math.round(s.cpu)} %` : '—'}</b></div>
            <div class="bar"><i style:width="{on ? Math.min(100, s.cpu) : 0}%"></i></div>
          </div>
          <div title={on ? `${memTitle(mem, cap)} The bar is out of this PC's memory${cap ? '; the mark is the heap limit' : ''}.` : undefined}>
            <div class="t">RAM<b>{on ? bytes(mem) : '—'}{#if cap}<span class="u">{` · heap limit ${bytes(cap)}`}</span>{/if}</b></div>
            <div class="bar b mem">
              {#if span}<i style:width="{(mem / span) * 100}%"></i>{/if}
              {#if cap && span}<u style:left="{(cap / span) * 100}%"></u>{/if}
            </div>
          </div>
        </div>
        <div class="row foot">
          <span class="left">
            <span class="small subtle ell" title={s.players.join(', ')}>{names(s.players) || (on ? 'Nobody online' : '')}</span>
          </span>
          {#if !canAct(s, g)}
            <!-- Nothing to press: a viewer, a look-only node or a machine out of reach. -->
          {:else if !on}
            {@const why = g.node?.maintenance ? `${g.node.name} is under maintenance` : startBlocked(s)}
            <button class="btn sm go" disabled={!!why} title={why} onclick={() => power(s, 'start', p)}><Play size={13} />Start</button>
          {:else}
            <button class="btn sm icon ghost" title="Restart" onclick={() => power(s, 'restart', p)}><RotateCw size={14} /></button>
            <button class="btn sm icon ghost bad" title="Stop" onclick={() => power(s, 'stop', p)}><Square size={14} /></button>
          {/if}
          <a class="btn sm" href={href(s, p)}><Terminal size={13} />Console</a>
        </div>
      </div>
    {:else}
      {#if !loading && !anyServers && g.kind === 'home'}
        <div class="card empty">
          <div class="empty-state">
            <span class="es-ic"><Server size={18} /></span>
            <b>No servers yet</b>
            <p>Make one with New server, from a modpack or a server pack zip. Every folder with a <span class="mono">server.properties</span> in the panel's servers folder shows here too.</p>
            <button class="btn sm pri" disabled={lookOnly()} title={lookOnly() ? LOOK : undefined} onclick={onNew}><Plus size={13} />New server</button>
            <a class="btn sm" href="#/browse"><Compass size={13} />Browse modpacks</a>
          </div>
        </div>
      {:else if !loading && g.kind === 'home'}
        <div class="small muted none">No servers on this panel itself.</div>
      {/if}
    {/each}
    </div>
  {/each}
</div>

<style>
  .icl { display: flex; flex: none; }
  .pad { padding: 18px; }
  h2 { font-size: 17px; font-weight: 600; }
  .hd { margin-bottom: 14px; }
  .grid4 { display: grid; grid-template-columns: repeat(auto-fit, minmax(210px, 1fr)); gap: 12px; }
  .stat .v { font-size: 22px; font-weight: 700; margin-top: 4px; white-space: nowrap; }
  .stat .u { font-size: 12px; color: var(--muted); font-weight: 400; }
  .stat .s { font-size: 12px; color: var(--muted); }
  .dbar { margin-top: 16px; }
  .servers { display: grid; grid-template-columns: repeat(auto-fill, minmax(360px, 1fr)); gap: 12px; margin-top: 12px; }
  .servers.dim { opacity: .55; }
  /* A machine's servers: its light, name, how it's connected and its count, like its group in the server list. */
  .mh { display: flex; align-items: center; gap: 8px; min-width: 0; margin: 22px 2px 0; }
  .mnm { font-weight: 600; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .mh .tiny { flex: none; }
  .none { grid-column: 1 / -1; }
  .scard { background: var(--surface); border: 1px solid var(--line); border-radius: var(--radius-lg); padding: 14px; display: flex; flex-direction: column; gap: 12px; }
  .scard:hover { border-color: var(--line2); }
  .nmw { flex: 1; min-width: 0; color: inherit; }
  .nmw:hover .nm { color: var(--text); text-decoration: underline; text-decoration-color: var(--line2); }
  .nm { font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--text); }
  .cap { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .chips { flex-wrap: wrap; gap: 6px; margin-top: -4px; }
  .chips :global(.chip) { max-width: 100%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .stopped { display: inline-flex; align-items: center; gap: 6px; font-size: 11px; color: var(--muted); flex: none; }
  .meters { display: grid; grid-template-columns: 1fr 1fr; gap: 16px; }
  .t { display: flex; align-items: baseline; gap: 8px; font-size: 11.5px; color: var(--muted); margin-bottom: 5px; white-space: nowrap; }
  .t b { margin-left: auto; color: var(--text); font-weight: 500; min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .t .u { color: var(--muted); font-weight: 400; }
  /* Memory past the setting: a tick at the setting and a hatched tail. */
  .mem { position: relative; overflow: visible; }
  .mem u { position: absolute; }
  .mem u { top: -3px; bottom: -3px; width: 2px; margin-left: -1px; border-radius: 1px; background: var(--text); opacity: .7; }
  .foot { gap: 4px; }
  .foot { flex-wrap: nowrap; }
  .foot .left { flex: 1; min-width: 0; display: flex; align-items: center; }
  .foot .left .ell { flex: 1 1 0; min-width: 0; }
  .foot .btn { flex: none; }
  .foot .btn { height: 26px; }
  .foot .btn.icon { width: 26px; justify-content: center; padding: 0; }
  .foot .btn + .btn { margin-left: 2px; }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .empty { grid-column: 1 / -1; padding: 0; }
  @media (max-width: 760px) { .pad { padding: 16px; } .servers { grid-template-columns: minmax(0, 1fr); } }
</style>
