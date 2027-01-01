// 3D のスタジオの見た目: 色の変数から作るテーマ・材質ごとの塗り・部屋と操作の説明の重ね描き。
// 形と投影は scene.ts / models.ts(DOM に依存しない)。ここは画面の言語と CSS の変数に依存するので、index.ts からは出さない。
import { tr } from "../../i18n.svelte";
import { color } from "../../palette";
import { add, cameraFrame, clamp, dot, lerp3, normalize, scale, sub, type OrbitCamera, type ScreenPoint, type Vec3 } from "./math3d";
import type { MaterialTag, Mesh3D } from "./models";
import { cutawayWalls, renderAcousticScene, type AcousticScene, type Acoustic3dTheme, type FaceStyle, type LineStyle, type MaterialShader, type SceneHandle } from "./scene";
import { INSTRUMENTS, ROOMS, type RoomId } from "./specs";

/** 重ねて見せる物。音は変わらない(画面だけの設定) */
export interface ShowFlags {
  room: boolean;
  polar: boolean;
  rays: boolean;
  points: boolean;
}

interface StudioTheme extends Acoustic3dTheme {
  light: string;
  rim: string;
  ray: string;
  handleHot: string;
  axisX: string;
  axisY: string;
  axisZ: string;
  font: string;
  /** 透明度を付けた色(グラデーションの端に使う)。名前は app.css の変数 */
  fade: (name: string, alpha: number) => string;
}

const ROOM_LOOK: Record<RoomId, "booth" | "wood" | "stone"> = { dead_booth: "booth", wood_room: "wood", drum_room: "stone", dry_close: "booth" };

/** app.css の変数を、その場所(scope)で解決してテーマにする。palette.ts が覚えるので、描くたびに呼んでよい */
function studioTheme(room: RoomId, scope?: Element | null): StudioTheme {
  const c = (n: string) => color(`--a3d-${n}`, undefined, scope);
  const look = ROOM_LOOK[room];
  return {
    background: c("bg"),
    text: c("text"),
    mutedText: c("muted"),
    edge: c("edge"),
    shadow: c("shadow"),
    grid: c("grid"),
    emitter: c("emitter"),
    handle: c("handle"),
    handleHot: c("handle-hot"),
    negativePolar: c("polar-neg"),
    light: c("light"),
    rim: c("rim"),
    ray: c("ray"),
    axisX: c("axis-x"),
    axisY: c("axis-y"),
    axisZ: c("axis-z"),
    font: "11px 'Segoe UI', 'Hiragino Sans', 'Noto Sans JP', system-ui, sans-serif",
    fade: (n, a) => color(n, a, scope),
    materials: {
      wood: c("wood"),
      spruce: c("spruce"),
      ebony: c("ebony"),
      brass: c("brass"),
      steel: c("steel"),
      membrane: c("membrane"),
      felt: c("felt"),
      glass: c("glass"),
      stone: c("stone"),
      wall: c(`wall-${look}`),
      panel: c("panel"),
      floor: c(`floor-${look}`),
      mic_body: c("mic-body"),
      mic_grille: c("mic-grille"),
      stand: c("stand"),
      polar: c("polar"),
      ray: c("ray"),
      emitter: c("emitter"),
      handle: c("handle"),
    },
  };
}

// ---- 光 ----
/** 主光(左手前の上)・補助光(右奥)。陰は重ねる黒の量、照り返しは重ねる光の量で表す */
const KEY = normalize([-0.55, -0.72, 0.95]);
const RIM = normalize([0.85, 0.45, 0.35]);

interface Finish {
  /** 照り返しの強さと鋭さ */
  gloss: number;
  power: number;
  /** 縁の補助光 */
  rim: number;
  /** 陰のいちばん濃い所 */
  dark: number;
  /** 金属: 上下の景色の映り込み */
  metal?: number;
  /** 材の角の線の濃さ */
  crease?: number;
}
const FINISH: Partial<Record<MaterialTag, Finish>> = {
  spruce: { gloss: 0.3, power: 26, rim: 0.12, dark: 0.55, crease: 0.4 },
  wood: { gloss: 0.42, power: 34, rim: 0.2, dark: 0.62, crease: 0.45 },
  ebony: { gloss: 0.42, power: 30, rim: 0.3, dark: 0.55, crease: 0.55 },
  brass: { gloss: 0.8, power: 22, rim: 0.3, dark: 0.7, metal: 0.55, crease: 0.35 },
  steel: { gloss: 0.8, power: 30, rim: 0.35, dark: 0.68, metal: 0.5, crease: 0.35 },
  membrane: { gloss: 0.12, power: 10, rim: 0.1, dark: 0.42, crease: 0.35 },
  felt: { gloss: 0.03, power: 6, rim: 0.12, dark: 0.55, crease: 0.25 },
  stone: { gloss: 0.12, power: 12, rim: 0.1, dark: 0.55, crease: 0.35 },
  mic_body: { gloss: 0.6, power: 26, rim: 0.4, dark: 0.6, metal: 0.4, crease: 0.4 },
  mic_grille: { gloss: 0.55, power: 14, rim: 0.35, dark: 0.55, metal: 0.25, crease: 0.45 },
  stand: { gloss: 0.4, power: 24, rim: 0.35, dark: 0.6, metal: 0.3 },
  panel: { gloss: 0.03, power: 8, rim: 0.08, dark: 0.5, crease: 0.45 },
};

