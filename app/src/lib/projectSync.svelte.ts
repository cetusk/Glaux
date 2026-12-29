// 曲と履歴を裏側から取り直して持つ(App が 1 つだけ作る)。変更の通知を受けて、変わったトラックだけ・履歴だけ・全体の
// どれを取り直すかを決める。追い越し・連続した通知の合流もここで面倒を見る
import * as api from "./api";
import { refreshClashes } from "./clash.svelte";
import { refreshHarmony } from "./harmony.svelte";
import { projectRev } from "./selection.svelte";
import type { AppInfo, EntrySummary, HistorySnapshot, Project } from "./types";

/// 履歴を「さらに読み込む」1 回で増やす件数
const HISTORY_STEP = 1000;

export class ProjectSync {
  // 曲は丸ごと差し替えて更新する(深いリアクティブにすると、全体を取り直すたびに全ノートがプロキシになる)。
  // 中を直接書き換えても画面は変わらないので、変えるときは新しいオブジェクトを代入する
  project = $state.raw<Project | null>(null);
  version = $state(0);
  // 履歴も丸ごと差し替える(数千件になりうる)
  entries = $state.raw<EntrySummary[]>([]);
  historyTotal = $state(0);
  redoable = $state.raw<EntrySummary[]>([]);
  info = $state<AppInfo | null>(null);
  error = $state<string | null>(null);

  /// 取り直しの通し番号。後から始めた取り直しがあれば、先に始めた方の結果は捨てる
  /// (トラックだけの取り直しと全体の取り直しが追い越し合って、古い内容で上書きしないように)
  private seq = 0;
  /// 別の曲を開いた通知を受けてから、まだ曲を取り直していないか
  private songSwitched = false;
  /// 履歴を最新から何件持つか(履歴パネルの「さらに読み込む」で増える。曲を替えたら戻す)
  private historyLimit = api.HISTORY_LIMIT;
  /// 合流の窓の間にたまった変更通知
  private pendingChanges: api.ProjectChangedEvent[] = [];
  private refreshTimer: ReturnType<typeof setTimeout> | undefined;
  private refreshPending = false;
  private clearCaches: () => void;

  /// `clearCaches`: 別の曲になったときに、前の曲の控えを捨てる処理(音色エディタも使うので、呼ぶ側から渡す)
  constructor(clearCaches: () => void) {
    this.clearCaches = clearCaches;
  }

  private setHistory(h: HistorySnapshot) {
    this.entries = h.entries;
    this.historyTotal = h.total;
    this.redoable = h.redoable ?? [];
  }

  /// 曲と履歴を丸ごと取り直す
  async refresh(): Promise<void> {
    const seq = ++this.seq;
    try {
      const [p, h] = await Promise.all([api.getProject(), api.getHistory(this.historyLimit)]);
      if (seq !== this.seq) return;
      // 別の曲になったら、前の曲の波形・音色エディタの控えなどを捨てる(トラックの ID は曲の写しで同じことがある)
      if (this.songSwitched || (this.project && this.project.meta.created !== p.project.meta.created)) {
        this.clearCaches();
        this.historyLimit = api.HISTORY_LIMIT;
      }
      this.songSwitched = false;
      this.project = p.project;
      projectRev.value += 1;
      this.version = p.project_version;
      this.setHistory(h);
      refreshHarmony(p.project);
      refreshClashes(p.project);
      this.error = null;
      // プロジェクトの移動・切り替えでパスが変わることがあるのでフッターも更新
      api.appInfo().then((i) => (this.info = i)).catch(() => {});
    } catch (e) {
      this.error = String(e);
    }
  }

  /// 履歴をさらに前まで読み込む
  async loadMoreHistory(): Promise<void> {
    this.historyLimit = Math.max(this.historyLimit, this.entries.length) + HISTORY_STEP;
    const seq = this.seq;
    try {
      const h = await api.getHistory(this.historyLimit);
      // 待っている間に曲の取り直しが始まっていれば、そちらが新しい件数で読む
      if (seq === this.seq) this.setHistory(h);
    } catch (e) {
      this.error = String(e);
    }
  }

