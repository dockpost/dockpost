<script lang="ts">
  import { GLYPHS, ICONS, type IconName } from "./icons";

  let { name, size = 16 }: { name: IconName | keyof typeof GLYPHS; size?: number } = $props();
</script>

<svg
  width={size}
  height={size}
  viewBox="0 0 24 24"
  fill="none"
  stroke="currentColor"
  stroke-width="1.8"
  stroke-linecap="round"
  stroke-linejoin="round"
  aria-hidden="true"
>
  <path d={name in ICONS ? ICONS[name as IconName] : GLYPHS[name as keyof typeof GLYPHS]} />
</svg>