type Segments = (readonly [Vec3, Vec3])[];
const segCache = new WeakMap<readonly Vec3[], Segments>();
/** 面と、向き `axes` に間隔 `step` で並ぶ平面の交わり(木目・板の継ぎ目・網の線)。面が同じ間は使い回す */
function hatch(points: readonly Vec3[], axes: readonly Vec3[], step: number): Segments {
  const hit = segCache.get(points);
  if (hit) return hit;
  const out: Segments = [];
  for (const axis of axes) {
    const at = points.map((p) => dot(p, axis) / step);
    const hi = Math.floor(Math.max(...at));
    for (let k = Math.ceil(Math.min(...at)); k <= hi; k++) {
      const cut: Vec3[] = [];
      points.forEach((p, i) => {
        const j = (i + 1) % points.length;
        const a = at[i] < k,
          b = at[j] < k;
        if (a !== b) cut.push(lerp3(p, points[j], (k - at[i]) / (at[j] - at[i])));
      });
      if (cut.length >= 2) out.push([cut[0], cut[1]]);
    }
  }
  segCache.set(points, out);
  return out;
}

const X: Vec3 = [1, 0, 0],
  Y: Vec3 = [0, 1, 0],
  Z: Vec3 = [0, 0, 1];
const SOUNDBOARD_AXIS: Vec3 = normalize([1, 0.35, 0]);
const grainCacheOther = new Map<string, [axis: Vec3, step: number] | null>();
const grainCacheGuitar = new Map<string, [axis: Vec3, step: number] | null>();
/** 木目の並ぶ向きと間隔(m)。ギターは弦(横)に沿い、バイオリン族は縦、ピアノの響板は斜め(部品名ごとにキャッシュ) */
function grainOf(part: string, guitar: boolean): [axis: Vec3, step: number] | null {
  const cache = guitar ? grainCacheGuitar : grainCacheOther;
  const hit = cache.get(part);
  if (hit !== undefined) return hit;
  let res: [axis: Vec3, step: number] | null = null;
  if (part === "instrument/top") res = guitar ? [Z, 0.007] : [X, 0.006];
  else if (part === "instrument/body") res = [guitar ? Z : X, 0.018];
  else if (part === "instrument/soundboard") res = [SOUNDBOARD_AXIS, 0.022];
  else if (/^instrument\/(front-board|cabinet|baffle)$/.test(part)) res = [X, 0.03];
  else if (/^instrument\/(frame$|bar-)/.test(part)) res = [X, 0.012];
  else if (/^instrument\/(struck-object|floorboard)/.test(part)) res = [X, 0.016];
  else if (part === "instrument/shell") res = [Z, 0.03];
  cache.set(part, res);
  return res;
}

/** 描く 1 枚の間、変わらない物 */
interface Frame {
  /** 1m 先の 1m の大きさ(px)。細かすぎる模様を引かないために使う */
  pxPerM: number;
  guitar: boolean;
  /** 計算だけの部屋(dry_close)。壁と床を薄く描く */
  dry: boolean;
  /** ピアノの蓋の濃さ */
  lid: number;
  /** 板張りの床 */
  planks: boolean;
  t: StudioTheme;
}

function finish(f: Finish, fr: Frame): MaterialShader {
  const t = fr.t;
  const creaseStyle = f.crease ? { color: t.edge, opacity: f.crease, width: 0.8 } : undefined;
  return ({ mesh, normal, view, points, depth }): FaceStyle => {
    // 上から見るほど、開いた蓋を透かす(下のマイクと響板が隠れないように)
    const opacity = mesh.part === "instrument/lid" ? fr.lid : 1;
    const nx = normal[0], ny = normal[1], nz = normal[2];
    const vx = view[0], vy = view[1], vz = view[2];
    const key = Math.max(0, nx * KEY[0] + ny * KEY[1] + nz * KEY[2]);
    const hx = KEY[0] + vx, hy = KEY[1] + vy, hz = KEY[2] + vz;
    const hlen = Math.hypot(hx, hy, hz);
    const half = hlen > 1e-10 ? Math.max(0, (nx * hx + ny * hy + nz * hz) / hlen) : 0;
    const ndv = nx * vx + ny * vy + nz * vz;
    const facing = Math.max(0, ndv);
    // 環境光は上からほど明るい。下を向く面ほど陰る
    const lit = clamp(0.24 + 0.22 * (0.5 + 0.5 * nz) + 0.62 * key, 0, 1);
    let floor = 0,
      shine = f.gloss * half ** f.power + 0.1 * key;
    if (f.metal) {
      // 映り込み: 反射した向きの高さで、明るい天井と暗い床が帯になって見える
      const k2 = 2 * ndv;
      const rx = nx * k2 - vx;
      const rz = nz * k2 - vz;
      const band = 0.5 + 0.5 * Math.sin(rz * 5.2 + rx * 2.1);
      const b2 = band * band;
      shine = 1 - (1 - Math.min(1, shine)) * (1 - f.metal * 0.7 * b2 * b2);
      floor = f.metal * 0.6 * clamp(0.25 - rz, 0, 1);
    }
    const rimDot = Math.max(0, nx * RIM[0] + ny * RIM[1] + nz * RIM[2]);
    const overlays = [
      { color: t.light, opacity: shine },
      { color: t.rim, opacity: f.rim * (1 - facing) ** 2.2 * (0.35 + 0.65 * rimDot) },
    ];
    const net = mesh.material === "mic_grille",
      g = net ? null : grainOf(mesh.part, fr.guitar),
      step = net ? 0.005 : (g?.[1] ?? 0),
      px = (step * fr.pxPerM) / Math.max(0.05, depth);
    return {
      opacity,
      shade: clamp(f.dark * (1 - lit) + floor, 0, 0.85),
      overlays,
      // 模様は、線の間が 2px より狭くなる遠さでは消えていく
      lines: px > 1.8 ? { segments: hatch(points, g ? [g[0]] : [X, Y, Z], step), color: t.shadow, opacity: clamp((px - 1.8) / 4, 0, 1) * (net ? 0.5 : 0.2), width: 0.7 } : undefined,
      crease: creaseStyle,
    };
  };
}

