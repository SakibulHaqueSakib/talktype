<!-- The TalkType keycap mark [▮▮▍] (plan-ui §3.3): two stepped bars turning into a caret. -->
<script lang="ts">
  let { size = 28 }: { size?: number } = $props();
</script>

<svg width={size} height={size} viewBox="0 0 100 100" aria-hidden="true" focusable="false">
  <rect x="6" y="9" width="88" height="84" rx="15" fill="var(--color-bevel-keycap)" />
  <rect x="6" y="6" width="88" height="84" rx="15" fill="var(--color-bg-surface)" stroke="var(--color-text-primary)" stroke-width="4" />
  <rect x="24" y="36" width="10" height="28" rx="5" fill="var(--color-text-primary)" />
  <rect x="40" y="26" width="10" height="48" rx="5" fill="var(--color-text-primary)" />
  <rect x="62" y="22" width="8" height="56" rx="4" fill="var(--color-accent-record)" />
</svg>
