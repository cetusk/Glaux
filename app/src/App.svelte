<script lang="ts">
  import { onMount, untrack } from "svelte";
  import * as api from "./lib/api";
  import { handleAppKey } from "./lib/appKeys";
  import { readAudioDev, restoreDevices, type AudioDevInfo } from "./lib/appStartup";
  import { ProjectSync } from "./lib/projectSync.svelte";
  import { TransportControl } from "./lib/transportControl.svelte";
  import Toasts from "./lib/Toasts.svelte";
  import { showToast } from "./lib/toast.svelte";
  import { startTransportPolling } from "./lib/transport.svelte";
  import TopBar from "./lib/TopBar.svelte";
  import BottomArea from "./lib/BottomArea.svelte";
  import Timeline from "./lib/Timeline.svelte";
  import PianoRoll from "./lib/PianoRoll.svelte";
  import SettingsPanel from "./lib/SettingsPanel.svelte";
  import ExportDialog from "./lib/ExportDialog.svelte";
  import WelcomeDialog from "./lib/WelcomeDialog.svelte";
  import SoundDesignPanel from "./lib/SoundDesignPanel.svelte";
  import SoundEditor from "./lib/SoundEditor.svelte";
  import InstrumentPicker from "./lib/InstrumentPicker.svelte";
  import Mixer from "./lib/Mixer.svelte";
  import DesignView from "./lib/DesignView.svelte";
  import { designRedo, designUndo, endProposalAb, noteDesignChanged, noteDesignView, proposalAb } from "./lib/design.svelte";
  import { clearSongCaches } from "./lib/songCaches";
  import StatusBar from "./lib/StatusBar.svelte";
  import ReconView from "./lib/ReconView.svelte";
  import { analyzeReference, referenceClipId, referenceStore, referenceTrack, resetReference } from "./lib/reference.svelte";
  import { applyTheme, settings, settingsUi, welcomeUi } from "./lib/settings.svelte";
  import { chatStatus } from "./lib/aiStatus.svelte";
  import { syncBackendLanguage, tr } from "./lib/i18n.svelte";
  import {
    inspectorStore,
    midiArmStore,
    pianoRollStore,
    projectRev,
    soundDesignStore,
    soundEditorStore,
    viewStore,
  } from "./lib/selection.svelte";

  // 曲と履歴(取り直しは ProjectSync)、再生・録音の操作(TransportControl)
  const sync = new ProjectSync(clearSongCaches);
  const project = $derived(sync.project);
  const control = new TransportControl(() => sync.project, setError);
  const transport = $derived(control.state);

  /** 保存に失敗したときのエラー(次の保存が成功すると消える) */
  let saveError = $state<string | null>(null);
  // 設定画面の開閉(開くページも持つ。settings.svelte.ts の settingsUi)
  let showExport = $state(false);

  function setError(message: string) {
    sync.error = message;
  }

  function closeSettings() {
    settingsUi.open = false;
    refreshAudioDev();
  }

  // AI の作業表示:
  //   calling = ツール実行中(明るく点滅)。進行中の呼び出しがある間は、長くかかっても点けたまま
  //   session = すべての呼び出しが終わった直後の余韻(続けて呼ばれてもちらつかないように)
  // 開始と完了は MCP サーバーが必ず知らせる(エラーや取り消しで終わっても)。
  type AiState = "idle" | "calling" | "session";
  const CALL_LINGER_MS = 2_500;
  let aiState = $state<AiState>("idle");
  let aiTool = $state("");

  // アプリ内のチャットは指示の始まりと終わりが分かるので、呼び出しの合間(考え中)も点け続ける。
  // ターミナル等の外部 MCP クライアントは考え中が見えないので、ツールの呼び出しだけで点ける
  const indicator = $derived<AiState>(
    aiState === "calling"
      ? "calling"
      : aiState === "session" || chatStatus.running
        ? "session"
        : "idle",
  );

  // 設計画面の中身と、タイムラインのクリップの印。画面を切り替えたら、前に読んでから変わっているものだけ読む
  $effect(() => {
    void viewStore.main;
    untrack(noteDesignView);
  });

  // 使用中のオーディオデバイス(フッター表示用)
  let audioDev = $state<AudioDevInfo | null>(null);
  async function refreshAudioDev() {
    audioDev = (await readAudioDev()) ?? audioDev;
  }

  // MIDI キーボードの送り先: アームしたトラック → ピアノロールで開いているトラック →
  // 最初の MIDI トラック。変わったときだけエンジンへ伝える
  const liveTarget = $derived.by(() => {
    const tracks = project?.tracks ?? [];
    const isMidi = (id: string | null | undefined) =>
      !!id && tracks.some((t) => t.id === id && t.kind === "midi");
    if (isMidi(midiArmStore.trackId)) return midiArmStore.trackId;
    if (isMidi(pianoRollStore.focus?.trackId)) return pianoRollStore.focus!.trackId;
    return tracks.find((t) => t.kind === "midi")?.id ?? null;
  });
  let sentLiveTarget: string | null | undefined = undefined;
  $effect(() => {
    const target = liveTarget;
    if (!transport.available || target === sentLiveTarget) return;
    sentLiveTarget = target;
    api.setLiveTarget(target).catch(() => {});
  });
  // アームしたトラックが消えたら解除
  $effect(() => {
    const id = midiArmStore.trackId;
    if (id && project && !project.tracks.some((t) => t.id === id)) midiArmStore.trackId = null;
  });

  onMount(() => {
    applyTheme();
    api.appInfo().then((i) => {
      sync.info = i;
      // 別の Glaux と重なったときの知らせ(曲を開けなかった・窓口のポートを変えた)は長めに出す
      for (const line of (i.startup_notice ?? "").split("\n").filter((l) => l.trim())) {
        showToast("warn", line, { ms: 20000 });
      }
    });
    sync.refresh();
    restoreDevices(setError).then(refreshAudioDev);

    // 初めての起動で GM 音源を自動で入れ終えたら知らせる
    const unlistenGm = api.onSoundFontInstalled(() =>
      showToast(
        "ok",
        tr(
          "GM 音源(GeneralUser GS)を入れました。ピアノ・ストリングス・ブラスなど 128 音色を、音源の選択の「SoundFont・SFZ」から使えます",
          "Installed the GM sound set (GeneralUser GS). 128 sounds such as piano, strings and brass are available under \"SoundFont / SFZ\" in the instrument picker",
        ),
        { ms: 12000 },
      ),
    );

    let idleTimer: ReturnType<typeof setTimeout> | undefined;
    const unlistenChanged = api.onProjectChanged((ev) => {
      // 計画だけの変更は曲の版が進まない。曲の再取得の判断(版の連続)を乱さないよう、曲は取り直さず、
      // 設計画面とクリップの印だけを読み直す
      const plans = ev?.plans_version != null;
      const switched = !plans && !ev?.history_only && !ev?.changes?.length;
      noteDesignChanged(plans || switched);
      if (plans) return;
            // 保存の失敗は、次に保存が成功するまで出し続ける(再取得で消える error とは分ける)
      saveError = ev?.save_error ?? null;
      sync.onChanged(ev, switched && api.takeSongSwitch());
    }).catch((e) => {
      setError(tr(`変更イベントの購読に失敗: ${e}`, `Failed to subscribe to change events: ${e}`));
      return undefined;
    });
    const unlistenActivity = api
      .onAiActivity((a) => {
        aiTool = a.tool;
        if (idleTimer) clearTimeout(idleTimer);
        if (a.in_flight > 0) {
          aiState = "calling";
        } else {
          aiState = "session";
          idleTimer = setTimeout(() => (aiState = "idle"), CALL_LINGER_MS);
        }
      })
      .catch((e) => {
        setError(tr(`AI イベントの購読に失敗: ${e}`, `Failed to subscribe to AI events: ${e}`));
        return undefined;
      });

    const onFocus = () => void sync.checkFocus();
    window.addEventListener("focus", onFocus);

    // 再生ヘッドのポーリング(再生中 100ms / 停止中は 400ms に間引く)
    const stopTransportPolling = startTransportPolling();

    const onKeydown = (e: KeyboardEvent) =>
      handleAppKey(e, { control, undo: doUndo, redo: doRedo, closeDialog });
    window.addEventListener("keydown", onKeydown);

    return () => {
      unlistenChanged.then((f) => f && f());
      unlistenGm.then((f) => f && f());
      unlistenActivity.then((f) => f && f());
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("keydown", onKeydown);
      stopTransportPolling();
      if (idleTimer) clearTimeout(idleTimer);
    };
  });

  /// Esc: 開いている設定・書き出しの画面を閉じる
  function closeDialog(): boolean {
    if (settingsUi.open) closeSettings();
    else if (showExport) showExport = false;
    else return false;
    return true;
  }

  // 裏側(Rust)で作る、人に見せる文(履歴の名前・ずれの説明・エラー)の言語を、設定の「言語」に合わせる
  let sentLang: string | null = null;
  $effect(() => {
    const lang = settings.lang;
    syncBackendLanguage();
    // 設計画面の「ずれ」の説明なども裏側で作るので、言語を変えたら読み直す
    if (sentLang !== null && sentLang !== lang) untrack(() => noteDesignChanged(false));
    sentLang = lang;
  });

  // ---- 参考曲・遅い再生 ----
  const hasReference = $derived(!!referenceTrack(project));
  // 曲を開き直した・参考曲を消したら、ふつうの聴き方に戻す。参考曲があれば骨組み(テンポ・調)を読む
  let refSongKey = "";
  $effect(() => {
    const key = project ? `${project.meta.created}` : "";
    if (key !== refSongKey) {
      refSongKey = key;
      resetReference();
    }
    if (!hasReference) {
      if (referenceStore.mode !== "off") resetReference();
      return;
    }
    const id = referenceClipId(project);
    if (id) void analyzeReference(id);
  });

  // 案の聴き比べの途中で曲が変わったら終える。聴き比べは用意した時点の曲を書き出した音を鳴らすので、
  // その後のソロ・ミュート・音量などの変更が聞こえず、古い音を聴き続けてしまう(履歴・チャットの聴き比べと同じ扱い)
  let proposalAbRev = -1;
  $effect(() => {
    const r = projectRev.value;
    if (!proposalAb.planIds.length) {
      proposalAbRev = r;
      return;
    }
    if (r !== proposalAbRev) {
      proposalAbRev = r;
      void endProposalAb();
      showToast(
        "warn",
        tr(
          "曲が変わったので案の聴き比べを終えました(もう一度「聴き比べる」で聴けます)",
          "The song changed, so the proposal comparison was ended (press “Compare” again to listen)",
        ),
      );
    }
  });

  async function doUndo() {
    // 設計画面では、設計画面で直した先(曲か計画)の履歴を戻す(覚えが無ければ計画)
    if (viewStore.main === "design") return designUndo();
    try {
      await api.undo();
    } catch (e) {
      setError(String(e));
    }
  }

  async function doRedo() {
    if (viewStore.main === "design") return designRedo();
    try {
      await api.redo();
    } catch (e) {
      setError(String(e));
    }
  }