function shaders(fr: Frame, polarAmount: (m: Mesh3D) => number): Partial<Record<MaterialTag, MaterialShader>> {
  const t = fr.t;
  const out: Partial<Record<MaterialTag, MaterialShader>> = {};
  for (const [k, f] of Object.entries(FINISH)) out[k as MaterialTag] = finish(f, fr);
  out.floor = ({ points }) => ({
    opacity: fr.dry ? 0.35 : 1,
    shade: 0.3,
    // 板・石の継ぎ目
    lines: { segments: hatch(points, fr.planks ? [X] : [X, Y], fr.planks ? 0.125 : 0.5), color: t.shadow, opacity: 0.22 },
  });
  out.wall = ({ face, view, points, mesh }) => {
    // 部屋の内側を向いた面だけを塗る(壁の厚みと裏は描かない)
    if (dot(face.normal, view) <= 0) return { opacity: 0 };
    const side = Math.abs(face.normal[2]) < 0.5;
    return {
      opacity: fr.dry ? 0.16 : 1,
      shade: 0.42 - 0.2 * Math.max(0, dot(face.normal, KEY)),
      lines: side ? { segments: hatch(points, [mesh.part === "room/left" || mesh.part === "room/right" ? Y : X], 0.2), color: t.shadow, opacity: 0.22 } : undefined,
    };
  };
  out.glass = ({ mesh, normal, view }) => ({
    opacity: mesh.part.startsWith("room/") ? 0.55 : 0.72,
    shade: 0.25,
    overlays: [
      // ガラスは斜めから見るほど映り込む
      { color: t.rim, opacity: 0.15 + 0.6 * (1 - Math.max(0, dot(normal, view))) ** 2 },
      { color: t.light, opacity: 0.7 * Math.max(0, dot(normal, normalize(add(KEY, view)))) ** 40 },
    ],
    crease: { color: t.light, opacity: 0.4, width: 0.8 },
  });
  out.polar = ({ mesh, normal, view }) => {
    // 縁ほど濃い、薄い膜。正面は透けて、中のマイクが見える
    const edge = (1 - Math.abs(dot(normal, view))) ** 2;
    return { opacity: polarAmount(mesh) * (0.045 + 0.26 * edge), shade: 0, overlays: [{ color: t.light, opacity: 0.25 * edge }] };
  };
  return out;
}

// ---- 名前 ----
/** 放射点の名前(specs.ts は日本語)の英語 */
const POINT_EN: Record<string, string> = {
  低音響板: "Bass soundboard", 高音響板: "Treble soundboard", ハンマー蓋: "Hammers & lid", "12F": "12th fret", ブリッジ胴: "Bridge & body", サウンドホール: "Sound hole", "駒・胴": "Bridge & body",
  "f 字孔": "F-hole", 指板: "Fingerboard", "駒・表板": "Bridge & top", 弓の接点: "Bow contact", 歌口: "Mouth hole", 音孔: "Tone holes", 管端: "Open end", リード: "Reed", ベル: "Bell", マウスピース: "Mouthpiece",
  バルブ管: "Valves", 後壁方向の有効放射点: "Toward the back wall", 後向きベル: "Rear-facing bell", 上膜: "Batter head", "下膜・響き線": "Snare side", シェル: "Shell", 打面: "Batter head", 裏膜: "Resonant head", カップ: "Bell",
  縁: "Edge", 全体: "Whole plate", 打つ側の膜: "Struck side", 向かいの膜: "Far side", 釜: "Kettle", 音板: "Bars", 共鳴管: "Resonators", 枠: "Frame", 触点: "Contact", 物の面: "Object face", 台: "Rest", 靴の接地点: "Shoe contact",
  床板: "Floorboards", 床下: "Under the floor", 歯と爪: "Teeth & pawl", 筐体: "Housing", 音源: "Source",
};
const pointName = (ja: string) => tr(ja, POINT_EN[ja] ?? ja);

/** 弾く位置・弓の位置・打つ位置の名前(位置の操作が無い楽器は null) */
export function actionName(scene: AcousticScene): string | null {
  if (!scene.actionPath) return null;
  const p = INSTRUMENTS[scene.state.model].action?.parameter;
  return p === "pluck_pos" ? tr("弾く位置", "Playing position") : p === "bow_position" ? tr("弓の位置", "Bow position") : tr("打つ位置", "Strike position");
}

// ---- 重ね描き ----
type Ctx = CanvasRenderingContext2D;
type Project = (p: Vec3) => ScreenPoint;
const TAU = Math.PI * 2;

/** 折れ線を道にする。1 点でも視点の後ろなら描かない */
function path(g: Ctx, pts: readonly ScreenPoint[], close = false): boolean {
  if (pts.some((p) => !p.visible)) return false;
  g.beginPath();
  pts.forEach((p, i) => (i ? g.lineTo(p.x, p.y) : g.moveTo(p.x, p.y)));
  if (close) g.closePath();
  return true;
}
function dotAt(g: Ctx, p: ScreenPoint, r: number, fill: string, alpha: number) {
  g.globalAlpha = alpha;
  g.fillStyle = fill;
  g.beginPath();
  g.arc(p.x, p.y, r, 0, TAU);
  g.fill();
}
/** 単位円テーブル(三角関数を毎フレーム回さないためキャッシュ) */
const unitCircleCache = new Map<number, [Float64Array, Float64Array]>();
function unitCircle(n: number): [Float64Array, Float64Array] {
  let hit = unitCircleCache.get(n);
  if (hit) return hit;
  const cs = new Float64Array(n);
  const sn = new Float64Array(n);
  for (let i = 0; i < n; i++) {
    const a = (i / n) * TAU;
    cs[i] = Math.cos(a);
    sn[i] = Math.sin(a);
  }
  hit = [cs, sn];
  unitCircleCache.set(n, hit);
  return hit;
}
/** 床と平行な円 */
function ring(project: Project, c: Vec3, r: number, n = 40): ScreenPoint[] {
  const [cs, sn] = unitCircle(n);
  const out = new Array<ScreenPoint>(n);
  const cx = c[0], cy = c[1], cz = c[2];
  for (let i = 0; i < n; i++) out[i] = project([cx + r * cs[i], cy + r * sn[i], cz]);
  return out;
}

