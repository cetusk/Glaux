// ドラムキットのマッピング(glaux-dsp の drum.rs の GM 配置と対応)。
// 将来: キットを差し替え可能にする際は、この定数を dsp 側のレジストリ
// (MCP list_params 経由)から供給する形に移行する。
import { tr } from "./i18n.svelte";

export interface DrumPiece {
  pitch: number;
  name: string;
  short: string;
  /** 真上から見た図での配置(viewBox 400x150) */
  cx: number;
  cy: number;
  r: number;
  kind: "drum" | "cymbal" | "pad";
}

/** 名前は表示の言語で返す(読むたびに選ぶ) */
function piece(ja: string, en: string, p: Omit<DrumPiece, "name">): DrumPiece {
  return {
    ...p,
    get name() {
      return tr(ja, en);
    },
  };
}

export const DRUM_PIECES: DrumPiece[] = [
  piece("クラッシュ", "Crash", { pitch: 49, short: "CR", cx: 70, cy: 46, r: 34, kind: "cymbal" }),
  piece("ハイハット(閉)", "Hi-hat (closed)", { pitch: 42, short: "HH", cx: 36, cy: 122, r: 22, kind: "cymbal" }),
  piece("ハイハット(開)", "Hi-hat (open)", { pitch: 46, short: "OH", cx: 86, cy: 145, r: 19, kind: "cymbal" }),
  piece("ハイタム", "High tom", { pitch: 48, short: "T1", cx: 163, cy: 55, r: 24, kind: "drum" }),
  piece("ミッドタム", "Mid tom", { pitch: 45, short: "T2", cx: 224, cy: 55, r: 27, kind: "drum" }),
  piece("フロアタム", "Floor tom", { pitch: 41, short: "FT", cx: 278, cy: 122, r: 32, kind: "drum" }),
  piece("ライド", "Ride", { pitch: 51, short: "RD", cx: 330, cy: 50, r: 38, kind: "cymbal" }),
  piece("スネア", "Snare", { pitch: 38, short: "SD", cx: 138, cy: 122, r: 28, kind: "drum" }),
  piece("キック", "Kick", { pitch: 36, short: "BD", cx: 197, cy: 128, r: 38, kind: "drum" }),
  piece("クラップ", "Clap", { pitch: 39, short: "CP", cx: 352, cy: 135, r: 20, kind: "pad" }),
];

const byPitch = new Map(DRUM_PIECES.map((p) => [p.pitch, p]));

/** GM のドラムの並びのうち、キットの絵に無い鍵盤の名前 [日本語, 英語] */
const GM_EXTRA: Record<number, [string, string]> = {
  35: ["キック 2", "Kick 2"],
  37: ["リムショット", "Side stick"],
  40: ["スネア 2", "Snare 2"],
  43: ["フロアタム(高)", "Floor tom (high)"],
  44: ["ハイハット(ペダル)", "Hi-hat (pedal)"],
  47: ["ミッドタム(低)", "Low-mid tom"],
  50: ["ハイタム(高)", "High tom 2"],
  52: ["チャイナ", "China"],
  53: ["ライド(カップ)", "Ride bell"],
  54: ["タンバリン", "Tambourine"],
  55: ["スプラッシュ", "Splash"],
  56: ["カウベル", "Cowbell"],
  57: ["クラッシュ 2", "Crash 2"],
  58: ["ビブラスラップ", "Vibraslap"],
  59: ["ライド 2", "Ride 2"],
  60: ["ボンゴ(高)", "High bongo"],
  61: ["ボンゴ(低)", "Low bongo"],
  62: ["コンガ(ミュート)", "Mute conga"],
  63: ["コンガ(高)", "Open conga"],
  64: ["コンガ(低)", "Low conga"],
  65: ["ティンバレス(高)", "High timbale"],
  66: ["ティンバレス(低)", "Low timbale"],
  67: ["アゴゴ(高)", "High agogo"],
  68: ["アゴゴ(低)", "Low agogo"],
  69: ["カバサ", "Cabasa"],
  70: ["マラカス", "Maracas"],
  71: ["ホイッスル(短)", "Short whistle"],
  72: ["ホイッスル(長)", "Long whistle"],
  73: ["ギロ(短)", "Short guiro"],
  74: ["ギロ(長)", "Long guiro"],
  75: ["クラベス", "Claves"],
  76: ["ウッドブロック(高)", "High woodblock"],
  77: ["ウッドブロック(低)", "Low woodblock"],
  78: ["クイーカ(ミュート)", "Mute cuica"],
  79: ["クイーカ", "Open cuica"],
  80: ["トライアングル(ミュート)", "Mute triangle"],
  81: ["トライアングル", "Open triangle"],
};

/** キットの絵の下に並べる追加のパッド(絵に無い鍵盤) */
export interface ExtraPad {
  pitch: number;
  name: string;
}

/**
 * 絵に無い鍵盤のパッドを、低い順に作る。`samples` は SFZ の鍵盤 → 録音のファイル(名前はファイル名から取る)、
 * `notes` はクリップで使っている鍵盤(楽器の定義に無くても、鳴っている所が見えるように出す)
 */
export function extraPads(samples: Map<number, string>, notes: Iterable<number>): ExtraPad[] {
  const pitches = [...new Set([...samples.keys(), ...notes])].filter((p) => !byPitch.has(p)).sort((a, b) => a - b);
  return pitches.map((pitch) => {
    const file = samples.get(pitch)?.split(/[\\/]/).pop()?.replace(/\.[a-z0-9]+$/i, "");
    const gm = GM_EXTRA[pitch];
    return { pitch, name: file || (gm ? tr(gm[0], gm[1]) : tr(`鍵盤 ${pitch}`, `Key ${pitch}`)) };
  });
}

export function drumName(pitch: number): DrumPiece | undefined {
  return byPitch.get(pitch);
}
