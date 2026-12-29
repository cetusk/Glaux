// アプリ全体のキー操作(どの画面でも効くもの)。入力欄にフォーカスがあるときは欄に譲る(keys.ts)
// Space: 再生/一時停止, ←/→: 前/次の小節頭, Home/End: 先頭/終端, L: ループ, Ctrl+Z / Ctrl+Y: 取り消し / やり直し
import { dropImeSpace, shouldYieldKey } from "./keys";
import { pianoRollStore } from "./selection.svelte";
import type { TransportControl } from "./transportControl.svelte";

export interface AppKeyActions {
  control: TransportControl;
  undo: () => void;
  redo: () => void;
  /// Esc: 開いている画面(設定・書き出し)を閉じる。閉じた物があれば true
  closeDialog: () => boolean;
}

export function handleAppKey(e: KeyboardEvent, a: AppKeyActions): void {
  if (e.key === "Escape" && a.closeDialog()) {
    e.preventDefault();
    return;
  }
    if (shouldYieldKey(e)) return;
    if ((e.ctrlKey || e.metaKey) && e.code === "KeyZ") {
      e.preventDefault();
      if (e.shiftKey) a.redo();
      else a.undo();
      return;
    }
    if ((e.ctrlKey || e.metaKey) && e.code === "KeyY") {
      e.preventDefault();
      a.redo();
      return;
    }
    switch (e.code) {
      case "Space":
        e.preventDefault();
        dropImeSpace(e);
        a.control.togglePlay();
        break;
      case "KeyL":
        if (e.ctrlKey || e.metaKey || e.altKey) break;
        // ピアノロールを開いているときは奏法キーと同系統の扱いにせず、そのままトグル
        e.preventDefault();
        a.control.toggleLoop();
        break;
      case "ArrowLeft":
        // ピアノロール表示中は挿入カーソル移動(PianoRoll 側)に譲る
        // Alt+矢印は、選んだクリップの移動・長さ(Timeline 側)
        if (pianoRollStore.focus || e.altKey) return;
        e.preventDefault();
        a.control.prevBar();
        break;
      case "ArrowRight":
        // Alt+矢印は、選んだクリップの移動・長さ(Timeline 側)
        if (pianoRollStore.focus || e.altKey) return;
        e.preventDefault();
        a.control.nextBar();
        break;
      case "Home":
        e.preventDefault();
        a.control.seekStart();
        break;
      case "End":
        e.preventDefault();
        a.control.seekEnd();
        break;
    }
}
