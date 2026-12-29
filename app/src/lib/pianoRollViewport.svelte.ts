// ピアノロールの拡大・スクロール・描く窓(Canvas の置き場所)・再生ヘッドの追従
import { tick as sveltick, untrack } from "svelte";
import { lenOf, relTick } from "./pianoRollHit";
import { KEY_W, MARK_H, RULER_H } from "./pianoRollOps";
import type { MidiClip } from "./types";

// canvas はクリップ全体ではなく「見えている範囲 + 余白」の大きさにして、その位置に置く
// (以前はクリップ全体の大きさで、64 小節で 15000×1750 が 2 枚・1 枚約 105MB。再生ヘッドが
// 動くたびに全面を描き直していた)。描画はコンテンツ座標のまま、変換行列で窓の位置へずらす。
// スクロールが窓の余白を越えたときだけ窓を動かして描き直す
const WIN_MARGIN = 256;

export interface RollViewportInput {
  clip: MidiClip | null;
  playheadTick: number;
  /// マーカーの帯があるか
  hasMarks: boolean;
}

export class RollViewport {
  private input: RollViewportInput;
  scroller = $state<HTMLDivElement>();
  // ズーム(Ctrl+ホイール: 横、Shift+ホイール: 縦)
  pxPerBeat = $state(60);
  rowH = $state(14);
  win = $state({ x: 0, y: 0, w: 1, h: 1 });
  private lastFollowTick: number | null = null;

  /// `input` は getter で渡す(値ごとに変化を追えるように。まとめて作ると、再生のたびに全部が計算し直しになる)
  constructor(input: RollViewportInput) {
    this.input = input;

    $effect(() => {
      const el = this.scroller;
      if (!el) return;
      let raf = 0;
      const schedule = () => {
        if (raf) return;
        raf = requestAnimationFrame(() => {
          raf = 0;
          this.updateWindow();
        });
      };
      el.addEventListener("scroll", schedule, { passive: true });
      const ro = new ResizeObserver(schedule);
      ro.observe(el);
      return () => {
        el.removeEventListener("scroll", schedule);
        ro.disconnect();
        if (raf) cancelAnimationFrame(raf);
      };
    });

    // ズーム・クリップの長さが変わったら窓を合わせ直す(窓そのものの変化には反応しない)
    $effect(() => {
      void this.contentW;
      void this.contentH;
      untrack(() => this.updateWindow());
    });

    // ---- ズーム(Ctrl+ホイール: 横、Shift+ホイール: 縦)。カーソル位置を維持 ----
    $effect(() => {
      const el = this.scroller;
      if (!el) return;
      const onWheel = (e: WheelEvent) => {
        if (e.ctrlKey) {
          e.preventDefault();
          const rect = el.getBoundingClientRect();
          const cx = e.clientX - rect.left;
          const tickAt = (el.scrollLeft + cx - KEY_W) / (this.pxPerBeat / 960);
          // 最大は 1 拍 480px(1/64 が 30px)
          const next = Math.min(480, Math.max(12, this.pxPerBeat * (e.deltaY < 0 ? 1.25 : 0.8)));
          if (next === this.pxPerBeat) return;
          this.pxPerBeat = next;
          sveltick().then(() => {
            el.scrollLeft = Math.max(0, tickAt * (next / 960) - (cx - KEY_W));
          });
        } else if (e.shiftKey) {
          e.preventDefault();
          const rect = el.getBoundingClientRect();
          const cy = e.clientY - rect.top;
          const rowAt = (el.scrollTop + cy - this.topH) / this.rowH;
          const next = Math.min(30, Math.max(7, this.rowH + (e.deltaY < 0 ? 2 : -2)));
          if (next === this.rowH) return;
          this.rowH = next;
          sveltick().then(() => {
            el.scrollTop = Math.max(0, rowAt * next - (cy - this.topH));
          });
        }
      };
      el.addEventListener("wheel", onWheel, { passive: false });
      return () => el.removeEventListener("wheel", onWheel);
    });
  }

  private get clip() {
    return this.input.clip;
  }
  private get playheadTick() {
    return this.input.playheadTick;
  }

  pxPerTick = $derived.by(() => this.pxPerBeat / 960);
  contentW = $derived.by(() => (this.clip ? Math.max(lenOf(this.clip) * this.pxPerTick, 200) : 200));
  contentH = $derived.by(() => 128 * this.rowH);
  /// 上の固定部分(マーカーの帯 + 小節の目盛り)の高さ
  topH = $derived.by(() => RULER_H + (this.input.hasMarks ? MARK_H : 0));

