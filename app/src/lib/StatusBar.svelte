<script lang="ts">
  import { app } from "./state.svelte";
  import { t, num, num1, bytes } from "./i18n";

  const r = $derived(app.result);
  const stageText = $derived(app.stage ? ((t as unknown as Record<string, string>)[`stage_${app.stage}`] ?? "") : "");
</script>

<footer class="status tnum">
  {#if r}
    <span>{t.statShapes} <b>{num(r.shapes)}</b></span>
    <span>{t.statNodes} <b>{num(r.nodes)}</b></span>
    <span>{t.statColors} <b>{num(r.layers.length)}</b></span>
    <span>{t.statTime} <b>{num(r.millis)} ms</b></span>
    <span>{t.statSize} <b>{bytes(r.bytes)}</b></span>
    {#if app.fidelity}
      <span title={t.fidelityTip}>{t.statFidelity} <b class="ok">{num1(app.fidelity.ssim * 100)} %</b></span>
      <span title={t.deltaETip}>{t.statDeltaE} <b>{num1(app.fidelity.deltaE)}</b></span>
    {/if}
  {/if}
  <span class="sp"></span>
  {#if app.busy}
    <span class="stage">
      {#if app.preview}<em>{t.previewBadge}</em>{/if}
      {stageText}
    </span>
  {/if}
</footer>

<style>
  .status {
    display: flex;
    align-items: center;
    gap: 20px;
    height: 30px;
    padding: 0 14px;
    background: var(--panel);
    border-top: 1px solid var(--edge);
    color: var(--dim);
    font-size: 12px;
    white-space: nowrap;
    overflow: hidden;
  }
  b {
    color: var(--text);
    font-weight: 600;
  }
  b.ok {
    color: var(--ok);
  }
  .sp {
    flex: 1;
  }
  .stage {
    display: flex;
    gap: 8px;
    align-items: center;
  }
  em {
    font-style: normal;
    font-size: 11px;
    padding: 1px 6px;
    border-radius: 4px;
    background: var(--hover);
    color: var(--text);
  }
</style>