  /// 保険: ウィンドウにフォーカスが戻ったとき、変更の通知を取りこぼしていないか確かめる。
  /// 版と曲のフォルダが手元と同じなら何もしない(取り直すと全パネルが読み直し、聴き比べも終わってしまう)
  async checkFocus(): Promise<void> {
    const dir = this.info?.project_dir;
    if (this.project && dir !== undefined) {
      try {
        const [t, i] = await Promise.all([api.getTracks([]), api.appInfo()]);
        if (t.project_version === this.version && i.project_dir === dir) {
          this.error = null;
          return;
        }
      } catch {
        // 確かめられなければ取り直す
      }
    }
    this.refresh();
  }

  /// 変更の通知を受ける(計画だけの変更は、呼ぶ側で除いておく)
  onChanged(ev: api.ProjectChangedEvent, switched: boolean): void {
    if (switched) this.songSwitched = true;
    this.pendingChanges.push(ev);
    this.schedule();
  }

  // 変更イベントの合流: 先頭は即時、連続分は 80ms 窓でまとめて 1 回だけ再取得する
  // (AI の連続編集で全量再取得が毎回走るのを防ぐ)
  private schedule() {
    if (this.refreshTimer) {
      this.refreshPending = true;
      return;
    }
    this.sync();
    this.refreshTimer = setTimeout(() => {
      this.refreshTimer = undefined;
      if (this.refreshPending) {
        this.refreshPending = false;
        this.schedule();
      }
    }, 80);
  }

  // ---- 変わったトラックだけの取り直し ----
  // 変更がトラックの中だけ(クリップ・ノート・つまみ・エフェクト・オートメーション・トラックの設定)で、
  // 版が手元の続きになっているときは、そのトラックだけを取り直して差し替える。
  // それ以外(トラックの追加・削除・並べ替え、テンポ、マスター、切り替えなど)は全体を取り直す

  /** トラックだけで済むなら、そのトラックの ID と、取り直した後の版。済まなければ null */
  private changedTracks(evs: api.ProjectChangedEvent[]): { ids: Set<string>; version: number } | null {
    const p = this.project;
    if (!p || evs.length === 0) return null;
    const ids = new Set<string>();
    let v = this.version;
    for (const ev of evs) {
      if (ev.project_version !== v + 1) return null;
      v = ev.project_version;
      if (!ev.changes || ev.changes.length === 0) return null;
      for (const c of ev.changes) {
        let id: string | undefined;
        switch (c.kind) {
          case "track_prop_changed":
            id = c.id;
            break;
          case "clips_changed":
          case "param_changed":
          case "device_changed":
          case "effects_changed":
          case "automation_changed":
            id = c.track;
            break;
          case "notes_changed":
            id = p.tracks.find((t) => t.clips.some((cl) => cl.id === c.clip))?.id;
            break;
          default:
            return null;
        }
        if (!id || !p.tracks.some((t) => t.id === id)) return null;
        ids.add(id);
      }
    }
    return { ids, version: v };
  }

  private async sync(): Promise<void> {
    const evs = this.pendingChanges;
    this.pendingChanges = [];
    // 履歴だけの変更(チェックポイント)なら曲は取り直さず、履歴の表示だけを更新する
    if (evs.length > 0 && evs.every((e) => e.history_only) && evs[0].project_version === this.version + 1) {
      const seq = ++this.seq;
      try {
        const h = await api.getHistory(this.historyLimit);
        if (seq !== this.seq) return;
        this.version = evs[evs.length - 1].project_version;
        this.setHistory(h);
      } catch {
        this.refresh();
      }
      return;
    }
    const partial = this.changedTracks(evs);
    if (!partial) return this.refresh();
    const seq = ++this.seq;
    try {
      const [t, h] = await Promise.all([api.getTracks([...partial.ids]), api.getHistory(this.historyLimit)]);
      if (seq !== this.seq) return;
      const p = this.project;
      if (!p || t.project_version !== partial.version || t.tracks.length !== partial.ids.size) return this.refresh();
      const tracks = [...p.tracks];
      for (const nt of t.tracks) {
        const i = tracks.findIndex((x) => x.id === nt.id);
        if (i < 0) return this.refresh();
        tracks[i] = nt;
      }
      // 変わらないトラックは同じオブジェクトのまま(描き直しの判定がそのまま効く)
      const next = { ...p, tracks };
      this.project = next;
      this.version = t.project_version;
      projectRev.value += 1;
      this.setHistory(h);
      refreshHarmony(next);
      refreshClashes(next);
      this.error = null;
    } catch {
      this.refresh();
    }
  }
}
