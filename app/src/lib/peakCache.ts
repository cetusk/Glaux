// 音声クリップの波形(表示用のピーク)の控え。画面のどこで描いても・一度外れて戻っても、同じ波形は取り直さない。
// 曲を切り替えたら捨てる(songCaches.ts)
import { PromiseCache } from "./fetchUtil";

export type Peaks = [number, number][];

/** クリップ 1 つの 1 段階で最大 1024 点。256 件で数 MB */
export const peakCache = new PromiseCache<Peaks>(256);

/**
 * 表示の幅(CSS px)から、取りに行く点の数を決める。拡大・縮小で 1px 変わるたびに取り直さないように、
 * 倍の幅までを 8 段に丸める(切り捨て。1 点が 1px より細くならず、棒が重ならない)。幅が決まっていなければ 0
 */
export function peakBuckets(width: number): number {
  const w = Math.round(width);
  if (!(w > 0)) return 0;
  if (w <= 8) return 8;
  if (w >= 1024) return 1024;
  const step = Math.max(1, 2 ** (Math.floor(Math.log2(w)) - 3));
  return Math.floor(w / step) * step;
}
