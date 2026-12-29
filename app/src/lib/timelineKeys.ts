// タイムラインのキー操作(ピアノロール表示中・入力中はピアノロール / 入力欄に譲る)。
//
// マウス無しでクリップを扱う: [ / ](どこでも)と Tab / Shift+Tab(タイムラインにフォーカスがあるとき)で選択を移し、
// Alt+←/→ で移動、Alt+Shift+←/→ で右端の長さ、Enter でピアノロール、Delete で削除。
// Tab は並びの端まで来るか、Esc を押した後は、ふつうに次の部品へ抜ける(閉じ込めない)
import { shouldYieldKey } from "./keys";
import { pianoRollStore, soundEditorStore } from "./selection.svelte";
import { settingsUi } from "./settings.svelte";
import type { ClipPos, TimelineSelection } from "./timelineSelection.svelte";
import type { Project } from "./types";

/// 曲の中のクリップの並び: トラックの上から順に、同じトラックの中は時間の順
export function clipOrder(project: Project): ClipPos[] {
  return project.tracks.flatMap((track) =>
    [...track.clips].sort((a, b) => a.start - b.start).map((clip) => ({ track, clip })),
  );
}

/// `current` の次(dir = 1)・前(-1)のクリップ。何も選んでいなければ端から。`wrap` = 端まで行ったら反対の端へ
export function stepClip(order: ClipPos[], current: string | null, dir: 1 | -1, wrap: boolean): ClipPos | null {
  if (order.length === 0) return null;
  const i = current === null ? -1 : order.findIndex((c) => c.clip.id === current);
  if (i < 0) return dir > 0 ? order[0] : order[order.length - 1];
  const next = i + dir;
  if (next >= 0 && next < order.length) return order[next];
  return wrap ? order[(next + order.length) % order.length] : null;
}

export interface TimelineKeyContext {
  root: HTMLElement | undefined;
  sel: TimelineSelection;
  project: Project;
  /// 開いているメニューを閉じる。閉じた物があれば true
  closeMenus: () => boolean;
  deleteSelectedTracks: () => void;
  deleteSelectedClips: () => void;
  copy: (cut: boolean) => void;
  paste: () => void;
  duplicate: () => void;
  split: () => void;
  /// キー操作で次・前のクリップを選ぶ。移る先が無ければ false
  step: (dir: 1 | -1, wrap: boolean) => boolean;
  /// 選んだクリップを格子 1 つ分動かす / 右端を伸び縮みさせる(repeat = 押しっぱなしの繰り返し)
  nudge: (what: "move" | "resize", dir: 1 | -1, repeat: boolean) => void;
  open: () => void;
  /// 読み上げに伝える(全選択・選択を外した)
  announceSelection: () => void;
}

/// Esc の後の Tab は、クリップを移らずに次の部品へ抜ける(フォーカスが外れたら戻す)
let tabLeaves = false;
export function resetTabLeaves() {
  tabLeaves = false;
}

export function handleTimelineKey(e: KeyboardEvent, c: TimelineKeyContext): void {
  // 開いているメニューは Esc で閉じる(メニュー内の入力欄にフォーカスがあっても)
  if (e.key === "Escape" && c.closeMenus()) {
    e.preventDefault();
    return;
  }
  if (shouldYieldKey(e)) return;
  if (pianoRollStore.focus) return;
  const { sel } = c;
  const mod = e.ctrlKey || e.metaKey;
  if (!mod && !e.defaultPrevented && !soundEditorStore.trackId && !settingsUi.open && stepKeys(e, c)) return;

  // 選んだトラック: Delete でまとめて削除、Esc で選択を外す
  if (sel.tracks.size > 0 && sel.clips.size === 0) {
    if (e.key === "Delete" || e.key === "Backspace") {
      e.preventDefault();
      c.deleteSelectedTracks();
      return;
    }
    if (e.key === "Escape") {
      sel.tracks = new Set();
      return;
    }
  }
  if (mod && e.code === "KeyA" && sel.tracks.size > 0 && sel.clips.size === 0) {
    // トラックを選んでいるときは、トラックを全部選ぶ
    e.preventDefault();
    sel.tracks = new Set(c.project.tracks.map((t) => t.id));
  } else if (mod && e.code === "KeyA") {
    e.preventDefault();
    sel.pick(sel.allClips().map((x) => x.clip.id));
    c.announceSelection();
  } else if (sel.clips.size === 0 && !(mod && e.code === "KeyV")) {
    return;
  } else if (e.key === "Delete" || e.key === "Backspace") {
    e.preventDefault();
    c.deleteSelectedClips();
  } else if (mod && e.code === "KeyC") {
    e.preventDefault();
    c.copy(false);
  } else if (mod && e.code === "KeyX") {
    e.preventDefault();
    c.copy(true);
  } else if (mod && e.code === "KeyV") {
    e.preventDefault();
    c.paste();
  } else if (mod && e.code === "KeyD") {
    e.preventDefault();
    c.duplicate();
  } else if (!mod && !e.altKey && e.code === "KeyS") {
    e.preventDefault();
    c.split();
  } else if (e.key === "Escape") {
    sel.pick([]);
    c.announceSelection();
  }
}

/// クリップを選ぶ・動かす・開くキー。使ったら true
function stepKeys(e: KeyboardEvent, c: TimelineKeyContext): boolean {
  const onRoot = e.target === c.root;
  if (e.key === "Escape") tabLeaves = onRoot;
  // 括弧は配列で位置が違う(日本語配列では ] が BracketRight ではない)ので、文字で見る
  if (!e.altKey && (e.key === "[" || e.key === "]")) {
    e.preventDefault();
    tabLeaves = false;
    c.step(e.key === "]" ? 1 : -1, true);
    return true;
  }
  if (e.key === "Tab" && onRoot && !e.altKey) {
    if (tabLeaves || !c.step(e.shiftKey ? -1 : 1, false)) tabLeaves = false;
    else e.preventDefault();
    return true;
  }
  if (c.sel.clips.size === 0) return false;
  if (e.altKey && (e.code === "ArrowLeft" || e.code === "ArrowRight")) {
    e.preventDefault();
    c.nudge(e.shiftKey ? "resize" : "move", e.code === "ArrowRight" ? 1 : -1, e.repeat);
    return true;
  }
  // ボタンなどにフォーカスがあるときの Enter は、そのボタンを押す操作
  if (e.key === "Enter" && !e.altKey && !e.shiftKey && !e.repeat && (onRoot || e.target === document.body)) {
    e.preventDefault();
    c.open();
    return true;
  }
  return false;
}
