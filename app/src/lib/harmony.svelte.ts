// 曲のキーと小節ごとのコード(ノートからの推定)。ヘッダーのキー、ルーラーのコード、ピアノロールのスケール外の行に使う。
import * as api from "./api";
import { createSigFetcher } from "./fetchUtil";
import { harmonySig } from "./musicSig";
import type { Project } from "./types";

export interface HarmonyView {
  key: { name: string; tonic: number; mode: string; confidence: number } | null;
  chords: { bar: number; tick: number; chord: string; confidence: number }[];
  /** キーのスケールの音(ピッチクラス 0..11。C = 0)。キーが無ければ空 */
  scale: number[];
}

export const harmonyStore = $state<{ view: HarmonyView | null }>({ view: null });

// 音符・拍子・ドラムかどうかが変わったときだけ取り直す(音量・ミュート・音色の変更では取り直さない)。
// 編集が続くときは 400ms まとめる。取れなくても表示だけなので何もしない(次の編集で取り直す)
const fetcher = createSigFetcher<HarmonyView>({
  fetch: () => api.harmony(),
  apply: (v) => (harmonyStore.view = v),
  delay: 400,
});

/** 曲が変わったときに呼ぶ(和音に関わる所が同じなら何もしない) */
export function refreshHarmony(project: Project) {
  fetcher.request(harmonySig(project));
}
