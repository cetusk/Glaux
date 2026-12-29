<script lang="ts">
  // 上の帯: 左 = 曲・画面の切り替え / 再生と表示窓、右 = 取り消し・書き出し・設定 / 聴く音量・言語
  import * as api from "./api";
  import Icon from "./Icon.svelte";
  import ProjectMenu from "./ProjectMenu.svelte";
  import ReferenceSwitch from "./ReferenceSwitch.svelte";
  import TransportLcd from "./TransportLcd.svelte";
  import { tr } from "./i18n.svelte";
  import { referenceStore, setSpeed, SPEEDS } from "./reference.svelte";
  import { selectionStore, viewStore } from "./selection.svelte";
  import { openSettings, saveSettings, settings } from "./settings.svelte";
  import { toolDoing } from "./toolLabels";
  import { pollTransport } from "./transport.svelte";
  import type { TransportControl } from "./transportControl.svelte";
  import type { EntrySummary, Project } from "./types";

  let {
    project,
    projectVersion,
    entries,
    redoable,
    control,
    hasReference,
    indicator,
    aiTool,
    onUndo,
    onRedo,
    onExport,
    onError,
  }: {
    project: Project | null;
    projectVersion: number;
    entries: EntrySummary[];
    redoable: EntrySummary[];
    control: TransportControl;
    /// 参考曲のトラックがあるか(切り替えを出す)
    hasReference: boolean;
    /// AI の作業表示(calling = ツール実行中、session = 考え中・終わった直後)
    indicator: "idle" | "calling" | "session";
    aiTool: string;
    onUndo: () => void;
    onRedo: () => void;
    onExport: () => void;
    onError: (message: string) => void;
  } = $props();

  const transport = $derived(control.state);
  const midiArm = $derived(control.midiArm);

  /// ヘッダーの上の段に入りきらないとき、段階的にしまう(画面の幅ではなく、実際に入りきるかで決める)。
  /// 0 = 全部出す、1 = 書き出しの文字をしまう、2 = AI の作業表示の文字もしまう。
  /// AI の作業表示・曲名などが出たり消えたりしたときも測り直す(段の数・高さは変わらない)
  function fitHeader(el: HTMLElement) {
    // 欄の中身(見えているもの)の幅と間の合計が、欄の幅を超えるか。右の欄は右寄せで、はみ出しが左(中央の欄の下)へ
    // 出るため scrollWidth では分からない
    const over = (sel: string) => {
      const e = el.querySelector<HTMLElement>(sel);
      if (!e) return false;
      const kids = [...e.children].filter((k) => (k as HTMLElement).offsetWidth > 0) as HTMLElement[];
      const gap = parseFloat(getComputedStyle(e).columnGap) || 0;
      const need = kids.reduce((w, k) => w + k.getBoundingClientRect().width, 0) + gap * Math.max(0, kids.length - 1);
      return need > e.clientWidth + 1;
    };
    const fit = () => {
      for (let lv = 0; lv <= 2; lv++) {
        el.dataset.fit = String(lv);
        if (lv === 2 || !(over(".h-left") || over(".h-right"))) break;
      }
    };
    let raf = 0;
    const schedule = () => {
      if (!raf) raf = requestAnimationFrame(() => ((raf = 0), fit()));
    };
    fit();
    // 窓の幅の変化
    const ro = new ResizeObserver(schedule);
    ro.observe(el);
    // 左右の欄の中身の出し入れ(AI の作業表示・曲名など)。再生中に毎回変わる位置・時間の表示(中央)は見ない
    const mo = new MutationObserver(schedule);
    for (const side of el.querySelectorAll(".h-left, .h-right")) {
      mo.observe(side, { childList: true, subtree: true, characterData: true });
    }
    return {
      destroy() {
        ro.disconnect();
        mo.disconnect();
        if (raf) cancelAnimationFrame(raf);
      },
    };
  }

  /** 聴き方を切り替えている(モノ・サイド・入替・クロスフィード)。忘れないよう再生ボタンの横に出す */
  const monitorLabel = $derived.by(() => {
    const m = transport.monitor;
    if (!m) return null;
    const mode =
      { stereo: "", mono: tr("モノ", "Mono"), side: tr("サイド", "Side"), swap: tr("左右入替", "L/R swap") }[m.mode] ?? "";
    const spk =
      {
        off: "",
        phone: tr("スマホ", "Phone"),
        laptop: tr("ノート PC", "Laptop"),
        front: tr("仮想スピーカー", "Virtual speakers"),
      }[m.speaker ?? "off"] ?? "";
    const parts = [mode, m.crossfeed ? tr("クロスフィード", "Crossfeed") : "", spk].filter(Boolean);
    return parts.length ? parts.join("+") : null;
  });
  async function resetMonitor() {
    try {
      await api.transportSetMonitor("stereo", false);
      await api.transportSetSpeaker("off");
      await pollTransport();
    } catch (e) {
      onError(String(e));
    }
  }

  function cycleSpeed() {
    const i = SPEEDS.indexOf(referenceStore.speed);
    void setSpeed(SPEEDS[(i + 1) % SPEEDS.length]);
  }

  // ---- 聴く音量(アプリから鳴る音だけ。曲・書き出しには入らない) ----
  function fmtListen(db: number): string {
    return db <= -60 ? tr("無音", "Silent") : `${db > 0 ? "+" : ""}${db} dB`;
  }

  function setListenVolume(db: number, save: boolean) {
    settings.outputVolumeDb = db;
    api.setOutputVolume(db).catch(() => {});
    if (save) saveSettings();
  }
