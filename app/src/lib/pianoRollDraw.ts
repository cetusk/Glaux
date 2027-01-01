// ピアノロールの 2 枚の Canvas の描画(画面の状態には触れない。要る値は引数でもらう)。
// base = グリッド + ノート(内容が変わったときだけ)、overlay = 再生ヘッド・カーソル・ドラッグのゴースト(高頻度)。
// 描くのはコンテンツ座標のまま。canvas は見えている範囲 + 余白(win)の大きさなので、変換行列で窓の位置へずらす
import { aiHighlight } from "./aiHighlight.svelte";
import { groupHeads, type Bar } from "./barMap";
import { color } from "./palette";
import { lenOf, relTick, type ClashMark, type OtherNote, type RollScale } from "./pianoRollHit";
import { aiColor, BLACK, MAX_CANVAS_PX } from "./pianoRollOps";
import { applyCurveShape, type CurveShape, type MidiClip, type Note } from "./types";

/// 描く窓(コンテンツ座標)
export interface RollWindow {
  x: number;
  y: number;
  w: number;
  h: number;
}

/// ノートの操作中のドラッグ
export type RollDrag =
  | {
      mode: "move";
      startTick: number;
      startPitch: number;
      basePitch: number;
      dt: number;
      dp: number;
      ids: string[];
    }
  | { mode: "resize"; ids: string[]; startTick: number; dt: number }
  | { mode: "select"; x0: number; y0: number; x1: number; y1: number };

interface RollView extends RollScale {
  clip: MidiClip;
  win: RollWindow;
  contentW: number;
  contentH: number;
}

export interface BaseView extends RollView {
  ppq: number;
  songBars: Bar[];
  snapTicks: number;
  selected: Set<string>;
  /// 曲のキーのスケール(ドラムでは空)
  scale: number[];
  /// 光らせる行(ドラムのパーツ・フレット盤で押した高さ)
  highlight: number | null;
  /// ほかのパートの音とぶつかりを重ねるか
  showOthers: boolean;
  others: OtherNote[];
  clashes: ClashMark[];
}

export interface OverlayView extends RollView {
  drag: RollDrag | null;
  /// 描いている途中のピッチカーブ
  curve: { noteId: string; pts: { t: number; c: number }[] } | null;
  insertTick: number;
  /// キー操作で打ち込む高さ(出さないときは null)
  insertPitch: number | null;
  snapTicks: number;
  hoverTick: number;
  playheadTick: number;
}

/// 奏法の印(M=ブリッジミュート / S=スタッカート / >=アクセント / ⌒=レガート / /=ポルタメント / ○=ハーモニクス / ×=ゴースト / !=スラップ / ◇=ピッキングH / ≡=トレモロ / ↘=フォール / ↗=しゃくり / tr=トリル)
const ART_MARKS: Record<string, string> = {
  palm_mute: "M",
  staccato: "S",
  accent: ">",
  vibrato: "~",
  legato: "⌒",
  portamento: "/",
  harmonic: "○",
  ghost_note: "×",
  slap: "!",
  pinch_harmonic: "◇",
  tremolo: "≡",
  fall: "↘",
  scoop: "↗",
  trill: "tr",
};

/// canvas の大きさを窓に合わせ、コンテンツ座標で描けるようにする
function prepare(c: HTMLCanvasElement, v: RollView): CanvasRenderingContext2D {
  const { win } = v;
  const dpr = window.devicePixelRatio || 1;
  const scale = Math.min(dpr, MAX_CANVAS_PX / win.w, MAX_CANVAS_PX / win.h);
  const w = Math.max(1, Math.round(win.w * scale));
  const h = Math.max(1, Math.round(win.h * scale));
  if (c.width !== w || c.height !== h) {
    c.width = w;
    c.height = h;
  }
  const g = c.getContext("2d")!;
  g.setTransform(scale, 0, 0, scale, -win.x * scale, -win.y * scale);
  g.clearRect(0, 0, v.contentW, v.contentH);
  return g;
}

export function drawBase(canvas: HTMLCanvasElement, v: BaseView): void {
  const g = prepare(canvas, v);
  drawGrid(g, v);
  if (v.showOthers) drawOthers(g, v);
  for (const n of v.clip.notes) drawNote(g, v, n);
  if (v.showOthers) drawClashes(g, v);
}

