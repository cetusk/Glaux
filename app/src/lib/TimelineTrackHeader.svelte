<script lang="ts">
  // タイムラインの 1 トラック分の見出し: 名前・ミュート / ソロ・音量・音源と、アーム・オートメーション・インスペクター
  import Icon from "./Icon.svelte";
  import TimelineWidthGrip from "./TimelineWidthGrip.svelte";
  import { tr } from "./i18n.svelte";
  import { deviceIcon, deviceName } from "./instruments";
  import { instrumentPickerStore, midiArmStore, soundDesignStore } from "./selection.svelte";
  import { resetLayout, startLayoutDrag } from "./timelineLayoutDrag.svelte";
  import { focusSelect } from "./timelineOps";
  import { KIND_ICON, kindLabel, renameTrack, sendersOf, setTrackVolume } from "./trackActions";
  import type { Project, Track } from "./types";

  let {
    project,
    track,
    selected,
    lifted,
    lanesOpen,
    clapNames,
    renaming = $bindable(false),
    onSelect,
    onMenu,
    onGrip,
    onToggleFlag,
    onToggleLanes,
  }: {
    project: Project;
    track: Track;
    /// まとめて操作するために選んでいるか
    selected: boolean;
    /// 並べ替えでつかんでいる最中か
    lifted: boolean;
    lanesOpen: boolean;
    /// CLAP プラグインの ID → 名前
    clapNames: Map<string, string>;
    renaming?: boolean;
    onSelect: (e: MouseEvent) => void;
    /// トラックのメニューを開く(画面の座標)
    onMenu: (x: number, y: number) => void;
    onGrip: (e: PointerEvent) => void;
    onToggleFlag: (flag: "mute" | "solo") => void;
    onToggleLanes: () => void;
  } = $props();

  /** 見出しの音量(dB は title で。幅を取らないよう数字だけ) */
  const volumeText = $derived(`${track.volume_db > 0 ? "+" : ""}${track.volume_db.toFixed(1)}`);
  const hasVolumeLane = $derived(track.automation.some((l) => l.target === "track/volume_db" && l.points.length > 0));

  function commitRename(value: string) {
    // Enter・Escape の後、入力欄が消えるときの blur でもう一度呼ばれるので、確定は 1 回だけ(取り消した後は確定しない)
    if (!renaming) return;
    renaming = false;
    renameTrack(track, value);
  }

  function openMenu(e: MouseEvent) {
    e.preventDefault();
    onMenu(e.clientX, e.clientY);
  }

  /// 見出しの ⋯ からトラックのメニューを開く(右クリックと同じもの)
  function openMenuAt(e: MouseEvent) {
    e.stopPropagation();
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    onMenu(r.left, r.bottom + 4);
  }

  /// 音源ピッカーを開く(見出しの音源名から。インスペクターの「変更」と同じもの)
  function openPicker(e: MouseEvent) {
    e.stopPropagation();
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    instrumentPickerStore.open = { trackId: track.id, x: r.left, y: r.bottom + 4 };
  }
</script>

<!-- 見出し: 1 段目 = つかむ所・種類・名前・⋯ / 2 段目 = M・S・音量 / 3 段目 = 音源と固定の 3 つ
     (アーム・オートメーション・インスペクター。無いものは空けて、どのトラックでも同じ位置に) -->
<!-- svelte-ignore a11y_no_static_element_interactions, a11y_click_events_have_key_events -->
<div
  class="track-head"
  class:t-sel={selected}
  class:lifted
  style={track.color ? `--tc:${track.color}` : ""}
  oncontextmenu={(e) => openMenu(e)}
  onclick={(e) => onSelect(e)}
