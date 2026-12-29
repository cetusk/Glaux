<script lang="ts">
  // ピアノロールの上の目盛り: 小節番号・マーカー(曲の区間)・選んでいる小節の範囲。クリックでシーク、横のドラッグで範囲を選ぶ
  import { barAtTick, type Bar } from "./barMap";
  import { tr } from "./i18n.svelte";
  import { KEY_W, MARK_H, RULER_H } from "./pianoRollOps";
  import { selectionStore } from "./selection.svelte";
  import type { MidiClip, Project } from "./types";

  let {
    project,
    clip,
    songBars,
    pxPerTick,
    contentW,
    hasMarks,
    rangeBand,
    scroller,
    onSeek,
  }: {
    project: Project;
    clip: MidiClip;
    /// クリップに掛かる曲の小節
    songBars: Bar[];
    pxPerTick: number;
    contentW: number;
    hasMarks: boolean;
    /// 選んでいる小節の範囲のうち、このクリップに掛かる所(px)
    rangeBand: { x: number; w: number } | null;
    scroller: HTMLDivElement | undefined;
    onSeek?: (tick: number) => void;
  } = $props();

  // ---- ルーラー: クリックで位置を移す(範囲の選択は外す)、横にドラッグで小節の範囲を選ぶ(タイムラインのルーラーと同じ) ----
  let rulerDrag: { x: number; bar: number; moved: boolean; lane: HTMLElement } | null = null;
  let rulerAutoX = 0;
  let rulerRaf = 0;

  /** ルーラーの横の位置(画面の x)にある曲の小節(曲の頭からの番号) */
  function rulerBarAt(lane: HTMLElement, clientX: number): number {
    if (songBars.length === 0) return 0;
    const x = clientX - lane.getBoundingClientRect().left;
    return barAtTick(songBars, clip.start + Math.max(0, Math.min(x, contentW - 1)) / pxPerTick).index;
  }

  function setRulerRange(a: number, b: number) {
    const lo = songBars.find((x) => x.index === Math.min(a, b));
    const hi = songBars.find((x) => x.index === Math.max(a, b));
    if (!lo || !hi) return;
    selectionStore.range = { startBar: lo.index, endBar: hi.index, startTick: lo.tick, endTick: hi.tick + hi.len };
  }

  function onRulerDown(e: PointerEvent) {
    if (e.button !== 0) return;
    const lane = e.currentTarget as HTMLElement;
    rulerDrag = { x: e.clientX, bar: rulerBarAt(lane, e.clientX), moved: false, lane };
    lane.setPointerCapture(e.pointerId);
  }

  function onRulerMove(e: PointerEvent) {
    const d = rulerDrag;
    if (!d) return;
    if (!d.moved && Math.abs(e.clientX - d.x) > 4) d.moved = true;
    if (!d.moved) return;
    setRulerRange(d.bar, rulerBarAt(d.lane, e.clientX));
    // 見えている範囲の端を越えたら、横にスクロールしながら選ぶ
    const r = scroller?.getBoundingClientRect();
    if (!r) return;
    const left = r.left + KEY_W + 24;
    const right = r.right - 24;
    rulerAutoX = e.clientX < left ? e.clientX - left : e.clientX > right ? e.clientX - right : 0;
    if (rulerAutoX !== 0 && !rulerRaf) rulerRaf = requestAnimationFrame(() => stepRulerScroll(e.clientX));
  }

  function stepRulerScroll(clientX: number) {
    rulerRaf = 0;
    const d = rulerDrag;
    if (!d || !d.moved || rulerAutoX === 0 || !scroller) return;
    const before = scroller.scrollLeft;
    scroller.scrollLeft = Math.max(0, before + Math.sign(rulerAutoX) * Math.min(40, 4 + Math.abs(rulerAutoX) * 0.5));
    if (scroller.scrollLeft !== before) setRulerRange(d.bar, rulerBarAt(d.lane, clientX));
    rulerRaf = requestAnimationFrame(() => stepRulerScroll(clientX));
  }

  function onRulerUp(e: PointerEvent) {
    const d = rulerDrag;
    rulerDrag = null;
    rulerAutoX = 0;
    if (rulerRaf) cancelAnimationFrame(rulerRaf);
    rulerRaf = 0;
    if (!d || d.moved) return;
    // クリック = 位置を移す + 範囲の選択を外す
    selectionStore.range = null;
    const x = e.clientX - d.lane.getBoundingClientRect().left;
    onSeek?.(clip.start + Math.max(0, x) / pxPerTick);
  }

  // ルーラーの上に出すマーカー(区間)。クリップに掛かるものを、クリップの頭からの位置で
  const rollMarks = $derived.by(() => {
    const secs = [...(project.sections ?? [])].sort((a, b) => a.tick - b.tick);
    if (secs.length === 0) return [];
    const c0 = clip.start;
    const c1 = clip.start + clip.length;
    const out: { tick: number; name: string; x: number; w: number; bar: number }[] = [];
    secs.forEach((m, i) => {
      const end = secs[i + 1]?.tick ?? Number.MAX_SAFE_INTEGER;
      const a = Math.max(m.tick, c0);
      const b = Math.min(end, c1);
      if (b <= a) return;
      const bar = songBars.filter((x) => x.tick <= m.tick).length;
      out.push({ tick: m.tick, name: m.name, x: (a - c0) * pxPerTick, w: (b - a) * pxPerTick, bar });
    });
    return out;
  });

  // ルーラーに出す小節(小節頭がクリップ内にあるもの。番号は曲の絶対小節)
  const rulerBars = $derived(
    songBars.filter((b) => b.tick >= clip.start),
  );
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div
  class="ruler"
  style="width:{contentW}px"
  title={tr("クリックで位置を移す・横にドラッグで小節の範囲を選ぶ", "Click to move the playhead; drag sideways to select a bar range")}
  onpointerdown={onRulerDown}
  onpointermove={onRulerMove}
  onpointerup={onRulerUp}
  onpointercancel={onRulerUp}
