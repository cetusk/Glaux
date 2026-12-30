// 「かんたん音色」(EasySoundPanel)の、画面をまたいで覚えておくこと。
// 音を鳴らして測るので数秒かかることがある。その間にトラックを切り替えたりパネルを閉じても、二重に走らせない
import { showError } from "./toast.svelte";

/** 探す / 選んだ音にする / 聞こえ方を変える / マクロを作る */
export type EasyJob = "find" | "use" | "shape" | "knobs";

export const easySound = $state<{ job: { kind: EasyJob; trackId: string } | null }>({ job: null });

/** 1 つずつ動かす。動いている間に頼まれたもの・失敗したもの(トーストで知らせる)は null */
export async function runEasyJob<T>(kind: EasyJob, trackId: string, failed: string, run: () => Promise<T>): Promise<T | null> {
  if (easySound.job) return null;
  easySound.job = { kind, trackId };
  try {
    return await run();
  } catch (e) {
    showError(failed, e);
    return null;
  } finally {
    easySound.job = null;
  }
}

// ---- 覚えておく選び方 ----
interface EasyPrefs {
  /** 足りない軸をエフェクトで補う */
  autoFx: boolean;
  /** 音色を選んだとき、感覚のマクロも作る */
  withKnobs: boolean;
}
const KEY = "glaux.easySound";

function load(): EasyPrefs {
  const base: EasyPrefs = { autoFx: true, withKnobs: false };
  try {
    const saved = JSON.parse(localStorage.getItem(KEY) ?? "{}") as Partial<EasyPrefs>;
    return { autoFx: saved.autoFx ?? base.autoFx, withKnobs: saved.withKnobs ?? base.withKnobs };
  } catch {
    return base;
  }
}

export const easyPrefs = $state<EasyPrefs>(load());

export function saveEasyPrefs(): void {
  try {
    localStorage.setItem(KEY, JSON.stringify(easyPrefs));
  } catch {
    // 保存できなくても動作には関係しない
  }
}
