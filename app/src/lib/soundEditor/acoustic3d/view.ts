// 3D のスタジオを canvas 1 枚で動かす: 視点(回す・寄る・平行に動かす・戻す)と、マイク・演奏位置のつまみ。
// 音の値は持たない。つまんだ値は host へ渡し、描くたびに host から今の場面を受け取る。
import { ctx2d } from "../dom";
import { axisGizmoLayout, renderStudio, type AxisId, type OverlayState, type ShowFlags } from "./look";
import { add, cameraFrame, cameraPreset, clamp, closestRaySegment, dot, micDragHandle, orbitCamera, panCamera, projectPoint, scale, screenToRay, sub, zoomCamera, type CameraPreset, type OrbitCamera, type Ray3, type Vec3 } from "./math3d";
import { dragSceneHandle, pickScreenHandle, type AcousticScene, type SceneHandle } from "./scene";

type HandleId = SceneHandle["id"];
export type InputActivity = "idle" | "move" | "orbit" | "pan" | "zoom";
/** つまんで変わった値。触っていない値は入れない(楽器の既定に任せている値を、勝手に書き込まないため) */
export interface StudioPatch {
  distance_m?: number;
  angle_deg?: number;
  /** 演奏位置(絵の上の 0〜1。DSP の値へは actionDspPatch で直す) */
  action_pos?: number;
}
/** 視点。画面だけの設定として host が覚える */
export interface CameraState {
  preset: CameraPreset;
  /** 自分で動かした視点(null なら、置き場の大きさに合わせて決める) */
  cam: OrbitCamera | null;
  /** cam を動かしたときの楽器と部屋。変わったら合わせ直す */
  key: string;
  /** 置き場に合わせて決めた視点。画面を作り直しても同じ位置で見せるために覚える */
  fit?: { key: string; cam: OrbitCamera };
}
export interface StudioHost {
  scene(): AcousticScene;
  show(): ShowFlags;
  camera(): CameraState;
  overlay?(): Pick<OverlayState, "compact" | "locked" | "distanceAuto" | "actionAuto">;
  /** つまみを押したとき。false なら動かさない */
  grab(id: HandleId): boolean;
  /** 動かしている間(試聴だけ) */
  drag(id: HandleId, patch: StudioPatch): void;
  /** 離したとき(1 件の編集として確定) */
  drop(id: HandleId): void;
  /** やめたとき */
  cancel?(): void;
  /** 視点を動かした・既定に戻した */
  viewChanged?(): void;
  /** いま操作中のマウス動作(下のマウス操作ガイドの点灯に使う) */
  activityChanged?(a: InputActivity): void;
  /** 回転をいつ寄り引きに使うか。スクロールする枠の中では "focus"(絵を押した後か Ctrl を押しながら) */
  wheel?: "always" | "focus";
  scope?: Element | null;
}

const PICK_PX = 16;
const LINE_PICK_PX = 12;
const MOVE_PX = 3;
const MIN_D = 0.45;
const MAX_D = 24;
const cameraKey = (s: AcousticScene) => `${s.state.model}|${s.state.room}`;

/** 2D 点と線分の最短距離(px) */
function distSeg2D(px: number, py: number, ax: number, ay: number, bx: number, by: number): number {
  const dx = bx - ax,
    dy = by - ay,
    l2 = dx * dx + dy * dy;
  if (l2 < 1e-6) return Math.hypot(px - ax, py - ay);
  const t = clamp(((px - ax) * dx + (py - ay) * dy) / l2, 0, 1);
  return Math.hypot(px - (ax + dx * t), py - (ay + dy * t));
}

/** 2D 三角形の内包判定(境界を含む) */
function pointInTri(px: number, py: number, ax: number, ay: number, bx: number, by: number, cx: number, cy: number): boolean {
  const c1 = (bx - ax) * (py - ay) - (by - ay) * (px - ax);
  const c2 = (cx - bx) * (py - by) - (cy - by) * (px - bx);
  const c3 = (ax - cx) * (py - cy) - (ay - cy) * (px - cx);
  return !((c1 < 0 || c2 < 0 || c3 < 0) && (c1 > 0 || c2 > 0 || c3 > 0));
}

