<script lang="ts">
  // 音声クリップのワープマーカー(タイミング補正)。いつもは細い線だけを見せ、編集中(editing)だけ触れる:
  // ダブルクリックで追加、ドラッグで移動(1/16 にスナップ、Alt で解除)、右クリック / Delete で削除。
  // ドラッグ中は試聴だけ(previewEdit)して、離したときに 1 回の編集にする
  import * as api from "./api";
  import { shouldYieldKey } from "./keys";
  import { tr } from "./i18n.svelte";
  import { soundAt } from "./timelineOps";
  import type { AudioClip, Project, WarpMarker } from "./types";

  let {
    project,
    clip,
    pxPerTick,
    editing,
    onLive,
    onCommit,
    onExit,
  }: {
    project: Project;
    clip: AudioClip;
    pxPerTick: number;
    editing: boolean;
    /// ドラッグ中のマーカー(波形をそれに合わせて描く)。null = 元に戻す
    onLive: (markers: WarpMarker[] | null) => void;
    /// 1 回の編集として確定する
    onCommit: (markers: WarpMarker[], label: string) => void;
    onExit: () => void;
  } = $props();

  /// 1 つのクリップに置ける数(glaux-core の MAX_WARP_MARKERS と同じ)
  const MAX = 256;
  /// 隣のマーカーとの間の下限(1/64)
  const gap = $derived(Math.max(1, Math.round(project.ppq / 16)));
  const snapStep = $derived(project.ppq / 4);

  const markers = $derived(clip.warp_markers ?? []);
  /// 聞こえる位置 ⇔ マーカーの位置(逆再生のクリップは、終わりからの長さで持つ。どちら向きも同じ式)
  const flip = (t: number) => (clip.reverse ? clip.length - t : t);

  /// 選んでいるマーカー(素材の位置で見分ける。動かしても変わらない)
  let selected = $state<number | null>(null);
  /// ドラッグ中のマーカー(位置はクリップの頭からの、聞こえる tick)
  let drag = $state<{ source: number; startX: number; orig: number; now: number; lo: number; hi: number; moved: boolean } | null>(null);

  const shown = $derived(
    markers
      .map((m) => ({ source: m.source_sample, at: drag?.source === m.source_sample ? drag.now : flip(m.clip_tick) }))
      .filter((m) => m.at >= 0 && m.at <= clip.length),
  );

  function placed(source: number, at: number): WarpMarker[] {
    return markers.map((m) => (m.source_sample === source ? { ...m, clip_tick: flip(at) } : m));
  }

  /// `source` のマーカーを動かせる範囲(隣を越えない・クリップの外へ出ない)
  function bounds(source: number): { lo: number; hi: number } {
    const at = flip(markers.find((m) => m.source_sample === source)?.clip_tick ?? 0);
    const others = markers.filter((m) => m.source_sample !== source).map((m) => flip(m.clip_tick));
    const lo = Math.max(0, ...others.filter((t) => t < at).map((t) => t + gap));
    const hi = Math.min(clip.length, ...others.filter((t) => t > at).map((t) => t - gap));
    return { lo: Math.min(lo, at), hi: Math.max(hi, at) };
  }

  /// 曲の 1/16 の格子に合わせた位置
  function snapped(at: number): number {
    return Math.round((clip.start + at) / snapStep) * snapStep - clip.start;
  }

  const command = (warp_markers: WarpMarker[]) => ({ op: "replace_clip", id: clip.id, clip: { ...clip, warp_markers } });
  const moveLabel = () => tr(`${clip.name} のワープマーカーを動かす`, `Move a warp marker of ${clip.name}`);

  function onDown(e: PointerEvent, source: number) {
    e.stopPropagation();
    if (e.button !== 0) return;
    selected = source;
    const m = markers.find((m) => m.source_sample === source);
    if (!m) return;
    const orig = flip(m.clip_tick);
    drag = { source, startX: e.clientX, orig, now: orig, ...bounds(source), moved: false };
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }

  function onMove(e: PointerEvent) {
    const d = drag;
    if (!d) return;
    if (!d.moved && Math.abs(e.clientX - d.startX) < 3) return;
    d.moved = true;
    const raw = d.orig + (e.clientX - d.startX) / pxPerTick;
    const at = Math.round(Math.min(d.hi, Math.max(d.lo, e.altKey ? raw : snapped(raw))));
    if (at === d.now) return;
    d.now = at;
    const next = placed(d.source, at);
    onLive(next);
    api.previewEdit([command(next)]);
  }

  function onUp() {
    const d = drag;
    drag = null;
    if (!d?.moved) return;
    if (d.now === d.orig) {
      // 元の位置に戻して離した: 編集にはせず、試聴の音だけ戻す
      onLive(null);
      api.previewEdit([]);
      return;
    }
    onCommit(placed(d.source, d.now), moveLabel());
  }

  function onCancel() {
    const d = drag;
    drag = null;
    if (!d?.moved) return;
    onLive(null);
    api.previewEdit([]);
  }

  /// 押した所の音にマーカーを置く(置いただけでは音は変わらない)
  function add(e: MouseEvent) {
    e.stopPropagation();
    if (!editing || markers.length >= MAX) return;
    const x = e.clientX - (e.currentTarget as HTMLElement).getBoundingClientRect().left;
    const at = Math.round(Math.min(clip.length, Math.max(0, x / pxPerTick)));
    const clip_tick = flip(at);
    const source_sample = Math.round(soundAt(project, clip, at));
    const frames = (project.assets[clip.asset] as { frames?: number } | undefined)?.frames ?? Infinity;
    if (source_sample < 0 || source_sample > frames) return; // 素材の外(無音)
    // 今あるマーカーのすぐそばには置かない
    if (markers.some((m) => Math.abs(m.clip_tick - clip_tick) < gap || m.source_sample === source_sample)) return;
    const next = [...markers, { source_sample, clip_tick }].sort((a, b) => a.clip_tick - b.clip_tick);
    selected = source_sample;
    onCommit(next, tr(`${clip.name} にワープマーカーを置く`, `Add a warp marker to ${clip.name}`));
  }

  function remove(source: number) {
    if (selected === source) selected = null;
    onCommit(
      markers.filter((m) => m.source_sample !== source),
      tr(`${clip.name} のワープマーカーを消す`, `Remove a warp marker from ${clip.name}`),
    );
  }

  /// 選んでいるマーカーを矢印キーで動かす(1/16、Alt で 1 tick)
  function nudge(source: number, dir: number, fine: boolean) {
    const m = markers.find((m) => m.source_sample === source);
    if (!m) return;
    const { lo, hi } = bounds(source);
    const at = flip(m.clip_tick);
    const next = Math.round(Math.min(hi, Math.max(lo, fine ? at + dir : snapped(at + dir * snapStep))));
    if (next !== at) onCommit(placed(source, next), moveLabel());
  }

  // 編集中のキー。タイムラインのキー操作(Delete でクリップごと消す など)より先に受け取る
  $effect(() => {
    if (!editing) return;
    const onKey = (e: KeyboardEvent) => {
      if (shouldYieldKey(e) || e.ctrlKey || e.metaKey) return;
      if (e.key === "Escape") onExit();
      else if (e.key === "Delete" || e.key === "Backspace") {
        if (selected !== null && markers.some((m) => m.source_sample === selected)) remove(selected);
      } else if ((e.key === "ArrowLeft" || e.key === "ArrowRight") && selected !== null) nudge(selected, e.key === "ArrowLeft" ? -1 : 1, e.altKey);
      else return;
      e.preventDefault();
      e.stopPropagation();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  });
</script>

{#if editing}
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div
    class="layer"
    title={tr("ダブルクリックでワープマーカーを置く", "Double-click to add a warp marker")}
    onpointerdown={(e) => {
      e.stopPropagation();
      selected = null;
    }}
    ondblclick={add}
    oncontextmenu={(e) => {
      e.preventDefault();
      e.stopPropagation();
    }}
  >
    {#each shown as m (m.source)}
      <button
        type="button"
        class="marker"
        class:selected={selected === m.source}
        style="left:{m.at * pxPerTick}px"
        title={tr(
          "ワープマーカー: ドラッグで音の位置を動かす(1/16 にスナップ、Alt で解除)/ 右クリック・Delete で削除",
          "Warp marker: drag to move the sound (snaps to 1/16, Alt to disable) / right-click or Delete to remove",
        )}
        aria-label={tr("ワープマーカー", "Warp marker")}
        aria-pressed={selected === m.source}
        onpointerdown={(e) => onDown(e, m.source)}
        onpointermove={onMove}
        onpointerup={onUp}
        onpointercancel={onCancel}
        onfocus={() => (selected = m.source)}
        ondblclick={(e) => e.stopPropagation()}
        oncontextmenu={(e) => {
          e.preventDefault();
          e.stopPropagation();
          remove(m.source);
        }}
      ></button>
    {/each}
  </div>
{:else}
  {#each shown as m (m.source)}
    <span class="line" style="left:{m.at * pxPerTick}px"></span>
  {/each}
{/if}

<style>
  .line {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 1px;
    background: var(--warp-line);
    pointer-events: none;
    z-index: 1;
  }

  .layer {
    position: absolute;
    inset: 0;
    z-index: 5;
    cursor: copy;
    box-shadow: inset 0 0 0 1px var(--warp-marker);
    border-radius: 4px;
  }

  /* つかむ所は線より広い(線は真ん中の ::after、つまみは上の ::before) */
  .marker {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 13px;
    height: 100%;
    margin-left: -6px;
    padding: 0;
    border: 0;
    border-radius: 0;
    background: none;
    cursor: ew-resize;
    touch-action: none;
  }

  .marker::after {
    content: "";
    position: absolute;
    top: 0;
    bottom: 0;
    left: 6px;
    width: 1px;
    background: var(--warp-marker);
  }

  .marker::before {
    content: "";
    position: absolute;
    top: 0;
    left: 1px;
    width: 11px;
    height: 9px;
    background: var(--warp-marker);
    clip-path: polygon(0 0, 100% 0, 50% 100%);
  }

  .marker:hover,
  .marker.selected {
    background: color-mix(in srgb, var(--warp-marker) 25%, transparent);
  }

  .marker.selected::before,
  .marker.selected::after {
    background: var(--white);
  }
</style>
