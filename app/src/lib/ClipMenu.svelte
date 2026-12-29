<script lang="ts">
  // クリップの右クリックメニュー: ループ・音声の音量・逆再生・フェードの曲線・波形の編集・スペクトル編集・ワープ・音程・テンポ追従・パートの分離・似た音・分割・複製・コピー・削除
  import { onDestroy } from "svelte";
  import Icon from "./Icon.svelte";
  import TimelineMenu from "./TimelineMenu.svelte";
  import { PITCH_LIMIT, bpmAt, followBpm, semitoneText, type ClipMenuAction } from "./timelineOps";
  import { FADE_CURVES, fadeGain, type Clip, type FadeCurve, type Project } from "./types";
  import type { AudioClipEdit } from "./api";
  import type { BarRange } from "./selection.svelte";
  import { tr } from "./i18n.svelte";

  let {
    project,
    x,
    y,
    clip,
    atLabel,
    selectedCount,
    detectingTempo,
    separating,
    matching,
    editing,
    range,
    canBake,
    onAction,
    onEdit,
    onFadeCurve,
    onPitch,
    onClose,
  }: {
    project: Project;
    x: number;
    y: number;
    /// 右クリックしたクリップ
    clip: Clip;
    /// 「ここで分割」の位置の表示(◯ 小節 ◯ 拍)
    atLabel: string;
    selectedCount: number;
    /// 時間のかかる処理の最中か(その項目を押せなくする)
    detectingTempo: boolean;
    separating: boolean;
    matching: boolean;
    editing: boolean;
    /// 選んでいる小節の範囲(区間の無音・音量の対象)
    range: BarRange | null;
    /// トラックに効いているエフェクトがあるか(焼き込めるか)
    canBake: boolean;
    onAction: (action: ClipMenuAction) => void;
    /// 波形の編集
    onEdit: (edit: AudioClipEdit) => void;
    /// フェードの曲線を選んだ
    onFadeCurve: (which: "in" | "out", curve: FadeCurve) => void;
    /// 音程(半音)を決めた
    onPitch: (clipId: string, semitones: number) => void;
    onClose: () => void;
  } = $props();

  // ---- 音程: 続けて押せるように表示はすぐ変え、手が止まったら 1 回の編集にする(閉じる・ほかの項目を押す前にも) ----

  // 閉じるときには props が読めなくなっていることがあるので、開いたときのものを控えておく
  // svelte-ignore state_referenced_locally
  const target = clip;
  // svelte-ignore state_referenced_locally
  const commitPitch = onPitch;
  const original = target.kind === "audio" ? (target.pitch_semitones ?? 0) : 0;
  let pitch = $state(original);
  // 確定に使う値は $state にしない(破棄の最中に読む $state は、書き換える前の値を返すことがある)
  let wanted = original;
  let sent = original;
  let timer: ReturnType<typeof setTimeout> | undefined;

  function setPitch(v: number) {
    wanted = Math.min(PITCH_LIMIT, Math.max(-PITCH_LIMIT, v));
    pitch = wanted;
    clearTimeout(timer);
    timer = setTimeout(flushPitch, 400);
  }

  function flushPitch() {
    clearTimeout(timer);
    if (wanted === sent) return;
    sent = wanted;
    commitPitch(target.id, wanted);
  }
  onDestroy(flushPitch);

  function act(action: ClipMenuAction) {
    flushPitch();
    onAction(action);
  }

  // ---- 波形の編集 ----

  function edit(e: AudioClipEdit) {
    flushPitch();
    onEdit(e);
  }

  /// 区間の編集の対象。範囲を選んでいなければクリップ全体、選んだ範囲がクリップに掛かっていなければ null
  const span = $derived.by((): { startTick?: number; endTick?: number } | null => {
    if (!range) return {};
    if (range.endTick <= clip.start || range.startTick >= clip.start + clip.length) return null;
    return { startTick: range.startTick, endTick: range.endTick };
  });
  const spanText = $derived(
    !range
      ? tr("クリップ全体が対象(ルーラーをドラッグして範囲を選ぶと、その小節だけ)", "Applies to the whole clip (drag on the ruler to limit it to those bars)")
      : span
        ? tr(`選択範囲(${range.startBar + 1}〜${range.endBar + 1} 小節)が対象`, `Applies to the selection (bars ${range.startBar + 1}–${range.endBar + 1})`)
        : tr("選択範囲がこのクリップに掛かっていません", "The selection does not overlap this clip"),
  );
  const GAINS = [-12, -6, -3, 3, 6];
  const signed = (d: number) => (d > 0 ? `+${d}` : `−${-d}`);

  const curveName = (c: FadeCurve) =>
    ({
      linear: tr("直線", "Linear"),
      equal_power: tr("等パワー(つなぎ目で音量が凹まない)", "Equal power (no dip at crossfades)"),
      exponential: tr("指数(無音の近くでゆっくり)", "Exponential (slow near silence)"),
      s_curve: tr("S 字(始まりと終わりがなめらか)", "S-curve (smooth at both ends)"),
    })[c];

  /// 曲線の小さな絵(16×12)。イン = 左下から右上、アウト = 左上から右下
  function curveIcon(curve: FadeCurve, which: "in" | "out"): string {
    return Array.from({ length: 13 }, (_, i) => {
      const t = i / 12;
      const x = which === "in" ? t : 1 - t;
      return `${(1 + x * 14).toFixed(1)},${(11 - fadeGain(curve, t) * 10).toFixed(1)}`;
    }).join(" ");
  }
