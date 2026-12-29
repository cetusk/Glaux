<script lang="ts">
  // 音声クリップのスペクトル編集: スペクトルの絵(横 = 時間、縦 = 高さ)の上を囲んで、その時間 × 帯域だけを
  // 下げる・持ち上げる・そこだけ残す。適用すると新しい素材に差し替わり、1 回の undo で戻る
  import { onDestroy } from "svelte";
  import * as api from "./api";
  import { barAtTick, buildBars, formatSeconds, secondsToTick, tickToSeconds } from "./barMap";
  import Icon from "./Icon.svelte";
  import { tr } from "./i18n.svelte";
  import { shouldYieldKey } from "./keys";
  import { color, rgbOf } from "./palette";
  import type { AudioClip, Project } from "./types";

  let {
    project,
    clip,
    playheadTick,
    playing,
    onClose,
  }: {
    project: Project;
    clip: AudioClip;
    playheadTick: number;
    playing: boolean;
    onClose: () => void;
  } = $props();

  type Mode = "attenuate" | "boost" | "isolate";

  const ROWS = 160;
  const MAX_COLS = 512;
  /// 絵の周りの余白(軸の文字)
  const PAD = { left: 40, right: 8, top: 18, bottom: 18 };
  const LOW = 20;
  const HIGH = 20000;
  /// 絵の濃さの範囲(dBFS。届く値は 0 = −100、255 = 0)
  const SHADE = { lo: -92, hi: -8 };

  const clipEnd = $derived(clip.start + clip.length);

  // ---- 見えている範囲と絵 ----

  /// 拡大している時間の範囲(null = クリップ全体)
  let zoom = $state<{ start: number; end: number } | null>(null);
  const view = $derived.by(() => {
    const start = Math.max(clip.start, zoom?.start ?? clip.start);
    const end = Math.min(clipEnd, zoom?.end ?? clipEnd);
    return end > start ? { start, end } : { start: clip.start, end: clipEnd };
  });

  let cssW = $state(0);
  let cssH = $state(0);
  const plotW = $derived(Math.max(1, cssW - PAD.left - PAD.right));
  const plotH = $derived(Math.max(1, cssH - PAD.top - PAD.bottom));

  let picture = $state.raw<{ image: HTMLCanvasElement; start: number; end: number } | null>(null);
  let loading = $state(false);
  let error = $state<string | null>(null);
  let busy = $state(false);

  /// 音の中身に関わる設定(変わったら絵を取り直す。編集・undo・AI の変更も含む)
  const soundKey = $derived(JSON.stringify([clip, project.tempo_map]));
  const cols = $derived(cssW === 0 ? 0 : Math.min(MAX_COLS, Math.round(plotW)));
  let asked = 0;
  $effect(() => {
    void soundKey;
    const { start, end } = view;
    if (cols === 0) return;
    const my = ++asked;
    loading = true;
    api
      .clipSpectrogram(clip.id, { startTick: start, endTick: end }, cols, ROWS)
      .then((g) => {
        if (my !== asked) return;
        picture = { image: paint(g), start: g.start_tick, end: g.end_tick };
      })
      .catch((e) => {
        if (my === asked) error = String(e);
      })
      .finally(() => {
        if (my === asked) loading = false;
      });
  });

  /// 濃さ(0〜255)→ 色。app.css の --spec-0(静か)〜 --spec-4(大きい)の間をつなぐ
  function shades(): Uint8ClampedArray {
    const stops = [0, 1, 2, 3, 4].map((i) => rgbOf(`--spec-${i}`).split(",").map(Number));
    const out = new Uint8ClampedArray(256 * 4);
    for (let v = 0; v < 256; v++) {
      const db = (v / 255) * 100 - 100;
      const t = Math.min(1, Math.max(0, (db - SHADE.lo) / (SHADE.hi - SHADE.lo))) * (stops.length - 1);
      const i = Math.min(stops.length - 2, Math.floor(t));
      for (let c = 0; c < 3; c++) out[v * 4 + c] = stops[i][c] + (stops[i + 1][c] - stops[i][c]) * (t - i);
      out[v * 4 + 3] = 255;
    }
    return out;
  }

  function paint(g: api.ClipSpectrogram): HTMLCanvasElement {
    const bytes = Uint8Array.from(atob(g.data), (c) => c.charCodeAt(0));
    const el = document.createElement("canvas");
    el.width = g.cols;
    el.height = g.rows;
    const ctx = el.getContext("2d")!;
    const img = ctx.createImageData(g.cols, g.rows);
    const lut = shades();
    for (let x = 0; x < g.cols; x++) {
      for (let r = 0; r < g.rows; r++) {
        const v = bytes[x * g.rows + r] * 4;
        // 低い方が下
        const at = ((g.rows - 1 - r) * g.cols + x) * 4;
        for (let c = 0; c < 4; c++) img.data[at + c] = lut[v + c];
      }
    }
    ctx.putImageData(img, 0, 0);
    return el;
  }

  // ---- 位置の変換(絵の左上からの px) ----

  const xOf = (tick: number) => ((tick - view.start) / (view.end - view.start)) * plotW;
  const tickOf = (x: number) => view.start + (Math.min(plotW, Math.max(0, x)) / plotW) * (view.end - view.start);
  const yOf = (hz: number) => (1 - Math.log(Math.min(HIGH, Math.max(LOW, hz)) / LOW) / Math.log(HIGH / LOW)) * plotH;
  const hzOf = (y: number) => LOW * (HIGH / LOW) ** (1 - Math.min(plotH, Math.max(0, y)) / plotH);
  const secondsOf = (tick: number) => tickToSeconds(project.tempo_map, tick, project.ppq);

  const bars = $derived(buildBars(project, clipEnd));

  let canvas: HTMLCanvasElement | undefined = $state();
  $effect(() => {
    const c = canvas;
    if (!c || cssW <= 0 || cssH <= 0) return;
    const dpr = window.devicePixelRatio || 1;
    c.width = Math.round(cssW * dpr);
    c.height = Math.round(cssH * dpr);
    const g = c.getContext("2d")!;
    g.setTransform(c.width / cssW, 0, 0, c.height / cssH, 0, 0);
    g.clearRect(0, 0, cssW, cssH);
    g.save();
    g.beginPath();
    g.rect(PAD.left, PAD.top, plotW, plotH);
    g.clip();
    g.fillStyle = color("--spec-0");
    g.fillRect(PAD.left, PAD.top, plotW, plotH);
    if (picture) {
      // 拡大を変えた直後は、手元の絵を新しい範囲に合わせて置いておく
      const x0 = xOf(picture.start);
      g.drawImage(picture.image, PAD.left + x0, PAD.top, xOf(picture.end) - x0, plotH);
    }
    g.restore();

    g.font = `10px ${getComputedStyle(c).fontFamily}`;
    g.lineWidth = 1;
    const line = (x0: number, y0: number, x1: number, y1: number) => {
      g.beginPath();
      g.moveTo(x0, y0);
      g.lineTo(x1, y1);
      g.stroke();
    };
    // 高さ(Hz)
    g.textAlign = "right";
    g.textBaseline = "middle";
    for (const hz of [20, 50, 100, 200, 500, 1000, 2000, 5000, 10000, 20000]) {
      const y = PAD.top + yOf(hz);
      g.strokeStyle = color("--white", 0.12);
      line(PAD.left, y, PAD.left + plotW, y);
      g.fillStyle = color("--text-dim");
      g.fillText(hz >= 1000 ? `${hz / 1000}k` : `${hz}`, PAD.left - 5, y);
    }
    // 小節(上)
    g.textAlign = "left";
    let free = -Infinity;
    for (const b of bars) {
      if (b.tick < view.start || b.tick > view.end) continue;
      const x = PAD.left + xOf(b.tick);
      g.strokeStyle = color("--white", 0.18);
      line(x, PAD.top, x, PAD.top + plotH);
      if (x < free || x > PAD.left + plotW - 12) continue;
      g.fillStyle = color("--text-dim");
      g.fillText(`${b.index + 1}`, x + 2, PAD.top / 2);
      free = x + 34;
    }
    // 秒(下。曲の頭から)
    const [s0, s1] = [secondsOf(view.start), secondsOf(view.end)];
    const step = [0.1, 0.2, 0.5, 1, 2, 5, 10, 20, 30, 60, 120, 300].find((v) => ((s1 - s0) / v) * 48 <= plotW) ?? 600;
    g.textAlign = "center";
    for (let k = Math.ceil(s0 / step); k * step <= s1; k++) {
      const x = PAD.left + xOf(secondsToTick(project.tempo_map, k * step, project.ppq));
      g.strokeStyle = color("--border-strong");
      line(x, PAD.top + plotH, x, PAD.top + plotH + 4);
      if (x < PAD.left + 12 || x > PAD.left + plotW - 12) continue;
      g.fillStyle = color("--text-dim");
      g.fillText(formatSeconds(k * step), x, PAD.top + plotH + 11);
    }
  });

  // ---- 範囲(時間 × 帯域) ----

  let region = $state<{ start: number; end: number; low: number; high: number } | null>(null);
  let dragFrom: { x: number; y: number; moved: boolean } | null = null;

  function point(e: PointerEvent): { x: number; y: number } {
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    return { x: e.clientX - r.left, y: e.clientY - r.top };
  }

  function onDown(e: PointerEvent) {
    if (e.button !== 0 || busy) return;
    dragFrom = { ...point(e), moved: false };
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }

  function onMove(e: PointerEvent) {
    const d = dragFrom;
    if (!d) return;
    const p = point(e);
    if (!d.moved && Math.hypot(p.x - d.x, p.y - d.y) < 4) return;
    d.moved = true;
    region = {
      start: Math.round(tickOf(Math.min(d.x, p.x))),
      end: Math.round(tickOf(Math.max(d.x, p.x))),
      low: hzOf(Math.max(d.y, p.y)),
      high: hzOf(Math.min(d.y, p.y)),
    };
  }

  function onUp() {
    // 動かさずに離した: 選択を外す
    if (dragFrom && !dragFrom.moved) region = null;
    dragFrom = null;
  }

  const box = $derived.by(() => {
    if (!region) return null;
    const [x0, x1] = [xOf(region.start), xOf(region.end)].map((x) => Math.min(plotW, Math.max(0, x)));
    const [y0, y1] = [yOf(region.high), yOf(region.low)];
    return { left: x0, width: x1 - x0, top: y0, height: y1 - y0 };
  });
  const headX = $derived(playheadTick >= view.start && playheadTick <= view.end ? xOf(playheadTick) : null);

  function place(tick: number): string {
    const b = barAtTick(bars, tick);
    const beat = (tick - b.tick) / ((project.ppq * 4) / b.den) + 1;
    return `${b.index + 1}.${beat.toFixed(1)}`;
  }

  function setHz(which: "low" | "high", e: Event) {
    const el = e.currentTarget as HTMLInputElement;
    const v = Number(el.value);
    if (region && el.value !== "" && Number.isFinite(v)) {
      const next = { ...region, [which]: Math.min(HIGH, Math.max(LOW, v)) };
      if (next.low < next.high) region = next;
    }
    el.value = String(Math.round(region?.[which] ?? 0));
  }

  const wholeTime = () => region && (region = { ...region, start: clip.start, end: clipEnd });
  const wholeBand = () => region && (region = { ...region, low: LOW, high: HIGH });

  // ---- 変え方 ----

  let mode = $state<Mode>("attenuate");
  /// 変える量の大きさ(dB)。変え方ごとに覚える
  let amounts = $state<Record<Mode, number>>({ attenuate: 60, boost: 6, isolate: 60 });
  const LIMITS: Record<Mode, { min: number; max: number; presets: number[] }> = {
    attenuate: { min: 1, max: 80, presets: [60, 24, 12] },
    boost: { min: 1, max: 24, presets: [3, 6, 12] },
    isolate: { min: 6, max: 80, presets: [60, 24, 12] },
  };
  const signed = (db: number) => (mode === "boost" ? `+${db}` : `−${db}`);
  const modes = $derived<{ id: Mode; icon: "volume-x" | "volume-2" | "target"; name: string; tip: string }[]>([
    { id: "attenuate", icon: "volume-x", name: tr("減衰", "Attenuate"), tip: tr("囲んだ時間 × 帯域を下げる(−60 dB でほぼ消える)", "Lower the selected time × band (−60 dB nearly removes it)") },
    { id: "boost", icon: "volume-2", name: tr("持ち上げ", "Boost"), tip: tr("囲んだ時間 × 帯域を上げる", "Raise the selected time × band") },
    {
      id: "isolate",
      icon: "target",
      name: tr("この帯域だけ残す", "Keep only this band"),
      tip: tr("囲んだ時間の、帯域の外を下げる(譜起こしの前に 1 つの楽器だけにする など)", "Lower everything outside the band within the selected time (e.g. isolate one instrument before transcribing)"),
    },
  ]);

  const edit = $derived<api.AudioClipEdit | null>(
    region && region.end > region.start && region.high > region.low
      ? { action: "spectral_edit", startTick: region.start, endTick: region.end, lowHz: region.low, highHz: region.high, mode, gainDb: amounts[mode] }
      : null,
  );

  // ---- 試聴(曲は変えず、エンジンにだけ編集後の音を渡す) ----

  let previewing = $state(false);
  let previewBusy = $state(false);
  /// いま試聴に送ってある編集(空 = 元の音)
  let sentKey = "";
  let timer: ReturnType<typeof setTimeout> | undefined;

  async function sendPreview(e: api.AudioClipEdit) {
    const key = JSON.stringify([e, soundKey]);
    if (key === sentKey) return;
    sentKey = key;
    previewBusy = true;
    try {
      await api.previewAudioEdit([clip.id], e);
    } catch (err) {
      error = String(err);
      previewing = false;
    } finally {
      previewBusy = false;
    }
  }

  function stopPreview() {
    clearTimeout(timer);
    if (!sentKey) return;
    sentKey = "";
    api.previewEdit([]);
  }

  async function togglePreview() {
    if (previewing) {
      previewing = false;
      return;
    }
    if (!edit || !region) return;
    const from = region.start;
    error = null;
    previewing = true;
    await sendPreview(edit);
    if (!previewing) return;
    await api.transportSeek(from).catch(() => {});
    if (!playing) await api.transportPlay().catch(() => {});
  }

  // 試聴中に範囲・量を変えたら、手が止まってから音に反映する。切ったら元の音へ
  $effect(() => {
    const e = edit;
    void soundKey;
    if (!previewing || !e) {
      stopPreview();
      return;
    }
    clearTimeout(timer);
    timer = setTimeout(() => void sendPreview(e), 250);
    return () => clearTimeout(timer);
  });
  onDestroy(stopPreview);

  // ---- 適用 ----

  async function apply() {
    if (!edit || busy) return;
    const e = edit;
    busy = true;
    error = null;
    clearTimeout(timer);
    // 確定した曲がエンジンに渡るので、うまくいけば試聴を戻す必要は無い
    const had = sentKey !== "";
    sentKey = "";
    previewing = false;
    try {
      await api.editAudioClip([clip.id], e);
    } catch (err) {
      error = String(err);
      if (had) api.previewEdit([]);
    } finally {
      busy = false;
    }
  }

  // 開いている間は、タイムラインのキー操作(Delete でクリップを消す など)へ渡さない。再生と undo / redo だけ通す
  $effect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        if (!busy) onClose();
        return;
      }
      if (shouldYieldKey(e)) return;
      const mod = e.ctrlKey || e.metaKey;
      if (e.code === "Space" || (mod && (e.code === "KeyZ" || e.code === "KeyY"))) return;
      e.stopPropagation();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  });
