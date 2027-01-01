// project.json / MCP レスポンスに対応する型(glaux-core の serde 形と一致させる)

import type { ChatProvider } from "./chatModels";

export type Articulation =
  | "normal"
  | "palm_mute"
  | "staccato"
  | "accent"
  | "vibrato"
  | "bend"
  | "legato"
  | "portamento"
  | "harmonic"
  | "ghost_note"
  | "slap"
  | "pinch_harmonic"
  | "tremolo"
  | "fall"
  | "scoop"
  | "trill";

export interface Note {
  id: string;
  pos: number;
  dur: number;
  pitch: number;
  vel: number;
  /** 奏法。省略 = normal */
  articulation?: Articulation;
  /** 固定(AI が作り直す・直すときに変えない音)。省略 = 固定しない */
  locked?: boolean;
  /** 連続ピッチカーブ(ノート先頭からの相対 tick, セント, 次の点までの曲がり方)。省略 = なし */
  pitch_curve?: { tick: number; cents: number; shape?: CurveShape }[];
  /** ポルタメントで滑る時間(ms)。省略 = トラックの glide_ms */
  glide_ms?: number;
  /** ビブラート(速さ・深さ・始まり・フェード)。省略 = なし */
  vibrato?: {
    rate_hz: number;
    depth_cents: number;
    delay_ms?: number;
    fade_in_ms?: number;
    fade_out_ms?: number;
    rate_end_hz?: number;
  };
  /** 音量の曲線(dB)。省略 = なし */
  volume_curve?: { tick: number; value: number; shape?: CurveShape }[];
  /** 明るさの曲線(−1〜1)。省略 = なし */
  brightness_curve?: { tick: number; value: number; shape?: CurveShape }[];
  /** 条件付きの発音(確率・b 回に 1 回 a 回目)。省略 = いつも鳴る */
  condition?: { probability?: number; every?: [number, number] };
}

/** ピッチカーブの区間の曲がり方(glaux-core の CurveShape と同じ) */
export type CurveShape = "linear" | "ease_in" | "ease_out" | "ease_in_out" | "hold";

/** 区間の中の割合 x(0〜1)を曲げる(glaux-core の CurveShape::apply と同じ) */
export function applyCurveShape(shape: CurveShape | undefined, x: number): number {
  const t = Math.min(1, Math.max(0, x));
  switch (shape) {
    case "ease_in":
      return t * t;
    case "ease_out":
      return t * (2 - t);
    case "ease_in_out":
      return t * t * (3 - 2 * t);
    case "hold":
      return 0;
    default:
      return t;
  }
}

export interface MidiClip {
  id: string;
  name: string;
  start: number;
  length: number;
  kind: "midi";
  notes: Note[];
  /** ループ(繰り返し)。JSON のキーは "loop" */
  loop?: boolean;
  /** ループ時に繰り返す長さ(クリップ先頭から、tick) */
  loop_len?: number;
}

/** 音声クリップのフェードの曲線(glaux-core の FadeCurve と同じ) */
export type FadeCurve = "linear" | "equal_power" | "exponential" | "s_curve";

export const FADE_CURVES: FadeCurve[] = ["linear", "equal_power", "exponential", "s_curve"];

/** フェードの音量(0〜1)。x は無音の端からの割合(glaux-core の FadeCurve::gain と同じ) */
export function fadeGain(curve: FadeCurve | undefined, x: number): number {
  const t = Math.min(1, Math.max(0, x));
  switch (curve) {
    case "equal_power":
      return Math.sin((t * Math.PI) / 2);
    case "exponential":
      return Math.expm1(5 * t) / Math.expm1(5);
    case "s_curve":
      return t * t * (3 - 2 * t);
    default:
      return t;
  }
}

/** ワープマーカー: 素材の `source_sample` を、クリップの頭から `clip_tick` で鳴らす(逆再生のクリップでは終わりから) */
export interface WarpMarker {
  source_sample: number;
  clip_tick: number;
}

export interface AudioClip {
  id: string;
  name: string;
  start: number;
  length: number;
  kind: "audio";
  asset: string;
  offset_samples?: number;
  gain_db?: number;
  /** 逆再生: 使う範囲(offset_samples から鳴る長さ分)を、終わりから頭へ鳴らす。省略 = しない */
  reverse?: boolean;
  /** 長さを保ったまま音程をずらす量(半音、-24〜24)。省略 = 0 */
  pitch_semitones?: number;
  /** フェードイン / アウトの長さ(ミリ秒) */
  fade_in_ms?: number;
  fade_out_ms?: number;
  /** フェードの曲線。省略 = 直線 */
  fade_in_curve?: FadeCurve;
  fade_out_curve?: FadeCurve;
  /** 伸縮・音程変更の品質。省略 = standard */
  stretch_quality?: "standard" | "hq";
  /** テンポ追従(音程を保ったまま伸縮)。original_bpm = 素材を演奏したテンポ */
  stretch?: { mode: "none" } | { mode: "follow"; original_bpm: number };
  /** タイミング補正。前から順に、どちらの値も増える。省略 = 無し */
  warp_markers?: WarpMarker[];
}

