<script>
  // Settings › Memory & Java: memory (two thumbs, -Xms and -Xmx), the Java,
  // desktop's flag generator, the Java arguments box and the files that
  // start the server, on one page. The generator runs in the panel (the
  // same code as Hopper desktop's), so a pick here writes the same flags.
  // Nothing saves from here: changes wait in Settings' save bar.
  import { FileCode, ChevronDown, ChevronRight, Info, SlidersHorizontal } from '@lucide/svelte';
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

  // Two columns (editor | problems and generator) when the page is wide
  // enough, one column when it isn't (a narrow window or a side panel).
  const WIDE_AT = 760;
  let boxW = $state(0);
  const wide = $derived(boxW >= WIDE_AT);
  let genOpen = $state(null);
  const showGen = $derived(genOpen ?? wide);
  const major = $derived(view?.target?.major ?? jvm?.java_major);
  const problems = $derived(view?.problems || []);
  const errors = $derived(problems.filter((p) => p.level === 'error').length);
  let probsAll = $state(false);
  const SHOWN = 3;
  const shownProblems = $derived(probsAll ? problems : problems.slice(0, SHOWN));
  const lineChip = (lines) => lines.slice(0, 3).map((l) => `L${l}`).join(' ') + (lines.length > 3 ? ` +${lines.length - 3}` : '');

  const pickRow = (row, value) => preview(row.kind === 'switch' ? { row: row.id, on: value } : { row: row.id, index: value });
</script>

<h4>Memory</h4>
<div class="fl" class:dirty={dirty.memory}>
  <div class="lab"><div>Memory</div><div class="tiny muted">The left end sets -Xms (memory claimed at start; at the very start Java picks), the right end -Xmx (the most it may use). Modded servers want 6 to 10 GB.{jvm.host_memory_mb ? ` This PC has ${gb(jvm.host_memory_mb)}.` : ''}</div></div>
  <div class="ctl"><MemoryRange bind:xms bind:xmx min={1024} max={maxMb} step={512} /><b class="memv">{memNote}</b></div>
</div>

<h4>Java</h4>
<div class="fl"><div class="lab"><div>Java</div><div class="tiny muted">{jvm.java_major ? `Java ${jvm.java_major}${view?.target?.graalvm ? ' (GraalVM)' : ''}` : 'Version unknown'}: the one the server starts with</div></div>
  <div class="ctl"><span class="mono small ell" title={jvm.java || ''}>{jvm.java || 'java on PATH'}</span></div></div>