  private updateWindow() {
    const el = this.scroller;
    if (!el) return;
    // 見えている幅はクリップより広くならない(短いクリップ・縮小したときに「見えている範囲が窓に
    // 収まっている」が永遠に偽になり、窓を作り直し続けて固まっていた)
    const viewW = Math.max(1, Math.min(el.clientWidth - KEY_W, this.contentW));
    const viewH = Math.max(1, Math.min(el.clientHeight - this.topH, this.contentH));
    const w = Math.min(this.contentW, viewW + WIN_MARGIN * 2);
    const h = Math.min(this.contentH, viewH + WIN_MARGIN * 2);
    const visX = el.scrollLeft;
    const visY = el.scrollTop;
    const inside =
      this.win.w === w &&
      this.win.h === h &&
      visX >= this.win.x &&
      visX + viewW <= this.win.x + w &&
      visY >= this.win.y &&
      visY + viewH <= this.win.y + h;
    if (inside) return;
    const next = {
      x: Math.max(0, Math.min(visX - WIN_MARGIN, this.contentW - w)),
      y: Math.max(0, Math.min(visY - WIN_MARGIN, this.contentH - h)),
      w,
      h,
    };
    if (next.x === this.win.x && next.y === this.win.y && next.w === this.win.w && next.h === this.win.h) return;
    this.win = next;
  }

  // 再生ヘッドの位置が変わったら追従スクロール(ページ送り型)。
  // 再生中はもちろん、停止中のシーク(ルーラー・⏪⏩・Home/End)でも追従する。
  followPlayhead() {
    const currentClip = this.clip;
    if (!this.scroller || !currentClip) return;
    if (this.playheadTick === this.lastFollowTick) return;
    const first = this.lastFollowTick === null;
    this.lastFollowTick = this.playheadTick;
    if (first) return; // 開いた直後はアンカー位置へのスクロールを優先
    const rel = relTick(currentClip, this.playheadTick);
    if (rel < 0) return;
    const px = KEY_W + rel * this.pxPerTick;
    const view = this.scroller.clientWidth;
    const left = this.scroller.scrollLeft;
    if (px > left + view - 80 || px < left + KEY_W) {
      this.scroller.scrollLeft = Math.max(0, px - KEY_W - 80);
    }
  }

  /// 開いたとき: ノートのある高さと、`anchor`(クリップの頭からの tick)が見える所へ
  async showClip(anchor: number): Promise<void> {
    this.lastFollowTick = null;
    await sveltick();
    const { clip, scroller } = this;
    if (!scroller || !clip) return;
    const pitches = clip.notes.map((n) => n.pitch);
    const center = pitches.length
      ? (Math.min(...pitches) + Math.max(...pitches)) / 2
      : 60;
    scroller.scrollTop = Math.max(0, (127 - center) * this.rowH - scroller.clientHeight / 2);
    // 短いクリップ(半小節のループなど)は、画面の幅に合うまで横に拡大して開く(縮小はしない)
    const viewW = scroller.clientWidth - KEY_W;
    const beats = lenOf(clip) / 960;
    const fit = Math.min(240, (viewW * 0.9) / Math.max(beats, 0.25));
    if (fit > this.pxPerBeat) this.pxPerBeat = fit;
    scroller.scrollLeft = Math.max(0, anchor * this.pxPerTick - scroller.clientWidth / 2);
  }

  /// `pitch` の行が見えていなければ、真ん中へスクロールする
  revealPitch(pitch: number): void {
    const { scroller, rowH, topH } = this;
    if (!scroller) return;
    const y = (127 - pitch) * rowH;
    if (y < scroller.scrollTop + topH || y > scroller.scrollTop + scroller.clientHeight - rowH * 2) {
      scroller.scrollTop = Math.max(0, y - scroller.clientHeight / 2);
    }
  }

  /// 挿入カーソル・選んだノートの位置が画面の端を越えたらスクロールする(進む向きに余白を確保)
  revealTick(tick: number): void {
    const { scroller } = this;
    if (!scroller) return;
    const ix = KEY_W + tick * this.pxPerTick;
    const view = scroller.clientWidth;
    const left = scroller.scrollLeft;
    const margin = 60;
    if (ix > left + view - margin) {
      scroller.scrollLeft = ix - view * 0.3;
    } else if (ix < left + KEY_W + margin) {
      scroller.scrollLeft = Math.max(0, ix - view * 0.7);
    }
  }
}
