// 再生・録音・ループ・小節の移動(上の帯のボタンとキー操作が共通に使う。App が 1 つだけ作る)
import { untrack } from "svelte";
import * as api from "./api";
import { abLooping } from "./abLoop";
import { barAtTick, buildBars, nextBarHead, prevBarHead, type Bar } from "./barMap";
import { plural, tr } from "./i18n.svelte";
import { midiArmStore, pianoRollStore, selectionStore } from "./selection.svelte";
import { settings } from "./settings.svelte";
import { showToast } from "./toast.svelte";
import { pollTransport, transportStore } from "./transport.svelte";
import type { Project } from "./types";

/// クリップの終わり(いちばん後ろ)の tick
function lastClipEnd(project: Project): number {
  let end = 0;
  for (const t of project.tracks) {
    for (const c of t.clips) end = Math.max(end, c.start + c.length);
  }
  return end;
}

export class TransportControl {
  private getProject: () => Project | null;
  private onError: (message: string) => void;

  constructor(getProject: () => Project | null, onError: (message: string) => void) {
    this.getProject = getProject;
    this.onError = onError;

    // エンジン側の実状態に追従(プロジェクト切り替えでの自動解除など)
    $effect(() => {
      this.loopOn = this.state.loop != null;
    });

    // ループ中に範囲選択・曲の長さが変わったら区間を更新。ループの入り切りそのものでは張り直さない
    // (聴き比べが範囲をループにすると loopOn が立ち、ここで曲全体に張り直して聴き比べのループが外れていた)。
    // 聴き比べの間は、聴き比べの範囲のままにする
    $effect(() => {
      void selectionStore.range;
      void this.contentEndTick;
      if (!untrack(() => this.loopOn) || abLooping()) return;
      const range = this.loopRange();
      if (range) api.transportSetLoop(range.start, range.end).catch(() => {});
    });
  }

  private get project(): Project | null {
    return this.getProject();
  }
  /// 再生状態は共有ストア(問い合わせは startTransportPolling の 1 か所だけ)
  get state() {
    return transportStore.state;
  }

  loopOn = $state(false);

  /// 🎹 アーム中のトラック名(⏺ が MIDI 録音になる)
  midiArm = $derived(this.project?.tracks.find((t) => t.id === midiArmStore.trackId && t.kind === "midi") ?? null);

  // ---- 小節ナビゲーション(拍子イベントを考慮した小節マップ準拠) ----

  private navBars = $derived.by((): Bar[] => (this.project ? buildBars(this.project, lastClipEnd(this.project), 1, 1) : []));

  /** コンテンツ終端を小節単位に切り上げた tick */
  contentEndTick = $derived.by(() => {
    const end = this.project ? lastClipEnd(this.project) : 0;
    if (end === 0 || this.navBars.length === 0) return 0;
    const bar = barAtTick(this.navBars, end - 1);
    return bar.tick + bar.len;
  });

  async togglePlay() {
    if (!this.state.available) return;
    try {
      if (this.state.playing) {
        await api.transportPause();
      } else {
        await api.transportPlay();
      }
      await pollTransport();
    } catch (e) {
      this.onError(String(e));
    }
  }

  async stopPlayback() {
    if (!this.state.available) return;
    try {
      if (this.state.recording) {
        await this.finishRecording();
        return;
      }
      await api.transportStop();
      await pollTransport();
    } catch (e) {
      this.onError(String(e));
    }
  }

  // 録音の結果はトーストで知らせる(以前はヘッダーの通知欄と「♪ MIDI 化」ボタン)
  async finishMidiRecording() {
    const r = await api.midiRecordStop(midiArmStore.trackId, settings.midiQuantize);
    await pollTransport();
    showToast("ok", tr(`MIDI 録音を配置しました: ${r.notes} ノート`, `MIDI recording placed: ${plural(r.notes, "note")}`));
  }

