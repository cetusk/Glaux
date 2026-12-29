<script lang="ts">
  // タイムラインのクリップ 1 つ: 名前と印・中身の絵(ノート / 波形)・音声クリップのつまみ・ワープマーカー・処理中の表示
  import AudioClipHandles from "./AudioClipHandles.svelte";
  import AudioClipPreview from "./AudioClipPreview.svelte";
  import ClipPreview from "./ClipPreview.svelte";
  import Icon from "./Icon.svelte";
  import WarpMarkers from "./WarpMarkers.svelte";
  import { aiHighlight } from "./aiHighlight.svelte";
  import type { AudioClipOps } from "./audioClipOps.svelte";
  import type { ClipDragger } from "./clipDrag.svelte";
  import { designSel, designStore } from "./design.svelte";
  import { plural, tr } from "./i18n.svelte";
  import { viewStore } from "./selection.svelte";
  import { followBpm, semitoneText } from "./timelineOps";
  import { clipMarkTitle } from "./trackActions";
  import type { AudioClip, Clip, Project, Track, WarpMarker } from "./types";

  let {
    project,
    track,
    clip,
    pxPerTick,
    tempoSig,
    selected,
    cursor,
    dragger,
    audio,
    onOpen,
    onMenu,
  }: {
    project: Project;
    track: Track;
    clip: Clip;
    pxPerTick: number;
    /// 曲のテンポの並び(変わったら波形を取り直す)
    tempoSig: string;
    selected: boolean;
    /// キー操作で選んでいる所か(輪を出す)
    cursor: boolean;
    dragger: ClipDragger;
    audio: AudioClipOps;
    /// ピアノロールで開く
    onOpen: (e: MouseEvent) => void;
    onMenu: (e: MouseEvent) => void;
  } = $props();

  const reference = $derived(!!track.reference);
  const busy = $derived(audio.busyText(clip.id));

  /// 音声クリップの波形の見え方を決める設定(素材・使い始め・音量・逆再生・音程・ワープ・速さ。テンポに追従しないクリップは曲のテンポで秒数が決まる)
  function peakVariant(c: AudioClip): string {
    return `${c.asset}:${c.offset_samples ?? 0}:${c.gain_db ?? 0}:${c.reverse ? 1 : 0}:${c.pitch_semitones ?? 0}:${c.stretch_quality ?? ""}:${warpSig(c)}:${followBpm(c) ?? tempoSig}`;
  }
  const warpSig = (c: AudioClip) => (c.warp_markers ?? []).map((m) => `${m.source_sample}@${m.clip_tick}`).join();

  /// 波形に渡すワープマーカー(聞こえる位置。クリップの長さを 1 とする)
  const warpPoints = (c: AudioClip, markers: WarpMarker[]) =>
    markers.map((m) => ({ source: m.source_sample, at: (c.reverse ? c.length - m.clip_tick : m.clip_tick) / c.length }));

  // ---- 設計データの状態の印 ----
  function openDesign(e: MouseEvent) {
    e.stopPropagation();
    const idx = project.tracks.filter((t) => t.kind === "midi").findIndex((t) => t.id === track.id);
    if (idx >= 0) {
      designSel.part = idx;
      designSel.sel = { kind: "part", p: idx };
    }
    viewStore.main = "design";
  }
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div
  class="clip {clip.kind}"
  class:reference
  class:dragging={dragger.isMoving(clip.id)}
  class:selected
  class:kbd={cursor}
  class:ai-changed={aiHighlight.clips.has(clip.id)}
  data-clip-id={clip.id}
  style={dragger.style(clip)}
  title={tr(
    `${clip.name} (${clip.id})${clip.kind === "midi" ? " — ダブルクリックでピアノロール" : ""} / クリックで選択(Ctrl・Shift で複数)/ ドラッグで移動(Alt でスナップ解除)/ ${clip.kind === "audio" ? "左端で頭をトリム / " : ""}右端で長さ変更 / 右クリックで分割・複製・削除 / S: 再生ヘッドで分割、Delete: 削除、Ctrl+C/X/V/D / キー: [ と ] で選択を移す、Alt+←→ で移動、Alt+Shift+←→ で長さ${clip.kind === "midi" ? "、Enter でピアノロール" : ""}`,
    `${clip.name} (${clip.id})${clip.kind === "midi" ? " — double-click for the piano roll" : ""} / click to select (Ctrl/Shift for multiple) / drag to move (Alt to disable snap) / ${clip.kind === "audio" ? "left edge to trim the start / " : ""}right edge to resize / right-click to split, duplicate or delete / S: split at playhead, Delete: delete, Ctrl+C/X/V/D / keys: [ and ] to step through clips, Alt+←→ to move, Alt+Shift+←→ to resize${clip.kind === "midi" ? ", Enter for the piano roll" : ""}`,
  )}
  ondblclick={(e) => onOpen(e)}
  oncontextmenu={(e) => onMenu(e)}
  onpointerdown={(e) => dragger.down(e, track, clip)}
  onpointermove={(e) => dragger.move(e)}
  onpointerup={() => dragger.up()}
  onpointercancel={() => dragger.cancel()}
