<script lang="ts">
  // 音量を抑えるエフェクト(compressor / sidechain / limiter / gate)の絵。
  // 左 = 入力 dB → 出力 dB の曲線(点をつかんで しきい値・比・上限・深さ を動かす)、右 = 今どれだけ下げているか。
  // 曲線の計算は dynCurve.ts(裏側と同じ式)。下げている量は、再生中だけインスペクターが裏側に聞いて渡す
  import { onDestroy } from "svelte";
  import { tr } from "./i18n.svelte";
  import { compressorOut, duckOut, gateOut, limiterOut, ratioFromEnd, type DynKind } from "./dynCurve";
  import type { GraphEdit, ParamChange } from "./graphEdit.svelte";
  import type { EffectView, ParamView } from "./types";

  let {
    fx,
    kind,
    target,
    edit,
    valueOf,
    reduction,
  }: {
    fx: EffectView;
    kind: DynKind;
    /** 履歴のラベル用の対象名(トラック名・マスター) */
    target: string;
    edit: GraphEdit;
    /** つまみの今の表示の値(動かしている間はその値) */
    valueOf: (p: ParamView) => number;
    /** 直近のゲインリダクション(dB、0 以上)。止まっている・測れないときは null */
    reduction: number | null;
  } = $props();

  const byName = $derived(new Map(fx.params.map((p) => [p.name, p])));
  const val = (name: string, or = 0) => {
    const p = byName.get(name);
    return p ? valueOf(p) : or;
  };

  const threshold = $derived(kind === "limiter" ? val("ceiling_db") - val("input_db") : val("threshold_db"));
  const ratio = $derived(Math.max(1, val("ratio", 1)));
  const knee = $derived.by(() => {
    if (kind !== "analog_comp") return val("knee_db");
    const m = String(byName.get("comp_model")?.current ?? "fet_1176");
    if (m === "opto_la2a") return 10;
    if (m === "vca_bus") return 6;
    return ratio >= 18 ? 2 : 5;
  });
  const makeup = $derived(val("makeup_db"));
  /// サイドチェインは、ソースのトラックを選ぶまで何もしない
  const noSource = $derived(kind === "sidechain" && !byName.get("source")?.current);

  function out(x: number): number {
    switch (kind) {
      case "compressor":
      case "analog_comp":
        return compressorOut(x, threshold, ratio, knee);
      case "sidechain":
        return noSource ? x : duckOut(x, threshold, val("duck_db"));
      case "limiter":
        return limiterOut(x, val("input_db"), val("ceiling_db"));
      case "gate":
        return gateOut(x, threshold, val("range_db"));
    }
  }

  // ---- 座標(左下 = いちばん小さい音、右上 = 0 dB) ----
  const H = 150;
  /** ゲートのしきい値は -80 まであるので、そこまで見せる */
  const FLOOR = $derived(kind === "gate" ? -80 : -60);
  let W = $state(200);
  const PAD = 8;
  const plotW = $derived(Math.max(10, W - PAD * 2));
  const plotH = H - PAD * 2;
  const xOf = (db: number) => PAD + ((db - FLOOR) / -FLOOR) * plotW;
  const yOf = (db: number) => PAD + (db / FLOOR) * plotH;
  const inside = (y: number) => Math.min(H - 8, Math.max(8, y));
  const GRID = $derived(kind === "gate" ? [-60, -40, -20] : [-48, -36, -24, -12]);

  function pathOf(f: (x: number) => number): string {
    const n = 120;
    let d = "";
    for (let i = 0; i <= n; i++) {
      const x = FLOOR * (1 - i / n);
      d += `${i ? "L" : "M"}${xOf(x).toFixed(1)} ${yOf(Math.max(FLOOR * 1.5, f(x))).toFixed(1)}`;
    }
    return d;
  }
  /// しきい値で段になるもの(ゲート・サイドチェイン)は、段をまっすぐ立てて描く
  function stepPath(): string {
    const low = (x: number) => yOf(Math.max(FLOOR * 1.5, out(x))).toFixed(1);
    const t = Math.min(0, Math.max(FLOOR, threshold));
    const at = xOf(t).toFixed(1);
    return `M${xOf(FLOOR).toFixed(1)} ${low(FLOOR)}L${at} ${low(t)}L${at} ${low(t + 0.001)}L${xOf(0).toFixed(1)} ${low(0.001)}`;
  }
  const curve = $derived(kind === "gate" || (kind === "sidechain" && !noSource) ? stepPath() : pathOf(out));
  const withMakeup = $derived((kind === "compressor" || kind === "analog_comp") && makeup > 0.05 ? pathOf((x) => out(x) + makeup) : null);

  // ---- つかむ点 ----
  interface Handle {
    id: "threshold" | "amount";
    p: ParamView;
    /** 動かす向き */
    axis: "x" | "y";
    x: number;
    y: number;
    label: string;
    /** 動かした量(dB。右・上が正)から新しい値 */
    move: (from: number, dDb: number) => number;
  }
  const round1 = (v: number) => Number(v.toFixed(1));
  const handles = $derived.by((): Handle[] => {
    const list: Handle[] = [];
    const add = (id: Handle["id"], name: string, axis: "x" | "y", x: number, y: number, label: string, move: Handle["move"]) => {
      const p = byName.get(name);
      if (p) list.push({ id, p, axis, x: Math.min(W - 8, Math.max(8, xOf(x))), y: inside(yOf(y)), label, move });
    };
    const t = tr("スレッショルド", "Threshold");
    if (kind === "compressor" || kind === "analog_comp") {
      add("threshold", "threshold_db", "x", threshold, out(threshold), t, (v, d) => round1(v + d));
      add("amount", "ratio", "y", 0, out(0), tr("レシオ", "Ratio"), (v, d) => {
        // 曲線の右端(入力 0 dB)の出力を動かして、そこを通る比にする
        const r = ratioFromEnd(threshold - threshold / v + d, threshold, kind === "analog_comp" ? 1.5 : 1, 20);
        return r === null ? v : Number(r.toFixed(r < 10 ? 2 : 1));
      });
    } else if (kind === "limiter") {
      // 左へ動かす = 入力を持ち上げる = 小さい音から上限に当たる
      add("threshold", "input_db", "x", threshold, val("ceiling_db"), tr("入力", "Input"), (v, d) => round1(v - d));
      // 右端だと入力の点と重なる(初めの設定では 1 dB しか離れない)ので、上限の線の左の方に置く
      add("amount", "ceiling_db", "y", FLOOR * 0.8, val("ceiling_db"), tr("上限", "Ceiling"), (v, d) => round1(v + d));
    } else if (kind === "gate") {
      add("threshold", "threshold_db", "x", threshold, threshold, t, (v, d) => round1(v + d));
      const x = (Math.max(FLOOR, threshold) + FLOOR) / 2;
      add("amount", "range_db", "y", x, Math.max(FLOOR, out(x)), tr("レンジ", "Range"), (v, d) => round1(v - d));
    } else {
      add("threshold", "threshold_db", "x", threshold, threshold, t, (v, d) => round1(v + d));
      add("amount", "duck_db", "y", 0, -val("duck_db"), tr("沈み込みの深さ", "Depth"), (v, d) => round1(v - d));
    }
    // 重なったときは、しきい値の点を上に(しきい値が 0 dB の近くだと、比の点と同じ所に来る)
    return list.reverse();
  });

  let drag = $state.raw<{ id: string; x: number; y: number; from: number; moved: boolean; last: ParamChange[] } | null>(null);
  let hover = $state<string | null>(null);
  const me = {};
  onDestroy(() => edit.release(me));

  function clampTo(p: ParamView, v: number): number {
    if (p.range.kind !== "float" && p.range.kind !== "int") return v;
    return Math.min(p.range.max, Math.max(p.range.min, v));
  }
  const editLabel = (h: Handle) => tr(`${target} の ${fx.name} の${h.label}を変更`, `Change ${fx.name} ${h.label.toLowerCase()} on ${target}`);

  function onDown(e: PointerEvent, h: Handle) {
    if (e.button !== 0) return;
    (e.currentTarget as Element).setPointerCapture(e.pointerId);
    drag = { id: h.id, x: e.clientX, y: e.clientY, from: valueOf(h.p), moved: false, last: [] };
  }

  function onMove(e: PointerEvent, h: Handle) {
    const d = drag;
    if (!d || d.id !== h.id) return;
    const px = h.axis === "x" ? e.clientX - d.x : d.y - e.clientY;
    // 押しただけでは値を動かさない(ダブルクリックで戻すとき)
    if (!d.moved && Math.abs(px) < 3) return;
    if (!d.moved) edit.begin(me);
    const dDb = (px / (h.axis === "x" ? plotW : plotH)) * -FLOOR;
    const last = [{ p: h.p, value: clampTo(h.p, h.move(d.from, dDb)) }];
    drag = { ...d, moved: true, last };
    edit.preview(last);
  }

  function onUp(h: Handle) {
    const d = drag;
    drag = null;
    if (d?.moved) edit.commit(d.last, editLabel(h));
  }

  function abort() {
    const d = drag;
    drag = null;
    if (d?.moved) edit.cancel();
  }

  function reset(h: Handle) {
    if (h.p.range.kind !== "float" || valueOf(h.p) === h.p.range.default) return;
    edit.begin(me);
    edit.commit([{ p: h.p, value: h.p.range.default }], tr(`${target} の ${fx.name} の${h.label}を既定に戻す`, `Reset ${fx.name} ${h.label.toLowerCase()} on ${target}`));
  }

  function onKey(e: KeyboardEvent, h: Handle) {
    if (e.key === "Escape" && drag) {
      e.stopPropagation();
      abort();
      return;
    }
    const step = { ArrowLeft: -0.5, ArrowDown: -0.5, ArrowRight: 0.5, ArrowUp: 0.5 }[e.key];
    if (step === undefined || drag || e.ctrlKey || e.metaKey || e.altKey) return;
    e.preventDefault();
    e.stopPropagation();
    edit.commitLater([{ p: h.p, value: clampTo(h.p, h.move(valueOf(h.p), step)) }], editLabel(h));
  }

  // ---- 表示の文字 ----
  function text(h: Handle): string {
    const v = valueOf(h.p);
    return `${h.label} ${h.p.name === "ratio" ? `${v.toFixed(v < 10 ? 1 : 0)}:1` : `${v.toFixed(1)} dB`}`;
  }
  const tipHandle = $derived(handles.find((h) => h.id === (drag?.id ?? hover)));

  // ---- 下げている量 ----
  const GR_MAX = $derived(kind === "gate" ? 80 : 24);
  /** これより深く下げていたら色を変える(潰しすぎの目安。沈めるのが目的のサイドチェイン・ゲートは変えない) */
  const GR_WARN = 12;
  const gr = $derived(reduction ?? 0);
  const grPct = $derived(Math.min(100, (gr / GR_MAX) * 100));
  const hot = $derived((kind === "compressor" || kind === "limiter") && gr > GR_WARN);
