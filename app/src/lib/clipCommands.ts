// クリップの編集: コマンドを作って送る(削除・複製・貼り付け・分割・ループ・キー操作の移動と長さ)
import * as api from "./api";
import { newClipId } from "./ids";
import { plural, tr } from "./i18n.svelte";
import { cloneClip, expandLoopCommand, MIN_CLIP_TICKS, resizeRight } from "./timelineOps";
import type { ClipPos } from "./timelineSelection.svelte";
import type { Clip, Project } from "./types";

export function deleteClips(ids: string[]) {
  if (ids.length === 0) return;
  api
    .applyEdit(
      ids.map((id) => ({ op: "remove_clip", id })),
      ids.length === 1 ? tr("クリップを削除", "Delete clip") : tr(`クリップ ${ids.length} 個を削除`, `Delete ${plural(ids.length, "clip")}`),
    )
    .catch(() => {});
}

export function setLoop(clip: Clip, on: boolean) {
  if (clip.kind !== "midi") return;
  api
    .applyEdit(
      [{ op: "set_clip_loop", id: clip.id, loop_len: on ? clip.length : null }],
      on ? tr(`${clip.name} をループにする`, `Loop ${clip.name}`) : tr(`${clip.name} のループを解除`, `Unloop ${clip.name}`),
    )
    .catch(() => {});
}

export function expandLoop(clip: Clip) {
  const cmd = expandLoopCommand(clip);
  if (!cmd) return;
  api.applyEdit([cmd], tr(`${clip.name} の繰り返しをノートに展開`, `Expand ${clip.name} loop into notes`)).catch(() => {});
}

/// `at`(絶対 tick)で分割。範囲外のクリップは対象外。
/// ループクリップは繰り返しをノートに展開してから分割する(同じ 1 undo)
export function splitClips(targets: Clip[], at: number) {
  const cmds = targets
    .filter((c) => at > c.start && at < c.start + c.length)
    .flatMap((c) => {
      const expand = expandLoopCommand(c);
      const split = { op: "split_clip", id: c.id, at: Math.round(at), new_id: newClipId() };
      return expand ? [expand, split] : [split];
    });
  if (cmds.length === 0) return false;
  const n = cmds.filter((c) => c.op === "split_clip").length;
  api
    .applyEdit(cmds, n === 1 ? tr("クリップを分割", "Split clip") : tr(`クリップ ${n} 個を分割`, `Split ${plural(n, "clip")}`))
    .catch(() => {});
  return true;
}

/// コピーしたクリップの中身と、元のトラック・先頭からの相対位置
export type ClipBoard = { trackId: string; offset: number; clip: Clip }[];

export function copyOf(list: ClipPos[]): ClipBoard {
  const minStart = Math.min(...list.map((c) => c.clip.start));
  return list.map((c) => ({
    trackId: c.track.id,
    offset: c.clip.start - minStart,
    clip: JSON.parse(JSON.stringify(c.clip)) as Clip,
  }));
}

/// 貼り付け: `playhead`(1 拍に丸める)を先頭に、元のトラックへ置く。作ったクリップの ID を返す
export function pasteClips(project: Project, board: ClipBoard, playhead: number): string[] {
  const at = Math.round(playhead / project.ppq) * project.ppq;
  const tracks = new Set(project.tracks.map((t) => t.id));
  const cmds = board
    .filter((b) => tracks.has(b.trackId))
    .map((b) => ({ op: "add_clip", track: b.trackId, clip: cloneClip(b.clip, at + b.offset) }));
  if (cmds.length === 0) return [];
  api.applyEdit(cmds, tr(`クリップ ${cmds.length} 個を貼り付け`, `Paste ${plural(cmds.length, "clip")}`)).catch(() => {});
  return cmds.map((c) => c.clip.id as string);
}

/// 複製: 選択範囲の直後に同じ並びで置く。作ったクリップの ID を返す
export function duplicateClips(list: ClipPos[]): string[] {
  if (list.length === 0) return [];
  const minStart = Math.min(...list.map((c) => c.clip.start));
  const maxEnd = Math.max(...list.map((c) => c.clip.start + c.clip.length));
  const cmds = list.map((c) => ({
    op: "add_clip",
    track: c.track.id,
    clip: cloneClip(c.clip, maxEnd + (c.clip.start - minStart)),
  }));
  api.applyEdit(cmds, tr(`クリップ ${cmds.length} 個を複製`, `Duplicate ${plural(cmds.length, "clip")}`)).catch(() => {});
  return cmds.map((c) => c.clip.id as string);
}

// ---- キー操作(選んだクリップをまとめて。相対の量はここで絶対値にしてから送る) ----

/// `tick` から見て、進む向きの次の格子の位置
export function nextGrid(tick: number, grid: number, dir: 1 | -1): number {
  return dir > 0 ? (Math.floor(tick / grid) + 1) * grid : (Math.ceil(tick / grid) - 1) * grid;
}

export interface ClipEditPlan {
  commands: Record<string, unknown>[];
  label: string;
  /// `lead` のクリップの、編集した後の位置と長さ
  start: number;
  length: number;
}

/// `lead` を次の格子へ動かし、ほかの選んだクリップも同じだけずらす。動かせなければ null
export function planMove(list: ClipPos[], lead: Clip, grid: number, dir: 1 | -1): ClipEditPlan | null {
  // いちばん左のクリップが 0 より前に出ないように抑える
  const minStart = Math.min(...list.map((c) => c.clip.start));
  const delta = Math.max(nextGrid(lead.start, grid, dir) - lead.start, -minStart);
  if (delta === 0 || list.length === 0) return null;
  return {
    commands: list.map(({ clip }) => ({ op: "move_clip", id: clip.id, start: clip.start + delta })),
    label:
      list.length === 1
        ? tr(`${lead.name} を移動`, `Move ${lead.name}`)
        : tr(`クリップ ${list.length} 個を移動`, `Move ${plural(list.length, "clip")}`),
    start: lead.start + delta,
    length: lead.length,
  };
}

/// `lead` の右端を次の格子へ動かし、ほかの選んだクリップも同じだけ伸び縮みさせる。変わらなければ null
export function planResize(project: Project, list: ClipPos[], lead: Clip, grid: number, dir: 1 | -1): ClipEditPlan | null {
  const end = lead.start + lead.length;
  const delta = nextGrid(end, grid, dir) - end;
  let start = lead.start;
  let length = lead.length;
  const commands: Record<string, unknown>[] = [];
  for (const { clip } of list) {
    const want = Math.max(MIN_CLIP_TICKS, clip.length + delta);
    if (want === clip.length || (delta < 0 && want > clip.length)) continue;
    let next = { start: clip.start, length: want };
    if (clip.kind === "audio" && clip.reverse) {
      // 逆再生のクリップは、右端を動かすと使い始めも動く
      const edge = resizeRight(project, clip, want);
      if (edge.length === clip.length) continue;
      commands.push({ op: "replace_clip", id: clip.id, clip: { ...clip, ...edge } });
      next = edge;
    } else {
      commands.push({ op: "resize_clip", id: clip.id, length: want });
    }
    if (clip.id === lead.id) ({ start, length } = next);
  }
  if (commands.length === 0) return null;
  const bars = (length / (project.ppq * 4)).toFixed(2);
  return {
    commands,
    label:
      commands.length === 1 && list.length === 1
        ? tr(`${lead.name} の長さを ${bars} 小節相当に変更`, `Resize ${lead.name} to ${bars} bars`)
        : tr(`クリップ ${commands.length} 個の長さを変更`, `Resize ${plural(commands.length, "clip")}`),
    start,
    length,
  };
}