</script>

{#snippet curves(which: "in" | "out", now: FadeCurve | undefined, ms: number | undefined)}
  {@const name = which === "in" ? tr("フェードインの曲線", "Fade-in curve") : tr("フェードアウトの曲線", "Fade-out curve")}
  <div class="pitch-row" role="group" aria-label={name}>
    <Icon name="spline" size={15} />
    <span class="pitch-label"
      >{name}{#if !ms}<small>{tr("(フェードはまだ無し)", " (no fade yet)")}</small>{/if}</span
    >
    {#each FADE_CURVES as c (c)}
      {@const label = `${name}: ${curveName(c)}`}
      <button class="step" class:on={(now ?? "linear") === c} aria-pressed={(now ?? "linear") === c} title={label} aria-label={label} onclick={() => onFadeCurve(which, c)}
        ><svg width="16" height="12" viewBox="0 0 16 12" aria-hidden="true"><polyline points={curveIcon(c, which)} /></svg></button
      >
    {/each}
  </div>
{/snippet}

{#snippet step(d: number)}
  <button
    class="step"
    disabled={d < 0 ? pitch <= -PITCH_LIMIT : pitch >= PITCH_LIMIT}
    onclick={() => setPitch(wanted + d)}
    title={tr(`音程を ${semitoneText(d)} 半音(長さは変わらない)`, `Pitch ${semitoneText(d)} semitones (length stays the same)`)}
    aria-label={tr(`音程を ${semitoneText(d)} 半音`, `Pitch ${semitoneText(d)} semitones`)}>{semitoneText(d)}</button
  >
{/snippet}

<TimelineMenu {x} {y} extraClass="clip-menu" {onClose}>
  {#if selectedCount > 1}
    <div class="menu-note">{tr(`選択中のクリップ ${selectedCount} 個が対象`, `Applies to ${selectedCount} selected clips`)}</div>
  {/if}
  {#if clip.kind === "midi"}
    {#if clip.loop && clip.loop_len}
      <button onclick={() => act("loop-off")}><Icon name="infinity" />{tr("ループを解除", "Turn off loop")}</button>
      <button onclick={() => act("expand")} title={tr(
          "繰り返しをノートに書き出して、1 回ずつ個別に編集できるようにする",
          "Write the repeats out as notes so each pass can be edited separately",
        )}
        ><Icon name="infinity" />{tr("繰り返しをノートに展開", "Expand loop to notes")}</button
      >
    {:else}
      <button onclick={() => act("loop-on")} title={tr(
          "今の長さを繰り返す。右端を伸ばすと、その分だけ繰り返し鳴る",
          "Repeat the current length. Drag the right edge to extend the repeats",
        )}
        ><Icon name="infinity" />{tr("ループにする", "Loop")}</button
      >
    {/if}
    <div class="menu-sep"></div>
  {:else}
    <button onclick={() => act("normalize")} title={tr(
        "鳴っている範囲のいちばん大きい所が −1 dB になるように、クリップの音量を決める",
        "Set the clip gain so the loudest point of the playing range peaks at −1 dB",
      )}
      ><Icon name="audio-lines" />{tr("音量を揃える(ノーマライズ −1 dB)", "Normalize (−1 dB)")}</button
    >
    <button onclick={() => act("reverse")} aria-pressed={!!clip.reverse} title={tr(
        "クリップの音を終わりから頭へ鳴らす。もう一度押すと元に戻る",
        "Play the clip from end to start. Press again to restore",
      )}
      ><Icon name="rewind" />{tr("逆再生(リバース)", "Reverse")}{#if clip.reverse}<span class="key"><Icon name="check" size={13} /></span>{/if}</button
    >
    {@render curves("in", clip.fade_in_curve, clip.fade_in_ms)}
    {@render curves("out", clip.fade_out_curve, clip.fade_out_ms)}
    <div class="menu-sep"></div>
    <button class="rich" disabled={editing} onclick={() => edit({ action: "trim_silence", keepTiming: false })}
      ><Icon name="scissors" /><span
        >{tr("頭の無音を切る", "Trim leading silence")}<small>{tr("音の頭をクリップの頭に揃える", "Moves the first sound to the clip start")}</small></span
      ></button
    >
    <button class="rich" disabled={editing} onclick={() => edit({ action: "trim_silence", keepTiming: true })}
      ><Icon name="scissors" /><span
        >{tr("頭の無音を切る(鳴る位置はそのまま)", "Trim leading silence (keep timing)")}<small
          >{tr("クリップの頭だけを詰める", "Only shortens the clip start")}</small
        ></span
      ></button
    >
    <button disabled={editing || !span} title={spanText} onclick={() => span && edit({ action: "silence_range", ...span })}
      ><Icon name="volume-x" />{range ? tr("選択範囲を無音にする", "Silence the selection") : tr("クリップ全体を無音にする", "Silence the whole clip")}</button
    >
    <div class="pitch-row" role="group" aria-label={tr("区間の音量を変更(dB)", "Change the level of the range (dB)")}>
      <Icon name="audio-lines" size={15} />
      <span class="pitch-label">{range ? tr("選択範囲の音量を変更(dB)", "Change selection level (dB)") : tr("クリップ全体の音量を変更(dB)", "Change clip level (dB)")}</span>
      {#each GAINS as d (d)}
        {@const label = range ? tr(`選択範囲の音量を ${signed(d)} dB`, `Selection level ${signed(d)} dB`) : tr(`クリップ全体の音量を ${signed(d)} dB`, `Clip level ${signed(d)} dB`)}
        <button class="step" disabled={editing || !span} title={label} aria-label={label} onclick={() => span && edit({ action: "gain_range", ...span, gainDb: d })}>{signed(d)}</button>
      {/each}
    </div>
    <div class="menu-note">{spanText}</div>
    <button class="rich" disabled={editing} onclick={() => act("spectral")}
      ><Icon name="audio-waveform" /><span
        >{tr("スペクトル編集…", "Spectral edit…")}<small
          >{tr("時間と高さで囲んだ音だけを消す・下げる・残す", "Remove, lower or keep only the sound in a time × pitch box")}</small
        ></span
      ></button
    >
    <button
      class="rich"
      disabled={editing || !canBake}
      title={canBake
        ? tr(
            "二重に掛からないよう、トラックの全部のクリップを焼き込んだらエフェクトを切り、ほかのクリップが残るならエフェクト無しの新しいトラックへ移す",
            "To avoid applying effects twice, they are bypassed when every clip on the track is baked; otherwise the clip moves to a new track without effects",
          )
        : tr("このトラックには、効いているエフェクトがありません", "This track has no active effects")}
      onclick={() => edit({ action: "bake_effects" })}
      ><Icon name="layers" /><span
        >{tr("エフェクトをクリップに焼き込む", "Bake effects into the clip")}<small
          >{canBake ? tr("今のエフェクトの音を波形にする", "Renders the current effects into the waveform") : tr("効いているエフェクトがありません", "No active effects")}</small
        ></span
      ></button
    >
    <div class="menu-sep"></div>
    <div class="pitch-row" role="group" aria-label={tr("ピッチシフト(半音)", "Pitch shift (semitones)")}>
      <Icon name="music" size={15} />
      <span class="pitch-label">{tr("ピッチシフト(±24 半音)", "Pitch shift (±24 st)")}</span>
      {#each [-12, -1] as d (d)}{@render step(d)}{/each}
      <output class="pitch-now" class:on={pitch !== 0}>{semitoneText(pitch)}</output>
      {#each [1, 12] as d (d)}{@render step(d)}{/each}
      <button
        class="step"
        disabled={pitch === 0}
        onclick={() => setPitch(0)}
        title={tr("音程を元に戻す(0)", "Reset the pitch (0)")}
        aria-label={tr("音程を元に戻す", "Reset the pitch")}>0</button
      >
    </div>
    <button class="rich" onclick={() => act("warp")}
      ><Icon name="move-horizontal" /><span
        >{tr("ワープ編集(タイミング補正)", "Warp (fix timing)")}<small
          >{tr("音にマーカーを置いて、拍に合う位置へ動かす", "Pin sounds with markers and drag them onto the beat")}</small
        ></span
      ></button
    >
    {#if clip.warp_markers?.length}
      <button disabled={editing} onclick={() => act("warp-clear")}><Icon name="rotate-ccw" />{tr("ワープをすべて解除", "Clear all warp markers")}</button>
    {/if}
    <button
      class="rich"
      onclick={() => act("quality")}
      aria-pressed={clip.stretch_quality === "hq"}
      title={tr(
        "テンポ追従・ワープ・ピッチシフトの処理を切り替える。高品質は、打楽器の立ち上がりを鈍らせず、伸ばした音も揺れにくい",
        "Switches the tempo-follow / warp / pitch-shift algorithm. High quality keeps drum attacks sharp and sustained notes steady",
      )}
      ><Icon name="sparkles" /><span
        >{tr("高品質な伸縮・ピッチシフト", "High-quality stretch / pitch")}<small
          >{tr("テンポ追従・ワープ・ピッチシフトをしたときの音質", "Sound quality used for tempo follow, warp and pitch shift")}</small
        ></span
      >{#if clip.stretch_quality === "hq"}<span class="key"><Icon name="check" size={13} /></span>{/if}</button
    >
    <div class="menu-sep"></div>
    {#if followBpm(clip) !== null}
      <button onclick={() => act("follow-off")} title={tr(`今は ${followBpm(clip)} BPM の素材として伸縮中`, `Currently stretched as ${followBpm(clip)} BPM material`)}
        ><Icon name="move-horizontal" />{tr("テンポ追従を解除", "Turn off tempo follow")}</button
      >
    {:else}
      <button
        class="rich"
        onclick={() => act("follow-on")}
        title={tr(
          "テンポを変えても拍がずれないよう、音程を保ったまま伸縮する",
          "Time-stretch without changing pitch so beats stay aligned when the tempo changes",
        )}
        ><Icon name="move-horizontal" /><span
          >{tr("テンポに追従させる", "Follow tempo")}<small
            >{tr(`${bpmAt(project, clip.start)} BPM で録った素材として`, `As material recorded at ${bpmAt(project, clip.start)} BPM`)}</small
          ></span
        ></button
      >
      <button class="rich" onclick={() => act("follow-detect")} disabled={detectingTempo}
        ><Icon name="move-horizontal" /><span
          >{tr("テンポに追従させる", "Follow tempo")}<small
            >{tr(
              "素材の元のテンポを自動で検出(取り込んだ曲・ループ素材)",
              "Detect the original tempo automatically (imported songs, loops)",
            )}</small
          ></span
        ></button
      >
    {/if}
    <button class="rich" onclick={() => act("sep-builtin")} disabled={separating}
      ><Icon name="layers" /><span
        >{tr("パートに分ける: 打楽器 / 音程楽器", "Separate: drums / pitched")}<small>{tr("内蔵。すぐ終わる", "Built-in. Quick")}</small></span
      ></button
    >
    <button class="rich" onclick={() => act("sep-demucs")} disabled={separating}
      ><Icon name="layers" /><span
        >{tr("パートに分ける: ボーカル / ドラム / ベース / その他", "Separate: vocals / drums / bass / other")}<small
          >{tr("Demucs(要インストール)。数分かかる", "Demucs (install required). Takes a few minutes")}</small
        ></span
      ></button
    >
    <button class="rich" onclick={() => act("match")} disabled={matching}
      ><Icon name="wand-sparkles" /><span
        >{tr("この音に似せたシンセのトラックを作る", "Create a synth track matching this sound")}<small
          >{tr(
            "subtractive / fm / wavetable とリバーブを自動で探す。約 30 秒。単音のサンプル向け",
            "Searches subtractive / fm / wavetable and reverb automatically. About 30 s. For single-note samples",
          )}</small
        ></span
      ></button
    >
    <button class="rich" onclick={() => act("similar")}
      ><Icon name="search" /><span
        >{tr("この音に近い CLAP のプリセットを探す…", "Find similar CLAP presets…")}<small
          >{tr("Surge XT など。読み込んでつまみも自動で詰められる", "Surge XT etc. Load one and fine-tune its knobs automatically")}</small
        ></span
      ></button
    >
    <div class="menu-sep"></div>
  {/if}
  <button onclick={() => act("split")}><Icon name="scissors" />{tr(`ここで分割(${atLabel})`, `Split here (${atLabel})`)}</button>
  <button onclick={() => act("split-head")}><Icon name="scissors" />{tr("再生ヘッドで分割", "Split at playhead")}<span class="key">S</span></button>
  <div class="menu-sep"></div>
  <button onclick={() => act("dup")}><Icon name="copy" />{tr("複製(直後に並べる)", "Duplicate (place after)")}<span class="key">Ctrl+D</span></button>
  <button onclick={() => act("copy")}><span class="ic-space"></span>{tr("コピー", "Copy")}<span class="key">Ctrl+C</span></button>
  <button onclick={() => act("cut")}><span class="ic-space"></span>{tr("切り取り", "Cut")}<span class="key">Ctrl+X</span></button>
  <div class="menu-sep"></div>
  <button class="danger" onclick={() => act("delete")}><Icon name="trash-2" />{tr("削除", "Delete")}<span class="key">Delete</span></button>
  <div class="menu-note">
    {tr(
      "貼り付け(Ctrl+V)は再生ヘッドの位置・元のトラックに置かれます",
      "Paste (Ctrl+V) places clips at the playhead on their original tracks",
    )}
  </div>
</TimelineMenu>

<style>
  /* 2 行の項目(見出し + 小さい説明)。アイコン(Icon の span)には掛けない */
  :global(.track-menu) button.rich span {
    display: flex;
    flex-direction: column;
  }

  /* 音程の行: 見出しと小さなボタン(メニューの項目の見た目を上書きする) */
  .pitch-row {
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 4px 10px;
  }

  .pitch-row > :global(.icon) {
    color: var(--text-dim);
  }

  .pitch-label {
    margin: 0 auto 0 6px;
    padding-right: 10px;
    white-space: nowrap;
  }

  :global(.track-menu) .pitch-row button.step {
    justify-content: center;
    min-width: 30px;
    padding: 2px 5px;
    border: 1px solid var(--border);
    background: var(--bg-raised);
    font-family: var(--mono);
    font-size: var(--fs-xs);
  }

  :global(.track-menu) .pitch-row button.step:hover:not(:disabled) {
    border-color: var(--accent-dim);
    background: color-mix(in srgb, var(--accent) 15%, var(--bg-raised));
  }

  /* 選んでいるフェードの曲線 */
  :global(.track-menu) .pitch-row button.step.on {
    border-color: var(--accent);
    color: var(--accent);
  }

  .pitch-label small {
    font-size: var(--fs-xs);
    color: var(--text-faint);
  }

  .pitch-row svg polyline {
    fill: none;
    stroke: currentColor;
    stroke-width: 1.5;
  }

  .pitch-now {
    min-width: 34px;
    text-align: center;
    font-family: var(--mono);
    color: var(--text-dim);
  }

  .pitch-now.on {
    color: var(--accent);
  }

  /* このメニューの削除は警告の色(トラックのメニューの削除より控えめ)。箱(.clip-menu)は TimelineMenu のもの */
  :global(.clip-menu) .danger {
    color: var(--warn);
  }
</style>