/** 札(角を丸めた暗い下地 + 字)。画面からはみ出さない */
function chip(g: Ctx, t: StudioTheme, text: string, x: number, y: number, w: number, opts: { color?: string; center?: boolean } = {}) {
  const bw = g.measureText(text).width + 12,
    bx = clamp(opts.center ? x - bw / 2 : x, 4, Math.max(4, w - bw - 4));
  g.globalAlpha = 0.78;
  g.fillStyle = t.shadow;
  g.beginPath();
  g.roundRect(bx, y - 9, bw, 18, 5);
  g.fill();
  g.globalAlpha = 1;
  g.fillStyle = opts.color ?? t.text;
  g.fillText(text, bx + 6, y + 0.5);
}

/** 点の凸包(床の影の形) */
function hull(points: readonly Vec3[]): Vec3[] {
  const p = [...points].sort((a, b) => a[0] - b[0] || a[1] - b[1]);
  const half = (list: Vec3[]) => {
    const h: Vec3[] = [];
    for (const q of list) {
      while (h.length > 1) {
        const a = h[h.length - 2],
          b = h[h.length - 1];
        if ((b[0] - a[0]) * (q[1] - a[1]) - (b[1] - a[1]) * (q[0] - a[0]) > 0) break;
        h.pop();
      }
      h.push(q);
    }
    h.pop();
    return h;
  };
  return [...half(p), ...half(p.reverse())];
}
const footCache = new WeakMap<Mesh3D, Vec3[]>();
/** 楽器が床に落とす影の輪郭(楽器のメッシュが同じ間は使い回す)。弓は動くたびに影が揺れるので入れない */
function footprint(scene: AcousticScene): Vec3[] {
  const body = scene.meshes.filter((m) => m.part.startsWith("instrument/") && m.faces.length && !m.part.includes("bow-"));
  if (!body.length) return [];
  const hit = footCache.get(body[0]);
  if (hit) return hit;
  const out = hull(body.flatMap((m) => m.vertices));
  footCache.set(body[0], out);
  return out;
}

/** 組のマイクは 1 本のスタンドに載せる(離して立てる AB だけ 2 本)。2 つ目のスタンドは描かない */
const sharesStand = (scene: AcousticScene, capsule: string) => capsule === "close-1" && scene.state.miking !== "ab_spaced";

/** 部屋を描いた後・物を描く前: 床の明かり・壁の陰・切り取った壁・物差し・影 */
function drawGround(g: Ctx, scene: AcousticScene, project: Project, camera: OrbitCamera, t: StudioTheme, showRoom: boolean) {
  const room = scene.state.room,
    [w, d, h] = ROOMS[room].dims,
    dry = !ROOMS[room].reflections,
    cut = cutawayWalls(scene, camera);
  const [ox, oy] = scene.origin;
  if (showRoom) {
    // 真ん中の明かり(12 段の同心円 + 事前計算テーブルで滑らかさと描画負荷を両立)
    const spotScale = Math.min(1.25, w / 5);
    const spotCenter: Vec3 = [ox, oy - 0.5, 0.003];
    g.globalAlpha = 0.0225;
    g.fillStyle = t.light;
    for (let i = 0; i < 12; i++) {
      if (!path(g, ring(project, spotCenter, (0.3 + i * 0.204) * spotScale, 36), true)) continue;
      g.fill();
    }
    const walls: ["left" | "right" | "back" | "front", Vec3, Vec3][] = [
      ["left", [0, 0, 0], [0, d, 0]],
      ["right", [w, 0, 0], [w, d, 0]],
      ["back", [0, d, 0], [w, d, 0]],
      ["front", [0, 0, 0], [w, 0, 0]],
    ];
    for (const [id, a, b] of walls) {
      const up: Vec3 = [0, 0, h],
        quad = [a, b, add(b, up), add(a, up)].map(project);
      if (cut.has(id)) {
        // 手前の壁は切り取って、床から 10cm だけ残す(部屋の境が分かるように)
        if (path(g, [a, b, add(b, [0, 0, 0.1]), add(a, [0, 0, 0.1])].map(project), true)) {
          g.globalAlpha = dry ? 0.12 : 0.45;
          g.fillStyle = t.materials.wall;
          g.fill();
          g.globalAlpha = 0.5;
          g.strokeStyle = t.light;
          g.lineWidth = 0.8;
          g.stroke();
        }
        if (path(g, quad, true)) {
          g.setLineDash([3, 5]);
          g.globalAlpha = 0.2;
          g.strokeStyle = t.grid;
          g.lineWidth = 1;
          g.stroke();
          g.setLineDash([]);
        }
        continue;
      }
      if (dry || !path(g, quad, true)) continue;
      // 床・天井との境ほど暗い
      const mid = scale(add(a, b), 0.5),
        lo = project(mid),
        hi = project(add(mid, up));
      if (!lo.visible || !hi.visible) continue;
      const grad = g.createLinearGradient(lo.x, lo.y, hi.x, hi.y);
      for (const [at, alpha] of [[0, 0.55], [0.28, 0.12], [0.6, 0.08], [1, 0.62]]) grad.addColorStop(at, t.fade("--a3d-shadow", alpha));
      g.globalAlpha = 1;
      g.fillStyle = grad;
      g.fill();
      g.globalAlpha = 0.35;
      g.strokeStyle = t.edge;
      g.lineWidth = 1.2;
      g.stroke();
    }
    // 床の縁の物差し(1m ごと)。見ている側の縁に置く
    const atFar = Math.cos(camera.yaw) < 0,
      atRight = Math.sin(camera.yaw) >= 0;
    g.font = t.font;
    g.textBaseline = "middle";
    g.textAlign = "center";
    const tick = (at: Vec3, out: Vec3, label: string) => {
      const [p, q, r] = [0, 0.09, 0.24].map((k) => project(add(at, scale(out, k))));
      if (!path(g, [p, q])) return;
      g.globalAlpha = 0.6;
      g.strokeStyle = t.grid;
      g.lineWidth = 1;
      g.stroke();
      g.globalAlpha = 0.75;
      g.fillStyle = t.mutedText;
      if (r.visible) g.fillText(label, r.x, r.y);
    };
    for (let x = 0; x <= w + 1e-6; x++) tick([x, atFar ? d : 0, 0], [0, atFar ? 1 : -1, 0], x ? `${x}` : "0 m");
    for (let y = 1; y <= d + 1e-6; y++) tick([atRight ? w : 0, y, 0], [atRight ? 1 : -1, 0, 0], `${y}`);
    g.textAlign = "left";
  }
  // 楽器の影: 床へ落とした輪郭を、外ほど薄く重ねる(放射距離を事前計算して 8 段で滑らかに描画)
  const feet = footprint(scene);
  if (feet.length > 2) {
    const c = scale(feet.reduce(add, [0, 0, 0] as Vec3), 1 / feet.length);
    const invDist = feet.map(([x, y]) => 1 / (Math.hypot(x - c[0], y - c[1]) || 1));
    const pts = new Array<ScreenPoint>(feet.length);
    g.globalAlpha = 0.105;
    g.fillStyle = t.shadow;
    for (let i = 0; i < 8; i++) {
      const spread = 0.01 + i * 0.036;
      for (let j = 0; j < feet.length; j++) {
        const dx = feet[j][0] - c[0], dy = feet[j][1] - c[1];
        const k = 1 + spread * invDist[j];
        pts[j] = project([c[0] + dx * k + 0.05, c[1] + dy * k + 0.05, 0.004]);
      }
      if (!path(g, pts, true)) continue;
      g.fill();
    }
  }
  // マイクスタンドの足元の輪
  for (const c of scene.capsules) {
    if ((c.room && !(scene.state.room_mic > 0)) || sharesStand(scene, c.id)) continue;
    const at: Vec3 = [c.pos[0] - c.axis[0] * 0.16, c.pos[1] - c.axis[1] * 0.16, 0.005];
    for (const r of [0.3, 0.2]) {
      if (!path(g, ring(project, at, r), true)) continue;
      g.globalAlpha = 0.14;
      g.fillStyle = t.shadow;
      g.fill();
    }
    if (path(g, ring(project, at, 0.27), true)) {
      g.globalAlpha = 0.35;
      g.strokeStyle = c.room ? t.ray : t.handle;
      g.lineWidth = 1;
      g.stroke();
    }
  }
  g.globalAlpha = 1;
}

