// アコースティック楽器(acoustic_string / bow / wind / perc)の画面: 真ん中に実寸の 3D のスタジオ、右につまみ。
// マイクの距離・角度と、弾く・弓・打つ位置は、絵の中でつまんで決められる。つまみは裏側の定義(ParamView)から作る。
import { tr } from "../i18n.svelte";
import { fmtValue, fromPos, sliderMax, toPos } from "../params";
import { paramDesc, paramLabel } from "../paramText";
import type { ParamView } from "../types";
import { actionDspPatch, actionFromDsp, buildAcousticScene, INSTRUMENTS, type AcousticScene, type CameraPreset, type InstrumentId, type ModelId } from "./acoustic3d";
import { actionName, type ShowFlags } from "./acoustic3d/look";
import { StudioView, type CameraState, type InputActivity, type StudioPatch } from "./acoustic3d/view";
import { canEdit, cur, draw as drawAll, pushHist, register, rerender, setSel, state, ui, type Data, type Editor } from "./core.svelte";
import { el } from "./dom";
import { knob, toolSeg, type ToolItem } from "./parts";

/** 右の 1 つ目の欄(録り方)。残りはすべて「楽器の物理」 */
const STUDIO = ["room", "miking", "mic", "polar", "distance_m", "angle_deg", "room_mic", "preamp"];
type StudioChoice = "room" | "miking" | "mic" | "polar";

/** 選択肢の名前 */
const CHOICES: Record<StudioChoice, Record<string, () => string>> = {
  room: {
    dead_booth: () => tr("吸音ブース", "Dead booth"),
    wood_room: () => tr("木の部屋", "Wood room"),
    drum_room: () => tr("天井の高い部屋", "Drum room"),
    dry_close: () => tr("部屋なし", "No room (dry)"),
  },
  miking: {
    mono_close: () => tr("1 本", "One mic"),
    xy: () => tr("XY(交差)", "XY pair"),
    ortf: () => tr("ORTF(耳の幅)", "ORTF pair"),
    ab_spaced: () => tr("AB(離して 2 本)", "AB spaced pair"),
    ms: () => tr("MS(正面 + 横)", "MS pair"),
  },
  mic: {
    condenser: () => tr("コンデンサー", "Condenser"),
    ribbon: () => tr("リボン", "Ribbon"),
    dynamic: () => tr("ダイナミック", "Dynamic"),
    small_diaphragm: () => tr("小口径コンデンサー", "Small diaphragm"),
  },
  polar: {
    cardioid: () => tr("単一指向性", "Cardioid"),
    omni: () => tr("全方向", "Omni"),
    figure8: () => tr("双指向性(前後)", "Figure-8"),
    supercardioid: () => tr("鋭い単一指向性", "Supercardioid"),
  },
};
const MODELS: Record<ModelId, () => string> = {
  grand_piano: () => tr("グランドピアノ", "Grand piano"),
  upright_piano: () => tr("アップライト", "Upright piano"),
  steel_guitar: () => tr("鉄弦ギター", "Steel guitar"),
  nylon_guitar: () => tr("ナイロンギター", "Nylon guitar"),
  upright_bass: () => tr("ウッドベース", "Upright bass"),
  violin: () => tr("バイオリン", "Violin"),
  viola: () => tr("ビオラ", "Viola"),
  cello: () => tr("チェロ", "Cello"),
  contrabass: () => tr("コントラバス", "Double bass"),
  flute: () => tr("フルート", "Flute"),
  clarinet: () => tr("クラリネット", "Clarinet"),
  saxophone: () => tr("サックス", "Saxophone"),
  trumpet: () => tr("トランペット", "Trumpet"),
  french_horn: () => tr("ホルン", "French horn"),
  snare_drum: () => tr("スネア", "Snare drum"),
  kick_tom: () => tr("キック・タム", "Kick / tom"),
  cymbal: () => tr("シンバル", "Cymbal"),
  timpani: () => tr("ティンパニ", "Timpani"),
  marimba_vibe: () => tr("マリンバ・ビブラフォン", "Marimba / vibes"),
  wood_metal_hit: () => tr("物を叩く音", "Struck object"),
  footstep_scrape: () => tr("足音・擦る音", "Footstep / scrape"),
  mechanical_foley: () => tr("機械の音", "Mechanical"),
};

