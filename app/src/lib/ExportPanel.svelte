<script lang="ts">
  import { app } from "./state.svelte";
  import { t } from "./i18n";
  import type { Format } from "./backend";
  import Seg from "./Seg.svelte";
  import Switch from "./Switch.svelte";
  import Icon from "./Icon.svelte";

  const groups: { title: string; items: { f: Format; label: string }[] }[] = [
    {
      title: t.formatsDesign,
      items: [
        { f: "svg", label: t.fmt_svg },
        { f: "svg-compact", label: t.fmt_svgCompact },
        { f: "pdf", label: t.fmt_pdf },
        { f: "ai", label: t.fmt_ai },
        { f: "eps", label: t.fmt_eps },
        { f: "emf", label: t.fmt_emf },
      ],
    },
    {
      title: t.formatsCut,
      items: [
        { f: "dxf", label: t.fmt_dxf },
        { f: "dxf-lines", label: t.fmt_dxfLines },
        { f: "hpgl", label: t.fmt_hpgl },
        { f: "gcode", label: t.fmt_gcode },
      ],
    },
    {
      title: t.formatsImage,
      items: [
        { f: "png", label: t.fmt_png },
        { f: "jpg", label: t.fmt_jpg },
        { f: "webp", label: t.fmt_webp },
        { f: "tiff", label: t.fmt_tiff },
        { f: "bmp", label: t.fmt_bmp },
      ],
    },
  ];
  const raster = new Set<Format>(["png", "jpg", "webp", "tiff", "bmp"]);
  const opaque = new Set<Format>(["jpg", "bmp"]);
  const o = $derived(app.exportOpts);
  const isRaster = $derived(raster.has(o.format));
  const scales = ["1", "2", "4", "8"] as const;

  let panel: HTMLDivElement;
  $effect(() => {
    (panel.querySelector('input[type="radio"]:checked') as HTMLElement | null)?.focus();
  });

  function key(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.stopPropagation();
      app.exportOpen = false;
    }
  }
</script>

<div class="panel" id="export-panel" role="dialog" aria-label={t.exportTitle} tabindex="-1" bind:this={panel} onkeydown={key}>
  <header>
    <h2>{t.exportTitle}</h2>
    <button class="btn ghost icon-only" aria-label={t.close} onclick={() => (app.exportOpen = false)}><Icon name="close" /></button>
  </header>

  <div class="formats">
    {#each groups as g (g.title)}
      <fieldset>
        <legend>{g.title}</legend>
        {#each g.items as it (it.f)}
          <label class:on={o.format === it.f}>
            <input type="radio" name="fmt" value={it.f} checked={o.format === it.f} onchange={() => (app.exportOpts.format = it.f)} />
            {it.label}
          </label>
        {/each}
      </fieldset>
    {/each}
  </div>

  <div class="opts">
    <div class="field">
      <span>{t.scale}</span>
      <Seg
        label={t.scale}
        options={scales.map((s) => ({ value: s, label: `×${s}` }))}
        value={String(o.scale) as (typeof scales)[number]}
        onchange={(v) => (app.exportOpts.scale = +v)} />
    </div>
    {#if isRaster}
      <div class="field">
        <span>{t.background}</span>
        <Seg
          label={t.background}
          options={[
            ...(opaque.has(o.format) ? [] : [{ value: "none", label: t.bgTransparent }]),
            { value: "#ffffff", label: t.bgWhite },
          ]}
          value={o.background ?? (opaque.has(o.format) ? "#ffffff" : "none")}
          onchange={(v) => (app.exportOpts.background = v === "none" ? null : v)} />
      </div>
    {/if}
    {#if o.format === "jpg"}
      <label class="field">
        <span>{t.quality}</span>
        <input type="number" min="1" max="100" bind:value={app.exportOpts.jpegQuality} />
      </label>
    {/if}
    {#if o.format === "gcode"}
      <label class="field"><span>{t.feed}</span><input type="number" min="1" bind:value={app.exportOpts.gcodeFeed} /></label>
      <label class="field"><span>{t.power}</span><input type="number" min="0" bind:value={app.exportOpts.gcodePower} /></label>
    {/if}
    {#if o.format === "gcode" || o.format === "hpgl"}
      <label class="field"><span>{t.mmPerPx}</span><input type="number" min="0.001" step="0.01" bind:value={app.exportOpts.mmPerPx} /></label>
    {/if}
    <Switch label={t.split} checked={o.split} onchange={(v) => (app.exportOpts.split = v)} />
  </div>

  <footer>
    <button class="btn ghost" onclick={() => (app.exportOpen = false)}>{t.cancel}</button>
    <button class="btn primary" disabled={app.busy} onclick={() => app.save()}><Icon name="export" />{t.save}</button>
  </footer>
</div>

<style>
  .panel {
    position: absolute;
    top: 52px;
    right: 10px;
    z-index: 20;
    width: 380px;
    max-height: calc(100% - 64px);
    overflow-y: auto;
    background: var(--panel);
    border-radius: 12px;
    box-shadow: var(--pop-shadow);
    animation: drop 0.16s cubic-bezier(0.2, 0.9, 0.3, 1);
    transform-origin: top right;
  }
  @keyframes drop {
    from {
      opacity: 0;
      transform: translateY(-6px) scale(0.98);
    }
  }
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 10px 10px 4px 16px;
  }
  h2 {
    font-size: 14px;
    font-weight: 650;
  }
  .formats {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 4px 12px;
    padding: 4px 16px 12px;
  }
  fieldset {
    border: 0;
    display: flex;
    flex-direction: column;
  }
  fieldset:first-child {
    grid-row: span 2;
  }
  legend {
    font-size: 11px;
    font-weight: 650;
    letter-spacing: 0.05em;
    text-transform: uppercase;
    color: var(--dim);
    padding: 8px 0 4px;
  }
  fieldset label {
    display: flex;
    align-items: center;
    height: 28px;
    padding: 0 8px;
    margin: 0 -8px;
    border-radius: 6px;
    cursor: pointer;
    position: relative;
  }
  fieldset label:hover {
    background: var(--hover);
  }
  fieldset label.on {
    background: color-mix(in srgb, var(--acc) 22%, transparent);
    color: var(--text);
    font-weight: 600;
  }
  fieldset label:has(input:focus-visible) {
    outline: 2px solid var(--focus);
    outline-offset: 1px;
  }
  fieldset input {
    position: absolute;
    opacity: 0;
    pointer-events: none;
  }
  .opts {
    border-top: 1px solid var(--line);
    padding: 10px 16px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .field {
    display: grid;
    grid-template-columns: 1fr 180px;
    align-items: center;
    gap: 10px;
    min-height: 30px;
  }
  .field input {
    height: 28px;
    padding: 0 8px;
    text-align: right;
    background: var(--field);
    border: 1px solid var(--line);
    border-radius: 6px;
  }
  footer {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    padding: 10px 12px;
    border-top: 1px solid var(--line);
  }
</style>