</script>

<div class="dyn" style="--c:var(--fx-{fx.name})">
  <div class="plot" bind:clientWidth={W} style="height:{H}px">
    <svg width={W} height={H} role="group" aria-label={tr("入力と出力の大きさの関係", "Input/output curve")}>
      {#each GRID as db (db)}
        <line class="grid" x1={xOf(db)} x2={xOf(db)} y1="0" y2={H} />
        <line class="grid" x1="0" x2={W} y1={yOf(db)} y2={yOf(db)} />
        <text class="lbl" x={xOf(db) + 2} y={H - 2}>{db}</text>
      {/each}
      <line class="unity" x1={xOf(FLOOR)} y1={yOf(FLOOR)} x2={xOf(0)} y2={yOf(0)} />
      {#if kind === "compressor" && knee > 0.5}
        <rect class="knee" x={xOf(Math.max(FLOOR, threshold - knee / 2))} y="0" width={Math.max(0, xOf(Math.min(0, threshold + knee / 2)) - xOf(Math.max(FLOOR, threshold - knee / 2)))} height={H} />
      {/if}
      <line class="guide" x1={xOf(threshold)} x2={xOf(threshold)} y1="0" y2={H} />
      {#if kind === "limiter"}
        <line class="guide" x1="0" x2={W} y1={yOf(val("ceiling_db"))} y2={yOf(val("ceiling_db"))} />
      {/if}
      {#if withMakeup}
        <path class="curve makeup" d={withMakeup}><title>{tr("メイクアップを足した後", "After makeup gain")}</title></path>
      {/if}
      <path class="curve" d={curve} />
      {#each handles as h (h.id)}
        <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
        <g
          class="handle {h.axis}"
          class:sel={drag?.id === h.id}
          transform="translate({h.x} {h.y})"
          role="slider"
          tabindex="0"
          aria-label={h.label}
          aria-orientation={h.axis === "x" ? "horizontal" : "vertical"}
          aria-valuenow={valueOf(h.p)}
          aria-valuemin={h.p.range.kind === "float" ? h.p.range.min : undefined}
          aria-valuemax={h.p.range.kind === "float" ? h.p.range.max : undefined}
          aria-valuetext={text(h)}
          onpointerdown={(e) => onDown(e, h)}
          onpointermove={(e) => onMove(e, h)}
          onpointerup={() => onUp(h)}
          onpointercancel={abort}
          onpointerenter={() => (hover = h.id)}
          onpointerleave={() => (hover = null)}
          ondblclick={() => reset(h)}
          onkeydown={(e) => onKey(e, h)}
        >
          <circle class="hit" r="11" />
          <circle class="dot" r="6" />
        </g>
      {/each}
    </svg>
    {#if tipHandle}
      {@const x = Math.min(W - 62, Math.max(62, tipHandle.x))}
      <div class="tip" style="left:{x}px;top:{tipHandle.y > 40 ? tipHandle.y - 32 : tipHandle.y + 12}px">{text(tipHandle)}</div>
    {/if}
    {#if noSource}
      <div class="note">{tr("ソーストラックを選ぶと沈みます", "Choose a source track to duck")}</div>
    {/if}
    {#if kind === "sidechain" || (kind === "gate" && byName.get("source")?.current)}
      <span class="axis">{tr("横: ソースの大きさ", "x: source level")}</span>
    {/if}
  </div>
  <div
    class="gr"
    role="meter"
    aria-label={tr("ゲインリダクション", "Gain reduction")}
    aria-valuemin="0"
    aria-valuemax={GR_MAX}
    aria-valuenow={Number(gr.toFixed(1))}
    title={tr("今どれだけ下げているか(ゲインリダクション。再生中だけ動きます)", "How much it is turning down right now (gain reduction; moves during playback)")}
  >
    <div class="gr-t">GR</div>
    <div class="gr-bar" class:hot>
      <i style="height:{grPct}%"></i>
      {#each [0.25, 0.5, 0.75] as t (t)}<b style="top:{t * 100}%"></b>{/each}
    </div>
    <div class="gr-v" class:hot class:idle={reduction === null}>{gr >= 0.05 ? `-${gr.toFixed(1)}` : "0.0"}</div>
  </div>
</div>

<style>
  .dyn {
    display: flex;
    gap: 8px;
  }

  .plot {
    position: relative;
    flex: 1;
    min-width: 0;
    background: var(--bg-inset);
    border: 1px solid var(--border);
    border-radius: var(--r-sm);
    box-sizing: content-box;
  }

  svg {
    display: block;
    overflow: hidden;
    border-radius: var(--r-sm);
  }

  .grid {
    stroke: var(--white);
    stroke-opacity: 0.06;
  }

  .unity {
    stroke: var(--white);
    stroke-opacity: 0.3;
    stroke-dasharray: 4 4;
  }

  .guide {
    stroke: var(--accent);
    stroke-opacity: 0.45;
    stroke-dasharray: 2 3;
  }

  .knee {
    fill: var(--accent);
    fill-opacity: 0.07;
  }

  .lbl {
    font-size: 8px;
    fill: var(--text-faint);
    pointer-events: none;
    user-select: none;
  }

  .curve {
    fill: none;
    stroke: var(--c);
    stroke-width: 2;
    stroke-linejoin: round;
  }

  .curve.makeup {
    stroke-width: 1;
    stroke-dasharray: 4 3;
    stroke-opacity: 0.8;
  }

  .handle {
    touch-action: none;
    outline: none;
  }

  .handle.x {
    cursor: ew-resize;
  }

  .handle.y {
    cursor: ns-resize;
  }

  .hit {
    fill: transparent;
  }

  .dot {
    fill: var(--bg-raised);
    stroke: var(--accent);
    stroke-width: 2;
  }

  .handle:hover .dot,
  .handle.sel .dot {
    fill: var(--accent);
  }

  .handle:focus-visible .dot {
    stroke: var(--text);
  }

  .tip {
    position: absolute;
    transform: translateX(-50%);
    padding: 2px 6px;
    background: var(--bg-panel);
    border: 1px solid var(--accent-dim);
    border-radius: var(--r-sm);
    font-size: 10px;
    font-family: var(--mono);
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
    pointer-events: none;
    z-index: 1;
  }

  .note {
    position: absolute;
    inset: 8px 8px auto;
    font-size: 10px;
    color: var(--warn);
    pointer-events: none;
  }

  .axis {
    position: absolute;
    right: 5px;
    bottom: 12px;
    font-size: 8px;
    color: var(--text-faint);
    pointer-events: none;
  }

  .gr {
    width: 34px;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 3px;
  }

  .gr-t {
    font-size: 9px;
    color: var(--text-dim);
  }

  .gr-bar {
    position: relative;
    flex: 1;
    width: 12px;
    background: var(--bg-inset);
    border: 1px solid var(--border);
    border-radius: 3px;
    overflow: hidden;
  }

  .gr-bar i {
    position: absolute;
    inset: 0 0 auto;
    background: var(--accent);
    transition: height 0.1s linear;
  }

  .gr-bar.hot i {
    background: var(--warn);
  }

  .gr-bar b {
    position: absolute;
    left: 0;
    right: 0;
    height: 1px;
    background: var(--border-strong);
  }

  .gr-v {
    font-size: 10px;
    font-family: var(--mono);
    font-variant-numeric: tabular-nums;
    color: var(--accent);
  }

  .gr-v.hot {
    color: var(--warn);
  }

  .gr-v.idle {
    color: var(--text-faint);
  }
</style>