</script>

<header use:fitHeader class:has-ref={hasReference}>
  <!-- 2 段: 上 = 曲と画面の切り替え・AI の作業表示・取り消し・書き出し・設定 / 下 = 再生と位置の表示・聴く音量。
       AI の作業表示が出入りしても高さが変わらないように、最初から 2 段にしている。
       2 段とも同じ左右の 2 列にそろえる(下の段だけ真ん中に寄せると、部品がばらばらに見えた) -->
  <div class="h-row h-top">
    <div class="h-left">
      <img class="owl" src="/glaux-icon.png" alt="Glaux" width="28" height="28" />
      <ProjectMenu title={project?.meta.title ?? "…"} />
      <div class="view-switch" role="tablist" aria-label={tr("表示の切り替え", "Switch view")}>
        <button
          role="tab"
          aria-selected={viewStore.main === "timeline"}
          class:on={viewStore.main === "timeline"}
          onclick={() => (viewStore.main = "timeline")}
          aria-label={tr("タイムライン", "Timeline")}
          title={tr("タイムライン(曲の流れ・クリップ・ピアノロール)", "Timeline (song flow, clips, piano roll)")}><Icon name="rows-2" /><span class="lbl">{tr("タイムライン", "Timeline")}</span></button
        >
        <button
          role="tab"
          aria-selected={viewStore.main === "mixer"}
          class:on={viewStore.main === "mixer"}
          onclick={() => (viewStore.main = "mixer")}
          aria-label={tr("ミキサー", "Mixer")}
          title={tr("ミキサー(音量・パン・送り・エフェクトのつなぎ方)", "Mixer (volume, pan, sends, effect routing)")}><Icon name="sliders-horizontal" /><span class="lbl">{tr("ミキサー", "Mixer")}</span></button
        >
        <button
          role="tab"
          aria-selected={viewStore.main === "design"}
          class:on={viewStore.main === "design"}
          onclick={() => (viewStore.main = "design")}
          aria-label={tr("設計", "Design")}
          title={tr(
            "設計(曲の計画と実際: 盛り上がり・パートごとの音域・パートの役割)",
            "Design (song plan vs. actual: energy, range per part, part roles)",
          )}><Icon name="spline" /><span class="lbl">{tr("設計", "Design")}</span></button
        >
        <button
          role="tab"
          aria-selected={viewStore.main === "recon"}
          class:on={viewStore.main === "recon"}
          onclick={() => (viewStore.main = "recon")}
          aria-label={tr("起こす", "Transcribe")}
          title={tr(
            "曲から起こす(開発中の実験的な機能。参考曲のテンポ・小節・和音を読み取り、パートを音符に起こす)",
            "Transcribe a song (experimental, in development: read a reference's tempo, bars and chords, and transcribe its parts into notes)",
          )}><Icon name="audio-waveform" /><span class="lbl">{tr("起こす", "Transcribe")}</span></button
        >
      </div>
    </div>
    <div class="h-right">
      {#if indicator !== "idle"}
        {@const aiLabel = indicator === "calling" ? tr(`AI が${toolDoing(aiTool)}…`, `AI is ${toolDoing(aiTool)}…`) : tr("AI が作業中です…", "AI is working…")}
        <!-- 狭いときは文字をしまってアイコンだけ(吹き出しで中身が分かる) -->
        <div class="ai-indicator" class:thinking={indicator === "session"} title={aiLabel}>
          <Icon name="sparkles" size={14} />
          <span class="ai-text">{aiLabel}</span>
        </div>
      {/if}
      <button
        class="btn icon"
        onclick={onUndo}
        disabled={entries.length === 0}
        title={entries.length > 0
          ? tr(`取り消す: ${entries[entries.length - 1].label}(Ctrl+Z)`, `Undo: ${entries[entries.length - 1].label} (Ctrl+Z)`)
          : tr("取り消せる編集はありません", "Nothing to undo")}
        aria-label={tr("取り消し", "Undo")}><Icon name="undo-2" /></button
      >
      <button
        class="btn icon"
        onclick={onRedo}
        disabled={redoable.length === 0}
        title={redoable.length > 0
          ? tr(`やり直す: ${redoable[0].label}(Ctrl+Shift+Z / Ctrl+Y)`, `Redo: ${redoable[0].label} (Ctrl+Shift+Z / Ctrl+Y)`)
          : tr("やり直せる編集はありません", "Nothing to redo")}
        aria-label={tr("やり直し", "Redo")}><Icon name="redo-2" /></button
      >
      <span class="sep"></span>
      <button
        class="btn"
        onclick={onExport}
        title={tr("書き出し(WAV・トラックごと・MIDI。形式・範囲・音量を選べる)", "Export (WAV, per-track stems, MIDI; choose format, range and level)")}
        aria-label={tr("書き出し", "Export")}><Icon name="download" /><span class="export-label">{tr("書き出し", "Export")}</span></button
      >
      <button class="btn icon" onclick={() => openSettings()} title={tr("設定", "Settings")} aria-label={tr("設定", "Settings")}><Icon name="settings" /></button>
    </div>
  </div>
  <div class="h-row h-bottom">
    <div class="h-center">
      <div class="tp">
        <button class="btn icon" onclick={() => control.seekStart()} disabled={!transport.available} title={tr("先頭へ(Home)", "Go to start (Home)")} aria-label={tr("先頭へ", "Go to start")}
          ><Icon name="skip-back" /></button
        >
        <button class="btn icon bar-step" onclick={() => control.prevBar()} disabled={!transport.available} title={tr("前の小節へ(←)", "Previous bar (←)")} aria-label={tr("前の小節へ", "Previous bar")}
          ><Icon name="rewind" /></button
        >
        <button
          class="btn icon play"
          aria-label={transport.playing ? tr("一時停止", "Pause") : tr("再生", "Play")}
          onclick={() => control.togglePlay()}
          disabled={!transport.available}
          title={transport.available
            ? tr("再生 / 一時停止(Space)", "Play / Pause (Space)")
            : tr("オーディオデバイスが利用できません", "No audio device available")}
          ><Icon name={transport.playing ? "pause" : "play"} /></button
        >
        <button class="btn icon" onclick={() => control.stopPlayback()} disabled={!transport.available} title={tr("停止", "Stop")} aria-label={tr("停止", "Stop")}
          ><Icon name="square" /></button
        >
        <button class="btn icon bar-step" onclick={() => control.nextBar()} disabled={!transport.available} title={tr("次の小節へ(→)", "Next bar (→)")} aria-label={tr("次の小節へ", "Next bar")}
          ><Icon name="fast-forward" /></button
        >
        <button class="btn icon" onclick={() => control.seekEnd()} disabled={!transport.available} title={tr("終端へ(End)", "Go to end (End)")} aria-label={tr("終端へ", "Go to end")}
          ><Icon name="skip-forward" /></button
        >
      </div>
      <div class="tp">
        <button
          class="btn icon"
          class:on={control.loopOn}
          aria-label={tr("ループ再生", "Loop")}
          aria-pressed={control.loopOn}
          onclick={() => control.toggleLoop()}
          disabled={!transport.available}
          title={tr(
            "ループ再生(L)。ルーラーで範囲を選ぶとその区間、なければ曲全体",
            "Loop (L). Loops the range selected on the ruler, or the whole song",
          )}
          ><Icon name="repeat" /></button
        >
        <button
          class="btn speed"
          class:on={referenceStore.speed < 1}
          aria-label={tr("再生の速さ", "Playback speed")}
          onclick={cycleSpeed}
          disabled={!transport.available}
          title={tr(
            `再生の速さ ${Math.round(referenceStore.speed * 100)}%(押すたびに 100% → 75% → 50%)。音程は変わりません。聴き取り・練習用で、書き出しには影響しません`,
            `Playback speed ${Math.round(referenceStore.speed * 100)}% (click to cycle 100% → 75% → 50%). Pitch stays the same. For listening and practice; doesn't affect exports`,
          )}
          ><Icon name="gauge" /><span class="speed-txt" class:normal={referenceStore.speed >= 1}>{Math.round(referenceStore.speed * 100)}%</span></button
        >
        <button
          class="btn icon"
          class:on={transport.metronome}
          aria-label={tr("メトロノーム", "Metronome")}
          aria-pressed={!!transport.metronome}
          onclick={() => control.toggleMetronome()}
          disabled={!transport.available}
          title={tr("メトロノーム(拍ごとにクリック。小節頭は高い音)", "Metronome (click on each beat, higher pitch on the downbeat)")}
          ><Icon name="metronome" /></button
        >
        {#if monitorLabel}
          <button
            class="btn icon monitor-on"
            aria-label={tr(`聴き方: ${monitorLabel}(押すとステレオに戻す)`, `Monitoring: ${monitorLabel} (click to return to stereo)`)}
            onclick={resetMonitor}
            title={tr(
              `聴き方を「${monitorLabel}」に切り替えています(ミキサーのモニター列)。押すとふつうのステレオに戻します。書き出しには入りません`,
              `Monitoring is set to "${monitorLabel}" (Mixer monitor column). Click to return to normal stereo. Not included in exports`,
            )}
            ><Icon name="headphones" /></button
          >
        {/if}
        <button
          class="btn icon rec"
          aria-label={transport.recording ? tr("録音を止める", "Stop recording") : tr("録音", "Record")}
          class:rec-on={transport.recording}
          onclick={() => control.toggleRecord()}
          disabled={!transport.available}
          title={transport.midi_recording
            ? tr("MIDI 録音を止めてクリップとして配置", "Stop MIDI recording and place it as a clip")
            : transport.recording
              ? tr("録音を止めて音声トラックにクリップとして配置", "Stop recording and place it as a clip on an audio track")
              : midiArm
                ? tr(
                    `MIDI 録音(${midiArm.name})。再生ヘッドの位置から録り、止めるとそのトラックに置かれます`,
                    `MIDI record (${midiArm.name}). Records from the playhead; stopping places it on that track`,
                  )
                : tr(
                    "録音(既定の入力デバイス)。再生ヘッドの位置から録り、止めると音声トラックに置かれます",
                    "Record (default input device). Records from the playhead; stopping places it on an audio track",
                  )}
          ><Icon name="circle" fill /></button
        >
      </div>
      {#if hasReference}
        <ReferenceSwitch {project} {projectVersion} range={selectionStore.range ? [selectionStore.range.startTick, selectionStore.range.endTick] : null} />
      {/if}
      <TransportLcd {project} contentEndTick={control.contentEndTick} midiArmName={midiArm?.name ?? null} onError={onError} />
    </div>
    <div class="h-tail">
      <!-- 聴く音量: アプリから鳴る音だけ(曲のマスター音量・書き出しとは別) -->
      <div
        class="listen-vol"
        class:changed={settings.outputVolumeDb !== 0}
        title={tr(
          `聴く音量 ${fmtListen(settings.outputVolumeDb)}(このアプリから鳴る音だけ。曲のマスター音量・書き出しには影響しません。ダブルクリックで 0 dB)`,
          `Listening volume ${fmtListen(settings.outputVolumeDb)} (this app's output only; does not affect the song's master volume or exports. Double-click for 0 dB)`,
        )}
      >
        <Icon name="volume-2" size={15} />
        <input
          type="range"
          min="-60"
          max="6"
          step="1"
          value={settings.outputVolumeDb}
          disabled={!transport.available}
          oninput={(e) => setListenVolume(Number(e.currentTarget.value), false)}
          onchange={(e) => setListenVolume(Number(e.currentTarget.value), true)}
          ondblclick={() => setListenVolume(0, true)}
          aria-label={tr("聴く音量(曲には影響しない)", "Listening volume (does not affect the song)")}
        />
      </div>
      <!-- 言語: 日本語を読めない人も設定を辿らずに切り替えられるよう、上の帯に置く(名前はそれぞれの言語で書く) -->
      <div class="lang-switch" role="group" aria-label="Language / 言語" title="Language / 言語">
        <Icon name="languages" size={14} />
        {#each [{ v: "ja", l: "日本語", s: "JA" }, { v: "en", l: "English", s: "EN" }] as o (o.v)}
          <button
            class:on={settings.lang === o.v}
            aria-pressed={settings.lang === o.v}
            aria-label={o.l}
            title={o.l}
            lang={o.v}
            onclick={() => {
              settings.lang = o.v as "ja" | "en";
              saveSettings();
            }}><span class="full">{o.l}</span><span class="short">{o.s}</span></button
          >
        {/each}
      </div>
    </div>
  </div>
</header>

<style>
  /* ---- ヘッダー(2 段とも 左 / 右 の 2 列。下: 左に再生と表示窓・右端に聴く音量) ---- */
  header {
    flex-shrink: 0;
    display: flex;
    flex-direction: column;
    padding: 2px var(--sp-3) 4px;
    background: var(--bg-panel);
    border-bottom: 1px solid var(--border);
    white-space: nowrap;
  }

  .h-top {
    height: 36px;
    display: flex;
    align-items: center;
    gap: var(--sp-3);
  }
  .h-top .h-left {
    flex: 1 1 auto;
  }

  /* 再生の部品は左(上の段のロゴの左端にそろえる)、聴く音量は右端(設定の右端にそろえる)。重ならない */
  .h-bottom {
    height: 40px;
    display: flex;
    align-items: center;
    gap: var(--sp-3);
  }

  .h-tail {
    flex-shrink: 0;
    margin-left: auto;
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: var(--sp-2);
  }

  .h-left,
  .h-right {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    min-width: 0;
  }

  /* 左の欄が狭いときは、切り替えの名前を段階的にしまう(選んでいる画面は色で分かり、名前は説明の吹き出し)。
     切り替えは縮めず、足りなければ曲名を「…」で縮める */
  .h-left {
    container-type: inline-size;
  }
  /* 少し狭い: 選んでいる画面だけ名前を出す */
  @container (max-width: 470px) {
    .view-switch button:not(.on) .lbl {
      display: none;
    }
    .view-switch button:not(.on) {
      padding: 0 9px;
    }
  }
  /* かなり狭い: 3 つともアイコンだけ */
  @container (max-width: 290px) {
    .view-switch button .lbl {
      display: none;
    }
    .view-switch button {
      padding: 0 9px;
    }
  }
  /* さらに狭い: ロゴもしまう(切り替えと曲名のメニューを残す) */
  @container (max-width: 240px) {
    .h-left .owl {
      display: none;
    }
  }

  .h-right {
    justify-content: flex-end;
  }
  /* 右の欄は縮めない(入りきらなければ、文字をしまう・2 段にする: fitHeader) */
  .h-right > * {
    flex-shrink: 0;
  }

  .h-center {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    min-width: 0;
  }

  /* タイムライン / ミキサーの切り替え(2 つだけの切り替えなので、つながったボタン) */
  .view-switch {
    flex-shrink: 0;
    display: flex;
    margin-left: var(--sp-2);
    border: 1px solid var(--border);
    border-radius: var(--r-md);
    overflow: hidden;
  }

  .view-switch button {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    height: 26px;
    padding: 0 10px;
    border: 0;
    border-radius: 0;
    background: none;
    color: var(--text-dim);
    font-size: var(--fs-sm);
    --icon-size: 14px;
  }

  .view-switch button + button {
    border-left: 1px solid var(--border);
  }

  .view-switch button.on {
    background: color-mix(in srgb, var(--accent) 14%, var(--bg-panel));
    color: var(--accent);
  }

  /* ブランドガイド: アプリ内では白フチの全身版を使い、影・発光は加えない */
  .owl {
    display: block;
    width: 28px;
    height: 28px;
    flex-shrink: 0;
  }

  .tp {
    display: flex;
    gap: 2px;
  }

  .tp .btn {
    height: 30px;
    width: 30px;
  }

  .tp .play {
    width: 38px;
  }

  /* 参考曲の切り替えが出ていて狭いときは、前・次の小節のボタンをしまう(← → キーで動かせる)。再生の表示窓が詰まらないように */
  @media (max-width: 1010px) {
    header.has-ref .bar-step {
      display: none;
    }
  }

  /* 再生の速さ(100% 以外のときは目立たせる) */
  .tp .btn.speed {
    width: auto;
    padding: 0 6px;
    gap: 3px;
  }

  .speed-txt {
    font-size: var(--fs-xs);
    font-variant-numeric: tabular-nums;
    min-width: 3.2ch;
    text-align: right;
  }

  /* 狭いときは、ふつうの速さ(100%)の数字をしまう(遅くしているときは出す) */
  @media (max-width: 1100px) {
    .speed-txt.normal {
      display: none;
    }
  }

  .rec {
    color: var(--danger);
  }

  .rec-on {
    border-color: var(--danger);
    background: color-mix(in srgb, var(--danger) 25%, var(--bg-panel));
    animation: rec-blink 1s ease-in-out infinite;
  }

  .listen-vol {
    display: flex;
    align-items: center;
    gap: 4px;
    height: 28px;
    padding: 0 6px;
    border: 1px solid var(--border);
    border-radius: var(--r-sm);
    color: var(--text-dim);
  }

  .listen-vol.changed {
    color: var(--text);
  }

  .listen-vol input {
    width: 72px;
  }
  /* 窓の最小幅(800px)のあたりと、それより狭く表示されたとき(拡大表示など)も、下の段に収める
     (参考曲の切り替えが出ているときに、再生の表示窓が詰まらないように) */
  @media (max-width: 860px) {
    .listen-vol input {
      width: 40px;
    }
  }

  /* 言語の切り替え(画面の切り替えと同じ、つながったボタン) */
  .lang-switch {
    display: flex;
    align-items: center;
    height: 28px;
    padding-left: 7px;
    border: 1px solid var(--border);
    border-radius: var(--r-sm);
    overflow: hidden;
    color: var(--text-dim);
  }

  .lang-switch button {
    height: 100%;
    padding: 0 8px;
    border: 0;
    border-radius: 0;
    background: none;
    color: var(--text-dim);
    font-size: var(--fs-sm);
  }

  .lang-switch button:first-of-type {
    margin-left: 5px;
    border-left: 1px solid var(--border);
  }

  .lang-switch button + button {
    border-left: 1px solid var(--border);
  }

  .lang-switch button.on {
    background: color-mix(in srgb, var(--accent) 14%, var(--bg-panel));
    color: var(--accent);
  }

  .lang-switch .short {
    display: none;
  }

  /* 狭いときは地球のしるしをしまい、名前を JA / EN に縮める(再生の表示窓の幅を空ける) */
  @media (max-width: 960px) {
    .lang-switch .full {
      display: none;
    }
    .lang-switch .short {
      display: inline;
    }
    .lang-switch {
      padding-left: 0;
    }
    .lang-switch :global(.icon) {
      display: none;
    }
    .lang-switch button:first-of-type {
      margin-left: 0;
      border-left: 0;
    }
  }

  .monitor-on {
    background: var(--caution-bg);
    border-color: var(--caution);
    color: var(--caution-text);
  }

  @keyframes rec-blink {
    50% {
      background: color-mix(in srgb, var(--danger) 55%, var(--bg-panel));
    }
  }

  .sep {
    width: 1px;
    height: 22px;
    background: var(--border);
    flex-shrink: 0;
  }

  .ai-indicator {
    display: flex;
    align-items: center;
    gap: 6px;
    height: 26px;
    padding: 0 10px;
    border-radius: 13px;
    background: color-mix(in srgb, var(--ai) 16%, transparent);
    color: var(--ai);
    font-size: var(--fs-sm);
    animation: ai-pulse 1.2s ease-in-out infinite;
  }

  .ai-text {
    overflow: hidden;
    text-overflow: ellipsis;
  }

  /* 考え中(呼び出しの合間)は控えめに、ゆっくり */
  .ai-indicator.thinking {
    opacity: 0.7;
    animation-duration: 2.4s;
  }

  @keyframes ai-pulse {
    50% {
      background: color-mix(in srgb, var(--ai) 6%, transparent);
    }
  }

  /* 上の段に入りきらないとき(ノート PC の 150% 表示・画面の半分など。fitHeader が data-fit を決める):
     まず書き出しの文字、次に AI の作業表示の文字をしまう(AI の表示はアイコンだけになり、吹き出しで中身が分かる) */
  header:global(:is([data-fit="1"], [data-fit="2"])) .export-label {
    display: none;
  }
  header:global([data-fit="2"]) .ai-text {
    display: none;
  }

  /* とても狭い: 前・次の小節のボタンをしまう(← → キーで動かせる。時間の表示もしまう: TransportLcd) */
  @media (max-width: 640px) {
    .bar-step {
      display: none;
    }
  }
</style>
