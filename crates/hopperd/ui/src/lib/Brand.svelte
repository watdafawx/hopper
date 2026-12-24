<script>
  // A site, loader or git host logo, from the same SVG files Hopper desktop
  // uses (assets/brand). Single-color: it takes the text color, or `color`.
  const FILES = import.meta.glob('../../../../../assets/brand/*.svg', { query: '?raw', import: 'default', eager: true });
  const SVG = Object.fromEntries(Object.entries(FILES).map(([p, s]) => [p.split('/').pop().replace('.svg', ''), s]));

  // A loader's own color (desktop's), darkened on a light page.
  const LOADER_COLOR = { neoforge: 'hsl(20 75% 60%)', forge: 'hsl(215 35% 65%)', fabric: 'hsl(38 45% 70%)', quilt: 'hsl(270 55% 70%)' };
  let { name, size = 13, color = '' } = $props();
  // Any case: "NeoForge", "GitHub", "curseforge".
  const svg = $derived(SVG[name?.toLowerCase()] || '');
  const own = $derived(LOADER_COLOR[name?.toLowerCase()]);
  const tint = $derived(color && color !== own ? color : own && `light-dark(color-mix(in srgb, ${own} 55%, #000), ${own})`);
</script>

{#if svg}<span class="brand" style:width="{size}px" style:height="{size}px" style:color={tint || null} aria-hidden="true">{@html svg}</span>{/if}

<style>
  .brand { display: inline-flex; flex: none; }
  .brand :global(svg) { width: 100%; height: 100%; fill: currentColor; }
</style>