export type AxisId = "+x" | "-x" | "+y" | "-y" | "+z" | "-z";

export interface AxisNode {
  id: AxisId;
  label: string;
  positive: boolean;
  x: number;
  y: number;
  depth: number;
  r: number;
  axis: "x" | "y" | "z";
}

/** 右上の XYZ 軸ギズモの配置と各軸端の 2D 座標(描画とクリック判定で共通利用) */
export function axisGizmoLayout(camera: OrbitCamera, w: number, h: number, compact = false): { cx: number; cy: number; radius: number; nodes: AxisNode[] } {
  const radius = compact || h < 240 ? 20 : 27;
  const pad = compact || h < 240 ? 12 : 16;
  const cx = w - radius - pad;
  const cy = radius + pad;
  const f = cameraFrame(camera);
  const dirs: readonly [AxisId, "x" | "y" | "z", string, boolean, Vec3][] = [
    ["+x", "x", "X", true, [1, 0, 0]],
    ["-x", "x", "-X", false, [-1, 0, 0]],
    ["+y", "y", "Y", true, [0, 1, 0]],
    ["-y", "y", "-Y", false, [0, -1, 0]],
    ["+z", "z", "Z", true, [0, 0, 1]],
    ["-z", "z", "-Z", false, [0, 0, -1]],
  ];
  const nodes: AxisNode[] = dirs.map(([id, axis, label, positive, v]) => {
    const sx = dot(v, f.right);
    const sy = -dot(v, f.up);
    const depth = dot(v, f.forward);
    return {
      id,
      axis,
      label,
      positive,
      x: cx + sx * radius,
      y: cy + sy * radius,
      depth,
      r: positive ? (compact ? 6.5 : 8) : compact ? 3.5 : 4.5,
    };
  });
  // 奥(depth が大きい)から手前へ並べて描く
  nodes.sort((a, b) => b.depth - a.depth);
  return { cx, cy, radius, nodes };
}

export interface OverlayState {
  /** マウスの下・つかんでいる操作点・選択中の機材 */
  hover: SceneHandle["id"] | null;
  drag: SceneHandle["id"] | null;
  selected?: SceneHandle["id"] | null;
  /** 右上 XYZ 軸ギズモのマウスの下 */
  axisHover?: AxisId | null;
  /** 狭い絵(エフェクトの枠)では、札と数字を絞る */
  compact?: boolean;
  /** 聴き比べ中などで、つかめない */
  locked?: boolean;
  /** 楽器の既定に任せている値(数字に「自動」と添える) */
  distanceAuto?: boolean;
  actionAuto?: boolean;
}

/** 反射の線は、放射点ごとにいちばん手前のマイクへの物だけ(部屋のマイクへは 1 点目から)。全部引くと絵が埋まる */
const rayShown = (scene: AcousticScene, source: string, capsule: string) => capsule === "close-0" || (scene.state.room_mic > 0 && source === "source-0" && capsule.startsWith("room-"));

