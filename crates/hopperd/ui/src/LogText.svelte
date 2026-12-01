<script>
  // One log file (latest.log, debug.log) in Logs & crashes: its last part,
  // then what the server writes to it, read every 2 s while it runs and
  // the page is in view. Search, which lines show (All, Warnings, Errors),
  // "Jump to the first error", following or paused, line wrap and copy, as
  // desktop's log bar; lines coloured by level (hopper::logs::level). With
  // `report` it shows a crash report under its card: read once, from the
  // top, with only "Jump to the error" and "Copy". Only the lines in view are
  // drawn, so a long log stays quick. Long lines wrap inside the view: a
  // line takes as many rows as its characters need (the font is monospace,
  // so that is a sum, no measuring per line), the number stays on its first
  // row and the rest are indented to the text.
  import { tick, onDestroy } from 'svelte';
  import { Search, X, Share2, FileText, ArrowDown, ScrollText, Ellipsis, Copy, Pause, Play, CornerDownLeft, Check } from '@lucide/svelte';
  import { say } from './lib/toast.svelte.js';
  import { api } from './lib/api.js';
  import { rightClear } from './lib/rightclear.js';

  import { canShareLog } from './lib/nodes.js';
  let { server, path, onShare, openFile, report = false } = $props();

  const KEEP = 200000;
  const TAIL = 400 << 10;
  const ROW = 20;
  const name = $derived(path.split('/').pop());
  const base = $derived(`/servers/${encodeURIComponent(server.id)}`);
  const alive = $derived(!report && ['running', 'starting', 'stopping'].includes(server.state));

  let lines = $state.raw([]);
  let to = 0;
  let loading = $state(true);
  let missing = $state(false);
  let err = $state('');
  let cut = $state(false);
  let query = $state('');
  // Which lines show: 'all', 'warn' (errors and warnings) or 'err'.
  let show = $state('all');
  // Following paused: new lines don't move the view.
  let paused = $state(false);
  let wrap = $state(true);
  // The longest line, in characters (the row width with wrap off).
  let widest = $state(0);
  // The toolbar's ⋯ menu (only shown when the bar is narrow).
  let toolMore = $state(false);
  let visible = $state(document.visibilityState === 'visible');
  // Only the rows in view (and a few around) are drawn.
  let box = $state();
  let top = $state(0);
  let height = $state(600);
  let width = $state(800);
  let probe = $state();
  let cw = $state(7.2);
  let stuck = $state(true);
  // Bumped when the file changes: a read still out is dropped.
  let gen = 0;
  let reading = false;

  // Error 'e', warning 'w', or '' (a stack trace line takes its error's level).
  const levelOf = (l) => (/ERROR|FATAL/.test(l) ? 'e' : /WARN/.test(l) ? 'w' : '');
  const trace = (l) => /^\s+at |^\s*Caused by:|^\s*\.\.\. \d+ more/.test(l);
  let levels = $state.raw([]);
  function levelsFor(add, prev) {
    const out = new Array(add.length);
    for (let i = 0; i < add.length; i++) {
      const l = levelOf(add[i]);
      out[i] = l || (trace(add[i]) ? (i ? out[i - 1] : prev) : '');
    }
    return out;
  }

  async function read() {
    if (reading) return;
    reading = true;
    const g = gen;
    try {
      const r = await api(`${base}/logs/text?path=${encodeURIComponent(path)}&from=${to}`);
      if (g !== gen) return;
      err = '';
      missing = false;
      const add = r.text ? r.text.replace(/\r?\n$/, '').split(/\r?\n/) : [];
      let w = r.reset ? 0 : widest;
      for (const l of add) if (l.length > w) w = l.length;
      widest = w;
      if (r.reset) {
        lines = add;
        levels = levelsFor(add, '');
        // A first read is the file's last 400 KB.
        cut = r.size > TAIL;
      } else if (add.length) {
        levels = levels.concat(levelsFor(add, levels[levels.length - 1] || ''));
        lines = lines.concat(add);
      }
      if (lines.length > KEEP) {
        const drop = lines.length - KEEP;
        lines = lines.slice(drop);
        levels = levels.slice(drop);
        cut = true;
      }
      to = r.to;
    } catch (e) {
      if (g !== gen) return;
      // The panel lists only files that exist: not there yet.
      if (/isn't one of this server's logs/.test(e.message)) missing = true;
      else err = e.message;
    } finally {
      if (g === gen) {
        reading = false;
        loading = false;
      }
    }
  }

  // A new file (or server): start over.
  $effect(() => {
    path;
    base;
    gen++;
    reading = false;
    to = 0;
    lines = [];
    levels = [];
    cut = false;
    widest = 0;
    loading = true;
    stuck = !report;
    if (box) box.scrollTop = 0;
    read();
  });

  // Follow it while the server runs and the page is in view.
  $effect(() => {
    if (!alive || !visible || path.endsWith('.gz')) return;
    read();
    const t = setInterval(() => document.hidden || read(), 2000);
    return () => clearInterval(t);
  });

  const shown = $derived.by(() => {
    const q = query.trim().toLowerCase();
    const lv = report ? 'all' : show;
    if (!q && lv === 'all') return null;
    const out = [];
    for (let i = 0; i < lines.length; i++) {
      if (lv === 'warn' && !levels[i]) continue;
      if (lv === 'err' && levels[i] !== 'e') continue;
      if (q && !lines[i].toLowerCase().includes(q)) continue;
      out.push(i);
    }
    return out;
  });
  const count = $derived(shown ? shown.length : lines.length);

  // Width of one character, read from a hidden run of 100.
  $effect(() => {
    width;
    if (probe) cw = probe.getBoundingClientRect().width / 100 || 7.2;
  });
  const gwCh = $derived(Math.max(4, String(lines.length).length) + 2);
  // Characters per row. The row is given exactly this width (plus a pixel)
  // so the browser wraps where the sum says it does.
  // With wrap off every line is one row and the view scrolls sideways.
  // The widest line shown (all lines: `widest`, kept as lines arrive).
  const widestShown = $derived.by(() => {
    if (wrap || !shown) return widest;
    let w = 0;
    for (const i of shown) if (lines[i].length > w) w = lines[i].length;
    return w;
  });
  const cols = $derived(wrap ? Math.max(8, Math.floor((width - 24) / cw) - gwCh) : Math.max(8, widestShown));
  const nrows = (i) => Math.max(1, Math.ceil(lines[i].length / cols));
  // offs[k] = top of line k; offs[count] = total height.
  const offs = $derived.by(() => {
    cols;
    const o = new Float64Array(count + 1);
    for (let k = 0; k < count; k++) o[k + 1] = o[k] + nrows(shown ? shown[k] : k) * ROW;
    return o;
  });
  // The last line starting at or above y.
  function at(y) {
    let lo = 0, hi = count - 1;
    while (lo < hi) {
      const m = (lo + hi + 1) >> 1;
      if (offs[m] <= y) lo = m; else hi = m - 1;
    }
    return lo;
  }
  const first = $derived(Math.max(0, at(top) - 30));
  const last = $derived(Math.min(count, at(top + height) + 31));
  const rows = $derived.by(() => {
    const out = [];
    for (let k = first; k < last; k++) {
      const i = shown ? shown[k] : k;
      out.push({ i, k, text: lines[i].replace(/	/g, '    '), l: levels[i] });
    }
    return out;
  });

  function onScroll() {
    top = box.scrollTop;
    stuck = box.scrollHeight - box.scrollTop - box.clientHeight < 40;
  }
  function toBottom() {
    stuck = true;
    if (box) box.scrollTop = box.scrollHeight;
  }
  $effect(() => {
    count;
    lines;
    if (stuck && !paused) tick().then(() => box && (box.scrollTop = box.scrollHeight));
  });

  // The first error shown (its own line, not a stack frame under it).
  const firstErr = $derived.by(() => {
    for (let k = 0; k < count; k++) {
      const i = shown ? shown[k] : k;
      if (levelOf(lines[i]) === 'e' || /Exception|Error:/.test(lines[i])) return k;
    }
    return -1;
  });
  function jumpErr() {
    if (firstErr < 0 || !box) return;
    paused = true;
    stuck = false;
    box.scrollTop = Math.max(0, offs[firstErr] - 2 * ROW);
  }
  function setFollow(on) {
    paused = !on;
    if (on) toBottom();
  }
  async function copyShown() {
    const s = window.getSelection();
    const pick = s && box?.contains(s.anchorNode) ? s.toString() : '';
    const text = pick || (shown ? shown.map((i) => lines[i]) : lines).join('\n');
    try {
      await navigator.clipboard.writeText(text);
      say(pick ? 'Copied what you picked' : `Copied ${count} lines`);
    } catch (e) {
      say("Couldn't copy: " + e.message, true);
    }
  }

  onDestroy(() => gen++);