/** 楽器・手前のマイク・つまみが、縦横比 aspect の絵の margin(割合)に収まる視点 */
export function fitCamera(scene: AcousticScene, preset: CameraPreset, aspect: number, margin = 0.9): OrbitCamera {
  const lo = [Infinity, Infinity, Infinity],
    hi = [-Infinity, -Infinity, -Infinity];
  for (const m of scene.meshes)
    // 楽器を支える棒と脚は入れない(床まで入れると、楽器が豆粒になる)
    if (m.part.startsWith("instrument/") && !/support|endpin/.test(m.part))
      for (const v of m.vertices)
        for (let i = 0; i < 3; i++) {
          lo[i] = Math.min(lo[i], v[i]);
          hi[i] = Math.max(hi[i], v[i]);
        }
  const pts: Vec3[] = scene.handles.map((h) => h.point);
  for (let i = 0; i < 8; i++) pts.push([(i & 1 ? hi : lo)[0], (i & 2 ? hi : lo)[1], (i & 4 ? hi : lo)[2]]);
  for (const c of scene.capsules)
    if (!c.room) {
      pts.push(c.pos, sub(c.pos, scale(c.axis, 0.22)));
      // 上から見るとき以外は、楽器の少し下のスタンドまで入れる
      if (preset !== "top") pts.push([c.pos[0], c.pos[1], Math.max(0, lo[2] - 0.2)]);
    }
  const center = scale(pts.reduce(add, [0, 0, 0] as Vec3), 1 / pts.length);
  // 望遠ぎみに見る(広角だと、手前のマイクばかり大きく、奥の楽器が小さくなる)
  let cam: OrbitCamera = { ...cameraPreset(preset, center, 1), fov: 0.46 };
  const f = cameraFrame(cam),
    ty = Math.tan(cam.fov / 2) * margin,
    tx = ty * aspect;
  // 距離を決める → 絵の中での偏りの分だけ中心をずらす、を繰り返す(数回で落ち着く)
  for (let n = 0; n < 6; n++) {
    const v = pts.map((p) => sub(p, cam.target)).map((p): Vec3 => [dot(p, f.right), dot(p, f.up), -dot(p, f.forward)]);
    const d = Math.max(MIN_D, ...v.map(([x, y, z]) => z + Math.max(Math.abs(x) / tx, Math.abs(y) / ty)));
    const mid = (i: 0 | 1) => {
      const at = v.map((p) => p[i] / Math.max(0.05, d - p[2]));
      return ((Math.min(...at) + Math.max(...at)) / 2) * d;
    };
    cam = panCamera({ ...cam, distance: d }, mid(0), mid(1));
  }
  return cam;
}

const lerp = (a: number, b: number, t: number) => a + (b - a) * t;
/** 2 つの視点の間(回る向きは近い方) */
function mixCamera(a: OrbitCamera, b: OrbitCamera, t: number): OrbitCamera {
  const turn = ((((b.yaw - a.yaw) % (2 * Math.PI)) + 3 * Math.PI) % (2 * Math.PI)) - Math.PI;
  return { ...b, yaw: a.yaw + turn * t, pitch: lerp(a.pitch, b.pitch, t), distance: lerp(a.distance, b.distance, t), target: [0, 1, 2].map((i) => lerp(a.target[i], b.target[i], t)) as unknown as Vec3 };
}

interface Drag {
  mode: "orbit" | "pan" | HandleId;
  /** 押した所と、つまみの中心とのずれ(つまんだ瞬間に値が飛ばないように) */
  offset: [number, number];
  start: [number, number];
  last: [number, number];
  moved: boolean;
  /** 押したときの場面(絵の上の動きを値の増減で読むとき) */
  from: AcousticScene;
}

export class StudioView {
  private raf = 0;
  private hover: HandleId | null = null;
  private axisHover: AxisId | null = null;
  private selected: HandleId | null = null;
  private dragging: Drag | null = null;
  private shownCam: OrbitCamera | null = null;
  private anim: { from: OrbitCamera; t0: number } | null = null;
  private zoomTimer: ReturnType<typeof setTimeout> | null = null;
  private activity: InputActivity = "idle";

