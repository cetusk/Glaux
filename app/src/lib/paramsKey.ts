// つまみの一覧(get_track_params / get_master_params)の結果に関わる所の署名。
// 結果は音源・エフェクト・つながりだけで決まるので、ここが同じなら取り直さなくてよい。
import type { Project, ProjectEffect, Track } from "./types";

/** マスターを開いているときの ID(selection.svelte.ts の MASTER_FOCUS_ID と同じ) */
const MASTER = "__master__";

// CLAP のプラグインは、状態だけの変更が曲のデータに見えない(状態は省いて渡される)。中身が変わったトラックは
// 新しいオブジェクトで届くので、エフェクトの並び(配列)ごとに番号を振って見分ける
const serials = new WeakMap<object, number>();
let nextSerial = 0;
function serialOf(o: object): number {
  let n = serials.get(o);
  if (n === undefined) serials.set(o, (n = ++nextSerial));
  return n;
}

const LIVE = "live:";
const keys = new WeakMap<object, string>();

function keyOf(id: string, owner: object, device: Track["device"], effects: ProjectEffect[], links: unknown): string {
  let k = keys.get(owner);
  if (k === undefined) {
    const live = device?.type === "clap" || effects.some((e) => e.type === "clap");
    k = live ? `${LIVE}${id}:${serialOf(effects)}` : `${id}:${JSON.stringify([device ?? null, effects, links ?? null])}`;
    keys.set(owner, k);
  }
  return k;
}

export const trackParamsKey = (t: Track): string => keyOf(t.id, t, t.device, t.effects, t.fx_links);
export const masterParamsKey = (p: Project): string => keyOf(MASTER, p.master, null, p.master.effects, p.master.fx_links);
/** プラグインの今の値が入る一覧か(取っておかない。少し後にもう一度読む) */
export const isLiveKey = (key: string): boolean => key.startsWith(LIVE);
