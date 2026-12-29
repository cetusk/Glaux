// クリップのドラッグ編集(本体で移動、右端で長さ、音声クリップは左端でトリム)。
// 動かしている間は表示(と、音声クリップの端は試聴)だけを変え、離したときに 1 回だけ編集する
import * as api from "./api";
import { plural, tr } from "./i18n.svelte";
import { resizeRight, trimLeft } from "./timelineOps";
import type { TimelineSelection } from "./timelineSelection.svelte";
import type { Clip, Project, Track, WarpMarker } from "./types";

interface ClipDrag {
  clip: Clip;
  trackId: string;
  mode: "move" | "resize" | "trim";
  startX: number;
  startY: number;
  moved: boolean;
  previewStart: number;
  previewLength: number;
  /// 音声クリップの端を動かした後の使い始め(offset_samples)
  previewOffset: number;
  /// 同じく、ワープマーカー(無いクリップは undefined のまま)
  previewWarp: WarpMarker[] | undefined;
  /// 端を動かした後の音を試聴に送ったか(取り消し・元の位置に戻したときに、音も元へ戻す)
  previewed: boolean;
  previewTrackId: string;
  /// 一緒に動かす選択中のクリップ(掴んだクリップを含む)
  group: Set<string>;
}

export class ClipDragger {
  private sel: TimelineSelection;
  private input: () => { project: Project; pxPerTick: number };
  current = $state<ClipDrag | null>(null);
  /// ドラッグ直後の dblclick でピアノロールが開かないようにする
  suppressOpen = false;

  constructor(sel: TimelineSelection, input: () => { project: Project; pxPerTick: number }) {
    this.sel = sel;
    this.input = input;
  }

  private get project() {
    return this.input().project;
  }
  private get pxPerTick() {
    return this.input().pxPerTick;
  }

  /// ドラッグ中の位置を反映したクリップの置き場所
  style(clip: Clip): string {
    let start = clip.start;
    let length = clip.length;
    if (this.current?.moved && this.current.clip.id === clip.id) {
      start = this.current.previewStart;
      length = this.current.previewLength;
    } else if (this.current?.moved && this.current.mode === "move" && this.current.group.has(clip.id)) {
      // 複数選択の一括移動: 掴んだクリップと同じだけずらす
      start = Math.max(0, clip.start + (this.current.previewStart - this.current.clip.start));
    }
    const left = start * this.pxPerTick;
    const width = Math.max(length * this.pxPerTick, 8);
    return `left:${left}px;width:${width}px`;
  }

  /// 端をドラッグしている間、波形を元の位置と幅のまま置く(枠だけが動いて、音の位置は動かないように見せる)
  waveFrame(clip: Clip): { left: number; width: number } | null {
    const d = this.current;
    if (!d?.moved || d.clip.id !== clip.id || d.mode === "move") return null;
    return { left: (d.clip.start - d.previewStart) * this.pxPerTick, width: Math.max(d.clip.length * this.pxPerTick, 8) };
  }

  /// このクリップが動いている最中か(一括移動の仲間も)
  isMoving(id: string): boolean {
    const d = this.current;
    return !!d?.moved && (d.clip.id === id || (d.mode === "move" && d.group.has(id)));
  }

  /// ドラッグ中のクリップの、別のトラックへの移動先か
  isDropTarget(trackId: string): boolean {
    const d = this.current;
    return !!d?.moved && d.previewTrackId === trackId && d.previewTrackId !== d.trackId;
  }

  down(e: PointerEvent, track: Track, clip: Clip) {
    const sel = this.sel;
    if (e.button !== 0) return;
    // Ctrl / Shift クリック: 選択に追加・除外(ドラッグはしない)
    if (e.ctrlKey || e.metaKey || e.shiftKey) {
      const next = new Set(sel.clips);
      if (next.has(clip.id)) next.delete(clip.id);
      else next.add(clip.id);
      sel.pick(next);
      return;
    }
    if (!sel.clips.has(clip.id)) sel.pick([clip.id]);
    sel.cursor = null;
    const grabbed = (e.target as HTMLElement).classList;
    const mode = grabbed.contains("clip-resize") ? "resize" : grabbed.contains("clip-trim-left") ? "trim" : "move";
    this.current = {
      clip,
      trackId: track.id,
      mode,
      startX: e.clientX,
      startY: e.clientY,
      moved: false,
      previewStart: clip.start,
      previewLength: clip.length,
      previewOffset: clip.kind === "audio" ? (clip.offset_samples ?? 0) : 0,
      previewWarp: clip.kind === "audio" ? clip.warp_markers : undefined,
      previewed: false,
      previewTrackId: track.id,
      group: new Set(sel.clips),
    };
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }

  move(e: PointerEvent) {
    const d = this.current;
    if (!d) return;
    if (!d.moved && Math.abs(e.clientX - d.startX) < 4 && Math.abs(e.clientY - d.startY) < 4) {
      return;
    }
    d.moved = true;
    const snap = e.altKey ? 1 : this.project.ppq; // 1 拍スナップ(Alt で解除)
    const dxTick = (e.clientX - d.startX) / this.pxPerTick;
    if (d.mode === "trim" || (d.mode === "resize" && d.clip.kind === "audio" && d.clip.reverse)) {
      if (d.clip.kind !== "audio") return;
      // 使い始めも一緒に動く編集(左端のトリムと、逆再生のクリップの右端)
      const edge =
        d.mode === "trim"
          ? trimLeft(this.project, d.clip, Math.round((d.clip.start + dxTick) / snap) * snap)
          : resizeRight(this.project, d.clip, Math.round((d.clip.length + dxTick) / snap) * snap);
      if (edge.start === d.previewStart && edge.length === d.previewLength) return;
      d.previewStart = edge.start;
      d.previewLength = edge.length;
      d.previewOffset = edge.offset_samples;
      d.previewWarp = edge.warp_markers;
      d.previewed = true;
      api.previewEdit([{ op: "replace_clip", id: d.clip.id, clip: { ...d.clip, ...edge } }]);
    } else if (d.mode === "resize") {
      const raw = d.clip.length + dxTick;
      d.previewLength = Math.max(240, Math.round(raw / snap) * snap);
    } else {
      const raw = d.clip.start + dxTick;
      // 一括移動では、いちばん左のクリップが 0 より前に出ないように抑える
      const minStart = Math.min(
        ...this.sel.allClips().filter((c) => d.group.has(c.clip.id)).map((c) => c.clip.start),
      );
      const lowest = d.clip.start - minStart;
      d.previewStart = Math.max(lowest, Math.round(raw / snap) * snap);
      // 縦方向(トラック移動)は 1 つだけ動かすときに限る
      if (d.group.size > 1) return;
      // 縦方向: ポインタ直下のレーンが同種トラックなら移動先にする
      const lane = (document.elementFromPoint(e.clientX, e.clientY) as HTMLElement | null)?.closest(
        ".lane",
      ) as HTMLElement | null;
      const tid = lane?.dataset.trackId;
      if (tid) {
        const t = this.project.tracks.find((t) => t.id === tid);
        if (t && t.kind === (d.clip.kind === "midi" ? "midi" : "audio")) {
          d.previewTrackId = tid;
        }
      }
    }
  }

  /// ドラッグを取り消された: 試聴の音も元に戻す
  cancel() {
    const d = this.current;
    this.current = null;
    if (d?.previewed) api.previewEdit([{ op: "replace_clip", id: d.clip.id, clip: d.clip }]);
  }

  up() {
    const d = this.current;
    this.current = null;
    if (!d) return;
    if (!d.moved) {
      // クリックだけ: 複数選択中でもそのクリップ 1 つの選択に絞る
      this.sel.pick([d.clip.id]);
      return;
    }
    if (d.mode === "move" && d.group.size > 1) {
      const delta = d.previewStart - d.clip.start;
      if (delta === 0) return;
      this.suppressOpen = true;
      setTimeout(() => (this.suppressOpen = false), 400);
      const cmds = this.sel.allClips()
        .filter((c) => d.group.has(c.clip.id))
        .map((c) => ({ op: "move_clip", id: c.clip.id, start: Math.max(0, c.clip.start + delta) }));
      api.applyEdit(cmds, tr(`クリップ ${cmds.length} 個を移動`, `Move ${plural(cmds.length, "clip")}`)).catch(() => {});
      return;
    }
    this.suppressOpen = true;
    setTimeout(() => (this.suppressOpen = false), 400);
    if (d.previewed) {
      if (d.previewStart === d.clip.start && d.previewLength === d.clip.length) {
        // 元の位置に戻して離した: 編集にはせず、試聴の音だけ戻す
        api.previewEdit([{ op: "replace_clip", id: d.clip.id, clip: d.clip }]);
        return;
      }
      const edge = { start: d.previewStart, length: d.previewLength, offset_samples: d.previewOffset, warp_markers: d.previewWarp };
      const bars = (d.previewLength / (this.project.ppq * 4)).toFixed(2);
      api
        .applyEdit(
          [{ op: "replace_clip", id: d.clip.id, clip: { ...(this.sel.clipNow(d.clip.id) ?? d.clip), ...edge } }],
          d.mode === "trim"
            ? tr(`${d.clip.name} の左端をトリム(長さ ${bars} 小節相当)`, `Trim the start of ${d.clip.name} (${bars} bars long)`)
            : tr(`${d.clip.name} の長さを ${bars} 小節相当に変更`, `Resize ${d.clip.name} to ${bars} bars`),
        )
        .catch(() => {});
    } else if (d.mode === "resize") {
      if (d.previewLength !== d.clip.length) {
        api
          .applyEdit(
            [{ op: "resize_clip", id: d.clip.id, length: d.previewLength }],
            tr(
              `${d.clip.name} の長さを ${(d.previewLength / (this.project.ppq * 4)).toFixed(2)} 小節相当に変更`,
              `Resize ${d.clip.name} to ${(d.previewLength / (this.project.ppq * 4)).toFixed(2)} bars`,
            ),
          )
          .catch(() => {});
      }
    } else if (d.mode === "move" && (d.previewStart !== d.clip.start || d.previewTrackId !== d.trackId)) {
      const cmd: Record<string, unknown> = {
        op: "move_clip",
        id: d.clip.id,
        start: d.previewStart,
      };
      if (d.previewTrackId !== d.trackId) cmd.track = d.previewTrackId;
      const destName = this.project.tracks.find((t) => t.id === d.previewTrackId)?.name ?? "";
      api
        .applyEdit(
          [cmd],
          d.previewTrackId !== d.trackId
            ? tr(`${d.clip.name} を ${destName} へ移動`, `Move ${d.clip.name} to ${destName}`)
            : tr(`${d.clip.name} を移動`, `Move ${d.clip.name}`),
        )
        .catch(() => {});
    }
  }
}
