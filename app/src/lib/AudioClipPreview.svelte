<script lang="ts">
  // 音声クリップの波形プレビュー(Canvas)。ピークはバックエンドで計算し、peakCache.ts に控える
  // (スクロール・拡大・画面の切り替えで取り直さない)。
  import * as api from "./api";
  import { color } from "./palette";
  import { peakBuckets, peakCache, type Peaks } from "./peakCache";

  let {
    clipId,
    start,
    length,
    variant = "",
  }: {
    clipId: string;
    start: number;
    length: number;
    /** 波形の見え方を変える設定(素材・使う所・音量・テンポ追従)。変わったら取り直す */
    variant?: string;
  } = $props();

  let canvas: HTMLCanvasElement | undefined = $state();
  /// 表示されている大きさ(CSS px)。画面の拡大率を掛けた解像度で描く(引き伸ばしてぼやけないように)。
  /// 置かれるまでは 0(幅が決まる前に、違う幅で取りに行かない)
  let cssW = $state(0);
  let cssH = $state(0);
  let peaks = $state.raw<Peaks | null>(null);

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
          peaks = p;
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
    const pk = peaks;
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
    g.fillStyle = color("--white", 0.8);
    const mid = H / 2;
    const sx = w / pk.length;
    for (let i = 0; i < pk.length; i++) {
      const [lo, hi] = pk[i];
      const y0 = mid - hi * mid;
      const y1 = mid - lo * mid;
      g.fillRect(i * sx, Math.min(y0, y1), Math.max(sx, 1), Math.max(1, Math.abs(y1 - y0)));
    }
  });
</script>

<canvas bind:this={canvas} bind:clientWidth={cssW} bind:clientHeight={cssH} class="preview"></canvas>

<style>
  .preview {
    position: absolute;
    inset: 18px 2px 2px 2px;
    width: calc(100% - 4px);
    height: calc(100% - 20px);
    pointer-events: none;
  }
</style>
