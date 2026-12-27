// つまみの一覧の共有の取得口。インスペクター・ノード表示・オートメーションのレーンが同じトラックを同時に開いても、
// 問い合わせは 1 回にする。署名(paramsKey.ts)が同じ間は前の結果を使う。
import * as api from "./api";
import { LruMap } from "./fetchUtil";
import { isLiveKey } from "./paramsKey";
import { MASTER_FOCUS_ID } from "./selection.svelte";
import type { TrackParams } from "./types";

/** 対象(トラック ID か MASTER_FOCUS_ID)ごとに最新の 1 件 */
const cache = new LruMap<string, { key: string; p: Promise<TrackParams> }>(64);

export function clearTrackParams(): void {
  cache.clear();
}

/** つまみの一覧を取る(同じ署名なら共有する。失敗と、プラグインの今の値が入るものは取っておかない) */
export function loadTrackParams(id: string, key: string): Promise<TrackParams> {
  const hit = cache.get(id);
  if (hit?.key === key) return hit.p;
  const p = id === MASTER_FOCUS_ID ? api.getMasterParams() : api.getTrackParams(id);
  cache.set(id, { key, p });
  const drop = () => {
    if (cache.get(id)?.p === p) cache.delete(id);
  };
  p.then(() => isLiveKey(key) && drop(), drop);
  return p;
}

/** 一覧を取って渡す。プラグインの値の表示は、変更がプラグインに届いてから変わるので、少し後にもう一度だけ読む。
 *  返り値を呼ぶと、以後の応答を捨てる($effect の後始末に使う) */
export function followTrackParams(id: string, key: string, apply: (r: TrackParams) => void, fail: (e: unknown) => void): () => void {
  let stale = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const read = (again: boolean) =>
    loadTrackParams(id, key).then(
      (r) => {
        if (stale) return;
        apply(r);
        if (again && isLiveKey(key)) timer = setTimeout(() => void read(false), 800);
      },
      (e) => {
        if (!stale && again) fail(e);
      },
    );
  void read(true);
  return () => {
    stale = true;
    clearTimeout(timer);
  };
}
