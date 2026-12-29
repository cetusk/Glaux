// ピアノロールのノートの編集: コマンドを作って送る(移動・長さ・追加・削除・貼り付け・奏法・固定・クオンタイズなど)。
// 動かさなかった・送る物が無かったときは null / false を返す。相対の量はここで絶対値にしてから送る
import * as api from "./api";
import { newNoteId } from "./ids";
import { plural, tr } from "./i18n.svelte";
import { lenOf } from "./pianoRollHit";
import { ART_LABELS, noteName, SNAP_OPTIONS } from "./pianoRollOps";
import type { ClipboardNote } from "./selection.svelte";
import type { Articulation, MidiClip, Note } from "./types";

/// ノートの長さの下限(tick)
export const MIN_NOTE_TICKS = 60;

async function applyEdit(commands: unknown[], label: string): Promise<void> {
  // 失敗は api.applyEdit がトーストで知らせる
  await api.applyEdit(commands, label).catch(() => {});
}

const update = (clip: MidiClip, changes: Record<string, unknown>[], label: string) =>
  applyEdit([{ op: "update_notes", clip: clip.id, changes }], label);

const picked = (clip: MidiClip, ids: Set<string>): Note[] => clip.notes.filter((n) => ids.has(n.id));

/// ドラッグの移動(クリップと鍵盤の範囲に収める)
export function moveNotes(clip: MidiClip, ids: Set<string>, dt: number, dp: number): void {
  const changes = picked(clip, ids).map((n) => ({
    id: n.id,
    pos: Math.max(0, Math.min(lenOf(clip) - 1, n.pos + dt)),
    pitch: Math.max(0, Math.min(127, n.pitch + dp)),
  }));
  if (changes.length > 0) update(clip, changes, tr(`ノートを移動(${changes.length} 個)`, `Move notes (${changes.length})`));
}

/// ノートを時間(tick)と音の高さ(半音)でずらす。範囲外に出るなら何もしない
export function nudgeNotes(clip: MidiClip, ids: Set<string>, dt: number, dp: number): Promise<void> | null {
  const targets = picked(clip, ids);
  if (targets.length === 0) return null;
  if (targets.some((n) => n.pos + dt < 0 || n.pitch + dp < 0 || n.pitch + dp > 127)) return null;
  const changes = targets.map((n) => ({
    id: n.id,
    ...(dt !== 0 ? { pos: n.pos + dt } : {}),
    ...(dp !== 0 ? { pitch: n.pitch + dp } : {}),
  }));
  const what =
    dp !== 0
      ? `${Math.abs(dp) === 12 ? "1 オクターブ" : "半音"}${dp > 0 ? "上げる" : "下げる"}`
      : `${dt > 0 ? "後ろ" : "前"}へずらす`;
  const whatEn =
    dp !== 0
      ? `${dp > 0 ? "up" : "down"} ${Math.abs(dp) === 12 ? "an octave" : "a semitone"}`
      : dt > 0
        ? "later"
        : "earlier";
  return update(clip, changes, tr(`ノート ${targets.length} 個を${what}`, `Move ${plural(targets.length, "note")} ${whatEn}`));
}

const resizeLabel = (n: number) =>
  n === 1 ? tr("ノートの長さを変更", "Change note length") : tr(`ノートの長さを変更(${n} 個)`, `Change note length (${n})`);

/// ドラッグで長さを変える
export function resizeNotes(clip: MidiClip, ids: Set<string>, dt: number): void {
  const changes = picked(clip, ids).map((n) => ({
    id: n.id,
    dur: Math.max(MIN_NOTE_TICKS, Math.min(lenOf(clip) - n.pos, n.dur + dt)),
  }));
  if (changes.length > 0) update(clip, changes, resizeLabel(changes.length));
}

/// キー操作で長さを `dt` ずつ伸び縮みさせる。縮めて下限を割る・クリップの終わりを越えるノートは、そのままか終わりまで
export function stretchNotes(clip: MidiClip, ids: Set<string>, dt: number): Promise<void> | null {
  const changes = picked(clip, ids).flatMap((n) => {
    const want = Math.min(lenOf(clip) - n.pos, n.dur + dt);
    if (want < MIN_NOTE_TICKS || want === n.dur || (dt > 0 && want < n.dur)) return [];
    return [{ id: n.id, dur: want }];
  });
  return changes.length > 0 ? update(clip, changes, resizeLabel(changes.length)) : null;
}

/// ノートを 1 つ足す(ベロシティ 100)。足した ID を返す
export function addNote(clip: MidiClip, note: { pos: number; dur: number; pitch: number }, label: string): string {
  const id = newNoteId();
  applyEdit([{ op: "add_notes", clip: clip.id, notes: [{ id, ...note, vel: 100 }] }], label);
  return id;
}

/// `tick` をノートの頭にできる位置に収める(クリップの終わりより手前)
export const clampPos = (clip: MidiClip, tick: number) => Math.max(0, Math.min(tick, lenOf(clip) - MIN_NOTE_TICKS));

export function removeNotes(clip: MidiClip, ids: string[]): void {
  applyEdit([{ op: "remove_notes", clip: clip.id, ids }], tr(`ノートを削除(${ids.length} 個)`, `Delete notes (${ids.length})`));
}

