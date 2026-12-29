<script lang="ts">
  // タイムラインのマスターの行の見出し: 曲全体の音量・オートメーション・エフェクト
  import * as api from "./api";
  import Icon from "./Icon.svelte";
  import TimelineWidthGrip from "./TimelineWidthGrip.svelte";
  import { tr } from "./i18n.svelte";
  import { MASTER_FOCUS_ID, soundDesignStore } from "./selection.svelte";
  import { setMasterVolume } from "./trackActions";
  import type { Project } from "./types";

  let {
    project,
    lanesOpen,
    onToggleLanes,
  }: {
    project: Project;
    /// オートメーションのレーンを開いているか
    lanesOpen: boolean;
    onToggleLanes: () => void;
  } = $props();

  const masterLaneCount = $derived((project.master.automation ?? []).filter((l) => l.points.length > 0).length);

  /// マスター音量のドラッグ中の値(離すまで表示と試聴だけ)
  let masterDrag = $state<number | null>(null);

  function onMasterVolume(e: Event) {
    masterDrag = null;
    setMasterVolume(Number((e.currentTarget as HTMLInputElement).value));
  }
</script>

<div class="track-head">
  <TimelineWidthGrip />
  <div class="head-row">
    <span class="track-name master-name" title={tr("曲全体の音量・エフェクト(書き出しにも入る)", "Volume and effects for the whole song (included in exports)")}>{tr("マスター", "Master")}</span>
    <span class="db master-db">{(masterDrag ?? project.master.volume_db).toFixed(1)} dB</span>
    <button
      class="btn sm icon"
      class:on={lanesOpen}
      onclick={() => onToggleLanes()}
      title={tr(
        `マスターのオートメーション(フェードアウト、マスターのエフェクトの時間変化)${masterLaneCount > 0 ? `。描いてあるレーン ${masterLaneCount} 本` : ""}`,
        `Master automation (fade-outs, master effect changes over time)${masterLaneCount > 0 ? `. ${masterLaneCount} lanes drawn` : ""}`,
      )}
      aria-label={tr("マスターのオートメーション", "Master automation")}><Icon name="spline" /></button
    >
    <button
      class="btn sm icon"
      class:on={soundDesignStore.focus?.trackId === MASTER_FOCUS_ID}
      onclick={() =>
        (soundDesignStore.focus =
          soundDesignStore.focus?.trackId === MASTER_FOCUS_ID ? null : { trackId: MASTER_FOCUS_ID, trackName: tr("マスター", "Master") })}
      title={tr(
        `マスターのエフェクト(曲全体に掛かるコンプ・EQ・リバーブなど)${project.master.effects.length > 0 ? `。${project.master.effects.length} 個` : ""}`,
        `Master effects (compressor, EQ, reverb, etc. on the whole song)${project.master.effects.length > 0 ? `. ${project.master.effects.length} effects` : ""}`,
      )}
      aria-label={tr("マスターのエフェクト", "Master effects")}><Icon name="sliders-horizontal" /></button
    >
  </div>
  <input
    class="vol master-vol"
    type="range"
    min="-40"
    max="6"
    step="0.5"
    value={project.master.volume_db}
    title={tr("マスター音量(曲全体。書き出しにも入る。ダブルクリックで 0 dB)", "Master volume (whole song, included in exports; double-click for 0 dB)")}
    aria-label={tr("マスター音量", "Master volume")}
    oninput={(e) => {
      masterDrag = Number(e.currentTarget.value);
      api.previewEdit([{ op: "set_master_volume", volume_db: masterDrag }]);
    }}
    onchange={onMasterVolume}
    ondblclick={() => {
      masterDrag = null;
      api.applyEdit([{ op: "set_master_volume", volume_db: 0 }], tr("マスター音量を 0.0 dB に変更", "Set master volume to 0.0 dB")).catch(() => {});
    }}
  />
</div>

<style>
  .track-head {
    width: var(--head-w, 200px);
    flex-shrink: 0;
    padding: 6px 8px 6px 10px;
    background: var(--bg-panel);
    border-right: 1px solid var(--border);
    position: sticky;
    left: 0;
    /* 横にスクロールしたとき、再生ヘッド(3)やクリップの中の印(〜4)を見出しの下に隠す */
    z-index: 5;
    /* 低くしたときは、見出しの下の段を隠す(はみ出させない) */
    overflow: hidden;
    display: flex;
    flex-direction: column;
    justify-content: center;
    gap: 5px;
  }

  .head-row {
    display: flex;
    align-items: center;
    gap: 4px;
    height: 20px;
  }

  .track-name {
    flex: 0 0 auto;
    min-width: 0;
    margin-right: 4px;
    font-weight: 600;
    font-size: 13px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .db {
    font-size: 10px;
    font-family: var(--mono);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
    text-align: right;
    flex-shrink: 0;
    white-space: nowrap;
    margin-right: auto;
  }

  /* マスター音量は見出しの幅いっぱい(以前は名前と横並びで短く、触りにくかった) */
  .vol {
    flex: none;
    min-width: 0;
    width: 100%;
    height: 16px;
    margin: 0;
    accent-color: var(--accent);
  }
</style>
