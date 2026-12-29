// 音声クリップの操作: 音の設定(音程・逆再生・ノーマライズ・フェード・品質)、波形の編集、ワープ、テンポ追従、
// 譜起こし・パート分け・似た音づくり。どれもクリップ全体を置き換えるので、続けて押しても前の変更を古い値で消さないよう、
// EditQueue で 1 つずつ順に行う
import { untrack } from "svelte";
import * as api from "./api";
import type { AudioClipEdit } from "./api";
import type { EditQueue } from "./editQueue.svelte";
import { effectiveLinks, soundingSet } from "./fx";
import { tr } from "./i18n.svelte";
import { pianoRollStore } from "./selection.svelte";
import { bpmAt, semitoneText } from "./timelineOps";
import type { TimelineSelection } from "./timelineSelection.svelte";
import { showError, showToast } from "./toast.svelte";
import type { AudioClip, Clip, FadeCurve, Project, Track, WarpMarker } from "./types";

/// ノーマライズの目標(dBFS)
const NORMALIZE_DB = -1;

export class AudioClipOps {
  private getProject: () => Project;
  private sel: TimelineSelection;
  private queue: EditQueue;

  constructor(getProject: () => Project, sel: TimelineSelection, queue: EditQueue) {
    this.getProject = getProject;
    this.sel = sel;
    this.queue = queue;
    // 編集が曲に入ったら、ドラッグ中の値を消す
    $effect(() => {
      void getProject();
      untrack(() => {
        this.gainLive = null;
        this.warpLive = null;
      });
    });
    // クリップが消えた・ほかを選んだらワープ編集をやめる
    $effect(() => {
      if (this.warpEdit && (!this.warpClip || !sel.clips.has(this.warpEdit))) this.warpEdit = null;
    });
  }

  private get project() {
    return this.getProject();
  }

  /// 音量のつまみをドラッグしている間の音量(波形の高さに映す。編集が曲に入ったら消す)
  gainLive = $state<{ id: string; db: number } | null>(null);

  /// 音声クリップを譜起こしして MIDI クリップにし、ピアノロールで開く
  /// (melody = 単旋律、poly = 和音)
  transcribing = $state<string | null>(null);
  async transcribe(track: Track, clip: Clip, mode: "melody" | "poly" = "melody") {
    if (this.transcribing) return;
    this.transcribing = clip.id;
    try {
      const r = await api.transcribeClip(clip.id, null, 240, mode);
      pianoRollStore.focus = {
        clipId: r.clip_id,
        clipName: `${clip.name} (MIDI)`,
        trackId: r.track_id,
        trackName: r.created_track ? `${track.name} MIDI` : track.name,
        anchorTick: 0,
      };
    } catch (e) {
      showError(tr("譜起こしできませんでした", "Couldn't transcribe"), e);
    } finally {
      this.transcribing = null;
    }
  }

  /// 音声クリップをパートに分離する(時間がかかるのでクリップに「分離中…」を出す)
  separating = $state<string | null>(null);
  async separate(clip: Clip, method: "builtin" | "demucs") {
    if (this.separating || clip.kind !== "audio") return;
    this.separating = clip.id;
    try {
      await api.separateClip(clip.id, method);
    } catch (e) {
      showError(tr("パートに分けられませんでした", "Couldn't separate into parts"), e);
    } finally {
      this.separating = null;
    }
  }

  // ---- ワープ編集(タイミング補正) ----

  /// ワープ編集中のクリップ
  warpEdit = $state<string | null>(null);
  /// マーカーをドラッグしている間の位置(波形に映す。編集が曲に入ったら消す)
  warpLive = $state<{ id: string; markers: WarpMarker[] } | null>(null);
  warpClip = $derived.by(() => {
    const c = this.warpEdit ? this.sel.clipNow(this.warpEdit) : undefined;
    return c?.kind === "audio" ? c : null;
  });

