<script>
  // The title bar's Tasks button and its popover, like Hopper desktop's
  // (src/gpui/tasks.rs): the panel's background jobs (pack updates,
  // comparisons) with a spinner, a bar, Cancel while one runs and Dismiss
  // after. Owner only: the list names servers others may not see.
  import { onMount, onDestroy } from 'svelte';
  import { ListChecks, CircleCheck, CircleX, Copy, TriangleAlert, ChevronDown, ChevronUp, ExternalLink } from '@lucide/svelte';
  import { api, post } from './lib/api.js';
  import { say } from './lib/toast.svelte.js';
  import { plainError } from './lib/plainError.js';
  import ProjectPeek from './lib/ProjectPeek.svelte';

  let jobs = $state([]);
  // The CurseForge project of the website-only mod whose name was clicked,
  // open in the side panel (like a mod name anywhere else in the panel).
  let peek = $state(null);
  // Tasks whose list of website-only mods is open.
  let listOpen = $state({});
  // A task's own line under its title: what it's on while it runs, and how
  // far a stopped or partly failed one got when it ends.
  function line(j) {
    const own = j.error ? plainError(j.error) : j.detail;
    if (!j.done || !j.summary) return own;
    return j.cancelled || !own ? j.summary : `${own} · ${j.summary}`;
  }
  // Each page in a new tab (the panel has no download window); a browser
  // may let only the first through, so the names in the list are links too.
  function openPages(j) {
    for (const w of j.web.items) if (w.state !== 'added') window.open(w.url, '_blank', 'noopener');
  }
  let open = $state(false);
  let gone = $state(false);
  let wrap = $state();
  let timer;
  let dead = false;

  const running = $derived(jobs.filter((j) => !j.done).length);
  const failed = $derived(jobs.filter((j) => j.done && j.error && !j.cancelled).length);

  async function load() {
    try {
      jobs = await api('/jobs', { home: true });
    } catch (e) {
      // An older panel, or not the owner: no task list.
      if (e.status === 404 || e.status === 403) gone = true;
    }
  }

  // Every second while open or something runs, else every few seconds for
  // the button's spinner; nothing while the tab is hidden (it looks again
  // when it shows).
  function schedule() {
    clearTimeout(timer);
    if (dead || gone || document.hidden) return;
    timer = setTimeout(async () => {
      await load();
      schedule();
    }, open || running ? 1000 : 5000);
  }

  function visible() {
    if (document.hidden) clearTimeout(timer);
    else load().then(schedule);
  }

  async function act(j) {
    try {
      if (j.done) await post(`/jobs/${j.id}/dismiss`, {}, { home: true });
      else await post(`/jobs/${j.id}/cancel`, {}, { home: true });
      load();
    } catch (e) {
      say(e.message, true);
    }
  }

  async function clearFinished() {
    try {
      await post('/jobs/clear-finished', {}, { home: true });
      await load();
    } catch (e) {
      say(e.message, true);
    }
  }

  async function copy(j) {
    try {
      await navigator.clipboard.writeText(`${j.title}: ${j.error}`);
      say('Copied.');
    } catch {
      say("Can't copy here.", true);
    }
  }

  function outside(e) {
    if (open && wrap && !wrap.contains(e.target)) open = false;
  }

  function esc(e) {
    if (open && e.key === 'Escape') {
      open = false;
      wrap?.querySelector('.tb')?.focus();
    }
  }

  function toggle() {
    open = !open;
    if (open) load().then(schedule);
  }

  onMount(() => {
    load().then(schedule);
    addEventListener('pointerdown', outside);
    addEventListener('keydown', esc);
    document.addEventListener('visibilitychange', visible);
  });
  onDestroy(() => {
    dead = true;
    clearTimeout(timer);
    removeEventListener('pointerdown', outside);
    removeEventListener('keydown', esc);
    document.removeEventListener('visibilitychange', visible);
  });
</script>

