// EQ(eq / eq8)の周波数特性。絵を描くために、裏側の係数の作り方(crates/glaux-dsp の effects.rs の SvfCoeffs と
// studio.rs の Eq8Band)と同じ式で、つまみの値から利得を求める。**裏側の式を変えたらここも合わせる**。
// ダイナミックなバンド(eq8 の range)は、動いていないときの形を出す(裏側の magnitude_db と同じ)。

export type BandType =
  | "bell"
  | "low_shelf"
  | "high_shelf"
  | "low_cut"
  | "high_cut"
  | "low_cut_24"
  | "high_cut_24"
  | "notch";

/** 1 バンドの値(つまみと同じ単位) */
export interface EqBand {
  type: BandType;
  freq: number;
  gain: number;
  q: number;
  on: boolean;
  stereo: "stereo" | "mid" | "side";
}

/** カットを「切ってある」とみなす端の周波数 */
export const CUT_OFF_LOW = 20;
export const CUT_OFF_HIGH = 20000;

export const hasGain = (t: BandType) => t === "bell" || t === "low_shelf" || t === "high_shelf";
export const isLowCut = (t: BandType) => t === "low_cut" || t === "low_cut_24";
export const isHighCut = (t: BandType) => t === "high_cut" || t === "high_cut_24";

/** カットが端にあって素通しになっている */
export function cutIsOff(b: Pick<EqBand, "type" | "freq">): boolean {
  return (isLowCut(b.type) && b.freq <= CUT_OFF_LOW) || (isHighCut(b.type) && b.freq >= CUT_OFF_HIGH);
}

// ---- SVF(台形積分)の係数: 出力 = m0·入力 + m1·バンドパス + m2·ローパス、g = tan(π·fc/sr)、k = 1/Q ----

interface Svf {
  g: number;
  k: number;
  m0: number;
  m1: number;
  m2: number;
}

const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));
const gOf = (sr: number, f: number) => Math.tan(Math.PI * clamp(f / sr, 0.0001, 0.49));

function bell(sr: number, f: number, q: number, db: number): Svf {
  const a = Math.pow(10, db / 40);
  const k = 1 / (Math.max(q, 0.1) * a);
  return { g: gOf(sr, f), k, m0: 1, m1: k * (a * a - 1), m2: 0 };
}

function lowShelf(sr: number, f: number, q: number, db: number): Svf {
  const a = Math.pow(10, db / 40);
  const k = 1 / Math.max(q, 0.1);
  return { g: gOf(sr, f) / Math.sqrt(a), k, m0: 1, m1: k * (a - 1), m2: a * a - 1 };
}

function highShelf(sr: number, f: number, q: number, db: number): Svf {
  const a = Math.pow(10, db / 40);
  const k = 1 / Math.max(q, 0.1);
  return { g: gOf(sr, f) * Math.sqrt(a), k, m0: a * a, m1: k * (1 - a) * a, m2: 1 - a * a };
}

function highPass(sr: number, f: number, q: number): Svf {
  const k = 1 / Math.max(q, 0.1);
  return { g: gOf(sr, f), k, m0: 1, m1: -k, m2: -1 };
}

function lowPass(sr: number, f: number, q: number): Svf {
  return { g: gOf(sr, f), k: 1 / Math.max(q, 0.1), m0: 0, m1: 0, m2: 1 };
}

function notch(sr: number, f: number, q: number): Svf {
  const k = 1 / Math.max(q, 0.1);
  return { g: gOf(sr, f), k, m0: 1, m1: -k, m2: 0 };
}

/** 周波数 f での利得(dB)。H = m0 + (m1·s + m2) / (s² + k·s + 1)、s = j·tan(π f / sr) / g */
function svfDb(c: Svf, sr: number, f: number): number {
  const w = Math.tan(Math.PI * clamp(f / sr, 0, 0.4999)) / Math.max(c.g, 1e-9);
  const dr = 1 - w * w;
  const di = c.k * w;
  const nr = c.m2;
  const ni = c.m1 * w;
  const d2 = dr * dr + di * di;
  const hr = c.m0 + (nr * dr + ni * di) / d2;
  const hi = (ni * dr - nr * di) / d2;
  return 10 * Math.log10(Math.max(hr * hr + hi * hi, 1e-20));
}

/** 4 次バターワースの 2 段の Q */
const BW4_Q = [0.541196, 1.306563];

/** バンド 1 つの段(24dB/oct のカットだけ 2 段)。切ってあれば空 */
function stagesOf(b: EqBand, sr: number): Svf[] {
  if (!b.on || cutIsOff(b)) return [];
  const f = Math.min(clamp(b.freq, 20, 20000), sr * 0.49);
  const q = clamp(b.q, 0.1, 18);
  const db = clamp(b.gain, -24, 24);
  const q2 = (BW4_Q[1] * q) / Math.SQRT1_2;
  switch (b.type) {
    case "bell":
      return [bell(sr, f, q, db)];
    case "low_shelf":
      return [lowShelf(sr, f, q, db)];
    case "high_shelf":
      return [highShelf(sr, f, q, db)];
    case "low_cut":
      return [highPass(sr, f, q)];
    case "high_cut":
      return [lowPass(sr, f, q)];
    case "low_cut_24":
      return [highPass(sr, f, BW4_Q[0]), highPass(sr, f, q2)];
    case "high_cut_24":
      return [lowPass(sr, f, BW4_Q[0]), lowPass(sr, f, q2)];
    case "notch":
      return [notch(sr, f, q)];
  }
}

/** `bands` を全部掛けた利得(dB)を、周波数ごとに求める */
export function responseDb(bands: EqBand[], freqs: number[], sr: number): number[] {
  const stages = bands.flatMap((b) => stagesOf(b, sr));
  return freqs.map((f) => stages.reduce((sum, c) => sum + svfDb(c, sr, f), 0));
}

// ---- 絵の横軸(対数の周波数) ----

export const F_MIN = 20;
export const F_MAX = 20000;
const SPAN = Math.log(F_MAX / F_MIN);

/** 周波数 → 横の位置(0〜1) */
export const freqToX = (f: number) => Math.log(clamp(f, F_MIN, F_MAX) / F_MIN) / SPAN;
/** 横の位置(0〜1)→ 周波数 */
export const xToFreq = (x: number) => F_MIN * Math.exp(clamp(x, 0, 1) * SPAN);

/** 履歴に残す値を、耳で違いの分からない細かさに丸める(周波数は有効 3 桁) */
export function roundFreq(f: number): number {
  const step = Math.pow(10, Math.max(-1, Math.floor(Math.log10(Math.max(f, 1))) - 2));
  return Number((Math.round(f / step) * step).toFixed(1));
}

/** 周波数の短い表示(1,240 Hz / 12.5 kHz) */
export function fmtFreq(f: number): string {
  if (f >= 10000) return `${(f / 1000).toFixed(1)} kHz`;
  return `${f >= 100 ? Math.round(f).toLocaleString("en-US") : f.toFixed(1)} Hz`;
}
