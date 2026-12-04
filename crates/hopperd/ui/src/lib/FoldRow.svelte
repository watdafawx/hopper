<script>
  // The row that opens and closes a long changelog in a list of versions, as
  // Hopper desktop's `fold_row`: "Show changelog · 60 lines" / "Hide
  // changelog" on a folded card, "Show all 60 lines" / "Show fewer lines"
  // under a preview. Wording and rules: lib/changelogTrim.js.
  import { ChevronRight, ChevronDown } from '@lucide/svelte';
  import { foldLabel } from './changelogTrim.js';
  let { mode, open, lines, onclick } = $props();
</script>

<button class="row fold small muted" aria-expanded={open} {onclick}>{#if open}<ChevronDown size={13} />{:else}<ChevronRight size={13} />{/if}{foldLabel(mode, open, lines)}</button>

<style>
  .fold { gap: 6px; text-align: left; font-size: 12.5px; }
</style>
