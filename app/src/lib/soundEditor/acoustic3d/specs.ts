import { add, clamp, finite, lerp3, scale } from './math3d';
import type { Bounds3, Vec3 } from './math3d';

/** studio_mic.rs の定数。原点は部屋の左手前床、楽器相対座標とは区別する。 */
export const HEIGHT = 1.1, BACK = 0.9, ROOM_BACK = 1.8, ROOM_HALF = 0.6, PROX = 0.4, PROX_R0 = 0.05;
export const ROOM_IDS = ['dead_booth', 'wood_room', 'drum_room', 'dry_close'] as const;
export const MIKING_IDS = ['mono_close', 'xy', 'ortf', 'ab_spaced', 'ms'] as const;
export const MIC_IDS = ['condenser', 'ribbon', 'dynamic', 'small_diaphragm'] as const;
export const POLAR_IDS = ['omni', 'cardioid', 'figure8', 'supercardioid'] as const;
export type RoomId = typeof ROOM_IDS[number];
export type MikingId = typeof MIKING_IDS[number];
export type MicId = typeof MIC_IDS[number];
export type PolarId = typeof POLAR_IDS[number];
export type InstrumentId = 'acoustic_string' | 'acoustic_bow' | 'acoustic_wind' | 'acoustic_perc';
export const ROOM_MIC_DEFAULTS: Readonly<Record<InstrumentId,number>> = {acoustic_string:.12,acoustic_bow:.2,acoustic_wind:.15,acoustic_perc:.2};
/** size は物理的な頂点倍率ではなく、Rust の共鳴周波数倍率。 */
export const percussionBodyScale = (size:number) => 1.7 ** (1-2*clamp(size,0,1));
export interface RoomSpec { dims: Vec3; rt60: number; cut: Vec3; surface: Vec3; late_cut: number; reflections: boolean; wallMaterial: string; panelCount: number }
const booth: RoomSpec = { dims: [3.2, 3.8, 2.5], rt60: 0.18, cut: [2500, 3500, 2200], surface: [0.7, 0.9, 0.6], late_cut: 7000, reflections: true, wallMaterial: '吸音布', panelCount: 10 };
export const ROOMS: Readonly<Record<RoomId, RoomSpec>> = {
  dead_booth: booth,
  wood_room: { dims: [5.2, 6.5, 3.2], rt60: 0.38, cut: [6500, 9000, 5000], surface: [0.8, 0.95, 0.75], late_cut: 9500, reflections: true, wallMaterial: '木', panelCount: 4 },
  drum_room: { dims: [6.5, 8, 4.2], rt60: 0.48, cut: [8500, 8000, 7000], surface: [0.85, 0.95, 0.85], late_cut: 11000, reflections: true, wallMaterial: '硬質壁', panelCount: 6 },
  dry_close: { ...booth, reflections: false, wallMaterial: '計算用仮想室', panelCount: 0 },
};
export function roomBounds(room: RoomId): Bounds3 { return { min: [0, 0, 0], max: ROOMS[room].dims }; }
export function instrumentOrigin(room: RoomId): Vec3 { const [w, d] = ROOMS[room].dims; return [0.43 * w, d - BACK, HEIGHT]; }
export interface SourcePoint { name: string; pos: Vec3; directivity_hf: number }
export function sourceWorldPosition(source: SourcePoint, room: RoomId): Vec3 {
  const p = add(instrumentOrigin(room), source.pos); return p.map((x, i) => clamp(x, 0.05, ROOMS[room].dims[i] - 0.05)) as unknown as Vec3;
}
export interface StudioDefaults { room: RoomId; miking: MikingId; mic: MicId; distance_m: number }
export type ActionParameter = 'pluck_pos' | 'bow_position' | 'strike_pos';
export interface ActionSpec {
  parameter: ActionParameter;
  /** DSP の既定位置。pluck_pos の 0 は auto なので正規化位置とは別。 */
  defaultValue: number;
  reference: number | Vec3;
  bridge: Vec3;
  end: Vec3;
}
export interface InstrumentSpec {
  id: ModelId; instrument: InstrumentId; rustSpec: string;
  /** 外形と弦長は視覚用の実寸設計値。Rust は外形寸法を定義していない。 */
  dimensions: Vec3;
  dimensionsSource: 'visual_reference';
  sources: readonly SourcePoint[];
  studio: StudioDefaults;
  action: ActionSpec | null;
}
export const MODEL_IDS = ['grand_piano', 'upright_piano', 'steel_guitar', 'nylon_guitar', 'upright_bass', 'violin', 'viola', 'cello', 'contrabass', 'flute', 'clarinet', 'saxophone', 'trumpet', 'french_horn', 'snare_drum', 'kick_tom', 'cymbal', 'timpani', 'marimba_vibe', 'wood_metal_hit', 'footstep_scrape', 'mechanical_foley'] as const;
export type ModelId = typeof MODEL_IDS[number];
type PointData = readonly [number, number, number, number];
function spec(id: ModelId, family: 'string' | 'bow' | 'wind' | 'perc', rustSpec: string, dimensions: Vec3, pts: readonly PointData[], names: readonly string[], studio: readonly [RoomId, MikingId, MicId, number], reference: number | Vec3 = 0): InstrumentSpec {
  const parameter = family === 'string' ? 'pluck_pos' : family === 'bow' ? 'bow_position' : 'strike_pos';
  const guitar = id.includes('guitar'), piano = id.includes('piano');
  let bridge: Vec3 = [0, -dimensions[1] / 2 - 0.015, 0], end: Vec3 = [0, bridge[1], dimensions[2] * 0.65];
  if (guitar) { bridge = [0.2, -0.065, 0]; end = [-0.45, -0.065, 0.13]; }
  if (piano) { bridge = [0, -0.35, 0.01]; end = [0, 0.65, 0.01]; }
  if (id === 'upright_piano') { bridge = [0, -.065, -.7]; end = [0, -.065, .3]; }
  if (family === 'perc') {
    bridge = id === 'snare_drum' || id === 'timpani' || id === 'marimba_vibe' ? [0, 0, 0.1] : id === 'cymbal' ? [0, 0, 0.04] : id === 'footstep_scrape' ? [0, 0, -0.1] : [0, 0, 0];
    end = add(bridge, [id === 'marimba_vibe' ? 0 : dimensions[0] / 2, id === 'marimba_vibe' ? dimensions[1] / 2 : 0, id === 'cymbal' ? -0.04 : 0]);
  }
  return { id, instrument: `acoustic_${family}`, rustSpec, dimensions, dimensionsSource: 'visual_reference', sources: pts.map((p, i) => ({ name: names[i], pos: [p[0], p[1], p[2]], directivity_hf: p[3] })), studio: { room: studio[0], miking: studio[1], mic: studio[2], distance_m: studio[3] }, action: family === 'wind' ? null : { parameter, defaultValue: family === 'string' ? 0 : family === 'bow' ? 0.5 : 0.35, reference, bridge, end } };
}
const guitarNames = ['12F', 'ブリッジ胴', 'サウンドホール'];
const bowNames = ['駒・表板', 'f 字孔', '弓の接点'];
/** 数値は各 acoustic_*.rs の Spec.body.points と Spec.studio を転記。 */
export const INSTRUMENTS: Readonly<Record<ModelId, InstrumentSpec>> = {
  grand_piano: spec('grand_piano', 'string', 'GRAND', [1.5, 1.55, 1.6], [[-.45,.3,0,.3],[.4,0,0,.35],[0,-.2,.2,.5]], ['低音響板','高音響板','ハンマー蓋'], ['wood_room','ortf','condenser',.8], .12),
  upright_piano: spec('upright_piano', 'string', 'UPRIGHT', [1.5,.6,1.45], [[-.35,.1,-.2,.3],[.35,.1,.1,.3],[0,-.1,.3,.5]], ['低音響板','高音響板','ハンマー蓋'], ['wood_room','ortf','ribbon',.7], .125),
  steel_guitar: spec('steel_guitar','string','STEEL',[1.05,.13,.42],[[-.3,0,.1,.4],[.2,0,0,.3],[0,0,0,.1]],guitarNames,['dead_booth','xy','small_diaphragm',.4],.17),
  nylon_guitar: spec('nylon_guitar','string','NYLON',[1.02,.12,.4],[[-.3,0,.1,.4],[.2,0,0,.3],[0,0,0,.1]],guitarNames,['dead_booth','ortf','small_diaphragm',.45],.22),
  upright_bass: spec('upright_bass','string','BASS',[.66,.3,1.95],[[0,0,0,.2],[.1,0,-.1,.1],[0,0,.5,.4]],['駒・胴','f 字孔','指板'],['dead_booth','mono_close','condenser',.3],.2),
  violin: spec('violin','bow','VIOLIN',[.21,.07,.59],[[0,0,0,.45],[.06,.02,-.05,.2],[-.08,0,.06,.5]],bowNames,['wood_room','xy','ribbon',.7],.115),
  viola: spec('viola','bow','VIOLA',[.25,.08,.69],[[0,0,0,.4],[.07,.02,-.06,.2],[-.09,0,.07,.5]],bowNames,['wood_room','xy','ribbon',.7],.115),
  cello: spec('cello','bow','CELLO',[.46,.17,1.23],[[0,0,0,.35],[.12,.03,-.1,.15],[-.1,-.05,.12,.45]],bowNames,['wood_room','xy','condenser',.8],.11),
  contrabass: spec('contrabass','bow','CONTRABASS',[.66,.3,1.95],[[0,0,0,.3],[.15,.05,-.15,.1],[-.1,-.05,.18,.4]],bowNames,['wood_room','mono_close','condenser',.6],.1),
  flute: spec('flute','wind','FLUTE',[.67,.05,.12],[[-.25,0,.05,.3],[0,0,0,.2],[.35,0,-.05,.4]],['歌口','音孔','管端'],['wood_room','xy','condenser',.55]),
  clarinet: spec('clarinet','wind','CLARINET',[.09,.2,.67],[[0,0,.25,.3],[0,-.05,.05,.25],[0,-.15,-.3,.5]],['リード','音孔','ベル'],['wood_room','xy','small_diaphragm',.5]),
  saxophone: spec('saxophone','wind','SAXOPHONE',[.24,.28,.65],[[0,.05,.25,.3],[.05,0,0,.25],[.1,-.12,-.1,.55]],['リード','音孔','ベル'],['dead_booth','mono_close','condenser',.45]),
  trumpet: spec('trumpet','wind','TRUMPET',[.16,.55,.18],[[0,.45,0,.2],[0,.2,0,.2],[0,0,0,.8]],['マウスピース','バルブ管','ベル'],['wood_room','xy','ribbon',.9]),
  french_horn: spec('french_horn','wind','HORN',[.6,.5,.46],[[0,-.2,.2,.2],[-.5,.7,0,.1],[.25,.25,-.1,.5]],['マウスピース','後壁方向の有効放射点','後向きベル'],['drum_room','ortf','condenser',1.2]),
  snare_drum: spec('snare_drum','perc','SNARE',[.36,.36,.2],[[0,0,.1,.35],[.05,.05,-.1,.2],[-.14,.05,0,.3]],['上膜','下膜・響き線','シェル'],['drum_room','xy','dynamic',.4],[0,.24,.93]),
  kick_tom: spec('kick_tom','perc','KICK',[.52,.35,.52],[[0,0,0,.3],[0,.35,0,.15],[-.24,.18,.05,.2]],['打面','裏膜','シェル'],['drum_room','mono_close','dynamic',.35],[0,.2,.9]),
  cymbal: spec('cymbal','perc','CYMBAL',[.46,.46,.04],[[0,0,.04,.2],[.2,-.05,0,.3],[-.18,.1,0,.2]],['カップ','縁','全体'],['drum_room','ortf','small_diaphragm',.9],[0,.6,1]),
  timpani: spec('timpani','perc','TIMPANI',[.66,.66,.5],[[.15,-.15,.1,.2],[-.2,.15,.1,.15],[0,.05,-.25,.1]],['打つ側の膜','向かいの膜','釜'],['drum_room','ortf','condenser',.65],[0,.72,.96]),
  marimba_vibe: spec('marimba_vibe','perc','MARIMBA',[1.3,.6,.85],[[.05,0,.1,.25],[-.05,.05,-.3,.05],[-.25,.1,0,.2]],['音板','共鳴管','枠'],['wood_room','ortf','condenser',.7],[0,.14,.85]),
  wood_metal_hit: spec('wood_metal_hit','perc','HIT',[.38,.22,.2],[[0,0,0,.3],[.1,.05,.05,.2],[-.05,.05,-.2,.05]],['触点','物の面','台'],['dead_booth','mono_close','condenser',.4],[0,.3,1]),
  footstep_scrape: spec('footstep_scrape','perc','FOOTSTEP',[.7,.5,.2],[[0,0,-.1,.25],[.15,.1,-.15,.15],[-.1,.15,-.25,0]],['靴の接地点','床板','床下'],['dead_booth','mono_close','small_diaphragm',.6],[0,.35,1]),
  mechanical_foley: spec('mechanical_foley','perc','MECHANICAL',[.3,.2,.24],[[0,0,0,.3],[.08,.04,.03,.2],[-.06,.05,-.12,.05]],['歯と爪','筐体','台'],['dead_booth','mono_close','condenser',.35],[0,.4,1]),
};
/** 操作位置 t は表示専用の 0..1。撥弦の実パラメータは 0.02..0.5。 */
export function actionToDsp(model: ModelId, t: number): number { return INSTRUMENTS[model].action?.parameter === 'pluck_pos' ? .02 + .48 * clamp(t,0,1) : clamp(t,0,1); }
export function actionFromDsp(model: ModelId, value: number): number {
  const a = INSTRUMENTS[model].action; if (!a) return 0;
  return a.parameter === 'pluck_pos' ? clamp(((value > 0 ? Math.max(.02,value) : a.reference as number) - .02) / .48,0,1) : clamp(value,0,1);
}
export function actionPhysicalFraction(model: ModelId, t: number): number {
  const a = INSTRUMENTS[model].action; if (!a) return 0; t = clamp(t,0,1);
  if (a.parameter === 'pluck_pos') return actionToDsp(model,t);
  if (a.parameter === 'bow_position') { const x = 2 * (.5-t); return (a.reference as number) * (x > 0 ? 1.7 : 2.5) ** x; }
  const [lo,mid,hi] = a.reference as Vec3; return t < .35 ? lo + (mid-lo)*t/.35 : mid + (hi-mid)*(t-.35)/.65;
}
export function pointOnActionPath(model: ModelId, t: number): Vec3 {
  const a = INSTRUMENTS[model].action; if (!a) throw new RangeError('管楽器には位置操作パラメータがありません');
  return lerp3(a.bridge,a.end,actionPhysicalFraction(model,t));
}
/** studio_mic.rs の Polar::alpha と同じ係数。supercardioid は前後の比がいちばん大きい 1 次の指向性。 */
const POLAR_ALPHA: Readonly<Record<PolarId,number>> = { omni: 0, cardioid: .5, figure8: 1, supercardioid: .634 };
export const polarAlpha = (polar: PolarId) => POLAR_ALPHA[polar];
export const polarGain = (polar: PolarId, cosTheta: number) => 1 - polarAlpha(polar) + polarAlpha(polar) * cosTheta;
/** DSP の direct 経路と同様、近接効果に |cosθ| を掛ける。 */
export const proximityDb = (polar: PolarId, distance_m: number, cosTheta = 1) => 20 * Math.log10(1 + PROX * polarAlpha(polar) * Math.abs(cosTheta) / (distance_m + PROX_R0));
export interface CapsuleSpec { highPassHz: number; bell: readonly [number,number,number]; highFilter: readonly ['shelf'|'lowpass',number,number]; offAxisDb: number; bodyLength: number; bodyRadius: number }
export const CAPSULES: Readonly<Record<MicId,CapsuleSpec>> = {
  condenser: {highPassHz:25,bell:[9000,.7,2.5],highFilter:['shelf',15000,-1],offAxisDb:9,bodyLength:.18,bodyRadius:.025},
  ribbon: {highPassHz:20,bell:[90,.7,1.5],highFilter:['shelf',8500,-6],offAxisDb:3,bodyLength:.22,bodyRadius:.023},
  dynamic: {highPassHz:75,bell:[5500,.9,5],highFilter:['lowpass',14000,0],offAxisDb:8,bodyLength:.16,bodyRadius:.02},
  small_diaphragm: {highPassHz:40,bell:[9000,.8,1.5],highFilter:['shelf',12000,.5],offAxisDb:5,bodyLength:.14,bodyRadius:.009},
};
export const MIKINGS: Readonly<Record<MikingId, { sides: readonly [number,number]; openings: readonly [number,number] }>> = {
  mono_close:{sides:[0,0],openings:[0,0]}, xy:{sides:[0,0],openings:[-45,45]}, ortf:{sides:[-.085,.085],openings:[-55,55]}, ab_spaced:{sides:[-.2,.2],openings:[0,0]}, ms:{sides:[0,0],openings:[0,-90]},
};
export interface CapsulePlacement { id: string; pos: Vec3; axis: Vec3; polar: PolarId; room: boolean }
export function microphoneRig(room: RoomId, miking: MikingId, polar: PolarId, distance_m: number, angle_deg: number): CapsulePlacement[] {
  const origin = instrumentOrigin(room), d = clamp(finite(distance_m,.5),.08,2.5), turn = clamp(finite(angle_deg),-90,90)*Math.PI/180;
  const center = add(origin,[0,-d,0]), right: Vec3 = [Math.cos(turn),Math.sin(turn),0], rig = MIKINGS[miking];
  return rig.sides.map((side,i) => { const a = rig.openings[i]*Math.PI/180-turn; return { id:`close-${i}`,pos:add(center,scale(right,side)),axis:[Math.sin(a),Math.cos(a),0],polar:miking==='ms' && i===1?'figure8':polar,room:false }; });
}
export function roomMicrophones(room: RoomId, distance_m: number): CapsulePlacement[] {
  const origin=instrumentOrigin(room), y=Math.max(.3,origin[1]-clamp(finite(distance_m,.5),.08,2.5)-ROOM_BACK);
  return [-ROOM_HALF,ROOM_HALF].map((x,i)=>({id:`room-${i}`,pos:[origin[0]+x,y,HEIGHT+.4],axis:[0,1,0],polar:'omni',room:true}));
}
