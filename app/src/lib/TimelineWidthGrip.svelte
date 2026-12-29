<script lang="ts">
  // 見出しの右の端の、幅を変えるためにつかむ所(ルーラー・マスター・各トラックの見出しに 1 つずつ)
  import { tr } from "./i18n.svelte";
  import { resetLayout, startLayoutDrag, widthGrip } from "./timelineLayoutDrag.svelte";
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<span
  class="w-grip"
  class:hot={widthGrip.hot}
  onpointerenter={() => (widthGrip.hot = true)}
  onpointerleave={() => (widthGrip.hot = !!document.body.classList.contains("resizing-w"))}
  onpointerdown={(e) => startLayoutDrag(e, "w")}
  ondblclick={() => resetLayout("w")}
  title={tr("ドラッグで見出しの幅を変える(ダブルクリックで元に戻す)", "Drag to change the header width (double-click to reset)")}
></span>

<style>
  .w-grip {
    position: absolute;
    z-index: 3;
    top: 0;
    bottom: 0;
    right: -1px;
    width: 6px;
    cursor: col-resize;
  }

  .w-grip.hot {
    background: color-mix(in srgb, var(--accent) 45%, transparent);
  }
</style>
