<script lang="ts">
  // タイムラインの上の帯: セクションマーカー・小節ルーラー(シーク・範囲選択)・コード・テンポ・拍子・ぶつかりの印と、
  // ルーラーの右クリックメニュー
  import RulerMenu from "./RulerMenu.svelte";
  import TimelineSections from "./TimelineSections.svelte";
  import TimelineWidthGrip from "./TimelineWidthGrip.svelte";
  import TimelineZoom from "./TimelineZoom.svelte";
  import { barAtTick, fmtBpm, meterLabel, type Bar } from "./barMap";
  import { clashStore, clashTip, spansOf, type ClashItem } from "./clash.svelte";
  import { harmonyStore } from "./harmony.svelte";
  import { tr } from "./i18n.svelte";
  import { commitSections, markersOf, removeMarker } from "./sectionOps";
  import { layoutMax, pianoRollStore, selectionStore, timelineLayout, timelineZoom } from "./selection.svelte";
  import { headWidth } from "./timelineLayoutDrag.svelte";
  import { bpmAt, type RulerMenuState } from "./timelineOps";
  import { PX_PER_WHOLE, type TimelineViewport } from "./timelineViewport.svelte";
  import type { Project } from "./types";

  let {
    project,
    barList,
    totalPx,
    viewport,
    menu = $bindable(null),
    onSeek,
  }: {
    project: Project;
    barList: Bar[];
    totalPx: number;
    viewport: TimelineViewport;
    /// 開いている右クリックメニュー(Esc で閉じるのは Timeline 側)
    menu?: RulerMenuState | null;
    onSeek?: (tick: number) => void;
  } = $props();

  const pxPerTick = $derived(viewport.pxPerTick);

  /// 小節番号を何小節おきに出すか(詰まって重ならないように、番号の間を 28px 以上あける)
  const barLabelEvery = $derived.by(() => {
    const barPx = PX_PER_WHOLE * timelineZoom.value;
    for (const n of [1, 2, 4, 8, 16, 32]) if (barPx * n >= 28) return n;
    return 64;
  });

  /// セクション行の高さ(18px + 下線 1px)。ルーラーはこの下に固定する
  const SECTION_ROW_H = 19;

  // ---- ルーラー: クリックでシーク、ドラッグで小節範囲を選択(マスク) ----

  let dragStart: { x: number; bar: number } | null = null;
  let dragging = false;

  function barAt(e: PointerEvent): number {
    return barAtX(e.currentTarget as HTMLElement, e.clientX);
  }

  function barAtX(lane: HTMLElement, clientX: number): number {
    const x = clientX - lane.getBoundingClientRect().left;
    return barAtTick(barList, Math.max(0, x / pxPerTick)).index;
  }

  // ---- 範囲選択のドラッグで、見えている範囲の端を越えたら自動でスクロールする ----
  let autoScroll: { lane: HTMLElement; clientX: number; over: number } | null = null;
  let autoRaf = 0;
  /** 端からこの距離(px)に入ったらスクロールを始める */
  const AUTO_EDGE = 24;

  function kickAutoScroll(lane: HTMLElement, clientX: number) {
    const scroller = viewport.scroller;
    if (!scroller) return;
    const r = scroller.getBoundingClientRect();
    const left = r.left + headWidth() + AUTO_EDGE;
    const right = r.right - AUTO_EDGE;
    const over = clientX < left ? clientX - left : clientX > right ? clientX - right : 0;
    autoScroll = { lane, clientX, over };
    if (over !== 0 && !autoRaf) autoRaf = requestAnimationFrame(stepAutoScroll);
  }

  function stepAutoScroll() {
    autoRaf = 0;
    const a = autoScroll;
    const scroller = viewport.scroller;
    if (!a || a.over === 0 || !dragStart || !dragging || !scroller) return;
    // 越えた量が大きいほど速く(1 コマ 4〜40px)
    const speed = Math.sign(a.over) * Math.min(40, 4 + Math.abs(a.over) * 0.5);
    const before = scroller.scrollLeft;
    scroller.scrollLeft = Math.max(0, before + speed);
    if (scroller.scrollLeft !== before) setRange(dragStart.bar, barAtX(a.lane, a.clientX));
    autoRaf = requestAnimationFrame(stepAutoScroll);
  }

  function stopAutoScroll() {
    autoScroll = null;
    if (autoRaf) cancelAnimationFrame(autoRaf);
    autoRaf = 0;
  }

  function setRange(a: number, b: number) {
    const startBar = Math.min(a, b);
    const endBar = Math.max(a, b);
    const s = barList[Math.min(startBar, barList.length - 1)];
    const e = barList[Math.min(endBar, barList.length - 1)];
    selectionStore.range = {
      startBar,
      endBar,
      startTick: s.tick,
      endTick: e.tick + e.len,
    };
  }

  function onRulerDown(e: PointerEvent) {
    dragStart = { x: e.clientX, bar: barAt(e) };
    dragging = false;
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }

  function onRulerMove(e: PointerEvent) {
    if (!dragStart) return;
    if (!dragging && Math.abs(e.clientX - dragStart.x) > 4) {
      dragging = true;
    }
    if (dragging) {
      setRange(dragStart.bar, barAt(e));
      kickAutoScroll(e.currentTarget as HTMLElement, e.clientX);
    }
  }

  function onRulerUp(e: PointerEvent) {
    stopAutoScroll();
    if (!dragStart) return;
    if (!dragging) {
      // クリック = シーク + 選択解除
      selectionStore.range = null;
      const lane = e.currentTarget as HTMLElement;
      const x = e.clientX - lane.getBoundingClientRect().left;
      onSeek?.(Math.max(0, x / pxPerTick));
    }
    dragStart = null;
    dragging = false;
  }

  // ---- 拍子の変更(ルーラー右クリック / 拍子チップのクリック) ----

  
  // ---- セクションマーカー(曲の構成)。以前は AI の set_sections でしか置けなかった ----

  /// 直したいぶつかり(warn)のある小節: 小節頭 tick → その小節のぶつかり(ルーラーの赤い印)
  const clashBars = $derived.by(() => {
    const m = new Map<number, { tick: number; items: ClashItem[] }>();
    for (const c of clashStore.view?.clashes ?? []) {
      if (c.severity !== "warn") continue;
      for (const sp of spansOf(c)) {
        const bar = barAtTick(barList, sp.tick);
        if (!bar) continue;
        const e = m.get(bar.tick) ?? { tick: sp.tick, items: [] };
        if (!e.items.includes(c)) e.items.push(c);
        e.tick = Math.min(e.tick, sp.tick);
        m.set(bar.tick, e);
      }
    }
    return m;
  });

  /// ぶつかりの印を押す: その所へ移り、外れている方(a)の音のクリップをピアノロールで開く
  function openClash(tick: number, c: ClashItem) {
    onSeek?.(tick);
    const sp = spansOf(c).find((x) => x.tick === tick) ?? spansOf(c)[0];
    const track = project.tracks.find((t) => t.id === c.a.track_id);
    const clip = track?.clips.find((x) => x.id === sp.a_clip);
    if (!track || !clip) return;
    pianoRollStore.focus = { clipId: clip.id, clipName: clip.name, trackId: track.id, trackName: track.name, anchorTick: Math.max(0, tick - clip.start) };
  }

  /// 小節頭 tick → コード名(ノートからの推定。前の小節と同じ・ノートなしは出さない)
  const chordAt = $derived.by(() => {
    const m = new Map<number, string>();
    let prev = "";
    for (const c of harmonyStore.view?.chords ?? []) {
      if (c.chord !== "N.C." && c.chord !== prev) m.set(c.tick, c.chord);
      prev = c.chord;
    }
    return m;
  });
  /// マーカーの名前の入力欄(ルーラーのメニュー。閉じても残す)
  let markerName = $state("");

  /// 小節の頭にマーカーを置く(既にあれば名前を変える)
  function putMarker(barIndex: number, name: string) {
    const n = name.trim();
    if (!n) return;
    const tick = barList[Math.min(barIndex, barList.length - 1)].tick;
    const list = markersOf(project);
    const hit = list.find((m) => m.tick === tick);
    if (hit) hit.name = n;
    else list.push({ tick, name: n });
    menu = null;
    markerName = "";
    commitSections(
      list,
      hit
        ? tr(`マーカーの名前を「${n}」に変更`, `Rename marker to "${n}"`)
        : tr(`${barIndex + 1} 小節目にマーカー「${n}」を追加`, `Add marker "${n}" at bar ${barIndex + 1}`),
    );
  }

  function removeMarkerAt(tick: number) {
    if (removeMarker(project, tick)) menu = null;
  }

  function openSigMenu(e: MouseEvent, barIndex: number) {
    e.preventDefault();
    const bar = barList[Math.min(barIndex, barList.length - 1)];
    menu = {
      x: e.clientX,
      y: e.clientY,
      barIndex: bar.index,
      num: String(bar.num),
      den: String(bar.den),
      grouping: bar.grouping.join("+"),
      bpm: String(bpmAt(project, bar.tick)),
    };
  }

  // ---- 曲の途中のテンポ変更(ルーラーの右クリック。小節の頭から) ----

  /// 小節頭 tick → その小節から始まるテンポ(先頭以外。ルーラーに札を出す)
  const tempoAt = $derived(new Map(project.tempo_map.filter((e) => e.tick > 0).map((e) => [e.tick, e.bpm])));

  function onRulerContext(e: MouseEvent) {
    const lane = e.currentTarget as HTMLElement;
    const x = e.clientX - lane.getBoundingClientRect().left;
    openSigMenu(e, barAtTick(barList, Math.max(0, x / pxPerTick)).index);
  }
