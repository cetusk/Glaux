// ピアノロールの純粋な計算: クリップの長さ・当たり判定・ピッチカーブの採点・ほかのパートの音とぶつかりの位置
import { clashTip, spansOf, type ClashItem } from "./clash.svelte";
import { tr } from "./i18n.svelte";
import type { MidiClip, Note, Project } from "./types";

/// 横(1 tick の px)と縦(1 半音の px)の縮尺
export interface RollScale {
  pxPerTick: number;
  rowH: number;
}

/// 編集範囲の長さ: ループクリップは繰り返す 1 回分、それ以外はクリップ長
export function lenOf(c: MidiClip): number {
  return c.loop && c.loop_len ? c.loop_len : c.length;
}
/// 再生ヘッドのクリップ内位置(ループ中は 1 回分の中に畳む)。クリップ外なら -1
export function relTick(c: MidiClip, playheadTick: number): number {
  const rel = playheadTick - c.start;
  if (rel < 0 || rel > c.length) return -1;
  return c.loop && c.loop_len ? rel % c.loop_len : rel;
}

/// `from` 以上 `to` 以下に始まるノートの鍵盤を足す(ノートは位置の順に並んでいる)
export function hitsBetween(notes: Note[], from: number, to: number, out: Set<number>) {
  let lo = 0;
  let hi = notes.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (notes[mid].pos < from) lo = mid + 1;
    else hi = mid;
  }
  for (let i = lo; i < notes.length && notes[i].pos <= to; i++) out.add(notes[i].pitch);
}

export interface OtherNote {
  start: number;
  end: number;
  pitch: number;
}

/// ほかのトラック(`trackIds` = 聞こえている・ドラム以外)の鳴る音。クリップの編集範囲の中、クリップの頭からの tick
export function otherNotes(project: Project, trackId: string, clip: MidiClip, trackIds: string[]): OtherNote[] {
  const out: OtherNote[] = [];
  const ids = new Set(trackIds);
  const from = clip.start;
  const to = clip.start + lenOf(clip);
  for (const t of project.tracks) {
    if (t.id === trackId || !ids.has(t.id)) continue;
    for (const c of t.clips) {
      if (c.kind !== "midi" || c.start >= to || c.start + c.length <= from) continue;
      const rep = c.loop && c.loop_len ? c.loop_len : c.length;
      for (let off = 0; off < c.length; off += rep) {
        for (const n of c.notes) {
          if (n.pos >= rep) continue;
          const s = c.start + off + n.pos;
          const e = Math.min(s + n.dur, c.start + off + rep, c.start + c.length);
          if (e <= from || s >= to) continue;
          out.push({ start: Math.max(s, from) - from, end: Math.min(e, to) - from, pitch: n.pitch });
        }
      }
    }
  }
  return out;
}

export interface ClashMark {
  start: number;
  end: number;
  mine: number;
  other: number;
  item: ClashItem;
}

/// クリップの音が関わるぶつかり(出てくる所ごと)。ループのクリップは 1 回分の中に畳む
export function clashMarksOf(clip: MidiClip, clashes: ClashItem[]): ClashMark[] {
  const out: ClashMark[] = [];
  const rep = lenOf(clip);
  for (const item of clashes) {
    for (const sp of spansOf(item)) {
      const [mine, other] = sp.a_clip === clip.id ? [item.a.pitch, item.b.pitch] : sp.b_clip === clip.id ? [item.b.pitch, item.a.pitch] : [-1, -1];
      if (mine < 0) continue;
      const rel = sp.tick - clip.start;
      if (rel < 0 || rel >= clip.length) continue;
      const start = rel % rep;
      out.push({ start, end: Math.min(start + sp.len, rep), mine, other, item });
    }
  }
  return out;
}

