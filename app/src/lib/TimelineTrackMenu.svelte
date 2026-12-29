<script lang="ts">
  // トラックの右クリックメニューの中身の動き(並べ替え・色・複製・音声にする・プラグインの画面・削除)
  import * as api from "./api";
  import TrackMenu from "./TrackMenu.svelte";
  import { tr } from "./i18n.svelte";
  import { showError, showToast } from "./toast.svelte";
  import { setTrackColor } from "./trackActions";
  import type { Project, Track } from "./types";

  let {
    project,
    menu = $bindable(null),
    deleteCount,
    onRename,
    onReorder,
    onDelete,
  }: {
    project: Project;
    /// 開いているメニュー(index は実際の並びでの位置)
    menu?: { trackId: string; index: number; x: number; y: number } | null;
    /// 「削除」で消えるトラックの数
    deleteCount: number;
    onRename: (trackId: string) => void;
    onReorder: (trackId: string, to: number) => void;
    onDelete: (track: Track) => void;
  } = $props();

  function startRename(trackId: string) {
    menu = null;
    onRename(trackId);
  }

  function moveTrack(toIndex: number) {
    const at = menu;
    menu = null;
    if (!at || toIndex < 0 || toIndex >= project.tracks.length) return;
    onReorder(at.trackId, toIndex);
  }

  function setMenuTrackColor(color: string | null) {
    const at = menu;
    menu = null;
    if (!at) return;
    setTrackColor(at.trackId, project.tracks[at.index], color);
  }

  /// トラックを複製して直後に置く(クリップ・ノート・エフェクトの ID は新しく振る)
  function duplicateTrack() {
    const at = menu;
    menu = null;
    if (!at) return;
    const src = project.tracks[at.index];
    if (!src) return;
    // 複製はバックエンドで(画面が受け取るトラックには CLAP の状態が入っていないため)
    api.duplicateTrack(src.id).catch(() => {});
  }

  /// トラックを音声にする(描き出しに曲の長さの数分の 1 かかる)
  let bouncing = $state<string | null>(null);
  async function bounceTrack() {
    const at = menu;
    menu = null;
    if (!at || bouncing) return;
    const track = project.tracks[at.index];
    bouncing = at.trackId;
    showToast(
      "ok",
      tr(`「${track?.name ?? "トラック"}」を音声に描き出しています…`, `Rendering "${track?.name ?? "track"}" to audio…`),
    );
    try {
      const r = await api.bounceTrack(at.trackId);
      showToast(
        "ok",
        tr(
          `「${track?.name}」を音声にしました(${r.seconds.toFixed(1)} 秒。元のトラックはミュート、Ctrl+Z で戻せます)`,
          `Rendered "${track?.name}" to audio (${r.seconds.toFixed(1)} s. The original track is muted; Ctrl+Z to undo)`,
        ),
      );
    } catch (e) {
      showError(tr("音声にできませんでした", "Couldn't render to audio"), e);
    } finally {
      bouncing = null;
    }
  }

  function deleteTrack() {
    const at = menu;
    menu = null;
    if (!at) return;
    const track = project.tracks.find((t) => t.id === at.trackId);
    if (!track) return;
    onDelete(track);
  }

  function openClapGui(trackId: string) {
    menu = null;
    api.clapOpenGui(trackId).catch((err) => showError(tr("プラグインの画面を開けませんでした", "Couldn't open the plugin window"), err));
  }
</script>

{#if menu}
  <TrackMenu
    {project}
    x={menu.x}
    y={menu.y}
    index={menu.index}
    bouncing={!!bouncing}
    onRename={() => startRename(menu!.trackId)}
    onColor={setMenuTrackColor}
    onMove={moveTrack}
    onDuplicate={duplicateTrack}
    onBounce={bounceTrack}
    onOpenGui={() => openClapGui(menu!.trackId)}
    onDelete={deleteTrack}
    onClose={() => (menu = null)}
    {deleteCount}
  />
{/if}