/** 壁に当たる所の小さな光。遠回りするほど弱い */
function drawBounces(g: Ctx, scene: AcousticScene, project: Project, t: StudioTheme) {
  for (const r of scene.reflections) {
    if (!r.active || !rayShown(scene, r.sourceId, r.capsuleId)) continue;
    const p = project(r.points[1]);
    if (!p.visible) continue;
    const a = clamp(1.6 / r.length, 0.12, 0.7);
    dotAt(g, p, 4.5, t.ray, a * 0.35);
    dotAt(g, p, 1.7, t.ray, a);
  }
  g.globalAlpha = 1;
}

/** 放射点。高域がマイクの側(手前)へ強く出る点ほど、輪が増えて前へ伸びる */
function drawPoints(g: Ctx, scene: AcousticScene, project: Project, t: StudioTheme, w: number, labels: boolean) {
  const taken: { x: number; y: number }[] = [];
  for (const e of scene.emitters) {
    const p = project(e.world);
    if (!p.visible) continue;
    const n = 1 + Math.round(e.directivity_hf * 5);
    for (let i = 1; i <= n; i++) {
      const r = 0.016 + 0.011 * i;
      const pts = Array.from({ length: 28 }, (_, k) => project([e.world[0] + r * Math.cos((k / 28) * TAU), e.world[1] - 0.028 * i, e.world[2] + r * Math.sin((k / 28) * TAU)]));
      if (!path(g, pts, true)) continue;
      g.globalAlpha = 0.75 * (1 - (i - 1) / (n + 1));
      g.strokeStyle = t.emitter;
      g.lineWidth = 1.3;
      g.stroke();
    }
    dotAt(g, p, 8, t.emitter, 0.28);
    dotAt(g, p, 3.2, t.emitter, 1);
    if (!labels) continue;
    const name = pointName(e.name),
      x = clamp(p.x + 12, 4, w - g.measureText(name).width - 4);
    let y = p.y - 10;
    // 前の名前と重なったら、その上へ
    for (const q of taken) if (Math.abs(q.x - x) < 80 && Math.abs(q.y - y) < 14) y = q.y - 14;
    taken.push({ x, y });
    g.fillStyle = t.shadow;
    g.fillText(name, x + 1, y + 1);
    g.fillStyle = t.emitter;
    g.fillText(name, x, y);
  }
  g.globalAlpha = 1;
}

/** つまむ所: 距離の寸法線・角度の扇・弾く位置の道と、その点 */
function drawHandles(g: Ctx, scene: AcousticScene, project: Project, t: StudioTheme, w: number, o: OverlayState) {
  const { distance_m, angle_deg } = scene.state,
    center = add(scene.origin, [0, -distance_m, 0]),
    act = o.drag ?? o.hover ?? o.selected ?? null;
  const line = (pts: readonly ScreenPoint[], on: boolean, base: string, dash: number[] = []) => {
    if (!path(g, pts)) return;
    g.setLineDash(dash);
    // 明るい材の上でも読めるよう、下に影を敷く
    g.globalAlpha = 0.5;
    g.strokeStyle = t.shadow;
    g.lineWidth = 3.4;
    g.stroke();
    g.globalAlpha = on ? 1 : 0.88;
    g.strokeStyle = on ? t.handleHot : base;
    g.lineWidth = on ? 2.2 : 1.4;
    g.stroke();
    g.setLineDash([]);
  };
  const b = project(center),
    turning = act === "mic-angle";
  line([project(scene.origin), b], act === "mic-distance", t.handle, [5, 4]);
  if (Math.abs(angle_deg) > 0.5 || turning) {
    const arc = Array.from({ length: 25 }, (_, i) => {
      const x = ((angle_deg * i) / 24) * (Math.PI / 180);
      return project(add(center, [-0.24 * Math.sin(x), 0.24 * Math.cos(x), 0]));
    });
    if (path(g, [b, ...arc], true)) {
      g.globalAlpha = 0.2;
      g.fillStyle = t.handle;
      g.fill();
    }
    line(arc, false, t.handle);
  }
  const grip = scene.handles.find((h) => h.id === "mic-angle");
  if (grip) line([b, project(grip.point)], turning, t.handle);
  if (scene.actionPath) {
    const at = scene.actionPath;
    line(Array.from({ length: 33 }, (_, i) => project(at(i / 32))), act === "action", t.materials.polar);
    for (const k of [0, 1]) {
      const p = project(at(k));
      if (p.visible) dotAt(g, p, 2, t.materials.polar, 0.9);
    }
  }
  for (const h of scene.handles) {
    const p = project(h.point);
    if (!p.visible) continue;
    const on = act === h.id,
      sel = o.selected === h.id && o.drag !== h.id,
      base = h.id === "action" ? t.materials.polar : t.handle,
      r = o.drag === h.id ? 8.5 : on ? 7.5 : 5.5,
      a = o.locked ? 0.45 : 1;
    if (on) dotAt(g, p, r + 8, base, 0.28);
    if (sel) {
      g.globalAlpha = 0.85 * a;
      g.strokeStyle = base;
      g.lineWidth = 1.6;
      g.beginPath();
      g.arc(p.x, p.y, r + 5.5, 0, Math.PI * 2);
      g.stroke();
    }
    dotAt(g, p, r + 2, t.shadow, a);
    dotAt(g, p, r, on ? t.handleHot : base, a);
    dotAt(g, p, r * 0.42, on ? base : t.shadow, a);
  }
  g.globalAlpha = 1;
  // 値の札は、つかんでいる所・マウスの下の所だけ(ふだんは角の表示にある)
  const at = scene.handles.find((h) => h.id === act);
  if (!at) return;
  const p = project(at.point);
  const text =
    act === "action"
      ? `${actionName(scene)} ${Math.round(scene.state.action_pos * 100)}%`
      : turning
        ? `${tr("角度", "Angle")} ${signed(angle_deg)}`
        : `${tr("距離", "Distance")} ${distance_m.toFixed(2)} m`;
  if (p.visible) chip(g, t, text, p.x, p.y < 40 ? p.y + 26 : p.y - 26, w, { center: true });
}
const signed = (deg: number) => `${deg > 0 ? "+" : ""}${deg.toFixed(0)}°`;

