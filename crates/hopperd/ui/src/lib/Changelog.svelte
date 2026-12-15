<script>
  // A changelog or release notes, one look everywhere (as in Hopper
  // desktop): body text with headings only a step above it, so a
  // CurseForge `<h2>` and a GitHub `##` read the same. Takes markdown
  // (Versions, Review, release notes) or hopper-core's parsed blocks
  // (Browse). Shortcodes like `:sparkles:` arrive as emoji from the server.
  import BrowseRich from '../BrowseRich.svelte';
  import { md } from './md.js';
  let { markdown = null, blocks = null, empty = 'No changelog for this version.' } = $props();
</script>

{#if blocks}<BrowseRich {blocks} {empty} compact />
{:else if markdown?.trim()}<div class="changelog">{@html md(markdown)}</div>
{:else}<div class="empty muted">{empty}</div>{/if}

<style>
  .empty { font-size: 13px; line-height: 1.6; }
  .changelog { color: var(--text); font-size: 13px; line-height: 1.6; overflow-wrap: anywhere; }
  .changelog :global(p) { margin: 0 0 8px; }
  .changelog :global(:is(h1, h2, h3, h4, h5, h6)) { color: var(--text); font-weight: 650; font-size: 13px; margin: 10px 0 4px; }
  .changelog :global(h3) { font-size: 14px; }
  .changelog :global(:is(h1, h2, h3, h4, h5, h6):first-child) { margin-top: 0; }
  .changelog :global(ul) { margin: 2px 0 8px; padding-left: 18px; }
  .changelog :global(li) { margin: 2px 0; }
  .changelog :global(a) { color: var(--t-blue); }
  .changelog :global(b) { font-weight: 650; color: var(--text); }
  .changelog :global(code) { font: 12px var(--mono); background: var(--raise); padding: 0 5px; border-radius: var(--radius-sm); }
  .changelog :global(pre) { margin: 0 0 8px; padding: 8px 10px; overflow-x: auto; background: var(--raise); border-radius: var(--radius-sm); }
  .changelog :global(pre code) { padding: 0; background: none; }
  .changelog :global(blockquote) { margin: 0 0 8px; padding-left: 10px; border-left: 3px solid var(--line); color: var(--muted); }
  .changelog :global(hr) { border: 0; border-top: 1px solid var(--line); margin: 10px 0; }
  .changelog :global(table) { border-collapse: collapse; margin: 0 0 8px; }
  .changelog :global(:is(th, td)) { border: 1px solid var(--line); padding: 3px 8px; text-align: left; vertical-align: top; }
  .changelog :global(th) { font-weight: 650; background: var(--raise); }
  .changelog :global(img) { max-width: 100%; }
  .changelog > :global(:last-child) { margin-bottom: 0; }
</style>