function drawGrid(g: CanvasRenderingContext2D, v: BaseView): void {
  const { clip, scale } = v;
  // 行の縞(黒鍵行を暗く)。曲のキーのスケールに無い音の行はさらに少し暗く(ドラムは除く)
  for (let pitch = 0; pitch < 128; pitch++) {
    const y = (127 - pitch) * v.rowH;
    g.fillStyle = BLACK.has(pitch % 12) ? color("--roll-row-black") : color("--roll-row-white");
    g.fillRect(0, y, v.contentW, v.rowH);
    if (scale.length > 0 && !scale.includes(pitch % 12)) {
      g.fillStyle = color("--roll-row-off-scale");
      g.fillRect(0, y, v.contentW, v.rowH);
    }
    if (pitch % 12 === 0) {
      // C の行の下線を強調
      g.fillStyle = color("--roll-c-line");
      g.fillRect(0, y + v.rowH - 1, v.contentW, 1);
    }
  }

  // ドラムパーツ選択中の行をハイライト
  if (v.highlight !== null) {
    g.fillStyle = color("--accent", 0.08);
    g.fillRect(0, (127 - v.highlight) * v.rowH, v.contentW, v.rowH);
  }

  // 拍・小節線(拍子イベントを考慮した曲の絶対グリッド。クリップ相対に変換)
  const clipStart = clip.start;
  const clipEnd = clipStart + lenOf(clip);
  for (const bar of v.songBars) {
    if (bar.tick >= clipStart) {
      g.fillStyle = color("--roll-bar-line");
      g.fillRect((bar.tick - clipStart) * v.pxPerTick, 0, 1, v.contentH);
    }
    // 拍線(分母の音価 = 1 拍)。変拍子のまとまりの頭(7/8 の 2+2+3 など)は少し明るく
    const beatLen = (v.ppq * 4) / bar.den;
    const heads = bar.grouping.some((x) => x !== 1) ? new Set(groupHeads(bar, v.ppq)) : null;
    for (let t = bar.tick + beatLen; t < bar.tick + bar.len; t += beatLen) {
      if (t <= clipStart || t >= clipEnd) continue;
      g.fillStyle = heads?.has(t - bar.tick) ? color("--roll-beat-head") : color("--roll-beat-line");
      g.fillRect((t - clipStart) * v.pxPerTick, 0, 1, v.contentH);
    }
  }
  // スナップグリッド(拍より細かいときだけ。線が詰まりすぎる倍率では 2 倍ずつ間引く)
  if (v.snapTicks < 960) {
    let step = v.snapTicks;
    while (step * v.pxPerTick < 5 && step * 2 < 960) step *= 2;
    g.fillStyle = color("--roll-snap-line");
    // 描く窓の中だけ(1 本手前から)
    const from = Math.max(0, Math.floor(v.win.x / v.pxPerTick / step) - 1) * step;
    const to = Math.min(lenOf(clip), (v.win.x + v.win.w) / v.pxPerTick);
    for (let t = from; t <= to; t += step) {
      if (t % 960 !== 0) g.fillRect(t * v.pxPerTick, 0, 1, v.contentH);
    }
  }
}

/// ほかのパート(聞こえているトラック)の音を薄く。クリップの範囲の分だけ(ループは展開しない近似: 鳴る音の位置で描く)
function drawOthers(g: CanvasRenderingContext2D, v: BaseView): void {
  g.fillStyle = color("--roll-other-fill");
  g.strokeStyle = color("--roll-other-edge");
  g.lineWidth = 1;
  for (const o of v.others) {
    const x = o.start * v.pxPerTick;
    const w = Math.max((o.end - o.start) * v.pxPerTick, 3);
    if (x + w < v.win.x || x > v.win.x + v.win.w) continue;
    const y = (127 - o.pitch) * v.rowH;
    g.beginPath();
    g.roundRect(x, y + 2.5, w, v.rowH - 5, 2);
    g.fill();
    g.stroke();
  }
}

