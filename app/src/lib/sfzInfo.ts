// SFZ の楽器の中身(鍵盤・録音・調整つまみ)の控え。音色エディタとピアノロールのドラムの絵が同じ結果を使う
// (大きなキットは調べるのに時間がかかるので、同じ楽器を何度も調べない)。曲を切り替えたら捨てる(songCaches.ts)。
// 失敗は覚えない(音源パックを取り込んでいる最中など、次に頼まれたら調べ直す)
import * as api from "./api";
import { PromiseCache } from "./fetchUtil";

const cache = new PromiseCache<api.SfzInspect>(32);

/** 調整つまみを変えていない状態の中身 */
export function sfzInfo(instrument: string): Promise<api.SfzInspect> {
  return cache.get(instrument, () => api.sfzInspect(instrument, {}));
}

export function clearSfzInfo(): void {
  cache.clear();
}