const PRESETS = (): [CameraPreset, string, string][] => [
  ["perspective", tr("斜め 3D", "3D"), tr("斜め上から、部屋ごと見る", "From above at an angle, with the room")],
  ["top", tr("上面", "Top"), tr("真上から。距離と角度を決めやすい", "From straight above. Best for setting distance and angle")],
  ["side", tr("横面", "Side"), tr("真横から。マイクの高さと距離が分かる", "From the side, to see height and distance")],
  ["player", tr("演奏者", "Player"), tr("楽器の後ろから、マイクの方を見る", "From behind the instrument, facing the mics")],
];
const SHOWS = (): [keyof ShowFlags, string, string][] => [
  ["room", tr("部屋", "Room"), tr("壁・床・目盛り(1 マス 50cm)", "Walls, floor and scale (50 cm squares)")],
  ["polar", tr("指向性", "Polar"), tr("マイクがどの向きをどれだけ拾うか(緑 = 正相、赤 = 逆相)", "How much each mic hears in each direction (teal = in phase, red = inverted)")],
  ["rays", tr("反射線", "Reflections"), tr("壁・床・天井に 1 回当たってマイクへ届く道", "Paths that reach the mic after one bounce off a wall, floor or ceiling")],
  ["points", tr("放射点", "Sources"), tr("楽器の音の出る 3 つの点。輪が多いほど、高い音が前へ強く出る", "The three points the sound comes from. More rings = highs beam forward more")],
];

const sceneOf = (d: Data): AcousticScene => {
  const model = d.model as ModelId,
    action = INSTRUMENTS[model].action;
  return buildAcousticScene({
    model,
    room: d.room,
    miking: d.miking,
    mic: d.mic,
    polar: d.polar === "auto" ? undefined : d.polar,
    distance_m: d.distance_m,
    angle_deg: d.angle_deg,
    room_mic: d.room_mic,
    action_pos: action ? actionFromDsp(model, Number(d[action.parameter])) : undefined,
    size: d.size,
    material: d.material,
  });
};

/** 視覚的なマウス操作アイコン(左ボタン・右ボタン・ホイール・平行移動のどこを使うか一目で示す) */
function mouseIcon(part: "left" | "right" | "wheel" | "pan"): HTMLElement {
  const wrap = document.createElement("span");
  wrap.className = "a3d-mouse-ico";
  wrap.setAttribute("aria-hidden", "true");
  const hi =
    part === "left"
      ? '<path class="hi" d="M3 8V6a4.5 4.5 0 0 1 4.5-4.5H8V8Z"/>'
      : part === "right"
        ? '<path class="hi" d="M8 1.5h.5A4.5 4.5 0 0 1 13 6v2H8Z"/>'
        : part === "wheel"
          ? '<rect class="hi" x="6.7" y="3.1" width="2.6" height="4.4" rx="1.2"/>'
          : '<rect class="hi" x="6.7" y="3.1" width="2.6" height="4.4" rx="1.2"/>';
  wrap.innerHTML = `<svg viewBox="0 0 16 20" width="13" height="16"><rect class="body" x="2.5" y="1.5" width="11" height="17" rx="5.5"/>${hi}<line class="sep" x1="2.5" y1="8.2" x2="13.5" y2="8.2"/><line class="sep" x1="8" y1="1.5" x2="8" y2="8.2"/>${part === "wheel" ? "" : '<rect class="whl" x="7" y="3.5" width="2" height="3.6" rx="1"/>'}</svg>`;
  return wrap;
}

function mouseGuide(): { root: HTMLElement; setActivity: (a: InputActivity) => void } {
  const items: [InputActivity, "left" | "right" | "wheel" | "pan", string, string][] = [
    ["move", "left", tr("左ドラッグ", "Left-drag"), tr("機材を選択・移動", "Select & move")],
    ["orbit", "right", tr("右ドラッグ", "Right-drag"), tr("視点回転", "Orbit")],
    ["zoom", "wheel", tr("ホイール", "Wheel"), tr("拡大縮小", "Zoom")],
    ["pan", "pan", tr("Shift+右 / 中", "Shift+R / Mid"), tr("平行移動", "Pan")],
  ];
  const chips = new Map<InputActivity, HTMLElement>();
  const root = el(
    "div",
    { class: "a3d-controls", role: "note", "aria-label": tr("マウス操作ガイド", "Mouse controls") },
    ...items.map(([act, part, key, desc]) => {
      const node = el("span", { class: "a3d-ctl", "data-act": act }, mouseIcon(part), el("b", {}, key), el("span", {}, desc));
      chips.set(act, node);
      return node;
    }),
    el("span", { class: "a3d-ctl-note" }, tr("右上 XYZ クリックで視点切替", "Click XYZ axes to snap view")),
  );
  return {
    root,
    setActivity(a) {
      chips.forEach((node, k) => node.classList.toggle("active", k === a));
    },
  };
}