/// ノート(素の位置。ドラッグ中のゴーストはオーバーレイ側で描く)
function drawNote(g: CanvasRenderingContext2D, v: BaseView, n: Note): void {
  const x = n.pos * v.pxPerTick;
  const y = (127 - n.pitch) * v.rowH;
  const w = Math.max(n.dur * v.pxPerTick, 4);
  // 描く窓の外(縁取りの太さの分だけ余裕を見る)は飛ばす
  if (x + w < v.win.x - 4 || x > v.win.x + v.win.w + 4) return;
  const isSel = v.selected.has(n.id);
  const alpha = 0.45 + (n.vel / 127) * 0.55;
  g.fillStyle = isSel ? color("--accent", alpha) : color("--note", alpha);
  g.beginPath();
  g.roundRect(x, y + 1.5, w, v.rowH - 3, 3);
  g.fill();
  // 直前のチャットのターンで AI が足した・変えたノートは AI の色で縁取る
  const byAi = aiHighlight.notes.has(n.id);
  g.strokeStyle = isSel ? color("--note-sel-edge") : byAi ? aiColor() : color("--note-edge");
  g.lineWidth = byAi && !isSel ? 2 : 1;
  g.stroke();
  // 固定の音(AI が変えない音)は白い点線で縁取り、幅があれば頭に鍵の印
  if (n.locked) {
    g.save();
    g.setLineDash([3, 2]);
    g.strokeStyle = color("--note-locked", 0.9);
    g.lineWidth = 1.5;
    g.beginPath();
    g.roundRect(x + 1, y + 2.5, w - 2, v.rowH - 5, 2);
    g.stroke();
    g.restore();
    if (w >= 14 && v.rowH >= 9) {
      g.fillStyle = color("--note-locked", 0.95);
      g.font = `${Math.min(10, v.rowH - 2)}px sans-serif`;
      g.textBaseline = "middle";
      g.fillText("🔒", x + 2, y + v.rowH / 2);
    }
  }
  drawCurve(g, v, n, x, y, w);
  // 奏法マーカー(M=ブリッジミュート / S=スタッカート / >=アクセント / ⌒=レガート / /=ポルタメント)
  const art = n.articulation;
  if (art && art !== "normal" && w >= 13 && v.rowH >= 9) {
    const label = ART_MARKS[art] ?? "↑";
    g.fillStyle = color("--note-mark");
    g.font = `bold ${Math.min(v.rowH - 4, 10)}px sans-serif`;
    g.textBaseline = "middle";
    g.fillText(label, x + 3, y + v.rowH / 2 + 0.5);
  }
}

/// ピッチカーブ(AI が描いたベンド等)。1 行 = 半音として折れ線で重ねる
function drawCurve(g: CanvasRenderingContext2D, v: BaseView, n: Note, x: number, y: number, w: number): void {
  const curve = n.pitch_curve;
  if (curve && curve.length > 0 && w >= 6) {
    const cy = y + v.rowH / 2;
    g.beginPath();
    let first = true;
    const pts: { tick: number; cents: number; shape?: CurveShape }[] = [...curve];
    if (pts[0].tick > 0) pts.unshift({ tick: 0, cents: pts[0].cents });
    const last = pts[pts.length - 1];
    if (last.tick < n.dur) pts.push({ tick: n.dur, cents: last.cents });
    const at = (tick: number, cents: number) => {
      const px = x + Math.min(tick, n.dur) * v.pxPerTick;
      const py = cy - (cents / 100) * v.rowH;
      if (first) {
        g.moveTo(px, py);
        first = false;
      } else {
        g.lineTo(px, py);
      }
    };
    for (let k = 0; k < pts.length; k++) {
      const p = pts[k];
      const next = pts[k + 1];
      at(p.tick, p.cents);
      // 曲がり方のある区間は細かく刻んで描く(直線はそのまま次の点へ)
      if (next && p.shape && p.shape !== "linear") {
        const steps = 8;
        for (let j = 1; j < steps; j++) {
          const x01 = j / steps;
          at(p.tick + (next.tick - p.tick) * x01, p.cents + (next.cents - p.cents) * applyCurveShape(p.shape, x01));
        }
        if (p.shape === "hold") at(next.tick, p.cents);
      }
    }
    g.strokeStyle = color("--note-curve", 0.95);
    g.lineWidth = 1.5;
    g.stroke();
  }
}

/** このクリップに掛かるぶつかりの印(相手の音の行にも)。ノートの上に描く */
function drawClashes(g: CanvasRenderingContext2D, v: BaseView) {
  for (const m of v.clashes) {
    const x = m.start * v.pxPerTick;
    const w = Math.max((m.end - m.start) * v.pxPerTick, 4);
    const warn = m.item.severity === "warn";
    g.save();
    g.strokeStyle = warn ? color("--clash-warn", 0.95) : color("--clash-info", 0.9);
    g.lineWidth = warn ? 2 : 1.5;
    if (!warn) g.setLineDash([3, 2]);
    for (const p of [m.mine, m.other]) {
      g.beginPath();
      g.roundRect(x, (127 - p) * v.rowH + 0.5, w, v.rowH - 1, 3);
      g.stroke();
    }
    // 2 つの行をつなぐ縦の線(どの音とぶつかっているか)
    g.setLineDash([]);
    g.globalAlpha = 0.6;
    const [hi, lo] = m.mine > m.other ? [m.mine, m.other] : [m.other, m.mine];
    g.fillStyle = g.strokeStyle as string;
    g.fillRect(x + 1, (127 - hi) * v.rowH + v.rowH, 1.5, (hi - lo - 1) * v.rowH);
    g.restore();
  }
}