/** 印の上なら吹き出しの文 */
export function clashAt(marks: ClashMark[], s: RollScale, x: number, y: number): string | null {
  const tick = x / s.pxPerTick;
  const pitch = 127 - Math.floor(y / s.rowH);
  const m = marks.find((k) => tick >= k.start && tick < k.end && (pitch === k.mine || pitch === k.other));
  if (!m) return null;
  const c = m.item;
  const where = tr(`${c.bar} 小節 ${c.beat} 拍${c.chord ? ` · 和音 ${c.chord}` : ""}`, `bar ${c.bar} beat ${c.beat}${c.chord ? ` · chord ${c.chord}` : ""}`);
  return `${clashTip(c)}\n(${where}${c.count > 1 ? tr(` ほか ${c.count - 1} か所`, ` and ${c.count - 1} more`) : ""})`;
}

export function noteAt(notes: Note[], s: RollScale, x: number, y: number): Note | null {
  const pitch = 127 - Math.floor(y / s.rowH);
  const tick = x / s.pxPerTick;
  // 後勝ち(上に描かれるもの)を優先するため逆順
  for (let i = notes.length - 1; i >= 0; i--) {
    const n = notes[i];
    if (n.pitch === pitch && tick >= n.pos && tick <= n.pos + Math.max(n.dur, 4 / s.pxPerTick)) {
      return n;
    }
  }
  return null;
}

export function nearRightEdge(n: Note, s: RollScale, x: number): boolean {
  const right = (n.pos + n.dur) * s.pxPerTick;
  return right - x < 6 && right - x > -3;
}

/// 囲んだ四角に掛かるノートの ID
export function notesInRect(notes: Note[], s: RollScale, r: { x0: number; y0: number; x1: number; y1: number }): Set<string> {
  const x0 = Math.min(r.x0, r.x1);
  const x1 = Math.max(r.x0, r.x1);
  const y0 = Math.min(r.y0, r.y1);
  const y1 = Math.max(r.y0, r.y1);
  const out = new Set<string>();
  for (const n of notes) {
    const nx0 = n.pos * s.pxPerTick;
    const nx1 = (n.pos + n.dur) * s.pxPerTick;
    const ny = (127 - n.pitch) * s.rowH + s.rowH / 2;
    if (nx1 >= x0 && nx0 <= x1 && ny >= y0 && ny <= y1) out.add(n.id);
  }
  return out;
}

const MAX_CENTS = 2400;

/// カーブを描く対象: 押した時刻にかかるノートのうち、選択中を優先し、なければ高さが近いもの
export function curveTarget(notes: Note[], selected: Set<string>, s: RollScale, x: number, y: number): Note | null {
  const tick = x / s.pxPerTick;
  const covering = notes.filter((n) => tick >= n.pos && tick <= n.pos + n.dur);
  if (covering.length === 0) return null;
  const sel = covering.filter((n) => selected.has(n.id));
  const pool = sel.length > 0 ? sel : covering;
  const rowPitch = 127 - y / s.rowH;
  return pool.reduce((a, b) => (Math.abs(a.pitch - rowPitch) <= Math.abs(b.pitch - rowPitch) ? a : b));
}

export function curveSample(n: Note, s: RollScale, x: number, y: number): { t: number; c: number } {
  const t = Math.max(0, Math.min(n.dur, x / s.pxPerTick - n.pos));
  const centerY = (127 - n.pitch) * s.rowH + s.rowH / 2;
  const c = Math.max(-MAX_CENTS, Math.min(MAX_CENTS, ((centerY - y) / s.rowH) * 100));
  return { t, c };
}

/// 時間の順(同じ所は低い方から)に並べたノートの、`current` の次(dir = 1)・前(-1)。何も選んでいなければ端から、端の先は null
export function stepNote(notes: Note[], current: string | null, dir: 1 | -1): Note | null {
  const order = [...notes].sort((a, b) => a.pos - b.pos || a.pitch - b.pitch);
  const i = current === null ? -1 : order.findIndex((n) => n.id === current);
  if (i < 0) return (dir > 0 ? order[0] : order[order.length - 1]) ?? null;
  return order[i + dir] ?? null;
}
