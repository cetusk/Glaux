<script lang="ts">
  // ミキサーの右端の「モニター」列: ゴニオメーター(左右の広がりの形)・相関メーター・ラウドネス(LUFS)と True Peak・
  // スペクトル(1/3 オクターブ、傾き付き)・聴き方の切り替え。
  // 聴き方(モノ・サイド・入替・クロスフィード)は出力デバイスへの音だけに掛かり、書き出しには入らない。
  import { untrack } from "svelte";
  import * as api from "./api";
  import Icon from "./Icon.svelte";
  import { tr } from "./i18n.svelte";
  import { soundEditorStore } from "./selection.svelte";
  import { pollTransport, transportStore } from "./transport.svelte";
  import type { MonitorMode, SpeakerSim } from "./types";
  import { color } from "./palette";

  const MODES: { id: MonitorMode; label: string; title: string }[] = $derived([
    { id: "stereo", label: tr("ステレオ", "Stereo"), title: tr("そのまま聴く", "Listen as is") },
    {
      id: "mono",
      label: tr("モノ", "Mono"),
      title: tr(
        "左右を足して聴く(スマホのスピーカーなど、モノラルで鳴らしたときに音が消えないかの確認)",
        "Sum left and right (check nothing disappears on mono playback, e.g. phone speakers)",
      ),
    },
    {
      id: "side",
      label: tr("サイド", "Side"),
      title: tr("左右の差だけを聴く(広がり・リバーブ・位相のずれの確認)", "Listen to the L/R difference only (check width, reverb, phase issues)"),
    },
    {
      id: "swap",
      label: tr("入替", "Swap"),
      title: tr("左右を入れ替える(耳や部屋の癖を打ち消して、左右の偏りを確かめる)", "Swap L/R (cancel ear/room bias to check left-right balance)"),
    },
  ]);

  const mode = $derived(transportStore.state.monitor?.mode ?? "stereo");
  const crossfeed = $derived(transportStore.state.monitor?.crossfeed ?? false);
  const speaker = $derived<SpeakerSim>(transportStore.state.monitor?.speaker ?? "off");
  const SPEAKERS: { id: SpeakerSim; label: string; title: string }[] = $derived([
    { id: "off", label: tr("なし", "Off"), title: tr("そのまま", "As is") },
    {
      id: "phone",
      label: tr("スマホ", "Phone"),
      title: tr(
        "スマホの内蔵スピーカーで鳴らしたときの聞こえ方(モノラル、低音と高音が出ない)。低音が消えてもベースやキックが聞こえるかの確認に",
        "How it sounds on a phone speaker (mono, no lows or highs). Check bass and kick still come through without low end",
      ),
    },
    {
      id: "laptop",
      label: "PC",
      title: tr(
        "ノート PC の内蔵スピーカーで鳴らしたときの聞こえ方(左右が狭く、低音が出ない)",
        "How it sounds on laptop speakers (narrow stereo, no lows)",
      ),
    },
    {
      id: "front",
      label: tr("前", "Front"),
      title: tr(
        "ヘッドホンで、前に置いた 2 本のスピーカー(左右 30°)で聴いているように。頭の模型で左右の耳への時間差と頭の陰を計算する(ヘッドホン特有の頭の中で鳴る感じをやわらげる)",
        "On headphones, sound like two speakers in front (±30°). A head model computes interaural delay and head shadow (eases the in-head feel of headphones)",
      ),
    },
  ]);
  function setSpeaker(s: SpeakerSim) {
    api
      .transportSetSpeaker(s)
      .then(() => pollTransport())
      .catch(() => {});
  }
  const corr = $derived(transportStore.state.levels?.correlation ?? null);
  /// 音色エディタに覆われている間は、読みにも行かず描きもしない
  const covered = $derived(soundEditorStore.trackId != null);

  // 相関は表示だけなめらかに(問い合わせの間隔ごとに跳ねないように)
  let shownCorr = $state<number | null>(null);
  $effect(() => {
    if (covered) return;
    void transportStore.seq;
    const c = corr;
    // 前の値は読むだけ(依存にすると自分の書き込みで回り続ける)
    const prev = untrack(() => shownCorr);
    shownCorr = c === null ? null : prev === null ? c : prev + (c - prev) * 0.35;
  });

  // ---- ラウドネス ----
  const loud = $derived(transportStore.state.loudness);
  const fmt = (v: number | null | undefined) => (v === null || v === undefined ? "—" : v.toFixed(1));
  function resetLoudness() {
    api
      .transportResetLoudness()
      .then(() => pollTransport())
      .catch(() => {});
  }

  // ---- スペクトル ----
  let specCanvas = $state<HTMLCanvasElement | undefined>(undefined);
  const SPEC_H = 64;
  /** 傾き(dB/oct)。ミックスのふつうのスペクトルは高域ほど下がるので、持ち上げて平らに見えるように。
   *  帯域ごとのエネルギーに掛けるので 1.5(FFT の密度で表示する解析器の定番の 4.5dB/oct と同じ見え方。
   *  ピンクノイズは帯域ごとのエネルギーが平らで、密度では -3dB/oct になる分の差) */
  const TILT = 1.5;
  let hold: number[] = [];
  function drawSpectrum(bands: number[], db: number[], dt: number) {
    const c = specCanvas;
    const g = c?.getContext("2d");
    if (!c || !g) return;
    const dpr = window.devicePixelRatio || 1;
    if (c.width !== SIZE * dpr) {
      c.width = SIZE * dpr;
      c.height = SPEC_H * dpr;
    }
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, SIZE, SPEC_H);
    const n = db.length;
    const bw = SIZE / n;
    const y = (v: number) => SPEC_H * (1 - Math.max(0, Math.min(1, (v + 60) / 60)));
    // 目盛り(-12 / -24 / -36 / -48 dB)
    g.strokeStyle = color("--white", 0.06);
    for (const v of [-12, -24, -36, -48]) {
      g.beginPath();
      g.moveTo(0, y(v));
      g.lineTo(SIZE, y(v));
      g.stroke();
    }
    if (hold.length !== n) hold = db.map(() => -120);
    for (let i = 0; i < n; i++) {
      const v = db[i] + TILT * Math.log2(bands[i] / 1000);
      hold[i] = Math.max(v, hold[i] - 10 * dt);
      g.fillStyle = color("--mon-trace", 0.6);
      g.fillRect(i * bw + 0.5, y(v), bw - 1, SPEC_H - y(v));
      g.fillStyle = color("--white", 0.5);
      g.fillRect(i * bw + 0.5, y(hold[i]), bw - 1, 1);
    }
  }

  function setMode(m: MonitorMode, xf = crossfeed) {
    api
      .transportSetMonitor(m, xf)
      .then(() => pollTransport())
      .catch(() => {});
  }

  // ---- ゴニオメーター ----
  let canvas = $state<HTMLCanvasElement | undefined>(undefined);
  const SIZE = 116;
  /** 止まっている輪をまた回す(輪ができるまでは何もしない) */
  let wake: (() => void) | null = null;
  // 再生・音の出始め(外の MIDI キーボードなど)・覆いが外れたときに動かし始める
  // (真偽だけを見る。音量そのものに依存すると、問い合わせのたびに回し直してしまう)
  const playing = $derived(transportStore.state.playing);
  const audible = $derived((transportStore.state.levels?.master ?? -120) > -90);
  const available = $derived(transportStore.state.available);
  $effect(() => {
    void playing;
    void audible;
    if (available && !covered) untrack(() => wake?.());
  });
  $effect(() => {
    const c = canvas;
    if (!c) return;
    let stopped = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let scale = 1;
    const draw = (pts: [number, number][]) => {
      const g = c.getContext("2d");
      if (!g) return;
      const dpr = window.devicePixelRatio || 1;
      if (c.width !== SIZE * dpr) {
        c.width = SIZE * dpr;
        c.height = SIZE * dpr;
      }
      g.setTransform(dpr, 0, 0, dpr, 0, 0);
      g.clearRect(0, 0, SIZE, SIZE);
      const h = SIZE / 2;
      // 目盛り: 縦 = 中央(モノ)、斜め = 左だけ・右だけ、横 = 逆相
      g.strokeStyle = color("--white", 0.08);
      g.lineWidth = 1;
      g.beginPath();
      g.moveTo(h, 4);
      g.lineTo(h, SIZE - 4);
      g.moveTo(4, h);
      g.lineTo(SIZE - 4, h);
      g.moveTo(h - (h - 8) * 0.7, h - (h - 8) * 0.7);
      g.lineTo(h + (h - 8) * 0.7, h + (h - 8) * 0.7);
      g.moveTo(h + (h - 8) * 0.7, h - (h - 8) * 0.7);
      g.lineTo(h - (h - 8) * 0.7, h + (h - 8) * 0.7);
      g.stroke();
      g.fillStyle = color("--white", 0.25);
      g.font = "9px sans-serif";
      g.fillText("L", 6, 12);
      g.fillText("R", SIZE - 12, 12);
      // 小さな音でも形が見えるよう、大きさは直近の最大に合わせる(ゆっくり戻す)
      let peak = 0;
      for (const [l, r] of pts) peak = Math.max(peak, Math.abs(l), Math.abs(r));
      const want = 1 / Math.max(peak, 0.02);
      scale = want < scale ? want : scale + (want - scale) * 0.1;
      const k = (h - 6) * scale * Math.SQRT1_2;
      g.fillStyle = color("--mon-trace", 0.55);
      for (const [l, r] of pts) {
        const x = h + (r - l) * k;
        const y = h - (l + r) * k;
        g.fillRect(x, y, 1.2, 1.2);
      }
    };
    let last = performance.now();
    let running = false;
    /** 止まってから、音が消えたのを見届けるまでの期限 */
    let until = 0;
    const loop = async () => {
      timer = undefined;
      // 覆われている・画面を隠している間は輪を止める(戻ったら wake で動かす)
      if (stopped || covered || document.hidden || !available) {
        running = false;
        return;
      }
      let silent = false;
      try {
        const pts = await api.transportScope();
        if (stopped) return;
        draw(pts);
        silent = pts.every(([l, r]) => Math.abs(l) < 1e-4 && Math.abs(r) < 1e-4);
        if (playing) {
          const sp = await api.transportSpectrum();
          const now = performance.now();
          drawSpectrum(sp.bands, sp.db, (now - last) / 1000);
          last = now;
        }
      } catch {
        // 起動直後など
      }
      if (stopped) return;
      const now = performance.now();
      if (playing || audible) until = now + 3000;
      // 止まっていて、もう何も鳴っていない: 最後の(空の)絵を残して輪を止める
      else if (silent || now > until) {
        running = false;
        return;
      }
      timer = setTimeout(loop, playing ? 50 : 400);
    };
    wake = () => {
      if (stopped) return;
      until = performance.now() + 3000;
      // 停止中の間隔で待っているなら、待たずに回し直す
      if (running && !timer) return;
      clearTimeout(timer);
      running = true;
      void loop();
    };
    const onVisible = () => {
      if (!document.hidden) wake?.();
    };
    document.addEventListener("visibilitychange", onVisible);
    untrack(() => wake?.());
    return () => {
      stopped = true;
      wake = null;
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", onVisible);
    };
  });

  const corrPct = $derived(shownCorr === null ? 50 : ((shownCorr + 1) / 2) * 100);
  const corrTone = $derived(shownCorr === null ? "" : shownCorr < 0 ? "bad" : shownCorr < 0.3 ? "warn" : "good");
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
<div class="strip mon" role="group" aria-label={tr("モニター", "Monitor")} onclick={(e) => e.stopPropagation()}>
  <div class="s-top"></div>
  <div class="s-name"><Icon name="headphones" size={13} /><span>{tr("モニター", "Monitor")}</span></div>
  <div class="cols">
    <div class="col">
      <canvas
        bind:this={canvas}
        style="width:{SIZE}px;height:{SIZE}px"
        title={tr(
          "ゴニオメーター: 縦に伸びるほど中央(モノラル寄り)、横に広がるほど左右の差が大きい。横に寝るのは逆相(モノで消える)の印",
          "Goniometer: taller = more centered (mono-ish), wider = larger L/R difference. Lying flat means out of phase (cancels in mono)",
        )}
      ></canvas>
      <div
        class="corr"
        title={tr(
          "相関: +1 = モノラル、0 = 左右が無関係(広い)、マイナス = 逆相(モノラルで再生すると音が消える)。ふつうのミックスは 0〜+1 の間",
          "Correlation: +1 = mono, 0 = unrelated L/R (wide), negative = out of phase (cancels in mono). Typical mixes sit between 0 and +1",
        )}
      >
        <div class="bar">
          <span class="mid"></span>
          {#if shownCorr !== null}<span class="mark {corrTone}" style="left:{corrPct}%"></span>{/if}
    </div>
        <div class="scale"><span>-1</span><b class={corrTone}>{shownCorr === null ? "—" : shownCorr.toFixed(2)}</b><span>+1</span></div>
      </div>
    </div>
    <div class="col">
      <button
        class="loud"
        title={tr(
          `マスターのラウドネス(LUFS)と True Peak。M = 瞬時(0.4 秒)、S = 短期(3 秒)、I = 統合(再生を始めてから)、TP = True Peak の最大(サンプルの間の山も含む)。\n配信の目安: I が -14 前後、TP が -1 以下。押すと測り直す`,
          `Master loudness (LUFS) and True Peak. M = momentary (0.4 s), S = short-term (3 s), I = integrated (since playback started), TP = max True Peak (incl. inter-sample peaks).\nStreaming guide: I around -14, TP at or below -1. Click to reset`,
        )}
        onclick={resetLoudness}
      >
        <span>M</span><b>{fmt(loud?.momentary)}</b>
        <span>S</span><b>{fmt(loud?.short_term)}</b>
        <span>I</span><b class="big">{fmt(loud?.integrated)}</b>
        <span>TP</span><b class:bad={(loud?.true_peak_max ?? -100) > -1}>{fmt(loud?.true_peak_max)}</b>
      </button>
      <canvas
        bind:this={specCanvas}
        class="spec"
        style="width:{SIZE}px;height:{SPEC_H}px"
        title={tr(
          "スペクトル(1/3 オクターブ、25Hz〜20kHz)。高域を持ち上げて表示している(FFT 表示の解析器で定番の 4.5dB/oct と同じ見え方)ので、バランスの良いミックスはおおむね平らに見える。白い線は直近の最大",
          "Spectrum (1/3 octave, 25 Hz–20 kHz). Highs are tilted up (same look as the common 4.5 dB/oct FFT analyzer), so a balanced mix looks roughly flat. White line = recent max",
        )}
      ></canvas>
      <div class="modes" role="radiogroup" aria-label={tr("聴き方", "Listening mode")}>
        {#each MODES as m (m.id)}
          <button
            class="btn sm"
            class:on={mode === m.id}
            class:alt={mode === m.id && m.id !== "stereo"}
            role="radio"
            aria-checked={mode === m.id}
            title={m.title}
            onclick={() => setMode(m.id)}>{m.label}</button
          >
        {/each}
      </div>
      <button
        class="btn sm xf"
        class:on={crossfeed}
        aria-pressed={crossfeed}
        title={tr(
          "クロスフィード: ヘッドホンで聴くときに、左右の極端な分離をやわらげる(スピーカーで聴いたときの広がりに近づける)",
          "Crossfeed: on headphones, softens extreme L/R separation (closer to listening on speakers)",
        )}
        onclick={() => setMode(mode, !crossfeed)}>{tr("クロスフィード", "Crossfeed")}</button
      >
      <div class="spk" role="radiogroup" aria-label={tr("小さなスピーカー", "Small speakers")}
        title={tr(
          "聴く機器で鳴らしたときの聞こえ方(設計値のフィルタと頭の模型。実際の機種の測定ではない)",
          "How it sounds on other devices (designed filters and a head model, not measurements of real models)",
        )}>
        {#each SPEAKERS as s (s.id)}
          <button
            class="btn sm"
            class:on={speaker === s.id}
            class:alt={speaker === s.id && s.id !== "off"}
            role="radio"
            aria-checked={speaker === s.id}
            title={s.title}
            onclick={() => setSpeaker(s.id)}>{s.label}</button
          >
        {/each}
      </div>
      <div class="note">{tr("聴き方は書き出しに入りません", "Listening modes aren't included in exports")}</div>
    </div>
  </div>
</div>

<style>
  .mon {
    width: 262px;
    flex-shrink: 0;
    display: flex;
    flex-direction: column;
    align-items: stretch;
    background: var(--bg-panel);
    border: 1px solid var(--border);
    border-radius: var(--r-md);
    overflow: hidden auto;
    scrollbar-width: thin;
    min-height: 0;
  }

  .s-top {
    height: 4px;
    flex-shrink: 0;
    background: var(--text-faint);
  }

  .s-name {
    display: flex;
    align-items: center;
    gap: 5px;
    padding: 5px 7px 2px 8px;
    font-weight: 700;
    font-size: var(--fs-md);
    color: var(--text);
  }

  .s-name :global(.icon) {
    color: var(--text-dim);
  }

  .cols {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 0 2px;
    padding: 0 2px;
  }

  .col {
    min-width: 0;
    display: flex;
    flex-direction: column;
  }

  canvas {
    display: block;
    margin: 4px auto 2px;
    background: var(--mon-bg);
    border-radius: 6px;
    flex-shrink: 0;
  }

  .corr {
    padding: 2px 8px 4px;
  }

  .bar {
    position: relative;
    height: 6px;
    border-radius: 3px;
    background: linear-gradient(90deg, var(--mon-corr-bad) 0%, var(--mon-corr-mid) 50%, var(--mon-corr-good) 100%);
  }

  .mid {
    position: absolute;
    left: 50%;
    top: -1px;
    bottom: -1px;
    width: 1px;
    background: var(--light-30);
  }

  .mark {
    position: absolute;
    top: -2px;
    width: 3px;
    height: 10px;
    margin-left: -1.5px;
    border-radius: 1px;
    background: var(--text);
  }

  .mark.good {
    background: var(--accent);
  }

  .mark.warn {
    background: var(--caution);
  }

  .mark.bad {
    background: var(--bad);
  }

  .scale {
    display: flex;
    justify-content: space-between;
    font-size: 10px;
    color: var(--text-faint);
    margin-top: 2px;
  }

  .scale b {
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }

  .scale b.warn {
    color: var(--caution);
  }

  .scale b.bad {
    color: var(--bad);
  }

  .loud {
    display: grid;
    grid-template-columns: auto 1fr auto 1fr;
    gap: 1px 5px;
    align-items: baseline;
    margin: 2px 6px 4px;
    padding: 4px 6px;
    background: var(--mon-bg);
    border: 1px solid var(--border);
    border-radius: 6px;
    font-size: 10px;
    color: var(--text-faint);
    cursor: pointer;
    text-align: left;
  }

  .loud b {
    color: var(--text);
    font-variant-numeric: tabular-nums;
    text-align: right;
    font-size: 11px;
  }

  .loud b.big {
    color: var(--accent);
  }

  .loud b.bad {
    color: var(--bad);
  }

  canvas.spec {
    margin: 0 auto 4px;
  }

  .modes {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 3px;
    padding: 2px 6px;
  }

  .spk {
    display: grid;
    grid-template-columns: 1fr 1.1fr 1fr 0.8fr;
    gap: 3px;
    padding: 4px 6px 0;
  }

  .spk .btn {
    justify-content: center;
    padding-left: 1px;
    padding-right: 1px;
  }

  .spk .btn.alt {
    background: var(--caution-bg);
    border-color: var(--caution);
    color: var(--caution-text);
  }

  .modes .btn,
  .xf {
    justify-content: center;
    padding-left: 2px;
    padding-right: 2px;
  }

  .modes .btn.alt {
    background: var(--caution-bg);
    border-color: var(--caution);
    color: var(--caution-text);
  }

  .xf {
    margin: 3px 6px 0;
  }

  .note {
    font-size: 10px;
    color: var(--text-faint);
    padding: 4px 8px 6px;
    line-height: 1.3;
  }
</style>