/// コピーする中身(先頭のノートからの相対の位置で)
export function copyNotes(list: Note[]): ClipboardNote[] {
  const minPos = Math.min(...list.map((n) => n.pos));
  return list.map((n) => ({
    dpos: n.pos - minPos,
    dur: n.dur,
    pitch: n.pitch,
    vel: n.vel,
    articulation: n.articulation,
  }));
}

/// 貼り付け。足した ID を返す
export function pasteNotes(clip: MidiClip, items: ClipboardNote[], at: number): string[] {
  const anchor = clampPos(clip, at);
  const notes = items.map((c) => ({
    id: newNoteId(),
    pos: Math.max(0, Math.min(lenOf(clip) - 1, anchor + c.dpos)),
    dur: c.dur,
    pitch: c.pitch,
    vel: c.vel,
    ...(c.articulation && c.articulation !== "normal" ? { articulation: c.articulation } : {}),
  }));
  applyEdit([{ op: "add_notes", clip: clip.id, notes }], tr(`ノートを貼り付け(${notes.length} 個)`, `Paste notes (${notes.length})`));
  return notes.map((n) => n.id);
}

export function setCurve(clip: MidiClip, noteId: string, curve: { tick: number; cents: number }[]): void {
  update(
    clip,
    [{ id: noteId, pitch_curve: curve }],
    curve.length === 0 ? tr("ピッチカーブを削除", "Delete pitch curve") : tr("ピッチカーブを描画", "Draw pitch curve"),
  );
}

/// ポルタメントの滑る時間(0 = トラックの設定に戻す)
export function setGlide(clip: MidiClip, notes: Note[], ms: number): void {
  update(
    clip,
    notes.map((n) => ({ id: n.id, glide_ms: ms })),
    ms > 0
      ? tr(
          `ポルタメントの滑る時間を ${ms}ms に(${notes.length} ノート)`,
          `Set portamento glide time to ${ms}ms (${plural(notes.length, "note")})`,
        )
      : tr(
          `ポルタメントの滑る時間をトラックの設定に戻す(${notes.length} ノート)`,
          `Reset portamento glide time to the track setting (${plural(notes.length, "note")})`,
        ),
  );
}

/// クオンタイズ(`ids` が空ならクリップ全体。開始位置をスナップの格子へ寄せる。長さは変えない)。もうそろっていれば false
export function quantizeNotes(clip: MidiClip, ids: Set<string>, grid: number, strength: number): boolean {
  const len = lenOf(clip);
  const targets = clip.notes.filter((n) => ids.size === 0 || ids.has(n.id));
  // 格子は曲の小節線に合わせる(クリップの頭が拍の途中にあっても)
  const changes = targets
    .map((n) => {
      const abs = clip.start + n.pos;
      const want = Math.round(abs / grid) * grid - clip.start;
      const pos = Math.min(Math.max(0, Math.round(n.pos + (want - n.pos) * strength)), len - 1);
      return { id: n.id, pos, old: n.pos };
    })
    .filter((c) => c.pos !== c.old)
    .map(({ id, pos }) => ({ id, pos }));
  const unit = SNAP_OPTIONS.find((o) => o.ticks === grid)?.label ?? `${grid} tick`;
  if (changes.length === 0) return false;
  update(
    clip,
    changes,
    tr(
      `クオンタイズ ${unit}${strength < 1 ? ` ${Math.round(strength * 100)}%` : ""}(${changes.length} ノート)`,
      `Quantize ${unit}${strength < 1 ? ` ${Math.round(strength * 100)}%` : ""} (${plural(changes.length, "note")})`,
    ),
  );
  return true;
}

/// 固定をトグルする(全部が固定なら外す)。固定の音は AI の編集で変わらない(人はいつでも変えられる)
export function toggleLock(clip: MidiClip, ids: Set<string>): void {
  const notes = picked(clip, ids);
  if (notes.length === 0) return;
  const allLocked = notes.every((n) => n.locked);
  update(
    clip,
    notes.map((n) => ({ id: n.id, locked: !allLocked })),
    allLocked
      ? tr(`固定を外す(${notes.length} 音)`, `Unlock notes (${notes.length})`)
      : tr(`固定する(${notes.length} 音。AI が変えない)`, `Lock notes (${notes.length}; AI won't change them)`),
  );
}

/// 奏法をトグルする(全部が同じ奏法なら通常に戻す)
export function toggleArticulation(clip: MidiClip, ids: Set<string>, art: Articulation): void {
  const notes = picked(clip, ids);
  if (notes.length === 0) return;
  const allHave = notes.every((n) => (n.articulation ?? "normal") === art);
  const target: Articulation = allHave ? "normal" : art;
  update(
    clip,
    notes.map((n) => ({ id: n.id, articulation: target })),
    allHave
      ? tr(`${ART_LABELS[art]}を解除(${notes.length} ノート)`, `Remove ${ART_LABELS[art]} (${plural(notes.length, "note")})`)
      : tr(`${ART_LABELS[art]}を設定(${notes.length} ノート)`, `Set ${ART_LABELS[art]} (${plural(notes.length, "note")})`),
  );
}

/// 打ち込みの文(ダブルクリック・フレット盤・Enter)
export const addLabel = (pitch: number) => tr(`ノートを追加(${noteName(pitch)})`, `Add note (${noteName(pitch)})`);
export const enterLabel = (pitch: number) => tr(`ノートを打ち込み(${noteName(pitch)})`, `Enter note (${noteName(pitch)})`);
