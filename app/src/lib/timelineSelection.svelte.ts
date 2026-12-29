// タイムラインの選択: クリップ(複数)とトラック(複数)。どちらか一方だけを選べる
import { untrack } from "svelte";
import type { Clip, Project, Track } from "./types";

export interface ClipPos {
  track: Track;
  clip: Clip;
}

export class TimelineSelection {
  private getProject: () => Project;
  clips = $state<Set<string>>(new Set());
  /// トラックの複数選択(まとめて削除・ミュート・ソロ)
  tracks = $state<Set<string>>(new Set());
  /// キー操作で選んだクリップ(輪を出す。マウスで選び直すと null)
  cursor = $state<string | null>(null);
  /** Shift+クリックで範囲を選ぶときの起点 */
  private trackAnchor: string | null = null;
  private knownClipIds = new Set<string>();

  constructor(getProject: () => Project) {
    this.getProject = getProject;
    $effect(() => {
      if (this.clips.size > 0) untrack(() => this.tracks.size > 0 && (this.tracks = new Set()));
    });
    $effect(() => {
      // 消えたトラックは選択から外す
      const ids = new Set(getProject().tracks.map((t) => t.id));
      const cur = untrack(() => this.tracks);
      if ([...cur].some((id) => !ids.has(id))) this.tracks = new Set([...cur].filter((id) => ids.has(id)));
    });
    // 消えたクリップ(undo・AI の削除)を選択から外す。
    // 貼り付け直後の新しいクリップは、まだプロジェクトに届いていないだけなので残す
    // (「前回あって今回ない」ものだけ外す)
    $effect(() => {
      const ids = new Set(this.allClips().map((c) => c.clip.id));
      const gone = [...this.clips].filter((id) => this.knownClipIds.has(id) && !ids.has(id));
      this.knownClipIds = ids;
      if (gone.length > 0) {
        this.clips = new Set([...this.clips].filter((id) => !gone.includes(id)));
      }
    });
  }

  /// マウスで選ぶ
  pick(ids: Iterable<string>): void {
    this.clips = new Set(ids);
    this.cursor = null;
  }

  /** 見出しのクリックで選ぶ: そのトラックだけ / Ctrl で足す・外す / Shift で範囲 */
  onTrackHeadClick(e: MouseEvent, track: Track) {
    if ((e.target as HTMLElement).closest("button, input, select, .grip, .w-grip, .h-grip")) return;
    const ids = this.getProject().tracks.map((t) => t.id);
    if (e.shiftKey && this.trackAnchor && ids.includes(this.trackAnchor)) {
      const [a, b] = [ids.indexOf(this.trackAnchor), ids.indexOf(track.id)].sort((x, y) => x - y);
      this.tracks = new Set(ids.slice(a, b + 1));
    } else if (e.ctrlKey || e.metaKey) {
      const next = new Set(this.tracks);
      if (next.has(track.id)) next.delete(track.id);
      else next.add(track.id);
      this.tracks = next;
      this.trackAnchor = track.id;
    } else {
      this.tracks = new Set([track.id]);
      this.trackAnchor = track.id;
    }
    if (this.tracks.size > 0) this.pick([]);
  }
  /** 操作の対象: 押したトラックが選択の中なら選んだ全部、そうでなければそのトラックだけ */
  targetsOf(t: Track): Track[] {
    return this.tracks.has(t.id) && this.tracks.size > 1 ? this.getProject().tracks.filter((x) => this.tracks.has(x.id)) : [t];
  }

  allClips(): ClipPos[] {
    return this.getProject().tracks.flatMap((track) => track.clips.map((clip) => ({ track, clip })));
  }

  /// 今の曲の中のクリップ(消えていれば undefined)
  clipNow(id: string): Clip | undefined {
    for (const t of this.getProject().tracks) {
      const c = t.clips.find((c) => c.id === id);
      if (c) return c;
    }
    return undefined;
  }

  selectedList(): ClipPos[] {
    return this.allClips().filter((c) => this.clips.has(c.clip.id));
  }
}