export function drawOverlay(canvas: HTMLCanvasElement, v: OverlayView): void {
  const { clip, drag, curve } = v;
  const g = prepare(canvas, v);

  // 描画中のピッチカーブ(なぞった軌跡)
  if (curve) {
    const n = clip.notes.find((m) => m.id === curve.noteId);
    if (n) {
      const cy = (127 - n.pitch) * v.rowH + v.rowH / 2;
      const pts = [...curve.pts].sort((a, b) => a.t - b.t);
      g.strokeStyle = color("--note-curve", 0.95);
      g.lineWidth = 2;
      g.beginPath();
      pts.forEach((p, i) => {
        const px = (n.pos + p.t) * v.pxPerTick;
        const py = cy - (p.c / 100) * v.rowH;
        if (i === 0) g.moveTo(px, py);
        else g.lineTo(px, py);
      });
      g.stroke();
    }
  }

  // ドラッグ中の移動/リサイズゴースト
  if (drag?.mode === "move" && (drag.dt !== 0 || drag.dp !== 0)) {
    const ids = new Set(drag.ids);
    g.strokeStyle = color("--note-sel-edge");
    g.fillStyle = color("--accent", 0.35);
    g.lineWidth = 1;
    for (const n of clip.notes) {
      if (!ids.has(n.id)) continue;
      const pos = Math.max(0, Math.min(lenOf(clip) - 1, n.pos + drag.dt));
      const pitch = Math.max(0, Math.min(127, n.pitch + drag.dp));
      g.beginPath();
      g.roundRect(pos * v.pxPerTick, (127 - pitch) * v.rowH + 1.5, Math.max(n.dur * v.pxPerTick, 4), v.rowH - 3, 3);
      g.fill();
      g.stroke();
    }
  }
  if (drag?.mode === "resize" && drag.dt !== 0) {
    const ids = new Set(drag.ids);
    g.strokeStyle = color("--note-sel-edge");
    g.fillStyle = color("--accent", 0.35);
    for (const n of clip.notes) {
      if (!ids.has(n.id)) continue;
      const dur = Math.max(60, n.dur + drag.dt);
      g.beginPath();
      g.roundRect(n.pos * v.pxPerTick, (127 - n.pitch) * v.rowH + 1.5, Math.max(dur * v.pxPerTick, 4), v.rowH - 3, 3);
      g.fill();
      g.stroke();
    }
  }

  // 矩形選択
  if (drag?.mode === "select") {
    const x = Math.min(drag.x0, drag.x1);
    const y = Math.min(drag.y0, drag.y1);
    const w = Math.abs(drag.x1 - drag.x0);
    const h = Math.abs(drag.y1 - drag.y0);
    g.fillStyle = color("--accent", 0.08);
    g.fillRect(x, y, w, h);
    g.strokeStyle = color("--accent", 0.6);
    g.strokeRect(x, y, w, h);
  }

  // 挿入カーソル(クリックで固定。ドラム打ち込み先)
  if (v.insertTick <= lenOf(clip)) {
    const ix = v.insertTick * v.pxPerTick;
    g.fillStyle = color("--insert-cursor");
    g.fillRect(ix, 0, 1.5, v.contentH);
    g.beginPath();
    g.moveTo(ix - 5, 0);
    g.lineTo(ix + 6.5, 0);
    g.lineTo(ix + 0.75, 8);
    g.closePath();
    g.fill();
  }

  // 打ち込む高さ(キー操作のとき。挿入カーソルの所に、Enter で入る音の枠を出す)
  if (v.insertPitch !== null && v.insertTick <= lenOf(clip)) {
    g.strokeStyle = color("--insert-cursor");
    g.lineWidth = 1.5;
    g.setLineDash([3, 2]);
    g.beginPath();
    g.roundRect(v.insertTick * v.pxPerTick, (127 - v.insertPitch) * v.rowH + 1, Math.max(v.snapTicks * v.pxPerTick, 6), v.rowH - 2, 3);
    g.stroke();
    g.setLineDash([]);
  }

  // ホバー位置(薄い線。Ctrl+V の貼り付け先の目印)
  if (v.hoverTick <= lenOf(clip)) {
    const hx = v.hoverTick * v.pxPerTick;
    g.fillStyle = color("--accent", 0.28);
    g.fillRect(hx, 0, 1, v.contentH);
  }

  // 再生ヘッド(クリップ内にあるときだけ)
  const rel = relTick(clip, v.playheadTick);
  if (rel >= 0) {
    g.fillStyle = color("--accent");
    g.fillRect(rel * v.pxPerTick, 0, 1.5, v.contentH);
  }
}