  constructor(
    readonly canvas: HTMLCanvasElement,
    private host: StudioHost,
  ) {
    const c = canvas;
    c.tabIndex = 0;
    c.style.touchAction = "none";
    c.style.cursor = "default";
    c.addEventListener("pointerdown", (e) => this.down(e));
    c.addEventListener("pointermove", (e) => this.move(e));
    // 途中で終わらせる合成のイベントは pointerId が違うことがあるので、番号は見ない
    c.addEventListener("pointerup", () => this.up());
    c.addEventListener("pointercancel", () => this.cancel());
    c.addEventListener("pointerleave", () => {
      this.setHover(null, null);
    });
    c.addEventListener("dblclick", () => this.reset());
    c.addEventListener("contextmenu", (e) => e.preventDefault());
    c.addEventListener("wheel", (e) => this.wheel(e), { passive: false });
    c.addEventListener("keydown", (e) => this.key(e));
  }

  /** 次の画面の更新で 1 回だけ描く */
  draw() {
    this.raf ||= requestAnimationFrame(() => {
      this.raf = 0;
      this.paint();
    });
  }
  destroy() {
    cancelAnimationFrame(this.raf);
    if (this.zoomTimer) clearTimeout(this.zoomTimer);
    this.raf = -1;
  }
  private setActivity(a: InputActivity) {
    if (this.activity === a) return;
    this.activity = a;
    this.host.activityChanged?.(a);
  }
  get isDragging() {
    return !!this.dragging && this.dragging.mode !== "orbit" && this.dragging.mode !== "pan";
  }

  /** 決まった視点へ動く */
  setPreset(preset: CameraPreset) {
    const s = this.host.camera();
    if (this.shownCam && !matchMedia("(prefers-reduced-motion: reduce)").matches) this.anim = { from: this.shownCam, t0: performance.now() };
    s.preset = preset;
    s.cam = null;
    s.fit = undefined;
    this.host.viewChanged?.();
    this.draw();
  }
  /** 今の視点の種類の、はじめの位置へ戻す */
  reset() {
    this.setPreset(this.host.camera().preset);
  }
  /** 絵の真ん中へ寄る(負)・離れる(正) */
  zoom(delta: number) {
    this.setCam((c) => ({ ...c, distance: clamp(zoomCamera(c, delta).distance, MIN_D, MAX_D) }));
  }

  // ---- 視点 ----
  /** 自分で動かした視点。無ければ、大きさと楽器に合わせて決めた視点 */
  private baseCam(scene: AcousticScene, w: number, h: number): OrbitCamera {
    const s = this.host.camera(),
      key = cameraKey(scene);
    if (s.cam && s.key === key) return s.cam;
    if (s.cam) {
      s.cam = null;
      this.host.viewChanged?.();
    }
    // マイクの距離は鍵に入れない(つまんでいる間に視点が動くと、つまめない)
    const at = `${key}|${s.preset}|${Math.round(w)}x${Math.round(h)}`;
    if (s.fit?.key !== at) s.fit = { key: at, cam: fitCamera(scene, s.preset, w / h) };
    return s.fit.cam;
  }
  private setCam(f: (c: OrbitCamera) => OrbitCamera) {
    if (!this.shownCam) return;
    this.anim = null;
    const s = this.host.camera(),
      first = !s.cam,
      next = f(this.shownCam);
    // 床の下へは潜らない
    s.cam = this.shownCam = { ...next, pitch: Math.max(-0.05, next.pitch) };
    s.key = cameraKey(this.host.scene());
    if (first) this.host.viewChanged?.();
    this.draw();
  }

  private paint() {
    const r = this.canvas.getBoundingClientRect();
    if (!this.canvas.isConnected || r.width < 8 || r.height < 8) return;
    const { g, w, h } = ctx2d(this.canvas),
      scene = this.host.scene();
    let cam = this.baseCam(scene, w, h);
    if (this.anim) {
      const t = clamp((performance.now() - this.anim.t0) / 260, 0, 1);
      cam = mixCamera(this.anim.from, cam, 1 - (1 - t) ** 3);
      if (t < 1) this.draw();
      else this.anim = null;
    }
    this.shownCam = cam;
    const mode = this.dragging?.mode;
    renderStudio(
      g,
      w,
      h,
      scene,
      cam,
      this.host.show(),
      { ...this.host.overlay?.(), hover: this.hover, axisHover: this.axisHover, selected: this.selected, drag: !mode || mode === "orbit" || mode === "pan" ? null : mode },
      this.host.scope,
    );
  }

