// ピアノロールのキー操作(入力欄にフォーカスがあるときは欄に譲る)。
//
// マウス無しでノートを扱う: Tab / Shift+Tab(ノートの欄にフォーカスがあるとき)で選択を移し、↑/↓ で移調、
// Alt+←/→ で時間、Alt+Shift+←/→ で長さ。打ち込みは、←/→ で挿入カーソル、[ / ] で高さを決めて Enter。
// Tab は端のノートまで来るか、Esc を押した後は、ふつうに次の部品へ抜ける(閉じ込めない)
import { shouldYieldKey } from "./keys";
import type { ArtEntry } from "./pianoRollOps";
import type { Articulation } from "./types";

export interface RollKeyActions {
  /// ノートの欄(フォーカスを受ける Canvas)
  surface: HTMLElement | undefined;
  hasSelection: boolean;
  snapTicks: number;
  availableArts: ArtEntry[];
  copy: (cut: boolean) => void;
  paste: () => void;
  selectAll: () => void;
  /// 次・前のノートを選ぶ。移る先が無ければ false
  step: (dir: 1 | -1) => boolean;
  /// 選んだノートを時間・高さでずらす / 長さを変える(repeat = 押しっぱなしの繰り返し)
  nudge: (dt: number, dp: number, repeat: boolean) => void;
  stretch: (dt: number, repeat: boolean) => void;
  /// 打ち込む高さを半音ずらす
  movePitch: (dp: number) => void;
  moveInsert: (dt: number) => void;
  /// 挿入カーソルの所に、今の高さの音を入れる
  insert: () => void;
  articulation: (art: Articulation) => void;
  lock: () => void;
  quantize: (strength: number) => void;
  remove: () => void;
  /// Esc: 描いている途中・選択・画面を順に閉じる
  escape: () => void;
}

const ART_KEYS = new Set([
  "KeyM",
  "KeyS",
  "KeyA",
  "KeyV",
  "KeyB",
  "KeyT",
  "KeyP",
  "KeyO",
  "KeyG",
  "KeyD",
  "KeyH",
  "KeyR",
  "KeyF",
  "KeyC",
  "KeyX",
]);

/// Esc の後の Tab は、ノートを移らずに次の部品へ抜ける(フォーカスが外れたら戻す)
let tabLeaves = false;
export function resetTabLeaves() {
  tabLeaves = false;
}

export function handleRollKey(e: KeyboardEvent, a: RollKeyActions): void {
  if (shouldYieldKey(e)) return;
  const mod = e.ctrlKey || e.metaKey;
  const onSurface = e.target === a.surface;
  const vertical = e.code === "ArrowUp" ? 1 : e.code === "ArrowDown" ? -1 : 0;
  const horizontal = e.code === "ArrowRight" ? 1 : e.code === "ArrowLeft" ? -1 : 0;
  if (mod && e.code === "KeyC") {
    e.preventDefault();
    a.copy(false);
  } else if (mod && e.code === "KeyX") {
    e.preventDefault();
    a.copy(true);
  } else if (mod && e.code === "KeyV") {
    e.preventDefault();
    a.paste();
  } else if (mod && e.code === "KeyA") {
    // 全選択(以前はブラウザ既定の「文字の全選択」になっていた)
    e.preventDefault();
    a.selectAll();
  } else if (e.key === "Tab" && onSurface && !mod && !e.altKey) {
    if (tabLeaves || !a.step(e.shiftKey ? -1 : 1)) tabLeaves = false;
    else e.preventDefault();
  } else if (!mod && !e.altKey && (e.key === "[" || e.key === "]")) {
    // 括弧は配列で位置が違う(日本語配列では ] が BracketRight ではない)ので、文字で見る
    e.preventDefault();
    a.movePitch(e.key === "]" ? 1 : -1);
  } else if (vertical !== 0 && a.hasSelection) {
    // 選択中のノートを移調(Shift でオクターブ)
    e.preventDefault();
    a.nudge(0, vertical * (e.shiftKey ? 12 : 1), e.repeat);
  } else if (vertical !== 0 && !mod && !e.altKey) {
    // 何も選んでいなければ、打ち込む高さ
    e.preventDefault();
    a.movePitch(vertical * (e.shiftKey ? 12 : 1));
  } else if (e.altKey && horizontal !== 0 && a.hasSelection) {
    // 選択中のノートをスナップの幅ずつ前後へ(Shift で長さ)
    e.preventDefault();
    if (e.shiftKey) a.stretch(horizontal * a.snapTicks, e.repeat);
    else a.nudge(horizontal * a.snapTicks, 0, e.repeat);
  } else if (horizontal !== 0) {
    e.preventDefault();
    a.moveInsert(horizontal * a.snapTicks);
  } else if (e.key === "Enter" && !mod && !e.altKey && !e.shiftKey) {
    // ボタンなどにフォーカスがあるときの Enter は、そのボタンを押す操作
    if (e.repeat || !(onSurface || e.target === document.body)) return;
    e.preventDefault();
    a.insert();
  } else if (!mod && !e.altKey && ART_KEYS.has(e.code)) {
    // 奏法トグル(選択ノートに対して。この楽器で効くものだけ)
    if (!a.hasSelection) return;
    const entry = a.availableArts.find((x) => x.key === e.code.slice(3)); // "KeyM" → "M"
    if (!entry) return;
    e.preventDefault();
    a.articulation(entry.art);
  } else if (e.code === "KeyK" && !mod && !e.altKey) {
    // 固定(Keep): 選んだ音を AI が変えない音にする・外す
    if (!a.hasSelection) return;
    e.preventDefault();
    a.lock();
  } else if (e.code === "KeyQ" && !mod && !e.altKey) {
    // クオンタイズ(Shift で 50% = 人間味を残す)
    e.preventDefault();
    a.quantize(e.shiftKey ? 0.5 : 1);
  } else if (e.key === "Delete" || e.key === "Backspace") {
    e.preventDefault();
    a.remove();
  } else if (e.key === "Escape") {
    e.preventDefault();
    tabLeaves = onSurface;
    a.escape();
  }
}
