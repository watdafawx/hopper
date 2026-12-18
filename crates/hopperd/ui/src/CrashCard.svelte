<script>
  // The crash card (design/crash-card.md): what the panel read from a crash
  // report, in one of three answers. Sure: one mod, Hopper is sure. Narrowed:
  // one to three mods, Hopper doesn't say which. Unsure: no mod to name.
  // The engine decides (hopper_core::crashdetect::card); this draws it, the
  // same words as the desktop app. Copy for AI uploads the report and log to
  // mclo.gs and copies a short neutral prompt with the links.
  // `path` is the report under the server folder; `fixes` is true for the
  // newest crash of a stopped server (an old report is read-only).
  import { untrack } from 'svelte';
  import { AlertTriangle, Bot, Check, ChevronDown, ChevronRight, Copy, Download, ExternalLink, FileText, History, Minus, Plus, Power, PowerOff, RefreshCw, Share2, Undo2, ArrowUp, X } from '@lucide/svelte';
  import { api, post } from './lib/api.js';
  import { say } from './lib/toast.svelte.js';
  import { copyText } from './lib/browse.js';
  import { download } from './lib/transfers.svelte.js';
  import { setOn } from './lib/modops.js';
  import { exactLabel, fullDate } from './lib/worlds.js';
  import { canShareLog } from './lib/nodes.js';
  import { crashEpoch, cardPlayed, markCardPlayed } from './lib/crashseen.svelte.js';
  import { SERVER_LABELS, STAGES, whileWhat, stopAt, tickerEnd, passing, changeText, sureWhy, offLabel, withGaps, openable } from './lib/crashcard.js';
  import CrashTurnOff from './CrashTurnOff.svelte';

  // onPeek(mod): an installed mod's panel. times: {n, first} when this failure came more than once.
  let { server, path, fixes = false, times = null, onPeek, onShare, openFile, openHistory } = $props();

  const sid = $derived(server.id);
  const base = $derived(`/servers/${encodeURIComponent(server.id)}`);
  const alive = $derived(['running', 'starting', 'stopping'].includes(server.state));
  const settled = $derived(server.state === 'crashed' || server.state === 'stopped');

  let data = $state(null);
  let mods = $state([]);
  let err = $state('');
  let loading = $state(false);
  let details = $state(false);
  let busy = $state(false);
  // Turn off with more than one mod (a mod and its add-ons): the list to tick first.
  let picking = $state(null);
  let checking = $state(false);
  // Copy for AI: the one-line notice before the first upload, the upload, the text when the clipboard refuses.
  let aiAsk = $state(false);
  let aiBusy = $state(false);
  let aiText = $state('');
  let aiCopied = $state(false);
  let seq = 0;
  // Fold the long chip lists.
  let allFailed = $state(false);
  let allNearby = $state(false);
  const CHIPS = 12;

  const card = $derived(data?.card || null);
  const verdict = $derived(card?.verdict || null);
  const labels = SERVER_LABELS;

  async function load() {
    const n = ++seq;
    loading = true;
    err = '';
    try {
      const q = path ? `?path=${encodeURIComponent(path)}` : '';
      const [r, m] = await Promise.all([api(`${base}/crash/card${q}`), api(`${base}/mods/list`).catch(() => ({ mods: [] }))]);
      if (n !== seq) return;
      data = r;
      mods = m.mods || [];
      picking = null;
    } catch (e) {
      if (n === seq) err = e?.message || "Hopper couldn't read this report.";
    } finally {
      if (n === seq) loading = false;
    }
  }

  $effect(() => {
    sid;
    path;
    // Reports deleted in Logs & crashes: read again.
    crashEpoch[sid];
    details = false;
    aiAsk = false;
    aiText = '';
    data = null;
    untrack(load);
  });

  // ---- mods -------------------------------------------------------------
  const bare = (f) => (f || '').toLowerCase().replace(/\.disabled$/, '');
  const modOf = (file) => mods.find((m) => bare(m.file) === bare(file));
  const isOn = (file) => modOf(file)?.enabled !== false;
  const initial = (n) => (n || '?').trim().charAt(0).toUpperCase();
  const on = $derived(mods.filter((m) => m.enabled !== false));

  // ---- the bar and its ticker ----------------------------------------------
  const stageIx = $derived(Math.max(0, STAGES.indexOf(card?.stage)));
  const modCount = $derived(on.length);
  const labelOf = (i) => (i === 2 && stageIx === 2 && modCount ? `Loading ${modCount.toLocaleString()} mods` : labels[i]);
  const ticker = $derived(card ? [...passing(on.map((m) => m.name)).map((n) => `Loading ${n}…`), tickerEnd(verdict)] : []);
  // The bar plays the first time this crash is shown in this browser (0.7 s, beside the answer); never again.
  const playKey = $derived(`${data?.when ?? ''}.${card?.report ?? path}`);
  let playing = $state(false);
  $effect(() => {
    if (!card) return;
    const key = playKey;
    untrack(() => {
      playing = !cardPlayed(sid, key);
      if (playing) markCardPlayed(sid, key);
    });
  });

  // ---- Copy for AI --------------------------------------------------------------
  const TOLD = 'hopper.crash-ai-told';
  const told = () => {
    try {
      return localStorage.getItem(TOLD) === '1';
    } catch {
      return true;
    }
  };
  function copyAi() {
    if (aiBusy) return;
    if (!told()) {
      aiAsk = true;
      return;
    }
    uploadAi();
  }
  async function uploadAi() {
    aiAsk = false;
    aiBusy = true;
    aiText = '';
    try {
      localStorage.setItem(TOLD, '1');
    } catch {}
    try {
      const { prompt } = await post(`${base}/crash/ai`, { path: path || '' });
      if (await copyText(prompt)) {
        aiCopied = true;
        setTimeout(() => (aiCopied = false), 2500);
        say('Copied. Paste it into a chat with an AI.');
      } else {
        aiText = prompt;
      }
    } catch (e) {
      say(e.message, true);
    } finally {
      aiBusy = false;
    }
  }

  // ---- fixes ---------------------------------------------------------------------
  // Turning off acts at once for one mod; a mod with add-ons asks which to turn off first.
  const unitOf = (c) => ({ file_name: c.file_name, name: c.name, why: c.why, add_ons: c.add_ons || [] });
  function offClick(c) {
    const items = [{ file_name: c.file_name, why: c.why }, ...(c.add_ons || []).map((a) => ({ file_name: a.file_name, why: `An add-on of ${c.name}. It needs it.` }))].filter((s) => modOf(s.file_name) && isOn(s.file_name));
    if (items.length === 1) turnOff([items[0].file_name]);
    else if (items.length) picking = items;
  }
  async function turnOff(files) {
    busy = true;
    const ms = files.map(modOf).filter(Boolean);
    if (ms.length && (await setOn(base, ms, false))) {
      picking = null;
      await load();
    }
    busy = false;
  }

  // "Check for an update": asks for new versions now; the mod's panel shows the one found.
  async function checkUpdate(c) {
    checking = true;
    try {
      await api(`${base}/mods/updates?force=1`);
      mods = (await api(`${base}/mods/list`)).mods || mods;
      const m = modOf(c.file_name);
      if (m?.update) {
        say(`${c.name} ${m.update.to} is out.`);
        onPeek(m);
      } else say(`${c.name} is up to date.`);
    } catch (e) {
      say(e.message, true);
    } finally {
      checking = false;
    }
  }

  // ---- details -------------------------------------------------------------------
  const failed = $derived(card?.knock_ons?.failed || []);
  const nearby = $derived(card?.knock_ons?.nearby || []);
  const tookDown = $derived(failed.length + nearby.length);
  const lines = $derived(withGaps(card?.excerpt?.lines || []));
  const entries = $derived(card?.changes?.entries || []);
  const KIND = { added: Plus, updated: ArrowUp, rolled_back: Undo2, removed: Minus, turned_on: Power, turned_off: PowerOff };
  const day = (t) => exactLabel(t).replace(' · ', ', ').replace(/:\d\d$/, '');
  const kindLabel = (e) => (e.kind === 'updated' ? 'Updated' : e.kind === 'added' ? 'Added' : e.kind === 'removed' ? 'Removed' : e.kind === 'rolled_back' ? 'Rolled back' : e.kind === 'turned_on' ? 'Turned on' : 'Turned off');
  const files = $derived(
    card
      ? [
          { id: 'report', label: 'Crash report', rel: card.report },
          ...(card.log_file ? [{ id: 'log', label: 'Server log', rel: card.log_file }] : []),
        ]
      : [],
  );
  let copiedPath = $state('');
  async function copyPath(f) {
    if (await copyText(f.rel)) {
      copiedPath = f.id;
      setTimeout(() => (copiedPath = ''), 2000);
    }
  }
  const fileUrl = (rel) => `/api/v1/fs/${encodeURIComponent(server.id)}/file?path=${encodeURIComponent(rel)}`;
