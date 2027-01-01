// 音量を抑えるエフェクト(compressor / sidechain / limiter / gate)の静特性(入力 dB → 出力 dB)。
// 式は裏側(crates/glaux-dsp の effects.rs・limiter.rs・studio.rs)と同じ。**裏側の式を変えたらここも合わせる**

export type DynKind = "compressor" | "analog_comp" | "sidechain" | "limiter" | "gate";
export const DYN_KINDS: readonly string[] = ["compressor", "analog_comp", "sidechain", "limiter", "gate"];
export const isDynKind = (name: string): name is DynKind => DYN_KINDS.includes(name);

/** コンプ(メイクアップの前): ソフトニー付きの折れ線 */
export function compressorOut(x: number, t: number, ratio: number, knee: number): number {
  const over = x - t;
  if (2 * over < -knee) return x;
  if (knee > 0 && 2 * Math.abs(over) <= knee) return x + ((1 / ratio - 1) * (over + knee / 2) ** 2) / (2 * knee);
  return t + over / ratio;
}

/** コンプの、入力 0dB での出力 `out0` から比(レシオ)を求める(曲線の右端をつかんで動かすとき)。
 *  しきい値が 0dB に近いと比が決まらないので null */
export function ratioFromEnd(out0: number, t: number, min: number, max: number): number | null {
  const over = -t;
  if (over < 0.5) return null;
  const rise = out0 - t;
  return rise <= over / max ? max : Math.min(max, Math.max(min, over / rise));
}

/** リミッター: 入力を持ち上げて、上限で止める */
export const limiterOut = (x: number, input: number, ceiling: number) => Math.min(x + input, ceiling);

/** ゲート: しきい値より小さい音を range だけ下げる(80 で無音) */
export const gateOut = (x: number, t: number, range: number) => (x > t ? x : range >= 80 ? -Infinity : x - range);

/** サイドチェイン: ソースの大きさがしきい値を超えている間、duck だけ沈める(いちばん沈んだときの形) */
export const duckOut = (x: number, t: number, duck: number) => (x > t ? x - duck : x);