</script>

<div class="layout">
  <TopBar
    {project}
    projectVersion={sync.version}
    entries={sync.entries}
    redoable={sync.redoable}
    {control}
    {hasReference}
    {indicator}
    {aiTool}
    onUndo={doUndo}
    onRedo={doRedo}
    onExport={() => (showExport = true)}
    onError={setError}
  />

  {#if sync.error}
    <div class="error">{sync.error}</div>
  {/if}
  {#if saveError}
    <div class="error save-error" role="alert">
      {tr(
        "保存できませんでした。編集は画面上には残っていますが、このまま閉じると失われます。ほかのアプリがファイルを使っていないか(OneDrive の同期など)確かめてください。次の編集で保存し直します。",
        "Could not save. Your edits are still on screen, but they will be lost if you close now. Check that no other app (such as OneDrive sync) is using the files. Saving will be retried on the next edit.",
      )}
      <br /><small>{saveError}</small>
    </div>
  {/if}

  <main>
    <section class="timeline-area">
      {#if project}
        <!-- スクローラーとピアノロールのオーバーレイは親を分ける:
             overflow 要素の absolute 子はスクロール原点に張り付くため、
             スクロール中に開くと画面外に出てしまう -->
        <!-- インスペクターを開いている間は、その幅だけ押し縮める(上に被せない) -->
        {#if viewStore.main === "mixer"}
          <div class="mixer-host" style={soundDesignStore.focus ? `margin-right:${inspectorStore.width}px` : ""}>
            <Mixer {project} />
          </div>
        {:else if viewStore.main === "design"}
          <div class="mixer-host">
            <DesignView {project} />
          </div>
        {:else if viewStore.main === "recon"}
          <div class="mixer-host">
            <ReconView {project} projectVersion={sync.version} playheadTick={transport.tick} playing={transport.playing} />
          </div>
        {:else}
        <div class="timeline-scroll" style={soundDesignStore.focus ? `margin-right:${inspectorStore.width}px` : ""}>
          <Timeline
            {project}
            playheadTick={transport.tick}
            playing={transport.playing}
            onSeek={(t) => control.seek(t)}
          />
        </div>
        <!-- タイムラインにキーボードでフォーカスしたときの枠(スクロールする中身に出すと、端が隠れて見えない) -->
        <div class="focus-frame" style={soundDesignStore.focus ? `right:${inspectorStore.width}px` : ""}></div>
        {#if pianoRollStore.focus}
          <!-- 分割時は上下 2 ペイン。各 PianoRoll のルート(.overlay)は
               absolute inset:0 なので、pane で相対配置の枠を与える -->
          <div
            class="roll-split"
            class:two={pianoRollStore.second !== null}
            style={soundDesignStore.focus ? `right:${inspectorStore.width}px` : ""}
          >
            <div class="roll-pane">
              <PianoRoll
                {project}
                pane="main"
                playheadTick={transport.tick}
                playing={transport.playing}
                onSeek={(t) => control.seek(t)}
              />
            </div>
            {#if pianoRollStore.second}
              <div class="roll-pane second">
                <PianoRoll
                  {project}
                  pane="second"
                  playheadTick={transport.tick}
                  playing={transport.playing}
                  onSeek={(t) => control.seek(t)}
                />
              </div>
            {/if}
          </div>
        {/if}
        {/if}
        {#if soundEditorStore.trackId}
          <!-- 音色エディタ: タイムライン(と、ミキサー・設計)の所を覆う。インスペクターの幅は空ける -->
          <div class="sound-editor-host" style={soundDesignStore.focus ? `right:${inspectorStore.width}px` : ""}>
            <SoundEditor {project} entries={sync.entries} />
          </div>
        {/if}
        <SoundDesignPanel {project} />
        <InstrumentPicker {project} />
      {:else}
        <div class="loading">{tr("読み込み中…", "Loading…")}</div>
      {/if}
    </section>
    <BottomArea {sync} />
  </main>

  {#if settingsUi.open}
    <SettingsPanel onClose={closeSettings} />
  {/if}
  {#if welcomeUi.open}
    <WelcomeDialog />
  {/if}
  {#if showExport}
    <ExportDialog onClose={() => (showExport = false)} loop={transport.loop ?? null} {project} />
  {/if}

  <StatusBar info={sync.info} {audioDev} projectVersion={sync.version} />
</div>

<Toasts />

<style>
  .layout {
    display: flex;
    flex-direction: column;
    height: 100%;
  }

  /* ---- 本体 ---- */
  .roll-split {
    position: absolute;
    inset: 0;
    /* タイムラインのマーカーの行(z-index 7)・小節の行より前に出す(見出しの行 = 閉じる・スナップが隠れていた)。
       メニュー(30)よりは後ろ */
    z-index: 8;
    display: flex;
    flex-direction: column;
  }

  .sound-editor-host {
    position: absolute;
    inset: 0;
    /* ピアノロール(8)より前、メニュー(30)より後ろ */
    z-index: 9;
  }

  .roll-pane {
    position: relative;
    flex: 1;
    min-height: 0;
  }

  .roll-pane.second {
    border-top: 2px solid var(--accent-dim);
  }

  main {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-height: 0;
  }

  .timeline-area {
    flex: 1;
    min-height: 0;
    overflow: hidden;
    position: relative;
    display: flex;
    flex-direction: column;
  }

  .mixer-host {
    flex: 1;
    min-height: 0;
    position: relative;
  }

  .timeline-scroll {
    flex: 1;
    min-height: 0;
    overflow: auto;
  }

  .focus-frame {
    display: none;
    position: absolute;
    inset: 0;
    z-index: 8;
    border: 2px solid var(--accent);
    pointer-events: none;
  }

  .timeline-scroll:has(> :global(.timeline.kbd-focus)) + .focus-frame {
    display: block;
  }

  .error {
    background: var(--danger-bg);
    color: var(--danger-text);
    padding: 6px 14px;
  }

  .save-error {
    font-weight: 600;
  }

  .loading {
    padding: 40px;
    color: var(--text-dim);
  }
</style>