  async finishRecording() {
    const r = await api.recordStop(null, settings.autoGain);
    await pollTransport();
    const warn =
      r.clipped > 0
        ? tr(
            `(${r.clipped} サンプルがクリップしました。入力レベルを下げてください)`,
            ` (${plural(r.clipped, "sample")} clipped. Lower the input level)`,
          )
        : "";
    // 入力の音切れ(パソコンが忙しく取りこぼした)があれば、その所で音が欠けているかもしれない
    const gaps =
      r.xruns > 0
        ? tr(
            `(入力が ${r.xruns} 回途切れました。その所で音が欠けているかもしれません。設定 → オーディオでバッファを大きくするか、ほかのアプリを閉じてください)`,
            ` (input dropped out ${plural(r.xruns, "time")}; audio may be missing there. Increase the buffer in Settings → Audio or close other apps)`,
          )
        : "";
    const gain = r.gain_db > 0.5 ? tr(`、音量 +${r.gain_db.toFixed(0)}dB`, `, gain +${r.gain_db.toFixed(0)} dB`) : "";
    const target = { clipId: r.clip_id, trackId: r.track_id };
    showToast(
      r.clipped > 0 || r.xruns > 0 ? "warn" : "ok",
      tr(`録音を配置しました: ${r.seconds.toFixed(1)} 秒${gain}${warn}${gaps}`, `Recording placed: ${r.seconds.toFixed(1)} s${gain}${warn}${gaps}`),
      {
        action: { label: tr("MIDI にする", "To MIDI"), run: () => this.transcribeRecorded(target) },
        ms: 20000,
      },
    );
  }

  /// 録音した鼻歌をそのまま MIDI にしてピアノロールで開く
  async transcribeRecorded(target: { clipId: string; trackId: string }) {
    try {
      const r = await api.transcribeClip(target.clipId);
      const track = this.project?.tracks.find((t) => t.id === r.track_id);
      pianoRollStore.focus = {
        clipId: r.clip_id,
        clipName: tr("録音 (MIDI)", "Recording (MIDI)"),
        trackId: r.track_id,
        trackName: track?.name ?? "MIDI",
        anchorTick: 0,
      };
      showToast(
        "ok",
        tr(
          `${r.note_count} ノートを MIDI にしました。AI に「キーを確認して整えて」と頼めます`,
          `Converted ${plural(r.note_count, "note")} to MIDI. You can ask the AI to "check the key and tidy it up"`,
        ),
      );
    } catch (e) {
      this.onError(String(e));
    }
  }

  async toggleMetronome() {
    if (!this.state.available) return;
    try {
      await api.transportSetMetronome(!this.state.metronome);
      await pollTransport();
    } catch (e) {
      this.onError(String(e));
    }
  }

  /// ⏺: 録音開始 / 停止。停止すると音声トラック(🎹 アーム中は MIDI トラック)に
  /// クリップとして置かれる
  async toggleRecord() {
    if (!this.state.available) return;
    try {
      if (this.state.midi_recording) {
        await this.finishMidiRecording();
      } else if (this.state.recording) {
        await this.finishRecording();
      } else {
        if (this.midiArm) {
          await api.midiRecordStart({
            countInBars: settings.countInBars,
            metronome: settings.metronomeOnRecord,
          });
        } else {
          await api.recordStart({
            countInBars: settings.countInBars,
            latencyMs: settings.recordLatencyMs,
            metronome: settings.metronomeOnRecord,
            stereo: settings.recordStereo,
          });
        }
        await pollTransport();
        if (settings.countInBars > 0) {
          showToast(
            "ok",
            tr(
              `カウントイン ${settings.countInBars} 小節のあと録音位置になります`,
              `Recording starts after a ${settings.countInBars}-bar count-in`,
            ),
          );
        }
      }
    } catch (e) {
      this.onError(String(e));
    }
  }

  async seek(tick: number) {
    if (!this.state.available) return;
    try {
      await api.transportSeek(tick);
      await pollTransport();
    } catch (e) {
      this.onError(String(e));
    }
  }

  seekStart() {
    this.seek(0);
  }

  seekEnd() {
    this.seek(this.contentEndTick);
  }

  /** 小節の途中なら小節頭へ、頭にいるなら前の小節頭へ */
  prevBar() {
    if (this.navBars.length === 0) return;
    this.seek(prevBarHead(this.navBars, this.state.tick));
  }

  nextBar() {
    if (this.navBars.length === 0) return;
    this.seek(nextBarHead(this.navBars, this.state.tick));
  }

  // ---- ループ再生 ----
  // ルーラーで範囲選択していればその区間、なければ曲全体をループする。
  // ループ中に選択を変えると区間も追従する。

  loopRange(): { start: number; end: number } | null {
    const r = selectionStore.range;
    const start = r ? r.startTick : 0;
    const end = r ? r.endTick : this.contentEndTick;
    return end > start ? { start, end } : null;
  }

  async toggleLoop() {
    if (!this.state.available) return;
    try {
      if (this.loopOn) {
        await api.transportClearLoop();
        this.loopOn = false;
        return;
      }
      const range = this.loopRange();
      if (!range) return; // 空プロジェクトなど
      await api.transportSetLoop(range.start, range.end);
      this.loopOn = true;
    } catch (e) {
      this.onError(String(e));
    }
  }
}
