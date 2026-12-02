<script lang="ts">
  import { untrack } from "svelte";
  import { app } from "./state.svelte";
  import { t, num } from "./i18n";
  import Icon from "./Icon.svelte";

  let vw = $state(0);
  let vh = $state(0);
  let z = $state(1);
  let tx = $state(0);
  let ty = $state(0);
  let fitted = $state(true);
  let viewport: HTMLDivElement;

  const w = $derived(app.info?.w ?? 0);
  const h = $derived(app.info?.h ?? 0);
  const MARGIN = 48;

  function fit() {
    if (!w || !h || !vw || !vh) return;
    z = Math.min((vw - MARGIN * 2) / w, (vh - MARGIN * 2) / h, 16);
    tx = (vw - w * z) / 2;
    ty = (vh - h * z) / 2;
    fitted = true;
  }

  function zoomAt(nz: number, cx = vw / 2, cy = vh / 2) {
    nz = Math.min(64, Math.max(0.05, nz));
    tx = cx - ((cx - tx) * nz) / z;
    ty = cy - ((cy - ty) * nz) / z;
    z = nz;
    fitted = false;
  }

  // A new image, or a resized window while fitted, refits.
  $effect(() => {
    void app.info;
    untrack(fit);
  });
  $effect(() => {
    void vw;
    void vh;
    if (untrack(() => fitted)) untrack(fit);
  });

  // Ctrl+0 fit, Ctrl+1 actual size, Ctrl+= / Ctrl+- zoom.
  function zoomKeys(e: KeyboardEvent) {
    if (!(e.ctrlKey || e.metaKey) || e.altKey) return;
    if (e.key === "0") fit();
    else if (e.key === "1") zoomAt(1);
    else if (e.key === "=" || e.key === "+") zoomAt(z * 1.25);
    else if (e.key === "-") zoomAt(z / 1.25);
    else return;
    e.preventDefault();
  }

  function wheel(e: WheelEvent) {
    e.preventDefault();
    const r = viewport.getBoundingClientRect();
    zoomAt(z * Math.exp(-e.deltaY * 0.0015), e.clientX - r.left, e.clientY - r.top);
  }

  let pan = $state<{ x: number; y: number; tx: number; ty: number } | null>(null);
  function down(e: PointerEvent) {
    if (e.button !== 0 && e.button !== 1) return;
    pan = { x: e.clientX, y: e.clientY, tx, ty };
    viewport.setPointerCapture(e.pointerId);
  }
  function move(e: PointerEvent) {
    if (!pan) return;
    tx = pan.tx + e.clientX - pan.x;
    ty = pan.ty + e.clientY - pan.y;
    fitted = false;
  }
  const up = () => (pan = null);

  // Compare divider
  let dragSplit = false;
  function splitDown(e: PointerEvent) {
    e.stopPropagation();
    dragSplit = true;
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }
  function splitMove(e: PointerEvent) {
    if (!dragSplit) return;
    const r = viewport.getBoundingClientRect();
    app.split = Math.min(1, Math.max(0, (e.clientX - r.left - tx) / (w * z)));
  }
  function splitKey(e: KeyboardEvent) {
    const step = e.shiftKey ? 0.1 : 0.02;
    if (e.key === "ArrowLeft") app.split = Math.max(0, app.split - step);
    else if (e.key === "ArrowRight") app.split = Math.min(1, app.split + step);
    else if (e.key === "Home") app.split = 0;
    else if (e.key === "End") app.split = 1;
    else return;
    e.preventDefault();
  }

  // Colour isolation and hiding: each preview path carries its layer colour in data-c, so
  // gradient fills match too.
  const layerCss = $derived.by(() => {
    let css = "";
    if (app.hover)
      css +=
        `.vec svg [data-c]:not([data-c="${app.hover}"]){opacity:.12}` +
        `.vec svg [data-c="${app.hover}"]{stroke:var(--acc);stroke-width:1.5px;vector-effect:non-scaling-stroke}`;
    if (app.hidden.length) css += app.hidden.map((c) => `.vec svg [data-c="${c}"]`).join(",") + "{visibility:hidden}";
    return css;
  });

  // Applied through the CSS object model: the app's content policy refuses injected <style> tags.
  const sheet = new CSSStyleSheet();
  $effect(() => {
    document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
    return () => (document.adoptedStyleSheets = document.adoptedStyleSheets.filter((s) => s !== sheet));
  });
  $effect(() => sheet.replaceSync(layerCss));

  const view = $derived(app.view);
  const showSrc = $derived(view === "original" || view === "compare" || view === "outlines");
  const showVec = $derived(app.result && view !== "original");
  const pixelated = $derived(z >= 3);
</script>

<svelte:window onkeydown={zoomKeys} />