/** 左下の角の数字 */
function drawHud(g: Ctx, scene: AcousticScene, t: StudioTheme, w: number, h: number, o: OverlayState) {
  const m = scene.metrics,
    act = o.drag ?? o.hover ?? o.selected ?? null,
    auto = ` (${tr("自動", "auto")})`,
    name = actionName(scene);
  const rows: [string, string, SceneHandle["id"]?][] = [
    [tr("距離", "Distance"), `${m.distance_m.toFixed(2)} m${o.distanceAuto ? auto : ""}`, "mic-distance"],
    [tr("角度", "Angle"), signed(m.angle_deg), "mic-angle"],
    [tr("近接効果", "Proximity"), `+${m.proximity_db.toFixed(1)} dB`],
    [tr("部屋の響き", "Room RT60"), m.reflectionsEnabled ? `${m.rt60.toFixed(2)} s` : tr("なし", "none")],
  ];
  if (name) rows.push([name, `${Math.round(scene.state.action_pos * 100)}%${o.actionAuto ? auto : ""}`, "action"]);
  // 狭い・低い絵: 値だけを 1 行に
  if (o.compact || h < 260) return chip(g, t, rows.map(([, v]) => v).join("  ·  "), 6, h - 14, w);
  const width = (i: 0 | 1) => Math.max(...rows.map((r) => g.measureText(r[i]).width));
  const bw = width(0) + width(1) + 34,
    bh = rows.length * 17 + 12,
    x = 10,
    y = h - bh - 10;
  g.globalAlpha = 0.72;
  g.fillStyle = t.shadow;
  g.beginPath();
  g.roundRect(x, y, bw, bh, 7);
  g.fill();
  g.globalAlpha = 0.18;
  g.strokeStyle = t.grid;
  g.lineWidth = 1;
  g.stroke();
  g.globalAlpha = 1;
  rows.forEach(([n, value, id], i) => {
    const on = id !== undefined && id === act,
      cy = y + 14.5 + 17 * i;
    g.fillStyle = on ? t.handle : t.mutedText;
    g.fillText(n, x + 10, cy);
    g.fillStyle = on ? t.handleHot : t.text;
    g.textAlign = "right";
    g.fillText(value, x + bw - 10, cy);
    g.textAlign = "left";
  });
}

/** 右上の XYZ 軸ギズモ(カメラの向きに連動し、クリックで上面・横面・正面へ切り替えられる) */
function drawAxisGizmo(g: Ctx, camera: OrbitCamera, t: StudioTheme, w: number, h: number, o: OverlayState) {
  if (w < 120 || h < 100) return;
  const { cx, cy, radius, nodes } = axisGizmoLayout(camera, w, h, !!o.compact);
  const axisColor = (a: "x" | "y" | "z") => (a === "x" ? t.axisX : a === "y" ? t.axisY : t.axisZ);
  g.save();
  // どの壁・背景の上でも見やすい半透明の台座リング
  g.globalAlpha = 0.54;
  g.fillStyle = t.shadow;
  g.beginPath();
  g.arc(cx, cy, radius + 11, 0, Math.PI * 2);
  g.fill();
  g.globalAlpha = 0.22;
  g.strokeStyle = t.grid;
  g.lineWidth = 1;
  g.stroke();

  for (const n of nodes) {
    const col = axisColor(n.axis);
    const hot = o.axisHover === n.id;
    const front = n.depth <= 0.15;
    if (n.positive) {
      g.globalAlpha = hot ? 1 : front ? 0.92 : 0.45;
      g.strokeStyle = hot ? t.handleHot : col;
      g.lineWidth = hot ? 2.6 : 1.9;
      g.beginPath();
      g.moveTo(cx, cy);
      g.lineTo(n.x, n.y);
      g.stroke();
    }
    g.beginPath();
    g.arc(n.x, n.y, hot ? n.r + 1.5 : n.r, 0, Math.PI * 2);
    if (n.positive || hot) {
      g.globalAlpha = hot ? 1 : front ? 0.96 : 0.52;
      g.fillStyle = hot ? t.handleHot : col;
      g.fill();
    } else {
      g.globalAlpha = front ? 0.55 : 0.28;
      g.fillStyle = t.shadow;
      g.fill();
      g.strokeStyle = col;
      g.lineWidth = 1.2;
      g.stroke();
    }
    if (n.positive || hot) {
      g.globalAlpha = hot ? 1 : front ? 1 : 0.72;
      g.fillStyle = t.shadow;
      g.font = `700 ${o.compact ? 8.5 : 9.5}px 'Segoe UI', system-ui, sans-serif`;
      g.textAlign = "center";
      g.textBaseline = "middle";
      g.fillText(n.label, n.x, n.y + 0.5);
    }
  }
  g.restore();
  if (o.axisHover && !o.compact) {
    const tip =
      o.axisHover === "+z" || o.axisHover === "-z"
        ? tr("上面へ", "Top view")
        : o.axisHover === "+x" || o.axisHover === "-x"
          ? tr("横面へ", "Side view")
          : o.axisHover === "+y"
            ? tr("演奏者視点へ", "Player view")
            : tr("斜め 3D へ", "3D view");
    chip(g, t, tip, cx, cy + radius + 22, w, { center: true });
  }
}

