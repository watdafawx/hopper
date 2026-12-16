<script>
  // Settings › Memory & Java: memory (two thumbs, -Xms and -Xmx), the Java,
  // desktop's flag generator, the Java arguments box and the files that
  // start the server, on one page. The generator runs in the panel (the
  // same code as Hopper desktop's), so a pick here writes the same flags.
  // Nothing saves from here: changes wait in Settings' save bar.
  import { FileCode, ChevronDown, ChevronRight, Info } from '@lucide/svelte';
  import MemoryRange from './MemoryRange.svelte';
  import JvmArgsEditor from './JvmArgsEditor.svelte';
  import { api, here } from './lib/api.js';
  import { say } from './lib/toast.svelte.js';
  import { flagsToText } from './lib/jvm.js';

  let { server, jvm, xms = $bindable(0), xmx = $bindable(4096), flagsText = $bindable(''), dirty = {} } = $props();

  /** The generator's rows, warnings and command line for what's on the page. */
  let view = $state(null);
  let showFlags = $state(false);
  let explained = $state(null);
  /** The text the last preview's editor marks (`view.spans`) are for. */
  let spansText = $state('');

  const base = $derived(`/servers/${encodeURIComponent(server.id)}`);
  const host = $derived(jvm?.host_memory_mb || 65536);
  // The same range as desktop's server settings (the panel works it out):
  // 1 GB up to the PC's memory less 1 GB, at most 64 GB, in half gigabytes.
  const maxMb = $derived(Math.max(jvm?.memory_max_mb || Math.floor(Math.max(2048, Math.min(host - 1024, 65536)) / 512) * 512, xmx));
  const gb = (mb) => (mb >= 1024 ? `${(mb / 1024).toFixed(mb % 1024 ? 1 : 0)} GB` : `${mb} MB`);
  const memNote = $derived(xms > 0 ? `${gb(xms)} to ${gb(xmx)}` : gb(xmx));
  const lines = $derived(flagsText.split('\n').map((l) => l.trim()).filter((l) => l && !l.startsWith('#')));
  const hasArgsFile = $derived((jvm?.files || []).includes('user_jvm_args.txt'));
  const extra = $derived(view?.extra || []);
  const rows = $derived(view?.rows || jvm?.rows || []);
  const tokens = $derived(view?.flags || []);
  const advice = $derived(view?.advice || []);
  const sections = $derived(
    [{ title: 'Can slow the game', slows: true }, { title: 'Does nothing', slows: false }]
      .map((s) => ({ ...s, rows: advice.filter((a) => a.slows === s.slows) }))
      .filter((s) => s.rows.length),
  );

  let seq = 0;
  async function preview(pick, fix) {
    const n = ++seq;
    const sent = flagsText;
    try {
      const v = await api(`${base}/jvm/preview`, { method: 'POST', body: { xms_mb: xms, xmx_mb: xmx, flags_text: flagsText, ...(pick ? { pick } : {}), ...(fix ? { fix } : {}) } });
      if (n !== seq) return;
      view = v;
      spansText = sent;
      if (pick) flagsText = flagsToText(v.flags);
      // Typed on since the button: keep what was typed.
      if (fix && flagsText === sent) flagsText = v.text;
    } catch (e) {
      if (pick || fix) say(e.message, true);
    }
  }

  // Typing and dragging update the preview after a short pause.
  let timer;
  // loop-safe: flagsText is only set by a pick or a fix, and the preview that follows has neither, so it ends there
  $effect(() => {
    xms; xmx; flagsText;
    clearTimeout(timer);
    timer = setTimeout(() => preview(), 250);
    return () => clearTimeout(timer);
  });

  // How the server starts: the script's line with @user_jvm_args.txt as a
  // link to the args file, which is shown apart (the flags live only there).
  const start = $derived(view?.start || jvm?.start || null);
  const files = $derived(jvm?.files || []);
  const editHref = (f) => `#${here()}/server/${encodeURIComponent(server.id)}/edit/${encodeURIComponent(f)}`;
  const lineParts = $derived(
    (start?.line || '').split(/(@user_jvm_args\.txt|!ARGS!|%ARGS%)/i).filter(Boolean)
      .map((text) => ({ text, file: start?.reads_args_file && /^(@user_jvm_args\.txt|!ARGS!|%ARGS%)$/i.test(text) })),
  );
  const startNote = $derived(
    !start ? '' :
    !start.script ? 'No start script: Hopper starts the server jar and reads the flags from user_jvm_args.txt.' :
    start.reads_args_file ? `${start.script} starts Java and reads the flags from user_jvm_args.txt.` :
    `${start.script} has its flags in it and doesn't read user_jvm_args.txt. Saving changes only its -Xmx; edit ${start.script} for other flags.`,
  );
  const shown = $derived(new Set([start?.script, start?.reads_args_file ? 'user_jvm_args.txt' : null]));
  const otherFiles = $derived(files.filter((f) => !shown.has(f)));
  let argsHead = $state(null);
  let flash = $state(false);
  function showArgsFile() {
    argsHead?.scrollIntoView({ behavior: 'smooth', block: 'center' });
    flash = true;
    setTimeout(() => (flash = false), 1200);
  }

  // Wide: the editor (tools, problems and suggestions under it) beside the
  // generator, a full-height column. Narrow (a small window or a side panel):
  // Editor | Generator tabs switch which one shows, the lists stay under it.
  const WIDE_AT = 760;
  let boxW = $state(0);
  const wide = $derived(boxW >= WIDE_AT);
  let pane = $state('editor');
  const showEditor = $derived(wide || pane === 'editor');
  const major = $derived(view?.target?.major ?? jvm?.java_major);
  const problems = $derived(view?.problems || []);
  const errors = $derived(problems.filter((p) => p.level === 'error').length);
  let probsAll = $state(false);
  const SHOWN = 3;
  const shownProblems = $derived(probsAll ? problems : problems.slice(0, SHOWN));
  const lineChip = (lines) => lines.slice(0, 3).map((l) => `L${l}`).join(' ') + (lines.length > 3 ? ` +${lines.length - 3}` : '');
  // Problems first when there are any; the player's pick holds while both lists have rows.
  let listPick = $state(null);
  const listTab = $derived(listPick && problems.length && advice.length ? listPick : problems.length ? 'problems' : 'advice');

  // The box's height, from the page's real layout: never taller than the
  // room that keeps Problems in view under it (with the page at its top when
  // the box fits there, else as scrolled to the "Java arguments" title), and
  // wide, no taller than ends the column with the Generator. Never shorter
  // than a few rows. A height dragged on its bottom edge wins over this.
  const LINE = 11.5 * 1.5, PAD = 20;
  const LEAST = PAD + 8 * LINE;
  // Room kept under the lists for the save bar that floats at the bottom.
  const BOTTOM = 80;
  const natural = $derived(PAD + LINE * Math.min(24, Math.max(6, lines.length + 1)));
  const edRows = $derived(Math.min(24, Math.max(6, lines.length + 1)));
  let titleEl = $state(null), slotEl = $state(null), underEl = $state(null), genEl = $state(null);
  let fitH = $state(0);
  // Wide: the editor's column, when shorter than the Generator, stays where
  // it is in the view as the page scrolls (its end held at the view's end)
  // until it ends with the Generator.
  let stickTop = $state(0);
  function scroller(el) {
    for (let p = el?.parentElement; p; p = p.parentElement) {
      const o = getComputedStyle(p).overflowY;
      if (o === 'auto' || o === 'scroll') return p;
    }
    return document.scrollingElement;
  }
  function measure() {
    if (!slotEl || !underEl || !titleEl) return;
    const sc = scroller(slotEl);
    const page = sc === document.scrollingElement;
    const viewTop = page ? 0 : sc.getBoundingClientRect().top;
    const viewH = page ? innerHeight : sc.clientHeight;
    const left = slotEl.parentElement;
    // Wide, the column sits pushed down by its sticky top: measure from where
    // it would be unpushed (the Generator column's top), else the push feeds back.
    const push = wide && genEl ? Math.max(0, left.getBoundingClientRect().top - genEl.parentElement.getBoundingClientRect().top) : 0;
    const box = slotEl.getBoundingClientRect();
    const slot = { top: box.top - push, bottom: box.bottom - push, height: box.height };
    const ta = slotEl.querySelector('textarea');
    // The box's border and padding around the text area.
    const chrome = slot.height - (ta?.offsetHeight || 0);
    const tail = Math.max(0, underEl.getBoundingClientRect().bottom - box.bottom);
    const fromTop = viewH - (slot.top - viewTop + sc.scrollTop) - tail - BOTTOM;
    const fromTitle = viewH - (slot.top - titleEl.getBoundingClientRect().top) - tail - BOTTOM;
    const room = fromTop >= LEAST ? fromTop : fromTitle;
    const col = wide && genEl ? genEl.getBoundingClientRect().bottom - slot.top - tail : Infinity;
    const want = wide ? Math.max(LEAST, Math.min(room, col)) : Math.max(Math.min(LEAST, natural), Math.min(room, natural));
    fitH = Math.max(0, Math.round(want - chrome));
    stickTop = Math.max(0, Math.round(viewH - BOTTOM - (left.offsetHeight - slot.height + want)));
  }
  let frame = 0;
  const remeasure = () => { cancelAnimationFrame(frame); frame = requestAnimationFrame(measure); };
  // loop-safe: measure() sets only the box's height; what it reads (the Generator, the lists, the box's top) doesn't move with it
  $effect(() => {
    wide; natural; showEditor; slotEl; underEl; genEl;
    remeasure();
    const ro = new ResizeObserver(remeasure);
    for (const el of [slotEl?.parentElement, underEl, genEl]) if (el) ro.observe(el);
    addEventListener('resize', remeasure);
    return () => { ro.disconnect(); removeEventListener('resize', remeasure); cancelAnimationFrame(frame); };
  });

  const pickRow = (row, value) => preview(row.kind === 'switch' ? { row: row.id, on: value } : { row: row.id, index: value });
