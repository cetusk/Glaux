<script lang="ts">
  // タイムライン: ルーラー・マスター・トラック(見出し・クリップ・オートメーション)の並びと、選択・メニュー・キー操作のつなぎ。
  // 中身は、ルーラー = TimelineRuler、見出し = TimelineMasterHeader / TimelineTrackHeader、クリップ = TimelineClip、
  // 拡大・スクロール = timelineViewport、選択 = timelineSelection、クリップのドラッグ = clipDrag、音声クリップ = audioClipOps、
  // 並べ替え = trackReorder、編集のコマンド = clipCommands、キー操作 = timelineKeys
  import { flip } from "svelte/animate";
  import * as api from "./api";
  import AddTrackMenu from "./AddTrackMenu.svelte";
  import AllTracksBar from "./AllTracksBar.svelte";
  import AutomationLaneRow from "./AutomationLaneRow.svelte";
  import ClipMenu from "./ClipMenu.svelte";
  import Icon from "./Icon.svelte";
  import SimilarPresetDialog from "./SimilarPresetDialog.svelte";
  import SpectralEditorModal from "./SpectralEditorModal.svelte";
  import TimelineClip from "./TimelineClip.svelte";
  import TimelineMasterHeader from "./TimelineMasterHeader.svelte";
  import TimelineRuler from "./TimelineRuler.svelte";
  import TimelineTrackHeader from "./TimelineTrackHeader.svelte";
  import TimelineTrackMenu from "./TimelineTrackMenu.svelte";
  import { AudioClipOps } from "./audioClipOps.svelte";
  import { addAutomationLane, automationLanes, closeAutomationLane, retargetAutomationLane, toggleAutomationLanes } from "./automationLanes.svelte";
  import { barAtTick, barsEndTick, buildBars } from "./barMap";
  import { copyOf, deleteClips, duplicateClips, expandLoop, pasteClips, planMove, planResize, setLoop, splitClips, type ClipBoard } from "./clipCommands";
  import { ClipDragger } from "./clipDrag.svelte";
  import { EditQueue } from "./editQueue.svelte";
  import { tr } from "./i18n.svelte";
  import { color } from "./palette";
  import { importReferenceFile } from "./reference.svelte";
  import { layoutMax, MASTER_FOCUS_ID, pianoRollStore, selectionStore, timelineLayout } from "./selection.svelte";
  import { clipOrder, handleTimelineKey, resetTabLeaves, stepClip } from "./timelineKeys";
  import { headWidth, trackHeight } from "./timelineLayoutDrag.svelte";
  import type { ClipMenuAction, RulerMenuState } from "./timelineOps";
  import { TimelineSelection, type ClipPos } from "./timelineSelection.svelte";
  import { TimelineViewport } from "./timelineViewport.svelte";
  import { addClipAt, addTrack, importAudioAt, importMidiFile, removeTracks, toggleTrackFlag } from "./trackActions";
  import { TrackReorder } from "./trackReorder.svelte";
  import type { Clip, Project, Track } from "./types";

  let {
    project,
    playheadTick = 0,
    playing = false,
    onSeek,
  }: {
    project: Project;
    playheadTick?: number;
    playing?: boolean;
    onSeek?: (tick: number) => void;
  } = $props();

  const endTick = $derived.by(() => {
    let end = 0;
    for (const t of project.tracks) {
      for (const c of t.clips) {
        end = Math.max(end, c.start + c.length);
      }
    }
    return end;
  });

  // 拍子イベントを考慮した小節列(グリッド・ルーラー・範囲選択の共通ソース)
  const barList = $derived(buildBars(project, endTick));

  const viewport = new TimelineViewport({
    get ppq() {
      return project.ppq;
    },
    get endTick() {
      return endTick;
    },
    get playheadTick() {
      return playheadTick;
    },
  });
  const pxPerTick = $derived(viewport.pxPerTick);
  const totalPx = $derived(barsEndTick(barList) * pxPerTick);
  // レーンの小節線: トラックごとに小節の数だけ要素を作らず、全レーン共通の背景画像(SVG)1 枚にする
  const gridImage = $derived.by(() => {
    const w = Math.max(1, Math.ceil(totalPx));
    const lines = barList
      .map((b) => `<rect x='${Math.round(b.tick * pxPerTick)}' width='1' height='1'/>`)
      .join("");
    const svg = `<svg xmlns='http://www.w3.org/2000/svg' width='${w}' height='1' viewBox='0 0 ${w} 1' preserveAspectRatio='none' shape-rendering='crispEdges'><g fill='${color("--lane-bar-line")}'>${lines}</g></svg>`;
    return `url("data:image/svg+xml,${encodeURIComponent(svg)}")`;
  });

  const sel = new TimelineSelection(() => project);
  const queue = new EditQueue(() => project);
  const audio = new AudioClipOps(() => project, sel, queue);
  const dragger = new ClipDragger(sel, () => ({ project, pxPerTick }));
  const reorder = new TrackReorder(() => project);

  /// 見出しの横幅と、既定のトラックの高さ(ウィンドウの高さの半分までに抑えた値)
  const HEAD_W = $derived(headWidth());
  const defaultTrackH = $derived(Math.min(timelineLayout.trackH, layoutMax("h")));
  const tempoSig = $derived(JSON.stringify(project.tempo_map));

  let sigMenu = $state<RulerMenuState | null>(null);

  // ---- クリップを開く・作る ----

  function openPianoRoll(track: Track, clip: Clip, anchorTick: number) {
    if (clip.kind !== "midi") return;
    pianoRollStore.focus = { clipId: clip.id, clipName: clip.name, trackId: track.id, trackName: track.name, anchorTick };
  }

  /// 空きレーンのダブルクリック: その小節にクリップを作ってピアノロールを開く
  /// (音声トラックなら WAV を選んで配置)
  function onLaneDblClick(e: MouseEvent, track: Track) {
    if (dragger.suppressOpen) return;
    if ((e.target as HTMLElement).closest(".clip")) return; // 既存クリップは openPianoRoll 側
    const lane = e.currentTarget as HTMLElement;
    const x = e.clientX - lane.getBoundingClientRect().left;
    const tick = Math.max(0, x / pxPerTick);
    const bar = barAtTick(barList, tick);
    if (track.kind === "bus") return; // バスにはクリップを置かない
    if (track.kind === "audio") {
      void importAudioAt(track, bar.tick);
      return;
    }
    addClipAt(track, barList, tick)
      .then((c) => {
        if (!c) return;
        pianoRollStore.focus = {
          clipId: c.clipId,
          clipName: c.name,
          trackId: track.id,
          trackName: track.name,
          anchorTick: 0,
        };
      })
      .catch(() => {});
  }

  // ---- クリップの選択・分割・削除・コピー ----

  let clipBoard: ClipBoard = [];

  function removeClips(ids: string[]) {
    deleteClips(ids);
    sel.pick([]);
  }

  function copy(cut: boolean) {
    const list = sel.selectedList();
    if (list.length === 0) return;
    clipBoard = copyOf(list);
    if (cut) removeClips(list.map((c) => c.clip.id));
  }

  function paste() {
    const ids = pasteClips(project, clipBoard, playheadTick);
    if (ids.length > 0) sel.pick(ids);
  }

  function duplicate() {
    const ids = duplicateClips(sel.selectedList());
    if (ids.length > 0) sel.pick(ids);
  }

  function deleteTracks(tracks: Track[]) {
    if (!tracks.length) return;
    removeTracks(tracks);
    sel.tracks = new Set();
  }

  // ---- キー操作(timelineKeys)と読み上げ ----

  /// キーボードでフォーカスしているか(枠を出す)。:focus-visible をそのまま使うと、クリップをクリックした後の
  /// Ctrl+C などでも枠が出てしまうので、フォーカスが来たときに決める
  let kbdFocus = $state(false);
  /// 読み上げに伝える文(画面には出さない)
  let live = $state("");

  /// 「小節:拍」(拍は拍子の分母の音符)
  function posText(tick: number): string {
    const b = barAtTick(barList, tick);
    return `${b.index + 1}:${Math.floor((tick - b.tick) / ((project.ppq * 4) / b.den)) + 1}`;
  }

  const placeText = (p: ClipPos, tick: number) =>
    tr(`トラック ${p.track.name} クリップ ${p.clip.name} 小節 ${posText(tick)}`, `Track ${p.track.name}, clip ${p.clip.name}, bar ${posText(tick)}`);

  /// キー操作の対象: キーで選んでいるクリップ。無ければ選択の先頭
  function lead(): ClipPos | null {
    const list = sel.selectedList();
    return list.find((c) => c.clip.id === sel.cursor) ?? list[0] ?? null;
  }

  function stepSelection(dir: 1 | -1, wrap: boolean): boolean {
    const hit = stepClip(clipOrder(project), lead()?.clip.id ?? null, dir, wrap);
    if (!hit) return false;
    sel.pick([hit.clip.id]);
    sel.cursor = hit.clip.id;
    live = placeText(hit, hit.clip.start);
    kbdFocus = document.activeElement === viewport.root;
    void viewport.revealClip(hit.clip.id, hit.clip.start);
    return true;
  }

  /// 続けて押しても古い位置から計算しないよう、1 回ずつ曲に入ってから次へ進む(押しっぱなしは、追いつかない分を捨てる)
  function nudge(what: "move" | "resize", dir: 1 | -1, repeat: boolean) {
    if (repeat && queue.pending > 0) return;
    queue.run(async () => {
      const at = lead();
      if (!at) return;
      const list = sel.selectedList();
      const plan = what === "move" ? planMove(list, at.clip, project.ppq, dir) : planResize(project, list, at.clip, project.ppq, dir);
      if (!plan) {
        live = what === "move" ? tr("これ以上前へは動かせません", "Can't move any earlier") : tr("これ以上短くできません", "Can't make it any shorter");
        return;
      }
      sel.cursor = at.clip.id;
      await queue.andRefresh(() => api.applyEdit(plan.commands, plan.label));
      live =
        what === "move"
          ? tr(`移動: ${placeText(at, plan.start)}`, `Moved: ${placeText(at, plan.start)}`)
          : tr(`長さを変更: ${placeText(at, plan.start)} から ${posText(plan.start + plan.length)} まで`, `Resized: ${placeText(at, plan.start)} to ${posText(plan.start + plan.length)}`);
      await viewport.revealClip(at.clip.id, plan.start);
    });
  }

  function openLead() {
    const at = lead();
    if (!at) return;
    if (at.clip.kind !== "midi") {
      live = tr("音声クリップはピアノロールで開けません", "Audio clips can't be opened in the piano roll");
      return;
    }
    returnFocus = true;
    openPianoRoll(at.track, at.clip, 0);
  }

  function announceSelection() {
    const n = sel.clips.size;
    live = n > 0 ? tr(`クリップ ${n} 個を選択`, `${n} clips selected`) : tr("選択を外しました。Tab で次の部品へ移れます", "Selection cleared. Press Tab to leave the timeline");
  }

  /// キー操作でピアノロールを開いた: 閉じたら、続けて操作できるようにフォーカスをタイムラインへ戻す
  let returnFocus = false;
  $effect(() => {
    if (pianoRollStore.focus || !returnFocus) return;
    returnFocus = false;
    // ピアノロールが消えてから
    setTimeout(() => {
      if (!document.activeElement || document.activeElement === document.body) viewport.root?.focus({ preventScroll: true });
    });
  });

  function closeMenus(): boolean {
    if (!(trackMenu || clipMenu || addMenu || sigMenu)) return false;
    trackMenu = null;
    clipMenu = null;
    addMenu = null;
    sigMenu = null;
    return true;
  }

  $effect(() => {
    const onKey = (e: KeyboardEvent) =>
      handleTimelineKey(e, {
        root: viewport.root,
        sel,
        project,
        closeMenus,
        deleteSelectedTracks: () => deleteTracks(project.tracks.filter((t) => sel.tracks.has(t.id))),
        deleteSelectedClips: () => {
          live = tr(`クリップ ${sel.clips.size} 個を削除`, `Deleted ${sel.clips.size} clips`);
          removeClips([...sel.clips]);
        },
        copy,
        paste,
        duplicate,
        split: () => splitClips(sel.selectedList().map((c) => c.clip), playheadTick),
        step: stepSelection,
        nudge,
        open: openLead,
        announceSelection,
      });
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  // ---- クリップの右クリックメニュー ----

  let clipMenu = $state<{ x: number; y: number; clip: Clip; at: number } | null>(null);

  function onClipContext(e: MouseEvent, clip: Clip) {
    e.preventDefault();
    if (!sel.clips.has(clip.id)) sel.pick([clip.id]);
    const lane = (e.currentTarget as HTMLElement).closest(".lane") as HTMLElement | null;
    const x = lane ? e.clientX - lane.getBoundingClientRect().left : clip.start * pxPerTick;
    const snap = e.altKey ? 1 : project.ppq;
    const at = Math.round(x / pxPerTick / snap) * snap;
    clipMenu = { x: e.clientX, y: e.clientY, clip, at };
  }

  async function menuAction(action: ClipMenuAction) {
    const menu = clipMenu;
    clipMenu = null;
    if (!menu) return;
    // メニューで変えた音程などが曲に入ってから(古い中身のまま分割・複製しない)
    await queue.idle();
    const clip = sel.clipNow(menu.clip.id);
    if (!clip) return;
    const m = { ...menu, clip };
    const targets = sel.clips.has(clip.id) ? sel.selectedList().map((c) => c.clip) : [clip];
    switch (action) {
      case "split":
        splitClips(targets, m.at);
        break;
      case "split-head":
        splitClips(targets, playheadTick);
        break;
      case "dup":
        duplicate();
        break;
      case "copy":
        copy(false);
        break;
      case "cut":
        copy(true);
        break;
      case "delete":
        removeClips(targets.map((c) => c.id));
        break;
      case "loop-on":
        setLoop(m.clip, true);
        break;
      case "loop-off":
        setLoop(m.clip, false);
        break;
      case "expand":
        expandLoop(m.clip);
        break;
      case "follow-on":
        audio.setFollow(targets, true);
        break;
      case "follow-detect":
        audio.setFollowDetected(targets);
        break;
      case "follow-off":
        audio.setFollow(targets, false);
        break;
      case "normalize":
        audio.normalizeClips(clip.id);
        break;
      case "reverse":
        audio.toggleReverse(clip.id);
        break;
      case "quality":
        audio.toggleQuality(clip.id);
        break;
      case "warp":
        sel.pick([clip.id]);
        audio.warpEdit = clip.id;
        break;
      case "warp-clear":
        audio.editAudio(clip.id, { action: "clear_warp_markers" });
        break;
      case "spectral":
        audio.spectralFor = clip.id;
        break;
      case "sep-builtin":
        audio.separate(m.clip, "builtin");
        break;
      case "sep-demucs":
        audio.separate(m.clip, "demucs");
        break;
      case "match":
        audio.matchSound(m.clip);
        break;
      case "similar":
        audio.similarFor = m.clip;
        break;
    }
  }

  function barLabel(tick: number): string {
    const b = barAtTick(barList, tick);
    const beat = Math.floor((tick - b.tick) / project.ppq) + 1;
    return tr(`${b.index + 1} 小節 ${beat} 拍`, `Bar ${b.index + 1} beat ${beat}`);
  }

  // ---- オートメーションレーンの開閉 ----

  /// 開いているオートメーションレーン(トラック ID → 開いているつまみのパスの並び)
  const autoLanes: Record<string, string[]> = $derived(automationLanes.open);

  function toggleAutoLanes(trackId: string) {
    toggleAutomationLanes(
      trackId,
      trackId === MASTER_FOCUS_ID ? (project.master.automation ?? []) : (project.tracks.find((t) => t.id === trackId)?.automation ?? []),
    );
  }

  /// マスターのオートメーションレーン用の擬似トラック(AutomationLaneRow に渡す)
  const masterTrack = $derived<Track>({
    id: MASTER_FOCUS_ID,
    name: tr("マスター", "Master"),
    kind: "audio",
    mute: false,
    solo: false,
    volume_db: project.master.volume_db,
    pan: 0,
    device: null,
    effects: project.master.effects,
    fx_links: project.master.fx_links,
    clips: [],
    automation: project.master.automation ?? [],
  });

  // ---- トラックのメニュー・追加 ----

  let trackMenu = $state<{ trackId: string; index: number; x: number; y: number } | null>(null);
  /// 名前を変更中のトラック ID
  let renaming = $state<string | null>(null);

  function openTrackMenu(track: Track, x: number, y: number) {
    // メニューに持たせる位置は、画面の並び(先に動かしている間はずれる)ではなく実際の並びで
    trackMenu = { trackId: track.id, index: project.tracks.findIndex((t) => t.id === track.id), x, y };
  }

  let addMenu = $state<{ x: number; y: number } | null>(null);

  function openAddMenu(e: MouseEvent) {
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    addMenu = { x: r.left, y: r.bottom + 4 };
  }

  function addFromMenu(kind: "midi" | "audio" | "bus" | "midi-file" | "reference") {
    addMenu = null;
    if (kind === "midi-file") importMidiFile();
    else if (kind === "reference") void importReferenceFile();
    else addTrack(project, kind);
  }

  // CLAP 音源のトラックがあれば、見出しにプラグイン名を出すため一覧を読んでおく(一度だけ)
  let clapList = $state<api.ClapPluginInfo[] | null>(null);
  let clapLoading = false;
  const clapNames = $derived(new Map((clapList ?? []).map((p) => [p.id, p.name])));
  $effect(() => {
    if (clapList || clapLoading || !project.tracks.some((t) => t.device?.type === "clap")) return;
    clapLoading = true;
    api
      .clapPlugins(false)
      .then((r) => (clapList = r.plugins))
      .catch(() => (clapList = []))
      .finally(() => (clapLoading = false));
  });
</script>

<!-- 開いているオートメーションのレーン(トラック・マスター共通)。対象を変えても部品を作り直さないよう、番号で見分ける -->
{#snippet laneRows(t: Track)}
  {@const open = autoLanes[t.id] ?? []}
  {#each open as target, i (i)}
    <AutomationLaneRow
      track={t}
      {target}
      {pxPerTick}
      {totalPx}
      {barList}
      ppq={project.ppq}
      {open}
      onTarget={(to) => retargetAutomationLane(t.id, target, to)}
      onAdd={(path) => addAutomationLane(t.id, path)}
      onClose={() => closeAutomationLane(t.id, target)}
    />
  {/each}
{/snippet}

<!-- キー操作の受け皿(role="application" = 矢印・Tab・Enter を自分で扱う部品)。中のボタンなどは今までどおり Tab で移れる -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<div
  class="timeline"
  role="application"
  tabindex="0"
  aria-label={tr("タイムライン", "Timeline")}
  aria-describedby="timeline-keys"
  class:kbd-focus={kbdFocus}
  onfocus={(e) => (kbdFocus = e.currentTarget.matches(":focus-visible"))}
  onblur={() => {
    kbdFocus = false;
    resetTabLeaves();
  }}
  onpointerdowncapture={() => (kbdFocus = false)}
  bind:this={viewport.root} style="--head-w:{HEAD_W}px;--track-h:{defaultTrackH}px;--grid:{gridImage};--grid-w:{Math.max(1, Math.ceil(totalPx))}px"
>
  <p id="timeline-keys" class="sr-only">
    {tr(
      "[ と ]、または Tab と Shift+Tab でクリップを選ぶ。Alt+左右で移動、Alt+Shift+左右で長さ、Enter でピアノロール、Delete で削除。Esc のあと Tab で次の部品へ移る",
      "Use [ and ], or Tab and Shift+Tab, to select clips. Alt+Left/Right moves, Alt+Shift+Left/Right resizes, Enter opens the piano roll, Delete removes. Press Esc then Tab to leave",
    )}
  </p>
  <div class="sr-only" aria-live="polite">{live}</div>

  <!-- 再生ヘッド -->
  <div class="playhead" class:under-head={viewport.playheadPx < viewport.scrollX + HEAD_W} style="left:{viewport.playheadPx}px"></div>

  <!-- 選択中の小節範囲(チャット指示のマスク) -->
  {#if selectionStore.range}
    <div
      class="selection-overlay"
      style="left:{HEAD_W + selectionStore.range.startTick * pxPerTick}px;width:{(selectionStore.range.endTick -
        selectionStore.range.startTick) *
        pxPerTick}px"
    ></div>
  {/if}

  <TimelineRuler {project} {barList} {totalPx} {viewport} {onSeek} bind:menu={sigMenu} />

  <!-- マスター: 曲全体の音量・オートメーション・エフェクト。見つけやすいよう、トラックの一番上に置く
       (以前は一番下で、音量のつまみも短かった) -->
  <div class="track-row master-row">
    <TimelineMasterHeader {project} lanesOpen={autoLanes[MASTER_FOCUS_ID] !== undefined} onToggleLanes={() => toggleAutoLanes(MASTER_FOCUS_ID)} />
    <div class="lane" style="width:{totalPx}px"></div>
  </div>
  {@render laneRows(masterTrack)}

  {#if project.tracks.length > 0}
    <!-- すべてのトラックをまとめて(M・S・入れ替え・削除。見出しの右クリックのメニューと同じ)。トラックの並びの一番上 -->
    <div class="all-tracks-row">
      <div class="all-head"><AllTracksBar {project} onDeleteAll={() => deleteTracks(project.tracks)} /></div>
      <div class="all-lane" style="width:{totalPx}px"></div>
    </div>
  {/if}

  {#if project.tracks.length === 0}
    <div class="empty">
      {tr("トラックがありません。AI に「トラックを追加して」と頼んでみてください。", "No tracks yet. Try asking the AI to \"add a track\".")}
    </div>
  {/if}

  {#each reorder.shown as track, ti (track.id)}
    <!-- 1 トラック分(行とオートメーション)をまとめて動かす -->
    <div
      class="track-block"
      class:sliding={reorder.drag !== null && reorder.drag.id !== track.id}
      class:lifted={reorder.drag?.id === track.id}
      style={reorder.drag ? `transform:translateY(${reorder.dragShift(ti)}px)` : ""}
      animate:flip={{ duration: 180 }}
    >
    <div class="track-row" class:alt={ti % 2 === 1} class:reference={track.reference} style="--track-h:{trackHeight(track.id)}px">
      <TimelineTrackHeader
        {project}
        {track}
        selected={sel.tracks.has(track.id)}
        lifted={reorder.drag?.id === track.id}
        lanesOpen={autoLanes[track.id] !== undefined}
        {clapNames}
        bind:renaming={() => renaming === track.id, (on) => (renaming = on ? track.id : null)}
        onSelect={(e) => sel.onTrackHeadClick(e, track)}
        onMenu={(x, y) => openTrackMenu(track, x, y)}
        onGrip={(e) => reorder.onGripDown(e, viewport.root, track, ti)}
        onToggleFlag={(flag) => toggleTrackFlag(flag, track, sel.targetsOf(track))}
        onToggleLanes={() => toggleAutoLanes(track.id)}
      />
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div
        class="lane"
        class:drop-target={dragger.isDropTarget(track.id)}
        data-track-id={track.id}
        style="width:{totalPx}px"
        ondblclick={(e) => onLaneDblClick(e, track)}
        onpointerdown={(e) => {
          if (!(e.target as HTMLElement).closest(".clip") && !(e.ctrlKey || e.shiftKey)) {
            sel.pick([]);
          }
        }}
        title={track.kind === "bus"
          ? tr("バス: 他のトラックのセンドを受けて、エフェクト → 音量/パン → マスターへ(クリップは置けません)", "Bus: receives sends from other tracks, then effects → volume/pan → master (no clips)")
          : track.kind === "audio"
          ? tr("ダブルクリックで音声ファイル(WAV / MP3 等)をその小節に配置(録音はヘッダーの録音ボタン)", "Double-click to place an audio file (WAV / MP3, etc.) at that bar (record with the record button in the header)")
          : track.clips.length === 0
            ? tr("ダブルクリックでクリップを作成してピアノロールを開く", "Double-click to create a clip and open the piano roll")
            : ""}
      >
        {#each track.clips as clip (clip.id)}
          <TimelineClip
            {project}
            {track}
            {clip}
            {pxPerTick}
            {tempoSig}
            selected={sel.clips.has(clip.id)}
            cursor={sel.cursor === clip.id}
            {dragger}
            {audio}
            onOpen={(e) => !dragger.suppressOpen && openPianoRoll(track, clip, Math.max(0, (e.offsetX ?? 0) / pxPerTick))}
            onMenu={(e) => onClipContext(e, clip)}
          />
        {/each}
      </div>
    </div>
    {@render laneRows(track)}
    </div>
  {/each}

  {#if audio.similarFor}
    <SimilarPresetDialog {project} clip={audio.similarFor} onClose={() => (audio.similarFor = null)} />
  {/if}

  {#if audio.spectralClip}
    <SpectralEditorModal {project} clip={audio.spectralClip} {playheadTick} {playing} onClose={() => (audio.spectralFor = null)} />
  {/if}

  {#if audio.warpClip}
    <div class="warp-bar" role="toolbar" aria-label={tr("ワープ編集", "Warp editing")}>
      <Icon name="move-horizontal" size={15} />
      <span
        ><b>{tr("ワープ編集", "Warp editing")}</b>
        {tr(
          "ダブルクリックで音にマーカーを置き、ドラッグで拍に合わせる(Alt でスナップ解除)。動かしたくない音にも置いて留める",
          "Double-click to pin a sound, then drag it onto the beat (Alt disables snap). Also pin the sounds that should stay put",
        )}</span
      >
      <button
        class="btn sm"
        disabled={!audio.warpClip.warp_markers?.length || audio.editingAudio !== null}
        onclick={() => audio.warpEdit && audio.editAudio(audio.warpEdit, { action: "clear_warp_markers" })}><Icon name="rotate-ccw" />{tr("ワープをすべて解除", "Clear all")}</button
      >
      <button class="btn sm" onclick={() => (audio.warpEdit = null)} title={tr("ワープ編集を終える(Esc)", "Finish warp editing (Esc)")}><Icon name="check" />{tr("終了", "Done")}</button>
    </div>
  {/if}

  {#if clipMenu}
    <ClipMenu
      {project}
      x={clipMenu.x}
      y={clipMenu.y}
      clip={sel.clipNow(clipMenu.clip.id) ?? clipMenu.clip}
      atLabel={barLabel(clipMenu.at)}
      selectedCount={sel.clips.size}
      detectingTempo={audio.detectingTempo !== null}
      separating={audio.separating !== null}
      matching={audio.matching !== null}
      editing={audio.editingAudio !== null}
      range={selectionStore.range}
      canBake={audio.hasActiveFx(clipMenu.clip.id)}
      onAction={menuAction}
      onEdit={(edit) => {
        const id = clipMenu!.clip.id;
        clipMenu = null;
        audio.editAudio(id, edit);
      }}
      onFadeCurve={(which, curve) => audio.setFadeCurve(clipMenu!.clip.id, which, curve)}
      onPitch={(id, st) => audio.setPitch(id, st)}
      onClose={() => (clipMenu = null)}
    />
  {/if}

  <TimelineTrackMenu
    {project}
    bind:menu={trackMenu}
    deleteCount={trackMenu && sel.tracks.has(trackMenu.trackId) ? sel.tracks.size : 1}
    onRename={(id) => (renaming = id)}
    onReorder={(id, to) => reorder.reorder(id, to)}
    onDelete={(t) => deleteTracks(sel.targetsOf(t))}
  />

  {#if addMenu}
    <AddTrackMenu x={addMenu.x} y={addMenu.y} onPick={addFromMenu} onClose={() => (addMenu = null)} />
  {/if}

  <div class="add-track-row">
    <button class="btn add-track" onclick={openAddMenu} title={tr("トラックを追加(MIDI・音声・バス・MIDI ファイル)", "Add track (MIDI, audio, bus, MIDI file)")}
      ><Icon name="plus" />{tr("トラックを追加", "Add track")}<Icon name="chevron-down" size={14} /></button
    >
  </div>
</div>

<style>
  .timeline {
    min-width: max-content;
    position: relative;
    /* フォーカスの枠は、スクロールする枠の側に出す(App の .focus-frame) */
    outline: none;
  }

  .playhead {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 1px;
    background: var(--accent);
    box-shadow: 0 0 4px var(--accent);
    z-index: 3;
    pointer-events: none;
  }

  .playhead.under-head {
    display: none;
  }

  .selection-overlay {
    position: absolute;
    top: 0;
    bottom: 0;
    background: color-mix(in srgb, var(--accent) 12%, transparent);
    border-left: 1px solid var(--accent-dim);
    border-right: 1px solid var(--accent-dim);
    z-index: 1;
    pointer-events: none;
  }

  .track-row {
    display: flex;
    border-bottom: 1px solid var(--border);
    height: var(--track-h, 72px);
  }

  /* 並べ替え: つかんだトラックは浮かせてポインターに付ける。ほかはすき間を空けるように滑る */
  .track-block {
    position: relative;
  }

  .track-block.sliding {
    transition: transform 0.16s ease;
  }

  .track-block.lifted {
    z-index: 6;
    box-shadow: 0 8px 24px var(--shade-55);
    opacity: 0.96;
  }

  .track-row .lane {
    position: relative;
    background: var(--grid) 0 0 / var(--grid-w) 100% no-repeat, var(--bg-lane);
  }

  /* 小節線をクリップの上にも薄く重ねる(クリップの中でも小節の区切りが分かる。押す操作は下へ素通し) */
  .track-row:not(.master-row) .lane::after {
    content: "";
    position: absolute;
    inset: 0;
    background: var(--grid) 0 0 / var(--grid-w) 100% no-repeat;
    pointer-events: none;
    z-index: 2;
  }

  .track-row.master-row .lane {
    background: var(--bg-lane);
  }

  .track-row.master-row {
    height: 56px;
    border-bottom: 2px solid var(--border-strong);
  }

  :global(body.resizing-w),
  :global(body.resizing-w *) {
    cursor: col-resize !important;
    user-select: none;
  }

  :global(body.resizing-h),
  :global(body.resizing-h *) {
    cursor: row-resize !important;
    user-select: none;
  }

  .track-row.alt .lane {
    background: var(--bg-lane-alt);
  }

  .track-row.reference .lane {
    background-image: repeating-linear-gradient(
      135deg,
      color-mix(in srgb, var(--reference) 6%, transparent) 0 6px,
      transparent 6px 14px
    );
  }

  .lane.drop-target {
    outline: 2px dashed var(--accent);
    outline-offset: -2px;
  }

  /* ワープ編集中の案内(画面の下) */
  .warp-bar {
    position: fixed;
    bottom: 28px;
    left: 50%;
    transform: translateX(-50%);
    z-index: 20;
    display: flex;
    align-items: center;
    gap: 10px;
    width: max-content;
    max-width: calc(100vw - 32px);
    padding: 6px 10px;
    border: 1px solid var(--warp-marker);
    border-radius: var(--r-md);
    background: var(--bg-panel);
    box-shadow: var(--shadow-pop);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }

  .warp-bar b {
    margin-right: 6px;
    color: var(--text);
  }

  .warp-bar .btn {
    flex: none;
  }

  .empty {
    padding: 40px;
    color: var(--text-dim);
  }

  .add-track-row {
    padding: 8px;
    position: sticky;
    left: 0;
    width: var(--head-w, 200px);
  }

  /* すべてのトラックのボタンの行(マスターの行の下、トラックの並びの一番上) */
  .all-tracks-row {
    display: flex;
    height: 28px;
    border-bottom: 1px solid var(--border);
  }

  .all-head {
    width: var(--head-w, 200px);
    flex-shrink: 0;
    padding: 0 6px 0 10px;
    background: var(--bg-panel);
    border-right: 1px solid var(--border);
    position: sticky;
    left: 0;
    z-index: 5;
    display: flex;
    align-items: center;
  }

  .all-lane {
    background: var(--bg-lane);
  }

  .add-track {
    width: 100%;
    background: none;
    border-style: dashed;
    color: var(--text-dim);
  }
</style>