  commitWarp(id: string, warp_markers: WarpMarker[], label: string) {
    this.queue.run(async () => {
      try {
        const clip = this.sel.clipNow(id);
        if (clip?.kind === "audio") await this.patchAudio([{ clip, patch: { warp_markers } }], label);
      } finally {
        if (this.warpLive?.id === id) this.warpLive = null;
      }
    });
  }

  /// スペクトル編集を開いているクリップ
  spectralFor = $state<string | null>(null);
  spectralClip = $derived.by(() => {
    const c = this.spectralFor ? this.sel.clipNow(this.spectralFor) : undefined;
    return c?.kind === "audio" ? c : null;
  });
  /// 操作の対象の音声クリップ: `id` が選択の中なら選んだ音声クリップ全部、そうでなければそのクリップだけ
  audioTargets(id: string): AudioClip[] {
    const ids = this.sel.clips.has(id) ? this.sel.clips : new Set([id]);
    return this.sel.allClips().flatMap(({ clip }) => (clip.kind === "audio" && ids.has(clip.id) ? [clip] : []));
  }

  /// 音声クリップの設定を 1 回の編集で変え、変わった曲が画面に届くまで待つ
  async patchAudio(patches: { clip: AudioClip; patch: Partial<AudioClip> }[], label: string) {
    if (patches.length === 0) return;
    await this.queue.andRefresh(() =>
      api.applyEdit(
        patches.map(({ clip, patch }) => ({ op: "replace_clip", id: clip.id, clip: { ...clip, ...patch } })),
        label,
      ),
    );
  }

  private clipsText = (list: AudioClip[]) =>
    list.length === 1 ? list[0].name : tr(`音声クリップ ${list.length} 個`, `${list.length} audio clips`);

  setPitch(id: string, semitones: number) {
    this.queue.run(async () => {
      const list = this.audioTargets(id).filter((c) => (c.pitch_semitones ?? 0) !== semitones);
      if (list.length === 0) return;
      const label =
        semitones === 0
          ? tr(`${this.clipsText(list)} の音程を元に戻す`, `Reset the pitch of ${this.clipsText(list)}`)
          : tr(`${this.clipsText(list)} の音程を ${semitoneText(semitones)} 半音に`, `Shift the pitch of ${this.clipsText(list)} to ${semitoneText(semitones)} st`);
      await this.patchAudio(list.map((clip) => ({ clip, patch: { pitch_semitones: semitones } })), label);
    });
  }

  toggleReverse(id: string) {
    this.queue.run(async () => {
      const clip = this.sel.clipNow(id);
      if (clip?.kind !== "audio") return;
      const reverse = !clip.reverse;
      const list = this.audioTargets(id).filter((c) => (c.reverse ?? false) !== reverse);
      await this.patchAudio(
        list.map((c) => ({ clip: c, patch: { reverse } })),
        reverse ? tr(`${this.clipsText(list)} を逆再生にする`, `Reverse ${this.clipsText(list)}`) : tr(`${this.clipsText(list)} の逆再生を解除`, `Stop reversing ${this.clipsText(list)}`),
      );
    });
  }

  /// 伸縮・音程変更の品質(標準 ⇔ 高品質)
  toggleQuality(id: string) {
    this.queue.run(async () => {
      const clip = this.sel.clipNow(id);
      if (clip?.kind !== "audio") return;
      const stretch_quality = clip.stretch_quality === "hq" ? "standard" : "hq";
      const list = this.audioTargets(id).filter((c) => (c.stretch_quality ?? "standard") !== stretch_quality);
      await this.patchAudio(
        list.map((c) => ({ clip: c, patch: { stretch_quality } })),
        stretch_quality === "hq"
          ? tr(`${this.clipsText(list)} の伸縮を高品質にする`, `Use high-quality stretch for ${this.clipsText(list)}`)
          : tr(`${this.clipsText(list)} の伸縮を標準に戻す`, `Use standard stretch for ${this.clipsText(list)}`),
      );
    });
  }

