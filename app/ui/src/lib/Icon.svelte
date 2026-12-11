<script lang="ts">
  import { icons, type IconName } from "./icons";
  let { name, size = 20, spin = false }: { name: IconName; size?: number; spin?: boolean } = $props();
</script>

<span class="icon" class:spinner={spin} style:width="{size}px" style:height="{size}px" aria-hidden="true">{@html icons[name]}</span>