{#if !gone}
  <div class="wrap" bind:this={wrap}>
    <button class="btn ghost sm tb" class:on={open} title="Tasks" aria-expanded={open} onclick={toggle}>
      {#if running}<span class="spinner acc"></span>{:else if failed}<CircleX size={14} color="var(--red-text)" />{:else}<ListChecks size={14} />{/if}
      {#if running}<span>{running}</span>{/if}
    </button>
    {#if open}
      <div class="pop popover">
        <div class="ph"><b>Tasks</b><span class="sp"></span>
          {#if jobs.some((j) => j.done)}<button class="btn ghost sm" onclick={clearFinished}>Clear finished</button>{/if}
        </div>
        <div class="items">
          {#each [...jobs].reverse() as j (j.id)}
            <div class="job">
              <div class="row top">
                <span class="st">
                  {#if !j.done}<span class="spinner acc"></span>{:else if j.cancelled}<CircleX size={15} color="var(--muted)" />{:else if j.error}<CircleX size={15} color="var(--red-text)" />{:else}<CircleCheck size={15} color="var(--green)" />{/if}
                </span>
                <div class="txt">
                  <div class="t">{j.title}</div>
                  {#if j.done || !j.overall}<div class="d" class:bad={j.error && !j.cancelled}>{line(j)}</div>{/if}
                </div>
                {#if j.done && j.error && !j.cancelled}<button class="btn ghost sm" onclick={() => copy(j)}><Copy size={12} />Copy details</button>{/if}
                <button class="btn ghost sm" title={j.done ? 'Remove from the list' : 'Stops at the next safe point'} onclick={() => act(j)}>{j.done ? 'Dismiss' : 'Cancel'}</button>
              </div>
              {#if !j.done && j.overall}
                <!-- Many files: how many, one bar for all of them, then the file it's on. -->
                <div class="cnt pb"><b>{j.overall.line}</b>
                  <span class="ex">{#each j.overall.extras as e (e)}<span class:bad={e.endsWith('failed')} class:wn={!e.endsWith('failed')}>{e}</span>{/each}</span>
                </div>
                <div class="bar pb"><i style:width="{(j.progress ?? 0) * 100}%"></i></div>
                <div class="file pb"><span>{j.detail}</span>{#if j.overall.bytes}<span>{j.overall.bytes}</span>{/if}</div>
                {#if j.file_progress != null}<div class="thin pb"><i style:width="{j.file_progress * 100}%"></i></div>{/if}
              {:else if !j.done}
                <div class="bar pb" class:busy={j.progress == null}><i style:width="{(j.progress ?? 0) * 100}%"></i></div>
              {/if}
              {#if j.web}
                <!-- One warning for all the files only the CurseForge website gives. -->
                <div class="web pb">
                  <div class="wt"><TriangleAlert size={13} />{j.web.title}</div>
                  <div class="wa">
                    <button class="btn ghost sm" onclick={() => (listOpen[j.id] = !listOpen[j.id])} aria-expanded={!!listOpen[j.id]}>
                      {#if listOpen[j.id]}<ChevronUp size={12} />Hide the list{:else}<ChevronDown size={12} />Show the list{/if}
                    </button>
                    <span class="sp"></span>
                    <button class="btn sm" onclick={() => openPages(j)}><ExternalLink size={12} />Open the pages</button>
                  </div>
                  {#if listOpen[j.id]}
                    <ul class="wn-list">
                      {#each j.web.items as w (w.url)}
                        <li>
                          {#if w.project && w.project !== '0'}
                            <button class="mn" title="Open {w.name}" onclick={() => (peek = w.project)}>{#if w.icon}<img src={w.icon} alt="" width="16" height="16" loading="lazy" />{:else}<span class="ph"></span>{/if}<span class="ell">{w.name}</span></button>
                          {:else}
                            <a class="mn" href={w.url} target="_blank" rel="noopener noreferrer">{#if w.icon}<img src={w.icon} alt="" width="16" height="16" loading="lazy" />{:else}<span class="ph"></span>{/if}<span class="ell">{w.name}</span></a>
                          {/if}<em class:ok={w.state === 'added'} class:bad={w.state === 'failed'}>{w.state === 'added' ? 'added' : w.state === 'failed' ? "didn't come" : 'waiting'}</em></li>
                      {/each}
                    </ul>
                  {/if}
                </div>
              {/if}
              {#each j.notes || [] as n, i (i)}<div class="note">{n}</div>{/each}
            </div>
          {:else}
            <div class="none">Nothing running. Pack updates and installs show up here.</div>
          {/each}
        </div>
      </div>
    {/if}
    {#if peek}<div class="tpeek"><ProjectPeek source="curseforge" id={peek} onClose={() => (peek = null)} /></div>{/if}
  </div>
{/if}

<style>
  .wrap { position: relative; }
  .tb { gap: 5px; }
  .acc { color: var(--t-acc); }
  .pop { position: absolute; right: 0; top: calc(100% + 6px); width: min(400px, calc(100vw - 32px)); z-index: 65; }
  /* Narrow window: the button sits mid-bar, so a popover hanging from it
     would run off the left edge. Pin it to the window instead. */
  @media (max-width: 560px) { .pop { position: fixed; top: 48px; right: 16px; } }
  .ph { display: flex; align-items: center; padding: 12px 16px 6px; }
  .ph b { font-size: 13px; font-weight: 600; }
  .items { max-height: min(26rem, calc(100vh - 120px)); overflow: auto; padding: 0 16px 12px; }
  .job { display: flex; flex-direction: column; gap: 4px; padding: 6px 0; }
  .top { gap: 12px; }
  .st { flex: none; display: grid; place-items: center; width: 16px; }
  .txt { flex: 1; min-width: 0; }
  .t { font-weight: 500; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .d { font-size: 11px; color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .d.bad { color: var(--red-text); }
  .pb { margin-left: 28px; }
  /* The count, the file under the bar and the file's own thin bar: numbers
     are tabular and the right side is anchored right, so growing from 9 to
     10 to 100 moves nothing. */
  .cnt { display: flex; align-items: baseline; gap: 8px; font-size: 11.5px; white-space: nowrap; font-variant-numeric: tabular-nums; }
  .cnt b { font-weight: 600; flex: none; }
  .ex { margin-left: auto; display: flex; gap: 8px; min-width: 0; overflow: hidden; }
  .ex .bad { color: var(--red-text); } .ex .wn { color: var(--t-gold); }
  .file { display: flex; gap: 8px; font-size: 11px; color: var(--muted); white-space: nowrap; font-variant-numeric: tabular-nums; }
  .file span:first-child { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .file span + span { flex: none; }
  .thin { height: 2px; border-radius: 1px; background: var(--line); overflow: hidden; }
  .thin i { display: block; height: 100%; background: color-mix(in srgb, var(--muted) 70%, transparent); transition: width .4s; }
  .web { border: 1px solid color-mix(in srgb, var(--t-gold) 45%, transparent); background: color-mix(in srgb, var(--t-gold) 10%, transparent); border-radius: var(--radius); padding: 6px 8px; font-size: 11.5px; }
  .wt { display: flex; gap: 6px; align-items: flex-start; }
  .wt :global(svg) { flex: none; margin-top: 1px; color: var(--t-gold); }
  .wa { display: flex; align-items: center; gap: 6px; margin-top: 4px; white-space: nowrap; }
  .wa .sp { flex: 1; }
  .wn-list { list-style: none; margin: 4px 0 0 18px; padding: 0; max-height: 8rem; overflow: auto; }
  .wn-list li { display: flex; gap: 8px; padding: 1px 0; }
  .mn { flex: 1; min-width: 0; display: flex; align-items: center; gap: 6px; padding: 0; border: 0; background: none; font: inherit; text-align: left; color: var(--text); text-decoration: none; cursor: pointer; }
  .mn:hover .ell { color: var(--t-acc); }
  .mn img, .mn .ph { flex: none; width: 16px; height: 16px; border-radius: 3px; }
  .mn .ph { background: var(--line); }
  .ell { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .tpeek { position: fixed; right: 12px; top: 64px; bottom: 12px; z-index: 66; width: min(400px, calc(100vw - 24px)); display: flex; }
  .tpeek :global(.peek) { position: static; max-height: none; flex: 1; box-shadow: 0 20px 60px #000c; }
  .wn-list em { flex: none; font-style: normal; color: var(--muted); }
  .wn-list em.ok { color: var(--t-green); } .wn-list em.bad { color: var(--red-text); }
  .note { margin-left: 28px; font-size: 11.5px; color: var(--t-gold); }
  .none { padding: 24px 0; text-align: center; color: var(--muted); font-size: 12px; }
</style>
