// ピアノロールの、楽器による違い: ドラムかフレット楽器か・使える奏法・ドラムキットの絵の光とパッド
import { extraPads } from "./drumMap";
import { hitsBetween, lenOf, relTick } from "./pianoRollHit";
import { ARTS_BY_INSTRUMENT } from "./pianoRollOps";
import { sfzInfo } from "./sfzInfo";
import { bpmAt } from "./timelineOps";
import type { MidiClip, Project, Track } from "./types";

/// 再生位置の直前のこの長さ(秒)に始まったノートを「今鳴った」とみなす(再生位置は 0.1 秒ほどの間隔で届く)
const HIT_SEC = 0.14;

export interface RollInstrumentInput {
  project: Project;
  track: Track | null;
  clip: MidiClip | null;
  playheadTick: number;
  playing: boolean;
}

export class RollInstrument {
  private input: RollInstrumentInput;
  /// ドラムキットの絵を出しているか
  showKit = $state(true);

  /// `input` は getter で渡す(値ごとに変化を追えるように)
  constructor(input: RollInstrumentInput) {
    this.input = input;
    $effect(() => {
      const instrument = this.sfzKit;
      this.sfzKeys = new Map();
      if (!instrument) return;
      let stale = false;
      sfzInfo(instrument)
        .then((info) => {
          if (!stale) this.sfzKeys = new Map(info.keys.map((k) => [k.key, k.layers[0]?.samples[0] ?? ""]));
        })
        .catch(() => {}); // 読めないときは、クリップのノートの分だけ出す
      return () => (stale = true);
    });
  }

  private get project() {
    return this.input.project;
  }
  private get track() {
    return this.input.track;
  }
  private get clip() {
    return this.input.clip;
  }
  private get playheadTick() {
    return this.input.playheadTick;
  }
  private get playing() {
    return this.input.playing;
  }

  deviceRaw = $derived.by(() => this.track?.device as Record<string, unknown> | null | undefined);
  // ドラム: 内蔵 drum、SoundFont の bank 128(GM ドラムキット)、名前に drum / kit / perc を含む SFZ
  isDrum = $derived.by(() =>
    this.track?.device?.name === "drum" ||
      (this.deviceRaw?.type === "sf2" && this.deviceRaw?.bank === 128) ||
      (this.deviceRaw?.type === "sfz" && /drum|kit|perc/i.test(String(this.deviceRaw?.instrument ?? ""))),
  );
  // 弦の物理モデルの楽器の種類(ピアノは鍵盤、ギターとベースはフレット盤)
  stringModel = $derived.by(() => {
    if (this.track?.device?.name !== "acoustic_string") return null;
    const params = this.deviceRaw?.params as Record<string, unknown> | undefined;
    return typeof params?.model === "string" ? params.model : "grand_piano";
  });
  // フレット盤: 撥弦(pluck・ギターとベースの acoustic_string)と SoundFont(ドラムキット以外)のトラックで使える
  isFrettable = $derived.by(() =>
    this.track?.device?.name === "pluck" ||
      (this.stringModel !== null && !this.stringModel.endsWith("_piano")) ||
      ((this.deviceRaw?.type === "sf2" || this.deviceRaw?.type === "sfz") && !this.isDrum),
  );
  // SoundFont のベース系プリセット(GM 32〜39)は既定でベース指板にする
  defaultTuning = $derived.by((): "guitar" | "bass" => {
    if (this.stringModel === "upright_bass") return "bass";
    const preset = this.deviceRaw?.preset;
    if (this.deviceRaw?.type === "sf2" && typeof preset === "number" && preset >= 32 && preset <= 39) {
      return "bass";
    }
    return "guitar";
  });
  fretTuningOverride = $state<"guitar" | "bass" | null>(null);
  fretTuning = $derived.by(() => this.fretTuningOverride ?? this.defaultTuning);

  instrumentName = $derived.by(() =>
    this.deviceRaw?.type === "sf2" || this.deviceRaw?.type === "sfz"
      ? this.isDrum
        ? "drum" // SF2 ドラムキットは奏法もドラム扱い(アクセントのみ)
        : "sf2"
      : this.deviceRaw?.type === "clap"
        ? "clap"
        : (this.track?.device?.name ?? "subtractive"),
  );
  availableArts = $derived.by(() =>
    ARTS_BY_INSTRUMENT[this.instrumentName] ?? ARTS_BY_INSTRUMENT.subtractive,
  );

  /// 今鳴った鍵盤(文字列にして、変わったときだけ絵を描き直す)
  activeKey = $derived.by(() => {
    if (!this.playing || !this.isDrum || !this.showKit || !this.clip) return "";
    const rel = relTick(this.clip, this.playheadTick);
    if (rel < 0) return "";
    const span = (HIT_SEC * bpmAt(this.project, this.playheadTick) * this.project.ppq) / 60;
    const len = lenOf(this.clip);
    const out = new Set<number>();
    hitsBetween(this.clip.notes, rel - span, Math.min(rel, len - 1), out);
    // ループの継ぎ目: 前の回の終わりの方も見る
    if (rel < span && this.playheadTick - this.clip.start >= len) hitsBetween(this.clip.notes, len + rel - span, len - 1, out);
    return [...out].sort((a, b) => a - b).join(",");
  });
  activePitches = $derived.by(() => new Set(this.activeKey ? this.activeKey.split(",").map(Number) : []));

  /// SFZ のキットの鍵盤 → 録音のファイル(ほかの音源では空)
  sfzKeys = $state.raw<Map<number, string>>(new Map());
  sfzKit = $derived.by(() => this.isDrum && this.showKit && this.deviceRaw?.type === "sfz" ? String(this.deviceRaw.instrument ?? "") : "");

  /// キットの絵に無い鍵盤のパッド。内蔵の drum は絵がすべてなので出さない
  kitPads = $derived.by(() =>
    this.isDrum && this.showKit && this.clip && (this.deviceRaw?.type === "sfz" || this.deviceRaw?.type === "sf2")
      ? extraPads(this.sfzKeys, this.clip.notes.map((n) => n.pitch))
      : [],
  );
}
