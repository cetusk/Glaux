// タイムラインの純粋な計算(クリップの複製・ループの展開・拍子とテンポの列・マーカー)。
// 画面の状態に触れないので、Timeline と子のメニューから共通に使う
import { tr } from "./i18n.svelte";
import { newClipId, newNoteId } from "./ids";
import type { AudioClip, Clip, Project, WarpMarker } from "./types";

/// `tick` の位置のテンポ(BPM)
export function bpmAt(project: Project, tick: number): number {
  let bpm = project.tempo_map[0]?.bpm ?? 120;
  for (const e of project.tempo_map) {
    if (e.tick <= tick) bpm = e.bpm;
  }
  return bpm;
}

/// ループクリップの繰り返しを実際のノートに展開した replace_clip(ループは解除)。
export function expandLoopCommand(clip: Clip): Record<string, unknown> | null {
  if (clip.kind !== "midi" || !clip.loop || !clip.loop_len) return null;
  const L = clip.loop_len;
  const notes: Record<string, unknown>[] = [];
  for (let offset = 0; offset < clip.length; offset += L) {
    for (const n of clip.notes) {
      if (n.pos >= L) continue;
      const pos = n.pos + offset;
      if (pos >= clip.length) continue;
      const end = Math.min(n.pos + n.dur, L) + offset;
      notes.push({ ...n, id: newNoteId(), pos, dur: Math.min(end, clip.length) - pos });
    }
  }
  const c = JSON.parse(JSON.stringify(clip)) as Record<string, unknown>;
  c.notes = notes;
  c.loop = false;
  delete c.loop_len;
  return { op: "replace_clip", id: clip.id, clip: c };
}

/// クリップを新しい ID(ノートも新 ID)で複製した add_clip 用の JSON を作る
export function cloneClip(clip: Clip, start: number): Record<string, unknown> {
  const c = JSON.parse(JSON.stringify(clip)) as Record<string, unknown>;
  c.id = newClipId();
  c.start = Math.max(0, Math.round(start));
  if (clip.kind === "midi") {
    c.notes = clip.notes.map((n) => ({ ...n, id: newNoteId() }));
  }
  return c;
}

/// ルーラーの右クリックメニュー(拍子・テンポ・マーカー)の状態。入力欄の値は文字列のまま持つ
export interface RulerMenuState {
  x: number;
  y: number;
  barIndex: number;
  num: string;
  den: string;
  grouping: string;
  bpm: string;
}

export type SigEvent = { tick: number; num: number; den: number; grouping?: number[] };

/// 拍子イベント列を整える: tick 順に並べ、直前と同じ拍子の変更は取り除く
export function normalizeSigs(events: SigEvent[]): SigEvent[] {
  const sorted = [...events].sort((a, b) => a.tick - b.tick);
  const out: typeof sorted = [];
  const same = (a?: number[], b?: number[]) => (a ?? []).join("+") === (b ?? []).join("+");
  for (const ev of sorted) {
    const prev = out[out.length - 1];
    if (prev && prev.num === ev.num && prev.den === ev.den && same(prev.grouping, ev.grouping)) continue;
    out.push(ev);
  }
  if (out.length === 0 || out[0].tick !== 0) out.unshift({ tick: 0, num: 4, den: 4 });
  return out;
}

/// セクションマーカー(曲の構成)
export interface Marker {
  tick: number;
  name: string;
  /// 曲の計画書(set_song_plan)の中身。マーカーを動かしても名前を変えても残す
  energy?: number;
  tracks?: string[];
  note?: string;
}

/// マーカーに乗せたときに出す、計画書の中身(無ければ空)。中身は曲全体の計画の区間の設計
export function planText(m: Pick<Marker, "energy" | "tracks" | "note">): string {
  const lines: string[] = [];
  if (m.energy !== undefined && m.energy !== null) {
    const e = Math.round(m.energy * 10) / 10;
    lines.push(tr(`計画の盛り上がり: ${e} / 10`, `Planned energy: ${e} / 10`));
  }
  if (m.tracks && m.tracks.length > 0) {
    lines.push(tr(`鳴らすトラック: ${m.tracks.join("・")}`, `Tracks playing: ${m.tracks.join(", ")}`));
  }
  if (m.note) lines.push(tr(`役割: ${m.note}`, `Role: ${m.note}`));
  return lines.length > 0 ? `\n${lines.join("\n")}` : "";
}