  /** 右上の XYZ 軸ギズモへのヒット判定(手前の軸を優先) */
  private pickAxis(x: number, y: number): AxisId | null {
    const cam = this.shownCam;
    if (!cam) return null;
    const { width, height } = this.canvas.getBoundingClientRect();
    const compact = !!this.host.overlay?.()?.compact;
    const { nodes } = axisGizmoLayout(cam, width, height, compact);
    for (let i = nodes.length - 1; i >= 0; i--) {
      const n = nodes[i];
      if (Math.hypot(x - n.x, y - n.y) <= n.r + 4) return n.id;
    }
    return null;
  }
  private jumpAxis(id: AxisId) {
    if (id === "+z" || id === "-z") this.setPreset("top");
    else if (id === "+x" || id === "-x") this.setPreset("side");
    else if (id === "+y") this.setPreset("player");
    else this.setPreset("perspective");
  }

  // ---- 操作 ----
  private at(e: MouseEvent): [number, number] {
    const r = this.canvas.getBoundingClientRect();
    return [e.clientX - r.left, e.clientY - r.top];
  }
  /** ハンドル点、または 3D 上の機材本体(マイク・向き・弓・演奏位置パス)を直接ピックする */
  private pick(x: number, y: number): SceneHandle | null {
    const cam = this.shownCam;
    if (!cam) return null;
    const scene = this.host.scene();
    const { width, height } = this.canvas.getBoundingClientRect();
    // 1. 明示ハンドル点を最優先
    const exact = pickScreenHandle(scene, cam, width, height, x, y, PICK_PX);
    if (exact) return exact;

    const byId = (id: HandleId) => scene.handles.find((h) => h.id === id) ?? null;
    // 2. 3D 機材メッシュ本体への直接ヒット(手前優先)
    let best: { id: HandleId; depth: number } | null = null;
    const consider = (id: HandleId, depth: number) => {
      if (!best || depth < best.depth) best = { id, depth };
    };
    for (const m of scene.meshes) {
      let id: HandleId | null = null;
      if ((m.part.startsWith("close-") || m.part === "rig/stereo-bar") && (m.material === "mic_body" || m.material === "mic_grille" || m.material === "stand")) id = "mic-distance";
      else if (scene.actionPath && m.part.startsWith("instrument/bow-")) id = "action";
      if (!id || !m.faces.length) continue;
      const proj = m.vertices.map((v) => projectPoint(v, cam, width, height));
      for (const f of m.faces) {
        const a = proj[f.indices[0]],
          b = proj[f.indices[1]],
          c = proj[f.indices[2]];
        if (!a.visible || !b.visible || !c.visible) continue;
        if (pointInTri(x, y, a.x, a.y, b.x, b.y, c.x, c.y)) consider(id, (a.depth + b.depth + c.depth) / 3);
      }
    }
    if (best) return byId((best as { id: HandleId; depth: number }).id);

    // 3. マイクカプセル近傍・向きガイド線・演奏位置パス上の直接ヒット
    let bestDist = Infinity;
    let nearId: HandleId | null = null;
    for (const c of scene.capsules) {
      if (c.room) continue;
      const p = projectPoint(c.pos, cam, width, height);
      if (!p.visible) continue;
      const d = Math.hypot(p.x - x, p.y - y);
      if (d <= PICK_PX && d < bestDist) {
        bestDist = d;
        nearId = "mic-distance";
      }
    }
    const distH = byId("mic-distance"),
      angH = byId("mic-angle");
    if (distH && angH) {
      const a = projectPoint(distH.point, cam, width, height),
        b = projectPoint(angH.point, cam, width, height);
      if (a.visible && b.visible) {
        const d = distSeg2D(x, y, a.x, a.y, b.x, b.y);
        if (d <= LINE_PICK_PX && d < bestDist) {
          bestDist = d;
          nearId = "mic-angle";
        }
      }
    }
    if (scene.actionPath) {
      let prev = projectPoint(scene.actionPath(0), cam, width, height);
      for (let i = 1; i <= 24; i++) {
        const cur = projectPoint(scene.actionPath(i / 24), cam, width, height);
        if (prev.visible && cur.visible) {
          const d = distSeg2D(x, y, prev.x, prev.y, cur.x, cur.y);
          if (d <= LINE_PICK_PX && d < bestDist) {
            bestDist = d;
            nearId = "action";
          }
        }
        prev = cur;
      }
    }
    return nearId ? byId(nearId) : null;
  }
  private setHover(id: HandleId | null, axis: AxisId | null = null) {
    if (this.dragging || (this.hover === id && this.axisHover === axis)) return;
    this.hover = id;
    this.axisHover = axis;
    this.canvas.style.cursor = id || axis ? "pointer" : "default";
    this.draw();
  }