<h4>Java arguments ({lines.length}){#if extra.length}<span class="chip warn">Custom: {extra.length} flag{extra.length === 1 ? '' : 's'} the generator doesn't cover</span>{/if}</h4>
<div class="tiny muted hint">One per line, saved to user_jvm_args.txt. Edit them by hand or with the Generator; type -XX:, -X or -D for suggestions and hover a flag to see what it does.{hasArgsFile ? '' : ' This server has no user_jvm_args.txt yet; its start script may not read one.'}</div>
<div class="argsbox" bind:clientWidth={boxW}>
<div class="argsgrid" class:wide>
  <div class="main">
    <div class="ed-slot">
      <JvmArgsEditor bind:value={flagsText} spans={view?.spans || []} {spansText} catalog={jvm?.catalog || []} dirty={dirty.flags} rows={Math.min(24, Math.max(wide ? 16 : 6, lines.length + 1))} />
    </div>
  </div>
  <div class="side">
    {#if problems.length}
      <div class="probs" role="region" aria-label="Problems">
        <div class="phead"><b>Problems</b>
          {#if errors}<span class="pchip err">{errors} error{errors === 1 ? '' : 's'}</span>{/if}
          {#if problems.length - errors}<span class="pchip warn">{problems.length - errors} warning{problems.length - errors === 1 ? '' : 's'}</span>{/if}
        </div>
        {#each shownProblems as p, i (i)}
          <div class="prow">
            <div class="pline"><span class="mono pflag">{p.flag}</span><span class="pchip lines" class:err={p.level === 'error'} class:warn={p.level !== 'error'}>{lineChip(p.lines)}</span></div>
            <div class="tiny muted">{p.text}</div>
          </div>
        {/each}
        {#if problems.length > SHOWN}<button class="btn sm ghost more" onclick={() => (probsAll = !probsAll)}>{probsAll ? 'Show fewer' : `Show ${problems.length - SHOWN} more`}</button>{/if}
      </div>
    {/if}
    {#if showGen}
      <div class="gencard" role="region" aria-label="Generator">
        <div class="phead"><b>Generator</b><span class="tiny muted">{major ? `Java ${major}${view?.target?.graalvm ? ' · GraalVM' : ''}` : 'Java version unknown'}</span></div>
        <div class="genscroll">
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
      </div>
    {/if}
  </div>
  <div class="rest">
    {#if advice.length}
      <div class="advice">
        <div class="ahead"><b>{advice.length} thing{advice.length === 1 ? '' : 's'} to improve</b><button class="btn sm" onclick={() => preview(null, 'all')}>Fix all</button></div>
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
    <div class="row tools">
      <button class="btn sm" class:pri={showGen} aria-pressed={showGen} title="Pick options and the panel writes the arguments" onclick={() => (genOpen = !showGen)}><SlidersHorizontal size={13} />Generator</button>
      {#if tokens.length}<button class="btn sm ghost" onclick={() => { showFlags = !showFlags; explained = null; }}>{#if showFlags}<ChevronDown size={13} />{:else}<ChevronRight size={13} />{/if}Explain each</button>{/if}
      <span class="tiny muted">The memory slider sets -Xms and -Xmx.</span>
    </div>
    {#if showFlags}
      <div class="toks">{#each tokens as t, i (i)}<button class="tok mono" class:known={view?.explain?.[t]} class:on={explained === t} title={view?.explain?.[t] || "Hopper doesn't know this flag. It's kept as it is."} onclick={() => (explained = explained === t ? null : t)}>{t}</button>{/each}</div>
      {#if explained}<div class="explain row"><Info size={14} /><div><div class="mono">{explained}</div><div class="small muted">{view?.explain?.[explained] || "Hopper doesn't know this flag. It's kept as it is."}</div></div></div>{/if}
    {/if}
  </div>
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
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-width: 380px; display: block; }
  /* Narrow: one column in this order. Wide: editor and the rest on the left,
     problems and generator on the right (the generator scrolls inside). */
  .argsbox { container-type: inline-size; }
  .argsgrid { display: flex; flex-direction: column; gap: 10px; }
  .argsgrid .main, .argsgrid .side, .argsgrid .rest { display: contents; }
  .ed-slot { order: 1; min-width: 0; }
  .probs { order: 2; }
  .rest > * { order: 3; }
  .gencard { order: 4; }
  @container (min-width: 760px) {
    .argsgrid { display: grid; grid-template-columns: minmax(0, 1fr) minmax(300px, 340px); grid-template-rows: auto 1fr; gap: 12px 16px; align-items: start; }
    .argsgrid .main, .argsgrid .rest { display: block; grid-column: 1; min-width: 0; }
    .argsgrid .rest { grid-row: 2; }
    .argsgrid .side { display: flex; flex-direction: column; gap: 12px; grid-column: 2; grid-row: 1 / span 2; min-width: 0; }
    .argsgrid .gencard { display: flex; flex-direction: column; min-height: 0; }
    .argsgrid .genscroll { max-height: 380px; overflow-y: auto; }
  }
  .probs, .gencard { border: 1px solid var(--line); border-radius: var(--radius-lg); padding: 8px 12px; min-width: 0; }
  .phead { display: flex; align-items: center; gap: 8px; padding: 2px 0 4px; }
  .phead b { flex: 1; font-weight: 600; }
  .gencard .phead b { flex: none; }
  .pchip { display: inline-block; padding: 1px 8px; border-radius: var(--radius-sm); font-size: 11px; white-space: nowrap; }
  .pchip.err { background: var(--red-dim); color: var(--ink-red); }
  .pchip.warn { background: #eab30822; color: var(--ink-gold); }
  .prow { padding: 4px 4px; border-radius: var(--radius); }
  .prow:hover { background: var(--hover); }
  .pline { display: flex; align-items: center; gap: 8px; }
  .pflag { flex: 1; min-width: 0; font-size: 12.5px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .pchip.lines { flex: none; font-family: var(--mono); }
  .more { margin-top: 2px; }
  .gencard .fl { padding: 8px 2px; }
  /* Choices need the width: their label sits above them in the narrow column. */
  .gencard .fl:has(.seg) { grid-template-columns: 1fr; gap: 6px; }
  .gencard .fl:has(.seg) .ctl { justify-content: flex-start; }
  .gencard .fl:last-child { border-bottom: 0; }
  .sect { font-size: 11px; font-weight: 600; letter-spacing: .06em; text-transform: uppercase; color: var(--muted); padding: 12px 4px 0; }
  .seg { display: inline-flex; border: 1px solid var(--line2); border-radius: var(--radius); overflow: hidden; flex-wrap: wrap; }
  .seg button { padding: 3px 9px; font-size: 12px; color: var(--subtle); border-left: 1px solid var(--line2); }
  .seg button:first-child { border-left: 0; }
  .seg button:hover { background: var(--hover, #ffffff0d); }
  .seg button.on { background: var(--acc-dim); color: var(--text); }
  .chip { display: inline-block; margin-left: 8px; padding: 1px 8px; border-radius: var(--radius-sm); font-size: 11px; text-transform: none; letter-spacing: 0; font-weight: 500; }
  .chip.warn { background: #eab30822; color: var(--ink-gold); }
  .tools { gap: 10px; margin-top: 6px; }
  .advice { border: 1px solid var(--line); border-radius: var(--radius-lg); padding: 8px; margin-top: 8px; }
  .ahead { display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 0 8px; }
  .ahead b { font-weight: 500; }
  .advice .sect { padding: 8px 8px 2px; }
  .arow { display: flex; align-items: center; gap: 12px; padding: 4px 8px; border-radius: var(--radius); }
  .arow:hover { background: var(--hover); }
  .what { flex: 1; min-width: 0; }
  .aflags { display: flex; flex-wrap: wrap; column-gap: 12px; font-size: 12px; word-break: break-all; }
  .toks { display: flex; flex-wrap: wrap; gap: 4px; margin-top: 8px; }
  .tok { font-size: 11px; padding: 2px 7px; border-radius: var(--radius-sm); color: var(--muted); }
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
