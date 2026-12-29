// トラックの並べ替え: 見出しのつまみをつかんで上下にドラッグ / メニューの「上へ・下へ」。
// 保存の往復を待たずに並びを先に画面へ反映し、animate:flip で滑らかに入れ替える
import * as api from "./api";
import { tr } from "./i18n.svelte";
import type { Project, Track } from "./types";

export class TrackReorder {
  private getProject: () => Project;
  /// 先に反映している並び(トラック ID)。実際の並びが追いついたら外す
  private optimisticOrder = $state<string[] | null>(null);
  private optimisticTimer: ReturnType<typeof setTimeout> | undefined;
  /// つかんだトラックはポインターについて動き、ほかのトラックはすき間を空けるように滑る。
  /// 離すと、並びを先に画面へ反映して(reorder)、つかんだトラックは今の位置から収まる所へ滑り込む
  drag = $state<{ id: string; from: number; to: number; dy: number; h: number } | null>(null);

  constructor(getProject: () => Project) {
    this.getProject = getProject;
    $effect(() => {
      const order = this.optimisticOrder;
      if (order && getProject().tracks.map((t) => t.id).join() === order.join()) this.optimisticOrder = null;
    });
  }

  /// 画面に出す並び
  shown = $derived.by((): Track[] => {
    const tracks = this.getProject().tracks;
    const order = this.optimisticOrder;
    if (!order) return tracks;
    const byId = new Map(tracks.map((t) => [t.id, t]));
    const list = order.map((id) => byId.get(id)).filter((t): t is Track => !!t);
    // その間にトラックが足された・消されたときは実際の並びに戻す
    return list.length === tracks.length ? list : tracks;
  });

  reorder(id: string, to: number) {
    const ids = this.getProject().tracks.map((t) => t.id);
    const from = ids.indexOf(id);
    if (from < 0 || to === from) return;
    ids.splice(from, 1);
    ids.splice(to, 0, id);
    this.optimisticOrder = ids;
    clearTimeout(this.optimisticTimer);
    this.optimisticTimer = setTimeout(() => (this.optimisticOrder = null), 3000);
    const name = this.getProject().tracks[from]?.name ?? tr("トラック", "Track");
    api
      .applyEdit(
        [{ op: "move_track", id, to_index: to }],
        tr(`${name} を ${to + 1} 番目へ移動`, `Move ${name} to position ${to + 1}`),
      )
      .catch(() => (this.optimisticOrder = null));
  }

  onGripDown(e: PointerEvent, root: HTMLElement | undefined, track: Track, ti: number) {
    if (e.button !== 0 || !root) return;
    e.preventDefault();
    e.stopPropagation();
    const blocks = [...root.querySelectorAll<HTMLElement>(".track-block")];
    const rects = blocks.map((b) => b.getBoundingClientRect());
    const self = rects[ti];
    if (!self) return;
    const startY = e.clientY;
    this.drag = { id: track.id, from: ti, to: ti, dy: 0, h: self.height };
    const move = (ev: PointerEvent) => {
      if (!this.drag) return;
      const dy = ev.clientY - startY;
      // つかんだトラックの中心より上にある(ほかの)トラックの数 = 新しい位置
      const center = self.top + self.height / 2 + dy;
      const to = rects.filter((r, i) => i !== ti && r.top + r.height / 2 < center).length;
      this.drag = { ...this.drag, dy, to };
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      const d = this.drag;
      this.drag = null;
      if (!d) return;
      if (d.to !== d.from) {
        this.reorder(d.id, d.to);
      } else if (d.dy !== 0) {
        // 動かさなかったときは元の位置へ滑って戻る
        blocks[ti]?.animate([{ transform: `translateY(${d.dy}px)` }, { transform: "none" }], {
          duration: 160,
          easing: "ease-out",
        });
      }
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  }

  /// ドラッグ中の各トラックのずれ(つかんだトラックはポインターの分、間のトラックはすき間の分)
  dragShift(ti: number): number {
    const d = this.drag;
    if (!d) return 0;
    if (ti === d.from) return d.dy;
    if (d.from < d.to && ti > d.from && ti <= d.to) return -d.h;
    if (d.to < d.from && ti >= d.to && ti < d.from) return d.h;
    return 0;
  }
}