>
  {#if rangeBand}<span class="range-band" style="left:{rangeBand.x}px;width:{rangeBand.w}px"></span>{/if}
  <!-- マーカー(曲の区間)。クリップに掛かる所だけ、ピアノロールの横の縮尺で。見るだけ(編集はタイムライン) -->
  {#if hasMarks}
    {#each rollMarks as m (m.tick)}
      <span
        class="roll-mark"
        style="left:{m.x}px;width:{m.w}px;height:{MARK_H}px"
        title={tr(`${m.name}(${m.bar} 小節目〜)`, `${m.name} (from bar ${m.bar})`)}>{m.name}</span
      >
    {/each}
  {/if}
  {#each rulerBars as bar (bar.index)}
    <span
      class="bar-no"
      style="left:{(bar.tick - clip.start) * pxPerTick}px;top:{hasMarks ? MARK_H : 0}px;height:{RULER_H}px"
    >
      {bar.index + 1}{#if bar.sigChange}<span class="sig-chip">{bar.num}/{bar.den}</span>{/if}
    </span>
  {/each}
</div>

<style>
  .ruler {
    position: relative;
    flex-shrink: 0;
    background: var(--bg-panel);
    border-bottom: 1px solid var(--border);
    cursor: pointer;
    user-select: none;
    touch-action: none;
  }

  /* マーカーの帯(タイムラインの .section-band と同じ見た目。名前はタイムラインと被らせない) */
  .roll-mark {
    position: absolute;
    top: 0;
    box-sizing: border-box;
    padding: 0 6px;
    font-size: 10px;
    line-height: 16px;
    color: var(--accent);
    background: color-mix(in srgb, var(--accent) 14%, transparent);
    border-left: 2px solid var(--accent);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    pointer-events: none;
  }

  .bar-no {
    position: absolute;
    top: 0;
    font-size: 11px;
    color: var(--text-dim);
    padding-left: 4px;
    border-left: 1px solid var(--border);
    height: 100%;
    line-height: 22px;
    pointer-events: none;
    white-space: nowrap;
  }

  .sig-chip {
    margin-left: 3px;
    padding: 0 3px;
    border-radius: 3px;
    font-size: 9px;
    background: color-mix(in srgb, var(--accent) 25%, transparent);
    color: var(--accent);
  }

  /* 選んでいる小節の範囲(タイムラインの選択と同じ。チャットの指示の対象・ループ・書き出しの範囲) */
  .range-band {
    position: absolute;
    top: 0;
    bottom: 0;
    background: color-mix(in srgb, var(--accent) 12%, transparent);
    border-left: 1px solid var(--accent-dim);
    border-right: 1px solid var(--accent-dim);
    pointer-events: none;
  }
</style>
