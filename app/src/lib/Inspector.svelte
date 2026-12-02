<script lang="ts">
  import { app } from "./state.svelte";
  import { t, pct } from "./i18n";
  import type { Mode } from "./backend";
  import Seg from "./Seg.svelte";
  import Slider from "./Slider.svelte";
  import Switch from "./Switch.svelte";
  import Icon from "./Icon.svelte";

  const s = $derived(app.settings);
  const modes: { value: Mode; label: string; tip: string }[] = [
    { value: "auto", label: t.modeAuto, tip: t.modeAutoTip },
    { value: "illustration", label: t.modeIllustration, tip: t.modeIllustrationTip },
    { value: "photo", label: t.modePhoto, tip: t.modePhotoTip },
    { value: "pixelart", label: t.modePixelArt, tip: t.modePixelArtTip },
    { value: "lineart", label: t.modeLineArt, tip: t.modeLineArtTip },
  ];
  type Kind = "auto" | "max" | "fixed";
  const kinds: { value: Kind; label: string }[] = [
    { value: "auto", label: t.colorsAuto },
    { value: "max", label: t.colorsMax },
    { value: "fixed", label: t.colorsFixed },
  ];

  function setKind(k: Kind) {
    if (k === "auto") app.set("colors", { kind: "auto" });
    else if (k === "max") app.set("colors", { kind: "max", n: Math.max(2, app.result?.colors ?? 8) });
    else app.set("colors", { kind: "fixed", list: [...(app.result?.palette ?? ["#000000", "#ffffff"])] });
  }

  // The shown list: the result's layers, or the fixed palette while it is being edited.
  const layers = $derived(
    s.colors.kind === "fixed" && !app.result
      ? s.colors.list.map((color) => ({ color, shapes: 0, coverage: 0, background: false }))
      : (app.result?.layers ?? []),
  );
  const fixed = $derived(s.colors.kind === "fixed");
  const lineArt = $derived(s.mode === "lineart");
</script>

