// タイムラインの見出しの横幅(全トラック共通)とトラックの高さ。端をドラッグして変え、覚える
import {
  layoutMax,
  saveTimelineLayout,
  TIMELINE_HEAD_W,
  TIMELINE_TRACK_H,
  timelineLayout,
} from "./selection.svelte";

/// 見出しの幅のつかむ所にマウスが乗っている・ドラッグ中(幅は全トラック共通なので、列全体を光らせる)
export const widthGrip = $state({ hot: false });

/// 見出しの横幅(ウィンドウの大きさで抑えた値)
export const headWidth = (): number => Math.min(timelineLayout.headW, layoutMax("w"));

/// トラックの高さ(個別に変えていなければ既定の高さ)
export function trackHeight(id: string): number {
  return Math.min(timelineLayout.trackHeights[id] ?? timelineLayout.trackH, layoutMax("h"));
}

/// 見出しの右の端(幅。全トラック共通)・下の端(そのトラックの高さ)をドラッグして変える
export function startLayoutDrag(e: PointerEvent, what: "w" | "h", trackId?: string) {
  if (e.button !== 0) return;
  e.preventDefault();
  e.stopPropagation();
  const start = what === "w" ? e.clientX : e.clientY;
  const orig = what === "w" ? headWidth() : trackHeight(trackId ?? "");
  const r = { min: (what === "w" ? TIMELINE_HEAD_W : TIMELINE_TRACK_H).min, max: layoutMax(what) };
  if (what === "w") widthGrip.hot = true;
  const move = (ev: PointerEvent) => {
    const d = (what === "w" ? ev.clientX : ev.clientY) - start;
    const v = Math.round(Math.min(r.max, Math.max(r.min, orig + d)));
    if (what === "w") timelineLayout.headW = v;
    else if (trackId) timelineLayout.trackHeights[trackId] = v;
  };
  const up = () => {
    window.removeEventListener("pointermove", move);
    window.removeEventListener("pointerup", up);
    document.body.classList.remove(what === "w" ? "resizing-w" : "resizing-h");
    if (what === "w") widthGrip.hot = false;
    saveTimelineLayout();
  };
  document.body.classList.add(what === "w" ? "resizing-w" : "resizing-h");
  window.addEventListener("pointermove", move);
  window.addEventListener("pointerup", up);
}

export function resetLayout(what: "w" | "h", trackId?: string) {
  if (what === "w") timelineLayout.headW = TIMELINE_HEAD_W.def;
  else if (trackId) delete timelineLayout.trackHeights[trackId];
  saveTimelineLayout();
}