>
  <span class="clip-name"
    >{#if clip.kind === "audio"}<Icon name="audio-lines" size={12} />{:else if clip.loop && clip.loop_len}<span
        title={tr("ループのクリップ", "Loop clip")}><Icon name="infinity" size={12} /></span
      >{/if}{clip.name}{#if followBpm(clip) !== null}<span class="follow" title={tr("テンポに追従中(元の素材の BPM)", "Following tempo (original BPM of the source)")}
        ><Icon name="move-horizontal" size={12} />{followBpm(clip)}</span
      >{/if}{#if clip.kind === "audio" && clip.reverse}<span class="clip-tag" title={tr("逆再生(素材を終わりから頭へ鳴らす)", "Reversed (plays the audio from end to start)")}>⇄ Rev</span
      >{/if}{#if clip.kind === "audio" && clip.pitch_semitones}<span
        class="clip-tag"
        title={tr(`音程を ${semitoneText(clip.pitch_semitones)} 半音ずらしている(長さは同じ)`, `Pitch shifted by ${semitoneText(clip.pitch_semitones)} semitones (same length)`)}
        >{semitoneText(clip.pitch_semitones)} st</span
      >{/if}{#if clip.kind === "audio" && clip.warp_markers?.length}<span
        class="clip-tag"
        title={tr(`ワープマーカー ${clip.warp_markers.length} 個でタイミングを直している`, `Timing adjusted with ${plural(clip.warp_markers.length, "warp marker")}`)}>Warp</span
      >{/if}
    {#if designStore.clips[clip.id]}
      {@const st = designStore.clips[clip.id]}
      <!-- 設計データの状態の印(計画が先に進んだ・手で直した小節・固定の音)。押すと設計画面のそのパートへ -->
      <button
        class="clip-marks"
        type="button"
        title={clipMarkTitle(st)}
        aria-label={clipMarkTitle(st)}
        onpointerdown={(e) => e.stopPropagation()}
        ondblclick={(e) => e.stopPropagation()}
        onclick={(e) => openDesign(e)}
      >
        {#if st.plan === "ahead"}<span class="mk ahead"><Icon name="refresh-cw" size={10} /></span>{/if}
        {#if st.edited_bars?.length}<span class="mk edited"><Icon name="pencil" size={10} />{st.edited_bars.reduce((n, [a, b]) => n + b - a + 1, 0)}</span>{/if}
        {#if st.locked_notes}<span class="mk">🔒{st.locked_notes}</span>{/if}
        {#if st.plan === "in_sync" && !st.edited_bars?.length && !st.locked_notes}<span class="mk sync"><Icon name="check" size={10} /></span>{/if}
      </button>
    {/if}</span
  >
  {#if clip.kind === "midi"}
    <ClipPreview {clip} widthPx={clip.length * pxPerTick} />
  {:else}
    <AudioClipPreview
      clipId={clip.id}
      start={clip.start}
      length={clip.length}
      variant={peakVariant(clip)}
      gainDb={clip.gain_db ?? 0}
      liveGainDb={audio.gainLive?.id === clip.id ? audio.gainLive.db : null}
      warp={warpPoints(clip, clip.warp_markers ?? [])}
      liveWarp={audio.warpLive?.id === clip.id ? warpPoints(clip, audio.warpLive.markers) : null}
      frame={dragger.waveFrame(clip)}
    />
    <AudioClipHandles
      {project}
      {clip}
      {pxPerTick}
      transcribing={audio.transcribing}
      onTranscribe={(mode) => audio.transcribe(track, clip, mode)}
      onGainDrag={(db) => (audio.gainLive = db === null ? null : { id: clip.id, db })}
    />
    <div class="clip-trim-left"></div>
    {#if audio.warpEdit === clip.id || (clip.warp_markers?.length && !dragger.waveFrame(clip))}
      <WarpMarkers
        {project}
        {clip}
        {pxPerTick}
        editing={audio.warpEdit === clip.id}
        onLive={(markers) => (audio.warpLive = markers ? { id: clip.id, markers } : null)}
        onCommit={(markers, label) => audio.commitWarp(clip.id, markers, label)}
        onExit={() => (audio.warpEdit = null)}
      />
    {/if}
  {/if}
  {#if busy}<div class="clip-busy">{busy}</div>{/if}
  <div class="clip-resize"></div>
</div>

<style>
  /* 直前のチャットのターンで AI が変えたクリップ */
  .clip.ai-changed {
    box-shadow:
      0 0 0 2px var(--ai),
      0 0 8px var(--ai);
  }

  .clip {
    position: absolute;
    top: 6px;
    bottom: 6px;
    border-radius: 5px;
    overflow: hidden;
    border: 1px solid var(--light-25);
    padding: 2px 6px;
    cursor: grab;
    touch-action: none;
    user-select: none;
  }

  .clip.selected {
    outline: 2px solid var(--accent);
    outline-offset: -1px;
  }

  /* キー操作で選んでいるクリップの輪(選択の枠の外側に、文字と同じ色で) */
  .clip.selected.kbd {
    outline-color: var(--text);
    outline-offset: 1px;
    box-shadow: 0 0 0 1px var(--accent);
  }

  .clip.dragging {
    opacity: 0.65;
    cursor: grabbing;
    z-index: 2;
  }

  .clip-resize {
    position: absolute;
    top: 0;
    right: 0;
    bottom: 0;
    width: 8px;
    cursor: ew-resize;
    z-index: 2;
  }

  /* 音声クリップの左端: 頭のトリム */
  .clip-trim-left {
    position: absolute;
    top: 0;
    left: 0;
    bottom: 0;
    width: 8px;
    cursor: ew-resize;
    z-index: 2;
  }

  .clip-trim-left:hover {
    background: color-mix(in srgb, var(--white) 25%, transparent);
  }

  .clip-busy {
    position: absolute;
    inset: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    font-size: 11px;
    color: var(--white);
    background: var(--shade-45);
    z-index: 4;
    pointer-events: none;
  }

  .clip.midi {
    background: color-mix(in srgb, color-mix(in srgb, var(--clip-midi) 45%, var(--bg)) var(--clip-alpha), transparent);
  }

  .clip.audio {
    background: color-mix(in srgb, color-mix(in srgb, var(--clip-audio) 45%, var(--bg)) var(--clip-alpha), transparent);
  }

  /* 参考曲のクリップ(曲の音に入らないことが見て分かるように) */
  .clip.audio.reference {
    --clip-audio: var(--reference);
  }

  .clip-marks {
    display: inline-flex;
    margin-left: 6px;
    vertical-align: middle;
    gap: 2px;
    padding: 0 3px;
    border: 0;
    border-radius: var(--r-sm);
    background: color-mix(in srgb, var(--bg) 70%, transparent);
    font-size: 10px;
    line-height: 14px;
    color: var(--text);
    cursor: pointer;
  }

  .clip-marks .mk {
    display: inline-flex;
    align-items: center;
    gap: 1px;
  }

  .clip-marks .ahead {
    color: var(--accent);
  }

  .clip-marks .edited {
    color: var(--human);
  }

  .clip-marks .sync {
    color: var(--text-dim);
  }

  .clip-name {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: 11px;
    white-space: nowrap;
    position: relative;
    z-index: 1;
  }

  .follow {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    opacity: 0.85;
  }

  /* 見出しの小さな札(逆再生・音程) */
  .clip-tag {
    padding: 0 4px;
    border-radius: 3px;
    font-size: 10px;
    line-height: 13px;
    color: var(--white);
    background: var(--shade-50);
  }
</style>