<aside class="inspector" aria-label={t.options}>
  <section>
    <h2>{t.imageType}</h2>
    <Seg label={t.imageType} options={modes} value={s.mode} onchange={(v) => app.set("mode", v)} />
  </section>

  <section>
    <h2>{t.tracing}</h2>
    <Slider label={t.detail} tip={t.detailTip} value={s.detail} onchange={(v) => app.set("detail", v)} />
    <Slider label={t.smoothness} tip={t.smoothnessTip} value={s.smoothness} onchange={(v) => app.set("smoothness", v)} />
    <Slider label={t.corners} tip={t.cornersTip} value={s.corners} onchange={(v) => app.set("corners", v)} />
  </section>

  <section class="colors">
    <h2>
      {t.colors}
      {#if app.result}<span class="tnum">{app.result.layers.length}</span>{/if}
    </h2>
    <Seg label={t.colors} options={kinds} value={s.colors.kind} onchange={setKind} disabled={lineArt} />
    {#if s.colors.kind === "max"}
      <label class="count">
        <span>{t.maxColors}</span>
        <input
          type="number"
          min="1"
          max="256"
          value={s.colors.n}
          onchange={(e) => app.set("colors", { kind: "max", n: Math.min(256, Math.max(1, +e.currentTarget.value || 1)) })} />
      </label>
    {/if}
    {#if fixed}<p class="hint">{t.fixedHint}</p>{/if}
    <ul class="layers" onmouseleave={() => (app.hover = null)}>
      {#each layers as l (l.color)}
        {@const off = app.hidden.includes(l.color)}
        <li class:hot={app.hover === l.color} class:off onmouseenter={() => (app.hover = l.color)}>
          <label class="swatch" style:background={l.color} title={t.editColor}>
            <input
              class="sr-only"
              type="color"
              value={l.color}
              aria-label="{t.editColor} {l.color}"
              onfocus={() => (app.hover = l.color)}
              onblur={() => (app.hover = null)}
              onchange={(e) => app.editColor(l.color, e.currentTarget.value)} />
          </label>
          <span class="hex tnum" title={l.background ? l.color : undefined}>{l.background ? t.layerBackground : l.color}</span>
          {#if l.shapes}<span class="n tnum" title={t.layerShapes(l.shapes)}>{pct(l.coverage)}</span>{/if}
          {#if fixed}
            <button class="mini" title={t.removeColor} aria-label="{t.removeColor} {l.color}" onclick={() => app.removeColor(l.color)}>
              <Icon name="x" size={14} />
            </button>
          {/if}
          <button
            class="mini"
            title={off ? t.showColor : t.hideColor}
            aria-label="{off ? t.showColor : t.hideColor} {l.color}"
            aria-pressed={off}
            onfocus={() => (app.hover = l.color)}
            onblur={() => (app.hover = null)}
            onclick={() => app.toggleHidden(l.color)}>
            <Icon name={off ? "eyeOff" : "eye"} size={15} />
          </button>
        </li>
      {/each}
    </ul>
    {#if fixed}
      <label class="add btn ghost">
        <Icon name="plus" size={14} />{t.addColor}
        <input class="sr-only" type="color" value="#808080" onchange={(e) => app.editColor("", e.currentTarget.value)} />
      </label>
    {/if}
  </section>

  <section>
    <h2>{t.options}</h2>
    <Switch label={t.gradients} tip={t.gradientsTip} checked={s.gradients} disabled={lineArt} onchange={(v) => app.set("gradients", v)} />
    <Switch label={t.geometric} tip={t.geometricTip} checked={s.geometric} disabled={lineArt || s.mode === "pixelart"} onchange={(v) => app.set("geometric", v)} />
    <Switch label={t.sharpPixels} tip={t.sharpPixelsTip} checked={s.sharpPixels} disabled={s.mode !== "pixelart"} onchange={(v) => app.set("sharpPixels", v)} />
    <Switch label={t.removeBackground} checked={s.removeBackground} onchange={(v) => app.set("removeBackground", v)} />
    <div class="field" title={t.stackingTip}>
      <span>{t.shapes}</span>
      <Seg
        label={t.shapes}
        options={[
          { value: "stacked", label: t.stacked },
          { value: "cutouts", label: t.cutouts },
        ]}
        value={s.stacked ? "stacked" : "cutouts"}
        onchange={(v) => app.set("stacked", v === "stacked")} />
    </div>
    <div class="field">
      <span>{t.refine}</span>
      <Seg
        label={t.refine}
        options={[
          { value: "off", label: t.refineOff },
          { value: "fast", label: t.refineFast },
          { value: "best", label: t.refineBest },
        ]}
        value={s.refine}
        onchange={(v) => app.set("refine", v)} />
    </div>
  </section>

  <footer>
    <button class="btn ghost" onclick={app.reset}><Icon name="reset" size={14} />{t.reset}</button>
  </footer>
</aside>

<style>
  .inspector {
    background: var(--panel);
    border-left: 1px solid var(--edge);
    overflow-y: auto;
    overflow-x: hidden;
    display: flex;
    flex-direction: column;
    scrollbar-width: thin;
  }
  section {
    padding: 14px 16px 12px;
    border-top: 1px solid var(--line);
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  section:first-child {
    border-top: 0;
  }
  h2 {
    font-size: 11px;
    font-weight: 650;
    letter-spacing: 0.05em;
    text-transform: uppercase;
    color: var(--dim);
    display: flex;
    justify-content: space-between;
    margin-bottom: 4px;
  }
  h2 span {
    font-weight: 500;
    letter-spacing: 0;
    color: var(--faint);
  }
  .count {
    display: flex;
    justify-content: space-between;
    align-items: center;
    height: 30px;
  }
  .count input {
    width: 64px;
    height: 26px;
    padding: 0 8px;
    text-align: right;
    background: var(--field);
    border: 1px solid var(--line);
    border-radius: 6px;
  }
  .hint {
    color: var(--faint);
    font-size: 12px;
  }
  .layers {
    list-style: none;
    margin: 4px -8px 0;
  }
  .layers li {
    display: grid;
    grid-template-columns: 22px 1fr auto auto auto;
    align-items: center;
    gap: 8px;
    height: 32px;
    padding: 0 6px 0 8px;
    border-radius: 6px;
  }
  .layers li.hot {
    background: var(--hover);
  }
  .layers li.off .swatch,
  .layers li.off .hex {
    opacity: 0.4;
  }
  .swatch {
    width: 22px;
    height: 22px;
    border-radius: 5px;
    box-shadow: 0 0 0 1px rgba(127, 127, 127, 0.4) inset;
    cursor: pointer;
  }
  .swatch:focus-within {
    outline: 2px solid var(--focus);
    outline-offset: 2px;
  }
  .hex {
    font-size: 12.5px;
  }
  .n {
    color: var(--faint);
    font-size: 12px;
  }
  .mini {
    width: 24px;
    height: 24px;
    display: grid;
    place-items: center;
    border-radius: 5px;
    color: var(--faint);
  }
  .mini:hover {
    color: var(--text);
    background: var(--press);
  }
  li.hot .mini[aria-pressed="false"] {
    color: var(--acc);
  }
  .add {
    align-self: flex-start;
    margin-left: -8px;
    cursor: pointer;
  }
  .add:focus-within {
    outline: 2px solid var(--focus);
  }
  .field {
    display: grid;
    gap: 6px;
    margin-top: 4px;
  }
  footer {
    margin-top: auto;
    padding: 10px 8px;
    border-top: 1px solid var(--line);
  }
  footer .btn {
    color: var(--dim);
  }
</style>
