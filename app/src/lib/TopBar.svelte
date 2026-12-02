<script lang="ts">
  import { app, type View } from "./state.svelte";
  import { t, num } from "./i18n";
  import Seg from "./Seg.svelte";
  import Icon from "./Icon.svelte";

  const views: { value: View; label: string; tip: string }[] = [
    { value: "original", label: t.viewOriginal, tip: "1" },
    { value: "vector", label: t.viewVector, tip: "2" },
    { value: "outlines", label: t.viewOutlines, tip: "3" },
    { value: "compare", label: t.viewCompare, tip: "4" },
  ];
</script>

<header class="top">
  <div class="brand">
    <svg viewBox="0 0 24 24" width="20" height="20" aria-hidden="true">
      <path d="M3.5 19.5C3.5 11 7 6 12 6S20.5 11 20.5 19.5" fill="none" stroke="var(--acc)" stroke-width="2.3" stroke-linecap="round" />
      <path d="M5.5 6H18.5" stroke="currentColor" stroke-width="1" opacity="0.55" />
      <rect x="10.2" y="4.2" width="3.6" height="3.6" fill="currentColor" />
      <rect x="1.9" y="17.9" width="3.2" height="3.2" fill="currentColor" />
      <rect x="18.9" y="17.9" width="3.2" height="3.2" fill="currentColor" />
    </svg>
    <span>Vectorr</span>
  </div>

  <button class="btn ghost icon-only" title="{t.open} (Ctrl+O)" aria-label={t.open} onclick={app.open}><Icon name="open" /></button>

  <div class="file">
    {#if app.info}
      <b>{app.info.name}</b>
      <span class="tnum">{num(app.info.w)} × {num(app.info.h)}</span>
    {:else}
      <span>{t.noImage}</span>
    {/if}
  </div>

  <div class="views">
    <Seg label={t.views} options={views} value={app.view} disabled={!app.info} onchange={(v) => (app.view = v)} />
  </div>

  <div class="actions">
    <button class="btn" disabled={!app.result || app.preview} onclick={app.copy} title="Ctrl+Shift+C">
      <Icon name="copy" />{t.copySvg}
    </button>
    <button
      class="btn primary"
      disabled={!app.result}
      aria-expanded={app.exportOpen}
      aria-controls="export-panel"
      title="Ctrl+E"
      onclick={() => (app.exportOpen = !app.exportOpen)}>
      <Icon name="export" />{t.export}
    </button>
  </div>
</header>

<style>
  .top {
    grid-column: 1 / -1;
    display: grid;
    grid-template-columns: auto auto minmax(0, 1fr) auto minmax(0, 1fr);
    align-items: center;
    gap: 10px;
    height: 46px;
    padding: 0 10px 0 14px;
    background: var(--panel);
    border-bottom: 1px solid var(--edge);
  }
  .brand {
    display: flex;
    align-items: center;
    gap: 8px;
    font-weight: 700;
    font-size: 15px;
    letter-spacing: -0.01em;
    margin-right: 4px;
  }
  .file {
    display: flex;
    gap: 8px;
    align-items: baseline;
    color: var(--dim);
    min-width: 0;
    white-space: nowrap;
    overflow: hidden;
  }
  .file b {
    color: var(--text);
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .views {
    width: 380px;
  }
  .actions {
    display: flex;
    gap: 8px;
    justify-content: flex-end;
  }
</style>
