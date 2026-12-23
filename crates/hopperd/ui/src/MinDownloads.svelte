<script>
  // Browse's "Min downloads" slider, desktop's twin: a dot per step (the
  // small ones are the halves), the whole steps named underneath.
  import { MIN_DOWNLOADS, minLabel } from './lib/browse.js';

  let { value = 0, onpick } = $props();
  const last = MIN_DOWNLOADS.length - 1;
  const step = $derived(Math.max(0, MIN_DOWNLOADS.indexOf(value)));
  // Follows the drag; the list reloads on release.
  let at = $state(0);
  $effect(() => {
    at = step;
  });
  const label = (i) => (i ? `${minLabel(MIN_DOWNLOADS[i])}+` : 'Any');
</script>

<div class="head"><span class="lbl">Min downloads</span><b class:set={at > 0}>{label(at)}</b></div>
<div class="wrap" style:--at={at / last}>
  <div class="track">
    <div class="bar"><div class="fill"></div></div>
    {#each MIN_DOWNLOADS as n, i (n)}
      <span class="dot" class:half={i % 2} class:on={i <= at} style:left="{(i / last) * 100}%" ></span>
    {/each}
    <input type="range" min="0" max={last} step="1" bind:value={at} onchange={() => onpick(MIN_DOWNLOADS[at])} aria-label="Minimum downloads" aria-valuetext={label(at)} />
    <span class="thumb"></span>
  </div>
  <div class="names">
    {#each MIN_DOWNLOADS as n, i (n)}
      {#if i % 2 === 0}<span class:first={i === 0} class:end={i === last} style:left={i && i < last ? `${(i / last) * 100}%` : null}>{minLabel(n)}</span>{/if}
    {/each}
  </div>
</div>

<style>
  .head { display: flex; justify-content: space-between; align-items: baseline; margin-top: 8px; font-size: 12px; }
  .head b.set { color: var(--t-acc); }
  .wrap { padding: 0 8px; }
  .track { position: relative; height: 20px; }
  .bar { position: absolute; left: 0; right: 0; top: 8px; height: 4px; border-radius: 2px; background: var(--line2); overflow: hidden; }
  .fill { width: calc(var(--at) * 100%); height: 100%; background: var(--acc); }
  .dot { position: absolute; top: 7px; width: 6px; height: 6px; margin-left: -3px; border-radius: 50%; background: var(--muted); pointer-events: none; }
  .dot.half { top: 8px; width: 4px; height: 4px; margin-left: -2px; }
  .dot.on { background: color-mix(in srgb, var(--acc) 40%, #fff); }
  /* The native control takes the drag and keys; the thumb is drawn here. */
  input { position: absolute; left: -8px; top: 0; width: calc(100% + 16px); height: 20px; margin: 0; opacity: 0; cursor: pointer; }
  .thumb { position: absolute; top: 2px; left: calc(var(--at) * 100%); width: 16px; height: 16px; margin-left: -8px; border-radius: 50%; background: var(--acc); border: 2px solid var(--bg); pointer-events: none; }
  input:focus-visible + .thumb { box-shadow: 0 0 0 3px var(--acc-dim), 0 0 0 1px var(--acc); }
  .names { position: relative; height: 16px; font-size: 11px; color: var(--muted); }
  .names span { position: absolute; top: 0; transform: translateX(-50%); white-space: nowrap; }
  .names .first { left: -8px; transform: none; }
  .names .end { right: -8px; transform: none; }
</style>