  setFadeCurve(id: string, which: "in" | "out", curve: FadeCurve) {
    this.queue.run(async () => {
      const key = which === "in" ? "fade_in_curve" : "fade_out_curve";
      const list = this.audioTargets(id).filter((c) => (c[key] ?? "linear") !== curve);
      await this.patchAudio(
        list.map((c) => ({ clip: c, patch: { [key]: curve } })),
        which === "in"
          ? tr(`${this.clipsText(list)} のフェードインの曲線を変える`, `Change the fade-in curve of ${this.clipsText(list)}`)
          : tr(`${this.clipsText(list)} のフェードアウトの曲線を変える`, `Change the fade-out curve of ${this.clipsText(list)}`),
      );
    });
  }

  /// 波形を編集しているクリップ(頭の無音・区間・焼き込み)
  editingAudio = $state<{ ids: string[]; bake: boolean } | null>(null);

  editAudio(id: string, edit: AudioClipEdit) {
    if (this.editingAudio) return;
    const ids = this.audioTargets(id).map((c) => c.id);
    if (ids.length === 0) return;
    this.editingAudio = { ids, bake: edit.action === "bake_effects" };
    this.queue.run(async () => {
      try {
        const r = await this.queue.andRefresh(() => api.editAudioClip(ids, edit));
        if (r.new_tracks.length > 0) {
          showToast("ok", tr("焼き込んだクリップを、エフェクトの無い新しいトラックへ移しました(元のトラックのほかのクリップはそのまま)", "Moved the baked clip to a new track without effects (other clips stay as they were)"));
        } else if (r.bypassed.length > 0) {
          showToast("ok", tr("焼き込んだので、トラックのエフェクトは切りました(二重に掛からないように)", "Baked. The track's effects are now off so they aren't applied twice"));
        }
      } catch (e) {
        showError(tr("音声クリップを編集できませんでした", "Couldn't edit the audio clip"), e);
      } finally {
        this.editingAudio = null;
      }
    });
  }

  /// そのクリップのトラックに、効いているエフェクトがあるか
  hasActiveFx(clipId: string): boolean {
    const t = this.project.tracks.find((t) => t.clips.some((c) => c.id === clipId));
    if (!t) return false;
    const on = soundingSet(effectiveLinks(t.effects, t.fx_links));
    return t.effects.some((e) => !e.bypass && !e.parked && on.has(e.id));
  }

  /// ピークを測っているクリップ
  normalizing = $state<string | null>(null);

  normalizeClips(id: string) {
    this.queue.run(async () => {
      const patches: { clip: AudioClip; patch: Partial<AudioClip> }[] = [];
      const list = this.audioTargets(id);
      try {
        for (const clip of list) {
          this.normalizing = clip.id;
          try {
            const gain_db = await api.clipNormalizeGain(clip.id, NORMALIZE_DB);
            if (gain_db !== (clip.gain_db ?? 0)) patches.push({ clip, patch: { gain_db } });
          } catch (e) {
            showError(tr(`${clip.name} の音量を揃えられませんでした`, `Couldn't normalize ${clip.name}`), e);
          }
        }
      } finally {
        this.normalizing = null;
      }
      const done = patches.map((p) => p.clip);
      await this.patchAudio(
        patches,
        tr(`${this.clipsText(done)} の音量を揃える(ピーク ${NORMALIZE_DB} dB)`, `Normalize ${this.clipsText(done)} (peak ${NORMALIZE_DB} dB)`),
      );
    });
  }

  /// 音声クリップのテンポ追従。ON のときは今のテンポ(クリップ先頭)で録った素材として扱う
  setFollow(targets: Clip[], on: boolean) {
    const cmds = targets
      .filter((c) => c.kind === "audio")
      .map((c) => ({
        op: "set_clip_stretch",
        id: c.id,
        stretch: on ? { mode: "follow", original_bpm: bpmAt(this.project, c.start) } : { mode: "none" },
      }));
    if (cmds.length === 0) return;
    const label = on
      ? tr(
          `${cmds.length === 1 ? targets[0].name : `音声クリップ ${cmds.length} 個`} をテンポに追従させる`,
          `Make ${cmds.length === 1 ? targets[0].name : `${cmds.length} audio clips`} follow tempo`,
        )
      : tr("テンポ追従を解除", "Stop following tempo");
    api.applyEdit(cmds, label).catch(() => {});
  }