</script>

<!-- svelte-ignore a11y_click_events_have_key_events -->
<div class="backdrop" role="presentation" onclick={() => !busy && onClose()}></div>
<div class="panel" role="dialog" aria-modal="true" aria-label={tr("スペクトル編集", "Spectral edit")}>
  <div class="head">
    <h2><Icon name="audio-waveform" />{tr("スペクトル編集", "Spectral edit")}<small>{clip.name}</small></h2>
    <button class="btn sm icon ghost" onclick={onClose} disabled={busy} title={tr("閉じる(Esc)", "Close (Esc)")} aria-label={tr("閉じる", "Close")}><Icon name="x" /></button>
  </div>
  <div class="hint">
    {tr(
      "絵の上をドラッグして、変えたい所を囲みます(横 = 時間、縦 = 音の高さ。明るいほど大きい音)。囲んだ時間の外の音は変わりません。",
      "Drag on the picture to select what to change (across = time, up = pitch, brighter = louder). Sound outside the selected time is untouched.",
    )}
  </div>

  <div class="graph" bind:clientWidth={cssW} bind:clientHeight={cssH}>
    <canvas bind:this={canvas}></canvas>
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div
      class="plot"
      style="left:{PAD.left}px;top:{PAD.top}px;width:{plotW}px;height:{plotH}px"
      onpointerdown={onDown}
      onpointermove={onMove}
      onpointerup={onUp}
      onpointercancel={onUp}
    >
      {#if box}
        <div class="box" class:isolate={mode === "isolate"} style="left:{box.left}px;top:{box.top}px;width:{box.width}px;height:{box.height}px"></div>
      {/if}
      {#if headX !== null}<div class="playhead" style="left:{headX}px"></div>{/if}
      {#if loading || busy}
        <div class="busy"><Icon name="loader-circle" size={14} />{busy ? tr("適用しています…", "Applying…") : tr("絵を作っています…", "Drawing…")}</div>
      {/if}
    </div>
  </div>

  <div class="row range">
    {#if region}
      <span class="value" title={tr("時間の範囲(小節.拍)", "Time range (bar.beat)")}>{place(region.start)} – {place(region.end)}</span>
      <span class="dim">{(secondsOf(region.end) - secondsOf(region.start)).toFixed(2)} {tr("秒", "s")}</span>
      <span class="band">
        <input type="number" min={LOW} max={HIGH} value={Math.round(region.low)} onchange={(e) => setHz("low", e)} aria-label={tr("帯域の下の端(Hz)", "Band low edge (Hz)")} />
        –
        <input type="number" min={LOW} max={HIGH} value={Math.round(region.high)} onchange={(e) => setHz("high", e)} aria-label={tr("帯域の上の端(Hz)", "Band high edge (Hz)")} /> Hz
      </span>
      <button class="btn sm" onclick={wholeTime} title={tr("帯域はそのまま、クリップの頭から終わりまでを選ぶ", "Keep the band and select the whole clip in time")}>{tr("時間を全体に", "Whole time")}</button>
      <button class="btn sm" onclick={wholeBand} title={tr("時間はそのまま、全部の高さを選ぶ", "Keep the time and select all frequencies")}>{tr("帯域を全体に", "Whole band")}</button>
    {:else}
      <span class="dim">{tr("まだ囲んでいません", "Nothing selected")}</span>
    {/if}
    <span class="spacer"></span>
    <button
      class="btn sm icon"
      disabled={!region}
      onclick={() => region && region.end > region.start && (zoom = { start: region.start, end: region.end })}
      title={tr("選んだ時間を拡大", "Zoom to the selected time")}
      aria-label={tr("選んだ時間を拡大", "Zoom to the selected time")}><Icon name="zoom-in" /></button
    >
    <button class="btn sm icon" disabled={!zoom} onclick={() => (zoom = null)} title={tr("クリップ全体を表示", "Show the whole clip")} aria-label={tr("クリップ全体を表示", "Show the whole clip")}
      ><Icon name="zoom-out" /></button
    >
  </div>

  <div class="row">
    <div class="modes" role="group" aria-label={tr("変え方", "What to do")}>
      {#each modes as m (m.id)}
        <button class="btn" class:on={mode === m.id} aria-pressed={mode === m.id} title={m.tip} onclick={() => (mode = m.id)}><Icon name={m.icon} />{m.name}</button>
      {/each}
    </div>
    <label class="amount">
      <span>{mode === "isolate" ? tr("帯域の外", "Outside") : tr("量", "Amount")}</span>
      <input type="range" min={LIMITS[mode].min} max={LIMITS[mode].max} step="1" bind:value={amounts[mode]} />
      <output>{signed(amounts[mode])} dB</output>
    </label>
    {#each LIMITS[mode].presets as p (p)}
      <button class="btn sm" class:on={amounts[mode] === p} aria-pressed={amounts[mode] === p} onclick={() => (amounts[mode] = p)}>{signed(p)}</button>
    {/each}
  </div>

  {#if error}<div class="warn">{error}</div>{/if}

  <div class="row">
    <span class="dim">{tr("適用しても元の素材は残り、Ctrl+Z で戻せます", "The original audio is kept; Ctrl+Z undoes it")}</span>
    <span class="spacer"></span>
    <button
      class="btn"
      class:on={previewing}
      disabled={!edit || busy}
      aria-pressed={previewing}
      onclick={togglePreview}
      title={tr("曲を変えずに、編集後の音を選んだ所から鳴らす。もう一度押すと元の音に戻る", "Plays the edited sound from the selection without changing the song. Press again for the original sound")}
      ><Icon name={previewBusy ? "loader-circle" : "headphones"} />{previewing ? tr("試聴中(押すと元の音)", "Previewing (press for original)") : tr("試聴", "Preview")}</button
    >
    <button class="btn primary" disabled={!edit || busy} onclick={apply}><Icon name="check" />{tr("適用", "Apply")}</button>
  </div>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    z-index: 29;
    background: var(--shade-45);
  }

  .panel {
    position: fixed;
    z-index: 30;
    top: 48px;
    left: 50%;
    transform: translateX(-50%);
    width: min(1040px, calc(100vw - 32px));
    max-height: calc(100vh - 64px);
    overflow-y: auto;
    background: var(--bg-panel);
    border: 1px solid var(--border);
    border-radius: var(--r-lg);
    box-shadow: var(--shadow-pop);
    padding: 14px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .head {
    display: flex;
    justify-content: space-between;
    align-items: center;
  }

  h2 {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 0;
    font-size: var(--fs-lg);
  }

  h2 small {
    font-size: var(--fs-sm);
    font-weight: normal;
    color: var(--text-dim);
  }

  h2 :global(.icon) {
    color: var(--accent);
  }

  .hint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    line-height: 1.5;
  }

  .graph {
    position: relative;
    flex: none;
    height: clamp(180px, 46vh, 420px);
    background: var(--bg-inset);
    border: 1px solid var(--border);
    border-radius: var(--r-md);
    overflow: hidden;
  }

  canvas {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
  }

  .plot {
    position: absolute;
    overflow: hidden;
    cursor: crosshair;
    touch-action: none;
  }

  .box {
    position: absolute;
    border: 1px solid var(--spec-select);
    background: color-mix(in srgb, var(--spec-select) 18%, transparent);
    pointer-events: none;
  }

  /* 帯域だけを残すとき: 同じ時間の、囲みの外(下げる側)を暗くする */
  .box.isolate {
    background: none;
  }

  .box.isolate::before,
  .box.isolate::after {
    content: "";
    position: absolute;
    left: 0;
    right: 0;
    height: 1000px;
    background: var(--shade-55);
  }

  .box.isolate::before {
    bottom: 100%;
  }

  .box.isolate::after {
    top: 100%;
  }

  .playhead {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 1px;
    background: var(--accent);
    pointer-events: none;
  }

  .busy {
    position: absolute;
    top: 6px;
    right: 6px;
    display: flex;
    align-items: center;
    gap: 5px;
    padding: 3px 8px;
    border-radius: var(--r-sm);
    font-size: var(--fs-xs);
    color: var(--white);
    background: var(--shade-60);
    pointer-events: none;
  }

  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-sm);
  }

  .range {
    min-height: 28px;
  }

  .spacer {
    flex: 1;
  }

  .value,
  output {
    font-family: var(--mono);
  }

  .dim {
    color: var(--text-dim);
  }

  input[type="number"] {
    width: 72px;
  }

  .modes {
    display: flex;
    gap: 4px;
  }

  .amount {
    display: flex;
    align-items: center;
    gap: 8px;
    color: var(--text-dim);
  }

  .amount input {
    accent-color: var(--accent);
  }

  .amount output {
    min-width: 58px;
    color: var(--text);
  }

  .warn {
    color: var(--warn);
    font-size: var(--fs-sm);
  }
</style>