</script>

<h4>Memory</h4>
<div class="memwrap"><div class="fl mem" class:dirty={dirty.memory}>
  <div class="lab"><div>Memory</div><div class="tiny muted">The left end sets -Xms (memory claimed at start; at the very start Java picks), the right end -Xmx (the most it may use). Modded servers want 6 to 10 GB.{jvm.host_memory_mb ? ` This PC has ${gb(jvm.host_memory_mb)}.` : ''}</div></div>
  <div class="ctl"><MemoryRange bind:xms bind:xmx min={1024} max={maxMb} step={512} /><b class="memv">{memNote}</b></div>
</div></div>

<h4>Java</h4>
<div class="fl"><div class="lab"><div>Java</div><div class="tiny muted">{jvm.java_major ? `Java ${jvm.java_major}${view?.target?.graalvm ? ' (GraalVM)' : ''}` : 'Version unknown'}: the one the server starts with</div></div>
  <div class="ctl"><span class="mono small ell" title={jvm.java || ''}>{jvm.java || 'java on PATH'}</span></div></div>

<h4 bind:this={titleEl}>Java arguments ({lines.length}){#if extra.length}<span class="chip warn">Custom: {extra.length} flag{extra.length === 1 ? '' : 's'} the generator doesn't cover</span>{/if}</h4>
<div class="tiny muted hint">One per line, saved to user_jvm_args.txt. Edit them by hand or with the Generator; type -XX:, -X or -D for suggestions and hover a flag to see what it does.{hasArgsFile ? '' : ' This server has no user_jvm_args.txt yet; its start script may not read one.'}</div>
{#snippet generator()}
  <div class="gen" role="region" aria-label="Generator" bind:this={genEl}>
    <div class="phead"><b>Generator</b><span class="tiny muted">{major ? `Java ${major}${view?.target?.graalvm ? ' · GraalVM' : ''}` : 'Java version unknown'}</span></div>
    {#each rows as row, i (row.id)}
      {#if row.section && row.section !== rows[i - 1]?.section}<div class="sect">{row.section}</div>{/if}
      <div class="fl">
        <div class="lab"><div>{row.label}</div><div class="tiny muted">{row.note}</div></div>
        <div class="ctl">
          {#if row.kind === 'switch'}
            <label class="switch" title={row.on ? 'On' : 'Off'}><input type="checkbox" checked={row.on} aria-label={row.label} onchange={(e) => pickRow(row, e.currentTarget.checked)} /><span></span></label>
          {:else}
            <div class="seg" role="radiogroup" aria-label={row.label}>
              {#each row.labels as l, ix (ix)}<button role="radio" aria-checked={row.selected === ix} class:on={row.selected === ix} onclick={() => pickRow(row, ix)}>{l}</button>{/each}
            </div>
          {/if}
        </div>
      </div>
    {/each}
  </div>
{/snippet}
<div class="argsbox" bind:clientWidth={boxW}>
{#if !wide}
  <div class="utabs panes" role="tablist">
    <button role="tab" aria-selected={pane === 'editor'} class:tab-sel={pane === 'editor'} onclick={() => (pane = 'editor')}>Editor</button>
    <button role="tab" aria-selected={pane === 'generator'} class:tab-sel={pane === 'generator'} onclick={() => (pane = 'generator')}>Generator</button>
  </div>
{/if}
<div class="argsgrid">
  <div class="left" style:top={wide ? `${stickTop}px` : null}>
    {#if showEditor}
      <div class="ed-slot" bind:this={slotEl}>
        <JvmArgsEditor bind:value={flagsText} spans={view?.spans || []} {spansText} catalog={jvm?.catalog || []} dirty={dirty.flags} rows={edRows} fit={fitH} />
      </div>
    {:else}
      {@render generator()}
    {/if}
    <div class="under" bind:this={underEl}>
      {#if showEditor}
        <div class="row tools">
          {#if tokens.length}<button class="btn sm ghost" onclick={() => { showFlags = !showFlags; explained = null; }}>{#if showFlags}<ChevronDown size={13} />{:else}<ChevronRight size={13} />{/if}Explain each</button>{/if}
          <span class="tiny muted">The memory slider sets -Xms and -Xmx.</span>
        </div>
        {#if showFlags}
          <div class="toks">{#each tokens as t, i (i)}<button class="tok mono" class:known={view?.explain?.[t]} class:on={explained === t} title={view?.explain?.[t] || "Hopper doesn't know this flag. It's kept as it is."} onclick={() => (explained = explained === t ? null : t)}>{t}</button>{/each}</div>
          {#if explained}<div class="explain row"><Info size={14} /><div><div class="mono">{explained}</div><div class="small muted">{view?.explain?.[explained] || "Hopper doesn't know this flag. It's kept as it is."}</div></div></div>{/if}
        {/if}
      {/if}
      {#if problems.length || advice.length}
        <div class="ltabs">
          <div class="utabs" role="tablist">
            <button role="tab" aria-selected={listTab === 'problems'} class:tab-sel={listTab === 'problems'} onclick={() => (listPick = 'problems')}>Problems
              {#if errors}<span class="pchip err">{errors} error{errors === 1 ? '' : 's'}</span>{/if}
              {#if problems.length - errors}<span class="pchip warn">{problems.length - errors} warning{problems.length - errors === 1 ? '' : 's'}</span>{/if}
            </button>
            <button role="tab" aria-selected={listTab === 'advice'} class:tab-sel={listTab === 'advice'} onclick={() => (listPick = 'advice')}>Suggestions{#if advice.length}<span class="pchip n">{advice.length}</span>{/if}</button>
          </div>
        </div>
        {#if listTab === 'problems'}
          <div class="list" role="tabpanel" aria-label="Problems">
            {#each shownProblems as p, i (i)}
              <div class="prow">
                <div class="pline"><span class="mono pflag">{p.flag}</span><span class="pchip lines" class:err={p.level === 'error'} class:warn={p.level !== 'error'}>{lineChip(p.lines)}</span></div>
                <div class="tiny muted">{p.text}</div>
              </div>
            {:else}
              <div class="tiny muted empty">No problems.</div>
            {/each}
            {#if problems.length > SHOWN}<button class="btn sm ghost more" onclick={() => (probsAll = !probsAll)}>{probsAll ? 'Show fewer' : `Show ${problems.length - SHOWN} more`}</button>{/if}
          </div>
        {:else}
          <div class="list" role="tabpanel" aria-label="Suggestions">
            {#if advice.length}
              <div class="ahead"><span class="tiny muted">{advice.length} thing{advice.length === 1 ? '' : 's'} to improve</span><button class="btn sm" onclick={() => preview(null, 'all')}>Fix all</button></div>
            {:else}
              <div class="tiny muted empty">Nothing to improve.</div>
            {/if}
            {#each sections as s (s.title)}
              <div class="sect">{s.title}</div>
              {#each s.rows as a (a.id)}
                <div class="arow">
                  <div class="what"><div class="aflags mono">{#each a.flags as f, i (i)}<span>{f}</span>{/each}</div><div class="tiny muted">{a.why}</div></div>
                  <button class="btn sm" onclick={() => preview(null, a.id)}>{a.button}</button>
                </div>
              {/each}
            {/each}
          </div>
        {/if}
      {/if}
    </div>
  </div>
  {#if wide}<div class="gencol">{@render generator()}</div>{/if}
</div>
</div>

<h4>How the server starts</h4>
{#if start}
  <div class="tiny muted hint">{startNote}</div>
  <div class="start">
    <div class="fhead">
      <span class="mono">{start.script || 'No start script'}</span>
      <span class="tiny muted">{start.script ? 'The start script' : 'Hopper starts the server jar itself'}</span>
      {#if start.line_changed && dirty.memory}<span class="chip new">Not saved yet</span>{/if}
      {#if start.script && files.includes(start.script)}<a class="btn sm ghost" href={editHref(start.script)}><FileCode size={13} />Edit</a>{/if}
    </div>
    <div class="cmd mono">{#each lineParts as part, i (i)}{#if part.file}<button class="argref" title="Reads the Java arguments below" onclick={showArgsFile}>{part.text}</button>{:else}{part.text}{/if}{/each}</div>
    {#if start.reads_args_file}
      <div class="fhead" class:flash bind:this={argsHead}>
        <span class="mono">user_jvm_args.txt</span>
        <span class="tiny muted">Java arguments, one per line: memory and flags, written by this page</span>
        {#if start.args_changed && (dirty.memory || dirty.flags)}<span class="chip new">Not saved yet</span>{/if}
        {#if files.includes('user_jvm_args.txt')}<a class="btn sm ghost" href={editHref('user_jvm_args.txt')}><FileCode size={13} />Edit</a>{/if}
      </div>
      <div class="cmd mono args">{#each start.args as a, i (i)}<div>{a}</div>{:else}<div class="muted">Empty: Java picks its own memory.</div>{/each}</div>
    {/if}
  </div>
{:else}
  <div class="cmd mono">No start script or server jar, so the panel can’t tell yet.</div>
{/if}
{#if otherFiles.length}
  <h4>Other start files</h4>
  {#each otherFiles as f (f)}
    <div class="fl"><div class="lab"><div class="mono">{f}</div><div class="tiny muted">{f === 'user_jvm_args.txt' ? "Java arguments; the start script above doesn't read it" : 'A start script the server doesn’t use'}</div></div>
      <div class="ctl"><a class="btn sm" href={editHref(f)}><FileCode size={13} />Edit</a></div></div>
  {/each}
{/if}

<style>
  .hint { margin-bottom: 6px; }
  .fl { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: 18px; align-items: center; padding: 10px 4px; border-bottom: 1px solid var(--line); }
  .fl.dirty { background: var(--acc-dim); border-radius: var(--radius); }
  .lab > div:first-child { font-weight: 500; }
  .ctl { display: flex; align-items: center; gap: 8px; justify-content: flex-end; min-width: 0; }
  .memv { min-width: 96px; text-align: right; white-space: nowrap; }
  /* Too narrow for the sentence beside the slider: the sentence goes above it. */
  .memwrap { container-type: inline-size; }
  @container (max-width: 640px) { .mem { grid-template-columns: 1fr; gap: 8px; } .mem .ctl { justify-content: flex-start; } }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-width: 380px; display: block; }
  /* Narrow: Editor | Generator tabs over one column. Wide: the editor, its
     tools and lists on the left; the generator a full-height column on the
     right that grows with its rows (no scroll inside). */
  .argsbox { container-type: inline-size; }
  .panes { display: flex; margin-bottom: 8px; border-bottom: 1px solid var(--line); }
  .argsgrid { display: flex; flex-direction: column; gap: 12px 20px; }
  .left { display: flex; flex-direction: column; gap: 10px; min-width: 0; }
  .ed-slot { min-width: 0; }
  @container (min-width: 760px) {
    .argsgrid { display: grid; grid-template-columns: minmax(0, 1fr) 320px; align-items: stretch; }
    .gencol { min-width: 0; border-left: 1px solid var(--line); padding-left: 20px; }
    .left { position: sticky; align-self: start; }
  }
  .gen { min-width: 0; }
  .phead { display: flex; align-items: center; gap: 8px; padding: 2px 0 4px; }
  .phead b { font-weight: 600; }
  .phead .muted { margin-left: auto; }
  .ltabs { display: flex; border-bottom: 1px solid var(--line); }
  .ltabs .utabs button { display: inline-flex; align-items: center; gap: 6px; }
  .list { min-width: 0; }
  .empty { padding: 6px 4px; }
  .pchip { display: inline-block; padding: 1px 8px; border-radius: var(--radius-sm); font-size: 11px; white-space: nowrap; }
  .pchip.err { background: var(--red-dim); color: var(--ink-red); }
  .pchip.warn { background: #eab30822; color: var(--ink-gold); }
  .pchip.n { background: var(--hover); color: var(--subtle); }
  .prow { padding: 4px 4px; border-radius: var(--radius); }
  .prow:hover { background: var(--hover); }
  .pline { display: flex; align-items: center; gap: 8px; }
  .pflag { flex: 1; min-width: 0; font-size: 12.5px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .pchip.lines { flex: none; font-family: var(--mono); }
  .more { margin-top: 2px; }
  .gen .fl { padding: 8px 2px; border-bottom: 0; grid-template-columns: minmax(0, 1fr) auto; }
  .gen .ctl { justify-content: flex-end; }
  /* Choices need the width: label above, the choice below at full width. */
  .gen .fl:has(.seg) { grid-template-columns: minmax(0, 1fr); gap: 6px; }
  .gen .fl:has(.seg) .ctl { justify-content: flex-start; }
  .gen .seg { display: flex; width: 100%; }
  .gen .seg button { flex: 1 1 auto; }
  .sect { font-size: 11px; font-weight: 600; letter-spacing: .06em; text-transform: uppercase; color: var(--muted); padding: 12px 4px 0; }
  .gen .sect { margin-top: 6px; border-top: 1px solid var(--line); }
  .seg { display: inline-flex; border: 1px solid var(--line2); border-radius: var(--radius); overflow: hidden; flex-wrap: wrap; }
  .seg button { padding: 3px 9px; font-size: 12px; color: var(--subtle); border-left: 1px solid var(--line2); }
  .seg button:first-child { border-left: 0; }
  .seg button:hover { background: var(--hover, #ffffff0d); }
  .seg button.on { background: var(--acc-dim); color: var(--text); }
  .chip { display: inline-block; margin-left: 8px; padding: 1px 8px; border-radius: var(--radius-sm); font-size: 11px; text-transform: none; letter-spacing: 0; font-weight: 500; }
  .chip.warn { background: #eab30822; color: var(--ink-gold); }
  .tools { gap: 10px; flex-wrap: wrap; }
  .ahead { display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 6px 4px 0; }
  .list .sect { padding: 8px 4px 2px; }
  .arow { display: flex; align-items: center; gap: 12px; padding: 4px; border-radius: var(--radius); }
  .arow:hover { background: var(--hover); }
  .what { flex: 1; min-width: 0; }
  .aflags { display: flex; flex-wrap: wrap; column-gap: 12px; font-size: 12px; word-break: break-all; }
  .toks { display: flex; flex-wrap: wrap; gap: 4px; margin-top: 8px; }
  .tok { overflow-wrap: anywhere; text-align: left; font-size: 11px; padding: 2px 7px; border-radius: var(--radius-sm); color: var(--muted); }
  .tok.known { border: 1px solid var(--line2); color: var(--text); }
  .tok.on { background: var(--acc-dim); }
  .explain { gap: 8px; align-items: flex-start; margin-top: 8px; color: var(--muted); }
  .explain .mono { color: var(--text); font-weight: 500; }
  .cmd { font-size: 11.5px; background: var(--term); border: 1px solid var(--line); border-radius: var(--radius-lg); padding: 10px 12px; color: var(--subtle); word-break: break-all; line-height: 1.5; }
  .start { border: 1px solid var(--line); border-radius: var(--radius-lg); padding: 4px 12px 12px; }
  .start .cmd { margin-top: 4px; }
  .fhead { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; padding: 8px 0 0; border-radius: var(--radius); transition: background .3s; }
  .fhead > .mono { font-weight: 500; color: var(--text); }
  .fhead .btn { margin-left: auto; }
  .fhead.flash { background: var(--acc-dim); }
  .start .fhead + .cmd + .fhead { margin-top: 10px; }
  .args { word-break: break-all; }
  .chip.new { background: #f9731622; color: var(--ink-acc); margin-left: 0; }
  .argref { font: inherit; color: var(--ink-acc); background: var(--acc-dim); border-radius: var(--radius-sm); padding: 0 4px; cursor: pointer; }
  .argref:hover { text-decoration: underline; }
  @media (max-width: 900px) { .fl { grid-template-columns: 1fr; } .ctl { justify-content: flex-start; flex-wrap: wrap; } }
</style>
