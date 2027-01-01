<script>
  // A start or stop under way, as the second line of a server's header: what it is doing, a bar
  // over the rest of the line, and the time. It takes the place of the facts, so nothing moves
  // (desktop's server_progress.rs). The server list and the Overview cards have Progress.svelte.
  import { progressSteps } from './lib/format.js';

  /** line: progressLine() of the server. */
  let { server, line } = $props();
</script>

<div class="line" title={progressSteps(server.progress) || undefined}>
  <span class="what">{line.text}</span>
  <div class="bar {line.tone}" role="progressbar" aria-valuenow={line.percent} aria-valuemin="0" aria-valuemax="100" aria-label={line.text}><i style:width="{line.percent}%"></i></div>
  {#if line.time}<span class="time">{line.time}</span>{/if}
</div>

<style>
  .line { display: flex; align-items: center; gap: 12px; width: 100%; min-width: 0; }
  .what { flex: 0 1 auto; min-width: 6em; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--text); }
  .time { flex: none; color: var(--muted); white-space: nowrap; }
  .bar { flex: 1; min-width: 80px; height: 8px; background: color-mix(in srgb, var(--text) 14%, transparent); }
  .bar.start i { background: var(--blue); }
  .bar.stop i { background: var(--gold); }
  .bar.bad i { background: var(--red); }
</style>