>
  <TimelineWidthGrip />
  <!-- svelte-ignore a11y_no_static_element_interactions --><span class="h-grip" onpointerdown={(e) => startLayoutDrag(e, "h", track.id)} ondblclick={() => resetLayout("h", track.id)} title={tr("ドラッグでこのトラックの高さを変える(ダブルクリックで既定の高さに戻す)", "Drag to change this track's height (double-click to reset)")}></span>
  <div class="head-row">
    <span class="grip" role="button" tabindex="-1" aria-label={tr("並べ替え", "Reorder")} title={tr("つかんで上下にドラッグで並べ替え", "Grab and drag up/down to reorder")} onpointerdown={(e) => onGrip(e)}
      ><Icon name="grip-vertical" size={14} /></span
    >
    <span class="kind-ic" title={kindLabel(track.kind)}><Icon name={KIND_ICON[track.kind]} size={14} /></span>
    {#if renaming}
      <input
        class="track-name-input"
        value={track.name}
        use:focusSelect
        onkeydown={(e) => {
          if (e.isComposing) return;
          if (e.key === "Enter") commitRename(e.currentTarget.value);
          else if (e.key === "Escape") renaming = false;
        }}
        onblur={(e) => commitRename(e.currentTarget.value)}
      />
    {:else}
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div class="track-name" title={tr(`${track.name}(ダブルクリックで名前を変更)`, `${track.name} (double-click to rename)`)} ondblclick={() => (renaming = true)}>
        {track.name}
      </div>
    {/if}
    <button
      class="btn sm icon ghost"
      onclick={(e) => openMenuAt(e)}
      title={tr("トラックのメニュー(名前・色・並べ替え・複製・音声にする・削除)", "Track menu (name, color, reorder, duplicate, render to audio, delete)")}
      aria-label={tr("トラックのメニュー", "Track menu")}><Icon name="ellipsis" /></button
    >
  </div>
  <div class="head-row">
    <button class="btn letter" class:m-on={track.mute} onclick={() => onToggleFlag("mute")} title={tr("ミュート", "Mute")} aria-pressed={track.mute}
      >M</button
    >
    {#if track.reference}
      <!-- 参考曲は曲の音に入らないのでソロは無い(聴き分けは上の帯の「参考曲」) -->
      <span class="letter-slot"></span>
    {:else}
      <button class="btn letter" class:s-on={track.solo} onclick={() => onToggleFlag("solo")} title={tr("ソロ", "Solo")} aria-pressed={track.solo}
        >S</button
      >
    {/if}
    <input
      class="vol"
      type="range"
      min="-40"
      max="6"
      step="0.5"
      value={track.volume_db}
      disabled={hasVolumeLane}
      title={hasVolumeLane
        ? tr("音量オートメーション使用中(フェーダーより優先されます)", "Volume automation in use (overrides the fader)")
        : tr("音量", "Volume")}
      aria-label={tr("音量", "Volume")}
      onchange={(e) => setTrackVolume(track, Number(e.currentTarget.value))}
    />
    <span class="db" title={tr("音量(dB)", "Volume (dB)")}>{volumeText}</span>
  </div>
  <div class="head-row">
    {#if track.kind === "bus"}
      <span class="dev plain" title={tr("インスペクターの「送り」で、各トラックからこのバスへ送る量を決めます", "Set how much each track sends to this bus with Sends in the Inspector")}
        >{tr("受けている:", "Receiving:")} {sendersOf(project, track)}{tr(" 本", "")}</span
      >
    {:else if track.reference}
      <span
        class="dev plain ref-badge"
        title={tr(
          "参考曲: 曲の音・書き出しには混ぜず、上の帯の「参考曲」「重ねる」で聴きます(音量は自動でそろえます)",
          "Reference: not mixed into the song or exports. Listen with “Reference” or “Overlay” on the top bar (loudness is matched automatically)",
        )}><Icon name="disc-3" size={12} /><span>{tr("参考曲", "Reference")}</span></span
      >
    {:else if track.kind === "audio"}
      <span class="dev plain">{tr("音声", "Audio")}</span>
    {:else}
      <button
        class="dev"
        onclick={(e) => openPicker(e)}
        title={track.device
          ? tr("クリックで音源を変える", "Click to change the instrument")
          : tr("音源未設定(既定の subtractive で発音)。クリックで選ぶ", "No instrument set (plays with the default subtractive). Click to choose")}
      >
        <Icon name={deviceIcon(track.device)} size={12} /><span>{deviceName(track.device, clapNames)}</span><Icon
          name="chevron-down"
          size={12}
        />
      </button>
    {/if}
    {#if track.kind === "midi"}
      <button
        class="btn sm icon"
        class:on={midiArmStore.trackId === track.id}
        class:arm={midiArmStore.trackId === track.id}
        onclick={() => (midiArmStore.trackId = midiArmStore.trackId === track.id ? null : track.id)}
        title={tr("MIDI キーボードでこのトラックを弾く(ON の間は録音が MIDI 録音になります)", "Play this track from a MIDI keyboard (while on, recording becomes MIDI recording)")}
        aria-label={tr("MIDI キーボードで弾く", "Play from MIDI keyboard")}
        aria-pressed={midiArmStore.trackId === track.id}><Icon name="keyboard-music" /></button
      >
    {:else}
      <span class="slot"></span>
    {/if}
    <button
      class="btn sm icon"
      class:on={lanesOpen}
      onclick={onToggleLanes}
      title={tr("オートメーション(音量・パン・つまみを時間で動かす)", "Automation (move volume, pan and knobs over time)")}
      aria-label={tr("オートメーション", "Automation")}
      aria-pressed={lanesOpen}><Icon name="spline" /></button
    >
    <button
      class="btn sm icon"
      class:on={soundDesignStore.focus?.trackId === track.id}
      onclick={() =>
        (soundDesignStore.focus =
          soundDesignStore.focus?.trackId === track.id ? null : { trackId: track.id, trackName: track.name })}
      title={tr("インスペクター(音源・エフェクト・送り)", "Inspector (instrument, effects, sends)")}
      aria-label={tr("インスペクター", "Inspector")}
      aria-pressed={soundDesignStore.focus?.trackId === track.id}><Icon name="sliders-horizontal" /></button
    >
  </div>
</div>

<style>
  .track-head {
    width: var(--head-w, 200px);
    flex-shrink: 0;
    padding: 5px 6px 5px 10px;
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
    justify-content: space-between;
    border-bottom: 1px solid var(--border);
  }

  /* 選んだトラック(まとめて削除・ミュート・ソロの対象) */
  .track-head.t-sel {
    background: color-mix(in srgb, var(--accent) 16%, var(--bg-panel));
    box-shadow: inset 3px 0 0 var(--accent);
  }

  /* 並べ替えでつかんでいる間 */
  .track-head.lifted {
    background: var(--bg-raised);
  }

  /* トラックの色は左端の帯で(名前の文字色にはしない) */
  .track-head::before {
    content: "";
    position: absolute;
    left: 0;
    top: 0;
    bottom: 0;
    width: 4px;
    background: var(--tc, transparent);
  }

  .head-row {
    display: flex;
    align-items: center;
    gap: 4px;
    height: 20px;
  }

  .track-name-input {
    flex: 1;
    min-width: 0;
    font: inherit;
    font-weight: 600;
    padding: 0 4px;
    background: var(--bg);
    color: var(--text);
    border: 1px solid var(--accent-dim);
    border-radius: 3px;
  }

  .grip {
    display: inline-flex;
    margin-left: -4px;
    color: var(--text-faint);
    cursor: grab;
    touch-action: none;
  }

  .grip:hover {
    color: var(--text);
  }

  .kind-ic {
    display: inline-flex;
    color: var(--text-dim);
  }

  .letter {
    width: 20px;
    height: 18px;
    padding: 0;
    font-size: 10px;
    font-weight: 700;
    border-radius: var(--r-sm);
  }

  .letter.m-on {
    background: var(--mute);
    border-color: var(--mute);
    color: var(--text-on-color);
  }

  .letter.s-on {
    background: var(--solo);
    border-color: var(--solo);
    color: var(--text-on-color);
  }

  .btn.arm.on {
    background: color-mix(in srgb, var(--arm) 22%, var(--bg-panel));
    border-color: var(--arm);
    color: var(--danger-text);
  }

  .slot {
    width: 22px;
    flex-shrink: 0;
  }

  .vol {
    flex: 1;
    min-width: 0;
    accent-color: var(--accent);
    height: 14px;
  }

  .db {
    font-size: 10px;
    font-family: var(--mono);
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
    width: 30px;
    text-align: right;
    flex-shrink: 0;
    white-space: nowrap;
  }

  /* 見出しの下の端(高さ)のつかむ所。乗せると色が付く */
  .h-grip {
    position: absolute;
    z-index: 3;
    left: 0;
    right: 6px;
    bottom: -1px;
    height: 6px;
    cursor: row-resize;
  }

  .h-grip:hover {
    background: color-mix(in srgb, var(--accent) 45%, transparent);
  }

  .track-name {
    flex: 1;
    min-width: 0;
    font-weight: 600;
    font-size: 13px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  /* 音源の名前(押すと音源ピッカー) */
  .dev {
    flex: 1;
    min-width: 0;
    height: 20px;
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 0 5px;
    border-radius: var(--r-sm);
    background: var(--bg-raised);
    border: 1px solid var(--border);
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
    overflow: hidden;
  }

  .dev span {
    overflow: hidden;
    text-overflow: ellipsis;
    flex: 1;
    min-width: 0;
    text-align: left;
  }

  .dev:hover:not(.plain) {
    color: var(--text);
  }

  .dev.plain {
    background: none;
    border-color: transparent;
    padding: 0 2px;
  }

  /* 参考曲のトラック: 見出しの印と、レーンの縁(曲の音に入らないことが見て分かるように) */
  .dev.ref-badge {
    color: var(--reference);
  }

  .letter-slot {
    display: inline-block;
    width: 20px;
    flex: none;
  }
</style>