<div
  class="viewport"
  class:panning={!!pan}
  bind:this={viewport}
  bind:clientWidth={vw}
  bind:clientHeight={vh}
  onwheel={wheel}
  onpointerdown={down}
  onpointermove={move}
  onpointerup={up}
  onpointercancel={up}
  ondblclick={fit}
  role="presentation">
  {#if app.busy}<div class="progress" aria-hidden="true"></div>{/if}

  <div
    class="page"
    class:alpha={app.info?.hasAlpha}
    style:left="{tx}px"
    style:top="{ty}px"
    style:width="{w * z}px"
    style:height="{h * z}px">
    {#if showSrc && app.srcUrl}
      <img
        src={app.srcUrl}
        alt=""
        class:pixelated
        class:ghost={view === "outlines"}
        style:clip-path={view === "compare" && app.result ? `inset(0 ${100 - app.split * 100}% 0 0)` : undefined}
        draggable="false" />
    {/if}
    {#if showVec && app.result}
      <div
        class="vec"
        class:outlines={view === "outlines"}
        style:clip-path={view === "compare" ? `inset(0 0 0 ${app.split * 100}%)` : undefined}>
        {@html app.result.svg}
      </div>
    {/if}
  </div>

  {#if view === "compare" && app.result}
    <div
      class="split"
      style:left="{tx + app.split * w * z}px"
      style:top="{Math.max(0, ty)}px"
      style:height="{Math.min(vh, ty + h * z) - Math.max(0, ty)}px">
      <button
        class="knob"
        role="slider"
        aria-label={t.compareHandle}
        aria-valuemin="0"
        aria-valuemax="100"
        aria-valuenow={Math.round(app.split * 100)}
        onpointerdown={splitDown}
        onpointermove={splitMove}
        onpointerup={() => (dragSplit = false)}
        onkeydown={splitKey}>
        <Icon name="arrows" size={14} />
      </button>
    </div>
    <span class="tag" style:left="{Math.max(8, tx + 8)}px" style:top="{Math.max(8, ty + 8)}px">{t.viewOriginal}</span>
    <span class="tag" style:right="{Math.max(8, vw - tx - w * z + 8)}px" style:top="{Math.max(8, ty + 8)}px">{t.viewVector}</span>
  {/if}

  <div class="zoom" role="group" aria-label="Zoom" onpointerdown={(e) => e.stopPropagation()}>
    <button class="btn ghost icon-only" title="{t.zoomOut} (Ctrl+−)" aria-label={t.zoomOut} onclick={() => zoomAt(z / 1.25)}><Icon name="minus" /></button>
    <button class="btn ghost" class:on={fitted} title="{t.zoomFit} (Ctrl+0)" onclick={fit}>{t.zoomFit}</button>
    <button class="btn ghost tnum" title="{t.zoomActual} (Ctrl+1)" onclick={() => zoomAt(1)}>{num(Math.round(z * 100))} %</button>
    <button class="btn ghost icon-only" title="{t.zoomIn} (Ctrl+=)" aria-label={t.zoomIn} onclick={() => zoomAt(z * 1.25)}><Icon name="plus" /></button>
  </div>
</div>

<style>
  .viewport {
    position: relative;
    overflow: hidden;
    background: var(--bg);
    cursor: grab;
    touch-action: none;
  }
  .viewport.panning {
    cursor: grabbing;
  }
  .progress {
    position: absolute;
    left: 0;
    right: 0;
    top: 0;
    height: 2px;
    z-index: 3;
    background: linear-gradient(90deg, transparent, var(--acc), transparent);
    background-size: 40% 100%;
    background-repeat: no-repeat;
    animation: sweep 1.1s cubic-bezier(0.4, 0, 0.2, 1) infinite;
  }
  @keyframes sweep {
    from {
      background-position: -40% 0;
    }
    to {
      background-position: 140% 0;
    }
  }
  .page {
    position: absolute;
    box-shadow: var(--page-shadow);
    background: #fff;
  }
  .page.alpha {
    background-color: var(--checker-a);
    background-image: conic-gradient(var(--checker-b) 25%, transparent 0 50%, var(--checker-b) 0 75%, transparent 0);
    background-size: 16px 16px;
  }
  .page img,
  .vec {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
  }
  .page img.pixelated {
    image-rendering: pixelated;
  }
  .page img.ghost {
    opacity: 0.22;
  }
  .vec :global(svg) {
    display: block;
    width: 100%;
    height: 100%;
  }
  .vec :global(svg > *) {
    transition: opacity 0.12s ease-out;
  }
  .vec.outlines :global(svg path) {
    fill: none !important;
    stroke: var(--outline) !important;
    stroke-width: 1px !important;
    vector-effect: non-scaling-stroke;
  }
  .split {
    position: absolute;
    width: 0;
    z-index: 2;
  }
  .split::before {
    content: "";
    position: absolute;
    top: 0;
    bottom: 0;
    left: -1px;
    width: 2px;
    background: #fff;
    box-shadow: 0 0 0 1px rgba(0, 0, 0, 0.3);
  }
  .knob {
    position: absolute;
    top: 50%;
    left: -15px;
    width: 30px;
    height: 30px;
    margin-top: -15px;
    border-radius: 50%;
    background: #fff;
    color: #333;
    box-shadow: 0 2px 8px rgba(0, 0, 0, 0.4);
    display: grid;
    place-items: center;
    cursor: ew-resize;
    touch-action: none;
  }
  .tag {
    position: absolute;
    z-index: 2;
    font-size: 11px;
    font-weight: 600;
    padding: 2px 8px;
    border-radius: 4px;
    background: rgba(0, 0, 0, 0.6);
    color: #fff;
    pointer-events: none;
  }
  .zoom {
    position: absolute;
    left: 14px;
    bottom: 14px;
    z-index: 2;
    display: flex;
    gap: 2px;
    padding: 2px;
    background: var(--panel);
    border: 1px solid var(--line);
    border-radius: 9px;
    box-shadow: 0 6px 18px -8px rgba(0, 0, 0, 0.5);
    cursor: default;
  }
  .zoom .btn {
    height: 26px;
    color: var(--dim);
  }
  .zoom .btn.on {
    background: var(--hover);
    color: var(--text);
  }
  .zoom .btn.icon-only {
    width: 26px;
  }
</style>
