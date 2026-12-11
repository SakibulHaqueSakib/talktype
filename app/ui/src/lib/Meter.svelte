<!-- Segmented VU meter: transform-only updates at the event rate (plan-ui §3.4). Reduced motion: two states. -->
<script lang="ts">
  let { level = 0, bars = 5 }: { level?: number; bars?: number } = $props();
  const scale = (i: number) => Math.min(1, Math.max(0.2, (level - (i / bars) * 0.55) / 0.45));
  const speech = $derived(level > 0.12);
</script>

<span class="meter" role="img" aria-label={speech ? "Speech detected" : "Quiet"} data-speech={speech}>
  {#each Array(bars) as _, i}
    <i style:transform="scaleY({scale(i)})"></i>
  {/each}
</span>

<style>
  .meter { display: inline-flex; align-items: center; gap: 3px; height: 20px; flex: none; }
  i { display: block; width: 4px; height: 20px; border-radius: var(--radius-2xs); background: currentColor; transform-origin: center; }
  @media (prefers-reduced-motion: reduce) {
    i { transform: scaleY(0.35) !important; opacity: 0.45; }
    .meter[data-speech="true"] i { transform: scaleY(1) !important; opacity: 1; }
  }
</style>