export type Clip = MidiClip | AudioClip;

export interface AutomationPoint {
  tick: number;
  value: number;
  curve?: "linear" | "hold" | "exponential";
}

export interface AutomationLane {
  target: string;
  points: AutomationPoint[];
}

/** センド: トラックの音を分けてバスへ送る */
export interface TrackSend {
  target: string;
  level_db: number;
  pre_fader?: boolean;
}

export interface Track {
  id: string;
  name: string;
  /** bus = バス(リターン)。クリップを持たず、他のトラックのセンドを受ける */
  kind: "midi" | "audio" | "bus";
  sends?: TrackSend[];
  /** 出力先のバス(グループ)の ID。省略 = マスター */
  output?: string | null;
  /** ポルタメントで滑る時間(ms)。省略 = 150 */
  glide_ms?: number;
  /** レガートのつなぎ目の長さ(ms)。省略 = 30 */
  legato_ms?: number;
  color?: string;
  mute: boolean;
  solo: boolean;
  volume_db: number;
  pan: number;
  /** 参考曲のトラック(音声トラックだけ)。曲の音には混ぜず、聴き比べのときだけ鳴る */
  reference?: boolean;
  device?: {
    type?: string;
    name?: string;
    /** type: "sfz" のときの楽器(SFZ ライブラリからの相対パス、または絶対パス) */
    instrument?: string;
    /** type: "clap" のときのプラグイン ID と状態(base64) */
    plugin_id?: string;
    state?: string;
    params?: Record<string, unknown>;
  } | null;
  effects: ProjectEffect[];
  /** エフェクトのつながり(ノード表示の線)。無ければ並び順の直列 */
  fx_links?: FxLink[] | null;
  /** ノード表示での入力と出口の置き場所(無ければ自動) */
  fx_io_pos?: FxIoPos | null;
  clips: Clip[];
  automation: AutomationLane[];
  /** マクロ(1 つの値で複数のつまみを動かす。`macro/1` から)。省略 = なし */
  macros?: Macro[];
}

export interface Macro {
  name: string;
  /** 0〜1 */
  value: number;
  /** 動かすつまみ。min = 0 のとき、max = 1 のときの値 */
  targets: { target: string; min: number; max: number; curve?: number }[];
}

// ---- かんたん音色(recommend_track_sound などの返り値) ----

/** 音色の候補 1 つ */
export interface SoundCandidate {
  /** 組み立てるときに渡す番号 */
  pick: number;
  title: string;
  /** 音色の名前だけ */
  name: string;
  /** どこのものか(プラグイン・SoundFont の名前、内蔵など) */
  origin: string;
  why: string;
  /** 合わせて足すエフェクト。内蔵のものは name が種類の名前(reverb など) */
  fx: { name: string; plugin_id?: string; why: string }[];
  /** 音色がもう持っているエフェクト(内蔵の種類の名前) */
  own_effects?: string[];
}

export interface SoundRecommendation {
  candidates: SoundCandidate[];
  /** 言葉を読み取れなかったとき */
  note?: string;
}

export interface AppliedSound {
  applied: { pick: number; name: string; track_id: string };
  notes?: string[];
  /** 使えずに次の候補へ回したもの */
  skipped?: { pick: number; title: string; reason: string }[];
}

/** 聞こえ方を変えた結果。量は -1〜1(軸のキーごと) */
export interface ShapedSound {
  /** 動かせるものが無く、曲を変えなかったときは無い */
  entry_id?: string;
  results: Record<string, { goal: number; got: number }>;
  changed: { path: string; name: string; from: unknown; to: unknown }[];
  added_fx?: { id: string; name: string }[];
  /** 頼んでいないのに一緒に動いた軸 */
  side_effects?: Record<string, number>;
  /** 目標に届かなかった軸 */
  short?: string[];
  level_change_db: number;
}

export interface MadeKnobs {
  /** 今あるものと同じで、曲を変えなかったときは無い */
  entry_id?: string;
  made: string[];
  missing?: string[];
  calibrated: boolean;
}

