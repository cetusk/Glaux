<script lang="ts">
  // EQ(eq / eq8)の周波数グラフ。番号の付いた点をつかんで、左右 = 周波数・上下 = ゲインを動かす。
  // 点の上のホイール = Q、ダブルクリック = そのバンドを素通しに戻す。形の計算は eqCurve.ts(裏側と同じ式)。
  import { onDestroy } from "svelte";
  import Icon from "./Icon.svelte";
  import { tr } from "./i18n.svelte";
  import {
    cutIsOff,
    F_MAX,
    F_MIN,
    fmtFreq,
    freqToX,
    hasGain,
    isHighCut,
    isLowCut,
    responseDb,
    roundFreq,
    xToFreq,
    type BandType,
    type EqBand,
  } from "./eqCurve";
  import type { GraphEdit, ParamChange } from "./graphEdit.svelte";
  import { transportStore } from "./transport.svelte";
  import type { EffectView, ParamView } from "./types";

  let {
    fx,
    target,
    edit,
    valueOf,
    onSet,
  }: {
    fx: EffectView;
    /** 履歴のラベル用の対象名(トラック名・マスター) */
    target: string;
    edit: GraphEdit;
    /** つまみの今の表示の値(動かしている間はその値) */
    valueOf: (p: ParamView) => number;
    /** 種類・有効のように、選んだらすぐ確定するもの */
    onSet: (p: ParamView, value: string | boolean) => void;
  } = $props();

  interface Band extends EqBand {
    i: number;
    /** チップに出す名前 */
    name: string;
    pFreq: ParamView;
    pGain?: ParamView;
    pQ?: ParamView;
    pType?: ParamView;
    pOn?: ParamView;
  }

  const byName = $derived(new Map(fx.params.map((p) => [p.name, p])));
  const isEq8 = $derived(fx.name === "eq8");

  const bands = $derived.by((): Band[] => {
    const num = (p: ParamView | undefined, or: number) => (p ? valueOf(p) : or);
    const out: Band[] = [];
    if (isEq8) {
      for (let n = 1; n <= 8; n++) {
        const at = (w: string) => byName.get(`b${n}_${w}`);
        const pFreq = at("freq");
        if (!pFreq) continue;
        const pGain = at("gain_db");
        const pQ = at("q");
        const stereo = String(at("stereo")?.current ?? "stereo");
        out.push({
          i: n - 1,
          name: `${n}`,
          type: String(at("type")?.current ?? "bell") as BandType,
          freq: valueOf(pFreq),
          gain: num(pGain, 0),
          q: num(pQ, 1),
          on: at("on")?.current !== false,
          stereo: stereo === "mid" || stereo === "side" ? stereo : "stereo",
          pFreq,
          pGain,
          pQ,
          pType: at("type"),
          pOn: at("on"),
        });
      }
      return out;
    }
    const fixed: [string, BandType, string, string | null, string | null][] = [
      [tr("ハイパス", "HPF"), "low_cut", "hp_freq", null, null],
      [tr("低域", "Low"), "low_shelf", "low_freq", "low_gain_db", null],
      [tr("中域", "Mid"), "bell", "mid_freq", "mid_gain_db", "mid_q"],
      [tr("高域", "High"), "high_shelf", "high_freq", "high_gain_db", null],
      [tr("ローパス", "LPF"), "high_cut", "lp_freq", null, null],
    ];
    fixed.forEach(([name, type, f, g, q], i) => {
      const pFreq = byName.get(f);
      if (!pFreq) return;
      const pGain = g ? byName.get(g) : undefined;
      const pQ = q ? byName.get(q) : undefined;
      out.push({ i, name, type, freq: valueOf(pFreq), gain: num(pGain, 0), q: num(pQ, Math.SQRT1_2), on: true, stereo: "stereo", pFreq, pGain, pQ });
    });
    return out;
  });

  // ---- 座標 ----
  const H = 150;
  const PAD_X = 10;
  const DB = 18;
  let W = $state(300);
  const plotW = $derived(Math.max(10, W - PAD_X * 2));
  const xOf = (f: number) => PAD_X + freqToX(f) * plotW;
  const yOf = (db: number) => H / 2 - (db / DB) * (H / 2);
  /** 点を置く高さ(ゲインの無い種類は 0 dB の線の上。枠の外に出る値は端に) */
  const handleY = (b: Band) => Math.min(H - 9, Math.max(9, yOf(b.pGain && hasGain(b.type) ? b.gain : 0)));

  // ---- 曲線 ----
  const sampleRate = $derived(transportStore.state.sample_rate || 48000);
  const outDb = $derived.by(() => {
    const p = byName.get("output_db");
    return p ? valueOf(p) : 0;
  });
  const freqs = $derived.by(() => {
    const n = Math.max(40, Math.round(plotW / 2));
    return Array.from({ length: n + 1 }, (_, i) => xToFreq(i / n));
  });
  function pathOf(list: EqBand[], out: number): string {
    // 枠の外(深いカットなど)は、少し外で止める(巨大な座標を描かない)
    return responseDb(list, freqs, sampleRate)
      .map((db, i) => `${i ? "L" : "M"}${xOf(freqs[i]).toFixed(1)} ${yOf(Math.max(-60, Math.min(60, db + out))).toFixed(1)}`)
      .join("");
  }
  const total = $derived(pathOf(bands.filter((b) => b.stereo === "stereo"), outDb));
  const area = $derived(`${total}L${xOf(F_MAX).toFixed(1)} ${yOf(0)}L${xOf(F_MIN).toFixed(1)} ${yOf(0)}Z`);
  /// ミッド・サイドだけに掛かるバンドがあれば、その側の合成も破線で出す
  const partial = $derived(
    (["mid", "side"] as const)
      .filter((part) => bands.some((b) => b.on && b.stereo === part))
      .map((part) => ({ part, d: pathOf(bands.filter((b) => b.stereo === "stereo" || b.stereo === part), outDb) })),
  );

  const DECADES = [10, 100, 1000, 10000];
  const F_LINES = DECADES.flatMap((d) => [1, 2, 3, 4, 5, 6, 7, 8, 9].map((k) => k * d)).filter((f) => f >= F_MIN && f <= F_MAX);
  const F_LABELS: [number, string][] = [
    [50, "50"],
    [100, "100"],
    [200, "200"],
    [500, "500"],
    [1000, "1k"],
    [2000, "2k"],
    [5000, "5k"],
    [10000, "10k"],
  ];

  // ---- 選ぶ・動かす ----
  let sel = $state(2);
  /// 点が重なったときに上に出すバンド(チップで選んだもの。つかんだ瞬間に並べ替えると、つかんだ点が外れるので分ける)
  let front = $state(2);
  const stacked = $derived([...bands].sort((a, b) => Number(a.i === front) - Number(b.i === front)));
  let hover = $state<number | null>(null);
  let drag = $state.raw<{ i: number; x: number; y: number; freq: number; gain: number; moved: boolean; last: ParamChange[] } | null>(null);
  const me = {};
  onDestroy(() => edit.release(me));

  const cur = $derived(bands.find((b) => b.i === sel) ?? bands[0]);
  const isOff = (b: Band) => !b.on || cutIsOff(b);

  function clampTo(p: ParamView, v: number): number {
    if (p.range.kind !== "float" && p.range.kind !== "int") return v;
    return Math.min(p.range.max, Math.max(p.range.min, v));
  }
  const bandLabel = (b: Band) => (isEq8 ? tr(`バンド ${b.name}`, `band ${b.name}`) : b.name);
  const editLabel = (b: Band) => tr(`${target} の ${fx.name} の${bandLabel(b)}を変更`, `Change ${fx.name} ${bandLabel(b)} on ${target}`);

  function moved(b: Band, freq: number, gain: number): ParamChange[] {
    const out: ParamChange[] = [{ p: b.pFreq, value: clampTo(b.pFreq, roundFreq(freq)) }];
    if (b.pGain && hasGain(b.type)) out.push({ p: b.pGain, value: clampTo(b.pGain, Number(gain.toFixed(1))) });
    return out;
  }

  function onDown(e: PointerEvent, b: Band) {
    if (e.button !== 0) return;
    sel = b.i;
    (e.currentTarget as Element).setPointerCapture(e.pointerId);
    drag = { i: b.i, x: e.clientX, y: e.clientY, freq: b.freq, gain: b.gain, moved: false, last: [] };
  }

  function onMove(e: PointerEvent, b: Band) {
    const d = drag;
    if (!d || d.i !== b.i) return;
    const dx = e.clientX - d.x;
    const dy = e.clientY - d.y;
    // 押しただけ(選ぶだけ・ダブルクリック)では値を動かさない
    if (!d.moved && Math.hypot(dx, dy) < 3) return;
    if (!d.moved) edit.begin(me);
    const last = moved(b, xToFreq(freqToX(d.freq) + dx / plotW), d.gain - (dy / H) * DB * 2);
    drag = { ...d, moved: true, last };
    edit.preview(last);
  }

  function onUp(b: Band) {
    const d = drag;
    drag = null;
    if (d?.moved) edit.commit(d.last, editLabel(b));
  }

  function abort() {
    const d = drag;
    drag = null;
    if (d?.moved) edit.cancel();
  }

  function onWheel(e: WheelEvent, b: Band) {
    // Q の無いバンドでは、いつもどおりパネルを送る
    if (!b.pQ || drag) return;
    e.preventDefault();
    e.stopPropagation();
    sel = b.i;
    const q = clampTo(b.pQ, Number((b.q * Math.exp(-e.deltaY * 0.0015)).toFixed(2)));
    edit.commitLater([{ p: b.pQ, value: q }], editLabel(b));
  }

  function reset(b: Band) {
    let c: ParamChange | null = null;
    if (b.pGain && hasGain(b.type)) c = { p: b.pGain, value: 0 };
    else if (isLowCut(b.type)) c = { p: b.pFreq, value: F_MIN };
    else if (isHighCut(b.type)) c = { p: b.pFreq, value: F_MAX };
    if (!c || valueOf(c.p) === c.value) return;
    edit.begin(me);
    edit.commit([c], tr(`${target} の ${fx.name} の${bandLabel(b)}を戻す`, `Reset ${fx.name} ${bandLabel(b)} on ${target}`));
  }

  function onKey(e: KeyboardEvent, b: Band) {
    if (e.key === "Escape" && drag) {
      e.stopPropagation();
      abort();
      return;
    }
    const step = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, 1], ArrowDown: [0, -1] }[e.key];
    if (!step || drag || e.ctrlKey || e.metaKey || e.altKey) return;
    e.preventDefault();
    e.stopPropagation();
    // 左右 = 1/12 オクターブ、上下 = 0.5 dB
    const c = step[0] !== 0 ? moved(b, b.freq * Math.pow(2, step[0] / 12), b.gain) : moved(b, b.freq, b.gain + step[1] * 0.5);
    edit.commitLater(c, editLabel(b));
  }

  // ---- 表示の文字 ----
  function readout(b: Band): string {
    const parts = [cutIsOff(b) ? tr("素通し", "Off") : fmtFreq(b.freq)];
    if (b.pGain && hasGain(b.type)) parts.push(`${b.gain > 0 ? "+" : ""}${b.gain.toFixed(1)} dB`);
    if (b.pQ) parts.push(`Q ${b.q.toFixed(2)}`);
    return parts.join(" · ");
  }
  const tipBand = $derived(bands.find((b) => b.i === (drag?.i ?? hover)));
  const TYPE_NAMES: Record<BandType, [string, string]> = {
    bell: ["ベル", "Bell"],
    low_shelf: ["低域シェルフ", "Low shelf"],
    high_shelf: ["高域シェルフ", "High shelf"],
    low_cut: ["ローカット 12dB", "Low cut 12 dB"],
    high_cut: ["ハイカット 12dB", "High cut 12 dB"],
    low_cut_24: ["ローカット 24dB", "Low cut 24 dB"],
    high_cut_24: ["ハイカット 24dB", "High cut 24 dB"],
    notch: ["ノッチ", "Notch"],
  };
  const typeChoices = $derived(cur?.pType?.range.kind === "enum" ? cur.pType.range.choices : []);