function acousticEditor(kind: InstrumentId, title: () => string): Editor {
  /** つまみの定義(範囲・選択肢・説明)。値は d にある */
  let specs: ParamView[] = [];
  let view: StudioView | null = null;
  let memo: { key: string; scene: AcousticScene } | null = null;
  let refreshBar = () => {};

  const scene = () => {
    const d = cur(),
      key = JSON.stringify(specs.map((p) => d[p.name]));
    if (memo?.key !== key) memo = { key, scene: sceneOf(d) };
    return memo.scene;
  };
  const label = (p: ParamView) => paramLabel(kind, p.name, p.display_name);
  const studio = () => INSTRUMENTS[cur().model as ModelId].studio;
  /** 値の表示。0 = 楽器に合わせる、の 2 つは実際の値も添える */
  const text = (p: ParamView, v: number) => {
    if (p.name === "distance_m" && v <= 0) return tr(`自動 ${studio().distance_m}m`, `auto ${studio().distance_m}m`);
    if (p.name === "angle_deg") return `${v.toFixed(0)}°`;
    if (p.name === "pluck_pos" && v <= 0) return tr("自動", "auto");
    return fmtValue(p, v);
  };
  const say = (p: ParamView) => tr(`${label(p)}を ${text(p, cur()[p.name])} に`, `${label(p)} → ${text(p, cur()[p.name])}`);
  /** 右のつまみを、絵でつまんだ値に合わせる */
  const syncKnob = (p: ParamView) =>
    document.querySelectorAll<HTMLElement & { __set?: (v: number) => void }>(`.kn[data-bind="${CSS.escape(`${state.track}:${p.name}`)}"]`).forEach((k) => k.__set?.(toPos(p, cur()[p.name])));

  function knobRow(p: ParamView) {
    const k = knob(label(p), {
      min: 0,
      max: sliderMax(p),
      step: 1,
      value: toPos(p, cur()[p.name]),
      fmt: (pos) => text(p, fromPos(p, pos)),
      title: paramDesc(kind, p.name, p.description),
      bind: `${state.track}:${p.name}`,
      icon: "",
      onInput: (pos) => {
        cur()[p.name] = fromPos(p, pos);
        drawAll();
      },
      onCommit: () => {
        setSel(label(p));
        pushHist(say(p));
      },
    });
    // 名前のダブルクリックで既定へ(「自動」に戻すときにも使う)
    const name = k.firstElementChild as HTMLElement;
    name.title = `${k.title}\n${tr("(ダブルクリックで既定に戻す)", "(double-click to reset)")}`;
    name.addEventListener("dblclick", () => {
      if (p.range.kind !== "float" || !canEdit() || cur()[p.name] === p.range.default) return;
      cur()[p.name] = p.range.default;
      syncKnob(p);
      drawAll();
      pushHist(tr(`${label(p)}を既定に戻す`, `Reset ${label(p)}`));
    });
    return k;
  }
  function choose(p: ParamView, value: string, name: string) {
    if (!canEdit()) return;
    cur()[p.name] = value;
    setSel(label(p));
    pushHist(tr(`${label(p)}を「${name}」に`, `${label(p)} → ${name}`));
    rerender();
  }
  function selectRow(p: ParamView) {
    const names = CHOICES[p.name as StudioChoice] ?? {};
    const nameOf = (v: string) => names[v]?.() ?? v;
    // 「自動」が何になるかは楽器で決まる(指向性はどの楽器も cardioid)
    const auto = p.name === "polar" ? "cardioid" : String(studio()[p.name as "room" | "miking" | "mic"]);
    const optionName = (v: string) => (v === "auto" ? tr(`自動(${nameOf(auto)})`, `Auto (${nameOf(auto)})`) : nameOf(v));
    const list = p.range.kind === "enum" ? p.range.choices : [];
    const s = el("select", { class: "a3d-pick", onchange: () => choose(p, s.value, optionName(s.value)) }, ...list.map((v) => el("option", { value: v, selected: v === cur()[p.name] }, optionName(v))));
    return el("label", { class: "a3d-choice", title: paramDesc(kind, p.name, p.description) }, el("span", {}, label(p)), s);
  }
  const row = (p: ParamView) => (p.range.kind === "enum" ? selectRow(p) : knobRow(p));

  /** 絵でつまんだ値を音色の値へ */
  function applyPatch(patch: StudioPatch) {
    const d = cur();
    const next: Record<string, number> = {};
    if (patch.distance_m !== undefined) next.distance_m = patch.distance_m;
    if (patch.angle_deg !== undefined) next.angle_deg = patch.angle_deg;
    if (patch.action_pos !== undefined) for (const [k, v] of Object.entries(actionDspPatch(buildAcousticScene({ ...scene().state, action_pos: patch.action_pos })))) next[k] = Number(v.toFixed(3));
    Object.assign(d, next);
    for (const p of specs) if (p.name in next) syncKnob(p);
    drawAll();
  }
  /** つまみの点 → 対応するつまみの定義 */
  const paramOf = (id: string) => specs.find((p) => p.name === (id === "action" ? INSTRUMENTS[cur().model as ModelId].action?.parameter : id === "mic-angle" ? "angle_deg" : "distance_m"));

  return {
    kind,
    title,
    staged: true,
    load: ({ params, specs: list }) => {
      specs = list;
      return { ...params };
    },
    uiInit: () => ({ cam3d: { preset: "perspective", cam: null, key: "" } satisfies CameraState, show3d: { room: true, polar: true, rays: false, points: true } satisfies ShowFlags }),
    params: (d) => Object.fromEntries(specs.map((p) => [p.name, d[p.name]])),
    staticParams: kind === "acoustic_bow" || kind === "acoustic_wind" ? { vibrato: 0 } : {},

    render(body) {
      const d = cur();
      body.innerHTML = "";
      view?.destroy();
      const canvas = el("canvas", { role: "img", "aria-label": tr("スタジオの 3D の絵。マイクと演奏位置をつまんで動かせる(同じ値は右のつまみでも変えられる)", "3D view of the studio. Drag the mics and the playing position (the knobs on the right change the same values)") });

      // ---- 上の帯: 視点と、重ねて見せる物 ----
      const cams = PRESETS().map(([k, name, tip]) => el("button", { title: tip, onclick: () => view?.setPreset(k) }, name));
      const shows = SHOWS().map(([k, name, tip]) =>
        el(
          "button",
          {
            title: tip,
            onclick: () => {
              cur().show3d = { ...cur().show3d, [k]: !cur().show3d[k] };
              refreshBar();
              view?.draw();
            },
          },
          name,
        ),
      );
      const reset = el("button", { class: "btn", title: tr("視点をはじめの位置に戻す(絵のダブルクリックでも)", "Back to the starting view (or double-click the picture)"), onclick: () => view?.reset() }, tr("視点リセット", "Reset view"));
      refreshBar = () => {
        const { cam3d, show3d } = cur();
        const mark = (b: HTMLButtonElement, on: boolean) => {
          b.classList.toggle("on", on);
          b.setAttribute("aria-pressed", String(on));
        };
        cams.forEach((b, i) => mark(b, PRESETS()[i][0] === cam3d.preset));
        shows.forEach((b, i) => mark(b, show3d[SHOWS()[i][0]]));
        reset.disabled = !cam3d.cam;
      };
      const bar = el("div", { class: "a3d-bar" }, el("div", { class: "seg", role: "group", "aria-label": tr("視点", "View") }, ...cams), el("div", { class: "seg", role: "group", "aria-label": tr("見せる物", "Show") }, ...shows), el("span", { class: "spacer" }), reset);
      const guide = mouseGuide();
      const center = el("div", { class: "col center a3d-col" }, bar, el("div", { class: "a3d-stage" }, canvas), guide.root);

      // ---- 右: 録り方と、楽器 ----
      const model = specs.find((p) => p.name === "model");
      const models: ToolItem[] = (model?.range.kind === "enum" ? model.range.choices : []).map((m) => [m, MODELS[m as ModelId]?.() ?? m, model ? paramDesc(kind, "model", model.description) : "", ""]);
      const pick = model ? toolSeg(models, d.model, (m) => m !== cur().model && choose(model, m, MODELS[m as ModelId]?.() ?? m)) : null;
      pick?.classList.add("a3d-models");
      const right = el(
        "div",
        { class: "col right" },
        el("div", { class: "box" }, el("h3", {}, tr("スタジオ・マイク配置", "Studio & mic placement")), ...STUDIO.flatMap((n) => specs.filter((p) => p.name === n)).map(row)),
        el("div", { class: "box" }, el("h3", {}, tr("楽器の物理", "Instrument physics")), pick, ...specs.filter((p) => p !== model && !STUDIO.includes(p.name)).map(row)),
      );
      body.append(center, right);

      view = new StudioView(canvas, {
        scene,
        show: () => cur().show3d,
        camera: () => cur().cam3d,
        overlay: () => ({ locked: state.ab === "before", distanceAuto: !(cur().distance_m > 0), actionAuto: cur().pluck_pos === 0 }),
        viewChanged: () => refreshBar(),
        activityChanged: (a) => guide.setActivity(a),
        grab: (id) => {
          const p = paramOf(id);
          if (!p || !canEdit()) return false;
          setSel(id === "action" ? actionName(scene()) : label(p));
          return true;
        },
        // Escape・Ctrl+Z でやめた後に届いた動きは捨てる
        drag: (_, patch) => !ui.dragCancelled && applyPatch(patch),
        drop: (id) => {
          const p = paramOf(id);
          if (p) pushHist(say(p));
        },
        scope: body,
      });
      refreshBar();
    },
    draw() {
      view?.draw();
    },
    refresh() {
      rerender();
    },
    help: (): [string, string][] => [
      [tr("マイクの距離", "Mic distance"), tr("マイクの所の青い点をつまんで、楽器へ近づける・離す。近いほど細部と低音が太く、遠いほど部屋の響きが入る", "Drag the blue dot at the mic toward or away from the instrument. Closer = more detail and thicker lows; farther = more room")],
      [tr("マイクの角度", "Mic angle"), tr("マイクの前の青い点をつまんで左右に。正面から外すほど高い音が落ちて丸くなる", "Drag the blue dot in front of the mic left or right. The further off-axis, the softer the highs")],
      [
        tr("演奏位置", "Playing position"),
        kind === "acoustic_wind"
          ? tr("管楽器には無い(右の「楽器の物理」で息と口を決める)", "Not for winds (set breath and embouchure under Instrument physics)")
          : tr("緑の線の上の点をつまんで、弾く所・弓の当たる所・打つ所を決める。弾く位置は、動かすまでは楽器に合わせた「自動」", "Drag the dot along the teal line to set where the string is plucked, bowed or the head is struck. The plucking position stays on “auto” until you move it"),
      ],
      [tr("視点", "View"), tr("右ドラッグで回転、Shift + 右ドラッグ(または中ドラッグ)で平行移動、ホイールで拡大縮小、ダブルクリックでリセット。絵を選んでいれば矢印・+ / -・Home でも操作できます", "Right-drag to orbit, Shift+right (or middle) drag to pan, wheel to zoom, double-click to reset. With the view focused: arrows, + / -, Home")],
      [tr("指向性", "Polar"), tr("マイクが音を拾う向きの形。双指向性の赤い側は、音の向き(位相)が逆になる", "The shape of what the mic hears. The red side of a figure-8 is picked up with inverted phase")],
      [tr("反射線", "Reflections"), tr("壁・床・天井に 1 回当たって届く音の道。明るい点が当たる所(部屋なしでは出ない)", "Sound paths with one bounce. The bright dots are where they hit (none without a room)")],
      [tr("確定と破棄", "Apply / discard"), tr("ここでの操作は試聴のみで、すぐには曲へ反映されない。上の「適用」(Ctrl+Enter)でここまでの変更を 1 件の編集にまとめて確定、「破棄」で元に戻す。確定前も Ctrl+Z で 1 手ずつ戻せる", "Edits here only preview and don't touch the song until you click Apply (Ctrl+Enter), bundling them into one history entry. Click Discard to reset, or Ctrl+Z to step back")],
      [tr("やめる", "Cancel"), tr("つまんでいる間に Esc か Ctrl+Z で、つまむ前に戻る", "Press Esc or Ctrl+Z while dragging to go back")],
    ],
  };
}

register(acousticEditor("acoustic_string", () => tr("弦の楽器(物理)", "Acoustic strings")));
register(acousticEditor("acoustic_bow", () => tr("弓の楽器(物理)", "Bowed strings")));
register(acousticEditor("acoustic_wind", () => tr("管楽器(物理)", "Winds & brass")));
register(acousticEditor("acoustic_perc", () => tr("打楽器・効果音(物理)", "Percussion & foley")));
