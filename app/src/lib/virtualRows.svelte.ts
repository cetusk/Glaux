// 高さがまちまちの長い一覧を、見えている分だけ描くための計算(履歴パネル)。
//
// 行の高さは、描いた行から実測して行の印(key)ごとに覚え、まだ描いていない行は見積もりの高さで置く。
// 見積もりが外れたり、上に行が増えたり、上の表示(知らせ・聴き比べ)が出入りしたりしても、
// 今見ている行が動かないように、スクロールの位置をその分だけ直す
import { untrack } from "svelte";

/// 見えている範囲の上下に余分に描く行数
const OVERSCAN = 8;

/// いちばん近い、縦にスクロールする親
function scrollParent(el: HTMLElement): HTMLElement {
  for (let p = el.parentElement; p; p = p.parentElement) {
    if (/auto|scroll/.test(getComputedStyle(p).overflowY)) return p;
  }
  return document.documentElement;
}

export class VirtualRows {
  private getKeys: () => string[];
  private gap: number;
  private estimate: number;

  /// 実測した高さ(行の印 → px)
  private heights = new Map<string, number>();
  /// 高さを測り直すたびに増やす(Map はリアクティブではないので)
  private measured = $state(0);
  /// 一覧の上端から見た、見えている範囲の上端と高さ
  private top = $state(0);
  private view = $state(400);

  private list: HTMLElement | null = null;
  private scroller: HTMLElement | null = null;
  /// 今見ている行(見えている範囲の上端に掛かる行)と、その行の中での位置。一覧の頭が見えているときは null
  private anchor: { key: string; delta: number } | null = null;
  private atBottom = false;
  private lastScrollTop = 0;

  /// `getKeys`: 全部の行の印(重ならないこと)、`gap`: 行の間、`estimate`: まだ測っていない行の高さ
  constructor(getKeys: () => string[], gap: number, estimate: number) {
    this.getKeys = getKeys;
    this.gap = gap;
    this.estimate = estimate;
    // 行の並び・高さが変わったら(描いた後に)、見ている行の位置を保つ
    $effect(() => {
      void this.offsets;
      untrack(() => this.keep());
    });
  }

  /// 各行の上端の位置(最後の要素 = 全体の高さ + gap)
  private offsets = $derived.by(() => {
    void this.measured;
    const keys = this.getKeys();
    const out = new Float64Array(keys.length + 1);
    for (let i = 0; i < keys.length; i++) out[i + 1] = out[i] + (this.heights.get(keys[i]) ?? this.estimate) + this.gap;
    return out;
  });

  private index = $derived.by(() => new Map(this.getKeys().map((k, i) => [k, i])));

  /// `y` に掛かる行の番号
  private rowAt(y: number): number {
    const o = this.offsets;
    let lo = 0;
    let hi = Math.max(0, o.length - 2);
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (o[mid] <= y) lo = mid;
      else hi = mid - 1;
    }
    return lo;
  }

  /// 描く行の範囲 [start, end) と、その上下に空ける高さ
  range = $derived.by(() => {
    const n = this.offsets.length - 1;
    if (n <= 0) return { start: 0, end: 0, before: 0, after: 0 };
    const start = Math.max(0, this.rowAt(this.top) - OVERSCAN);
    const end = Math.min(n, this.rowAt(this.top + this.view) + 1 + OVERSCAN);
    return { start, end, before: this.offsets[start], after: this.offsets[n] - this.offsets[end] };
  });

  /// スクロールの位置を読み、今見ている行を覚える
  private read() {
    const { list, scroller } = this;
    if (!list || !scroller) return;
    const top = scroller.getBoundingClientRect().top + scroller.clientTop - list.getBoundingClientRect().top;
    this.top = top;
    this.view = scroller.clientHeight;
    this.lastScrollTop = scroller.scrollTop;
    this.atBottom = scroller.scrollTop + scroller.clientHeight >= scroller.scrollHeight - 2;
    const keys = this.getKeys();
    if (top <= 0 || keys.length === 0) {
      this.anchor = null;
      return;
    }
    const i = this.rowAt(top);
    this.anchor = { key: keys[i], delta: top - this.offsets[i] };
  }

  /// 見ている行が同じ所に来るようにスクロールの位置を直す
  private keep() {
    const { list, scroller, anchor } = this;
    if (!list || !scroller) return;
    // 覚えた後に人がスクロールしていれば、そちらを優先する
    if (anchor && scroller.scrollTop === this.lastScrollTop) {
      const i = this.index.get(anchor.key);
      if (this.atBottom) scroller.scrollTop = scroller.scrollHeight;
      else if (i !== undefined) {
        const now = scroller.getBoundingClientRect().top + scroller.clientTop - list.getBoundingClientRect().top;
        const d = this.offsets[i] + anchor.delta - now;
        if (Math.abs(d) >= 1) scroller.scrollTop += d;
      }
    }
    this.read();
  }

  /// 一覧の要素に付ける(use:rows.attach)
  attach = (list: HTMLElement) => {
    this.list = list;
    const scroller = (this.scroller = scrollParent(list));
    const onScroll = () => this.read();
    scroller.addEventListener("scroll", onScroll, { passive: true });
    let width = list.clientWidth;
    const ro = new ResizeObserver(() => {
      // 幅が変わると折り返しが変わるので、測った高さを捨てる(描いている行はすぐ測り直される)
      if (list.clientWidth !== width) {
        width = list.clientWidth;
        this.heights.clear();
        for (const el of list.children) this.store(el as HTMLElement);
        this.measured++;
      }
      this.keep();
    });
    ro.observe(scroller);
    // 一覧の上の表示(知らせ・聴き比べ)の出入り
    if (list.parentElement) ro.observe(list.parentElement);
    this.read();
    return {
      destroy: () => {
        scroller.removeEventListener("scroll", onScroll);
        ro.disconnect();
        this.rowObserver.disconnect();
        this.list = this.scroller = null;
      },
    };
  };

  private store(el: HTMLElement): boolean {
    const key = el.dataset.key;
    const h = el.getBoundingClientRect().height;
    if (!key || h === 0 || this.heights.get(key) === h) return false;
    this.heights.set(key, h);
    return true;
  }

  private rowObserver = new ResizeObserver((es) => {
    let changed = false;
    for (const e of es) if (this.store(e.target as HTMLElement)) changed = true;
    if (changed) this.measured++;
  });

  /// 描いた行に付ける(use:rows.measure。要素には data-key を付けておく)
  measure = (el: HTMLElement) => {
    this.rowObserver.observe(el);
    return { destroy: () => this.rowObserver.unobserve(el) };
  };
}
