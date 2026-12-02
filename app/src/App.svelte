<script lang="ts">
  import { onMount } from "svelte";
  import { app, type View } from "./lib/state.svelte";
  import { backend } from "./lib/backend";
  import { t } from "./lib/i18n";
  import TopBar from "./lib/TopBar.svelte";
  import Canvas from "./lib/Canvas.svelte";
  import Inspector from "./lib/Inspector.svelte";
  import StatusBar from "./lib/StatusBar.svelte";
  import ExportPanel from "./lib/ExportPanel.svelte";
  import DropZone from "./lib/DropZone.svelte";
  import Icon from "./lib/Icon.svelte";

  onMount(() => {
    const off = backend.onDrop(
      (over) => (app.dragging = over),
      (p) => app.opened(p),
    );
    return () => void off.then((f) => f());
  });

  const VIEWS: Record<string, View> = { "1": "original", "2": "vector", "3": "outlines", "4": "compare" };

  function keys(e: KeyboardEvent) {
    const typing = (e.target as HTMLElement).closest("input, textarea, [contenteditable]");
    const ctrl = e.ctrlKey || e.metaKey;
    const k = e.key.toLowerCase();
    if (ctrl && k === "o") app.open();
    else if (ctrl && k === "v" && !typing) app.paste();
    else if (ctrl && k === "e" && app.result) app.exportOpen = !app.exportOpen;
    else if (ctrl && e.shiftKey && k === "c") app.copy();
    else if (e.key === "Escape" && app.exportOpen) app.exportOpen = false;
    else if (!ctrl && !typing && app.info && VIEWS[e.key]) app.view = VIEWS[e.key];
    else return;
    e.preventDefault();
  }

  function outside(e: PointerEvent) {
    if (app.exportOpen && !(e.target as HTMLElement).closest("#export-panel, [aria-controls='export-panel']")) app.exportOpen = false;
  }
</script>

<svelte:window onkeydown={keys} onpointerdown={outside} />

<div class="shell">
  <TopBar />
  {#if app.info}
    <Canvas />
  {:else}
    <DropZone />
  {/if}
  <Inspector />
  <StatusBar />
  {#if app.exportOpen}<ExportPanel />{/if}
  {#if app.info && app.dragging}<div class="dropveil" aria-hidden="true">{t.dropRelease}</div>{/if}
  <div class="toast-slot" aria-live="polite">
    {#if app.message}
      <div class="toast" class:error={app.message.error} role={app.message.error ? "alert" : "status"}>
        <span>{app.message.text}</span>
        <button class="btn ghost icon-only" aria-label={t.close} onclick={() => (app.message = null)}><Icon name="close" size={14} /></button>
      </div>
    {/if}
  </div>
</div>

<style>
  .shell {
    position: relative;
    height: 100%;
    display: grid;
    grid-template-columns: minmax(0, 1fr) 324px;
    grid-template-rows: 46px minmax(0, 1fr) 30px;
  }
  .shell > :global(.inspector) {
    grid-row: 2 / 4;
    grid-column: 2;
  }
  .shell > :global(.status) {
    grid-column: 1;
  }
  .dropveil {
    position: absolute;
    inset: 46px 324px 30px 0;
    z-index: 10;
    display: grid;
    place-items: center;
    font-size: 18px;
    font-weight: 600;
    color: var(--text);
    background: color-mix(in srgb, var(--bg) 70%, transparent);
    outline: 2px dashed var(--acc);
    outline-offset: -12px;
    pointer-events: none;
  }
  .toast-slot {
    position: absolute;
    left: calc((100% - 324px) / 2);
    bottom: 46px;
    transform: translateX(-50%);
    z-index: 30;
  }
  .toast {
    display: flex;
    align-items: center;
    gap: 10px;
    max-width: 560px;
    padding: 6px 6px 6px 14px;
    border-radius: 10px;
    background: var(--panel);
    box-shadow: var(--pop-shadow);
    animation: rise 0.2s cubic-bezier(0.2, 0.9, 0.3, 1);
  }
  .toast.error {
    background: var(--err-bg);
    color: var(--err);
  }
  .toast span {
    overflow-wrap: anywhere;
  }
  @keyframes rise {
    from {
      opacity: 0;
      transform: translateY(8px);
    }
  }
</style>