function drawRoomMics(g: Ctx, scene: AcousticScene, project: Project, t: StudioTheme, w: number, h: number) {
  if (!(scene.state.room_mic > 0)) return;
  const [a, b] = scene.capsules.filter((x) => x.room);
  const p = project(add(lerp3(a.pos, b.pos, 0.5), [0, 0, 0.16]));
  // 左下の数字の枠に重なる所では出さない
  if (p.visible && p.x > 0 && p.x < w && !(p.x < 210 && p.y > h - 130)) chip(g, t, `${tr("部屋のマイク", "Room mics")} ${Math.round(scene.state.room_mic * 100)}%`, p.x, Math.max(14, p.y), w, { center: true, color: t.ray });
}

/** 操作の線は重ね描きで、つまむ点と一緒に描く */
const HIDDEN = new Set(["rig/aim", "rig/distance", "instrument/action-path", "room/reference-height"]);
/** 胴に貼り付いた部品を、重なる順に手前へ寄せる量(m)。上の物ほど大きい */
const LAYERS: [RegExp, number][] = [
  [/\/bow-/, 0.13],
  [/\/string-/, 0.11],
  [/\/fret-/, 0.1],
  [/\/(bridge|fingerboard|f-hole-.*|soundhole|tuner-.*)$/, 0.08],
  [/\/(plate|rim-top)$/, 0.07],
  [/\/key-black-/, 0.09],
  [/\/knob-/, 0.1],
  [/\/sp-.*-cap$/, 0.09],
  [/\/sp-.*-cone$/, 0.07],
  [/\/(top|soundboard|front-board|key-white-.*|woofer.*|tweeter.*|sp-.*-frame|amp-panel|trim|riser-trim)$/, 0.05],
  [/\/(lug|baffle|grille|amp-vent)/, 0.025],
  // 支える棒は、載せている物の裏へ
  [/\/(shaft|stereo-bar)$/, -0.04],
];
const depthBiasCache = new Map<string, number>();
/** 表が奥を向いているとき(弦楽器を後ろから見るとき)は、逆に胴の裏へ回す(部品名ごとにキャッシュ) */
function depthBias(m: Mesh3D, behind: boolean): number {
  let by = depthBiasCache.get(m.part);
  if (by === undefined) {
    by = LAYERS.find(([re]) => re.test(m.part))?.[1] ?? 0;
    depthBiasCache.set(m.part, by);
  }
  return behind && by > 0 ? -by : by;
}

/** スタジオを 1 枚描く。幅・高さは CSS の px(画素比は呼び出し側が変換で掛ける) */
export function renderStudio(g: Ctx, w: number, h: number, scene: AcousticScene, camera: OrbitCamera, show: ShowFlags, overlay: OverlayState, scope?: Element | null) {
  const { room, room_mic, model } = scene.state,
    t = studioTheme(room, scope);
  const sky = g.createLinearGradient(0, 0, 0, h);
  sky.addColorStop(0, color("--a3d-bg-top", undefined, scope));
  sky.addColorStop(1, color("--a3d-bg", undefined, scope));
  t.background = sky;
  const polarAmount = (m: Mesh3D) => (m.part.startsWith("room-") ? 0.25 + 0.35 * room_mic : 1);
  const fr: Frame = { pxPerM: h / (2 * Math.tan(camera.fov / 2)), guitar: model.includes("guitar"), dry: !ROOMS[room].reflections, planks: ROOM_LOOK[room] === "wood", lid: 1 - 0.82 * clamp((camera.pitch - 0.7) / 0.5, 0, 1), t };
  // 弦・弓の楽器とスピーカーの表は手前(-Y)向き
  const behind = !/piano|drum|tom/.test(model) && cameraFrame(camera).eye[1] > scene.origin[1];
  renderAcousticScene(g, w, h, scene, camera, t, {
    showRoom: show.room,
    showPolar: show.polar,
    showReflections: show.rays,
    showMarkers: false,
    showMetrics: false,
    shaders: shaders(fr, polarAmount),
    lineStyle: (m): LineStyle | void => {
      if (m.part.startsWith("room/grid")) return { stroke: t.grid, opacity: 0.13, width: 0.8 };
      if (m.material === "polar") return { stroke: m.polarity === -1 ? t.negativePolar : t.materials.polar, opacity: 0.2 * polarAmount(m), width: 0.7 };
      if (m.part.startsWith("reflection/")) return { stroke: t.ray, opacity: m.part.includes("/room-") ? 0.16 : 0.34, dash: [6, 5] };
      if (m.material === "steel") return { stroke: t.materials.mic_grille, opacity: 0.95 };
    },
    thinRod: (m) => (/\/(string|snappy|fret)-/.test(m.part) ? 0.0009 : undefined),
    depthBias: (m) => depthBias(m, behind),
    beforeMesh: (m) => {
      if (HIDDEN.has(m.part)) return false;
      // 筐体の中を通る軸(見えない物)
      if (m.part.endsWith("/mount")) return false;
      // 混ぜていない部屋のマイクは置かない
      if (m.part.startsWith("room-") && !(room_mic > 0)) return false;
      if (/^close-1\/stand/.test(m.part) && sharesStand(scene, "close-1")) return false;
      if (m.part.startsWith("reflection/")) {
        const [, source, capsule] = m.part.split("/");
        return rayShown(scene, source, capsule);
      }
    },
    afterRoom: (ctx, sc, project) => drawGround(ctx, sc, project, camera, t, show.room),
    afterRender: (ctx, sc, project) => {
      ctx.font = t.font;
      ctx.textBaseline = "middle";
      if (show.rays) drawBounces(ctx, sc, project, t);
      if (show.points) drawPoints(ctx, sc, project, t, w, !overlay.compact);
      if (!overlay.compact) drawRoomMics(ctx, sc, project, t, w, h);
      drawHandles(ctx, sc, project, t, w, overlay);
      drawHud(ctx, sc, t, w, h, overlay);
      drawAxisGizmo(ctx, camera, t, w, h, overlay);
    },
  });
}
