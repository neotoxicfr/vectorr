<script lang="ts" module>
  // Hand-drawn 24px stroke icons, one weight for the whole app.
  const P: Record<string, string> = {
    open: "M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z",
    paste: "M9 4h6v3H9zM8 5H6a1 1 0 0 0-1 1v14a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V6a1 1 0 0 0-1-1h-2",
    copy: "M9 9h11v11H9zM5 15H4V4h11v1",
    export: "M12 3v12M7 10l5 5 5-5M4 20h16",
    eye: "M2 12s3.6-7 10-7 10 7 10 7-3.6 7-10 7S2 12 2 12zM12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6z",
    eyeOff: "M3 3l18 18M10.6 5.1A10.7 10.7 0 0 1 12 5c6.4 0 10 7 10 7a17 17 0 0 1-3.2 4.1M6.6 6.6A17 17 0 0 0 2 12s3.6 7 10 7a10 10 0 0 0 5.4-1.6M9.9 9.9a3 3 0 0 0 4.2 4.2",
    minus: "M5 12h14",
    plus: "M12 5v14M5 12h14",
    arrows: "M9 7l-5 5 5 5M15 7l5 5-5 5",
    reset: "M4 4v6h6M4.6 15a8 8 0 1 0 1.9-8.3L4 10",
    close: "M6 6l12 12M18 6L6 18",
    image: "M4 5h16v14H4zM4 16l4.5-4.5L13 16l2.5-2.5L20 18M15 9.5a1.5 1.5 0 1 0 0-.1",
    x: "M8 8l8 8M16 8l-8 8",
  };
  export type IconName = keyof typeof P;
</script>

<script lang="ts">
  let { name, size = 16 }: { name: IconName; size?: number } = $props();
</script>

<svg class="icon" width={size} height={size} viewBox="0 0 24 24" aria-hidden="true"><path d={P[name]} /></svg>

<style>
  .icon {
    flex: none;
    fill: none;
    stroke: currentColor;
    stroke-width: 1.7;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
</style>
