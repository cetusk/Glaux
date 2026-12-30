// 聞こえ方の 16 の軸(名前・説明・まとまり)。「かんたん音色」のスライダーと、感覚のマクロの表示に使う。
// 正は glaux-engine の perceptual.rs の AXES(キー・名前・説明・まとまりがそろっているかは app/src-tauri の試験が見る)
import { isEn, tr } from "./i18n.svelte";

export type SenseGroup = "tone" | "texture" | "envelope" | "space_motion";

export interface SenseAxis {
  key: string;
  group: SenseGroup;
  ja: string;
  en: string;
  descJa: string;
  descEn: string;
}

const axis = (group: SenseGroup, key: string, ja: string, en: string, descJa: string, descEn: string): SenseAxis => ({ key, group, ja, en, descJa, descEn });

export const SENSE_AXES: SenseAxis[] = [
  axis("tone", "brightness", "明るさ", "Brightness", "上げると明るく抜ける、下げるとこもって暗い", "Up: bright and open. Down: dark and muffled"),
  axis("tone", "body", "太さ", "Body", "上げると低域と厚みが増す、下げると細く軽い", "Up: fuller lows and weight. Down: thin and light"),
  axis("tone", "presence", "存在感", "Presence", "上げると 1〜5 kHz が前に出て聞き取りやすい、下げると奥へ引っ込む", "Up: 1–5 kHz steps forward and is easy to hear. Down: sits back"),
  axis("tone", "air", "空気感", "Air", "上げると 6 kHz より上のきらめき・息づかいが増える、下げると落ち着いて丸い", "Up: more sparkle and breath above 6 kHz. Down: calm and round"),
  axis("texture", "grit", "歪み", "Grit", "上げると倍音が増えてざらつく・攻撃的、下げるとクリーン", "Up: more harmonics, rough and aggressive. Down: clean"),
  axis("texture", "resonance", "クセ", "Resonance", "上げると鼻にかかった共鳴・うなるような山が立つ、下げると平らで素直", "Up: nasal, growling peaks. Down: flat and plain"),
  axis("texture", "metallic", "金属感", "Metallic", "上げると鐘・金属のような濁った響き、下げると澄んだ倍音", "Up: clangy like bells or metal. Down: pure harmonics"),
  axis("texture", "noise", "ノイズ感", "Noise", "上げると息・砂のようなノイズが混ざる、下げると純粋な音程", "Up: breathy, sandy noise mixed in. Down: pure pitch"),
  axis("envelope", "attack", "アタック", "Attack", "上げると立ち上がりが速く鋭い、下げるとふわっと柔らかい", "Up: fast, sharp onset. Down: soft and gentle"),
  axis("envelope", "punch", "パンチ", "Punch", "上げると頭の一撃が強く弾む、下げると平らで詰まった音", "Up: a strong, bouncy hit. Down: flat and dense"),
  axis("envelope", "decay", "伸び", "Decay", "上げると押している間よく伸びる、下げるとすぐ減衰して短く切れる", "Up: keeps ringing while held. Down: dies away quickly"),
  axis("envelope", "release", "余韻", "Release", "上げると指を離した後も長く残る、下げるとすぐ止まる", "Up: lingers after the note ends. Down: stops right away"),
  axis("space_motion", "detune", "厚み", "Detune", "上げるとユニゾンのように重なって分厚い、下げると 1 本の細い音", "Up: thick, like stacked voices. Down: a single thin voice"),
  axis("space_motion", "motion", "動き", "Motion", "上げると揺らぎ・うねりが増える、下げると止まった音", "Up: more wobble and movement. Down: still"),
  axis("space_motion", "width", "広がり", "Width", "上げると左右に広がる、下げると中央に集まる", "Up: spreads left and right. Down: gathers in the center"),
  axis("space_motion", "space", "空間", "Space", "上げると響きが増えて遠く、下げると近く乾いた音", "Up: more reverb and distance. Down: close and dry"),
];

/** ふだん使う 8 つ(set_character が何も指定されないときに作るものと同じ) */
export const BASIC_AXES = ["brightness", "body", "motion", "width", "space", "attack", "grit", "release"];

const BY_KEY = new Map(SENSE_AXES.map((a) => [a.key, a]));

export const axisLabel = (a: SenseAxis): string => tr(a.ja, a.en);
export const axisDesc = (a: SenseAxis): string => tr(a.descJa, a.descEn);
/** キーから名前へ(知らないキーはそのまま) */
export function axisName(key: string): string {
  const a = BY_KEY.get(key);
  return a ? axisLabel(a) : key;
}

/** マクロの名前から、感覚の軸のもの(set_character は日本語の名前で作る)。ほかのマクロなら undefined */
export const axisOfMacro = (name: string): SenseAxis | undefined => SENSE_AXES.find((a) => a.ja === name || a.en === name);
/** マクロの表示名 */
export function macroLabel(name: string): string {
  const a = isEn() ? axisOfMacro(name) : undefined;
  return a ? a.en : name;
}

export function groupLabel(g: SenseGroup): string {
  switch (g) {
    case "tone":
      return tr("音色", "Tone");
    case "texture":
      return tr("質感", "Texture");
    case "envelope":
      return tr("時間", "Time");
    case "space_motion":
      return tr("動き・空間", "Motion & space");
  }
}
