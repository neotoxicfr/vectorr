<script lang="ts">
  // A 0–1 setting shown as 0–100, on a native range input.
  let {
    label,
    tip,
    value,
    onchange,
    disabled = false,
  }: { label: string; tip?: string; value: number; onchange: (v: number) => void; disabled?: boolean } = $props();
  const id = $props.id();
  let shown = $derived(Math.round(value * 100));
</script>

<div class="row" title={tip}>
  <label for={id}>{label}</label>
  <input
    {id}
    type="range"
    min="0"
    max="100"
    step="1"
    value={shown}
    {disabled}
    style:--p="{shown}%"
    oninput={(e) => onchange(+e.currentTarget.value / 100)} />
  <output for={id} class="tnum">{shown}</output>
</div>

<style>
  .row {
    display: grid;
    grid-template-columns: 76px 1fr 30px;
    align-items: center;
    gap: 10px;
    height: 28px;
  }
  label {
    color: var(--text);
  }
  output {
    text-align: right;
    color: var(--dim);
  }
  input {
    appearance: none;
    width: 100%;
    height: 18px;
    background: transparent;
    cursor: pointer;
  }
  input::-webkit-slider-runnable-track {
    height: 4px;
    border-radius: 2px;
    background: linear-gradient(to right, var(--acc) var(--p), var(--line) var(--p));
  }
  input::-moz-range-track {
    height: 4px;
    border-radius: 2px;
    background: linear-gradient(to right, var(--acc) var(--p), var(--line) var(--p));
  }
  input::-webkit-slider-thumb {
    appearance: none;
    width: 16px;
    height: 16px;
    margin-top: -6px;
    border-radius: 50%;
    background: var(--thumb);
    box-shadow: 0 1px 3px rgba(0, 0, 0, 0.45), 0 0 0 0.5px rgba(0, 0, 0, 0.2);
    transition: transform 0.12s ease-out;
  }
  input::-moz-range-thumb {
    width: 16px;
    height: 16px;
    border: 0;
    border-radius: 50%;
    background: var(--thumb);
    box-shadow: 0 1px 3px rgba(0, 0, 0, 0.45);
  }
  input:active::-webkit-slider-thumb {
    transform: scale(1.12);
  }
  input:focus-visible {
    outline: none;
  }
  input:focus-visible::-webkit-slider-thumb {
    box-shadow: 0 0 0 3px var(--focus);
  }
</style>