  private down(e: PointerEvent) {
    if (this.dragging || !this.shownCam || (e.button !== 0 && e.button !== 1 && e.button !== 2)) return;
    if (e.button === 1 || e.button === 2) e.preventDefault();
    const p = this.at(e);
    // 右ドラッグ = 視点回転(Shift + 右 または 中クリック = 平行移動)。選択状態はそのまま保つ
    if (e.button === 2 || e.button === 1 || (e.button === 0 && e.shiftKey)) {
      const mode = e.button === 1 || e.shiftKey ? "pan" : "orbit";
      this.dragging = { mode, offset: [0, 0], start: p, last: p, moved: false, from: this.host.scene() };
      this.canvas.style.cursor = "grabbing";
      this.setActivity(mode);
      try {
        this.canvas.setPointerCapture(e.pointerId);
      } catch {
        // 合成したイベント
      }
      this.draw();
      return;
    }
    // 右上の XYZ 軸ギズモをクリック → 対応する視点へ切り替え
    const ax = this.pickAxis(...p);
    if (ax) {
      this.jumpAxis(ax);
      return;
    }
    // 左クリック = 機材・ハンドルを直接選択してそのままドラッグ移動(余白クリックで選択解除)
    const h = this.pick(...p);
    if (!h) {
      if (this.selected !== null) {
        this.selected = null;
        this.draw();
      }
      return;
    }
    this.selected = h.id;
    if (!this.host.grab(h.id)) {
      this.draw();
      return;
    }
    const { width, height } = this.canvas.getBoundingClientRect();
    const c = projectPoint(h.point, this.shownCam, width, height);
    const offset: [number, number] = [c.x - p[0], c.y - p[1]];
    this.dragging = { mode: h.id, offset, start: p, last: p, moved: false, from: this.host.scene() };
    this.hover = h.id;
    this.canvas.style.cursor = "grabbing";
    this.setActivity("move");
    try {
      this.canvas.setPointerCapture(e.pointerId);
    } catch {
      // 合成したイベント(つかめる番号が無い)
    }
    this.draw();
  }

  private move(e: PointerEvent) {
    const p = this.at(e),
      d = this.dragging;
    if (!d) {
      const ax = this.pickAxis(...p);
      return this.setHover(ax ? null : this.pick(...p)?.id ?? null, ax);
    }
    // 押しただけ(クリック・ダブルクリック)では動かさない
    if (!d.moved && Math.hypot(p[0] - d.start[0], p[1] - d.start[1]) < MOVE_PX) return;
    d.moved = true;
    const dx = p[0] - d.last[0],
      dy = p[1] - d.last[1],
      { width, height } = this.canvas.getBoundingClientRect();
    d.last = p;
    if (d.mode === "orbit") return this.setCam((c) => orbitCamera(c, -dx * 0.0085, dy * 0.0085));
    if (d.mode === "pan")
      return this.setCam((c) => {
        const k = (2 * c.distance * Math.tan(c.fov / 2)) / height;
        return panCamera(c, -dx * k, dy * k);
      });
    const patch = this.value(d, d.mode, p, width, height);
    if (patch) this.host.drag(d.mode, patch);
    this.draw();
  }

