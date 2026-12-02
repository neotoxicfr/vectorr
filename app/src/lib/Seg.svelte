<script lang="ts" generics="T extends string">
  // Segmented control: a radio group drawn as joined buttons; arrow keys move the choice.
  let {
    label,
    options,
    value,
    onchange,
    disabled = false,
  }: {
    label: string;
    options: { value: T; label: string; tip?: string }[];
    value: T;
    onchange: (v: T) => void;
    disabled?: boolean;
  } = $props();

  function key(e: KeyboardEvent) {
    const i = options.findIndex((o) => o.value === value);
    const d = e.key === "ArrowRight" || e.key === "ArrowDown" ? 1 : e.key === "ArrowLeft" || e.key === "ArrowUp" ? -1 : 0;
    if (!d) return;
    e.preventDefault();
    const next = options[(i + d + options.length) % options.length];
    onchange(next.value);
    ((e.currentTarget as HTMLElement).querySelector(`[data-v="${next.value}"]`) as HTMLElement | null)?.focus();
  }
</script>

<div class="seg" role="radiogroup" aria-label={label} tabindex="-1" onkeydown={key}>
  {#each options as o (o.value)}
    <button
      type="button"
      role="radio"
      data-v={o.value}
      aria-checked={o.value === value}
      tabindex={o.value === value ? 0 : -1}
      title={o.tip}
      {disabled}
      class:on={o.value === value}
      onclick={() => onchange(o.value)}>{o.label}</button>
  {/each}
</div>

<style>
  .seg {
    display: flex;
    gap: 2px;
    padding: 2px;
    background: var(--field);
    border: 1px solid var(--line);
    border-radius: var(--radius);
  }
  button {
    /* Labels never truncate: each button is at least as wide as its text. */
    flex: 1 1 auto;
    height: 24px;
    padding: 0 3px;
    border-radius: 5px;
    color: var(--dim);
    white-space: nowrap;
  }
  button:hover:not(:disabled):not(.on) {
    color: var(--text);
    background: var(--hover);
  }
  button.on {
    background: var(--panel);
    color: var(--text);
    font-weight: 600;
    box-shadow: 0 1px 2px rgba(0, 0, 0, 0.25), 0 0 0 0.5px rgba(127, 127, 127, 0.25);
  }
  button:focus-visible {
    outline-offset: 0;
  }
</style>
