// タイムラインの横の拡大・縮小、スクロール、再生ヘッドの追従
import { tick } from "svelte";
import {
  pianoRollStore,
  soundEditorStore,
  TIMELINE_ZOOM_MAX,
  TIMELINE_ZOOM_MIN,
  timelineZoom,
} from "./selection.svelte";
import { headWidth } from "./timelineLayoutDrag.svelte";

// 拡大率 1 で 4/4 の 1 小節 = 96px となる密度。小節の実幅は拍子に応じて変わる(7/8 は狭い)
export const PX_PER_WHOLE = 96;

export interface ViewportInput {
  ppq: number;
  /// クリップのある所の終わり
  endTick: number;
  playheadTick: number;
}

export class TimelineViewport {
  private input: ViewportInput;
  /// タイムラインの要素(親がスクロールする)
  root = $state<HTMLDivElement>();
  /// 横のスクロール量。再生ヘッドが見出しの列に入ったら描かない(見出しの隙間から透けて見えないように)
  scrollX = $state(0);
  private lastFollowPx: number | null = null;

  /// `input` は getter で渡す(値ごとに変化を追えるように。まとめて作ると、再生のたびに全部が計算し直しになる)
  constructor(input: ViewportInput) {
    this.input = input;
    $effect(() => {
      const el = this.root;
      if (!el) return;
      const onWheel = (e: WheelEvent) => this.onWheel(e);
      el.addEventListener("wheel", onWheel, { passive: false });
      return () => el.removeEventListener("wheel", onWheel);
    });
    $effect(() => {
      const scroller = this.scroller;
      if (!scroller) return;
      const onScroll = () => (this.scrollX = scroller.scrollLeft);
      onScroll();
      scroller.addEventListener("scroll", onScroll, { passive: true });
      return () => scroller.removeEventListener("scroll", onScroll);
    });
    $effect(() => this.followPlayhead());
  }

  get scroller(): HTMLElement | null | undefined {
    return this.root?.parentElement;
  }

  pxPerTick = $derived.by(() => (PX_PER_WHOLE * timelineZoom.value) / (this.input.ppq * 4));
  playheadPx = $derived.by(() => headWidth() + this.input.playheadTick * this.pxPerTick);

  /// 再生中の自動スクロール(再生ヘッドが見える範囲を追いかける)
  private followPlayhead() {
    // ピアノロール・音色エディタに覆われている間は追わない(見えないスクロールで描き直しが走る)。閉じたら追いつく
    if (pianoRollStore.focus || soundEditorStore.trackId) return;
    const px = this.playheadPx; // 依存として追跡
    // 位置が変わったときだけ追従(停止中のシークにも反応し、手動スクロールは邪魔しない)
    if (px === this.lastFollowPx) return;
    const first = this.lastFollowPx === null;
    this.lastFollowPx = px;
    if (first) return;
    const scroller = this.scroller;
    if (!scroller) return;
    const view = scroller.clientWidth;
    const left = scroller.scrollLeft;
    // 右端に近づいたら(またはヘッドが画面外なら)ページ送り
    if (px > left + view - 80 || px < left + headWidth()) {
      scroller.scrollLeft = Math.max(0, px - headWidth() - 80);
    }
  }

  // ---- 横の拡大・縮小(Ctrl+ホイールはカーソルの下の位置を保つ。ボタンは画面の左端を保つ) ----

  /// 拡大率を変える。`anchorX` はスクローラーの左端からの画面上の位置(そこにある時刻を動かさない)
  setZoom(next: number, anchorX?: number) {
    const scroller = this.scroller;
    const z = Math.min(TIMELINE_ZOOM_MAX, Math.max(TIMELINE_ZOOM_MIN, next));
    if (!scroller || z === timelineZoom.value) {
      timelineZoom.value = z;
      return;
    }
    const ax = anchorX ?? headWidth();
    const tickAt = Math.max(0, (scroller.scrollLeft + ax - headWidth()) / this.pxPerTick);
    timelineZoom.value = z;
    // 幅が変わったあとで位置を合わせる
    tick().then(() => {
      scroller.scrollLeft = Math.max(0, headWidth() + tickAt * this.pxPerTick - ax);
    });
  }

  zoomBy(factor: number) {
    this.setZoom(timelineZoom.value * factor);
  }

  /// 曲全体(クリップのある所まで)が横に収まる拡大率にする
  zoomToFit() {
    const scroller = this.scroller;
    if (!scroller) return;
    const { ppq, endTick } = this.input;
    const end = Math.max(endTick, ppq * 4 * 4);
    const avail = Math.max(100, scroller.clientWidth - headWidth() - 24);
    this.setZoom((avail / end) * ((ppq * 4) / PX_PER_WHOLE));
    tick().then(() => (scroller.scrollLeft = 0));
  }

  private onWheel(e: WheelEvent) {
    if (!(e.ctrlKey || e.metaKey)) return;
    e.preventDefault();
    const scroller = this.scroller;
    if (!scroller) return;
    const x = e.clientX - scroller.getBoundingClientRect().left;
    if (x < headWidth()) return;
    // ホイール 1 目盛り(100)で約 1.25 倍。タッチパッドの細かい量にもなめらかに
    this.setZoom(timelineZoom.value * Math.exp(-e.deltaY * 0.0022), x);
  }

  /// クリップが見えていなければ、見える所までスクロールする(キー操作で選んだ・動かしたとき)
  async revealClip(id: string, start: number): Promise<void> {
    await tick();
    const scroller = this.scroller;
    const el = this.root?.querySelector<HTMLElement>(`.clip[data-clip-id="${CSS.escape(id)}"]`);
    if (!scroller || !el) return;
    const x = headWidth() + start * this.pxPerTick;
    if (x < scroller.scrollLeft + headWidth() || x > scroller.scrollLeft + scroller.clientWidth - 80) {
      scroller.scrollLeft = Math.max(0, x - headWidth() - 80);
    }
    // 縦: 上に固定のルーラーの下から、スクローラーの下の端まで
    const view = scroller.getBoundingClientRect();
    const ruler = this.root?.querySelector(".ruler-row")?.getBoundingClientRect().bottom ?? view.top;
    const r = el.getBoundingClientRect();
    if (r.top < ruler + 6) scroller.scrollTop -= ruler + 6 - r.top;
    else if (r.bottom > view.top + scroller.clientHeight - 6) scroller.scrollTop += r.bottom - (view.top + scroller.clientHeight - 6);
  }
}
