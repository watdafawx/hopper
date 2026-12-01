<script>
  // The one line a page shows a viewer, so its off buttons aren't a puzzle.
  import { lookOnly } from './lib/me.svelte.js';
</script>

{#if lookOnly()}<div class="small muted note">View only: your account can look at this page but not change anything.</div>{/if}

<style>
  .note { margin-bottom: 8px; }
</style>