</script>

<!-- セクションマーカー(曲の構成。AI が set_sections で管理) -->
<TimelineSections {project} {barList} {pxPerTick} {totalPx} onSelect={setRange} />

<!-- 小節ルーラー(クリックでシーク、ドラッグで範囲選択) -->
<div class="ruler-row" style="top:{project.sections && project.sections.length > 0 ? SECTION_ROW_H : 0}px">
  <div class="track-head ruler-head">
    <TimelineWidthGrip />
    <TimelineZoom headW={headWidth()} trackH={Math.min(timelineLayout.trackH, layoutMax("h"))} onZoomBy={(f) => viewport.zoomBy(f)} onFit={() => viewport.zoomToFit()} onSetZoom={(z) => viewport.setZoom(z)} />
  </div>
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div
    class="lane seekable"
    style="width:{totalPx}px"
    onpointerdown={onRulerDown}
    onpointermove={onRulerMove}
    onpointerup={onRulerUp}
    onpointercancel={() => {
      stopAutoScroll();
      dragStart = null;
      dragging = false;
    }}
    oncontextmenu={onRulerContext}
    title={tr("クリックで移動、ドラッグで範囲選択、右クリックでその小節から拍子を変更", "Click to move, drag to select a range, right-click to change the time signature from that bar")}
  >
    {#each barList as bar (bar.index)}
      <div class="bar-mark" class:quiet={bar.index % barLabelEvery !== 0} style="left:{bar.tick * pxPerTick}px">
        {#if bar.index % barLabelEvery === 0}{bar.index + 1}{/if}{#if barLabelEvery === 1 && chordAt.get(bar.tick)}<span class="chord-chip">{chordAt.get(bar.tick)}</span>{/if}{#if barLabelEvery === 1 && tempoAt.get(bar.tick)}<span
            class="tempo-chip"
            title={tr("この小節からのテンポ(右クリックで変更・削除)", "Tempo from this bar (right-click to change or delete)")}>♩={fmtBpm(tempoAt.get(bar.tick) ?? 0)}</span
          >{/if}{#if bar.sigChange && barLabelEvery === 1}<!-- svelte-ignore a11y_click_events_have_key_events a11y_no_static_element_interactions --><span
            class="sig-chip"
            title={tr("クリックで拍子を編集・削除", "Click to edit or delete the time signature")}
            onpointerdown={(e) => e.stopPropagation()}
            onpointerup={(e) => e.stopPropagation()}
            onclick={(e) => openSigMenu(e, bar.index)}>{meterLabel(bar)}</span
          >{/if}
      </div>
    {/each}
    {#each [...clashBars.values()] as cb (cb.tick)}
      <!-- svelte-ignore a11y_click_events_have_key_events a11y_no_static_element_interactions -->
      <span
        class="clash-mark"
        style="left:{cb.tick * pxPerTick}px"
        title={cb.items
          .slice(0, 3)
          .map(clashTip)
          .join("\n\n") +
          (cb.items.length > 3 ? tr(`\n\nほか ${cb.items.length - 3} 組`, `\n\n${cb.items.length - 3} more`) : "") +
          tr("\n\n押すと、その音をピアノロールで開く", "\n\nClick to open that note in the piano roll")}
        onpointerdown={(e) => e.stopPropagation()}
        onpointerup={(e) => e.stopPropagation()}
        onclick={() => openClash(cb.tick, cb.items[0])}
      ></span>
    {/each}
  </div>
</div>

{#if menu}
  <RulerMenu
    {project}
    {barList}
    bind:menu={menu}
    bind:markerName
    onClose={() => (menu = null)}
    onPutMarker={putMarker}
    onRemoveMarker={removeMarkerAt}
  />
{/if}

<style>
  .lane.seekable {
    cursor: pointer;
  }

  .bar-mark {
    pointer-events: none;
  }

  .bar-mark {
    position: absolute;
    top: 0;
    bottom: 0;
    border-left: 1px solid var(--border);
    padding-left: 4px;
    font-size: 11px;
    color: var(--text-dim);
    line-height: 24px;
    white-space: nowrap;
  }

  .tempo-chip {
    margin-left: 5px;
    font-size: 10px;
    color: var(--accent);
  }

  /* 縮小して番号を間引いた小節は、区切りの線も薄く */
  .bar-mark.quiet {
    border-left-color: color-mix(in srgb, var(--border) 45%, transparent);
  }

  /* 小節のコード(推定)。小節番号の横に小さく */
  /* 直したいぶつかりのある所(ルーラーの下端の赤い印) */
  .clash-mark {
    position: absolute;
    bottom: 1px;
    width: 9px;
    height: 9px;
    margin-left: -4px;
    border-radius: 50%;
    background: var(--clash-warn);
    border: 1px solid color-mix(in srgb, var(--clash-warn) 40%, var(--black));
    cursor: pointer;
    z-index: 1;
  }

  .clash-mark:hover {
    transform: scale(1.3);
  }

  .chord-chip {
    margin-left: 5px;
    font-size: 10px;
    color: var(--human);
    opacity: 0.9;
  }

  .track-head {
    width: var(--head-w, 200px);
    flex-shrink: 0;
    background: var(--bg-panel);
    border-right: 1px solid var(--border);
    position: sticky;
    left: 0;
    z-index: 5;
  }

  .ruler-head {
    padding: 0;
    height: 24px;
  }

  /* ルーラーは、縦にスクロールしても上端(区間の帯の下)に残す(トラックが多いとシーク・範囲選択・
     小節番号の確認ができなくなっていた)。top は区間の帯の高さ(マークアップで指定) */
  /* 縦にスクロールしたとき、トラックの見出し(5)や持ち上げたトラック(6)より上に残す */
  .ruler-row {
    display: flex;
    border-bottom: 1px solid var(--border);
    position: sticky;
    z-index: 7;
  }

  .ruler-row .lane {
    height: 24px;
    position: relative;
    background: var(--bg-panel);
  }

  .sig-chip {
    margin-left: 4px;
    padding: 0 4px;
    border-radius: 3px;
    font-size: 9px;
    background: color-mix(in srgb, var(--accent) 25%, transparent);
    color: var(--accent);
  }

  /* 小節番号(.bar-mark)はクリックを素通しするが、拍子チップは押せるようにする */
  .sig-chip {
    cursor: pointer;
    pointer-events: auto;
  }
</style>