export interface FxIoPos {
  input: [number, number];
  output: [number, number];
}

/** エフェクトの線 1 本。端は "in"(音源・受けた音)/ "out"(音量・パンへ)/ エフェクト ID */
export interface FxLink {
  from: string;
  to: string;
  /** この線を通る音の量(dB)。省略 = 0 */
  gain_db?: number;
}

export interface Project {
  format: string;
  version: number;
  ppq: number;
  meta: { title: string; created: string };
  tempo_map: { tick: number; bpm: number }[];
  /** grouping: 拍のまとまり(分母の音符の数。7/8 の [2, 2, 3] など)。無ければ既定の規則(barMap の defaultGrouping) */
  time_sig_map: { tick: number; num: number; den: number; grouping?: number[] }[];
  tracks: Track[];
  master: { volume_db: number; effects: ProjectEffect[]; fx_links?: FxLink[] | null; fx_io_pos?: FxIoPos | null; automation?: AutomationLane[] };
  assets: Record<string, unknown>;
  /** 曲の構成マーカー(tick 昇順)。省略 = なし */
  /** 区間のマーカー。energy・tracks・note は曲の計画書(set_song_plan)の中身 */
  sections?: {
    id?: string;
    tick: number;
    name: string;
    energy?: number;
    tracks?: string[];
    note?: string;
    /** 区間の中の盛り上がりの形 [位置 0〜1, 値 0〜10] */
    curve?: [number, number][];
    /** 次の区間との境目(省略 = つなぐ) */
    join?: "smooth" | "step";
  }[];
}

export type Author =
  | { kind: "human" }
  | { kind: "ai"; model: string }
  | { kind: "system" };

export interface EntrySummary {
  id: string;
  author: Author;
  timestamp: string;
  label: string;
  targets: { kind: string; id?: string }[];
  reverts?: string;
}

export interface ProjectSnapshot {
  project_version: number;
  project: Project;
}

export interface HistorySnapshot {
  project_version: number;
  /** 履歴の総数(entries は最新側から limit 件) */
  total: number;
  entries: EntrySummary[];
  /** やり直せる(取り消した)編集。次にやり直すものが先頭 */
  redoable: EntrySummary[];
}

export interface AppInfo {
  project_dir: string;
  mcp_url: string;
  /** 起動時に知らせること(開こうとした曲が別の Glaux で開かれていた・窓口のポートを変えた。行ごとに 1 つ) */
  startup_notice?: string | null;
}

export interface RecentProject {
  path: string;
  title: string;
  last_opened: string;
  exists: boolean;
  current: boolean;
}

// ---- 音作りビュー(get_track_params の返り値) ----

export type ParamRangeView =
  // step_count: 範囲を等分した段の値だけを取るプラグインのつまみ(値は step_count + 1 個)。連続なら無い
  | { kind: "float"; min: number; max: number; default: number; skew?: number; step_count?: number }
  | { kind: "int"; min: number; max: number; default: number; step_count?: number }
  | { kind: "bool"; default: boolean }
  | { kind: "enum"; default: string; choices: string[] };

export interface ParamView {
  name: string;
  display_name: string;
  unit?: string | null;
  range: ParamRangeView;
  description: string;
  /** set_param に渡すパス(device/... or fx/<id>/...) */
  path: string;
  current: unknown;
  /** CLAP プラグインのつまみ: プラグイン自身の表示(例 "-12.0 dB")。まだ分からなければ null */
  current_text?: string | null;
}

/** プロジェクトの中のエフェクト(project.json のまま) */
export interface ProjectEffect {
  id: string;
  /** "builtin" / "clap" */
  type: string;
  /** 内蔵エフェクト名 */
  name?: string;
  plugin_id?: string;
  bypass?: boolean;
  params?: Record<string, unknown>;
  /** 表示名(ユーザーが付けた名前) */
  label?: string;
  /** 線から外してある(つながりの表が無いトラックだけで使う。音は通らない) */
  parked?: boolean;
  note?: string;
  /** ノード表示での位置 [x, y] */
  pos?: [number, number];
}

export interface EffectView {
  id: string;
  /** 内蔵エフェクト名。CLAP プラグインは "clap" */
  name: string;
  bypass: boolean;
  /** 表示名・外してあるか・メモ・ノード表示での位置 */
  label?: string;
  parked?: boolean;
  /** 入力から出口まで線でたどれて鳴っているか */
  sounding?: boolean;
  note?: string;
  pos?: [number, number];
  params: ParamView[];
  /** CLAP エフェクトのとき */
  plugin_id?: string;
  plugin_name?: string | null;
  /** プラグインが見つからない(この PC に入っていない。鳴らすときは素通し) */
  missing?: boolean;
  /** つまみの総数(一覧は最大 64 個) */
  param_total?: number;
  /** プラグインに外部サイドチェインの入力があるか(読み込めないときは null) */
  has_sidechain?: boolean | null;
  /** サイドチェインの元に選んでいるトラックの ID */
  sidechain_source?: string | null;
}

