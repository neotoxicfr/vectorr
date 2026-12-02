<script lang="ts">
  import { app } from "./state.svelte";
  import { t } from "./i18n";
  import Icon from "./Icon.svelte";
</script>

<div class="empty" class:over={app.dragging}>
  <div class="frame">
    <svg class="art" viewBox="0 0 160 96" aria-hidden="true">
      <g class="px">
        {#each Array(6) as _, y (y)}
          {#each Array(6) as _, x (x)}
            {#if (x - 2.5) ** 2 + (y - 2.5) ** 2 < 8}<rect x={14 + x * 9} y={21 + y * 9} width="8" height="8" rx="1" />{/if}
          {/each}
        {/each}
      </g>
      <path class="arrow" d="M80 48h12m-5-5 5 5-5 5" />
      <circle class="vec" cx="126" cy="48" r="24" />
      <circle class="node" cx="126" cy="24" r="3" />
      <circle class="node" cx="150" cy="48" r="3" />
      <circle class="node" cx="126" cy="72" r="3" />
      <circle class="node" cx="102" cy="48" r="3" />
    </svg>
    <h1>{app.dragging ? t.dropRelease : t.dropTitle}</h1>
    <p class="or">{t.dropOr}</p>
    <div class="acts">
      <button class="btn primary" onclick={app.open}><Icon name="open" />{t.openImage}</button>
      <button class="btn" onclick={app.paste}><Icon name="paste" />{t.paste}</button>
    </div>
    <p class="formats">{t.dropFormats}</p>
    <p class="hint">{t.dropHint}</p>
    {#if app.recent.length}
      <section class="recent" aria-labelledby="recent-title">
        <h2 id="recent-title">{t.recent}</h2>
        <ul>
          {#each app.recent as path (path)}
            {@const name = path.split(/[\\/]/).pop()}
            <li>
              <button class="item" title={path} onclick={() => app.openRecent(path)}>
                <span class="name">{name}</span>
                <span class="dir">{path.slice(0, path.length - (name?.length ?? 0) - 1)}</span>
              </button>
            </li>
          {/each}
        </ul>
      </section>
    {/if}
  </div>
</div>

<style>
  .empty {
    display: grid;
    place-items: center;
    padding: 32px;
    background: var(--bg);
  }
  .frame {
    width: min(560px, 100%);
    padding: 40px 32px 32px;
    border: 1.5px dashed var(--line);
    border-radius: 16px;
    display: flex;
    flex-direction: column;
    align-items: center;
    text-align: center;
    transition:
      border-color 0.15s ease-out,
      background 0.15s ease-out;
  }
  .over .frame {
    border-color: var(--acc);
    background: color-mix(in srgb, var(--acc) 8%, transparent);
  }
  .art {
    width: 200px;
    height: 120px;
    margin-bottom: 18px;
  }
  .px rect {
    fill: var(--faint);
    opacity: 0.55;
  }
  .arrow {
    fill: none;
    stroke: var(--faint);
    stroke-width: 2;
    stroke-linecap: round;
    stroke-linejoin: round;
  }
  .vec {
    fill: none;
    stroke: var(--acc);
    stroke-width: 2.5;
  }
  .node {
    fill: var(--panel);
    stroke: var(--text);
    stroke-width: 1.5;
  }
  h1 {
    font-size: 20px;
    font-weight: 600;
    letter-spacing: -0.01em;
  }
  .or {
    color: var(--faint);
    margin: 6px 0 12px;
  }
  .acts {
    display: flex;
    gap: 8px;
  }
  .acts .btn {
    height: 34px;
    padding: 0 16px;
  }
  .formats {
    margin-top: 22px;
    color: var(--dim);
    font-size: 12px;
  }
  .hint {
    color: var(--faint);
    font-size: 12px;
    margin-top: 2px;
  }
  .recent {
    width: 100%;
    margin-top: 24px;
    padding-top: 16px;
    border-top: 1px solid var(--line);
    text-align: left;
  }
  .recent h2 {
    font-size: 11px;
    font-weight: 600;
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: var(--dim);
    margin-bottom: 6px;
  }
  .recent ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .item {
    width: 100%;
    display: flex;
    align-items: baseline;
    gap: 10px;
    min-height: 32px;
    padding: 6px 8px;
    border: 0;
    border-radius: 6px;
    background: none;
    color: var(--text);
    font: inherit;
    text-align: left;
    cursor: pointer;
  }
  .item:hover,
  .item:focus-visible {
    background: color-mix(in srgb, var(--text) 7%, transparent);
  }
  .name {
    flex: none;
    max-width: 55%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .dir {
    flex: 1;
    min-width: 0;
    color: var(--faint);
    font-size: 12px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
