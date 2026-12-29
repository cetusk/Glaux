<script lang="ts">
  // ピアノロールの左の鍵盤(ドラムでは、パーツの名前)
  import { drumName } from "./drumMap";
  import { BLACK, KEY_W, noteName } from "./pianoRollOps";

  let { isDrum, rowH, contentH }: { isDrum: boolean; rowH: number; contentH: number } = $props();
</script>

<div class="keys" style="width:{KEY_W}px;height:{contentH}px">
  {#each Array(128) as _, row}
    {@const pitch = 127 - row}
    <div
      class="key"
      class:black={BLACK.has(pitch % 12)}
      class:drum-key={isDrum && drumName(pitch) !== undefined}
      style="height:{rowH}px"
    >
      {#if isDrum && drumName(pitch)}
        <span class="drum-label">{drumName(pitch)?.short}</span>
      {:else if pitch % 12 === 0}<span>{noteName(pitch)}</span>{/if}
    </div>
  {/each}
</div>

<style>
  .keys {
    position: sticky;
    left: 0;
    z-index: 2;
    flex-shrink: 0;
    background: var(--bg-panel);
    border-right: 1px solid var(--border);
  }

  .key {
    font-size: 9px;
    color: var(--text-dim);
    display: flex;
    align-items: center;
    justify-content: flex-end;
    padding-right: 4px;
    border-bottom: 1px solid var(--roll-key-line);
  }

  .key.black {
    background: var(--roll-key-black);
  }

  .key.drum-key {
    background: color-mix(in srgb, var(--accent) 10%, transparent);
  }

  .drum-label {
    color: var(--accent);
    font-weight: 700;
  }
</style>
