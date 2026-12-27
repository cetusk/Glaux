// パートどうしの音のぶつかり(glaux-core の clash。AI の check_clashes と同じ判定)。
// ピアノロールの印・タイムラインのルーラーの印に使う。取り直しは harmony と同じ扱い
import * as api from "./api";
import { createSigFetcher } from "./fetchUtil";
import { clashSig } from "./musicSig";
import { settings } from "./settings.svelte";
import type { Project } from "./types";

export interface ClashNoteView {
  track_id: string;
  track: string;
  clip_id: string;
  note_id: string;
  pitch: number;
  name: string;
  start: number;
  end: number;
}

export interface ClashSpanView {
  tick: number;
  len: number;
  a_clip: string;
  b_clip: string;
}

export interface ClashItem {
  severity: "warn" | "info";
  kind: "semitone" | "minor_ninth" | "low_mud";
  bar: number;
  beat: number;
  tick: number;
  len: number;
  a: ClashNoteView;
  b: ClashNoteView;
  chord?: string;
  off_chord?: "a" | "b" | "both";
  count: number;
  bars: number[];
  spans?: ClashSpanView[];
  message: string;
  hint: string;
}

export interface ClashView {
  tracks: string[];
  track_ids: string[];
  skipped: string[];
  clashes: ClashItem[];
  harsh: { bar: number; beat: number; tick: number; len: number; relative: number; chord?: string; message: string }[];
  summary: string;
}

export const clashStore = $state<{ view: ClashView | null }>({ view: null });

// 音符・拍子・ミュート・トラック名など、結果に関わる所が変わったときだけ取り直す。
// 編集が続くときは 400ms まとめる。取れなくても表示だけなので何もしない(次の編集で取り直す)
const fetcher = createSigFetcher<ClashView>({
  fetch: () => api.checkClashes(),
  apply: (v) => (clashStore.view = v),
  delay: 400,
});

/** 曲が変わったときに呼ぶ(ぶつかりに関わる所が同じなら何もしない) */
export function refreshClashes(project: Project) {
  fetcher.request(clashSig(project, settings.lang));
}

/** 出てくる所すべて(spans が無い古い応答では最初の所だけ) */
export function spansOf(c: ClashItem): ClashSpanView[] {
  return c.spans && c.spans.length > 0 ? c.spans : [{ tick: c.tick, len: c.len, a_clip: c.a.clip_id, b_clip: c.b.clip_id }];
}

/** 吹き出しの文(何と何が・どう直すか) */
export function clashTip(c: ClashItem): string {
  return `${c.message}\n${c.hint}`;
}