  /// 素材の元のテンポを自動で検出してテンポ追従にする(時間がかかるのでクリップに「検出中…」を出す)
  detectingTempo = $state<string | null>(null);
  async setFollowDetected(targets: Clip[]) {
    if (this.detectingTempo) return;
    const audio = targets.filter((c) => c.kind === "audio");
    const cmds: Record<string, unknown>[] = [];
    const found: string[] = [];
    const failed: string[] = [];
    try {
      for (const c of audio) {
        this.detectingTempo = c.id;
        const r = await api.detectClipTempo(c.id);
        if (r.bpm === null) {
          failed.push(c.name);
          continue;
        }
        cmds.push({ op: "set_clip_stretch", id: c.id, stretch: { mode: "follow", original_bpm: r.bpm } });
        found.push(`${c.name}: ${r.bpm} BPM`);
      }
    } catch (e) {
      showError(tr("テンポを検出できませんでした", "Couldn't detect the tempo"), e);
      return;
    } finally {
      this.detectingTempo = null;
    }
    if (failed.length > 0) {
      showToast(
        "warn",
        tr(
          `テンポを検出できませんでした(拍のはっきりしない音か、短すぎます): ${failed.join("、")}`,
          `Couldn't detect the tempo (the beat is unclear or the audio is too short): ${failed.join(", ")}`,
        ),
      );
    }
    if (cmds.length === 0) return;
    const label =
      cmds.length === 1
        ? tr(`${found[0]} の素材としてテンポに追従させる`, `Follow tempo as ${found[0]} material`)
        : tr(
            `音声クリップ ${cmds.length} 個をテンポに追従させる(元のテンポを検出)`,
            `Make ${cmds.length} audio clips follow tempo (original tempo detected)`,
          );
    api.applyEdit(cmds, label).catch(() => {});
  }

  /// 似た音の CLAP プリセットを探すダイアログの対象クリップ
  similarFor = $state<Clip | null>(null);

  /// 音声クリップの音に似せた内蔵シンセのトラックを作る(時間がかかるのでクリップに「音色を合わせています…」を出す)
  matching = $state<string | null>(null);
  async matchSound(clip: Clip) {
    if (this.matching || clip.kind !== "audio") return;
    this.matching = clip.id;
    try {
      const r = await api.matchClipSound(clip.id);
      showToast(
        "ok",
        tr(
          `「${r.track_name}」を作りました(音源: ${r.instrument}${r.reverb ? " + リバーブ" : ""}、近さ: ${r.verdict}、距離 ${r.initial_distance.toFixed(2)} → ${r.distance.toFixed(2)})。\n` +
            "音作りビューでつまみを微調整できます(Ctrl+Z で取り消し)。",
          `Created "${r.track_name}" (instrument: ${r.instrument}${r.reverb ? " + reverb" : ""}, match: ${r.verdict}, distance ${r.initial_distance.toFixed(2)} → ${r.distance.toFixed(2)}).\n` +
            "Fine-tune the knobs in the Inspector (Ctrl+Z to undo).",
        ),
      );
    } catch (e) {
      showError(tr("似た音を作れませんでした", "Couldn't create a similar sound"), e);
    } finally {
      this.matching = null;
    }
  }

  /// 時間のかかる処理の最中なら、クリップに出す文
  busyText(id: string): string | null {
    if (this.separating === id) return tr("パートに分離中…", "Separating parts…");
    if (this.detectingTempo === id) return tr("テンポを検出中…", "Detecting tempo…");
    if (this.matching === id) return tr("音色を合わせています…", "Matching the sound…");
    if (this.normalizing === id) return tr("音量を測っています…", "Measuring the level…");
    if (this.editingAudio?.ids.includes(id)) {
      return this.editingAudio.bake ? tr("エフェクトを焼き込み中…", "Baking effects…") : tr("波形を編集中…", "Editing audio…");
    }
    return null;
  }
}