/** 入力欄を開いたら全選択してフォーカス */
export function focusSelect(el: HTMLInputElement) {
  el.focus();
  el.select();
}

/// 音声クリップがテンポに追従しているなら、元の素材の BPM
export function followBpm(clip: Clip): number | null {
  return clip.kind === "audio" && clip.stretch?.mode === "follow" ? clip.stretch.original_bpm : null;
}

// ---- 音声クリップの端の編集(素材の使い始め offset_samples との連動) ----

/// クリップの長さの下限(tick)
export const MIN_CLIP_TICKS = 240;

/// 曲の頭から `tick` までの秒数(途中のテンポ変更を含む)
function secondsAt(project: Project, tick: number): number {
  let sec = 0;
  let from = 0;
  let bpm = project.tempo_map[0]?.bpm ?? 120;
  for (const e of project.tempo_map) {
    if (e.tick >= tick) break;
    sec += ((e.tick - from) * 60) / (bpm * project.ppq);
    from = e.tick;
    bpm = e.bpm;
  }
  return sec + ((tick - from) * 60) / (bpm * project.ppq);
}

/// 曲の `from`〜`to`(tick)の間に、クリップが素材を読み進めるサンプル数(from > to なら負)。
/// テンポに追従するクリップは素材の元のテンポで、しないクリップは曲のテンポで秒数が決まる
export function sourceSamples(project: Project, clip: AudioClip, from: number, to: number): number {
  const rate = (project.assets[clip.asset] as { sample_rate?: number } | undefined)?.sample_rate ?? 48000;
  const bpm = followBpm(clip);
  const secs = bpm !== null ? ((to - from) * 60) / (bpm * project.ppq) : secondsAt(project, to) - secondsAt(project, from);
  return secs * rate;
}

/// `lo`〜`hi`(整数)のうち `ok` が真になる最小の値(偽 → 真と 1 度だけ変わるもの。`hi` では真とみなす)
function firstOk(lo: number, hi: number, ok: (v: number) => boolean): number {
  while (lo < hi) {
    const mid = Math.floor((lo + hi) / 2);
    if (ok(mid)) hi = mid;
    else lo = mid + 1;
  }
  return lo;
}

/// 端を動かした後の、クリップの置き方
export interface ClipEdge {
  start: number;
  length: number;
  offset_samples: number;
  /// ワープマーカーのあるクリップだけ
  warp_markers?: WarpMarker[];
}

// ---- ワープ(glaux-core の model/warp.rs と同じ対応) ----

/// 前から鳴らす向きの位置 `c`(クリップの頭からの tick。逆再生では終わりから)で読む素材の位置(サンプル、小数)
function forwardSource(project: Project, clip: AudioClip, c: number): number {
  const natural = (t: number) => sourceSamples(project, clip, clip.start, clip.start + t);
  const time = (t: number) => (clip.reverse ? natural(clip.length) - natural(clip.length - t) : natural(t));
  const points = (clip.warp_markers ?? []).map((m) => [time(m.clip_tick), m.source_sample]);
  const u = time(c);
  if (points.length === 0) return (clip.offset_samples ?? 0) + u;
  const next = points.findIndex((p) => p[0] > u);
  if (next === 0) return points[0][1] + (u - points[0][0]);
  const [u0, s0] = points[next < 0 ? points.length - 1 : next - 1];
  if (next < 0) return s0 + (u - u0);
  const [u1, s1] = points[next];
  return s0 + ((u - u0) / (u1 - u0)) * (s1 - s0);
}

/// クリップの頭から `at`(tick)で聞こえる素材の位置(サンプル、小数)
export function soundAt(project: Project, clip: AudioClip, at: number): number {
  return forwardSource(project, clip, clip.reverse ? clip.length - at : at);
}

/// 素材の位置 `sample` が聞こえる曲の位置(tick)。[`soundAt`] の逆で、クリップの外は前後の延長として求める
export function tickOfSound(project: Project, clip: AudioClip, sample: number): number {
  // 素材の位置は tick とともに増える(逆再生では減る)
  const passed = (t: number) => (clip.reverse ? soundAt(project, clip, t) <= sample : soundAt(project, clip, t) >= sample);
  const lo = -clip.start;
  let hi = Math.max(1, clip.length);
  for (let i = 0; i < 16 && !passed(hi); i++) hi *= 2;
  return clip.start + firstOk(lo, hi, passed);
}