</script>

<div class="eqg" style="--c:var(--fx-{fx.name})">
  <div class="plot" bind:clientWidth={W} style="height:{H}px">
    <svg width={W} height={H} role="group" aria-label={tr("周波数特性", "Frequency response")}>
      {#each F_LINES as f (f)}
        <line class="grid" class:major={f === 100 || f === 1000 || f === 10000} x1={xOf(f)} x2={xOf(f)} y1="0" y2={H} />
      {/each}
      {#each [-12, -6, 6, 12] as db (db)}
        <line class="grid" x1="0" x2={W} y1={yOf(db)} y2={yOf(db)} />
      {/each}
      <line class="zero" x1="0" x2={W} y1={yOf(0)} y2={yOf(0)} />
      {#each F_LABELS as [f, t] (f)}
        <text class="lbl" x={xOf(f) + 2} y={H - 3}>{t}</text>
      {/each}
      {#each [-12, 12] as db (db)}
        <text class="lbl" x="2" y={yOf(db) - 2}>{db > 0 ? "+" : ""}{db}</text>
      {/each}
      <path class="area" d={area} />
      {#each partial as p (p.part)}
        <path class="part" d={p.d}><title>{p.part === "mid" ? tr("ミッド(真ん中)の合成", "Mid response") : tr("サイド(左右の広がり)の合成", "Side response")}</title></path>
      {/each}
      <path class="curve" d={total} />
      {#each stacked as b (b.i)}
        <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
        <g
          class="handle"
          class:sel={b.i === sel}
          class:off={isOff(b)}
          class:grabbing={drag?.i === b.i}
          transform="translate({xOf(b.freq)} {handleY(b)})"
          role="slider"
          tabindex="0"
          aria-label={tr(`${bandLabel(b)}(左右で周波数、上下でゲイン)`, `${bandLabel(b)} (left/right: frequency, up/down: gain)`)}
          aria-valuemin={F_MIN}
          aria-valuemax={F_MAX}
          aria-valuenow={Math.round(b.freq)}
          aria-valuetext={readout(b)}
          onpointerdown={(e) => onDown(e, b)}
          onpointermove={(e) => onMove(e, b)}
          onpointerup={() => onUp(b)}
          onpointercancel={abort}
          onpointerenter={() => (hover = b.i)}
          onpointerleave={() => (hover = null)}
          onfocus={() => (sel = b.i)}
          onwheel={(e) => onWheel(e, b)}
          ondblclick={() => reset(b)}
          onkeydown={(e) => onKey(e, b)}
        >
          <circle r="8" />
          <text y="3.5">{b.i + 1}</text>
        </g>
      {/each}
    </svg>
    {#if tipBand}
      {@const x = Math.min(W - 78, Math.max(78, xOf(tipBand.freq)))}
      {@const y = handleY(tipBand)}
      <div class="tip" style="left:{x}px;top:{y > 40 ? y - 34 : y + 14}px">{readout(tipBand)}</div>
    {/if}
  </div>
  <div class="chips">
    {#each bands as b (b.i)}
      <button
        class="chip"
        class:sel={b.i === sel}
        class:off={isOff(b)}
        onclick={() => (sel = front = b.i)}
        aria-pressed={b.i === sel}
        title={`${isEq8 ? `${bandLabel(b)}: ${tr(...TYPE_NAMES[b.type])}` : b.name} · ${b.on ? readout(b) : tr("切", "Off")}\n${tr(
          "グラフの点: ドラッグで周波数とゲイン / ホイールで Q / ダブルクリックで戻す",
          "Point on the graph: drag for frequency and gain / wheel for Q / double-click to reset",
        )}`}>{b.name}</button
      >
    {/each}
    {#if cur && !isEq8}<span class="read">{readout(cur)}</span>{/if}
  </div>
  {#if cur && isEq8}
    <div class="band">
      {#if cur.pOn}
        {@const pOn = cur.pOn}
        <button
          class="btn sm icon"
          class:on={cur.on}
          onclick={() => onSet(pOn, !cur.on)}
          title={cur.on ? tr("このバンドは有効(クリックで切る)", "Band is on (click to turn off)") : tr("このバンドは切ってある(クリックで有効に)", "Band is off (click to turn on)")}
          aria-label={tr("バンドの有効 / 無効", "Band on / off")}
          aria-pressed={cur.on}><Icon name="power" /></button
        >
      {/if}
      {#if cur.pType}
        {@const pType = cur.pType}
        <select value={cur.type} onchange={(e) => onSet(pType, e.currentTarget.value)} title={tr("バンドの種類", "Band type")} aria-label={tr("バンドの種類", "Band type")}>
          {#each typeChoices as c (c)}
            <option value={c}>{c in TYPE_NAMES ? tr(...TYPE_NAMES[c as BandType]) : c}</option>
          {/each}
        </select>
      {/if}
      <span class="read">{readout(cur)}</span>
    </div>
  {/if}
</div>

<style>
  .eqg {
    display: flex;
    flex-direction: column;
    gap: 5px;
  }

  .plot {
    position: relative;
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
    stroke-opacity: 0.05;
  }

  .grid.major {
    stroke-opacity: 0.12;
  }

  .zero {
    stroke: var(--white);
    stroke-opacity: 0.25;
  }

  .lbl {
    font-size: 8px;
    fill: var(--text-faint);
    pointer-events: none;
    user-select: none;
  }

  .area {
    fill: var(--c);
    fill-opacity: 0.18;
  }

  .curve,
  .part {
    fill: none;
    stroke: var(--c);
    stroke-width: 1.75;
    stroke-linejoin: round;
  }

  .part {
    stroke-width: 1;
    stroke-dasharray: 4 3;
  }

  .handle {
    cursor: grab;
    touch-action: none;
    outline: none;
  }

  .handle.grabbing {
    cursor: grabbing;
  }

  .handle circle {
    fill: var(--bg-raised);
    stroke: var(--c);
    stroke-width: 1.5;
  }

  .handle text {
    font-size: 10px;
    font-weight: 700;
    text-anchor: middle;
    fill: var(--text);
    pointer-events: none;
    user-select: none;
  }

  .handle:hover circle {
    fill: var(--border-strong);
  }

  .handle.off {
    opacity: 0.5;
  }

  .handle.sel {
    opacity: 1;
  }

  .handle.sel circle {
    fill: var(--accent);
    stroke: var(--accent);
  }

  .handle.sel text {
    fill: var(--text-on-color);
  }

  .handle:focus-visible circle {
    stroke: var(--text);
    stroke-width: 2;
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

  .chips,
  .band {
    display: flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
  }

  /* 値が横に入りきらない幅では、次の行に回す(切り詰めない) */
  .chips {
    flex-wrap: wrap;
  }

  .chips .read {
    flex: 1 0 auto;
  }

  .chip {
    min-width: 20px;
    height: 18px;
    padding: 0 6px;
    font-size: 10px;
    border-radius: var(--r-sm);
    white-space: nowrap;
  }

  .chip.off:not(.sel) {
    color: var(--text-faint);
  }

  .chip.sel {
    border-color: var(--accent);
    color: var(--accent);
  }

  .read {
    flex: 1;
    min-width: 0;
    text-align: right;
    font-size: 10px;
    font-family: var(--mono);
    font-variant-numeric: tabular-nums;
    color: var(--text-dim);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  select {
    height: 22px;
    background: var(--bg-inset);
    color: var(--text);
    border: 1px solid var(--border);
    border-radius: var(--r-sm);
    font-size: var(--fs-xs);
    padding: 0 4px;
    min-width: 0;
  }
</style>
