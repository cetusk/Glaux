<script lang="ts">
  import Icon from "./Icon.svelte";
  // トラック下に開くオートメーションレーン(1 本のトラックに何本でも開ける)。対象は音量・パン・音源のつまみ
  // (device/<名前>)・エフェクトのつまみ(fx/<id>/<名前>)。
  // ダブルクリックで点追加、ドラッグで移動、右クリックで削除。つなぎ方(直線・指数・階段)は、点を選んで
  // 見出しのボタンで選ぶか、点の Shift+クリック・区間の真ん中のひし形のクリックで順に切り替える。
  // すべて set_automation_points(レーン全置換)として Command API に流す。
  // マスター(track.id が MASTER_FOCUS_ID の擬似トラック)では音量とマスターのエフェクトが対象で、
  // set_master_automation_points を使う。
  import * as api from "./api";
  import { tr } from "./i18n.svelte";
  import { paramLabel, unitText } from "./paramText";
  import { automationLanes } from "./automationLanes.svelte";
  import { barAtTick, type Bar } from "./barMap";
  import { MASTER_FOCUS_ID } from "./selection.svelte";
  import { settings } from "./settings.svelte";
  import { trackParamsKey } from "./paramsKey";
  import { snapToStep } from "./params";
  import { loadTrackParams } from "./trackParams";
  import { macroLabel } from "./senseAxes";
  import type { AutomationPoint, Track } from "./types";
  import { color } from "./palette";

  let {
    track,
    target,
    pxPerTick,
    totalPx,
    barList,
    ppq,
    open,
    onTarget,
    onAdd,
    onClose,
  }: {
    track: Track;
    /** レーンのパラメータ(track/volume_db, track/pan, track/cc1, track/cc11, device/<名前>, fx/<id>/<名前>) */
    target: string;
    pxPerTick: number;
    totalPx: number;
    /** 位置を「小節:拍」で出すための小節列 */
    barList: Bar[];
    ppq: number;
    /** このトラックで開いているレーンの対象(自分も含む) */
    open: string[];
    onTarget: (t: string) => void;
    /** もう 1 本開く */
    onAdd: (t: string) => void;
    onClose: () => void;
  } = $props();

  const LANE_H = 72;
  const PAD = 5;
  const SNAP = 240; // 1/16 音符

  /// 選べるパラメータ(範囲・単位・現在値つき)
  interface Target {
    path: string;
    label: string;
    min: number;
    max: number;
    unit: string;
    current: number;
    int: boolean;
    /** 段の値だけを取るつまみの段の数(連続なら 0 か無し) */
    steps?: number;
    /** 周波数のように範囲が広い正の値は対数目盛り */
    log: boolean;
  }

  /// 音源・エフェクトのつまみ(表示名は言語に合わせて後から作る)
  interface RawTarget extends Omit<Target, "label"> {
    /** null = 音源のつまみ。それ以外はエフェクト名(内蔵の種類名か "clap") */
    fx: string | null;
    /** 音源・エフェクトの種類(paramLabel の kind) */
    kind: string | null;
    name: string;
    ja: string;
  }

  /** つまみの表示名(CLAP はプラグイン自身の名前のまま) */
  function rawLabel(t: RawTarget): string {
    const nm = t.kind === "clap" ? t.ja : paramLabel(t.kind, t.name, t.ja);
    return t.fx === null ? `${tr("音色", "Sound")}: ${nm}` : `${t.fx}: ${nm}`;
  }

  const isMaster = $derived(track.id === MASTER_FOCUS_ID);

  const BUILTIN: Target[] = $derived([
    { path: "track/volume_db", label: tr("音量", "Volume"), min: -60, max: 6, unit: " dB", current: track.volume_db, int: false, log: false },
    ...(isMaster
      ? []
      : [{ path: "track/pan", label: tr("パン", "Pan"), min: -1, max: 1, unit: "", current: track.pan, int: false, log: false }]),
  ]);

  /// MIDI の CC(MIDI トラックだけ)。値は 0〜1 で持ち、画面には 0〜127 と % で出す
  const CC: Target[] = $derived(
    isMaster || track.kind !== "midi"
      ? []
      : [
          { path: "track/cc1", label: tr("CC1 (モジュレーション)", "CC1 (Modulation)"), min: 0, max: 1, unit: "", current: 0, int: false, log: false },
          { path: "track/cc11", label: tr("CC11 (エクスプレッション)", "CC11 (Expression)"), min: 0, max: 1, unit: "", current: 1, int: false, log: false },
        ],
  );
  const CC_DESC: Record<string, () => string> = {
    "track/cc1": () =>
      tr(
        "CC1: 内蔵音源ではビブラートの深さ、SFZ・プラグインでは音源が決めた動き(強弱の層・音色など)",
        "CC1: vibrato depth on built-in instruments; whatever the instrument assigns to it on SFZ and plugins (dynamics layers, tone…)",
      ),
    "track/cc11": () =>
      tr("CC11: 演奏の抑揚(エフェクトの前の音量)。127 でそのまま、0 で無音", "CC11: playing dynamics (level before the effects). 127 = unchanged, 0 = silent"),
  };
  const isCc = $derived(target in CC_DESC);
  /** 線・点の色の名前(CC は音量・つまみのレーンと見分けられる色にする) */
  const lineColor = $derived(target === "track/cc1" ? "--auto-cc1" : target === "track/cc11" ? "--auto-cc11" : "--accent");

  let rawTargets = $state<RawTarget[]>([]);
  const paramTargets: Target[] = $derived(rawTargets.map((t) => ({ ...t, label: rawLabel(t) })));
  // 音源・エフェクトの構成が変わったら一覧を取り直す(ノートや音量の変更では変わらない署名で見分ける)
  const paramsKey = $derived(trackParamsKey(track));
  const trackId = $derived(track.id);
  $effect(() => {
    // 取り直している間に構成やトラックが変わったら、前の要求の応答は捨てる(古い一覧で上書きしない)
    let stale = false;
    loadTrackParams(trackId, paramsKey)
      .then((info) => {
        if (stale) return;
        const out: RawTarget[] = [];
        const add = (fx: string | null, kind: string | null, p: import("./types").ParamView) => {
          if (p.range.kind !== "float" && p.range.kind !== "int") return;
          const { min, max } = p.range;
          out.push({
            path: p.path,
            fx,
            kind,
            name: p.name,
            ja: p.display_name,
            min,
            max,
            unit: p.unit ? ` ${unitText(p.unit)}` : "",
            current: Number(p.current),
            int: p.range.kind === "int",
            steps: p.range.step_count,
            log: min > 0 && max / min >= 100,
          });
        };
        for (const p of info.params) add(null, info.device?.name ?? null, p);
        for (const fx of info.effects) for (const p of fx.params) add(fx.name, fx.name, p);
        rawTargets = out;
      })
      .catch(() => {
        if (!stale) rawTargets = [];
      });
    return () => {
      stale = true;
    };
  });

  /// マクロ(値は 0〜1 で持ち、画面には 0〜100 で出す)
  const MACROS: Target[] = $derived(
    (track.macros ?? []).map((m, i) => ({
      path: `macro/${i + 1}`,
      label: `${tr("マクロ", "Macro")}: ${macroLabel(m.name)}`,
      min: 0,
      max: 1,
      unit: "",
      current: m.value,
      int: false,
      log: false,
    })),
  );

  const allTargets = $derived([...BUILTIN, ...MACROS, ...paramTargets, ...CC]);
  /// つまみが多い(CLAP プラグインは数百)ときの絞り込み
  let paramFilter = $state("");
  const shownTargets = $derived(
    paramFilter.trim()
      ? paramTargets.filter((t) => t.label.toLowerCase().includes(paramFilter.trim().toLowerCase()))
      : paramTargets,
  );
  const cur = $derived(
    allTargets.find((t) => t.path === target) ?? {
      path: target,
      label: target,
      min: 0,
      max: 1,
      unit: "",
      current: 0,
      int: false,
      log: false,
    },
  );
  const range = $derived({ min: cur.min, max: cur.max });

  const lane = $derived(track.automation.find((l) => l.target === target));
  const stored = $derived(lane?.points ?? []);
  /// 確定したばかりの点(曲の取り直しが届くまで、元の形に戻って見えないように)
  let pending = $state.raw<AutomationPoint[] | null>(null);
  $effect(() => {
    void stored;
    void target;
    pending = null;
  });
  const points = $derived(pending ?? stored);
  type CurveKind = NonNullable<AutomationPoint["curve"]>;
  const CURVES: { id: CurveKind; name: () => string; desc: () => string; d: string }[] = [
    { id: "linear", name: () => tr("直線", "Linear"), desc: () => tr("次の点までまっすぐ", "Straight to the next point"), d: "M1 9L15 1" },
    {
      id: "exponential",
      name: () => tr("指数", "Exponential"),
      desc: () => tr("ゆっくり動き出して、次の点へ向けて急に", "Starts slowly, then speeds up toward the next point"),
      d: "M1 9Q9 9 15 1",
    },
    { id: "hold", name: () => tr("階段", "Hold"), desc: () => tr("次の点まで値を保って、そこで切り替わる", "Holds the value, then jumps at the next point"), d: "M1 9H11V1H15" },
  ];
  const curveOf = (p: AutomationPoint): CurveKind => p.curve ?? "linear";
  const curveName = (c: CurveKind) => CURVES.find((x) => x.id === c)?.name() ?? c;
  /// 選んでいる点(tick で覚える。並びの番号は点を足すとずれる)
  let selTick = $state<number | null>(null);
  const selIndex = $derived(selTick === null ? -1 : points.findIndex((p) => p.tick === selTick));
  /// 点を選んでいないときに見出しで選んだ、これから足す点のつなぎ方
  let newCurve = $state<CurveKind>("linear");
  const shownCurve = $derived(selIndex >= 0 ? curveOf(points[selIndex]) : newCurve);
  /// レーンが描かれているパラメータ(一覧で目印を付ける)
  const lanePaths = $derived(
    new Set(track.automation.filter((l) => l.points.length > 0).map((l) => l.target)),
  );

  /// 「+」で開くもの: 描かれているのにまだ開いていないレーン → 音量 → パン → 音源・エフェクトの最初のつまみ → CC
  const nextTarget = $derived(
    [...lanePaths, ...allTargets.map((t) => t.path)].find((p) => !open.includes(p) && allTargets.some((t) => t.path === p)) ?? null,
  );
  const openElsewhere = (path: string) => path !== target && open.includes(path);

  /// レーンが無いときに表示する基準値(フェーダー・つまみの現在値)
  const faderValue = $derived(cur.current);

  function norm(v: number): number {
    if (cur.log) {
      return (Math.log(v) - Math.log(range.min)) / (Math.log(range.max) - Math.log(range.min));
    }
    return (v - range.min) / (range.max - range.min);
  }

  function yOf(v: number): number {
    const t = 1 - Math.min(1, Math.max(0, norm(v)));
    return PAD + t * (LANE_H - PAD * 2);
  }

  function valueOf(y: number): number {
    const t = 1 - (y - PAD) / (LANE_H - PAD * 2);
    const u = Math.min(1, Math.max(0, t));
    const v = cur.log
      ? Math.exp(Math.log(range.min) + u * (Math.log(range.max) - Math.log(range.min)))
      : range.min + u * (range.max - range.min);
    return Math.min(range.max, Math.max(range.min, v));
  }

  let canvas: HTMLCanvasElement | undefined = $state();
  let drag = $state<{ index: number; tick: number; value: number; moved: boolean } | null>(null);
  /// カーソルの所の位置と値(吹き出し)。`near` は載っている点・ひし形
  let hover = $state.raw<{ x: number; y: number; right: boolean; tick: number; value: number; near: Hit | null } | null>(null);

  // ---- 区間の形(裏側の AutomationLane::value_at と同じ) ----
  function valueBetween(a: AutomationPoint, b: AutomationPoint, t: number): number {
    if (a.curve === "hold") return a.value;
    return a.value + (b.value - a.value) * (a.curve === "exponential" ? t * t : t);
  }

  /** 区間の真ん中のひし形(つなぎ方の切り替え)の位置。短い区間・値の動かない区間には出さない */
  function midOf(pts: AutomationPoint[], i: number): { x: number; y: number } | null {
    const a = pts[i];
    const b = pts[i + 1];
    if (!b || a.value === b.value || (b.tick - a.tick) * pxPerTick < 36) return null;
    return { x: ((a.tick + b.tick) / 2) * pxPerTick, y: yOf(valueBetween(a, b, 0.5)) };
  }

  function draw() {
    const c = canvas;
    if (!c) return;
    const dpr = window.devicePixelRatio || 1;
    const w = Math.min(Math.round(totalPx * dpr), 16000);
    const h = Math.round(LANE_H * dpr);
    if (c.width !== w || c.height !== h) {
      c.width = w;
      c.height = h;
    }
    const g = c.getContext("2d")!;
    const scale = w / totalPx;
    g.setTransform(scale, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, totalPx, LANE_H);

    // 基準線(音量 0dB / パン中央。0 を含む範囲のときだけ)
    if (range.min < 0 && range.max > 0) {
      g.fillStyle = color("--auto-zero");
      g.fillRect(0, yOf(0), totalPx, 1);
    }

    // ドラッグ中のプレビューを織り込んだ点列
    const pts: AutomationPoint[] = points.map((p, i) =>
      drag && drag.index === i ? { ...p, tick: drag.tick, value: drag.value } : p,
    );
    pts.sort((a, b) => a.tick - b.tick);

    if (pts.length === 0) {
      // レーン未使用: フェーダー値の位置に破線
      g.strokeStyle = color("--auto-unused");
      g.setLineDash([5, 5]);
      g.beginPath();
      g.moveTo(0, yOf(faderValue));
      g.lineTo(totalPx, yOf(faderValue));
      g.stroke();
      g.setLineDash([]);
      return;
    }

    // カーブ(先頭より前・末尾より後は端の値を保持)
    const accent = color(lineColor);
    g.strokeStyle = accent;
    g.lineWidth = 1.5;
    g.beginPath();
    g.moveTo(0, yOf(pts[0].value));
    g.lineTo(pts[0].tick * pxPerTick, yOf(pts[0].value));
    for (let i = 0; i < pts.length; i++) {
      const a = pts[i];
      const b = pts[i + 1];
      const ax = a.tick * pxPerTick;
      if (!b) {
        g.lineTo(totalPx, yOf(a.value));
        break;
      }
      const bx = b.tick * pxPerTick;
      if (a.curve === "hold") {
        g.lineTo(bx, yOf(a.value));
        g.lineTo(bx, yOf(b.value));
      } else if (a.curve === "exponential" || cur.log) {
        // 対数の目盛りでは、値がまっすぐ動いても線は曲がる(聞こえるとおりの形を描く)
        const n = Math.min(64, Math.max(12, Math.ceil((bx - ax) / 6)));
        for (let k = 1; k <= n; k++) {
          const t = k / n;
          g.lineTo(ax + (bx - ax) * t, yOf(valueBetween(a, b, t)));
        }
      } else {
        g.lineTo(bx, yOf(b.value));
      }
    }
    g.stroke();

    // 区間の真ん中のひし形(つなぎ方の切り替え)
    const onMid = hover?.near?.kind === "mid" ? hover.near.index : -1;
    for (let i = 0; i < pts.length; i++) {
      const m = midOf(pts, i);
      if (!m) continue;
      const r = i === onMid ? 5 : 3.5;
      g.beginPath();
      g.moveTo(m.x, m.y - r);
      g.lineTo(m.x + r, m.y);
      g.lineTo(m.x, m.y + r);
      g.lineTo(m.x - r, m.y);
      g.closePath();
      g.fillStyle = i === onMid ? accent : color("--bg-panel");
      g.fill();
      g.lineWidth = 1;
      g.strokeStyle = accent;
      g.stroke();
    }

    // 点(選んでいる点は輪を付ける)
    const picked = drag ? drag.tick : selTick;
    for (const p of pts) {
      const x = p.tick * pxPerTick;
      const y = yOf(p.value);
      g.fillStyle = accent;
      g.beginPath();
      g.arc(x, y, 3.5, 0, Math.PI * 2);
      g.fill();
      if (p.tick === picked) {
        g.beginPath();
        g.arc(x, y, 6, 0, Math.PI * 2);
        g.lineWidth = 1.5;
        g.strokeStyle = color("--text");
        g.stroke();
      }
    }
  }

  $effect(() => {
    void points;
    void drag;
    void totalPx;
    void pxPerTick;
    void target;
    void lineColor;
    void faderValue;
    void selTick;
    void hover?.near;
    // テーマカラーを変えたら描き直す(色の読み直し〈applyTheme〉の後になるよう、少し遅らせて)
    void settings.accent;
    draw();
    const raf = requestAnimationFrame(draw);
    return () => cancelAnimationFrame(raf);
  });

  // ---- 編集 ----

  function command(next: AutomationPoint[]): unknown {
    const sorted = [...next].sort((a, b) => a.tick - b.tick);
    return isMaster
      ? { op: "set_master_automation_points", target, points: sorted }
      : { op: "set_automation_points", track: track.id, target, points: sorted };
  }

  function commit(next: AutomationPoint[], label: string) {
    pending = [...next].sort((a, b) => a.tick - b.tick);
    const mine = pending;
    api.applyEdit([command(next)], label).catch(() => {
      if (pending === mine) pending = null;
      // 試し聴きの音も元に戻す
      api.previewEdit([]);
    });
  }

  type Hit = { kind: "point" | "mid"; index: number };

  function hit(x: number, y: number): Hit | null {
    const close = (px: number, py: number) => Math.abs(px - x) < 7 && Math.abs(py - y) < 7;
    // 重なっているときは、後に描いた(上に見える)方
    for (let i = points.length - 1; i >= 0; i--) {
      if (close(points[i].tick * pxPerTick, yOf(points[i].value))) return { kind: "point", index: i };
    }
    for (let i = 0; i < points.length; i++) {
      const m = midOf(points, i);
      if (m && close(m.x, m.y)) return { kind: "mid", index: i };
    }
    return null;
  }

  function roundValue(v: number): number {
    if (cur.steps) return snapToStep(v, cur.min, cur.max, cur.steps);
    if (cur.int) return Math.round(v);
    // 範囲に応じた有効桁(範囲の 1/1000 程度)に丸める
    const span = Math.abs(v) > 0 && cur.log ? Math.abs(v) : range.max - range.min;
    const step = Math.pow(10, Math.floor(Math.log10(Math.max(span, 1e-6))) - 2);
    // 掛け戻しで出る端数(-41.900000000000006 など)を保存しない
    return Number((Math.round(v / step) * step).toPrecision(12));
  }

  function fmt(v: number): string {
    if (target.startsWith("macro/")) return String(Math.round(v * 100));
    if (isCc) return `${Math.round(v * 127)} (${Math.round(v * 100)}%)`;
    const digits = cur.int || Math.abs(v) >= 100 ? 0 : Math.abs(v) >= 10 ? 1 : 2;
    return `${v.toLocaleString("en-US", { minimumFractionDigits: digits, maximumFractionDigits: digits })}${cur.unit}`;
  }

  /** 「小節:拍」(拍の途中なら 16 分の番号も。どれも 1 始まり) */
  function fmtPos(tick: number): string {
    const bar = barAtTick(barList, tick);
    if (!bar) return "1:1";
    const beatLen = (ppq * 4) / bar.den;
    const inBar = Math.max(0, tick - bar.tick);
    const beat = Math.floor(inBar / beatLen);
    const sixteenth = Math.floor((inBar - beat * beatLen) / (ppq / 4));
    return `${bar.index + 1}:${beat + 1}${sixteenth > 0 ? `.${sixteenth + 1}` : ""}`;
  }

  const snapTick = (x: number) => Math.max(0, Math.round(x / pxPerTick / SNAP) * SNAP);

  /** 点 `i` から次の点までのつなぎ方を変える */
  function setCurve(i: number, curve: CurveKind) {
    const p = points[i];
    if (!p || curveOf(p) === curve) return;
    commit(
      points.map((q, k) => (k === i ? { ...q, curve } : q)),
      tr(
        `${track.name} の「${cur.label}」のつなぎ方を${curveName(curve)}に`,
        `Set "${cur.label}" curve on ${track.name} to ${curveName(curve).toLowerCase()}`,
      ),
    );
  }

  function cycleCurve(i: number) {
    const k = CURVES.findIndex((c) => c.id === curveOf(points[i]));
    setCurve(i, CURVES[(k + 1) % CURVES.length].id);
  }

  function pickCurve(c: CurveKind) {
    if (selIndex >= 0) setCurve(selIndex, c);
    else newCurve = c;
  }

  function onPointerDown(e: PointerEvent) {
    if (e.button !== 0) return;
    const h = hit(e.offsetX, e.offsetY);
    if (!h) {
      selTick = null;
      return;
    }
    if (h.kind === "mid" || e.shiftKey) {
      cycleCurve(h.index);
      return;
    }
    const p = points[h.index];
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    selTick = p.tick;
    drag = { index: h.index, tick: p.tick, value: p.value, moved: false };
  }

  /** ドラッグ中の点を織り込んだ点列 */
  function dragged(d: { index: number; tick: number; value: number }): AutomationPoint[] {
    return points.map((p, i) => (i === d.index ? { ...p, tick: d.tick, value: d.value } : p));
  }

  function onPointerMove(e: PointerEvent) {
    const el = e.currentTarget as HTMLElement;
    const x = e.offsetX;
    const y = e.offsetY;
    // 吹き出しは、画面の右端では左側に出す
    const right = e.clientX > window.innerWidth - 220;
    if (!drag) {
      const near = hit(x, y);
      el.style.cursor = near ? (near.kind === "mid" ? "pointer" : "grab") : "crosshair";
      const p = near?.kind === "point" ? points[near.index] : null;
      hover = { x, y, right, near, tick: p?.tick ?? snapTick(x), value: p?.value ?? roundValue(valueOf(y)) };
      return;
    }
    const tick = snapTick(x);
    const value = roundValue(valueOf(y));
    // 押しただけ(選ぶだけ)では動かさない: 1/16 の目に合っていない点が、選んだだけでずれないように
    const from = points[drag.index];
    if (!drag.moved && from && Math.hypot(x - from.tick * pxPerTick, y - yOf(from.value)) < 4) return;
    hover = { x, y, right, near: { kind: "point", index: drag.index }, tick, value };
    if (drag.moved && drag.tick === tick && drag.value === value) return;
    drag = { ...drag, tick, value, moved: true };
    // 動かしている間も音に反映する(履歴には載せない)
    api.previewEdit([command(dragged(drag))]);
  }

  function onPointerUp() {
    const d = drag;
    drag = null;
    if (!d?.moved) return;
    selTick = d.tick;
    commit(dragged(d), tr(`${track.name} の「${cur.label}」オートメーションを編集`, `Edit "${cur.label}" automation on ${track.name}`));
  }

  function onPointerCancel() {
    if (drag?.moved) api.previewEdit([]);
    drag = null;
    hover = null;
  }

  function onDblClick(e: MouseEvent) {
    if (hit(e.offsetX, e.offsetY)) return;
    const tick = snapTick(e.offsetX);
    const value = roundValue(valueOf(e.offsetY));
    const p: AutomationPoint = newCurve === "linear" ? { tick, value } : { tick, value, curve: newCurve };
    commit([...points, p], tr(`${track.name} の「${cur.label}」に点を追加`, `Add point to "${cur.label}" on ${track.name}`));
    selTick = tick;
  }

  function onContextMenu(e: MouseEvent) {
    e.preventDefault();
    const h = hit(e.offsetX, e.offsetY);
    if (h?.kind !== "point") return;
    const next = points.filter((_, k) => k !== h.index);
    if (points[h.index].tick === selTick) selTick = null;
    hover = null;
    commit(
      next,
      next.length === 0
        ? tr(`${track.name} の「${cur.label}」オートメーションを削除`, `Delete "${cur.label}" automation on ${track.name}`)
        : tr(`${track.name} の「${cur.label}」の点を削除`, `Delete point on "${cur.label}" on ${track.name}`),
    );
  }

  const tipText = $derived.by(() => {
    const h = hover;
    if (!h) return "";
    if (h.near?.kind === "mid") {
      const p = points[h.near.index];
      return p ? tr(`${curveName(curveOf(p))}(クリックで切り替え)`, `${curveName(curveOf(p))} (click to change)`) : "";
    }
    return `${fmtPos(h.tick)} · ${fmt(h.value)}`;
  });

  // 対象が変わったら、前の対象の選択・吹き出しを残さない
  $effect(() => {
    void target;
    selTick = null;
    hover = null;
    drag = null;
  });

  // ---- インスペクターのつまみから開いたとき: 見える所まで送って、しばらく光らせる ----
  let head: HTMLElement | undefined = $state();
  let flash = $state(false);
  $effect(() => {
    const r = automationLanes.reveal;
    if (!r || !head || r.trackId !== track.id || r.path !== target) return;
    automationLanes.reveal = null;
    head.scrollIntoView({ block: "nearest", inline: "nearest" });
    flash = true;
  });
  $effect(() => {
    if (!flash) return;
    const t = setTimeout(() => (flash = false), 1200);
    return () => clearTimeout(t);
  });