/// 前から鳴らす向きの頭を `c` tick 切った(負なら伸ばした)ときの、使い始めとマーカー。残る所の鳴り方は変わらない
function cutHead(project: Project, clip: AudioClip, c: number): Pick<ClipEdge, "offset_samples" | "warp_markers"> {
  const at = Math.max(0, Math.round(forwardSource(project, clip, c)));
  const markers = clip.warp_markers ?? [];
  if (markers.length === 0) return { offset_samples: at };
  const rest = markers.filter((m) => m.clip_tick > c).map((m) => ({ ...m, clip_tick: m.clip_tick - c }));
  // 2 つのマーカーの間で切ったら、切り口にマーカーを置いて間の速さを保つ
  if (rest.length > 0 && rest.length < markers.length) {
    rest.unshift({ source_sample: Math.max(0, Math.min(at, rest[0].source_sample - 1)), clip_tick: 0 });
  }
  return { offset_samples: at, warp_markers: rest };
}

/// 左端のトリム: 終わりの位置と、残る部分の音の位置を変えずに、始まりを `wantStart` に近づける。
/// 素材の頭より前へは伸ばせない。逆再生のクリップは素材を終わりから読むので、左端は素材の後ろ側に当たり、使い始めは変わらない
export function trimLeft(project: Project, clip: AudioClip, wantStart: number): ClipEdge {
  const end = clip.start + clip.length;
  const offset = clip.offset_samples ?? 0;
  const maxStart = end - Math.min(MIN_CLIP_TICKS, clip.length);
  let start = Math.min(maxStart, Math.max(0, Math.round(wantStart)));
  if (clip.reverse) return { start, length: end - start, offset_samples: offset, warp_markers: clip.warp_markers };
  const at = (s: number) => Math.round(forwardSource(project, clip, s - clip.start));
  if (start < clip.start) start = firstOk(start, clip.start, (s) => at(s) >= 0);
  const head = start === clip.start ? { offset_samples: offset, warp_markers: clip.warp_markers } : cutHead(project, clip, start - clip.start);
  return { start, length: end - start, ...head };
}

/// 右端の長さ変更。逆再生のクリップは右端が素材の頭の側なので、鳴っている音の位置が動かないように使い始めも動かす
/// (素材の頭より前へは伸ばせない)。それ以外は長さだけが変わる
export function resizeRight(project: Project, clip: AudioClip, wantLength: number): ClipEdge {
  const offset = clip.offset_samples ?? 0;
  let length = Math.max(MIN_CLIP_TICKS, Math.round(wantLength));
  const same = { offset_samples: offset, warp_markers: clip.warp_markers };
  if (!clip.reverse || length === clip.length) return { start: clip.start, length, ...same };
  const at = (l: number) => Math.round(forwardSource(project, clip, clip.length - l));
  // 伸ばせる最大の長さ(使い始めが 0 に届く所)
  if (length > clip.length) length = Math.max(clip.length, firstOk(clip.length, length + 1, (l) => l > length || at(l) < 0) - 1);
  return { start: clip.start, length, ...(length === clip.length ? same : cutHead(project, clip, clip.length - length)) };
}

/// 音程のずれの表示(+2 / -3 / 0)
export function semitoneText(semitones: number): string {
  const v = Math.round(semitones * 100) / 100;
  return v > 0 ? `+${v}` : `${v}`;
}

/// 音程をずらせる幅(半音。glaux-core の PITCH_SEMITONES_RANGE と同じ)
export const PITCH_LIMIT = 24;

/// クリップの右クリックメニューの項目
export type ClipMenuAction =
  | "split"
  | "split-head"
  | "dup"
  | "copy"
  | "cut"
  | "delete"
  | "loop-on"
  | "loop-off"
  | "expand"
  | "follow-on"
  | "follow-detect"
  | "follow-off"
  | "normalize"
  | "reverse"
  | "quality"
  | "warp"
  | "warp-clear"
  | "spectral"
  | "sep-builtin"
  | "sep-demucs"
  | "match"
  | "similar";
