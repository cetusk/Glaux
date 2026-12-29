<script lang="ts">
  // ピアノロール: 1 つのクリップのノートの編集。ここは状態と、マウス・キー操作のつなぎ。
  // 中身は、描画 = pianoRollDraw、当たり判定など = pianoRollHit、編集のコマンド = noteCommands、キー操作 = rollKeyboard、
  // 拡大・スクロール = pianoRollViewport、楽器による違い = pianoRollInstrument、
  // 上の操作の帯 = PianoRollHeader、目盛り = PianoRollRuler、鍵盤 = PianoRollKeys、ベロシティ = VelocityLane
  import { onMount } from "svelte";
  import * as api from "./api";
  import DrumKit from "./DrumKit.svelte";
  import Fretboard from "./Fretboard.svelte";
  import PianoRollHeader from "./PianoRollHeader.svelte";
  import PianoRollKeys from "./PianoRollKeys.svelte";
  import PianoRollRuler from "./PianoRollRuler.svelte";
  import VelocityLane from "./VelocityLane.svelte";
  import { barAtTick, buildBars } from "./barMap";
  import { clashStore } from "./clash.svelte";
  import { drumName } from "./drumMap";
  import { EditQueue } from "./editQueue.svelte";
  import { harmonyStore } from "./harmony.svelte";
  import { plural, tr } from "./i18n.svelte";
  import * as notes from "./noteCommands";
  import { drawBase, drawOverlay, type RollDrag } from "./pianoRollDraw";
  import { clashAt, clashMarksOf, curveSample, curveTarget, lenOf, nearRightEdge, noteAt, notesInRect, otherNotes, stepNote } from "./pianoRollHit";
  import { RollInstrument } from "./pianoRollInstrument.svelte";
  import { KEY_W, noteName, simplifyCurve } from "./pianoRollOps";
  import { RollViewport } from "./pianoRollViewport.svelte";
  import { handleRollKey, resetTabLeaves } from "./rollKeyboard";
  import { noteClipboard, pianoRollStore, selectionStore } from "./selection.svelte";
  import { settings } from "./settings.svelte";
  import type { MidiClip, Note, Project, Track } from "./types";

  let {
    project,
    playheadTick = 0,
    playing = false,
    onSeek,
    pane = "main",
  }: {
    project: Project;
    playheadTick?: number;
    playing?: boolean;
    onSeek?: (tick: number) => void;
    /// "main" = 上ペイン(閉じると分割ごと閉じる)、"second" = 分割で開いた下ペイン
    pane?: "main" | "second";
  } = $props();

  /// このペインが表示しているクリップ
  const myFocus = $derived(pane === "main" ? pianoRollStore.focus : pianoRollStore.second);

  // ---- 対象クリップ(プロジェクト更新のたびに再導出 = AI の編集がライブ反映) ----

  const found = $derived.by((): { track: Track; clip: MidiClip } | null => {
    const focus = myFocus;
    if (!focus) return null;
    for (const track of project.tracks) {
      for (const clip of track.clips) {
        if (clip.id === focus.clipId && clip.kind === "midi") {
          return { track, clip };
        }
      }
    }
    return null;
  });

  // クリップが消えた(AI が削除した等)ら閉じる。作った直後は、画面の曲のデータが新しいクリップを取り込む前に
  // 開くことがあるので、「一度見つかったクリップが消えた」ときだけ閉じる(しばらく見つからなければ閉じる)。
  // 以前は、ダブルクリックでクリップを作ると、取り込む前の一瞬に「消えた」と見なして開いた直後に閉じることがあった
  let seenClip: string | null = null;
  $effect(() => {
    const id = myFocus?.clipId ?? null;
    if (!id) {
      seenClip = null;
      return;
    }
    if (found) {
      seenClip = id;
      return;
    }
    if (seenClip === id) {
      close();
      return;
    }
    const t = setTimeout(() => {
      if (myFocus?.clipId === id && !found) close();
    }, 3000);
    return () => clearTimeout(t);
  });

  function close() {
    if (pane === "main") {
      pianoRollStore.focus = null;
      pianoRollStore.second = null;
      pianoRollStore.active = "main";
    } else {
      pianoRollStore.second = null;
      pianoRollStore.active = "main";
    }
  }

  // ---- 分割(2 ペイン): 別クリップを下に開いてコピペ・見比べ ----

  /// 分割ペインに開ける MIDI クリップ(自分以外)
  const otherClips = $derived.by(() => {
    const out: { track: Track; clip: MidiClip }[] = [];
    for (const t of project.tracks) {
      for (const c of t.clips) {
        if (c.kind === "midi" && c.id !== myFocus?.clipId) out.push({ track: t, clip: c });
      }
    }
    return out;
  });

  function openSplit(clipId: string) {
    const hit = otherClips.find((o) => o.clip.id === clipId);
    if (!hit) return;
    pianoRollStore.second = {
      clipId: hit.clip.id,
      clipName: hit.clip.name,
      trackId: hit.track.id,
      trackName: hit.track.name,
      anchorTick: 0,
    };
    pianoRollStore.active = "second";
  }

  /// 上下のクリップを入れ替える
  function swapPanes() {
    const a = pianoRollStore.focus;
    const b = pianoRollStore.second;
    if (!a || !b) return;
    pianoRollStore.focus = b;
    pianoRollStore.second = a;
  }
  // ---- 見え方・楽器 ----

  const clip = $derived(found?.clip ?? null);
  const hasMarks = $derived((project.sections?.length ?? 0) > 0);

  const view = new RollViewport({
    get clip() {
      return clip;
    },
    get playheadTick() {
      return playheadTick;
    },
    get hasMarks() {
      return hasMarks;
    },
  });
  const inst = new RollInstrument({
    get project() {
      return project;
    },
    get track() {
      return found?.track ?? null;
    },
    get clip() {
      return clip;
    },
    get playheadTick() {
      return playheadTick;
    },
    get playing() {
      return playing;
    },
  });
  const isDrum = $derived(inst.isDrum);
  const queue = new EditQueue(() => project);

  // 曲の絶対小節列(拍子イベント考慮)のうち、このクリップに重なる部分
  const songBars = $derived.by(() => {
    if (!clip) return [];
    const end = clip.start + lenOf(clip);
    return buildBars(project, end, 1, 0).filter(
      (b) => b.tick + b.len > clip.start && b.tick < end,
    );
  });
  // ---- ほかのパートとぶつかり(glaux-core の clash と同じトラック = 聞こえている・ドラム以外) ----

  /// ほかのパートの音を薄く重ね、ぶつかる所に印を付ける
  let showOthers = $state(true);
  const others = $derived(clip && found && clashStore.view ? otherNotes(project, found.track.id, clip, clashStore.view.track_ids) : []);
  const clashMarks = $derived(clip && !isDrum ? clashMarksOf(clip, clashStore.view?.clashes ?? []) : []);

  /** 選んでいる小節の範囲のうち、このクリップに掛かる所(クリップの頭からの px) */
  const rangeBand = $derived.by(() => {
    const r = selectionStore.range;
    if (!r || !clip) return null;
    const a = Math.max(r.startTick, clip.start);
    const b = Math.min(r.endTick, clip.start + lenOf(clip));
    if (b <= a) return null;
    return { x: (a - clip.start) * view.pxPerTick, w: (b - a) * view.pxPerTick };
  });

  /// 挿入カーソル(クリックで固定。キット / フレット / Enter の打ち込み先。←/→ でスナップ移動)
  let insertTick = $state(0);
  /// Enter で打ち込む高さ([ / ]、未選択のときの ↑/↓ で動かす)と、その枠を出しているか
  let insertPitch = $state(60);
  let showPitch = $state(false);
  let showFret = $state(true);
  let showVel = $state(true);
  let drumHighlight = $state<number | null>(null);
  let snapTicks = $state(240); // 1/16(Alt を押しながらの操作はスナップなし)

  // ---- 選択・ドラッグ状態 ----

  let selected = $state<Set<string>>(new Set());
  /// Tab で選んだノート(次に移るときの起点)
  let cursorNote: string | null = null;
  let drag = $state<RollDrag | null>(null);

  // ピッチカーブの手描き(「〜 カーブ」モード)
  let curveMode = $state(false);
  /// 描いている途中の軌跡(ノート先頭からの tick, セント)
  let curveDraw = $state<{ noteId: string; pts: { t: number; c: number }[] } | null>(null);

  // 貼り付け位置・カーソル形状用のホバー位置(canvas の絶対座標基準で追跡)
  let hoverTick = $state(0);
  const hoverSnapTick = $derived(Math.max(0, Math.floor(hoverTick / snapTicks) * snapTicks));

  // 2 層 Canvas: base = グリッド + ノート(内容が変わったときだけ再描画)、
  // overlay = 再生ヘッド・カーソル・ドラッグゴースト(高頻度更新はこちらだけ)
  let canvasEl: HTMLCanvasElement | undefined = $state();
  let overlayEl: HTMLCanvasElement | undefined = $state();

  /** ノート層のポインタ位置(コンテンツ座標)。canvas は窓の位置に置いているので、その分を足す */
  const ex = (e: MouseEvent): number => e.offsetX + view.win.x;
  const ey = (e: MouseEvent): number => e.offsetY + view.win.y;

  // ---- 描画 ----

  /// 2 枚に共通の値
  const rollView = (c: MidiClip) => ({
    clip: c,
    win: view.win,
    contentW: view.contentW,
    contentH: view.contentH,
    pxPerTick: view.pxPerTick,
    rowH: view.rowH,
    snapTicks,
  });

  // 静的層: 内容・選択・ズーム・スナップが変わったときだけ(渡す値がそのまま依存になる)
  $effect(() => {
    void settings.accent;
    if (!canvasEl || !clip) return;
    drawBase(canvasEl, {
      ...rollView(clip),
      ppq: project.ppq,
      songBars,
      selected,
      scale: isDrum ? [] : (harmonyStore.view?.scale ?? []),
      highlight: drumHighlight,
      showOthers: showOthers && !isDrum,
      others,
      clashes: clashMarks,
    });
  });

  // 動的層: 高頻度更新(再生ヘッド・カーソル・ドラッグ)はこちらだけ再描画
  $effect(() => {
    void settings.accent;
    if (overlayEl && clip) {
      drawOverlay(overlayEl, {
        ...rollView(clip),
        drag,
        curve: curveDraw,
        insertTick,
        insertPitch: showPitch ? insertPitch : null,
        hoverTick: hoverSnapTick,
        playheadTick,
      });
    }
    view.followPlayhead();
  });

  // 開いたときにノートのある高さへスクロール
  $effect(() => {
    const focus = myFocus;
    if (!focus) return;
    const anchor = focus.anchorTick ?? 0;
    view.showClip(anchor).then(() => {
      if (!clip) return;
      insertTick = notes.clampPos(clip, snapFloor(anchor));
      const pitches = clip.notes.map((n) => n.pitch).sort((a, b) => a - b);
      insertPitch = pitches[pitches.length >> 1] ?? (isDrum ? 36 : 60);
      // すぐキーで操作できるように、ノートの欄へ(ほかの部品で入力中なら奪わない)
      const at = document.activeElement;
      if (pianoRollStore.active === pane && (!at || at === document.body || at.classList.contains("timeline"))) {
        overlayEl?.focus({ preventScroll: true });
        // 枠は、タイムラインからキーで開いたときだけ
        kbdFocus = at?.classList.contains("kbd-focus") ?? false;
      }
    });
  });

  // ---- 編集 ----

  function snapFloor(t: number, free = false): number {
    return free ? Math.floor(t) : Math.floor(t / snapTicks) * snapTicks;
  }
  /** ドラッグの刻み: Alt を押していればスナップなし(1 tick) */
  const gridOf = (e: { altKey: boolean }) => (e.altKey ? 1 : snapTicks);

  function preview(pitch: number) {
    const trackId = found?.track.id;
    if (trackId) api.previewNote(trackId, pitch).catch(() => {});
  }

  // ポルタメントの滑る時間(選択中のポルタメントのノートだけ)
  const selectedPorta = $derived(
    (clip?.notes ?? []).filter((n) => selected.has(n.id) && n.articulation === "portamento"),
  );
  // 選んだ音がみな同じなら、その値(個別指定なしは "0" = トラックの設定)。ばらばらなら ""
  const glideValue = $derived.by(() => {
    const vals = new Set(selectedPorta.map((n) => String(n.glide_ms ?? 0)));
    return vals.size === 1 ? [...vals][0] : "";
  });
  function setNoteGlide(value: string) {
    if (clip && value && selectedPorta.length > 0) notes.setGlide(clip, selectedPorta, Number(value));
  }

  // クオンタイズ・スウィング(選択中のノート、無ければクリップ全体)
  let swingGrid = $state(480);
  let swingMsg = $state<string | null>(null);

  function quantize(strength: number) {
    if (!clip || notes.quantizeNotes(clip, selected, snapTicks, strength)) return;
    swingMsg = tr("もう格子にそろっています", "Already on the grid");
    setTimeout(() => (swingMsg = null), 3000);
  }

  async function applySwing(value: string) {
    if (!clip || !value) return;
    const swing = Number(value);
    const ids = selected.size > 0 ? [...selected] : null;
    try {
      const r = await api.swingClip(clip.id, ids, swingGrid, swing);
      swingMsg =
        r.changed > 0
          ? tr(`${r.changed} ノートを動かしました(Ctrl+Z で戻せます)`, `Moved ${plural(r.changed, "note")} (Ctrl+Z to undo)`)
          : tr("動かすノート(裏拍の音)がありません", "No notes to move (no off-beat notes)");
    } catch (e) {
      swingMsg = String(e);
    }
    setTimeout(() => (swingMsg = null), 3000);
  }

  // ---- マウス ----

  function onPointerDown(e: PointerEvent) {
    if (e.button === 2) return; // 右クリックは contextmenu で処理
    if (!clip) return;
    kbdFocus = false;
    showPitch = false;
    const x = ex(e);
    const y = ey(e);
    if (curveMode) {
      const n = curveTarget(clip.notes, selected, view, x, y);
      if (!n) return;
      (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
      selected = new Set([n.id]);
      curveDraw = { noteId: n.id, pts: [curveSample(n, view, x, y)] };
      return;
    }
    const hit = noteAt(clip.notes, view, x, y);
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    if (!hit) {
      drag = { mode: "select", x0: x, y0: y, x1: x, y1: y };
      return;
    }
    if (e.shiftKey) {
      const next = new Set(selected);
      if (next.has(hit.id)) next.delete(hit.id);
      else next.add(hit.id);
      selected = next;
      return;
    }
    if (!selected.has(hit.id)) selected = new Set([hit.id]);
    // 選択中のノートなら、選択全体をまとめて動かす・伸び縮みさせる
    const ids = [...selected];
    const startTick = x / view.pxPerTick;
    if (nearRightEdge(hit, view, x)) {
      drag = { mode: "resize", ids, startTick, dt: 0 };
    } else {
      drag = { mode: "move", startTick, startPitch: 127 - Math.floor(y / view.rowH), basePitch: hit.pitch, dt: 0, dp: 0, ids };
      preview(hit.pitch);
    }
  }

  function updateHover(e: PointerEvent) {
    if (!canvasEl) return;
    const rect = canvasEl.getBoundingClientRect();
    hoverTick = Math.max(0, (e.clientX - rect.left + view.win.x) / view.pxPerTick);
  }

  function onPointerMove(e: PointerEvent) {
    const x = ex(e);
    const y = ey(e);
    if (curveDraw) {
      const n = clip?.notes.find((m) => m.id === curveDraw!.noteId);
      if (n) curveDraw = { ...curveDraw, pts: [...curveDraw.pts, curveSample(n, view, x, y)] };
      return;
    }
    updateHover(e);
    if (!drag) {
      // ぶつかりの印の上なら、何とぶつかるか・どう直すかを吹き出しに
      const tip = showOthers ? clashAt(clashMarks, view, x, y) : null;
      const el = e.currentTarget as HTMLElement;
      if (tip) el.title = tip;
      else if (el.title) el.removeAttribute("title");
      // カーソル形状
      const hit = clip ? noteAt(clip.notes, view, x, y) : null;
      el.style.cursor = hit ? (nearRightEdge(hit, view, x) ? "ew-resize" : "move") : "default";
      return;
    }
    if (drag.mode === "select") {
      drag = { ...drag, x1: x, y1: y };
      return;
    }
    const dt = Math.round((x / view.pxPerTick - drag.startTick) / gridOf(e)) * gridOf(e);
    if (drag.mode === "resize") {
      drag = { ...drag, dt };
      return;
    }
    const dp = 127 - Math.floor(y / view.rowH) - drag.startPitch;
    if (dp !== drag.dp) preview(Math.max(0, Math.min(127, drag.basePitch + dp)));
    drag = { ...drag, dt, dp };
  }

  function onPointerUp() {
    if (curveDraw) {
      const d = curveDraw;
      curveDraw = null;
      if (clip) notes.setCurve(clip, d.noteId, simplifyCurve(d.pts));
      return;
    }
    const d = drag;
    drag = null;
    if (!d || !clip) return;
    if (d.mode === "move") {
      if (d.dt !== 0 || d.dp !== 0) notes.moveNotes(clip, new Set(d.ids), d.dt, d.dp);
    } else if (d.mode === "resize") {
      if (d.dt !== 0) notes.resizeNotes(clip, new Set(d.ids), d.dt);
    } else if (Math.abs(d.x1 - d.x0) < 3 && Math.abs(d.y1 - d.y0) < 3) {
      // ただのクリック = 選択解除 + 挿入カーソルをここに固定
      selected = new Set();
      insertTick = notes.clampPos(clip, snapFloor(d.x0 / view.pxPerTick));
    } else {
      selected = notesInRect(clip.notes, view, d);
      announceCount();
    }
  }

  /// ノートを 1 つ入れて選び、試聴する
  function enterNote(c: MidiClip, pos: number, dur: number, pitch: number, label: string) {
    preview(pitch);
    selected = new Set([notes.addNote(c, { pos, dur: Math.min(dur, lenOf(c) - pos), pitch }, label)]);
  }

  function onDblClick(e: MouseEvent) {
    if (curveMode || !clip || noteAt(clip.notes, view, ex(e), ey(e))) return;
    const pos = notes.clampPos(clip, snapFloor(ex(e) / view.pxPerTick, e.altKey));
    const pitch = Math.max(0, Math.min(127, 127 - Math.floor(ey(e) / view.rowH)));
    enterNote(clip, pos, snapTicks, pitch, notes.addLabel(pitch));
  }

  function onContextMenu(e: MouseEvent) {
    e.preventDefault();
    if (!clip) return;
    if (curveMode) {
      // カーブモードの右クリック: そのノートのカーブを消す
      const n = curveTarget(clip.notes, selected, view, ex(e), ey(e));
      if (n && n.pitch_curve && n.pitch_curve.length > 0) notes.setCurve(clip, n.id, []);
      return;
    }
    const hit = noteAt(clip.notes, view, ex(e), ey(e));
    if (hit) deleteNotes(selected.has(hit.id) ? [...selected] : [hit.id]);
  }

  function deleteNotes(ids: string[]) {
    if (!clip || ids.length === 0) return;
    selected = new Set();
    notes.removeNotes(clip, ids);
    live = tr(`ノート ${ids.length} 個を削除`, `Deleted ${plural(ids.length, "note")}`);
  }

  // クリップボードは全ペイン・全クリップで共有(分割ペイン間のコピペ)
  function copySelection(cut: boolean) {
    const list = (clip?.notes ?? []).filter((n) => selected.has(n.id));
    if (list.length === 0) return;
    noteClipboard.items = notes.copyNotes(list);
    if (cut) deleteNotes(list.map((n) => n.id));
  }

  function paste() {
    if (!clip || noteClipboard.items.length === 0) return;
    preview(noteClipboard.items[0].pitch);
    selected = new Set(notes.pasteNotes(clip, noteClipboard.items, hoverSnapTick));
    announceCount();
  }

  /// キット図のパーツをクリック → 挿入カーソル位置に打ち込み + 行を表示
  function hitDrum(pitch: number) {
    if (!clip) return;
    drumHighlight = pitch;
    view.revealPitch(pitch);
    const name = drumName(pitch)?.name ?? inst.kitPads.find((p) => p.pitch === pitch)?.name ?? pitch;
    enterNote(clip, notes.clampPos(clip, insertTick), Math.max(snapTicks / 2, 120), pitch, tr(`ドラムを打ち込み(${name})`, `Enter drum hit (${name})`));
  }

  /// フレット盤のクリック → 挿入カーソル位置に打ち込み(スナップ長)
  function hitFret(pitch: number) {
    if (!clip) return;
    drumHighlight = pitch;
    view.revealPitch(pitch);
    enterNote(clip, notes.clampPos(clip, insertTick), snapTicks, pitch, notes.enterLabel(pitch));
  }

  // ---- キー操作(rollKeyboard)と読み上げ ----

  /// 読み上げに伝える文(画面には出さない)
  let live = $state("");
  /// キーボードでノートの欄にフォーカスしているか(枠を出す。クリックした後のキー操作では出さない)
  let kbdFocus = $state(false);

  const pitchText = (pitch: number) => (isDrum && drumName(pitch)?.name) || noteName(pitch);

  /// クリップの頭からの tick → 曲の「小節:拍」(拍は拍子の分母の音符)
  function posText(rel: number): string {
    if (!clip || songBars.length === 0) return "";
    const abs = clip.start + rel;
    const b = barAtTick(songBars, abs);
    return `${b.index + 1}:${Math.floor((abs - b.tick) / ((project.ppq * 4) / b.den)) + 1}`;
  }

  function noteText(n: Note): string {
    const beats = Number((n.dur / project.ppq).toFixed(2));
    return tr(`${pitchText(n.pitch)} 小節 ${posText(n.pos)} 長さ ${beats} 拍`, `${pitchText(n.pitch)}, bar ${posText(n.pos)}, ${plural(beats, "beat")}`);
  }

  function announceCount() {
    live = selected.size > 0 ? tr(`ノート ${selected.size} 個を選択`, `${plural(selected.size, "note")} selected`) : tr("選択なし", "Nothing selected");
  }

  function stepSelection(dir: 1 | -1): boolean {
    if (!clip) return false;
    // 起点: 前に Tab で選んだノート。選び直していれば、選択の中の(進む向きで)端のノート
    const picked = clip.notes.filter((n) => selected.has(n.id));
    const from = picked.find((n) => n.id === cursorNote) ?? (dir > 0 ? picked[picked.length - 1] : picked[0]);
    const n = stepNote(clip.notes, from?.id ?? null, dir);
    if (!n) return false;
    selected = new Set([n.id]);
    cursorNote = n.id;
    insertPitch = n.pitch;
    kbdFocus = true;
    preview(n.pitch);
    view.revealTick(n.pos);
    view.revealPitch(n.pitch);
    live = noteText(n);
    return true;
  }

  /// 選んだノートの編集を、続けて押しても古い値から計算しないよう 1 回ずつ曲に入ってから次へ進める
  /// (押しっぱなしは、追いつかない分を捨てる)。`edit` が null を返したら `refused` を読み上げる
  function editSelected(repeat: boolean, edit: (c: MidiClip) => Promise<void> | null, refused: string) {
    if (repeat && queue.pending > 0) return;
    queue.run(async () => {
      const before = project;
      const done = clip && edit(clip);
      if (!done) {
        live = refused;
        return;
      }
      await queue.andRefresh(() => done, before);
      const list = (clip?.notes ?? []).filter((n) => selected.has(n.id));
      if (list.length === 0) return;
      view.revealTick(list[0].pos);
      view.revealPitch(list[0].pitch);
      live =
        list.length === 1
          ? noteText(list[0])
          : tr(`ノート ${list.length} 個。先頭は ${noteText(list[0])}`, `${plural(list.length, "note")}, first: ${noteText(list[0])}`);
    });
  }

  function movePitch(dp: number) {
    insertPitch = Math.max(0, Math.min(127, insertPitch + dp));
    showPitch = true;
    preview(insertPitch);
    view.revealPitch(insertPitch);
    live = tr(`打ち込む高さ ${pitchText(insertPitch)}`, `Entry pitch ${pitchText(insertPitch)}`);
  }

  function moveInsert(dt: number) {
    if (!clip) return;
    insertTick = notes.clampPos(clip, insertTick + dt);
    view.revealTick(insertTick);
    live = tr(`挿入カーソル 小節 ${posText(insertTick)}`, `Insert cursor at bar ${posText(insertTick)}`);
  }

  /// 挿入カーソルの所に、今の高さの音をスナップの長さで入れる
  function insertAtCursor() {
    // 位置と高さは押したときの値で(待っている間にカーソルを動かしても変わらないように)
    const at = insertTick;
    const pitch = insertPitch;
    const dur = snapTicks;
    showPitch = true;
    queue.run(async () => {
      if (!clip) return;
      const pos = notes.clampPos(clip, at);
      view.revealTick(pos);
      view.revealPitch(pitch);
      // 同じ所・同じ高さに二重に置かない
      const same = clip.notes.find((n) => n.pos === pos && n.pitch === pitch);
      if (same) {
        selected = new Set([same.id]);
        live = tr(`もうあります: ${noteText(same)}`, `Already there: ${noteText(same)}`);
        return;
      }
      const c = clip;
      await queue.andRefresh(async () => enterNote(c, pos, dur, pitch, notes.enterLabel(pitch)));
      live = tr(`追加: ${pitchText(pitch)} 小節 ${posText(pos)}`, `Added: ${pitchText(pitch)}, bar ${posText(pos)}`);
    });
  }

  /// Esc: 描いている途中・カーブモード・ドラッグ・選択・画面の順に、1 つずつやめる
  function escape() {
    if (curveDraw) curveDraw = null;
    else if (curveMode) curveMode = false;
    else if (drag) drag = null;
    else if (selected.size > 0) {
      selected = new Set();
      live = tr("選択を外しました。Tab で次の部品へ、Esc で閉じます", "Selection cleared. Tab leaves, Esc closes");
    } else close();
  }

  onMount(() => {
    const onKey = (e: KeyboardEvent) => {
      // 分割時はアクティブなペイン(最後に触った方)だけがキーを受ける
      if (!myFocus || pianoRollStore.active !== pane) return;
      handleRollKey(e, {
        surface: overlayEl,
        hasSelection: selected.size > 0,
        snapTicks,
        availableArts: inst.availableArts,
        copy: copySelection,
        paste,
        selectAll: () => {
          selected = new Set((clip?.notes ?? []).map((n) => n.id));
          announceCount();
        },
        step: stepSelection,
        nudge: (dt, dp, repeat) =>
          editSelected(repeat, (c) => notes.nudgeNotes(c, selected, dt, dp), tr("これ以上動かせません", "Can't move any further")),
        stretch: (dt, repeat) =>
          editSelected(
            repeat,
            (c) => notes.stretchNotes(c, selected, dt),
            dt < 0 ? tr("これ以上短くできません", "Can't make it any shorter") : tr("これ以上長くできません", "Can't make it any longer"),
          ),
        movePitch,
        moveInsert,
        insert: insertAtCursor,
        articulation: (art) => clip && notes.toggleArticulation(clip, selected, art),
        lock: () => clip && notes.toggleLock(clip, selected),
        quantize,
        remove: () => deleteNotes([...selected]),
        escape,
      });
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });
</script>

{#if found}
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div
    class="overlay"
    class:inactive={pianoRollStore.second !== null && pianoRollStore.active !== pane}
    onpointerdowncapture={() => (pianoRollStore.active = pane)}
    onfocusin={() => (pianoRollStore.active = pane)}
  >
    <PianoRollHeader
      {project}
      clip={found.clip}
      track={found.track}
      {pane}
      {isDrum}
      isFrettable={inst.isFrettable}
      {otherClips}
      availableArts={inst.availableArts}
      fretTuning={inst.fretTuning}
      {swingMsg}
      portaCount={selectedPorta.length}
      {glideValue}
      bind:showVel
      bind:showOthers
      bind:showKit={inst.showKit}
      bind:showFret
      bind:curveMode
      bind:snapTicks
      bind:swingGrid
      onTuning={(t) => (inst.fretTuningOverride = t)}
      onOpenSplit={openSplit}
      onSwap={swapPanes}
      onQuantize={quantize}
      onSwing={applySwing}
      onGlide={setNoteGlide}
      onClose={close}
    />

    {#if isDrum && inst.showKit}
      <DrumKit highlight={drumHighlight} active={inst.activePitches} pads={inst.kitPads} onHit={hitDrum} />
    {/if}
    {#if inst.isFrettable && showFret}
      <Fretboard highlight={drumHighlight} onHit={hitFret} tuning={inst.fretTuning} />
    {/if}

    <p id="roll-keys-{pane}" class="sr-only">
      {tr(
        "Tab と Shift+Tab でノートを選ぶ。上下で移調、Alt+左右で移動、Alt+Shift+左右で長さ、Delete で削除。打ち込みは、左右で挿入カーソル、[ と ] で高さを決めて Enter。Esc で選択を外し、そのあと Tab で次の部品へ移る",
        "Tab and Shift+Tab select notes. Up/Down transposes, Alt+Left/Right moves, Alt+Shift+Left/Right changes length, Delete removes. To enter notes, move the insert cursor with Left/Right, set the pitch with [ and ], then press Enter. Esc clears the selection; then Tab leaves",
      )}
    </p>
    <div class="sr-only" aria-live="polite">{live}</div>

    <div class="body-wrap">
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div class="body" bind:this={view.scroller} onpointermove={updateHover}>
        <!-- Flex 行構成: grid アイテムの sticky は自分のグリッド領域内でしか
             動けず無効化されるため、行(上固定)+ 列(左固定)で組む -->
        <div class="grid" style="width:{KEY_W + view.contentW}px">
          <div class="top-row" style="height:{view.topH}px">
            <div class="corner" style="width:{KEY_W}px"></div>
            <PianoRollRuler
              {project}
              clip={found.clip}
              {songBars}
              pxPerTick={view.pxPerTick}
              contentW={view.contentW}
              {hasMarks}
              {rangeBand}
              scroller={view.scroller}
              {onSeek}
            />
          </div>
          <div class="content-row">
            <PianoRollKeys {isDrum} rowH={view.rowH} contentH={view.contentH} />
            <div class="stack" style="width:{view.contentW}px;height:{view.contentH}px">
              {#if rangeBand}<div class="grid-band" style="left:{rangeBand.x}px;width:{rangeBand.w}px"></div>{/if}
              <canvas
                class="win-layer"
                bind:this={canvasEl}
                style="left:{view.win.x}px;top:{view.win.y}px;width:{view.win.w}px;height:{view.win.h}px"
              ></canvas>
              <!-- クラス名を .overlay(パネルのルート)と絶対に被せないこと:
                   被るとルート用の z-index:5 + 不透明背景がこの canvas に当たり、
                   グリッド・ノート・鍵盤が全部この canvas の下に隠れる(過去の実バグ)。
                   キー操作の受け皿でもある(role="application" = 矢印・Tab・Enter を自分で扱う部品) -->
              <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_interactive_element_to_noninteractive_role -->
              <canvas
                class="note-layer"
                class:curve-mode={curveMode}
                role="application"
                tabindex="0"
                aria-label={tr(`ノートの編集: ${found.clip.name}`, `Note editor: ${found.clip.name}`)}
                aria-describedby="roll-keys-{pane}"
                bind:this={overlayEl}
                style="left:{view.win.x}px;top:{view.win.y}px;width:{view.win.w}px;height:{view.win.h}px"
                onfocus={(e) => (kbdFocus = e.currentTarget.matches(":focus-visible"))}
                onblur={() => {
                  kbdFocus = false;
                  resetTabLeaves();
                }}
                onpointerdown={onPointerDown}
                onpointermove={onPointerMove}
                onpointerup={onPointerUp}
                ondblclick={onDblClick}
                oncontextmenu={onContextMenu}
              ></canvas>
            </div>
          </div>
          {#if showVel && clip}
            <VelocityLane {clip} {songBars} pxPerTick={view.pxPerTick} contentW={view.contentW} win={view.win} keyW={KEY_W} bind:selected />
          {/if}
        </div>
      </div>
      {#if kbdFocus}<div class="focus-frame"></div>{/if}
    </div>
  </div>
{/if}

<style>
  .overlay {
    position: absolute;
    inset: 0;
    z-index: 5;
    background: var(--bg);
    display: flex;
    flex-direction: column;
  }

  .body-wrap {
    position: relative;
    flex: 1;
    min-height: 0;
    display: flex;
  }

  .body {
    flex: 1;
    min-width: 0;
    overflow: auto;
  }

  /* ノートの欄にキーボードでフォーカスしたときの枠(スクロールする中身に出すと、端が隠れて見えない) */
  .focus-frame {
    position: absolute;
    inset: 0;
    z-index: 5;
    border: 2px solid var(--accent);
    pointer-events: none;
  }

  /* 選んでいる小節の範囲(タイムラインの選択と同じ。チャットの指示の対象・ループ・書き出しの範囲) */
  .grid-band {
    position: absolute;
    top: 0;
    bottom: 0;
    background: color-mix(in srgb, var(--accent) 12%, transparent);
    border-left: 1px solid var(--accent-dim);
    border-right: 1px solid var(--accent-dim);
    pointer-events: none;
    z-index: 3;
  }

  .note-layer {
    outline: none;
  }

  .top-row {
    display: flex;
    position: sticky;
    top: 0;
    z-index: 3;
  }

  .content-row {
    display: flex;
  }

  .corner {
    position: sticky;
    left: 0;
    z-index: 4;
    flex-shrink: 0;
    background: var(--bg-panel);
    border-right: 1px solid var(--border);
    border-bottom: 1px solid var(--border);
  }

  .stack {
    position: relative;
    flex-shrink: 0;
  }

  .note-layer.curve-mode {
    cursor: crosshair;
  }

  canvas {
    display: block;
    touch-action: none;
  }

  /* canvas は窓(見えている範囲 + 余白)の大きさで、その位置に置く */
  canvas.note-layer,
  canvas.win-layer {
    position: absolute;
  }
</style>
