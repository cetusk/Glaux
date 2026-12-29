<script module lang="ts">
  /** ワープマーカー 1 つ: 素材の位置と、聞こえる位置(クリップの長さを 1 とする) */
  export interface WarpPoint {
    source: number;
    at: number;
  }
</script>

<script lang="ts">
  // 音声クリップの波形プレビュー(Canvas)。ピークはバックエンドで計算し、peakCache.ts に控える
  // (スクロール・拡大・画面の切り替えで取り直さない)。
  import { untrack } from "svelte";
  import * as api from "./api";
  import { color } from "./palette";
  import { peakBuckets, peakCache, type Peaks } from "./peakCache";

  let {
    clipId,
    start,
    length,
    variant = "",
    gainDb = 0,
    liveGainDb = null,
    warp = [],
    liveWarp = null,
    frame = null,
  }: {
    clipId: string;
    start: number;
    length: number;
    /** 波形の見え方を変える設定(素材・使う所・音量・テンポ追従)。変わったら取り直す */
    variant?: string;
    /** クリップの音量(dB)。波形はこの音量を掛けた高さで届く */
    gainDb?: number;
    /** 音量のつまみをドラッグしている間の音量(取り直さずに高さだけ変えて見せる) */
    liveGainDb?: number | null;
    /** ワープマーカー(前から順) */
    warp?: WarpPoint[];
    /** マーカーをドラッグしている間の位置(取り直さずに、波形を伸び縮みさせて見せる) */
    liveWarp?: WarpPoint[] | null;
    /** 端をドラッグしている間の、元のクリップの波形の置き場所(クリップの左端からの px と幅)。音の位置を動かさずに枠だけ動かす */
    frame?: { left: number; width: number } | null;
  } = $props();

  /// 波形の横の位置(0〜1)を、`from` のマーカーの並びから `to` の並びへ移す(同じ素材の位置どうしを合わせ、
  /// 間は一定の割合、外側はそのままずらす)。動いていなければ null
  function remap(from: WarpPoint[], to: WarpPoint[]): ((x: number) => number) | null {
    const now = new Map(to.map((p) => [p.source, p.at]));
    const pairs = from.flatMap((p) => (now.has(p.source) ? [[p.at, now.get(p.source)!]] : [])).sort((a, b) => a[0] - b[0]);
    if (pairs.every(([a, b]) => Math.abs(a - b) < 1e-6)) return null;
    return (x) => {
      const next = pairs.findIndex((p) => p[0] > x);
      if (next === 0) return x + pairs[0][1] - pairs[0][0];
      const [a0, b0] = pairs[next < 0 ? pairs.length - 1 : next - 1];
      if (next < 0) return x + b0 - a0;
      const [a1, b1] = pairs[next];
      return b0 + ((x - a0) / (a1 - a0)) * (b1 - b0);
    };
  }

  /// これを超えたら「1.0 を超えた」とみなす(0 dB ちょうどに揃えた波形の丸めの誤差では塗らない)
  const OVER = 1.0005;

  let canvas: HTMLCanvasElement | undefined = $state();
  /// 表示されている大きさ(CSS px)。画面の拡大率を掛けた解像度で描く(引き伸ばしてぼやけないように)。
  /// 置かれるまでは 0(幅が決まる前に、違う幅で取りに行かない)
  let cssW = $state(0);
  let cssH = $state(0);
  /// 届いた波形と、それに掛かっている音量・ワープ(取り直すまでの間は、今の音量との差を高さに掛ける)
  let got = $state.raw<{ peaks: Peaks; gainDb: number; warp: WarpPoint[] } | null>(null);

  const buckets = $derived(peakBuckets(cssW));
  const base = $derived(`${clipId}:${start}:${length}:${variant}`);

  // 取り直し。中身が変わったらすぐ、拡大・縮小で幅だけが変わったときは落ち着いてから
  // (それまでは手元の波形を伸び縮みさせて描く)
  let askedBase = "";
  let asked = 0;
  let shown = 0;
  $effect(() => {
    const n = buckets;
    const k = base;
    const id = clipId;
    const db = gainDb;
    const wp = untrack(() => warp);
    if (n === 0) return;
    const key = `${k}:${n}`;
    const load = () => {
      const my = ++asked;
      peakCache
        .get(key, () => api.clipPeaks(id, n).then((r) => r.peaks))
        .then((p) => {
          // 中身が変わった・もっと新しい結果を出したあとなら捨てる(幅が違うだけなら、伸び縮みさせて使える)
          if (k !== base || my < shown) return;
          shown = my;
          got = { peaks: p, gainDb: db, warp: wp };
        })
        .catch(() => {});
    };
    if (askedBase !== k || peakCache.has(key)) {
      askedBase = k;
      load();
      return;
    }
    const timer = setTimeout(load, 150);
    return () => clearTimeout(timer);
  });

  $effect(() => {
    const c = canvas;
    const pk = got?.peaks;
    const scale = got ? 10 ** (((liveGainDb ?? gainDb) - got.gainDb) / 20) : 1;
    const move = got ? remap(got.warp, liveWarp ?? warp) : null;
    const w = cssW;
    const H = cssH;
    if (!c || !pk || w <= 0 || H <= 0) return;
    const dpr = window.devicePixelRatio || 1;
    const pw = Math.max(1, Math.min(Math.round(w * dpr), 8192));
    const ph = Math.max(1, Math.round(H * dpr));
    if (c.width !== pw || c.height !== ph) {
      c.width = pw;
      c.height = ph;
    }
    const g = c.getContext("2d")!;
    g.setTransform(1, 0, 0, 1, 0, 0);
    g.clearRect(0, 0, pw, ph);
    // ここから下は CSS px で描く
    g.setTransform(pw / w, 0, 0, ph / H, 0, 0);
    const wave = color("--white", 0.8);
    const over = color("--warn");
    const mid = H / 2;
    const sx = w / pk.length;
    const left = (i: number) => (move ? move(i / pk.length) * w : i * sx);
    g.fillStyle = wave;
    // 1.0(0 dBFS)を超えた所は高さを端で止め、超えた割合だけ端の側を警告の色で塗る(最低 3px)
    const clipped: [number, number, number, number][] = [];
    const overH = (v: number) => Math.min(mid, Math.max(3, mid * (1 - 1 / v)));
    for (let i = 0; i < pk.length; i++) {
      const lo = pk[i][0] * scale;
      const hi = pk[i][1] * scale;
      const y0 = mid - Math.min(1, Math.max(-1, hi)) * mid;
      const y1 = mid - Math.min(1, Math.max(-1, lo)) * mid;
      const x = left(i);
      const bw = Math.max(move ? left(i + 1) - x : sx, 1);
      g.fillRect(x, Math.min(y0, y1), bw, Math.max(1, Math.abs(y1 - y0)));
      if (hi > OVER) clipped.push([x, 0, bw, overH(hi)]);
      if (lo < -OVER) clipped.push([x, H - overH(-lo), bw, overH(-lo)]);
    }
    g.fillStyle = over;
    for (const [x, y, bw, h] of clipped) g.fillRect(x, y, bw, h);
  });
</script>

<canvas bind:this={canvas} bind:clientWidth={cssW} bind:clientHeight={cssH} class="preview" style={frame ? `left:${frame.left + 2}px;width:${Math.max(frame.width - 6, 1)}px` : ""}></canvas>

<style>
  .preview {
    position: absolute;
    inset: 18px 2px 2px 2px;
    width: calc(100% - 4px);
    height: calc(100% - 20px);
    pointer-events: none;
  }
</style>