</script>

<svelte:document onvisibilitychange={() => (visible = document.visibilityState === 'visible')} />
<svelte:window onclick={() => (toolMore = false)} />

<section class="term">
  <!-- One line at any width, as desktop's log bar: the labels shorten,
       then the buttons go icon only, then they fold into ⋯. -->
  {#if report}
  <div class="tb rh">
    <FileText size={14} /><b class="small">The report</b>
    <span class="sp"></span>
    <button class="btn sm ghost" disabled={firstErr < 0} onclick={jumpErr}><ArrowDown size={13} />Jump to the error</button>
    <button class="btn sm ghost" onclick={copyShown}><Copy size={13} />Copy</button>
  </div>
  {:else}
  <div class="tb">
    <div class="input find"><Search size={13} /><input use:rightClear placeholder="Search {name}" bind:value={query} spellcheck="false" />{#if query}<button class="x" title="Clear" onclick={() => (query = '')}><X size={12} /></button>{/if}</div>
    <div class="seg lv" role="group" aria-label="Which lines show">
      <button class:on={show === 'all'} aria-pressed={show === 'all'} onclick={() => (show = 'all')}>All</button>
      <button class:on={show === 'warn'} aria-pressed={show === 'warn'} title="Errors and warnings" onclick={() => (show = 'warn')}>Warnings</button>
      <button class:on={show === 'err'} aria-pressed={show === 'err'} onclick={() => (show = 'err')}>Errors</button>
    </div>
    <button class="btn sm jumpe" title="Jump to the first error" disabled={firstErr < 0} onclick={jumpErr}><ArrowDown size={13} /><span class="lb">Jump to the first error</span></button>
    {#if shown}<span class="tiny muted count">{shown.length} of {lines.length} lines</span>{/if}
    <span class="sp"></span>
    {#if alive && !path.endsWith('.gz')}
      <button class="tpill" aria-pressed={!paused} title={paused ? "Paused: new lines don't move the view. Click to follow them." : 'New lines keep the view at the end. Click to pause.'} onclick={() => setFollow(paused)}>{#if paused}<Pause size={12} />{:else}<Play size={12} />{/if}<span class="lb">{paused ? 'Paused' : 'Following'}</span></button>
    {/if}
    <button class="tpill" aria-pressed={wrap} title="Wrap long lines" onclick={() => (wrap = !wrap)}>{#if wrap}<Check size={12} />{:else}<CornerDownLeft size={12} />{/if}<span class="lb">Wrap</span></button>
    <button class="btn sm ghost icon" title="Copy the lines shown" onclick={copyShown}><Copy size={13} /></button>
    <div class="wide">
      <button class="btn sm ghost" title="Opens the file in the editor" onclick={() => openFile(path)}><FileText size={13} /><span class="lb">Open file</span></button>
      {#if canShareLog(server)}<button class="btn sm" title="Upload it and get a link for Discord or a bug report. The log becomes public." onclick={() => onShare(path)}><Share2 size={13} /><span class="lb">Share on mclo.gs</span></button>{/if}
    </div>
    <div class="more">
      <button class="btn sm icon" title="More" aria-haspopup="menu" aria-expanded={toolMore} onclick={(e) => { e.stopPropagation(); toolMore = !toolMore; }}><Ellipsis size={14} /></button>
      {#if toolMore}
        <div class="popover menu tmenu" role="menu" tabindex="-1" onclick={() => (toolMore = false)} onkeydown={() => {}}>
          <button class="menu-item" role="menuitem" onclick={() => openFile(path)}><FileText size={13} />Open file</button>
          {#if canShareLog(server)}<button class="menu-item" role="menuitem" onclick={() => onShare(path)}><Share2 size={13} />Share on mclo.gs</button>{/if}
        </div>
      {/if}
    </div>
  </div>
  {/if}
  <span class="probe" bind:this={probe} aria-hidden="true">{'0'.repeat(100)}</span>
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  <div class="lines" class:nowrap={!wrap} bind:this={box} bind:clientHeight={height} bind:clientWidth={width} onscroll={onScroll} tabindex="0" role="log" aria-label={name}>
    {#if err}<div class="err note">Couldn't read {name}: {err}</div>{/if}
    {#if loading}
      <div class="muted note row"><span class="spinner"></span>Reading {name}…</div>
    {:else if missing || !lines.length}
      <div class="empty-state"><div class="es-ic"><ScrollText size={18} /></div>
        <b>{missing ? `No ${name} yet` : `${name} is empty`}</b>
        <p>{missing ? (name === 'debug.log' ? 'It shows once the server has run. Not every server writes one.' : 'It shows once the server has run.') : 'Lines show here as the server writes them.'}</p></div>
    {:else if !count}
      <div class="muted note">Nothing matches.</div>
    {:else}
      {#if cut}<div class="muted note tiny">The start of the file isn't shown here (it's too long). Open the file or share it for all of it.</div>{/if}
      <div class="inner" style="height: {offs[count]}px; --gw: {gwCh}ch">
        {#each rows as r (r.i)}
          <div class="ln {r.l}" class:tr={r.l && !levelOf(lines[r.i])} style="top: {offs[r.k]}px; width: {(gwCh + cols) * cw + 1}px" data-n={r.i + 1}>{r.text}</div>
        {/each}
      </div>
    {/if}
  </div>
  {#if !report && !stuck && count}<button class="btn sm jump" onclick={() => setFollow(true)}><ArrowDown size={13} />Latest</button>{/if}
</section>

<style>
  .term { flex: 1; min-width: 0; min-height: 240px; background: var(--term); border: 1px solid var(--line); border-radius: var(--radius-lg); display: flex; flex-direction: column; overflow: hidden; position: relative; }
  .tb { display: flex; align-items: center; gap: 8px; padding: 7px 10px; border-bottom: 1px solid var(--line); background: var(--base); flex-wrap: nowrap; min-width: 0; container: logtb / inline-size; }
  .tb > :global(*) { flex: none; }
  .tb > .sp { flex: 1 1 0; min-width: 0; }
  .tb > .find { flex: 0 1 220px; min-width: 110px; width: auto; }
  .tb .count { white-space: nowrap; }
  /* Which lines show: a segmented control, the picked one in the selected tint (desktop's widgets::Segmented). */
  .lv { display: inline-flex; flex: none; gap: 2px; padding: 2px; border-radius: var(--radius); background: var(--hover); }
  .lv button { height: 24px; padding: 0 10px; border-radius: var(--radius-sm); color: var(--muted); font-size: 12.5px; }
  .lv button:hover { color: var(--text); }
  .lv button.on { background: var(--sel); color: var(--text); font-weight: 600; }
  .lv button:focus-visible { outline: 2px solid var(--acc); outline-offset: -2px; }
  .rh { gap: 6px; color: var(--text); }
  .wide { display: contents; }
  .wide > :global(*) { flex: none; }
  .more { display: none; position: relative; }
  .tmenu { position: absolute; right: 0; top: calc(100% + 4px); z-index: 40; }
  @container logtb (max-width: 900px) {
    .tb .jumpe .lb { display: none; }
    .tb .jumpe { padding-left: 7px; padding-right: 7px; }
  }
  @container logtb (max-width: 760px) {
    .tb .lb { display: none; }
    .tb .wide .btn, .tb .tpill { padding-left: 7px; padding-right: 7px; }
  }
  @container logtb (max-width: 480px) {
    .tb .count { display: none; }
    .wide { display: none; }
    .more { display: block; }
  }
  .find { padding: 3px 8px; width: 220px; }
  .find .x { color: var(--muted); display: grid; place-items: center; }
  .lines { flex: 1; overflow-y: auto; overflow-x: hidden; padding: 10px 12px; font: 13px/20px var(--mono); color: var(--text); outline: none; }
  .lines.nowrap { overflow-x: auto; }
  .lines.nowrap .ln { white-space: pre; }
  .lines:focus-visible { box-shadow: inset 0 0 0 1px var(--acc); }
  .lines .empty-state { height: 100%; }
  .note { padding-left: 2px; margin-bottom: 6px; }
  .inner { position: relative; }
  .ln { position: absolute; left: 0; box-sizing: border-box; padding-left: var(--gw); white-space: break-spaces; word-break: break-all; }
  .probe { position: absolute; visibility: hidden; pointer-events: none; font: 13px/20px var(--mono); white-space: pre; }
  /* The number is drawn, not text: picking and copying leave it out. */
  .ln::before { content: attr(data-n); position: absolute; left: 0; width: calc(var(--gw) - 2ch); text-align: right; color: var(--muted); user-select: none; }
  .ln::selection { background: #f9731659; }
  .ln.e { color: var(--red-text); } .ln.w { color: var(--t-gold); }
  .ln.tr { opacity: .75; }
  .jump { position: absolute; right: 16px; bottom: 14px; box-shadow: 0 6px 20px #0008; }
</style>