  /** つまみの位置から値を読む。視線の向きのせいで絵の上の動きがほとんど無いときは、動かした px の分だけ増減する */
  private value(d: Drag, id: HandleId, p: [number, number], w: number, h: number): StudioPatch | null {
    const cam = this.shownCam!,
      scene = this.host.scene(),
      s0 = d.from.state,
      ray = screenToRay(p[0] + d.offset[0], p[1] + d.offset[1], cam, w, h),
      px = (a: Vec3, b: Vec3) => {
        const [u, v] = [a, b].map((q) => projectPoint(q, cam, w, h));
        return u.visible && v.visible ? Math.hypot(u.x - v.x, u.y - v.y) : 0;
      },
      along = p[0] - d.start[0] - (p[1] - d.start[1]);
    if (id === "action") {
      const path = scene.actionPath;
      if (!path) return null;
      const t = px(path(0), path(1)) > 24 ? dragSceneHandle(scene, id, ray)?.action_pos : s0.action_pos + along * 0.004;
      return t === undefined ? null : { action_pos: Math.round(clamp(t, 0, 1) * 100) / 100 };
    }
    // 真上から指した事にして、部屋の壁・範囲の制限は場面の側に任せる
    const above = (q: Vec3): Ray3 => ({ origin: add(q, [0, 0, 1]), direction: [0, 0, -1] });
    if (id === "mic-distance") {
      const { origin } = scene,
        far = add(origin, [0, -2.5, 0]);
      const at = px(origin, add(origin, [0, -1, 0])) > 60 ? closestRaySegment(ray, origin, far).point : add(origin, [0, -clamp(s0.distance_m + along * 0.005, 0.08, 2.5), 0]);
      const v = dragSceneHandle(scene, id, above(at))?.distance_m;
      return v === undefined ? null : { distance_m: Math.round(v * 100) / 100 };
    }
    const flat = Math.abs(ray.direction[2]) < 0.22;
    const sign = cameraFrame(cam).right[0] > 0.2 ? -1 : 1;
    const turned = flat ? above(micDragHandle(scene.origin, scene.state.distance_m, clamp(s0.angle_deg + sign * (p[0] - d.start[0]) * 0.5, -90, 90))) : ray;
    const a = dragSceneHandle(scene, "mic-angle", turned)?.angle_deg;
    return a === undefined ? null : { angle_deg: Math.round(a) + 0 };
  }

  private up() {
    const d = this.dragging;
    if (!d) return;
    this.dragging = null;
    this.canvas.style.cursor = this.hover || this.axisHover ? "pointer" : "default";
    this.setActivity("idle");
    if (d.moved && d.mode !== "orbit" && d.mode !== "pan") this.host.drop(d.mode);
    this.draw();
  }
  /** つまむのをやめて、つまむ前に戻す */
  cancel() {
    const d = this.dragging;
    if (!d) return;
    this.dragging = null;
    this.canvas.style.cursor = "default";
    this.setActivity("idle");
    if (d.moved && d.mode !== "orbit" && d.mode !== "pan") this.host.cancel?.();
    this.draw();
  }

  private wheel(e: WheelEvent) {
    if (this.host.wheel === "focus" && !e.ctrlKey && document.activeElement !== this.canvas) return;
    e.preventDefault();
    // 右ドラッグ回転中・機材選択中でもそのままシームレスに拡大縮小できる
    this.zoom(clamp(e.deltaY * (e.deltaMode ? 30 : 1), -240, 240) * 0.0012);
    if (!this.dragging) {
      this.setActivity("zoom");
      if (this.zoomTimer) clearTimeout(this.zoomTimer);
      this.zoomTimer = setTimeout(() => {
        this.zoomTimer = null;
        if (!this.dragging) this.setActivity("idle");
      }, 240);
    }
  }

  private key(e: KeyboardEvent) {
    if (e.ctrlKey || e.metaKey || e.altKey || this.isDragging) return;
    const turn: Record<string, [number, number]> = { ArrowLeft: [-0.12, 0], ArrowRight: [0.12, 0], ArrowUp: [0, 0.1], ArrowDown: [0, -0.1] };
    if (turn[e.key]) this.setCam((c) => orbitCamera(c, ...turn[e.key]));
    else if (e.key === "+" || e.key === "=") this.zoom(-0.15);
    else if (e.key === "-") this.zoom(0.15);
    else if (e.key === "Home") this.reset();
    else return;
    e.preventDefault();
    e.stopPropagation();
  }
}