</script>

<div class="auto-row" class:flash>
  <div class="auto-head" bind:this={head}>
    <div class="tabs">
      <button
        class:active={target === "track/volume_db"}
        disabled={openElsewhere("track/volume_db")}
        onclick={() => onTarget("track/volume_db")}
        title={openElsewhere("track/volume_db") ? tr("別のレーンで開いています", "Already open in another lane") : undefined}
      >
        {tr("音量", "Volume")}{#if lanePaths.has("track/volume_db")}<span class="dot" title={tr("描いてある", "Has automation")}></span>{/if}
      </button>
      {#if !isMaster}
        <button
          class:active={target === "track/pan"}
          disabled={openElsewhere("track/pan")}
          onclick={() => onTarget("track/pan")}
          title={openElsewhere("track/pan") ? tr("別のレーンで開いています", "Already open in another lane") : undefined}
        >
          {tr("パン", "Pan")}{#if lanePaths.has("track/pan")}<span class="dot" title={tr("描いてある", "Has automation")}></span>{/if}
        </button>
      {/if}
      <button
        class="btn sm icon ghost add"
        disabled={nextTarget === null}
        onclick={() => nextTarget && onAdd(nextTarget)}
        title={tr("レーンを追加(もう 1 本並べて開く)", "Add a lane (open another one alongside)")}
        aria-label={tr("レーンを追加", "Add lane")}><Icon name="plus" /></button
      >
      <button class="btn sm icon ghost close" onclick={onClose} title={tr("レーンを閉じる", "Close lane")} aria-label={tr("レーンを閉じる", "Close lane")}><Icon name="x" /></button>
    </div>
    {#if paramTargets.length > 0 || CC.length > 0 || MACROS.length > 0}
      <select
        class="param-pick"
        value={target.startsWith("track/") && !isCc ? "" : target}
        onchange={(e) => {
          const v = (e.currentTarget as HTMLSelectElement).value;
          if (v) onTarget(v);
        }}
        title={CC_DESC[target]?.() ??
          tr("音色・エフェクトのつまみ・MIDI の CC を時間で動かす(● はレーンが描かれているもの)", "Automate sound/effect parameters and MIDI CCs over time (● = has automation)")}
      >
        <option value="">{isMaster ? tr("マスターのエフェクトのつまみ…", "Master effect parameters…") : tr("音色・エフェクトのつまみ…", "Sound/effect parameters…")}</option>
        {#if CC.length > 0}
          <optgroup label={tr("MIDI の CC(演奏の抑揚)", "MIDI CC (playing dynamics)")}>
            {#each CC as t (t.path)}
              <option value={t.path} disabled={openElsewhere(t.path)}>{lanePaths.has(t.path) ? "● " : ""}{t.label}</option>
            {/each}
          </optgroup>
        {/if}
        {#if MACROS.length > 0}
          <optgroup label={tr("マクロ", "Macros")}>
            {#each MACROS as t (t.path)}
              <option value={t.path} disabled={openElsewhere(t.path)}>{lanePaths.has(t.path) ? "● " : ""}{t.label}</option>
            {/each}
          </optgroup>
        {/if}
        {#each shownTargets.slice(0, 300) as t (t.path)}
          <option value={t.path} disabled={openElsewhere(t.path)}>{lanePaths.has(t.path) ? "● " : ""}{t.label}</option>
        {/each}
        {#if shownTargets.length > 300}
          <option value="" disabled
            >{tr(
              `…ほか ${shownTargets.length - 300} 個(下の欄で絞り込み)`,
              `…${shownTargets.length - 300} more (filter below)`,
            )}</option
          >
        {/if}
      </select>
      {#if paramTargets.length > 40}
        <input
          class="param-filter"
          type="search"
          placeholder={tr(`つまみを絞り込み(${paramTargets.length} 個)`, `Filter parameters (${paramTargets.length})`)}
          bind:value={paramFilter}
        />
      {/if}
    {/if}
    <div class="foot">
      <div class="curves" role="group" aria-label={tr("つなぎ方", "Curve")}>
        {#each CURVES as c (c.id)}
          <button
            class:active={shownCurve === c.id}
            onclick={() => pickCurve(c.id)}
            aria-pressed={shownCurve === c.id}
            aria-label={c.name()}
            title={`${c.name()}: ${c.desc()}\n${selIndex >= 0 ? tr("選んでいる点から次の点まで", "From the selected point to the next") : tr("これから足す点に使う(点を選ぶと、その点を変える)", "Used for new points (select a point to change it)")}`}
            ><svg viewBox="0 0 16 10" aria-hidden="true"><path d={c.d} /></svg></button
          >
        {/each}
      </div>
      <div
        class="hint"
        title={tr(
          "ダブルクリック: 点を追加 / ドラッグ: 移動 / 右クリック: 削除\nShift+クリック・区間のひし形: つなぎ方を切り替え\nレーンがつまみより優先されます",
          "Double-click: add a point / drag: move / right-click: delete\nShift+click or the diamond between points: change the curve\nThe lane overrides the knob",
        )}
      >
        {#if points.length === 0}
          {tr("ダブルクリックで点を追加", "Double-click to add a point")}
        {:else}
          {tr("右クリック: 削除 / Shift+クリック: 形", "Right-click: delete / Shift+click: curve")}
        {/if}
      </div>
    </div>
    <div class="range-label">
      <span>{fmt(range.max)}</span>
      <span>{fmt(range.min)}</span>
    </div>
  </div>
  <div class="lane" style="width:{totalPx}px;min-height:{LANE_H}px">
    <canvas
      bind:this={canvas}
      style="width:{totalPx}px;height:{LANE_H}px"
      onpointerdown={onPointerDown}
      onpointermove={onPointerMove}
      onpointerup={onPointerUp}
      onpointercancel={onPointerCancel}
      onpointerleave={() => {
        if (!drag) hover = null;
      }}
      ondblclick={onDblClick}
      oncontextmenu={onContextMenu}
    ></canvas>
    {#if hover && tipText}
      <div class="tip" class:right={hover.right} style="left:{hover.x}px;top:{hover.y > 34 ? hover.y - 28 : hover.y + 12}px">{tipText}</div>
    {/if}
  </div>
</div>

<style>
  .param-filter {
    width: 100%;
    margin-top: 3px;
    font-size: 10px;
    padding: 1px 4px;
  }

  .auto-row {
    display: flex;
    border-bottom: 1px solid var(--border);
  }

  .auto-head {
    width: var(--head-w, 200px);
    flex-shrink: 0;
    padding: 5px 10px;
    background: color-mix(in srgb, var(--bg-panel) 80%, var(--accent) 6%);
    border-right: 1px solid var(--border);
    position: sticky;
    left: 0;
    z-index: 5;
    /* 見える所まで送るとき、上に固定した小節のルーラーに隠れないように */
    scroll-margin: 60px 0 8px;
  }

  .tabs {
    display: flex;
    gap: 4px;
    align-items: center;
  }

  .tabs button {
    font-size: 10px;
    padding: 1px 8px;
  }

  .tabs button.active {
    border-color: var(--accent-dim);
    color: var(--accent);
  }

  .tabs .add {
    margin-left: auto;
  }

  .tabs .add,
  .tabs .close {
    padding: 0;
  }

  .foot {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-top: 4px;
    padding-right: 30px;
  }

  .curves {
    display: flex;
    flex-shrink: 0;
  }

  .curves button {
    display: inline-flex;
    align-items: center;
    padding: 2px 4px;
    border-radius: 0;
    color: var(--text-dim);
  }

  .curves button:first-child {
    border-radius: var(--r-sm) 0 0 var(--r-sm);
  }

  .curves button:last-child {
    border-radius: 0 var(--r-sm) var(--r-sm) 0;
  }

  .curves button + button {
    margin-left: -1px;
  }

  .curves button.active {
    position: relative;
    border-color: var(--accent-dim);
    color: var(--accent);
  }

  .curves svg {
    width: 14px;
    height: 9px;
    fill: none;
    stroke: currentColor;
    stroke-width: 1.5;
    stroke-linecap: round;
    stroke-linejoin: round;
  }

  /* カーソルの所の位置と値 */
  .tip {
    position: absolute;
    z-index: 4;
    margin-left: 12px;
    padding: 1px 6px;
    background: var(--bg-panel);
    border: 1px solid var(--accent-dim);
    border-radius: var(--r-sm);
    color: var(--text);
    font-size: 10px;
    font-family: var(--mono);
    font-variant-numeric: tabular-nums;
    line-height: 1.5;
    white-space: nowrap;
    pointer-events: none;
  }

  .tip.right {
    transform: translateX(calc(-100% - 24px));
  }

  .auto-row .auto-head,
  .auto-row .lane {
    transition: background 0.6s;
  }

  .auto-row.flash .auto-head,
  .auto-row.flash .lane {
    background: color-mix(in srgb, var(--bg-panel) 65%, var(--accent) 35%);
    transition: none;
  }

  .dot {
    display: inline-block;
    width: 5px;
    height: 5px;
    margin-left: 3px;
    border-radius: 50%;
    background: currentColor;
    vertical-align: 2px;
  }

  .param-pick {
    width: 100%;
    margin-top: 4px;
    font-size: 10px;
  }

  .hint {
    flex: 1;
    min-width: 0;
    font-size: 9px;
    color: var(--text-dim);
    line-height: 1.4;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .range-label {
    position: absolute;
    right: 4px;
    top: 22px;
    bottom: 2px;
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    font-size: 8px;
    color: var(--text-dim);
    text-align: right;
    pointer-events: none;
  }

  .lane {
    position: relative;
    background: color-mix(in srgb, var(--bg-lane) 85%, var(--accent) 4%);
  }

  canvas {
    display: block;
    touch-action: none;
  }
</style>
