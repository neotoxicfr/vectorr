<script lang="ts">
  let {
    label,
    tip,
    checked,
    onchange,
    disabled = false,
  }: { label: string; tip?: string; checked: boolean; onchange: (v: boolean) => void; disabled?: boolean } = $props();
</script>

<button type="button" class="row" role="switch" aria-checked={checked} title={tip} {disabled} onclick={() => onchange(!checked)}>
  <span>{label}</span>
  <span class="track" class:on={checked}></span>
</button>

<style>
  .row {
    display: flex;
    width: 100%;
    justify-content: space-between;
    align-items: center;
    height: 30px;
    text-align: left;
  }
  .track {
    width: 30px;
    height: 17px;
    border-radius: 9px;
    background: var(--line);
    position: relative;
    transition: background 0.15s ease-out;
  }
  .track::after {
    content: "";
    position: absolute;
    left: 2px;
    top: 2px;
    width: 13px;
    height: 13px;
    border-radius: 50%;
    background: #fff;
    box-shadow: 0 1px 2px rgba(0, 0, 0, 0.3);
    transition: transform 0.15s cubic-bezier(0.2, 0.9, 0.3, 1);
  }
  .track.on {
    background: var(--acc);
  }
  .track.on::after {
    transform: translateX(13px);
  }
  .row:focus-visible {
    outline: none;
  }
  .row:focus-visible .track {
    box-shadow: 0 0 0 2px var(--panel), 0 0 0 4px var(--focus);
  }
</style>
