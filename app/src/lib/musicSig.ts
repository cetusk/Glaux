// 曲の「音の中身」の署名。和音の推定(harmony)・音のぶつかり(check_clashes)は、結果に関わる所が変わったときだけ
// 取り直したい。音量・パン・ソロ・音色のつまみなどを動かしても署名は変わらない。
// 署名に入れる項目は glaux-core の harmony::analyze / clash::check が読む項目に合わせる(片方だけ変えると、
// 画面の印が古いままになる)。
import type { MidiClip, Project, Track } from "./types";

/** 2 本の 32 ビットの混ぜ合わせ(cyrb53 と同じ形)。整数と文字列を順に入れる */
class Hash {
  private a = 0xdeadbeef;
  private b = 0x41c6ce57;
  private word(w: number) {
    this.a = Math.imul(this.a ^ w, 2654435761);
    this.b = Math.imul(this.b ^ w, 1597334677);
    this.a ^= this.b >>> 15;
    this.b ^= this.a >>> 13;
  }
  num(n: number): this {
    if (Number.isSafeInteger(n) && n >= 0) {
      this.word(n >>> 0);
      this.word(Math.floor(n / 0x100000000));
    } else this.str(String(n));
    return this;
  }
  str(s: string): this {
    this.word(s.length);
    for (let i = 0; i < s.length; i++) this.word(s.charCodeAt(i) + 1);
    return this;
  }
  end(): string {
    return (this.a >>> 0).toString(36) + "." + (this.b >>> 0).toString(36);
  }
}

/** 鍵盤が音程を表さない楽器か(glaux-core の Device::is_unpitched と同じ) */
export function isDrumTrack(t: Track): boolean {
  const d = t.device as { type?: string; name?: string; bank?: number; instrument?: string; params?: Record<string, unknown> } | null | undefined;
  if (!d) return false;
  if (d.type === "sf2") return d.bank === 128;
  if (d.type === "sfz") return /drum|kit|perc/i.test(d.instrument ?? "");
  if (d.type !== undefined && d.type !== "builtin") return false;
  const model = d.params?.model;
  return d.name === "drum" || (d.name === "acoustic_perc" && model !== "timpani" && model !== "marimba_vibe");
}

function notesSig(clips: MidiClip[], full: boolean): string {
  const h = new Hash();
  for (const c of clips) {
    if (full) h.str(c.id);
    h.num(c.start).num(c.length).num(c.loop ? 1 : 0).num(c.loop_len ?? 0).num(c.notes.length);
    for (const n of c.notes) {
      h.num(n.pos).num(n.dur).num(n.pitch);
      if (full) h.num(n.vel).str(n.id);
      if (n.condition) h.str(n.id).str(JSON.stringify(n.condition));
    }
  }
  return h.end();
}

// 変わらないトラックは同じオブジェクトのまま(App の部分の取り直し)なので、トラックごとの署名は 1 回だけ計算する
const harmonyOf = new WeakMap<Track, string>();
const clashOf = new WeakMap<Track, string>();

const midiClips = (t: Track) => t.clips.filter((c): c is MidiClip => c.kind === "midi");

function cached(map: WeakMap<Track, string>, t: Track, make: () => string): string {
  let s = map.get(t);
  if (s === undefined) map.set(t, (s = make()));
  return s;
}

const timeSig = (p: Project) => `${p.ppq}|${JSON.stringify(p.time_sig_map)}`;

/** 和音・調の推定に関わる所の署名(ミュートは関係しない。ドラムは除く) */
export function harmonySig(p: Project): string {
  const parts = [timeSig(p)];
  for (const t of p.tracks) {
    const s = cached(harmonyOf, t, () => {
      const clips = isDrumTrack(t) ? [] : midiClips(t).filter((c) => c.notes.length > 0);
      return clips.length ? notesSig(clips, false) : "";
    });
    if (s) parts.push(s);
  }
  return parts.join("|");
}

/** 音のぶつかりに関わる所の署名。応答にトラック名・クリップとノートの ID と、画面の言語の文が入る */
export function clashSig(p: Project, lang: string): string {
  const parts = [lang, timeSig(p)];
  for (const t of p.tracks) {
    const s = cached(clashOf, t, () => {
      const clips = midiClips(t);
      if (!clips.length) return "";
      const head = JSON.stringify([t.id, t.name]);
      // ドラムとミュート中のトラックは調べない(名前だけが「除いたトラック」に出る)
      return t.mute || isDrumTrack(t) ? `${head}-` : `${head}${notesSig(clips, true)}`;
    });
    if (s) parts.push(s);
  }
  return parts.join("|");
}