export interface EffectCatalogEntry {
  name: string;
  description: string;
  params: unknown[];
}

export interface TrackParams {
  track_id: string;
  device: { name: string; is_default_fallback: boolean };
  params: ParamView[];
  effects: EffectView[];
  available_effects: EffectCatalogEntry[];
  project_version: number;
}

export interface PresetInfo {
  name: string;
  description?: string;
  instrument: string;
  effects: string[];
  created: string;
}

export interface AiActivity {
  /** 進行中の呼び出しがあればいちばん新しいもの、無ければ最後に終わったもの */
  tool: string;
  /** 進行中の呼び出しが 1 つ以上あるか */
  busy: boolean;
  /** 進行中の呼び出しの数 */
  in_flight: number;
}

export interface TransportState {
  available: boolean;
  playing: boolean;
  /** 録音中(入力デバイス → 音声クリップ) */
  recording?: boolean;
  /** MIDI 録音中(recording も true になる) */
  midi_recording?: boolean;
  /** 最後に MIDI を受信してからの経過 ms(未受信なら null) */
  midi_idle_ms?: number | null;
  /** メトロノーム ON */
  metronome?: boolean;
  /** 入力レベルのピーク(dBFS。前回の取得から)。録音も入力テストもしていなければ null */
  input_peak_db?: number | null;
  /** 入力テスト中 */
  input_monitor?: boolean;
  /** オーディオ処理の負荷(直近の平均・最大 % と起動からの累計回数) */
  dsp?: {
    avg_pct: number;
    max_pct: number;
    overruns: number;
    late: number;
    swaps: number;
    /** OS のオーディオが知らせてきた音切れ(対応している環境だけ) */
    xruns?: number;
    /** OS がリアルタイム優先度を認めなかった */
    realtime_denied?: boolean;
    /** 音の処理の途中で問題が起きて、出力を無音にして止めた(出力を開き直すと戻る) */
    audio_panicked?: boolean;
  };
  tick: number;
  /** 再生のサンプルレート(Hz) */
  sample_rate?: number;
  /** ループ区間 [開始tick, 終了tick]。null ならループなし */
  loop?: [number, number] | null;
  /** ミキサーのメーター: トラック(プロジェクトの並び)とマスターの直近のピーク(dBFS、無音は -120)。
   *  correlation はマスターの左右の相関(-1..1、ほぼ無音なら null) */
  levels?: {
    tracks: number[];
    master: number;
    correlation?: number | null;
    /** トラックごと・マスターの処理の重さ(%。処理時間 / 音の長さ。前回の問い合わせから) */
    loads?: number[];
    master_load?: number;
  };
  /** 聴き方(出力デバイスへの音だけ。書き出しには入らない) */
  monitor?: { mode: MonitorMode; crossfeed: boolean; speaker?: SpeakerSim };
  /** マスターのラウドネス(LUFS。瞬時 / 短期 / 統合)と True Peak(dBTP。測り始めてからの最大 / 直近)。測れなければ null */
  loudness?: {
    momentary: number | null;
    short_term: number | null;
    integrated: number | null;
    true_peak_max: number | null;
    true_peak: number | null;
  };
}

/** 聴き方: そのまま / 左右を足す / 左右の差だけ / 左右を入れ替え */
export type MonitorMode = "stereo" | "mono" | "side" | "swap";

/** 聴く機器のシミュレーション: なし / スマホ / ノート PC / 前に置いたスピーカー(ヘッドホン用) */
export type SpeakerSim = "off" | "phone" | "laptop" | "front";

export type ChatEvent =
  | { kind: "started" }
  | { kind: "assistant_text"; text: string }
  | { kind: "tool_use"; name: string }
  | { kind: "result"; ok: boolean; text: string; chain_end?: string }
  | { kind: "notice"; text: string }
  | { kind: "error"; message: string }
  /** CLI のログインが切れた・していない。command は別のウィンドウで動かすログインの命令 */
  | { kind: "login_needed"; provider: ChatProvider; command: string }
  /** CLI のプロセスが終わり、次の指示を受け付けられる(result より後に届く) */
  | { kind: "idle" };