</script>

{#snippet icon(c, size = 'lg')}
  {@const m = modOf(c.file_name)}
  {#if m?.icon}<img class="ico {size}" src={m.icon} alt="" loading="lazy" />{:else}<span class="ico {size} ph" aria-hidden="true">{initial(c.name)}</span>{/if}
{/snippet}

<!-- A mod's name: its icon and a link that opens its panel beside the card. -->
{#snippet mod(c, small = false, bare = false)}
  {@const m = modOf(c.file_name)}
  {#if m}
    <button class="mod" title="Open {c.name}" onclick={() => onPeek(m)}>{#if !bare}{#if m.icon}<img src={m.icon} alt="" width="18" height="18" loading="lazy" />{:else}<span class="ph sm">{initial(c.name)}</span>{/if}{/if}<b class:small>{c.name}</b></button>
  {:else}
    <span class="mod" title={c.file_name}>{#if !bare}<span class="ph sm">{initial(c.name)}</span>{/if}<b class:small>{c.name}</b></span>
  {/if}
{/snippet}

{#snippet noTag(_s)}{/snippet}

{#snippet modFile(file)}{@render mod({ file_name: file, name: modOf(file)?.name || file })}{/snippet}

{#snippet offButton(c, main = false)}
  {#if !isOn(c.file_name)}
    <span class="done"><Check size={13} />{c.name} is off</span>
  {:else}
    <button class="btn" class:pri={main} disabled={busy || !modOf(c.file_name)} title="You can turn it back on in Mods, and History can undo it." onclick={() => offClick(c)}><PowerOff size={14} />{main ? offLabel(c) : 'Turn off'}</button>
  {/if}
{/snippet}

{#snippet copyButton(main = false)}
  <button class="btn" class:pri={main} class:ghostish={!main} disabled={aiBusy} title="Uploads the report and log to mclo.gs and copies a short message to paste into an AI chat" onclick={copyAi}>
    {#if aiBusy}<span class="spinner"></span>Uploading…{:else if aiCopied}<Check size={14} />Copied{:else}<Bot size={14} />Copy for AI{/if}
  </button>
{/snippet}

{#if loading && !card && !err}
  <div class="muted small row"><span class="spinner"></span>Reading the report…</div>
{:else if err}
  <div class="card col">
    <b class="small">Hopper couldn't read this report</b>
    <p class="tiny err">{err}</p>
    <div class="row acts">
      <button class="btn sm" onclick={load}><RefreshCw size={13} />Try again</button>
      {#if path}<button class="btn sm" onclick={() => openFile(path)}><FileText size={13} />Open report</button>{/if}
    </div>
  </div>
{:else if data && !card}
  <div class="card col">
    <b class="small">Hopper couldn't read this report</b>
    <p class="tiny muted">It may not be a Minecraft crash report. Open it to see what it says.</p>
    <div class="row acts">
      {#if path}<button class="btn sm" onclick={() => openFile(path)}><FileText size={13} />Open report</button>{/if}
      {#if path && canShareLog(server)}<button class="btn sm" onclick={() => onShare(path)}><Share2 size={13} />Share on mclo.gs</button>{/if}
    </div>
  </div>
{:else if card}
  <section class="crash" aria-label="What Hopper found in the crash" class:playing>
    <header class="head">
      <span class="what"><AlertTriangle size={14} />The server crashed {whileWhat(card.stage)}</span>
      <span class="when" title={fullDate(data.when)}>{exactLabel(data.when)}</span>
      {#if times}<span class="chip crashed" title={fullDate(times.first)}>{times.n} times since {exactLabel(times.first).replace('Today · ', '')}</span>{/if}
      <span class="grow"></span>
      {@render copyButton(false)}
    </header>

    {#if aiAsk}
      <div class="ainote" role="status">
        <span>Copy for AI uploads the crash report and log to mclo.gs, with your user folder and names hidden, and copies a short message with the two links.</span>
        <span class="row acts"><button class="btn sm" onclick={uploadAi}>Upload and copy</button><button class="btn sm ghost" onclick={() => (aiAsk = false)}>Cancel</button></span>
      </div>
    {/if}
    {#if aiText}
      <div class="ainote col">
        <span>The browser wouldn't copy it. Select the text and copy it yourself:</span>
        <textarea class="aitext" readonly rows="4" onfocus={(e) => e.currentTarget.select()}>{aiText}</textarea>
      </div>
    {/if}

    <!-- How far the server got. The answer below shows at once; this plays beside it the first time. -->
    <div class="load" style:--n={ticker.length - 1}>
      <div class="ticker">
        <span class="tlabel">Starting the server:</span>
        <div class="twin" aria-hidden="true"><div class="tick">{#each ticker as t, i (i)}<div class="trow" class:last={i === ticker.length - 1} class:sure={i === ticker.length - 1 && verdict.case === 'sure'}>{t}</div>{/each}</div></div>
      </div>
      <div class="bar" role="img" aria-label="The server stopped at {labels[stageIx]}, step {stageIx + 1} of {labels.length}">
        <div class="fill" style:width="{stopAt(labels[stageIx], labels)}%"></div>
        <div class="stop" style:left="{stopAt(labels[stageIx], labels)}%"><X size={12} strokeWidth={4} /></div>
      </div>
      <div class="stages">{#each labels as _, i (i)}<span class:here={i === stageIx} class:past={i < stageIx}>{labelOf(i)}</span>{/each}</div>
    </div>

    <!-- The answer. -->
    {#if verdict.case === 'sure'}
      {@const s = verdict.suspect}
      {@const sm = modOf(s.file_name)}
      <div class="answer">
        <div class="who">
          {#if sm}<button class="iconbtn" title="Open {s.name}" onclick={() => onPeek(sm)}>{@render icon(s)}</button>{:else}{@render icon(s)}{/if}
          <div class="said">
            <h2>{#if sm}<button class="nm" onclick={() => onPeek(sm)}>{s.name}</button>{:else}{s.name}{/if} stopped the server here.</h2>
            <div class="why"><span class="verd sure">We're sure</span><span class="muted">{sureWhy(card)}</span></div>
          </div>
        </div>
        {#if fixes}
          <div class="row acts">
            {@render offButton(s, true)}
            <button class="btn" disabled={checking || !modOf(s.file_name)} onclick={() => checkUpdate(s)}>{#if checking}<span class="spinner"></span>Checking…{:else}Check for an update{/if}</button>
          </div>
          {#if !isOn(s.file_name)}<div class="tiny muted">Start the server to try again.</div>{/if}
        {/if}
        {#if failed.length}<p class="note">{failed.length === 1 ? '1 other mod' : `${failed.length} other mods`} failed only because of it. Leave {failed.length === 1 ? 'it' : 'them'} on.</p>{/if}
      </div>
    {:else if verdict.case === 'narrowed' && verdict.candidates.length === 1}
      {@const c = verdict.candidates[0]}
      {@const cm = modOf(c.file_name)}
      <div class="answer">
        <div class="who">
          {#if cm}<button class="iconbtn" title="Open {c.name}" onclick={() => onPeek(cm)}>{@render icon(c)}</button>{:else}{@render icon(c)}{/if}
          <div class="said">
            <h2>Most likely {#if cm}<button class="nm" onclick={() => onPeek(cm)}>{c.name}</button>{:else}{c.name}{/if}, but Hopper isn't sure.</h2>
            <div class="why"><span class="verd maybe">Not sure</span><span class="muted">{c.why}</span></div>
          </div>
        </div>
        <div class="row acts">
          {@render copyButton(true)}
          {#if fixes}{@render offButton(c)}{/if}
        </div>
        {#if fixes && !isOn(c.file_name)}<div class="tiny muted">Start the server to try again.</div>{/if}
        {#if failed.length}<p class="note">{failed.length === 1 ? '1 other mod' : `${failed.length} other mods`} failed only because of the first error. Leave {failed.length === 1 ? 'it' : 'them'} on.</p>{/if}
      </div>
    {:else if verdict.case === 'narrowed'}
      <div class="answer">
        <div class="said">
          <h2>It stopped in one of these {verdict.candidates.length} mods.</h2>
          <p class="muted sub">The log points at them but doesn't say which one. Hopper won't guess.</p>
        </div>
        <ul class="cands">
          {#each verdict.candidates as c (c.file_name)}
            <li class="cand">
              {@render icon(c, 'md')}
              <div class="ctext">
                {@render mod(c, false, true)}
                {#if c.pair_of}<span class="tiny muted">Goes with {verdict.candidates.find((x) => x.file_name === c.pair_of)?.name || 'the one above'}</span>{/if}
                {#if c.changed}<span class="chip warn">{kindLabel(c.changed)} {day(c.changed.when)}</span>{/if}
              </div>
              {#if fixes}{@render offButton(c)}{/if}
            </li>
          {/each}
        </ul>
        <div class="row acts">{@render copyButton(true)}<span class="tiny muted hint">Uploads the report and log to mclo.gs and copies a short message to paste into an AI chat.</span></div>
        {#if failed.length}<p class="note">{failed.length === 1 ? '1 other mod' : `${failed.length} other mods`} failed only because of the first error. Leave {failed.length === 1 ? 'it' : 'them'} on.</p>{/if}
      </div>
    {:else}
      <div class="answer">
        <div class="said">
          <h2>Hopper can't tell which mod this was.</h2>
          <p class="muted sub">
            {data.advice || "The log doesn't point at a mod, so Hopper won't guess."}
            {#if entries.length}
              {entries.length === 1 ? '1 mod changed' : `${entries.length} mods changed`} {card.changes.since ? 'since the server last worked' : 'in the two weeks before the crash'}. The cause may be among {entries.length === 1 ? 'it' : 'them'}.
            {/if}
          </p>
        </div>
        <div class="row acts">
          {@render copyButton(true)}
          {#if entries.length}<button class="btn" onclick={openHistory}><History size={14} />See what changed</button>{/if}
        </div>
      </div>
    {/if}

    {#if picking}
      <CrashTurnOff suspects={picking} mod={modFile} tag={noTag} named={(t) => t} nameOf={(f) => modOf(f)?.name || f} {busy} onConfirm={turnOff} onCancel={() => (picking = null)} />
    {/if}

    <footer class="foot">
      <button class="link" aria-expanded={details} onclick={() => (details = !details)}>{#if details}<ChevronDown size={13} />Hide details{:else}<ChevronRight size={13} />Show details{/if}</button>
      {#if canShareLog(server)}<button class="link" title="Puts the report on mclo.gs, after showing what is hidden" onclick={() => onShare(card.report)}><Share2 size={13} />Share with someone who can help</button>{/if}
      <button class="link" onclick={() => openFile(card.report)}><FileText size={13} />Open report</button>
      {#if !path || fixes}<button class="link end" disabled={loading} title="Look again" aria-label="Look again" onclick={load}><RefreshCw size={13} /></button>{/if}
    </footer>

    {#if details}
      <div class="details">
        <section>
          <h3>{verdict.case === 'sure' ? 'Why Hopper is sure' : "Why Hopper isn't sure"}</h3>
          <ul class="proof">
            {#each card.evidence as ev (ev.check)}
              <li><span class="mark" class:yes={ev.yes} aria-label={ev.yes ? 'Yes' : 'No'}>{#if ev.yes}<Check size={12} strokeWidth={3} />{:else}<X size={12} strokeWidth={3} />{/if}</span><div class="et"><b>{ev.title}</b><span class="muted">{ev.text}</span></div></li>
            {/each}
          </ul>
        </section>

        {#if tookDown}
          <section>
            <h3>What it took down ({tookDown === 1 ? '1 mod' : `${tookDown} mods`}, leave {tookDown === 1 ? 'it' : 'them'} on)</h3>
            {#if failed.length}
              <div class="group">
                <span class="gl">Failed because {card.knock_ons.because_of?.name || 'the first mod'} failed ({failed.length})</span>
                <div class="chips">{#each allFailed ? failed : failed.slice(0, CHIPS) as k (k.file_name)}<span class="kchip">{@render mod(k, true)}</span>{/each}</div>
                {#if failed.length > CHIPS}<button class="link more" onclick={() => (allFailed = !allFailed)}>{allFailed ? 'Show fewer' : `Show ${failed.length - CHIPS} more`}</button>{/if}
              </div>
            {/if}
            {#if nearby.length}
              <div class="group">
                <span class="gl">Were only running nearby ({nearby.length})</span>
                <div class="chips">{#each allNearby ? nearby : nearby.slice(0, CHIPS) as k (k.file_name)}<span class="kchip">{@render mod(k, true)}</span>{/each}</div>
                {#if nearby.length > CHIPS}<button class="link more" onclick={() => (allNearby = !allNearby)}>{allNearby ? 'Show fewer' : `Show ${nearby.length - CHIPS} more`}</button>{/if}
              </div>
            {/if}
          </section>
        {/if}

        <section>
          <h3>Since it last worked</h3>
          {#if !card.changes.since}<p class="tiny muted">Hopper hasn't seen this server start fine, so these are the changes from the two weeks before the crash.</p>{/if}
          <ul class="changes">
            {#if card.changes.since}
              <li><span class="cw">{day(card.changes.since)}</span><span class="cm ok"><Check size={12} strokeWidth={3} /></span><span class="ct">Last start that worked</span></li>
            {/if}
            {#each entries as e (e.kind + e.file_name + e.when)}
              {@const KindIcon = KIND[e.kind] || Minus}
              <li><span class="cw">{day(e.when)}</span><span class="cm"><KindIcon size={12} strokeWidth={2.5} /></span><span class="ct">{changeText(e)}</span>{#if e.involved}<span class="chip warn">involved</span>{/if}</li>
            {/each}
            <li><span class="cw">{day(data.when)}</span><span class="cm bad"><X size={12} strokeWidth={3} /></span><span class="ct">This crash</span></li>
            {#if card.changes.since && !entries.length}<li class="none"><span class="cw"></span><span class="cm"></span><span class="ct muted">No mods changed since then.</span></li>{/if}
          </ul>
          <button class="link more" onclick={openHistory}><History size={13} />Open History</button>
        </section>

        {#if lines.length}
          <section>
            <h3>The error, from the log</h3>
            <div class="code" role="region" aria-label="Lines from {card.excerpt.file}">
              {#each lines as l (l.number)}
                {#if l.gap}
                  <div class="ln gapln"><span class="no"></span><span class="tx">…</span></div>
                {:else}
                  <div class="ln" class:first={l.first_error} class:names={l.names_mod && !l.first_error}><span class="no">{l.number.toLocaleString()}</span><span class="tx">{l.text}</span></div>
                {/if}
              {/each}
            </div>
            <span class="tiny muted">From {card.excerpt.file}. Highlighted: the first error, and the lines that name the mod.</span>
          </section>
        {/if}

        <section>
          <h3>Files</h3>
          <div class="files">
            {#each files as f (f.id)}
              <div class="frow">
                <span class="fl">{f.label}</span>
                <span class="fp" title={f.rel}>{f.rel}</span>
                <span class="fa">
                  <span class="split">
                    {#if openable(f.rel)}<button class="btn sm" onclick={() => openFile(f.rel)}><ExternalLink size={13} />Open</button>{/if}
                    <button class="btn sm" aria-label="Copy path of {f.label}" onclick={() => copyPath(f)}>{#if copiedPath === f.id}<Check size={12} />Copied{:else}<Copy size={12} />Path{/if}</button>
                  </span>
                  <button class="btn sm" onclick={() => download(fileUrl(f.rel))}><Download size={13} />Download</button>
                </span>
              </div>
            {/each}
          </div>
        </section>
      </div>
    {/if}
  </section>
{/if}

<style>
  .crash { container-type: inline-size; display: flex; flex-direction: column; gap: 16px; padding: 16px 18px; border: 1px solid color-mix(in srgb, var(--red) 40%, var(--line)); border-radius: var(--radius-lg); background: var(--surface); }
  .head { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 10px; }
  .what { display: inline-flex; align-items: center; gap: 6px; font-size: 14px; font-weight: 600; color: var(--ink-red); }
  .when { font-size: 12.5px; color: var(--muted); }
  .grow { flex: 1; min-width: 0; }
  .acts { gap: 8px; flex-wrap: wrap; }
  .err { color: var(--red-text); }
  .btn.ghostish { background: none; }
  .ainote { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px 14px; padding: 10px 12px; border-radius: var(--radius); background: var(--raise); font-size: 12.5px; line-height: 1.45; }
  .ainote > span:first-child { flex: 1 1 300px; min-width: 0; }
  .aitext { width: 100%; font-family: var(--mono); font-size: 12px; padding: 6px 8px; border-radius: var(--radius); border: 1px solid var(--input-line); background: var(--base); resize: vertical; }

  /* The load bar: how far the server got. */
  .load { display: flex; flex-direction: column; gap: 14px; padding: 16px 18px 14px; border-radius: var(--radius-lg); background: var(--base); border: 1px solid var(--line); --row: 28px; }
  .ticker { display: flex; align-items: center; gap: 12px; height: var(--row); }
  .tlabel { flex: none; font-size: 12.5px; color: var(--muted); }
  .twin { flex: 1; min-width: 0; height: var(--row); overflow: hidden; }
  .tick { transform: translateY(calc(var(--n) * var(--row) * -1)); }
  .trow { height: var(--row); display: flex; align-items: center; font-size: 15px; font-weight: 600; color: var(--subtle); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .trow.last { color: var(--ink-gold); }
  .trow.last.sure { color: var(--ink-red); }
  .bar { position: relative; height: 10px; border-radius: 999px; background: var(--raise); }
  .fill { position: absolute; inset: 0 auto 0 0; border-radius: 999px; background: var(--green); }
  .stop { position: absolute; top: -6px; width: 22px; height: 22px; margin-left: -11px; border-radius: 50%; background: var(--red); color: #fff; display: flex; align-items: center; justify-content: center; }
  .stages { display: grid; grid-template-columns: repeat(5, minmax(0, 1fr)); font-size: 12px; color: var(--muted); text-align: center; }
  .stages span { padding: 0 3px; overflow-wrap: anywhere; line-height: 1.3; }
  .stages .past { color: var(--subtle); }
  .stages .here { color: var(--ink-red); font-weight: 600; }
  /* Only the first time this crash is shown; none when the browser asks for less motion. */
  .playing .tick { animation: tick .7s steps(var(--n), end) both; }
  .playing .fill { animation: fill .7s cubic-bezier(.25, .7, .35, 1) both; }
  .playing .stop { animation: stopin .7s cubic-bezier(.25, .7, .35, 1) both, pulse 1s ease-out .7s 2; }
  @keyframes tick { from { transform: translateY(0); } }
  @keyframes fill { from { width: 0; } }
  @keyframes stopin { from { left: 0; } }
  @keyframes pulse { from { box-shadow: 0 0 0 0 color-mix(in srgb, var(--red) 70%, transparent); } to { box-shadow: 0 0 0 12px transparent; } }
  @media (prefers-reduced-motion: reduce) { .playing .tick, .playing .fill, .playing .stop { animation: none; } }

  /* The answer. */
  .answer { display: flex; flex-direction: column; gap: 14px; }
  .who { display: flex; align-items: center; gap: 16px; }
  .said { display: flex; flex-direction: column; gap: 6px; min-width: 0; }
  h2 { font-size: 22px; line-height: 1.25; font-weight: 600; overflow-wrap: anywhere; }
  .sub { font-size: 13.5px; line-height: 1.5; max-width: 70ch; }
  .why { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 10px; font-size: 13px; }
  .verd { display: inline-flex; align-items: center; height: 22px; padding: 0 10px; border-radius: 999px; font-weight: 600; font-size: 12.5px; }
  .verd.sure { color: var(--ink-green); background: var(--green-dim); }
  .verd.maybe { color: var(--ink-gold); background: var(--gold-dim); }
  .note { font-size: 13px; color: var(--subtle); }
  .nm { font: inherit; font-weight: inherit; color: inherit; text-decoration: underline; text-decoration-color: color-mix(in srgb, currentColor 35%, transparent); text-underline-offset: 3px; padding: 0; }
  .nm:hover { color: var(--t-acc); text-decoration-color: currentColor; }
  .iconbtn { padding: 0; border-radius: 12px; flex: none; display: inline-flex; }
  .ico { flex: none; border-radius: 12px; object-fit: cover; background: var(--raise); }
  .ico.lg { width: 60px; height: 60px; box-shadow: 0 0 0 3px var(--red); }
  .answer:has(.verd.maybe) .ico.lg { box-shadow: none; }
  .ico.md { width: 36px; height: 36px; border-radius: 8px; }
  .ph { display: inline-flex; align-items: center; justify-content: center; font-weight: 700; color: var(--ink-acc); background: var(--acc-dim); }
  .ico.lg.ph { font-size: 24px; }
  .ico.md.ph { font-size: 15px; }
  .ph.sm { width: 18px; height: 18px; border-radius: var(--radius-sm); font-size: 11px; flex: none; }
  .btn { padding: 8px 14px; font-size: 14px; min-height: 36px; }
  .hint { max-width: 46ch; }
  .cands { list-style: none; display: flex; flex-direction: column; gap: 8px; }
  .cand { display: flex; align-items: center; gap: 12px; padding: 10px 12px; border: 1px solid var(--line); border-radius: var(--radius); background: var(--base); }
  .ctext { flex: 1; min-width: 0; display: flex; flex-wrap: wrap; align-items: center; gap: 2px 10px; }
  .done { display: inline-flex; align-items: center; gap: 5px; font-size: 13px; color: var(--t-green); }

  .mod { display: inline-flex; align-items: center; gap: 7px; max-width: 100%; color: var(--text); padding: 0; min-width: 0; }
  button.mod:hover b { color: var(--t-acc); }
  .mod img { width: 18px; height: 18px; border-radius: var(--radius-sm); flex: none; }
  .mod b { font-weight: 600; font-size: 14px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .mod b.small { font-size: 12.5px; }

  .foot { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 18px; padding-top: 12px; border-top: 1px solid var(--line); }
  .link { display: inline-flex; align-items: center; gap: 5px; font-size: 13px; color: var(--subtle); padding: 2px 0; border-radius: var(--radius-sm); }
  .link:hover:not(:disabled) { color: var(--text); }
  .link.end { margin-left: auto; }
  .more { margin-top: 4px; }

  /* Details. */
  .details { display: flex; flex-direction: column; gap: 22px; padding-top: 4px; }
  .details section { display: flex; flex-direction: column; gap: 10px; min-width: 0; }
  h3 { font-size: 11px; text-transform: uppercase; letter-spacing: .06em; color: var(--muted); font-weight: 600; }
  .proof { list-style: none; display: flex; flex-direction: column; gap: 10px; }
  .et { display: flex; flex-direction: column; min-width: 0; overflow-wrap: anywhere; }
  .proof li { display: flex; gap: 10px; align-items: flex-start; font-size: 13px; line-height: 1.45; }
  .mark { flex: none; width: 20px; height: 20px; margin-top: 1px; border-radius: 50%; display: inline-flex; align-items: center; justify-content: center; color: var(--ink-red); background: var(--red-dim); }
  .mark.yes { color: var(--ink-green); background: var(--green-dim); }
  .group { display: flex; flex-direction: column; gap: 6px; }
  .gl { font-size: 13px; font-weight: 600; }
  .chips { display: flex; flex-wrap: wrap; gap: 6px; }
  .kchip { display: inline-flex; align-items: center; max-width: 100%; padding: 3px 8px; border-radius: var(--radius-sm); background: var(--raise); }
  .changes { list-style: none; display: flex; flex-direction: column; }
  .changes li { display: grid; grid-template-columns: 8.5rem 22px minmax(0, 1fr) auto; align-items: center; gap: 4px 10px; padding: 7px 0; border-top: 1px solid var(--line); font-size: 13px; }
  .changes li:first-child { border-top: 0; }
  .cw { font-size: 12px; color: var(--muted); }
  .cm { width: 22px; height: 22px; border-radius: var(--radius-sm); display: inline-flex; align-items: center; justify-content: center; color: var(--ink-blue); background: var(--blue-dim); }
  .cm.ok { color: var(--ink-green); background: var(--green-dim); }
  .cm.bad { color: var(--ink-red); background: var(--red-dim); }
  .ct { min-width: 0; overflow-wrap: anywhere; }
  .code { border: 1px solid var(--line); border-radius: var(--radius); background: var(--term); overflow: hidden; padding: 6px 0; font-family: var(--mono); font-size: 12px; line-height: 18px; }
  .ln { display: flex; gap: 12px; padding: 0 12px; color: var(--subtle); }
  .no { flex: none; width: 5.5ch; text-align: right; color: var(--ink-muted); user-select: none; }
  .tx { min-width: 0; white-space: pre-wrap; overflow-wrap: anywhere; }
  .ln.names { background: color-mix(in srgb, var(--red) 12%, transparent); color: var(--text); }
  .ln.first { background: color-mix(in srgb, var(--red) 24%, transparent); color: var(--text); }
  .gapln { color: var(--muted); }
  .files { display: flex; flex-direction: column; }
  .frow { display: grid; grid-template-columns: 7.5rem minmax(0, 1fr) auto; align-items: center; gap: 6px 12px; padding: 8px 0; border-top: 1px solid var(--line); }
  .frow:first-child { border-top: 0; }
  .fl { font-size: 13px; font-weight: 600; }
  .fp { font-family: var(--mono); font-size: 12px; color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .fa { display: inline-flex; gap: 8px; flex-wrap: wrap; justify-content: flex-end; }
  /* Open and Path are one control. */
  .split { display: inline-flex; }
  .split .btn { border-radius: 0; }
  .split .btn:first-child { border-radius: var(--radius) 0 0 var(--radius); }
  .split .btn:last-child { border-radius: 0 var(--radius) var(--radius) 0; margin-left: -1px; }
  .split .btn:only-child { border-radius: var(--radius); }
  .btn.sm { min-height: 28px; font-size: 12px; padding: 3px 9px; }

  @container (max-width: 560px) {
    h2 { font-size: 18px; }
    .ico.lg { width: 48px; height: 48px; }
    .who { gap: 12px; }
    .acts .btn { flex: 1 1 auto; justify-content: center; }
    .cand { flex-wrap: wrap; }
    .ctext { flex-basis: calc(100% - 48px); }
    .cand :global(.btn) { margin-left: 48px; }
    .changes li { grid-template-columns: 22px minmax(0, 1fr) auto; }
    .changes .cw { grid-column: 1 / -1; padding-top: 2px; }
    .frow { grid-template-columns: minmax(0, 1fr); }
    .fa { justify-content: flex-start; }
    .stages { font-size: 11px; }
    .crash { padding: 14px; }
    .load { padding: 14px 12px 12px; }
    .tlabel { display: none; }
  }
</style>
